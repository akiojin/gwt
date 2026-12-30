// @vitest-environment linkedom
/* Issue #7643 (SPEC #7007 T-025) — one theme of a project, opened from the
 * Tasks screen, which lists the themes and counts what finished today.
 *
 * AC-1: the theme → the issues under it, and back to the tasks.
 * A-23: deleting a theme asks first and says what happens: its GitHub Issue
 *       is closed, the issues under it stay, and it can be reopened.
 */
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { ProjectThemes } from "../src/surfaces/ProjectThemes.jsx";
import { createUiStateStore } from "../../web/ui-state-store.js";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

// Rows as the host derives them (crates/gwt/web/project-themes.js).
const issue = (number, completed, extra = {}) => ({
  number, title: `Issue ${number}`, completed, url: `https://github.com/o/r/issues/${number}`, inRepository: true, ...extra,
});
const rows = [
  {
    number: 7, title: "Full refresh", summary: "Rebuild every screen.", purpose: "Rebuild every screen.", doneWhen: [], state: null, url: "https://github.com/o/r/issues/7",
    total: 3, completed: 1, percent: 33, status: "in_progress",
    issues: [issue(8, false), issue(9, true), issue(3, false, { inRepository: false, url: "https://github.com/o/other/issues/3" })],
  },
  {
    number: 20, title: "Crash fix", summary: "", purpose: "", doneWhen: [], state: null, url: "https://github.com/o/r/issues/20",
    total: 1, completed: 1, percent: 100, status: "almost_done", issues: [issue(21, true)],
  },
];

function mount(state = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body><div id=\"root\"></div></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const store = createUiStateStore({
    loaded: true, loading: false, error: null, themes: rows, completedToday: 3, truncated: false,
    selected: null, dialog: null, deleting: false, deleteError: null, notice: null,
    // What the Tasks screen says of the open tasks of this repository.
    states: { 8: { mark: "idle", state: "Not queued", reason: "", failed: false, help: "" } }, ...state,
  }, { scheduleFrame: callback => { callback(); return () => {}; } });
  const calls = [];
  const set = change => act(() => store.update(current => ({ ...current, ...change })));
  const actions = {
    reload: () => calls.push(["reload"]),
    openTheme: number => set({ selected: number }),
    closeTheme: () => set({ selected: null }),
    openIssue: number => calls.push(["openIssue", number]),
    openConversation: source => calls.push(["openConversation", source]),
    askDelete: number => set({ dialog: { number } }),
    cancelDelete: () => set({ dialog: null }),
    confirmDelete: () => calls.push(["confirmDelete", store.read().dialog.number]),
  };
  const root = createRoot(document.getElementById("root"));
  act(() => root.render(React.createElement(ProjectThemes, { store, actions })));
  const click = node => act(() => node.click());
  return { document, store, calls, click, set, unmount: () => act(() => root.unmount()) };
}

test("AC-1: a theme shows its issues, one opens that issue, and Back leaves the theme", async () => {
  const page = mount({ selected: 7 });
  const root = page.document.querySelector(".project-themes");
  assert.equal(root.getAttribute("data-themes-view"), "theme");
  assert.equal(root.querySelector("h1").textContent, "Full refresh");
  assert.equal(root.querySelector("header .theme-kind").textContent, "Theme");
  assert.equal(root.querySelector("a[href='https://github.com/o/r/issues/7']").textContent, "On GitHub: Issue #7");
  assert.match(root.textContent, /Rebuild every screen\./);
  assert.match(root.textContent, /1 of 3 tasks finished · 2 left/);
  assert.match(root.textContent, /In progress/);
  assert.equal(root.querySelector("[role=progressbar]").getAttribute("aria-valuenow"), "1");
  const issues = [...root.querySelectorAll("[data-theme-issues] [data-theme-issue]")];
  assert.deepEqual(issues.map(row => row.getAttribute("data-theme-issue")), ["8", "9", "3"]);
  assert.match(issues[0].textContent, /Not queued/);
  assert.match(issues[1].textContent, /Finished/);
  assert.match(issues[2].textContent, /Open/, "gwt does not follow a task of another repository");

  await page.click(issues[1]);
  assert.deepEqual(page.calls, [["openIssue", 9]], "a completed issue opens the same way");
  // An issue of another repository is a link to GitHub, not an in-app open.
  assert.equal(issues[2].tagName, "A");
  assert.equal(issues[2].getAttribute("href"), "https://github.com/o/other/issues/3");

  await page.click(root.querySelector("[data-themes-back]"));
  assert.equal(page.store.read().selected, null, "the host then shows the Tasks screen");
  page.unmount();
});

