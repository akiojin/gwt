//! Runtime failure and screen policy shared by the physical project owner and read-only GUI adapters.
use gwt_core::timestamp::UtcTimestamp;
pub use gwt_terminal::pane::screen_tail_text;

use crate as gwt;

pub const AGENT_ERROR_TAIL_MAX_CHARS: usize = 240;
const EXACT_RESUME_FAILURE_SIGNATURE: &str = "No conversation found with session ID";
const PROVIDER_ERROR_PREFIX: &str = "Error: ";
const RESUME_WRITER_CONFLICT_OUTER_PREFIX: &str = "Failed to resume session from ";
const RESUME_WRITER_CONFLICT_PREFIX: &str = "thread/resume failed during TUI bootstrap:";
const RESUME_WRITER_CONFLICT_SUFFIX: &str = "already has an active writer";
const RESUME_WRITER_CONFLICT_CODE: &str = "(code -32600)";

fn marker_is_inside_double_quotes(line: &str, marker_offset: usize) -> bool {
    let mut quoted = false;
    let mut escaped = false;
    for byte in line[..marker_offset].bytes() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' => escaped = true,
            b'"' => quoted = !quoted,
            _ => {}
        }
    }
    quoted
}

fn resume_writer_conflict_outer_offset(line: &str) -> Option<usize> {
    let anchored_provider_output = |offset: usize| {
        let output = &line[offset..];
        if output.starts_with(RESUME_WRITER_CONFLICT_OUTER_PREFIX) {
            Some(offset)
        } else {
            output
                .strip_prefix(PROVIDER_ERROR_PREFIX)
                .filter(|detail| detail.starts_with(RESUME_WRITER_CONFLICT_OUTER_PREFIX))
                .map(|_| offset + PROVIDER_ERROR_PREFIX.len())
        }
    };

    let trimmed = line.trim_start();
    let leading_whitespace = line.len() - trimmed.len();
    anchored_provider_output(leading_whitespace).or_else(|| {
        let last_output = " — last output: ";
        let output_offset = line.find(last_output)? + last_output.len();
        anchored_provider_output(output_offset)
    })
}

/// Classify a typed failure out of an agent's exit detail.
///
/// The two exit-detail causes are checked in this order because they answer
/// different questions. A provider quota block is a property of the account
/// and applies to any session mode, so it is tested first; the late-resume
/// writer race can only happen while resuming. Screen-only onboarding prompts
/// are classified separately from this exit-detail path.
pub fn classify_scheduler_failure(
    detail: &str,
    session_mode: gwt_agent::SessionMode,
) -> Option<gwt::SchedulerFailure> {
    if let Some(failure) = classify_provider_usage_limit(detail) {
        return Some(failure);
    }
    classify_resume_writer_conflict(detail, session_mode)
}

/// Issue #3616: the provider stated it is out of quota.
///
/// Detection lives in `gwt_core::usage` because the message formats and their
/// reset clauses are provider domain knowledge, not runtime-event knowledge.
/// The host's local offset anchors the observation: both providers print a
/// local wall clock with no offset, so the machine running the agent is the
/// only anchor available.
pub fn classify_provider_usage_limit(detail: &str) -> Option<gwt::SchedulerFailure> {
    let notice = gwt_core::usage::detect_provider_limit_notice(detail, UtcTimestamp::now())?;
    Some(provider_usage_limit_failure(&notice, None, None))
}

/// `pane_agent_id` is the agent the pane is actually running, and it wins over
/// the notice's own wording: Claude's weekly-limit text names no provider at
/// all, and mis-attributing the block would tell the PM the wrong account is
/// out.
pub fn provider_usage_limit_failure(
    notice: &gwt_core::usage::ProviderLimitNotice,
    pane_agent_id: Option<&str>,
    evidence: Option<gwt::SchedulerProviderQuotaHoldEvidence>,
) -> gwt::SchedulerFailure {
    gwt::SchedulerFailure::ProviderUsageLimit {
        provider: provider_label(notice, pane_agent_id),
        resets_at: notice.resets_at.map(UtcTimestamp::to_rfc3339_seconds),
        evidence: evidence.map(Box::new),
    }
}

/// Issue #7841: keep a usage limit a session just hit under the pool account
/// the session runs on, so Accounts can show when that account last hit its
/// limit and when it said access returns. Any other failure records nothing.
pub fn account_limit_for(
    session: &gwt_agent::Session,
    failure: &crate::SchedulerFailure,
    detected_at: UtcTimestamp,
) -> Option<gwt_core::usage::account_limits::AccountLimit> {
    let crate::SchedulerFailure::ProviderUsageLimit { resets_at, .. } = failure else {
        return None;
    };
    // A model server uses up no plan of the tool's maker.
    if (session.execution_account.as_ref()).is_some_and(|account| account.is_model_server()) {
        return None;
    }
    let provider = quota_provider(Some(session.agent_id.command()))?;
    Some(gwt_core::usage::account_limits::AccountLimit {
        provider,
        account_id: session.execution_account.as_ref().map_or_else(
            || provider.agent_command().to_string(),
            |account| account.account_id.clone(),
        ),
        observation: gwt_core::usage::LimitObservation {
            detected_at,
            resets_at: resets_at.as_deref().and_then(UtcTimestamp::parse_rfc3339),
        },
    })
}

/// Record [`account_limit_for`] in the host's account limit file.
pub fn record_account_limit(
    session: &gwt_agent::Session,
    failure: &crate::SchedulerFailure,
    detected_at: UtcTimestamp,
) {
    let Some(limit) = account_limit_for(session, failure, detected_at) else {
        return;
    };
    let path = gwt_core::usage::account_limits::account_limits_path();
    if let Err(error) = gwt_core::usage::account_limits::record_account_limit(&path, limit) {
        tracing::warn!(%error, path = %path.display(), "the account's usage limit could not be recorded");
    }
}

/// Name the sign-in that an agent's request to sign in again is about, and keep
/// a new one for every project of this computer.
pub fn note_lost_sign_in(
    session: &gwt_agent::Session,
    failure: &mut crate::SchedulerFailure,
    notice: Option<SignInNotice>,
    is_new: bool,
) {
    let crate::SchedulerFailure::ProviderAuthenticationRequired { lost, .. } = failure else {
        return;
    };
    *lost = notice
        .zip(crate::sign_in_losses::home_of(session))
        .map(|(notice, (tool, home))| crate::sign_in_losses::LostSignIn {
            tool: tool.into(),
            home,
            since: notice.since.to_rfc3339_millis(),
        });
    if let (true, Some(lost)) = (is_new, lost.clone()) {
        let started_at = session.created_at;
        super::owner::spawn_owner_worker(move || crate::sign_in_losses::record(&lost, started_at));
    }
}

/// The agent id to report as the exhausted account, falling back to the
/// notice's hint and finally to `unknown` — never to a guess.
pub fn provider_label(
    notice: &gwt_core::usage::ProviderLimitNotice,
    pane_agent_id: Option<&str>,
) -> String {
    if let Some(agent_id) = pane_agent_id
        .map(str::trim)
        .filter(|agent_id| !agent_id.is_empty())
    {
        return agent_id.to_string();
    }
    notice
        .provider
        .map_or("unknown", gwt_core::usage::UsageProvider::agent_command)
        .to_string()
}

/// Classify the provider's exact late-resume writer race without promoting
/// unrelated launch failures that happen to mention a writer.
fn classify_resume_writer_conflict(
    detail: &str,
    session_mode: gwt_agent::SessionMode,
) -> Option<gwt::SchedulerFailure> {
    if session_mode != gwt_agent::SessionMode::Resume {
        return None;
    }
    detail.lines().find_map(|line| {
        let outer_offset = resume_writer_conflict_outer_offset(line)?;
        let prefix_offset =
            outer_offset + line[outer_offset..].find(RESUME_WRITER_CONFLICT_PREFIX)?;
        if marker_is_inside_double_quotes(line, prefix_offset) {
            return None;
        }
        let after_prefix = prefix_offset + RESUME_WRITER_CONFLICT_PREFIX.len();
        let writer_offset =
            after_prefix + line[after_prefix..].find(RESUME_WRITER_CONFLICT_SUFFIX)?;
        if marker_is_inside_double_quotes(line, writer_offset) {
            return None;
        }
        let after_writer = writer_offset + RESUME_WRITER_CONFLICT_SUFFIX.len();
        let code_offset = after_writer + line[after_writer..].find(RESUME_WRITER_CONFLICT_CODE)?;
        if marker_is_inside_double_quotes(line, code_offset) {
            return None;
        }
        Some(gwt::SchedulerFailure::ResumeWriterConflict {
            holder_window_id: None,
        })
    })
}

