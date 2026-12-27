/* What the person asked the PM (issue-window-sole-work-surface FR-083 to
 * FR-085): one request on its own page, read and changed through the PM's record.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createPmWindowModel } from "../pm-chat.js";
import { createProjectRequests } from "../project-requests.js";

const settle = async () => {
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
};
const request = (key, more = {}) => ({ key, title: `Request ${key}`, status: "in_progress", parent_key: null, ...more });
const draft = { id: "", title: "Send the report", purpose: "Know the numbers", completion_conditions: ["Sent"], issue_numbers: [4], goal_ids: [], assignee: null };
const detail = (more = {}) => ({
  status: "in_progress", condition_revision: 2, review_generation: 3, review_required: false, editable_draft: draft,
  original: { text: "Please send the report every Monday" }, purpose: { text: draft.purpose },
  completion_conditions: [{ text: "Sent" }], completion_condition_total: 1, evidence: [], evidence_total: 0,
  history: [{ revision: 1, action: "decompose", actor_kind: "pm", actor_id: { text: "pm-1" }, at: "2026-12-26T01:00:00Z", reason: { text: "From the conversation" } }],
  history_total: 1, ...more,
});

function fixture({ requests = [request("one"), request("two")], sendResult = "sent", running = true } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const sent = [], timers = new Map(), opened = [];
  let changes = 0, closed = 0, revision = 0, answer = sendResult, timer = 0;
  const pm = createPmWindowModel();
  const page = createProjectRequests({
    document, pm, getPmWindowId: () => (running ? "pm" : null),
    window: { setTimeout: run => { timers.set(++timer, run); return timer; }, clearTimeout: id => timers.delete(id) },
    send: message => { sent.push(message); return answer; },
    onOpenIssue: number => opened.push(number), onOpenMessage: source => opened.push(source),
    onChange: () => { changes += 1; }, onClose: () => { closed += 1; },
    scheduleFrame: callback => { callback(); return () => {}; },
  });
  document.body.appendChild(page.element);
  const report = async (tasks, store = ++revision, more = {}) => {
    const read = pm.requestPmReports("pm", true);
    pm.applyPmWindowReceiveEvent({ kind: "pm_reports", id: "pm", session_id: "s", request_id: read.request_id,
      version: { epoch: "e", revision: ++revision }, snapshot: true,
      current: { request_tasks: { state: "ready", revision: store, total: tasks.length, pending_intake: 0, tasks, ...more } } });
    await settle();
  };
  const last = kind => sent.filter(message => message.kind === kind).at(-1);
  const reply = async (message, result) => {
    pm.applyPmWindowReceiveEvent({ kind: "pm_request_task", id: "pm", request_id: message.request_id, result });
    await settle();
  };
  const show = async (data = detail(), at = revision) => {
    const read = last("load_pm_request_task");
    await reply(read, { state: "detail", key: read.task_key, revision: at, detail: data });
  };
  const $ = selector => document.querySelector(selector);
  const click = async selector => { $(selector).click(); await settle(); };
  const type = async (field, value) => { field.value = value; field.dispatchEvent(new window.Event("input", { bubbles: true })); await settle(); };
  if (running) pm.bindPmWindowState("pm", "s");
  return { document, page, pm, sent, timers, opened, report, reply, show, last, $, click, type, text: () => page.element.textContent,
    changes: () => changes, closed: () => closed, answers: value => { answer = value; },
    open: async (key, tasks = requests) => { await report(tasks); page.setShown(true); page.open(key); await settle(); } };
}

test("the Tasks screen hears of the requests once, not at every report", async () => {
  const page = fixture();
  await page.report([request("one")], 1);
  assert.equal(page.page.view().overview.tasks.length, 1);
  const heard = page.changes();
  await page.report([request("one")], 1);
  assert.equal(page.changes(), heard, "the same records again redraw nothing");
  assert.deepEqual(page.sent, [], "nothing is asked for while no request is open");
});

test("a request shows what was asked, how the PM understood it and its history", async () => {
  const page = fixture({ requests: [request("one", { assignee: "Builder", next_action: "Check the numbers" }), request("two", { parent_key: "one", status: "completed" })] });
  await page.open("one", [request("one", { next_action: "Check the numbers" }), request("two", { parent_key: "one", status: "completed" })]);
  assert.equal(page.last("load_pm_request_task").task_key, "one");
  assert.match(page.text(), /Reading the request/);
  await page.show();
  for (const words of ["Send the report", "Please send the report every Monday", "Know the numbers", "Sent", "Check the numbers", "History (1)", "Recorded · PM"]) assert.ok(page.text().includes(words), words);
  assert.match(page.$("[data-request-parts]").textContent, /Request two.*Done/);
  await page.click('[data-request-parts] [data-request="two"]');
  assert.equal(page.last("load_pm_request_task").task_key, "two");
  await page.click("[data-request-back]");
  assert.equal(page.closed(), 1);
});

test("marking as done sends what shows it, once, and the page reads the new record", async () => {
  const page = fixture();
  await page.open("one");
  await page.show();
  await page.click('[data-request-change="complete"]');
  assert.equal(page.$("[data-dialog-confirm]").disabled, true, "nothing is sent without a word");
  await page.type(page.$("[data-request-dialog] textarea"), "Sent on Monday");
  await page.click("[data-dialog-confirm]");
  const change = page.last("complete_pm_request_task");
  assert.deepEqual([change.request.evidence, change.request.reason, change.request.condition_revision], [["Sent on Monday"], "Sent on Monday", 2]);
  assert.equal(page.$("[data-dialog-confirm]").disabled, true, "a second press sends nothing");
  const reads = page.sent.filter(message => message.kind === "load_pm_request_task").length;
  await page.reply(change, { state: "ready", receipt: { action: "complete", operation_id: change.request.operation_id, revision: change.request.expected_revision + 1 } });
  assert.equal(page.$("[data-request-dialog]"), null, "the question closes");
  assert.equal(page.sent.filter(message => message.kind === "load_pm_request_task").length, reads + 1);
  await page.show(detail({ status: "completed", evidence: [{ text: "Sent on Monday" }], evidence_total: 1 }), change.request.expected_revision + 1);
  assert.equal(page.$('[data-request-change="complete"]'), null);
  assert.ok(page.$('[data-request-change="reopen"]'));
  assert.match(page.text(), /What shows that it is done.*Sent on Monday/);
});

test("a refused change keeps the words, and the page shows the record as it is now", async () => {
  const page = fixture();
  await page.open("one");
  await page.show();
  await page.click('[data-request-change="cancel"]');
  await page.type(page.$("[data-request-dialog] textarea"), "Not needed any more");
  await page.click("[data-dialog-confirm]");
  await page.reply(page.last("cancel_pm_request_task"), { state: "error", message: "The request task changed" });
  assert.match(page.$('[data-request-dialog] [role="alert"]').textContent, /The request changed/);
  assert.equal(page.$("[data-request-dialog] textarea").value, "Not needed any more");
  assert.equal(page.last("load_pm_request_task"), page.sent.at(-1), "it is read again by itself");
});

test("a correction is saved with its reason, and says when the PM changed the same words", async () => {
  const page = fixture();
  await page.open("one");
  await page.show();
  await page.click("[data-request-correct]");
  const form = page.$("[data-request-edit]");
  const [title] = form.querySelectorAll("input"), save = () => form.querySelector('[type="submit"]');
  await page.type(title, "Send the monthly report");
  await page.type([...form.querySelectorAll("textarea")].at(-1), "Monthly is enough");
  await page.report([request("one"), request("two")], 9);
  await page.show(detail({ editable_draft: { ...draft, purpose: "Know the sales" } }), 9);
  assert.match(form.textContent, /The PM changed these words while you were writing/);
  assert.equal(title.value, "Send the monthly report", "what was typed stays");
  assert.equal(save().disabled, false);
  form.dispatchEvent(new page.document.defaultView.Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  const change = page.last("update_pm_request_task");
  assert.deepEqual([change.request.task.title, change.request.task.completion_conditions, change.request.task.issue_numbers, change.request.reason, change.request.expected_revision],
    ["Send the monthly report", ["Sent"], [4], "Monthly is enough", 9]);
});

test("a request the PM must check again cannot be marked as done", async () => {
  const page = fixture();
  await page.open("one");
  await page.show(detail({ review_required: true }));
  assert.equal(page.$('[data-request-change="complete"]'), null);
  assert.match(page.text(), /The PM checks this again before it can be marked as done/);
});

test("a lost connection or no answer is said, and nothing is sent twice", async () => {
  const page = fixture();
  await page.open("one");
  assert.equal(page.timers.size, 1);
  await page.show();
  assert.equal(page.timers.size, 0, "an answer ends the wait");
  await page.click('[data-request-change="cancel"]');
  await page.type(page.$("[data-request-dialog] textarea"), "Stop it");
  await page.click("[data-dialog-confirm]");
  page.page.updateConnection(false);
  await settle();
  assert.match(page.$('[data-request-dialog] [role="alert"]').textContent, /not known whether the change was recorded/);
  assert.equal(page.sent.filter(message => message.kind === "cancel_pm_request_task").length, 1);
});

test("without a running PM the page says so", async () => {
  const page = fixture({ running: false });
  page.page.setShown(true);
  page.page.open("one");
  await settle();
  assert.match(page.text(), /PM is not running/);
  assert.deepEqual(page.sent, []);
});

// #9173: what the request is about can be reached from it.
test("a request leads to its tasks and to the message it came from", async () => {
  const requests = [request("one", { source_key: "source-1" })], page = fixture({ requests });
  await page.open("one");
  await page.show(detail({ issue_numbers: [4, 12] }));
  assert.deepEqual([...page.document.querySelectorAll("[data-request-task]")].map(node => node.textContent), ["#4", "#12"]);
  await page.click('[data-request-task="12"]');
  await page.click("[data-request-message]");
  assert.deepEqual(page.opened, [12, "source-1"]);
});

test("a request carried over from an earlier conversation says so, and offers no way to a message", async () => {
  const requests = [request("one", { source_key: "source-1" })], page = fixture({ requests });
  await page.open("one");
  await page.show(detail({ unverified: true }));
  assert.match(page.$("[data-request-original]").textContent, /Please send the report every Monday.*from an earlier conversation/);
  assert.equal(page.$("[data-request-message]"), null);
  await page.report(requests, 7);
  await page.show(detail({ unverified: true, original: null }), 7);
  assert.match(page.$("[data-request-original]").textContent, /the words you wrote were not kept/);
});

test("a cancelled request can be opened again, and is not asked what is missing", async () => {
  const page = fixture({ requests: [request("one", { status: "cancelled" })] });
  await page.open("one");
  await page.show(detail({ status: "cancelled", review_required: true }));
  assert.doesNotMatch(page.text(), /checks this again/);
  assert.equal(page.$('[data-request-change="cancel"]'), null);
  assert.equal(page.$("[data-request-correct]"), null, "its words can be corrected once it is open again");
  await page.click('[data-request-change="reopen"]');
  assert.match(page.$("[data-request-dialog]").textContent, /Open this request again/);
  assert.doesNotMatch(page.text() + page.$("[data-request-dialog]").textContent, /missing/);
  await page.type(page.$("[data-request-dialog] textarea"), "The client asked for it");
  await page.click("[data-dialog-confirm]");
  assert.equal(page.last("reopen_pm_request_task").request.reason, "The client asked for it");
});

test("a request that was cancelled once more while the person wrote is read again before it opens", async () => {
  const cancelled = more => detail({ status: "cancelled", ...more });
  const page = fixture({ requests: [request("one", { status: "cancelled" })] });
  await page.open("one");
  await page.show(cancelled());
  await page.click('[data-request-change="reopen"]');
  await page.type(page.$("[data-request-dialog] textarea"), "Wanted after all");
  await page.report([request("one", { status: "cancelled" })]);
  await page.show(cancelled({ history_total: 3 }));
  await page.click("[data-dialog-confirm]");
  assert.equal(page.last("reopen_pm_request_task"), undefined);
  assert.match(page.$("[data-request-dialog]").textContent, /changed meanwhile/);
  assert.equal(page.$("[data-request-dialog] textarea").value, "Wanted after all");
  await page.click("[data-dialog-confirm]");
  assert.equal(page.last("reopen_pm_request_task").request.reason, "Wanted after all");
});
