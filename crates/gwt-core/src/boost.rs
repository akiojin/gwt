//! A boost: for a limited time, work is done with more than usual, because the
//! person said yes to exactly that (the boost specification).
//!
//! A boost is one record. Nothing else is changed when it starts, so nothing
//! has to be put back when it ends: whoever starts work asks [`Boost::standing`]
//! and gets the usual values when the answer is not `Active`. This module only
//! decides and keeps the record. It starts no work and picks no account.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use time::Duration;

use crate::{
    operation_deadline::NamedFileLock,
    timestamp::UtcTimestamp,
    usage::{forecast::ExpectedUse, ProviderUsage, UsageProvider, UsageState, WindowKind},
};

mod offer;
pub use offer::{BoostAnswer, BoostCheck, BoostNotOffered, BoostOffer, OfferedBoost};

/// This much of the week likely unused fills the gauge, and is when gwt asks.
pub const FULL_SPARE_PERCENT: f32 = 30.0;
/// The gauge has this many cells.
pub const CELLS: u8 = 10;
/// Before this, the week can still turn out otherwise: the last cell waits.
const LAST_CELL_WITHIN: Duration = Duration::hours(24);
/// A boost ends when any limit of its account is this full, so that it never
/// reaches the point where a tool offers to go on for money.
pub const LIMIT_NEAR_PERCENT: f32 = 90.0;
/// Without a reading this recent, a boost rests.
pub const READING_FRESH: Duration = Duration::minutes(10);
/// Two clocks, or two readings of one reset, may be this far apart.
const CLOCK_SLACK: Duration = Duration::minutes(5);
/// The finished boosts that are kept, to say what boosts used before.
const KEPT: usize = 50;

/// Why a boost was offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoostReason {
    /// Part of the week would go unused.
    Spare,
    /// One task came back again and again.
    Stuck,
    /// A time the person named would be missed.
    Deadline,
    /// The person asked for it.
    Person,
}

/// The work a boost is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BoostScope {
    /// One task.
    Issue { number: u64 },
    /// What is queued in the project.
    Queue,
}

/// Why a boost ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoostEnd {
    /// The person ended it.
    Person,
    /// All of its work is done.
    Done,
    /// The time is over.
    Time,
    /// This computer's clock went back.
    Clock,
    /// Somebody else is signed in to the account.
    Account,
    /// The week started over, or some of it was given back.
    Reset,
    /// A limit of the account is nearly full.
    Limit,
    /// The share of the week that the person allowed is used.
    Budget,
}

/// What a boost asks the usage of its account.
#[derive(Debug, Clone, PartialEq)]
pub struct BoostReading {
    pub at: UtcTimestamp,
    /// Who is signed in, as the fingerprint of the usage row.
    pub identity: Option<String>,
    pub week_percent: f32,
    pub week_resets_at: UtcTimestamp,
    /// The fullest of all limits of the account.
    pub fullest_percent: f32,
}

impl BoostReading {
    /// `None` when the row does not say all of it. A boost never guesses.
    pub fn of(account: &ProviderUsage) -> Option<Self> {
        if !matches!(account.state, UsageState::Ok | UsageState::Stale { .. }) {
            return None;
        }
        let week = account
            .windows
            .iter()
            .find(|window| window.kind == WindowKind::Weekly)?;
        let fullest = account
            .windows
            .iter()
            .map(|window| window.used_percent)
            .fold(0.0, f32::max);
        Some(Self {
            at: account.fetched_at?,
            identity: account.account_id.clone(),
            week_percent: week.used_percent,
            week_resets_at: week.resets_at?,
            fullest_percent: if account.limit_reached {
                100.0
            } else {
                fullest
            },
        })
    }
}

/// How a boost ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndedBoost {
    pub at: UtcTimestamp,
    pub why: BoostEnd,
    /// How much of the week was used meanwhile. `None` when it was not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f32>,
}