/// Compose the persistent window detail for an errored agent process from the
/// plain exit detail and the final screen tail. Pure so the classification is
/// unit-testable without a PTY.
pub fn compose_agent_error_detail(base: Option<String>, tail: Option<&str>) -> Option<String> {
    tagged_agent_error_detail(base, tail).0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentErrorDetailKind {
    Generic,
    RecognizedActionable,
}

pub(crate) fn codex_windows_sandbox_startup_error(output: &str) -> Option<String> {
    let signature =
        "Could not read Windows sandbox configuration and requirements from the app server.";
    // Codex pre-wraps its history lines to the current terminal width.
    let matches_signature = output.match_indices("Could").any(|(start, _)| {
        let mut words = output[start..].split_whitespace();
        signature
            .split_whitespace()
            .all(|word| words.next() == Some(word))
    });
    matches_signature.then(|| {
        format!(
            "Agent startup failed: {signature}; {}",
            gwt_agent::TRANSIENT_LAUNCH_RETRY_HINT
        )
    })
}

fn tagged_agent_error_detail(
    base: Option<String>,
    tail: Option<&str>,
) -> (Option<String>, AgentErrorDetailKind) {
    use AgentErrorDetailKind::{Generic, RecognizedActionable};
    let tail = tail.map(str::trim).filter(|tail| !tail.is_empty());
    let Some(tail) = tail else {
        return (base, Generic);
    };
    // Issue #3490: several Codex agents initializing the shared `~/.codex`
    // state directory at once lose the SQLite race, and the provider's answer
    // is a nested stack trace that tells the operator nothing actionable.
    // Checked before truncation because the lock refusal is the tail of a long
    // path-heavy message and would be cut off. The replacement carries the
    // transient-retry hint, so Issues requeues without spending an
    // attempt on host contention.
    if gwt_agent::is_codex_shared_state_lock_failure(tail) {
        return (
            Some(gwt_agent::codex_shared_state_lock_detail()),
            RecognizedActionable,
        );
    }
    if let Some(detail) = codex_windows_sandbox_startup_error(tail) {
        return (Some(detail), RecognizedActionable);
    }
    // Issue #4445: an npm shim whose target executable was renamed away by the
    // provider's auto-update reports a localized shell message and a bare exit
    // status. The path it could not find is the whole diagnosis, and it is at
    // the head of the tail, so it is named before truncation can drop it.
    if let Some(named) = gwt_agent::missing_launcher_binary_detail(tail) {
        return (Some(named), RecognizedActionable);
    }
    let tail: String = if tail.chars().count() > AGENT_ERROR_TAIL_MAX_CHARS {
        let mut truncated: String = tail.chars().take(AGENT_ERROR_TAIL_MAX_CHARS).collect();
        truncated.push('…');
        truncated
    } else {
        tail.to_string()
    };
    if tail.contains(EXACT_RESUME_FAILURE_SIGNATURE) {
        return (
            Some(
                "Exact session restore failed. The agent no longer has this conversation; \
             use Continue work to start a new conversation with handoff context."
                    .to_string(),
            ),
            RecognizedActionable,
        );
    }
    let detail = match base {
        Some(base) if !base.is_empty() => Some(format!("{base} — last output: {tail}")),
        _ => Some(format!("Agent exited — last output: {tail}")),
    };
    (detail, Generic)
}

pub(crate) struct OrdinaryAgentErrorDetail {
    base_detail: Option<String>,
    observed_at: gwt_core::timestamp::UtcTimestamp,
}

impl OrdinaryAgentErrorDetail {
    /// Refine display text only; the first exit's policy and Monitor audit remain authoritative.
    pub(crate) fn promote(
        &self,
        final_screen: &str,
        agent_id: Option<&str>,
        released_quota_notice: Option<&gwt_core::usage::ProviderLimitNotice>,
    ) -> Option<String> {
        if crate::window_state::approval_prompt_fingerprint(
            approval_provider(agent_id),
            final_screen,
        )
        .is_some()
        {
            return None;
        }
        let haystack = format!(
            "{}\n{}",
            self.base_detail.as_deref().unwrap_or_default(),
            final_screen
        );
        if gwt_core::usage::detect_provider_limit_notice(&haystack, self.observed_at)
            .filter(|notice| notice.provider == quota_provider(agent_id))
            .filter(|notice| released_quota_notice != Some(notice))
            .is_some()
        {
            return None;
        }
        let tail = screen_tail_text(final_screen, 3, " ")?;
        tagged_agent_error_detail(self.base_detail.clone(), Some(&tail)).0
    }
}

pub fn scheduler_launch_failed_payload(
    issue_number: u64,
    message: &str,
    delivery_id: Option<&str>,
    materializer_id: Option<&str>,
    session_mode: gwt_agent::SessionMode,
) -> serde_json::Value {
    scheduler_launch_failed_payload_with_retryability(
        issue_number,
        message,
        delivery_id,
        materializer_id,
        session_mode,
        true,
    )
}

pub fn scheduler_launch_failed_payload_with_retryability(
    issue_number: u64,
    message: &str,
    delivery_id: Option<&str>,
    materializer_id: Option<&str>,
    session_mode: gwt_agent::SessionMode,
    retryable: bool,
) -> serde_json::Value {
    let mut launch_failed = serde_json::json!({
        "issue_number": issue_number,
        "message": message,
    });
    if let Some(delivery_id) = delivery_id {
        launch_failed["delivery_id"] = serde_json::json!(delivery_id);
    }
    if let Some(materializer_id) = materializer_id {
        launch_failed["materializer_id"] = serde_json::json!(materializer_id);
    }
    if !retryable {
        launch_failed["retryable"] = serde_json::json!(false);
    }
    if let Some(failure) = retryable
        .then(|| classify_scheduler_failure(message, session_mode))
        .flatten()
    {
        launch_failed["failure"] =
            serde_json::to_value(failure).expect("Issues failure serializes");
    }
    serde_json::json!({ "launch_failed": launch_failed })
}

pub fn scheduler_agent_failed_payload(
    window_id: &str,
    message: &str,
    issue_number_hint: Option<u64>,
    session_mode: gwt_agent::SessionMode,
) -> serde_json::Value {
    let failure = classify_scheduler_failure(message, session_mode);
    scheduler_agent_failed_payload_with_failure(
        window_id,
        message,
        issue_number_hint,
        failure.as_ref(),
    )
}

pub fn scheduler_agent_failed_from_launch_payload(
    window_id: &str,
    message: &str,
    source: &gwt::runtime_daemon_events::SchedulerAgentFailureSource,
    failure: Option<&gwt::SchedulerFailure>,
) -> serde_json::Value {
    let mut legacy = scheduler_agent_failed_payload_with_failure(window_id, message, None, failure);
    let mut agent_failed = legacy["agent_failed"].take();
    agent_failed["source"] =
        serde_json::to_value(source).expect("captured agent failure source serializes");
    serde_json::json!({ "agent_failed_from_launch": agent_failed })
}

pub fn scheduler_agent_failed_payload_with_failure(
    window_id: &str,
    message: &str,
    issue_number_hint: Option<u64>,
    failure: Option<&gwt::SchedulerFailure>,
) -> serde_json::Value {
    let mut agent_failed = serde_json::json!({
        "window_id": window_id,
        "message": message,
    });
    if let Some(issue_number) = issue_number_hint {
        agent_failed["issue_number"] = serde_json::json!(issue_number);
    }
    if let Some(failure) = failure {
        agent_failed["failure"] = serde_json::to_value(failure).expect("Issues failure serializes");
    }
    serde_json::json!({ "agent_failed": agent_failed })
}

/// One capacity retry belongs to the Session, including an exact pane replacement.
pub(crate) struct ProviderCapacityResume {
    pub(crate) window_id: String,
    pub(crate) incarnation: u64,
    pub(crate) binding: gwt_agent::SessionExecutionBinding,
    pub(crate) due: Option<std::time::Instant>,
    pub(crate) input_revision: Option<u64>,
    pub(crate) attempted: bool,
    pub(crate) permit: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Per-incarnation runtime policy owned beside the physical PTY. GUI caches
/// never carry the leases, grants or process handles that apply its effects.
#[derive(Clone, Default)]
pub struct RuntimePolicyState {
    pub pending_account_post: Option<std::sync::Arc<()>>,
    pub restart_account_dialog: bool,
    pub approval: Option<ApprovalPromptState>,
    pub approval_settle_at: Option<std::time::Instant>,
    pub quota_candidate_since: Option<gwt_core::timestamp::UtcTimestamp>,
    /// The CLI itself reported that the limit ended its turn. The next hook of
    /// a turn takes it back.
    pub quota_refusal_reported: bool,
    pub quota_hold: Option<crate::SchedulerFailure>,
    pub released_quota_notice: Option<gwt_core::usage::ProviderLimitNotice>,
    pub api_error: Option<gwt_core::usage::ProviderApiError>,
    /// The agent went on after this error, whose words may stay on the screen.
    /// It counts again once the CLI reports that a turn failed.
    pub released_api_error: Option<gwt_core::usage::ProviderApiError>,
    /// The request to sign in again that stands on the screen.
    pub sign_in_notice: Option<SignInNotice>,
    pub recoverable_error: bool,
    pub last_heartbeat: Option<gwt_core::timestamp::UtcTimestamp>,
}

/// How long an answered request to sign in again may stay on the screen until
/// it counts as asked again.
const SIGN_IN_ANSWER_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Copy)]
pub struct SignInNotice {
    pub since: gwt_core::timestamp::UtcTimestamp,
    /// Something was sent to the agent after it, and so many such requests
    /// were on the screen then.
    pub answered: Option<(std::time::Instant, usize)>,
}

