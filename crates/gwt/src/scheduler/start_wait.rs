//! Why a queued Issue has not started (the scheduler specification,
//! FR-072), as the queue row and the PM read it.
//!
//! The reasons are read from the same gates that hold the launch, so this
//! never holds or starts anything by itself.
use super::*;

/// One gate that keeps a queued Issue from starting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStartWaitCode {
    /// The Issue only groups other Issues.
    GroupsIssues,
    /// The Issue has no usable plan, tasks or source evidence yet.
    NotReady,
    /// Nobody has written what counts as done yet.
    CriteriaMissing,
    /// GitHub does not guard the base branch, or gwt cannot see that it does.
    BranchProtection,
    /// Somebody outside the project wrote the Issue.
    SourceReview,
    /// The user has not agreed to the project's first order yet.
    FirstOrder,
    /// An agent the scheduler did not start works on the Issue.
    AlreadyWorking,
    /// Another host or user holds the claim.
    ClaimedElsewhere,
    /// It is queued under another computer name, as after a rename.
    QueuedUnderOtherName,
    /// An Issue this one depends on is still open.
    Dependency,
    /// The agent of another Issue works on this one too.
    BundledWith,
    /// Its pull request is open, and what it needs next is no agent's work.
    PullRequestOpen,
    /// Nobody has decided that it starts, or its work failed after that.
    Unassigned,
    /// Starting by itself is off for the project.
    AutoStartStopped,
    /// Something of the project is broken, and new starts wait for its end.
    Incident,
    /// The project window is not open.
    WindowClosed,
    /// The project has no agent settings.
    SettingsMissing,
    /// GitHub sign-in is missing or expired.
    GithubSignIn,
    /// GitHub refuses requests until its limit resets.
    GithubLimit,
    /// gwt finishes running work before it updates.
    UpdatePending,
    /// The tool's sign-in or key is missing or expired.
    ToolSignIn,
    /// Every usable tool is at its usage limit.
    UsageLimit,
    /// No tool can start it now, or its conversation waits to be restored.
    MemberUnavailable,
    /// The Issue waits before its next try.
    RetryLater,
    /// This machine is, or just was, about to run out of memory.
    MemoryLow,
    /// As many Issues run as the project allows.
    SlotsFull,
}

/// One reason, with when it lifts by itself when that is known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueStartWait {
    pub code: IssueStartWaitCode,
    /// One English sentence for the screen.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The open Issues this one waits for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<u64>,
    /// The gate's own words, when it has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The GitHub page where a person removes the reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl IssueStartWait {
    fn new(code: IssueStartWaitCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            until: None,
            blocked_by: Vec::new(),
            detail: None,
            link: None,
        }
    }

    fn detail(mut self, detail: Option<impl Into<String>>) -> Self {
        self.detail = detail.map(Into::into);
        self
    }

    fn until(mut self, until: Option<String>) -> Self {
        self.until = until.filter(|until| parse_rfc3339_utc(until).is_some());
        self
    }
}

/// FR-040: why an Issue that only groups other Issues is not started.
/// `open_children` are its open sub-issues.
pub fn grouping_issue_refusal(issue: &SchedulerIssue, open_children: &[u64]) -> Option<String> {
    let theme = issue
        .labels
        .iter()
        .any(|label| label.eq_ignore_ascii_case(gwt_github::client::THEME_LABEL));
    // A parent with acceptance criteria or a plan of its own has work to do.
    let bare_parent = !open_children.is_empty()
        && !issue.is_spec()
        && issue.body.as_deref().is_some_and(|body| {
            !crate::scheduler_gate::classify_acceptance_criteria(body).machine_checkable
        });
    if !theme && !bare_parent {
        return None;
    }
    let children = if open_children.is_empty() {
        "the Issues under it".to_string()
    } else {
        open_children
            .iter()
            .map(|number| format!("#{number}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Some(format!(
        "{GROUPS_ISSUES}: Issue #{} only groups other Issues and has no work of its own; queue {children} instead",
        issue.number
    ))
}

const CRITERIA_MISSING: &str =
    "Nobody has written yet what counts as done, so this task does not start. Ask the PM to write it.";
const PROTECTION_ABSENT: &str =
    "GitHub does not protect this project's base branch yet, so gwt starts no task by itself. Turn on at least one required check there, and leave force pushes off.";
const PROTECTION_PAID: &str =
    "GitHub protects the branches of a private repository only on a paid plan, so gwt starts no task by itself here.";
const PROTECTION_UNREADABLE: &str =
    "gwt cannot see whether GitHub protects this project's base branch, so it starts no task by itself. Only an account that administers the repository can see it.";

/// The reason about the project's branch protection, in words for a person.
fn protection_sentence(reason: &str) -> Option<&'static str> {
    if reason.starts_with(BRANCH_PROTECTION_ABSENT) {
        return Some(PROTECTION_ABSENT);
    }
    reason.starts_with(BRANCH_PROTECTION_UNREADABLE).then(|| {
        // GitHub's own refusal for a private repository on the free plan.
        if reason.contains("Upgrade to GitHub") {
            PROTECTION_PAID
        } else {
            PROTECTION_UNREADABLE
        }
    })
}

