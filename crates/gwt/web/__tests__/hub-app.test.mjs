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

function fixture(action = "", popupBlocked = false, storage = {}) {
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
  const tabs = [];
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
    open(url, target) {
      assert.equal(url, "about:blank");
      assert.equal(target, "_blank");
      if (popupBlocked) return null;
      const tab = { opener: {}, location: { href: url }, closed: false, close() { this.closed = true; } };
      tabs.push(tab);
      return tab;
    },
  });
  const app = mountHubApp({ window: win, document });
  return { app, document, sockets, timers, tabs, assigned, replaced };
}

function hubState(projects, recent = []) {
  return { kind: "hub_state", hub: { app_version: "9.9.9", projects, recent_projects: recent } };
}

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
  assert.ok(document.querySelector('[data-hub-action="open-folder"]'));
  assert.ok(document.querySelector('[data-hub-action="clone"]'));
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

test("Projects are found by name, and closed ones by their path without showing it", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  const many = Array.from({ length: 20 }, (_, index) => ({
    id: `tab-${index}`, project_key: index.toString(16).padStart(16, "0"), title: `Project ${index + 1}`, kind: "git",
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
  assert.doesNotMatch(document.body.innerHTML, /\/Users\/me/);
});

test("an action link lands on the Projects view", () => {
  for (const action of ["?action=clone", "?action=open-folder", "?view=projects"]) {
    assert.equal(fixture(action).document.querySelector("[data-hub]").dataset.hubView, "projects", action);
  }
  assert.equal(fixture("?view=unknown").document.querySelector("[data-hub]").dataset.hubView, "home");
});

test("a screen that needs a project says so when none is open", () => {
  const { app, document, sockets, assigned } = fixture();
  const entry = id => document.querySelector(`[data-destination="${id}"]`);
  const said = () => document.querySelector("[data-hub-needs-project]");
  sockets[0].open();
  sockets[0].deliver(hubState([], []));
  for (const id of ["settings", "updates", "bug"]) {
    assert.equal(entry(id).getAttribute("aria-disabled"), "true", id);
    assert.match(entry(id).getAttribute("title"), /Open a project/, id);
  }
  assert.equal(entry("environments").hasAttribute("aria-disabled"), false);
  // The shortcuts and the bell's "Notification settings" have no such mark.
  assert.equal(said().hidden, true);
  for (const [open, words] of [[app.openSettings, /gwt settings are shown/], [() => app.openInProject("updates"), /gwt updates/], [() => app.openInProject("bug"), /report about gwt/], [() => app.runCommand("open-logs"), /This screen belongs to a project/]]) {
    open();
    assert.equal(document.querySelector("[data-hub]").dataset.hubView, "projects");
    assert.match(said().textContent, /^Open a project first\./);
    assert.match(said().textContent, words);
  }
  app.showView("home");
  assert.equal(said().hidden, true, "it goes with the screen it was said on");
  app.openSettings();
  sockets[0].deliver(hubState([projectA]));
  assert.equal(said().hidden, true);
  assert.equal(entry("settings").hasAttribute("aria-disabled"), false);
  app.openSettings();
  assert.deepEqual(assigned, [`/p/${projectA.project_key}?view=settings`]);
});

test("empty catalog states are explicit", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([], []));
  assert.equal(document.querySelector('[data-hub-list="open"]').textContent, "No open projects");
  assert.equal(document.querySelector('[data-hub-list="recent"]').textContent, "No closed projects");
});

// Issue #8079 AC-1: the list is the page; adding a project is one group below
// it, and the search only appears once there are many projects.
test("Issue #8079: Projects is a name-and-open list with one add group and a search only for many projects", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  sockets[0].deliver(hubState([projectA], [{ path: "/Users/me/beta", title: "Beta", kind: "git", project_key: projectB.project_key }]));
  const view = document.querySelector("[data-hub-projects]");
  assert.equal(view.querySelector("[data-hub-search]").hidden, true, "a short list has no search");
  const add = view.querySelector("[data-hub-add]");
  assert.ok(add, "one add group");
  for (const control of ['[data-hub-action="open-folder"]', '[data-hub-action="clone"]', "[data-open-project-path]"]) {
    assert.equal(view.querySelectorAll(control).length, 1, control);
    assert.ok(add.querySelector(control), `${control} lives in the add group`);
  }
  const order = [...view.children].map(child => child.dataset.hubList ?? child.querySelector("[data-hub-list]")?.dataset.hubList ?? (child.hasAttribute("data-hub-add") ? "add" : child.tagName.toLowerCase()));
  assert.ok(order.indexOf("open") < order.indexOf("add") && order.indexOf("recent") < order.indexOf("add"), `the add group follows the lists: ${order}`);
  const row = view.querySelector(`[data-hub-list="open"] [data-project-row="${projectA.project_key}"]`);
  const link = row.querySelector("a");
  assert.equal(link.textContent, "Alpha");
  assert.equal(link.getAttribute("href"), `/p/${projectA.project_key}`);
});

