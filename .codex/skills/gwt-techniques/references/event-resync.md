# Event revisions and resync

## Use it when

State reaches another process, a browser or a phone as events, and the connection can break.

## Leave it out when

The receiver asks for the whole state each time, and that is cheap enough.

## Smallest correct form

- The state has a revision that only grows. A full copy and each change carry it.
- The receiver applies a change only when it follows the revision it has. An older one is ignored.
- A gap, or a new connection, leads to one request for the full copy. Changes that arrive meanwhile wait or are checked against it.
- A restart of the sender is recognizable, so that an old high number does not hide new state.

## Examples

- JavaScript, in gwt: `crates/gwt/web/socket-receive-dispatcher.js` (`createProjectionSpliceReceiver`) refuses a change that does not follow its base.
- JavaScript, in gwt: `crates/gwt/web/project-execution-policy-model.js` (`snapshot.revision < value.revision`) ignores an older answer.
- Rust, in gwt: `crates/gwt/src/mobile_transport.rs` (`MobileResync`) sends the whole state again when the phone asks.
- Unity: a client keeps the last tick it applied and asks for a full state when one is missing.
- Python: the subscriber stores the last offset and reads the table again when an offset is skipped.

## Common mistakes

- Trusting that every event arrives, and in order.
- Asking for the full copy again for each event of a gap.
- Using the clock of two machines as the revision.

## How a test shows it

Drop an event, deliver two in the wrong order, and connect again in the middle. The receiver ends with the state of the sender each time.
