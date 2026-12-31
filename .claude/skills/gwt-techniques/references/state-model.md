# State model and pull rendering (MVVM)

## Use it when

A screen shows data that changes while it is open, or two places show the same data.

## Leave it out when

The page is drawn once and never changes, or the value belongs to one input and nobody else reads it.

## Smallest correct form

- One object holds the state of the screen. Events, replies and clicks change only that object.
- One function draws the screen from the state. It reads the state; nobody hands it a piece of an event.
- Several changes in a row lead to one drawing.
- Text, colors and enabled buttons are worked out from the state, not stored beside it.

## Examples

- JavaScript, in gwt: `crates/gwt/web/ui-state-store.js` (`createUiStateStore`) holds an immutable state and redraws once per frame.
- JavaScript, in gwt: `crates/gwt/web/__tests__/pull-render-contract.test.mjs` (`createUiStateStore`) fails when a socket message draws directly.
- Rust, in gwt: `crates/gwt/src/launch_wizard/state.rs` (`LaunchWizardState`) takes actions and gives the view to draw.
- Unity: a plain C# model raises `Changed`; the `MonoBehaviour` reads the model and sets the `Text`.
- Python: the view function takes the model and returns the page; handlers return the new model.

## Common mistakes

- A handler that updates the state and then also patches the screen.
- Two copies of the same state that are kept equal by hand.
- A stored flag such as `isEmpty` that the list already says.

## How a test shows it

Give the model a series of events and check the state. Draw a state and check the output. Neither test needs the other half.
