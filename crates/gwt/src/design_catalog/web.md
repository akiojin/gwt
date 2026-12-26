### WEB-1: A render reads, it does not fetch

A component draws from the state it is given. Reading from the server, timers and subscriptions live in the store that owns the state.

- Forbidden: a component that keeps its own copy of server state.

### WEB-2: The store decides, the view asks

A click sends an intent to the store. The store changes the state and the view draws the result.

- Forbidden: a click handler that changes other elements directly.
