import test from "node:test";
import assert from "node:assert/strict";
import { clockTime, issueRecord, reviewInWords, startWaitHelp, startWaitLabel } from "../monitor-issues.js";

const at = new Date(2026, 11, 24, 14, 30).toISOString();

test("the automatic record gives tries, the closed merge gate and the review", () => {
  const status = { autonomous_issues: [{ issue_number: 7, attempts: 3, gate_hold: { reason: "Checks are running", since: at, scans: 4 },
    review_failure: { findings: ["No test for the empty list"], criteria: [] } }] };
  assert.deepEqual(issueRecord(status, 7), { attempts: 3, gate: `Checks are running (since ${clockTime(at)})`, review: "No test for the empty list" });
  assert.equal(issueRecord(status, 8), null);
});

// SPEC pr-management FR-006 (AC-009).
test("a PR returned on GitHub, or still checked by it, says who it waits for", () => {
  const gate = reason => issueRecord({ autonomous_issues: [{ issue_number: 7, attempts: 1, gate_hold: { reason } }] }, 7).gate;
  assert.equal(gate("ci: required checks of develop not passed: test (failed); review: changes requested on GitHub"),
    "ci: required checks of develop not passed: test (failed); a reviewer, who asked for changes on GitHub");
  assert.equal(gate("checking: GitHub has not said whether the PR can merge"), "GitHub, which is still checking whether it can be merged");
  assert.equal(gate("approval: required on GitHub"), "an approval on GitHub; it merges by itself after that");
});

// The texts of `review_retry_hold_reason`, without a commit or an attempt count.
test("how a review stands is told in words, and any other text stays", () => {
  const says = rest => reviewInWords(`independent review for PR #3 ${rest}`);
  assert.equal(says(`at 7f82b7f2 is backing off until ${at} (attempt 1/3 failed: No agent is free)`),
    `The review of pull request #3 is tried again at ${clockTime(at)}. Try 1 of 3 failed: No agent is free`);
  assert.equal(says(`waits to start, next try at ${at}: Every place is taken`), `The review of pull request #3 waits to start and is tried again at ${clockTime(at)}: Every place is taken`);
  assert.equal(says("at 7f82b7f2 returned a FAIL verdict (review 1/3); dispatch waits for a new PR head"),
    "The review of pull request #3 asked for changes. It is reviewed again once the pull request changes.");
  assert.equal(says("at 7f82b7f2 failed 3/3 times (last error: it ended); dispatch stops until the PR head changes or the operator steers"),
    "The review of pull request #3 failed 3 times, the last one with: it ended. The Project Manager looks at it.");
  assert.equal(reviewInWords("Which format?"), "Which format?");
});

// scheduler FR-072: the words are those of `unavailable_tools_reason`.
test("a list of tools that cannot be read is named, not an agent that cannot start", () => {
  const cause = "gwt cannot read its list of tools and accounts, /home/dev/.gwt/machine-state/execution-environments.json: key must be a string at line 1 column 2. Repair the file, or move it away to start with an empty list";
  const wait = { code: "member_unavailable", message: "No agent can start this issue right now.",
    detail: `scheduled_member_unavailable: expected local idle member m1; current absent; no tool can start this Issue now: ${cause} (including pending claims/deliveries)` };
  assert.equal(startWaitLabel(wait), `${cause}.`);
  assert.equal(startWaitHelp(wait), null);
  const other = { ...wait, detail: "scheduled_member_unavailable: expected local idle member m1; current absent" };
  assert.equal(startWaitLabel(other), wait.message);
  assert.equal(startWaitHelp(other).to, "accounts");
});

// SPEC task-conversation-screen FR-069.
test("a reason that a person can lift names the way to do it, and the others name none", () => {
  const help = wait => startWaitHelp(wait);
  assert.deepEqual(help({ code: "dependency", blocked_by: [5] }), { kind: "task", label: "Open #5", number: 5 });
  assert.equal(help({ code: "dependency", blocked_by: [5, 6] }), null, "each of several can be opened from the sentence");
  assert.equal(help({ code: "criteria_missing" }).kind, "ask");
  assert.deepEqual(["auto_start_stopped", "first_order", "tool_sign_in", "github_sign_in", "slots_full"].map(code => help({ code }).to), ["tasks", "needs", "accounts", "github", "limit"]);
  assert.equal(help({ code: "branch_protection", link: "https://github.com/example/repo/settings/branches" }).href, "https://github.com/example/repo/settings/branches");
  assert.equal(help({ code: "branch_protection" }), null);
  assert.deepEqual(help({ code: "pull_request_open", link: "https://github.com/example/repo/pull/7" }), { kind: "link", label: "Open the pull request", href: "https://github.com/example/repo/pull/7" });
  for (const code of ["github_limit", "update_pending", "memory_low", "retry_later", "already_working", "something_new", undefined]) assert.equal(help({ code }), null);
});
