//! Where an agent's work starts, chosen at the moment it starts (Issue #9052,
//! the launch-resolver specification, FR-019 to FR-022).
//!
//! The whole rule is in this file, so that it can be replaced without touching
//! what asks for a choice. It is given only places that can do the work at the
//! Issue's level; which level that is, it never decides. The Project Manager
//! has a rule of its own here (FR-025 to FR-027).

use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{UsageWindow, WindowKind};

/// What agents leave of a limit the Project Manager also uses, in percent. New
/// work stops here and work that is already running goes on.
pub(crate) const PROJECT_MANAGER_SHARE: f32 = 20.0;

/// How much less spare room a place counts as having while the Project Manager
/// works on it, so that agents prefer another one that is about as free.
const PROJECT_MANAGER_IS_HERE: f32 = 20.0;

/// The room of one place for one model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Room {
    /// Percent left of the tightest limit.
    pub left: f32,
    /// How far ahead of an even pace the tightest limit is: percent left minus
    /// the percent of its time that is left. A limit that is about to reset
    /// with much of it unused has the most to spare.
    pub spare: f32,
    /// When the limit with the least left resets.
    pub resets_at: Option<UtcTimestamp>,
}

/// The series that has a weekly limit of its own, by the word in its name.
fn applies_to(kind: WindowKind, model: &str) -> bool {
    match kind {
        WindowKind::FableWeekly => model.contains("fable"),
        WindowKind::OpusWeekly => model.contains("opus"),
        WindowKind::SonnetWeekly => model.contains("sonnet"),
        WindowKind::CodeReviewWeekly => false,
        WindowKind::FiveHour | WindowKind::Weekly | WindowKind::Unknown => true,
    }
}

/// The room `model` has under these limits, or `None` when none of them says.
/// The tightest limit decides: a plan with weekly room left cannot start a
/// Fable session once Fable's own week is used up, while Opus still can.
pub(crate) fn room(windows: &[UsageWindow], model: &str, now: UtcTimestamp) -> Option<Room> {
    let model = model.to_ascii_lowercase();
    windows
        .iter()
        .filter(|window| applies_to(window.kind, &model))
        .map(|window| {
            let seconds = window
                .resets_at
                .map(|reset| reset.signed_duration_since(now).whole_seconds());
            if seconds.is_some_and(|seconds| seconds <= 0) {
                // The reading is older than the reset.
                return Room {
                    left: 100.0,
                    spare: 0.0,
                    resets_at: None,
                };
            }
            let left = 100.0 - window.used_percent;
            // Without a reset time, nothing says the limit comes back soon.
            let time_left = seconds
                .zip(window.length_minutes().map(f64::from))
                .map_or(100.0, |(seconds, length)| {
                    (seconds as f64 / 60.0 / length * 100.0).min(100.0) as f32
                });
            Room {
                left,
                spare: left - time_left,
                resets_at: window.resets_at,
            }
        })
        .reduce(|tightest, other| Room {
            spare: tightest.spare.min(other.spare),
            ..if other.left < tightest.left {
                other
            } else {
                tightest
            }
        })
}

/// One execution environment that can do the work.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Place {
    pub tool: String,
    /// `None` where nothing reports what is left.
    pub room: Option<Room>,
    /// The Project Manager takes its limits from here too, so a share of them
    /// is kept for it.
    pub shared_with_project_manager: bool,
    /// The Project Manager would run here now.
    pub project_manager_is_here: bool,
    /// It works at the agent's speed without a payment on top of the plan.
    pub gives_the_speed: bool,
    /// Each use costs money, so it comes after every plan with room, wherever
    /// it stands in the machine's order.
    pub billed: bool,
}

/// What agents leave of a limit, in percent.
pub(crate) fn kept_from_agents(shared_with_project_manager: bool) -> f32 {
    if shared_with_project_manager {
        PROJECT_MANAGER_SHARE
    } else {
        0.0
    }
}

impl Place {
    /// Whether new work of an agent may start here.
    pub fn open(&self) -> bool {
        let kept = kept_from_agents(self.shared_with_project_manager);
        self.room.is_none_or(|room| room.left > kept)
    }
}

