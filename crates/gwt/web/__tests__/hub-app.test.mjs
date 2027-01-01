// Issue #4538 AC-3: the picker at `/` — Open Folder, Clone, Recent, and open
// Projects — with path-free, new-tab Project links. Since Issue #7639 it is
// the Projects view of that page; Home (home-conversation.test.mjs) is the
// other view.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { mountHubApp } from "../hub-app.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const projectA = { id: "tab-a", project_key: "0123456789abcdef", title: "Alpha", kind: "git" };
const projectB = { id: "tab-b", project_key: "fedcba9876543210", title: "Beta", kind: "git" };

const originalWindow = globalThis.window;
test.afterEach(() => { globalThis.window = originalWindow; });

function fixture(action = "", storage = {}) {
  const { document, window } = parseHTML(indexHtml);
  globalThis.window = window;
  const sockets = [];
  class FakeSocket {
    static OPEN = 1;
    constructor(url) {
      this.url = url;
      this.readyState = 0;
      this.handlers = {};
      this.sent = [];
      // What the list of projects reads when it shows; its own test covers it.
      this.todays = [];
      sockets.push(this);
    }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    // Home's periodic decisions read is covered by home-conversation.test.mjs,
    // the setup's read by first-run-setup.test.mjs, and what the page asks
    // of this computer when it connects by the registration notice below.
    send(raw) {
      const message = JSON.parse(raw);
      if (message.kind === "get_machine_settings" && this.opening && !this.asked) { this.asked = true; return; }
      if (message.kind === "load_today") { this.todays.push(message); return; }
      if (!["load_home_conversation", "get_first_run_setup"].includes(message.kind)) this.sent.push(message);
    }
    open() { this.readyState = 1; this.opening = true; this.handlers.open(); this.opening = false; }
    deliver(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const timers = [];
  const assigned = [];
  const replaced = [];
  const win = Object.assign(window, {
    location: { href: `http://127.0.0.1:4545/${action}`, pathname: "/", assign: url => assigned.push(url), replace: url => replaced.push(url) },
    localStorage: { getItem: key => storage[key] ?? null, setItem: (key, value) => { storage[key] = value; } },
    WebSocket: FakeSocket,
    setTimeout: (callback) => { timers.push(callback); return timers.length; },
    clearTimeout() {},
    setInterval: () => 1,
    clearInterval() {},
  });
  const app = mountHubApp({ window: win, document });
  return { app, document, sockets, timers, assigned, replaced };
}

function hubState(projects, recent = []) {
  return { kind: "hub_state", hub: { app_version: "9.9.9", projects, recent_projects: recent } };
}

const settle = async () => { for (let turn = 0; turn < 20; turn += 1) await new Promise(resolve => setImmediate(resolve)); };

test("the page at / never carries the Project workspace, and its Projects view is the picker", () => {
  const { app, document, sockets } = fixture();
  assert.equal(document.title, "gwt — Home");
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "home");
  assert.equal(document.querySelector("[data-hub-projects]").hidden, true, "the picker is not part of Home");
  app.showView("projects");
  assert.equal(document.querySelector("[data-hub-projects]").hidden, false);
  assert.equal(document.querySelector(".gwt-home").closest("[data-hub] > *").hidden, true);
  for (const selector of ["#app", "#project-tabs", ".project-tab", "#workspace", "#project-switcher-button"]) {
    assert.equal(document.querySelector(selector), null, `${selector} must not exist on the Hub`);
  }
  assert.ok(document.querySelector('[data-hub-action="open-project"]'));
  assert.ok(document.querySelector('[data-hub-list="open"]'));
  assert.ok(document.querySelector('[data-hub-list="recent"]'));
  assert.equal(sockets.length, 1);
  assert.equal(new URL(sockets[0].url).search, "", "the Hub connects unscoped");
  sockets[0].open();
  assert.deepEqual(sockets[0].sent, [{ kind: "frontend_ready" }]);
});

test("open and recent Projects are path-free links that open in this tab", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA], [
    { path: "/Users/me/work/beta", title: "Beta", kind: "git", project_key: projectB.project_key },
    { path: "/Users/me/work/gamma", title: "Gamma", kind: "git", project_key: null },
  ]));
  const links = [...document.querySelectorAll(".gwt-hub a")];
  assert.deepEqual(links.map((link) => link.getAttribute("href")), [
    "/p/0123456789abcdef",
    "/p/0123456789abcdef?view=issues",
    "/p/0123456789abcdef?view=project-settings",
    "/p/fedcba9876543210",
  ]);
  // project-per-browser-tab FR-005: a project opens in this browser tab.
  for (const link of links) assert.equal(link.getAttribute("target"), null);
  assert.doesNotMatch(document.body.innerHTML, /\/Users\/me/, "no filesystem path reaches the Hub DOM");
  const pending = document.querySelector('[data-hub-list="recent"] .is-pending');
  assert.equal(pending.textContent, "Gamma");
  assert.equal(pending.getAttribute("href"), null, "an unresolved Recent entry is not a link");
});

// project-list-screen FR-014.
test("a closed project says when it was opened last, and that its folder is gone", async () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  const closed = more => sockets[0].deliver(hubState([projectA], [{ path: "/Users/me/work/beta", title: "Beta", kind: "git", project_key: projectB.project_key, ...more }]));
  const row = () => document.querySelector(`[data-hub-list="recent"] [data-project-row="${projectB.project_key}"]`);
  closed({ opened_at: "2026-12-20T01:00:00Z" });
  assert.match(row().textContent, /Last opened Dec 20/);
  assert.ok(!row().querySelector("[data-find-folder]"));
  closed({ folder_gone: true });
  assert.match(row().textContent, /moved, renamed or deleted/);
  row().querySelector("[data-find-folder]").click();
  await settle();
  assert.equal(chosen(document), "folder");
});

// project-list-screen FR-018.
test("a closed project leaves the list, says so in its place, and comes back with Undo", async () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  const beta = { path: "/Users/me/work/beta", title: "Beta", kind: "git", project_key: projectB.project_key };
  const old = { path: "/Users/me/work/old", title: "Old", kind: "git", project_key: "00000000000000aa" };
  sockets[0].deliver(hubState([projectA], [{ ...projectA, path: "/a" }, beta, old]));
  const lines = () => [...document.querySelectorAll('[data-hub-list="recent"] > li')].map(line => line.textContent);
  const press = name => document.querySelector(`[data-hub-list="recent"] ${name}`).click();
  sockets[0].sent.length = 0;
  press(`[data-project-row="${old.project_key}"] [data-take-off-list]`);
  await settle();
  assert.deepEqual(sockets[0].sent, [{ kind: "set_closed_project_listed", project_key: old.project_key, listed: false }]);
  assert.match(lines()[1], /^Old/, "it stays until gwt says that it left");
  sockets[0].deliver(hubState([projectA], [beta]));
  await settle();
  assert.equal(lines().length, 2);
  assert.match(lines()[1], /^Old is off this list\. Its files and records stay\./);
  press("[data-put-back]");
  assert.deepEqual(sockets[0].sent.at(-1), { kind: "set_closed_project_listed", project_key: old.project_key, listed: true });
  sockets[0].deliver(hubState([projectA], [beta, old]));
  await settle();
  assert.match(lines()[1], /^OldTake off the list/);

  // The last one, and another screen: nothing is left to say.
  press(`[data-project-row="${beta.project_key}"] [data-take-off-list]`);
  sockets[0].deliver(hubState([projectA], []));
  await settle();
  const section = document.querySelector('[data-hub-list="recent"]').closest("section");
  assert.equal(section.hidden, false, "the way back is in the list");
  app.showView("home");
  app.showView("projects");
  sockets[0].deliver(hubState([projectA], []));
  await settle();
  assert.equal(section.hidden, true);
});

