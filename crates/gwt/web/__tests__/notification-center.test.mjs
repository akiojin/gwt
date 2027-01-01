// SPEC #3206 — notification center (bell + unread badge + history screen).
//
// The center is a pure sink: it records every notice it is handed (FR-011),
// keeps the history of one project (FR-032), and owns nothing about firing /
// dedup / gating (FR-016).
// Its history model owns retention and ordering. React renders the shared list.

import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

const previousWindow = globalThis.window;
test.afterEach(() => { globalThis.window = previousWindow; });

import { createNotificationCenter } from "../notification-center.js";
import * as notificationCenter from "../notification-center.js";
import { createNotificationStorage } from "../notification-storage.js";

const here = dirname(fileURLToPath(import.meta.url));
const appCss = readFileSync(resolve(here, "..", "styles", "app.css"), "utf8");

/** Every `selector { ... }` rule in app.css that mentions the notification center. */
function notificationCenterRules() {
  const rules = [];
  const pattern = /([^{}]+)\{([^{}]*)\}/g;
  let match = pattern.exec(appCss);
  while (match) {
    const selector = match[1].trim();
    if (selector.includes("notification-center")) {
      rules.push({ selector, body: match[2] });
    }
    match = pattern.exec(appCss);
  }
  return rules;
}

function ruleBlock(selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = appCss.match(new RegExp(`(^|\\s)${escaped}\\s*\\{([^}]*)\\}`, "m"));
  assert.ok(match, `expected CSS rule for ${selector} in app.css`);
  return match[2];
}

function setup(opts = {}) {
  const { document } = parseHTML(
    "<!doctype html><html><head></head><body></body></html>",
  );
  globalThis.window = document.defaultView;
  const api = createNotificationCenter(opts);
  api.mount(document.body);
  // These tests look at the rendered row of what they record.
  const rowOf = method => notice => api.rowElement(api[method](notice));
  const center = { ...api, record: rowOf("record"), recordSurfaceNotice: rowOf("recordSurfaceNotice"), recordError: rowOf("recordError") };
  return { document, center };
}

/** The part of a row that opens what the notice names. */
function opener(row) {
  return row.querySelector(".notification-center__open");
}

function expand(document, row) {
  click(document, row.querySelector(".notification-center__expand"));
}

function items(document) {
  return [...document.querySelectorAll(".notification-center__item")];
}

function click(document, target) {
  target.dispatchEvent(new document.defaultView.Event("click", { bubbles: true }));
}

// --- T-001: history contract (FR-010 / FR-011 / FR-013, Sc 2, Sc 7) ---

test("mount builds the screen with its history log region", () => {
  const { document, center } = setup();
  const screen = document.getElementById("notification-center");
  assert.ok(screen, "the screen is mounted");
  assert.equal(screen.getAttribute("aria-labelledby"), "notification-center-title");
  // A double press on Dismiss never takes the next notice while it slides up
  // (operator-design-system FR-094): a notice that is gone does not come back.
  assert.ok(screen.hasAttribute("data-settle"));
  assert.equal(center.element().hidden, true, "not shown until the page places it");
  assert.equal(document.querySelector(".op-drawer, .op-drawer-backdrop, [aria-modal]"), null, "nothing covers the other screens");
  const log = screen.querySelector(".notification-center__list");
  assert.equal(log.getAttribute("role"), "log");
  assert.equal(log.getAttribute("aria-live"), "polite");
  assert.ok(document.querySelector(".notification-center__clear"), "clear-all control");
  assert.match(document.querySelector(".notification-center__empty").textContent, /No notifications/);
});

test("record() prepends newest-on-top with level, kind, title, message and issue suffix", () => {
  const { document, center } = setup();
  center.record({ kind: "issue-monitor", level: "info", title: "Issues", message: "started", issueNumber: 42 });
  center.record({ kind: "attention", level: "error", title: "Agent error", message: "boom" });
  const list = items(document);
  assert.equal(list.length, 2);
  assert.equal(list[0].dataset.level, "error");
  assert.equal(list[0].dataset.kind, "attention");
  assert.match(list[0].textContent, /Agent error/);
  assert.match(list[0].textContent, /boom/);
  assert.equal(list[1].dataset.level, "info");
  assert.equal(list[1].dataset.kind, "issue-monitor");
  assert.equal(list[1].querySelector(".notification-center__source").textContent, "#42", "the issue number stands beside the category");
  assert.match(list[1].textContent, /started/);
  assert.equal(center.count(), 2);
  assert.equal(document.querySelector(".notification-center__empty"), null, "empty state goes once history exists");
});

test("maxRetained caps the history from the oldest and keeps the dropped count", () => {
  const { document, center } = setup({ maxRetained: 3 });
  for (let i = 0; i < 10; i += 1) {
    center.record({ kind: "attention", level: "info", title: `n${i}` });
  }
  assert.equal(center.count(), 3);
  assert.equal(center.droppedCount(), 7, "overflow is counted, never silently lost");
  assert.match(items(document)[0].textContent, /n9/, "newest retained");
  assert.match(document.querySelector(".notification-center__dropped").textContent, /^7 older notifications are/);
});

test("unknown level normalizes to info", () => {
  const { document, center } = setup();
  center.record({ kind: "attention", level: "bogus", title: "x" });
  assert.equal(items(document)[0].dataset.level, "info");
});

test("per-item × dismisses only that entry; clearAll() empties the history", () => {
  const { document, center } = setup();
  center.record({ kind: "attention", level: "info", title: "a" });
  center.record({ kind: "attention", level: "info", title: "b" });
  const dismiss = items(document)[0].querySelector(".notification-center__dismiss");
  assert.ok(dismiss, "history items are dismissible");
  click(document, dismiss);
  assert.equal(center.count(), 1);
  assert.match(items(document)[0].textContent, /a/);
  center.clearAll();
  assert.equal(center.count(), 0);
  assert.ok(document.querySelector(".notification-center__empty"), "empty state returns");
});

