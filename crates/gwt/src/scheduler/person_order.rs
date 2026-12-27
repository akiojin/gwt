//! A person put tasks in an order on the screen, and the Project Manager keeps
//! it (pm-agent FR-016). What nobody moved is the Project Manager's to order.
//!
//! A change that would put another task before or behind such a task is not
//! made, nor one that takes it out of the queue. gwt asks the person instead,
//! and the same change goes through once they agreed to it.
use super::*;
use gwt_core::decision_queue::{self as queue, StartAnswer, StartQuestion};
use gwt_core::pm_authorization::OperationScope;

const SCOPE: &str = "issue.monitor.person_order";
const OPTIONS: [&str; 2] = ["Change it", "Keep my order"];

/// What would become of a queued task that a person put where it is: it trades
/// places with another one, or leaves the queue.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PersonOrderChange {
    pub placed: u64,
    /// When the person put it there.
    pub placed_at: String,
    /// The other task. `None` where the placed one leaves the queue.
    pub other: Option<u64>,
    /// Whether the other task would start before it from now on.
    pub other_first: bool,
}

/// What a change to the order meets in the tasks a person has put in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonOrder {
    /// The tasks still in line.
    before: Vec<u64>,
    /// The whole queue, with what has started.
    queue: Vec<u64>,
    /// What waits only under another computer name.
    elsewhere: BTreeSet<u64>,
    placed: BTreeMap<u64, String>,
}

fn whole_queue(prefs: &SchedulerPrefs) -> Vec<u64> {
    prefs
        .terminal_queues
        .get(&crate::process::current_hostname())
        .into_iter()
        .flat_map(|queue| &queue.entries)
        .map(|entry| entry.number)
        .collect()
}

fn queued_anywhere(queues: &BTreeMap<String, SchedulerTerminalQueue>) -> BTreeSet<u64> {
    let entries = queues.values().flat_map(|queue| &queue.entries);
    entries.map(|entry| entry.number).collect()
}

fn queue_of_this_computer(prefs: &SchedulerPrefs) -> Vec<u64> {
    // A task that has started is not in line any more.
    let started = |number: u64| {
        (prefs.launched_issues.iter()).any(|launch| launch.issue_number == number)
            || (prefs.launching_issues.iter()).any(|launch| launch.issue_number == number)
    };
    whole_queue(prefs)
        .into_iter()
        .filter(|number| !started(*number))
        .collect()
}

impl PersonOrder {
    pub fn of(prefs: &SchedulerPrefs) -> Self {
        let queue = whole_queue(prefs);
        let mut elsewhere = queued_anywhere(&prefs.terminal_queues);
        elsewhere.retain(|number| !queue.contains(number));
        Self {
            before: queue_of_this_computer(prefs),
            queue,
            elsewhere,
            placed: prefs.person_placed.clone(),
        }
    }

    /// What the order of `prefs` changes about the tasks a person has put in
    /// order. A new task may join behind them.
    pub fn changed_in(&self, prefs: &SchedulerPrefs) -> Vec<PersonOrderChange> {
        let after = queue_of_this_computer(prefs);
        let place = |order: &[u64], number: u64| order.iter().position(|item| *item == number);
        let still_queued = queued_anywhere(&prefs.terminal_queues);
        let mut changes = Vec::new();
        for (&placed, placed_at) in &self.placed {
            let was = place(&self.before, placed);
            let is = place(&after, placed);
            // It left this line, or the last one under another computer name.
            let left = if was.is_some() {
                is.is_none()
            } else {
                self.elsewhere.contains(&placed) && !still_queued.contains(&placed)
            };
            if left {
                changes.push(PersonOrderChange {
                    placed,
                    placed_at: placed_at.clone(),
                    other: None,
                    other_first: false,
                });
                continue;
            }
            let (Some(was), Some(is)) = (was, is) else {
                continue;
            };
            for (at, &other) in after.iter().enumerate() {
                let was_first = place(&self.before, other).is_some_and(|other| other < was);
                let is_first = at < is;
                if other != placed && was_first != is_first {
                    changes.push(PersonOrderChange {
                        placed,
                        placed_at: placed_at.clone(),
                        other: Some(other),
                        other_first: is_first,
                    });
                }
            }
        }
        changes
    }
}