// Mock v4: a row says who waits, how much runs and what was said last, from
// the read Home already makes, and leads to the project's Issues and Settings.
test("a project row says what waits, what runs and the last words, without rebuilding the list", () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  const autonomy = { monitor_enabled: true, pm_paused: false, active_agents: 2 };
  sockets[0].deliver(hubState([{ ...projectA, autonomy }, projectB]));
  const row = key => document.querySelector(`[data-project-row="${key}"]`);
  const facts = key => [...row(key).querySelectorAll("[data-fact]")].map(node => [node.dataset.fact, node.textContent]);
  assert.deepEqual(facts(projectA.project_key), [["working", "2 working"]], "nothing is claimed before Home's read arrives");
  const before = row(projectA.project_key);
  const reads = sockets[0].sent.length;
  sockets[0].deliver({ kind: "home_conversation", request_id: 1,
    pm: { name: "Hikari" }, projects: [
      { project_key: projectA.project_key, title: "Alpha", waiting_count: 3, decisions: [],
        conversation: { conversation_id: "c", messages: [{ id: "m1", role: "assistant", text: "The tests\npass now.", at: "2020-01-02T03:04:00Z" }] } },
      { project_key: projectB.project_key, title: "Beta", waiting_count: null, decisions: [], error: "unreadable" },
    ] });
  const [said, at, ...counts] = facts(projectA.project_key);
  assert.match(at.join(), /^at,Last message Jan 0?[12], 2020, \d\d:\d\d$/);
  assert.deepEqual([said, ...counts], [["said", "The tests pass now."], ["waiting", "3 waiting for you"], ["working", "2 working"]]);
  assert.deepEqual(facts(projectB.project_key), [["unknown", "Decisions unavailable"]], "an unread queue is not zero");
  assert.equal(row(projectA.project_key), before);
  assert.equal(sockets[0].sent.length, reads, "the list asks for nothing of its own");
  assert.deepEqual([...before.querySelectorAll(".gwt-hub__screens a")].map(link => link.getAttribute("href")),
    [`/p/${projectA.project_key}?view=issues`, `/p/${projectA.project_key}?view=project-settings`]);
});

test("news of the projects keeps the rows, the focus, the search and a path half typed", async () => {
  const { app, document, sockets } = fixture();
  app.showView("projects");
  sockets[0].open();
  const many = Array.from({ length: 9 }, (_, index) => ({ project_key: index.toString(16).padStart(16, "0"), title: `Project ${index + 1}`, kind: "git" }));
  sockets[0].deliver(hubState(many));
  const input = new document.defaultView.Event("input", { bubbles: true });
  const type = (selector, value) => { const field = document.querySelector(selector); field.value = value; field.dispatchEvent(input); return field; };
  const search = type("[data-hub-search]", "project 2"), path = type("[data-open-project-path]", "/work/half");
  await new Promise(resolve => setImmediate(resolve));
  const row = document.querySelector(`[data-project-row="${many[1].project_key}"]`), stop = row.querySelector("[data-close-project]");
  sockets[0].deliver(hubState([{ ...many[1], autonomy: { monitor_enabled: true, pm_paused: false, active_agents: 1 } }, ...many.filter((_, index) => index !== 1)]));
  assert.ok(document.querySelector(`[data-project-row="${many[1].project_key}"]`) === row);
  assert.ok(row.querySelector("[data-close-project]") === stop);
  assert.match(row.textContent, /1 working/);
  assert.deepEqual([search.value, path.value, document.querySelectorAll('[data-hub-list="open"] li').length], ["project 2", "/work/half", 1]);
  assert.ok(document.querySelector("[data-hub-search]") === search && document.querySelector("[data-open-project-path]") === path);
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

test("Open Folder asks the runtime and then offers the new Project as a link", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  document.querySelector('[data-hub-action="open-folder"]').click();
  assert.deepEqual(sockets[0].sent.at(-1), { kind: "open_project_dialog" });
  sockets[0].deliver(hubState([projectA, projectB]));
  sockets[0].deliver({ ...projectB, kind: "project_opened" });
  const notice = document.querySelector(".gwt-hub__notice");
  assert.equal(notice.hidden, false);
  const link = notice.querySelector("a");
  assert.equal(link.getAttribute("href"), "/p/fedcba9876543210");
  assert.equal(link.getAttribute("target"), null);
});

test("a failed open is reported without a link", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  document.querySelector('[data-hub-action="open-folder"]').click();
  sockets[0].deliver({ kind: "project_open_error", message: "not a git repository" });
  const alert = document.querySelector(".gwt-hub__error");
  assert.equal(alert.hidden, false);
  assert.equal(alert.getAttribute("role"), "alert");
  assert.match(alert.textContent, /could not open.*not a Git repository.*Choose/i);
  sockets[0].deliver({ kind: "project_open_error", message: "TypeError: repo_0x56" });
  assert.match(alert.textContent, /could not open.*unavailable.*Check/i);
  assert.doesNotMatch(alert.textContent, /TypeError|repo_0x56/);
  sockets[0].deliver({ kind: "issue_monitor_toast", level: "error", message: "Error: raw_id" });
  assert.match(alert.textContent, /Issues.*failed.*out of date.*Open/i);
  assert.doesNotMatch(alert.textContent, /raw_id/);
  sockets[0].deliver(hubState([projectA]));
  assert.equal(document.querySelector(".gwt-hub__notice").hidden, true);
});

