import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { Asks, ProjectScreen, justMoved, keptWords, pmNote, timeLabel, wordsFor } from "../project.js";
import { UNREAD } from "../uploads.js";

const NOW = new Date(2026, 11, 26, 18, 0);
const at = (hour, day = 26) => new Date(2026, 11, day, hour, 5).toISOString();
const question = (change = {}) => ({
  id: "q1",
  question: "Which name?",
  why: "It is clearer.",
  issue: 19,
  at: at(9),
  options: [
    { label: "Keep", effect: "nothing changes", recommended: false },
    { label: "Rename", effect: "", recommended: true },
  ],
  later: false,
  on_computer: false,
  ...change,
});
const view = (change = {}) => ({
  kind: "mobile_project",
  pm: { state: "ready" },
  messages: [
    { id: "m1", pm: false, text: "How far are we?", at: at(9) },
    { id: "m2", pm: true, text: "<b>Two</b> tasks are left.", at: at(10) },
  ],
  questions: [question()],
  problem: null,
  tasks: [
    { issue: 19, title: "Rename it", state: "waiting", window: "w1" },
    { issue: 20, title: "Write the guide", state: "idle", window: null },
  ],
  ...change,
});

function open(options = {}) {
  const { document } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  const element = (name, properties = {}, ...children) => {
    const node = Object.assign(document.createElement(name), properties);
    node.append(...children);
    return node;
  };
  const asked = [];
  const screen = new ProjectScreen(element, {
    ask: ask => new Promise((resolve, reject) => asked.push({ ask, resolve, reject })),
    now: () => NOW,
    ...options,
  });
  document.body.append(screen.node);
  screen.follows(true);
  screen.receive(options.view ?? view());
  const press = (label, inside = screen.node) =>
    [...inside.querySelectorAll("button")].find(button => button.textContent.startsWith(label)).onclick();
  const settle = () => new Promise(resolve => setImmediate(resolve));
  return { screen, asked, press, settle };
}

test("the talk is drawn as text, and the count says what waits", () => {
  const { screen } = open();
  assert.deepEqual([...screen.log.querySelectorAll(".words")].map(node => node.textContent), [
    "You: How far are we?",
    "PM: <b>Two</b> tasks are left.",
  ]);
  assert.equal(screen.log.querySelector("b"), null);
  assert.equal(screen.tabs[1].count.textContent, "1");
  screen.receive(view({ questions: [question({ later: true })] }));
  assert.equal(screen.tabs[1].count.hidden, true, "a question put off does not call");
});

// task-site FR-023
test("the PM shows its face where it begins to speak, and waves once", () => {
  const now = NOW.toISOString(), pm = (id, more) => ({ id, pm: true, text: id, at: now, ...more });
  const talk = view({ questions: [question()], messages: [pm("m1"), pm("m2"), { id: "m3", pm: false, text: "Yes", at: now }, pm("m4")] });
  const { screen } = open({ view: talk });
  const faces = () => [...screen.said.children].map(node => node.querySelector(".pm-face"));
  assert.deepEqual(faces().map(Boolean), [true, false, false, true]);
  assert.equal(faces()[0].getAttribute("aria-hidden"), "true");
  assert.equal(faces()[3].firstChild.dataset.told, "waves");
  screen.receive({ ...talk, messages: talk.messages.map(message => ({ ...message, about: "Task #7" })) });
  assert.equal(faces()[3].firstChild.dataset.told, undefined, "it was drawn anew");
  assert.ok(screen.node.querySelector(".card .pm-face"), "the one who asks is the PM");
});

/// What stands in the talk of the person's own: the words, what became of them
/// and what can be done.
const own = screen => [...screen.log.querySelectorAll(".mine")].map(node => ({
  text: node.querySelector(".words").textContent.replace("You: ", ""),
  sign: node.querySelector(".sign")?.textContent ?? null,
  note: node.querySelector(".trouble .note")?.textContent ?? null,
  ways: [...node.querySelectorAll(".trouble button")].map(button => button.textContent),
}));
const say = (screen, text) => {
  screen.message.value = text;
  screen.tell();
};
const quiet = { questions: [], messages: [] };
const mine = (text, sent, name, change = {}) => ({ id: `sent:${name}`, pm: false, text, at: at(11), sent, name, ...change });

// pm-conversation-home FR-072, AC-074
test("a message stands in the talk at once, and says what became of it", async () => {
  const { screen, asked, settle } = open({ view: view(quiet) });
  screen.offer([], true, true);
  say(screen, "Go on");
  assert.equal(screen.message.value, "", "the next one can be written");
  assert.deepEqual(own(screen), [{ text: "Go on", sign: "Sending", note: null, ways: [] }]);
  const { ask: { name, ...ask } } = asked[0];
  assert.deepEqual(ask, { ask: "tell", text: "Go on" });
  // The computer's list has it before its answer came, and it is drawn once.
  screen.receive(view({ ...quiet, messages: [mine("Go on", "sending", name)] }));
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Sending"]);
  asked[0].resolve();
  await settle();
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Arrived at your computer"]);
  screen.receive(view({ ...quiet, messages: [mine("Go on", "arrived", name)] }));
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Arrived at your computer"]);
  assert.equal(screen.kept.outbox.items.length, 0, "the computer keeps it now");
  screen.receive(view({ ...quiet, messages: [mine("Go on", "read", name, { id: "m1" })] }));
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Read"]);
});

test("a page that is open over plain http can send too", t => {
  const { randomUUID } = crypto;
  crypto.randomUUID = undefined;
  t.after(() => { crypto.randomUUID = randomUUID; });
  const { screen, asked } = open({ view: view(quiet) });
  screen.offer([], true, true);
  say(screen, "Go on");
  assert.match(asked[0].ask.name, /^[0-9a-f]{32}$/);
});

test("nothing old stays when the computer says nothing new", () => {
  const { screen } = open();
  screen.forget();
  assert.equal(screen.view, null);
  assert.equal(screen.nav.hidden, true);
  assert.equal(screen.node.dataset.screen, "terminal");
});

test("several messages go one after the other, and each stays", async () => {
  const { screen, asked, settle } = open({ view: view(quiet) });
  screen.offer([], true, true);
  for (const text of ["One", "Two", "Three"]) say(screen, text);
  assert.deepEqual(own(screen).map(({ text }) => text), ["One", "Two", "Three"]);
  assert.equal(asked.length, 1);
  asked[0].resolve();
  await settle();
  asked[1].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  assert.deepEqual(asked.map(({ ask }) => ask.text), ["One", "Two", "Three"], "one that did not go holds nothing up");
  assert.deepEqual(own(screen)[1], { text: "Two", sign: null, note: "Not sent. The PM is away.", ways: ["Send again", "Edit", "Dismiss"] });
});

test("one that did not go is sent again under its name, or changed", async () => {
  const { screen, asked, press, settle } = open({ view: view(quiet) });
  screen.offer([], true, true);
  say(screen, "Go on");
  asked[0].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  press("Send again", screen.log);
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Sending"]);
  assert.deepEqual(asked[1].ask, asked[0].ask);
  asked[1].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  screen.message.value = screen.kept.message = "Also:";
  press("Edit", screen.log);
  assert.equal(screen.message.value, "Also:\nGo on");
  assert.deepEqual(own(screen), []);
});

test("a connection that comes and goes brings a message to the PM once", async () => {
  // What the computer has, by name, and whether its answer still comes through.
  const has = new Map();
  const { screen, asked, settle } = open({ view: view(quiet) });
  screen.offer([], true, true);
  const list = () => screen.receive(view({ ...quiet, messages: [...has].map(([name, text]) => mine(text, "arrived", name)) }));
  const lose = async () => {
    screen.follows(false);
    asked.at(-1).reject(new Error("ended"));
    await settle();
  };
  say(screen, "Go on");
  // Nothing of it got there.
  await lose();
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Sending"], "it is not said to be lost at once");
  screen.follows(true);
  assert.equal(asked.length, 1, "the computer's list comes first");
  list();
  assert.equal(asked.length, 2);
  assert.equal(asked[1].ask.name, asked[0].ask.name);
  // It got there, and the answer was lost.
  has.set(asked[1].ask.name, "Go on");
  await lose();
  screen.follows(true);
  list();
  assert.equal(asked.length, 2, "it is there, so it is not sent again");
  assert.deepEqual(own(screen).map(({ text, sign }) => [text, sign]), [["Go on", "Arrived at your computer"]]);
});

test("without a word of the computer for a while the person decides", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const settle = async () => { for (let turn = 0; turn < 5; turn += 1) await null; };
  const { screen, asked } = open({ view: view(quiet) });
  screen.offer([], true, true);
  say(screen, "One");
  say(screen, "Two");
  screen.follows(false);
  asked[0].reject(new Error("ended"));
  await settle();
  t.mock.timers.tick(30_000);
  assert.deepEqual(own(screen).map(({ note, ways }) => [note, ways]), [
    ["Not confirmed.", ["Send again", "Dismiss"]],
    ["Not sent. The connection was lost.", ["Send again", "Edit", "Dismiss"]],
  ]);
  // The first one had arrived after all, and the other waits for the person.
  screen.follows(true);
  screen.receive(view({ ...quiet, messages: [mine("One", "arrived", asked[0].ask.name)] }));
  assert.equal(asked.length, 1);
  assert.deepEqual(own(screen).map(({ text, sign }) => [text, sign]), [["One", "Arrived at your computer"], ["Two", null]]);
});