test("Projects are found by name, and closed ones by their path without showing it", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  const many = Array.from({ length: 20 }, (_, index) => ({
    id: `tab-${index}`, project_key: index.toString(16).padStart(16, "0"), title: `Project ${index + 1}`, kind: "git",
    path: `/Users/me/work/${index === 6 ? "shop" : "other"}`,
  }));
  sockets[0].deliver(hubState(many, [{ path: "/Users/me/keiba", title: "KeibaDB", kind: "git", project_key: projectB.project_key }]));
  const open = () => [...document.querySelectorAll('[data-hub-list="open"] a.gwt-hub__project')].map(link => link.textContent);
  assert.equal(open().length, 20);
  const search = document.querySelector("[data-hub-search]");
  assert.equal(search.hidden, false, "many projects bring the search");
  search.value = "project 2";
  search.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  assert.deepEqual(open(), ["Project 2", "Project 20"]);
  assert.equal(document.querySelector('[data-hub-list="recent"]').textContent, "No project matches.");
  search.value = "keiba";
  search.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  assert.deepEqual(open(), []);
  assert.equal(document.querySelector('[data-hub-list="recent"] a').textContent, "KeibaDB");
  search.value = "me/kei";
  search.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  assert.equal(document.querySelector('[data-hub-list="recent"] a').textContent, "KeibaDB");
  search.value = "work/shop";
  search.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  assert.deepEqual(open(), ["Project 7"], "an open project is found by its place too");
  assert.doesNotMatch(document.body.innerHTML, /\/Users\/me/);
});

test("an address opens the view it names", () => {
  for (const [search, view] of [["?action=clone", "open"], ["?action=open-folder", "open"], ["?view=projects", "projects"]]) {
    assert.equal(fixture(search).document.querySelector("[data-hub]").dataset.hubView, view, search);
  }
  assert.equal(fixture("?view=unknown").document.querySelector("[data-hub]").dataset.hubView, "home");
});

test("a screen that needs a project says so when none is open", () => {
  const { app, document, sockets, assigned } = fixture();
  const said = () => document.querySelector("[data-hub-needs-project]");
  sockets[0].open();
  sockets[0].deliver(hubState([], []));
  assert.equal(said().hidden, true);
  app.runCommand("open-logs");
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "projects");
  assert.match(said().textContent, /^Open a project first\. This screen belongs to a project/);
  app.showView("home");
  assert.equal(said().hidden, true, "it goes with the screen it was said on");
  app.runCommand("open-logs");
  sockets[0].deliver(hubState([projectA]));
  assert.equal(said().hidden, true);
  app.openSettings();
  assert.deepEqual(assigned, [`/p/${projectA.project_key}?view=settings`]);
});


// notification-toast-center FR-040: the cards on the page at `/`.
test("a question and finished work show in the corner of Home too, but not over the list", async () => {
  const { app, document, sockets, assigned } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  const notice = (id, more) => ({ id, project_key: projectA.project_key, level: "info", category: "decision", title: "Which color?", message: "Blue or green", window_id: null, issue_number: 7,
    count: 1, times: ["2026-12-26T01:00:00Z"], latest_at: "2026-12-26T01:00:00Z", details: null, had_details: false, unread: true, resolved: false, ...more });
  const cards = () => [...document.querySelectorAll(".toast-alerts__item")];
  sockets[0].deliver({ kind: "notice_list", full: true, notices: [notice("n-0")] });
  await settle();
  assert.equal(cards().length, 0, "what was there before is not news");
  sockets[0].deliver({ kind: "notice_list", notices: [notice("n-1")] });
  await settle();
  assert.equal(cards().length, 1);
  assert.match(cards()[0].textContent, /Which color\?/);
  assert.match(cards()[0].textContent, /#7/);
  cards()[0].click();
  await settle();
  assert.deepEqual(sockets[0].sent.filter(({ kind }) => kind === "mark_notices"), [{ kind: "mark_notices", ids: ["n-1"], action: "read" }]);
  assert.match(assigned[0], /^\/p\//);
  app.showView("notifications");
  const before = cards().length;
  sockets[0].deliver({ kind: "notice_list", notices: [notice("n-2")] });
  await settle();
  assert.equal(cards().length, before, "the list has it already");
});

// project-list-screen FR-011.
test("gwt's settings, its updates and a report about it open with no project", async () => {
  const { app, document, sockets, assigned } = fixture();
  const entry = id => document.querySelector(`[data-destination="${id}"]`);
  const view = () => document.querySelector("[data-hub]").dataset.hubView;
  const sent = kind => sockets[0].sent.filter(message => message.kind === kind);
  sockets[0].open();
  sockets[0].deliver(hubState([], []));
  for (const id of ["settings", "updates", "bug"]) assert.equal(entry(id).hasAttribute("aria-disabled"), false, id);
  entry("settings").click();
  await settle();
  assert.equal(view(), "settings");
  const settings = document.querySelector(".settings-root");
  assert.match(settings.querySelector("h2").textContent, /gwt settings/);
  assert.deepEqual([...settings.querySelectorAll("[data-settings-tab]")].map(tab => tab.dataset.settingsTab),
    ["general", "pm", "work", "environment", "board", "metrics", "system"], "nothing of a project");
  sockets[0].deliver({ kind: "machine_settings", open_screen: "home", settings_directory: "/home/me/.gwt", worktree_cleanup: "off" });
  await settle();
  assert.match(settings.textContent, /\/home\/me\/\.gwt/);
  settings.querySelector('[data-settings-tab="pm"]').click();
  await settle();
  const asked = sent("load_pm_overview").at(-1);
  sockets[0].deliver({ kind: "pm_overview", request_id: asked.request_id, overall_on: true, overall: { project_key: "o", name: "Overall PM", state: "running" }, projects: [] });
  await settle();
  assert.ok(settings.querySelector('[data-pm-row="overall"]'), JSON.stringify(sockets[0].sent.map(({ kind }) => kind)));
  settings.querySelector('[data-settings-tab="environment"]').click();
  await settle();
  assert.match(settings.querySelector('[data-settings-panel="environment"]').textContent, /Open a project to see and change the sets/);

  sockets[0].deliver({ kind: "update_state", state: "available", latest: "9.10.0", asset_url: "x" });
  entry("updates").click();
  await settle();
  assert.equal(view(), "updates");
  assert.equal(document.querySelector(".settings-root"), null);
  const [notes] = sent("open_release_notes");
  sockets[0].deliver({ kind: "release_notes_payload", id: notes.id, current_version: "9.9.9", entries: [{ version: "9.9.9", date: "2026-12-26", sections: [{ title: "Fixes", body_tree: [] }] }] });
  await settle();
  assert.match(document.querySelector("[data-updates-status]").textContent, /9\.10\.0/);
  assert.equal(document.querySelector("#update-cta"), null, "the navigation marks it; no second notice");

  entry("bug").click();
  await settle();
  assert.equal(view(), "updates", "the sheet opens over the screen");
  assert.equal(sent("bug_report")[0].action, "open");
  assert.ok(document.body.querySelector("[data-bug-send]"), "the sheet is on the page");
  assert.deepEqual(assigned, []);
});

// tools-and-accounts FR-054.
test("Home has Custom Agents under its tools, and asks before one is deleted", async () => {
  const { document, sockets, timers } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([], []));
  document.querySelector('[data-destination="environments"]').click();
  await settle();
  const screen = () => document.querySelector(".exec-env");
  // The screen draws on the next frame; here that is one of the timers.
  const draw = async () => { for (let turn = 0; turn < 3; turn += 1) { for (const run of timers.splice(0)) run(); await settle(); } };
  const press = async name => { await draw(); document.querySelector(name).click(); await draw(); };
  await press('[data-tool-section="tools"]');
  await press('[aria-label="Open Custom Agents"]');
  assert.ok(sockets[0].sent.some(({ kind }) => kind === "list_custom_agents"));
  sockets[0].deliver({ kind: "custom_agent_list", agents: [{ id: "fixture-cli", display_name: "Fixture CLI", command: "fixture", env: {} }] });
  sockets[0].deliver({ kind: "agent_backend_error", message: "Backend unavailable" });
  await press('[aria-label="Delete agent"]');
  assert.match(screen().textContent, /Backend unavailable.*Fixture CLI/);
  const deletes = () => sockets[0].sent.filter(({ kind }) => kind === "delete_custom_agent");
  assert.deepEqual(deletes(), []);
  await press('[role="alertdialog"] [data-confirm="yes"]');
  assert.deepEqual(deletes(), [{ kind: "delete_custom_agent", agent_id: "fixture-cli" }]);
});

test("empty catalog states are explicit", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([], []));
  assert.equal(document.querySelector('[data-hub-list="open"]').textContent, "No open projects");
  assert.equal(document.querySelector('[data-hub-list="recent"]').closest("section").hidden, true, "an empty list of closed projects is not worth a heading");
  // project-list-screen FR-013: the first time, the page says what opening does.
  const view = document.querySelector("[data-hub-projects]");
  assert.equal(view.hasAttribute("data-first"), true);
  assert.match(view.querySelector("[data-hub-about]").textContent, /its own Project Manager reads its tasks/);
  const button = view.querySelector('[data-hub-action="open-project"]');
  sockets[0].deliver(hubState([projectA]));
  assert.equal(view.hasAttribute("data-first"), false);
  assert.equal(view.querySelector("[data-hub-about]"), null);
  assert.ok(view.querySelector('[data-hub-action="open-project"]') === button, "the button keeps its focus");
});