fn scope(changes: &[PersonOrderChange]) -> OperationScope {
    let mut changes = changes.to_vec();
    changes.sort();
    let read = serde_json::to_string(&changes).expect("numbers and times serialize");
    OperationScope {
        operation: SCOPE.into(),
        params_sha256: format!("{:x}", Sha256::digest(read.as_bytes())),
    }
}

/// The changes a person already agreed to. Read before the settings are
/// locked.
#[derive(Debug, Clone, Default)]
pub struct AgreedOrders(Vec<OperationScope>);

impl AgreedOrders {
    pub fn read(project_root: &Path) -> io::Result<Self> {
        Ok(Self(
            queue::start_answers(project_root, SCOPE)
                .map_err(io::Error::other)?
                .into_iter()
                .filter(|(_, answer)| matches!(answer, StartAnswer::Agreed { .. }))
                .map(|(scope, _)| scope)
                .collect(),
        ))
    }

    /// Whether these changes need no question. An order the person sets again
    /// later asks again.
    pub fn allow(&self, changes: &[PersonOrderChange]) -> bool {
        changes.is_empty() || self.0.contains(&scope(changes))
    }

    /// Make a change to the order, or leave everything as it was and say what
    /// it would have changed about the person's order.
    pub fn keep(
        &self,
        prefs: &mut SchedulerPrefs,
        change: impl FnOnce(&mut SchedulerPrefs) -> io::Result<()>,
    ) -> io::Result<Vec<PersonOrderChange>> {
        let before = prefs.clone();
        let order = PersonOrder::of(prefs);
        change(prefs)?;
        let changes = order.changed_in(prefs);
        if self.allow(&changes) {
            return Ok(Vec::new());
        }
        *prefs = before;
        Ok(changes)
    }
}

/// How a refused change stands, as the Project Manager reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OrderQuestion {
    /// The person has not answered yet.
    Asked { decision_id: String, detail: String },
    /// The person keeps their order, or answered in their own words.
    Kept { answer: String, detail: String },
}

impl OrderQuestion {
    /// The same for a reply that is one text.
    pub fn words(self) -> String {
        match self {
            Self::Asked { detail, .. } => detail,
            Self::Kept { answer, detail } => format!("{detail} They said: {answer}"),
        }
    }
}

/// Ask before tasks that a person put in their place leave the queue. `None`
/// where nobody placed them, or the person agreed.
pub fn ask_before_leaving(
    project_root: &Path,
    leaving: &[u64],
    why: &str,
) -> io::Result<Option<OrderQuestion>> {
    let path = crate::scheduler_prefs_path_for_repo_path(project_root);
    if leaving.is_empty() || !path.exists() {
        return Ok(None);
    }
    let mut prefs = crate::load_scheduler_prefs(&path)?;
    let changes = AgreedOrders::read(project_root)?.keep(&mut prefs, |prefs| {
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        monitor.terminal_queue_remove(leaving, "");
        *prefs = monitor.prefs();
        Ok(())
    })?;
    if changes.is_empty() {
        return Ok(None);
    }
    ask_about_order(project_root, &changes, Some(why)).map(Some)
}

/// Ask the person whether these tasks may trade places or leave the queue.
pub fn ask_about_order(
    project_root: &Path,
    changes: &[PersonOrderChange],
    why: Option<&str>,
) -> io::Result<OrderQuestion> {
    let scope = scope(changes);
    let answer = queue::start_answers(project_root, SCOPE)
        .map_err(io::Error::other)?
        .into_iter()
        .find_map(|(asked, answer)| (asked == scope).then_some(answer));
    if let Some(StartAnswer::Other { text }) = answer {
        return Ok(OrderQuestion::Kept {
            answer: text,
            detail: "The person answered this. Their order stays; do not ask again unless something new speaks for the change.".into(),
        });
    }
    let mut lines = vec!["The Project Manager wants to change this:".to_string()];
    for change in changes {
        let placed = change.placed;
        lines.push(match change.other {
            None => format!("- #{placed}, which you put in its place, would leave the queue"),
            Some(other) => format!(
                "- #{other} would start {} #{placed}, which you put there",
                if change.other_first {
                    "before"
                } else {
                    "after"
                },
            ),
        });
    }
    if let Some(why) = why.map(str::trim).filter(|why| !why.is_empty()) {
        lines.push(format!("\nWhy: {why}"));
    }
    let mut placed = changes
        .iter()
        .map(|change| change.placed)
        .collect::<Vec<_>>();
    placed.dedup();
    let item = queue::register_start_question(
        project_root,
        &StartQuestion {
            scope: &scope,
            issue: (placed.len() == 1).then(|| placed[0]),
            target: "Order of the tasks",
            question: "Change the order you set?",
            materials: &lines.join("\n"),
            options: &OPTIONS,
            reason: "You put these tasks in order on the screen, so the Project Manager does not change that by itself.",
        },
    )
    .map_err(io::Error::other)?;
    Ok(OrderQuestion::Asked {
        decision_id: item.id,
        detail: "A person put these tasks in order on the screen, so nothing was changed. gwt asked them. Send the same request again once they agree.".into(),
    })
}

