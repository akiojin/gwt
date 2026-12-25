//! Acceptance tests for the spec `project-lanes`. Time is never waited
//! for: `Host::check_at` looks at the lanes as if it were later. A broken lane
//! shows up as a test that does not end.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gwt_lanes::{
    Decider, Event, Host, Keeper, Lane, LaneStatus, NoErrand, Note, Notice, OpenError, Outbox,
    Outcome, Phase, Refused, Reply, Settings, What,
};

/// A limit for calls that take one. Only a broken lane reaches it.
const SOON: Duration = Duration::from_secs(20);

/// A project whose records are a list of numbers.
type Records = Arc<Mutex<Vec<u32>>>;

enum Order {
    /// Saves the number and answers with all of them once that is done.
    Add(u32),
    Read,
    Seen,
    /// Waits in the decision thread, which real decisions must never do.
    HoldDecision(Receiver<()>),
    /// Waits in the storage thread, then saves the number.
    HoldStorage(Receiver<()>, u32),
    PanicInDecision,
    PanicInStorage,
    Later(Duration, State),
}

#[derive(Clone, Debug, PartialEq)]
struct State {
    of: &'static str,
    value: u32,
}

impl Notice for State {
    type Key = &'static str;
    fn key(&self) -> &'static str {
        self.of
    }
}

enum Job {
    Save(u32),
    Hold(Receiver<()>, u32),
    Panic,
}

struct Ledger {
    numbers: Vec<u32>,
    seen: Vec<State>,
    waiting: Vec<Reply<Vec<u32>>>,
}

impl Decider for Ledger {
    type Order = Order;
    type Answer = Vec<u32>;
    type Notice = State;
    type Job = Job;
    type Done = u32;
    type Errand = NoErrand;

    fn decide(&mut self, event: Event<Self>, out: &mut Outbox<Self>) {
        match event {
            Event::Started { .. } | Event::Back(..) | Event::Stopping => {}
            Event::Notice(state) => self.seen.push(state),
            Event::Done(number) => {
                self.numbers.push(number);
                if !self.waiting.is_empty() {
                    self.waiting.remove(0).answer(self.numbers.clone());
                }
            }
            Event::Order(order, reply) => match order {
                Order::Add(number) => {
                    out.job(Job::Save(number));
                    self.waiting.push(reply);
                }
                Order::Read => reply.answer(self.numbers.clone()),
                Order::Seen => reply.answer(self.seen.iter().map(|state| state.value).collect()),
                Order::HoldDecision(release) => {
                    let _ = release.recv();
                    out.job(Job::Save(666));
                    reply.answer(vec![666]);
                }
                Order::HoldStorage(release, number) => {
                    out.job(Job::Hold(release, number));
                    self.waiting.push(reply);
                }
                Order::PanicInDecision => panic!("bad decision"),
                Order::PanicInStorage => {
                    out.job(Job::Panic);
                    self.waiting.push(reply);
                }
                Order::Later(delay, state) => {
                    out.notify_after(delay, state);
                    reply.answer(Vec::new());
                }
            },
        }
    }
}

struct Shelf {
    records: Records,
    unreadable: Arc<Mutex<Option<String>>>,
}

impl Keeper for Shelf {
    type Decider = Ledger;

    fn load(&mut self) -> Result<Ledger, String> {
        if let Some(reason) = self.unreadable.lock().unwrap().clone() {
            return Err(reason);
        }
        Ok(Ledger {
            numbers: self.records.lock().unwrap().clone(),
            seen: Vec::new(),
            waiting: Vec::new(),
        })
    }

    fn run(&mut self, job: Job) -> u32 {
        let number = match job {
            Job::Save(number) => number,
            Job::Hold(release, number) => {
                let _ = release.recv();
                number
            }
            Job::Panic => panic!("bad disk"),
        };
        self.records.lock().unwrap().push(number);
        number
    }
}

struct Bench {
    host: Host,
    notes: Receiver<Note>,
}

impl Bench {
    fn new(settings: Settings) -> Self {
        let (sender, notes) = channel();
        let sender = Mutex::new(sender);
        let host = Host::new(settings, move |note| {
            let _ = sender.lock().unwrap().send(note);
        })
        .unwrap();
        Self { host, notes }
    }

