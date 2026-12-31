//! Acceptance tests for the errands of the spec `project-lanes`. As in
//! `lanes_test.rs`, no test waits for time to pass.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gwt_lanes::{
    Backoff, Decider, End, Errand, Event, Host, Keeper, Lane, LaneStatus, Note, Notice, Outbox,
    Phase, Settings, What,
};

const SOON: Duration = Duration::from_secs(20);
const LIMIT: Duration = Duration::from_secs(60);
const OVERDUE: Duration = Duration::from_secs(66);
const STUCK: Duration = Duration::from_secs(31);

/// What reached the decisions about errands.
#[derive(Debug, PartialEq)]
enum Heard {
    StillOut(Vec<u32>),
    Back(u32, End<u32>),
}

struct Trip {
    tag: u32,
    limit: Duration,
    /// Tells the test that the errand runs, and until when it may.
    begun: Sender<(u32, Instant)>,
    /// Ends once the test drops the other side.
    hold: Receiver<()>,
    panics: bool,
}

impl Errand for Trip {
    type Tag = u32;
    type Report = u32;

    fn tag(&self) -> u32 {
        self.tag
    }

    fn limit(&self) -> Duration {
        self.limit
    }

    fn run(self, until: Instant) -> u32 {
        let _ = self.begun.send((self.tag, until));
        let _ = self.hold.recv();
        assert!(!self.panics, "bad errand");
        self.tag * 10
    }
}

enum Order {
    Go(Vec<Trip>),
    /// Asks for this one when the lane closes.
    GoWhenStopping(Trip),
    Hold(Receiver<()>),
    Ping,
}

struct Never;

impl Notice for Never {
    type Key = ();
    fn key(&self) {}
}

struct Dispatcher {
    heard: Sender<Heard>,
    last: Option<Trip>,
}

impl Decider for Dispatcher {
    type Order = Order;
    type Answer = ();
    type Notice = Never;
    type Job = ();
    type Done = ();
    type Errand = Trip;

    fn decide(&mut self, event: Event<Self>, out: &mut Outbox<Self>) {
        match event {
            Event::Started { still_out } => {
                let _ = self.heard.send(Heard::StillOut(still_out));
            }
            Event::Back(tag, end) => {
                let _ = self.heard.send(Heard::Back(tag, end));
            }
            Event::Order(order, reply) => {
                match order {
                    Order::Go(trips) => trips.into_iter().for_each(|trip| out.errand(trip)),
                    Order::GoWhenStopping(trip) => self.last = Some(trip),
                    Order::Hold(release) => {
                        let _ = release.recv();
                    }
                    Order::Ping => {}
                }
                reply.answer(());
            }
            Event::Stopping => {
                if let Some(trip) = self.last.take() {
                    out.errand(trip);
                }
            }
            Event::Notice(Never) | Event::Done(()) => {}
        }
    }
}

struct Shelf(Sender<Heard>);

impl Keeper for Shelf {
    type Decider = Dispatcher;

    fn load(&mut self) -> Result<Dispatcher, String> {
        Ok(Dispatcher {
            heard: self.0.clone(),
            last: None,
        })
    }

    fn run(&mut self, (): ()) {}
}

struct Bench {
    host: Host,
    notes: Receiver<Note>,
    begun: Receiver<(u32, Instant)>,
    begin: Sender<(u32, Instant)>,
}

struct Project {
    lane: Lane<Dispatcher>,
    heard: Receiver<Heard>,
}

impl Bench {
    fn new(settings: Settings) -> Self {
        let (sender, notes) = channel();
        let sender = Mutex::new(sender);
        let host = Host::new(settings, move |note| {
            let _ = sender.lock().unwrap().send(note);
        })
        .unwrap();
        let (begin, begun) = channel();
        Self {
            host,
            notes,
            begun,
            begin,
        }
    }

    fn open(&self, name: &str) -> Project {
        let (sender, heard) = channel();
        let lane = self.host.open(name, Shelf(sender)).unwrap();
        let project = Project { lane, heard };
        assert_eq!(project.hear(), Heard::StillOut(Vec::new()));
        project.quiet();
        project
    }

