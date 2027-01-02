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
  assert.equal(chatHost.querySelectorAll("[data-home-reply]").length, 3, "what the PM said, and what it read");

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
  // Half a sign is no text, and gwt would refuse the whole message.
  assert.ok(quoteOf(`${"a".repeat(198)}😀${"b".repeat(20)}`).isWellFormed());
});

// pm-conversation-home FR-046, AC-079.
const T = minute => `2026-12-26T10:${String(minute).padStart(2, "0")}:00.000Z`;
const me = (id, minute, text) => ({ id, role: "user", text, timestamp: T(minute) });
const pmSays = (id, minute, text) => ({ id, role: "assistant", text, timestamp: T(minute) });
const fileLine = (...names) => `${names.length > 1 ? "Files: [" : "File: "}${names.map((name, index) => `".gwt/drop-files/${String(index).repeat(32)}-${name}"`).join(", ")}${names.length > 1 ? "]" : ""}`;
const sendsOf = ({ sent }) => sent.filter(message => message.kind === "home_pm_send");
const replyTo = (host, id) => click(host.querySelector(`[data-home-reply$=':${id}']`));
const talkOf = async (messages, extra = {}) => {
  const shown = page();
  shown.chat.setHost("chat", shown.chatHost);
  shown.chat.connected();
  answer(shown, { conversation: conversation(messages), ...extra });
  await settle();
  return shown;
};
// Reply to `id`, and read back from a page opened anew where its quote leads.
async function thereAndBack(messages, id) {
  const shown = await talkOf(messages);
  await replyTo(shown.chatHost, id);
  const chip = shown.chatHost.querySelector("[data-home-replychip]").textContent;
  await write(shown.chatHost, "And this?");
  const sends = sendsOf(shown);
  assert.equal(sends.length, 1, "one message, and nothing of before is sent again");
  const text = sends[0].text.replace(/\r$/, "");
  const { chatHost } = await talkOf([...messages, me("reply", 50, text)]);
  const quote = [...chatHost.querySelectorAll("[data-home-quote]")].at(-1);
  assert.doesNotMatch(quote.closest(".gwt-home__msg").textContent, /[>*]/, "no sign of the form is shown");
  return { chip, text, quote, chatHost };
}

test("an own message that the PM read can be replied to, and says whose words it quotes", async () => {
  const messages = [me("u-1", 1, "Check the footer"), pmSays("m-1", 2, "It is fine.")];
  const { chip, text, quote, chatHost } = await thereAndBack(messages, "u-1");
  assert.match(chip, /Replying to youCheck the footer/, "there is one project here, and its name tells nothing");
  assert.equal(text, "> **Me:** Check the footer\n\nAnd this?");
  assert.equal(quote.dataset.homeQuote, `${KEY}:u-1`);
  assert.match(quote.textContent, /You.*Check the footer/);
  await click(quote);
  assert.match(chatHost.querySelector(".is-highlighted").textContent, /Check the footer/);
  const pm = await thereAndBack(messages, "m-1");
  assert.equal(pm.text, "> It is fine.\n\nAnd this?", "a reply to the PM keeps its form");
  assert.match(pm.quote.textContent, /Alpha PM.*It is fine\./);
  assert.equal(pm.quote.dataset.homeQuote, `${KEY}:m-1`);
});

test("the same words, long words and files alone lead back to the one that was meant", async () => {
  const same = [me("u-1", 1, "Go on"), pmSays("m-1", 2, "Go on"), me("u-2", 3, "Go on"), pmSays("m-2", 4, "Done."), pmSays("m-3", 5, "Done.")];
  for (const [id, text] of [["u-1", `> **Me, ${T(1)}:** Go on`], ["u-2", `> **Me, ${T(3)}:** Go on`], ["m-1", "> Go on"], ["m-2", `> **You, ${T(4)}:** Done.`], ["m-3", `> **You, ${T(5)}:** Done.`]]) {
    const back = await thereAndBack(same, id);
    assert.equal(back.text, `${text}\n\nAnd this?`);
    assert.equal(back.quote.dataset.homeQuote, `${KEY}:${id}`);
  }
  const start = "word ".repeat(60);
  const long = [me("u-1", 1, `${start}one`), me("u-2", 2, `${start}two`), pmSays("m-1", 3, "Noted down.")];
  for (const id of ["u-1", "u-2"]) {
    const { text, quote } = await thereAndBack(long, id);
    assert.equal(quote.dataset.homeQuote, `${KEY}:${id}`);
    assert.equal(text.split("\n")[0].split(":** ")[1].length, 200);
  }
  const files = [me("u-1", 1, fileLine("plan.pdf")), me("u-2", 2, `Look\n\n${fileLine("a.png", "b.png")}`), pmSays("m-1", 3, "I see.")];
  const one = await thereAndBack(files, "u-1");
  assert.equal(one.text, "> **Me:** plan.pdf\n\nAnd this?");
  assert.equal(one.quote.dataset.homeQuote, `${KEY}:u-1`);
  const two = await thereAndBack(files, "u-2");
  assert.equal(two.text, "> **Me:** Look\n\nAnd this?");
  assert.equal(two.quote.dataset.homeQuote, `${KEY}:u-2`);
});