/// What the person said yes to, and where the account stood then. The use
/// counts from there, so what the person uses besides counts as well.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boost {
    pub id: String,
    pub project_key: String,
    /// The decision card with the person's answer.
    pub decision_id: String,
    pub reason: BoostReason,
    pub scope: BoostScope,
    pub provider: UsageProvider,
    pub account: String,
    pub identity: String,
    pub started_at: UtcTimestamp,
    pub ends_at: UtcTimestamp,
    pub week_percent_at_start: f32,
    pub week_resets_at: UtcTimestamp,
    /// The share of the week it may use.
    pub budget_percent: f32,
    /// Tasks that start as usual all the same: right before the start,
    /// something there did not fit a boost (FR-008).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<EndedBoost>,
}

/// Where a boost stands now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BoostStanding {
    /// Work of its scope that starts now starts boosted.
    Active {
        used_percent: f32,
    },
    /// The usage cannot be read now. Work starts as usual until it can.
    Paused,
    Ended(BoostEnd),
}

impl Boost {
    /// Whether work on `issue_number` of the project belongs to it.
    pub fn is_for(&self, project_key: &str, issue_number: u64) -> bool {
        self.project_key == project_key
            && !self.left_out.contains(&issue_number)
            && match self.scope {
                BoostScope::Issue { number } => number == issue_number,
                BoostScope::Queue => true,
            }
    }

    /// Every rule that ends a boost is here, and nowhere else. The answer
    /// `Ended` holds from then on: [`BoostRecord::settle`] writes it down.
    pub fn standing(&self, now: UtcTimestamp, reading: Option<&BoostReading>) -> BoostStanding {
        use BoostStanding::{Active, Ended, Paused};
        if let Some(ended) = &self.ended {
            return Ended(ended.why);
        }
        let ahead = |at: UtcTimestamp| at.signed_duration_since(now) > CLOCK_SLACK;
        if ahead(self.started_at) || reading.is_some_and(|reading| ahead(reading.at)) {
            return Ended(BoostEnd::Clock);
        }
        if now >= self.ends_at {
            return Ended(BoostEnd::Time);
        }
        let identity = reading.and_then(|reading| reading.identity.as_ref());
        if identity.is_some_and(|identity| *identity != self.identity) {
            return Ended(BoostEnd::Account);
        }
        if now >= self.week_resets_at {
            return Ended(BoostEnd::Reset);
        }
        let Some(reading) = reading.filter(|_| identity.is_some()) else {
            return Paused;
        };
        let Some(used_percent) = self.used(reading) else {
            return Ended(BoostEnd::Reset);
        };
        if reading.fullest_percent >= LIMIT_NEAR_PERCENT {
            return Ended(BoostEnd::Limit);
        }
        if used_percent >= self.budget_percent {
            return Ended(BoostEnd::Budget);
        }
        if now.signed_duration_since(reading.at) > READING_FRESH {
            return Paused;
        }
        Active { used_percent }
    }

    /// How much of the week was used since the start. `None` when the week has
    /// started over since, or was given back beyond the start.
    fn used(&self, reading: &BoostReading) -> Option<f32> {
        // The reset that is reported moves by seconds, and a row of whole
        // percents may go down by one, without the week starting over.
        let used_percent = reading.week_percent - self.week_percent_at_start;
        let moved = reading
            .week_resets_at
            .signed_duration_since(self.week_resets_at)
            .abs();
        (moved <= Duration::hours(1) && used_percent >= -1.0).then_some(used_percent.max(0.0))
    }
}

/// How much of the week likely goes unused, said low rather than high.
/// `kept_percent` is the share that stays the Project Manager's when it works
/// on the same account. `None` when it is too early to tell.
pub fn spare_percent(expected: ExpectedUse, kept_percent: f32) -> Option<f32> {
    match expected {
        ExpectedUse::Early => None,
        ExpectedUse::AtMost(most) => Some((100.0 - most - kept_percent).max(0.0)),
    }
}