test("the clear-all control clears through the same path", () => {
  const { document, center } = setup();
  center.record({ kind: "attention", level: "info", title: "a" });
  click(document, document.querySelector(".notification-center__clear"));
  assert.equal(center.count(), 0);
});

test("history items never auto-expire (no timeout is forwarded)", async () => {
  const { center } = setup();
  center.record({ kind: "agent-completion", level: "neutral", title: "done", timeoutMs: 5 });
  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.equal(center.count(), 1, "history is sticky even if a caller passes timeoutMs");
});

test("activating a history item runs its jump-to and KEEPS the item (Sc 7)", () => {
  const { document, center } = setup();
  let jumps = 0;
  center.record({ kind: "attention", level: "warn", title: "needs input", onActivate: () => (jumps += 1) });
  const item = items(document)[0];
  assert.equal(opener(item).tagName, "BUTTON", "jump-to is a keyboard button");
  click(document, opener(item));
  click(document, opener(item));
  assert.equal(jumps, 2, "jump-to is reusable");
  assert.equal(center.count(), 1, "history is not consumed by the jump");
});

test("same-kind notices never collapse into one row (no id is forwarded)", () => {
  const { document, center } = setup();
  center.record({ kind: "agent-completion", level: "neutral", title: "first", id: "agent-completion" });
  center.record({ kind: "agent-completion", level: "neutral", title: "second", id: "agent-completion" });
  center.record({ kind: "attention", level: "error", title: "w1 a", id: "attention-w1" });
  center.record({ kind: "attention", level: "error", title: "w1 b", id: "attention-w1" });
  assert.equal(center.count(), 4, "different content stays on separate rows");
  assert.equal(document.querySelectorAll("[data-toast-id]").length, 0, "singleton ids are not forwarded");
});

// --- Issue #5016 AC-HS3: identical notices aggregate into one row ---

test("notification history owns immutable aggregation, time and retention without a DOM", () => {
  assert.equal(typeof notificationCenter.createNotificationHistory, "function",
    "aggregation must be available as data independently of the drawer");
  let clock = Date.parse("2026-11-12T00:00:00Z");
  const history = notificationCenter.createNotificationHistory({ maxRetained: 2, now: () => new Date(clock) });
  const snapshots = [];
  history.subscribe(state => state, state => snapshots.push(state));
  const notice = { kind: "issue-monitor", level: "error", title: "Issues", issueNumber: 5016, message: "Decision needed" };
  const first = history.record(notice);
  const original = history.read();
  clock += 1_000;
  assert.equal(history.record({ ...notice, onActivate() {} }), first);
  const aggregate = history.read();
  assert.equal(aggregate.rows.length, 1);
  assert.equal(aggregate.rows[0].count, 2);
  assert.deepEqual(aggregate.rows[0].occurrences.map(entry => entry.at), [original.rows[0].latestAt, new Date(clock).toISOString()]);
  assert.equal(aggregate.rows[0].latestAt, new Date(clock).toISOString());
  assert.equal(aggregate.unreadCount, 1);
  assert.equal(aggregate.unreadHasError, true);
  assert.equal(original.rows[0].count, 1, "old snapshots never change");
  assert.notEqual(original.rows[0].latestAt, aggregate.rows[0].latestAt);
  assert.ok(Object.isFrozen(aggregate.rows[0]));
  assert.doesNotThrow(() => JSON.stringify(aggregate), "the history contains data only");
  history.setOpen(true);
  assert.equal(history.read().unreadCount, 1, "showing the screen reads nothing");
  history.markRead(first);
  assert.equal(history.read().unreadCount, 0);
  history.recordSurfaceNotice({ key: "capacity", level: "info", title: "Capacity" });
  history.record({ ...notice, issueNumber: 5017 });
  assert.equal(history.read().rows.length, 2);
  assert.equal(history.read().dropped, 1, "normal and keyed notices share one retention cap");
  assert.equal(history.read().unreadHasError, true);
  assert.equal(history.dismiss(first), false, "the cap retires the old occurrence identity");
  const fresh = history.record(notice);
  assert.notEqual(fresh, first);
  assert.equal(history.read().rows[0].count, 1);
  assert.equal(history.read().dropped, 2);
  history.recordSurfaceNotice({ title: "Unkeyed" });
  assert.equal(history.resolveError(""), false, "an empty key cannot identify an unkeyed row");
  history.clear();
  assert.equal(history.read().rows.length, 0);
  assert.equal(history.read().unreadCount, 0);
  assert.equal(history.read().unreadHasError, false);
  assert.equal(snapshots.at(-1), history.read(), "subscribers read the same authoritative snapshot");
});

test("identical notices aggregate into one row with an occurrence count, latest time and one unread", () => {
  let clock = Date.parse("2026-11-10T09:36:00Z");
  const { document, center } = setup({ now: () => new Date(clock) });
  const notice = { kind: "issue-monitor", level: "warn", title: "Issues", issueNumber: 4499,
    message: "Issue #4499 steering requested (1): resolve the review before closing" };
  const first = center.record(notice);
  center.record({ kind: "issue-monitor", level: "info", title: "Issues", message: "other" });
  for (let i = 1; i < 98; i += 1) {
    clock += 1_000;
    assert.ok(center.record({ ...notice }) === first, "the same content reuses its row");
  }
  assert.equal(center.count(), 2, "98 identical notices are one row");
  assert.equal(center.unreadCount(), 2, "unread counts aggregated rows, not occurrences");
  assert.ok(items(document)[0] === first, "the latest occurrence moves the row to the top");
  assert.equal(first.querySelector(".notification-center__count")?.textContent, "×98");
  assert.equal(first.querySelector(".notification-center__time").getAttribute("dateTime"), new Date(clock).toISOString(),
    "the row shows the latest occurrence time");
  assert.equal(first.querySelectorAll(".notification-center__time").length, 1);
  assert.match(first.textContent, /steering requested \(1\): resolve the review before closing/, "original text is kept");
  const snapshot = center.read();
  assert.equal(snapshot.rows[0].count, 98);
  assert.equal(snapshot.rows[0].latestAt, first.querySelector(".notification-center__time").getAttribute("dateTime"));
  center.element().remove();
  center.record(notice);
  assert.equal(center.count(), 2, "detaching the view does not retire model entries");
  assert.equal(center.unreadCount(), 2);
  assert.equal(center.read().rows[0].count, 99);
  assert.equal(first.querySelector(".notification-center__count").textContent, "×99");
  assert.equal(snapshot.rows[0].count, 98, "the renderer cannot mutate an earlier snapshot");
});

