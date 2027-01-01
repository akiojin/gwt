/* issue-window-sole-work-surface FR-065, FR-066 — what the Tasks screen shows
 * of finished work. */
import { test } from "node:test";
import assert from "node:assert/strict";

import { createFinishedWork, finishedView, resultsView } from "../finished-work.js";
import { createUiStateStore } from "../ui-state-store.js";

const at = (days, hour) => { const day = new Date(2026, 11, 25 - days, hour); return day.toISOString(); };
const NOW = new Date(2026, 11, 25, 18).getTime();
const task = (issue_number, title, landed_at, rest = {}) => ({ issue_number, title, landed_at, tool: "codex", model: "gpt-6.1", minutes: 75, ...rest });

test("finished work is read when it is asked for, and only the latest answer counts", () => {
  const sent = [];
  const replies = createUiStateStore({ reply: null });
  const receive = reply => replies.update(() => ({ reply }));
  const work = createFinishedWork({ send: message => sent.push(message), repliesModel: replies });
  assert.deepEqual(sent, [], "nothing is read before the screen shows it");
  work.load();
  work.load();
  assert.deepEqual(sent.map(message => message.kind), ["load_finished_work", "load_finished_work"]);
  receive({ request_id: sent[0].request_id, rows: [], finished: [task(1, "Old", at(0, 9))] });
  assert.equal(work.store.read().finished, null, "an older answer changes nothing");
  receive({ request_id: sent[1].request_id, rows: [], finished: [task(2, "New", at(0, 9))] });
  assert.equal(work.store.read().loading, false);
  work.load();
  receive({ request_id: sent[2].request_id, rows: [], finished: [], error: "The records could not be read." });
  assert.equal(work.store.read().finished.length, 1, "a failure keeps what was read");
  assert.match(work.store.read().error, /could not be read/);
  work.load();
  work.disconnected();
  assert.match(work.store.read().error, /Not connected/);
  const desk = "model-server-1", local = { ...task(3, "Easy", at(0, 9)), tool: desk, model: "qwen3-coder" };
  work.load();
  receive({ request_id: sent.at(-1).request_id, rows: [], finished: [local], names: { [desk]: "Local model desk" } });
  assert.equal(finishedView(work.store.read(), { now: NOW }).days[0].rows[0].work, "Local model desk · qwen3-coder");
});

test("finished tasks stand under their day with the tool, the model and the time", () => {
  const work = { error: "", loading: false, finished: [
    task(9, "Shared status bar", at(0, 14)), task(8, null, at(0, 9), { model: null, minutes: 12 }), task(7, "Queue order", at(1, 20)), task(6, "Setup", at(9, 8), { minutes: null }),
  ] };
  const { days } = finishedView(work, { now: NOW });
  assert.deepEqual(days.map(day => [day.label, day.rows.map(row => row.number)]), [["Today", [9, 8]], ["Yesterday", [7]], [days[2].label, [6]]]);
  assert.match(days[2].label, /Dec 16/);
  assert.deepEqual(days[0].rows.map(({ title, at, work, time }) => [title, at, work, time]),
    [["Shared status bar", "14:00", "Codex · gpt-6.1", "1h 15m"], ["Issue #8", "09:00", "Codex", "12m"]]);
  assert.equal(days[2].rows[0].time, "");
  // task-conversation-screen FR-086.
  const decided = own_decisions => finishedView({ error: "", loading: false, finished: [task(1, "Tabs", at(0, 9), { own_decisions })] }, { now: NOW }).days[0].rows[0].decided;
  assert.deepEqual([decided(2), decided(undefined)], ["2 decided without asking you", ""]);
  const found = query => finishedView(work, { now: NOW, query }).days.flatMap(day => day.rows.map(row => row.number));
  assert.deepEqual([found("queue"), found("#9"), found("nothing")], [[7], [9], []]);
  assert.equal(finishedView({ finished: null, error: "", loading: true }).days, null);
});

test("results stand by kind and the highest level first, and a row without a model keeps its tool", () => {
  const row = (kind, level, done, model = "m") => ({ kind, level, tool: "codex", model, done, first_try: done, sent_back: 0, raised: 1, gave_up: 0, median_minutes: 65 });
  const { rows } = resultsView({ error: "", loading: false, rows: [row("implementation", "level_1", 4), row(null, null, 9, null), row("implementation", "level_2", 2), row("design", "level_3", 1)] });
  assert.deepEqual(rows.map(({ kind, level }) => `${kind} ${level}`), ["Design Level 3", "Implementation Level 2", "Implementation Level 1", "Kind not set No level"]);
  assert.deepEqual(rows[0].counts, [["Finished", 1], ["First try", 1], ["Returned", 0], ["Raised", 1], ["Gave up", 0]]);
  assert.equal(rows[0].time, "1h 5m");
  assert.equal(rows[3].model, "Tool default");
  assert.deepEqual(resultsView({ rows: [] }, { tokens: { input: 12_300, cached: null, output: 40 }, verification: { capacity: 4, running: 1, available: 3 } }).measured,
    ["Tokens used today: 12.3K in · 40 out", "Checks running on this computer: 1 of 4"]);
  assert.deepEqual(resultsView({ rows: [] }, { tokens: null, verification: null }).measured, [], "what could not be measured is left out");
  assert.deepEqual(resultsView({ rows: [] }).measured, []);
});

test("each tool stands with its chance now and why it has it", () => {
  const score = (finished, rest = {}) => ({ finished, first_try: finished, returned: 0, corrected: 0, worked_minutes: 25, quality: 1, speed: 1, weight: 1, ...rest });
  const row = (tool, chance, own) => ({ tool, name: "", level: "level_2", model: "m", chance, score: own });
  const { tools } = resultsView({ rows: [], tools: [
    row("claude", 50, score(12, { first_try: 9, returned: 2, corrected: 1, quality: 1.2, speed: 1.4 })),
    row("codex", 25, score(9, { quality: 0.5 })),
    row("grok", 13, score(10, { speed: 0.6 })),
    row("glm", 12, score(30)),
    row("copilot", null, null),
    { ...row("codex", null, null), last_resort: true },
  ] });
  assert.deepEqual(tools.map(({ chance, why }) => [chance, why]), [
    ["50%", "Less of its work comes back and it is faster than usual"],
    ["25%", "Its results count once it has finished 10"],
    ["13%", "It is slower than usual"],
    ["12%", "As good and as fast as usual"],
    ["—", "Takes no new work now"],
    ["—", "Used only when no other tool has room"],
  ]);
  assert.deepEqual(tools[0].counts, [["Finished", 12], ["First try", 9], ["Came back", 3]]);
  assert.deepEqual([tools[0].level, tools[0].time, tools[4].time], ["Level 2", "25m", "—"]);
  assert.deepEqual(resultsView({ rows: [] }).tools, [], "an answer of an older gwt has none");
});