/// The lit cells of the gauge. All of them: gwt may ask.
pub fn gauge_cells(spare_percent: f32, until_reset: Duration) -> u8 {
    let cells = (spare_percent.max(0.0) / FULL_SPARE_PERCENT * f32::from(CELLS)).floor();
    let most = if until_reset > LAST_CELL_WITHIN {
        CELLS - 1
    } else {
        CELLS
    };
    // A float above the range becomes its end.
    (cells as u8).min(most)
}

/// The share of the week a boost may ask for, in whole percents. `None` when
/// too little is left for one.
pub fn budget_percent(
    reason: BoostReason,
    spare_percent: Option<f32>,
    fullest_percent: f32,
) -> Option<f32> {
    let half = spare_percent.unwrap_or(0.0) / 2.0;
    let wanted = match reason {
        BoostReason::Spare => half.min(25.0),
        BoostReason::Stuck => 10.0,
        BoostReason::Deadline => 15.0,
        BoostReason::Person => half.clamp(10.0, 25.0),
    };
    let budget = wanted.min(LIMIT_NEAR_PERCENT - fullest_percent).floor();
    (budget >= 5.0).then_some(budget)
}

/// The boosts of this computer: the one that runs, and those before it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoostRecord {
    /// Oldest first. Only the last one can be running.
    #[serde(default)]
    boosts: Vec<Boost>,
    /// The card that waits for the person. One per computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offered: Option<OfferedBoost>,
}

