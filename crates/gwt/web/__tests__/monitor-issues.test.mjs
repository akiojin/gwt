import test from "node:test";
import assert from "node:assert/strict";
import { clockTime, issueRecord } from "../monitor-issues.js";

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
});
