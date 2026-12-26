# Ports and adapters (dependency injection)

## Use it when

Code reaches something a test cannot control: files, network, processes, the clock, random numbers, the environment, the home directory.

## Leave it out when

The code is a plain calculation, or the only reason is that another implementation might exist one day.

## Smallest correct form

- The caller passes in what the code needs. For one value, pass the value: `now`, `root`, `limit`.
- For a group of calls, name the boundary after what the code wants, not after the tool behind it.
- The real implementation is chosen once, where the program starts.
- The domain does not know which implementation it got.

## Examples

- Rust, in gwt: `crates/gwt-github/src/client.rs` (`trait IssueClient`) is the boundary to GitHub, and `crates/gwt-github/src/client/fake.rs` (`FakeIssueClient`) is its test double.
- Rust, in gwt: `crates/gwt-decisions/src/work.rs` (`now: Moment`) gets the time as an argument.
- JavaScript, in gwt: `crates/gwt/web/terminal-output-buffer.js` (`setTimer =`) takes its timers as parameters with real defaults.
- Unity: the rule takes `float deltaTime` and an `IRandom`; the `MonoBehaviour` passes `Time.deltaTime`.
- Python: the function takes `clock: Callable[[], datetime]`; the entry point passes `datetime.now`.

## Common mistakes

- Reading the environment or the home directory deep inside the domain. A test then writes to the real one.
- An interface that repeats every method of a library.
- A global that holds the implementation, which is the hidden dependency again.

## How a test shows it

The test runs with a fake and without network, files outside its own folder, or waiting. A failure of the outside (an error, a timeout) is one line in the fake.