test("an earlier gwt gets nothing twice, and what it read is found by its words", async () => {
  const before = { id: "m1", pm: false, text: "Go on", at: at(9) };
  const { screen, asked, settle } = open({ view: view({ ...quiet, messages: [before] }) });
  say(screen, "Go on");
  assert.deepEqual(asked[0].ask, { ask: "tell", text: "Go on" });
  screen.follows(false);
  asked[0].reject(new Error("ended"));
  await settle();
  screen.follows(true);
  screen.receive(view({ ...quiet, messages: [before] }));
  assert.equal(asked.length, 1);
  assert.match(own(screen)[1].note, /Check before you send it again/);
  assert.deepEqual(own(screen)[1].ways, ["Edit", "Dismiss"]);
  // The same words again, and the PM read both.
  say(screen, "Go on");
  asked[1].resolve();
  await settle();
  screen.receive(view({ ...quiet, messages: [before, { ...before, id: "m2" }] }));
  screen.receive(view({ ...quiet, messages: [before, { ...before, id: "m2" }, { ...before, id: "m3" }] }));
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Read", "Read", "Read"]);
});

// mobile-remote-access FR-058
test("gwt's own error is not shown, and goes once the message stands in the talk", async () => {
  const PTY = "PTY I/O error: lock poisoned: another thread";
  for (const once of [false, true]) {
    const { screen, asked, press, settle } = open({ view: view(quiet) });
    screen.offer([], true, once);
    say(screen, "Go on");
    asked[0].reject(Object.assign(new Error(PTY), { refused: true }));
    await settle();
    assert.equal(screen.problem.hidden, true, "nothing stays under the field");
    assert.deepEqual(own(screen), [{ text: "Go on", sign: null, note: "Not confirmed. Look at the PM's terminal before you send it again.",
      ways: once ? ["Send again", "Dismiss"] : ["Edit", "Dismiss"] }]);
    screen.receive(view({ ...quiet, messages: [once ? mine("Go on", "read", asked[0].ask.name, { id: "m1" }) : { id: "m1", pm: false, text: "Go on", at: at(9) }] }));
    assert.deepEqual(own(screen).map(({ sign, note }) => [sign, note]), [["Read", null]], "it got there");
    say(screen, "And this");
    asked[1].reject(Object.assign(new Error(PTY), { refused: true }));
    await settle();
    press("Dismiss", screen.log);
    assert.equal(own(screen).length, 1);
    assert.equal(asked.filter(({ ask }) => ask.ask === "forget").length, once ? 1 : 0, "an earlier gwt does not know that");
  }
});

// agent-interruption-lifecycle FR-093
test("words that wait in the PM's terminal go away with one press, and the message goes", async () => {
  const HELD = "The PM's terminal holds words that were not sent.";
  const typed = [], soon = [];
  for (const why of [
    "PTY I/O error: The agent's input line holds text that was not sent, so gwt sent nothing and waits. Send or clear the text in its terminal: Enter sends it, and Ctrl+U or Ctrl+C clears it.",
    "PTY I/O error: The text that gwt typed is not in the agent's input line, so gwt did not press Enter. Look at its terminal.",
  ]) {
    const { screen, asked, press, settle } = open({ view: view({ ...quiet, pm_window: "pm" }), typeInto: (...keys) => typed.push(keys), soon: send => soon.push(send) });
    screen.offer([], true, true);
    say(screen, "Go on");
    asked[0].reject(Object.assign(new Error(why), { refused: true }));
    await settle();
    assert.deepEqual(own(screen), [{ text: "Go on", sign: null, note: `Not sent. ${HELD}`, ways: ["Clear them and send", "Edit", "Dismiss"] }]);
    assert.equal(typed.length, 0, "nothing goes away by itself");
    press("Clear them", screen.log);
    press("Clear them", screen.log);
    // No key that sends, stops the PM's work or ends it.
    assert.deepEqual(typed.splice(0), [["pm", "\x7f".repeat(1000)]]);
    assert.equal(asked.length, 1, "the keys are there first");
    assert.equal(soon.length, 1);
    soon.pop()();
    assert.deepEqual(asked[1].ask, asked[0].ask, "the same message, once");
    asked[1].resolve();
    await settle();
    assert.deepEqual(own(screen).map(({ note }) => note), [null]);
    // Another page of the person hears of it from the computer's list.
    screen.receive(view({ ...quiet, pm_window: "pm", messages: [mine("From the PC", "refused", "n9", { why })] }));
    const [other] = own(screen).filter(({ text }) => text === "From the PC");
    assert.deepEqual([other.note, other.ways], [`Not sent. ${HELD}`, ["Clear them and send", "Dismiss"]]);
    // The PM started again in the meantime.
    screen.receive(view({ ...quiet, pm_window: "pm2", messages: [mine("From the PC", "refused", "n9", { why })] }));
    press("Clear them", screen.log);
    assert.equal(typed.splice(0)[0][0], "pm2");
    soon.pop()();
    assert.deepEqual(asked.map(({ ask }) => ask.ask), ["tell", "tell", "forget", "tell"]);
    // The person is done with one before its turn came.
    screen.receive(view({ ...quiet, pm_window: "pm2", messages: [mine("Another", "refused", "n10", { why })] }));
    const row = [...screen.log.querySelectorAll(".mine")].find(node => node.textContent.includes("Another"));
    press("Clear them", row);
    typed.length = 0;
    press("Dismiss", row);
    soon.pop()();
    assert.deepEqual(asked.slice(4).map(({ ask }) => ask.ask), ["forget"], "it is not sent any more");
  }
});

// The PM read it although gwt said that it did not go.
test("one that was refused and is read goes from what waits here", async () => {
  const { screen, asked, settle } = open({ view: view(quiet) });
  screen.offer([], true, true);
  say(screen, "Go on");
  asked[0].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  screen.receive(view({ ...quiet, messages: [mine("Go on", "read", asked[0].ask.name, { id: "m1" })] }));
  assert.deepEqual(own(screen), [{ text: "Go on", sign: "Read", note: null, ways: [] }]);
});