// project-list-screen FR-012: the same mark and the same trouble as in the
// navigation, read from the same list.
test("a project row has the project's mark, its errors and a PM that stopped", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  sockets[0].deliver(hubState([projectA, projectB]));
  const row = key => document.querySelector(`[data-project-row="${key}"]`);
  const facts = key => [...row(key).querySelectorAll("[data-fact]")].map(node => [node.dataset.fact, node.textContent]);
  assert.equal(row(projectA.project_key).querySelector(".side-row__icon"), null, "no mark before the list has arrived");
  const task = (id, state) => ({ id, project_key: projectA.project_key, issue_number: null, title: id, state, started_at_ms: null, window_id: null });
  const side = (error, pm_error) => ({ kind: "side_list", full: true, removed: [], tasks: error ? [task("a", "error"), task("b", "error"), task("c", "running")] : [],
    projects: [{ project_key: projectA.project_key, title: "Alpha", running: 1, error }, { project_key: projectB.project_key, title: "Beta", running: 0, pm_error }] });
  sockets[0].deliver(side(true, true));
  assert.equal(row(projectA.project_key).querySelector(".side-row__icon").textContent, "A");
  assert.equal(row(projectA.project_key).querySelector(".task-mark").dataset.state, "error");
  assert.deepEqual(facts(projectA.project_key), [["error", "2 errors"]]);
  assert.deepEqual(facts(projectB.project_key), [["trouble", "The PM stopped with an error"]]);
  sockets[0].deliver(side(false, false));
  assert.deepEqual([facts(projectA.project_key), facts(projectB.project_key)], [[], []]);
});

// Issue #8079 AC-1: the list is the page, and the search only appears once there
// are many projects. The one way to add a project stands beside it, above the
// lists (project-list-screen FR-013).
test("Issue #8079: Projects is a name-and-open list with one way in above it and a search only for many projects", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  sockets[0].deliver(hubState([projectA], [{ path: "/Users/me/beta", title: "Beta", kind: "git", project_key: projectB.project_key }]));
  const view = document.querySelector("[data-hub-projects]");
  assert.equal(view.querySelector("[data-hub-search]").hidden, true, "a short list has no search");
  const add = view.querySelector("[data-hub-add]");
  assert.ok(add, "one add group");
  assert.deepEqual([...add.querySelectorAll("button")].map(control => control.textContent), ["Open a project…"], "one way in");
  const order = [...view.children].map(child => child.dataset.hubList ?? child.querySelector("[data-hub-list]")?.dataset.hubList ?? (child.hasAttribute("data-hub-add") ? "add" : child.tagName.toLowerCase()));
  assert.ok(order.indexOf("add") < order.indexOf("open") && order.indexOf("open") < order.indexOf("recent"), `the way in stands above the lists: ${order}`);
  const row = view.querySelector(`[data-hub-list="open"] [data-project-row="${projectA.project_key}"]`);
  const link = row.querySelector("a");
  assert.equal(link.textContent, "Alpha");
  assert.equal(link.getAttribute("href"), `/p/${projectA.project_key}`);
});

// project-list-screen FR-016.
test("a project whose agents all wait for a usage limit says so instead of how many work", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  sockets[0].deliver(hubState([{ ...projectA, autonomy: { monitor_enabled: true, pm_paused: false, active_agents: 1, queued_tasks: 2 } }]));
  const facts = () => [...document.querySelectorAll("[data-project-row] [data-fact]")].map(node => node.textContent);
  const list = limit => app.receive({ kind: "side_list", full: true, removed: [], tasks: [], projects: [{ project_key: projectA.project_key, title: "Alpha", running: 0, ...(limit && { limit }) }] });
  list({ returns_at: "2020-01-02T03:04:00Z" });
  assert.match(facts().join("|"), /^At the usage limit\. It goes on Jan 0?[12], 2020 at \d\d:\d\d\.\|2 queued$/);
  list({});
  assert.deepEqual(facts(), ["At the usage limit.", "2 queued"], "the tool did not say until when");
  list(null);
  assert.deepEqual(facts(), ["1 working", "2 queued"]);
});

// Mock v4: a row says who waits, how much runs and what was said last, from
// the read Home already makes, and leads to the project's Issues and Settings.
test("a project row says what waits, what runs and the last words, without rebuilding the list", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  const autonomy = { monitor_enabled: true, pm_paused: false, active_agents: 2, queued_tasks: 4 };
  sockets[0].deliver(hubState([{ ...projectA, autonomy }, projectB]));
  const row = key => document.querySelector(`[data-project-row="${key}"]`);
  const facts = key => [...row(key).querySelectorAll("[data-fact]")].map(node => [node.dataset.fact, node.textContent]);
  assert.deepEqual(facts(projectA.project_key), [["working", "2 working"], ["queued", "4 queued"]], "nothing is claimed before Home's read arrives");
  const before = row(projectA.project_key);
  const reads = sockets[0].sent.length;
  sockets[0].deliver({ kind: "home_conversation", request_id: 1,
    pm: { name: "Hikari" }, projects: [
      { project_key: projectA.project_key, title: "Alpha", waiting_count: 3, decisions: [],
        conversation: { conversation_id: "c", messages: [{ id: "m1", role: "assistant", text: "The tests\npass now.", at: "2020-01-02T03:04:00Z" }] } },
      { project_key: projectB.project_key, title: "Beta", waiting_count: null, decisions: [], error: "unreadable" },
    ] });
  const [said, at, ...counts] = facts(projectA.project_key);
  assert.match(at.join(), /^at,Last message Jan 0?[12], 2020 at \d\d:\d\d$/);
  assert.deepEqual([said, ...counts], [["said", "The tests pass now."], ["waiting", "3 need you"], ["working", "2 working"], ["queued", "4 queued"]]);
  assert.deepEqual(facts(projectB.project_key), [["unknown", "Decisions unavailable"]], "an unread queue is not zero");
  assert.equal(row(projectA.project_key), before);
  assert.equal(sockets[0].sent.length, reads, "the list asks for nothing of its own");
  assert.deepEqual([...before.querySelectorAll(".gwt-hub__screens a")].map(link => link.getAttribute("href")),
    [`/p/${projectA.project_key}?view=issues`, `/p/${projectA.project_key}?view=project-settings`]);
});

test("the overall Project Manager that comes while Home is open is asked about once", () => {
  const { app, document, sockets } = fixture();
  app.showView("home");
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  const asked = () => sockets[0].sent.filter(message => message.kind === "get_machine_settings").length;
  const home = extra => sockets[0].deliver({ kind: "home_conversation", request_id: 1, pm: null, projects: [], ...extra });
  const before = asked(), all = { messages: [], new_conversations: [] };
  home({});
  assert.equal(asked(), before);
  home({ all });
  home({ all });
  assert.equal(asked(), before + 1, "once, when it came");
  sockets[0].deliver({ kind: "machine_settings", overall_pm_notice: true });
  assert.match(document.body.textContent, /One Project Manager for all your projects/);

  const early = fixture();
  early.app.showView("home");
  early.sockets[0].open();
  early.sockets[0].deliver(hubState([projectA]));
  const count = () => early.sockets[0].sent.filter(message => message.kind === "get_machine_settings").length, first = count();
  early.sockets[0].deliver({ kind: "home_conversation", request_id: 1, pm: null, projects: [], all });
  assert.equal(count(), first + 1, "it may have come before Home answered for the first time");
});

