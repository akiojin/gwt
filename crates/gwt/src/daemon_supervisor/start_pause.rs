//! When a daemon that keeps ending may be started again.
//!
//! A project whose record gwt refuses, for one, gives a daemon that no GUI can
//! attach to: it leaves after its grace, and the next ensure pass started
//! another one, about twice a minute, for as long as gwt ran.
use std::time::{Duration, Instant};

/// A daemon that ended sooner never served anybody.
const SHORT_LIFE: Duration = Duration::from_secs(60);
/// Starts in a row that ended early before the next one has to wait.
const EARLY_ENDS_ALLOWED: u32 = 2;
const FIRST_PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(5 * 60);

/// The latest start of one project's daemon, and what its starts came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Starts {
    /// The latest start, until its daemon is seen to have ended.
    running_since: Option<Instant>,
    early_ends: u32,
    resume_at: Option<Instant>,
}

impl Starts {
    pub(super) fn first(now: Instant) -> Self {
        Self {
            running_since: Some(now),
            early_ends: 0,
            resume_at: None,
        }
    }

    /// The daemon started last has ended. Says how long the next start waits.
    pub(super) fn ended(&mut self, now: Instant) -> Option<Duration> {
        if let Some(started) = self.running_since.take() {
            if now.duration_since(started) >= SHORT_LIFE {
                self.early_ends = 0;
                self.resume_at = None;
            } else {
                self.early_ends += 1;
                self.resume_at = self
                    .early_ends
                    .checked_sub(EARLY_ENDS_ALLOWED + 1)
                    .map(|extra| now + (FIRST_PAUSE * 2u32.pow(extra.min(8))).min(LONGEST_PAUSE));
            }
        }
        self.resume_at
            .and_then(|resume_at| resume_at.checked_duration_since(now))
            .filter(|left| !left.is_zero())
    }

    pub(super) fn started(&mut self, now: Instant) {
        self.running_since = Some(now);
        self.resume_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_daemon_that_keeps_ending_is_started_less_and_less_often() {
        let mut now = Instant::now();
        let mut starts = Starts::first(now);
        let mut waits = Vec::new();
        for _ in 0..7 {
            now += 15 * SECOND;
            let wait = starts.ended(now).unwrap_or_default();
            waits.push(wait.as_secs());
            assert_eq!(
                starts.ended(now + wait / 2).is_some(),
                !wait.is_zero(),
                "looking again neither counts nor ends the wait"
            );
            now += wait;
            assert_eq!(starts.ended(now), None);
            starts.started(now);
        }
        assert_eq!(waits, [0, 0, 60, 120, 240, 300, 300]);
    }

    #[test]
    fn a_daemon_that_served_is_replaced_at_once() {
        let mut now = Instant::now();
        let mut starts = Starts::first(now);
        for _ in 0..3 {
            now += SECOND;
            starts.ended(now);
            starts.started(now);
        }
        now += SHORT_LIFE;
        assert_eq!(starts.ended(now), None);
        starts.started(now);
        assert_eq!(starts.ended(now + SECOND), None, "the count starts over");
    }
}