test("Clone reserves a tab on submit and opens the committed Project", () => {
  const { document, sockets, tabs } = fixture();
  sockets[0].open();
  document.querySelector('[data-hub-action="clone"]').click();
  const modal = document.getElementById("clone-project-modal");
  assert.ok(modal.classList.contains("modal-backdrop"));
  assert.ok(modal.classList.contains("open"));
  const dialog = modal.querySelector(".modal-shell");
  assert.equal(dialog.getAttribute("role"), "dialog");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  sockets[0].deliver({ kind: "clone_project_parent_selected", path: "/tmp/parent" });
  document.getElementById("clone-project-url-input").value = "https://github.com/o/r.git";
  document.getElementById("clone-project-url-input").dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  document.getElementById("clone-project-start").click();
  assert.equal(tabs.length, 1);
  assert.equal(tabs[0].opener, null);
  assert.equal(tabs[0].location.href, "about:blank", "wait for the committed Project identity");
  assert.deepEqual(sockets[0].sent.at(-1), {
    kind: "clone_project_start",
    url: "https://github.com/o/r.git",
    parent_path: "/tmp/parent",
  });
  sockets[0].deliver({ kind: "clone_project_done", project_key: projectB.project_key });
  assert.equal(modal.classList.contains("open"), false);
  assert.equal(tabs[0].location.href, "http://127.0.0.1:4545/p/fedcba9876543210");
  assert.equal(document.querySelector(".gwt-hub__notice a").getAttribute("href"), "/p/fedcba9876543210");
});

function submitClone(document) {
  document.querySelector('[data-hub-action="clone"]').click();
  for (const [id, value] of [["clone-project-url-input", "https://github.com/o/r.git"], ["clone-project-parent-input", "/tmp/parent"]]) {
    const input = document.getElementById(id);
    input.value = value;
    input.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  }
  document.getElementById("clone-project-start").click();
}

test("a registered clone closes its reserved tab and offers the existing Project", () => {
  const { document, sockets, tabs } = fixture();
  sockets[0].open();
  submitClone(document);
  sockets[0].deliver({ kind: "clone_project_error", message: "Repository is already registered.", existing_project_key: projectA.project_key });
  assert.ok(tabs[0], "Clone submission reserves a tab");
  assert.equal(tabs[0].closed, true);
  const dialog = document.querySelector('#clone-project-modal [role="dialog"]');
  assert.match(dialog.textContent, /Repository is already registered/);
  const link = dialog.querySelector("a");
  assert.equal(link.textContent, "Open existing project");
  assert.equal(link.getAttribute("href"), "/p/0123456789abcdef");
  assert.equal(link.getAttribute("target"), null);
  [...dialog.querySelectorAll("button")].find((button) => button.textContent === "Cancel").click();
  document.querySelector('[data-hub-action="clone"]').click();
  assert.equal(Boolean(dialog.querySelector("a")), false, "a reopened dialog clears the previous duplicate result");
});

