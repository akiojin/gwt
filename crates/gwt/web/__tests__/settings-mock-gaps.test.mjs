// Settings against the approved mock: what a person can do there, in plain words.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createProjectCleanup } from "../project-cleanup.js";
import { createProjectsFolder } from "../projects-folder.js";
import { createUiStateStore } from "../ui-state-store.js";
import { updateDoneNotice } from "../update-cta.js";
import { choose, chosen, createSettings, openTab, panel, rowTitles, settle } from "./settings-harness.mjs";

const press = (root, text) => [...root.querySelectorAll("button")].find(button => button.textContent === text).click();

test("the setup opens from one button", () => {
  const { show, body } = createSettings();
  show(body);
  const links = [...body.querySelectorAll("[data-first-run-setup-review] a")];
  assert.deepEqual(links.map(link => [link.textContent, link.getAttribute("href")]), [["Open the setup", "/?view=setup&step=welcome"]]);
});

test("a link to the usage of the plans leads to the accounts", () => {
  let opened = 0;
  const { show, body, open, focused } = createSettings({ onOpenAccounts: () => { opened += 1; } });
  show(body);
  open({ section: "usage" });
  assert.deepEqual([opened, focused.length], [1, 0]);
});

test("a Project Manager that could not start shows on its tab and in the project", () => {
  const pmStatusModel = createUiStateStore({ kind: "running", text: "Running" });
  let chats = 0;
  const { show, body } = createSettings({ pmStatusModel, onOpenProjectChat: () => { chats += 1; } });
  show(body);
  const tab = body.querySelector('[data-settings-tab="pm"]'), row = body.querySelector("[data-project-pm]");
  assert.deepEqual([tab.textContent, row.querySelector(".settings-status").textContent], ["PM", "Running"]);
  press(row, "Open chat");
  assert.equal(chats, 1);
  pmStatusModel.update(() => ({ kind: "blocked", text: "It could not start: no account." }));
  assert.equal(tab.textContent, "PMCan't start");
  assert.match(row.textContent, /It could not start: no account\./);
  press(row, "Fix");
  assert.equal(body.querySelector(".settings-root").dataset.settingsSection, "pm");
});

test("the project is closed from the end of its settings", () => {
  let closed = 0;
  const { show, body } = createSettings({ onCloseProject: () => { closed += 1; } });
  show(body);
  assert.equal(rowTitles(panel(body, "issues")).at(-1), "Close this project");
  body.querySelector("[data-settings-close-project] button").click();
  assert.equal(closed, 1);
});

test("what happens to the folders of finished tasks is chosen in the project's own settings", async () => {
  const sent = [], repliesModel = createUiStateStore({ reply: null });
  const answer = (cleanup, more = {}) => repliesModel.update(() => ({ reply: { kind: "repository", request_id: sent.at(-1).request_id, reply: "auto_cleanup", auto_cleanup: { repository_known: true, device: "propose", project: null, recent: [], ...cleanup }, ...more } }));
  const { show, body } = createSettings({ projectCleanup: createProjectCleanup({ send: message => { sent.push(message); }, repliesModel }) });
  show(body);
  assert.equal(sent.length, 0, "nothing is read before the tab opens");
  openTab(body, "issues");
  const select = () => body.querySelector("[data-project-cleanup]");
  assert.deepEqual([sent.at(-1).kind, sent.at(-1).action, select().disabled], ["repository", "auto_cleanup", true]);
  answer({});
  await settle();
  assert.deepEqual([...select().querySelectorAll("option")].map(option => option.textContent),
    ["Same as this computer (only tell me)", "Keep them", "Only tell me", "Clean up automatically"]);
  choose(select(), "off");
  assert.deepEqual([sent.at(-1).action, sent.at(-1).mode], ["set_auto_cleanup", "off"]);
  answer({ project: "off" });
  await settle();
  assert.equal(chosen(select()), "off");
  const asked = sent.length;
  choose(select(), "auto");
  await settle();
  assert.equal(sent.length, asked, "deleting without being asked is confirmed first");
  press(body.querySelector('[data-machine-setting="cleanup-ask"]'), "Turn on");
  assert.equal(sent.at(-1).mode, "auto");
  repliesModel.update(() => ({ reply: { request_id: sent.at(-1).request_id, reply: "refused", message: "The file is locked." } }));
  await settle();
  assert.equal(chosen(select()), "off");
  assert.match(panel(body, "issues").textContent, /The file is locked\./);
});

test("an update that worked is told once, and not one of long ago", () => {
  const kept = new Map(), storage = { getItem: key => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) };
  const now = Date.parse("2026-12-26T12:00:00Z");
  const result = { outcome: "success", from_version: "9.1.0", to_version: "9.2.0", observed_version: "9.2.0", recorded_at: "2026-12-26T11:59:00Z" };
  assert.equal(updateDoneNotice(result, { storage, now }).title, "gwt was updated to v9.2.0");
  assert.equal(updateDoneNotice(result, { storage, now }), null);
  assert.equal(updateDoneNotice({ ...result, recorded_at: "2026-12-20T11:59:00Z" }, { storage, now }), null);
  assert.equal(updateDoneNotice({ ...result, outcome: "failure", recorded_at: "2026-12-26T11:59:30Z" }, { storage, now }), null);
  assert.equal(updateDoneNotice(null, { storage, now }), null);
});

test("settings always show what gwt makes in the folder for projects", () => {
  const folder = createProjectsFolder({ send() {}, chooseFolder: () => false });
  const { show, body } = createSettings({ mountProjectsFolder: host => folder.mount(host, "settings") });
  show(body);
  folder.receive({ projects_folder: "/home/me/Workspace" });
  assert.deepEqual([...body.querySelectorAll(".gwt-folder__inside code")].map(name => name.textContent),
    ["Workspace/", "my-project/", "my-project.git/", "work/issue-41/"]);
});
