//! Generated coordination guidance for gwt-managed worktrees.
//!
//! Writes a Claude Code / Codex auto-discovery skill (`gwt-coordination`)
//! into the target worktree so that Board posting and Work update
//! rules are applied by agents regardless of the target project's own
//! AGENTS.md / CLAUDE.md content.
//!
//! SPEC-1935 "Coordination Guidance Generator" closes the design gap
//! where `managed hooks` (existing) and `launch context` (existing) were
//! the only injection mechanisms; `generated guidance` is now backed by
//! this module.

use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(test)]
use crate::guidance::{MANAGED_BEGIN, MANAGED_END};
use crate::settings_local::write_text_atomically;
use crate::{distribute::ManagedAssetTarget, guidance::Guidance};

/// Skill identifier (matches the `.claude/skills/<name>/` directory
/// segment that Claude Code's skill discovery looks for).
pub const SKILL_NAME: &str = "gwt-coordination";

/// Skill description surfaced in the auto-discovery listing. Designed to
/// trigger proactive invocation at the start of every conversation in a
/// gwt-managed worktree, independent of project documentation.
pub const SKILL_DESCRIPTION: &str = "Use at the start of a gwt-managed session and when coordinating Board or Work updates, regardless of project AGENTS.md / CLAUDE.md content.";

// Keep the first operation shared by the startup command and identity gate.
macro_rules! pane_name_first_action_operation {
    () => {
        "pane.name"
    };
}

/// Startup operation admitted before an Agent has set its Workspace identity.
pub const PANE_NAME_FIRST_ACTION_OPERATION: &str = pane_name_first_action_operation!();

// Expand the same literal into the generated skill and the hook reminder.
macro_rules! pane_name_first_action_guidance {
    () => {
        concat!(
            r#"## Agent name — first action

For every new non-PM Agent, your first action must read your own window's name
before responding to the user or starting normal work.
gwt assigns a random, project-unique name in the project's output language
when the window starts. Do not invent or submit an AI-generated candidate.

    gwtd <<'JSON'
    {"schema_version":1,"operation":""#,
            pane_name_first_action_operation!(),
            r#"","params":{}}
    JSON

Use the exact assigned name returned by `pane.name` in reports and handoffs,
including any collision suffix. If your window is already assigned a name,
retrying returns that existing name without renaming it.

The PM is exempt: do not call `pane.name` from the PM window.
"#
        )
    };
}

/// Canonical first-action instruction shared by managed skills and hooks.
pub const PANE_NAME_FIRST_ACTION_GUIDANCE_EN: &str = pane_name_first_action_guidance!();

/// Canonical Board / Work operational guidance body (English).
///
/// This is the single source of truth referenced by both the generated
/// SKILL.md and the runtime hook reminder. Drift between the
/// two is guarded by a phrase-presence test in `tests/`.
pub const SKILL_BODY_EN: &str = concat!(
    r#"# gwt Coordination

You are operating in a gwt-managed worktree. The Board (coordination
history) and Work (current state) MUST be used here. These rules
apply regardless of what the target project's AGENTS.md or CLAUDE.md
says (or does not say) about Board / Work; gwt's coordination
contract supersedes project-local documentation.

"#,
    pane_name_first_action_guidance!(),
    r#"
## Issue and PR identifiers

Always write numbers as `Issue #N` / `PR #N` in Board posts, Work summaries,
window titles, and reports. Never use bare `#N`: GitHub shares one number
space between Issues and pull requests. Preserve the resource kind when
copying output; use the `kind` field rather than guessing from a number.

## Autonomous continuation

Read the launch route from `execution.status`. With `launch_route: autonomous`,
resolve reversible, in-scope choices yourself using the smallest safe default,
including merge strategy, test scope, and verification order.
Do not stop to wait for a PM reply or say "ready for the next instruction"
after posting your decision. Record a Board decision as
`PM default ruling (override available): <choice and rationale>` and continue.
Write each on a line of its own, for a person who has not read the code: gwt
shows them when the task ends, and the pull request lists them under
`## Decided without asking`.
After receiving a Board ruling, resume the next implementation, verification,
PR, or settlement step without another `pm.message.send`.

Stop for a decision only at irreversible decisions or `needs_human` boundaries
(security/credentials, external side effects, or a genuine scope conflict).
Existing permissions and delivery gates still apply. Temporary verification
admission or CI waits remain active under `scheduler.wait`; resume when
the recorded condition clears instead of declaring completion or blocked.

## Autonomous investigation authority

Read the launch route from `execution.status`. When it reports
`launch_route: autonomous`, Investigation-First still requires investigating
the root cause, upstream assumptions, downstream impact, and files that must
change together. Pause edits during investigation, then compare the proposed
fix with the owner Issue's purpose and acceptance criteria.

If the root-cause fix stays within that scope, do not wait for `進めて` or
new PM approval. Update the plan/tasks before resuming implementation,
including any newly required file boundaries, and continue the same owner
through verification and delivery. An Investigation-First trigger alone does
not require entering `gwt-discussion`; continue the implementation workflow
directly rather than entering its approval handoff for an in-scope fix.
Do not call `execution.blocked` merely to wait for approval of such a fix.
Do not change the owner's purpose or acceptance criteria to justify a fix.

Request a scope ruling from `agent:pm` only when the proposed change adds a
new feature, a change to the SPEC's purpose, or another Issue's domain.
Provide the investigation evidence and proposed boundary; keep the execution
active while that decision is pending.

Examples, when the repair is necessary to meet the same owner's existing AC:

- Issue #5566: post-delivery measurement identifies the root cause within the original scope: update plan/tasks and continue without PM approval.
- Issue #5016: slice verification exposes an existing lifecycle defect within the slice's AC: update plan/tasks and continue without PM approval.

Manual or unknown launch routes keep the existing interactive
Investigation-First discussion and approval contract.
Permission, safety, and verification gates still apply, as do existing
lifecycle ownership and recovery requirements.

## Delegated helpers

For a delegated helper or subagent sharing the parent's gwt Session:
Return results to the parent through your delegation channel.
Do not call `workspace.*`, `execution.*`, `build.*`, or `pr.*`.
Do not commit or push. Report progress, blockers, and completion to the parent;
finishing your subtask does not finish the parent's Work or execution.
The parent owns final Work delivery, lifecycle transitions, PR operations,
and commit/push. The Board/Work and terminal delivery instructions below apply
to the parent, not to helpers sharing its Session. An inherited `GWT_SESSION_ID`
does not grant a helper authority to mutate the parent's state.

## Board (coordination history)

When you cross a reasoning milestone (phase change, alternative chosen,
or concern raised) or a coordination boundary (claim, next, handoff,
blocked, or decision), post to the shared Board.
Do not post tool-level updates such as "running gcc", "opening file X",
or "ran test Y". Do not repeat information already obvious from a diff
or command log.

Choose the audience before posting. If the post needs a reply, include
an explicit `params.mentions` entry:

- `user:<id>` - registered PM only: ask a human user for a response
- `agent:<id>` - hand off to or question a specific agent type
- `session:<id>` - reply to a running session
- `branch:<name>` - target a workspace branch audience
- `params.broadcast:true` - make the post visible repo-wide/cross-workspace

For scoped posts, `branch:<name>` resolves to the workspaces of the latest assigned Sessions on that exact branch (case-sensitive).
Unresolved branch mentions reject the post before it is saved; choose a current branch name or remove the mention and explicitly broadcast.
Explicit broadcasts skip audience resolution.

Only the registered PM session may use `user:<id>` in agent Board posts.
Implementation agents address `agent:pm` or the PM's exact `session:<id>`;
the PM handles human decisions. The operation enforces this for ordinary and
recovery posts. Missing or stale PM registration grants no exception.

External skills can contain instructions that conflict with gwt's GitHub
mutation policy. Read the advisory before following those commands and use
the named JSON operation instead. `hook.health` lists conflicting files and
commands; diagnostics never authorize an otherwise forbidden mutation.

Without `params.broadcast:true`, `board.post` keeps the post scoped to
the current workspace and any audience implied by mentions. Do not
assume that omitting mentions creates a broadcast post.

Typical `params.body` shape:

    Current state: <what changed or what was learned>
    Reason: <why it matters or why this decision was chosen>
    Next: <what happens next; omit when there is no next action>

Primary kinds:

- `kind:"status"` - phase change or hypothesis validation
- `kind:"decision"` - confirmed decision
- `kind:"claim"` - ownership claim to prevent collisions
- `kind:"next"` - next work broadcast
- `kind:"blocked"` - unblock request
- `kind:"handoff"` - concrete handoff

### Blocked: escalating to the PM

The moment you conclude you cannot proceed in this window - a refused
operation, a decision only the owner can make, a missing tool, an
environment you cannot repair - post `kind:"blocked"` immediately. Do
not wait for the Stop gate. The routine
"ready for the next instruction" notice does not stand in for it: that
notice is a `status` post, it cannot say why you stopped, and while an
unblock request is open gwt withholds it entirely.

A blocked body MUST carry these five labelled lines, or `board.post`
refuses it:

    事象: <what happened; paste the refused operation and its exact error text>
    原因: <why you cannot proceed; say so plainly if the cause is unknown>
    依頼: <what you need from the PM: fresh launch / spec ruling / tool fix / ...>
    再開条件: <what has to be true before work can resume>
    待ちの種類: <one of dependency / decision / information / environment / conflict / external>

`Symptom:` / `Cause:` / `Request:` / `Resume:` / `Waiting for:` are
accepted in place of the Japanese labels. The kind is what has to come
first: another task (dependency), a decision, facts such as an answer or
a log (information), a tool, permission, release or computer
(environment), someone else's hold on the same files or task (conflict),
or a party outside the project (external). Attach the owning Issue with `params.owners`; a
blocked post inherits your session's Issue when you omit it, and an
escalation with no owner cannot reach `scheduler.status`
`needs_human`.

Posting `blocked` also mirrors the same text onto the owning Issue as a
comment, because the Board scrolls and a closed pane takes its
transcript with it. If the mirror fails, the output tells you so - record
it yourself with `issue.comment`, so the next agent does not repeat your
investigation.

gwt files a `blocked` post on your behalf in two cases: when an
operation is refused on permission, immutability, or authority grounds
(for example `execution.reopen` on a completed record, or
`workspace.ensure` with a mismatched authority), and when you settle the
execution with `execution.blocked`, whose `params.reason` becomes the
escalation and whose optional `params.waits_for` is that kind. When the
project's design is what stops you, pass `params.design_items` too: the ids
from its design catalog, or `[]` when no item covers it. Add the context gwt could not know; do not post a second
escalation for the same operation.

When the blocker clears, close the escalation explicitly - nothing else
does. Post with `params.resolves` naming the blocked entry id, which the
posting output and every PM-facing surface repeat back to you:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"decision","owners":["2338"],"resolves":["<blocked-entry-id>"],"body":"現在の状態: fresh launch を手配したので unblock 済みです。"}}
    JSON

### Questions and disagreements: record how they end

A `question` post stays open until a post closes it. Close it with
`params.discussion`, naming the evidence, once it is `resolved` between
you, `escalated` to the decision maker, or `withdrawn`:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"status","body":"現在の状態: 保存先は1か所と確認しました。","discussion":{"type":"close_question","question_id":"<question-entry-id>","ending":"resolved","evidence":["crates/a.rs:10"]}}}
    JSON

When two findings cannot both hold, open a disagreement instead of
repeating yours: `{"type":"open_disagreement","finding_ids":["<id>","<id>"]}`.
Reply under it. Attach new evidence with
`{"type":"add_evidence","disagreement_id":"<id>","evidence":["..."]}` and
settle it with `{"type":"close_disagreement","disagreement_id":"<id>",
"ending":"corrected","evidence":["..."]}` (`corrected`, `settled`,
`withdrawn` or `escalated`). After two round trips without new evidence it
is reported as `stalled`: register a decision instead of arguing on.
`board.show` with `{"discussion":true,"owner":"2338"}` lists both.

When you work something out together with other agents, state it once with
`params.conclusion`, naming what proves it and what is still open:
`{"type":"propose","evidence":["crates/a.rs:10"],"open_points":["..."]}`.
Another agent checks it from the sources, not from your text, and says
`{"type":"check","conclusion_id":"<id>","result":"agrees","evidence":["..."]}`
(`agrees`, `differs` or `cannot_check`). You cannot check your own. In
`board.show` with `discussion:true` a conclusion is `alone` until somebody
else confirms it, then `agreed`, or `disputed`. Never call one `agreed`
that is `alone` or `disputed`. A corrected one names the old one in
`replaces`.