/// How the text of a stopped project begins when its tasks are not ready.
pub const NOTHING_READY: &str = "No task can start. ";

/// Prefix of the exclusion reason of a queued Issue that GitHub says is gone.
pub const ISSUE_ABSENT: &str = "issue_absent";

/// Prefix of the exclusion reason of an Issue that only groups others.
pub const GROUPS_ISSUES: &str = "groups_issues";

/// The sentence of a hold that has none of its own. Its detail names the hold.
const UNNAMED_HOLD: &str = "gwt has not finished with earlier work on this issue.";

impl SchedulerState {
    /// Why nothing runs, when every queued Issue is held for not being ready.
    pub(super) fn not_ready_blackout(&self) -> Option<String> {
        let reasons = self
            .stored_local_terminal_queue_numbers()
            .map(|number| {
                let tried = self.not_ready_reasons.get(&number).map(String::as_str);
                tried.or_else(|| {
                    self.inbox_item(number)
                        .filter(|item| item.state == MonitorInboxState::NotReady)
                        .map(|item| item.exclusion_reason.as_deref().unwrap_or_default())
                })
            })
            .collect::<Option<Vec<_>>>()
            .filter(|reasons| !reasons.is_empty())?;
        let sentence = reasons
            .iter()
            .find_map(|reason| protection_sentence(reason))
            .unwrap_or("The tasks in the queue are not ready yet. Open one to see what it needs.");
        Some(format!("{NOTHING_READY}{sentence}"))
    }

    /// Where the owner of the repository protects its branches.
    fn branch_settings_link(&self) -> Option<String> {
        let slug = self.repository_slug.as_deref()?;
        Some(format!("https://github.com/{slug}/settings/branches"))
    }

    pub(super) fn grouping_exclusion(
        &self,
        issue: &SchedulerIssue,
    ) -> Option<(MonitorInboxState, String)> {
        let children = self
            .issue_parents
            .iter()
            .filter(|(_, parent)| **parent == issue.number)
            .map(|(child, _)| *child)
            .collect::<Vec<_>>();
        grouping_issue_refusal(issue, &children).map(|reason| (MonitorInboxState::NotReady, reason))
    }

    /// Every gate holding the queued Issue `number` now, the ones about the
    /// Issue itself first. Empty while it runs, starts, or is not queued.
    pub fn start_waits_at(&self, number: u64, now: &str) -> Vec<IssueStartWait> {
        self.start_waits_in(&SharedPrefs::new(), number, now)
    }

    /// Every queued Issue with what holds it now.
    pub(crate) fn queued_start_waits(&self, now: &str) -> Vec<(u64, Vec<IssueStartWait>)> {
        let prefs = SharedPrefs::new();
        self.inbox
            .iter()
            .map(|item| item.issue.number)
            .map(|number| (number, self.start_waits_in(&prefs, number, now)))
            .collect()
    }

    /// The same reasons for the agents' status. The row's
    /// `exclusion_reason` already carries the gates' own words there.
    pub(super) fn start_wait_summaries(
        &self,
        prefs: &SharedPrefs,
        number: u64,
        now: &str,
    ) -> Vec<IssueStartWait> {
        self.start_waits_in(prefs, number, now)
            .into_iter()
            .map(|wait| IssueStartWait {
                detail: wait.detail.filter(|_| wait.message == UNNAMED_HOLD),
                ..wait
            })
            .collect()
    }