test("news of the projects keeps the rows, the focus and the search", async () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  const many = Array.from({ length: 9 }, (_, index) => ({ project_key: index.toString(16).padStart(16, "0"), title: `Project ${index + 1}`, kind: "git" }));
  sockets[0].deliver(hubState(many));
  const input = new document.defaultView.Event("input", { bubbles: true });
  const type = (selector, value) => { const field = document.querySelector(selector); field.value = value; field.dispatchEvent(input); return field; };
  const search = type("[data-hub-search]", "project 2");
  await new Promise(resolve => setImmediate(resolve));
  const row = document.querySelector(`[data-project-row="${many[1].project_key}"]`), stop = row.querySelector("[data-close-project]");
  sockets[0].deliver(hubState([{ ...many[1], autonomy: { monitor_enabled: true, pm_paused: false, active_agents: 1 } }, ...many.filter((_, index) => index !== 1)]));
  assert.ok(document.querySelector(`[data-project-row="${many[1].project_key}"]`) === row);
  assert.ok(row.querySelector("[data-close-project]") === stop);
  assert.match(row.textContent, /1 working/);
  assert.deepEqual([search.value, document.querySelectorAll('[data-hub-list="open"] li').length], ["project 2", 1]);
  assert.ok(document.querySelector("[data-hub-search]") === search);
});

// Issue #8079 AC-2: no internal state strings, no project listed twice, and
// no shutdown section unless a project is actually still shutting down.
test("Issue #8079: Projects shows no internal state, lists an open project once, and hides an empty shutdown section", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  const execution = { project_key: projectA.project_key, generation: 2, revision: 4, choice: "continue",
    effective_state: "waiting", start_reason: "user_continue", observed_at: "2026-11-03T10:00:00Z", degraded: false };
  sockets[0].deliver(hubState([{ ...projectA, execution }], [
    { ...projectA, path: "/fixture/alpha", execution },
    { path: "/fixture/beta", title: "Beta", kind: "git", project_key: projectB.project_key },
  ]));
  const view = document.querySelector("[data-hub-projects]");
  assert.doesNotMatch(view.textContent, /Saved choice|window open|user continue|2026-11-03|Selection pending|Observation unavailable/);
  assert.equal(view.querySelectorAll(`a[data-project-key="${projectA.project_key}"]`).length, 1, "an open project is not repeated");
  assert.deepEqual([...view.querySelectorAll('[data-hub-list="recent"] a')].map(link => link.textContent), ["Beta"]);
  assert.equal(view.querySelector('[data-hub-list="orphans"]').closest("section").hidden, true);
  assert.doesNotMatch(view.textContent, /awaiting shutdown/i);
});

// Issue #8079 AC-3: a project's states are separate, spaced items, never one
// run-together word such as "ReadyRunning".
test("Issue #8079: a project's states are separate items with space between them", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  sockets[0].deliver(hubState([{ ...projectA, owner_health: { project_key: projectA.project_key, state: "healthy", detail: null },
    autonomy: { monitor_enabled: true, pm_paused: false, active_agents: 0 } }]));
  const status = document.querySelector(`[data-project-row="${projectA.project_key}"] [data-project-status]`);
  assert.ok(status, "the row groups its states");
  const items = [...status.children];
  assert.equal(items.length, 2, "health and autonomy are two items");
  assert.equal(items[0].textContent, "Ready");
  assert.ok(items[1].hasAttribute("data-project-autonomy"));
  const css = readFileSync(new URL("../styles/app.css", import.meta.url), "utf8");
  for (const selector of [".gwt-hub__row", ".gwt-hub__project-status"]) {
    const rule = css.match(new RegExp(`\\${selector}\\s*\\{([^}]+)\\}`))?.[1] || "";
    assert.match(rule, /display:\s*flex/, `${selector} lays its items out`);
    assert.match(rule, /gap:\s*var\(--space-/, `${selector} spaces its items`);
  }
});

test("Issue #8706 the Hub footer follows its socket across views without project metrics", () => {
  const { app, document, sockets } = fixture();
  const strip = document.querySelector("footer.app-foot .op-status-strip");
  assert.equal(strip?.textContent, "Connecting");
  sockets[0].open();
  for (const surface of ["home", "projects", "environments", "setup"]) {
    app.showView(surface);
    assert.equal(strip.textContent, "Connected");
    assert.equal(document.querySelectorAll("footer.app-foot .op-status-strip").length, 1);
    assert.equal(document.querySelectorAll("#op-strip-running").length, 0);
  }
  sockets[0].handlers.close();
  assert.equal(strip.textContent, "Disconnected");
});

// gui-full-refresh FR-009: the bar of a page without a project has the numbers
// that reach it, and each of them leads somewhere.
test("the Hub footer counts the tasks of every project and opens them", () => {
  const { document, app, sockets, assigned } = fixture();
  app.showView("projects");
  sockets[0].open();
  const numbers = () => document.querySelector("[data-foot-tasks]");
  assert.equal(numbers(), null, "nothing is counted before the list has arrived");
  const task = (id, state) => ({ id, project_key: "aaaaaaaaaaaaaaaa", issue_number: null, title: id, state, started_at_ms: null, window_id: null });
  app.receive({ kind: "side_list", full: true, removed: [], projects: [{ project_key: "aaaaaaaaaaaaaaaa", title: "Alpha", running: 1, error: true }],
    tasks: [task("a", "running"), task("b", "waiting"), task("c", "error"), task("d", "stopped")] });
  assert.deepEqual([...numbers().querySelectorAll(".op-status-strip__value")].map(node => node.textContent), ["1", "1", "1"]);
  assert.equal(numbers().title, "Open Tasks. In all projects: 1 running, 1 needs you, 1 error");
  const version = () => document.querySelector(".app-foot__version");
  app.receive({ kind: "hub_state", hub: { app_version: "9.9.9", projects: [], recent_projects: [] } });
  assert.equal(version().tagName, "BUTTON");
  version().click();
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "updates", "the updates of gwt need no project");
  app.receive({ kind: "hub_state", hub: { app_version: "9.9.9", projects: [{ project_key: "aaaaaaaaaaaaaaaa", title: "Alpha" }], recent_projects: [] } });
  numbers().dispatchEvent(new document.defaultView.Event("click", { bubbles: true }));
  assert.deepEqual(assigned, ["/p/aaaaaaaaaaaaaaaa?view=issues"], "the tasks of the project that presses most");

  // decision-queue FR-019: the same number as the header, with a question of the overall PM.
  const queue = (project_key, title, waiting_count) => ({ project_key, title, waiting_count, decisions: [] });
  sockets[0].deliver({ kind: "home_conversation", request_id: 1, projects: [queue("aaaaaaaaaaaaaaaa", "Alpha", 1)],
    all: { pm_state: "running", replying: false, messages: [], before: null, waiting_total: 2, unreadable: [], error: null, own: queue("0".repeat(16), "Overall PM", 1) } });
  assert.equal(numbers().title, "Open Tasks. In all projects: 1 running, 2 need you, 1 error");
});

test("a disconnected force stop is reported and never replayed on reconnect", async () => {
  const { app, document, sockets, timers } = fixture();
  app.showView("projects");
  const socket = sockets[0];
  socket.open();
  const target = { issue_number: 42, window_id: "agent" };
  socket.deliver(hubState([{ ...projectA, autonomy: { monitor_enabled: false, pm_paused: true, active_agents: 1,
    drain: { deadline_ms: 1, targets: [target] } } }]));
  const force = () => document.querySelector('[data-project-autonomy-action="force-stop-42"]').click();
  force();
  await Promise.resolve();
  socket.readyState = 3;
  document.querySelector("[data-project-stop-confirm]").click();
  await Promise.resolve();
  assert.match(document.querySelector(".gwt-hub__error").textContent, /Force stop was not sent/);
  socket.handlers.close();
  timers.at(-1)();
  sockets[1].open();
  const requests = () => sockets[1].sent.filter(message => message.kind === "set_project_autonomy");
  assert.deepEqual(requests(), []);
  force();
  await Promise.resolve();
  document.querySelector("[data-project-stop-confirm]").click();
  assert.deepEqual(requests(), [{ kind: "set_project_autonomy", project_key: projectA.project_key,
    running: false, force_stop: { deadline_ms: 1, target } }]);
  assert.doesNotMatch(document.querySelector(".gwt-hub__error").textContent, /Force stop was not sent/);
});

