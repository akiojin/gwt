// notification-toast-center FR-033 to FR-037: the bell of `/` and the notices
// of every project behind it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { monitorDiagnostic } from "../agent-completion-notifications.js";
import { mountHubApp } from "../hub-app.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const ALPHA = "0123456789abcdef";
const BETA = "fedcba9876543210";
// Yesterday, so that the notices are news (FR-048).
const DAY = new Date(Date.now() - 864e5).toISOString().slice(0, 10);
const at = time => `${DAY}T${time}`;
const originalWindow = globalThis.window;
test.afterEach(() => { globalThis.window = originalWindow; });

function notice(id, change = {}) {
  return { id, project_key: ALPHA, category: "info", level: "info", title: null, message: `Message ${id}`, details: null,
    had_details: false, issue_number: null, window_id: null, latest_at: at("04:00:00Z"),
    times: [at("04:00:00Z")], count: 1, unread: true, resolved: false, ...change };
}

function home() {
  const { document, window } = parseHTML(indexHtml);
  globalThis.window = window;
  const sent = [], assigned = [];
  let socket;
  class FakeSocket {
    static OPEN = 1;
    constructor() { this.readyState = 1; this.handlers = {}; socket = this; }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    send(raw) { sent.push(JSON.parse(raw)); }
  }
  const win = Object.assign(window, {
    location: { href: "http://127.0.0.1:4545/", pathname: "/", assign: url => assigned.push(url) },
    WebSocket: FakeSocket, setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
  });
  const app = mountHubApp({ window: win, document });
  socket.handlers.open();
  const deliver = event => socket.handlers.message({ data: JSON.stringify(event) });
  deliver({ kind: "hub_state", hub: { app_version: "1.0.0", recent_projects: [], projects: [
    { id: "a", project_key: ALPHA, title: "Alpha", kind: "git" }, { id: "b", project_key: BETA, title: "Beta", kind: "git" }] } });
  return {
    app, document, assigned, deliver,
    marks: () => sent.filter(({ kind }) => kind === "mark_notices"),
    bell: document.querySelector("#op-notifications-button"),
    view: () => document.querySelector("[data-hub]").dataset.hubView,
    rows: () => [...document.querySelectorAll(".notification-center__item")],
  };
}

const WHOLE = { kind: "notice_list", full: true, dropped: 0, removed: [], notices: [
  notice("wait", { category: "decision", level: "warn", title: "Waiting for input", project_key: BETA, issue_number: 19, window_id: "b::agent", latest_at: at("04:39:00Z") }),
  notice("done", { category: "report", level: "done", message: "Issue #8 finished", issue_number: 8, latest_at: at("04:36:00Z"), unread: false }),
  notice("scan", { level: "error", message: "gwt could not check the tasks. The task list may be out of date. gwt tries again by itself.", details: "offline", had_details: true, count: 3,
    times: [at("03:00:00Z"), at("03:10:00Z"), at("03:20:00Z")], latest_at: at("03:20:00Z") }),
  notice("machine", { project_key: null, message: "Host update ready", latest_at: at("03:00:00Z") }),
] };

test("the bell of Home counts every project without opening one, and a second press or Escape goes back", () => {
  const page = home();
  page.deliver(WHOLE);
  assert.equal(page.bell.getAttribute("aria-label"), "Notifications (3 unread, 1 decision, includes error notifications)");
  page.app.showView("projects");
  page.bell.click();
  assert.equal(page.view(), "notifications");
  assert.deepEqual(page.assigned, [], "no project page is opened");
  assert.equal(page.bell.getAttribute("aria-expanded"), "true");
  assert.deepEqual(page.rows().map(row => row.querySelector(".notification-center__source").textContent),
    ["Beta #19", "Alpha #8", "Alpha", "This computer"]);
  page.bell.click();
  assert.equal(page.view(), "projects");
  page.bell.click();
  page.document.dispatchEvent(Object.assign(new page.document.defaultView.Event("keydown", { bubbles: true }), { key: "Escape" }));
  assert.equal(page.view(), "projects");
});

test("what is more than three days old is not counted, and opens on request", async () => {
  const page = home();
  const ago = "2026-11-02T03:00:00Z";
  const old = notice("old", { category: "report", level: "error", title: "This task is stuck", latest_at: ago });
  const more = notices => page.deliver({ kind: "notice_list", full: false, dropped: 0, removed: [], notices });
  const button = name => page.document.querySelector(name);
  page.deliver({ ...WHOLE, notices: [old] });
  assert.equal(page.bell.dataset.unread ?? "0", "0", "the bell says nothing of it");
  page.app.showView("notifications");
  assert.equal(page.rows().length, 0);
  assert.match(button(".notification-center__empty").textContent, /Nothing new in the last 3 days/);
  assert.equal(button(".notification-center__clear").disabled, true, "nothing on the screen to clear");
  more([WHOLE.notices[0]]);
  assert.equal(page.bell.getAttribute("aria-label"), "Notifications (1 unread, 1 decision)");
  const earlier = button("[data-notices-earlier]");
  assert.equal(earlier.textContent, "Show 1 from more than 3 days ago");
  assert.equal(button('[data-category="all"] span').textContent, "2", "nothing is lost");

  // Neither button touches what a person does not see.
  button(".notification-center__mark-read").click();
  button(".notification-center__clear").click();
  assert.deepEqual(page.marks().map(({ ids, action }) => [ids, action]), [[["wait"], "read"], [["wait"], "dismiss"]]);
  earlier.click();
  await new Promise(setImmediate);
  assert.deepEqual(page.rows().map(row => /stuck/.test(row.textContent)), [false, true]);
  button(".notification-center__clear").click();
  assert.deepEqual(page.marks().at(-1).ids, ["wait", "old"]);
});