    pub(super) fn start_waits_in(
        &self,
        prefs: &SharedPrefs,
        number: u64,
        now: &str,
    ) -> Vec<IssueStartWait> {
        use IssueStartWaitCode as Code;
        let Some(item) = self.inbox_item(number) else {
            return Vec::new();
        };
        if !self.active_launches.contains(&number) && item.issue.state == SchedulerIssueState::Open
        {
            if let Some(name) = self.other_queue_name(number) {
                // Nothing here starts it, so no other gate matters to it.
                return vec![IssueStartWait::new(
                    Code::QueuedUnderOtherName,
                    format!(
                        "Queued under another computer name, “{name}”, so it does not start here."
                    ),
                )
                .detail(Some(name))];
            }
        }
        if !self.terminal_queue_contains(number)
            || item.issue.state != SchedulerIssueState::Open
            || self.active_launches.contains(&number)
        {
            return Vec::new();
        }
        if self.has_monitor_pane_for_issue(number) {
            // Starting another one is the PM's decision, not the queue's.
            return if item.state == MonitorInboxState::Queued {
                vec![IssueStartWait::new(
                    Code::AlreadyWorking,
                    "An agent is already working on this issue.",
                )]
            } else {
                Vec::new()
            };
        }
        if let Some(primary) = self.bundle_primary(number) {
            // It never starts by itself, so no other gate matters to it.
            let mut wait = IssueStartWait::new(
                Code::BundledWith,
                format!("Worked on together with #{primary}."),
            );
            wait.blocked_by = vec![primary];
            return vec![wait];
        }
        let mut waits = Vec::new();
        match item.state {
            MonitorInboxState::Queued => {
                // The start would find the same claim and give way to it.
                if let Some(held) = self.held_elsewhere(number, now) {
                    waits.push(
                        IssueStartWait::new(Code::ClaimedElsewhere, held.sentence())
                            .until(Some(held.until.clone()))
                            .detail(Some(held.machine.clone())),
                    );
                }
            }
            MonitorInboxState::NotReady => {
                let reason = item.exclusion_reason.clone();
                let wait = if reason
                    .as_deref()
                    .is_some_and(|reason| reason.starts_with(GROUPS_ISSUES))
                {
                    IssueStartWait::new(
                        Code::GroupsIssues,
                        "This issue only groups other issues, so it does not start.",
                    )
                } else if reason
                    .as_deref()
                    .is_some_and(|reason| reason.starts_with(ISSUE_ABSENT))
                {
                    IssueStartWait::new(
                        Code::NotReady,
                        "This issue is no longer on GitHub. Take it out of the queue.",
                    )
                } else if item.issue.is_spec() && !item.issue.readiness.is_launch_ready() {
                    IssueStartWait::new(Code::NotReady, "Waiting for a plan and tasks.")
                } else if let Some(sentence) = reason.as_deref().and_then(protection_sentence) {
                    let mut wait = IssueStartWait::new(Code::BranchProtection, sentence);
                    wait.link = self.branch_settings_link();
                    wait
                } else if reason
                    .as_deref()
                    .is_some_and(crate::scheduler_gate::AcceptanceCriteria::is_rejection_reason)
                {
                    IssueStartWait::new(Code::CriteriaMissing, CRITERIA_MISSING)
                } else {
                    IssueStartWait::new(Code::NotReady, "This issue is not ready to start.")
                };
                waits.push(wait.detail(reason));
            }
            MonitorInboxState::SourceExcluded => waits.push(
                IssueStartWait::new(
                    Code::SourceReview,
                    "Waiting for a review, because someone outside the project wrote it.",
                )
                .detail(item.exclusion_reason.clone()),
            ),
            MonitorInboxState::BlockedByClaim => waits.push(
                IssueStartWait::new(
                    Code::ClaimedElsewhere,
                    "Another gwt is working on this issue.",
                )
                .until(item.claim_expires_at.clone())
                .detail(
                    item.blocked_by_owner
                        .as_deref()
                        .map(crate::process::claim_computer_name),
                ),
            ),
            _ => return Vec::new(),
        }
        self.push_issue_waits(prefs, number, now, &mut waits);
        self.push_project_waits(prefs, number, now, &mut waits);
        if waits.is_empty() {
            waits.extend(self.unnamed_start_wait(prefs, number));
        }
        waits
    }