    fn trip(&self, tag: u32) -> (Trip, Sender<()>) {
        let (release, hold) = channel();
        let trip = Trip {
            tag,
            limit: LIMIT,
            begun: self.begin.clone(),
            hold,
            panics: false,
        };
        (trip, release)
    }

    /// Sends out errands with these tags. Each ends when its sender is dropped.
    fn send(&self, project: &Project, tags: &[u32]) -> Vec<Sender<()>> {
        let (trips, releases) = tags.iter().map(|tag| self.trip(*tag)).unzip();
        project.order(Order::Go(trips));
        releases
    }

    fn next_begun(&self) -> u32 {
        self.begun.recv().unwrap().0
    }

    fn pass(&self, after: Duration) -> Option<Instant> {
        // test-hygiene: allow-wall-clock-deadline names a later moment, waits for nothing
        self.host.check_at(Instant::now() + after)
    }

    fn note(&self) -> What {
        self.notes.recv().unwrap().what
    }
}

impl Project {
    fn order(&self, order: Order) {
        self.lane
            .ask(order, |_| {})
            .unwrap_or_else(|_| panic!("the lane refused an order"));
    }

    fn hear(&self) -> Heard {
        self.heard.recv().unwrap()
    }

    fn until(&self, reached: impl Fn(&LaneStatus) -> bool) {
        while !reached(&self.lane.status()) {
            std::thread::yield_now();
        }
    }

    fn quiet(&self) {
        self.until(|status| {
            status.phase != Phase::Loading && !status.deciding && status.orders_waiting == 0
        });
    }
}

fn back(tag: u32) -> Heard {
    Heard::Back(tag, End::Report(tag * 10))
}

#[test]
fn a_lane_serves_on_while_an_errand_is_out() {
    let bench = Bench::new(Settings::default());
    let project = bench.open("a");
    let out = bench.send(&project, &[1]);
    assert_eq!(bench.next_begun(), 1);
    let served = project.lane.ask_and_wait(Order::Ping, SOON);
    assert!(matches!(served, Ok(Some(_))));
    assert_eq!(project.lane.status().errands_out, 1);
    drop(out);
    assert_eq!(project.hear(), back(1));
    assert_eq!(project.lane.status().errands_out, 0);
}

#[test]
fn a_lane_never_has_more_than_its_share_out() {
    let bench = Bench::new(Settings::default());
    let project = bench.open("a");
    let mut out = bench.send(&project, &[1, 2, 3]);
    let mut first = [bench.next_begun(), bench.next_begun()];
    first.sort_unstable();
    assert_eq!(first, [1, 2]);
    project.quiet();
    let status = project.lane.status();
    assert_eq!((status.errands_out, status.errands_waiting), (2, 1));
    drop(out.remove(0));
    assert_eq!(project.hear(), back(1));
    assert_eq!(bench.next_begun(), 3);
}

#[test]
fn a_busy_lane_does_not_keep_others_from_their_turn() {
    let bench = Bench::new(Settings {
        errands_at_once: 1,
        ..Settings::default()
    });
    let busy = bench.open("a");
    let other = bench.open("b");
    let mut out = bench.send(&busy, &[1, 2, 3]);
    assert_eq!(bench.next_begun(), 1);
    let others = bench.send(&other, &[7]);
    other.quiet();
    assert_eq!(other.lane.status().errands_waiting, 1);
    drop(out.remove(0));
    assert_eq!(bench.next_begun(), 7);
    drop(others);
    assert_eq!(bench.next_begun(), 2);
    drop(out);
    assert_eq!(bench.next_begun(), 3);
    assert_eq!(other.hear(), back(7));
}