// mobile-remote-access FR-058: as a PM reports, from a gwt that sends words alone.
test("a heading and a table with signs are drawn from plain words", () => {
  const text = "- v9：未配布\n\n### 開発の進捗\n\n| 内容 | 状況 |\n|---|---|\n| 起動しない問題 | 🟢 検査合格・取り込み待ち |\n| 余計な発言を減らす改善 | 🔴 起動待ち |\n| 使用量の表示 | ⚪ 未着手 |\n\n**次は**、候補版。";
  const { screen } = open({ view: view({ ...quiet, messages: [{ id: "m1", pm: true, text, at: at(9) }] }) });
  const words = screen.said.querySelector(".words");
  assert.equal([1, 2, 3, 4, 5, 6].map(level => words.querySelector(`h${level}`)?.textContent ?? "").join(""), "開発の進捗");
  assert.deepEqual([...words.querySelectorAll("tr")].map(row => [...row.children].map(cell => cell.textContent)), [
    ["内容", "状況"],
    ["起動しない問題", "🟢 検査合格・取り込み待ち"],
    ["余計な発言を減らす改善", "🔴 起動待ち"],
    ["使用量の表示", "⚪ 未着手"],
  ]);
  assert.deepEqual([words.querySelector("li").textContent, words.querySelector("strong").textContent], ["v9：未配布", "次は"]);
  assert.doesNotMatch(words.textContent, /###|\||\*\*/);
});

// mobile-remote-access FR-062
test("what did not change in the talk is not drawn again", () => {
  const messages = [{ id: "m1", pm: true, text: "One", at: at(9) }, mine("Two", "arrived", "n2"), { id: "m3", pm: true, text: "Three", at: at(10) }];
  const { screen } = open({ view: view({ ...quiet, messages }) });
  const drawn = () => [...screen.said.childNodes];
  const before = drawn();
  screen.receive(view({ ...quiet, messages: structuredClone(messages) }));
  screen.sees([{ id: "w", title: "x", status: "running" }]);
  assert.ok(drawn().every((node, index) => node === before[index]) && drawn().length === 3);
  screen.receive(view({ ...quiet, messages: [messages[0], { ...messages[1], sent: "read" }, messages[2], { id: "m4", pm: true, text: "Four", at: at(11) }] }));
  const after = drawn();
  assert.deepEqual(after.map(node => before.includes(node)), [true, false, true, false]);
  assert.deepEqual(after.map(node => node.querySelector(".words").textContent), ["PM: One", "You: Two", "PM: Three", "PM: Four"]);
  assert.equal(screen.once.size, 4, "what is gone is not kept");
});

// mobile-remote-access FR-058, AC-063
test("links and tables are drawn, also from the plain words of an earlier gwt", () => {
  const guide = "https://github.com/akiojin/gwt/blob/develop/docs/phone-connection.ja.md#できること";
  const { screen } = open({ view: view({ ...quiet, messages: [
    { id: "m1", pm: true, at: at(9), text: `はい。[スマホ版のガイド](${guide})に一覧があります。https://example.com/a?b=1。` },
    { id: "m2", pm: true, at: at(9), text: "| 項目 | 状態 |\n| --- | --- |\n| **表** | [見る](https://example.com/t) |\n\n- 一\n- 二\n\n1. three" },
    { id: "m3", pm: true, at: at(9), text: "[no](javascript:alert(1)) `https://example.com/code` <a href=x>" },
    { id: "m4", pm: false, at: at(9), text: "https://example.com/mine を見て" },
  ] }) });
  const [first, second, third, own] = screen.log.querySelectorAll(".words");
  const links = node => [...node.querySelectorAll("a")].map(link => [link.textContent, link.getAttribute("href"), link.getAttribute("target"), link.getAttribute("rel")]);
  assert.deepEqual(links(first), [["スマホ版のガイド", guide, "_blank", "noopener noreferrer"], ["https://example.com/a?b=1", "https://example.com/a?b=1", "_blank", "noopener noreferrer"]]);
  assert.equal(first.textContent, "PM: はい。スマホ版のガイドに一覧があります。https://example.com/a?b=1。");
  assert.deepEqual([...second.querySelectorAll("tr")].map(row => [...row.children].map(cell => cell.textContent)), [["項目", "状態"], ["表", "見る"]]);
  assert.deepEqual([second.querySelectorAll("ul li").length, second.querySelectorAll("ol li").length, links(second).length], [2, 1, 1]);
  assert.deepEqual(links(third), []);
  assert.match(third.textContent, /\[no\]\(javascript:alert\(1\)\).*<a href=x>/);
  assert.deepEqual(links(own).map(([words]) => words), ["https://example.com/mine"]);
});

test("one that the PM's terminal lost can be sent again, and one nobody is sure of says so", async () => {
  const { screen, asked, press, settle } = open({ view: view({ ...quiet, messages: [mine("Go on", "lost", "n1")] }) });
  screen.offer([], true, true);
  assert.deepEqual(own(screen), [{ text: "Go on", sign: null, note: "The PM ended before it read this.", ways: ["Send again", "Dismiss"] }]);
  press("Send again", screen.log);
  const [{ ask: forgotten }, { ask: again, resolve }] = asked;
  assert.deepEqual(forgotten, { ask: "forget", name: "n1" }, "what the PM reads now is the new one");
  assert.notEqual(again.name, "n1");
  screen.receive(view({ ...quiet, messages: [] }));
  assert.deepEqual(own(screen).map(({ sign }) => sign), ["Sending"], "drawn once");
  resolve();
  await settle();
  screen.receive(view({ ...quiet, messages: [mine("Go on", "arrived", again.name)] }));
  assert.equal(own(screen).length, 1);
  say(screen, "And then");
  const { name } = asked[2].ask;
  asked[2].reject(Object.assign(new Error("gwt could not tell"), { refused: true }));
  await settle();
  screen.receive(view({ ...quiet, messages: [mine("And then", "unsure", name)] }));
  assert.match(own(screen)[0].note, /^Not confirmed/);
  press("Dismiss", screen.log);
  assert.deepEqual(asked.at(-1).ask, { ask: "forget", name });
  assert.deepEqual(own(screen), []);
});

test("one that turns out not to go after the connection came back is still here, with its words", async () => {
  const { screen, asked, settle } = open({ view: view({ ...quiet, run: "r1" }) });
  screen.offer([], true, true);
  const cut = async () => {
    screen.follows(false);
    asked.at(-1).reject(new Error("ended"));
    await settle();
    screen.follows(true);
  };
  say(screen, "Go on");
  const { name } = asked[0].ask;
  await cut();
  screen.receive(view({ ...quiet, run: "r1", messages: [mine("Go on", "sending", name)] }));
  assert.equal(own(screen).length, 1);
  screen.receive(view({ ...quiet, run: "r1", messages: [{ ...mine("Go on", "refused", name), why: "The PM is asking." }] }));
  assert.deepEqual(own(screen), [{ text: "Go on", sign: null, note: "Not sent. The PM is asking.", ways: ["Send again", "Edit", "Dismiss"] }]);
  assert.equal(asked.length, 1, "nothing goes again by itself");

  // gwt began anew, so nobody knows whether the PM has this one.
  say(screen, "And then");
  await cut();
  screen.receive(view({ ...quiet, run: "r2" }));
  assert.equal(asked.length, 2);
  assert.match(own(screen).at(-1).note, /^Not confirmed/);

  // This page was read anew: only gwt still has the words.
  const { screen: fresh } = open({ view: view({ ...quiet, messages: [{ ...mine("Go on", "refused", name), why: "The PM is asking." }] }) });
  assert.deepEqual(own(fresh)[0].ways, ["Send again", "Dismiss"]);
  assert.equal(own(fresh)[0].note, "Not sent. The PM is asking.");
});

test("one that gwt took and its list does not name is not in doubt", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { screen, asked } = open({ view: view(quiet) });
  screen.offer([], true, true);
  say(screen, "Go on");
  asked[0].resolve();
  for (let turn = 0; turn < 5; turn += 1) await null;
  t.mock.timers.tick(30_000);
  assert.deepEqual(own(screen), []);
});

// pm-conversation-home FR-020, AC-075
test("one sign says that the PM is at work, however many messages wait, and only then", () => {
  const { screen } = open({ view: view({ ...quiet, working: false }) });
  const signs = () => [...screen.log.querySelectorAll(".dots")].filter(node => !node.closest("[hidden]")).length;
  assert.equal(signs(), 0);
  const waiting = [mine("One", "arrived", "a"), mine("Two", "arrived", "b")];
  screen.receive(view({ ...quiet, working: true, messages: waiting }));
  const node = screen.log.querySelector(".dots");
  assert.equal(signs(), 1);
  assert.match(screen.thinking.textContent, /Still at work\. It reads your message next\./);
  screen.receive(view({ ...quiet, working: true, messages: [...waiting, mine("Three", "arrived", "c")] }));
  assert.equal(signs(), 1);
  assert.equal(screen.log.querySelector(".dots"), node, "it goes on moving");
  // Read, and no answer yet: a person took that for a message that was lost.
  screen.receive(view({ ...quiet, working: true, messages: [mine("One", "read", "a"), mine("Two", "read", "b")] }));
  assert.equal(signs(), 1);
  assert.match(screen.thinking.querySelector("small").textContent, /It read your message and is at work\. The answer comes next\./);
  screen.receive(view({ ...quiet, working: true, messages: [mine("One", "read", "a"), mine("Two", "arrived", "b")] }));
  assert.match(screen.thinking.querySelector("small").textContent, /It reads your message next\./);
  screen.receive(view({ ...quiet, working: true, messages: [] }));
  assert.equal(screen.thinking.querySelector("small"), null);
  assert.match(screen.thinking.textContent, /The PM is thinking/);
  // The PM cannot answer: the reason stands there and nothing moves.
  for (const [pm, words] of [
    [{ state: "stopped", reason: "No room." }, /not running.*No room\./],
    [{ state: "limit", until: null }, /usage limit/],
    [{ state: "signed_out", tool: "Codex" }, /before Codex is signed in/],
    [{ state: "no_account", detail: "None is left." }, /No account.*None is left\./],
  ]) {
    screen.receive(view({ ...quiet, working: true, pm }));
    assert.equal(signs(), 0);
    assert.match(screen.pm.textContent, words);
  }
  screen.receive(view({ ...quiet, working: true, talk_problem: "The file is gone." }));
  assert.match(screen.pm.textContent, /cannot be shown here\. The file is gone\./);
  // An earlier gwt tells it by the PM's window.
  screen.receive(view({ ...quiet, pm_window: "w9" }));
  assert.equal(signs(), 0);
  screen.sees([{ id: "w9", title: "pm/resident", status: "running" }]);
  assert.equal(signs(), 1);
});

// mobile-remote-access FR-058, AC-062
test("the PM's lists are lists, and a task's number opens it", () => {
  const opened = [];
  const words = text => ({ type: "text", text });
  const tree = [{ type: "list", ordered: false, items: [
    { children: [{ type: "paragraph", children: [words("Look at #42, not at PR #43")] }] },
    { children: [{ type: "paragraph", children: [{ type: "strong", children: [words("<b>Done</b>")] }] }] },
  ] }];
  const { screen } = open({ openTask: issue => opened.push(issue), view: view({ ...quiet, messages: [{ id: "m1", pm: true, text: "- …", tree, at: at(9) }, { id: "m2", pm: true, text: "See #7", at: at(9) }] }) });
  assert.equal(screen.log.querySelectorAll("button.number-link").length, 0, "nowhere to open it");
  screen.numbers(true);
  assert.deepEqual([...screen.log.querySelectorAll("li")].map(item => item.textContent), ["Look at #42, not at PR #43", "<b>Done</b>"]);
  const numbers = [...screen.log.querySelectorAll("button.number-link")];
  assert.deepEqual(numbers.map(({ textContent }) => textContent), ["#42", "#7"]);
  numbers[0].onclick();
  assert.deepEqual(opened, [42]);
});

test("the way back says where it goes", () => {
  const { screen } = open();
  assert.equal(screen.back.textContent, "‹Computers");
});