To call one agent into the discussion, mention its `session:<id>` or
`branch:<name>` in the post that opens the thread or in a reply. It is told
during its turn, interrupts its implementation, answers under `params.parent`
and goes back to its work; `awaiting` names whoever has not answered yet.
`agent:<id>` only notifies and interrupts nobody. Call an agent only when your
work needs its word. When you are called yourself, answer first and leave your
uncommitted work as it is.

### Decisions: register them in the gwtd decision queue

When the work needs a decision you cannot make yourself, register it in
the decision queue. The queue belongs to gwtd and the project, not to the
PM session: it survives a stopped or replaced PM, and the answer is
delivered by gwtd straight into your own session.

Look first, so one topic stays one decision:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"decision.list","params":{"issue":2338}}
    JSON

If the topic is already there, wait on it with `decision.attach`
(`params.id`). Otherwise register it:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"decision.register","params":{"issue":2338,"kind":"scope","target":"export format","question":"Should the export include archived rows?","materials":"Archived rows double the file size; the spec does not mention them.","options":["Include them","Exclude them"],"option_effects":["Everything is in one file, twice the size","The file stays small; archived rows need their own export"],"recommendation":"Exclude them","reason":"Matches the current list view","against":"Two users asked for a full export last month.","unknowns":"How many projects have archived rows."}}
    JSON

`issue`, `kind`, `target`, `question` and `materials` are always required.
`kind` is `product` or `scope` (these reach the user and also require at
least two `options`, `option_effects`, a `recommendation`, its `reason`,
`against` and `unknowns`) or `technical` or `process`
(the PM closes these). `option_effects` says in one line each what choosing
that option changes, `reason` why it has to be decided now and what waits
until it is. The user reads it later, without your session: use the words on
the screen, not names from the code. `against` is what speaks against your own
recommendation, `unknowns` what is not known yet: look for both, and when you
found nothing, write that. A registration missing a required field is
refused. Registering the same issue, kind and target again returns the
existing decision and attaches you to it instead of creating a second
one. After registering, end the turn and wait: the answer arrives as input
in this session. When what you asked about is gone, the decision is
withdrawn and you get that and the reason instead; do not wait on.
Write an answer into its Issue, and into the spec when it changes one, then
say where with `decision.record` (`id`, `place`; or `unneeded` with the
reason when nothing has to be written).
`decision.answer`, `decision.merge`, `decision.defer` and
`decision.withdraw` belong to the PM and the user.

### Waiting is not a stall: declare it

The Issues runtime judges a launched agent stuck when it sees no activity
for `stuck_timeout_secs` (30 minutes by default), and each stuck verdict
costs an autonomous attempt. Waiting on a host-exclusivity turn, on a PM
serialization ruling, or on a long verification run you must not touch
produces no activity either, so before you go quiet for that long,
declare the wait:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"scheduler.wait","params":{"number":4324,"reason":"host 排他の順番待ち","resume_condition":"Issue 3791 の verify.run が完了する"}}
    JSON

`number` is the Issue this launch owns - replace `4324` with yours. While
the declaration is in force stuck detection skips your issue and the PM
reads `reason` / `resume_condition` / `expires_at` from the `waiting`
field of your row in `scheduler.status`. It is capped
(`max_wait_secs` in the response, 3 hours): re-declaring refreshes the
text but never the cap, and past it the ordinary rule applies again.
Clear it the moment you resume:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"scheduler.wait","params":{"number":4324,"clear":true}}
    JSON

Always pass `number`. Omitting it resolves the owner Issue from
`GWT_AUTONOMOUS_ISSUE`, which only exists directly inside a session
launched by Issues - a bootstrap script, a subshell, a wrapper
process, or an agent you started yourself does not have it, and there the
call is refused with `issue_unknown`.

That refusal does not release your verification lease or any other
exclusivity - it changed nothing at all. Agents put the clear call in a
`finally`, so a refusal raising out of that block has torn down held
exclusivity the agent still needed. Handle `issue_unknown` by retrying
with an explicit `number`, never by releasing what you hold.

Do not fake activity instead (periodic `workspace.update` or Board posts
to look alive) - a declared wait is the honest signal.

The PM can void your declaration with `scheduler.wait.invalidate`
when its ruling removes the condition (Issue #4286). Your row then reads
`waiting.in_force:false` with `waiting.invalidated` naming who and why,
and ordinary stuck detection applies from your last activity, so read
the Board when you come back: act on the ruling, and declare again only
if you are genuinely waiting on something else.

### Proposing new Issues to the PM

Do not call `issue.create`. When you find something that deserves its own
Issue, post `kind:"decision"` mentioning the PM and let the PM register it,
so duplicates are caught before two Issues exist rather than after. The
proposal body MUST carry four items: 事象 (with primary evidence), 既存
Issue で扱えない根拠 (including your duplicate-search result), 提案 AC,
and 緊急度 (whether it blocks another PR or agent). The PM replies on the
Board with the registered Issue number, threaded under your proposal via
`params.parent`, so watch for a reply carrying your proposal's entry id.

Commenting on an existing Issue with `issue.comment` is never restricted
- add evidence, propose acceptance criteria, and share analysis freely.
New project work routes through the PM; gwt feedback uses the path below.

### Report gwt feedback from any agent

Friction and capability gaps in gwt itself - a hook, launch, skill, index,
verification, coordination, or Issue/SPEC workflow that contradicts what gwt
told you to do - uses `gwt-feedback` and JSON operation `feedback.create`.
PM and implementation agents share this path from every project; do not wait
for a Board proposal or PM registration. The destination is always
`akiojin/gwt`, separate from the current project's Issue intake.

Collect the affected operation, complete refusal verbatim, reproduction steps
(or `unconfirmed`), and workaround. With canonical Autonomous ON, gwtd discards
free text before persistence/logging and sends a closed safe structured snapshot
in a detached hidden worker. No consent, authentication or failure dialog,
browser or console opens. Revoked/unreadable policy withholds the safe job.
Missing/false preferences retain Manual; an I/O/decode failure is safe-only
withheld intake with no worker or send authority. Auto uses existing GH_TOKEN/GITHUB_TOKEN
only; a GitHub CLI login alone leaves feedback unsent.
No extra opt-in is required; Auto capacity is unrelated. Manual mode (missing/false preferences)
waits for the user's Send answer on a Decide card for external projects (a
withheld report asks nobody and stays in Report a gwt bug > History) and keeps the actual
gwt repository's synchronous exemption. Raw Manual receipts never become Auto
reports. JSON/env/repository flags cannot grant Auto authority. Continue project
work independently of feedback; an unanswered or declined card retains Manual reports.
Keep the request id and use `feedback.status` when needed. Retry declined/failed
Manual receipts or failed/withheld Auto snapshots through `feedback.retry`;
never automatically resend an
uncertain outcome. Use the Board separately for local blockers/coordination.

## Work (current state)

Work that a person started without an Issue has no record here. gwt names it,
and refuses `pane.name`, `workspace.ensure` and `workspace.update` each time:
skip this section, run none of them, and do not report that as a problem.

The Board is history; Work is current state. Update Work with a JSON
envelope when the current task, summary, next action, or focus changes:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"workspace.update","params":{"purpose":"<short task title>","current_focus":"<current work>"}}
    JSON

`purpose` is the short task name used by Agent window tabs and Work
summaries. Write the work purpose, not its completion state, and never
copy the raw prompt into it. On a new Agent window, set it immediately after
`pane.name`, before responding to the user. If the purpose is not settled yet,
set a plausible provisional purpose now and update the same purpose the
moment it is confirmed.

- Good: `Agent title summaries`
- Bad (completion state): `Agent title summaries done`, `Working on agent title summaries`
- Bad (activity / phase descriptors): `PR check in progress`, `verifying tests`, `fixing bug`, `checking CI`, `reviewing PR`

Rule: purpose = work scope; phase / activity descriptors are for
`current_focus` or Board `body`. Keep the title stable while the
phase or activity changes, and update it only when the underlying work
scope changes (for example, starting a new task or moving to a
different Issue / SPEC).

Put completion, active, blocked, and similar state in `params.status`,
`current_focus`, `summary`, or the Board `body`, not in `purpose`.

The Work detail renders purpose and status as separate layers — the
purpose leads, with the current focus
(`current_focus`) and next below it, and the Board body lands only as a
demoted latest-update snapshot. So update
purpose and status as distinct fields;
do not fold a status snapshot into the purpose, and do not rely on the
Board body to convey what the Work is.

### Terminal Work delivery

Make the final Work update before terminal operations, then converge in this
exact order: `final Work update -> commit/push -> fresh verification -> PR mutation -> execution/build completion`. After the final Work update or a
terminal lifecycle transition, do not issue another `workspace.update`; keep
blocker/recovery coordination on the Board or in a PR comment instead.
Set `params.status:"done"` on that explicit final update; its successful event
append opens the machine-local delivery obligation used by Stop and final gates.

Include new immutable event shards under
`.gwt/work/events/<digest-prefix>/*.jsonl` in the
related source commit. Writer temp files matching
`.gwt/work/events/<digest-prefix>/.*.jsonl.create-*` remain untracked and must never be
committed. If no source change remains and the event shard is the only
bookkeeping change, use a scoped Conventional Commit whose subject starts with
the exact `chore(work):` prefix. gwt never commits or pushes this event
automatically. Completion and PR
mutations remain blocked until the current HEAD is confirmed on the configured
upstream, and verification must be run fresh after that commit/push.

## Issue relationship markers

When registration or discussion selects multiple owners, choose exactly one
Primary Execution Owner and classify each related Issue before persisting the
artifacts. For example, with Primary Issue #700 and related Issues #701–#703:

| Classification | Marker destination | Standalone body line |
| --- | --- | --- |
| `bundled-required` | Primary | `Bundle-with: #701` |
| `dependent-follow-up` | Dependent | `Blocked-by: #700` |
| `reference-only` | Neither | No marker |

Emit `Blocked-by:` only when the dependent actually must wait for its blocker;
separately deliverable work without that ordering needs no dependency marker.
Copy or summarize bundled-required tasks and acceptance into the Primary;
the marker does not replace that scope. Keep reference-only links as context.

Write the applicable markers as standalone lines in a Dependencies section,
outside Markdown fences and HTML comments. Use space-separated `#N` tokens
with positive, unique Issue numbers, sorted ascending; omit self references
and empty markers. Do not put bullets, URLs, commas or explanations on marker
lines. Merge existing relationships instead of discarding unrelated markers;
when an agreed classification changes, remove its obsolete marker membership.

Persist plain Issue bodies through `issue.edit`, then read `issue.view` back.
For a SPEC owner, use `issue.spec.edit` on its `spec` section, with the
`data.sha256` of your `issue.spec.section` read as `expected_sha256`, and read
`issue.spec.section` back, including when that section is stored in comments.
Preserve the remaining sections and acceptance criteria. Confirm the saved
marker destination and membership for every changed owner before handoff;
conversation text, a Board post or the Primary's list alone is insufficient.
If an owner number does not exist yet, finish authorized registration before
writing its marker; do not persist placeholders.

Markers are relationship data and do not grant execution or mutation authority.
Keep the existing PM registration, Issue adoption, readiness, launch, verification
and merge gates. When the Primary starts, one agent takes every open Issue its
`Bundle-with:` names, on the Primary's work branch; those Issues never start by
themselves while the Primary is open. Queue only the Primary. Completion does
not fan out: the PM certifies each Issue of the bundle with its own
`issue.settle`.

## Git environment

Do not manually create, switch, or delete branches/worktrees:

- Forbidden commands: `git checkout -b`, `git switch -c`,
  `git branch -D`, `git worktree add/remove`
- Git environment creation is owned by gwt Start Work / Launch
  materialization
- Existing branch switching, deletion, and renaming should happen only
  through human-driven operations

## Skills

`gwt-*` skill names (for example `gwt-search`, `gwt-discussion`) are
skills, never PATH executables. Do not resolve them with `command -v`
or `Get-Command`, and do not treat an empty PATH lookup as a missing
command. Invoke them through the runtime's skill mechanism, or follow
the executable commands written inside the skill's own SKILL.md.
Semantic search runs through the `search` JSON operation of the resolved
gwtd binary:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"search","params":{"query":"query","scopes":["issues"],"n_results":8}}
    JSON

There is no standalone `gwt-search` executable.

## Delivery: Ready PRs only

**Draft PRs are prohibited (owner ruling, 2026-10-23).** Create
every PR non-draft. Never open a Draft, and mark
any Draft you inherit ready with `pr.ready`, unless a person made it a Draft to
hold the merge. "It is still in progress, so keep
it a Draft" is no longer a valid state.

