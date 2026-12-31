//! Where an agent's work starts, chosen at the moment it starts (Issue #9052,
//! the launch-resolver specification, FR-030 to FR-036).
//!
//! The whole rule is in this file, so that it can be replaced without touching
//! what asks for a choice: a draw among the tools, each as likely as its
//! weight says. What is left of a limit only says whether a tool takes part.
//! The Project Manager draws nothing and has a rule of its own here (FR-025 to
//! FR-027).

use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{UsageWindow, WindowKind};

/// What agents leave of the account the Project Manager is on, in percent. New
/// work stops there and work that is already running goes on (FR-032).
pub(crate) const PROJECT_MANAGER_SHARE: f32 = 20.0;

/// The room of one place for one model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Room {
    /// Percent left of the tightest limit.
    pub left: f32,
    /// When the limit with the least left resets.
    pub resets_at: Option<UtcTimestamp>,
}

/// The series that can have a limit of their own, by the word in their names.
pub(crate) const SERIES_WITH_A_LIMIT: [&str; 3] = ["fable", "opus", "sonnet"];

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
            let reset_since = window
                .resets_at
                .is_some_and(|reset| reset.signed_duration_since(now).whole_seconds() <= 0);
            if reset_since {
                // The reading is older than the reset.
                return Room {
                    left: 100.0,
                    resets_at: None,
                };
            }
            Room {
                left: 100.0 - window.used_percent,
                resets_at: window.resets_at,
            }
        })
        .reduce(|tightest, other| {
            if other.left < tightest.left {
                other
            } else {
                tightest
            }
        })
}

/// One tool that can do the work.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Place {
    pub tool: String,
    /// The account with the most left where no account is open, otherwise the
    /// first open one. `None` where nothing reports what is left.
    pub room: Option<Room>,
    /// Whether one of its accounts takes new work of an agent now.
    pub open: bool,
    /// How likely the draw takes it, next to the others (FR-035).
    pub weight: f64,
    /// Whether it takes part only where no other place is open: all it can
    /// start with is a key that was in use before gwt drew.
    pub last_resort: bool,
}

/// The number one start is drawn with. The same start has the same ticket, so
/// asking again before it starts gives the same tool, in every process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ticket(pub u64);

impl Ticket {
    /// The ticket of the start that `parts` describe.
    pub(crate) fn of(parts: &[&str]) -> Self {
        Self(number_of(parts.iter().map(|part| part.as_bytes())))
    }

    /// A number above 0 and up to 1, evenly spread, for `tool`.
    fn number_for(self, tool: &str) -> f64 {
        let ticket = self.0.to_be_bytes();
        let number = number_of([ticket.as_slice(), tool.as_bytes()].into_iter());
        ((number >> 11) + 1) as f64 / (1_u64 << 53) as f64
    }
}

fn number_of<'a>(parts: impl Iterator<Item = &'a [u8]>) -> u64 {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    let digest = hash.finalize();
    u64::from_be_bytes(digest[..8].try_into().expect("a digest has 32 bytes"))
}

/// The ones of `places` that the draw is among.
pub(crate) fn in_the_draw(places: &[Place]) -> impl Iterator<Item = &Place> {
    let open = || places.iter().filter(|place| place.open);
    let another = open().any(|place| !place.last_resort);
    open().filter(move |place| !(another && place.last_resort))
}

/// The place to start work on. The tool the Project Manager asked for wins
/// while it is open; otherwise it is drawn.
///
/// Each open place draws its own number and the lowest one for its weight
/// wins, which takes a place as often as its share of all the weights. So a
/// tool that reaches its limit or comes back moves only the work that it wins.
pub(crate) fn choose<'a>(
    places: &'a [Place],
    wanted: Option<&str>,
    ticket: Ticket,
) -> Option<&'a Place> {
    let named = |place: &&Place| place.open && Some(place.tool.as_str()) == wanted;
    if let Some(place) = places.iter().find(named) {
        return Some(place);
    }
    let time = |place: &Place| -ticket.number_for(&place.tool).ln() / place.weight;
    in_the_draw(places).min_by(|one, other| time(one).total_cmp(&time(other)))
}

