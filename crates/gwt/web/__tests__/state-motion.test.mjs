// operator-design-system FR-089 to FR-092: a change of state is shown by a
// short movement, and nothing moves for its own sake.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, mock, test } from "node:test";
import { parseHTML } from "linkedom";
import { createSideList } from "../side-list.js";
import { createUiStateStore } from "../ui-state-store.js";
import { mountIsland } from "../react/islands.js";

const A = "aaaaaaaaaaaaaaaa";
const settle = async () => { for (let turn = 0; turn < 5; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
const task = (id, state, started_at_ms) => ({ id, project_key: A, issue_number: null, title: id, state, started_at_ms, window_id: null });
const list = tasks => ({ kind: "side_list", full: true, projects: [{ project_key: A, title: "gwt", running: 1, error: false, disconnected: false }], tasks, removed: [] });
let island = null, clock = 0;
const wait = seconds => { clock += seconds * 1000; };
// Each case starts after a calm time.
beforeEach(() => { wait(60); mock.method(performance, "now", () => clock); });
afterEach(() => { island?.unmount(); island = null; delete globalThis.window; delete globalThis.document; mock.restoreAll(); });

// A page whose elements stand one under the other, 40px each, and that keeps
// what was asked to move.
function page({ reduced = false, hidden = false } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body><div id=\"root\"></div></body></html>");
  const moves = [];
  let measured = 0;
  const view = new Proxy(window, { get: (from, key) => key === "matchMedia" ? query => ({ matches: reduced && query.includes("reduce") })
    : key === "innerHeight" ? 800 : key === "document" ? document : from[key] });
  Object.defineProperty(document, "defaultView", { configurable: true, value: view });
  Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
  const element = window.HTMLElement.prototype;
  element.getBoundingClientRect = function () {
    measured += 1;
    const at = this.parentElement ? [...this.parentElement.children].indexOf(this) : 0;
    return { top: this.localName === "li" ? at * 40 : 0, left: at * 50, width: 50, height: 40, bottom: at * 40 + 40 };
  };
  element.animate = function (frames, options) {
    const move = { name: this.textContent, frames, options, cancel() { move.oncancel?.(); } };
    moves.push(move);
    return move;
  };
  Object.assign(globalThis, { window: view, document });
  return { document, root: document.getElementById("root"), moves, measured: () => measured };
}

const footer = () => createUiStateStore({ footer: { connection: "Connected", connected: true, url: "", opensTasks: true, versionTitle: "", version: "9.187.0" } });
async function foot(options) {
  const shown = page(options), side = createSideList();
  side.receive(list([task("a", "running", 1)]));
  island = mountIsland("app-footer", shown.root, { store: footer(), side: side.store, onChoose() {} });
  await settle();
  return { ...shown, side, number: () => shown.root.querySelector(".op-status-strip__cell--running .op-status-strip__value") };
}

test("a number that changed rolls, is right from the first moment, and is plain text again", async () => {
  const { side, number } = await foot();
  assert.equal(number().innerHTML, "1", "nothing rolls when the page opens");
  side.receive(list([task("a", "running", 1), task("b", "running", 2)]));
  await settle();
  const digit = number().querySelector(".rolling__digit");
  assert.deepEqual([number().textContent, digit.dataset.was, number().querySelector(".rolling").dataset.roll], ["2", "1", "up"]);
  const ended = new window.Event("animationend", { bubbles: true });
  ended.animationName = "roll-in";
  digit.dispatchEvent(ended);
  await settle();
  assert.equal(number().innerHTML, "2");
  wait(10);
  side.receive(list([task("a", "running", 1)]));
  await settle();
  assert.deepEqual([number().textContent, number().querySelector(".rolling").dataset.roll], ["1", "down"]);
});

test("a number that got longer rolls as a whole", async () => {
  const { side, number } = await foot();
  const running = count => list(Array.from({ length: count }, (_, index) => task(`t${index}`, "running", index)));
  side.receive(running(9));
  await settle();
  wait(10);
  side.receive(running(10));
  await settle();
  assert.deepEqual([...number().querySelectorAll(".rolling > span")].map(digit => [digit.dataset.was, digit.textContent]), [["9", "10"]]);
});

for (const [why, options] of [["who asked for less motion", { reduced: true }], ["whose page is out of sight", { hidden: true }]]) {
  test(`a person ${why} gets the new state at once`, async () => {
    const { side, number, moves } = await foot(options);
    side.receive(list([task("a", "waiting", 1), task("b", "running", 2), task("c", "running", 3)]));
    await settle();
    assert.equal(number().innerHTML, "2");
    assert.deepEqual(moves, []);
  });
}

test("changes that follow one another are simply there, until it was calm again", async () => {
  const { side, number, moves } = await foot();
  const running = count => list(Array.from({ length: count }, (_, index) => task(`t${index}`, "running", index)));
  const rolls = [];
  for (const [count, after] of [[2, 1], [3, 0.2], [4, 1], [5, 9.9], [6, 9.9], [7, 10]]) {
    wait(after);
    side.receive(running(count));
    await settle();
    assert.equal(number().textContent, String(count));
    rolls.push(number().querySelector(".rolling") !== null);
  }
  assert.deepEqual(rolls, [true, true, false, false, false, true]);
  assert.deepEqual(moves, []);
});

test("the tasks of the navigation slide to their new order, and an unchanged list is not measured", async () => {
  const { root, moves, measured } = page(), side = createSideList();
  side.receive(list([task("a", "running", 2), task("b", "running", 1)]));
  const store = createUiStateStore({ entries: [], brand: "gwt", device: "", navLabel: "gwt", sideLabel: "gwt", navigationOpen: "" });
  island = mountIsland("app-side", root, { store, side: side.store, onChoose() {}, onFollow() {}, theme: null });
  await settle();
  const names = () => [...root.querySelectorAll("[data-side-task]")].map(row => row.dataset.sideTask);
  assert.deepEqual(names(), ["a", "b"]);
  const before = measured();
  side.receive(list([{ ...task("a", "running", 2), title: "Another name" }, task("b", "running", 1)]));
  await settle();
  assert.deepEqual([measured(), moves.length], [before, 0]);

  side.receive(list([{ ...task("a", "running", 2), title: "Another name" }, task("b", "waiting", 1)]));
  await settle();
  assert.deepEqual(names(), ["b", "a"]);
  const rows = moves.filter(move => move.frames[0].transform?.startsWith("translateY"));
  assert.deepEqual(rows.map(move => move.frames[0].transform), ["translateY(40px)", "translateY(-40px)"]);
  const [first, second] = root.querySelector("[data-side-task]").closest("ul").children;
  assert.deepEqual([first.dataset.moving, second.dataset.moving], ["up", "down"]);
  for (const move of rows) move.onfinish();
  assert.deepEqual([first.dataset.moving, second.dataset.moving], [undefined, undefined], "a row at rest has no ground of its own");
});

test("the mark of a choice starts where the one before stood", async () => {
  const { root, moves } = page();
  const store = createUiStateStore({ preference: "auto", effective: "light" });
  island = mountIsland("theme-toggle", root, { store, onSelect() {} });
  await settle();
  assert.deepEqual(moves, []);
  store.update(() => ({ preference: "light", effective: "light" }));
  await settle();
  assert.equal(moves.length, 1);
  assert.equal(moves[0].frames[0].transform, "translateX(-100px) scaleX(1)");
  assert.equal(moves[0].options.pseudoElement, "::before");
});

test("only what works or loads keeps moving, and less motion stops the rest", () => {
  const css = ["tokens", "components"].map(name => readFileSync(new URL(`../styles/${name}.css`, import.meta.url), "utf8")).join("\n");
  const rule = selector => css.slice(css.indexOf(`${selector} {`)).split("}")[0];
  for (const selector of [".rolling__digit", ".copy-mark__done"]) {
    assert.match(rule(selector), /animation: [\w-]+ var\(--motion-(roll|slow)\)/, selector);
    assert.doesNotMatch(rule(selector), /infinite/, selector);
  }
  assert.match(css, /prefers-reduced-motion: reduce\) \{\s*\.rolling__digit, \.copy-mark__done \{ animation: none; \}/);
  assert.match(css, /\.progress-ring\[data-at-once\] \.progress-ring__fill, \.op-usage-bar__fill\[data-at-once\] \{ transition: none; \}/);
  assert.match(rule(".progress-ring__fill"), /transition: stroke-dashoffset var\(--motion-slow\)/);
});