test("clone failure and disconnect close the unused reserved tab", () => {
  const { document, sockets, tabs } = fixture();
  sockets[0].open();
  submitClone(document);
  sockets[0].deliver({ kind: "clone_project_error", message: "Clone failed." });
  assert.ok(tabs[0], "Clone submission reserves a tab");
  assert.equal(tabs[0].closed, true);
  assert.match(document.querySelector('#clone-project-modal').textContent, /Clone failed/);
  document.getElementById("clone-project-start").click();
  sockets[0].handlers.close();
  assert.equal(tabs[1].closed, true);
  assert.equal(document.getElementById("clone-project-start").disabled, false);
});

test("a blocked popup retains the explicit committed Project link", () => {
  const { document, sockets, tabs } = fixture("", true);
  sockets[0].open();
  submitClone(document);
  sockets[0].deliver({ kind: "clone_project_done", project_key: projectB.project_key });
  assert.equal(tabs.length, 0);
  const notice = document.querySelector(".gwt-hub__notice");
  assert.equal(notice.hidden, false);
  assert.equal(notice.querySelector("a").getAttribute("href"), "/p/fedcba9876543210");
});

test("the Hub reconnects after its socket closes", () => {
  const { sockets, timers } = fixture();
  sockets[0].open();
  sockets[0].handlers.close();
  timers.at(-1)();
  assert.equal(sockets.length, 2);
  assert.equal(new URL(sockets[1].url).search, "");
});

test("Hub reconnect recovers a lost repository search without duplicating its offline queue", () => {
  const { document, sockets, timers } = fixture();
  sockets[0].open();
  document.querySelector('[data-hub-action="clone"]').click();
  document.querySelector('[data-clone-mode="search"]').click();
  const query = document.getElementById('clone-project-search-input');
  query.value = ' fixture ';
  query.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  document.querySelector('.clone-project-search-row button').click();
  document.querySelector('[data-clone-mode="url"]').click();
  sockets[0].readyState = 3;
  sockets[0].handlers.close();
  timers.at(-1)();
  sockets[1].open();
  assert.deepEqual(sockets[1].sent, [{ kind: 'frontend_ready' }, { kind: 'github_repository_search', query: 'fixture' }]);
  sockets[1].deliver({ kind: 'github_repository_search_results', query: 'stale', repositories: [] });
  document.querySelector('[data-clone-mode="search"]').click();
  assert.equal(document.querySelector('.clone-project-search-row button').disabled, true);
  sockets[1].deliver({ kind: 'github_repository_search_results', query: 'fixture', repositories: [] });
  assert.equal(document.querySelector('.clone-project-search-row button').disabled, false);
  sockets[1].readyState = 3;
  sockets[1].handlers.close();
  timers.at(-1)();
  document.querySelector('.clone-project-search-row button').click();
  [...document.querySelectorAll('#clone-project-modal button')].find(button => button.textContent === 'Cancel').click();
  document.querySelector('[data-hub-action="clone"]').click();
  let draft = document.getElementById('clone-project-search-input');
  draft.value = 'other';
  draft.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  document.querySelector('.clone-project-search-row button').click();
  draft = document.getElementById('clone-project-search-input');
  draft.value = 'fixture';
  draft.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  sockets[2].open();
  assert.deepEqual(sockets[2].sent, [{ kind: 'frontend_ready' }, { kind: 'github_repository_search', query: 'fixture' }, { kind: 'get_machine_settings' }, { kind: 'github_repository_search', query: 'other' }]);
  sockets[2].deliver({ kind: 'github_repository_search_error', query: 'fixture', message: 'Unavailable' });
  sockets[2].readyState = 3;
  sockets[2].handlers.close();
  timers.at(-1)();
  sockets[3].open();
  assert.deepEqual(sockets[3].sent, [{ kind: 'frontend_ready' }], 'settled search does not replay');
  document.querySelector('.clone-project-search-row button').click();
  const clearedQuery = document.getElementById('clone-project-search-input');
  clearedQuery.value = '';
  clearedQuery.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  sockets[3].readyState = 3;
  sockets[3].handlers.close();
  timers.at(-1)();
  sockets[4].open();
  const nextQuery = document.getElementById('clone-project-search-input');
  nextQuery.value = 'next';
  nextQuery.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  assert.equal(document.querySelector('.clone-project-search-row button').disabled, false, 'an empty draft settles the lost search');
  assert.deepEqual(sockets[4].sent, [{ kind: 'frontend_ready' }]);
});

