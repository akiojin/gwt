//! Runtime failure and screen policy shared by the physical project owner and read-only GUI adapters.
use gwt_agent::model_connection::OtherCompany;
use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::company_refusal::{self, CompanyRefusal, KeyLacks};
pub use gwt_terminal::pane::screen_tail_text;

use crate as gwt;

pub const AGENT_ERROR_TAIL_MAX_CHARS: usize = 240;
const EXACT_RESUME_FAILURE_SIGNATURE: &str = "No conversation found with session ID";
/// How Codex says the same: no saved session, or one whose record is gone.
const CODEX_RESUME_FAILURE_SIGNATURE: &str = "No saved session found with ID";
const CODEX_RECORD_GONE: &str = "no rollout found for thread id";
const EXACT_RESUME_FAILED: &str = "Exact session restore failed. The agent no longer has this conversation; use Continue work to start a new conversation with handoff context.";

/// Whether an agent ended because its tool does not have the conversation any
/// more. Opening it again can only end the same way.
pub(crate) fn conversation_is_gone(detail: Option<&str>) -> bool {
    detail == Some(EXACT_RESUME_FAILED)
}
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
    let crate::SchedulerFailure::ProviderUsageLimit {
        resets_at,
        evidence,
        ..
    } = failure
    else {
        return None;
    };
    let provider = provider_of_session(session)?;
    let screen = evidence.as_deref().and_then(|seen| {
        gwt_core::usage::limit_notice::detect_provider_limit_screen_match(
            seen.screen_text.as_deref()?,
            detected_at,
        )
    });
    let named = screen.and_then(|matched| matched.limit);
    Some(gwt_core::usage::account_limits::AccountLimit {
        provider,
        account_id: session.execution_account.as_ref().map_or_else(
            || provider.agent_command().to_string(),
            |account| account.account_id.clone(),
        ),
        observation: gwt_core::usage::LimitObservation {
            detected_at,
            resets_at: resets_at.as_deref().and_then(UtcTimestamp::parse_rfc3339),
            series: series_at_its_limit(named.as_deref(), session.model.as_deref()),
        },
    })
}

/// The model series that a limit holds back while the others of the account can
/// go on. A notice that does not say which limit it is speaks for the series
/// that was refused, and for no other.
fn series_at_its_limit(named: Option<&str>, refused: Option<&str>) -> Option<String> {
    let says = named.or(refused)?.to_ascii_lowercase();
    crate::environment_choice::SERIES_WITH_A_LIMIT
        .into_iter()
        .find(|series| says.contains(series))
        .map(str::to_string)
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
    // Codex names the path of the record first, so this comes before the cut.
    if tail.contains(EXACT_RESUME_FAILURE_SIGNATURE)
        || tail.contains(CODEX_RESUME_FAILURE_SIGNATURE)
        || tail.contains(RESUME_WRITER_CONFLICT_PREFIX) && tail.contains(CODEX_RECORD_GONE)
    {
        return (Some(EXACT_RESUME_FAILED.to_string()), RecognizedActionable);
    }
    let tail: String = if tail.chars().count() > AGENT_ERROR_TAIL_MAX_CHARS {
        let mut truncated: String = tail.chars().take(AGENT_ERROR_TAIL_MAX_CHARS).collect();
        truncated.push('…');
        truncated
    } else {
        tail.to_string()
    };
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
    /// Until then the agent is taken to go on: the try is due, or was sent a
    /// moment ago.
    pub(crate) until: Option<std::time::Instant>,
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
    /// The agent called the tool that asks the person something, and it has
    /// not come back. Whether it asks or was turned away is on the screen.
    pub asked: bool,
    pub approval_settle_at: Option<std::time::Instant>,
    /// When a question that stands in the terminal of a starting agent counts
    /// as one for the person.
    pub start_question_due: Option<std::time::Instant>,
    /// When a tool that rests at its input line has started, though its hooks
    /// have not said so.
    pub start_rest_due: Option<std::time::Instant>,
    /// It rests at its input line, and no hook has said that it started.
    pub rests_unheard: bool,
    pub quota_candidate_since: Option<gwt_core::timestamp::UtcTimestamp>,
    /// When the candidate is judged without further output.
    pub quota_candidate_due: Option<gwt_core::timestamp::UtcTimestamp>,
    /// The CLI itself reported that a refusal, or another error, ended its turn.
    /// The next hook of a turn takes both back.
    pub quota_refusal_reported: bool,
    pub turn_failure: Option<gwt_core::usage::TurnFailure>,
    /// gwt tells the agent to go on, so the wait asks nobody for anything.
    pub goes_on: bool,
    /// The model answered in this process, or its CLI reported a failure of it.
    /// What a resumed conversation shows until then is of the time before.
    pub heard_of_model: bool,
    /// The CLI reported that its turn was cut off, until the next hook.
    pub cut_off: bool,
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
    /// When to look whether an agent that is shown as working, and whose hooks
    /// are quiet, ended its turn without the owner having heard of it.
    pub untold_state_due: Option<std::time::Instant>,
    /// When the state that a hook told of last was so.
    pub state_heard_of: Option<gwt_core::timestamp::UtcTimestamp>,
    /// When the turn ended whose error was told last. Heard once more, it is
    /// no news.
    pub refusal_heard_of: Option<gwt_core::timestamp::UtcTimestamp>,
}

/// How long the hooks of a working agent may be quiet until its owner looks
/// for a state they could not tell. A tool or a thought often takes longer, so
/// this is only how often a small file is read.
pub(crate) const UNTOLD_STATE_LOOK: std::time::Duration = std::time::Duration::from_secs(10);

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
    /// Its terminal asks something before the agent has started.
    pub at_start: bool,
    /// Waits for the answer to its own question, in the menu of its tool.
    pub question: bool,
    pub active_fingerprint: Option<u64>,
    pub resolving_fingerprint: Option<u64>,
    pub resolution_started: bool,
}

pub(crate) const USAGE_CREDITS_CHOICE_DETAIL: &str =
    "Claude Code asks whether to use usage credits, which can cost money. Answer it in the terminal; gwt does not answer it.";

/// How long a question may stand while an agent starts: gwt or the tool may
/// answer it, or it is only half drawn.
const START_QUESTION_SETTLE: std::time::Duration = std::time::Duration::from_secs(20);

/// How long Codex has to rest at its input line. With something to do it would
/// have begun by then.
const START_REST_SETTLE: std::time::Duration = std::time::Duration::from_secs(20);

/// agent-management FR-251: Codex runs its first hook with its first turn. One
/// that was opened with nothing to do, such as the conversation of a paused
/// Project Manager, waits for input and is not still starting. What its hooks
/// said stays as it is: only the shown state follows the screen.
pub(crate) fn note_rest_before_the_first_hook(
    state: &mut RuntimePolicyState,
    agent_id: Option<&str>,
    hook_state: Option<crate::WindowProcessStatus>,
    screen: Option<&str>,
    now: std::time::Instant,
) {
    let due = state.start_rest_due.take();
    let rests = hook_state == Some(crate::WindowProcessStatus::Starting)
        && state.approval.is_none()
        && screen.is_some_and(|screen| {
            crate::window_state::codex_rests_at_its_input(approval_provider(agent_id), screen)
        });
    state.rests_unheard &= rests;
    if !rests || state.rests_unheard {
        return;
    }
    let due = due.unwrap_or(now + START_REST_SETTLE);
    if now >= due {
        state.rests_unheard = true;
    } else {
        state.start_rest_due = Some(due);
    }
}

fn tool_name(agent_id: Option<&str>) -> String {
    agent_id
        .and_then(gwt_agent::resolve_agent_id)
        .map_or("The agent".to_string(), |agent| {
            agent.display_name().to_string()
        })
}

pub(crate) fn start_question_detail(agent_id: Option<&str>) -> String {
    let tool = tool_name(agent_id);
    format!("{tool} asks something in its terminal. Answer it there; gwt does not answer it.")
}

pub(crate) fn question_detail(agent_id: Option<&str>) -> String {
    format!("{} asks you something.", tool_name(agent_id))
}

pub struct ExitPolicyInput<'a> {
    pub window_id: &'a str,
    pub preset: crate::WindowPreset,
    pub agent_id: Option<&'a str>,
    /// The company whose key the agent runs on.
    pub company: Option<OtherCompany>,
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

/// Whose request to sign in again gwt knows on the agent's screen.
fn sign_in_provider(agent_id: Option<&str>) -> Option<gwt_core::usage::UsageProvider> {
    let grok = gwt_core::usage::UsageProvider::GrokBuild;
    quota_provider(agent_id).or(tells_of_its_plan(agent_id).filter(|provider| *provider == grok))
}

/// A tool that says with a failed turn, and in words of its own, that nothing
/// is left of its plan (launch-resolver FR-024).
fn tells_of_its_plan(agent_id: Option<&str>) -> Option<gwt_core::usage::UsageProvider> {
    match gwt_agent::resolve_agent_id(agent_id?)? {
        gwt_agent::AgentId::GrokBuild => Some(gwt_core::usage::UsageProvider::GrokBuild),
        gwt_agent::AgentId::Antigravity => Some(gwt_core::usage::UsageProvider::Antigravity),
        _ => None,
    }
}