impl SchedulerState {
    /// A person put this queued task where it is.
    pub(crate) fn mark_person_placed(&mut self, issue_numbers: &[u64], now: &str) {
        self.forget_places_of_what_left();
        let queued = whole_queue(&self.prefs());
        for number in issue_numbers
            .iter()
            .filter(|number| queued.contains(number))
        {
            self.person_placed.insert(*number, now.to_string());
        }
    }

    /// A place a person chose ends where the task leaves the queue. One that
    /// waits under another computer name has not left.
    pub(crate) fn forget_places_of_what_left(&mut self) {
        let queued = queued_anywhere(&self.terminal_queues);
        self.person_placed
            .retain(|number, _| queued.contains(number));
    }

    /// Put the queue back in the order it had, with what joined it at the end.
    pub(crate) fn join_behind(&mut self, order: &PersonOrder) {
        let now = whole_queue(&self.prefs());
        let mut priority = order.queue.clone();
        priority.extend(now.iter().filter(|number| !order.queue.contains(number)));
        let rest: Vec<u64> = self
            .priority_order
            .iter()
            .copied()
            .filter(|number| !priority.contains(number))
            .collect();
        priority.extend(rest);
        self.set_priority_order(priority);
    }

    /// The person moved one task in the list.
    pub fn person_moves_in_queue(&mut self, number: u64, position: usize, now: &str) -> bool {
        let moved = self.terminal_queue_move(number, position, now);
        if moved {
            self.mark_person_placed(&[number], now);
        }
        moved
    }