test("folder picker refuses repeats and cancellation clears pending without an error", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  const open = document.querySelector('[data-hub-action="open-folder"]');
  open.click();
  assert.match(open.textContent, /Choosing/);
  sockets[0].deliver({ kind: "picker_started", request_id: 1, purpose: "open" });
  open.click();
  assert.equal(sockets[0].sent.filter((event) => event.kind === "open_project_dialog").length, 1);
  sockets[0].deliver({ kind: "picker_cancelled", request_id: 1, purpose: "open" });
  assert.equal(open.textContent, "Open Folder…");
  assert.equal(document.querySelector('.gwt-hub__error').hidden, true);
  open.click();
  sockets[0].deliver({ kind: "picker_started", request_id: 2, purpose: "open" });
  sockets[0].deliver({ kind: "picker_cancelled", request_id: 1, purpose: "open" });
  assert.match(open.textContent, /Choosing/);
  sockets[0].deliver({ kind: "picker_error", request_id: 2, purpose: "open", message: "Picker timed out" });
  assert.equal(open.textContent, "Open Folder…");
  assert.equal(document.querySelector('.gwt-hub__error').textContent, "Picker timed out");
});

test("explicit open success shows a link even for an already-open Project", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  sockets[0].deliver(hubState([projectA]));
  document.querySelector('[data-hub-action="open-folder"]').click();
  sockets[0].deliver({ ...projectA, kind: "project_opened" });
  const notice = document.querySelector('.gwt-hub__notice');
  assert.equal(notice.hidden, false);
  assert.match(notice.textContent, /Opened Alpha/);
  assert.equal(notice.querySelector('a').getAttribute('href'), '/p/0123456789abcdef');
});

test("open and clone share pending state and selected destination clears it", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  document.querySelector('[data-hub-action="clone"]').click();
  document.querySelector('#clone-project-parent-button').click();
  sockets[0].deliver({ kind: 'picker_started', purpose: 'clone_parent', request_id: 8 });
  document.querySelector('[data-hub-action="open-folder"]').click();
  assert.equal(sockets[0].sent.filter((event) => event.kind === 'open_project_dialog').length, 0);
  sockets[0].deliver({ kind: 'picker_busy', purpose: 'open', message: 'Picker is busy' });
  assert.match(document.querySelector('#clone-project-parent-button').textContent, /Choosing/);
  sockets[0].deliver({ kind: 'picker_selected', purpose: 'clone_parent', request_id: 8, path: 'E:\\repos' });
  assert.equal(document.querySelector('#clone-project-parent-input').value, 'E:\\repos');
  assert.equal(document.querySelector('#clone-project-parent-button').textContent, 'Choose Folder...');
  assert.equal(document.querySelector('.gwt-hub__error').hidden, true);
});

test("busy refusal after a timeout clears the unaccepted retry", () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  const open = document.querySelector('[data-hub-action="open-folder"]');
  open.click();
  sockets[0].deliver({ kind: 'picker_started', purpose: 'open', request_id: 10 });
  sockets[0].deliver({ kind: 'picker_error', purpose: 'open', request_id: 10, message: 'Timed out' });
  open.click();
  sockets[0].deliver({ kind: 'picker_busy', purpose: 'open', message: 'Close the existing dialog first' });
  assert.equal(open.textContent, 'Open Folder…');
  open.click();
  assert.equal(sockets[0].sent.filter((event) => event.kind === 'open_project_dialog').length, 3);
});

