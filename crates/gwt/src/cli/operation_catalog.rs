//! The JSON-envelope operation names, so a mistyped one can be answered with
//! the names it could have meant (Issue #4449 AC-4).
//!
//! An agent that ran the `workspace.prune` a refusal message recommended got
//! `unknown subcommand: workspace.prune` and nothing else. The operation it
//! wanted, `workspace.projection_prune`, is one segment away and is not
//! discoverable from anywhere the agent could reach; three of them lost over
//! an hour to it on 2026-09-16 before someone read the dispatch source.
//!
//! Suggesting requires *enumerating* the operations, which the dispatch
//! `match` cannot do at runtime — hence this list, and
//! `catalog_covers_every_dispatched_operation`, which fails the moment
//! `json_envelope.rs` gains or loses an arm without this list following.
//!
//! Whether guidance and refusal text name operations that exist is a separate
//! problem, owned by Issue #4396.

use std::borrow::Cow;

/// What running an operation does to what it reaches (Issue #9168).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Changes nothing that lasts.
    Read,
    /// Writes, sends, starts or stops something.
    Change,
    /// Removes saved data, files, branches or a paired device.
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Everything gwt does on this machine.
    Machine,
    /// The caller's project.
    Project,
}

/// One dispatched operation: the spellings that resolve to it and what a
/// caller has to know before it runs it.
///
/// `name` is the canonical spelling — the one guidance and refusals print.
/// `aliases` are the accepted variants (usually the `-` spelling of a `_`
/// segment), which resolve but are never recommended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub class: Class,
    pub scope: Scope,
    /// The parameters it refuses to run without. `a|b` is at least one of the
    /// two. What gwt takes from the calling session itself is not listed.
    pub required: &'static [&'static str],
    /// The switches that make a reading operation write.
    pub changes_with: &'static [&'static str],
}

const fn op(
    name: &'static str,
    aliases: &'static [&'static str],
    class: Class,
    scope: Scope,
    required: &'static [&'static str],
) -> Operation {
    Operation {
        name,
        aliases,
        class,
        scope,
        required,
        changes_with: &[],
    }
}

impl Operation {
    const fn changes_with(mut self, switches: &'static [&'static str]) -> Self {
        self.changes_with = switches;
        self
    }

    /// Whether this call only reads. A switch counts as used unless it is
    /// plainly off, so a value the parser refuses never passes as a read.
    pub fn only_reads(&self, params: Option<&serde_json::Value>) -> bool {
        self.class == Class::Read
            && self.changes_with.iter().all(|switch| {
                params
                    .and_then(|params| params.get(switch))
                    .is_none_or(|value| {
                        matches!(
                            value,
                            serde_json::Value::Null | serde_json::Value::Bool(false)
                        )
                    })
            })
    }
}

use Class::{Change, Delete, Read};
use Scope::{Machine, Project};