test("a question is answered by its option, in own words, or put off", async () => {
  const { screen, asked, press, settle } = open();
  press("Rename");
  assert.ok([...screen.questions.querySelectorAll("button")].every(button => button.disabled));
  asked[0].reject(Object.assign(new Error("This question no longer waits for an answer."), { refused: true }));
  await settle();
  assert.match(screen.questions.textContent, /no longer waits/);
  press("Answer in your own words");
  const field = screen.questions.querySelector("textarea");
  field.value = "Neither";
  field.oninput();
  screen.receive(view());
  assert.equal(screen.questions.querySelector("textarea").value, "Neither", "a new view keeps the words");
  screen.questions.querySelector("form").onsubmit({ preventDefault() {} });
  asked[1].resolve();
  await settle();
  press("Decide later");
  assert.deepEqual(asked.map(({ ask }) => ask), [
    { ask: "choose", question: "q1", option: 1 },
    { ask: "answer", question: "q1", text: "Neither" },
    { ask: "later", question: "q1" },
  ]);
  screen.receive(view({ questions: [] }));
  assert.match(screen.questions.textContent, /Nothing needs you/);
  assert.equal(screen.kept.answers.size, 0);
});

// mobile-remote-access FR-065
test("what nobody can take back is asked once more, and only then sent", async () => {
  const sure = "gwt cannot bring that back.";
  const more = [{ label: "Exact request", text: "- <b>number</b>: 7" }];
  const risky = question({ why: "Theme: #7\nWhere: This project in gwt", sure, more, exact: true, on_computer: true });
  const { screen, asked, press, settle } = open({ view: view({ questions: [risky] }) });
  const buttons = () => [...screen.questions.querySelectorAll("button")].map(button => button.textContent);
  assert.match(screen.questions.textContent, /Theme: #7\nWhere: This project in gwt/);
  assert.equal(screen.questions.querySelector("dd").textContent, "- <b>number</b>: 7", "the exact request can be read here");
  assert.doesNotMatch(screen.questions.textContent, /on your computer/);
  press("Keep");
  assert.equal(asked.length, 0);
  assert.ok(justMoved(), "the second press of a double tap does not count");
  assert.match(screen.questions.textContent, /Are you sure\?gwt cannot bring that back\./);
  assert.deepEqual(buttons(), ["Keep", "Cancel"]);
  screen.receive(view({ questions: [risky] }));
  assert.deepEqual(buttons(), ["Keep", "Cancel"], "a new view does not take the question away");
  press("Cancel");
  assert.equal(asked.length, 0);
  press("Keep");
  press("Keep");
  assert.equal(asked[0].ask.sure, true);
  asked[0].resolve();
  await settle();
  // Every other answer changes nothing, so one press is enough.
  press("Rename");
  assert.deepEqual(asked.map(({ ask }) => ask), [
    { ask: "choose", question: "q1", option: 0, sure: true },
    { ask: "choose", question: "q1", option: 1 },
  ]);
  // Another question is not asked in the place of one that is gone.
  asked[1].resolve();
  await settle();
  press("Keep");
  screen.receive(view({ questions: [question({ id: "q2" })] }));
  assert.doesNotMatch(screen.questions.textContent, /Are you sure/);
});

test("what a yes allows is shown to the letter, and an address is not hidden", () => {
  const why = "Post this: [the log](https://example.com/secret) **now**";
  for (const [exact, links] of [[true, 0], [false, 1]]) {
    const { screen } = open({ view: view({ questions: [question({ why, exact, on_computer: exact })] }) });
    assert.equal(screen.questions.querySelectorAll("a").length, links);
    assert.equal(screen.questions.textContent.includes(why), exact);
    assert.ok(screen.questions.querySelector(".choice"), "the phone answers it");
  }
});

test("an earlier gwt takes what makes it act only on the computer", () => {
  const { screen } = open({ view: view({ questions: [question({ on_computer: true })], problem: "unreadable" }) });
  assert.equal(screen.questions.querySelectorAll("button, textarea").length, 0);
  assert.match(screen.questions.textContent, /Answer this one on your computer/);
  assert.match(screen.questions.textContent, /may be incomplete/);
});

test("a task opens its terminal while it has one", () => {
  const opened = [];
  const { screen, press } = open({ openTerminal: window => opened.push(window) });
  press("Tasks");
  assert.equal(screen.panes.tasks.hidden, false);
  assert.equal(screen.panes.pm.hidden, true);
  assert.equal(screen.tasks.querySelectorAll("button").length, 1);
  screen.tasks.querySelector("button").onclick();
  assert.equal(opened.at(-1), "w1");
  assert.equal(screen.panes.terminal.hidden, false);
});

test("the computer's own Tasks screen is asked for when it is looked at, and hides the short list only once it is there", () => {
  let asked = 0;
  const { screen, press } = open({ openTasks: () => asked++ });
  assert.equal(asked, 0);
  press("Tasks");
  assert.equal(asked, 1);
  assert.ok(!screen.panes.tasks.classList.contains("own"));
  screen.showScreens();
  assert.ok(screen.panes.tasks.classList.contains("own"));
});

test("the computer's other screens are listed under More, and open where the Tasks are", () => {
  const went = [];
  const { screen, press } = open({ openTasks: again => went.push(again ? "the list of tasks" : "tasks"), openScreen: id => went.push(id) });
  const more = screen.tabs.at(-1).tab;
  const current = () => screen.nav.querySelector("[aria-current]").textContent;
  assert.equal(more.hidden, true, "an earlier gwt has none");
  screen.offer([{ id: "specs", name: "<b>Specs</b>" }, { id: "agents", name: "Agent history" }]);
  assert.equal(more.hidden, false);

  press("More");
  assert.deepEqual([...screen.more.querySelectorAll("button")].map(row => row.textContent), ["<b>Specs</b>", "Agent history"]);
  screen.more.querySelector("button").onclick();
  assert.deepEqual([screen.panes.more.hidden, screen.panes.tasks.hidden, current()], [true, false, "More"]);
  // A page there leads to a task, and back to another of its screens.
  screen.marks("task");
  assert.equal(current(), "Tasks");
  screen.marks("agents");
  assert.equal(current(), "More");
  press("Tasks");
  press("Tasks");
  assert.deepEqual(went, ["specs", "tasks", "the list of tasks"]);
  press("PM");
  screen.marks("specs");
  assert.equal(current(), "PM", "what the frame does unseen moves nobody");
});

test("what was typed and where the person was outlive a lost connection", () => {
  const kept = keptWords();
  const first = open({ kept });
  first.screen.message.value = "Half a thou";
  first.screen.message.oninput();
  first.screen.show("questions");
  const { screen } = open({ kept });
  assert.equal(screen.message.value, "Half a thou");
  assert.equal(screen.panes.questions.hidden, false);
});

test("words typed for one project never turn up in another", () => {
  const kept = new Map();
  const first = wordsFor(kept, "a of this one");
  first.message = "For project A";
  assert.equal(wordsFor(kept, "b of this one").message, "");
  assert.equal(wordsFor(kept, "a of the other").message, "");
  assert.equal(wordsFor(kept, "a of this one"), first, "the same project again, also after another one");
});

test("an answer outlives a list that could not be read", () => {
  const { screen, press } = open();
  press("Answer in your own words");
  const field = screen.questions.querySelector("textarea");
  field.value = "Neither";
  field.oninput();
  screen.receive(view({ questions: [], problem: "unreadable" }));
  screen.receive(view());
  assert.equal(screen.questions.querySelector("textarea").value, "Neither");
  screen.receive(view({ questions: [] }));
  assert.equal(screen.kept.answers.size, 0, "a whole list without the question ends it");
});

test("names and weights the PM marks are drawn, and nothing it writes becomes a part of the page", () => {
  const text = "Run `gwt <b>` in **the shell**.\n`open, 2 * 3 ** 4";
  const { screen } = open({ view: view({
    messages: [{ id: "m1", pm: true, text, at: at(9) }, { id: "m2", pm: false, text: "Keep `this`", at: at(10) }],
    questions: [question({ question: "Use `main`?", why: "`main` is **older**." })],
  }) });
  const [said, mine] = screen.log.querySelectorAll(".words");
  assert.equal(said.textContent, "PM: Run gwt <b> in the shell.\n`open, 2 * 3 ** 4");
  assert.deepEqual([...said.querySelectorAll("code, strong")].map(node => node.textContent), ["gwt <b>", "the shell"]);
  assert.equal(mine.textContent, "You: Keep `this`", "the person's own words stay as they typed them");
  assert.deepEqual([...screen.questions.querySelectorAll(".card code")].map(node => node.textContent), ["main", "main"]);
});

// mobile-remote-access FR-045, AC-050
test("beside other computers the first question stands alone and keeps its place", () => {
  const { screen } = open();
  const cards = () => [...screen.questions.querySelectorAll(".card h2")].map(node => node.textContent);
  const [one, two, three] = ["1", "2", "3"].map(id => question({ id, question: `Question ${id}` }));
  screen.briefly(true);
  screen.receive(view({ questions: [one, two] }));
  assert.deepEqual(cards(), ["Question 1"]);
  screen.receive(view({ questions: [three, one, two] }));
  assert.deepEqual(cards(), ["Question 1"], "a new one does not come under the finger");
  const rest = () => screen.questions.querySelector(".rest");
  assert.equal(rest().textContent, "Show 2 more");
  rest().onclick();
  assert.deepEqual(cards(), ["Question 1", "Question 2", "Question 3"]);
  assert.equal(rest(), null);
  screen.receive(view({ questions: [three, two] }));
  assert.deepEqual(cards(), ["Question 2", "Question 3"]);
  screen.briefly(false);
  assert.deepEqual(cards(), ["Question 3", "Question 2"], "on its own screen the computer's order counts");
});

test("a message that waits for the PM stays in the talk and says so", () => {
  const messages = [...view().messages, { id: "h1", pm: false, text: "Look at the footer", at: at(11), waits: true }];
  const { screen } = open({ view: view({ messages }) });
  const said = [...screen.log.querySelectorAll(".said.mine")].at(-1);
  assert.match(said.textContent, /Look at the footer/);
  assert.match(said.querySelector("time").textContent, / · The PM reads this when it is back$/);
  assert.doesNotMatch(screen.log.querySelector(".said").textContent, /when it is back/);
});

test("the PM's state is said in plain words", () => {
  assert.equal(pmNote({ state: "ready" }, NOW), "");
  assert.match(pmNote({ state: "stopped" }, NOW), /not running/);
  assert.equal(pmNote({ state: "limit", until: null }, NOW), "The PM has reached its usage limit.");
  assert.match(pmNote({ state: "limit", until: at(20) }, NOW), /until 8:05\sPM\.$/);
  assert.equal(timeLabel(at(9, 24), NOW), "Dec 24");
  assert.equal(timeLabel("not a time", NOW), "");
  const { screen } = open({ view: view({ pm: { state: "stopped" } }) });
  assert.equal(screen.send.disabled, true);
});

test("a computer that sends no project shows its terminals alone", () => {
  const kept = keptWords();
  const { screen } = open({ kept, view: view() });
  const element = screen.element;
  const old = new ProjectScreen(element, { ask() {}, kept });
  assert.equal(old.nav.hidden, true);
  assert.equal(old.panes.terminal.hidden, false);
  assert.equal(kept.tab, "pm", "nothing was chosen");
  old.receive(view());
  assert.equal(old.nav.hidden, false);
  assert.equal(old.panes.pm.hidden, false);
});

test("an ask ends by the computer's word, or unsure", async () => {
  const frames = [];
  const asks = new Asks(frame => frames.push(frame), 20);
  const [done, refused, lost, late] = [1, 2, 3, 4].map(id => asks.ask({ ask: "tell", text: `${id}` }));
  assert.deepEqual(frames[0], { type: "project_ask", id: 1, ask: { ask: "tell", text: "1" } });
  asks.receive({ id: 1, error: null });
  asks.receive({ id: 2, error: "No PM" });
  asks.receive({ id: 9, error: null });
  const ends = await Promise.allSettled([done, refused, lost, late]);
  assert.deepEqual(ends.map(({ status, reason }) => [status, reason?.refused]), [
    ["fulfilled", undefined],
    ["rejected", true],
    ["rejected", undefined],
    ["rejected", undefined],
  ]);
  assert.equal(ends[1].reason.message, "No PM");
  const again = asks.ask({ ask: "tell", text: "5" });
  asks.end();
  await assert.rejects(again, error => !error.refused);
  await assert.rejects(asks.ask({ ask: "tell", text: "あ".repeat(6000) }), { refused: true });
  assert.equal(frames.length, 5, "what is too long is not sent");
});

test("an answer being converted is not touched, and what came meanwhile is drawn after it", async () => {
  const { screen, asked, press } = open();
  const drawn = () => new Promise(resolve => setTimeout(resolve, 5));
  const happens = (field, type) => field.dispatchEvent(new document.defaultView.Event(type, { bubbles: true }));
  const same = field => screen.questions.querySelector("textarea") === field;
  press("Answer in your own words");
  const field = screen.questions.querySelector("textarea");
  happens(field, "compositionstart");
  field.value = "へんか";
  field.oninput();
  screen.receive(view({ questions: [question(), question({ id: "q2", question: "Which color?" })] }));
  assert.ok(same(field), "the field stays while words are converted");
  assert.equal(screen.tabs[1].count.textContent, "2");

  // The next word begins right after the last one.
  happens(field, "compositionend");
  happens(field, "compositionstart");
  await drawn();
  assert.ok(same(field));
  field.value = "変換";
  happens(field, "compositionend");
  field.oninput();
  await drawn();
  assert.match(screen.questions.textContent, /Which color/);
  assert.equal(screen.questions.querySelector("textarea").value, "変換");

  // Without news the field stays, and the person's own press shows at once.
  const next = screen.questions.querySelector("textarea");
  happens(next, "compositionstart");
  happens(next, "compositionend");
  await drawn();
  assert.ok(same(next));
  happens(next, "compositionstart");
  screen.questions.querySelector("form").onsubmit({ preventDefault() {} });
  assert.equal(asked.at(-1).ask.text, "変換");
  assert.equal(screen.questions.querySelector("textarea").readOnly, true);
});

// mobile-remote-access FR-044, AC-044
test("Enter sends where a keyboard is at hand, and never in the middle of a conversion", () => {
  for (const atDesk of [true, false]) {
    const { screen, asked } = open({ atDesk });
    const { message } = screen;
    message.closest("form").requestSubmit = () => screen.tell();
    message.value = "Go on";
    const press = (change = {}) => message.onkeydown({ key: "Enter", preventDefault() {}, ...change });
    press({ shiftKey: true });
    press({ isComposing: true });
    press({ keyCode: 229 });
    assert.equal(asked.length, 0);
    press();
    assert.equal(asked.length, atDesk ? 1 : 0);
    if (!atDesk) press({ ctrlKey: true });
    assert.deepEqual(asked.map(({ ask }) => ask), [{ ask: "tell", text: "Go on" }]);
  }
});

// mobile-remote-access FR-045, AC-045
test("beside other computers an answer stays with its own, whatever moves meanwhile", async t => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const first = open(), { document } = globalThis;
  const asked = [];
  const second = new ProjectScreen(first.screen.element, { ask: async ask => void asked.push(ask), now: () => NOW });
  const typed = change => question({ options: [], ...change });
  document.body.append(second.questions);
  second.briefly(true);
  second.receive(view({ questions: [typed(), typed({ id: "q2", question: "Which color?" }), typed({ id: "q3", later: true })] }));
  assert.equal(second.waiting, 2);
  assert.equal(second.questions.querySelectorAll(".card").length, 1, "one at a time");
  second.questions.querySelector(".rest").onclick();
  assert.equal(second.questions.querySelectorAll(".card").length, 2, "what was put off is not shown here");

  // Both computers have a question named q1, and the person writes at one.
  let active = second.questions.querySelector("textarea");
  Object.defineProperty(document, "activeElement", { configurable: true, get: () => active });
  first.screen.kept.answers.set("q1", "");
  let taken = 0;
  document.defaultView.HTMLElement.prototype.focus = function () { taken += first.screen.questions.contains(this); };
  first.screen.receive(view());
  assert.equal(taken, 0, "the other one does not take the keyboard");

  // The first question goes, and the next one comes under the finger.
  const press = () => {
    const event = new document.defaultView.Event("click", { bubbles: true, cancelable: true });
    second.questions.querySelector("button").dispatchEvent(event);
    return !event.defaultPrevented;
  };
  now = 5_000;
  second.receive(view({ questions: [typed({ id: "q2", question: "Which color?" })] }));
  now += 300;
  assert.equal(press(), false);
  now += 500;
  assert.equal(press(), true);

  // The same questions, but the first one takes more room now.
  let height = 100;
  Object.defineProperty(document.defaultView.HTMLElement.prototype, "offsetHeight", { configurable: true, get: () => height });
  const same = view({ questions: [typed({ id: "q2", question: "Which color?" })] });
  second.receive(same);
  now += 800;
  second.receive(same);
  assert.equal(press(), true, "nothing moved");
  second.questions.replaceChildren = function (...cards) {
    height = 130;
    return Object.getPrototypeOf(this).replaceChildren.apply(this, cards);
  };
  second.receive(same);
  assert.equal(press(), false);
});

