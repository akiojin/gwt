import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import * as notifications from "../agent-completion-notifications.js";

import {
  createAgentCompletionNotifier,
  createAgentAttentionToaster,
} from "../agent-completion-notifications.js";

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

// SPEC-2356 Anshin Addendum (FR-040) — in-app attention toaster.
function collectAttentionToaster() {
  const toasts = [];
  const dismissed = [];
  const toaster = createAgentAttentionToaster({
    showToast: (notice) => toasts.push(notice),
    dismissToast: id => dismissed.push(id),
    now: () => 1000,
  });
  return { toaster, toasts, dismissed };
}

test("FR-040: needs_input (waiting) fires an in-app toast even while present", () => {
  const { toaster, toasts } = collectAttentionToaster();
  const notice = toaster.handleRuntimeState({
    windowId: "w-1",
    runtimeState: "waiting",
    windowData: { title: "codex-1" },
  });
  assert.ok(notice, "waiting must produce a toast");
  assert.equal(notice.flavor, "needs_input");
  assert.equal(notice.windowId, "w-1");
  assert.match(notice.body, /codex-1/);
  assert.equal(toasts.length, 1);
});

test("AS-01: errors toast but stopped/exited/interrupted never claim completion", () => {
  const { toaster, toasts } = collectAttentionToaster();
  toaster.handleRuntimeState({ windowId: "w-err", runtimeState: "error", windowData: { title: "a" } });
  toaster.handleRuntimeState({ windowId: "w-done", runtimeState: "stopped", windowData: { title: "b" } });
  toaster.handleRuntimeState({ windowId: "w-exit", runtimeState: "exited", windowData: { title: "c" } });
  toaster.handleRuntimeState({ windowId: "w-intr", runtimeState: "interrupted", windowData: { title: "d" } });
  assert.deepEqual(
    toasts.map((t) => t.flavor),
    ["error"],
  );
});

test("FR-040: error toast includes the runtime status detail", () => {
  const { toaster, toasts } = collectAttentionToaster();
  const notice = toaster.handleRuntimeState({
    windowId: "w-err",
    runtimeState: "error",
    windowData: { title: "a" },
    statusDetail: "Stop-block hit an error",
  });
  assert.equal(notice.flavor, "error");
  assert.match(notice.body, /Stop-block hit an error/);
  assert.deepEqual(toasts, [notice]);
});

test("FR-040: running / starting / idle never toast", () => {
  const { toaster, toasts } = collectAttentionToaster();
  for (const state of ["running", "starting", "idle", "ready"]) {
    toaster.handleRuntimeState({ windowId: "w-1", runtimeState: state, windowData: {} });
  }
  assert.equal(toasts.length, 0);
});

test("FR-040: the same flavor does not re-toast across repeated frames", () => {
  const { toaster, toasts } = collectAttentionToaster();
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "waiting", windowData: {} });
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "waiting", windowData: {} });
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "waiting", windowData: {} });
  assert.equal(toasts.length, 1, "repeated waiting frames must not spam");
});

test("FR-040: leaving and re-entering an attention state toasts again", () => {
  const { toaster, toasts } = collectAttentionToaster();
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "waiting", windowData: {} });
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "running", windowData: {} });
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "waiting", windowData: {} });
  assert.equal(toasts.length, 2, "re-entry into waiting after running must toast again");
});

test("AS-01: error -> stopped clears error attention without a completion toast", () => {
  const { toaster, toasts, dismissed } = collectAttentionToaster();
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "error", windowData: {} });
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "stopped", windowData: {} });
  assert.deepEqual(toasts.map((t) => t.flavor), ["error"]);
  assert.deepEqual(dismissed, ["attention-w-1"]);
});

test("FR-040: forgetWindow clears dedupe so a fresh window toasts", () => {
  const { toaster, toasts } = collectAttentionToaster();
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "waiting", windowData: {} });
  toaster.forgetWindow("w-1");
  toaster.handleRuntimeState({ windowId: "w-1", runtimeState: "waiting", windowData: {} });
  assert.equal(toasts.length, 2);
});

test("FR-040: missing windowId yields no toast", () => {
  const { toaster, toasts } = collectAttentionToaster();
  const notice = toaster.handleRuntimeState({ windowId: "", runtimeState: "waiting" });
  assert.equal(notice, null);
  assert.equal(toasts.length, 0);
});

test("Issue #6729: status projections cannot turn persisted errors or stale launch details into attention", () => {
  const { toaster, toasts } = collectAttentionToaster();
  const input = { windowId: "foreign", runtimeState: "error", windowData: { title: "agent" } };
  toaster.handleRuntimeState({ ...input, source: "snapshot" });
  toaster.handleRuntimeState({ ...input, source: "window_state", statusDetail: "Launching..." });
  assert.deepEqual(toasts, []);
  toaster.handleRuntimeState({ ...input, source: "terminal_status", statusDetail: "Process exited with status 1" });
  assert.equal(toasts.length, 1, "a real local diagnostic must still notify, including after reconnect");
  assert.match(toasts[0].body, /Process exited with status 1/);
  assert.doesNotMatch(toasts[0].body, /Launching/);
});

test("Issue #6729: retryable failure and successful retry resolve sticky errors", () => {
  const shown = [], dismissed = [];
  const toaster = createAgentAttentionToaster({ showToast: n => shown.push(n), dismissToast: id => dismissed.push(id) });
  const input = { windowId: "retry", runtimeState: "error", statusDetail: "Launch timed out" };
  toaster.handleRuntimeState(input);
  toaster.handleRuntimeState({ ...input, retryable: true });
  assert.deepEqual(dismissed, [shown[0].id]);
  assert.equal(shown.length, 1);
  toaster.handleRuntimeState(input);
  toaster.handleRuntimeState({ ...input, runtimeState: "running" });
  assert.deepEqual(dismissed, [shown[0].id, shown[1].id]);
});