/// Every operation `crate::cli::json_envelope` dispatches, canonical name
/// first. Kept sorted so a diff against the dispatch source stays readable.
///
/// This is the one list of them: `pm.capabilities` prints it and the hooks ask
/// it which calls only read.
pub const OPERATIONS: &[Operation] = &[
    op("actions.cancel", &[], Change, Project, &["run_id"]),
    op("actions.diagnostic.cancel", &[], Change, Project, &["request_id", "expected_run_id", "expected_revision"]),
    op("actions.diagnostic.observe", &[], Change, Project, &["request_id|profile_id"]),
    op("actions.diagnostic.policy.add", &[], Change, Project, &["request_id", "expected_token", "reason"]),
    op("actions.diagnostic.policy.rollback", &[], Change, Project, &["request_id", "expected_token", "reason"]),
    op("actions.diagnostic.policy.status", &[], Read, Project, &[]),
    op("actions.diagnostic.request", &[], Change, Project, &["request_id", "profile_id", "expected_profile_digest"]),
    op("actions.dispatch", &[], Change, Project, &["workflow", "ref"]),
    op("actions.job_logs", &["actions.job-logs"], Read, Project, &["job_id"]),
    op("actions.logs", &[], Read, Project, &["run_id"]),
    op("actions.queued", &[], Read, Project, &[]),
    op("actions.release_policy.add", &[], Change, Project, &["request_id", "expected_token", "reason"]),
    op("actions.release_policy.rollback", &[], Change, Project, &["request_id", "expected_token", "reason"]),
    op("actions.release_policy.status", &[], Read, Project, &[]),
    op("actions.rerun", &[], Change, Project, &["run_id"]),
    op("agent.backend.delete", &[], Delete, Machine, &["agent", "id"]),
    op("agent.backend.list", &[], Read, Machine, &["agent"]),
    op("agent.custom.delete", &[], Delete, Machine, &["agent_id"]),
    op("agent.custom.list", &[], Read, Machine, &[]),
    op("agent.registry.reconcile", &[], Change, Machine, &["expected_phase", "expected_registry_revision", "source_key", "expected_transaction_id", "expected_source_sha256", "action"]),
    op("agent.registry.restore_closed_history", &[], Change, Machine, &[]),
    op("agent.registry.restore_schema3", &[], Change, Machine, &[]),
    op("agent.registry.restore_schema4", &[], Change, Machine, &[]),
    op("agent.registry.restore_schema5", &[], Change, Machine, &[]),
    op("agent.registry.status", &[], Read, Machine, &[]),
    op("agent.tool.auto_update.set", &[], Change, Machine, &["enabled"]),
    op("agent.tool.list", &[], Read, Machine, &[]),
    op("agent.tool.maintain", &[], Change, Machine, &["agent_id", "action"]),
    op("board.config.show", &["board.config-show"], Read, Project, &[]),
    op("board.post", &[], Change, Project, &["body", "kind"]),
    op("board.show", &[], Read, Project, &[]),
    op("board.sync", &[], Change, Project, &[]),
    op("branch.prune_merged", &["branch.prune-merged"], Delete, Project, &[]),
    op("branch.restore_retained", &[], Change, Project, &["number"]),
    op("build.abort", &[], Change, Project, &["spec"]),
    op("build.complete", &[], Change, Project, &["spec"]),
    op("build.phase", &[], Change, Project, &["label", "spec"]),
    op("build.start", &[], Change, Project, &["spec"]),
    op("concern.create", &[], Change, Project, &["summary", "symptom_measurement", "baseline", "verification_predicate", "owner_issues"]),
    op("concern.list", &[], Read, Project, &[]),
    op("concern.measure", &[], Change, Project, &["id", "cycle_id", "measurement", "owner_progress"]),
    op("concern.resolve", &[], Change, Project, &["id", "state"]),
    op("concern.update", &[], Change, Project, &["id"]),
    op("container.change", &[], Change, Project, &["folder", "service", "action"]),
    op("container.list", &[], Read, Project, &[]),
    op("daemon.start", &[], Change, Project, &[]),
    op("daemon.status", &[], Read, Project, &[]),
    op("daemon.stop_seats", &[], Change, Project, &[]),
    op("daemon.subscribe", &[], Read, Project, &["channels"]),
    op("decision.answer", &[], Change, Project, &["answer", "id"]),
    op("decision.attach", &[], Change, Project, &["id"]),
    op("decision.defer", &[], Change, Project, &["id"]),
    op("decision.list", &[], Read, Project, &[]),
    op("decision.merge", &[], Change, Project, &["into"]),
    op("decision.record", &[], Change, Project, &["id"]),
    op("decision.register", &[], Change, Project, &["kind", "target", "question", "materials"]),
    op("decision.withdraw", &[], Change, Project, &["id", "gone", "subject", "reason"]),
    op("design.catalog.read", &[], Read, Project, &[]),
    op("design.catalog.starter", &[], Read, Project, &[]),
    op("design.check", &[], Read, Project, &["number"]),
    op("diagnostics.cpu", &[], Read, Machine, &[]),
    op("discuss.clear_next_question", &["discuss.clear-next-question"], Change, Project, &["proposal"]),
    op("discuss.goal_failed", &["discuss.goal-failed"], Change, Project, &["proposal", "reason"]),
    op("discuss.goal_pending", &["discuss.goal-pending"], Change, Project, &["condition", "proposal"]),
    op("discuss.goal_skipped", &["discuss.goal-skipped"], Change, Project, &["proposal", "reason"]),
    op("discuss.goal_started", &["discuss.goal-started"], Change, Project, &["proposal"]),
    op("discuss.park", &[], Change, Project, &["proposal"]),
    op("discuss.reject", &[], Change, Project, &["proposal"]),
    op("discuss.resolve", &[], Change, Project, &["proposal"]),
    op("discussion.create", &[], Change, Project, &["body", "category", "title"]),
    op("discussion.update", &[], Change, Project, &["next", "summary", "title"]),
    op("errors.list", &[], Read, Project, &[]),
    op("execution.adopt", &[], Change, Project, &["reason"]),
    op("execution.blocked", &[], Change, Project, &["reason"]),
    op("execution.complete", &[], Change, Project, &[]),
    op("execution.continue", &[], Change, Project, &["operation_id"]),
    op("execution.no_action", &["execution.no-action"], Change, Project, &["reason"]),
    op("execution.rebind", &[], Change, Project, &["previous_worktree"]),
    op("execution.release_prepared", &[], Change, Project, &["issue|spec", "reason"]),
    op("execution.reopen", &[], Change, Project, &["reason"]),
    op("execution.repair", &[], Change, Project, &["reason"]),
    op("execution.settle_delivered", &[], Change, Project, &["reason"]),
    op("execution.status", &[], Read, Project, &[]),
    op("feedback.create", &[], Change, Project, &["title", "kind", "operation", "refusal", "reproduction"]),
    op("feedback.process", &[], Change, Project, &["id"]),
    op("feedback.retry", &[], Change, Project, &["id"]),
    op("feedback.status", &[], Read, Project, &["id"]),
    op("fleet.disposition", &[], Change, Machine, &["targets"]),
    op("fleet.inventory", &[], Read, Machine, &[]),
    op("fleet.orphan.terminate", &[], Change, Machine, &["targets"]),
    op("fleet.orphans", &[], Read, Machine, &[]),
    op("github.budget", &[], Read, Machine, &[]),
    op("handover.read", &[], Read, Project, &[]),
    op("handover.save", &[], Change, Project, &["decisions", "state", "unfinished"]),
    op("hook.doctor", &[], Read, Project, &[]).changes_with(&["repair"]),
    op("hook.health", &[], Read, Project, &[]),
    op("hook.register_codex_managed_hook_trust", &["hook.register-codex-managed-hook-trust"], Change, Machine, &[]),
    op("hook.register_codex_managed_project_trust", &["hook.register-codex-managed-project-trust"], Change, Machine, &[]),
    op("index.cancel", &[], Change, Project, &[]),
    op("index.rebuild", &[], Change, Project, &[]),
    op("index.repair", &[], Change, Project, &[]),
    op("index.status", &[], Read, Project, &[]),
    op("intake.outcome.record", &["intake.outcome-record"], Change, Project, &["kind"]),
    op("issue.cache.repair", &[], Change, Project, &["number"]),
    op("issue.close", &[], Change, Project, &["number"]),
    op("issue.comment", &[], Change, Project, &["body", "number"]),
    op("issue.comments", &[], Read, Project, &["number"]),
    op("issue.create", &[], Change, Project, &["body", "title"]),
    op("issue.edit", &[], Change, Project, &["number"]),
    op("issue.label", &[], Change, Project, &["number", "action", "labels"]),
    op("issue.linked_prs", &["issue.linked-prs"], Read, Project, &["number"]),
    op("issue.reopen", &[], Change, Project, &["number"]),
    op("issue.settle", &[], Change, Project, &["criteria", "number"]),
    op("issue.spec.audit", &[], Read, Project, &[]),
    op("issue.spec.create", &[], Change, Project, &["body", "title"]),
    op("issue.spec.edit", &[], Change, Project, &["body", "number", "section"]),
    op("issue.spec.inspection.complete", &["issue.spec.inspection-complete"], Change, Project, &["number"]),
    op("issue.spec.lint", &[], Read, Project, &["number"]),
    op("issue.spec.list", &[], Read, Project, &[]),
    op("issue.spec.pull", &[], Change, Project, &[]),
    op("issue.spec.read", &[], Read, Project, &["number"]),
    op("issue.spec.rename", &[], Change, Project, &["number", "title"]),
    op("issue.spec.repair", &[], Change, Project, &["number"]),
    op("issue.spec.section", &[], Read, Project, &["number", "section"]),
    op("issue.view", &[], Read, Project, &["number"]),
    op("memory.add", &[], Change, Project, &["context", "future_action", "learning", "title"]),
    op("metrics.landed", &[], Read, Project, &[]),
    op("mobile.disable", &[], Change, Machine, &[]),
    op("mobile.list_devices", &[], Read, Machine, &[]),
    op("mobile.restore_disabled", &[], Change, Machine, &["binding", "project"]),
    op("mobile.revoke", &[], Delete, Machine, &["device_id"]),
    op("mobile.status", &[], Read, Machine, &[]),
    op("pane.close", &["pane.stop"], Change, Project, &["id"]),
    op("pane.health", &[], Read, Project, &[]),
    op("pane.layout.place", &[], Change, Project, &["id", "board_id", "lane_id"]),
    op("pane.list", &[], Read, Project, &[]),
    op("pane.name", &[], Change, Project, &[]),
    op("pane.read", &[], Read, Project, &["id"]),
    op("pane.recover", &[], Change, Project, &["started_after", "started_before"]),
    op("pane.restart", &[], Change, Project, &["id"]),
    op("pane.restart.candidates", &[], Read, Project, &[]),
    op("pane.send", &[], Change, Project, &["text"]),
    op("perf.startup", &[], Read, Machine, &[]),
    op("perf.summary", &[], Read, Machine, &[]),
    op("perf.violations", &[], Read, Machine, &[]),
    op("plan.abort", &[], Change, Project, &["spec"]),
    op("plan.complete", &[], Change, Project, &["spec"]),
    op("plan.phase", &[], Change, Project, &["label", "spec"]),
    op("plan.start", &[], Change, Project, &["spec"]),
    op("pm.agent.add", &[], Change, Project, &["agent_id", "name"]),
    op("pm.approval.revoke", &[], Change, Project, &["id"]),
    op("pm.approval.status", &[], Read, Project, &[]),
    op("pm.audit.read", &[], Read, Project, &[]),
    op("pm.audit.reply", &[], Change, Project, &["finding", "outcome", "text"]),
    op("pm.auto_start.set", &[], Change, Project, &["enabled"]),
    op("pm.conversation.list", &[], Read, Project, &[]),
    op("pm.evaluation.read", &[], Read, Project, &[]),
    op("pm.forward", &[], Change, Machine, &["projects"]),
    op("pm.forward.offer", &[], Change, Machine, &[]),
    op("pm.outcome.report", &[], Change, Project, &["text"]),
    op("pm.overall.set", &[], Change, Machine, &["enabled"]),
    op("pm.overall.status", &[], Read, Machine, &[]),
    op("pm.projects", &[], Read, Machine, &[]),
    op("pm.summary.set", &[], Change, Project, &["text"]),
    op("pm.capabilities", &[], Read, Project, &[]),
    op("pm.loop_interval.set", &[], Change, Project, &["loop_interval_secs"]),
    op("pm.operation.execute", &[], Change, Project, &["operation", "params"]),
    op("pm.peer.send", &[], Change, Project, &["project", "kind", "text"]),
    op("pm.plan.apply", &[], Change, Project, &["action", "expected_revision", "reason", "idempotency_key"]),
    op("pm.plan.receipts", &[], Read, Project, &[]),
    op("pm.plan.status", &[], Read, Project, &[]),
    op("pm.message.cancel", &[], Change, Project, &["operation_id", "reason"]),
    op("pm.message.read", &[], Read, Project, &[]),
    op("pm.message.reply", &[], Change, Project, &["operation_id", "outcome"]),
    op("pm.message.send", &["pm.pane.send"], Change, Project, &["id", "text"]),
    op("pm.request_tasks.apply", &[], Change, Project, &["operation_id", "expected_revision", "reason", "action"]),
    op("pm.request_tasks.read", &[], Read, Project, &[]),
    op("pm.request_tasks.capture", &[], Change, Project, &["operation_id", "expected_revision", "reason", "provider", "conversation_id", "id", "prompt_sha256"]),
    op("pm.request_tasks.sync", &[], Change, Project, &[]),
    op("pm.request_tasks.request_change", &[], Change, Project, &["item", "seen", "action"]),
    op("pm.shared_work.change", &[], Change, Project, &["issue", "action"]),
    op("pm.status", &[], Read, Project, &[]),
    op("pm.team_question", &[], Read, Project, &[]),
    op("pm.team_question.change", &[], Change, Project, &["action"]),
    op("pm.team_work", &[], Read, Project, &[]),
    op("pm.team_work.change", &[], Change, Project, &["issue", "action"]),
    op("pm.branch_freshness.refresh", &[], Change, Project, &[]),
    op("pm.status.set", &[], Change, Project, &["items"]),
    op("pm.report.post", &[], Change, Project, &["submission|kind"]),
    op("pm.report.list", &[], Read, Project, &[]),
    op("pm.theme.delete", &[], Delete, Project, &["number"]),
    op("pm.rule.propose", &[], Change, Project, &["original", "kind|remove"]),
    op("pm.turn.record", &[], Change, Project, &["kind|messages|status"]),
    op("pm.planning_task.create", &[], Change, Project, &["title", "purpose", "theme_check"]),
    op("pm.theme.record", &[], Change, Project, &["original", "decision"]),
    op("pm.theme.list", &[], Read, Project, &[]),
    op("pm.theme.link", &[], Change, Project, &["issue", "theme"]),
    op("pm.theme.unlink", &[], Change, Project, &["issue", "theme"]),
    op("pm.theme.describe", &[], Change, Project, &["number"]),
    op("pm.theme.finish", &[], Change, Project, &["number"]),
    op("pm.theme.stop", &[], Change, Project, &["number"]),
    op("pm.theme.restart", &[], Change, Project, &["number"]),
    op("pm.pause", &[], Change, Project, &[]),
    op("pm.resume", &[], Change, Project, &[]),
    op("pm.stop", &["pm.deregister"], Change, Project, &[]),
    op("pr.checks", &[], Read, Project, &["number"]),
    op("pr.close", &[], Change, Project, &["number"]),
    op("pr.auto_merge.enable", &[], Change, Project, &["number", "reviewed_head_sha"]),
    op("pr.reopen", &[], Change, Project, &["number"]),
    op("pr.review.submit", &[], Change, Project, &["number", "event"]),
    op("pr.comment", &[], Change, Project, &["body", "number"]),
    op("pr.create", &[], Change, Project, &["base", "body", "title"]),
    op("pr.create_from_ci", &[], Change, Project, &["base", "head", "head_sha", "title", "body"]),
    op("pr.current", &[], Read, Project, &[]),
    op("pr.edit", &[], Change, Project, &["number", "base|title|body|add_labels"]),
    op("pr.head_check", &[], Read, Project, &["base"]),
    op("pr.list", &[], Read, Project, &[]),
    op("pr.ready", &[], Change, Project, &["number"]),
    op("pr.review_target.record", &[], Change, Project, &["number"]),
    op("pr.review_threads", &["pr.review-threads"], Read, Project, &["number"]),
    op("pr.review_threads.reply_and_resolve", &["pr.review-threads.reply-and-resolve"], Change, Project, &["body", "number"]),
    op("pr.reviews", &[], Read, Project, &["number"]),
    op("pr.update_branch", &["pr.update-branch"], Change, Project, &["number"]),
    op("pr.view", &[], Read, Project, &["number"]),
    op("project.base_branch.read", &[], Read, Project, &[]),
    op("project.base_branch.set", &[], Change, Project, &["branch"]),
    op("project.clone", &[], Change, Machine, &["url", "parent_path"]),
    op("project.container_use.read", &[], Read, Project, &[]),
    op("project.container_use.set", &[], Change, Project, &["environment_id"]),
    op("project.environment_set.read", &[], Read, Project, &[]),
    op("project.environment_set.set", &[], Change, Project, &["name"]),
    op("project.mark.set", &[], Change, Project, &["mark"]),
    op("project.execution.choose", &[], Change, Project, &["choice", "expected_generation", "expected_revision", "operation_id"]),
    op("project.execution.status", &[], Read, Project, &[]),
    op("project.open", &[], Change, Machine, &["path"]),
    op("provider.reset", &[], Change, Machine, &["provider", "window_id"]),
    op("provider.reset.proposals", &[], Read, Machine, &[]),
    op("register.abort", &[], Change, Project, &["spec"]),
    op("register.complete", &[], Change, Project, &["spec"]),
    op("register.phase", &[], Change, Project, &["label", "spec"]),
    op("register.start", &[], Change, Project, &["spec"]),
    op("release.status", &[], Read, Project, &[]).changes_with(&["ensure_release_pr"]),
    op("release.metadata.set", &[], Change, Project, &["tag", "name|body|prerelease"]),
    op("release.update.defer", &[], Change, Machine, &["version"]),
    op("repository.branch_protection.update", &[], Change, Project, &["branch", "allow_force_pushes|required_conversation_resolution|enforce_admins|strict"]),
    op("repository.labels", &[], Read, Project, &[]),
    op("repository.required_checks.update", &[], Change, Project, &["branch", "add|remove"]),
    op("repository.search", &[], Read, Machine, &["query"]),
    op("repository.settings.set", &[], Change, Project, &[]),
    op("scheduler.assignment.read", &[], Read, Project, &[]),
    op("scheduler.assignment.release", &[], Change, Project, &["reservation_id"]),
    op("scheduler.assignment.set_scope", &[], Change, Project, &["areas", "reservation_id", "shared"]),
    op("scheduler.config.set", &["scheduler.config-set"], Change, Project, &["allowed_labels|enabled|autonomous_mode|max_active|auto_close_merged_issues|launch_agent|update_drain"]),
    op("scheduler.failover", &[], Change, Project, &["number", "reason"]),
    op("scheduler.first_order.propose", &[], Change, Project, &["order"]),
    op("scheduler.incident.close", &[], Change, Project, &["follow_up_issue|no_follow_up", "outcome"]),
    op("scheduler.incident.open", &[], Change, Project, &["ends_when", "owner", "severity", "what"]),
    op("scheduler.incident.read", &[], Read, Project, &[]),
    op("scheduler.launch_now", &["scheduler.launch-now"], Change, Project, &["number"]),
    op("scheduler.merges", &[], Read, Project, &[]),
    op("scheduler.outside_issue.ask", &[], Change, Project, &["issue_number", "summary"]),
    op("scheduler.priority.move", &["scheduler.priority-move"], Change, Project, &["number"]),
    op("scheduler.priority.set", &["scheduler.priority-set"], Change, Project, &["issue_numbers"]),
    op("scheduler.profiles", &[], Read, Project, &[]),
    op("scheduler.profiles.set", &["scheduler.profiles-set"], Change, Project, &["profiles"]),
    op("scheduler.question.answer", &["scheduler.question-answer"], Change, Project, &["answer", "handoff_id"]),
    op("scheduler.questions", &[], Read, Project, &[]),
    op("scheduler.queue.adopt", &[], Change, Project, &["terminal"]),
    op("scheduler.queue.demote", &[], Change, Project, &["number"]),
    op("scheduler.queue.list", &[], Read, Project, &[]),
    op("scheduler.queue.move", &[], Change, Project, &["number", "position"]),
    op("scheduler.queue.push", &[], Change, Project, &["numbers"]),
    op("scheduler.queue.remove", &[], Change, Project, &["numbers"]),
    op("scheduler.quota_hold.clear", &["scheduler.quota-hold.clear"], Change, Project, &["provider", "reason"]),
    op("scheduler.quota_hold.list", &["scheduler.quota-hold.list"], Read, Project, &[]),
    op("scheduler.reconcile", &[], Change, Project, &[]),
    op("scheduler.release_idle", &["scheduler.release-idle"], Change, Project, &[]),
    op("scheduler.requeue", &[], Change, Project, &["number", "reason"]),
    op("scheduler.recovery.record", &[], Change, Project, &["body", "number", "recovered_at", "recovery_id"]),
    op("scheduler.review_verdict", &["scheduler.review-verdict"], Change, Project, &["issue_number", "reviewed_sha", "verdict_raw"]),
    op("scheduler.review_merged_evidence", &[], Change, Project, &["evidence_revision", "issue_number", "pr_number", "reviewed_sha"]),
    op("scheduler.schedule.assign", &[], Change, Project, &["agent_member_id", "expected_queue_revision", "expected_roster_revision", "expected_schedule_revision", "issue_number"]),
    op("scheduler.schedule.read", &[], Read, Project, &[]),
    op("scheduler.schedule.reassign", &[], Change, Project, &["expected_queue_revision", "expected_roster_revision", "expected_schedule_revision", "issue_number", "source_member_id", "target_member_id"]),
    op("scheduler.switch.ack", &[], Change, Project, &["board_entry_id", "head", "operation_id", "work_id"]),
    op("scheduler.switch.cancel", &[], Change, Project, &["operation_id"]),
    op("scheduler.switch.read", &[], Read, Project, &[]),
    op("scheduler.switch.request", &[], Change, Project, &["expected_roster_revision", "member_id", "operation_id", "target_issue_number"]),
    op("scheduler.start_gate.read", &[], Read, Project, &[]),
    op("scheduler.status", &[], Read, Project, &[]),
    op("scheduler.stop", &[], Change, Project, &["number", "reason"]),
    op("scheduler.timing", &[], Read, Project, &[]),
    op("scheduler.tools", &[], Read, Project, &[]),
    op("scheduler.verification.declare", &[], Change, Project, &["number", "criteria"]),
    op("scheduler.wait", &[], Change, Project, &["reason", "resume_condition"]),
    op("scheduler.wait.invalidate", &["scheduler.wait-invalidate"], Change, Project, &["number", "reason"]),
    op("search", &[], Read, Project, &["query"]),
    op("spec.convert", &[], Change, Project, &["specs"]),
    op("spec.decide", &[], Change, Project, &["specs|unchanged"]),
    op("spec.decision", &[], Read, Project, &[]),
    op("spec.edit", &[], Change, Project, &["spec"]),
    op("spec.find", &[], Read, Project, &["text"]),
    op("spec.format", &[], Change, Project, &[]),
    op("spec.links", &[], Read, Project, &["path|spec"]),
    op("spec.merge", &[], Change, Project, &[]),
    op("spec.new", &[], Change, Project, &["note", "spec"]),
    op("spec.read", &[], Read, Project, &["spec"]),
    op("spec.similar", &[], Read, Project, &["path|title"]),
    op("settings.agent_resource.set", &[], Change, Machine, &["agent_resource"]),
    op("settings.autostart.read", &[], Read, Machine, &[]),
    op("settings.autostart.set", &[], Change, Machine, &["enabled"]),
    op("settings.board_auth.read", &[], Read, Machine, &[]),
    op("settings.board_provider.set", &[], Change, Machine, &["board_provider"]),
    op("settings.environment_set.create", &[], Change, Project, &["name"]),
    op("settings.environment_set.default.set", &[], Change, Project, &["name"]),
    op("settings.environment_set.delete", &[], Delete, Project, &["name"]),
    op("settings.environment_set.list", &[], Read, Project, &[]),
    op("settings.machine.read", &[], Read, Machine, &[]),
    op("settings.machine.set", &[], Change, Machine, &["terminal_shell|projects_folder|open_screen|measurement_enabled|measurement_retention_days|worker_count|lower_when_busy|speed"]),
    op("settings.notifications.read", &[], Read, Machine, &[]),
    op("settings.notifications.set", &[], Change, Machine, &["settings"]),
    op("settings.system.read", &[], Read, Machine, &[]),
    op("settings.system.set", &[], Change, Machine, &["language|works_preview_lines"]),
    op("update.apply_when_idle", &[], Change, Project, &["version"]),
    op("update.auto_apply.cancel", &[], Change, Machine, &[]),
    op("update.download", &[], Change, Machine, &["version"]),
    op("update.download.cancel", &[], Change, Machine, &[]),
    op("update.hours.set", &[], Change, Project, &["hours"]),
    op("update.restart_impact", &[], Read, Project, &[]),
    op("update.settings.set", &[], Change, Machine, &["auto_apply_updates"]),
    op("update.settings.status", &[], Read, Machine, &[]),
    op("usage.claude_account.set", &[], Change, Machine, &["enabled"]),
    op("usage.refresh", &[], Change, Machine, &[]),
    op("verify.adjudicate", &[], Change, Project, &["board_entry_id", "command", "record_id"]),
    op("verify.cancel", &[], Change, Project, &["attempt_id", "reason"]),
    op("verify.lease.acquire", &["verify.lease-acquire"], Change, Machine, &[]),
    op("verify.lease.extend", &["verify.lease-extend"], Change, Machine, &["lease_id"]),
    op("verify.lease.hold", &[], Change, Machine, &["control", "ttl_minutes"]),
    op("verify.lease.release", &["verify.lease-release"], Change, Machine, &["lease_id"]),
    op("verify.lease.status", &["verify.lease-status"], Read, Machine, &[]),
    op("verify.plan", &[], Change, Project, &["commands|derive"]),
    op("verify.run", &[], Change, Project, &[]),
    op("verify.status", &[], Read, Project, &[]),
    op("workspace.candidates", &[], Read, Project, &[]),
    op("workspace.create", &[], Change, Project, &["purpose"]),
    op("workspace.ensure", &[], Change, Project, &["purpose"]),
    op("workspace.events_reconcile", &[], Change, Project, &["reference"]),
    op("workspace.join", &[], Change, Project, &["workspace_id"]),
    op("workspace.project_prune", &[], Delete, Machine, &[]),
    op("workspace.project_scan", &[], Read, Machine, &[]),
    op("workspace.projection_list", &["workspace.projection-list"], Read, Project, &[]),
    op("workspace.projection_prune", &["workspace.projection-prune"], Delete, Project, &[]),
    op("workspace.receipt", &[], Read, Project, &["operation_id"]),
    op("workspace.reopen", &[], Change, Project, &["observed_done_event_id", "reason"]),
    op("workspace.repair_close_proof", &[], Change, Project, &["reason"]),
    op("workspace.close", &[], Change, Project, &["work_id", "close_kind"]),
    op("workspace.store_consolidate", &["workspace.store-consolidate"], Change, Project, &[]),
    op("workspace.update", &[], Change, Project, &[]),
    op("workspace.work_prune", &["workspace.work-prune"], Delete, Project, &[]),
    op("workspace.work_repair", &[], Change, Project, &["work_id"]),
    op("worktree.gc_build_artifacts", &["worktree.gc-build-artifacts"], Delete, Project, &[]),
    op("worktree.remove_merged", &["worktree.remove-merged"], Delete, Project, &[]),
    op("worktree.saved_work", &["worktree.saved-work"], Read, Project, &[]),
];

