// operator-design-system FR-081 to FR-087: what somebody needs who goes through
// gwt by keys, hears it, or reads it in larger letters. The same checks run in
// a real browser in playwright/tests/usable-by-everyone.spec.ts.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { createAppChrome } from "../app-chrome.js";
import { createSplitSurfaces } from "../split-surfaces.js";
import { createUiStateStore } from "../ui-state-store.js";

const read = name => readFileSync(new URL(`../${name}`, import.meta.url), "utf8");
const html = read("index.html"), app = read("styles/app.css"), components = read("styles/components.css");
const settle = (ms = 0) => new Promise(resolve => setTimeout(resolve, ms));

// linkedom keeps no focus of its own.
function page() {
  const { document, window } = parseHTML(html);
  let active = document.body;
  Object.defineProperty(document, "activeElement", { configurable: true, get: () => active.isConnected ? active : document.body });
  window.HTMLElement.prototype.focus = function () { active = this; };
  globalThis.document = document;
  globalThis.window = window;
  const press = async (key, target = document.activeElement) => {
    const event = new window.Event("keydown", { bubbles: true, cancelable: true });
    event.key = key;
    target.dispatchEvent(event);
    await settle();
    return event;
  };
  return { document, window, press };
}

function screens() {
  const fixture = page(), { document } = fixture, opened = [];
  const chrome = createAppChrome({ document, currentKey: "aaaaaaaaaaaaaaaa",
    handlers: Object.fromEntries(["history", "specs", "index", "branches", "logs", "project-settings"].map(id => [id, () => opened.push(id)])) });
  chrome.mountContext(document.getElementById("app-head-context"));
  chrome.mountProjectScreens(document.getElementById("project-screens"));
  return { ...fixture, opened, more: document.querySelector("[data-project-more]") };
}

test("a menu opens on its first item, and the arrows go round it", async () => {
  const { document, more, press } = screens();
  const on = () => document.activeElement.textContent.trim();
  more.click();
  await settle();
  assert.equal(on(), "Agent history");
  const down = await press("ArrowDown");
  assert.equal(down.defaultPrevented, true, "the page does not scroll");
  assert.equal(on(), "Specs");
  await press("End");
  assert.equal(on(), "Settings");
  await press("ArrowDown");
  assert.equal(on(), "Agent history", "after the last comes the first");
  await press("ArrowUp");
  assert.equal(on(), "Settings");
  await press("Home");
  assert.equal(on(), "Agent history");
});

test("Escape and Tab leave a menu from the button that opened it", async () => {
  const { document, more, press } = screens();
  for (const key of ["Escape", "Tab"]) {
    more.click();
    await settle();
    assert.equal(more.getAttribute("aria-expanded"), "true");
    const event = await press(key);
    assert.equal(more.getAttribute("aria-expanded"), "false", key);
    assert.ok(document.activeElement === more, key);
    if (key === "Tab") assert.equal(event.defaultPrevented, false, "the browser goes on to the next control");
  }
});

test("the first Tab offers the way past the navigation", () => {
  const { document } = screens();
  const main = document.querySelector("main");
  const skip = document.querySelector("#app-head .skip-link");
  assert.equal(document.querySelector("#app-head button"), skip);
  skip.click();
  assert.ok(document.activeElement === main);
  assert.equal(document.querySelectorAll("main").length, 1);
});

test("a screen that takes another's place takes the keyboard when nothing else has it", async () => {
  const { document } = page();
  const main = document.querySelector("main");
  const pressed = document.createElement("button"), chat = document.createElement("section"), kept = document.createElement("button");
  document.body.append(kept);
  chat.append(pressed);
  const surfaces = createSplitSurfaces({
    document, windowCatalogModel: createUiStateStore({ catalog: { version: 0 } }), getWindows: () => [], getElement: () => null,
    openSurface() {}, onChange() {}, onLayout() {},
    onChatHost: (tab, host) => { if (tab !== "chat") return; if (host) host.append(chat); else chat.remove(); },
  });
  surfaces.show("chat");
  await settle(80);
  assert.ok(document.activeElement === document.body, "a page that only opens leaves the keyboard at its start");
  surfaces.show("branches");
  await settle(80);
  assert.ok(document.activeElement === document.body, "nobody uses the keyboard yet");
  surfaces.show("chat");
  pressed.focus();
  surfaces.show("branches");
  await settle(80);
  assert.ok(document.activeElement === main);
  assert.equal(main.getAttribute("aria-label"), "Branches");
  kept.focus();
  surfaces.show("specs");
  await settle(80);
  assert.ok(document.activeElement === kept, "what is still there keeps it");
  surfaces.dispose();
});

test("letters grow with the size the person chose", () => {
  for (const [name, css] of [["app.css", app], ["components.css", components]]) {
    assert.deepEqual(css.match(/font-size:\s*[\d.]+px|font:[^;]*\s[\d.]+px[^;]*;/g) ?? [], [], name);
  }
  // A plain button's height gives way to the phone sizes and to a 44px target.
  assert.match(app, /\n:where\(\.wizard-button\) \{ min-height: 30px; \}\n:where\(\.wizard-button\.is-compact\) \{ min-height: 26px; \}\n@media \(max-width: 600px\)/);
  assert.match(app.slice(app.indexOf("\n.arrange-button {")).split("}")[0], /min-height:/);
  for (const button of [".wizard-button", ".wizard-button.is-compact", ".arrange-button"]) {
    const rule = app.slice(app.indexOf(`\n${button} {`)).split("}")[0];
    assert.doesNotMatch(rule, /[\s;]height:/, `${button} holds two lines and larger letters`);
    if (button !== ".arrange-button") assert.doesNotMatch(rule, /min-height:/, `${button} gives way to a 44px target`);
  }
});

test("the buttons of a dialog never lie on its fields", () => {
  assert.match(app, /\n\.modal-body \{\s*flex: 1 0 auto;/);
  assert.match(app, /:is\(\.is-sheet, \.is-wizard\) > \.modal-body[^{]*\{ flex: 1; min-height: 0; \}/);
});

test("quiet words can still be read, and what is hidden cannot be reached", () => {
  assert.match(app, /\n::placeholder \{ color: var\(--color-text-muted\); opacity: 1; \}/);
  assert.doesNotMatch(app, /\.gwt-account\[data-off\][^{]*gwt-env__open[^{]*\{[^}]*opacity/);
  const hidden = components.slice(components.indexOf("\n.op-hotkey-overlay {")).split("}")[0];
  assert.match(hidden, /visibility: hidden/);
});

test("a notice rests above the box one writes in and the buttons at the foot, on every screen that has them", () => {
  const css = app + components, uses = [...css.matchAll(/anchor\((--[\w-]+)/g)].map(([, name]) => name);
  assert.ok(uses.includes("--notice-composer"));
  for (const name of new Set(uses)) assert.match(css, new RegExp(`anchor-name: ${name};`), `something carries ${name}`);
  const boxes = ["HomeConversation", "TaskConversation"].flatMap(surface => [...readFileSync(new URL(`../../web-react/src/surfaces/${surface}.jsx`, import.meta.url), "utf8")
    .matchAll(/<form className="([\w-]+__composer)"/g)].map(([, name]) => name));
  assert.ok(boxes.length >= 2);
  const carriers = css.match(/([^{}]*)\{ anchor-name: --notice-composer; \}/)[1];
  for (const name of [...boxes, "repo-screen__picked"]) assert.match(carriers, new RegExp(`\\.${name}\\b`));
});
