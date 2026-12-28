/* project-list-screen FR-009, FR-010 — what the list says about every project. */
import { test } from "node:test";
import assert from "node:assert/strict";

import { createProjectListNow } from "../project-list-now.js";

const known = (count, unread_projects = 0) => ({ count, unread_projects });
function fixture() {
  const sent = [];
  const now = createProjectListNow({ send: message => sent.push(message) });
  return { now, sent, said: () => now.store.read().today.map(({ value, label }) => `${value} ${label}`) };
}

test("today is read when the list shows and when a task leaves meanwhile, not otherwise", () => {
  const { now, sent } = fixture();
  now.connected();
  now.receive({ kind: "side_list", removed: ["a"] });
  assert.deepEqual(sent, [], "nobody looks at the list");
  now.show(true);
  now.show(true);
  assert.deepEqual(sent, [{ kind: "load_today", request_id: 1 }]);
  now.receive({ kind: "side_list", removed: [] });
  assert.equal(sent.length, 1);
  now.receive({ kind: "side_list", removed: ["a"] });
  assert.equal(sent.length, 2);
  now.connectionLost();
  now.receive({ kind: "side_list", removed: ["b"] });
  assert.equal(sent.length, 2);
  now.connected();
  assert.equal(sent.length, 3, "the reply before a lost connection never comes");
  now.show(false);
  now.connected();
  assert.equal(sent.length, 3);
});

test("a number nobody knows is left out, and one that is partly known is a minimum", () => {
  const { now, said } = fixture();
  assert.deepEqual(said(), []);
  now.connected();
  now.show(true);
  now.receive({ kind: "provider_usage", consumption: [] });
  now.receive({ kind: "today", request_id: 1, finished: known(0), landed: known(0, 1) });
  assert.deepEqual(said(), ["0 tasks finished"], "a project that was not read is not zero");
  now.receive({ kind: "side_list", removed: ["a"] });
  now.receive({ kind: "today", request_id: 1, finished: known(9), landed: known(9) });
  assert.deepEqual(said(), ["0 tasks finished"], "an older answer changes nothing");
  now.receive({ kind: "today", request_id: 2, finished: known(1), landed: known(1, 1) });
  now.receive({ kind: "provider_usage", consumption: [
    { provider: "claude_code", today: { input: 1_000_000, output: 200_000, cached: 40_000 } }, { provider: "codex", today: { input: 0, output: 1_000, cached: 0 } }] });
  assert.deepEqual(said(), ["1.2M tokens", "1 task finished", "1+ pull requests merged"]);
  now.receive({ kind: "machine_settings", daily_tokens_millions: 500 });
  assert.equal(said()[0], "1.2M of 500M tokens", "the amount the person set stands beside it");
  now.receive({ kind: "provider_usage", consumption: [
    { provider: "claude_code", partial: true, today: { input: 1_000_000, output: 200_000, cached: 40_000 } }] });
  assert.equal(said()[0], "1.2M+ of 500M tokens", "older conversations were left out");
});

test("the tasks at once need both the limit and the list, and never count below no place", () => {
  const { now } = fixture();
  const projects = running => ({ loaded: true, projects: running.map(count => ({ running: count })) });
  now.setProjects(projects([2, 1]));
  assert.equal(now.store.read().atOnce, null);
  now.receive({ kind: "machine_settings", worker_count: 5 });
  assert.deepEqual(now.store.read().atOnce, { running: 3, limit: 5, taken: 3, free: 2 });
  now.receive({ kind: "machine_settings", worker_count: 2 });
  assert.deepEqual(now.store.read().atOnce, { running: 3, limit: 2, taken: 3, free: 0 }, "a lower limit lets running tasks go on");
  now.receive({ kind: "machine_settings", worker_count: 5 });
  now.setProjects({ loaded: true, projects: [{ running: 1, places: 3 }, { running: 0, places: 2 }] });
  assert.deepEqual(now.store.read().atOnce, { running: 1, limit: 5, taken: 5, free: 0 }, "agents that wait keep their places");
  now.receive({ kind: "machine_settings", worker_count: null });
  assert.equal(now.store.read().atOnce, null);
});

test("today is read again when a whole list comes without a task it had", () => {
  const { now, sent } = fixture();
  now.connected();
  now.show(true);
  const list = (full, ids, removed = []) => now.receive({ kind: "side_list", full, tasks: ids.map(id => ({ id })), removed });
  list(true, ["a", "b"]);
  assert.equal(sent.length, 1, "the first list takes nothing away");
  list(false, ["c"]);
  list(true, ["a", "b", "c"]);
  assert.equal(sent.length, 1);
  list(true, ["a", "b"]);
  assert.equal(sent.length, 2, "the project of c was closed");
  now.connectionLost();
  now.connected();
  list(true, ["a"]);
  assert.equal(sent.length, 3, "a new connection reads it anyway");
});

test("the hours of today are the tokens of all tools together, and nothing is drawn without them", () => {
  const { now } = fixture();
  const hours = at => Array.from({ length: 24 }, (_, hour) => at[hour] ?? 0);
  const entry = (provider, at) => ({ provider, today: { input: 1, output: 0, cached: 0 }, today_hours: hours(at) });
  assert.equal(now.store.read().hours, null);
  now.receive({ kind: "provider_usage", consumption: [entry("codex", {}), entry("claude_code", {})] });
  assert.equal(now.store.read().hours, null, "a day without tokens has no bars");
  now.receive({ kind: "provider_usage", consumption: [entry("codex", { 9: 1_000, 12: 500 }), entry("claude_code", { 12: 1_500 })] });
  const { label, bars } = now.store.read().hours;
  assert.equal(label, "Tokens by hour. Most were used from 12:00 to 13:00.");
  assert.equal(bars.length, 24);
  assert.deepEqual(bars[12], { share: 100, label: "12:00 to 13:00: 2K tokens" });
  assert.deepEqual(bars[9], { share: 50, label: "09:00 to 10:00: 1K tokens" });
  assert.deepEqual(bars[0], { share: 0, label: "00:00 to 01:00: 0 tokens" });
  now.receive({ kind: "provider_usage", consumption: [{ provider: "codex", today: { input: 1, output: 0, cached: 0 } }] });
  assert.equal(now.store.read().hours, null, "an older gwt does not say the hours");
});