const pane = (id, title, status) => ({ id, title, status });

test("only what runs or waits is in the list, and the rest is one line", () => {
  const { screen } = open();
  const titles = node => [...node.children].filter(row => row.querySelector(":scope > .task")).map(row => row.querySelector("b").textContent);
  screen.receive(view({ tasks: [
    { issue: 1, title: "Waits", state: "waiting", window: null },
    { issue: 2, title: "Works", state: "running", window: "w2" },
    { issue: 3, title: "At its limit", state: "paused", window: "w3" },
    { issue: 4, title: "Given up", state: "paused", window: null },
    { issue: 5, title: "Failed", state: "error", window: "w5" },
    { issue: 6, title: "Ended", state: "stopped", window: "w6" },
    { issue: 7, title: "Rests", state: "idle", window: "w7" },
  ] }));
  assert.deepEqual(titles(screen.tasks), ["Waits", "Works", "At its limit"]);
  const old = screen.tasks.querySelector("details");
  assert.equal(old.querySelector("summary").textContent, "Not running: 4");
  assert.deepEqual(titles(old.querySelector("ul")), ["Given up", "Failed", "Ended", "Rests"]);
  screen.receive(view({ tasks: [{ issue: 6, title: "Ended", state: "stopped", window: "w6" }] }));
  assert.equal(screen.tasks.querySelector(".none").textContent, "Nothing is running now.");
  screen.receive(view({ tasks: [] }));
  assert.equal(screen.tasks.textContent, "Nothing is running now.");
});