    fn open(&self, name: &str) -> (Lane<Ledger>, Records) {
        let records = Records::default();
        let lane = self
            .host
            .open(
                name,
                Shelf {
                    records: Arc::clone(&records),
                    unreadable: Arc::default(),
                },
            )
            .unwrap();
        quiet(&lane);
        (lane, records)
    }

    /// Looks at the lanes as if `after` had passed.
    fn pass(&self, after: Duration) -> Option<Instant> {
        // test-hygiene: allow-wall-clock-deadline names a later moment, waits for nothing
        self.host.check_at(Instant::now() + after)
    }

    fn note(&self) -> What {
        self.notes.recv().expect("a note").what
    }
}

type Heard = Receiver<Outcome<Vec<u32>>>;

fn send(lane: &Lane<Ledger>, order: Order) -> Heard {
    let (sender, receiver) = channel();
    lane.ask(order, move |outcome| {
        let _ = sender.send(outcome);
    })
    .unwrap_or_else(|_| panic!("the lane refused an order"));
    receiver
}

fn hear(heard: &Heard) -> Outcome<Vec<u32>> {
    heard.recv().expect("an outcome")
}

fn answer(lane: &Lane<Ledger>, order: Order) -> Vec<u32> {
    match hear(&send(lane, order)) {
        Outcome::Answered(numbers) => numbers,
        other => panic!("expected an answer, got {other:?}"),
    }
}

/// Returns once the decision thread waits for the next event. An answer can
/// arrive while its decision is still returning, and looking at the lane as if
/// it were later would then take that decision for a stuck one.
fn quiet(lane: &Lane<Ledger>) {
    until(lane, |status| {
        status.phase != Phase::Loading && !status.deciding && status.orders_waiting == 0
    });
}

fn until(lane: &Lane<Ledger>, reached: impl Fn(LaneStatus) -> bool) {
    while !reached(lane.status()) {
        std::thread::yield_now();
    }
}

/// Makes the decision thread stand still, and returns once it does.
fn hold_decision(lane: &Lane<Ledger>) -> (Sender<()>, Heard) {
    let (release, held) = channel();
    let heard = send(lane, Order::HoldDecision(held));
    until(lane, |status| status.deciding && status.orders_waiting == 0);
    (release, heard)
}

/// Makes the storage thread stand still, and returns once it does.
fn hold_storage(lane: &Lane<Ledger>, number: u32) -> (Sender<()>, Heard) {
    let (release, held) = channel();
    let heard = send(lane, Order::HoldStorage(held, number));
    quiet(lane);
    until(lane, |status| status.storing && status.jobs_waiting == 0);
    (release, heard)
}

const SLOW: Duration = Duration::from_secs(6);
const STUCK: Duration = Duration::from_secs(31);

#[test]
fn an_order_is_answered_after_its_save_and_in_order() {
    let bench = Bench::new(Settings::default());
    let (lane, records) = bench.open("a");
    let heard: Vec<_> = (1..=50).map(|n| send(&lane, Order::Add(n))).collect();
    for (n, heard) in (1..=50).zip(&heard) {
        assert_eq!(hear(heard), Outcome::Answered((1..=n).collect()));
    }
    assert_eq!(*records.lock().unwrap(), (1..=50).collect::<Vec<_>>());
}

#[test]
fn a_stuck_lane_does_not_stop_others_and_starts_over_from_its_records() {
    let bench = Bench::new(Settings::default());
    let (stuck, records) = bench.open("stuck");
    let (other, _) = bench.open("other");
    assert_eq!(answer(&stuck, Order::Add(1)), [1]);

    let (release, held) = hold_decision(&stuck);
    let waiting = send(&stuck, Order::Add(2));
    stuck.notify(State {
        of: "screen",
        value: 7,
    });

    bench.pass(SLOW);
    assert_eq!(bench.note(), What::DecisionSlow);
    assert_eq!(answer(&other, Order::Add(9)), [9]);
    quiet(&other);

    bench.pass(STUCK);
    assert_eq!(bench.note(), What::DecisionReplaced);
    // The one being looked at is uncertain, the waiting ones are carried over.
    assert_eq!(hear(&held), Outcome::Unknown);
    assert_eq!(hear(&waiting), Outcome::Answered(vec![1, 2]));
    assert_eq!(answer(&stuck, Order::Seen), [7]);
    assert_eq!(stuck.status().generation, 2);

    // The old thread wakes up. Its save and its answer no longer count.
    drop(release);
    assert_eq!(answer(&stuck, Order::Add(3)), [1, 2, 3]);
    assert_eq!(*records.lock().unwrap(), [1, 2, 3]);
    assert!(held.try_recv().is_err());
}

