//! Diagnostic correlation only. Never use a hook's claimed identity for authorization.
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Instant,
};

struct Attempt {
    delivery: String,
    started: Instant,
    seen: u32,
}

static ATTEMPTS: LazyLock<Mutex<HashMap<String, Attempt>>> = LazyLock::new(Default::default);

pub(crate) fn mark(id: &str, session: &str, stage: &'static str, outcome: &'static str) {
    tracing::info!(
        target: "gwt.launch.timing",
        delivery_id = id,
        gwt_session_id = session,
        stage,
        outcome,
        "Issues launch trace"
    );
}

pub(crate) fn send(id: &str, session: &str) {
    if let Ok(mut attempts) = ATTEMPTS.lock() {
        attempts.retain(|_, a| a.started.elapsed().as_secs() < 300);
        attempts.insert(
            session.into(),
            Attempt {
                delivery: id.into(),
                started: Instant::now(),
                seen: 0,
            },
        );
    }
    mark(id, session, "initial_send", "spawn_requested");
}

pub(crate) fn hook(session: Option<&str>, source: &str, outcome: &'static str, received_at: &str) {
    let Some(session) = session else { return };
    let Ok(mut attempts) = ATTEMPTS.lock() else {
        return;
    };
    let Some(a) = attempts.get_mut(session) else {
        return;
    };
    if a.started.elapsed().as_secs() >= 300 {
        attempts.remove(session);
        return;
    }
    // Only first observation per phase and result for this physical attempt.
    let phase = match source {
        "SessionStart" => 0,
        "UserPromptSubmit" => 1,
        "PreToolUse" => 2,
        "PostToolUse" => 3,
        "Stop" => 4,
        _ => 5,
    };
    let bit = 1
        << (phase
            + match outcome {
                "authenticated" => 0,
                "session_mismatch" => 6,
                _ => 12,
            });
    if a.seen & bit != 0 {
        return;
    }
    a.seen |= bit;
    let id = a.delivery.clone();
    drop(attempts);
    tracing::info!(
        target: "gwt.launch.timing",
        delivery_id = id.as_str(),
        gwt_session_id = session,
        stage = "hook_receipt",
        source_event = source,
        received_at,
        outcome = if outcome == "invalid_grant" {"unverified"}else{"received"},
        "Issues launch trace"
    );
    tracing::info!(
        target: "gwt.launch.timing",
        delivery_id = id.as_str(),
        gwt_session_id = session,
        stage = "hook_auth",
        source_event = source,
        outcome,
        "Issues launch trace"
    );
}

pub(crate) fn screen_kind(issue: u64, screen: Option<&str>) -> &'static str {
    let s = screen.unwrap_or_default().to_ascii_lowercase();
    // The review modal blocks SessionStart itself. A generic Enter hint or
    // the mention of a hook in a conversation is insufficient evidence.
    if (s.contains("hooks need review") || s.contains("review hooks"))
        && (s.contains("outside the sandbox")
            || s.contains("trust all and continue")
            || s.contains("continue without trusting")
            || s.contains("new or changed"))
    {
        "hook_review_wait"
    } else if s.contains("hook")
        && ["blocked", "rejected", "hook failed"]
            .iter()
            .any(|x| s.contains(x))
    {
        "hook_error"
    } else if s.contains("do you trust") || s.contains("trust this folder") {
        "trust_wait"
    } else if s.contains("sign in to") || s.contains("enter your api key") {
        "auth_wait"
    } else if [
        "press enter",
        "hit enter",
        "enter to confirm",
        "select a model",
        "would you like to",
        "choose an account",
    ]
    .iter()
    .any(|x| s.contains(x))
    {
        "input_wait"
    } else if s.contains("esc to interrupt") {
        "activity_visible"
    } else if s.lines().any(|line| {
        let mut words = line.trim_start_matches(['│', ' ']).split_whitespace();
        matches!(words.next(), Some("›" | "❯"))
            && words.next() == Some("$gwt-execute")
            && words.next() == Some(format!("#{issue}").as_str())
    }) {
        "prompt_visible"
    } else {
        "unknown"
    }
}

fn generation(old: &str, new: &str, current: &str) -> &'static str {
    if current == new {
        "candidate_current"
    } else if current == old {
        "previous_current"
    } else {
        "superseded"
    }
}

struct FailedSave {
    previous: String,
    candidate: String,
}
static FAILED: LazyLock<Mutex<HashMap<String, FailedSave>>> = LazyLock::new(Default::default);

