import test from "node:test";
import assert from "node:assert/strict";
import { clockTime, issueRecord, issueStartReason, monitorIssuePanels, startHolds } from "../monitor-issues.js";

const at = new Date(2026, 11, 24, 14, 30).toISOString();
const running = { enabled: true, state: "active", active_count: 1, max_active_agents: 4 };

test("a GitHub limit says why and when reads continue, also while the project is stopped", () => {
  const github_budget = { core: { throttled: true, reason: "Secondary rate limit", backoff_until: at }, graphql: { throttled: false } };
  const [hold, ...rest] = startHolds({ ...running, github_budget });
  assert.deepEqual(rest, []);
  assert.equal(hold.title, "GitHub limit reached");
  assert.equal(hold.detail, "Secondary rate limit (core).");
  assert.equal(hold.resume, `Reads continue at ${clockTime(at)}.`);
  assert.deepEqual(startHolds({ enabled: false, github_budget }).map(item => item.key), ["github:core", "stopped"]);
  assert.equal(startHolds({ ...running, github_budget: { core: { throttled: true } } })[0].resume, "GitHub gave no time to continue.");
});

test("each reason nothing starts is named, and a running project with a free place has none", () => {
  const keys = status => startHolds({ ...running, ...status }).map(hold => hold.key);
  assert.deepEqual(keys({}), []);
  assert.deepEqual(keys({ active_count: 4 }), ["full"]);
  assert.deepEqual(keys({ enabled: false, drain: { deadline_ms: 1 } }), ["drain"]);
  assert.deepEqual(keys({ enabled: false, drain: { deadline_ms: 1 }, active_count: 0 }), ["stopped"]);
  assert.deepEqual(keys({ quota_hold: { provider: "codex", reset_at: at }, active_count: 4 }), ["quota"]);
  assert.deepEqual(keys({ update_drain: {} }), ["update"]);
  assert.deepEqual(keys({ state: "auth_required" }), ["auth"]);
  assert.deepEqual(keys({ state: "settings_required" }), ["settings"]);
  assert.deepEqual(keys({ state: "error", last_error: "Scan failed" }), ["error"]);
  assert.deepEqual(startHolds(null), []);
});

test("one issue's own reason comes from its inbox state", () => {
  const item = (state, extra = {}) => ({ state, issue: { number: 7, title: "Seven", state: "open" }, ...extra });
  assert.equal(issueStartReason(item("blocked_by_dependency", { dependency: { blocked_by: [{ number: 5 }, { number: 6 }] } })), "Waits for #5, #6");
  assert.equal(issueStartReason(item("queued", { dependency: { blocked_by: [], cycle: true } })), "Its dependencies wait for each other.");
  assert.equal(issueStartReason(item("blocked_by_claim")), "Another computer is working on it.");
  assert.equal(issueStartReason(item("not_ready")), "Its plan or tasks are missing.");
  assert.equal(issueStartReason(item("queued")), "");
  assert.equal(issueStartReason(undefined), "");
  const seen = [];
  assert.equal(issueStartReason(item("needs_human"), { reason: "Pick one" }, entry => { seen.push(entry); return "Pick one"; }), "Pick one");
  assert.equal(seen[0].monitor_state, "needs_human");
  assert.equal(seen[0].state, "open");
  assert.deepEqual(seen[0].human_attention, { reason: "Pick one" });
});

test("the panels list what failed to start and the next five in queue order", () => {
  const inboxByIssue = Object.fromEntries([1, 2, 3].map(number => [number, { state: number === 3 ? "launch_failed" : "queued",
    issue: { number, title: `Issue ${number}`, state: "open" }, error_message: number === 3 ? "No window" : null }]));
  const model = { statusObserved: true, inboxByIssue, status: { ...running, terminal_queue: [2, 1, 4, 5, 6, 7].map(number => ({ number })) } };
  const panels = monitorIssuePanels(model, entry => entry.error_message || "");
  assert.deepEqual(panels.failures, [{ number: 3, title: "Issue 3", reason: "No window" }]);
  assert.deepEqual(panels.next.map(item => item.number), [2, 1, 4, 5, 6]);
  assert.equal(panels.waiting, 6);
  assert.deepEqual(monitorIssuePanels({ ...model, statusObserved: false, status: { enabled: false } }).holds, [], "an unread status is not a stopped project");
});

test("the automatic record gives tries, the closed merge gate and the review", () => {
  const status = { autonomous_issues: [{ issue_number: 7, attempts: 3, gate_hold: { reason: "Checks are running", since: at, scans: 4 },
    review_failure: { findings: ["No test for the empty list"], criteria: [] } }] };
  assert.deepEqual(issueRecord(status, 7), { attempts: 3, gate: `Checks are running (since ${clockTime(at)})`, review: "No test for the empty list" });
  assert.equal(issueRecord(status, 8), null);
});
