# State machine

## Use it when

Something has a lifecycle: it starts, waits, is paused, fails, is retried and ends, and not every step is allowed at every moment.

## Leave it out when

There are two states and both changes between them are always allowed. A boolean is enough.

## Smallest correct form

- One type lists the states. A value that exists only in one state is part of that state.
- One place decides which change is allowed, and answers a change that is not with a reason.
- What has to happen because of a change is returned as data; the caller does it.
- An end state is left only by a step that is made for it, such as a restart.

## Examples

- Rust, in gwt: `crates/gwt-decisions/src/work.rs` (`pub enum Phase`) keeps the states, refuses with a reason and returns what to tell.
- Rust, in gwt: `crates/gwt/src/autonomous_handoff.rs` (`AutonomousHandoffState`) names who may leave each state.
- JavaScript, in gwt: `crates/gwt/web/update-cta.js` (`phase: "idle"`) draws the update button from one phase.
- Unity: an enum and one `TryChange(next)` in a plain class; animations follow from the result.
- Python: an `Enum` and one table of the allowed changes.

## Common mistakes

- `isRunning`, `isPaused` and `isFailed` side by side, with combinations nobody meant.
- The rule repeated at each button instead of in one place.
- A timeout or a restart that is not one of the changes.

## How a test shows it

A table of state, event and expected result, with the refused ones in it. No timers and no processes.
