/* pm-conversation-home FR-031 — the PM and Needs you tabs of a project's page. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createProjectChat } from "../project-chat.js";

const KEY = "aaaaaaaaaaaaaaaa";
const reads = sent => sent.filter(message => message.kind === "load_home_conversation");

const settle = async () => {
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
};
const decision = (id, question) => ({ id, question, materials: question, options: ["Yes", "No"], recommendation: "Yes",
  reason: null, impact: null, status: "open", created_at: new Date().toISOString(), deferred_seq: null });
const answer = ({ chat, sent }, project = {}) => chat.receive({ kind: "home_conversation", request_id: reads(sent).at(-1).request_id, pm: null,
  projects: [{ project_key: KEY, title: "Alpha", pm_available: true, waiting_count: 0, decisions: [],
    conversation: { availability: "available", conversation_id: "c", messages: [] }, ...project }] });

function page() {
  const { document, window } = parseHTML('<!doctype html><html><body><div id="chat"></div><div id="needs"></div></body></html>');
  Object.assign(window, {
    location: new URL(`http://localhost/p/${KEY}`),
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
  });
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const chatHost = document.getElementById("chat"), needsHost = document.getElementById("needs");
  const chat = createProjectChat({
    onAskPm: () => chat.setHost("chat", chatHost), onOpenNeeds: () => chat.setHost("needs", needsHost),
    document, window, projectKey: KEY, send: message => { sent.push(message); return "sent"; }, onOpenThemes() {}, onDecisionsChange() {},
  });
  return { document, chat, sent, chatHost, needsHost };
}

test("a project's conversation is read only while one of its two tabs is on the screen", () => {
  const { chat, sent, chatHost } = page();
  chat.connected();
  assert.deepEqual(reads(sent), [], "no tab shows it yet");
  chat.setHost("chat", chatHost);
  assert.ok(reads(sent).length >= 1);
  assert.ok(reads(sent).every(message => message.project_key === KEY), "a read names this project alone");
  const before = reads(sent).length;
  chat.setHost("chat", null);
  chat.connected();
  assert.equal(reads(sent).length, before);
});

test("the two tabs share one conversation, and leaving the other tab keeps it", () => {
  const { chat, chatHost, needsHost } = page();
  chat.setHost("chat", chatHost);
  const element = chatHost.firstElementChild;
  assert.ok(element);
  chat.setHost("needs", needsHost);
  assert.equal(needsHost.firstElementChild, element);
  assert.equal(chatHost.firstElementChild, null);
  chat.setHost("chat", null);
  assert.equal(needsHost.firstElementChild, element, "the tab that left was not the one showing it");
  chat.setHost("needs", null);
  assert.equal(needsHost.firstElementChild, null);
});

test("AC-043: a task or a spec asked about starts the message to this project's PM, once, and sends nothing", async () => {
  const shown = page();
  const { chat, sent, chatHost } = shown;
  const box = chatHost.ownerDocument;
  const draft = () => box.querySelector(".gwt-home__draft");
  const typed = () => draft()[Object.keys(draft()).find(key => key.startsWith("__reactProps"))].value;
  chat.ask({ number: 12, title: " Export fails " });
  answer(shown);
  await settle();
  assert.equal(typed(), "About issue #12 “Export fails”:\n");
  chat.setHost("chat", null);
  chat.setHost("chat", chatHost);
  answer(shown);
  await settle();
  assert.equal(typed(), "About issue #12 “Export fails”:\n", "the tab shown again does not ask twice");
  chat.ask({ spec: "gui/logs", title: "Logs" });
  await settle();
  assert.equal(typed(), "About issue #12 “Export fails”:\n\n\nAbout the spec gui/logs “Logs”:\n", "what was typed is kept");
  assert.deepEqual(sent.filter(message => message.kind === "home_pm_send"), []);
});

test("AC-035: a link opens the tab on its decision or its message, and only the first time", async () => {
  const shown = page();
  const { chat, chatHost, needsHost, document } = shown;
  const focused = [];
  document.defaultView.HTMLElement.prototype.focus = function focus() { focused.push(this.dataset.homeTopic ?? this.textContent); };
  chat.openDecision("d-2");
  answer(shown, { waiting_count: 2, decisions: [decision("d-1", "First?"), decision("d-2", "Second?")] });
  await settle();
  assert.deepEqual(focused.splice(0), [`${KEY}:d-2`]);
  chat.setHost("needs", null);
  chat.setHost("needs", needsHost);
  await settle();
  assert.deepEqual(focused.splice(0), []);

  chat.openMessage("m-1");
  answer(shown, { conversation: { availability: "available", conversation_id: "c", messages: [
    { id: "m-1", role: "assistant", text: "Tests pass." }, { id: "m-2", role: "assistant", text: "Merged." }] } });
  await settle();
  assert.match(chatHost.querySelector(".gwt-home__msg.is-highlighted").textContent, /Tests pass/);
});
