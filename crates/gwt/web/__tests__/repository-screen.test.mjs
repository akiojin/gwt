/* SPEC #7007 (SPEC repository-browser-window FR-077..FR-097) — the
 * Branches screen: what it asks the backend, and how the answers show.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createRepositoryScreen } from "../repository-screen.js";
import { createUiStateStore } from "../ui-state-store.js";

// React commits a click's state change on a later task in this DOM.
const settle = async () => {
  for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve));
};

const branch = (name, extra = {}) => ({
  name, shared: false, upstream: null, upstream_gone: false, ahead: 0, behind: 0,
  updated: "2026-12-20 10:00:00 +0900", issue: null, worktree: null, agents: [], kept: "Not merged into origin/develop", ...extra,
});
const worktree = (place, name, extra = {}) => ({
  path: `/p/${place}`, place, branch: name, agents: [], kept: null, readable: true, ...extra,
});
const hana = { window_id: "tab-1::agent-1", name: "Hana" };
const VIEW = {
  path: "/p", base: "develop",
  branches: [
    branch("develop", { shared: true, upstream: "origin/develop", behind: 2, worktree: "/p/develop" }),
    branch("work/issue-12-export", { upstream: "origin/work/issue-12-export", ahead: 3, issue: 12, worktree: "/p/work/12" }),
    branch("work/issue-13", { upstream: "origin/work/issue-13", upstream_gone: true, issue: 13, worktree: "/p/work/13" }),
    branch("work/issue-14", { issue: 14, worktree: "/p/work/14", agents: [hana] }),
    branch("work/issue-9", { issue: 9, kept: null }),
  ],
  worktrees: [
    worktree("develop", "develop", { kept: "gwt works from this folder" }),
    worktree("work/12", "work/issue-12-export"),
    worktree("work/13", "work/issue-13"),
    worktree("work/14", "work/issue-14", { agents: [hana], kept: "In use by Hana" }),
    worktree("work/8", "work/issue-8", { kept: "Its folder is missing", readable: false }),
  ],
  github: [
    { name: "fix/login", author: "Aki Mori", updated: "2026-12-22 10:00:00 +0900", issue: null, merged: false },
    { name: "work/issue-21-notes", author: null, updated: "2026-12-02 10:00:00 +0900", issue: 21, merged: true },
  ],
  github_checked_at: "2026-12-26T05:02:00Z",
  auto_cleanup: { device: "off", project: null, repository_known: true, recent: [] },
};

function fixture({ sendResult = "sent", side } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const calls = { sent: [], issues: [], windows: [], started: [], cleanUps: [], copied: [] };
  const repliesModel = createUiStateStore({ reply: null });
  const screen = createRepositoryScreen({
    document, repliesModel, side,
    send: message => { calls.sent.push(message); return sendResult; },
    onOpenIssue: number => calls.issues.push(number),
    onOpenWindow: id => calls.windows.push(id),
    onStart: name => calls.started.push(name),
    onCleanUp: checked => calls.cleanUps.push(checked),
    copyText: async text => { if (page.copyFails) throw new Error("no clipboard"); calls.copied.push(text); },
    scheduleFrame: callback => { callback(); return () => {}; },
  });
  document.body.appendChild(screen.element);
  const page = {
    ...calls, document, screen,
    find: selector => document.querySelector(selector),
    text: selector => document.querySelector(selector)?.textContent ?? "",
    async reply(reply, request = calls.sent.at(-1)) {
      repliesModel.update(() => ({ reply: { kind: "repository", request_id: request.request_id, ...reply } }));
      await settle();
    },
    async event(event) { repliesModel.update(() => ({ reply: event })); await settle(); },
    async click(selector) { document.querySelector(selector).click(); await settle(); },
    async open(view = VIEW) {
      screen.reload();
      await page.reply({ reply: "view", view });
    },
    async choose(value) {
      const select = document.querySelector("[data-repo-auto] select");
      for (const option of select.querySelectorAll("option")) option.selected = option.getAttribute("value") === value;
      Object.defineProperty(select, "value", { configurable: true, value });
      const props = Object.keys(select).find(key => key.startsWith("__reactProps$"));
      select[props].onChange({ target: { value } });
      await settle();
    },
  };
  return page;
}

test("the screen lists branches and worktrees and reads only when asked", async () => {
  const page = fixture();
  assert.equal(page.sent.length, 0, "nothing is read before the screen opens");
  await page.open();
  assert.deepEqual(page.sent.map(({ kind, action }) => [kind, action]), [["repository", "load"], ["repository", "list_files"]]);
  assert.equal(page.sent[1].worktree, "/p/develop");

  assert.match(page.text(".repo-screen__header"), /on this computer/);
  const row = name => page.text(`[data-repo-branch="${name}"]`);
  assert.match(row("develop"), /Shared branch.*Last commit Dec 20, 2026.*origin\/develop.*↑0 ↓2.*Start here/);
  assert.match(row("work/issue-12-export"), /↑3 ↓0#12Continue/);
  assert.match(row("work/issue-13"), /Upstream is gone—/);
  assert.match(row("work/issue-9"), /No worktree.*No upstream \(not pushed yet\)/);
  const place = name => page.text(`[data-repo-worktree="${name}"]`);
  assert.match(place("work/issue-12-export"), /work\/12.*No agent is using it.*Merged$/);
  assert.match(place("work/issue-14"), /Hana.*In use by Hana/);
  assert.doesNotMatch([...page.document.querySelectorAll("[data-repo-worktree]")].map(node => node.textContent).join(), /safe|can be cleaned/i, "nothing unchecked is called safe");

  // Only what the listing found no reason to keep can be picked.
  assert.deepEqual([...page.document.querySelectorAll("[data-repo-pick]")].map(input => input.dataset.repoPick),
    ["work/issue-9", "work/issue-12-export", "work/issue-13"]);
  await new Promise(resolve => setTimeout(resolve, 150));
  assert.equal(page.sent.length, 2, "an open screen does not poll");
  page.screen.dispose();
});

test("a row leads to its task, its conversation, a start and its files", async () => {
  const page = fixture();
  await page.open();
  assert.doesNotMatch(page.document.body.textContent, /\bissues?\b(?!-)/i, "a person reads the word Task (gui-full-refresh, names)");
  await page.click('[data-repo-branch="work/issue-12-export"] [aria-label="Open task #12"]');
  await page.click('[data-repo-branch="work/issue-14"] [data-repo-conversation]');
  await page.click('[data-repo-branch="develop"] [data-repo-start]');
  assert.deepEqual([page.issues, page.windows, page.started], [[12], ["tab-1::agent-1"], ["develop"]]);
  assert.equal(page.sent.length, 2, "opening the launch screen starts nothing by itself");

  await page.click('[data-repo-worktree="work/issue-13"] .repo-screen__open');
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).worktree, page.sent.at(-1).directory], ["list_files", "/p/work/13", ""]);
  assert.match(page.text('[data-repo-branch="work/issue-13"]'), /Showing files/);
  assert.equal(page.find('[data-repo-worktree="work/issue-8"] .repo-screen__open'), null, "a missing folder has no files");
  page.screen.dispose();
});

test("the PM's own branch is named as such, starts nothing and is not the first place shown", async () => {
  const page = fixture();
  await page.open({ ...VIEW,
    branches: [branch("pm/resident", { pm: true, worktree: "/p/pm", kept: "The PM's own branch" }), ...VIEW.branches],
    worktrees: [worktree("pm", "pm/resident", { pm: true, kept: "The PM works from this folder" }), ...VIEW.worktrees] });
  assert.equal(page.sent.at(-1).worktree, "/p/develop");
  assert.match(page.text('[data-repo-branch="pm/resident"]'), /The PM's own/);
  assert.equal(page.find('[data-repo-branch="pm/resident"] [data-repo-start]'), null);
  assert.match(page.text('[data-repo-worktree="pm/resident"]'), /The PM works from this folder/);
  await page.click('[data-repo-branch="pm/resident"] .repo-screen__open');
  assert.equal(page.sent.at(-1).worktree, "/p/pm", "its files can still be read");
  page.screen.dispose();
});

test("a file asked for by another screen opens in its worktree, with its folders", async () => {
  const page = fixture();
  page.screen.element.hidden = true;
  page.screen.showFile({ worktree: "/real/work/12", branch: "work/issue-12-export", path: "src/export/csv.ts" });
  assert.equal(page.sent.length, 0, "a closed screen reads once it opens");
  page.screen.element.hidden = false;
  await page.open();
  assert.deepEqual(page.sent.slice(1).map(({ action, worktree: at, directory, path }) => [action, at, directory ?? path]), [
    ["list_files", "/p/work/12", ""], ["list_files", "/p/work/12", "src"],
    ["list_files", "/p/work/12", "src/export"], ["read_file", "/p/work/12", "src/export/csv.ts"],
  ], "a path written differently is found by its branch, and no other worktree is read");
  const [, root, src, inner, file] = page.sent;
  await page.reply({ reply: "files", entries: [{ name: "csv.ts", path: "src/export/csv.ts", directory: false }], truncated: false }, inner);
  await page.reply({ reply: "files", entries: [{ name: "export", path: "src/export", directory: true }], truncated: false }, src);
  await page.reply({ reply: "files", entries: [{ name: "src", path: "src", directory: true }], truncated: false }, root);
  await page.reply({ reply: "file", content: { state: "text", text: "a\nb\n" } }, file);
  assert.equal(page.find('[data-repo-file="src/export/csv.ts"]').getAttribute("aria-current"), "true");
  assert.match(page.text(".repo-screen__file-head"), /src\/export\/csv\.ts2 lines/);

  // Another file of the same worktree: the open folders stay on screen.
  const count = page.sent.length;
  page.screen.showFile({ worktree: "/p/work/12", branch: "", path: "README.md" });
  assert.equal(page.sent.length, count + 1, "an open screen reads the repository again");
  await page.reply({ reply: "view", view: VIEW });
  assert.deepEqual(page.sent.slice(count + 1).map(({ action }) => action), ["list_files", "read_file"]);
  assert.ok(page.find('[data-repo-file="src/export/csv.ts"]'));
  page.screen.dispose();
});

test("a file whose worktree is gone says so, and a failed read can be tried again", async () => {
  const page = fixture();
  page.screen.showFile({ worktree: "/p/work/12", branch: "", path: "a.ts" });
  await page.reply({ reply: "refused", message: "Git failed." });
  await page.click("[data-repo-refresh]");
  await page.reply({ reply: "view", view: VIEW });
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).path], ["read_file", "a.ts"]);

  page.screen.showFile({ worktree: "/p/work/8", branch: "work/issue-8", path: "b.ts" });
  await page.reply({ reply: "view", view: VIEW });
  assert.match(page.text(".repo-screen__viewer"), /b\.ts.*The worktree this file is in can't be read anymore/);
  assert.equal(page.sent.at(-1).action, "load", "nothing is read from another worktree instead");
  page.screen.dispose();
});

test("a cleanup is checked first, and what would stay is told apart", async () => {
  const page = fixture();
  await page.open();
  await page.click("[data-repo-select-merged]");
  await page.click('[data-repo-pick="work/issue-9"]');
  // FR-098: the button is one bar of the screen, not a part of either list.
  const bar = page.find("[data-repo-picked]");
  assert.equal(bar.parentElement.className, "repo-screen");
  assert.match(bar.textContent, /^3 selectedClear selectionClean up 3…$/);
  assert.equal(page.find("[data-repo-select-merged]"), null);
  await page.click("[data-repo-clean-up]");
  const asked = page.sent.at(-1);
  assert.deepEqual([asked.action, asked.branches], ["check_cleanup", ["work/issue-12-export", "work/issue-13", "work/issue-9"]]);
  assert.match(page.text("[data-repo-clean-up]"), /Checking 1 of 3/);
  await page.click("[data-repo-clean-up]");
  assert.equal(page.sent.at(-1), asked, "a check runs once");

  await page.reply({ reply: "cleanup_check", branch: "work/issue-12-export", kept: null, index: 1, total: 3 }, asked);
  assert.match(page.text("[data-repo-clean-up]"), /Checking 2 of 3/);
  await page.reply({ reply: "cleanup_check", branch: "work/issue-13", kept: "uncommitted changes: a.txt", index: 2, total: 3 }, asked);
  assert.equal(page.cleanUps.length, 0, "the dialog waits for every answer");
  await page.reply({ reply: "cleanup_check", branch: "work/issue-9", kept: null, index: 3, total: 3 }, asked);
  assert.deepEqual(page.cleanUps, [{
    base: "develop",
    ready: [{ branch: "work/issue-12-export", pushed: true }, { branch: "work/issue-9", pushed: false }],
    kept: [{ branch: "work/issue-13", reason: "uncommitted changes: a.txt" }],
  }]);
  page.screen.dispose();
});

test("a finished cleanup reads the repository again only while the screen is open", async () => {
  const page = fixture();
  await page.open();
  const finished = { kind: "branch_cleanup_result", id: "repository-screen", operation_id: "op", results: [] };
  const loads = () => page.sent.filter(({ action }) => action === "load").length;
  await page.event(finished);
  assert.equal(loads(), 2);
  page.screen.element.hidden = true;
  await page.event(finished);
  assert.equal(loads(), 2, "a closed screen reads when it opens");
  page.screen.dispose();
});

test("an older answer, a refusal and a lost connection never leave the screen waiting", async () => {
  const page = fixture();
  await page.open();
  page.screen.reload();
  const older = page.sent.at(-1);
  page.screen.reload();
  await page.reply({ reply: "view", view: { ...VIEW, branches: [] } }, older);
  assert.match(page.text('[data-repo-branch="develop"]'), /develop/, "a superseded answer is dropped");
  await page.reply({ reply: "refused", message: "git failed" });
  assert.match(page.text("[role=alert]"), /git failed/);
  assert.match(page.text("[data-repo-refresh]"), /Try again/);
  assert.match(page.text('[data-repo-branch="develop"]'), /develop/, "the earlier list stays");

  await page.click("[data-repo-select-merged]");
  await page.click("[data-repo-clean-up]");
  page.screen.updateConnection(false);
  await settle();
  assert.match(page.text("[data-repo-clean-up]"), /Clean up 2/);
  assert.match(page.text("[data-repo-picked]"), /connection was lost/, "what went wrong stands beside the button");
  assert.match(page.document.body.textContent, /connection was lost/);
  const before = page.sent.length;
  page.screen.updateConnection(true);
  assert.equal(page.sent.length, before, "nothing was being read");
  page.screen.reload();
  page.screen.updateConnection(false);
  page.screen.updateConnection(true);
  assert.equal(page.sent.at(-1).action, "load", "a read that was cut off runs again");
  page.screen.dispose();

  const offline = fixture({ sendResult: "unavailable" });
  offline.screen.reload();
  await settle();
  assert.match(offline.text("[role=alert]"), /Not connected/);
  offline.screen.dispose();
});

test("folders open one level at a time and a file shows its text or the reason", async () => {
  const page = fixture();
  await page.open();
  await page.reply({ reply: "files", truncated: false, entries: [
    { name: "src", path: "src", directory: true }, { name: "README.md", path: "README.md", directory: false },
  ] });
  await page.click('[data-repo-file="src"]');
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).directory], ["list_files", "src"]);
  await page.reply({ reply: "files", truncated: false, entries: [{ name: "main.rs", path: "src/main.rs", directory: false }] });
  const asked = page.sent.length;
  await page.click('[data-repo-file="src"]');
  assert.equal(page.find('[data-repo-file="src/main.rs"]'), null);
  await page.click('[data-repo-file="src"]');
  assert.ok(page.find('[data-repo-file="src/main.rs"]'));
  assert.equal(page.sent.length, asked, "a folder already read is not read again");

  await page.click('[data-repo-file="src/main.rs"]');
  const first = page.sent.at(-1);
  await page.click('[data-repo-file="README.md"]');
  await page.reply({ reply: "file", content: { state: "text", text: "old" } }, first);
  assert.match(page.text(".repo-screen__viewer"), /Loading/, "the answer for the file left behind is dropped");
  await page.reply({ reply: "file", content: { state: "text", text: "# Title\n<b>\n" } });
  assert.equal(page.text(".repo-screen__numbers"), "1\n2");
  assert.equal(page.text(".repo-screen__text"), "# Title\n<b>\n");
  assert.match(page.text(".repo-screen__file-head"), /README\.md2 lines/);
  await page.click(".repo-screen__file-head button");
  assert.deepEqual(page.copied, ["README.md"]);
  assert.match(page.text(".repo-screen__file-head"), /Path copied/);

  for (const [content, shown] of [
    [{ state: "denied" }, /not shown.*secrets/], [{ state: "binary" }, /cannot be shown as text/],
    [{ state: "too_large", bytes: 7 * 1048576 }, /too large.*7\.0 MB/], [{ state: "missing" }, /no longer there/],
  ]) {
    await page.click('[data-repo-file="README.md"]');
    await page.reply({ reply: "file", content });
    assert.match(page.text(".repo-screen__viewer"), shown);
  }
  page.screen.dispose();
});

test("the automatic cleanup is off until it is chosen and confirmed", async () => {
  const page = fixture();
  await page.open({ ...VIEW, auto_cleanup: { ...VIEW.auto_cleanup, recent: [
    { at: "2026-12-20T10:00:00Z", issue: 3, worktree: "/p/work/3", branch: "work/issue-3", outcome: "kept", reason: "unrecognized local files: .env" },
  ] } });
  assert.match(page.text("[data-repo-auto] option"), /Follow this computer \(off\)/);
  assert.match(page.text(".repo-screen__recent"), /Keptwork\/issue-3.*unrecognized local files: \.env/);
  const before = page.sent.length;
  await page.choose("auto");
  assert.equal(page.sent.length, before, "nothing is saved before it is confirmed");
  await page.click("[data-repo-auto-confirm] button:not(.repo-screen__primary)");
  assert.equal(page.find("[data-repo-auto-confirm]"), null);
  await page.choose("auto");
  await page.click("[data-repo-auto-confirm] .repo-screen__primary");
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).mode], ["set_auto_cleanup", "auto"]);
  await page.reply({ reply: "auto_cleanup", auto_cleanup: { ...VIEW.auto_cleanup, project: "auto" } });
  assert.equal(page.find("[data-repo-auto]").dataset.repoAuto, "auto");
  await page.choose("");
  assert.equal(page.sent.at(-1).mode, null, "following the computer removes the project's own choice");
  page.screen.dispose();
});

test("a long list starts with fifty rows and counts them all", async () => {
  const page = fixture();
  const many = Array.from({ length: 130 }, (_, index) => branch(`work/issue-${index + 100}`));
  await page.open({ ...VIEW, branches: many });
  assert.equal(page.document.querySelectorAll("[data-repo-branch]").length, 50);
  assert.match(page.text(".repo-screen__more"), /Show all 130/);
  await page.click(".repo-screen__more");
  assert.equal(page.document.querySelectorAll("[data-repo-branch]").length, 130);
  page.screen.dispose();
});

test("branches that are only on GitHub can be started here", async () => {
  const page = fixture();
  await page.open();
  assert.match(page.text(".repo-screen__github"), /On GitHub only2.*Last checked Dec 26, (2026, )?\d\d:\d\d\./);
  assert.match(page.text('[data-repo-github="fix/login"]'), /^fix\/loginAki Mori · Last commit Dec 22, 2026Start here$/);
  assert.match(page.text('[data-repo-github="work/issue-21-notes"]'), /Merged.*Last commit Dec 2, 2026.*#21.*Start here/);
  await page.click('[data-repo-github="work/issue-21-notes"] [aria-label="Open task #21"]');
  const sent = page.sent.length;
  await page.click('[data-repo-github="fix/login"] [data-repo-start]');
  assert.deepEqual([page.issues, page.started], [[21], ["fix/login"]]);
  assert.equal(page.sent.length, sent, "opening the launch screen starts nothing by itself");
  page.screen.dispose();
});

test("GitHub is asked only when a person checks, and a failed check keeps the list", async () => {
  const page = fixture();
  await page.open({ ...VIEW, github: [], github_checked_at: null });
  assert.match(page.text(".repo-screen__github"), /It is not known when GitHub was last checked.*no other branches/);
  assert.deepEqual(page.sent.map(({ action }) => action), ["load", "list_files"]);

  await page.click("[data-repo-check-github]");
  const asked = page.sent.at(-1);
  assert.equal(asked.action, "check_github");
  assert.match(page.text("[data-repo-check-github]"), /Checking GitHub…/);
  await page.click("[data-repo-check-github]");
  assert.equal(page.sent.at(-1), asked, "a check runs once");
  // A read under way during the check may be older than it: it is read again.
  page.screen.reload();
  const older = page.sent.at(-1);
  await page.reply({ reply: "view", view: VIEW }, asked);
  assert.equal(page.sent.at(-1).action, "load");
  assert.notEqual(page.sent.at(-1), older);
  await page.reply({ reply: "view", view: { ...VIEW, github: [] } }, older);
  assert.ok(page.find('[data-repo-github="fix/login"]'), "the older answer is dropped");
  await page.reply({ reply: "view", view: VIEW });
  assert.equal(page.find("[data-repo-refresh]").disabled, false);

  await page.click("[data-repo-check-github]");
  await page.reply({ reply: "refused", message: "GitHub could not be reached." });
  assert.match(page.text(".repo-screen__github [role=alert]"), /could not be reached/);
  assert.ok(page.find('[data-repo-github="fix/login"]'));
  assert.match(page.text("[data-repo-check-github]"), /Check GitHub/);
  page.screen.dispose();
});

test("a project without a repository on origin has no GitHub part", async () => {
  const page = fixture();
  await page.open({ ...VIEW, github: [], auto_cleanup: { ...VIEW.auto_cleanup, repository_known: false } });
  assert.equal(page.find(".repo-screen__github"), null);
  page.screen.dispose();
});

test("an agent in a worktree shows what its task does now", async () => {
  const agent = VIEW.worktrees.flatMap(worktree => worktree.agents)[0];
  const side = createUiStateStore({ tasks: [{ windowId: agent.window_id, state: "waiting", stateLabel: "Waiting for you" }], more: [] });
  const page = fixture({ side });
  await page.open();
  assert.match(page.text(".repo-screen__cell-agents .task-mark"), /Waiting for you/);
  side.update(() => ({ tasks: [], more: [{ windowId: agent.window_id, state: "running", stateLabel: "Running" }] }));
  await settle();
  assert.equal(page.find(".repo-screen__cell-agents .task-mark").dataset.state, "running");
});

test("the changes gwt set aside are listed with the command that brings one back", async () => {
  const page = fixture();
  await page.open();
  assert.equal(page.find("[data-repo-saved]"), null, "nothing set aside, nothing shown");

  const copy = {
    branch: "work/issue-31", saved_at: "2026-12-26T10:15:30Z", commit: "c0ffee", based_on: "0123456789abcdef",
    files: ["src/a.rs", "資料.txt"], file_count: 25, restore: "git branch recovered/work/issue-31-x c0ffee",
  };
  await page.open({ ...VIEW, saved_work: { total: 32, copies: [copy] } });
  const section = page.text("[data-repo-saved]");
  assert.match(section, /^Saved before a cleanup32/);
  assert.match(section, /work\/issue-31Saved Dec 26, .*, on top of 012345678925 files changed/);
  assert.match(section, /src\/a\.rs資料\.txtand 23 more/);
  assert.match(section, /The latest 1 of 32 are listed\./);
  assert.doesNotMatch(section, /delete(?!s them)|remove(?!d their)/i, "it only shows and copies");
  const asked = page.sent.length;
  await page.click("[data-repo-restore]");
  assert.deepEqual(page.copied, [copy.restore]);
  assert.match(page.text("[data-repo-saved-copy] [role=status]"), /^Command copied\.$/);
  assert.equal(page.sent.length, asked, "the backend changes nothing");
  assert.equal(page.find(".repo-screen__saved-command"), null);

  page.copyFails = true;
  await page.click("[data-repo-restore]");
  assert.match(page.text("[data-repo-saved-copy] [role=status]"), /could not be copied/);
  assert.equal(page.text(".repo-screen__saved-command"), copy.restore, "the command can still be taken by hand");

  await page.open({ ...VIEW, saved_work: { total: 1, copies: [copy] } });
  assert.equal(page.text("[data-repo-saved-copy] [role=status]"), "", "a new read starts without the old answer");
  await page.open({ ...VIEW, saved_work: null });
  assert.match(page.text("[data-repo-saved] [role=alert]"), /could not be read/);
});
