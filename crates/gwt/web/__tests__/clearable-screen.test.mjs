/* SPEC repository-browser-window FR-100 to FR-109 — what can be cleared: what
 * the screen asks, one row at a time, and how the answers show. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createClearableScreen } from "../clearable-screen.js";
import { createUiStateStore } from "../ui-state-store.js";

const settle = async () => {
  for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve));
};
const worktree = (place, branch, kept = null) => ({ path: `/p/${place}`, place, branch, agents: [], kept, readable: true });
const VIEW = {
  path: "/p", base: "develop", branches: [], github: [],
  worktrees: [
    worktree("develop", "develop", "gwt works from this folder"),
    worktree("work/12", "work/issue-12"),
    worktree("work/13", "work/issue-13"),
  ],
};
const saved = (branch, commit) => ({ branch, commit, saved_at: "2026-12-11T09:40:00Z", files: ["notes.txt"], file_count: 1, restore: "git branch …" });
const SAVED = { total: 2, copies: [saved("work/issue-3", "aaa"), saved("work/issue-4", "bbb")] };
const PROJECTS = { total: 1, bytes: 2_000_000, manifest: "seen", projects: [{ id: "0000000000000001", folder: "~/gone/shop", last_used: "2026-03-01T00:00:00Z", bytes: 2_000_000 }] };

function fixture({ sendResult = "sent" } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const repliesModel = createUiStateStore({ reply: null });
  let backs = 0;
  const asked = [];
  const cleanups = [];
  const answers = { confirm: true };
  const screen = createClearableScreen({
    document, repliesModel, onBack: () => { backs += 1; },
    onCleanUp: checked => cleanups.push(checked),
    confirm: async (text, { title, action }) => { asked.push({ text, title, action }); return answers.confirm; },
    send: message => { sent.push(message); return sendResult; },
    scheduleFrame: callback => { callback(); return () => {}; },
  });
  document.body.appendChild(screen.element);
  const page = {
    document, screen, sent, asked, cleanups, answers,
    push: async event => { repliesModel.update(() => ({ reply: event })); await settle(); },
    backs: () => backs,
    actions: () => sent.map(({ action }) => action),
    text: selector => document.querySelector(selector)?.textContent ?? "",
    row: key => page.text(`[data-clearable="${key}"]`),
    async answer(action, reply) {
      const request = sent.findLast(message => message.action === action);
      repliesModel.update(() => ({ reply: { kind: "repository", request_id: request.request_id, ...reply } }));
      await settle();
    },
    async open(caches = []) {
      screen.setShown(true);
      await page.answer("load", { reply: "view", view: VIEW });
      await page.answer("build_caches", { reply: "build_caches", build_caches: { caches, free_bytes: 21_000_000_000 } });
    },
    async click(selector) { document.querySelector(selector).click(); await settle(); },
  };
  return page;
}

test("each folder is checked, then measured, and only the proven one is called clearable", async () => {
  const page = fixture();
  assert.equal(page.sent.length, 0, "nothing is read before the screen opens");
  await page.open();
  assert.deepEqual(page.actions(), ["load", "saved_work", "unused_projects", "clearing", "check_cleanup", "build_caches"]);
  assert.deepEqual(page.sent.at(-2).branches, ["work/issue-12"], "one folder at a time, and none the listing already keeps");
  assert.match(page.row("/p/work/12"), /Checking…/);
  assert.match(page.row("/p/work/13"), /Not checked yet/);
  assert.equal(page.document.querySelectorAll('[data-state="clear"]').length, 0);

  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-12", kept: null, index: 1, total: 1 });
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).worktree], ["measure_folder", "/p/work/12"]);
  await page.answer("measure_folder", { reply: "folder_size", size: { bytes: 1_250_000_000, build_cache: 0 } });
  assert.match(page.row("/p/work/12"), /1\.3 GBCan be cleared/);
  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-13", kept: "uncommitted changes: a.txt", index: 1, total: 1 });
  assert.equal(page.sent.at(-1).action, "check_cleanup", "a folder that stays is not measured unasked");
  assert.match(page.text("details"), /2 folders stay.*uncommitted changes: a\.txt/);

  await page.answer("saved_work", { reply: "saved_work", saved_work: SAVED });
  assert.equal(page.sent.at(-1).commit, "aaa");
  assert.match(page.text("[data-clearable-summary]"), /Reading/, "a list that is not there yet is not counted as empty");
  await page.answer("unused_projects", { reply: "unused_projects", unused_projects: PROJECTS });
  assert.match(page.text("[data-clearable-summary]"), /Checking 4 of 5…/);
  await page.answer("check_saved_work", { reply: "saved_work_check", kept: null });
  await page.answer("check_saved_work", { reply: "saved_work_check", kept: "1 change is only here: notes.txt" });
  assert.equal(page.text("[data-clearable-summary]"), "1 folder, 1 saved change and the records of 1 project can be cleared. They take 1.3 GB.");
  assert.match(page.row("0000000000000001"), /~\/gone\/shopLast used Mar 1, 2026.*2 MB/);
  assert.match(page.text('[data-clearable-section="saved"]'), /1 saved change stays.*only here: notes\.txt/);

  const asked = page.sent.length;
  await page.click("[data-clearable-measure]");
  await page.answer("measure_folder", { reply: "folder_size", size: { bytes: 90_000_000_000, build_cache: 0 } });
  assert.match(page.row("/p/develop"), /90\.0 GBgwt works from this folder/);
  await page.answer("measure_folder", { reply: "refused", message: "gone" });
  assert.match(page.row("/p/work/13"), /Size unknown/);
  assert.equal(page.sent.length, asked + 2);
  assert.equal(page.document.querySelector("[data-clearable-measure]"), null);
  assert.deepEqual(new Set(page.actions()), new Set(["load", "saved_work", "unused_projects", "clearing", "check_cleanup", "build_caches", "measure_folder", "check_saved_work"]), "nothing here changes anything");
  await page.click("[data-clearable-back]");
  assert.equal(page.backs(), 1);
});

test("leaving the screen or losing the connection ends the reading", async () => {
  const page = fixture();
  await page.open();
  page.screen.setShown(false);
  const asked = page.sent.length;
  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-12", kept: null, index: 1, total: 1 });
  assert.equal(page.sent.length, asked, "the answer under way leads to no further question");

  await page.open();
  page.screen.updateConnection(false);
  await settle();
  assert.match(page.text("[data-clearable-summary]"), /connection was lost/);
  assert.equal(page.document.querySelector("[data-clearable-refresh]").disabled, false);
  page.screen.updateConnection(true);
  await settle();
  assert.deepEqual(page.actions().slice(-4), ["load", "saved_work", "unused_projects", "clearing"]);
});

test("a list that cannot be read says so and hides nothing else", async () => {
  const page = fixture();
  page.screen.setShown(true);
  await page.answer("load", { reply: "refused", message: "Git could not be started." });
  await page.answer("saved_work", { reply: "saved_work", saved_work: { total: 0, copies: [] } });
  await page.answer("unused_projects", { reply: "unused_projects", unused_projects: { total: 0, bytes: 0, manifest: "none", projects: [] } });
  assert.match(page.text('[data-clearable-section="folders"] [role="alert"]'), /Git could not be started/);
  assert.match(page.text('[data-clearable-section="projects"]'), /no records of unused projects/);
  assert.doesNotMatch(page.text("[data-clearable-summary]"), /Nothing can be cleared/, "what was not read is not said to be empty");

  const offline = fixture({ sendResult: "unavailable" });
  offline.screen.setShown(true);
  await settle();
  assert.match(offline.text('[data-clearable-section="saved"]'), /Not connected to gwt/);
});

const SWITCH = "[data-clearable-allow] input";
const clearing = (allowed, saved_work_days = 0) => ({ reply: "clearing", clearing: { allowed, saved_work_days } });
// linkedom answers no change of a select or a checkbox by itself.
const change = async (page, selector, target) => {
  const control = page.document.querySelector(selector);
  control[Object.keys(control).find(key => key.startsWith("__reactProps$"))].onChange({ target });
  await settle();
};
const flip = (page, checked) => change(page, SWITCH, { checked });
async function checked(page) {
  await page.open();
  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-12", kept: null, index: 1, total: 1 });
  await page.answer("measure_folder", { reply: "folder_size", size: { bytes: 1_000_000, build_cache: 0 } });
  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-13", kept: "uncommitted changes: a.txt", index: 1, total: 1 });
  await page.answer("saved_work", { reply: "saved_work", saved_work: SAVED });
  await page.answer("check_saved_work", { reply: "saved_work_check", kept: null });
  await page.answer("check_saved_work", { reply: "saved_work_check", kept: null });
  await page.answer("unused_projects", { reply: "unused_projects", unused_projects: { ...PROJECTS, total: 300 } });
}

test("nothing can be picked until a person allows it", async () => {
  const page = fixture();
  await checked(page);
  assert.equal(page.document.querySelector(SWITCH).disabled, true, "the setting was not read yet");
  await page.answer("clearing", clearing(false));
  assert.equal(page.document.querySelectorAll(".repo-screen__check, [data-clearable-picked], [data-clearable-retention]").length, 0);

  page.answers.confirm = false;
  await flip(page, true);
  assert.match(page.asked[0].text, /every project on this computer/);
  assert.equal(page.actions().includes("set_clearing"), false, "a question answered with no changes nothing");
  page.answers.confirm = true;
  await flip(page, true);
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).allowed, page.sent.at(-1).saved_work_days], ["set_clearing", true, 0]);
  await page.answer("set_clearing", clearing(true));
  assert.equal(page.document.querySelectorAll(".repo-screen__check").length, 4, "one for each row that can go, and none for those that stay");

  await change(page, "[data-clearable-retention]", { value: "90" });
  assert.match(page.asked.at(-1).text, /older than 90 days.*every project/);
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).allowed, page.sent.at(-1).saved_work_days], ["set_clearing", undefined, 90]);
  await page.answer("set_clearing", { reply: "refused", message: "The setting could not be saved." });
  assert.match(page.text('[data-clearable-allow] [role="alert"]'), /could not be saved/);
});

test("what was picked goes after a question, and what stays says why", async () => {
  const page = fixture();
  await checked(page);
  await page.answer("clearing", clearing(true));
  const section = id => `[data-clearable-picked="${id}"]`;
  const act = id => page.click(`${section(id)} [data-clearable-clear]`);

  await page.click('[data-clearable="/p/work/12"] input');
  await act("folders");
  assert.deepEqual(page.cleanups, [{ base: "develop", kept: [], ready: [{ branch: "work/issue-12", pushed: false }] }]);
  await page.push({ kind: "branch_cleanup_result", id: "repository-screen", results: [{ branch: "work/issue-12", status: "failed", message: "uncommitted changes: b.txt" }] });
  assert.match(page.row("/p/work/12"), /uncommitted changes: b\.txt/);
  await page.push({ kind: "branch_cleanup_result", id: "repository-screen", results: [{ branch: "work/issue-12", status: "success", message: "Deleted local branch" }] });
  assert.equal(page.row("/p/work/12"), "");

  await page.click(`${section("saved")} button`);
  page.answers.confirm = false;
  await act("saved");
  assert.equal(page.actions().includes("clear_saved_work"), false);
  let decide;
  page.answers.confirm = new Promise(resolve => { decide = resolve; });
  await act("saved");
  // The connection came and went behind the question.
  page.screen.updateConnection(false);
  page.screen.updateConnection(true);
  decide(true);
  await settle();
  page.answers.confirm = true;
  assert.equal(page.asked.at(-1).title, "Delete 2 saved changes?");
  assert.deepEqual(page.sent.at(-1).commits, ["aaa", "bbb"]);
  await page.answer("clear_saved_work", { reply: "saved_work_cleared", cleared: { commits: ["aaa"], kept: [{ commit: "bbb", reason: "1 change is only here: notes.txt" }] } });
  assert.match(page.text('[data-clearable-section="saved"]'), /1 saved change deleted\. 1 stays, and the list says why/);
  assert.match(page.text('[data-clearable-section="saved"] details'), /work\/issue-4.*only here: notes\.txt/);

  await page.click(`${section("projects")} button`);
  await act("projects");
  assert.equal(page.asked.at(-1).title, "Move the records of 300 projects aside?", "all of them, also those not listed");
  assert.deepEqual([page.sent.at(-1).manifest, page.sent.at(-1).projects, page.sent.at(-1).all], ["seen", [], true]);
  assert.equal(page.document.querySelector("[data-clearable-refresh]").disabled, true, "not while something is under way");
  page.screen.setShown(false);
  page.screen.setShown(true);
  await page.answer("load", { reply: "refused", message: "Git could not be started." });
  await page.push({ kind: "branch_cleanup_result", id: "repository-screen", results: [] });
  assert.doesNotMatch(page.text('[data-clearable-section="folders"]'), /No folder/, "a list that was not read is not empty");
  await page.answer("clearing", clearing(true));
  await page.answer("set_projects_aside", { reply: "projects_set_aside", moved: 300, folder: "~/.gwt/project-quarantine/x" });
  assert.match(page.text('[data-clearable-section="projects"]'), /300 projects are now in ~\/\.gwt\/project-quarantine\/x\. Nothing was deleted/);
  assert.equal(page.sent.at(-1).action, "unused_projects", "the list is read again");
  await page.answer("unused_projects", { reply: "unused_projects", unused_projects: PROJECTS });
  await page.click('[data-clearable="0000000000000001"] input');
  await act("projects");
  assert.deepEqual([page.sent.at(-1).projects, page.sent.at(-1).all], [["0000000000000001"], false]);
  await page.answer("set_projects_aside", { reply: "refused", message: "The records changed since they were listed" });
  assert.match(page.text('[data-clearable-section="projects"] [role="alert"]'), /changed since/);
  assert.equal(page.sent.at(-1).action, "unused_projects", "what is left is read after a failure too");
});

const CACHES = [
  { worktree: "/p/develop", kept: "gwt works from this folder" },
  { worktree: "/p/work/12", kept: null },
  { worktree: "/p/work/13", kept: null },
];
const builds = '[data-clearable-section="builds"]';
async function measured(page) {
  await page.open(CACHES);
  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-12", kept: null, index: 1, total: 1 });
  await page.answer("measure_folder", { reply: "folder_size", size: { bytes: 5_000_000_000, build_cache: 4_000_000_000 } });
  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-13", kept: "uncommitted changes: a.txt", index: 1, total: 1 });
}

test("a build cache is judged and measured one at a time, and counted once", async () => {
  const page = fixture();
  await measured(page);
  assert.match(page.row("/p/work/12"), /5\.0 GB4\.0 GB build cache/);
  assert.match(page.row("build:/p/develop"), /gwt works from this folder/);
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).worktree, page.sent.at(-1).measured], ["check_build_cache", "/p/work/12", true], "its size is known from its folder");
  await page.answer("check_build_cache", { reply: "build_cache_check", kept: null, bytes: null });
  assert.match(page.row("build:/p/work/12"), /4\.0 GBCan be cleared/);
  assert.deepEqual([page.sent.at(-1).worktree, page.sent.at(-1).measured], ["/p/work/13", false]);
  assert.match(page.row("build:/p/work/13"), /Checking…/);
  await page.answer("check_build_cache", { reply: "build_cache_check", kept: null, bytes: 7_000_000_000 });
  assert.match(page.text(builds), /21\.0 GB is free on this disk now/);
  await page.answer("saved_work", { reply: "saved_work", saved_work: { total: 0, copies: [] } });
  await page.answer("unused_projects", { reply: "unused_projects", unused_projects: { total: 0, bytes: 0, manifest: "none", projects: [] } });
  assert.equal(page.text("[data-clearable-summary]"), "1 folder and 2 build caches can be cleared. They take 12.0 GB.", "the cache in a folder that goes is in the size of that folder");
  await page.answer("clearing", clearing(false));
  assert.equal(page.document.querySelector(`${builds} input`), null, "nothing can be picked while it is off");

  await page.click(`${builds} [data-clearable-measure]`);
  await page.answer("measure_folder", { reply: "folder_size", size: { bytes: 90_000_000_000, build_cache: 80_000_000_000 } });
  assert.match(page.row("build:/p/develop"), /80\.0 GB/, "one reading tells both sizes");
});

test("picked build caches go one after the other, and one that stays says why", async () => {
  const page = fixture();
  await measured(page);
  await page.answer("check_build_cache", { reply: "build_cache_check", kept: null, bytes: null });
  await page.answer("check_build_cache", { reply: "build_cache_check", kept: null, bytes: 7_000_000_000 });
  await page.answer("clearing", clearing(true));
  await page.click(`${builds} [data-clearable-picked] button`);
  assert.equal(page.text(`${builds} [data-clearable-frees]`), "Frees about 11.0 GB.");
  page.answers.confirm = false;
  await page.click(`${builds} [data-clearable-clear]`);
  assert.equal(page.actions().includes("clear_build_cache"), false);
  page.answers.confirm = true;
  await page.click(`${builds} [data-clearable-clear]`);
  assert.equal(page.asked.at(-1).title, "Delete 2 build caches?");
  assert.match(page.asked.at(-1).text, /frees about 11\.0 GB.*Your work stays/s);
  assert.deepEqual(page.sent.filter(({ action }) => action === "clear_build_cache").map(({ worktree }) => worktree), ["/p/work/12"], "one at a time");
  assert.match(page.text(`${builds} [data-clearable-clear]`), /Deleting 1 of 2…/);
  await page.answer("clear_build_cache", { reply: "build_cache_cleared", kept: null, bytes: 4_000_000_000, free_bytes: 25_000_000_000 });
  assert.equal(page.row("build:/p/work/12"), "");
  assert.match(page.row("/p/work/12"), /1\.0 GBCan be cleared/, "its folder is smaller now");
  assert.match(page.text(builds), /25\.0 GB is free/);
  assert.equal(page.sent.at(-1).worktree, "/p/work/13");
  await page.answer("clear_build_cache", { reply: "build_cache_cleared", kept: "A part of it could not be deleted: in use", bytes: 2_000_000_000, free_bytes: 27_000_000_000 });
  assert.match(page.text(`${builds} [data-clearable-done]`), /1 build cache deleted, about 6\.0 GB\. 1 stays, and the list says why/);
  assert.match(page.row("build:/p/work/13"), /5\.0 GBA part of it could not be deleted: in use/, "what is left of it");
});

test("a lost connection leaves the build caches that were not reached", async () => {
  const page = fixture();
  await measured(page);
  await page.answer("check_build_cache", { reply: "build_cache_check", kept: null, bytes: null });
  await page.answer("check_build_cache", { reply: "build_cache_check", kept: null, bytes: 7_000_000_000 });
  await page.answer("clearing", clearing(true));
  await page.click(`${builds} [data-clearable-picked] button`);
  await page.click(`${builds} [data-clearable-clear]`);
  page.screen.updateConnection(false);
  await settle();
  assert.match(page.text(`${builds} [data-clearable-done]`), /may or may not have happened/);
  page.screen.updateConnection(true);
  await settle();
  assert.equal(page.actions().filter(action => action === "clear_build_cache").length, 1);

  const left = fixture();
  await measured(left);
  await left.push({ kind: "branch_cleanup_result", id: "repository-screen", results: [{ branch: "work/issue-12", status: "success", message: "Deleted" }] });
  assert.equal(left.row("build:/p/work/12"), "", "a cache goes with its folder");
  await left.answer("check_build_cache", { reply: "refused", message: "gone" });
  assert.deepEqual([left.sent.at(-1).action, left.sent.at(-1).worktree], ["check_build_cache", "/p/work/13"]);
});

test("a folder that is being measured is not read on once the screen was left", async () => {
  const page = fixture();
  await page.open(CACHES);
  page.screen.setShown(false);
  assert.equal(page.actions().includes("stop_measuring"), false, "nothing was being measured yet");
  await page.open(CACHES);
  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-12", kept: null, index: 1, total: 1 });
  const measuring = page.sent.at(-1);
  assert.equal(measuring.action, "measure_folder");
  page.screen.setShown(false);
  assert.equal(page.sent.at(-1).action, "stop_measuring");
  assert.ok(page.sent.at(-1).request_id > measuring.request_id, "it names what came before it");
});
