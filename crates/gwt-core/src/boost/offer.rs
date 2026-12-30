//! Asking the person for a boost, and what their answer starts.
//!
//! The numbers of the card are kept beside the boosts, and the answer is read
//! from the card itself. So only what the person saw can start, whoever says
//! that they agreed.

use std::{io, path::Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::Duration;

use super::{
    Boost, BoostNotStarted, BoostReading, BoostReason, BoostRecord, BoostScope, LIMIT_NEAR_PERCENT,
    READING_FRESH,
};
use crate::{
    decision_queue::{self as queue, BoostQuestion, DecisionStatus, GonePremise},
    error::GwtError,
    timestamp::UtcTimestamp,
    usage::UsageProvider,
};

/// What gwt asks the person for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoostOffer {
    pub project_key: String,
    /// The project's name, as the person knows it.
    pub project: String,
    pub reason: BoostReason,
    pub scope: BoostScope,
    pub provider: UsageProvider,
    pub account: String,
    /// The account as the screens name it, for example "Codex".
    pub account_name: String,
    /// Who was signed in there, as the fingerprint of the usage row: the
    /// numbers of the card are theirs.
    pub identity: String,
    pub hours: u8,
    /// The share of the week it may use at most.
    pub budget_percent: f32,
    pub spare_percent: Option<f32>,
    pub week_resets_at: UtcTimestamp,
    /// How many tasks could start.
    pub waiting: usize,
}

/// An offer whose card waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferedBoost {
    pub decision_id: String,
    pub offered_at: UtcTimestamp,
    pub offer: BoostOffer,
}

/// Why no card was made.
#[derive(Debug, thiserror::Error)]
pub enum BoostNotOffered {
    #[error("a boost is running already")]
    Running,
    #[error("another boost waits for the person's answer")]
    Waiting,
    #[error("the boost has no time or no share of the week left")]
    Empty,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0}")]
    Card(#[from] GwtError),
}

/// Why a boost may not use the account now. In plain words, for the person.
#[derive(Debug, Clone, PartialEq)]
pub enum BoostCheck {
    /// Its usage is not read yet. gwt reads it only while a screen is open, so
    /// the first yes of a day comes before the first reading.
    Unread(String),
    No(String),
}

/// What became of the card.
#[derive(Debug, Clone, PartialEq)]
pub enum BoostAnswer {
    /// No card waits, here or in another project.
    None,
    Waiting,
    Started(Box<Boost>),
    /// The person agreed, and it could not start. In plain words, for them.
    Refused(String),
    /// The person chose something else, or the card is gone.
    Declined(BoostReason),
}

fn hours_of(hours: u8) -> String {
    format!("{hours} {}", if hours == 1 { "hour" } else { "hours" })
}

fn until(resets_at: UtcTimestamp, now: UtcTimestamp) -> String {
    let hours = resets_at.signed_duration_since(now).whole_hours();
    match hours {
        ..=0 => "within the hour".into(),
        1 => "in about 1 hour".into(),
        2..=47 => format!("in about {hours} hours"),
        _ => format!("in {} days", hours / 24),
    }
}

