import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { mountIsland } from "../react/islands.js";
import { createUiStateStore } from "../ui-state-store.js";

const { window, document } = parseHTML("<html><body></body></html>");
globalThis.window ??= window;
globalThis.document ??= document;

const settled = () => new Promise(resolve => setImmediate(resolve));
function entry(first = {}) {
  const store = createUiStateStore({ shown: true, error: "", recent: [], setup: null, ...first });
  const container = document.createElement("div"), done = [];
  document.body.appendChild(container);
  const island = mountIsland("project-entry", container, { store,
    onAdd: () => done.push("add"), onOpen: path => done.push(["open", path]) });
  return { store, done, find: selector => container.querySelector(selector), all: selector => [...container.querySelectorAll(selector)],
    set: change => store.update(state => ({ ...state, ...change })), close() { island.unmount(); container.remove(); } };
}

test("without a project, the page offers the recent ones and the screen that opens one", async () => {
  const page = entry();
  assert.equal(page.find("#project-picker").classList.contains("visible"), true);
  assert.match(page.find("#recent-project-list").textContent, /No recent projects/);
  page.set({ recent: [{ title: "<b>gwt</b>", kind: "git", path: "/work/gwt" }] });
  const row = page.find(".recent-project-row");
  assert.equal(row.querySelector("b"), null, "a name is text, whatever it holds");
  assert.equal(row.title, "git · /work/gwt", "a cut path is whole in the tooltip");
  assert.equal(row.querySelector(".recent-project-meta").textContent, row.title);
  row.click();
  page.find("#picker-open-project").click();
  assert.deepEqual(page.done, [["open", "/work/gwt"], "add"]);
  assert.equal(page.all("button").length, 3, "folders and clones are chosen on that screen only");
  page.close();
});

test("a page that waits for its project does not call it closed", () => {
  const page = entry({ opening: true });
  assert.equal(page.find(".project-picker-title").textContent, "Opening this project…");
  assert.equal(page.find("#project-picker").classList.contains("opening"), true, "the style shows it only after a moment");
  assert.match(readFileSync(new URL("../styles/app.css", import.meta.url), "utf8"),
    /\.project-picker\.opening \.project-picker-card \{ animation: project-picker-opening 1ms linear 300ms both; \}/);
  assert.equal(page.find("#recent-project-list"), null);
  assert.equal(page.find("#picker-open-project"), null);
  page.set({ opening: false, error: "No such folder" });
  assert.equal(page.find("#project-picker").classList.contains("opening"), false);
  assert.equal(page.find(".project-picker-title").textContent, "This project is not open");
  assert.equal(page.find("#project-picker-error").textContent, "No such folder");
  assert.ok(page.find("#picker-open-project"));
  page.close();
});

test("an error is announced as text", () => {
  const page = entry(), alert = page.find("#project-picker-error");
  assert.deepEqual([alert.getAttribute("role"), alert.hidden], ["alert", true]);
  page.set({ error: "<i>No such folder</i>" });
  assert.deepEqual([alert.hidden, alert.textContent, alert.childElementCount], [false, "<i>No such folder</i>", 0]);
  page.close();
});

test("a folder gwt cannot work in is named, with a way out", () => {
  const page = entry({ shown: false, setup: { kind: "bare", root: "/work/bare" } });
  assert.equal(page.find("#project-picker").classList.contains("visible"), false);
  assert.equal(page.find("#project-onboarding").classList.contains("visible"), true);
  assert.equal(page.find("#project-onboarding-title").textContent, "Bare repository selected");
  assert.match(page.find("#project-onboarding-copy").textContent, /No develop worktree was found for \/work\/bare/);
  page.set({ setup: { kind: "non_repo", root: "/work/plain" } });
  assert.equal(page.find("#project-onboarding-title").textContent, "Project setup required");
  page.find("#onboarding-open-project").click();
  assert.deepEqual(page.done, ["add"]);
  page.set({ setup: null });
  assert.equal(page.find("#project-onboarding").classList.contains("visible"), false);
  page.close();
});