#[test]
fn stalled_storage_never_gets_a_second_writer() {
    let bench = Bench::new(Settings::default());
    let (lane, records) = bench.open("a");
    let (release, held) = hold_storage(&lane, 1);

    bench.pass(SLOW);
    assert_eq!(bench.note(), What::StorageSlow);
    bench.pass(STUCK);
    assert_eq!(bench.note(), What::StorageStalled);
    assert_eq!(lane.status().generation, 1);
    assert!(matches!(
        lane.ask(Order::Read, |_| {}),
        Err(Refused::StorageStalled(_))
    ));

    // The same name cannot be opened while the old writer may still write.
    lane.stop();
    assert!(!lane.wait_stopped(Duration::from_millis(100)));
    let again = bench.host.open(
        "a",
        Shelf {
            records: Arc::clone(&records),
            unreadable: Arc::default(),
        },
    );
    assert!(matches!(again, Err(OpenError::AlreadyOpen)));

    drop(release);
    assert_eq!(hear(&held), Outcome::Answered(vec![1]));
    assert!(lane.wait_stopped(SOON));
    assert_eq!(bench.note(), What::StorageRecovered);
    assert!(bench
        .host
        .open(
            "a",
            Shelf {
                records,
                unreadable: Arc::default(),
            },
        )
        .is_ok());
}

#[test]
fn a_new_generation_reads_the_records_after_the_old_writer_finished() {
    let bench = Bench::new(Settings::default());
    let (lane, records) = bench.open("a");
    let (finish_write, written) = hold_storage(&lane, 1);
    let unstarted = send(&lane, Order::Add(2));
    let (_release, held) = hold_decision(&lane);

    bench.pass(STUCK);
    assert_eq!(bench.note(), What::StorageStalled);
    assert_eq!(bench.note(), What::DecisionReplaced);
    for heard in [&written, &unstarted, &held] {
        assert_eq!(hear(heard), Outcome::Unknown);
    }
    assert_eq!(lane.status().phase, Phase::Loading);

    drop(finish_write);
    assert_eq!(bench.note(), What::StorageRecovered);
    // The write that had begun counts, the one that had not is void.
    assert_eq!(answer(&lane, Order::Add(3)), [1, 3]);
    assert_eq!(*records.lock().unwrap(), [1, 3]);
}

#[test]
fn storage_that_recovers_serves_again() {
    let bench = Bench::new(Settings::default());
    let (lane, _) = bench.open("a");
    let (release, held) = hold_storage(&lane, 1);
    bench.pass(STUCK);
    assert_eq!(bench.note(), What::StorageStalled);
    drop(release);
    assert_eq!(hear(&held), Outcome::Answered(vec![1]));
    assert_eq!(bench.note(), What::StorageRecovered);
    assert_eq!(answer(&lane, Order::Add(2)), [1, 2]);
}

#[test]
fn a_panic_costs_one_order_and_a_second_one_halts_the_lane() {
    let bench = Bench::new(Settings::default());
    let (lane, records) = bench.open("a");
    let (other, _) = bench.open("b");
    answer(&lane, Order::Add(1));

    let broken = send(&lane, Order::PanicInDecision);
    assert_eq!(hear(&broken), Outcome::Unknown);
    assert_eq!(bench.note(), What::Panicked("bad decision".into()));
    assert_eq!(answer(&lane, Order::Add(2)), [1, 2]);

    let broken = send(&lane, Order::PanicInStorage);
    assert_eq!(hear(&broken), Outcome::Unknown);
    assert_eq!(bench.note(), What::Panicked("bad disk".into()));
    assert!(matches!(bench.note(), What::Halted(_)));
    assert!(matches!(lane.status().phase, Phase::Halted(_)));
    assert!(matches!(
        lane.ask(Order::Read, |_| {}),
        Err(Refused::Halted(_, _))
    ));
    assert_eq!(answer(&other, Order::Add(5)), [5]);

    assert!(lane.resume());
    assert!(!lane.resume());
    assert_eq!(answer(&lane, Order::Add(3)), [1, 2, 3]);
    assert_eq!(*records.lock().unwrap(), [1, 2, 3]);
}