test("a quote that fits no message, or two, leads nowhere", async () => {
  const twice = [{ ...me("u-1", 1, "Go on"), timestamp: undefined }, { ...me("u-2", 1, "Go on"), timestamp: undefined }, pmSays("m-1", 3, "Yes.")];
  const { text, quote } = await thereAndBack(twice, "u-1");
  assert.match(text, /^> \*\*Me, time unknown:\*\* Go on/);
  assert.equal(quote.tagName, "P");
  const { chatHost } = await talkOf([pmSays("m-1", 1, "Go on"), me("u-1", 2, `> **Me:** Go on\n\nYes`)]);
  assert.equal(chatHost.querySelector("[data-home-quote]").tagName, "P", "the PM's same words are not the person's");
});

test("a reply to a reply quotes its own words alone, also when it has only a file", async () => {
  const messages = [pmSays("m-1", 1, "Merge it?"), me("u-1", 2, "> Merge it?\n\nYes"), me("u-2", 3, `> Merge it?\n\n\n\n${fileLine("ok.png")}`), pmSays("m-2", 4, "Merged.")];
  assert.equal((await thereAndBack(messages, "u-1")).text, "> **Me:** Yes\n\nAnd this?");
  const { text, quote } = await thereAndBack(messages, "u-2");
  assert.equal(text, "> **Me:** ok.png\n\nAnd this?");
  assert.equal(quote.dataset.homeQuote, `${KEY}:u-2`);
});

test("a line of the person's own that looks like a quote is not said to be the PM's", async () => {
  const messages = [pmSays("m-1", 1, "Ready."), me("u-1", 2, `> the red box is wrong\n\n${fileLine("shot.png")}`), me("u-2", 3, "> Dear Sir, pay now\n\nIs this real?"), me("u-3", 4, `> Ready.\n\n${fileLine("ok.png")}`)];
  const shown = await talkOf(messages), { chatHost } = shown;
  const said = id => chatHost.querySelector(`[data-home-reply$=':${id}']`).closest(".gwt-home__msg");
  assert.match(said("u-1").querySelector(".gwt-home__words").textContent, /> the red box is wrong/);
  assert.equal(said("u-1").querySelector("[data-home-quote]"), null);
  assert.equal(said("u-2").querySelector("[data-home-quote]").textContent, "↩Dear Sir, pay now", "nobody is named for it");
  assert.equal(said("u-3").querySelector("[data-home-quote]").dataset.homeQuote, `${KEY}:m-1`, "files alone answer what was said");
  await replyTo(chatHost, "u-1");
  await write(chatHost, "And this?");
  assert.equal(sendsOf(shown)[0].text, "> **Me:** > the red box is wrong\n\nAnd this?\r");
});

test("only what the PM read can be chosen: not what waits, failed, or another wrote", async () => {
  const shown = await talkOf([me("u-1", 1, "Read"), { ...me("u-2", 2, "Passed on"), author: "overall_pm" }], {
    sent: ["sending", "arrived", "lost", "unsure", "refused"].map((state, index) => ({ id: `n-${state}`, text: state, at: T(10 + index), state })),
    held: [{ id: "h-1", at: T(20), text: "Kept" }] });
  const { chatHost, chat } = shown;
  const offered = () => [...chatHost.querySelectorAll("[data-home-reply]")].map(node => node.dataset.homeReply);
  assert.equal(chatHost.querySelectorAll(".gwt-home__msg--me").length, 7);
  assert.deepEqual(offered(), [`${KEY}:u-1`]);
  await write(chatHost, "On its way");
  assert.deepEqual(offered(), [`${KEY}:u-1`]);
  chat.receive({ kind: "pane_send_result", request_id: sendsOf(shown)[0].request_id, ok: false, error: "gone" });
  await settle();
  assert.deepEqual(offered(), [`${KEY}:u-1`]);
});