impl SignInNotice {
    pub fn answer(&mut self, now: std::time::Instant, screen: &str) {
        let shown = gwt_core::usage::limit_notice::count_provider_auth_notices(screen);
        self.answered = Some((now, shown));
    }

    /// When an answered request that still stands counts as asked again.
    pub fn due(&self) -> Option<std::time::Instant> {
        self.answered.map(|(at, _)| at + SIGN_IN_ANSWER_GRACE)
    }

    fn is_answered(&self, now: std::time::Instant, screen: &str) -> bool {
        self.answered.is_some_and(|(at, shown)| {
            now < at + SIGN_IN_ANSWER_GRACE
                && gwt_core::usage::limit_notice::count_provider_auth_notices(screen) <= shown
        })
    }
}

impl RuntimePolicyState {
    pub fn retry_account_escalation(
        &mut self,
        episode: std::time::Instant,
        now: std::time::Instant,
    ) {
        if self
            .approval
            .is_some_and(|p| p.account_dialog_since == Some(episode) && !p.resolution_started)
        {
            self.approval_settle_at = Some(now + std::time::Duration::from_secs(5));
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct ApprovalPromptState {
    pub account_dialog_since: Option<std::time::Instant>,
    /// Waits for a person's choice about usage credits (Issue #9052).
    pub usage_credits: bool,
    pub active_fingerprint: Option<u64>,
    pub resolving_fingerprint: Option<u64>,
    pub resolution_started: bool,
}

pub(crate) const USAGE_CREDITS_CHOICE_DETAIL: &str =
    "Claude Code asks whether to use usage credits, which can cost money. Answer it in the terminal; gwt does not answer it.";

pub struct ExitPolicyInput<'a> {
    pub window_id: &'a str,
    pub preset: crate::WindowPreset,
    pub agent_id: Option<&'a str>,
    pub has_agent_session: bool,
    /// The PM starts again by itself, so its exit is never shown as cut off.
    pub is_pm: bool,
    pub raw_status: crate::WindowProcessStatus,
    pub hook_state: Option<crate::WindowProcessStatus>,
    pub exit_confirmed: bool,
    pub exact_incarnation: bool,
    pub detail: Option<String>,
    pub final_screen: Option<&'a str>,
    pub accounts: &'a [gwt_core::usage::ProviderUsage],
    pub now: gwt_core::timestamp::UtcTimestamp,
}

pub struct ExitPolicyOutcome {
    pub status: crate::WindowProcessStatus,
    pub detail: Option<String>,
    pub auto_close: bool,
    pub keep_recovery: bool,
    pub quota_hold: Option<crate::SchedulerFailure>,
    pub clear_hook: bool,
    pub(crate) ordinary_error_detail: Option<OrdinaryAgentErrorDetail>,
}

pub fn approval_provider(agent_id: Option<&str>) -> crate::window_state::ApprovalPromptProvider {
    use crate::window_state::ApprovalPromptProvider;
    match agent_id.and_then(gwt_agent::resolve_agent_id) {
        Some(gwt_agent::AgentId::Codex) => ApprovalPromptProvider::Codex,
        Some(gwt_agent::AgentId::ClaudeCode) => ApprovalPromptProvider::ClaudeCode,
        _ => ApprovalPromptProvider::Unsupported,
    }
}

pub fn quota_provider(agent_id: Option<&str>) -> Option<gwt_core::usage::UsageProvider> {
    use crate::window_state::ApprovalPromptProvider;
    use gwt_core::usage::UsageProvider;
    match approval_provider(agent_id) {
        ApprovalPromptProvider::Codex => Some(UsageProvider::Codex),
        ApprovalPromptProvider::ClaudeCode => Some(UsageProvider::ClaudeCode),
        ApprovalPromptProvider::Unsupported => None,
    }
}

pub fn composed_policy_status(
    state: &RuntimePolicyState,
    raw_status: crate::WindowProcessStatus,
    preset: crate::WindowPreset,
    hook_state: Option<crate::WindowProcessStatus>,
    has_agent_session: bool,
) -> crate::WindowProcessStatus {
    let composed = crate::window_state::compose_window_state_with_approval_wait(
        raw_status,
        preset,
        hook_state,
        has_agent_session,
        state.approval.is_some(),
    );
    let composed =
        crate::window_state::apply_provider_quota_block(composed, state.quota_hold.is_some());
    crate::window_state::apply_provider_api_error_block(composed, state.api_error.is_some())
}

/// Why an agent that `api_error` stopped waits. The error stays on the screen
/// until the agent goes on, and is told for as long.
pub fn api_error_detail(state: &RuntimePolicyState, agent_id: Option<&str>) -> Option<String> {
    let error = state.api_error.as_ref()?;
    let signs_in = agent_id.is_some_and(|agent_id| {
        error.summary == crate::scheduler::provider_reauthentication_required_message(agent_id)
    });
    Some(if signs_in {
        error.summary.clone()
    } else {
        gwt_core::usage::describe_provider_api_error(error, agent_id)
    })
}

const ENDED_MID_TURN: &str = "The agent ended before it finished its turn";

/// The existing exact-exit decision, separated from physical retirement so a
/// retained diagnostic pane and a clean auto-close use one classification.
pub fn classify_exit(
    state: &mut RuntimePolicyState,
    input: ExitPolicyInput<'_>,
) -> ExitPolicyOutcome {
    use crate::WindowState::{Error, Interrupted, Running, Stopped, Waiting};
    let is_agent = crate::window_state::uses_agent_hook_state(input.preset);
    let approval_active = state.approval.is_some()
        || (input.raw_status == Error
            && input.final_screen.is_some_and(|screen| {
                crate::window_state::approval_prompt_fingerprint(
                    approval_provider(input.agent_id),
                    screen,
                )
                .is_some()
            }));
    let mut detail = if approval_active && input.raw_status == Error {
        Some("Agent approval prompt ended unexpectedly".to_string())
    } else {
        input.detail
    };
    let quota_match =
        if input.exit_confirmed && is_agent && matches!(input.raw_status, Error | Stopped) {
            let haystack = format!(
                "{}\n{}",
                detail.as_deref().unwrap_or_default(),
                input.final_screen.unwrap_or_default()
            );
            gwt_core::usage::detect_provider_limit_notice(&haystack, input.now)
                .filter(|notice| notice.provider == quota_provider(input.agent_id))
                .filter(|notice| state.released_quota_notice.as_ref() != Some(notice))
                .map(|notice| (notice, haystack))
        } else {
            None
        };
    state.quota_hold = quota_match.as_ref().map(|(notice, screen)| {
        let evidence = crate::SchedulerProviderQuotaHoldEvidence::screen_notice(
            &input.now.to_rfc3339_millis(),
            input.window_id,
            screen,
        )
        .with_poller(input.agent_id, input.accounts);
        provider_usage_limit_failure(notice, input.agent_id, Some(evidence))
    });
    let keep_recovery = !input.exit_confirmed
        || quota_match.is_some()
        || (input.raw_status == Error
            && input.has_agent_session
            && is_agent
            && (input
                .hook_state
                .is_some_and(crate::window_state::is_live_agent_hook_state)
                || state.recoverable_error));
    let mut ordinary_error_detail = None;
    if let Some((notice, _)) = &quota_match {
        detail = Some(gwt_core::usage::describe_provider_limit_notice(
            notice,
            Some(provider_label(notice, input.agent_id).as_str()),
        ));
    } else if input.raw_status == Error && !approval_active && is_agent {
        let tail = input
            .final_screen
            .and_then(|screen| screen_tail_text(screen, 3, " "));
        let context = OrdinaryAgentErrorDetail {
            base_detail: detail.clone(),
            observed_at: input.now,
        };
        let (composed, kind) = tagged_agent_error_detail(detail, tail.as_deref());
        detail = composed;
        if kind == AgentErrorDetailKind::Generic {
            ordinary_error_detail = Some(context);
        }
    }
    let clear_hook = input.raw_status == Error;
    let mut status = composed_policy_status(
        state,
        input.raw_status,
        input.preset,
        input.hook_state.filter(|_| !clear_hook),
        input.has_agent_session,
    );
    // A completed Stop reports Idle. Exit code 0 in any other live state means
    // that the agent ended before it finished what it was asked.
    if status == Stopped
        && input.exit_confirmed
        && input.exact_incarnation
        && input.has_agent_session
        && is_agent
        && !input.is_pm
        && matches!(input.hook_state, Some(Running | Waiting))
    {
        status = Interrupted;
        detail = Some(
            match input
                .final_screen
                .and_then(|screen| screen_tail_text(screen, 3, " "))
            {
                Some(tail) => format!("{ENDED_MID_TURN} — last output: {tail}"),
                None => ENDED_MID_TURN.to_string(),
            },
        );
    }
    if matches!(input.raw_status, Error | Stopped) {
        state.pending_account_post = None;
        state.approval = None;
        state.approval_settle_at = None;
    }
    if keep_recovery && matches!(input.raw_status, Error | Stopped) {
        state.recoverable_error = true;
    } else if input.raw_status != Error {
        state.recoverable_error = false;
    }
    ExitPolicyOutcome {
        status,
        detail,
        auto_close: input.exit_confirmed
            && input.exact_incarnation
            && input.has_agent_session
            && status == Stopped,
        keep_recovery,
        quota_hold: state.quota_hold.clone(),
        clear_hook,
        ordinary_error_detail,
    }
}

pub struct ScreenPolicyInput<'a> {
    pub window_id: &'a str,
    pub preset: crate::WindowPreset,
    pub agent_id: Option<&'a str>,
    pub screen: Option<&'a str>,
    pub accounts: &'a [gwt_core::usage::ProviderUsage],
    pub now: gwt_core::timestamp::UtcTimestamp,
    pub monotonic_now: std::time::Instant,
}

#[derive(Default)]
pub struct ScreenPolicyOutcome {
    pub recover_account_dialog: bool,
    pub detail: Option<String>,
    pub clear_detail: bool,
    pub failure: Option<crate::SchedulerFailure>,
    pub permission_prompt: Option<u64>,
    pub approval_reentered: bool,
}

pub fn observe_screen_policy(
    state: &mut RuntimePolicyState,
    input: ScreenPolicyInput<'_>,
) -> ScreenPolicyOutcome {
    let mut outcome = ScreenPolicyOutcome::default();
    if !crate::window_state::uses_agent_hook_state(input.preset) {
        return outcome;
    }
    let provider = approval_provider(input.agent_id);
    let account_wait = state
        .approval
        .and_then(|prompt| prompt.account_dialog_since)
        .is_some();
    if input
        .screen
        .is_some_and(|screen| crate::window_state::claude_account_dialog(provider, screen))
    {
        // An account transfer needs a human decision, never a tool approval.
        // Do not classify scrollback behind it as a quota or API failure.
        if !account_wait {
            state.approval = Some(ApprovalPromptState {
                account_dialog_since: Some(input.monotonic_now),
                ..Default::default()
            });
            state.approval_settle_at =
                Some(input.monotonic_now + std::time::Duration::from_secs(5));
        } else if state
            .approval_settle_at
            .is_some_and(|due| input.monotonic_now >= due)
        {
            state.approval_settle_at = None;
            outcome.recover_account_dialog = true;
        }
        state.quota_candidate_since = None;
        state.api_error = None;
        if !account_wait {
            outcome.detail = Some(
                "Claude Code requires confirmation to continue a session from another account"
                    .into(),
            );
        }
        return outcome;
    }
    if account_wait && input.screen.is_some() {
        state.pending_account_post = None;
        state.approval_settle_at = None;
        state.approval = None;
        outcome.clear_detail = true;
    }
    // The limit menu names credits too, and its own quota rules handle it.
    let credits_choice = provider == crate::window_state::ApprovalPromptProvider::ClaudeCode
        && input.screen.is_some_and(|screen| {
            gwt_terminal::usage_credits_choice(screen)
                && gwt_core::usage::detect_provider_limit_notice(screen, input.now).is_none()
        });
    if credits_choice != state.approval.is_some_and(|prompt| prompt.usage_credits)
        && input.screen.is_some()
    {
        state.approval_settle_at = None;
        state.approval = credits_choice.then(|| ApprovalPromptState {
            usage_credits: true,
            ..Default::default()
        });
        if credits_choice {
            outcome.detail = Some(USAGE_CREDITS_CHOICE_DETAIL.into());
        } else {
            outcome.clear_detail = true;
        }
    }
    if credits_choice {
        return outcome;
    }
    let prompt = input
        .screen
        .and_then(|screen| crate::window_state::approval_prompt_fingerprint(provider, screen));
    outcome.permission_prompt = prompt;
    match (state.approval, prompt) {
        (None, Some(fingerprint)) => {
            state.approval = Some(ApprovalPromptState {
                active_fingerprint: Some(fingerprint),
                ..Default::default()
            })
        }
        (Some(latch), None)
            if latch.resolution_started
                && (latch.active_fingerprint.is_none()
                    || latch.resolving_fingerprint == latch.active_fingerprint) =>
        {
            if state.approval_settle_at.is_none() {
                state.approval_settle_at =
                    Some(input.monotonic_now + std::time::Duration::from_millis(100));
            }
        }
        (Some(mut latch), Some(fingerprint))
            if latch.active_fingerprint.is_none()
                || latch.active_fingerprint == Some(fingerprint) =>
        {
            latch.active_fingerprint = Some(fingerprint);
            if latch.resolution_started {
                latch.resolving_fingerprint = None;
                latch.resolution_started = false;
                state.approval_settle_at = None;
            }
            state.approval = Some(latch);
        }
        (Some(_), Some(fingerprint)) => {
            outcome.approval_reentered = true;
            state.approval = Some(ApprovalPromptState {
                active_fingerprint: Some(fingerprint),
                ..Default::default()
            });
            state.approval_settle_at = None;
        }
        _ => {}
    }
    if input.screen.is_some_and(|screen| {
        crate::window_state::directory_trust_prompt_fingerprint(provider, screen).is_some()
    }) {
        outcome.failure = Some(crate::SchedulerFailure::CodexDirectoryTrustPrompt);
    }
    if state.quota_hold.is_none() {
        let notice = input
            .screen
            .and_then(|screen| gwt_core::usage::detect_provider_limit_notice(screen, input.now))
            .filter(|notice| notice.provider == quota_provider(input.agent_id));
        match notice {
            None => {
                state.quota_candidate_since = None;
                state.released_quota_notice = None;
            }
            Some(notice) if state.released_quota_notice.as_ref() == Some(&notice) => {}
            Some(notice) => {
                state.released_quota_notice = None;
                let first_seen = *state.quota_candidate_since.get_or_insert(input.now);
                let corroborated = state.quota_refusal_reported
                    || input.agent_id.is_some_and(|agent_id| {
                        crate::scheduler::provider_limit_reached_for_agent(agent_id, input.accounts)
                    });
                if corroborated
                    || input.now.signed_duration_since(first_seen).whole_seconds() >= 120
                {
                    state.quota_candidate_since = None;
                    let evidence = crate::SchedulerProviderQuotaHoldEvidence::screen_notice(
                        &input.now.to_rfc3339_millis(),
                        input.window_id,
                        input.screen.unwrap_or_default(),
                    )
                    .with_poller(input.agent_id, input.accounts);
                    let failure =
                        provider_usage_limit_failure(&notice, input.agent_id, Some(evidence));
                    outcome.detail = Some(gwt_core::usage::describe_provider_limit_notice(
                        &notice,
                        Some(provider_label(&notice, input.agent_id).as_str()),
                    ));
                    outcome.failure = Some(failure.clone());
                    state.quota_hold = Some(failure);
                }
            }
        }
    }
    let mut auth_agent = input
        .screen
        .and_then(gwt_core::usage::limit_notice::detect_provider_auth_notice)
        .filter(|provider| Some(*provider) == quota_provider(input.agent_id))
        .map(gwt_core::usage::UsageProvider::agent_command);
    let mut detected = auth_agent
        .map(|agent_id| gwt_core::usage::ProviderApiError {
            http_status: None,
            summary: crate::scheduler::provider_reauthentication_required_message(agent_id),
            transient: false,
        })
        .or_else(|| {
            input
                .screen
                .and_then(gwt_core::usage::detect_provider_api_error)
        });
    if state.released_api_error.is_some() {
        if detected == state.released_api_error {
            detected = None;
            auth_agent = None;
        } else if detected.is_some() {
            state.released_api_error = None;
        }
    }
    // The agent was told to go on. The old request stays on the screen until it
    // answers, and says nothing about the sign-in it uses now.
    let answered = auth_agent.is_some()
        && state.sign_in_notice.is_some_and(|notice| {
            notice.is_answered(input.monotonic_now, input.screen.unwrap_or_default())
        });
    let auth_agent = auth_agent.filter(|_| !answered);
    let detected = detected.filter(|_| !answered);
    if !answered {
        state.sign_in_notice = auth_agent.map(|_| match state.sign_in_notice {
            Some(notice) if notice.answered.is_none() => notice,
            _ => SignInNotice {
                since: input.now,
                answered: None,
            },
        });
    }
    if let Some(agent_id) = auth_agent {
        state.quota_hold = None;
        state.quota_candidate_since = None;
        outcome.failure = Some(crate::SchedulerFailure::ProviderAuthenticationRequired {
            provider: agent_id.into(),
            lost: None,
        });
    } else if state.quota_hold.is_some() {
        state.api_error = None;
        return outcome;
    }
    match detected {
        Some(error) if state.api_error.as_ref() != Some(&error) => {
            state.api_error = Some(error);
            outcome.detail = api_error_detail(state, input.agent_id);
        }
        None if state.api_error.take().is_some() => outcome.clear_detail = true,
        _ => {}
    }
    outcome
}

pub fn release_policy_quota(
    state: &mut RuntimePolicyState,
    accounts: &[gwt_core::usage::ProviderUsage],
    now: gwt_core::timestamp::UtcTimestamp,
) -> bool {
    let Some(crate::SchedulerFailure::ProviderUsageLimit {
        provider,
        evidence: Some(evidence),
        ..
    }) = state.quota_hold.as_ref()
    else {
        return false;
    };
    let contradicted = accounts
        .iter()
        .find(|account| {
            Some(account.provider) == crate::scheduler::usage_provider_for_agent(provider)
        })
        .is_some_and(|account| evidence.contradicted_by(account, now));
    if !contradicted {
        return false;
    }
    state.released_quota_notice = evidence
        .screen_text
        .as_deref()
        .and_then(|screen| gwt_core::usage::detect_provider_limit_notice(screen, now));
    state.quota_hold = None;
    state.quota_candidate_since = None;
    state.quota_refusal_reported = false;
    true
}

#[cfg(test)]
mod tests {
    use crate as gwt;