#[test]
fn unreadable_records_halt_the_lane_with_the_reason() {
    let bench = Bench::new(Settings::default());
    let unreadable = Arc::new(Mutex::new(Some("written by a newer version".to_owned())));
    let lane = bench
        .host
        .open(
            "a",
            Shelf {
                records: Records::default(),
                unreadable: Arc::clone(&unreadable),
            },
        )
        .unwrap();
    assert_eq!(
        bench.note(),
        What::Halted("written by a newer version".into())
    );
    *unreadable.lock().unwrap() = None;
    assert!(lane.resume());
    assert_eq!(answer(&lane, Order::Add(1)), [1]);
}

#[test]
fn halting_tells_waiting_orders_that_nobody_looked_at_them() {
    let bench = Bench::new(Settings {
        faults_to_halt: 1,
        ..Settings::default()
    });
    let (lane, _) = bench.open("a");
    let (_release, held) = hold_decision(&lane);
    let waiting = send(&lane, Order::Add(1));
    bench.pass(STUCK);
    assert_eq!(hear(&held), Outcome::Unknown);
    assert_eq!(hear(&waiting), Outcome::NotTaken);
}

#[test]
fn a_full_lane_gives_the_order_back() {
    let bench = Bench::new(Settings {
        orders_waiting: 2,
        ..Settings::default()
    });
    let (lane, _) = bench.open("a");
    let (release, _held) = hold_decision(&lane);
    let first = send(&lane, Order::Read);
    let second = send(&lane, Order::Read);
    assert!(matches!(
        lane.ask(Order::Add(8), |_| {}),
        Err(Refused::Busy(Order::Add(8)))
    ));
    drop(release);
    assert!(matches!(hear(&first), Outcome::Answered(_)));
    assert!(matches!(hear(&second), Outcome::Answered(_)));
}

#[test]
fn slow_storage_makes_the_lane_busy_too() {
    let bench = Bench::new(Settings {
        jobs_waiting: 2,
        ..Settings::default()
    });
    let (lane, _) = bench.open("a");
    let (release, _held) = hold_storage(&lane, 1);
    let saved = [send(&lane, Order::Add(2)), send(&lane, Order::Add(3))];
    until(&lane, |status| status.jobs_waiting == 2);
    assert!(matches!(
        lane.ask(Order::Add(4), |_| {}),
        Err(Refused::Busy(_))
    ));
    drop(release);
    assert_eq!(hear(&saved[1]), Outcome::Answered(vec![1, 2, 3]));
}

#[test]
fn only_the_latest_state_is_delivered() {
    let bench = Bench::new(Settings::default());
    let (lane, _) = bench.open("a");
    let (release, _held) = hold_decision(&lane);
    for value in 1..=1000 {
        lane.notify(State { of: "load", value });
    }
    lane.notify(State {
        of: "quota",
        value: 5,
    });
    drop(release);
    assert_eq!(answer(&lane, Order::Seen), [1000, 5]);
}

#[test]
fn a_timer_delivers_once_and_a_newer_one_replaces_it() {
    let bench = Bench::new(Settings::default());
    let (lane, _) = bench.open("a");
    let hour = Duration::from_secs(3600);
    let retry = |value| State { of: "retry", value };
    answer(&lane, Order::Later(hour, retry(1)));
    answer(&lane, Order::Later(hour * 2, retry(2)));
    quiet(&lane);

    bench.pass(hour + SLOW);
    assert_eq!(answer(&lane, Order::Seen), Vec::<u32>::new());
    quiet(&lane);
    assert_eq!(bench.pass(hour * 2 + SLOW), None);
    assert_eq!(answer(&lane, Order::Seen), [2]);
    quiet(&lane);
    bench.pass(hour * 5);
    assert_eq!(answer(&lane, Order::Seen), [2]);
}

#[test]
fn a_due_timer_wakes_the_watch_by_itself() {
    // Nothing but the timer gives the watch a reason to look.
    let bench = Bench::new(Settings {
        slow_after: Duration::from_secs(3600),
        ..Settings::default()
    });
    let (lane, _) = bench.open("a");
    let state = State {
        of: "retry",
        value: 4,
    };
    answer(&lane, Order::Later(Duration::ZERO, state));
    while answer(&lane, Order::Seen) != [4] {
        std::thread::yield_now();
    }
}

