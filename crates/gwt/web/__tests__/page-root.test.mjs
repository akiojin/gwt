// Issue #9189: every island of a page belongs to one React root.
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { mountIsland } from "../react/islands.js";
import { createUiStateStore } from "../ui-state-store.js";

const isRoot = element => Object.keys(element).some(key => key.startsWith("__reactContainer$"));
const notices = (offline = "") => createUiStateStore({ offline, opened: null, error: "" });

function page() {
  const { document, window } = parseHTML("<html><body></body></html>");
  globalThis.window ??= window;
  globalThis.document ??= document;
  const place = (parent = document.body) => parent.appendChild(document.createElement("div"));
  // The page's root is the one element that React renders into by itself.
  const roots = [];
  const createElement = document.createElement.bind(document);
  document.createElement = (...args) => { const element = createElement(...args); roots.push(element); return element; };
  return { document, window, place, roots: () => roots.filter(isRoot) };
}

test("a page has one React root, however many islands it shows and takes away", () => {
  const { document, place, roots } = page();
  const islands = [place(), place(), place()].map((container, index) => mountIsland("hub-notices", container, { store: notices(`Offline ${index}`) }));
  assert.equal(roots().length, 1);
  assert.equal(roots()[0].isConnected, false, "the root itself holds nothing of the page");
  assert.deepEqual([...document.querySelectorAll(".gwt-hub__offline")].map(node => node.textContent), ["Offline 0", "Offline 1", "Offline 2"]);
  islands[1].unmount();
  assert.deepEqual([...document.querySelectorAll(".gwt-hub__offline")].map(node => node.textContent), ["Offline 0", "Offline 2"]);
  mountIsland("route-not-found", place(), { homeHref: "/" });
  assert.equal(roots().length, 1);
  assert.throws(() => islands[1].update({ store: notices() }), /is unmounted/);
  islands[1].unmount();
});

test("an island takes the place of what stood there, and leaves it empty", () => {
  const { place } = page(), container = place();
  container.innerHTML = "<p>Loading…</p>";
  const island = mountIsland("route-not-found", container, { homeHref: "/" });
  assert.equal(container.children.length, 1);
  assert.equal(container.firstElementChild.className, "route-not-found");
  island.unmount();
  assert.equal(container.childNodes.length, 0);
});

test("an island that fails is reported and leaves the others alone, and its next update draws it", () => {
  const { place, document } = page(), reported = [];
  const before = globalThis.reportError;
  globalThis.reportError = error => reported.push(error.message);
  try {
    mountIsland("hub-notices", place(), { store: notices("Offline") });
    const container = place(), store = notices("Back");
    const broken = mountIsland("hub-notices", container, {});
    assert.equal(reported.length, 1);
    assert.equal(container.childNodes.length, 0);
    assert.equal(document.querySelector(".gwt-hub__offline").textContent, "Offline");
    broken.update({ store });
    assert.equal(container.querySelector(".gwt-hub__offline").textContent, "Back");
  } finally {
    globalThis.reportError = before;
  }
});

test("a press inside an island also reaches the island around it", () => {
  const { document, window, place } = page(), touched = [], pressed = [];
  let places;
  mountIsland("split-surfaces", place(), { onPlaces: found => { places = found; }, onTouched: () => touched.push("pane"), onKey() {} });
  mountIsland("terminal-host", place(places.body), { id: "agent-1", open() {}, onPress: () => pressed.push("terminal") });
  const terminal = document.querySelector(".terminal-root");
  terminal.dispatchEvent(new window.Event("pointerdown", { bubbles: true }));
  terminal.dispatchEvent(new window.Event("mousedown", { bubbles: true }));
  assert.deepEqual([touched, pressed], [["pane"], ["terminal"]]);
});