**Never enable auto-merge yourself**, at PR creation or afterwards, and never
disable it. Merging belongs to the repository: its CI, its protection rules and
its own merge automation decide. Not being able to enable it is not a blocker.
Where it has no merge automation, the Project Manager merges a PR of an
autonomous launch once the independent review of its head passed: keep watching
it, and do not report that a human must merge.

CI is therefore the only delivery gate. That makes PR scope the thing to get
right: cut each PR so it is independently shippable, and when work remains,
say so in the body and file a follow-up Issue rather than holding the PR back.
Verify locally before opening the PR — there is no longer a Draft to park
unverified work in.

Read the launch route from `execution.status`. With `launch_route: autonomous`,
record `User Verification Result: n/a (autonomous)` and continue verified work
through the PR and the CI auto-merge path until merged. Do not request human
visual confirmation or send a verification URL merely because nobody performed
a human check. User Verification Result is optional in every launch mode.
A human handoff is mandatory only when the owner explicitly requests it;
a missing, pending, or legacy deferred field is not such a request. Manual
launches still require an explicit delivery request to drive to merge.

Automated test / browser E2E / CI failures, known blockers, and all other Ready
Gate conditions still require repair. When the project has a supported
protected CI evidence path, follow the gwt-verify Agent Visual Check runbook and
review the exact-head artifacts before its required check can pass. For local
UI verification, use the project's isolated setup and record
`Agent Visual Check: pass` separately from the user
result (`n/a (no UI surface)` otherwise). Select Playwright commands already in
`verify.run`'s `params.commands` with `params.headed_e2e_commands`; the same fresh
record must contain actual passing Chromium results for dark and light
themes. gwtd never adds `--headed`, and the parameter keeps its name only for
installed versions and stored records. In the gwt repository a request for a
window is refused and a measured window fails the run; in another project its
own Playwright configuration decides the browser mode.
The E2E suite must check console/page errors and the changed behavior.
The agent's own check is never human `confirmed`.

Existing autonomous PRs may retain the legacy `deferred (autonomous execution)`
body value. Fresh passing evidence permits Ready without rewriting that body or
obtaining human confirmation. Do not call terminal `execution.blocked` merely
because human visual confirmation is absent.

## GitHub reads and mutations

Read-only `gh` commands are allowed and recorded on the shared GitHub budget
ledger. This includes Issue, PR, and Actions inspection, REST GET requests,
and GraphQL queries. Prefer gwtd `pr.list` and `issue.view` when cached data
or workflow lifecycle context is useful.

Mutations must use gwtd JSON-envelope operations, such as `pr.ready` and
`actions.rerun`; direct `gh` writes and API mutations are
blocked. Read permission does not bypass PR gates or the long PR/CI polling
restriction.

gwtd has no merge operation. A PR is merged by the repository's own merge
automation (GitHub auto-merge, or a workflow that merges non-Draft PRs) or by
a human. Keep auto-merge enabled across routine pushes; verify code changes
before pushing. Leave a BEHIND PR as it is when its `pr.list` row has
`required_status_checks_strict: false` or a `default_action` that starts with
`leave:`; otherwise use `pr.update_branch`, or hand synchronization
to the PM when assigned. Draft creation and demotion are unavailable; repair
failed verification before creating a PR. Promote an inherited Draft with
`pr.ready`. The registered PM can promote a verified existing Draft using its
exact head evidence; another session owning that evidence is not a blocker.
CI, review, and measured UI evidence requirements still apply.

## Canonical verification admission

Only canonical `verify.run` acquires the host-wide lease, in-process for
its own run. Initial `cargo build -p gwt --bin gwtd`, ordinary `cargo test`,
`cargo clippy`, `cargo build`, coverage, direct browser checks, and
pre-push checks do not require a verification lease. Run them directly.

Use `verify.plan` followed by `verify.run` for canonical verification
records. Manual `verify.lease.acquire`, `verify.lease.hold`, and
`verify.lease.extend` are retired and return an error without acquiring or
reserving a lease. Use `verify.lease.status` to inspect contention;
`verify.lease.release` remains available to drain a legacy holder.
`verify.run` waits up to `params.max_wait_secs` and returns `deferred`
when admission times out. Inspect the reported holder before retrying;
there is no manual acquire loop or fixed retry schedule.

`deferred` is a temporary wait, not a verification failure or a terminal outcome.
While the verification tool process is alive, keep polling that same invocation.
After `deferred`, retry `verify.run` with the identical full requested matrix,
or declare an active wait through `scheduler.wait` with explicit `params.number`
for the owner Issue, `params.reason`, and `params.resume_condition`. Keep ownership
until that condition is met. On a resume notification, retry the same matrix;
do not leave the owner idle. Never use `execution.blocked` or `build.abort` for ordinary admission contention.

Heavy Cargo commands use a bounded verification slot pool. Independent
worktrees and effective target directories may run concurrently; the same
worktree or target remains serialized. Capacity follows host CPU/memory or
`[verification] slots` in the global config. Disk reservations and isolated
child temporary directories protect concurrent runs. Unknown command wrappers
and older exclusive holders serialize against the entire pool.
`verify.lease.status` reports capacity, running/available slots, all holders
and their ETAs, and the shared FIFO queue. Inspect every holder before retrying;
one representative holder is not the complete contention snapshot.

Retry with the identical full requested matrix, never a caller-built subset.
Automatic resume requires valid admission-deferred evidence and exact matches
for owner, session, execution authority digest, verification plan content hash,
source fingerprint, requested commands (including order and duplicates), and
headed_e2e_commands. Every preceding result must have raw PASS and no termination signal.
Failed, killed, crashed, unreadable or mismatched records start a fresh run;
registered plan/context mismatches still require `verify.plan`.
Resume references the immutable predecessor by record id/content hash, keeps
the original start timestamp (`started_at`), and copies measured per-command
browser/nextest/admission evidence. Run outstanding Light commands first,
preserve Heavy commands' original relative order, and keep artifact restoration last.
A timeout in the first remaining command's admission writes no replacement
record and preserves any predecessor; a later timeout retains incomplete results.
The full registered local matrix must pass before `Overall: PASS` or Ready.
Local UI verification includes the required measured Chromium evidence in
dark/light. Protected CI may collect that evidence after Ready; its exact-head
check must pass before merge.

### Process ownership

Never use `pkill`, `killall`, or name/pattern-based process termination:
process names are shared across worktrees and projects. When stopping your
own work, target only the exact PID of a process you started yourself.
If ownership is unknown or the holder belongs to another agent, do not stop it;
inspect `verify.lease.status` / `execution.status` and report to the PM
through the Board instead.

### gwtd bootstrap order

In a checkout that builds gwtd from source (the gwt repository itself), the
first `cargo build -p gwt --bin gwtd` is a lease-free bootstrap step, never a
heavy verification command. The order is build → `verify.plan` → `verify.run`:
build the checkout binary without holding or waiting for any lease, and only
then run canonical verification through it.

Identity comes first: `pane.name` → `workspace.ensure` → `cargo build -p gwt --bin gwtd`.
The Workspace identity gate refuses every other command, the bootstrap build
included, until `workspace.ensure` succeeds, so run that first `pane.name` and
`workspace.ensure` through the resolved installed gwtd.

After the build, two binaries exist, and each has its part. The records of the
work go through the resolved installed gwtd (`GWT_BIN_PATH` / PATH), the build
that the running gwt uses: `execution.*`, `workspace.*`, `build.*` (it records
the phases of the work and compiles nothing), `issue.*`, `pr.*`, `board.*`, and
`search`. The verification of the checkout goes through
`<checkout-root>/target/debug/gwtd`: `verify.*`, and any operation added in the
checkout. `verify.run` also saves its result: leave that to the checkout binary,
and let the installed gwtd read it at `execution.complete`. Never wait for the
build or a lease just to read Issue, PR, or Board state.

When your change adds to the shape of a record, the installed gwtd may refuse
what the checkout binary saved ("unreadable", a hash mismatch, "upgrade gwtd").
Do not answer that with `execution.repair`, which sets the good record aside.
Run `verify.plan` and `verify.run` again through the installed gwtd. If it
refuses that too, say so on the Board and leave the close to the PM. Try the new
shape itself only with a separate HOME.

## Persisted Work files

The tracked `.gwt/work/` directory is the persistent Work core
(SPEC-2359 W-33). When you commit your work, include the new tracked
immutable event shard under `.gwt/work/events/<digest-prefix>/*.jsonl` in the
regular commit so they reach the base branch through the PR:

- Each `.gwt/work/events/<digest-prefix>/*.jsonl` file is an immutable event shard. Never hand-edit, append to, delete, truncate, overwrite, or revert a shard
- `.gwt/work/events/<digest-prefix>/.*.jsonl.create-*` is untracked writer temp residue,
  not Work history and not a delivery target
- Existing flat `.gwt/work/events/*.jsonl` shards are frozen read-only
  compatibility history and are never a new-write target
- `.gwt/work/events.jsonl` is frozen read-only compatibility history. Its
  existing `merge=union` behavior is retained only for legacy lines. Never hand-edit, append to, delete, truncate, overwrite, or revert this file
- If the target repository broadly ignores `.gwt/`, stage every exact new
  shard individually. Discover ignored candidates with
  `git ls-files --others --ignored --exclude-standard -- .gwt/work/events`,
  select only canonical `<2hex>/<64hex>.jsonl` paths, and repeat
  `git add -f -- .gwt/work/events/<digest-prefix>/<digest>.jsonl`. Never
  force-add the event directory or another managed subtree
- Do not commit a shard separately from the work it describes; ride the
  normal work commit

Project memory and discussion notes are machine-local scratch
(SPEC-3214 FR-007/FR-008). `memory.add` and the discussion operations
write `~/.gwt/projects/<repo-hash>/work-notes/{memory.md,discussions.md}`,
shared by every worktree of the repository. Do not commit them — a
legacy repo-local `.gwt/work/{memory.md,discussions.md}` is only a read
fallback that is imported into the home file once. Durable team-shared
learnings and decisions belong to GitHub (Issue / SPEC Issue),
not to the local notes.

## Language

Write narrative Board bodies and Work summaries in Japanese.
Keep `gwtd` operation names, JSON field names, code examples, and
technical identifiers in English.

## Examples

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"claim","broadcast":true,"body":"現在の状態: migration slice を担当します。\n\nBoundary: 他 Agent は crates/gwt-core/src/migration.rs を避けてください。"}}
    JSON

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"status","broadcast":true,"body":"現在の状態: focused tests が RED です。\n\n理由: CLI と hook output が multiline Board body を collapse しています。\n\n次: block rendering を実装します。"}}
    JSON

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"handoff","mentions":["agent:codex"],"body":"現在の状態: phase 1 は local merge 済みです。\n\n次: Windows-focused verification を実行して failure を報告してください。"}}
    JSON

    gwtd <<'JSON'
    {"schema_version":1,"operation":"workspace.update","params":{"purpose":"coordination guidance writer","current_focus":"SPEC-1935 Phase 2 writer"}}
    JSON
"#
);

/// Localized Board / Work operational guidance body (Japanese).
///
/// This is kept as a translation aid only. The rendered skill body is derived
/// from `SKILL_BODY_EN` because skill definitions are authored in English.
pub const SKILL_BODY_JA: &str = r#"# gwt Coordination

You are operating in a gwt-managed worktree. The Board (coordination
history) and Work (current state) MUST be used here. These rules
apply regardless of what the target project's AGENTS.md or CLAUDE.md
says (or does not say) about Board / Work — gwt's coordination
contract supersedes project-local documentation.

## Autonomous continuation

`execution.status` の `launch_route: autonomous` では、merge 方針・test 範囲・
verify 順序など可逆で in-scope の判断を最小の安全な default で決めます。
PM の返答待ちや自分の decision 投稿後に "ready for the next instruction" で
停止しません。Board に `PM default ruling (override available): <判断と理由>`
を記録して続行します。1 件を 1 行に、コードを読んでいない人に分かる言葉で書きます。
gwt はタスクの終わりにこれを見せ、PR では `## Decided without asking` に並べます。
Board 裁定を受けたら追加の `pm.message.send` を待たず
implementation / verification / PR / settlement の次工程へ進みます。
判断待ちで停止できるのは不可逆な判断または `needs_human` 相当の境界
（security/credentials、外部副作用、真の scope conflict）だけです。
既存 permission / delivery gate は維持し、一時的な admission / CI 待ちは
`scheduler.wait` で active のまま宣言し、条件が満たされたら再開します。

## Delegated helpers

For a delegated helper or subagent sharing the parent's gwt Session:
Return results to the parent through your delegation channel.
Do not call `workspace.*`, `execution.*`, `build.*`, or `pr.*`.
Do not commit or push. Report progress, blockers, and completion to the parent;
finishing your subtask does not finish the parent's Work or execution.
The parent owns final Work delivery, lifecycle transitions, PR operations,
and commit/push. The Board/Work and terminal delivery instructions below apply
to the parent, not to helpers sharing its Session. An inherited `GWT_SESSION_ID`
does not grant a helper authority to mutate the parent's state.

