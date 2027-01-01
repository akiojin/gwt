// The name and icon of the Project Manager: work-slots FR-002,
// settings-and-profiles FR-048.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { mountHubApp } from "../hub-app.js";
import { pmFace, pmText, pmWho } from "../pm-look.js";
import { whileDisconnected } from "../connection-overlay.js";
import { createPmLookSettings } from "../pm-look-settings.js";
import { createUiStateStore } from "../ui-state-store.js";

// Home gets a window whose clock stands still.
const drawn = () => new Promise(resolve => setImmediate(() => setImmediate(resolve)));

test("a name stands with its role, and without one the role stands alone", () => {
  assert.deepEqual(pmWho({ name: "Test Pilot" }), { name: "Test Pilot", role: "Project Manager" });
  assert.deepEqual(pmWho({ name: "Test Pilot" }, "Alpha"), { name: "Test Pilot", role: "Alpha PM" });
  for (const none of [null, undefined, { name: "" }]) assert.deepEqual(pmWho(none, "Alpha"), { name: "Alpha PM", role: "" });
  assert.deepEqual([pmText({ name: "Test Pilot" }, "Alpha"), pmText(null)], ["Test Pilot (Alpha PM)", "Project Manager"]);
});

test("the face is a picture, a drawing or the first letter, and never empty", () => {
  // Nothing was chosen: the foreman of the building site (task-site).
  assert.deepEqual(pmFace(null), { glyph: "P", foreman: true });
  assert.deepEqual(pmFace({ name: "" }), { glyph: "P", foreman: true });
  // One face for this computer: the letter is never that of a project.
  assert.deepEqual(pmFace({ name: "", color: 2 }, "alpha"), { glyph: "P", color: 2 });
  assert.deepEqual(pmFace({ name: "テスト", color: 3 }), { glyph: "テ", color: 3 });
  assert.deepEqual(pmFace({ name: "Test Pilot", color: 9 }), { glyph: "T" });
  assert.deepEqual(pmFace({ name: "Test Pilot", drawing: "owl", color: 3 }), { glyph: "🦉", drawing: "owl" });
  assert.deepEqual(pmFace({ name: "Test Pilot", drawing: "unicorn" }), { glyph: "T" });
  assert.deepEqual(pmFace({ name: "Test Pilot", picture: "/project-pictures/a.png" }), { imageUrl: "/project-pictures/a.png", glyph: "T" });
  // A picture that a phone could not be given: chosen, but not to be drawn.
  assert.deepEqual(pmFace({ name: "", picture: "" }), { glyph: "P" });
});

test("without a name the choice without a color is the foreman, and says so", async () => {
  const f = settings();
  await f.button("Change");
  assert.ok(f.host.querySelector('.pm-look__choice[title="The foreman"] [data-pm-foreman]'));
  assert.equal(f.host.querySelector('[title="Letter without a color"]'), null);
  const named = settings({ look: { name: "Test Pilot" } });
  await named.button("Change");
  assert.equal(named.host.querySelector('.pm-look__choice[title="Letter without a color"]').textContent, "T");
});

function settings({ look = { name: "" }, went = "sent", ...more } = {}) {
  const { document, window } = parseHTML("<main></main>");
  globalThis.window ??= window;
  globalThis.document ??= document;
  const sent = [], side = createUiStateStore({ pmLook: look });
  const screen = createPmLookSettings({ window, side, send: message => { sent.push(message); return went; }, ...more });
  const host = document.querySelector("main");
  const release = screen.mount(host);
  const press = async (selector, kind = "click", extra = {}) => {
    const node = host.querySelector(selector);
    assert.ok(node, selector);
    node.dispatchEvent(Object.assign(new window.Event(kind, { bubbles: true, cancelable: true }), extra));
    await drawn();
  };
  const button = async label => {
    const node = [...host.querySelectorAll("button")].find(node => node.textContent === label);
    assert.ok(node, label);
    node.dispatchEvent(new window.Event("click", { bubbles: true }));
    await drawn();
  };
  return { host, sent, side, screen, press, button, release, window };
}

test("a name is saved when the field is left, and only when it changed", async () => {
  const f = settings();
  const field = f.host.querySelector("input[type=text]");
  assert.equal(field.getAttribute("placeholder"), "Project Manager");
  field.value = "Test Pilot";
  await f.press("input[type=text]", "change");
  assert.deepEqual(f.sent, [{ kind: "set_pm_look", name: "Test Pilot" }]);
  f.screen.receive({});
  f.side.update(() => ({ pmLook: { name: "Test Pilot" } }));
  await drawn();
  assert.equal(f.host.querySelector(".pm-look__now").textContent, "TTest PilotProject Manager");
  field.value = " Test Pilot ";
  await f.press("input[type=text]", "change");
  assert.equal(f.sent.length, 1);
});

test("a letter's color and a drawing are saved at once, and what is used now is marked", async () => {
  const f = settings({ look: { name: "Test Pilot", drawing: "fox" } });
  assert.equal(f.host.querySelectorAll(".pm-look__choice").length, 0, "the choices come once they are asked for");
  await f.button("Change");
  assert.deepEqual([...f.host.querySelectorAll('.pm-look__choice[aria-pressed="true"]')].map(node => node.title), ["Fox"]);
  await f.press('[title="Letter on color 2"]');
  f.screen.receive({});
  await drawn();
  await f.press('[title="Owl"]');
  assert.deepEqual(f.sent.map(({ icon }) => icon), [{ kind: "initial", color: 2 }, { kind: "drawing", id: "owl" }]);
});