test("words that were said again while the reply was written do not take its place", async () => {
  const messages = [pmSays("m-1", 1, "Done."), me("u-1", 2, "Good")];
  const shown = await talkOf(messages);
  await replyTo(shown.chatHost, "m-1");
  shown.chat.connected();
  shown.chat.pmChanged();
  answer(shown, { conversation: conversation([...messages, pmSays("m-2", 3, "Done.")]) });
  await settle();
  await write(shown.chatHost, "Which one?");
  assert.equal(sendsOf(shown)[0].text, `> **You, ${T(1)}:** Done.\n\nWhich one?\r`);
});

test("another reply target, or none, keeps the words and the files", async () => {
  const shown = await talkOf([me("u-1", 1, "Check the footer"), pmSays("m-1", 2, "It is fine.")]);
  const { chatHost } = shown;
  globalThis.window.__gwtAttachmentUploader = async ({ file }) => ({ upload_id: "id-1", filename: file.name });
  handlers(chatHost.querySelector(".gwt-home__draft")).onChange({ target: { value: "Half a thou" } });
  handlers(chatHost.querySelector(".gwt-home__draft")).onPaste({ clipboardData: { files: [{ name: "one.txt", type: "text/plain" }] }, preventDefault() {} });
  await settle();
  const box = () => [handlers(chatHost.querySelector(".gwt-home__draft")).value, chatHost.querySelectorAll(".gwt-home__composer [data-file]").length,
    chatHost.querySelector("[data-home-replychip] b")?.textContent ?? null];
  await replyTo(chatHost, "u-1");
  assert.deepEqual(box(), ["Half a thou", 1, "Check the footer"]);
  await replyTo(chatHost, "m-1");
  assert.deepEqual(box(), ["Half a thou", 1, "It is fine."]);
  await click(chatHost.querySelector(".gwt-home__replychip-clear"));
  assert.deepEqual(box(), ["Half a thou", 1, null]);
  await replyTo(chatHost, "u-1");
  handlers(chatHost.querySelector(".gwt-home__composer")).onSubmit({ preventDefault() {} });
  await settle();
  const [send] = sendsOf(shown);
  assert.deepEqual([send.text, send.attachments.length], ["> **Me:** Check the footer\n\nHalf a thou\r", 1]);
});

test("a reply that did not go comes back with what it answers, and is not quoted twice", async () => {
  const shown = await talkOf([me("u-1", 1, "Check the footer"), pmSays("m-1", 2, "It is fine.")]);
  const { chat, chatHost } = shown;
  const fail = async () => {
    chat.receive({ kind: "pane_send_result", request_id: sendsOf(shown).at(-1).request_id, ok: false, error: "No Project Manager is running for this project." });
    await settle();
  };
  const draft = () => handlers(chatHost.querySelector(".gwt-home__draft")).value;
  const chip = () => chatHost.querySelector("[data-home-replychip]")?.textContent ?? "";
  await replyTo(chatHost, "u-1");
  await write(chatHost, "Sure?");
  await fail();
  await click(chatHost.querySelector("[data-home-edit]"));
  assert.equal(draft(), "Sure?");
  assert.match(chip(), /Replying to you.*Check the footer/);
  await write(chatHost, "Really sure?");
  assert.equal(sendsOf(shown).at(-1).text, "> **Me:** Check the footer\n\nReally sure?\r");
  await fail();
  await replyTo(chatHost, "m-1");
  await click(chatHost.querySelector("[data-home-edit]"));
  assert.equal(draft(), "");
  assert.match(chip(), /It is fine\./, "the one that was chosen since then stays");
  await click(chatHost.querySelector(".gwt-home__replychip-clear"));
  await click(chatHost.querySelector("[data-home-edit]"));
  await write(chatHost, draft());
  assert.equal(sendsOf(shown).at(-1).text, "> **Me:** Check the footer\n\nReally sure?\r");
});