test("before the first answer the screen says it is loading, and a refusal is shown with a retry", async () => {
  const page = mount({ loaded: false, loading: true, themes: [], selected: 7 });
  assert.match(page.document.querySelector(".project-themes__status").textContent, /Loading the theme/);
  await page.set({ loading: false, error: "GitHub sign-in is required." });
  assert.match(page.document.querySelector("[role=alert]").textContent, /sign-in is required/);
  assert.equal(page.document.querySelector("[data-themes-refresh]").textContent, "Try again");
  await page.click(page.document.querySelector("[data-themes-refresh]"));
  assert.deepEqual(page.calls, [["reload"]]);
  await page.set({ loaded: true, error: null });
  assert.match(page.document.querySelector(".project-themes__status").textContent, /not open any more/);
  page.unmount();
});

test("A-23: deleting a theme asks first and says what happens to the issues under it", async () => {
  const page = mount({ selected: 7 });
  assert.equal(page.document.querySelector("[data-theme-delete-dialog]"), null);
  await page.click(page.document.querySelector("[data-theme-delete]"));
  const dialog = page.document.querySelector("[data-theme-delete-dialog] [role=dialog]");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.ok(dialog.querySelector(".modal-header") && dialog.querySelector(".modal-body") && dialog.querySelector(".modal-footer"));
  assert.match(dialog.textContent, /"Full refresh" leaves the Tasks screen: GitHub Issue #7 is closed on GitHub as not planned\./);
  assert.match(dialog.querySelector("[data-theme-delete-impact]").textContent, /The 3 tasks under it stay as they are\./);
  assert.match(dialog.querySelector("[data-theme-delete-undo]").textContent, /Nothing is erased\. Reopen the Issue on GitHub to bring the theme back\./);
  assert.deepEqual(page.calls, [], "nothing is deleted before the confirmation");

  // Tab stays in the dialog that covers the page.
  const { document } = page;
  const tab = shiftKey => {
    const event = new document.defaultView.Event("keydown", { bubbles: true, cancelable: true });
    Object.assign(event, { key: "Tab", shiftKey });
    document.dispatchEvent(event);
    return event.defaultPrevented;
  };
  assert.equal(tab(true), true);
  await page.click(dialog.querySelector("[data-dialog-cancel]"));
  assert.equal(page.document.querySelector("[data-theme-delete-dialog]"), null);
  assert.deepEqual(page.calls, []);

  await page.click(page.document.querySelector("[data-theme-delete]"));
  await page.click(page.document.querySelector("[data-theme-delete-dialog] [data-dialog-confirm]"));
  assert.deepEqual(page.calls, [["confirmDelete", 7]]);

  // While GitHub answers, neither button acts; a refusal stays in the dialog.
  await page.set({ deleting: true });
  assert.ok(page.document.querySelector("[data-theme-delete-dialog] [data-dialog-confirm]").disabled);
  assert.ok(page.document.querySelector("[data-theme-delete-dialog] [data-dialog-cancel]").disabled);
  await page.set({ deleting: false, deleteError: "Closing an Issue needs write access to the repository." });
  assert.match(page.document.querySelector("[data-theme-delete-dialog] [role=alert]").textContent, /write access/);
  page.unmount();
});

test("a theme with one issue is worded in the singular", async () => {
  const page = mount({ selected: 20, dialog: { number: 20 } });
  assert.match(page.document.querySelector("[data-theme-delete-impact]").textContent, /The 1 task under it stays as it is\./);
  page.unmount();
});

// Issue #7644 AC-2: a theme recorded from the conversation says so and opens
// the message it came from.
test("a recorded theme shows where it came from and opens that message", () => {
  const source = { sessionId: "pm-session", messageId: "native-turn", recordedAt: "2026-11-23T10:00:00Z" };
  const page = mount({ selected: 7, themes: rows.map(row => row.number === 7 ? { ...row, recordedFrom: source } : row) });
  const origin = page.document.querySelector("[data-theme-origin]");
  assert.match(origin.textContent, /The PM made this theme from your conversation on /);
  page.click(page.document.querySelector("[data-theme-conversation]"));
  assert.deepEqual(page.calls, [["openConversation", source]]);
  page.unmount();
  const other = mount({ selected: 20 });
  assert.equal(other.document.querySelector("[data-theme-conversation]"), null);
  assert.equal(other.document.querySelector("[data-theme-origin]"), null);
  other.unmount();
  const planned = mount({ selected: 30, themes: [{ ...rows[1], number: 30, total: 0, completed: 0, percent: 0, issues: [] }] });
  assert.match(planned.document.querySelector("[data-theme-progress]").textContent, /No tasks yet/);
  assert.equal(planned.document.querySelector("[role=progressbar]"), null, "nothing is counted yet");
  planned.unmount();
});