/// The place to start work on, out of `places` in the machine's order. The
/// tool the Project Manager asked for wins while it is open. Then, of those
/// that give the agent's speed where any does, the one with the most to spare;
/// one that does not say comes after those that do, and one that is billed for
/// each use after all of them. Work that `left_a_limit` goes on in the
/// machine's order instead, so that a person can tell where it goes
/// (launch-resolver FR-024).
pub(crate) fn choose<'a>(
    places: &'a [Place],
    wanted: Option<&str>,
    left_a_limit: bool,
) -> Option<&'a Place> {
    let open = || places.iter().filter(|place| place.open());
    if let Some(place) = open().find(|place| Some(place.tool.as_str()) == wanted) {
        return Some(place);
    }
    let billed = open().all(|place| place.billed);
    let open = || open().filter(|place| place.billed == billed);
    if left_a_limit {
        return open().next();
    }
    let fast = open().any(|place| place.gives_the_speed);
    let spare = |place: &Place| {
        place.room.map_or(f32::NEG_INFINITY, |room| {
            let taken = f32::from(u8::from(place.project_manager_is_here));
            room.spare - taken * PROJECT_MANAGER_IS_HERE
        })
    };
    // The first of equals keeps the machine's order.
    open()
        .filter(|place| place.gives_the_speed == fast)
        .reduce(|best, place| {
            if spare(place) > spare(best) {
                place
            } else {
                best
            }
        })
}

/// Under this much left, in percent, the Project Manager moves early, to a
/// place with at least [`PROJECT_MANAGER_MOVES_TO`] left (Issue #9052, FR-026).
const PROJECT_MANAGER_LOOKS_AT: f32 = 20.0;

/// What a place has to have left for an early move, in percent. It is far
/// above the point of leaving, so that the Project Manager does not go back
/// and forth.
const PROJECT_MANAGER_MOVES_TO: f32 = 50.0;

/// What is left, in percent, when the Project Manager moves to any place with
/// more. It moves between two replies, so it goes before the limit stops one.
const PROJECT_MANAGER_MOVES_AT: f32 = 5.0;

/// One contract of one tool the Project Manager can run on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ProjectManagerPlace {
    pub tool: String,
    /// `None` where gwt keeps no contracts of the tool.
    pub account: Option<String>,
    /// `None` where nothing reports what is left.
    pub room: Option<Room>,
    /// Its use is billed, on top of any plan.
    pub billed: bool,
}

/// Where the conversation of the Project Manager is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectManagerRuns {
    pub tool: String,
    /// The contract its Session recorded.
    pub account: Option<String>,
    /// The tool answers with a smaller model already.
    pub lowered: bool,
}

impl ProjectManagerRuns {
    /// Whether `place` is where it runs. A Session without a recorded contract
    /// chose its own sign-in, which gwt cannot change by starting it again.
    pub(crate) fn is_on(&self, place: &ProjectManagerPlace) -> bool {
        self.tool == place.tool && (self.account.is_none() || self.account == place.account)
    }
}

/// Whether the Project Manager can still write a reply on `place` before its
/// limit stops it. One that does not say counts as having room.
pub(crate) fn has_room_for_a_reply(place: &ProjectManagerPlace) -> bool {
    place
        .room
        .is_none_or(|room| room.left > PROJECT_MANAGER_MOVES_AT)
}

