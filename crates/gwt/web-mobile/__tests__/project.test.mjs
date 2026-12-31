import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { Asks, ProjectScreen, keptWords, pmNote, timeLabel, wordsFor } from "../project.js";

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
  screen.receive(options.view ?? view());
  const press = (label, inside = screen.node) =>
    [...inside.querySelectorAll("button")].find(button => button.textContent.startsWith(label)).onclick();
  const settle = () => new Promise(resolve => setImmediate(resolve));
  return { screen, asked, press, settle };
}

test("the name and icon that the PM got on the computer stand over the talk, with its role", () => {
  const { screen } = open();
  const whom = () => document.querySelector(".pm-who");
  screen.receive(view());
  assert.equal(whom().hidden, true, "an earlier gwt sends none");
  screen.receive(view({ pm_look: { name: "" } }));
  assert.equal(whom().hidden, true);
  screen.receive(view({ pm_look: { name: "Test Pilot", drawing: "fox" } }));
  assert.equal(whom().hidden, false);
  assert.equal(whom().textContent, "🦊Test PilotPM");
  assert.equal(document.querySelector("textarea").placeholder, "Message Test Pilot");
  assert.equal(document.querySelector(".said:not(.mine) .who").textContent, "Test Pilot, PM: ");
  // A picture that cannot be drawn leaves the letter.
  screen.receive(view({ pm_look: { name: "Test Pilot", picture: "AAAA" } }));
  assert.equal(whom().querySelector(".pm-face").textContent, "T");
  screen.receive(view({ pm_look: { name: "" } }));
  assert.equal(whom().hidden, true);
  assert.equal(document.querySelector("textarea").placeholder, "Message the PM");
});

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

test("a message stays until the computer took it, and is never sent twice by itself", async () => {
  const { screen, asked, settle } = open();
  screen.message.value = "Go on";
  screen.tell();
  screen.tell();
  assert.deepEqual(asked.map(({ ask }) => ask), [{ ask: "tell", text: "Go on" }]);
  asked[0].reject(new Error("closed"));
  await settle();
  assert.equal(screen.message.value, "Go on");
  assert.match(screen.problem.textContent, /Check before you send it again/);
  assert.equal(asked.length, 1);
  screen.tell();
  asked[1].resolve();
  await settle();
  assert.equal(screen.message.value, "");
  assert.equal(screen.problem.hidden, true);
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

test("what makes gwt act is answered on the computer", () => {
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
  assert.deepEqual([...said.querySelectorAll("code, b")].map(node => node.textContent), ["gwt <b>", "the shell"]);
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
  const said = [...screen.log.children].at(-1);
  assert.match(said.textContent, /Look at the footer/);
  assert.match(said.querySelector("time").textContent, / · The PM reads this when it is back$/);
  assert.doesNotMatch(screen.log.children[0].textContent, /when it is back/);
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
  asked[0].reject(Object.assign(new Error("The PM is away."), { refused: true }));
  await settle();
  assert.deepEqual([names(), screen.problem.textContent, uploads.length], [["a.png Adding…"], "The PM is away.", 3]);
  uploads[2].reject(new Error("lost"));
  await settle();
  assert.deepEqual(names(), ["a.png This file could not be added."]);
  press("Try again", screen.files);
  uploads[3].resolve({ ...uploaded, upload_id: "u2" });
  await settle();
  screen.tell();
  assert.equal(asked[1].ask.files[0].upload_id, "u2");
  asked[1].resolve();
  await settle();
  assert.deepEqual([names(), screen.files.hidden], [[], true]);
});

test("a message shows the names of its files, not where they are", () => {
  const { screen } = open();
  const file = `/home/me/.gwt/drop-files/${"0".repeat(32)}-shot.png`;
  screen.receive(view({ messages: [{ id: "m1", pm: false, text: `Look\n\nFile: ${JSON.stringify(file)}`, at: at(9) }] }));
  const words = screen.log.querySelector(".words");
  assert.equal(words.textContent, "You: Lookshot.png");
  assert.equal(words.querySelector(".file").textContent, "shot.png");
});
