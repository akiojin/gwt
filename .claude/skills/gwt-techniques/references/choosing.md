# Choosing techniques

1. Run `design.catalog.read`. When `found` is false the project has no design rules: choose by the table below, record the decision, and do not add a catalog to someone's project unasked. `design.catalog.starter` returns a first one when the owner or the Project Manager wants it.
2. Match the change against the table. Most changes need none or one of these. A technique that solves no problem of this change is left out.
3. Write the decision into the Issue before the code: into its `plan` section, or under `## Design decisions` in the body of an Issue without one.
4. Run `design.check` with the Issue number, and fix what `owed` lists.

| The change has | Look at |
|---|---|
| a screen that shows data which changes while it is open | state model |
| a file, a socket, a process, the clock, the environment or the home directory | ports and adapters |
| a record that must survive a restart | persistence boundary |
| something that waits, can fail, or is cancelled | state machine |
| a step that is retried, or repeated after a crash | idempotent commands |
| a log, a history, a queue or a cache | bounded buffers |
| state that reaches another process or a browser as events | event resync |

## What the decision says

- The layers and boundaries the change touches.
- The catalog items it applies, by id.
- Each new abstraction, and the problem it solves now.
- Each departure from the catalog, the reason, and what was considered instead.
- When it brings in a technique the catalog does not have: the text of the new item, changed in the catalog in the same pull request.

When the work shows that a decision was wrong, change the section first and the code after it.