/// The place the Project Manager runs on, out of `places` in the machine's
/// order: the one its conversation is on, otherwise the first with room.
///
/// - Under a fifth left, it goes on where at least half is left: on another
///   contract of the same tool first, then on the next tool in the order.
/// - Without such a place it stays until almost nothing is left, and then
///   takes the one with the most room. One that does not say comes last.
/// - From a place that is billed it goes back as soon as a plan has at least
///   half left, unless the person put the billed one first.
/// - Where every place is used up, it waits for the limit that resets first.
pub(crate) fn choose_for_project_manager<'a>(
    places: &'a [ProjectManagerPlace],
    running: Option<&ProjectManagerRuns>,
) -> Option<&'a ProjectManagerPlace> {
    let left = |place: &ProjectManagerPlace| place.room.map(|room| room.left);
    let most = |least: f32, among: &[&'a ProjectManagerPlace]| {
        among
            .iter()
            .copied()
            .filter(|place| left(place).is_some_and(|left| left > least))
            .reduce(|best, place| {
                if left(place) > left(best) {
                    place
                } else {
                    best
                }
            })
    };
    let kept = running.and_then(|running| {
        // Which contract it is on may not be known: then the one new work
        // would take stands for the tool.
        places
            .iter()
            .filter(|place| running.is_on(place))
            .reduce(|best, place| {
                let room = |place| left(place).unwrap_or(100.0);
                if room(place) > room(best) {
                    place
                } else {
                    best
                }
            })
    });
    let here = kept.or_else(|| {
        places
            .iter()
            .find(|place| left(place).is_none_or(|left| left > PROJECT_MANAGER_MOVES_AT))
    });
    let lowered = kept.is_some() && running.is_some_and(|running| running.lowered);
    let mut others: Vec<&ProjectManagerPlace> = places
        .iter()
        .filter(|place| match running.filter(|_| kept.is_some()) {
            Some(running) => !running.is_on(place),
            None => here != Some(*place),
        })
        .collect();
    others.sort_by_key(|place| {
        let another_tool = here.is_none_or(|here| here.tool != place.tool);
        (place.billed, another_tool)
    });
    if kept.is_some_and(|kept| kept.billed && places.first() != Some(kept)) {
        let plan = others.iter().find(|place| {
            !place.billed && left(place).is_some_and(|left| left >= PROJECT_MANAGER_MOVES_TO)
        });
        if plan.is_some() {
            return plan.copied();
        }
    }
    if let Some(here) = here {
        let left_here = if lowered { Some(0.0) } else { left(here) };
        let Some(left_here) = left_here.filter(|left| *left < PROJECT_MANAGER_LOOKS_AT) else {
            return Some(here);
        };
        let roomy = others
            .iter()
            .find(|place| left(place).is_some_and(|left| left >= PROJECT_MANAGER_MOVES_TO));
        if roomy.is_some() {
            return roomy.copied();
        }
        if left_here > PROJECT_MANAGER_MOVES_AT {
            return Some(here);
        }
        let next = most(PROJECT_MANAGER_MOVES_AT, &others)
            .or_else(|| others.iter().copied().find(|place| place.room.is_none()));
        if next.is_some() {
            return next;
        }
        if left_here > 0.0 {
            return Some(here);
        }
        let last = most(0.0, &others);
        if last.is_some() || lowered {
            return last.or(Some(here));
        }
    }
    most(0.0, &others).or_else(|| {
        places.iter().min_by_key(|place| {
            let reset = place.room.and_then(|room| room.resets_at);
            (reset.is_none(), reset)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> UtcTimestamp {
        UtcTimestamp::parse_rfc3339("2026-12-25T00:00:00Z").unwrap()
    }

    fn window(kind: WindowKind, used: f32, reset: &str) -> UsageWindow {
        UsageWindow::new(kind, used, UtcTimestamp::parse_rfc3339(reset))
    }

    fn place(tool: &str, room: Option<(f32, f32)>) -> Place {
        Place {
            tool: tool.into(),
            room: room.map(|(left, spare)| Room {
                left,
                spare,
                resets_at: None,
            }),
            shared_with_project_manager: true,
            project_manager_is_here: false,
            gives_the_speed: true,
            billed: false,
        }
    }

    fn chosen(places: &[Place], wanted: Option<&str>) -> Option<String> {
        choose(places, wanted, false).map(|place| place.tool.clone())
    }

    /// AC-019: Fable's own week limits Fable alone.
    #[test]
    fn a_models_own_limit_closes_the_place_for_that_model_only() {
        let windows = [
            window(WindowKind::FiveHour, 10.0, "2026-12-25T02:30:00Z"),
            window(WindowKind::Weekly, 40.0, "2026-12-28T12:00:00Z"),
            window(WindowKind::FableWeekly, 100.0, "2026-12-29T00:00:00Z"),
            window(WindowKind::CodeReviewWeekly, 100.0, "2026-12-29T00:00:00Z"),
        ];
        let fable = room(&windows, "claude-fable-5-2", now()).unwrap();
        assert_eq!(fable.left, 0.0);
        assert_eq!(fable.resets_at, windows[2].resets_at, "when it comes back");
        let opus = room(&windows, "opus", now()).unwrap();
        assert_eq!(
            (opus.left, opus.spare),
            (60.0, 10.0),
            "half the week is left"
        );
        assert_eq!(room(&[], "opus", now()), None);
        assert_eq!(room(&windows[3..], "opus", now()), None);
    }

    #[test]
    fn a_limit_that_has_reset_since_it_was_read_is_free() {
        let windows = [window(WindowKind::FiveHour, 100.0, "2026-12-24T23:59:00Z")];
        assert_eq!(room(&windows, "opus", now()).unwrap().left, 100.0);
        let unknown = [UsageWindow::new(WindowKind::Weekly, 30.0, None)];
        assert_eq!(room(&unknown, "opus", now()).unwrap().spare, -30.0);
    }

    /// AC-018: what would be lost at the reset is used first.
    #[test]
    fn the_place_with_the_most_to_spare_is_taken_and_one_that_does_not_say_comes_last() {
        let places = [
            place("grok", None),
            place("claude", Some((90.0, 5.0))),
            place("codex", Some((40.0, 30.0))),
        ];
        assert_eq!(chosen(&places, None).as_deref(), Some("codex"));
        assert_eq!(chosen(&places, Some("claude")).as_deref(), Some("claude"));
        assert_eq!(chosen(&places, Some("agy")).as_deref(), Some("codex"));
        let silent = [place("grok", None), place("hermes", None)];
        assert_eq!(chosen(&silent, None).as_deref(), Some("grok"));
    }

    /// tools-and-accounts AC-044: a plan with room comes before what costs money
    /// each time, whatever the order and the room.
    #[test]
    fn what_is_billed_for_each_use_comes_after_every_plan_with_room() {
        let mut places = [
            place("company-deepseek", None),
            place("grok", None),
            place("claude", Some((60.0, -50.0))),
        ];
        places[0].billed = true;
        assert_eq!(chosen(&places, None).as_deref(), Some("claude"));
        let after = |places: &[Place]| choose(places, None, true).map(|place| place.tool.clone());
        assert_eq!(after(&places).as_deref(), Some("grok"));
        assert_eq!(
            chosen(&places[..1], None).as_deref(),
            Some("company-deepseek")
        );
    }

    /// launch-resolver AC-025: work that a limit stopped goes on with the first
    /// tool of the list that has room, not with the one with the most of it.
    #[test]
    fn work_that_left_a_limit_goes_on_in_the_order_of_the_list() {
        let mut places = [
            place("company-zai", Some((50.0, 1.0))),
            place("codex", Some((90.0, 40.0))),
        ];
        assert_eq!(chosen(&places, None).as_deref(), Some("codex"));
        let next =
            |places: &[Place], wanted| choose(places, wanted, true).map(|place| place.tool.clone());
        assert_eq!(next(&places, None).as_deref(), Some("company-zai"));
        assert_eq!(next(&places, Some("codex")).as_deref(), Some("codex"));
        places[0].room.as_mut().unwrap().left = 0.0;
        assert_eq!(next(&places, None).as_deref(), Some("codex"));
    }

    /// AC-020: a fifth of the limits the Project Manager shares is left to it.
    #[test]
    fn agents_stop_at_the_project_managers_share() {
        let mut places = [
            place("claude", Some((20.0, 15.0))),
            place("codex", Some((21.0, -40.0))),
        ];
        assert_eq!(chosen(&places, None).as_deref(), Some("codex"));
        assert_eq!(
            chosen(&places, Some("claude")).as_deref(),
            Some("codex"),
            "asked for, but the rest is the Project Manager's"
        );
        places[1].room.as_mut().unwrap().left = 3.0;
        assert_eq!(chosen(&places, None), None, "the work waits");
        places[1].shared_with_project_manager = false;
        assert_eq!(chosen(&places, None).as_deref(), Some("codex"));
    }

    #[test]
    fn agents_keep_away_from_the_project_managers_place_while_another_is_about_as_free() {
        let mut places = [
            place("claude", Some((80.0, 25.0))),
            place("codex", Some((60.0, 10.0))),
        ];
        assert_eq!(chosen(&places, None).as_deref(), Some("claude"));
        places[0].project_manager_is_here = true;
        assert_eq!(chosen(&places, None).as_deref(), Some("codex"));
        places[1].room.as_mut().unwrap().spare = -30.0;
        assert_eq!(chosen(&places, None).as_deref(), Some("claude"));
    }

    /// Places of the Project Manager, as `tool` or `tool/contract`, with what
    /// is left.
    fn contracts(rooms: &[(&str, Option<f32>)]) -> Vec<ProjectManagerPlace> {
        rooms
            .iter()
            .map(|(name, left)| {
                let (tool, account) = named(name);
                ProjectManagerPlace {
                    tool,
                    billed: account.as_deref() == Some("key"),
                    account,
                    room: left.map(|left| Room {
                        left,
                        spare: 0.0,
                        resets_at: None,
                    }),
                }
            })
            .collect()
    }

    fn named(name: &str) -> (String, Option<String>) {
        name.split_once('/')
            .map_or((name.into(), None), |(tool, account)| {
                (tool.into(), Some(account.into()))
            })
    }

    fn runs(name: &str) -> ProjectManagerRuns {
        let (tool, account) = named(name);
        ProjectManagerRuns {
            tool,
            account,
            lowered: false,
        }
    }

    fn goes_on(
        places: &[ProjectManagerPlace],
        running: Option<&ProjectManagerRuns>,
    ) -> Option<String> {
        choose_for_project_manager(places, running).map(|place| {
            let account = place.account.iter().map(|account| format!("/{account}"));
            place.tool.clone() + &account.collect::<String>()
        })
    }

    /// AC-021: under a fifth left it moves early, to where half is left.
    #[test]
    fn the_project_manager_moves_early_to_a_place_with_half_left() {
        let at = |first: f32, second: f32, codex: f32| {
            contracts(&[
                ("codex", Some(codex)),
                ("claude/a", Some(first)),
                ("claude/b", Some(second)),
            ])
        };
        let on = runs("claude/a");
        let on = Some(&on);
        assert_eq!(
            goes_on(&at(20.0, 90.0, 90.0), on).as_deref(),
            Some("claude/a")
        );
        assert_eq!(
            goes_on(&at(19.0, 50.0, 100.0), on).as_deref(),
            Some("claude/b"),
            "another contract of the same tool comes first"
        );
        assert_eq!(
            goes_on(&at(19.0, 49.0, 60.0), on).as_deref(),
            Some("codex"),
            "then another tool"
        );
        assert_eq!(
            goes_on(&at(19.0, 49.0, 49.0), on).as_deref(),
            Some("claude/a"),
            "not clearly more is left elsewhere"
        );
        // The old limit is back: the conversation is not moved back.
        let moved = runs("claude/b");
        assert_eq!(
            goes_on(&at(100.0, 45.0, 100.0), Some(&moved)).as_deref(),
            Some("claude/b")
        );
        // A new conversation takes the order, by the same rule.
        assert_eq!(
            goes_on(&at(90.0, 90.0, 30.0), None).as_deref(),
            Some("codex")
        );
        assert_eq!(
            goes_on(&at(60.0, 90.0, 12.0), None).as_deref(),
            Some("claude/a")
        );
        assert_eq!(
            goes_on(&at(3.0, 30.0, 12.0), None).as_deref(),
            Some("codex")
        );
    }

    /// An API key does its part only while no plan has room.
    #[test]
    fn the_project_manager_uses_an_api_key_only_until_a_plan_has_room_again() {
        let at = |plan: f32| {
            contracts(&[
                ("claude/a", Some(plan)),
                ("claude/key", None),
                ("codex", None),
            ])
        };
        let plan = runs("claude/a");
        let key = runs("claude/key");
        assert_eq!(goes_on(&at(10.0), Some(&plan)).as_deref(), Some("claude/a"));
        assert_eq!(
            goes_on(&at(4.0), Some(&plan)).as_deref(),
            Some("codex"),
            "another plan comes before the key"
        );
        let only = |plan: f32| at(plan)[..2].to_vec();
        assert_eq!(
            goes_on(&only(4.0), Some(&plan)).as_deref(),
            Some("claude/key")
        );
        assert_eq!(
            goes_on(&only(40.0), Some(&key)).as_deref(),
            Some("claude/key")
        );
        assert_eq!(
            goes_on(&only(50.0), Some(&key)).as_deref(),
            Some("claude/a")
        );
        let mut first = only(100.0);
        first.reverse();
        assert_eq!(
            goes_on(&first, Some(&key)).as_deref(),
            Some("claude/key"),
            "the person put it first"
        );
        assert_eq!(
            goes_on(&contracts(&[("claude", None), ("claude/key", None)]), None).as_deref(),
            Some("claude")
        );
    }

    /// AC-021: with almost nothing left it goes where the most is.
    #[test]
    fn the_project_manager_takes_the_place_with_the_most_room_before_it_is_stopped() {
        let on = runs("claude/a");
        let on = Some(&on);
        let at = |first: f32, second: f32, codex: f32| {
            contracts(&[
                ("claude/a", Some(first)),
                ("claude/b", Some(second)),
                ("codex", Some(codex)),
            ])
        };
        assert_eq!(
            goes_on(&at(6.0, 30.0, 40.0), on).as_deref(),
            Some("claude/a")
        );
        assert_eq!(goes_on(&at(5.0, 30.0, 40.0), on).as_deref(), Some("codex"));
        assert_eq!(
            goes_on(&at(5.0, 30.0, 30.0), on).as_deref(),
            Some("claude/b")
        );
        assert_eq!(
            goes_on(&at(3.0, 4.0, 5.0), on).as_deref(),
            Some("claude/a"),
            "it does not move for the last few percent"
        );
        assert_eq!(goes_on(&at(0.0, 4.0, 5.0), on).as_deref(), Some("codex"));
        // Nothing left anywhere: it waits where the limit resets first.
        let mut places = at(0.0, 0.0, 0.0);
        for (place, reset) in places.iter_mut().zip([5, 2, 3]) {
            place.room.as_mut().unwrap().resets_at =
                UtcTimestamp::parse_rfc3339(&format!("2026-12-25T0{reset}:00:00Z"));
        }
        assert_eq!(goes_on(&places, on).as_deref(), Some("claude/b"));
        assert_eq!(goes_on(&[], None), None);
    }

    /// FR-026: a place that does not say what is left is never moved to early.
    #[test]
    fn the_project_manager_goes_to_a_silent_place_only_when_its_own_runs_out() {
        let on = runs("claude");
        let at = |claude, codex| {
            contracts(&[("claude", Some(claude)), ("grok", None), ("codex", codex)])
        };
        let on = Some(&on);
        assert_eq!(goes_on(&at(10.0, None), on).as_deref(), Some("claude"));
        assert_eq!(goes_on(&at(4.0, None), on).as_deref(), Some("grok"));
        assert_eq!(goes_on(&at(4.0, Some(10.0)), on).as_deref(), Some("codex"));
        let silent = runs("grok");
        assert_eq!(
            goes_on(&at(100.0, Some(100.0)), Some(&silent)).as_deref(),
            Some("grok")
        );
    }

    /// FR-027: a tool that answers with a smaller model counts as used up.
    #[test]
    fn a_lowered_model_moves_the_project_manager_while_another_place_has_room() {
        let mut on = runs("claude/a");
        on.lowered = true;
        let at = |second: f32, codex: f32| {
            contracts(&[
                ("claude/a", Some(70.0)),
                ("claude/b", Some(second)),
                ("codex", Some(codex)),
            ])
        };
        assert_eq!(
            goes_on(&at(60.0, 90.0), Some(&on)).as_deref(),
            Some("claude/b")
        );
        assert_eq!(goes_on(&at(0.0, 10.0), Some(&on)).as_deref(), Some("codex"));
        assert_eq!(
            goes_on(&at(0.0, 0.0), Some(&on)).as_deref(),
            Some("claude/a")
        );
    }

    /// Without a recorded contract, starting the same tool again would change
    /// nothing, so it is not tried over and over.
    #[test]
    fn an_unknown_contract_moves_only_to_another_tool() {
        let places = contracts(&[
            ("claude/a", Some(3.0)),
            ("claude/b", Some(90.0)),
            ("codex", Some(95.0)),
        ]);
        let mut on = runs("claude");
        let chosen = choose_for_project_manager(&places, Some(&on)).unwrap();
        assert!(on.is_on(chosen));
        on.lowered = true;
        assert_eq!(goes_on(&places, Some(&on)).as_deref(), Some("codex"));
        assert_eq!(
            goes_on(&places, Some(&runs("removed"))).as_deref(),
            Some("claude/b"),
            "a tool that is no longer listed counts as none"
        );
    }

    /// AC-022: a fast agent goes where its speed costs nothing more, also when
    /// another place has more room.
    #[test]
    fn a_fast_agent_prefers_a_place_that_gives_its_speed() {
        let mut places = [
            place("claude", Some((90.0, 60.0))),
            place("codex", Some((60.0, 10.0))),
        ];
        assert_eq!(chosen(&places, None).as_deref(), Some("claude"));
        places[0].gives_the_speed = false;
        assert_eq!(chosen(&places, None).as_deref(), Some("codex"));
        places[1].gives_the_speed = false;
        assert_eq!(chosen(&places, None).as_deref(), Some("claude"));
        places[1].gives_the_speed = true;
        places[1].room = Some(Room {
            left: 5.0,
            spare: 0.0,
            resets_at: None,
        });
        assert_eq!(chosen(&places, None).as_deref(), Some("claude"), "full");
    }
}
