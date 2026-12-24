use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use gwt_github::{
    body::{Comment, SpecBody},
    cache::{write_atomic, CacheGeneration, ValidatedCacheEntry, ValidationReceiptRenewal},
    client::{ApiError, OwnerMutationError, OwnerMutationResult},
    Cache, IssueClient, IssueNumber, IssueSnapshot, IssueState, SpecOpsError,
};

use crate::issue_monitor_settlement::IssueSettlement;

use crate::cli::{
    CliEnv, CliParseError, CriterionJudgment, IssueCommand, IssueLabelAction,
    IssueMonitorPriorityPosition, LinkedPrSummary,
};

fn io_as_api_error(err: io::Error) -> SpecOpsError {
    SpecOpsError::LocalIo(err)
}

fn guard_pm_owner_check(
    repo_path: &Path,
    owner_check: Option<&super::hook::pm_spec_survey::IssueOwnerCheck>,
) -> Result<(), SpecOpsError> {
    if !super::pm::caller_is_registered_pm(repo_path) {
        return Ok(());
    }
    let evidence = owner_check.ok_or_else(|| {
        SpecOpsError::Validation(super::hook::pm_spec_survey::OWNER_CHECK_RECOVERY.to_string())
    })?;
    evidence.validate().map_err(SpecOpsError::Validation)
}

/// The theme a registration goes under, settled before anything is written:
/// the registered PM names an open theme or the reason for having none.
pub(super) fn registration_theme<E: CliEnv>(
    env: &E,
    theme_check: Option<&crate::themes::IssueThemeCheck>,
) -> Result<Option<u64>, SpecOpsError> {
    if !super::pm::caller_is_registered_pm(env.repo_path()) {
        return match theme_check {
            Some(_) => Err(SpecOpsError::Validation(
                "theme_check is the registered PM's decision. Register the Issue without it; the PM puts it under a theme with pm.theme.link.".into(),
            )),
            None => Ok(None),
        };
    }
    let check = theme_check
        .ok_or_else(|| SpecOpsError::Validation(crate::themes::THEME_CHECK_RECOVERY.to_string()))?;
    check.validate().map_err(SpecOpsError::Validation)?;
    let Some(theme) = check.theme else {
        return Ok(None);
    };
    crate::themes::check_theme(env.client(), theme.get())
        .map_err(|refusal| SpecOpsError::Validation(refusal.0))?;
    Ok(Some(theme.get()))
}

/// Put a registered Issue under its theme. The Issue exists whatever happens
/// here, so a failure names the step to repeat instead of failing the
/// registration.
pub(super) fn place_registered_issue<E: CliEnv>(
    env: &E,
    theme: Option<u64>,
    issue: u64,
    out: &mut String,
) -> i32 {
    let Some(theme) = theme else {
        return 0;
    };
    match crate::themes::link_issue(env.client(), theme, issue, None) {
        Ok(_) => {
            out.push_str(&format!("Issue #{issue} is under theme #{theme}\n"));
            0
        }
        Err(refusal) => {
            out.push_str(&format!(
                "warning: Issue #{issue} exists, but it was not put under theme #{theme}: {} Do not create this Issue again. Repeat only this step with pm.theme.link {{\"theme\":{theme},\"issue\":{issue}}}.\n",
                refusal.0
            ));
            1
        }
    }
}

pub(super) fn parse(args: &[String]) -> Result<IssueCommand, CliParseError> {
    let mut it = args.iter().peekable();
    match it.next().map(String::as_str) {
        Some("spec") => super::issue_spec::parse(it.collect::<Vec<_>>().as_slice()),
        Some("view") => parse_issue_read_args(it.collect::<Vec<_>>().as_slice(), "view"),
        Some("comments") => parse_issue_read_args(it.collect::<Vec<_>>().as_slice(), "comments"),
        Some("linked-prs") => {
            parse_issue_read_args(it.collect::<Vec<_>>().as_slice(), "linked-prs")
        }
        Some("create") => parse_issue_create_args(it.collect::<Vec<_>>().as_slice()),
        Some("comment") => parse_issue_comment_args(it.collect::<Vec<_>>().as_slice()),
        Some(other) => Err(CliParseError::UnknownSubcommand(other.to_string())),
        None => Err(CliParseError::Usage),
    }
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    cmd: IssueCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    run_with_data(env, cmd, out, &mut None)
}

pub(super) fn run_with_data<E: CliEnv>(
    env: &mut E,
    cmd: IssueCommand,
    out: &mut String,
    data: &mut Option<serde_json::Value>,
) -> Result<i32, SpecOpsError> {
    if matches!(
        cmd,
        IssueCommand::SpecReadAll { .. }
            | IssueCommand::SpecReadSection { .. }
            | IssueCommand::SpecEditSection { .. }
            | IssueCommand::SpecEditSectionBody { .. }
            | IssueCommand::SpecEditSectionJson { .. }
            | IssueCommand::SpecEditSectionJsonBody { .. }
            | IssueCommand::SpecList { .. }
            | IssueCommand::SpecAudit { .. }
            | IssueCommand::SpecCreate { .. }
            | IssueCommand::SpecCreateBody { .. }
            | IssueCommand::SpecCreateJson { .. }
            | IssueCommand::SpecCreateJsonBody { .. }
            | IssueCommand::SpecCreateHelp
            | IssueCommand::SpecPull { .. }
            | IssueCommand::SpecRepair { .. }
            | IssueCommand::SpecRename { .. }
            | IssueCommand::SpecLint { .. }
            | IssueCommand::SpecInspectionComplete { .. }
    ) {
        return super::issue_spec::run(env, cmd, out);
    }

    let code = match cmd {
        IssueCommand::View { number, refresh } => {
            let entry = load_or_refresh_issue(env, IssueNumber(number), refresh)?;
            render_issue(out, &entry.snapshot);
            let snapshot = &entry.snapshot;
            *data = Some(serde_json::json!({
                "number": snapshot.number.0,
                "author_login": snapshot.author_login,
                "title": snapshot.title,
                "body": snapshot.body,
                "labels": snapshot.labels,
                "state": match snapshot.state { IssueState::Open => "open", IssueState::Closed => "closed" },
                "updated_at": snapshot.updated_at.0,
            }));
            0
        }
        IssueCommand::Comments { number, refresh } => {
            let entry = load_or_refresh_issue(env, IssueNumber(number), refresh)?;
            render_issue_comments(out, &entry.snapshot);
            0
        }
        IssueCommand::LinkedPrs { number, refresh } => {
            let linked_prs = load_or_refresh_linked_prs(env, IssueNumber(number), refresh)?;
            render_linked_prs(out, &linked_prs);
            0
        }
        IssueCommand::Create {
            title,
            file,
            labels,
        } => {
            guard_pm_owner_check(env.repo_path(), None)?;
            let body = env.read_file(&file).map_err(super::io_as_api_error)?;
            let body =
                crate::session_launch::stamp_github_body(&body, env.github_writer().as_ref());
            let snapshot = env.client().create_issue(&title, &body, &labels)?;
            super::intake_outcome::auto_record_issue_operation(
                env.repo_path(),
                "issue.create",
                super::intake_outcome::IntakeOutcomeKind::IssueCreated,
                snapshot.number.0,
            );
            let renewal = Cache::new(env.cache_root()).write_snapshot_with_receipt(&snapshot)?;
            let code = finish_issue_create(&snapshot, renewal, false, out);
            finish_urgent_issue_mutation(env, &snapshot, code, out)
        }
        IssueCommand::CreateBody {
            title,
            body,
            labels,
            owner_check,
            theme_check,
        } => {
            guard_pm_owner_check(env.repo_path(), owner_check.as_ref())?;
            let theme = registration_theme(env, theme_check.as_ref())?;
            let caller_is_pm = super::pm::caller_is_registered_pm(env.repo_path());
            let body =
                crate::session_launch::stamp_github_body(&body, env.github_writer().as_ref());
            let registered = if caller_is_pm {
                crate::themes::find_registered_issue(env.client(), &title, &body)?
            } else {
                None
            };
            let reused = registered.is_some();
            let snapshot = match registered {
                Some(snapshot) => snapshot,
                None => env.client().create_issue(&title, &body, &labels)?,
            };
            let lineage_error = if caller_is_pm {
                owner_check
                    .as_ref()
                    .and_then(|check| check.owner_spec)
                    .zip(super::pm::ambient_session_id())
                    .and_then(|(parent, issuer)| {
                        crate::project_execution_policy::record_derived_owner(
                            env.repo_path(),
                            snapshot.number.0,
                            parent.get(),
                            &issuer,
                            &format!(
                                "issue.create:{}:{}",
                                snapshot.number.0, snapshot.updated_at.0
                            ),
                        )
                        .err()
                    })
            } else {
                None
            };
            super::intake_outcome::auto_record_issue_operation(
                env.repo_path(),
                "issue.create",
                super::intake_outcome::IntakeOutcomeKind::IssueCreated,
                snapshot.number.0,
            );
            let renewal = Cache::new(env.cache_root()).write_snapshot_with_receipt(&snapshot)?;
            let code = finish_issue_create(&snapshot, renewal, reused, out);
            let placed = place_registered_issue(env, theme, snapshot.number.0, out);
            if let Some(error) = lineage_error {
                out.push_str(&format!("warning: Issue #{} was created, but its continued-parent receipt could not be saved: {error}. Do not create this Issue again. Render this Project or capture a new normal human instruction for this existing child Issue to continue it. project.execution.status is diagnostic only; it does not repair the receipt.\n", snapshot.number.0));
                return Ok(1);
            }
            // The Issue is registered either way, so an urgent one is queued
            // even when its theme has to be repeated.
            finish_urgent_issue_mutation(env, &snapshot, code, out).max(placed)
        }
        IssueCommand::CacheRepair { number } => {
            run_issue_cache_repair(env, IssueNumber(number), out)?
        }
        IssueCommand::Edit {
            number,
            title,
            body,
            labels,
        } => run_issue_edit(env, number, title, body, labels, out)?,
        IssueCommand::Close {
            number,
            reason,
            comment,
        } => run_issue_set_state(env, number, IssueState::Closed, reason, comment, out)?,
        IssueCommand::Reopen { number, comment } => {
            run_issue_set_state(env, number, IssueState::Open, None, comment, out)?
        }
        IssueCommand::Settle {
            number,
            criteria,
            confirm_delivered,
        } => run_issue_settle(env, number, criteria, confirm_delivered, out)?,
        IssueCommand::Label {
            number,
            action,
            labels,
            confirm_queue,
            confirm_auto_merge,
        } => run_issue_label(
            env,
            number,
            action,
            labels,
            confirm_queue,
            confirm_auto_merge,
            out,
        )?,
        IssueCommand::Comment { number, file } => {
            let body = env.read_file(&file).map_err(super::io_as_api_error)?;
            run_issue_comment(env, number, &body, out)?
        }
        IssueCommand::CommentBody { number, body } => run_issue_comment(env, number, &body, out)?,
        IssueCommand::MonitorReviewVerdict {
            issue_number,
            reviewed_sha,
            verdict_raw,
            evidence_review_token,
        } => run_monitor_review_verdict(
            env,
            issue_number,
            &reviewed_sha,
            &verdict_raw,
            evidence_review_token.as_deref(),
            out,
        ),
        IssueCommand::MonitorReviewMergedEvidence {
            issue_number,
            pr_number,
            reviewed_sha,
            evidence_revision,
        } => run_monitor_review_merged_evidence(
            env,
            issue_number,
            pr_number,
            &reviewed_sha,
            &evidence_revision,
            out,
        )?,
        IssueCommand::MonitorStatus { project_root } => {
            run_monitor_status(env, project_root.as_deref(), out)?
        }
        IssueCommand::MonitorPriorityMove {
            project_root,
            expected_priority_order,
            reason,
            number,
            position,
        } => run_monitor_priority_move(
            env,
            project_root.as_deref(),
            expected_priority_order.as_deref(),
            reason.as_deref(),
            number,
            position,
            out,
        )?,
        IssueCommand::MonitorPrioritySet {
            project_root,
            expected_priority_order,
            reason,
            issue_numbers,
        } => run_monitor_priority_set(
            env,
            project_root.as_deref(),
            expected_priority_order.as_deref(),
            reason.as_deref(),
            &issue_numbers,
            out,
        )?,
        IssueCommand::MonitorQueueAdopt {
            project_root,
            terminal,
        } => run_monitor_queue_adopt(env, project_root.as_deref(), &terminal, out)?,
        IssueCommand::MonitorQueueList {
            project_root,
            terminal,
        } => run_monitor_queue_list(env, project_root.as_deref(), terminal.as_deref(), out)?,
        IssueCommand::MonitorSchedule {
            project_root,
            action,
        } => run_monitor_schedule(env, project_root.as_deref(), action, out)?,
        IssueCommand::MonitorStartGate {
            project_root,
            action,
        } => run_monitor_start_gate(env, project_root.as_deref(), action, out)?,
        IssueCommand::MonitorAssignment {
            project_root,
            action,
        } => run_monitor_assignment(env, project_root.as_deref(), action, out)?,
        IssueCommand::MonitorSwitch {
            project_root,
            action,
        } => run_monitor_switch(env, project_root.as_deref(), action, out)?,
        IssueCommand::MonitorSwitchAck {
            operation_id,
            head,
            work_id,
            board_entry_id,
            resume_condition,
        } => run_monitor_switch_ack(
            env,
            &operation_id,
            &head,
            &work_id,
            &board_entry_id,
            resume_condition,
            out,
        )?,
        IssueCommand::MonitorQueuePush {
            project_root,
            issue_numbers,
            position,
            force,
            agent_member_id,
        } => run_monitor_queue_push(
            env,
            project_root.as_deref(),
            &issue_numbers,
            position,
            force,
            agent_member_id.as_deref(),
            out,
        )?,
        IssueCommand::MonitorQueueRemove {
            project_root,
            expected_queue_order,
            issue_numbers,
            all_terminals,
        } => run_monitor_queue_remove(
            env,
            project_root.as_deref(),
            expected_queue_order.as_deref(),
            &issue_numbers,
            all_terminals,
            out,
        )?,
        IssueCommand::MonitorQueueMove {
            project_root,
            expected_queue_order,
            number,
            position,
        } => run_monitor_queue_move(
            env,
            project_root.as_deref(),
            expected_queue_order.as_deref(),
            number,
            position,
            out,
        )?,
        IssueCommand::MonitorQueueAutoRefill {
            project_root,
            expected_config_token,
            enabled,
            limit,
        } => run_monitor_queue_auto_refill(
            env,
            project_root.as_deref(),
            expected_config_token.as_deref(),
            enabled,
            limit,
            out,
        )?,
        IssueCommand::MonitorQueueUrgentLimit {
            project_root,
            expected_config_token,
            limit,
        } => {
            let root = issue_monitor_project_root(env, project_root.as_deref())?;
            let (prefs, ()) = crate::try_mutate_issue_monitor_prefs(
                &crate::issue_monitor_prefs_path_for_repo_path(&root),
                |prefs| {
                    crate::issue_monitor::check_expected_issue_monitor_config_token(
                        prefs,
                        expected_config_token.as_deref(),
                    )?;
                    prefs.urgent_queue.limit = limit;
                    Ok(())
                },
            )
            .map_err(io_as_api_error)?;
            let mut reply = monitor_queue_reply(&prefs, None);
            reply["saved_config"] = prefs.config_observation();
            reply["config_token"] = prefs.config_token().into();
            out.push_str(&reply.to_string());
            out.push('\n');
            0
        }
        IssueCommand::MonitorQueueDemote {
            project_root,
            expected_urgent_queue_token,
            number,
        } => {
            let root = issue_monitor_project_root(env, project_root.as_deref())?;
            let (prefs, ()) = crate::try_mutate_issue_monitor_prefs(
                &crate::issue_monitor_prefs_path_for_repo_path(&root),
                |prefs| {
                    if expected_urgent_queue_token.as_ref().is_some_and(|expected| {
                        *expected != prefs.urgent_queue.observation_token()
                    }) {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "urgent queue changed since observation; re-read issue.monitor.queue.list and reconsider the demotion before retrying",
                        ));
                    }
                    prefs.urgent_queue.demoted.insert(number);
                    Ok(())
                },
            )
            .map_err(io_as_api_error)?;
            out.push_str(&monitor_queue_reply(&prefs, None).to_string());
            out.push('\n');
            0
        }
        IssueCommand::MonitorLaunchNow {
            project_root,
            number,
            reservation_id,
            agent_member_id,
            expected_priority_order,
            expected_queue_order,
        } => run_monitor_launch_instruction(
            env,
            project_root.as_deref(),
            expected_priority_order.as_deref(),
            expected_queue_order.as_deref(),
            &crate::issue_monitor::LaunchInstruction {
                issue_number: number,
                reservation_id: reservation_id.as_deref(),
                agent_member_id: agent_member_id.as_deref(),
            },
            out,
        )?,
        IssueCommand::MonitorStop {
            project_root,
            number,
            reason,
            remove_from_queue,
            claim_id,
            delivery_id,
            window_id,
        } => run_monitor_stop(
            env,
            project_root.as_deref(),
            None,
            &reason,
            remove_from_queue,
            crate::IssueMonitorStopTarget {
                issue_number: number,
                claim_id,
                delivery_id,
                window_id,
            },
            out,
        )?,
        IssueCommand::MonitorFailover {
            project_root,
            number,
            reason,
            claim_id,
            delivery_id,
            window_id,
        } => run_monitor_failover(
            env,
            project_root.as_deref(),
            number,
            &reason,
            crate::IssueMonitorStopTarget {
                issue_number: number,
                claim_id,
                delivery_id,
                window_id,
            },
            out,
        )?,
        IssueCommand::MonitorRequeue {
            project_root,
            number,
            reason,
            force,
        } => run_monitor_requeue(env, project_root.as_deref(), number, &reason, force, out)?,
        IssueCommand::MonitorVerificationDeclare {
            project_root,
            number,
            criteria,
        } => {
            run_monitor_verification_declare(env, project_root.as_deref(), number, &criteria, out)?
        }
        IssueCommand::MonitorQuotaHoldList { project_root } => {
            run_monitor_quota_hold_list(env, project_root.as_deref(), out)?
        }
        IssueCommand::MonitorReleaseIdle {
            project_root,
            number,
            dry_run,
        } => run_monitor_release_idle(env, project_root.as_deref(), number, dry_run, out)?,
        IssueCommand::MonitorReconcile { project_root } => {
            run_monitor_reconcile(env, project_root.as_deref(), out)?
        }
        IssueCommand::MonitorQuotaHoldClear {
            project_root,
            provider,
            reason,
        } => run_monitor_quota_hold_clear(env, project_root.as_deref(), &provider, &reason, out)?,
        IssueCommand::MonitorWait {
            project_root,
            number,
            reason,
            resume_condition,
            clear,
        } => run_monitor_wait(
            env,
            project_root.as_deref(),
            number,
            reason.as_deref(),
            resume_condition.as_deref(),
            clear,
            out,
        )?,
        IssueCommand::MonitorWaitInvalidate {
            project_root,
            number,
            reason,
            by,
        } => run_monitor_wait_invalidate(
            env,
            project_root.as_deref(),
            number,
            &reason,
            by.as_deref(),
            out,
        )?,
        IssueCommand::MonitorQuestions { project_root } => {
            run_monitor_questions(env, project_root.as_deref(), out)?
        }
        IssueCommand::MonitorQuestionAnswer {
            project_root,
            handoff_id,
            answer,
        } => run_monitor_question_answer(env, project_root.as_deref(), &handoff_id, &answer, out)?,
        IssueCommand::MonitorConfigSet {
            project_root,
            expected_config_token,
            allowed_labels,
            enabled,
            autonomous_mode,
            max_active,
            max_active_auto,
            auto_close_merged_issues,
            launch_agent,
            update_drain,
        } => run_monitor_config_set(
            env,
            project_root.as_deref(),
            expected_config_token.as_deref(),
            allowed_labels.as_deref(),
            enabled,
            autonomous_mode,
            max_active,
            max_active_auto,
            auto_close_merged_issues,
            launch_agent.as_deref(),
            update_drain,
            out,
        )?,
        IssueCommand::MonitorTiers { project_root } => {
            run_monitor_tiers(env, project_root.as_deref(), out)?
        }
        IssueCommand::MonitorTiersSet {
            project_root,
            expected_config_token,
            auto,
            tiers,
        } => run_monitor_tiers_set(
            env,
            project_root.as_deref(),
            expected_config_token.as_deref(),
            auto,
            tiers,
            out,
        )?,
        IssueCommand::MonitorTierSet {
            project_root,
            expected_config_token,
            number,
            tier,
        } => run_monitor_tier_set(
            env,
            project_root.as_deref(),
            expected_config_token.as_deref(),
            number,
            tier,
            out,
        )?,
        IssueCommand::MonitorProfiles { project_root } => {
            run_monitor_profiles(env, project_root.as_deref(), out)?
        }
        IssueCommand::MonitorProfilesSet {
            project_root,
            expected_profiles_token,
            profiles,
            usage_threshold_percent,
        } => run_monitor_profiles_set(
            env,
            project_root.as_deref(),
            expected_profiles_token.as_deref(),
            profiles,
            usage_threshold_percent,
            out,
        )?,
        _ => unreachable!("issue::run called with non-issue command"),
    };
    Ok(code)
}

fn issue_monitor_project_root<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
) -> Result<PathBuf, SpecOpsError> {
    let requested = project_root.unwrap_or_else(|| env.repo_path());
    let canonical = fs::canonicalize(requested).map_err(|error| {
        io_as_api_error(io::Error::new(
            error.kind(),
            format!(
                "Issues project_root {} is unavailable: {error}",
                requested.display()
            ),
        ))
    })?;
    if !canonical.is_dir() {
        return Err(io_as_api_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Issues project_root {} is not a directory",
                requested.display()
            ),
        )));
    }
    let resolved = gwt_core::paths::resolve_current_worktree_root(&canonical);
    // Issue #3606: this is the one place an `issue.monitor.*` operation turns a
    // caller-supplied `project_root` into a project store. Recording it here is
    // what lets the JSON envelope answer "which store did this land in", which
    // `ok: true` alone never did.
    gwt_core::paths::record_operation_project_store(&resolved);
    Ok(resolved)
}

/// Issue #3655 AC-4 / AC-9: fold Board escalations into `needs_human`.
/// Issue #3602: first remove cache-proven closed Issues from every
/// current-action status collection, including an older daemon projection.
///
/// The autonomous lifecycle only knows about the issues *it* parked, so an
/// agent that stopped because an operation refused it was invisible in the one
/// field a PM reads to find work needing a human. Merging here — after the
/// snapshot is obtained, not inside either branch — means the daemon
/// projection and the offline fallback cannot disagree, and it deliberately
/// reads a file rather than a pane, so it still answers while `pane.read` is
/// failing under GUI event-loop saturation (#3629).
/// Issue #3928 AC-4: the GitHub budget the queue is running on, from the
/// machine-local ledger every gwt process on this host writes to. Attached at
/// the surface rather than in the daemon projection so it is current at read
/// time and answers with or without a live daemon.
pub(crate) fn attach_github_budget(status: &mut crate::IssueMonitorAgentStatus) {
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let ledger = gwt_core::github_budget::BudgetLedger::global();
    let budget = gwt_core::github_budget::status_by_resource(
        &ledger.snapshot(now),
        &gwt_core::github_budget::ThrottlePolicy::current(),
        now,
    );
    if let Some(gui_status) = status.gui_status.as_mut() {
        gui_status.github_budget = Some(budget.clone());
    }
    status.github_budget = Some(budget);
}

pub(crate) fn attach_verification_capacity(status: &mut crate::IssueMonitorAgentStatus) {
    let capacity = super::verification_lease::capacity_snapshot();
    status.verification_capacity = capacity;
    if let Some(gui_status) = status.gui_status.as_mut() {
        gui_status.verification_capacity = capacity;
    }
}

/// Issue #4009 AC-4: free space where the worktrees live and where the
/// verification coordinator writes its lease, so a filling host warns here
/// before `verify.run` fails with `No space left on device`.
/// Issue #4391 AC-1: judged against the `[build_artifact_gc]` thresholds,
/// the same probe the automatic reclaim fires on.
fn attach_disk_space(project_root: &std::path::Path, status: &mut crate::IssueMonitorAgentStatus) {
    status.disk_space = Some(crate::worktree::gc::probe_disk(
        project_root,
        &crate::worktree::gc::current_config(),
    ));
}

/// Issue #4391 AC-3: the last automatic build-artifact reclaim, read from
/// the run history the daemon appends to. Read-only: no history, no field.
///
/// Issue #4594 AC-5: the outcome is materialized here rather than passed
/// through, so `candidates: 0` always says which zero it is. A run recorded
/// before #4566 carries no `outcome` key, and a reader that only looked at
/// that field saw `null` and could not tell a broken enumeration from an
/// idle host — which is exactly the pair this field exists to separate.
fn attach_build_artifact_gc(
    project_root: &std::path::Path,
    status: &mut crate::IssueMonitorAgentStatus,
) {
    status.build_artifact_gc = last_build_artifact_gc_record(project_root);
    status.worktree_cleanup = crate::worktree::cleanup::recent_entries(project_root);
}

/// Issue #7694 AC-4: a live resident PM that no wake has reached for several
/// loop intervals. Derived on every read, so it needs nothing from the GUI.
fn attach_pm_wake_stall(
    project_root: &std::path::Path,
    status: &mut crate::IssueMonitorAgentStatus,
) {
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let pm_alive = crate::pm_registry::load_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(project_root),
    )
    .ok()
    .and_then(|prefs| prefs.registration)
    .and_then(|registration| {
        gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", registration.session_id)))
            .ok()
    })
    .is_some_and(|session| {
        crate::session_inventory::observe_session(&session, &sessions_dir)
            .sessions
            .iter()
            .any(|observed| observed.session_id == session.id)
    });
    status.pm_wake_stall = crate::pm_registry::observed_pm_wake_stall(
        project_root,
        pm_alive,
        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
    );
}

fn last_build_artifact_gc_record(
    project_root: &std::path::Path,
) -> Option<crate::worktree::gc::BuildArtifactGcRecord> {
    crate::worktree::gc::last_record(&crate::worktree::gc::record_path(project_root)).map(
        |mut record| {
            record.recorded_outcome = Some(record.outcome());
            record
        },
    )
}

/// Issue #4234 AC-5: resident size of every gwt GUI process on the host,
/// read from the OS so the number is there even when the instance itself
/// has stopped answering its pane WebSocket.
fn attach_memory_pressure(status: &mut crate::IssueMonitorAgentStatus) {
    status.memory_pressure = crate::memory_pressure::probe().ok();
}

/// Issue #4386 AC-1: the CPU Spotlight's indexing daemon is spending on this
/// host. It indexes the `target/` directory of every worktree, so on a host
/// with hundreds of them it outranks the agents themselves — a cost that
/// otherwise only reads as "the host is slow".
fn attach_spotlight(status: &mut crate::IssueMonitorAgentStatus) {
    status.spotlight = Some(crate::spotlight::probe());
}

/// Issue #4908 AC-5 / AC-6: the usage poller's latest reading per provider,
/// from the host-local snapshot the GUI's poller publishes. Attached at the
/// surface because the daemon has no poller, and so the answer is the same
/// with or without a live one: every provider gets a row, and a row with no
/// reading says why rather than reporting nothing or zero.
fn attach_provider_usage(status: &mut crate::IssueMonitorAgentStatus) {
    status.provider_usage = Some(
        gwt_core::usage::snapshot_store::read_provider_usage_readings(
            &gwt_core::usage::snapshot_store::provider_usage_snapshot_path(),
            gwt_core::timestamp::UtcTimestamp::now(),
        ),
    );
}

/// Issue #4087 AC-1: the Issue cache full-refresh cadence, read from the
/// cache on disk at status time so a stopped refresh is visible next to
/// `scan_stall` in the one snapshot the PM already reads.
fn attach_issue_cache_status(
    project_root: &std::path::Path,
    status: &mut crate::IssueMonitorAgentStatus,
) {
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    status.issue_cache = Some(crate::issue_cache::issue_cache_refresh_status(
        &cache_root,
        crate::issue_cache::ISSUE_CACHE_TTL,
        gwt_core::timestamp::UtcTimestamp::now(),
    ));
}

pub(crate) fn merge_board_escalations_into_needs_human(
    project_root: &std::path::Path,
    status: &mut crate::IssueMonitorAgentStatus,
) -> serde_json::Value {
    let (escalation_store, board_available) =
        match gwt_core::coordination::load_escalation_store(project_root) {
            Ok(store) => (store, true),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "could not read the Board escalation index for issue.monitor.status"
                );
                (Default::default(), false)
            }
        };
    let escalated = escalation_store.open_owner_issue_numbers();
    let cache =
        Cache::new(crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root));
    let projected_issue_numbers = status
        .queue
        .iter()
        .chain(&status.active_launches)
        .chain(&status.needs_human)
        .copied()
        .chain(status.inbox.iter().map(|item| item.issue_number))
        .chain(escalated.iter().copied())
        .collect::<std::collections::BTreeSet<_>>();
    let closed_issue_numbers = projected_issue_numbers
        .into_iter()
        .filter(|issue_number| {
            // Issue #7851: state and revision only; loading every comment of
            // every projected Issue dominated the status read.
            let Some(meta) = cache.load_meta(IssueNumber(*issue_number)) else {
                return false;
            };
            if meta.state != "closed" {
                return false;
            }
            let cached_closed_at =
                gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&meta.updated_at).ok();
            let newer_live_open = status.inbox.iter().any(|item| {
                if item.issue_number != *issue_number
                    || item.github_state != crate::IssueMonitorIssueState::Open
                {
                    return false;
                }
                let Some(cached_closed_at) = cached_closed_at else {
                    // A malformed cached revision cannot suppress a positive
                    // live Open row from the daemon projection.
                    return true;
                };
                match item.issue_updated_at.as_deref().and_then(|value| {
                    gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(value).ok()
                }) {
                    Some(live_open_at) => live_open_at > cached_closed_at,
                    // A live Open row with a missing or malformed timestamp
                    // cannot be proven stale; fail open like a malformed
                    // cached revision so the daemon's positive Open signal
                    // is never erased by an older Closed cache entry.
                    None => true,
                }
            });
            !newer_live_open
        })
        .collect::<std::collections::BTreeSet<_>>();
    status
        .queue
        .retain(|issue_number| !closed_issue_numbers.contains(issue_number));
    status
        .active_launches
        .retain(|issue_number| !closed_issue_numbers.contains(issue_number));
    status.needs_human.retain(|issue_number| {
        !closed_issue_numbers.contains(issue_number)
            && !status.label_excluded_issues.contains(issue_number)
            && !status.released.contains(issue_number)
    });
    status
        .inbox
        .retain(|item| !closed_issue_numbers.contains(&item.issue_number));
    if status.last_error.as_ref().is_some_and(|error| {
        closed_issue_numbers
            .iter()
            .any(|issue_number| error.starts_with(&format!("issue #{issue_number}:")))
    }) {
        status.last_error = None;
    }
    // Keep the two inputs separate: an open Board request does not change
    // the monitor's lifecycle or mean that its running launch has failed.
    let monitor_needs_human = status.needs_human.clone();
    let mut board_escalations = Vec::new();
    for issue_number in escalated {
        // Issue #3602: Board is immutable coordination history, while
        // `needs_human` is a current-action projection. Suppress only when the
        // canonical cache positively proves Closed or the scan positively
        // identifies an owner outside the configured admission labels.
        // Missing/corrupt cache data otherwise deliberately fails open so an
        // unverified escalation is never hidden.
        if closed_issue_numbers.contains(&issue_number)
            || status.label_excluded_issues.contains(&issue_number)
        {
            continue;
        }
        board_escalations.push(issue_number);
        if !status.released.contains(&issue_number) && !status.needs_human.contains(&issue_number) {
            status.needs_human.push(issue_number);
        }
    }
    status.needs_human.sort_unstable();
    status.needs_human.dedup();
    status.refresh_needs_human_count(board_available && status.needs_human_count.is_some());
    // Issue #4363: an unbound window has no runtime inbox row carrying its
    // reason. Keep the Board request visible without changing runtime state.
    let mut board_escalation_details = Vec::new();
    for escalation in escalation_store.open() {
        for number in escalation.owner_issue_numbers() {
            if board_escalations.contains(&number) {
                board_escalation_details.push(serde_json::json!({
                    "issue_number": number,
                    "entry_id": escalation.entry_id,
                    "error_message": escalation.body,
                }));
            }
        }
    }
    serde_json::json!({
        "monitor": monitor_needs_human,
        "board_escalations": board_escalations,
        "board_escalation_details": board_escalation_details,
        "runtime_fields": ["inbox", "active_launches"],
        "guidance": "needs_human combines Monitor handoffs and unresolved Board requests. A Board escalation does not override the runtime state in inbox and active_launches. Clear Monitor handoffs with issue.monitor.requeue. Do not requeue an active launch to clear a Board request; resolve its escalation with board.post and params.resolves naming the blocked entry.",
    })
}

/// Issue #4413 AC-4: the `gui_status.state` of a projection this process
/// rebuilt from disk. `error` used to stand here, sending every reader after a
/// fault that had not happened.
const DEGRADED_CACHE_STATE: &str = "degraded_cache";

/// Issue #4413 AC-2: qualify an error carried by a rebuilt projection.
///
/// A live monitor reports a wiped candidate set as `Issues inbox
/// population shrank: N -> 0` (#4184). Handing back that same sentence for
/// "nobody answered, so this was rebuilt from preferences and the local Issue
/// cache" makes the outage and its own absence one response — which is how a
/// running fleet was twice reported as fully stopped, and how anyone
/// verifying the #4184 fix reads a pass and a failure identically.
fn degraded_projection_error(error: String) -> String {
    format!(
        "[{DEGRADED_CACHE_STATE}: no live Issues answered; \
         rebuilt from preferences and the local Issue cache] {error}"
    )
}

fn attach_named_monitor_launches(project_root: &Path, output: &mut serde_json::Value) {
    let active = output["active_launches"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let Some(rows) = output["inbox"].as_array_mut() else {
        return;
    };
    let mut details = Vec::new();
    for row in rows {
        let Some(number) = row["issue_number"]
            .as_u64()
            .filter(|number| active.contains(&serde_json::json!(number)))
        else {
            continue;
        };
        let window_id = row["launched_window_id"].as_str();
        let Some(session_id) = monitor_target_session(project_root, number, window_id)
            .ok()
            .flatten()
        else {
            continue;
        };
        let Ok(session) = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        ) else {
            continue;
        };
        let Some(name) = session
            .agent_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
        else {
            continue;
        };
        if session.linked_issue_number != Some(number) || session.review_dispatch {
            continue;
        }
        details.push(serde_json::json!({
            "issue_number": number, "kind": "issue", "window_id": window_id,
            "session_id": session_id, "agent_name": name, "provider": session.display_name,
        }));
        row["agent_name"] = serde_json::json!(name);
    }
    if !details.is_empty() {
        output["active_launch_details"] = serde_json::json!(details);
    }
}

fn run_monitor_status<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    // Physical observations are separate from Monitor admission reservations.
    let inventory = crate::session_inventory::observe_sessions(
        &project_root,
        &gwt_core::paths::gwt_sessions_dir(),
    );
    let (mut status, capacity) =
        load_monitor_agent_status(&project_root, inventory.sessions.len())?;
    attach_github_budget(&mut status);
    attach_verification_capacity(&mut status);
    attach_disk_space(&project_root, &mut status);
    attach_build_artifact_gc(&project_root, &mut status);
    attach_pm_wake_stall(&project_root, &mut status);
    attach_memory_pressure(&mut status);
    attach_spotlight(&mut status);
    attach_provider_usage(&mut status);
    attach_issue_cache_status(&project_root, &mut status);
    let needs_human_authority =
        merge_board_escalations_into_needs_human(&project_root, &mut status);
    let mut output =
        serde_json::to_value(&status).map_err(|error| io_as_api_error(io::Error::other(error)))?;
    if !status.needs_human.is_empty() {
        output["needs_human_authority"] = needs_human_authority;
    }
    output["project_root"] = serde_json::json!(project_root);
    output["caller_host_identity"] = serde_json::json!(crate::process::current_host_identity());
    output["reliability"] =
        super::reliability::load_report(&project_root, gwt_core::timestamp::UtcTimestamp::now());
    let prefs = crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
        &project_root,
    ))
    .map_err(io_as_api_error)?;
    output["priority_order"] = serde_json::json!(prefs.priority_order);
    attach_priority_reason_note(&mut output, &prefs);
    output["monitor_runtime_stop_requests"] =
        serde_json::json!(prefs.monitor_runtime_stop_requests);
    output["config_token"] = serde_json::json!(prefs.config_token());
    output["saved_config"] = prefs.config_observation();
    attach_monitor_admission_diagnostics(&mut output, &status, &prefs);
    match monitor_launch_admission_hold(Some(&project_root), &prefs) {
        Ok(Some(hold)) => {
            if prefs.enabled {
                output["stall_reason"] =
                    serde_json::json!(crate::IssueMonitorStallReason::UpdateDrain);
                for (index, row) in status.inbox.iter().enumerate() {
                    if row.state == crate::MonitorInboxState::Queued {
                        let prior = output["inbox"][index]["exclusion_reason"]
                            .as_str()
                            .unwrap_or_default();
                        let detail = hold["detail"].as_str().unwrap_or("update_drain");
                        output["inbox"][index]["exclusion_reason"] = if prior.is_empty() {
                            detail.to_string()
                        } else {
                            format!("{prior}; {detail}")
                        }
                        .into();
                    }
                }
            }
            output["host_update_drain"] = hold;
        }
        Ok(None) => {}
        Err(error) => output["host_update_drain_error"] = error.to_string().into(),
    }
    // Keep released, unsettled launches observable without reading every queued
    // owner's ledger or changing Monitor/ECR state during a status read.
    let execution_generations = status
        .active_launches
        .iter()
        .copied()
        .chain(status.inbox.iter().filter_map(|row| {
            matches!(
                row.state,
                crate::MonitorInboxState::Launched | crate::MonitorInboxState::NeedsHuman
            )
            .then_some(row.issue_number)
            .or_else(|| row.last_activity_at.as_ref().map(|_| row.issue_number))
        }))
        .chain(prefs.autonomous_records.iter().filter_map(|record| {
            (record.last_heartbeat.is_some()
                && prefs
                    .terminal_queue_exclusions
                    .get(&crate::process::current_hostname())
                    .is_some_and(|excluded| excluded.contains(&record.issue_number)))
            .then_some(record.issue_number)
        }))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|number| {
            let diagnosis = crate::cli::execution_state::diagnose_owner_without_settlement_recheck(
                &project_root,
                crate::cli::execution_state::ExecutionOwnerKey {
                    kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
                    number,
                },
            );
            diagnosis
                .generation_id
                .is_some()
                .then_some((number, diagnosis))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    if !execution_generations.is_empty() {
        output["execution_generations"] = serde_json::to_value(execution_generations)
            .map_err(|error| io_as_api_error(io::Error::other(error)))?;
    }
    if let Some(mut drain) = prefs.effective_update_drain().cloned() {
        let wait = gwt_core::update::load_update_wait_observation(&project_root).filter(|wait| {
            wait.version == drain.version
                && matches!((
                    gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&wait.observed_at),
                    gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&drain.since),
                ), (Ok(observed), Ok(since)) if observed >= since)
        });
        if let Some(blockers) = wait.as_ref().and_then(|wait| {
            serde_json::from_str::<Vec<crate::update_drain::UpdateBlocker>>(&wait.reason).ok()
        }) {
            drain.blocking = blockers;
        }
        let notify_at = i64::try_from(prefs.autonomous_tuning.update_drain_notify_after_secs)
            .ok()
            .filter(|delay| *delay > 0)
            .and_then(|delay| {
                gwt_core::timestamp::shift_rfc3339(&drain.since, time::Duration::seconds(delay))
            });
        let waiting_for = crate::update_drain::drain_waiting_for(
            &drain.blocking,
            wait.as_ref().map(|wait| wait.reason.as_str()),
            drain.reason == crate::IssueMonitorUpdateDrainReason::Manual,
        );
        output["update_drain_evaluation"] = serde_json::json!({
            "waiting_for": waiting_for,
            "observed_at": wait.as_ref().map(|wait| &wait.observed_at),
            "next_evaluation_at": wait.as_ref().and_then(|wait| wait.next_evaluation_at.as_ref()),
            "notify_at": notify_at,
            "waiting_window_count": drain.blocking.iter().filter(|blocker| matches!(
                blocker, crate::update_drain::UpdateBlocker::ActivePane { .. }
            )).count(),
            "release": if drain.reason == crate::IssueMonitorUpdateDrainReason::Auto {
                format!("release.update.defer {}", serde_json::json!({"version": drain.version}))
            } else { crate::UPDATE_DRAIN_RELEASE_OPERATION.to_string() },
        });
        let drain = serde_json::to_value(drain).expect("update drain serializes");
        output["update_drain"] = drain.clone();
        if let Some(gui) = output["gui_status"].as_object_mut() {
            gui.insert("update_drain".into(), drain);
        }
    }
    let mut effective_queue = prefs
        .terminal_queues
        .get(&crate::process::current_hostname())
        .cloned()
        .unwrap_or_default();
    effective_queue
        .entries
        .retain(|entry| !status.label_excluded_issues.contains(&entry.number));
    output["urgent_queue"] = serde_json::to_value(prefs.urgent_queue.projection(
        &effective_queue,
        &prefs.priority_order,
        prefs.priority_launch_now,
    ))
    .expect("urgent queue serializes");
    output["active_session_count"] = serde_json::json!(inventory.sessions.len());
    if let Some(capacity) = capacity {
        output["launch_capacity"] = capacity;
    }
    output["worktree_sessions"] = serde_json::json!(inventory.worktree_sessions());
    output["duplicate_worktree_sessions"] =
        serde_json::json!(inventory.duplicate_worktree_sessions());
    output["session_observation"] = serde_json::json!({
        "complete": inventory.uncertainties.is_empty(),
        "uncertainties": inventory.uncertainties,
    });
    output["active_sessions"] = serde_json::json!(inventory.sessions);
    attach_monitor_accounting_diagnostics(&mut output, &status.inbox, &inventory.sessions);
    // `kind` in occupancy/failure diagnostics has an existing, different
    // meaning. Add resource metadata only to the primary Issue inventory.
    for pointer in ["/inbox", "/urgent_queue/entries"] {
        if let Some(rows) = output
            .pointer_mut(pointer)
            .and_then(serde_json::Value::as_array_mut)
        {
            for row in rows {
                row["kind"] = "issue".into();
            }
        }
    }
    attach_named_monitor_launches(&project_root, &mut output);
    out.push_str(
        &serde_json::to_string(&output)
            .map_err(|error| io_as_api_error(io::Error::other(error)))?,
    );
    out.push('\n');
    Ok(0)
}

/// Issue #5002 AC-5/AC-6: explain admission authority even with free slots,
/// and put a live-session disagreement on the affected inbox row.
fn attach_monitor_accounting_diagnostics(
    output: &mut serde_json::Value,
    inbox: &[crate::issue_monitor::IssueMonitorInboxSummary],
    sessions: &[crate::session_inventory::SessionObservation],
) {
    output["slot_accounting_authority"] = serde_json::json!({
        "admission_fields": ["occupied_slot_count", "pending_claim_issues"],
        "lifecycle_fields": ["active_launches", "inbox"],
        "session_observation_field": "active_sessions",
        "reservation_snapshot": "before_control_and_closed_issue_reconciliation",
        "guidance": "occupied_slot_count is authoritative for admission and includes implementation reservations and observed processes, review windows, and unassigned Monitor panes; pending_claim_issues reserve remaining slots. Older publishers without occupied_slot_count use active_launches plus review_windows. Top-level active_launches and inbox describe the reconciled control lifecycle; active_sessions are physical observations. Admission reservations precede control and closed-Issue reconciliation, so inbox row counts and session_row_mismatch do not override the admission count.",
    });
    let report = session_row_mismatch(inbox, sessions);
    if let (Some(mismatches), Some(rows)) = (
        report["working_without_active_row"].as_array(),
        output["inbox"].as_array_mut(),
    ) {
        for mismatch in mismatches {
            if let Some(row) = rows
                .iter_mut()
                .find(|row| row["issue_number"] == mismatch["issue_number"])
            {
                let diagnostic = "working_without_active_row: a live Session is observed while this inbox row is neither launched nor launching; inspect active_sessions and slot_accounting_authority";
                let reason = match row["exclusion_reason"]
                    .as_str()
                    .filter(|reason| !reason.is_empty())
                {
                    Some(existing) => format!("{existing}; {diagnostic}"),
                    None => diagnostic.to_string(),
                };
                row["exclusion_reason"] = reason.into();
            }
        }
    }
    output["session_row_mismatch"] = report;
}

/// Issue #4248 AC-5: show saturation and its inputs without changing admission
/// or mistaking physical process observations for the monitor's reservations.
fn launch_capacity(
    status: &crate::IssueMonitorAgentStatus,
    active_session_count: usize,
    configured_max_active: usize,
) -> Option<serde_json::Value> {
    let occupied = status
        .occupied_slot_count
        .unwrap_or_else(|| status.active_launches.len() + status.review_windows.len());
    let reserved = occupied + status.pending_claim_issues.as_ref().map_or(0, Vec::len);
    let admission_saturated = reserved >= configured_max_active;
    if !admission_saturated && active_session_count < configured_max_active {
        return None;
    }
    Some(serde_json::json!({
        "reason": if admission_saturated { "max_active_saturated" } else { "active_sessions_at_capacity" },
        "reported_max_active": status.max_active,
        "configured_max_active": configured_max_active,
        "source": status.source,
        "reserved_slot_count": reserved,
        "admission_saturated": admission_saturated,
        "active_session_count": active_session_count,
        "implementation_launches": status.active_launches,
        "review_windows": status.review_windows,
        "pending_claim_issues": status.pending_claim_issues,
        "reservation_snapshot": "before_control_and_closed_issue_reconciliation",
        "session_details_field": "active_sessions",
        "guidance": "Reservations and reported_max_active come from one Monitor snapshot before control identity and closed-Issue action reconciliation. Reservations are occupied_slot_count plus pending_claim_issues (older publishers use active_launches plus review_windows). Top-level active_launches and inbox remain the control authority; configured_max_active is the current effective limit from durable mode and current machine capacity. Reported owners may include stale or closed rows. Physical active_sessions are separate observations, not an admission counter. Inspect active_sessions and session_row_mismatch; do not requeue running work to free capacity.",
    }))
}

/// Issue #4862: where the inbox row and the live sessions disagree.
///
/// The Kanban column follows the row's `monitor_state`, so a row that stops
/// saying `launched` moves its card out of Active — even when an agent is still
/// working in that Issue's worktree. The PM has had to join three separate
/// reads (the row, `pane.list`, and `worktree_sessions`) to notice, and once
/// came close to orphaning a window that was mid-task. Report the disagreement
/// where both sides are already in scope.
///
/// Both directions matter and they fail differently:
/// `working_without_active_row` hides progress and invites a duplicate launch;
/// `active_row_without_session` holds a slot for a window that is gone.
fn session_row_mismatch(
    inbox: &[crate::issue_monitor::IssueMonitorInboxSummary],
    sessions: &[crate::session_inventory::SessionObservation],
) -> serde_json::Value {
    use crate::issue_monitor::MonitorInboxState;
    let live: std::collections::BTreeSet<u64> = sessions
        .iter()
        .filter_map(|session| session.issue_number)
        .collect();
    let mut working_without_active_row = Vec::new();
    let mut active_row_without_session = Vec::new();
    for row in inbox {
        let row_claims_a_window = matches!(
            row.state,
            MonitorInboxState::Launched | MonitorInboxState::Launching
        );
        let has_live_session = live.contains(&row.issue_number);
        if has_live_session && !row_claims_a_window {
            working_without_active_row.push(serde_json::json!({
                "issue_number": row.issue_number,
                "state": row.state,
            }));
        }
        // A `launching` row legitimately has no session yet, so only a row that
        // already claims a bound window counts as a phantom.
        if !has_live_session && matches!(row.state, MonitorInboxState::Launched) {
            active_row_without_session.push(serde_json::json!({
                "issue_number": row.issue_number,
                "launched_window_id": row.launched_window_id,
            }));
        }
    }
    // Issue #7630 AC-5: name the Sessions an automatic restore brought back,
    // and whether an inbox row still tracks them. A restored Session with no
    // row has nobody looking after it. Informational: it does not change
    // `consistent`, because the resident PM is restored without an Issue too.
    let automatic_restore_sessions = sessions
        .iter()
        .filter(|session| session.launch_origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore)
        .map(|session| {
            serde_json::json!({
                "session_id": session.session_id,
                "issue_number": session.issue_number,
                "worktree_path": session.worktree_path,
                "launch_origin": session.launch_origin,
                "has_inbox_row": session.issue_number.is_some_and(|issue| {
                    inbox.iter().any(|row| row.issue_number == issue)
                }),
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "consistent": working_without_active_row.is_empty()
            && active_row_without_session.is_empty(),
        "working_without_active_row": working_without_active_row,
        "active_row_without_session": active_row_without_session,
        "automatic_restore_sessions": automatic_restore_sessions,
    })
}

/// Issues projection `issue.monitor.status` reports: the daemon's
/// published status while one is live, otherwise a projection rebuilt from
/// prefs and the local Issue cache.
pub(crate) fn load_monitor_agent_status(
    project_root: &std::path::Path,
    active_session_count: usize,
) -> Result<(crate::IssueMonitorAgentStatus, Option<serde_json::Value>), SpecOpsError> {
    let published = crate::daemon_publisher::read_issue_monitor_status(project_root)
        .map_err(|error| io_as_api_error(io::Error::other(error.to_string())))?;
    monitor_agent_status_from_published(project_root, active_session_count, published)
}

/// [`load_monitor_agent_status`] for a caller that has just read the daemon's
/// published status itself; `published` is that answer.
pub(crate) fn monitor_agent_status_from_published(
    project_root: &std::path::Path,
    active_session_count: usize,
    published: Option<serde_json::Value>,
) -> Result<(crate::IssueMonitorAgentStatus, Option<serde_json::Value>), SpecOpsError> {
    let published = published
        .map(serde_json::from_value::<crate::IssueMonitorAgentStatus>)
        .transpose()
        .map_err(|error| io_as_api_error(io::Error::other(error)))?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project_root);
    let prefs = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let mut authority =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs.clone());
    crate::issue_monitor_worker::bind_issue_monitor_source_repository(&mut authority, project_root);
    refresh_monitor_capacity(
        &mut authority,
        project_root,
        published.as_ref().map(|status| status.max_active),
    );
    let configured_max_active = authority.effective_max_active_agents();
    if let Some(mut status) = published {
        // Issue #4413 AC-1: a live monitor answered. Stamped here rather than
        // trusted from the payload so a pre-#4413 publication — which only a
        // live monitor could have produced — is labelled the same way.
        status.source = crate::IssueMonitorStatusSource::Daemon;
        // Preserve legacy publisher reservations before control reconciliation
        // replaces active_launches with durable, actionable identities.
        if status.occupied_slot_count.is_none() {
            status.occupied_slot_count =
                Some(status.active_launches.len() + status.review_windows.len());
        }
        // Keep reported counts and owners together before current capacity,
        // durable identity, and closed-Issue action reconciliation.
        let capacity = launch_capacity(&status, active_session_count, configured_max_active);
        let capacity_status = authority.agent_status();
        status.agent_capacity = capacity_status.agent_capacity.clone();
        status.max_active_agents_override = capacity_status.max_active_agents_override;
        status.max_active_last_change = capacity_status.max_active_last_change.clone();
        status.max_active = capacity_status.max_active;
        if let Some(gui) = status.gui_status.as_mut() {
            gui.agent_capacity = capacity_status.agent_capacity;
            gui.max_active_agents_override = capacity_status.max_active_agents_override;
            gui.max_active_last_change = capacity_status.max_active_last_change;
            gui.max_active_agents = capacity_status.max_active;
        }
        attach_monitor_control_identity(&authority, &mut status);
        return Ok((status, capacity));
    }
    // Issue #3633 AC-5: the only durable evidence of the real scan cadence.
    // Reaching this branch at all means no live daemon holds the projection.
    let mut monitor = authority.clone();
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    let candidates = crate::issue_monitor_worker::load_cached_issue_monitor_candidates(&cache_root)
        .map_err(|error| io_as_api_error(io::Error::other(error)))?;
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    crate::scan_issue_monitor_candidates(&mut monitor, &candidates, &now);
    // Rebuilding the queue from the local Issue cache is a projection, not a
    // scan: nothing was fetched and nothing was claimed. Stamping it as a scan
    // (this used to report the literal string `gwtd-status`) told every reader
    // the monitor had just run, which is exactly how a permanently stopped
    // monitor kept looking healthy.
    monitor.restore_persisted_last_scan_at(prefs.last_scan_at.clone());
    monitor.restore_persisted_scan_diagnostics(&prefs);
    // Serialize through the same projection as the daemon branch above. The
    // offline fallback used to hand-roll an equivalent JSON object, so every
    // field added to the snapshot had to be added twice or the two branches
    // would silently disagree about what a caller can rely on.
    let mut status = monitor.agent_status_at(&now);
    status.source = crate::IssueMonitorStatusSource::DegradedCache;
    let capacity = launch_capacity(&status, active_session_count, configured_max_active);
    attach_monitor_control_identity(&authority, &mut status);
    mark_degraded_cache_projection(&mut status);
    Ok((status, capacity))
}

fn refresh_monitor_capacity(
    authority: &mut crate::IssueMonitorState,
    project_root: &std::path::Path,
    published_limit: Option<usize>,
) {
    if authority.max_active_agents_override().is_none() {
        if let Some(limit) = published_limit {
            authority.config.max_active = limit;
        }
    }
    authority.refresh_agent_capacity(project_root);
}

/// Issue #4413: label a projection this process rebuilt from preferences and
/// the local Issue cache, so no reader can mistake it for a census.
///
/// The numbers stay as they are — they are the best this process can see — but
/// every field a reader uses to conclude "the fleet stopped" has to be
/// distinguishable from the same field under a live monitor. Left unlabelled,
/// the two are one response: on 2026-09-15 this shape was reported as a total
/// fleet outage while thirteen agent windows were committing and a PR landed.
fn mark_degraded_cache_projection(status: &mut crate::IssueMonitorAgentStatus) {
    status.source = crate::IssueMonitorStatusSource::DegradedCache;
    status.refresh_needs_human_count(false);
    // AC-3: preferences are what a stopped monitor stops maintaining, so an
    // empty list here is "no launch recorded", not "no launch running".
    status.active_launches_incomplete = true;
    // Issue #4249: only prefs are read here, so `disabled` is known but
    // whether a GUI is attached — and every gate after it — is not.
    if status.stall_reason != Some(crate::IssueMonitorStallReason::Disabled) {
        status.stall_reason = Some(crate::IssueMonitorStallReason::Unknown);
        // No live monitor answered, so whether a window is open is not known.
        for row in &mut status.inbox {
            row.start_waits
                .retain(|wait| wait.code != crate::issue_monitor::IssueStartWaitCode::WindowClosed);
        }
        status.gui_action = None;
    }
    status.last_error = status.last_error.take().map(degraded_projection_error);
    if let Some(view) = status.gui_status.as_mut() {
        view.last_error = view.last_error.take().map(degraded_projection_error);
        // AC-4: nothing faulted. There is simply no live monitor to ask, and
        // `error` sends the reader hunting a failure that did not happen.
        if view.state == "error" {
            view.state = DEGRADED_CACHE_STATE.to_string();
        }
    }
}

/// Issue #3732: stop/failover load this durable state without scanning. Neither
/// an older daemon publication nor a cache-only scan may supply their identity.
fn attach_monitor_control_identity(
    authority: &crate::IssueMonitorState,
    status: &mut crate::IssueMonitorAgentStatus,
) {
    let published_active = std::mem::take(&mut status.active_launches);
    status.active_launches = authority.active_issue_numbers();
    status.released = authority.agent_status().released;
    let prefs = authority.prefs();
    let mut lifecycle = authority.clone();
    let mut changed = Vec::new();
    for row in &mut status.inbox {
        let active = status.active_launches.contains(&row.issue_number);
        let claim_id = active
            .then(|| authority.live_claim_id(row.issue_number))
            .flatten();
        let delivery_id = active
            .then(|| authority.pending_launch_delivery_id(row.issue_number))
            .flatten();
        let window_id = active
            .then(|| authority.launched_window_id(row.issue_number))
            .flatten();
        // Issue #4783 AC-R3: missing launch identity is not a queue decision.
        // Keep the daemon's lifecycle unless durable state records a change.
        let durable_decision = active
            || status.released.contains(&row.issue_number)
            || prefs
                .queued_launch_session_strategies
                .get(&row.issue_number)
                == Some(&crate::IssueMonitorLaunchSessionStrategy::FreshRequired)
            || prefs.merged_issues.contains(&row.issue_number)
            || prefs
                .failed_issues
                .iter()
                .any(|failed| failed.issue_number == row.issue_number)
            || prefs
                .released_failures
                .iter()
                .any(|release| release.issue_number == row.issue_number);
        if durable_decision
            && (published_active.contains(&row.issue_number) != active
                || (status.released.contains(&row.issue_number)
                    && row.state != crate::MonitorInboxState::Released)
                || (!active
                    && matches!(
                        row.state,
                        crate::MonitorInboxState::Launched | crate::MonitorInboxState::Launching
                    ))
                || row.claim_id != claim_id
                || row.delivery_id != delivery_id
                || row.launched_window_id != window_id)
        {
            lifecycle.record_candidate(crate::IssueMonitorIssue {
                author_login: None,
                number: row.issue_number,
                title: String::new(),
                labels: Vec::new(),
                state: row.github_state,
                body: None,
                url: None,
                readiness: row.readiness,
                updated_at: row.issue_updated_at.clone(),
            });
            changed.push(row.issue_number);
        }
        row.claim_id = claim_id;
        row.delivery_id = delivery_id;
        row.launched_window_id = window_id;
    }
    for number in &status.active_launches {
        if !status.inbox.iter().any(|row| row.issue_number == *number) {
            lifecycle.record_candidate(crate::IssueMonitorIssue {
                author_login: None,
                number: *number,
                title: String::new(),
                labels: Vec::new(),
                state: crate::IssueMonitorIssueState::Open,
                body: None,
                url: None,
                readiness: crate::IssueMonitorReadiness::default(),
                updated_at: None,
            });
            changed.push(*number);
        }
    }
    // Reuse the monitor's lifecycle projection only where launch authority
    // changed; unrelated queue decisions and runtime telemetry remain live.
    let durable = lifecycle.agent_status();
    status.max_active = durable.max_active;
    for current in durable.inbox {
        if let Some(row) = status
            .inbox
            .iter_mut()
            .find(|row| row.issue_number == current.issue_number)
        {
            row.state = current.state;
            row.error_message = current.error_message;
            row.waiting = current.waiting;
            row.steering = current.steering;
        } else {
            status.inbox.push(current);
        }
    }
    status
        .needs_human
        .retain(|number| !changed.contains(number));
    status.needs_human.extend(
        durable
            .needs_human
            .into_iter()
            .filter(|number| changed.contains(number)),
    );
    status.refresh_needs_human_count(status.needs_human_count.is_some());
}

/// Issue #3478 (AC-9): the questions autonomous executions are parked on.
///
/// Reads the control plane directly rather than the daemon status projection:
/// this must answer "what is blocking the queue" even when no daemon is
/// running, which is exactly when a human is most likely to be looking.
fn run_monitor_questions<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let prefs = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let questions = prefs
        .autonomous_handoffs
        .iter()
        .filter(|handoff| handoff.is_open())
        .collect::<Vec<_>>();
    out.push_str(
        &serde_json::to_string(&serde_json::json!({ "questions": questions }))
            .map_err(|error| io_as_api_error(io::Error::other(error)))?,
    );
    out.push('\n');
    Ok(0)
}

/// Issue #3478 (AC-5): register a human answer for one parked question.
///
/// Fail-closed on an unknown or already-answered handoff: reporting success for
/// an answer that reaches nobody would leave the Issue parked forever while the
/// human believes they unblocked it.
fn run_monitor_question_answer<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    handoff_id: &str,
    answer: &str,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    if answer.trim().is_empty() {
        return Err(io_as_api_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "answer must not be empty",
        )));
    }
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let (_, issue_number) = crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
        let mut candidate = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        if !candidate.answer_autonomous_handoff(handoff_id, answer, &now) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no open Issues question with handoff_id {handoff_id}"),
            ));
        }
        let issue_number = candidate
            .autonomous_handoffs()
            .iter()
            .find(|handoff| handoff.handoff_id == handoff_id)
            .map(|handoff| handoff.issue_number);
        // Only the handoff queue moves here. The driver owns un-parking the
        // Issue and re-arming its launch, so an answer registered while the
        // daemon is down is applied on its next scan instead of being lost.
        prefs.autonomous_handoffs = candidate.prefs().autonomous_handoffs;
        Ok(issue_number)
    })
    .map_err(io_as_api_error)?;
    out.push_str(
        &serde_json::json!({
            "handoff_id": handoff_id,
            "issue_number": issue_number,
            "answered_at": now,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

/// Compare under the prefs writer lock, before changing either stored order.
fn check_expected_priority_order(current: &[u64], expected: Option<&[u64]>) -> io::Result<()> {
    if expected.is_some_and(|expected| expected != current) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "priority_order changed since observation; re-read issue.monitor.status and reconsider the full order before retrying",
        ));
    }
    Ok(())
}

fn record_priority_reason(
    prefs: &mut crate::IssueMonitorPrefs,
    reason: Option<&str>,
) -> io::Result<()> {
    if let Some(reason) = reason {
        if reason.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "reason must not be empty",
            ));
        }
        prefs.priority_reason_note = Some(crate::issue_monitor::IssueMonitorPriorityReasonNote {
            reason: reason.to_string(),
            priority_order: prefs.priority_order.clone(),
            recorded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
        });
    }
    Ok(())
}

fn attach_priority_reason_note(output: &mut serde_json::Value, prefs: &crate::IssueMonitorPrefs) {
    output["priority_reason_note"] = serde_json::json!(prefs.priority_reason_note);
    output["priority_reason_matches_order"] = serde_json::json!(prefs
        .priority_reason_note
        .as_ref()
        .map(|note| note.priority_order == prefs.priority_order));
}

fn run_monitor_priority_move<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_priority_order: Option<&[u64]>,
    reason: Option<&str>,
    number: u64,
    position: IssueMonitorPriorityPosition,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let (prefs, ()) = crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
        check_expected_priority_order(&prefs.priority_order, expected_priority_order)?;
        prefs.priority_order.retain(|existing| *existing != number);
        let index = match position {
            IssueMonitorPriorityPosition::Head => 0,
            IssueMonitorPriorityPosition::Index(index) => index,
        };
        if index > prefs.priority_order.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "position {index} is outside priority_order length {}",
                    prefs.priority_order.len()
                ),
            ));
        }
        prefs.priority_order.insert(index, number);
        reorder_local_terminal_queue_by_priority(prefs);
        record_priority_reason(prefs, reason)?;
        Ok(())
    })
    .map_err(io_as_api_error)?;
    out.push_str(&monitor_priority_reply(&project_root, &prefs, &[number]).to_string());
    out.push('\n');
    Ok(0)
}

/// Issue #5079: admission walks this host's stored terminal queue, never
/// `priority_order`, so a priority write that left the queue untouched was
/// acknowledged and then ignored — the scan kept launching in `queued_at`
/// order. Sorting the stored entries here makes the written order the launch
/// order: listed Issues first in `priority_order`, the rest in their existing
/// (queued) order. The sort is stable, so unlisted entries keep their place.
fn reorder_local_terminal_queue_by_priority(prefs: &mut crate::IssueMonitorPrefs) {
    prefs.priority_launch_now = None;
    let Some(queue) = prefs
        .terminal_queues
        .get_mut(&crate::process::current_hostname())
    else {
        return;
    };
    let order = &prefs.priority_order;
    queue.entries.sort_by_key(|entry| {
        order
            .iter()
            .position(|number| *number == entry.number)
            .unwrap_or(usize::MAX)
    });
}

/// Issue #4231 AC-5: `priority_order` stores the order for Monitor candidates,
/// including those not yet tracked; it never adds one to the queue. Answering
/// only `ok: true` and the new order read as "queued" to the PM, so the reply says so and names the
/// placed numbers that have no inbox row. `not_in_inbox` is omitted when the
/// status cannot be read: the order is already persisted, and failing the
/// call now would report a write that happened as one that did not.
fn monitor_priority_reply(
    project_root: &std::path::Path,
    prefs: &crate::IssueMonitorPrefs,
    placed: &[u64],
) -> serde_json::Value {
    let mut reply = serde_json::json!({
        "priority_order": prefs.priority_order,
        "note": "priority_order stores the preferred order for Monitor candidates, including before an inbox row exists; it does not enqueue or change eligibility. not_in_inbox lists Issues with no current inbox row.",
    });
    attach_priority_reason_note(&mut reply, prefs);
    if let Ok((status, _)) = load_monitor_agent_status(project_root, 0) {
        let not_in_inbox = placed
            .iter()
            .filter(|number| !status.inbox.iter().any(|row| row.issue_number == **number))
            .map(|number| {
                let reason = if status.closure_held.contains(number) {
                    "closure_held"
                } else {
                    "no_inbox_row"
                };
                serde_json::json!({"issue_number": number, "reason": reason})
            })
            .collect::<Vec<_>>();
        reply["not_in_inbox"] = serde_json::Value::Array(not_in_inbox);
    }
    reply
}

fn run_monitor_priority_set<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_priority_order: Option<&[u64]>,
    reason: Option<&str>,
    issue_numbers: &[u64],
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let (prefs, ()) = crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
        check_expected_priority_order(&prefs.priority_order, expected_priority_order)?;
        prefs.priority_order = issue_numbers.to_vec();
        reorder_local_terminal_queue_by_priority(prefs);
        record_priority_reason(prefs, reason)?;
        Ok(())
    })
    .map_err(io_as_api_error)?;
    out.push_str(&monitor_priority_reply(&project_root, &prefs, issue_numbers).to_string());
    out.push('\n');
    Ok(0)
}

fn run_monitor_schedule<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    action: crate::issue_monitor::AgentScheduleAction,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    match &action {
        crate::issue_monitor::AgentScheduleAction::Read => {}
        crate::issue_monitor::AgentScheduleAction::Assign { .. } => {
            guard_assignment_authority(&root, "issue.monitor.schedule.assign")?;
        }
        crate::issue_monitor::AgentScheduleAction::Reassign { .. } => {
            guard_assignment_authority(&root, "issue.monitor.schedule.reassign")?;
        }
    }
    let schedule = crate::issue_monitor::mutate_project_agent_schedule(
        &root,
        &gwt_core::paths::gwt_sessions_dir(),
        action,
    )
    .map_err(|error| io_as_api_error(io::Error::other(error)))?;
    out.push_str(&serde_json::to_string(&schedule).map_err(super::serde_as_api_error)?);
    out.push('\n');
    Ok(0)
}

fn run_monitor_start_gate<E: CliEnv>(
    env: &E,
    project_root: Option<&Path>,
    action: super::StartGateAction,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    use super::StartGateAction;
    let root = issue_monitor_project_root(env, project_root)?;
    let reply = match action {
        StartGateAction::Read => serde_json::to_value(
            crate::issue_monitor::read_start_gate(&root).map_err(io_as_api_error)?,
        ),
        StartGateAction::ProposeFirstOrder { order } => {
            guard_assignment_authority(&root, "issue.monitor.first_order.propose")?;
            serde_json::to_value(
                crate::issue_monitor::propose_first_order(&root, &order)
                    .map_err(io_as_api_error)?,
            )
        }
        StartGateAction::AskAboutOutsideIssue {
            issue_number,
            summary,
        } => {
            guard_assignment_authority(&root, "issue.monitor.outside_issue.ask")?;
            serde_json::to_value(
                crate::issue_monitor::ask_about_outside_issue(&root, issue_number, &summary)
                    .map_err(io_as_api_error)?,
            )
        }
    }
    .map_err(super::serde_as_api_error)?;
    out.push_str(&reply.to_string());
    out.push('\n');
    Ok(0)
}

fn run_monitor_assignment<E: CliEnv>(
    env: &E,
    project_root: Option<&Path>,
    action: crate::assignment_scope::AssignmentScopeAction,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    if action != crate::assignment_scope::AssignmentScopeAction::Read
        && !super::pm::caller_is_registered_pm(&root)
    {
        return Err(SpecOpsError::Validation(
            "Assignments are changed by the registered project PM".into(),
        ));
    }
    let snapshot = crate::assignment_scope::mutate_assignment_scope(
        &root,
        &gwt_core::paths::gwt_sessions_dir(),
        action,
    )
    .map_err(|error| io_as_api_error(io::Error::other(error)))?;
    out.push_str(&serde_json::to_string(&snapshot).map_err(super::serde_as_api_error)?);
    out.push('\n');
    Ok(0)
}

fn run_monitor_switch<E: CliEnv>(
    env: &E,
    project_root: Option<&Path>,
    action: crate::issue_monitor::AgentSwitchAction,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    if !matches!(
        &action,
        crate::issue_monitor::AgentSwitchAction::Read { .. }
    ) && !super::pm::caller_is_registered_pm(&root)
    {
        return Err(SpecOpsError::Validation(
            "Switch requests and cancellations require the registered project PM".into(),
        ));
    }
    let snapshot = crate::issue_monitor::mutate_project_agent_switch_as_pm(
        &root,
        &gwt_core::paths::gwt_sessions_dir(),
        action,
    )
    .map_err(|error| io_as_api_error(io::Error::other(error)))?;
    out.push_str(&serde_json::to_string(&snapshot).map_err(super::serde_as_api_error)?);
    out.push('\n');
    Ok(0)
}

fn switch_ack_runtime_for_caller(
    prefs: &crate::IssueMonitorPrefs,
    operation_id: &str,
    caller: &gwt_agent::SessionExecutionIdentity,
) -> io::Result<crate::issue_monitor::IssueMonitorRuntimeStopRequest> {
    let intent = prefs
        .agent_switch_intents
        .get(operation_id)
        .ok_or_else(|| io::Error::other("Unknown switch operation"))?;
    let stop = intent
        .runtime_stop
        .as_ref()
        .ok_or_else(|| io::Error::other("Switch checkpoint has no captured runtime identity"))?;
    if stop.execution_identity != *caller
        || intent.source.assignment.session_id.as_deref() != Some(caller.session_id.as_str())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Only the exact source Session execution identity may acknowledge this switch",
        ));
    }
    Ok(stop.clone())
}

fn verify_switch_ack_runtime(
    saved: &crate::issue_monitor::IssueMonitorRuntimeStopRequest,
    observed: Option<&crate::issue_monitor::IssueMonitorRuntimeStopRequest>,
) -> io::Result<()> {
    if observed != Some(saved) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The captured source runtime is no longer exactly observable; checkpoint acknowledgement was refused"));
    }
    Ok(())
}

fn verify_switch_ack_host_proof(
    probe: super::host_contract::HostContractProbe,
    request: &crate::AgentHostContractRequest,
    caller: &gwt_agent::SessionExecutionIdentity,
) -> io::Result<()> {
    let generation = match &probe {
        super::host_contract::HostContractProbe::Answered(receipt) => {
            Some(receipt.capability_generation)
        }
        _ => None,
    };
    let verdict = super::host_contract::classify_for_session(probe, request, &caller.session_id);
    if !verdict.is_compatible() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Source ACK Host capability proof was refused ({})",
                verdict.outcome.code()
            ),
        ));
    }
    if generation != Some(caller.execution_binding.capability_generation) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Source ACK Host capability generation does not match its exact execution binding",
        ));
    }
    Ok(())
}

fn run_monitor_switch_ack<E: CliEnv>(
    env: &E,
    operation_id: &str,
    head: &str,
    work_id: &str,
    board_entry_id: &str,
    resume_condition: Option<crate::issue_monitor::AgentSwitchResumeCondition>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .ok()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            SpecOpsError::Validation(
                "Switch checkpoint acknowledgement requires the ambient source Session".into(),
            )
        })?;
    let context = crate::agent_project_state::resolve_execution_recovery_context(
        env.repo_path(),
        &session_id,
    )
    .map_err(|error| io_as_api_error(io::Error::other(error.to_string())))?;
    let identity = gwt_agent::SessionExecutionIdentity::from_session(context.session())
        .map_err(|error| io_as_api_error(io::Error::other(error)))?
        .ok_or_else(|| {
            SpecOpsError::Validation(
                "Switch checkpoint acknowledgement requires a bound source Session".into(),
            )
        })?;
    // Unlike generation preflight, source ACKs have no unbridged or Host bypass.
    let target = crate::daemon_runtime::HookForwardTarget::from_env_strict()
        .map_err(|_| SpecOpsError::Validation("Source ACK requires a complete authenticated Host bridge; the bridge environment is malformed".into()))?
        .ok_or_else(|| SpecOpsError::Validation("Source ACK requires a complete authenticated Host bridge; no local fallback is allowed".into()))?;
    let request = super::host_contract::request_for("issue.monitor.switch.ack");
    let probe = crate::daemon_runtime::fetch_host_contract_via_agent_bridge(&target, &request);
    verify_switch_ack_host_proof(probe, &request, &identity).map_err(io_as_api_error)?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(context.project_state_root());
    let initial = crate::load_issue_monitor_prefs(&path).map_err(io_as_api_error)?;
    let stop = switch_ack_runtime_for_caller(&initial, operation_id, &identity)
        .map_err(io_as_api_error)?;
    let intent = &initial.agent_switch_intents[operation_id];
    let resume_observations = if intent.stage
        == crate::issue_monitor::AgentSwitchStage::Checkpointing
        && intent.request.disposition == crate::issue_monitor::AgentSwitchDisposition::SaveAndReturn
    {
        crate::issue_monitor::refresh_agent_switch_return_dependencies(
            context.project_state_root(),
            &intent.source,
        )
        .map_err(|error| io_as_api_error(io::Error::other(error)))?
    } else {
        Default::default()
    };
    let checkpoint = crate::issue_monitor::AgentSwitchCheckpoint {
        verified_head: head.into(),
        work_id: work_id.into(),
        board_entry_id: board_entry_id.into(),
    };
    let resume = resume_condition.map(|condition| {
        (
            condition,
            context.project_state_root(),
            &resume_observations,
        )
    });
    let snapshot = super::execution_state::with_current_active_session_execution_identity_lease(
        &gwt_core::paths::gwt_sessions_dir(), &identity, || -> io::Result<crate::issue_monitor::AgentSwitchSnapshot> {
            crate::issue_monitor::verify_switch_git_checkpoint(context.worktree(), head)?;
            crate::issue_monitor::verify_switch_continuation(context.worktree(), &session_id, operation_id, work_id, board_entry_id)?;
            let observed = crate::monitor_duplicate_runtime::capture_stop_request(context.project_state_root(), stop.issue_number, &stop.window_id, Some(&session_id), &stop.requested_at)?;
            verify_switch_ack_runtime(&stop, observed.as_ref())?;
            let (saved, _) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
                if switch_ack_runtime_for_caller(prefs, operation_id, &identity)? != stop {
                    return Err(io::Error::other("Switch runtime identity changed before checkpoint acknowledgement"));
                }
                prefs.verify_agent_switch_checkpoint(
                    operation_id, checkpoint, stop.clone(), &crate::process::current_hostname(), resume,
                ).map_err(io::Error::other)
            })?;
            Ok(saved.agent_switch_snapshot(gwt_core::paths::project_scope_hash(context.project_state_root()).as_str()))
        },
    ).map_err(io_as_api_error)?.ok_or_else(|| SpecOpsError::Validation("Source Session is no longer the current active execution; checkpoint acknowledgement was refused".into()))?
        .map_err(io_as_api_error)?;
    out.push_str(&serde_json::to_string(&snapshot).map_err(super::serde_as_api_error)?);
    out.push('\n');
    Ok(0)
}

fn run_monitor_queue_list<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    terminal: Option<&str>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    let prefs =
        crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
            .map_err(io_as_api_error)?;
    out.push_str(&monitor_queue_reply(&prefs, terminal).to_string());
    out.push('\n');
    Ok(0)
}

fn monitor_queue_reply(
    prefs: &crate::IssueMonitorPrefs,
    terminal: Option<&str>,
) -> serde_json::Value {
    let key = terminal
        .unwrap_or(&crate::process::current_hostname())
        .to_string();
    let queue = prefs.terminal_queues.get(&key).cloned().unwrap_or_default();
    let mut projection = serde_json::to_value(prefs.urgent_queue.projection(
        &queue,
        &prefs.priority_order,
        prefs.priority_launch_now,
    ))
    .expect("queue serializes");
    projection["urgent_queue_token"] = prefs.urgent_queue.observation_token().into();
    projection["queue_order"] = serde_json::json!(queue
        .entries
        .iter()
        .map(|entry| entry.number)
        .collect::<Vec<_>>());
    if let Some(rows) = projection["entries"].as_array_mut() {
        for row in rows {
            row["kind"] = "issue".into();
        }
    }
    projection
}

/// Issue #8526: the PM fills the queue and orders it, so plain membership
/// changes are its own operations. What it still may not do in autonomous mode
/// is take another owner's claim, or remove rows it has not just read.
fn guard_autonomous_pm_queue_membership(
    root: &Path,
    operation: &str,
    refused: Option<&str>,
) -> Result<(), SpecOpsError> {
    let Some(refused) = refused else {
        return Ok(());
    };
    if super::pm::caller_is_registered_pm(root)
        && crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(root))
            .map_err(io_as_api_error)?
            .autonomous_mode
    {
        return Err(SpecOpsError::Validation(format!(
            "{operation} is refused for the registered PM in autonomous mode: {refused}"
        )));
    }
    Ok(())
}

/// Issue #8526: an assignment is a decision of the PM or of a person. An agent
/// Session that is not this project's PM may read plans, not decide them.
fn guard_assignment_authority(root: &Path, operation: &str) -> Result<(), SpecOpsError> {
    if super::pm::ambient_session_id().is_some() && !super::pm::caller_is_registered_pm(root) {
        return Err(SpecOpsError::Validation(format!(
            "{operation} is refused: only the registered project PM or a person assigns \
             members to Issues; ask the PM"
        )));
    }
    Ok(())
}

/// Push Issues onto this host's terminal queue, naming every number it would
/// not add.
///
/// Issue #4819: this operation used to answer `ok: true` with the whole queue
/// whatever happened, so a caller could not tell "queued" from "declined".
/// It now reports one result per number and refuses the call as a whole when
/// any of them is declined:
///
/// - `claimed_by_other_owner` — another owner holds a live `Active` / `Queued`
///   claim on the Issue. `force: true` takes it over.
/// - `not_in_queue_after_write` — the number was accepted but is absent from
///   the queue that was written. Nothing is known to produce this; it exists so
///   a future silent drop is named rather than swallowed.
///
/// `launch_now` deliberately does not apply the claim guard: it is the explicit
/// "do this now" override, and the Issue it is pointed at is named by a person.
/// That asymmetry is why a stale claim could make `queue.push` look broken while
/// `launch_now` kept working on the same Issue. An expired claim lease is not a
/// refusal on either path.
fn run_monitor_queue_push<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    numbers: &[u64],
    position: Option<usize>,
    force: bool,
    agent_member_id: Option<&str>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    // Refuse before fetching or publishing any advisory GitHub claim.
    guard_autonomous_pm_queue_membership(
        &root,
        "issue.monitor.queue.push with force:true",
        force.then_some("only a person takes over another owner's claim; push without force"),
    )?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
    if let Some(member) = agent_member_id {
        guard_assignment_authority(&root, "issue.monitor.queue.push with agent_member_id")?;
        crate::load_issue_monitor_prefs(&path)
            .and_then(|prefs| prefs.check_assignable_member(member))
            .map_err(io_as_api_error)?;
    }
    let decided_by = if super::pm::caller_is_registered_pm(&root) {
        crate::issue_monitor::AgentAssignmentDecider::Pm
    } else {
        crate::issue_monitor::AgentAssignmentDecider::User
    };
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let queued_expires_at =
        (gwt_core::timestamp::UtcTimestamp::now() + time::Duration::minutes(15)).to_rfc3339();
    let mut accepted_numbers = Vec::new();
    let mut outcomes: Vec<QueuePushOutcome> = Vec::new();
    let mut urgent_observations = Vec::new();
    let mut accepted_snapshots = Vec::new();
    let source_repository = monitor_client_source_repository(env, &root);
    let mut source_monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
    source_monitor.set_source_repository(
        source_repository
            .as_ref()
            .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
    );
    // Queue claims are advisory for ordinary repositories. Upstream reports
    // require proven source input before any queued marker is published.
    for number in numbers {
        let snapshot = if source_repository.is_some() {
            match env.client().fetch(IssueNumber(*number), None) {
                Ok(gwt_github::client::FetchResult::Updated(snapshot)) => Some(snapshot),
                _ => None,
            }
        } else {
            None
        };
        if let Some(reason) =
            monitor_snapshot_source_exclusion(&source_monitor, *number, snapshot.as_ref())
        {
            outcomes.push(QueuePushOutcome {
                number: *number,
                accepted: false,
                refusal_code: Some(QUEUE_PUSH_REFUSAL_UNTRUSTED_SOURCE),
                refusal_detail: Some(reason),
            });
            continue;
        }
        if let Some(reason) = snapshot.as_ref().and_then(|snapshot| {
            crate::issue_monitor::grouping_issue_refusal(
                &monitor_issue_from_snapshot(*number, Some(snapshot)),
                &[],
            )
        }) {
            outcomes.push(QueuePushOutcome {
                number: *number,
                accepted: false,
                refusal_code: Some(QUEUE_PUSH_REFUSAL_GROUPS_ISSUES),
                refusal_detail: Some(reason),
            });
            continue;
        }
        if let Some(snapshot) = snapshot {
            let claims =
                if snapshot.labels.iter().any(|label| {
                    label.eq_ignore_ascii_case(gwt_github::issue_auto_claim::QUEUED_LABEL)
                }) {
                    gwt_github::issue_auto_claim::extract_claim_comments(&snapshot.comments)
                } else {
                    Vec::new()
                };
            // Issue #4819: a live claim from another owner is a real refusal,
            // so it is named instead of skipped. A bare `continue` here dropped
            // the number from `accepted_numbers` while the operation still
            // answered `ok: true` with the whole queue, so three retries looked
            // exactly like three successes.
            //
            // An *expired* claim is not a refusal. The queue claim carries the
            // 15-minute lease written as `queued_expires_at` below, and a lease
            // nobody renewed used to block `queue.push` forever while
            // `launch_now` kept admitting the same Issue — the asymmetry that
            // made this look like a defect in the queue store.
            //
            // Issue #8531: every gwtd invocation is a new pid, so a queued
            // claim is owned by the host and user that pushed it. An active
            // claim still names one live launch and keeps the exact match.
            let current_owner = crate::process::current_claim_owner();
            let blocking = if force {
                None
            } else {
                claims.iter().find(|claim| {
                    let own = match claim.status {
                        gwt_github::issue_auto_claim::ClaimStatus::Active => {
                            claim.owner == current_owner
                        }
                        gwt_github::issue_auto_claim::ClaimStatus::Queued => {
                            claim.launched_work_id.is_none()
                                && crate::process::same_host_and_user(&claim.owner, &current_owner)
                        }
                        _ => return false,
                    };
                    claim.issue_number == *number
                        && !own
                        && !queue_claim_lease_expired(&claim.expires_at, &now)
                })
            };
            if let Some(blocking) = blocking {
                outcomes.push(QueuePushOutcome {
                    number: *number,
                    accepted: false,
                    refusal_code: Some(QUEUE_PUSH_REFUSAL_CLAIMED_BY_OTHER_OWNER),
                    refusal_detail: Some(format!(
                        "issue #{number} is claimed by {} ({} claim, lease expires {}); \
                         pass force: true to take it over",
                        blocking.owner,
                        claim_status_word(&blocking.status),
                        blocking.expires_at
                    )),
                });
                continue;
            }
            if snapshot
                .labels
                .iter()
                .any(|label| label.eq_ignore_ascii_case("urgent"))
            {
                let assignment = env.client().fetch_label_assignment(IssueNumber(*number), "urgent")
                    .unwrap_or_else(|error| {
                        tracing::warn!(issue = *number, %error, "urgent label assignment unavailable");
                        None
                    });
                urgent_observations.push((snapshot.clone(), assignment));
            }
            let claim = gwt_github::issue_auto_claim::ClaimComment {
                comment_id: None,
                claim_id: format!("gwt-queue:{}:{}", number, uuid::Uuid::new_v4()),
                owner: crate::process::current_claim_owner(),
                issue_number: *number,
                status: gwt_github::issue_auto_claim::ClaimStatus::Queued,
                heartbeat_at: now.clone(),
                expires_at: queued_expires_at.clone(),
                launched_work_id: None,
            };
            let _ = env.client().create_comment(
                IssueNumber(*number),
                &gwt_github::issue_auto_claim::render_claim_comment(&claim),
            );
            let mut labels = snapshot.labels.clone();
            if !labels
                .iter()
                .any(|label| label.eq_ignore_ascii_case(gwt_github::issue_auto_claim::QUEUED_LABEL))
            {
                labels.push(gwt_github::issue_auto_claim::QUEUED_LABEL.to_string());
                let _ = env.client().patch_issue_fields(
                    IssueNumber(*number),
                    &gwt_github::client::IssueFieldsPatch {
                        labels: Some(labels),
                        ..Default::default()
                    },
                );
            }
            accepted_numbers.push(*number);
            accepted_snapshots.push(snapshot);
            outcomes.push(QueuePushOutcome::accepted(*number));
        } else {
            accepted_numbers.push(*number);
            outcomes.push(QueuePushOutcome::accepted(*number));
        }
    }
    let (prefs, _) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        monitor.set_source_repository(
            source_repository
                .as_ref()
                .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
        );
        if !accepted_numbers.is_empty() {
            // The CLI starts with a cold inbox. Reuse the accepted live fetch
            // so timeout recovery can validate the candidate before releasing
            // its persisted failure; membership alone is not that evidence.
            for snapshot in &accepted_snapshots {
                if prefs.autonomous_mode
                    && prefs.failed_issues.iter().any(|failed| {
                        failed.issue_number == snapshot.number.0
                            && crate::issue_monitor::MonitorFailureKind::classify(&failed.message)
                                == crate::issue_monitor::MonitorFailureKind::LaunchWindowTimeout
                    })
                {
                    monitor.record_candidate(crate::IssueMonitorIssue {
                        author_login: snapshot.author_login.clone(),
                        number: snapshot.number.0,
                        title: snapshot.title.clone(),
                        labels: snapshot.labels.clone(),
                        state: match snapshot.state {
                            IssueState::Open => crate::IssueMonitorIssueState::Open,
                            IssueState::Closed => crate::IssueMonitorIssueState::Closed,
                        },
                        body: Some(snapshot.body.clone()),
                        url: None,
                        readiness: crate::IssueMonitorReadiness::NotApplicable,
                        updated_at: Some(snapshot.updated_at.0.clone()),
                    });
                }
            }
            monitor.terminal_queue_push(&accepted_numbers, "operation", &now);
        }
        for (snapshot, assignment) in &urgent_observations {
            let observed = crate::IssueMonitorIssue {
                author_login: snapshot.author_login.clone(),
                number: snapshot.number.0,
                title: snapshot.title.clone(),
                labels: snapshot.labels.clone(),
                state: match snapshot.state {
                    IssueState::Open => crate::IssueMonitorIssueState::Open,
                    IssueState::Closed => crate::IssueMonitorIssueState::Closed,
                },
                body: None,
                url: None,
                readiness: crate::IssueMonitorReadiness::NotApplicable,
                updated_at: Some(snapshot.updated_at.0.clone()),
            };
            monitor.observe_urgent_issue(&observed, &now);
            if let Some(assignment) = assignment {
                monitor.record_urgent_assignment(
                    snapshot.number.0,
                    observed.updated_at.as_deref(),
                    assignment,
                );
            }
        }
        if let Some(position) = position.filter(|_| !accepted_numbers.is_empty()) {
            let current = monitor.prefs();
            let queue = &current.terminal_queues[&crate::process::current_hostname()];
            let mut order: Vec<_> = queue
                .entries
                .iter()
                .map(|entry| entry.number)
                .filter(|number| !accepted_numbers.contains(number))
                .collect();
            let mut selected = Vec::new();
            for number in &accepted_numbers {
                if !selected.contains(number) {
                    selected.push(*number);
                }
            }
            let at = position.min(order.len());
            order.splice(at..at, selected);
            // This is a complete stored-order edit, not a displayed row move.
            // Replaying displayed indexes would subtract the urgent head twice.
            let mut priority = order.clone();
            priority.extend(
                current
                    .priority_order
                    .into_iter()
                    .filter(|number| !order.contains(number)),
            );
            monitor.set_priority_order(priority);
        }
        *prefs = monitor.prefs();
        // Issue #8526: queueing and assigning are one decision, saved together
        // or not at all.
        if let Some(member) = agent_member_id {
            let host = crate::process::current_hostname();
            for number in &accepted_numbers {
                prefs.assign_queued_issue(&host, *number, member, decided_by)?;
            }
        }
        Ok(())
    })
    .map_err(io_as_api_error)?;
    // Issue #4819 AC-1: the written queue is the only proof that a number was
    // added, so every accepted number is read back out of it. This keeps the
    // invariant a property of the operation rather than a patch over the one
    // guard that was known to drop silently.
    let written = prefs
        .terminal_queues
        .get(&crate::process::current_hostname())
        .map(|queue| {
            queue
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for outcome in outcomes.iter_mut().filter(|outcome| outcome.accepted) {
        if !written.contains(&outcome.number) {
            outcome.accepted = false;
            outcome.refusal_code = Some(QUEUE_PUSH_REFUSAL_NOT_IN_QUEUE_AFTER_WRITE);
            outcome.refusal_detail = Some(format!(
                "issue #{} was accepted but is absent from the {} queue after the write",
                outcome.number,
                crate::process::current_hostname()
            ));
        }
    }
    let refused = outcomes
        .iter()
        .filter(|outcome| !outcome.accepted)
        .map(|outcome| outcome.number)
        .collect::<Vec<_>>();
    let projected = prefs
        .terminal_queues
        .iter()
        .map(|(host, queue)| {
            (
                host.clone(),
                prefs.urgent_queue.projection(
                    queue,
                    &prefs.priority_order,
                    prefs.priority_launch_now,
                ),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    let payload = serde_json::json!({
        "terminal_queues": projected,
        "results": outcomes,
        "accepted": outcomes
            .iter()
            .filter(|outcome| outcome.accepted)
            .map(|outcome| outcome.number)
            .collect::<Vec<_>>(),
        "refused": refused,
    });
    out.push_str(&serde_json::to_string(&payload).expect("queue push result serializes"));
    out.push('\n');
    // Issue #4819 AC-3: one refused number means the call did not do what it
    // was asked, so the envelope must not report `ok: true`.
    if refused.is_empty() {
        Ok(0)
    } else {
        Ok(1)
    }
}

/// Per-number outcome of `issue.monitor.queue.push` (Issue #4819).
#[derive(serde::Serialize)]
struct QueuePushOutcome {
    number: u64,
    accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal_detail: Option<String>,
}

impl QueuePushOutcome {
    fn accepted(number: u64) -> Self {
        QueuePushOutcome {
            number,
            accepted: true,
            refusal_code: None,
            refusal_detail: None,
        }
    }
}

/// Refusal codes `issue.monitor.queue.push` can return, one per branch that
/// declines a number (Issue #4819 AC-2).
const QUEUE_PUSH_REFUSAL_CLAIMED_BY_OTHER_OWNER: &str = "claimed_by_other_owner";
const QUEUE_PUSH_REFUSAL_NOT_IN_QUEUE_AFTER_WRITE: &str = "not_in_queue_after_write";
const QUEUE_PUSH_REFUSAL_UNTRUSTED_SOURCE: &str = "untrusted_issue_source";
/// Scheduler FR-040: the Issue only groups other Issues.
const QUEUE_PUSH_REFUSAL_GROUPS_ISSUES: &str = crate::issue_monitor::GROUPS_ISSUES;

/// A client fixed to another cwd cannot supply upstream author evidence for
/// the requested project. Ordinary projects keep their existing local path.
fn monitor_client_source_repository<E: CliEnv>(
    env: &E,
    project_root: &Path,
) -> Option<(String, String)> {
    let target = crate::issue_monitor_worker::github_remote_owner_and_repo(project_root).ok()?;
    if target.0.eq_ignore_ascii_case("akiojin")
        && target.1.eq_ignore_ascii_case("gwt")
        && env.repo_path() != project_root
    {
        let client =
            crate::issue_monitor_worker::github_remote_owner_and_repo(env.repo_path()).ok()?;
        if !target.0.eq_ignore_ascii_case(&client.0) || !target.1.eq_ignore_ascii_case(&client.1) {
            tracing::warn!("Issues target/client repository mismatch; refusing source evidence");
            return None;
        }
    }
    Some(target)
}

/// Use the shared provenance gate before advisory queue writes or priority
/// changes. Missing evidence still preserves ordinary non-upstream queuing.
fn monitor_snapshot_source_exclusion(
    monitor: &crate::IssueMonitorState,
    number: u64,
    snapshot: Option<&IssueSnapshot>,
) -> Option<String> {
    monitor
        .source_exclusion(&monitor_issue_from_snapshot(number, snapshot))
        .map(|(_, reason)| reason)
}

fn monitor_issue_from_snapshot(
    number: u64,
    snapshot: Option<&IssueSnapshot>,
) -> crate::IssueMonitorIssue {
    crate::IssueMonitorIssue {
        number,
        author_login: snapshot.and_then(|snapshot| snapshot.author_login.clone()),
        title: String::new(),
        labels: snapshot
            .map(|snapshot| snapshot.labels.clone())
            .unwrap_or_default(),
        state: crate::IssueMonitorIssueState::Open,
        body: snapshot.map(|snapshot| snapshot.body.clone()),
        url: None,
        readiness: crate::IssueMonitorReadiness::NotApplicable,
        updated_at: None,
    }
}

/// Render a claim status as the word the refusal detail names it by.
fn claim_status_word(status: &gwt_github::issue_auto_claim::ClaimStatus) -> &'static str {
    match status {
        gwt_github::issue_auto_claim::ClaimStatus::Active => "active",
        gwt_github::issue_auto_claim::ClaimStatus::Queued => "queued",
        gwt_github::issue_auto_claim::ClaimStatus::Released => "released",
        gwt_github::issue_auto_claim::ClaimStatus::Completed => "completed",
        gwt_github::issue_auto_claim::ClaimStatus::Lost => "lost",
    }
}

/// Whether a queue claim's lease has run out by `now`.
///
/// Issue #4819: an unparseable deadline counts as live, so a malformed claim
/// refuses loudly rather than being waved through.
fn queue_claim_lease_expired(expires_at: &str, now: &str) -> bool {
    match (
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(expires_at),
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(now),
    ) {
        (Ok(expires), Ok(now)) => expires <= now,
        _ => false,
    }
}

/// Compare the saved queue, before reconciliation or any mutation, under the prefs lock.
fn check_expected_queue_order(
    prefs: &crate::IssueMonitorPrefs,
    expected: Option<&[u64]>,
) -> io::Result<()> {
    if let Some(expected) = expected {
        let current = prefs
            .terminal_queues
            .get(&crate::process::current_hostname())
            .map(|queue| {
                queue
                    .entries
                    .iter()
                    .map(|entry| entry.number)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if current != expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "queue_order changed since observation; re-read issue.monitor.queue.list and reconsider the change before retrying",
            ));
        }
    }
    Ok(())
}

fn run_monitor_queue_adopt<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    terminal: &str,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let (prefs, adopted) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        let adopted = monitor.adopt_terminal_queue(terminal, &now);
        *prefs = monitor.prefs();
        Ok(adopted)
    })
    .map_err(io_as_api_error)?;
    let response = serde_json::json!({
        "terminal": terminal,
        "host_id": crate::process::current_hostname(),
        "adopted": adopted,
        "terminal_queues": prefs.terminal_queues,
    });
    out.push_str(&serde_json::to_string(&response).expect("queue adoption serializes"));
    out.push('\n');
    Ok(0)
}

fn run_monitor_queue_remove<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_queue_order: Option<&[u64]>,
    numbers: &[u64],
    all_terminals: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    guard_autonomous_pm_queue_membership(
        &root,
        "issue.monitor.queue.remove",
        if all_terminals {
            Some("other terminals' queues stay with their owners; omit all_terminals")
        } else if expected_queue_order.is_none() {
            Some("pass expected_queue_order from a fresh issue.monitor.queue.list")
        } else {
            None
        },
    )?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let (prefs, _) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        check_expected_queue_order(prefs, expected_queue_order)?;
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        if all_terminals {
            monitor.terminal_queue_remove_all_terminals(numbers, &now);
        } else {
            monitor.terminal_queue_remove(numbers, &now);
        }
        *prefs = monitor.prefs();
        Ok(())
    })
    .map_err(io_as_api_error)?;
    out.push_str(&serde_json::to_string(&prefs.terminal_queues).expect("queue serializes"));
    out.push('\n');
    Ok(0)
}

fn run_monitor_queue_move<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_queue_order: Option<&[u64]>,
    number: u64,
    position: usize,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let (prefs, _) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        check_expected_queue_order(prefs, expected_queue_order)?;
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        monitor.terminal_queue_move(number, position, &now);
        *prefs = monitor.prefs();
        Ok(())
    })
    .map_err(io_as_api_error)?;
    out.push_str(&serde_json::to_string(&prefs.terminal_queues).expect("queue serializes"));
    out.push('\n');
    Ok(0)
}

fn run_monitor_queue_auto_refill<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_config_token: Option<&str>,
    enabled: bool,
    limit: usize,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
    let (prefs, ()) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        crate::issue_monitor::check_expected_issue_monitor_config_token(
            prefs,
            expected_config_token,
        )?;
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        monitor.set_terminal_queue_auto_refill(enabled, limit);
        let updated = monitor.prefs();
        prefs.terminal_queue_auto_refill = updated.terminal_queue_auto_refill;
        prefs.terminal_queue_auto_refill_limit = updated.terminal_queue_auto_refill_limit;
        Ok(())
    })
    .map_err(io_as_api_error)?;
    out.push_str(
        &serde_json::json!({
            "enabled": prefs.terminal_queue_auto_refill,
            "limit": prefs.terminal_queue_auto_refill_limit,
            "saved_config": prefs.config_observation(),
            "config_token": prefs.config_token(),
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

fn launch_reservation_view(
    reservation: &crate::issue_monitor::LaunchReservation,
    status: crate::issue_monitor::LaunchReservationStatus,
) -> serde_json::Value {
    use crate::issue_monitor::LaunchReservationStatus as Status;
    serde_json::json!({
        "reservation_id": reservation.reservation_id,
        "status": status,
        "agent_member_id": reservation.agent_member_id,
        "opened_member_id": reservation.opened_member_id,
        "session_id": reservation.session_id,
        "requested_at": reservation.requested_at,
        "reason": match status {
            Status::Failed => Some(reservation.failure_reason()),
            _ => None,
        },
    })
}

/// Answer an instruction that launches nobody (Issue #8950). `None` means the
/// instruction still has a launch to request.
fn launch_decision_answer(
    number: u64,
    decision: &crate::issue_monitor::LaunchDecision,
) -> Option<(serde_json::Value, i32)> {
    use crate::issue_monitor::{LaunchDecision, LaunchReservationStatus as Status};
    let (mut answer, code) = match decision {
        LaunchDecision::New { .. } | LaunchDecision::Existing(_, Status::Requested) => return None,
        LaunchDecision::Existing(reservation, status) => (
            serde_json::json!({
                "status": "existing",
                "reservation": launch_reservation_view(reservation, *status),
                "detail": "this instruction was already handled; pass a new reservation_id to launch again",
            }),
            i32::from(*status == Status::Failed),
        ),
        LaunchDecision::Refused { reason, detail } => (
            serde_json::json!({ "status": "refused", "reason": reason, "detail": detail }),
            1,
        ),
    };
    answer["number"] = number.into();
    answer["priority_updated"] = false.into();
    answer["scan_requested"] = false.into();
    Some((answer, code))
}

#[cfg(test)]
fn run_monitor_launch_now<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_priority_order: Option<&[u64]>,
    expected_queue_order: Option<&[u64]>,
    number: u64,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    run_monitor_launch_instruction(
        env,
        project_root,
        expected_priority_order,
        expected_queue_order,
        &crate::issue_monitor::LaunchInstruction {
            issue_number: number,
            ..Default::default()
        },
        out,
    )
}

/// SPEC-3431 FR-006: the PM's launch instruction. It does exactly two things —
/// admit the issue at the head of this terminal's queue (prefs is the SOT
/// the scan driver re-reads) and ask the platform authority for one immediate scan. The launch
/// itself stays on the Monitor's claim/slot path, so this cannot produce a
/// duplicate agent. Priority persistence and scan delivery are reported
/// separately; no unacknowledged scheduler is presented as future delivery.
///
/// Issue #8950: every instruction holds one durable reservation. A replay
/// answers with that reservation instead of launching again, and a nominated
/// instruction starts its member or nobody.
fn run_monitor_launch_instruction<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_priority_order: Option<&[u64]>,
    expected_queue_order: Option<&[u64]>,
    instruction: &crate::issue_monitor::LaunchInstruction<'_>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    use crate::issue_monitor::{LaunchDecision, LaunchInstruction, LaunchReservationFacts};

    let number = instruction.issue_number;
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let agent_member_id = match instruction
        .agent_member_id
        .map(|id| crate::agent_registry::resolve_member_id(&project_root, id))
        .transpose()
    {
        Ok(id) => id,
        Err(error) => {
            let refused = LaunchDecision::Refused {
                reason: "nominated_member_unavailable",
                detail: error.to_string(),
            };
            let (answer, code) =
                launch_decision_answer(number, &refused).expect("a refusal always answers");
            out.push_str(&answer.to_string());
            out.push('\n');
            return Ok(code);
        }
    };
    let instruction = LaunchInstruction {
        agent_member_id: agent_member_id.as_deref(),
        ..instruction.clone()
    };
    let decide = |prefs: &mut crate::IssueMonitorPrefs, facts: &LaunchReservationFacts| {
        let running = crate::IssueMonitorState::with_prefs(Default::default(), prefs.clone())
            .has_monitor_pane_for_issue(number);
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        prefs.end_overtaken_queue_launches(number, running, facts);
        prefs.decide_launch(&instruction, running, facts, &now)
    };
    // Process and Session reads stay outside the prefs lock. A replay is
    // answered here, before any check that could refuse a new launch.
    let mut observed = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let facts = LaunchReservationFacts::observe(
        &project_root,
        &gwt_core::paths::gwt_sessions_dir(),
        &observed,
        &instruction,
    );
    if let Some((answer, code)) = launch_decision_answer(number, &decide(&mut observed, &facts)) {
        out.push_str(&answer.to_string());
        out.push('\n');
        return Ok(code);
    }
    // Issue #4161 AC-5: same fence as `issue.monitor.requeue`. Promoting a row
    // whose every launch is refused only moves the same failure to the head of
    // the queue.
    if let Some(refusal) = monitor_prepared_generation_fence_refusal(&project_root, number) {
        out.push_str(&refusal.to_string());
        out.push('\n');
        return Ok(1);
    }
    let source_repository = monitor_client_source_repository(env, &project_root);
    let mut source_monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
    source_monitor.set_source_repository(
        source_repository
            .as_ref()
            .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
    );
    // Ordinary repositories retain the local-only launch instruction path.
    // Upstream needs authoritative creator/body evidence; unresolved identity
    // refuses without attempting a read against an unproven repository.
    let snapshot = if source_repository.is_some()
        && monitor_snapshot_source_exclusion(&source_monitor, number, None).is_some()
    {
        match env.client().fetch(IssueNumber(number), None) {
            Ok(gwt_github::client::FetchResult::Updated(snapshot)) => Some(snapshot),
            _ => None,
        }
    } else {
        None
    };
    if let Some(reason) =
        monitor_snapshot_source_exclusion(&source_monitor, number, snapshot.as_ref())
    {
        out.push_str(&serde_json::json!({
            "number": number, "status": "refused", "reason": QUEUE_PUSH_REFUSAL_UNTRUSTED_SOURCE,
            "detail": reason, "priority_updated": false, "scan_requested": false,
        }).to_string());
        out.push('\n');
        return Ok(1);
    }
    let (prefs, (decision, priority_updated, hold_cleared)) =
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            let mut decision = decide(prefs, &facts);
            if launch_decision_answer(number, &decision).is_some() {
                return Ok((decision, false, false));
            }
            let guards =
                check_expected_priority_order(&prefs.priority_order, expected_priority_order)
                    .and_then(|()| check_expected_queue_order(prefs, expected_queue_order));
            // The first delivery already moved the orders a replay still names.
            if guards.is_err() && matches!(decision, LaunchDecision::Existing(..)) {
                return Ok((decision, false, false));
            }
            guards?;
            if let LaunchDecision::New { alongside } = decision {
                let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
                let reservation = prefs.record_launch_reservation(&instruction, alongside, &now);
                decision = LaunchDecision::Existing(
                    reservation,
                    crate::issue_monitor::LaunchReservationStatus::Requested,
                );
            }
            // The queue may start anyone, so a nominated launch never enters it.
            // A replay may name only the reservation, so read the member there.
            if matches!(&decision, LaunchDecision::Existing(reservation, _)
                if reservation.agent_member_id.is_some())
            {
                return Ok((decision, false, false));
            }
            // Issue #3616 AC-5: priority alone cannot beat `retry_ready`. A
            // provider reset can be days out, so leaving the hold in place would
            // accept this instruction and then ignore it for the whole window.
            // Dropping the hold here is what makes "switch provider and run it
            // now" an actual recovery instead of a no-op.
            let mut monitor = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                prefs.clone(),
            );
            monitor.set_source_repository(
                source_repository
                    .as_ref()
                    .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
            );
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
            monitor.terminal_queue_push(&[number], "launch_now", &now);
            monitor.prioritize_launch_now(number);
            let retry_hold_cleared = monitor.clear_retry_hold(number);
            let completion_hold_cleared = monitor.clear_completion_hold(number);
            let hold_cleared = retry_hold_cleared || completion_hold_cleared;
            *prefs = monitor.prefs();
            Ok((decision, true, hold_cleared))
        })
        .map_err(io_as_api_error)?;
    if let Some((answer, code)) = launch_decision_answer(number, &decision) {
        out.push_str(&answer.to_string());
        out.push('\n');
        return Ok(code);
    }
    let reservation = match &decision {
        LaunchDecision::Existing(reservation, status) => {
            Some(launch_reservation_view(reservation, *status))
        }
        _ => None,
    };

    let scan_requested_at = gwt_core::timestamp::UtcTimestamp::now();
    let delivery = issue_monitor_scan_delivery(request_monitor_scan(&project_root, Some(number)));
    // SPEC #4093 FR-006 (Issue #3737 AC-4): inside a GitHub refusal window the
    // requested scan runs but its GitHub reads are refused until the window
    // ends, so say so — with the resume time — instead of answering as if the
    // instruction will take effect now.
    let github_backoff = github_backoff_windows(gwt_core::timestamp::UtcTimestamp::now());
    // Issue #5062 AC-4: an update drain holds every new launch, this one
    // included, so name it and its release instead of answering as if the
    // Issue will start.
    let (admission_hold, admission_error) =
        match monitor_launch_admission_hold(Some(&project_root), &prefs) {
            Ok(hold) => (hold, None),
            Err(error) => (None, Some(error.to_string())),
        };
    let publication = monitor_status_publication(&project_root);
    let projection = publication.as_ref().and_then(|status| {
        serde_json::from_value::<crate::IssueMonitorAgentStatus>(status.clone()).ok()
    });
    let mut admission_exclusions = projection.as_ref().map_or_else(
        || vec!["monitor_status_unavailable: admission has not been observed".to_string()],
        |status| monitor_admission_exclusions(status, &prefs, number),
    );
    // The published scan may predate this operation's settings. The prefs
    // transaction above is authoritative for enabled and pool/Auto bootstrap.
    admission_exclusions
        .retain(|reason| !matches!(reason.as_str(), "monitor_disabled" | "no_launch_profile"));
    if !prefs.enabled {
        admission_exclusions.push("monitor_disabled".to_string());
    }
    if !crate::IssueMonitorState::with_prefs(Default::default(), prefs.clone()).has_launch_profile()
    {
        admission_exclusions.push("no_launch_profile".to_string());
    }
    if let Some(hold) = &admission_hold {
        admission_exclusions.retain(|reason| reason != "update_drain");
        admission_exclusions.push(
            hold["detail"]
                .as_str()
                .unwrap_or("update_drain")
                .to_string(),
        );
    }
    if !github_backoff.is_empty() {
        admission_exclusions.push("github_refusal_window".to_string());
    }
    // Cached runtime blockers need a current, explicitly non-aborted
    // publication. Current authoritative holds still refuse immediately.
    let admission_blocked = monitor_launch_now_admission_blocked(
        &admission_exclusions,
        publication.as_ref(),
        scan_requested_at,
    );

    out.push_str(
        &serde_json::json!({
            "number": number,
            "reservation": reservation,
            "priority_order": prefs.priority_order,
            "priority_updated": priority_updated,
            "hold_cleared": hold_cleared,
            "scan_requested": delivery.scan_requested,
            "scan_delivery": delivery.scan_delivery,
            "scan_error": delivery.scan_error,
            "github_backoff": github_backoff,
            "admission_hold": admission_hold,
            "admission_error": admission_error,
            "admission_exclusions": admission_exclusions,
            "admission_snapshot": projection.as_ref().map(|status| serde_json::json!({
                "source": status.source,
                "last_scan_at": status.last_scan_at,
                "scope": "published snapshot; requested scan may not have converged",
            })),
            // A scan acknowledgement is not a confirmed window admission.
            // GUI-only fallback projects are checked at actual host dispatch.
            "admission_confirmed": false,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(
        if delivery.scan_requested
            && admission_hold.is_none()
            && admission_error.is_none()
            && !admission_blocked
        {
            0
        } else {
            1
        },
    )
}

fn monitor_launch_now_admission_blocked(
    exclusions: &[String],
    snapshot: Option<&serde_json::Value>,
    requested_at: gwt_core::timestamp::UtcTimestamp,
) -> bool {
    let snapshot_is_fresh = snapshot
        .filter(|status| {
            status
                .get("scan_aborted")
                .and_then(serde_json::Value::as_bool)
                == Some(false)
        })
        .and_then(|status| status.get("last_scan_at"))
        .and_then(serde_json::Value::as_str)
        .and_then(|value| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(value).ok())
        .is_some_and(|scanned_at| scanned_at > requested_at);
    exclusions.iter().any(|reason| match reason.as_str() {
        "monitor_disabled" | "no_launch_profile" | "github_refusal_window" => true,
        "gui_disconnected" | "github_auth_required" | "max_active_saturated" => snapshot_is_fresh,
        _ => false,
    })
}

/// Explain observed admission without treating a delivery annotation as a hold.
/// The terminal membership is the operation's durable result; all other facts
/// are from the explicitly identified Monitor snapshot.
fn monitor_admission_exclusions(
    status: &crate::IssueMonitorAgentStatus,
    prefs: &crate::IssueMonitorPrefs,
    number: u64,
) -> Vec<String> {
    let row = status.inbox.iter().find(|row| row.issue_number == number);
    let has_update_drain = prefs.effective_update_drain().is_some();
    let terminal_member = !status.label_excluded_issues.contains(&number)
        && prefs
            .terminal_queues
            .get(&crate::process::current_hostname())
            .is_some_and(|queue| queue.entries.iter().any(|entry| entry.number == number));
    let mut reasons = row
        .and_then(|row| row.exclusion_reason.as_deref())
        .into_iter()
        .flat_map(|reason| reason.split("; "))
        .filter(|reason| {
            !reason.starts_with("update_drain")
                && (!terminal_member
                    || !(reason.starts_with("not_in_terminal_queue:")
                        || *reason == "not selected in this terminal queue"))
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut add = |reason: &str| {
        if !reasons.iter().any(|existing| existing.contains(reason)) {
            reasons.push(reason.to_string());
        }
    };
    if !terminal_member {
        add("not_in_terminal_queue: use issue.monitor.queue.push");
    }
    if !status.queue.contains(&number) && !status.active_launches.contains(&number) {
        add("not_in_launch_queue: use issue.monitor.launch_now");
    }
    if row.is_none() {
        add("not_in_inbox: await the requested scan");
    }
    if status.active_launches.contains(&number) {
        add("runtime_or_launch_reservation_present");
    }
    if status
        .pending_claim_issues
        .as_ref()
        .is_some_and(|pending| pending.contains(&number))
    {
        add("claim_pending");
    }
    if !status.enabled {
        add("monitor_disabled");
    }
    let occupied = status
        .occupied_slot_count
        .unwrap_or(status.active_launches.len() + status.review_windows.len());
    let target_reserved = status.active_launches.contains(&number)
        || status
            .pending_claim_issues
            .as_ref()
            .is_some_and(|pending| pending.contains(&number));
    if !target_reserved
        && occupied.saturating_add(status.pending_claim_issues.as_ref().map_or(0, Vec::len))
            >= status.max_active
    {
        add("max_active_saturated");
    }
    if has_update_drain {
        add("update_drain");
    }
    if status.quota_hold.is_some() {
        add("provider_quota_hold");
    }
    if !status.has_launch_profile {
        add("no_launch_profile");
    }
    // Issue #7266 AC-2: `retry_backoff` is per-Issue and already on the row
    // with its release time; the Monitor-wide stall is not copied onto it.
    match status.stall_reason {
        Some(crate::IssueMonitorStallReason::GuiDisconnected) => add("gui_disconnected"),
        Some(crate::IssueMonitorStallReason::GithubAuthRequired) => add("github_auth_required"),
        _ => {}
    }
    reasons
}

fn attach_monitor_admission_diagnostics(
    output: &mut serde_json::Value,
    status: &crate::IssueMonitorAgentStatus,
    prefs: &crate::IssueMonitorPrefs,
) {
    if let Some(drain) = prefs.effective_update_drain() {
        let drain = serde_json::to_value(drain).expect("update drain serializes");
        output["update_drain"] = drain.clone();
        output["update_drain_release"] = crate::UPDATE_DRAIN_RELEASE_OPERATION.into();
        if let Some(gui) = output["gui_status"].as_object_mut() {
            gui.insert("update_drain".into(), drain);
            gui.insert(
                "update_drain_release".into(),
                crate::UPDATE_DRAIN_RELEASE_OPERATION.into(),
            );
        }
    } else {
        if let Some(output) = output.as_object_mut() {
            output.remove("update_drain");
            output.remove("update_drain_release");
            if let Some(gui) = output
                .get_mut("gui_status")
                .and_then(serde_json::Value::as_object_mut)
            {
                gui.remove("update_drain");
                gui.remove("update_drain_release");
                if gui.get("state").and_then(serde_json::Value::as_str) == Some("update_drain") {
                    gui.insert(
                        "state".into(),
                        if prefs.enabled { "unknown" } else { "disabled" }.into(),
                    );
                }
            }
        }
        if status.stall_reason == Some(crate::IssueMonitorStallReason::UpdateDrain) {
            output["stall_reason"] = serde_json::json!(if prefs.enabled {
                crate::IssueMonitorStallReason::Unknown
            } else {
                crate::IssueMonitorStallReason::Disabled
            });
        }
    }
    // Also explain older daemon publications that predate row diagnostics.
    for (index, row) in status.inbox.iter().enumerate() {
        if row.state == crate::MonitorInboxState::Queued
            || (row.state == crate::MonitorInboxState::Launched
                && !status.active_launches.contains(&row.issue_number))
        {
            let reasons = monitor_admission_exclusions(status, prefs, row.issue_number);
            if !reasons.is_empty() {
                output["inbox"][index]["exclusion_reason"] = reasons.join("; ").into();
            } else if let Some(row) = output["inbox"][index].as_object_mut() {
                row.remove("exclusion_reason");
            }
        }
    }
}

/// Project prefs and live Monitor authorities provide known admission holds.
/// GUI-only fallback has no durable host-wide authority projection; the GUI
/// checks all its open projects before creating the actual window.
fn monitor_launch_admission_hold(
    project_root: Option<&std::path::Path>,
    prefs: &crate::IssueMonitorPrefs,
) -> Result<Option<serde_json::Value>, SpecOpsError> {
    let mut drain = prefs.effective_update_drain().cloned();
    let mut project_state_path = None;
    if drain.is_none() {
        let entries = match std::fs::read_dir(gwt_core::paths::gwt_projects_dir()) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(io_as_api_error(error)),
        };
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + std::time::Duration::from_secs(1),
        );
        for entry in entries.into_iter().flatten() {
            let entry = entry.map_err(io_as_api_error)?;
            if !entry.file_type().map_err(io_as_api_error)?.is_dir() {
                continue;
            }
            let path = entry.path().join("project-state/issue-monitor.json");
            // Issue #7851: only a live authority can hold a launch, and almost
            // every registered project has none. Look at that one file first:
            // reading the shared registry for each of 20,000 projects spends
            // the whole deadline and reports it as a torn registry read.
            let fence = match crate::load_issue_monitor_authority_fence(&path) {
                Ok(crate::IssueMonitorAuthorityFenceState::Active(fence)) => Some(fence),
                Ok(_) => continue,
                // An unreadable fence matters only to a project with a drain.
                Err(_) => None,
            };
            let candidate_prefs =
                crate::load_issue_monitor_prefs(&path).map_err(io_as_api_error)?;
            let Some(candidate) = candidate_prefs.effective_update_drain().cloned() else {
                continue;
            };
            let fence = match fence {
                Some(fence) => fence,
                None => match crate::load_issue_monitor_authority_fence(&path)
                    .map_err(io_as_api_error)?
                {
                    crate::IssueMonitorAuthorityFenceState::Active(fence) => fence,
                    _ => continue,
                },
            };
            let live = if fence.version == 2 {
                crate::issue_monitor::issue_monitor_daemon_lease_is_held(&path)
                    .map_err(io_as_api_error)?
            } else {
                crate::process::is_process_alive(fence.pid)
            };
            if live {
                drain = Some(candidate);
                project_state_path = Some(path);
                break;
            }
        }
    }
    let holder = if let Some(path) = &project_state_path {
        project_root.and_then(|root| {
            crate::project_runtime::installation::owner_host_project_roots(root)
                .ok()
                .and_then(|roots| {
                    roots
                        .into_iter()
                        .find(|root| crate::issue_monitor_prefs_path_for_repo_path(root) == *path)
                })
        })
    } else {
        project_root.map(std::path::Path::to_path_buf)
    };
    Ok(drain.as_ref().map(|drain| {
        let mut hold = serde_json::json!({
            "reason": "update_drain",
            "drain_reason": drain.reason,
            "version": drain.version,
            "since": drain.since,
            "project_root": holder,
            "project_state_path": project_state_path,
            "release_scope": if drain.reason == crate::IssueMonitorUpdateDrainReason::Auto {
                "host"
            } else if project_state_path.is_some() {
                "drain_owner_project"
            } else { "current_project" },
            "release": if drain.reason == crate::IssueMonitorUpdateDrainReason::Auto {
                format!("release.update.defer {}", serde_json::json!({"version": drain.version}))
            } else { crate::UPDATE_DRAIN_RELEASE_OPERATION.to_string() },
        });
        hold["detail"] = format!(
            "update_drain: v{} in {} since {} (release: {})",
            drain.version,
            holder
                .as_deref()
                .or(project_state_path.as_deref())
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "current project".into()),
            drain.since,
            hold["release"].as_str().unwrap_or_default()
        )
        .into();
        hold
    }))
}

/// The GitHub refusal windows still open on this machine (per resource), as
/// `launch_now` reports them: resource, when the window ends, seconds to go.
fn github_backoff_windows(now: gwt_core::timestamp::UtcTimestamp) -> Vec<serde_json::Value> {
    gwt_core::github_budget::BudgetLedger::global()
        .snapshot(now)
        .blocks
        .into_iter()
        .filter(|(_, block)| block.reset_at > now)
        .map(|(resource, block)| {
            serde_json::json!({
                "resource": resource,
                "backoff_until": block.reset_at.to_rfc3339_seconds(),
                "retry_after_secs": block.reset_at.whole_seconds_since(now).max(0),
            })
        })
        .collect()
}

/// Issue #3923 AC-1 / Issue #3961 AC-3: list every provider quota hold in
/// force with the evidence it was formed from.
///
/// Read from the durable prefs — the store every Issues process
/// persists to and the file the PM inspects — so the list can never disagree
/// with that file the way a live projection served by a daemon that predates
/// the hold fields did (it answered `[]` while the file held two providers).
/// Expired and released holds are not listed: they no longer gate anything.
fn run_monitor_quota_hold_list<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let prefs = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let monitor = crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    out.push_str(
        &serde_json::json!({
            "provider_quota_holds": monitor.agent_status_at(&now).provider_quota_holds,
            "source": "durable_prefs",
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

/// Issue #3883 AC-6: recover from "running but untracked" without touching a
/// single running agent.
///
/// The recovery the incident needed was six live panes against three slots,
/// where the fix could not be "close something": all six were working. So this
/// re-adopts launches only after proving their live Session and execution
/// binding. Positive evidence of a different owner retires stale accounting;
/// the live pane is never changed. Closed-Issue bindings are removed on load.
///
/// Judgement comes from the live canvas, exactly as `pane.list` reads it,
/// because the durable snapshot disagreeing with the running windows is the
/// condition being repaired.
fn run_monitor_reconcile<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let observed_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_nanos();
    let live_windows = crate::cli::pane::live_windows(&project_root)
        .map_err(|error| SpecOpsError::from(ApiError::Network(error)))?;
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_nanos();
    let snapshot = crate::IssueMonitorWindowSnapshot {
        project_tab_id: String::new(),
        observed_at: observed_at.clone(),
        windows: live_windows
            .iter()
            .filter(|window| window.preset.requires_process() && !window.is_pm)
            .map(|window| crate::IssueMonitorWindowObservation {
                monitor_owned: true,
                window_id: window.id.clone(),
                issue_number: window.linked_issue_number,
                status: window.status,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: None,
                session_id: window.session_id.clone(),
            })
            .collect(),
    };
    let live_launch_owners =
        crate::issue_monitor_worker::verified_live_launch_owners(&project_root, &snapshot, &now);
    let (prefs, readopted) = crate::mutate_issue_monitor_prefs(&prefs_path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        monitor.record_window_snapshot(snapshot.clone());
        let readopted = monitor.readopt_live_launch_bindings(&live_launch_owners, &observed_at);
        let reconciled = monitor.prefs();
        if reconciled != *prefs {
            *prefs = reconciled;
        }
        readopted
    })
    .map_err(io_as_api_error)?;
    let monitor =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs.clone());
    // The driver's inbox is not persisted. Ask its next scan to recover
    // untracked Launched rows using fresh canvas and execution evidence,
    // rather than pretending a prefs-only mutation changed that projection.
    let delivery = issue_monitor_scan_delivery(request_immediate_monitor_scan(&project_root));
    out.push_str(
        &serde_json::json!({
            "readopted": readopted,
            "active_launches": monitor.active_issue_numbers(),
            "max_active": prefs.max_active_agents,
            "live_windows": live_windows.len(),
            "source": "live_canvas",
            "scan_requested": delivery.scan_requested,
            "scan_delivery": delivery.scan_delivery,
            "scan_error": delivery.scan_error,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(if delivery.scan_requested { 0 } else { 1 })
}

/// Issue #4084 AC-5: release the idle launched windows the live classification
/// found, or report them without touching anything (`dry_run`).
///
/// The classification lives with the driver that observes the canvas — a scan
/// is the only thing that can see which panes exist and what state they are
/// in — so this operation reads that live projection and asks the driver to
/// act. It never invents a classification of its own: without a live monitor
/// projection nothing is released, because a release decided from stale state
/// is exactly the mistaken teardown AC-6 forbids.
fn run_monitor_release_idle<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    number: Option<u64>,
    dry_run: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let status = crate::daemon_publisher::read_issue_monitor_status(&project_root)
        .map_err(|error| io_as_api_error(io::Error::other(error.to_string())))?
        .map(serde_json::from_value::<crate::IssueMonitorAgentStatus>)
        .transpose()
        .map_err(|error| io_as_api_error(io::Error::other(error)))?;
    let Some(status) = status else {
        out.push_str(
            &serde_json::json!({
                "status": "refused",
                "reason": "no_live_classification",
                "detail": "no live Issues driver is publishing the window classification; \
                           start the GWT app for this project and retry",
            })
            .to_string(),
        );
        out.push('\n');
        return Ok(1);
    };
    let targets = status
        .idle_windows
        .iter()
        .filter(|idle| number.is_none_or(|number| idle.issue_number == Some(number)))
        .map(|idle| {
            serde_json::json!({
                "window_id": idle.window_id,
                "issue_number": idle.issue_number,
                "idle_kind": idle.idle_kind.as_str(),
                "idle_since": idle.idle_since,
                "bound": idle.bound,
                "releasable": idle.idle_kind.releasable(),
                // Issue #4131: releasing this row also puts its Issue back on
                // the queue, because the execution it was launched for never
                // settled. The operator should see that before asking.
                "requeue_on_release": idle.requeue_on_release,
            })
        })
        .collect::<Vec<_>>();
    if dry_run {
        out.push_str(
            &serde_json::json!({
                "status": "dry_run",
                "number": number,
                "targets": targets,
                "idle_window_counts": status.idle_window_counts,
            })
            .to_string(),
        );
        out.push('\n');
        return Ok(0);
    }
    let reason = match number {
        Some(number) => format!("released by the operator for Issue #{number}"),
        None => "released by the operator".to_string(),
    };
    let payload = crate::runtime_daemon_events::issue_monitor_payload(
        "control",
        serde_json::json!({
            "idle_release": {
                "number": number,
                "reason": reason,
            }
        }),
        std::process::id(),
    );
    match publish_monitor_config_set(&project_root, payload) {
        Ok(()) => {
            out.push_str(
                &serde_json::json!({
                    "status": "requested",
                    "number": number,
                    "reason": reason,
                    "targets": targets,
                    "detail": "the next scan releases these windows and closes their panes; \
                               a stuck_unknown row is reported, never released",
                })
                .to_string(),
            );
            out.push('\n');
            Ok(0)
        }
        Err(error) => {
            out.push_str(
                &serde_json::json!({
                    "status": "refused",
                    "reason": "control_publish_failed",
                    "detail": error.to_string(),
                })
                .to_string(),
            );
            out.push('\n');
            Ok(1)
        }
    }
}

/// Issue #3923 AC-1 / Issue #3961 AC-4: release one provider's quota
/// hold on the operator's authority.
///
/// The release is applied to the authoritative state. When a daemon owns the
/// control lane, the control lands in its in-memory state inside the same
/// lock-protected commit that persists it — a release that only reached disk
/// was joined away again by the daemon's own rebase, or dropped outright by a
/// daemon that predates the fence. Only when no daemon transport exists (and
/// no authority fence is held) are the durable prefs the authority and
/// written directly. Either way the durable prefs are read back and must
/// carry this release's fence with the provider no longer held; otherwise the
/// operation refuses instead of reporting a release nobody adopted. Every
/// issue the hold was holding is readmitted, and one immediate scan is
/// requested so the queue moves without waiting for the next tick.
fn run_monitor_quota_hold_clear<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    provider: &str,
    reason: &str,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    run_monitor_quota_hold_clear_inner(env, project_root, provider, reason, None, out)
}

pub(super) fn run_monitor_quota_hold_clear_if_matches<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    provider: &str,
    reason: &str,
    expected_reset_at: &str,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    if expected_reset_at.trim().is_empty() {
        return refuse_quota_hold_clear(
            out,
            provider,
            "missing_expected_hold",
            "expected reset time is required",
        );
    }
    run_monitor_quota_hold_clear_inner(
        env,
        project_root,
        provider,
        reason,
        Some(expected_reset_at),
        out,
    )
}

fn run_monitor_quota_hold_clear_inner<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    provider: &str,
    reason: &str,
    expected_reset_at: Option<&str>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    // Refuse before publishing so the daemon never has to reject a control it
    // cannot explain back to the caller.
    let Some(provider) = crate::issue_monitor::normalize_issue_monitor_provider(provider) else {
        return refuse_quota_hold_clear(
            out,
            provider,
            "unknown_provider",
            "provider must name the held agent (for example codex or claude)",
        );
    };
    // Millisecond precision: the fence orders holds by instant, and a hold
    // formed right after this clear must not share its second.
    let released_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis();
    let before = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let held_before = issues_held_by_provider(&before, &provider);

    let mut clear = serde_json::json!({
        "provider": provider,
        "reason": reason,
        "released_at": released_at,
    });
    let key = if let Some(expected) = expected_reset_at {
        clear["expected_reset_at"] = serde_json::json!(expected);
        "quota_hold_clear_if_matches"
    } else {
        "quota_hold_clear"
    };
    let payload = crate::runtime_daemon_events::issue_monitor_payload(
        "control",
        serde_json::json!({key: clear}),
        std::process::id(),
    );
    let delivery = match publish_monitor_config_set(&project_root, payload) {
        Ok(()) => "daemon",
        Err(error) if error.allows_local_fallback() => {
            // No daemon transport: the durable prefs are the authority — unless
            // a fence says a daemon still owns them, in which case the write
            // is refused rather than forked.
            let written = crate::try_mutate_issue_monitor_prefs_without_authority_fence(
                &prefs_path,
                |prefs| {
                    if expected_reset_at.is_some_and(|expected| {
                        prefs
                            .provider_quota_holds
                            .get(&provider)
                            .map(String::as_str)
                            != Some(expected)
                    }) {
                        return Err(std::io::Error::other(
                            "provider quota hold changed; release refused",
                        ));
                    }
                    let mut monitor = crate::IssueMonitorState::with_prefs(
                        crate::IssueMonitorConfig::default(),
                        prefs.clone(),
                    );
                    if matches!(
                        monitor.clear_provider_quota_hold(&provider, reason, &released_at),
                        crate::IssueMonitorProviderQuotaHoldClearOutcome::Cleared { .. }
                    ) {
                        *prefs = monitor.prefs();
                    }
                    Ok(())
                },
            );
            if let Err(error) = written {
                return refuse_quota_hold_clear(
                    out,
                    &provider,
                    "durable_write_refused",
                    &format!(
                        "no daemon transport and the durable prefs refused the release: {error}"
                    ),
                );
            }
            "durable_prefs"
        }
        Err(error) => {
            return refuse_quota_hold_clear(
                out,
                &provider,
                quota_hold_clear_publish_refusal(&error),
                &format!(
                    "the live Issues daemon did not adopt the release ({error}); \
                     a daemon that predates this control rejects it — restart the GWT app and retry"
                ),
            );
        }
    };

    // Adoption proof: the durable prefs must carry this release's fence and
    // must no longer hold the provider. An acknowledgment alone is not it.
    let after = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let release = after
        .provider_quota_hold_releases
        .get(&provider)
        .filter(|release| release.released_at == released_at)
        .cloned();
    let remaining =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), after.clone())
            .agent_status_at(&released_at)
            .provider_quota_holds;
    let still_held = remaining.iter().any(|hold| hold.provider == provider);
    let Some(release) = release.filter(|_| !still_held) else {
        return refuse_quota_hold_clear(
            out,
            &provider,
            "not_adopted",
            &format!(
                "{delivery} accepted the release but the durable prefs do not carry it \
                 (fence recorded: {}, provider still held: {still_held}); the process owning \
                 Issues state may predate this operation — restart the GWT app and retry",
                after.provider_quota_hold_releases.contains_key(&provider)
            ),
        );
    };
    let held_after = issues_held_by_provider(&after, &provider);
    let released_issues = held_before
        .difference(&held_after)
        .copied()
        .collect::<Vec<_>>();
    let scan = issue_monitor_scan_delivery(request_immediate_monitor_scan(&project_root));
    out.push_str(
        &serde_json::json!({
            "provider": provider,
            "status": if release.released_reset_at.is_some() { "cleared" } else { "not_held" },
            "reason": reason,
            "released_at": released_at,
            // Issue #4908 AC-3: a hold with no stated reset reads `unknown`
            // here as it does in the status, never as its internal deadline.
            "released_reset_at": release
                .released_reset_at
                .as_deref()
                .map(crate::issue_monitor::provider_quota_reset_label),
            "released_issues": released_issues,
            "provider_quota_holds": remaining,
            "delivery": delivery,
            "scan_requested": scan.scan_requested,
            "scan_delivery": scan.scan_delivery,
            "scan_error": scan.scan_error,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

/// Issue #3961 AC-4: a stable, greppable name for each way the release can
/// fail to reach the authoritative state.
fn quota_hold_clear_publish_refusal(
    error: &crate::runtime_daemon_events::IssueMonitorControlPublishError,
) -> &'static str {
    use crate::runtime_daemon_events::IssueMonitorControlPublishError as PublishError;
    match error {
        PublishError::Rejected(_) => "daemon_rejected",
        PublishError::OutcomeUnknown(_) => "daemon_outcome_unknown",
        PublishError::Busy(_) => "daemon_busy",
        PublishError::RecoveryBlocked => "authority_recovery_blocked",
        PublishError::TransportUnavailable(_) => "daemon_unavailable",
    }
}

fn refuse_quota_hold_clear(
    out: &mut String,
    provider: &str,
    refusal: &str,
    detail: &str,
) -> Result<i32, SpecOpsError> {
    out.push_str(
        &serde_json::json!({
            "provider": provider,
            "status": "refused",
            "refusal": refusal,
            "detail": detail,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(1)
}

/// Issues whose retry hold mirrors `provider`'s quota hold.
fn issues_held_by_provider(
    prefs: &crate::IssueMonitorPrefs,
    provider: &str,
) -> std::collections::BTreeSet<u64> {
    prefs
        .autonomous_records
        .iter()
        .filter(|record| {
            record
                .retry_hold_provider
                .as_deref()
                .and_then(crate::issue_monitor::normalize_issue_monitor_provider)
                .is_some_and(|held| held == provider)
        })
        .map(|record| record.issue_number)
        .collect()
}

/// SPEC-3431 FR-033 / T-087b: revoke one launch's authority and slot.
///
/// The stop is committed to prefs inside the same lock-protected mutation that
/// evaluated the identity, so a scan running concurrently cannot observe a
/// half-applied stop.
///
/// A live exact runtime is revoked in the same transaction. Its owning host
/// stops the captured PTY through the existing runtime worker, including after
/// the pane has disappeared. The execution generation remains Active so an
/// explicit Session resume can continue through a new runtime incarnation.
///
/// Issue #4200: the launch row is only one of the two holds a launch takes on
/// an Issue. The other is its execution generation. Revoking queue intent does
/// not stop an agent that has already started: an exact live started holder
/// retains its generation. A never-started or dead holder can still be released
/// under Issue #4200 — see
/// [`crate::cli::execution_state::release_revoked_launch_generation`]. The two results are reported
/// separately: `status` is about the launch row, `generation_release` is about
/// the generation. That is also the recovery route for an Issue whose launch
/// row is already gone but whose generation still refuses every relaunch: the
/// stop reports `refused` / `not_running` for the row it did not find, and
/// `released` for the generation it did.
fn run_monitor_stop<E: CliEnv>(
    env: &mut E,
    project_root: Option<&std::path::Path>,
    project_deadline_ms: Option<i64>,
    reason: &str,
    remove_from_queue: bool,
    target: crate::IssueMonitorStopTarget,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let number = target.issue_number;
    // A GUI confirmation only covers one specific overdue drain and seat. Check
    // again under the writer lock, since runtime inspection happens outside it.
    let verify_drain = |monitor: &crate::IssueMonitorState| -> io::Result<()> {
        if let Some(deadline) = project_deadline_ms {
            if deadline > gwt_core::timestamp::UtcTimestamp::now().timestamp_millis()
                || !monitor.project_drain().is_some_and(|drain| {
                    drain.deadline_ms == deadline && drain.targets.contains(&target)
                })
            {
                return Err(io::Error::other(
                    "Project stop or assignment changed. Refresh and try again.",
                ));
            }
        }
        Ok(())
    };
    // No active target means this is an idempotent stop or stranded-generation recovery.
    let observed_prefs = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let mut observed_monitor =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), observed_prefs);
    verify_drain(&observed_monitor).map_err(io_as_api_error)?;
    let observed_identity = observed_monitor.launch_identity(number);
    let caller_session =
        crate::board_read_receipts::caller_session_from_env().filter(|_| observed_identity.active);
    let (target_session, mut board_warning) = if observed_identity.active {
        match monitor_target_session(
            &project_root,
            number,
            observed_identity.window_id.as_deref(),
        ) {
            Ok(session) => (session, None),
            Err(error) => (
                None,
                Some(crate::board_read_receipts::warning(format!(
                    "Monitor target Session lookup in workspace failed: {error}"
                ))),
            ),
        }
    } else {
        (None, None)
    };
    let read_warning = match caller_session {
        Some(session) => match crate::board_read_receipts::recent_owner_unread(
            &project_root,
            &session,
            target_session.as_deref(),
            Some(number),
            gwt_core::timestamp::UtcTimestamp::now(),
        ) {
            Ok(entries) if !entries.is_empty() => {
                out.push_str(&serde_json::json!({"number": number, "status": "refused",
                    "reason": "unread_owner_board_evidence",
                    "board_warning": board_warning,
                    "detail": crate::board_read_receipts::read_required_message("issue.monitor.stop", &entries),
                    "recovery": {"schema_version": 1, "operation": "board.show", "params": {"all": true}}
                }).to_string());
                out.push('\n');
                return Ok(1);
            }
            Ok(_) => None,
            Err(error) => Some(crate::board_read_receipts::warning(error)),
        },
        None => None,
    };
    if let Some(warning) = read_warning {
        match board_warning.as_mut() {
            Some(previous) => {
                previous.push('\n');
                previous.push_str(&warning);
            }
            None => board_warning = Some(warning),
        }
    }
    if let Some(warning) = &board_warning {
        tracing::warn!(%warning, "Monitor stop Board observation failed open");
    }
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let settlement = monitor_execution_settlement(&project_root, number);
    // Session/runtime and OS process inspection must not hold the shared prefs
    // lock. Only capture a request the observed launch would actually accept.
    let captured_runtime_stop_request = if observed_identity.active
        && !matches!(
            observed_monitor.stop_only_with_settlement(&target, reason, &now, settlement),
            crate::IssueMonitorStopOutcome::Mismatch(_)
        ) {
        crate::monitor_duplicate_runtime::capture_stop_request(
            &project_root,
            number,
            observed_identity.window_id.as_deref().unwrap_or_default(),
            target_session.as_deref(),
            &now,
        )
        .map_err(io_as_api_error)?
    } else {
        None
    };
    // Capture the runtime before the external delivery reads: otherwise an
    // in-place continuation could make old delivery evidence stop its successor.
    let observed_execution_identity = target_session.as_deref().and_then(|session_id| {
        gwt_agent::validate_session_id_path_component(session_id).ok()?;
        let session = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        )
        .ok()?;
        gwt_agent::SessionExecutionIdentity::from_session(&session).ok()?
    });
    let delivery_inspected = observed_execution_identity.is_some()
        && matches!(
            settlement,
            crate::IssueMonitorExecutionSettlement::Active
                | crate::IssueMonitorExecutionSettlement::Blocked
        );
    if delivery_inspected
        && captured_runtime_stop_request
            .as_ref()
            .is_some_and(|request| {
                Some(&request.execution_identity) != observed_execution_identity.as_ref()
            })
    {
        return Err(io_as_api_error(io::Error::other(
            "Monitor execution identity changed before delivery inspection; refresh the snapshot before retrying",
        )));
    }
    // A forced drain is a local interruption, never evidence of delivery.
    // Do not perform remote GitHub inspection from the GUI event loop.
    let delivered_identity = if delivery_inspected && project_deadline_ms.is_none() {
        monitor_delivered_execution_identity(
            env,
            &project_root,
            number,
            target_session.as_deref(),
            observed_execution_identity.as_ref(),
        )
    } else {
        None
    };
    if delivery_inspected {
        if !observed_execution_identity
            .as_ref()
            .is_some_and(monitor_delivered_identity_is_current)
        {
            return Err(io_as_api_error(io::Error::other(
                "Monitor execution identity changed during delivery inspection; refresh the snapshot before retrying",
            )));
        }
        let current_runtime_stop_request = crate::monitor_duplicate_runtime::capture_stop_request(
            &project_root,
            number,
            observed_identity.window_id.as_deref().unwrap_or_default(),
            target_session.as_deref(),
            &now,
        )
        .map_err(io_as_api_error)?;
        if current_runtime_stop_request != captured_runtime_stop_request {
            return Err(io_as_api_error(io::Error::other(
                "Monitor runtime changed during delivery inspection; refresh the snapshot before retrying",
            )));
        }
    }
    if delivered_identity.as_ref().is_some_and(|delivered| {
        !matches!(
            crate::cli::delivered_owner::probe_source_surface(&delivered.worktree_path),
            crate::cli::delivered_owner::SourceSurface::Zero { .. }
        )
    }) {
        return Err(io_as_api_error(io::Error::other(
            "Monitor source changed during delivery inspection; refresh the snapshot before retrying",
        )));
    }
    let settlement = if delivered_identity.is_some() {
        crate::IssueMonitorExecutionSettlement::Delivered
    } else {
        settlement
    };
    let (_, (outcome, identity, runtime_stop_request)) =
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            let mut monitor = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                prefs.clone(),
            );
            verify_drain(&monitor)?;
            // Issue #3992 AC-3: read before mutating, so a refusal reports the
            // identity it disagreed with rather than one a later write changed.
            let identity = monitor.launch_identity(number);
            if identity != observed_identity {
                return Err(std::io::Error::other(
                    "Monitor launch identity changed during stop inspection; refresh the snapshot before retrying",
                ));
            }
            if let Some(inspected) = observed_execution_identity.as_ref().filter(|_| delivery_inspected) {
                if !monitor_delivered_session_matches(inspected)
                {
                    return Err(io::Error::other(
                        "Monitor delivery authority or source changed during stop inspection; refresh the snapshot before retrying",
                    ));
                }
            }
            let outcome = monitor.stop_only_with_settlement(&target, reason, &now, settlement);
            let mut runtime_stop_request = None;
            if !matches!(outcome, crate::IssueMonitorStopOutcome::Mismatch(_)) {
                runtime_stop_request = captured_runtime_stop_request.clone();
                if remove_from_queue {
                    monitor.terminal_queue_remove(&[number], &now);
                }
                *prefs = monitor.prefs();
                if let Some(request) = &runtime_stop_request {
                    if !prefs.monitor_runtime_stop_requests.iter().any(|existing| {
                        existing.session_id == request.session_id
                            && existing.execution_identity == request.execution_identity
                            && existing.host_pid == request.host_pid
                            && existing.host_started_at == request.host_started_at
                            && existing.runtime_incarnation == request.runtime_incarnation
                            && existing.child_pid == request.child_pid
                            && existing.child_started_at == request.child_started_at
                    }) {
                        prefs.monitor_runtime_stop_requests.push(request.clone());
                    }
                }
            }
            Ok((outcome, identity, runtime_stop_request))
        })
        .map_err(io_as_api_error)?;

    let (status, stopped_window_id) = match &outcome {
        crate::IssueMonitorStopOutcome::Stopped { window_id } => {
            ("stopped", Some(window_id.clone()))
        }
        crate::IssueMonitorStopOutcome::AlreadyStopped => ("already_stopped", None),
        crate::IssueMonitorStopOutcome::Released { window_id } => {
            ("released", Some(window_id.clone()))
        }
        crate::IssueMonitorStopOutcome::Mismatch(mismatch) => {
            // Fail closed: nothing was written, nothing is torn down, and the
            // caller is told which component disagreed so it can re-read the
            // snapshot rather than retry blindly.
            //
            // Issue #4200: `not_running` is the exception. It says no launch of
            // ours holds this Issue, which is the same conclusion a successful
            // stop reaches, so the generation is released here too — that is
            // the recovery route for an Issue already stranded by a launch
            // whose row is long gone. Every other mismatch means the caller is
            // talking about a different launch, and stays completely inert.
            let mut payload = issue_monitor_stop_refusal(number, *mismatch, &identity);
            // The raw daemon projection includes physical slot occupancy. A
            // pane can remain observable after closure removes its durable
            // launch identity. A projection is evidence for diagnosis only.
            let observed = (!identity.active
                && matches!(
                    mismatch,
                    crate::IssueMonitorStopMismatch::UnknownIssue
                        | crate::IssueMonitorStopMismatch::NotRunning
                ))
            .then(|| monitor_status_projection(&project_root))
            .flatten()
            .filter(|status| status.active_launches.contains(&number));
            if let Some(status) = observed {
                let row = status.inbox.iter().find(|row| row.issue_number == number);
                payload["mismatch"] = "launch_record_missing".into();
                payload["observed_launch"] = serde_json::json!({
                    "active": true,
                    "inbox_state": row.map(|row| row.state),
                    "window_id": row.and_then(|row| row.launched_window_id.as_deref()),
                });
                payload["detail"] = "The daemon counts an active slot for this Issue. The persisted launch record is missing. In this project, compare pane.list with active_sessions in issue.monitor.status, then use pane.close with the confirmed pane id.".into();
                payload["recovery"] = serde_json::json!({
                    "schema_version": 1,
                    "operation": "pane.list",
                    "params": {},
                });
            } else if matches!(mismatch, crate::IssueMonitorStopMismatch::NotRunning) {
                merge_generation_release(
                    &mut payload,
                    release_revoked_launch_generation(&project_root, number, reason),
                );
            }
            out.push_str(&payload.to_string());
            out.push('\n');
            return Ok(1);
        }
    };

    let release = release_revoked_launch_generation(&project_root, number, reason);
    let stopped_window_id = stopped_window_id.filter(|window_id| !window_id.is_empty());
    let mut payload = serde_json::json!({
            "number": number,
            "status": status,
            "reason": reason,
            "removed_from_queue": remove_from_queue,
            "board_warning": board_warning,
            "stopped_window_id": stopped_window_id,
            "runtime_stop": if runtime_stop_request.is_some() { "requested" } else { "not_requested" },
            "runtime_stop_request": runtime_stop_request,
            "runtime_target_source": if runtime_stop_request.is_some() {
                if target_session.is_some() { "persisted_window_session" } else { "unique_current_execution_holder" }
            } else { "none" },
            // Say what is left to do rather than implying the pane is gone.
            "pane_teardown": if runtime_stop_request.is_some() {
                "the owning host will stop the exact captured runtime; the diagnostic pane can be closed separately"
            } else if stopped_window_id.is_some() {
                "close the returned window with pane.close — the launch is already revoked, so the close cannot requeue or relaunch it"
            } else {
                "none"
            },
    });
    merge_generation_release(&mut payload, release);
    out.push_str(&payload.to_string());
    out.push('\n');
    Ok(0)
}

/// Force a confirmed overdue project seat through the same generation and
/// runtime-incarnation checks as issue.monitor.stop.
pub fn force_stop_project_launch(
    project_root: &Path,
    force: crate::issue_monitor::ProjectForceStop,
) -> Result<(), String> {
    let prefs = crate::pm_registry::load_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(project_root),
    )
    .map_err(|error| error.to_string())?;
    if !prefs.settings.paused {
        return Err("The Project Manager is no longer paused.".into());
    }
    let mut env = crate::cli::DefaultCliEnv::new_for_hooks_at(project_root.to_path_buf());
    let mut out = String::new();
    let status = run_monitor_stop(
        &mut env,
        Some(project_root),
        Some(force.deadline_ms),
        "Force stopped by user after project drain deadline",
        false,
        force.target,
        &mut out,
    )
    .map_err(|error| error.to_string())?;
    if status != 0 {
        return Err(
            "Force stop refused. Refresh the project and check the active assignment.".into(),
        );
    }
    Ok(())
}

fn monitor_target_session(
    project_root: &Path,
    number: u64,
    window_id: Option<&str>,
) -> io::Result<Option<String>> {
    let Some(window_id) = window_id else {
        return Ok(None);
    };
    let workspace = crate::persistence::load_workspace_state(
        &crate::persistence::workspace_state_path(project_root),
    )?;
    let raw_id = window_id
        .split_once("::")
        .filter(|(tab, raw)| !tab.is_empty() && !raw.is_empty())
        .map(|(_, raw)| raw);
    // Legacy raw IDs can appear on either side. Two qualified IDs must keep
    // their project-tab identity rather than matching only their raw suffix.
    let mut candidates = workspace.windows.iter().filter(|window| {
        window.id == window_id
            || match raw_id {
                Some(raw) => window.id == raw,
                None => window
                    .id
                    .split_once("::")
                    .filter(|(tab, raw)| !tab.is_empty() && !raw.is_empty())
                    .is_some_and(|(_, raw)| raw == window_id),
            }
    });
    let window = candidates.next().ok_or_else(|| {
        io::Error::other("the Monitor target window is absent from the persisted workspace")
    })?;
    if candidates.next().is_some() {
        return Err(io::Error::other(
            "the Monitor target window identity is ambiguous in the workspace",
        ));
    }
    if window
        .linked_issue_number
        .is_some_and(|owner| owner != number)
    {
        return Err(io::Error::other(
            "the persisted target window belongs to another Issue",
        ));
    }
    window
        .session_id
        .clone()
        .filter(|session| !session.is_empty())
        .map(Some)
        .ok_or_else(|| io::Error::other("the persisted target window has no Session binding"))
}

fn monitor_execution_settlement(
    project_root: &std::path::Path,
    number: u64,
) -> crate::IssueMonitorExecutionSettlement {
    use crate::cli::execution_state::{
        load_owner_generation_ledger, ExecutionControlStatus, ExecutionOwnerKey, ExecutionOwnerKind,
    };
    use crate::IssueMonitorExecutionSettlement as Settlement;
    // A malformed or missing ledger is never evidence of completion. This
    // strict reader validates integrity, unlike the diagnostic status view.
    // Owner kind is validated metadata on the same number-keyed ledger. A
    // missing label cache must not hide a completed design-gated owner.
    let status = [ExecutionOwnerKind::Issue, ExecutionOwnerKind::Spec]
        .into_iter()
        .find_map(|kind| {
            load_owner_generation_ledger(project_root, ExecutionOwnerKey { kind, number })
                .ok()
                .flatten()
        })
        .and_then(|ledger| ledger.current_effective_status());
    match status {
        Some(ExecutionControlStatus::Completed) => Settlement::Completed,
        Some(ExecutionControlStatus::Blocked) => Settlement::Blocked,
        Some(ExecutionControlStatus::Active) => Settlement::Active,
        None => Settlement::Unknown,
    }
}

/// Delivery and local lifecycle settlement are independent. A merged slice can
/// leave an OPEN parent owner and an Active/Blocked generation behind. Only
/// inspect the exact persisted launch holder; a pending launch cannot borrow
/// its predecessor's delivery.
fn monitor_delivered_execution_identity<E: CliEnv>(
    env: &mut E,
    project_root: &Path,
    number: u64,
    target_session: Option<&str>,
    captured_identity: Option<&gwt_agent::SessionExecutionIdentity>,
) -> Option<gwt_agent::SessionExecutionIdentity> {
    use crate::cli::{delivered_owner, execution_state};
    let session_id = target_session?;
    gwt_agent::validate_session_id_path_component(session_id).ok()?;
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()?;
    let identity = gwt_agent::SessionExecutionIdentity::from_session(&session).ok()??;
    if session.id != session_id
        || session.linked_issue_number != Some(number)
        || gwt_core::repo_hash::detect_repo_hash(project_root)?.as_str()
            != identity.repo_hash.as_deref()?
        || captured_identity.is_some_and(|captured| captured != &identity)
    {
        return None;
    }
    let record = execution_state::load(&session.worktree_path).ok()??;
    if record.owner_number != number
        || record.primary_session_id != session_id
        || !execution_state::integrity_ok(&record)
    {
        return None;
    }
    let owner = execution_state::ExecutionOwnerKey {
        kind: record.owner_kind,
        number,
    };
    if !execution_state::execution_binding_authorizes_current_generation(
        &session.worktree_path,
        owner,
        session_id,
        &identity.execution_binding.identity,
    )
    .ok()?
    {
        return None;
    }
    // Refresh both owner and relationship evidence, rather than treating a
    // stale CLOSED cache entry or any historic completion as delivery.
    let gwt_github::FetchResult::Updated(snapshot) =
        env.client().fetch(IssueNumber(number), None).ok()?
    else {
        return None;
    };
    if snapshot.number.0 != number
        || !env
            .fetch_linked_prs(IssueNumber(number))
            .ok()?
            .iter()
            .any(|pr| {
                pr.state.eq_ignore_ascii_case("merged")
                    && pr
                        .merged_at
                        .as_deref()
                        .is_some_and(|at| !at.trim().is_empty())
            })
    {
        return None;
    }
    if !crate::issue_monitor_settlement::fetched_issue_owner_delivery(project_root, number)
        .ok()?
        .is_empty()
        || !matches!(
            delivered_owner::probe_source_surface(&session.worktree_path),
            delivered_owner::SourceSurface::Zero { .. }
        )
        || !monitor_delivered_identity_is_current(&identity)
    {
        return None;
    }
    Some(identity)
}

fn monitor_delivered_identity_is_current(expected: &gwt_agent::SessionExecutionIdentity) -> bool {
    use crate::cli::execution_state;
    let inspect = || -> Option<()> {
        if !monitor_delivered_session_matches(expected) {
            return None;
        }
        let binding = &expected.execution_binding;
        let kind = match binding.owner_kind.as_str() {
            "issue" => execution_state::ExecutionOwnerKind::Issue,
            "spec" => execution_state::ExecutionOwnerKind::Spec,
            _ => return None,
        };
        execution_state::execution_binding_authorizes_current_generation(
            &expected.worktree_path,
            execution_state::ExecutionOwnerKey {
                kind,
                number: binding.owner_number,
            },
            &expected.session_id,
            &binding.identity,
        )
        .ok()?
        .then_some(())
    };
    inspect().is_some()
}

/// Pure durable Session read, safe inside the shared Monitor preferences lock.
fn monitor_delivered_session_matches(expected: &gwt_agent::SessionExecutionIdentity) -> bool {
    gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", expected.session_id)),
    )
    .ok()
    .and_then(|session| {
        gwt_agent::SessionExecutionIdentity::from_session(&session)
            .ok()
            .flatten()
    })
    .as_ref()
        == Some(expected)
}

/// Issue #4200: release the execution generation `number` still holds, if any.
///
/// The owner ledger is repository-scoped but its transaction publishes worktree
/// authority, so the worktree has to be named. The inventory scan resolves it
/// from the same owner-ledger inspection the startup and scan reapers use, so
/// the three can never disagree about which worktree owns a generation.
///
/// Every failure here is reported, never fatal: revoking the launch row is the
/// operation the caller asked for, and a repository that cannot be enumerated
/// (a bare project directory in a test, a missing git dir) must not turn a
/// successful stop into an error.
fn release_revoked_launch_generation(
    project_root: &std::path::Path,
    number: u64,
    reason: &str,
) -> Result<crate::cli::execution_state::LaunchGenerationRelease, String> {
    // A captured live runtime was revoked, not its execution contract. Keep
    // this fence after exit so a faster host worker or a repeated stop cannot
    // reinterpret its Stopped Session as permission to terminalize the ECR.
    if let Some(hold) =
        crate::cli::execution_state::owner_generation_hold_for_project(project_root, number)
            .map_err(|error| error.to_string())?
    {
        if hold.status == crate::cli::execution_state::ExecutionControlStatus::Active {
            let prefs = crate::load_issue_monitor_prefs(
                &crate::issue_monitor_prefs_path_for_repo_path(project_root),
            )
            .map_err(|error| error.to_string())?;
            if prefs.monitor_runtime_stop_requests.iter().any(|request| {
                request.issue_number == number
                    && request.session_id == hold.holder_session_id
                    && request
                        .execution_identity
                        .execution_binding
                        .identity
                        .generation_id
                        == hold.generation_id
            }) {
                return Ok(crate::cli::execution_state::LaunchGenerationRelease::Held {
                    generation_id: hold.generation_id,
                    detail: "exact runtime revoked; resume its Session with a new runtime incarnation to continue the Active execution",
                });
            }
        }
    }
    let worktrees = crate::worktree_inventory::enumerate_worktrees(project_root, None)
        .map(|entries| {
            entries
                .into_iter()
                .map(|entry| entry.path)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|_| vec![project_root.to_path_buf()]);
    let scan = crate::cli::execution_state::inspect_startup_active_generation_ledgers(&worktrees);
    let Some(candidate) = scan
        .candidates
        .into_iter()
        .find(|candidate| candidate.owner.number == number)
    else {
        // The inventory scan only reports Active generations, so "no candidate"
        // covers both "there is nothing to release" and "someone already
        // released it". The operator needs those told apart — the second one is
        // the answer to "why is this Issue still refusing launches?" — and the
        // repository-scoped hold reader answers it without a worktree.
        return Ok(
            match crate::cli::execution_state::owner_generation_hold_for_project(
                project_root,
                number,
            )
            .map_err(|error| error.to_string())?
            {
                Some(hold) => {
                    crate::cli::execution_state::LaunchGenerationRelease::AlreadyTerminal {
                        generation_id: hold.generation_id,
                    }
                }
                None => crate::cli::execution_state::LaunchGenerationRelease::NotHeld,
            },
        );
    };
    crate::cli::execution_state::release_revoked_launch_generation(
        &candidate.worktree,
        candidate.owner,
        &format!("the operator revoked this launch: {reason}"),
    )
    .map_err(|error| error.to_string())
}

fn merge_generation_release(
    payload: &mut serde_json::Value,
    release: Result<crate::cli::execution_state::LaunchGenerationRelease, String>,
) {
    use crate::cli::execution_state::LaunchGenerationRelease as Release;

    let Some(object) = payload.as_object_mut() else {
        return;
    };
    match release {
        Ok(Release::Released {
            generation_id,
            holder_session_id,
        }) => {
            object.insert("generation_release".to_string(), "released".into());
            object.insert("released_generation_id".to_string(), generation_id.into());
            object.insert(
                "released_generation_holder".to_string(),
                holder_session_id.into(),
            );
        }
        Ok(Release::AlreadyTerminal { generation_id }) => {
            object.insert("generation_release".to_string(), "already_terminal".into());
            object.insert("released_generation_id".to_string(), generation_id.into());
        }
        Ok(Release::NotHeld) => {
            object.insert("generation_release".to_string(), "not_held".into());
        }
        Ok(Release::Held {
            generation_id,
            detail,
        }) => {
            object.insert("generation_release".to_string(), "held".into());
            object.insert("released_generation_id".to_string(), generation_id.into());
            object.insert("generation_release_detail".to_string(), detail.into());
        }
        Err(error) => {
            object.insert("generation_release".to_string(), "error".into());
            object.insert("generation_release_detail".to_string(), error.into());
        }
    }
}

/// SPEC-3431 FR-029〜031 / T-081: revoke one launch and requeue its issue for
/// the currently saved launch profile.
///
/// Switching provider is therefore two steps the PM already owns: edit the
/// launch profile, then call this. The relaunch itself still goes through the
/// ordinary claim/slot path — this operation never spawns an agent directly,
/// so `max_active` and the claim gate keep meaning what they meant.
///
/// An immediate scan is requested afterwards so the requeue takes effect now
/// rather than at the next interval tick; that is the whole point of asking for
/// a failover instead of just waiting.
fn run_monitor_failover<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    number: u64,
    reason: &str,
    target: crate::IssueMonitorStopTarget,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let (prefs, (outcome, identity)) =
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            let mut monitor = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                prefs.clone(),
            );
            let identity = monitor.launch_identity(number);
            let outcome = monitor.failover_restart(&target, reason, &now);
            if matches!(
                outcome,
                crate::IssueMonitorFailoverOutcome::Restarting { .. }
            ) {
                *prefs = monitor.prefs();
            }
            Ok((outcome, identity))
        })
        .map_err(io_as_api_error)?;

    let stopped_window_id = match outcome {
        crate::IssueMonitorFailoverOutcome::Restarting { stopped_window_id } => stopped_window_id,
        crate::IssueMonitorFailoverOutcome::AuthorityExhausted => {
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "refused",
                    "reason": "effect_authority_epoch_exhausted",
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
        crate::IssueMonitorFailoverOutcome::Mismatch(mismatch) => {
            out.push_str(&issue_monitor_stop_refusal(number, mismatch, &identity).to_string());
            out.push('\n');
            return Ok(1);
        }
    };

    let delivery = issue_monitor_scan_delivery(request_immediate_monitor_scan(&project_root));

    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": "restarting",
            "reason": reason,
            "stopped_window_id": stopped_window_id,
            "priority_order": prefs.priority_order,
            "launch_profile": prefs.launch_profile.as_ref().map(|profile| &profile.agent_id),
            "scan_requested": delivery.scan_requested,
            "scan_delivery": delivery.scan_delivery,
            "scan_error": delivery.scan_error,
            "pane_teardown": if stopped_window_id.is_some() {
                "close the returned window with pane.close — it is no longer bound to the issue, so the close cannot requeue it"
            } else {
                "none"
            },
        })
        .to_string(),
    );
    out.push('\n');
    // The failover mutation itself is complete even when the follow-up scan
    // authority is unavailable. Keep the established command success
    // contract while reporting scan delivery truthfully in the JSON fields.
    Ok(0)
}

/// Issue #7536: retain an explicit verifier assignment without changing delivery policy.
fn run_monitor_verification_declare<E: CliEnv>(
    env: &mut E,
    project_root: Option<&std::path::Path>,
    number: u64,
    criteria: &[(String, String)],
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    // The client and cache belong to the caller. A target root must retain
    // that repository identity before either fetching its Issue or writing prefs.
    let caller_root = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    if !gwt_core::repo_hash::detect_repo_identity(&caller_root)
        .zip(gwt_core::repo_hash::detect_repo_identity(&project_root))
        .is_some_and(|(caller, target)| caller.hash == target.hash)
    {
        out.push_str(&serde_json::json!({
            "number": number, "status": "refused", "refusal": "repository_mismatch",
            "detail": "project_root must resolve to the caller's repository identity so the Issue client, cache and preference store share one scope",
            "recovery": "invoke issue.monitor.verification.declare from the target repository; linked worktrees and symlinks of the same repository are supported"
        }).to_string());
        out.push('\n');
        return Ok(1);
    }
    let entry = refresh_issue_cache(env, IssueNumber(number))?;
    if entry.snapshot.state != IssueState::Open {
        return Err(SpecOpsError::Validation(
            "verification declarations require an open owner".into(),
        ));
    }
    let source = if gwt_github::body::is_spec_body(&entry.snapshot.body) {
        if let Some(error) = entry.spec_parse_error {
            return Err(SpecOpsError::Validation(format!(
                "cannot read SPEC acceptance: {error}"
            )));
        }
        crate::issue_monitor_worker::acceptance_source_text(&entry.snapshot.body, &entry.spec_body)
    } else {
        entry.snapshot.body
    };
    let path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let (_, result) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        let result = monitor.declare_verification(number, &source, criteria, &now);
        if result.is_ok() {
            *prefs = monitor.prefs();
        }
        Ok(result)
    })
    .map_err(io_as_api_error)?;
    match result {
        Ok(declaration) => {
            let delivery =
                issue_monitor_scan_delivery(request_immediate_monitor_scan(&project_root));
            out.push_str(&serde_json::json!({"number": number, "status": "awaiting_verification",
                "verification_declaration": declaration,
                "scan_requested": delivery.scan_requested, "scan_delivery": delivery.scan_delivery,
                "scan_error": delivery.scan_error,
                "recovery": "when verification is possible, use issue.monitor.requeue with number and reason"}).to_string());
            out.push('\n');
            Ok(0)
        }
        Err(detail) => {
            out.push_str(&serde_json::json!({"number": number, "status": "refused",
                "refusal": "verification_not_ready", "detail": detail,
                "required_state": "delivered, settled owner awaiting_verification with exact remaining ACs and non-empty verifiers",
                "recovery": "inspect issue.monitor.status and the current acceptance criteria; use issue.monitor.requeue to resume implementation"}).to_string());
            out.push('\n');
            Ok(1)
        }
    }
}

/// Issue #3645 AC-1 / #3628 AC-1〜AC-3: release the failure hold on one issue.
///
/// Deliberately not a relaxation of [`run_monitor_failover`]'s gate. That gate
/// resolves an exact live launch, which is the correct contract for handing
/// running work to another provider and an impossible one for a row whose
/// launch is already gone — the state this operation exists for. Keeping them
/// separate means the failover can never be talked into killing a running agent
/// by an operator who meant "recover the dead row".
///
/// An immediate scan is requested afterwards so the recovered issue re-enters
/// the claim path now rather than at the next interval tick.
fn run_monitor_requeue<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    number: u64,
    reason: &str,
    force: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    // Issue #4077 AC-3: read the claim hold before releasing the local one. A
    // foreign claim outlives this operation, and answering `requeued` while it
    // is live is the false `queued` the PM read for 29 minutes.
    //
    // Issue #3992 AC-5: the same projection is the only place a stranded
    // `launched` row is visible from here, so one read answers both.
    let projection = monitor_status_projection(&project_root);
    let by_pm = super::pm::caller_is_registered_pm(&project_root);
    let blocked_by_claim = projection
        .as_ref()
        .and_then(|status| agent_status_blocked_by_claim(status, number));
    let launched_row = projection
        .as_ref()
        .is_some_and(|status| agent_status_has_launched_row(status, number));
    // Issue #4161 AC-5: a Prepared successor/takeover fences the owner's
    // execution generation and refuses every launch, and nothing clears it on
    // its own. Releasing the failure hold here would answer `requeued` and let
    // the next scan fail with the same message forever, so refuse now and name
    // the operation that actually clears the fence.
    if let Some(refusal) = monitor_prepared_generation_fence_refusal(&project_root, number) {
        out.push_str(&refusal.to_string());
        out.push('\n');
        return Ok(1);
    }
    let (prefs, (outcome, released_hold, cleared_retry, completed_stop_reason)) =
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            let mut monitor = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                prefs.clone(),
            );
            let completed_stop_reason = monitor
                .released_completed_reason(number)
                .map(str::to_string);
            if completed_stop_reason.is_some() && !force {
                return Ok((
                    crate::IssueMonitorRequeueOutcome::NotHeld,
                    None,
                    None,
                    completed_stop_reason,
                ));
            }
            let outcome = if by_pm {
                if let Some(refusal) = monitor.pm_resume_refusal(number) {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, refusal));
                }
                monitor.requeue_failed_issue_by_pm(number, reason, &now)
            } else {
                monitor.requeue_failed_issue(number, reason, &now)
            };
            let not_held = matches!(outcome, crate::IssueMonitorRequeueOutcome::NotHeld);
            // Issue #4918 AC-3: a retry floor holds the row without a failure
            // hold, so it reaches here as `NotHeld`. Tried before the holds
            // below because it is the only one that also resets the attempt
            // counter, and a row can carry both a floor and a stale closure
            // record — clearing the floor is what admits it.
            let cleared_retry = if not_held {
                monitor.release_retry_hold_for_operator(number, &now)
            } else {
                None
            };
            let released_hold = if cleared_retry.is_some() {
                Some("retry_backoff")
            } else if not_held && monitor.clear_completion_hold(number) {
                Some("completion")
            } else if not_held && monitor.reopened_issue_awaits_rescan(number) {
                // Issue #4770: the scan that observed the close already dropped
                // this Issue's holds, and `issue.reopen` lifted its closure
                // record. Nothing is left to release; this explicit recovery
                // still needs to admit it to the terminal queue.
                Some("closure")
            } else {
                None
            };
            if released_hold.is_some()
                || matches!(outcome, crate::IssueMonitorRequeueOutcome::Requeued { .. })
            {
                monitor.terminal_queue_push(&[number], "operator", &now);
                *prefs = monitor.prefs();
            }
            Ok((outcome, released_hold, cleared_retry, completed_stop_reason))
        })
        .map_err(io_as_api_error)?;

    if completed_stop_reason.is_some() && !force {
        out.push_str(&serde_json::json!({
            "number": number,
            "status": "refused",
            "refusal": "execution_completed",
            "reason": reason,
            "completed_stop_reason": completed_stop_reason,
            "detail": "the canonical ECR was completed when this launch was released; requeue can relaunch completed work. Pass force:true with a reason to request a fresh attempt explicitly",
        }).to_string());
        out.push('\n');
        return Ok(1);
    }

    let (stale_window_id, attempts_before, attempts_after) = match outcome {
        crate::IssueMonitorRequeueOutcome::Requeued {
            stale_window_id,
            attempts_before,
            attempts_after,
        } => (stale_window_id, attempts_before, attempts_after),
        // Fail closed and name the reason, so the caller can tell "I aimed at a
        // running agent" apart from "there was nothing to recover" instead of
        // retrying blindly.
        crate::IssueMonitorRequeueOutcome::LaunchLive => {
            // Issue #4383: a persisted slot may outlive its window. The same
            // operator recovery still fails closed unless the authenticated
            // canvas and worktree-process observations prove it is gone.
            return run_monitor_release_stranded_launch(
                &prefs_path,
                &project_root,
                number,
                reason,
                &now,
                projection.as_ref(),
                out,
            );
        }
        crate::IssueMonitorRequeueOutcome::NotHeld => {
            if let Some(released_hold) = released_hold {
                let delivery =
                    issue_monitor_scan_delivery(request_immediate_monitor_scan(&project_root));
                out.push_str(
                    &serde_json::json!({
                        "number": number,
                        "status": "requeued",
                        "reason": reason,
                        "released_hold": released_hold,
                        "completed_stop_reason": completed_stop_reason,
                        "warning": completed_stop_reason.as_ref().map(|_| "forced requeue of a completed canonical execution"),
                        // Issue #4918 AC-3: name the floor and the counter that
                        // were discarded. Without them a recovery that threw
                        // away the cap-length backoff reads identically to one
                        // that lifted a closure record.
                        "cleared_retry_hold": cleared_retry.as_ref().map(|cleared| serde_json::json!({
                            "attempts_before": cleared.attempts_before,
                            "max_attempts": cleared.max_attempts,
                            "retry_not_before": cleared.retry_not_before,
                            "hold_reason": cleared.hold_reason,
                            "hold_provider": cleared.hold_provider,
                            "last_failure_message": cleared.last_failure_message,
                        })),
                        "released_at": now,
                        "scan_requested": delivery.scan_requested,
                        "scan_delivery": delivery.scan_delivery,
                        "scan_error": delivery.scan_error,
                        "pane_teardown": "none",
                    })
                    .to_string(),
                );
                out.push('\n');
                return Ok(0);
            }
            // Issue #3683 (AC-3): a `BlockedByClaim` hold lives only in the
            // driving process's inbox, never in the prefs this process reads,
            // so the failure gate above cannot see it. Ask the live daemon's
            // status projection whether the row is claim-blocked and publish
            // an operator release if so; the driver adopts it on its next
            // prefs rebase. Without a daemon there is no in-memory hold to
            // release and the `not_held` refusal stands.
            if let Some(blocked_by_claim) = blocked_by_claim.as_ref() {
                return run_monitor_release_claim_block(
                    &prefs_path,
                    &project_root,
                    number,
                    reason,
                    &now,
                    blocked_by_claim,
                    out,
                );
            }
            // Issue #3992 AC-5: the driver's inbox still reads `launched`
            // while nothing owns the issue. `issue.monitor.stop` cannot help —
            // there is no launch to name, so it answers `unknown_issue` — and
            // the failure gate above is right that nothing failed. Both
            // refusals were correct and the combination left the PM with no
            // way back to the queue at all.
            if launched_row {
                return run_monitor_release_stranded_launch(
                    &prefs_path,
                    &project_root,
                    number,
                    reason,
                    &now,
                    projection.as_ref(),
                    out,
                );
            }
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "refused",
                    "refusal": "not_held",
                    "detail": "no failure or completion hold is present; a delivery annotation is not a hold. Use issue.monitor.launch_now to admit and prioritize this issue",
                    "completion_hold": false,
                    "recommended_operation": "issue.monitor.launch_now",
                    "recommended_params": {"number": number},
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
    };

    let delivery = issue_monitor_scan_delivery(request_immediate_monitor_scan(&project_root));

    // Issue #4077 AC-3: the local hold is gone, but a live claim still owns the
    // issue on GitHub. Name it instead of reporting a queue position the next
    // scan cannot honour.
    let live_claim = blocked_by_claim.filter(|blocked| blocked.is_live_at(&now));
    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": if live_claim.is_some() { "blocked_by_claim" } else { "requeued" },
            "blocked_by_claim": live_claim.as_ref().map(MonitorBlockedClaim::as_json),
            "reason": reason,
            "stale_window_id": stale_window_id,
            "released_at": now,
            "failure_release_version": prefs.failure_release_version,
            "attempts_before": attempts_before,
            "attempts_after": attempts_after,
            "scan_requested": delivery.scan_requested,
            "scan_delivery": delivery.scan_delivery,
            "scan_error": delivery.scan_error,
            "pane_teardown": if stale_window_id.is_some() {
                "close the returned window with pane.close — the release already unbound it from the issue, so the close cannot requeue it again"
            } else {
                "none"
            },
        })
        .to_string(),
    );
    out.push('\n');
    // The release itself is committed even when the follow-up scan authority is
    // unavailable; scan delivery is reported truthfully in the JSON fields.
    Ok(0)
}

/// Issue #4161 AC-5: the refusal an operation that puts an issue back in the
/// launch queue owes its caller while a Prepared transaction fences the
/// owner's execution generation.
///
/// Only a fence that can no longer clear itself refuses: a launch that is
/// materializing right now holds a Prepared transaction too, and the scan it
/// is already running is exactly what the caller wants. A stale fence, by
/// contrast, refuses every launch forever, so answering "queued" is a lie the
/// caller can only discover one scan later. `None` means nothing durable
/// fences the owner and the caller may proceed; an unreadable ledger also
/// answers `None`, because a diagnosis that cannot be made is not evidence
/// that the launch will fail.
fn monitor_prepared_generation_fence_refusal(
    project_root: &std::path::Path,
    number: u64,
) -> Option<serde_json::Value> {
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let fence: Vec<_> = crate::cli::execution_state::blocking_prepared_transactions_for_project(
        project_root,
        number,
    )
    .ok()?
    .into_iter()
    .filter(|transaction| transaction.is_stale_at(now))
    .collect();
    if fence.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "number": number,
        "status": "refused",
        "refusal": "prepared_generation_fence",
        "detail": format!(
            "{} Prepared execution transaction(s) fence issue #{number}'s generation and refuse every launch; clear them with the execution.release_prepared JSON operation, then requeue",
            fence.len()
        ),
        "blocking_prepared_transactions": fence,
    }))
}

/// Issue #4077 AC-3: the claim a `BlockedByClaim` row is waiting on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MonitorBlockedClaim {
    owner: Option<String>,
    claim_id: Option<String>,
    expires_at: Option<String>,
}

impl MonitorBlockedClaim {
    /// Whether the claim is still holding the issue at `now`.
    ///
    /// An unknown expiry counts as live: the block exists, and reporting
    /// `requeued` for a hold nobody can date is exactly the false `queued` this
    /// answer replaces.
    fn is_live_at(&self, now: &str) -> bool {
        self.expires_at
            .as_deref()
            .is_none_or(|expires_at| expires_at > now)
    }

    fn as_json(&self) -> serde_json::Value {
        serde_json::json!({
            "claim_id": self.claim_id,
            "owner": self.owner,
            "expires_at": self.expires_at,
        })
    }
}

/// The live driver's status projection, or `None` when nothing is publishing
/// one.
///
/// Every hold this process cannot see for itself lives in the driver's inbox,
/// which is not persisted; without a projection there is no verifiable hold to
/// release, so each caller keeps its fail-closed refusal.
fn monitor_status_projection(
    project_root: &std::path::Path,
) -> Option<crate::IssueMonitorAgentStatus> {
    serde_json::from_value(monitor_status_publication(project_root)?).ok()
}

fn monitor_status_publication(project_root: &std::path::Path) -> Option<serde_json::Value> {
    crate::daemon_publisher::read_issue_monitor_status(project_root)
        .ok()
        .flatten()
}

/// A launched row is a recovery candidate, including a slot retained after
/// restart. The operator release separately proves an occupied window absent.
fn agent_status_has_launched_row(status: &crate::IssueMonitorAgentStatus, number: u64) -> bool {
    status
        .inbox
        .iter()
        .any(|row| row.issue_number == number && row.state == crate::MonitorInboxState::Launched)
}

fn agent_status_blocked_by_claim(
    status: &crate::IssueMonitorAgentStatus,
    number: u64,
) -> Option<MonitorBlockedClaim> {
    status
        .inbox
        .iter()
        .find(|row| {
            row.issue_number == number && row.state == crate::MonitorInboxState::BlockedByClaim
        })
        .map(|row| MonitorBlockedClaim {
            owner: row.blocked_by_owner.clone(),
            claim_id: row.blocked_by_claim_id.clone(),
            expires_at: row.claim_expires_at.clone(),
        })
}

/// Issue #3683 (AC-3): publish an operator release for a daemon-reported
/// `BlockedByClaim` hold and request an immediate scan, mirroring the
/// requeue-success contract. Safe even if the block was just re-recorded: the
/// next acquire re-validates against the live GitHub claims and re-records the
/// block while a foreign claim is genuinely active.
fn run_monitor_release_claim_block(
    prefs_path: &std::path::Path,
    project_root: &std::path::Path,
    number: u64,
    reason: &str,
    now: &str,
    blocked_by_claim: &MonitorBlockedClaim,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let (prefs, outcome) = crate::try_mutate_issue_monitor_prefs(prefs_path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        let outcome = monitor.release_claim_block(number, reason, now);
        if matches!(outcome, crate::IssueMonitorRequeueOutcome::Requeued { .. }) {
            monitor.terminal_queue_push(&[number], "operator", now);
            *prefs = monitor.prefs();
        }
        Ok(outcome)
    })
    .map_err(io_as_api_error)?;

    match outcome {
        crate::IssueMonitorRequeueOutcome::Requeued { .. } => {}
        // The projection race window is real: a launch can go live between the
        // daemon read and this mutation. Fail closed exactly like the failure
        // path.
        crate::IssueMonitorRequeueOutcome::LaunchLive => {
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "refused",
                    "refusal": "launch_live",
                    "detail": "a launch still owns this issue — use issue.monitor.stop or issue.monitor.failover, which verify the exact live launch identity",
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
        crate::IssueMonitorRequeueOutcome::NotHeld => {
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "refused",
                    "refusal": "not_held",
                    "detail": "no failure is holding this issue out of the queue",
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
    }

    let delivery = issue_monitor_scan_delivery(request_immediate_monitor_scan(project_root));

    // Issue #4077 AC-3: releasing our own hold does not expire the other
    // Monitor's claim comment; the issue stays unlaunchable until it lapses.
    let live_claim = blocked_by_claim.is_live_at(now);
    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": if live_claim { "blocked_by_claim" } else { "requeued" },
            "blocked_by_claim": live_claim.then(|| blocked_by_claim.as_json()),
            "released_hold": "blocked_by_claim",
            "reason": reason,
            "released_at": now,
            "failure_release_version": prefs.failure_release_version,
            "scan_requested": delivery.scan_requested,
            "scan_delivery": delivery.scan_delivery,
            "scan_error": delivery.scan_error,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

/// Issue #3992 AC-5: publish an operator release for a `launched` row whose
/// launch is gone, mirroring the requeue-success contract.
///
/// Safe if the projection was a tick stale: the mutation applies the same
/// fail-closed live-launch gate as every other recovery, so a launch that went
/// live between the read and the write refuses this exactly as it refuses a
/// failure release.
fn run_monitor_release_stranded_launch(
    prefs_path: &std::path::Path,
    project_root: &std::path::Path,
    number: u64,
    reason: &str,
    now: &str,
    projection: Option<&crate::IssueMonitorAgentStatus>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    // Window snapshots are transient driver state, not preferences. Obtain a
    // fresh authenticated list before taking the prefs lock; an unavailable
    // canvas never authorizes release of a slot.
    let live_windows = crate::cli::pane::live_windows(project_root).ok();
    let observations =
        crate::issue_monitor_worker::read_execution_observations(project_root, &[number]);
    let (prefs, outcome) = crate::try_mutate_issue_monitor_prefs(prefs_path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        if let Some(windows) = &live_windows {
            let mut tabs = windows
                .iter()
                .filter_map(|window| window.id.split_once("::").map(|(tab, _)| tab.to_string()))
                .collect::<std::collections::BTreeSet<_>>();
            let bound = monitor.launched_window_id(number).or_else(|| {
                projection.and_then(|status| {
                    status
                        .inbox
                        .iter()
                        .find(|row| row.issue_number == number)
                        .and_then(|row| row.launched_window_id.clone())
                })
            });
            if let Some((tab, raw)) = bound.as_deref().and_then(|bound| bound.split_once("::")) {
                if !tab.is_empty() && !raw.is_empty() {
                    tabs.insert(tab.to_string());
                }
            }
            monitor.record_window_snapshot_for_tabs(
                crate::IssueMonitorWindowSnapshot {
                    project_tab_id: tabs.first().cloned().unwrap_or_default(),
                    observed_at: now.to_string(),
                    windows: windows
                        .iter()
                        .map(|window| crate::IssueMonitorWindowObservation {
                            monitor_owned: true,
                            window_id: window.id.clone(),
                            issue_number: window.linked_issue_number,
                            status: window.status,
                            review_dispatch: false,
                            hold_reason: None,
                            last_output_at: None,
                            session_id: window.session_id.clone(),
                        })
                        .collect(),
                },
                tabs,
            );
        }
        let exited = observations.get(&number).is_some_and(|observation| {
            observation.settlement
                == crate::issue_monitor::IssueMonitorExecutionSettlement::Completed
                && monitor.retire_exited_settled_holder(number, observation, now)
        });
        // The driver may still count a slot its durable prefs no longer hold.
        // That shape caused stop=unknown_issue plus requeue=not_held. Require
        // current positive canvas evidence before releasing its projected slot.
        if projection.is_some_and(|status| status.active_launches.contains(&number))
            && monitor.launched_window_id(number).is_none()
            && !exited
        {
            let bound = projection.and_then(|status| {
                status
                    .inbox
                    .iter()
                    .find(|row| row.issue_number == number)
                    .and_then(|row| row.launched_window_id.as_deref())
            });
            let missing = bound
                .zip(live_windows.as_ref())
                .is_some_and(|(bound, windows)| {
                    bound
                        .split_once("::")
                        .is_some_and(|(tab, raw)| !tab.is_empty() && !raw.is_empty())
                        && !windows.iter().any(|window| {
                            window.id == bound || window.linked_issue_number == Some(number)
                        })
                });
            if !missing {
                return Ok(crate::IssueMonitorRequeueOutcome::LaunchLive);
            }
        }
        crate::issue_monitor_worker::apply_process_holds(&mut monitor, &observations);
        let outcome = monitor.release_stranded_launch(number, reason, now);
        if matches!(outcome, crate::IssueMonitorRequeueOutcome::Requeued { .. }) {
            monitor.terminal_queue_push(&[number], "operator", now);
            *prefs = monitor.prefs();
        }
        Ok(outcome)
    })
    .map_err(io_as_api_error)?;

    match outcome {
        crate::IssueMonitorRequeueOutcome::Requeued { .. } => {}
        crate::IssueMonitorRequeueOutcome::LaunchLive => {
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "refused",
                    "refusal": "launch_live",
                    "detail": "a launch still owns this issue — use issue.monitor.stop or issue.monitor.failover, which verify the exact live launch identity",
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
        crate::IssueMonitorRequeueOutcome::NotHeld => {
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "refused",
                    "refusal": "not_held",
                    "detail": "no failure is holding this issue out of the queue",
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
    }

    let delivery = issue_monitor_scan_delivery(request_immediate_monitor_scan(project_root));
    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": "requeued",
            "released_hold": "stranded_launch",
            "reason": reason,
            "released_at": now,
            "failure_release_version": prefs.failure_release_version,
            "scan_requested": delivery.scan_requested,
            "scan_delivery": delivery.scan_delivery,
            "scan_error": delivery.scan_error,
            "pane_teardown": "none — the row held no live launch; if a window with the row's \
                              stale id somehow still exists, pane.close on it is inert now that \
                              the release unbound it",
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IssueMonitorScanDelivery {
    scan_requested: bool,
    scan_delivery: &'static str,
    scan_error: Option<String>,
}

fn issue_monitor_scan_delivery(result: Result<(), String>) -> IssueMonitorScanDelivery {
    match result {
        Ok(()) => IssueMonitorScanDelivery {
            scan_requested: true,
            scan_delivery: "immediate",
            scan_error: None,
        },
        Err(error) => IssueMonitorScanDelivery {
            scan_requested: false,
            scan_delivery: "unavailable",
            scan_error: Some(error),
        },
    }
}

fn request_immediate_monitor_scan(project_root: &std::path::Path) -> Result<(), String> {
    request_monitor_scan(project_root, None)
}

/// Windows prefers the daemon control lane like Unix (Issue #3526) but keeps
/// the SPEC-3431 FR-124 GUI WebSocket request as the fallback for the
/// GUI-only topology, i.e. before the supervisor has started a daemon for
/// this project.
fn request_monitor_scan(
    project_root: &std::path::Path,
    launch_now: Option<u64>,
) -> Result<(), String> {
    let control = match launch_now {
        Some(number) => serde_json::json!({"launch_now": {"issue_number": number}}),
        None => serde_json::json!({"scan_now": {}}),
    };
    let payload =
        crate::runtime_daemon_events::issue_monitor_payload("control", control, std::process::id());
    let result = publish_monitor_config_set(project_root, payload);
    #[cfg(not(unix))]
    if matches!(
        result,
        Err(crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable(_))
    ) {
        return super::pane::request_issue_monitor_scan_now(project_root, launch_now);
    }
    result.map_err(|error| match error {
        crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable(_) => {
            "daemon_control_unavailable".to_string()
        }
        crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(_) => {
            "scan_delivery_unknown".to_string()
        }
        crate::runtime_daemon_events::IssueMonitorControlPublishError::Busy(_) => {
            "scan_request_busy".to_string()
        }
        crate::runtime_daemon_events::IssueMonitorControlPublishError::RecoveryBlocked => {
            "authority_recovery_blocked".to_string()
        }
        crate::runtime_daemon_events::IssueMonitorControlPublishError::Rejected(_) => {
            "scan_request_rejected".to_string()
        }
    })
}

/// SPEC-3431 FR-031: a stable, greppable name for each refusal.
fn issue_monitor_stop_mismatch_label(mismatch: crate::IssueMonitorStopMismatch) -> &'static str {
    match mismatch {
        crate::IssueMonitorStopMismatch::UnknownIssue => "unknown_issue",
        crate::IssueMonitorStopMismatch::NotRunning => "not_running",
        crate::IssueMonitorStopMismatch::ClaimMismatch => "claim_mismatch",
        crate::IssueMonitorStopMismatch::DeliveryMismatch => "delivery_mismatch",
        crate::IssueMonitorStopMismatch::WindowMismatch => "window_mismatch",
    }
}

/// Issue #3992 AC-3: a refusal that names the launch it disagreed with.
///
/// `mismatch` alone says a component differed but not which value the monitor
/// holds, so a PM reading it cannot tell a stale request apart from a race it
/// lost — and the durable snapshot it would have to read instead is exactly
/// what a short-lived `gwtd` process does not carry. The live identity travels
/// with the refusal so the next request can be built from this answer.
fn issue_monitor_stop_refusal(
    number: u64,
    mismatch: crate::IssueMonitorStopMismatch,
    identity: &crate::IssueMonitorLaunchIdentity,
) -> serde_json::Value {
    serde_json::json!({
        "number": number,
        "status": "refused",
        "mismatch": issue_monitor_stop_mismatch_label(mismatch),
        "live_launch": {
            "active": identity.active,
            "claim_id": identity.claim_id,
            "delivery_id": identity.delivery_id,
            "window_id": identity.window_id,
        },
        "detail": issue_monitor_stop_refusal_detail(mismatch),
    })
}

fn issue_monitor_stop_refusal_detail(mismatch: crate::IssueMonitorStopMismatch) -> &'static str {
    match mismatch {
        crate::IssueMonitorStopMismatch::UnknownIssue => {
            "no launch, failure, or completion for this issue is recorded — if its inbox row \
             still reads `launched`, recover it with issue.monitor.requeue"
        }
        crate::IssueMonitorStopMismatch::NotRunning => {
            "the issue is recorded but no launch is running — use issue.monitor.requeue to \
             return it to the queue"
        }
        crate::IssueMonitorStopMismatch::ClaimMismatch => {
            "another claim holds this launch; retry with the claim_id reported in live_launch"
        }
        crate::IssueMonitorStopMismatch::DeliveryMismatch => {
            "a different pending delivery holds this launch; retry with the delivery_id \
             reported in live_launch"
        }
        crate::IssueMonitorStopMismatch::WindowMismatch => {
            "a different window holds this launch; retry with the window_id reported in \
             live_launch"
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_monitor_config_set(
    prefs: &mut crate::IssueMonitorPrefs,
    allowed_labels: Option<&[String]>,
    enabled: Option<bool>,
    autonomous_mode: Option<bool>,
    max_active: Option<usize>,
    max_active_auto: bool,
    auto_close_merged_issues: Option<bool>,
    launch_agent: Option<&str>,
    update_drain: Option<crate::IssueMonitorUpdateDrainControl>,
    caller_is_resident_pm: bool,
) -> io::Result<()> {
    validate_monitor_config_set(
        allowed_labels,
        enabled,
        autonomous_mode,
        max_active,
        max_active_auto,
        auto_close_merged_issues,
        launch_agent,
        update_drain.as_ref(),
        caller_is_resident_pm,
    )?;
    let mut candidate =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs.clone());
    if let Some(allowed_labels) = allowed_labels {
        candidate.set_allowed_labels(allowed_labels.to_vec());
    }
    if let Some(enabled) = enabled {
        candidate
            .set_enabled_with_effect_revocation(enabled)
            .ok_or_else(|| io::Error::other("Issues authority epoch overflow"))?;
    }
    if let Some(autonomous_mode) = autonomous_mode {
        candidate
            .set_autonomous_mode_with_effect_revocation(autonomous_mode)
            .ok_or_else(|| io::Error::other("Issues authority epoch overflow"))?;
    }
    if max_active.is_some() || max_active_auto {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        candidate.set_max_active_agents_override_with_source(
            max_active,
            crate::issue_monitor::IssueMonitorMaxActiveChangeSource::JsonOperation,
            &now,
        );
    }
    if let Some(auto_close_merged_issues) = auto_close_merged_issues {
        candidate
            .set_auto_close_merged_issues_with_effect_revocation(Some(auto_close_merged_issues))
            .ok_or_else(|| io::Error::other("Issues authority epoch overflow"))?;
    }
    if let Some(launch_agent) = launch_agent {
        candidate
            .switch_launch_profile_agent(launch_agent)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
    }
    apply_update_drain(&mut candidate, update_drain);
    let mut updated = candidate.prefs();
    if let Some(size) = max_active {
        crate::agent_names::resize_shared_roster(&mut updated, size).map_err(io::Error::other)?;
    }
    *prefs = updated;
    Ok(())
}

/// Issue #4037 AC-5: a CLI-raised drain is a manual one, stamped with the
/// running gwt version. Whether a staged update manifest exists is not this
/// surface's question (#3906 wires that); the drain only pauses admission.
pub(crate) fn apply_update_drain(
    monitor: &mut crate::IssueMonitorState,
    update_drain: Option<crate::IssueMonitorUpdateDrainControl>,
) {
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    match update_drain {
        Some(crate::IssueMonitorUpdateDrainControl::Toggle(true)) => monitor.set_update_drain(
            crate::IssueMonitorUpdateDrainReason::Manual,
            env!("CARGO_PKG_VERSION"),
            &now,
        ),
        // Issue #3906 AC-3: the update mechanism names the staged version.
        Some(crate::IssueMonitorUpdateDrainControl::Raise {
            reason,
            version,
            automatic,
        }) => monitor.set_update_drain_with_origin(reason, &version, &now, automatic),
        Some(crate::IssueMonitorUpdateDrainControl::Toggle(false)) => monitor.clear_update_drain(),
        None => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_monitor_config_set(
    allowed_labels: Option<&[String]>,
    enabled: Option<bool>,
    autonomous_mode: Option<bool>,
    max_active: Option<usize>,
    max_active_auto: bool,
    auto_close_merged_issues: Option<bool>,
    launch_agent: Option<&str>,
    update_drain: Option<&crate::IssueMonitorUpdateDrainControl>,
    caller_is_resident_pm: bool,
) -> io::Result<()> {
    if launch_agent.is_some_and(|agent| agent.trim().is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            crate::IssueMonitorLaunchProfileSwitchError::InvalidAgent.to_string(),
        ));
    }
    if allowed_labels.is_none()
        && enabled.is_none()
        && autonomous_mode.is_none()
        && max_active.is_none()
        && !max_active_auto
        && auto_close_merged_issues.is_none()
        && launch_agent.is_none()
        && update_drain.is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "at least one Issues config field is required",
        ));
    }
    // Issue #3814: policy lives in the command handler so both JSON dispatch
    // and direct callers receive the same effect-free ON refusal.
    //
    // SPEC #4778 AC-1: the resident PM is exempt. A fleet that only a GUI click
    // can restart leaves the PM unable to recover the very thing it supervises,
    // which is the deadlock the user asked us to remove. Every other JSON caller
    // still needs the GUI, so the gate keeps its original purpose.
    if !caller_is_resident_pm && (enabled == Some(true) || autonomous_mode == Some(true)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "enabling Issues or autonomous mode requires an explicit GUI action, or the \
             resident PM for this repository",
        ));
    }
    if let Some(size) = max_active {
        crate::agent_names::validate_requested_roster_size(size)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    }
    if max_active == Some(0) || (max_active_auto && max_active.is_some()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "max_active must be greater than zero",
        ));
    }
    Ok(())
}

// One optional parameter per settable config field: the arity tracks the
// wire schema of `issue.monitor.config.set`, so bundling them into a struct
// would only move the same list one indirection away.
#[allow(clippy::too_many_arguments)]
fn run_monitor_config_set<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_config_token: Option<&str>,
    allowed_labels: Option<&[String]>,
    enabled: Option<bool>,
    autonomous_mode: Option<bool>,
    max_active: Option<usize>,
    max_active_auto: bool,
    auto_close_merged_issues: Option<bool>,
    launch_agent: Option<&str>,
    update_drain: Option<crate::IssueMonitorUpdateDrainControl>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    // SPEC #4778 AC-1: resolved once, here, so the refusal and the local
    // fallback below cannot disagree about who the caller is.
    let caller_is_resident_pm = super::pm::caller_is_registered_pm(&project_root);
    validate_monitor_config_set(
        allowed_labels,
        enabled,
        autonomous_mode,
        max_active,
        max_active_auto,
        auto_close_merged_issues,
        launch_agent,
        update_drain.as_ref(),
        caller_is_resident_pm,
    )
    .map_err(io_as_api_error)?;
    crate::agent_registry::preflight_write(&crate::issue_monitor_prefs_path_for_repo_path(
        &project_root,
    ))
    .map_err(io_as_api_error)?;
    // Bind the clear to the captured configuration, so a newly raised drain
    // cannot be cleared while we defer the older captured version.
    let clear_snapshot = if matches!(
        update_drain,
        Some(crate::IssueMonitorUpdateDrainControl::Toggle(false))
    ) {
        Some(
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
                &project_root,
            ))
            .map_err(io_as_api_error)?,
        )
    } else {
        None
    };
    let clear_guard = clear_snapshot
        .as_ref()
        .map(crate::IssueMonitorPrefs::config_token);
    if let Some(snapshot) = &clear_snapshot {
        crate::issue_monitor::check_expected_issue_monitor_config_token(
            snapshot,
            expected_config_token,
        )
        .map_err(io_as_api_error)?;
    }
    let expected_config_token = expected_config_token.or(clear_guard.as_deref());
    let defer_version = clear_snapshot.as_ref().and_then(|prefs| {
        prefs
            .effective_update_drain()
            .filter(|drain| {
                prefs.enabled
                    && drain.reason == crate::IssueMonitorUpdateDrainReason::Auto
                    && drain.automatic.unwrap_or(prefs.autonomous_mode)
            })
            .map(|drain| drain.version.clone())
    });
    // Issue #3923 AC-5: a switch needs a saved profile to switch. Refuse
    // before publishing so the daemon never has to reject a control it
    // cannot explain back to the caller.
    if launch_agent.is_some() {
        let prefs = crate::load_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&project_root),
        )
        .map_err(io_as_api_error)?;
        if prefs.launch_profile.is_none() {
            return Err(io_as_api_error(io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::IssueMonitorLaunchProfileSwitchError::NoSavedProfile.to_string(),
            )));
        }
    }

    // Keep the captured raw hold available if the manifest cannot be saved.
    // A later local CAS failure is a partial success: only this version's
    // host-wide automatic holds have been released, and replacements stay intact.
    let deferred_version = if let Some(version) = defer_version {
        if let Some(pending) = gwt_core::update::load_pending_update_manifest().filter(|pending| {
            pending.version == version
                && !pending.auto_apply_deferred
                && gwt_core::update::pending_version_is_newer(
                    &pending.version,
                    env!("CARGO_PKG_VERSION"),
                )
        }) {
            gwt_core::update::defer_pending_update(&pending.version).map_err(|error| {
                io_as_api_error(io::Error::other(format!(
                    "Host update v{} could not be deferred; this request did not save Issues configuration: {error}",
                    pending.version,
                )))
            })?;
            Some(pending.version)
        } else {
            None
        }
    } else {
        None
    };
    let local_save_error = |error: io::Error| {
        io_as_api_error(if let Some(version) = &deferred_version {
            io::Error::other(format!(
                "Host update v{version} deferred; local configuration save result is unconfirmed. Re-read issue.monitor.status before retrying: {error}"
            ))
        } else {
            error
        })
    };
    let mut config = serde_json::json!({
        "allowed_labels": allowed_labels,
        "enabled": enabled,
        "autonomous_mode": autonomous_mode,
        "max_active_agents": max_active,
        "max_active_mode": max_active_auto.then_some("auto"),
        "auto_close_merged_issues": auto_close_merged_issues,
        "launch_agent": launch_agent,
        "update_drain": update_drain,
        // SPEC #4778 AC-1: the daemon re-checks this against the PM
        // registry, so the handler's verdict is carried, not trusted.
        "resident_pm_session": caller_is_resident_pm
            .then(super::pm::ambient_session_id)
            .flatten(),
    });
    // A legacy daemon ignores unknown config fields. A distinct control kind
    // makes an unsupported guarded write fail closed instead of losing its guard.
    let control = if let Some(expected) = expected_config_token {
        config["expected_config_token"] = serde_json::json!(expected);
        serde_json::json!({"config_set_if_matches": config})
    } else {
        serde_json::json!({"config_set": config})
    };
    let payload =
        crate::runtime_daemon_events::issue_monitor_payload("control", control, std::process::id());
    let publication = publish_monitor_config_set(&project_root, payload);
    let mut recovery_off_only = false;
    if let Err(error) = publication {
        // Issue #4804: a blocked worker cannot grant authority, but the
        // registered PM must retain OFF and capacity control. Keep every other
        // control fail-closed, including an ON bundled with a capacity change.
        let recovery_control = matches!(
            &error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::RecoveryBlocked
        ) && caller_is_resident_pm
            && enabled != Some(true)
            && allowed_labels.is_none()
            && autonomous_mode.is_none()
            && auto_close_merged_issues.is_none()
            && launch_agent.is_none()
            && update_drain.is_none();
        if !error.allows_local_fallback() && !recovery_control {
            return Err(local_save_error(io::Error::other(error.to_string())));
        }
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
        let control_id = uuid::Uuid::new_v4().to_string();
        let mut shared_write_started = false;
        let mutation = |prefs: &mut crate::IssueMonitorPrefs| {
            if recovery_control && !super::pm::caller_is_registered_pm(&project_root) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "blocked Issues recovery control requires the registered PM",
                ));
            }
            let mut candidate = prefs.clone();
            apply_monitor_config_set(
                &mut candidate,
                allowed_labels,
                enabled,
                autonomous_mode,
                max_active,
                max_active_auto,
                auto_close_merged_issues,
                launch_agent,
                update_drain.clone(),
                caller_is_resident_pm,
            )?;
            let requested = candidate
                .max_active_last_change
                .as_ref()
                .filter(|_| max_active.is_some() || max_active_auto);
            shared_write_started = requested.is_some();
            let policy = crate::machine_agent_settings::checked_update(
                prefs,
                expected_config_token,
                requested,
                &control_id,
            )?;
            crate::issue_monitor::apply_machine_policy_to_prefs(&mut candidate, &policy);
            *prefs = candidate;
            Ok(())
        };
        recovery_off_only =
            recovery_control && enabled == Some(false) && max_active.is_none() && !max_active_auto;
        let commit = if recovery_off_only {
            crate::issue_monitor::disable_issue_monitor_during_recovery(
                &prefs_path,
                expected_config_token,
                || super::pm::caller_is_registered_pm(&project_root),
            )
            .map(|prefs| (prefs, ()))
        } else if recovery_control {
            // This is the same typed, locked transaction used by direct stop:
            // preserve the fence and reject unreadable prefs or epoch overflow.
            crate::try_mutate_issue_monitor_prefs(&prefs_path, mutation)
        } else {
            crate::try_mutate_issue_monitor_prefs_without_authority_fence(&prefs_path, mutation)
        };
        commit.map_err(|error| {
            if shared_write_started && error.to_string() != crate::issue_monitor::ISSUE_MONITOR_CONFIG_CONFLICT_ERROR {
                local_save_error(io::Error::other(format!(
                    "shared Max active save outcome is uncertain (control {control_id}); machine policy may be committed while project configuration is not. Re-read issue.monitor.status before retrying: {error}"
                )))
            } else {
                local_save_error(error)
            }
        })?;
    }
    let prefs = crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
        &project_root,
    ))
    .map_err(local_save_error)?;
    let mut monitor =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs.clone());
    if !recovery_off_only {
        monitor.refresh_agent_capacity(&project_root);
    }
    out.push_str(
        &serde_json::json!({
            "config_token": prefs.config_token(),
            "saved_config": prefs.config_observation(),
            "allowed_labels": prefs.allowed_labels,
            "enabled": prefs.enabled,
            "autonomous_mode": prefs.autonomous_mode,
            "max_active": monitor.effective_max_active_agents(),
            "max_active_agents_override": monitor.max_active_agents_policy().0,
            "max_active_mode": if monitor.max_active_agents_policy().0.is_some() { "manual" } else { "auto" },
            "agent_capacity": monitor.status_view().agent_capacity,
            "auto_close_merged_issues": prefs.auto_close_merged_issues,
            "auto_close_merged_issues_effective": prefs
                .auto_close_merged_issues
                .unwrap_or(prefs.autonomous_mode),
            "launch_profile": prefs.launch_profile.as_ref().map(|profile| {
                crate::issue_monitor_launch_profile_summary(&profile.clone().into())
            }),
            "update_drain": prefs.update_drain,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

fn monitor_tiers_projection(prefs: &crate::IssueMonitorPrefs) -> serde_json::Value {
    serde_json::json!({
        "auto": prefs.launch_auto,
        "tiers": prefs.effective_launch_tiers(),
        "configured_tiers": prefs.launch_tiers,
        "tier_overrides": prefs.tier_overrides,
        "issue_tiers": prefs.issue_tiers,
        "landing_stats": prefs.tier_landing_stats(),
        "saved_config": prefs.config_observation(),
        "config_token": prefs.config_token(),
    })
}

fn run_monitor_tiers<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    let prefs =
        crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
            .map_err(io_as_api_error)?;
    out.push_str(&monitor_tiers_projection(&prefs).to_string());
    out.push('\n');
    Ok(0)
}

fn apply_monitor_tiers_set(
    prefs: &mut crate::IssueMonitorPrefs,
    auto: bool,
    tiers: Option<Vec<Vec<crate::IssueMonitorLaunchProfile>>>,
) -> io::Result<()> {
    if let Some(tiers) = &tiers {
        if !(1..=255).contains(&tiers.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tiers must contain between 1 and 255 tiers",
            ));
        }
        for tier in tiers {
            validate_monitor_profiles_set(tier, None)?;
        }
    }
    prefs
        .advance_effect_authority_epoch()
        .ok_or_else(|| io::Error::other("Issues authority epoch overflow"))?;
    let mut monitor =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs.clone());
    monitor.set_launch_tiers(auto, tiers.unwrap_or_default());
    *prefs = monitor.prefs();
    Ok(())
}

fn run_monitor_tiers_set<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_config_token: Option<&str>,
    auto: bool,
    tiers: Option<Vec<Vec<crate::IssueMonitorLaunchProfile>>>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
    let (prefs, ()) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        crate::issue_monitor::check_expected_issue_monitor_config_token(
            prefs,
            expected_config_token,
        )?;
        apply_monitor_tiers_set(prefs, auto, tiers)
    })
    .map_err(io_as_api_error)?;
    out.push_str(&monitor_tiers_projection(&prefs).to_string());
    out.push('\n');
    Ok(0)
}

fn run_monitor_tier_set<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_config_token: Option<&str>,
    number: u64,
    tier: u8,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = issue_monitor_project_root(env, project_root)?;
    let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
    let (prefs, ()) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        prefs.apply_issue_minimum_launch_tier(number, tier, expected_config_token)
    })
    .map_err(io_as_api_error)?;
    out.push_str(&monitor_tiers_projection(&prefs).to_string());
    out.push('\n');
    Ok(0)
}

/// SPEC #3914 FR-011: the pool projection shared by `issue.monitor.profiles`
/// and the `profiles.set` reply: every candidate with its pool index, summary
/// and current hold, plus the provider holds.
fn monitor_profiles_projection(prefs: &crate::IssueMonitorPrefs) -> serde_json::Value {
    let monitor =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs.clone());
    let status = monitor.status_view();
    let launch_profiles = prefs
        .launch_profile_pool()
        .iter()
        .zip(status.launch_profile_candidates.iter())
        .map(|(profile, candidate)| {
            let mut value = serde_json::to_value(profile).unwrap_or_default();
            if let Some(object) = value.as_object_mut() {
                object.insert("index".to_string(), serde_json::json!(candidate.index));
                object.insert("summary".to_string(), serde_json::json!(candidate.summary));
                let initial_prompt_supported = gwt_agent::resolve_agent_id(&profile.agent_id)
                    .is_some_and(|agent| agent.supports_monitor_initial_prompt());
                object.insert(
                    "initial_prompt_supported".to_string(),
                    serde_json::json!(initial_prompt_supported),
                );
                if !initial_prompt_supported {
                    object.insert(
                        "initial_prompt_recovery".to_string(),
                        serde_json::json!("Use issue.monitor.profiles.set to select Claude Code, Codex, Grok Build, or Hermes for initial prompt delivery"),
                    );
                }
                object.insert(
                    "prefer_for".to_string(),
                    serde_json::json!(candidate.prefer_for),
                );
                if let Some(held_until) = &candidate.held_until {
                    object.insert("held_until".to_string(), serde_json::json!(held_until));
                }
            }
            value
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "profiles_token": monitor_profiles_token(prefs),
        "launch_profiles": launch_profiles,
        "launch_profile_summary": status.launch_profile_summary,
        "provider_quota_holds": status.provider_quota_holds,
    })
}

/// Project pool/head observation. Captured requests also fence the shared
/// settings generation when resolving a registered person's omitted core.
fn monitor_profiles_token(prefs: &crate::IssueMonitorPrefs) -> String {
    use sha2::Digest;
    let observed = serde_json::to_vec(&(prefs.launch_profile_pool(), &prefs.launch_profile))
        .expect("saved launch profiles serialize");
    format!("profiles-v1:{:x}", sha2::Sha256::digest(observed))
}

fn run_monitor_profiles<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    let prefs = crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
        &project_root,
    ))
    .map_err(io_as_api_error)?;
    out.push_str(&monitor_profiles_projection(&prefs).to_string());
    out.push('\n');
    Ok(0)
}

/// SPEC #3914 FR-011: `prefer_for` entries are `type:` / `kind:` / `label:`
/// followed by a lowercase token (`^(type|kind|label):[a-z0-9_.-]+$`).
fn is_valid_prefer_for_tag(tag: &str) -> bool {
    let Some((prefix, value)) = tag.split_once(':') else {
        return false;
    };
    matches!(prefix, "type" | "kind" | "label")
        && !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte)
        })
}

/// SPEC #3914 FR-011 / AC-8: the pool must be non-empty, unique per provider,
/// limited to known agents, and carry well-formed routing tags.
/// Shared by the daemon control and the local
/// fallback so the two can never accept different pools.
pub fn validate_monitor_profiles_set(
    profiles: &[crate::IssueMonitorLaunchProfile],
    _usage_threshold_percent: Option<u8>,
) -> io::Result<()> {
    if profiles.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "profiles must contain at least one launch candidate",
        ));
    }
    let mut providers = std::collections::BTreeSet::new();
    for profile in profiles {
        let provider = match gwt_agent::resolve_agent_id(&profile.agent_id) {
            Some(gwt_agent::AgentId::Custom(id))
                if crate::issue_monitor::custom_coding_agent_definition(&id).is_some() =>
            {
                id.to_ascii_lowercase()
            }
            Some(gwt_agent::AgentId::Custom(_)) | None => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown agent_id {:?}", profile.agent_id),
                ));
            }
            Some(agent_id) => agent_id.command().to_ascii_lowercase(),
        };
        if provider != "codex" && profile.codex_speed != gwt_agent::CodexSpeed::Off {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "codex_speed is only supported for Codex launch profiles",
            ));
        }
        let identity = crate::issue_monitor::launch_profile_identity(profile);
        if !providers.insert(identity) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("duplicate launch candidate for provider {provider}"),
            ));
        }
        if let Some(tag) = profile
            .prefer_for
            .iter()
            .find(|tag| !is_valid_prefer_for_tag(tag))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("prefer_for entry {tag:?} must match ^(type|kind|label):[a-z0-9_.-]+$"),
            ));
        }
    }
    Ok(())
}

fn apply_monitor_profiles_set(
    prefs: &mut crate::IssueMonitorPrefs,
    profiles: &[crate::IssueMonitorLaunchProfile],
    usage_threshold_percent: Option<u8>,
) -> io::Result<()> {
    validate_monitor_profiles_set(profiles, usage_threshold_percent)?;
    crate::agent_names::validate_registered_profiles(prefs, profiles).map_err(io::Error::other)?;
    let mut candidate =
        crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs.clone());
    // Same revocation the GUI save performs: proposals prepared against the
    // previous pool must not commit under the new one.
    candidate
        .advance_effect_authority_epoch()
        .ok_or_else(|| io::Error::other("Issues authority epoch overflow"))?;
    candidate.set_launch_profile_pool(profiles.to_vec());
    *prefs = candidate.prefs();
    Ok(())
}

fn run_monitor_profiles_set<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    expected_profiles_token: Option<&str>,
    profiles: Vec<crate::IssueMonitorLaunchProfilePatch>,
    usage_threshold_percent: Option<u8>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    set_monitor_profiles(
        &project_root,
        expected_profiles_token,
        profiles,
        usage_threshold_percent,
        out,
        publish_monitor_config_set,
    )
}

fn set_monitor_profiles(
    project_root: &std::path::Path,
    expected_profiles_token: Option<&str>,
    profiles: Vec<crate::IssueMonitorLaunchProfilePatch>,
    usage_threshold_percent: Option<u8>,
    out: &mut String,
    publish: impl FnOnce(
        &std::path::Path,
        serde_json::Value,
    )
        -> Result<(), crate::runtime_daemon_events::IssueMonitorControlPublishError>,
) -> Result<i32, SpecOpsError> {
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project_root);
    crate::agent_registry::preflight_write(&prefs_path).map_err(io_as_api_error)?;
    let saved = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    if expected_profiles_token.is_some_and(|expected| expected != monitor_profiles_token(&saved)) {
        return Err(io_as_api_error(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Issues profiles changed since observation; re-read issue.monitor.profiles and reconsider the pool before retrying",
        )));
    }
    // Capture exactly the token's pool/head. The unchanged daemon/fallback
    // read-set comparison fences this observation under the writer lock;
    // no new precondition is sent for an older daemon to silently ignore.
    let request = crate::issue_monitor::IssueMonitorProfilesSetRequest::capture(&saved, profiles)
        .map_err(io_as_api_error)?;

    let payload = crate::runtime_daemon_events::issue_monitor_payload(
        "control",
        serde_json::json!({"profiles_patch": request}),
        std::process::id(),
    );
    let (prefs, changes) = match publish(project_root, payload) {
        Ok(()) => {
            // The ACK proves this read set was checked and merged inside the
            // daemon transaction. Reconstruct that exact committed pool for
            // the response; a later disk read could mix two different writes.
            let (profiles, changes) = request.resolve(&saved).map_err(io_as_api_error)?;
            let mut committed = saved;
            committed.set_launch_profile_pool(profiles);
            (committed, changes)
        }
        Err(error) if error.allows_local_fallback() => {
            crate::try_mutate_issue_monitor_prefs_without_authority_fence(&prefs_path, |prefs| {
                let (profiles, changes) = request.resolve(prefs)?;
                apply_monitor_profiles_set(prefs, &profiles, usage_threshold_percent)?;
                Ok(changes)
            })
            .map_err(io_as_api_error)?
        }
        Err(error) => {
            return Err(io_as_api_error(io::Error::other(error.to_string())));
        }
    };
    let mut projection = monitor_profiles_projection(&prefs);
    if let Some(object) = projection.as_object_mut() {
        // Issue #4079 AC-5: say which omitted fields were carried over and
        // which fell back to their defaults.
        object.insert("changes".to_string(), serde_json::json!(changes));
    }
    out.push_str(&projection.to_string());
    out.push('\n');
    Ok(0)
}

fn publish_monitor_config_set(
    project_root: &std::path::Path,
    payload: serde_json::Value,
) -> Result<(), crate::runtime_daemon_events::IssueMonitorControlPublishError> {
    crate::daemon_publisher::publish_durable_issue_monitor_control(project_root, payload)
}

/// Issue #3844: the Issue an agent's wait declaration is about. The launch
/// context (`GWT_AUTONOMOUS_ISSUE`) names the owner, so a monitor-launched
/// agent may omit `number`; an explicit `number` always wins.
fn resolve_monitor_wait_issue_number(
    explicit: Option<u64>,
    launch_context: Option<&str>,
) -> Option<u64> {
    explicit.or_else(|| launch_context?.trim().parse::<u64>().ok())
}

// Wait declarations are durable CLI commands, outside the GUI's 200ms hot path.
// Keep a bounded budget for both the preflight and the single publish; never
// replay an ambiguous ACK timeout or write around the daemon's authority.
const MONITOR_WAIT_IPC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Issue #3844: whether `number` has a live launch in Issues that
/// owns `project_root` — the daemon snapshot when one is running, the
/// persisted prefs otherwise.
fn monitor_launch_is_live(
    project_root: &std::path::Path,
    number: u64,
) -> Result<bool, SpecOpsError> {
    if let Some(status) = crate::daemon_publisher::read_issue_monitor_status_with_timeout(
        project_root,
        MONITOR_WAIT_IPC_TIMEOUT,
    )
    .map_err(|error| io_as_api_error(io::Error::other(error.to_string())))?
    {
        let status = serde_json::from_value::<crate::IssueMonitorAgentStatus>(status)
            .map_err(|error| io_as_api_error(io::Error::other(error)))?;
        return Ok(status.active_launches.contains(&number));
    }
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project_root);
    let prefs = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    let monitor = crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
    Ok(monitor.active_issue_numbers().contains(&number))
}

fn publish_monitor_wait_control(
    project_root: &std::path::Path,
    wait: serde_json::Value,
) -> Result<(), crate::runtime_daemon_events::IssueMonitorControlPublishError> {
    let payload = crate::runtime_daemon_events::issue_monitor_payload(
        "control",
        serde_json::json!({ "wait": wait }),
        std::process::id(),
    );
    crate::daemon_publisher::publish_issue_monitor_control_with_timeout(
        project_root,
        payload,
        MONITOR_WAIT_IPC_TIMEOUT,
    )
}

/// Issue #4078 AC-2: commit the wait declaration straight to the durable Issue
/// Monitor prefs when no daemon is reachable to publish it to.
///
/// Only reached for a definitely-unsent publish. The prefs writer re-checks the
/// daemon authority fence under its own lock, so a daemon that appears between
/// the publish attempt and the commit refuses the write rather than racing the
/// daemon's own copy of the record.
fn record_monitor_wait_in_prefs(
    project_root: &std::path::Path,
    number: u64,
    reason: &str,
    resume_condition: &str,
    clear: bool,
    now: &str,
) -> Result<(), String> {
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project_root);
    mutate_monitor_wait_with_subject(
        project_root,
        &prefs_path,
        number,
        !clear,
        |prefs, subject| {
            let position = prefs
                .autonomous_records
                .iter()
                .position(|record| record.issue_number == number);
            let index = match position {
                Some(index) => index,
                None => {
                    prefs
                        .autonomous_records
                        .push(crate::AutonomousIssueRecord::new(number));
                    prefs.autonomous_records.len() - 1
                }
            };
            let record = &mut prefs.autonomous_records[index];
            if clear {
                crate::clear_wait_on_record(record, now);
            } else {
                if let Some(subject) = subject {
                    if !crate::issue_monitor::apply_wait_subject_on_record(record, subject) {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "wait provenance changed before fallback declaration",
                        ));
                    }
                }
                if record.wait.as_ref().is_some_and(|wait| {
                    let commit_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
                    !crate::issue_monitor::wait_cap_has_time(wait, &commit_at)
                }) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        crate::runtime_daemon_events::ISSUE_MONITOR_WAIT_CAP_EXPIRED_ERROR,
                    ));
                }
                crate::declare_wait_on_record(record, reason, resume_condition, now);
            }
            Ok(())
        },
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// The fallback changes only the target record from the latest locked prefs.
/// Preserve its original subject on clear/invalidation; a fresh declaration
/// captures native authority before taking prefs, then checks it again leased.
fn mutate_monitor_wait_with_subject<T>(
    project_root: &std::path::Path,
    prefs_path: &std::path::Path,
    number: u64,
    declare: bool,
    mutation: impl FnOnce(
        &mut crate::IssueMonitorPrefs,
        Option<&crate::issue_monitor::IssueMonitorWaitSubject>,
    ) -> io::Result<T>,
) -> io::Result<(crate::IssueMonitorPrefs, T)> {
    let snapshot = crate::load_issue_monitor_prefs(prefs_path)?;
    let record = snapshot
        .autonomous_records
        .iter()
        .find(|record| record.issue_number == number);
    let original = record
        .and_then(|record| record.wait_control.as_ref())
        .map(|control| control.subject.clone());
    let original_wait = (
        record.and_then(|record| record.wait_control.as_ref()),
        record.and_then(|record| record.wait.as_ref()),
    );
    let legacy_wait =
        record.is_some_and(|record| record.wait.is_some() && record.wait_control.is_none());
    let subject = if declare && !legacy_wait {
        let current = super::execution_state::capture_current_wait_subject(project_root, number)?;
        if original.is_some() && current.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "typed wait has no current native subject",
            ));
        }
        current
    } else {
        original.clone()
    };
    let subjects = subject.iter().cloned().collect::<Vec<_>>();
    super::execution_state::with_wait_subject_leases(project_root, &subjects, |live, _retired| {
        if declare
            && subject
                .as_ref()
                .is_some_and(|subject| !live.contains(subject))
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "wait subject changed before fallback",
            ));
        }
        crate::try_mutate_issue_monitor_prefs_without_authority_fence(prefs_path, |prefs| {
            let record = prefs
                .autonomous_records
                .iter()
                .find(|record| record.issue_number == number);
            let control = record.and_then(|record| record.wait_control.as_ref());
            let wait = record.and_then(|record| record.wait.as_ref());
            if (control, wait) != original_wait
                || (declare
                    && control.is_some_and(|control| {
                        control.ended && Some(&control.subject) == subject.as_ref()
                    }))
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "wait state changed before fallback commit",
                ));
            }
            gwt_core::operation_deadline::ensure_remaining("wait fallback commit")?;
            mutation(prefs, subject.as_ref())
        })
    })
}

/// Issue #3844 AC-1/AC-2: tell Issues that the current launch is
/// waiting (`reason`, `resume_condition`) or has resumed (`clear`). The daemon
/// records the declaration on the issue's autonomous record, where stuck
/// detection honours it for at most [`crate::AUTONOMOUS_WAIT_MAX_SECS`] and the
/// PM reads it back from `issue.monitor.status`.
fn run_monitor_wait<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    number: Option<u64>,
    reason: Option<&str>,
    resume_condition: Option<&str>,
    clear: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    use crate::runtime_daemon_events::{
        IssueMonitorControlPublishError, ISSUE_MONITOR_WAIT_CAP_EXPIRED_ERROR,
    };

    let launch_context =
        gwt_core::env::var(crate::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV).ok();
    let Some(number) = resolve_monitor_wait_issue_number(number, launch_context.as_deref()) else {
        out.push_str(
            &serde_json::json!({
                "status": "refused",
                "refusal": "issue_unknown",
                "detail": "pass params.number, or run inside a monitor-launched session where GWT_AUTONOMOUS_ISSUE names the owner Issue. This refusal changed nothing: it does not release your verification lease or any other exclusivity, so retry with an explicit params.number instead of tearing down held resources in a finally block.",
            })
            .to_string(),
        );
        out.push('\n');
        return Ok(1);
    };
    let project_root = issue_monitor_project_root(env, project_root)?;
    if !monitor_launch_is_live(&project_root, number)? {
        // Fail closed: a wait only suspends stuck detection for a launch that
        // exists, and accepting one for a queued or parked row would tell the
        // caller it is protected when nothing is.
        out.push_str(
            &serde_json::json!({
                "number": number,
                "status": "refused",
                "refusal": "not_launched",
                "detail": "no live Issues launch owns this issue; only the running agent of a launched issue can declare a wait",
            })
            .to_string(),
        );
        out.push('\n');
        return Ok(1);
    }
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let wait = if clear {
        serde_json::json!({ "issue_number": number, "clear": true, "at": now })
    } else {
        serde_json::json!({
            "issue_number": number,
            "reason": reason.unwrap_or_default(),
            "resume_condition": resume_condition.unwrap_or_default(),
            "at": now,
        })
    };
    // Issue #4078 AC-2: publishing is how a *running* daemon learns about the
    // wait, not what makes the declaration true. Where no daemon is reachable —
    // the shape a platform without a publish transport produces — the
    // declaration is committed to the durable prefs the offline
    // `issue.monitor.status` projection already reads, so an agent is never
    // left unable to say it is waiting.
    let transport = match publish_monitor_wait_control(&project_root, wait) {
        Ok(()) => "daemon",
        Err(error) if error.allows_local_fallback() => {
            if let Err(commit_error) = record_monitor_wait_in_prefs(
                &project_root,
                number,
                reason.unwrap_or_default(),
                resume_condition.unwrap_or_default(),
                clear,
                &now,
            ) {
                if commit_error == ISSUE_MONITOR_WAIT_CAP_EXPIRED_ERROR {
                    return Ok(refuse_expired_monitor_wait(out, number));
                }
                out.push_str(
                    &serde_json::json!({
                        "number": number,
                        "status": "failed",
                        "detail": format!(
                            "wait declaration could not be published ({error}) or recorded locally: {commit_error}"
                        ),
                    })
                    .to_string(),
                );
                out.push('\n');
                return Ok(1);
            }
            "local"
        }
        Err(IssueMonitorControlPublishError::Rejected(message))
            if message == ISSUE_MONITOR_WAIT_CAP_EXPIRED_ERROR =>
        {
            return Ok(refuse_expired_monitor_wait(out, number));
        }
        Err(error) => {
            // Ambiguous or rejected: a second writer here could contradict the
            // daemon's own copy of the record, so this stays fail-closed.
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "failed",
                    "refusal": quota_hold_clear_publish_refusal(&error),
                    "detail": format!("wait declaration publish failed: {error}"),
                    "recovery": "run issue.monitor.status with this project root to inspect active_launches and last_error (including prefs-lock holder/deadline diagnostics); an unknown outcome may already be committed, so check waiting before retrying and never write prefs around daemon authority",
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
    };
    let mut response = serde_json::json!({
        "number": number,
        "status": if clear { "cleared" } else { "waiting" },
        "at": now,
        "transport": transport,
    });
    if !clear {
        response["reason"] = serde_json::Value::from(reason.unwrap_or_default());
        response["resume_condition"] =
            serde_json::Value::from(resume_condition.unwrap_or_default());
        response["max_wait_secs"] = serde_json::Value::from(crate::AUTONOMOUS_WAIT_MAX_SECS);
        response["detail"] = serde_json::Value::from(
            "the wait cap is measured from the original declaration; read waiting.in_force and waiting.expires_at in issue.monitor.status, and clear the wait with params.clear:true when you resume",
        );
    }
    out.push_str(&response.to_string());
    out.push('\n');
    Ok(0)
}

fn refuse_expired_monitor_wait(out: &mut String, number: u64) -> i32 {
    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": "refused",
            "refusal": "wait_cap_expired",
            "in_force": false,
            "detail": "the original wait deadline has passed or cannot be read; stuck detection and Stop checks still apply",
            "recovery": "inspect the original deadline with issue.monitor.status; when verification admission is available, retry verify.run with the identical full matrix",
        })
        .to_string(),
    );
    out.push('\n');
    1
}

/// Issue #4286: whether `number` currently carries a wait declaration in the
/// Issues that owns `project_root` — the daemon snapshot when one is
/// running, the persisted prefs otherwise.
fn monitor_wait_is_declared(
    project_root: &std::path::Path,
    number: u64,
) -> Result<bool, SpecOpsError> {
    if let Some(status) = crate::daemon_publisher::read_issue_monitor_status(project_root)
        .map_err(|error| io_as_api_error(io::Error::other(error.to_string())))?
    {
        let status = serde_json::from_value::<crate::IssueMonitorAgentStatus>(status)
            .map_err(|error| io_as_api_error(io::Error::other(error)))?;
        return Ok(status
            .inbox
            .iter()
            .any(|row| row.issue_number == number && row.waiting.is_some()));
    }
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project_root);
    let prefs = crate::load_issue_monitor_prefs(&prefs_path).map_err(io_as_api_error)?;
    Ok(prefs
        .autonomous_records
        .iter()
        .any(|record| record.issue_number == number && record.wait.is_some()))
}

/// Issue #4286 AC-2: who is invalidating — an explicit `by`, else the calling
/// gwt session, else the process.
fn monitor_wait_invalidator(explicit: Option<&str>) -> String {
    if let Some(by) = explicit.map(str::trim).filter(|by| !by.is_empty()) {
        return by.to_string();
    }
    match gwt_core::env::var("GWT_SESSION_ID") {
        Ok(session) if !session.trim().is_empty() => format!("session:{}", session.trim()),
        _ => format!("pid:{}", std::process::id()),
    }
}

/// Issue #4286 AC-2: commit the invalidation straight to the durable prefs
/// when no daemon is reachable (same fallback shape as the declaration).
fn record_monitor_wait_invalidation_in_prefs(
    project_root: &std::path::Path,
    number: u64,
    by: &str,
    reason: &str,
    now: &str,
) -> Result<(), String> {
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project_root);
    mutate_monitor_wait_with_subject(
        project_root,
        &prefs_path,
        number,
        false,
        |prefs, _subject| {
            if let Some(record) = prefs
                .autonomous_records
                .iter_mut()
                .find(|record| record.issue_number == number)
            {
                crate::invalidate_wait_on_record(record, by, reason, now);
            }
            Ok(())
        },
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// Issue #4286 AC-1/AC-2: the PM invalidates the wait declaration of
/// `number` because its condition no longer holds. The daemon records who /
/// when / why on the declaration, stuck detection applies to the row again
/// from the next scan, and the PM reads the record back from
/// `issue.monitor.status` (`waiting.invalidated`, `waiting.in_force:false`).
fn run_monitor_wait_invalidate<E: CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    number: u64,
    reason: &str,
    by: Option<&str>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = issue_monitor_project_root(env, project_root)?;
    if !monitor_wait_is_declared(&project_root, number)? {
        // Fail closed: reporting an invalidation for a row that declared
        // nothing would tell the PM a record exists when none does.
        out.push_str(
            &serde_json::json!({
                "number": number,
                "status": "refused",
                "refusal": "not_waiting",
                "detail": "this issue carries no wait declaration in Issues; nothing to invalidate",
            })
            .to_string(),
        );
        out.push('\n');
        return Ok(1);
    }
    let by = monitor_wait_invalidator(by);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let wait = serde_json::json!({
        "issue_number": number,
        "invalidate": true,
        "by": by,
        "reason": reason,
        "at": now,
    });
    let transport = match publish_monitor_wait_control(&project_root, wait) {
        Ok(()) => "daemon",
        Err(error) if error.allows_local_fallback() => {
            if let Err(commit_error) =
                record_monitor_wait_invalidation_in_prefs(&project_root, number, &by, reason, &now)
            {
                out.push_str(
                    &serde_json::json!({
                        "number": number,
                        "status": "failed",
                        "detail": format!(
                            "wait invalidation could not be published ({error}) or recorded locally: {commit_error}"
                        ),
                    })
                    .to_string(),
                );
                out.push('\n');
                return Ok(1);
            }
            "local"
        }
        Err(error) => {
            out.push_str(
                &serde_json::json!({
                    "number": number,
                    "status": "failed",
                    "detail": format!("wait invalidation publish failed: {error}"),
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
    };
    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": "invalidated",
            "by": by,
            "reason": reason,
            "at": now,
            "transport": transport,
            "detail": "the declaration no longer suspends stuck detection; the ordinary stuck_timeout_secs rule applies from the agent's last activity on the next scan, and the record is readable as waiting.invalidated in issue.monitor.status",
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

fn verify_merged_review_target<E: CliEnv>(
    env: &mut E,
    pr_number: u64,
    reviewed_sha: &str,
) -> Result<(), SpecOpsError> {
    let (owner, repo) = env.github_repository().map_err(io_as_api_error)?;
    let state = gwt_git::pr_status::fetch_pr_auto_merge_remote_state_in_repository(
        env.repo_path(),
        &format!("github.com/{owner}/{repo}"),
        pr_number,
    );
    if !matches!(state, Some(gwt_git::pr_status::PrAutoMergeRemoteState::Merged { head_sha }) if head_sha == reviewed_sha)
    {
        return Err(SpecOpsError::Operation(
            "PR is not merged at the requested HEAD".into(),
        ));
    }
    Ok(())
}

fn read_merged_review_issue<E: CliEnv>(
    env: &mut E,
    issue_number: u64,
) -> Result<IssueSnapshot, SpecOpsError> {
    match env.client().fetch(IssueNumber(issue_number), None)? {
        gwt_github::client::FetchResult::Updated(issue) if issue.state == IssueState::Open => {
            Ok(issue)
        }
        _ => Err(SpecOpsError::Operation(
            "fresh open Issue readback unavailable".into(),
        )),
    }
}

fn merged_review_acceptance_matches(
    record: &crate::AutonomousIssueRecord,
    issue: &IssueSnapshot,
) -> bool {
    let comments = issue
        .comments
        .iter()
        .map(|comment| Comment {
            id: comment.id.0,
            body: comment.body.clone(),
        })
        .collect::<Vec<_>>();
    let body = SpecBody::parse(&issue.body, &comments)
        .map(|spec| crate::issue_monitor_worker::acceptance_source_text(&issue.body, &spec))
        .unwrap_or_else(|_| issue.body.clone());
    let criteria = crate::issue_monitor_gate::classify_acceptance_criteria(&body);
    criteria.machine_checkable
        && record
            .acceptance_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.matches(&criteria))
}

fn run_monitor_review_merged_evidence<E: CliEnv>(
    env: &mut E,
    issue_number: u64,
    pr_number: u64,
    reviewed_sha: &str,
    evidence_revision: &str,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let resident_pm = super::pm::ambient_session_id()
        .filter(|_| super::pm::caller_is_registered_pm(env.repo_path()))
        .ok_or_else(|| {
            SpecOpsError::Validation("merged evidence review requires the registered PM".into())
        })?;
    let writer = env
        .github_writer()
        .filter(|writer| {
            writer.role == crate::session_launch::GithubWriterRole::Pm
                && writer.session_id == resident_pm
        })
        .ok_or_else(|| {
            SpecOpsError::Validation("registered PM comment identity is unavailable".into())
        })?;
    if issue_number == 0
        || pr_number == 0
        || reviewed_sha.len() != 40
        || !reviewed_sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !crate::issue_monitor::valid_merged_evidence_revision(evidence_revision)
    {
        return Err(SpecOpsError::Validation(
            "expected an Issue, PR, full HEAD SHA and comment:<id>, board:<id> or verify:<attempt-id> evidence revision".into(),
        ));
    }
    let root = issue_monitor_project_root(env, None)?;
    let issue = read_merged_review_issue(env, issue_number)?;
    let prefs =
        crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
            .map_err(io_as_api_error)?;
    let record = prefs
        .autonomous_records
        .iter()
        .find(|record| record.issue_number == issue_number)
        .filter(|record| {
            record.pr_number == Some(pr_number)
                && record.review_passed == Some(false)
                && record.review_attempts.as_ref().is_some_and(|attempts| {
                    attempts.verdict_failed && attempts.reviewed_sha == reviewed_sha
                })
                && !record.merged_evidence_reviews.iter().any(|review| {
                    review.reviewed_sha == reviewed_sha
                        && review.evidence_revision == evidence_revision
                })
        })
        .ok_or_else(|| {
            SpecOpsError::Validation(
                "no matching failed review or this evidence revision was already used".into(),
            )
        })?;
    if !merged_review_acceptance_matches(record, &issue) {
        return Err(SpecOpsError::Validation(
            "Issue acceptance criteria differ from the failed review".into(),
        ));
    }
    verify_merged_review_target(env, pr_number, reviewed_sha)?;
    let commit = format!("{reviewed_sha}^{{commit}}");
    let has_head = || {
        gwt_core::process::run_git_logged_scrubbed(
            &["cat-file", "-e", &commit],
            Some(env.repo_path()),
        )
        .is_ok_and(|output| output.status.success())
    };
    if !has_head() {
        let reference = format!("refs/pull/{pr_number}/head");
        let output = gwt_core::process::run_git_logged_scrubbed(
            &[
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "origin",
                &reference,
            ],
            Some(env.repo_path()),
        )
        .map_err(io_as_api_error)?;
        if !output.status.success() || !has_head() {
            return Err(SpecOpsError::Operation(
                "the merged PR HEAD could not be materialized for independent review".into(),
            ));
        }
    }
    let (owner, repo) = env.github_repository().map_err(io_as_api_error)?;
    let diff = gwt_git::pr_status::try_fetch_pr_diff_in_repository(
        env.repo_path(),
        &format!("github.com/{owner}/{repo}"),
        pr_number,
        200_000,
    )
    .map_err(|error| SpecOpsError::Operation(error.to_string()))?
    .ok_or_else(|| SpecOpsError::Operation("merged PR diff is unavailable".into()))?;
    let dispatch = crate::AutonomousReviewDispatch {
        issue_number,
        pr_number,
        reviewed_sha: reviewed_sha.to_string(),
        required_criteria: record
            .acceptance_snapshot
            .as_ref()
            .map(|snapshot| snapshot.ids.clone())
            .unwrap_or_default(),
        criterion_texts: Vec::new(),
        diff,
        merged_evidence: None,
        linked_issue_kind: if gwt_github::body::is_spec_body(&issue.body) {
            crate::LinkedIssueKind::Spec
        } else {
            crate::LinkedIssueKind::Issue
        },
        slice: None,
    };
    let body = crate::session_launch::stamp_github_body(
        &crate::issue_monitor::merged_evidence_authorization_text(
            pr_number,
            reviewed_sha,
            evidence_revision,
        ),
        Some(&writer),
    );
    let comment = env
        .client()
        .create_comment(IssueNumber(issue_number), &body)?;
    let payload = serde_json::json!({"merged_evidence_review": {
        "resident_pm_session": resident_pm,
        "dispatch": dispatch,
        "authorization_comment_id": comment.id.0,
        "evidence_revision": evidence_revision,
    }});
    let payload =
        crate::runtime_daemon_events::issue_monitor_payload("control", payload, std::process::id());
    crate::daemon_publisher::publish_issue_monitor_control_with_timeout(
        &root,
        payload,
        std::time::Duration::from_secs(20),
    )
    .map_err(|error| {
        SpecOpsError::Operation(format!(
            "PM comment {} was published; review admission failed: {error}",
            comment.id.0
        ))
    })?;
    out.push_str(&format!(
        "authorized merged evidence review in comment {}\n",
        comment.id.0
    ));
    Ok(0)
}

/// SPEC #3200 Option A: publish an independent-review verdict to the Issue
/// Monitor daemon's control channel. The daemon re-judges the raw verdict
/// (SHA-bound) — this only transports it.
fn run_monitor_review_verdict<E: CliEnv>(
    env: &mut E,
    issue_number: u64,
    reviewed_sha: &str,
    verdict_raw: &str,
    evidence_review_token: Option<&str>,
    out: &mut String,
) -> i32 {
    let readiness = (|| -> Result<bool, String> {
        let root = issue_monitor_project_root(env, None).map_err(|error| error.to_string())?;
        let prefs =
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
                .map_err(|error| error.to_string())?;
        let Some(record) = prefs
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == issue_number)
        else {
            return Ok(false);
        };
        if record.phase != crate::AutonomousPhase::Reviewing
            || record.reviewed_sha.as_deref() != Some(reviewed_sha)
        {
            return Ok(false);
        }
        let pr_number = record
            .pr_number
            .ok_or("reviewed PR number is unavailable")?;
        if evidence_review_token.is_some() {
            let issue =
                read_merged_review_issue(env, issue_number).map_err(|error| error.to_string())?;
            if !merged_review_acceptance_matches(record, &issue) {
                return Err("Issue acceptance criteria differ from the evidence review".into());
            }
            verify_merged_review_target(env, pr_number, reviewed_sha)
                .map_err(|error| error.to_string())?;
        }
        let (owner, repo) = env.github_repository().map_err(|error| error.to_string())?;
        crate::issue_monitor_review::review_submission_ci_ready(
            env.repo_path(),
            &format!("{owner}/{repo}"),
            pr_number,
            reviewed_sha,
        )?;
        Ok(true)
    })();
    if matches!(readiness, Ok(false)) {
        out.push_str("{\"status\":\"obsolete\",\"reason\":\"Review binding was superseded; no verdict was published. Do not retry this old review.\"}\n");
        return 0;
    }
    if let Err(reason) = readiness {
        out.push_str(&serde_json::json!({
            "status": "deferred", "issue_number": issue_number,
            "reviewed_sha": reviewed_sha, "reason": reason,
            "recovery": "Keep this review pane active. Wait for required CI, re-read the PR/head and CI evidence, re-evaluate every acceptance criterion, then retry issue.monitor.review_verdict with the refreshed verdict. No verdict was published."
        }).to_string());
        out.push('\n');
        return 0;
    }
    let payload = serde_json::json!({
        "review_verdict": {
            "issue_number": issue_number,
            "reviewed_sha": reviewed_sha,
            "verdict_raw": verdict_raw,
            "evidence_review_token": evidence_review_token,
        }
    });
    let payload =
        crate::runtime_daemon_events::issue_monitor_payload("control", payload, std::process::id());
    let result =
        crate::daemon_publisher::publish_durable_issue_monitor_control(env.repo_path(), payload);
    match result {
        Ok(()) => {
            out.push_str(&format!(
                "review verdict published for Issue #{issue_number} at {reviewed_sha}\n"
            ));
            0
        }
        Err(error) => {
            out.push_str(&format!(
                "review verdict publish failed for Issue #{issue_number}: {error}\n"
            ));
            1
        }
    }
}

fn parse_issue_read_args(args: &[&String], mode: &str) -> Result<IssueCommand, CliParseError> {
    let Some(number_arg) = args.first() else {
        return Err(CliParseError::Usage);
    };
    let number = number_arg
        .parse()
        .map_err(|_| CliParseError::InvalidNumber((*number_arg).clone()))?;
    let mut refresh = false;
    for arg in args.iter().skip(1) {
        match arg.as_str() {
            "--refresh" => refresh = true,
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
    }
    Ok(match mode {
        "view" => IssueCommand::View { number, refresh },
        "comments" => IssueCommand::Comments { number, refresh },
        "linked-prs" => IssueCommand::LinkedPrs { number, refresh },
        _ => return Err(CliParseError::Usage),
    })
}

fn parse_issue_create_args(args: &[&String]) -> Result<IssueCommand, CliParseError> {
    let mut title: Option<String> = None;
    let mut file: Option<String> = None;
    let mut labels: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--title"));
                }
                title = Some(args[i].clone());
            }
            "-f" | "--file" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("-f"));
                }
                file = Some(args[i].clone());
            }
            "--label" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--label"));
                }
                labels.push(args[i].clone());
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 1;
    }
    Ok(IssueCommand::Create {
        title: title.ok_or(CliParseError::MissingFlag("--title"))?,
        file: file.ok_or(CliParseError::MissingFlag("-f"))?,
        labels,
    })
}

fn parse_issue_comment_args(args: &[&String]) -> Result<IssueCommand, CliParseError> {
    if args.len() != 3 {
        return Err(CliParseError::Usage);
    }
    let number = args[0]
        .parse()
        .map_err(|_| CliParseError::InvalidNumber(args[0].clone()))?;
    match args[1].as_str() {
        "-f" | "--file" => Ok(IssueCommand::Comment {
            number,
            file: args[2].clone(),
        }),
        other => Err(CliParseError::UnknownSubcommand(other.to_string())),
    }
}

pub(super) fn issue_state_label(state: IssueState) -> &'static str {
    match state {
        IssueState::Open => "OPEN",
        IssueState::Closed => "CLOSED",
    }
}

fn lifecycle_state_label(state: IssueState) -> &'static str {
    match state {
        IssueState::Open => "open",
        IssueState::Closed => "closed",
    }
}

fn lifecycle_current(snapshot: &IssueSnapshot) -> serde_json::Value {
    serde_json::json!({
        "state": lifecycle_state_label(snapshot.state),
        "labels": snapshot.labels,
        "updated_at": snapshot.updated_at.0,
    })
}

fn write_lifecycle_noop(out: &mut String, operation: &str, snapshot: &IssueSnapshot) -> i32 {
    out.push_str(
        &serde_json::json!({
            "operation": operation,
            "number": snapshot.number.0,
            "status": "ok",
            "changed": false,
            "mutation_submitted": false,
            "retry_performed": false,
            "current": lifecycle_current(snapshot),
        })
        .to_string(),
    );
    out.push('\n');
    0
}

fn write_lifecycle_refusal(
    out: &mut String,
    operation: &str,
    number: u64,
    reason: &str,
    required_operation: Option<&str>,
    details: serde_json::Value,
) -> i32 {
    out.push_str(
        &serde_json::json!({
            "operation": operation,
            "number": number,
            "status": "refused",
            "changed": false,
            "mutation_submitted": false,
            "reason": reason,
            "required_operation": required_operation,
            "details": details,
        })
        .to_string(),
    );
    out.push('\n');
    1
}

fn submit_and_verify_issue_lifecycle<E, M, P>(
    env: &mut E,
    operation: &str,
    number: u64,
    expected: serde_json::Value,
    mutation: M,
    target_matches: P,
    out: &mut String,
) -> Result<i32, SpecOpsError>
where
    E: CliEnv,
    M: FnOnce(&E::Client) -> OwnerMutationResult<()>,
    P: FnOnce(&IssueSnapshot) -> bool,
{
    let submission_error = match mutation(env.client()) {
        Ok(()) => None,
        Err(OwnerMutationError::PreSubmit(error)) => return Err(error.into()),
        Err(OwnerMutationError::RemoteOutcomeUnknown(error)) => Some(error.to_string()),
    };

    let current = match refresh_issue_cache(env, IssueNumber(number)) {
        Ok(entry) => entry.snapshot,
        Err(error) => {
            out.push_str(
                &serde_json::json!({
                    "operation": operation,
                    "number": number,
                    "status": "remote_outcome_unknown",
                    "changed": serde_json::Value::Null,
                    "mutation_submitted": true,
                    "retry_performed": false,
                    "expected": expected,
                    "current": serde_json::Value::Null,
                    "readback_error": error.to_string(),
                    "submission_error": submission_error,
                })
                .to_string(),
            );
            out.push('\n');
            return Ok(1);
        }
    };

    if target_matches(&current) {
        super::intake_outcome::auto_record_issue_operation(
            env.repo_path(),
            operation,
            super::intake_outcome::IntakeOutcomeKind::IssueUpdated,
            number,
        );
        out.push_str(
            &serde_json::json!({
                "operation": operation,
                "number": number,
                "status": "ok",
                "changed": true,
                "mutation_submitted": true,
                "retry_performed": false,
                "reconciled_after_transport_error": submission_error.is_some(),
                "current": lifecycle_current(&current),
            })
            .to_string(),
        );
        out.push('\n');
        return Ok(0);
    }

    out.push_str(
        &serde_json::json!({
            "operation": operation,
            "number": number,
            "status": "remote_outcome_unknown",
            "changed": serde_json::Value::Null,
            "mutation_submitted": true,
            "retry_performed": false,
            "expected": expected,
            "current": lifecycle_current(&current),
            "submission_error": submission_error,
        })
        .to_string(),
    );
    out.push('\n');
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
fn run_issue_label<E: CliEnv>(
    env: &mut E,
    number: u64,
    action: IssueLabelAction,
    labels: Vec<String>,
    confirm_queue: bool,
    _confirm_auto_merge: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let issue = IssueNumber(number);
    let entry = refresh_issue_cache(env, issue)?;
    let current = &entry.snapshot;
    let effective = match action {
        IssueLabelAction::Add => {
            let mut effective = Vec::<String>::new();
            for label in labels {
                if !current
                    .labels
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&label))
                    && !effective
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(&label))
                {
                    effective.push(label);
                }
            }
            effective
        }
        IssueLabelAction::Remove => current
            .labels
            .iter()
            .find(|existing| existing.eq_ignore_ascii_case(&labels[0]))
            .cloned()
            .into_iter()
            .collect(),
    };
    if effective.is_empty() {
        return Ok(write_lifecycle_noop(out, "issue.label", current));
    }

    let dangerous_confirmation = match action {
        IssueLabelAction::Remove if effective[0].eq_ignore_ascii_case("hold") && !confirm_queue => {
            Some("confirm_queue")
        }
        _ => None,
    };
    if let Some(required_confirmation) = dangerous_confirmation {
        return Ok(write_lifecycle_refusal(
            out,
            "issue.label",
            number,
            "the requested label direction changes an execution safety boundary",
            None,
            serde_json::json!({ "required_confirmation": required_confirmation }),
        ));
    }
    let grants_urgent = matches!(action, IssueLabelAction::Add)
        && effective
            .iter()
            .any(|label| label.eq_ignore_ascii_case("urgent"));
    let expected_labels = effective.clone();
    let code = match action {
        IssueLabelAction::Add => submit_and_verify_issue_lifecycle(
            env,
            "issue.label",
            number,
            serde_json::json!({ "action": "add", "labels": expected_labels }),
            |client| client.add_labels_mutation(issue, &effective),
            move |snapshot| {
                expected_labels.iter().all(|expected| {
                    snapshot
                        .labels
                        .iter()
                        .any(|actual| actual.eq_ignore_ascii_case(expected))
                })
            },
            out,
        ),
        IssueLabelAction::Remove => {
            let server_spelling = effective[0].clone();
            let expected_absent = server_spelling.clone();
            submit_and_verify_issue_lifecycle(
                env,
                "issue.label",
                number,
                serde_json::json!({ "action": "remove", "labels": expected_labels }),
                |client| client.remove_label_mutation(issue, &server_spelling),
                move |snapshot| {
                    !snapshot
                        .labels
                        .iter()
                        .any(|actual| actual.eq_ignore_ascii_case(&expected_absent))
                },
                out,
            )
        }
    }?;
    if code == 0 && grants_urgent {
        let (queue_code, queue_result) = enqueue_urgent_after_mutation(env, number);
        let mut result: serde_json::Value =
            serde_json::from_str(out.trim()).expect("label lifecycle emits JSON");
        result["urgent_queue"] = queue_result;
        if queue_code != 0 {
            result["status"] = serde_json::json!("queue_refused");
            result["retry_operation"] = serde_json::json!("issue.monitor.queue.push");
        }
        *out = format!("{result}\n");
        return Ok(queue_code);
    }
    Ok(code)
}

/// Issue #3865: update a plain Issue's title / body / labels in place.
///
/// Only the supplied fields are sent. A body update on a SPEC Issue is
/// refused before any write because that body is section-managed by
/// `issue.spec.edit`; title and labels are not section-managed and stay
/// editable. API failures pass through untouched so the caller can tell a
/// missing Issue, a permission failure, and a network failure apart.
fn run_issue_edit<E: CliEnv>(
    env: &mut E,
    number: u64,
    title: Option<String>,
    body: Option<String>,
    labels: Option<Vec<String>>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    if title.is_none() && body.is_none() && labels.is_none() {
        return Ok(write_issue_edit_refusal(
            out,
            number,
            "nothing to update: pass at least one of params.title, params.body, params.labels",
        ));
    }
    let issue = IssueNumber(number);
    let entry = refresh_issue_cache(env, issue)?;
    // Issue #4392: a body whose SPEC structure cannot be parsed is not
    // section-managed, and issue.spec.edit refuses it; replacing the body
    // here is its repair path.
    let section_managed = entry.spec_parse_error.is_none();
    let current = &entry.snapshot;
    if let Some(requested) = labels.as_ref() {
        let contains =
            |set: &[String], name: &str| set.iter().any(|label| label.eq_ignore_ascii_case(name));
        let removed_hold = contains(&current.labels, "hold") && !contains(requested, "hold");
        if removed_hold {
            return Ok(write_issue_edit_refusal(out,number,
                "protected lifecycle labels must be changed with issue.label and explicit confirm_queue"));
        }
    }

    if body.is_some() && section_managed && gwt_github::body::is_spec_body(&current.body) {
        return Ok(write_issue_edit_refusal(
            out,
            number,
            &format!(
                "issue #{number} has a section-managed body; use issue.spec.edit per section instead of issue.edit"
            ),
        ));
    }

    let body = body
        .map(|body| crate::session_launch::stamp_github_body(&body, env.github_writer().as_ref()));
    let fields = gwt_github::client::IssueFieldsPatch {
        title,
        body,
        labels,
    };
    let updated: Vec<&str> = [
        fields.title.as_ref().map(|_| "title"),
        fields.body.as_ref().map(|_| "body"),
        fields.labels.as_ref().map(|_| "labels"),
    ]
    .into_iter()
    .flatten()
    .collect();
    // One remote request: a failure leaves the Issue exactly as it was, so
    // the guard above cannot be defeated by a half-applied edit.
    env.client().patch_issue_fields(issue, &fields)?;
    super::intake_outcome::auto_record_issue_operation(
        env.repo_path(),
        "issue.edit",
        super::intake_outcome::IntakeOutcomeKind::IssueUpdated,
        number,
    );
    let _ = refresh_issue_cache(env, issue)?;
    out.push_str(&format!(
        "updated issue #{number} ({})\n",
        updated.join(", ")
    ));
    Ok(0)
}

/// SPEC #4249 FR-001: the shared body of `issue.close` and `issue.reopen`.
///
/// State changes leave the managed sections intact.
///
/// An Issue already in the target state is reported with `changed: false`.
/// Replays reconcile Monitor/queue-label cleanup without resubmitting the
/// state change or duplicating the rationale after a lost response.
fn run_issue_set_state<E: CliEnv>(
    env: &mut E,
    number: u64,
    target: IssueState,
    reason: Option<gwt_github::client::IssueCloseReason>,
    comment: Option<String>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let issue = IssueNumber(number);
    // Authoritative, not cached: the idempotence answer below is only as good
    // as the state it is compared against.
    let current = refresh_issue_cache(env, issue)?.snapshot;
    if current.state == target {
        // A replay after a lost response still reaches the Monitor, so a
        // notification that failed the first time is repaired here.
        reconcile_issue_state(env, &current)?;
        // `reason` describes what was written, and nothing was: echoing the
        // requested one here would claim a rationale GitHub never recorded.
        write_issue_state_result(out, number, target, false, None, None, None);
        return Ok(0);
    }

    // Issue #8528: the settlement decides before anything is written.
    let project_root = settlement_project_root(env);
    let settlement = match (target, reason) {
        (IssueState::Open, _) => IssueSettlement::Reopened,
        (IssueState::Closed, Some(gwt_github::client::IssueCloseReason::NotPlanned)) => {
            IssueSettlement::NotPlanned
        }
        (IssueState::Closed, Some(gwt_github::client::IssueCloseReason::Duplicate(target))) => {
            IssueSettlement::Duplicate(target)
        }
        (IssueState::Closed, _) => {
            match crate::issue_monitor_settlement::certify_completion(&project_root, &current) {
                Ok(completion) => IssueSettlement::Completed(completion),
                Err(refusal) => return Ok(write_issue_edit_refusal(out, number, &refusal)),
            }
        }
    };

    // Issue #5043: a completed close while `work/issue-<N>` still holds source
    // that origin/develop lacks would strand that source. The check is the
    // merge settlement's, and so is its advisory stance: an equivalent change
    // may have landed through another PR, so a confirmed difference is posted
    // on the Issue before the close and an unknown one is reported to the
    // caller. A `not_planned` close abandons the work and is not checked.
    let delivery_warning = if target == IssueState::Closed
        && reason != Some(gwt_github::client::IssueCloseReason::NotPlanned)
    {
        let delivery =
            crate::issue_monitor_settlement::fetched_issue_owner_delivery(env.repo_path(), number);
        let confirmed = delivery.as_ref().is_ok_and(|changes| !changes.is_empty());
        let warning = crate::issue_monitor_settlement::render_issue_delivery_warning(
            number,
            "直接 close 前検査",
            delivery,
        );
        if let Some(warning) = warning.as_deref().filter(|_| confirmed) {
            if !current
                .comments
                .iter()
                .any(|comment| comment.body == warning)
            {
                env.client().create_comment(issue, warning)?;
            }
        }
        warning
    } else {
        None
    };

    // The rationale lands before the state change, so a reader who finds the
    // Issue closed already sees why it was closed.
    let comment_id = match comment
        .as_deref()
        .map(str::trim)
        .filter(|body| !body.is_empty())
    {
        Some(body) => Some(env.client().create_comment(issue, body)?.id.0),
        None => None,
    };
    crate::issue_monitor_settlement::settle_issue(env.client(), issue, settlement)?;
    crate::issue_monitor_settlement::retire_certification(&project_root, number);
    super::intake_outcome::auto_record_issue_operation(
        env.repo_path(),
        match target {
            IssueState::Closed => "issue.close",
            IssueState::Open => "issue.reopen",
        },
        super::intake_outcome::IntakeOutcomeKind::IssueUpdated,
        number,
    );
    // One-way flow: the cache is refreshed from the post-write server state so
    // the UI and the Monitor never read a state this operation already changed.
    let written = refresh_issue_cache(env, issue)?.snapshot;
    reconcile_issue_state(env, &written)?;
    write_issue_state_result(
        out,
        number,
        target,
        true,
        reason,
        comment_id,
        delivery_warning.as_deref(),
    );
    Ok(0)
}

/// The project whose certifications this caller reads and writes: the one the
/// Monitor settles for.
fn settlement_project_root<E: CliEnv>(env: &E) -> PathBuf {
    issue_monitor_project_root(env, None).unwrap_or_else(|_| env.repo_path().to_path_buf())
}

/// Issue #8528: save the PM's certification and settle the Issue by it.
///
/// Every criterion checked and certified completes the Issue; an explicit
/// `met: false` on a closed Issue reopens it; anything else leaves the state
/// alone. Source the owner branch has not delivered postpones the close to the
/// Monitor's merge settlement, unless the caller confirms the delivery.
/// Nothing here reads or waits for the Session that did the work.
fn run_issue_settle<E: CliEnv>(
    env: &mut E,
    number: u64,
    judgments: Vec<CriterionJudgment>,
    confirm_delivered: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    use crate::issue_monitor_settlement as settlement;

    let project_root = settlement_project_root(env);
    let certified_by = super::pm::ambient_session_id()
        .filter(|_| super::pm::caller_is_registered_pm(&project_root));
    let Some(certified_by) = certified_by else {
        return Ok(write_issue_edit_refusal(
            out,
            number,
            "issue.settle records the Project Manager's certification, so only the registered Project Manager can run it. Post the evidence to the Issue and ask the Project Manager on the Board.",
        ));
    };
    let current = refresh_issue_cache(env, IssueNumber(number))?.snapshot;
    let source = settlement::acceptance_source(&current)?;
    let acceptance = crate::issue_monitor_gate::classify_acceptance_criteria(&source);
    let mut criteria = Vec::new();
    for judgment in judgments {
        let mut matching = acceptance
            .criterion_texts
            .iter()
            .filter(|(id, _)| *id == judgment.id);
        let text = matching.next().filter(|_| matching.next().is_none());
        let refusal = match text {
            None => Some("is not exactly one acceptance criterion of the Issue"),
            Some(_) if judgment.evidence.trim().is_empty() => Some("needs evidence"),
            Some(_)
                if criteria
                    .iter()
                    .any(|judged: &settlement::CertifiedCriterion| judged.id == judgment.id) =>
            {
                Some("is judged more than once")
            }
            Some(_) => None,
        };
        if let Some(refusal) = refusal {
            return Ok(write_issue_edit_refusal(
                out,
                number,
                &format!("criterion {} {refusal}", judgment.id),
            ));
        }
        let text = text.map(|(_, text)| text.clone()).unwrap_or_default();
        let owner_approval = match judgment.owner_approval.as_deref() {
            Some(words) => match owner_approval(&project_root, words) {
                Ok(approval) => Some(approval),
                Err(refusal) => {
                    return Ok(write_issue_edit_refusal(
                        out,
                        number,
                        &format!("criterion {}: {refusal}", judgment.id),
                    ))
                }
            },
            None if judgment.met && crate::issue_monitor_gate::owner_judges(&text) => {
                return Ok(write_issue_edit_refusal(
                    out,
                    number,
                    &format!(
                        "criterion {} is about how the product looks or what it is meant to be, so only the project's owner judges it. Show the owner the result and ask; when they approve, repeat with owner_approval set to their message, word for word, in the same turn.",
                        judgment.id
                    ),
                ))
            }
            None => None,
        };
        criteria.push(settlement::CertifiedCriterion {
            id: judgment.id,
            text,
            met: judgment.met,
            evidence: judgment.evidence.trim().to_string(),
            owner_approval,
        });
    }
    if criteria.is_empty() {
        return Ok(write_issue_edit_refusal(
            out,
            number,
            "criteria must judge at least one acceptance criterion",
        ));
    }

    let withdrawn = criteria.iter().any(|criterion| !criterion.met);
    if current.state == IssueState::Closed && !withdrawn {
        return run_issue_set_state(
            env,
            number,
            IssueState::Closed,
            Some(gwt_github::client::IssueCloseReason::Completed),
            None,
            out,
        );
    }
    let comment = render_certification_comment(&criteria);
    settlement::keep_earlier_judgments(&project_root, number, &acceptance, &mut criteria);
    settlement::save_certification(
        &project_root,
        &settlement::IssueCertification {
            issue_number: number,
            certified_by,
            certified_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            criteria,
            settled: false,
        },
    )
    .map_err(io_as_api_error)?;
    if !current
        .comments
        .iter()
        .any(|existing| existing.body.contains(&comment))
    {
        run_issue_comment(env, number, &comment, &mut String::new())?;
    }
    if current.state == IssueState::Closed {
        return run_issue_set_state(env, number, IssueState::Open, None, None, out);
    }

    let outstanding = settlement::outstanding_criteria(&project_root, number, &acceptance);
    let undelivered = if outstanding.is_empty() && !confirm_delivered {
        settlement::render_issue_delivery_warning(
            number,
            "精算前検査",
            settlement::fetched_issue_owner_delivery(env.repo_path(), number),
        )
    } else {
        None
    };
    if outstanding.is_empty() && undelivered.is_none() {
        return run_issue_set_state(
            env,
            number,
            IssueState::Closed,
            Some(gwt_github::client::IssueCloseReason::Completed),
            None,
            out,
        );
    }
    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": "open",
            "changed": false,
            "outstanding": outstanding,
            "undelivered": undelivered,
            "next_action": if undelivered.is_some() {
                "The certification is saved. Issues closes the Issue at its next scan if the work already merged, or once it merges. If the work landed another way, or the Issue was closed and reopened before, repeat with confirm_delivered: true."
            } else {
                "The certification is saved. Check and certify the outstanding criteria to complete the Issue."
            },
        })
        .to_string(),
    );
    out.push('\n');
    Ok(0)
}

/// The public record of a certification: which criteria, judged how, by what
/// evidence. The saved file, not this comment, is what a settlement trusts.
/// The owner's approval as the PM's own Session recorded it: the latest human
/// message of the turn that certifies. Words the PM reports are not enough.
fn owner_approval(
    project_root: &Path,
    words: &str,
) -> Result<crate::issue_monitor_settlement::OwnerApproval, String> {
    use super::hook::pm_reporting;
    const REFUSAL: &str =
        "owner_approval must exactly match the owner's latest message in this conversation";
    let turn = pm_reporting::capture_qa_turn(project_root)
        .map_err(|error| format!("{REFUSAL}: {error}"))?
        .ok_or(REFUSAL)?;
    let (session_id, message_id) =
        pm_reporting::instruction_prompt_identity(project_root, &turn, words)
            .map_err(|_| REFUSAL.to_string())?;
    Ok(crate::issue_monitor_settlement::OwnerApproval {
        session_id,
        message_id,
        words: words.to_string(),
    })
}

fn render_certification_comment(
    criteria: &[crate::issue_monitor_settlement::CertifiedCriterion],
) -> String {
    let mut body = "<!-- gwt-issue-certification v1 -->\n\n## PM の認定\n".to_string();
    for criterion in criteria {
        body.push_str(&format!(
            "\n- {}（{}）: {}\n  - 証拠: {}",
            criterion.id,
            if criterion.met { "達成" } else { "未達" },
            criterion.text,
            criterion.evidence.replace('\n', "\n    "),
        ));
        // The Issue can be public, so the owner's words are not copied there.
        if criterion.owner_approval.is_some() {
            body.push_str("\n  - 認定者: オーナー");
        }
    }
    body
}

/// Retire admission before label cleanup so a failed GitHub DELETE cannot
/// leave a confirmed Closed Issue launchable. Replays repair either step.
fn reconcile_issue_state<E: CliEnv>(
    env: &mut E,
    snapshot: &IssueSnapshot,
) -> Result<(), SpecOpsError> {
    notify_monitor_of_issue_state(env, snapshot)?;
    let cleanup =
        crate::issue_monitor_settlement::remove_closed_queue_label(env.client(), snapshot);
    match cleanup {
        Ok(false) => Ok(()),
        outcome => {
            // Also resolve a lost DELETE response from authoritative readback;
            // never submit the mutation twice in the same operation.
            let written = refresh_issue_cache(env, snapshot.number)?.snapshot;
            notify_monitor_of_issue_state(env, &written)?;
            if written.state == IssueState::Closed
                && !written
                    .labels
                    .iter()
                    .any(|label| label.eq_ignore_ascii_case("gwt-queued"))
            {
                Ok(())
            } else {
                let message = match outcome {
                    Err(
                        OwnerMutationError::PreSubmit(error)
                        | OwnerMutationError::RemoteOutcomeUnknown(error),
                    ) => error.to_string(),
                    _ => "closed queue-label cleanup was not confirmed".to_string(),
                };
                Err(ApiError::Network(message).into())
            }
        }
    }
}

/// Deliver the revision to the live daemon before its ACK. Only a definitely
/// unsent control may fall back to the fenced, locked prefs writer.
fn notify_monitor_of_issue_state<E: CliEnv>(
    env: &E,
    snapshot: &IssueSnapshot,
) -> Result<(), SpecOpsError> {
    // No resolvable project root means no Monitor store to hold the Issue.
    let Ok(project_root) = issue_monitor_project_root(env, None) else {
        return Ok(());
    };
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
    if !prefs_path.exists() {
        return Ok(());
    }
    let payload = crate::runtime_daemon_events::issue_monitor_payload(
        "control",
        serde_json::json!({ "issue_state": {
            "number": snapshot.number.0,
            "state": match snapshot.state {
                IssueState::Closed => "closed",
                IssueState::Open => "open",
            },
            "updated_at": snapshot.updated_at.0,
        }}),
        std::process::id(),
    );
    // GitHub has already committed this revision. Allow scope resolution and
    // durable acknowledgment beyond the GUI's 200ms hot-path budget.
    match crate::daemon_publisher::publish_issue_monitor_control_with_timeout(
        &project_root,
        payload,
        std::time::Duration::from_secs(5),
    ) {
        Ok(()) => return Ok(()),
        Err(error) if error.allows_local_fallback() => {}
        Err(error) => return Err(io_as_api_error(io::Error::other(error.to_string()))),
    }
    crate::try_mutate_issue_monitor_prefs_without_authority_fence(&prefs_path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        match snapshot.state {
            IssueState::Closed => {
                monitor.record_closed(snapshot.number.0, Some(snapshot.updated_at.0.clone()))
            }
            IssueState::Open => {
                monitor.record_reopened(snapshot.number.0, Some(snapshot.updated_at.0.clone()));
            }
        }
        *prefs = monitor.prefs();
        Ok(())
    })
    .map_err(io_as_api_error)?;
    Ok(())
}

fn write_issue_state_result(
    out: &mut String,
    number: u64,
    state: IssueState,
    changed: bool,
    reason: Option<gwt_github::client::IssueCloseReason>,
    comment_id: Option<u64>,
    delivery_warning: Option<&str>,
) {
    let mut result = serde_json::json!({
        "number": number,
        "status": match state {
            IssueState::Closed => "closed",
            IssueState::Open => "open",
        },
        "changed": changed,
        "reason": reason.map(gwt_github::client::IssueCloseReason::as_str),
        "comment_id": comment_id,
    });
    if let Some(warning) = delivery_warning {
        result["delivery_warning"] = serde_json::Value::from(warning);
    }
    out.push_str(&result.to_string());
    out.push('\n');
}

fn write_issue_edit_refusal(out: &mut String, number: u64, reason: &str) -> i32 {
    out.push_str(
        &serde_json::json!({
            "number": number,
            "status": "refused",
            "reason": reason,
        })
        .to_string(),
    );
    out.push('\n');
    1
}

pub(super) fn render_issue(out: &mut String, snapshot: &IssueSnapshot) {
    out.push_str(&format!(
        "Issue #{} [{}] {}\n",
        snapshot.number.0,
        issue_state_label(snapshot.state),
        snapshot.title
    ));
    if !snapshot.labels.is_empty() {
        out.push_str(&format!("labels: {}\n", snapshot.labels.join(", ")));
    }
    out.push_str(&format!("updated_at: {}\n\n", snapshot.updated_at.0));
    if !snapshot.body.is_empty() {
        out.push_str(snapshot.body.trim_end_matches('\n'));
        out.push('\n');
    }
}

pub(super) fn render_issue_comments(out: &mut String, snapshot: &IssueSnapshot) {
    if snapshot.comments.is_empty() {
        out.push_str("no comments\n");
        return;
    }
    for comment in &snapshot.comments {
        out.push_str(&format!(
            "=== comment:{} ({}) ===\n{}\n",
            comment.id.0, comment.updated_at.0, comment.body
        ));
    }
}

pub(super) fn render_linked_prs(out: &mut String, linked_prs: &[LinkedPrSummary]) {
    if linked_prs.is_empty() {
        out.push_str("no linked pull requests\n");
        return;
    }
    for pr in linked_prs {
        out.push_str(&format!(
            "PR #{} [{}] {}\n{}\n",
            pr.number, pr.state, pr.title, pr.url
        ));
    }
}

pub(super) fn load_or_refresh_issue<E: CliEnv>(
    env: &mut E,
    number: IssueNumber,
    refresh: bool,
) -> Result<gwt_github::CacheEntry, SpecOpsError> {
    load_or_refresh_issue_with_index_rebuild(
        env,
        number,
        refresh,
        crate::index_worker::queue_issue_index_refresh,
    )
}

fn cache_resource_is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age < crate::issue_cache::ISSUE_CACHE_TTL)
}

/// Once GitHub has created the comment, a failed local projection must not
/// turn success into a refusal that invites a duplicate POST (Issue #4171).
fn run_issue_comment<E: CliEnv>(
    env: &mut E,
    number: u64,
    body: &str,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let body = crate::session_launch::stamp_github_body(body, env.github_writer().as_ref());
    let comment = env.client().create_comment(IssueNumber(number), &body)?;
    super::intake_outcome::auto_record_issue_operation(
        env.repo_path(),
        "issue.comment",
        super::intake_outcome::IntakeOutcomeKind::IssueUpdated,
        number,
    );
    out.push_str(&format!(
        "created comment {} on #{}\n",
        comment.id.0, number
    ));
    if let Err(error) = refresh_issue_cache(env, IssueNumber(number)) {
        let message = format!(
            "comment {} on #{} was created; postprocessing cache refresh failed: {error}",
            comment.id.0, number
        );
        super::operation_warnings::push("issue_comment_postprocessing_failed", &message);
        gwt_core::error_ledger::record_fail_open(
            gwt_core::error_ledger::ErrorKind::CacheRefreshFailure,
            message,
            gwt_core::error_ledger::ErrorTarget {
                issue: Some(number),
                project_root: Some(env.repo_path().display().to_string()),
                ..gwt_core::error_ledger::ErrorTarget::default()
            },
        );
    }
    Ok(0)
}

pub(super) fn refresh_issue_cache<E: CliEnv>(
    env: &mut E,
    number: IssueNumber,
) -> Result<gwt_github::CacheEntry, SpecOpsError> {
    refresh_issue_cache_with_index_rebuild(
        env,
        number,
        crate::index_worker::queue_issue_index_refresh,
    )
}

pub(super) fn refresh_issue_cache_with_index_rebuild<E, F>(
    env: &mut E,
    number: IssueNumber,
    rebuild_issue_index: F,
) -> Result<gwt_github::CacheEntry, SpecOpsError>
where
    E: CliEnv,
    F: FnMut(&std::path::Path) -> Result<(), String>,
{
    let generation = Cache::new(env.cache_root()).current_generation(number)?;
    refresh_issue_cache_with_index_rebuild_since(
        env,
        number,
        None,
        generation.as_ref(),
        None,
        false,
        rebuild_issue_index,
    )
}

fn load_or_refresh_issue_with_index_rebuild<E, F>(
    env: &mut E,
    number: IssueNumber,
    refresh: bool,
    rebuild_issue_index: F,
) -> Result<gwt_github::CacheEntry, SpecOpsError>
where
    E: CliEnv,
    F: FnMut(&std::path::Path) -> Result<(), String>,
{
    if refresh {
        // SPEC #4093 FR-008 / AC-10: an explicit refresh skips the TTL but
        // not the GitHub budget. Inside a refusal window or below the reserve
        // the cached snapshot answers instead of spending the live read.
        let now = gwt_core::timestamp::UtcTimestamp::now();
        if let Some(reason) = gwt_core::github_budget::throttle_reason(
            &gwt_core::github_budget::BudgetLedger::global().snapshot(now),
            gwt_core::github_quota::GitHubQuota::GraphQl,
            &gwt_core::github_budget::ThrottlePolicy::current(),
            now,
        ) {
            if let Some(entry) = Cache::new(env.cache_root()).load_entry(number) {
                tracing::warn!(
                    issue = number.0,
                    reason = %reason,
                    "issue refresh throttled by the GitHub budget; answering from cache"
                );
                return Ok(entry);
            }
        }
        let generation = Cache::new(env.cache_root()).current_generation(number)?;
        return refresh_issue_cache_with_index_rebuild_since(
            env,
            number,
            None,
            generation.as_ref(),
            None,
            false,
            rebuild_issue_index,
        );
    }

    match Cache::new(env.cache_root())
        .load_validated_entry(number, crate::issue_cache::ISSUE_CACHE_TTL)?
    {
        ValidatedCacheEntry::Fresh(entry) => Ok(entry.entry),
        ValidatedCacheEntry::Stale(entry) => refresh_issue_cache_with_index_rebuild_since(
            env,
            number,
            Some(&entry.entry.snapshot.updated_at),
            entry.generation.as_ref(),
            Some(&entry.entry.snapshot),
            false,
            rebuild_issue_index,
        ),
        ValidatedCacheEntry::Unvalidated(entry) => refresh_issue_cache_with_index_rebuild_since(
            env,
            number,
            None,
            entry.generation.as_ref(),
            None,
            true,
            rebuild_issue_index,
        ),
        ValidatedCacheEntry::Missing { generation } => {
            refresh_issue_cache_with_index_rebuild_since(
                env,
                number,
                None,
                generation.as_ref(),
                None,
                true,
                rebuild_issue_index,
            )
        }
    }
}

fn refresh_issue_cache_with_index_rebuild_since<E, F>(
    env: &mut E,
    number: IssueNumber,
    since: Option<&gwt_github::UpdatedAt>,
    expected_generation: Option<&CacheGeneration>,
    not_modified_snapshot: Option<&IssueSnapshot>,
    force_rebuild: bool,
    mut rebuild_issue_index: F,
) -> Result<gwt_github::CacheEntry, SpecOpsError>
where
    E: CliEnv,
    F: FnMut(&std::path::Path) -> Result<(), String>,
{
    let mut result = refresh_issue_cache_attempt(
        env,
        number,
        since,
        expected_generation,
        not_modified_snapshot,
        force_rebuild,
        &mut rebuild_issue_index,
    );
    // Keep the CAS fail-closed, but resolve a concurrent writer internally.
    // Each retry derives both its conditional fetch and receipt from the new
    // generation. A bulk refresh has no receipt and needs a full fetch.
    for _ in 1..3 {
        if !matches!(result, Err(SpecOpsError::CacheConflict(_))) {
            break;
        }
        let (generation, snapshot) = match Cache::new(env.cache_root())
            .load_validated_entry(number, crate::issue_cache::ISSUE_CACHE_TTL)?
        {
            // A concurrent reader may publish a pre-mutation snapshot with a
            // fresh receipt. Authoritative refresh callers still need a fetch.
            ValidatedCacheEntry::Fresh(entry) | ValidatedCacheEntry::Stale(entry) => {
                (entry.generation, Some(entry.entry.snapshot))
            }
            ValidatedCacheEntry::Unvalidated(entry) => (entry.generation, None),
            ValidatedCacheEntry::Missing { generation } => (generation, None),
        };
        result = refresh_issue_cache_attempt(
            env,
            number,
            snapshot.as_ref().map(|snapshot| &snapshot.updated_at),
            generation.as_ref(),
            snapshot.as_ref(),
            snapshot.is_none(),
            &mut rebuild_issue_index,
        );
    }
    result
}

fn refresh_issue_cache_attempt<E, F>(
    env: &mut E,
    number: IssueNumber,
    since: Option<&gwt_github::UpdatedAt>,
    expected_generation: Option<&CacheGeneration>,
    not_modified_snapshot: Option<&IssueSnapshot>,
    force_rebuild: bool,
    mut rebuild_issue_index: F,
) -> Result<gwt_github::CacheEntry, SpecOpsError>
where
    E: CliEnv,
    F: FnMut(&std::path::Path) -> Result<(), String>,
{
    let cache_root = env.cache_root();
    // Unvalidated or missing entries queue an index refresh after their
    // commit regardless of the previous indexed document contents.
    let before = if force_rebuild {
        None
    } else {
        crate::issue_cache::issue_cache_source_fingerprint(&cache_root)
            .map_err(|err| SpecOpsError::from(ApiError::Network(err)))?
    };
    let snapshot = match env.client().fetch(number, since)? {
        gwt_github::FetchResult::Updated(snapshot) => snapshot,
        gwt_github::FetchResult::NotModified => {
            let cache = Cache::new(cache_root);
            let expected = not_modified_snapshot.ok_or_else(|| {
                SpecOpsError::from(ApiError::Network(format!(
                    "issue #{} returned NotModified without a validated cache snapshot",
                    number.0
                )))
            })?;
            let renewal =
                cache.renew_validation_receipt_if_generation(expected, expected_generation)?;
            if !renewal.renewed() {
                return Err(validation_receipt_refusal(number, renewal));
            }
            return load_fresh_validated_entry(&cache, number, expected_generation);
        }
    };
    let cache = Cache::new(cache_root.clone());
    let Some(committed_generation) =
        cache.write_snapshot_if_generation(&snapshot, expected_generation)?
    else {
        return Err(SpecOpsError::CacheConflict(number));
    };
    let needs_index_refresh = if force_rebuild {
        true
    } else {
        let after = crate::issue_cache::issue_cache_source_fingerprint(&cache_root)
            .map_err(|err| SpecOpsError::from(ApiError::Network(err)))?;
        crate::issue_cache::issue_cache_source_changed(&before, &after)
    };
    if needs_index_refresh {
        // Issue #4087 AC-3: the snapshot is already committed; the index is a
        // derived artifact. A runner failure (deadline kill, exit 143) used to
        // fail this read and withhold the receipt, so every following read
        // re-fetched and re-ran the same failing rebuild. Record it for the
        // PM and let the index catch up through its own fingerprint check.
        if let Err(error) = rebuild_issue_index(env.repo_path()) {
            let message = format!("rebuild issue index: {error}");
            super::operation_warnings::push(
                "issue_cache_index_refresh_failed",
                format!("issue #{} cache written; {message}", number.0),
            );
            gwt_core::error_ledger::record_fail_open(
                gwt_core::error_ledger::ErrorKind::CacheRefreshFailure,
                message,
                gwt_core::error_ledger::ErrorTarget {
                    issue: Some(number.0),
                    project_root: Some(env.repo_path().display().to_string()),
                    ..gwt_core::error_ledger::ErrorTarget::default()
                },
            );
        }
    }
    let renewal =
        cache.renew_validation_receipt_if_generation(&snapshot, Some(&committed_generation))?;
    if !renewal.renewed() {
        return Err(validation_receipt_refusal(number, renewal));
    }
    load_fresh_validated_entry(&cache, number, Some(&committed_generation))
}

/// Issue #4436 AC-4: name the outcome that actually refused the read.
///
/// `cache changed before validation receipt publication ... retry the
/// operation` used to be the single answer for all four refusals. Only
/// [`ValidationReceiptRenewal::GenerationChanged`] is a concurrent writer;
/// the rest describe the persisted entry and are unchanged by a retry, so
/// telling an operator to retry sent them into a loop against a cache that was
/// never moving.
///
/// Issue #4392 AC-4 extends that with what to do next. Saying "a retry cannot
/// resolve it" told an operator only that the door was shut; the message now
/// names the operation that opens it.
fn validation_receipt_refusal(
    number: IssueNumber,
    renewal: ValidationReceiptRenewal,
) -> SpecOpsError {
    if renewal.cache_changed() {
        return SpecOpsError::CacheConflict(number);
    }
    SpecOpsError::from(ApiError::Network(format!(
        "issue #{} validation receipt could not be published: {}; the cached Issue did not \
         change under this operation, so a retry cannot resolve it — {}",
        number.0,
        renewal.reason(),
        renewal.remedy()
    )))
}

fn load_fresh_validated_entry(
    cache: &Cache,
    number: IssueNumber,
    expected_generation: Option<&CacheGeneration>,
) -> Result<gwt_github::CacheEntry, SpecOpsError> {
    let generation = match cache
        .load_validated_entry(number, crate::issue_cache::ISSUE_CACHE_TTL)?
    {
        ValidatedCacheEntry::Fresh(entry) if entry.generation.as_ref() == expected_generation => {
            return Ok(entry.entry);
        }
        ValidatedCacheEntry::Fresh(entry)
        | ValidatedCacheEntry::Stale(entry)
        | ValidatedCacheEntry::Unvalidated(entry) => entry.generation,
        ValidatedCacheEntry::Missing { generation } => generation,
    };
    if generation.as_ref() != expected_generation {
        return Err(SpecOpsError::CacheConflict(number));
    }
    // Issue #4392 AC-4: this is where an Issue became permanently
    // unreadable, and the message said nothing about how to leave that
    // state. Name the operation that rewrites the entry and its receipt.
    Err(SpecOpsError::from(ApiError::Network(format!(
        "issue #{} cache validation receipt is unstable: the receipt this read just \
             published did not survive; run issue.cache.repair for this Issue",
        number.0
    ))))
}

/// Report an `issue.create` whose cache receipt could not be published.
///
/// Issue #4392 AC-1: creation used to leave the cache entry unproven and still
/// report success, so the defect surfaced only on a later read. A refusal here
/// must still carry the Issue number and the repair operation, because a caller
/// that reads "failed" and creates the Issue again is a worse outcome than the
/// unproven cache entry.
fn finish_issue_create(
    snapshot: &IssueSnapshot,
    renewal: ValidationReceiptRenewal,
    reused: bool,
    out: &mut String,
) -> i32 {
    out.push_str(&if reused {
        format!(
            "issue #{} already has this title and body; no second Issue was created\n",
            snapshot.number.0
        )
    } else {
        format!(
            "created issue #{} with labels {:?}\n",
            snapshot.number.0, snapshot.labels
        )
    });
    if renewal.renewed() {
        return 0;
    }
    out.push_str(&format!(
        "warning: issue #{} exists on GitHub but its cache validation receipt was not \
         published: {}; {}. Do not create this Issue again.\n",
        snapshot.number.0,
        renewal.reason(),
        renewal.remedy()
    ));
    1
}

/// The remote mutation already succeeded. A local enqueue failure must name
/// that Issue instead of inviting the caller to create it again (#4819).
fn enqueue_urgent_after_mutation<E: CliEnv>(env: &E, number: u64) -> (i32, serde_json::Value) {
    let mut queue_out = String::new();
    match run_monitor_queue_push(env, None, &[number], None, false, None, &mut queue_out) {
        Ok(code) => (
            code,
            serde_json::from_str(&queue_out).expect("queue push emits JSON"),
        ),
        Err(error) => (
            1,
            serde_json::json!({
                "accepted": [], "refused": [number], "error": error.to_string(),
                "issue_mutation_succeeded": true, "retry_operation": "issue.monitor.queue.push",
            }),
        ),
    }
}

fn finish_urgent_issue_mutation<E: CliEnv>(
    env: &E,
    snapshot: &IssueSnapshot,
    code: i32,
    out: &mut String,
) -> i32 {
    if code != 0
        || snapshot.state != IssueState::Open
        || !snapshot
            .labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("urgent"))
    {
        return code;
    }
    let (queue_code, result) = enqueue_urgent_after_mutation(env, snapshot.number.0);
    out.push_str(&format!("urgent queue: {result}\n"));
    if queue_code != 0 {
        out.push_str("The Issue exists; retry issue.monitor.queue.push, not issue.create.\n");
    }
    queue_code
}

/// Rewrite an Issue's cache entry and republish its validation receipt.
///
/// Issue #4392 AC-3: `issue.spec.repair` routes through `write_snapshot`, which
/// deletes the receipt, and the only writer of one was the read path — so an
/// entry that path refused could not be repaired by any operation. This fetches
/// the Issue unconditionally and commits the snapshot together with its receipt.
fn run_issue_cache_repair<E: CliEnv>(
    env: &mut E,
    number: IssueNumber,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let snapshot = match env.client().fetch(number, None)? {
        gwt_github::FetchResult::Updated(snapshot) => snapshot,
        gwt_github::FetchResult::NotModified => {
            return Err(SpecOpsError::from(ApiError::Network(format!(
                "issue #{} returned NotModified to an unconditional fetch; retry the \
                 operation",
                number.0
            ))))
        }
    };
    let cache = Cache::new(env.cache_root());
    let renewal = cache.write_snapshot_with_receipt(&snapshot)?;
    if !renewal.renewed() {
        return Err(SpecOpsError::from(ApiError::Network(format!(
            "issue #{} cache repair could not publish a validation receipt: {}; {}",
            number.0,
            renewal.reason(),
            renewal.remedy()
        ))));
    }
    out.push_str(&format!(
        "repaired issue cache for Issue #{}: snapshot and validation receipt republished\n",
        number.0
    ));
    Ok(0)
}

pub(super) fn load_or_refresh_linked_prs<E: CliEnv>(
    env: &mut E,
    number: IssueNumber,
    refresh: bool,
) -> Result<Vec<LinkedPrSummary>, SpecOpsError> {
    let cache_root = env.cache_root();
    if !refresh {
        if let Ok(Some(cached)) = read_linked_prs_cache(&cache_root, number) {
            if cache_resource_is_fresh(&linked_prs_cache_path(&cache_root, number)) {
                return Ok(cached);
            }
        }
    }
    let linked_prs = env
        .fetch_linked_prs(number)
        .map_err(super::io_as_api_error)?;
    write_linked_prs_cache(&cache_root, number, &linked_prs)?;
    Ok(linked_prs)
}

pub(super) fn linked_prs_cache_path(cache_root: &std::path::Path, number: IssueNumber) -> PathBuf {
    cache_root
        .join(number.0.to_string())
        .join("linked_prs.json")
}

pub(super) fn read_linked_prs_cache(
    cache_root: &std::path::Path,
    number: IssueNumber,
) -> Result<Option<Vec<LinkedPrSummary>>, SpecOpsError> {
    let path = linked_prs_cache_path(cache_root, number);
    match fs::read_to_string(&path) {
        Ok(text) => {
            let parsed = serde_json::from_str(&text)
                .map_err(|err| SpecOpsError::from(ApiError::Network(err.to_string())))?;
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_as_api_error(err)),
    }
}

pub(super) fn write_linked_prs_cache(
    cache_root: &std::path::Path,
    number: IssueNumber,
    linked_prs: &[LinkedPrSummary],
) -> Result<(), SpecOpsError> {
    let bytes = serde_json::to_vec_pretty(linked_prs)
        .map_err(|err| SpecOpsError::from(ApiError::Network(err.to_string())))?;
    write_atomic(&linked_prs_cache_path(cache_root, number), &bytes).map_err(io_as_api_error)
}

pub(crate) fn fetch_linked_prs_via_gh(
    owner: &str,
    repo: &str,
    number: IssueNumber,
) -> io::Result<Vec<LinkedPrSummary>> {
    let query = r#"
query($owner: String!, $repo: String!, $number: Int!) {
  rateLimit { cost remaining resetAt nodeCount }
  repository(owner: $owner, name: $repo) {
    issue(number: $number) {
      timelineItems(first: 100, itemTypes: [CROSS_REFERENCED_EVENT, CONNECTED_EVENT]) {
        nodes {
          __typename
          ... on CrossReferencedEvent {
            willCloseTarget
            source {
              __typename
              ... on PullRequest {
                number
                title
                state
                url
                body
                mergedAt
              }
            }
          }
          ... on ConnectedEvent {
            subject {
              __typename
              ... on PullRequest {
                number
                title
                state
                url
                body
                mergedAt
              }
            }
          }
        }
      }
    }
  }
}
"#;

    let hub = gwt_core::process_console::global();
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={query}"),
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
            "-F",
            &format!("number={}", number.0),
        ],
        gwt_core::process_console::SpawnOptions::new("gh api graphql issue timeline"),
    )?;

    if !output.success() {
        return Err(io::Error::other(format!(
            "gh api graphql failed: {}",
            output.stderr.trim()
        )));
    }

    let value: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
    // SPEC #4093 FR-001: settle the points this query cost and refresh the
    // window from the same response.
    if let Some(rate_limit) = gwt_core::github_budget::parse_graphql_rate_limit(&value) {
        gwt_core::github_budget::BudgetLedger::global().record_graphql_response(
            &gwt_core::github_budget::spawn_source(&["api", "graphql"]),
            &rate_limit,
            gwt_core::timestamp::UtcTimestamp::now(),
        );
    }
    Ok(parse_linked_pr_nodes(&value, number.0))
}

/// Issues per bulk timeline query (SPEC #4093 FR-005). A claim frontier of
/// any size starts with `ceil(N / LINKED_PR_BULK_CHUNK)` GraphQL calls;
/// only issues with another timeline page need subsequent calls.
pub const LINKED_PR_BULK_CHUNK: usize = 25;

/// The timeline selection one issue alias carries in the bulk query.
const LINKED_PR_TIMELINE_SELECTION: &str = r#"timelineItems(first: 100, itemTypes: [CROSS_REFERENCED_EVENT, CONNECTED_EVENT]) {
        pageInfo { hasNextPage endCursor }
        nodes {
          __typename
          ... on CrossReferencedEvent {
            willCloseTarget
            source {
              __typename
              ... on PullRequest {
                number
                title
                state
                url
                body
                mergedAt
              }
            }
          }
          ... on ConnectedEvent {
            subject {
              __typename
              ... on PullRequest {
                number
                title
                state
                url
                body
                mergedAt
              }
            }
          }
        }
      }"#;

/// The bulk query for `numbers`: one `i<N>: issue(number: N)` alias each,
/// plus the rate-limit block that settles the query's cost.
pub(crate) fn linked_prs_bulk_query(numbers: &[u64]) -> String {
    linked_prs_bulk_query_with_cursors(numbers, &std::collections::BTreeMap::new())
}

fn linked_prs_bulk_query_with_cursors(
    numbers: &[u64],
    cursors: &std::collections::BTreeMap<u64, String>,
) -> String {
    let mut query = String::from(
        "query($owner: String!, $repo: String!) {\n  rateLimit { cost remaining resetAt nodeCount }\n  repository(owner: $owner, name: $repo) {\n",
    );
    for number in numbers {
        let selection = match cursors.get(number) {
            Some(cursor) => LINKED_PR_TIMELINE_SELECTION.replacen(
                "first: 100,",
                &format!("first: 100, after: {},", serde_json::json!(cursor)),
                1,
            ),
            None => LINKED_PR_TIMELINE_SELECTION.to_string(),
        };
        query.push_str(&format!(
            "    i{number}: issue(number: {number}) {{\n      {selection}\n    }}\n"
        ));
    }
    query.push_str("  }\n}\n");
    query
}

/// Publish only completed Issues, so a later page failure does not erase their
/// evidence. The return value retains the strict all-pages error contract.
pub(crate) fn fetch_linked_prs_bulk_via_gh_observing(
    owner: &str,
    repo: &str,
    numbers: &[u64],
    observe: impl FnMut(u64, &[LinkedPrSummary]),
) -> io::Result<std::collections::BTreeMap<u64, Vec<LinkedPrSummary>>> {
    fetch_linked_prs_bulk_via_gh_with_observer(
        numbers,
        |query| run_linked_prs_bulk_query(owner, repo, query),
        observe,
    )
}

pub(crate) fn run_linked_prs_bulk_query(
    owner: &str,
    repo: &str,
    query: &str,
) -> io::Result<String> {
    let hub = gwt_core::process_console::global();
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={query}"),
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
        ],
        gwt_core::process_console::SpawnOptions::new("gh api graphql issue timelines"),
    )?;
    if !output.success() {
        return Err(io::Error::other(format!(
            "gh api graphql failed: {}",
            output.stderr.trim()
        )));
    }
    Ok(output.stdout)
}

/// Injectable core of [`fetch_linked_prs_bulk_via_gh_observing`]: `run` executes one
/// bulk query and answers its JSON body.
#[cfg(test)]
pub(crate) fn fetch_linked_prs_bulk_via_gh_with<F>(
    numbers: &[u64],
    run: F,
) -> io::Result<std::collections::BTreeMap<u64, Vec<LinkedPrSummary>>>
where
    F: FnMut(&str) -> io::Result<String>,
{
    fetch_linked_prs_bulk_via_gh_with_observer(numbers, run, |_, _| {})
}

fn fetch_linked_prs_bulk_via_gh_with_observer(
    numbers: &[u64],
    mut run: impl FnMut(&str) -> io::Result<String>,
    mut observe: impl FnMut(u64, &[LinkedPrSummary]),
) -> io::Result<std::collections::BTreeMap<u64, Vec<LinkedPrSummary>>> {
    let mut linked = std::collections::BTreeMap::new();
    let mut read = LinkedPrBulkRead::default();
    read.sync_numbers(numbers, LINKED_PR_BULK_CHUNK);
    while !read.is_empty() {
        read.read_next_with(&mut run, |number, prs| {
            observe(number, prs);
            linked.insert(number, prs.to_vec());
        })?;
    }
    Ok(linked)
}

/// Resumable bulk timelines. Each turn issues at most one GraphQL request and
/// publishes only complete histories. The caller owns freshness and supplies
/// only cache misses when synchronizing the next turn's candidates.
#[derive(Default)]
pub(crate) struct LinkedPrBulkRead {
    chunks: std::collections::VecDeque<LinkedPrReadChunk>,
    /// Aliases per page; 0 until [`Self::sync_numbers`] sets it.
    chunk_size: usize,
}

#[derive(Clone, Default)]
struct LinkedPrReadChunk {
    numbers: Vec<u64>,
    cursors: std::collections::BTreeMap<u64, String>,
    seen_cursors: std::collections::BTreeSet<(u64, String)>,
    prs_by_issue: std::collections::BTreeMap<u64, LinkedPrAccumulator>,
}

impl LinkedPrBulkRead {
    pub(crate) fn sync_numbers(&mut self, numbers: &[u64], chunk_size: usize) {
        let chunk_size = chunk_size.clamp(1, LINKED_PR_BULK_CHUNK);
        self.chunk_size = chunk_size;
        let requested: std::collections::BTreeSet<_> = numbers.iter().copied().collect();
        for chunk in &mut self.chunks {
            chunk.numbers.retain(|number| requested.contains(number));
            chunk.cursors.retain(|number, _| requested.contains(number));
            chunk
                .seen_cursors
                .retain(|(number, _)| requested.contains(number));
            chunk
                .prs_by_issue
                .retain(|number, _| requested.contains(number));
        }
        self.chunks.retain(|chunk| !chunk.numbers.is_empty());
        let mut queued: std::collections::BTreeSet<_> = self
            .chunks
            .iter()
            .flat_map(|chunk| chunk.numbers.iter().copied())
            .collect();
        let missing: Vec<_> = numbers
            .iter()
            .copied()
            .filter(|number| queued.insert(*number))
            .collect();
        for chunk in missing.chunks(chunk_size) {
            self.chunks.push_back(LinkedPrReadChunk {
                numbers: chunk.to_vec(),
                ..Default::default()
            });
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    pub(crate) fn read_next_with(
        &mut self,
        mut run: impl FnMut(&str) -> io::Result<String>,
        mut observe: impl FnMut(u64, &[LinkedPrSummary]),
    ) -> io::Result<()> {
        let Some(mut original) = self.chunks.pop_front() else {
            return Ok(());
        };
        // Issue #6877 AC-2: a partial page fills with the next queued Issues of
        // the same kind rather than costing one call each. Continuations never
        // mix with first pages, so a failing deep history cannot starve them.
        let chunk_size = if self.chunk_size == 0 {
            LINKED_PR_BULK_CHUNK
        } else {
            self.chunk_size
        };
        let continuation = !original.cursors.is_empty();
        for queued in &mut self.chunks {
            let room = chunk_size.saturating_sub(original.numbers.len());
            if room == 0 {
                break;
            }
            if queued.cursors.is_empty() != continuation {
                original.absorb(queued, room);
            }
        }
        self.chunks.retain(|chunk| !chunk.numbers.is_empty());
        // A transport failure must retry with its original cursor and summaries.
        let mut next = original.clone();
        match next.read_page(&mut run, &mut observe) {
            Ok(()) => {
                // Other first pages run before this chunk's deep continuation.
                if !next.numbers.is_empty() {
                    self.chunks.push_back(next);
                }
                Ok(())
            }
            Err(error) => {
                self.chunks
                    .push_back(if error.kind() == io::ErrorKind::InvalidData {
                        // An invalid cursor or history cannot recover by replaying it.
                        LinkedPrReadChunk {
                            numbers: original.numbers,
                            ..Default::default()
                        }
                    } else {
                        original
                    });
                Err(error)
            }
        }
    }
}

impl LinkedPrReadChunk {
    /// Move up to `room` Issues, with their cursors and partial summaries.
    fn absorb(&mut self, other: &mut Self, room: usize) {
        let moved: Vec<u64> = other
            .numbers
            .drain(..room.min(other.numbers.len()))
            .collect();
        for number in &moved {
            if let Some(cursor) = other.cursors.remove(number) {
                self.cursors.insert(*number, cursor);
            }
            if let Some(prs) = other.prs_by_issue.remove(number) {
                self.prs_by_issue.insert(*number, prs);
            }
        }
        let (seen, kept) = std::mem::take(&mut other.seen_cursors)
            .into_iter()
            .partition(|(issue, _)| moved.contains(issue));
        other.seen_cursors = kept;
        self.seen_cursors
            .extend::<std::collections::BTreeSet<_>>(seen);
        self.numbers.extend(moved);
    }

    fn read_page(
        &mut self,
        run: &mut impl FnMut(&str) -> io::Result<String>,
        observe: &mut impl FnMut(u64, &[LinkedPrSummary]),
    ) -> io::Result<()> {
        gwt_core::operation_deadline::ensure_remaining("linked PR timeline page")?;
        let query = if self.cursors.is_empty() {
            linked_prs_bulk_query(&self.numbers)
        } else {
            linked_prs_bulk_query_with_cursors(&self.numbers, &self.cursors)
        };
        let stdout = run(&query)?;
        let value: serde_json::Value = serde_json::from_str(&stdout)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
        if let Some(rate_limit) = gwt_core::github_budget::parse_graphql_rate_limit(&value) {
            gwt_core::github_budget::BudgetLedger::global().record_graphql_response(
                &gwt_core::github_budget::spawn_source(&["api", "graphql"]),
                &rate_limit,
                gwt_core::timestamp::UtcTimestamp::now(),
            );
        }
        gwt_core::operation_deadline::ensure_remaining("linked PR timeline page")?;
        let repository = value.get("data").and_then(|v| v.get("repository"));
        let mut next = Vec::new();
        for number in &self.numbers {
            let invalid = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("issue #{number} linked PR timeline is incomplete"),
                )
            };
            let Some(issue) = repository
                .and_then(|v| v.get(format!("i{number}")))
                .filter(|v| !v.is_null())
            else {
                if self.cursors.contains_key(number) {
                    return Err(invalid());
                }
                continue;
            };
            let timeline = issue.get("timelineItems").ok_or_else(invalid)?;
            let nodes = timeline
                .get("nodes")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(invalid)?;
            self.prs_by_issue
                .entry(*number)
                .or_default()
                .extend(nodes, *number);
            match timeline.get("pageInfo") {
                Some(info)
                    if info.get("hasNextPage").and_then(serde_json::Value::as_bool)
                        == Some(true) =>
                {
                    let cursor = info
                        .get("endCursor")
                        .and_then(serde_json::Value::as_str)
                        .filter(|cursor| !cursor.trim().is_empty())
                        .ok_or_else(invalid)?;
                    if !self.seen_cursors.insert((*number, cursor.to_string())) {
                        return Err(invalid());
                    }
                    self.cursors.insert(*number, cursor.to_string());
                    next.push(*number);
                    continue;
                }
                Some(info)
                    if info.get("hasNextPage").and_then(serde_json::Value::as_bool)
                        == Some(false) => {}
                _ => return Err(invalid()),
            }
            let prs = self.prs_by_issue.remove(number).unwrap_or_default().prs;
            observe(*number, &prs);
            self.cursors.remove(number);
            self.seen_cursors.retain(|(issue, _)| issue != number);
        }
        self.numbers = next;
        Ok(())
    }
}

/// Parse the issue-timeline GraphQL response into linked-PR summaries.
/// `will_close_target` comes from `CrossReferencedEvent.willCloseTarget`;
/// `ConnectedEvent` (a manually linked PR) closes the issue on merge, so it
/// counts as closing. Duplicate PR numbers OR-merge the closing flag so a PR
/// seen as both a plain reference and a closing link keeps `true`.
pub(crate) fn parse_linked_pr_nodes(
    value: &serde_json::Value,
    issue_number: u64,
) -> Vec<LinkedPrSummary> {
    value
        .get("data")
        .and_then(|v| v.get("repository"))
        .and_then(|v| v.get("issue"))
        .map(|issue| parse_linked_pr_timeline(issue, issue_number))
        .unwrap_or_default()
}

/// [`parse_linked_pr_nodes`] for one `issue { timelineItems { nodes } }`
/// object, as the single query and every alias of the bulk query return it.
pub(crate) fn parse_linked_pr_timeline(
    issue: &serde_json::Value,
    issue_number: u64,
) -> Vec<LinkedPrSummary> {
    let mut linked = LinkedPrAccumulator::default();
    if let Some(nodes) = issue
        .get("timelineItems")
        .and_then(|v| v.get("nodes"))
        .and_then(|v| v.as_array())
    {
        linked.extend(nodes, issue_number);
    }
    linked.prs
}

/// Retain summaries, not raw timeline nodes and PR bodies, between pages.
/// The single-page parser uses the same first-occurrence/OR merge contract.
#[derive(Clone, Default)]
struct LinkedPrAccumulator {
    index: std::collections::BTreeMap<u64, usize>,
    prs: Vec<LinkedPrSummary>,
}

impl LinkedPrAccumulator {
    fn extend(&mut self, nodes: &[serde_json::Value], issue_number: u64) {
        for node in nodes {
            let typename = node
                .get("__typename")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let (pr, mut will_close_target) = match typename {
                "CrossReferencedEvent" => (
                    node.get("source"),
                    node.get("willCloseTarget")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                ),
                "ConnectedEvent" => (node.get("subject"), true),
                _ => (None, false),
            };
            let Some(pr) = pr else { continue };
            // gwt merges fixes into develop (not the default branch), so GitHub
            // reports willCloseTarget=false for every real fix PR (measured on
            // #3222/#3213). The closing INTENT therefore also comes from closing
            // keywords in the PR body targeting THIS issue (`Closes #N` — the gwt
            // PR-body contract).
            if !will_close_target {
                if let Some(body) = pr.get("body").and_then(|v| v.as_str()) {
                    will_close_target = body_closes_issue(body, issue_number);
                }
            }
            if pr.get("__typename").and_then(|v| v.as_str()) != Some("PullRequest") {
                continue;
            }
            let Some(pr_number) = pr.get("number").and_then(serde_json::Value::as_u64) else {
                continue;
            };
            let merged_at = pr
                .get("mergedAt")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if let Some(existing) = self.index.get(&pr_number) {
                self.prs[*existing].will_close_target |= will_close_target;
                if self.prs[*existing].merged_at.is_none() {
                    self.prs[*existing].merged_at = merged_at;
                }
                continue;
            }
            self.index.insert(pr_number, self.prs.len());
            self.prs.push(LinkedPrSummary {
                number: pr_number,
                will_close_target,
                merged_at,
                title: pr
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                state: pr
                    .get("state")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                url: pr
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            });
        }
    }
}

/// GitHub closing keywords (close/closes/closed, fix/fixes/fixed,
/// resolve/resolves/resolved) followed by `#<issue_number>`, matched
/// case-insensitively anywhere in the PR body.
pub(crate) fn body_closes_issue(body: &str, issue_number: u64) -> bool {
    let needle = format!("#{issue_number}");
    let lower = body.to_lowercase();
    let bytes = lower.as_bytes();
    for keyword in [
        "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
    ] {
        let mut start = 0;
        while let Some(pos) = lower[start..].find(keyword) {
            let begin = start + pos;
            let after = begin + keyword.len();
            start = after;
            // #3228 review: the keyword must stand alone. Without a leading
            // word boundary, `prefix #42` / `hotfix #42` (fix) and
            // `disclosed #42` / `enclosed #42` (closed) would count as
            // closing intent. A trailing boundary is required too so `close`
            // does not fire inside `closedown #42`-style words (the exact
            // keywords `closes`/`closed` match via their own entries).
            let leading_ok = begin == 0 || !bytes[begin - 1].is_ascii_alphanumeric();
            let trailing_ok = !bytes
                .get(after)
                .copied()
                .is_some_and(|next| next.is_ascii_alphanumeric());
            if !leading_ok || !trailing_ok {
                continue;
            }
            let rest = lower[after..].trim_start_matches([':', ' ', '\t']);
            if rest.starts_with(&needle) {
                let tail = &rest[needle.len()..];
                let digit_follows = tail
                    .chars()
                    .next()
                    .is_some_and(|next| next.is_ascii_digit());
                if !digit_follows {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod assignment_scope_tests;
#[cfg(test)]
mod launch_reservation_tests;
#[cfg(test)]
mod restored_assignment_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn issue_4193_monitor_status_rejects_unknown_inbox_state() {
        let monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        let mut value = serde_json::to_value(monitor.agent_status()).unwrap();
        value["inbox"] =
            serde_json::json!([mismatch_row(4193, crate::MonitorInboxState::Queued, None)]);
        let known: crate::IssueMonitorAgentStatus = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(known.inbox.len(), 1);
        value["inbox"][0]["state"] = serde_json::json!("future_state");
        let error = serde_json::from_value::<crate::IssueMonitorAgentStatus>(value)
            .expect_err("the status decoder must not discard an unknown inbox row");
        assert!(error.to_string().contains("future_state"), "{error}");
    }

    // ---- Issue #4862: inbox row vs live sessions ----

    /// Build one inbox row with only the fields this mismatch check reads.
    fn mismatch_row(
        issue_number: u64,
        state: crate::MonitorInboxState,
        launched_window_id: Option<&str>,
    ) -> crate::issue_monitor::IssueMonitorInboxSummary {
        crate::issue_monitor::IssueMonitorInboxSummary {
            start_waits: Vec::new(),
            needs_human_reason: None,
            dependency: None,
            launch_tier: None,
            landing_tier: None,
            non_agent_attempts: 0,
            tier_input: 0,
            issue_number,
            state,
            github_state: crate::IssueMonitorIssueState::Open,
            issue_updated_at: None,
            readiness: crate::IssueMonitorReadiness::NotApplicable,
            recoverable_merged: false,
            completion_reason: None,
            blocked_by_owner: None,
            claim_expires_at: None,
            claim_diagnostics: Default::default(),
            blocked_by_claim_id: None,
            exclusion_reason: None,
            launched_window_id: launched_window_id.map(str::to_string),
            error_message: None,
            last_activity_at: None,
            retry_not_before: None,
            retry_hold_reason: None,
            claim_id: None,
            delivery_id: None,
            waiting: None,
            verification_declaration: None,
            steering: None,
            idle_kind: None,
            idle_since: None,
            duplicate_launch_refusal: None,
            attempts: 0,
            last_failure_message: None,
            failure_kind: None,
            pane_state: None,
            pane_hold_reason: None,
            runtime_consistency: None,
            hook_live_delivery: None,
        }
    }

    /// A live session in some Issue's worktree. No window is created: the check
    /// reads observations, which is what Issue #4862 AC-6 requires.
    fn mismatch_session(issue_number: Option<u64>) -> crate::session_inventory::SessionObservation {
        crate::session_inventory::SessionObservation {
            session_id: format!("session-{}", issue_number.unwrap_or(0)),
            issue_number,
            execution_binding_missing: false,
            agent_id: "codex".to_string(),
            worktree_path: std::path::PathBuf::from(format!(
                "/tmp/work/issue-{}",
                issue_number.unwrap_or(0)
            )),
            worktree_exists: true,
            host_pid: 1,
            child_pid: 2,
            child_started_at: 0,
            started_at: "2026-10-01T00:00:00Z".to_string(),
            launch_origin: gwt_agent::SessionLaunchOrigin::Launch,
            launch_entrypoint: None,
            restore_source_session_id: None,
        }
    }

    fn mismatch_status(
        inbox: &[crate::issue_monitor::IssueMonitorInboxSummary],
        sessions: &[crate::session_inventory::SessionObservation],
    ) -> serde_json::Value {
        let mut output = serde_json::json!({
            "inbox": inbox,
            "active_launches": [4777],
            "occupied_slot_count": 1,
            "pending_claim_issues": [],
            "max_active": 2,
        });
        attach_monitor_accounting_diagnostics(&mut output, inbox, sessions);
        output
    }

    /// Issue #7630 AC-5: a Session brought back by an automatic restore is
    /// named as such in `issue.monitor.status`, next to whether an inbox row
    /// still tracks it, so the PM no longer cross-checks `pane.list` by hand.
    #[test]
    fn automatic_restore_sessions_are_listed_with_their_inbox_row() {
        let inbox = vec![mismatch_row(4777, crate::MonitorInboxState::Launched, None)];
        let mut tracked = mismatch_session(Some(4777));
        tracked.launch_origin = gwt_agent::SessionLaunchOrigin::AutomaticRestore;
        let mut rowless = mismatch_session(Some(695));
        rowless.launch_origin = gwt_agent::SessionLaunchOrigin::AutomaticRestore;
        let launched = mismatch_session(Some(1));

        let output = mismatch_status(&inbox, &[tracked, rowless, launched]);
        let restored = output["session_row_mismatch"]["automatic_restore_sessions"]
            .as_array()
            .expect("array")
            .clone();

        assert_eq!(restored.len(), 2, "{restored:?}");
        assert_eq!(restored[0]["issue_number"], 4777);
        assert_eq!(restored[0]["launch_origin"], "automatic_restore");
        assert_eq!(restored[0]["has_inbox_row"], true);
        assert_eq!(restored[1]["issue_number"], 695);
        assert_eq!(restored[1]["has_inbox_row"], false);
        assert_eq!(restored[1]["session_id"], "session-695");
    }

    /// The symptom a user reported: the card leaves Active while the agent is
    /// still working, because the row stopped saying `launched`.
    #[test]
    fn a_queued_row_with_a_live_session_is_reported_as_working_without_an_active_row() {
        let inbox = vec![mismatch_row(4777, crate::MonitorInboxState::Queued, None)];
        let sessions = vec![mismatch_session(Some(4777))];

        let output = mismatch_status(&inbox, &sessions);
        let report = &output["session_row_mismatch"];

        assert_eq!(report["consistent"], false);
        assert_eq!(
            report["working_without_active_row"][0]["issue_number"],
            4777
        );
        assert!(report["active_row_without_session"]
            .as_array()
            .expect("array")
            .is_empty());
        assert_eq!(output["occupied_slot_count"], 1);
        assert_eq!(output["inbox"][0]["state"], "queued");
        let authority = &output["slot_accounting_authority"];
        assert_eq!(
            authority["admission_fields"],
            serde_json::json!(["occupied_slot_count", "pending_claim_issues"])
        );
        assert_eq!(
            authority["lifecycle_fields"],
            serde_json::json!(["active_launches", "inbox"])
        );
        assert_eq!(authority["session_observation_field"], "active_sessions");
        assert_eq!(
            authority["reservation_snapshot"],
            "before_control_and_closed_issue_reconciliation"
        );
        assert!(output["inbox"][0]["exclusion_reason"]
            .as_str()
            .expect("live-session mismatch is explained on its inbox row")
            .contains("working_without_active_row"));
    }

    /// The other direction: the row holds a slot for a window that is gone.
    #[test]
    fn a_launched_row_without_a_live_session_is_reported_as_a_phantom() {
        let inbox = vec![mismatch_row(
            4777,
            crate::MonitorInboxState::Launched,
            Some("project-x::agent-1307"),
        )];

        let report = session_row_mismatch(&inbox, &[]);

        assert_eq!(report["consistent"], false);
        assert_eq!(
            report["active_row_without_session"][0]["issue_number"],
            4777
        );
        assert_eq!(
            report["active_row_without_session"][0]["launched_window_id"],
            "project-x::agent-1307"
        );
    }

    /// `launching` has no window yet by design, so it must not be a phantom.
    #[test]
    fn a_launching_row_without_a_session_yet_is_not_a_phantom() {
        let inbox = vec![mismatch_row(
            4777,
            crate::MonitorInboxState::Launching,
            None,
        )];

        let report = session_row_mismatch(&inbox, &[]);

        assert_eq!(report["consistent"], true);
    }

    /// A hold keeps the row out of Active deliberately, but the agent inside the
    /// worktree is still working — the PM must still see that.
    #[test]
    fn a_held_row_with_a_live_session_still_reports_the_disagreement() {
        let mut inbox = vec![mismatch_row(
            4777,
            crate::MonitorInboxState::SourceExcluded,
            None,
        )];
        inbox[0].exclusion_reason = Some("Untrusted source; PM triage required".to_string());
        let sessions = vec![mismatch_session(Some(4777))];

        let output = mismatch_status(&inbox, &sessions);
        let report = &output["session_row_mismatch"];

        assert_eq!(report["consistent"], false);
        assert_eq!(
            report["working_without_active_row"][0]["issue_number"],
            4777
        );
        let reason = output["inbox"][0]["exclusion_reason"]
            .as_str()
            .expect("existing hold and live-session mismatch are both explained");
        assert!(reason.starts_with("Untrusted source; PM triage required"));
        assert!(reason.contains("working_without_active_row"));
    }

    #[test]
    fn a_launched_row_with_its_live_session_is_consistent() {
        let mut inbox = vec![mismatch_row(
            4777,
            crate::MonitorInboxState::Launched,
            Some("project-x::agent-1343"),
        )];
        inbox[0].exclusion_reason = Some("existing diagnostic".to_string());
        let sessions = vec![mismatch_session(Some(4777))];

        let output = mismatch_status(&inbox, &sessions);
        let report = &output["session_row_mismatch"];

        assert_eq!(report["consistent"], true);
        assert_eq!(
            output["inbox"][0]["exclusion_reason"],
            "existing diagnostic"
        );
    }

    /// The PM's own session carries no Issue number and must not be joined to
    /// any row.
    #[test]
    fn a_session_without_an_issue_number_is_ignored() {
        let inbox = vec![mismatch_row(
            4777,
            crate::MonitorInboxState::Launched,
            Some("project-x::agent-1343"),
        )];

        let report = session_row_mismatch(&inbox, &[mismatch_session(None)]);

        assert_eq!(
            report["active_row_without_session"][0]["issue_number"], 4777,
            "a PM session must not count as the Issue's window"
        );
    }

    use std::{
        fs::File,
        path::Path,
        time::{Duration, SystemTime},
    };

    #[cfg(unix)]
    use std::{
        io::{BufRead, Write},
        os::unix::net::UnixListener,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
    };

    use gwt_core::test_support::ScopedGwtHome;
    use gwt_github::client::{CommentId, CommentSnapshot, IssueSnapshot, IssueState, UpdatedAt};
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn issue_monitor_switch_ack_missing_or_foreign_session_preserves_prefs() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&path, &crate::IssueMonitorPrefs::default()).unwrap();
        let before = fs::read(&path).unwrap();
        let mut env = crate::cli::TestEnv::new(repo);
        for caller in [None, Some("foreign-session")] {
            let _session = match caller {
                Some(id) => gwt_core::test_support::ScopedEnvOverride::set(
                    gwt_agent::GWT_SESSION_ID_ENV,
                    id,
                ),
                None => {
                    gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV)
                }
            };
            let super::super::CliCommand::Issue(command) = super::super::json_envelope::parse_operation("issue.monitor.switch.ack", &serde_json::json!({"operation_id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "head":"a".repeat(40), "work_id":"work", "board_entry_id":"board"})).expect("typed self ACK") else { panic!("Issue command") };
            assert!(run(&mut env, command, &mut String::new()).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }

    fn switch_ack_stop_fixture() -> crate::issue_monitor::IssueMonitorRuntimeStopRequest {
        serde_json::from_value(serde_json::json!({
            "issue_number":41,"window_id":"window","session_id":"source","host_pid":1,"host_started_at":2,"runtime_incarnation":3,"child_pid":4,"child_started_at":5,"requested_at":"2026-10-25T00:00:00Z",
            "execution_identity":{"session_id":"source","worktree_path":"/repo","branch":"issue-41","agent_id":{"type":"Codex"},"linked_issue_number":41,"execution_binding":{"schema_version":1,"session_id":"source","repo_hash":"repo","owner_kind":"issue","owner_number":41,"identity":{"generation_id":"generation","binding_id":"binding","ledger_head_hash":"ledger"},"capability_generation":1}}
        })).unwrap()
    }

    #[test]
    fn issue_monitor_switch_ack_host_proof_requires_exact_source_and_generation() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let path = tmp.path().join("monitor.json");
        crate::save_issue_monitor_prefs(&path, &crate::IssueMonitorPrefs::default()).unwrap();
        let before = fs::read(&path).unwrap();
        let stop = switch_ack_stop_fixture();
        let request = super::super::host_contract::request_for("issue.monitor.switch.ack");
        let receipt = crate::describe_authenticated_host_contract(
            &request,
            &stop.session_id,
            "host-instance",
            stop.execution_identity
                .execution_binding
                .capability_generation,
        )
        .unwrap();
        let mut foreign = receipt.clone();
        foreign.session_id = "foreign".into();
        let mut stale = receipt.clone();
        stale.capability_generation += 1;
        for probe in [
            super::super::host_contract::HostContractProbe::Unreachable {
                detail: "missing proof".into(),
            },
            super::super::host_contract::HostContractProbe::Answered(Box::new(foreign)),
            super::super::host_contract::HostContractProbe::Answered(Box::new(stale)),
        ] {
            let result = crate::try_mutate_issue_monitor_prefs(&path, |_| {
                verify_switch_ack_host_proof(probe, &request, &stop.execution_identity)
            });
            assert!(
                result.is_err(),
                "missing, foreign or stale Host proof cannot acknowledge a checkpoint"
            );
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        verify_switch_ack_host_proof(
            super::super::host_contract::HostContractProbe::Answered(Box::new(receipt)),
            &request,
            &stop.execution_identity,
        )
        .unwrap();
    }

    #[test]
    fn issue_monitor_switch_ack_foreign_binding_preserves_captured_intent() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let path = tmp.path().join("monitor.json");
        let stop = switch_ack_stop_fixture();
        let intent: crate::issue_monitor::AgentSwitchIntent = serde_json::from_value(serde_json::json!({
            "request":{"operation_id":"operation","member_id":"member","expected_roster_revision":1,"target_issue_number":42},
            "source":{"assignment":{"reservation_id":"reservation","session_id":"source","issue_number":41,"delivery_id":"delivery","host_id":"host","host_pid":1,"host_started_at":2},"window_id":"window","claim_id":"claim","confirmation":{"window_id":"window","claim_id":"claim","delivery_id":"delivery","confirmed_at":"2026-10-25T00:00:00Z"}},
            "stage":"checkpointing","runtime_stop":stop
        })).unwrap();
        let mut prefs = crate::IssueMonitorPrefs::default();
        prefs
            .agent_switch_intents
            .insert("operation".into(), intent);
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        let before = fs::read(&path).unwrap();
        let mut foreign = stop.execution_identity.clone();
        foreign.execution_binding.capability_generation += 1;
        let result = crate::try_mutate_issue_monitor_prefs(&path, |latest| {
            switch_ack_runtime_for_caller(latest, "operation", &foreign)
        });
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("exact source Session"));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            switch_ack_runtime_for_caller(&prefs, "operation", &stop.execution_identity).unwrap(),
            stop
        );
        let mut replaced = stop.clone();
        replaced.runtime_incarnation += 1;
        for observed in [None, Some(&replaced)] {
            let result = crate::try_mutate_issue_monitor_prefs(&path, |_| {
                verify_switch_ack_runtime(&stop, observed)
            });
            assert!(
                result.is_err(),
                "missing or replaced runtime cannot acknowledge the captured child"
            );
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        verify_switch_ack_runtime(&stop, Some(&stop)).unwrap();
    }

    fn s(value: &str) -> String {
        value.to_string()
    }

    #[cfg(unix)]
    #[test]
    fn monitor_review_verdict_defers_until_required_ci_is_terminal() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        let bin = tmp.path().join("bin");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&bin).unwrap();
        gwt_core::test_support::write_executable_script(
            &bin.join("gh"),
            "#!/bin/sh\ncase \"$*\" in\n  *'pr view'*) cat pr.json ;;\n  *'api '*) cat protection.json ;;\n  *) exit 1 ;;\nesac\n",
        )
        .unwrap();
        let mut paths = vec![bin];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(paths).unwrap(),
        );
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.begin_review(42, 99, "abc123");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let prefs_before = fs::read(&prefs_path).unwrap();
        fs::write(
            repo.join("protection.json"),
            r#"{"required_status_checks":{"contexts":["build","test"]},"allow_force_pushes":{"enabled":false}}"#,
        )
        .unwrap();
        let complete =
            serde_json::json!({"name":"build","status":"COMPLETED","conclusion":"SUCCESS"});
        let failed =
            serde_json::json!({"name":"build","status":"COMPLETED","conclusion":"FAILURE"});
        let pending = serde_json::json!({"name":"test","status":"IN_PROGRESS"});
        let test_pass =
            serde_json::json!({"name":"test","status":"COMPLETED","conclusion":"SUCCESS"});
        let optional = serde_json::json!({"name":"optional","status":"IN_PROGRESS"});
        for (state, head, rollup, deferred) in [
            (
                "OPEN",
                "abc123",
                serde_json::json!([complete, {"context":"build","state":"PENDING"}, test_pass]),
                true,
            ),
            (
                "OPEN",
                "abc123",
                serde_json::json!([complete, pending]),
                true,
            ),
            ("OPEN", "abc123", serde_json::json!([failed, pending]), true),
            ("OPEN", "abc123", serde_json::json!([complete]), true),
            ("OPEN", "abc123", serde_json::json!(null), true),
            (
                "OPEN",
                "new-head",
                serde_json::json!([complete, test_pass]),
                false,
            ),
            (
                "CLOSED",
                "abc123",
                serde_json::json!([complete, test_pass]),
                false,
            ),
            (
                "OPEN",
                "abc123",
                serde_json::json!([complete, test_pass, optional]),
                false,
            ),
            (
                "MERGED",
                "abc123",
                serde_json::json!([complete, test_pass]),
                false,
            ),
            (
                "OPEN",
                "abc123",
                serde_json::json!([failed, test_pass]),
                false,
            ),
        ] {
            fs::write(
                repo.join("pr.json"),
                serde_json::json!({
                    "number":99,"headRefOid":head,"baseRefName":"develop",
                    "state":state,"statusCheckRollup":rollup
                })
                .to_string(),
            )
            .unwrap();
            let mut env = crate::cli::TestEnv::new(repo.clone());
            let mut out = String::new();
            let code =
                run_monitor_review_verdict(&mut env, 42, "abc123", "raw verdict", None, &mut out);
            if deferred {
                assert_eq!(code, 0, "nonterminal wait: {out}");
                assert!(out.contains("\"status\":\"deferred\""), "{out}");
                assert!(out.contains("re-evaluate"), "{out}");
                assert!(!out.contains("publish failed"), "must not publish: {out}");
            } else {
                // No daemon exists in this isolated project: reaching its
                // ordinary transport error proves terminal CI allows publish.
                assert_eq!(code, 1, "{out}");
                assert!(out.contains("review verdict publish failed"), "{out}");
            }
            assert_eq!(fs::read(&prefs_path).unwrap(), prefs_before);
        }
        for (file, contents) in [
            ("protection.json", Some("not JSON")),
            ("protection.json", Some("{}")),
            ("pr.json", Some("not JSON")),
            ("pr.json", None),
        ] {
            match contents {
                Some(contents) => fs::write(repo.join(file), contents).unwrap(),
                None => fs::remove_file(repo.join(file)).unwrap(),
            }
            let mut env = crate::cli::TestEnv::new(repo.clone());
            let mut out = String::new();
            assert_eq!(
                run_monitor_review_verdict(&mut env, 42, "abc123", "raw verdict", None, &mut out),
                0
            );
            assert!(out.contains("\"status\":\"deferred\""), "{out}");
            assert!(!out.contains("publish failed"), "must not publish: {out}");
            assert_eq!(fs::read(&prefs_path).unwrap(), prefs_before);
        }
        monitor.begin_review(42, 100, "new-head");
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let superseded = fs::read(&prefs_path).unwrap();
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        assert_eq!(
            run_monitor_review_verdict(&mut env, 42, "abc123", "raw verdict", None, &mut out),
            0
        );
        assert!(out.contains("\"status\":\"obsolete\""), "{out}");
        assert_eq!(fs::read(&prefs_path).unwrap(), superseded);
        crate::save_issue_monitor_prefs(&prefs_path, &crate::IssueMonitorPrefs::default()).unwrap();
        let removed = fs::read(&prefs_path).unwrap();
        out.clear();
        assert_eq!(
            run_monitor_review_verdict(&mut env, 42, "abc123", "raw verdict", None, &mut out),
            0
        );
        assert!(out.contains("\"status\":\"obsolete\""), "{out}");
        assert_eq!(fs::read(&prefs_path).unwrap(), removed);
    }

    /// Issue #3683 (AC-3): the claim-block probe reads the exact wire format
    /// the daemon status projection serves, so the state match must survive
    /// the snake_case serialization of `MonitorInboxState`.
    #[test]
    fn agent_status_probe_matches_only_the_blocked_by_claim_row() {
        let status: crate::IssueMonitorAgentStatus = serde_json::from_value(serde_json::json!({
            "queue": [7],
            "active_launches": [],
            "max_active": 1,
            "enabled": true,
            "autonomous_mode": false,
            "has_launch_profile": false,
            "inbox": [
                {"issue_number": 7, "state": "queued"},
                {"issue_number": 42, "state": "blocked_by_claim",
                 "blocked_by_owner": "AkioJinsenji:9720"},
            ],
        }))
        .expect("projection wire format deserializes");

        assert_eq!(status.gui_status, None);
        assert!(agent_status_blocked_by_claim(&status, 42).is_some());
        assert!(agent_status_blocked_by_claim(&status, 7).is_none());
        assert!(agent_status_blocked_by_claim(&status, 99).is_none());
    }

    /// Issue #3992 AC-5 / AC-7: the stranded-row probe reads the same wire
    /// format, and matches both reported shapes — the window unbound by a
    /// settled delivery (#4086) and the window id retained after the launch
    /// stopped being tracked (#3864). Issue #4383 also nominates an occupied
    /// slot, whose window must separately be proven absent before release.
    #[test]
    fn agent_status_probe_matches_launched_recovery_candidates_including_occupied_slots() {
        let status: crate::IssueMonitorAgentStatus = serde_json::from_value(serde_json::json!({
            "queue": [],
            "active_launches": [4133],
            "max_active": 3,
            "enabled": true,
            "autonomous_mode": true,
            "has_launch_profile": true,
            "inbox": [
                {"issue_number": 4086, "state": "launched"},
                {"issue_number": 3864, "state": "launched",
                 "launched_window_id": "project-a::agent-65"},
                {"issue_number": 4133, "state": "launched",
                 "launched_window_id": "project-a::agent-7"},
                {"issue_number": 7, "state": "queued"},
            ],
        }))
        .expect("projection wire format deserializes");

        assert!(
            agent_status_has_launched_row(&status, 4086),
            "the settled-delivery shape has no recovery path"
        );
        assert!(
            agent_status_has_launched_row(&status, 3864),
            "so does the same row with a stale window id left on it"
        );
        assert!(
            agent_status_has_launched_row(&status, 4133),
            "an active slot alone does not prove its window exists"
        );
        assert!(!agent_status_has_launched_row(&status, 7));
        assert!(!agent_status_has_launched_row(&status, 99));
    }

    /// Issue #3992 AC-3: a refusal has to carry the identity it disagreed with,
    /// or the PM cannot build the request that would succeed.
    #[test]
    fn a_refused_stop_reports_the_live_launch_identity() {
        let refusal = issue_monitor_stop_refusal(
            3950,
            crate::IssueMonitorStopMismatch::ClaimMismatch,
            &crate::IssueMonitorLaunchIdentity {
                active: true,
                claim_id: Some("gwt-auto-improve:live".to_string()),
                delivery_id: None,
                window_id: Some("project-a::agent-37".to_string()),
            },
        );

        assert_eq!(refusal["status"], "refused");
        assert_eq!(refusal["mismatch"], "claim_mismatch");
        assert_eq!(refusal["live_launch"]["active"], true);
        assert_eq!(
            refusal["live_launch"]["claim_id"], "gwt-auto-improve:live",
            "AC-3: the current claim holder must be readable from the refusal"
        );
        assert_eq!(refusal["live_launch"]["window_id"], "project-a::agent-37");
        assert!(refusal["detail"]
            .as_str()
            .expect("detail text")
            .contains("claim_id"));

        let unknown = issue_monitor_stop_refusal(
            4383,
            crate::IssueMonitorStopMismatch::UnknownIssue,
            &crate::IssueMonitorLaunchIdentity::default(),
        );
        assert_eq!(unknown["mismatch"], "unknown_issue");
        assert!(unknown["detail"]
            .as_str()
            .unwrap()
            .contains("issue.monitor.requeue"));
    }

    /// Issue #4594 AC-5: a run recorded before #4566 carries no `outcome`
    /// key, and `candidates: 0` alone cannot say whether the sweep found
    /// nothing or never got a worktree list. The status names the outcome for
    /// every record it publishes, old and new, so the reader never has to
    /// re-derive it from `error`.
    #[test]
    fn build_artifact_gc_status_names_the_outcome_of_a_legacy_record() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let record_path = crate::worktree::gc::record_path(&repo);
        std::fs::create_dir_all(record_path.parent().expect("record dir")).expect("record dir");
        std::fs::write(
            &record_path,
            concat!(
                r#"{"started_at":"s","finished_at":"f","trigger":"disk space low","#,
                r#""base":"develop","candidates":0,"reclaimable_bytes":0,"#,
                r#""reclaimed_bytes":0,"error":"git worktree list failed"}"#,
                "\n"
            ),
        )
        .expect("seed record");
        let record = last_build_artifact_gc_record(&repo).expect("record");
        assert_eq!(
            record.recorded_outcome,
            Some(crate::worktree::gc::BuildArtifactGcOutcome::EnumerationFailed)
        );
        let json = serde_json::to_value(&record).expect("serialize");
        assert_eq!(json["outcome"], "enumeration_failed", "{json}");
    }

    /// Issue #3992 AC-5 / AC-7: the operator release goes through the same
    /// fail-closed gate as every other recovery, so a row a launch still owns
    /// is refused rather than stranded.
    #[test]
    fn releasing_a_stranded_launch_refuses_a_row_a_launch_still_owns() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 4086,
                    window_id: "project-a::agent-7".to_string(),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let before = std::fs::read(&prefs_path).expect("prefs bytes");
        let mut out = String::new();

        let code = run_monitor_release_stranded_launch(
            &prefs_path,
            &repo,
            4086,
            "operator recovery",
            "2026-09-09T04:57:00Z",
            None,
            &mut out,
        )
        .expect("release runs");

        assert_eq!(code, 1, "{out}");
        assert!(out.contains("launch_live"), "{out}");
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs bytes"),
            before,
            "a refused release must be zero-mutation"
        );
    }

    #[test]
    fn issue_5876_requeue_recovers_an_exited_completed_projection_without_a_launch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let _session_env = [
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
            gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            ),
        ];
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        crate::issue_monitor_worker::tests::completed_child_exit_fixture(&repo);
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&prefs_path, &crate::IssueMonitorPrefs::default()).unwrap();
        let monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::IssueMonitorPrefs::default(),
        );
        assert!(matches!(
            monitor.launch_identity(42),
            crate::IssueMonitorLaunchIdentity {
                active: false,
                window_id: None,
                ..
            }
        ));
        let mut projection = monitor.agent_status_at("2026-09-07T04:00:01Z");
        projection.active_launches = vec![42];
        let mut out = String::new();
        let code = run_monitor_release_stranded_launch(
            &prefs_path,
            &repo,
            42,
            "completed child recovery",
            "2026-09-07T04:00:01Z",
            Some(&projection),
            &mut out,
        )
        .unwrap();
        assert_eq!(
            code, 0,
            "stop has no launch to revoke, so exact exited runtime must permit requeue: {out}"
        );
        let response: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(response["status"], "requeued");
        assert_eq!(response["released_hold"], "stranded_launch");
    }

    /// Issue #3992 AC-5 / AC-7: and the row nothing owns is published as a
    /// release the driver adopts on its next prefs rebase.
    #[test]
    fn releasing_a_stranded_launch_publishes_an_operator_release() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let mut out = String::new();

        let code = run_monitor_release_stranded_launch(
            &prefs_path,
            &repo,
            4086,
            "operator recovery",
            "2026-09-09T04:57:00Z",
            None,
            &mut out,
        )
        .expect("release runs");

        assert_eq!(code, 0, "{out}");
        let response: serde_json::Value =
            serde_json::from_str(out.trim()).expect("release response is JSON");
        assert_eq!(response["status"], "requeued");
        assert_eq!(response["released_hold"], "stranded_launch");
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("reload prefs");
        assert_eq!(
            persisted
                .terminal_queues
                .get(&crate::process::current_hostname())
                .map(|queue| queue
                    .entries
                    .iter()
                    .map(|entry| entry.number)
                    .collect::<Vec<_>>())
                .unwrap_or_default(),
            vec![4086]
        );
        assert_eq!(
            persisted
                .released_failures
                .iter()
                .map(|release| release.issue_number)
                .collect::<Vec<_>>(),
            vec![4086],
            "the release must be published so the driving process converges on it"
        );
    }

    fn set_modified(path: &Path, modified: SystemTime) {
        File::options()
            .write(true)
            .open(path)
            .expect("open cache receipt")
            .set_modified(modified)
            .expect("set cache receipt mtime");
    }

    fn stale_time() -> SystemTime {
        SystemTime::now() - crate::issue_cache::ISSUE_CACHE_TTL - Duration::from_secs(1)
    }

    fn write_issue_validation_receipt(
        cache_root: &Path,
        snapshot: &IssueSnapshot,
        validated_at: &str,
    ) -> String {
        let cache = Cache::new(cache_root.to_path_buf());
        assert!(cache
            .renew_validation_receipt_if_current(snapshot)
            .expect("publish validation receipt")
            .renewed());
        let path = cache.validation_receipt_path(snapshot.number);
        let mut receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read validation receipt"))
                .expect("parse validation receipt");
        let generation = receipt["generation"]
            .as_str()
            .expect("validation generation")
            .to_string();
        receipt["validated_at"] = serde_json::Value::String(validated_at.to_string());
        fs::write(
            path,
            serde_json::to_vec_pretty(&receipt).expect("serialize validation receipt"),
        )
        .expect("write validation receipt");
        generation
    }

    #[test]
    fn parse_linked_pr_nodes_tracks_will_close_target() {
        // codex #3226/#3227 review: the completion probe must distinguish PRs
        // that CLOSE the issue from mere cross-references. Measured reality:
        // in gwt's develop-based flow GitHub reports willCloseTarget=false for
        // every PR (auto-close only applies to the default branch), so the
        // closing INTENT must also be derived from closing keywords in the PR
        // body (`Closes #N` — the gwt PR-body contract).
        let value = serde_json::json!({"data":{"repository":{"issue":{"timelineItems":{"nodes":[
            {"__typename":"CrossReferencedEvent","willCloseTarget":true,
             "source":{"__typename":"PullRequest","number":10,"title":"closes it","state":"MERGED","url":"u10","body":"","mergedAt":"2026-08-10T00:00:00Z"}},
            {"__typename":"CrossReferencedEvent","willCloseTarget":false,
             "source":{"__typename":"PullRequest","number":11,"title":"refs only","state":"MERGED","url":"u11","body":"Related to #42 (no closing keyword)"}},
            {"__typename":"ConnectedEvent",
             "subject":{"__typename":"PullRequest","number":12,"title":"manually linked","state":"OPEN","url":"u12","body":""}},
            {"__typename":"CrossReferencedEvent","willCloseTarget":false,
             "source":{"__typename":"PullRequest","number":13,"title":"develop-based fix","state":"MERGED","url":"u13",
                       "body":"## Closing Issues\n\nCloses #42"}},
            {"__typename":"CrossReferencedEvent","willCloseTarget":false,
             "source":{"__typename":"PullRequest","number":14,"title":"closes another","state":"MERGED","url":"u14",
                       "body":"Fixes #43"}}
        ]}}}}});
        let prs = parse_linked_pr_nodes(&value, 42);
        let get = |n: u64| prs.iter().find(|pr| pr.number == n).expect("pr");
        assert!(get(10).will_close_target, "GraphQL willCloseTarget");
        assert_eq!(get(10).merged_at.as_deref(), Some("2026-08-10T00:00:00Z"));
        assert!(!get(11).will_close_target, "plain reference must NOT close");
        assert!(
            get(12).will_close_target,
            "manually connected PR closes on merge"
        );
        assert!(
            get(13).will_close_target,
            "body closing keyword for THIS issue counts (develop-based flow)"
        );
        assert!(
            !get(14).will_close_target,
            "closing keyword for a DIFFERENT issue does not count"
        );
    }

    #[test]
    fn body_closes_issue_requires_word_boundaries() {
        // codex/coderabbit #3228 review: `find(keyword)` matched substrings
        // inside longer words, so `prefix #42` (fix), `disclosed #42` /
        // `enclosed #42` (closed), `hotfix #42` (fix) all counted as closing.
        for negative in [
            "prefix #42",
            "hotfix #42",
            "disclosed #42",
            "enclosed #42",
            "unfixed #42",
        ] {
            assert!(
                !body_closes_issue(negative, 42),
                "substring keyword must not close: {negative}"
            );
        }
        for positive in [
            "Closes #42",
            "fixes #42",
            "Fixed: #42",
            "resolve #42",
            "- Fix #42 in the parser",
        ] {
            assert!(
                body_closes_issue(positive, 42),
                "standalone keyword closes: {positive}"
            );
        }
        // Trailing-digit boundary is preserved.
        assert!(!body_closes_issue("Closes #421", 42));
    }

    #[test]
    fn parse_linked_pr_nodes_or_merges_duplicate_pr_flags() {
        // The same PR seen first as a plain reference and later as a closing
        // link must keep will_close_target=true.
        let value = serde_json::json!({"data":{"repository":{"issue":{"timelineItems":{"nodes":[
            {"__typename":"CrossReferencedEvent","willCloseTarget":false,
             "source":{"__typename":"PullRequest","number":10,"title":"t","state":"MERGED","url":"u"}},
            {"__typename":"CrossReferencedEvent","willCloseTarget":true,
             "source":{"__typename":"PullRequest","number":10,"title":"t","state":"MERGED","url":"u"}}
        ]}}}}});
        let prs = parse_linked_pr_nodes(&value, 42);
        assert_eq!(prs.len(), 1);
        assert!(
            prs[0].will_close_target,
            "closing flag OR-merges across events"
        );
    }

    #[test]
    fn issue_family_parse_directly_handles_view() {
        let cmd = parse(&[s("view"), s("42")]).expect("parse issue family command");
        assert_eq!(
            cmd,
            IssueCommand::View {
                number: 42,
                refresh: false,
            }
        );
    }

    #[test]
    fn issue_spec_submodule_parse_directly_handles_list() {
        let args = [s("list"), s("--phase"), s("draft")];
        let refs = args.iter().collect::<Vec<_>>();
        assert!(crate::cli::issue_spec::parse(&refs).is_err());
    }

    #[test]
    fn issue_family_run_directly_renders_cached_issue() {
        let tmp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let snapshot = IssueSnapshot {
            author_login: None,
            number: IssueNumber(42),
            title: "Issue family direct run".to_string(),
            body: "body".to_string(),
            labels: vec!["bug".to_string()],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-04-12T00:00:00Z"),
            comments: vec![],
        };
        gwt_github::Cache::new(tmp.path().to_path_buf())
            .write_snapshot(&snapshot)
            .expect("write cache");
        write_issue_validation_receipt(
            tmp.path(),
            &snapshot,
            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        );

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::View {
                number: 42,
                refresh: false,
            },
            &mut out,
        )
        .expect("run issue family");

        assert_eq!(code, 0);
        assert!(out.starts_with("Issue #42 [OPEN] Issue family direct run"));
    }

    fn seeded_edit_env(labels: &[&str]) -> (TempDir, crate::cli::TestEnv) {
        let tmp = TempDir::new().expect("tempdir");
        let env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.client.seed(IssueSnapshot {
            author_login: None,
            number: IssueNumber(7),
            title: "Original title".to_string(),
            body: "Original body".to_string(),
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"),
            comments: vec![],
        });
        (tmp, env)
    }

    #[test]
    fn issue_7536_verification_declaration_persists_condition_and_verifier() {
        let (tmp, mut env) = seeded_edit_env(&["bug"]);
        let _home = ScopedGwtHome::set(tmp.path().join("gwt-home"));
        init_monitor_test_repository(tmp.path(), "https://github.com/example/repo.git");
        env.cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(tmp.path());
        let mut snapshot = fetched(&env, 7);
        snapshot.author_login = Some("akiojin".into());
        snapshot.body = "## Acceptance Criteria\n- [x] AC-1: implement\n- [ ] AC-2: verify released main [main-verification]\n".into();
        env.client.seed(snapshot.clone());
        Cache::new(env.cache_root())
            .write_snapshot(&snapshot)
            .unwrap();
        let candidate =
            crate::issue_monitor_worker::load_cached_issue_monitor_candidate(&env.cache_root(), 7)
                .unwrap();
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.set_autonomous_mode(true);
        crate::issue_monitor_worker::bind_issue_monitor_source_repository(&mut monitor, tmp.path());
        monitor.record_candidate(candidate.clone());
        monitor.record_merged_issue_settlement(
            7,
            9,
            Some("abc123".into()),
            crate::MergedIssueSettlementAction::AwaitVerification {
                unmet: vec!["AC-2".into()],
            },
            "2026-11-17T00:00:00Z",
        );
        let before = monitor.prefs();
        let path = crate::issue_monitor_prefs_path_for_repo_path(tmp.path());
        crate::save_issue_monitor_prefs(&path, &before).unwrap();

        let input = serde_json::json!({"schema_version": 1,
            "operation": "issue.monitor.verification.declare",
            "params": {"number": 7, "criteria": [{"id": "AC-2", "verifier": "PM on release host"}]}});
        let foreign = TempDir::new().unwrap();
        init_monitor_test_repository(foreign.path(), "https://github.com/example/foreign.git");
        let foreign_prefs = crate::issue_monitor_prefs_path_for_repo_path(foreign.path());
        crate::save_issue_monitor_prefs(&foreign_prefs, &before).unwrap();
        let mut foreign_input = input.clone();
        foreign_input["params"]["project_root"] = serde_json::json!(foreign.path());
        let calls_before = env.client.call_log();
        let caller_before = fs::read(&path).unwrap();
        let foreign_before = fs::read(&foreign_prefs).unwrap();
        assert_eq!(
            crate::cli::dispatch_json_input(&mut env, "gwtd", &foreign_input.to_string()),
            1
        );
        assert_eq!(
            env.client.call_log(),
            calls_before,
            "foreign scope must refuse before fetching"
        );
        assert_eq!(fs::read(&path).unwrap(), caller_before);
        assert_eq!(fs::read(&foreign_prefs).unwrap(), foreign_before);
        assert_eq!(
            crate::cli::dispatch_json_input(&mut env, "gwtd", &input.to_string()),
            0,
            "{}",
            String::from_utf8_lossy(&env.stderr)
        );
        let worktree = tmp.path().join("linked-worktree");
        let worktree_git = tmp.path().join(".git/worktrees/verification");
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(&worktree_git).unwrap();
        fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", worktree_git.display()),
        )
        .unwrap();
        fs::write(worktree_git.join("commondir"), "../..\n").unwrap();
        fs::write(worktree_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let same_repo_targets = std::iter::once(worktree);
        #[cfg(unix)]
        let same_repo_targets = same_repo_targets.chain({
            let alias = tmp.path().join("repository-alias");
            std::os::unix::fs::symlink(tmp.path(), &alias).unwrap();
            std::iter::once(alias)
        });
        for target in same_repo_targets {
            let mut scoped_input = input.clone();
            scoped_input["params"]["project_root"] = serde_json::json!(target);
            assert_eq!(
                crate::cli::dispatch_json_input(&mut env, "gwtd", &scoped_input.to_string()),
                0,
                "a worktree or symlink of the caller repository remains a valid scope"
            );
        }
        let prefs = crate::load_issue_monitor_prefs(&path).unwrap();
        let mut restored =
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        crate::issue_monitor_worker::bind_issue_monitor_source_repository(
            &mut restored,
            tmp.path(),
        );
        restored.record_candidate(candidate);
        restored.rebase_daemon_driver_prefs(&before);
        let status = serde_json::to_value(restored.agent_status()).unwrap();
        let declaration = &status["inbox"][0]["verification_declaration"];
        assert_eq!(declaration["criteria"][0]["id"], "AC-2");
        assert_eq!(
            declaration["criteria"][0]["text"],
            "verify released main [main-verification]"
        );
        assert_eq!(declaration["criteria"][0]["verifier"], "PM on release host");
        assert!(gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
            declaration["declared_at"].as_str().unwrap()
        )
        .is_ok());
        assert_eq!(status["inbox"][0]["state"], "awaiting_verification");
        assert_eq!(status["occupied_slot_count"], 0);
        snapshot
            .body
            .push_str("- [ ] AC-3: implement another fix\n");
        env.client.seed(snapshot);
        let before_refusal = fs::read(&path).unwrap();
        assert_eq!(
            crate::cli::dispatch_json_input(&mut env, "gwtd", &input.to_string()),
            1
        );
        assert_eq!(fs::read(&path).unwrap(), before_refusal);
        assert!(matches!(
            restored.requeue_failed_issue(7, "release available", "2026-11-18T00:00:00Z"),
            crate::IssueMonitorRequeueOutcome::Requeued { .. }
        ));
        assert_eq!(
            restored.inbox_item(7).unwrap().state,
            crate::MonitorInboxState::Queued
        );
    }

    #[test]
    fn issue_comment_from_file_refreshes_cache_after_success() {
        let (tmp, mut env) = seeded_edit_env(&[]);
        let _home = ScopedGwtHome::set(tmp.path().join("gwt-home"));
        let file = "comment.md".to_string();
        env.files.insert(file.clone(), "evidence".into());
        super::super::operation_warnings::take();
        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::Comment { number: 7, file },
                &mut out
            )
            .unwrap(),
            0
        );
        let comments = env.client.comments(IssueNumber(7));
        assert_eq!(comments.len(), 1);
        assert_eq!(out, format!("created comment {} on #7\n", comments[0].id.0));
        assert_eq!(
            Cache::new(env.cache_root())
                .load_entry(IssueNumber(7))
                .unwrap()
                .snapshot
                .comments,
            comments
        );
        assert!(super::super::operation_warnings::take().is_empty());
    }

    fn fetched(env: &crate::cli::TestEnv, number: u64) -> IssueSnapshot {
        match env
            .client
            .fetch(IssueNumber(number), None)
            .expect("fresh fetch")
        {
            gwt_github::client::FetchResult::Updated(snapshot) => snapshot,
            gwt_github::client::FetchResult::NotModified => panic!("fresh fetch should update"),
        }
    }

    fn edit_body(number: u64, body: &str) -> IssueCommand {
        IssueCommand::Edit {
            number,
            title: None,
            body: Some(body.to_string()),
            labels: None,
        }
    }

    /// Issue #5080 AC-3: the actual mutation readback and status scanner must
    /// agree even when no terminal queue membership was written.
    #[test]
    fn queue_label_inbox_coverage_label_scan_status_integration() {
        let isolation = TempDir::new().expect("isolated home");
        let _home = ScopedGwtHome::set(isolation.path().join("home"));
        let (_repo, mut env) = seeded_edit_env(&["bug"]);
        init_monitor_test_repository(env.repo_path(), "https://github.com/example/repo.git");
        env.cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&env.repo_path);
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Label {
                number: 7,
                action: IssueLabelAction::Add,
                labels: vec!["gwt-queued".to_string()],
                confirm_queue: true,
                confirm_auto_merge: false,
            },
            &mut out,
        )
        .expect("label mutation");
        assert_eq!(code, 0);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap()["changed"],
            true
        );
        // Offline status takes the shared scan path over the canonical cache.
        out.clear();
        run_monitor_status(&env, None, &mut out).expect("status after scan");
        let status: serde_json::Value = serde_json::from_str(&out).unwrap();
        let row = status["inbox"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["issue_number"] == 7)
            .expect("labelled state row");
        assert_eq!(row["state"], "skipped");
        assert_eq!(
            row["exclusion_reason"],
            "not selected in this terminal queue"
        );
        assert_eq!(status["inbox_coverage"]["github_target_count"], 1);
        assert_eq!(
            status["inbox_coverage"]["missing_issue_numbers"],
            serde_json::json!([])
        );
        assert_eq!(status["inbox_coverage"]["source"], "cache");
        assert!(status["queue"].as_array().unwrap().is_empty());
    }

    /// Issue #3865 AC-2: title / body / labels are each optional and only the
    /// supplied fields change; the local cache reflects the write.
    #[test]
    fn issue_edit_updates_only_the_supplied_fields() {
        let (_tmp, mut env) = seeded_edit_env(&["bug"]);

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Edit {
                number: 7,
                title: Some("Renamed title".to_string()),
                body: None,
                labels: None,
            },
            &mut out,
        )
        .expect("title-only edit");
        assert_eq!(code, 0, "{out}");
        let snapshot = fetched(&env, 7);
        assert_eq!(snapshot.title, "Renamed title");
        assert_eq!(snapshot.body, "Original body");
        assert_eq!(snapshot.labels, vec!["bug"]);

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Edit {
                number: 7,
                title: None,
                body: Some("Corrected body".to_string()),
                labels: Some(vec!["bug".to_string(), "enhancement".to_string()]),
            },
            &mut out,
        )
        .expect("body+labels edit");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("updated issue #7"), "{out}");
        let snapshot = fetched(&env, 7);
        assert_eq!(snapshot.title, "Renamed title");
        assert_eq!(snapshot.body, "Corrected body");
        assert_eq!(snapshot.labels, vec!["bug", "enhancement"]);
        // Both fields travel in one remote request; no single-field patch
        // is issued, so a failure cannot leave the Issue half-applied.
        let mutations: Vec<String> = env
            .client
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("patch_") || call.starts_with("set_labels"))
            .collect();
        assert_eq!(
            mutations,
            vec!["patch_issue_fields:#7".to_string(); 2],
            "one combined patch per edit"
        );

        let cached = Cache::new(env.cache_root())
            .load_entry(IssueNumber(7))
            .expect("cache entry after edit");
        assert_eq!(cached.snapshot.body, "Corrected body");
        assert_eq!(cached.snapshot.title, "Renamed title");
    }

    /// Issue #3865 AC-3: a SPEC body is section-managed, so the plain
    /// editor refuses it, writes nothing, and points at `issue.spec.edit`.
    #[test]
    fn issue_edit_refuses_body_updates_on_gwt_spec_issues() {
        let (_tmp, mut env) = seeded_edit_env(&[]);
        let body="<!-- gwt-spec id=7 version=1 -->\n<!-- sections: spec=body -->\n<!-- artifact:spec BEGIN -->\nOriginal body\n<!-- artifact:spec END -->";
        let mut original = fetched(&env, 7);
        original.body = body.into();
        env.client.seed(original);
        let mut out = String::new();
        let code = run(&mut env, edit_body(7, "rewritten"), &mut out).expect("refusal is a result");
        assert_eq!(code, 1, "{out}");
        let refusal: serde_json::Value = serde_json::from_str(out.trim()).expect("refusal JSON");
        assert_eq!(refusal["status"], "refused");
        let reason = refusal["reason"].as_str().expect("reason");
        assert!(reason.contains("section-managed"), "{reason}");
        assert!(reason.contains("issue.spec.edit"), "{reason}");
        assert_eq!(fetched(&env, 7).body, body);
        assert!(
            !env.client
                .call_log()
                .iter()
                .any(|call| call.starts_with("patch_body")),
            "refusal must not reach the API"
        );

        // Title and labels are not section-managed: they stay editable.
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Edit {
                number: 7,
                title: Some("Renamed spec".to_string()),
                body: None,
                labels: None,
            },
            &mut out,
        )
        .expect("title edit on spec");
        assert_eq!(code, 0, "{out}");
        assert_eq!(fetched(&env, 7).title, "Renamed spec");
    }

    /// Issue #4392: a SPEC body whose sections index cannot be parsed is
    /// refused by issue.spec.edit, so issue.edit must accept the body repair.
    #[test]
    fn issue_edit_repairs_gwt_spec_body_with_unparseable_index() {
        let (_tmp, mut env) = seeded_edit_env(&["design"]);
        env.client
            .patch_body(
                IssueNumber(7),
                "<!-- gwt-spec id=7 version=1 -->\n<!-- sections: {} -->\n",
            )
            .expect("seed malformed body");

        let mut out = String::new();
        let code = run(&mut env, edit_body(7, "Repaired body"), &mut out).expect("body repair");

        assert_eq!(code, 0, "{out}");
        assert_eq!(fetched(&env, 7).body, "Repaired body");
    }

    fn tetsuya_writer() -> crate::session_launch::GithubWriter {
        crate::session_launch::GithubWriter {
            name: "テツヤ".to_string(),
            detail: "Grok Build".to_string(),
            role: crate::session_launch::GithubWriterRole::Agent,
            session_id: "session-7707".to_string(),
            phase: "write".to_string(),
        }
    }

    #[test]
    fn issue_writes_stamp_the_agent_once_across_create_comment_and_edit() {
        let (_tmp, mut env) = seeded_edit_env(&["bug"]);
        env.github_writer = Some(tetsuya_writer());
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::CreateBody {
                title: "署名付き".to_string(),
                body: "作成本文".to_string(),
                labels: vec!["bug".to_string()],
                owner_check: None,
                theme_check: None,
            },
            &mut out,
        )
        .expect("create");
        assert_eq!(code, 0, "{out}");
        let created = fetched(&env, 8);
        let body = created.body.clone();
        assert_eq!(
            body.lines()
                .filter(|line| line.trim() == "— テツヤ（Grok Build）")
                .count(),
            1,
            "{body}"
        );

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::CommentBody {
                number: 7,
                body: "コメント".to_string(),
            },
            &mut out,
        )
        .expect("comment");
        assert_eq!(code, 0, "{out}");
        let comment = fetched(&env, 7).comments.pop().expect("comment");
        assert!(comment.body.contains("コメント"));
        assert_eq!(
            comment
                .body
                .lines()
                .filter(|line| line.trim() == "— テツヤ（Grok Build）")
                .count(),
            1
        );
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::CommentBody {
                number: 7,
                body: comment.body.clone(),
            },
            &mut out,
        )
        .expect("resend comment");
        assert_eq!(code, 0, "{out}");
        let resent = fetched(&env, 7).comments.pop().expect("resent");
        assert_eq!(resent.body, comment.body);

        let mut out = String::new();
        let code = run(&mut env, edit_body(7, "編集本文"), &mut out).expect("edit");
        assert_eq!(code, 0, "{out}");
        let edited = fetched(&env, 7);
        assert!(edited.body.starts_with("編集本文"));
        let body = edited.body.clone();
        assert_eq!(
            body.lines()
                .filter(|line| line.trim() == "— テツヤ（Grok Build）")
                .count(),
            1,
            "{body}"
        );
        let mut out = String::new();
        let code = run(&mut env, edit_body(7, &edited.body), &mut out).expect("reedit");
        assert_eq!(code, 0, "{out}");
        assert_eq!(fetched(&env, 7).body, edited.body);
    }

    /// Issue #3865 AC-5: a missing Issue, a permission failure, and a network
    /// failure each surface their own cause, and none of them writes anything.
    #[test]
    fn issue_edit_reports_distinguishable_failures() {
        let (_tmp, mut env) = seeded_edit_env(&["bug"]);
        let mut out = String::new();

        let missing = run(&mut env, edit_body(999, "x"), &mut out).expect_err("missing issue");
        assert!(missing.to_string().contains("#999 not found"), "{missing}");

        env.client
            .fail_next_issue_patch(ApiError::PermissionDenied {
                message: "Resource not accessible by integration".to_string(),
            });
        let denied = run(&mut env, edit_body(7, "x"), &mut out).expect_err("permission");
        assert!(
            denied.to_string().starts_with("permission denied:"),
            "{denied}"
        );

        env.client
            .fail_next_issue_patch(ApiError::Network("connection reset".to_string()));
        let network = run(&mut env, edit_body(7, "x"), &mut out).expect_err("network");
        assert!(
            network.to_string().starts_with("network error:"),
            "{network}"
        );

        assert_eq!(fetched(&env, 7).body, "Original body");
    }

    #[test]
    fn issue_8630_legacy_label_does_not_block_body_edits() {
        let (_tmp, mut env) = seeded_edit_env(&["auto-merge"]);
        let mut out = String::new();
        let code = run(&mut env, edit_body(7, "Ordinary issue"), &mut out).unwrap();
        assert_eq!(code, 0, "{out}");
        assert!(fetched(&env, 7).body.contains("Ordinary issue"));
    }

    fn seeded_comment_spec_env(spec: &str) -> (TempDir, crate::cli::TestEnv) {
        let (tmp, env) = seeded_edit_env(&["design"]);
        let mut snapshot = fetched(&env, 7);
        snapshot.body = "<!-- gwt-spec id=7 version=1 -->\n\
                         <!-- sections:\nspec=comment:9001\ntasks=body\n-->\n\
                         <!-- artifact:tasks BEGIN -->\n- [ ] T1\n<!-- artifact:tasks END -->"
            .to_string();
        snapshot.comments = vec![CommentSnapshot {
            id: CommentId(9001),
            body: format!("<!-- artifact:spec BEGIN -->\n{spec}\n<!-- artifact:spec END -->"),
            updated_at: snapshot.updated_at.clone(),
        }];
        env.client.seed(snapshot);
        (tmp, env)
    }

    /// Issue #4974 AC-2: confirmed opt-in reads the same comment-resident spec
    /// as Monitor rather than scanning only the Issue body.
    #[test]
    fn issue_label_accepts_comment_resident_acceptance_criteria() {
        let (_tmp, mut env) =
            seeded_comment_spec_env("## Acceptance Criteria\n- [ ] AC-1: tests pass");
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Label {
                number: 7,
                action: IssueLabelAction::Add,
                labels: vec!["auto-merge".to_string()],
                confirm_queue: false,
                confirm_auto_merge: true,
            },
            &mut out,
        )
        .expect("comment-resident spec permits auto-merge");
        assert_eq!(code, 0, "{out}");
        assert_eq!(fetched(&env, 7).labels, ["design", "auto-merge"]);
    }

    /// Issue #4974 AC-1: label-field edits use the same acceptance input.
    #[test]
    fn issue_edit_accepts_comment_resident_acceptance_criteria() {
        let (_tmp, mut env) =
            seeded_comment_spec_env("## Acceptance Criteria\n- [ ] AC-1: tests pass");
        let mut snapshot = fetched(&env, 7);
        snapshot.labels.push("auto-merge".into());
        env.client.seed(snapshot);
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Edit {
                number: 7,
                title: None,
                body: None,
                labels: Some(vec!["design".into(), "auto-merge".into(), "bug".into()]),
            },
            &mut out,
        )
        .expect("label edit preserves comment-resident acceptance input");
        assert_eq!(code, 0, "{out}");
        assert_eq!(fetched(&env, 7).labels, ["design", "auto-merge", "bug"]);
    }

    fn lifecycle_mutation_calls(env: &crate::cli::TestEnv) -> Vec<String> {
        env.client
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("add_labels:") || call.starts_with("remove_label:"))
            .collect()
    }

    #[test]
    fn issue_label_dangerous_directions_are_confirmed_and_deltas_preserve_others() {
        let (_tmp, mut env) = seeded_edit_env(&["hold", "design", "bug"]);
        let mut snapshot = fetched(&env, 7);
        snapshot.body = "## 受け入れ基準\n- [ ] AC-1: cargo test is GREEN\n".into();
        env.client.seed(snapshot);
        for confirmed in [false, true] {
            let mut out = String::new();
            let code = run(
                &mut env,
                IssueCommand::Label {
                    number: 7,
                    action: IssueLabelAction::Remove,
                    labels: vec!["HOLD".into()],
                    confirm_queue: confirmed,
                    confirm_auto_merge: false,
                },
                &mut out,
            )
            .expect("label policy produces a structured result");
            assert_eq!(code, if confirmed { 0 } else { 1 }, "{out}");
            assert_eq!(lifecycle_mutation_calls(&env).len(), usize::from(confirmed));
            if !confirmed {
                assert!(out.contains("confirm_queue"), "{out}");
            }
        }
        assert_eq!(fetched(&env, 7).labels, ["design", "bug"]);
    }

    #[test]
    fn issue_label_noop_precedes_dangerous_confirmation() {
        let (_tmp, mut env) = seeded_edit_env(&["auto-merge", "bug"]);
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Label {
                number: 7,
                action: IssueLabelAction::Add,
                labels: vec!["AUTO-MERGE".to_string()],
                confirm_queue: false,
                confirm_auto_merge: false,
            },
            &mut out,
        )
        .expect("already-present label is a no-op");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains(r#""changed":false"#), "{out}");
        assert!(lifecycle_mutation_calls(&env).is_empty());
    }

    #[test]
    fn issue_edit_label_guard_never_uses_throttled_stale_cache() {
        let (tmp, mut env) = seeded_edit_env(&["bug"]);
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        refresh_issue_cache(&mut env, IssueNumber(7)).expect("cache old labels");
        env.client
            .set_labels(IssueNumber(7), &["bug".into(), "hold".into()])
            .expect("remote receives hold after caching");
        let now = gwt_core::timestamp::UtcTimestamp::now();
        gwt_core::github_budget::BudgetLedger::global().record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".into(),
                limit: 5000,
                remaining: 0,
                reset_at: (now + time::Duration::seconds(600)),
            },
            now,
        );
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Edit {
                number: 7,
                title: None,
                body: None,
                labels: Some(vec!["bug".into()]),
            },
            &mut out,
        )
        .expect("structured refusal");
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("confirm_queue"), "{out}");
        assert_eq!(fetched(&env, 7).labels, vec!["bug", "hold"]);
        assert!(!env
            .client
            .call_log()
            .iter()
            .any(|call| call.starts_with("patch_issue_fields:")));
    }

    #[test]
    fn issue_label_readback_reports_response_loss_and_competing_removal_without_retry() {
        for competing_removal in [false, true] {
            let (tmp, mut env) = seeded_edit_env(&["bug"]);
            let mut out = String::new();
            let code = submit_and_verify_issue_lifecycle(
                &mut env,
                "issue.label",
                7,
                serde_json::json!({"action":"add","labels":["review"]}),
                |client| {
                    client.add_labels_mutation(IssueNumber(7), &["review".into()])?;
                    if competing_removal {
                        // Model an independent writer removing the label before readback.
                        client.set_labels(IssueNumber(7), &["bug".into()]).unwrap();
                    }
                    Err(OwnerMutationError::RemoteOutcomeUnknown(ApiError::Network(
                        "response lost".into(),
                    )))
                },
                |snapshot| snapshot.labels.iter().any(|label| label == "review"),
                &mut out,
            )
            .unwrap();
            let result: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(code, i32::from(competing_removal), "{out}");
            if competing_removal {
                assert_eq!(result["status"], "remote_outcome_unknown");
                assert!(result["changed"].is_null());
            } else {
                assert_eq!(result["changed"], true);
                assert_eq!(result["reconciled_after_transport_error"], true);
            }
            assert_eq!(result["retry_performed"], false);
            assert_eq!(lifecycle_mutation_calls(&env).len(), 1);
            assert_eq!(
                env.client
                    .call_log()
                    .iter()
                    .filter(|call| call.starts_with("fetch:"))
                    .count(),
                1
            );
            let cached = Cache::new(tmp.path().to_path_buf())
                .load_entry(IssueNumber(7))
                .unwrap();
            assert_eq!(lifecycle_current(&cached.snapshot), result["current"]);
        }
    }

    #[test]
    fn issue_edit_cannot_bypass_label_safety_confirmations() {
        let (_tmp, mut env) = seeded_edit_env(&["HoLd", "bug"]);
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Edit {
                number: 7,
                title: None,
                body: None,
                labels: Some(vec!["bug".into()]),
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("confirm_queue"), "{out}");
        assert!(!env
            .client
            .call_log()
            .iter()
            .any(|call| call.starts_with("patch_") || call.starts_with("set_labels")));
    }

    #[test]
    fn issue_edit_refuses_an_empty_update() {
        let (_tmp, mut env) = seeded_edit_env(&["bug"]);
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Edit {
                number: 7,
                title: None,
                body: None,
                labels: None,
            },
            &mut out,
        )
        .expect("refusal is a result");
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("refused"), "{out}");
        assert!(out.contains("params.title"), "{out}");
        assert!(
            !env.client
                .call_log()
                .iter()
                .any(|call| call.starts_with("patch_") || call.starts_with("set_labels")),
            "nothing may reach the API"
        );
    }

    fn state_result(out: &str) -> serde_json::Value {
        serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("state result JSON: {e}: {out}"))
    }

    /// SPEC #4249 AC-1: both a plain Issue and a SPEC Issue move between
    /// open and closed, and the local cache — the one-way flow the UI and the
    /// Monitor read — carries the new state afterwards.
    #[test]
    fn issue_close_and_reopen_move_the_state_and_the_cache() {
        for labels in [&["bug"][..], &[][..]] {
            let (_tmp, mut env) = seeded_edit_env(labels);

            let mut out = String::new();
            let code = run(
                &mut env,
                IssueCommand::Close {
                    number: 7,
                    reason: None,
                    comment: None,
                },
                &mut out,
            )
            .unwrap_or_else(|e| panic!("close {labels:?}: {e}"));
            assert_eq!(code, 0, "{out}");
            let result = state_result(&out);
            assert_eq!(result["status"], "closed", "{out}");
            assert_eq!(result["changed"], true, "{out}");
            assert_eq!(fetched(&env, 7).state, IssueState::Closed);
            assert_eq!(
                Cache::new(env.cache_root())
                    .load_entry(IssueNumber(7))
                    .expect("cache entry after close")
                    .snapshot
                    .state,
                IssueState::Closed,
                "the cache must follow the write, or the UI keeps showing an open Issue"
            );

            let mut out = String::new();
            let code = run(
                &mut env,
                IssueCommand::Reopen {
                    number: 7,
                    comment: None,
                },
                &mut out,
            )
            .unwrap_or_else(|e| panic!("reopen {labels:?}: {e}"));
            assert_eq!(code, 0, "{out}");
            let result = state_result(&out);
            assert_eq!(result["status"], "open", "{out}");
            assert_eq!(result["changed"], true, "{out}");
            assert_eq!(fetched(&env, 7).state, IssueState::Open);
            assert_eq!(
                Cache::new(env.cache_root())
                    .load_entry(IssueNumber(7))
                    .expect("cache entry after reopen")
                    .snapshot
                    .state,
                IssueState::Open
            );
            // The body is never touched, so the section-managed refusal that
            // guards `issue.edit` has nothing to protect here.
            assert_eq!(fetched(&env, 7).body, "Original body");
        }
    }

    #[test]
    fn issue_close_immediately_retires_monitor_membership_and_queue_label() {
        for reason in [
            gwt_github::client::IssueCloseReason::Completed,
            gwt_github::client::IssueCloseReason::NotPlanned,
        ] {
            let (tmp, mut env) = seeded_edit_env(&["bug", "gwt-queued"]);
            env.client.use_rfc3339_timestamps();
            let _home = ScopedGwtHome::set(tmp.path().join("home"));
            let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(tmp.path());
            let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
            monitor.terminal_queue_push(&[7, 8], "operator", "2026-09-01T00:00:00Z");
            monitor.complete_active_launch_at(7, "tab::agent", "2026-09-01T00:00:00Z");
            crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();

            run(
                &mut env,
                IssueCommand::Close {
                    number: 7,
                    reason: Some(reason),
                    comment: None,
                },
                &mut String::new(),
            )
            .expect("close");

            let persisted = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
            let mut restarted = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                persisted.clone(),
            );
            assert_eq!(restarted.local_terminal_queue_numbers(), vec![8]);
            assert!(restarted.active_issue_numbers().is_empty());
            assert!(restarted.inbox_item(7).is_none());
            monitor.rebase_daemon_driver_prefs(&persisted);
            assert!(monitor.active_issue_numbers().is_empty());
            assert_eq!(monitor.local_terminal_queue_numbers(), vec![8]);
            let closed = fetched(&env, 7);
            assert_eq!(closed.state, IssueState::Closed);
            assert_eq!(closed.labels, vec!["bug"]);
            assert_eq!(
                Cache::new(env.cache_root())
                    .load_entry(IssueNumber(7))
                    .unwrap()
                    .snapshot,
                closed
            );
            assert!(restarted
                .claim_next_launch_requests_with_probe(
                    &env.client,
                    "host",
                    "2026-09-01T00:01:00Z",
                    1,
                    |_| false,
                )
                .is_empty());
        }
    }

    #[test]
    fn reopened_issue_can_be_explicitly_pushed_after_closed_scan() {
        let home = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (_tmp, repo, mut env) = close_scan_reopen(crate::IssueMonitorPrefs::default());
        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorQueuePush {
                    project_root: Some(repo.clone()),
                    issue_numbers: vec![7],
                    position: None,
                    force: false,
                    agent_member_id: None,
                },
                &mut out
            )
            .unwrap(),
            0,
            "{out}"
        );
        let prefs =
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&repo))
                .unwrap();
        let mut monitor =
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        monitor.set_source_repository(Some(("example", "repo")));
        assert_eq!(monitor.local_terminal_queue_numbers(), vec![8, 7]);
        let open = fetched(&env, 7);
        crate::scan_issue_monitor_candidates(
            &mut monitor,
            &[crate::IssueMonitorIssue {
                author_login: None,
                number: 7,
                title: open.title,
                labels: open.labels,
                state: crate::IssueMonitorIssueState::Open,
                body: None,
                url: None,
                readiness: crate::IssueMonitorReadiness::default(),
                updated_at: Some(open.updated_at.0),
            }],
            "2026-09-01T00:01:00Z",
        );
        assert!(monitor.queued_issue_numbers().contains(&7));
    }

    /// Issue #8528: the PM's certification is what completes an Issue with
    /// acceptance criteria, and withdrawing it reopens the Issue.
    #[test]
    fn issue_settle_follows_the_registered_pm_certification() {
        use crate::pm_registry::{self, PmPrefs, PmRegistration};
        let (tmp, mut env) = seeded_edit_env(&["bug"]);
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-b", "develop"]);
        git_in(&repo, &["config", "user.name", "Test"]);
        git_in(&repo, &["config", "user.email", "test@example.com"]);
        git_in(&repo, &["commit", "--allow-empty", "-m", "base"]);
        git_in(&repo, &["clone", "--bare", ".", "origin.git"]);
        git_in(&repo, &["remote", "add", "origin", "origin.git"]);
        env.repo_path = repo.clone();
        let mut snapshot = fetched(&env, 7);
        snapshot.body = "## Acceptance Criteria\n- [x] AC-1: works\n- [x] AC-2: tested\n".into();
        env.client.seed(snapshot);
        pm_registry::save_pm_prefs(
            &pm_registry::pm_prefs_path_for_repo_path(&repo),
            &PmPrefs {
                registration: Some(PmRegistration {
                    session_id: "pm-session".into(),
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
        let settle = |env: &mut crate::cli::TestEnv, judged: &[(&str, bool)]| {
            let mut out = String::new();
            let code = run(
                env,
                IssueCommand::Settle {
                    number: 7,
                    criteria: judged
                        .iter()
                        .map(|(id, met)| CriterionJudgment {
                            id: (*id).into(),
                            met: *met,
                            evidence: "PR #9 / CI".into(),
                            owner_approval: None,
                        })
                        .collect(),
                    confirm_delivered: false,
                },
                &mut out,
            )
            .expect("settle");
            (code, state_result(&out))
        };
        let all = [("AC-1", true), ("AC-2", true)];

        {
            let _agent = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                "agent-session",
            );
            assert_eq!(settle(&mut env, &all).0, 1, "only the PM certifies");
        }
        let _pm = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "pm-session",
        );
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Close {
                number: 7,
                reason: None,
                comment: Some("done".into()),
            },
            &mut out,
        )
        .expect("refused close");
        assert_eq!(code, 1, "a completed close needs the certification: {out}");
        assert!(
            out.contains("AC-1") && out.contains("issue.settle"),
            "{out}"
        );
        assert!(fetched(&env, 7).comments.is_empty(), "nothing was written");

        let (code, partial) = settle(&mut env, &all[..1]);
        assert_eq!((code, &partial["status"]), (0, &"open".into()));
        assert_eq!(partial["outstanding"], serde_json::json!(["AC-2"]));
        assert_eq!(settle(&mut env, &[("AC-3", true)]).0, 1);

        // Certifying the rest later keeps what was already certified.
        let (_, closed) = settle(&mut env, &all[1..]);
        assert_eq!(closed["status"], "closed", "{closed}");
        assert_eq!(fetched(&env, 7).state, IssueState::Closed);
        assert!(fetched(&env, 7).comments[1].body.contains("PR #9 / CI"));

        let (_, reopened) = settle(&mut env, &[("AC-2", false)]);
        assert_eq!(reopened["status"], "open", "{reopened}");
        assert_eq!(fetched(&env, 7).state, IssueState::Open);
    }

    /// SPEC #4249 FR-001: the close reason reaches the client, and an explaining
    /// comment is posted *before* the close so a reader who finds the Issue
    /// closed already sees why.
    #[test]
    fn issue_close_carries_the_reason_and_comments_before_closing() {
        let (_tmp, mut env) = seeded_edit_env(&["bug"]);
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Close {
                number: 7,
                reason: Some(gwt_github::client::IssueCloseReason::NotPlanned),
                comment: Some("absorbed by #4249".to_string()),
            },
            &mut out,
        )
        .expect("close with reason and comment");
        assert_eq!(code, 0, "{out}");
        let result = state_result(&out);
        assert_eq!(result["reason"], "not_planned", "{out}");
        assert!(result["comment_id"].is_u64(), "{out}");

        let calls: Vec<String> = env
            .client
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("create_comment") || call.starts_with("set_state"))
            .collect();
        assert_eq!(
            calls,
            vec![
                "create_comment:#7".to_string(),
                "set_state:#7:not_planned".to_string()
            ],
            "the comment must land before the close, and the reason must reach the client"
        );
    }

    fn git_in(repo: &std::path::Path, args: &[&str]) -> String {
        let output = gwt_core::process::run_git_logged(args, Some(repo)).expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Issue #5043 AC-3: an agent's direct `issue.close` while its owner
    /// branch holds source that origin/develop lacks posts the settlement's
    /// delivery warning on the Issue *before* closing it, and reports it to
    /// the caller. A `not_planned` close abandons the work and is not warned.
    #[test]
    fn issue_close_warns_before_closing_over_an_undelivered_owner_branch() {
        let (tmp, mut env) = seeded_edit_env(&["bug"]);
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-b", "develop"]);
        git_in(&repo, &["config", "user.name", "Test"]);
        git_in(&repo, &["config", "user.email", "test@example.com"]);
        git_in(&repo, &["commit", "--allow-empty", "-m", "base"]);
        git_in(&repo, &["clone", "--bare", ".", "origin.git"]);
        git_in(&repo, &["remote", "add", "origin", "origin.git"]);
        let base = git_in(&repo, &["rev-parse", "HEAD"]);
        std::fs::write(repo.join("fix.rs"), "fn fixed() {}\n").unwrap();
        git_in(&repo, &["add", "fix.rs"]);
        git_in(&repo, &["commit", "-m", "undelivered fix"]);
        let head = git_in(&repo, &["rev-parse", "HEAD"]);
        git_in(&repo, &["push", "origin", "HEAD:refs/heads/work/issue-7"]);
        git_in(&repo, &["update-ref", "refs/heads/develop", &base]);
        env.repo_path = repo;

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Close {
                number: 7,
                reason: None,
                comment: None,
            },
            &mut out,
        )
        .expect("close over an undelivered branch");
        assert_eq!(code, 0, "{out}");
        let result = state_result(&out);
        assert_eq!(result["status"], "closed", "{out}");
        let warning = result["delivery_warning"]
            .as_str()
            .unwrap_or_else(|| panic!("the caller must see the warning: {out}"));
        assert!(
            warning.contains("gwt-issue-close-delivery-warning"),
            "{warning}"
        );
        assert!(warning.contains("work/issue-7"), "{warning}");
        assert!(warning.contains(&head), "{warning}");

        let calls: Vec<String> = env
            .client
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("create_comment") || call.starts_with("set_state"))
            .collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0], "create_comment:#7", "the warning must land first");
        assert!(calls[1].starts_with("set_state:#7"), "{calls:?}");
        assert_eq!(fetched(&env, 7).comments[0].body, warning);

        // Abandoning the work is not a delivery question.
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::Reopen {
                number: 7,
                comment: None,
            },
            &mut out,
        )
        .expect("reopen");
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::Close {
                number: 7,
                reason: Some(gwt_github::client::IssueCloseReason::NotPlanned),
                comment: None,
            },
            &mut out,
        )
        .expect("not planned close");
        assert!(
            state_result(&out).get("delivery_warning").is_none(),
            "{out}"
        );
        assert_eq!(fetched(&env, 7).comments.len(), 1, "no second warning");
    }

    /// SPEC #4249 FR-001: replaying the same envelope is a no-op. Nothing
    /// reaches the API — a second `comment` would otherwise duplicate itself on
    /// every retry.
    #[test]
    fn issue_close_and_reopen_are_idempotent() {
        let (_tmp, mut env) = seeded_edit_env(&["bug"]);
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::Close {
                number: 7,
                reason: None,
                comment: None,
            },
            &mut out,
        )
        .expect("first close");

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Close {
                number: 7,
                reason: Some(gwt_github::client::IssueCloseReason::NotPlanned),
                comment: Some("second pass".to_string()),
            },
            &mut out,
        )
        .expect("replayed close is a success, not a failure");
        assert_eq!(code, 0, "{out}");
        let result = state_result(&out);
        assert_eq!(result["status"], "closed", "{out}");
        assert_eq!(result["changed"], false, "{out}");

        let mutations = env
            .client
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("set_state") || call.starts_with("create_comment"))
            .count();
        assert_eq!(mutations, 1, "the replay must not reach the API");

        // The mirror case: reopening an already-open Issue.
        let (_tmp2, mut open) = seeded_edit_env(&["bug"]);
        let mut out = String::new();
        let code = run(
            &mut open,
            IssueCommand::Reopen {
                number: 7,
                comment: None,
            },
            &mut out,
        )
        .expect("replayed reopen");
        assert_eq!(code, 0, "{out}");
        assert_eq!(state_result(&out)["changed"], false, "{out}");
        assert!(
            !open
                .client
                .call_log()
                .iter()
                .any(|call| call.starts_with("set_state")),
            "nothing may reach the API"
        );
    }

    #[test]
    fn issue_reopen_does_not_use_stale_cache_for_idempotence_when_throttled() {
        let (tmp, mut env) = seeded_edit_env(&["bug"]);
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let cached = fetched(&env, 7);
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .unwrap();
        let mut remote = cached;
        remote.state = IssueState::Closed;
        env.client.seed(remote);
        let now = gwt_core::timestamp::UtcTimestamp::now();
        gwt_core::github_budget::BudgetLedger::global().record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: (now + time::Duration::seconds(300)),
            },
            now,
        );

        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::Reopen {
                number: 7,
                comment: None,
            },
            &mut out,
        )
        .expect("the client provides the current remote state");

        assert_eq!(state_result(&out)["changed"], true, "{out}");
        assert_eq!(fetched(&env, 7).state, IssueState::Open);
    }

    /// SPEC #4249 FR-001: an unknown Issue number fails with its own cause and
    /// writes nothing.
    #[test]
    fn issue_close_reports_a_missing_issue() {
        let (_tmp, mut env) = seeded_edit_env(&["bug"]);
        let mut out = String::new();
        let missing = run(
            &mut env,
            IssueCommand::Close {
                number: 999,
                reason: None,
                comment: None,
            },
            &mut out,
        )
        .expect_err("missing issue");
        assert!(missing.to_string().contains("#999 not found"), "{missing}");
        assert!(
            !env.client
                .call_log()
                .iter()
                .any(|call| call.starts_with("set_state")),
            "a missing Issue must not reach the state endpoint"
        );
    }

    /// SPEC #4249 AC-2: an authoritative reopen lifts the close hold so an
    /// explicit `issue.monitor.requeue` can return the Issue to the queue.
    #[test]
    fn reopened_issue_still_requeues_into_the_monitor_queue() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                failed_issues: vec![crate::IssueMonitorFailedIssue {
                    issue_number: 7,
                    message: "agent window closed without a PR".to_string(),
                    window_id: None,
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        env.client.use_rfc3339_timestamps();
        env.client.seed(IssueSnapshot {
            author_login: None,
            number: IssueNumber(7),
            title: "Closed by mistake".to_string(),
            body: "Original body".to_string(),
            labels: vec!["bug".to_string()],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"),
            comments: vec![],
        });

        for command in [
            IssueCommand::Close {
                number: 7,
                reason: Some(gwt_github::client::IssueCloseReason::NotPlanned),
                comment: None,
            },
            IssueCommand::Reopen {
                number: 7,
                comment: None,
            },
        ] {
            let mut out = String::new();
            run(&mut env, command, &mut out).expect("state change");
        }

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorRequeue {
                project_root: Some(repo.clone()),
                number: 7,
                reason: "reopened after an absorption was reversed".to_string(),
                force: false,
            },
            &mut out,
        )
        .expect("requeue after reopen");
        assert_eq!(code, 0, "{out}");
        let result = state_result(&out);
        assert_eq!(result["status"], "requeued", "{out}");
    }

    /// Issue #4770: close, then let a Monitor scan observe the closure, then
    /// reopen. The scan cleared the Issue's holds and left a durable `Closed` closure
    /// record, which `issue.reopen` never updated, so the requeue that
    /// follows answered `not_held`.
    fn close_scan_reopen(
        prefs: crate::IssueMonitorPrefs,
    ) -> (TempDir, PathBuf, crate::cli::TestEnv) {
        let tmp = TempDir::new().expect("tempdir");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor =
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        monitor.terminal_queue_push(&[8], "operator", "2026-09-01T00:00:00Z");
        monitor.terminal_queue_remove(&[7], "2026-09-01T00:00:00Z");
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).expect("save prefs");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        env.client.use_rfc3339_timestamps();
        env.client.seed(IssueSnapshot {
            author_login: None,
            number: IssueNumber(7),
            title: "Closed by mistake".to_string(),
            body: "Original body".to_string(),
            labels: vec!["bug".to_string()],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"),
            comments: vec![],
        });
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::Close {
                number: 7,
                reason: Some(gwt_github::client::IssueCloseReason::NotPlanned),
                comment: None,
            },
            &mut out,
        )
        .expect("close");

        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs"),
        );
        crate::scan_issue_monitor_candidates(
            &mut monitor,
            &[crate::IssueMonitorIssue {
                author_login: None,
                number: 7,
                title: "Closed by mistake".to_string(),
                labels: vec!["bug".to_string()],
                state: crate::IssueMonitorIssueState::Closed,
                body: None,
                url: None,
                readiness: crate::IssueMonitorReadiness::default(),
                updated_at: None,
            }],
            "2026-09-01T00:00:10Z",
        );
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).expect("save scan");

        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::Reopen {
                number: 7,
                comment: None,
            },
            &mut out,
        )
        .expect("reopen");
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("reopened prefs");
        assert_eq!(
            persisted.terminal_queues[&crate::process::current_hostname()]
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>(),
            vec![8],
            "reopen alone must not admit work"
        );
        (tmp, repo, env)
    }

    fn requeue_seven(env: &mut crate::cli::TestEnv, repo: &std::path::Path) -> (i32, String) {
        let mut out = String::new();
        let code = run(
            env,
            IssueCommand::MonitorRequeue {
                project_root: Some(repo.to_path_buf()),
                number: 7,
                reason: "reopened after the Monitor observed the close".to_string(),
                force: false,
            },
            &mut out,
        )
        .expect("requeue runs");
        let prefs =
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(repo))
                .expect("requeued prefs");
        let host = crate::process::current_hostname();
        assert_eq!(
            prefs.terminal_queues[&host]
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>(),
            vec![8, 7],
            "explicit recovery appends after existing queued work"
        );
        assert!(!prefs
            .terminal_queue_exclusions
            .get(&host)
            .is_some_and(|excluded| excluded.contains(&7)));
        (code, out)
    }

    #[test]
    fn reopen_after_a_monitor_scan_observed_the_close_still_requeues() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = TempDir::new().expect("home");
        let _home = ScopedGwtHome::set(home.path());
        let (_tmp, repo, mut env) = close_scan_reopen(crate::IssueMonitorPrefs {
            enabled: true,
            failed_issues: vec![crate::IssueMonitorFailedIssue {
                issue_number: 7,
                message: "agent window closed without a PR".to_string(),
                window_id: None,
            }],
            ..crate::IssueMonitorPrefs::default()
        });

        let (code, out) = requeue_seven(&mut env, &repo);

        assert_eq!(code, 0, "{out}");
        let result = state_result(&out);
        assert_eq!(result["status"], "requeued", "{out}");
        assert_eq!(result["released_hold"], "closure", "{out}");
    }

    #[test]
    fn reopen_after_a_monitor_scan_observed_the_close_releases_the_completion_hold() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = TempDir::new().expect("home");
        let _home = ScopedGwtHome::set(home.path());
        let (_tmp, repo, mut env) = close_scan_reopen(crate::IssueMonitorPrefs {
            enabled: true,
            merged_issues: vec![7],
            issue_completion_migration_version:
                crate::issue_monitor::ISSUE_COMPLETION_MIGRATION_VERSION,
            completion_records: vec![crate::issue_monitor::IssueCompletionRecord {
                issue_number: 7,
                generation: 1,
                state: crate::issue_monitor::IssueCompletionState::Completed,
                issue_updated_at: Some("2026-09-01T00:00:00Z".to_string()),
                evidence: crate::issue_monitor::IssueCompletionEvidence::LinkedPr,
                released_reason: None,
            }],
            ..crate::IssueMonitorPrefs::default()
        });

        let (code, out) = requeue_seven(&mut env, &repo);

        assert_eq!(code, 0, "{out}");
        let result = state_result(&out);
        assert_eq!(result["status"], "requeued", "{out}");
        assert_eq!(result["released_hold"], "completion", "{out}");
    }

    #[test]
    fn immediate_scan_delivery_never_claims_an_unacknowledged_schedule() {
        let immediate = issue_monitor_scan_delivery(Ok(()));
        assert!(immediate.scan_requested);
        assert_eq!(immediate.scan_delivery, "immediate");
        assert_eq!(immediate.scan_error, None);

        let unavailable = issue_monitor_scan_delivery(Err("gui_command_unavailable".to_string()));
        assert!(!unavailable.scan_requested);
        assert_eq!(unavailable.scan_delivery, "unavailable");
        assert_eq!(
            unavailable.scan_error.as_deref(),
            Some("gui_command_unavailable")
        );
        assert_ne!(unavailable.scan_delivery, "next-scheduled-scan");
    }

    #[test]
    fn launch_now_uses_only_post_request_snapshot_blockers() {
        let requested_at =
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-10-22T00:00:10Z").unwrap();
        let mut snapshot = serde_json::json!({"scan_aborted": false});
        for reason in [
            "gui_disconnected",
            "github_auth_required",
            "max_active_saturated",
        ] {
            let exclusions = vec![reason.to_string()];
            for last_scan_at in [
                Some("2026-10-22T00:00:09Z"),
                None,
                Some("invalid"),
                Some("2026-10-22T00:00:10Z"),
            ] {
                snapshot["last_scan_at"] = serde_json::to_value(last_scan_at).unwrap();
                assert!(
                    !monitor_launch_now_admission_blocked(
                        &exclusions,
                        Some(&snapshot),
                        requested_at
                    ),
                    "{reason}: an unproven or older snapshot is diagnostic only: {last_scan_at:?}"
                );
            }
            snapshot["last_scan_at"] = serde_json::json!("2026-10-22T00:00:11Z");
            assert!(
                monitor_launch_now_admission_blocked(&exclusions, Some(&snapshot), requested_at),
                "{reason}: a scan after the request can prove the blocker"
            );
        }
        for reason in [
            "monitor_disabled",
            "no_launch_profile",
            "github_refusal_window",
        ] {
            assert!(
                monitor_launch_now_admission_blocked(&[reason.to_string()], None, requested_at),
                "{reason}: current authoritative blockers do not depend on snapshot freshness"
            );
        }
        assert!(
            !monitor_launch_now_admission_blocked(
                &["gui_disconnected".to_string()],
                Some(&serde_json::json!({"last_scan_at": "2026-10-22T00:00:11Z"})),
                requested_at,
            ),
            "an older producer without an explicit health marker is diagnostic only"
        );
    }

    #[test]
    fn launch_now_ignores_runtime_blockers_from_aborted_scans() {
        let requested_at =
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-10-22T00:00:10Z").unwrap();
        let prefs = crate::IssueMonitorPrefs {
            enabled: true,
            launch_auto: true,
            ..Default::default()
        };
        let mut monitor = crate::IssueMonitorState::with_prefs(Default::default(), prefs.clone());
        monitor.record_scan_failure("2026-10-22T00:00:11Z", "candidate-load", "scan failed");
        let failed = monitor.agent_status();
        assert!(failed.scan_aborted);
        assert_eq!(failed.last_scan_at.as_deref(), Some("2026-10-22T00:00:11Z"));
        let exclusions = monitor_admission_exclusions(&failed, &prefs, 42);
        assert!(exclusions.iter().any(|reason| reason == "gui_disconnected"));
        let publication = serde_json::to_value(&failed).unwrap();
        assert!(
            !monitor_launch_now_admission_blocked(&exclusions, Some(&publication), requested_at),
            "a failed scan can refresh its timestamp without refreshing runtime evidence"
        );

        crate::scan_issue_monitor_candidates(&mut monitor, &[], "2026-10-22T00:00:12Z");
        let scanned = monitor.agent_status();
        assert!(!scanned.scan_aborted);
        assert_eq!(
            scanned.last_scan_at.as_deref(),
            Some("2026-10-22T00:00:12Z")
        );
        let publication = serde_json::to_value(&scanned).unwrap();
        assert!(monitor_launch_now_admission_blocked(
            &monitor_admission_exclusions(&scanned, &prefs, 42),
            Some(&publication),
            requested_at,
        ));

        let mut auth_monitor = crate::IssueMonitorState::with_prefs(Default::default(), prefs);
        auth_monitor.set_gui_connected(true);
        auth_monitor.record_launch_auth_required("2026-10-22T00:00:11Z");
        let auth = auth_monitor.agent_status();
        assert!(!auth.scan_aborted);
        assert!(
            auth.last_error.is_some(),
            "a general error is not a scan abort"
        );
        assert_eq!(
            auth.stall_reason,
            Some(crate::IssueMonitorStallReason::GithubAuthRequired)
        );
        let publication = serde_json::to_value(&auth).unwrap();
        assert!(monitor_launch_now_admission_blocked(
            &["github_auth_required".to_string()],
            Some(&publication),
            requested_at,
        ));
    }

    #[test]
    #[cfg(windows)]
    // The tungstenite handshake callback's `Err` variant is the library's own
    // `ErrorResponse` type, so its size is not ours to shrink.
    #[allow(clippy::result_large_err, reason = "tungstenite fixes this signature")]
    fn windows_launch_now_persists_priority_and_reports_authenticated_gui_ack() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use gwt_core::test_support::ScopedEnvOverride;
        use tokio_tungstenite::tungstenite::Message;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let home = tmp.path().join("home");
        let _home = ScopedGwtHome::set(&home);
        let runtime_path = home.join(".gwt/sessions/runtime/123/session.json");
        std::fs::create_dir_all(runtime_path.parent().expect("runtime parent"))
            .expect("runtime directory");
        std::fs::write(&runtime_path, "{}").expect("runtime evidence");
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![7, 42],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");

        let expected_scope = gwt_core::paths::project_scope_hash(&repo)
            .as_str()
            .to_string();
        let (address_tx, address_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build Windows scan mock runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind Windows scan mock");
                address_tx
                    .send(listener.local_addr().expect("Windows scan mock address"))
                    .expect("publish Windows scan mock address");
                for _ in 0..3 {
                    let (stream, _) =
                        tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
                            .await
                            .expect("Windows launch_now must connect to the GUI scan authority")
                            .expect("accept scan client");
                    let mut socket = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    tokio_tungstenite::accept_hdr_async(
                        stream,
                        |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                         response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                            assert_eq!(request.uri().path(), "/internal/pane-ws");
                            assert_eq!(
                                request
                                    .headers()
                                    .get(
                                        tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
                                    )
                                    .and_then(|value| value.to_str().ok()),
                                Some("Bearer windows-scan-capability")
                            );
                            Ok(response)
                        },
                    ),
                )
                .await
                .expect("Windows scan client must complete its WebSocket handshake")
                .expect("accept authenticated scan WebSocket");
                    let message =
                        tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
                            .await
                            .expect("Windows scan client must send its request frame")
                            .expect("scan request frame")
                            .expect("valid scan request frame");
                    let text = message.into_text().expect("text scan request");
                    let request: serde_json::Value =
                        serde_json::from_str(text.as_ref()).expect("scan request JSON");
                    assert_eq!(request["kind"], "agent_issue_monitor_scan_now");
                    assert_eq!(request["expected_project_scope"], expected_scope);
                    assert_eq!(request["launch_now"], 42, "preserve explicit launch intent");
                    assert!(
                        request.get("project_root").is_none(),
                        "the Windows request must not claim project authority"
                    );
                    socket
                        .send(Message::Text(
                            serde_json::json!({
                                "kind": "issue_monitor_scan_request_result",
                                "accepted": true,
                                "reason": null,
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .expect("send immediate scan acknowledgement");
                }
            });
        });
        let address = address_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("Windows scan mock ready");
        let pane_url = format!("ws://{address}/internal/pane-ws");
        let _pane_url = ScopedEnvOverride::set(gwt_agent::GWT_PANE_WS_URL_ENV, &pane_url);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "windows-scan-capability",
        );
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        let without_profile_code = run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 42,
            },
            &mut out,
        )
        .expect("Windows launch_now result");
        let without_profile: serde_json::Value =
            serde_json::from_str(out.trim()).expect("without-profile result");
        let mut prefs = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        prefs.launch_auto = true;
        prefs.enabled = false;
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
        out.clear();
        let disabled_code = run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 42,
            },
            &mut out,
        )
        .expect("disabled Monitor result");
        let disabled: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        prefs.enabled = true;
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 42,
            },
            &mut out,
        )
        .expect("enabled Auto Monitor result");
        server.join().expect("Windows scan mock thread");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");

        assert_eq!(without_profile_code, 1, "{without_profile}");
        assert!(without_profile["admission_exclusions"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("no_launch_profile")));
        assert_eq!(disabled_code, 1, "{disabled}");
        assert!(disabled["admission_exclusions"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("monitor_disabled")));
        assert_eq!(code, 0);
        assert_eq!(result["priority_updated"], true);
        assert_eq!(result["priority_order"], serde_json::json!([42, 7]));
        assert_eq!(result["scan_requested"], true);
        assert_eq!(result["scan_delivery"], "immediate");
        assert_eq!(result["scan_error"], serde_json::Value::Null);
        assert_eq!(
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("persisted prefs")
                .priority_order,
            vec![42, 7]
        );
    }

    #[test]
    #[cfg(windows)]
    fn windows_launch_now_reports_gui_unavailable_without_claiming_future_delivery() {
        use gwt_core::test_support::ScopedEnvOverride;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let _pane_url = ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![7, 42],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 42,
            },
            &mut out,
        )
        .expect("Windows launch_now unavailable result");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");

        assert_eq!(code, 1);
        assert_eq!(result["priority_updated"], true);
        assert_eq!(result["priority_order"], serde_json::json!([42, 7]));
        assert_eq!(result["scan_requested"], false);
        assert_eq!(result["scan_delivery"], "unavailable");
        assert_eq!(result["scan_error"], "gui_command_unavailable");
        assert_ne!(result["scan_delivery"], "next-scheduled-scan");
        assert_eq!(
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("persisted prefs")
                .priority_order,
            vec![42, 7]
        );
    }

    #[test]
    #[cfg(unix)]
    fn launch_now_persists_priority_but_fails_closed_without_scan_authority() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![7, 42],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 42,
            },
            &mut out,
        )
        .expect("launch_now result");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");

        assert_eq!(code, 1, "unaccepted immediate delivery is not success");
        assert_eq!(result["priority_updated"], true);
        assert_eq!(result["priority_order"], serde_json::json!([42, 7]));
        assert_eq!(result["scan_requested"], false);
        assert_eq!(result["scan_delivery"], "unavailable");
        assert_eq!(result["scan_error"], "daemon_control_unavailable");
        assert!(
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("persisted prefs")
                .priority_order
                .starts_with(&[42]),
            "the partial priority update remains explicit and durable"
        );
    }

    #[test]
    #[cfg(unix)]
    fn launch_now_admits_terminal_queue_and_retains_backlog_entries() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::IssueMonitorPrefs {
                enabled: true,
                max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                priority_order: vec![7, 42, 99],
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[7, 3], "test", "2026-09-29T00:00:00Z");
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).expect("seed prefs");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 42,
            },
            &mut out,
        )
        .expect("launch_now");
        let prefs = crate::load_issue_monitor_prefs(&path).expect("prefs");
        let queue = &prefs.terminal_queues[&crate::process::current_hostname()];
        assert_eq!(
            queue
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>(),
            vec![42, 7, 3]
        );
        assert_eq!(prefs.priority_order, vec![42, 7, 99]);
        assert!(prefs.enabled);
        assert_eq!(
            monitor_queue_reply(&prefs, None)["entries"][0]["priority_reason"],
            "launch_now"
        );
        out.clear();
        run_monitor_status(&env, None, &mut out).expect("status after launch_now");
        let status: serde_json::Value = serde_json::from_str(&out).expect("status JSON");
        assert_eq!(
            status["urgent_queue"]["entries"][0]["priority_reason"],
            "launch_now"
        );

        let mut resumed =
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        resumed.set_source_repository(Some(("example", "repo")));
        resumed.set_gui_connected(true);
        let candidates = [7, 42, 3].map(|number| crate::IssueMonitorIssue {
            author_login: None,
            number,
            title: format!("Issue {number}"),
            labels: Vec::new(),
            state: crate::IssueMonitorIssueState::Open,
            body: None,
            url: None,
            readiness: crate::IssueMonitorReadiness::NotApplicable,
            updated_at: None,
        });
        let now = "2026-09-29T00:01:00Z";
        // Scan the persisted operation result without a fixture auto-enqueue.
        crate::scan_issue_monitor_candidates(&mut resumed, &candidates, now);
        assert_eq!(
            resumed.status_view().terminal_queue[0]
                .priority_reason
                .as_deref(),
            Some("launch_now")
        );
        assert_eq!(
            resumed
                .next_launch_request(now)
                .expect("launch_now target")
                .issue_number,
            42
        );
    }

    /// Issue #7851: status must fall back to a stable read when every
    /// optimistic attempt straddles an actual registry commit.
    #[test]
    fn issue_7851_monitor_status_uses_stable_reads_under_registry_churn() {
        use std::{cell::Cell, rc::Rc};

        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = gwt_core::paths::gwt_home().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut prefs = serde_json::to_value(crate::IssueMonitorPrefs::default()).unwrap();
        prefs["agent_roster"] = serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811", "agent_id":"codex",
            "name":"Cedar", "enabled":true, "created_at":"2026-10-01T00:00:00Z"
        }]});
        let raw = serde_json::to_string_pretty(&prefs).unwrap();
        std::fs::write(&path, &raw).unwrap();
        std::fs::write(path.with_extension("committed.json"), &raw).unwrap();
        crate::agent_registry::ensure_active_for_project(&repo).unwrap();

        let commits = Rc::new(Cell::new(0));
        let observed = commits.clone();
        crate::agent_registry::set_unlocked_read_observer_for_test(Some(Rc::new(move || {
            let count = observed.get();
            // One optimistic attempt each for the status snapshot and saved
            // configuration; the host drain lookup skips a project without a
            // live authority before it reaches the registry.
            assert!(count < 2, "status retried an optimistic registry read");
            crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
                prefs.priority_launch_now = prefs.priority_launch_now.is_none().then_some(7851);
                Ok(())
            })
            .unwrap();
            observed.set(count + 1);
        })));

        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        // The isolated registry has no competing lock holder. Keep injected
        // commit I/O from consuming the status reader's operation deadline.
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(
            gwt_core::operation_deadline::now(),
        );
        let result = run_monitor_status(&env, None, &mut out);
        crate::agent_registry::set_unlocked_read_observer_for_test(None);

        result.expect("status answers under registry churn");
        assert_eq!(commits.get(), 2, "each optimistic read crossed a commit");
        let status: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(status.get("host_update_drain_error").is_none(), "{status}");
    }

    /// Issue #5062 AC-4: an update drain refuses every new launch, so
    /// `launch_now` names it (with its release operation) instead of answering
    /// as if the Issue will start.
    #[test]
    fn issue_5062_monitor_status_exposes_host_drain_evaluation_and_deadline() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.set_update_drain(
            crate::IssueMonitorUpdateDrainReason::Auto,
            "9.110.0",
            "2026-10-10T00:00:00Z",
        );
        crate::save_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&repo),
            &monitor.prefs(),
        )
        .unwrap();
        let blockers =
            serde_json::to_string(&vec![crate::update_drain::UpdateBlocker::ActivePane {
                window_id: "other::agent-14".into(),
                label: "llmlb: SPEC #821 T012c".into(),
                state: crate::persistence::WindowState::Running,
            }])
            .unwrap();
        gwt_core::update::log_update_event(
            "pending_waiting",
            &[
                ("project_root", repo.to_str().unwrap()),
                ("version", "9.110.0"),
                ("reason", &blockers),
                ("observed_at", "2026-10-10T00:01:00Z"),
                ("next_evaluation_at", "2026-10-10T00:01:15Z"),
            ],
        );
        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run_monitor_status(&env, None, &mut out).unwrap();
        let status: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(status["update_drain_evaluation"]["waiting_window_count"], 1);
        assert_eq!(
            status["update_drain_evaluation"]["observed_at"],
            "2026-10-10T00:01:00Z"
        );
        assert_eq!(
            status["update_drain_evaluation"]["next_evaluation_at"],
            "2026-10-10T00:01:15Z"
        );
        assert_eq!(
            status["update_drain_evaluation"]["notify_at"],
            "2026-10-10T00:30:00+00:00"
        );
        assert!(status["update_drain"]["blocking"][0]["label"]
            .as_str()
            .unwrap()
            .contains("llmlb"));
        assert_eq!(status["gui_status"]["update_drain"], status["update_drain"]);
        assert!(status["update_drain_evaluation"]["release"]
            .as_str()
            .unwrap()
            .contains("release.update.defer"));
    }

    #[test]
    fn issue_5062_launch_now_reports_the_update_drain_that_holds_admission() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::IssueMonitorPrefs {
                enabled: true,
                ..Default::default()
            },
        );
        monitor.set_update_drain(
            crate::IssueMonitorUpdateDrainReason::Auto,
            "9.110.0",
            "2026-10-05T17:00:24Z",
        );
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).expect("seed prefs");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 5061,
            },
            &mut out,
        )
        .expect("launch_now");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");

        assert_eq!(code, 1, "a held launch is not success");
        assert_eq!(result["priority_updated"], true);
        assert_eq!(result["admission_hold"]["reason"], "update_drain");
        assert_eq!(result["admission_hold"]["version"], "9.110.0");
        assert_eq!(result["admission_hold"]["since"], "2026-10-05T17:00:24Z");
        assert!(result["admission_exclusions"]
            .as_array()
            .is_some_and(|reasons| reasons.iter().any(|reason| reason
                .as_str()
                .is_some_and(|reason| reason.contains("update_drain")))));
        assert_eq!(
            result["admission_hold"]["release"],
            "release.update.defer {\"version\":\"9.110.0\"}"
        );
    }

    fn issue_6899_stage_update(root: &std::path::Path) {
        let payload = root.join("staged-gwt");
        std::fs::write(&payload, b"staged payload").unwrap();
        gwt_core::update::persist_pending_update_manifest(
            &gwt_core::update::PendingUpdateManifest {
                version: "99.0.0".into(),
                asset_url: "https://example.invalid/update".into(),
                payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
                downloaded_at: "2026-11-08T18:38:00Z".into(),
                origin: gwt_core::update::PendingUpdateOrigin::Automatic,
                auto_apply_deferred: false,
                target_exe: None,
            },
        )
        .unwrap();
    }

    #[test]
    fn issue_6899_disabled_automatic_update_drain_does_not_hold_host_launches() {
        use crate::project_runtime::installation::prepare_host_update_drain_launch_hold;
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        issue_6899_stage_update(tmp.path());
        let repo = tmp.path().join("disabled");
        std::fs::create_dir(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let (_, _lease) = crate::establish_issue_monitor_authority_fence(
            &path,
            &crate::IssueMonitorAuthorityFence::current_process(),
            |_| true,
        )
        .unwrap();
        let mut prefs = crate::IssueMonitorPrefs {
            enabled: false,
            autonomous_mode: true,
            update_drain: Some(crate::IssueMonitorUpdateDrain {
                version: "99.0.0".into(),
                since: "2026-11-08T18:38:00Z".into(),
                reason: crate::IssueMonitorUpdateDrainReason::Auto,
                automatic: Some(true),
                blocking: Vec::new(),
            }),
            ..Default::default()
        };
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        assert!(
            prepare_host_update_drain_launch_hold(std::slice::from_ref(&repo))
                .unwrap()
                .is_none()
        );
        assert!(
            monitor_launch_admission_hold(None, &crate::IssueMonitorPrefs::default())
                .unwrap()
                .is_none()
        );
        prefs.enabled = true;
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        assert!(
            prepare_host_update_drain_launch_hold(std::slice::from_ref(&repo))
                .unwrap()
                .is_some()
        );
        assert!(
            monitor_launch_admission_hold(None, &crate::IssueMonitorPrefs::default())
                .unwrap()
                .is_some()
        );
        prefs.enabled = false;
        prefs.update_drain.as_mut().unwrap().automatic = Some(false);
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        assert!(
            prepare_host_update_drain_launch_hold(&[repo])
                .unwrap()
                .is_some(),
            "a manual Update click retains its hold"
        );
    }

    #[test]
    fn issue_7851_admission_reads_only_projects_with_a_live_authority() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&path, &crate::IssueMonitorPrefs::default()).unwrap();
        let projects = gwt_core::paths::gwt_projects_dir();
        for index in 0..64 {
            std::fs::create_dir_all(projects.join(format!("{index:016x}/project-state"))).unwrap();
        }
        let reads = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = reads.clone();
        crate::agent_registry::set_unlocked_read_observer_for_test(Some(std::rc::Rc::new(
            move || {
                observed.set(observed.get() + 1);
            },
        )));
        let hold = monitor_launch_admission_hold(Some(&repo), &crate::IssueMonitorPrefs::default());
        crate::agent_registry::set_unlocked_read_observer_for_test(None);
        assert!(hold.unwrap().is_none());
        assert_eq!(
            reads.get(),
            0,
            "a project without a live authority cannot hold a launch, so its registry is not read"
        );
    }

    #[test]
    fn issue_6899_config_clear_releases_automatic_update_drain_across_projects() {
        use crate::project_runtime::installation::prepare_host_update_drain_launch_hold;
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        issue_6899_stage_update(tmp.path());
        let repo = tmp.path().join("current");
        let other = tmp.path().join("other");
        std::fs::create_dir(&repo).unwrap();
        std::fs::create_dir(&other).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let other_path = crate::issue_monitor_prefs_path_for_repo_path(&other);
        let (_, _lease) = crate::establish_issue_monitor_authority_fence(
            &other_path,
            &crate::IssueMonitorAuthorityFence::current_process(),
            |_| true,
        )
        .unwrap();
        let prefs = crate::IssueMonitorPrefs {
            enabled: true,
            autonomous_mode: true,
            update_drain: Some(crate::IssueMonitorUpdateDrain {
                version: "99.0.0".into(),
                since: "2026-11-08T18:38:00Z".into(),
                reason: crate::IssueMonitorUpdateDrainReason::Auto,
                automatic: Some(true),
                blocking: Vec::new(),
            }),
            ..Default::default()
        };
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        crate::save_issue_monitor_prefs(&other_path, &prefs).unwrap();
        let other_before = std::fs::read(&other_path).unwrap();
        let mut out = String::new();
        let env = crate::cli::TestEnv::new(repo);
        let clear = |out: &mut String| {
            run_monitor_config_set(
                &env,
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                None,
                None,
                Some(crate::IssueMonitorUpdateDrainControl::Toggle(false)),
                out,
            )
        };
        let before = std::fs::read(&path).unwrap();
        let token = prefs.config_token();
        let manifest_lock =
            gwt_core::update::pending_update_manifest_lock(&gwt_core::update::pending_update_dir())
                .unwrap();
        assert!(clear(&mut out).is_err());
        assert!(out.is_empty());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "a failed host defer must preserve the captured retry intent"
        );
        assert_eq!(
            crate::load_issue_monitor_prefs(&path)
                .unwrap()
                .config_token(),
            token
        );
        drop(manifest_lock);
        clear(&mut out).unwrap();
        assert!(
            gwt_core::update::load_pending_update_manifest()
                .unwrap()
                .auto_apply_deferred
        );
        assert!(
            prepare_host_update_drain_launch_hold(std::slice::from_ref(&other))
                .unwrap()
                .is_none()
        );
        assert!(
            monitor_launch_admission_hold(None, &crate::IssueMonitorPrefs::default())
                .unwrap()
                .is_none()
        );
        let other_prefs = crate::load_issue_monitor_prefs(&other_path).unwrap();
        assert!(
            crate::IssueMonitorState::with_prefs(Default::default(), other_prefs)
                .update_drain()
                .is_none()
        );
        assert_eq!(
            std::fs::read(&other_path).unwrap(),
            other_before,
            "no foreign project write"
        );
        let mut manual = prefs.clone();
        manual.update_drain.as_mut().unwrap().reason = crate::IssueMonitorUpdateDrainReason::Manual;
        assert!(
            monitor_launch_admission_hold(None, &manual)
                .unwrap()
                .is_some(),
            "manual hold survives automatic defer"
        );
        crate::save_issue_monitor_prefs(&other_path, &manual).unwrap();
        let manual_hold = prepare_host_update_drain_launch_hold(&[other])
            .unwrap()
            .unwrap();
        assert!(manual_hold.contains(crate::UPDATE_DRAIN_RELEASE_OPERATION));
        let mut newer = gwt_core::update::load_pending_update_manifest().unwrap();
        newer.version = "100.0.0".into();
        newer.auto_apply_deferred = false;
        gwt_core::update::persist_pending_update_manifest(&newer).unwrap();
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        out.clear();
        clear(&mut out).unwrap();
        assert!(
            !gwt_core::update::load_pending_update_manifest()
                .unwrap()
                .auto_apply_deferred,
            "clearing an older drain must not defer a newly staged version"
        );
        issue_6899_stage_update(tmp.path());
        for release_kind in ["inactive", "absent", "manual"] {
            gwt_core::update::resume_pending_update("99.0.0").unwrap();
            let mut unrelated = prefs.clone();
            match release_kind {
                "inactive" => unrelated.enabled = false,
                "absent" => unrelated.update_drain = None,
                _ => unrelated.update_drain.as_mut().unwrap().automatic = Some(false),
            }
            crate::save_issue_monitor_prefs(&path, &unrelated).unwrap();
            out.clear();
            clear(&mut out).unwrap();
            assert!(
                !gwt_core::update::load_pending_update_manifest()
                    .unwrap()
                    .auto_apply_deferred,
                "clearing an {release_kind} hold must not defer an unrelated host update"
            );
        }

        gwt_core::update::resume_pending_update("99.0.0").unwrap();
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        let _fault = gwt_core::test_support::ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            &path,
        );
        std::fs::write(path.with_extension("parent-sync-fail-once"), "fail").unwrap();
        out.clear();
        let partial = clear(&mut out).unwrap_err().to_string();
        assert!(
            partial.contains("Host update v99.0.0 deferred"),
            "{partial}"
        );
        assert!(partial.contains("local configuration save"), "{partial}");
        assert!(
            gwt_core::update::load_pending_update_manifest()
                .unwrap()
                .auto_apply_deferred
        );
    }

    #[test]
    fn issue_6899_host_update_drain_status_names_holder_and_since() {
        use gwt_core::daemon::{persist_endpoint, DaemonEndpoint, RuntimeScope, RuntimeTarget};
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        issue_6899_stage_update(tmp.path());
        let repo = tmp.path().join("current");
        let other = tmp.path().join("holder");
        std::fs::create_dir(&repo).unwrap();
        std::fs::create_dir(&other).unwrap();
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let path = crate::issue_monitor_prefs_path_for_repo_path(&other);
        let (_, _lease) = crate::establish_issue_monitor_authority_fence(
            &path,
            &crate::IssueMonitorAuthorityFence::current_process(),
            |_| true,
        )
        .unwrap();
        let scope =
            RuntimeScope::new("holder", "host", other.clone(), RuntimeTarget::Host).unwrap();
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &DaemonEndpoint::new(
                scope,
                std::process::id(),
                "test".into(),
                "test".into(),
                "test".into(),
            ),
        )
        .unwrap();
        crate::save_issue_monitor_prefs(
            &path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                autonomous_mode: true,
                update_drain: Some(crate::IssueMonitorUpdateDrain {
                    version: "99.0.0".into(),
                    since: "2026-11-08T18:38:00Z".into(),
                    reason: crate::IssueMonitorUpdateDrainReason::Auto,
                    automatic: Some(true),
                    blocking: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        crate::save_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&repo),
            &crate::IssueMonitorPrefs {
                enabled: true,
                ..Default::default()
            },
        )
        .unwrap();
        let detail = crate::project_runtime::installation::prepare_host_update_drain_launch_hold(
            std::slice::from_ref(&other),
        )
        .unwrap()
        .unwrap();
        assert!(detail.contains("2026-11-08T18:38:00Z"), "{detail}");
        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run_monitor_status(&env, None, &mut out).unwrap();
        let status: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(status["stall_reason"], "update_drain");
        assert_eq!(
            status["host_update_drain"]["project_root"],
            serde_json::json!(dunce::canonicalize(&other).unwrap())
        );
        assert_eq!(status["host_update_drain"]["version"], "99.0.0");
        assert_eq!(status["host_update_drain"]["since"], "2026-11-08T18:38:00Z");
        out.clear();
        assert_eq!(
            run_monitor_launch_now(&env, None, None, None, 5061, &mut out).unwrap(),
            1
        );
        let launch: serde_json::Value = serde_json::from_str(&out).unwrap();
        let exclusion = launch["admission_exclusions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(serde_json::Value::as_str)
            .find(|reason| reason.contains("update_drain"))
            .unwrap();
        assert!(
            exclusion.contains("holder")
                && exclusion.contains("99.0.0")
                && exclusion.contains("2026-11-08T18:38:00Z"),
            "{exclusion}"
        );
    }

    #[test]
    fn issue_5002_admission_uses_current_membership_and_known_snapshot_gates() {
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.set_enabled(true);
        monitor.terminal_queue_push(&[42], "operator", "2026-10-18T00:00:00Z");
        let prefs = monitor.prefs();
        let mut status = monitor.agent_status();
        status.queue = vec![42];
        status.max_active = 2;
        status.has_launch_profile = true;
        let mut row = mismatch_row(42, crate::MonitorInboxState::Queued, None);
        row.recoverable_merged = true;
        row.completion_reason = Some("delivered_by_pr_7".to_string());
        row.exclusion_reason =
            Some("not_in_terminal_queue: use issue.monitor.queue.push".to_string());
        status.inbox = vec![row];
        for (gate, reason) in [
            (
                crate::IssueMonitorStallReason::GuiDisconnected,
                "gui_disconnected",
            ),
            (
                crate::IssueMonitorStallReason::GithubAuthRequired,
                "github_auth_required",
            ),
        ] {
            status.stall_reason = Some(gate);
            assert_eq!(
                monitor_admission_exclusions(&status, &prefs, 42),
                vec![reason]
            );
        }
        status.stall_reason = None;
        let mut output = serde_json::to_value(&status).unwrap();
        attach_monitor_admission_diagnostics(&mut output, &status, &prefs);
        assert!(
            output["inbox"][0].get("exclusion_reason").is_none(),
            "resolved membership reasons must also disappear from status output"
        );
        status.max_active = 1;
        status.occupied_slot_count = Some(1);
        assert_eq!(
            monitor_admission_exclusions(&status, &prefs, 42),
            vec!["max_active_saturated"]
        );
        status.active_launches = vec![42];
        assert_eq!(
            monitor_admission_exclusions(&status, &prefs, 42),
            vec!["runtime_or_launch_reservation_present"],
            "the target's existing slot is not a refusal to launch the target"
        );
        status.active_launches.clear();
        status.pending_claim_issues = Some(vec![42]);
        assert_eq!(
            monitor_admission_exclusions(&status, &prefs, 42),
            vec!["claim_pending"],
            "a target claim already reserves capacity for this instruction"
        );
    }

    #[test]
    fn issue_6899_deferred_update_drain_removes_stale_daemon_exclusions() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        issue_6899_stage_update(tmp.path());
        let mut monitor = crate::IssueMonitorState::with_prefs(
            Default::default(),
            crate::IssueMonitorPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        );
        monitor.set_update_drain_with_origin(
            crate::IssueMonitorUpdateDrainReason::Auto,
            "99.0.0",
            "2026-11-08T18:38:00Z",
            Some(true),
        );
        let prefs = monitor.prefs();
        let mut published = monitor.agent_status();
        published.stall_reason = Some(crate::IssueMonitorStallReason::UpdateDrain);
        published.gui_status.as_mut().unwrap().state = "update_drain".into();
        published.inbox = vec![mismatch_row(42, crate::MonitorInboxState::Queued, None)];
        published.inbox[0].exclusion_reason =
            Some("update_drain: old version 99.0.0; independent_hold".into());
        let mut replacement = prefs.clone();
        replacement.update_drain.as_mut().unwrap().version = "100.0.0".into();
        let mut replaced_output = serde_json::to_value(&published).unwrap();
        attach_monitor_admission_diagnostics(&mut replaced_output, &published, &replacement);
        assert_eq!(replaced_output["update_drain"]["version"], "100.0.0");
        assert_eq!(
            replaced_output["gui_status"]["update_drain"],
            replaced_output["update_drain"]
        );
        assert!(!replaced_output["inbox"][0]["exclusion_reason"]
            .as_str()
            .unwrap()
            .contains("99.0.0"));
        gwt_core::update::defer_pending_update("99.0.0").unwrap();
        let mut output = serde_json::to_value(&published).unwrap();
        attach_monitor_admission_diagnostics(&mut output, &published, &prefs);
        assert!(!output["inbox"][0]["exclusion_reason"]
            .as_str()
            .unwrap_or_default()
            .contains("update_drain"));
        assert!(output["inbox"][0]["exclusion_reason"]
            .as_str()
            .unwrap()
            .contains("independent_hold"));
        assert!(output["update_drain"].is_null());
        assert!(output["gui_status"]["update_drain"].is_null());
        assert!(output["gui_status"]["update_drain_release"].is_null());
        assert_ne!(output["gui_status"]["state"], "update_drain");
        assert_ne!(output["stall_reason"], "update_drain");
        assert!(monitor_admission_exclusions(&published, &prefs, 42)
            .iter()
            .all(|reason| !reason.contains("update_drain")));
    }

    #[test]
    fn issue_5062_launch_now_uses_live_host_authority_and_manual_recovery() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let other_repo = tmp.path().join("other-repo");
        std::fs::create_dir_all(&other_repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&other_repo);
        let (_, lease) = crate::establish_issue_monitor_authority_fence(
            &path,
            &crate::IssueMonitorAuthorityFence::current_process(),
            |_| true,
        )
        .unwrap();
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.set_update_drain(
            crate::IssueMonitorUpdateDrainReason::Auto,
            "9.110.0",
            "2026-10-05T17:00:24Z",
        );
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).unwrap();
        let prefs = crate::IssueMonitorPrefs::default();
        let hold = monitor_launch_admission_hold(None, &prefs)
            .unwrap()
            .unwrap();
        assert_eq!(hold["version"], "9.110.0");
        assert_eq!(
            hold["release"],
            "release.update.defer {\"version\":\"9.110.0\"}"
        );
        std::fs::write(gwt_core::paths::gwt_session_state_path(), "{").unwrap();
        let known = monitor_launch_admission_hold(Some(&other_repo), &prefs)
            .expect("optional holder-root lookup must not erase the known hold")
            .unwrap();
        assert_eq!(known["version"], "9.110.0");
        assert_eq!(known["project_state_path"], serde_json::json!(path));
        std::fs::remove_file(gwt_core::paths::gwt_session_state_path()).unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        assert_eq!(
            run_monitor_launch_now(&env, None, None, None, 5061, &mut out).unwrap(),
            1
        );
        let response: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(response["admission_hold"]["version"], "9.110.0");
        assert_eq!(response["admission_confirmed"], false);

        monitor.clear_update_drain();
        monitor.set_update_drain(
            crate::IssueMonitorUpdateDrainReason::Manual,
            "9.110.0",
            "2026-10-05T17:00:24Z",
        );
        let hold = monitor_launch_admission_hold(None, &monitor.prefs())
            .unwrap()
            .unwrap();
        assert_eq!(hold["release"], crate::UPDATE_DRAIN_RELEASE_OPERATION);
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).unwrap();
        let host_manual = monitor_launch_admission_hold(None, &prefs)
            .unwrap()
            .unwrap();
        assert_eq!(host_manual["release_scope"], "drain_owner_project");
        assert_eq!(host_manual["project_state_path"], serde_json::json!(path));
        drop(lease);
        assert!(
            monitor_launch_admission_hold(None, &prefs)
                .unwrap()
                .is_none(),
            "a stale same-PID fence cannot hold admission"
        );
        let authority_path = path.with_extension("authority.lock");
        std::fs::remove_file(&authority_path).unwrap();
        assert!(monitor_launch_admission_hold(None, &prefs)
            .unwrap()
            .is_none());
        assert!(
            !authority_path.exists(),
            "an admission probe must not create a daemon authority lock"
        );
    }

    #[test]
    fn issue_monitor_queue_list_exposes_saved_order_separately_from_urgent_display() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let env = crate::cli::TestEnv::new(repo.clone());
        let mut monitor = crate::IssueMonitorState::new(Default::default());
        monitor.terminal_queue_push(&[1, 2, 3], "operator", "2026-10-22T00:00:00Z");
        let mut prefs = serde_json::to_value(monitor.prefs()).unwrap();
        prefs["urgent_queue"]["grants"] = serde_json::json!({"3": {
            "label_present": true, "observed_at": "2026-10-22T00:00:00Z"
        }});
        let mut other = prefs["terminal_queues"][crate::process::current_hostname()].clone();
        other["entries"].as_array_mut().unwrap().reverse();
        prefs["terminal_queues"]["another-host"] = other;
        crate::save_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&repo),
            &serde_json::from_value(prefs).unwrap(),
        )
        .unwrap();
        for (terminal, expected) in [
            (None, serde_json::json!([1, 2, 3])),
            (Some("another-host"), serde_json::json!([3, 2, 1])),
            (Some("absent-host"), serde_json::json!([])),
        ] {
            let mut out = String::new();
            run_monitor_queue_list(&env, None, terminal, &mut out).unwrap();
            let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(listed["queue_order"], expected);
            if terminal.is_none() {
                assert_eq!(listed["entries"][0]["number"], 3);
            }
        }
        let saved =
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&repo))
                .unwrap();
        let token = monitor_queue_reply(&saved, None)["urgent_queue_token"].clone();
        assert!(token.as_str().is_some_and(|value| !value.is_empty()));
        for (field, value) in [
            ("limit", serde_json::json!(4)),
            ("demoted", serde_json::json!([3])),
            ("grants", serde_json::json!({})),
        ] {
            let mut changed = serde_json::to_value(&saved).unwrap();
            changed["urgent_queue"][field] = value;
            let changed = serde_json::from_value(changed).unwrap();
            assert_ne!(
                monitor_queue_reply(&changed, None)["urgent_queue_token"],
                token
            );
        }
        let mut unrelated = saved;
        unrelated.terminal_queues.clear();
        unrelated.priority_order = vec![42];
        unrelated.last_scan_at = Some("2026-10-22T00:01:00Z".into());
        assert_eq!(
            monitor_queue_reply(&unrelated, Some("another-host"))["urgent_queue_token"],
            token
        );
    }

    #[test]
    fn issue_monitor_queue_adopt_moves_retired_host_and_releases_its_schedule() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::new(Default::default());
        monitor.terminal_queue_push(&[41], "operator", "2026-11-11T00:00:00Z");
        let host = crate::process::current_hostname();
        let mut prefs = monitor.prefs();
        let queue = prefs.terminal_queues.remove(&host).unwrap();
        prefs
            .terminal_queues
            .insert("retired-host".into(), queue.clone());
        let mut unrelated = queue;
        unrelated.entries[0].number = 42;
        prefs
            .terminal_queues
            .insert("unrelated-host".into(), unrelated);
        prefs.agent_issue_schedule.reservations = vec![
            crate::issue_monitor::AgentIssueReservation {
                host_id: "retired-host".into(),
                agent_member_id: "member".into(),
                issue_number: 41,
                reason: crate::issue_monitor::AgentScheduleReason::QueueOrder,
            },
            crate::issue_monitor::AgentIssueReservation {
                host_id: "unrelated-host".into(),
                agent_member_id: "other-member".into(),
                issue_number: 42,
                reason: crate::issue_monitor::AgentScheduleReason::QueueOrder,
            },
        ];
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        let mut env = crate::cli::TestEnv::new(repo);
        let super::super::CliCommand::Issue(command) =
            super::super::json_envelope::parse_operation(
                "issue.monitor.queue.adopt",
                &serde_json::json!({"terminal":"retired-host"}),
            )
            .expect("canonical retired-host adoption")
        else {
            panic!("expected Issue command")
        };
        let mut output = String::new();
        run(&mut env, command, &mut output).unwrap();
        let saved = crate::load_issue_monitor_prefs(&path).unwrap();
        assert!(!saved.terminal_queues.contains_key("retired-host"));
        assert_eq!(saved.terminal_queues[&host].entries[0].number, 41);
        assert_eq!(
            saved.terminal_queues["unrelated-host"],
            prefs.terminal_queues["unrelated-host"]
        );
        assert_eq!(
            saved.agent_issue_schedule.reservations,
            prefs.agent_issue_schedule.reservations[1..]
        );
        let reply: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(reply["adopted"], 1);
    }

    #[test]
    fn issue_monitor_queue_remove_all_terminals_preserves_unrelated_entries() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::new(Default::default());
        monitor.terminal_queue_push(&[1, 2, 3], "operator", "2026-10-22T00:00:00Z");
        let mut prefs = monitor.prefs();
        let remote = prefs.terminal_queues[&crate::process::current_hostname()].clone();
        prefs
            .terminal_queues
            .insert("orphan-host".into(), remote.clone());
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let super::super::CliCommand::Issue(command) = super::super::json_envelope::parse_operation(
            "issue.monitor.queue.remove",
            &serde_json::json!({"numbers":[1,3,4], "all_terminals":true, "expected_queue_order":[1,2,3]}),
        ).unwrap() else { panic!("expected Issue command") };
        run(&mut env, command, &mut String::new()).unwrap();
        let saved = crate::load_issue_monitor_prefs(&path).unwrap();
        for (host, queue) in &saved.terminal_queues {
            assert_eq!(
                queue
                    .entries
                    .iter()
                    .map(|entry| entry.number)
                    .collect::<Vec<_>>(),
                vec![2]
            );
            assert_eq!(
                saved.terminal_queue_exclusions[host],
                [1, 3, 4].into_iter().collect()
            );
        }
        assert_eq!(
            saved.terminal_queues["orphan-host"].last_seen_at,
            remote.last_seen_at
        );
    }

    #[test]
    fn issue_monitor_queue_compare_and_set_preserves_unseen_updates() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::new(Default::default());
        monitor.terminal_queue_push(&[1, 2, 3], "operator", "2026-10-22T00:00:00Z");
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut invoke = |operation, params| {
            let super::super::CliCommand::Issue(command) =
                super::super::json_envelope::parse_operation(operation, &params).unwrap()
            else {
                panic!("expected Issue command")
            };
            let mut out = String::new();
            let result = run(&mut env, command, &mut out);
            if result.is_err() {
                assert!(out.is_empty());
            }
            result
        };
        let before = std::fs::read(&path).unwrap();
        for (operation, params) in [
            (
                "issue.monitor.queue.move",
                serde_json::json!({
                    "number":3, "position":0, "expected_queue_order":[1,3,2]
                }),
            ),
            (
                "issue.monitor.queue.remove",
                serde_json::json!({
                    "numbers":[1], "expected_queue_order":[]
                }),
            ),
        ] {
            let error = invoke(operation, params).expect_err("stale queue must be refused");
            assert!(error.to_string().contains("queue_order changed"), "{error}");
            assert!(
                error.to_string().contains("issue.monitor.queue.list"),
                "{error}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        invoke(
            "issue.monitor.queue.move",
            serde_json::json!({
                "number":3, "position":0, "expected_queue_order":[1,2,3]
            }),
        )
        .unwrap();
        assert_eq!(queued_numbers(&repo), vec![3, 1, 2]);
        invoke(
            "issue.monitor.queue.remove",
            serde_json::json!({
                "numbers":[1], "expected_queue_order":[3,1,2]
            }),
        )
        .unwrap();
        assert_eq!(queued_numbers(&repo), vec![3, 2]);
        invoke(
            "issue.monitor.queue.move",
            serde_json::json!({
                "number":2, "position":0
            }),
        )
        .unwrap();
        assert_eq!(queued_numbers(&repo), vec![2, 3]);
        invoke(
            "issue.monitor.queue.remove",
            serde_json::json!({"numbers":[3,2]}),
        )
        .unwrap();
        invoke(
            "issue.monitor.queue.remove",
            serde_json::json!({
                "numbers":[], "expected_queue_order":[]
            }),
        )
        .unwrap();
        assert!(queued_numbers(&repo).is_empty());
    }

    // ---- Issue #4819: `queue.push` must never refuse silently ----

    #[test]
    fn urgent_queue_controls_survive_a_stale_scan_and_do_not_rewrite_normal_order() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.terminal_queue_push(&[1, 2], "operator", "2026-10-03T00:00:00Z");
        let candidate = crate::IssueMonitorIssue {
            author_login: None,
            number: 2,
            title: "urgent".to_string(),
            labels: vec!["urgent".to_string()],
            state: crate::IssueMonitorIssueState::Open,
            body: None,
            url: None,
            readiness: crate::IssueMonitorReadiness::NotApplicable,
            updated_at: Some("2026-10-03T00:00:00Z".to_string()),
        };
        crate::scan_issue_monitor_candidates(
            &mut monitor,
            std::slice::from_ref(&candidate),
            "2026-10-03T00:00:00Z",
        );
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let observed_token = monitor.prefs().config_token();
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            prefs.urgent_queue.limit = 3;
            Ok(())
        })
        .unwrap();
        let before = std::fs::read(&prefs_path).unwrap();
        let mut invoke = |token: String| {
            let command = crate::cli::json_envelope::parse_operation(
                "issue.monitor.queue.urgent_limit",
                &serde_json::json!({"limit": 0, "expected_config_token": token}),
            )
            .unwrap();
            let crate::cli::CliCommand::Issue(command) = command else {
                panic!("issue command")
            };
            let mut out = String::new();
            let result = run(&mut env, command, &mut out);
            (result, out)
        };
        let (result, out) = invoke(observed_token);
        let error = result.expect_err("stale urgent limit must refuse");
        assert!(error.to_string().contains("config changed"), "{error}");
        assert!(
            error.to_string().contains("issue.monitor.status"),
            "{error}"
        );
        assert!(out.is_empty());
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
        let fresh = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        let (result, out) = invoke(fresh.config_token());
        assert_eq!(result.unwrap(), 0);
        let saved = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        let reply: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(saved.urgent_queue.limit, 0);
        assert_eq!(saved.urgent_queue.grants, fresh.urgent_queue.grants);
        assert_eq!(saved.terminal_queues, fresh.terminal_queues);
        assert_eq!(reply["urgent_limit"], 0);
        assert_eq!(reply["queue_order"], serde_json::json!([1, 2]));
        assert_eq!(reply["entries"][1]["kind"], "issue");
        assert_eq!(reply["saved_config"], saved.config_observation());
        assert_eq!(reply["config_token"], saved.config_token());
        let demote_token = reply["urgent_queue_token"].clone();
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            prefs.urgent_queue.grants.get_mut(&2).unwrap().assigned_by = Some("new-actor".into());
            Ok(())
        })
        .unwrap();
        let before_demote = std::fs::read(&prefs_path).unwrap();
        let mut demote = |token: serde_json::Value| {
            let crate::cli::CliCommand::Issue(command) =
                crate::cli::json_envelope::parse_operation(
                    "issue.monitor.queue.demote",
                    &serde_json::json!({"number": 2, "expected_urgent_queue_token": token}),
                )
                .unwrap()
            else {
                panic!("demote command")
            };
            let mut out = String::new();
            (run(&mut env, command, &mut out), out)
        };
        let (result, out) = demote(demote_token);
        let error = result.expect_err("unseen urgent assignment must refuse demotion");
        assert!(
            error.to_string().contains("urgent queue changed"),
            "{error}"
        );
        assert!(
            error.to_string().contains("issue.monitor.queue.list"),
            "{error}"
        );
        assert!(out.is_empty());
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before_demote);
        let fresh = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        let (result, out) = demote(monitor_queue_reply(&fresh, None)["urgent_queue_token"].clone());
        assert_eq!(result.unwrap(), 0);
        let demoted = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        assert!(demoted.urgent_queue.demoted.contains(&2));
        assert_eq!(demoted.terminal_queues, fresh.terminal_queues);
        assert_eq!(demoted.urgent_queue.grants, fresh.urgent_queue.grants);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap(),
            monitor_queue_reply(&demoted, None)
        );
        for (operation, params) in [
            (
                "issue.monitor.queue.urgent_limit",
                serde_json::json!({"limit": 0}),
            ),
            (
                "issue.monitor.queue.demote",
                serde_json::json!({"number": 2}),
            ),
            (
                "issue.monitor.queue.urgent_limit",
                serde_json::json!({"limit": 2}),
            ),
        ] {
            env.stdin =
                serde_json::json!({"schema_version":1,"operation":operation,"params":params})
                    .to_string();
            env.stdout.clear();
            assert_eq!(
                crate::cli::json_envelope::dispatch(&mut env, "gwtd"),
                0,
                "{operation}"
            );
        }
        let disk = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        monitor.rebase_daemon_driver_prefs(&disk);
        crate::scan_issue_monitor_candidates(&mut monitor, &[candidate], "2026-10-03T00:01:00Z");
        let view = monitor.urgent_queue_projection(&crate::process::current_hostname());
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            view.entries[1].priority_reason.as_deref(),
            Some("pm_demoted")
        );
        assert_eq!(view.urgent_count, 0);
    }

    #[test]
    fn urgent_queue_positioned_push_preserves_other_normal_entries() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut monitor = crate::IssueMonitorState::new(Default::default());
        monitor.terminal_queue_push(&[1, 2, 3], "operator", "2026-10-03T00:00:00Z");
        let mut prefs = serde_json::to_value(monitor.prefs()).unwrap();
        prefs["urgent_queue"]["grants"] = serde_json::json!({"3": {
            "label_present": true, "observed_at": "2026-10-03T00:00:00Z",
            "issue_updated_at": null, "assigned_by": null, "assigned_at": null
        }});
        crate::save_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&repo),
            &serde_json::from_value(prefs).unwrap(),
        )
        .unwrap();
        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorQueuePush {
                    project_root: None,
                    issue_numbers: vec![4],
                    position: Some(3),
                    force: false,
                    agent_member_id: None,
                },
                &mut out
            )
            .unwrap(),
            0
        );
        assert_eq!(queued_numbers(&repo), vec![1, 2, 3, 4]);
    }

    #[test]
    fn urgent_queue_create_and_label_confirm_membership_and_github_assignment() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let mut env = crate::cli::TestEnv::new(repo);
        for number in 1..=3 {
            if number == 2 {
                env.client.set_label_assignment(
                    IssueNumber(number),
                    "urgent",
                    Some(gwt_github::client::LabelAssignment {
                        actor: Some("alice".to_string()),
                        created_at: "2026-10-03T00:00:00Z".to_string(),
                    }),
                );
            }
            let mut out = String::new();
            assert_eq!(
                run(
                    &mut env,
                    IssueCommand::CreateBody {
                        owner_check: None,
                        theme_check: None,
                        title: format!("issue {number}"),
                        body: String::new(),
                        labels: if number == 2 {
                            vec!["urgent".to_string()]
                        } else {
                            Vec::new()
                        },
                    },
                    &mut out
                )
                .unwrap(),
                0
            );
            if number == 1 {
                assert_eq!(run_queue_push(&mut env, vec![1], false).0, 0);
            }
            if number == 2 {
                assert!(
                    out.contains("accepted"),
                    "creation must confirm the urgent enqueue: {out}"
                );
            }
        }
        env.client.set_label_assignment(
            IssueNumber(3),
            "urgent",
            Some(gwt_github::client::LabelAssignment {
                actor: Some("bob".to_string()),
                created_at: "2026-10-03T00:01:00Z".to_string(),
            }),
        );
        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::Label {
                    number: 3,
                    action: IssueLabelAction::Add,
                    labels: vec!["urgent".to_string()],
                    confirm_queue: false,
                    confirm_auto_merge: false,
                },
                &mut out
            )
            .unwrap(),
            0
        );
        let labeled: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(labeled["urgent_queue"]["accepted"], serde_json::json!([3]));
        out.clear();
        run_monitor_queue_list(&env, None, None, &mut out).unwrap();
        let mut listed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(listed["entries"][0]["number"], 2);
        assert_eq!(listed["entries"][0]["assigned_by"], "alice");
        assert_eq!(listed["entries"][1]["assigned_at"], "2026-10-03T00:01:00Z");
        listed.as_object_mut().unwrap().remove("queue_order");
        listed.as_object_mut().unwrap().remove("urgent_queue_token");
        out.clear();
        run_monitor_status(&env, None, &mut out).unwrap();
        let status: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            status["urgent_queue"], listed,
            "both JSON surfaces share ordering and evidence"
        );
    }

    fn init_monitor_test_repository(repo: &Path, origin: &str) {
        if repo.join(".git").exists() {
            return;
        }
        for args in [
            vec!["init", "--quiet"],
            vec!["remote", "add", "origin", origin],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(repo)
                .output()
                .expect("git fixture");
            assert!(
                output.status.success(),
                "git fixture: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    /// Seed one open Issue carrying the queue label and, optionally, a claim
    /// comment owned by somebody other than this process.
    fn queue_push_issue(
        env: &mut crate::cli::TestEnv,
        number: u64,
        foreign_claim_expires_at: Option<&str>,
    ) {
        init_monitor_test_repository(env.repo_path(), "https://github.com/example/repo.git");
        let updated_at = UpdatedAt::new("2026-09-30T09:00:00Z");
        let comments = foreign_claim_expires_at
            .map(|expires_at| {
                let claim = gwt_github::issue_auto_claim::ClaimComment {
                    comment_id: None,
                    claim_id: format!("gwt-queue:{number}:seeded"),
                    // current_claim_owner() embeds this process id, so any
                    // literal owner here is a different owner.
                    owner: "other-host:other-user:1".to_string(),
                    issue_number: number,
                    status: gwt_github::issue_auto_claim::ClaimStatus::Queued,
                    heartbeat_at: "2026-09-30T09:00:00Z".to_string(),
                    expires_at: expires_at.to_string(),
                    launched_work_id: None,
                };
                vec![CommentSnapshot {
                    id: CommentId(9100 + number),
                    body: gwt_github::issue_auto_claim::render_claim_comment(&claim),
                    updated_at: updated_at.clone(),
                }]
            })
            .unwrap_or_default();
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: IssueNumber(number),
            title: format!("issue {number}"),
            body: String::new(),
            labels: vec![gwt_github::issue_auto_claim::QUEUED_LABEL.to_string()],
            state: IssueState::Open,
            updated_at,
            comments,
        });
    }

    fn run_queue_push(
        env: &mut crate::cli::TestEnv,
        numbers: Vec<u64>,
        force: bool,
    ) -> (i32, serde_json::Value) {
        let mut out = String::new();
        let code = run(
            env,
            IssueCommand::MonitorQueuePush {
                project_root: None,
                issue_numbers: numbers,
                position: None,
                force,
                agent_member_id: None,
            },
            &mut out,
        )
        .expect("queue push answers");
        let payload =
            serde_json::from_str::<serde_json::Value>(out.trim()).expect("queue push payload");
        (code, payload)
    }

    fn queued_numbers(repo: &std::path::Path) -> Vec<u64> {
        let path = crate::issue_monitor_prefs_path_for_repo_path(repo);
        let prefs = crate::load_issue_monitor_prefs(&path).expect("prefs");
        prefs
            .terminal_queues
            .get(&crate::process::current_hostname())
            .map(|queue| {
                queue
                    .entries
                    .iter()
                    .map(|entry| entry.number)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    #[test]
    fn issue_8526_autonomous_pm_fills_the_queue_but_takes_nothing_over() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 42, None);
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&repo),
            crate::pm_registry::PmRegistration {
                session_id: "queue-pm".into(),
                agent_id: "codex".into(),
                worktree_path: repo.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let _pm = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "queue-pm",
        );
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let prefs = crate::IssueMonitorPrefs {
            autonomous_mode: true,
            ..Default::default()
        };
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        let before = std::fs::read(&path).unwrap();
        let calls_before = env.client.call_log();
        for (command, needle) in [
            (
                IssueCommand::MonitorQueuePush {
                    project_root: None,
                    issue_numbers: vec![42],
                    position: None,
                    force: true,
                    agent_member_id: None,
                },
                "push without force",
            ),
            (
                IssueCommand::MonitorQueueRemove {
                    project_root: None,
                    expected_queue_order: None,
                    issue_numbers: vec![42],
                    all_terminals: false,
                },
                "expected_queue_order",
            ),
            (
                IssueCommand::MonitorQueueRemove {
                    project_root: None,
                    expected_queue_order: Some(vec![]),
                    issue_numbers: vec![42],
                    all_terminals: true,
                },
                "other terminals",
            ),
        ] {
            let message = run(&mut env, command, &mut String::new())
                .expect_err("these stay with a person")
                .to_string();
            assert!(message.contains("autonomous"), "{message}");
            assert!(message.contains(needle), "{message}");
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        assert_eq!(env.client.call_log(), calls_before);
        // Issue #8526: the PM registers the order itself.
        assert_eq!(run_queue_push(&mut env, vec![42], false).0, 0);
        assert_eq!(queued_numbers(&repo), vec![42]);
        run_monitor_queue_remove(&env, None, Some(&[42]), &[42], false, &mut String::new())
            .unwrap();
        assert!(queued_numbers(&repo).is_empty());
        // The same registered PM retains manual admission with autonomous OFF.
        crate::save_issue_monitor_prefs(&path, &crate::IssueMonitorPrefs::default()).unwrap();
        assert_eq!(run_queue_push(&mut env, vec![42], false).0, 0);
        // A non-PM/owner caller keeps autonomous admission and removal.
        let _owner = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "owner-session",
        );
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        assert_eq!(run_queue_push(&mut env, vec![42], false).0, 0);
        assert_eq!(queued_numbers(&repo), vec![42]);
        run_monitor_queue_remove(&env, None, None, &[42], false, &mut String::new()).unwrap();
        assert!(queued_numbers(&repo).is_empty());
    }

    /// Issue #8526: the PM queues an Issue and names its member in one call. An
    /// agent Session that is not the PM may read plans, not decide them.
    #[test]
    fn issue_8526_only_the_pm_or_a_person_assigns_members() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 42, None);
        let roster = crate::agent_names::mutate_project_roster(
            &repo,
            &gwt_core::paths::gwt_sessions_dir(),
            crate::agent_names::AgentRosterAction::Resize { size: 1 },
            None,
        )
        .unwrap();
        let member = roster.members[0].agent_member_id.clone();
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&repo),
            crate::pm_registry::PmRegistration {
                session_id: "queue-pm".into(),
                agent_id: "codex".into(),
                worktree_path: repo.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let push = |agent_member_id: &str| IssueCommand::MonitorQueuePush {
            project_root: None,
            issue_numbers: vec![42],
            position: None,
            force: false,
            agent_member_id: Some(agent_member_id.into()),
        };
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        {
            let _worker = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                "worker-session",
            );
            let error = run(&mut env, push(&member), &mut String::new()).unwrap_err();
            assert!(error.to_string().contains("only the registered project PM"));
            let error = run(
                &mut env,
                IssueCommand::MonitorSchedule {
                    project_root: None,
                    action: crate::issue_monitor::AgentScheduleAction::Assign {
                        issue_number: 42,
                        member_id: member.clone(),
                        expected_roster_revision: 0,
                        expected_queue_revision: String::new(),
                        expected_schedule_revision: 0,
                    },
                },
                &mut String::new(),
            )
            .unwrap_err();
            assert!(error.to_string().contains("only the registered project PM"));
        }
        assert!(queued_numbers(&repo).is_empty());
        let _pm = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "queue-pm",
        );
        let calls = env.client.call_log();
        assert!(run(&mut env, push("nobody"), &mut String::new()).is_err());
        assert_eq!(
            env.client.call_log(),
            calls,
            "an unknown member is refused before a claim is published"
        );
        assert_eq!(run(&mut env, push(&member), &mut String::new()).unwrap(), 0);
        let saved = crate::load_issue_monitor_prefs(&path).unwrap();
        assert_eq!(
            saved
                .agent_issue_schedule
                .decisions
                .iter()
                .map(|decision| (
                    decision.issue_number,
                    decision.agent_member_id.as_str(),
                    decision.decided_by
                ))
                .collect::<Vec<_>>(),
            vec![(
                42,
                member.as_str(),
                crate::issue_monitor::AgentAssignmentDecider::Pm
            )]
        );
    }

    #[test]
    fn upstream_feedback_refuses_queue_markers_and_launch_priority_before_mutation() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_monitor_test_repository(&repo, "https://github.com/akiojin/gwt.git");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        for (number, author, raw) in [
            (481001, "akiojin", true),
            (481002, "external", false),
            (481003, "akiojin", false),
        ] {
            queue_push_issue(&mut env, number, None);
            let gwt_github::client::FetchResult::Updated(mut snapshot) =
                env.client.fetch(IssueNumber(number), None).unwrap()
            else {
                unreachable!()
            };
            snapshot.author_login = Some(author.into());
            if raw {
                snapshot.body = "<!-- gwt-feedback:raw -->".into();
            }
            env.client.seed(snapshot);
        }
        let (code, result) = run_queue_push(&mut env, vec![481001, 481002, 481003], true);
        assert_eq!(code, 1);
        assert_eq!(result["accepted"], serde_json::json!([481003]));
        assert_eq!(result["refused"], serde_json::json!([481001, 481002]));
        assert!(env.client.comments(IssueNumber(481001)).is_empty());
        assert!(env.client.comments(IssueNumber(481002)).is_empty());
        assert_eq!(queued_numbers(&repo), vec![481003]);
        let before =
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&repo))
                .unwrap();
        let mut out = String::new();
        assert_eq!(
            run_monitor_launch_now(&env, None, None, None, 481002, &mut out).unwrap(),
            1
        );
        let refused: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(refused["priority_updated"], false);
        assert!(refused["detail"].as_str().unwrap().contains("PM triage"));
        assert_eq!(
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&repo))
                .unwrap(),
            before
        );
        let gwt_github::client::FetchResult::Updated(evidence) =
            env.client.fetch(IssueNumber(481003), None).unwrap()
        else {
            unreachable!()
        };
        for (name, origin) in [
            ("other-client", Some("https://github.com/example/repo.git")),
            ("unknown-client", None),
        ] {
            let client_repo = tmp.path().join(name);
            std::fs::create_dir_all(&client_repo).unwrap();
            if let Some(origin) = origin {
                init_monitor_test_repository(&client_repo, origin);
            }
            let client_env = crate::cli::TestEnv::new(client_repo);
            client_env.client.seed(evidence.clone());
            let calls = client_env.client.call_log();
            let mut queue_out = String::new();
            assert_eq!(
                run_monitor_queue_push(
                    &client_env,
                    Some(&repo),
                    &[481003],
                    Some(0),
                    true,
                    None,
                    &mut queue_out
                )
                .unwrap(),
                1
            );
            let refused: serde_json::Value = serde_json::from_str(&queue_out).unwrap();
            assert_eq!(refused["accepted"], serde_json::json!([]));
            assert_eq!(refused["refused"], serde_json::json!([481003]));
            let mut launch_out = String::new();
            assert_eq!(
                run_monitor_launch_now(
                    &client_env,
                    Some(&repo),
                    None,
                    None,
                    481003,
                    &mut launch_out
                )
                .unwrap(),
                1
            );
            let refused: serde_json::Value = serde_json::from_str(&launch_out).unwrap();
            assert_eq!(refused["priority_updated"], false);
            assert_eq!(
                client_env.client.call_log(),
                calls,
                "mismatched evidence must not be fetched or mutated"
            );
            assert_eq!(
                crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
                    &repo
                ))
                .unwrap(),
                before
            );
        }
    }

    /// Scheduler FR-040 / AC-007: an Issue that only groups others is refused
    /// with the reason, before anything is written to GitHub.
    #[test]
    fn queue_push_refuses_an_issue_that_only_groups_others() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 4803, None);
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: IssueNumber(4900),
            title: "theme".into(),
            body: "## Acceptance Criteria\n- [ ] AC-1: every child is done\n".into(),
            labels: vec![gwt_github::client::THEME_LABEL.to_string()],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-12-24T09:00:00Z"),
            comments: Vec::new(),
        });

        let (code, payload) = run_queue_push(&mut env, vec![4900, 4803], false);

        assert_eq!(code, 1);
        assert_eq!(payload["accepted"], serde_json::json!([4803]));
        let refusal = &payload["results"][0];
        assert_eq!(refusal["number"], 4900);
        assert!(refusal.to_string().contains("groups_issues"), "{refusal}");
        assert!(
            refusal.to_string().contains("queue the Issues under it"),
            "{refusal}"
        );
        assert_eq!(queued_numbers(&repo), vec![4803]);
    }

    /// Issue #4819 AC-4 / AC-1 / AC-3: the 2026-09-30 observation. #4803 and
    /// #4812 were pushed in one call; #4803 landed in the queue and #4812 did
    /// not, and the operation answered `ok: true` with no reason either time.
    /// Before the fix this test sees exit code 0 and no mention of #4812.
    #[test]
    fn queue_push_names_the_issue_a_live_foreign_claim_refused() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 4803, None);
        queue_push_issue(&mut env, 4812, Some("2999-01-01T00:00:00Z"));

        let (code, payload) = run_queue_push(&mut env, vec![4812, 4803], false);

        assert_eq!(code, 1, "a refused number must not answer ok: true");
        assert_eq!(payload["refused"], serde_json::json!([4812]));
        assert_eq!(payload["accepted"], serde_json::json!([4803]));
        let refusal = payload["results"]
            .as_array()
            .expect("results array")
            .iter()
            .find(|result| result["number"] == 4812)
            .expect("the refused number is named in results")
            .clone();
        assert_eq!(refusal["accepted"], serde_json::json!(false));
        assert_eq!(
            refusal["refusal_code"],
            serde_json::json!("claimed_by_other_owner")
        );
        let detail = refusal["refusal_detail"]
            .as_str()
            .expect("a refusal carries its reason");
        assert!(
            detail.contains("other-host:other-user:1") && detail.contains("force: true"),
            "the reason names the holder and the override: {detail}"
        );
        assert_eq!(
            queued_numbers(&repo),
            vec![4803],
            "the accepted number is queued and the refused one is not"
        );
        // #4831 AC-7: granting urgent succeeds remotely, but must not hide
        // the same enqueue refusal or suggest recreating the Issue.
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::Label {
                number: 4812,
                action: IssueLabelAction::Add,
                labels: vec!["urgent".to_string()],
                confirm_queue: false,
                confirm_auto_merge: false,
            },
            &mut out,
        )
        .unwrap();
        let labeled: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(code, 1);
        assert_eq!(
            labeled["urgent_queue"]["refused"],
            serde_json::json!([4812])
        );
        assert_eq!(labeled["retry_operation"], "issue.monitor.queue.push");
        assert_eq!(queued_numbers(&repo), vec![4803]);
    }

    /// Issue #4819 AC-5: the queue claim carries a 15-minute lease, so an
    /// expired one is not a refusal. This is the asymmetry that made
    /// `launch_now` admit an Issue `queue.push` kept declining.
    #[test]
    fn queue_push_admits_an_issue_whose_foreign_claim_lease_ran_out() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 4812, Some("2020-01-01T00:00:00Z"));

        let (code, payload) = run_queue_push(&mut env, vec![4812], false);

        assert_eq!(code, 0, "an expired lease blocks nothing");
        assert_eq!(payload["refused"], serde_json::json!([]));
        assert_eq!(queued_numbers(&repo), vec![4812]);
    }

    /// Issue #4819 AC-2: `force` is the documented override, and taking the
    /// Issue over is an acceptance, not a refusal.
    #[test]
    fn queue_push_with_force_takes_over_a_live_foreign_claim() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 4812, Some("2999-01-01T00:00:00Z"));

        let (code, payload) = run_queue_push(&mut env, vec![4812], true);

        assert_eq!(code, 0);
        assert_eq!(payload["refused"], serde_json::json!([]));
        assert_eq!(queued_numbers(&repo), vec![4812]);
    }

    /// Issue #8531 AC-1/AC-2: Auto-refill had already selected these Issues, so
    /// the push answered `accepted` while leaving them displaceable, and the
    /// next scan replaced them with better-ranked candidates.
    #[test]
    fn issue_8531_accepted_pushes_survive_later_pushes_and_scans() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        for number in [10, 11, 19, 20] {
            queue_push_issue(&mut env, number, None);
        }
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &path,
            &crate::IssueMonitorPrefs {
                terminal_queue_auto_refill: true,
                terminal_queue_auto_refill_limit: 3,
                ..Default::default()
            },
        )
        .expect("seed prefs");
        let scan = |numbers: &[u64], priority: &[u64], now: &str| {
            let issues = numbers
                .iter()
                .map(|number| crate::IssueMonitorIssue {
                    author_login: None,
                    number: *number,
                    title: format!("issue {number}"),
                    labels: vec!["gwt-queued".to_string()],
                    state: crate::IssueMonitorIssueState::Open,
                    readiness: crate::IssueMonitorReadiness::NotApplicable,
                    body: None,
                    url: None,
                    updated_at: None,
                })
                .collect::<Vec<_>>();
            crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
                let mut monitor = crate::IssueMonitorState::with_prefs(
                    crate::IssueMonitorConfig::default(),
                    prefs.clone(),
                );
                monitor.set_source_repository(Some(("example", "repo")));
                if !priority.is_empty() {
                    monitor.set_priority_order(priority.to_vec());
                }
                crate::scan_issue_monitor_candidates(&mut monitor, &issues, now);
                *prefs = monitor.prefs();
                Ok(())
            })
            .expect("scan commit");
        };

        scan(&[10, 11, 19], &[], "2026-12-11T06:20:00Z");
        assert_eq!(queued_numbers(&repo), vec![10, 11, 19], "auto-refilled");
        assert_eq!(run_queue_push(&mut env, vec![10, 11], false).0, 0);
        // A later push of other Issues, then a scan that ranks three
        // unselected candidates above everything already queued.
        assert_eq!(run_queue_push(&mut env, vec![19, 20], false).0, 0);
        scan(
            &[1, 2, 3, 10, 11, 19, 20],
            &[1, 2, 3],
            "2026-12-11T06:51:00Z",
        );

        assert_eq!(
            queued_numbers(&repo),
            vec![10, 11, 19, 20],
            "a scan may displace only its own selections"
        );
    }

    /// Issue #8531: `queued_by` is what Auto-refill reads to tell its own
    /// selections from an explicit admission, so the push must take it over
    /// and leave the entry's queue age alone.
    #[test]
    fn issue_8531_push_takes_over_an_auto_refill_selection() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 8519, None);
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let entry =
            |number: u64, queued_by: &str| crate::issue_monitor::IssueMonitorTerminalQueueEntry {
                number,
                queued_at: "2026-12-11T06:20:00Z".to_string(),
                queued_by: queued_by.to_string(),
                ..Default::default()
            };
        let mut prefs = crate::IssueMonitorPrefs::default();
        prefs
            .terminal_queues
            .entry(crate::process::current_hostname())
            .or_default()
            .entries = vec![entry(8519, "auto-refill"), entry(8520, "auto-refill")];
        crate::save_issue_monitor_prefs(&path, &prefs).expect("seed prefs");

        assert_eq!(run_queue_push(&mut env, vec![8519], false).0, 0);

        let saved = crate::load_issue_monitor_prefs(&path).expect("prefs");
        assert_eq!(
            saved.terminal_queues[&crate::process::current_hostname()].entries,
            vec![entry(8519, "operation"), entry(8520, "auto-refill")]
        );
    }

    /// Issue #8531 AC-3: each gwtd invocation is a new pid, so the queued claim
    /// an earlier push wrote belongs to the same pusher.
    #[test]
    fn issue_8531_push_is_not_refused_by_an_earlier_gwtd_process_of_the_same_user() {
        use gwt_github::issue_auto_claim::{render_claim_comment, ClaimComment, ClaimStatus};
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mine = crate::process::current_claim_owner();
        let (host_user, _) = mine.rsplit_once(':').expect("host:user:pid");
        let earlier_pid = format!("{host_user}:{}", u64::from(std::process::id()) + 1);
        let (host, _) = host_user.split_once(':').expect("host:user");
        let other_user = format!("{host}:somebody-else:1");
        for (number, owner, status) in [
            (8525, &earlier_pid, ClaimStatus::Queued),
            (8526, &earlier_pid, ClaimStatus::Active),
            (8527, &other_user, ClaimStatus::Queued),
        ] {
            queue_push_issue(&mut env, number, Some("2999-01-01T00:00:00Z"));
            let gwt_github::client::FetchResult::Updated(mut snapshot) =
                env.client.fetch(IssueNumber(number), None).unwrap()
            else {
                unreachable!()
            };
            snapshot.comments[0].body = render_claim_comment(&ClaimComment {
                comment_id: None,
                claim_id: format!("claim:{number}"),
                owner: owner.clone(),
                issue_number: number,
                status,
                heartbeat_at: "2026-12-11T06:49:51Z".to_string(),
                expires_at: "2999-01-01T00:00:00Z".to_string(),
                launched_work_id: None,
            });
            env.client.seed(snapshot);
        }

        let (code, payload) = run_queue_push(&mut env, vec![8525, 8526, 8527], false);

        assert_eq!(payload["accepted"], serde_json::json!([8525]));
        assert_eq!(
            payload["refused"],
            serde_json::json!([8526, 8527]),
            "a live launch and another user's claim still refuse"
        );
        assert_eq!(code, 1);
        assert_eq!(queued_numbers(&repo), vec![8525]);
    }

    #[test]
    fn issue_6689_queue_push_releases_a_cold_timeout_failure() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let test_home = gwt_config::home::user_home().expect("isolated test home");
        std::fs::create_dir_all(&test_home).expect("test home dir");
        let tmp = TempDir::new_in(test_home).expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 6689, None);
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &path,
            &crate::IssueMonitorPrefs {
                autonomous_mode: true,
                failed_issues: vec![crate::issue_monitor::IssueMonitorFailedIssue {
                    issue_number: 6689,
                    message: "Launch timed out: no window was created within 120s".to_string(),
                    window_id: None,
                }],
                ..Default::default()
            },
        )
        .expect("seed historical failure");
        let (code, _) = run_queue_push(&mut env, vec![6689], false);
        assert_eq!(code, 0);
        let prefs = crate::load_issue_monitor_prefs(&path).expect("saved prefs");
        assert!(
            prefs.failed_issues.is_empty(),
            "queue.push must release the old failure immediately"
        );
        assert_eq!(prefs.autonomous_records[0].attempts, 1);
        assert_eq!(prefs.released_failures.len(), 1);
    }

    /// #5133 AC-1/AC-4: queue.push and the Monitor run in different processes.
    #[test]
    fn queue_push_claim_launches_on_the_next_scan_from_another_monitor_pid() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let test_home = gwt_config::home::user_home().expect("isolated test home");
        std::fs::create_dir_all(&test_home).expect("test home dir");
        let tmp = TempDir::new_in(test_home).expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        queue_push_issue(&mut env, 5133, None);
        let (code, payload) = run_queue_push(&mut env, vec![5133], false);
        assert_eq!(code, 0, "queue.push refused: {payload}");
        let claims = gwt_github::issue_auto_claim::extract_claim_comments(
            &env.client.comments(IssueNumber(5133)),
        );
        let queued = claims.first().expect("queue.push wrote a claim");
        assert_eq!(queued.owner, crate::process::current_claim_owner());
        let (host_user, _) = queued.owner.rsplit_once(':').expect("host:user:pid");
        let monitor_owner = format!("{host_user}:{}", u64::from(std::process::id()) + 1);
        let mut prefs =
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&repo))
                .expect("persisted queue");
        prefs.enabled = true;
        prefs.max_active_agents_mode = crate::issue_monitor::IssueMonitorMaxActiveMode::Manual;
        let mut monitor =
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        monitor.set_source_repository(Some(("example", "repo")));
        monitor.set_gui_connected(true);
        let now = queued.heartbeat_at.as_str();
        crate::scan_issue_monitor_candidates_with_provenance(
            &mut monitor,
            &[crate::IssueMonitorIssue {
                author_login: None,
                number: 5133,
                title: "queued issue".to_string(),
                labels: vec!["bug".to_string(), "gwt-queued".to_string()],
                state: crate::IssueMonitorIssueState::Open,
                readiness: crate::IssueMonitorReadiness::NotApplicable,
                body: None,
                url: None,
                updated_at: None,
            }],
            crate::IssueMonitorCandidateSource::Live,
            &repo,
            now,
        );
        let launches = monitor.claim_next_launch_requests(&env.client, &monitor_owner, now);
        assert_eq!(launches.len(), 1, "our live queue claim must permit launch");
        assert_eq!(launches[0].issue_number, 5133);
        assert_eq!(
            monitor.inbox_item(5133).expect("inbox row").state,
            crate::MonitorInboxState::Launching
        );
        assert_eq!(
            monitor.agent_status_at(now).last_scan_at.as_deref(),
            Some(now)
        );
    }

    /// SPEC #4093 AC-8 (Issue #3737 AC-4): `launch_now` inside a GitHub
    /// refusal window names the window and its resume time instead of
    /// answering as if the scan will read GitHub right now.
    #[test]
    fn launch_now_reports_the_open_github_backoff_window() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let window = gwt_core::github_budget::BudgetLedger::global().record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: (now + time::Duration::seconds(600)),
            },
            now,
        );
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();

        run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: None,
                number: 42,
            },
            &mut out,
        )
        .expect("launch_now result");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");

        let backoff = &result["github_backoff"][0];
        assert_eq!(backoff["resource"], "graphql");
        assert_eq!(
            backoff["backoff_until"],
            window.reset_at.to_rfc3339_seconds()
        );
        assert!(
            backoff["retry_after_secs"].as_i64().unwrap_or(0) > 0,
            "{result}"
        );
        assert!(
            result["github_backoff"].as_array().unwrap().len() == 1,
            "only the open window is reported: {result}"
        );
    }

    /// Issue #3616 AC-5: an explicit PM launch instruction overrides a provider
    /// quota hold.
    ///
    /// The observed reset was six days out. `launch_now` only reorders
    /// `priority_order`, so without clearing the hold the instruction is
    /// accepted, reported as applied, and then silently ignored by
    /// `retry_ready` for the whole window — which is precisely the recovery a
    /// PM reaches for after switching to a healthy provider.
    #[test]
    fn launch_now_clears_a_provider_quota_hold_so_the_instruction_is_not_inert() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![42],
                autonomous_records: vec![crate::AutonomousIssueRecord {
                    issue_number: 42,
                    retry_not_before: Some("2026-08-22T03:46:00Z".to_string()),
                    retry_hold_reason: Some("Codex usage limit reached".to_string()),
                    retry_hold_provider: Some("codex".to_string()),
                    ..crate::AutonomousIssueRecord::new(42)
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let mut monitor = crate::IssueMonitorState::with_prefs(
            Default::default(),
            crate::load_issue_monitor_prefs(&prefs_path).unwrap(),
        );
        monitor.terminal_queue_push(&[7, 42], "operator", "2026-08-03T00:00:00Z");
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();

        let before = std::fs::read(&prefs_path).unwrap();
        let command = |expected, queue| {
            let super::super::CliCommand::Issue(command) =
                super::super::json_envelope::parse_operation(
                    "issue.monitor.launch-now",
                    &serde_json::json!({"number": 42, "expected_priority_order": expected, "expected_queue_order": queue}),
                )
                .unwrap()
            else {
                panic!("expected Issue command")
            };
            command
        };
        let error = run(&mut env, command(vec![7], vec![7, 42]), &mut out)
            .expect_err("stale launch must preserve queue and holds")
            .to_string();
        assert!(error.contains("priority_order changed"), "{error}");
        assert!(out.is_empty(), "no scan delivery result on conflict");
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
        for stale_queue in [vec![42, 7], vec![]] {
            let error = run(&mut env, command(vec![42], stale_queue), &mut out)
                .expect_err("stale queue must preserve priority, queue and holds before scan")
                .to_string();
            assert!(error.contains("queue_order changed"), "{error}");
            assert!(
                error.contains("re-read issue.monitor.queue.list"),
                "{error}"
            );
            assert!(out.is_empty(), "no scan delivery result on queue conflict");
            assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
        }
        let _ = run(&mut env, command(vec![42], vec![7, 42]), &mut out).expect("launch_now result");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");

        assert_eq!(result["hold_cleared"], true);
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("persisted prefs");
        let record = persisted
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 42)
            .expect("the record survives");
        assert_eq!(record.retry_not_before, None);
        assert_eq!(record.retry_hold_reason, None);
        assert_eq!(record.retry_hold_provider, None);
    }

    #[test]
    fn launch_now_clears_a_stale_completion_hold_and_requires_a_fresh_session() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                merged_issues: vec![42],
                issue_completion_migration_version:
                    crate::issue_monitor::ISSUE_COMPLETION_MIGRATION_VERSION,
                completion_records: vec![crate::issue_monitor::IssueCompletionRecord {
                    issue_number: 42,
                    generation: 1,
                    state: crate::issue_monitor::IssueCompletionState::Completed,
                    issue_updated_at: Some("2026-08-15T00:00:00Z".to_string()),
                    evidence: crate::issue_monitor::IssueCompletionEvidence::LinkedPr,
                    released_reason: None,
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();

        let before = std::fs::read(&prefs_path).unwrap();
        let command = |expected, queue| {
            let super::super::CliCommand::Issue(command) =
                super::super::json_envelope::parse_operation(
                    "issue.monitor.launch_now",
                    &serde_json::json!({"number": 42, "expected_priority_order": expected, "expected_queue_order": queue}),
                )
                .unwrap()
            else {
                panic!("expected Issue command")
            };
            command
        };
        let error = run(&mut env, command(vec![7], vec![]), &mut out)
            .expect_err("stale launch must preserve queue and holds")
            .to_string();
        assert!(error.contains("priority_order changed"), "{error}");
        assert!(out.is_empty(), "no scan delivery result on conflict");
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
        let error = run(&mut env, command(vec![], vec![42, 7]), &mut out)
            .expect_err("stale queue must preserve priority, queue and holds before scan")
            .to_string();
        assert!(error.contains("queue_order changed"), "{error}");
        assert!(
            error.contains("re-read issue.monitor.queue.list"),
            "{error}"
        );
        assert!(out.is_empty(), "no scan delivery result on queue conflict");
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
        let _ = run(&mut env, command(vec![], vec![]), &mut out).expect("launch_now result");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");

        assert_eq!(result["hold_cleared"], true);
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("persisted prefs");
        assert!(persisted.merged_issues.is_empty());
        assert_eq!(
            persisted.completion_records[0].state,
            crate::issue_monitor::IssueCompletionState::Reopened
        );
        assert_eq!(
            persisted.queued_launch_session_strategies.get(&42),
            Some(&crate::IssueMonitorLaunchSessionStrategy::FreshRequired)
        );
    }

    /// Issue #3655 AC-4: an open unblock request has to be visible in the one
    /// field the PM reads to find work that needs a human.
    #[test]
    fn issue_monitor_status_surfaces_an_open_board_escalation_as_needs_human() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let escalation = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "Claude Code",
            gwt_core::coordination::BoardEntryKind::Blocked,
            "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        gwt_core::coordination::post_entry(&repo, escalation).expect("post escalation");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        let status: serde_json::Value =
            serde_json::from_str(out.trim()).expect("status json: {out}");
        assert_eq!(
            status["needs_human"],
            serde_json::json!([2338]),
            "an agent blocked on #2338 must be findable without reading its pane: {out}"
        );
        assert_eq!(
            status.get("needs_human_count"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(
            status["gui_status"].get("needs_human_count"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(status["reliability"]["available"], true);
        assert_eq!(
            status["reliability"]["days"]
                .as_array()
                .unwrap()
                .iter()
                .map(|day| day["blocked_total"].as_u64().unwrap())
                .sum::<u64>(),
            1
        );
        assert_eq!(status["reliability"]["ac_10"], "not_evaluated");
    }

    /// Issue #4248 AC-1 / AC-3: an unresolved Board request may coexist
    /// with a running launch, but must not masquerade as a runtime failure.
    #[test]
    fn issue_monitor_status_explains_board_escalation_on_a_launched_issue() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        crate::save_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&repo),
            &crate::IssueMonitorPrefs {
                max_active_agents: 1,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 2338,
                    window_id: "project::running".to_string(),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed monitor");
        let cache =
            Cache::new(crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo));
        let cached = IssueSnapshot {
            author_login: None,
            number: IssueNumber(2338),
            title: "Running Issue".to_string(),
            body: String::new(),
            labels: vec![],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-10-05T00:00:00Z"),
            comments: vec![],
        };
        cache.write_snapshot(&cached).expect("cache issue");
        gwt_core::coordination::post_entry(
            &repo,
            gwt_core::coordination::BoardEntry::new(
                gwt_core::coordination::AuthorKind::Agent,
                "Codex",
                gwt_core::coordination::BoardEntryKind::Blocked,
                "事象: 判断待ち\n原因: scope\n依頼: 裁定\n再開条件: 裁定済み",
                None,
                None,
                vec![],
                vec!["2338".to_string()],
            ),
        )
        .expect("post escalation");
        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run_monitor_status(&env, None, &mut out).expect("status");
        let status: serde_json::Value = serde_json::from_str(&out).expect("status JSON");

        assert_eq!(status["active_launches"], serde_json::json!([2338]));
        assert_eq!(status["needs_human"], serde_json::json!([2338]));
        let running = status["inbox"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["issue_number"] == 2338)
            .expect("running row");
        assert_eq!(running["state"], "launched");
        assert_eq!(status["launch_capacity"]["reason"], "max_active_saturated");
        assert_eq!(status["launch_capacity"]["reserved_slot_count"], 1);
        assert_eq!(
            status["launch_capacity"]["implementation_launches"],
            serde_json::json!([2338])
        );
        let authority = &status["needs_human_authority"];
        assert_eq!(authority["monitor"], serde_json::json!([]));
        assert_eq!(authority["board_escalations"], serde_json::json!([2338]));
        assert_eq!(
            authority["runtime_fields"],
            serde_json::json!(["inbox", "active_launches"])
        );
        assert!(authority["guidance"].as_str().is_some_and(|text| {
            text.contains("does not override")
                && text.contains("issue.monitor.requeue")
                && text.contains("board.post")
                && text.contains("params.resolves")
        }));
    }

    /// Issue #5399: unknown measurements preserve the saved Auto limit in
    /// both the launch-capacity diagnosis and the status projection.
    #[test]
    fn agent_capacity_unmeasured_auto_uses_saved_launch_capacity_limit() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Auto,
                max_active_agents: 9,
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save Auto prefs");
        let saved = std::fs::read(&prefs_path).expect("saved prefs");

        let (status, diagnosis) = load_monitor_agent_status(&repo, 9).expect("status");

        assert_eq!(
            status.max_active, 9,
            "unknown Auto capacity retains the saved limit"
        );
        assert_eq!(status.max_active_agents_override, None);
        assert!(!status.agent_capacity.measurement_complete);
        assert!(status
            .agent_capacity
            .reason
            .contains("snapshot_unavailable"));
        let diagnosis = diagnosis.expect("physical session saturation must be explained");
        assert_eq!(diagnosis["configured_max_active"], 9);
        assert_eq!(diagnosis["reported_max_active"], 9);
        assert_eq!(diagnosis["reason"], "active_sessions_at_capacity");
        assert_eq!(diagnosis["admission_saturated"], false);
        assert_eq!(diagnosis["reserved_slot_count"], 0);
        assert_eq!(diagnosis["active_session_count"], 9);
        assert_eq!(diagnosis["source"], "degraded_cache");
        let gui = status.gui_status.expect("GUI projection");
        assert_eq!(gui.max_active_agents, 9);
        assert_eq!(gui.max_active_agents_override, None);
        assert_eq!(gui.agent_capacity, status.agent_capacity);
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs after status"),
            saved,
            "status must not persist an effective Auto limit"
        );
        let mut authority = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::IssueMonitorPrefs {
                max_active_agents: 9,
                ..crate::IssueMonitorPrefs::default()
            },
        );
        refresh_monitor_capacity(&mut authority, &repo, Some(3));
        assert_eq!(
            authority.agent_status().max_active,
            3,
            "retain the live Auto limit"
        );
        refresh_monitor_capacity(&mut authority, &repo, Some(0));
        assert_eq!(
            authority.agent_status().max_active,
            0,
            "retain live measured zero"
        );
        authority.set_max_active_agents(7);
        refresh_monitor_capacity(&mut authority, &repo, Some(3));
        assert_eq!(
            authority.agent_status().max_active,
            7,
            "saved Manual authority wins"
        );
    }

    /// AC-5: physical saturation must be visible even when the admission
    /// projection has fewer reservations, without changing slot accounting.
    #[test]
    fn launch_capacity_distinguishes_observed_sessions_from_admission() {
        let status: crate::IssueMonitorAgentStatus = serde_json::from_value(serde_json::json!({
            "queue": [42], "active_launches": [7], "occupied_slot_count": 1,
            "pending_claim_issues": [], "max_active": 2, "enabled": true,
            "autonomous_mode": true, "has_launch_profile": true, "stall_reason": null,
        }))
        .expect("monitor snapshot");
        let before = status.clone();
        let capacity = launch_capacity(&status, 2, status.max_active).expect("observed saturation");
        assert_eq!(capacity["reason"], "active_sessions_at_capacity");
        assert_eq!(capacity["admission_saturated"], false);
        assert_eq!(capacity["active_session_count"], 2);
        assert_eq!(capacity["reserved_slot_count"], 1);
        assert_eq!(capacity["session_details_field"], "active_sessions");
        assert_eq!(status, before, "diagnosis must not change admission");
        assert!(
            launch_capacity(&status, 1, status.max_active).is_none(),
            "free capacity stays free"
        );
        let mut stale = status.clone();
        stale.max_active = 8;
        stale.occupied_slot_count = Some(3);
        let capacity = launch_capacity(&stale, 1, 2).expect("refreshed capacity is saturated");
        assert_eq!(capacity["admission_saturated"], true);
        assert_eq!(capacity["reported_max_active"], 8);
        assert_eq!(capacity["configured_max_active"], 2);
        assert_eq!(capacity["reserved_slot_count"], 3);
    }

    #[test]
    fn issue_monitor_status_keeps_label_excluded_escalations_and_urgent_entries_quiet() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        let cache = Cache::new(cache_root.clone());
        for number in [1, 2, 3] {
            cache
                .write_snapshot(&IssueSnapshot {
                    author_login: None,
                    number: IssueNumber(number),
                    title: format!("Issue {number}"),
                    body: "## Acceptance Criteria\n\n- [ ] AC-1: Deliver the change.\n".to_string(),
                    labels: vec![
                        if number == 1 { "Server" } else { "Client" }.to_string(),
                        "urgent".to_string(),
                    ],
                    state: IssueState::Open,
                    updated_at: UpdatedAt::new("2026-10-06T00:00:00Z"),
                    comments: Vec::new(),
                })
                .expect("cache issue");
        }
        for number in [1, 2] {
            let escalation = gwt_core::coordination::BoardEntry::new(
                gwt_core::coordination::AuthorKind::Agent,
                "Claude Code",
                gwt_core::coordination::BoardEntryKind::Blocked,
                "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane",
                None,
                None,
                vec![],
                vec![number.to_string()],
            );
            gwt_core::coordination::post_entry(&repo, escalation).expect("post escalation");
        }
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::IssueMonitorPrefs {
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 3,
                    window_id: "tab-1::running".to_string(),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        );
        monitor.terminal_queue_push(&[1, 2], "operator", "2026-10-06T00:00:00Z");
        let candidates =
            crate::issue_monitor_worker::load_cached_issue_monitor_candidates(&cache_root)
                .expect("cached candidates");
        crate::scan_issue_monitor_candidates(&mut monitor, &candidates, "2026-10-06T00:00:00Z");
        monitor.set_allowed_labels(vec!["Server".to_string()]);
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).expect("seed prefs");
        let before = std::fs::read(&path).expect("prefs bytes");
        let mut direct = monitor.agent_status();
        direct.needs_human = vec![1, 2];
        merge_board_escalations_into_needs_human(&repo, &mut direct);
        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run_monitor_status(&env, None, &mut out).expect("status");
        let status: serde_json::Value = serde_json::from_str(&out).expect("status JSON");
        let urgent_numbers = status["urgent_queue"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["number"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(status["active_launches"], serde_json::json!([3]));
        assert_eq!(direct.active_launches, vec![3]);
        assert_eq!(std::fs::read(&path).expect("prefs after status"), before);
        assert_eq!(
            (
                direct.needs_human,
                status["needs_human"].clone(),
                urgent_numbers,
                status["urgent_queue"]["urgent_count"].clone()
            ),
            (
                vec![1],
                serde_json::json!([1]),
                vec![1],
                serde_json::json!(1)
            )
        );
    }

    #[test]
    fn issue_monitor_status_attributes_errors_to_the_requested_project() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let projects = [tmp.path().join("project-a"), tmp.path().join("project-b")];
        for (index, project) in projects.iter().enumerate() {
            std::fs::create_dir_all(project).expect("project dir");
            crate::save_issue_monitor_prefs(
                &crate::issue_monitor_prefs_path_for_repo_path(project),
                &crate::IssueMonitorPrefs {
                    failed_issues: vec![crate::IssueMonitorFailedIssue {
                        issue_number: 42,
                        message: format!("project-{index} failure"),
                        window_id: None,
                    }],
                    ..crate::IssueMonitorPrefs::default()
                },
            )
            .expect("save project prefs");
        }
        let env = crate::cli::TestEnv::new(projects[0].clone());
        for (index, project) in projects.iter().enumerate() {
            let mut out = String::new();
            run_monitor_status(&env, Some(project), &mut out).expect("project status");
            let status: serde_json::Value = serde_json::from_str(&out).expect("status JSON");
            for error in [&status["last_error"], &status["gui_status"]["last_error"]] {
                let error = error.as_str().expect("project failure remains a string");
                assert!(error.contains(&format!("project-{index} failure")), "{out}");
                assert!(
                    !error.contains(&format!("project-{} failure", 1 - index)),
                    "{out}"
                );
            }
            assert_eq!(
                status["project_root"],
                serde_json::json!(std::fs::canonicalize(project).expect("canonical project")),
                "the error must identify the requested project, even when the caller is elsewhere"
            );
        }
    }

    /// Issue #4234 AC-5: the resident size of every gwt GUI process on the
    /// host is observable from the status the PM already reads, with the
    /// threshold that raises the saturation warning, so a bloating instance
    /// is visible before its pane WebSocket stops answering.
    #[test]
    fn issue_monitor_status_reports_memory_pressure_of_gwt_processes() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        let status: serde_json::Value =
            serde_json::from_str(out.trim()).expect("status json: {out}");
        let memory_pressure = &status["memory_pressure"];
        assert!(
            memory_pressure["processes"].is_array(),
            "status must carry the observed gwt processes: {out}"
        );
        assert_eq!(
            memory_pressure["warn_above_bytes"],
            serde_json::json!(crate::memory_pressure::WARN_ABOVE_BYTES),
            "{out}"
        );
    }

    #[test]
    fn issue_7524_monitor_status_reports_verification_capacity_without_claiming_slots() {
        use gwt_core::index_coordinator::{JobAdmission, JobPriority, TargetKey};

        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let mut settings = gwt_config::Settings::default();
        settings.verification.slots = std::num::NonZeroU16::new(3);
        settings.save_global().unwrap();
        let env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let observe = || {
            let mut out = String::new();
            run_monitor_status(&env, None, &mut out).unwrap();
            serde_json::from_str::<serde_json::Value>(&out).unwrap()
        };
        let coordinator = super::super::verification_lease::open_coordinator().unwrap();
        let key = TargetKey::verification("issue-7524", "fixture");
        let JobAdmission::Owner(guard) = coordinator
            .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(1))
            .unwrap()
        else {
            panic!("private fixture must own its job");
        };
        for running in [false, true] {
            let _lease = running.then(|| {
                guard
                    .acquire_heavy_with_disk_budgets(
                        Duration::from_secs(1),
                        Duration::from_secs(60),
                        &[],
                    )
                    .unwrap()
            });
            let status = observe();
            let expected = serde_json::json!({
                "capacity": 3, "running": usize::from(running),
                "available": 3 - usize::from(running),
            });
            assert_eq!(status["verification_capacity"], expected);
            assert_eq!(status["gui_status"]["verification_capacity"], expected);
            let pool = coordinator.heavy_pool_status().unwrap();
            assert_eq!(pool.used, usize::from(running));
            assert!(pool.queue.is_empty(), "observing must not join admission");
        }
        std::fs::write(
            gwt_config::Settings::global_config_path().unwrap(),
            "invalid [",
        )
        .unwrap();
        let unavailable = observe();
        assert!(unavailable.get("verification_capacity").is_none());
        assert!(unavailable["gui_status"]
            .get("verification_capacity")
            .is_none());
    }

    /// Issue #4908 AC-5 / AC-6: the usage poller's reading is in the status
    /// with when it was taken, and a host where nothing was read says so
    /// instead of returning an empty or zero-filled account.
    #[test]
    fn issue_monitor_status_reports_provider_usage_readings_or_their_absence() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let status = |env: &mut crate::cli::TestEnv| -> serde_json::Value {
            let mut out = String::new();
            run(
                env,
                IssueCommand::MonitorStatus { project_root: None },
                &mut out,
            )
            .expect("status");
            serde_json::from_str(out.trim()).expect("status json")
        };
        let mut env = crate::cli::TestEnv::new(repo.clone());

        let unobserved = status(&mut env);
        let rows = unobserved["provider_usage"]
            .as_array()
            .unwrap_or_else(|| panic!("provider_usage must be listed: {unobserved}"));
        assert_eq!(rows.len(), 2, "{unobserved}");
        for row in rows {
            assert_eq!(row["state"], "not_observed", "{unobserved}");
            assert!(
                row.get("windows").is_none() && row.get("limit_reached").is_none(),
                "an unobserved provider carries no numbers: {unobserved}"
            );
        }

        let now = gwt_core::timestamp::UtcTimestamp::now();
        let fetched_at = now - time::Duration::seconds(20);
        gwt_core::usage::snapshot_store::write_provider_usage_snapshot(
            &gwt_core::usage::snapshot_store::provider_usage_snapshot_path(),
            &[gwt_core::usage::ProviderUsage {
                provider: gwt_core::usage::UsageProvider::Codex,
                pool_account_id: None,
                last_limit: None,
                account_id: Some("acct".to_string()),
                account_label: None,
                plan: Some("pro".to_string()),
                extra_usage: None,
                credits: None,
                windows: vec![gwt_core::usage::UsageWindow::new(
                    gwt_core::usage::WindowKind::Weekly,
                    100.0,
                    None,
                )],
                limit_reached: true,
                state: gwt_core::usage::UsageState::Ok,
                fetched_at: Some(fetched_at),
            }],
            now,
        )
        .expect("publish the poller reading");

        let observed = status(&mut env);
        let codex = observed["provider_usage"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["provider"] == "codex"))
            .unwrap_or_else(|| panic!("codex row: {observed}"));
        assert_eq!(codex["state"], "ok", "{observed}");
        assert_eq!(codex["limit_reached"], true, "{observed}");
        assert_eq!(codex["windows"][0]["kind"], "weekly", "{observed}");
        assert_eq!(codex["windows"][0]["used_percent"], 100.0, "{observed}");
        assert_eq!(
            codex["fetched_at"],
            fetched_at.to_rfc3339_seconds(),
            "{observed}"
        );
    }

    /// Issue #4386 AC-1/AC-3: Spotlight's indexing CPU is observable from the
    /// status the PM already reads, with the threshold that raises the
    /// saturation warning, and the block is present without a warning on
    /// hosts that have no Spotlight at all.
    #[test]
    fn issue_monitor_status_reports_spotlight_indexing_cpu() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        let status: serde_json::Value =
            serde_json::from_str(out.trim()).expect("status json: {out}");
        let spotlight = &status["spotlight"];
        assert!(
            spotlight["processes"].is_array(),
            "status must carry the observed Spotlight processes: {out}"
        );
        assert_eq!(
            spotlight["warn_above_percent"],
            serde_json::json!(crate::spotlight::WARN_ABOVE_PERCENT),
            "{out}"
        );
        if !cfg!(target_os = "macos") {
            assert!(
                spotlight["processes"].as_array().is_some_and(Vec::is_empty),
                "hosts without Spotlight report no processes: {out}"
            );
            assert!(
                spotlight.get("warning").is_none(),
                "hosts without Spotlight report no warning: {out}"
            );
        }
    }

    /// Issue #7694 AC-4: the stall is derived from the PM's registration and
    /// its last delivery on every read. A record left behind for a PM that is
    /// not alive, or that has been woken since, is never shown.
    #[test]
    fn issue_monitor_status_reports_a_stalled_pm_periodic_wake() {
        use crate::pm_registry as pm;
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let root = issue_monitor_project_root(&crate::cli::TestEnv::new(repo.clone()), None)
            .expect("project root");
        assert_eq!(
            pm::observed_pm_wake_stall(&root, true, "2026-11-18T19:00:00Z"),
            None,
            "no PM is registered"
        );
        pm::try_register_pm(
            &pm::pm_prefs_path_for_repo_path(&root),
            pm::PmRegistration {
                session_id: "pm-session".into(),
                agent_id: "claude".into(),
                worktree_path: root.join("pm").to_string_lossy().into_owned(),
                created_at: Some("2026-11-18T18:00:00Z".into()),
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .expect("register");
        pm::record_pm_wake_delivered(&root, "2026-11-18T18:20:43Z").expect("delivery");
        // What the wake owner recorded before that delivery: an older stall.
        pm::save_pm_wake_stall(
            &pm::pm_wake_stall_path_for_repo_path(&root),
            &pm::PmWakeStall {
                since: "2026-11-18T18:05:00Z".into(),
                reason: "held_wake".into(),
                detail: None,
                interval_secs: 60,
                recorded_at: "2026-11-18T18:10:00Z".into(),
            },
        )
        .expect("stall record");

        assert_eq!(
            pm::observed_pm_wake_stall(&root, true, "2026-11-18T18:25:42Z"),
            None,
            "wakes are arriving: the older record is not shown"
        );
        let stall = pm::observed_pm_wake_stall(&root, true, "2026-11-18T18:25:43Z")
            .expect("five intervals since the last delivery");
        assert_eq!(stall.since, "2026-11-18T18:20:43Z");
        assert_eq!(stall.reason, pm::PM_WAKE_STALL_NOT_EVALUATED);
        assert_eq!(stall.interval_secs, 60);

        pm::set_pm_paused(&root, true).expect("pause");
        assert_eq!(
            pm::observed_pm_wake_stall(&root, true, "2026-11-18T19:00:00Z"),
            None,
            "a paused PM is owed no wake"
        );
        pm::set_pm_paused(&root, false).expect("resume");

        // The registered session has no live process on this host.
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");
        let status: serde_json::Value = serde_json::from_str(out.trim()).expect("status json");
        assert!(status.get("pm_wake_stall").is_none());

        assert!(!crate::pm_registry::pm_wake_stall_is_reportable(
            "2026-11-18T18:20:43Z",
            "2026-11-18T18:25:42Z",
            60
        ));
        assert!(crate::pm_registry::pm_wake_stall_is_reportable(
            "2026-11-18T18:20:43Z",
            "2026-11-18T18:25:43Z",
            60
        ));
        assert!(!crate::pm_registry::pm_wake_stall_is_reportable(
            "not a time",
            "x",
            60
        ));
    }

    /// Issue #4009 AC-4: free space is observable from the status the PM
    /// already reads, with the thresholds that would raise a warning.
    #[test]
    fn issue_monitor_status_reports_disk_space_for_the_project_volume() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        let status: serde_json::Value =
            serde_json::from_str(out.trim()).expect("status json: {out}");
        let disk_space = &status["disk_space"];
        assert!(
            disk_space["volumes"]
                .as_array()
                .is_some_and(|volumes| !volumes.is_empty()),
            "status must carry the probed volumes: {out}"
        );
        assert_eq!(
            disk_space["warn_below_bytes"],
            serde_json::json!(crate::disk_space::WARN_BELOW_BYTES),
            "{out}"
        );
        assert_eq!(
            disk_space["warn_below_percent"],
            serde_json::json!(crate::disk_space::WARN_BELOW_PERCENT),
            "{out}"
        );
    }

    #[test]
    fn issue_monitor_status_excludes_only_cache_proven_closed_board_owners() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        for issue_number in [2338, 2339] {
            let escalation = gwt_core::coordination::BoardEntry::new(
                gwt_core::coordination::AuthorKind::Agent,
                "Claude Code",
                gwt_core::coordination::BoardEntryKind::Blocked,
                "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane",
                None,
                None,
                vec![],
                vec![issue_number.to_string()],
            );
            gwt_core::coordination::post_entry(&repo, escalation).expect("post escalation");
        }
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        gwt_github::Cache::new(cache_root)
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(2338),
                title: "Closed owner".to_string(),
                body: String::new(),
                labels: Vec::new(),
                state: IssueState::Closed,
                updated_at: UpdatedAt::new("2026-08-26T00:00:00Z"),
                comments: Vec::new(),
            })
            .expect("write closed cache entry");

        let mut published = crate::IssueMonitorAgentStatus {
            assignment_waits: Vec::new(),
            verification_capacity: None,
            event_history: Vec::new(),
            max_active_agents_scope: "machine".to_string(),
            agent_capacity: Default::default(),
            max_active_agents_override: Some(1),
            max_active_last_change: None,
            source: crate::IssueMonitorStatusSource::Daemon,
            active_launches_incomplete: false,
            queue: vec![2338],
            active_launches: vec![2338],
            occupied_slot_count: Some(1),
            pending_claim_issues: Some(vec![]),
            max_active: 1,
            enabled: true,
            gui_status: None,
            allowed_labels: Vec::new(),
            label_excluded_count: 0,
            label_excluded_issues: Vec::new(),
            sub_issue_exclusions: Vec::new(),
            autonomous_mode: true,
            has_launch_profile: true,
            quota_hold: None,
            update_drain: None,
            update_drain_release: None,
            launch_profile_summary: String::new(),
            launch_profile_candidates: Vec::new(),
            effective_launch_profile: None,
            usage_threshold_percent: 80,
            provider_quota_holds: Vec::new(),
            needs_human: vec![2338],
            needs_human_count: Some(1),
            released: Vec::new(),
            inbox: Vec::new(),
            inbox_coverage: None,
            closure_held: Vec::new(),
            last_scan_error: None,
            scan_aborted: false,
            last_error_source: None,
            last_error: Some("issue #2338: stale failure".to_string()),
            last_scan_at: Some("2026-08-26T00:00:00Z".to_string()),
            scan_stall: None,
            agent_blackout: None,
            github_budget: None,
            generation_reclaim: None,
            disk_space: None,
            memory_pressure: None,
            spotlight: None,
            build_artifact_gc: None,
            worktree_cleanup: Vec::new(),
            pm_wake_stall: None,
            needs_human_fleet: None,
            provider_usage: None,
            issue_cache: None,
            review_windows: Vec::new(),
            failure_surge: None,
            launch_failures: None,
            candidate_pool_degradation: None,
            stall_reason: None,
            gui_action: None,
            slot_occupancy: None,
            terminal_queue_refill: None,
            idle_windows: Vec::new(),
            idle_window_counts: std::collections::BTreeMap::new(),
        };
        merge_board_escalations_into_needs_human(&repo, &mut published);
        assert!(published.queue.is_empty());
        assert!(published.active_launches.is_empty());
        assert_eq!(published.needs_human, vec![2339]);
        assert_eq!(published.last_error, None);

        let mut live_open = crate::IssueMonitorAgentStatus {
            assignment_waits: Vec::new(),
            verification_capacity: None,
            event_history: Vec::new(),
            max_active_agents_scope: "machine".to_string(),
            agent_capacity: Default::default(),
            max_active_agents_override: Some(1),
            max_active_last_change: None,
            source: crate::IssueMonitorStatusSource::Daemon,
            active_launches_incomplete: false,
            queue: vec![2338],
            active_launches: Vec::new(),
            occupied_slot_count: Some(0),
            pending_claim_issues: Some(vec![]),
            max_active: 1,
            enabled: true,
            gui_status: None,
            allowed_labels: Vec::new(),
            label_excluded_count: 0,
            label_excluded_issues: Vec::new(),
            sub_issue_exclusions: Vec::new(),
            autonomous_mode: true,
            has_launch_profile: true,
            quota_hold: None,
            update_drain: None,
            update_drain_release: None,
            launch_profile_summary: String::new(),
            launch_profile_candidates: Vec::new(),
            effective_launch_profile: None,
            usage_threshold_percent: 80,
            provider_quota_holds: Vec::new(),
            needs_human: vec![2338],
            needs_human_count: Some(1),
            released: Vec::new(),
            inbox: vec![crate::issue_monitor::IssueMonitorInboxSummary {
                start_waits: Vec::new(),
                needs_human_reason: None,
                dependency: None,
                launch_tier: None,
                landing_tier: None,
                non_agent_attempts: 0,
                tier_input: 0,
                issue_number: 2338,
                state: crate::MonitorInboxState::Queued,
                github_state: crate::IssueMonitorIssueState::Open,
                issue_updated_at: Some("2026-08-27T00:00:00Z".to_string()),
                readiness: crate::IssueMonitorReadiness::NotApplicable,
                recoverable_merged: false,
                completion_reason: None,
                blocked_by_owner: None,
                claim_expires_at: None,
                claim_diagnostics: Default::default(),
                blocked_by_claim_id: None,
                exclusion_reason: None,
                launched_window_id: None,
                error_message: None,
                last_activity_at: None,
                retry_not_before: None,
                retry_hold_reason: None,
                claim_id: None,
                delivery_id: None,
                waiting: None,
                verification_declaration: None,
                steering: None,
                idle_kind: None,
                idle_since: None,
                duplicate_launch_refusal: None,
                attempts: 0,
                last_failure_message: None,
                failure_kind: None,
                pane_state: None,
                pane_hold_reason: None,
                runtime_consistency: None,
                hook_live_delivery: None,
            }],
            inbox_coverage: None,
            closure_held: Vec::new(),
            last_scan_error: None,
            scan_aborted: false,
            last_error_source: None,
            last_error: Some("issue #2338: live failure".to_string()),
            last_scan_at: Some("2026-08-27T00:00:00Z".to_string()),
            scan_stall: None,
            agent_blackout: None,
            github_budget: None,
            generation_reclaim: None,
            disk_space: None,
            memory_pressure: None,
            spotlight: None,
            build_artifact_gc: None,
            worktree_cleanup: Vec::new(),
            pm_wake_stall: None,
            needs_human_fleet: None,
            provider_usage: None,
            issue_cache: None,
            review_windows: Vec::new(),
            failure_surge: None,
            launch_failures: None,
            candidate_pool_degradation: None,
            stall_reason: None,
            gui_action: None,
            slot_occupancy: None,
            terminal_queue_refill: None,
            idle_windows: Vec::new(),
            idle_window_counts: std::collections::BTreeMap::new(),
        };
        merge_board_escalations_into_needs_human(&repo, &mut live_open);
        assert_eq!(live_open.queue, vec![2338]);
        assert_eq!(live_open.needs_human, vec![2338, 2339]);
        assert_eq!(live_open.inbox.len(), 1);
        assert_eq!(
            live_open.last_error.as_deref(),
            Some("issue #2338: live failure")
        );

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        let status: serde_json::Value = serde_json::from_str(out.trim()).expect("status json");
        assert_eq!(
            status["needs_human"],
            serde_json::json!([2339]),
            "cache-proven closed owners are not actionable; missing cache fails open: {out}"
        );
        assert_eq!(
            gwt_core::coordination::load_escalation_store(&repo)
                .expect("escalation store")
                .open_owner_issue_numbers(),
            vec![2338, 2339],
            "status filtering must not rewrite Board history"
        );
    }

    /// Issue #3602 regression: a live daemon Open row can carry a missing or
    /// malformed `issue_updated_at`. Timestamp absence proves nothing, so it
    /// must fail open exactly like a malformed cached revision instead of
    /// letting a stale Closed cache erase the issue from every projection.
    #[test]
    fn live_open_row_without_timestamp_fails_open() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        gwt_github::Cache::new(cache_root)
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(2338),
                title: "Closed owner".to_string(),
                body: String::new(),
                labels: Vec::new(),
                state: IssueState::Closed,
                updated_at: UpdatedAt::new("2026-08-26T00:00:00Z"),
                comments: Vec::new(),
            })
            .expect("write closed cache entry");

        for issue_updated_at in [None, Some("not-a-timestamp".to_string())] {
            let mut status = crate::IssueMonitorAgentStatus {
                assignment_waits: Vec::new(),
                verification_capacity: None,
                event_history: Vec::new(),
                max_active_agents_scope: "machine".to_string(),
                agent_capacity: Default::default(),
                max_active_agents_override: Some(1),
                max_active_last_change: None,
                source: crate::IssueMonitorStatusSource::Daemon,
                active_launches_incomplete: false,
                queue: vec![2338],
                active_launches: Vec::new(),
                occupied_slot_count: Some(0),
                pending_claim_issues: Some(vec![]),
                max_active: 1,
                enabled: true,
                gui_status: None,
                allowed_labels: Vec::new(),
                label_excluded_count: 0,
                label_excluded_issues: Vec::new(),
                sub_issue_exclusions: Vec::new(),
                autonomous_mode: true,
                has_launch_profile: true,
                quota_hold: None,
                update_drain: None,
                update_drain_release: None,
                launch_profile_summary: String::new(),
                launch_profile_candidates: Vec::new(),
                effective_launch_profile: None,
                usage_threshold_percent: 80,
                provider_quota_holds: Vec::new(),
                needs_human: vec![2338],
                needs_human_count: Some(1),
                released: Vec::new(),
                inbox: vec![crate::issue_monitor::IssueMonitorInboxSummary {
                    start_waits: Vec::new(),
                    needs_human_reason: None,
                    dependency: None,
                    launch_tier: None,
                    landing_tier: None,
                    non_agent_attempts: 0,
                    tier_input: 0,
                    issue_number: 2338,
                    state: crate::MonitorInboxState::Queued,
                    github_state: crate::IssueMonitorIssueState::Open,
                    issue_updated_at: issue_updated_at.clone(),
                    readiness: crate::IssueMonitorReadiness::NotApplicable,
                    recoverable_merged: false,
                    completion_reason: None,
                    blocked_by_owner: None,
                    claim_expires_at: None,
                    claim_diagnostics: Default::default(),
                    blocked_by_claim_id: None,
                    exclusion_reason: None,
                    launched_window_id: None,
                    error_message: None,
                    last_activity_at: None,
                    retry_not_before: None,
                    retry_hold_reason: None,
                    claim_id: None,
                    delivery_id: None,
                    waiting: None,
                    verification_declaration: None,
                    steering: None,
                    idle_kind: None,
                    idle_since: None,
                    duplicate_launch_refusal: None,
                    attempts: 0,
                    last_failure_message: None,
                    failure_kind: None,
                    pane_hold_reason: None,
                    pane_state: None,
                    runtime_consistency: None,
                    hook_live_delivery: None,
                }],
                inbox_coverage: None,
                closure_held: Vec::new(),
                last_scan_error: None,
                scan_aborted: false,
                last_error_source: None,
                last_error: None,
                last_scan_at: None,
                scan_stall: None,
                agent_blackout: None,
                github_budget: None,
                generation_reclaim: None,
                disk_space: None,
                memory_pressure: None,
                spotlight: None,
                build_artifact_gc: None,
                worktree_cleanup: Vec::new(),
                pm_wake_stall: None,
                needs_human_fleet: None,
                provider_usage: None,
                issue_cache: None,
                review_windows: Vec::new(),
                failure_surge: None,
                launch_failures: None,
                candidate_pool_degradation: None,
                stall_reason: None,
                gui_action: None,
                slot_occupancy: None,
                terminal_queue_refill: None,
                idle_windows: Vec::new(),
                idle_window_counts: std::collections::BTreeMap::new(),
            };
            merge_board_escalations_into_needs_human(&repo, &mut status);
            assert_eq!(
                status.queue,
                vec![2338],
                "live Open row with {issue_updated_at:?} must fail open"
            );
            assert_eq!(status.needs_human, vec![2338]);
            assert_eq!(status.inbox.len(), 1);
        }
    }

    #[test]
    fn closed_cache_reconciliation_does_not_depend_on_the_board_index() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        gwt_github::Cache::new(cache_root)
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(2338),
                title: "Closed owner".to_string(),
                body: String::new(),
                labels: Vec::new(),
                state: IssueState::Closed,
                updated_at: UpdatedAt::new("2026-08-26T00:00:00Z"),
                comments: Vec::new(),
            })
            .expect("write closed cache entry");
        let escalation_path = gwt_core::coordination::coordination_escalations_path(&repo);
        std::fs::create_dir_all(&escalation_path).expect("make escalation index unreadable");
        let mut published = crate::IssueMonitorAgentStatus {
            assignment_waits: Vec::new(),
            verification_capacity: None,
            event_history: Vec::new(),
            max_active_agents_scope: "machine".to_string(),
            agent_capacity: Default::default(),
            max_active_agents_override: Some(1),
            max_active_last_change: None,
            source: crate::IssueMonitorStatusSource::Daemon,
            active_launches_incomplete: false,
            queue: vec![2338],
            active_launches: Vec::new(),
            occupied_slot_count: Some(0),
            pending_claim_issues: Some(vec![]),
            max_active: 1,
            enabled: true,
            gui_status: None,
            allowed_labels: Vec::new(),
            label_excluded_count: 0,
            label_excluded_issues: Vec::new(),
            sub_issue_exclusions: Vec::new(),
            autonomous_mode: true,
            has_launch_profile: true,
            quota_hold: None,
            update_drain: None,
            update_drain_release: None,
            launch_profile_summary: String::new(),
            launch_profile_candidates: Vec::new(),
            effective_launch_profile: None,
            usage_threshold_percent: 80,
            provider_quota_holds: Vec::new(),
            needs_human: vec![2338],
            needs_human_count: Some(1),
            released: Vec::new(),
            inbox: Vec::new(),
            inbox_coverage: None,
            closure_held: Vec::new(),
            last_scan_error: None,
            scan_aborted: false,
            last_error_source: None,
            last_error: Some("issue #2338: stale failure".to_string()),
            last_scan_at: None,
            scan_stall: None,
            agent_blackout: None,
            github_budget: None,
            generation_reclaim: None,
            disk_space: None,
            memory_pressure: None,
            spotlight: None,
            build_artifact_gc: None,
            worktree_cleanup: Vec::new(),
            pm_wake_stall: None,
            needs_human_fleet: None,
            provider_usage: None,
            issue_cache: None,
            review_windows: Vec::new(),
            failure_surge: None,
            launch_failures: None,
            candidate_pool_degradation: None,
            stall_reason: None,
            gui_action: None,
            slot_occupancy: None,
            terminal_queue_refill: None,
            idle_windows: Vec::new(),
            idle_window_counts: std::collections::BTreeMap::new(),
        };

        merge_board_escalations_into_needs_human(&repo, &mut published);

        assert!(published.queue.is_empty());
        assert!(published.needs_human.is_empty());
        assert_eq!(
            published.needs_human_count, None,
            "the merged count is unavailable when the Board index cannot be read"
        );
        assert_eq!(published.last_error, None);
    }

    /// ...and disappear again the moment somebody resolves it.
    #[test]
    fn issue_monitor_status_drops_the_escalation_once_it_is_resolved() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let escalation = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "Claude Code",
            gwt_core::coordination::BoardEntryKind::Blocked,
            "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        let escalation_id = escalation.id.clone();
        gwt_core::coordination::post_entry(&repo, escalation).expect("post escalation");
        let mut resolution = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::User,
            "You",
            gwt_core::coordination::BoardEntryKind::Decision,
            "fresh launch を手配しました",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        resolution.resolves_entry_ids = vec![escalation_id];
        gwt_core::coordination::post_entry(&repo, resolution).expect("post resolution");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        let status: serde_json::Value =
            serde_json::from_str(out.trim()).expect("status json: {out}");
        assert_eq!(status["needs_human"], serde_json::json!([]), "{out}");
    }

    #[test]
    fn monitor_status_names_the_exact_active_window_without_a_pane_read() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut session =
            gwt_agent::Session::new(&repo, "work/issue-42", gwt_agent::AgentId::Codex);
        session.linked_issue_number = Some(42);
        session.agent_name = Some("ミオ".into());
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut workspace = crate::persistence::empty_workspace_state();
        let mut window = crate::persistence::default_workspace_state()
            .windows
            .remove(0);
        window.id = "current".into();
        window.preset = crate::WindowPreset::Agent;
        window.session_id = Some(session.id.clone());
        window.linked_issue_number = Some(42);
        workspace.windows.push(window);
        crate::persistence::save_workspace_state(
            &crate::persistence::workspace_state_path(&repo),
            &workspace,
        )
        .unwrap();
        let mut output = serde_json::json!({"active_launches":[42],"inbox":[
            {"issue_number":42,"state":"launched","launched_window_id":"tab::current"},
            {"issue_number":43,"state":"launched","launched_window_id":"tab::absent"}
        ]});
        attach_named_monitor_launches(&repo, &mut output);
        assert_eq!(output["inbox"][0]["agent_name"], "ミオ");
        assert!(output["inbox"][1]["agent_name"].is_null());
        assert_eq!(output["active_launch_details"][0]["agent_name"], "ミオ");
        assert_eq!(output["active_launches"], serde_json::json!([42]));
    }

    #[test]
    fn issue_monitor_status_reports_ordered_queue_and_active_launches() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let mut settings = gwt_config::Settings::default();
        settings.verification.slots = std::num::NonZeroU16::new(2);
        settings
            .save_global()
            .expect("verification capacity fixture");
        crate::machine_agent_settings::set(
            Some(3),
            crate::issue_monitor::IssueMonitorMaxActiveChangeSource::JsonOperation,
            "2026-10-22T00:00:00Z",
        )
        .expect("seed machine Manual capacity");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                enabled: true,
                max_active_agents: 3,
                priority_order: vec![2, 1, 777, 2],
                launching_issues: vec![crate::IssueMonitorLaunchingIssue {
                    issue_number: 9,
                    claimed_at: Some("2026-08-03T00:00:00Z".to_string()),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            let mut monitor = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                prefs.clone(),
            );
            monitor.terminal_queue_push(&[2, 1], "operator", "2026-08-03T00:00:00Z");
            *prefs = monitor.prefs();
            Ok(())
        })
        .expect("explicit queue fixture");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        let cache = gwt_github::Cache::new(cache_root);
        for number in [1, 2] {
            cache
                .write_snapshot(&IssueSnapshot {
                    author_login: None,
                    number: IssueNumber(number),
                    title: format!("Issue {number}"),
                    body: String::new(),
                    labels: Vec::new(),
                    state: IssueState::Open,
                    updated_at: UpdatedAt::new("2026-08-03T00:00:00Z"),
                    comments: Vec::new(),
                })
                .expect("write cache");
        }
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        let prefs_before = std::fs::read(&prefs_path).expect("prefs bytes");

        let code = run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        assert_eq!(code, 0);
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs bytes"),
            prefs_before,
            "status must stay read-only"
        );
        let mut status =
            serde_json::from_str::<serde_json::Value>(out.trim()).expect("status json");
        assert_eq!(
            status.as_object_mut().unwrap().remove("priority_order"),
            Some(serde_json::json!([2, 1, 777, 2])),
            "the CAS token must include the full saved order, not just the queue"
        );
        assert!(
            status
                .as_object_mut()
                .unwrap()
                .remove("config_token")
                .is_some_and(|token| token.as_str().is_some_and(|token| !token.is_empty())),
            "status must expose the saved config observation token"
        );
        let saved_config = status
            .as_object_mut()
            .unwrap()
            .remove("saved_config")
            .unwrap();
        assert_eq!(saved_config["enabled"], true);
        assert_eq!(saved_config["max_active_agents_override"], 3);
        assert_eq!(saved_config["allowed_labels"], serde_json::json!([]));
        // Issue #3928 AC-4: the GitHub budget block is read from the live
        // ledger at call time and has its own test; the queue projection is
        // compared without it. Issue #4087 AC-1: the same goes for the Issue
        // cache refresh block, read from the cache on disk, and Issue #4009
        // AC-4 for the host free-space block, measured at call time, and
        // Issue #4234 AC-5 for the gwt process memory block, and Issue #4386
        // AC-1 for the Spotlight indexing block, and Issue #4908 AC-5 for the
        // provider usage block, read from the poller's host-local snapshot,
        // and Issue #5876's time-dependent reliability observation.
        for attached in [
            "github_budget",
            "issue_cache",
            "disk_space",
            "memory_pressure",
            "spotlight",
            "provider_usage",
            "reliability",
        ] {
            assert!(
                status
                    .as_object_mut()
                    .expect("status object")
                    .remove(attached)
                    .is_some(),
                "the offline fallback reports {attached} too: {out}"
            );
        }
        let gui_status = status
            .as_object_mut()
            .expect("status object")
            .remove("gui_status")
            .expect("GUI projection");
        let verification_capacity = status
            .as_object_mut()
            .unwrap()
            .remove("verification_capacity")
            .expect("live host verification capacity");
        assert_eq!(
            verification_capacity,
            serde_json::json!({"capacity": 2, "running": 0, "available": 2})
        );
        assert_eq!(gui_status["verification_capacity"], verification_capacity);
        assert_eq!(gui_status["state"], "launching");
        assert_eq!(gui_status["last_error"], serde_json::Value::Null);
        assert_eq!(
            gui_status["queue_len"],
            status["queue"].as_array().unwrap().len()
        );
        assert_eq!(
            gui_status["active_count"],
            status["active_launches"].as_array().unwrap().len()
        );
        assert_eq!(gui_status["max_active_agents"], status["max_active"]);
        let expected_unclaimed_claim = serde_json::json!({
            "state": "unclaimed",
            "claim_id": null,
            "owner": null,
            "expires_at": null,
            "last_attempt_at": null,
            "last_success_at": null,
            "last_failure_at": null,
            "last_failure": null,
        });
        // Issue #5140 AC-3: the legacy launching row reports its stalled
        // deadline too. Check the live-time diagnostic before comparing the
        // remaining stable projection.
        let diagnostic = status["inbox"][2]
            .as_object_mut()
            .expect("launching row")
            .remove("error_message")
            .expect("stalled launch diagnostic");
        let diagnostic = diagnostic.as_str().expect("diagnostic text");
        assert!(diagnostic.starts_with("Launch stalled: no window for "));
        assert!(diagnostic.ends_with("s (deadline 120s; issue #9)"));
        assert_eq!(gui_status["agent_capacity"], status["agent_capacity"]);
        assert_eq!(gui_status["max_active_agents_override"], 3);
        assert_eq!(status["max_active_agents_override"], 3);
        assert_eq!(status["agent_capacity"]["measurement_complete"], false);
        assert!(status["agent_capacity"]["reason"]
            .as_str()
            .unwrap()
            .contains("snapshot_unavailable"));
        status.as_object_mut().unwrap().remove("agent_capacity");
        status
            .as_object_mut()
            .unwrap()
            .remove("max_active_agents_override");
        assert_eq!(status["released"], serde_json::json!([]));
        status.as_object_mut().unwrap().remove("released");
        assert_eq!(status["scan_aborted"], false);
        status.as_object_mut().unwrap().remove("scan_aborted");
        // Issue #5132: duplicate Issue-linked worktree Sessions are reported.
        assert_eq!(
            status
                .as_object_mut()
                .unwrap()
                .remove("duplicate_worktree_sessions"),
            Some(serde_json::json!([]))
        );
        for pointer in ["/inbox", "/urgent_queue/entries"] {
            for row in status.pointer_mut(pointer).unwrap().as_array_mut().unwrap() {
                assert_eq!(row["kind"], "issue");
                row.as_object_mut().unwrap().remove("kind");
            }
        }
        let authority = status
            .as_object_mut()
            .unwrap()
            .remove("slot_accounting_authority")
            .expect("slot accounting authority is always reported");
        assert_eq!(
            authority["admission_fields"],
            serde_json::json!(["occupied_slot_count", "pending_claim_issues"])
        );
        assert_eq!(
            status["monitor_runtime_stop_requests"],
            serde_json::json!([])
        );
        status
            .as_object_mut()
            .unwrap()
            .remove("monitor_runtime_stop_requests");
        // Assert presence and null before the legacy projection comparison;
        // adding keys to its large json! fixture exceeds the macro recursion budget.
        for field in [
            "priority_reason_note",
            "priority_reason_matches_order",
            "needs_human_count",
        ] {
            assert_eq!(
                status.as_object_mut().unwrap().remove(field),
                Some(serde_json::Value::Null),
                "the degraded cache must explicitly report {field} as null"
            );
        }
        // Issue #7733 AC-2: every terminal queue member is accounted for.
        assert_eq!(
            status
                .as_object_mut()
                .unwrap()
                .remove("terminal_queue_refill"),
            Some(serde_json::json!({
                "enabled": false, "limit": 0, "counted": [2, 1],
                "uncounted": [], "hold": "disabled",
            }))
        );
        assert_eq!(
            status.as_object_mut().unwrap().remove("event_history"),
            Some(serde_json::json!([]))
        );
        assert_eq!(
            status
                .as_object_mut()
                .unwrap()
                .remove("caller_host_identity"),
            Some(serde_json::json!(crate::process::current_host_identity()))
        );
        for row in status["inbox"].as_array_mut().unwrap().iter_mut().take(2) {
            assert_eq!(
                row.as_object_mut().unwrap().remove("start_waits"),
                Some(serde_json::json!([{
                    "code": "settings_missing",
                    "message": "Agent settings are missing for this project.",
                }]))
            );
        }
        assert_eq!(
            status,
            serde_json::json!({
                // Issue #4413 AC-1/AC-3: this fallback is the rebuilt
                // projection, and `active_launches` is whatever preferences
                // still record — both facts ship with the numbers.
                "source": "degraded_cache",
                "allowed_labels": [],
                "label_excluded_count": 0,
                "label_excluded_issues": [],
                "stall_reason": "unknown",
                "project_root": dunce::canonicalize(&repo).expect("canonical project"),
                "active_launches_incomplete": true,
                "queue": [2, 1],
                "urgent_queue": {
                    "entries": [
                        {"number": 2, "queued_at": "2026-08-03T00:00:00Z",
                         "queued_by": "operator", "priority": "normal",
                         "priority_reason": "priority_order"},
                        {"number": 1, "queued_at": "2026-08-03T00:00:00Z",
                         "queued_by": "operator", "priority": "normal",
                         "priority_reason": "priority_order"},
                    ],
                    "last_seen_at": "2026-08-03T00:00:00Z",
                    "urgent_limit": 2,
                    "urgent_count": 0,
                    "urgent_overflow": 0,
                },
                "active_launches": [9],
                "occupied_slot_count": 1,
                "pending_claim_issues": [],
                "active_sessions": [],
                "active_session_count": 0,
                "worktree_sessions": [],
                "session_observation": {
                    "complete": true,
                    "uncertainties": [],
                },
                // Issue #4862 AC-5: the row-versus-session disagreement is part
                // of every status snapshot, including the rebuilt fallback —
                // a `launching` row legitimately has no session yet, so this
                // shape is the consistent one.
                "session_row_mismatch": {
                    "consistent": true,
                    "working_without_active_row": [],
                    "active_row_without_session": [],
                    "automatic_restore_sessions": [],
                },
                "max_active": 3,
                "max_active_agents_scope": "machine",
                "max_active_last_change": {
                    "changed_at": "2026-10-22T00:00:00Z",
                    "source": "json_operation",
                    "max_active_agents_override": 3,
                },
                "enabled": true,
                "autonomous_mode": false,
                "has_launch_profile": false,
                "launch_profile_summary": "configure before auto start",
                "launch_profile_candidates": [],
                // SPEC-3431 FR-024: the offline fallback serializes the same
                // projection as the daemon branch, so a caller sees one shape
                // regardless of whether the daemon happens to be publishing.
                "needs_human": [],
                "inbox": [
                    {
                        "issue_number": 2,
                        "state": "queued",
                        "exclusion_reason": "no_launch_profile",
                        "github_state": "open",
                        "issue_updated_at": "2026-08-03T00:00:00Z",
                        "readiness": "not_applicable",
                        "recoverable_merged": false,
                        "non_agent_attempts": 0,
                        "tier_input": 0,
                        "claim_diagnostics": expected_unclaimed_claim,
                    },
                    {
                        "issue_number": 1,
                        "state": "queued",
                        "exclusion_reason": "no_launch_profile",
                        "github_state": "open",
                        "issue_updated_at": "2026-08-03T00:00:00Z",
                        "readiness": "not_applicable",
                        "recoverable_merged": false,
                        "non_agent_attempts": 0,
                        "tier_input": 0,
                        "claim_diagnostics": expected_unclaimed_claim,
                    },
                    {
                        "issue_number": 9,
                        "state": "launching",
                        "github_state": "open",
                        "readiness": "not_applicable",
                        "recoverable_merged": false,
                        "non_agent_attempts": 0,
                        "tier_input": 0,
                        "claim_diagnostics": expected_unclaimed_claim,
                    },
                ],
                "inbox_coverage": {
                    "github_target_count": 0,
                    "inbox_row_count": 0,
                    "missing_issue_numbers": [],
                    "source": "cache",
                },
                // Issue #3633 AC-5: this branch rebuilds the queue from the
                // local Issue cache, which is a projection and not a scan. It
                // used to stamp the literal string `gwtd-status` into
                // `last_scan_at`, so a monitor no driver had ever scanned
                // reported a cadence — the healthy-looking snapshot that made
                // the stall unobservable. There is no scan to report, and the
                // stall says why.
                "scan_stall": "Issues has never completed a scan for this project; no driver is running",
            })
        );
    }

    /// Issue #3633 AC-5: the offline branch must report the durable cadence,
    /// not the age of its own cache rebuild.
    #[test]
    fn issue_monitor_status_reports_the_persisted_scan_time_without_a_daemon() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                last_scan_at: Some("2020-01-01T00:00:00Z".to_string()),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        assert_eq!(code, 0);
        let status: serde_json::Value = serde_json::from_str(out.trim()).expect("status json");
        assert_eq!(status["last_scan_at"], "2020-01-01T00:00:00Z");
        assert_eq!(
            status["caller_host_identity"]["host_id"],
            crate::process::current_hostname()
        );
        assert!(status["caller_host_identity"]["source"]
            .as_str()
            .is_some_and(|source| !source.is_empty()));
        assert!(
            status["scan_stall"]
                .as_str()
                .is_some_and(|reason| reason.contains("2020-01-01T00:00:00Z")),
            "a scan that last ran in 2020 must read as stalled: {status}"
        );
    }

    #[test]
    fn issue_3924_status_restores_scan_failure_without_a_daemon() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        let scan_error = serde_json::json!({
            "phase": "candidate-load", "message": "original candidate load failure",
            "recorded_at": now,
        });
        let mut prefs = serde_json::to_value(crate::IssueMonitorPrefs::default()).unwrap();
        prefs["enabled"] = serde_json::json!(true);
        prefs["last_scan_at"] = serde_json::json!(now);
        prefs["last_scan_error"] = scan_error.clone();
        crate::save_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&repo),
            &serde_json::from_value(prefs).unwrap(),
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .unwrap();
        let status: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(status["last_scan_error"], scan_error);
        assert_eq!(status["last_error_source"], "scan_failure");
        assert_eq!(status["scan_aborted"], true);
        assert!(status["last_error"]
            .as_str()
            .unwrap()
            .contains("original candidate load failure"));
    }

    /// Issue #4087 AC-1: the PM reads from the status snapshot that the full
    /// refresh has stopped, and by how much, instead of inferring it from
    /// Issues that never arrive.
    #[test]
    fn issue_monitor_status_reports_the_issue_cache_refresh_state() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        std::fs::create_dir_all(cache_root.join("7")).expect("cache entry");
        let last_full_refresh =
            (gwt_core::timestamp::UtcTimestamp::now() - time::Duration::minutes(65)).to_rfc3339();
        std::fs::write(
            cache_root.join("refresh-meta.json"),
            serde_json::json!({
                "last_full_refresh": last_full_refresh,
                "ttl_minutes": 15,
            })
            .to_string(),
        )
        .expect("write stale refresh meta");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        assert_eq!(code, 0);
        let status: serde_json::Value = serde_json::from_str(out.trim()).expect("status json");
        let issue_cache = &status["issue_cache"];
        assert_eq!(issue_cache["last_full_refresh"], last_full_refresh);
        assert_eq!(issue_cache["ttl_minutes"], 15);
        assert_eq!(issue_cache["stale"], true);
        assert!(
            issue_cache["stale_by_secs"]
                .as_u64()
                .is_some_and(|secs| (2990..=3010).contains(&secs)),
            "50 minutes past the TTL: {status}"
        );
    }

    /// Issue #3928 AC-4: the PM must be able to see, from the one snapshot it
    /// already reads, that GitHub is throttling, until when, and which callers
    /// spent the last minute's budget.
    #[test]
    fn issue_monitor_status_reports_the_github_budget_state() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let ledger = gwt_core::github_budget::BudgetLedger::global();
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let refusal =
            |at: gwt_core::timestamp::UtcTimestamp| gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".to_string(),
                limit: 0,
                remaining: 0,
                reset_at: (at + time::Duration::seconds(60)),
            };
        ledger.record_block(
            &refusal(now - time::Duration::seconds(120)),
            now - time::Duration::seconds(120),
        );
        ledger.record_block(&refusal(now), now);
        ledger.record_spawn_from(
            gwt_core::github_quota::GitHubQuota::GraphQl,
            "gwt gh issue view",
            now - time::Duration::seconds(5),
        );
        ledger.record_spawn_from(
            gwt_core::github_quota::GitHubQuota::GraphQl,
            "gwt gh issue view",
            now - time::Duration::seconds(4),
        );
        ledger.record_spawn_from(
            gwt_core::github_quota::GitHubQuota::GraphQl,
            "gwtd gh pr list",
            now - time::Duration::seconds(3),
        );
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        let status: serde_json::Value = serde_json::from_str(out.trim()).expect("status json");
        let graphql = &status["github_budget"]["graphql"];
        assert_eq!(
            status["gui_status"]["github_budget"],
            status["github_budget"]
        );
        assert_eq!(graphql["throttled"], true, "{status}");
        assert!(
            graphql["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("github_rate_limited")),
            "{status}"
        );
        assert!(graphql["backoff_until"].is_string(), "{status}");
        assert!(
            graphql["retry_after_secs"]
                .as_i64()
                .is_some_and(|secs| (0..=120).contains(&secs)),
            "the second refusal in a row waits two minutes: {status}"
        );
        assert_eq!(graphql["consecutive_refusals"], 2, "{status}");
        assert_eq!(graphql["calls_last_minute"], 3, "{status}");
        assert_eq!(
            graphql["sources_last_minute"]["gwt gh issue view"], 2,
            "{status}"
        );
        assert_eq!(
            graphql["sources_last_minute"]["gwtd gh pr list"], 1,
            "{status}"
        );
        assert_eq!(
            status["github_budget"]["core"]["throttled"], false,
            "{status}"
        );
    }

    #[test]
    fn issue_monitor_status_exposes_recoverable_legacy_merged_evidence() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                merged_issues: vec![42],
                issue_completion_migration_version: 0,
                completion_records: Vec::new(),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save legacy prefs");
        crate::try_mutate_issue_monitor_prefs(&prefs_path, |prefs| {
            let mut monitor = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                prefs.clone(),
            );
            monitor.terminal_queue_push(&[42], "operator", "2026-08-03T00:00:00Z");
            *prefs = monitor.prefs();
            Ok(())
        })
        .expect("explicit queue fixture");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        gwt_github::Cache::new(cache_root)
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(42),
                title: "Still open".to_string(),
                body: String::new(),
                labels: Vec::new(),
                state: IssueState::Open,
                updated_at: UpdatedAt::new("2026-08-15T00:00:00Z"),
                comments: Vec::new(),
            })
            .expect("write cache");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        )
        .expect("status");

        assert_eq!(code, 0);
        let status: serde_json::Value = serde_json::from_str(out.trim()).expect("status json");
        assert_eq!(status["inbox"][0]["issue_number"], 42);
        assert_eq!(status["inbox"][0]["github_state"], "open");
        assert_eq!(status["inbox"][0]["state"], "merged");
        assert_eq!(status["inbox"][0]["recoverable_merged"], true);
        assert_eq!(status["inbox"][0]["completion_reason"], "legacy_unverified");
    }

    #[test]
    #[cfg(unix)]
    fn issue_monitor_status_prefers_live_daemon_queue_over_cached_candidates() {
        let tmp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        crate::machine_agent_settings::set(
            Some(3),
            crate::issue_monitor::IssueMonitorMaxActiveChangeSource::JsonOperation,
            "2026-10-19T00:01:00Z",
        )
        .expect("seed machine Manual capacity and provenance");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                max_active_agents: 3,
                launched_issues: vec![
                    crate::IssueMonitorLaunchedIssue {
                        issue_number: 43,
                        window_id: "tab-1::current".to_string(),
                    },
                    crate::IssueMonitorLaunchedIssue {
                        issue_number: 44,
                        window_id: "tab-1::missing".to_string(),
                    },
                    crate::IssueMonitorLaunchedIssue {
                        issue_number: 46,
                        window_id: "tab-1::closed".to_string(),
                    },
                ],
                launched_claims: [
                    (43, "current-claim".to_string()),
                    (44, "missing-claim".to_string()),
                ]
                .into(),
                queued_launch_session_strategies: [(
                    45,
                    crate::IssueMonitorLaunchSessionStrategy::FreshRequired,
                )]
                .into(),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let current_change = serde_json::json!({
            "changed_at": "2026-10-19T00:01:00Z",
            "source": "json_operation",
            "max_active_agents_override": 3,
        });
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
        gwt_github::Cache::new(cache_root.clone())
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(42),
                title: "Claimed elsewhere".to_string(),
                body: String::new(),
                labels: Vec::new(),
                state: IssueState::Open,
                updated_at: UpdatedAt::new("2026-08-03T00:00:00Z"),
                comments: Vec::new(),
            })
            .expect("write stale cache candidate");
        gwt_github::Cache::new(cache_root)
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(46),
                title: "Closed but still reserved".to_string(),
                body: String::new(),
                labels: Vec::new(),
                state: IssueState::Closed,
                updated_at: UpdatedAt::new("2026-08-03T00:00:00Z"),
                comments: Vec::new(),
            })
            .expect("write closed cache entry");

        let scope = gwt_core::daemon::RuntimeScope::from_project_root(
            &repo,
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .expect("runtime scope");
        let socket_path = tmp.path().join("live-status.sock");
        let listener =
            UnixListener::bind(gwt_core::test_support::checked_socket_path(&socket_path))
                .expect("bind live daemon");
        listener
            .set_nonblocking(true)
            .expect("nonblocking live daemon");
        let endpoint = gwt_core::daemon::DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            socket_path.to_string_lossy().to_string(),
            "live-status-token".to_string(),
            "test-daemon".to_string(),
        );
        gwt_core::daemon::persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist live daemon endpoint");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            // SPEC #4740: the daemon serves until the test stops it. A lifetime
            // measured from spawn turned a slow second client into a cache
            // fallback (`unknown_issue`) under load.
            while !server_stop.load(Ordering::Acquire) {
                let (stream, _) = match listener.accept() {
                    Ok(accepted) => accepted,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        // test-hygiene: allow-short-duration Polling interval of a non-blocking accept; the connection or the shutdown signal decides.
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => panic!("accept status client: {error}"),
                };
                stream
                    .set_nonblocking(false)
                    .expect("blocking status client stream");
                let mut reader =
                    std::io::BufReader::new(stream.try_clone().expect("clone status stream"));
                let mut writer = stream;
                let mut line = String::new();
                reader.read_line(&mut line).expect("read status handshake");
                let request: gwt_core::daemon::IpcHandshakeRequest =
                    serde_json::from_str(line.trim_end()).expect("parse status handshake");
                assert_eq!(request.scope, scope);
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&gwt_core::daemon::IpcHandshakeResponse {
                        protocol_version: gwt_core::daemon::DAEMON_PROTOCOL_VERSION,
                        daemon_version: "test-daemon".to_string(),
                        accepted: true,
                        rejection_reason: None,
                    })
                    .expect("serialize status handshake")
                )
                .expect("write status handshake");
                line.clear();
                reader.read_line(&mut line).expect("read status request");
                assert!(matches!(
                    serde_json::from_str::<gwt_core::daemon::ClientFrame>(line.trim_end())
                        .expect("parse status request"),
                    gwt_core::daemon::ClientFrame::Status
                ));
                writeln!(
                    writer,
                    "{}",
                    serde_json::json!({
                        "type": "status",
                        "protocol_version": gwt_core::daemon::DAEMON_PROTOCOL_VERSION,
                        "daemon_version": "test-daemon",
                        "uptime_seconds": 1,
                        "broadcast_channels": 1,
                        "connections": 1,
                        "issue_monitor": {
                            "queue": [],
                            "active_launches": [43, 45, 46, 47],
                            "pending_claim_issues": [],
                            "needs_human": [43, 45],
                            "inbox": [{
                                "issue_number": 43,
                                "state": "needs_human",
                                "claim_id": "stale-claim",
                                "delivery_id": "stale-delivery",
                                "launched_window_id": "tab-1::stale"
                            }, {
                                "issue_number": 45,
                                "state": "launched",
                                "claim_id": "released-claim",
                                "launched_window_id": "tab-1::released"
                            }, {
                                "issue_number": 46,
                                "state": "launched",
                                "github_state": "closed",
                                "launched_window_id": "tab-1::closed"
                            }, {
                                "issue_number": 47,
                                "state": "not_ready",
                                "github_state": "open"
                            }],
                            "max_active": 1,
                            "max_active_last_change": {
                                "changed_at": "2026-10-19T00:00:00Z",
                                "source": "gui",
                                "max_active_agents_override": 1
                            },
                            "slot_occupancy": {
                                "occupied": 1, "max_active": 1,
                                "occupants": [{"kind":"review", "issue_number":43,
                                    "release_operation":"issue.monitor.review_verdict"}]
                            },
                            "enabled": false,
                            "autonomous_mode": false,
                            "has_launch_profile": false
                        }
                    })
                )
                .expect("write live status");
            }
        });

        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        let result = run(
            &mut env,
            IssueCommand::MonitorStatus { project_root: None },
            &mut out,
        );
        // Issue #7569: the daemon still counts a live pane after its launch
        // binding disappears. A stale Open row is only an observation.
        let prefs_before_stop = std::fs::read(&prefs_path);
        let mut stop_out = String::new();
        let stop_result = run(
            &mut env,
            IssueCommand::MonitorStop {
                project_root: None,
                number: 47,
                reason: "release the observed slot".to_string(),
                remove_from_queue: true,
                claim_id: None,
                delivery_id: None,
                window_id: None,
            },
            &mut stop_out,
        );
        stop.store(true, Ordering::Release);
        server.join().expect("live daemon joins");
        result.expect("status");
        let prefs_before_stop = prefs_before_stop.expect("prefs before stop");

        let status: serde_json::Value = serde_json::from_str(out.trim()).expect("status JSON");
        assert_eq!(status["queue"], serde_json::json!([]));
        // Issue #3732 AC-1/AC-2: keep the live daemon's queue, but publish
        // exactly the durable identity that the next control call validates.
        assert_eq!(status["inbox"][0]["claim_id"], "current-claim");
        assert_eq!(status["inbox"][0]["launched_window_id"], "tab-1::current");
        assert!(status["inbox"][0]["delivery_id"].is_null());
        assert_eq!(status["inbox"][0]["state"], "launched");
        assert_eq!(status["active_launches"], serde_json::json!([43, 44]));
        assert_eq!(
            status["occupied_slot_count"], 4,
            "legacy publisher reservations must survive control identity reconciliation"
        );
        assert_eq!(status["max_active"], 3);
        assert_eq!(status["max_active_last_change"], current_change);
        // The legacy publisher omitted capacity fields. Current durable mode
        // and the shared measurement still govern the actionable projection.
        assert_eq!(status["source"], "daemon");
        assert_eq!(status["slot_occupancy"]["occupants"][0]["kind"], "review");
        assert_eq!(status["inbox"][0]["kind"], "issue");
        assert_eq!(status["max_active_agents_override"], 3);
        assert_eq!(status["agent_capacity"]["measurement_complete"], false);
        assert!(status["agent_capacity"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("snapshot_unavailable")));
        assert_eq!(status["launch_capacity"]["admission_saturated"], true);
        assert_eq!(status["launch_capacity"]["reserved_slot_count"], 4);
        assert_eq!(
            status["launch_capacity"]["reservation_snapshot"],
            "before_control_and_closed_issue_reconciliation"
        );
        assert_eq!(status["launch_capacity"]["reported_max_active"], 1);
        assert_eq!(status["launch_capacity"]["configured_max_active"], 3);
        assert_eq!(status["launch_capacity"]["source"], "daemon");
        assert_eq!(
            status["launch_capacity"]["implementation_launches"],
            serde_json::json!([43, 45, 46, 47]),
            "control identity and closed-Issue action filtering must not hide reported reservations"
        );
        assert_eq!(status["needs_human"], serde_json::json!([]));
        let rows = status["inbox"].as_array().expect("inbox rows");
        let missing = rows
            .iter()
            .find(|row| row["issue_number"] == 44)
            .expect("new launch");
        assert_eq!(missing["claim_id"], "missing-claim");
        assert_eq!(missing["launched_window_id"], "tab-1::missing");
        assert_eq!(missing["state"], "launched");
        let released = rows
            .iter()
            .find(|row| row["issue_number"] == 45)
            .expect("released launch");
        assert_eq!(released["state"], "queued");
        assert!(released["claim_id"].is_null());
        assert!(released["launched_window_id"].is_null());

        assert_eq!(stop_result.expect("stop runs"), 1);
        let refusal: serde_json::Value =
            serde_json::from_str(stop_out.trim()).expect("stop refusal JSON");
        assert_eq!(refusal["mismatch"], "launch_record_missing", "{refusal}");
        assert_eq!(refusal["live_launch"]["active"], false);
        assert_eq!(refusal["observed_launch"]["inbox_state"], "not_ready");
        assert_eq!(refusal["recovery"]["operation"], "pane.list");
        assert!(refusal["detail"]
            .as_str()
            .expect("detail")
            .contains("pane.close"));
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs after stop"),
            prefs_before_stop
        );
    }

    #[test]
    fn issue_4783_status_keeps_daemon_lifecycle_without_durable_decision() {
        let authority = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        let mut published = authority.agent_status();
        published.inbox = vec![
            mismatch_row(42, crate::MonitorInboxState::Launched, None),
            mismatch_row(43, crate::MonitorInboxState::Launched, Some("tab-1::old")),
        ];
        published.inbox[1].claim_id = Some("old-claim".into());

        attach_monitor_control_identity(&authority, &mut published);

        assert!(published.queue.is_empty());
        assert!(published.active_launches.is_empty());
        for row in published.inbox {
            assert_eq!(row.state, crate::MonitorInboxState::Launched);
            assert_eq!(row.claim_id, None);
            assert_eq!(row.launched_window_id, None);
        }
    }

    /// Issue #4231 AC-5: `priority_order` is an ordering, not queue membership.
    /// The reply must say so and name the numbers that have no inbox row,
    /// because `ok: true` plus the new order read as "queued" to the PM.
    #[test]
    fn issue_monitor_priority_operations_state_they_do_not_enqueue() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());

        for (command, expected) in [
            (
                IssueCommand::MonitorPrioritySet {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    issue_numbers: vec![8, 5],
                },
                vec![8, 5],
            ),
            (
                IssueCommand::MonitorPriorityMove {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    number: 13,
                    position: crate::cli::IssueMonitorPriorityPosition::Head,
                },
                vec![13],
            ),
        ] {
            let mut out = String::new();
            assert_eq!(run(&mut env, command, &mut out).expect("priority op"), 0);
            let reply: serde_json::Value = serde_json::from_str(out.trim()).expect("json reply");
            assert!(
                reply["note"]
                    .as_str()
                    .is_some_and(|note| note.contains("does not enqueue")),
                "{reply}"
            );
            let missing = reply["not_in_inbox"]
                .as_array()
                .expect("not_in_inbox")
                .iter()
                .map(|row| {
                    assert_eq!(row["reason"], "no_inbox_row", "{reply}");
                    row["issue_number"].as_u64().expect("issue_number")
                })
                .collect::<Vec<_>>();
            assert_eq!(missing, expected, "{reply}");
        }
    }

    #[test]
    fn issue_monitor_priority_operations_reorder_the_local_terminal_queue() {
        // Issue #5079: admission walks the stored terminal queue, so a
        // priority write must reorder it or the scan keeps launching FIFO.
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let host = crate::process::current_hostname();
        let entry =
            |number: u64, queued_at: &str| crate::issue_monitor::IssueMonitorTerminalQueueEntry {
                number,
                queued_at: queued_at.to_string(),
                queued_by: "operation".to_string(),
                ..Default::default()
            };
        let mut prefs = crate::IssueMonitorPrefs::default();
        prefs.terminal_queues.insert(
            host.clone(),
            crate::issue_monitor::IssueMonitorTerminalQueue {
                entries: vec![
                    entry(1, "2026-10-01T00:00:00Z"),
                    entry(2, "2026-10-02T00:00:00Z"),
                    entry(3, "2026-10-03T00:00:00Z"),
                    entry(4, "2026-10-04T00:00:00Z"),
                ],
                last_seen_at: None,
            },
        );
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let queue_order = || {
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("load prefs")
                .terminal_queues
                .get(&host)
                .expect("local queue")
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>()
        };

        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorPrioritySet {
                reason: None,
                expected_priority_order: None,
                project_root: Some(repo.clone()),
                issue_numbers: vec![3, 1],
            },
            &mut out,
        )
        .expect("priority set");
        assert_eq!(queue_order(), vec![3, 1, 2, 4]);
        let saved = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        let entries = monitor_queue_reply(&saved, None)["entries"].clone();
        assert_eq!(entries[0]["priority_reason"], "priority_order");
        assert_eq!(entries[1]["priority_reason"], "priority_order");
        assert_eq!(entries[2]["priority_reason"], "normal_order");
        assert_eq!(entries[3]["priority_reason"], "normal_order");

        out.clear();
        run(
            &mut env,
            IssueCommand::MonitorPriorityMove {
                reason: None,
                expected_priority_order: None,
                project_root: Some(repo.clone()),
                number: 4,
                position: crate::cli::IssueMonitorPriorityPosition::Index(1),
            },
            &mut out,
        )
        .expect("priority move");
        assert_eq!(queue_order(), vec![3, 4, 1, 2]);
    }

    #[test]
    fn issue_monitor_priority_operations_select_the_next_runnable_issue() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let now = "2026-10-06T00:00:00Z";
        let candidates = [1, 2, 3].map(|number| crate::IssueMonitorIssue {
            author_login: None,
            number,
            title: format!("Issue {number}"),
            labels: vec!["bug".to_string()],
            state: crate::IssueMonitorIssueState::Open,
            body: None,
            url: None,
            readiness: crate::IssueMonitorReadiness::NotApplicable,
            updated_at: None,
        });
        let mut env = crate::cli::TestEnv::new(repo.clone());
        for (command, expected_head) in [
            (
                IssueCommand::MonitorPrioritySet {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    issue_numbers: vec![3, 1],
                },
                3,
            ),
            (
                IssueCommand::MonitorPriorityMove {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    number: 2,
                    position: crate::cli::IssueMonitorPriorityPosition::Head,
                },
                2,
            ),
        ] {
            let mut monitor = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                crate::IssueMonitorPrefs {
                    max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                    enabled: true,
                    ..Default::default()
                },
            );
            monitor.set_source_repository(Some(("example", "repo")));
            monitor.set_gui_connected(true);
            monitor.terminal_queue_push(&[1, 2, 3], "operation", now);
            crate::scan_issue_monitor_candidates(&mut monitor, &candidates, now);
            assert_eq!(monitor.queued_issue_numbers(), vec![1, 2, 3]);
            crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs())
                .expect("seed FIFO queue");

            run(&mut env, command, &mut String::new()).expect("priority operation");
            let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("read priority update");
            // The scan driver must pick up the write, rather than re-sorting
            // through set_priority_order in a test-only candidate helper.
            monitor.rebase_daemon_driver_prefs(&prefs);
            crate::scan_issue_monitor_candidates(&mut monitor, &candidates, now);
            assert_eq!(
                monitor
                    .next_launch_request(now)
                    .expect("free slot")
                    .issue_number,
                expected_head,
                "the next scan must select the priority head instead of FIFO issue 1"
            );
        }
    }

    #[test]
    fn issue_monitor_priority_reason_note_roundtrips_without_claiming_freshness() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_monitor_test_repository(&repo, "https://github.com/example/repo.git");
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut env = crate::cli::TestEnv::new(repo);
        let mut invoke = |operation, params| {
            let super::super::CliCommand::Issue(command) =
                super::super::json_envelope::parse_operation(operation, &params).unwrap()
            else {
                panic!("expected Issue command")
            };
            let mut out = String::new();
            run(&mut env, command, &mut out)
                .map(|_| serde_json::from_str::<serde_json::Value>(&out).unwrap())
        };
        let reply = invoke(
            "issue.monitor.priority.set",
            serde_json::json!({
                "issue_numbers":[1,2], "expected_priority_order":[], "reason":"Unblock the release"
            }),
        )
        .unwrap();
        let note = reply["priority_reason_note"].clone();
        assert_eq!(note["reason"], "Unblock the release");
        assert_eq!(note["priority_order"], serde_json::json!([1, 2]));
        let at = time::OffsetDateTime::parse(
            note["recorded_at"].as_str().unwrap(),
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        assert_eq!(at.offset(), time::UtcOffset::UTC);
        assert_eq!(reply["priority_reason_matches_order"], true);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["priority_reason_note"], note);

        let before = std::fs::read(&path).unwrap();
        for params in [
            serde_json::json!({"number":2,"reason":"stale","expected_priority_order":[]}),
            serde_json::json!({"number":2,"reason":"bad position","position":9}),
        ] {
            assert!(invoke("issue.monitor.priority.move", params).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        let moved = invoke(
            "issue.monitor.priority-move",
            serde_json::json!({
                "number":2, "expected_priority_order":[1,2], "reason":"Fix the blocker first"
            }),
        )
        .unwrap();
        assert_eq!(
            moved["priority_reason_note"]["priority_order"],
            serde_json::json!([2, 1])
        );
        assert_eq!(
            moved["priority_reason_note"]["reason"],
            "Fix the blocker first"
        );
        let historical = moved["priority_reason_note"].clone();
        let unreasoned = invoke(
            "issue.monitor.priority-set",
            serde_json::json!({
                "issue_numbers":[1,2]
            }),
        )
        .unwrap();
        assert_eq!(unreasoned["priority_reason_note"], historical);
        assert_eq!(unreasoned["priority_reason_matches_order"], false);
        let status = invoke("issue.monitor.status", serde_json::json!({})).unwrap();
        assert_eq!(status["priority_reason_note"], historical);
        assert_eq!(status["priority_reason_matches_order"], false);
    }

    #[test]
    fn issue_monitor_priority_compare_and_set_preserves_unseen_updates() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::IssueMonitorPrefs {
                priority_order: vec![1, 2, 3],
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[1, 2, 3], "operator", "2026-08-03T00:00:00Z");
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).unwrap();
        let mut env = crate::cli::TestEnv::new(repo);
        let mut invoke = |operation, params| {
            let super::super::CliCommand::Issue(command) =
                super::super::json_envelope::parse_operation(operation, &params).unwrap()
            else {
                panic!("expected Issue command")
            };
            let mut out = String::new();
            run(&mut env, command, &mut out).map(|_| out)
        };
        let before = std::fs::read(&path).unwrap();
        for (operation, params) in [
            (
                "issue.monitor.priority.set",
                serde_json::json!({"issue_numbers":[3, 1], "expected_priority_order":[1, 2]}),
            ),
            (
                "issue.monitor.priority.move",
                serde_json::json!({"number":3, "expected_priority_order":[3, 2, 1]}),
            ),
            (
                "issue.monitor.priority.set",
                serde_json::json!({"issue_numbers":[3], "expected_priority_order":[]}),
            ),
        ] {
            let error = invoke(operation, params)
                .expect_err("stale order must be refused")
                .to_string();
            assert!(error.contains("priority_order changed"), "{error}");
            assert!(error.contains("issue.monitor.status"), "{error}");
            assert_eq!(
                std::fs::read(&path).unwrap(),
                before,
                "prefs and terminal queue must remain unchanged"
            );
        }
        let changed = invoke(
            "issue.monitor.priority.set",
            serde_json::json!({"issue_numbers":[3, 2, 1], "expected_priority_order":[1, 2, 3]}),
        )
        .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&changed).unwrap()["priority_order"],
            serde_json::json!([3, 2, 1])
        );
        invoke(
            "issue.monitor.priority.move",
            serde_json::json!({"number":2, "expected_priority_order":[3, 2, 1]}),
        )
        .unwrap();
        assert_eq!(
            crate::load_issue_monitor_prefs(&path)
                .unwrap()
                .priority_order,
            vec![2, 3, 1]
        );
        invoke(
            "issue.monitor.priority.set",
            serde_json::json!({"issue_numbers":[]}),
        )
        .unwrap();
        invoke(
            "issue.monitor.priority.set",
            serde_json::json!({"issue_numbers":[7], "expected_priority_order":[]}),
        )
        .unwrap();
        assert_eq!(
            crate::load_issue_monitor_prefs(&path)
                .unwrap()
                .priority_order,
            vec![7]
        );
    }

    #[test]
    fn issue_monitor_priority_operations_roundtrip_and_reject_out_of_range() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                priority_order: vec![1, 2, 3],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorPriorityMove {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    number: 1,
                    position: crate::cli::IssueMonitorPriorityPosition::Index(2),
                },
                &mut out,
            )
            .expect("move backward"),
            0
        );
        assert_eq!(
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("load backward move")
                .priority_order,
            vec![2, 3, 1]
        );
        run(
            &mut env,
            IssueCommand::MonitorPrioritySet {
                reason: None,
                expected_priority_order: None,
                project_root: Some(repo.clone()),
                issue_numbers: vec![1, 2, 3],
            },
            &mut out,
        )
        .expect("restore priorities");
        out.clear();

        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorPriorityMove {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    number: 2,
                    position: crate::cli::IssueMonitorPriorityPosition::Head,
                },
                &mut out,
            )
            .expect("move"),
            0
        );
        assert_eq!(
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("load moved prefs")
                .priority_order,
            vec![2, 1, 3]
        );

        out.clear();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorPrioritySet {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    issue_numbers: vec![8, 5],
                },
                &mut out,
            )
            .expect("set"),
            0
        );
        assert_eq!(
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("load set prefs")
                .priority_order,
            vec![8, 5]
        );

        out.clear();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorPriorityMove {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo.clone()),
                    number: 13,
                    position: crate::cli::IssueMonitorPriorityPosition::Index(1),
                },
                &mut out,
            )
            .expect("insert missing priority"),
            0
        );
        assert_eq!(
            crate::load_issue_monitor_prefs(&prefs_path)
                .expect("load inserted prefs")
                .priority_order,
            vec![8, 13, 5]
        );

        let before = std::fs::read(&prefs_path).expect("prefs bytes");
        out.clear();
        assert!(run(
            &mut env,
            IssueCommand::MonitorPriorityMove {
                reason: None,
                expected_priority_order: None,
                project_root: Some(repo.clone()),
                number: 13,
                position: crate::cli::IssueMonitorPriorityPosition::Index(4),
            },
            &mut out,
        )
        .is_err());
        assert_eq!(std::fs::read(&prefs_path).expect("prefs bytes"), before);

        out.clear();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorPrioritySet {
                    reason: None,
                    expected_priority_order: None,
                    project_root: Some(repo),
                    issue_numbers: Vec::new(),
                },
                &mut out,
            )
            .expect("clear priorities"),
            0
        );
        assert!(crate::load_issue_monitor_prefs(&prefs_path)
            .expect("load cleared prefs")
            .priority_order
            .is_empty());

        out.clear();
        assert!(run(
            &mut env,
            IssueCommand::MonitorPrioritySet {
                reason: None,
                expected_priority_order: None,
                project_root: Some(tmp.path().join("missing-project")),
                issue_numbers: vec![99],
            },
            &mut out,
        )
        .is_err());
    }

    /// Issue #4037 AC-3 / AC-5: `update_drain:true` records a manual drain in
    /// the durable prefs and `update_drain:false` clears it, neither touching
    /// the launch ledgers the way `enabled:false` does.
    #[test]
    fn issue_monitor_config_set_update_drain_is_non_destructive_without_daemon() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let seeded = crate::IssueMonitorPrefs {
            enabled: true,
            autonomous_mode: true,
            launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                issue_number: 42,
                window_id: "tab-1::agent-1".to_string(),
            }],
            launch_bindings: std::collections::BTreeMap::from([("tab-1::agent-1".to_string(), 42)]),
            ..crate::IssueMonitorPrefs::default()
        };
        crate::save_issue_monitor_prefs(&prefs_path, &seeded).expect("save prefs");
        let before = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        let ledgers = |prefs: &crate::IssueMonitorPrefs| {
            (
                prefs.enabled,
                prefs.autonomous_mode,
                prefs.max_active_agents,
                prefs.launched_issues.clone(),
                prefs.launch_bindings.clone(),
                prefs.launched_claims.clone(),
                prefs.launching_issues.clone(),
                prefs.pending_effects.clone(),
                prefs.pending_launch_deliveries.clone(),
                prefs.effect_authority_epoch,
            )
        };
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: Some(repo.clone()),
                enabled: None,
                autonomous_mode: None,
                max_active: None,
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: None,
                update_drain: Some(crate::IssueMonitorUpdateDrainControl::Toggle(true)),
            },
            &mut out,
        )
        .expect("config set");
        assert_eq!(code, 0);
        let drained = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        let drain = drained.update_drain.clone().expect("drain recorded");
        assert_eq!(drain.reason, crate::IssueMonitorUpdateDrainReason::Manual);
        assert_eq!(drain.version, env!("CARGO_PKG_VERSION"));
        assert!(!drain.since.is_empty());
        assert_eq!(
            ledgers(&drained),
            ledgers(&before),
            "the drain must not touch the launch ledgers"
        );
        let reply: serde_json::Value = serde_json::from_str(out.trim()).expect("reply json");
        assert_eq!(reply["update_drain"]["reason"], "manual");
        assert_eq!(reply["enabled"], true);

        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: Some(repo),
                enabled: None,
                autonomous_mode: None,
                max_active: None,
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: None,
                update_drain: Some(crate::IssueMonitorUpdateDrainControl::Toggle(false)),
            },
            &mut out,
        )
        .expect("config clear");
        assert_eq!(code, 0);
        let cleared = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        assert!(cleared.update_drain.is_none());
        assert_eq!(ledgers(&cleared), ledgers(&before));
        let reply: serde_json::Value = serde_json::from_str(out.trim()).expect("reply json");
        assert!(reply["update_drain"].is_null());
    }

    #[test]
    fn issue_monitor_config_set_guard_rejects_stale_fallback_without_saving() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        issue_6899_stage_update(tmp.path());
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let seed = crate::IssueMonitorPrefs {
            max_active_agents: 3,
            agent_roster: Some(
                serde_json::from_value(serde_json::json!({
                    "schema_version": 1, "revision": 1,
                    "members": [{
                        "agent_member_id": "00000000-0000-4000-8000-000000000001",
                        "name": "Ada", "enabled": true, "agent_id": "codex",
                        "created_at": "2026-10-22T00:00:00Z"
                    }]
                }))
                .unwrap(),
            ),
            ..Default::default()
        };
        crate::save_issue_monitor_prefs(&path, &seed).unwrap();
        let before = std::fs::read(&path).unwrap();
        let super::super::CliCommand::Issue(command) =
            super::super::json_envelope::parse_operation(
                "issue.monitor.config.set",
                &serde_json::json!({
                    "max_active": 3, "allowed_labels": ["backend"], "update_drain": false,
                    "expected_config_token": "unobserved-config"
                }),
            )
            .unwrap()
        else {
            panic!("expected Issue command")
        };
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        let error = run(&mut env, command, &mut out).expect_err("stale config must be refused");
        assert!(
            error.to_string().contains("issue.monitor.status"),
            "{error}"
        );
        assert!(out.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(
            !gwt_core::update::load_pending_update_manifest()
                .unwrap()
                .auto_apply_deferred
        );
        let machine_before = std::fs::read(crate::machine_agent_settings::path()).unwrap();
        let observed = crate::load_issue_monitor_prefs(&path)
            .unwrap()
            .config_token();
        let super::super::CliCommand::Issue(command) =
            super::super::json_envelope::parse_operation(
                "issue.monitor.config-set",
                &serde_json::json!({
                    "max_active": 3, "allowed_labels": ["backend"],
                    "expected_config_token": observed
                }),
            )
            .unwrap()
        else {
            panic!("expected Issue command")
        };
        assert_eq!(run(&mut env, command, &mut out).unwrap(), 0);
        let saved = crate::load_issue_monitor_prefs(&path).unwrap();
        let reply: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(saved.max_active_agents, 3);
        assert_eq!(saved.agent_roster.as_ref().unwrap().enabled_count(), 3);
        assert_eq!(
            crate::machine_agent_settings::load()
                .unwrap()
                .unwrap()
                .manual_limit,
            Some(3)
        );
        assert_ne!(
            std::fs::read(crate::machine_agent_settings::path()).unwrap(),
            machine_before
        );
        assert_eq!(saved.allowed_labels, ["backend"]);
        assert_eq!(reply["saved_config"], saved.config_observation());
        assert_eq!(reply["config_token"], saved.config_token());
        assert_ne!(reply["config_token"], observed);
    }

    #[test]
    fn issue_monitor_config_set_reports_partial_shared_policy_save() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&path, &crate::IssueMonitorPrefs::default()).unwrap();
        let _fault = gwt_core::test_support::ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            &path,
        );
        std::fs::write(path.with_extension("parent-sync-fail-once"), "fail").unwrap();
        let super::super::CliCommand::Issue(command) =
            super::super::json_envelope::parse_operation(
                "issue.monitor.config.set",
                &serde_json::json!({"max_active": 4, "allowed_labels": ["backend"]}),
            )
            .unwrap()
        else {
            panic!("expected Issue command")
        };
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        let error = run(&mut env, command, &mut out).unwrap_err().to_string();
        assert!(error.contains("outcome is uncertain"), "{error}");
        assert!(error.contains("Re-read issue.monitor.status"), "{error}");
        assert!(out.is_empty());
        assert_eq!(
            crate::machine_agent_settings::load()
                .unwrap()
                .unwrap()
                .manual_limit,
            Some(4)
        );
    }

    #[test]
    #[cfg(unix)]
    fn issue_4804_recovery_blocked_pm_can_disable_and_set_capacity() {
        // SPEC #4740: the subject is the committed config, not how fast the
        // control is published.
        let _control_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
            &crate::daemon_publisher::DURABLE_ISSUE_MONITOR_CONTROL_BUDGET,
        );
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = gwt_core::test_support::socket_tempdir().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                effect_authority_epoch: 7,
                ..Default::default()
            },
        )
        .unwrap();
        let marker = prefs_path.with_extension("shutdown-revoke");
        crate::persist_issue_monitor_authority_fence(
            &prefs_path,
            &crate::IssueMonitorAuthorityFence::current_process(),
        )
        .unwrap();
        let fence_before = std::fs::read(&marker).unwrap();
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&repo),
            crate::pm_registry::PmRegistration {
                session_id: "pm-session".into(),
                agent_id: "codex".into(),
                worktree_path: repo.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let _pm = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "pm-session",
        );
        let (stop, server) = spawn_quota_hold_clear_daemon(
            tmp.path(),
            &repo,
            gwt_core::daemon::DaemonFrame::Error {
                message: crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR
                    .into(),
            },
            "config_set",
        );
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        let result = run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: None,
                enabled: Some(false),
                autonomous_mode: None,
                max_active: Some(2),
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: None,
                update_drain: None,
            },
            &mut out,
        );
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        assert_eq!(result.unwrap(), 0);
        let saved = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.effect_authority_epoch, 8);
        assert_eq!(saved.max_active_agents, 2);
        assert_eq!(
            crate::machine_agent_settings::load()
                .unwrap()
                .unwrap()
                .manual_limit,
            Some(2)
        );
        assert_eq!(std::fs::read(marker).unwrap(), fence_before);
        // The emergency path must not grant ON, unrelated writes, or non-PM control.
        for (session, enabled, allowed_labels) in [
            ("pm-session", Some(true), None),
            ("pm-session", Some(false), Some(vec!["backend".to_string()])),
            ("other-agent", Some(false), None),
        ] {
            let _caller = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                session,
            );
            std::fs::remove_file(tmp.path().join("quota-hold.sock")).unwrap();
            let before = std::fs::read(&prefs_path).unwrap();
            let machine_before = std::fs::read(crate::machine_agent_settings::path()).unwrap();
            let (stop, server) = spawn_quota_hold_clear_daemon(
                tmp.path(),
                env.repo_path(),
                gwt_core::daemon::DaemonFrame::Error {
                    message:
                        crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR
                            .into(),
                },
                "config_set",
            );
            out.clear();
            let result = run(
                &mut env,
                IssueCommand::MonitorConfigSet {
                    expected_config_token: None,
                    allowed_labels,
                    project_root: None,
                    enabled,
                    autonomous_mode: None,
                    max_active: Some(4),
                    max_active_auto: false,
                    auto_close_merged_issues: None,
                    launch_agent: None,
                    update_drain: None,
                },
                &mut out,
            );
            stop.store(true, Ordering::Release);
            server.join().unwrap();
            assert!(result.is_err());
            assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
            assert_eq!(
                std::fs::read(crate::machine_agent_settings::path()).unwrap(),
                machine_before
            );
        }
        // Missing shared settings must not make an OFF-only recovery depend
        // on their unavailable migration lock. Preserve the legacy capacity.
        let legacy = crate::IssueMonitorPrefs {
            enabled: true,
            effect_authority_epoch: 11,
            max_active_agents: 7,
            max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
            ..Default::default()
        };
        let mut legacy_json = serde_json::to_value(&legacy).unwrap();
        legacy_json["auto_apply_updates"] = serde_json::json!(false);
        std::fs::write(&prefs_path, serde_json::to_vec(&legacy_json).unwrap()).unwrap();
        std::fs::remove_file(crate::machine_agent_settings::path()).unwrap();
        let machine_lock = crate::machine_agent_settings::path().with_extension("lock");
        std::fs::remove_file(&machine_lock).unwrap();
        std::fs::create_dir(&machine_lock).unwrap();
        let token = legacy.config_token();
        for (expected, max_active, succeeds) in [
            ("stale-token", None, false),
            (token.as_str(), Some(4), false),
            (token.as_str(), None, true),
        ] {
            std::fs::remove_file(tmp.path().join("quota-hold.sock")).unwrap();
            let before = std::fs::read(&prefs_path).unwrap();
            let (stop, server) = spawn_quota_hold_clear_daemon(
                tmp.path(),
                env.repo_path(),
                gwt_core::daemon::DaemonFrame::Error {
                    message:
                        crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR
                            .into(),
                },
                "config_set_if_matches",
            );
            out.clear();
            let result = run(
                &mut env,
                IssueCommand::MonitorConfigSet {
                    expected_config_token: Some(expected.to_string()),
                    allowed_labels: None,
                    project_root: None,
                    enabled: Some(false),
                    autonomous_mode: None,
                    max_active,
                    max_active_auto: false,
                    auto_close_merged_issues: None,
                    launch_agent: None,
                    update_drain: None,
                },
                &mut out,
            );
            stop.store(true, Ordering::Release);
            server.join().unwrap();
            assert_eq!(result.is_ok(), succeeds, "{result:?}");
            if expected == "stale-token" {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains(crate::issue_monitor::ISSUE_MONITOR_CONFIG_CONFLICT_ERROR));
            }
            assert!(!crate::machine_agent_settings::path().exists());
            if succeeds {
                let saved = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
                assert!(!saved.enabled);
                assert_eq!(saved.effect_authority_epoch, 12);
                assert_eq!(saved.max_active_agents, 7);
                assert_eq!(saved.max_active_agents_mode, legacy.max_active_agents_mode);
                let raw: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&prefs_path).unwrap()).unwrap();
                assert_eq!(raw["auto_apply_updates"], false);
            } else {
                assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
            }
        }
    }

    #[test]
    fn issue_monitor_config_set_falls_back_safely_when_daemon_is_absent() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut seed = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::IssueMonitorPrefs {
                enabled: true,
                autonomous_mode: true,
                ..crate::IssueMonitorPrefs::default()
            },
        );
        seed.terminal_queue_push(&[42], "test", "2026-10-22T00:00:00Z");
        seed.set_autonomous_phase(42, crate::AutonomousPhase::Implementing);
        crate::save_issue_monitor_prefs(&prefs_path, &seed.prefs()).expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: Some(repo),
                enabled: Some(false),
                autonomous_mode: Some(false),
                max_active: Some(3),
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: None,
                update_drain: None,
            },
            &mut out,
        )
        .expect("config set");

        assert_eq!(code, 0);
        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        assert!(!prefs.enabled);
        assert!(!prefs.autonomous_mode);
        assert_eq!(prefs.max_active_agents, 3);
        assert_eq!(prefs.effect_authority_epoch, 2);
        let record = prefs
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 42)
            .unwrap();
        assert_eq!(record.phase, crate::AutonomousPhase::Implementing);
        assert!(record
            .cancelled_claim_phase
            .is_some_and(|phase| !phase.reconciled));
        let change =
            serde_json::to_value(&prefs).expect("prefs json")["max_active_last_change"].clone();
        assert_eq!(change["source"], "json_operation");
        assert_eq!(change["max_active_agents_override"], 3);
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
            change["changed_at"].as_str().expect("change time"),
        )
        .expect("RFC3339 change time");

        let before = std::fs::read(&prefs_path).expect("prefs bytes");
        out.clear();
        assert!(run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: None,
                enabled: None,
                autonomous_mode: None,
                max_active: Some(257),
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: None,
                update_drain: None,
            },
            &mut out,
        )
        .is_err());
        assert_eq!(std::fs::read(&prefs_path).expect("prefs bytes"), before);
        out.clear();
        assert!(run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: None,
                enabled: Some(true),
                autonomous_mode: None,
                max_active: None,
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: None,
                update_drain: None,
            },
            &mut out,
        )
        .is_err());
        assert_eq!(std::fs::read(&prefs_path).expect("prefs bytes"), before);
    }

    #[test]
    fn agent_capacity_config_set_persists_auto_reset_without_daemon() {
        let temp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create project");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                max_active_agents: 7,
                max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                ..Default::default()
            },
        )
        .expect("manual preferences");
        crate::machine_agent_settings::set(
            Some(7),
            crate::issue_monitor::IssueMonitorMaxActiveChangeSource::JsonOperation,
            "2026-10-22T00:00:00Z",
        )
        .expect("shared Manual preference");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                project_root: None,
                allowed_labels: None,
                enabled: None,
                autonomous_mode: None,
                max_active: None,
                max_active_auto: true,
                auto_close_merged_issues: None,
                launch_agent: None,
                update_drain: None,
            },
            &mut out,
        )
        .expect("Auto reset");
        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("saved Auto preferences");
        assert_eq!(
            prefs.max_active_agents_mode,
            crate::issue_monitor::IssueMonitorMaxActiveMode::Auto
        );
        assert_eq!(
            prefs.max_active_agents, 7,
            "Auto keeps the saved limit until a valid measurement is available"
        );
        let reply: serde_json::Value = serde_json::from_str(out.trim()).expect("reply");
        assert_eq!(reply["max_active_mode"], "auto");
        assert!(reply["max_active_agents_override"].is_null());
        assert_eq!(
            reply["max_active"], 7,
            "unknown Auto measurement retains the saved limit"
        );
        assert!(reply["agent_capacity"]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()));
    }

    fn pool_profile(agent_id: &str, prefer_for: &[&str]) -> crate::IssueMonitorLaunchProfile {
        crate::IssueMonitorLaunchProfile {
            agent_member_id: None,
            agent_id: agent_id.to_string(),
            model: None,
            reasoning: None,
            version: None,
            session_mode: Default::default(),
            skip_permissions: false,
            fast_mode: false,
            codex_speed: gwt_agent::CodexSpeed::Off,
            runtime_inherit: false,
            runtime_target: Default::default(),
            docker_service: None,
            docker_lifecycle_intent: Default::default(),
            windows_shell: None,
            prefer_for: prefer_for.iter().map(|tag| tag.to_string()).collect(),
        }
    }

    /// A `profiles.set` element that spells out every field, i.e. what a caller
    /// sends when it is not relying on Issue #4079 inheritance.
    fn pool_patch(agent_id: &str, prefer_for: &[&str]) -> crate::IssueMonitorLaunchProfilePatch {
        crate::IssueMonitorLaunchProfilePatch::complete(pool_profile(agent_id, prefer_for))
    }

    #[test]
    fn monitor_tiers_settings_preserve_pool_and_override_across_reload() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut prefs = crate::IssueMonitorPrefs::default();
        prefs.set_launch_profile_pool(vec![pool_profile("claude", &[])]);
        let saved_pool = prefs.launch_profile_pool();
        // All three claims were confirmed on the supported manual profile.
        // The cold settings writer must use each delivery's saved Issue kind.
        for (number, kind) in [(42, "issue"), (43, "spec"), (44, "issue")] {
            prefs
                .launching_issues
                .push(crate::issue_monitor::IssueMonitorLaunchingIssue {
                    issue_number: number,
                    claimed_at: Some("2026-07-02T00:00:10Z".into()),
                });
            prefs.pending_launch_deliveries.push(
                serde_json::from_value(serde_json::json!({
                    "delivery_id": format!("pending-{number}"), "issue_number": number,
                    "branch_name": format!("work/issue-{number}"), "linked_issue_kind": kind,
                    "claim_id": format!("claim-{number}"), "claim_owner": "host:1",
                    "materializer_id": (number == 44).then_some("gui"),
                    "created_at": "2026-07-02T00:00:10Z"
                }))
                .unwrap(),
            );
        }
        let initial_prefs = prefs.clone();
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run_monitor_tiers_set(
            &env,
            None,
            None,
            true,
            Some(vec![
                vec![
                    pool_profile("codex", &[]),
                    pool_profile("openclaw", &["kind:issue"]),
                ],
                vec![
                    pool_profile("openclaw", &[]),
                    pool_profile("claude", &["kind:spec"]),
                ],
            ]),
            &mut out,
        )
        .unwrap();
        run_monitor_tier_set(&env, None, None, 4774, 1, &mut out).unwrap();
        run_monitor_tier_set(&env, None, None, 4774, 0, &mut out).unwrap();
        let prefs = crate::load_issue_monitor_prefs(&path).unwrap();
        assert_eq!(prefs.launch_profile_pool(), saved_pool);
        assert!(prefs.launch_auto);
        assert_eq!(prefs.tier_overrides[&4774], 1);
        assert_eq!(prefs.effective_launch_tiers().len(), 2);
        assert_eq!(
            prefs
                .pending_launch_deliveries
                .iter()
                .map(|delivery| delivery.issue_number)
                .collect::<Vec<_>>(),
            vec![42, 43, 44],
            "skip the unsupported candidate and keep deliveries with a supported fallback"
        );
        assert_eq!(
            prefs
                .launching_issues
                .iter()
                .map(|launch| launch.issue_number)
                .collect::<Vec<_>>(),
            vec![42, 43, 44]
        );
        assert!(prefs.pending_effects.is_empty());
        let mut restored = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        assert!(restored.inbox_item(43).is_none());
        assert!(restored
            .take_pending_launch_requests()
            .iter()
            .all(|request| request.issue_number != 42));
        assert!(!restored.claim_launch_delivery(
            42,
            "pending-42",
            "gui",
            123,
            "tab::agent-42",
            |_| true
        ));
        let before = fs::read(&path).unwrap();
        assert!(run_monitor_tier_set(&env, None, None, 4774, 2, &mut out).is_err());
        assert!(run_monitor_tiers_set(&env, None, None, true, Some(vec![]), &mut out).is_err());
        assert!(
            run_monitor_tiers_set(&env, None, None, true, Some(vec![vec![]]), &mut out).is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        out.clear();
        run_monitor_tiers(&env, None, &mut out).unwrap();
        let projection: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(projection["tier_overrides"]["4774"], 1);
        assert!(projection.get("landing_stats").is_some());
        run_monitor_tiers_set(&env, None, None, true, None, &mut out).unwrap();
        let prefs = crate::load_issue_monitor_prefs(&path).unwrap();
        assert!(prefs.launch_tiers.is_empty());
        assert_eq!(prefs.tier_overrides[&4774], 1);

        // An Issue-only override skips an unsupported tier and keeps the
        // delivery when a later tier provides a supported fallback.
        let mut override_prefs = initial_prefs.clone();
        override_prefs.launch_auto = true;
        override_prefs.launch_tiers = vec![
            vec![pool_profile("claude", &[])],
            vec![pool_profile("openclaw", &[])],
            vec![pool_profile("claude", &[])],
        ];
        override_prefs.tier_overrides.insert(43, 2);
        crate::save_issue_monitor_prefs(&path, &override_prefs).unwrap();
        run_monitor_tier_set(&env, None, None, 42, 1, &mut out).unwrap();
        run_monitor_tier_set(&env, None, None, 44, 1, &mut out).unwrap();
        run_monitor_tier_set(&env, None, None, 42, 0, &mut out).unwrap();
        let override_prefs = crate::load_issue_monitor_prefs(&path).unwrap();
        assert_eq!(override_prefs.tier_overrides[&42], 1);
        assert_eq!(
            override_prefs.pending_launch_deliveries, prefs.pending_launch_deliveries,
            "the Issue override must keep deliveries with a supported later tier"
        );
        assert_eq!(override_prefs.launching_issues, prefs.launching_issues);
        assert!(override_prefs.pending_effects.is_empty());
        let mut restored = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            override_prefs,
        );
        assert!(restored
            .take_pending_launch_requests()
            .iter()
            .all(|request| request.issue_number != 42));
        assert!(!restored.claim_launch_delivery(
            42,
            "pending-42",
            "gui",
            123,
            "tab::agent-42",
            |_| true
        ));

        // A policy save can also leave no eligible provider, without a
        // permission refusal. Both cold writers must release that delivery.
        for issue_override in [false, true] {
            let mut held_prefs = initial_prefs.clone();
            held_prefs
                .provider_quota_holds
                .insert("codex".into(), "2999-01-01T00:00:00Z".into());
            held_prefs.autonomous_records.push(
                serde_json::from_value(serde_json::json!({
                    "issue_number": 42, "attempts": 1, "non_agent_attempts": 1
                }))
                .unwrap(),
            );
            held_prefs.pending_launch_deliveries[0].launch_session_strategy =
                crate::issue_monitor::IssueMonitorLaunchSessionStrategy::FreshRequired;
            held_prefs.tier_overrides.insert(44, 2);
            if issue_override {
                held_prefs.launch_auto = true;
                held_prefs.launch_tiers = vec![
                    vec![pool_profile("claude", &[])],
                    vec![pool_profile("claude", &[])],
                    vec![pool_profile("codex", &[])],
                ];
            } else {
                held_prefs.tier_overrides.insert(42, 2);
            }
            crate::save_issue_monitor_prefs(&path, &held_prefs).unwrap();
            if issue_override {
                run_monitor_tier_set(&env, None, None, 42, 2, &mut out).unwrap();
            } else {
                run_monitor_tiers_set(
                    &env,
                    None,
                    None,
                    true,
                    Some(vec![
                        vec![pool_profile("claude", &[])],
                        vec![pool_profile("claude", &[])],
                        vec![pool_profile("codex", &[])],
                    ]),
                    &mut out,
                )
                .unwrap();
            }
            let saved = crate::load_issue_monitor_prefs(&path).unwrap();
            assert_eq!(
                saved.pending_launch_deliveries,
                initial_prefs.pending_launch_deliveries[1..].to_vec(),
                "release only the unowned delivery with no eligible candidate"
            );
            assert_eq!(
                saved.launching_issues,
                initial_prefs.launching_issues[1..].to_vec()
            );
            assert_eq!(saved.pending_effects.len(), 1);
            assert!(matches!(&saved.pending_effects[0].payload,
                crate::IssueMonitorEffectPayload::ReleaseClaim { issue_number: 42, claim_id, owner }
                    if claim_id == "claim-42" && owner == "host:1"));
            assert_eq!(
                saved.queued_launch_session_strategies[&42],
                crate::issue_monitor::IssueMonitorLaunchSessionStrategy::FreshRequired
            );
            let mut restored =
                crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), saved);
            assert_eq!(restored.attempt_count(42), 1);
            assert!(!restored.active_issue_numbers().contains(&42));
            assert!(restored
                .take_pending_launch_requests()
                .iter()
                .all(|request| request.issue_number != 42));
            assert!(!restored.claim_launch_delivery(
                42,
                "pending-42",
                "gui",
                123,
                "tab::agent-42",
                |_| true
            ));
        }
    }

    /// SPEC #3914 FR-011 / AC-8 / SC-6: the pool is written whole, mirrored
    /// into `launch_profile`, and read back with holds and the threshold.
    #[test]
    fn issue_monitor_profiles_set_replaces_the_pool_and_profiles_reads_it_back() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                launch_profile: Some(pool_profile("claude", &[])),
                provider_quota_holds: std::collections::BTreeMap::from([(
                    "codex".to_string(),
                    "2999-01-01T04:00:00Z".to_string(),
                )]),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        let mut codex = pool_patch("codex", &[]);
        codex.profile.model = Some("gpt-6-sol".to_string());

        let code = run(
            &mut env,
            IssueCommand::MonitorProfilesSet {
                project_root: Some(repo.clone()),
                expected_profiles_token: None,
                profiles: vec![codex, pool_patch("claude", &["kind:spec"])],
                usage_threshold_percent: Some(70),
            },
            &mut out,
        )
        .expect("profiles set");
        assert_eq!(code, 0);

        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        let pool = prefs.launch_profile_pool();
        assert_eq!(
            pool.iter()
                .map(|profile| profile.agent_id.as_str())
                .collect::<Vec<_>>(),
            vec!["codex", "claude"]
        );
        assert_eq!(prefs.launch_profile.as_ref(), Some(&pool[0]));
        assert_eq!(pool[0].model.as_deref(), Some("gpt-6-sol"));
        assert_eq!(pool[1].prefer_for, vec!["kind:spec".to_string()]);
        assert_eq!(prefs.launch_usage_threshold_percent, 80);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("read saved prefs"))
                .expect("saved prefs json");
        assert!(saved.get("launch_usage_threshold_percent").is_none());
        assert_eq!(
            prefs.effect_authority_epoch, 1,
            "a pool change revokes prepared effects like the GUI save does"
        );
        assert_eq!(
            prefs.provider_quota_holds.get("codex").map(String::as_str),
            Some("2999-01-01T04:00:00Z"),
            "the write leaves holds untouched"
        );

        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorProfiles {
                project_root: Some(repo),
            },
            &mut out,
        )
        .expect("profiles read");
        assert_eq!(code, 0);
        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("profiles json");
        assert!(payload.get("usage_threshold_percent").is_none());
        assert_eq!(payload["launch_profiles"].as_array().map(Vec::len), Some(2));
        assert_eq!(payload["launch_profiles"][0]["index"], 0);
        assert_eq!(payload["launch_profiles"][0]["agent_id"], "codex");
        assert_eq!(
            payload["launch_profiles"][0]["initial_prompt_supported"],
            true
        );
        assert!(payload["launch_profiles"][0]
            .get("initial_prompt_recovery")
            .is_none());
        assert_eq!(payload["launch_profiles"][0]["model"], "gpt-6-sol");
        assert_eq!(
            payload["launch_profiles"][0]["held_until"],
            "2999-01-01T04:00:00Z"
        );
        assert!(payload["launch_profiles"][0]["summary"]
            .as_str()
            .is_some_and(|summary| !summary.is_empty()));
        assert_eq!(payload["launch_profiles"][1]["prefer_for"][0], "kind:spec");
        assert!(payload["launch_profiles"][1].get("held_until").is_none());
        assert_eq!(payload["provider_quota_holds"][0]["provider"], "codex");
        assert!(payload["launch_profile_summary"]
            .as_str()
            .is_some_and(|summary| summary.starts_with("auto (2): ")));
    }

    #[test]
    fn issue_monitor_profiles_set_accepts_registered_custom_and_rejects_duplicates() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let config = gwt_config::Settings::global_config_path().expect("config path");
        fs::create_dir_all(config.parent().unwrap()).expect("config dir");
        fs::write(
            &config,
            r#"[tools.customCodingAgents.my-agent]
id = "my-agent"
displayName = "My Agent"
agentType = "command"
command = "my-agent-cli"
"#,
        )
        .expect("register custom agent");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run_monitor_profiles_set(
            &env,
            Some(&repo),
            None,
            vec![pool_patch("codex", &[]), pool_patch(" my-agent ", &[])],
            None,
            &mut out,
        )
        .expect("save registered custom candidate");
        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("profiles json");
        assert_eq!(
            payload["launch_profiles"][1]["initial_prompt_supported"],
            false
        );
        assert!(payload["launch_profiles"][1]["initial_prompt_recovery"]
            .as_str()
            .is_some_and(|recovery| recovery.contains("issue.monitor.profiles.set")));
        let prefs =
            crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&repo))
                .expect("read saved candidates");
        assert_eq!(prefs.launch_profile_pool()[1].agent_id, "my-agent");

        let duplicate = pool_profile("my-agent", &[]);
        let error = validate_monitor_profiles_set(&[duplicate.clone(), duplicate], None)
            .expect_err("duplicate custom candidate must be rejected");
        assert!(error.to_string().contains("duplicate launch candidate"));
    }

    #[test]
    fn monitor_profiles_validate_codex_speed_without_affecting_claude_fast_mode() {
        let mut profile = pool_profile("codex", &[]);
        profile.codex_speed = gwt_agent::CodexSpeed::Ultrafast;
        validate_monitor_profiles_set(&[profile.clone()], None).unwrap();
        profile.agent_id = "claude".to_string();
        let error = validate_monitor_profiles_set(&[profile.clone()], None).unwrap_err();
        assert!(error
            .to_string()
            .contains("codex_speed is only supported for Codex"));
        profile.codex_speed = gwt_agent::CodexSpeed::Off;
        profile.fast_mode = true;
        validate_monitor_profiles_set(&[profile], None).unwrap();
    }

    /// Issue #4079 AC-3/AC-4/AC-5: reordering the pool with `{agent_id}`-only
    /// elements must not reset the settings it reorders, a provider new to the
    /// pool inherits the saved head's shared fields, and the reply names every
    /// field that was carried over or reset.
    #[test]
    fn issue_monitor_profiles_set_inherits_omitted_fields_and_reports_the_changes() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut codex = pool_profile("codex", &["kind:spec"]);
        codex.model = Some("gpt-6-astra".to_string());
        codex.reasoning = Some("high".to_string());
        codex.version = Some("0.110.0".to_string());
        codex.skip_permissions = true;
        codex.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Start;
        codex.windows_shell = Some(gwt_agent::WindowsShellKind::PowerShell7);
        let mut prefs = crate::IssueMonitorPrefs::default();
        prefs.set_launch_profile_pool(vec![codex.clone()]);
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        // Exactly the PM's reorder: agent_id only, nothing else.
        let profiles: Vec<crate::IssueMonitorLaunchProfilePatch> = serde_json::from_value(
            serde_json::json!([{"agent_id": "codex"}, {"agent_id": "claude"}]),
        )
        .expect("parse sparse profiles");
        let code = run(
            &mut env,
            IssueCommand::MonitorProfilesSet {
                project_root: Some(repo.clone()),
                expected_profiles_token: None,
                profiles,
                usage_threshold_percent: None,
            },
            &mut out,
        )
        .expect("profiles set");
        assert_eq!(code, 0);

        let saved = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        let pool = saved.launch_profile_pool();
        assert_eq!(
            pool[0], codex,
            "a reorder must not change any saved setting"
        );
        assert!(
            pool[1].skip_permissions,
            "a provider new to the pool inherits the saved head's permissions"
        );
        assert_eq!(
            pool[1].docker_lifecycle_intent,
            gwt_agent::DockerLifecycleIntent::Start
        );
        assert_eq!(
            pool[1].windows_shell,
            Some(gwt_agent::WindowsShellKind::PowerShell7)
        );
        assert_eq!(
            pool[1].model, None,
            "a provider-specific model is never carried onto another provider"
        );

        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("profiles json");
        let changes = payload["changes"].as_array().expect("changes array");
        assert!(changes.iter().any(|change| {
            change["index"] == 0
                && change["field"] == "skip_permissions"
                && change["action"] == "inherited"
                && change["source"] == "pool"
        }));
        assert!(changes.iter().any(|change| {
            change["index"] == 1
                && change["field"] == "windows_shell"
                && change["action"] == "inherited"
                && change["source"] == "launch_profile"
        }));
        assert!(changes.iter().any(|change| {
            change["index"] == 1 && change["field"] == "model" && change["action"] == "reset"
        }));
    }

    #[test]
    fn issue_monitor_profiles_set_fallback_compensates_an_unusable_pending_delivery() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut initial = crate::IssueMonitorPrefs::default();
        initial.set_launch_profile_pool(vec![pool_profile("codex", &[])]);
        initial.launching_issues = vec![crate::issue_monitor::IssueMonitorLaunchingIssue {
            issue_number: 42,
            claimed_at: Some("2026-07-02T00:00:10Z".into()),
        }];
        initial.pending_launch_deliveries = vec![serde_json::from_value(serde_json::json!({
            "delivery_id": "pending", "issue_number": 42,
            "branch_name": "work/issue-42", "linked_issue_kind": "issue",
            "claim_id": "claim", "claim_owner": "host:1", "created_at": "2026-07-02T00:00:10Z"
        }))
        .unwrap()];
        crate::save_issue_monitor_prefs(&path, &initial).unwrap();

        assert_eq!(set_monitor_profiles(
            &repo, None, vec![pool_patch("openclaw", &[])], None, &mut String::new(),
            |_, _| Err(crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable("offline".into())),
        ).unwrap(), 0);
        let committed = crate::load_issue_monitor_prefs(&path).unwrap();
        assert_eq!(committed.effect_authority_epoch, 1);
        assert_eq!(committed.launch_profile_pool()[0].agent_id, "openclaw");
        assert!(committed.pending_launch_deliveries.is_empty());
        assert!(committed.launching_issues.is_empty());
        assert_eq!(
            committed
                .pending_effects
                .iter()
                .filter(|effect| matches!(
                    &effect.payload,
                    crate::issue_monitor::IssueMonitorEffectPayload::ReleaseClaim {
                        issue_number: 42, claim_id, owner
                    } if claim_id == "claim" && owner == "host:1"
                ))
                .count(),
            1
        );
    }

    #[test]
    fn issue_monitor_profiles_set_rejects_a_competing_fallback_write() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut initial = crate::IssueMonitorPrefs::default();
        initial.set_launch_profile_pool(vec![pool_profile("codex", &[])]);
        crate::save_issue_monitor_prefs(&path, &initial).unwrap();
        let patches: Vec<crate::IssueMonitorLaunchProfilePatch> =
            serde_json::from_value(serde_json::json!([{"agent_id":"codex"}])).unwrap();
        let before = fs::read(&path).unwrap();
        let error = set_monitor_profiles(
            &repo,
            Some("stale-pool"),
            patches.clone(),
            None,
            &mut String::new(),
            |_, _| panic!("stale observation must refuse before publishing"),
        )
        .expect_err("stale pool");
        assert!(error.to_string().contains("reconsider"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
        let result =
            set_monitor_profiles(&repo, None, patches, None, &mut String::new(), |_, _| {
                // A second writer commits after the first request captured its base,
                // before the transport fails and the first enters local fallback.
                let path = path.clone();
                std::thread::spawn(move || {
                    crate::try_mutate_issue_monitor_prefs_without_authority_fence(&path, |prefs| {
                        let mut pool = prefs.launch_profile_pool();
                        pool[0].model = Some("competing-model".into());
                        apply_monitor_profiles_set(prefs, &pool, None)
                    })
                    .unwrap();
                })
                .join()
                .unwrap();
                Err(
                crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable(
                    "offline".into(),
                ),
            )
            });
        assert!(
            result.is_err(),
            "stale fallback must explicitly refuse the competing write"
        );
        assert_eq!(
            crate::load_issue_monitor_prefs(&path)
                .unwrap()
                .launch_profile_pool()[0]
                .model
                .as_deref(),
            Some("competing-model")
        );
    }

    #[test]
    fn issue_monitor_profiles_set_changes_describe_its_acknowledged_commit() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut initial = crate::IssueMonitorPrefs::default();
        let mut profile = pool_profile("codex", &[]);
        profile.model = Some("acknowledged-model".into());
        initial.set_launch_profile_pool(vec![profile]);
        crate::save_issue_monitor_prefs(&path, &initial).unwrap();
        let patches = serde_json::from_value(serde_json::json!([{"agent_id":"codex"}])).unwrap();
        let mut out = String::new();
        set_monitor_profiles(&repo, None, patches, None, &mut out, |_, _| {
            // Emulate the durable ACK, followed by a later independent commit
            // before the original caller resumes to render its response.
            crate::try_mutate_issue_monitor_prefs_without_authority_fence(&path, |prefs| {
                let pool = prefs.launch_profile_pool();
                apply_monitor_profiles_set(prefs, &pool, None)
            })
            .unwrap();
            crate::try_mutate_issue_monitor_prefs_without_authority_fence(&path, |prefs| {
                let mut pool = prefs.launch_profile_pool();
                pool[0].model = Some("later-model".into());
                apply_monitor_profiles_set(prefs, &pool, None)
            })
            .unwrap();
            Ok(())
        })
        .unwrap();
        let response: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert!(response["profiles_token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()));
        assert_eq!(
            response["profiles_token"],
            monitor_profiles_projection(&initial)["profiles_token"]
        );
        assert_ne!(
            response["profiles_token"],
            monitor_profiles_projection(&crate::load_issue_monitor_prefs(&path).unwrap())
                ["profiles_token"]
        );
        let model_change = response["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|change| change["field"] == "model")
            .unwrap();
        assert_eq!(
            response["launch_profiles"][0]["model"],
            "acknowledged-model"
        );
        assert_eq!(
            model_change["value"],
            response["launch_profiles"][0]["model"]
        );
        assert_eq!(
            crate::load_issue_monitor_prefs(&path)
                .unwrap()
                .launch_profile_pool()[0]
                .model
                .as_deref(),
            Some("later-model")
        );
    }

    #[test]
    fn issue_monitor_profiles_set_rejects_invalid_pools_without_writing() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                launch_profile: Some(pool_profile("claude", &[])),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let before = std::fs::read(&prefs_path).expect("prefs bytes");

        let rejected: Vec<(&str, Vec<crate::IssueMonitorLaunchProfilePatch>, Option<u8>)> = vec![
            ("empty pool", Vec::new(), None),
            (
                "duplicate provider",
                vec![pool_patch("codex", &[]), pool_patch("Codex", &[])],
                None,
            ),
            ("unknown agent", vec![pool_patch("nope", &[])], None),
            ("blank agent", vec![pool_patch("  ", &[])], None),
            (
                "tag without prefix",
                vec![pool_patch("codex", &["perf"])],
                None,
            ),
            (
                "uppercase tag",
                vec![pool_patch("codex", &["type:Perf"])],
                None,
            ),
            (
                "unknown tag prefix",
                vec![pool_patch("codex", &["repo:gwt"])],
                None,
            ),
        ];
        for (case, profiles, usage_threshold_percent) in rejected {
            let mut out = String::new();
            let result = set_monitor_profiles(
                &repo,
                None,
                profiles,
                usage_threshold_percent,
                &mut out,
                |_, _| panic!("{case} must be rejected before publication"),
            );
            assert!(result.is_err(), "{case} must be rejected");
            assert_eq!(
                std::fs::read(&prefs_path).expect("prefs bytes"),
                before,
                "{case} must not touch prefs"
            );
        }
    }

    /// SPEC #4778 AC-1 (supersedes Issue #3814 AC-2/AC-3).
    ///
    /// #3814 closed the JSON path to ON so that nothing could start the fleet
    /// without a person. The resident PM *is* that person's standing delegate,
    /// and a PM that cannot restart the fleet it supervises is the deadlock the
    /// user asked us to remove, so the registered PM is now the one exemption.
    /// Everything else stays refused, and a refusal stays effect-free.
    #[test]
    fn issue_monitor_config_set_lets_the_resident_pm_turn_the_monitor_back_on() {
        use gwt_core::test_support::ScopedEnvOverride;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                enabled: false,
                autonomous_mode: false,
                max_active_agents: 3,
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");

        let pm_prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&repo);
        crate::pm_registry::try_register_pm(
            &pm_prefs_path,
            crate::pm_registry::PmRegistration {
                session_id: "pm-session".to_string(),
                agent_id: "claude".to_string(),
                worktree_path: repo.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .expect("register PM");
        let _pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let mut env = crate::cli::TestEnv::new(repo.clone());

        for (enabled, autonomous_mode) in [(Some(true), None), (None, Some(true))] {
            let mut out = String::new();
            run(
                &mut env,
                IssueCommand::MonitorConfigSet {
                    expected_config_token: None,
                    allowed_labels: None,
                    project_root: Some(repo.clone()),
                    enabled,
                    autonomous_mode,
                    max_active: None,
                    max_active_auto: false,
                    auto_close_merged_issues: None,
                    launch_agent: None,
                    update_drain: None,
                },
                &mut out,
            )
            .expect("the resident PM may turn Issues on");
        }

        let mut status_out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus {
                project_root: Some(repo),
            },
            &mut status_out,
        )
        .expect("status after the PM enabled the monitor");
        let status: serde_json::Value =
            serde_json::from_str(status_out.trim()).expect("status JSON");
        assert_eq!(status["enabled"], true, "the PM's ON must persist");
        assert_eq!(
            status["autonomous_mode"], true,
            "the PM's autonomous ON must persist"
        );
    }

    /// SPEC #4778 AC-1: the exemption is the registered PM and nobody else.
    ///
    /// An ambient session id that is not a registration for this repository is
    /// exactly the stray envelope #3814 was written against, so it keeps the
    /// original refusal and the original effect-free guarantee.
    #[test]
    fn issue_monitor_config_set_still_refuses_on_from_a_caller_that_is_not_the_resident_pm() {
        use gwt_core::test_support::ScopedEnvOverride;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        crate::machine_agent_settings::set(
            Some(3),
            crate::issue_monitor::IssueMonitorMaxActiveChangeSource::JsonOperation,
            "2026-10-22T00:00:00Z",
        )
        .expect("seed machine Manual capacity");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                max_active_agents_mode: crate::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                enabled: false,
                autonomous_mode: false,
                max_active_agents: 3,
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let before = std::fs::read(&prefs_path).expect("prefs bytes");

        // Registered PM exists, but the caller is a different session.
        let pm_prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&repo);
        crate::pm_registry::try_register_pm(
            &pm_prefs_path,
            crate::pm_registry::PmRegistration {
                session_id: "pm-session".to_string(),
                agent_id: "claude".to_string(),
                worktree_path: repo.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .expect("register PM");
        let _other = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "some-other-session");
        let mut env = crate::cli::TestEnv::new(repo.clone());

        for (enabled, autonomous_mode) in [(Some(true), None), (None, Some(true))] {
            let mut out = String::new();
            let result = run(
                &mut env,
                IssueCommand::MonitorConfigSet {
                    expected_config_token: None,
                    allowed_labels: None,
                    project_root: Some(repo.clone()),
                    enabled,
                    autonomous_mode,
                    max_active: None,
                    max_active_auto: false,
                    auto_close_merged_issues: None,
                    launch_agent: None,
                    update_drain: None,
                },
                &mut out,
            );
            assert!(result.is_err(), "a non-PM JSON ON request must be refused");
            assert!(out.is_empty(), "a refusal must not report applied state");
            assert_eq!(
                std::fs::read(&prefs_path).expect("prefs bytes after refusal"),
                before,
                "a refused ON request must not change persisted state"
            );
        }

        let mut status_out = String::new();
        run(
            &mut env,
            IssueCommand::MonitorStatus {
                project_root: Some(repo),
            },
            &mut status_out,
        )
        .expect("status after refusal");
        let status: serde_json::Value =
            serde_json::from_str(status_out.trim()).expect("status JSON");
        assert_eq!(status["enabled"], false);
        assert_eq!(status["autonomous_mode"], false);
        assert_eq!(status["max_active"], 3);
    }

    /// SPEC-3431 FR-033 / T-087b: the operation the PM actually calls.
    ///
    /// Drives the whole path a `gwtd` invocation takes — load prefs, evaluate
    /// the identity, commit or refuse — because the unit matrix on
    /// `IssueMonitorState` cannot catch a handler that writes prefs on a
    /// refusal or reports success it did not achieve.
    #[test]
    fn monitor_stop_revokes_the_launch_from_a_caller_that_names_no_window() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab-1::agent-1".to_string(),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut seeded = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            crate::load_issue_monitor_prefs(&prefs_path).unwrap(),
        );
        seeded.terminal_queue_push(&[42, 43], "test", "2026-10-16T00:00:00Z");
        crate::save_issue_monitor_prefs(&prefs_path, &seeded.prefs()).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());

        // SPEC #3590 FR-005 / Issue #3578: the PM calls from its own window and
        // names none. That releases the slot and holds the issue durably, and
        // the answer names the window the launch actually held.
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorStop {
                project_root: Some(repo.clone()),
                number: 42,
                reason: "provider rate limit".to_string(),
                remove_from_queue: true,
                claim_id: None,
                delivery_id: None,
                window_id: None,
            },
            &mut out,
        )
        .expect("stop runs");
        assert_eq!(code, 0);
        assert!(out.contains("\"status\":\"stopped\""), "{out}");
        assert!(out.contains("tab-1::agent-1"), "{out}");
        assert!(
            out.contains("pane.close"),
            "the caller must be told the pane is still theirs to close: {out}"
        );

        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        assert!(
            prefs.launched_issues.is_empty(),
            "the slot must be released on disk"
        );
        let reloaded =
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        assert_eq!(
            reloaded.stop_only_reason(42).as_deref(),
            Some("provider rate limit"),
            "FR-031: the reason must survive the prefs roundtrip"
        );

        assert_eq!(
            reloaded.local_terminal_queue_numbers(),
            vec![43],
            "a reasoned stop removes only this Issue from the local launch queue"
        );

        // Repeating it is idempotent rather than an error.
        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorStop {
                project_root: Some(repo),
                number: 42,
                reason: "provider rate limit".to_string(),
                remove_from_queue: true,
                claim_id: None,
                delivery_id: None,
                window_id: Some("tab-1::agent-1".to_string()),
            },
            &mut out,
        )
        .expect("stop runs");
        assert_eq!(code, 0);
        assert!(out.contains("\"status\":\"already_stopped\""), "{out}");
    }

    #[test]
    fn monitor_stop_can_retain_queue_until_an_idempotent_removal() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.terminal_queue_push(&[42, 43], "test", "2026-10-16T00:00:00Z");
        monitor.complete_active_launch(42, "tab::agent");
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        for (remove_from_queue, expected) in [(false, vec![42, 43]), (true, vec![43])] {
            let command = crate::cli::json_envelope::parse_operation(
                "issue.monitor.stop",
                &serde_json::json!({
                    "project_root": repo,
                    "number": 42,
                    "reason": "delegated to another host",
                    "remove_from_queue": remove_from_queue,
                }),
            )
            .unwrap();
            let crate::cli::CliCommand::Issue(command) = command else {
                panic!("Issue command expected");
            };
            assert_eq!(run(&mut env, command, &mut String::new()).unwrap(), 0);
            let restored = crate::IssueMonitorState::with_prefs(
                crate::IssueMonitorConfig::default(),
                crate::load_issue_monitor_prefs(&prefs_path).unwrap(),
            );
            assert_eq!(restored.local_terminal_queue_numbers(), expected);
            assert_eq!(
                restored.stop_only_reason(42).as_deref(),
                Some("delegated to another host")
            );
        }
    }

    #[test]
    fn issue_3713_monitor_stop_optional_workspace_failure_warns_without_blocking() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "reader-session");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab::owner".into(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let path = crate::persistence::workspace_state_path(&repo);
        std::fs::write(&path, "{broken workspace").unwrap();
        let entry = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "Owner",
            gwt_core::coordination::BoardEntryKind::Handoff,
            "Optional lookup unavailable",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("owner-session");
        crate::board_provider::post_entry(&repo, entry).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorStop {
                    project_root: Some(repo),
                    number: 42,
                    reason: "recover broken workspace".into(),
                    remove_from_queue: true,
                    claim_id: None,
                    delivery_id: None,
                    window_id: None,
                },
                &mut out
            )
            .unwrap(),
            0,
            "optional lookup failure must not block recovery: {out}"
        );
        let result: serde_json::Value = serde_json::from_str(&out).unwrap();
        let warning = result["board_warning"].as_str().unwrap_or_default();
        assert!(
            warning.contains("unknown") && warning.contains("workspace"),
            "{out}"
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "{broken workspace");
    }

    #[test]
    fn issue_3713_monitor_stop_requires_reading_origin_session_only_posts() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (stored_id, launched_id, kind) in [
            (
                "owner",
                "tab::owner",
                gwt_core::coordination::BoardEntryKind::Status,
            ),
            (
                "tab::owner",
                "tab::owner",
                gwt_core::coordination::BoardEntryKind::Handoff,
            ),
            (
                "owner",
                "owner",
                gwt_core::coordination::BoardEntryKind::Handoff,
            ),
            (
                "tab::owner",
                "owner",
                gwt_core::coordination::BoardEntryKind::Handoff,
            ),
        ] {
            let tmp = TempDir::new().unwrap();
            let _home = ScopedGwtHome::set(tmp.path().join("home"));
            let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "reader-session");
            let repo = tmp.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
            crate::save_issue_monitor_prefs(
                &prefs_path,
                &crate::IssueMonitorPrefs {
                    enabled: true,
                    launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                        issue_number: 42,
                        window_id: launched_id.into(),
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
            let mut workspace = crate::persistence::empty_workspace_state();
            let mut window = crate::persistence::default_workspace_state()
                .windows
                .remove(0);
            window.id = stored_id.into();
            window.preset = crate::WindowPreset::Agent;
            window.session_id = Some("owner-session".into());
            window.linked_issue_number = Some(42);
            workspace.windows.push(window);
            crate::persistence::save_workspace_state(
                &crate::persistence::workspace_state_path(&repo),
                &workspace,
            )
            .unwrap();
            let entry = gwt_core::coordination::BoardEntry::new(
                gwt_core::coordination::AuthorKind::Agent,
                "Owner",
                kind,
                "My body must be read before this window is stopped",
                None,
                None,
                vec![],
                vec![],
            )
            .with_origin_session_id("owner-session");
            crate::board_provider::post_entry(&repo, entry).unwrap();
            let before = std::fs::read(&prefs_path).unwrap();
            let mut env = crate::cli::TestEnv::new(repo.clone());
            let stop = || IssueCommand::MonitorStop {
                project_root: Some(repo.clone()),
                number: 42,
                reason: "cleanup".into(),
                remove_from_queue: true,
                claim_id: None,
                delivery_id: None,
                window_id: None,
            };
            let mut out = String::new();
            assert_eq!(
                run(&mut env, stop(), &mut out).unwrap(),
                1,
                "origin-session-only post must refuse stop for {stored_id}/{launched_id}: {out}"
            );
            assert!(out.contains("board.show"), "{out}");
            assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
            crate::cli::board::run(
                &mut env,
                crate::cli::board::BoardCommand::Show {
                    json: true,
                    workspace: None,
                    all: true,
                    limit: None,
                    unresolved: false,
                },
                &mut String::new(),
            )
            .unwrap();
            out.clear();
            assert_eq!(
                run(&mut env, stop(), &mut out).unwrap(),
                0,
                "explicit body read must enable the same stop: {out}"
            );
        }
    }

    #[test]
    fn issue_3713_monitor_stop_requires_reading_recent_owner_evidence() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "reader-session");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut reader = gwt_agent::Session::new(&repo, "work/reader", gwt_agent::AgentId::Codex);
        reader.id = "reader-session".into();
        reader.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab::owner".into(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let entry = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "Owner",
            gwt_core::coordination::BoardEntryKind::Handoff,
            "Need a ruling before closing",
            None,
            None,
            vec![],
            vec!["42".into()],
        );
        crate::board_provider::post_entry(&repo, entry).unwrap();
        let before = std::fs::read(&prefs_path).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorStop {
                project_root: Some(repo.clone()),
                number: 42,
                reason: "cleanup".into(),
                remove_from_queue: true,
                claim_id: None,
                delivery_id: None,
                window_id: None,
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 1, "unread owner evidence must refuse stop: {out}");
        assert!(out.contains("board.show"), "{out}");
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
        let mut read_out = String::new();
        crate::cli::board::run(
            &mut env,
            crate::cli::board::BoardCommand::Show {
                json: true,
                workspace: None,
                all: true,
                limit: None,
                unresolved: false,
            },
            &mut read_out,
        )
        .unwrap();
        crate::board_provider::post_entry(
            &repo,
            gwt_core::coordination::BoardEntry::new(
                gwt_core::coordination::AuthorKind::Agent,
                "Owner",
                gwt_core::coordination::BoardEntryKind::Handoff,
                "A new ruling arrived after the first read",
                None,
                None,
                vec![],
                vec!["42".into()],
            ),
        )
        .unwrap();
        out.clear();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorStop {
                    project_root: Some(repo.clone()),
                    number: 42,
                    reason: "stale read".into(),
                    remove_from_queue: true,
                    claim_id: None,
                    delivery_id: None,
                    window_id: None,
                },
                &mut out
            )
            .unwrap(),
            1,
            "new owner evidence must invalidate the prior read: {out}"
        );
        read_out.clear();
        crate::cli::board::run(
            &mut env,
            crate::cli::board::BoardCommand::Show {
                json: true,
                workspace: None,
                all: true,
                limit: None,
                unresolved: false,
            },
            &mut read_out,
        )
        .unwrap();
        out.clear();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorStop {
                    project_root: Some(repo),
                    number: 42,
                    reason: "read and decided".into(),
                    remove_from_queue: true,
                    claim_id: None,
                    delivery_id: None,
                    window_id: None,
                },
                &mut out
            )
            .unwrap(),
            0,
            "explicit read must enable retry: {out}"
        );
    }

    /// Issue #4200 AC-1 / AC-3 / AC-5: revoking a launch releases its execution
    /// generation, so the Issue can be launched again.
    ///
    /// Before this, `issue.monitor.stop` only ever touched Issues prefs.
    /// The generation stayed Active under a holder whose durable Session still
    /// read `Running` — the state a launch that died before its agent ever ran
    /// leaves behind — so every evidence-based release route refused and the
    /// next launch was refused with `an execution generation already exists`.
    /// The slot was freed; the Issue was not.
    #[test]
    fn monitor_stop_releases_the_revoked_launch_execution_generation() {
        use crate::cli::execution_state::{
            ExecutionControlStatus, ExecutionOwnerKey, ExecutionOwnerKind, LegacyActiveDisposition,
        };

        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        // The handler resolves its caller's `project_root` to the worktree root
        // before it touches anything, so the fixture has to be built on the same
        // resolution or it would be testing two different projects.
        let repo = gwt_core::paths::resolve_current_worktree_root(
            &std::fs::canonicalize(&repo).expect("canonical repo"),
        );

        let owner = ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number: 42,
        };
        crate::cli::execution_state::materialize_at_launch(
            &repo,
            owner.kind,
            owner.number,
            "revoked-holder-session",
            "gwt-execute",
            false,
        )
        .expect("materialize the launch execution record");
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            LegacyActiveDisposition::Live,
        )
        .expect("owner generation ledger");

        let held = crate::cli::execution_state::owner_generation_hold_for_project(&repo, 42)
            .expect("read the owner hold")
            .expect("the launch holds a generation");
        assert_eq!(
            held.status,
            ExecutionControlStatus::Active,
            "the fixture must reproduce the Active hold a live launch leaves"
        );

        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab-1::agent-1".to_string(),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorStop {
                project_root: Some(repo.clone()),
                number: 42,
                reason: "codex never got past its directory-trust prompt".to_string(),
                remove_from_queue: true,
                claim_id: None,
                delivery_id: None,
                window_id: Some("tab-1::agent-1".to_string()),
            },
            &mut out,
        )
        .expect("stop runs");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("\"status\":\"stopped\""), "{out}");
        assert!(
            out.contains("\"generation_release\":\"released\""),
            "the caller must be told the generation was released: {out}"
        );

        let after = crate::cli::execution_state::owner_generation_hold_for_project(&repo, 42)
            .expect("read the owner hold")
            .expect("the generation is still on record as audit evidence");
        assert_eq!(
            after.status,
            ExecutionControlStatus::Blocked,
            "AC-1: revoking the launch must release its generation"
        );
        assert_eq!(
            after.generation_id, held.generation_id,
            "the released generation stays the same immutable audit entry"
        );

        // AC-5: a second stop is idempotent and reports the terminal state
        // rather than pretending it released something.
        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorStop {
                project_root: Some(repo),
                number: 42,
                reason: "codex never got past its directory-trust prompt".to_string(),
                remove_from_queue: true,
                claim_id: None,
                delivery_id: None,
                window_id: Some("tab-1::agent-1".to_string()),
            },
            &mut out,
        )
        .expect("stop runs");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("\"generation_release\":\"already_terminal\""),
            "{out}"
        );
    }

    /// SPEC-3431 FR-029〜031 / T-081: the failover the PM calls when a provider
    /// runs out of quota.
    #[test]
    fn monitor_failover_requeues_at_the_head_whatever_window_is_named() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![43, 42],
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab-1::agent-1".to_string(),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());

        // SPEC #3590 FR-005: a window other than the one the launch holds (the
        // pane may already be gone) does not refuse the failover.
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorFailover {
                project_root: Some(repo),
                number: 42,
                reason: "codex rate limit".to_string(),
                claim_id: None,
                delivery_id: None,
                window_id: Some("tab-1::agent-9".to_string()),
            },
            &mut out,
        )
        .expect("failover runs");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("\"status\":\"restarting\""), "{out}");
        assert!(out.contains("tab-1::agent-1"), "{out}");

        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        assert!(
            prefs.launched_issues.is_empty(),
            "the old launch must be revoked on disk"
        );
        assert_eq!(
            prefs.priority_order.first().copied(),
            Some(42),
            "the failed-over issue must be first in line for the new profile"
        );
        assert!(
            prefs.failed_issues.is_empty(),
            "a failover is not a failure and must not leave a hold behind"
        );
    }

    /// Issue #4413: a status read with no live Issues to answer, and a
    /// scan cadence long past its interval — the shape the fleet was
    /// misdiagnosed from.
    fn degraded_status_json(tmp: &TempDir) -> serde_json::Value {
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                last_scan_at: Some("2026-09-15T00:00:00Z".to_string()),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run_monitor_status(&env, None, &mut out).expect("degraded status");
        serde_json::from_str(out.trim()).expect("status JSON")
    }

    /// Issue #4413 AC-1/AC-3/AC-4: with nothing to answer, `issue.monitor.status`
    /// rebuilds the projection from preferences and the local Issue cache. That
    /// answer is shaped exactly like a monitor that lost every candidate, so it
    /// has to say which of the two it is — twice a running fleet was reported
    /// as fully stopped from this response.
    #[test]
    fn status_without_a_live_monitor_is_labeled_a_degraded_cache_projection() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let status = degraded_status_json(&tmp);

        assert_eq!(
            status["source"], "degraded_cache",
            "a cache rebuild must not be readable as a daemon projection: {status}"
        );
        assert_eq!(
            status["active_launches_incomplete"],
            serde_json::Value::Bool(true),
            "an empty active_launches here means 'none recorded', not 'none running': {status}"
        );
        assert_ne!(
            status["gui_status"]["state"], "error",
            "nothing errored; there is simply no live monitor to ask: {status}"
        );
        assert_eq!(
            status["gui_status"]["state"], "degraded_cache",
            "the state has to name the degradation, not a fault: {status}"
        );
    }

    /// Issue #4413 AC-2: `#4184`'s inbox-shrink wording means "the candidates
    /// were wiped". Emitting it unqualified for "nobody answered, so this was
    /// rebuilt from disk" makes the real bug and its own absence read the same,
    /// which also defeats anyone verifying the #4184 fix.
    #[test]
    fn a_degraded_projection_never_reports_an_unqualified_outage() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let status = degraded_status_json(&tmp);

        for error in [&status["last_error"], &status["gui_status"]["last_error"]] {
            let Some(error) = error.as_str() else {
                continue;
            };
            assert!(
                error.starts_with("[degraded_cache:"),
                "a degraded error must announce its own provenance: {error}"
            );
        }

        let shrink = "Issues inbox population shrank: 297 -> 0; removed issues: [1]";
        let degraded = degraded_projection_error(shrink.to_string());
        assert!(
            !degraded.starts_with("Issues inbox population shrank"),
            "the bare #4184 wording must never lead a degraded error: {degraded}"
        );
        assert!(
            degraded.contains(shrink),
            "the original diagnostic must survive the annotation: {degraded}"
        );
    }

    /// Issue #3732 AC-5: the identity read after a terminal Work escalation
    /// must still release that launch without requiring a pane close.
    #[test]
    fn terminal_work_escalation_status_identity_can_failover_to_a_fresh_session() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 3705,
                    window_id: "tab-1::agent-277".to_string(),
                }],
                launched_claims: [(3705, "claim-terminal-work".to_string())].into(),
                launch_bindings: [("tab-1::agent-277".to_string(), 3705)].into(),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save launch");
        gwt_github::Cache::new(
            crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo),
        )
        .write_snapshot(&IssueSnapshot {
            author_login: None,
            number: IssueNumber(3705),
            title: "Terminal Work launch".to_string(),
            body: String::new(),
            labels: Vec::new(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-08-24T00:00:00Z"),
            comments: Vec::new(),
        })
        .expect("cache current issue");
        gwt_core::coordination::post_entry(
            &repo,
            gwt_core::coordination::BoardEntry::new(
                gwt_core::coordination::AuthorKind::Agent,
                "Codex",
                gwt_core::coordination::BoardEntryKind::Blocked,
                "workspace.ensure refused: canonical Work is terminal; fresh launch required",
                None,
                None,
                vec![],
                vec!["3705".to_string()],
            ),
        )
        .expect("post terminal Work escalation");
        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        run_monitor_status(&env, None, &mut out).expect("fresh status");
        let status: crate::IssueMonitorAgentStatus =
            serde_json::from_str(out.trim()).expect("status JSON");
        assert!(status.active_launches.contains(&3705));
        assert!(status.needs_human.contains(&3705));
        let row = status
            .inbox
            .iter()
            .find(|row| row.issue_number == 3705)
            .expect("launch row");
        out.clear();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::MonitorFailover {
                    project_root: None,
                    number: 3705,
                    reason: "recover terminal Work launch".to_string(),
                    claim_id: row.claim_id.clone(),
                    delivery_id: row.delivery_id.clone(),
                    window_id: row.launched_window_id.clone(),
                },
                &mut out,
            )
            .expect("failover"),
            0,
            "fresh status identity must be accepted: {out}"
        );
        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("reload prefs");
        assert!(prefs.launched_issues.is_empty());
        assert!(prefs.launched_claims.is_empty());
        assert!(prefs.pending_launch_deliveries.is_empty());
        assert!(prefs.launch_bindings.is_empty());
        assert!(prefs.failed_issues.is_empty());
        assert_eq!(prefs.priority_order.first(), Some(&3705));
        assert_eq!(
            prefs.queued_launch_session_strategies.get(&3705),
            Some(&crate::IssueMonitorLaunchSessionStrategy::FreshRequired)
        );
    }

    #[test]
    fn monitor_wait_eight_concurrent_declarations_survive_slow_ack_under_cpu_load() {
        use crate::cli::daemon::transport::IpcListener;
        use gwt_core::daemon::{
            persist_endpoint, ClientFrame, DaemonEndpoint, DaemonFrame, DaemonStatus,
            IpcHandshakeRequest, IpcHandshakeResponse, RuntimeScope, RuntimeTarget,
            DAEMON_PROTOCOL_VERSION,
        };
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let tmp = gwt_core::test_support::socket_tempdir().unwrap();
        let home = tmp.path().join("home");
        let _home = ScopedGwtHome::set(&home);
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let prefs = crate::IssueMonitorPrefs {
            launched_issues: (1..=8)
                .map(|issue_number| crate::IssueMonitorLaunchedIssue {
                    issue_number,
                    window_id: format!("tab::agent-{issue_number}"),
                })
                .collect(),
            ..Default::default()
        };
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
        let status = serde_json::to_value(
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs)
                .agent_status(),
        )
        .unwrap();
        let scope = RuntimeScope::from_project_root(&repo, RuntimeTarget::Host).unwrap();
        let bind = tmp.path().join("wait.sock").to_string_lossy().into_owned();
        #[cfg(windows)]
        let bind = gwt_core::daemon::windows_pipe_name_for(&bind);
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            bind,
            "wait-test".into(),
            "test".into(),
        );
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let received_waits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server = std::thread::spawn({
            let home = home.clone();
            let received_waits = Arc::clone(&received_waits);
            move || {
                let _home = ScopedGwtHome::set(home);
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async move {
                        let mut listener = IpcListener::bind(
                            gwt_core::test_support::checked_socket_path(Path::new(&endpoint.bind)),
                        )
                        .unwrap();
                        persist_endpoint(
                            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
                            &endpoint,
                        )
                        .unwrap();
                        ready_tx.send(()).unwrap();
                        let mut handlers = tokio::task::JoinSet::new();
                        let requests = tokio::time::timeout(Duration::from_secs(30), async {
                            for _ in 0..16 {
                                let stream = listener.accept().await.unwrap();
                                let status = status.clone();
                                let received_waits = Arc::clone(&received_waits);
                                handlers.spawn(async move {
                                    let (reader, mut writer) = stream.into_split();
                                    let mut reader = BufReader::new(reader);
                                    let mut line = String::new();
                                    reader.read_line(&mut line).await.unwrap();
                                    let _: IpcHandshakeRequest =
                                        serde_json::from_str(line.trim()).unwrap();
                                    let handshake = IpcHandshakeResponse {
                                        protocol_version: DAEMON_PROTOCOL_VERSION,
                                        daemon_version: "test".into(),
                                        accepted: true,
                                        rejection_reason: None,
                                    };
                                    writer
                                        .write_all(
                                            format!(
                                                "{}\n",
                                                serde_json::to_string(&handshake).unwrap()
                                            )
                                            .as_bytes(),
                                        )
                                        .await
                                        .unwrap();
                                    line.clear();
                                    reader.read_line(&mut line).await.unwrap();
                                    let frame: ClientFrame =
                                        serde_json::from_str(line.trim()).unwrap();
                                    // Model a loaded worker after receipt, beyond the old GUI budget.
                                    tokio::time::sleep(Duration::from_millis(300)).await;
                                    let response = match frame {
                                        ClientFrame::Status => DaemonFrame::Status(DaemonStatus {
                                            protocol_version: DAEMON_PROTOCOL_VERSION,
                                            daemon_version: "test".into(),
                                            uptime_seconds: 0,
                                            broadcast_channels: 0,
                                            connections: 1,
                                            issue_monitor: Some(status),
                                        }),
                                        ClientFrame::Publish { payload, .. } => {
                                            let wait = &payload["payload"]["wait"];
                                            // This transport mock must not serialize eight fsyncs
                                            // on its current-thread runtime before replying.
                                            // Real-daemon wait-control tests cover commit-before-ACK.
                                            received_waits.lock().unwrap().push(wait.clone());
                                            DaemonFrame::Ack
                                        }
                                        other => panic!("unexpected frame: {other:?}"),
                                    };
                                    let _ = writer
                                        .write_all(
                                            format!(
                                                "{}\n",
                                                serde_json::to_string(&response).unwrap()
                                            )
                                            .as_bytes(),
                                        )
                                        .await;
                                });
                            }
                            while let Some(result) = handlers.join_next().await {
                                result.unwrap();
                            }
                        })
                        .await;
                        requests.is_ok()
                    })
            }
        });
        ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let load_ready = Arc::new(std::sync::Barrier::new(3));
        let failures = std::thread::scope(|threads| {
            let loads: Vec<_> = (0..2)
                .map(|_| {
                    let stop = Arc::clone(&stop);
                    let load_ready = Arc::clone(&load_ready);
                    threads.spawn(move || {
                        load_ready.wait();
                        while !stop.load(Ordering::Acquire) {
                            std::hint::black_box(7_u64.wrapping_mul(13));
                            std::hint::spin_loop();
                        }
                    })
                })
                .collect();
            load_ready.wait();
            let calls: Vec<_> = (1..=8)
                .map(|number| {
                    let repo = tmp.path().join("repo");
                    let home = home.clone();
                    threads.spawn(move || {
                        let _home = ScopedGwtHome::set(home);
                        let env = crate::cli::TestEnv::new(repo.clone());
                        let mut out = String::new();
                        let result = run_monitor_wait(
                            &env,
                            Some(&repo),
                            Some(number),
                            Some("host busy"),
                            Some("verification finishes"),
                            false,
                            &mut out,
                        );
                        (result, out)
                    })
                })
                .collect();
            let results: Vec<_> = calls.into_iter().map(|call| call.join()).collect();
            stop.store(true, Ordering::Release);
            for load in loads {
                load.join().unwrap();
            }
            results
        });
        let complete = server.join().unwrap();
        for result in failures {
            let (code, out) = result.unwrap();
            assert_eq!(code.unwrap(), 0, "{out}");
            let output: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(output["status"], "waiting");
            assert_eq!(output["transport"], "daemon");
        }
        assert!(
            complete,
            "all eight status reads and single publishes must arrive"
        );
        let waits = received_waits.lock().unwrap();
        let mut numbers: Vec<_> = waits
            .iter()
            .map(|wait| wait["issue_number"].as_u64().unwrap())
            .collect();
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=8).collect::<Vec<_>>());
        // Replay the captured declarations after the loaded transport window;
        // retain the durable-content check without timing filesystem throughput.
        for wait in waits.iter() {
            record_monitor_wait_in_prefs(
                &repo,
                wait["issue_number"].as_u64().unwrap(),
                wait["reason"].as_str().unwrap(),
                wait["resume_condition"].as_str().unwrap(),
                false,
                wait["at"].as_str().unwrap(),
            )
            .unwrap();
        }
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        assert_eq!(persisted.autonomous_records.len(), 8);
        assert!(persisted.autonomous_records.iter().all(|record| record
            .wait
            .as_ref()
            .is_some_and(|wait| wait.reason == "host busy")));
    }

    /// Issue #4078 AC-1/AC-2: accepting a wait declaration must not depend on
    /// a daemon being reachable. With no daemon at all (the shape a platform
    /// without a publish transport produces) the declaration is still recorded
    /// in the durable prefs and `issue.monitor.status` shows the row waiting.
    #[test]
    fn typed_monitor_wait_fallback_retains_intake_subject_and_clear_tombstone() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let (session, monitor, now) =
            crate::issue_monitor_worker::tests::issue_3809_bound_activity_fixture(repo.path());
        let path = crate::issue_monitor_prefs_path_for_repo_path(repo.path());
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).unwrap();
        record_monitor_wait_in_prefs(repo.path(), 3809, "CI", "checks finish", false, &now)
            .unwrap();
        let prefs = crate::load_issue_monitor_prefs(&path).unwrap();
        let record = prefs
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 3809)
            .unwrap();
        let subject = record.wait_control.as_ref().unwrap().subject.clone();
        assert_eq!(subject.execution_identity.session_id, session.id);
        record_monitor_wait_invalidation_in_prefs(repo.path(), 3809, "pm", "finished", &now)
            .unwrap();
        let invalidated = crate::load_issue_monitor_prefs(&path).unwrap();
        let record = invalidated
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 3809)
            .unwrap();
        assert_eq!(&record.wait_control.as_ref().unwrap().subject, &subject);
        assert!(record.wait.as_ref().unwrap().invalidated.is_some());
        let since = record.wait.as_ref().unwrap().since.clone();
        let heartbeat_at = (gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&now).unwrap()
            + time::Duration::seconds(1))
        .to_rfc3339();
        let declaration_at = (gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&now).unwrap()
            + time::Duration::seconds(2))
        .to_rfc3339();
        let heartbeat_path = path.clone();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            crate::try_mutate_issue_monitor_prefs_without_authority_fence(
                &heartbeat_path,
                |prefs| {
                    let record = prefs
                        .autonomous_records
                        .iter_mut()
                        .find(|record| record.issue_number == 3809)
                        .unwrap();
                    crate::issue_monitor::record_heartbeat_on_record(record, &heartbeat_at);
                    Ok(())
                },
            )
            .unwrap();
        });
        record_monitor_wait_in_prefs(
            repo.path(),
            3809,
            "fresh wait",
            "new checks finish",
            false,
            &declaration_at,
        )
        .expect("a fresh re-declaration permits an unrelated heartbeat after its snapshot");
        let redeclared = crate::load_issue_monitor_prefs(&path).unwrap();
        let wait = redeclared
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 3809)
            .unwrap()
            .wait
            .as_ref()
            .unwrap();
        assert!(wait.invalidated.is_none());
        assert_eq!(wait.since, since);
        record_monitor_wait_in_prefs(repo.path(), 3809, "", "", true, &now).unwrap();
        let cleared = crate::load_issue_monitor_prefs(&path).unwrap();
        let record = cleared
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 3809)
            .unwrap();
        assert!(record.wait.is_none());
        assert_eq!(&record.wait_control.as_ref().unwrap().subject, &subject);
        let before = std::fs::read(&path).unwrap();
        let runtime_path =
            gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), &session.id);
        std::fs::remove_file(runtime_path).unwrap();
        assert!(record_monitor_wait_in_prefs(
            repo.path(),
            3809,
            "CI",
            "checks finish",
            false,
            &now
        )
        .is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "unknown canonical runtime cannot downgrade a typed wait to legacy"
        );
    }

    #[test]
    fn issue_5876_wait_fallback_rejects_same_subject_changes_after_snapshot() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let (_, monitor, now) =
            crate::issue_monitor_worker::tests::issue_3809_bound_activity_fixture(repo.path());
        let path = crate::issue_monitor_prefs_path_for_repo_path(repo.path());
        crate::save_issue_monitor_prefs(&path, &monitor.prefs()).unwrap();
        for clear in [false, true] {
            record_monitor_wait_in_prefs(repo.path(), 3809, "CI", "checks finish", false, &now)
                .unwrap();
            let committed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let committed_in_hook = std::rc::Rc::clone(&committed);
            let changed_path = path.clone();
            let changed_at = now.clone();
            // This owner lease is acquired after the fallback's prefs snapshot.
            // Commit the intervening control before it observes the same native subject.
            crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
                crate::try_mutate_issue_monitor_prefs_without_authority_fence(
                    &changed_path,
                    |prefs| {
                        let record = prefs
                            .autonomous_records
                            .iter_mut()
                            .find(|record| record.issue_number == 3809)
                            .unwrap();
                        let control = record.wait_control.clone();
                        if clear {
                            crate::clear_wait_on_record(record, &changed_at);
                        } else {
                            crate::invalidate_wait_on_record(record, "pm", "finished", &changed_at);
                        }
                        assert_eq!(record.wait_control, control, "the subject did not change");
                        Ok(())
                    },
                )
                .unwrap();
                *committed_in_hook.borrow_mut() = std::fs::read(&changed_path).unwrap();
            });
            assert!(
                record_monitor_wait_in_prefs(
                    repo.path(),
                    3809,
                    "stale declaration",
                    "old checks finish",
                    false,
                    &now,
                )
                .is_err(),
                "a same-subject {} after the snapshot must refuse the stale declaration",
                if clear { "clear" } else { "PM invalidation" }
            );
            assert_eq!(std::fs::read(&path).unwrap(), *committed.borrow());
            record_monitor_wait_in_prefs(
                repo.path(),
                3809,
                "fresh wait",
                "new checks",
                false,
                &now,
            )
            .expect("a fresh snapshot can re-declare after either control");
        }
    }

    #[test]
    fn monitor_wait_records_the_declaration_durably_without_a_publish_transport() {
        use gwt_core::test_support::ScopedEnvOverride;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _launch = ScopedEnvOverride::unset(crate::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        gwt_skills::generate_coordination_guidance(tmp.path()).expect("generate guidance");
        // Issue #4334 AC-5: execute the shipped JSON verbatim without the
        // launch env, including the decoder used by bootstrap scripts.
        for runtime in [".claude", ".codex"] {
            let skill_dir = tmp.path().join(runtime).join("skills/gwt-coordination");
            let router =
                std::fs::read_to_string(skill_dir.join("SKILL.md")).expect("generated router");
            assert!(
                router.contains("](references/board.md)"),
                "{runtime}: router must link to the Board declaration/clear workflow"
            );
            let mut guidance = router.clone();
            for link in router.split("](references/").skip(1) {
                let relative = link.split(')').next().expect("reference target");
                let reference = skill_dir.join("references").join(relative);
                guidance.push('\n');
                guidance.push_str(
                    &std::fs::read_to_string(&reference).unwrap_or_else(|error| {
                        panic!(
                            "{runtime}: linked reference {} must ship: {error}",
                            reference.display()
                        )
                    }),
                );
            }
            let examples: Vec<_> = guidance
                .lines()
                .map(str::trim)
                .filter(|line| line.starts_with('{'))
                .filter(|line| {
                    serde_json::from_str::<serde_json::Value>(line)
                        .is_ok_and(|value| value["operation"] == "issue.monitor.wait")
                })
                .collect();
            assert_eq!(examples.len(), 2, "{runtime}: declare and clear examples");
            let dispatch_example = |env: &mut crate::cli::TestEnv, example: &str| {
                env.stdin = example.to_string();
                env.stdout.clear();
                let code = crate::cli::json_envelope::dispatch(env, "gwtd");
                assert_eq!(
                    code,
                    0,
                    "{runtime}: {}",
                    String::from_utf8_lossy(&env.stdout)
                );
                let response: serde_json::Value =
                    serde_json::from_slice(&env.stdout).expect("JSON envelope");
                response["output"]
                    .as_str()
                    .expect("command output")
                    .to_string()
            };
            let repo = tmp.path().join(format!("repo{runtime}"));
            std::fs::create_dir_all(&repo).expect("repo dir");
            let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
            crate::save_issue_monitor_prefs(
                &prefs_path,
                &crate::IssueMonitorPrefs {
                    enabled: true,
                    launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                        issue_number: 4324,
                        window_id: "tab-1::agent-live".to_string(),
                    }],
                    ..crate::IssueMonitorPrefs::default()
                },
            )
            .expect("save prefs");
            let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
            gwt_github::Cache::new(cache_root)
                .write_snapshot(&IssueSnapshot {
                    author_login: None,
                    number: IssueNumber(4324),
                    title: "Waiting on the host lease".to_string(),
                    body: String::new(),
                    labels: Vec::new(),
                    state: IssueState::Open,
                    updated_at: UpdatedAt::new("2026-09-07T00:00:00Z"),
                    comments: Vec::new(),
                })
                .expect("write cache candidate");

            let mut env = crate::cli::TestEnv::new(repo.clone());
            let out = dispatch_example(&mut env, examples[0]);
            let declared: serde_json::Value =
                serde_json::from_str(out.trim()).expect("declare json: {out}");
            assert_eq!(declared["status"], "waiting", "{out}");
            assert_eq!(declared["reason"], "host 排他の順番待ち", "{out}");
            assert_eq!(
                declared["resume_condition"], "Issue 3791 の verify.run が完了する",
                "{out}"
            );

            let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("reload prefs");
            let record = persisted
                .autonomous_records
                .iter()
                .find(|record| record.issue_number == 4324)
                .expect("autonomous record for 4324");
            let wait = record.wait.as_ref().expect("durable wait declaration");
            assert_eq!(wait.reason, "host 排他の順番待ち");
            assert_eq!(wait.resume_condition, "Issue 3791 の verify.run が完了する");
            assert!(
                record.last_heartbeat.is_some(),
                "declaring is itself a liveness signal"
            );

            let mut status_out = String::new();
            run(
                &mut env,
                IssueCommand::MonitorStatus {
                    project_root: Some(repo.clone()),
                },
                &mut status_out,
            )
            .expect("status runs");
            let status: serde_json::Value =
                serde_json::from_str(status_out.trim()).expect("status json: {status_out}");
            let row = status["inbox"]
                .as_array()
                .expect("inbox array")
                .iter()
                .find(|row| row["issue_number"] == 4324)
                .expect("inbox row 4324");
            assert_eq!(
                row["waiting"]["reason"], "host 排他の順番待ち",
                "{status_out}"
            );
            assert_eq!(
                row["waiting"]["resume_condition"], "Issue 3791 の verify.run が完了する",
                "{status_out}"
            );
            assert_eq!(row["waiting"]["since"], wait.since, "{status_out}");
            assert!(
                row["waiting"]["expires_at"].is_string(),
                "{status_out}: the PM reads when the declaration stops protecting the row"
            );

            let clear_out = dispatch_example(&mut env, examples[1]);
            assert!(clear_out.contains("\"status\":\"cleared\""), "{clear_out}");
            let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("reload prefs");
            assert!(
                persisted
                    .autonomous_records
                    .iter()
                    .find(|record| record.issue_number == 4324)
                    .expect("autonomous record for 4324")
                    .wait
                    .is_none(),
                "clearing must be durable too, or the row stays protected forever"
            );
        }
    }

    #[test]
    fn issue_5616_monitor_wait_accepts_a_runtime_only_launch_without_a_daemon() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.record_monitor_runtime_counts(
            101,
            1001,
            std::collections::BTreeMap::from([(42, 1)]),
            "2026-06-29T01:00:00Z",
        );
        assert_eq!(monitor.agent_status().active_launches, vec![42]);
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).expect("save prefs");
        let env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        assert_eq!(
            run_monitor_wait(
                &env,
                Some(&repo),
                Some(42),
                Some("CI pending"),
                Some("PR checks pass"),
                false,
                &mut out,
            )
            .expect("wait runs"),
            0,
            "{out}"
        );
        let reply: serde_json::Value = serde_json::from_str(out.trim()).expect("reply");
        assert_eq!(reply["status"], "waiting");
        assert_eq!(reply["transport"], "local");
        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("reload prefs");
        assert_eq!(
            prefs.autonomous_records[0].wait.as_ref().unwrap().reason,
            "CI pending"
        );
        assert!(prefs.launched_issues.is_empty());
    }

    /// Issue #4286 AC-1/AC-2: without a daemon the PM's invalidation lands in
    /// the same durable prefs the declaration did, so the record (who / when /
    /// why) survives and the next scan sees the row unprotected. A row with
    /// no declaration is refused with zero mutation.
    #[test]
    fn monitor_wait_invalidate_records_durably_and_refuses_a_row_without_a_wait() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut waiting = crate::AutonomousIssueRecord::new(42);
        crate::declare_wait_on_record(
            &mut waiting,
            "host lease 待ち",
            "verify.lease.acquire が granted を返す",
            "2026-09-12T07:57:46Z",
        );
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab-1::agent-live".to_string(),
                }],
                autonomous_records: vec![waiting],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorWaitInvalidate {
                project_root: Some(repo.clone()),
                number: 42,
                reason: "bootstrap cargo build needs no verification lease".to_string(),
                by: Some("session:pm".to_string()),
            },
            &mut out,
        )
        .expect("invalidate runs");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("\"status\":\"invalidated\""), "{out}");
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("reload prefs");
        let invalidated = persisted
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 42)
            .and_then(|record| record.wait.as_ref())
            .and_then(|wait| wait.invalidated.clone())
            .expect("invalidation persisted on the declaration");
        assert_eq!(invalidated.by, "session:pm");
        assert_eq!(
            invalidated.reason,
            "bootstrap cargo build needs no verification lease"
        );

        let before = std::fs::read(&prefs_path).expect("prefs bytes");
        let mut refused = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorWaitInvalidate {
                project_root: Some(repo.clone()),
                number: 43,
                reason: "nothing to invalidate".to_string(),
                by: None,
            },
            &mut refused,
        )
        .expect("invalidate runs");
        assert_eq!(code, 1, "{refused}");
        assert!(refused.contains("\"status\":\"refused\""), "{refused}");
        assert!(refused.contains("not_waiting"), "{refused}");
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs bytes"),
            before,
            "a refused invalidation must be zero-mutation"
        );
    }

    /// Issue #3844: a wait declaration is only meaningful for a launch that is
    /// running right now, so a row without a live launch is refused with zero
    /// mutation instead of being silently accepted.
    #[test]
    fn monitor_wait_refuses_an_issue_without_a_live_launch() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 43,
                    window_id: "tab-1::agent-live".to_string(),
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let before = std::fs::read(&prefs_path).expect("prefs bytes");
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorWait {
                project_root: Some(repo.clone()),
                number: Some(42),
                reason: Some("順番待ち".to_string()),
                resume_condition: Some("前の agent の完了".to_string()),
                clear: false,
            },
            &mut out,
        )
        .expect("wait runs");
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("\"status\":\"refused\""), "{out}");
        assert!(out.contains("not_launched"), "{out}");
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs bytes"),
            before,
            "a refused declaration must be zero-mutation"
        );
    }

    #[test]
    fn monitor_wait_refuses_to_renew_an_expired_cap() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        let declared_at = "2000-01-01T00:00:00Z";
        monitor.complete_active_launch_at(42, "tab::agent", declared_at);
        monitor.declare_autonomous_wait(42, "verification queue", "lease available", declared_at);
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let before = std::fs::read(&prefs_path).unwrap();

        let mut out = String::new();
        let code = run_monitor_wait(
            &crate::cli::TestEnv::new(repo.clone()),
            Some(&repo),
            Some(42),
            Some("verification deferred on disk"),
            Some("capacity returns"),
            false,
            &mut out,
        )
        .unwrap();
        let reply: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(code, 1, "{reply}");
        assert_eq!(reply["status"], "refused");
        assert_eq!(reply["refusal"], "wait_cap_expired");
        assert_eq!(reply["in_force"], false);
        assert!(reply["recovery"].as_str().unwrap().contains("verify.run"));
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
    }

    /// Issue #3844: the launch context names the owner Issue, so an agent may
    /// omit `number`; an explicit `number` still wins.
    #[test]
    fn monitor_wait_issue_number_falls_back_to_the_launch_context() {
        assert_eq!(
            resolve_monitor_wait_issue_number(Some(42), Some("3844")),
            Some(42)
        );
        assert_eq!(
            resolve_monitor_wait_issue_number(None, Some("3844")),
            Some(3844)
        );
        assert_eq!(resolve_monitor_wait_issue_number(None, Some(" ")), None);
        assert_eq!(resolve_monitor_wait_issue_number(None, None), None);
    }

    /// Issue #4334 AC-3: with no launch context and no `number`, the refusal
    /// must say that nothing was released.
    ///
    /// Agents put the clear call in a `finally`, so a refusal there raises
    /// through a block that also tears down the verification lease the agent
    /// still holds — "I only cleared my wait" silently became "I gave up host
    /// exclusivity" in #4324. The refusal text is the only thing the caller
    /// sees, so it has to carry that instruction itself.
    #[test]
    fn monitor_wait_refusal_without_a_number_states_it_released_nothing() {
        use gwt_core::test_support::ScopedEnvOverride;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let _launch = ScopedEnvOverride::unset(crate::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV);
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorWait {
                project_root: Some(repo.clone()),
                number: None,
                reason: None,
                resume_condition: None,
                clear: true,
            },
            &mut out,
        )
        .expect("wait runs");
        assert_eq!(code, 1, "{out}");
        let response: serde_json::Value = serde_json::from_str(out.trim()).expect("json response");
        assert_eq!(response["refusal"], "issue_unknown", "{out}");
        let detail = response["detail"].as_str().expect("detail string");
        assert!(
            detail.contains("params.number"),
            "the refusal must name the parameter that fixes it: {detail}"
        );
        assert!(
            detail.contains("lease"),
            "the refusal must name the lease it did not touch: {detail}"
        );
        assert!(
            detail.contains("does not release"),
            "the refusal must state that it released nothing: {detail}"
        );
    }

    /// Issue #4077 AC-3: a requeue that leaves a live foreign claim in place
    /// must name the claim and its deadline rather than reporting `queued`.
    ///
    /// The response is built from the daemon's status projection, so this pins
    /// the projection→answer decision the operation makes.
    #[test]
    fn a_live_foreign_claim_is_reported_instead_of_a_queue_position() {
        let status = crate::IssueMonitorAgentStatus {
            assignment_waits: Vec::new(),
            verification_capacity: None,
            event_history: Vec::new(),
            max_active_agents_scope: "machine".to_string(),
            agent_capacity: Default::default(),
            max_active_agents_override: Some(1),
            max_active_last_change: None,
            source: crate::IssueMonitorStatusSource::Daemon,
            active_launches_incomplete: false,
            queue: Vec::new(),
            active_launches: Vec::new(),
            occupied_slot_count: Some(0),
            pending_claim_issues: Some(vec![]),
            max_active: 3,
            enabled: true,
            gui_status: None,
            allowed_labels: Vec::new(),
            label_excluded_count: 0,
            label_excluded_issues: Vec::new(),
            sub_issue_exclusions: Vec::new(),
            autonomous_mode: true,
            has_launch_profile: true,
            quota_hold: None,
            update_drain: None,
            update_drain_release: None,
            launch_profile_summary: String::new(),
            launch_profile_candidates: Vec::new(),
            effective_launch_profile: None,
            usage_threshold_percent: 80,
            provider_quota_holds: Vec::new(),
            needs_human: Vec::new(),
            needs_human_count: Some(0),
            released: Vec::new(),
            inbox: vec![crate::issue_monitor::IssueMonitorInboxSummary {
                start_waits: Vec::new(),
                needs_human_reason: None,
                dependency: None,
                launch_tier: None,
                landing_tier: None,
                non_agent_attempts: 0,
                tier_input: 0,
                issue_number: 4077,
                state: crate::MonitorInboxState::BlockedByClaim,
                github_state: crate::IssueMonitorIssueState::Open,
                issue_updated_at: Some("2026-09-07T02:08:00Z".to_string()),
                readiness: crate::IssueMonitorReadiness::NotApplicable,
                recoverable_merged: false,
                completion_reason: None,
                blocked_by_owner: Some("akiojin:77083".to_string()),
                claim_expires_at: Some("2026-09-07T02:37:00Z".to_string()),
                claim_diagnostics: Default::default(),
                blocked_by_claim_id: Some("gwt-auto-improve:df524fc5".to_string()),
                exclusion_reason: Some("blocked by claim".to_string()),
                launched_window_id: None,
                error_message: None,
                last_activity_at: None,
                retry_not_before: None,
                retry_hold_reason: None,
                claim_id: None,
                delivery_id: None,
                waiting: None,
                verification_declaration: None,
                idle_kind: None,
                idle_since: None,
                steering: None,
                duplicate_launch_refusal: None,
                attempts: 0,
                last_failure_message: None,
                failure_kind: None,
                pane_state: None,
                pane_hold_reason: None,
                runtime_consistency: None,
                hook_live_delivery: None,
            }],
            inbox_coverage: None,
            closure_held: Vec::new(),
            last_scan_error: None,
            scan_aborted: false,
            last_error_source: None,
            last_error: None,
            last_scan_at: Some("2026-09-07T02:08:00Z".to_string()),
            scan_stall: None,
            agent_blackout: None,
            github_budget: None,
            idle_windows: Vec::new(),
            idle_window_counts: std::collections::BTreeMap::new(),
            generation_reclaim: None,
            disk_space: None,
            memory_pressure: None,
            spotlight: None,
            build_artifact_gc: None,
            worktree_cleanup: Vec::new(),
            pm_wake_stall: None,
            needs_human_fleet: None,
            provider_usage: None,
            review_windows: Vec::new(),
            failure_surge: None,
            launch_failures: None,
            candidate_pool_degradation: None,
            stall_reason: None,
            gui_action: None,
            slot_occupancy: None,
            terminal_queue_refill: None,
            issue_cache: None,
        };

        let blocked = agent_status_blocked_by_claim(&status, 4077).expect("blocked row");
        assert_eq!(
            blocked.claim_id.as_deref(),
            Some("gwt-auto-improve:df524fc5")
        );
        assert_eq!(blocked.owner.as_deref(), Some("akiojin:77083"));
        assert_eq!(blocked.expires_at.as_deref(), Some("2026-09-07T02:37:00Z"));
        assert!(
            blocked.is_live_at("2026-09-07T02:09:00Z"),
            "the claim still owns the issue, so the answer cannot be `requeued`"
        );
        assert!(
            !blocked.is_live_at("2026-09-07T02:38:00Z"),
            "past its expiry the claim no longer holds anything"
        );
        assert_eq!(
            blocked.as_json(),
            serde_json::json!({
                "claim_id": "gwt-auto-improve:df524fc5",
                "owner": "akiojin:77083",
                "expires_at": "2026-09-07T02:37:00Z",
            })
        );
        assert!(
            agent_status_blocked_by_claim(&status, 4078).is_none(),
            "an issue with no blocked row has nothing to report"
        );
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(&prefs_path, &crate::IssueMonitorPrefs::default())
            .expect("seed prefs");
        let mut out = String::new();
        assert_eq!(
            run_monitor_release_claim_block(
                &prefs_path,
                &repo,
                4077,
                "operator recovery",
                "2026-09-07T02:09:00Z",
                &blocked,
                &mut out
            )
            .expect("release"),
            0
        );
        assert_eq!(state_result(&out)["status"], "blocked_by_claim");
        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("requeued prefs");
        assert_eq!(
            prefs
                .terminal_queues
                .get(&crate::process::current_hostname())
                .map(|queue| queue
                    .entries
                    .iter()
                    .map(|entry| entry.number)
                    .collect::<Vec<_>>())
                .unwrap_or_default(),
            vec![4077]
        );
    }

    /// Issue #3645 AC-1 / #3628 AC-2: the recovery an operator reaches for when
    /// the row has no launch left. Reproduces the 2026-08-17 shape exactly — a
    /// persisted `agent_failed` hold with no `launched_issues` entry — because
    /// that is the state every identity-checked operation refuses.
    #[test]
    fn monitor_requeue_releases_a_dead_hold_and_refuses_a_live_launch() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![43, 42],
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 43,
                    window_id: "tab-1::agent-live".to_string(),
                }],
                failed_issues: vec![crate::IssueMonitorFailedIssue {
                    issue_number: 42,
                    message: "an execution generation already exists for issue #42".to_string(),
                    window_id: Some("tab-1::agent-dead".to_string()),
                }],
                autonomous_records: vec![{
                    let mut record = crate::AutonomousIssueRecord::new(42);
                    record.attempts = 3;
                    record
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());

        // A live launch is refused with zero mutation: this operation exists for
        // rows nothing owns, and stop/failover own the rest.
        let before = std::fs::read(&prefs_path).expect("prefs bytes");
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorRequeue {
                project_root: Some(repo.clone()),
                number: 43,
                reason: "operator recovery".to_string(),
                force: false,
            },
            &mut out,
        )
        .expect("requeue runs");
        assert_eq!(code, 1);
        assert!(out.contains("\"status\":\"refused\""), "{out}");
        assert!(out.contains("launch_live"), "{out}");
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs bytes"),
            before,
            "a refused recovery must be zero-mutation"
        );

        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorRequeue {
                project_root: Some(repo.clone()),
                number: 42,
                reason: "operator recovery".to_string(),
                force: false,
            },
            &mut out,
        )
        .expect("requeue runs");
        assert_eq!(code, 0);
        assert!(out.contains("\"status\":\"requeued\""), "{out}");
        assert!(out.contains("tab-1::agent-dead"), "{out}");
        let response: serde_json::Value =
            serde_json::from_str(out.trim()).expect("requeue response is JSON");
        assert_eq!(response["attempts_before"], 3);
        assert_eq!(response["attempts_after"], 0);

        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        assert!(
            prefs.failed_issues.is_empty(),
            "the persisted hold must be gone"
        );
        assert_eq!(
            prefs
                .released_failures
                .iter()
                .map(|release| release.issue_number)
                .collect::<Vec<_>>(),
            vec![42],
            "the release must be published so other processes converge on it"
        );
        assert_eq!(prefs.autonomous_records[0].attempts, 0);
        assert_eq!(prefs.requeue_audit.len(), 1);
        assert_eq!(prefs.requeue_audit[0].reason, "operator recovery");
        assert_eq!(prefs.requeue_audit[0].attempts_before, 3);
        assert_eq!(prefs.requeue_audit[0].attempts_after, 0);
        assert_eq!(
            prefs.launched_issues.len(),
            1,
            "the unrelated live launch must survive"
        );

        // Recovering an issue nothing is holding reports that, rather than
        // claiming a state change that did not happen.
        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorRequeue {
                project_root: Some(repo),
                number: 42,
                reason: "operator recovery".to_string(),
                force: false,
            },
            &mut out,
        )
        .expect("requeue runs");
        assert_eq!(code, 1);
        assert!(out.contains("not_held"), "{out}");
        let response: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(
            response["recommended_operation"],
            "issue.monitor.launch_now"
        );
        assert_eq!(response["completion_hold"], false);
    }

    /// Issue #4161 AC-5: a Prepared execution transaction refuses every launch
    /// and never expires, so releasing the failure hold would answer
    /// `requeued` and let the next scan record the identical failure. The
    /// operation has to refuse now and name the release route instead.
    #[test]
    fn monitor_requeue_refuses_while_a_prepared_transaction_fences_the_generation() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        crate::cli::execution_state::save(
            &repo,
            &crate::cli::execution_state::ExecutionControlRecord {
                owner_kind: owner.kind,
                owner_number: owner.number,
                primary_session_id: "fenced-holder".to_string(),
                entrypoint: "$gwt-execute".to_string(),
                bundled_required_owners: Vec::new(),
                status: crate::cli::execution_state::ExecutionControlStatus::Active,
                blocked_reason: None,
                missing_verification: None,
                launched_at: gwt_core::timestamp::UtcTimestamp::now(),
                settled_at: None,
                completion_evidence: None,
                transfers: Vec::new(),
                recoveries: Vec::new(),
                content_hash: String::new(),
                permission_decision: None,
            },
        )
        .expect("save execution record");
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize the owner ledger");
        crate::cli::execution_state::prepare_active_continuation_successor(
            &repo,
            owner,
            &crate::cli::execution_state::SuccessorRequest {
                operation_id: "fence-operation".to_string(),
                principal_id: "gwt-host-launch".to_string(),
                work_id: None,
                source: "execution-continue".to_string(),
                session_binding_id: "fence-binding".to_string(),
                initial_session_id: "fence-candidate".to_string(),
                entrypoint: "continue-work".to_string(),
                // Old enough that the launch which prepared it has had every
                // chance to activate or abort; its candidate Session never
                // materialized, so nothing will clear this on its own.
                requested_at: gwt_core::timestamp::UtcTimestamp::now() - time::Duration::hours(2),
            },
        )
        .expect("leave a Prepared transaction behind");

        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![42],
                failed_issues: vec![crate::IssueMonitorFailedIssue {
                    issue_number: 42,
                    message: "manual successor refuses while a Prepared successor or takeover targets the current generation".to_string(),
                    window_id: None,
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("save prefs");
        let before = std::fs::read(&prefs_path).expect("prefs bytes");
        let mut env = crate::cli::TestEnv::new(repo.clone());

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorRequeue {
                project_root: Some(repo.clone()),
                number: 42,
                reason: "operator recovery".to_string(),
                force: false,
            },
            &mut out,
        )
        .expect("requeue runs");
        assert_eq!(code, 1, "{out}");
        let response: serde_json::Value =
            serde_json::from_str(out.trim()).expect("refusal is JSON");
        assert_eq!(response["status"], "refused");
        assert_eq!(response["refusal"], "prepared_generation_fence");
        assert_eq!(
            response["blocking_prepared_transactions"][0]["operation_id"],
            "fence-operation"
        );
        assert!(
            response["detail"]
                .as_str()
                .expect("detail text")
                .contains("execution.release_prepared"),
            "{out}"
        );
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs bytes"),
            before,
            "a refused recovery must be zero-mutation"
        );

        out.clear();
        let code = run(
            &mut env,
            IssueCommand::MonitorLaunchNow {
                reservation_id: None,
                agent_member_id: None,
                expected_queue_order: None,
                expected_priority_order: None,
                project_root: Some(repo),
                number: 42,
            },
            &mut out,
        )
        .expect("launch_now runs");
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("prepared_generation_fence"), "{out}");
        assert_eq!(
            std::fs::read(&prefs_path).expect("prefs bytes"),
            before,
            "promoting a fenced row must not reorder the queue either"
        );
    }

    #[test]
    fn issue_4357_requeue_completed_stop_requires_explicit_force() {
        use crate::cli::execution_state::{self, ExecutionOwnerKey, ExecutionOwnerKind};
        for owner_kind in [ExecutionOwnerKind::Issue, ExecutionOwnerKind::Spec] {
            let tmp = TempDir::new().unwrap();
            let _home = ScopedGwtHome::set(tmp.path().join("home"));
            let repo = tmp.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            crate::cli::trusted_store::init_git_repo_with_origin(&repo);
            let repo = gwt_core::paths::resolve_current_worktree_root(
                &std::fs::canonicalize(repo).unwrap(),
            );
            // A settled legacy record migrated to the trusted owner ledger exercises
            // the same integrity-checked read used for current completed generations.
            let record = serde_json::from_value(serde_json::json!({
                "owner_kind": owner_kind, "owner_number": 42,
                "primary_session_id": "completed-holder", "entrypoint": "gwt-execute",
                "status": "completed", "launched_at": "2026-10-13T00:00:00Z",
                "settled_at": "2026-10-14T00:00:00Z"
            }))
            .unwrap();
            execution_state::save(&repo, &record).unwrap();
            execution_state::ensure_generation_ledger(
                &repo,
                ExecutionOwnerKey {
                    kind: owner_kind,
                    number: 42,
                },
                execution_state::LegacyActiveDisposition::Live,
            )
            .unwrap();
            let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
            crate::save_issue_monitor_prefs(
                &prefs_path,
                &crate::IssueMonitorPrefs {
                    launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                        issue_number: 42,
                        window_id: "tab-1::completed-agent".into(),
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
            let mut env = crate::cli::TestEnv::new(repo.clone());
            let mut out = String::new();
            assert_eq!(
                run(
                    &mut env,
                    IssueCommand::MonitorStop {
                        project_root: Some(repo.clone()),
                        number: 42,
                        reason: "collect completed launch".into(),
                        remove_from_queue: true,
                        claim_id: None,
                        delivery_id: None,
                        window_id: Some("tab-1::completed-agent".into()),
                    },
                    &mut out
                )
                .unwrap(),
                0,
                "{out}"
            );
            let stopped: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
            assert_eq!(stopped["status"], "released");
            let before = std::fs::read(&prefs_path).unwrap();
            let authority = crate::IssueMonitorState::with_prefs(
                Default::default(),
                crate::load_issue_monitor_prefs(&prefs_path).unwrap(),
            );
            let mut published = authority.agent_status();
            published.released.clear();
            published.needs_human = vec![42];
            attach_monitor_control_identity(&authority, &mut published);
            merge_board_escalations_into_needs_human(&repo, &mut published);
            assert_eq!(published.released, vec![42]);
            assert!(published.needs_human.is_empty());
            out.clear();
            assert_eq!(
                run(
                    &mut env,
                    IssueCommand::MonitorRequeue {
                        project_root: Some(repo.clone()),
                        number: 42,
                        reason: "operator recovery".into(),
                        force: false,
                    },
                    &mut out
                )
                .unwrap(),
                1,
                "{out}"
            );
            let refused: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
            assert_eq!(refused["refusal"], "execution_completed");
            assert!(refused["detail"].as_str().unwrap().contains("force"));
            assert_eq!(std::fs::read(&prefs_path).unwrap(), before);

            out.clear();
            assert_eq!(
                run(
                    &mut env,
                    IssueCommand::MonitorRequeue {
                        project_root: Some(repo.clone()),
                        number: 42,
                        reason: "explicit follow-up attempt".into(),
                        force: true,
                    },
                    &mut out
                )
                .unwrap(),
                0,
                "{out}"
            );
            let forced: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
            assert_eq!(forced["status"], "requeued");
            assert_eq!(forced["completed_stop_reason"], "collect completed launch");
            assert!(forced["warning"].as_str().unwrap().contains("completed"));
            let mut recovered = crate::IssueMonitorState::with_prefs(
                Default::default(),
                crate::load_issue_monitor_prefs(&prefs_path).unwrap(),
            );
            recovered.rebase_daemon_driver_prefs(&serde_json::from_slice(&before).unwrap());
            assert!(recovered.released_completed_reason(42).is_none());
            assert!(recovered.agent_status().released.is_empty());
        }
    }

    fn delivered_stop_fixture(root: &Path, status: &str) -> (crate::cli::TestEnv, PathBuf) {
        use crate::cli::execution_state::{self, ExecutionOwnerKey, ExecutionOwnerKind};
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        let remote = root.join("origin.git");
        git_in(&repo, &["clone", "--bare", ".", remote.to_str().unwrap()]);
        git_in(
            &repo,
            &["remote", "set-url", "origin", remote.to_str().unwrap()],
        );
        git_in(&repo, &["branch", "-M", "work/issue-42"]);
        git_in(
            &repo,
            &["push", "origin", "HEAD:develop", "HEAD:work/issue-42"],
        );
        git_in(&repo, &["fetch", "origin"]);
        let repo = std::fs::canonicalize(repo).unwrap();
        let owner = ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number: 42,
        };
        let record = serde_json::from_value(serde_json::json!({
            "owner_kind": "issue", "owner_number": 42,
            "primary_session_id": "delivered-holder", "entrypoint": "gwt-execute",
            "status": status, "launched_at": "2026-11-16T00:00:00Z",
            "settled_at": if status == "blocked" { Some("2026-11-16T01:00:00Z") } else { None }
        }))
        .unwrap();
        execution_state::save(&repo, &record).unwrap();
        execution_state::ensure_generation_ledger(
            &repo,
            owner,
            execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let mut session =
            gwt_agent::Session::new(&repo, "work/issue-42", gwt_agent::AgentId::Codex);
        session.id = "delivered-holder".into();
        session.linked_issue_number = Some(42);
        session
            .set_execution_binding(Some(gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session.id.clone(),
                repo_hash: session.repo_hash.clone().unwrap(),
                owner_kind: "issue".into(),
                owner_number: 42,
                identity: execution_state::current_execution_binding(&repo, owner)
                    .unwrap()
                    .unwrap(),
                capability_generation: 1,
            }))
            .unwrap();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut workspace = crate::persistence::empty_workspace_state();
        let mut window = crate::persistence::default_workspace_state()
            .windows
            .remove(0);
        window.id = "tab::delivered".into();
        window.preset = crate::WindowPreset::Agent;
        window.session_id = Some(session.id);
        window.linked_issue_number = Some(42);
        workspace.windows.push(window);
        crate::persistence::save_workspace_state(
            &crate::persistence::workspace_state_path(&repo),
            &workspace,
        )
        .unwrap();
        crate::save_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&repo),
            &crate::IssueMonitorPrefs {
                launched_issues: vec![crate::IssueMonitorLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab::delivered".into(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let mut env = crate::cli::TestEnv::new(repo.clone());
        env.client.seed(sample_issue_snapshot()); // The parent owner remains OPEN after this slice.
        env.seed_linked_prs(
            42,
            vec![LinkedPrSummary {
                number: 128,
                title: "delivered slice".into(),
                state: "MERGED".into(),
                url: "https://github.com/akiojin/gwt/pull/128".into(),
                will_close_target: false,
                merged_at: Some("2026-11-16T01:00:00Z".into()),
            }],
        );
        (env, repo)
    }

    #[test]
    fn issue_7507_stop_releases_delivered_active_and_blocked_slices() {
        for status in ["active", "blocked"] {
            let tmp = TempDir::new().unwrap();
            let _home = ScopedGwtHome::set(tmp.path().join("home"));
            let (mut env, repo) = delivered_stop_fixture(tmp.path(), status);
            let mut out = String::new();
            assert_eq!(
                run(
                    &mut env,
                    IssueCommand::MonitorStop {
                        project_root: Some(repo.clone()),
                        number: 42,
                        reason: "collect delivered slice".into(),
                        remove_from_queue: true,
                        claim_id: None,
                        delivery_id: None,
                        window_id: Some("tab::delivered".into()),
                    },
                    &mut out
                )
                .unwrap(),
                0,
                "{out}"
            );
            let response: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(response["status"], "released", "{status}: {out}");
            let restored = crate::IssueMonitorState::with_prefs(
                Default::default(),
                crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
                    &repo,
                ))
                .unwrap(),
            );
            assert!(restored.agent_status().needs_human.is_empty());
            assert_eq!(restored.agent_status().released, vec![42]);
            assert_ne!(
                crate::cli::execution_state::load(&repo)
                    .unwrap()
                    .unwrap()
                    .status,
                crate::cli::execution_state::ExecutionControlStatus::Completed
            );
        }
    }

    #[test]
    fn issue_7507_stop_preserves_hold_without_delivery_or_with_dirty_source() {
        for dirty in [false, true] {
            let tmp = TempDir::new().unwrap();
            let _home = ScopedGwtHome::set(tmp.path().join("home"));
            let (mut env, repo) = delivered_stop_fixture(tmp.path(), "active");
            if dirty {
                std::fs::write(repo.join("pending.rs"), "undelivered source").unwrap();
            } else {
                env.seed_linked_prs(42, vec![]);
            }
            let mut out = String::new();
            assert_eq!(
                run(
                    &mut env,
                    IssueCommand::MonitorStop {
                        project_root: Some(repo.clone()),
                        number: 42,
                        reason: "operator stop".into(),
                        remove_from_queue: true,
                        claim_id: None,
                        delivery_id: None,
                        window_id: Some("tab::delivered".into()),
                    },
                    &mut out
                )
                .unwrap(),
                0,
                "{out}"
            );
            let response: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(response["status"], "stopped");
            let restored = crate::IssueMonitorState::with_prefs(
                Default::default(),
                crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
                    &repo,
                ))
                .unwrap(),
            );
            assert_eq!(restored.agent_status().needs_human, vec![42]);
        }
    }

    #[test]
    fn issue_7507_delivery_proof_does_not_authorize_a_new_session_incarnation() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let (mut env, repo) = delivered_stop_fixture(tmp.path(), "active");
        let session_path = gwt_core::paths::gwt_sessions_dir().join("delivered-holder.toml");
        let mut session = gwt_agent::Session::load(&session_path).unwrap();
        let proof = monitor_delivered_execution_identity(
            &mut env,
            &repo,
            42,
            Some("delivered-holder"),
            None,
        )
        .unwrap();
        assert!(monitor_delivered_identity_is_current(&proof));
        session
            .execution_binding
            .as_mut()
            .unwrap()
            .capability_generation += 1;
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert!(!monitor_delivered_identity_is_current(&proof));
        assert!(
            monitor_delivered_execution_identity(
                &mut env,
                &repo,
                42,
                Some("delivered-holder"),
                Some(&proof),
            )
            .is_none(),
            "the captured runtime's old authority cannot prove delivery for its replacement"
        );
    }

    #[test]
    fn monitor_requeue_releases_a_stale_completion_hold_instead_of_refusing_not_held() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                merged_issues: vec![42],
                issue_completion_migration_version:
                    crate::issue_monitor::ISSUE_COMPLETION_MIGRATION_VERSION,
                completion_records: vec![crate::issue_monitor::IssueCompletionRecord {
                    issue_number: 42,
                    generation: 7,
                    state: crate::issue_monitor::IssueCompletionState::Completed,
                    issue_updated_at: Some("2026-08-15T00:00:00Z".to_string()),
                    evidence: crate::issue_monitor::IssueCompletionEvidence::LinkedPr,
                    released_reason: None,
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();

        let code = run(
            &mut env,
            IssueCommand::MonitorRequeue {
                project_root: Some(repo),
                number: 42,
                reason: "operator recovery".to_string(),
                force: false,
            },
            &mut out,
        )
        .expect("requeue runs");

        assert_eq!(code, 0);
        let response: serde_json::Value =
            serde_json::from_str(out.trim()).expect("requeue response is JSON");
        assert_eq!(response["status"], "requeued");
        assert_eq!(response["released_hold"], "completion");
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("persisted prefs");
        assert!(persisted.merged_issues.is_empty());
        assert_eq!(persisted.completion_records[0].generation, 8);
        assert_eq!(
            persisted.completion_records[0].state,
            crate::issue_monitor::IssueCompletionState::Reopened
        );
    }

    // -------------------------------------------------------------------
    // SPEC-1942 SC-025 follow-up: issue-family helper tests relocated
    // from cli.rs.
    // -------------------------------------------------------------------

    use crate::cli::test_support::sample_issue_snapshot;
    use crate::cli::LinkedPrSummary;

    #[test]
    fn cache_backed_issue_and_linked_pr_helpers_reuse_cached_data() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let snapshot = sample_issue_snapshot();
        env.client.seed(snapshot.clone());

        let loaded = load_or_refresh_issue(&mut env, snapshot.number, false).expect("load issue");
        assert_eq!(loaded.snapshot.number, snapshot.number);
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);

        let cached = load_or_refresh_issue(&mut env, snapshot.number, false).expect("cached issue");
        assert_eq!(cached.snapshot.title, snapshot.title);
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);

        env.seed_linked_prs(
            42,
            vec![LinkedPrSummary {
                number: 128,
                title: "Enforce coverage".to_string(),
                state: "OPEN".to_string(),
                url: "https://github.com/akiojin/gwt/pull/128".to_string(),
                will_close_target: true,
                merged_at: None,
            }],
        );
        let linked =
            load_or_refresh_linked_prs(&mut env, snapshot.number, false).expect("linked prs");
        assert_eq!(linked.len(), 1);
        assert_eq!(env.linked_pr_calls(), vec![42]);

        env.clear_linked_pr_calls();
        let cached_linked = load_or_refresh_linked_prs(&mut env, snapshot.number, false)
            .expect("cached linked prs");
        assert_eq!(cached_linked.len(), 1);
        assert!(env.linked_pr_calls().is_empty());

        let cache_path = linked_prs_cache_path(temp.path(), snapshot.number);
        std::fs::create_dir_all(cache_path.parent().expect("cache dir")).expect("create cache dir");
        std::fs::write(&cache_path, "{not-json").expect("write invalid json");
        assert!(read_linked_prs_cache(temp.path(), snapshot.number).is_err());
    }

    #[test]
    fn stale_issue_cache_revalidates_and_surfaces_remote_state() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let mut cached = sample_issue_snapshot();
        cached.state = IssueState::Open;
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write cached issue");
        write_issue_validation_receipt(temp.path(), &cached, "2020-01-01T00:00:00Z");

        let mut remote = cached.clone();
        remote.state = IssueState::Closed;
        remote.updated_at = UpdatedAt::new("2026-08-13T01:00:00Z");
        env.client.seed(remote);

        let loaded = load_or_refresh_issue(&mut env, cached.number, false)
            .expect("stale issue should revalidate");

        assert_eq!(loaded.snapshot.state, IssueState::Closed);
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
    }

    #[test]
    fn stale_unchanged_issue_renews_receipt_without_a_second_fetch() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let mut snapshot = sample_issue_snapshot();
        snapshot.body = "cached body must survive NotModified".to_string();
        Cache::new(env.cache_root())
            .write_snapshot(&snapshot)
            .expect("write cached issue");
        write_issue_validation_receipt(temp.path(), &snapshot, "2020-01-01T00:00:00Z");
        let mut remote = snapshot.clone();
        remote.body = "remote body must not transfer on NotModified".to_string();
        env.client.seed(remote);

        let first = load_or_refresh_issue(&mut env, snapshot.number, false)
            .expect("stale issue should revalidate");
        let second = load_or_refresh_issue(&mut env, snapshot.number, false)
            .expect("renewed receipt should be fresh");

        assert_eq!(first.snapshot.body, snapshot.body);
        assert_eq!(second.snapshot.body, snapshot.body);
        assert_eq!(
            Cache::new(env.cache_root())
                .load_entry(snapshot.number)
                .expect("cached issue after NotModified")
                .snapshot
                .body,
            snapshot.body
        );
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
    }

    #[test]
    fn stale_validation_sidecar_conditionally_revalidates_and_renews_generation() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let mut cached = sample_issue_snapshot();
        cached.body = "cached complete body".to_string();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write cached issue");
        let stale_generation =
            write_issue_validation_receipt(temp.path(), &cached, "2020-01-01T00:00:00Z");

        let mut remote = cached.clone();
        remote.body = "remote body must not replace NotModified cache".to_string();
        env.client.seed(remote);

        let loaded = load_or_refresh_issue(&mut env, cached.number, false)
            .expect("stale validation should conditionally revalidate");

        assert_eq!(loaded.snapshot.body, cached.body);
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
        let receipt: serde_json::Value = serde_json::from_slice(
            &fs::read(
                temp.path()
                    .join(cached.number.0.to_string())
                    .join("issue-validation.json"),
            )
            .expect("renewed validation receipt"),
        )
        .expect("parse renewed receipt");
        assert_ne!(receipt["generation"], stale_generation);
    }

    #[test]
    fn stale_issue_comments_refresh_remote_changes() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let cached = sample_issue_snapshot();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write cached issue");
        write_issue_validation_receipt(temp.path(), &cached, "2020-01-01T00:00:00Z");

        let mut remote = cached.clone();
        remote.updated_at = UpdatedAt::new("2026-08-13T02:00:00Z");
        remote.comments = vec![CommentSnapshot {
            id: CommentId(9001),
            body: "fresh remote comment".to_string(),
            updated_at: remote.updated_at.clone(),
        }];
        env.client.seed(remote);

        let mut out = String::new();
        run(
            &mut env,
            IssueCommand::Comments {
                number: cached.number.0,
                refresh: false,
            },
            &mut out,
        )
        .expect("stale comments should revalidate");

        assert!(out.contains("fresh remote comment"));
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
    }

    #[test]
    fn cache_without_validation_sidecar_full_fetches_partial_comments() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let mut partial = sample_issue_snapshot();
        partial.comments.clear();
        Cache::new(env.cache_root())
            .write_snapshot(&partial)
            .expect("write bulk-like partial cache");

        let mut remote = partial.clone();
        remote.comments = vec![CommentSnapshot {
            id: CommentId(9002),
            body: "comment omitted by bulk list snapshot".to_string(),
            updated_at: remote.updated_at.clone(),
        }];
        env.client.seed(remote);

        let loaded = load_or_refresh_issue(&mut env, partial.number, false)
            .expect("unvalidated partial cache should full fetch");

        assert_eq!(loaded.snapshot.comments.len(), 1);
        assert_eq!(
            loaded.snapshot.comments[0].body,
            "comment omitted by bulk list snapshot"
        );
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
    }

    #[test]
    fn stale_linked_pr_cache_refreshes_independently() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let number = IssueNumber(42);
        write_linked_prs_cache(
            temp.path(),
            number,
            &[LinkedPrSummary {
                number: 100,
                title: "cached PR".to_string(),
                state: "OPEN".to_string(),
                url: "https://example.test/100".to_string(),
                will_close_target: false,
                merged_at: None,
            }],
        )
        .expect("write linked PR cache");
        set_modified(&linked_prs_cache_path(temp.path(), number), stale_time());
        env.seed_linked_prs(
            number.0,
            vec![LinkedPrSummary {
                number: 101,
                title: "fresh PR".to_string(),
                state: "MERGED".to_string(),
                url: "https://example.test/101".to_string(),
                will_close_target: true,
                merged_at: None,
            }],
        );

        let linked = load_or_refresh_linked_prs(&mut env, number, false)
            .expect("stale linked PRs should refresh");

        assert_eq!(linked[0].number, 101);
        assert_eq!(env.linked_pr_calls(), vec![42]);
    }

    #[test]
    fn stale_linked_pr_revalidation_error_does_not_return_cached_data() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let number = IssueNumber(42);
        write_linked_prs_cache(
            temp.path(),
            number,
            &[LinkedPrSummary {
                number: 100,
                title: "stale cached PR".to_string(),
                state: "OPEN".to_string(),
                url: "https://example.test/100".to_string(),
                will_close_target: false,
                merged_at: None,
            }],
        )
        .expect("write linked PR cache");
        let receipt = linked_prs_cache_path(temp.path(), number);
        let stale = stale_time();
        set_modified(&receipt, stale);
        env.seed_linked_pr_error(number.0, "linked PR refresh failed");

        let error = load_or_refresh_linked_prs(&mut env, number, false)
            .expect_err("failed linked PR refresh must fail closed");

        assert!(error.to_string().contains("linked PR refresh failed"));
        assert_eq!(env.linked_pr_calls(), vec![42]);
        assert!(!cache_resource_is_fresh(&receipt));
    }

    #[test]
    fn corrupt_linked_pr_cache_is_replaced_from_remote() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let number = IssueNumber(42);
        let receipt = linked_prs_cache_path(temp.path(), number);
        fs::create_dir_all(receipt.parent().expect("cache directory"))
            .expect("create cache directory");
        fs::write(&receipt, "{not-json").expect("write corrupt linked PR cache");
        env.seed_linked_prs(
            number.0,
            vec![LinkedPrSummary {
                number: 101,
                title: "recovered PR".to_string(),
                state: "OPEN".to_string(),
                url: "https://example.test/101".to_string(),
                will_close_target: true,
                merged_at: None,
            }],
        );

        let linked = load_or_refresh_linked_prs(&mut env, number, false)
            .expect("corrupt linked PR cache should refresh");

        assert_eq!(linked[0].number, 101);
        assert_eq!(env.linked_pr_calls(), vec![42]);
        assert_eq!(
            read_linked_prs_cache(temp.path(), number)
                .expect("repaired linked PR cache")
                .expect("linked PR cache should exist")[0]
                .number,
            101
        );
    }

    #[test]
    fn future_dated_issue_receipt_is_revalidated() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let cached = sample_issue_snapshot();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write cached issue");
        write_issue_validation_receipt(temp.path(), &cached, "2999-01-01T00:00:00Z");

        let mut remote = cached.clone();
        remote.title = "future receipt was revalidated".to_string();
        remote.updated_at = UpdatedAt::new("2026-08-13T03:00:00Z");
        env.client.seed(remote);

        let loaded = load_or_refresh_issue(&mut env, cached.number, false)
            .expect("future receipt should revalidate");

        assert_eq!(loaded.snapshot.title, "future receipt was revalidated");
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
    }

    #[test]
    fn stale_issue_revalidation_error_does_not_return_cached_data() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let cached = sample_issue_snapshot();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write cached issue");
        write_issue_validation_receipt(temp.path(), &cached, "2020-01-01T00:00:00Z");

        let error = load_or_refresh_issue(&mut env, cached.number, false)
            .expect_err("failed revalidation must fail closed");

        assert!(error.to_string().contains("not found"));
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
    }

    /// Issue #6877 AC-2: deep-timeline continuations share one page instead
    /// of spending a separate `gh` call per leftover Issue.
    #[test]
    fn issue_6877_linked_pr_bulk_read_packs_continuations_into_one_page() {
        let mut pending = LinkedPrBulkRead::default();
        pending.sync_numbers(&(1..=10).collect::<Vec<_>>(), 5);
        let mut linked = std::collections::BTreeMap::new();
        let mut queries = Vec::new();
        while !pending.is_empty() {
            assert!(queries.len() < 6, "the read must converge");
            if queries.len() == 1 {
                // A later scan queues new first pages between continuations.
                pending.sync_numbers(&(1..=11).collect::<Vec<_>>(), 5);
            }
            pending
                .read_next_with(
                    |query| {
                        queries.push(query.to_owned());
                        let repository: serde_json::Map<_, _> = (1..=11u64)
                            .filter(|number| query.contains(&format!("i{number}: issue(")))
                            .map(|number| {
                                let deep = matches!(number, 1 | 6);
                                let continuation = query.contains(&format!(
                                    "i{number}: issue(number: {number}) {{\n      timelineItems(first: 100, after:"
                                ));
                                let nodes = if deep {
                                    vec![serde_json::json!({
                                        "__typename": "CrossReferencedEvent", "willCloseTarget": true,
                                        "source": {"__typename": "PullRequest",
                                            "number": number * 100 + u64::from(continuation), "state": "OPEN"}
                                    })]
                                } else {
                                    vec![]
                                };
                                (format!("i{number}"), serde_json::json!({"timelineItems": {
                                    "nodes": nodes, "pageInfo": {
                                        "hasNextPage": deep && !continuation,
                                        "endCursor": format!("c{number}")
                                    }
                                }}))
                            })
                            .collect();
                        Ok(serde_json::json!({"data": {"repository": repository}}).to_string())
                    },
                    |number, prs| {
                        linked.insert(number, prs.to_vec());
                    },
                )
                .unwrap();
        }
        assert_eq!(queries.len(), 4, "first pages plus one packed continuation");
        let packed = queries
            .iter()
            .find(|query| query.contains("after:"))
            .unwrap();
        assert!(packed.contains("i1: issue(") && packed.contains("after: \"c1\""));
        assert!(packed.contains("i6: issue(") && packed.contains("after: \"c6\""));
        assert!(
            !packed.contains("i11: issue("),
            "first pages never wait on a continuation"
        );
        assert_eq!(
            queries
                .iter()
                .filter(|query| query.contains("after:"))
                .count(),
            1
        );
        assert_eq!(linked.len(), 11);
        for number in [1u64, 6] {
            assert_eq!(
                linked[&number]
                    .iter()
                    .map(|pr| pr.number)
                    .collect::<Vec<_>>(),
                vec![number * 100, number * 100 + 1]
            );
        }
    }

    #[test]
    fn linked_pr_bulk_read_resumes_one_small_page_per_scan_and_keeps_retry_state() {
        let numbers: Vec<u64> = (1..=80).collect();
        let mut pending = LinkedPrBulkRead::default();
        let mut linked = std::collections::BTreeMap::new();
        let mut queries = Vec::new();
        for turn in 0..19 {
            let missing: Vec<_> = numbers
                .iter()
                .copied()
                .filter(|number| !linked.contains_key(number))
                .collect();
            pending.sync_numbers(&missing, 5);
            let before = queries.len();
            let result = pending.read_next_with(
                    |query| {
                        queries.push(query.to_owned());
                        if turn == 16 {
                            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid cursor"));
                        }
                        let repository: serde_json::Map<_, _> = numbers
                            .iter()
                            .filter(|number| query.contains(&format!("i{number}: issue(")))
                            .map(|number| {
                                let continuation = query.contains("after:");
                                let unfinished = *number == 1 && !continuation;
                                let nodes = if *number == 1 {
                                    vec![serde_json::json!({
                                        "__typename": "CrossReferencedEvent", "willCloseTarget": true,
                                        "source": {"__typename": "PullRequest",
                                            "number": if continuation { 102 } else { 101 }, "state": "OPEN"}
                                    })]
                                } else {
                                    vec![]
                                };
                                (format!("i{number}"), serde_json::json!({"timelineItems": {
                                    "nodes": nodes, "pageInfo": {
                                        "hasNextPage": unfinished, "endCursor": "next"
                                    }
                                }}))
                            })
                            .collect();
                        Ok(serde_json::json!({"data": {"repository": repository}}).to_string())
                    },
                    |number, prs| {
                        linked.insert(number, prs.to_vec());
                    },
                );
            if turn == 16 {
                assert!(result.is_err());
            } else {
                result.unwrap();
            }
            assert_eq!(queries.len() - before, 1, "turn {turn} is one API call");
            assert!(queries.last().unwrap().matches(": issue(").count() <= 5);
            if turn < 18 {
                assert!(!linked.contains_key(&1), "partial history stays unknown");
            }
        }
        assert!(pending.is_empty());
        assert_eq!(linked.len(), 80);
        assert_eq!(
            linked[&1].iter().map(|pr| pr.number).collect::<Vec<_>>(),
            vec![101, 102]
        );
        assert!(queries[15].contains("i80: issue("));
        assert!(queries[16].contains("after: \"next\""));
        assert!(
            !queries[17].contains("after:"),
            "invalid cursor restarts its history"
        );

        pending.sync_numbers(&[81, 82], 5);
        let failed_query = std::cell::RefCell::new(String::new());
        assert!(pending
            .read_next_with(
                |query| {
                    *failed_query.borrow_mut() = query.to_owned();
                    Err(io::Error::other("offline"))
                },
                |_, _| panic!("failure cannot publish new evidence"),
            )
            .is_err());
        assert_eq!(linked.len(), 80, "previous completed histories survive");
        pending.sync_numbers(&[82], 5);
        pending
            .read_next_with(
                |query| {
                    assert!(
                        !query.contains("i81: issue("),
                        "removed candidates are dropped"
                    );
                    assert!(query.contains("i82: issue("));
                    assert!(failed_query.borrow().contains("i82: issue("));
                    Ok(
                        serde_json::json!({"data": {"repository": {"i82": {"timelineItems": {
                            "nodes": [], "pageInfo": {"hasNextPage": false, "endCursor": null}
                        }}}}})
                        .to_string(),
                    )
                },
                |number, prs| {
                    linked.insert(number, prs.to_vec());
                },
            )
            .unwrap();
        assert!(pending.is_empty());
        assert!(linked.contains_key(&82));
    }

    /// SPEC #4093 AC-7: the completion probe reads every candidate's linked
    /// PRs in `ceil(N / LINKED_PR_BULK_CHUNK)` GraphQL calls, never one per
    /// candidate, and each alias is parsed back to its own issue.
    #[test]
    fn linked_prs_are_read_in_bulk_with_a_constant_number_of_calls() {
        let numbers: Vec<u64> = (1..=30).collect();
        let mut queries = Vec::new();
        let linked = fetch_linked_prs_bulk_via_gh_with(&numbers, |query| {
            queries.push(query.to_string());
            let mut repository = serde_json::Map::new();
            for number in 1..=30u64 {
                if !query.contains(&format!("i{number}: issue(number: {number})")) {
                    continue;
                }
                repository.insert(
                    format!("i{number}"),
                    serde_json::json!({"timelineItems": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": [{
                        "__typename": "CrossReferencedEvent",
                        "willCloseTarget": true,
                        "source": {"__typename": "PullRequest", "number": number + 100,
                                   "title": format!("fix #{number}"), "state": "MERGED",
                                   "url": "https://example.test/pull", "body": "", "mergedAt": "2026-09-01T00:00:00Z"}
                    }]}}),
                );
            }
            Ok(serde_json::json!({"data": {"repository": repository}}).to_string())
        })
        .expect("bulk read");
        assert_eq!(
            queries.len(),
            30_usize.div_ceil(LINKED_PR_BULK_CHUNK),
            "calls grow with the chunk count, not with the candidate count"
        );
        assert!(queries[0].contains("rateLimit { cost remaining resetAt nodeCount }"));
        assert!(queries[0].contains("i1: issue(number: 1)"));
        assert!(queries[1].contains("i30: issue(number: 30)"));
        assert_eq!(linked.len(), 30);
        assert_eq!(linked[&7][0].number, 107);
        assert!(linked[&7][0].will_close_target);
        assert_eq!(linked[&30][0].number, 130);
    }

    #[test]
    fn linked_pr_bulk_reads_later_initial_chunks_before_failing_continuations() {
        let numbers: Vec<u64> = (1..=26).collect();
        let mut queries = Vec::new();
        let mut completed = Vec::new();
        let error = fetch_linked_prs_bulk_via_gh_with_observer(
            &numbers,
            |query| {
                queries.push(query.to_string());
                if query.contains("after:") {
                    return Err(io::Error::other("continuation failed"));
                }
                let repository: serde_json::Map<_, _> = numbers
                    .iter()
                    .filter(|number| query.contains(&format!("i{number}: issue(")))
                    .map(|number| {
                        (
                            format!("i{number}"),
                            serde_json::json!({"timelineItems": {
                                "nodes": [], "pageInfo": {
                                    "hasNextPage": *number == 1, "endCursor": "next"
                                }
                            }}),
                        )
                    })
                    .collect();
                Ok(serde_json::json!({"data": {"repository": repository}}).to_string())
            },
            |number, _| completed.push(number),
        )
        .unwrap_err();
        println!(
            "{}",
            serde_json::json!({
                "completed_issue_ids": completed, "queries": queries.len(),
                "continuation_failed": error.to_string() == "continuation failed"
            })
        );
        assert_eq!(error.to_string(), "continuation failed");
        assert!(
            completed.contains(&26),
            "later initial chunks must be observed"
        );
        assert!(!completed.contains(&1), "unfinished timelines stay unknown");
        assert_eq!(completed.len(), 25);
        assert_eq!(queries.len(), 3);
        assert!(queries[1].contains("i26: issue(number: 26)"));
    }

    #[test]
    fn linked_pr_bulk_retains_nodes_across_successful_chunk_interleaving() {
        let numbers: Vec<u64> = (1..=26).collect();
        let event = |number| {
            serde_json::json!({
                "__typename": "CrossReferencedEvent", "willCloseTarget": true,
                "source": {"__typename": "PullRequest", "number": number, "state": "OPEN"}
            })
        };
        let mut queries = Vec::new();
        let mut observed = Vec::new();
        let linked =
            fetch_linked_prs_bulk_via_gh_with_observer(
                &numbers,
                |query| {
                    queries.push(query.to_string());
                    let repository = match queries.len() {
                    1 => (1..=25)
                        .map(|number| {
                            (format!("i{number}"), serde_json::json!({"timelineItems": {
                                "nodes": if number == 1 { vec![event(101)] } else { vec![] },
                                "pageInfo": {"hasNextPage": number == 1, "endCursor": "next"}
                            }}))
                        })
                        .collect::<serde_json::Map<_, _>>()
                        .into(),
                    2 => serde_json::json!({"i26": {"timelineItems": {
                        "nodes": [], "pageInfo": {"hasNextPage": false, "endCursor": null}
                    }}}),
                    3 => serde_json::json!({"i1": {"timelineItems": {
                        "nodes": [event(102)],
                        "pageInfo": {"hasNextPage": false, "endCursor": null}
                    }}}),
                    _ => panic!("unexpected extra query"),
                };
                    Ok(serde_json::json!({"data": {"repository": repository}}).to_string())
                },
                |number, prs| {
                    observed.push((
                        number,
                        prs.iter()
                            .map(|pr| (pr.number, pr.will_close_target))
                            .collect::<Vec<_>>(),
                    ));
                },
            )
            .expect("all initial pages and the continuation succeed");

        assert_eq!(queries.len(), 3);
        assert!(queries[0].contains("i1: issue(number: 1)"));
        assert!(queries[0].contains("i25: issue(number: 25)"));
        assert!(!queries[0].contains("i26: issue("));
        assert!(queries[1].contains("i26: issue(number: 26)"));
        assert!(!queries[1].contains("i1: issue("));
        assert!(!queries[1].contains("after:"));
        assert!(queries[2].contains("i1: issue(number: 1)"));
        assert!(queries[2].contains("after: \"next\""));
        assert!(!queries[2].contains("i26: issue("));
        assert_eq!(
            observed
                .iter()
                .map(|(number, _)| *number)
                .collect::<Vec<_>>(),
            (2..=26).chain([1]).collect::<Vec<_>>()
        );
        assert_eq!(observed.last().unwrap().1, vec![(101, true), (102, true)]);
        assert_eq!(linked.len(), 26);
        for (number, prs) in &observed {
            let returned: Vec<_> = linked[number]
                .iter()
                .map(|pr| (pr.number, pr.will_close_target))
                .collect();
            assert_eq!(&returned, prs);
            if *number != 1 {
                assert!(prs.is_empty());
            }
        }
    }

    #[test]
    fn issue_4157_linked_pr_bulk_read_follows_only_incomplete_timelines() {
        let event = |number, closing| {
            serde_json::json!({
                "__typename": "CrossReferencedEvent", "willCloseTarget": closing,
                "source": {"__typename": "PullRequest", "number": number, "state": "OPEN"}
            })
        };
        let cursor = "next\"page\\42";
        let mut queries = Vec::new();
        let linked = fetch_linked_prs_bulk_via_gh_with(&[42, 43], |query| {
            queries.push(query.to_string());
            assert!(query.contains("pageInfo { hasNextPage endCursor }"));
            let repository = if queries.len() == 1 {
                let mut first = event(7, false);
                first["source"]["title"] = serde_json::json!("first title");
                first["source"]["url"] = serde_json::json!("first URL");
                let mut empty_merge = event(8, true);
                empty_merge["source"]["mergedAt"] = serde_json::json!("");
                serde_json::json!({
                    "i42": {"timelineItems": {"nodes": [first, empty_merge],
                        "pageInfo": {"hasNextPage": true, "endCursor": cursor}}},
                    "i43": {"timelineItems": {"nodes": [],
                        "pageInfo": {"hasNextPage": false, "endCursor": null}}}
                })
            } else {
                assert_eq!(queries.len(), 2);
                assert!(query.contains("i42: issue(number: 42)"));
                assert!(!query.contains("i43: issue(number: 43)"));
                assert!(query.contains(&format!(
                    "after: {}",
                    serde_json::to_string(cursor).unwrap()
                )));
                let mut later = event(7, false);
                later["source"]["body"] = serde_json::json!("Fixes #42");
                later["source"]["title"] = serde_json::json!("later title");
                later["source"]["url"] = serde_json::json!("later URL");
                later["source"]["state"] = serde_json::json!("MERGED");
                later["source"]["mergedAt"] = serde_json::json!("2026-11-04T00:00:00Z");
                let mut later_merge = event(8, true);
                later_merge["source"]["mergedAt"] = serde_json::json!("2026-11-04T00:00:00Z");
                serde_json::json!({"i42": {"timelineItems": {
                    "nodes": [later, later_merge],
                    "pageInfo": {"hasNextPage": false, "endCursor": null}
                }}})
            };
            Ok(serde_json::json!({"data": {"repository": repository}}).to_string())
        })
        .unwrap();
        assert_eq!(queries.len(), 2);
        assert_eq!(
            linked[&42].iter().map(|pr| pr.number).collect::<Vec<_>>(),
            vec![7, 8]
        );
        assert!(linked[&42].iter().all(|pr| pr.will_close_target));
        assert_eq!(linked[&42][0].title, "first title");
        assert_eq!(linked[&42][0].url, "first URL");
        assert_eq!(linked[&42][0].state, "OPEN");
        assert_eq!(
            linked[&42][0].merged_at.as_deref(),
            Some("2026-11-04T00:00:00Z")
        );
        assert_eq!(linked[&42][1].merged_at.as_deref(), Some(""));
        assert!(linked[&43].is_empty());

        for cursor in [serde_json::Value::Null, serde_json::json!("unchanged")] {
            let mut calls = 0;
            assert!(
                fetch_linked_prs_bulk_via_gh_with(&[42], |_| {
                    calls += 1;
                    assert!(calls <= 2, "a repeated cursor must not loop");
                    Ok(
                        serde_json::json!({"data":{"repository":{"i42":{"timelineItems":{
                            "nodes":[], "pageInfo":{"hasNextPage":true,"endCursor":cursor}
                        }}}}})
                        .to_string(),
                    )
                })
                .is_err(),
                "an incomplete timeline cannot prove absence"
            );
        }
    }

    /// SPEC #4093 AC-10: `issue.view refresh:true` inside a persisted GitHub
    /// refusal window answers from the cache instead of spending GraphQL.
    #[test]
    fn explicit_issue_refresh_answers_from_cache_inside_a_refusal_window() {
        let temp = TempDir::new().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let cached = sample_issue_snapshot();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write cached issue");
        let mut remote = cached.clone();
        remote.title = "explicitly refreshed".to_string();
        remote.updated_at = UpdatedAt::new("2026-08-13T04:00:00Z");
        env.client.seed(remote);
        let now = gwt_core::timestamp::UtcTimestamp::now();
        gwt_core::github_budget::BudgetLedger::global().record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: (now + time::Duration::seconds(300)),
            },
            now,
        );

        let loaded = load_or_refresh_issue(&mut env, cached.number, true)
            .expect("the cached snapshot answers");

        assert_eq!(loaded.snapshot.title, cached.title);
        assert!(
            env.client.call_log().is_empty(),
            "no live read inside the window: {:?}",
            env.client.call_log()
        );
    }

    #[test]
    fn explicit_issue_refresh_bypasses_a_fresh_receipt() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let cached = sample_issue_snapshot();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write cached issue");

        let mut remote = cached.clone();
        remote.title = "explicitly refreshed".to_string();
        remote.updated_at = UpdatedAt::new("2026-08-13T04:00:00Z");
        env.client.seed(remote);

        let loaded = load_or_refresh_issue(&mut env, cached.number, true)
            .expect("explicit refresh should fetch");

        assert_eq!(loaded.snapshot.title, "explicitly refreshed");
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);
    }

    #[test]
    fn explicit_issue_refresh_rebuilds_issue_index_when_cache_source_changes() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let mut old = sample_issue_snapshot();
        old.state = IssueState::Open;
        gwt_github::Cache::new(env.cache_root())
            .write_snapshot(&old)
            .expect("write old cache");

        let mut updated = old.clone();
        updated.state = IssueState::Closed;
        env.client.seed(updated.clone());

        let mut rebuild_calls = Vec::new();
        crate::issue_cache::take_issue_source_fingerprint_scans();
        let entry = refresh_issue_cache_with_index_rebuild(&mut env, updated.number, |repo_path| {
            rebuild_calls.push(repo_path.to_path_buf());
            Ok(())
        })
        .expect("refresh with rebuild");

        assert_eq!(entry.snapshot.state, IssueState::Closed);
        assert_eq!(rebuild_calls, vec![env.repo_path().to_path_buf()]);
        assert_eq!(crate::issue_cache::take_issue_source_fingerprint_scans(), 2);
    }

    /// Issue #4087 AC-3: the cache write and its validation receipt do not
    /// depend on the index rebuild. A runner failure (deadline kill, exit 143)
    /// is recorded for the PM as `cache_refresh_failure`, the entry is served,
    /// and the next read is a warm hit instead of another fetch plus rebuild.
    #[test]
    fn index_rebuild_failure_publishes_receipt_and_records_the_failure() {
        super::super::operation_warnings::take();
        let temp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let mut cached = sample_issue_snapshot();
        cached.title = "old cache".to_string();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write old cache");

        let mut remote = cached.clone();
        remote.title = "remote snapshot".to_string();
        remote.updated_at = UpdatedAt::new("2026-08-13T05:00:00Z");
        env.client.seed(remote.clone());

        let mut rebuild_calls = 0;
        crate::issue_cache::take_issue_source_fingerprint_scans();
        let first =
            load_or_refresh_issue_with_index_rebuild(&mut env, remote.number, false, |_| {
                rebuild_calls += 1;
                Err("injected rebuild failure".to_string())
            })
            .expect("an index rebuild failure must not fail the cache write");
        assert_eq!(
            crate::issue_cache::take_issue_source_fingerprint_scans(),
            0,
            "an unconditional rebuild does not need a full cache comparison"
        );
        assert_eq!(first.snapshot.title, remote.title);
        assert!(
            Cache::new(env.cache_root())
                .validation_receipt_path(remote.number)
                .exists(),
            "the receipt is published regardless of the index outcome"
        );

        let second =
            load_or_refresh_issue_with_index_rebuild(&mut env, remote.number, false, |_| {
                rebuild_calls += 1;
                Ok(())
            })
            .expect("validated cache should be a warm hit");
        assert_eq!(second.snapshot.title, remote.title);
        assert_eq!(
            rebuild_calls, 1,
            "the index is not retried through the cache read"
        );
        assert_eq!(env.client.call_log(), vec!["fetch:#42".to_string()]);

        let rows = gwt_core::error_ledger::list_since(None).expect("read ledger");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0].kind,
            gwt_core::error_ledger::ErrorKind::CacheRefreshFailure
        );
        assert!(
            rows[0]
                .message
                .contains("rebuild issue index: injected rebuild failure"),
            "{}",
            rows[0].message
        );
        assert_eq!(rows[0].target.issue, Some(42));
        let warnings = super::super::operation_warnings::take();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "issue_cache_index_refresh_failed");
        assert!(warnings[0].message.contains("injected rebuild failure"));
    }

    #[test]
    fn final_validated_read_rejects_a_different_fresh_generation() {
        let temp = TempDir::new().unwrap();
        let cache = Cache::new(temp.path().to_path_buf());
        let snapshot = sample_issue_snapshot();
        assert!(cache
            .write_snapshot_with_receipt(&snapshot)
            .unwrap()
            .renewed());
        let generation = cache.current_generation(snapshot.number).unwrap();
        assert!(cache
            .write_snapshot_with_receipt(&snapshot)
            .unwrap()
            .renewed());

        let error = load_fresh_validated_entry(&cache, snapshot.number, generation.as_ref())
            .expect_err("a new validated generation must be revalidated by this reader");

        assert!(matches!(error, SpecOpsError::CacheConflict(_)), "{error}");
    }

    #[test]
    fn authoritative_refresh_revalidates_a_concurrent_fresh_snapshot() {
        let temp = TempDir::new().unwrap();
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let old = sample_issue_snapshot();
        let mut remote = old.clone();
        remote.state = IssueState::Closed;
        remote.updated_at = UpdatedAt::new("2026-10-22T00:00:00Z");
        env.client.seed(remote.clone());
        let cache_root = env.cache_root();
        env.client.after_next_fetch(move || {
            // Another targeted reader fetched before the mutation, but only
            // publishes its snapshot and fresh receipt during our readback.
            let cache = Cache::new(cache_root);
            cache.write_snapshot(&old).unwrap();
            assert!(cache
                .renew_validation_receipt_if_current(&old)
                .unwrap()
                .renewed());
        });

        let entry = refresh_issue_cache_with_index_rebuild(&mut env, remote.number, |_| Ok(()))
            .expect("authoritative retry must fetch the post-mutation state");

        assert_eq!(entry.snapshot.state, IssueState::Closed);
        assert_eq!(entry.snapshot.updated_at, remote.updated_at);
        assert_eq!(env.client.call_log(), vec!["fetch:#42", "fetch:#42"]);
    }

    #[test]
    fn issue_view_recovers_from_full_refresh_during_fetch() {
        let temp = TempDir::new().unwrap();
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let old = sample_issue_snapshot();
        env.client.seed(old.clone());
        let mut updated = old.clone();
        updated.title = "full refresh generation".into();
        updated.updated_at = UpdatedAt::new("2026-10-22T00:00:00Z");
        let writer = env.client.clone();
        let cache_root = env.cache_root();
        env.client.after_next_fetch(move || {
            std::thread::spawn(move || {
                let cache = Cache::new(cache_root);
                let generation = cache.current_generation(updated.number).unwrap();
                cache
                    .write_snapshot_if_generation(&updated, generation.as_ref())
                    .unwrap()
                    .unwrap();
                writer.seed(updated);
            })
            .join()
            .unwrap();
        });

        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::View {
                    number: old.number.0,
                    refresh: false
                },
                &mut out
            )
            .expect("a full refresh must not refuse the targeted read"),
            0
        );
        assert!(out.contains("full refresh generation"), "{out}");
        assert_eq!(env.client.call_log(), vec!["fetch:#42", "fetch:#42"]);
    }

    #[test]
    fn issue_comments_recovers_from_full_refresh_after_not_modified() {
        let temp = TempDir::new().unwrap();
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let old = sample_issue_snapshot();
        let cache = Cache::new(env.cache_root());
        cache.write_snapshot(&old).unwrap();
        write_issue_validation_receipt(temp.path(), &old, "2020-01-01T00:00:00Z");
        env.client.seed(old.clone());
        let mut updated = old.clone();
        updated.comments[0].body = "new comments from full refresh".into();
        let writer = env.client.clone();
        let cache_root = env.cache_root();
        env.client.after_next_fetch(move || {
            std::thread::spawn(move || {
                // Bulk list publication omits comments and carries no receipt.
                // Even with the same updated_at, recovery needs a full fetch.
                let mut listed = updated.clone();
                listed.comments.clear();
                let cache = Cache::new(cache_root);
                let generation = cache.current_generation(listed.number).unwrap();
                cache
                    .write_snapshot_if_generation(&listed, generation.as_ref())
                    .unwrap()
                    .unwrap();
                writer.seed(updated);
            })
            .join()
            .unwrap();
        });

        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                IssueCommand::Comments {
                    number: old.number.0,
                    refresh: false
                },
                &mut out
            )
            .expect("NotModified for the old generation must be retried"),
            0
        );
        assert!(out.contains("new comments from full refresh"), "{out}");
        assert_eq!(env.client.call_log(), vec!["fetch:#42", "fetch:#42"]);
    }

    #[test]
    fn repeated_generation_changes_return_cache_conflict() {
        let temp = TempDir::new().unwrap();
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let remote = sample_issue_snapshot();
        env.client.seed(remote.clone());
        let cache_root = env.cache_root();
        let concurrent = remote.clone();
        let error =
            load_or_refresh_issue_with_index_rebuild(&mut env, remote.number, false, move |_| {
                Cache::new(cache_root.clone())
                    .write_snapshot(&concurrent)
                    .map_err(|error| error.to_string())
            })
            .expect_err("continuous contention must fail closed after bounded retries");
        assert!(
            error.to_string().starts_with("issue #42 cache conflict:"),
            "{error}"
        );
        assert_eq!(env.client.call_log().len(), 3, "retry count is bounded");
    }

    #[test]
    fn generation_change_during_rebuild_retries_receipt_publication() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let cached = sample_issue_snapshot();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write old cache");
        let mut remote = cached.clone();
        remote.title = "remote snapshot".to_string();
        remote.updated_at = UpdatedAt::new("2026-08-13T06:00:00Z");
        env.client.seed(remote.clone());
        let cache_root = env.cache_root();
        let mut concurrent = remote.clone();
        concurrent.title = "concurrent writer wins".to_string();
        let writer = env.client.clone();
        let mut replaced = false;

        let entry =
            load_or_refresh_issue_with_index_rebuild(&mut env, remote.number, false, move |_| {
                if !replaced {
                    Cache::new(cache_root.clone())
                        .write_snapshot(&concurrent)
                        .map_err(|error| error.to_string())?;
                    writer.seed(concurrent.clone());
                    replaced = true;
                }
                Ok(())
            })
            .expect("changed generation must be read and validated again");

        assert_eq!(entry.snapshot.title, "concurrent writer wins");
        let cache = Cache::new(env.cache_root());
        assert_eq!(
            cache
                .load_entry(remote.number)
                .expect("concurrent cache")
                .snapshot
                .title,
            "concurrent writer wins"
        );
        assert!(cache.validation_receipt_path(remote.number).exists());
    }

    #[test]
    fn identical_snapshot_aba_during_rebuild_revalidates_new_generation() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let cached = sample_issue_snapshot();
        Cache::new(env.cache_root())
            .write_snapshot(&cached)
            .expect("write old cache");
        let mut remote = cached.clone();
        remote.title = "same bytes after concurrent commit".to_string();
        remote.updated_at = UpdatedAt::new("2026-08-13T07:00:00Z");
        env.client.seed(remote.clone());
        let cache_root = env.cache_root();
        let concurrent = remote.clone();
        let mut replaced = false;

        let entry =
            load_or_refresh_issue_with_index_rebuild(&mut env, remote.number, false, move |_| {
                if !replaced {
                    Cache::new(cache_root.clone())
                        .write_snapshot(&concurrent)
                        .map_err(|error| error.to_string())?;
                    replaced = true;
                }
                Ok(())
            })
            .expect("ABA must be detected and the new generation revalidated");

        assert_eq!(entry.snapshot.title, remote.title);
        assert_eq!(env.client.call_log(), vec!["fetch:#42", "fetch:#42"]);
        let cache = Cache::new(env.cache_root());
        let persisted = cache.load_entry(remote.number).unwrap().snapshot;
        assert_eq!(persisted.title, remote.title);
        assert_eq!(persisted.body, remote.body);
        assert_eq!(persisted.updated_at, remote.updated_at);
        assert_eq!(persisted.comments[0].body, remote.comments[0].body);
        assert!(cache.validation_receipt_path(remote.number).exists());
    }

    /// Issue #4436 AC-4: a refusal that no retry can resolve must not be
    /// reported as a concurrent cache writer.
    ///
    /// Here the generation the read committed is still the persisted one — the
    /// cache demonstrably did not change — but `body.md` no longer round-trips
    /// to the validated snapshot. The old wording told the operator the cache
    /// had changed and to retry, which is how five identical `issue.edit`
    /// refusals arrived while `meta.json` never moved.
    #[test]
    fn a_stable_cache_is_never_reported_as_a_concurrent_writer() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let remote = sample_issue_snapshot();
        env.client.seed(remote.clone());
        let cache_root = env.cache_root();
        let generation_before = Cache::new(cache_root.clone()).current_generation(remote.number);

        let error =
            load_or_refresh_issue_with_index_rebuild(&mut env, remote.number, false, move |_| {
                // A half-written sibling: the body changes, the generation in
                // meta.json does not.
                fs::write(cache_root.join("42/body.md"), "partial writer body")
                    .map_err(|error| error.to_string())
            })
            .expect_err("a snapshot that does not round-trip must refuse");

        let message = error.to_string();
        assert!(
            !message.contains("cache changed"),
            "a stable generation must not be reported as a concurrent writer: {message}"
        );
        assert!(
            message.contains("does not match the validated snapshot"),
            "the refusal must name what actually happened: {message}"
        );
        assert!(
            !message.contains("retry the operation"),
            "a permanent refusal must not advise a retry: {message}"
        );
        assert!(generation_before.is_ok());
    }

    /// Issue #4392: a body that quotes a gwt-spec header with an unparseable
    /// sections index (the #4390 shape) used to fail every refresh with
    /// `cache changed before validation receipt publication`, because the
    /// receipt renewal could not reload the entry it had just written.
    #[test]
    fn malformed_spec_header_in_body_still_publishes_receipt() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let mut remote = sample_issue_snapshot();
        remote.labels = vec!["bug".to_string()];
        remote.body = "Quoted header:\n\n```\n  <!-- gwt-spec id=4388 version=1 -->\n  \
                       <!-- sections: {} -->\n```\n"
            .to_string();
        env.client.seed(remote.clone());

        let entry =
            load_or_refresh_issue_with_index_rebuild(&mut env, remote.number, false, |_| Ok(()))
                .expect("a malformed quoted header must not refuse the read");

        assert_eq!(entry.snapshot.body, remote.body);
        assert!(entry.spec_parse_error.is_some());
        assert!(Cache::new(env.cache_root())
            .validation_receipt_path(remote.number)
            .exists());
    }

    /// Issue #4392 AC-2 / AC-5: a cache entry with no validation receipt is
    /// the state every `write_snapshot` leaves behind, so a read must serve it
    /// rather than refuse. This is the case the PM could not get past on
    /// #4388 / #4390.
    #[test]
    fn issue_view_succeeds_when_the_validation_receipt_is_absent() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let remote = sample_issue_snapshot();
        env.client.seed(remote.clone());
        let cache = Cache::new(env.cache_root());
        cache.write_snapshot(&remote).expect("seed cache");
        assert!(
            !cache.validation_receipt_path(remote.number).exists(),
            "the fixture must start from a receipt-less entry"
        );

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::View {
                number: remote.number.0,
                refresh: false,
            },
            &mut out,
        )
        .expect("a missing receipt must not refuse the read");

        assert_eq!(code, 0);
        assert!(out.contains(&remote.title), "out = {out}");
    }

    /// Issue #4392 AC-3 / AC-5: `issue.cache.repair` regenerates the receipt.
    /// Before this existed the only writer of a receipt was the read path, and
    /// `issue.spec.repair` actively deleted one, so an entry the read path
    /// refused had no recovery at all.
    #[test]
    fn issue_cache_repair_regenerates_a_missing_validation_receipt() {
        let temp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(temp.path().to_path_buf());
        let remote = sample_issue_snapshot();
        env.client.seed(remote.clone());
        let cache = Cache::new(env.cache_root());
        cache.write_snapshot(&remote).expect("seed cache");
        assert!(!cache.validation_receipt_path(remote.number).exists());

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::CacheRepair {
                number: remote.number.0,
            },
            &mut out,
        )
        .expect("repair must republish the receipt");

        assert_eq!(code, 0);
        assert!(
            cache.validation_receipt_path(remote.number).exists(),
            "out = {out}"
        );
        assert!(
            matches!(
                cache
                    .load_validated_entry(remote.number, crate::issue_cache::ISSUE_CACHE_TTL)
                    .expect("load validated entry"),
                ValidatedCacheEntry::Fresh(_)
            ),
            "the repaired entry must read back as fresh"
        );
        assert!(
            out.contains("repaired issue cache for Issue #42"),
            "out = {out}"
        );
    }

    /// Issue #4392 AC-1: creation publishes the receipt, so the Issue is
    /// readable from the moment it exists.
    #[test]
    fn issue_create_publishes_the_validation_receipt() {
        let tmp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::CreateBody {
                owner_check: None,
                theme_check: None,
                title: "docs: typo".to_string(),
                body: "free text".to_string(),
                labels: vec!["documentation".to_string()],
            },
            &mut out,
        )
        .expect("create succeeds");

        assert_eq!(code, 0);
        assert!(!out.contains("warning:"), "out = {out}");
        let number = env
            .client
            .call_log()
            .iter()
            .find_map(|call| call.strip_prefix("create_issue:#").map(str::to_string))
            .expect("created issue number")
            .parse::<u64>()
            .expect("numeric issue number");
        assert!(Cache::new(env.cache_root())
            .validation_receipt_path(IssueNumber(number))
            .exists());
    }

    #[test]
    fn issue_create_from_registered_pm_refuses_missing_owner_evidence_before_mutation() {
        use gwt_core::test_support::ScopedEnvOverride;

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&repo),
            crate::pm_registry::PmRegistration {
                session_id: "registration-pm".into(),
                agent_id: "codex".into(),
                worktree_path: repo.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "registration-pm");
        let mut env = crate::cli::TestEnv::new(repo);
        let continued_repo = env.repo_path().to_path_buf();
        gwt_core::project_execution_policy::choose(
            &continued_repo,
            &gwt_core::project_execution_policy::ChoiceRequest {
                operation_id: uuid::Uuid::new_v4().to_string(),
                expected_revision: 0,
                generation: 1,
                choice: gwt_core::project_execution_policy::Choice::Continue,
                consent_source_id: "explicit-test-choice".into(),
                actor: "human".into(),
                authorized_work_lineage: vec!["issue:3431".into()],
            },
        )
        .unwrap();
        let error = run(
            &mut env,
            IssueCommand::CreateBody {
                owner_check: None,
                theme_check: None,
                title: "fix: missing registration evidence".into(),
                body: "body".into(),
                labels: Vec::new(),
            },
            &mut String::new(),
        )
        .expect_err("PM registration must fail closed without owner_check");
        let error = error.to_string();
        for recovery_field in ["owner_check", "owner_spec", "search_queries", "reason"] {
            assert!(
                error.contains(recovery_field),
                "missing recovery field: {error}"
            );
        }
        assert!(
            env.client.call_log().is_empty(),
            "refusal must precede remote mutation"
        );
        for owner_check in [
            serde_json::json!({"owner_spec": null, "search_queries": ["PM current state"]}),
            serde_json::json!({"owner_spec": 3431, "reason": "Independently deliverable current-state child"}),
        ] {
            env.stdin = serde_json::json!({
                "schema_version": 1,
                "operation": "issue.create",
                "params": {
                    "title": format!("fix: checked ownership {}", owner_check["owner_spec"]),
                    "body": "body", "owner_check": owner_check,
                    "theme_check": {"theme": null, "reason": "Upkeep of the registration itself"},
                },
            })
            .to_string();
            assert_eq!(super::super::json_envelope::dispatch(&mut env, "gwtd"), 0);
        }
        assert_eq!(
            env.client
                .call_log()
                .iter()
                .filter(|call| call.starts_with("create_issue:"))
                .count(),
            2
        );
        let created: Vec<u64> = env
            .client
            .call_log()
            .iter()
            .filter_map(|call| call.strip_prefix("create_issue:#")?.parse().ok())
            .collect();
        assert_eq!(created.len(), 2);
        assert!(
            crate::project_execution_policy::admission(
                &continued_repo,
                &[format!("issue:{}", created[0])]
            )
            .is_err(),
            "an unrelated Issue is not a continued child"
        );
        assert!(
            crate::project_execution_policy::admission(
                &continued_repo,
                &[format!("issue:{}", created[1])]
            )
            .is_ok(),
            "typed PM child of the admitted parent remains runnable"
        );
    }

    /// SPEC gui/theme-management AC-010 and AC-012.
    #[test]
    fn a_pm_registration_lands_under_its_theme_and_a_repeat_finishes_it() {
        use gwt_core::test_support::ScopedEnvOverride;

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&repo),
            crate::pm_registry::PmRegistration {
                session_id: "registration-pm".into(),
                agent_id: "codex".into(),
                worktree_path: repo.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "registration-pm");
        let mut env = crate::cli::TestEnv::new(repo);
        let labels = [gwt_github::client::THEME_LABEL.to_string()];
        let theme = env
            .client
            .create_issue("Theme", "purpose", &labels)
            .unwrap();
        let theme = theme.number.0;
        let under_theme = |env: &crate::cli::TestEnv| -> Vec<u64> {
            env.client
                .list_themes()
                .unwrap()
                .themes
                .iter()
                .flat_map(|theme| theme.sub_issues.iter().map(|issue| issue.number.0))
                .collect()
        };
        let created = |env: &crate::cli::TestEnv| {
            env.client
                .call_log()
                .iter()
                .filter(|call| call.starts_with("create_issue:"))
                .count()
        };
        let register = |title: &str, theme_check: serde_json::Value| IssueCommand::CreateBody {
            title: title.into(),
            body: "- [ ] AC-1: it works".into(),
            labels: Vec::new(),
            owner_check: serde_json::from_value(
                serde_json::json!({"owner_spec": null, "search_queries": ["log search"]}),
            )
            .unwrap(),
            theme_check: serde_json::from_value(theme_check).unwrap(),
        };
        let in_theme = || serde_json::json!({ "theme": theme });

        // No decision, and a number that is no theme: nothing is written.
        for refused in [serde_json::Value::Null, serde_json::json!({"theme": 99})] {
            assert!(run(&mut env, register("Work", refused), &mut String::new()).is_err());
        }
        assert_eq!(created(&env), 1);

        let mut out = String::new();
        assert_eq!(
            run(&mut env, register("Work", in_theme()), &mut out).unwrap(),
            0
        );
        assert!(out.contains(&format!("under theme #{theme}")), "{out}");
        assert_eq!(under_theme(&env), vec![2]);

        // The link fails after the Issue exists: the Issue is named, and the
        // same registration finishes the job without a second Issue.
        env.client
            .fail_next_sub_issue_write(ApiError::Network("down".into()));
        let mut out = String::new();
        assert_eq!(
            run(&mut env, register("More", in_theme()), &mut out).unwrap(),
            1
        );
        assert!(
            out.contains("Issue #3 exists") && out.contains("pm.theme.link"),
            "{out}"
        );
        let mut out = String::new();
        assert_eq!(
            run(&mut env, register("More", in_theme()), &mut out).unwrap(),
            0
        );
        assert!(out.contains("no second Issue was created"), "{out}");
        assert_eq!(under_theme(&env), vec![2, 3]);

        // The reply to the create itself is lost.
        env.client
            .fail_next_create_issue_reply(ApiError::Network("reset".into()));
        assert!(run(&mut env, register("Last", in_theme()), &mut String::new()).is_err());
        assert_eq!(
            run(&mut env, register("Last", in_theme()), &mut String::new()).unwrap(),
            0
        );
        assert_eq!(under_theme(&env), vec![2, 3, 4]);
        assert_eq!(created(&env), 4);

        // A SPEC Issue goes under its theme too, and is never doubled.
        let spec = || IssueCommand::SpecCreateBody {
            title: "SPEC: Search".into(),
            body: "# Search\n".into(),
            labels: Vec::new(),
            theme_check: serde_json::from_value(in_theme()).unwrap(),
        };
        assert_eq!(run(&mut env, spec(), &mut String::new()).unwrap(), 0);
        assert_eq!(under_theme(&env), vec![2, 3, 4, 5]);
        let refusal = run(&mut env, spec(), &mut String::new()).unwrap_err();
        assert!(refusal.to_string().contains("#5"), "{refusal}");

        // An existing Issue outside the themes is put there, moved, taken out.
        let stray = register(
            "Stray",
            serde_json::json!({"theme": null, "reason": "A defect"}),
        );
        run(&mut env, stray, &mut String::new()).unwrap();
        assert_eq!(under_theme(&env), vec![2, 3, 4, 5]);
        for (operation, changed) in [
            ("pm.theme.link", true),
            ("pm.theme.link", false),
            ("pm.theme.unlink", true),
        ] {
            env.stdin = serde_json::json!({"schema_version": 1, "operation": operation,
                "params": {"theme": theme, "issue": 6}})
            .to_string();
            env.stdout.clear();
            assert_eq!(super::super::json_envelope::dispatch(&mut env, "gwtd"), 0);
            let reply = String::from_utf8_lossy(&env.stdout).into_owned();
            assert!(
                reply.contains(&format!("changed\\\":{changed}"))
                    || reply.contains(&format!("\"changed\":{changed}")),
                "{reply}"
            );
        }

        // Another seat neither chooses a theme nor moves an Issue.
        let _other = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "seat");
        let before = created(&env);
        assert!(run(&mut env, register("Seat", in_theme()), &mut String::new()).is_err());
        assert_eq!(created(&env), before);
        let link = crate::cli::pm::PmCommand::ThemeLink {
            theme,
            issue: 6,
            from: None,
        };
        assert!(crate::cli::pm::run(&mut env, link, &mut String::new()).is_err());
        assert_eq!(under_theme(&env), vec![2, 3, 4, 5]);
    }

    /// Issue #4392 AC-1 / AC-5: when the receipt cannot be published the
    /// operation must not report success. The created Issue number and the
    /// repair operation stay in the output so the caller never answers a
    /// refusal by creating the Issue a second time.
    #[test]
    fn issue_create_refuses_success_when_the_receipt_cannot_be_published() {
        let snapshot = sample_issue_snapshot();
        let mut out = String::new();
        let code = finish_issue_create(
            &snapshot,
            ValidationReceiptRenewal::GenerationMissing,
            false,
            &mut out,
        );

        assert_eq!(code, 1, "a receipt-less create must not report success");
        assert!(out.contains("created issue #42"), "out = {out}");
        assert!(out.contains("warning:"), "out = {out}");
        assert!(out.contains("issue.cache.repair"), "out = {out}");

        let mut published = String::new();
        assert_eq!(
            finish_issue_create(
                &snapshot,
                ValidationReceiptRenewal::Renewed,
                false,
                &mut published
            ),
            0
        );
        assert!(!published.contains("warning:"), "out = {published}");
    }

    #[test]
    fn issue_8630_registration_ignores_the_retired_label() {
        let tmp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let mut out = String::new();
        let result = run(
            &mut env,
            IssueCommand::CreateBody {
                owner_check: None,
                theme_check: None,
                title: "fix: something".to_string(),
                body: "## 成功基準\n- [ ] AC-1: hidden under the wrong heading\n".to_string(),
                labels: vec!["auto-merge".to_string()],
            },
            &mut out,
        )
        .expect("registration is separate from unattended admission");
        assert_eq!(result, 0);
    }

    #[test]
    fn issue_create_with_auto_merge_accepts_classifier_readable_block() {
        let tmp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::CreateBody {
                owner_check: None,
                theme_check: None,
                title: "fix: something".to_string(),
                body: "## 受け入れ基準\n- [ ] AC-1: cargo test is GREEN\n".to_string(),
                labels: vec!["Auto-Merge".to_string()],
            },
            &mut out,
        )
        .expect("well-formed AC block is accepted");
        assert_eq!(code, 0);
        assert!(out.contains("created issue #"), "out = {out}");
    }

    #[test]
    fn issue_create_without_auto_merge_does_not_require_acceptance_block() {
        let tmp = TempDir::new().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::CreateBody {
                owner_check: None,
                theme_check: None,
                title: "docs: typo".to_string(),
                body: "free text, no criteria".to_string(),
                labels: vec!["documentation".to_string()],
            },
            &mut out,
        )
        .expect("plain issues keep today's behaviour");
        assert_eq!(code, 0);
    }

    /// Issue #3923 AC-5: the PM switches the saved profile's agent from the
    /// CLI; without a saved profile the switch is refused before anything is
    /// published or written.
    #[test]
    fn config_set_launch_agent_switches_the_saved_profile_or_refuses_without_one() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let mut env = crate::cli::TestEnv::new(repo.clone());

        let mut out = String::new();
        assert!(run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: Some(repo.clone()),
                enabled: None,
                autonomous_mode: None,
                max_active: None,
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: Some("claude".to_string()),
                update_drain: None,
            },
            &mut out,
        )
        .is_err());
        assert!(!prefs_path.exists(), "a refused switch writes nothing");

        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                launch_profile: Some(crate::IssueMonitorLaunchProfile {
                    agent_member_id: None,
                    agent_id: "codex".to_string(),
                    model: Some("gpt-5.5".to_string()),
                    reasoning: Some("high".to_string()),
                    version: None,
                    session_mode: Default::default(),
                    skip_permissions: true,
                    fast_mode: false,
                    codex_speed: gwt_agent::CodexSpeed::Off,
                    runtime_inherit: false,
                    runtime_target: Default::default(),
                    docker_service: None,
                    docker_lifecycle_intent: Default::default(),
                    windows_shell: None,
                    prefer_for: Vec::new(),
                }),
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorConfigSet {
                expected_config_token: None,
                allowed_labels: None,
                project_root: Some(repo),
                enabled: None,
                autonomous_mode: None,
                max_active: None,
                max_active_auto: false,
                auto_close_merged_issues: None,
                launch_agent: Some("Claude".to_string()),
                update_drain: None,
            },
            &mut out,
        )
        .expect("config set");
        assert_eq!(code, 0, "output: {out}");
        let result: serde_json::Value = serde_json::from_str(out.trim()).expect("result JSON");
        assert_eq!(
            result["launch_profile"],
            "claude / default / auto / host / fast:off"
        );
        let prefs = crate::load_issue_monitor_prefs(&prefs_path).expect("load prefs");
        let profile = prefs.launch_profile.expect("profile survives");
        assert_eq!(profile.agent_id, "claude");
        assert_eq!(profile.model, None);
        assert_eq!(profile.reasoning, None);
        assert!(
            profile.skip_permissions,
            "the wizard's permission choice is kept"
        );
    }

    #[test]
    fn quota_hold_clear_if_matches_local_fallback_preserves_new_hold() {
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let current =
            (gwt_core::timestamp::UtcTimestamp::now() + time::Duration::days(3)).to_rfc3339();
        let seed = crate::IssueMonitorPrefs {
            provider_quota_holds: std::collections::BTreeMap::from([(
                "codex".into(),
                current.clone(),
            )]),
            ..Default::default()
        };
        crate::save_issue_monitor_prefs(&prefs_path, &seed).unwrap();
        let env = crate::cli::TestEnv::new(repo);
        for (expected, code) in [("stale", 1), (current.as_str(), 0)] {
            let mut out = String::new();
            assert_eq!(
                run_monitor_quota_hold_clear_if_matches(
                    &env,
                    None,
                    "codex",
                    "verified reset",
                    expected,
                    &mut out
                )
                .unwrap(),
                code,
                "{out}"
            );
            let persisted = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
            assert_eq!(
                persisted.provider_quota_holds.contains_key("codex"),
                code != 0
            );
            assert_eq!(
                persisted.provider_quota_hold_releases.contains_key("codex"),
                code == 0
            );
        }
    }

    /// Issue #3923 AC-1 / AC-4: the PM lists a provider hold with its evidence
    /// and clears it by provider; the release is durable and readmits the
    /// issues the hold was holding.
    #[test]
    fn quota_hold_list_and_clear_roundtrip_releases_the_provider_hold() {
        let tmp = TempDir::new().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let reset_at = (gwt_core::timestamp::UtcTimestamp::now() + time::Duration::days(3))
            .to_rfc3339_seconds();
        crate::save_issue_monitor_prefs(
            &prefs_path,
            &crate::IssueMonitorPrefs {
                enabled: true,
                priority_order: vec![42],
                provider_quota_holds: std::collections::BTreeMap::from([(
                    "codex".to_string(),
                    reset_at.clone(),
                )]),
                provider_quota_hold_evidence: std::collections::BTreeMap::from([(
                    "codex".to_string(),
                    crate::IssueMonitorProviderQuotaHoldEvidence {
                        recorded_at: "2026-09-02T09:01:00Z".to_string(),
                        source: "screen_notice".to_string(),
                        issue_number: Some(42),
                        window_id: Some("tab-1::agent-42".to_string()),
                        screen_text: Some("You've hit your usage limit".to_string()),
                        screen_region: Some("provider_response".to_string()),
                        matched_pattern: Some("codex_usage_limit".to_string()),
                        account_id: None,
                        poller_observed_at: None,
                        poller_state: Some("ok".to_string()),
                        poller_limit_reached: Some(false),
                        poller_windows: vec![crate::IssueMonitorProviderQuotaPollerWindow {
                            kind: "weekly".to_string(),
                            used_percent: 26,
                        }],
                        attempts: Vec::new(),
                        next_reverify_at: None,
                    },
                )]),
                autonomous_records: vec![crate::AutonomousIssueRecord {
                    issue_number: 42,
                    retry_not_before: Some(reset_at.clone()),
                    retry_hold_reason: Some("Codex usage limit reached".to_string()),
                    retry_hold_provider: Some("codex".to_string()),
                    ..crate::AutonomousIssueRecord::new(42)
                }],
                ..crate::IssueMonitorPrefs::default()
            },
        )
        .expect("seed prefs");
        let mut env = crate::cli::TestEnv::new(repo);

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorQuotaHoldList { project_root: None },
            &mut out,
        )
        .expect("list result");
        assert_eq!(code, 0);
        let listed: serde_json::Value = serde_json::from_str(out.trim()).expect("list JSON");
        assert_eq!(listed["provider_quota_holds"][0]["provider"], "codex");
        assert_eq!(listed["provider_quota_holds"][0]["reset_at"], reset_at);
        assert_eq!(
            listed["provider_quota_holds"][0]["evidence"]["screen_text"],
            "You've hit your usage limit"
        );
        let evidence = &listed["provider_quota_holds"][0]["evidence"];
        assert_eq!(evidence["window_id"], "tab-1::agent-42");
        assert_eq!(evidence["screen_region"], "provider_response");
        assert_eq!(evidence["matched_pattern"], "codex_usage_limit");
        let mut legacy = evidence.clone();
        legacy.as_object_mut().unwrap().remove("screen_region");
        legacy.as_object_mut().unwrap().remove("matched_pattern");
        let legacy: crate::IssueMonitorProviderQuotaHoldEvidence =
            serde_json::from_value(legacy).expect("legacy evidence remains readable");
        assert_eq!(legacy.screen_region, None);
        assert_eq!(legacy.matched_pattern, None);
        assert_eq!(
            listed["provider_quota_holds"][0]["evidence"]["poller_windows"][0]["used_percent"],
            26
        );

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorQuotaHoldClear {
                project_root: None,
                provider: "codex".to_string(),
                reason: "PM: Codex is not rate limited".to_string(),
            },
            &mut out,
        )
        .expect("clear result");
        assert_eq!(code, 0, "clear output: {out}");
        let cleared: serde_json::Value = serde_json::from_str(out.trim()).expect("clear JSON");
        assert_eq!(cleared["provider"], "codex");
        assert_eq!(cleared["status"], "cleared");
        assert_eq!(cleared["released_reset_at"], reset_at);
        assert_eq!(cleared["released_issues"], serde_json::json!([42]));
        assert_eq!(cleared["provider_quota_holds"], serde_json::json!([]));
        // Issue #3961: no daemon owns the state here, so the durable prefs
        // are the authority and the response says which path was taken.
        assert_eq!(cleared["delivery"], "durable_prefs");

        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("persisted prefs");
        assert!(persisted.provider_quota_holds.is_empty());
        assert!(persisted.provider_quota_hold_evidence.is_empty());
        let release = persisted
            .provider_quota_hold_releases
            .get("codex")
            .expect("release fence is durable");
        assert_eq!(release.reason, "PM: Codex is not rate limited");
        assert_eq!(
            release.released_reset_at.as_deref(),
            Some(reset_at.as_str())
        );
        let record = persisted
            .autonomous_records
            .iter()
            .find(|record| record.issue_number == 42)
            .expect("the record survives");
        assert_eq!(record.retry_not_before, None);
        assert_eq!(record.retry_hold_provider, None);

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorQuotaHoldList { project_root: None },
            &mut out,
        )
        .expect("list result");
        assert_eq!(code, 0);
        let listed: serde_json::Value = serde_json::from_str(out.trim()).expect("list JSON");
        assert_eq!(listed["provider_quota_holds"], serde_json::json!([]));

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorQuotaHoldClear {
                project_root: None,
                provider: "codex".to_string(),
                reason: "again".to_string(),
            },
            &mut out,
        )
        .expect("second clear result");
        assert_eq!(code, 0);
        let cleared: serde_json::Value = serde_json::from_str(out.trim()).expect("clear JSON");
        assert_eq!(cleared["status"], "not_held");

        let mut out = String::new();
        let code = run(
            &mut env,
            IssueCommand::MonitorQuotaHoldClear {
                project_root: None,
                provider: "   ".to_string(),
                reason: "x".to_string(),
            },
            &mut out,
        )
        .expect("unknown provider result");
        assert_eq!(code, 1);
        let refused: serde_json::Value = serde_json::from_str(out.trim()).expect("refusal JSON");
        assert_eq!(refused["status"], "refused");
        assert_eq!(refused["refusal"], "unknown_provider");
    }

    /// Issue #3961: one prefs file holding a live `codex` quota hold, as the
    /// PM sees it before a release.
    #[cfg(unix)]
    fn seed_codex_quota_hold(prefs_path: &Path) -> crate::IssueMonitorPrefs {
        let reset_at = (gwt_core::timestamp::UtcTimestamp::now() + time::Duration::days(3))
            .to_rfc3339_seconds();
        let seed = crate::IssueMonitorPrefs {
            enabled: true,
            provider_quota_holds: std::collections::BTreeMap::from([(
                "codex".to_string(),
                reset_at,
            )]),
            ..crate::IssueMonitorPrefs::default()
        };
        crate::save_issue_monitor_prefs(prefs_path, &seed).expect("seed prefs");
        seed
    }

    /// Issue #3961: a fake daemon that owns the control lane and answers one
    /// control publish with `reply` without touching the prefs —
    /// the shape of a daemon that predates the control (rejects) and of one
    /// that acknowledges without adopting the release.
    #[cfg(unix)]
    fn spawn_quota_hold_clear_daemon(
        tmp: &Path,
        repo: &Path,
        reply: gwt_core::daemon::DaemonFrame,
        expected_control: &'static str,
    ) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let scope = gwt_core::daemon::RuntimeScope::from_project_root(
            repo,
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .expect("runtime scope");
        let socket_path = tmp.join("quota-hold.sock");
        let listener =
            UnixListener::bind(gwt_core::test_support::checked_socket_path(&socket_path))
                .expect("bind live daemon");
        listener
            .set_nonblocking(true)
            .expect("nonblocking live daemon");
        let endpoint = gwt_core::daemon::DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            socket_path.to_string_lossy().to_string(),
            "quota-hold-token".to_string(),
            "test-daemon".to_string(),
        );
        gwt_core::daemon::persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist live daemon endpoint");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            // SPEC #4740: every caller raises `stop` right after its CLI call
            // returns, so the signal alone ends the accept loop. A deadline
            // counted from spawn made a slow caller find no daemon at all.
            while !server_stop.load(Ordering::Acquire) {
                let (stream, _) = match listener.accept() {
                    Ok(accepted) => accepted,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        // test-hygiene: allow-short-duration Polling interval of a non-blocking accept; the connection or the shutdown signal decides.
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => panic!("accept control client: {error}"),
                };
                stream
                    .set_nonblocking(false)
                    .expect("blocking control client stream");
                let mut reader =
                    std::io::BufReader::new(stream.try_clone().expect("clone control stream"));
                let mut writer = stream;
                let mut line = String::new();
                reader.read_line(&mut line).expect("read control handshake");
                let request: gwt_core::daemon::IpcHandshakeRequest =
                    serde_json::from_str(line.trim_end()).expect("parse control handshake");
                assert_eq!(request.scope, scope);
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&gwt_core::daemon::IpcHandshakeResponse {
                        protocol_version: gwt_core::daemon::DAEMON_PROTOCOL_VERSION,
                        daemon_version: "test-daemon".to_string(),
                        accepted: true,
                        rejection_reason: None,
                    })
                    .expect("serialize control handshake")
                )
                .expect("write control handshake");
                line.clear();
                reader.read_line(&mut line).expect("read control publish");
                let gwt_core::daemon::ClientFrame::Publish { channel, payload } =
                    serde_json::from_str::<gwt_core::daemon::ClientFrame>(line.trim_end())
                        .expect("parse control publish")
                else {
                    panic!("expected a control publish, got {line}");
                };
                assert_eq!(
                    channel,
                    crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_CHANNEL
                );
                assert!(payload["payload"].get(expected_control).is_some());
                if expected_control == "quota_hold_clear" {
                    assert_eq!(payload["payload"][expected_control]["provider"], "codex");
                }
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&reply).expect("serialize control reply")
                )
                .expect("write control reply");
                return;
            }
        });
        (stop, server)
    }

    /// Issue #3961 AC-4: the live daemon owns the authoritative hold
    /// state. When it rejects the release — a daemon that predates the control
    /// does exactly this — the CLI must neither fall back to a disk write the
    /// daemon would overwrite nor report `cleared`.
    #[test]
    #[cfg(unix)]
    fn quota_hold_clear_fails_closed_when_the_live_daemon_rejects_the_release() {
        // SPEC #4740: the verdict is how the daemon's reply is classified, not
        // whether it arrives inside the production control deadline.
        let _control_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
            &crate::daemon_publisher::DURABLE_ISSUE_MONITOR_CONTROL_BUDGET,
        );
        let tmp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let seed = seed_codex_quota_hold(&prefs_path);
        let (stop, server) = spawn_quota_hold_clear_daemon(
            tmp.path(),
            &repo,
            gwt_core::daemon::DaemonFrame::Error {
                message: "unknown Issues control".to_string(),
            },
            "quota_hold_clear",
        );

        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        let result = run(
            &mut env,
            IssueCommand::MonitorQuotaHoldClear {
                project_root: None,
                provider: "codex".to_string(),
                reason: "PM ruling".to_string(),
            },
            &mut out,
        );
        stop.store(true, Ordering::Release);
        server.join().expect("live daemon joins");
        let code = result.expect("clear result");
        assert_eq!(code, 1, "clear output: {out}");
        let refused: serde_json::Value = serde_json::from_str(out.trim()).expect("refusal JSON");
        assert_eq!(refused["status"], "refused");
        assert_eq!(refused["refusal"], "daemon_rejected");
        assert!(
            refused["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("unknown Issues control"),
            "the daemon's reason reaches the caller: {refused}"
        );
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("prefs");
        assert_eq!(
            persisted.provider_quota_holds, seed.provider_quota_holds,
            "a refused release must leave the durable hold untouched"
        );
        assert!(persisted.provider_quota_hold_releases.is_empty());
    }

    /// Issue #3961 AC-4: an acknowledgment is not adoption. When the daemon
    /// acks but the durable prefs still hold the provider and carry no release
    /// fence, `cleared` would be exactly the silent no-op this Issue is about.
    #[test]
    #[cfg(unix)]
    fn quota_hold_clear_refuses_when_an_acking_daemon_does_not_adopt_the_release() {
        // SPEC #4740: the verdict is how the daemon's reply is classified, not
        // whether it arrives inside the production control deadline.
        let _control_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
            &crate::daemon_publisher::DURABLE_ISSUE_MONITOR_CONTROL_BUDGET,
        );
        let tmp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&repo);
        let seed = seed_codex_quota_hold(&prefs_path);
        let (stop, server) = spawn_quota_hold_clear_daemon(
            tmp.path(),
            &repo,
            gwt_core::daemon::DaemonFrame::Ack,
            "quota_hold_clear",
        );

        let mut env = crate::cli::TestEnv::new(repo);
        let mut out = String::new();
        let result = run(
            &mut env,
            IssueCommand::MonitorQuotaHoldClear {
                project_root: None,
                provider: "codex".to_string(),
                reason: "PM ruling".to_string(),
            },
            &mut out,
        );
        stop.store(true, Ordering::Release);
        server.join().expect("live daemon joins");
        let code = result.expect("clear result");
        assert_eq!(code, 1, "clear output: {out}");
        let refused: serde_json::Value = serde_json::from_str(out.trim()).expect("refusal JSON");
        assert_eq!(refused["status"], "refused");
        assert_eq!(refused["refusal"], "not_adopted");
        let persisted = crate::load_issue_monitor_prefs(&prefs_path).expect("prefs");
        assert_eq!(persisted.provider_quota_holds, seed.provider_quota_holds);
        assert!(persisted.provider_quota_hold_releases.is_empty());
    }
    // Insert into cli/issue.rs::tests. Calls the actual private CLI writer using
    // its existing unavailable-publisher injection. No new helper/API is needed.
    #[test]
    fn profiles_set_enrolls_a_late_legacy_source_before_loading_its_sparse_patch() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let a_root = tmp.path().join("project-a");
        let b_root = tmp.path().join("late-project-b");
        fs::create_dir_all(&a_root).unwrap();
        fs::create_dir_all(&b_root).unwrap();
        let a_path = crate::issue_monitor_prefs_path_for_repo_path(&a_root);
        let b_path = crate::issue_monitor_prefs_path_for_repo_path(&b_root);
        let old_id = "a4263a32-14e9-4bb0-ab78-ec3d4816e811";
        let mut a = serde_json::to_value(crate::IssueMonitorPrefs::default()).unwrap();
        a["agent_roster"] = serde_json::json!({
            "schema_version":1, "revision":1, "members":[{
                "agent_member_id":old_id, "agent_id":"codex", "name":"Cedar",
                "enabled":true, "created_at":"2026-10-01T00:00:00Z"
            }]
        });
        a["launch_profiles"] = serde_json::json!([{
            "agent_id":"codex", "agent_member_id":old_id, "model":"model-a",
            "skip_permissions":true, "prefer_for":["label:project-a"]
        }]);
        fs::create_dir_all(a_path.parent().unwrap()).unwrap();
        fs::write(&a_path, serde_json::to_vec_pretty(&a).unwrap()).unwrap();
        crate::agent_registry::ensure_active_for_project(&a_root).unwrap();
        let a_before = crate::load_issue_monitor_prefs(&a_path).unwrap();
        let a_id = a_before.launch_profile_pool()[0]
            .agent_member_id
            .clone()
            .unwrap();

        // This source did not exist during activation. Its manual pool still has
        // no member id, so the operation itself must migrate before its first load.
        let mut b = serde_json::to_value(crate::IssueMonitorPrefs::default()).unwrap();
        b["agent_roster"] = serde_json::json!({
            "schema_version":1, "revision":1, "members":[{
                "agent_member_id":old_id, "agent_id":"codex", "name":"Birch",
                "enabled":true, "created_at":"2026-10-02T00:00:00Z"
            }]
        });
        b["launch_profiles"] = serde_json::json!([{
            "agent_id":"codex", "model":"model-b-before", "reasoning":"high",
            "version":"legacy-b-version", "fast_mode":true, "skip_permissions":false,
            "prefer_for":["label:project-b"]
        }]);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        fs::write(&b_path, serde_json::to_vec_pretty(&b).unwrap()).unwrap();
        let patches = serde_json::from_value(serde_json::json!([{
            "agent_id":"codex", "model":"model-b-after"
        }]))
        .unwrap();
        let published = std::cell::Cell::new(false);
        let mut out = String::new();
        assert_eq!(
            set_monitor_profiles(&b_root, None, patches, None, &mut out, |_, _| {
                published.set(true);
                Err(
                crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable(
                    "offline fixture".into(),
                ),
            )
            })
            .unwrap(),
            0,
            "the CLI writer must enroll the old source before capturing its read set",
        );
        assert!(
            published.get(),
            "the request reached its normal publish/fallback boundary"
        );
        let a_after = crate::load_issue_monitor_prefs(&a_path).unwrap();
        let b_after = crate::load_issue_monitor_prefs(&b_path).unwrap();
        assert_eq!(a_after.agent_roster, b_after.agent_roster);
        assert_eq!(b_after.agent_roster.as_ref().unwrap().members.len(), 2);
        let b_profile = &b_after.launch_profile_pool()[0];
        let b_id = b_profile.agent_member_id.as_ref().unwrap();
        assert_ne!(
            b_id, &a_id,
            "the same old UUID from a late source has its own global identity"
        );
        assert_eq!(
            crate::agent_registry::resolve_member_id(&a_root, old_id).unwrap(),
            a_id
        );
        assert_eq!(
            crate::agent_registry::resolve_member_id(&b_root, old_id).unwrap(),
            *b_id
        );
        assert_eq!(b_profile.model.as_deref(), Some("model-b-after"));
        assert_eq!(b_profile.reasoning.as_deref(), Some("high"));
        assert_eq!(b_profile.version.as_deref(), Some("legacy-b-version"));
        assert!(b_profile.fast_mode);
        assert!(!b_profile.skip_permissions);
        assert_eq!(b_profile.prefer_for, ["label:project-b"]);
        assert_eq!(
            a_after.launch_profile_pool(),
            a_before.launch_profile_pool()
        );
        assert!(a_after.launch_profile_pool()[0].skip_permissions);
        for mirror in [&b_path, &b_path.with_extension("committed.json")] {
            let raw: serde_json::Value =
                serde_json::from_slice(&fs::read(mirror).unwrap()).unwrap();
            assert_eq!(raw["schema_version"], 2);
        }
        let response: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(response["launch_profiles"][0]["agent_member_id"], *b_id);
        assert_eq!(response["launch_profiles"][0]["model"], "model-b-after");
    }
}
