// operator-design-system FR-089 to FR-092: a change of state is shown by a
// short movement, and nothing moves for its own sake.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, mock, test } from "node:test";
import { parseHTML } from "linkedom";
import { createSideList } from "../side-list.js";
import { createStandingInstructions } from "../pm-overview.js";
import { createUiStateStore } from "../ui-state-store.js";
import { mountIsland } from "../react/islands.js";
import { capturePresses } from "./fixtures/pointer.mjs";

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
    const move = { name: this.textContent, frames, options, playState: "running", cancel() { move.oncancel?.(); },
      pause() { move.playState = "paused"; }, play() { move.playState = "running"; } };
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
  // No end of the movement is heard: a screen out of sight has none.
  await new Promise(resolve => setTimeout(resolve, 450));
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

test("a press in a list shows what it did, also while work goes on", async () => {
  const { root, moves } = page(), side = createSideList();
  side.receive(list([task("a", "running", 2), task("b", "running", 1)]));
  const store = createUiStateStore({ entries: [], brand: "gwt", device: "", navLabel: "gwt", sideLabel: "gwt", navigationOpen: "" });
  island = mountIsland("app-side", root, { store, side: side.store, onChoose() {}, onFollow() {}, theme: null });
  await settle();
  const slid = async (...states) => {
    wait(1);
    const before = moves.length;
    side.receive(list([task("a", states[0], 2), task("b", states[1], 1)]));
    await settle();
    return moves.slice(before).some(move => move.frames[0].transform?.startsWith("translateY"));
  };
  assert.equal(await slid("running", "waiting"), true, "after a calm time");
  assert.equal(await slid("waiting", "running"), false, "right after another change");
  root.querySelector("[data-side-task]").click();
  assert.equal(await slid("running", "waiting"), true, "what the person pressed");
  assert.equal(await slid("waiting", "running"), false, "one press, one movement");
  const key = name => { const event = new window.Event("keydown", { bubbles: true }); event.key = name; root.querySelector("[data-side-task]").dispatchEvent(event); };
  key("a");
  assert.equal(await slid("running", "waiting"), false, "writing asks for nothing");
  key("Enter");
  assert.equal(await slid("waiting", "running"), true, "what the person sent with a key");
});

// A list of two tasks, a press on the first of them, and the server's next word.
async function pressing() {
  const { root, moves } = page(), side = createSideList();
  side.receive(list([task("a", "running", 2), task("b", "running", 1)]));
  const store = createUiStateStore({ entries: [], brand: "gwt", device: "", navLabel: "gwt", sideLabel: "gwt", navigationOpen: "" });
  island = mountIsland("app-side", root, { store, side: side.store, onChoose() {}, onFollow() {}, theme: null });
  await settle();
  const rows = () => [...root.querySelectorAll("[data-side-task]")];
  const slides = () => moves.filter(move => move.frames[0].transform?.startsWith("translateY"));
  return {
    slides, names: () => rows().map(row => row.dataset.sideTask),
    states: async (a, b) => { side.receive(list([task("a", a, 2), task("b", b, 1)])); await settle(); },
    down: () => rows()[0].dispatchEvent(new window.Event("pointerdown", { bubbles: true })),
    // What the browser sends when the button is let go.
    async up({ click = true } = {}) {
      window.dispatchEvent(new window.Event("pointerup"));
      if (click) rows()[0].click();
      await new Promise(resolve => setTimeout(resolve, click ? 5 : 100));
      await settle();
    },
  };
}

test("what is pressed stays under the pointer until it is let go, then the rows take their new places", async () => {
  const { slides, names, states, down, up } = await pressing();
  down();
  await states("running", "waiting");
  assert.deepEqual([names(), slides().length], [["a", "b"], 0]);
  await up();
  assert.deepEqual(names(), ["b", "a"]);
  assert.equal(slides().length, 2, "the wait takes no movement away");
});

test("a press that ends without a click lets the rows go on as well", async () => {
  const { names, states, down, up } = await pressing();
  down();
  await states("running", "waiting");
  await up({ click: false });
  assert.deepEqual(names(), ["b", "a"]);
});

test("rows on their way stand still while one of them is pressed", async () => {
  const { slides, states, down, up } = await pressing();
  await states("running", "waiting");
  assert.deepEqual(slides().map(move => move.playState), ["running", "running"]);
  down();
  assert.deepEqual(slides().map(move => move.playState), ["paused", "paused"]);
  await up();
  assert.deepEqual(slides().map(move => move.playState), ["running", "running"]);
});

