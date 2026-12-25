import assert from "node:assert/strict";
import test from "node:test";
import { parseHTML } from "linkedom";

import { createDeveloperMode } from "../developer-mode.js";
import { createUiStateStore } from "../ui-state-store.js";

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
const settle = () => new Promise(resolve => setTimeout(resolve, 5));

function setUp({ delivery = "sent" } = {}) {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const sent = [];
  const timers = new Map();
  let handle = 0;
  const replies = createUiStateStore(null);
  const mode = createDeveloperMode({
    replies,
    send: message => { sent.push(message); return delivery; },
    scheduleTimeout: (run, wait) => { timers.set(++handle, { run, wait }); return handle; },
    cancelTimeout: id => timers.delete(id),
  });
  const host = document.querySelector("main");
  const release = mode.mount(host);
  const labelled = label => host.querySelector(`[aria-label="${label}"]`);
  const reply = async event => { replies.update(() => event); await settle(); };
  return {
    host, sent, timers, release, labelled, reply,
    answer: (change = {}, extra = {}) =>
      reply({ kind: "developer_mode", request_id: sent.at(-1).request_id, status: { ...STATUS, ...change }, ...extra }),
    press: async label => {
      const found = [...host.querySelectorAll("button")].find(node => node.textContent === label);
      assert.ok(found, `no “${label}” in: ${host.textContent}`);
      found.click();
      await settle();
    },
    choose: async (label, value) => {
      [...labelled(label).options].find(option => option.value === value).selected = true;
      labelled(label).dispatchEvent(new window.Event("change", { bubbles: true }));
      await settle();
    },
    offered: () => [...host.querySelectorAll("button, a")].map(node => node.textContent),
  };
}

test("the state is read once when the tab opens and nothing can be pressed before", async () => {
  const { sent, labelled, answer, timers } = setUp();
  assert.deepEqual(sent, [{ kind: "developer_mode", request_id: 1, action: "status" }]);
  assert.ok(labelled("Developer Mode").disabled);
  await answer({ enabled: true });
  assert.ok(labelled("Developer Mode").checked);
  assert.equal(labelled("Developer Mode").disabled, false);
  assert.equal(timers.size, 0, "nothing polls");
});

test("a switch sends one request and shows what gwt saved", async () => {
  const { host, sent, labelled, answer } = setUp();
  await answer();
  labelled("Developer Mode").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "developer_mode", request_id: 2, action: "set_enabled", enabled: true });
  await answer({}, { error: "The settings could not be written." });
  assert.equal(labelled("Developer Mode").checked, false);
  assert.equal(host.querySelector('[role="alert"]').textContent, "The settings could not be written.");

  labelled("Record the next start").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "developer_mode", request_id: 3, action: "reserve_next_start", scope: "all" });
  await answer({ capture_next_start: "all" });
  assert.equal(host.querySelector('[role="alert"]'), null);
  labelled("Record the next start").click();
  await settle();
  assert.equal(sent.at(-1).scope, null);
});

test("a record is read in full before it can be saved", async () => {
  const { host, sent, labelled, answer, press, choose, offered, timers } = setUp();
  await answer();
  assert.deepEqual(offered(), ["Record"]);
  await choose("What to record", "sent");
  await choose("How long to record", "300");
  await press("Record");
  assert.deepEqual(sent.at(-1), { kind: "developer_mode", request_id: 2, action: "start_capture", scope: "sent", seconds: 300 });

  await answer({ capture: CAPTURE });
  assert.deepEqual(offered(), ["Stop"]);
  assert.match(host.textContent, /Recording until .*Nothing is written to a file/);
  assert.equal(timers.size, 1);
  [...timers.values()][0].run();
  assert.equal(sent.at(-1).action, "status", "its end is read once");
  const ended = { capture: { ...CAPTURE, ended: "time", entries: 2 } };
  await answer(ended);
  assert.deepEqual(offered(), ["Review", "Discard"]);

  await press("Review");
  assert.equal(sent.at(-1).action, "document");
  await answer(ended, { document: "{\"count\":2}\n" });
  assert.equal(labelled("Recorded data").textContent, "{\"count\":2}\n");
  assert.deepEqual(offered(), ["Review", "Discard", "Save file"]);
  const save = host.querySelector("a");
  assert.equal(save.getAttribute("download"), "gwt-developer-mode-2026-12-25T06-00-00.jsonl");
  assert.equal(await (await fetch(save.getAttribute("href"))).text(), "{\"count\":2}\n", "the file is what was shown");

  await press("Discard");
  await answer();
  assert.equal(labelled("Recorded data"), null);
  assert.deepEqual(offered(), ["Record"]);
});

test("a lost connection is said, and an old answer changes nothing", async () => {
  const offline = setUp({ delivery: "unavailable" });
  await settle();
  assert.match(offline.host.querySelector('[role="alert"]').textContent, /Not connected/);

  const { reply, labelled, answer } = setUp();
  await reply({ request_id: 0, status: { ...STATUS, enabled: true } });
  assert.equal(labelled("Developer Mode").checked, false);
  await answer({ enabled: true });
  assert.ok(labelled("Developer Mode").checked);
});

test("leaving the tab ends the wait", async () => {
  const { answer, timers, release, host } = setUp();
  await answer({ capture: CAPTURE });
  assert.equal(timers.size, 1);
  release();
  assert.equal(timers.size, 0);
  assert.equal(host.childElementCount, 0);
});

test("missing records are counted by cause, and unknown is not zero", async () => {
  const { host, answer } = setUp();
  await answer();
  assert.doesNotMatch(host.textContent, /left out|lost|cannot tell/);
  await answer({ kept_one_in: 4, losses: { thinned: 1200, busy: 1, log: { overflowed: 1, write_failed: 0 } } });
  assert.match(host.textContent, /Keeping 1 of 4 records: recording passed its limit of 1%/);
  assert.match(host.textContent, /1,201 records left out .*1,200 over the limit, 1 while busy/);
  assert.match(host.textContent, /lost 1 line since gwt started/);
  await answer({ losses: { thinned: 0, busy: 0, log: null } });
  assert.match(host.textContent, /cannot tell whether its log lost records/);
  await answer({ capture: { ...CAPTURE, ended: "full", entries: 20000 } });
  assert.match(host.textContent, /20,000 records kept in memory\. It was full/);
  await answer({ capture: { ...CAPTURE, trigger: "startup" } });
  assert.match(host.textContent, /Recording this start until/);
});