test("what went wrong names its project and can be dismissed", async () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  const [socket] = sockets;
  socket.open();
  socket.deliver(hubState([projectA]));
  const error = document.querySelector(".gwt-hub__error");
  const dismiss = () => document.querySelector('[data-hub-action="dismiss-error"]');
  assert.equal(dismiss(), null);
  socket.deliver({ kind: "project_start_refused", message: "Alpha did not start. Its folder must be laid out for gwt first.", needs_account: false });
  await Promise.resolve();
  assert.match(error.textContent, /Alpha did not start/);
  assert.equal(error.hasAttribute("hidden"), false);
  dismiss().click();
  await Promise.resolve();
  assert.equal(error.hasAttribute("hidden"), true);
  assert.equal(dismiss(), null);
});

// issue-monitor-autonomous-mode AC-080.
test("a Start pressed on a lost connection is told and never sent by the next one", async () => {
  const { app, document, sockets, timers } = fixture();
  app.showView("projects");
  const [socket] = sockets;
  socket.open();
  socket.deliver(hubState([{ ...projectA, autonomy: { monitor_enabled: false, pm_paused: true, active_agents: 0 } }]));
  socket.readyState = 3;
  document.querySelector('[data-project-autonomy-action="start"]').click();
  await Promise.resolve();
  assert.match(document.querySelector(".gwt-hub__error").textContent, /not connected, so nothing changed/);
  socket.handlers.close();
  timers.at(-1)();
  sockets[1].open();
  assert.deepEqual(sockets[1].sent.filter(message => message.kind === "set_project_autonomy"), []);
});

// Stopping asks what becomes of the work, and finishing first is the default.
test("a project can stop at once, and its tasks go back to the front", async () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  const socket = sockets[0];
  socket.open();
  const autonomy = { monitor_enabled: true, pm_paused: false, active_agents: 2 };
  socket.deliver(hubState([{ ...projectA, autonomy }]));
  const sent = () => socket.sent.filter(message => message.kind === "set_project_autonomy");
  const stop = async way => {
    document.querySelector('[data-project-autonomy-action="stop"]').click();
    await settle();
    assert.equal(document.querySelector('[data-project-stop-way="finish"]').checked, true);
    if (way) document.querySelector(`[data-project-stop-way="${way}"]`).click();
    await settle();
    document.querySelector("[data-project-stop-confirm]").click();
    await settle();
    return sent().at(-1);
  };
  assert.equal((await stop()).now, undefined);
  // Until gwt answers, the project still reads as running and takes no second press.
  const action = document.querySelector('[data-project-autonomy-action="stop"]');
  assert.equal(document.querySelector("[data-project-autonomy-state]").textContent, "Running");
  assert.equal(action.getAttribute("aria-disabled"), "true");
  action.click();
  await settle();
  assert.equal(document.querySelector("[data-project-stop-dialog]"), null);
  socket.deliver(hubState([{ ...projectA, autonomy }]));
  await settle();
  assert.equal(action.hasAttribute("aria-disabled"), false, "gwt's answer counts, also when nothing changed");
  assert.deepEqual(await stop("now"), { kind: "set_project_autonomy", project_key: projectA.project_key, running: false, now: true });
  socket.deliver(hubState([{ ...projectA, autonomy: { ...autonomy, active_agents: 0 } }]));
  document.querySelector('[data-project-autonomy-action="stop"]').click();
  await settle();
  assert.ok(!document.querySelector("[data-project-stop-way]"), "nothing works, so there is nothing to choose");
});

const chosen = document => document.querySelector('[data-open-source][aria-pressed="true"]').dataset.openSource;
const dialogs = socket => socket.sent.filter(({ kind }) => kind === "select_clone_project_parent").length;

// first-run-setup FR-044: every way in leads to the screen that looks inside first.
test("every way to add a project leads to the one screen, on the source it names", () => {
  const { app, document, sockets } = fixture();
  const view = () => document.querySelector("[data-hub]").dataset.hubView;
  sockets[0].open();
  sockets[0].deliver(hubState([], []));
  const ways = [
    ["github", () => document.querySelector('[data-home-entry="github"]').click()],
    ["folder", () => document.querySelector('[data-home-entry="folder"]').click()],
    ["url", () => document.querySelector('[data-home-entry="url"]').click()],
    ["url", () => document.querySelector('[data-hub-action="open-project"]').click()],
    ["url", () => app.runCommand("open-project")],
  ];
  for (const [source, enter] of ways) {
    app.showView("home");
    enter();
    assert.deepEqual([view(), chosen(document)], ["open", source]);
  }
  assert.equal(dialogs(sockets[0]), 0, "nothing opens before a person asks");
});

test("a project that opened while another screen shows is offered as a link", () => {
  const { app, document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  sockets[0].deliver({ ...projectA, kind: "project_opened" });
  const notice = document.querySelector(".gwt-hub__notice");
  assert.equal(notice.hidden, false);
  assert.match(notice.textContent, /Opened Alpha/);
  const link = notice.querySelector("a");
  assert.equal(link.getAttribute("href"), "/p/0123456789abcdef");
  assert.equal(link.getAttribute("target"), null);
  app.showView("projects");
  assert.equal(notice.hidden, true, "it was read once another screen is chosen");
});

test("a failed open is reported without a link", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver({ kind: "project_open_error", message: "not a git repository" });
  const alert = document.querySelector(".gwt-hub__error");
  assert.equal(alert.hidden, false);
  assert.equal(alert.getAttribute("role"), "alert");
  assert.match(alert.textContent, /could not open.*not a Git repository.*Choose/i);
  sockets[0].deliver({ kind: "project_open_error", message: "TypeError: repo_0x56" });
  assert.match(alert.textContent, /could not open.*not available here.*Check/i);
  assert.doesNotMatch(alert.textContent, /TypeError|repo_0x56/);
  sockets[0].deliver({ kind: "issue_monitor_toast", level: "error", message: "Error: raw_id" });
  assert.match(alert.textContent, /for the tasks failed.*Open the project/);
  assert.doesNotMatch(alert.textContent, /raw_id/);
  sockets[0].deliver(hubState([projectA]));
  assert.equal(document.querySelector(".gwt-hub__notice").hidden, true);
});

test("the Hub reconnects after its socket closes", () => {
  const { sockets, timers } = fixture();
  sockets[0].open();
  sockets[0].handlers.close();
  timers.at(-1)();
  assert.equal(sockets.length, 2);
  assert.equal(new URL(sockets[1].url).search, "");
});

// SPEC logs-window FR-028 (AC-023).
test("the log of an update that failed is read on the page, with no project open", async () => {
  const { app, document, sockets } = fixture();
  const sent = kind => sockets[0].sent.filter(message => message.kind === kind);
  const failed = () => {
    sockets[0].deliver({ kind: "update_state", state: "available", current: "9.9.9", latest: "99.0.0", asset_url: "https://example.test/a" });
    sockets[0].deliver({ kind: "update_ready", version: "99.0.0", asset_path: "/x" });
    sockets[0].deliver({ kind: "update_apply_pending_persisted", version: "99.0.0" });
    sockets[0].deliver({ kind: "update_apply_error", stage: "Restart now", reason: "The helper did not start.", log_path: "/l" });
  };
  const record = message => ({ id: message, severity: "Error", source: "update", timestamp: new Date().toISOString(), message, detail: null, fields: {}, project_scope: null });
  const list = () => document.querySelector("[data-hub] .logs-root");
  sockets[0].open();
  sockets[0].deliver(hubState([]));
  app.showView("updates");
  failed();
  document.querySelector("[data-update-modal-open-log]").click();
  await settle();
  assert.equal(document.getElementById("update-modal"), null);
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "logs");
  assert.deepEqual(sent("open_update_log"), [], "no file opens on the computer gwt runs on");
  assert.deepEqual(sent("load_logs"), [{ kind: "load_logs", id: "machine-logs", scope: "global" }]);
  sockets[0].deliver({ kind: "log_entries", id: "machine-logs", entries: [record("fail: helper did not start")] });
  await settle();
  assert.match(list().textContent, /gwt logs.*fail: helper did not start.*Press ↻ to read newer records\./s);
  assert.equal(list().querySelector(".logs-scope"), null, "a project's log is on its page");

  failed();
  document.querySelector("[data-update-modal-open-log]").click();
  assert.equal(sent("load_logs").length, 2, "the list that already shows reads the new failure");
  sockets[0].deliver({ kind: "log_entries", id: "machine-logs", entries: [record("fail: helper did not start"), record("fail: again")] });
  await settle();
  assert.match(list().textContent, /fail: again/);

  // A page over http has no clipboard, as on a phone: a selection is copied.
  const copied = [], create = document.createElement.bind(document);
  document.createElement = (name, ...rest) => Object.assign(create(name, ...rest), name === "textarea" && { select() { copied.push(this.value); } });
  document.execCommand = () => true;
  list().querySelector(".logs-copy-button").click();
  await settle();
  document.createElement = create;
  assert.match(copied[0], /fail:/);

  app.showView("home");
  app.showView("settings");
  await settle();
  document.querySelector('.settings-root [data-action="open-logs"]').click();
  await settle();
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "logs", "gwt settings lead to it too");
  assert.equal(sent("load_logs").length, 3, "each visit reads what was written meanwhile");
  sockets[0].deliver({ kind: "log_error", id: "machine-logs", message: "The log could not be read." });
  await settle();
  assert.match(list().textContent, /could not be read/);
});

