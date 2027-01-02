#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerPriorityPosition {
    Head,
    Index(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueLabelAction {
    Add,
    Remove,
}

/// SPEC-1942 command model for `issue.*` and `issue.spec.*` JSON operations.
/// One criterion as `issue.settle` receives it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CriterionJudgment {
    pub id: String,
    pub met: bool,
    pub evidence: String,
    /// The owner's latest message, word for word, when it approves a criterion
    /// that only the owner judges.
    #[serde(default)]
    pub owner_approval: Option<String>,
    /// Who measured a criterion that a measurement proves
    /// (issue-completion-settlement FR-012).
    #[serde(default)]
    pub measured_by: Option<String>,
    /// The implementation or measurement Issue that carries this criterion of
    /// a specification Issue on.
    #[serde(default)]
    pub handed_to: Option<u64>,
}

/// Issue starts that wait for the user (FR-026 and FR-028 of the first-run
/// setup specification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartGateAction {
    Read,
    ProposeFirstOrder { order: String },
    AskAboutOutsideIssue { issue_number: u64, summary: String },
}

/// What `issue.edit` does to an Issue's body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueBodyEdit {
    /// The new body, whole.
    Whole(String),
    /// Replace one passage and leave the rest as it is on GitHub.
    Passage { old: String, new: String },
}