/// Canonical spellings only — the names worth suggesting.
pub fn canonical_names() -> impl Iterator<Item = &'static str> {
    OPERATIONS.iter().map(|operation| operation.name)
}

/// The scheduler's operations had this prefix before. Every one of those names
/// still resolves: a running Session, a saved prompt or another version's
/// guidance may use it.
const EARLIER_SCHEDULER_PREFIX: &str = "issue.monitor.";

/// The present spelling of an operation that was renamed.
pub fn present_name(name: &str) -> Cow<'_, str> {
    match name.strip_prefix(EARLIER_SCHEDULER_PREFIX) {
        Some(operation) => format!("scheduler.{operation}").into(),
        None => name.into(),
    }
}

/// The operation `name` resolves to, by any of its spellings.
pub fn find(name: &str) -> Option<&'static Operation> {
    let name = present_name(name);
    let name = name.as_ref();
    OPERATIONS
        .iter()
        .find(|operation| operation.name == name || operation.aliases.contains(&name))
}

/// Every spelling that resolves, aliases included.
pub fn names() -> impl Iterator<Item = &'static str> {
    OPERATIONS.iter().flat_map(|operation| {
        std::iter::once(operation.name).chain(operation.aliases.iter().copied())
    })
}

/// The help family an operation belongs to: everything before the first `.`,
/// or the whole name for a bare operation such as `search`.
pub fn family_of(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

/// Every help family the catalog implies, sorted and deduplicated.
pub fn families() -> Vec<&'static str> {
    canonical_names()
        .map(family_of)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The operation list of `gwtd --help <family>`, generated from the catalog
/// (Issue #7522).
///
/// The family help texts are hand-written prose and drifted: 87 of the
/// canonical operations were absent from them and twelve families had no help
/// at all. Appending this section to every family help makes the listing
/// complete by construction, so a newly dispatched operation is discoverable
/// the moment `catalog_covers_every_dispatched_operation` forces it into the
/// catalog. Aliases resolve but are never recommended, so only canonical
/// names are printed. `None` for a family the catalog does not know.
pub fn family_operations_section(family: &str) -> Option<String> {
    let operations: Vec<&'static str> = canonical_names()
        .filter(|name| family_of(name) == family)
        .collect();
    if operations.is_empty() {
        return None;
    }
    let mut section = format!(
        "All {family} operations ({}, generated from the operation catalog):\n",
        operations.len()
    );
    for name in operations {
        section.push_str(&format!("  {name}\n"));
    }
    Some(section)
}

/// The `Commands:` rows of the global `gwtd --help`.
///
/// `summaries` supplies the hand-written one-line description per family and
/// the display order. A catalog family without a summary still gets a row, so
/// no family can be reachable only by reading the dispatch source.
pub fn family_index(summaries: &[(&str, &str)]) -> String {
    let mut index = String::new();
    for (family, summary) in summaries {
        index.push_str(&format!("  {family:<11} {summary}\n"));
    }
    for family in families() {
        if summaries.iter().any(|(described, _)| *described == family) {
            continue;
        }
        let count = canonical_names()
            .filter(|name| family_of(name) == family)
            .count();
        index.push_str(&format!(
            "  {family:<11} {count} operation(s); see gwtd --help {family}\n"
        ));
    }
    index
}

/// The `namespace.` an operation name sits in, or `None` for a bare name.
fn namespace_of(name: &str) -> Option<&str> {
    name.find('.').map(|index| &name[..index + 1])
}

fn segments(name: &str) -> Vec<&str> {
    name.split(['.', '_', '-'])
        .filter(|s| !s.is_empty())
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ac) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, bc) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ac != bc);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// Implemented operations a caller who typed `unknown` most likely meant.
///
/// Segment containment comes first, because the misses that actually happen
/// are renames rather than typos: `workspace.prune` is every segment of
/// `workspace.projection_prune` minus one, a distance no edit-distance
/// threshold tight enough to be useful would ever accept. Edit distance is the
/// fallback for genuine typos. At most three, closest first.
pub fn suggestions(unknown: &str) -> Vec<&'static str> {
    let wanted = segments(unknown);
    let mut scored: Vec<(usize, usize, &'static str)> = Vec::new();
    for candidate in canonical_names() {
        if candidate == unknown {
            continue;
        }
        let candidate_segments = segments(candidate);
        let contains_all = !wanted.is_empty()
            && wanted
                .iter()
                .all(|segment| candidate_segments.contains(segment));
        let distance = levenshtein(unknown, candidate);
        if contains_all {
            // Rank the tightest superset first: `workspace.work_prune` and
            // `workspace.projection_prune` both qualify, and the caller wants
            // to see both, shortest detour first.
            scored.push((0, candidate.len(), candidate));
        } else if distance <= unknown.len().div_ceil(4).max(2) {
            scored.push((1, distance, candidate));
        }
    }
    scored.sort();
    scored.truncate(3);
    scored.into_iter().map(|(_, _, name)| name).collect()
}

