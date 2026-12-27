/* Issue #7643 (SPEC #7007 T-025) — the host of one theme and of the themes the
 * Tasks screen lists: what it asks the backend and how an answer, a refusal and a stale reply change the screen.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { createProjectThemes } from "../project-themes.js";
import { createUiStateStore } from "../ui-state-store.js";

const view = (themes, completedToday = 0) => ({ themes, completed_today: completedToday, truncated: false });
const theme = (number, total = 2, completed = 1) => ({
  number, title: `Theme ${number}`, summary: "", url: `https://github.com/o/r/issues/${number}`,
  issues_total: total, issues_completed: completed,
  issues: [{ number: number + 1, title: "Child", state: "open", url: `https://github.com/o/r/issues/${number + 1}`, in_repository: true }],
});

// React commits a click's state change on a later task in this DOM.
const settle = async () => {
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
};

function fixture({ sendResult = "sent", getProjectKey = () => "project", taskStates } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const opened = [];
  const conversations = [];
  const closed = [];
  const told = [];
  const repliesModel = createUiStateStore({ reply: null });
  const themes = createProjectThemes({
    document, repliesModel,
    send: message => { sent.push(message); return sendResult; },
    onOpenIssue: number => opened.push(number),
    onOpenConversation: source => conversations.push(source),
    onClose: change => closed.push(change),
    onTellProjectManager: text => told.push(text),
    onAskProjectManager: about => told.push(about),
    getProjectKey, taskStates,
    scheduleFrame: callback => { callback(); return () => {}; },
  });
  document.body.appendChild(themes.element);
  const reply = async event => { repliesModel.update(() => ({ reply: event })); await settle(); };
  const click = async selector => { document.querySelector(selector).click(); await settle(); };
  const text = () => themes.element.textContent;
  // React keeps an input's value itself, so it is set past React and announced.
  const type = async (selector, value) => {
    const field = document.querySelector(selector);
    const props = field[Object.keys(field).find(key => key.startsWith("__reactProps$"))];
    props.onChange({ target: { value } });
    await settle();
  };
  return { document, themes, sent, opened, conversations, closed, told, reply, click, type, text };
}

test("the host asks for the themes and hands the Tasks screen what it lists", async () => {
  const page = fixture();
  assert.deepEqual(page.themes.view(), { themes: [], truncated: false, completedToday: null }, "nothing was read yet");
  page.themes.reload();
  assert.deepEqual(page.sent, [{ kind: "load_themes", request_id: 1 }]);
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7), theme(20, 3, 3)], 4) });
  const { themes, completedToday } = page.themes.view();
  assert.equal(completedToday, 4);
  // Progress is GitHub's sub-issue total; a theme whose every issue is
  // completed reads as almost done.
  assert.deepEqual(themes.map(({ number, completed, total, status }) => [number, completed, total, status]),
    [[7, 1, 2, "in_progress"], [20, 3, 3, "almost_done"]]);

  page.themes.openTheme(7);
  await settle();
  assert.match(page.text(), /Theme 7/);
  await page.click('[data-theme-issue="8"]');
  assert.deepEqual(page.opened, [8]);
  page.themes.dispose();
});

test("the tasks of the open theme say what the Tasks list says, and follow it", async () => {
  const asked = [];
  let states = { 8: { mark: "running", help: "An agent works on it.", state: "Running", reason: "", failed: false } };
  const page = fixture({ taskStates: numbers => { asked.push(numbers); return states; } });
  page.themes.reload();
  const [open] = [theme(7, 3, 1)];
  open.issues.push({ number: 9, title: "Landed", state: "closed", url: "https://github.com/o/r/issues/9", in_repository: true },
    { number: 12, title: "Elsewhere", state: "open", url: "https://github.com/o/design/issues/12", in_repository: false });
  await page.reply({ kind: "themes", request_id: 1, view: view([open]) });
  page.themes.refreshStates();
  assert.deepEqual(asked, [], "no theme is open, so nothing is worked out");
  page.themes.openTheme(7);
  await settle();
  assert.deepEqual(asked, [[8]], "a completed task and one of another repository have no state here");
  const row = number => page.document.querySelector(`[data-theme-issue="${number}"]`);
  assert.equal(row(8).querySelector(".task-row__state").textContent, "Running");
  assert.equal(row(8).querySelector(".task-mark").getAttribute("data-state"), "running");
  assert.match(row(9).textContent, /Completed/);
  assert.match(row(12).textContent, /Open/);

  states = { 8: { mark: "waiting", help: "It waits for a person.", state: "Needs you", reason: "Waiting for approval", failed: false } };
  page.themes.refreshStates();
  await settle();
  assert.equal(row(8).querySelector(".task-row__state").textContent, "Needs you");
  assert.match(row(8).querySelector("[data-theme-issue-reason]").textContent, /Waiting for approval/);
  // A list that does not know the task leaves GitHub's own word.
  states = {};
  page.themes.refreshStates();
  await settle();
  assert.equal(row(8).querySelector(".project-themes__badge").textContent, "Open");
  page.themes.dispose();
});

test("an answer to an older request does not replace the newer one", async () => {
  const page = fixture();
  const shown = () => page.themes.view().themes.map(item => item.number);
  page.themes.reload();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  assert.deepEqual(shown(), [], "the first request was superseded");
  await page.reply({ kind: "themes", request_id: 2, view: view([theme(20)]) });
  assert.deepEqual(shown(), [20]);
  page.themes.dispose();
});

test("Issues shares the Themes hierarchy only for the active project", async () => {
  let project = "first";
  const page = fixture({ getProjectKey: () => project });
  page.themes.loadHierarchy();
  page.themes.loadHierarchy();
  assert.equal(page.sent.length, 1);
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  assert.equal(page.themes.parentTheme(8).number, 7);
  project = "second";
  assert.equal(page.themes.parentTheme(8), undefined);
  page.themes.loadHierarchy();
  await page.reply({ kind: "themes", request_id: 2, view: view([theme(20)]) });
  assert.equal(page.themes.parentTheme(8), undefined);
  assert.equal(page.themes.parentTheme(21).number, 20);
  page.themes.reload();
  page.themes.updateConnection(false);
  page.themes.updateConnection(true);
  assert.equal(page.sent.at(-1).request_id, 4);
  await page.reply({ kind: "themes", request_id: 3, view: view([theme(7)]) });
  assert.equal(page.themes.parentTheme(8), undefined);
  await page.reply({ kind: "themes", request_id: 4, view: view([theme(7)]) });
  assert.equal(page.themes.parentTheme(8).number, 7);
  page.themes.dispose();
});

test("a refusal says why, and the themes already shown stay", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  page.themes.openTheme(7);
  page.themes.reload();
  await settle();
  await page.reply({ kind: "theme_error", request_id: 2, message: "GitHub could not be reached: timeout" });
  assert.match(page.document.querySelector("[role=alert]").textContent, /could not be reached/);
  assert.match(page.text(), /Theme 7/);
  page.themes.dispose();
});

test("a confirmed delete asks the backend, then returns to Tasks without the theme", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7), theme(20)]) });
  page.themes.openTheme(7);
  await settle();
  await page.click("[data-theme-delete]");
  assert.equal(page.sent.length, 1, "asking is not deleting");
  await page.click("[data-theme-delete-dialog] [data-dialog-confirm]");
  assert.deepEqual(page.sent[1], { kind: "delete_theme", number: 7, request_id: 2 });
  // A second press while GitHub answers sends nothing more.
  await page.click("[data-theme-delete-dialog] [data-dialog-confirm]");
  assert.equal(page.sent.length, 2);

  await page.reply({ kind: "themes", request_id: 2, view: view([theme(20)]) });
  assert.equal(page.document.querySelector("[data-theme-delete-dialog]"), null);
  assert.equal(page.document.querySelector(".project-themes").getAttribute("data-themes-view"), "none");
  assert.deepEqual(page.closed, [{ deleted: 7 }], "the page goes back to Tasks and says what was deleted");
  assert.deepEqual(page.themes.view().themes.map(item => item.number), [20]);
  page.themes.dispose();
});

test("a refused delete keeps the dialog open with the reason", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  page.themes.openTheme(7);
  await settle();
  await page.click("[data-theme-delete]");
  await page.click("[data-theme-delete-dialog] [data-dialog-confirm]");
  await page.reply({ kind: "theme_error", request_id: 2, message: "Closing an Issue needs write access to the repository." });
  assert.match(page.document.querySelector("[data-theme-delete-dialog] [role=alert]").textContent, /write access/);
  assert.match(page.text(), /Theme 7 \(#7\)/, "the theme is still there");
  page.themes.dispose();
});

test("without a connection the screen says so instead of waiting", async () => {
  const page = fixture({ sendResult: "unavailable" });
  page.themes.reload();
  await settle();
  assert.match(page.document.querySelector("[role=alert]").textContent, /Not connected to gwt/);
  assert.doesNotMatch(page.text(), /Loading themes/);
  page.themes.dispose();
});

test("the Themes styles use Operator tokens only", () => {
  const css = readFileSync(new URL("../styles/components.css", import.meta.url), "utf8");
  const rules = css.split("\n").filter(line => line.includes(".project-themes"));
  assert.ok(rules.length > 10, "the Themes rules exist");
  for (const rule of rules) {
    assert.doesNotMatch(rule, /#[0-9a-fA-F]{3,8}\b|rgba?\(/, rule);
  }
});

// Issue #7644: a theme the PM recorded leads back to its conversation turn.
test("a recorded theme opens the conversation it came from", async () => {
  const page = fixture();
  page.themes.reload();
  const recorded = { ...theme(7, 0, 0), issues: [],
    recorded_from: { session_id: "pm-session", message_id: "native-turn", recorded_at: "2026-11-23T10:00:00Z" } };
  await page.reply({ kind: "themes", request_id: 1, view: view([recorded, theme(20)]) });
  page.themes.openTheme(7);
  await settle();
  assert.match(page.text(), /Recorded automatically from the conversation on Home/);
  await page.click("[data-theme-conversation]");
  assert.deepEqual(page.conversations, [{ sessionId: "pm-session", messageId: "native-turn" }]);

  await page.click("[data-themes-back]");
  assert.deepEqual(page.closed, [{}]);
  page.themes.openTheme(20);
  await settle();
  assert.equal(page.document.querySelector("[data-theme-conversation]"), null,
    "a theme made on GitHub has no conversation to open");
  page.themes.dispose();
});

// theme-management FR-019: the words go with those that were shown.
test("the description and the conditions are edited, and a refusal keeps the text", async () => {
  const page = fixture();
  page.themes.reload();
  const described = { ...theme(7), purpose: "Old words.\nTwo lines.", done_when: ["It works"] };
  await page.reply({ kind: "themes", request_id: 1, view: view([described, theme(20)]) });
  page.themes.openTheme(20);
  await settle();
  assert.match(page.document.querySelector("[data-theme-conditions]").textContent, /Every task under it is completed/);
  page.themes.openTheme(7);
  await settle();
  assert.match(page.document.querySelector("[data-theme-conditions]").textContent, /It works/);
  await page.click("[data-theme-edit-open]");
  await page.type("[data-theme-edit] label:nth-of-type(1) textarea", "New words.");
  await page.type("[data-theme-edit] label:nth-of-type(2) textarea", "It works\n\n It is fast ");
  const form = page.document.querySelector("[data-theme-edit]");
  form[Object.keys(form).find(key => key.startsWith("__reactProps$"))].onSubmit({ preventDefault() {} });
  await settle();
  const message = { kind: "change_theme", number: 7, change: "describe", words: { purpose: "New words.", done_when: ["It works", "It is fast"] },
    previous: { purpose: "Old words.\nTwo lines.", done_when: ["It works"] } };
  assert.deepEqual(page.sent.at(-1), { ...message, request_id: 2 });
  // Opening the screen again meanwhile does not lose the answer.
  page.themes.reload();
  assert.equal(page.sent.length, 2);

  await page.reply({ kind: "theme_error", request_id: 2, message: "The theme was changed meanwhile." });
  assert.match(page.document.querySelector("[data-theme-edit] [role=alert]").textContent, /changed meanwhile/);
  assert.ok(page.document.querySelector("[data-theme-edit] textarea"), "the text is still there");
  await page.click("[data-theme-edit] button[type=button]");
  assert.equal(page.document.querySelector("[data-theme-edit]"), null);
  assert.equal(page.sent.at(-1).kind, "load_themes", "the newer words are read");
  assert.deepEqual(page.told, [], "the PM reads the words on GitHub");
  page.themes.dispose();
});

// theme-management FR-021, FR-022, FR-024.
test("a theme is stopped, started again and put back to not finished, and the PM is told", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  page.themes.openTheme(7);
  await settle();
  await page.click("[data-theme-ask]");
  assert.deepEqual(page.told.pop(), { theme: 7, title: "Theme 7" });

  await page.click("[data-theme-stop]");
  assert.equal(page.sent.length, 1, "asking is not stopping");
  await page.click("[data-theme-stop-dialog] [data-dialog-confirm]");
  assert.deepEqual(page.sent.at(-1), { kind: "change_theme", number: 7, change: "stop", request_id: 2 });
  assert.deepEqual(page.told, [], "nothing is told before it is done");
  const ended = state => ({ ...theme(7), state: { at: "2026-12-26T05:00:00Z", ...state } });
  await page.reply({ kind: "themes", request_id: 2, view: { ...view([]), ended: [ended({ kind: "stopped", queued: [8] })] } });
  assert.equal(page.document.querySelector("[data-theme-stop-dialog]"), null);
  assert.match(page.told.pop(), /I stopped the theme “Theme 7” \(#7\)/);
  assert.match(page.text(), /Its waiting tasks left the queue/, "the theme stays open on the screen");
  assert.equal(page.document.querySelector("[data-theme-delete]"), null);
  assert.equal(page.themes.view().themes[0].status, "stopped");
  assert.equal(page.themes.parentTheme(8).number, 7);

  await page.click("[data-theme-restart]");
  assert.equal(page.sent.at(-1).change, "restart");
  await page.reply({ kind: "theme_error", request_id: 3, message: "GitHub could not be reached: timeout" });
  assert.match(page.document.querySelector("[data-theme-state] [role=alert]").textContent, /could not be reached/);

  page.themes.reload();
  const met = [{ condition: "It works", evidence: "PR #9" }];
  await page.reply({ kind: "themes", request_id: 4, view: { ...view([]), ended: [{ ...ended({ kind: "done", met }), done_when: ["It works"] }] } });
  assert.match(page.document.querySelector("[data-theme-conditions]").textContent, /It works.*PR #9/);
  await page.click("[data-theme-unfinished]");
  assert.ok(page.document.querySelector("[data-theme-unfinished-dialog] [data-dialog-confirm]").hasAttribute("disabled"), "it needs a reason");
  await page.type("[data-theme-unfinished-dialog] textarea", "The phone screen is old");
  await page.click("[data-theme-unfinished-dialog] [data-dialog-confirm]");
  assert.deepEqual(page.sent.at(-1), { kind: "change_theme", number: 7, change: "unfinished", why: "The phone screen is old", request_id: 5 });
  await page.reply({ kind: "themes", request_id: 5, view: view([ended({ kind: "reopened", why: "The phone screen is old" })]) });
  assert.match(page.told.pop(), /not finished yet: The phone screen is old/);
  assert.match(page.document.querySelector('[data-theme-state="reopened"]').textContent, /The phone screen is old/);
  page.themes.dispose();
});

test("a stop that is half done can be done again", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  page.themes.openTheme(7);
  await settle();
  await page.click("[data-theme-stop]");
  await page.click("[data-theme-stop-dialog] [data-dialog-confirm]");
  await page.reply({ kind: "theme_error", request_id: 2, message: "Theme #7 is stopped, but #8 did not leave the queue: busy" });
  await page.click("[data-theme-stop-dialog] [data-dialog-cancel]");
  const stopped = { ...view([]), ended: [{ ...theme(7), state: { kind: "stopped", at: "2026-12-26T05:00:00Z", queued: [8] } }] };
  await page.reply({ kind: "themes", request_id: 3, view: stopped });
  assert.match(page.text(), /may still wait in the queue/);
  assert.equal(page.document.querySelector("[data-theme-delete]"), null);
  await page.click("[data-theme-stop]");
  await page.click("[data-theme-stop-dialog] [data-dialog-confirm]");
  assert.deepEqual(page.sent.at(-1), { kind: "change_theme", number: 7, change: "stop", request_id: 4 });
  await page.reply({ kind: "themes", request_id: 4, view: stopped });
  assert.equal(page.document.querySelector("[data-theme-stop]"), null, "nothing is left to stop");
  page.themes.dispose();
});

test("a change whose connection was lost says so, is not sent again, and the themes are read", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  page.themes.openTheme(7);
  await settle();
  await page.click("[data-theme-edit-open]");
  await page.click("[data-theme-stop]");
  await page.click("[data-theme-stop-dialog] [data-dialog-confirm]");
  page.themes.updateConnection(false);
  await settle();
  assert.match(page.document.querySelector("[data-theme-stop-dialog] [role=alert]").textContent, /was lost before it answered/);
  page.themes.updateConnection(true);
  assert.deepEqual(page.sent.slice(2), [{ kind: "load_themes", request_id: 3 }]);
  await page.reply({ kind: "themes", request_id: 3, view: view([theme(7)]) });
  await page.click("[data-theme-stop-dialog] [data-dialog-confirm]");
  assert.equal(page.sent.at(-1).change, "stop", "it can be done again");
  page.themes.dispose();
});

test("a theme is not deleted while its change is on the way", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([theme(7)]) });
  page.themes.openTheme(7);
  await settle();
  await page.click("[data-theme-edit-open]");
  await page.type("[data-theme-edit] textarea", "Newer words");
  const form = page.document.querySelector("[data-theme-edit]");
  form[Object.keys(form).find(key => key.startsWith("__reactProps$"))].onSubmit({ preventDefault() {} });
  await settle();
  assert.equal(page.sent.length, 2);
  assert.ok(page.document.querySelector("[data-theme-delete]").hasAttribute("disabled"));
  assert.ok(page.document.querySelector("[data-theme-stop]").hasAttribute("disabled"));
  page.themes.dispose();
});

test("every stopped theme and the newest finished ones are listed", async () => {
  const page = fixture();
  page.themes.reload();
  const ended = [1, 2, 3, 4, 5].map(number => ({ ...theme(number * 10), state: { kind: number === 5 ? "stopped" : "done" } }));
  await page.reply({ kind: "themes", request_id: 1, view: { ...view([theme(7)]), ended } });
  assert.deepEqual(page.themes.view().themes.map(({ number, status }) => [number, status]),
    [[7, "in_progress"], [10, "finished"], [20, "finished"], [30, "finished"], [50, "stopped"]]);
  page.themes.dispose();
});

test("the rest of a list that was cut off is read at a press, and stays read", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: { ...view([theme(7)]), truncated: true } });
  page.themes.view().readRest();
  assert.deepEqual(page.sent.at(-1), { kind: "load_themes", further: 1, request_id: 2 });
  assert.equal(page.themes.view().reading, true);
  assert.deepEqual(page.themes.view().themes.map(({ number }) => number), [7], "what was read stays");
  page.themes.view().readRest();
  assert.equal(page.sent.length, 2, "one read at a time");
  // Another reason to read, or a lost connection, does not cut it short.
  page.themes.reload();
  assert.equal(page.sent.at(-1).further, 1);
  page.themes.updateConnection(false);
  assert.equal(page.themes.view().reading, false);
  page.themes.updateConnection(true);
  assert.equal(page.sent.at(-1).further, 1);
  assert.equal(page.themes.view().reading, true);
  // Refused, the next press asks for the same again.
  await page.reply({ kind: "theme_error", request_id: 4, message: "GitHub could not be reached." });
  assert.equal(page.themes.view().error, "GitHub could not be reached.");
  page.themes.view().readRest();
  assert.equal(page.sent.at(-1).further, 1);
  await page.reply({ kind: "themes", request_id: 5, view: view([theme(7), theme(20)]) });
  assert.equal(page.themes.view().readRest, null, "nothing is left to read");
  page.themes.reload();
  assert.equal(page.sent.at(-1).further, 1, "a later read covers as much");
  assert.equal(page.themes.view().reading, false, "but nobody waits for more");
  page.themes.dispose();
});

test("a theme says how many of its tasks were completed today", async () => {
  const page = fixture();
  page.themes.reload();
  await page.reply({ kind: "themes", request_id: 1, view: view([{ ...theme(7, 5, 3), issues_completed_today: 2 }, theme(20)]) });
  page.themes.openTheme(7);
  await settle();
  assert.match(page.text(), /5 tasks under it · 3 completed, 2 of them today · 2 left/);
  page.themes.openTheme(20);
  await settle();
  assert.match(page.text(), /2 tasks under it · 1 completed · 1 left/);
  page.themes.dispose();
});