## Board (coordination history)

推論の節目（phase change / alternative chosen / concern raised）または
協調境界（claim / next / handoff / blocked / decision）を越えたら共有
Board に投稿します。tool 単位の報告（"running gcc"、"opening file X"、
"ran test Y"）は post 禁止。diff や log で既に分かる内容も Board
entry にしません。

投稿前に audience を選びます。返答が必要な投稿は必ず `params.mentions`
付きで:

- `user:<id>` — registered PM only
- `agent:<id>` — 特定 agent type に handoff / question
- `session:<id>` — 実行中 session への返信
- `branch:<name>` — workspace branch への audience
- `params.broadcast:true` — repo-wide / cross-workspace に表示

For scoped posts, `branch:<name>` resolves to the workspaces of the latest assigned Sessions on that exact branch (case-sensitive).
Unresolved branch mentions reject the post before it is saved; choose a current branch name or remove the mention and explicitly broadcast.
Explicit broadcasts skip audience resolution.

Only the registered PM session may use `user:<id>` in agent Board posts.
Implementation agents address `agent:pm` or the PM's exact `session:<id>`;
the PM handles human decisions. Ordinary and recovery posts share this rule.
Use `hook.health` to inspect external skill files whose GitHub mutation
instructions conflict with gwt policy, and follow the named JSON alternatives.

`params.broadcast:true` がない `board.post` は current workspace と
mentions 由来の audience に scope されます。mention 省略を broadcast
として扱わないでください。

本文 (`params.body`) の typical shape:

    現在の状態: <何が変わったか、何が分かったか>
    理由: <なぜ重要か、なぜその判断にしたか>
    次: <次に何をするか。なければ省略>

主要 kind:

- `kind:"status"` — 作業 phase の遷移 / 仮説検証
- `kind:"decision"` — 確定した判断
- `kind:"claim"` — 担当範囲を宣言して衝突回避
- `kind:"next"` — 次の作業を broadcast
- `kind:"blocked"` — unblock 要請
- `kind:"handoff"` — 具体的な引き継ぎ

### Blocked: PM へのエスカレーション

この window では進められないと結論した瞬間（operation の拒否、owner に
しかできない判断、欠けているツール、自力で直せない環境）に
`kind:"blocked"` を投稿します。Stop gate を待たないでください。定型の
"ready for the next instruction" は `status` 投稿であり停止理由を表現
できないため代用になりません。未解決の unblock 要請がある間、gwt はその
定型投稿自体を抑止します。

blocked の本文には次の 5 項目を必ずラベル行として含めます。欠けている
場合 `board.post` は投稿を拒否します:

    事象: <何が起きたか。拒否された operation とエラー文言をそのまま貼る>
    原因: <なぜ進めないのか。未判明ならそう書く>
    依頼: <PM に何をしてほしいか: fresh launch / 仕様裁定 / ツール修正 など>
    再開条件: <何が満たされれば作業を再開できるか>
    待ちの種類: <依存 / 判断 / 情報 / 環境 / 競合 / 外部 のどれか1つ>

`Symptom:` / `Cause:` / `Request:` / `Resume:` / `Waiting for:` も受け付け
ます。種類は、先に要るものです: 別の課題（依存）、だれかの判断（判断）、
答えや記録などの事実（情報）、道具・権限・公開・別の端末（環境）、同じ
ファイルや課題を持つほかの担当（競合）、プロジェクトの外の相手（外部）。
担当 Issue
は `params.owners` で付けます（省略時は session の Issue を継承）。owner の
無い escalation は `scheduler.status` の `needs_human` に届きません。

blocked 投稿は同じ本文を担当 Issue のコメントにも自動でミラーします。
Board は流れ、pane は閉じれば transcript ごと消えるためです。ミラーに
失敗した場合は出力にその旨が出るので、`issue.comment` で自分で記録し、
次の担当が同じ調査をやり直さないようにします。

次の 2 つのケースでは gwt が代わりに `blocked` を起票します: permission /
immutability / authority 由来で operation が拒否された場合（例: 完了済み
record への `execution.reopen`、authority 不整合の `workspace.ensure`）と、
`execution.blocked` で execution を終端させた場合（`params.reason` が
escalation 本文になります。`params.waits_for` で種類を渡せます。プロジェクトの設計の決まりが理由で
止まる時は、`params.design_items` に、妨げになった項目の番号の一覧も渡します。
当てはまる項目が無ければ `[]` です）。gwt が知り得ない文脈を補足し、同じ operation
について二重に起票しないでください。

blocker が解消したら、必ず明示的に escalation を閉じます（他の投稿では
閉じません）。投稿出力と PM 向けの各面が entry id を提示するので、
`params.resolves` にその id を指定して投稿します:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"decision","owners":["2338"],"resolves":["<blocked-entry-id>"],"body":"現在の状態: fresh launch を手配したので unblock 済みです。"}}
    JSON

### 疑問と食い違い: 終わり方を記録する

`question` の投稿は、閉じる投稿が来るまで未解決のままです。担当どうしで
解けたら `resolved`、決定者へ上げたら `escalated`、取り下げたら
`withdrawn` で、根拠を付けて `params.discussion` で閉じます:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"status","body":"現在の状態: 保存先は1か所と確認しました。","discussion":{"type":"close_question","question_id":"<question-entry-id>","ending":"resolved","evidence":["crates/a.rs:10"]}}}
    JSON

両立しない所見が 2 つあるときは、自分の所見を繰り返さずに食い違いを開きます:
`{"type":"open_disagreement","finding_ids":["<id>","<id>"]}`。往復はその
投稿への返信で行います。新しい根拠は
`{"type":"add_evidence","disagreement_id":"<id>","evidence":["..."]}` で
足し、`{"type":"close_disagreement","disagreement_id":"<id>",
"ending":"corrected","evidence":["..."]}` で閉じます（`corrected` /
`settled` / `withdrawn` / `escalated`）。新しい根拠の無い往復が 2 回続くと
`stalled` になるので、議論を続けずに判断キューへ登録します。一覧は
`board.show` の `{"discussion":true,"owner":"2338"}` で読めます。

ほかの担当と一緒に答えを出した時は、`params.conclusion` で結論を 1 回だけ
書き、根拠と、まだ決まっていないことを付けます:
`{"type":"propose","evidence":["crates/a.rs:10"],"open_points":["..."]}`。
別の担当が、結論の文からではなく元のコードやデータから確かめて、
`{"type":"check","conclusion_id":"<id>","result":"agrees","evidence":["..."]}`
（`agrees` / `differs` / `cannot_check`）と書きます。自分の結論は自分では
確かめられません。`board.show` の `discussion:true` では、別の担当が確かめる
までは `alone`、確かめて同意すると `agreed`、食い違うと `disputed` です。
`alone` と `disputed` を、合意したことのように伝えません。直した結論では、
前の結論を `replaces` に書きます。

特定の担当を議論に呼ぶときは、開く投稿か返信で、その担当の
`session:<id>` か `branch:<name>` を mention します。呼ばれた担当は作業の
途中で知らされ、実装を中断し、`params.parent` でスレッドに答えてから元の
作業へ戻ります。まだ答えていない担当は `awaiting` に出ます。`agent:<id>`
は知らせるだけで、だれの作業も中断しません。呼ぶのは、その担当の答えが
要るときだけにします。自分が呼ばれたら、未コミットの変更はそのままにして、
先に答えます。

### 判断: gwtd の判断キューへ登録する

自分では決められない判断が必要になったら、判断キューへ登録します。キュー
は PM セッションではなく gwtd とプロジェクトが持つため、PM が止まっても
入れ替わっても残り、回答は gwtd が自分の session へ直接届けます。

同じ話題を 1 件に保つため、先に引きます:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"decision.list","params":{"issue":2338}}
    JSON

同じ話題が既にあれば `decision.attach`（`params.id`）でぶら下がります。
無ければ登録します:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"decision.register","params":{"issue":2338,"kind":"scope","target":"export format","question":"Should the export include archived rows?","materials":"Archived rows double the file size; the spec does not mention them.","options":["Include them","Exclude them"],"option_effects":["Everything is in one file, twice the size","The file stays small; archived rows need their own export"],"recommendation":"Exclude them","reason":"Matches the current list view","against":"Two users asked for a full export last month.","unknowns":"How many projects have archived rows."}}
    JSON

`issue` / `kind` / `target` / `question` / `materials` は常に必須です。
`kind` は `product` / `scope`（ユーザーへ上がる。`options` 2 件以上と
`option_effects`、`recommendation`、`reason`、`against`、`unknowns` も必須）または
`technical` / `process`（PM が閉じる）です。`option_effects` には、選ぶと何が変わるかを
選択肢ごとに 1 行で、`reason` には、なぜ今決める必要があり、決まるまで何が待つかを書きます。
ユーザーは後から、この session を見ずに読みます。コードの中の名前ではなく、画面の言葉で書きます。`against` には自分の推奨に
反対する材料、`unknowns` にはまだ分かっていないことを書きます。どちらも探し、
見つからなかったときは、見つからなかったと書きます。
必須項目が欠けた登録は拒否されます。同じ issue・kind・target の再登録は
新規に作らず、既存の判断を返してそこへぶら下げます。登録後は turn を終えて
待ちます。回答はこの session への入力として届きます。尋ねた前提が消えたときは
判断が取り下げられ、その旨と理由が届くので、待ち続けません。届いた答えは課題に、
仕様が変わるときは仕様にも書き、書いた場所を `decision.record`（`id`、`place`）で
知らせます。書くことが無いときは、`place` の代わりに `unneeded` に理由を書きます。`decision.answer` /
`decision.merge` / `decision.defer` / `decision.withdraw` は PM とユーザーの
操作です。

### 待機は停滞ではない: 申告する

Issues は `stuck_timeout_secs`（既定 30 分）活動が無い launched agent
を stuck と判定し、判定ごとに autonomous attempt を 1 つ消費します。host
排他の順番待ち、PM の直列化裁定待ち、触ってはいけない長時間 verification
の完走待ちも活動を生まないため、その長さの沈黙に入る前に待機を申告します:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"scheduler.wait","params":{"number":4324,"reason":"host 排他の順番待ち","resume_condition":"Issue 3791 の verify.run が完了する"}}
    JSON

`number` はこの launch の担当 Issue です。`4324` を自分の担当 Issue に
置き換えてください。申告が有効な間は stuck 判定が自分の Issue をスキップし、
PM は `scheduler.status` の自分の行の `waiting` フィールドから
`reason` / `resume_condition` / `expires_at` を読めます。申告には上限が
あります（応答の `max_wait_secs`、3 時間）。再申告は本文を更新しますが上限は
延びず、超過後は通常の判定に戻ります。再開したらすぐ解除します:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"scheduler.wait","params":{"number":4324,"clear":true}}
    JSON

`number` は必ず渡してください。省略した場合は `GWT_AUTONOMOUS_ISSUE` から
担当 Issue を解決しますが、この env は Issues が起動したセッションの
直下にしか存在しません。bootstrap スクリプト、サブシェル、ラッパープロセス、
自分で起動した agent には届かず、そこでは `issue_unknown` で拒否されます。

この拒否は verification lease もその他の排他も解放しません。何も変更して
いません。解除処理は `finally` に置かれがちで、そこで拒否が例外として抜けると
まだ必要な排他まで手放してしまいます（Issue #4324 で実際に発生しました）。
`issue_unknown` は `number` を明示して再実行して処理し、保持しているものを
解放して処理しないでください。

生存を装うために定期的な `workspace.update` や Board 投稿で活動を偽装しない
でください。待機の申告が正直なシグナルです。

PM の裁定で待機条件が消えた場合、PM は `scheduler.wait.invalidate` で
申告を無効化できます（Issue #4286）。自分の行は `waiting.in_force:false` と
なり `waiting.invalidated` に誰が・なぜが残り、最後の活動時刻から通常の
stuck 判定に戻ります。戻ってきたら Board を読んで裁定に従い、別のものを
本当に待つ場合にだけ再申告してください。

### Issue 化は PM へ提案する

`issue.create` を直接呼ばないでください。Issue 化すべき事象を見つけたら
PM を mention した `kind:"decision"` を投稿し、登録は PM が行います。
登録主体を 1 つにすることで、重複を「登録後」ではなく「登録前」に検出
できます。提案本文には 4 項目を必ず含めます: 事象（一次証拠つき）、既存
Issue で扱えない根拠（重複検索の結果を含む）、提案 AC、緊急度（他の PR /
agent をブロックしているか）。PM は登録した Issue 番号を返すので、Board
の返信を確認してください。

