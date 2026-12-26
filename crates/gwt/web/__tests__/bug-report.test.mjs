// SPEC bug-report-sheet — DOM tests of the "Report a gwt bug" sheet.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { createBugReport } from "../bug-report.js";
import { AUTOMATIC_REPORTS_NOTE } from "../control-explanations.js";

const originalWindow = globalThis.window;
test.afterEach(() => { globalThis.window = originalWindow; });

// linkedom has no input value tracking, so a change goes to React's handler.
const handlers = node => node[Object.keys(node).find(key => key.startsWith("__reactProps"))];
const settle = async () => {
  for (let i = 0; i < 3; i++) await new Promise(resolve => setImmediate(resolve));
};
const ID = "67e44d8a-7903-4457-9e2d-517000000001";

// What the backend answers for a draft: the masked text and its digest.
function publicText(text, extra = {}) {
  const what = text.trim().replaceAll("secret-app", "[REDACTED PROJECT]");
  return {
    report_id: ID, title: what.split("\n")[0], what, error: "", gwt_version: "9.61.0", os: "macos-aarch64",
    body: `<!-- gwt-feedback:${ID} -->\n\n## What happened\n\n\`\`\`text\n${what}\n\`\`\`\n`,
    digest: `digest of ${what}`, removed: [], masked_percent: 0, unreadable: false, ...extra,
  };
}
const report = (patch = {}) => ({
  id: ID, title: "The list stays empty", created_at: "2026-12-24T10:00:00Z", author: "user", state: "sent",
  reason: null, issue_number: 9120, issue_url: "https://github.com/akiojin/gwt/issues/9120", ...patch,
});

function sheet({ receipt } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.window = window;
  const sent = [];
  const timers = [];
  let connection = receipt;
  const bug = createBugReport({
    document,
    send: message => { sent.push(message); return connection; },
    schedule: callback => {
      const timer = { callback, cancelled: false };
      timers.push(timer);
      return () => { timer.cancelled = true; };
    },
  });
  const q = selector => document.querySelector(selector);
  const asked = action => sent.filter(message => message.action === action);
  const fixture = {
    bug, document, sent, asked, q,
    setConnection: next => { connection = next; },
    // The pause after typing.
    pause: async () => { for (const timer of timers.splice(0)) if (!timer.cancelled) timer.callback(); await settle(); },
    reply: async (message, payload) => {
      bug.applyBugReportEvent({ kind: "bug_report", request_id: message.request_id, ...payload });
      await settle();
    },
    open: async (reports = [], extra = {}, context) => {
      bug.open(context);
      await settle();
      await fixture.reply(asked("open").at(-1), { result: "opened", last_error: null, automatic: false, reports, ...extra });
    },
    write: async (text, extra) => {
      handlers(q(".bug-report textarea")).onChange({ target: { value: text } });
      await settle();
      await fixture.pause();
      if (extra !== null) await fixture.reply(asked("preview").at(-1), { result: "preview", text: publicText(text, extra), changed: false });
    },
    click: async selector => { q(selector).click(); await settle(); },
  };
  return fixture;
}

