// Opening a project for the first time (first-run-setup FR-024 to FR-031).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { mountHubApp } from "../hub-app.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const KEY = "0123456789abcdef";
const found = {
  repository: "example/library-desk", can_write: true, base_branch: "main", required_checks: 2, force_push_refused: true,
  issues: { open: 9, more: false, outside: 2, unconfirmed: 0 }, instructions: ["AGENTS.md"],
};

function fixture(search = "?view=open") {
  const { document, window } = parseHTML(indexHtml);
  const sockets = [];
  const assigned = [];
  class FakeSocket {
    static OPEN = 1;
    constructor() { this.readyState = 0; this.handlers = {}; this.sent = []; sockets.push(this); }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    send(raw) { this.sent.push(JSON.parse(raw)); }
    deliver(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const win = Object.assign(window, {
    location: { href: `http://127.0.0.1:4545/${search}`, pathname: "/", assign: url => assigned.push(url) },
    WebSocket: FakeSocket,
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
    requestAnimationFrame: callback => { callback(); return 1; }, cancelAnimationFrame() {},
  });
  mountHubApp({ window: win, document });
  const socket = sockets[0];
  socket.readyState = 1;
  socket.handlers.open();
  const open = () => document.querySelector("[data-open-project]");
  const find = selector => open().querySelector(selector);
  const last = kind => socket.sent.filter(message => message.kind === kind).at(-1);
  const write = value => {
    const input = find("[data-open-input]");
    input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
    return input;
  };
  const type = value => {
    write(value).closest("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  };
  const answer = (inspection, extra = {}) => socket.deliver({ kind: "project_inspected", request_id: last("inspect_project").request_id, inspection, ...extra });
  return { document, socket, open, find, last, write, type, answer, assigned, press: selector => find(selector).click(), hub: () => document.querySelector("[data-hub]").dataset.hubView };
}

test("a repository is searched, looked into, copied and opened", () => {
  const { open, find, last, type, answer, socket, press, hub, assigned } = fixture();
  assert.equal(hub(), "open");
  type("library");
  assert.deepEqual(last("github_repository_search"), { kind: "github_repository_search", query: "library" });
  socket.deliver({ kind: "github_repository_search_results", query: "library", repositories: [{ full_name: "example/library-desk", description: "Lending", url: "https://github.com/example/library-desk" }] });
  press("[data-open-results] button");
  assert.equal(last("inspect_project").repository, "example/library-desk");
  assert.match(open().textContent, /Nothing has changed/);
  assert.equal(last("clone_project_start"), undefined);
  answer(found, { clone_parent: "/home/dev/Workspace" });
  assert.match(find('[data-open-row="base"]').textContent, /main/);
  assert.match(find('[data-open-row="place"]').textContent, /\/home\/dev\/Workspace\/library-desk/);
  // bug-report-sheet FR-014: automatic work also publishes gwt's own reports.
  assert.match(find('[data-open-row="auto"]').textContent, /merged after the Project Manager confirms them.*reports about problems in gwt itself are sent .* without asking you\. Anyone can read them/);
  assert.match(open().textContent, /2 issues by people who cannot write to the repository/);
  press("[data-open-start]");
  assert.deepEqual(last("clone_project_start"), { kind: "clone_project_start", url: "https://github.com/example/library-desk", parent_path: "/home/dev/Workspace" });
  // FR-050: what it does now, and what comes next.
  const steps = () => [...find("[data-open-steps]").querySelectorAll("li")].map(step => step.dataset.state);
  assert.equal(find("[data-open-start]"), null);
  assert.deepEqual(steps(), ["running", "next"]);
  socket.deliver({ kind: "clone_project_progress", message: "Opening the project..." });
  assert.deepEqual(steps(), ["done", "running"]);
  socket.deliver({ kind: "clone_project_done", project_key: KEY, workspace_home: "/home/dev/Workspace/library-desk" });
  assert.deepEqual(assigned, [`/p/${KEY}?view=chat`]);
});

test("typing on while a search runs still shows what that search found", () => {
  const { open, find, type, write, socket } = fixture();
  const found = query => socket.deliver({ kind: "github_repository_search_results", query, repositories: [{ full_name: `example/${query}`, url: `https://github.com/example/${query}` }] });
  type("library");
  write("library-desk");
  found("library");
  assert.match(find("[data-open-results]").textContent, /example\/library/);
  assert.doesNotMatch(open().textContent, /Searching…/);
  assert.equal(find("[data-open-input]").value, "library-desk");
  type("third");
  write("third-one");
  socket.deliver({ kind: "github_repository_search_error", query: "third", message: "GitHub did not answer." });
  assert.match(find("[data-open-error]").textContent, /GitHub did not answer/);
});

// first-run-setup FR-047: the person's own repositories are there before anything is typed.
test("your own repositories are listed at once, and the ones here open as they are", () => {
  const { open, find, last, type, socket, press, assigned, document } = fixture();
  assert.deepEqual(last("github_repository_search"), { kind: "github_repository_search", query: "" });
  assert.match(open().textContent, /Reading your repositories/);
  const repository = (name, more) => ({ full_name: name, url: `https://github.com/${name}`, ...more });
  socket.deliver({ kind: "github_repository_search_results", query: "", repositories: [
    repository("me/garden", { project_key: KEY, open: true, visibility: "private", updated_at: new Date(Date.now() - 2 * 86_400_000).toISOString() }),
    repository("me/kitchen", { project_key: "fedcba9876543210" }), repository("me/atlas", { description: "Maps of gardens" })] });
  const rows = () => [...find("[data-open-results]").querySelectorAll("button")].map(row => row.textContent);
  assert.deepEqual(rows(), ["me/gardenOpenprivate · changed 2 days ago", "me/kitchenOn this computer", "me/atlasMaps of gardens"]);
  const input = find("[data-open-input]");
  input.value = "garden";
  input.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  assert.equal(rows().length, 2);
  type("nothing");
  assert.equal(last("github_repository_search").query, "nothing");
  socket.deliver({ kind: "github_repository_search_results", query: "nothing", repositories: [] });
  assert.match(find("[data-open-results]").textContent, /No repository matches/);
  input.value = "";
  input.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  press("[data-open-results] button");
  assert.deepEqual(assigned, [`/p/${KEY}?view=chat`]);
  assert.equal(last("inspect_project"), undefined);
});

test("your own repositories that could not be read say why, and a search still works", () => {
  const { find, last, type, socket } = fixture();
  socket.deliver({ kind: "github_repository_search_error", query: "", message: "Sign in to GitHub first." });
  assert.match(find("[data-open-results]").textContent, /could not be read: Sign in to GitHub first/);
  type("library");
  assert.equal(last("github_repository_search").query, "library");
});

// first-run-setup FR-052: asked once, answered by the person, and nothing opens before.
test("gwt asks once whether the files of a new project are trusted", () => {
  const { find, last, type, answer, press, document } = fixture("?view=open&from=url");
  const look = extra => { type("https://github.com/example/library-desk"); answer(found, { clone_parent: "/home/dev/Workspace", ...extra }); };
  const choose = id => find(`[data-open-trust] input[value="${id}"]`).dispatchEvent(new document.defaultView.Event("click", { bubbles: true }));
  look({ asks_trust: true });
  assert.match(find("[data-open-trust]").textContent, /Do you trust the files.*run on this computer without asking.*this project only/);
  assert.equal(find("[data-open-trust] input[checked]"), null);
  assert.equal(find("[data-open-start]").disabled, true);
  choose("no");
  assert.equal(find("[data-open-start]").disabled, false);
  choose("yes");
  press("[data-open-start]");
  assert.equal(last("clone_project_start").trusts_files, true);

  const other = fixture("?view=open&from=url");
  other.type("https://github.com/example/library-desk");
  other.answer(found, { clone_parent: "/home/dev/Workspace", asks_trust: true });
  other.find('[data-open-trust] input[value="no"]').dispatchEvent(new other.document.defaultView.Event("click", { bubbles: true }));
  other.press("[data-open-start]");
  assert.equal(other.last("clone_project_start").trusts_files, false);

  // A yes for one project is not one for the next.
  const next = fixture("?view=open&from=url");
  const pick = name => { next.type(`https://github.com/example/${name}`); next.answer(found, { clone_parent: "/home/dev/Workspace", asks_trust: true }); };
  pick("library-desk");
  next.find('[data-open-trust] input[value="yes"]').dispatchEvent(new next.document.defaultView.Event("click", { bubbles: true }));
  next.press("[data-setup-back]");
  pick("garden");
  assert.equal(next.find("[data-open-start]").disabled, true);
  // One that is not asked about says nothing.
  next.press("[data-setup-back]");
  next.type("https://github.com/example/known");
  next.answer(found, { clone_parent: "/home/dev/Workspace" });
  assert.equal(next.find("[data-open-trust]"), null);
  next.press("[data-open-start]");
  assert.equal("trusts_files" in next.last("clone_project_start"), false);
});

// FR-047: what a project does by itself is decided before it opens.
test("a new project can open stopped, and one from before keeps how it was left", () => {
  const { find, last, type, answer, press } = fixture("?view=open&from=url");
  type("https://github.com/example/library-desk");
  answer(found, { clone_parent: "/w" });
  const auto = find("[data-open-auto]");
  assert.equal(auto.checked, true);
  auto.checked = false;
  auto.click();
  assert.match(find('[data-open-row="auto"]').textContent, /opens stopped.*until you press Start/);
  press("[data-open-start]");
  assert.equal(last("clone_project_start").stopped, true);

  const before = fixture("?view=open&from=folder");
  before.type("/home/dev/kondate-memo");
  before.answer({ ...found, folder: { shape: "ready" } }, { runs: false });
  assert.ok(!before.find("[data-open-auto]"));
  assert.match(before.find('[data-open-row="auto"]').textContent, /It is stopped/);
});

// FR-049.
test("folders beside the projects can be picked, and only a path is looked into", () => {
  const { find, last, type, socket, assigned } = fixture("?view=open&from=folder");
  assert.ok(last("find_project_folders"));
  assert.equal(last("github_repository_search"), undefined, "only the list in view is read");
  assert.equal(find("[data-open-results]"), null);
  socket.deliver({ kind: "project_folders", folders: [
    { name: "recipe-box", path: "/home/dev/recipe-box", updated_at: new Date(Date.now() - 2 * 86_400_000).toISOString() },
    { name: "garden", path: "/home/dev/garden", project_key: KEY },
    { name: "orchard", path: "/home/dev/orchard", project_key: KEY, asks_trust: true },
  ] });
  const rows = () => [...find("[data-open-results]").querySelectorAll("button")];
  assert.deepEqual(rows().map(row => row.textContent), ["recipe-box/home/dev/recipe-box · changed 2 days ago", "gardenOn this computer/home/dev/garden", "orchardOn this computer/home/dev/orchard"]);
  type("reci");
  assert.equal(last("inspect_project"), undefined);
  assert.equal(find("[data-open-submit]").disabled, true);
  assert.equal(rows().length, 1);
  rows()[0].click();
  assert.equal(last("inspect_project").path, "/home/dev/recipe-box");
  find("[data-open-cancel]").click();
  type("");
  rows()[1].click();
  assert.deepEqual(assigned, [`/p/${KEY}?view=chat`]);
  // The person took back that they trust this one: it is asked about first.
  rows()[2].click();
  assert.equal(last("inspect_project").path, "/home/dev/orchard");
  assert.equal(assigned.length, 1);
});

// FR-050.
test("looking inside says which part it reads now", () => {
  const { find, last, type, socket } = fixture("?view=open&from=url");
  type("https://github.com/example/library-desk");
  const steps = () => [...find("[data-open-steps]").querySelectorAll("li")].map(step => step.dataset.state);
  assert.deepEqual(steps(), ["running", "next", "next"]);
  const at = step => socket.deliver({ kind: "project_inspection_step", request_id: last("inspect_project").request_id, step });
  at("branches");
  assert.deepEqual(steps(), ["done", "running", "next"]);
  at("tasks");
  assert.deepEqual(steps(), ["done", "done", "running"]);
  socket.deliver({ kind: "project_inspection_step", request_id: "open-view-other", step: "source" });
  assert.deepEqual(steps(), ["done", "done", "running"], "another look says nothing here");
});

test("an address that is not a GitHub repository is refused in place", () => {
  const { find, last, type } = fixture("?view=open&from=url");
  type("https://example.com/library");
  assert.match(find("[data-open-error]").textContent, /not the address of a GitHub repository/);
  assert.equal(last("inspect_project"), undefined);
  type("https://github.com/example/library-desk.git");
  assert.equal(last("inspect_project").repository, "example/library-desk");
});

test("what could not be read is said, never shown as none", () => {
  const { open, type, answer } = fixture("?view=open&from=url");
  type("https://github.com/example/library-desk");
  answer({ repository: "example/library-desk", can_write: true, base_branch: "main" });
  assert.match(open().textContent, /No task starts by itself yet: the checks GitHub requires before a merge could not be read/);
  assert.equal((open().textContent.match(/Could not be read/g) || []).length, 3);
});

// first-run-setup FR-027: required checks alone do not let a task start by itself.
test("a branch that allows force pushes says why nothing starts by itself", () => {
  const opened = refused => {
    const { type, answer, open } = fixture("?view=open&from=url");
    type("https://github.com/example/library-desk");
    answer({ ...found, force_push_refused: refused });
    return open().textContent;
  };
  assert.match(opened(false), /No task starts by itself yet: GitHub allows force pushes to this branch\..*Force pushes\s*Allowed/s);
  assert.match(opened(undefined), /gwt could not check whether GitHub blocks force pushes/);
});

test("a repository without write access opens for talking only", () => {
  const { open, type, answer, find } = fixture("?view=open&from=url");
  type("https://github.com/example/tide-clock");
  answer({ ...found, repository: "example/tide-clock", can_write: false }, { clone_parent: "/w" });
  assert.match(open().textContent, /can be opened to talk about it/);
  assert.match(find('[data-open-row="auto"]').textContent, /Not available/);
  assert.doesNotMatch(open().textContent, /reports about problems/, "nothing is sent where nothing runs by itself");
  assert.equal(find("[data-open-start]").disabled, false);
});

test("a checkout says its layout changes, and the project's page asks again", () => {
  const { open, type, answer, press, last, socket, assigned } = fixture("?view=open&from=folder");
  type("/home/dev/kondate-memo/");
  assert.equal(last("inspect_project").path, "/home/dev/kondate-memo");
  answer({ ...found, folder: { shape: "checkout", uncommitted: 3, space: { needed_bytes: 4e8, free_bytes: 182e9 } } });
  assert.match(open().textContent, /asks you once more before that, makes a backup/);
  assert.match(open().textContent, /400 MB needed, 182\.0 GB free/);
  press("[data-open-start]");
  const request = last("reopen_recent_project");
  assert.equal(request.path, "/home/dev/kondate-memo");
  socket.deliver({ kind: "project_opened", project_key: KEY, title: "kondate-memo", request_id: request.request_id });
  assert.deepEqual(assigned, [`/p/${KEY}`]);
});

test("too little space stops the start and names both sizes", () => {
  const { find, type, answer } = fixture("?view=open&from=folder");
  type("/home/dev/photo-archive");
  answer({ ...found, folder: { shape: "checkout", space: { needed_bytes: 38.2e9, free_bytes: 12.6e9 } } });
  assert.match(find("[data-open-warning]").textContent, /38\.2 GB.*12\.6 GB/);
  assert.equal(find("[data-open-start]").disabled, true);
  assert.ok(find("[data-open-again]"));
});

test("a locked work folder is named, and stops the change of layout", () => {
  const { find, type, answer } = fixture("?view=open&from=folder");
  type("/home/dev/photo-archive");
  answer({ ...found, folder: { shape: "checkout", locked: ["/home/dev/photo-fix"], space: { needed_bytes: 1, free_bytes: 2 } } });
  assert.match(find("[data-open-warning]").textContent, /locked \/home\/dev\/photo-fix.*git worktree unlock/);
  assert.equal(find("[data-open-start]").disabled, true);
  assert.ok(find("[data-open-again]"));
});

test("a taken place is said before the copy starts, and another one clears it", () => {
  const { find, type, answer, press, socket } = fixture("?view=open&from=url");
  type("https://github.com/example/library-desk");
  answer(found, { clone_parent: "/home/dev", clone_exists: true });
  assert.match(find("[data-open-warning]").textContent, /\/home\/dev\/library-desk already exists/);
  assert.equal(find("[data-open-start]").disabled, true);
  press('[data-open-row="place"] button');
  const chosen = { purpose: "clone_parent", request_id: "p1" };
  socket.deliver({ kind: "picker_started", ...chosen });
  socket.deliver({ kind: "picker_selected", ...chosen, path: "/home/dev/other" });
  assert.ok(!find("[data-open-warning]"));
  assert.equal(find("[data-open-start]").disabled, false);
});

// workspace-initialization FR-058 and AC-058.
test("a folder without Git is put under it first, where the person chose", () => {
  const { find, last, type, answer, press, document } = fixture("?view=open&from=folder");
  type("/home/dev/Haiku ノート");
  const record = { files: 14, more_left_out: 2, left_out: [{ path: ".env", why: "secret" }, { path: "node_modules/", why: "made_again" }] };
  answer({ folder: { shape: "no_git", first_record: record } });
  assert.match(find("h2").textContent, /not under Git yet/);
  assert.match(find('[data-open-row="record"]').textContent, /14 files/);
  const facts = find(".gwt-open__facts");
  assert.equal(facts.hasAttribute("open"), true, "a file that may hold a secret is shown at once");
  assert.match(facts.textContent, /Left out \(4\).*\.env.*password.*node_modules.*2 more files/s);
  assert.equal(last("put_under_git"), undefined, "nothing is made before the choice");

  const name = find("[data-open-github-name]");
  assert.equal(name.getAttribute("value"), "Haiku");
  const rename = value => { name.value = value; name.dispatchEvent(new document.defaultView.Event("input", { bubbles: true })); };
  rename("");
  assert.equal(find("[data-open-start]").disabled, true);
  rename("haiku-note");
  press("[data-open-start]");
  const { request_id: id, ...asked } = last("put_under_git");
  assert.deepEqual(asked, { kind: "put_under_git", path: "/home/dev/Haiku ノート", github_name: "haiku-note" });
  assert.equal(find("[data-open-start]").disabled, true);
  answer(undefined, { request_id: id, error: "GitHub already has a repository of yours named haiku-note. Choose another name." });
  assert.match(find("[data-open-error]").textContent, /Choose another name/);
  assert.equal(find("[data-open-github-name]").disabled, false);

  press('input[value="local"]');
  assert.equal(find("[data-open-github-name]"), null);
  press("[data-open-start]");
  assert.equal("github_name" in last("put_under_git"), false);
  answer({ base_branch: "main", folder: { shape: "checkout", uncommitted: 0 }, instructions: [] }, { request_id: last("put_under_git").request_id });
  assert.match(find("h2").textContent, /is ready to start/);
  assert.match(find('[data-open-row="auto"]').textContent, /only on this computer/);
  assert.equal(last("reopen_recent_project"), undefined, "opening it is still a press of its own");
});

test("a folder of many projects says why it is not started", () => {
  const { find, type, answer } = fixture("?view=open&from=folder");
  type("/home/dev");
  answer({ folder: { shape: "no_git", first_record: { files: 0, refused: "This folder holds more than one project. Choose the folder of one." } } });
  assert.match(find("[data-open-warning]").textContent, /Choose the folder of one/);
  assert.equal(find("[data-open-start]"), null);
  assert.equal(find("[data-open-keep]"), null);
});

test("a failed copy keeps the choice and links a project that is already here", () => {
  const { find, type, answer, press, socket } = fixture("?view=open&from=url");
  type("https://github.com/example/library-desk");
  answer(found, { clone_parent: "/w" });
  press("[data-open-start]");
  socket.deliver({ kind: "clone_project_error", message: "Repository is already registered.", existing_project_key: KEY });
  assert.match(find("[data-open-error]").textContent, /already registered/);
  assert.equal(find("[data-open-error] a").getAttribute("href"), `/p/${KEY}`);
  assert.equal(find("[data-open-start]").disabled, false);
});

// runtime-environment-model FR-021: a work project need not use a private plan.
const account = (id, name, tool) => ({ id, name, tool, tool_name: tool, service_name: tool, sign_in: "signed_in" });
const environment = (id, name, kind = "set", tool = id, accountId = id) => ({
  id, name, kind, account_id: accountId, account_name: name, via_tool: tool, via_tool_name: tool, runtime: {}, tool_installed: true, projects: [],
});
const computer = {
  accounts: [account("claude", "Private", "claude"), account("claude-2", "Work", "claude"), account("codex", "Codex", "codex")],
  environments: [environment("claude", "Claude Code"), environment("codex", "Codex")],
  pm: { saved: true, entries: [{ environment_id: "codex" }, { environment_id: "claude" }] },
};

// workspace-initialization FR-070 and AC-056.
test("another branch to start from is looked at before the project opens on it", () => {
  const { document, find, last, type, answer, socket, press } = fixture();
  const branches = ["develop", "main", "release/next"];
  type("library");
  socket.deliver({ kind: "github_repository_search_results", query: "library", repositories: [{ full_name: "example/library-desk" }] });
  press("[data-open-results] button");
  answer({ ...found, base_branch: "develop", branches }, { clone_parent: "/home/dev/Workspace" });
  const pick = () => find("[data-open-base]"), shown = () => pick().value, choose = name => {
    const options = [...pick().querySelectorAll("option")];
    for (const option of options) option.selected = false;
    options.find(option => option.textContent === name).selected = true;
    pick().dispatchEvent(new document.defaultView.Event("change", { bubbles: true }));
  };
  assert.deepEqual([...pick().querySelectorAll("option")].map(option => option.textContent), branches);
  choose("release/next");
  assert.equal(last("inspect_project").base_branch, "release/next");
  assert.equal(pick().disabled, true);
  assert.equal(find("[data-open-start]").disabled, true, "nothing starts before the answer");
  answer(undefined, { error: "This repository has no branch named release/next." });
  assert.match(find("[data-open-error]").textContent, /no branch named release\/next/);
  assert.equal(shown(), "develop", "what was there stays");

  choose("main");
  answer({ ...found, base_branch: "main", branches });
  assert.equal(Boolean(find("[data-open-error]")), false);
  assert.equal(shown(), "main");
  press("[data-open-start]");
  assert.equal(last("clone_project_start").base_branch, "main");
});

test("the accounts a project uses are chosen before it opens", () => {
  const { find, last, type, answer, socket, press } = fixture("?view=open&from=folder");
  assert.ok(last("get_execution_environments"));
  socket.deliver({ kind: "execution_environments", view: computer });
  type("/home/dev/client-work");
  answer(found);
  const row = () => find('[data-open-row="accounts"]');
  const start = () => {
    press("[data-open-start]");
    const request = last("reopen_recent_project");
    socket.deliver({ kind: "project_open_error", request_id: request.request_id, message: "Busy" });
    return request.accounts;
  };
  const mode = at => row().querySelectorAll('input[type="radio"]')[at].click();
  const box = id => row().querySelector(`label[data-account="${id}"] input`);
  assert.match(row().textContent, /Same as this computer · 3 accounts/);
  assert.equal(row().querySelector("input"), null);
  assert.equal(start(), undefined, "nothing chosen, nothing saved");

  press('[data-open-row="accounts"] button');
  mode(1);
  assert.match(row().textContent, /3 chosen/);
  box("claude").click();
  assert.deepEqual(start(), ["claude-2", "codex"]);
  box("claude-2").click();
  assert.equal(box("codex").disabled, true, "the last one stays");
  assert.deepEqual(start(), ["codex"]);
  mode(0);
  assert.equal(start(), undefined);
  mode(1);
  assert.deepEqual(start(), ["codex"], "the earlier choice comes back");
});

test("a project does not open on other accounts when the chosen ones are gone", () => {
  const { find, type, answer, socket, press } = fixture("?view=open&from=folder");
  const deliver = view => socket.deliver({ kind: "execution_environments", view });
  deliver(computer);
  type("/home/dev/client-work");
  answer(found);
  press('[data-open-row="accounts"] button');
  const row = () => find('[data-open-row="accounts"]');
  row().querySelectorAll('input[type="radio"]')[1].click();
  for (const id of ["claude", "claude-2"]) row().querySelector(`label[data-account="${id}"] input`).click();
  // The one that was chosen is deleted, and one or more others stay.
  for (const accounts of [computer.accounts.slice(0, 2), computer.accounts.slice(0, 1)]) {
    deliver({ ...computer, accounts, environments: computer.environments.slice(0, 1) });
    assert.equal(find("[data-open-start]").disabled, true);
    assert.match(find("[data-open-warning]").textContent, /accounts you chose for this project are gone/);
  }
  row().querySelectorAll('input[type="radio"]')[0].click();
  assert.equal(find("[data-open-start]").disabled, false);
});

test("nothing is asked with a single account, or for a project that chose before", () => {
  const { find, type, answer, socket } = fixture("?view=open&from=folder");
  socket.deliver({ kind: "execution_environments", view: { ...computer, accounts: computer.accounts.slice(2), environments: computer.environments.slice(1) } });
  type("/home/dev/garden");
  answer(found);
  assert.equal(find('[data-open-row="accounts"]'), null);
  socket.deliver({ kind: "execution_environments", view: computer });
  assert.ok(find('[data-open-row="accounts"]'));
  find("[data-setup-back]").click();
  type("/home/dev/garden");
  answer(found, { environments_chosen: true });
  assert.equal(find('[data-open-row="accounts"]'), null);
});
