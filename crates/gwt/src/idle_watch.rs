//! Agents that ended their turn and that nobody moved on (pm-agent FR-224).
//!
//! The Project Manager hears of each agent that stops. gwt used to forget the
//! agent there, so one that the Project Manager did nothing about stood still
//! until the user asked. It now stays on this list until it runs again or what
//! it waits for is known, and the Project Manager is reminded a few times, ever
//! more rarely. Nothing here reads a clock, a file or a window.

use std::collections::BTreeMap;

use gwt_core::timestamp::UtcTimestamp;

/// How long after the last word about an agent the next reminder comes. After
/// the last one the Project Manager hears no more of this stop: each reminder
/// is a turn that costs usage.
const REMIND_AFTER_SECS: [i64; 3] = [10 * 60, 30 * 60, 2 * 60 * 60];

/// How an agent without a turn stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    /// Nobody makes the next move.
    Left,
    /// It waits for something that is known: a person, a merge, a review, a
    /// declared wait, another agent of the task, or nothing because it is done.
    Explained,
    /// A notice of it is on its way to the Project Manager.
    BeingTold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Left {
    since: String,
    /// When the Project Manager last heard of it, or it last had a reason.
    quiet_since: String,
    reminders: usize,
}

/// One reminder, with what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    pub minutes: i64,
    pub nth: usize,
}

impl Reminder {
    /// Follows the name of the task.
    pub fn words(&self) -> String {
        format!(
            " still waits after {} min, reminder {} of {}",
            self.minutes,
            self.nth,
            REMIND_AFTER_SECS.len()
        )
    }
}

#[derive(Debug, Default)]
pub struct IdleWatch {
    agents: BTreeMap<String, Left>,
}

fn seconds(since: &str, now: &str) -> i64 {
    let at = |text| UtcTimestamp::parse_from_rfc3339(text).ok();
    match (at(since), at(now)) {
        (Some(since), Some(now)) => now.whole_seconds_since(since).max(0),
        _ => 0,
    }
}

impl IdleWatch {
    /// It runs again, or its window is gone.
    pub fn forget(&mut self, agent: &str) {
        self.agents.remove(agent);
    }

    /// The agents at rest now, all of them. Returns the ones to remind of, and
    /// counts each as told. One that was at rest before gwt started is as new
    /// as any other.
    pub fn look(&mut self, now: &str, at_rest: &BTreeMap<String, Rest>) -> Vec<(String, Reminder)> {
        self.agents.retain(|agent, _| at_rest.contains_key(agent));
        let mut reminders = Vec::new();
        for (agent, rest) in at_rest {
            let left = self.agents.entry(agent.clone()).or_insert_with(|| Left {
                since: now.to_owned(),
                quiet_since: now.to_owned(),
                reminders: 0,
            });
            match rest {
                Rest::BeingTold => left.quiet_since = now.to_owned(),
                // Somebody answered. If the reason ends and the agent still
                // stands, that is a new stop.
                Rest::Explained => {
                    left.quiet_since = now.to_owned();
                    left.reminders = 0;
                }
                Rest::Left => {
                    let wait = REMIND_AFTER_SECS.get(left.reminders);
                    if wait.is_some_and(|wait| seconds(&left.quiet_since, now) >= *wait) {
                        left.reminders += 1;
                        left.quiet_since = now.to_owned();
                        let reminder = Reminder {
                            minutes: seconds(&left.since, now) / 60,
                            nth: left.reminders,
                        };
                        reminders.push((agent.clone(), reminder));
                    }
                }
            }
        }
        reminders
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(
        watch: &mut IdleWatch,
        time: &str,
        agents: &[(&str, Rest)],
    ) -> Vec<(String, i64, usize)> {
        let at_rest = (agents.iter())
            .map(|(agent, rest)| (agent.to_string(), *rest))
            .collect();
        watch
            .look(&format!("2027-01-02T{time}:00Z"), &at_rest)
            .into_iter()
            .map(|(agent, reminder)| (agent, reminder.minutes, reminder.nth))
            .collect()
    }

    fn one(minutes: i64, nth: usize) -> Vec<(String, i64, usize)> {
        vec![("a".into(), minutes, nth)]
    }

    /// AC-148: three reminders, ever further apart, and then silence.
    #[test]
    fn an_agent_nobody_moves_is_named_three_times_and_then_no_more() {
        let mut watch = IdleWatch::default();
        let left: &[_] = &[("a", Rest::Left)];
        assert_eq!(look(&mut watch, "00:00", &[("a", Rest::BeingTold)]), []);
        for (time, expected) in [
            ("00:09", vec![]),
            ("00:10", one(10, 1)),
            ("00:11", vec![]),
            ("00:39", vec![]),
            ("00:40", one(40, 2)),
            ("02:39", vec![]),
            ("02:40", one(160, 3)),
            ("05:00", vec![]),
            ("23:00", vec![]),
        ] {
            assert_eq!(look(&mut watch, time, left), expected, "{time}");
        }
    }

    /// AC-148: a known reason is silence, also for hours, and its end starts
    /// the waiting anew.
    #[test]
    fn a_reason_keeps_it_quiet_and_its_end_is_a_new_stop() {
        let mut watch = IdleWatch::default();
        look(&mut watch, "00:00", &[("a", Rest::Left)]);
        assert_eq!(look(&mut watch, "00:10", &[("a", Rest::Left)]), one(10, 1));
        for time in ["00:20", "01:00", "03:00"] {
            assert_eq!(look(&mut watch, time, &[("a", Rest::Explained)]), []);
        }
        assert_eq!(look(&mut watch, "03:09", &[("a", Rest::Left)]), []);
        assert_eq!(look(&mut watch, "03:10", &[("a", Rest::Left)]), one(190, 1));
    }

    /// AC-148: an agent that ran again, or is gone, starts over.
    #[test]
    fn a_turn_in_between_starts_over() {
        let mut watch = IdleWatch::default();
        let left: &[_] = &[("a", Rest::Left)];
        look(&mut watch, "00:00", left);
        watch.forget("a");
        assert_eq!(look(&mut watch, "00:10", left), []);
        look(&mut watch, "00:15", &[]);
        assert_eq!(look(&mut watch, "00:20", left), []);
        assert_eq!(look(&mut watch, "00:30", left), one(10, 1));
    }
}
