//! Issue #3490: contention on the Codex state directory shared by every
//! concurrently launched Codex process.
//!
//! Without a Backend Override profile, `build_codex_args` leaves `CODEX_HOME`
//! unset, so every Codex process gwt starts points at the same `~/.codex`.
//! Codex initializes `state_*.sqlite` / `logs_*.sqlite` there while it boots,
//! and SQLite refuses the second writer with `database is locked` when two
//! Codex processes reach that window together. gwt starts Codex agents in
//! parallel (Issues fan-out plus manual launches), so the mitigation
//! belongs here.
//!
//! Two halves, matching the two acceptance criteria that survive together:
//!
//! - [`pace_shared_codex_spawn`] spaces consecutive shared-`~/.codex` spawns
//!   apart so the initialization windows stop overlapping.
//! - [`is_codex_shared_state_lock_failure`] and
//!   [`codex_shared_state_lock_detail`] turn a contention that still slips
//!   through into an explained, automatically retried failure instead of a raw
//!   Codex stack trace that spends the Issue's retry budget.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::prepare::TRANSIENT_LAUNCH_RETRY_HINT;
use crate::types::{AgentId, LaunchRuntimeTarget};

/// Minimum spacing between two Codex spawns that share one `~/.codex`.
///
/// The window being protected is Codex's own SQLite initialization, which is
/// short but stretches under the host load that makes the collision likely in
/// the first place. Three quarters of a second clears it with margin while
/// costing a fully saturated fan-out only a few seconds in total.
pub const CODEX_SHARED_STATE_SPAWN_GAP: Duration = Duration::from_millis(750);

/// Serializes spawns that share one Codex state directory and keeps
/// consecutive grants at least `gap` apart.
pub struct CodexSpawnPacer {
    gap: Duration,
    last_grant: Mutex<Option<Instant>>,
}

impl CodexSpawnPacer {
    pub const fn new(gap: Duration) -> Self {
        Self {
            gap,
            last_grant: Mutex::new(None),
        }
    }

    /// Block until this caller may spawn, and report how long it waited.
    ///
    /// The lock is deliberately held across the sleep: releasing it first would
    /// let every waiting launch compute the same delay and then spawn together,
    /// which is the behavior this pacer exists to prevent.
    pub fn wait_for_turn(&self) -> Duration {
        self.grant_turn().0
    }

    /// [`Self::wait_for_turn`], also reporting the grant instant the pacer
    /// recorded while it still held the lock. That instant is what the next
    /// caller is paced against, so it is the only timestamp from which the
    /// spacing between two grants can be read without scheduling noise.
    fn grant_turn(&self) -> (Duration, Instant) {
        let mut last_grant = self
            .last_grant
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let waited = stagger_delay(*last_grant, Instant::now(), self.gap);
        if !waited.is_zero() {
            std::thread::sleep(waited);
        }
        let granted = Instant::now();
        *last_grant = Some(granted);
        (waited, granted)
    }
}

/// How long a spawn must wait given the previous grant.
fn stagger_delay(last_grant: Option<Instant>, now: Instant, gap: Duration) -> Duration {
    match last_grant {
        Some(last) => gap.saturating_sub(now.saturating_duration_since(last)),
        None => Duration::ZERO,
    }
}

/// Whether a resolved launch will contend for the user's `~/.codex`.
///
/// Only a Host Codex launch that never got a `CODEX_HOME` override does: a
/// Backend Override profile materializes a worktree-local state directory with
/// no other writer, and a Docker agent initializes state inside its container.
pub fn shares_user_codex_state(
    agent_id: &AgentId,
    runtime_target: LaunchRuntimeTarget,
    env: &HashMap<String, String>,
) -> bool {
    *agent_id == AgentId::Codex
        && runtime_target == LaunchRuntimeTarget::Host
        && !env.contains_key("CODEX_HOME")
}

/// Process-wide pacer for launches that share the user's `~/.codex`.
pub fn pace_shared_codex_spawn() -> Duration {
    static PACER: OnceLock<CodexSpawnPacer> = OnceLock::new();
    PACER
        .get_or_init(|| CodexSpawnPacer::new(CODEX_SHARED_STATE_SPAWN_GAP))
        .wait_for_turn()
}