impl BoostOffer {
    /// Which offer a card shows.
    fn sha256(&self) -> io::Result<String> {
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(self)?)))
    }

    fn question(&self, now: UtcTimestamp) -> io::Result<BoostQuestion> {
        let (budget, account) = (self.budget_percent, &self.account_name);
        let resets = until(self.week_resets_at, now);
        let tasks = match self.waiting {
            1 => "1 task is waiting".to_string(),
            count => format!("{count} tasks are waiting"),
        };
        let why = match (self.reason, &self.scope) {
            (BoostReason::Stuck, BoostScope::Issue { number }) => format!(
                "#{number} came back again and again. I would start it over with the strongest model and the deepest thinking."
            ),
            (BoostReason::Deadline, _) => {
                format!("At this pace the time you named is missed. {tasks}.")
            }
            _ => match self.spare_percent.filter(|spare| *spare >= 1.0) {
                Some(spare) => format!(
                    "About {spare:.0}% of this week's {account} limit likely goes unused. It resets {resets}, and {tasks}."
                ),
                None => format!(
                    "This week's {account} limit has no spare share, so a boost brings you to it sooner. It resets {resets}, and {tasks}."
                ),
            },
        };
        let what = if self.reason == BoostReason::Stuck {
            "One more task may run at once while it lasts."
        } else {
            "I would run one more task at once, with the strongest model and the deepest thinking."
        };
        let time = hours_of(self.hours);
        Ok(BoostQuestion {
            params_sha256: self.sha256()?,
            question: format!("Boost {} for {time}?", self.project),
            reason: format!("{why}\n\n{what}"),
            // Only what was looked up, and when: not a promise (FR-008).
            materials: format!(
                "I checked just now: paid use is off for this account ({account}). I check it again before each task that starts boosted."
            ),
            options: [
                (
                    format!("Boost for {time}"),
                    format!(
                        "It stops starting work after {time} or at {budget:.0}% of the week. Work already running finishes, so it can go a little over."
                    ),
                ),
                (
                    "Not now".to_string(),
                    match self.reason {
                        BoostReason::Spare => "I won't ask about this again before the reset.",
                        BoostReason::Stuck => "I won't ask again unless this task comes back once more.",
                        BoostReason::Deadline => "I won't ask about this again for a day.",
                        BoostReason::Person => "Nothing changes.",
                    }
                    .to_string(),
                ),
            ],
        })
    }
}

impl BoostRecord {
    pub fn offered(&self) -> Option<&OfferedBoost> {
        self.offered.as_ref()
    }

    /// Put `offer` on a card of the project at `root`. While one waits, only
    /// the person's own ask replaces it, and only in the same project: the
    /// card of another project can still be answered there. One of a week that
    /// is over holds nothing up: its project may never be opened again.
    pub fn offer(
        path: &Path,
        root: &Path,
        offer: BoostOffer,
        now: UtcTimestamp,
    ) -> Result<OfferedBoost, BoostNotOffered> {
        Self::change(path, |record| {
            if record.running().is_some() {
                return Err(BoostNotOffered::Running);
            }
            let replaces = |waiting: &OfferedBoost| {
                now >= waiting.offer.week_resets_at
                    || offer.reason == BoostReason::Person
                        && waiting.offer.project_key == offer.project_key
            };
            if record
                .offered
                .as_ref()
                .is_some_and(|waiting| !replaces(waiting))
            {
                return Err(BoostNotOffered::Waiting);
            }
            let empty = offer.budget_percent.is_nan() || offer.budget_percent <= 0.0;
            if empty || offer.hours == 0 || offer.week_resets_at <= now {
                return Err(BoostNotOffered::Empty);
            }
            let question = offer.question(now)?;
            let card = queue::register_boost_question(root, question)?;
            let offered = OfferedBoost {
                decision_id: card.id,
                offered_at: now,
                offer,
            };
            record.offered = Some(offered.clone());
            Ok(offered)
        })
    }

