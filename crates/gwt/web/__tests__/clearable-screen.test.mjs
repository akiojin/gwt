/* SPEC repository-browser-window FR-100 to FR-103 — what can be cleared: what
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
const PROJECTS = { total: 1, bytes: 2_000_000, projects: [{ id: "0000000000000001", folder: "~/gone/shop", last_used: "2026-03-01T00:00:00Z", bytes: 2_000_000 }] };

function fixture({ sendResult = "sent" } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const repliesModel = createUiStateStore({ reply: null });
  let backs = 0;
  const screen = createClearableScreen({
    document, repliesModel, onBack: () => { backs += 1; },
    send: message => { sent.push(message); return sendResult; },
    scheduleFrame: callback => { callback(); return () => {}; },
  });
  document.body.appendChild(screen.element);
  const page = {
    document, screen, sent,
    backs: () => backs,
    actions: () => sent.map(({ action }) => action),
    text: selector => document.querySelector(selector)?.textContent ?? "",
    row: key => page.text(`[data-clearable="${key}"]`),
    async answer(action, reply) {
      const request = sent.findLast(message => message.action === action);
      repliesModel.update(() => ({ reply: { kind: "repository", request_id: request.request_id, ...reply } }));
      await settle();
    },
    async open() {
      screen.setShown(true);
      await page.answer("load", { reply: "view", view: VIEW });
    },
    async click(selector) { document.querySelector(selector).click(); await settle(); },
  };
  return page;
}

test("each folder is checked, then measured, and only the proven one is called clearable", async () => {
  const page = fixture();
  assert.equal(page.sent.length, 0, "nothing is read before the screen opens");
  await page.open();
  assert.deepEqual(page.actions(), ["load", "saved_work", "unused_projects", "check_cleanup"]);
  assert.deepEqual(page.sent.at(-1).branches, ["work/issue-12"], "one folder at a time, and none the listing already keeps");
  assert.match(page.row("/p/work/12"), /Checking…/);
  assert.match(page.row("/p/work/13"), /Not checked yet/);
  assert.equal(page.document.querySelectorAll('[data-state="clear"]').length, 0);

  await page.answer("check_cleanup", { reply: "cleanup_check", branch: "work/issue-12", kept: null, index: 1, total: 1 });
  assert.deepEqual([page.sent.at(-1).action, page.sent.at(-1).worktree], ["measure_folder", "/p/work/12"]);
  await page.answer("measure_folder", { reply: "folder_size", bytes: 1_250_000_000 });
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
  await page.answer("measure_folder", { reply: "folder_size", bytes: 90_000_000_000 });
  assert.match(page.row("/p/develop"), /90\.0 GBgwt works from this folder/);
  await page.answer("measure_folder", { reply: "refused", message: "gone" });
  assert.match(page.row("/p/work/13"), /Size unknown/);
  assert.equal(page.sent.length, asked + 2);
  assert.equal(page.document.querySelector("[data-clearable-measure]"), null);
  assert.deepEqual(new Set(page.actions()), new Set(["load", "saved_work", "unused_projects", "check_cleanup", "measure_folder", "check_saved_work"]), "nothing here changes anything");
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
  assert.deepEqual(page.actions().slice(-3), ["load", "saved_work", "unused_projects"]);
});

test("a list that cannot be read says so and hides nothing else", async () => {
  const page = fixture();
  page.screen.setShown(true);
  await page.answer("load", { reply: "refused", message: "Git could not be started." });
  await page.answer("saved_work", { reply: "saved_work", saved_work: { total: 0, copies: [] } });
  await page.answer("unused_projects", { reply: "unused_projects", unused_projects: { total: 0, bytes: 0, projects: [] } });
  assert.match(page.text('[data-clearable-section="folders"] [role="alert"]'), /Git could not be started/);
  assert.match(page.text('[data-clearable-section="projects"]'), /no records of unused projects/);
  assert.doesNotMatch(page.text("[data-clearable-summary]"), /Nothing can be cleared/, "what was not read is not said to be empty");

  const offline = fixture({ sendResult: "unavailable" });
  offline.screen.setShown(true);
  await settle();
  assert.match(offline.text('[data-clearable-section="saved"]'), /Not connected to gwt/);
});