test("Issue #7520: a caller identity aggregates notices whose text varies, and the row shows the latest text", () => {
  const { center } = setup();
  const notice = { kind: "issue-monitor", level: "warn", title: "Issues", issueNumber: 7520, identity: "steering: same reason" };
  const first = center.record({ ...notice, message: "requested (1): same reason" });
  assert.ok(center.record({ ...notice, message: "requested (2): same reason" }) === first);
  assert.equal(center.count(), 1);
  assert.equal(first.querySelector(".notification-center__count").textContent, "×2");
  assert.match(first.textContent, /requested \(2\): same reason/, "the latest occurrence text is shown");
  center.record({ ...notice, level: "info", message: "requested (2): same reason" });
  center.record({ ...notice, issueNumber: 7521, message: "requested (2): same reason" });
  center.record({ ...notice, identity: "steering: other reason", message: "requested (3): other reason" });
  assert.equal(center.count(), 4, "level, Issue and identity still separate rows");
});

test("a recurrence that brings the first jump-to makes the aggregated row operable", () => {
  const { document, center } = setup();
  const jumps = [];
  const row = center.record({ kind: "attention", level: "info", title: "same" });
  assert.equal(opener(row).tagName, "DIV", "a notice without jump-to is not a button");
  center.record({ kind: "attention", level: "info", title: "same", onActivate: () => jumps.push("latest") });
  assert.ok(row.querySelector(".notification-center__count")?.textContent === "×2");
  assert.equal(opener(row).tagName, "BUTTON", "the row becomes keyboard-operable");
  click(document, opener(row));
  assert.deepEqual(jumps, ["latest"]);
  center.record({ kind: "attention", level: "info", title: "same" });
  click(document, opener(row));
  assert.deepEqual(jumps, ["latest", "latest"], "a later occurrence without jump-to keeps the latest one");
  assert.ok(center.count() === 1, "activation keeps the history row");
});

test("aggregation never merges a different Issue, message, level, kind or window id", () => {
  const { center } = setup();
  const base = { kind: "attention", level: "warn", title: "Agent attention", message: "needs input", id: "attention-w1" };
  center.record(base);
  center.record({ ...base, id: "attention-w2" });
  center.record({ ...base, message: "needs input again" });
  center.record({ ...base, level: "error" });
  center.record({ ...base, kind: "board-mention" });
  center.record({ ...base, issueNumber: 7 });
  assert.equal(center.count(), 6);
});

test("an aggregated row activates the latest jump-to; a dismissed row starts over on recurrence", () => {
  const { document, center } = setup();
  const jumps = [];
  const row = center.record({ kind: "attention", level: "info", title: "a", onActivate: () => jumps.push(1) });
  center.record({ kind: "attention", level: "info", title: "a", onActivate: () => jumps.push(2) });
  click(document, opener(row));
  assert.deepEqual(jumps, [2]);
  assert.equal(center.unreadCount(), 0);
  center.record({ kind: "attention", level: "info", title: "a" });
  assert.equal(center.unreadCount(), 1, "a recurrence after reading re-flags the row unread");
  click(document, row.querySelector(".notification-center__dismiss"));
  const fresh = center.record({ kind: "attention", level: "info", title: "a" });
  assert.ok(fresh !== row, "a dismissed row is not reused");
  assert.ok(fresh.querySelector(".notification-center__count") === null, "count starts over");
});

// --- T-002: unread semantics (FR-009 / FR-014, Sc 5) ---

test("AC-030: showing the screen reads nothing; using a row reads that row", () => {
  const { document, center } = setup();
  const seen = [];
  center.onUnreadChange((count, hasError) => seen.push([count, hasError]));
  const first = center.record({ kind: "attention", level: "info", title: "a", onActivate() {} });
  const second = center.record({ kind: "attention", level: "error", title: "b" });
  assert.equal(center.unreadCount(), 2);
  assert.equal(center.unreadHasError(), true, "an unread error is flagged for the bell");
  center.open();
  assert.equal(center.isOpen(), true);
  assert.equal(center.unreadCount(), 2);
  center.record({ kind: "board-mention", level: "info", title: "reply" });
  assert.equal(center.unreadCount(), 3, "a notice that arrives on the screen is still new");
  click(document, opener(first));
  assert.equal(first.dataset.unread, "false");
  click(document, opener(second));
  assert.equal(second.dataset.unread, "false", "a row without a target is read by the press alone");
  assert.deepEqual(seen.at(-1), [1, false]);
  const all = document.querySelector(".notification-center__mark-read");
  assert.equal(all.textContent, "Mark 1 as read");
  click(document, all);
  assert.equal(center.unreadCount(), 0);
  assert.equal(document.querySelector(".notification-center__mark-read").disabled, true);
});

test("dismissing or clearing unread items drops them from the unread count", () => {
  const { document, center } = setup();
  center.record({ kind: "attention", level: "error", title: "a" });
  center.record({ kind: "attention", level: "info", title: "b" });
  assert.equal(center.unreadCount(), 2);
  click(document, items(document)[0].querySelector(".notification-center__dismiss"));
  assert.equal(center.unreadCount(), 1);
  assert.equal(center.unreadHasError(), true, "the remaining unread is the error one");
  center.clearAll();
  assert.equal(center.unreadCount(), 0);
  assert.equal(center.unreadHasError(), false);
});

