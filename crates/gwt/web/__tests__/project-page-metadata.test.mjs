import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { createProjectPageMetadata } from "../project-page-metadata.js";
import { setPageIcon } from "../react/islands.js";

function setup(project = true, permissions = null, readImage = undefined) {
  const frames = [];
  const scheduleFrame = callback => { frames.push(callback); return () => {}; };
  const flush = () => { for (const callback of frames.splice(0)) callback(); };
  const { document, window: domWindow } = parseHTML('<html><head><title>gwt — Operator</title><link rel="icon" href="data:,"></head><body></body></html>');
  const window = {
    Event: domWindow.Event, MutationObserver: domWindow.MutationObserver,
    addEventListener: domWindow.addEventListener.bind(domWindow),
    dispatchEvent: domWindow.dispatchEvent.bind(domWindow),
    navigator: { permissions },
  };
  window.getComputedStyle = () => ({ getPropertyValue: (token) => token === "--color-state-blocked" ? "red" : "blue" });
  const sent = [];
  window.Notification = { permission: "default", requestPermission() { throw new Error("must not prompt"); } };
  document.hasFocus = () => false;
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
  return { document, window, sent, frames, flush, controller: createProjectPageMetadata({ document, window, project, scheduleFrame, readImage, send: (event) => sent.push(event),
    showIcon: (href, data) => setPageIcon(document, href, data) }) };
}
test("server aggregate renders exact project counts, unread, and semantic favicon state", () => {
  const { document, sent, controller, frames, flush } = setup();
  controller.setProjectName("Repo A");
  const before = document.title;
  document.hasFocus = () => true;
  controller.resetConnection();
  controller.update({ running_count: 1, block_count: 0, error_count: 0, unread: true, revision: 4 });
  controller.update({ running_count: 2, block_count: 1, error_count: 1, unread: true, revision: 5 });
  assert.equal(document.title, before, "aggregate rendering waits for the shared frame");
  assert.equal(frames.length, 1, "a burst reserves only one frame");
  assert.deepEqual(sent.map(event => event.kind), ["project_client_attention", "project_aggregate_ack", "project_aggregate_ack"]);
  assert.equal(sent.at(-1).revision, 5, "ACK reads the latest model before rendering");
  const icon = document.querySelector('link[rel="icon"]');
  assert.equal(icon.dataset.state, "idle", "favicon also waits for the shared frame");
  flush();
  assert.equal(document.title, "● Repo A — 2 running · 1 needs you — gwt");
  assert.equal(icon.dataset.state, "error");
  assert.equal(icon.dataset.unread, "true");
  assert.match(decodeURIComponent(icon.href), /red/);
  controller.update({ running_count: 0, block_count: 1, error_count: 0, unread: false, revision: 6 });
  flush();
  assert.equal(document.title, "Repo A — 0 running · 1 needs you — gwt");
  assert.equal(icon.dataset.state, "blocked");
  controller.update({ running_count: 1, block_count: 0, unread: false, revision: 7 });
  flush();
  assert.equal(icon.dataset.state, "running");
  controller.update({ running_count: 0, block_count: 0, unread: false, revision: 8 });
  flush();
  assert.equal(icon.dataset.state, "idle");
});
test("the tab counts what the navigation counts once its list has arrived", () => {
  const { document, controller, flush } = setup();
  controller.setProjectName("Repo A");
  // Two agents wait for a limit, and one was stopped by the person.
  controller.update({ running_count: 0, block_count: 3, waiting_count: 2, error_count: 0, unread: false, revision: 1 });
  flush();
  controller.applyTasks({ running: 1, waiting: 0, error: 0, paused: 2, stopped: 1, idle: 0 });
  assert.equal(document.title, "Repo A — 1 running · 0 need you — gwt");
  assert.equal(document.querySelector('link[rel="icon"]').dataset.state, "running");
  assert.deepEqual([controller.summary.read().block, controller.summary.read().error], [0, 0]);
  controller.applyTasks({ running: 1, waiting: 1, error: 1, paused: 0, stopped: 0, idle: 0 });
  assert.equal(document.title, "Repo A — 1 running · 1 needs you — gwt");
  assert.equal(document.querySelector('link[rel="icon"]').dataset.state, "error");
  controller.update({ running_count: 5, block_count: 5, error_count: 0, unread: false, revision: 2 });
  flush();
  assert.equal(document.title, "Repo A — 1 running · 1 needs you — gwt", "the agents are not counted a second way");
});
test("an unread mark that is gone before the next frame never stays in the title", () => {
  const { document, controller, flush } = setup();
  controller.setProjectName("Repo A");
  controller.applyTasks({ running: 0, waiting: 0, error: 0, idle: 0 });
  controller.update({ running_count: 0, block_count: 0, error_count: 0, unread: false, revision: 1 });
  flush();
  controller.applyTasks({ running: 1, waiting: 0, error: 0, idle: 0 });
  controller.update({ running_count: 0, block_count: 0, error_count: 0, unread: true, revision: 2 });
  controller.applyTasks({ running: 0, waiting: 0, error: 0, idle: 0 });
  controller.update({ running_count: 0, block_count: 0, error_count: 0, unread: false, revision: 3 });
  flush();
  assert.equal(document.title, "Repo A — 0 running · 0 need you — gwt");
});
test("a PM that stopped with an error marks the tab, and is no task with an error", () => {
  const { document, controller } = setup();
  controller.setProjectName("Repo A");
  controller.applyTasks({ running: 1, waiting: 0, error: 0, idle: 0, trouble: true });
  assert.equal(document.querySelector('link[rel="icon"]').dataset.state, "error");
  assert.equal(controller.summary.read().error, 0);
  controller.applyTasks({ running: 1, waiting: 0, error: 0, idle: 0, trouble: false });
  assert.equal(document.querySelector('link[rel="icon"]').dataset.state, "running");
});
test("Hub metadata remains fixed despite aggregate and name input", () => {
  const { document, sent, controller } = setup(false);
  controller.setProjectName("Repo A");
  controller.update({ running_count: 7, unread: true });
  controller.reportAttention();
  assert.equal(document.title, "gwt — Home");
  assert.deepEqual(sent, []);
  assert.equal(document.querySelector('link[rel="icon"]').getAttribute("href"), "data:,");
});
test("unchanged metadata skips frames while acknowledgements and shared counts advance", () => {
  const { document, sent, frames, flush, controller } = setup();
  document.hasFocus = () => true;
  const aggregate = { running_count: 2, block_count: 1, error_count: 1, unread: true };
  controller.update({ ...aggregate, revision: 1 });
  flush();
  for (const revision of [2, 3]) {
    controller.update({ ...aggregate, idle_count: revision, error_count: revision, revision });
  }
  assert.equal(frames.length, 0, "revision, idle and positive error counts do not change metadata");
  assert.deepEqual(sent.map(event => event.revision), [1, 2, 3], "every accepted unread revision is acknowledged synchronously");
  const { running, block, idle, error } = controller.summary.read();
  assert.deepEqual({ running, block, idle, error }, { running: 2, block: 1, idle: 3, error: 3 });
  controller.update({ ...aggregate, error_count: 0, revision: 4 });
  assert.equal(frames.length, 1, "clearing errors changes the semantic favicon");
  flush();
  assert.equal(document.querySelector('link[rel="icon"]').dataset.state, "blocked");
  controller.update({ ...aggregate, error_count: 0, unread: false, revision: 5 });
  flush();
  assert.equal(document.title, "Project — 2 running · 1 needs you — gwt");
});
test("metadata uses Operator tokens without literal palette colors", () => {
  const source = readFileSync(new URL("../project-page-metadata.js", import.meta.url), "utf8");
  assert.doesNotMatch(source, /#[0-9a-f]{3,8}\b|rgba?\(/i);
  assert.match(source, /--color-state-active/);
});

test("only visible focused clients acknowledge server unread, never clear it locally", () => {
  const { document, window, sent, controller, flush } = setup();
  controller.update({ running_count: 2, unread: true, revision: 9 });
  flush();
  assert.deepEqual(sent, []);
  document.hasFocus = () => true;
  window.dispatchEvent(new window.Event("focus"));
  const acknowledgements = () => sent.filter((event) => event.kind === "project_aggregate_ack");
  assert.deepEqual(acknowledgements(), [{ kind: "project_aggregate_ack", revision: 9, visible: true, focused: true }]);
  assert.match(document.title, /^●/);
  controller.update({ running_count: 2, unread: false, revision: 10 });
  flush();
  assert.equal(acknowledgements().length, 1, "server acknowledgement must not cause a feedback loop");
  assert.doesNotMatch(document.title, /^●/);
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
  controller.update({ unread: true, revision: 11 });
  assert.equal(acknowledgements().length, 1);
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
  document.dispatchEvent(new window.Event("visibilitychange"));
  assert.equal(acknowledgements().at(-1).revision, 11);
});
test("old aggregate cannot overwrite newer metadata", () => {
  const { document, controller, flush } = setup();
  controller.update({ running_count: 2, unread: false, revision: 5 });
  controller.update({ running_count: 99, unread: true, revision: 4 });
  flush();
  assert.equal(document.title, "Project — 2 running · 0 need you — gwt");
  controller.resetConnection();
  controller.update({ running_count: 1, revision: 1 });
  flush();
  assert.equal(document.title, "Project — 1 running · 0 need you — gwt");
});
test("metadata owns the received snapshot across theme, name, and attention updates", () => {
  const { document, window, sent, controller, flush } = setup();
  const aggregate = { running_count: 2, block_count: 1, error_count: 1, unread: true, revision: 5 };
  controller.update(aggregate);
  Object.assign(aggregate, { running_count: 99, error_count: 0, unread: false, revision: 99 });
  controller.setProjectName("Repo A");
  document.hasFocus = () => true;
  window.dispatchEvent(new window.Event("focus"));
  assert.equal(document.title, "● Repo A — 2 running · 1 needs you — gwt");
  const icon = document.querySelector('link[rel="icon"]');
  assert.equal(icon.dataset.state, "error");
  assert.equal(icon.dataset.unread, "true");
  const acknowledgements = () => sent.filter(event => event.kind === "project_aggregate_ack");
  assert.equal(acknowledgements().at(-1).revision, 5);
  controller.resetConnection();
  window.dispatchEvent(new window.Event("focus"));
  assert.equal(acknowledgements().length, 1, "reconnect must not acknowledge an old connection's snapshot");
  controller.update({ running_count: 1, unread: false, revision: 1 });
  flush();
  assert.equal(document.title, "Repo A — 1 running · 0 need you — gwt");
  assert.equal(icon.dataset.state, "running");
});
test("unavailable favicon style API does not prevent title updates or acknowledgement", () => {
  const { document, window, sent, controller, flush } = setup();
  window.getComputedStyle = () => { throw new Error("unavailable"); };
  document.hasFocus = () => true;
  assert.doesNotThrow(() => controller.update({ running_count: 3, unread: true, revision: 9 }));
  assert.doesNotThrow(flush);
  assert.equal(document.title, "● Project — 3 running · 0 need you — gwt");
  assert.equal(sent.at(-1).revision, 9);
});


test("attention reporting is independent of unread and tracks focus, blur, visibility, and reconnect", () => {
  const { document, window, sent, controller } = setup();
  controller.reportAttention();
  assert.deepEqual(sent.at(-1), { kind: "project_client_attention", visible: true, focused: false, notification_permission: "default" });
  document.hasFocus = () => true;
  window.Notification.permission = "granted";
  window.dispatchEvent(new window.Event("focus"));
  assert.deepEqual(sent.at(-1), { kind: "project_client_attention", visible: true, focused: true, notification_permission: "granted" });
  document.hasFocus = () => false;
  window.dispatchEvent(new window.Event("blur"));
  assert.equal(sent.at(-1).focused, false);
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
  document.dispatchEvent(new window.Event("visibilitychange"));
  assert.equal(sent.at(-1).visible, false);
  window.Notification = undefined;
  controller.resetConnection();
  controller.reportAttention();
  assert.equal(sent.at(-1).notification_permission, "unsupported");
  assert.equal(sent.length, 5);
  assert.ok(sent.every((event) => event.kind === "project_client_attention"));
});

test("browser permission changes report current grant without requesting permission", async () => {
  const status = new EventTarget();
  const queries = [];
  const { window, sent } = setup(true, { query: async (descriptor) => { queries.push(descriptor); return status; } });
  await Promise.resolve();
  assert.deepEqual(queries, [{ name: "notifications" }]);
  window.Notification.permission = "denied";
  status.dispatchEvent(new Event("change"));
  assert.equal(sent.at(-1).notification_permission, "denied");
});


test("first aggregate after reconnect resyncs capability once after Project materialization", () => {
  const { sent, controller } = setup();
  controller.resetConnection();
  controller.reportAttention(); // Socket-open report can arrive before a Recent Project exists.
  assert.equal(sent.length, 1);
  controller.update({ unread: false, revision: 7 });
  assert.equal(sent.length, 2, "first accepted aggregate must repeat the capability report");
  assert.deepEqual(sent[1], sent[0]);
  controller.update({ unread: false, revision: 7 });
  controller.update({ unread: false, revision: 8 });
  assert.equal(sent.length, 2, "later aggregates must not reorder recipient election");
  controller.resetConnection();
  controller.reportAttention();
  controller.update({ unread: false, revision: 1 });
  assert.equal(sent.length, 4, "each fresh connection gets one materialization resync");
});
test("SPEC #5016 AC-HS1: one derived operator summary owns every count and reason the surfaces read", () => {
  const { controller, flush } = setup();
  controller.update({ running_count: 2, block_count: 1, idle_count: 0, error_count: 0, unread: false, revision: 1 });
  controller.applyMonitor({ status: { enabled: true, state: "active", needs_human_count: 2, total_candidates: 40 },
    counts: { queue: 3, active: 1, maxActive: 2 },
    decisionAttention: { count: 4, summary: "Awaiting attention 4 | Needs human 2" },
    humanAttention: { count: 9, summary: "Needs human 9", byIssue: {} } });
  controller.applyStuck("Ship change: Await token");
  flush();
  const summary = controller.summary.read();
  assert.deepEqual(summary, {
    running: 2, block: 1, waiting: 0, stopped: 1, idle: 0, error: 0, queued: 3, active: 1, maxActive: 2,
    autoRun: { enabled: true, state: "active", quota_hold: null, last_error: null, needs_human_count: 2 },
    awaitingDecision: { count: 4, summary: "Awaiting attention 4 | Needs human 2" },
    stuck: "Ship change: Await token",
  }, "component values (humanAttention, unrelated status fields) are not copied beside the combined value");
  assert.ok(Object.isFrozen(summary) && Object.isFrozen(summary.awaitingDecision) && Object.isFrozen(summary.autoRun));
  controller.applyMonitor({ status: { enabled: true, state: "active", needs_human_count: 2, total_candidates: 41 },
    counts: { queue: 3, active: 1, maxActive: 2 },
    decisionAttention: { count: 4, summary: "Awaiting attention 4 | Needs human 2" } });
  assert.equal(controller.summary.read(), summary, "inputs outside the derived values keep the same snapshot");
  controller.applyMonitor(null);
  controller.applyStuck(undefined);
  const unknown = controller.summary.read();
  assert.deepEqual([unknown.queued, unknown.active, unknown.maxActive, unknown.awaitingDecision.count, unknown.stuck],
    [0, 0, 1, null, ""], "an unobserved monitor is unknown attention, never zero");
});

// project-per-browser-tab FR-046 (3).
test("a chosen image becomes the browser tab's icon, with the state as a dot", async () => {
  const asked = [];
  const { document, controller, flush } = setup(true, null, async address => {
    asked.push(address);
    if (address === "gone") throw new Error("offline");
    return `data:image/png;base64,${address}`;
  });
  const icon = () => decodeURIComponent(document.querySelector('link[rel="icon"]').href);
  controller.setProjectName("Repo A");
  controller.update({ running_count: 0, block_count: 1, error_count: 1, unread: true, revision: 1 });
  flush();
  const plain = icon();
  await controller.setPicture("one");
  assert.match(icon(), /<image [^>]*href="data:image\/png;base64,one"\/><circle [^>]*fill="red"/);
  assert.equal((icon().match(/<circle/g) || []).length, 2, "the state and what is unread");
  const slow = controller.setPicture("two");
  await controller.setPicture("gone");
  await slow;
  assert.equal(icon(), plain, "without its image it is the state alone, whatever arrives late");
  await controller.setPicture("one");
  await controller.setPicture(null);
  assert.equal(icon(), plain);
  assert.deepEqual(asked, ["one", "two", "gone", "one"]);
});

test("a project that was left never writes the title or the icon again", async () => {
  const { document, window: dom } = parseHTML('<html><head><title>gwt</title><link rel="icon" href="data:,"></head><body></body></html>');
  // linkedom's own window does not know the `signal` of a listener.
  const window = Object.assign(new EventTarget(), { MutationObserver: dom.MutationObserver, navigator: {},
    getComputedStyle: () => ({ getPropertyValue: () => "blue" }), Notification: { permission: "default" } });
  document.hasFocus = () => false;
  const page = new AbortController(), frames = [], sent = [];
  const metadata = createProjectPageMetadata({ document, window, project: true, signal: page.signal,
    scheduleFrame: callback => { frames.push(callback); return () => {}; },
    send: message => sent.push(message), showIcon: (href, data) => setPageIcon(document, href, data) });
  metadata.setProjectName("Repo A");
  metadata.resetConnection();
  metadata.update({ running_count: 1, block_count: 0, error_count: 0, unread: false, revision: 1 });
  page.abort();
  document.title = "Repo B";
  const icon = document.querySelector('link[rel="icon"]').outerHTML;
  for (const draw of frames.splice(0)) draw();
  metadata.setProjectName("Repo A");
  for (const draw of frames.splice(0)) draw();
  const reported = sent.length;
  assert.ok(reported > 0);
  window.dispatchEvent(new Event("focus"));
  document.documentElement.dataset.theme = "light";
  await new Promise(resolve => setImmediate(resolve));
  for (const draw of frames.splice(0)) draw();
  assert.equal(document.title, "Repo B");
  assert.equal(document.querySelector('link[rel="icon"]').outerHTML, icon);
  assert.equal(sent.length, reported);
});
