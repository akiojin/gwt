### RUST-1: Traits at the edges

A trait marks a boundary that a test replaces. Code with one implementation and no such boundary uses the concrete type.

- Forbidden: a trait whose only purpose is to look replaceable.

### RUST-2: Errors say what failed

A fallible function returns an error that names what it was doing. `unwrap` and `expect` stay in tests and at invariants that the text of `expect` explains.

- Forbidden: `let _ = ` on a result that the user or the next step has to know.