test("a name and an icon can both be taken off again", async () => {
  const f = settings({ look: { name: "Test Pilot", color: 1 } });
  await f.button("Remove name and icon");
  assert.deepEqual(f.sent, [{ kind: "set_pm_look", name: "", icon: { kind: "initial" } }]);
  f.side.update(() => ({ pmLook: { name: "" } }));
  await drawn();
  assert.doesNotMatch(f.host.textContent, /Remove name and icon/);
});

test("the part of a picture that is used is chosen before it is saved", async () => {
  const image = { src: "data:image/png;base64,big", naturalWidth: 400, naturalHeight: 200 }, crops = [];
  const f = settings({ open: async () => image, draw: async (_, from, chosen) => { crops.push([from, chosen]); return "data:image/png;base64,small"; } });
  await f.button("Change");
  const input = f.host.querySelector("[data-pm-picture-file]");
  Object.defineProperty(input, "files", { value: [{ name: "face.png", size: 10 }], configurable: true });
  await f.press("[data-pm-picture-file]", "change");
  await drawn();
  const shown = f.host.querySelector(".pm-crop__stage img");
  assert.match(shown.getAttribute("style"), /width: ?200%;height: ?100%;left: ?-50%;top: ?0%|width: ?200%; ?height: ?100%; ?left: ?-50%; ?top: ?-?0%/);
  assert.equal(f.sent.length, 0);
  for (let press = 0; press < 3; press++) await f.press(".pm-crop__stage", "keydown", { key: "ArrowLeft" });
  await f.button("Use this picture");
  assert.ok(f.host.querySelector("[data-pm-crop]"), "the chosen part stays until gwt has it");
  f.screen.receive({ error: "gwt could not read this picture." });
  await drawn();
  assert.ok(f.host.querySelector("[data-pm-crop]"), "a refusal keeps what was chosen");
  await f.button("Use this picture");
  f.screen.receive({});
  await drawn();
  assert.equal(crops[0][0], image);
  assert.ok(crops[0][1].x < 0.5 && crops[0][1].y === 0.5, "it was moved to the left part");
  assert.deepEqual(f.sent.at(-1), { kind: "set_pm_look", icon: { kind: "picture", png: "small" } });
  assert.equal(f.host.querySelector("[data-pm-crop]"), null);
});

test("a file that cannot be used, a refusal and a lost connection say why", async () => {
  const f = settings({ open: async () => { throw new Error("This file is larger than 10 MB. Choose a smaller one."); } });
  await f.button("Change");
  Object.defineProperty(f.host.querySelector("[data-pm-picture-file]"), "files", { value: [{ name: "a.png" }], configurable: true });
  await f.press("[data-pm-picture-file]", "change");
  await drawn();
  const problem = () => f.host.querySelector("[role=alert]").textContent;
  assert.match(problem(), /larger than 10 MB/);
  await f.press('[title="Owl"]');
  f.screen.receive({ error: "Choose one of the drawings." });
  await drawn();
  assert.equal(problem(), "Choose one of the drawings.");
  const away = settings({ went: "unavailable" });
  await away.button("Change");
  await away.press('[title="Owl"]');
  assert.match(away.host.querySelector("[role=alert]").textContent, /not connected/);
  assert.equal(whileDisconnected({ kind: "set_pm_look" }), "refuse", "it is not held back and sent later");
  const cut = settings();
  cut.screen.connectionLost();
  await drawn();
  assert.equal(cut.host.querySelector("[role=alert]").textContent, "", "nothing was under way");
  await cut.button("Change");
  await cut.press('[title="Owl"]');
  cut.screen.connectionLost();
  await drawn();
  assert.match(cut.host.querySelector("[role=alert]").textContent, /connection was lost before gwt answered/);
});

test("Home shows the chosen name and icon at once, with the role beside them", async () => {
  const { document, window } = parseHTML(readFileSync(new URL("../index.html", import.meta.url), "utf8"));
  globalThis.document = document;
  globalThis.window = window;
  let socket = null;
  class FakeSocket {
    static OPEN = 1;
    constructor() { this.readyState = 0; this.handlers = {}; socket = this; }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    send() {}
    close() {}
    deliver(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  mountHubApp({ document, window: Object.assign(window, { location: { href: "http://127.0.0.1:4545/", pathname: "/" }, WebSocket: FakeSocket,
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {} }) });
  socket.readyState = 1;
  socket.handlers.open();
  const list = look => socket.deliver({ kind: "side_list", full: true, projects: [], tasks: [], removed: [], pm: null, pm_look: look });
  const head = () => [...document.querySelectorAll(".gwt-home__head :is(.gwt-home__face, .gwt-home__name, .gwt-home__role)")].map(node => node.textContent.trim());
  const foreman = () => Boolean(document.querySelector(".gwt-home__head .gwt-home__face .site-person[data-trade=foreman]"));
  await drawn();
  assert.deepEqual([...head(), foreman()], ["", "Project Manager", "Your PM ·", true]);
  list({ name: "Test Pilot", drawing: "bear" });
  await drawn();
  assert.deepEqual([...head(), foreman()], ["🐻", "Test Pilot", "Project Manager ·", false]);
  assert.equal(document.querySelector("[data-home-greeting] [data-pm-role]").textContent, "PM");
  // A read that began before the change still brings the old look.
  socket.deliver({ kind: "home_conversation", request_id: 1, pm: { name: "Old Name" }, projects: [] });
  await drawn();
  assert.deepEqual(head(), ["🐻", "Test Pilot", "Project Manager ·"]);
  list({ name: "" });
  await drawn();
  assert.deepEqual([...head(), foreman()], ["", "Project Manager", "Your PM ·", true]);
});