#[test]
fn idle_lanes_ask_for_no_wake_up() {
    let bench = Bench::new(Settings::default());
    let lanes: Vec<_> = (0..28).map(|n| bench.open(&format!("p{n}")).0).collect();
    for lane in &lanes {
        answer(lane, Order::Add(1));
    }
    // An answer can arrive while its decision is still returning.
    while bench.pass(Duration::ZERO).is_some() {
        std::thread::yield_now();
    }
}

#[test]
fn stopping_finishes_what_was_accepted() {
    let bench = Bench::new(Settings::default());
    let (a, records) = bench.open("a");
    let (b, _) = bench.open("b");
    let heard: Vec<_> = (1..=20).map(|n| send(&a, Order::Add(n))).collect();
    assert_eq!(bench.host.stop_all(SOON), Vec::new());
    for heard in &heard {
        assert!(matches!(hear(heard), Outcome::Answered(_)));
    }
    assert_eq!(records.lock().unwrap().len(), 20);
    assert!(matches!(
        a.ask(Order::Read, |_| {}),
        Err(Refused::Stopped(_))
    ));
    b.notify(State { of: "x", value: 1 });
    assert_eq!(b.status().phase, Phase::Stopped);
}

#[test]
fn stopping_reports_the_lane_that_does_not_close() {
    let bench = Bench::new(Settings::default());
    let (stuck, _) = bench.open("stuck");
    let (halted, _) = bench.open("fine");
    answer(&halted, Order::Read);
    let (release, held) = hold_decision(&stuck);
    stuck.stop();
    let left = bench.host.stop_all(Duration::from_millis(200));
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].lane, "stuck");
    // Once the watch gives the thread up, nothing can write and it closes.
    bench.pass(STUCK);
    assert!(stuck.wait_stopped(SOON));
    assert_eq!(hear(&held), Outcome::Unknown);
    drop(release);
}

#[test]
fn a_halted_lane_can_be_stopped() {
    let bench = Bench::new(Settings {
        faults_to_halt: 1,
        ..Settings::default()
    });
    let (lane, _) = bench.open("a");
    hear(&send(&lane, Order::PanicInDecision));
    assert!(matches!(bench.note(), What::Panicked(_)));
    assert!(matches!(bench.note(), What::Halted(_)));
    lane.stop();
    assert!(lane.wait_stopped(SOON));
    assert!(!lane.resume());
}

#[test]
fn threads_that_cannot_be_ended_call_for_a_restart_once() {
    let bench = Bench::new(Settings {
        faults_to_halt: 1,
        ..Settings::default()
    });
    let mut releases = Vec::new();
    let lanes: Vec<_> = (0..4).map(|n| bench.open(&format!("p{n}")).0).collect();
    for lane in &lanes {
        releases.push(hold_decision(lane));
    }
    bench.pass(STUCK);
    let notes: Vec<_> = (0..9).map(|_| bench.note()).collect();
    let restarts = notes.iter().filter(|what| **what == What::RestartHost);
    assert_eq!(restarts.count(), 1);
    let given_up = notes
        .iter()
        .filter(|what| **what == What::DecisionReplaced)
        .count();
    assert_eq!(given_up, 4);
}

#[test]
fn one_lane_can_order_from_another_without_waiting() {
    let bench = Bench::new(Settings::default());
    let (from, _) = bench.open("overall");
    let (to, _) = bench.open("project");
    let back = from.clone();
    to.ask(Order::Add(3), move |outcome| {
        let value = match outcome {
            Outcome::Answered(numbers) => numbers.len() as u32,
            _ => 0,
        };
        back.notify(State { of: "reply", value });
    })
    .unwrap_or_else(|_| panic!("refused"));
    while answer(&from, Order::Seen) != [1] {
        std::thread::yield_now();
    }
}

#[test]
fn waiting_for_an_outcome_has_a_limit() {
    let bench = Bench::new(Settings::default());
    let (lane, _) = bench.open("a");
    let outcome = lane.ask_and_wait(Order::Add(1), SOON);
    assert!(matches!(outcome, Ok(Some(Outcome::Answered(_)))));
    let (release, held) = channel();
    let outcome = lane.ask_and_wait(Order::HoldDecision(held), Duration::from_millis(100));
    assert!(matches!(outcome, Ok(None)));
    drop(release);
}
