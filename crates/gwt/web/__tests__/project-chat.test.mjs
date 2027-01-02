/* pm-conversation-home FR-031 — the PM and Needs you tabs of a project's page. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createProjectChat } from "../project-chat.js";
import { quoteOf, splitQuote, withQuote } from "../pm-reply.js";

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

function page(options = {}) {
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
    document, window, projectKey: KEY, send: message => { sent.push(message); return "sent"; }, onOpenThemes() {}, onDecisionsChange() {}, ...options,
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

test("AC-041: the chat reads again when the PM starts or stops, and only while it shows", () => {
  const { chat, sent, chatHost } = page();
  chat.pmChanged();
  assert.deepEqual(reads(sent), []);
  chat.setHost("chat", chatHost);
  answer({ chat, sent }, { pm_hold: { why: "stopped" } });
  const before = reads(sent).length;
  chat.pmChanged();
  assert.equal(reads(sent).length, before + 1, "“The PM is not running” does not stay for a PM that runs");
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
  chat.ask({ number: 13, title: "Import", request: "Please write what counts as done." });
  await settle();
  assert.ok(typed().endsWith("About issue #13 “Import”:\nPlease write what counts as done."), "the request stands ready to send");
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

const click = async node => { node.click(); await settle(); };
const conversation = (messages, extra = {}) => ({ availability: "available", conversation_id: "c", messages, ...extra });
// linkedom has no input value tracking, so the draft goes to React's handler.
const handlers = node => node[Object.keys(node).find(key => key.startsWith("__reactProps"))];
const write = async (host, text) => {
  handlers(host.querySelector(".gwt-home__draft")).onChange({ target: { value: text } });
  await settle();
  handlers(host.querySelector(".gwt-home__composer")).onSubmit({ preventDefault() {} });
  await settle();
};

// pm-conversation-home FR-011, FR-013.
test("what the PM said can be replied to, and the reply leads back to it", async () => {
  const shown = page();
  const { chat, sent, chatHost } = shown;
  chat.setHost("chat", chatHost);
  const said = "**Tests** pass.\n\nMerge it?";
  const messages = [{ id: "u-0", role: "user", text: "Check it" }, { id: "m-1", role: "assistant", text: said }, { id: "m-2", role: "assistant", text: "Idle." }];
  answer(shown, { conversation: conversation(messages) });
  await settle();
  assert.equal(chatHost.querySelectorAll("[data-home-reply]").length, 2, "only what the PM said");

  await click(chatHost.querySelector("[data-home-reply$='m-1']"));
  const chip = chatHost.querySelector("[data-home-replychip]");
  assert.match(chip.textContent, /Replying to.*Tests pass\. Merge it\?/);
  assert.ok(chatHost.querySelector('[data-action="add-files"]'), "a reply can carry files");
  await write(chatHost, "Yes, go on");
  const [send] = sent.filter(message => message.kind === "home_pm_send");
  assert.equal(send.project_key, KEY);
  assert.equal(send.text, "> Tests pass. Merge it?\n\nYes, go on\r", "the PM reads which message is meant");
  chat.receive({ kind: "pane_send_result", request_id: send.request_id, ok: true });
  await settle();
  assert.equal(chatHost.querySelector("[data-home-replychip]"), null);

  // The conversation read back says the same after a reload.
  answer(shown, { conversation: conversation([...messages, { id: "u-1", role: "user", text: "> Tests pass. Merge it?\n\nYes, go on" }]), names: { "u-1": send.name } });
  await settle();
  const quote = chatHost.querySelector("[data-home-quote]");
  assert.equal(quote.tagName, "BUTTON");
  assert.match(quote.closest(".gwt-home__msg").textContent, /Tests pass\. Merge it\?Yes, go on/);
  assert.doesNotMatch(quote.closest(".gwt-home__msg").textContent, />/);
  await click(quote);
  assert.match(chatHost.querySelector(".is-highlighted").textContent, /Idle|Tests/);
  assert.ok(chatHost.querySelector(".is-highlighted [data-home-reply$='m-1']"));
});

test("a reply whose message is not loaded still shows what it answers", async () => {
  const shown = page();
  shown.chat.setHost("chat", shown.chatHost);
  answer(shown, { conversation: conversation([{ id: "u-1", role: "user", text: "> Long gone\n\nYes" }]) });
  await settle();
  const quote = shown.chatHost.querySelector("[data-home-quote]");
  assert.equal(quote.tagName, "P", "nothing to go to");
  assert.match(quote.textContent, /Long gone/);
});

test("the message a reply answers is drawn when it is far back", async () => {
  const shown = page();
  shown.chat.setHost("chat", shown.chatHost);
  const talk = Array.from({ length: 120 }, (_, index) => ({ id: `m-${index}`, role: "assistant", text: `Report ${index}` }));
  answer(shown, { conversation: conversation([...talk, { id: "u-1", role: "user", text: "> Report 3\n\nYes" }]) });
  await settle();
  assert.equal(shown.chatHost.querySelector("[data-home-reply$=':m-3']"), null);
  await click(shown.chatHost.querySelector("[data-home-quote]"));
  assert.ok(shown.chatHost.querySelector(".is-highlighted [data-home-reply$=':m-3']"));
});

test("a quote is one line, and only a quote in front is taken as one", () => {
  const quote = quoteOf(`# Plan\n\n${"word ".repeat(80)}`);
  assert.ok(quote.length <= 200 && quote.endsWith("…") && quote.startsWith("Plan word"));
  assert.deepEqual(splitQuote(withQuote(quote, "Yes\n\n> not this")), { quote, text: "Yes\n\n> not this" });
  for (const text of ["Yes", "> only quoted", "a\n\n> b\n\nc", undefined]) assert.deepEqual(splitQuote(text), { quote: "", text });
  assert.equal(withQuote("", "Yes"), "Yes");
});

// resident-pm-session-restore FR-003.
test("a PM that began a new conversation says so where it happened, and why", async () => {
  const shown = page();
  shown.chat.setHost("chat", shown.chatHost);
  const [before, began, after] = [30, 20, 10].map(minutes => new Date(Date.now() - minutes * 60_000).toISOString());
  const page1 = conversation([{ id: "m-1", role: "assistant", text: "Before", timestamp: before }, { id: "m-2", role: "assistant", text: "After", timestamp: after }]);
  const marks = [{ at: new Date(Date.now() - 90 * 60_000).toISOString() }, { at: began, reason: "It moves from Claude Code to Codex." }];
  answer(shown, { conversation: page1, new_conversations: marks });
  await settle();
  const line = [...shown.chatHost.querySelector(".gwt-home__timeline").children].map(node => node.dataset.chatNotice ?? node.textContent);
  const at = line.lastIndexOf("new-conversation");
  assert.match(line[at - 1], /Before/);
  assert.match(line[at + 1], /After/);
  const mark = [...shown.chatHost.querySelectorAll('[data-chat-notice="new-conversation"]')];
  assert.equal(mark.length, 2);
  assert.match(mark[1].textContent, /The PM started a new conversation.*It moves from Claude Code to Codex\./);

  shown.chat.connected();
  answer(shown, { conversation: { ...page1, conversation_id: "d", has_older: true }, new_conversations: marks });
  await settle();
  assert.equal(shown.chatHost.querySelectorAll('[data-chat-notice="new-conversation"]').length, 1, "an earlier one waits for its page");
});

// project-per-browser-tab FR-052.
test("a chat that has just begun does not open with the records of days ago", async () => {
  const shown = page();
  shown.chat.setHost("chat", shown.chatHost);
  const ago = minutes => new Date(Date.now() - minutes * 60_000).toISOString();
  const talk = conversation([{ id: "m-1", role: "assistant", text: "I am here", timestamp: ago(5) }]);
  const marks = [9000, 30, 20, 10].map(minutes => ({ at: ago(minutes), reason: `${minutes} minutes ago` }));
  const answered = [["old", 9000], ["new", 60]].map(([id, minutes]) => ({ id, issue: null, question: `Question ${id}?`, answer: { text: "1. Yes", by: "user", answered_at: ago(minutes) } }));
  answer(shown, { conversation: talk, new_conversations: marks, answered });
  await settle();
  const timeline = shown.chatHost.querySelector(".gwt-home__timeline");
  const begun = [...timeline.querySelectorAll('[data-chat-notice="new-conversation"]')];
  assert.equal(begun.length, 1, "several beginnings without a word between are one");
  assert.match(begun[0].textContent, /10 minutes ago/);
  assert.match(timeline.textContent, /Question new\?/);
  assert.doesNotMatch(timeline.textContent, /Question old\?/);
});

// pm-conversation-home FR-014.
test("the PM's terminal opens from the top of its conversation", async () => {
  const opened = [];
  const shown = page({ onPmAction: (id, { windowId }) => opened.push([id, windowId]) });
  shown.chat.setHost("chat", shown.chatHost);
  answer(shown);
  await settle();
  const button = () => shown.chatHost.querySelector(".gwt-home__head [data-home-terminal]");
  assert.equal(button().disabled, true, "a PM that is not running has none");
  assert.equal(button().title, "The PM is not running");
  shown.chat.connected();
  answer(shown, { pm_window_id: "tab-a::pm" });
  await settle();
  await click(button());
  assert.deepEqual(opened, [["pm-terminal", "tab-a::pm"]]);
  shown.chat.setHost("needs", shown.needsHost);
  await settle();
  assert.equal(shown.needsHost.querySelector("[data-home-terminal]"), null);
});

test("the PM says what it is on under its name, and how old that is", async () => {
  const shown = page();
  shown.chat.setHost("chat", shown.chatHost);
  shown.chat.connected();
  answer(shown);
  await settle();
  const present = () => shown.chatHost.querySelector("[data-pm-present]");
  assert.equal(present(), null, "a PM that said nothing has no line");
  const since = new Date(Date.now() - 40 * 60_000).toISOString();
  const said = { items: [{ kind: "waiting", text: "the checks of #12", started_at: since }, { kind: "working", text: "The guide", started_at: since }],
    next_trigger: "The checks end", updated_at: since };
  shown.chat.connected();
  answer(shown, { pm_present: { ...said, stale_minutes: 40, user_action: "Look at the two pictures" } });
  await settle();
  const line = present().querySelector("summary");
  assert.match(line.textContent, /^Waiting for the checks of #12 40 minutes ago\+1No update for 40 minNeeds from you Look at the two pictures$/);
  assert.match(present().querySelector("dl").textContent, /Working onThe guide.*ThenThe checks endUpdated40 minutes ago/);
  shown.chat.connected();
  answer(shown, { pm_present: said });
  await settle();
  assert.equal(present().querySelector("[data-pm-present-stale], [data-pm-present-ask]"), null);
  shown.chat.connected();
  answer(shown, { pm_present: { ...said, stale_minutes: 200 } });
  await settle();
  assert.equal(present().querySelector("[data-pm-present-stale]").textContent, "No update for 3 h");
  // project-per-browser-tab FR-052: only what it still asks for outlives the days.
  const old = { ...said, updated_at: new Date(Date.now() - 6 * 864e5).toISOString(), stale_minutes: 6 * 1440 };
  shown.chat.connected();
  answer(shown, { pm_present: old });
  await settle();
  assert.equal(present(), null);
  shown.chat.connected();
  answer(shown, { pm_present: { ...old, user_action: "Look at the two pictures" } });
  await settle();
  assert.match(present().querySelector("[data-pm-present-ask]").textContent, /Look at the two pictures/);
  shown.chat.setHost("needs", shown.needsHost);
  await settle();
  assert.equal(shown.needsHost.querySelector("[data-pm-present]"), null, "Needs you holds decisions alone");
});

test("a message further back than what was read is looked for page by page", async () => {
  const shown = page(), { chat, sent, chatHost } = shown;
  const said = n => ({ id: `m${n}`, role: "user", text: `Said ${n}`, timestamp: `2026-12-26T0${Math.floor(n / 60)}:${String(n % 60).padStart(2, "0")}:00Z`, source_key: `source-of-${n}` });
  const pageOf = (from, to) => Array.from({ length: to - from }, (_, index) => said(from + index));
  const latest = { availability: "ready", conversation_id: "c", messages: pageOf(100, 150), has_older: true };
  chat.setHost("chat", chatHost);
  answer(shown, { conversation: { ...latest, older_messages: [] } });
  await settle();
  chat.openMessage("m30");
  await settle();
  assert.match(chatHost.textContent, /Looking for that message/);
  assert.deepEqual(reads(sent).at(-1).history, { [KEY]: "m100" });
  answer(shown, { conversation: { ...latest, older_messages: pageOf(50, 100) } });
  await settle();
  assert.deepEqual(reads(sent).at(-1).history, { [KEY]: "m50" });
  answer(shown, { conversation: { ...latest, older_messages: pageOf(0, 50), has_older: false } });
  await settle();
  assert.match(chatHost.textContent, /Said 30(?!\d)/);
  assert.doesNotMatch(chatHost.textContent, /Looking for that message/);

  // A request to the PM knows its message by its source alone (#9173).
  chat.openSource("source-of-40");
  await settle();
  assert.match(chatHost.querySelector(".gwt-home__msg.is-highlighted").textContent, /Said 40(?!\d)/);

  chat.openSource("source-of-nothing");
  await settle();
  assert.match(chatHost.querySelector("[role=alert]").textContent, /not in the present conversation/);

  // A message that is nowhere says so, once everything was read.
  chat.openMessage("gone");
  await settle();
  assert.match(chatHost.querySelector("[role=alert]").textContent, /can no longer be opened/);
  chat.setHost("chat", null);
  chat.setHost("chat", chatHost);
  await settle();
  assert.equal(chatHost.querySelector("[role=alert]"), null, "the tab opened again is the chat as it is");
});

test("a message of a conversation the PM left is read from its own Session", async () => {
  const asked = [];
  const shown = page({ sendToProject: message => { asked.push(message); return "sent"; } }), { chat, chatHost } = shown;
  const now = { availability: "ready", conversation_id: "now", messages: [{ id: "n1", role: "user", text: "Said today", timestamp: "2026-12-26T09:00:00Z" }], has_older: false, older_messages: [] };
  const reply = (conversation, extra = {}) => chat.receiveSession({ kind: "session_history", request_id: asked.at(-1).request_id, session_id: "pm-before",
    history: conversation && { record: {}, conversation }, ...extra });
  const before = (from, to) => Array.from({ length: to - from }, (_, index) => ({ id: `b${from + index}`, role: index % 2 ? "assistant" : "user", text: `Before ${from + index}.`, timestamp: `2026-12-20T09:${String(from + index).padStart(2, "0")}:00Z` }));
  chat.setHost("chat", chatHost);
  answer(shown, { conversation: now });
  await settle();
  chat.openMessage("b20", "pm-before");
  await settle();
  assert.equal(asked.length, 1);
  assert.equal(asked[0].kind, "load_session_history");
  assert.equal(asked[0].session_id, "pm-before");
  reply({ availability: "ready", conversation_id: "before", messages: before(30, 40), older_messages: [], has_older: true });
  assert.equal(asked.at(-1).before, "b30");
  reply({ availability: "ready", conversation_id: "before", messages: before(30, 40), older_messages: before(10, 30), has_older: true });
  await settle();
  const text = chatHost.textContent;
  assert.match(text, /Before 20\./);
  assert.match(text, /Before 26\./);
  assert.doesNotMatch(text, /Before 1[0-6]\.|Before 27\./, "only the part around it");
  assert.ok(text.indexOf("Before 26.") < text.indexOf("This part is from an earlier conversation"));
  assert.ok(text.indexOf("This part is from an earlier conversation") < text.indexOf("Said today"));
  // FR-062, Issue #9954: also a message that was gone to says when it was.
  const at = new Map([...chatHost.querySelectorAll(".gwt-home__msg")].map(node => [node.querySelector(".gwt-home__words").textContent, node.querySelector("time")?.getAttribute("dateTime")]));
  assert.deepEqual(["Before 20.", "Before 21.", "Said today"].map(words => at.get(words)), ["2026-12-20T09:20:00Z", "2026-12-20T09:21:00Z", "2026-12-26T09:00:00Z"]);

  // The Session goes on in the present conversation: the chat itself is read.
  chat.setHost("chat", null);
  chat.setHost("chat", chatHost);
  await settle();
  assert.doesNotMatch(chatHost.textContent, /Before 20\./);
  chat.openMessage("n1", "pm-before");
  await settle();
  assert.equal(asked.length, 2, "it is already here");

  chat.setHost("chat", null);
  chat.setHost("chat", chatHost);
  chat.openMessage("b20", "pm-gone");
  reply(null, { error: "unreadable" });
  await settle();
  assert.match(chatHost.querySelector("[role=alert]").textContent, /can no longer be opened/);
});

// agent-interruption-lifecycle FR-073.
test("what is typed into the terminal of an ended PM goes on in its message box", () => {
  const { chat, chatHost } = page();
  const { prototype } = chatHost.ownerDocument.defaultView.HTMLTextAreaElement, { focus } = prototype;
  const focused = [];
  prototype.focus = function() { focused.push(this.className); };
  try {
    chat.continueDraft("P");
    assert.deepEqual(focused, ["gwt-home__draft"]);
  } finally { prototype.focus = focus; }
});

// pm-conversation-home FR-062.
test("a project's own chat does not repeat the project's name", async () => {
  const shown = page();
  shown.chat.setHost("chat", shown.chatHost);
  answer(shown, { waiting_count: 1, decisions: [decision("d-1", "Merge it?")],
    conversation: conversation([{ id: "u-1", role: "user", text: "Check it" }, { id: "m-1", role: "assistant", text: "Done." }]) });
  await settle();
  const metas = [...shown.chatHost.querySelectorAll("article:not([data-home-greeting]) .gwt-home__meta")].map(node => node.textContent);
  assert.equal(metas.length, 3);
  for (const meta of metas) assert.doesNotMatch(meta.replace("Alpha PM", ""), /Alpha/);
});