    /// The person put the queue in this order. The tasks that came forward are
    /// the ones they moved.
    pub fn person_puts_in_order(&mut self, issue_numbers: &[u64], now: &str) {
        let before = queue_of_this_computer(&self.prefs());
        self.set_priority_order(issue_numbers.to_vec());
        let after = queue_of_this_computer(&self.prefs());
        let place = |order: &[u64], number: u64| order.iter().position(|item| *item == number);
        let moved: Vec<u64> = after
            .iter()
            .copied()
            .filter(|number| place(&after, *number) < place(&before, *number))
            .collect();
        self.mark_person_placed(&moved, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::decision_queue::AnsweredBy;
    use gwt_core::test_support::ScopedGwtHome;

    const NOW: &str = "2026-12-27T00:00:00Z";
    const LATER: &str = "2026-12-27T01:00:00Z";

    fn queued(numbers: &[u64]) -> SchedulerState {
        let mut monitor =
            SchedulerState::with_prefs(SchedulerConfig::default(), SchedulerPrefs::default());
        monitor.terminal_queue_push(numbers, "pm", NOW);
        monitor
    }

    fn move_to(prefs: &mut SchedulerPrefs, number: u64, position: usize) {
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        monitor.terminal_queue_move(number, position, NOW);
        *prefs = monitor.prefs();
    }

    /// pm-agent AC-065: what a person put in order stays; the rest is the
    /// Project Manager's to order.
    #[test]
    fn only_a_change_to_what_a_person_placed_is_refused() {
        let nobody = AgreedOrders::default();
        let mut monitor = queued(&[1, 2, 3, 4]);
        let mut prefs = monitor.prefs();
        let free = nobody.keep(&mut prefs, |prefs| {
            move_to(prefs, 4, 0);
            Ok(())
        });
        assert!(free.unwrap().is_empty(), "nobody placed anything");

        assert!(monitor.person_moves_in_queue(3, 0, NOW));
        let mut prefs = monitor.prefs();
        assert_eq!(queue_of_this_computer(&prefs), [3, 1, 2, 4]);
        let saved = prefs.clone();
        let change = |placed, other, other_first| PersonOrderChange {
            placed,
            placed_at: NOW.into(),
            other: Some(other),
            other_first,
        };
        for (number, position, met) in [
            (4, 0, vec![change(3, 4, true)]),
            (3, 1, vec![change(3, 1, true)]),
            (2, 1, vec![]),
        ] {
            let changes = nobody
                .keep(&mut prefs, |prefs| {
                    move_to(prefs, number, position);
                    Ok(())
                })
                .unwrap();
            assert_eq!(changes, met, "#{number} to {position}");
            if !met.is_empty() {
                assert_eq!(prefs, saved, "nothing was changed");
            }
        }
        assert_eq!(queue_of_this_computer(&prefs), [3, 2, 1, 4]);

        // A new task may join behind it, not before it.
        for (position, refused) in [(9, false), (0, true)] {
            let changes = nobody
                .keep(&mut prefs.clone(), |prefs| {
                    let mut monitor =
                        SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
                    monitor.terminal_queue_push(&[9], "pm", NOW);
                    monitor.terminal_queue_move(9, position, NOW);
                    *prefs = monitor.prefs();
                    Ok(())
                })
                .unwrap();
            assert_eq!(!changes.is_empty(), refused, "{position}");
        }

        // One that has started is not in line any more.
        prefs.launched_issues = vec![SchedulerLaunchedIssue {
            issue_number: 3,
            window_id: "tab-1::agent-3".into(),
        }];
        let changes = nobody.keep(&mut prefs, |prefs| {
            move_to(prefs, 4, 0);
            Ok(())
        });
        assert!(changes.unwrap().is_empty());
    }

    /// Taking such a task out asks too. Once it left the queue, its mark is
    /// gone: joining again is a new place that nobody chose.
    #[test]
    fn a_placed_task_leaves_the_queue_only_after_a_yes() {
        let mut monitor = queued(&[1, 2, 3]);
        monitor.person_moves_in_queue(3, 0, NOW);
        let leave = |number: u64| {
            move |prefs: &mut SchedulerPrefs| {
                let mut monitor =
                    SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
                monitor.terminal_queue_remove(&[number], NOW);
                *prefs = monitor.prefs();
                Ok(())
            }
        };
        let nobody = AgreedOrders::default();
        let mut prefs = monitor.prefs();
        assert!(nobody.keep(&mut prefs, leave(2)).unwrap().is_empty());
        let changes = nobody.keep(&mut prefs, leave(3)).unwrap();
        assert_eq!(
            changes,
            [PersonOrderChange {
                placed: 3,
                placed_at: NOW.into(),
                other: None,
                other_first: false,
            }]
        );
        assert_eq!(queue_of_this_computer(&prefs), [3, 1]);

        let agreed = AgreedOrders(vec![scope(&changes)]);
        assert!(agreed.keep(&mut prefs, leave(3)).unwrap().is_empty());
        assert!(prefs.person_placed.is_empty());
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        monitor.terminal_queue_push(&[3], "pm", LATER);
        assert_eq!(queue_of_this_computer(&monitor.prefs()), [1, 3]);
        assert!(monitor.prefs().person_placed.is_empty());

        // It left without anyone taking it out, and is queued again.
        monitor.person_moves_in_queue(3, 0, LATER);
        for queue in monitor.terminal_queues.values_mut() {
            queue.entries.retain(|entry| entry.number != 3);
        }
        monitor.terminal_queue_push(&[3], "pm", LATER);
        assert!(monitor.prefs().person_placed.is_empty());
    }

    /// A computer that was renamed left its queue under the old name. What a
    /// person placed there is still theirs.
    #[test]
    fn a_placed_task_under_another_computer_name_keeps_its_place() {
        let mut monitor = queued(&[3]);
        monitor.person_moves_in_queue(3, 0, NOW);
        let old = std::mem::take(&mut monitor.terminal_queues);
        monitor.terminal_queues = old
            .into_values()
            .map(|queue| ("old-name".to_string(), queue))
            .collect();
        monitor.terminal_queue_push(&[1], "pm", NOW);
        monitor.terminal_queue_remove(&[3], NOW);
        monitor.person_moves_in_queue(1, 0, NOW);
        let mut prefs = monitor.prefs();
        assert!(prefs.person_placed.contains_key(&3));

        let mut asks = |change: fn(&mut SchedulerState)| {
            let changes = AgreedOrders::default().keep(&mut prefs, |prefs| {
                let mut monitor =
                    SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
                change(&mut monitor);
                *prefs = monitor.prefs();
                Ok(())
            });
            let changes = changes.unwrap().into_iter();
            changes.map(|change| change.placed).collect::<Vec<_>>()
        };
        let all = |monitor: &mut SchedulerState| {
            monitor.terminal_queue_remove_all_terminals(&[3], NOW);
        };
        assert_eq!(asks(all), [3]);
        // It waits under both names: leaving this line asks too.
        assert!(asks(|monitor| monitor.terminal_queue_push(&[3], "pm", NOW)).is_empty());
        assert_eq!(
            asks(|monitor| monitor.terminal_queue_remove(&[3], NOW)),
            [3]
        );
    }

    /// A new order of the whole list marks the tasks that came forward.
    #[test]
    fn moving_several_tasks_to_the_front_places_only_those() {
        let mut monitor = queued(&[1, 2, 3, 4]);
        monitor.person_puts_in_order(&[2, 4, 1, 3], NOW);
        let placed: Vec<_> = monitor.prefs().person_placed.into_keys().collect();
        assert_eq!(placed, [2, 4]);
        // It is kept over a restart, and gone once the task left the queue.
        let prefs: SchedulerPrefs =
            serde_json::from_str(&serde_json::to_string(&monitor.prefs()).unwrap()).unwrap();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        monitor.terminal_queue_remove(&[4], LATER);
        monitor.person_moves_in_queue(3, 0, LATER);
        let placed: Vec<_> = monitor.prefs().person_placed.into_keys().collect();
        assert_eq!(placed, [2, 3]);
    }

    /// Only the person's own yes lets exactly that change through, and an
    /// order they set later asks again.
    #[test]
    fn the_person_is_asked_and_their_answer_decides() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path().join("home"));
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();

        let mut monitor = queued(&[1, 2, 3]);
        monitor.person_moves_in_queue(3, 0, NOW);
        let met = |monitor: &SchedulerState, agreed: &AgreedOrders| {
            agreed
                .keep(&mut monitor.prefs(), |prefs| {
                    move_to(prefs, 2, 0);
                    Ok(())
                })
                .unwrap()
        };
        let read = || AgreedOrders::read(&root).unwrap();
        let changes = met(&monitor, &read());
        let ask = |changes: &[PersonOrderChange]| {
            ask_about_order(&root, changes, Some("It fixes the build.")).unwrap()
        };
        let asked = |question: OrderQuestion| match question {
            OrderQuestion::Asked { decision_id, .. } => decision_id,
            kept => panic!("{kept:?}"),
        };
        let first = asked(ask(&changes));
        assert_eq!(asked(ask(&changes)), first, "asked once");
        let card = queue::list(&root, None, false).unwrap().remove(0);
        assert_eq!(card.issue, Some(3));
        assert!(
            card.materials.contains("#2 would start before #3")
                && card.materials.contains("It fixes the build."),
            "{}",
            card.materials
        );
        queue::answer(&root, &first, OPTIONS[0], AnsweredBy::Pm).unwrap();
        assert_eq!(met(&monitor, &read()), changes, "not for the person");

        let second = asked(ask(&changes));
        queue::answer(&root, &second, OPTIONS[0], AnsweredBy::User).unwrap();
        assert!(met(&monitor, &read()).is_empty(), "they agreed");

        monitor.person_moves_in_queue(3, 0, LATER);
        let changes = met(&monitor, &read());
        assert!(!changes.is_empty(), "they set it again");
        let third = asked(ask(&changes));
        queue::answer(&root, &third, OPTIONS[1], AnsweredBy::User).unwrap();
        assert!(!met(&monitor, &read()).is_empty());
        assert!(matches!(
            ask(&changes),
            OrderQuestion::Kept { answer, .. } if answer == OPTIONS[1]
        ));
    }
}
