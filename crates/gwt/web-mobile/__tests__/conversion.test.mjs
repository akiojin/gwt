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
  field.select = field.focus = () => (active = field);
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
  endConversion();
  assert.equal(converting, null);
  assert.deepEqual([field.value, heard, active === field], ["日本語", 1, true]);
  // The field was left already: the keyboard does not come back for it.
  convert(field, "日本語");
  active = null;
  endConversion();
  assert.deepEqual([field.value, converting, active], ["日本語", null, null]);
});

test("nothing happens without a conversion, or once its field is gone", () => {
  const field = document.body.appendChild(document.createElement("textarea"));
  document.execCommand = () => assert.fail("no conversion");
  endConversion();
  convert(field, "日本語");
  tell("compositionend", field);
  endConversion();
  convert(field, "日本語");
  field.remove();
  endConversion();
});

test("what is sent in the middle of a conversion is whole, and ends it before the field changes", () => {
  const element = (name, properties = {}, ...children) => {
    const node = Object.assign(document.createElement(name), { setSelectionRange() {}, focus() {} }, properties);
    node.append(...children);
    return node;
  };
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