test("Issue #6729: errors share one project/Issue key across windows and recover on the successor", () => {
  const shown = [], dismissed = [];
  const toaster = createAgentAttentionToaster({ showToast: n => shown.push(n), dismissToast: id => dismissed.push(id) });
  const input = { projectKey: "project-a", windowId: "old", runtimeState: "error", windowData: { linked_issue_number: 6729 } };
  toaster.handleRuntimeState(input);
  toaster.handleRuntimeState({ ...input, windowId: "new" });
  assert.equal(shown[0].id, shown[1].id);
  assert.equal(shown[1].windowId, "new", "the toast must target the current failed window");
  toaster.forgetWindow("old");
  assert.deepEqual(dismissed, [], "removing an old window cannot dismiss the successor's error");
  toaster.handleRuntimeState({ ...input, projectKey: "project-b", windowId: "other-project" });
  toaster.handleRuntimeState({ ...input, windowId: "other-issue", windowData: { linked_issue_number: 6730 } });
  assert.equal(new Set(shown.map(n => n.id)).size, 3);
  toaster.handleRuntimeState({ ...input, windowId: "recovered", runtimeState: "starting" });
  assert.deepEqual(dismissed, [shown[0].id]);
});

test("Issue #6729: superseded windows cannot clear current errors or replay recovered errors", () => {
  const shown = [], dismissed = [];
  const toaster = createAgentAttentionToaster({ showToast: n => shown.push(n), dismissToast: id => dismissed.push(id) });
  const input = { projectKey: "project", windowId: "old", runtimeState: "error", windowData: { linked_issue_number: 6729 } };
  toaster.handleRuntimeState(input);
  toaster.handleRuntimeState({ ...input, windowId: "new" });
  toaster.handleRuntimeState({ ...input, runtimeState: "stopped" });
  toaster.handleRuntimeState({ ...input, runtimeState: "running" });
  assert.deepEqual(dismissed, [], "late old frames must leave the latest error unresolved");
  toaster.handleRuntimeState({ ...input, windowId: "recovered", runtimeState: "starting" });
  toaster.handleRuntimeState(input);
  toaster.handleRuntimeState({ ...input, windowId: "new" });
  assert.equal(shown.length, 2, "reconnect must not replay either superseded diagnostic");
  assert.deepEqual(dismissed, [shown[1].id]);
});

test("Issue #6729: reload uses known local runtime start times without hiding unknown pre-spawn failures", () => {
  for (const reverse of [false, true]) {
    const { toaster, toasts, dismissed } = collectAttentionToaster();
    const input = { projectKey: "project", windowId: "old", runtimeState: "error",
      windowData: { linked_issue_number: 6729, runtime_started_at_ms: 1000 } };
    const current = { ...input, windowId: "current", runtimeState: "running",
      windowData: { linked_issue_number: 6729, runtime_started_at_ms: 2000 } };
    const snapshot = [input, current];
    if (reverse) snapshot.reverse();
    for (const frame of snapshot) toaster.handleRuntimeState({ ...frame, source: "snapshot" });
    toaster.handleRuntimeState(input);
    assert.deepEqual(toasts, [], "older retained diagnostics must stay resolved after a full reload");
    toaster.forgetWindow("current");
    toaster.handleRuntimeState(input);
    assert.deepEqual(toasts, [], "closing the successful successor must not revive retained diagnostics");
    toaster.handleRuntimeState({ ...input, windowId: "pre-spawn", windowData: { linked_issue_number: 6729 } });
    assert.equal(toasts.length, 1, "missing start time must not be treated as older than a known runtime");
    toaster.handleRuntimeState({ ...input, windowId: "null-start",
      windowData: { linked_issue_number: 6729, runtime_started_at_ms: null } });
    toaster.handleRuntimeState({ ...current, source: "snapshot",
      windowData: { linked_issue_number: 6729, runtime_started_at_ms: 3000 } });
    assert.deepEqual(dismissed, [], "a newer known start cannot order an unknown/null failure");
  }
});


test("typed inputs retain source authority and never infer NeedsHuman from Waiting", () => {
  const {notificationForTransition} = notifications;
  assert.equal(typeof notificationForTransition, "function");
  assert.equal(notificationForTransition({source: "runtime", state: "waiting"}), null);
  assert.equal(notificationForTransition({source: "runtime", state: "needs_human"}), null);
  assert.equal(notificationForTransition({source: "monitor", state: "stopped"}), null);
  const notice = notificationForTransition({source: "monitor", state: "needs_human", issueNumber: 4665});
  assert.equal(notice.title, "Needs your attention");
  assert.match(notice.body, /#4665/);
  assert.doesNotMatch(notice.title, /complete|finish/i);
});

test("Stopped and Interrupted desktop copy stays factual without claiming work finished", () => {
  for (const state of ["stopped", "interrupted"]) {
    const notice = notifications.notificationForTransition({source: "runtime", state});
    assert.equal(notice.kind, `agent_${state}`);
    assert.equal(notice.title, `Agent ${state}`);
    assert.doesNotMatch(notice.title + notice.body, /finish|complete/i);
  }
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

test("agent notifications never use routing IDs as display names", () => {
  const notice = notifications.notificationForTransition({ source: "runtime", state: "stopped",
    windowData: { agent_id: "agent_key_123", title: "agent_key_123" },
    projectTab: { project_key: "0123456789abcdef", title: "0123456789abcdef" } });
  assert.equal(notice.body, "Agent stopped in Project.");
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