test("an update on the page at / ends its last step when the new gwt answers", () => {
  const { app, document, sockets, timers } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  app.showView("updates");
  sockets[0].deliver({ kind: "update_state", state: "available", current: "1.0.0", latest: "99.0.0", asset_url: "https://example.test/a" });
  for (const draw of timers.splice(0)) draw();
  document.querySelector("[data-updates-apply]").click();
  sockets[0].deliver({ kind: "update_ready", version: "99.0.0", asset_path: "/x" });
  document.querySelector("[data-update-modal-restart-now]").click();
  const request = sockets[0].sent.findLast(({ kind, request_id }) => kind === "get_update_restart_impact" && request_id.startsWith("update-restart-"));
  sockets[0].deliver({ kind: "update_restart_impact", request_id: request.request_id, blocking: [], issue_numbers: [], continuing_agents: 0 });
  document.querySelector("[data-update-modal-confirm-restart]").click();
  sockets[0].handlers.close();
  assert.match(document.getElementById("update-modal").textContent, /gwt v99\.0\.0 is starting/);
  timers.at(-1)();
  sockets[1].open();
  sockets[1].deliver({ kind: "hub_state", hub: { app_version: "99.0.0", projects: [projectA] } });
  assert.equal(document.getElementById("update-modal"), null);
});

test("the folder dialog is asked for once, and a cancel, an error or a busy one gives the button back", () => {
  const { document, sockets } = fixture("?view=open&from=folder");
  sockets[0].open();
  const choose = () => document.querySelector("[data-open-choose]"), error = document.querySelector(".gwt-hub__error");
  choose().click();
  assert.match(choose().textContent, /Choosing/);
  sockets[0].deliver({ kind: "picker_started", request_id: 1, purpose: "clone_parent" });
  choose().click();
  assert.equal(dialogs(sockets[0]), 1);
  sockets[0].deliver({ kind: "picker_cancelled", request_id: 1, purpose: "clone_parent" });
  assert.equal(choose().textContent, "Choose a folder…");
  assert.equal(error.hidden, true);
  choose().click();
  sockets[0].deliver({ kind: "picker_started", request_id: 2, purpose: "clone_parent" });
  sockets[0].deliver({ kind: "picker_cancelled", request_id: 1, purpose: "clone_parent" });
  assert.match(choose().textContent, /Choosing/, "a late answer changes nothing");
  sockets[0].deliver({ kind: "picker_error", request_id: 2, purpose: "clone_parent", message: "Picker timed out" });
  assert.equal(choose().textContent, "Choose a folder…");
  assert.equal(error.textContent, "Picker timed out");
  choose().click();
  sockets[0].deliver({ kind: "picker_busy", purpose: "clone_parent", message: "Close the existing dialog first" });
  assert.equal(choose().textContent, "Choose a folder…");
  choose().click();
  sockets[0].deliver({ kind: "picker_started", request_id: 4, purpose: "clone_parent" });
  sockets[0].deliver({ kind: "picker_selected", request_id: 4, purpose: "clone_parent", path: "/work/alpha" });
  assert.equal(sockets[0].sent.at(-1).kind, "inspect_project");
  assert.equal(sockets[0].sent.at(-1).path, "/work/alpha", "the folder is looked into, not opened");
});

test("the first page says once that agents are no longer registered", () => {
  const { document, sockets } = fixture();
  const said = () => document.querySelector(".gwt-hub__change");
  sockets[0].open();
  assert.equal(sockets[0].asked, true);
  sockets[0].deliver({ kind: "machine_settings" });
  assert.equal(said(), null);
  sockets[0].deliver({ kind: "machine_settings", registration_notice: true });
  said().querySelector("button").click();
  assert.deepEqual(sockets[0].sent.at(-1), { kind: "update_machine_settings", registration_notice_read: true });
  sockets[0].deliver({ kind: "machine_settings" });
  assert.equal(said(), null);
});

test("Hub Close Project requires a choice and keeps the project rows", () => {
  const { document, sockets } = fixture();
  sockets[0].open(); sockets[0].deliver(hubState([projectA, projectB]));
  document.querySelector(`[data-close-project="${projectA.project_key}"]`).click();
  assert.deepEqual(sockets[0].sent.at(-1), { kind: 'preview_close_project', project_key: projectA.project_key, project_wide: true });
  const token = { project_key: projectA.project_key, generation: 1, nonce: 'test' };
  sockets[0].deliver({ kind: 'close_project_preview', token, title: 'Alpha', running_agents: [], choice_required: true,
    policy_revision: 1, view_set_revision: 2, view_count: 2, project_wide: true });
  assert.equal(sockets[0].sent.length, 2);
  document.querySelector('[data-role="close-project-confirm"]').click();
  assert.equal(sockets[0].sent.at(-1).choice, 'continue');
  sockets[0].deliver({ kind: 'project_closed', project_key: projectA.project_key });
  assert.ok(document.querySelector(`[data-close-project="${projectA.project_key}"]`));
  assert.ok(document.querySelector(`[data-close-project="${projectB.project_key}"]`));
});

test("a lost connection is told in Home's chat and marked on Home, only after a moment, with nothing to press", async () => {
  const { document, sockets, timers } = fixture();
  const notice = () => document.querySelector('[data-chat-notice="connection"]');
  const home = () => document.querySelector('[data-destination="home"]');
  sockets[0].open();
  const before = timers.length;
  sockets[0].handlers.close();
  await settled();
  assert.ok(!notice(), "a quick reconnect shows nothing");
  timers[before]();
  await settled();
  assert.match(notice().textContent, /does not reach gwt/);
  assert.ok(!notice().querySelector("button"));
  assert.equal(home().getAttribute("aria-label"), "Home: Connection to gwt was lost");
  assert.equal(document.querySelector(".gwt-hub__offline").hidden, true, "only the first setup, which has no chat, says it itself");
  timers.slice(before + 1).forEach(run => run());
  sockets.at(-1).open();
  await settled();
  assert.ok(!notice());
  assert.match(document.querySelector('[data-chat-notice="past"]').textContent, /Connected again/);
  assert.equal(home().getAttribute("aria-label"), null);
});

// pm-conversation-home AC-067.
test("Home names a project whose Run automatically is off, and leads to its switch", async () => {
  const { document, sockets } = fixture();
  const notice = () => document.querySelector('[data-chat-notice="automatic-off"]');
  const state = (monitor_enabled, pm_paused) => ({ monitor_enabled, pm_paused, active_agents: 0 });
  sockets[0].open();
  sockets[0].deliver(hubState([{ ...projectA, autonomy: state(false, true) }, { ...projectB, autonomy: state(true, false) }]));
  await settled();
  assert.match(notice().textContent, /off in Alpha/);
  assert.doesNotMatch(notice().textContent, /Beta/);
  sockets[0].deliver(hubState([{ ...projectA, title: "", autonomy: state(false, true) }, projectB]));
  await settled();
  assert.match(notice().textContent, /off in Untitled project/);
  assert.equal(document.querySelector('[data-destination="home"]').getAttribute("aria-label"), null, "no mark");
  notice().querySelector('[data-notice-action="open-projects"]').click();
  await settled();
  assert.equal(document.querySelector('[data-destination="projects"]').getAttribute("aria-current"), "page");
  sockets[0].deliver(hubState([{ ...projectA, autonomy: state(true, false) }, projectB]));
  await settled();
  assert.ok(!notice(), "what cannot be read is not called off");
});