test("a question that waits and a problem that lasts stay in sight however long they take", () => {
  const page = home();
  const ago = "2026-11-02T03:00:00Z";
  const lasting = [
    notice("asks", { category: "decision", level: "warn", title: "Sign in again", latest_at: ago }),
    notice("limit", { level: "error", title: "No agent can take it", state: "no_agent", latest_at: ago }),
  ];
  page.deliver({ ...WHOLE, notices: lasting });
  page.app.showView("notifications");
  assert.equal(page.bell.getAttribute("aria-label"), "Notifications (2 unread, 1 decision, includes error notifications)");
  assert.equal(page.rows().length, 2);
  page.deliver({ ...WHOLE, notices: lasting.map(row => ({ ...row, resolved: true })) });
  assert.equal(page.rows().length, 0, "what is over ages like the rest");
});

test("only the change is applied, and a list that was never whole is not made of changes", () => {
  const page = home();
  page.deliver({ ...WHOLE, full: false });
  assert.equal(page.bell.dataset.unread ?? "0", "0");
  page.deliver(WHOLE);
  page.app.showView("notifications");
  page.deliver({ kind: "notice_list", full: false, dropped: 2, removed: ["machine"], notices: [
    { ...WHOLE.notices[2], unread: false, resolved: true }, notice("new", { latest_at: at("05:00:00Z") })] });
  assert.deepEqual(page.rows().map(row => row.querySelector(".notification-center__open").textContent.includes("Message new")), [true, false, false, false]);
  assert.equal(page.bell.getAttribute("aria-label"), "Notifications (2 unread, 1 decision)");
  assert.match(page.document.querySelector(".notification-center__dropped").textContent, /^2 older/);
});

test("reading and dismissing ask gwt, and a row opens what it names in its project", () => {
  const page = home();
  page.deliver(WHOLE);
  page.app.showView("notifications");
  const open = index => page.rows()[index].querySelector("button.notification-center__open").click();
  open(0);
  assert.deepEqual(page.marks(), [{ kind: "mark_notices", ids: ["wait"], action: "read" }]);
  assert.equal(page.rows()[0].dataset.unread, "true", "gwt's answer is what changes the row");
  open(1);
  assert.equal(page.marks().length, 1, "a read row is not read again");
  open(2);
  open(3);
  assert.deepEqual(page.assigned, [`/p/${BETA}?issue=19&window=b%3A%3Aagent`, `/p/${ALPHA}?issue=8`, `/p/${ALPHA}?view=issues`, `/p/${ALPHA}?view=updates`]);
  page.document.querySelector(".notification-center__mark-read").click();
  assert.deepEqual(page.marks().at(-1), { kind: "mark_notices", ids: ["wait", "scan", "machine"], action: "read" });
  page.document.querySelector('.notification-center__category-count[data-category="info"]').click();
  page.document.querySelector(".notification-center__clear").click();
  assert.deepEqual(page.marks().at(-1), { kind: "mark_notices", ids: ["scan", "machine"], action: "dismiss" });
});

test("the page and gwt agree on what one cause is", () => {
  const causes = JSON.parse(readFileSync(new URL("./fixtures/issue-notice-causes.json", import.meta.url), "utf8"));
  const groups = causes.same_cause.map(texts => new Set(texts.map(message => monitorDiagnostic({ message }).key)));
  assert.ok(groups.every(keys => keys.size === 1));
  assert.equal(new Set(groups.flatMap(keys => [...keys])).size, groups.length);
  for (const message of causes.continued) assert.equal(monitorDiagnostic({ message }), null);
  for (const message of causes.stopped) assert.ok(monitorDiagnostic({ message }));
  for (const [message, told] of Object.entries(causes.messages)) assert.equal(monitorDiagnostic({ message }).message, told);
  const conflicts = [7, 8].map(revision => monitorDiagnostic({ message: `Agent mirror conflict: project=0123, revision=${revision}` }));
  assert.equal(conflicts[0].key, conflicts[1].key);
  assert.equal(conflicts[0].details, "", "inner values and steps for an agent stay out");
});