impl IssueBodyEdit {
    /// The body after the edit, or why `current` cannot take it.
    pub(super) fn apply(self, current: &str) -> Result<String, &'static str> {
        match self {
            Self::Whole(body) => Ok(body),
            Self::Passage { old, new } => match current.matches(old.as_str()).count() {
                1 => Ok(current.replacen(old.as_str(), &new, 1)),
                0 => Err(
                    "body_replace.old is not in the current body; read it again with issue.view",
                ),
                _ => Err(
                    "body_replace.old is in the current body more than once; pass a longer passage",
                ),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueCommand {
    SpecReadAll {
        number: u64,
    },
    SpecReadSection {
        number: u64,
        section: String,
    },
    SpecEditSection {
        number: u64,
        section: String,
        file: String,
        expected_sha256: Option<String>,
    },
    SpecEditSectionBody {
        number: u64,
        section: String,
        body: String,
        /// The SHA-256 of the section text the edit was made from.
        expected_sha256: Option<String>,
    },
    SpecEditSectionJson {
        number: u64,
        section: String,
        file: Option<String>,
        replace: bool,
        expected_sha256: Option<String>,
    },
    SpecEditSectionJsonBody {
        number: u64,
        section: String,
        body: String,
        replace: bool,
        expected_sha256: Option<String>,
    },
    SpecList {
        state: Option<String>,
    },
    /// Issue #4146: scan SPEC Issues and report the ones whose `tasks`
    /// section carries task rows with no checkbox, the shape that read as
    /// "all complete" before the completion accounting was fixed.
    SpecAudit {
        state: Option<String>,
    },
    SpecCreate {
        title: String,
        file: String,
        labels: Vec<String>,
    },
    SpecCreateBody {
        title: String,
        body: String,
        labels: Vec<String>,
        theme_check: Option<crate::themes::IssueThemeCheck>,
    },
    SpecCreateJson {
        title: String,
        file: Option<String>,
        labels: Vec<String>,
    },
    SpecCreateJsonBody {
        title: String,
        body: String,
        labels: Vec<String>,
        theme_check: Option<crate::themes::IssueThemeCheck>,
    },
    SpecCreateHelp,
    SpecPull {
        all: bool,
        numbers: Vec<u64>,
    },
    SpecRepair {
        number: u64,
        /// Explicit orphan artifact comments whose payload should be archived.
        archive_comments: Vec<u64>,
        /// Issue #7825: wrap a body without gwt-spec header / sections index
        /// unchanged as the `spec` section before repairing.
        wrap_body: bool,
    },
    /// Issue #4541: run the deterministic SPEC artifact lint and, unless
    /// `snapshot` is off, finalize the Intake Inspection Snapshot with the
    /// lint result and seed the Finding Disposition Ledger from it.
    SpecLint {
        number: u64,
        /// Empty means the default `spec` / `plan` / `tasks` set.
        sections: Vec<String>,
        snapshot: bool,
        directive_epoch: Option<String>,
        phase_slice: Option<String>,
    },
    /// Issue #4541 AC-6: decide whether intake may declare the owner complete
    /// — GitHub-entity readback per section plus a disposition for every
    /// critical finding.
    SpecInspectionComplete {
        number: u64,
    },
    /// Issue #4392 AC-3: rewrite an Issue's cache entry together with its
    /// validation receipt, the state no other operation could restore.
    CacheRepair {
        number: u64,
    },
    SpecRename {
        number: u64,
        title: String,
    },
    View {
        number: u64,
        refresh: bool,
    },
    Comments {
        number: u64,
        refresh: bool,
    },
    LinkedPrs {
        number: u64,
        refresh: bool,
    },
    Create {
        title: String,
        file: String,
        labels: Vec<String>,
    },
    CreateBody {
        title: String,
        body: String,
        labels: Vec<String>,
        owner_check: Option<super::hook::pm_spec_survey::IssueOwnerCheck>,
        theme_check: Option<crate::themes::IssueThemeCheck>,
    },
    /// Issue #3865: update a plain Issue in place. Every field is optional and
    /// only the supplied ones are sent; `body` is a whole-body replacement and
    /// is refused for SPEC Issues, whose body is section-managed.
    Edit {
        number: u64,
        title: Option<String>,
        body: Option<IssueBodyEdit>,
        labels: Option<Vec<String>>,
        /// Issue #9151: the `body_version` that the edit was made from. The
        /// edit is refused when the body has another one by now.
        expected_body_version: Option<String>,
    },
    /// SPEC #4249 FR-001: move a plain or SPEC Issue to closed. `reason`
    /// is the GitHub `state_reason`; `comment` is posted before the close so the
    /// rationale is already on the Issue when it drops out of the Monitor inbox.
    Close {
        number: u64,
        reason: Option<gwt_github::client::IssueCloseReason>,
        comment: Option<String>,
    },
    /// Issue #8528: the Project Manager's certification of one Issue. It is
    /// saved, and the Issue's state follows it.
    Settle {
        number: u64,
        criteria: Vec<CriterionJudgment>,
        confirm_delivered: bool,
    },
    /// SPEC #4249 FR-001: reopen a closed Issue so it returns to readiness
    /// evaluation and can be requeued.
    Reopen {
        number: u64,
        comment: Option<String>,
    },
    Label {
        number: u64,
        action: IssueLabelAction,
        labels: Vec<String>,
        confirm_queue: bool,
        confirm_auto_merge: bool,
    },
    Comment {
        number: u64,
        file: String,
    },
    CommentBody {
        number: u64,
        body: String,
    },
    /// SPEC #3200 Option A: an independent-review agent reports its verdict for a
    /// reviewed SHA. Published to Issues daemon control channel, where
    /// the daemon (trusted) re-judges it against the launch-time criteria.
    MonitorReviewVerdict {
        issue_number: u64,
        reviewed_sha: String,
        verdict_raw: String,
        evidence_review_token: Option<String>,
    },
    MonitorReviewMergedEvidence {
        issue_number: u64,
        pr_number: u64,
        reviewed_sha: String,
        evidence_revision: String,
    },
    MonitorStatus {
        project_root: Option<std::path::PathBuf>,
    },
    MonitorPriorityMove {
        project_root: Option<std::path::PathBuf>,
        expected_priority_order: Option<Vec<u64>>,
        reason: Option<String>,
        number: u64,
        position: SchedulerPriorityPosition,
    },
    MonitorPrioritySet {
        project_root: Option<std::path::PathBuf>,
        expected_priority_order: Option<Vec<u64>>,
        reason: Option<String>,
        issue_numbers: Vec<u64>,
    },
    MonitorQueueAdopt {
        project_root: Option<std::path::PathBuf>,
        terminal: String,
    },
    MonitorQueueList {
        project_root: Option<std::path::PathBuf>,
        terminal: Option<String>,
    },
    MonitorSchedule {
        project_root: Option<std::path::PathBuf>,
        action: crate::scheduler::AgentScheduleAction,
    },
    /// What waits for the user's own answer before an Issue may start.
    MonitorStartGate {
        project_root: Option<std::path::PathBuf>,
        action: StartGateAction,
    },
    /// What is broken for the project's users (pm-agent FR-221).
    MonitorIncident {
        project_root: Option<std::path::PathBuf>,
        action: crate::scheduler::IncidentAction,
    },
    /// Issue #8951: areas and shared items of the members in one worktree.
    MonitorAssignment {
        project_root: Option<std::path::PathBuf>,
        action: crate::assignment_scope::AssignmentScopeAction,
    },
    MonitorSwitch {
        project_root: Option<std::path::PathBuf>,
        action: crate::scheduler::AgentSwitchAction,
    },
    MonitorSwitchAck {
        operation_id: String,
        head: String,
        work_id: String,
        board_entry_id: String,
        resume_condition: Option<crate::scheduler::AgentSwitchResumeCondition>,
    },
    MonitorQueuePush {
        project_root: Option<std::path::PathBuf>,
        issue_numbers: Vec<u64>,
        position: Option<usize>,
        force: bool,
        agent_member_id: Option<String>,
        settings: crate::scheduler::IssueWorkSettingsChange,
    },
    MonitorQueueRemove {
        project_root: Option<std::path::PathBuf>,
        expected_queue_order: Option<Vec<u64>>,
        issue_numbers: Vec<u64>,
        all_terminals: bool,
    },
    MonitorQueueMove {
        project_root: Option<std::path::PathBuf>,
        expected_queue_order: Option<Vec<u64>>,
        number: u64,
        position: usize,
    },
    MonitorQueueDemote {
        project_root: Option<std::path::PathBuf>,
        expected_urgent_queue_token: Option<String>,
        number: u64,
    },
    MonitorConfigSet {
        project_root: Option<std::path::PathBuf>,
        expected_config_token: Option<String>,
        enabled: Option<bool>,
        autonomous_mode: Option<bool>,
        max_active: Option<usize>,
        /// Explicitly clear the manual concurrency override.
        max_active_auto: bool,
        /// Issue #3917 AC-5: explicit auto-close override (`None` leaves the
        /// stored value untouched).
        auto_close_merged_issues: Option<bool>,
        /// Issue #3923 AC-5: switch the saved launch profile's agent.
        launch_agent: Option<String>,
        /// Issue #4037 AC-5: raise (`true`, recorded as a manual drain) or
        /// clear (`false`) the non-destructive update drain.
        update_drain: Option<crate::SchedulerUpdateDrainControl>,
    },
    /// SPEC #3914 FR-011: read the launch candidate pool and provider holds.
    MonitorProfiles {
        project_root: Option<std::path::PathBuf>,
    },
    /// SPEC #3200 FR-031: what each merge without a person stood on.
    MonitorMergeRecords {
        project_root: Option<std::path::PathBuf>,
        issue_number: Option<u64>,
    },
    /// Issue #9161: how long tasks take, from their recorded times.
    MonitorTiming {
        project_root: Option<std::path::PathBuf>,
    },
    /// launch-resolver FR-036: how each tool does, and how likely the draw
    /// takes it now.
    MonitorTools {
        project_root: Option<std::path::PathBuf>,
    },
    /// SPEC #3914 FR-011: replace the launch candidate pool whole (idempotent).
    MonitorProfilesSet {
        project_root: Option<std::path::PathBuf>,
        expected_profiles_token: Option<String>,
        /// Issue #4079 AC-3: sparse elements, so an omitted field inherits the
        /// saved candidate's value instead of resetting to `Default`.
        profiles: Vec<crate::SchedulerLaunchProfilePatch>,
        usage_threshold_percent: Option<u8>,
    },
    /// SPEC-3431 FR-006: the PM's launch instruction — move the issue to the
    /// priority head and ask for one immediate scan. Never launches directly.
    MonitorLaunchNow {
        project_root: Option<std::path::PathBuf>,
        number: u64,
        /// Issue #8950: names one instruction, so its replay never launches again.
        reservation_id: Option<String>,
        /// Issue #8950: the only member this instruction may start.
        agent_member_id: Option<String>,
        expected_priority_order: Option<Vec<u64>>,
        expected_queue_order: Option<Vec<u64>>,
    },
    /// SPEC-3431 FR-033: the PM's stop instruction — revoke one launch's
    /// authority and slot without requeueing or relaunching it.
    ///
    /// The identity components are optional on the wire and required against
    /// the live state: a materializing launch is identified by its delivery, a
    /// running one by its window. Omitting a component the monitor holds is a
    /// mismatch, not a wildcard.
    MonitorStop {
        project_root: Option<std::path::PathBuf>,
        number: u64,
        reason: String,
        remove_from_queue: bool,
        claim_id: Option<String>,
        delivery_id: Option<String>,
        window_id: Option<String>,
    },
    /// Issue #9165: ask one seat to save its work first. The seat ends once the
    /// saved work was verified, and stays when it gives no answer.
    MonitorStopAfterSave {
        project_root: Option<std::path::PathBuf>,
        number: u64,
        reason: String,
    },
    /// SPEC-3431 FR-029〜031: revoke one launch and requeue its issue at the
    /// head so the currently saved launch profile picks it up.
    ///
    /// Same identity contract as [`Self::MonitorStop`]; the difference is the
    /// outcome, not the gate.
    MonitorFailover {
        project_root: Option<std::path::PathBuf>,
        number: u64,
        reason: String,
        claim_id: Option<String>,
        delivery_id: Option<String>,
        window_id: Option<String>,
    },
    /// Issue #3645 / #3628: release the failure holding one issue out of the
    /// queue, for rows that have no live launch left to identify.
    ///
    /// Carries no identity components, and that is the point: `agent_failed`
    /// rows lost their launch, so every operation that resolves one refuses
    /// them. The state layer still fails closed on anything a launch owns.
    MonitorRequeue {
        project_root: Option<std::path::PathBuf>,
        number: u64,
        reason: String,
        force: bool,
    },
    /// Record who verifies each remaining external criterion of a settled delivery.
    MonitorVerificationDeclare {
        project_root: Option<std::path::PathBuf>,
        number: u64,
        criteria: Vec<(String, String)>,
    },
    /// Issue #3923 AC-1: every provider-wide quota hold in force, with the
    /// evidence it was formed from.
    MonitorQuotaHoldList {
        project_root: Option<std::path::PathBuf>,
    },
    /// Issue #3883 AC-6: put the still-running agent windows back under slot
    /// accounting. Additive only — no pane is closed and no slot is taken
    /// away — so it is safe to run against a project mid-flight.
    /// Issue #4084 AC-5: release idle launched windows on the operator's
    /// authority, or (with `dry_run`) report only what would be released.
    MonitorReleaseIdle {
        project_root: Option<std::path::PathBuf>,
        number: Option<u64>,
        dry_run: bool,
    },
    MonitorReconcile {
        project_root: Option<std::path::PathBuf>,
    },
    /// Issue #3923 AC-1: release one provider's quota hold on the operator's
    /// authority. The release is a durable fence, so a process that still
    /// holds the hold in memory cannot re-stamp it.
    MonitorQuotaHoldClear {
        project_root: Option<std::path::PathBuf>,
        provider: String,
        reason: String,
    },
    /// Issue #3844: a launched agent declares (or clears) that it is waiting,
    /// so Issues does not mistake the silence for a stall. `number`
    /// defaults to the launch context's owner Issue.
    MonitorWait {
        project_root: Option<std::path::PathBuf>,
        number: Option<u64>,
        reason: Option<String>,
        resume_condition: Option<String>,
        clear: bool,
    },
    /// Issue #4286 AC-1/AC-2: the PM invalidates one wait declaration whose
    /// condition no longer holds. `by` defaults to the calling session.
    MonitorWaitInvalidate {
        project_root: Option<std::path::PathBuf>,
        number: u64,
        reason: String,
        by: Option<String>,
    },
    /// Issue #3478 (AC-9): list the questions autonomous executions are parked
    /// on, so a human can see what is blocking the queue.
    MonitorQuestions {
        project_root: Option<std::path::PathBuf>,
    },
    /// Issue #3478 (AC-5): register a human answer for one parked question.
    MonitorQuestionAnswer {
        project_root: Option<std::path::PathBuf>,
        handoff_id: String,
        answer: String,
    },
}

/// SPEC-1942 command model for `pr.*` JSON operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrCommand {
    /// Narrow Ready-creation path backed by exact canonical GitHub CI.
    CreateFromCi(crate::cli::pr::ci_delivery::CiCreateRequest),
    Current,
    /// Independent canonical-record/remote-head diagnostic; never admits a PR mutation.
    HeadCheck {
        base: String,
        head: Option<String>,
    },
    /// The owner records that this pull request, from another branch than its
    /// work branch, delivers its Issue (issue-monitor-autonomous-mode FR-181).
    ReviewTargetRecord {
        number: u64,
    },
    /// `pr.list` with the optional PM thresholds from Issue #3868 (AC-5 /
    /// AC-6); `None` keeps the crate defaults.
    List {
        stale_after_hours: Option<i64>,
        escalate_after_cycles: Option<u32>,
        /// Issue #3891: bypass the TTL cache. SPEC #4093 FR-008: the budget
        /// throttle still applies; see `force_reason`.
        refresh: bool,
        /// Issue #3891 AC-2: heavy fields to hydrate; `None` keeps the crate
        /// default (checks, no body).
        include: Option<gwt_git::PrInventoryInclude>,
        /// SPEC #4093 FR-008: one-step override of the reserve / burst
        /// throttle, with the reason. Never bypasses an open refusal window.
        force_reason: Option<String>,
    },
    Create {
        base: String,
        head: Option<String>,
        title: String,
        file: String,
        labels: Vec<String>,
        draft: bool,
    },
    CreateBody {
        base: String,
        head: Option<String>,
        title: String,
        body: String,
        labels: Vec<String>,
        draft: bool,
    },
    Edit {
        number: u64,
        base: Option<String>,
        title: Option<String>,
        file: Option<String>,
        add_labels: Vec<String>,
    },
    EditBody {
        number: u64,
        base: Option<String>,
        title: Option<String>,
        body: Option<String>,
        add_labels: Vec<String>,
    },
    View {
        number: u64,
    },
    Ready {
        number: u64,
    },
    Close {
        number: u64,
        comment: Option<String>,
    },
    /// SPEC #3835 AC-15: merge the base branch into the PR head so a `BEHIND`
    /// PR can reach `MERGEABLE`. The PM's only way out of `BEHIND`; a conflict
    /// refuses instead of resolving anything.
    UpdateBranch {
        number: u64,
    },
    Comment {
        number: u64,
        file: String,
    },
    CommentBody {
        number: u64,
        body: String,
    },
    Reviews {
        number: u64,
    },
    ReviewThreads {
        number: u64,
    },
    ReviewThreadsReplyAndResolve {
        number: u64,
        file: String,
    },
    ReviewThreadsReplyAndResolveBody {
        number: u64,
        body: String,
        thread_id: Option<String>,
    },
    Checks {
        number: u64,
    },
}