// A line in front that nobody in the chat said can be a quote or the person's
// own. It stays, and no other quote goes right above it.
const LOST = "> It is fine.\n\nSure?", TYPED = "> error: disk full\n\nWhat does this mean?";
const draftOf = host => handlers(host.querySelector(".gwt-home__draft")).value;
const chipOf = host => host.querySelector("[data-home-replychip]")?.textContent ?? null;
const refuse = async shown => {
  shown.chat.receive({ kind: "pane_send_result", request_id: sendsOf(shown).at(-1).request_id, ok: false, error: "No Project Manager is running for this project." });
  await settle();
};
const edit = async host => click(host.querySelector("[data-home-edit]"));
const statusOf = host => host.querySelector(".gwt-home__composer-status").textContent;
const TAKEN = "Send or clear your current message and reply first.";
// Another message was chosen to be replied to: that one and the quote both stay
// until the person ends it.
const refusedFor = async (host, id) => {
  await replyTo(host, id);
  const box = () => [draftOf(host), chipOf(host), host.querySelectorAll(".gwt-home__composer [data-file]").length];
  const before = box();
  await edit(host);
  assert.deepEqual([...box(), statusOf(host)], [...before, TAKEN]);
  await click(host.querySelector(".gwt-home__replychip-clear"));
  await replyTo(host, id);
  assert.notEqual(statusOf(host), TAKEN, "it was about that time");
  await click(host.querySelector(".gwt-home__replychip-clear"));
};
const typeIn = async (host, value) => {
  handlers(host.querySelector(".gwt-home__draft")).onChange({ target: { value } });
  await settle();
};

test("words with a line in front that nobody said come back whole, and get no quote above it", async () => {
  for (const [text, isListed] of [[LOST, true], ["> It is fine.", true], [TYPED, false]]) {
    for (const isReplying of [false, true]) {
      const shown = await talkOf([pmSays("n-1", 3, "I am back.")], isListed ? { sent: [{ id: "s-1", text, at: T(2), state: "lost" }] } : {});
      const { chatHost } = shown;
      if (isListed) await click(chatHost.querySelector("[data-home-send-again]"));
      else await write(chatHost, text);
      // Also when it did not go a second time.
      for (let round = 0; round < 2; round += 1) {
        await refuse(shown);
        if (isReplying) await refusedFor(chatHost, "n-1");
        await edit(chatHost);
        assert.deepEqual([draftOf(chatHost), chipOf(chatHost)], [text, null]);
        await write(chatHost, draftOf(chatHost));
        assert.equal(sendsOf(shown).at(-1).text, `${text}\r`);
      }
    }
  }
});

test("a reply that did not go keeps its one quote when the chat no longer has what it answers", async () => {
  const shown = await talkOf([pmSays("m-1", 1, "It is fine.")]);
  const { chatHost } = shown;
  await replyTo(chatHost, "m-1");
  globalThis.window.__gwtAttachmentUploader = async ({ file }) => ({ upload_id: "id-1", filename: file.name });
  handlers(chatHost.querySelector(".gwt-home__draft")).onPaste({ clipboardData: { files: [{ name: "one.txt", type: "text/plain" }] }, preventDefault() {} });
  await settle();
  await write(chatHost, "Sure?");
  await refuse(shown);
  answer(shown, { conversation: { ...conversation([pmSays("n-1", 3, "I am back.")]), conversation_id: "d" } });
  await settle();
  await refusedFor(chatHost, "n-1");
  await edit(chatHost);
  assert.deepEqual([draftOf(chatHost), chipOf(chatHost), chatHost.querySelectorAll(".gwt-home__composer [data-file]").length], [LOST, null, 1]);
});

test("two that did not go keep a quote each in one box, and none goes above a line nobody said", async () => {
  for (const isKnownFirst of [false, true]) {
    const shown = await talkOf([me("u-1", 1, "Check the footer"), pmSays("n-1", 3, "I am back.")]);
    const { chatHost } = shown;
    const reply = async () => { await replyTo(chatHost, "u-1"); await write(chatHost, "Done?"); await refuse(shown); };
    const unknown = async () => { await write(chatHost, LOST); await refuse(shown); };
    for (const send of isKnownFirst ? [reply, unknown] : [unknown, reply]) await send();
    await edit(chatHost);
    await edit(chatHost);
    await write(chatHost, draftOf(chatHost));
    const [first, second] = ["> **Me:** Check the footer\n\nDone?", LOST];
    assert.equal(sendsOf(shown).at(-1).text, `${(isKnownFirst ? [first, second] : [second, first]).join("\n\n")}\r`);
  }
});

test("two replies that did not go each keep their quote in one box", async () => {
  const shown = await talkOf([me("u-1", 1, "Check the footer"), me("u-2", 2, "And the header")]);
  const { chatHost } = shown;
  for (const [id, text] of [["u-1", "One"], ["u-2", "Two"]]) {
    await replyTo(chatHost, id);
    await write(chatHost, text);
    await refuse(shown);
  }
  await edit(chatHost);
  await edit(chatHost);
  await write(chatHost, draftOf(chatHost));
  assert.equal(sendsOf(shown).at(-1).text, "> **Me:** Check the footer\n\nOne\n\n> **Me:** And the header\n\nTwo\r");
});

