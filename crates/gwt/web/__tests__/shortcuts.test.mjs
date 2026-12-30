// operator-design-system FR-074 to FR-077: the shared keys, their list, and
// where they do nothing.
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { installShortcuts } from "../shortcuts.js";

const settled = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };

function page({ hub = false, commandKey = true, touch = false } = {}) {
  const { document, window } = parseHTML(`<!doctype html><html><body><div id="list"></div><p id="text"></p>
    <textarea id="draft"></textarea><div class="xterm"><textarea id="terminal"></textarea></div>
    <div id="backdrop" aria-hidden="true"><div role="dialog" aria-modal="true"></div></div></body></html>`);
  globalThis.document = document;
  globalThis.window = window;
  window.matchMedia = () => ({ matches: touch });
  const ran = [];
  const toggle = installShortcuts({ document, container: document.getElementById("list"), hub, commandKey, run: command => ran.push(command) });
  // Presses a key and answers whether gwt took it.
  const press = (key, { at = "text", ...held } = {}) => {
    const event = new window.Event("keydown", { bubbles: true, cancelable: true });
    Object.assign(event, { key, metaKey: commandKey, ctrlKey: !commandKey, shiftKey: false, altKey: false, repeat: false, ...held });
    document.getElementById(at).dispatchEvent(event);
    return event.defaultPrevented;
  };
  const shown = () => document.getElementById("op-hotkey-overlay").dataset.open === "true";
  return { document, ran, press, toggle, shown };
}

test("each key opens its screen, from a text field and a terminal too", () => {
  const { ran, press } = page();
  for (const key of ["1", "2", "3", "4", "k", ",", "l", "b", "g"]) assert.equal(press(key), true, key);
  assert.deepEqual(ran, ["open-home", "open-needs", "open-tasks", "open-terminals", "open-search", "open-settings", "open-logs",
    "toggle-navigation", "talk-to-pm"]);
  ran.length = 0;
  assert.ok(press("1", { at: "draft" }) && press("3", { at: "terminal" }));
  assert.deepEqual(ran, ["open-home", "open-tasks"]);
  assert.equal(press("o"), false, "the project's page opens a folder itself");
  assert.equal(press("1", { isComposing: true }), false);
});

test("Ctrl stays with a terminal, and with the text fields of a Mac", () => {
  const { ran, press } = page({ commandKey: false });
  assert.equal(press("k", { at: "terminal" }), false);
  assert.equal(press("k", { at: "draft" }), true);
  assert.deepEqual(ran, ["open-search"]);
  const mac = page();
  assert.equal(mac.press("k", { at: "draft", metaKey: false, ctrlKey: true }), false);
});

test("holding a key runs it once, and an open dialog keeps its page", () => {
  const { document, ran, press } = page();
  press("b");
  assert.equal(press("b", { repeat: true }), true);
  assert.deepEqual(ran, ["toggle-navigation"]);
  document.getElementById("backdrop").removeAttribute("aria-hidden");
  assert.equal(press("1"), false);
  assert.equal(press("/"), false);
  assert.equal(ran.length, 1);
});

test("the list opens with / or ?, closes the same way, and leaves for the screen that is chosen", async () => {
  const { document, ran, press, shown } = page();
  assert.equal(press("/"), true);
  await settled();
  assert.equal(shown(), true);
  assert.deepEqual([...document.querySelectorAll(".op-hotkey-card__row")].slice(-3).map(row => row.textContent), ["This list⌘/", "SendEnter", "New lineShiftEnter"]);
  press("?", { shiftKey: true });
  await settled();
  assert.equal(shown(), false);
  press("/");
  await settled();
  press("3");
  await settled();
  assert.deepEqual([shown(), ran], [false, ["open-tasks"]]);
});

test("Home opens a folder itself, names Ctrl where there is no ⌘, and has no agents to step through", () => {
  const { document, ran, press } = page({ hub: true, commandKey: false });
  assert.equal(press("o"), true);
  assert.deepEqual(ran, ["open-project"]);
  assert.equal(press("o", { at: "draft" }), false);
  const text = document.getElementById("list").textContent;
  assert.match(text, /HomeCtrl1/);
  assert.doesNotMatch(text, /running agent|⌘/);
});

test("where a person types by touch, the list says that Enter starts a new line", () => {
  const { document } = page({ hub: true, touch: true });
  assert.deepEqual([...document.querySelectorAll(".op-hotkey-card__row")].slice(-2).map(row => row.textContent), ["New lineEnter", "Send⌘Enter"]);
});
