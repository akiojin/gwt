import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import * as notifications from "../agent-completion-notifications.js";

import { createAgentCompletionNotifier } from "../agent-completion-notifications.js";

function intent(overrides = {}) {
  return {
    transition_id: "runtime-one:1", project_key: "0123456789abcdef",
    window_id: "agent-1", category: "stopped", notice_category: "report", title: "Agent stopped",
    body: "Fixture agent stopped in Repo One.", ...overrides,
  };
}

test("server intents deliver once by transition ID without runtime or reconnect authority", () => {
  const desktop = [];
  const notifier = createAgentCompletionNotifier({
    getDesktopNotificationPermission: () => "granted",
    showDesktopNotification: (notice) => desktop.push(notice),
  });
  assert.equal(typeof notifier.handleIntent, "function");
  assert.equal(notifier.handleRuntimeState, undefined, "runtime frames cannot trigger OS notifications");
  assert.equal(notifier.reset, undefined, "socket reconnect cannot erase transition dedupe");
  assert.equal(notifier.forgetWindow, undefined, "window removal cannot erase transition dedupe");
  const stopped = intent();
  assert.deepEqual(notifier.handleIntent(stopped), stopped);
  assert.equal(notifier.handleIntent({ ...stopped }), null);
  const error = intent({ transition_id: "runtime-one:2", category: "error", notice_category: "info", title: "Agent error", body: "Stop-block hit an error" });
  assert.deepEqual(notifier.handleIntent(error), error);
  const interrupted = intent({ transition_id: "runtime-one:3", category: "interrupted", notice_category: "info", title: "Agent interrupted", body: "Fixture agent was interrupted in Repo One." });
  assert.deepEqual(notifier.handleIntent(interrupted), interrupted);
  assert.equal(notifier.handleIntent({ ...interrupted }), null);
  const human = intent({ transition_id: "runtime-one:4", category: "needs_human", notice_category: "decision", window_id: null, title: "Needs human" });
  assert.deepEqual(notifier.handleIntent(human), human);
  assert.deepEqual(desktop, [stopped, error, interrupted, human]);
});

test("desktop-only intents never prompt or publish an in-app toast when permission is not granted", () => {
  let permission = "default";
  const desktop = [];
  const toasts = [];
  const notifier = createAgentCompletionNotifier({
    getDesktopNotificationPermission: () => permission,
    showDesktopNotification: (notice) => desktop.push(notice),
    showToast: (notice) => toasts.push(notice),
  });
  for (const value of ["default", "denied", "unsupported"]) {
    permission = value;
    assert.equal(notifier.handleIntent(intent({ transition_id: value })), null);
  }
  permission = "granted";
  assert.equal(notifier.handleIntent(intent({ transition_id: "default" })), null, "granting later does not replay a consumed intent");
  assert.deepEqual(desktop, []);
  assert.deepEqual(toasts, []);
});

test("Idle, Waiting, and malformed messages cannot become desktop intents", () => {
  const desktop = [];
  const notifier = createAgentCompletionNotifier({
    getDesktopNotificationPermission: () => "granted",
    showDesktopNotification: (notice) => desktop.push(notice),
  });
  for (const value of [null, {}, intent({ transition_id: "" }), intent({ category: "idle" }), intent({ category: "waiting" })]) {
    assert.equal(notifier.handleIntent(value), null);
  }
  assert.deepEqual(desktop, []);
});

test("desktop notification click focuses its Project, activates its window, and closes", () => {
  const actions = [];
  const notifications = [];
  class NotificationProbe {
    static permission = "granted";
    static requestPermission() { throw new Error("must never request permission"); }
    constructor(title, options) { this.title = title; this.options = options; notifications.push(this); }
    close() { actions.push("close"); }
  }
  const notifier = createAgentCompletionNotifier({
    window: { Notification: NotificationProbe, focus: () => actions.push("focus") },
    onActivate: (notice) => actions.push(notice.window_id),
  });
  notifier.handleIntent(intent());
  assert.equal(notifications.length, 1);
  assert.equal(notifications[0].title, "Agent stopped");
  assert.equal(notifications[0].options.body, "Fixture agent stopped in Repo One.");
  assert.match(notifications[0].options.tag, /runtime-one:1/);
  notifications[0].onclick();
  assert.deepEqual(actions, ["focus", "agent-1", "close"]);
});

