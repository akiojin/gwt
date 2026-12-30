## Mode detection

1. If the invocation includes `#N` or an Issue URL, read the Issue with JSON
   operations `issue.view`, `issue.comments`, and `issue.linked_prs`.
2. If the Issue has a SPEC body header, use design-gated mode.
3. If the Issue has no SPEC body header, use direct mode.
4. If no owner Issue exists, use standalone mode.

## Design rules

All three modes share this step. Before the first production edit, run
`design.catalog.read`. When the project has a design catalog, read the items
that apply and the `Design decisions` of the Issue, and the playbooks they name
in the [gwt-techniques skill](../../gwt-techniques/references/choosing.md).
When the work needs something other than those decisions, change that section
first, with the reason, and the code after it. The independent review judges
the pull request by both.

## Behavior-preserving branch

All three modes share this branch. It is not a separate skill.

1. At the start, answer one question and record the answer:
   "What behavior does this change promise not to change?"
   Decide from that answer, not from the commit type, subject, or diff size.
   With no promise, skip steps 2 and 3 only. In mixed work, apply steps 2 and 3
   only to the promised parts. Step 5 is required for every answer in every
   mode. No PM pre-classification is needed.

   When the answer needs support (for example, on handoff or in unfamiliar
   code), consider prior research and project semantic search via `gwt-search`,
   even with no promise. Neither running a search nor logging whether you
   searched is required by this step. Use code, docs and issues to identify
   the purpose, entry points, sources of generated files and ways to verify
   behavior.
   Check key facts against the source. With sufficient evidence for the target
   revision, no further search or tracing is needed.

   - Search misses do not prove absence. Read authoritative files directly
     when the index excludes them, is stale or unavailable, a query fails,
     or relevant results rank poorly. Ranking cannot establish call order
     or permission to edit. Check editing restrictions and compare the README
     and spec with the implementation.
   - If a gap still affects acceptance, choose the operation that best
     distinguishes success from failure. Break ties by how hard a mistake
     would be to undo, regardless of diff size. For one operation, consider
     tracing only the unresolved segment from entry through decisions to
     observable output or side effects. Tracing is optional.
   - At process, filesystem, and network boundaries, use safe, authorized,
     low-cost reads to inspect actual output when available. Defer writes
     and outbound requests to verification. Do not edit during research.
     Never automatically rewrite the spec to match the implementation.
   - Afterwards, handle clear in-scope discrepancies through normal changes
     and verification when intent and authority are clear. If authoritative
     sources disagree on acceptance, defer only the affected decision to the
     owner issue. Check existing issues for out-of-scope problems. If none
     covers the problem, file a new issue only if tracking is needed and
     authorized.

   In a project that keeps spec files (`specs/<area>/<id>.json`, or `.md`),
   `spec.read` and `spec.find` read a spec by its rules, and `spec.links` with
   a `path` names the criteria a file keeps, and with a `spec` the code and
   the tests that keep it. Decide what the work means for the specs before the
   first edit of product code: change the spec first, with `spec.edit`, when
   the behavior changes, or record `spec.decide` with the criteria the code is
   brought in line with, or with the reason why nothing a spec says changes.
   Name the criterion in a comment of the code that keeps it (`<spec-id>
   FR-001`): that comment is the link.

   Keep a few lines in the existing answer, handoff or standalone task record:
   revision, key paths and functions, relevant run/test instructions, editing
   restrictions and discrepancies. Do not copy search results or create a new
   ledger or notes file. Distinguish predictions from observations and unread
   code from behavior not observed before the change. Mark unsupported claims
   as unverified here and in step 5. Reading alone cannot prove preservation.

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
5. Once the diff is settled and before final verification, reuse the evidence
   from step 1. Regardless of what was traced, compare the output,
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
   completed. Pass `data.sha256` of the `issue.spec.section` read it was made
   from as `expected_sha256`; when it is refused, read again and redo it.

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
