# Design catalog

The design rules of this project. gwt gives them to every implementation it starts and to the independent review of every pull request. A heading that starts with an id is an item, and the first paragraph under it is the rule. Remove the items this project does not follow, add its own, and replace each example with code of this repository.

### DC-1: One state model per screen

A screen draws from one state model, and an event only changes the model.

Playbook: state-model

- Forbidden: a network or message handler that writes to the view itself.
- Example: add the path of a screen that does this well.

### DC-2: The outside is injected

Files, network, time, environment, the user's home directory and processes are reached through a boundary that the caller passes in.

Playbook: ports-and-adapters

- Forbidden: domain code that reads the clock, the environment or the home directory itself. A test that writes to the real home directory.
- Example: add the path of a boundary and its test double.

### DC-3: Dependencies point inward

Domain code does not depend on the screen, the storage or the framework. Those depend on it.

- Forbidden: an import from the domain into the screen, the database or the framework.
- Example: add the layers of this project and which may use which.

### DC-4: One owner for stored data

Each stored thing is read and written through one module, which also owns its format and its migration.

Playbook: persistence-boundary

- Forbidden: a second place that parses or writes the same file or table.
- Example: add the path of the module that owns the main records.

### DC-5: A lifecycle is a state machine

Something that starts, waits, fails and ends has its states as one type, and one function that says which change is allowed.

Playbook: state-machine

- Forbidden: several booleans whose combination means a state.
- Example: add the path of a lifecycle in this project.

### DC-6: A command can run twice

Running the same command again, after a timeout or a crash, gives the same result as running it once. A retry has a limit and waits longer each time.

Playbook: idempotent-commands

- Forbidden: a retry without a limit, and a retry of a step that sends or creates something without a key that recognizes it.
- Example: add the path of a command with a key.

### DC-7: What grows has a bound

A log, a queue, a cache or a history has a stated limit, and says what happens to what no longer fits.

Playbook: bounded-buffers

- Forbidden: a collection or a file that only gets longer.
- Example: add the path of a bounded history.

### DC-8: A missed event is noticed

State sent as events carries a revision. A receiver that sees a gap reads the whole state again.

Playbook: event-resync

- Forbidden: a screen that is right only when no event was ever lost.
- Example: add the path of a subscription that recovers.