test("AC-027: the page places the screen, and toggle asks it to show or to go back", () => {
  const { document } = parseHTML("<!doctype html><html><body><main></main></body></html>");
  globalThis.window = document.defaultView;
  const main = document.querySelector("main");
  const asked = [];
  const center = createNotificationCenter({
    show: () => { asked.push("show"); center.setHost(main); },
    hide: () => { asked.push("hide"); center.setHost(null); },
  });
  center.mount(document.body);
  const seen = [];
  center.onOpenChange(open => seen.push(open));
  center.toggle();
  assert.equal(center.isOpen(), true);
  assert.equal(center.element().hidden, false);
  assert.ok(main.contains(document.getElementById("notification-center")));
  center.toggle();
  assert.equal(center.isOpen(), false);
  assert.equal(center.element().hidden, true);
  assert.equal(main.childNodes.length, 0);
  assert.deepEqual(asked, ["show", "hide"]);
  assert.deepEqual(seen, [true, false], "the bell learns about both");
});

// --- T-006 (model half): bell badge renderer (FR-009) ---

// --- FR-017: surface errors — dedup by key, occurrence count, auto-read on resolve ---

test("recordError dedups by key: repeats bump the occurrence count on ONE error row", () => {
  const { document, center } = setup();
  const unreadChanges = [];
  center.onUnreadChange((count, hasError) => unreadChanges.push([count, hasError]));
  const first = center.recordError({ key: "issue-monitor:last_error", title: "Issues", message: "scan failed" });
  const again = center.recordError({ key: "issue-monitor:last_error", title: "Issues", message: "scan failed" });
  assert.equal(unreadChanges.length, 2, "one unread publication per recorded occurrence");
  assert.equal(first, again, "same key reuses the row");
  assert.equal(center.count(), 1);
  assert.equal(first.dataset.level, "error");
  assert.equal(first.dataset.kind, "error");
  assert.equal(first.dataset.errorKey, "issue-monitor:last_error");
  assert.equal(first.querySelector(".notification-center__count")?.textContent, "×2", "occurrence count is visible");
  assert.equal(center.unreadCount(), 1, "one unread row, not two");
  assert.equal(center.unreadHasError(), true);
  center.recordError({ key: "issue-window:w1:load", title: "Tasks", message: "gh: rate_limited" });
  assert.equal(center.count(), 2, "different keys are different rows");
  center.recordError({ key: "issue-monitor:last_error" });
  assert.match(first.querySelector(".notification-center__title").textContent, /Issues/);
  assert.equal(first.querySelector(".notification-center__message")?.textContent, "scan failed", "legacy errors retain omitted optional fields");
});

test("resolveError marks the row resolved and read; a later recurrence re-flags the SAME row unread", () => {
  const { document, center } = setup();
  const row = center.recordError({ key: "k", title: "Tasks", message: "boom" });
  assert.equal(center.unreadCount(), 1);
  assert.equal(center.resolveError("k"), true);
  assert.equal(row.dataset.resolved, "true");
  assert.equal(center.unreadCount(), 0, "resolved errors fall to read automatically");
  assert.equal(center.unreadHasError(), false);
  assert.equal(center.count(), 1, "history keeps the record");
  assert.equal(center.resolveError("unknown"), false);

  const again = center.recordError({ key: "k", title: "Tasks", message: "boom" });
  assert.equal(again, row, "recurrence reuses the row instead of piling up duplicates");
  assert.equal(row.dataset.resolved, "false");
  assert.equal(row.querySelector(".notification-center__count")?.textContent, "×2");
  assert.equal(center.unreadCount(), 1, "the recurrence is unread again");
});

test("Issue #6729: a grouped diagnostic activates the latest window after retry and recovery", () => {
  const { document, center } = setup();
  const activated = [];
  const notice = { key: "attention-project-issue-6729", level: "error", title: "Agent error" };
  const row = center.recordSurfaceNotice({ ...notice, onActivate: () => activated.push("old") });
  center.resolveError(notice.key);
  center.recordSurfaceNotice({ ...notice, onActivate: () => activated.push("new") });
  click(document, opener(row));
  assert.deepEqual(activated, ["new"]);
  assert.equal(center.count(), 1);
});

test("a dismissed error row does not resurrect on recurrence", () => {
  const { document, center } = setup();
  const row = center.recordError({ key: "k", title: "t", message: "m" });
  click(document, row.querySelector(".notification-center__dismiss"));
  assert.equal(center.count(), 0);
  const fresh = center.recordError({ key: "k", title: "t", message: "m" });
  assert.notEqual(fresh, row, "a new row is created after the old one was dismissed");
  assert.equal(fresh.querySelector(".notification-center__count"), null, "count starts over (single occurrence shows no ×N)");
});

