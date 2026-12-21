## Mode detection

1. If the invocation includes `#N` or an Issue URL, read the Issue with JSON
   operations `issue.view`, `issue.comments`, and `issue.linked_prs`.
2. If the Issue has a SPEC body header, use design-gated mode.
3. If the Issue has no SPEC body header, use direct mode.
4. If no owner Issue exists, use standalone mode.

## Behavior-preserving branch

All three modes share this branch. It is not a separate skill.

1. At the start, answer one question and record the answer:
   "What behavior does this change promise not to change?"
   Decide from that answer, not from the commit type, subject, or diff size.
   With no promise, skip steps 2 and 3 only. In mixed work, apply steps 2 and 3
   only to the promised parts. Step 5 is required for every answer in every
   mode. No PM pre-classification is needed.
2. Record the promise where acceptance already lives. Cite the existing SPEC
   criterion ID if one covers it; otherwise add one line to the owner Issue's
   acceptance criteria. In standalone mode without an owner Issue, add one line
   to the task acceptance criteria captured at the start. Do not create an
   Issue or a ledger only for this record.
3. For promised behavior:
   1. Pass the existing tests that observe it on the pre-change version.
   2. Add a test only where observation is missing, and pass it on the
      pre-change version. When existing tests suffice, add none.
   3. Change in small steps and pass the same tests with the same expectations.

   Record a change in how a test observes (how it drives the code or what it
   targets) separately from a change in expected results. Test-line diffs only
   mark where to review; never use them to change expectations or to decide
   pass or fail automatically.
4. For intentionally changed behavior, keep RED → GREEN. A test that already
   failed before the change is not evidence of preservation. A pass on the
   pre-change version is not a RED.
5. Once the diff is settled and before final verification, compare the output,
   errors, and side effects of every changed existing path with the start
   answer once, including when the answer was "no promise". If production code
   changes afterwards, redo only the changed part. Paths that are only newly
   added are out of scope. If the answer missed something, update it and
   observe that behavior on the pre-change version; if the difference is
   intended, state it in the acceptance criteria. If the pre-change version
   cannot be observed, record it as unverified and do not claim it was
   preserved.
6. Record the pre- and post-change versions, tests and results, intended
   differences, and unverified points in the existing PR and verification
   records.
7. Record the smallest reversible option and continue. Ask for approval only
   for hard-to-reverse decisions, such as a public contract change.
8. Recommended, not completion conditions: do not abstract until the same shape
   repeats three or more times; remove leftovers only after confirming nothing
   references them, then test again.

## design-gated mode

Use this for section-managed SPEC Issues.

1. Read SPEC sections with JSON operations `issue.spec.read` or
   `issue.spec.section`.
2. If `plan` or `tasks` is missing or incomplete, stop before production edits
   and route to `gwt-plan-spec`.
3. Run the Board active-claim preflight for the owner before choosing a task
   slice.
4. Select the next incomplete task in dependency order.
5. Execute strict TDD for changed behavior: write the RED test first, confirm
   it fails for the expected reason, implement the minimum GREEN change, then
   refactor. Handle promised behavior through the behavior-preserving branch,
   and always run its step 5 review.
6. Update the owner Issue tasks section through `issue.spec.edit` as tasks are
   completed.

## direct mode

Use this for plain Issues.

1. Establish the issue facts from JSON operations `issue.view`,
   `issue.comments`, and `issue.linked_prs`.
2. For bugs, prove the root cause before editing production code. Do not
   guess-fix.
3. Classify `Spec Status`: `ALIGNED`, `IMPLEMENTATION-GAP`, `SPEC-GAP`, or
   `SPEC-AMBIGUOUS`.
4. If the intended behavior needs design ownership first, route to
   `gwt-discussion` or `gwt-register-issue`; otherwise continue in direct mode.
5. Execute strict TDD with the same Red-Green-Refactor loop. Handle
   promised behavior through the behavior-preserving branch, and always run
   its step 5 review.
6. After verification and PR handoff, post the durable closure comment with
   root cause, changed files, verification evidence, PR link, and remaining
   work if any.

## standalone mode

Use this when the user provides an approved implementation task without an
owner Issue.

1. Capture the task description, acceptance criteria, and target files.
2. Identify the narrowest test location from the existing codebase.
3. Execute strict TDD with the same Red-Green-Refactor loop. Handle
   promised behavior through the behavior-preserving branch, and always run
   its step 5 review.
4. Do not create Issues or SPECs unless the work proves to need durable design
   ownership.
