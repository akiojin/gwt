// screen-languages: the pages in Japanese. The language of a page is chosen
// once, before its modules load, so these have a file of their own.
import { test } from "node:test";
import assert from "node:assert/strict";

await import("../words/ja.js");
const { dateAndClock, dateOf, formatClockTime, formatObservedTime } = await import("../time-format.js");
const { reviewInWords, stuckView } = await import("../monitor-issues.js");
const { standingView } = await import("../task-standing.js");
const { createActiveWorkProjectionModel, createIssueOtherSurface } = await import("../issue-other-surface.js");
const { parseHTML } = await import("linkedom");
const now = new Date("2026-12-11T09:30:00Z");

test("a moment is written as Japanese writes it", () => {
  const at = new Date(2026, 11, 8, 0, 5);
  assert.deepEqual([dateAndClock(at, now), dateAndClock(at, new Date(2027, 1, 1)), dateOf(at)],
    ["12月8日 00:05", "2026年12月8日 00:05", "2026年12月8日"]);
  const observed = value => formatObservedTime(value, { now, timeZone: "UTC" }).text;
  assert.equal(observed("2026-12-11T07:59:00Z"), "1時間前（今日 07:59）");
  assert.equal(observed("2026-12-08T09:00:00Z"), "3日前（12月8日 09:00）");
  assert.doesNotMatch(formatClockTime("2026-12-14T02:00:00Z", { now, timeZone: "UTC" }).text, /[A-Za-z]/);
});

test("words that a person or an agent wrote stay theirs", () => {
  assert.equal(reviewInWords("Stopped"), "停止");
  assert.equal(reviewInWords("Stopped", theirs => theirs), "Stopped");
  // gwt names a kind too, so only who said it tells whose words they are.
  const shown = standing => stuckView(standingView({ state: "stuck", kind: "dependency", ...standing })).reason;
  assert.equal(shown({ reason: "Blocked by #12", by_agent: true }), "Blocked by #12");
  assert.equal(shown({ reason: "Waits until #12 is done." }), "#12 が終わるまで待ちます。");
});

// gwt fills in the fields of a work that its agent left empty.
test("a work shows gwt's own words in Japanese and its agent's words as they are", () => {
  const { document } = parseHTML('<div id="w"><div class="window-body"></div></div>');
  const shown = work => {
    const { model, applyActiveWorkProjectionReceiveEvent: receive } = createActiveWorkProjectionModel();
    receive({ kind: "active_work_projection", projection: { id: "p", active_works: [{ id: "a", title: "work/a", linked_issue_numbers: [],
      lifecycle_state: "active", status_category: "active", active_agents: 2, agents: [{ session_id: "s", display_name: "Codex" }], ...work }] } });
    const body = document.createElement("div"), { attentionSummary } = model.read().projection;
    createIssueOtherSurface({ activeWorkspace: () => ({ title: "gwt", windows: [] }), agentStatusLabel: String, send() {}, openWorkspaceCleanup() {},
      getActiveWorkProjection: () => model.read().projection, windowMap: new Map([["w", document.getElementById("w")]]) }).renderInto(body, "w");
    return `${body.textContent}\n${attentionSummary.summary}`;
  };
  const filled = shown({ next_action: "Check Board for latest updates", status_text: "2 active agents" });
  assert.match(filled, /最新の状況は掲示板で確認/);
  assert.match(filled, /作業中のエージェント2つ/);
  assert.doesNotMatch(filled, /Check Board|active agents/);
  for (const [status, words] of [["Codex is running", "Codexが動いています"], ["Workspace created", "作業場所を作りました"], ["1 blocked agent", "止まっているエージェント1つ"]]) {
    assert.ok(shown({ status_text: status }).includes(words), status);
  }
  assert.match(shown({ next_action: "Coordinate on Board before implementation" }), /始める前に、掲示板でほかのエージェントと調整/);
  assert.match(shown({ next_action: "Boundary: Blocked by #12" }), /担当の範囲：Blocked by #12/);
  assert.match(shown({ next_action: "The test suite is running" }), /The test suite is running/);
  const waits = shown({ blocked_agents: 1, next_action: "Resolve blocker" });
  assert.match(waits, /止まっている原因を解決/);
  assert.doesNotMatch(waits, /Resolve blocker/);
  const own = shown({ blocked_agents: 1, next_action: "Waiting for review", status_text: "Blocked by #12" });
  assert.match(own, /Waiting for review[\s\S]*Blocked by #12/);
});