test("Hub retries Close after its preview connection is lost", () => {
  const { document, sockets, timers } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  const close = document.querySelector(`[data-close-project="${projectA.project_key}"]`);
  close.click();
  sockets[0].handlers.close();
  timers.at(-1)();
  sockets[1].open();
  close.click();
  assert.deepEqual(sockets[1].sent.at(-1), { kind: 'preview_close_project', project_key: projectA.project_key, project_wide: true });
});


// What a page asks for, next to the accounts of this computer and what there is to pick from.
const kinds = socket => socket.sent.map(({ kind }) => kind)
  .filter(kind => !["get_execution_environments", "find_project_folders"].includes(kind));

test("the menu bar's Open Project asks for the folder once, after frontend readiness", () => {
  const { document, sockets, timers } = fixture("?action=open-folder");
  sockets[0].open();
  assert.deepEqual(kinds(sockets[0]), ["frontend_ready", "select_clone_project_parent"]);
  assert.match(document.querySelector("[data-open-choose]").textContent, /Choosing/);
  sockets[0].handlers.close();
  timers.at(-1)();
  sockets[1].open();
  assert.deepEqual(kinds(sockets[1]), ["frontend_ready"]);
});

test("the menu bar's Open Project discards its queued dialog when the initial connection fails", () => {
  const { document, sockets, timers } = fixture("?action=open-folder");
  sockets[0].handlers.close();
  assert.equal(document.querySelector("[data-open-choose]").textContent, "Choose a folder…");
  timers.at(-1)();
  sockets[1].open();
  assert.deepEqual(kinds(sockets[1]), ["frontend_ready"]);
  document.querySelector("[data-open-choose]").click();
  assert.deepEqual(sockets[1].sent.at(-1), { kind: "select_clone_project_parent" });
});

test("the menu bar's Clone opens the repositories of GitHub, and an unknown action opens nothing", () => {
  const clone = fixture("?action=clone");
  clone.sockets[0].open();
  assert.equal(chosen(clone.document), "github");
  assert.deepEqual(kinds(clone.sockets[0]), ["frontend_ready", "github_repository_search"]);
  const unknown = fixture("?action=unknown");
  unknown.sockets[0].open();
  assert.equal(unknown.document.querySelector("[data-hub]").dataset.hubView, "home");
  assert.deepEqual(kinds(unknown.sockets[0]), ["frontend_ready"]);
});

// AC-5: one owner's failure must leave another project's row usable.
test("project owner health updates only the matching Hub project", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([
    { ...projectA, owner_health: { project_key: projectA.project_key, state: "degraded", detail: "Project connection lost" } },
    { ...projectB, owner_health: { project_key: projectB.project_key, state: "healthy", detail: null } },
  ]));
  const a = document.querySelector(`[data-project-health="${projectA.project_key}"]`);
  const b = document.querySelector(`[data-project-health="${projectB.project_key}"]`);
  assert.equal(a?.dataset.state, "degraded");
  assert.match(a.textContent, /unavailable/i);
  assert.equal(b?.dataset.state, "healthy");
  assert.equal(document.querySelector(`a[data-project-key="${projectB.project_key}"]`)?.getAttribute("href"), `/p/${projectB.project_key}`);
});

test("Hub retries an observed draining project with an opaque single-use token while Beta remains usable", () => {
  const { document, sockets } = fixture();
  const socket = sockets[0];
  socket.open();
  const state = hubState([projectB]);
  state.hub.orphan_daemons = [{ project_key: projectA.project_key, title: "Alpha", detail: "終了処理の再試行が必要です", observation_token: "observation-once" }];
  socket.deliver(state);
  const retry = document.querySelector('[data-orphan-retry]');
  assert.ok(retry);
  assert.equal(retry.textContent, "Retry shutdown");
  retry.click();
  assert.deepEqual(socket.sent.at(-1), { kind: "reap_orphan_daemon", observation_token: "observation-once" });
  assert.equal(retry.disabled, true);
  socket.deliver({ kind: "orphan_daemon_result", message: "観測が古くなりました。再確認してください。" });
  assert.match(document.querySelector('[role="alert"]').textContent, /観測が古く/);
  assert.equal(document.querySelector(`[data-project-key="${projectB.project_key}"]`).getAttribute("href"), `/p/${projectB.project_key}`);
  assert.doesNotMatch(document.body.innerHTML, /auth_token|host_instance_id|started_at|\bpid\b/);
  const css = readFileSync(new URL("../styles/app.css", import.meta.url), "utf8");
  const detailStyle = css.match(/\.gwt-hub__orphan-detail\s*\{([^}]+)\}/)?.[1];
  assert.match(detailStyle, /color:\s*var\(--color-text-muted\)/);
  assert.match(detailStyle, /font-size:\s*var\(--type-base\)/);
  document.querySelector('[data-hub-action="refresh-orphans"]').click();
  assert.deepEqual(socket.sent.at(-1), { kind: "refresh_orphan_daemons" });
});

test("a project that could not start says why on the page where Start was pressed", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  sockets[0].deliver({ kind: "project_start_refused", needs_account: true,
    message: "No account on this computer can work on tasks yet. Add one in Tools and accounts, then turn this on." });
  assert.match(document.querySelector('[role="alert"]').textContent, /Add one in Tools and accounts/);
});

test("the search leaves out a project that is still shutting down, and keeps that it was tried", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  const socket = sockets[0];
  socket.open();
  const state = hubState(Array.from({ length: 9 }, (_, index) => ({ project_key: index.toString(16).padStart(16, "0"), title: `Project ${index + 1}`, kind: "git" })));
  state.hub.orphan_daemons = ["Alpha", "Gamma"].map((title, index) => ({ project_key: `${index}`.repeat(16).replace(/^0/, "f"), title, detail: "", observation_token: title }));
  socket.deliver(state);
  const list = document.querySelector('[data-hub-list="orphans"]'), search = document.querySelector("[data-hub-search]");
  const names = () => [...list.querySelectorAll(".gwt-hub__orphan .gwt-hub__project")].map(node => node.textContent);
  const type = text => { search.value = text; search.dispatchEvent(new document.defaultView.Event("input", { bubbles: true })); };
  assert.equal(search.hidden, false);
  list.querySelector("[data-orphan-retry]").click();
  type("gam");
  assert.deepEqual(names(), ["Gamma"]);
  type("nothing like it");
  assert.match(list.textContent, /No project matches\./);
  type("");
  assert.deepEqual(names(), ["Alpha", "Gamma"]);
  assert.equal(list.querySelector("[data-orphan-retry]").disabled, true);
});

test("a project page opened with ?view=agents or settings shows that screen and drops the query", () => {
  const appJs = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  assert.match(appJs, /target === "agents" \|\| target === "settings" \|\| PROJECT_SCREENS\.includes\(target\)[\s\S]{0,600}replaceState(?:\?\.)?\([\s\S]{0,200}openSurface\("agents"\)[\s\S]{0,700}openSettingsScreen\("machine"\)[\s\S]{0,100}openSettingsScreen\("project"\)/);
});

// Mock v4: Home and the decisions list are one screen on two addresses, and
// the navigation offers the theme and names the machine on every page.
const settled = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };

test("the Hub's navigation offers the theme, names the machine and marks Home", async () => {
  const { app, document, sockets, assigned } = fixture();
  const item = id => document.querySelector(`[data-destination="${id}"]`);
  sockets[0].open();
  sockets[0].deliver({ kind: "hub_state", hub: { ...hubState([projectA]).hub, device_name: "studio" } });
  await settled();
  assert.equal(document.querySelector(".app-head__device").textContent, "studio");
  assert.ok(document.querySelector(".workspace-tools #op-theme-toggle"), "the theme is chosen here too");
  assert.equal(item("home").getAttribute("aria-current"), "page");
  app.openSettings();
  assert.deepEqual(assigned, [`/p/${projectA.project_key}?view=settings`]);
});

test("the decisions list is part of Home, and Home leads back", async () => {
  const { document, assigned } = fixture("?view=decisions");
  const item = id => document.querySelector(`[data-destination="${id}"]`);
  await settled();
  assert.equal(item("home").getAttribute("aria-current"), "page");
  item("home").click(); await settled();
  assert.deepEqual(assigned, ["/"]);
});