/// SQLite's refusal, as Codex prints it.
const SQLITE_LOCK_MARKER: &str = "database is locked";
/// The Codex startup step that opens the shared state directory.
const CODEX_STATE_RUNTIME_MARKER: &str = "failed to initialize state runtime";

/// Whether an agent's failure output is Codex losing the race for the shared
/// state directory.
///
/// Both a SQLite lock refusal and a Codex-owned context are required: a bare
/// `database is locked` from some other tool the agent ran is not this failure,
/// and mis-classifying it would hide a real problem behind an automatic retry.
pub fn is_codex_shared_state_lock_failure(output: &str) -> bool {
    let output = output.to_ascii_lowercase();
    output.contains(SQLITE_LOCK_MARKER)
        && (output.contains(CODEX_STATE_RUNTIME_MARKER) || output.contains(".codex"))
}

/// The operator-facing replacement for the raw Codex stack trace.
///
/// It states the cause, says the work is intact, and names the one lever the
/// operator has. It also carries [`TRANSIENT_LAUNCH_RETRY_HINT`], which is what
/// keeps Issues from spending an attempt on someone else's lock
/// contention.
pub fn codex_shared_state_lock_detail() -> String {
    format!(
        "Codex could not start: several Codex agents initialized the shared ~/.codex state \
         directory at the same time and SQLite refused the second writer. Nothing about this \
         work failed. gwt spaces Codex launches apart and {TRANSIENT_LAUNCH_RETRY_HINT}. If it \
         keeps happening, lower Issues' max_active so fewer Codex agents start \
         together."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The raw pane output recorded on Issue #3490.
    const OBSERVED_CODEX_STACK: &str = "/Users/akiojin/.codex/state_5.sqlite: failed to initialize state runtime at /Users/akiojin/.codex: failed to open log DB at /Users/akiojin/.codex/logs_2.sqlite: error returned from database: (code: 5) database is locked: error returned from database: (code: 5) database is locked: (code: 5) database is locked";

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    /// Issue #3490 AC-1: only the launches that actually share `~/.codex` are
    /// paced. Pacing a worktree-local or containerized Codex would slow launches
    /// down for contention that cannot happen.
    #[test]
    fn only_host_codex_without_a_codex_home_override_shares_the_user_state() {
        assert!(shares_user_codex_state(
            &AgentId::Codex,
            LaunchRuntimeTarget::Host,
            &env(&[])
        ));
        assert!(
            !shares_user_codex_state(
                &AgentId::Codex,
                LaunchRuntimeTarget::Host,
                &env(&[("CODEX_HOME", "/repo/.gwt/codex")]),
            ),
            "a Backend Override profile already isolated the state directory"
        );
        assert!(
            !shares_user_codex_state(&AgentId::Codex, LaunchRuntimeTarget::Docker, &env(&[])),
            "a container initializes its own state directory"
        );
        assert!(
            !shares_user_codex_state(&AgentId::ClaudeCode, LaunchRuntimeTarget::Host, &env(&[])),
            "no other agent writes the Codex state directory"
        );
    }

    /// The gap the pacer tests run with. The production gap is 750ms; the
    /// tests only need one long enough to be told apart from no pacing at all.
    const TEST_GAP: Duration = Duration::from_millis(100);

    #[test]
    fn the_first_shared_codex_spawn_is_not_delayed() {
        let pacer = CodexSpawnPacer::new(TEST_GAP);
        assert_eq!(
            pacer.wait_for_turn(),
            Duration::ZERO,
            "nothing is contending yet, so the first launch must not pay the gap"
        );
    }

    /// Issue #3490 AC-1/AC-4: the concurrent fan-out this Issue reported. Four
    /// launches asking for a turn at once must be handed out one at a time, each
    /// at least the gap after the previous one — no overlapping initialization
    /// windows, whatever order the threads arrive in.
    ///
    /// SPEC #4740: the spacing is read from the grant instants the pacer
    /// recorded under its own lock. A timestamp taken by the caller after
    /// `wait_for_turn` returned measures when that thread was next scheduled,
    /// so on a loaded runner an early grant could be stamped late and look
    /// unpaced against the following one although the pacer honored the gap.
    /// Load can only widen the spacing between the recorded grants.
    #[test]
    fn concurrent_shared_codex_spawns_are_paced_apart() {
        let gap = TEST_GAP;
        let pacer = CodexSpawnPacer::new(gap);
        let mut grants = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| pacer.grant_turn().1))
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("pacer thread must not panic"))
                .collect::<Vec<_>>()
        });
        grants.sort();
        assert_eq!(unpaced_spawn_pair(&grants, gap), None);
    }

    /// The first consecutive pair of grants that violates the pacing contract,
    /// described for the assertion message, or `None` when every pair is paced.
    ///
    /// Issue #4111: a sleep that returns marginally early against the
    /// monotonic clock shifts the measured spacing by tens of microseconds
    /// even when the pacer asked for the whole gap. A pair only counts as
    /// unpaced when it falls short by more than [`pacing_tolerance`].
    fn unpaced_spawn_pair(grants: &[Instant], gap: Duration) -> Option<String> {
        let floor = gap.saturating_sub(pacing_tolerance(gap));
        grants.windows(2).find_map(|pair| {
            let spacing = pair[1].saturating_duration_since(pair[0]);
            (spacing < floor).then(|| {
                format!("consecutive Codex spawns must stay {gap:?} apart, got {spacing:?}")
            })
        })
    }

    /// How far short of the gap a measured spacing may fall before it counts
    /// as a pacing failure: 5% of the gap, far above timer jitter and far
    /// below a missing gap.
    fn pacing_tolerance(gap: Duration) -> Duration {
        gap / 20
    }

    /// Issue #4111: the failure observed in CI — a 60ms gap measured as
    /// 59.938575ms, 62µs short — is timer jitter, not a pacing regression, and
    /// must not fail the check.
    #[test]
    fn sub_millisecond_timer_jitter_is_not_a_pacing_failure() {
        let gap = TEST_GAP;
        let base = Instant::now();
        // test-hygiene: allow-short-duration the shortfall recorded on Issue #4111, used as data and never waited on
        let observed_spacing = gap - Duration::from_micros(62);
        let grants: Vec<Instant> = (0..4u32).map(|n| base + observed_spacing * n).collect();
        assert_eq!(unpaced_spawn_pair(&grants, gap), None);
    }

    /// Issue #4111 AC-2: the tolerance must not hide a pacer that does not
    /// pace. Grants handed out with no spacing at all are still rejected.
    #[test]
    fn unpaced_spawns_are_still_rejected() {
        let gap = TEST_GAP;
        let base = Instant::now();
        let grants = vec![base; 4];
        let violation = unpaced_spawn_pair(&grants, gap)
            .expect("zero spacing between grants must be reported as unpaced");
        assert!(violation.contains(&format!("{gap:?}")), "got: {violation}");
    }

    /// Issue #4111 AC-2: a spacing that falls short by more than the tolerance
    /// is a real regression, not jitter.
    #[test]
    fn spacing_short_by_more_than_the_tolerance_is_rejected() {
        let gap = TEST_GAP;
        let base = Instant::now();
        let grants = vec![base, base + gap - pacing_tolerance(gap) * 2];
        assert!(unpaced_spawn_pair(&grants, gap).is_some());
    }

    #[test]
    fn the_observed_codex_stack_is_recognized_as_shared_state_contention() {
        assert!(is_codex_shared_state_lock_failure(OBSERVED_CODEX_STACK));
    }

    #[test]
    fn unrelated_failures_are_not_treated_as_shared_state_contention() {
        assert!(
            !is_codex_shared_state_lock_failure("Agent exited — last output: command not found"),
            "an ordinary agent failure must keep its own diagnosis"
        );
        assert!(
            !is_codex_shared_state_lock_failure(
                "sqlite3: error: database is locked while writing coverage.db"
            ),
            "a lock from some other tool the agent ran is not the Codex startup race"
        );
    }

    /// Issue #3490 AC-2/AC-3: the replacement text names the cause and the
    /// lever, and it classifies as a transient launch failure so the Issue
    /// Monitor requeues without spending an attempt.
    #[test]
    fn the_shared_state_lock_detail_explains_the_cause_and_retries_for_free() {
        let detail = codex_shared_state_lock_detail();
        assert!(detail.contains("~/.codex"), "got: {detail}");
        assert!(detail.contains("max_active"), "got: {detail}");
        assert!(
            !detail.contains("sqlite"),
            "the raw Codex stack must not survive into the pane detail: {detail}"
        );
        assert!(
            crate::prepare::is_transient_launch_failure(&detail),
            "the detail must not spend an Issues attempt: {detail}"
        );
    }
}