    #[test]
    fn claude_account_dialog_wait_is_private_and_requires_the_current_complete_screen() {
        use super::{
            composed_policy_status, observe_screen_policy, RuntimePolicyState, ScreenPolicyInput,
        };
        use crate::{WindowPreset, WindowProcessStatus};

        let mut state = RuntimePolicyState::default();
        let observe = |state: &mut RuntimePolicyState, agent, screen: &str| {
            observe_screen_policy(
                state,
                ScreenPolicyInput {
                    window_id: "owner::agent",
                    preset: WindowPreset::Agent,
                    agent_id: Some(agent),
                    screen: Some(screen),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: std::time::Instant::now(),
                },
            )
        };
        let status = |state: &RuntimePolicyState| {
            composed_policy_status(
                state,
                WindowProcessStatus::Running,
                WindowPreset::Agent,
                Some(WindowProcessStatus::Running),
                true,
            )
        };
        let partial =
            "This session belongs to another\naccount\n❯ 1. Exit Claude Code\n  2. Change login";
        let dialog = format!("{partial}\n  3. Copy to private@example.test and continue\nEnter to confirm · Esc to cancel");
        observe(&mut state, "codex", &dialog);
        assert_eq!(status(&state), WindowProcessStatus::Running);
        observe(&mut state, "claude", partial);
        assert_eq!(status(&state), WindowProcessStatus::Running);

        let wait = observe(&mut state, "claude", &dialog);
        assert_eq!(status(&state), WindowProcessStatus::Waiting);
        assert_eq!(
            wait.detail.as_deref(),
            Some("Claude Code requires confirmation to continue a session from another account")
        );
        assert!(wait.permission_prompt.is_none() && wait.failure.is_none());
        assert!(observe(&mut state, "claude", &dialog).detail.is_none());

        let due = state.approval_settle_at.expect("account recheck armed");
        let episode = state.approval.unwrap().account_dialog_since.unwrap();
        let mut recheck = |at| {
            observe_screen_policy(
                &mut state,
                ScreenPolicyInput {
                    window_id: "owner::agent",
                    preset: WindowPreset::Agent,
                    agent_id: Some("claude"),
                    screen: Some(&dialog),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: at,
                },
            )
            .recover_account_dialog
        };
        assert!(!recheck(due - std::time::Duration::from_secs(1)));
        assert!(recheck(due));
        assert!(!recheck(due));
        state.retry_account_escalation(episode, due);
        assert!(state.approval_settle_at.unwrap() > due);

        let remembered = dialog.replace(
            "Enter to confirm",
            "4. Don't ask again for A → B\nEnter to confirm",
        );
        observe(&mut state, "claude", &remembered);
        assert_eq!(status(&state), WindowProcessStatus::Waiting);
        let resumed = observe(&mut state, "claude", &format!("{remembered}\nWorking…"));
        assert!(resumed.clear_detail);
        assert_eq!(status(&state), WindowProcessStatus::Running);
        state.retry_account_escalation(episode, due);
        assert!(state.approval_settle_at.is_none());
    }