/// Why a boost did not start.
#[derive(Debug, thiserror::Error)]
pub enum BoostNotStarted {
    #[error("a boost is running already")]
    Running,
    #[error("this answer has already started a boost")]
    Answered,
    #[error("the boost has no time or no share of the week left")]
    Empty,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// One file per computer: a boost adds to what the whole computer does.
pub fn boost_record_path() -> PathBuf {
    crate::paths::gwt_home()
        .join("machine-state")
        .join("boost.json")
}

impl BoostRecord {
    /// What is kept at `path`. A missing or damaged file is no boost.
    pub fn read(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// The boost that has not ended yet, as far as the record says.
    pub fn running(&self) -> Option<&Boost> {
        self.boosts.last().filter(|boost| boost.ended.is_none())
    }

    pub fn boosts(&self) -> &[Boost] {
        &self.boosts
    }

    /// Start `boost`. The same answer starts one only once, also after it ended.
    /// Settle first: one whose time is over still counts as running until then.
    pub fn start(path: &Path, boost: Boost) -> Result<(), BoostNotStarted> {
        Self::change(path, |record| record.push(boost))
    }

    fn push(&mut self, boost: Boost) -> Result<(), BoostNotStarted> {
        if self.running().is_some() {
            return Err(BoostNotStarted::Running);
        }
        if self
            .boosts
            .iter()
            .any(|earlier| earlier.decision_id == boost.decision_id)
        {
            return Err(BoostNotStarted::Answered);
        }
        let empty = boost.budget_percent.is_nan() || boost.budget_percent <= 0.0;
        if empty || boost.ends_at <= boost.started_at || boost.ended.is_some() {
            return Err(BoostNotStarted::Empty);
        }
        self.boosts.push(boost);
        let extra = self.boosts.len().saturating_sub(KEPT);
        self.boosts.drain(..extra);
        Ok(())
    }

    /// Write down that the running boost is over, if a rule says so. Returns
    /// the boost the one time it ends, so it is reported once.
    pub fn settle(
        path: &Path,
        now: UtcTimestamp,
        reading: Option<&BoostReading>,
    ) -> io::Result<Option<Boost>> {
        let ends = |record: &Self| match record.running()?.standing(now, reading) {
            BoostStanding::Ended(why) => Some(why),
            _ => None,
        };
        // Asked often and mostly for nothing: only an end takes the lock.
        if ends(&Self::read(path)).is_none() {
            return Ok(None);
        }
        Self::change(path, |record| {
            Ok(ends(record).and_then(|why| record.close(now, why, reading)))
        })
    }

    /// End the running boost `id`: the person said so, or its work is done.
    pub fn end(
        path: &Path,
        id: &str,
        why: BoostEnd,
        now: UtcTimestamp,
        reading: Option<&BoostReading>,
    ) -> io::Result<Option<Boost>> {
        Self::change(path, |record| {
            Ok(record
                .running()
                .is_some_and(|boost| boost.id == id)
                .then(|| record.close(now, why, reading))
                .flatten())
        })
    }

    /// Start the work on `issue_number` as usual while the boost `id` runs.
    pub fn leave_out(path: &Path, id: &str, issue_number: u64) -> io::Result<()> {
        Self::change(path, |record| {
            let running = record
                .boosts
                .last_mut()
                .filter(|boost| boost.id == id && boost.ended.is_none());
            if let Some(boost) = running.filter(|boost| !boost.left_out.contains(&issue_number)) {
                boost.left_out.push(issue_number);
            }
            Ok(())
        })
    }

    fn close(
        &mut self,
        now: UtcTimestamp,
        why: BoostEnd,
        reading: Option<&BoostReading>,
    ) -> Option<Boost> {
        let boost = self
            .boosts
            .last_mut()
            .filter(|boost| boost.ended.is_none())?;
        // What another person, another week or the time after it used is not
        // this boost's.
        let over = boost.ends_at.checked_add(READING_FRESH);
        let used_percent = reading
            .filter(|_| !matches!(why, BoostEnd::Reset | BoostEnd::Clock))
            .filter(|reading| reading.identity.as_ref() == Some(&boost.identity))
            .filter(|reading| over.is_some_and(|over| reading.at <= over))
            .and_then(|reading| boost.used(reading));
        boost.ended = Some(EndedBoost {
            at: now,
            why,
            used_percent,
        });
        Some(boost.clone())
    }

    fn change<T, E: From<io::Error>>(
        path: &Path,
        change: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let _lock = NamedFileLock::acquire(&path.with_extension("lock"), "boost")
            .map_err(io::Error::other)?;
        // One that this gwt cannot read may be a newer one's: it is put aside
        // before anything is written over it, and never lost.
        let bytes = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let kept = bytes.map(|bytes| serde_json::from_slice::<Self>(&bytes).ok());
        let unreadable = matches!(kept, Some(None));
        let before = kept.flatten().unwrap_or_default();
        let mut record = before.clone();
        let changed = change(&mut record)?;
        if record != before {
            if unreadable {
                fs::rename(path, path.with_extension("unreadable.json"))?;
            }
            let bytes = serde_json::to_vec(&record).map_err(io::Error::from)?;
            crate::atomic_file::write_atomic(path, &bytes)?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::UsageWindow;

    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;

    fn t(secs: i64) -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_790_000_000 + secs, 0).unwrap()
    }

    /// Three hours and 15 % of a week that was at 50 % and resets in 9 hours.
    fn boost() -> Boost {
        Boost {
            id: "boost-1".into(),
            project_key: "0123456789abcdef".into(),
            decision_id: "decision-1".into(),
            reason: BoostReason::Spare,
            scope: BoostScope::Queue,
            provider: UsageProvider::Codex,
            account: "codex".into(),
            identity: "fingerprint-a".into(),
            started_at: t(0),
            ends_at: t(3 * HOUR),
            week_percent_at_start: 50.0,
            week_resets_at: t(9 * HOUR),
            budget_percent: 15.0,
            left_out: Vec::new(),
            ended: None,
        }
    }

    fn reading(at: i64, week: f32) -> BoostReading {
        BoostReading {
            at: t(at),
            identity: Some("fingerprint-a".into()),
            week_percent: week,
            week_resets_at: t(9 * HOUR),
            fullest_percent: week,
        }
    }

    fn row(week: f32, five_hour: f32) -> ProviderUsage {
        ProviderUsage {
            pool_account_id: Some("codex".into()),
            account_id: Some("fingerprint-a".into()),
            windows: vec![
                UsageWindow::new(WindowKind::FiveHour, five_hour, Some(t(HOUR))),
                UsageWindow::new(WindowKind::Weekly, week, Some(t(9 * HOUR))),
            ],
            fetched_at: Some(t(0)),
            ..ProviderUsage::degraded(UsageProvider::Codex, UsageState::Ok)
        }
    }

    /// FR-005: every way a boost ends, each one step past where it still runs.
    #[test]
    fn a_boost_runs_until_the_first_of_its_ends() {
        use BoostStanding::{Active, Ended, Paused};
        let hour = |week| reading(HOUR, week);
        let with = |change: fn(&mut BoostReading)| {
            let mut reading = reading(HOUR, 56.0);
            change(&mut reading);
            reading
        };
        let cases: Vec<(&str, i64, Option<BoostReading>, BoostStanding)> = vec![
            (
                "at the start",
                0,
                Some(reading(0, 50.0)),
                Active { used_percent: 0.0 },
            ),
            (
                "underway",
                HOUR,
                Some(hour(56.0)),
                Active { used_percent: 6.0 },
            ),
            (
                "a point less by rounding",
                HOUR,
                Some(hour(49.0)),
                Active { used_percent: 0.0 },
            ),
            (
                "a second before the time",
                3 * HOUR - 1,
                Some(reading(3 * HOUR - 1, 56.0)),
                Active { used_percent: 6.0 },
            ),
            (
                "the time, to the second",
                3 * HOUR,
                Some(reading(3 * HOUR, 56.0)),
                Ended(BoostEnd::Time),
            ),
            (
                "the computer slept past it",
                30 * HOUR,
                None,
                Ended(BoostEnd::Time),
            ),
            (
                "almost all of the share",
                HOUR,
                Some(hour(64.0)),
                Active { used_percent: 14.0 },
            ),
            ("the share", HOUR, Some(hour(65.0)), Ended(BoostEnd::Budget)),
            (
                "time and share at once",
                3 * HOUR,
                Some(reading(3 * HOUR, 65.0)),
                Ended(BoostEnd::Time),
            ),
            (
                "nearly full",
                HOUR,
                Some(with(|r| r.fullest_percent = 89.0)),
                Active { used_percent: 6.0 },
            ),
            (
                "the five hours at 90",
                HOUR,
                Some(with(|r| r.fullest_percent = 90.0)),
                Ended(BoostEnd::Limit),
            ),
            (
                "somebody else",
                HOUR,
                Some(with(|r| r.identity = Some("b".into()))),
                Ended(BoostEnd::Account),
            ),
            (
                "nobody known",
                HOUR,
                Some(with(|r| r.identity = None)),
                Paused,
            ),
            (
                "a new week",
                HOUR,
                Some(with(|r| r.week_resets_at = t(177 * HOUR))),
                Ended(BoostEnd::Reset),
            ),
            (
                "the same reset, seconds apart",
                HOUR,
                Some(with(|r| r.week_resets_at = t(9 * HOUR + 40))),
                Active { used_percent: 6.0 },
            ),
            (
                "some of the week given back",
                HOUR,
                Some(hour(40.0)),
                Ended(BoostEnd::Reset),
            ),
            ("no reading", HOUR, None, Paused),
            (
                "ten minutes old",
                HOUR + 10 * MINUTE,
                Some(hour(56.0)),
                Active { used_percent: 6.0 },
            ),
            ("older", HOUR + 10 * MINUTE + 1, Some(hour(56.0)), Paused),
            (
                "old, and the share is used",
                2 * HOUR,
                Some(hour(65.0)),
                Ended(BoostEnd::Budget),
            ),
            (
                "the clock a little back",
                -4 * MINUTE,
                Some(reading(0, 50.0)),
                Active { used_percent: 0.0 },
            ),
            (
                "the clock went back",
                -6 * MINUTE,
                Some(reading(0, 50.0)),
                Ended(BoostEnd::Clock),
            ),
            (
                "back while it ran",
                10 * MINUTE,
                Some(hour(56.0)),
                Ended(BoostEnd::Clock),
            ),
        ];
        for (name, now, reading, expected) in cases {
            assert_eq!(
                boost().standing(t(now), reading.as_ref()),
                expected,
                "{name}"
            );
        }
        let short_week = Boost {
            week_resets_at: t(2 * HOUR),
            ..boost()
        };
        assert_eq!(
            short_week.standing(t(2 * HOUR), None),
            Ended(BoostEnd::Reset)
        );
        // Both at once: who is signed in comes first.
        let another_person = BoostReading {
            identity: Some("b".into()),
            ..reading(2 * HOUR, 3.0)
        };
        assert_eq!(
            short_week.standing(t(2 * HOUR), Some(&another_person)),
            Ended(BoostEnd::Account)
        );
    }

    #[test]
    fn a_reading_needs_all_a_boost_counts_with() {
        let good = BoostReading::of(&row(50.0, 72.0)).unwrap();
        assert_eq!((good.week_percent, good.fullest_percent), (50.0, 72.0));
        let mut limited = row(50.0, 72.0);
        limited.limit_reached = true;
        assert_eq!(BoostReading::of(&limited).unwrap().fullest_percent, 100.0);
        let changes: [fn(&mut ProviderUsage); 4] = [
            |row| row.state = UsageState::NoData,
            |row| row.fetched_at = None,
            |row| row.windows[1].resets_at = None,
            |row| row.windows.truncate(1),
        ];
        for change in changes {
            let mut row = row(50.0, 72.0);
            change(&mut row);
            assert_eq!(BoostReading::of(&row), None, "{row:?}");
        }
    }

    /// FR-002: the gauge never shows more than there is.
    #[test]
    fn the_gauge_fills_with_what_likely_goes_unused() {
        let spare = |most, kept| spare_percent(ExpectedUse::AtMost(most), kept);
        assert_eq!(spare(60.0, 0.0), Some(40.0));
        assert_eq!(spare(60.0, 20.0), Some(20.0));
        assert_eq!(spare(95.0, 20.0), Some(0.0));
        assert_eq!(spare_percent(ExpectedUse::Early, 0.0), None);

        let soon = Duration::hours(24);
        let later = soon + Duration::seconds(1);
        for (spare, until, cells) in [
            (0.0, soon, 0),
            (2.9, soon, 0),
            (12.0, soon, 4),
            (29.9, soon, 9),
            (30.0, soon, 10),
            (80.0, soon, 10),
            (80.0, later, 9),
            (12.0, later, 4),
            (f32::NAN, soon, 0),
        ] {
            assert_eq!(gauge_cells(spare, until), cells, "{spare} {until}");
        }
    }

    #[test]
    fn a_share_is_asked_for_only_when_there_is_one() {
        use BoostReason::{Deadline, Person, Spare, Stuck};
        for (reason, spare, fullest, budget) in [
            (Spare, Some(40.0), 50.0, Some(20.0)),
            (Spare, Some(31.0), 50.0, Some(15.0)),
            (Spare, Some(80.0), 10.0, Some(25.0)),
            (Spare, Some(8.0), 50.0, None),
            (Spare, None, 50.0, None),
            (Stuck, None, 50.0, Some(10.0)),
            (Deadline, Some(0.0), 50.0, Some(15.0)),
            (Person, None, 50.0, Some(10.0)),
            (Person, Some(40.0), 50.0, Some(20.0)),
            (Person, Some(40.0), 83.0, Some(7.0)),
            (Person, Some(40.0), 86.0, None),
            (Person, None, 100.0, None),
        ] {
            assert_eq!(
                budget_percent(reason, spare, fullest),
                budget,
                "{reason:?} {spare:?} {fullest}"
            );
        }
    }

    #[test]
    fn one_boost_runs_at_a_time_and_an_answer_starts_one_once() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("machine-state").join("boost.json");
        let next = |id: &str, decision: &str| Boost {
            id: id.into(),
            decision_id: decision.into(),
            ..boost()
        };
        BoostRecord::start(&path, boost()).unwrap();
        assert!(matches!(
            BoostRecord::start(&path, next("boost-2", "decision-2")),
            Err(BoostNotStarted::Running)
        ));
        assert_eq!(BoostRecord::read(&path).running(), Some(&boost()));

        let end = |id: &str| {
            let now = reading(HOUR, 56.0);
            BoostRecord::end(&path, id, BoostEnd::Person, t(HOUR), Some(&now)).unwrap()
        };
        assert_eq!(end("boost-2"), None, "another boost");
        let ended = end("boost-1").unwrap().ended.unwrap();
        assert_eq!(ended.used_percent, Some(6.0));
        assert_eq!(end("boost-1"), None, "a second press");

        assert!(matches!(
            BoostRecord::start(&path, next("boost-3", "decision-1")),
            Err(BoostNotStarted::Answered)
        ));
        for empty in [
            Boost {
                ends_at: t(0),
                ..next("boost-4", "decision-4")
            },
            Boost {
                budget_percent: 0.0,
                ..next("boost-4", "decision-4")
            },
            Boost {
                budget_percent: f32::NAN,
                ..next("boost-4", "decision-4")
            },
        ] {
            assert!(matches!(
                BoostRecord::start(&path, empty),
                Err(BoostNotStarted::Empty)
            ));
        }
        BoostRecord::start(&path, next("boost-2", "decision-2")).unwrap();
        assert_eq!(BoostRecord::read(&path).boosts().len(), 2);
    }

