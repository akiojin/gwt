## Issues Queue Operations

Use these JSON operations for project-scoped queue inspection and control. The
optional `project_root` parameter defaults to the caller's current worktree.
A message may still use an earlier name, such as `issue.monitor.status` for
`scheduler.status`; both run the same operation.

Read the ordered runtime queue and active launches:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.status","params":{}}
JSON
```

Move an Issue to the head (the default) or to a zero-based numeric index:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.priority.move","params":{"number":42,"position":"head"}}
JSON
```

Replace the complete priority order (an empty array clears it):

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.priority.set","params":{"issue_numbers":[42,17]}}
JSON
```

The order that a person set on the screen is theirs. When `priority.move`,
`priority.set` or `queue.move` would change where a person put a task, or
`queue.remove` would take such a task out, nothing
changes: the reply has `"status": "asked"`, gwt puts the question to the person,
and the change is made when the same operation is repeated after they agree.
`"status": "kept"` means that the person said no. Tasks that no person has moved
are ordered as before.

Safely stop processing or lower the number of tasks at once (only the resident PM
lowers it; a person raises it on the screen or approves the PM's request):

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.config.set","params":{"enabled":false,"autonomous_mode":false,"max_active":2}}
JSON
```

Read the launch candidate pool (ordered providers and their rate-limit holds),
or replace it whole. With two or more candidates the Monitor skips held
providers and launches the first remaining one (soft-avoiding the
implementer's provider for an independent review), so one rate-limited provider does not stop the queue. A provider is held
on its first rate-limit refusal, even when no alternative is free; no usage
reading or threshold switches launches ahead of a refusal
(`usage_threshold_percent` is still accepted and stored, but it no longer
affects selection). An all-held pool waits for its earliest known reset;
only when every reset is unknown does `needs_human_fleet` report
`launch_candidates_exhausted`. Holds never reopen on a timer before reset.
`agent_id` is the
only required field per candidate; providers must be unique and known.
`prefer_for` is retired: a saved value is read and kept, and no launch uses it:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.profiles","params":{}}
JSON
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.profiles.set","params":{"profiles":[{"agent_id":"codex"},{"agent_id":"claude"}]}}
JSON
```

See how long tasks take here before you promise a date: medians from adding a
task to its certification, from its first start to its landing, and of its wait
in the queue, how many landed tasks needed another start, and the times of the
latest 20. `count` is how many tasks a median stands on, so a few say little.
`excluded` counts tasks whose beginning nobody recorded: a task made on GitHub
itself has no time of adding, and tasks started by an older gwt have no queue
time. No task gives no median, not 0. Nothing is saved, so do not copy a median
into the plan; ask again:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.timing","params":{}}
JSON
```

See how each tool does here at each level, and how likely gwt draws it for the
next work: finished tasks, those done at the first try, how often its work came
back or had to be corrected later, and how long the tool itself worked. Until a
tool has finished `enough_work` tasks of a level, its chance is that of any
other. `chance` is null while the tool takes no new work. With `last_resort` it
takes some only when no other tool has room:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.tools","params":{}}
JSON
```

Read what each merge without a person stood on: the gates, the reviewer's tool
and model, the reviewed and the merged commit, the attempts and the times.
`number` narrows it to one Issue:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.merges","params":{"number":42}}
JSON
```

The registered project PM and the user decide which Issues start, the order, and
when a seat starts or stops. Nobody chooses who works on an Issue. From any other
agent Session, the operations that change these (`priority.*`,
`queue.push/move/remove/demote/adopt`, `launch_now`, `stop`, `failover`,
`schedule.assign/reassign`, `incident.open/close`) are refused and change nothing. Ask the PM instead.

Ask the Issues runtime to take an Issue next — move it to the priority head and
trigger an immediate scan. The launch itself still goes through the Monitor's
own claim/slot path, so this can never produce a duplicate agent:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.launch_now","params":{"number":42}}
JSON
```

Every instruction holds one `reservation`, returned with its `reservation_id`
and `status`. Sending the instruction again never adds an agent: it answers with
the reservation that is `processing`, `running` or `restorable`. With its
`reservation_id` it also answers `ended` or `failed`, with the reason. If the
response was lost, send the same instruction again.

An added agent that nothing starts within 10 minutes ends as `failed`. A queued
Issue waits with its queue entry instead.

On an Issue that is already running, the first instruction adds a second agent.
To add another one, pass a new `reservation_id`:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.launch_now","params":{"number":42,"reservation_id":"<new-id>"}}
JSON
```

When two or more members implement in one worktree, the PM gives each area one
primary member and each shared file, generated file and dependency lock one
owner. `paths` are the folders and files of an area, relative to the worktree
root; inside a folder, the longest recorded path decides. Every member can read
them; only the registered PM writes them. The lists replace the saved ones, so
repeat what stays, and clear an item from its current owner before giving it to
another. Without `paths` the saved ones stay:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.assignment.read","params":{}}
JSON
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.assignment.set_scope","params":{"reservation_id":"<reservation-id>","areas":["GUI"],"paths":["web"],"shared":[{"kind":"generated","path":"web/dist/app.js"},{"kind":"dependency_lock","path":"Cargo.lock"},{"kind":"file","path":"src/lib.rs"}]}}
JSON
```

A refused write leaves the record as it was and stops nobody.

A `git commit` that takes a path led by another member in the same worktree is
stopped before it runs, and the refusal names each file and its member. Commit
only your own files by naming them (`git commit -m "<message>" -- <files>`). If
that member or the PM agreed that your commit takes a path, name it:
`git -c gwt.includePath=<path> commit ...`.

A gwt restart restores each assigned member under the same reservation, with its
scope. While `assignment.read` shows `waiting_for_restore: true`, nothing runs and
the member takes no other Issue, also after a refused restore. Restart it from its
window to continue its conversation. Launching the Issue again with `launch_now`
or `queue.push` takes it over: once that Session is bound, the waiting members
are free again and their conversations become past windows. An additional launch next to a running member
and a reviewer free nobody. Otherwise the registered PM gives it up. A running
member is refused; end it with `pane.close`:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.assignment.release","params":{"reservation_id":"<reservation-id>"}}
JSON
```

The response of `launch_now` reports `scan_delivery`: `immediate` when a daemon accepted the
scan request, `next-scheduled-scan` when none was reachable (the new order is
already durable either way).

List every provider-wide quota hold with the evidence it was formed from, and
release a false one by provider (Issue #3923). The release is a durable fence,
so no process can re-stamp the old hold from memory:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.quota_hold.list","params":{}}
JSON
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.quota_hold.clear","params":{"provider":"codex","reason":"usage poller reads 26%; the pane notice was stale"}}
JSON
```

Move the fleet to the other provider from the CLI (Issue #3923): `launch_agent`
switches the saved launch profile's agent, resets model / reasoning to that
agent's defaults, and keeps the wizard's runtime and Docker choices. It refuses
when no profile was ever saved:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.config.set","params":{"launch_agent":"claude"}}
JSON
```

`enabled=true` and `autonomous_mode=true` are rejected for every JSON caller,
including the registered PM. Enabling either capability requires an explicit
GUI action. Configuration changes are
committed atomically to the project preferences source of truth; OFF operations
also revoke outstanding effect authority. Priority changes become visible to
the GUI and daemon on their next scan/rebase. Configuration changes use an
atomic daemon control when it is available; the fence-aware local fallback is
observed on the next scan.

### Checking which project store the operation reached

`ok: true` proves the operation ran; it does not prove *where*. A `project_root`
whose repository identity cannot be resolved still gets a working project store
— just an isolated one, keyed by path, that no running gwt opened under a
different path will ever read. A write there succeeds and reads straight back
while changing nothing the GUI or daemon sees.

Every `scheduler.*` response therefore carries a `project_store` block on
the envelope, next to `ok`:

```json
{
  "ok": true,
  "operation": "scheduler.status",
  "project_store": {
    "project_root": "/Users/you/Workbench/gwt",
    "hash": "99a8660247f5bc49",
    "source": "nested_bare_repository",
    "identity_resolved": true,
    "store_path": "/Users/you/.gwt/projects/99a8660247f5bc49"
  }
}
```

- `identity_resolved: true` — the store is keyed by the repository's origin, so
  every worktree and layout root of that repository shares it. `source` is
  `origin` or `nested_bare_repository`.
- `identity_resolved: false` — the store is isolated to this path. `source` is
  `path_fallback` (no repository identity was resolvable) or
  `ambiguous_nested_bare_repositories` (several direct-child bare repositories
  name different origins; the rejected `candidates` are listed).

Check `identity_resolved` and `hash` after any write that matters. A path
fallback usually means the `project_root` was a directory that only *contains*
the repository — pass the repository or a worktree inside it instead. Do not
infer the landing from file mtimes under `~/.gwt/projects/`.

## Parked Question Handoffs

An unattended autonomous execution never waits on a confirmation question. A
question tool call is converted into a structured handoff before it can wait:
the owner Issue is parked as `NeedsHuman` and its active slot is released for
the next ready Issue.

List the questions parked executions are waiting on:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.questions","params":{}}
JSON
```

Each entry carries the owner Issue, the asking session, the question text, the
offered options, the rationale, and a machine-readable `reason_code`.

Answer one parked question by its `handoff_id`:

```bash
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"scheduler.question.answer","params":{"handoff_id":"<id>","answer":"<decision>"}}
JSON
```

An unknown or already-answered `handoff_id` is rejected rather than silently
accepted. On the next scan the driver un-parks the Issue and resumes the exact
stored session with the answer as its first prompt — no duplicate launch.
