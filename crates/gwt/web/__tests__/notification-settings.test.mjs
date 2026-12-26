// notification-toast-center FR-029 / FR-031: the permission offer and the
// settings of this computer's notifications.
import assert from "node:assert/strict";
import { test } from "node:test";
import { parseHTML } from "linkedom";

const previousWindow = globalThis.window;
test.afterEach(() => { globalThis.window = previousWindow; });

import { createNotificationSettings, notificationPermission } from "../notification-settings.js";

const SETTINGS = { decision: true, report: true, info: true, sound: true,
  quiet_hours: { enabled: false, start: "22:00", end: "07:00" } };

function setup({ permission = "default", answer = "granted", store = new Map(), connected = true } = {}) {
  const { document } = parseHTML("<!doctype html><html><body><main></main><aside></aside></body></html>");
  const view = document.defaultView;
  globalThis.window = view;
  let requests = 0, reports = 0;
  const Notification = permission === null ? undefined : { permission,
    requestPermission: async () => { requests += 1; Notification.permission = answer; return answer; } };
  const windowRef = { Notification, localStorage: { getItem: key => store.get(key) ?? null, setItem: (key, value) => store.set(key, value) } };
  const sent = [];
  const settings = createNotificationSettings({ window: windowRef, onPermissionChange: () => { reports += 1; },
    send: message => { sent.push(message); return connected ? "sent" : "unavailable"; } });
  settings.mountOffer(document.querySelector("main"));
  settings.mount(document.querySelector("aside"), { compact: true });
  const click = selector => document.querySelector(selector).dispatchEvent(new view.Event("click", { bubbles: true }));
  return { document, view, settings, sent, store, click, offer: () => document.querySelector(".notification-offer"),
    requests: () => requests, reports: () => reports, asks: () => sent.filter(message => message.ask).length };
}

test("the two permissions give one answer", () => {
  for (const [browser, native, expected] of [
    ["granted", null, "on"], ["denied", "granted", "on"], ["default", "unavailable", "undecided"],
    ["denied", "undecided", "undecided"], ["denied", "unavailable", "blocked"], ["default", "denied", "undecided"],
    ["unsupported", "unavailable", "unavailable"], ["unsupported", "denied", "blocked"],
  ]) assert.equal(notificationPermission(browser, native), expected, `${browser} + ${native}`);
});

test("AC-033: nothing is asked until a question waits and the user presses the button", async () => {
  const page = setup();
  page.settings.refresh();
  page.settings.applyNativePermission("undecided");
  assert.equal(page.offer(), null, "opening a page offers nothing");
  page.settings.decisionArrived();
  assert.ok(page.offer());
  assert.equal(page.requests() + page.asks(), 0, "the offer itself asks nobody");
  page.click(".notification-offer [data-notification-turn-on]");
  assert.equal(page.offer(), null);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual([page.requests(), page.asks(), page.reports()], [1, 1, 1]);
  assert.equal(page.document.querySelector(".notification-settings__status").dataset.permission, "on");
  page.settings.decisionArrived();
  assert.equal(page.offer(), null);
});

test("AC-033: Not now is kept in this browser, and the status line still lets the user turn it on", () => {
  const page = setup();
  page.settings.decisionArrived();
  page.click("[data-notification-later]");
  assert.equal(page.offer(), null);
  page.settings.decisionArrived();
  assert.equal(page.offer(), null);
  const later = setup({ store: page.store });
  later.settings.decisionArrived();
  assert.equal(later.offer(), null);
  assert.ok(later.document.querySelector(".notification-settings [data-notification-turn-on]"));
});

test("a refused permission is never asked again and says where to allow it", async () => {
  const page = setup({ permission: "denied" });
  page.settings.applyNativePermission("denied");
  page.settings.decisionArrived();
  assert.equal(page.offer(), null);
  assert.match(page.document.querySelector(".notification-settings__status").textContent, /Blocked.*site settings/);
  assert.equal(page.document.querySelector("[data-notification-turn-on]"), null);
  assert.equal(page.requests() + page.asks(), 0);
  // macOS still waits for its first question: the browser is not asked again.
  page.settings.applyNativePermission("undecided");
  page.click(".notification-settings [data-notification-turn-on]");
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual([page.requests(), page.asks()], [0, 1]);
});

test("AC-036: every row explains itself, quiet hours show their times, and a change is saved whole", async () => {
  const page = setup();
  page.settings.refresh();
  assert.ok(page.sent.some(message => message.kind === "get_notification_settings"));
  page.settings.applySettings({ settings: SETTINGS, error: null });
  page.click(".notification-settings__toggle");
  await new Promise(resolve => setImmediate(resolve)); // React commits the press in its own task
  const rows = [...page.document.querySelectorAll(".notification-settings__row")];
  assert.deepEqual(rows.map(row => row.querySelector("b").textContent), ["Needs answer", "Completed", "Info", "Sound", "Quiet hours"]);
  for (const row of rows) assert.ok(row.querySelector("small").textContent.length > 10);
  assert.deepEqual([...rows[4].querySelectorAll("input[type=time]")].map(input => input.getAttribute("value")), ["22:00", "07:00"]);
  const report = rows[1].querySelector("input");
  report.checked = false;
  report.dispatchEvent(new page.view.Event("click", { bubbles: true }));
  assert.equal(page.sent.at(-1).kind, "update_notification_settings");
});

test("a refused change goes back with its reason; an earlier answer does not undo a later change", () => {
  const page = setup();
  const { settings } = page;
  const { actions } = settings;
  settings.applySettings({ settings: SETTINGS, error: null });
  actions.save({ report: false });
  actions.save({ quiet_hours: { enabled: true } });
  const last = page.sent.at(-1);
  assert.equal(last.kind, "update_notification_settings");
  assert.deepEqual(last.settings, { ...SETTINGS, report: false, quiet_hours: { enabled: true, start: "22:00", end: "07:00" } });
  settings.applySettings({ settings: { ...SETTINGS, report: false }, error: null });
  assert.equal(settings.model.read().settings.quiet_hours.enabled, true);
  settings.applySettings({ settings: last.settings, error: null });
  actions.save({ quiet_hours: { end: "22:00" } });
  settings.applySettings({ settings: last.settings, error: "The start and the end must differ." });
  assert.equal(settings.model.read().settings.quiet_hours.end, "07:00");
  assert.match(settings.model.read().error, /must differ/);
});

// FR-031: the hours let a question through, and a second switch holds it too.
test("quiet hours let a question through until the person holds those back too", async () => {
  const page = setup();
  const on = { ...SETTINGS, quiet_hours: { ...SETTINGS.quiet_hours, enabled: true, decisions: false } };
  page.settings.applySettings({ settings: on, error: null });
  page.click(".notification-settings__toggle");
  await new Promise(resolve => setImmediate(resolve));
  const row = [...page.document.querySelectorAll(".notification-settings__row")].at(-1);
  assert.match(row.textContent, /^Hold questions back too/);
  const hold = row.querySelector("input");
  assert.equal(hold.checked, false);
  hold.checked = true;
  hold.dispatchEvent(new page.view.Event("click", { bubbles: true }));
  assert.equal(page.sent.at(-1).settings.quiet_hours.decisions, true);
});

test("a change without a connection says so and keeps the saved value", () => {
  const settings = createNotificationSettings({ window: {}, send: () => "unavailable" });
  settings.applySettings({ settings: SETTINGS, error: null });
  settings.actions.save({ report: false });
  assert.equal(settings.model.read().settings.report, true);
  assert.match(settings.model.read().error, /Not connected/);
});
