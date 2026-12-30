//! When a limit is likely reached at the present pace
//! (provider-usage-and-rate-limits FR-055).
//!
//! Nothing is read for this: every poll already brings the percent used of
//! each limit. A few of those readings are kept, and the pace is how much the
//! percent rose since the one about a fifth of the limit's length ago. No
//! launch, account or limit decision reads it. It is shown, and a boost reads
//! how much likely goes unused (the boost specification).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use time::Duration;

use super::types::{
    ProviderUsage, UsageForecast, UsageProvider, UsageState, UsageWindow, WindowKind,
};
use crate::timestamp::UtcTimestamp;

/// The longest stretch a pace is measured over: a day with its night.
const LONGEST_SPAN_SECS: i64 = 24 * 60 * 60;
/// Providers report whole percents, so a rise is off by up to one.
const ROUNDING: f64 = 1.0;
/// How much of the pace may change without the answer being wrong.
const DRIFT: f64 = 0.1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Point {
    at: UtcTimestamp,
    used: f32,
}

/// The readings of one limit of one account since it last reset. No mail
/// address, name or sign-in is in here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Track {
    provider: UsageProvider,
    account: String,
    kind: WindowKind,
    minutes: u32,
    resets_at: UtcTimestamp,
    /// Oldest first. A limit that was seen from its start begins there with 0.
    points: Vec<Point>,
    /// Who was signed in. Known only while gwt runs.
    #[serde(skip)]
    identity: Option<String>,
}

/// The readings the paces are measured from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsagePace {
    #[serde(default)]
    limits: Vec<Track>,
}

/// One file per host: accounts are the host's, not any project's.
pub fn usage_pace_path() -> PathBuf {
    crate::paths::gwt_home()
        .join("usage")
        .join("usage-pace.json")
}

impl UsagePace {
    /// What was kept at `path`. A missing or damaged file keeps nothing: the
    /// pace is then measured from the start of each limit.
    pub fn read(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        crate::atomic_file::write_atomic(path, &serde_json::to_vec(self)?)
    }

    /// Put a forecast on every limit of `accounts` that has one. Returns
    /// whether there is something new to write.
    pub fn observe(&mut self, accounts: &mut [ProviderUsage], now: UtcTimestamp) -> bool {
        let before = self.limits.len();
        self.limits.retain(|track| track.resets_at > now);
        let mut changed = self.limits.len() != before;
        for account in accounts {
            let known = matches!(account.state, UsageState::Ok | UsageState::Stale { .. });
            let Some(at) = account.fetched_at.filter(|_| known) else {
                continue;
            };
            // At a limit that everything shares, the others say nothing.
            let reached = account.shared_limit_reached();
            let id = account.pool_account().to_string();
            // A reading from before the reset is of a limit that is over.
            let open = |window: &&mut UsageWindow| window.resets_at.is_some_and(|at| at > now);
            for window in account.windows.iter_mut().filter(open) {
                let Some((track, added)) = self.record(
                    account.provider,
                    &id,
                    account.account_id.as_ref(),
                    window,
                    at,
                ) else {
                    continue;
                };
                changed |= added;
                window.forecast = (!reached)
                    .then(|| track.forecast(window.used_percent, at, now))
                    .flatten();
            }
        }
        changed
    }

    /// The most of `account`'s limit `kind` that is likely used by its reset.
    /// `None` when that cannot be read: no limit of that kind, no time of its
    /// reset, an old reading, or a limit that is reached already.
    pub fn expected_use(
        &self,
        account: &ProviderUsage,
        kind: WindowKind,
        now: UtcTimestamp,
    ) -> Option<ExpectedUse> {
        let known = matches!(account.state, UsageState::Ok | UsageState::Stale { .. });
        let at = account
            .fetched_at
            .filter(|_| known && !account.shared_limit_reached())?;
        let window = account.windows.iter().find(|window| window.kind == kind)?;
        let resets_at = window.resets_at.filter(|resets_at| *resets_at > now)?;
        let minutes = window.length_minutes()?;
        // Same place as in `record`.
        let track = self.limits.iter().find(|track| {
            let moved = resets_at.signed_duration_since(track.resets_at).abs();
            track.provider == account.provider
                && track.account == account.pool_account()
                && track.kind == kind
                && track.minutes == minutes
                && moved.whole_seconds() <= i64::from(minutes)
        });
        let pace = match track {
            Some(track) => track.pace(window.used_percent, at, now)?,
            // A limit nothing is used of has no track: it stood at 0 all along.
            None if window.used_percent <= 0.0 => {
                let start = resets_at.checked_add(-Duration::minutes(minutes.into()))?;
                Track {
                    provider: account.provider,
                    account: String::new(),
                    kind,
                    minutes,
                    resets_at,
                    points: vec![Point {
                        at: start,
                        used: 0.0,
                    }],
                    identity: None,
                }
                .pace(0.0, at, now)?
            }
            None => return None,
        };
        Some(match pace {
            Pace::Early => ExpectedUse::Early,
            Pace::Idle { most } | Pace::Moving { most, .. } => {
                ExpectedUse::AtMost(most.min(100.0) as f32)
            }
        })
    }