#[test]
fn an_overdue_errand_is_given_up_and_its_place_goes_on() {
    let bench = Bench::new(Settings {
        errands_at_once: 1,
        ..Settings::default()
    });
    let project = bench.open("a");
    let mut out = bench.send(&project, &[1, 2]);
    assert_eq!(bench.next_begun(), 1);
    project.quiet();
    assert!(bench.pass(LIMIT).is_some(), "it still has its grace");
    assert_eq!(project.lane.status().errands_out, 1);

    bench.pass(OVERDUE);
    assert_eq!(bench.note(), What::ErrandLost);
    assert_eq!(project.hear(), Heard::Back(1, End::Lost));
    assert_eq!(bench.next_begun(), 2);

    // The first one comes back after all. Nobody hears it twice.
    drop(out.remove(0));
    drop(out);
    assert_eq!(project.hear(), back(2));
    project.lane.stop();
    assert!(project.lane.wait_stopped(SOON));
    assert!(project.heard.try_recv().is_err());
}

#[test]
fn an_overdue_errand_wakes_the_watch_by_itself() {
    // Nothing but the errand gives the watch a reason to look.
    let bench = Bench::new(Settings {
        slow_after: Duration::from_secs(3600),
        errand_grace: Duration::ZERO,
        ..Settings::default()
    });
    let project = bench.open("a");
    let (mut trip, _out) = bench.trip(1);
    trip.limit = Duration::ZERO;
    project.order(Order::Go(vec![trip]));
    assert_eq!(project.hear(), Heard::Back(1, End::Lost));
}

#[test]
fn errands_that_never_end_call_for_a_restart() {
    let bench = Bench::new(Settings::default());
    let projects = [bench.open("a"), bench.open("b")];
    let _out = projects.each_ref().map(|p| bench.send(p, &[1, 2]));
    for _ in 0..4 {
        bench.next_begun();
    }
    projects.iter().for_each(Project::quiet);
    bench.pass(OVERDUE);
    let notes: Vec<_> = (0..5).map(|_| bench.note()).collect();
    let count = |wanted| notes.iter().filter(|what| **what == wanted).count();
    assert_eq!(count(What::ErrandLost), 4);
    assert_eq!(count(What::RestartHost), 1);
}

#[test]
fn a_panicking_errand_costs_the_lane_nothing() {
    let bench = Bench::new(Settings::default());
    let project = bench.open("a");
    let (mut trip, release) = bench.trip(1);
    trip.panics = true;
    project.order(Order::Go(vec![trip]));
    drop(release);
    assert_eq!(project.hear(), Heard::Back(1, End::Lost));
    assert_eq!(bench.note(), What::ErrandPanicked("bad errand".into()));
    assert_eq!(project.lane.status().generation, 1);
    // Its place is free again.
    drop(bench.send(&project, &[2, 3]));
    let mut ends = [project.hear(), project.hear()];
    ends.sort_by_key(|heard| matches!(heard, Heard::Back(3, _)));
    assert_eq!(ends, [back(2), back(3)]);
}

#[test]
fn a_lane_that_starts_over_knows_who_is_still_out() {
    let bench = Bench::new(Settings {
        errands_at_once: 1,
        ..Settings::default()
    });
    let project = bench.open("a");
    let out = bench.send(&project, &[1, 2]);
    assert_eq!(bench.next_begun(), 1);
    let (_release, held) = channel();
    project.order(Order::Hold(held));
    project.until(|status| status.deciding && status.orders_waiting == 0);

    bench.pass(STUCK);
    assert_eq!(bench.note(), What::DecisionReplaced);
    assert_eq!(project.hear(), Heard::StillOut(vec![1]));
    assert_eq!(project.lane.status().errands_waiting, 0);
    drop(out);
    assert_eq!(project.hear(), back(1));

    // The second one was still in line, so it is void like an unstarted save.
    let next = bench.send(&project, &[3]);
    assert_eq!(bench.next_begun(), 3);
    drop(next);
    assert_eq!(project.hear(), back(3));
}

#[test]
fn a_report_that_waited_during_a_restart_is_still_heard() {
    let bench = Bench::new(Settings::default());
    let project = bench.open("a");
    let out = bench.send(&project, &[1]);
    assert_eq!(bench.next_begun(), 1);
    let (_release, held) = channel();
    project.order(Order::Hold(held));
    project.until(|status| status.deciding && status.orders_waiting == 0);
    drop(out);
    project.until(|status| status.errands_out == 0);

    bench.pass(STUCK);
    assert_eq!(project.hear(), Heard::StillOut(vec![1]));
    assert_eq!(project.hear(), back(1));
}

