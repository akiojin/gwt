# Idempotent commands and retries

## Use it when

A command crosses a process or a network, may time out, or is started again after a crash.

## Leave it out when

The command only reads, or it runs in one process and either finishes or is gone with it.

## Smallest correct form

- The caller makes a key for one intention and sends the same key again when it retries.
- The receiver remembers the key with its result, and answers a repeated key with that result.
- Setting something to a value is better than changing it by an amount.
- A retry waits longer each time and stops at a limit. The end of the retries is told to someone.
- Only a failure that can pass is retried. A refusal is not.

## Examples

- Rust, in gwt: `crates/gwt-core/src/project_execution_policy.rs` (`operation_id`) answers a repeated operation with its receipt.
- Rust, in gwt: `crates/gwt-lanes/src/errand.rs` (`longest: Duration`) waits longer after each failure, up to a limit.
- JavaScript, in gwt: `crates/gwt/web/launch-pending-controller.js` (`createLaunchOperationId`) gives one press one key.
- Unity: a purchase carries a key that is saved before it is sent.
- Python: a job stores its key in the same transaction as its result.

## Common mistakes

- A new key for each try, which makes every try a new command.
- Remembering the key before the work is done, so that a crash loses the work.
- A retry inside a retry, which multiplies the calls.

## How a test shows it

Send the same command twice and check that one thing happened. Let the answer be lost after the work was done, retry, and check again. Count the tries at the limit.
