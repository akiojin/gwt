//! Which panics are a lane's own.
//!
//! A program ends when its code panics, so that nothing goes on with half a
//! change in memory. A lane is the exception: it starts over from its records.
//! Cargo can only choose for the whole program, so the program is built to
//! unwind, and every panic that no lane takes in ends it here.

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};

thread_local! {
    static TAKEN_IN: Cell<bool> = const { Cell::new(false) };
}

/// Runs a lane's code and hands its panic to the caller.
pub(crate) fn take_in<T>(work: impl FnOnce() -> T) -> std::thread::Result<T> {
    let outer = TAKEN_IN.replace(true);
    let result = catch_unwind(AssertUnwindSafe(work));
    TAKEN_IN.set(outer);
    result
}

/// Ends the process on every panic outside a lane, as `panic = "abort"` does:
/// after the panic hook, and before anything is unwound.
///
/// Call it first in `main`. A hook set later runs before it, provided that it
/// calls the previous one. A thread that a lane's code starts by itself is not
/// part of the lane.
pub fn abort_outside_lanes() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if !TAKEN_IN.try_with(Cell::get).unwrap_or(false) {
            std::process::abort();
        }
    }));
}