    /// Look at the card of the project at `root`, and start what the person
    /// agreed to. `check` says where the account stands now, or in plain words
    /// why a boost may not use it: that is asked after the answer, because the
    /// person can turn on paid use while the card waits.
    pub fn take_answer(
        path: &Path,
        root: &Path,
        project_key: &str,
        now: UtcTimestamp,
        check: impl FnOnce(&BoostOffer) -> Result<BoostReading, BoostCheck>,
    ) -> Result<BoostAnswer, BoostNotOffered> {
        let here = |record: &Self| {
            record
                .offered
                .clone()
                .filter(|offered| offered.offer.project_key == project_key)
        };
        // Asked often and mostly for nothing: only a change takes the lock.
        let Some(waiting) = here(&Self::read(path)) else {
            return Ok(BoostAnswer::None);
        };
        let over = now >= waiting.offer.week_resets_at;
        let card = queue::find(root, &waiting.decision_id)?;
        if !over
            && card
                .as_ref()
                .is_some_and(|card| card.status == DecisionStatus::Open)
        {
            return Ok(BoostAnswer::Waiting);
        }
        Self::change(path, |record| {
            // Another window of gwt may have taken it meanwhile.
            let Some(offered) =
                here(record).filter(|offered| offered.decision_id == waiting.decision_id)
            else {
                return Ok(BoostAnswer::None);
            };
            let offered = record.offered.take().unwrap_or(offered);
            let offer = offered.offer.clone();
            // The card as it is under the lock: answered a moment ago counts.
            let card = queue::find(root, &offered.decision_id)?;
            let shown = offer.sha256()?;
            let agreed = card
                .as_ref()
                .filter(|card| card.asks_for_a_boost())
                .map(|card| (card.status, card.user_agreed()));
            let is_this = (card.as_ref().and_then(|card| card.confirms.as_ref()))
                .is_some_and(|scope| scope.params_sha256 == shown);
            if over {
                if agreed.is_some_and(|(status, _)| status == DecisionStatus::Open) {
                    queue::withdraw(
                        root,
                        &offered.decision_id,
                        GonePremise::Expired,
                        "this week's limit",
                        "The limit was reset before this was answered.",
                        queue::AnsweredBy::Cli,
                    )?;
                }
                return Ok(match agreed {
                    Some((_, true)) => BoostAnswer::Refused(
                        "The boost did not start: this week's limit was reset meanwhile.".into(),
                    ),
                    _ => BoostAnswer::Declined(offer.reason),
                });
            }
            if !agreed.is_some_and(|(_, agreed)| agreed) {
                return Ok(BoostAnswer::Declined(offer.reason));
            }
            let refused = |why: &str| {
                Ok(BoostAnswer::Refused(format!(
                    "The boost did not start: {why}."
                )))
            };
            if !is_this {
                return refused("it is not the one the card showed");
            }
            let answered = card.and_then(|card| card.answer);
            let just_answered = answered.is_some_and(|answer| {
                now.signed_duration_since(answer.answered_at).abs() < READING_FRESH
            });
            let reading = match check(&offer) {
                Ok(reading) => reading,
                Err(BoostCheck::Unread(_)) if just_answered => {
                    record.offered = Some(offered);
                    return Ok(BoostAnswer::Waiting);
                }
                Err(BoostCheck::Unread(why) | BoostCheck::No(why)) => return refused(&why),
            };
            let Some(identity) = reading.identity.clone() else {
                return refused("gwt cannot tell who is signed in");
            };
            // Another person's week, or another week, is not what the card said.
            if identity != offer.identity {
                return refused("somebody else is signed in to the account now");
            }
            let moved = reading
                .week_resets_at
                .signed_duration_since(offer.week_resets_at);
            if moved.abs() > Duration::hours(1) {
                return refused("this week's limit was reset meanwhile");
            }
            // Never more than the person saw, and less when less is left.
            let left = (LIMIT_NEAR_PERCENT - reading.fullest_percent).floor();
            let budget_percent = offer.budget_percent.min(left);
            if budget_percent < 1.0 {
                return refused("the account is near a limit now");
            }
            let ends_at = now
                .checked_add(Duration::hours(offer.hours.into()))
                .unwrap_or(now)
                .min(reading.week_resets_at);
            let boost = Boost {
                id: format!("boost-{}", offered.decision_id),
                project_key: offer.project_key,
                decision_id: offered.decision_id,
                reason: offer.reason,
                scope: offer.scope,
                provider: offer.provider,
                account: offer.account,
                identity,
                started_at: now,
                ends_at,
                week_percent_at_start: reading.week_percent,
                week_resets_at: reading.week_resets_at,
                budget_percent,
                left_out: Vec::new(),
                ended: None,
            };
            match record.push(boost.clone()) {
                Ok(()) => Ok(BoostAnswer::Started(Box::new(boost))),
                Err(BoostNotStarted::Io(error)) => Err(error.into()),
                Err(why) => refused(&why.to_string()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_queue::AnsweredBy;
    use crate::test_support::ScopedGwtHome;

    const HOUR: i64 = 3600;

    fn t(secs: i64) -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_790_000_000 + secs, 0).unwrap()
    }

    fn offer(reason: BoostReason) -> BoostOffer {
        BoostOffer {
            project_key: "0123456789abcdef".into(),
            project: "corner-shop".into(),
            reason,
            scope: BoostScope::Queue,
            provider: UsageProvider::Codex,
            account: "codex".into(),
            account_name: "Codex".into(),
            identity: "fingerprint-a".into(),
            hours: 3,
            budget_percent: 15.0,
            spare_percent: Some(40.4),
            week_resets_at: t(9 * HOUR + 60),
            waiting: 2,
        }
    }

    fn reading() -> BoostReading {
        BoostReading {
            at: t(HOUR),
            identity: Some("fingerprint-a".into()),
            week_percent: 52.0,
            week_resets_at: t(9 * HOUR + 60),
            fullest_percent: 60.0,
        }
    }

    struct Desk {
        _home: ScopedGwtHome,
        temp: tempfile::TempDir,
    }

    impl Desk {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = ScopedGwtHome::set(temp.path().join("home"));
            std::fs::create_dir_all(temp.path().join("repo")).unwrap();
            Self { _home: home, temp }
        }

        fn record(&self) -> std::path::PathBuf {
            self.temp.path().join("boost.json")
        }

        fn root(&self) -> std::path::PathBuf {
            self.temp.path().join("repo")
        }

        fn ask(&self, reason: BoostReason) -> Result<OfferedBoost, BoostNotOffered> {
            BoostRecord::offer(&self.record(), &self.root(), offer(reason), t(0))
        }

        fn answer(&self, id: &str, text: &str) {
            queue::answer(&self.root(), id, text, AnsweredBy::User).unwrap();
        }

        fn take(&self, now: i64, check: Result<BoostReading, BoostCheck>) -> BoostAnswer {
            let key = offer(BoostReason::Spare).project_key;
            BoostRecord::take_answer(&self.record(), &self.root(), &key, t(now), |_| check).unwrap()
        }

        fn running(&self) -> bool {
            BoostRecord::read(&self.record()).running().is_some()
        }
    }

    #[test]
    fn the_card_says_what_was_looked_up_and_what_a_yes_does() {
        let desk = Desk::new();
        let offered = desk.ask(BoostReason::Spare).unwrap();
        let card = queue::find(&desk.root(), &offered.decision_id)
            .unwrap()
            .unwrap();
        assert_eq!(card.question, "Boost corner-shop for 3 hours?");
        assert_eq!(
            card.reason.as_deref(),
            Some("About 40% of this week's Codex limit likely goes unused. It resets in about 9 hours, and 2 tasks are waiting.\n\nI would run one more task at once, with the strongest model and the deepest thinking.")
        );
        assert_eq!(card.options, ["Boost for 3 hours", "Not now"]);
        assert!(card.option_effects[0].contains("after 3 hours or at 15% of the week"));
        assert!(card
            .materials
            .starts_with("I checked just now: paid use is off"));
        assert!(card.waiters.is_empty(), "the answer wakes no PM");

        // Without a spare share it says so instead of a number.
        let none = BoostOffer {
            spare_percent: Some(0.0),
            ..offer(BoostReason::Person)
        };
        let reason = none.question(t(0)).unwrap().reason;
        assert!(reason.contains("no spare share"), "{reason}");
    }

    #[test]
    fn a_yes_starts_what_the_card_said_and_only_once() {
        let desk = Desk::new();
        let offered = desk.ask(BoostReason::Spare).unwrap();
        assert_eq!(desk.take(HOUR, Ok(reading())), BoostAnswer::Waiting);
        desk.answer(&offered.decision_id, "1. Boost for 3 hours");
        let BoostAnswer::Started(boost) = desk.take(HOUR, Ok(reading())) else {
            panic!("the person agreed");
        };
        assert_eq!((boost.started_at, boost.ends_at), (t(HOUR), t(4 * HOUR)));
        assert_eq!(
            (boost.week_percent_at_start, boost.budget_percent),
            (52.0, 15.0)
        );
        assert_eq!(desk.take(HOUR, Ok(reading())), BoostAnswer::None);
        assert!(matches!(
            desk.ask(BoostReason::Person),
            Err(BoostNotOffered::Running)
        ));
        // Even where the offer comes back, as from a copy of the file.
        let mut record = BoostRecord::read(&desk.record());
        record.boosts[0].ended = Some(super::super::EndedBoost {
            at: t(2 * HOUR),
            why: super::super::BoostEnd::Person,
            used_percent: None,
        });
        record.offered = Some(offered);
        std::fs::write(desk.record(), serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(matches!(
            desk.take(2 * HOUR, Ok(reading())),
            BoostAnswer::Refused(_)
        ));
        assert!(!desk.running());
    }

    /// The share is what the person saw, or less. The time ends with the week.
    #[test]
    fn a_late_yes_never_gets_more_than_is_left() {
        let desk = Desk::new();
        let offered = desk.ask(BoostReason::Spare).unwrap();
        desk.answer(&offered.decision_id, "Boost for 3 hours");
        let later = BoostReading {
            fullest_percent: 82.0,
            ..reading()
        };
        let BoostAnswer::Started(boost) = desk.take(8 * HOUR, Ok(later)) else {
            panic!("something is left");
        };
        assert_eq!(boost.budget_percent, 8.0);
        assert_eq!(boost.ends_at, t(9 * HOUR + 60));
    }

    /// FR-009: an answer is the person's own, and it has to be this one.
    #[test]
    fn nobody_else_says_yes() {
        for text in ["Not now", "Boost for 9 hours", "yes"] {
            let desk = Desk::new();
            let offered = desk.ask(BoostReason::Spare).unwrap();
            for by in [AnsweredBy::Pm, AnsweredBy::Cli] {
                let refused =
                    queue::answer(&desk.root(), &offered.decision_id, "Boost for 3 hours", by);
                assert!(refused.is_err(), "{by:?}");
            }
            assert_eq!(desk.take(HOUR, Ok(reading())), BoostAnswer::Waiting);
            desk.answer(&offered.decision_id, text);
            assert_eq!(
                desk.take(HOUR, Ok(reading())),
                BoostAnswer::Declined(BoostReason::Spare),
                "{text}"
            );
            assert!(!desk.running());
        }
    }

    /// AC-007: paid use that was turned on while the card waited.
    #[test]
    fn a_yes_is_checked_again_before_it_starts() {
        let nobody = BoostReading {
            identity: None,
            ..reading()
        };
        let nearly_full = BoostReading {
            fullest_percent: 89.5,
            ..reading()
        };
        for check in [
            Err(BoostCheck::No(
                "This account goes on with paid use at its limit".into(),
            )),
            Ok(BoostReading {
                identity: Some("fingerprint-b".into()),
                ..reading()
            }),
            Ok(BoostReading {
                week_resets_at: t(7 * 24 * HOUR),
                ..reading()
            }),
            Ok(nobody),
            Ok(nearly_full),
        ] {
            let desk = Desk::new();
            let offered = desk.ask(BoostReason::Spare).unwrap();
            desk.answer(&offered.decision_id, "Boost for 3 hours");
            assert!(matches!(
                desk.take(HOUR, check),
                BoostAnswer::Refused(why) if why.starts_with("The boost did not start: ")
            ));
            assert!(!desk.running());
            assert_eq!(desk.take(HOUR, Ok(reading())), BoostAnswer::None);
        }
    }

    /// The person opens gwt in the morning and says yes before the usage was
    /// read again.
    #[test]
    fn a_yes_waits_for_the_first_reading() {
        let desk = Desk::new();
        let now = UtcTimestamp::now();
        let after = |minutes| now.checked_add(Duration::minutes(minutes)).unwrap();
        let offer = BoostOffer {
            week_resets_at: after(600),
            ..offer(BoostReason::Spare)
        };
        let fresh = BoostReading {
            at: now,
            week_resets_at: after(600),
            ..reading()
        };
        let take = |at, check| {
            let (path, root) = (desk.record(), desk.root());
            BoostRecord::take_answer(&path, &root, &offer.project_key, at, |_| check).unwrap()
        };
        let unread = || Err(BoostCheck::Unread("gwt cannot read the usage now".into()));
        let ask = || {
            let (path, root) = (desk.record(), desk.root());
            let card = BoostRecord::offer(&path, &root, offer.clone(), now).unwrap();
            desk.answer(&card.decision_id, "Boost for 3 hours");
        };
        ask();
        assert_eq!(take(after(1), unread()), BoostAnswer::Waiting);
        assert!(matches!(take(after(11), unread()), BoostAnswer::Refused(_)));
        ask();
        assert_eq!(take(after(1), unread()), BoostAnswer::Waiting);
        assert!(matches!(take(after(2), Ok(fresh)), BoostAnswer::Started(_)));
    }

    /// The numbers lie in a file, and the person saw those of the card.
    #[test]
    fn only_what_the_card_showed_starts() {
        let desk = Desk::new();
        let offered = desk.ask(BoostReason::Spare).unwrap();
        desk.answer(&offered.decision_id, "Boost for 3 hours");
        let mut record = BoostRecord::read(&desk.record());
        record.offered.as_mut().unwrap().offer.budget_percent = 25.0;
        std::fs::write(desk.record(), serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(matches!(
            desk.take(HOUR, Ok(reading())),
            BoostAnswer::Refused(_)
        ));
        assert!(!desk.running());
    }

    #[test]
    fn a_card_of_a_week_that_is_over_holds_up_no_other_project() {
        let desk = Desk::new();
        desk.ask(BoostReason::Spare).unwrap();
        let elsewhere = BoostOffer {
            project_key: "fedcba9876543210".into(),
            week_resets_at: t(100 * HOUR),
            ..offer(BoostReason::Spare)
        };
        let ask = |now| BoostRecord::offer(&desk.record(), &desk.root(), elsewhere.clone(), now);
        assert!(matches!(ask(t(HOUR)), Err(BoostNotOffered::Waiting)));
        assert!(ask(t(10 * HOUR)).is_ok());
    }

    #[test]
    fn a_card_that_nobody_answered_goes_with_the_week() {
        let desk = Desk::new();
        let offered = desk.ask(BoostReason::Spare).unwrap();
        assert_eq!(
            desk.take(10 * HOUR, Ok(reading())),
            BoostAnswer::Declined(BoostReason::Spare)
        );
        let card = queue::find(&desk.root(), &offered.decision_id)
            .unwrap()
            .unwrap();
        assert_eq!(card.status, DecisionStatus::Withdrawn);
        // A yes that was read only after the reset starts nothing either.
        let desk = Desk::new();
        let offered = desk.ask(BoostReason::Spare).unwrap();
        desk.answer(&offered.decision_id, "Boost for 3 hours");
        assert!(matches!(
            desk.take(10 * HOUR, Ok(reading())),
            BoostAnswer::Refused(_)
        ));
        assert!(!desk.running());
    }

    #[test]
    fn one_card_waits_and_the_persons_own_ask_replaces_it() {
        let desk = Desk::new();
        let first = desk.ask(BoostReason::Spare).unwrap();
        assert!(matches!(
            desk.ask(BoostReason::Stuck),
            Err(BoostNotOffered::Waiting)
        ));
        let elsewhere = BoostOffer {
            project_key: "fedcba9876543210".into(),
            ..offer(BoostReason::Person)
        };
        assert!(matches!(
            BoostRecord::offer(&desk.record(), &desk.root(), elsewhere, t(0)),
            Err(BoostNotOffered::Waiting)
        ));
        let second = desk.ask(BoostReason::Person).unwrap();
        let status = |id: &str| queue::find(&desk.root(), id).unwrap().unwrap().status;
        assert_eq!(status(&first.decision_id), DecisionStatus::Withdrawn);
        assert_eq!(status(&second.decision_id), DecisionStatus::Open);
        // The other project does not take this one's answer.
        desk.answer(&second.decision_id, "Boost for 3 hours");
        let other = BoostRecord::take_answer(
            &desk.record(),
            &desk.root(),
            "fedcba9876543210",
            t(HOUR),
            |_| Ok(reading()),
        );
        assert_eq!(other.unwrap(), BoostAnswer::None);
        assert!(!desk.running());
    }
}
