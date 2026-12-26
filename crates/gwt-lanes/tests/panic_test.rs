//! Which panics end the process. Each case runs in a process of its own: this
//! test program, started again with one test and a name of what to do.

use gwt_lanes::{
    abort_outside_lanes, Decider, Event, Host, Keeper, NoErrand, Notice, Outbox, Outcome, Settings,
};
use std::process::{Command, Output};

const CASE: &str = "GWT_LANES_PANIC_CASE";

/// This crate depends on no other, and there is no name to look up here.
#[allow(clippy::disallowed_methods)]
fn run(case: &str) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_case", "--nocapture"])
        .env(CASE, case)
        .output()
        .unwrap()
}

#[test]
fn a_panic_in_a_lane_leaves_the_process_and_the_other_lanes() {
    let output = run("lane");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(said.contains("the other lane answered"), "{said}");
}

#[test]
fn a_panic_outside_the_lanes_ends_the_process() {
    for case in ["thread", "caught-elsewhere"] {
        let output = run(case);
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{case}: {output:?}");
        assert!(!said.contains("went on"), "{case}: {said}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("out of place"),
            "the reason is still written"
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            const SIGABRT: i32 = 6;
            assert_eq!(output.status.signal(), Some(SIGABRT), "{case}");
        }
    }
}

/// Not a test by itself: what the tests above start again.
#[test]
fn the_case() {
    match std::env::var(CASE).as_deref() {
        Ok("lane") => {
            abort_outside_lanes();
            let host = Host::new(Settings::default(), drop).unwrap();
            let bad = host.open("bad", Shelf).unwrap();
            let good = host.open("good", Shelf).unwrap();
            let (sender, heard) = std::sync::mpsc::channel();
            let late = sender.clone();
            assert!(bad.ask(true, move |end| drop(sender.send(end))).is_ok());
            assert_eq!(heard.recv(), Ok(Outcome::Unknown));
            assert!(good.ask(false, move |end| drop(late.send(end))).is_ok());
            assert_eq!(heard.recv(), Ok(Outcome::Answered(())));
            println!("the other lane answered");
        }
        Ok("thread") => {
            abort_outside_lanes();
            let _ = std::thread::spawn(|| panic!("out of place")).join();
            println!("went on");
        }
        Ok("caught-elsewhere") => {
            abort_outside_lanes();
            let _ = std::panic::catch_unwind(|| panic!("out of place"));
            println!("went on");
        }
        _ => {}
    }
}

struct Shelf;
struct Panics;
#[derive(Clone)]
struct Nothing;

impl Notice for Nothing {
    type Key = ();
    fn key(&self) {}
}

impl Keeper for Shelf {
    type Decider = Panics;
    fn load(&mut self) -> Result<Panics, String> {
        Ok(Panics)
    }
    fn run(&mut self, _job: ()) {}
}

impl Decider for Panics {
    /// Whether to panic.
    type Order = bool;
    type Answer = ();
    type Notice = Nothing;
    type Job = ();
    type Done = ();
    type Errand = NoErrand;

    fn decide(&mut self, event: Event<Self>, _out: &mut Outbox<Self>) {
        if let Event::Order(panics, reply) = event {
            assert!(!panics, "a bad decision");
            reply.answer(());
        }
    }
}