    /// Issue #9052 (model-capability-mapping AC-012): a choice about usage
    /// credits waits for a person and is no tool approval. The limit menu,
    /// which names credits too, keeps its quota rules.
    #[test]
    fn a_usage_credits_choice_waits_for_a_person() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        let mut state = RuntimePolicyState::default();
        let mut observe = |agent, screen: &str| {
            let outcome = observe_screen_policy(
                &mut state,
                ScreenPolicyInput {
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some(agent),
                    screen: Some(screen),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: std::time::Instant::now(),
                },
            );
            assert!(outcome.permission_prompt.is_none() && outcome.failure.is_none());
            (
                state.approval.is_some(),
                outcome.detail,
                outcome.clear_detail,
            )
        };
        let choice = "Fable uses usage credits on your plan\n❯ 1. Continue\n  2. Switch model";
        let limit = "What do you want to do?\n\n❯ 1. Wait for limit to reset\n  2. Add usage credits\n\nEnter to confirm · Esc to cancel";
        assert_eq!(observe("codex", choice), (false, None, false));
        assert_eq!(observe("claude", limit), (false, None, false));
        assert_eq!(
            observe("claude", choice),
            (true, Some(super::USAGE_CREDITS_CHOICE_DETAIL.into()), false)
        );
        assert_eq!(observe("claude", choice), (true, None, false));
        assert_eq!(
            observe("claude", &format!("{choice}\n❯ ")),
            (false, None, true)
        );
    }