/// The `unknown subcommand` response, with the candidates a caller needs to
/// fix the call without reading the dispatch source.
///
/// The existing wording opens the message unchanged so log greps still match;
/// the candidates follow it. When nothing is close, the namespace's actual
/// operations are listed rather than nothing — an invented name like
/// `pr.nonexistent_operation` is no typo, and the caller still has to learn
/// what `pr.` does have.
///
/// Also reached by the argv parser, whose unknown values are flags and
/// subcommand words rather than operations. Only a
/// dotted name is treated as an attempted operation.
pub fn unknown_subcommand_message(unknown: &str) -> String {
    let mut message = format!("unknown subcommand: {unknown}");
    if !unknown.contains('.') {
        return message;
    }
    let unknown = present_name(unknown);
    let unknown = unknown.as_ref();
    let suggestions = suggestions(unknown);
    if !suggestions.is_empty() {
        let names: Vec<String> = suggestions.iter().map(|name| format!("`{name}`")).collect();
        message.push_str(&format!(" (did you mean {}?)", names.join(", ")));
        return message;
    }
    let Some(namespace) = namespace_of(unknown) else {
        return message;
    };
    let siblings: Vec<&str> = canonical_names()
        .filter(|name| name.starts_with(namespace))
        .collect();
    if siblings.is_empty() {
        return message;
    }
    message.push_str(&format!(
        " (no operation by that name; `{namespace}` operations: {})",
        siblings.join(", ")
    ));
    message
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{json, Map, Value};

    use super::*;

    /// The parameters `operation` refuses to run without, asked of its parser:
    /// each one it names as missing is given a value until nothing is missing.
    /// The flag says whether the parser was satisfied in the end. Where it
    /// wants a value this cannot guess, more may be required.
    fn required_by_the_parser(operation: &str) -> (BTreeSet<String>, bool) {
        use crate::cli::{json_envelope::parse_operation, CliParseError};
        // `Err` is a refusal about something other than a missing parameter.
        let missing = |params: &Map<String, Value>| {
            let error = match parse_operation(operation, &Value::Object(params.clone())) {
                Ok(_) => return Ok(None),
                Err(error) => error,
            };
            if let CliParseError::MissingFlag(key) = error {
                return Ok(Some((key.to_string(), true)));
            }
            let text = error.to_string();
            let named = text.split_once("missing field `");
            named
                .and_then(|(_, rest)| rest.split('`').next())
                .map(|key| Some((key.to_owned(), false)))
                .ok_or(())
        };
        let mut params = Map::new();
        let mut required = BTreeSet::new();
        loop {
            let (key, by_flag) = match missing(&params) {
                Ok(None) => return (required, true),
                Ok(Some((key, by_flag))) if required.insert(key.clone()) => (key, by_flag),
                _ => return (required, false),
            };
            let guesses = [
                json!("1"),
                json!(1),
                json!(["1"]),
                json!([1]),
                json!({}),
                json!(true),
            ];
            let accepted = guesses.into_iter().any(|guess| {
                params.insert(key.clone(), guess);
                missing(&params).is_ok_and(|next| next.is_none_or(|(next, _)| next != key))
            });
            if !accepted {
                // A name that comes from a decoder can also be a field inside
                // a value given before, so an unanswered one proves nothing.
                if !by_flag {
                    required.remove(&key);
                }
                return (required, false);
            }
        }
    }

    /// Issue #9168 AC-5: the listed parameters are the ones the parser asks
    /// for, so neither side changes alone.
    #[test]
    fn required_parameters_are_the_ones_the_parser_asks_for() {
        // The calling session provides these.
        const FROM_THE_SESSION: [&str; 2] = ["agent_session", "GWT_SESSION_ID"];
        // The decision queue names everything that is missing at once.
        const ASKED_LATER: &str = "decision.register";
        let mut wrong = Vec::new();
        for operation in OPERATIONS {
            let (asked, satisfied) = required_by_the_parser(operation.name);
            let listed: Vec<BTreeSet<&str>> = operation
                .required
                .iter()
                .map(|name| name.split('|').collect())
                .collect();
            let asked: Vec<BTreeSet<&str>> = asked
                .iter()
                .filter(|name| !FROM_THE_SESSION.contains(&name.as_str()))
                .map(|name| name.split('|').collect())
                .collect();
            let unlisted = asked
                .iter()
                .any(|asked| !listed.iter().any(|listed| asked.is_subset(listed)));
            let unasked = satisfied && asked.len() != listed.len();
            if unlisted || unasked && operation.name != ASKED_LATER {
                wrong.push(format!(
                    "{}: listed {listed:?}, asked {asked:?}",
                    operation.name
                ));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Issue #9168 AC-2/AC-3: what the hooks let through as a read before they
    /// asked the catalog still is one, and so are the reads that list missed.
    #[test]
    fn known_reads_are_reads_by_every_spelling() {
        use crate::cli::hook::workflow_policy::is_read_only_json_envelope_call;
        const BEFORE: &[&str] = &[
            "actions.diagnostic.policy.status",
            "actions.job-logs",
            "actions.job_logs",
            "actions.logs",
            "actions.queued",
            "actions.release_policy.status",
            "agent.registry.status",
            "board.config-show",
            "board.config.show",
            "board.show",
            "concern.list",
            "daemon.status",
            "decision.list",
            "diagnostics.cpu",
            "execution.continue",
            "execution.status",
            "feedback.status",
            "fleet.inventory",
            "fleet.orphans",
            "github.budget",
            "hook.health",
            "index.status",
            "issue.comments",
            "issue.linked-prs",
            "issue.linked_prs",
            "scheduler.profiles",
            "scheduler.status",
            "issue.spec.audit",
            "issue.spec.list",
            "issue.spec.read",
            "issue.spec.section",
            "issue.view",
            "pane.health",
            "pane.list",
            "pane.read",
            "perf.startup",
            "perf.summary",
            "perf.violations",
            "pm.approval.status",
            "pm.audit.read",
            "pm.capabilities",
            "pm.conversation.list",
            "pm.evaluation.read",
            "pm.overall.status",
            "pm.plan.status",
            "pm.projects",
            "pm.report.list",
            "pm.request_tasks.read",
            "pm.status",
            "pm.theme.list",
            "pr.checks",
            "pr.current",
            "pr.head_check",
            "pr.list",
            "pr.review-threads",
            "pr.review_threads",
            "pr.reviews",
            "pr.view",
            "project.execution.status",
            "search",
            "update.settings.status",
            "workspace.candidates",
            "workspace.projection-list",
            "workspace.projection_list",
            "workspace.receipt",
        ];
        const MISSED: &[&str] = &[
            "errors.list",
            "scheduler.assignment.read",
            "scheduler.questions",
            "scheduler.queue.list",
            "scheduler.schedule.read",
            "scheduler.switch.read",
            "scheduler.merges",
            "scheduler.timing",
            "scheduler.tools",
            "release.status",
            "verify.lease.status",
            "verify.status",
        ];
        for name in BEFORE.iter().chain(MISSED) {
            assert!(is_read_only_json_envelope_call(name, None), "{name}");
        }
        for operation in OPERATIONS {
            for alias in operation.aliases {
                assert_eq!(find(alias), Some(operation), "{alias}");
            }
        }
        assert_eq!(find("no.such.operation"), None);
        assert!(!is_read_only_json_envelope_call("no.such.operation", None));
    }

    /// Issue #9168 AC-4: nothing that writes passes as a read. The names say
    /// what an operation does, so a row that contradicts its own name fails.
    #[test]
    fn nothing_that_writes_passes_as_a_read() {
        use crate::cli::hook::workflow_policy::is_read_only_json_envelope_call;
        const WRITING: &str = "abort ack acquire add adopt adjudicate answer apply approve ask assign attach \
            blocked bypass cancel capture choose clear clone close comment complete continue create declare defer \
            delete demote disable dispatch disposition download edit enable ensure execute extend failover \
            forward hold invalidate join label link maintain merge move name offer open park pause phase place \
            post process propose prune push ready rebind rebuild reconcile record recover register reject \
            release remove rename reopen repair reply request requeue rerun reset resolve restore resume retry \
            revoke rollback run save send set settle start stop submit sync take terminate unlink update withdraw";
        let writing: BTreeSet<&str> = WRITING.split_whitespace().collect();
        for operation in OPERATIONS {
            let verb = operation.name.rsplit('.').next().unwrap();
            let verb = verb.split('_').next().unwrap();
            let writes = writing.contains(verb);
            if operation.class == Class::Read {
                assert!(!writes, "{} is listed as a read", operation.name);
            } else {
                // One known way out of the states the hooks report.
                assert_eq!(
                    is_read_only_json_envelope_call(operation.name, None),
                    operation.name == "execution.continue",
                    "{}",
                    operation.name
                );
            }
            let removes = ["delete", "prune", "remove"].contains(&verb);
            assert!(
                !removes || operation.class == Class::Delete || operation.name.contains(".queue."),
                "{} removes something",
                operation.name
            );
            assert!(
                operation.changes_with.is_empty() || operation.class == Class::Read,
                "{} always writes",
                operation.name
            );
        }
        // A reading operation that this call makes write.
        for (operation, switch) in [
            ("release.status", "ensure_release_pr"),
            ("hook.doctor", "repair"),
        ] {
            for off in [json!({}), json!({switch: false}), json!({switch: null})] {
                assert!(
                    is_read_only_json_envelope_call(operation, Some(&off)),
                    "{off}"
                );
            }
            for on in [
                json!({switch: true}),
                json!({switch: "true"}),
                json!({switch: 1}),
            ] {
                assert!(
                    !is_read_only_json_envelope_call(operation, Some(&on)),
                    "{on}"
                );
            }
        }
    }

    /// The screen operations declare the same twice, for the running gwt and
    /// for the PM. The two never disagree.
    #[test]
    fn the_catalog_agrees_with_the_screen_operations() {
        use crate::host_operations::{Access, Reach, TABLE};
        for screen in TABLE {
            let listed = find(screen.name).expect("listed");
            assert_eq!(
                listed.class == Class::Read,
                screen.access == Access::Read,
                "{}",
                screen.name
            );
            assert_eq!(
                listed.scope == Scope::Machine,
                screen.reach == Reach::Machine,
                "{}",
                screen.name
            );
        }
        for name in gwt_core::pm_authorization::ADMINISTRATION {
            assert_ne!(find(name).unwrap().class, Class::Read, "{name}");
        }
    }

    /// The anti-drift guard. `json_envelope.rs` dispatches on string literals
    /// in one `match`; this reads those literals back out of the source and
    /// requires the catalog to be exactly that set. Without it the catalog is
    /// one more hand-written list waiting to rot — and a suggestion drawn from
    /// a rotted list is worse than no suggestion, because the caller believes
    /// it.
    #[test]
    fn catalog_covers_every_dispatched_operation() {
        assert!(
            names().any(|name| name == "actions.dispatch"),
            "Issue #4249 Phase 6 operation is callable"
        );
        let source = include_str!("json_envelope.rs");
        let mut dispatched: std::collections::BTreeSet<String> = Default::default();
        let mut inside = false;
        for line in source.lines() {
            if line.contains("let command = match envelope.operation.as_str() {") {
                inside = true;
                continue;
            }
            if !inside {
                continue;
            }
            if line.starts_with("        other => {") {
                break;
            }
            let arm = line
                .strip_prefix("        \"")
                .map(|_| line)
                .or_else(|| line.strip_prefix("        | \"").map(|_| line));
            let Some(arm) = arm else { continue };
            for literal in arm.split('"').skip(1).step_by(2) {
                dispatched.insert(literal.to_string());
            }
        }
        assert!(
            dispatched.len() > 100,
            "the dispatch scan found only {} operations; the match shape changed and this guard is no longer reading it",
            dispatched.len()
        );
        let catalogued: std::collections::BTreeSet<String> =
            names().map(|name| name.to_string()).collect();
        let missing: Vec<&String> = dispatched.difference(&catalogued).collect();
        let phantom: Vec<&String> = catalogued.difference(&dispatched).collect();
        assert!(
            missing.is_empty(),
            "json_envelope.rs dispatches operations the catalog does not list: {missing:?}"
        );
        assert!(
            phantom.is_empty(),
            "the catalog lists operations json_envelope.rs does not dispatch: {phantom:?}"
        );
    }

    #[test]
    fn gui_envelope_parity_ledger_tracks_frontend_events_and_catalog() {
        use std::collections::BTreeSet;

        let protocol = include_str!("../protocol.rs");
        let (_, declaration) = protocol
            .split_once("pub enum FrontendEvent {")
            .expect("FrontendEvent declaration");
        let (variants, _) = declaration.split_once("\n}").expect("FrontendEvent end");
        // Direct variants start at the rustfmt enum indentation and use
        // UpperCamelCase. Fields and nested attribute arguments do not.
        let expected: BTreeSet<_> = variants
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|line| line.starts_with(|ch: char| ch.is_ascii_uppercase()))
            .map(|line| {
                line.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .next()
                    .expect("variant name")
            })
            .collect();
        assert!(
            !expected.is_empty(),
            "FrontendEvent declaration no longer matches the scan"
        );

        // A new screen action gets an operation in `TABLE`, or an owner step
        // in `OWNER_ONLY` when the PM must not have it. There is no third way.
        use crate::host_operations::{OWNER_ONLY, OWNER_ONLY_VALUES, TABLE};

        let ledger = include_str!("../../../../docs/gui-envelope-parity.md");
        let mut recorded = BTreeSet::new();
        let mut owner_only = BTreeSet::new();
        let mut served = BTreeSet::new();
        for row in ledger.lines().filter(|line| line.starts_with("| `")) {
            let columns: Vec<_> = row.trim_matches('|').split('|').map(str::trim).collect();
            let [event, classification, operations, reason] = columns.as_slice() else {
                panic!("expected four cells: {row}");
            };
            let event = event.trim_matches('`');
            assert!(recorded.insert(event), "duplicate FrontendEvent: {event}");
            assert!(!reason.is_empty(), "missing rationale for {event}");
            match *classification {
                "対応" | "一部対応" => {
                    for operation in operations.split(',').map(str::trim) {
                        let operation = operation.trim_matches('`');
                        assert!(
                            canonical_names().any(|name| name == operation),
                            "{event} references a noncanonical or missing operation: {operation}"
                        );
                        served.insert((event, operation));
                    }
                }
                "GUI 内部" | "読み取り" | "人だけ" => {
                    assert_eq!(*operations, "—", "unexpected operation for {event}");
                    if *classification == "人だけ" {
                        owner_only.insert(event);
                    }
                }
                _ => panic!("unknown classification for {event}: {classification}"),
            }
        }
        let missing: Vec<_> = expected.difference(&recorded).copied().collect();
        let stale: Vec<_> = recorded.difference(&expected).copied().collect();
        assert!(
            missing.is_empty() && stale.is_empty(),
            "FrontendEvent parity ledger drift: missing {missing:?}, stale {stale:?}"
        );
        assert_eq!(
            owner_only,
            OWNER_ONLY.iter().map(|(event, _)| *event).collect(),
            "the ledger and pm.capabilities disagree on what stays with the user"
        );
        for operation in TABLE {
            assert!(
                served.contains(&(operation.event, operation.name)),
                "{} serves {} but the ledger does not say so",
                operation.name,
                operation.event
            );
        }
        for (event, value, _) in OWNER_ONLY_VALUES {
            assert!(
                served.iter().any(|(served, _)| served == event),
                "{event} stays with the user as a whole, or not at all"
            );
            assert!(
                TABLE
                    .iter()
                    .all(|operation| operation.event != *event || !operation.params.contains(value)),
                "{event} offers {value} to the PM and keeps it from the PM"
            );
        }
    }

    /// Issue #9170: one screen action can carry many settings. Each of them is
    /// offered to the PM or has the step the user takes.
    #[test]
    fn every_machine_setting_is_offered_to_the_pm_or_kept_with_a_step() {
        use crate::host_operations::{find, OWNER_ONLY_VALUES};
        // They only put away a notice the person has read.
        const SCREEN_ONLY: [&str; 2] = ["registration_notice_read", "overall_pm_notice_read"];
        let source = include_str!("../machine_settings.rs");
        let (_, fields) = source
            .split_once("pub struct MachineSettingsChange {")
            .unwrap();
        let (fields, _) = fields.split_once("\n}").unwrap();
        let offered = find("settings.machine.set").unwrap().params;
        let fields: Vec<_> = fields
            .lines()
            .filter_map(|line| line.trim().strip_prefix("pub ")?.split(':').next())
            .collect();
        assert!(fields.len() > offered.len(), "the scan reads {fields:?}");
        for field in fields.iter().filter(|field| !SCREEN_ONLY.contains(field)) {
            let kept = OWNER_ONLY_VALUES
                .iter()
                .any(|(event, value, _)| (event, value) == (&"UpdateMachineSettings", field));
            assert!(offered.contains(field) != kept, "{field}");
        }
    }

    /// Issue #7522: the generated section is the whole family, canonical
    /// spellings only, and a bare operation is its own family.
    #[test]
    fn family_operations_section_lists_exactly_the_family() {
        for family in families() {
            let section = family_operations_section(family).expect("catalog family");
            let listed: Vec<&str> = section.lines().skip(1).map(str::trim).collect();
            let expected: Vec<&str> = canonical_names()
                .filter(|name| family_of(name) == family)
                .collect();
            assert_eq!(listed, expected, "{family}");
        }
        assert_eq!(family_of("search"), "search");
        assert_eq!(family_of("issue.spec.read"), "issue");
        let pr = family_operations_section("pr").unwrap();
        assert!(pr.contains("  pr.update_branch\n"), "{pr}");
        assert!(
            !pr.contains("pr.update-branch"),
            "aliases stay unlisted: {pr}"
        );
        assert_eq!(family_operations_section("nonexistent"), None);
    }

    /// Issue #7522: a family nobody wrote a summary for still gets a row.
    #[test]
    fn family_index_adds_a_row_for_every_undescribed_family() {
        let index = family_index(&[("issue", "Manage GitHub Issues"), ("lessons", "Alias")]);
        assert!(index.starts_with("  issue       Manage GitHub Issues\n  lessons     Alias\n"));
        assert_eq!(index.matches("\n  issue ").count(), 0, "{index}");
        for family in families() {
            assert!(
                index
                    .lines()
                    .any(|line| line.starts_with(&format!("  {family} "))),
                "{family} has no row: {index}"
            );
        }
        assert!(
            index.contains("  worktree    3 operation(s); see gwtd --help worktree\n"),
            "{index}"
        );
    }

    /// core/scheduler AC-002: the PM starts an implementation agent by handing
    /// the Issue to the scheduler; no other operation starts one.
    #[test]
    fn only_the_scheduler_offers_the_pm_a_start_of_an_implementation_agent() {
        const STARTS: &[&str] = &[
            "launch", "spawn", "start", "restart", "resume", "continue", "dispatch",
        ];
        const SEATS: &[&str] = &["agent", "pane", "window", "session", "worker"];
        const OPENS: &[&str] = &["add", "create", "new", "open", "run"];
        let has = |name: &str, words: &[&str]| {
            name.split(['.', '_', '-'])
                .any(|segment| words.contains(&segment))
        };
        let starting: BTreeSet<_> = OPERATIONS
            .iter()
            .filter(|operation| operation.class == Class::Change)
            .map(|operation| operation.name)
            .filter(|name| has(name, STARTS) || (has(name, SEATS) && has(name, OPENS)))
            .collect();
        // An operation that lands here must not start a new agent by itself:
        // it asks the scheduler, or the scheduler is what it belongs to.
        assert_eq!(
            starting,
            BTreeSet::from([
                "actions.dispatch",     // a GitHub workflow
                "build.start",          // the caller's own work
                "daemon.start",         // gwt's own process
                "execution.continue",   // the caller's own work
                "pane.restart",         // the same agent, once the user approved
                "plan.start",           // the caller's own work
                "pm.agent.add",         // registers a name
                "pm.auto_start.set",    // the PM itself
                "pm.resume",            // the PM itself
                "pm.theme.restart",     // a theme's state
                "register.start",       // the caller's own work
                "scheduler.launch_now", // the scheduler
            ]),
        );
        // Nor may the PM press the buttons that start one for the user.
        for operation in crate::host_operations::TABLE {
            assert!(
                !operation.event.contains("Launch") && !operation.event.contains("StartWork"),
                "{} starts an agent outside the scheduler",
                operation.name
            );
        }
        assert!(find("scheduler.queue.push").is_some());
    }

    /// Aliases resolve, so they belong in the drift check, but suggesting one
    /// would teach the caller the spelling gwt does not print anywhere else.
    #[test]
    fn aliases_resolve_but_are_never_suggested() {
        assert!(names().any(|name| name == "pr.update-branch"));
        assert!(!canonical_names().any(|name| name == "pr.update-branch"));
        assert!(!suggestions("pr.update-branchh").contains(&"pr.update-branch"));
    }

    /// The earlier names keep working, and are never printed as the name to use.
    #[test]
    fn the_scheduler_answers_to_its_earlier_name() {
        for operation in OPERATIONS
            .iter()
            .filter(|operation| family_of(operation.name) == "scheduler")
        {
            for name in std::iter::once(&operation.name).chain(operation.aliases) {
                let earlier = name.replacen("scheduler.", EARLIER_SCHEDULER_PREFIX, 1);
                assert_eq!(find(&earlier), Some(operation), "{earlier}");
                assert_eq!(present_name(&earlier), *name);
            }
        }
        assert!(names().all(|name| !name.starts_with(EARLIER_SCHEDULER_PREFIX)));
        assert_eq!(present_name("issue.view"), "issue.view");
        let message = unknown_subcommand_message("issue.monitor.queue.pussh");
        assert!(message.contains("scheduler.queue.push"), "{message}");
    }

    /// An argv flag is not an operation: it matches nothing and has no
    /// namespace, so it must keep the bare message rather than collect a
    /// nonsense candidate list.
    #[test]
    fn a_bare_argv_flag_keeps_the_unchanged_message() {
        assert_eq!(
            unknown_subcommand_message("--draft"),
            "unknown subcommand: --draft"
        );
        assert_eq!(
            unknown_subcommand_message("card"),
            "unknown subcommand: card"
        );
    }
}
