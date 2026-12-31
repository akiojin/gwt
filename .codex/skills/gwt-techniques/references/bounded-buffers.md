# Bounded buffers

## Use it when

Data grows with use or with time: logs, history, queues, caches, output of a process.

## Leave it out when

The number of entries is fixed by something else, such as one per window.

## Smallest correct form

- A named limit stands next to the data, in entries, bytes or age.
- What no longer fits has a stated end: dropped, moved to an archive, or refused. The user can see that something was left out.
- The limit is applied where the data is added, not by a job that may not run.
- A slow receiver does not make the sender grow without end.
- Something the user made is never removed to stay under a limit without their word.

## Examples

- Rust, in gwt: `crates/gwt-core/src/logging/writer.rs` (`BoundedDailyWriter`) keeps the log folder under a size.
- JavaScript, in gwt: `crates/gwt/web/notification-center.js` (`maxRetained`) keeps the newest notices and counts the dropped ones.
- JavaScript, in gwt: `crates/gwt/web/terminal-output-buffer.js` (`maxPendingBytesPerWindow`) stops collecting for a window that cannot keep up and asks for a snapshot.
- Unity: a pool with a size, and a rule for the call that finds it empty.
- Python: `collections.deque(maxlen=...)`, or a queue with a size.

## Common mistakes

- A list in memory that is only cleared at a restart.
- A file that is read whole on every change and grows every day.
- A limit without a word about what was lost.

## How a test shows it

Add one more than the limit, and check the size, what is left, and what is said about the rest.