    /// Keep this reading where it is due. `None` when it cannot be placed
    /// within its limit, or when nothing of the limit is used.
    fn record(
        &mut self,
        provider: UsageProvider,
        account: &str,
        identity: Option<&String>,
        window: &UsageWindow,
        at: UtcTimestamp,
    ) -> Option<(&Track, bool)> {
        let (resets_at, minutes) = (window.resets_at?, window.length_minutes()?);
        let start = resets_at.checked_add(-Duration::minutes(minutes.into()))?;
        if window.used_percent <= 0.0 || at <= start || at >= resets_at {
            return None;
        }
        let found = self.limits.iter().position(|track| {
            track.provider == provider
                && track.account == account
                && track.kind == window.kind
                && track.minutes == minutes
        });
        let index = found.unwrap_or_else(|| {
            self.limits.push(Track {
                provider,
                account: account.to_string(),
                kind: window.kind,
                minutes,
                resets_at: start,
                points: Vec::new(),
                identity: None,
            });
            self.limits.len() - 1
        });
        let track = &mut self.limits[index];
        // The reset a provider reports moves by seconds between two readings.
        let moved = resets_at.signed_duration_since(track.resets_at).abs();
        let another_person =
            identity.is_some() && track.identity.is_some() && track.identity.as_ref() != identity;
        let point = Point {
            at,
            used: window.used_percent,
        };
        let mut added = true;
        if another_person || moved.whole_seconds() > i64::from(minutes) {
            track.resets_at = resets_at;
            track.points = vec![Point {
                at: start,
                used: 0.0,
            }];
        } else if track
            .points
            .last()
            .is_some_and(|last| f64::from(point.used) < f64::from(last.used) - ROUNDING)
        {
            // Given back before the reset: what was used before does not count.
            track.points = vec![point.clone()];
        } else {
            added = false;
        }
        if identity.is_some() {
            track.identity = identity.cloned();
        }
        let span = track.span_secs();
        let due = |last: &Point| at.whole_seconds_since(last.at) >= span / 12;
        if track.points.last().is_none_or(due) {
            track.points.push(point);
            added = true;
            // Only the newest of those older than the span is measured from.
            let kept = track
                .points
                .iter()
                .rposition(|point| at.whole_seconds_since(point.at) >= span);
            track.points.drain(..kept.unwrap_or(0));
        }
        Some((track, added))
    }
}

fn span_secs(minutes: u32) -> i64 {
    (i64::from(minutes) * 60 / 5).min(LONGEST_SPAN_SECS)
}

impl Track {
    /// How long a stretch the pace is measured over.
    fn span_secs(&self) -> i64 {
        span_secs(self.minutes)
    }