test("the windows of earlier PMs that an earlier gwt sends are no tasks", () => {
  const { screen } = open();
  screen.receive(view({ tasks: [
    { issue: null, title: "pm/resident", state: "running", window: "old1" },
    { issue: null, title: "Plan the week", state: "running", window: "old2" },
    { issue: null, title: "A talk", state: "running", window: "w3" },
    { issue: 9, title: "pm/resident", state: "running", window: "w4" },
  ] }));
  screen.sees([pane("old1", "pm/resident", "stopped"), pane("old2", "pm/resident", "stopped"), pane("w3", "Claude Code", "running")]);
  assert.deepEqual([...screen.tasks.querySelectorAll("b")].map(node => node.textContent), ["A talk", "pm/resident"]);
});

test("a PM that waits in its terminal says so before anything is sent, and opens it", () => {
  const opened = [];
  const { screen, press } = open({ openTerminal: window => opened.push(window) });
  assert.equal(screen.asks.hidden, true);
  // A gwt that says it.
  screen.receive(view({ messages: [], pm_asks: { window: "pm", detail: "Approval needed" } }));
  assert.equal(screen.asks.hidden, false);
  assert.match(screen.asks.textContent, /waits for your answer in its terminal.*It says: Approval needed/s);
  assert.equal(screen.log.textContent, "", "it is not told to write first");
  press("Open its terminal", screen.asks);
  assert.equal(opened.at(-1), "pm");
  assert.equal(screen.panes.terminal.hidden, false);
  // The same gwt: it does not wait, whatever its window looks like.
  screen.sees([pane("pm", "pm/resident", "waiting")]);
  screen.receive(view({ pm_asks: null }));
  assert.equal(screen.asks.hidden, true);
  // An earlier gwt.
  screen.receive(view({ messages: [], tasks: [{ issue: null, title: "pm/resident", state: "waiting", window: "old" }] }));
  assert.equal(screen.asks.hidden, false);
  screen.sees([pane("old", "pm/resident", "waiting"), pane("pm", "pm/resident", "running")]);
  assert.equal(screen.asks.hidden, true, "an earlier PM is not the one that is asked");
  assert.match(screen.log.textContent, /No messages yet/);
  screen.sees([pane("pm", "pm/resident", "waiting")]);
  screen.receive(view({ pm: { state: "limit", until: null } }));
  assert.equal(screen.asks.hidden, true, "a limit has its own words");
});

test("an answer stands in the talk with its question", () => {
  const { screen } = open({ view: view({ messages: [{ id: "answer:1", pm: false, text: "Rename", about: "Which name?", at: at(9) }] }) });
  assert.equal(screen.log.querySelector(".about").textContent, "Which name?");
  assert.equal(screen.log.querySelector(".words").textContent, "You: Rename");
});

test("what an earlier gwt cannot do is said", () => {
  const { screen } = open();
  assert.equal(screen.older.hidden, true, "not known yet");
  screen.offer([]);
  assert.equal(screen.older.hidden, false);
  assert.match(screen.older.textContent, /need a newer gwt on your computer/);
  screen.offer([{ id: "specs", name: "Specs" }], true);
  assert.equal(screen.older.hidden, true);
});

test("files go with a message to the PM once the computer has them, and come back when it did not go", async () => {
  const uploads = [];
  const { screen, asked, press, settle } = open({
    upload: (file, signal) => new Promise((resolve, reject) => uploads.push({ file, signal, resolve, reject })),
  });
  const names = () => [...screen.files.querySelectorAll("li")].map(row => [...row.querySelectorAll("b, small")].map(part => part.textContent).join(" "));
  screen.offer([{ id: "specs", name: "Specs" }]);
  assert.equal(screen.attach.hidden, true);
  assert.match(screen.older.textContent, /^Photos and files for the PM need a newer gwt/);
  screen.offer([{ id: "specs", name: "Specs" }], true);
  assert.deepEqual([screen.attach.hidden, screen.older.hidden], [false, true]);

  const choose = (...files) => {
    Object.defineProperty(screen.picker, "files", { value: files, configurable: true });
    screen.picker.onchange();
  };
  choose({ name: "a.png", type: "image/png" }, { name: "b.txt", type: "" });
  assert.deepEqual(names(), ["a.png Adding…", "b.txt Adding…"]);
  assert.equal(screen.send.disabled, true, "nothing goes before the files are there");
  [...screen.files.querySelectorAll("button")].find(button => button.ariaLabel === "Remove b.txt").onclick();
  assert.equal(uploads[1].signal.aborted, true);
  const uploaded = { upload_id: "u1", filename: "a.png", size: 5 };
  uploads[0].resolve(uploaded);
  await settle();
  assert.deepEqual([names(), screen.send.disabled], [["a.png"], false]);

  screen.tell();
  assert.deepEqual(asked[0].ask, { ask: "tell", text: "", files: [uploaded] });
  assert.deepEqual([names(), screen.files.hidden], [[], true]);
  const { log } = screen;
  assert.equal(log.querySelector(".mine:last-child .file, .file").textContent, "a.png");
  asked[0].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  // The computer may have used it up, so it goes there once more first.
  press("Send again", log);
  assert.equal(uploads.length, 3);
  uploads[2].reject(new Error("lost"));
  await settle();
  assert.match(log.querySelector(".trouble").textContent, /^Not sent\. This file could not be added\./);
  press("Send again", log);
  uploads[3].resolve({ ...uploaded, upload_id: "u2" });
  await settle();
  assert.equal(asked[1].ask.files[0].upload_id, "u2");
  asked[1].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  press("Edit", log);
  assert.deepEqual(names(), ["a.png Adding…"]);
  uploads[4].resolve({ ...uploaded, upload_id: "u3" });
  await settle();
  screen.tell();
  assert.equal(asked[2].ask.files[0].upload_id, "u3");
  assert.equal(uploads[4].signal.aborted, false);
  asked[2].resolve();
  await settle();
  assert.deepEqual([names(), screen.files.hidden], [[], true]);
});

// mobile-remote-access FR-054, AC-089
const PHOTO = () => new File(["photo"], "image.png", { type: "image/png" });
const part = file => ({ kind: "file", type: "image/png", getAsFile: () => file });
function paste(screen, { files = [], items = [], text = "", types = files.length || items.length ? ["Files"] : ["text/plain"] }) {
  const event = { clipboardData: { files, items, types, getData: type => (type === "text/plain" ? text : "") }, isPrevented: false, preventDefault: () => (event.isPrevented = true) };
  screen.message.onpaste?.(event);
  return event;
}

test("a pasted picture waits with the message once, however the browser hands it over, and goes only by Send", async () => {
  for (const given of [() => ({ files: [PHOTO()] }), () => ({ items: [part(PHOTO())] }), () => ({ files: [PHOTO()], items: [part(PHOTO())] })]) {
    const uploads = [];
    const { screen, asked, settle } = open({ upload: (file, signal) => new Promise(resolve => uploads.push({ file, signal, resolve })) });
    screen.offer([], true);
    screen.message.value = "Look at";
    screen.message.oninput();
    assert.equal(paste(screen, given()).isPrevented, true);
    assert.equal(paste(screen, given()).isPrevented, true);
    assert.equal(uploads.length, 2, "one for each paste");
    assert.deepEqual([screen.message.value, screen.kept.message, screen.send.disabled], ["Look at", "Look at", true]);
    screen.files.querySelector("button").onclick();
    assert.deepEqual(uploads.map(({ signal }) => signal.aborted), [true, false]);
    const uploaded = { upload_id: "u2", filename: "image.png", size: 5 };
    uploads[1].resolve(uploaded);
    await settle();
    assert.deepEqual(asked, [], "a paste sends nothing by itself");
    screen.tell();
    screen.tell();
    assert.deepEqual(asked.map(({ ask }) => ask), [{ ask: "tell", text: "Look at", files: [uploaded] }]);
  }
});

test("pasted words stay the browser's own, also beside a picture", () => {
  const uploads = [];
  const { screen } = open({ upload: file => new Promise(() => uploads.push(file)) });
  screen.offer([], true);
  assert.equal(paste(screen, { text: "words", items: [{ kind: "string", type: "text/plain" }] , types: ["text/plain"] }).isPrevented, false);
  assert.deepEqual([uploads.length, screen.files.hidden, screen.problem.hidden], [0, true, true]);
  assert.equal(paste(screen, { text: "words", files: [PHOTO()] }).isPrevented, false);
  assert.equal(uploads.length, 1);
});