test("unsupported OS constructor failures are logged safely once and remain deduplicated", () => {
  let attempts = 0;
  const warnings = [];
  class NotificationProbe {
    static permission = "granted";
    constructor() { attempts++; throw new Error("OS notifications unavailable: /private/payload"); }
  }
  const notifier = createAgentCompletionNotifier({ window: { Notification: NotificationProbe, console: { warn: (...args) => warnings.push(args) } } });
  assert.equal(notifier.handleIntent(intent()), null);
  assert.equal(notifier.handleIntent(intent()), null);
  assert.equal(attempts, 1);
  assert.deepEqual(warnings, [["gwt: desktop notification delivery failed"]]);
});

test("Issue #3922: projectNoticeName is a bounded project name, empty when there is none", () => {
  const { projectNoticeName } = notifications;
  assert.equal(projectNoticeName({ title: "gwt" }), "gwt");
  assert.equal(projectNoticeName({ title: "  ", project_root: "/repos/alpha/" }), "alpha");
  assert.equal(projectNoticeName({ title: "a-very-long-project-name-for-the-toast" }), "a-very-long-project-nam…");
  for (const missing of [null, undefined, {}, { title: "" }]) assert.equal(projectNoticeName(missing), "");
});

test("a desktop notification is silent exactly when the server says so", () => {
  const shown = [];
  class Probe { static permission = "granted"; constructor(title, options) { shown.push(options); } close() {} }
  const notifier = notifications.createAgentCompletionNotifier({ window: { Notification: Probe } });
  const intent = { category: "needs_human", title: "t", body: "b" };
  notifier.handleIntent({ ...intent, transition_id: "1", silent: true });
  notifier.handleIntent({ ...intent, transition_id: "2", silent: false });
  assert.deepEqual(shown.map(options => options.silent), [true, false]);
});

// Issue #8522: the Rust wire test pins this fixture to what the server sends.
const WIRE_INTENTS = JSON.parse(readFileSync(new URL("./fixtures/project-notification-intents.json", import.meta.url), "utf8"));

// The matching rule of the client shipped before Issue #8522, frozen: a page
// opened before an update keeps running it against the new server.
function previousClientAccepts(notice, seenTransitions) {
  if (!notice || typeof notice.transition_id !== "string" || !notice.transition_id.trim()
    || !["stopped", "interrupted", "error", "needs_human"].includes(notice.category)
    || seenTransitions.has(notice.transition_id)) return false;
  seenTransitions.add(notice.transition_id);
  return true;
}

test("Issue #8522: a page opened before an update still shows all four desktop notices", () => {
  const seen = new Set();
  const shown = WIRE_INTENTS.filter((notice) => previousClientAccepts(notice, seen));
  assert.deepEqual(shown.map((notice) => notice.category), ["stopped", "interrupted", "error", "needs_human"]);
});

test("Issue #8522: the current client prefers notice_category and derives it from category when absent", () => {
  const expected = ["report", "info", "info", "decision"];
  const deliver = (notices) => {
    const notifier = createAgentCompletionNotifier({
      getDesktopNotificationPermission: () => "granted", showDesktopNotification: () => {},
    });
    return notices.map((notice) => notifier.handleIntent(notice)?.notice_category);
  };
  assert.deepEqual(deliver(WIRE_INTENTS), expected);
  assert.deepEqual(deliver(WIRE_INTENTS.map(({ notice_category: _omitted, ...notice }) => notice)), expected);
  assert.deepEqual(deliver([{ ...WIRE_INTENTS[0], notice_category: "decision" }]), ["decision"]);
});