    /// How fast this limit is used, from `used` percent read at `at`.
    fn pace(&self, used: f32, at: UtcTimestamp, now: UtcTimestamp) -> Option<Pace> {
        let span = self.span_secs();
        let enough = span / 3;
        if used >= 100.0 || now.whole_seconds_since(at) > enough {
            return None;
        }
        let used = f64::from(used);
        let older = self
            .points
            .iter()
            .rposition(|point| at.whole_seconds_since(point.at) >= span);
        let (measured, before) = match older {
            // Nothing is read while no page of gwt is open. What was used
            // before such a gap, and the gap itself, are not the present pace.
            Some(index) => {
                let from = &self.points[index];
                let (then, reached) = self
                    .points
                    .get(index + 1)
                    .map_or((at, used), |next| (next.at, f64::from(next.used)));
                let gap = then.whole_seconds_since(from.at).max(1) as f64;
                let part = (at.whole_seconds_since(from.at) - span) as f64 / gap;
                let from = f64::from(from.used);
                (span, from + (reached - from) * part.min(1.0))
            }
            None => {
                let first = self.points.first()?;
                (at.whole_seconds_since(first.at), f64::from(first.used))
            }
        };
        if measured < enough {
            return Some(Pace::Early);
        }
        let rise = (used - before).max(0.0);
        let times = self.resets_at.whole_seconds_since(at) as f64 / measured as f64;
        let most = used + (rise + ROUNDING) * (1.0 + DRIFT) * times;
        // A rest says nothing of the pace after it.
        if measured >= span && rise < ROUNDING {
            return Some(Pace::Idle { most });
        }
        let least = used + (rise - ROUNDING).max(0.0) * (1.0 - DRIFT) * times;
        if measured < span && least < 100.0 && most >= 100.0 {
            return Some(Pace::Early);
        }
        Some(Pace::Moving {
            least,
            most,
            left_secs: (100.0 - used) / rise * measured as f64,
        })
    }

    /// Where `used` percent, read at `at`, leads by the reset.
    fn forecast(&self, used: f32, at: UtcTimestamp, now: UtcTimestamp) -> Option<UsageForecast> {
        match self.pace(used, at, now)? {
            Pace::Early => Some(UsageForecast::Early),
            Pace::Idle { .. } => Some(UsageForecast::Idle),
            Pace::Moving { most, .. } if most < 100.0 => Some(UsageForecast::Lasts),
            Pace::Moving { least, .. } if least < 100.0 => Some(UsageForecast::Close),
            Pace::Moving { left_secs, .. } => {
                let at = at.checked_add(Duration::seconds(left_secs as i64))?;
                // It passed while nothing was read, so the pace was another one.
                (at > now).then_some(UsageForecast::Limit { at })
            }
        }
    }
}

/// How fast one limit is used.
enum Pace {
    /// Not measured for long enough.
    Early,
    /// Not used while it was measured. Rounding can still hide a slow use.
    Idle { most: f64 },
    /// The least and the most percent that is used by the reset, and how long
    /// until it is full.
    Moving {
        least: f64,
        most: f64,
        left_secs: f64,
    },
}