pub fn composed_policy_status(
    state: &RuntimePolicyState,
    raw_status: crate::WindowProcessStatus,
    preset: crate::WindowPreset,
    hook_state: Option<crate::WindowProcessStatus>,
    has_agent_session: bool,
) -> crate::WindowProcessStatus {
    let hook_state = match hook_state {
        Some(crate::WindowProcessStatus::Starting) if state.rests_unheard => {
            Some(crate::WindowProcessStatus::Idle)
        }
        said => said,
    };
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
        let told = gwt_core::usage::describe_provider_api_error(error, agent_id);
        match state.goes_on {
            true => format!("{told} {}", crate::pm_hold::GOES_ON_BY_ITSELF),
            false => told,
        }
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
            match input.company {
                Some(company) => company_refusal::on_screen(&haystack)
                    .map(|refusal| company_notice(company, refusal, input.accounts, input.now)),
                None => gwt_core::usage::detect_provider_limit_notice(&haystack, input.now)
                    .filter(|notice| notice.provider == quota_provider(input.agent_id))
                    .filter(|notice| state.released_quota_notice.as_ref() != Some(notice))
                    .filter(|_| {
                        limit_usage(input.accounts, &haystack, input.now, input.now)
                            != LimitUsage::Room
                    })
                    .map(|notice| {
                        let detail = limit_detail(&notice, input.agent_id);
                        (notice, detail)
                    }),
            }
            .map(|(notice, detail)| (notice, detail, haystack))
        } else {
            None
        };
    let limited = limited_tool(input.company, input.agent_id);
    state.quota_hold = quota_match.as_ref().map(|(notice, _, screen)| {
        let evidence =
            refusal_evidence(input.now, input.window_id, screen, limited, input.accounts);
        provider_usage_limit_failure(notice, limited, Some(evidence))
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
    if let Some((_, said, _)) = quota_match {
        detail = Some(said);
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

/// What the CLI of an agent says about itself, so that the words on its screen
/// need not.
#[derive(Debug, Clone, Copy, Default)]
pub struct CliTells {
    /// It reports each turn that an error ended.
    pub reports_failures: bool,
    /// It opened an earlier conversation, and draws it again.
    pub resumed: bool,
}

impl CliTells {
    pub fn of(session: &gwt_agent::Session) -> Self {
        Self {
            reports_failures: session.agent_id == gwt_agent::AgentId::ClaudeCode
                && session.runtime_target == gwt_agent::LaunchRuntimeTarget::Host
                && session
                    .tool_version
                    .as_deref()
                    .is_some_and(gwt_agent::claude_reports_failed_turns),
            resumed: session.session_mode != gwt_agent::SessionMode::Normal,
        }
    }
}

pub struct ScreenPolicyInput<'a> {
    /// The queue started it, and hands its task over when Codex asks to trust
    /// the folder.
    pub queued: bool,
    pub window_id: &'a str,
    pub preset: crate::WindowPreset,
    pub agent_id: Option<&'a str>,
    /// The company whose key the agent runs on.
    pub company: Option<OtherCompany>,
    /// What the agent's hooks last said.
    pub hook_state: Option<crate::WindowProcessStatus>,
    pub cli: CliTells,
    pub screen: Option<&'a str>,
    /// The readings of the account the agent runs on.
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

/// How long the refusal must stand before it counts when nothing else says so.
const QUOTA_SETTLE_SECS: i64 = 120;
/// The same for a tool that does not tell that it stopped, once its account
/// reads as used up. The screen may not be redrawn yet.
const QUIET_AT_LIMIT_SECS: i64 = 10;
/// The same for a refusal of Claude Code without the time of its reset: the menu
/// that says it is drawn right after the refusal is told.
const RESET_IS_DRAWN_SECS: i64 = 1;
/// How long before a refusal a reading may be to speak against it.
const USAGE_READING_SECS: i64 = 600;
/// From here an account can fill up between a reading and the refusal.
const NEARLY_FULL_PERCENT: f32 = 95.0;

const LIMIT_WITH_ROOM: &str = "The tool says that its usage limit is reached, but this account has room left, so gwt neither waits for the limit to end nor changes the account";

/// Whether an agent stopped. A limit is judged only then: a refusal on the
/// screen of an agent that works belongs to an earlier turn, or to a limit that
/// its tool lets this turn exceed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StandsStill {
    No,
    /// Nothing says that the turn ended, and the tool shows no work either.
    Quiet,
    Ended,
    /// The tool named the limit as what ended the turn.
    Refused,
}

fn stands_still(state: &RuntimePolicyState, input: &ScreenPolicyInput<'_>) -> StandsStill {
    use crate::WindowState::{Error, Idle, Stopped, Waiting};
    if state.quota_refusal_reported {
        StandsStill::Refused
    } else if state.turn_failure.is_some()
        || matches!(input.hook_state, Some(Idle | Waiting | Stopped | Error))
    {
        StandsStill::Ended
    } else if input
        .screen
        .is_some_and(gwt_core::usage::limit_notice::shows_work)
    {
        StandsStill::No
    } else {
        StandsStill::Quiet
    }
}

/// What the readings of an account say about its tool's own refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitUsage {
    Full,
    Room,
    /// No reading, or one from too long before: the refusal counts by itself.
    Unknown,
}

/// The window of a limit that a refusal names; `Err`: gwt reads no such one.
fn window_of_limit(name: &str) -> Result<gwt_core::usage::WindowKind, ()> {
    use gwt_core::usage::WindowKind;
    Ok(match name {
        "session" | "5-hour" => WindowKind::FiveHour,
        "weekly" => WindowKind::Weekly,
        "fable" | "fable weekly" | "weekly fable" => WindowKind::FableWeekly,
        "opus" | "opus weekly" | "weekly opus" => WindowKind::OpusWeekly,
        "sonnet" | "sonnet weekly" | "weekly sonnet" => WindowKind::SonnetWeekly,
        _ => return Err(()),
    })
}

/// The windows of single models count like the shared ones, and a refusal on
/// `screen` that names a limit gwt has no reading of counts by itself.
fn limit_usage(
    accounts: &[gwt_core::usage::ProviderUsage],
    screen: &str,
    refused_at: gwt_core::timestamp::UtcTimestamp,
    now: gwt_core::timestamp::UtcTimestamp,
) -> LimitUsage {
    let [account] = accounts else {
        return LimitUsage::Unknown;
    };
    let most = account
        .windows
        .iter()
        .filter(|window| window.resets_at.is_none_or(|reset| reset > now))
        .map(|window| window.used_percent)
        .reduce(f32::max);
    if account.limit_reached || most.is_some_and(|most| most.round() >= 100.0) {
        return LimitUsage::Full;
    }
    let named = gwt_core::usage::limit_notice::detect_provider_limit_screen_match(screen, now)
        .and_then(|refusal| refusal.limit);
    let reads_it = named.is_none_or(|name| {
        window_of_limit(&name)
            .is_ok_and(|kind| account.windows.iter().any(|window| window.kind == kind))
    });
    let read_at = account
        .fetched_at
        .filter(|_| account.state == gwt_core::usage::UsageState::Ok);
    let speaks_of_it = read_at.zip(most).is_some_and(|(read_at, most)| {
        reads_it
            && (refused_at - read_at).whole_seconds() <= USAGE_READING_SECS
            && (read_at >= refused_at || most < NEARLY_FULL_PERCENT)
    });
    if speaks_of_it {
        LimitUsage::Room
    } else {
        LimitUsage::Unknown
    }
}

/// The tool that is held: the company of a key, since the tool that runs on it
/// can go on with an account of its own.
fn limited_tool(company: Option<OtherCompany>, agent_id: Option<&str>) -> Option<&str> {
    company.map_or(agent_id, |company| Some(company.tool()))
}

fn limit_detail(notice: &gwt_core::usage::ProviderLimitNotice, agent_id: Option<&str>) -> String {
    let provider = provider_label(notice, agent_id);
    gwt_core::usage::describe_provider_limit_notice(notice, Some(provider.as_str()))
}

/// The refusal of a company's server as a limit, and what the pane says of it
/// (tools-and-accounts FR-045). gwt's own reading knows the reset in a time
/// zone, so it comes before the words of the refusal.
fn company_notice(
    company: OtherCompany,
    refusal: CompanyRefusal,
    accounts: &[gwt_core::usage::ProviderUsage],
    now: gwt_core::timestamp::UtcTimestamp,
) -> (gwt_core::usage::ProviderLimitNotice, String) {
    let used_up = || {
        let windows = accounts.iter().flat_map(|account| &account.windows);
        windows
            .filter(|window| window.used_percent.round() >= 100.0)
            .filter_map(|window| window.resets_at)
            .filter(|reset| *reset > now)
            .max()
    };
    let resets_at = (refusal.lacks == KeyLacks::Room)
        .then(|| used_up().or(refusal.resets_at.filter(|reset| *reset > now)))
        .flatten();
    let notice = gwt_core::usage::ProviderLimitNotice {
        provider: None,
        resets_at,
    };
    let name = company.name();
    let detail = match refusal.lacks {
        KeyLacks::Room => limit_detail(&notice, Some(&company.full_name())),
        KeyLacks::Money => format!(
            "{name} says that this key has no money left. Add money there, or turn the key off in Tools and accounts"
        ),
        KeyLacks::Plan => format!(
            "{name} says that the plan of this key has ended. Renew it there, or turn the key off in Tools and accounts"
        ),
        KeyLacks::Validity => format!(
            "{name} does not accept this key. Replace it in Tools and accounts, or turn it off there"
        ),
    };
    (notice, detail)
}

/// The limit of this agent's own provider that `text` tells of.
fn limit_in(
    text: &str,
    input: &ScreenPolicyInput<'_>,
) -> Option<gwt_core::usage::ProviderLimitNotice> {
    gwt_core::usage::detect_provider_limit_notice(text, input.now)
        .filter(|notice| notice.provider == quota_provider(input.agent_id))
}

/// When the account has room again, where the limits that every model shares say
/// that it is used up. One of a single model does not stop the others.
fn used_up_until(
    input: &ScreenPolicyInput<'_>,
) -> Option<Option<gwt_core::timestamp::UtcTimestamp>> {
    use gwt_core::usage::WindowKind;
    let [account] = input.accounts else {
        return None;
    };
    let is_fresh = account
        .fetched_at
        .is_some_and(|at| (input.now - at).whole_seconds() <= USAGE_READING_SECS);
    account
        .windows
        .iter()
        .filter(|window| matches!(window.kind, WindowKind::FiveHour | WindowKind::Weekly))
        .filter(|window| window.used_percent.round() >= 100.0)
        .filter(|window| window.resets_at.map_or(is_fresh, |reset| reset > input.now))
        .map(|window| window.resets_at)
        .max()
}

/// Whether the tool's report has the words of its maker for a plan of which
/// nothing is left. They are the limit whatever gwt read before.
fn says_its_plan_is_used_up(state: &RuntimePolicyState, input: &ScreenPolicyInput<'_>) -> bool {
    let words_of = (state.turn_failure.as_ref()).and_then(|failure| failure.used_up);
    input.company.is_none() && words_of.is_some() && words_of == tells_of_its_plan(input.agent_id)
}

/// The limit that the tool's own report told of, with its words, which its screen
/// need not show. The report of a refusal needs no words that gwt knows where the
/// readings say that the account is used up: a newer tool words it anew.
fn told_limit(
    state: &RuntimePolicyState,
    input: &ScreenPolicyInput<'_>,
) -> Option<(String, gwt_core::usage::ProviderLimitNotice)> {
    // The server of another company refuses in its own words.
    if input.company.is_some() {
        return None;
    }
    let failure = state.turn_failure.as_ref()?;
    if let Some(words) = &failure.plan_limit {
        if let Some(mut notice) = limit_in(words, input) {
            // Not every refusal says until when.
            notice.resets_at = notice.resets_at.or_else(|| used_up_until(input).flatten());
            return Some((words.clone(), notice));
        }
    }
    let own = tells_of_its_plan(input.agent_id);
    if says_its_plan_is_used_up(state, input) {
        let notice = gwt_core::usage::ProviderLimitNotice {
            provider: own,
            resets_at: used_up_until(input).flatten(),
        };
        return Some((failure.error.summary.clone(), notice));
    }
    if !state.quota_refusal_reported || failure.error.is_a_crowd() {
        return None;
    }
    let notice = gwt_core::usage::ProviderLimitNotice {
        provider: Some(quota_provider(input.agent_id).or(own)?),
        resets_at: used_up_until(input)?,
    };
    Some((String::new(), notice))
}

/// What a refusal rests on. The account it names is the tool's own sign-in,
/// which another sign-in can replace. One of the further accounts is no such
/// replacement, so a refusal there names none.
fn refusal_evidence(
    now: gwt_core::timestamp::UtcTimestamp,
    window_id: &str,
    screen: &str,
    agent_id: Option<&str>,
    accounts: &[gwt_core::usage::ProviderUsage],
) -> crate::SchedulerProviderQuotaHoldEvidence {
    let mut evidence = crate::SchedulerProviderQuotaHoldEvidence::screen_notice(
        &now.to_rfc3339_millis(),
        window_id,
        screen,
    )
    .with_poller(agent_id, accounts);
    if let [account] = accounts {
        let own = account.provider.agent_command();
        if account.pool_account_id.as_deref().unwrap_or(own) != own {
            evidence.account_id = None;
        }
    }
    evidence
}

/// Whose plan `session` uses up. A model server uses up none of the maker of
/// its tool, and only Z.ai says what is left of its own.
fn provider_of_session(session: &gwt_agent::Session) -> Option<gwt_core::usage::UsageProvider> {
    let on_a_server =
        (session.execution_account.as_ref()).is_some_and(|account| account.is_model_server());
    if !on_a_server {
        let tool = Some(session.agent_id.command());
        return quota_provider(tool).or_else(|| tells_of_its_plan(tool));
    }
    let company = crate::execution_environments::companies::company_of_session(session)?;
    crate::scheduler::usage_provider_for_agent(company.tool())
}

/// The readings of the account that `session` runs on, of all of `accounts`.
pub fn readings_of_session(
    session: &gwt_agent::Session,
    accounts: &[gwt_core::usage::ProviderUsage],
) -> Vec<gwt_core::usage::ProviderUsage> {
    let Some(provider) = provider_of_session(session) else {
        return Vec::new();
    };
    let default = provider.agent_command();
    let runs_on = session
        .execution_account
        .as_ref()
        .map_or(default, |account| account.account_id.as_str());
    accounts
        .iter()
        .filter(|row| row.provider == provider)
        .find(|row| row.pool_account_id.as_deref().unwrap_or(default) == runs_on)
        .cloned()
        .into_iter()
        .collect()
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
    let start_question_due = state.start_question_due.take();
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
        state.quota_candidate_due = None;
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
    let told = told_limit(state, &input);
    // The limit menu names credits too, and its own quota rules handle it. A tool
    // that told of its limit shows that menu, whatever words it has.
    let credits_choice = told.is_none()
        && provider == crate::window_state::ApprovalPromptProvider::ClaudeCode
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
    // agent-management FR-255: the tool that asks runs until it has an answer,
    // so its hooks alone say that the agent works.
    if let Some(screen) = input.screen {
        let asks = state.asked
            && crate::window_state::choice_is_open(provider, screen)
            && crate::window_state::approval_prompt_fingerprint(provider, screen).is_none();
        let told = state.approval.is_some_and(|prompt| prompt.question);
        if asks {
            if !told {
                state.approval = Some(ApprovalPromptState {
                    question: true,
                    ..Default::default()
                });
                outcome.detail = Some(question_detail(input.agent_id));
            }
            state.approval_settle_at = None;
            return outcome;
        }
        if told {
            state.approval = None;
            state.approval_settle_at = None;
            outcome.clear_detail = true;
        }
    }
    let trust_question = input.screen.is_some_and(|screen| {
        crate::window_state::directory_trust_prompt_fingerprint(provider, screen).is_some()
    });
    if trust_question {
        outcome.failure = Some(crate::SchedulerFailure::CodexDirectoryTrustPrompt);
    }
    // agent-management FR-249: whatever the tool asks before it reports its
    // start, an update, the folder, its hooks, nothing else goes on until the
    // person answers.
    if let Some(screen) = input.screen {
        // A limit and a lost sign-in have rules of their own, which also draw a
        // menu.
        let has_its_own_rule = || {
            gwt_core::usage::detect_provider_limit_notice(screen, input.now).is_some()
                || gwt_core::usage::limit_notice::detect_provider_auth_notice(screen).is_some()
        };
        let asks = input.hook_state == Some(crate::WindowProcessStatus::Starting)
            && if trust_question {
                !input.queued
            } else {
                crate::window_state::choice_is_open(provider, screen)
                    && crate::window_state::approval_prompt_fingerprint(provider, screen).is_none()
                    && !has_its_own_rule()
            };
        let told = state.approval.is_some_and(|prompt| prompt.at_start);
        if !asks {
            if told {
                state.approval = None;
                state.approval_settle_at = None;
                outcome.clear_detail = true;
            }
        } else if told {
            return outcome;
        } else {
            let due = start_question_due.unwrap_or(input.monotonic_now + START_QUESTION_SETTLE);
            if trust_question || input.monotonic_now >= due {
                state.approval_settle_at = None;
                // Nothing below looks at these while the question stands.
                state.quota_candidate_since = None;
                state.quota_candidate_due = None;
                state.sign_in_notice = None;
                state.approval = Some(ApprovalPromptState {
                    at_start: true,
                    ..Default::default()
                });
                outcome.detail = Some(start_question_detail(input.agent_id));
                return outcome;
            }
            state.start_question_due = Some(due);
        }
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
    let mut not_the_limit = None;
    let mut its_time_is_drawn_next = false;
    let limited = limited_tool(input.company, input.agent_id);
    if state.quota_hold.is_none() {
        let of_company = input.company.and_then(|company| {
            let refused = |text: &str, refusal| (text.to_owned(), company, refusal);
            let on_screen = || {
                let screen = input.screen?;
                company_refusal::on_screen(screen).map(|refusal| refused(screen, refusal))
            };
            // The report is about the turn that ended last, the screen may not.
            let report = state.turn_failure.as_ref();
            report
                .and_then(|failure| {
                    let refusal = failure.company_refusal?;
                    Some(refused(&failure.error.summary, refusal))
                })
                .or_else(on_screen)
                // A server that is only busy says it in the same words, so
                // they count only where gwt read that the plan is used up.
                .filter(|(text, _, refusal)| {
                    refusal.certain
                        || limit_usage(input.accounts, text, input.now, input.now)
                            == LimitUsage::Full
                })
        });
        let certain = match &of_company {
            Some((.., refusal)) => refusal.certain,
            None => says_its_plan_is_used_up(state, &input),
        };
        let (refusal, notice, detail) = match &of_company {
            Some((text, company, refusal)) => {
                let (notice, detail) =
                    company_notice(*company, *refusal, input.accounts, input.now);
                (text.as_str(), Some(notice), detail)
            }
            None if input.company.is_some() => Default::default(),
            None => input
                .screen
                .and_then(|screen| Some((screen, limit_in(screen, &input)?)))
                .or_else(|| {
                    told.as_ref()
                        .map(|(words, it)| (words.as_str(), it.clone()))
                })
                .map(|(words, notice)| {
                    let own = tells_of_its_plan(input.agent_id).and(input.agent_id);
                    let own = own.and_then(gwt_agent::resolve_agent_id);
                    let name = own.as_ref().map(|tool| tool.display_name());
                    let detail = limit_detail(&notice, name.or(input.agent_id));
                    (words, Some(notice), detail)
                })
                .unwrap_or_default(),
        };
        let stands = stands_still(state, &input);
        match notice {
            None => {
                state.quota_candidate_since = None;
                state.quota_candidate_due = None;
                state.released_quota_notice = None;
            }
            Some(notice) if state.released_quota_notice.as_ref() == Some(&notice) => {}
            // Codex goes on with a turn it began before the limit, and what the
            // screen says about an earlier refusal is over then.
            Some(_) if stands == StandsStill::No => {
                state.quota_candidate_since = None;
                state.quota_candidate_due = None;
            }
            Some(notice) => {
                state.released_quota_notice = None;
                let first_seen = *state.quota_candidate_since.get_or_insert(input.now);
                let usage = match certain {
                    // The answer of the company's own server is the limit.
                    true => LimitUsage::Full,
                    false => limit_usage(input.accounts, refusal, first_seen, input.now),
                };
                let settles = match (stands, usage) {
                    (StandsStill::Refused, _)
                        if notice.resets_at.is_none()
                            && notice.provider
                                == Some(gwt_core::usage::UsageProvider::ClaudeCode) =>
                    {
                        RESET_IS_DRAWN_SECS
                    }
                    (StandsStill::Refused, _) | (StandsStill::Ended, LimitUsage::Full) => 0,
                    (StandsStill::Quiet, LimitUsage::Full) => QUIET_AT_LIMIT_SECS,
                    _ => QUOTA_SETTLE_SECS,
                };
                let due = first_seen + time::Duration::seconds(settles);
                if input.now < due {
                    state.quota_candidate_due = Some(due);
                    its_time_is_drawn_next = settles == RESET_IS_DRAWN_SECS;
                } else if usage == LimitUsage::Room {
                    state.quota_candidate_due = None;
                    not_the_limit = Some(gwt_core::usage::ProviderApiError {
                        http_status: None,
                        summary: LIMIT_WITH_ROOM.into(),
                        transient: false,
                    });
                } else {
                    state.quota_candidate_since = None;
                    state.quota_candidate_due = None;
                    let evidence = refusal_evidence(
                        input.now,
                        input.window_id,
                        refusal,
                        limited,
                        input.accounts,
                    );
                    let failure = provider_usage_limit_failure(&notice, limited, Some(evidence));
                    outcome.detail = Some(detail);
                    outcome.failure = Some(failure.clone());
                    state.quota_hold = Some(failure);
                }
            }
        }
    }
    if its_time_is_drawn_next {
        // It is a limit, and only its time is missing. Told as another error
        // until then, it would wake the Project Manager for each limit.
        state.api_error = None;
        return outcome;
    }
    let mut auth_agent = input
        .screen
        .and_then(gwt_core::usage::limit_notice::detect_provider_auth_notice)
        // A refused key of another company says nothing about the tool's own
        // sign-in.
        .filter(|provider| {
            input.company.is_none() && Some(*provider) == sign_in_provider(input.agent_id)
        })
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
        })
        .or(not_the_limit)
        .or_else(|| Some(state.turn_failure.as_ref()?.error.clone()));
    if input.cli.reports_failures
        && input.cli.resumed
        && !state.heard_of_model
        && state.turn_failure.is_none()
        && detected.is_some()
    {
        state.released_api_error = detected.clone();
    }
    if state.released_api_error.is_some() {
        if detected == state.released_api_error {
            detected = None;
            auth_agent = None;
        } else if detected.is_some() {
            state.released_api_error = None;
        }
    }
    // A CLI that tells when a turn failed works until it tells, however long it
    // thinks after it was told to go on.
    if input.cli.reports_failures && input.hook_state == Some(crate::WindowState::Running) {
        if let Some((at, _)) = state
            .sign_in_notice
            .as_mut()
            .and_then(|notice| notice.answered.as_mut())
        {
            *at = input.monotonic_now;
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
        state.quota_candidate_due = None;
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

/// Why the turn ended before its end, as far as the tool itself says so. Words
/// on a screen alone can be of an earlier turn.
pub fn early_stop(state: &RuntimePolicyState) -> Option<String> {
    if state.approval.is_some() || state.quota_hold.is_some() || state.sign_in_notice.is_some() {
        return None;
    }
    if state.cut_off {
        return Some("someone interrupted its turn in its terminal, and says there how it goes on. Leave it until then, unless that was you.".into());
    }
    let error = state.api_error.as_ref()?;
    (state.turn_failure.is_some()
        || error.is_codex_at_capacity()
        || error.is_codex_interrupted()
        || error.summary == LIMIT_WITH_ROOM)
        .then(|| error.summary.clone())
}

/// Whether the request that ended the turn may do on a second try, so that the
/// agent is told once to go on.
pub fn turn_can_go_on(state: &RuntimePolicyState) -> bool {
    state.approval.is_none()
        && state.quota_hold.is_none()
        && state.api_error.as_ref().is_some_and(|error| {
            error.is_codex_at_capacity()
                || error.transient
                    && state
                        .turn_failure
                        .as_ref()
                        .is_some_and(|failure| failure.passes)
        })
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
    state.quota_candidate_due = None;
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
                    queued: false,
                    window_id: "owner::agent",
                    preset: WindowPreset::Agent,
                    agent_id: Some(agent),
                    company: None,
                    hook_state: None,
                    cli: Default::default(),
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
                    queued: false,
                    window_id: "owner::agent",
                    preset: WindowPreset::Agent,
                    agent_id: Some("claude"),
                    company: None,
                    hook_state: None,
                    cli: Default::default(),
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
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some(agent),
                    company: None,
                    hook_state: None,
                    cli: Default::default(),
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

    /// Claude Code opens a menu at its limit that also sells credits. Nobody has
    /// to close it before gwt goes on with another account.
    #[test]
    fn a_reported_limit_does_not_wait_for_its_menu_to_close() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        use gwt_core::usage::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let account = |used: f32| ProviderUsage {
            windows: vec![UsageWindow::new(WindowKind::Weekly, used, None)],
            fetched_at: Some(now),
            ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Ok)
        };
        let refusal = "You've hit your monthly spend limit · raise it at clau.de/usage-credits";
        let menu = "What do you want to do?\n\n❯ 1. Stop and wait for limit to reset\n  2. Wait here, then continue automatically at Dec 31 at 6am\n  3. Add funds to continue with usage credits";
        let reworded = "How do you want to go on?\n\n❯ 1. Rest\n  2. Pay with usage credits";
        // Whether the limit is known, and whether the person is waited for.
        let look = |screen: &str, reported: Option<&str>, used| {
            let mut state = RuntimePolicyState {
                quota_refusal_reported: reported.is_some(),
                turn_failure: reported
                    .map(|said| gwt_core::usage::TurnFailure::new("rate_limit", Some(said))),
                ..Default::default()
            };
            let drawn = now + time::Duration::seconds(super::RESET_IS_DRAWN_SECS);
            let mut observe = |screen: &str, now| {
                let input = ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    company: None,
                    hook_state: Some(crate::WindowState::Running),
                    cli: Default::default(),
                    screen: Some(screen),
                    accounts: &[account(used)],
                    now,
                    monotonic_now: std::time::Instant::now(),
                };
                let outcome = observe_screen_policy(&mut state, input);
                (outcome, state.quota_candidate_due)
            };
            let (mut outcome, due) = observe(screen, now);
            // The time of the reset can come a moment after the refusal.
            if due == Some(drawn) {
                assert_eq!(outcome.failure, None);
                let (told, _) = observe(screen, drawn);
                outcome = told;
            }
            // The person is told of it where no other account takes the work.
            let held = state.quota_hold.is_some();
            assert_eq!(outcome.failure.is_some(), held);
            let detail = outcome.detail.unwrap_or_default();
            assert_eq!(detail.contains("usage limit reached"), held, "{detail}");
            (held, state.approval.is_some())
        };
        assert_eq!(look(menu, Some(refusal), 100.0), (true, false));
        assert_eq!(look(reworded, Some(refusal), 100.0), (true, false));
        // Words that gwt does not know, on an account that is used up.
        let new_words = "No more for this week.";
        assert_eq!(look(reworded, Some(new_words), 100.0), (true, false));
        assert_eq!(look(reworded, Some(new_words), 40.0), (false, true));
        // A crowded provider, and a choice that comes without a refusal.
        let crowded = "API Error: 429 Too many requests";
        assert_eq!(look(reworded, Some(crowded), 100.0), (false, true));
        for crowded in [
            "API Error: Server is temporarily limiting requests (not your usage limit)",
            "API Error: Request rejected (429) · this may be a temporary capacity issue",
        ] {
            assert_eq!(look(reworded, Some(crowded), 100.0), (false, true));
        }
        assert_eq!(look(reworded, None, 100.0), (false, true));
    }

    /// agent-interruption-lifecycle FR-090: Claude Code tells of the refusal
    /// before it draws the menu that says when the account has room again.
    #[test]
    fn a_refusal_waits_a_moment_for_the_time_of_its_reset() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        let now = "2026-12-30T12:00:00Z".parse().unwrap();
        let refusal = "You've hit your monthly spend limit · raise it at clau.de/usage-credits";
        let menu = "What do you want to do?\n\n❯ 1. Stop and wait for limit to reset\n  2. Wait here, then continue automatically at Dec 31 at 6am\n  3. Add funds to continue with usage credits";
        let mut state = RuntimePolicyState {
            quota_refusal_reported: true,
            turn_failure: Some(gwt_core::usage::TurnFailure::new(
                "rate_limit",
                Some(refusal),
            )),
            ..Default::default()
        };
        let mut observe = |screen: &str| {
            let input = ScreenPolicyInput {
                queued: false,
                window_id: "owner::agent",
                preset: crate::WindowPreset::Agent,
                agent_id: Some("claude"),
                company: None,
                hook_state: Some(crate::WindowState::Running),
                cli: Default::default(),
                screen: Some(screen),
                accounts: &[],
                now,
                monotonic_now: std::time::Instant::now(),
            };
            let failure = observe_screen_policy(&mut state, input).failure;
            (failure, super::early_stop(&state))
        };
        let above = format!("❯ How far is it?\n  ⎿  {refusal}\n");
        // Until then it is no other error that the Project Manager hears of.
        assert_eq!(observe(&above), (None, None));
        let (Some(crate::SchedulerFailure::ProviderUsageLimit { resets_at, .. }), None) =
            observe(&format!("{above}\n{menu}"))
        else {
            panic!("the limit is told as soon as the menu is there");
        };
        assert!(resets_at.is_some(), "with the time that it has");
    }

    /// The limit of another model, and a reading from before the reset, say
    /// nothing about words that gwt does not know.
    #[test]
    fn unknown_words_are_the_limit_only_where_the_shared_limits_are_used_up() {
        use super::{told_limit, RuntimePolicyState, ScreenPolicyInput};
        use gwt_core::usage::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let later = now + time::Duration::days(3);
        let before = now - time::Duration::hours(1);
        let told_on = |company, said: &str, windows: Vec<UsageWindow>, read_at| {
            let state = RuntimePolicyState {
                quota_refusal_reported: true,
                turn_failure: Some(gwt_core::usage::TurnFailure::new("rate_limit", Some(said))),
                ..Default::default()
            };
            let account = ProviderUsage {
                windows,
                limit_reached: true,
                fetched_at: Some(read_at),
                ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Ok)
            };
            let input = ScreenPolicyInput {
                queued: false,
                window_id: "owner::agent",
                preset: crate::WindowPreset::Agent,
                agent_id: Some("claude"),
                company,
                hook_state: Some(crate::WindowState::Running),
                cli: Default::default(),
                screen: None,
                accounts: &[account],
                now,
                monotonic_now: std::time::Instant::now(),
            };
            told_limit(&state, &input).map(|(_, notice)| notice.resets_at)
        };
        let told = |said: &str, windows, read_at| told_on(None, said, windows, read_at);
        let new_words = "No more for this week.";
        let window = UsageWindow::new;
        let weekly = |used, reset| vec![window(WindowKind::Weekly, used, reset)];
        assert_eq!(
            told(new_words, weekly(100.0, Some(later)), now),
            Some(Some(later))
        );
        assert_eq!(told(new_words, weekly(100.0, None), now), Some(None));
        // The server of another company has rules of its own.
        let zai = Some(gwt_agent::model_connection::OtherCompany::ZAi);
        assert_eq!(told_on(zai, new_words, weekly(100.0, None), now), None);
        assert_eq!(told(new_words, weekly(100.0, None), before), None);
        assert_eq!(told(new_words, weekly(100.0, Some(before)), before), None);
        let mut one_model = weekly(30.0, Some(later));
        one_model.push(window(WindowKind::FableWeekly, 100.0, Some(later)));
        assert_eq!(told(new_words, one_model, now), None);
        // Words that gwt knows, and that do not say until when.
        let spend = "You've hit your monthly spend limit · raise it at clau.de/usage-credits";
        assert_eq!(
            told(spend, weekly(100.0, Some(later)), now),
            Some(Some(later))
        );
        assert_eq!(told(spend, Vec::new(), now), Some(None));
    }

    /// agent-management FR-251: a conversation that was opened with nothing to
    /// do has started once it has rested at its input line for a while.
    #[test]
    fn a_codex_that_was_opened_with_nothing_to_do_is_not_still_starting() {
        use super::{
            composed_policy_status, note_rest_before_the_first_hook, ApprovalPromptState,
            RuntimePolicyState,
        };
        use crate::WindowState::{Idle, Running, Starting, Waiting};
        let rests = "• All done.\n\n› Ask Codex to do anything\n\n  2 warnings";
        let works = "• Working (3s • esc to interrupt)\n\n› Ask Codex to do anything";
        let start = std::time::Instant::now();
        let at = |seconds| start + std::time::Duration::from_secs(seconds);
        let look = |state: &mut RuntimePolicyState, seconds, agent, hook, screen| {
            note_rest_before_the_first_hook(
                state,
                Some(agent),
                Some(hook),
                Some(screen),
                at(seconds),
            );
            composed_policy_status(state, Running, crate::WindowPreset::Agent, Some(hook), true)
        };
        let mut state = RuntimePolicyState::default();
        assert_eq!(look(&mut state, 0, "codex", Starting, rests), Starting);
        assert_eq!(look(&mut state, 19, "codex", Starting, rests), Starting);
        assert_eq!(
            state.start_rest_due,
            Some(at(20)),
            "it is looked at again by itself"
        );
        assert_eq!(look(&mut state, 20, "codex", Starting, rests), Idle);
        assert_eq!(look(&mut state, 500, "codex", Starting, rests), Idle);
        assert!(
            state.start_rest_due.is_none(),
            "nothing is left to wake for"
        );

        // It works, and its hooks stay silent: it does not read as at rest.
        assert_eq!(look(&mut state, 501, "codex", Starting, works), Starting);
        assert_eq!(look(&mut state, 510, "codex", Starting, rests), Starting);
        assert_eq!(look(&mut state, 530, "codex", Starting, rests), Idle);
        // Its hook says how it goes on.
        assert_eq!(look(&mut state, 531, "codex", Running, rests), Running);
        assert!(!state.rests_unheard);
        for seconds in [600, 700] {
            assert_eq!(
                look(&mut state, seconds, "claude", Starting, rests),
                Starting
            );
        }
        state.approval = Some(ApprovalPromptState::default());
        for seconds in [800, 900] {
            assert_eq!(look(&mut state, seconds, "codex", Starting, rests), Waiting);
        }
        assert!(!state.rests_unheard, "it asks something");
    }

    /// agent-management FR-249: what the tool asks before it reports its start
    /// waits for the person, the folder at once and the rest after a while.
    #[test]
    fn a_question_before_the_start_waits_for_a_person() {
        use super::{
            composed_policy_status, observe_screen_policy, start_question_detail,
            RuntimePolicyState, ScreenPolicyInput,
        };
        use crate::WindowState::{Running, Starting, Waiting};
        let update = "Update available! 0.179.0 -> 0.180.0\n\n› 1. Update now (runs `bun install -g @openai/codex`)\n  2. Skip\n  3. Skip until next version\n\nPress enter to continue";
        let folder = "Folder access\n/w/work/20261227-1127\n\nTrust this folder? Codex can read, edit, and run files here.\n\n› 1. Trust and continue\n  2. Quit\n\nenter continue · esc quit";
        let approval = "Would you like to run the following command?\n\n  cargo test\n\n› 1. Yes, proceed\n  2. No, and tell Codex what to do differently\n\nPress enter to confirm or esc to cancel";
        let composer = "OpenAI Codex\n\n› Fix the login page";
        let start = std::time::Instant::now();
        let seconds = std::time::Duration::from_secs;
        let look = |state: &mut RuntimePolicyState, at: u64, hook_state, screen: &str| {
            let outcome = observe_screen_policy(
                state,
                ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("codex"),
                    company: None,
                    hook_state: Some(hook_state),
                    cli: Default::default(),
                    screen: Some(screen),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: start + seconds(at),
                },
            );
            let shown = composed_policy_status(
                state,
                Running,
                crate::WindowPreset::Agent,
                Some(hook_state),
                true,
            );
            (shown, outcome)
        };
        let told = Some(start_question_detail(Some("codex")));

        let mut state = RuntimePolicyState::default();
        assert_eq!(look(&mut state, 0, Starting, update).0, Starting);
        assert_eq!(state.start_question_due, Some(start + seconds(20)));
        // Output meanwhile does not put it off.
        assert_eq!(look(&mut state, 19, Starting, update).0, Starting);
        assert_eq!(state.start_question_due, Some(start + seconds(20)));
        let (shown, outcome) = look(&mut state, 20, Starting, update);
        assert_eq!((shown, outcome.detail), (Waiting, told.clone()));
        assert!(outcome.failure.is_none() && outcome.permission_prompt.is_none());
        assert!(
            state.start_question_due.is_none(),
            "nothing is left to wake for"
        );
        let (shown, outcome) = look(&mut state, 21, Starting, update);
        assert_eq!((shown, outcome.detail), (Waiting, None));
        // The next question follows at once: it waits on without a gap.
        assert_eq!(look(&mut state, 22, Starting, folder).0, Waiting);
        let (shown, outcome) = look(&mut state, 23, Starting, composer);
        assert_eq!((shown, outcome.clear_detail), (Starting, true));

        // The folder is asked for by nobody but Codex, and gwt never answers it.
        let mut state = RuntimePolicyState::default();
        let (shown, outcome) = look(&mut state, 0, Starting, folder);
        assert_eq!((shown, outcome.detail), (Waiting, told));
        assert!(matches!(
            outcome.failure,
            Some(crate::SchedulerFailure::CodexDirectoryTrustPrompt)
        ));

        // A task of the queue is handed over instead (FR-232).
        let mut state = RuntimePolicyState::default();
        let outcome = observe_screen_policy(
            &mut state,
            ScreenPolicyInput {
                queued: true,
                window_id: "owner::agent",
                preset: crate::WindowPreset::Agent,
                agent_id: Some("codex"),
                company: None,
                hook_state: Some(Starting),
                cli: Default::default(),
                screen: Some(folder),
                accounts: &[],
                now: gwt_core::timestamp::UtcTimestamp::now(),
                monotonic_now: start,
            },
        );
        assert!(outcome.failure.is_some() && outcome.detail.is_none());
        assert!(state.approval.is_none());

        // The menu of a limit keeps the rules of the limit, and its timer.
        let limit = "You've hit your weekly limit · resets 3am (Asia/Tokyo)\n/usage-credits \n\nWhat do you want to do?\n\n❯ 1. Wait for limit to reset\n  2. Add usage credits\n\nEnter to confirm · Esc to cancel";
        let now = gwt_core::timestamp::UtcTimestamp::now();
        assert!(gwt_core::usage::detect_provider_limit_notice(limit, now).is_some());
        let mut state = RuntimePolicyState::default();
        for at in [0, 30] {
            observe_screen_policy(
                &mut state,
                ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    company: None,
                    hook_state: Some(Starting),
                    cli: Default::default(),
                    screen: Some(limit),
                    accounts: &[],
                    now,
                    monotonic_now: start + seconds(at),
                },
            );
            assert!(state.approval.is_none() && state.quota_candidate_due.is_some());
        }

        // One that is answered in time is not told, and the time starts again.
        let mut state = RuntimePolicyState::default();
        look(&mut state, 0, Starting, update);
        assert_eq!(look(&mut state, 5, Starting, composer).0, Starting);
        assert!(state.start_question_due.is_none());
        assert_eq!(look(&mut state, 21, Starting, update).0, Starting);
        // After the start, a menu is the agent's own business.
        let mut state = RuntimePolicyState::default();
        look(&mut state, 0, Starting, update);
        assert_eq!(look(&mut state, 30, Running, update).0, Running);
        assert!(state.start_question_due.is_none());
        // A permission keeps its own way.
        let mut state = RuntimePolicyState::default();
        let (shown, outcome) = look(&mut state, 0, Starting, approval);
        assert_eq!(shown, Waiting);
        assert!(outcome.permission_prompt.is_some() && outcome.detail.is_none());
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
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    company: None,
                    hook_state: None,
                    cli: Default::default(),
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

    /// tools-and-accounts FR-047: only the pane of Grok Build says something
    /// about its sign-in, and work goes no further there.
    #[test]
    fn grok_build_that_asks_to_sign_in_again_waits_for_the_person() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        let asks = "  Authentication required: your session has expired or your credentials were\n  rejected. Run /login to re-authenticate, then resend your message.";
        let failure = |agent_id: &str| {
            observe_screen_policy(
                &mut RuntimePolicyState::default(),
                ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some(agent_id),
                    company: None,
                    hook_state: None,
                    cli: Default::default(),
                    screen: Some(asks),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: std::time::Instant::now(),
                },
            )
            .failure
        };
        assert!(matches!(
            failure("grok"),
            Some(crate::SchedulerFailure::ProviderAuthenticationRequired { provider, .. })
                if provider == "grok"
        ));
        assert!(failure("claude").is_none());
    }

    /// launch-resolver FR-024: the work goes on elsewhere, as from any tool.
    #[test]
    fn grok_build_with_nothing_left_is_held_like_a_tool_at_its_limit() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        let held = |agent_id: &str, said: &str| {
            let mut state = RuntimePolicyState {
                quota_refusal_reported: true,
                turn_failure: Some(gwt_core::usage::TurnFailure::new("rate_limit", Some(said))),
                ..Default::default()
            };
            observe_screen_policy(
                &mut state,
                ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some(agent_id),
                    company: None,
                    hook_state: Some(crate::WindowState::Idle),
                    cli: Default::default(),
                    screen: Some(""),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: std::time::Instant::now(),
                },
            );
            state.quota_hold
        };
        let used_up = "Turn failed: Request failed (402): Grok Build usage balance exhausted";
        assert!(matches!(
            held("grok", used_up),
            Some(crate::SchedulerFailure::ProviderUsageLimit { provider, resets_at: None, .. })
                if provider == "grok"
        ));
        let google = "Individual quota reached. Resets in 6h.";
        assert!(matches!(
            held("agy", google),
            Some(crate::SchedulerFailure::ProviderUsageLimit { provider, .. }) if provider == "agy"
        ));
        assert!(held("grok", google).is_none() && held("agy", used_up).is_none());
        assert!(held("agy", "RESOURCE_EXHAUSTED (code 429)").is_none());
        assert!(held("claude", used_up).is_none());
        let pause =
            "You've hit the rate limit for your plan. Upgrade your account or try again later.";
        assert!(held("grok", pause).is_none());
    }

    /// skill-system-and-hooks FR-237: Claude Code says in its report that the
    /// plan is used up, and its screen shows something else by then.
    #[test]
    fn a_limit_that_only_the_report_names_stops_the_agent_too() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        let words = "You've hit your weekly limit";
        let now = gwt_core::timestamp::UtcTimestamp::now();
        // The report does not say until when, so the screen has a moment to.
        let drawn = now + time::Duration::seconds(super::RESET_IS_DRAWN_SECS);
        let observe = |state: &mut RuntimePolicyState, screen, now| {
            observe_screen_policy(
                state,
                ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    company: None,
                    hook_state: Some(crate::WindowState::Running),
                    cli: Default::default(),
                    screen: Some(screen),
                    accounts: &[],
                    now,
                    monotonic_now: std::time::Instant::now(),
                },
            )
        };
        for (said, held) in [(words, true), ("API Error: 529 Overloaded.", false)] {
            let mut state = RuntimePolicyState {
                quota_refusal_reported: true,
                turn_failure: Some(gwt_core::usage::TurnFailure::new("rate_limit", Some(said))),
                ..Default::default()
            };
            let screen = "● Done so far.\n\n❯ ";
            let mut outcome = observe(&mut state, screen, now);
            if held {
                assert_eq!(outcome.failure, None);
                assert_eq!(state.quota_candidate_due, Some(drawn));
                outcome = observe(&mut state, screen, drawn);
            }
            assert_eq!(state.quota_hold.is_some(), held, "{said}");
            assert_eq!(outcome.failure.is_some(), held);
            let detail = outcome.detail.unwrap();
            assert_eq!(detail.contains("usage limit reached"), held, "{detail}");
            assert_eq!(state.api_error.is_some(), !held);
            // The next look at the same words finds nothing new.
            assert!(observe(&mut state, "❯ ", drawn).failure.is_none());
        }
    }

    /// Owner's rule of 2026-12-27: a usage limit stopped an agent only when the
    /// account is used up and the agent stopped, whatever the tool is. Codex goes
    /// on past 100 % until its turn ends; Claude Code stops in the middle.
    #[test]
    fn a_usage_limit_needs_a_full_account_and_an_agent_that_stopped() {
        use super::{observe_screen_policy, RuntimePolicyState, ScreenPolicyInput};
        use crate::WindowState::{Idle, Running};
        use gwt_core::usage::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
        let start = gwt_core::timestamp::UtcTimestamp::now();
        let at = |seconds: i64| start + time::Duration::seconds(seconds);
        let codex = "■ You've hit your usage limit. Upgrade to Pro to purchase more credits.";
        let claude =
            "You've hit your weekly limit\n/usage-credits to finish what you are working on.";
        let working = |screen: &str| format!("{screen}\n\n• Working (3s • esc to interrupt)");
        let reading = |provider, used: f32, reached, read_at| ProviderUsage {
            windows: vec![UsageWindow::new(WindowKind::Weekly, used, None)],
            limit_reached: reached,
            fetched_at: Some(read_at),
            ..ProviderUsage::degraded(provider, UsageState::Ok)
        };
        // When the agent counts as stopped by the limit; `None`: never.
        let held_after =
            |agent: &str, screen: &str, hook, refused, account: Option<ProviderUsage>| {
                let mut state = RuntimePolicyState {
                    quota_refusal_reported: refused,
                    ..Default::default()
                };
                let accounts: Vec<_> = account.into_iter().collect();
                let held = [0, 1, 9, 10, 119, 120, 3600].into_iter().find(|seconds| {
                    observe_screen_policy(
                        &mut state,
                        ScreenPolicyInput {
                            queued: false,
                            window_id: "owner::agent",
                            preset: crate::WindowPreset::Agent,
                            agent_id: Some(agent),
                            company: None,
                            hook_state: hook,
                            cli: Default::default(),
                            screen: Some(screen),
                            accounts: &accounts,
                            now: at(*seconds),
                            monotonic_now: std::time::Instant::now(),
                        },
                    );
                    state.quota_hold.is_some()
                });
                assert!(
                    state.quota_candidate_due.is_none(),
                    "nothing is left to wait for"
                );
                (held, state.api_error.is_some())
            };
        for (agent, provider, screen) in [
            ("codex", UsageProvider::Codex, codex),
            ("claude", UsageProvider::ClaudeCode, claude),
        ] {
            let full = |reached| Some(reading(provider, 100.0, reached, start));
            let held = |hook, refused, account| held_after(agent, screen, hook, refused, account);
            // Full, and it still works on its turn.
            for reached in [false, true] {
                assert_eq!(
                    held_after(agent, &working(screen), Some(Running), false, full(reached)),
                    (None, false),
                    "{agent} goes on"
                );
            }
            // Full and stopped.
            assert_eq!(held(Some(Idle), false, full(false)), (Some(0), false));
            // Claude Code draws the time of the reset a moment after its refusal.
            let refused = Some(i64::from(agent == "claude"));
            assert_eq!(held(Some(Running), true, full(false)), (refused, false));
            // Full, and nothing tells that the turn ended.
            assert_eq!(held(Some(Running), false, full(true)), (Some(10), false));
            // Stopped, and no reading speaks of now.
            let old = reading(provider, 40.0, false, at(-3600));
            let nearly = reading(provider, 97.0, false, at(-60));
            for account in [None, Some(old), Some(nearly)] {
                assert_eq!(held(Some(Idle), false, account.clone()), (Some(120), false));
                assert_eq!(held(Some(Running), true, account), (refused, false));
            }
            // Stopped, but the account is not full: another reason.
            let room = Some(reading(provider, 40.0, false, at(-60)));
            assert_eq!(held(Some(Running), true, room.clone()), (None, true));
            assert_eq!(held(Some(Idle), false, room), (None, true));
            // One window of all of them is full.
            let mut model = reading(provider, 40.0, false, at(-60));
            model
                .windows
                .push(UsageWindow::new(WindowKind::FableWeekly, 100.0, None));
            assert_eq!(held(Some(Idle), false, Some(model)), (Some(0), false));
            // Stopped and full, but the tool names no limit.
            assert_eq!(
                held_after(agent, "● Done.", Some(Idle), true, full(true)),
                (None, false)
            );
        }
        // A limit that gwt has no reading of counts by the refusal alone.
        for (name, held) in [
            ("weekly", None),
            ("Fable weekly", Some(1)),
            ("holiday", Some(1)),
        ] {
            let screen = claude.replace("weekly", name);
            let room = Some(reading(UsageProvider::ClaudeCode, 40.0, false, at(-60)));
            assert_eq!(
                held_after("claude", &screen, Some(Running), true, room),
                (held, held.is_none()),
                "{name}"
            );
        }
    }

    /// tools-and-accounts AC-050: the answer of a company's server holds that
    /// company, never the tool that runs on its key, and a busy server holds
    /// nothing.
    #[test]
    fn a_key_of_another_company_that_has_nothing_left_holds_only_the_company() {
        use super::{observe_screen_policy, OtherCompany, RuntimePolicyState, ScreenPolicyInput};
        use gwt_core::usage::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
        let now = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-12-29T06:00:00Z").unwrap();
        let read_reset = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-12-29T08:00:00Z");
        let full = ProviderUsage {
            windows: vec![UsageWindow::new(WindowKind::FiveHour, 100.0, read_reset)],
            fetched_at: Some(now),
            ..ProviderUsage::degraded(UsageProvider::ZAi, UsageState::Ok)
        };
        let refused = |code: u16, more: &str| {
            format!(r#"API Error: 429 {{"error":{{"code":"{code}","message":"{more}"}}}}"#)
        };
        let after = |cause: &str, said: &str, accounts: &[ProviderUsage]| {
            let mut state = RuntimePolicyState {
                quota_refusal_reported: cause == "rate_limit",
                turn_failure: Some(gwt_core::usage::TurnFailure::new(cause, Some(said))),
                ..Default::default()
            };
            let outcome = observe_screen_policy(
                &mut state,
                ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    company: Some(OtherCompany::ZAi),
                    hook_state: Some(crate::WindowState::Idle),
                    cli: Default::default(),
                    screen: Some(""),
                    accounts,
                    now,
                    monotonic_now: std::time::Instant::now(),
                },
            );
            let held = state.quota_hold.map(|hold| match hold {
                crate::SchedulerFailure::ProviderUsageLimit {
                    provider,
                    resets_at,
                    ..
                } => (provider, resets_at),
                other => panic!("{other:?}"),
            });
            (held, outcome.detail.unwrap_or_default())
        };
        let zai = |reset: Option<&str>| Some(("company-zai".into(), reset.map(str::to_owned)));

        let limit = refused(1308, "Your limit will reset at 2026-12-29 17:17:45");
        let (held, detail) = after("rate_limit", &limit, &[]);
        assert_eq!(held, zai(Some("2026-12-29T09:17:45Z")));
        assert!(detail.starts_with("Z.ai GLM usage limit"), "{detail}");
        let (held, _) = after("rate_limit", &limit, std::slice::from_ref(&full));
        assert_eq!(
            held,
            zai(Some("2026-12-29T08:00:00Z")),
            "gwt read it itself"
        );
        let mut nearly = full.clone();
        let next_week = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2027-01-03T00:00:00Z");
        let week = UsageWindow::new(WindowKind::Weekly, 96.0, next_week);
        nearly.windows.push(week);
        let (held, _) = after("rate_limit", &limit, &[nearly]);
        assert_eq!(
            held,
            zai(Some("2026-12-29T08:00:00Z")),
            "the week still has room"
        );

        let (held, detail) = after("rate_limit", &refused(1113, "Insufficient balance"), &[]);
        assert_eq!(held, zai(None));
        assert!(detail.contains("has no money left"), "{detail}");
        let (held, detail) = after(
            "authentication_failed",
            "Please run /login · API Error: 401 token expired",
            &[],
        );
        assert_eq!(held, zai(None), "no sign-in of Claude Code is lost");
        assert!(detail.contains("does not accept this key"), "{detail}");

        let (held, detail) = after("rate_limit", &refused(1305, "Service overloaded"), &[]);
        assert_eq!(held, None);
        assert!(detail.contains("429"), "{detail}");

        // Codex says no more than the status, also when a server is busy.
        let gave_up = |accounts: &[ProviderUsage]| {
            let mut state = RuntimePolicyState::default();
            let mut look = |seconds| {
                let outcome = observe_screen_policy(
                    &mut state,
                    ScreenPolicyInput {
                        queued: false,
                        window_id: "owner::agent",
                        preset: crate::WindowPreset::Agent,
                        agent_id: Some("codex"),
                        company: Some(OtherCompany::ZAi),
                        hook_state: Some(crate::WindowState::Idle),
                        cli: Default::default(),
                        screen: Some(
                            "■ exceeded retry limit, last status: 429 Too Many Requests\n\n› ",
                        ),
                        accounts,
                        now: now + time::Duration::seconds(seconds),
                        monotonic_now: std::time::Instant::now(),
                    },
                );
                drop(outcome);
            };
            look(0);
            look(600);
            state.quota_hold.is_some()
        };
        assert!(gave_up(std::slice::from_ref(&full)));
        assert!(!gave_up(&[]));
    }

    #[test]
    fn an_agent_is_judged_by_the_readings_of_its_own_account() {
        use gwt_core::usage::{ProviderUsage, UsageProvider, UsageState};
        let mut session = gwt_agent::Session::new("/work", "main", gwt_agent::AgentId::Codex);
        let row = |provider, account: Option<&str>, label: &str| ProviderUsage {
            pool_account_id: account.map(str::to_owned),
            account_label: Some(label.into()),
            ..ProviderUsage::degraded(provider, UsageState::Ok)
        };
        let rows = [
            row(UsageProvider::ClaudeCode, Some("codex-2"), "another tool"),
            row(UsageProvider::Codex, None, "first"),
            row(UsageProvider::Codex, Some("codex-2"), "second"),
        ];
        let read = |session: &gwt_agent::Session| {
            super::readings_of_session(session, &rows)
                .into_iter()
                .map(|row| row.account_label.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(read(&session), ["first"]);
        session.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: "codex-2".into(),
            env_key: "CODEX_HOME".into(),
            credential_home: None,
            owner_identity: None,
        });
        assert_eq!(read(&session), ["second"]);

        // A limit that was met there is still met at the next reading.
        let of = |account: &str| {
            let mut rows = super::readings_of_session(&session, &rows);
            rows[0].account_id = Some(account.into());
            rows[0].limit_reached = true;
            rows
        };
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let evidence = |accounts: &[ProviderUsage]| {
            super::refusal_evidence(now, "owner::agent", "refused", Some("codex"), accounts)
        };
        let mut state = super::RuntimePolicyState {
            quota_hold: Some(crate::SchedulerFailure::ProviderUsageLimit {
                provider: "codex".into(),
                resets_at: None,
                evidence: Some(Box::new(evidence(&of("person-b")))),
            }),
            ..Default::default()
        };
        let mut all = rows.to_vec();
        all[1].account_id = Some("person-a".into());
        all[2].account_id = Some("person-b".into());
        assert!(!super::release_policy_quota(&mut state, &all, now));
        assert!(state.quota_hold.is_some());
        // The scheduler ties a hold to the tool's own sign-in, as before.
        assert_eq!(evidence(&of("person-b")).account_id, None);
        assert_eq!(evidence(&all[1..2]).account_id.as_deref(), Some("person-a"));

        session.execution_account.as_mut().unwrap().account_id = "codex-3".into();
        assert!(read(&session).is_empty(), "no reading of its account");
    }

    /// skill-system-and-hooks FR-237: Claude Code draws a conversation again
    /// when it is opened again, with the errors of the time before, and it can
    /// think for minutes under an old request to sign in.
    #[test]
    fn old_words_on_the_screen_of_a_cli_that_reports_failures_stop_nothing() {
        use super::{observe_screen_policy, CliTells, RuntimePolicyState, ScreenPolicyInput};
        use crate::WindowState::{Idle, Running};
        let notice = "⏺ Please run /login · API Error: 401 OAuth token has expired.\n\n❯ go on";
        let start = std::time::Instant::now();
        let look = |state: &mut RuntimePolicyState, resumed, hook, at: u64| {
            let failure = observe_screen_policy(
                state,
                ScreenPolicyInput {
                    queued: false,
                    window_id: "owner::agent",
                    preset: crate::WindowPreset::Agent,
                    agent_id: Some("claude"),
                    company: None,
                    hook_state: Some(hook),
                    cli: CliTells {
                        reports_failures: true,
                        resumed,
                    },
                    screen: Some(notice),
                    accounts: &[],
                    now: gwt_core::timestamp::UtcTimestamp::now(),
                    monotonic_now: start + std::time::Duration::from_secs(at),
                },
            )
            .failure;
            assert_eq!(failure.is_some(), state.api_error.is_some());
            state.api_error.is_some()
        };
        let mut state = RuntimePolicyState::default();
        assert!(!look(&mut state, true, Idle, 0), "of the time before");
        assert!(!look(&mut state, true, Running, 1));
        // Now it says so itself, in the same words.
        state.turn_failure = Some(gwt_core::usage::TurnFailure::new(
            "authentication_failed",
            None,
        ));
        state.released_api_error = None;
        state.heard_of_model = true;
        assert!(look(&mut state, true, Running, 2));

        // Told to go on, it thinks for longer than the words may stay.
        let mut state = RuntimePolicyState::default();
        assert!(look(&mut state, false, Running, 0));
        let asked = state.sign_in_notice.as_mut().unwrap();
        asked.answer(start, notice);
        for at in [1, 50, 100, 3_600] {
            assert!(!look(&mut state, false, Running, at), "{at}");
        }
        assert!(!look(&mut state, false, Idle, 3_601));
        assert!(look(&mut state, false, Idle, 3_700), "nothing followed");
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

        // A limit of one series leaves the others of the account.
        let mut series = |model: Option<&str>, words: Option<&str>| {
            session.model = model.map(str::to_string);
            let limit = crate::SchedulerFailure::ProviderUsageLimit {
                provider: "claude".into(),
                resets_at: Some("2026-11-24T06:00:00Z".into()),
                evidence: words.map(|words| {
                    let evidence = serde_json::json!({
                        "recorded_at": "2026-11-24T02:00:00Z",
                        "source": "screen_notice",
                        "screen_text": format!("{words} \u{b7} resets Nov 30 at 6am\n/usage-credits "),
                    });
                    serde_json::from_value(evidence).unwrap()
                }),
            };
            let limit = super::account_limit_for(&session, &limit, detected_at).unwrap();
            limit.observation.series
        };
        assert_eq!(series(None, None), None);
        assert_eq!(series(Some("claude-fable-5-2"), None).unwrap(), "fable");
        let fable = "You've hit your Fable weekly limit";
        assert_eq!(series(Some("opus"), Some(fable)).unwrap(), "fable");
        let weekly = "You've hit your weekly limit";
        assert_eq!(series(Some("fable"), Some(weekly)), None, "all of them");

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
            company: None,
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

    /// pm-agent AS-PM-RESTART-FAST-EXIT. The words are those of Codex's own source.
    #[test]
    fn both_tools_say_that_a_conversation_is_gone() {
        let id = "019da1a1-bed9-7a43-88a2-b49d43915021";
        let path = format!("/home/person/{}/rollout-{id}.jsonl", "long/".repeat(50));
        for said in [
            format!("No conversation found with session ID: {id}"),
            format!("ERROR: No saved session found with ID {id}. Run `codex resume` without an ID to choose from existing sessions."),
            format!("Error: Failed to resume session from {path}: thread/resume failed during TUI bootstrap: thread/resume failed: no rollout found for thread id {id}"),
        ] {
            let detail = super::compose_agent_error_detail(Some("Process exited with status 1".into()), Some(&said));
            assert!(super::conversation_is_gone(detail.as_deref()), "{said}");
        }
        for said in [
            format!("no rollout found for thread id {id}"),
            format!("Error: Failed to resume session from {path}: thread/resume failed during TUI bootstrap: thread {id} already has an active writer (code -32600)"),
        ] {
            let detail = super::compose_agent_error_detail(None, Some(&said));
            assert!(!super::conversation_is_gone(detail.as_deref()), "{said}");
        }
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
        // The CLI prints the time of this computer, wherever that is.
        let reset = (now + time::Duration::hours(3)).local_datetime();
        let quota = format!(
            "Claude usage limit reached. Your limit will reset at {}:{:02}.",
            reset.hour(),
            reset.minute()
        );
        let screen = format!("{}\n{quota}", super::EXACT_RESUME_FAILURE_SIGNATURE);
        let released = gwt_core::usage::detect_provider_limit_notice(&quota, now)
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
                    company: None,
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
        // The next day is still ahead in every time zone.
        let screen="■ You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage\n  to purchase more credits or try again at Aug 23rd, 2026 12:46 PM.";
        let notice = gwt_core::usage::detect_provider_limit_notice(screen, now)
            .expect("existing provider quota fixture");
        let input = || ExitPolicyInput {
            window_id: "owner::agent",
            preset: crate::WindowPreset::Agent,
            agent_id: Some("codex"),
            company: None,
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