test("surface status updates reuse one row with the latest severity and closed plain-text details", () => {
  const { document, center } = setup();
  const row = center.recordSurfaceNotice({
    key: "capacity", title: "Capacity incomplete", level: "warn", message: "Wait for measurement.",
    details: "<img src=x> inventory_complete=false\n/project/target",
  });
  const more = () => row.querySelector(".notification-center__more");
  assert.equal(more().hidden, true, "diagnostics start collapsed");
  assert.equal(row.querySelector(".notification-center__expand").getAttribute("aria-expanded"), "false");
  expand(document, row);
  assert.equal(row.querySelector(".notification-center__expand").getAttribute("aria-expanded"), "true");
  assert.equal(more().hidden, false);
  assert.equal(center.unreadCount(), 0, "opening the details reads the row");
  assert.equal(more().querySelector(".notification-center__details-content").textContent,
    "<img src=x> inventory_complete=false\n/project/target");
  assert.equal(more().querySelector("img"), null, "diagnostics are text, never HTML");
  assert.equal(row.dataset.severity, "warning");

  assert.equal(center.recordSurfaceNotice({
    key: "capacity", title: "Manual capacity", level: "info", message: "No action needed.", details: "latest diagnostics",
  }), row);
  assert.equal(center.count(), 1);
  assert.equal(row.dataset.level, "info");
  assert.equal(row.dataset.severity, "neutral");
  const marker = row.querySelector(".notification-center__severity");
  assert.equal(marker.dataset.severity, "neutral");
  assert.equal(marker.dataset.icon, "activity");
  assert.equal(row.querySelector(".notification-center__title").textContent, "Manual capacity");
  assert.equal(row.querySelector(".notification-center__message").textContent, "No action needed.");
  assert.equal(more().querySelector(".notification-center__details-content").textContent, "latest diagnostics",
    "updating retains the operator's expansion");
  assert.equal(row.querySelector(".notification-center__count"), null, "status snapshots are not occurrences");
  assert.equal(center.unreadCount(), 1);
  assert.equal(center.unreadHasError(), false);

  center.markAllRead();
  center.recordSurfaceNotice({
    key: "capacity", title: "Manual capacity", level: "info", message: "No action needed.", details: "new live measurements",
  });
  assert.equal(more().querySelector(".notification-center__details-content").textContent, "new live measurements");
  assert.equal(center.unreadCount(), 0, "diagnostic-only updates keep an acknowledged condition read");
  center.recordSurfaceNotice({
    key: "capacity", title: "Manual capacity", level: "info", message: "Use a lower Manual limit.", details: "new live measurements",
  });
  assert.equal(center.unreadCount(), 1, "changed guidance becomes unread again");

  assert.equal(center.recordError({ key: "capacity", title: "Measurement failed", message: "Permission denied" }), row);
  assert.equal(row.dataset.severity, "critical");
  assert.equal(row.querySelector(".notification-center__severity").getAttribute("aria-label"), "Error");
  assert.equal(row.querySelector(".notification-center__title").textContent, "Measurement failed");
  assert.equal(row.querySelector(".notification-center__details-content"), null, "omitted details remove stale diagnostics");
  assert.equal(center.unreadHasError(), true);
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info" });
  assert.equal(row.querySelector(".notification-center__count").textContent, "×2", "a status update keeps the occurrence count");
  assert.equal(row.querySelector(".notification-center__message"), null, "omitted messages remove stale text");
  assert.equal(center.unreadHasError(), false);
  assert.equal(center.resolveError("capacity"), true);
  assert.equal(row.dataset.resolved, "true");
  assert.equal(center.unreadCount(), 0);
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info", message: "" });
  center.markAllRead();
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info" });
  assert.equal(center.unreadCount(), 0, "omitting an already empty message does not change guidance");
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info", message: "" });
  assert.equal(center.unreadCount(), 0, "an empty message also leaves absent guidance unchanged");
});

test("open(key) shows, reveals and reads that row, also under another filter", () => {
  const { document, center } = setup();
  const row = center.recordError({ key: "capacity", title: "Capacity", message: "incomplete" });
  let focused = 0;
  let scrolled = 0;
  row.focus = () => { focused += 1; };
  row.scrollIntoView = () => { scrolled += 1; };
  assert.equal(center.open("capacity"), true);
  assert.equal(center.isOpen(), true);
  assert.equal(row.getAttribute("tabindex"), "-1");
  assert.deepEqual([focused, scrolled], [1, 1]);
  assert.equal(center.unreadCount(), 0);
  assert.equal(center.open("capacity"), true);
  assert.equal(focused, 2, "an open screen still jumps to the requested item");
  click(document, document.querySelector('.notification-center__category-count[data-category="report"]'));
  assert.equal(items(document).length, 0);
  assert.equal(center.open("capacity"), true);
  assert.equal(items(document).length, 1, "the filter that hid the row is lifted");
  center.close();
  assert.equal(center.open("missing"), false);
  assert.equal(center.isOpen(), true, "a missing key still opens the history");
});

// --- Issue #3979 / FR-025: the row ---
//
// Every row leads with a mark of its severity and category. It is encoded
// twice, by color and by shape, and never through the accent, so it survives
// color-blind viewing and theme swaps.

const SEVERITY_CASES = [
  { level: "error", severity: "critical" },
  { level: "warn", severity: "warning" },
  { level: "success", severity: "good" },
  { level: "info", severity: "neutral" },
  { level: "done", severity: "neutral" },
  { level: "neutral", severity: "neutral" },
];

test("every row carries a severity derived from its level", () => {
  const { document, center } = setup();
  for (const { level } of SEVERITY_CASES) {
    center.record({ kind: "attention", level, title: level });
  }
  const rows = items(document);
  // newest-on-top, so the recorded order is reversed in the DOM.
  const recorded = [...SEVERITY_CASES].reverse();
  rows.forEach((row, index) => {
    assert.equal(
      row.dataset.severity,
      recorded[index].severity,
      `level ${recorded[index].level} must triage as ${recorded[index].severity}`,
    );
  });
});

test("the mark leads the row with a shape of its own for each meaning", () => {
  const { center } = setup();
  const shapes = new Map();
  for (const [icon, notice] of [
    ["error", { level: "error", category: "info" }], ["warning", { level: "warn", category: "info" }],
    ["decision", { level: "warn", category: "decision" }], ["done", { level: "done", category: "report" }],
    ["activity", { level: "info", category: "info" }],
  ]) {
    const mark = center.record({ kind: "attention", title: icon, ...notice }).querySelector(".notification-center__severity");
    assert.equal(mark.dataset.icon, icon);
    assert.ok(mark.querySelector("svg"));
    shapes.set(icon, mark.querySelector("svg").innerHTML);
    const named = icon === "error" || icon === "warning";
    assert.equal(mark.getAttribute(named ? "role" : "aria-hidden"), named ? "img" : "true", "the category text already names the others");
  }
  assert.equal(new Set(shapes.values()).size, shapes.size, "color is never the only cue");
});