    /// FR-006: gwt was closed over the end. The first look writes it down, and
    /// only that look returns it.
    #[test]
    fn an_end_is_written_down_and_told_once() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("boost.json");
        assert_eq!(BoostRecord::settle(&path, t(0), None).unwrap(), None);
        BoostRecord::start(&path, boost()).unwrap();
        assert_eq!(BoostRecord::settle(&path, t(HOUR), None).unwrap(), None);
        let ended = BoostRecord::settle(&path, t(20 * HOUR), None)
            .unwrap()
            .unwrap();
        assert_eq!(ended.ended.as_ref().unwrap().why, BoostEnd::Time);
        assert_eq!(ended.ended.unwrap().used_percent, None);
        assert_eq!(
            BoostRecord::settle(&path, t(20 * HOUR), None).unwrap(),
            None
        );
        // Ended is ended, whatever the clock or a reading says later.
        let last = BoostRecord::read(&path).boosts()[0].clone();
        assert_eq!(
            last.standing(t(HOUR), Some(&reading(HOUR, 56.0))),
            BoostStanding::Ended(BoostEnd::Time)
        );
    }

    /// The use of another person or another week is not said to be the boost's.
    #[test]
    fn what_somebody_else_used_is_not_counted() {
        let another_person = BoostReading {
            identity: Some("b".into()),
            ..reading(HOUR, 60.0)
        };
        let another_week = BoostReading {
            week_resets_at: t(177 * HOUR),
            ..reading(HOUR, 60.0)
        };
        for (reading, why) in [
            (another_person, BoostEnd::Account),
            (another_week, BoostEnd::Reset),
        ] {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().join("boost.json");
            BoostRecord::start(&path, boost()).unwrap();
            let ended = BoostRecord::settle(&path, t(HOUR), Some(&reading)).unwrap();
            let ended = ended.unwrap().ended.unwrap();
            assert_eq!((ended.why, ended.used_percent), (why, None));
        }
    }