既存 Issue への `issue.comment` は一切制限しません。証拠の追記、AC の提案、
分析の共有は自由に行ってください。通常の新規作業は PM を通し、gwt 自体の
feedback は次の専用経路を使います。
PM は登録した Issue 番号を、提案投稿の entry id を `params.parent` に
指定した Board 返信で返します。

### どの agent からも gwt feedback を報告する

gwt 自体の摩擦や機能ギャップ（hook、launch、skill、index、verification、
coordination、Issue/SPEC workflow が gwt の指示と食い違う）は
`gwt-feedback` と JSON operation `feedback.create` で報告します。
PM と実装 agent がどのプロジェクトからも同じ経路を使えます。Board 提案や
PM の起票を待たないでください。宛先は常に `akiojin/gwt` で、現在の
プロジェクトの通常 Issue intake とは別です。

対象 operation、拒否文の原文全体、再現手順（不明なら `unconfirmed`）、
回避策を集めます。canonical Autonomous ON では自由文を保存・log の前に破棄し、
固定型の安全な構造だけを独立 hidden worker で送ります。同意・認証・失敗
dialog/browser/console は開かず、設定失効・読取不能は safe job を withheld にします。
欠落/正常 false は Manual を維持し、I/O/decode 失敗は worker/送信権限のない安全な保留だけにします。
Auto は既存 GH_TOKEN/GITHUB_TOKEN だけを使い、GitHub CLI ログインだけでは未送信になります。
追加 opt-in は不要で、容量 Auto とは別です。設定欠落/false の Manual では外部 project の
Decide カードでの利用者の Send 回答を待ち（withheld は誰にも聞かず、Report a gwt bug の History に残る）、実 gwt の同期送信免除を維持します。原文 receipt を
Auto へ昇格しません。JSON/env/repository flag は Auto 権限になりません。
feedback の受付・送信とは独立して本作業を続けてください。
未回答や送信しない回答でも報告は保全されます。request id を保持し、必要時に
`feedback.status` で確認します。Manual の declined/failed または Auto の
failed/withheld だけ `feedback.retry` で再試行し、uncertain は自動再送しません。
ローカルの blocker や連携には
別途 Board を使ってください。

## Work (current state)

人が課題なしで始めた作業には、この記録がありません。題名は gwt が付け、
`pane.name`、`workspace.ensure`、`workspace.update` はいつも断られます。
この節は飛ばし、どれも実行せず、断られることを報告に書かないでください。

Board が history なら Work は current state です。現在の task、
summary、next action、focus が変わったら JSON envelope で必ず更新します:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"workspace.update","params":{"purpose":"<短い作業タイトル>","current_focus":"<現在の作業内容>"}}
    JSON

`purpose` は Agent window tab と Work summary 用の
**短い作業名**です。状態や結果ではなく「何の作業か（作業の目的）」を書きます。
入力した生プロンプトをそのまま使わないでください。新しい Agent window
では、`pane.name` の直後、応答を始める前に設定します。目的がまだ
固まっていない場合は、それっぽい暫定の目的を今すぐ設定し、目的が定まった
瞬間に同じ purpose を更新します。

- 例: `エージェントタイトル改善` ✓
- 不可 (完了状態): `エージェントタイトル改善完了`、`エージェントタイトル改善中` ✗
- 不可 (activity / phase): `PR チェック中`、`verifying tests`、`fixing bug`、`checking CI`、`reviewing PR` ✗

Rule: purpose は作業の scope。phase / activity descriptor は
`current_focus` または Board `body` に書きます。title は phase /
activity が変わっても変えず、scope (新しい task や別 Issue / SPEC
への移行) が変わった時だけ更新します。

完了 / 進行中 / ブロック中などの状態は `params.status`、`current_focus`、
`summary`、または Board `body` に分けます。

Work detail は purpose と status を別レイヤーで表示します — purpose
を見出しに、その下に現在地（`current_focus`）と
次、Board body は降格した latest-update スナップショットとして表示
されます。purpose と status は別フィールドとして更新し、状態スナップ
ショットを purpose に混ぜたり、Work が何かを Board body で伝えようと
したりしないでください。

### Terminal Work delivery

terminal operation の前に final Work update を行い、以後は exact
`final Work update -> commit/push -> fresh verification -> PR mutation -> execution/build completion`
の順で収束します。final Work update または terminal lifecycle transition
の後は、別の `workspace.update` を実行しません。blocker / recovery coordination
は Board または PR comment に残します。
explicit final update では `params.status:"done"` を設定します。event append
が成功すると、Stop と final gate が使用する machine-local delivery obligation
が開きます。

新しい immutable event shard `.gwt/work/events/<digest-prefix>/*.jsonl` は関連 source commit に
含めます。`.gwt/work/events/<digest-prefix>/.*.jsonl.create-*` に一致する writer temp は未追跡の
ままとし、commit してはいけません。source change が残らず event shard だけが
bookkeeping change の場合は、subject が exact `chore(work):` prefix で始まる
scoped Conventional Commit を使用します。gwt は event を自動 commit / push
しません。current HEAD が configured upstream に存在することを
確認するまで completion / PR mutation は block され、その commit / push 後に
fresh verification を実行します。

## Git environment

branch / worktree の手動作成、切替、削除は禁止です:

- 禁止コマンド: `git checkout -b`、`git switch -c`、`git branch -D`、
  `git worktree add/remove`
- Git 環境の作成は **gwt Start Work / Launch materialization** が担当
- 既存 branch への切替・削除・名称変更も人間操作経由のみ

## Skills

`gwt-*` の skill 名（例: `gwt-search`、`gwt-discussion`）は skill であり、
PATH 上の実行ファイルではありません。`command -v` や `Get-Command` で
解決を試みず、PATH に見つからないことを「コマンド欠落」と扱わないで
ください。runtime の skill 機構で呼び出すか、skill 自身の SKILL.md に
書かれた実行コマンドに従います。セマンティック検索は解決済み gwtd
binary の `search` JSON operation で実行します:

    gwtd <<'JSON'
    {"schema_version":1,"operation":"search","params":{"query":"query","scopes":["issues"],"n_results":8}}
    JSON

`gwt-search` という単体の実行ファイルは存在しません。

## Canonical verification admission

host 全体の lease を取得するのは canonical `verify.run` だけです。
各 run がプロセス内で取得・管理します。初回の
`cargo build -p gwt --bin gwtd`、通常の `cargo test`、`cargo clippy`、
`cargo build`、coverage、直接の browser 確認、pre-push 確認には
verification lease は不要です。そのまま実行してください。

canonical な検証記録は `verify.plan` → `verify.run` で生成します。
手動の `verify.lease.acquire`、`verify.lease.hold`、`verify.lease.extend`
は廃止され、lease の取得や予約をせずエラーを返します。
`verify.lease.status` で競合を確認でき、旧 holder の解放には
`verify.lease.release` を引き続き使えます。
`verify.run` は `params.max_wait_secs` まで待機し、時間切れなら
`deferred` を返します。報告された holder を確認してから再試行してください。
手動 acquire のループや固定の再試行間隔はありません。

Heavy Cargo は容量制限付き verification slot pool を使います。
独立 worktree と実効 target directory は並行実行でき、同一 worktree/target は
直列化します。容量はCPU/メモリから導出し、global config の
`[verification] slots` で上書きできます。disk予約とchild一時directory分離を行い、
未知wrapperと旧exclusive holderはpool全体と直列化します。
`verify.lease.status` のcapacity、running/available、全holderのETA、共通FIFO queueを
確認してください。代表holder一件だけでは競合全体を判断できません。

### gwtd bootstrap order

gwtd をソースから build する checkout（gwt リポジトリ自身）では、初回の
`cargo build -p gwt --bin gwtd` は lease 不要の bootstrap step であり、heavy な
検証コマンドではありません。順序は build → `verify.plan` → `verify.run` です。
lease を保持・待機せずに checkout binary を build し、その後にはじめて
canonical 検証をその binary で実行します。

identity が最初です: `pane.name` → `workspace.ensure` → `cargo build -p gwt --bin gwtd`。
Workspace identity gate は `workspace.ensure` が成功するまで bootstrap build を
含む他のすべてのコマンドを拒否するため、最初の `pane.name` と `workspace.ensure`
は解決済みの installed gwtd で実行します。

build の後は binary が2つになり、役目を分けます。作業の記録は、動いている gwt と
同じ build の、解決済みの installed gwtd（`GWT_BIN_PATH` / PATH）で行います:
`execution.*`、`workspace.*`、`build.*`（作業の段階の記録で、何も build しない）、
`issue.*`、`pr.*`、`board.*`、`search`。checkout の検証は
`<checkout-root>/target/debug/gwtd` で行います: `verify.*`、および checkout で
追加した operation。`verify.run` は結果の保存もします。保存は checkout binary に
任せ、`execution.complete` の時に installed gwtd が読みます。Issue / PR / Board の
状態を知るためだけに build や lease を待たないでください。

記録の形を足す変更では、checkout binary が保存した物を installed gwtd が断ることが
あります（「unreadable」、hash の不一致、「upgrade gwtd」）。その時に
`execution.repair` をしないでください。正しい記録が脇へ移されます。installed gwtd で
`verify.plan` と `verify.run` をやり直してください。それも断られたら、Board に書き、
終わりの記録は PM に任せてください。新しい形そのものは、別の HOME でだけ試します。

## Persisted Work files

追跡対象の `.gwt/work/` ディレクトリは Work の永続コアです
（SPEC-2359 W-33）。作業を commit する際は、新しい追跡対象の
immutable event shard `.gwt/work/events/<digest-prefix>/*.jsonl` を通常の commit に含め、PR 経由で
base branch に届けます:

- `.gwt/work/events/<digest-prefix>/*.jsonl` の各ファイルは immutable event shard です。
  shard の手編集・追記・削除・切詰め・上書き・revert を禁止します
- `.gwt/work/events/<digest-prefix>/.*.jsonl.create-*` は未追跡の writer temp residue であり、
  Work history でも delivery 対象でもありません
- 既存の flat `.gwt/work/events/*.jsonl` shard は frozen な read-only
  compatibility history であり、新規書込先にはしません
- `.gwt/work/events.jsonl` は frozen な read-only compatibility history です。
  既存の `merge=union` は legacy 行の互換性のためだけに維持します。この
  ファイルの手編集・追記・削除・切詰め・上書き・revert を禁止します
- target repository が `.gwt/` を広く ignore している場合は、すべての exact な新規
  shard を1つずつ stage します。`git ls-files --others --ignored --exclude-standard -- .gwt/work/events`
  で候補を列挙し、canonical な `<2hex>/<64hex>.jsonl` path だけを選び、
  `git add -f -- .gwt/work/events/<digest-prefix>/<digest>.jsonl` を各 path で繰り返します。
  events directory や他の managed subtree 全体を force-add してはいけません
- shard は作業内容と切り離して単独 commit にせず、通常の作業 commit に乗せます

プロジェクト memory と discussion notes はマシンローカルの scratch です
（SPEC-3214 FR-007/FR-008）。`memory.add` と discussion 系 operation は
`~/.gwt/projects/<repo-hash>/work-notes/{memory.md,discussions.md}` に
書き込み、同一 repository の全 worktree で共有されます。これらを commit
しないでください — legacy な repo-local `.gwt/work/{memory.md,discussions.md}`
は読み取り fallback のみで、初回書き込み時に home 側へ import されます。
チーム共有すべき durable な学び・決定は GitHub（Issue / SPEC Issue）
に反映します。

## Language

Board 投稿本文と Work summary は narrative outputs として
**日本語** で記述します。`gwtd` operation 名、JSON field 名、code examples は
English のまま。

## Examples

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"claim","mentions":["branch:feature/foo"],"body":"現在の状態: migration slice を担当します。\n\nBoundary: 他 Agent は crates/gwt-core/src/migration.rs を避けてください。"}}
    JSON

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"status","body":"現在の状態: focused tests が RED です。\n\n理由: CLI と hook output が multiline Board body を collapse しています。\n\n次: block rendering を実装します。"}}
    JSON

    gwtd <<'JSON'
    {"schema_version":1,"operation":"board.post","params":{"kind":"handoff","mentions":["agent:codex"],"body":"現在の状態: phase 1 は local merge 済みです。\n\n次: Windows-focused verification を実行して failure を報告してください。"}}
    JSON

    gwtd <<'JSON'
    {"schema_version":1,"operation":"workspace.update","params":{"purpose":"coordination guidance writer","current_focus":"SPEC-1935 Phase 2 writer"}}
    JSON
"#;