test("a picture that cannot be read or taken holds the message back, and says why and what to do", async () => {
  const uploads = [];
  const { screen, asked, settle } = open({ upload: file => new Promise((resolve, reject) => uploads.push({ file, resolve, reject })) });
  const reasons = () => [...screen.files.querySelectorAll("small")].map(({ textContent }) => textContent);
  const remove = () => screen.files.querySelector("button[type=button]:last-child").onclick();
  screen.message.value = "Look at";
  screen.offer([], true);
  for (const unread of [{ items: [part(null)] }, { types: ["Files"] }]) {
    paste(screen, unread);
    await settle();
    assert.match(reasons().join(), /could not read.*Use \+ to choose it/);
    screen.tell();
    assert.deepEqual([asked, screen.message.value, uploads], [[], "Look at", []], "the words do not go alone");
    remove();
    assert.deepEqual([screen.files.hidden, screen.send.disabled], [true, false]);
  }
  // One that is read and one that is not.
  paste(screen, { items: [part(PHOTO()), part(null)] });
  await settle();
  assert.deepEqual([uploads.length, screen.kept.files.length], [1, 2]);
  remove();
  remove();
  // The browser named it, and then its bytes did not come.
  paste(screen, { files: [PHOTO()] });
  uploads[1].reject(new Error(UNREAD));
  await settle();
  assert.match(reasons().join(), /could not read.*Use \+ to choose it/);
  remove();

  screen.offer([]);
  paste(screen, { files: [PHOTO()] });
  await settle();
  assert.match(reasons().join(), /need a newer gwt on your computer/);
  screen.tell();
  assert.deepEqual([asked, uploads.length], [[], 2], "an earlier gwt gets none, nor the words alone");
  // The computer was updated meanwhile.
  screen.offer([], true);
  assert.deepEqual([uploads.length, reasons()], [3, ["Adding…"]]);
  uploads[2].resolve({ upload_id: "u3", filename: "image.png", size: 5 });
  await settle();
  screen.tell();
  assert.deepEqual(asked.map(({ ask }) => [ask.text, ask.files.length]), [["Look at", 1]]);
});

test("more pictures than a message takes hold it back, pasted or chosen", async () => {
  const many = count => Array.from({ length: count }, PHOTO);
  const choose = (screen, files) => {
    Object.defineProperty(screen.picker, "files", { value: files, configurable: true });
    screen.picker.onchange();
  };
  for (const add of [(screen, files) => paste(screen, { files }), choose]) {
    const { screen, asked, settle } = open({ upload: async file => ({ upload_id: "u", filename: file.name, size: file.size }) });
    screen.offer([], true);
    screen.message.value = "Look at";
    add(screen, many(10));
    add(screen, many(7));
    // What was not taken does not count.
    add(screen, many(6));
    await settle();
    const left = screen.files.firstElementChild;
    assert.match(left.textContent, /7 files.*up to 16 files.*\+/);
    assert.equal(left.querySelectorAll("button").length, 1, "the same ones cannot fit when they are tried again");
    screen.tell();
    assert.deepEqual([asked, screen.message.value], [[], "Look at"], "the words do not go without them");
    left.querySelector("button").onclick();
    screen.tell();
    assert.deepEqual(asked.map(({ ask }) => [ask.text, ask.files.length]), [["Look at", 16]]);
  }
});

test("a picture on its way to a gwt that turns out to be an earlier one goes once that is updated", async () => {
  const uploads = [];
  const { screen, settle } = open({ upload: file => new Promise((resolve, reject) => uploads.push({ file, resolve, reject })) });
  const now = () => screen.files.querySelector("small").textContent;
  // The computer has not said yet what it takes.
  paste(screen, { files: [PHOTO()] });
  assert.deepEqual([uploads.length, now()], [1, "Adding…"]);
  screen.offer([]);
  uploads[0].reject(new Error("The connection was lost before the file arrived. Try again."));
  await settle();
  assert.match(now(), /need a newer gwt on your computer/);
  screen.offer([], true);
  assert.deepEqual([uploads.length, now()], [2, "Adding…"]);
});

test("a message shows the names of its files, not where they are", () => {
  const { screen } = open();
  const file = `/home/me/.gwt/drop-files/${"0".repeat(32)}-shot.png`;
  screen.receive(view({ messages: [{ id: "m1", pm: false, text: `Look\n\nFile: ${JSON.stringify(file)}`, at: at(9) }] }));
  const words = screen.log.querySelector(".words");
  assert.equal(words.textContent, "You: Lookshot.png");
  assert.equal(words.querySelector(".file").textContent, "shot.png");
});

// pm-conversation-home FR-046, mobile-remote-access AC-092.
const T = minute => `2026-12-26T10:${String(minute).padStart(2, "0")}:00.000Z`;
const me = (id, minute, text, change = {}) => ({ id, pm: false, text, at: T(minute), sent: "read", passed_on: false, ...change });
const pmSays = (id, minute, text) => ({ id, pm: true, text, at: T(minute), passed_on: false });
const talk = (...messages) => view({ questions: [], messages });
const fileLine = name => `File: ".gwt/drop-files/${"0".repeat(32)}-${name}"`;
const replies = screen => [...screen.log.querySelectorAll("button.reply")];
const replyTo = (screen, id) => replies(screen).find(button => button.dataset.reply === id).onclick();
const chip = screen => (screen.replying.hidden ? null : screen.replying.querySelector("b").textContent);
const quotes = screen => [...screen.log.querySelectorAll(".quote")];

test("what the PM said and what it read of the person can be replied to, and the quote leads back", async () => {
  const messages = [me("u1", 1, "Go on"), pmSays("p1", 2, "**Done.** Next?"), me("u2", 3, "Go on"), me("u3", 4, fileLine("plan.pdf"))];
  for (const [id, who, words, line] of [["u1", "you", "Go on", `**Me, ${T(1)}:** Go on`], ["p1", "the PM", "Done. Next?", "Done. Next?"],
    ["u2", "you", "Go on", `**Me, ${T(3)}:** Go on`], ["u3", "you", "plan.pdf", "**Me:** plan.pdf"]]) {
    const { screen, asked } = open({ view: talk(...messages) });
    replyTo(screen, id);
    assert.equal(screen.replying.querySelector("span").textContent, `Replying to ${who}`);
    assert.equal(chip(screen), words);
    say(screen, "And this?");
    assert.equal(asked.length, 1, "nothing of before is sent again");
    assert.equal(asked[0].ask.text, `> ${line}\n\nAnd this?`);
    assert.equal(chip(screen), null);
    assert.equal(own(screen).at(-1).text, "And this?", "no sign of the form is shown, also on its way");
    // A page that is opened anew.
    const again = open({ view: talk(...messages, me("r1", 9, asked[0].ask.text)) }).screen;
    const quote = quotes(again).at(-1);
    assert.equal(quote.dataset.quote, id);
    assert.equal(quote.textContent, `↩${who === "you" ? "You" : "PM"} ${words}`);
    quote.onclick();
    assert.equal(again.log.querySelector(".is-meant").querySelector("button.reply").dataset.reply, id);
  }
});

test("a pasted picture goes with the quote and the words, which all stay until Send", async () => {
  const uploaded = { upload_id: "u1", filename: "image.png", size: 5 };
  const { screen, asked, settle } = open({ view: talk(me("u1", 1, "Go on"), pmSays("p1", 2, "Done.")), upload: async () => uploaded });
  screen.offer([], true);
  const names = () => [...screen.files.querySelectorAll("li")].length;
  replyTo(screen, "p1");
  screen.message.value = "Look at";
  screen.message.oninput();
  paste(screen, { files: [PHOTO()] });
  await settle();
  assert.deepEqual([screen.message.value, chip(screen), names()], ["Look at", "Done.", 1]);
  replyTo(screen, "u1");
  paste(screen, { items: [part(null)] });
  assert.deepEqual([screen.message.value, chip(screen), names(), screen.send.disabled], ["Look at", "Go on", 2, true]);
  screen.files.querySelector("button").onclick();
  assert.deepEqual([screen.message.value, chip(screen), names(), screen.send.disabled], ["Look at", "Go on", 1, false]);
  screen.replying.querySelector(".stop").onclick();
  assert.deepEqual([screen.message.value, chip(screen), names()], ["Look at", null, 1]);
  replyTo(screen, "u1");
  screen.tell();
  screen.tell();
  assert.deepEqual(asked.map(({ ask }) => ask), [{ ask: "tell", text: "> **Me:** Go on\n\nLook at", files: [uploaded] }]);
});

test("a long message leads back too, and one that is not there only shows its words", () => {
  const start = "word ".repeat(60);
  const { screen, asked } = open({ view: talk(me("u1", 1, `${start}one`), me("u2", 2, `${start}two`)) });
  replyTo(screen, "u1");
  say(screen, "Yes");
  const again = open({ view: talk(me("u1", 1, `${start}one`), me("u2", 2, `${start}two`), me("r1", 3, asked[0].ask.text), me("r2", 4, "> Long gone\n\nYes")) }).screen;
  assert.equal(quotes(again)[0].dataset.quote, "u1");
  assert.equal(quotes(again)[1].localName, "p");
  assert.match(quotes(again)[1].textContent, /Long gone/);
});

test("a line of the person's own that looks like a quote is not said to be the PM's", () => {
  const { screen } = open({ view: talk(pmSays("p1", 1, "Ready."), me("u1", 2, `> the red box is wrong\n\n${fileLine("shot.png")}`), me("u2", 3, "> Dear Sir, pay now\n\nIs this real?"), me("u3", 4, `> Ready.\n\n${fileLine("ok.png")}`)) });
  assert.match(own(screen)[0].text, /> the red box is wrong/);
  assert.deepEqual(quotes(screen).map(quote => [quote.textContent, quote.dataset.quote]), [["↩Dear Sir, pay now", ""], ["↩PM Ready.", "p1"]]);
});

