import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

// A page in WebKit, as far as a conversion goes: a field that is emptied or
// removed in the middle of one takes no converted words any more, and only a
// change by the editor ends it.
const page = new EventTarget();
globalThis.addEventListener = page.addEventListener.bind(page);
globalThis.removeEventListener = page.removeEventListener.bind(page);
const { endConversion } = await import("../conversion.js");
const { ProjectScreen, keptWords } = await import("../project.js");

let document, active, converting;
const tell = (kind, target) => {
  const event = new Event(kind);
  Object.defineProperty(event, "target", { value: target });
  page.dispatchEvent(event);
  return event;
};
beforeEach(() => {
  tell("compositionend");
  ({ document } = parseHTML("<!doctype html><html><body></body></html>"));
  globalThis.document = document;
  globalThis.CompositionEvent = document.defaultView.Event;
  globalThis.CustomEvent = document.defaultView.CustomEvent;
  active = converting = null;
  Object.defineProperty(document, "activeElement", { get: () => active });
  document.execCommand = (command, _ui, text) => {
    if (active.readOnly) return false;
    active.value = command === "delete" ? "" : active.value + text;
    if (command === "delete") converting = null;
    // The page hears of it like of a key.
    let heard = true;
    const event = new Event("input");
    event.stopImmediatePropagation = () => (heard = false);
    Object.defineProperty(event, "target", { value: active });
    page.dispatchEvent(event);
    if (heard) active.oninput?.();
    return true;
  };
});
const convert = (field, text) => {
  field.select = field.focus = () => field.closest("[hidden]") || (active = field);
  field.blur = () => (active = null);
  active = converting = field;
  field.value = text;
  tell("compositionupdate", field);
  field.oninput?.();
};

test("a conversion ends with its words in the field, and the page hears nothing", () => {
  const field = document.body.appendChild(document.createElement("textarea"));
  let heard = 0;
  field.oninput = () => heard++;
  convert(field, "日本語");
  endConversion(document);
  assert.ok(converting === null);
  assert.deepEqual([field.value, heard, active === field], ["日本語", 1, true]);
  // The field was left already: the keyboard does not come back for it.
  convert(field, "日本語");
  active = null;
  endConversion(document);
  assert.deepEqual([field.value, converting === null, active === null], ["日本語", true, true]);
});

test("nothing happens without a conversion, or once its field is gone", () => {
  const field = document.body.appendChild(document.createElement("textarea"));
  document.execCommand = () => assert.fail("no conversion");
  endConversion(document);
  convert(field, "日本語");
  tell("compositionend", field);
  endConversion(document);
  convert(field, "日本語");
  field.remove();
  endConversion(document);
});

test("the words of a field out of sight never go into another one, and one elsewhere goes on", () => {
  const pane = document.body.appendChild(document.createElement("div"));
  const [field, other] = [pane, document.body].map(node => node.appendChild(document.createElement("textarea")));
  convert(field, "日本語");
  pane.hidden = true;
  other.value = "make test";
  active = other;
  endConversion(document);
  assert.deepEqual([field.value, other.value, active === other], ["日本語", "make test", true]);
  convert(other, "続き");
  endConversion(pane);
  assert.ok(converting === other);
  endConversion(document);
  assert.deepEqual([converting === null, other.value, active === other], [true, "続き", true]);
});

test("the words after a conversion that the page ended get a start of their own", () => {
  const field = document.body.appendChild(document.createElement("textarea"));
  let starts = 0;
  field.addEventListener("compositionstart", () => starts++);
  tell("compositionstart", field);
  tell("compositionupdate", field);
  assert.equal(starts, 0);
  convert(field, "日本語");
  endConversion(document);
  starts = 0;
  tell("compositionupdate", field);
  tell("compositionupdate", field);
  assert.equal(starts, 1);
});

const element = (name, properties = {}, ...children) => {
  const node = Object.assign(document.createElement(name), { setSelectionRange() {}, focus() {} }, properties);
  node.append(...children);
  return node;
};
const view = (...ids) => ({ kind: "mobile_project", pm: { state: "ready" }, messages: [], problem: null, tasks: [],
  questions: ids.map(id => ({ id, question: `Which ${id}?`, options: [], at: new Date().toISOString() })) });
const project = () => {
  const screen = new ProjectScreen(element, { ask: () => new Promise(() => {}), kept: keptWords() });
  document.body.append(screen.node);
  screen.receive(view("q"));
  return screen;
};

test("a conversion goes on while its field stays as it is", () => {
  const one = project(), two = project();
  one.show("pm");
  convert(one.message, "しんちょく");
  one.show("pm");
  one.receive(view("q", "r"));
  // What the person does with another computer is not about this field.
  two.write("q");
  two.run("q", { ask: "later", question: "q" });
  two.show("questions");
  assert.ok(converting === one.message);
  one.show("terminal");
  assert.deepEqual([converting === null, one.message.value], [true, "しんちょく"]);
});

test("a question that was left in the middle of a conversion holds no later one back", async () => {
  const screen = project(), drawn = () => new Promise(done => setTimeout(done, 5));
  screen.show("questions");
  const field = screen.questions.querySelector("textarea");
  convert(field, "へんとう");
  field.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
  screen.receive(view("q", "r"));
  assert.equal(screen.questions.querySelectorAll("textarea").length, 1, "the field being written in stays");
  // WebKit tells nobody that the page ended it.
  screen.show("terminal");
  await drawn();
  assert.equal(screen.questions.querySelectorAll("textarea").length, 2);
  assert.equal(screen.questions.querySelector("textarea").value, "へんとう");
  screen.receive(view("r"));
  assert.equal(screen.questions.querySelectorAll("textarea").length, 1);
  // So it is where the questions of several computers stand on one page.
  const list = document.body.appendChild(document.createElement("div"));
  list.append(screen.questions);
  const last = screen.questions.querySelector("textarea");
  convert(last, "とちゅう");
  screen.receive(view("r", "s", "t"));
  assert.equal(screen.questions.querySelectorAll("textarea").length, 1);
  endConversion(document);
  await drawn();
  assert.equal(screen.questions.querySelectorAll("textarea").length, 3);
});

test("what is sent in the middle of a conversion is whole, and ends it before the field changes", () => {
  const asked = [];
  // The field is locked or replaced as soon as the ask is on its way.
  const ask = ask => (asked.push([ask.text, converting]), new Promise(() => {}));
  const screen = new ProjectScreen(element, { ask, kept: keptWords() });
  document.body.append(screen.node);
  screen.receive({ kind: "mobile_project", pm: { state: "ready" }, messages: [], problem: null, tasks: [],
    questions: [{ id: "q", question: "Which?", options: [], at: new Date().toISOString() }] });
  convert(screen.message, "進めて");
  screen.tell();
  assert.deepEqual(asked.pop(), ["進めて", null]);
  screen.write("q");
  const answer = screen.questions.querySelector("textarea");
  convert(answer, "変換");
  screen.questions.querySelector("form").onsubmit({ preventDefault() {} });
  assert.deepEqual(asked.pop(), ["変換", null]);
});