    /// issue-monitor-autonomous-mode FR-180: the old request to sign in again
    /// stays on the screen after the agent was told to go on, and stops nothing
    /// then. A new one does, and so does the old one when nothing follows.
    #[test]
    fn an_answered_request_to_sign_in_again_does_not_stop_the_agent_again() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        let notice = "⏺ Please run /login · API Error: 401 OAuth token has expired.";
        let told = format!("{notice}\n\n❯ go on");
        let asked_again = format!("{told}\n\n{notice}");
        let start = std::time::Instant::now();
        let seconds = std::time::Duration::from_secs;
        let mut state = RuntimePolicyState::default();
        let observe = |state: &mut RuntimePolicyState, at, screen: &str| {
            let outcome = observe_screen_policy(
                state,
                ScreenPolicyInput {
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    screen: Some(screen),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: start + seconds(at),
                },
            );
            assert_eq!(
                outcome.failure.is_some(),
                state.api_error.is_some(),
                "{screen}"
            );
            outcome.failure.is_some()
        };
        assert!(observe(&mut state, 0, notice));
        let since = state.sign_in_notice.unwrap().since;
        assert!(observe(&mut state, 1, notice));
        assert_eq!(state.sign_in_notice.unwrap().since, since);

        state
            .sign_in_notice
            .as_mut()
            .unwrap()
            .answer(start + seconds(2), notice);
        assert!(!observe(&mut state, 3, &told), "it was told to go on");
        assert!(observe(&mut state, 4, &asked_again), "it was refused again");
        assert!(state.sign_in_notice.unwrap().since > since);