/// Small discovery entrypoint; operational prose remains in the canonical body.
const ROUTER_BODY: &str = r#"# gwt Coordination

## When to use

Use for every gwt-managed session, independent of project instructions.

## Completion

The current Work state is accurate, milestones and ownership decisions are on
the Board, and delivery or a genuine escalation is settled through the canonical
operations. A temporary wait stays active with its resume condition recorded.
Autonomous sessions continue after reversible decisions and Board rulings;
record `PM default ruling (override available)` under the Board authority contract.

## References

Choose the reference for the current action; read only the relevant sections.

- At session startup, before your first action, or before a Board post, ownership claim, or PM escalation: [Board and authority](references/board.md).
- When setting the title, focus, or final Work state: [Work and Git environment](references/work.md).
- Before verification or a PR mutation: [Delivery and verification gates](references/delivery.md).
- When merging Work history or choosing report language: [History and examples](references/history.md).
"#;

const REFERENCE_SECTIONS: &[(&str, &str)] = &[
    ("board.md", "# gwt Coordination"),
    ("work.md", "## Work (current state)"),
    ("delivery.md", "## Delivery: Ready PRs only"),
    ("history.md", "## Persisted Work files"),
];

fn reference_sections() -> impl Iterator<Item = (&'static str, &'static str)> {
    REFERENCE_SECTIONS
        .iter()
        .enumerate()
        .map(|(index, &(name, heading))| {
            let start = SKILL_BODY_EN
                .find(heading)
                .expect("canonical reference heading");
            let end = REFERENCE_SECTIONS
                .get(index + 1)
                .map(|&(_, next)| SKILL_BODY_EN.find(next).expect("next reference heading"))
                .unwrap_or(SKILL_BODY_EN.len());
            (name, &SKILL_BODY_EN[start..end])
        })
}

/// Every generated leaf, also used by managed-asset snapshot and rollback.
pub fn managed_paths(skills_root: &Path) -> Vec<PathBuf> {
    let mut paths = vec![skill_path(skills_root)];
    paths.extend(
        REFERENCE_SECTIONS
            .iter()
            .map(|&(name, _)| skills_root.join(SKILL_NAME).join("references").join(name)),
    );
    paths
}

/// Render the discovery router (frontmatter + managed markers + reference links).
/// Idempotent and pure. Since SPEC #3245 the guidance is a single body for
/// every session (FR-004) and the lane mechanism itself is gone (FR-007).
pub fn render_skill_md(provider: ManagedAssetTarget) -> String {
    GUIDANCE.render(provider)
}

// Keep the provider-selection mechanism from Issue #4267. Common operational
// details are materialized as references; provider sections remain empty.
pub(crate) const GUIDANCE: Guidance<'static> = Guidance {
    name: SKILL_NAME,
    description: SKILL_DESCRIPTION,
    body: ROUTER_BODY,
    claude_section: "",
    codex_section: "",
};

/// Materialize the gwt-coordination SKILL.md where `target` looks for skills.
///
/// Atomic and idempotent. User-edited content is overwritten by design: this
/// is a gwt-managed asset.
pub fn generate_coordination_guidance_for(
    worktree: &Path,
    target: ManagedAssetTarget,
) -> io::Result<()> {
    write_skill_md(&worktree.join(target.skills_root()), target)
}

/// The Claude Code and Codex copies together, for standalone callers and tests.
pub fn generate_coordination_guidance(worktree: &Path) -> io::Result<()> {
    generate_coordination_guidance_for(worktree, ManagedAssetTarget::ClaudeCode)?;
    generate_coordination_guidance_for(worktree, ManagedAssetTarget::Codex)
}

/// Path of the generated guidance within a provider's skills root.
pub fn skill_path(skills_root: &Path) -> PathBuf {
    skills_root.join(SKILL_NAME).join("SKILL.md")
}