test("AC-031: a row shows its project and issue, and expands only when there is more to read", () => {
  let clock = new Date(2026, 11, 24, 9, 30);
  const { document, center } = setup({ now: () => clock, projectName: () => "gwt" });
  const plain = center.record({ kind: "attention", level: "warn", category: "decision", title: "Waiting", issueNumber: 19 });
  assert.equal(plain.querySelector(".notification-center__source").textContent, "gwt #19");
  assert.equal(plain.querySelector(".notification-center__expand"), null);
  assert.equal(center.record({ kind: "host", title: "Update ready", project: null })
    .querySelector(".notification-center__source").textContent, "This computer");
  clock = new Date(2026, 11, 24, 9, 45);
  const again = center.record({ kind: "attention", level: "warn", category: "decision", title: "Waiting", issueNumber: 19 });
  assert.ok(again === plain);
  expand(document, again);
  assert.equal(again.querySelectorAll(".notification-center__occurrence-list li").length, 2);
  const generic = center.record({ kind: "issue-monitor", title: "Issues", genericTitle: true, message: "Issues launch requested" });
  assert.equal(generic.querySelector(".notification-center__title").textContent, "Issues launch requested");
  assert.equal(generic.querySelector(".notification-center__message"), null);
});

test("AC-028: rows stand under their day, newest day first, and a repeat moves to its latest day", async () => {
  let clock = new Date(2026, 11, 20, 12);
  const { document, center } = setup({ now: () => clock });
  center.record({ kind: "a", title: "old" });
  center.record({ kind: "a", title: "repeated" });
  clock = new Date(2026, 11, 23, 23, 59);
  center.record({ kind: "a", title: "late" });
  clock = new Date(2026, 11, 24, 0, 1);
  center.record({ kind: "a", title: "repeated" });
  center.record({ kind: "a", title: "new" });
  click(document, document.querySelector("[data-notices-earlier]"));
  await new Promise(setImmediate);
  const days = [...document.querySelectorAll(".notification-center__day")].map(day => [
    day.getAttribute("aria-label"), day.querySelector(".notification-center__day-title span").textContent,
    [...day.querySelectorAll(".notification-center__title")].map(title => title.textContent)]);
  assert.deepEqual(days.slice(0, 2), [["Today", "2", ["new", "repeated"]], ["Yesterday", "1", ["late"]]]);
  assert.equal(days.length, 3);
  assert.deepEqual(days[2].slice(1), ["1", ["old"]]);
  assert.match(days[2][0], /20/);
});

test("AC-029: a category shows only its rows, and clearing there keeps the others", () => {
  const { document, center } = setup();
  const pick = category => click(document, document.querySelector(`.notification-center__category-count[data-category="${category}"]`));
  center.record({ kind: "a", category: "decision", title: "decide" });
  center.record({ kind: "a", category: "info", title: "news" });
  pick("report");
  assert.equal(items(document).length, 0);
  assert.match(document.querySelector(".notification-center__empty").textContent, /No notifications of this kind/);
  pick("info");
  assert.deepEqual(items(document).map(item => item.dataset.category), ["info"]);
  const clear = document.querySelector(".notification-center__clear");
  assert.equal(clear.textContent, 'Clear "Info"');
  click(document, clear);
  assert.deepEqual(center.read().rows.map(row => row.title), ["decide"]);
  pick("all");
  assert.equal(document.querySelector(".notification-center__clear").textContent, "Clear all");
});

test("FR-026: a row opens the target of its notice; an issue number is one", () => {
  const opened = [];
  const { document, center } = setup({ openTarget: target => opened.push(target) });
  click(document, opener(center.record({ kind: "issue-monitor", title: "a", issueNumber: 7 })));
  click(document, opener(center.recordError({ key: "k", title: "b", target: { type: "surface", surface: "settings" } })));
  assert.equal(opener(center.record({ kind: "a", title: "c" })).tagName, "DIV");
  assert.deepEqual(opened, [{ type: "issue", number: 7 }, { type: "surface", surface: "settings" }]);
});

test("FR-030: a notice that is read, resolved or removed settles its card once", () => {
  const settled = [];
  const { document, center } = setup({ onSettled: (_id, toastId) => settled.push(toastId) });
  const row = center.record({ kind: "a", id: "card-1", title: "a" });
  center.recordError({ key: "k", id: "card-2", title: "b" });
  center.record({ kind: "a", id: "card-3", title: "c" });
  click(document, opener(row));
  click(document, row.querySelector(".notification-center__dismiss"));
  center.resolveError("k");
  center.clearAll();
  assert.deepEqual(settled, ["card-1", "card-2", "card-3"]);
  // A newer notice under the same card id keeps the card.
  center.record({ kind: "board-mention", id: "board-mention", title: "first" });
  center.record({ kind: "board-mention", id: "board-mention", title: "second" });
  click(document, opener(items(document)[1]));
  assert.equal(settled.at(-1), null);
});

// --- FR-032: the history survives a reload ---

function reload(storageWindow, opts = {}) {
  const storage = createNotificationStorage({ window: storageWindow, projectKey: "0123456789abcdef" });
  return { storage, ...setup({ storage, ...opts }) };
}

function fakeWindow(store = new Map()) {
  const listeners = {};
  return {
    store,
    localStorage: { getItem: key => store.get(key) ?? null, setItem: (key, value) => store.set(key, value) },
    setTimeout: () => 1, clearTimeout() {},
    addEventListener: (type, listener) => (listeners[type] ??= []).push(listener),
    emit: (type, event) => listeners[type]?.forEach(listener => listener(event)),
  };
}