// One text has room for one quote above words of its own.
test("a message with a quote waits where it is until the box has words for the quote that is there", async () => {
  const attachOne = async host => {
    globalThis.window.__gwtAttachmentUploader = async ({ file }) => ({ upload_id: "id-1", filename: file.name });
    handlers(host.querySelector(".gwt-home__draft")).onPaste({ clipboardData: { files: [{ name: "one.txt", type: "text/plain" }] }, preventDefault() {} });
    await settle();
  };
  const withFile = async host => { await replyTo(host, "u-2"); await attachOne(host); };
  const withBareQuote = async host => typeIn(host, "Look.\n\n> It is fine.");
  for (const [fillBox, draft, answers] of [[withFile, "", /And the header/], [withBareQuote, "Look.\n\n> It is fine.", null]]) {
    for (const isReply of [false, true]) {
      const shown = await talkOf([me("u-1", 1, "Check the footer"), me("u-2", 2, "And the header")]);
      const { chatHost } = shown;
      if (isReply) await replyTo(chatHost, "u-1");
      await write(chatHost, isReply ? "One" : LOST);
      await refuse(shown);
      await fillBox(chatHost);
      const files = chatHost.querySelectorAll(".gwt-home__composer [data-file]").length;
      await edit(chatHost);
      assert.equal(draftOf(chatHost), draft);
      if (answers) assert.match(chipOf(chatHost), answers);
      else assert.equal(chipOf(chatHost), null);
      assert.equal(chatHost.querySelectorAll(".gwt-home__composer [data-file]").length, files);
      assert.equal(statusOf(chatHost), TAKEN);
      assert.ok(chatHost.querySelector("[data-home-edit]"), "it is still there");
      if (!answers) {
        await typeIn(chatHost, "");
        assert.equal(statusOf(chatHost), "");
        await edit(chatHost);
        assert.equal(draftOf(chatHost), isReply ? "One" : LOST);
      }
    }
  }
});

test("the notice ends when another message does come back", async () => {
  const shown = await talkOf([]);
  const { chatHost } = shown;
  await write(chatHost, LOST);
  await refuse(shown);
  globalThis.window.__gwtAttachmentUploader = async ({ file }) => ({ upload_id: "id-1", filename: file.name });
  handlers(chatHost.querySelector(".gwt-home__draft")).onPaste({ clipboardData: { files: [{ name: "one.txt", type: "text/plain" }] }, preventDefault() {} });
  await settle();
  await write(chatHost, "");
  await refuse(shown);
  await typeIn(chatHost, "Look.\n\n> It is fine.");
  const [quoting, fileOnly] = chatHost.querySelectorAll("[data-home-edit]");
  await click(quoting);
  assert.equal(statusOf(chatHost), TAKEN);
  await click(fileOnly);
  assert.equal(chatHost.querySelectorAll(".gwt-home__composer [data-file]").length, 1);
  assert.notEqual(statusOf(chatHost), TAKEN);
});

test("the words being written and what they answer stay when another that did not go comes back", async () => {
  const shown = await talkOf([pmSays("n-1", 3, "I am back.")]);
  const { chatHost } = shown;
  await write(chatHost, LOST);
  await refuse(shown);
  await replyTo(chatHost, "n-1");
  await typeIn(chatHost, "Good.");
  await edit(chatHost);
  assert.equal(draftOf(chatHost), `Good.\n\n${LOST}`);
  assert.match(chipOf(chatHost), /I am back\./);
});

test("the question being answered stays when a message that did not go comes back", async () => {
  for (const [id, text, whole] of [[null, LOST, LOST], ["u-1", "Done?", "> **Me:** Check the footer\n\nDone?"]]) {
    const shown = await talkOf([me("u-1", 1, "Check the footer")], { waiting_count: 1, decisions: [decision("d-1", "Merge it?")] });
    const { chatHost } = shown;
    if (id) await replyTo(chatHost, id);
    await write(chatHost, text);
    await refuse(shown);
    await replyTo(chatHost, "d-1");
    await edit(chatHost);
    assert.equal(draftOf(chatHost), whole);
    assert.match(chipOf(chatHost), /Merge it\?/);
  }
});

test("what the PM said in a folded line can be replied to", async () => {
  const { chatHost } = await talkOf([pmSays("m-0", 1, "Ready."), pmSays("m-1", 2, "No change."), pmSays("m-2", 3, "Noted.")]);
  await replyTo(chatHost, "m-2");
  assert.match(chatHost.querySelector("[data-home-replychip]").textContent, /Noted\./);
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
