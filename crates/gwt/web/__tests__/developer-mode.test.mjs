import assert from "node:assert/strict";
import test from "node:test";

import { parseHTML } from "linkedom";

import { captureText, createDeveloperMode, developerModeNotes } from "../developer-mode.js";

const STATUS = {
  enabled: false,
  capture_next_start: null,
  capture: null,
  recorded: 0,
  losses: { thinned: 0, busy: 0, log: { overflowed: 0, write_failed: 0 } },
  kept_one_in: 1,
  cpu_percent_limit: 1,
};
const CAPTURE = { scope: "all", trigger: "user", started_at: "2026-12-25T06:00:00.000Z", seconds: 60, ended: null, entries: 0 };

function harness({ delivery = "sent" } = {}) {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  Object.defineProperty(window.HTMLSelectElement.prototype, "value", { configurable: true, writable: true, value: "" });
  const sent = [];
  const timers = new Map();
  let handle = 0;
  const mode = createDeveloperMode({
    window,
    send: message => { sent.push(message); return delivery; },
    scheduleTimeout: (run, wait) => { timers.set(++handle, { run, wait }); return handle; },
    cancelTimeout: id => timers.delete(id),
  });
  const host = document.querySelector("main");
  const tools = {
    row({ title, controls = [], details = [] }) {
      const element = document.createElement("section");
      element.setAttribute("data-title", title);
      element.append(...details, ...controls);
      return element;
    },
    toggle(_document, { label }) {
      const input = document.createElement("input");
      input.type = "checkbox";
      input.setAttribute("aria-label", label);
      return input;
    },
    button(label, onClick, { action }) {
      const element = document.createElement("button");
      element.textContent = label;
      element.dataset.action = action;
      element.addEventListener("click", onClick);
      return element;
    },
  };
  const release = mode.mount(host, tools);
  const find = selector => host.querySelector(selector);
  const answer = (change = {}, extra = {}) =>
    mode.apply({ kind: "developer_mode", request_id: sent.at(-1).request_id, status: { ...STATUS, ...change }, ...extra });
  const press = action => find(`[data-action="${action}"]`).dispatchEvent(new window.Event("click"));
  const visible = () => [...host.querySelectorAll("button")].filter(button => !button.hidden && !button.closest("[hidden]")).map(button => button.textContent);
  return { mode, host, sent, timers, release, find, answer, press, visible, window };
}

test("the state is read once when the tab opens and nothing can be pressed before", () => {
  const { sent, find, answer, timers } = harness();
  assert.deepEqual(sent, [{ kind: "developer_mode", request_id: 1, action: "status" }]);
  assert.ok(find('[aria-label="Developer Mode"]').disabled);
  answer({ enabled: true });
  assert.ok(find('[aria-label="Developer Mode"]').checked);
  assert.equal(find('[aria-label="Developer Mode"]').disabled, false);
  assert.equal(timers.size, 0, "nothing polls");
});

test("a switch sends one request and shows what gwt saved", () => {
  const { sent, find, answer, window } = harness();
  answer();
  const enabled = find('[aria-label="Developer Mode"]');
  enabled.checked = true;
  enabled.dispatchEvent(new window.Event("change"));
  assert.deepEqual(sent.at(-1), { kind: "developer_mode", request_id: 2, action: "set_enabled", enabled: true });
  answer({}, { error: "The settings could not be written." });
  assert.equal(enabled.checked, false);
  assert.equal(find('[data-developer-mode="error"]').textContent, "The settings could not be written.");

  const next = find('[aria-label="Record the next start"]');
  next.checked = true;
  next.dispatchEvent(new window.Event("change"));
  assert.deepEqual(sent.at(-1), { kind: "developer_mode", request_id: 3, action: "reserve_next_start", scope: "all" });
});

test("a record is read in full before it can be saved", () => {
  const { sent, find, answer, press, visible, timers } = harness();
  answer();
  assert.deepEqual(visible(), ["Record"]);
  find('[aria-label="What to record"]').value = "sent";
  find('[aria-label="How long to record"]').value = "300";
  press("developer-capture-start");
  assert.deepEqual(sent.at(-1), { kind: "developer_mode", request_id: 2, action: "start_capture", scope: "sent", seconds: 300 });

  answer({ capture: CAPTURE });
  assert.deepEqual(visible(), ["Stop"]);
  assert.equal(timers.size, 1);
  [...timers.values()][0].run();
  assert.equal(sent.at(-1).action, "status", "its end is read once");
  answer({ capture: { ...CAPTURE, ended: "time", entries: 2 } });
  assert.deepEqual(visible(), ["Review", "Discard"]);

  press("developer-capture-review");
  answer({ capture: { ...CAPTURE, ended: "time", entries: 2 } }, { document: "{\"count\":2}\n" });
  assert.equal(find("pre").textContent, "{\"count\":2}\n");
  assert.deepEqual(visible(), ["Review", "Discard", "Save file"]);

  press("developer-capture-discard");
  answer();
  assert.equal(find("pre").textContent, "");
  assert.deepEqual(visible(), ["Record"]);
});

test("a lost connection is said, and an old answer changes nothing", () => {
  const offline = harness({ delivery: "unavailable" });
  assert.match(offline.find('[data-developer-mode="error"]').textContent, /Not connected/);

  const { mode, find, answer } = harness();
  mode.apply({ request_id: 0, status: { ...STATUS, enabled: true } });
  assert.equal(find('[aria-label="Developer Mode"]').checked, false);
  answer({ enabled: true });
  assert.ok(find('[aria-label="Developer Mode"]').checked);
});

test("leaving the tab ends the wait", () => {
  const { answer, timers, release, host } = harness();
  answer({ capture: CAPTURE });
  assert.equal(timers.size, 1);
  release();
  assert.equal(timers.size, 0);
  assert.equal(host.childElementCount, 0);
});

test("missing records are counted by cause, and unknown is not zero", () => {
  assert.deepEqual(developerModeNotes(STATUS), []);
  const notes = developerModeNotes({
    ...STATUS, kept_one_in: 4, losses: { thinned: 1200, busy: 1, log: { overflowed: 1, write_failed: 0 } },
  });
  assert.match(notes[0], /Keeping 1 of 4 records: recording passed its limit of 1%/);
  assert.match(notes[1], /1,201 records left out .*1,200 over the limit, 1 while busy/);
  assert.match(notes[2], /lost 1 line since gwt started/);
  assert.match(developerModeNotes({ ...STATUS, losses: { thinned: 0, busy: 0, log: null } })[0], /cannot tell/);
  assert.match(captureText({ ...CAPTURE, ended: "full", entries: 20000 }), /20,000 records kept in memory\. It was full/);
  assert.match(captureText({ ...CAPTURE, trigger: "startup" }), /^Recording this start until/);
});