// Issue #7648 AC-7: the page at `/` opens the execution environments screen
// without a project, and reads the definitions the screen draws.
test("the Hub opens the execution environments screen and asks for its definitions", () => {
  const { app, document, sockets } = fixture("?view=environments");
  const screen = document.querySelector("[data-hub] .exec-env")?.closest("[data-hub] > *");
  assert.ok(screen, "the screen is part of the Hub");
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "environments");
  assert.equal(screen.hidden, false);
  assert.equal(document.querySelector("[data-hub-projects]").hidden, true);
  sockets[0].open();
  const kinds = sockets[0].sent.map(message => message.kind);
  assert.ok(kinds.includes("get_execution_environments"), kinds.join(","));
  assert.ok(kinds.includes("list_supported_agents"), kinds.join(","));
  // Its answers and the broadcasts it is drawn from are taken by the screen.
  sockets[0].deliver({ kind: "execution_environments", view: { accounts: [], environments: [] } });
  sockets[0].deliver({ kind: "provider_usage", accounts: [], sessions: [], consumption: [] });
  app.showView("home");
  assert.equal(screen.hidden, true);
});

test("unnamed projects keep their links without displaying their keys", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  const unnamed = { ...projectA, title: projectA.project_key };
  sockets[0].deliver(hubState([unnamed], [{ ...projectB, title: "" }]));
  for (const project of [projectA, projectB]) {
    const link = document.querySelector(`a[data-project-key="${project.project_key}"]`);
    assert.match(link.textContent, /Untitled project/);
    assert.equal(link.getAttribute("href"), `/p/${project.project_key}`);
  }
  sockets[0].deliver({ ...unnamed, kind: "project_opened" });
  assert.match(document.querySelector(".gwt-hub__notice").textContent, /Opened Untitled project/);
  assert.doesNotMatch(document.body.textContent, /0123456789abcdef|fedcba9876543210/);
});

test("the list of projects says what today brought, how many tasks run and what starts next", async () => {
  const { app, assigned, document, sockets } = fixture();
  const settle = () => new Promise(resolve => setImmediate(() => setImmediate(resolve)));
  const [socket] = sockets;
  socket.open();
  socket.deliver(hubState([projectA, projectB]));
  const row = (project, more) => ({ project_key: project.project_key, title: project.title, running: 0, error: false, pm_error: false, disconnected: false, next: [], ...more });
  socket.deliver({ kind: "side_list", full: true, tasks: [], removed: [], pm: "running", projects: [
    row(projectA, { running: 2, next: [{ issue_number: 7, title: "Faster start", position: 1 }] }), row(projectB)] });
  assert.deepEqual(socket.todays, [], "nothing is read before the list shows");
  app.showView("projects");
  assert.deepEqual(socket.todays, [{ kind: "load_today", request_id: 1 }]);
  socket.deliver({ kind: "today", request_id: 1, finished: { count: 3, unread_projects: 0 }, landed: { count: 2, unread_projects: 0 } });
  socket.deliver({ kind: "machine_settings", worker_count: 3 });
  await settle();
  assert.equal(document.querySelector(".gwt-hub__today").textContent, "Today3 tasks finished2 pull requests merged");
  assert.equal(document.querySelector("[data-hours]"), null);
  const todayHours = Array.from({ length: 24 }, (_, hour) => hour === 8 ? 300 : hour === 9 ? 1_200 : 0);
  socket.deliver({ kind: "provider_usage", accounts: [], consumption: [{ provider: "codex", today: { input: 1_500, output: 0, cached: 0 }, today_hours: todayHours }] });
  await settle();
  const hours = document.querySelector("[data-hours]");
  assert.equal(hours.getAttribute("aria-label"), "Tokens by hour. Most were used from 09:00 to 10:00.");
  assert.equal(hours.querySelectorAll("i").length, 24);
  assert.equal(hours.children[8].title, "08:00 to 09:00: 300 tokens");
  assert.equal(document.querySelector(".gwt-hub__today").textContent, "Today1.5K tokens3 tasks finished2 pull requests merged");
  assert.match(document.querySelector("[data-at-once]").textContent, /2 of 3.*1 more can start/);
  assert.equal(document.querySelectorAll(".gwt-hub__places [data-on]").length, 2);
  assert.equal(document.querySelector("[data-held-places]"), null);
  const next = document.querySelector('[data-hub-list="next"] a');
  assert.equal(next.getAttribute("href"), `/p/${projectA.project_key}?issue=7`);
  assert.equal(next.textContent, "#7 Faster startAlpha · No. 1 in line");
  socket.deliver({ kind: "side_list", full: false, tasks: [], removed: [], pm: "running", projects: [row(projectA, { running: 1, places: 3 })] });
  await settle();
  assert.match(document.querySelector("[data-at-once]").textContent, /1 of 3.*2 more places are kept by agents that wait or review.*No more can start now/);
  document.querySelector('[data-hub-action="change-at-once"]').click();
  assert.match(assigned.at(-1), /view=task-settings$/);
});

test("a newer gwt is marked on this page too, and a failed check changes nothing", async () => {
  const { document, sockets } = fixture();
  const pill = () => document.querySelector('[data-destination="updates"] .app-head__pill')?.textContent ?? null;
  const say = async state => { sockets[0].deliver({ kind: "update_state", ...state }); await new Promise(resolve => setImmediate(() => setImmediate(resolve))); };
  sockets[0].open();
  await say({ state: "available", current: "9.9.9", latest: "9.9.10" });
  assert.equal(pill(), "Update");
  await say({ state: "failed", message: "offline" });
  assert.equal(pill(), "Update");
  await say({ state: "up_to_date" });
  assert.equal(pill(), null);
});

test("the shortcuts of Home open its own views, and a project's screens on its page", () => {
  const { app, document, sockets, assigned } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  const view = () => document.querySelector("[data-hub]").dataset.hubView;
  app.showView("projects");
  app.runCommand("open-home");
  assert.equal(view(), "home");
  for (const command of ["open-tasks", "open-terminals", "open-search", "open-logs", "open-settings", "open-needs"]) app.runCommand(command);
  assert.deepEqual(assigned, [...["issues", "terminals", "index", "logs", "settings"].map(screen => `/p/${projectA.project_key}?view=${screen}`), "/?view=decisions"]);
});

// settings-and-profiles FR-043. The address comes from the menu bar or `gwt open`.
test("gwt opens on the last screen while its project is still open, and on Home otherwise", () => {
  const place = `${projectA.project_key} logs`;
  const opened = (kept, projects) => {
    const page = fixture("?view=last", { "gwt.lastPlace": kept });
    page.sockets[0].open();
    page.sockets[0].deliver(hubState(projects));
    page.sockets[0].deliver(hubState(projects));
    return [page.replaced, page.document.querySelector("[data-hub]").dataset.hubView];
  };
  assert.deepEqual(opened(place, [projectA]), [[`/p/${projectA.project_key}?view=logs`], "home"]);
  assert.deepEqual(opened(place, []), [[], "home"], "a closed project is not opened again");
  assert.deepEqual(opened(" projects", [projectA]), [[], "projects"]);
  assert.deepEqual(opened("", [projectA]), [[], "home"]);
  const home = fixture("", { "gwt.lastPlace": place });
  home.sockets[0].deliver(hubState([projectA]));
  assert.deepEqual(home.replaced, [], "the address of Home is always Home");
});

// pm-conversation-home FR-035: the sign-in runs over Home.
test("AC-054: Home says that the GitHub sign-in ended, and signs in where the person is", async () => {
  const { document, sockets: [socket] } = fixture();
  const settle = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  const hub = github_sign_in => ({ kind: "hub_state", hub: { ...hubState([projectA]).hub, github_sign_in } });
  socket.open();
  socket.deliver(hub({ problem: "permission_missing", missing: ["workflow"] }));
  await settle();
  const press = () => document.querySelector('[data-notice-action="github-permission"]').click();
  assert.match(document.querySelector('[data-destination="home"], [title^="Home:"]').outerHTML, /needs one more permission/);
  socket.sent.length = 0;
  press();
  press();
  assert.deepEqual(socket.sent.splice(0), [{ kind: "start_github_sign_in", add_permission: true }]);
  socket.deliver({ kind: "first_run_setup_error", message: "gh was not found." });
  await settle();
  assert.match(document.querySelector("[data-github-sign-in]").textContent, /gh was not found/);
  socket.deliver({ kind: "setup_checks", can_continue: true, checks: [{ id: "github", state: "ready" }] });
  await settle();
  assert.equal(document.querySelector('[data-chat-notice="github-sign-in"]'), null, "a check that finds all well is enough");
});
