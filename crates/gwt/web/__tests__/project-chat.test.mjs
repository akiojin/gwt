/* pm-conversation-home FR-031 — the PM and Needs you tabs of a project's page. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createProjectChat } from "../project-chat.js";

const KEY = "aaaaaaaaaaaaaaaa";
const reads = sent => sent.filter(message => message.kind === "load_home_conversation");

function page() {
  const { document, window } = parseHTML('<!doctype html><html><body><div id="chat"></div><div id="needs"></div></body></html>');
  Object.assign(window, {
    location: new URL(`http://localhost/p/${KEY}`),
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
  });
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const chat = createProjectChat({
    document, window, projectKey: KEY, send: message => { sent.push(message); return "sent"; }, onOpenThemes() {}, onDecisionsChange() {},
  });
  return { chat, sent, chatHost: document.getElementById("chat"), needsHost: document.getElementById("needs") };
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