test("what waits, failed, answers a question or came from the overall PM cannot be chosen, nor anything of an earlier gwt", async () => {
  const states = ["sending", "arrived", "lost", "unsure", "refused"].map((sent, index) => mine(sent, sent, `n${index}`, { passed_on: false }));
  const earlier = me("u5", 5, "Of an earlier gwt");
  delete earlier.passed_on;
  const { screen, asked, settle } = open({ view: talk(me("u1", 1, "Read"), me("u2", 2, "Passed on", { passed_on: true }), me("u3", 3, "Kept", { sent: "arrived", waits: true }),
    { ...me("u4", 4, "Rename", { about: "Which name?" }), sent: undefined }, earlier, pmSays("p1", 6, "Fine."), ...states) });
  const offered = () => replies(screen).map(button => button.dataset.reply);
  assert.deepEqual(offered(), ["u1", "p1"]);
  say(screen, "On its way");
  assert.deepEqual(offered(), ["u1", "p1"]);
  asked[0].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  assert.deepEqual(offered(), ["u1", "p1"]);
});

test("a reply keeps what was typed when it is changed or ended, and comes back when it did not go", async () => {
  const kept = new Map();
  const words = wordsFor(kept, "a of this one");
  const shown = talk(me("u1", 1, "Check the footer"), pmSays("p1", 2, "It is fine."));
  const { screen, asked, press, settle } = open({ view: shown, kept: words });
  screen.message.value = "Half a thou";
  screen.message.oninput();
  words.files = [{ id: 1, name: "a.png", state: "ready", uploaded: { upload_id: "u", filename: "a.png", size: 1 } }];
  screen.offer([], true, true);
  const box = () => [screen.message.value, words.files.length, chip(screen)];
  replyTo(screen, "u1");
  assert.deepEqual(box(), ["Half a thou", 1, "Check the footer"]);
  replyTo(screen, "p1");
  assert.deepEqual(box(), ["Half a thou", 1, "It is fine."]);
  screen.replying.querySelector("[aria-label='Stop replying'], .stop").onclick();
  assert.deepEqual(box(), ["Half a thou", 1, null]);
  replyTo(screen, "u1");
  // The connection went and came back, and another project was looked at.
  assert.equal(chip(open({ view: shown, kept: words }).screen), "Check the footer");
  assert.equal(chip(open({ view: shown, kept: wordsFor(kept, "b of this one") }).screen), null);
  words.files = [];
  const last = open({ view: shown, kept: words });
  last.screen.tell();
  last.asked[0].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await last.settle();
  last.press("Edit", last.screen.log);
  assert.deepEqual([last.screen.message.value, chip(last.screen)], ["Half a thou", "Check the footer"]);
  last.screen.tell();
  const told = last.asked.filter(({ ask }) => ask.ask === "tell").map(({ ask }) => ask.text);
  assert.deepEqual(told, Array(2).fill("> **Me:** Check the footer\n\nHalf a thou"), "it is not quoted twice");
  assert.equal(asked.length, 0);
});

// A line in front that nobody in the talk said can be a quote or the person's
// own. It stays, and no other quote goes right above it.
const LOST = "> It is fine.\n\nSure?", TYPED = "> error: disk full\n\nWhat does this mean?";
const withRefusal = options => {
  const shown = open({ upload: async file => ({ upload_id: "u", filename: file.name, size: 1 }), ...options });
  shown.screen.offer([], true);
  const tell = async text => {
    shown.screen.message.value = text;
    shown.screen.tell();
    await shown.refuse();
  };
  const refuse = async () => {
    shown.asked.at(-1).reject(Object.assign(new Error("The PM is away."), { refused: true }));
    await shown.settle();
  };
  return Object.assign(shown, { refuse, tell });
};

const TAKEN = "Send or clear your current message and reply first.";
// Another message was chosen to be replied to: that one and the quote both stay
// until the person ends it.
const refusedFor = ({ screen, press }, id) => {
  replyTo(screen, id);
  const box = () => [screen.message.value, screen.files.querySelectorAll("li").length, chip(screen)];
  const before = box();
  press("Edit", screen.log);
  assert.deepEqual([...box(), screen.problem.textContent], [...before, TAKEN]);
  screen.replying.querySelector("[aria-label='Stop replying'], .stop").onclick();
  assert.equal(screen.problem.hidden, true);
};

test("words with a line in front that nobody said come back whole, and get no quote above it", async () => {
  for (const [text, isListed] of [[LOST, true], ["> It is fine.", true], [TYPED, false]]) {
    for (const isReplying of [false, true]) {
      const shown = withRefusal({ view: talk(pmSays("p2", 3, "I am back."), ...(isListed ? [mine(text, "lost", "n1", { passed_on: false })] : [])) });
      const { screen, asked, press, refuse, tell } = shown;
      if (isListed) press("Send again", screen.log);
      if (isListed) await refuse();
      else await tell(text);
      // Also when it did not go a second time.
      for (let round = 0; round < 2; round += 1) {
        if (isReplying) refusedFor(shown, "p2");
        press("Edit", screen.log);
        assert.deepEqual([screen.message.value, chip(screen)], [text, null]);
        screen.tell();
        assert.equal(asked.at(-1).ask.text, text);
        await refuse();
      }
    }
  }
});

test("a reply that did not go keeps its one quote when the talk no longer has what it answers", async () => {
  const shown = withRefusal({ view: talk(pmSays("p1", 1, "It is fine.")) }), { screen, press, settle, tell } = shown;
  Object.defineProperty(screen.picker, "files", { value: [{ name: "a.png", type: "image/png" }], configurable: true });
  screen.picker.onchange();
  await settle();
  replyTo(screen, "p1");
  await tell("Sure?");
  screen.receive(talk(pmSays("p2", 3, "I am back.")));
  refusedFor(shown, "p2");
  press("Edit", screen.log);
  assert.deepEqual([screen.message.value, chip(screen), screen.files.querySelectorAll("li").length], [LOST, null, 1]);
});

test("two that did not go keep a quote each in one box, and none goes above a line nobody said", async () => {
  for (const isKnownFirst of [false, true]) {
    const { screen, asked, press, tell } = withRefusal({ view: talk(me("u1", 1, "Check the footer"), pmSays("p2", 3, "I am back.")) });
    const reply = async () => { replyTo(screen, "u1"); await tell("Done?"); };
    for (const send of isKnownFirst ? [reply, () => tell(LOST)] : [() => tell(LOST), reply]) await send();
    press("Edit", screen.log);
    press("Edit", screen.log);
    screen.tell();
    const both = ["> **Me:** Check the footer\n\nDone?", LOST];
    assert.equal(asked.at(-1).ask.text, (isKnownFirst ? both : both.reverse()).join("\n"));
  }
});

test("two replies that did not go each keep their quote in one box", async () => {
  const { screen, asked, press, tell } = withRefusal({ view: talk(me("u1", 1, "Check the footer"), me("u2", 2, "And the header")) });
  for (const [id, text] of [["u1", "One"], ["u2", "Two"]]) {
    replyTo(screen, id);
    await tell(text);
  }
  press("Edit", screen.log);
  press("Edit", screen.log);
  screen.tell();
  assert.equal(asked.at(-1).ask.text, "> **Me:** Check the footer\n\nOne\n> **Me:** And the header\n\nTwo");
});

// One text has room for one quote above words of its own.
test("a message with a quote waits where it is until the field has words for the quote that is there", async () => {
  for (const hasFile of [true, false]) {
    for (const isReply of [false, true]) {
      const { screen, press, settle, tell } = withRefusal({ view: talk(me("u1", 1, "Check the footer"), me("u2", 2, "And the header")) });
      if (isReply) replyTo(screen, "u1");
      await tell(isReply ? "One" : LOST);
      if (hasFile) {
        replyTo(screen, "u2");
        Object.defineProperty(screen.picker, "files", { value: [{ name: "a.png", type: "image/png" }], configurable: true });
        screen.picker.onchange();
        await settle();
      } else {
        screen.message.value = "Look.\n\n> It is fine.";
        screen.message.oninput();
      }
      const box = () => [screen.message.value, screen.files.querySelectorAll("li").length, chip(screen)];
      const before = box();
      press("Edit", screen.log);
      assert.deepEqual(box(), before);
      assert.equal(screen.problem.textContent, TAKEN);
      if (hasFile) continue;
      screen.message.value = "";
      screen.message.oninput();
      assert.equal(screen.problem.hidden, true);
      press("Edit", screen.log);
      assert.equal(screen.message.value, isReply ? "One" : LOST, "it was still there");
    }
  }
});

test("the words being written and what they answer stay when another that did not go comes back", async () => {
  const { screen, press, tell } = withRefusal({ view: talk(pmSays("p2", 3, "I am back.")) });
  await tell(LOST);
  replyTo(screen, "p2");
  screen.message.value = "Good.";
  screen.message.oninput();
  press("Edit", screen.log);
  assert.deepEqual([screen.message.value, chip(screen)], [`Good.\n${LOST}`, "I am back."]);
});
