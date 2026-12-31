import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { conditionsOf, createSite, heightOf, houseOf, HOUSE_ROWS, kindOf, recordOf, siteOf, sizeOf, tradeOf, workerOf } from "../site-work.js";

const record = (more = {}) => ({ phase: "implementing", conditions: { met: 1, total: 4 }, ...more });
const task = (more = {}) => ({ key: "a:153", number: 153, title: "fix(gui): keep the basket", sessions: [{ running: true, review: false, state: "running", commits: 2, tool: "Codex", ...more }] });
const siteFor = (state, facts = {}, session = {}) => siteOf(task(session), { state, record: record(facts) });

test("who has the work follows what gwt recorded", () => {
  assert.equal(tradeOf("waiting", { record: record() }), "foreman");
  assert.equal(tradeOf("running", { commits: 0 }), "architect");
  assert.equal(tradeOf("running", { commits: 3 }), "carpenter");
  assert.equal(tradeOf("running", {}), "carpenter", "an unknown number of commits is not none");
  assert.equal(tradeOf("running", { record: record({ phase: "reviewing" }), commits: 3 }), "inspector");
  assert.equal(tradeOf("running", { record: record({ gate_hold: { reason: "checks" } }), commits: 3 }), "inspector");
  assert.equal(tradeOf("running", { record: record({ phase: "delivering" }), commits: 3 }), "carrier");
  assert.equal(tradeOf("running", { record: record({ gate_hold: { failed_checks: { test: "x" } } }) }), "repairer");
  assert.equal(tradeOf("running", { record: record({ review_failure: { reviewed_sha: "a" } }) }), "repairer");
  assert.equal(tradeOf("running", { record: record({ phase: "reviewing", review_failure: { reviewed_sha: "a" } }) }), "inspector", "it is looked at again");
  assert.equal(tradeOf("idle", {}), null);
  assert.deepEqual([workerOf("done"), workerOf("error"), workerOf("idle")], [{ trade: "foreman", busy: false }, { trade: "repairer", busy: false }, null]);
});

test("the kind of a building: a label, then the title, otherwise a house", () => {
  assert.equal(kindOf({ title: "fix(gui): x", labels: ["enhancement"] }), "shop");
  assert.equal(kindOf({ title: "x", labels: [{ name: "Type: Bug" }] }), "garage");
  for (const [title, kind] of [["feat: x", "shop"], ["fix(gui)!: x", "garage"], ["test: x", "clock"], ["ci: x", "clock"], ["docs: x", "library"], ["perf(core): x", "mill"], ["Fixing things", null], ["note: x", null]]) assert.equal(kindOf({ title }), kind, title);
  assert.equal(kindOf({ title: "x", spec: true }), "library");
  assert.deepEqual([houseOf({ number: 4, title: "x" }, 5).row, houseOf({ title: "x" }, 5).row, houseOf({ number: 4, title: "perf: x" }, 5).row], [1, 0, HOUSE_ROWS.mill]);
});

test("a building is only as high as what is recorded", () => {
  assert.deepEqual([[0, 4], [1, 4], [2, 4], [4, 4]].map(([met, total]) => heightOf({ state: "running", conditions: { met, total }, commits: 1 })), [1, 1.75, 2.5, 4]);
  assert.equal(heightOf({ state: "running", conditions: { met: 0, total: 4 }, commits: 0 }), 0);
  assert.equal(heightOf({ state: "running", conditions: null, commits: 50 }), 2.5, "commits alone never pass the walls");
  assert.equal(heightOf({ state: "done", conditions: null, commits: 0 }), 5, "only a finished task is a finished building");
  assert.equal(conditionsOf({ conditions: { met: 2 } }), null);
  assert.deepEqual(conditionsOf({ conditions: { met: 9, total: 4 } }), { met: 4, total: 4 });
});

test("a building does not fall when its change is in", () => {
  const status = { autonomous_issues: [{ issue_number: 7, phase: "reviewing" }] };
  assert.equal(recordOf(status, { state: "launched" }, 7).phase, "reviewing");
  assert.equal(recordOf(status, { state: "launched" }, 8), null);
  const record = recordOf(status, { state: "merged" }, 8);
  assert.deepEqual([heightOf({ state: "running", conditions: null, commits: 0, phase: record.phase }), tradeOf("running", { record, commits: 0 })], [4, "carrier"]);
});

test("the far town has five sizes, however many were built", () => {
  assert.deepEqual([0, 9, 10, 50, 200, 1000, 99999].map(sizeOf), [0, 0, 1, 2, 3, 4, 4]);
});

test("each change is told once, and what was before the page is not told", () => {
  const follow = (...sites) => { const { follow: see } = createSite(); return sites.map(site => { const now = see(site); return [now.event, now.turn]; }); };
  assert.deepEqual(follow(siteFor("running"), siteFor("running")), [[null, 0], [null, 0]]);
  assert.deepEqual(follow(siteFor("running"), siteFor("running", {}, { commits: 3 }), siteFor("running", {}, { commits: 3 })), [[null, 0], ["commit", 1], ["commit", 1]]);
  assert.deepEqual(follow(siteFor("running"), siteFor("running", { conditions: { met: 2, total: 4 } }, { commits: 3 }))[1], ["met", 1], "the condition matters more than the commit");
  assert.deepEqual(follow(siteFor("running"), siteFor("running", { gate_hold: { failed_checks: { test: 1 } } }))[1], ["blocked", 1]);
  assert.deepEqual(follow(siteFor("running"), siteFor("running", { review_failure: { reviewed_sha: "a" } }))[1], ["sent_back", 1]);
  assert.deepEqual(follow(siteFor("running"), siteFor("error"), siteFor("running")).map(([event]) => event), [null, "failed", "returned"]);
  assert.deepEqual(follow(siteFor("running"), siteFor("waiting", {}, { limitTold: true, state: "waiting" }))[1], ["left", 1]);
  assert.deepEqual(follow(siteFor("running"), siteFor("running", {}, { tool: "Claude Code" }))[1], ["swap", 1]);
  assert.deepEqual(follow(siteFor("running"), siteFor("done"))[1], ["finish", 1]);
});

test("what was on record before anyone looked is not news", () => {
  const { follow } = createSite(), back = siteFor("running", { review_failure: { reviewed_sha: "a" } });
  assert.equal(follow(siteFor("running"), false).event, null);
  assert.equal(follow(back, true).event, null, "the record is read for the first time");
  assert.equal(follow(null), null);
  assert.equal(follow(siteFor("done")).event, null, "it was finished while another screen stood here");
});

test("the motions are the ones their script writes", () => {
  execFileSync(process.execPath, [fileURLToPath(new URL("../../../../scripts/site-motions.mjs", import.meta.url)), "check"]);
});

test("nothing is shown for a task that was not begun", () => {
  assert.equal(siteOf({ ...task(), sessions: [] }, { state: "running" }), null);
  assert.equal(siteOf({ ...task(), number: null }, { state: "running" }), null);
  assert.equal(siteFor("idle"), null);
});

test("the pictures have the sizes that the style sheet counts on", () => {
  const sizeOfPng = name => { const file = readFileSync(new URL(`../site/${name}.png`, import.meta.url)); return [file.readUInt32BE(16), file.readUInt32BE(20)]; };
  assert.deepEqual(["people", "buildings", "bits", "backdrop", "backdrop-day"].map(sizeOfPng), [[1024, 192], [672, 768], [128, 160], [408, 420], [408, 420]]);
});