    /// Issue #9883: a hold that has no sentence of its own is told all the
    /// same. Without it the first task of the queue stood there for no reason.
    /// What starts by itself is no hold: a claim that is being made, a member
    /// the PM named, and the review of an open pull request.
    fn unnamed_start_wait(&self, prefs: &SharedPrefs, number: u64) -> Option<IssueStartWait> {
        let reason = self
            .claim_candidate_exclusions_in(prefs, number)
            .into_iter()
            .find(|reason| {
                ![
                    "claim_pending",
                    "claim_cancelled_awaiting_runtime",
                    "nominated_launch_active",
                    "open_pr_pending_delivery",
                ]
                .iter()
                .any(|starting| reason.starts_with(starting))
            })?;
        Some(IssueStartWait::new(IssueStartWaitCode::RetryLater, UNNAMED_HOLD).detail(Some(reason)))
    }

    fn push_issue_waits(
        &self,
        prefs: &SharedPrefs,
        number: u64,
        now: &str,
        waits: &mut Vec<IssueStartWait>,
    ) {
        use IssueStartWaitCode as Code;
        if let Some(reason) = self.bundle_exclusion(number) {
            waits.push(IssueStartWait::new(Code::BundledWith, format!("{reason}.")));
        } else if let Some(reason) = self.scan_dependency_exclusion(number) {
            let blocked_by = self
                .dependency_status(number, None)
                .map(|status| {
                    status
                        .blocked_by
                        .iter()
                        .map(|blocker| blocker.number)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let message = if blocked_by.is_empty() {
                "Waiting for earlier work to finish.".to_string()
            } else {
                format!(
                    "Waiting for {} to finish.",
                    blocked_by
                        .iter()
                        .map(|number| format!("#{number}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let mut wait = IssueStartWait::new(Code::Dependency, message).detail(Some(reason));
            wait.blocked_by = blocked_by;
            waits.push(wait);
        }
        let observed = self.open_pr_observations.get(&number);
        // A review of that pull request that is tried again starts by itself.
        let reviewed_again = self
            .autonomous_record(number)
            .is_some_and(|record| self.has_queued_review_retry(record));
        if let Some(hold) = observed
            .and_then(|observation| observation.hold.as_ref())
            .filter(|_| !reviewed_again)
        {
            let mut wait = IssueStartWait::new(
                Code::PullRequestOpen,
                format!(
                    "Its pull request #{} is open, so no new agent starts. One starts when the pull request needs a fix, or when it is closed.",
                    hold.pr_number
                ),
            );
            let slug = self.repository_slug.as_deref();
            wait.link =
                slug.map(|slug| format!("https://github.com/{slug}/pull/{}", hold.pr_number));
            waits.push(wait);
        }
        if let Some(wait) = self.assignment_wait(number) {
            let message = match wait.cause {
                AgentAssignmentWaitCause::Undecided => "Waiting for the PM to decide to start it.",
                AgentAssignmentWaitCause::WorkFailed => {
                    "The last attempt failed. Waiting for the PM to decide what to do."
                }
            };
            waits
                .push(IssueStartWait::new(Code::Unassigned, message).detail(Some(wait.describe())));
        } else if let Some(reason) = self
            .agent_schedule_launch_exclusion_in(prefs, number)
            // A full project is named last, when nothing else holds the Issue.
            .filter(|reason| !reason.starts_with(schedule::NO_FREE_SLOT))
        {
            waits.push(
                IssueStartWait::new(
                    Code::MemberUnavailable,
                    "No agent can start this issue right now.",
                )
                .detail(Some(reason)),
            );
        }
        let Some(record) = self.autonomous_record(number) else {
            return;
        };
        // A refused start keeps its place and is tried again (FR-043); what
        // the next try waits for is the tool, not the Issue.
        if record
            .last_failure_message
            .as_deref()
            .is_some_and(names_missing_tool_sign_in)
        {
            waits.push(
                IssueStartWait::new(
                    Code::ToolSignIn,
                    "Sign in to the tool again. Its sign-in or key is missing or expired.",
                )
                .detail(record.last_failure_message.clone()),
            );
        } else if !self.retry_ready(number, now) {
            let wait = if record.retry_hold_reason.as_deref() == Some(MEMORY_SUSPEND_REASON) {
                IssueStartWait::new(
                    Code::MemoryLow,
                    "Stopped because this computer was running out of memory. It goes on where it stopped.",
                )
            } else {
                IssueStartWait::new(Code::RetryLater, "Waiting before the next try.")
            };
            waits.push(
                wait.until(
                    record
                        .retry_not_before
                        .as_deref()
                        .map(|floor| provider_quota_reset_label(floor).to_string()),
                )
                .detail(
                    record
                        .retry_hold_reason
                        .clone()
                        .or_else(|| record.last_failure_message.clone()),
                ),
            );
        } else if self.refused_start_waits(number) {
            // FR-102: the start would only be refused again.
            let update = record
                .last_failure_message
                .as_deref()
                .is_some_and(|refusal| refusal.starts_with(UPDATE_DRAIN_REFUSAL));
            let wait = if update {
                IssueStartWait::new(
                    Code::UpdatePending,
                    "gwt is about to update. Tasks start again after it.",
                )
            } else {
                IssueStartWait::new(
                    Code::RetryLater,
                    "What held the last try still holds. It starts by itself when that ends.",
                )
            };
            waits.push(wait.detail(record.last_failure_message.clone()));
        }
    }

    /// The gates the whole project shares. They hold every queued Issue, so
    /// they follow the Issue's own.
    fn push_project_waits(
        &self,
        prefs: &SharedPrefs,
        number: u64,
        now: &str,
        waits: &mut Vec<IssueStartWait>,
    ) {
        use IssueStartWaitCode as Code;
        if let Some(reason) = self.start_gate.first_order_exclusion() {
            waits.push(
                IssueStartWait::new(
                    Code::FirstOrder,
                    "Waiting for your answer to the PM's first order.",
                )
                .detail(Some(reason)),
            );
        }
        if !self.config.enabled {
            waits.push(IssueStartWait::new(
                Code::AutoStartStopped,
                "Tasks do not start by themselves, because Run automatically is off.",
            ));
        } else if !self.gui_connected {
            waits.push(IssueStartWait::new(
                Code::WindowClosed,
                "Open the project to start tasks.",
            ));
        }
        if let Some(incident) = self.incident_holding(number) {
            waits.push(IssueStartWait::new(
                Code::Incident,
                incident.start_wait_sentence(),
            ));
        }
        if !self.has_launch_profile() {
            waits.push(IssueStartWait::new(
                Code::SettingsMissing,
                "Agent settings are missing for this project.",
            ));
        }
        if self.launch_auth_required {
            waits.push(IssueStartWait::new(
                Code::GithubSignIn,
                "Sign in to GitHub again.",
            ));
        }
        // github-api-budget FR-006. The durable claim and revision checks
        // still gate every registered task, even with a spare read budget.
        let github_wait = prefs.github_wait.get_or_init(|| {
            use gwt_core::github_budget::{BudgetLedger, ThrottlePolicy};
            let now = parse_rfc3339_utc(now)?;
            let snapshot = BudgetLedger::global().snapshot(now);
            let policy = ThrottlePolicy::current();
            if snapshot.launch_read_quota(&policy, now).is_some() {
                return None;
            }
            let statuses = gwt_core::github_budget::status_by_resource(&snapshot, &policy, now);
            let shared = statuses
                .values()
                .filter(|status| status.shared_limit)
                .filter_map(|status| status.backoff_until)
                .max();
            let reset = |name: &str| statuses.get(name)?.backoff_until;
            let first = reset("core")
                .zip(reset("graphql"))
                .map(|(core, graph)| core.min(graph));
            let until = shared.into_iter().chain(first).max();
            Some(
                IssueStartWait::new(
                    Code::GithubLimit,
                    "GitHub's request limit is reached. Tasks resume when a read is available.",
                )
                .until(until.map(|time| time.to_rfc3339_seconds())),
            )
        });
        waits.extend(github_wait.iter().cloned());
        if self.update_drain().is_some() {
            waits.push(IssueStartWait::new(
                Code::UpdatePending,
                "gwt is about to update. Tasks start again after it.",
            ));
        }
        if self.agent_capacity.memory_critical && self.agent_capacity.is_fresh() {
            waits.push(IssueStartWait::new(
                Code::MemoryLow,
                "This computer is running out of memory. Tasks start again when it has more.",
            ));
        }
        if let Some(hold) = self.provider_quota_hold_at(now) {
            waits.push(
                IssueStartWait::new(Code::UsageLimit, "Every usable tool is at its usage limit.")
                    .until(Some(hold.reset_at.clone())),
            );
        }
        // Nothing else holds the queue: it waits for a free slot.
        if waits.is_empty()
            && (*prefs.no_room_for_claims.get_or_init(|| {
                self.slots_left_for_claims(self.effective_max_active_agents()) == 0
            }) || self
                .agent_schedule_launch_exclusion_in(prefs, number)
                .is_some())
        {
            waits.push(IssueStartWait::new(
                Code::SlotsFull,
                "Waiting for a running issue to finish.",
            ));
        }
    }
}

fn names_missing_tool_sign_in(message: &str) -> bool {
    message.contains("provider_unauthenticated") || message.contains("reauthentication required")
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn monitor(numbers: &[u64]) -> SchedulerState {
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                launch_profiles: vec![serde_json::from_value(
                    serde_json::json!({"agent_id": "codex"}),
                )
                .unwrap()],
                ..SchedulerPrefs::default()
            },
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(numbers, "pm", NOW);
        monitor
    }

    /// Issue #9883: every hold of the planner reaches the row.
    #[test]
    fn a_hold_without_a_sentence_of_its_own_is_told_with_its_reason() {
        let mut monitor = monitor(&[42]);
        monitor.set_autonomous_mode(false);
        let issue = issue(42, "");
        scan_scheduler_candidates(&mut monitor, std::slice::from_ref(&issue), NOW);
        assert_eq!(monitor.start_waits_at(42, NOW), Vec::new());
        monitor
            .pending_effects
            .push(PendingSchedulerEffect::prepared(
                "claim-42",
                0,
                SchedulerEffectPayload::AcquireClaim {
                    issue_number: 42,
                    claim_id: "claim".into(),
                    owner: "host".into(),
                    heartbeat_at: NOW.into(),
                    expires_at: NOW.into(),
                    launched_work_id: None,
                    bundle: Vec::new(),
                },
            ));
        assert!(
            monitor
                .start_waits_at(42, NOW)
                .iter()
                .all(|wait| wait.message != UNNAMED_HOLD),
            "it is starting"
        );

        monitor.pending_effects.clear();
        monitor
            .pending_effects
            .push(PendingSchedulerEffect::prepared(
                "settle-42",
                0,
                SchedulerEffectPayload::SettleMergedIssue {
                    issue_number: 42,
                    pr_number: 7,
                    merge_sha: None,
                    action: MergedIssueSettlementAction::AwaitVerification { unmet: Vec::new() },
                },
            ));
        let waits = monitor.start_waits_at(42, NOW);
        assert_eq!(waits.len(), 1, "{waits:?}");
        assert_eq!(
            waits[0].detail.as_deref(),
            Some("merged_settlement_pending")
        );
    }

    /// A task that was stopped and put back while its pull request waited to
    /// be merged said for good that it starts as soon as a place is free.
    #[test]
    fn an_open_pull_request_is_a_reason_that_is_told() {
        let mut monitor = monitor(&[42]);
        let issue = issue(42, "## Acceptance criteria\n\n- [ ] AC-1: It works.\n");
        scan_scheduler_candidates(&mut monitor, std::slice::from_ref(&issue), NOW);
        let told = |monitor: &SchedulerState| {
            let mut waits = monitor.start_waits_at(42, NOW).into_iter();
            waits.find(|wait| wait.code == IssueStartWaitCode::PullRequestOpen)
        };
        assert_eq!(told(&monitor), None);
        let hold = SchedulerOpenPrHold {
            pr_number: 7,
            lifecycle: "MERGE-CANDIDATE".into(),
            auto_merge_enabled: None,
        };
        monitor.reconcile_open_pr_holds(&BTreeMap::from([(42, Some(hold))]), NOW);
        assert!(monitor.open_pr_launch_held(42));
        let wait = told(&monitor).expect("what holds the start is told");
        assert!(wait.message.starts_with("Its pull request #7 is open"));
        assert_eq!(
            wait.link.as_deref(),
            Some("https://github.com/example/project/pull/7")
        );
        // It needs a fix now, which is an agent's work.
        let later = "2026-12-24T00:01:00Z";
        monitor.reconcile_open_pr_holds(&BTreeMap::from([(42, None)]), later);
        assert_eq!(told(&monitor), None);
    }

    fn codes(monitor: &SchedulerState, number: u64) -> Vec<IssueStartWaitCode> {
        monitor
            .start_waits_at(number, NOW)
            .into_iter()
            .map(|wait| wait.code)
            .collect()
    }

    /// issue-auto-improve-monitor FR-167: after a rename the queue stands under
    /// the old name. Each Issue says so, and nothing moves by itself.
    #[test]
    fn a_queue_under_an_earlier_computer_name_is_named_until_it_is_moved() {
        let mut monitor = monitor(&[41, 42]);
        for number in [41, 42, 43] {
            monitor.record_candidate(issue(number, READY));
        }
        assert!(monitor.queued_under_other_names().is_empty());
        let host = crate::process::current_hostname();
        let queue = monitor.terminal_queues.remove(&host).unwrap();
        monitor.terminal_queues.insert("old-mac".into(), queue);
        assert_eq!(
            monitor.status_view().queued_under_other_names,
            [QueuedUnderOtherName {
                name: "old-mac".into(),
                issue_numbers: vec![41, 42],
            }]
        );
        let waits = monitor.start_waits_at(41, NOW);
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].code, IssueStartWaitCode::QueuedUnderOtherName);
        assert!(waits[0].message.contains("“old-mac”"));
        assert!(monitor.start_waits_at(43, NOW).is_empty());

        assert_eq!(monitor.adopt_terminal_queue("old-mac", NOW), 2);
        assert!(monitor.queued_under_other_names().is_empty());
        assert!(!codes(&monitor, 41).contains(&IssueStartWaitCode::QueuedUnderOtherName));
    }

    const READY: &str = "## Acceptance Criteria\n- [ ] AC-1: works\n";

    /// github-api-budget FR-006: an Issue held by GitHub's limit says so, with
    /// when it goes on.
    #[test]
    fn a_reached_github_limit_is_named_until_it_resets() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut monitor = monitor(&[41]);
        monitor.record_candidate(issue(41, READY));
        let now = parse_rfc3339_utc(NOW).unwrap();
        gwt_core::github_budget::BudgetLedger::global().record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "core".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: now + time::Duration::seconds(300),
            },
            now,
        );
        assert!(!codes(&monitor, 41).contains(&IssueStartWaitCode::GithubLimit));
        gwt_core::github_budget::BudgetLedger::global().record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: now + time::Duration::seconds(600),
            },
            now,
        );
        let waits = monitor.start_waits_at(41, NOW);
        assert_eq!(waits.len(), 1, "{waits:?}");
        assert_eq!(waits[0].code, IssueStartWaitCode::GithubLimit);
        assert_eq!(waits[0].until.as_deref(), Some("2026-12-24T00:05:00Z"));
        assert!(!monitor
            .start_waits_at(41, "2026-12-24T00:05:01Z")
            .iter()
            .any(|wait| wait.code == IssueStartWaitCode::GithubLimit));
    }

    #[test]
    fn low_memory_is_named_instead_of_a_full_queue() {
        let mut monitor = monitor(&[41]);
        monitor.record_candidate(issue(41, READY));
        monitor.set_agent_capacity(crate::agent_capacity::AgentCapacity {
            measurement_complete: true,
            machine_budget: Some(4),
            recommended_worker_limit: 3,
            memory_critical: true,
            ..Default::default()
        });
        assert_eq!(codes(&monitor, 41), [IssueStartWaitCode::MemoryLow]);
    }

    #[test]
    fn a_startable_issue_has_no_reason_and_an_unqueued_one_is_not_waiting() {
        let mut monitor = monitor(&[41]);
        scan_scheduler_candidates(&mut monitor, &[issue(41, READY), issue(42, READY)], NOW);
        assert_eq!(codes(&monitor, 41), []);
        assert_eq!(codes(&monitor, 42), []);
    }

    #[test]
    fn the_projects_gates_are_named_for_every_queued_issue() {
        let mut monitor = monitor(&[41]);
        scan_scheduler_candidates(&mut monitor, &[issue(41, READY)], NOW);
        monitor.set_enabled(false);
        assert_eq!(codes(&monitor, 41), [IssueStartWaitCode::AutoStartStopped]);
        monitor.set_enabled(true);
        monitor.set_gui_connected(false);
        assert_eq!(codes(&monitor, 41), [IssueStartWaitCode::WindowClosed]);
        let row = &monitor.inbox_view_at(NOW)[0];
        assert_eq!(row.start_waits, monitor.start_waits_at(41, NOW));
        let summary = &monitor.agent_status_at(NOW).inbox[0];
        assert_eq!(
            summary.start_waits[0].code,
            IssueStartWaitCode::WindowClosed
        );
    }

    #[test]
    fn an_open_dependency_names_the_issues_it_waits_for() {
        let mut monitor = monitor(&[41, 42]);
        scan_scheduler_candidates(
            &mut monitor,
            &[
                issue(41, READY),
                issue(42, &format!("Blocked-by: #41\n\n{READY}")),
            ],
            NOW,
        );
        let waits = monitor.start_waits_at(42, NOW);
        assert_eq!(waits[0].code, IssueStartWaitCode::Dependency);
        assert_eq!(waits[0].blocked_by, [41]);
        assert_eq!(waits[0].message, "Waiting for #41 to finish.");
    }

    /// FR-040: a parent without work of its own never starts; one with its own
    /// acceptance criteria does, and so does the parent once its Issues close.
    #[test]
    fn a_bare_parent_is_held_while_an_issue_under_it_is_open() {
        let mut monitor = monitor(&[10, 20]);
        let issues = [
            issue(10, "The parent of the redesign."),
            issue(20, READY),
            issue(11, READY),
            issue(21, READY),
        ];
        monitor.observe_issue_parents(&BTreeMap::from([(11, 10), (21, 20)]));
        scan_scheduler_candidates(&mut monitor, &issues, NOW);
        let waits = monitor.start_waits_at(10, NOW);
        assert_eq!(waits[0].code, IssueStartWaitCode::GroupsIssues);
        assert!(waits[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("queue #11 instead"));
        assert_eq!(
            monitor.inbox_item(10).unwrap().state,
            MonitorInboxState::NotReady
        );
        assert_eq!(codes(&monitor, 20), []);
        monitor.observe_issue_parents(&BTreeMap::new());
        scan_scheduler_candidates(&mut monitor, &issues, NOW);
        assert_eq!(
            monitor.inbox_item(10).unwrap().state,
            MonitorInboxState::Queued
        );
    }

    /// What only a person can put right is said in words, with where to do it,
    /// and a project that stands still because of it does not blame an account.
    #[test]
    fn a_task_that_is_not_ready_says_what_to_do() {
        use gwt_git::branch_protection::BranchProtectionStatus as Protection;
        const LATER: &str = "2026-12-24T01:00:00Z";
        let paid = "HTTP 403: Upgrade to GitHub Pro or make this repository public";
        for (body, protection, code, words) in [
            (
                "Fix the export.",
                Protection::Absent,
                IssueStartWaitCode::CriteriaMissing,
                CRITERIA_MISSING,
            ),
            (
                READY,
                Protection::Absent,
                IssueStartWaitCode::BranchProtection,
                PROTECTION_ABSENT,
            ),
            (
                READY,
                Protection::Unreadable("HTTP 403".into()),
                IssueStartWaitCode::BranchProtection,
                PROTECTION_UNREADABLE,
            ),
            (
                READY,
                Protection::Unreadable(paid.into()),
                IssueStartWaitCode::BranchProtection,
                PROTECTION_PAID,
            ),
        ] {
            let mut monitor = monitor(&[41]);
            let issue = issue(41, body);
            scan_scheduler_candidates(&mut monitor, std::slice::from_ref(&issue), NOW);
            monitor.agent_blackout_since = Some(NOW.into());
            monitor.prepare_autonomous_candidate(&issue, &protection, NOW);
            let wait = monitor.start_waits_at(41, NOW).remove(0);
            assert_eq!((wait.code, wait.message.as_str()), (code, words));
            let link = (code == IssueStartWaitCode::BranchProtection)
                .then_some("https://github.com/example/project/settings/branches");
            assert_eq!(wait.link.as_deref(), link);

            let blackout = monitor.agent_blackout_at(LATER).unwrap();
            assert!(blackout.starts_with(NOTHING_READY), "{blackout}");
            assert_eq!(blackout.contains("branch"), link.is_some(), "{blackout}");
        }
    }
}