test("manual open and clone destination work without a native picker", async () => {
  const { document, sockets } = fixture();
  sockets[0].open();
  const path = document.querySelector('[data-open-project-path]');
  assert.ok(path);
  path.value = 'E:\\repos\\alpha';
  path.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  await new Promise(resolve => setImmediate(resolve));
  document.querySelector('[data-open-project-submit]').click();
  assert.deepEqual(sockets[0].sent.at(-1), { kind: 'reopen_recent_project', path: 'E:\\repos\\alpha' });
  document.querySelector('[data-hub-action="clone"]').click();
  const parent = document.querySelector('#clone-project-parent-input');
  assert.ok(parent);
  parent.value = 'E:\\repos';
  parent.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  const url = document.querySelector('#clone-project-url-input');
  url.value = 'https://github.com/o/r.git';
  url.dispatchEvent(new document.defaultView.Event('input', { bubbles: true }));
  assert.equal(document.querySelector('#clone-project-start').disabled, false);
  document.querySelector('#clone-project-start').click();
  assert.deepEqual(sockets[0].sent.at(-1), { kind: 'clone_project_start', url: url.value, parent_path: parent.value });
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


test("tray Open Project URL starts the existing picker once, after frontend readiness", () => {
  const { document, sockets, timers } = fixture("?action=open-folder");
  sockets[0].open();
  assert.deepEqual(sockets[0].sent, [{ kind: "frontend_ready" }, { kind: "open_project_dialog" }]);
  assert.equal(document.querySelector('[data-hub-action="open-folder"]').textContent, "Choosing folder…");
  sockets[0].handlers.close();
  timers.at(-1)();
  sockets[1].open();
  assert.deepEqual(sockets[1].sent, [{ kind: "frontend_ready" }]);
});

test("tray Open Project discards its queued picker when the initial connection fails", () => {
  const { document, sockets, timers } = fixture("?action=open-folder");
  const open = document.querySelector('[data-hub-action="open-folder"]');
  sockets[0].handlers.close();
  assert.equal(open.textContent, "Open Folder…");
  timers.at(-1)();
  sockets[1].open();
  assert.deepEqual(sockets[1].sent, [{ kind: "frontend_ready" }]);
  open.click();
  assert.deepEqual(sockets[1].sent.at(-1), { kind: "open_project_dialog" });
});

test("tray Clone URL opens the existing accessible clone dialog without starting a clone", () => {
  const { document, sockets } = fixture("?action=clone");
  assert.equal(document.querySelector('#clone-project-modal').classList.contains("open"), true);
  assert.ok(document.querySelector('#clone-project-modal .modal-shell[role="dialog"][aria-modal="true"]'));
  sockets[0].open();
  assert.deepEqual(sockets[0].sent, [{ kind: "frontend_ready" }, { kind: "get_machine_settings" }]);
  const parent = () => document.querySelector("#clone-project-parent-input");
  sockets[0].deliver({ kind: "machine_settings", projects_folder: "/home/example/Workspace" });
  assert.equal(parent().value, "/home/example/Workspace", "a clone starts from where this computer puts projects");
  sockets[0].deliver({ kind: "machine_settings", projects_folder: "/data/code" });
  assert.equal(parent().value, "/home/example/Workspace", "a place that is filled in stays");
});

test("unknown Hub actions retain the ordinary picker", () => {
  const { document, sockets } = fixture("?action=unknown");
  sockets[0].open();
  assert.deepEqual(sockets[0].sent, [{ kind: "frontend_ready" }]);
  assert.equal(document.querySelector('#clone-project-modal').getAttribute("aria-hidden"), "true");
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
  assert.match(detailStyle, /font-size:\s*var\(--type-sm\)/);
  document.querySelector('[data-hub-action="refresh-orphans"]').click();
  assert.deepEqual(socket.sent.at(-1), { kind: "refresh_orphan_daemons" });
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
  sockets[0].deliver({ kind: "execution_environments", view: { accounts: [], environments: [], via_options: [] } });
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
  const { app, document, sockets } = fixture();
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
  assert.equal(document.querySelector(".gwt-hub__today").textContent, "Today3 tasks finished2 pull requests landed");
  assert.match(document.querySelector("[data-at-once]").textContent, /2 of 3.*1 more can start/);
  assert.equal(document.querySelectorAll(".gwt-hub__places [data-on]").length, 2);
  const next = document.querySelector('[data-hub-list="next"] a');
  assert.equal(next.getAttribute("href"), `/p/${projectA.project_key}?issue=7`);
  assert.equal(next.textContent, "#7 Faster startAlpha · No. 1 in line");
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
    const page = fixture("?view=last", false, { "gwt.lastPlace": kept });
    page.sockets[0].open();
    page.sockets[0].deliver(hubState(projects));
    page.sockets[0].deliver(hubState(projects));
    return [page.replaced, page.document.querySelector("[data-hub]").dataset.hubView];
  };
  assert.deepEqual(opened(place, [projectA]), [[`/p/${projectA.project_key}?view=logs`], "home"]);
  assert.deepEqual(opened(place, []), [[], "home"], "a closed project is not opened again");
  assert.deepEqual(opened(" projects", [projectA]), [[], "projects"]);
  assert.deepEqual(opened("", [projectA]), [[], "home"]);
  const home = fixture("", false, { "gwt.lastPlace": place });
  home.sockets[0].deliver(hubState([projectA]));
  assert.deepEqual(home.replaced, [], "the address of Home is always Home");
});