/// How likely the draw takes each of `places`, in percent. One that it is not
/// among is left out.
pub(crate) fn chances(places: &[Place]) -> std::collections::BTreeMap<String, u32> {
    let all: f64 = in_the_draw(places).map(|place| place.weight).sum();
    let share = |place: &Place| (place.weight / all * 100.0).round() as u32;
    in_the_draw(places)
        .map(|place| (place.tool.clone(), share(place)))
        .collect()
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
pub(crate) const PROJECT_MANAGER_MOVES_AT: f32 = 5.0;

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

    fn place(tool: &str, weight: f64) -> Place {
        Place {
            tool: tool.into(),
            room: None,
            open: true,
            weight,
            last_resort: false,
        }
    }

    fn chosen(places: &[Place], wanted: Option<&str>, ticket: u64) -> Option<String> {
        choose(places, wanted, Ticket(ticket)).map(|place| place.tool.clone())
    }

    /// How many of 3000 starts each of `places` gets.
    fn drawn(places: &[Place]) -> Vec<usize> {
        let starts: Vec<_> = (0..3000)
            .filter_map(|ticket| chosen(places, None, ticket))
            .collect();
        let of = |place: &Place| starts.iter().filter(|tool| **tool == place.tool).count();
        places.iter().map(of).collect()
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
        assert_eq!(opus.left, 60.0);
        assert_eq!(room(&[], "opus", now()), None);
        assert_eq!(room(&windows[3..], "opus", now()), None);
    }

    #[test]
    fn a_limit_that_has_reset_since_it_was_read_is_free() {
        let windows = [window(WindowKind::FiveHour, 100.0, "2026-12-24T23:59:00Z")];
        assert_eq!(room(&windows, "opus", now()).unwrap().left, 100.0);
    }

    /// AC-027: equal weights are an even draw, and another weight a share.
    #[test]
    fn every_tool_is_drawn_as_often_as_its_weight_says() {
        let even = drawn(&[
            place("claude", 1.0),
            place("codex", 1.0),
            place("grok", 1.0),
        ]);
        assert!(
            even.iter().all(|starts| (900..1100).contains(starts)),
            "{even:?}"
        );
        let uneven = drawn(&[
            place("claude", 2.0),
            place("codex", 1.0),
            place("grok", 0.25),
        ]);
        let shares = [2.0, 1.0, 0.25].map(|weight| weight / 3.25 * 3000.0);
        for (starts, share) in uneven.iter().zip(shares) {
            assert!((*starts as f64 - share).abs() < 100.0, "{uneven:?}");
        }
    }

    /// AC-027 and AC-028: the same start is drawn the same way in any order of
    /// the list, and a tool that is at its limit moves only its own work.
    #[test]
    fn a_tool_that_is_closed_moves_only_the_work_it_would_have_got() {
        let all = [
            place("claude", 1.0),
            place("codex", 1.0),
            place("grok", 1.0),
        ];
        let mut other_order = all.clone();
        other_order.reverse();
        let mut without_codex = all.clone();
        without_codex[1].open = false;
        let mut moved = std::collections::BTreeSet::new();
        for ticket in 0..200 {
            let before = chosen(&all, None, ticket).unwrap();
            assert_eq!(chosen(&other_order, None, ticket).as_ref(), Some(&before));
            let now = chosen(&without_codex, None, ticket).unwrap();
            match before.as_str() {
                "codex" => moved.insert(now),
                _ => {
                    assert_eq!(now, before);
                    continue;
                }
            };
        }
        assert_eq!(moved.len(), 2, "its work goes to both of the others");
        without_codex
            .iter_mut()
            .for_each(|place| place.open = false);
        assert_eq!(chosen(&without_codex, None, 1), None, "the work waits");
    }

    /// AC-028: a tool the Project Manager named wins while it is open.
    #[test]
    fn a_named_tool_wins_over_the_draw_while_it_is_open() {
        let mut places = [place("claude", 1.0), place("codex", 0.25)];
        assert!((0..50)
            .all(|ticket| { chosen(&places, Some("codex"), ticket).as_deref() == Some("codex") }));
        places[1].open = false;
        assert_eq!(chosen(&places, Some("codex"), 1).as_deref(), Some("claude"));
    }

    /// tools-and-accounts AC-059: a key from before the update takes part only
    /// where nothing else is open, unless the Project Manager named its tool.
    #[test]
    fn a_last_resort_is_drawn_only_when_nothing_else_is_open() {
        let mut places = [place("claude", 1.0), place("codex", 1.0)];
        places[1].last_resort = true;
        assert_eq!(drawn(&places), [3000, 0]);
        assert_eq!(chances(&places), [("claude".to_string(), 100)].into());
        assert_eq!(chosen(&places, Some("codex"), 1).as_deref(), Some("codex"));
        places[0].open = false;
        assert_eq!(drawn(&places), [0, 3000]);
        places[0].open = true;
        places[0].last_resort = true;
        assert!(drawn(&places).iter().all(|starts| *starts > 1400));
    }

    #[test]
    fn the_parts_of_a_ticket_do_not_run_together() {
        assert_eq!(Ticket::of(&["7", "1"]), Ticket::of(&["7", "1"]));
        assert_ne!(Ticket::of(&["7", "1"]), Ticket::of(&["71", ""]));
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
}
