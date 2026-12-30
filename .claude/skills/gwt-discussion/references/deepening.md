# Deepening Reference

Detailed logic for the deepening phase of gwt-discussion.

## Purpose

Challenge assumptions, explore alternatives, discover hidden requirements, and
break down coarse tasks through a two-phase interactive workshop.

## When to use

- Invoke with `gwt-discussion --deepen SPEC-N`.
- Or when the user requests deeper exploration after clarification.
- Escalate from the normal discussion flow into deepening when clarification leaves high-impact assumptions, alternatives, or edge cases unresolved.
- Goes beyond clarify: it questions premises, not just fills gaps.

## Prerequisites

- SPEC must exist with at least spec.md.
- tasks.md is optional but enables task-level analysis.

## Phase 5.1: Analysis report

### Establish the relevant SPEC context

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.read","params":{"number":123}}
JSON
```

Read the sections needed for the active question, reusing current context. Use the full-artifact read when cross-artifact traceability needs review.

### Spec-level analysis (spec.md)

Look for:

| Category | Tag | What to find |
|---|---|---|
| Assumption challenges | [ASSUMPTION] | Premises taken for granted that could be wrong |
| Missing edge cases | [EDGE CASE] | Failure modes, concurrency, boundary conditions |
| Alternative approaches | [ALTERNATIVE] | Design choices that were not compared |
| Vague requirements | [VAGUE] | FRs or NFRs lacking measurable criteria |
| User story gaps | [USER STORY GAP] | Actors, scenarios, or flows not covered |
| Integration blind spots | [INTEGRATION] | Interactions with other SPECs or subsystems |

### Task-level analysis (tasks.md)

Look for:

| Category | Tag | What to find |
|---|---|---|
| Coarse tasks | [COARSE] | Tasks spanning multiple files/concerns, should split |
| Missing test tasks | [MISSING TEST] | Implementation without test-first entry |
| Dependency gaps | [DEPENDENCY] | Implicit dependencies without explicit ordering |
| Unclear scope | [UNCLEAR SCOPE] | Ambiguous expected output or verification |
| Parallelization | [PARALLEL] | Sequential tasks that could be marked [P] |

### Report format

```text
## Deepening Report: SPEC-<id>

### Spec-Level (spec.md)
1. [ASSUMPTION] <what is assumed and why it might be wrong>
2. [EDGE CASE] <scenario not covered>
3. [ALTERNATIVE] <design choice not compared>
4. [VAGUE] <requirement lacking measurable criteria>
5. [USER STORY GAP] <actor or flow not covered>
...

### Task-Level (tasks.md)
1. [COARSE] T-xxx: <why it should be split and into what>
2. [MISSING TEST] T-xxx: <implementation without test-first>
3. [DEPENDENCY] T-xxx -> T-yyy: <implicit dependency>
...

### Recommended Priority
1. <highest-impact point to address first>
2. <second highest>
3. <third highest>
```

After presenting the report, ask the user which points to deep-dive on.
Before asking the user to choose points, narrow the list to the top 3 highest-impact points.
This top 3 list is the first batch, not an exit condition. After the selected
batch is answered, update the `Question Ledger`, re-rank the remaining backlog,
and continue until `Depth Gate` is complete or explicitly deferred with a
reason. Accept numbers, ranges (e.g., "1-3"), or "all".

## Phase 5.2: Interactive deep-dive

For each selected point:

### Step 1: Present current state

Quote the relevant artifact section verbatim so the user sees exactly what
is being discussed.

### Step 2: Ask one targeted question

Question quality rules:

- **Impact test**: ask questions that change implementation, not cosmetic phrasing.
- **Trade-off framing**: present consequences (performance, complexity, UX).
- **Challenge obvious answers**: "Have you considered the case where...?"
- **Task splits**: for coarse tasks, propose a specific split and ask if the
  granularity is right.
- **Never answer design questions for the user.**

### Step 3: Wait for the answer

Do not proceed until the user responds.

### Step 4: Propose artifact update

Based on the answer, draft a concrete change to spec.md or tasks.md.
Show the diff or new section text.

### Step 5: Apply after confirmation

Update the artifact:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.edit","params":{"number":123,"section":"spec","expected_sha256":"<data.sha256 of issue.spec.section>","body":"<updated spec body>"}}
JSON
```

Or for tasks.md:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.edit","params":{"number":123,"section":"tasks","expected_sha256":"<data.sha256 of issue.spec.section>","body":"<updated tasks body>"}}
JSON
```

`expected_sha256` names the text the edit was made from. Take it from
`data.sha256` of the `issue.spec.section` read, and leave it out only while the
section is empty. When the edit is refused because the section changed, read it
again and redo the change on that text.

### Step 6: Move to next point

Repeat steps 1-5 for each selected deepening point.

## Artifact update rules

- **Spec-level changes**: update spec.md (user stories, FRs, edge cases, NFRs).
- **Task-level changes**: update tasks.md (split tasks, add test entries, mark dependencies).
- **Plan-level changes**: if deep-dive reveals a plan-level change, note it for
  gwt-plan-spec follow-up rather than modifying plan.md directly.
- **Preserve structure**: make surgical edits, do not rewrite entire sections.

## Exit criteria

- All selected deepening points have been addressed with user input.
- Artifact updates have been applied.
- `Question Ledger` records the selected points, answers, and any remaining
  backlog disposition.
- `Depth Gate` is `complete` or `deferred(<reason>)`.
- A summary of changes is presented:

```text
## Deepening Summary: SPEC-<id>

Points addressed: <N> / <total selected>
spec.md changes: <list of sections updated>
tasks.md changes: <list of tasks split/added>
Plan-level notes: <any items for gwt-plan-spec follow-up>

Remaining points for future deepening: <list or "none">
```

- If further deepening is needed, suggest re-running with remaining points.
- If the SPEC is now planning-ready, suggest `gwt-plan-spec`.