pub(crate) fn save_failed(
    key: &str,
    old: &str,
    new: &str,
    prefs: &crate::IssueMonitorPrefs,
    stage: &'static str,
    error: &std::io::Error,
) {
    let outcome = if error.kind() == std::io::ErrorKind::TimedOut
        || error.to_string().to_ascii_lowercase().contains("deadline")
    {
        "deadline"
    } else {
        "io_error"
    };
    let record = |id: &str, issue: u64| {
        tracing::warn!(
            target: "gwt.launch.timing",
            project_key = key,
            delivery_id = id,
            issue,
            stage,
            outcome,
            previous_transaction = old,
            transaction_id = new,
            "Issues save failed"
        );
    };
    let mut any = false;
    for request in &prefs.pending_launch_deliveries {
        record(&request.delivery_id, request.issue_number);
        any = true;
    }
    for (&issue, confirmation) in &prefs.launch_confirmations {
        if let Some(id) = &confirmation.delivery_id {
            record(id, issue);
            any = true;
        }
    }
    for effect in &prefs.pending_effects {
        if let crate::issue_monitor::IssueMonitorEffectPayload::AcquireClaim {
            issue_number, ..
        } = &effect.payload
        {
            record(&format!("launch:{}", effect.effect_id), *issue_number);
            any = true;
        }
    }
    if !any {
        record("none", 0);
    }
    if let Ok(mut failures) = FAILED.lock() {
        failures.insert(
            key.into(),
            FailedSave {
                previous: old.into(),
                candidate: new.into(),
            },
        );
    }
}

pub(crate) fn readback(key: &str, current: &str) {
    // First observation after daemon replacement also permits offline joins.
    static OBSERVED: LazyLock<Mutex<std::collections::HashSet<String>>> =
        LazyLock::new(Default::default);
    if OBSERVED
        .lock()
        .is_ok_and(|mut seen| !seen.contains(key) && seen.insert(key.into()))
    {
        tracing::info!(
            target: "gwt.launch.timing",
            stage = "save_baseline",
            project_key = key,
            observed_transaction = current,
            "Issues registry first read"
        );
    }
    if let Some(failure) = FAILED.lock().ok().and_then(|mut m| m.remove(key)) {
        tracing::info!(
            target: "gwt.launch.timing",
            stage = "save_readback",
            transaction_id = failure.candidate.as_str(),
            observed_transaction = current,
            outcome = generation(&failure.previous,
            &failure.candidate,
            current),
            "Issues save readback"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_trace_identifies_codex_hook_review_before_first_turn() {
        let menu = "Hooks need review\n1 hook is new or changed.\nHooks can run outside the sandbox after you trust them.\nReview hooks\nEnter to confirm · Esc to skip";
        assert_eq!(screen_kind(3431, Some(menu)), "hook_review_wait");
        assert_eq!(screen_kind(6943, Some("Review hooks\nTrust all and continue\nContinue without trusting (hooks won't run)")), "hook_review_wait");
        assert_eq!(
            screen_kind(6943, Some("Review hooks in this patch")),
            "unknown"
        );
    }

    #[test]
    fn launch_trace_timeout_does_not_infer_submission_from_silence() {
        assert_eq!(screen_kind(42, None), "unknown");
        assert_eq!(
            screen_kind(42, Some("› $gwt-execute #42 private")),
            "prompt_visible"
        );
        assert_eq!(screen_kind(42, Some("› $gwt-execute #421")), "unknown");
        assert_eq!(
            screen_kind(42, Some("Do you trust this folder?")),
            "trust_wait"
        );
        assert_eq!(
            screen_kind(42, Some("Press enter to continue")),
            "input_wait"
        );
        assert_eq!(
            screen_kind(42, Some("• Working (esc to interrupt)")),
            "activity_visible"
        );
    }

    #[test]
    fn launch_trace_save_joins_claim_and_next_read_without_payload() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_writer(log.reopen().unwrap())
            .finish();
        let _scope = tracing::subscriber::set_default(subscriber);
        let mut prefs = crate::IssueMonitorPrefs::default();
        use crate::issue_monitor::{IssueMonitorEffectPayload, PendingIssueMonitorEffect};
        prefs
            .pending_effects
            .push(PendingIssueMonitorEffect::prepared(
                "claim:42:abc",
                1,
                IssueMonitorEffectPayload::AcquireClaim {
                    issue_number: 42,
                    claim_id: "private-claim".into(),
                    owner: "private-owner".into(),
                    heartbeat_at: String::new(),
                    expires_at: String::new(),
                    launched_work_id: None,
                    bundle: Vec::new(),
                },
            ));
        save_failed(
            "trace-project",
            "old",
            "attempt",
            &prefs,
            "mirror_save",
            &std::io::Error::other("private deadline"),
        );
        readback("trace-project", "attempt");
        readback("trace-project", "other");
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("private"));
        assert!(text.contains("launch:claim:42:abc"));
        assert!(text.contains("deadline"));
        assert_eq!(text.matches("save_readback").count(), 1);
        assert!(text.contains("candidate_current"));
    }

    #[test]
    fn launch_trace_matches_the_authoritative_generation() {
        assert_eq!(generation("old", "new", "new"), "candidate_current");
        assert_eq!(generation("old", "new", "old"), "previous_current");
        assert_eq!(generation("old", "new", "other"), "superseded");
    }
}
