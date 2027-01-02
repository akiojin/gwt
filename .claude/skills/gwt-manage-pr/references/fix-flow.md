# PR Fix Flow (Detailed)

## Step 1: Verify gh authentication

- Run `gh auth status` in the repo with escalated scopes (workflow/repo).
- If `GH_TOKEN` / `GITHUB_TOKEN` is set, allow direct REST auth without blocking on `gh auth status`.
- If unauthenticated, ask the user to log in before proceeding.

## Step 2: Resolve the PR

- Prefer the current branch PR through JSON operation `pr.current`.
- If the user provides a PR number or URL, use that directly.

## Step 3: Inspect based on mode

### Conflicts Mode (`--mode conflicts`)

- Check `mergeable` and `mergeStateStatus` fields.
- If `CONFLICTING` or `DIRTY`, report conflict details.
- If `BEHIND`, follow BRANCH-BEHIND below; being behind is not a conflict.
- Default resolution of a conflict: `git fetch origin <base> && git merge origin/<base>`.
- Do not recommend rebase for gwt PR maintenance.

### Reviews Mode (`--mode reviews`)

- Fetch reviews with `CHANGES_REQUESTED` state.
- Fetch ALL reviewer comments (review summaries, inline review comments, issue comments) without truncation through REST.
- Fetch unresolved review threads using GraphQL only.
- Display reviewer, comment body (full text), file path, and line number.

### Checks Mode (`--mode checks`)

- Inspect failing CI checks through JSON operation `pr.checks`.
- Fetch GitHub Actions logs through JSON operations `actions.logs` or
  `actions.job_logs` and extract failure snippets.
- For external checks (Buildkite, etc.), report URL only.
- When the failure is transient (infrastructure, flake), re-run through
  JSON operation `actions.rerun` instead of pushing a throwaway commit:
  `{"run_id":<id>,"failed_only":true}` for a whole run, `{"job_id":<id>}`
  for a single job. It refuses ids the current repository does not own.

### All Mode (`--mode all`)

- Run all inspections above.

## Step 4: Produce Diagnosis Report

Include the blocking verdict, evidence, and next action; this structure is an example:

```text
## Diagnosis Report: PR #<number>

**Merge Verdict: BLOCKED | CLEAR**
Blocking items: <N>

---

### BLOCKING

#### B1. [CATEGORY] <1-line title>
- **What:** Factual statement (no speculation)
- **Where:** file_path:line_number / check name / branch ref
- **Evidence:** Verbatim quote from script output
- **Action:** Specific fix (file path, command, or code change)
- **Auto-fix:** Yes | No (needs confirmation)

---

### INFORMATIONAL
#### I1. [CATEGORY] <1-line title>
- **What / Note**

---

**Summary:** <N> blocking items to fix, <M> informational items noted.
```

### Classification rules

- **BLOCKING:** CONFLICTING/DIRTY merge state, `BEHIND` unless its `pr.list` row has `required_status_checks_strict: false` or a `default_action` that starts with `leave:`, CI failure/cancelled/timed_out/action_required, CHANGES_REQUESTED, unresolved review threads
- **INFORMATIONAL:** Comments without change requests, pending CI, outdated review threads

### Category labels

`CONFLICT`, `BRANCH-BEHIND`, `CI-FAILURE`, `CI-PENDING`, `CHANGE-REQUEST`, `UNRESOLVED-THREAD`, `REVIEW-COMMENT`

### Auto-fix judgment

- **Yes:** CI-FAILURE code fixes, reviewer instructions addressable with high confidence
- **No (needs confirmation):** Merge conflicts you cannot resolve confidently, low-confidence reviewer instructions, design decisions

**Each CHANGE-REQUEST and each UNRESOLVED-THREAD is a separate B-item.**

## Step 5: Decide execution path

- All blocking items `Auto-fix: Yes` --> proceed directly to step 6.
- Any blocking item `Auto-fix: No` --> ask user about those items only.

## Step 6: Implement fixes

- Apply the fixes, summarize diffs/tests.
- After applying fixes, commit changes and push to the PR branch.
- Verify push succeeded before proceeding to step 7.

### Fix Strategies

#### BRANCH-BEHIND

- Read the PR's `pr.list` row before changing anything. A base merge moves the
  HEAD and starts every required check again.
- When the row has `required_status_checks_strict: false` or a `default_action`
  that starts with `leave:`, leave the PR `BEHIND`. It merges as it is; a merge
  queue tests it on the latest base itself.
- Otherwise (strict, or strict is unknown because the field or the row is
  missing), run JSON operation `pr.update_branch`, or hand it to the PM when the PM owns synchronization.
- If the update reports a conflict, switch to CONFLICT handling.

#### CONFLICT

- Inspect conflicting files and reason about behavioral impact of each side.
- If correct merge is clear and low-risk, resolve it, run checks, push.
- If not clear, present conflict summary and ask user.

## Step 7: Reply to ALL reviewer comments and resolve threads (mandatory)

> **CRITICAL:** Every unresolved review thread MUST be addressed before resolution.

- For each unresolved thread:
  - Addressed: "Fixed: <what was done in commit abc1234>."
  - Not addressed: "Not addressed: <reason>."
- Use JSON operation `pr.review_threads.reply_and_resolve` once per thread,
  always specifying `thread_id` for an individual response.
- Omitting `thread_id` processes all unresolved threads with the same `body`.
  Existing identical replies are not repeated, and outdated threads are
  resolved without a new reply.
- Re-check unresolved threads after the calls to verify that all were handled.
- Requires `Repository Permissions > Contents: Read and Write`.
- Resolve threads after code fix is pushed. Do not wait for CI.
- GraphQL only for thread operations. If rate-limited, back off and retry.

