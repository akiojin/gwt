/* Issue #7740 (SPEC #7007 slice F-1) — the header and footer shared by every
 * page. One definition lists the destinations; a destination without a
 * screen stays visible, disabled, and says why (design item 80).
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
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
  "#app-side-machine": ["environments", "agents", "settings", "updates"],
  "#app-side-pm": ["pm"],
  "#app-side-bug": ["bug"],
  ".app-tabs": ["tab-home", "tab-projects", "tab-tasks", "tab-notifications", "tab-more"],
  ".project-screens__tab": ["chat", "needs", "issues"],
  "#project-more": ["works", "history", "board", "specs", "index", "branches", "logs", "profile", "project-settings"],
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
  const handlers = Object.fromEntries(["pm", "notifications", "projects", "open", "agents", "environments", "updates", "settings", "bug", "chat", "needs", "issues", "works", "board", "index"]
    .map(id => [id, () => calls.push(id)]));
  handlers.openTask = task => calls.push(["openTask", task.id]);
  const chrome = createAppChrome({ document, handlers, currentKey: KEY });
  chrome.mountContext(document.getElementById("app-head-context"));
  chrome.mountNav(document.getElementById("app-head-nav"));
  chrome.mountProjectScreens(document.getElementById("project-screens"));
  chrome.mountFooterPm(document.getElementById("app-foot-pm"));
  const item = id => document.querySelector(`[data-destination="${id}"]`);
  return { document, chrome, calls, item };
}

test("AC-1: the header lists its destinations in one fixed order and opens each screen", async () => {
  const { document, calls, item } = projectPage();
  assert.equal(document.querySelector(".app-head .app-head__brand").textContent, "gwt");
  for (const [part, ids] of Object.entries(FRAME)) assert.deepEqual(drawn(document, part), ids, part);
  const own = ["pm", "notifications", "projects", "open", "agents", "environments", "updates", "bug", "chat", "needs", "issues", "works"];
  for (const id of own) item(id).click();
  assert.deepEqual(calls, own);
  for (const id of ["home", "tab-home", "tab-projects", "tab-notifications", "project-settings"]) item(id).click();
  assert.deepEqual(calls.slice(own.length), ["pm", "pm", "projects", "notifications", "settings"], "a second entry opens the same screen");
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

test("a phone opens the tasks alone or the whole navigation, and choosing a screen or Escape closes it", async () => {
  const { document, calls, item } = projectPage();
  const side = document.getElementById("workspace-tools");
  const open = id => item(id).getAttribute("aria-expanded");
  await click(item("tab-tasks"));
  assert.deepEqual([side.dataset.sheet, open("tab-tasks"), open("tab-more")], ["tasks", "true", "false"]);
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

// Akio, 2026-12-25: only what runs turns, slowly, and only while it is seen.
test("only a running task's mark turns, and the motion moves nothing but transform", async () => {
  const { document, chrome } = projectPage();
  chrome.receive(sideList);
  await new Promise(resolve => setTimeout(resolve, 5));
  const marks = Object.fromEntries([...document.querySelectorAll("[data-side-task]")]
    .map(row => [row.dataset.sideTask, row.querySelector(".task-mark svg")]));
  assert.equal(marks.here.dataset.turning, "true");
  assert.match(marks.here.style.animationDelay, /^-\d+ms$/, "the angle follows the clock");
  assert.equal(marks.there.dataset.turning, undefined);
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
  assert.equal(item("needs").getAttribute("aria-label"), "Needs you: 3 decisions waiting");
  assert.equal(more.textContent, "More");
  chrome.setActiveSurface("board");
  await settle();
  assert.equal(more.textContent, "Board");
  assert.equal(more.getAttribute("aria-current"), "page");
  assert.equal(menu.hidden, true);
  await click(more);
  assert.equal(menu.hidden, false);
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
  const agents = item("agents");
  assert.equal(agents.getAttribute("aria-disabled"), "true");
  assert.equal(agents.disabled, false, "the entry stays focusable so its reason can be reached");
  assert.match(agents.getAttribute("title"), /Open a project/);
  assert.match(agents.getAttribute("aria-label"), /^Agent roster\. Unavailable: /);
  await click(agents);
  assert.deepEqual(calls, []);
  const popover = document.querySelector('body > .app-head-popover[role="status"]');
  assert.match(popover.textContent, /Open a project/, "the reason is shown where the entry was chosen");
  await click(agents);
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
  for (const id of ["pm", "notifications", "projects", "open", "agents", "environments", "updates", "settings", "bug", "tab-projects"]) {
    assert.equal(item(id).getAttribute("aria-disabled"), "true", id);
    assert.match(item(id).getAttribute("title"), /Open a project/, id);
  }
  for (const id of ["tab-tasks", "tab-more"]) assert.equal(item(id).hasAttribute("aria-disabled"), false, id);

  // No socket or project metrics are available on the not-found page.
  const footer = document.querySelector("footer.app-foot");
  assert.equal(footer.firstElementChild.getAttribute("role"), "status");
  assert.equal(footer.firstElementChild.textContent, "Not connected");
  const info = footer.querySelector(".app-foot__info");
  assert.deepEqual([...info.children].map(node => node.textContent), ["PM: —"]);
  chrome.setVersion("v9.9.9");
  assert.deepEqual([...info.children].map(node => node.textContent), ["v9.9.9", "PM: —"]);
});

test("the PM entry and the footer name the PM; the phone's Projects tab counts every waiting decision", () => {
  const { document, chrome, item } = projectPage();
  const count = () => item("tab-projects").querySelector(".app-head__count");
  assert.equal(item("pm").querySelector(".app-head__count"), null, "one entry carries the count");
  assert.equal(count().hidden, true, "a count that has not arrived is no number");
  assert.equal(document.querySelector("#app-foot-pm .app-foot__pm").textContent, "PM: —");
  chrome.setPm({ name: "Hikari", decisions: 3 });
  const pm = item("pm");
  assert.equal(pm.querySelector(".app-head__avatar").textContent, "H");
  assert.equal(pm.querySelector(".app-head__label").textContent, "Hikari");
  assert.equal(count().textContent, "3");
  assert.equal(count().hidden, false);
  assert.equal(item("tab-projects").getAttribute("aria-label"), "Projects: 3 decisions waiting");
  assert.equal(pm.getAttribute("aria-label"), "Project Manager Hikari: 3 decisions waiting");
  assert.equal(document.querySelector("#app-foot-pm .app-foot__pm").textContent, "PM: Hikari");
  chrome.setPm({ name: "Hikari", decisions: null, decisionsAtLeast: 2 });
  assert.equal(count().textContent, "2+", "the readable part is a minimum");
  chrome.setPm({ name: "Hikari", decisions: null });
  assert.equal(count().hidden, true);
  chrome.setPm({ name: "Hikari", decisions: 0 });
  assert.equal(count().hidden, true);

  chrome.setActiveSurface("agents");
  assert.equal(item("agents").getAttribute("aria-current"), "page");
  for (const surface of ["issues", "themes", "task"]) {
    chrome.setActiveSurface(surface);
    assert.equal(item("agents").hasAttribute("aria-current"), false);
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
  assert.equal(footer.firstElementChild.id, "op-status-strip");
  assert.deepEqual([...footer.querySelector(".app-foot__info").children].map(node => node.id), ["app-version", "update-check", "app-foot-pm"]);
  assert.equal(header.querySelector("#app-version"), null, "the version lives in the footer only");
});

test("AC-3: the header is one row that scrolls sideways when it must", async () => {
  const row = componentsCss.match(/\.app-head__row\s*\{[^}]*\}/)?.[0] || "";
  assert.match(row, /flex-wrap:\s*nowrap/, "entries never wrap onto another row");
  assert.match(row, /overflow-x:\s*auto/, "entries that do not fit scroll sideways");
});

// Issue #7635 AC-1 / AC-2: the PM entry draws the PM agent's avatar through
// the shared avatar part, and falls back to the initial when none is set.
test("the PM entry draws the PM's avatar and follows a preset change", () => {
  const { chrome, item } = projectPage();
  chrome.setPm({ name: "Hikari", decisions: 0, avatar: { kind: "preset", preset_id: "fox" } });
  const avatar = () => item("pm").querySelector(".app-head__avatar");
  assert.equal(avatar().textContent, "🦊");
  chrome.setPm({ name: "Hikari", decisions: 0, avatar: { kind: "preset", preset_id: "owl" } });
  assert.equal(avatar().textContent, "🦉");
  chrome.setPm({ name: "Hikari", decisions: 0, avatar: { kind: "preset", preset_id: "retired" } });
  assert.equal(avatar().textContent, "H", "an unknown preset falls back to the initial");
  chrome.setPm({ name: "Hikari", decisions: 0 });
  assert.equal(avatar().textContent, "H");
});

// Issue #7636 AC-1: an uploaded avatar is drawn as an image on the PM entry.
test("the PM entry draws an uploaded avatar image", () => {
  const { chrome, item } = projectPage();
  const image = "data:image/png;base64,iVBORw0KGgo=";
  chrome.setPm({ name: "Hikari", decisions: 0, avatar: { kind: "upload", image } });
  assert.equal(item("pm").querySelector(".app-head__avatar img.agent-avatar-image")?.getAttribute("src"), image);
  chrome.setPm({ name: "Hikari", decisions: 0, avatar: { kind: "preset", preset_id: "fox" } });
  assert.equal(item("pm").querySelector(".app-head__avatar img"), null);
  assert.equal(item("pm").querySelector(".app-head__avatar").textContent, "🦊");
});

// Issue #7646 AC-6 (A-26, items 44 and 100): the footer and the project
// settings name the PM the ledger designates for this project, not a stale
// window, and follow a reassignment.
test("the project's PM is the ledger's designation, ahead of the running window", async () => {
  const { projectPm } = await import("../app-chrome.js");
  const roster = { project_key: "p1", revision: "1", members: [
    { member_id: "a", name: "Aoi", avatar: { kind: "preset", preset: "owl" } },
    { member_id: "h", name: "Hikari", pm_project_key: "p1" },
    { member_id: "o", name: "Other", pm_project_key: "p2" },
  ] };
  assert.deepEqual(projectPm(roster, { agent_name: "Aoi" }), { name: "Hikari", avatar: undefined });
  const dedicated = { ...roster, members: [...roster.members, { member_id: "d", name: "Dedicated", traits: { dedicated_pm: true } }] };
  assert.deepEqual(projectPm(dedicated, { agent_name: "Hikari" }), { name: "Dedicated", avatar: undefined });
  const reassigned = { ...roster, members: roster.members.map(member => ({ ...member, pm_project_key: member.member_id === "a" ? "p1" : member.pm_project_key === "p1" ? undefined : member.pm_project_key })) };
  assert.deepEqual(projectPm(reassigned, { agent_name: "Hikari" }), { name: "Aoi", avatar: { kind: "preset", preset: "owl" } });
  // A loaded ledger without a designation falls back to the running PM window.
  assert.deepEqual(projectPm({ project_key: "p1", revision: "1", members: [] }, { agent_name: "Aoi" }), { name: "Aoi", avatar: null });
  assert.deepEqual(projectPm({ project_key: "p1", revision: "1", members: [] }, null), { name: "", avatar: null });
});

// Issue #8012: on reload the PM window's catalog name painted first and the
// ledger's PM replaced it later. Until the ledger loads, the PM stays unnamed.
test("the PM stays unnamed until the ledger loads", async () => {
  const { projectPm } = await import("../app-chrome.js");
  assert.deepEqual(projectPm({ project_key: "p1", revision: null, members: [] }, { agent_name: "Hikari" }), { name: "", avatar: null });
  assert.deepEqual(projectPm(null, { agent_name: "Hikari" }), { name: "", avatar: null });
});
