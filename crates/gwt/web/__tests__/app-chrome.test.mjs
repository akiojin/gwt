/* Issue #7740 (SPEC #7007 slice F-1) — the header and footer shared by every
 * page. One definition lists the destinations; a destination without a
 * screen stays visible, disabled, and says why (design item 80).
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createFooterInfo } from "../footer-info.js";
import { parseHTML } from "linkedom";

import { createAppChrome } from "../app-chrome.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const componentsCss = readFileSync(new URL("../styles/components.css", import.meta.url), "utf8");

// React commits a click's state change on a later task in this DOM.
const click = async node => {
  node.click();
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
};

// Where each part of the frame draws its entries, in order.
const FRAME = {
  ".app-head__nav": ["notifications"],
  ".app-side__main": ["home", "projects", "open"],
  "#app-side-machine": ["environments", "settings", "updates"],
  "#app-side-pm": ["pm"],
  "#app-side-bug": ["bug"],
  ".app-tabs": ["tab-home", "tab-projects", "tab-tasks", "tab-notifications", "tab-more"],
  ".project-screens__tab": ["chat", "needs", "issues"],
  "#project-more": ["history", "specs", "index", "branches", "logs", "project-settings"],
};
const drawn = (document, part) => [...document.querySelectorAll(`${part} [data-destination], ${part}[data-destination]`)].map(node => node.dataset.destination);

const KEY = "aaaaaaaaaaaaaaaa", OTHER = "bbbbbbbbbbbbbbbb";
const sideList = {
  kind: "side_list", full: true, removed: [],
  projects: [
    { project_key: KEY, title: "gwt", running: 1, error: false, disconnected: false },
    { project_key: OTHER, title: "bt", running: 0, error: true, disconnected: false },
  ],
  tasks: [
    { id: "here", project_key: KEY, issue_number: 7, title: "Faster start", state: "running", started_at_ms: 1, window_id: "tab::a" },
    { id: "there", project_key: OTHER, issue_number: 8, title: "Read the log", state: "waiting", started_at_ms: 1, window_id: null },
  ],
};

// The project page ships the header skeleton in index.html and mounts the nav.
function projectPage() {
  const { document, window } = parseHTML(indexHtml);
  globalThis.document = document;
  globalThis.window = window;
  const calls = [];
  const handlers = Object.fromEntries(["pm", "notifications", "projects", "open", "environments", "updates", "settings", "project-settings", "pm-settings", "team", "bug", "chat", "needs", "issues", "works", "index"]
    .map(id => [id, () => calls.push(id)]));
  handlers.openTask = task => calls.push(["openTask", task.id]);
  const chrome = createAppChrome({ document, handlers, currentKey: KEY });
  chrome.mountContext(document.getElementById("app-head-context"));
  chrome.mountNav(document.getElementById("app-head-nav"));
  chrome.mountProjectScreens(document.getElementById("project-screens"));
  const item = id => document.querySelector(`[data-destination="${id}"]`);
  return { document, chrome, calls, item };
}

test("AC-1: the header lists its destinations in one fixed order and opens each screen", async () => {
  const { document, calls, item } = projectPage();
  assert.equal(document.querySelector(".app-head .app-head__brand").textContent, "gwt");
  for (const [part, ids] of Object.entries(FRAME)) assert.deepEqual(drawn(document, part), ids, part);
  const own = ["pm", "notifications", "projects", "open", "environments", "updates", "settings", "project-settings", "bug", "chat", "needs", "issues"];
  for (const id of own) item(id).click();
  assert.deepEqual(calls, own);
  for (const id of ["home", "tab-home", "tab-projects", "tab-notifications"]) item(id).click();
  assert.deepEqual(calls.slice(own.length), ["pm", "pm", "projects", "notifications"], "a second entry opens the same screen");
});

test("a phone marks the tab of the screen: a project's screens belong to Projects", async () => {
  const { chrome, item } = projectPage();
  chrome.setProject({ name: "gwt" });
  const marked = async surface => {
    chrome.setActiveSurface(surface);
    await new Promise(resolve => setImmediate(resolve));
    return FRAME[".app-tabs"].filter(id => item(id).getAttribute("aria-current") === "page");
  };
  assert.deepEqual(await marked("issues"), ["tab-projects"]);
  assert.deepEqual(await marked("index"), ["tab-projects"]);
  assert.deepEqual(await marked("notifications"), ["tab-notifications"]);
  assert.deepEqual(await marked("environments"), ["tab-more"], "a part of this computer has no tab of its own");
  assert.deepEqual(await marked("pm"), []);
  assert.deepEqual(await marked(null), []);
});

// specs-screen FR-016.
test("a spec read from its task is a page of Tasks, and from the navigation a screen of its own", async () => {
  const { chrome, item } = projectPage();
  chrome.setProject({ name: "gwt" });
  for (const [surface, marked] of [["task-spec", "issues"], ["specs", "specs"]]) {
    chrome.setActiveSurface(surface);
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(["issues", "specs"].filter(id => item(id).getAttribute("aria-current") === "page"), [marked]);
  }
});

test("the settings of this computer and of the project are marked apart (settings-and-profiles FR-038)", async () => {
  const { document, chrome, item } = projectPage();
  chrome.setProject({ name: "gwt" });
  for (const [surface, marked] of [["settings", "settings"], ["project-settings", "project-settings"]]) {
    chrome.setActiveSurface(surface);
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(["settings", "project-settings"].filter(id => item(id).getAttribute("aria-current") === "page"), [marked]);
  }
  assert.equal(document.querySelector('[data-destination="tab-projects"]').getAttribute("aria-current"), "page", "a project's screen on a phone");
});

test("a phone opens the tasks alone or the whole navigation, and choosing a screen or Escape closes it", async () => {
  const { document, chrome, calls, item } = projectPage();
  const side = document.getElementById("workspace-tools");
  const open = id => item(id).getAttribute("aria-expanded");
  // One tab is marked at a time: the open sheet lies over the page.
  const marked = () => [...document.querySelectorAll(".app-tabs [data-destination]")]
    .filter(node => node.getAttribute("aria-current") === "page" || node.getAttribute("aria-expanded") === "true").map(node => node.dataset.destination);
  chrome.setActiveSurface("notifications");
  chrome.setNotifications({ open: true });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(marked(), ["tab-notifications"]);
  await click(item("tab-tasks"));
  assert.deepEqual([side.dataset.sheet, open("tab-tasks"), open("tab-more")], ["tasks", "true", "false"]);
  assert.deepEqual(marked(), ["tab-tasks"]);
  await click(item("tab-more"));
  assert.deepEqual([side.dataset.sheet, open("tab-tasks"), open("tab-more")], ["more", "false", "true"]);
  await click(item("projects"));
  assert.equal(side.dataset.sheet, "");
  await click(item("tab-more"));
  document.dispatchEvent(Object.assign(new window.Event("keydown", { bubbles: true }), { key: "Escape" }));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(side.dataset.sheet, "");
  assert.deepEqual(calls, ["projects"]);
});

test("the navigation lists the projects and tasks; what this page shows opens in place", async () => {
  const { document, chrome, calls } = projectPage();
  assert.match(document.querySelector("[data-side-tasks]").textContent, /Loading tasks/);
  chrome.receive(sideList);
  chrome.setWaiting({ [KEY]: 2, [OTHER]: 0 });
  await new Promise(resolve => setImmediate(resolve));
  const projects = [...document.querySelectorAll("[data-side-project]")];
  assert.deepEqual(projects.map(row => row.querySelector(".side-row__name").textContent), ["gwt", "bt"]);
  assert.deepEqual(projects.map(row => row.getAttribute("aria-current")), ["page", null]);
  assert.equal(projects[0].querySelector(".side-row__needs").textContent, "2");
  assert.equal(projects[1].querySelector(".side-row__needs"), null);
  const tasks = [...document.querySelectorAll("[data-side-task]")];
  assert.deepEqual(tasks.map(row => [row.dataset.sideTask, row.querySelector(".task-mark").dataset.state]), [["there", "waiting"], ["here", "running"]]);
  const press = async (row, more = {}) => {
    const event = Object.assign(new window.Event("click", { bubbles: true, cancelable: true }), { button: 0, ...more });
    row.dispatchEvent(event);
    await new Promise(resolve => setImmediate(resolve));
    return event.defaultPrevented;
  };
  assert.equal(await press(projects[0]), true);
  assert.equal(await press(tasks[1]), true);
  assert.deepEqual(calls, ["chat", ["openTask", "here"]]);
  assert.equal(await press(projects[1]), false, "another project is the browser's own navigation, in this tab");
  assert.equal(await press(tasks[0]), false);
  assert.equal(await press(tasks[1], { metaKey: true }), false, "a new tab stays the reader's choice");
  assert.equal(projects[1].getAttribute("target"), null);
  assert.equal(calls.length, 2);
});

test("a phone switches the project from its name, with the rows of the navigation", async () => {
  const { document, chrome, calls } = projectPage();
  chrome.receive(sideList);
  chrome.setProject({ name: "gwt" });
  const settle = () => new Promise(resolve => setTimeout(resolve, 5));
  await settle();
  const name = document.querySelector("[data-project-switch]"), menu = document.getElementById("project-switch-menu");
  assert.equal(name.getAttribute("aria-label"), "Switch project: gwt");
  assert.deepEqual([name.getAttribute("aria-expanded"), menu.hidden], ["false", true]);
  await click(name);
  await settle();
  assert.deepEqual([name.getAttribute("aria-expanded"), menu.hidden], ["true", false]);
  const rows = [...menu.querySelectorAll("[data-switch-project]")];
  assert.deepEqual(rows.map(row => [row.getAttribute("href"), row.getAttribute("aria-current")]),
    [[`/p/${KEY}?view=chat`, "page"], [`/p/${OTHER}?view=chat`, null]]);
  assert.equal(rows[1].querySelector(".task-mark").dataset.state, "error");
  const focused = [];
  name.focus = () => focused.push("name");
  document.dispatchEvent(Object.assign(new window.Event("keydown", { bubbles: true }), { key: "Escape" }));
  await settle();
  assert.equal(menu.hidden, true);
  assert.deepEqual(focused, ["name"]);
  await click(name);
  await settle();
  await click(document.body);
  assert.equal(menu.hidden, true, "a press beside the menu closes it");
  await click(name);
  await settle();
  await click(menu.querySelector("[data-switch-open]"));
  assert.equal(menu.hidden, true);
  assert.deepEqual(calls, ["open"]);
});

test("the PM entry says what the PM of all projects is doing", async () => {
  const { chrome, item } = projectPage();
  const state = () => item("pm").querySelector(".app-head__state");
  chrome.receive(sideList);
  assert.equal(state(), null, "a machine without one says nothing");
  chrome.setPm({ decisions: 2 });
  for (const [pm, label] of [["running", "Running"], ["starting", "Starting"], ["limit", "Waits for its limit"], ["stopped", "Not running"]]) {
    chrome.receive({ kind: "side_list", full: false, projects: [], tasks: [], removed: [], pm });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(state().textContent, label);
    assert.equal(item("pm").getAttribute("aria-label"), `Project Manager: 2 need you. ${label}`);
  }
});

test("gwt updates is marked while a newer version waits", async () => {
  const { chrome, item } = projectPage();
  const pill = () => item("updates").querySelector(".app-head__pill")?.textContent ?? null;
  assert.equal(pill(), null);
  chrome.setUpdate("9.9.10");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(pill(), "Update");
  assert.equal(item("updates").getAttribute("aria-label"), "gwt updates: version 9.9.10 is available");
  chrome.setUpdate("");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(pill(), null);
});

// Akio, 2026-12-25: only what runs turns, slowly, and only while it is seen.
test("only a running task's mark turns, and the motion moves nothing but transform", async () => {
  const { document, chrome } = projectPage();
  chrome.receive(sideList);
  await new Promise(resolve => setTimeout(resolve, 5));
  const marks = Object.fromEntries([...document.querySelectorAll("[data-side-task]")]
    .map(row => [row.dataset.sideTask, row.querySelector(".task-mark svg")]));
  assert.equal(marks.here.dataset.turning, "true");
  assert.match(marks.here.style.animationDelay, /^(-\d+|0)ms$/, "the angle follows the clock");
  assert.equal(marks.there.dataset.turning, undefined);
  assert.match(componentsCss, /animation: task-mark-turn 3\.2s steps\(32\) infinite;/);
  assert.match(componentsCss, /@keyframes task-mark-turn \{\s*to \{ transform: rotate\(1turn\); \}\s*\}/);
  assert.match(componentsCss, /:root\[data-page-hidden\] \.task-mark svg \{\s*animation: none;/);
  assert.match(componentsCss, /@media \(prefers-reduced-motion: reduce\) \{\s*\.task-mark svg\[data-turning="true"\] \{\s*animation: none;/);
});

test("a project's tabs mark its screen, and More names the screen it leads to", async () => {
  const { document, chrome, calls, item } = projectPage();
  // An effect of a commit runs on a later task still.
  const settle = () => new Promise(resolve => setTimeout(resolve, 5));
  const more = document.querySelector("[data-project-more]");
  const menu = document.getElementById("project-more");
  chrome.setWaiting({ [KEY]: 3 });
  chrome.setActiveSurface("needs");
  await settle();
  assert.equal(item("needs").getAttribute("aria-current"), "page");
  assert.equal(item("needs").querySelector(".app-head__count").textContent, "3");
  assert.equal(item("needs").getAttribute("aria-label"), "Needs you: 3 need you");
  assert.equal(more.textContent, "More");
  chrome.setActiveSurface("branches");
  await settle();
  assert.equal(more.textContent, "Branches");
  assert.equal(more.getAttribute("aria-current"), "page");
  assert.equal(menu.hidden, true);
  await click(more);
  assert.equal(menu.hidden, false);
  assert.deepEqual([...menu.querySelectorAll("[role=menuitem]")].filter(entry => !entry.querySelector("svg")), [], "every screen has its icon");
  // The chosen item disappears with the menu, so the focus must not stay on it.
  const focused = [];
  more.focus = () => focused.push("more");
  await click(item("index"));
  assert.equal(menu.hidden, true);
  assert.deepEqual(focused, ["more"]);
  await click(more);
  await settle();
  document.dispatchEvent(Object.assign(new window.Event("keydown", { bubbles: true }), { key: "Escape" }));
  await settle();
  assert.equal(menu.hidden, true);
  assert.deepEqual(calls, ["index"]);
});

test("AC-2: a destination the page cannot open stays visible, disabled, and explains why", async () => {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const calls = [];
  // The page at `/` owns Home and Projects only (Issue #7639).
  const chrome = createAppChrome({ document, handlers: { pm: () => calls.push("pm"), projects: () => calls.push("projects") } });
  const page = chrome.mountPage();
  document.body.append(page.header, page.side, page.footer, page.tabs);
  const item = id => document.querySelector(`[data-destination="${id}"]`);
  const updates = item("updates");
  assert.equal(updates.getAttribute("aria-disabled"), "true");
  assert.equal(updates.disabled, false, "the entry stays focusable so its reason can be reached");
  assert.match(updates.getAttribute("title"), /Open a project/);
  assert.match(updates.getAttribute("aria-label"), /^gwt updates\. Unavailable: /);
  await click(updates);
  assert.deepEqual(calls, []);
  const popover = document.querySelector('body > .app-head-popover[role="status"]');
  assert.match(popover.textContent, /Open a project/, "the reason is shown where the entry was chosen");
  await click(updates);
  assert.equal(document.querySelector(".app-head-popover"), null, "choosing it again dismisses the reason");
  for (const id of ["pm", "projects"]) {
    assert.equal(item(id).hasAttribute("aria-disabled"), false, id);
    item(id).click();
  }
  assert.deepEqual(calls, ["pm", "projects"]);
  chrome.setActiveSurface("projects");
  assert.equal(item("projects").getAttribute("aria-current"), "page");
  assert.equal(item("pm").hasAttribute("aria-current"), false);
});

test("AC-1/AC-2: pages without a project get the same header and footer and say a project is needed", async () => {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const chrome = createAppChrome({ document });
  const page = chrome.mountPage();
  document.body.append(page.header, page.side, page.footer, page.tabs);
  const item = id => document.querySelector(`[data-destination="${id}"]`);
  assert.deepEqual(drawn(document, ".app-side__main"), FRAME[".app-side__main"], "the navigation is the same on every page");
  assert.deepEqual(drawn(document, ".app-tools"), FRAME["#app-side-machine"]);
  assert.deepEqual(drawn(document, ".app-side__pm"), ["pm", "bug"]);
  assert.equal(document.querySelector(".project-screens"), null, "a page without a project has no project tabs");
  for (const id of ["pm", "notifications", "projects", "open", "environments", "updates", "settings", "bug", "tab-projects"]) {
    assert.equal(item(id).getAttribute("aria-disabled"), "true", id);
    assert.match(item(id).getAttribute("title"), /Open a project/, id);
  }
  for (const id of ["tab-tasks", "tab-more"]) assert.equal(item(id).hasAttribute("aria-disabled"), false, id);

  // No socket or project metrics are available on the not-found page.
  const footer = document.querySelector("footer.app-foot");
  assert.equal(footer.firstElementChild.getAttribute("role"), "status");
  assert.equal(footer.firstElementChild.textContent, "Not connected");
  const info = footer.querySelector(".app-foot__info");
  assert.deepEqual([...info.children].map(node => node.textContent), []);
  chrome.setVersion("v9.9.9");
  assert.deepEqual([...info.children].map(node => node.textContent), ["v9.9.9"]);

  // Its header names the screen, and nothing where no screen is known.
  const title = () => document.querySelector("[data-page-title]");
  assert.equal(title(), null);
  chrome.setActiveSurface("projects");
  assert.equal(title().textContent, "ProjectsThe projects on this computer");
  chrome.setActiveSurface("projects", "open");
  assert.equal(title().querySelector("b").textContent, "Open a project");
  chrome.setActiveSurface("setup");
  assert.equal(title(), null);
});

test("the phone's Projects tab counts every waiting decision", () => {
  const { document, chrome, item } = projectPage();
  const count = () => item("tab-projects").querySelector(".app-head__count");
  assert.equal(item("pm").querySelector(".app-head__count"), null, "one entry carries the count");
  assert.equal(count().hidden, true, "a count that has not arrived is no number");
  chrome.setPm({ decisions: 3 });
  const pm = item("pm");
  assert.equal(pm.querySelector(".app-head__label").textContent, "PM");
  assert.equal(count().textContent, "3");
  assert.equal(count().hidden, false);
  assert.equal(item("tab-projects").getAttribute("aria-label"), "Projects: 3 need you");
  assert.equal(pm.getAttribute("aria-label"), "Project Manager: 3 need you");
  chrome.setPm({ decisions: null, decisionsAtLeast: 2 });
  assert.equal(count().textContent, "2+", "the readable part is a minimum");
  chrome.setPm({ decisions: null });
  assert.equal(count().hidden, true);
  chrome.setPm({ decisions: 0 });
  assert.equal(count().hidden, true);

  chrome.setActiveSurface("updates");
  assert.equal(item("updates").getAttribute("aria-current"), "page");
  for (const surface of ["issues", "themes", "task"]) {
    chrome.setActiveSurface(surface);
    assert.equal(item("updates").hasAttribute("aria-current"), false);
    assert.equal(item("issues").getAttribute("aria-current"), "page", surface);
  }
});

// Mock v4: several machines can be open in one browser, and a project's state
// is a word, not colour alone.
test("the header names the machine and the project with its state", () => {
  const { document, chrome } = projectPage();
  assert.equal(document.querySelector(".app-head__device, .app-head__project"), null);
  chrome.setDevice("studio");
  chrome.setProject({ name: "gwt", state: "project_stopped", label: "Project stopped" });
  assert.equal(document.querySelector(".app-head__device").textContent, "studio");
  assert.equal(document.querySelector(".app-head__project-name").textContent, "gwt");
  assert.equal(document.querySelector(".app-head__project-state").textContent, "Project stopped");
  chrome.setProject({ name: "gwt" });
  assert.equal(document.querySelector(".app-head__project-state"), null, "an unknown state is not guessed");
  // The mark of the project is the one of its row in the navigation.
  const marks = () => [".app-head__project", ".project-switch__button"].map(part => document.querySelector(`${part} .side-row__icon`)?.textContent);
  assert.deepEqual(marks(), [undefined, undefined], "no mark is guessed before the projects arrive");
  chrome.receive(sideList);
  assert.deepEqual(marks(), Array(2).fill(document.querySelector(`[data-side-project="${KEY}"] .side-row__icon`).textContent));
  chrome.setActiveSurface("settings");
  assert.equal(document.querySelector("[data-page-title]"), null, "a project's page names the project alone");
});

// gui-full-refresh FR-017: what the PM of the project does is a button.
test("the header says what the PM of this project does, and a press opens its settings", () => {
  const { document, chrome, calls } = projectPage();
  const button = () => document.querySelector("[data-project-pm]");
  chrome.setProject({ name: "gwt" });
  chrome.receive(sideList);
  assert.ok(!button(), "a project without a PM has none to name");
  const now = (pm, more) => {
    chrome.receive({ ...sideList, projects: [{ ...sideList.projects[0], pm, ...more }, { ...sideList.projects[1], pm: "limit" }] });
    return button().textContent;
  };
  assert.equal(now("running"), "PM running");
  assert.equal(now("limit"), "PM at its limit");
  assert.equal(now("waiting"), "PM needs you");
  assert.equal(now("stopped"), "PM not running");
  assert.equal(now("stopped", { pm_error: true }), "PM stopped with an error");
  button().click();
  assert.deepEqual(calls, ["pm-settings"]);
});

// SPEC #3206 FR-009: the bell mirrors the unread model. It moved from the rail.
// Issue #8522 (item 211): the number counts decisions only; errors have their own mark.
test("the Notifications entry is the bell: decision count, error mark and drawer state", () => {
  const { chrome, item } = projectPage();
  const bell = item("notifications");
  assert.equal(bell.id, "op-notifications-button");
  assert.equal(bell.getAttribute("aria-controls"), "notification-center");
  assert.equal(bell.getAttribute("aria-expanded"), "false");
  assert.equal(bell.querySelector(".app-head__count").hidden, true, "no decision hides the count");
  assert.equal(bell.querySelector(".app-head__error").hidden, true, "no error hides the mark");
  assert.equal(bell.dataset.unread, "0");

  chrome.setNotifications({ count: 3, decisions: 2, hasError: false, open: false });
  assert.equal(bell.querySelector(".app-head__count").textContent, "2");
  assert.equal(bell.querySelector(".app-head__count").hidden, false);
  assert.equal(bell.querySelector(".app-head__error").hidden, true);
  assert.equal(bell.dataset.unread, "3");
  assert.equal(bell.getAttribute("aria-label"), "Notifications (3 unread, 2 decisions)");

  chrome.setNotifications({ count: 4, decisions: 0, hasError: true, open: false });
  assert.equal(bell.querySelector(".app-head__count").hidden, true, "an error is not a decision");
  assert.equal(bell.querySelector(".app-head__error").hidden, false);
  assert.equal(bell.getAttribute("aria-label"), "Notifications (4 unread, includes error notifications)");

  chrome.setNotifications({ count: 1, decisions: 1, hasError: false, open: false });
  assert.equal(bell.getAttribute("aria-label"), "Notifications (1 unread, 1 decision)");

  chrome.setNotifications({ count: 130, decisions: 120, hasError: true, open: true });
  assert.equal(bell.querySelector(".app-head__error").hidden, false, "the count and the mark show together");
  assert.equal(bell.querySelector(".app-head__count").textContent, "99+", "the count is clamped");
  assert.equal(bell.dataset.hasError, "true", "state token emphasis hook");
  assert.equal(bell.getAttribute("aria-label"), "Notifications (130 unread, 120 decisions, includes error notifications)");
  assert.equal(bell.getAttribute("aria-expanded"), "true");
  const tab = item("tab-notifications");
  assert.deepEqual([tab.id, tab.querySelector(".app-head__count").textContent, tab.querySelector(".app-head__error").hidden], ["", "99+", false], "a phone's tab carries the same marks");
});

test("AC-4: the project page moves the old top-bar entries into the shared header", async () => {
  const { document } = parseHTML(indexHtml);
  const header = document.querySelector("header.app-head.project-bar");
  assert.ok(header, "the project page uses the shared header");
  assert.ok(header.querySelector(".app-head__brand"));
  assert.deepEqual([...header.querySelector(".app-head__row").children].map(node => node.id || node.className),
    ["app-head-nav", "project-actions"], "the nav and the page's own actions share the one row");
  assert.equal(document.getElementById("open-agents-button"), null, "the Ledger entry moved to the header nav");
  assert.equal(document.getElementById("open-environments-button"), null, "the Environments entry moved to the header nav");

  const footer = document.querySelector("footer.app-foot");
  assert.equal(document.querySelectorAll(".project-shell > footer").length, 1);
  assert.equal(footer.firstElementChild.id, "app-foot-strip");
  const pressed = [];
  const info = createFooterInfo({ document, onVersion: () => pressed.push("version") });
  assert.deepEqual([...footer.querySelector(".app-foot__info").children].map(node => node.id), ["app-version", "update-check", "app-foot-pm"]);
  assert.equal(header.querySelector("#app-version"), null, "the version lives in the footer only");
  const version = document.getElementById("app-version");
  assert.equal(version.hidden, true, "a version that has not arrived shows nothing");
  info.setVersion("v9.9.9 -> v9.9.10");
  assert.deepEqual([version.hidden, version.textContent, version.title], [false, "v9.9.9 -> v9.9.10", "v9.9.9 -> v9.9.10"]);
  version.click();
  for (const key of ["Enter", " ", "a"]) version.dispatchEvent(Object.assign(new document.defaultView.Event("keydown", { bubbles: true, cancelable: true }), { key }));
  assert.equal(pressed.length, 3, "a click, Enter and Space open the release notes");
});

test("AC-3: the header is one row that scrolls sideways when it must", async () => {
  const row = componentsCss.match(/\.app-head__row\s*\{[^}]*\}/)?.[0] || "";
  assert.match(row, /flex-wrap:\s*nowrap/, "entries never wrap onto another row");
  assert.match(row, /overflow-x:\s*auto/, "entries that do not fit scroll sideways");
});

test("⌘B hides the navigation of this browser tab, and the header brings it back", async () => {
  const { document, chrome } = projectPage();
  const kept = new Map();
  Object.defineProperty(document.defaultView, "sessionStorage", { configurable: true,
    value: { getItem: key => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) } });
  const show = () => document.querySelector("[data-show-navigation]");
  assert.equal(show(), null);
  chrome.toggleNavigation();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(document.documentElement.dataset.navigation, "hidden");
  assert.equal(kept.get("gwt.navigationHidden"), "true", "the next page of this tab starts the same way");
  await click(show());
  assert.equal(document.documentElement.dataset.navigation, undefined);
  assert.equal(show(), null);
  assert.match(componentsCss, /@media \(min-width: 861px\) \{\s*html\[data-navigation="hidden"\] \{\s*--app-side-width: 0px;/);
});

test("the task of a window is found in any open project", () => {
  const { chrome } = projectPage();
  assert.equal(chrome.taskInWindow("tab::a"), null);
  chrome.receive(sideList);
  assert.equal(chrome.taskInWindow("tab::a").title, "#7 Faster start");
  assert.equal(chrome.taskInWindow("tab::gone"), null);
});

// SPEC team-work-on-github FR-035 (AC-024).
test("the mark of a shared project stands beside its name and opens Team", async () => {
  const { document, chrome, calls } = projectPage();
  chrome.setProject({ name: "gwt" });
  assert.equal(document.querySelector("[data-project-sharing]"), null);
  chrome.setSharing({ label: "Shared through GitHub", paused: false, title: "octo/app shares the Board." });
  const mark = document.querySelector("[data-project-sharing]");
  assert.deepEqual([mark.textContent, mark.dataset.projectSharing], ["Shared through GitHub", "on"]);
  assert.equal(mark.getAttribute("aria-label"), "Shared through GitHub. octo/app shares the Board.");
  await click(mark);
  assert.deepEqual(calls, ["team"]);
  chrome.setSharing(null);
  assert.equal(document.querySelector("[data-project-sharing]"), null);
});

test("the frame serves one project after another, and the one before it has no say any more", async () => {
  const { document, window } = parseHTML(indexHtml);
  globalThis.document = document;
  globalThis.window = window;
  const frame = createAppChrome({ document });
  frame.mountContext(document.getElementById("app-head-context"));
  frame.mountNav(document.getElementById("app-head-nav"));
  frame.mountProjectScreens(document.getElementById("project-screens"));
  const show = (currentKey, name) => {
    const calls = [], page = new AbortController();
    const chrome = frame.show({ signal: page.signal, currentKey, handlers: { needs: () => calls.push(name), openTask: task => calls.push([name, task.id]) } });
    return { chrome, calls, leave: () => page.abort() };
  };
  const shownName = () => document.querySelector(".app-head__project-name")?.textContent ?? null;
  const rows = () => [...document.querySelectorAll("[data-side-project]")];
  const current = () => rows().filter(row => row.getAttribute("aria-current")).map(row => row.dataset.sideProject);

  const one = show(KEY, "one");
  one.chrome.receive(sideList);
  one.chrome.setProject({ name: "gwt" });
  one.chrome.setWaiting({ [KEY]: 2, [OTHER]: 1 });
  one.chrome.setNotifications({ count: 3 });
  const seen = [];
  one.chrome.side.subscribe(state => state.projects, () => seen.push("one"));
  one.chrome.taskAsked.subscribe(() => seen.push("one asked"));
  assert.equal(shownName(), "gwt");
  assert.deepEqual(current(), [KEY]);
  const before = rows();

  one.leave();
  const two = show(OTHER, "two");
  assert.equal(shownName(), "bt", "the name is there at once");
  assert.deepEqual(current(), [OTHER]);
  assert.deepEqual(rows(), before, "the rows on the left are the same elements");
  await click(document.querySelector('[data-destination="needs"]'));
  assert.deepEqual([one.calls, two.calls], [[], ["two"]], "a press belongs to the project in view");

  // What project one still had on its way.
  const drawnNow = document.body.outerHTML;
  one.chrome.setProject({ name: "gwt" });
  one.chrome.setWaiting({});
  one.chrome.setNotifications({ count: 9 });
  one.chrome.receive({ ...sideList, projects: [], tasks: [] });
  assert.equal(document.body.outerHTML, drawnNow);
  seen.length = 0;
  two.chrome.receive({ kind: "side_list", full: false, removed: [], tasks: [], projects: [{ ...sideList.projects[1], running: 4 }] });
  assert.deepEqual(seen, [], "nobody of project one is told");
});