#[test]
fn a_full_line_sends_the_errand_straight_back() {
    let bench = Bench::new(Settings {
        errands_at_once: 1,
        errands_waiting: 1,
        ..Settings::default()
    });
    let project = bench.open("a");
    let _out = bench.send(&project, &[1]);
    assert_eq!(bench.next_begun(), 1);
    let _more = bench.send(&project, &[2, 3]);
    assert_eq!(project.hear(), Heard::Back(3, End::NotStarted));
    assert_eq!(project.lane.status().errands_waiting, 1);
}

#[test]
fn stopping_waits_for_who_is_out_and_sends_nobody_else() {
    let bench = Bench::new(Settings {
        errands_at_once: 1,
        ..Settings::default()
    });
    let project = bench.open("a");
    let (late, _late) = bench.trip(9);
    project.order(Order::GoWhenStopping(late));
    let out = bench.send(&project, &[1, 2]);
    assert_eq!(bench.next_begun(), 1);
    project.quiet();

    project.lane.stop();
    assert_eq!(project.hear(), Heard::Back(2, End::NotStarted));
    assert!(!project.lane.wait_stopped(Duration::from_millis(100)));
    drop(out);
    assert_eq!(project.hear(), back(1));
    assert!(project.lane.wait_stopped(SOON));
    assert!(bench.begun.try_recv().is_err());
    // The place is free for others.
    let other = bench.open("b");
    drop(bench.send(&other, &[4]));
    assert_eq!(other.hear(), back(4));
}

#[test]
fn an_order_handled_while_stopping_sends_nobody() {
    let bench = Bench::new(Settings::default());
    let project = bench.open("a");
    let (release, held) = channel();
    project.order(Order::Hold(held));
    let _out = bench.send(&project, &[1]);
    project.lane.stop();
    drop(release);
    assert_eq!(project.hear(), Heard::Back(1, End::NotStarted));
    assert!(project.lane.wait_stopped(SOON));
    assert!(bench.begun.try_recv().is_err());
}

#[test]
fn a_halted_lane_closes_once_everyone_is_back() {
    let bench = Bench::new(Settings {
        faults_to_halt: 1,
        ..Settings::default()
    });
    let project = bench.open("a");
    let out = bench.send(&project, &[1]);
    assert_eq!(bench.next_begun(), 1);
    let (_release, held) = channel();
    project.order(Order::Hold(held));
    project.until(|status| status.deciding && status.orders_waiting == 0);
    bench.pass(STUCK);
    project.lane.stop();
    assert!(!project.lane.wait_stopped(Duration::from_millis(100)));
    drop(out);
    assert!(project.lane.wait_stopped(SOON));
}

#[test]
fn an_errand_is_told_its_limit() {
    let bench = Bench::new(Settings::default());
    let project = bench.open("a");
    let (mut endless, _endless) = bench.trip(1);
    endless.limit = Duration::MAX;
    let (short, _short) = bench.trip(2);
    let before = Instant::now();
    project.order(Order::Go(vec![endless, short]));
    for _ in 0..2 {
        let (tag, until) = bench.begun.recv().unwrap();
        let limit = if tag == 1 { LIMIT * 10 } else { LIMIT };
        let given = until.duration_since(before);
        assert!((limit..limit + LIMIT).contains(&given), "{given:?}");
    }
}

#[test]
fn pauses_double_up_to_the_longest_and_start_again_after_a_success() {
    let mut backoff = Backoff::new(Duration::from_secs(5), Duration::from_secs(15));
    let pauses: Vec<_> = (0..4).map(|_| backoff.failed().as_secs()).collect();
    assert_eq!(pauses, [5, 10, 15, 15]);
    backoff.worked();
    assert_eq!(backoff.failed().as_secs(), 5);
}
