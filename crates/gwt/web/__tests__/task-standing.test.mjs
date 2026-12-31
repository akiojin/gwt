// One value for every screen (work-item-model-unification FR-018, Issue #9167).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { standingView, withStandings } from "../task-standing.js";
import { TASK_GROUPS } from "../tasks-view.js";

const table = JSON.parse(readFileSync(new URL("./fixtures/task-states.json", import.meta.url), "utf8"));

test("AC-3: the pages show every answer of gwt and decide none of them", () => {
  const seen = new Set();
  for (const [state, answers] of Object.entries(table)) for (const [beside, standing] of Object.entries(answers)) {
    const view = standingView(standing);
    seen.add(view.group);
    assert.ok(TASK_GROUPS[view.group], `${state} ${beside}`);
    // AC-4: what needs a look says why.
    if (["needs", "error", "stopped"].includes(view.group)) assert.ok(view.reason, `${state} ${beside}`);
  }
  assert.deepEqual([...seen].sort(), Object.keys(TASK_GROUPS).sort(), "every heading comes from gwt");
  // The states of the queue and of the windows are details. None of these files
  // may make the state of a task out of them again.
  for (const file of ["task-standing.js", "task-screen.js", "tasks-view.js", "side-list.js", "app-chrome.js"]) {
    const source = readFileSync(new URL(`../${file}`, import.meta.url), "utf8");
    assert.doesNotMatch(source, /monitor_state|needs_human|launch_failed|status_category/, file);
  }
  const surface = readFileSync(new URL("../knowledge-kanban-surface.js", import.meta.url), "utf8");
  assert.equal(surface.match(/standingView\(/g).length, 2, "one place asks how a task stands");
  assert.doesNotMatch(surface, /return "(?:needs|error|stopped|active|backlog)"/);
});

test("a change keeps the rest, and the whole list replaces it", () => {
  const running = { state: "running" }, queued = { state: "queued" };
  const first = withStandings({}, { full: true, tasks: { 1: running, 2: queued } });
  assert.deepEqual(first, { 1: running, 2: queued });
  assert.deepEqual(withStandings(first, { full: false, tasks: { 3: queued }, removed: [1] }), { 2: queued, 3: queued });
  assert.deepEqual(withStandings(first, { full: true, tasks: { 3: queued }, removed: [] }), { 3: queued });
});

test("gwt has nothing to say of a task that waits in no queue", () => {
  assert.equal(standingView(undefined).group, "backlog");
  assert.equal(standingView(undefined, { closed: true }).group, "done");
});

test("a closed task is over, however the agent in a window that stayed ended", () => {
  const groups = state => standingView({ state, reason: "It broke." }, { closed: true });
  for (const state of ["error", "stuck", "not_queued", "finished"]) assert.deepEqual([groups(state).group, groups(state).halted], ["done", false], state);
  for (const [state, group] of [["running", "active"], ["needs_you", "needs"]]) assert.equal(groups(state).group, group);
});
