// SPEC #3206 v2 — notification center (bell + unread badge + history drawer).
//
// The center is a pure sink: it records every notice it is handed (FR-011),
// keeps a session-scoped in-memory history (FR-013), and owns nothing about
// firing / dedup / gating (FR-016).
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
  const center = createNotificationCenter({ document, ...opts });
  center.mount(document.body);
  return { document, center };
}

function items(document) {
  return [...document.querySelectorAll(".notification-center__item")];
}

function click(document, target) {
  target.dispatchEvent(new document.defaultView.Event("click", { bubbles: true }));
}

// --- T-001: history contract (FR-010 / FR-011 / FR-013, Sc 2, Sc 7) ---

test("requires a document; mount builds the drawer shell and the history log region", () => {
  assert.throws(() => createNotificationCenter({}), /document/);
  const { document } = setup();
  const drawer = document.querySelector(".notification-center-drawer");
  assert.ok(drawer, "drawer shell is mounted");
  assert.ok(drawer.classList.contains("op-drawer"), "reuses the shared .op-drawer primitive");
  assert.equal(drawer.getAttribute("role"), "dialog");
  assert.equal(drawer.getAttribute("aria-modal"), "true");
  assert.ok(drawer.getAttribute("aria-labelledby"), "dialog is labelled");
  assert.equal(drawer.dataset.open, "false");
  assert.equal(drawer.hidden, true, "closed by default");
  assert.ok(
    document.querySelector(".notification-center-backdrop.op-drawer-backdrop"),
    "shares the .op-drawer-backdrop primitive",
  );
  const log = document.querySelector(".notification-center");
  assert.ok(log, "history region is mounted inside the drawer");
  assert.ok(drawer.contains(log), "history lives inside the drawer body");
  assert.equal(log.getAttribute("role"), "log");
  assert.equal(log.getAttribute("aria-live"), "polite");
  assert.ok(document.querySelector(".notification-center__list"));
  assert.ok(document.querySelector(".notification-center__clear"), "clear-all control");
  assert.ok(document.querySelector(".notification-center__empty"), "empty state");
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
  assert.match(list[1].textContent, /Issues #42/, "issue number suffix is reproduced");
  assert.match(list[1].textContent, /started/);
  assert.equal(center.count(), 2);
  assert.equal(document.querySelector(".notification-center__empty").hidden, true, "empty state hides once history exists");
});

test("maxRetained caps the history from the oldest and keeps the dropped count", () => {
  const { document, center } = setup({ maxRetained: 3 });
  for (let i = 0; i < 10; i += 1) {
    center.record({ kind: "attention", level: "info", title: `n${i}` });
  }
  assert.equal(center.count(), 3);
  assert.equal(center.droppedCount(), 7, "overflow is counted, never silently lost");
  assert.match(items(document)[0].textContent, /n9/, "newest retained");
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
  assert.equal(document.querySelector(".notification-center__empty").hidden, false, "empty state returns");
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
  assert.equal(item.getAttribute("role"), "button", "jump-to keeps the keyboard-button contract");
  click(document, item);
  click(document, item);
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
  assert.equal(history.read().unreadCount, 0);
  history.setOpen(false);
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
  assert.equal(history.removeNotice(""), false, "an empty key cannot identify an unkeyed row");
  assert.equal(history.resolveError(""), false);
  history.clearAll();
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
  assert.ok(row.getAttribute("role") === null, "a notice without jump-to is not a button");
  center.record({ kind: "attention", level: "info", title: "same", onActivate: () => jumps.push("latest") });
  assert.ok(row.querySelector(".notification-center__count")?.textContent === "×2");
  assert.ok(row.getAttribute("role") === "button", "the row becomes keyboard-operable");
  assert.ok(row.getAttribute("tabindex") === "0");
  click(document, row);
  const enter = new document.defaultView.Event("keydown", { bubbles: true, cancelable: true });
  enter.key = "Enter";
  row.dispatchEvent(enter);
  assert.deepEqual(jumps, ["latest", "latest"]);
  center.record({ kind: "attention", level: "info", title: "same" });
  click(document, row);
  assert.deepEqual(jumps, ["latest", "latest", "latest"], "a later occurrence without jump-to keeps the latest one");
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
  click(document, row);
  assert.deepEqual(jumps, [2]);
  center.open();
  center.close();
  center.record({ kind: "attention", level: "info", title: "a" });
  assert.equal(center.unreadCount(), 1, "a recurrence after reading re-flags the row unread");
  click(document, row.querySelector(".notification-center__dismiss"));
  const fresh = center.record({ kind: "attention", level: "info", title: "a" });
  assert.ok(fresh !== row, "a dismissed row is not reused");
  assert.ok(fresh.querySelector(".notification-center__count") === null, "count starts over");
});

// --- T-002: unread semantics (FR-009 / FR-014, Sc 5) ---

test("records while closed count as unread; open() reads them all", () => {
  const { center } = setup();
  const seen = [];
  center.onUnreadChange((count, hasError) => seen.push([count, hasError]));
  assert.equal(center.unreadCount(), 0);
  center.record({ kind: "attention", level: "info", title: "a" });
  center.record({ kind: "attention", level: "warn", title: "b" });
  assert.equal(center.unreadCount(), 2);
  assert.equal(center.unreadHasError(), false);
  center.open();
  assert.equal(center.isOpen(), true);
  assert.equal(center.unreadCount(), 0, "opening the drawer marks everything read");
  assert.deepEqual(seen.at(-1), [0, false], "subscribers learn about the reset");
});

test("an unread error is flagged for the bell emphasis", () => {
  const { center } = setup();
  center.record({ kind: "attention", level: "error", title: "boom" });
  assert.equal(center.unreadCount(), 1);
  assert.equal(center.unreadHasError(), true);
  center.open();
  assert.equal(center.unreadHasError(), false);
});

test("records while open are read immediately but still enter the history (FR-011)", () => {
  const { center } = setup();
  center.open();
  center.record({ kind: "board-mention", level: "info", title: "reply" });
  assert.equal(center.count(), 1, "recorded regardless of drawer state");
  assert.equal(center.unreadCount(), 0, "not unread when the operator is looking");
  center.close();
  center.record({ kind: "board-mention", level: "info", title: "reply 2" });
  assert.equal(center.count(), 2);
  assert.equal(center.unreadCount(), 1);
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

test("toggle() flips the drawer, syncs data-open / hidden and the backdrop", () => {
  const { document, center } = setup();
  const drawer = document.querySelector(".notification-center-drawer");
  const backdrop = document.querySelector(".notification-center-backdrop");
  const seen = [];
  center.onOpenChange((open) => seen.push(open));
  center.toggle();
  assert.equal(center.isOpen(), true);
  assert.deepEqual(seen, [true], "open-state subscribers (bell aria-expanded) are told");
  assert.equal(drawer.dataset.open, "true");
  assert.equal(drawer.hidden, false);
  assert.equal(backdrop.dataset.open, "true");
  center.toggle();
  assert.equal(center.isOpen(), false);
  assert.equal(drawer.dataset.open, "false");
  assert.equal(drawer.hidden, true);
  assert.equal(backdrop.dataset.open, "false");
  assert.deepEqual(seen, [true, false]);
});

test("the close control and the backdrop both close the drawer", () => {
  const { document, center } = setup();
  center.open();
  click(document, document.querySelector(".notification-center-drawer .op-drawer__close"));
  assert.equal(center.isOpen(), false);
  center.open();
  click(document, document.querySelector(".notification-center-backdrop"));
  assert.equal(center.isOpen(), false);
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
  center.recordError({ key: "issue-window:w1:load", title: "Issue window", message: "gh: rate_limited" });
  assert.equal(center.count(), 2, "different keys are different rows");
  center.recordError({ key: "issue-monitor:last_error" });
  assert.match(first.querySelector(".notification-center__title").textContent, /Issues/);
  assert.equal(first.querySelector(".notification-center__message")?.textContent, "scan failed", "legacy errors retain omitted optional fields");
});

test("resolveError marks the row resolved and read; a later recurrence re-flags the SAME row unread", () => {
  const { document, center } = setup();
  const row = center.recordError({ key: "k", title: "Issue window", message: "boom" });
  assert.equal(center.unreadCount(), 1);
  assert.equal(center.resolveError("k"), true);
  assert.equal(row.dataset.resolved, "true");
  assert.equal(center.unreadCount(), 0, "resolved errors fall to read automatically");
  assert.equal(center.unreadHasError(), false);
  assert.equal(center.count(), 1, "history keeps the record");
  assert.equal(center.resolveError("unknown"), false);

  const again = center.recordError({ key: "k", title: "Issue window", message: "boom" });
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
  click(document, row);
  assert.deepEqual(activated, ["new"]);
  assert.equal(center.count(), 1);
});

test("Issue #6932: removing resolved Agent attention retires its keyed history row", () => {
  const { document, center } = setup();
  const changes = [];
  center.onUnreadChange((count, hasError) => changes.push([count, hasError]));
  const notice = { key: "attention-project-issue-6932", level: "error", title: "Agent error" };
  const row = center.recordSurfaceNotice(notice);
  assert.equal(center.removeNotice(notice.key), true);
  assert.equal(row.isConnected, false);
  assert.equal(center.count(), 0);
  assert.equal(center.unreadCount(), 0);
  assert.equal(document.querySelector(".notification-center__empty").hidden, false);
  assert.deepEqual(changes.at(-1), [0, false]);
  assert.equal(center.removeNotice(notice.key), false);
  const fresh = center.recordSurfaceNotice(notice);
  assert.notEqual(fresh, row);
  assert.equal(center.count(), 1);
  assert.equal(center.unreadCount(), 1);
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
  const { center } = setup();
  assert.equal(typeof center.recordSurfaceNotice, "function");
  const row = center.recordSurfaceNotice({
    key: "capacity", title: "Capacity incomplete", level: "warn", message: "Wait for measurement.",
    details: "<img src=x> inventory_complete=false\n/project/target",
  });
  const details = row.querySelector("details.notification-center__details");
  assert.ok(details);
  assert.equal(details.hasAttribute("open"), false, "diagnostics start collapsed");
  assert.equal(details.querySelector("summary").textContent, "Details");
  assert.equal(details.querySelector("summary").getAttribute("tabindex"), "0", "details remain keyboard reachable inside the shared focus trap");
  assert.equal(details.querySelector(".notification-center__details-content").textContent,
    "<img src=x> inventory_complete=false\n/project/target");
  assert.equal(details.querySelector("img"), null, "diagnostics are text, never HTML");
  assert.equal(row.dataset.severity, "warning");
  details.setAttribute("open", "");

  assert.equal(center.recordSurfaceNotice({
    key: "capacity", title: "Manual capacity", level: "info", message: "No action needed.", details: "latest diagnostics",
  }), row);
  assert.equal(center.count(), 1);
  assert.equal(row.dataset.level, "info");
  assert.equal(row.dataset.severity, "neutral");
  const marker = row.querySelector(".notification-center__severity");
  assert.equal(marker.dataset.severity, "neutral");
  assert.equal(marker.textContent, "·");
  assert.equal(marker.getAttribute("aria-label"), "Neutral");
  assert.equal(row.querySelector(".notification-center__title").textContent, "Manual capacity");
  assert.equal(row.querySelector(".notification-center__message").textContent, "No action needed.");
  assert.equal(details.querySelector(".notification-center__details-content").textContent, "latest diagnostics");
  assert.equal(details.hasAttribute("open"), true, "updating retains the operator's expansion");
  assert.equal(row.querySelector(".notification-center__count"), null, "status snapshots are not occurrences");
  assert.equal(center.unreadCount(), 1);
  assert.equal(center.unreadHasError(), false);

  center.open();
  center.close();
  center.recordSurfaceNotice({
    key: "capacity", title: "Manual capacity", level: "info", message: "No action needed.", details: "new live measurements",
  });
  assert.equal(details.querySelector(".notification-center__details-content").textContent, "new live measurements");
  assert.equal(center.unreadCount(), 0, "diagnostic-only updates keep an acknowledged condition read");
  center.recordSurfaceNotice({
    key: "capacity", title: "Manual capacity", level: "info", message: "Use a lower Manual limit.", details: "new live measurements",
  });
  assert.equal(center.unreadCount(), 1, "changed guidance becomes unread again");

  assert.equal(center.recordError({ key: "capacity", title: "Measurement failed", message: "Permission denied" }), row);
  assert.equal(row.dataset.severity, "critical");
  assert.equal(row.querySelector(".notification-center__severity").getAttribute("aria-label"), "Critical");
  assert.equal(row.querySelector(".notification-center__title").textContent, "Measurement failed×2");
  assert.equal(row.querySelector("details.notification-center__details"), null, "omitted details remove stale diagnostics");
  assert.equal(center.unreadHasError(), true);
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info" });
  assert.equal(row.querySelector(".notification-center__count").textContent, "×2", "a status update keeps the occurrence count");
  assert.equal(row.querySelector(".notification-center__message"), null, "omitted messages remove stale text");
  assert.equal(center.unreadHasError(), false);
  assert.equal(center.resolveError("capacity"), true);
  assert.equal(row.dataset.resolved, "true");
  assert.equal(center.unreadCount(), 0);
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info", message: "" });
  center.open();
  center.close();
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info" });
  assert.equal(center.unreadCount(), 0, "omitting an already empty message does not change guidance");
  center.recordSurfaceNotice({ key: "capacity", title: "Manual capacity", level: "info", message: "" });
  assert.equal(center.unreadCount(), 0, "an empty message also leaves absent guidance unchanged");
});

test("open(key) reveals and focuses that row even while open, and close restores the original focus", () => {
  const { document, center } = setup();
  const trigger = document.createElement("button");
  document.body.appendChild(trigger);
  Object.defineProperty(document, "activeElement", { configurable: true, value: trigger });
  let restored = 0;
  trigger.focus = () => { restored += 1; };
  const row = center.recordError({ key: "capacity", title: "Capacity", message: "incomplete" });
  let focused = 0;
  let scrolled = 0;
  row.focus = () => { focused += 1; };
  row.scrollIntoView = () => { scrolled += 1; };
  assert.equal(center.open("capacity"), true);
  assert.equal(center.isOpen(), true);
  assert.equal(row.getAttribute("tabindex"), "-1");
  assert.equal(focused, 1);
  assert.equal(scrolled, 1);
  assert.equal(center.unreadCount(), 0);
  assert.equal(center.open("capacity"), true);
  assert.equal(focused, 2, "an already open drawer still jumps to the requested item");
  assert.equal(scrolled, 2);
  assert.equal(center.open("missing"), false);
  center.close();
  assert.equal(restored, 1);
  assert.equal(center.open("missing"), false);
  assert.equal(center.isOpen(), true, "a missing key still opens the history");
});

// --- Issue #3979: triage row layout (user ruling 2026-09-05) ---
//
// The drawer is where unhandled notices get CLEARED, not read, so every row
// leads with a severity marker and keeps title / time / dismiss on one scan
// line. Severity is encoded twice — color AND marker shape/glyph — and never
// through the accent, so it survives color-blind viewing and theme swaps.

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

test("the severity marker leads the row with a per-severity glyph and an accessible name", () => {
  const { document, center } = setup();
  const glyphs = new Map();
  for (const { level, severity } of SEVERITY_CASES) {
    center.record({ kind: "attention", level, title: level, message: "why" });
    const row = items(document)[0];
    const marker = row.querySelector(".notification-center__severity");
    assert.ok(marker, `level ${level} must render a severity marker`);
    assert.equal(row.firstElementChild, marker, "the marker leads the row (DOM + reading order)");
    assert.equal(marker.dataset.severity, severity);
    assert.ok(marker.textContent.trim().length > 0, "the marker carries a glyph, not just a color");
    assert.equal(marker.getAttribute("role"), "img");
    assert.ok(marker.getAttribute("aria-label"), "the severity is named for screen readers");
    glyphs.set(severity, marker.textContent.trim());
  }
  assert.equal(
    new Set(glyphs.values()).size,
    glyphs.size,
    "each severity needs its own glyph so color is never the only cue",
  );
});

test("the triage row keeps marker, title, dismiss, message and time in one scan structure", () => {
  const { document, center } = setup();
  center.record({ kind: "attention", level: "error", title: "Agent error", message: "boom" });
  const row = items(document)[0];
  assert.deepEqual(
    [...row.children].map((child) => child.className),
    [
      "notification-center__severity",
      "notification-center__title",
      "notification-center__dismiss",
      "notification-center__category",
      "notification-center__message",
      "notification-center__time",
    ],
    "triage row children (grid areas place them; DOM order stays reader-friendly)",
  );
});

test("the row grid puts severity, title, time and dismiss on the header line", () => {
  const body = ruleBlock(".notification-center__item");
  assert.match(body, /display:\s*grid/, "the triage row is a grid, not a stacked card");
  const areas = body.match(/grid-template-areas:([^;]*);/);
  assert.ok(areas, "the triage row declares named grid areas");
  const [headerRow, messageRow] = areas[1].match(/"[^"]*"/g) || [];
  assert.ok(headerRow && messageRow, "the triage row has a header line and a message line");
  for (const area of ["severity", "headline", "time", "dismiss"]) {
    assert.ok(headerRow.includes(area), `${area} belongs on the header scan line`);
  }
  assert.ok(messageRow.includes("message"), "the message wraps under the header line");
  for (const [selector, area] of [
    [".notification-center__severity", "severity"],
    [".notification-center__title", "headline"],
    [".notification-center__time", "time"],
    [".notification-center__dismiss", "dismiss"],
    [".notification-center__message", "message"],
  ]) {
    assert.match(ruleBlock(selector), new RegExp(`grid-area:\\s*${area}\\s*;`), `${selector} → ${area}`);
  }
});

test("severity markers differ in shape, not only in color", () => {
  const shapes = new Map();
  for (const severity of ["critical", "warning", "good", "neutral"]) {
    const body = ruleBlock(`.notification-center__severity[data-severity="${severity}"]`);
    const radius = body.match(/border-radius:\s*([^;]+);/);
    assert.ok(radius, `${severity} marker must declare its own border-radius`);
    shapes.set(severity, radius[1].trim());
  }
  assert.ok(
    new Set(shapes.values()).size >= 3,
    `severity markers must be tellable apart by shape alone, got ${JSON.stringify([...shapes])}`,
  );
});

test("the row stripe is driven by severity, and the retired per-level rims are gone", () => {
  for (const severity of ["critical", "warning", "good", "neutral"]) {
    assert.match(
      ruleBlock(`.notification-center__item[data-severity="${severity}"]`),
      /border-left-color:\s*var\(--[a-z-]+\)/,
      `${severity} rows need a token-driven severity stripe`,
    );
  }
  assert.deepEqual(
    notificationCenterRules()
      .map((rule) => rule.selector)
      .filter((selector) => selector.includes("__item[data-level=")),
    [],
    "the pre-triage per-level rim rules must not survive alongside the severity stripe",
  );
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

test("severity styling never borrows the accent color", () => {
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
    ["info", "Info"], ["decision", "Decision"], ["decision", "Decision"], ["info", "Info"], ["info", "Info"],
    ["report", "Completion report"], ["decision", "Decision"],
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
  center.open();
  assert.equal(center.unreadDecisions(), 0);
});

test("the drawer counts the notices in each category, and a repeated notice counts once", () => {
  const { document, center } = setup();
  assert.deepEqual(categoryCounts(document), { decision: "Decision 0", report: "Completion report 0", info: "Info 0" });

  const decision = { kind: "needs_human", category: "decision", level: "warn", title: "Needs human", issueNumber: 12 };
  center.record(decision);
  center.record(decision);
  center.record(decision);
  center.record({ kind: "attention", category: "report", level: "done", title: "Agent finished" });
  center.record({ kind: "board-mention", title: "Mentioned on the Board" });

  assert.equal(items(document).length, 3, "the same notice is one row");
  const repeated = items(document).find(item => item.dataset.category === "decision");
  assert.equal(repeated.querySelector(".notification-center__count").textContent, "×3");
  assert.deepEqual(categoryCounts(document), { decision: "Decision 1", report: "Completion report 1", info: "Info 1" });
  assert.deepEqual(center.read().categoryCounts, { decision: 1, report: 1, info: 1 });

  click(document, repeated.querySelector(".notification-center__dismiss"));
  assert.deepEqual(categoryCounts(document), { decision: "Decision 0", report: "Completion report 1", info: "Info 1" });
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
  const details = row.querySelector(".notification-center__occurrences");
  assert.ok(details);
  details.querySelector("summary").dispatchEvent(new document.defaultView.Event("click", { bubbles: true }));
  assert.equal(jumps, 0);
  details.open = true;
  details.dispatchEvent(new document.defaultView.Event("toggle"));
  assert.equal(details.querySelectorAll("li").length, 2);
  assert.ok(details.textContent.includes("<b>first</b>"));
  assert.equal(details.querySelector("b"), null);
  assert.ok(!details.textContent.includes("status"));
});
