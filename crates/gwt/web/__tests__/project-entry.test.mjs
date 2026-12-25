import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { mountIsland } from "../react/islands.js";
import { createUiStateStore } from "../ui-state-store.js";

const { window, document } = parseHTML("<html><body></body></html>");
globalThis.window ??= window;
globalThis.document ??= document;

const settled = () => new Promise(resolve => setImmediate(resolve));
function entry(first = {}) {
  const store = createUiStateStore({ shown: true, error: "", recent: [], choosing: false, setup: null, ...first });
  const container = document.createElement("div"), done = [];
  document.body.appendChild(container);
  const island = mountIsland("project-entry", container, { store,
    onChooseFolder: () => done.push("choose"), onClone: () => done.push("clone"), onOpen: path => done.push(["open", path]) });
  return { store, done, find: selector => container.querySelector(selector), all: selector => [...container.querySelectorAll(selector)],
    set: change => store.update(state => ({ ...state, ...change })), close() { island.unmount(); container.remove(); } };
}

test("without a project, the page offers the recent ones, a folder and a clone", async () => {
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
  page.find("#picker-clone-project").click();
  const path = page.find("#project-picker [data-open-project-path]");
  path.value = " /work/other ";
  path.dispatchEvent(new window.Event("input", { bubbles: true }));
  await settled();
  page.find("#project-picker [data-open-project-submit]").click();
  assert.deepEqual(page.done, [["open", "/work/gwt"], "choose", "clone", ["open", "/work/other"]]);
  page.close();
});

test("an error is announced as text, and what was typed stays through an update", async () => {
  const page = entry();
  const alert = page.find("#project-picker-error"), path = page.find("[data-open-project-path]");
  assert.deepEqual([alert.getAttribute("role"), alert.hidden], ["alert", true]);
  path.value = "/half/typed";
  path.dispatchEvent(new window.Event("input", { bubbles: true }));
  await settled();
  page.set({ error: "<i>No such folder</i>", choosing: true });
  assert.deepEqual([alert.hidden, alert.textContent, alert.childElementCount], [false, "<i>No such folder</i>", 0]);
  assert.ok(page.find("[data-open-project-path]") === path);
  assert.equal(path.value, "/half/typed");
  const choose = page.find("#picker-open-project");
  assert.deepEqual([choose.textContent, choose.getAttribute("aria-busy")], ["Choosing folder…", "true"]);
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
  assert.deepEqual(page.done, ["choose"]);
  page.set({ setup: null });
  assert.equal(page.find("#project-onboarding").classList.contains("visible"), false);
  page.close();
});
