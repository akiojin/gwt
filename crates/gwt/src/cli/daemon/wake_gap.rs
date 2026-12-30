//! Issue #3737: after the computer slept, the Issues scan goes on at once.
//!
//! The timer of the scan counts the time the computer was awake, so a scan
//! that was due during the sleep would start up to one poll interval after it.
//! A sleep shows as wall-clock time that the uptime clock did not count. Where
//! the uptime clock counts sleep too (Windows), the timer itself is due then.

use std::time::{Duration, Instant, SystemTime};

/// Less than this is a clock correction, not a sleep.
const SLEPT_AT_LEAST: Duration = Duration::from_secs(10);

#[cfg(test)]
pub(super) type Clock = dyn Fn() -> (SystemTime, Instant) + Send + Sync;

pub(super) struct WakeGapProbe {
    last: (SystemTime, Instant),
}

impl WakeGapProbe {
    pub(super) fn new(now: (SystemTime, Instant)) -> Self {
        Self { last: now }
    }

    /// Whether the computer slept since the last look. Every look is the start
    /// of the next one, so one sleep, or one step of the wall clock, shows once.
    pub(super) fn slept(&mut self, now: (SystemTime, Instant)) -> bool {
        let (wall, uptime) = std::mem::replace(&mut self.last, now);
        now.0.duration_since(wall).is_ok_and(|passed| {
            passed.saturating_sub(now.1.saturating_duration_since(uptime)) >= SLEPT_AT_LEAST
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AS-3737-107, AS-3737-110.
    #[test]
    fn a_sleep_shows_once_and_clock_noise_never() {
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let uptime = Instant::now();
        let at = |wall_secs: f64, uptime_secs: f64| {
            (
                wall + Duration::from_secs_f64(wall_secs),
                uptime + Duration::from_secs_f64(uptime_secs),
            )
        };
        let mut probe = WakeGapProbe::new(at(0.0, 0.0));
        assert!(!probe.slept(at(5.0, 5.0)));
        assert!(!probe.slept(at(10.4, 10.0)), "jitter");
        // The incident: asleep from 00:23:34 to 00:57:05.
        assert!(probe.slept(at(10.4 + 2011.0 + 5.0, 15.0)));
        assert!(!probe.slept(at(10.4 + 2011.0 + 10.0, 20.0)), "told once");
        // The driver itself was late: both clocks counted it.
        assert!(!probe.slept(at(2100.0, 98.6)));
        // The wall clock is put back, and goes on from there.
        assert!(!probe.slept(at(100.0, 103.6)));
        assert!(!probe.slept(at(105.0, 108.6)));
    }
}