/// The most of one limit that is likely used by its reset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExpectedUse {
    /// Not measured for long enough to tell.
    Early,
    /// At most this percent, 100 when it is likely full.
    AtMost(f32),
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3600;
    const DAY: i64 = 24 * HOUR;

    fn t(secs: i64) -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_790_000_000 + secs, 0).unwrap()
    }

    /// One Claude account with one limit, read at `at`.
    fn read(kind: WindowKind, used: f32, resets: i64, at: i64) -> ProviderUsage {
        ProviderUsage {
            pool_account_id: Some("claude-2".into()),
            account_id: Some("fingerprint-a".into()),
            account_label: Some("someone@example.com".into()),
            windows: vec![UsageWindow::new(kind, used, Some(t(resets)))],
            fetched_at: Some(t(at)),
            ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Ok)
        }
    }

    fn after(pace: &mut UsagePace, mut account: ProviderUsage) -> Option<UsageForecast> {
        let now = account.fetched_at.unwrap();
        pace.observe(std::slice::from_mut(&mut account), now);
        account.windows[0].forecast.clone()
    }

    /// A weekly limit that starts at 0 and is read every half hour of `days`,
    /// which name the percent used at the end of each day.
    fn week(days: &[f32]) -> (UsagePace, Option<UsageForecast>) {
        let mut pace = UsagePace::default();
        let mut last = None;
        for step in 1..=(days.len() as i64 * 48) {
            let day = ((step - 1) / 48) as usize;
            let from = if day == 0 { 0.0 } else { days[day - 1] };
            let part = ((step - 1) % 48 + 1) as f32 / 48.0;
            let used = (from + (days[day] - from) * part).round();
            last = after(
                &mut pace,
                read(WindowKind::Weekly, used, 7 * DAY, step * HOUR / 2),
            );
        }
        (pace, last)
    }

    fn hours_of(forecast: Option<UsageForecast>, since: i64) -> i64 {
        let Some(UsageForecast::Limit { at }) = forecast else {
            panic!("no time in {forecast:?}");
        };
        (at.whole_seconds_since(t(since)) + HOUR / 2) / HOUR
    }

    /// AC-052: 40 percent left at 24 a day is gone in 40 hours.
    #[test]
    fn a_limit_that_ends_before_its_reset_says_when() {
        let (_, forecast) = week(&[2.0, 12.0, 36.0, 60.0]);
        let hours = hours_of(forecast, 4 * DAY);
        assert!((39..=41).contains(&hours), "{hours}");
    }

    #[test]
    fn a_limit_that_outlives_its_reset_says_so() {
        assert_eq!(
            week(&[40.0, 52.0, 56.0, 60.0]).1,
            Some(UsageForecast::Lasts)
        );
    }

    /// AC-052: after a quiet day, nothing tells whether the rest will last.
    #[test]
    fn a_limit_nobody_used_for_a_day_has_no_estimate() {
        assert_eq!(week(&[60.0, 80.0, 80.0, 80.0]).1, Some(UsageForecast::Idle));
    }

    /// AC-052: four quiet days do not hide that the fifth is fast. By the
    /// average of the week, this limit would last.
    #[test]
    fn the_pace_is_the_present_one_not_the_average_of_the_week() {
        let hours = hours_of(week(&[1.0, 2.0, 3.0, 4.0, 52.0]).1, 5 * DAY);
        assert!((22..=26).contains(&hours), "{hours}");
    }

    /// AC-052: nothing was read for two and a half days. That rest does not
    /// slow down what is used since: 20 percent today, 40 left for three days.
    #[test]
    fn a_time_without_readings_is_not_part_of_the_pace() {
        let (mut pace, _) = week(&[40.0]);
        let mut last = None;
        for step in 1..=20 {
            let at = DAY + 60 * HOUR + step * HOUR / 2;
            last = after(
                &mut pace,
                read(WindowKind::Weekly, 40.0 + step as f32, 7 * DAY, at),
            );
        }
        let hours = hours_of(last, DAY + 70 * HOUR);
        assert!((45..=50).contains(&hours), "{hours}");
    }

    #[test]
    fn a_limit_too_near_to_tell_is_not_given_a_time() {
        // 58 + 14 * 3 = 100, give or take.
        assert_eq!(
            week(&[18.0, 32.0, 44.0, 58.0]).1,
            Some(UsageForecast::Close)
        );
    }

    /// AC-053: three percent in the first minutes would fill any limit.
    #[test]
    fn the_first_minutes_of_a_limit_are_too_early() {
        let mut pace = UsagePace::default();
        let five_hour =
            |used, minutes: i64| read(WindowKind::FiveHour, used, 5 * HOUR, minutes * 60);
        assert_eq!(
            after(&mut pace, five_hour(9.0, 15)),
            Some(UsageForecast::Early)
        );
        // Measured long enough, and still either way.
        assert_eq!(
            after(&mut pace, five_hour(9.0, 25)),
            Some(UsageForecast::Early)
        );
        let forecast = after(&mut pace, five_hour(40.0, 60));
        assert_eq!(forecast, Some(UsageForecast::Limit { at: t(150 * 60) }));
    }

    /// AC-053: a limit gwt first sees in its middle is measured from its start.
    #[test]
    fn a_limit_first_seen_in_its_middle_is_measured_from_its_start() {
        let mut pace = UsagePace::default();
        let hours = hours_of(
            after(&mut pace, read(WindowKind::Weekly, 60.0, 7 * DAY, 3 * DAY)),
            3 * DAY,
        );
        assert_eq!(hours, 48);
    }

    /// AC-053: nothing is said where a time would be made up.
    #[test]
    fn no_forecast_without_a_reading_to_measure() {
        let none = |change: &dyn Fn(&mut ProviderUsage), later: i64| {
            let (mut pace, _) = week(&[20.0, 40.0]);
            let mut account = read(WindowKind::Weekly, 41.0, 7 * DAY, 2 * DAY + HOUR);
            change(&mut account);
            pace.observe(
                std::slice::from_mut(&mut account),
                t(2 * DAY + HOUR + later),
            );
            account.windows[0].forecast.is_none()
        };
        assert!(!none(&|_| (), 0), "a plain reading has one");
        assert!(none(&|account| account.windows[0].used_percent = 100.0, 0));
        assert!(none(&|account| account.limit_reached = true, 0));
        assert!(none(&|account| account.windows[0].used_percent = 0.0, 0));
        assert!(none(&|account| account.windows[0].resets_at = None, 0));
        assert!(none(
            &|account| account.windows[0].kind = WindowKind::Unknown,
            0
        ));
        assert!(none(&|account| account.fetched_at = None, 0));
        assert!(none(
            &|account| account.state = UsageState::Unavailable {
                reason: "http 429".into()
            },
            0
        ));
        assert!(!none(&|_| (), 7 * HOUR), "a little old");
        assert!(none(&|_| (), 9 * HOUR), "too old");
        assert!(none(&|_| (), 6 * DAY), "past its reset");
    }

    #[test]
    fn a_full_shared_limit_leaves_the_other_limits_without_a_forecast() {
        let mut pace = UsagePace::default();
        let mut account = read(WindowKind::FiveHour, 30.0, 5 * HOUR, 2 * HOUR);
        account
            .windows
            .push(UsageWindow::new(WindowKind::Weekly, 100.0, Some(t(DAY))));
        pace.observe(std::slice::from_mut(&mut account), t(2 * HOUR));
        assert!(account
            .windows
            .iter()
            .all(|window| window.forecast.is_none()));
        // One model's own limit does not stop the rest.
        account.windows[1].kind = WindowKind::FableWeekly;
        pace.observe(std::slice::from_mut(&mut account), t(2 * HOUR));
        assert!(account.windows[0].forecast.is_some());
        assert!(account.windows[1].forecast.is_none());
    }

    /// AC-053: neither the week before nor the person before counts.
    #[test]
    fn a_new_week_and_another_person_start_over() {
        let (mut pace, _) = week(&[30.0, 60.0]);
        let mut next = read(WindowKind::Weekly, 2.0, 14 * DAY, 7 * DAY + HOUR);
        assert_eq!(
            after(&mut pace, next.clone()),
            Some(UsageForecast::Early),
            "one hour into the new week"
        );
        let (mut pace, _) = week(&[30.0, 60.0]);
        next = read(WindowKind::Weekly, 62.0, 7 * DAY, 2 * DAY + HOUR);
        next.account_id = Some("fingerprint-b".into());
        let hours = hours_of(after(&mut pace, next), 2 * DAY + HOUR);
        assert_eq!(
            hours, 30,
            "62 percent in the 49 hours of this person's week"
        );
    }

    /// AC-053: what the provider gave back is not a pace.
    #[test]
    fn a_limit_given_back_before_its_reset_is_measured_from_there() {
        let (mut pace, _) = week(&[30.0, 60.0]);
        let at = |hours: i64, used| read(WindowKind::Weekly, used, 7 * DAY, 2 * DAY + hours * HOUR);
        assert_eq!(after(&mut pace, at(1, 10.0)), Some(UsageForecast::Early));
        assert_eq!(after(&mut pace, at(5, 12.0)), Some(UsageForecast::Early));
        assert_eq!(
            hours_of(after(&mut pace, at(11, 40.0)), 2 * DAY + 11 * HOUR),
            20
        );
    }

    /// AC-054: small, without names, cleared by itself and read back.
    #[test]
    fn what_is_kept_is_small_and_names_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage").join("usage-pace.json");
        assert_eq!(UsagePace::read(&path), UsagePace::default());

        let (pace, _) = week(&[10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);
        assert!(pace.limits[0].points.len() <= 14, "{pace:?}");
        pace.write(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("someone@example.com"));
        assert!(!text.contains("fingerprint"));

        let mut again = UsagePace::read(&path);
        let reading = || read(WindowKind::Weekly, 60.0, 7 * DAY, 6 * DAY + 60);
        assert_eq!(
            after(&mut again, reading()),
            after(&mut pace.clone(), reading())
        );
        assert!(
            !again.observe(&mut [reading()], t(6 * DAY + 60)),
            "nothing new to write"
        );
        assert!(again.observe(&mut [], t(7 * DAY)));
        assert!(again.limits.is_empty());
        assert!(
            !again.observe(&mut [reading()], t(7 * DAY)),
            "a reading of the week before is not kept"
        );

        fs::write(&path, "{").unwrap();
        assert_eq!(UsagePace::read(&path), UsagePace::default());
    }

    #[test]
    fn the_provider_may_report_the_reset_a_few_seconds_apart() {
        let (mut pace, _) = week(&[1.0, 2.0, 3.0, 4.0, 52.0]);
        let kept = pace.limits[0].points.len();
        let mut near = read(WindowKind::Weekly, 52.0, 7 * DAY + 40, 5 * DAY + 60);
        pace.observe(std::slice::from_mut(&mut near), t(5 * DAY + 60));
        assert_eq!(pace.limits[0].points.len(), kept);
    }

    fn expected(pace: &UsagePace, account: &ProviderUsage) -> Option<ExpectedUse> {
        pace.expected_use(account, WindowKind::Weekly, account.fetched_at.unwrap())
    }

    /// Boost FR-002. What goes unused is said low, so the use is said high: the
    /// same reading as "it lasts", with the rounding and the drift added.
    #[test]
    fn the_expected_use_is_the_high_end_of_the_pace() {
        // 10 points a day, 40 % after 4 days, 3 days left.
        let (pace, forecast) = week(&[10.0, 20.0, 30.0, 40.0]);
        assert_eq!(forecast, Some(UsageForecast::Lasts));
        let Some(ExpectedUse::AtMost(most)) =
            expected(&pace, &read(WindowKind::Weekly, 40.0, 7 * DAY, 4 * DAY))
        else {
            panic!("a measured pace has an expected use");
        };
        assert!((most - 76.3).abs() < 0.1, "{most}");
    }

    #[test]
    fn a_limit_likely_full_is_expected_full_and_a_rest_hides_a_slow_use() {
        let (pace, _) = week(&[20.0, 45.0, 70.0]);
        assert_eq!(
            expected(&pace, &read(WindowKind::Weekly, 70.0, 7 * DAY, 3 * DAY)),
            Some(ExpectedUse::AtMost(100.0))
        );
        let (pace, _) = week(&[60.0, 80.0, 80.0, 80.0]);
        let Some(ExpectedUse::AtMost(most)) =
            expected(&pace, &read(WindowKind::Weekly, 80.0, 7 * DAY, 4 * DAY))
        else {
            panic!("a rest has an expected use");
        };
        // Just under a point a day could be used without being seen.
        assert!((most - 83.3).abs() < 0.1, "{most}");
    }

    #[test]
    fn nothing_is_expected_of_a_limit_that_cannot_be_read() {
        let (pace, _) = week(&[10.0, 20.0, 30.0]);
        let good = read(WindowKind::Weekly, 30.0, 7 * DAY, 3 * DAY);
        assert!(expected(&pace, &good).is_some());
        let mut reached = good.clone();
        reached.limit_reached = true;
        let mut no_reset = good.clone();
        no_reset.windows[0].resets_at = None;
        let mut off = good.clone();
        off.state = UsageState::Disabled;
        for account in [reached, no_reset, off] {
            assert_eq!(expected(&pace, &account), None, "{account:?}");
        }
        assert_eq!(
            pace.expected_use(&good, WindowKind::Weekly, t(3 * DAY + 9 * HOUR)),
            None,
            "an old reading"
        );
        let early = read(WindowKind::Weekly, 2.0, 7 * DAY, 2 * HOUR);
        let mut pace = UsagePace::default();
        pace.observe(&mut [early.clone()], t(2 * HOUR));
        assert_eq!(expected(&pace, &early), Some(ExpectedUse::Early));
        let unused = read(WindowKind::Weekly, 0.0, 7 * DAY, 2 * DAY);
        let Some(ExpectedUse::AtMost(most)) = expected(&UsagePace::default(), &unused) else {
            panic!("two unused days have an expected use");
        };
        assert!((most - 5.5).abs() < 0.1, "{most}");
        // A week that has only begun says nothing, used or not.
        let begun = read(WindowKind::Weekly, 0.0, 7 * DAY, 2 * HOUR);
        assert_eq!(
            expected(&UsagePace::default(), &begun),
            Some(ExpectedUse::Early)
        );
        // Used, but nothing was kept of it yet.
        assert_eq!(expected(&UsagePace::default(), &good), None);
    }
}