test("AC-1/AC-2: every public character is shown, and nothing is sent until the press", async () => {
  const { open, write, q, asked, click, reply, sent } = sheet();
  await open();
  assert.equal(q("[data-bug-send]").disabled, true);
  assert.match(q("[data-bug-blocked]").textContent, /Write what happened/);
  await write("The list of secret-app stays empty\nSecond line", { removed: ["project and repository identifiers"] });
  assert.equal(document.querySelector(".bug-report__words mark").textContent, "[REDACTED PROJECT]");
  const text = publicText("The list of secret-app stays empty\nSecond line");
  assert.equal(q("[data-bug-preview] .bug-report__exact").textContent, `${text.title}\n\n${text.body}`);
  assert.match(q("[data-bug-removed]").textContent, /project and repository identifiers/);
  assert.match(q(".bug-report__public").textContent, /Anyone can read it/);
  assert.deepEqual([...new Set(sent.map(message => message.action))], ["open", "preview"]);
  assert.equal(asked("preview").length, 1, "one preview for one pause");

  await click("[data-bug-send]");
  assert.equal(asked("send").length, 1);
  const [send] = asked("send");
  assert.equal(send.digest, text.digest);
  assert.equal(send.draft.report_id, ID);
  assert.equal(q("[data-bug-send]").disabled, true, "a second press cannot send it twice");
  await reply(send, { result: "finished", report_id: ID, reports: [report()] });
  assert.match(q("[data-bug-notice]").textContent, /Sent as #9120/);
  assert.equal(q(`[data-report="${ID}"] a`).getAttribute("href"), "https://github.com/akiojin/gwt/issues/9120");
  await click(".bug-report__tabs button");
  assert.equal(handlers(q(".bug-report textarea")).value, "", "a sent report leaves an empty form");
});

test("AC-5: a text that no longer matches cannot be sent and is shown again", async () => {
  const { open, write, q, asked, click, reply } = sheet();
  await open();
  await write("First wording");
  await write("Second wording", null);
  assert.equal(q("[data-bug-send]").disabled, true, "the preview still shows the first wording");
  assert.match(q("[data-bug-blocked]").textContent, /Preparing/);
  const [first, second] = asked("preview");
  await reply(second, { result: "preview", text: publicText("Second wording"), changed: false });
  await reply(first, { result: "preview", text: publicText("First wording"), changed: false });
  assert.match(q("[data-bug-preview]").textContent, /Second wording/);
  await click("[data-bug-send]");
  await reply(asked("send")[0], { result: "preview", text: publicText("Second wording", { digest: "another" }), changed: true });
  assert.match(q(".bug-report [role=alert]").textContent, /nothing was sent/);
  assert.equal(q("[data-bug-send]").disabled, false);
  await click("[data-bug-send]");
  assert.equal(asked("send").at(-1).digest, "another");
});

test("AC-4: a report that is mostly hidden says that it may be unreadable", async () => {
  const { open, write, q } = sheet();
  await open();
  await write("text", { unreadable: true, masked_percent: 64 });
  assert.match(q("[data-bug-unreadable]").textContent, /64%/);
  assert.equal(q("[data-bug-send]").disabled, false, "the person decides");
});

test("the last recorded error is added only while its switch is on", async () => {
  const { open, write, q, asked, pause } = sheet();
  await open([], { last_error: { record_id: "e1", message: "openpty failed", recorded_at: "2026-12-24T10:00:00Z" } });
  await write("It stopped");
  assert.equal(asked("preview").at(-1).draft.error_record_id, "e1");
  handlers(q(".bug-report__check input")).onChange({ target: { checked: false } });
  await pause();
  assert.equal(asked("preview").length, 2);
  assert.equal(asked("preview").at(-1).draft.error_record_id, null);
  assert.equal(q("[data-bug-send]").disabled, true, "the changed text is prepared first");
});

test("a screen's own error replaces the recorded one", async () => {
  const { open, write, q, asked } = sheet();
  await open([], { last_error: { record_id: "e1", message: "older", recorded_at: "2026-12-24T10:00:00Z" } },
    { title: "The agent did not start", message: "openpty: Device not configured" });
  assert.match(q(".bug-report__notice").textContent, /openpty/);
  assert.ok(!q(".bug-report__check"));
  await write("It stopped");
  const { draft } = asked("preview").at(-1);
  assert.deepEqual([draft.error_message, draft.error_record_id], ["openpty: Device not configured", null]);
});

test("FR-002: closing sends nothing and keeps the words", async () => {
  const { open, write, q, document, asked, bug, sent } = sheet();
  await open();
  await write("Half a sentence");
  const before = sent.length;
  q("#bug-report").dispatchEvent(Object.assign(new document.defaultView.Event("keydown", { bubbles: true }), { key: "Escape" }));
  await settle();
  assert.ok(!q(".bug-report"));
  assert.equal(sent.length, before);
  bug.open();
  await settle();
  assert.equal(handlers(q(".bug-report textarea")).value, "Half a sentence");
  assert.equal(asked("send").length, 0);
});

test("AC-8/AC-11: the history tells who wrote each report and explains the automatic ones", async () => {
  const { open, q, document, click } = sheet();
  await open([report({ id: "a" }), report({ id: "b", author: "agent", state: "waiting", issue_url: null }), report({ id: "c", author: "automatic", state: "not_sent", reason: "GitHub refused the token.", issue_url: null })], { automatic: true });
  await click(".bug-report__tabs button:last-child");
  assert.deepEqual([...document.querySelectorAll(".bug-report__tag")].map(node => node.textContent), ["You", "Agent", "Automatic"]);
  assert.deepEqual([...document.querySelectorAll(".bug-report__state")].map(node => node.textContent), ["Sent", "Waits for your answer", "Not sent"]);
  assert.match(q('[data-report="c"]').textContent, /GitHub refused the token/);
  assert.match(q(".bug-report__automatic").textContent, /without asking you.*Anyone can read them/);
  assert.match(q("[data-bug-automatic]").textContent, /is on/);
  for (const [surface, place] of [["settings-surface.js", /reportsNote: AUTOMATIC_REPORTS_NOTE/], ["knowledge-kanban-surface.js", /reportNote: .*AUTOMATIC_REPORTS_NOTE/], ["open-project.js", /note: .*AUTOMATIC_REPORTS_NOTE/]]) {
    const source = readFileSync(new URL(`../${surface}`, import.meta.url), "utf8");
    assert.match(source, place, `${surface} says it on its screen`);
  }
  assert.match(AUTOMATIC_REPORTS_NOTE, /without asking you/);
});

test("AC-10: a report that was not sent is read in full before it is sent again", async () => {
  const { open, q, asked, click, reply } = sheet();
  await open([report({ state: "not_sent", reason: "GitHub could not be reached.", issue_number: null, issue_url: null })]);
  await click(".bug-report__tabs button:last-child");
  assert.ok(!q("[data-bug-resend]"), "a closed row offers no send");
  await click(".bug-report__row-head");
  const text = publicText("The list stays empty");
  await reply(asked("show")[0], { result: "report", text, can_send: true, changed: false });
  assert.equal(q(".bug-report__detail .bug-report__exact").textContent, `${text.title}\n\n${text.body}`);
  assert.equal(asked("resend").length, 0);
  await click("[data-bug-resend]");
  assert.deepEqual([asked("resend")[0].report_id, asked("resend")[0].digest], [ID, text.digest]);
  await reply(asked("resend")[0], { result: "finished", report_id: ID, reports: [report()] });
  assert.match(q("[data-bug-notice]").textContent, /Sent as #9120/);
});

test("AC-9: an unknown arrival offers a check, never a second send", async () => {
  const { open, q, asked, click, reply } = sheet();
  await open([report({ state: "uncertain", issue_number: null, issue_url: null })]);
  await click(".bug-report__tabs button:last-child");
  await click(".bug-report__row-head");
  await reply(asked("show")[0], { result: "report", text: publicText("The list stays empty"), can_send: false, changed: false });
  assert.ok(!q("[data-bug-resend]"));
  await click("[data-bug-check]");
  await reply(asked("check")[0], { result: "failed", reason: "gwt could not check whether the report arrived: offline" });
  assert.match(q("[data-bug-notice]").textContent, /could not check/);
  assert.ok(q("[data-bug-check]"), "a failed check changes nothing");
  await click("[data-bug-check]");
  await reply(asked("check")[1], { result: "finished", report_id: ID, reports: [report()] });
  assert.match(q("[data-bug-notice]").textContent, /arrived as #9120/);
});

test("FR-017: a report that arrived says what became of it, only when asked", async () => {
  const { open, q, asked, click, reply } = sheet();
  await open([report()]);
  await click(".bug-report__tabs button:last-child");
  assert.equal(asked("follow").length, 0, "nothing is read before the press");
  assert.equal(q("[data-bug-follow]").textContent, "See what became of it");
  const follow = async outcome => {
    await click("[data-bug-follow]");
    assert.equal(q("[data-bug-follow]").disabled, true);
    await reply(asked("follow").at(-1), { result: "finished", report_id: ID, reports: [report({ outcome: { checked_at: new Date().toISOString(), installed: false, ...outcome } })] });
    return q("[data-bug-outcome]").textContent;
  };
  assert.match(await follow({ stage: "open" }), /not taken it up yet\. Checked just now/);
  assert.equal(q("[data-bug-notice]"), null);
  assert.equal(q("[data-bug-follow]").textContent, "Check again");
  assert.match(await follow({ stage: "working", owner: 9200 }), /work on it in #9200/);
  assert.match(await follow({ stage: "finished", owner: 9200 }), /#9200 is done and waits for a release/);
  assert.match(await follow({ stage: "released", version: "9.190.0" }), /gwt 9\.190\.0 has a change for it\. Update gwt to get it/);
  assert.match(await follow({ stage: "released", version: "9.190.0", installed: true }), /You already have that version/);
  assert.match(await follow({ stage: "closed" }), /no release is recorded/);
  await click("[data-bug-follow]");
  await reply(asked("follow").at(-1), { result: "failed", reason: "gwt could not read what became of this report: offline" });
  assert.match(q("[data-bug-notice]").textContent, /offline/);
  assert.match(q("[data-bug-outcome]").textContent, /no release is recorded/, "what was read before stays");
  await reply(asked("open").at(-1), { result: "opened", last_error: null, automatic: false, reports: [] });
});

test("FR-009: a lost connection never repeats a send", async () => {
  const { open, write, q, asked, click, bug, setConnection } = sheet();
  await open();
  await write("The list stays empty");
  setConnection("unavailable");
  await click("[data-bug-send]");
  assert.match(q("[data-bug-blocked]").textContent, /Nothing was sent/);
  setConnection("sent");
  await click("[data-bug-send]");
  assert.equal(asked("send").length, 2);
  bug.reconnect();
  await settle();
  assert.equal(asked("send").length, 2, "GitHub may already have it");
  assert.match(q("[data-bug-notice]").textContent, /Its row below says whether it arrived/);
  assert.equal(asked("open").length, 2, "the history is read again");
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  assert.match(app, /message\.kind === "bug_report" \|\|/, "a report never enters the reconnect queue");
});

test("a sheet opened before the connection reads the history once it is there", async () => {
  const { bug, q, asked, reply, setConnection } = sheet({ receipt: "unavailable" });
  bug.open();
  await settle();
  assert.match(q("[data-bug-notice]").textContent, /not connected/);
  setConnection(undefined);
  bug.reconnect();
  await settle();
  assert.equal(q("[data-bug-notice]")?.textContent ?? "", "");
  await reply(asked("open").at(-1), { result: "opened", last_error: null, automatic: false, reports: [] });
  const count = asked("open").length;
  bug.reconnect();
  await settle();
  assert.equal(asked("open").length, count, "nothing is asked twice");
});