test("AC-035: rows, counts and unread come back after a reload; diagnostic details do not", () => {
  const page = fakeWindow();
  const opened = [];
  let clock = new Date(2026, 11, 23, 10);
  const before = reload(page, { now: () => clock });
  const notice = { key: "monitor:SECRET-diagnostic", title: "Issues", message: "The scan failed.", details: "SECRET output", issueNumber: 5, condition: true };
  before.center.recordError(notice);
  before.center.recordError(notice);
  const read = before.center.record({ kind: "attention", title: "seen", category: "decision" });
  click(before.document, opener(read));
  page.emit("pagehide");
  assert.ok(![...page.store.values()].join().includes("SECRET"), "neither details nor the key that quotes them are stored");

  clock = new Date(2026, 11, 24, 10);
  const { document, center } = reload(page, { now: () => clock, openTarget: target => opened.push(target) });
  assert.deepEqual(center.read().rows.map(row => [row.title, row.count, row.unread]), [["seen", 1, false], ["Issues", 2, true]]);
  assert.equal(center.unreadHasError(), true);
  const row = items(document)[1];
  expand(document, row);
  assert.match(row.textContent, /not kept after a reload/);
  click(document, opener(row));
  assert.deepEqual(opened, [{ type: "issue", number: 5 }]);

  center.recordError(notice);
  assert.deepEqual([center.read().rows[1].count, center.unreadCount()], [2, 0], "the page reports its current condition again: nothing new");
  assert.match(row.textContent, /SECRET output/, "the live report brings its details back");
  center.recordError(notice);
  assert.deepEqual([center.read().rows[1].count, center.unreadCount()], [3, 1], "a real repeat counts");
});

test("AC-035: a failure that happens again after a reload is new", () => {
  const page = fakeWindow();
  const failure = { key: "command:w1", title: "Resize failed", message: "again" };
  const before = reload(page);
  before.center.recordError(failure);
  before.center.markAllRead();
  page.emit("pagehide");
  const { center } = reload(page);
  center.recordError(failure);
  assert.deepEqual([center.count(), center.unreadCount(), center.read().rows[0].count], [1, 1, 2]);
});

test("AC-035: reading or removing in one tab follows in the project's other tab", () => {
  const page = fakeWindow();
  const first = reload(page);
  const key = "gwt:notifications:0123456789abcdef";
  for (const title of ["a", "b", "c"]) first.center.record({ kind: "x", title });
  first.storage.flush();
  const oldValue = page.store.get(key);
  const other = fakeWindow(new Map([[key, oldValue]]));
  const second = reload(other);
  second.center.record({ kind: "x", title: "only here" });
  const changed = JSON.parse(oldValue);
  changed.rows = changed.rows.filter(row => row.title !== "b").map(row => row.title === "c" ? { ...row, unread: false } : row);
  other.emit("storage", { key, oldValue, newValue: JSON.stringify(changed) });
  assert.deepEqual(second.center.read().rows.map(row => [row.title, row.unread]),
    [["only here", true], ["c", false], ["a", true]]);
  other.emit("storage", { key, oldValue: "{", newValue: null });
  assert.equal(second.center.count(), 3, "an unreadable value changes nothing");
});

test("a history that cannot be read or written never stops the page", () => {
  const page = fakeWindow(new Map([["gwt:notifications:0123456789abcdef", "{\"version\":99,\"rows\":1}"]]));
  const { storage, center } = reload(page);
  assert.equal(center.count(), 0);
  page.localStorage.setItem = () => { throw new Error("full"); };
  center.record({ kind: "x", title: "a" });
  storage.flush();
  assert.equal(center.count(), 1);
});