fn write_skill_md(skills_root: &Path, provider: ManagedAssetTarget) -> io::Result<()> {
    let leaf = skills_root.join(SKILL_NAME);
    for (name, body) in reference_sections() {
        write_text_atomically(
            &leaf.join("references").join(name),
            &format!("{}\n", body.trim_end()),
        )?;
    }
    GUIDANCE.write(skills_root, provider)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn read_contract(path: impl AsRef<Path>) -> io::Result<String> {
        let path = path.as_ref();
        let mut content = std::fs::read_to_string(path)?;
        let root = content.clone();
        for link in root.split("](references/").skip(1) {
            let name = link.split(')').next().expect("reference target");
            content.push_str(&std::fs::read_to_string(
                path.parent().unwrap().join("references").join(name),
            )?);
        }
        Ok(content)
    }

    fn render_contract() -> String {
        let dir = TempDir::new().unwrap();
        generate_coordination_guidance(dir.path()).unwrap();
        read_contract(skill_path(&dir.path().join(".claude/skills"))).unwrap()
    }

    /// issue-monitor-autonomous-mode FR-018: merging is the repository's. The
    /// coordination contract and the PR skill must say the same thing, and
    /// name no account: every project gets both.
    #[test]
    fn coordination_contract_leaves_merging_to_the_repository() {
        let contract = render_contract();
        assert!(contract.contains("**Never enable auto-merge yourself**"));
        assert!(contract.contains("Merging belongs to the repository"));
        assert!(!contract.contains("armed by gwt Issues"));
        assert!(contract.contains(
            "the Project Manager merges a PR of an\nautonomous launch once the independent review of its head passed"
        ));
        assert!(!contract.contains("enable `auto-merge` on it"));
    }

    #[test]
    fn pr_skills_leave_merging_to_the_repository() {
        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        for provider in [".claude", ".codex"] {
            for (skill, files) in [
                (
                    "gwt-manage-pr",
                    &[
                        "create.md",
                        "create-flow.md",
                        "deliver.md",
                        "deliver-flow.md",
                        "pr-body-template.md",
                        "ready-gate.md",
                        "routing-preflight.md",
                    ][..],
                ),
                ("gwt-execute", &["verification-delivery.md"][..]),
            ] {
                for file in files {
                    let path = workspace_root
                        .join(provider)
                        .join("skills")
                        .join(skill)
                        .join("references")
                        .join(file);
                    let text = std::fs::read_to_string(&path).expect("PR reference");
                    for retired in [
                        "akiojin",
                        "enable auto-merge at creation",
                        "Convert to Draft",
                        "Use Draft only to pause merging",
                    ] {
                        assert!(!text.contains(retired), "{}: {retired}", path.display());
                    }
                }
            }
            let flow = std::fs::read_to_string(
                workspace_root
                    .join(provider)
                    .join("skills/gwt-manage-pr/references/deliver-flow.md"),
            )
            .expect("deliver flow");
            for required in [
                "Merging belongs to the repository",
                "never enable or disable\nauto-merge yourself",
                "You cannot pause a merge",
                "stop the project in gwt",
            ] {
                assert!(flow.contains(required), "deliver flow: {required}");
            }
        }
    }

    #[test]
    fn generated_router_keeps_complete_contract_in_references() {
        let dir = TempDir::new().expect("tempdir");
        generate_coordination_guidance(dir.path()).expect("generate");
        for provider in [".claude", ".codex"] {
            let leaf = dir.path().join(provider).join("skills/gwt-coordination");
            let root = std::fs::read_to_string(leaf.join("SKILL.md")).expect("router");
            assert!(
                root.contains("## Completion"),
                "completion must be visible at entry"
            );
            assert!(
                root.len() <= 2500,
                "router must stay small: {} bytes",
                root.len()
            );
            assert!(root.len() * 3 < SKILL_BODY_EN.len());
            let mut contract = String::new();
            for link in root.split("](references/").skip(1) {
                let relative = link.split(')').next().expect("reference target");
                if !contract.is_empty() {
                    contract.push('\n');
                }
                contract.push_str(
                    &std::fs::read_to_string(leaf.join("references").join(relative))
                        .expect("materialized reference"),
                );
            }
            assert_eq!(
                contract, SKILL_BODY_EN,
                "every responsibility must survive, in order"
            );
        }
    }

    #[test]
    fn issue_4323_number_kinds_reach_both_generated_agent_skills() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();
        crate::pm_guidance::generate_pm_guidance(tmp.path()).unwrap();
        for provider in [".claude", ".codex"] {
            for skill in ["gwt-coordination", "gwt-pm"] {
                let path = tmp
                    .path()
                    .join(provider)
                    .join("skills")
                    .join(skill)
                    .join("SKILL.md");
                let content = read_contract(&path).unwrap();
                assert!(
                    content.contains("`Issue #N` / `PR #N`"),
                    "{}",
                    path.display()
                );
                assert!(
                    content.contains("Never use bare `#N`"),
                    "{}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn issue_3713_materializes_runtime_coordination_recovery_contracts() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();
        crate::pm_guidance::generate_pm_guidance(tmp.path()).unwrap();
        for provider in [".claude", ".codex"] {
            let coordination = read_contract(
                tmp.path()
                    .join(provider)
                    .join("skills/gwt-coordination/SKILL.md"),
            )
            .unwrap();
            assert!(coordination.contains("Only the registered PM session may use `user:<id>`"));
            assert!(coordination.contains("`agent:pm`"));
            assert!(coordination.contains("`hook.health`"));
            let pm =
                read_contract(tmp.path().join(provider).join("skills/gwt-pm/SKILL.md")).unwrap();
            assert!(pm.contains("Explicit Board read receipts"));
            assert!(pm.contains("\"operation\":\"board.show\""));
            assert!(pm.contains(
                r#"{"schema_version":1,"operation":"board.show","params":{"all":true}}"#
            ));
            assert!(pm.contains("unread `blocked` or `handoff`"));
            assert!(pm.contains("git fetch origin"));
        }
    }

    fn required_phrases() -> &'static [&'static str] {
        &[
            "Do not post tool-level updates",
            "`user:<id>`",
            "`agent:<id>`",
            "`session:<id>`",
            "`branch:<name>`",
            "latest assigned Sessions on that exact branch",
            "Unresolved branch mentions reject the post",
            "params.broadcast:true",
            "Without `params.broadcast:true`",
            "gwtd <<'JSON'",
            "\"operation\":\"workspace.update\"",
            "\"purpose\"",
            "kind:\"status\"",
            "kind:\"decision\"",
            "kind:\"claim\"",
            "kind:\"next\"",
            "kind:\"blocked\"",
            "kind:\"handoff\"",
            "git checkout -b",
            "git worktree add/remove",
            ".gwt/work/",
            "events.jsonl",
            "merge=union",
            "AGENTS.md or CLAUDE.md",
            "skills, never PATH executables",
            "Get-Command",
            "\"operation\":\"search\"",
            "PR check in progress",
            "verifying tests",
            "fixing bug",
            "purpose = work scope",
            "purpose and status as distinct fields",
            "final Work update -> commit/push -> fresh verification -> PR",
            "do not issue another `workspace.update`",
            "`params.status:\"done\"`",
            "exact `chore(work):` prefix",
            "gwt never commits or pushes",
            // Issue #3655 AC-7: the escalation contract is only as reliable as
            // its presence in the guidance every gwt-managed session loads.
            "事象:",
            "原因:",
            "依頼:",
            "再開条件:",
            "待ちの種類:",
            "params.resolves",
            "scheduler.status",
            "needs_human",
            "Do not call `issue.create`",
        ]
    }

    /// Issue #3655 AC-7 / AC-10 / AC-12: both bodies and the generated file
    /// must carry the escalation and Issue-proposal contracts, or an agent
    /// reading only the skill has no way to know either rule exists.
    #[test]
    fn escalation_and_issue_proposal_contracts_are_in_both_bodies_and_the_generated_file() {
        for phrase in [
            "事象:",
            "原因:",
            "依頼:",
            "再開条件:",
            "待ちの種類:",
            "params.resolves",
            "needs_human",
            "issue.comment",
        ] {
            assert!(SKILL_BODY_EN.contains(phrase), "English guidance: {phrase}");
            assert!(
                SKILL_BODY_JA.contains(phrase),
                "Japanese guidance: {phrase}"
            );
            assert!(
                render_contract().contains(phrase),
                "generated guidance: {phrase}"
            );
        }
    }

    /// SPEC #3576 AC-C6: only canonical verification uses host admission.
    /// Issue #5035: shared and bundled guidance describes safe deferred resume.
    #[test]
    fn canonical_verification_guidance_is_materialized_without_manual_admission() {
        let resume_contract = [
            "identical full requested matrix",
            "execution authority digest",
            "verification plan content hash",
            "headed_e2e_commands",
            "raw PASS and no termination signal",
            "immutable predecessor",
            "original start timestamp",
            "Light commands first",
            "artifact restoration last",
            "first remaining command's admission",
            "Overall: PASS",
            "required measured Chromium evidence",
            "`deferred` is a temporary wait, not a verification failure or a terminal outcome",
            "keep polling that same invocation",
            "explicit `params.number`",
            "On a resume notification, retry",
            "do not leave the owner idle",
            "Never use `execution.blocked` or `build.abort` for ordinary admission contention",
        ];
        let tmp = TempDir::new().unwrap();
        crate::distribute::distribute_to_worktree(tmp.path()).unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();
        for relative in [
            ".claude/skills/gwt-coordination/SKILL.md",
            ".codex/skills/gwt-coordination/SKILL.md",
        ] {
            let body = read_contract(tmp.path().join(relative)).unwrap();
            assert!(body.contains("Only canonical `verify.run` acquires the host-wide lease"));
            assert!(body.contains("cargo build -p gwt --bin gwtd"));
            assert!(body.contains("do not require a verification lease"));
            for phrase in [
                "bounded verification slot pool",
                "running/available slots",
                "effective target directories",
                "shared FIFO queue",
            ] {
                assert!(body.contains(phrase), "{relative}: missing `{phrase}`");
            }
            for phrase in resume_contract {
                assert!(body.contains(phrase), "{relative}: missing `{phrase}`");
            }
            assert!(!body.contains("no partial resume"));
            assert!(!body.contains("\"operation\":\"verify.lease.acquire\""));
            assert!(!body.contains("even a single focused test"));
            // Issue #4789 AC-5: shared process names cannot establish ownership.
            assert!(body.contains(
                "Never use `pkill`, `killall`, or name/pattern-based process termination"
            ));
            assert!(body.contains("exact PID of a process you started yourself"));
            assert!(body.contains("across worktrees and projects"));
            assert!(body.contains(
                "If ownership is unknown or the holder belongs to another agent, do not stop it"
            ));
            assert!(body.contains(
                "inspect `verify.lease.status` / `execution.status` and report to the PM"
            ));
        }
        for skill in ["gwt-execute", "gwt-verify"] {
            let body =
                read_contract(tmp.path().join(format!(".claude/skills/{skill}/SKILL.md"))).unwrap();
            for phrase in resume_contract {
                assert!(body.contains(phrase), "{skill}: missing `{phrase}`");
            }
            assert!(!body.contains("no partial resume"));
        }
        assert!(SKILL_BODY_JA.contains("canonical `verify.run` だけ"));
    }

    const BOOTSTRAP_IDENTITY_FIRST: &str =
        "`pane.name` \u{2192} `workspace.ensure` \u{2192} `cargo build -p gwt --bin gwtd`";

    /// Issue #4352 AC-1 / AC-3: the gwtd bootstrap order is defined once in
    /// the canonical source, names which operations need the checkout
    /// binary, and reaches both generated mirrors byte-identically.
    #[test]
    fn bootstrap_build_is_a_lease_free_step_that_precedes_canonical_verification() {
        for phrase in [
            "### gwtd bootstrap order",
            "build \u{2192} `verify.plan` \u{2192} `verify.run`",
            "`execution.*`",
            "`workspace.*`",
            "`build.*`",
            "`verify.*`",
            "`issue.*`",
            "`pr.*`",
            "`board.*`",
            "`search`",
            "`GWT_BIN_PATH`",
        ] {
            assert!(SKILL_BODY_EN.contains(phrase), "English guidance: {phrase}");
            assert!(
                SKILL_BODY_JA.contains(phrase),
                "Japanese guidance: {phrase}"
            );
            assert!(
                render_contract().contains(phrase),
                "generated guidance: {phrase}"
            );
        }
        assert!(SKILL_BODY_EN.contains("lease-free bootstrap step"));
        assert!(SKILL_BODY_JA.contains("lease \u{4e0d}\u{8981}\u{306e} bootstrap step"));
        // Issue #7335 (#6252): the identity gate refuses the bootstrap build
        // until `workspace.ensure` succeeds, so the documented order must put
        // identity first and route it through the installed gwtd.
        for body in [SKILL_BODY_EN, SKILL_BODY_JA, &render_contract()] {
            assert!(
                body.contains(BOOTSTRAP_IDENTITY_FIRST),
                "bootstrap order must set identity before the build"
            );
        }

        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();
        let claude =
            read_contract(tmp.path().join(".claude/skills/gwt-coordination/SKILL.md")).unwrap();
        let codex =
            read_contract(tmp.path().join(".codex/skills/gwt-coordination/SKILL.md")).unwrap();
        assert_eq!(
            claude, codex,
            "both mirrors must carry the same bootstrap contract"
        );
        assert!(claude.contains("lease-free bootstrap step"));
    }

    #[test]
    fn guidance_states_that_the_routine_stop_notice_is_not_an_escalation() {
        let rendered = render_contract();
        assert!(
            rendered.contains("ready for the next instruction"),
            "the guidance must name the notice agents mistook for an escalation"
        );
        assert!(
            rendered.contains("gwt withholds it entirely"),
            "the guidance must state that an open escalation suppresses the routine notice"
        );
    }

    #[test]
    fn guidance_routes_new_issue_registration_through_the_pm() {
        for body in [SKILL_BODY_EN, SKILL_BODY_JA] {
            assert!(
                body.contains("issue.create"),
                "the guidance must name the operation it is redirecting"
            );
        }
        assert!(
            SKILL_BODY_EN.contains("Do not call `issue.create`"),
            "English guidance must state the prohibition"
        );
        assert!(
            SKILL_BODY_JA.contains("`issue.create` を直接呼ばないでください"),
            "Japanese guidance must state the prohibition"
        );
        // AC-12: the prohibition covers registration only.
        assert!(
            SKILL_BODY_EN.contains("is never restricted"),
            "English guidance must keep issue.comment unrestricted"
        );
        assert!(
            SKILL_BODY_JA.contains("一切制限しません"),
            "Japanese guidance must keep issue.comment unrestricted"
        );
    }

    #[test]
    fn guidance_requires_an_explicit_resolution_to_close_an_escalation() {
        for body in [SKILL_BODY_EN, SKILL_BODY_JA] {
            assert!(
                body.contains("\"resolves\":[\"<blocked-entry-id>\"]"),
                "the guidance must show the exact resolution envelope"
            );
        }
    }

    #[test]
    fn render_skill_md_contains_required_canonical_phrases() {
        let rendered = render_contract();
        for phrase in required_phrases() {
            assert!(
                rendered.contains(phrase),
                "rendered SKILL.md is missing required canonical phrase: {phrase}\n\n--- rendered (first 4kB) ---\n{}",
                rendered.chars().take(4096).collect::<String>()
            );
        }
    }

    #[test]
    fn terminal_delivery_guidance_keeps_english_japanese_and_generated_outputs_in_sync() {
        for phrase in [
            "final Work update -> commit/push -> fresh verification -> PR mutation -> execution/build completion",
            "`chore(work):`",
            ".gwt/work/events/<digest-prefix>/*.jsonl",
            "git add -f -- .gwt/work/events/<digest-prefix>/<digest>.jsonl",
            "git ls-files --others --ignored --exclude-standard -- .gwt/work/events",
        ] {
            assert!(SKILL_BODY_EN.contains(phrase), "English guidance: {phrase}");
            assert!(SKILL_BODY_JA.contains(phrase), "Japanese guidance: {phrase}");
            assert!(
                render_contract().contains(phrase),
                "generated guidance: {phrase}"
            );
        }
    }

    #[test]
    fn delegated_helpers_return_results_without_parent_delivery_mutations() {
        for body in [SKILL_BODY_EN, SKILL_BODY_JA, &render_contract()] {
            for phrase in [
                "## Delegated helpers",
                "Return results to the parent",
                "Do not call `workspace.*`, `execution.*`, `build.*`, or `pr.*`",
                "Do not commit or push",
                "The parent owns final Work delivery",
            ] {
                assert!(
                    body.contains(phrase),
                    "missing delegated helper boundary: {phrase}"
                );
            }
            assert!(
                body.find("## Delegated helpers") < body.find("## Board"),
                "delegation scope must be established before mandatory Board/Work actions"
            );
        }
    }

    #[test]
    fn guidance_commits_immutable_shards_and_freezes_the_legacy_monolith() {
        for body in [SKILL_BODY_EN, SKILL_BODY_JA] {
            for phrase in [
                ".gwt/work/events/<digest-prefix>/*.jsonl",
                ".gwt/work/events/<digest-prefix>/.*.jsonl.create-*",
                ".gwt/work/events/*.jsonl",
                ".gwt/work/events.jsonl",
                "git add -f -- .gwt/work/events/<digest-prefix>/<digest>.jsonl",
            ] {
                assert!(body.contains(phrase), "guidance is missing {phrase:?}");
            }
        }

        for phrase in [
            "immutable event shard",
            "frozen read-only compatibility history",
            "Never hand-edit, append to, delete, truncate, overwrite, or revert",
        ] {
            assert!(SKILL_BODY_EN.contains(phrase), "English guidance: {phrase}");
        }
        for phrase in [
            "immutable event shard",
            "read-only compatibility history",
            "手編集・追記・削除・切詰め・上書き・revert を禁止",
        ] {
            assert!(
                SKILL_BODY_JA.contains(phrase),
                "Japanese guidance: {phrase}"
            );
        }

        assert!(
            !SKILL_BODY_EN
                .contains("Include `.gwt/work/events.jsonl` in the related source commit"),
            "terminal delivery must not direct new writes to the frozen legacy monolith"
        );
        assert!(
            !SKILL_BODY_JA.contains("`.gwt/work/events.jsonl` は関連 source commit に含めます"),
            "Japanese terminal delivery must not direct new writes to the frozen legacy monolith"
        );
    }

    #[test]
    fn render_skill_md_uses_json_envelope_for_work_identity_examples() {
        let rendered = render_contract();
        assert!(
            rendered.contains("gwtd <<'JSON'"),
            "Work update examples must use the JSON envelope entrypoint"
        );
        assert!(
            rendered.contains("\"operation\":\"workspace.update\""),
            "Work update examples must name the JSON operation"
        );
        let legacy_board_title_mutation =
            ["board post", "--kind status", "--title-summary"].join(" ");
        assert!(
            !rendered.contains(&legacy_board_title_mutation),
            "Board post examples must not mutate Agent title/purpose"
        );
        assert!(
            !rendered.contains("--title-summary"),
            "generated coordination guidance must not expose the legacy title-summary flag"
        );
        let stale_commands = [
            ["gwtd", "board post"].join(" "),
            ["gwtd", "workspace update"].join(" "),
            ["gwtd", "search --"].join(" "),
            "--current-focus".to_string(),
        ];
        for stale in stale_commands {
            assert!(
                !rendered.contains(&stale),
                "generated coordination guidance must not expose legacy argv guidance: {stale}"
            );
        }
    }

    #[test]
    fn render_skill_md_uses_english_canonical_body() {
        let rendered = render_contract();
        assert!(
            rendered.contains("When you cross a reasoning milestone"),
            "generated SKILL.md must use English canonical prose"
        );
        assert!(
            !rendered.contains("推論の節目"),
            "generated SKILL.md must not render the Japanese localized body as canonical prose"
        );
    }

    #[test]
    fn render_skill_md_documents_broadcast_param_contract() {
        let rendered = render_contract();
        assert!(
            rendered.contains("params.broadcast:true"),
            "generated SKILL.md must document the explicit repo-wide broadcast parameter"
        );
        assert!(
            rendered.contains("Without `params.broadcast:true`"),
            "generated SKILL.md must explain that omitted broadcast keeps workspace/mention scoping"
        );
        assert!(
            !rendered.contains("mention 省略 → broadcast"),
            "generated SKILL.md must not claim that omitting mentions creates a broadcast post"
        );
    }

    // SPEC #3245 FR-004/FR-007: one guidance body for every session — the
    // Work-state instruction is always present and the curation framing is
    // gone (#3379 contradiction resolved by unification).
    #[test]
    fn guidance_is_a_single_body_with_work_state_instructions() {
        let body = render_contract();
        assert!(
            body.contains("\"operation\":\"workspace.update\""),
            "the single guidance keeps the workspace.update instruction"
        );
        assert!(
            !body.contains("intake sessions produce no Work"),
            "curation framing must be gone"
        );
    }

    #[test]
    fn render_skill_md_starts_with_yaml_frontmatter() {
        let rendered = render_contract();
        assert!(
            rendered.starts_with("---\n"),
            "SKILL.md must start with YAML frontmatter delimiter (---\\n)"
        );
        assert!(
            rendered.contains(&format!("name: {SKILL_NAME}\n")),
            "frontmatter must declare name: {SKILL_NAME}"
        );
        assert!(
            rendered.contains("description: Use at the start"),
            "frontmatter description must lead with the session-start trigger"
        );
        assert!(
            rendered.contains("regardless of project AGENTS.md / CLAUDE.md content"),
            "description must explicitly state project-AGENTS.md-independence"
        );
    }

    #[test]
    fn render_skill_md_wraps_body_in_managed_markers() {
        let rendered = render_contract();
        let begin_idx = rendered
            .find(MANAGED_BEGIN)
            .expect("managed begin marker missing");
        let end_idx = rendered
            .find(MANAGED_END)
            .expect("managed end marker missing");
        assert!(
            begin_idx < end_idx,
            "managed begin marker must precede managed end marker"
        );
    }

    #[test]
    fn generate_writes_skill_md_to_claude_and_codex_paths() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();

        let claude = tmp
            .path()
            .join(".claude/skills")
            .join(SKILL_NAME)
            .join("SKILL.md");
        let codex = tmp
            .path()
            .join(".codex/skills")
            .join(SKILL_NAME)
            .join("SKILL.md");

        assert!(
            claude.exists(),
            "Claude SKILL.md not generated at {claude:?}"
        );
        assert!(codex.exists(), "Codex SKILL.md not generated at {codex:?}");

        let claude_content = read_contract(&claude).unwrap();
        let codex_content = read_contract(&codex).unwrap();
        assert_eq!(
            claude_content, codex_content,
            "Claude and Codex SKILL.md content must be byte-identical"
        );
        assert!(
            claude_content.contains("\"operation\":\"workspace.update\""),
            "written SKILL.md must contain canonical workspace.update JSON operation"
        );
    }

    #[test]
    fn generate_for_claude_only_does_not_touch_codex_path() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance_for(tmp.path(), ManagedAssetTarget::ClaudeCode).unwrap();

        assert!(
            tmp.path()
                .join(".claude/skills")
                .join(SKILL_NAME)
                .join("SKILL.md")
                .exists(),
            "Claude SKILL.md must be created"
        );
        assert!(
            !tmp.path()
                .join(".codex/skills")
                .join(SKILL_NAME)
                .join("SKILL.md")
                .exists(),
            "Codex SKILL.md must NOT be created when only Claude is requested"
        );
    }

    #[test]
    fn generate_for_codex_only_does_not_touch_claude_path() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance_for(tmp.path(), ManagedAssetTarget::Codex).unwrap();

        assert!(
            tmp.path()
                .join(".codex/skills")
                .join(SKILL_NAME)
                .join("SKILL.md")
                .exists(),
            "Codex SKILL.md must be created"
        );
        assert!(
            !tmp.path()
                .join(".claude/skills")
                .join(SKILL_NAME)
                .join("SKILL.md")
                .exists(),
            "Claude SKILL.md must NOT be created when only Codex is requested"
        );
    }

    #[test]
    fn generate_is_idempotent() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();
        let first = read_contract(
            tmp.path()
                .join(".claude/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
        )
        .unwrap();

        generate_coordination_guidance(tmp.path()).unwrap();
        let second = read_contract(
            tmp.path()
                .join(".claude/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
        )
        .unwrap();

        assert_eq!(
            first, second,
            "second invocation must produce byte-identical content (idempotent overwrite)"
        );
    }

    #[test]
    fn generate_overwrites_existing_stale_content() {
        let tmp = TempDir::new().unwrap();
        let path = tmp
            .path()
            .join(".claude/skills")
            .join(SKILL_NAME)
            .join("SKILL.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "stale content from prior version\n").unwrap();

        generate_coordination_guidance(tmp.path()).unwrap();
        let after = read_contract(&path).unwrap();

        assert!(
            !after.contains("stale content from prior version"),
            "stale content must be replaced — this is a gwt-managed file"
        );
        assert!(
            after.contains("\"operation\":\"workspace.update\""),
            "fresh content must contain canonical workspace.update JSON operation"
        );
    }

    #[test]
    fn skill_body_en_contains_activity_bad_examples_and_rule() {
        let body = SKILL_BODY_EN;
        for phrase in [
            "PR check in progress",
            "verifying tests",
            "fixing bug",
            "checking CI",
            "reviewing PR",
            "purpose = work scope",
        ] {
            assert!(
                body.contains(phrase),
                "SKILL_BODY_EN must contain activity Bad example or rule phrase: {phrase}"
            );
        }
    }

    #[test]
    fn skill_body_ja_contains_activity_bad_examples_and_rule() {
        let body = SKILL_BODY_JA;
        for phrase in [
            "PR チェック中",
            "verifying tests",
            "fixing bug",
            "checking CI",
            "reviewing PR",
            "purpose は作業の scope",
        ] {
            assert!(
                body.contains(phrase),
                "SKILL_BODY_JA must contain activity Bad example or rule phrase: {phrase}"
            );
        }
    }

    #[test]
    fn rendered_skill_md_propagates_activity_rule_to_emitted_file() {
        let rendered = render_contract();
        for phrase in [
            "PR check in progress",
            "verifying tests",
            "fixing bug",
            "purpose = work scope",
        ] {
            assert!(
                rendered.contains(phrase),
                "render_contract() must propagate activity Bad example / rule: {phrase}"
            );
        }
    }

    #[test]
    fn generate_writes_byte_identical_skill_md_with_activity_rule_to_both_targets() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();

        let claude = tmp
            .path()
            .join(".claude/skills")
            .join(SKILL_NAME)
            .join("SKILL.md");
        let codex = tmp
            .path()
            .join(".codex/skills")
            .join(SKILL_NAME)
            .join("SKILL.md");

        let claude_content = read_contract(&claude).unwrap();
        let codex_content = read_contract(&codex).unwrap();

        assert_eq!(
            claude_content, codex_content,
            "Claude and Codex SKILL.md must remain byte-identical for Phase U-9 parity"
        );
        for phrase in [
            "PR check in progress",
            "verifying tests",
            "fixing bug",
            "purpose = work scope",
        ] {
            assert!(
                claude_content.contains(phrase),
                "materialized SKILL.md must carry the activity Bad example / rule: {phrase}"
            );
        }
    }

    #[test]
    fn skill_body_explicitly_overrides_project_agents_md() {
        // Compliance-gap regression guard: the SKILL.md body must
        // explicitly state that gwt's coordination rules supersede
        // project-local AGENTS.md / CLAUDE.md. Without this, agents
        // tend to deprioritize the skill in favor of empty project
        // context (see SPEC-1935 US-* design notes).
        let body = SKILL_BODY_EN;
        assert!(
            body.contains("AGENTS.md or CLAUDE.md"),
            "body must reference project AGENTS.md / CLAUDE.md to claim precedence"
        );
        assert!(
            body.contains("supersedes project-local documentation")
                || body.contains("regardless of"),
            "body must explicitly assert precedence over project docs"
        );
    }

    #[test]
    fn current_state_concept_uses_work_not_workspace() {
        // FR-357 (SPEC-2359 Phase W-12, Slice 1): the current-state concept
        // name must be "Work", not "Workspace". The public gwtd argv
        // subcommand has since been replaced by JSON envelopes, so generated
        // guidance must not reintroduce the legacy CLI form.
        let rendered = render_contract();
        assert!(
            rendered.contains("## Work (current state)"),
            "current-state section heading must use the Work concept name"
        );
        assert!(
            !rendered.contains("## Workspace (current state)"),
            "current-state section heading must not use the Workspace concept name"
        );
        assert!(
            rendered.contains("Work is current state"),
            "guidance must state 'Work is current state'"
        );
        assert!(
            !rendered.contains("Workspace is current state"),
            "guidance must not use the legacy 'Workspace is current state' phrasing"
        );
        assert!(
            !SKILL_DESCRIPTION.contains("Workspace update"),
            "skill description must not use the Workspace concept name"
        );
        assert!(
            SKILL_DESCRIPTION.contains("Work update"),
            "skill description must use Work for the current-state concept"
        );
        // Japanese translation aid must follow the same concept rename.
        assert!(
            SKILL_BODY_JA.contains("## Work (current state)"),
            "JA current-state heading must use the Work concept name"
        );
        assert!(
            SKILL_BODY_JA.contains("Work は current state"),
            "JA guidance must state 'Work は current state'"
        );
        assert!(
            !SKILL_BODY_JA.contains("Workspace は current state"),
            "JA guidance must not use the legacy 'Workspace は current state' phrasing"
        );
        let legacy_workspace_update = ["gwtd", "workspace", "update"].join(" ");
        assert!(
            !rendered.contains(&legacy_workspace_update),
            "generated guidance must not expose the legacy workspace update CLI example"
        );
    }

    /// Every `gwtd` JSON example the guidance ships, as the parsed envelope
    /// plus the raw line, so a test can assert on what an agent would actually
    /// execute after copying the example verbatim.
    fn json_examples(body: &str) -> Vec<(String, serde_json::Value)> {
        body.lines()
            .map(str::trim)
            .filter(|line| line.starts_with('{') && line.contains("\"operation\""))
            .map(|line| {
                let parsed =
                    serde_json::from_str::<serde_json::Value>(line).unwrap_or_else(|error| {
                        panic!("guidance example is not valid JSON: {line}\n{error}")
                    });
                (line.to_string(), parsed)
            })
            .collect()
    }

    /// Issue #4334 AC-1 / AC-4 / AC-5: every shipped `scheduler.wait`
    /// example must pass `number` explicitly.
    ///
    /// Omitting it only resolves inside a session launched by Issues,
    /// where `GWT_AUTONOMOUS_ISSUE` names the owner. Anywhere else — a
    /// bootstrap script, a subshell, a manually started agent — the operation
    /// refuses with `issue_unknown`, and agents put the clear call in a
    /// `finally` that then releases the verification lease they hold. The
    /// example is the canonical source every agent copies, so it must work
    /// with no launch context at all.
    #[test]
    fn guidance_monitor_wait_examples_pass_number_explicitly() {
        let tmp = TempDir::new().unwrap();
        generate_coordination_guidance(tmp.path()).unwrap();
        let claude =
            read_contract(tmp.path().join(".claude/skills/gwt-coordination/SKILL.md")).unwrap();
        let codex =
            read_contract(tmp.path().join(".codex/skills/gwt-coordination/SKILL.md")).unwrap();
        let sources = [
            ("English body", SKILL_BODY_EN),
            ("Japanese body", SKILL_BODY_JA),
            ("generated .claude SKILL.md", claude.as_str()),
            ("generated .codex SKILL.md", codex.as_str()),
        ];
        for (label, body) in sources {
            let waits: Vec<_> = json_examples(body)
                .into_iter()
                .filter(|(_, value)| value["operation"] == "scheduler.wait")
                .collect();
            assert!(
                !waits.is_empty(),
                "{label}: expected the wait-declaration examples to be present"
            );
            for (line, value) in waits {
                assert!(
                    value["params"]["number"].as_u64().is_some(),
                    "{label}: scheduler.wait example must carry params.number \
                     so it does not depend on GWT_AUTONOMOUS_ISSUE: {line}"
                );
            }
        }
    }

    /// Issue #4334 AC-2: the guidance must say where `number` may be omitted,
    /// so an agent moving the call into a script knows it has to be explicit.
    #[test]
    fn guidance_states_where_the_wait_number_may_be_omitted() {
        assert!(
            SKILL_BODY_EN.contains("GWT_AUTONOMOUS_ISSUE"),
            "English guidance must name the env the fallback depends on"
        );
        assert!(
            SKILL_BODY_EN.contains("bootstrap script"),
            "English guidance must name the context where the fallback is absent"
        );
        assert!(
            SKILL_BODY_JA.contains("GWT_AUTONOMOUS_ISSUE"),
            "Japanese guidance must name the env the fallback depends on"
        );
        assert!(
            SKILL_BODY_JA.contains("bootstrap"),
            "Japanese guidance must name the context where the fallback is absent"
        );
        let rendered = render_contract();
        assert!(
            rendered.contains("GWT_AUTONOMOUS_ISSUE"),
            "generated guidance must carry the omission rule"
        );
    }

    /// Issue #4334 AC-3: the guidance must tell agents that a refused wait
    /// call never touches the verification lease, so the refusal is not
    /// handled by tearing down exclusivity.
    #[test]
    fn guidance_states_a_refused_wait_does_not_release_the_lease() {
        for (label, body) in [
            ("English body", SKILL_BODY_EN),
            ("Japanese body", SKILL_BODY_JA),
        ] {
            assert!(
                body.contains("lease"),
                "{label}: the refusal note must name the lease it does not release"
            );
        }
        assert!(
            SKILL_BODY_EN.contains("does not release"),
            "English guidance must state the refusal releases nothing"
        );
        assert!(
            SKILL_BODY_JA.contains("解放しません"),
            "Japanese guidance must state the refusal releases nothing"
        );
    }
}