### Targeted reply format

`body` contains plain text reply content. JSON array bodies are rejected.
Send one envelope per thread:

```json
{"schema_version":1,"operation":"pr.review_threads.reply_and_resolve","params":{"number":123,"thread_id":"PRRT_xxx123","body":"Fixed: refactored the method as suggested."}}
```

## Step 8: Notify reviewers (mandatory)

- Post comment via JSON operation `pr.comment`.
- Include summary of what was fixed (list each B-item and action taken).
- This step is not optional.

## Step 9: Verify fix (mandatory)

- Re-run inspection with `--mode all` (regardless of initial mode).
- Exit code 0 --> all resolved --> report success.
- Exit code 1 --> issues remain --> go back to step 4.
- CI pending/queued --> check at most 3 times with JSON operation `pr.checks`, waiting no more than 30 seconds between checks.
- If checks are still pending after the bounded checks, post JSON operation
  `board.post` with `params.kind:"status"` or `params.kind:"handoff"`, the PR
  number, pending check names, and resume command. For autonomous / Issues
  launches, declare `scheduler.wait` with the explicit owner Issue number
  in `params.number`, `reason`, and `resume_condition`. Keep the execution Active
  and auto-merge enabled; resume bounded checks when CI progresses and clear
  the wait with `params.clear:true`. Without a Monitor owner, use the notification
  only. Do not emit `params.kind:"blocked"` or NeedsHuman or call
  `execution.blocked` for pending-only CI. The Ready / required CI / auto-merge
  gates still apply; pending checks do not prove delivery.
- After fix push, run the same bounded CI check path for the new run.

## Loop Safety Guard

- CI pending alone never counts toward the failure guard and never requires a
  human decision to keep waiting in an autonomous launch.
- Same CI check name fails 3 consecutive iterations:
  1. Report which check, what was tried each iteration, what keeps failing.
  2. Ask user: **continue** / **abort** / **change approach**.
  3. Only proceed after explicit user decision.
- Different checks failing in different iterations do NOT trigger the guard.
- A human decision, unsafe operation, or actual tool refusal still follows the
  existing blocked escalation contract in `gwt-coordination`.

## Anti-Patterns (Prohibited)

| Prohibited | Required Alternative |
|---|---|
| "We should look into..." | "Edit `path/file.ts:42` to..." |
| "There seem to be some issues" | "3 blocking items detected" |
| "This might be causing..." | "Root cause: `<error from log>`" |
| "Consider fixing..." / "It looks like..." | "Action: Fix `<what>` in `<where>`" |
| "Various CI checks are failing" | "2 CI checks failing: `build`, `lint`" |
| "Some reviewers have concerns" | "@reviewer1 requested: `<quote>`" |
| "I'll try to fix this" | "Action: \<specific fix\>" |

### Structural Prohibitions

- Prose paragraphs for reporting -- use B1/I1 item format exclusively.
- Omitting the Evidence field in any BLOCKING item.
- Combining multiple independent problems into a single item.
- Omitting file paths or line numbers when the script output contains them.

## Canonical Command Reference

```json
{"schema_version":1,"operation":"pr.current","params":{}}
{"schema_version":1,"operation":"pr.checks","params":{"number":123}}
{"schema_version":1,"operation":"pr.reviews","params":{"number":123}}
{"schema_version":1,"operation":"pr.review_threads","params":{"number":123}}
{"schema_version":1,"operation":"pr.review_threads.reply_and_resolve","params":{"number":123,"thread_id":"PRRT_xxx123","body":"Fixed: ..."}}
{"schema_version":1,"operation":"pr.comment","params":{"number":123,"body":"<summary comment>"}}
```

## Output Examples

### Diagnosis Report

```text
## Diagnosis Report: PR #123

**Merge Verdict: BLOCKED**
Blocking items: 3

---

### BLOCKING

#### B1. [CI-FAILURE] TypeScript build fails
- **What:** `build` check failed with compilation error
- **Where:** `src/utils/parser.ts:42` / check: `build`
- **Evidence:** `error TS2345: Argument of type 'string' is not assignable to parameter of type 'number'.`
- **Action:** Edit `src/utils/parser.ts:42` -- change `parseInt(value)` to pass the correct type
- **Auto-fix:** Yes

#### B2. [CHANGE-REQUEST] @reviewer1 requests error handling
- **What:** Reviewer requested try-catch around API call
- **Where:** `src/api/client.ts:88`
- **Evidence:** "@reviewer1: Please wrap this fetch call in a try-catch block."
- **Action:** Add try-catch in `src/api/client.ts:88` around the `fetch()` call
- **Auto-fix:** Yes

#### B3. [CONFLICT] Merge conflict with main
- **What:** 2 files have merge conflicts
- **Where:** `src/config.ts`, `src/index.ts` / branch: `main`
- **Evidence:** `Mergeable: CONFLICTING, Merge State: DIRTY`
- **Action:** Merge `origin/main` and resolve conflicts in listed files
- **Auto-fix:** No (needs confirmation)

---

### INFORMATIONAL
#### I1. [REVIEW-COMMENT] Code style suggestion
- **What / Note:** @reviewer2 suggested extracting a helper function -- non-blocking style preference

---

**Summary:** 3 blocking items to fix, 1 informational item noted.
```

### Reply and Resolve Output

```text
OK: PRRT_xxx123 (src/main.ts:42)
OK: PRRT_xxx456 (src/utils.ts:15)

Result: 2 resolved, 0 failed, 2 total
```