test("notification-center CSS is token-only (no raw hex / rgb / rgba)", () => {
  for (const { selector, body } of notificationCenterRules()) {
    assert.ok(
      !/#[0-9a-fA-F]{3,8}\b/.test(body),
      `${selector} must not hard-code a hex color: ${body.trim()}`,
    );
    assert.ok(
      !/\brgba?\s*\(/.test(body),
      `${selector} must not hard-code an rgb/rgba color: ${body.trim()}`,
    );
  }
});

test("the marks take their color from state tokens and never borrow the accent", () => {
  assert.match(ruleBlock('.notification-center__severity[data-icon="error"]'), /--color-state-blocked/);

  for (const { selector, body } of notificationCenterRules()) {
    if (!selector.includes("severity")) {
      continue;
    }
    assert.ok(
      !/--color-focus-ring|--color-state-active/.test(body),
      `${selector} must encode severity independently of the accent: ${body.trim()}`,
    );
  }
});

// Issue #7732 AC-1 (SPEC #7007 item 211, US-5): three categories, a category
// badge on every row, and the number of notices in each category. The same
// notice stays one row with its occurrence count.
function categoryCounts(document) {
  return Object.fromEntries([...document.querySelectorAll(".notification-center__category-count")]
    .map(node => [node.dataset.category, node.textContent]));
}

test("every notice has one of three categories, shown on its row", () => {
  const { document, center } = setup();
  center.record({ kind: "issue-monitor", category: "decision", level: "warn", title: "Needs human", issueNumber: 12 });
  center.record({ kind: "attention", category: "report", level: "done", title: "Agent finished" });
  center.record({ kind: "board-mention", title: "Mentioned on the Board" });
  center.recordError({ key: "surface:board", title: "Board failed to load" });
  center.record({ kind: "attention", category: "decision", level: "warn", title: "Agent is waiting for input" });
  center.record({ kind: "queue", category: "decision", title: "Named by its source" });
  center.record({ kind: "queue", category: "unknown", title: "Unrecognized category" });

  const labels = items(document).map(item => [
    item.dataset.category, item.querySelector(".notification-center__category").textContent]);
  assert.deepEqual(labels, [
    ["info", "Info"], ["decision", "Needs you"], ["decision", "Needs you"], ["info", "Info"], ["info", "Info"],
    ["report", "Finished"], ["decision", "Needs you"],
  ]);
  assert.deepEqual(center.read().rows.map(row => row.category),
    ["info", "decision", "decision", "info", "info", "report", "decision"]);
});

// Issue #8522: the source decides the category; the center never infers one.
test("a notice keeps its source's category whatever its level, kind or transition", () => {
  const { center } = setup();
  center.record({ kind: "attention", level: "warn", title: "No category" });
  center.record({ kind: "issue-monitor", transition: "needs_human", level: "done", title: "No category either" });
  center.record({ kind: "issue-monitor", category: "info", transition: "needs_human", level: "done", title: "Named info" });
  center.recordError({ key: "decision-error", category: "decision", title: "Named decision" });
  assert.deepEqual(center.read().rows.map(row => row.category), ["decision", "info", "info", "info"]);
});

test("unread decisions are counted apart from the other unread notices", () => {
  const { center } = setup();
  assert.equal(center.unreadDecisions(), 0);
  center.record({ kind: "queue", category: "decision", title: "Decide", message: "one" });
  center.record({ kind: "queue", category: "decision", title: "Decide", message: "two" });
  center.record({ kind: "queue", category: "report", title: "Done" });
  center.recordError({ key: "surface:board", title: "Board failed to load" });
  assert.equal(center.unreadDecisions(), 2);
  assert.equal(center.unreadCount(), 4);
  center.markAllRead();
  assert.equal(center.unreadDecisions(), 0);
});

test("the screen counts the notices in each category, and a repeated notice counts once", () => {
  const { document, center } = setup();
  assert.deepEqual(categoryCounts(document), { all: "All 0", decision: "Needs you 0", report: "Finished 0", info: "Info 0" });

  const decision = { kind: "needs_human", category: "decision", level: "warn", title: "Needs human", issueNumber: 12 };
  center.record(decision);
  center.record(decision);
  center.record(decision);
  center.record({ kind: "attention", category: "report", level: "done", title: "Agent finished" });
  center.record({ kind: "board-mention", title: "Mentioned on the Board" });

  assert.equal(items(document).length, 3, "the same notice is one row");
  const repeated = items(document).find(item => item.dataset.category === "decision");
  assert.equal(repeated.querySelector(".notification-center__count").textContent, "×3");
  assert.deepEqual(categoryCounts(document), { all: "All 3", decision: "Needs you 1", report: "Finished 1", info: "Info 1" });
  assert.deepEqual(center.read().categoryCounts, { decision: 1, report: 1, info: 1 });

  click(document, repeated.querySelector(".notification-center__dismiss"));
  assert.deepEqual(categoryCounts(document), { all: "All 2", decision: "Needs you 0", report: "Finished 1", info: "Info 1" });
  center.clearAll();
  assert.deepEqual(center.read().categoryCounts, { decision: 0, report: 0, info: 0 });
});

test("category badges are told apart by a token color and by their text", () => {
  for (const category of ["decision", "report", "info"]) {
    assert.match(
      ruleBlock(`.notification-center__category[data-category="${category}"]`),
      /color:\s*var\(--[a-z-]+\)/,
      `${category} badge needs a token-driven color`,
    );
  }
});

test("Issue #8700 same-named projects keep normal and keyed notices and resolution independent", () => {
  const history = notificationCenter.createNotificationHistory();
  const notice = { title: "[app] Issues", issueNumber: 7, message: "Retry", level: "info" };
  for (const projectRoot of ["/a/app", "/b/app", "/a/app"]) {
    history.record({ ...notice, projectRoot });
    history.recordError({ ...notice, projectRoot, key: "issue-monitor:retry" });
  }
  assert.equal(history.read().rows.length, 4);
  assert.equal(history.read().unreadCount, 4);
  history.resolveError("issue-monitor:retry", "/b/app");
  assert.equal(history.keyedRow("issue-monitor:retry", "/b/app").resolved, true);
  assert.equal(history.keyedRow("issue-monitor:retry", "/a/app").resolved, false);
  assert.equal(history.keyedRow("issue-monitor:retry", "/a/app").count, 2);
});

test("Issue #8700 expanding original reports does not activate the jump or count a repaint", () => {
  const { document, center } = setup();
  let jumps = 0;
  const notice = { key: "check", title: "Check", onActivate: () => jumps++ };
  const row = center.recordError({ ...notice, message: "<b>first</b>" });
  center.recordError({ ...notice, message: "second" });
  center.recordSurfaceNotice({ ...notice, message: "status" });
  expand(document, row);
  assert.equal(jumps, 0);
  const details = row.querySelector(".notification-center__more");
  assert.equal(details.querySelectorAll("li").length, 2);
  assert.ok(details.textContent.includes("<b>first</b>"));
  assert.equal(details.querySelector("b"), null);
  assert.ok(!details.textContent.includes("status"));
});

test("the history of a project is kept when another project takes over the page, and it hears no other tab after that", () => {
  const store = new Map(), KEY = "0123456789abcdef";
  const page = Object.assign(new EventTarget(), { localStorage: fakeWindow(store).localStorage, setTimeout: () => 1, clearTimeout() {} });
  const left = new AbortController();
  const { center } = setup({ storage: createNotificationStorage({ window: page, projectKey: KEY, signal: left.signal }) });
  center.record({ kind: "attention", title: "kept", category: "decision" });
  assert.equal(store.size, 0, "a row waits for its save");
  left.abort();
  assert.equal(store.size, 1);
  const next = reload(fakeWindow(store));
  assert.deepEqual(next.center.read().rows.map(row => row.title), ["kept"]);
  const saved = [...store.values()][0];
  page.dispatchEvent(new Event("pagehide"));
  page.dispatchEvent(Object.assign(new Event("storage"), { key: [...store.keys()][0], newValue: "[]" }));
  assert.equal([...store.values()][0], saved);
});

// FR-048.
test("a notice that grew old leaves the count, and opening it by its key brings it into view", () => {
  let clock = new Date(2026, 11, 20, 12);
  const { document, center } = setup({ now: () => clock });
  const told = [];
  center.onUnreadChange(count => told.push(count));
  center.recordError({ key: "scan", message: "It failed" });
  assert.deepEqual([center.unreadCount(), told.at(-1)], [1, 1]);
  clock = new Date(2026, 11, 25, 12);
  assert.equal(center.unreadCount(), 0);
  center.setHost(document.body);
  assert.equal(told.at(-1), 0, "the bell says the same as the screen");
  assert.equal(items(document).length, 0);
  assert.equal(center.open("scan"), true);
  assert.equal(items(document).length, 1);
  assert.equal(center.read().rows[0].count, 1, "nothing failed again");
});