test("what stands under a rule that was removed takes its place, in every group", async () => {
  const { document, root, moves } = page(), replies = createUiStateStore(null), sent = [];
  const places = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    const at = [...document.querySelectorAll("[data-rule-id], .rule-add")].indexOf(this);
    return at < 0 ? places.call(this) : { top: at * 40, left: 0, width: 50, height: 40, bottom: at * 40 + 40 };
  };
  const section = createStandingInstructions({ replies, send: message => { sent.push(message); } });
  const release = section.mount(root);
  island = { unmount: release };
  const rule = (id, kind) => ({ id, rule: kind, text: `Rule ${id}`, added_at: "2026-12-26T01:00:00Z", in_settings: true });
  const answer = async items => {
    replies.update(() => ({ kind: "standing_instructions", request_id: sent.at(-1).request_id,
      lists: [{ scope: "every_project", items }, { scope: "overall_pm", items: [] }, { scope: "project", items: [] }] }));
    await settle();
  };
  const rules = [rule("n", "never"), rule("m", "never"), rule("g", "go_ahead")];
  await answer(rules);
  wait(60);
  moves.length = 0;
  root.querySelector('[aria-label="Remove: Rule n"]').click();
  await settle();
  await answer(rules.slice(1));
  assert.deepEqual(moves.filter(move => move.frames[0].transform).map(move => [move.name.match(/Rule \w/)?.[0], move.frames[0].transform]),
    [["Rule m", "translateY(40px)"], ["Rule g", "translateY(40px)"], [undefined, "translateY(40px)"]]);
  // These rows take no press on their way, so one there does not keep them on it.
  root.querySelector("[data-settle]").dispatchEvent(new window.Event("pointerdown", { bubbles: true }));
  assert.deepEqual(moves.filter(move => move.frames[0].transform).map(move => move.playState), ["running", "running", "running"]);
});

for (const [way, options] of [["that slide", {}], ["that are there at once", { reduced: true }]]) {
  test(`a double press on Remove removes one rule, with rows ${way}`, async t => {
    const { root } = page(options), press = capturePresses(window, t), replies = createUiStateStore(null), sent = [];
    const release = createStandingInstructions({ replies, send: message => { sent.push(message); } }).mount(root);
    island = { unmount: release };
    const rules = ["a", "b", "c"].map(id => ({ id, rule: "never", text: `Rule ${id}`, added_at: "2026-12-26T01:00:00Z", in_settings: true }));
    const answer = async items => {
      replies.update(() => ({ kind: "standing_instructions", request_id: sent.at(-1).request_id,
        lists: [{ scope: "every_project", items }, { scope: "overall_pm", items: [] }, { scope: "project", items: [] }] }));
      await settle();
    };
    const remove = async (id, detail) => {
      press(root.querySelector(`[aria-label="Remove: Rule ${id}"]`), { detail });
      await settle();
    };
    await answer(rules);
    const read = sent.length;
    await remove("a", 1);
    assert.equal(sent.length, read + 1);
    wait(0.1);
    await answer(rules.slice(1));
    wait(0.2);
    await remove("b", 2);
    assert.equal(sent.length, read + 1, "the next rule stays");
    await remove("b", 0);
    assert.equal(sent.length, read + 2, "a key waits for nothing");
    await answer(rules.slice(2));
    wait(0.5);
    await remove("c", 1);
    assert.equal(sent.length, read + 3, "a new press counts");
  });
}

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

test("a filled button never fades between its colours, and stays filled while its work goes on", () => {
  const css = readFileSync(new URL("../styles/components.css", import.meta.url), "utf8");
  // As strong as the rule of every button further down, or that one wins.
  assert.match(css, /:root\[data-theme\] \.wizard-button \{\s*transition:/);
  assert.match(css, /:root\[data-theme\] :is\(\.wizard-button:is\(\.primary, \.destructive\), [^{]*\) \{ transition-property: transform; \}/);
  const busy = css.split(':root[data-theme] .wizard-button.primary[aria-busy="true"]:disabled {')[1].split("}")[0];
  assert.match(busy, /background: var\(--color-button-bg\);\s*color: var\(--color-button-fg\);/);
});

test("less motion reaches both themes, and an answer or a rule on its way takes no press", () => {
  const read = name => readFileSync(new URL(`../styles/${name}.css`, import.meta.url), "utf8");
  // The themes name the durations on :root[data-theme], so a plain :root would lose to them.
  assert.match(read("tokens"), /prefers-reduced-motion: reduce\) \{\s*:root\[data-theme\] \{\s*--motion-fast: 0ms;/);
  // What the phone's page shows instead of movement is a slow fade.
  const still = read("tokens").split("prefers-reduced-motion: reduce")[1].split("}")[0];
  assert.doesNotMatch(still, /--motion-pulse:/);
  assert.match(read("components"), /\n\[data-settle\] \[data-moving\] \{ pointer-events: none; \}/);
});