        state
            .sign_in_notice
            .as_mut()
            .unwrap()
            .answer(start + seconds(5), &asked_again);
        assert!(!observe(&mut state, 64, &asked_again));
        assert!(
            observe(&mut state, 65, &asked_again),
            "nothing came of the answer"
        );
        assert!(!observe(
            &mut state,
            66,
            &format!("{asked_again}\n\n❯ go on\n\n⏺ Reading it.")
        ));
        assert!(state.sign_in_notice.is_none());
    }

    // Issue #7841 T-301: a limit a session hit belongs to the pool account
    // the session runs on; a session without one ran on the default account.
    #[test]
    fn a_usage_limit_is_kept_under_the_session_account() {
        let detected_at =
            gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-11-24T02:00:00Z").unwrap();
        let limit = crate::SchedulerFailure::ProviderUsageLimit {
            provider: "claude".into(),
            resets_at: Some("2026-11-24T06:00:00Z".into()),
            evidence: None,
        };
        let mut session = gwt_agent::Session::new(
            std::path::Path::new("/repo"),
            "work/limit",
            gwt_agent::AgentId::ClaudeCode,
        );
        let default = super::account_limit_for(&session, &limit, detected_at).unwrap();
        assert_eq!(default.provider, gwt_core::usage::UsageProvider::ClaudeCode);
        assert_eq!(default.account_id, "claude");
        assert_eq!(
            default.observation.resets_at,
            gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-11-24T06:00:00Z")
        );

        session.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: "claude-2".into(),
            env_key: "CLAUDE_CONFIG_DIR".into(),
            credential_home: Some("/home/.gwt/accounts/claude/claude-2".into()),
            owner_identity: None,
        });
        let pooled = super::account_limit_for(&session, &limit, detected_at).unwrap();
        assert_eq!(pooled.account_id, "claude-2");
        assert_eq!(pooled.observation.detected_at, detected_at);

        session.execution_account = Some(gwt_agent::ExecutionAccount::model_server("local"));
        assert!(super::account_limit_for(&session, &limit, detected_at).is_none());

        let other = crate::SchedulerFailure::CodexDirectoryTrustPrompt;
        assert!(super::account_limit_for(&session, &other, detected_at).is_none());
    }

    #[test]
    fn late_agent_detail_refines_final_output_from_the_original_base() {
        use super::{classify_exit, ExitPolicyInput, RuntimePolicyState};
        let now =
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-08-22T09:00:00Z").unwrap();
        let input = |screen| ExitPolicyInput {
            window_id: "owner::agent",
            preset: crate::WindowPreset::Agent,
            agent_id: Some("codex"),
            has_agent_session: true,
            is_pm: false,
            raw_status: crate::WindowProcessStatus::Error,
            hook_state: None,
            exit_confirmed: true,
            exact_incarnation: true,
            detail: Some("Process exited with status 1".into()),
            final_screen: Some(screen),
            accounts: &[],
            now,
        };
        let initial = classify_exit(
            &mut RuntimePolicyState::default(),
            input("old output\nfirst\n second\n\nthird\n"),
        );
        let context = initial
            .ordinary_error_detail
            .expect("ordinary generic exit");
        assert_eq!(
            context.base_detail.as_deref(),
            Some("Process exited with status 1")
        );
        assert_eq!(context.observed_at, now);
        assert_eq!(
            initial.detail.as_deref(),
            Some("Process exited with status 1 — last output: first second third")
        );
        assert!(context.promote("", Some("codex"), None).is_none());
        assert_eq!(
            context
                .promote(
                    "old output\nfirst\n second\n\nunexpected fatal: config parse error\n",
                    Some("codex"),
                    None,
                )
                .as_deref(),
            Some(
                "Process exited with status 1 — last output: first second unexpected fatal: config parse error"
            )
        );
        let promoted = context
            .promote(super::EXACT_RESUME_FAILURE_SIGNATURE, Some("codex"), None)
            .expect("new actionable diagnosis");
        assert_eq!(
            Some(promoted.clone()),
            super::compose_agent_error_detail(None, Some(super::EXACT_RESUME_FAILURE_SIGNATURE))
        );
        assert!(!promoted.contains("first second third"));
        assert!(!promoted.contains("last output:"));
        let recognized = classify_exit(
            &mut RuntimePolicyState::default(),
            input(super::EXACT_RESUME_FAILURE_SIGNATURE),
        );
        assert!(recognized.ordinary_error_detail.is_none());
    }

    #[test]
    fn late_agent_detail_respects_approval_and_own_quota_at_the_captured_time() {
        let now =
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-08-22T09:00:00Z").unwrap();
        let context = super::OrdinaryAgentErrorDetail {
            base_detail: Some("Process exited with status 1".into()),
            observed_at: now,
        };
        let approval = format!(
            "Would you like to run the following command?\n\n  cargo test\n\n\
             › 1. Yes, proceed\n  2. No, and tell Codex what to do differently\n\n\
             {}\nPress enter to confirm or esc to cancel",
            super::EXACT_RESUME_FAILURE_SIGNATURE
        );
        let tail = super::screen_tail_text(&approval, 3, " ");
        assert!(matches!(
            super::tagged_agent_error_detail(None, tail.as_deref()).1,
            super::AgentErrorDetailKind::RecognizedActionable
        ));
        assert!(context.promote(&approval, Some("codex"), None).is_none());
        let quota = "Claude usage limit reached. Your limit will reset at 3pm.";
        let screen = format!("{}\n{quota}", super::EXACT_RESUME_FAILURE_SIGNATURE);
        let released = gwt_core::usage::detect_provider_limit_notice(quota, now)
            .expect("existing relative reset fixture");
        assert!(context.promote(&screen, Some("claude"), None).is_none());
        assert!(context.promote(&screen, Some("codex"), None).is_some());
        assert!(context
            .promote(&screen, Some("claude"), Some(&released))
            .is_some());
    }

    /// AC-016 of SPEC core/agent-interruption-lifecycle.
    #[test]
    fn a_clean_exit_counts_as_cut_off_only_in_the_middle_of_a_turn() {
        use super::{classify_exit, ExitPolicyInput, RuntimePolicyState};
        use crate::WindowState::{Idle, Interrupted, Running, Stopped, Waiting};
        let exit = |hook_state, is_pm, has_agent_session, final_screen| {
            classify_exit(
                &mut RuntimePolicyState::default(),
                ExitPolicyInput {
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    has_agent_session,
                    is_pm,
                    raw_status: Stopped,
                    hook_state,
                    exit_confirmed: true,
                    exact_incarnation: true,
                    detail: None,
                    final_screen,
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
                        "2026-12-27T01:00:00Z",
                    )
                    .unwrap(),
                },
            )
        };
        for hook_state in [Running, Waiting] {
            let cut_off = exit(Some(hook_state), false, true, Some("Editing main.rs\n"));
            assert_eq!(cut_off.status, Interrupted);
            assert!(!cut_off.auto_close, "the window stays with its reason");
            assert!(!cut_off.keep_recovery, "nothing is left running");
            assert_eq!(
                cut_off.detail.as_deref(),
                Some("The agent ended before it finished its turn — last output: Editing main.rs")
            );
        }
        // The turn was finished, no turn was started, or the PM comes back.
        for (hook_state, is_pm) in [(Some(Idle), false), (None, false), (Some(Running), true)] {
            let finished = exit(hook_state, is_pm, true, None);
            assert_eq!(finished.status, Stopped);
            assert!(finished.auto_close);
        }
        assert_eq!(exit(Some(Running), false, false, None).status, Stopped);
    }

    #[test]
    fn exit_policy_does_not_relatch_released_quota_but_keeps_a_fresh_refusal() {
        use super::{classify_exit, ExitPolicyInput, RuntimePolicyState};
        let now =
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-08-22T09:00:00Z").unwrap();
        let screen="■ You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage\n  to purchase more credits or try again at Aug 22nd, 2026 12:46 PM.";
        let notice = gwt_core::usage::detect_provider_limit_notice(screen, now)
            .expect("existing provider quota fixture");
        let input = || ExitPolicyInput {
            window_id: "owner::agent",
            preset: crate::WindowPreset::Agent,
            agent_id: Some("codex"),
            has_agent_session: true,
            is_pm: false,
            raw_status: crate::WindowProcessStatus::Stopped,
            hook_state: Some(crate::WindowProcessStatus::Idle),
            exit_confirmed: true,
            exact_incarnation: true,
            detail: Some("Process exited".into()),
            final_screen: Some(screen),
            accounts: &[],
            now,
        };
        let mut released = RuntimePolicyState {
            released_quota_notice: Some(notice),
            ..Default::default()
        };
        let clean = classify_exit(&mut released, input());
        assert_eq!(clean.status, crate::WindowProcessStatus::Stopped);
        assert!(
            clean.auto_close,
            "an account-switched old refusal cannot retain an exited agent"
        );
        assert!(!clean.keep_recovery);
        assert!(clean.quota_hold.is_none());
        let mut fresh = RuntimePolicyState::default();
        let held = classify_exit(&mut fresh, input());
        assert_eq!(held.status, crate::WindowProcessStatus::Waiting);
        assert!(!held.auto_close);
        assert!(held.keep_recovery);
        assert!(matches!(
            held.quota_hold,
            Some(crate::SchedulerFailure::ProviderUsageLimit { .. })
        ));
    }

    #[test]
    fn a_missing_launcher_binary_is_named_in_the_pane_detail() {
        let missing = r"C:\Users\dev\AppData\Local\npm-cache\_npx\2842f47953679de1\node_modules\.bin\..\@anthropic-ai\claude-code\bin\claude.exe";

        // The shim prints the path first, so a raw tail loses it to truncation
        // exactly when the screen carries anything else.
        let scrollback = "x".repeat(super::AGENT_ERROR_TAIL_MAX_CHARS);
        let detail = super::compose_agent_error_detail(
            Some("Process exited with status 1".to_string()),
            Some(&format!(
                "'\"{missing}\"' \u{306f}\u{3001}\u{5185}\u{90e8}\u{30b3}\u{30de}\u{30f3}\u{30c9}\u{307e}\u{305f}\u{306f}\u{5916}\u{90e8}\u{30b3}\u{30de}\u{30f3}\u{30c9}\u{3068}\u{3057}\u{3066}\u{8a8d}\u{8b58}\u{3055}\u{308c}\u{3066}\u{3044}\u{307e}\u{305b}\u{3093}\u{3002}\n{scrollback}"
            )),
        )
        .expect("an errored agent pane always carries a detail");

        assert!(
            detail.contains(missing),
            "the pane must name the executable that was not found: {detail}"
        );
        assert!(
            !detail.starts_with("Process exited with status 1"),
            "a bare exit status is what the operator could not diagnose: {detail}"
        );
    }

    #[test]
    fn codex_shared_state_lock_replaces_the_raw_stack_in_the_pane_detail() {
        let observed_stack = "/Users/akiojin/.codex/state_5.sqlite: failed to initialize state \
             runtime at /Users/akiojin/.codex: failed to open log DB at \
             /Users/akiojin/.codex/logs_2.sqlite: error returned from database: (code: 5) \
             database is locked";

        let detail = super::compose_agent_error_detail(
            Some("Agent exited with status 1".to_string()),
            Some(observed_stack),
        )
        .expect("an errored agent pane always carries a detail");

        assert!(
            !detail.contains("state_5.sqlite"),
            "the raw Codex stack must not reach the pane: {detail}"
        );
        assert!(
            detail.contains("~/.codex"),
            "the pane must name the shared state directory as the cause: {detail}"
        );
        assert!(
            detail.contains("max_active"),
            "the pane must name what the operator can do about it: {detail}"
        );
        assert!(
            gwt_agent::is_transient_launch_failure(&detail),
            "Issues must requeue this without spending an attempt: {detail}"
        );
    }

    #[test]
    fn issue_5415_codex_sandbox_startup_error_retries_without_spending_an_attempt() {
        let error =
            "Could not read Windows sandbox configuration and requirements from the app server.";
        let detail = super::compose_agent_error_detail(None, Some(error)).unwrap();
        assert!(detail.contains(error), "keep the provider's diagnostic");
        assert!(gwt_agent::is_transient_launch_failure(&detail));
    }

    #[test]
    fn late_provider_active_writer_error_is_classified_as_resume_writer_conflict() {
        let detail = "Failed to resume session from ~/.codex/sessions/rollout.jsonl: \
            thread/resume failed during TUI bootstrap: thread 019 already has an active writer \
            (code -32600)";

        assert_eq!(
            super::classify_scheduler_failure(detail, gwt_agent::SessionMode::Resume),
            Some(gwt::SchedulerFailure::ResumeWriterConflict {
                holder_window_id: None,
            }),
            "a late provider race is typed immediately even when the external holder is unknown"
        );
        for prefixed_detail in [
            "Error: Failed to resume session from ~/.codex/sessions/rollout.jsonl: thread/resume failed during TUI bootstrap: thread 019 already has an active writer (code -32600)",
            "Agent exited — last output: Error: Failed to resume session from ~/.codex/sessions/rollout.jsonl: thread/resume failed during TUI bootstrap: thread 019 already has an active writer (code -32600)",
        ] {
            assert_eq!(
                super::classify_scheduler_failure(
                    prefixed_detail,
                    gwt_agent::SessionMode::Resume,
                ),
                Some(gwt::SchedulerFailure::ResumeWriterConflict {
                    holder_window_id: None,
                }),
                "the provider's observed Error: prefix must preserve typed recovery"
            );
        }
        assert_eq!(
            super::classify_scheduler_failure(
                "thread/resume failed during TUI bootstrap: provider temporarily unavailable",
                gwt_agent::SessionMode::Resume,
            ),
            None,
            "generic provider failures must stay on the existing failure path"
        );

        for (case, unrelated_detail) in [
            (
                "reversed markers",
                "thread/resume failed during TUI bootstrap: (code -32600) thread 019 already has an active writer",
            ),
            (
                "markers split across lines",
                "thread/resume failed during TUI bootstrap:\nthread 019 already has an active writer (code -32600)",
            ),
            (
                "different provider code",
                "thread/resume failed during TUI bootstrap: thread 019 already has an active writer (code -32601)",
            ),
            (
                "quoted compound diagnostic",
                "provider wrapper repeated \"thread/resume failed during TUI bootstrap: thread 019 already has an active writer (code -32600)\"",
            ),
            (
                "unanchored Error prefix",
                "provider wrapper: Error: Failed to resume session from ~/.codex/sessions/rollout.jsonl: thread/resume failed during TUI bootstrap: thread 019 already has an active writer (code -32600)",
            ),
            (
                "nested last-output prefix",
                "Agent exited — last output: Warning: Error: Failed to resume session from ~/.codex/sessions/rollout.jsonl: thread/resume failed during TUI bootstrap: thread 019 already has an active writer (code -32600)",
            ),
        ] {
            assert_eq!(
                super::classify_scheduler_failure(
                    unrelated_detail,
                    gwt_agent::SessionMode::Resume,
                ),
                None,
                "{case} must not be promoted to a typed writer conflict"
            );
        }
    }

    #[test]
    fn agent_failed_payload_carries_classified_resume_writer_conflict_to_daemon() {
        let detail = "Failed to resume session from ~/.codex/sessions/rollout.jsonl: \
            thread/resume failed during TUI bootstrap: thread 019 already has an active writer \
            (code -32600)";

        assert_eq!(
            super::scheduler_agent_failed_payload(
                "tab-1::agent-42",
                detail,
                Some(42),
                gwt_agent::SessionMode::Resume,
            ),
            serde_json::json!({
                "agent_failed": {
                    "issue_number": 42,
                    "window_id": "tab-1::agent-42",
                    "message": detail,
                    "failure": {
                        "kind": "resume_writer_conflict",
                    },
                }
            }),
            "the payload helper used by scheduler_agent_failed_events must bridge the classifier into the daemon envelope"
        );
        assert_eq!(
            super::scheduler_agent_failed_payload(
                "tab-1::agent-42",
                "provider temporarily unavailable",
                Some(42),
                gwt_agent::SessionMode::Resume,
            ),
            serde_json::json!({
                "agent_failed": {
                    "issue_number": 42,
                    "window_id": "tab-1::agent-42",
                    "message": "provider temporarily unavailable",
                }
            }),
            "generic failures must keep the legacy message-only envelope"
        );
    }

    #[test]
    fn launch_failed_payload_carries_classified_resume_writer_conflict_and_source_identity() {
        let detail = "Failed to resume session from ~/.codex/sessions/rollout.jsonl: \
            thread/resume failed during TUI bootstrap: thread 019 already has an active writer \
            (code -32600)";

        assert_eq!(
            super::scheduler_launch_failed_payload(
                42,
                detail,
                Some("launch:effect-42"),
                Some("gui-42"),
                gwt_agent::SessionMode::Resume,
            ),
            serde_json::json!({
                "launch_failed": {
                    "issue_number": 42,
                    "message": detail,
                    "delivery_id": "launch:effect-42",
                    "materializer_id": "gui-42",
                    "failure": {
                        "kind": "resume_writer_conflict",
                    },
                }
            })
        );
    }

    #[test]
    fn resume_writer_conflict_classification_and_payload_require_resume_session_origin() {
        let detail = "Failed to resume session from ~/.codex/sessions/rollout.jsonl: \
            thread/resume failed during TUI bootstrap: thread 019 already has an active writer \
            (code -32600)";
        let classify: fn(&str, gwt_agent::SessionMode) -> Option<gwt::SchedulerFailure> =
            super::classify_scheduler_failure;
        let agent_payload: fn(
            &str,
            &str,
            Option<u64>,
            gwt_agent::SessionMode,
        ) -> serde_json::Value = super::scheduler_agent_failed_payload;
        let launch_payload: fn(
            u64,
            &str,
            Option<&str>,
            Option<&str>,
            gwt_agent::SessionMode,
        ) -> serde_json::Value = super::scheduler_launch_failed_payload;

        assert_eq!(
            classify(detail, gwt_agent::SessionMode::Resume),
            Some(gwt::SchedulerFailure::ResumeWriterConflict {
                holder_window_id: None,
            }),
            "the exact provider diagnostic is typed only for an actual Resume launch"
        );
        let composed = format!("Process exited with status 1 — last output: {detail}");
        assert_eq!(
            classify(&composed, gwt_agent::SessionMode::Resume),
            Some(gwt::SchedulerFailure::ResumeWriterConflict {
                holder_window_id: None,
            }),
            "the runtime-composed error detail retains the anchored provider diagnostic",
        );
        for (case, echoed_detail) in [
            ("raw normal output", detail),
            (
                "single-quoted fresh output echo",
                "launcher echoed 'thread/resume failed during TUI bootstrap: thread 019 already has an active writer (code -32600)'",
            ),
        ] {
            assert_eq!(
                classify(echoed_detail, gwt_agent::SessionMode::Normal),
                None,
                "{case} is generic because a Normal/fresh launch cannot encounter a real Resume writer race"
            );
        }

        let resume_agent = agent_payload(
            "tab-1::agent-42",
            detail,
            Some(42),
            gwt_agent::SessionMode::Resume,
        );
        assert_eq!(
            resume_agent
                .pointer("/agent_failed/failure/kind")
                .and_then(serde_json::Value::as_str),
            Some("resume_writer_conflict")
        );
        let fresh_agent = agent_payload(
            "tab-1::agent-42",
            detail,
            Some(42),
            gwt_agent::SessionMode::Normal,
        );
        assert!(
            fresh_agent.pointer("/agent_failed/failure").is_none(),
            "a fresh AgentFailed payload keeps the marker as a generic message"
        );

        let resume_launch = launch_payload(
            42,
            detail,
            Some("launch:effect-42"),
            Some("gui-42"),
            gwt_agent::SessionMode::Resume,
        );
        assert_eq!(
            resume_launch
                .pointer("/launch_failed/failure/kind")
                .and_then(serde_json::Value::as_str),
            Some("resume_writer_conflict")
        );
        let fresh_launch = launch_payload(
            42,
            detail,
            Some("launch:effect-42"),
            Some("gui-42"),
            gwt_agent::SessionMode::Normal,
        );
        assert!(
            fresh_launch.pointer("/launch_failed/failure").is_none(),
            "a FreshRequired/Normal LaunchFailed payload cannot synthesize a Resume conflict"
        );
    }
}