    /// FR-006: gwt was closed over the end, so the first reading is a later one.
    #[test]
    fn what_was_used_after_the_end_is_not_counted() {
        let next_week = |week| BoostReading {
            week_resets_at: t(177 * HOUR),
            ..reading(10 * HOUR, week)
        };
        for (now, reading, used) in [
            (10 * HOUR, next_week(3.0), None),
            (10 * HOUR, next_week(60.0), None),
            (8 * HOUR, reading(8 * HOUR, 80.0), None),
            (
                3 * HOUR + MINUTE,
                reading(3 * HOUR + MINUTE, 58.0),
                Some(8.0),
            ),
        ] {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().join("boost.json");
            BoostRecord::start(&path, boost()).unwrap();
            let ended = BoostRecord::settle(&path, t(now), Some(&reading)).unwrap();
            let ended = ended.unwrap().ended.unwrap();
            assert_eq!((ended.why, ended.used_percent), (BoostEnd::Time, used));
        }
    }

    /// A newer gwt can write what this one does not know.
    #[test]
    fn a_record_that_cannot_be_read_is_put_aside_and_not_lost() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("boost.json");
        BoostRecord::start(&path, boost()).unwrap();
        BoostRecord::end(&path, "boost-1", BoostEnd::Person, t(HOUR), None).unwrap();
        let newer = fs::read_to_string(&path)
            .unwrap()
            .replace("\"why\":\"person\"", "\"why\":\"asleep\"");
        fs::write(&path, &newer).unwrap();
        assert_eq!(
            BoostRecord::settle(&path, t(20 * HOUR), None).unwrap(),
            None
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), newer, "only read");
        let next = Boost {
            decision_id: "decision-2".into(),
            ..boost()
        };
        BoostRecord::start(&path, next).unwrap();
        let aside = home.path().join("boost.unreadable.json");
        assert_eq!(fs::read_to_string(aside).unwrap(), newer);
        assert_eq!(BoostRecord::read(&path).boosts().len(), 1);
    }

    #[test]
    fn a_damaged_record_is_no_boost_and_old_boosts_make_room() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("boost.json");
        fs::write(&path, br#"{"boosts":[{"id":"boost-1"}]}"#).unwrap();
        assert_eq!(BoostRecord::read(&path).running(), None);
        for index in 0..KEPT + 3 {
            let boost = Boost {
                id: format!("boost-{index}"),
                decision_id: format!("decision-{index}"),
                ..boost()
            };
            BoostRecord::start(&path, boost).unwrap();
            BoostRecord::settle(&path, t(4 * HOUR), None)
                .unwrap()
                .unwrap();
        }
        let record = BoostRecord::read(&path);
        assert_eq!(record.boosts().len(), KEPT);
        assert_eq!(record.boosts()[0].id, "boost-3");
        // Who is signed in is a fingerprint, never an address or a name.
        assert!(!fs::read_to_string(&path).unwrap().contains('@'));
    }

    #[test]
    fn a_boost_is_for_its_own_tasks_without_the_ones_left_out() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("boost.json");
        let boost = boost();
        let key = boost.project_key.clone();
        assert!(boost.is_for(&key, 7) && !boost.is_for("another", 7));
        let one = Boost {
            scope: BoostScope::Issue { number: 7 },
            ..boost.clone()
        };
        assert!(one.is_for(&key, 7) && !one.is_for(&key, 8));
        BoostRecord::start(&path, boost.clone()).unwrap();
        BoostRecord::leave_out(&path, "another", 7).unwrap();
        assert!(BoostRecord::read(&path).running().unwrap().is_for(&key, 7));
        BoostRecord::leave_out(&path, &boost.id, 7).unwrap();
        BoostRecord::leave_out(&path, &boost.id, 7).unwrap();
        let record = BoostRecord::read(&path);
        assert_eq!(record.running().unwrap().left_out, [7]);
        assert!(!record.running().unwrap().is_for(&key, 7));
    }
}
