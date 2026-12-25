/* pm-conversation-home FR-035 — what is wrong with gwt as a whole is told in the
 * chat, once per cause, and marked on Home everywhere else. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createChatNotices, noticeMark } from "../chat-notices.js";
import { createProjectChat } from "../project-chat.js";

const START = Date.parse("2026-12-25T10:00:00Z");

function clock() {
  let at = START, next = 1;
  const timers = new Map();
  return {
    timers,
    options: { now: () => at, setTimeoutFn: (run, delay) => { timers.set(next, { run, due: at + delay }); return next++; }, clearTimeoutFn: id => timers.delete(id) },
    pass(ms) {
      const end = at + ms;
      for (;;) {
        const [id, timer] = [...timers].filter(([, { due }]) => due <= end).sort(([, a], [, b]) => a.due - b.due)[0] ?? [];
        if (!timer) break;
        timers.delete(id);
        at = timer.due;
        timer.run();
      }
      at = end;
    },
  };
}

test("a lost connection is one notice that changes in place and leaves one line when it is back", () => {
  const time = clock();
  const notices = createChatNotices(time.options);
  const { store } = notices;
  notices.setConnected(false);
  time.pass(1000);
  notices.setConnected(true);
  assert.deepEqual(store.read(), { live: [], past: [] }, "a quick reconnect shows nothing");
  notices.setConnected(false);
  time.pass(2000);
  notices.setConnected(false);
  assert.equal(store.read().live.length, 1);
  assert.match(store.read().live[0].title, /was lost/);
  assert.deepEqual(noticeMark(store.read().live), { tone: "wait", label: "Connection to gwt was lost" });
  time.pass(60_000);
  assert.equal(store.read().live.length, 1);
  assert.equal(store.read().live[0].tone, "error");
  assert.equal(store.read().live[0].steps.length, 2, "only a long outage says what the person can do");
  notices.setConnected(true);
  assert.deepEqual(store.read().live, []);
  assert.match(store.read().past[0].text, /Connected again/);
  assert.equal(noticeMark(store.read().live), null);
  assert.equal(time.timers.size, 0);
});

test("GitHub's limit is told once, and ends by itself at its time", () => {
  const time = clock();
  const { store, setGithubLimit } = createChatNotices(time.options);
  setGithubLimit(null);
  setGithubLimit({ until: "not a time" });
  assert.deepEqual(store.read().live, []);
  const until = new Date(START + 600_000).toISOString();
  setGithubLimit({ until, resources: ["graphql"] });
  const first = store.read();
  setGithubLimit({ until, resources: ["graphql", "core"] });
  assert.equal(store.read(), first, "the same limit draws nothing");
  assert.match(first.live[0].title, /request limit is reached\. New tasks start from /);
  time.pass(600_000);
  assert.deepEqual(store.read().live, []);
  assert.match(store.read().past[0].text, /limit is over/);
});

test("the chat holds the notice at its end, then the past one where it happened, and nothing to press", async () => {
  const { document, window } = parseHTML('<!doctype html><html><body><div id="chat"></div></body></html>');
  Object.assign(window, { location: new URL("http://localhost/p/aaaaaaaaaaaaaaaa"), setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {} });
  globalThis.document = document;
  globalThis.window = window;
  const time = clock();
  const notices = createChatNotices(time.options);
  const settle = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  const sent = [];
  const chat = createProjectChat({ document, window, projectKey: "aaaaaaaaaaaaaaaa", notices, send: message => { sent.push(message); return "sent"; } });
  chat.connected();
  chat.setHost("chat", document.getElementById("chat"));
  const message = (id, minute) => ({ id, role: "assistant", text: `Message ${id}`, timestamp: new Date(START + minute * 60_000).toISOString() });
  const deliver = async messages => {
    chat.receive({ kind: "home_conversation", request_id: sent.at(-1).request_id, pm: null, projects: [{ project_key: "aaaaaaaaaaaaaaaa", title: "Alpha",
      pm_available: true, waiting_count: 0, decisions: [], conversation: { availability: "ready", conversation_id: "one", messages } }] });
    await settle();
  };
  await deliver([message("before", -5)]);
  notices.setGithubLimit({ until: new Date(START + 3_600_000).toISOString() });
  await settle();
  assert.ok(!document.querySelector("[data-chat-notice]"), "GitHub's limit is told on Home");
  notices.setConnected(false);
  time.pass(2000);
  await settle();
  const log = document.querySelector('[role="log"]');
  assert.equal(log.lastElementChild.dataset.chatNotice, "connection");
  assert.equal(log.lastElementChild.querySelector("button"), null);
  time.pass(120_000);
  notices.setConnected(true);
  chat.connected();
  await deliver([message("before", -5), message("after", 9)]);
  const lines = [...log.children].map(node => node.textContent);
  const at = text => lines.findIndex(line => line.includes(text));
  assert.ok(at("Message before") < at("Connected again") && at("Connected again") < at("Message after"), lines.join(" | "));
  assert.equal(document.querySelector('[data-chat-notice="connection"]'), null);
});
