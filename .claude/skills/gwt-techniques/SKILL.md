---
name: gwt-techniques
description: Use when designing or implementing a change that adds state, I/O, storage, a lifecycle, retries, growing data, or events, or when an item of docs/design-catalog.md names a playbook.
---

## When to use

Choose the design techniques a change needs, and apply them in their smallest correct form. The design catalog of the project (`docs/design-catalog.md`, read with `design.catalog.read`) comes first; these playbooks explain how to follow it.

## Completion

The Issue has a `Design decisions` section that names the catalog items it applies and the reason for each departure, `design.check` reports `ready`, the code follows the playbooks those items name, and a test shows it.

## References

- When choosing techniques and recording the decision: [choosing](references/choosing.md).
- When a screen shows changing data: [state model](references/state-model.md).
- When code reaches files, network, time, environment or processes: [ports and adapters](references/ports-and-adapters.md).
- When something is stored: [persistence boundary](references/persistence-boundary.md).
- When something starts, waits, fails and ends: [state machine](references/state-machine.md).
- When a command may run twice or is retried: [idempotent commands](references/idempotent-commands.md).
- When data grows with use: [bounded buffers](references/bounded-buffers.md).
- When state is sent as events: [event resync](references/event-resync.md).
- For the constraint review: [router audit](references/router-audit.md).
