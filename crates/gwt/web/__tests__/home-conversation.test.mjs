/* Issue #7639 (SPEC #7007 T-021) — Home, the conversation with the Project
 * Manager, on the page at `/`.
 *
 * AC-1: Home is the PM conversation and shows no project work status or count.
 * AC-2: a decision is answered from the PM's message and the answer goes to
 *       the project it belongs to.
 * AC-3: the path stays whole with no project and with twenty.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { mountHubApp } from "../hub-app.js";
import { HOME_HISTORY_LIMIT, conversationHistory } from "../home-conversation.js";
import { clockOf, dateAndClock } from "../time-format.js";
import { timeLabel } from "../../web-mobile/project.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const alpha = { id: "tab-a", project_key: "0123456789abcdef", title: "Alpha", kind: "git" };
const beta = { id: "tab-b", project_key: "fedcba9876543210", title: "Beta", kind: "git" };

const minutesAgo = minutes => new Date(Date.now() - minutes * 60_000).toISOString();

// One item of a project's gwtd decision queue (Issue #7742).
const decision = (id, minutes, question, options) => ({
  id, issue: 7742, kind: "product", target: id, question, materials: `${question} is waiting on you.`,
  impact: "Only this project is affected.", options, recommendation: options[0],
  reason: "Nothing else changes by waiting.", status: "open", created_at: minutesAgo(minutes), deferred_seq: null,
});
const project = (source, decisions, extra = {}) => ({
  project_key: source.project_key, title: source.title, pm_available: true,
  waiting_count: decisions.length, decisions, ...extra,
});
// The queue of a project as it stands after an operation.
const queue = items => ({ waiting_count: items.length, items });

// React commits a click's state change on a later task in this DOM.
const settle = async () => {
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
};
const click = async node => {
  node.click();
  await settle();
};

function fixture(search = "") {
  const { document, window } = parseHTML(indexHtml);
  globalThis.document = document;
  globalThis.window = window;
  const sockets = [];
  class FakeSocket {
    static OPEN = 1;
    constructor(url) {
      this.url = url;
      this.readyState = 0;
      this.handlers = {};
      this.sent = [];
      sockets.push(this);
    }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    send(raw) { this.sent.push(JSON.parse(raw)); }
    open() { this.readyState = 1; this.handlers.open(); }
    close() { this.readyState = 3; }
    deliver(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const timers = [];
  const win = Object.assign(window, {
    location: { href: `http://127.0.0.1:4545/${search}`, pathname: "/" },
    WebSocket: FakeSocket,
    setTimeout: callback => { timers.push(callback); return timers.length; },
    clearTimeout() {},
    setInterval: () => 1,
    clearInterval() {},
  });
  const app = mountHubApp({ window: win, document });
  const socket = sockets[0];
  socket.open();
  const reads = () => socket.sent.filter(message => message.kind === "load_home_conversation");
  const sends = () => socket.sent.filter(message => message.kind === "home_pm_send");
  const answers = () => socket.sent.filter(message => message.kind === "home_answer_decision");
  const defers = () => socket.sent.filter(message => message.kind === "home_defer_decision");
  // Deliver the catalog, then answer the decisions read it triggers.
  const load = (projects, conversation, recent = []) => {
    socket.deliver({ kind: "hub_state", hub: { app_version: "9.9.9", projects, recent_projects: recent } });
    socket.deliver({ kind: "home_conversation", request_id: reads().at(-1).request_id, projects: conversation });
  };
  const home = () => document.querySelector("[data-home]");
  const topics = () => [...home().querySelectorAll(".gwt-home__timeline > [data-home-topic]")];
  return { app, document, socket, sockets, timers, reads, sends, answers, defers, load, home, topics };
}

const dNew = decision("d-new", 26, "Save and push the unsaved changes?", ["Save and push", "Leave them"]);
const dOld = decision("d-old", 60, "Approve the plan for the refresh?", ["Approve and start", "Ask for changes"]);
const dMid = decision("d-mid", 48, "Fix the mapping and continue the import?", ["Fix and continue", "Stop the import"]);
const twoProjects = [project(alpha, [dNew, dOld]), project(beta, [dMid])];

// SPEC pm-conversation-home FR-068.
test("rounds of the PM that found nothing stand as one line, and what it really said stays in view", async () => {
  const { document, load } = fixture();
  const at = minute => `2026-11-28T06:${String(minute).padStart(2, "0")}:00.000Z`;
  const pm = (id, minute, text) => ({ id, role: "assistant", text, timestamp: at(minute) });
  const messages = [pm("a", 1, "Issue 7 is merged."), pm("b", 11, "No material change."), pm("c", 21, "Noted."), pm("d", 31, "\u5909\u308f\u308a\u306a\u3057\u3002"),
    pm("e", 41, "No change, but issue 9 failed."), pm("f", 51, "No change."),
    { id: "q", role: "user", text: "Anything new?", timestamp: at(52) }, pm("g", 53, "Nothing new."), pm("h", 54, "No changes.")];
  load([alpha], [project(alpha, [], { conversation: { availability: "ready", messages } })]);
  await settle();
  const folded = () => document.querySelectorAll("[data-home-nothing-new]");
  assert.equal(folded().length, 1, "one alone, and the answer to a question, are not folded");
  assert.match(folded()[0].querySelector("summary").textContent, /^Checked 3 times, nothing newAlpha PM/);
  assert.equal(folded()[0].hasAttribute("open"), false);
  assert.deepEqual([...folded()[0].querySelectorAll(".gwt-home__words")].map(node => node.textContent), ["No material change.", "Noted.", "\u5909\u308f\u308a\u306a\u3057\u3002"]);
  const shown = [...document.querySelectorAll(".gwt-home__timeline > .gwt-home__msg .gwt-home__words")].map(node => node.textContent).slice(1);
  assert.deepEqual(shown, ["Issue 7 is merged.", "No change, but issue 9 failed.", "No change.", "Anything new?", "Nothing new.", "No changes."]);
});

test("the short answer of a PM to what the person wrote is not folded, also behind another project's rounds", async () => {
  const { document, load } = fixture();
  const at = minute => `2026-11-28T06:${String(minute).padStart(2, "0")}:00.000Z`;
  const pm = (id, minute, text) => ({ id, role: "assistant", text, timestamp: at(minute) });
  load([alpha, beta], [
    project(alpha, [], { conversation: { availability: "ready", messages: [{ id: "q", role: "user", text: "Any new?", timestamp: at(1) }, pm("a1", 3, "I look now."), pm("a2", 5, "Nothing new."), pm("a3", 7, "No change.")] } }),
    project(beta, [], { conversation: { availability: "ready", messages: [pm("b1", 2, "No change."), pm("b2", 6, "No change."), pm("b3", 8, "Noted.")] } }),
  ]);
  await settle();
  const folds = [...document.querySelectorAll("[data-home-nothing-new]")];
  assert.deepEqual(folds.map(node => node.querySelector("summary").textContent.replace(/PM(?!,).*$/, "PM")), ["Checked 3 times, nothing newBeta PM, Alpha PM"]);
  const shown = [...document.querySelectorAll(".gwt-home__timeline > .gwt-home__msg .gwt-home__words")].map(node => node.textContent).slice(1);
  assert.deepEqual(shown, ["Any new?", "No change.", "I look now.", "Nothing new."]);
});

// SPEC pm-conversation-home FR-062 (AC-063), Issue #9954.
const timesOf = root => [...root.querySelectorAll(".gwt-home__msg:not([data-home-greeting])")].map(node => ({
  words: node.querySelector(".gwt-home__words")?.textContent, name: node.querySelector(".gwt-home__meta-name")?.textContent ?? null,
  at: node.querySelector("time")?.textContent ?? null, outside: !node.querySelector(".gwt-home__words time"),
}));
test("every message of both sides says by the clock when it was said, and only the first of a run its name", async () => {
  const { document, load } = fixture();
  const night = new Date();
  night.setHours(0, 1, 0, 0);
  const today = night.toISOString(), before = minutes => new Date(night - minutes * 60_000).toISOString();
  const messages = [
    { id: "m1", role: "user", text: "First", timestamp: before(5) }, { id: "m2", role: "user", text: "Second", timestamp: before(4) },
    { id: "m3", role: "assistant", text: "Third", timestamp: before(3) }, { id: "m4", role: "assistant", text: "Fourth", timestamp: today },
    { id: "m5", role: "assistant", text: "Fifth" },
  ];
  const conversation = [project(alpha, [], { conversation: { availability: "ready", messages } })];
  const expected = [
    { words: "First", name: "You", at: dateAndClock(before(5)) }, { words: "Second", name: null, at: dateAndClock(before(4)) },
    { words: "Third", name: "Alpha PM", at: dateAndClock(before(3)) }, { words: "Fourth", name: null, at: clockOf(today) },
  ].map(line => ({ ...line, outside: true }));
  load([alpha], conversation);
  await settle();
  const shown = () => timesOf(document);
  assert.deepEqual(shown().filter(({ words }) => words !== "Fifth"), expected);
  assert.equal(shown().find(({ words }) => words === "Fifth").at, null, "a time that is not known is not made up");
  load([alpha], conversation);
  await settle();
  assert.deepEqual(shown().filter(({ words }) => words !== "Fifth"), expected, "the same after the history was read again");

  // The phone writes the same moment in its own way: "12:01 AM", or the day.
  const minute = label => new Date(`2026-01-01 ${label.replace(/\s/g, " ")}`).getTime();
  assert.equal(minute(timeLabel(today)), minute(shown().find(({ words }) => words === "Fourth").at));
  assert.ok(shown().find(({ words }) => words === "First").at.startsWith(`${timeLabel(before(5))}, `));
});

test("a PM message without a time does not borrow the one of the message it answers", async () => {
  const { app, document, load, sends, socket } = fixture();
  load([alpha], [project(alpha, [])]);
  app.home.actions.submit("Any news?", alpha.project_key);
  socket.deliver({ kind: "pane_send_result", request_id: sends()[0].request_id, ok: true });
  const messages = [{ id: "q", role: "user", text: "Any news?" }, { id: "a", role: "assistant", text: "Two tasks are merged." }];
  load([alpha], [project(alpha, [], { names: { q: sends()[0].name }, conversation: { availability: "ready", messages } })]);
  await settle();
  const [mine, reply] = timesOf(document);
  assert.deepEqual([mine.words, Boolean(mine.at)], ["Any news?", true], "when it was sent from here is known");
  assert.deepEqual([reply.words, reply.at], ["Two tasks are merged.", null]);
});

test("a question and its answer say by the clock when they were", async () => {
  const { home, load, answers, socket, topics } = fixture();
  load([alpha], [project(alpha, [dNew])]);
  const meta = topics()[0].querySelector(".gwt-home__meta");
  assert.match(meta.textContent, /asked 26 minutes ago/);
  assert.match(meta.querySelector("time").textContent, /^(\w+ \d+, (\d{4}, )?)?\d\d:\d\d$/);
  await click(topics()[0].querySelector('[data-home-option="0"]'));
  socket.deliver({ kind: "decision_result", id: alpha.project_key, request_id: answers()[0].request_id, decision_id: "d-new", action: "answer", ok: true, error: null, decisions: queue([]) });
  await settle();
  assert.match(home().querySelector("[data-home-answered] time").textContent, /^\d\d:\d\d$/);
});

// SPEC decision-queue FR-031 (AC-020).
test("a question in the conversation says what speaks against it and what is unknown, in sentences", () => {
  const { load, topics } = fixture();
  load([alpha], [project(alpha, [{ ...dNew, against: "It takes a day longer.", unknowns: "Who else uses it." }, dOld])]);
  const [older, newer] = topics();
  assert.match(newer.textContent, /Speaks against it: It takes a day longer\..*Still unknown: Who else uses it\..*Only this project is affected\./s);
  assert.doesNotMatch(older.textContent, /Speaks against it|Still unknown/);
});

// SPEC decision-queue FR-031 (AC-025).
test("a question without a recommendation says what the answer means before its options", () => {
  const { load, topics } = fixture();
  load([alpha], [project(alpha, [{ ...dNew, recommendation: null, reason: "That uses your plan." }])]);
  const text = topics()[0].textContent;
  assert.doesNotMatch(text, /I recommend/);
  assert.ok(text.includes("That uses your plan."), text);
  assert.ok(text.indexOf("That uses your plan.") < text.indexOf(dNew.options[1]), text);
});

test("AC-1: Home is the conversation with the PM and carries no project status or count", () => {
  const { document, home, load, topics } = fixture();
  load([alpha, beta], twoProjects);
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "home");
  assert.equal(home().getAttribute("aria-label"), "Conversation with the Project Manager");
  assert.equal(home().querySelector(".gwt-home__name").textContent, "Project Manager");
  assert.equal(home().querySelector('[role="log"]').getAttribute("aria-label"), "Conversation with the Project Manager");
  // Oldest at the top, newest at the bottom (design item 230).
  assert.deepEqual(topics().map(topic => topic.dataset.homeTopic), [
    `${alpha.project_key}:d-old`, `${beta.project_key}:d-mid`, `${alpha.project_key}:d-new`,
  ]);
  // A decision reads as a PM message: prose, with the project named in its meta line.
  const first = topics()[0];
  assert.match(first.querySelector(".gwt-home__meta").textContent, /^Alpha PM.*Needs you/);
  assert.equal(first.querySelector(".gwt-home__question").textContent, "Approve the plan for the refresh?", "the question stands out");
  assert.match(first.textContent, /I recommend: Approve and start\. Nothing else changes by waiting\./);
  assert.match(first.textContent, /Only this project is affected\./);
  assert.equal(first.querySelector("dl, table, h2, h3"), null, "no card structure inside a message");
  // The header's Needs you entry counts the same decisions Home shows.
  assert.equal(home().querySelector("[data-home-waitjump]").textContent, "3 decisions need you");
  assert.equal(document.querySelector('[data-destination="tab-projects"] .app-head__count').textContent, "3");
  // No project list, link, execution status or owner health is part of Home.
  for (const selector of ["a[href^='/p/']", "[data-hub-list]", "[data-project-execution]", "[data-project-health]", "[data-close-project]"]) {
    assert.equal(home().querySelector(selector), null, `${selector} must not appear on Home`);
  }
  assert.doesNotMatch(home().textContent, /\b(working|running|open projects?|issues?|themes?)\b/i);
});

test("Issue #8702 Home groups decisions across projects without marking ordinary PM messages", () => {
  const conversation = { availability: "ready", messages: [{ id: "hello", role: "assistant", text: "Hello" }] };
  const projects = [project(alpha, [dOld], { conversation }), project(beta, [dMid])];
  const main = fixture();
  main.load([alpha, beta], projects);
  const link = main.home().querySelector("[data-home-all-decisions]");
  assert.equal(link?.getAttribute("href"), "/?view=decisions");
  const messages = main.home().querySelectorAll(".gwt-home__timeline > article:not([data-home-greeting])");
  assert.equal(messages.length, 3);
  assert.match(messages[0].textContent, /Hello/);
  assert.equal(messages[0].hasAttribute("data-decision-waiting"), false);
  assert.deepEqual(main.topics().filter(node => node.hasAttribute("data-decision-waiting"))
    .map(node => node.dataset.homeTopic), [`${alpha.project_key}:d-old`, `${beta.project_key}:d-mid`]);
  const grouped = fixture("?view=decisions");
  grouped.load([alpha, beta], projects);
  assert.equal(grouped.home().querySelectorAll("[data-home-all-decisions]").length, 0);
  assert.doesNotMatch(grouped.home().textContent, /Hello/);
  const cards = [...grouped.home().querySelectorAll("[data-home-topic]")];
  assert.deepEqual(cards.map(node => node.dataset.homeTopic), [`${alpha.project_key}:d-old`, `${beta.project_key}:d-mid`]);
  assert.deepEqual(cards.map(node => node.querySelector(".need-head small").textContent),
    ["Decision · Alpha · #7742", "Decision · Beta · #7742"], "each question names its project");
  assert.equal(grouped.home().querySelector("[data-need-ask]"), null, "a project's PM is asked on its own page");
});

test("AC-2: an option in the PM's message answers the decision of its own project", async () => {
  const { document, home, load, sends, answers, socket, topics } = fixture();
  load([alpha, beta], twoProjects);
  const betaTopic = topics()[1];
  await click(betaTopic.querySelector('[data-home-option="0"]'));
  // Issue #7742: the answer is a queue operation of that project, not a
  // message typed into a PM pane, so it does not need a running PM.
  assert.deepEqual(sends(), []);
  assert.deepEqual(answers(), [{
    kind: "home_answer_decision", project_key: beta.project_key, decision_id: "d-mid",
    answer: "1. Fix and continue", request_id: answers()[0].request_id,
  }]);
  assert.equal(topics()[1].querySelector('[role="status"]').textContent, "Sending…");
  assert.equal(topics()[0].querySelector('[data-home-option="0"]').disabled, true, "one answer is in flight at a time");
  assert.equal(home().querySelector("[data-home-answered]"), null, "an unconfirmed answer settles nothing");

  socket.deliver({ kind: "decision_result", id: beta.project_key, request_id: answers()[0].request_id,
    decision_id: "d-mid", action: "answer", ok: true, error: null, decisions: queue([]) });
  await settle();
  // The question stays where it was asked, with its answer (FR-059).
  assert.deepEqual(topics().map(topic => topic.dataset.homeTopic), [`${alpha.project_key}:d-old`, `${alpha.project_key}:d-new`]);
  const answered = home().querySelector("[data-home-answered]");
  assert.equal(answered.previousElementSibling, topics()[0]);
  assert.match(answered.textContent, /Fix the mapping and continue the import\?.*Answered: Fix and continue.*Take back the answer/);
  assert.equal(home().querySelector("[data-home-waitjump]").textContent, "2 decisions need you");
  assert.equal(document.querySelector('[data-destination="tab-projects"] .app-head__count').textContent, "2");
});

test("AC-2: a refused answer keeps the decision open and says why", async () => {
  const { home, load, answers, socket, topics } = fixture();
  load([alpha], [twoProjects[0]]);
  await click(topics()[0].querySelector('[data-home-option="1"]'));
  socket.deliver({ kind: "decision_result", id: alpha.project_key, request_id: answers()[0].request_id,
    decision_id: "d-old", action: "answer", ok: false, error: "decision d-old is no longer open (answered)" });
  await settle();
  assert.equal(topics().length, 2);
  const error = topics()[0].querySelector('[role="alert"]').textContent;
  assert.match(error, /no longer open.*not recorded.*Check/);
  assert.doesNotMatch(error, /d-old|answered/);
  assert.equal(topics()[0].querySelector('[data-home-option="1"]').disabled, false);
  assert.equal(home().querySelector("[data-home-answered]"), null);
});

test("a rejected answer remains visible when the decision leaves the refreshed queue", async () => {
  const { load, topics, answers, socket, home } = fixture();
  load([alpha], [twoProjects[0]]);
  await click(topics()[0].querySelector('[data-home-option="1"]'));
  socket.deliver({ kind: "decision_result", id: alpha.project_key, request_id: answers()[0].request_id,
    decision_id: "d-old", action: "answer", ok: false, error: "decision d-old is no longer open", decisions: queue([]) });
  await settle();
  assert.match(home().querySelector('[role="alert"]')?.textContent || "", /no longer open.*not recorded.*Check/);
});

test("an unconfirmed answer is released after its bounded wait", async () => {
  const { load, timers, topics } = fixture();
  load([alpha], [twoProjects[0]]);
  await click(topics()[0].querySelector('[data-home-option="0"]'));
  timers.at(-1)();
  await settle();
  assert.match(topics()[0].querySelector('[role="alert"]').textContent, /Delivery was not confirmed.*may have.*Check/);
  assert.equal(topics().length, 2);
});

test("with no project open, Home says what a message needs", async () => {
  const { home, load } = fixture();
  load([], []);
  const status = () => home().querySelector(".gwt-home__composer-status").textContent;
  const write = async value => { handlers(home().querySelector(".gwt-home__draft")).onChange({ target: { value } }); await settle(); };
  assert.equal(status(), "");
  await write("Please check the cart");
  assert.match(status(), /^Open a project first\./);
  assert.equal(home().querySelector("[data-home-send]").disabled, true);
  await write("");
  assert.equal(status(), "");
});

test("a PM timeout leaves delivery uncertain rather than claiming the message was not sent", async () => {
  const { app, home, load, timers } = fixture();
  load([alpha], [twoProjects[0]]);
  app.home.actions.submit("Please check", alpha.project_key);
  timers.at(-1)();
  await settle();
  const status = home().querySelector('[data-home-sent] [role="alert"]').textContent;
  assert.match(status, /^Not confirmed\./);
  assert.doesNotMatch(status, /Not sent/);
});

test("Home keeps failed deferrals and PM sends actionable without exposing diagnostics", async () => {
  const { app, home, load, sends, defers, socket, topics } = fixture();
  load([alpha], [twoProjects[0]]);
  await click(topics()[0].querySelector("[data-home-defer]"));
  socket.deliver({ kind: "decision_result", id: alpha.project_key, request_id: defers()[0].request_id,
    decision_id: "d-old", action: "defer", ok: false, error: "TypeError: d-old" });
  await settle();
  const error = topics()[0].querySelector('[role="alert"]').textContent;
  assert.match(error, /not deferred.*order.*Check/);
  assert.doesNotMatch(error, /TypeError|d-old/);
  app.home.actions.submit("Please check", alpha.project_key);
  socket.deliver({ kind: "pane_send_result", ok: false, error: "TypeError: pane_id", request_id: sends()[0].request_id });
  await settle();
  const status = home().querySelector('[data-home-sent] [role="alert"]').textContent;
  assert.match(status, /Not sent.*Project Manager/);
  assert.doesNotMatch(status, /TypeError|pane_id/);
});

test("AC-4: Decide later moves the decision to the queue's tail and keeps it counted", async () => {
  const { document, home, load, sends, answers, defers, socket, topics } = fixture();
  load([alpha], [twoProjects[0]]);
  await click(topics()[0].querySelector("[data-home-defer]"));
  assert.deepEqual([...sends(), ...answers()], [], "deferring answers nothing");
  assert.deepEqual(defers(), [{ kind: "home_defer_decision", project_key: alpha.project_key,
    decision_id: "d-old", request_id: defers()[0].request_id }]);
  socket.deliver({ kind: "decision_result", id: alpha.project_key, request_id: defers()[0].request_id,
    decision_id: "d-old", action: "defer", ok: true, error: null,
    decisions: queue([dNew, { ...dOld, deferred_seq: 1 }]) });
  await settle();
  assert.equal(topics().length, 2);
  assert.equal(topics()[0].querySelector('[role="status"]').textContent, "Kept waiting. Nothing was decided.");
  // It takes one line until it is wanted (FR-058).
  assert.equal(topics()[0].querySelector("[data-home-option]"), null);
  await click(topics()[0].querySelector("[data-home-answer-now]"));
  assert.ok(topics()[0].querySelector("[data-home-option]"));
  assert.equal(home().querySelector("[data-home-waitjump]").textContent, "2 decisions need you");
  assert.equal(document.querySelector('[data-destination="tab-projects"] .app-head__count').textContent, "2");
});

test("AC-4: the count is the queues' own waiting count, never a recount of the topics", () => {
  const { document, home, load, topics } = fixture();
  // An agent-registered decision without options keeps the free-form reply.
  const open = { ...decision("d-agent", 5, "Which export format?", []), recommendation: null, reason: null };
  load([alpha, beta], [project(alpha, [open]), project(beta, [], { waiting_count: 0 })]);
  assert.equal(topics().length, 1);
  assert.equal(topics()[0].querySelector("[data-home-option]"), null);
  assert.ok(topics()[0].querySelector("[data-home-reply]"));
  assert.equal(home().querySelector("[data-home-waitjump]").textContent, "1 decision needs you");
  assert.equal(document.querySelector('[data-destination="tab-projects"] .app-head__count').textContent, "1");
});

test("a reply goes through the one composer, to the topic it names", async () => {
  const { app, home, load, answers, socket, topics } = fixture();
  load([alpha, beta], twoProjects);
  assert.equal(home().querySelectorAll("textarea").length, 1, "one composer, no per-topic reply box");
  await click(topics()[1].querySelector("[data-home-reply]"));
  const chip = home().querySelector("[data-home-replychip]");
  assert.match(chip.textContent, /Replying to.*Fix the mapping and continue the import\?/);
  assert.equal(home().querySelector("[data-home-project]"), null, "a reply already has its project");
  app.home.actions.submit("Stop it until Monday", alpha.project_key);
  assert.deepEqual(answers().map(({ project_key, decision_id, answer }) => ({ project_key, decision_id, answer })), [{
    project_key: beta.project_key, decision_id: "d-mid", answer: "Stop it until Monday",
  }]);
  socket.deliver({ kind: "decision_result", id: beta.project_key, request_id: answers()[0].request_id,
    decision_id: "d-mid", action: "answer", ok: true, error: null, decisions: queue([]) });
  await settle();
  assert.equal(home().querySelector("[data-home-replychip]"), null);
  assert.match(home().querySelector("[data-home-answered]").textContent, /Answered: Stop it until Monday/);

  await click(topics()[0].querySelector("[data-home-reply]"));
  await click(home().querySelector(".gwt-home__replychip-clear"));
  assert.equal(home().querySelector("[data-home-replychip]"), null, "the reply target can be dropped at any time");
});

test("a new message is sent to the chosen project and never to a silent pick", async () => {
  const { app, home, load, sends, socket } = fixture();
  load([alpha, beta], twoProjects);
  assert.ok(home().querySelector("[data-home-project]"), "several projects are open, so the project is chosen");
  assert.equal(app.home.actions.submit("Move the nightly update", ""), false);
  assert.deepEqual(sends(), []);
  assert.equal(app.home.actions.submit("Move the nightly update", beta.project_key), true);
  assert.deepEqual(sends().map(({ project_key, text }) => ({ project_key, text })),
    [{ project_key: beta.project_key, text: "Move the nightly update\r" }]);
  socket.deliver({ kind: "pane_send_result", ok: true, window_id: "tab-b::pm", error: null, request_id: sends()[0].request_id });
  await settle();
  const sent = home().querySelector("[data-home-sent]");
  assert.match(sent.textContent, /You.*to Beta.*Move the nightly update/);
  assert.equal(sent.querySelector("[data-home-mark]").dataset.homeMark, "arrived");
});

// FR-072, AC-074. What stands in the chat of the person's own: the words, what
// became of them and what can be done.
const own = home => [...home().querySelectorAll(".gwt-home__msg--me")].map(node => ({
  text: node.querySelector(".gwt-home__words")?.textContent ?? "", mark: node.querySelector("[data-home-mark]")?.dataset.homeMark ?? null,
  note: node.querySelector('[role="alert"]')?.textContent ?? null, ways: [...node.querySelectorAll(".gwt-home__again button")].map(button => button.textContent),
}));
const words = (sends, index, state) => ({ id: sends()[index].name, text: sends()[index].text.trimEnd(), at: "2026-12-31T05:22:00Z", state });

test("a message stands in the chat at once and says what became of it, also after a reload", async () => {
  const { app, home, load, sends, socket } = fixture();
  const show = (at, change) => at.load([alpha], [project(alpha, [], change)]);
  show({ load }, {});
  app.home.actions.submit("One", alpha.project_key);
  app.home.actions.submit("Two", alpha.project_key);
  app.home.actions.submit("Three", alpha.project_key);
  await settle();
  assert.deepEqual(own(home).map(({ text, mark }) => [text, mark]), [["One", "sending"], ["Two", "sending"], ["Three", "sending"]]);
  assert.equal(sends().length, 1, "one after the other");
  for (const index of [0, 1, 2]) {
    socket.deliver({ kind: "pane_send_result", request_id: sends()[index].request_id, ok: true });
    await settle();
  }
  // The PM is in the middle of a turn: its own record has none of them yet.
  const waiting = { pm_working: true, sent: [0, 1, 2].map(index => words(sends, index, "arrived")) };
  show({ load }, waiting);
  await settle();
  const seen = [["One", "arrived"], ["Two", "arrived"], ["Three", "arrived"]];
  assert.deepEqual(own(home).map(({ text, mark }) => [text, mark]), seen);
  // Another page, or this one after it went and came back.
  const again = fixture();
  show(again, waiting);
  await settle();
  assert.deepEqual(own(again.home).map(({ text, mark }) => [text, mark]), seen);
  assert.equal(again.home().querySelectorAll("[data-home-replying]").length, 1, "one sign however many wait");
  assert.match(again.home().querySelector("[data-home-replying]").textContent, /It reads your message next/);
  // It took up the first one.
  const history = [{ id: "u-1", role: "user", text: "One", timestamp: "2026-12-31T05:23:00Z" }];
  const read = { ...waiting, sent: waiting.sent.slice(1), names: { "u-1": sends()[0].name }, conversation: { messages: history } };
  for (const at of [{ load, home }, again]) {
    show(at, read);
    await settle();
    assert.deepEqual(own(at.home).map(({ text, mark }) => [text, mark]).sort(), [["One", "read"], ["Three", "arrived"], ["Two", "arrived"]]);
  }
  // All are read, and the answer is not there yet: that is no lost message.
  const sign = at => at.home().querySelector("[data-home-replying]");
  const all = [0, 1, 2].map(index => ({ id: `u-${index + 1}`, role: "user", text: ["One", "Two", "Three"][index], timestamp: `2026-12-31T05:23:0${index}Z` }));
  const taken = { pm_working: true, sent: [], names: Object.fromEntries(all.map(({ id }, index) => [id, sends()[index].name])), conversation: { messages: all } };
  show(again, taken);
  await settle();
  assert.match(sign(again).textContent, /It read your message and is at work\. The answer comes next\./);
  show(again, { ...taken, conversation: { messages: [...all, { id: "a-1", role: "assistant", text: "All three run.", timestamp: "2026-12-31T05:24:00Z" }] } });
  await settle();
  assert.equal(sign(again).textContent, "");
  assert.equal(sign(again).getAttribute("aria-label"), "The Project Manager is thinking");
});

// pm-conversation-home FR-046, AC-079.
test("a quote stays with its project: the same words of another one are not meant, and its PM does not get it", async () => {
  const { app, home, load, sends } = fixture();
  const said = (id, role, text, minute) => ({ id, role, text, timestamp: `2026-12-31T05:${minute}:00Z` });
  const show = more => load([alpha, beta], [
    project(alpha, [], { conversation: { messages: [said("a-1", "user", "Go on", 10), said("a-2", "assistant", "Done.", 11), ...more] } }),
    project(beta, [], { conversation: { messages: [said("b-1", "user", "Go on", 12), said("b-2", "assistant", "Done.", 13)] } })]);
  show([]);
  await settle();
  await click(home().querySelector(`[data-home-reply="${alpha.project_key}:a-1"]`));
  assert.match(home().querySelector("[data-home-replychip]").textContent, new RegExp(`Replying to you in ${alpha.title}`), "where it goes");
  assert.equal(app.home.actions.submit("And?", beta.project_key), false);
  assert.equal(sends().length, 0);
  assert.equal(app.home.actions.submit("And?", alpha.project_key), true);
  assert.deepEqual(sends().map(({ project_key, text }) => [project_key, text]), [[alpha.project_key, "> **Me:** Go on\n\nAnd?\r"]]);
  show([said("a-3", "user", "> **Me:** Go on\n\nAnd?", 14), said("a-4", "user", "> Done.\n\nGood", 15)]);
  await settle();
  const leads = [...home().querySelectorAll("[data-home-quote]")].map(node => node.dataset.homeQuote);
  assert.ok(leads.includes(`${alpha.project_key}:a-1`) && leads.includes(`${alpha.project_key}:a-2`));
  assert.ok(leads.every(id => id.startsWith(alpha.project_key)), leads.join());
});

test("a reply that did not go does not come back below words for another project", async () => {
  const { app, home, load, sends, socket } = fixture();
  const said = (id, text, minute) => ({ id, role: "assistant", text, timestamp: `2026-12-31T05:${minute}:00Z` });
  load([alpha, beta], [project(alpha, [], { conversation: { messages: [said("a-1", "Alpha is fine.", 10)] } }), project(beta, [], { conversation: { messages: [said("b-1", "Beta is fine.", 11)] } })]);
  await settle();
  await click(home().querySelector(`[data-home-reply="${alpha.project_key}:a-1"]`));
  assert.equal(app.home.actions.submit("Sure?", alpha.project_key), true);
  socket.deliver({ kind: "pane_send_result", request_id: sends()[0].request_id, ok: false, error: "No Project Manager is running for this project." });
  await settle();
  const draft = () => handlers(home().querySelector(".gwt-home__draft"));
  const type = async value => { draft().onChange({ target: { value } }); await settle(); };
  for (const id of ["b-1", null]) {
    if (id) await click(home().querySelector(`[data-home-reply="${beta.project_key}:${id}"]`));
    else await click(home().querySelector(".gwt-home__replychip-clear"));
    await type("Hello Beta");
    await click(home().querySelector("[data-home-edit]"));
    assert.equal(draft().value, "Hello Beta");
  }
  await click(home().querySelector(`[data-home-reply="${alpha.project_key}:a-1"]`));
  await click(home().querySelector("[data-home-edit]"));
  assert.equal(draft().value, "Hello Beta\n\n> Alpha is fine.\n\nSure?");
});

test("a quote further down does not come back among what is for another project either", async () => {
  const { app, home, load, sends, socket } = fixture();
  const messages = [{ id: "b-1", role: "assistant", text: "Beta is fine.", timestamp: "2026-12-31T05:11:00Z" }];
  load([alpha, beta], [project(alpha, []), project(beta, [], { conversation: { messages } })]);
  app.home.actions.submit("Typing\n\n> Alpha is fine.\n\nSure?", alpha.project_key);
  socket.deliver({ kind: "pane_send_result", request_id: sends()[0].request_id, ok: false, error: "No Project Manager is running for this project." });
  await settle();
  const draft = () => handlers(home().querySelector(".gwt-home__draft"));
  await click(home().querySelector(`[data-home-reply="${beta.project_key}:b-1"]`));
  for (const words of ["", "Hello Beta"]) {
    draft().onChange({ target: { value: words } });
    await settle();
    await click(home().querySelector("[data-home-edit]"));
    assert.equal(draft().value, words);
  }
});

test("a reply that did not go is not changed into one for another project when its own is closed", async () => {
  const { app, home, load, sends, socket } = fixture();
  load([alpha, beta], [project(alpha, []), project(beta, [])]);
  for (const [index, text] of ["> Alpha is fine.\n\nSure?", "Plain", "Typing\n\n> Alpha is fine.\n\nSure?"].entries()) {
    app.home.actions.submit(text, alpha.project_key);
    socket.deliver({ kind: "pane_send_result", request_id: sends()[index].request_id, ok: false, error: "No Project Manager is running for this project." });
    await settle();
  }
  const ways = () => own(home).map(one => one.ways);
  assert.deepEqual(ways(), Array(3).fill(["Send again", "Edit", "Dismiss"]));
  load([beta], [project(beta, [])]);
  await settle();
  assert.deepEqual(ways(), [["Send again", "Dismiss"], ["Send again", "Edit", "Dismiss"], ["Send again", "Dismiss"]]);
});

// A reply to one message of Alpha, own or the PM's, beside Beta. Nothing is sent
// for real: `told` is what the page gave the socket, and for which project.
async function replying(role, words, { answer = "Sure?" } = {}) {
  const shown = fixture(), { home, load, sends, socket } = shown;
  const messages = { [alpha.project_key]: [{ id: "x-1", role, text: words, timestamp: "2026-12-31T05:10:00Z" }],
    [beta.project_key]: [{ id: "y-1", role: "assistant", text: "Beta is done", timestamp: "2026-12-31T05:09:00Z" }] };
  const open = async (...sources) => {
    load(sources, sources.map(one => project(one, [], { conversation: { messages: messages[one.project_key] } })));
    await settle();
  };
  const box = () => handlers(home().querySelector(".gwt-home__draft"));
  const type = async value => { box().onChange({ target: { value } }); await settle(); };
  const send = async () => { handlers(home().querySelector(".gwt-home__composer")).onSubmit({ preventDefault() {} }); await settle(); };
  const refuse = async () => {
    socket.deliver({ kind: "pane_send_result", request_id: sends().at(-1).request_id, ok: false, error: "No Project Manager is running for this project." });
    await settle();
  };
  const accept = async () => {
    socket.deliver({ kind: "pane_send_result", request_id: sends().at(-1).request_id, ok: true });
    await settle();
  };
  const press = async selector => click(home().querySelector(selector));
  const pick = async source => { handlers(home().querySelector("[data-home-project]")).onChange({ target: { value: source.project_key } }); await settle(); };
  await open(alpha, beta);
  // A reply to Alpha that did not go, with Hello for Alpha in the box now.
  const failed = async endsReply => {
    await reply();
    await type(answer);
    await send();
    await refuse();
    if (endsReply) await reply();
    else await pick(alpha);
    await type("Hello");
  };
  const reply = (source = alpha, id = "x-1") => press(`[data-home-reply="${source.project_key}:${id}"]`);
  const forget = async () => { messages[alpha.project_key] = []; await open(alpha, beta); };
  return { open, type, send, refuse, accept, failed, forget, press, pick, draft: () => box().value, chip: () => home().querySelector("[data-home-replychip]")?.textContent ?? null,
    status: () => home().querySelector(".gwt-home__composer-status").textContent, told: () => sends().map(({ project_key, text }) => [project_key, text]), reply };
}
const ROLES = [["user", "**Me:** "], ["assistant", ""]];

test("a reply waits for its project when that is closed, and does not go to the one that is left", async () => {
  for (const [role, who] of ROLES) {
    for (const isPutBack of [false, true]) {
      const page = await replying(role, "Keep it");
      await page.reply();
      await page.type("Sure?");
      if (isPutBack) {
        await page.send();
        await page.refuse();
        await page.press("[data-home-edit]");
      }
      const before = page.told().length;
      await page.open(beta);
      await page.send();
      assert.equal(page.told().length, before);
      assert.match(page.chip(), /Keep it/);
      assert.equal(page.draft(), "Sure?");
      assert.match(page.status(), /^The chat you are replying to is not here right now\./);
      await page.open(alpha, beta);
      assert.equal(page.status(), "");
      await page.send();
      assert.deepEqual(page.told().slice(before), [[alpha.project_key, `> ${who}Keep it\n\nSure?\r`]]);
    }
  }
});

test("a project that is only named in a quote does not change where the message goes", async () => {
  for (const [role, who] of ROLES) {
    for (const endsReply of [false, true]) {
      const page = await replying(role, "Move it to @Beta now");
      await page.failed(endsReply);
      await page.press("[data-home-edit]");
      if (endsReply) await page.press(".gwt-home__replychip-clear");
      await page.send();
      assert.deepEqual(page.told()[1], [alpha.project_key, `Hello\n\n> ${who}Move it to @Beta now\n\nSure?\r`]);
      await page.accept();
      await page.type("Tell @Beta");
      await page.send();
      assert.deepEqual(page.told()[2], [beta.project_key, "Tell @Beta\r"]);
    }
  }
});

test("a quote that came back below other words does not go to the project that is left", async () => {
  for (const [role] of ROLES) {
    for (const endsReply of [false, true]) {
      const page = await replying(role, "Keep it");
      await page.failed(endsReply);
      await page.press("[data-home-edit]");
      if (endsReply) await page.press(".gwt-home__replychip-clear");
      await page.open(beta);
      await page.send();
      assert.equal(page.told().length, 1);
      assert.match(page.status(), /^The chat the quoted words are from is not here right now\./);
      await page.type("Hello");
      await page.send();
      assert.deepEqual(page.told()[1], [beta.project_key, "Hello\r"]);
    }
  }
});

test("a name in one's own words does not take a quote that came back to another project", async () => {
  const answer = "Do it like @Beta does";
  for (const [role, who] of ROLES) {
    const whole = `> ${who}Keep it\n\n${answer}`;
    for (const how of ["below", "below a reply", "alone"]) {
      const page = await replying(role, "Keep it", { answer });
      await page.failed(how === "below a reply");
      if (how === "alone") {
        await page.type("");
        await page.forget();
      }
      await page.press("[data-home-edit]");
      const all = how === "alone" ? whole : `Hello\n\n${whole}`;
      if (how === "alone" && who) {
        // Words that say whose they are come back as a reply.
        assert.match(page.chip(), /Keep it/);
        await page.send();
        assert.deepEqual(page.told().slice(1), [[alpha.project_key, `${all}\r`]]);
        continue;
      }
      if (page.chip()) await page.press(".gwt-home__replychip-clear");
      assert.equal(page.draft(), all);
      await page.open(beta);
      await page.send();
      assert.equal(page.told().length, 1, how);
      assert.match(page.status(), /^The chat the quoted words are from is not here right now\./);
      await page.open(alpha, beta);
      await page.reply(beta, "y-1");
      await page.send();
      assert.equal(page.told().length, 1, how);
      assert.match(page.status(), /^The quoted words are from another project\./);
      await page.press(".gwt-home__replychip-clear");
      await page.send();
      assert.deepEqual(page.told().slice(1), [[alpha.project_key, `${all}\r`]]);
    }
  }
});

test("a quote that came back stays with its project however the box is edited", async () => {
  const quote = "> **Me:** Keep it", answer = "Do it like @Beta does";
  const edits = {
    "typed in front of": [`H${quote}\n\n${answer}`, `Hi\n${quote}\n\n${answer}`],
    "cut and put back": [answer, `${quote}\n\n${answer}`],
    "all cut and put back": ["", `${quote}\n\n${answer}`],
    "shortened": [`> **Me:** Keep\n\n${answer}`],
    "changed, then typed in front of": [`> **Me:** Kept it\n\n${answer}`, `H> **Me:** Kept it\n\n${answer}`, `Hi\n> **Me:** Kept it\n\n${answer}`],
    "changed, then cut and put back": [`> **Me:** Keep\n\n${answer}`, answer, `${answer}\n\n> **Me:** Keep`],
    "made longer, then cut and put back": [`${quote} now\n\n${answer}`, answer, `${answer}\n\n${quote} now`],
    "joined to a line, then cut and put back": [`H${quote}\n\n${answer}`, "", `H${quote}\n\n${answer}`],
    "without its sign for a moment": [`${quote.slice(2)}\n\n${answer}`, `${quote}\n\n${answer}`],
  };
  for (const [how, steps] of Object.entries(edits)) {
    const page = await replying("user", "Keep it", { answer });
    await page.failed(false);
    await page.press("[data-home-edit]");
    // One change at a time, as by hand.
    for (const step of [`${quote}\n\n${answer}`, ...steps]) await page.type(step);
    await page.open(beta);
    await page.send();
    assert.equal(page.told().length, 1, how);
    await page.open(alpha, beta);
    await page.send();
    assert.deepEqual(page.told().slice(1), [[alpha.project_key, `${steps.at(-1)}\r`]], how);
    await page.accept();
    await page.type(`${quote}\n\nTell @Beta`);
    await page.send();
    assert.equal(page.told()[2][0], beta.project_key, how);
  }
});

test("only the quote that came back holds the box, not a line of one's own beside it or after it", async () => {
  const quote = "> **Me:** Keep it", own = "> error: disk full";
  const edits = {
    "typed beside it": [`${quote}\n\n${own}\n\nSure?`, `${own}\n\nSure?`],
    "in its place": [own],
    "the same end of a line": ["", `step =${quote}`],
    "written over": ["> ", "> mine"],
    "taken out letter by letter": ["> **Me:** Keep it", "> **Me:** K", "> **Me:** ", "> *", "> ", ">", "", "> *", "> *Known bug?"],
  };
  for (const [how, steps] of Object.entries(edits)) {
    const page = await replying("user", "Keep it");
    await page.failed(false);
    await page.press("[data-home-edit]");
    for (const step of steps) await page.type(step);
    await page.pick(beta);
    assert.equal(page.status(), "", how);
    await page.send();
    assert.deepEqual(page.told().slice(1), [[beta.project_key, `${steps.at(-1)}\r`]], how);
  }
});

test("the same words from two projects go with the one that came back last", async () => {
  const page = await replying("assistant", "Beta is done"), quote = "> Beta is done\n\nSure?";
  for (const [source, id] of [[alpha, "x-1"], [beta, "y-1"]]) {
    await page.reply(source, id);
    await page.type("Sure?");
    await page.send();
    await page.refuse();
  }
  for (const source of [alpha, beta]) {
    await page.type("");
    await page.pick(source);
    await page.type("Hello");
    await page.press("[data-home-edit]");
    assert.equal(page.draft(), `Hello\n\n${quote}`);
  }
  await page.type("Hello");
  await page.pick(alpha);
  await page.type(`Hello\n\n${quote}`);
  await page.send();
  assert.deepEqual(page.told().slice(2), [[beta.project_key, `Hello\n\n${quote}\r`]]);
});

test("without the quote that came back, the project can be chosen again", async () => {
  for (const isClosed of [false, true]) {
    const page = await replying("user", "Keep it");
    await page.failed(false);
    await page.press("[data-home-edit]");
    if (isClosed) await page.open(beta);
    await page.type("Hello\n\nSure?");
    if (!isClosed) await page.pick(beta);
    assert.equal(page.status(), "");
    await page.type("Hello\n\n> my own line\n\nSure?");
    await page.send();
    assert.deepEqual(page.told().slice(1), [[beta.project_key, "Hello\n\n> my own line\n\nSure?\r"]]);
  }
});

test("a line of one's own like a quote goes where a message without one goes", async () => {
  const page = await replying("user", "Keep it");
  await page.pick(alpha);
  await page.type("First");
  await page.send();
  await page.accept();
  await page.open(beta);
  await page.type("> error: disk full\n\nWhat does this mean?");
  assert.equal(page.status(), "");
  await page.send();
  assert.deepEqual(page.told().slice(1), [[beta.project_key, "> error: disk full\n\nWhat does this mean?\r"]]);
});

test("a message without a quote that comes back below a reply does not choose a project", async () => {
  const page = await replying("user", "Keep it");
  await page.pick(alpha);
  await page.type("Sure?");
  await page.send();
  await page.refuse();
  await page.pick(beta);
  await page.reply();
  await page.type("Hello");
  await page.press("[data-home-edit]");
  await page.press(".gwt-home__replychip-clear");
  await page.send();
  assert.deepEqual(page.told().slice(1), [[beta.project_key, "Hello\n\nSure?\r"]]);
});

test("a message without a quote that comes back leaves the chosen project", async () => {
  const page = await replying("user", "Keep it");
  await page.pick(alpha);
  await page.type("Sure?");
  await page.send();
  await page.refuse();
  await page.type("");
  await page.pick(beta);
  await page.press("[data-home-edit]");
  await page.send();
  assert.deepEqual(page.told().slice(1), [[beta.project_key, "Sure?\r"]]);
});

test("a message that did not go comes back for its own project", async () => {
  const { app, home, load, sends, socket } = fixture();
  load([alpha, beta], [project(alpha, []), project(beta, [])]);
  assert.equal(app.home.actions.submit("> Alpha is fine.\n\nSure?", alpha.project_key), true);
  socket.deliver({ kind: "pane_send_result", request_id: sends()[0].request_id, ok: false, error: "No Project Manager is running for this project." });
  await settle();
  handlers(home().querySelector("[data-home-project]")).onChange({ target: { value: beta.project_key } });
  await settle();
  await click(home().querySelector("[data-home-edit]"));
  assert.equal(handlers(home().querySelector("[data-home-project]")).value, alpha.project_key);
});

test("the same words twice are two messages, whatever the PM's record held before", async () => {
  const { app, home, load, sends, socket } = fixture();
  const native = id => ({ id, role: "user", text: "Go on" });
  const show = change => load([alpha], [project(alpha, [], change)]);
  show({ conversation: { messages: [native("older")] } });
  for (const index of [0, 1]) {
    app.home.actions.submit("Go on", alpha.project_key);
    socket.deliver({ kind: "pane_send_result", request_id: sends()[index].request_id, ok: true });
    await settle();
  }
  assert.deepEqual(own(home).map(({ mark }) => mark), ["read", "arrived", "arrived"]);
  show({ conversation: { messages: [native("older"), native("first")] }, names: { first: sends()[0].name }, sent: [words(sends, 1, "arrived")] });
  await settle();
  assert.deepEqual(own(home).map(({ mark }) => mark).sort(), ["arrived", "read", "read"]);
  show({ conversation: { messages: [native("older"), native("first"), native("second")] }, names: { first: sends()[0].name, second: sends()[1].name } });
  await settle();
  assert.deepEqual(own(home).map(({ mark }) => mark), ["read", "read", "read"]);
});

test("one that did not go says so, goes again under its name, or comes back into the box", async () => {
  const { app, home, load, sends, socket } = fixture();
  const show = change => load([alpha], [project(alpha, [], change)]);
  show({});
  app.home.actions.submit("Go on", alpha.project_key);
  socket.deliver({ kind: "pane_send_result", request_id: sends()[0].request_id, ok: false, error: "No Project Manager is running for this project." });
  await settle();
  assert.deepEqual(own(home), [{ text: "Go on", mark: null, note: "Not sent. No Project Manager is running for this project.", ways: ["Send again", "Edit", "Dismiss"] }]);
  await click(home().querySelector("[data-home-send-again]"));
  assert.deepEqual([sends().length, sends()[1].name], [2, sends()[0].name]);
  socket.deliver({ kind: "pane_send_result", request_id: sends()[1].request_id, ok: false, error: "gone" });
  await settle();
  await click(home().querySelector("[data-home-edit]"));
  assert.deepEqual(own(home), []);
  assert.equal(handlers(home().querySelector(".gwt-home__draft")).value, "Go on");
  // Its terminal ended before the PM read it, or nobody knows.
  show({ sent: [{ id: "n-1", text: "Look here", at: "2026-12-31T05:22:00Z", state: "lost" }, { id: "n-2", text: "And there", at: "2026-12-31T05:23:00Z", state: "unsure" }] });
  await settle();
  assert.deepEqual(own(home).map(({ note, ways }) => [note, ways]), [
    ["The PM ended before it read this.", ["Send again", "Dismiss"]], ["Not confirmed. If the PM does not answer, send it again.", ["Send again", "Dismiss"]]]);
  await click(home().querySelectorAll("[data-home-send-again]")[0]);
  assert.notEqual(sends()[2].name, "n-1", "what the PM reads now is the new one");
  assert.equal(sends()[2].text, "Look here\r");
  assert.deepEqual(own(home).map(({ text }) => text), ["And there", "Look here"], "it stands there once");
  await click(home().querySelector("[data-home-dismiss]"));
  assert.deepEqual(own(home).map(({ text }) => text), ["Look here"]);
  // The page that sent it was read anew before gwt said no.
  show({ sent: [{ id: "n-3", text: "One more", at: "2026-12-31T05:24:00Z", state: "refused", why: "No Project Manager is running for this project. Open it." }] });
  await settle();
  assert.equal(own(home).find(({ text }) => text === "One more").note, "Not sent. No Project Manager is running for this project.");
});

test("a connection that was lost brings a message to the PM once", async () => {
  const { app, home, load, sends, sockets, timers } = fixture();
  load([alpha], [project(alpha, [])]);
  app.home.actions.submit("Go on", alpha.project_key);
  const { name } = sends()[0], before = timers.length;
  sockets[0].close();
  sockets[0].handlers.close();
  await settle();
  assert.deepEqual(own(home).map(({ mark }) => mark), ["sending"]);
  for (let index = before; sockets.length === 1; index += 1) timers[index]();
  const socket = sockets.at(-1), sent = kind => socket.sent.filter(message => message.kind === kind);
  socket.open();
  const show = change => {
    socket.deliver({ kind: "hub_state", hub: { app_version: "9.9.9", projects: [alpha], recent_projects: [] } });
    socket.deliver({ kind: "home_conversation", request_id: sent("load_home_conversation").at(-1).request_id, projects: [project(alpha, [], change)] });
  };
  show({});
  await settle();
  assert.deepEqual(sent("home_pm_send").map(message => message.name), [name], "gwt does not have it, so it goes again under its name");
  show({ sent: [{ id: name, text: "Go on", at: "2026-12-31T05:22:00Z", state: "arrived" }] });
  await settle();
  assert.deepEqual(own(home).map(({ text }) => text), ["Go on"]);
});

// FR-020, AC-075.
test("the sign that the PM is at work comes from its terminal and ends with it", async () => {
  const { home, load } = fixture();
  const signs = async change => {
    load([alpha], [project(alpha, [], change)]);
    await settle();
    return home().querySelectorAll("[data-home-replying]").length;
  };
  assert.equal(await signs({}), 0);
  assert.equal(await signs({ pm_working: true }), 1);
  assert.equal(home().querySelector("[data-home-replying]").getAttribute("aria-label"), "The Project Manager is thinking");
  assert.equal(await signs({ pm_working: true, pm_limit: { returns_at: null } }), 0, "it cannot answer now");
  assert.equal(await signs({ pm_working: true, pm_available: false }), 0);
  assert.equal(await signs({ pm_working: false }), 0);
});

// FR-063, AC-076.
test("a picture that was sent is still seen after a reload, or its name when it is gone", async () => {
  const { home, load } = fixture();
  const upload = "0123456789abcdef0123456789abcdef";
  load([alpha], [project(alpha, [], { conversation: { messages: [{ id: "m1", role: "user",
    text: `Look\n\nFiles: ["/w/.gwt/drop-files/${upload}-a b.png", "/w/.gwt/drop-files/${upload}-notes.txt"]` }] } })]);
  await settle();
  const picture = home().querySelector("[data-picture] img");
  assert.equal(picture.getAttribute("src"), `/pm-pictures/${alpha.project_key}/${upload}-a%20b.png`);
  const names = () => home().querySelector(".gwt-home__msg--me .gwt-home__attachments").textContent;
  assert.equal(names(), "notes.txt");
  handlers(picture).onError();
  await settle();
  assert.equal(home().querySelector("[data-picture]"), null);
  assert.equal(names(), "a b.pngnotes.txt");
});

test("AC-3: with no project the PM guides to the ways of adding one", async () => {
  const { document, home, load } = fixture();
  load([], []);
  assert.match(home().querySelector("[data-home-greeting]").textContent, /There are no projects yet/);
  assert.deepEqual([...home().querySelectorAll("[data-home-entry]")].map(entry => entry.dataset.homeEntry), ["github", "folder", "url"]);
  assert.equal(home().querySelector("[data-home-waitjump]").disabled, true);
  assert.equal(home().querySelectorAll("[data-home-all-decisions]").length, 0);
  assert.equal(home().querySelector("[data-home-send]").disabled, true);
  await click(home().querySelector('[data-home-entry="github"]'));
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "open");
  assert.equal(document.querySelector('[data-open-source="github"]').getAttribute("aria-pressed"), "true");
});

test("AC-3: with only recent projects the PM points to Projects", async () => {
  const { document, home, load } = fixture();
  load([], [], [{ path: "/Users/me/beta", title: "Beta", kind: "git", project_key: beta.project_key }]);
  assert.match(home().querySelector("[data-home-greeting]").textContent, /No project is open right now/);
  assert.equal(home().querySelector('[data-home-entry="folder"]'), null);
  await click(home().querySelector('[data-home-entry="projects"]'));
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "projects");
  assert.doesNotMatch(document.body.innerHTML, /\/Users\/me/, "no filesystem path reaches the page");
});

test("AC-3: twenty open projects stay one conversation, and Projects is one step away", async () => {
  const { document, home, load, topics } = fixture();
  const many = Array.from({ length: 20 }, (_, index) => ({
    id: `tab-${index}`, project_key: index.toString(16).padStart(16, "0"), title: `Project ${index + 1}`, kind: "git",
  }));
  load(many, many.map((source, index) => project(source, index === 7 ? [decision("d-1", 5, "Ship it?", ["Ship", "Hold"])] : [])));
  assert.equal(topics().length, 1);
  assert.match(topics()[0].querySelector(".gwt-home__meta").textContent, /Project 8/);
  assert.equal(home().querySelector("[data-home-waitjump]").textContent, "1 decision needs you");
  assert.equal(home().querySelectorAll("[data-home-project] option").length, 21, "every open project can be addressed");
  assert.equal(home().querySelector("a[href^='/p/']"), null, "no project list on Home");
  await click(document.querySelector('[data-destination="projects"]'));
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "projects");
  assert.equal(document.querySelectorAll('[data-hub-list="open"] a.gwt-hub__project').length, 20);
  await click(document.querySelector('[data-destination="pm"]'));
  assert.equal(document.querySelector("[data-hub]").dataset.hubView, "home");
});

test("a late or repeated decisions snapshot never replaces a newer one", () => {
  const { load, reads, socket, topics } = fixture();
  load([alpha], [twoProjects[0]]);
  const stale = reads().at(-1).request_id;
  socket.deliver({ kind: "home_conversation", request_id: stale, projects: [] });
  assert.equal(topics().length, 2);
});

test("a project whose decisions cannot be read is named, not hidden", () => {
  const { home, load } = fixture();
  load([alpha], [project(alpha, [], { pm_available: false, error: "store locked" })]);
  const error = home().querySelector('.gwt-home__note[role="alert"]').textContent;
  assert.match(error, /Decisions.*Alpha.*could not be read.*incomplete.*Open/);
  assert.doesNotMatch(error, /store locked/);
  assert.doesNotMatch(home().textContent, /No decision needs you|Nothing needs a decision/);
});

test("Home attachment controls use Operator tokens and wrap at narrow widths", () => {
  const css = readFileSync(new URL("../styles/app.css", import.meta.url), "utf8");
  const styles = css.slice(css.indexOf(".gwt-home__attachments {"), css.indexOf(".gwt-home__draft {"));
  assert.match(styles, /flex-wrap:\s*wrap/);
  assert.match(styles, /var\(--color-border\)/);
  assert.match(styles, /var\(--color-surface\)/);
  assert.doesNotMatch(styles, /#[\da-f]{3,8}\b|rgba?\(/i);
});

test("Issue #7864 mounts only the most recent 50 articles in native order", async () => {
  const f = fixture();
  f.load([alpha], [project(alpha, [], { conversation: { availability: "ready",
    messages: Array.from({ length: 2500 }, (_, index) => ({
      id: String(index), role: "assistant", text: `Article ${index}`,
    })),
  } })]);
  await settle();
  const articles = [...f.home().querySelectorAll(".gwt-home__timeline > article:not([data-home-greeting])")];
  assert.deepEqual(articles.map(node => node.querySelector(".gwt-home__words").textContent),
    Array.from({ length: 50 }, (_, index) => `Article ${2450 + index}`));
  assert.equal(f.home().querySelector(".gwt-home__timeline > details"), null);
});

// Issue #8086 AC-1/AC-2: the native history is the one conversation every
// client reads. A tab that never sent the message — another client, or one
// opened or reloaded later — shows the owner's message between the PM's
// replies, and the sending tab's local receipt yields to the same message.
test("Issue #8086: every tab shows both sides of the PM conversation in order", async () => {
  const text = "Ship the nightly fix";
  const history = [
    { id: "pm-1", role: "assistant", text: "Working on the queue.", timestamp: "2026-11-28T06:00:00.000Z" },
    { id: "owner-1", role: "user", text, timestamp: "2026-11-28T06:01:00.000Z" },
    { id: "pm-2", role: "assistant", text: "Shipping it now.", timestamp: "2026-11-28T06:02:00.000Z" },
  ];
  const conversation = messages => [project(alpha, [], { conversation: { conversation_id: "c", messages } })];
  const timeline = tab => [...tab.home().querySelectorAll(".gwt-home__timeline > article:not([data-home-greeting])")]
    .map(node => node.textContent);

  const sender = fixture();
  sender.load([alpha], conversation(history.slice(0, 1)));
  assert.ok(sender.app.home.actions.submit(text, alpha.project_key));
  sender.socket.deliver({ kind: "pane_send_result", ok: true, request_id: sender.sends()[0].request_id });
  await settle();
  const read = conversation(history);
  read[0].names = { "owner-1": sender.sends()[0].name };
  sender.load([alpha], read);
  await settle();
  assert.equal(sender.home().querySelectorAll("[data-home-sent]").length, 0);
  const sent = timeline(sender);

  const other = fixture();
  other.load([alpha], conversation(history));
  await settle();
  const seen = timeline(other);
  assert.deepEqual(seen, sent, "another tab shows the same conversation as the sender");
  assert.equal(seen.length, 3);
  assert.match(seen[0], /Working on the queue\./);
  assert.match(seen[1], /You.*to Alpha.*Ship the nightly fix/);
  assert.match(seen[2], /Shipping it now\./);
});

test("Issue #8704 Needs you starts with the Home link", () => {
  const { home, load } = fixture("?view=decisions");
  load([alpha, beta], twoProjects);
  const back = home().querySelector(".needs-you__head").firstElementChild;
  assert.equal(back.getAttribute("href"), "/");
  assert.equal(back.textContent, "Back to Home");
});

test("#8715 Home distinguishes loading, partial failure and a confirmed empty queue", () => {
  const { home, load, topics } = fixture();
  const label = () => home().querySelector("[data-home-waitjump]").textContent;
  assert.match(label(), /Loading/);
  load([alpha, beta], [project(alpha, [dNew]), project(beta, [], { error: "Unavailable" })]);
  assert.match(label(), /count unavailable/i);
  assert.equal(topics().length, 1);
  load([alpha], [project(alpha, [])]);
  assert.equal(label(), "No decision needs you");
});

// Issue #5016 AC-15 (canonical AC-016 / FR-008): Home keeps the PM
// conversation pages it has seen, so a long-running session must evict.

const page = (from, count) => Array.from({ length: count }, (_, index) => ({
  id: `m${from + index}`, role: index % 2 ? "assistant" : "user", text: `message ${from + index}`,
}));

test("Home history evicts the oldest messages past its limit and can load them again", () => {
  const latestSize = 50;
  let project = { conversation: { conversation_id: "c1", messages: page(0, latestSize), has_older: false } };
  project = { ...project, ...conversationHistory(undefined, project.conversation) };
  // Each refresh advances the latest page by ten messages and overlaps the previous one.
  for (let from = 10; from + latestSize <= HOME_HISTORY_LIMIT * 3; from += 10) {
    const conversation = { conversation_id: "c1", messages: page(from, latestSize), has_older: true };
    project = { conversation, ...conversationHistory(project, conversation) };
  }
  const newest = HOME_HISTORY_LIMIT * 3 - 1;
  assert.equal(project.history.length, HOME_HISTORY_LIMIT);
  assert.equal(project.history.at(-1).id, `m${newest}`);
  assert.equal(project.history[0].id, `m${newest - HOME_HISTORY_LIMIT + 1}`);
  // The evicted messages stay reachable through "load older".
  assert.equal(project.hasOlder, true);
});

test("Home history never evicts the latest page, even past the limit", () => {
  const latest = page(0, HOME_HISTORY_LIMIT + 20);
  const result = conversationHistory(undefined, { conversation_id: "c1", messages: latest, has_older: false });
  assert.deepEqual(result.history.map(message => message.id), latest.map(message => message.id));
});

test("Home history under the limit keeps every loaded page", () => {
  const latest = page(100, 50);
  const conversation = { conversation_id: "c1", messages: latest, older_messages: page(0, 100), has_older: false };
  const result = conversationHistory(undefined, conversation);
  assert.equal(result.history.length, 150);
  assert.equal(result.hasOlder, false);
});

test("Home history at its limit still grows when the user loads older messages", () => {
  const latest = page(HOME_HISTORY_LIMIT * 2, 50);
  let project = { conversation: { conversation_id: "c1", messages: latest, has_older: true } };
  project = { ...project, ...conversationHistory(undefined, project.conversation),
    history: page(HOME_HISTORY_LIMIT * 2 + 50 - HOME_HISTORY_LIMIT, HOME_HISTORY_LIMIT), hasOlder: true };
  const oldest = HOME_HISTORY_LIMIT + 50;
  assert.equal(project.history[0].id, `m${oldest}`);
  // "Load older" returns the page before the oldest kept message.
  const conversation = { conversation_id: "c1", messages: latest, older_messages: page(oldest - 50, 50), has_older: true };
  project = { conversation, ...conversationHistory(project, conversation) };
  assert.equal(project.history[0].id, `m${oldest - 50}`);
  assert.equal(project.history.at(-1).id, latest.at(-1).id);
  // A later live refresh keeps what the user loaded instead of evicting it again.
  const refresh = { conversation_id: "c1", messages: latest, has_older: true };
  project = { conversation: refresh, ...project, ...conversationHistory(project, refresh) };
  assert.equal(project.history[0].id, `m${oldest - 50}`);
});

test("#8354 Home renders typed PM Markdown but leaves user messages literal", async () => {
  const tab = fixture();
  const text = "**Ready** <script>alert(1)</script>";
  const text_tree = [{ type: "paragraph", children: [
    { type: "strong", children: [{ type: "text", text: "Ready" }] },
    { type: "text", text: " <script>alert(1)</script>" },
  ] }];
  tab.load([alpha], [project(alpha, [], { conversation: { conversation_id: "c", messages: [
    { id: "user", role: "user", text, text_tree },
    { id: "reply", role: "assistant", text, text_tree },
  ] } })]);
  await settle();
  const timeline = tab.home().querySelector(".gwt-home__timeline");
  assert.equal(timeline.querySelector(".gwt-home__msg--pm strong")?.textContent, "Ready");
  assert.ok(timeline.querySelector(".gwt-home__msg--me").textContent.includes(text));
  assert.equal(timeline.querySelector("script, .gwt-home__msg--me strong"), null);
});

// linkedom has no input events that React listens to, so the handlers are called.
const handlers = node => node[Object.keys(node).find(key => key.startsWith("__reactProps"))];

test("a decision can be answered in words while the project's PM is stopped", async () => {
  const { home, load, topics } = fixture();
  load([alpha, beta], [project(alpha, [dNew], { pm_available: false }), project(beta, [])]);
  await click(topics()[0].querySelector("[data-home-reply]"));
  handlers(home().querySelector(".gwt-home__draft")).onChange({ target: { value: "Only the first two files" } });
  await settle();
  assert.doesNotMatch(home().querySelector(".gwt-home__composer-status").textContent, /No Project Manager/);
  assert.equal(home().querySelector("[data-home-send]").disabled, false);
});

// pm-conversation-home FR-055 (AC-056).
test("each file says how it goes, and only what failed is tried again", async () => {
  const { home, load, sends, socket } = fixture();
  load([alpha], [project(alpha, [])]);
  const uploaded = [];
  let broken = true;
  globalThis.window.__gwtAttachmentUploader = async ({ file }) => {
    uploaded.push(file.name);
    if (broken && file.name === "two.txt") throw new Error("network");
    return { upload_id: `id-${uploaded.length}`, filename: file.name };
  };
  const send = () => home().querySelector("[data-home-send]");
  const rows = () => [...home().querySelectorAll(".gwt-home__composer [data-file]")].map(node => [node.dataset.file, node.dataset.fileState]);
  const submit = async () => { handlers(home().querySelector(".gwt-home__composer")).onSubmit({ preventDefault() {} }); await settle(); };
  const paste = { clipboardData: { files: [{ name: "one.txt", type: "text/plain" }, { name: "two.txt" }] }, preventDefault() {} };
  handlers(home().querySelector(".gwt-home__draft")).onPaste(paste);
  await settle();
  assert.deepEqual(rows(), [["one.txt", "ready"], ["two.txt", "failed"]], "any file can be pasted");
  assert.equal(send().disabled, true, "nothing goes without the one that failed");
  broken = false;
  await click(home().querySelector('[data-action="retry-file"]'));
  assert.deepEqual(uploaded, ["one.txt", "two.txt", "two.txt"]);
  assert.equal(send().disabled, false, "files go without a word");
  await submit();
  assert.deepEqual([sends()[0].text, sends()[0].attachments.map(({ upload_id }) => upload_id)], ["\r", ["id-1", "id-3"]]);
  // It did not go: gwt takes each upload once, so both are added again.
  socket.deliver({ kind: "pane_send_result", request_id: sends()[0].request_id, ok: false, error: "gone" });
  await settle();
  assert.deepEqual(rows(), []);
  await click(home().querySelector("[data-home-send-again]"));
  assert.deepEqual(sends()[1].attachments.map(({ upload_id }) => upload_id), ["id-4", "id-5"]);
  socket.deliver({ kind: "pane_send_result", request_id: sends()[1].request_id, ok: true });
  await settle();
  assert.deepEqual(rows(), []);
  assert.match(home().querySelector("[data-home-sent] .gwt-home__attachments").textContent, /one\.txttwo\.txt/);
  // The PM's own record takes its place, also when it has no words.
  load([alpha], [project(alpha, [], { conversation: { messages: [{ id: "m1", role: "user",
    text: 'Files: [".gwt/drop-files/id4-one.txt", ".gwt/drop-files/id5-two.txt"]' }] }, names: { m1: sends()[0].name } })]);
  await settle();
  assert.equal(home().querySelectorAll(".gwt-home__msg--me").length, 1);
});

test("an answer to a question takes no files and says so", async () => {
  const { home, load, topics } = fixture();
  load([alpha], [project(alpha, [dOld])]);
  await click(topics()[0].querySelector("[data-home-reply]"));
  handlers(home()).onDrop({ dataTransfer: { files: [{ name: "one.txt" }] }, preventDefault() {} });
  await settle();
  assert.equal(home().querySelector("[data-file]"), null);
  assert.match(home().querySelector(".gwt-home__composer-status").textContent, /answer to a question carries no files/);
});

const dragged = (window, kind, files) => {
  const event = new window.Event(kind, { bubbles: true, cancelable: true });
  event.dataTransfer = { types: ["Files"], files, dropEffect: "copy" };
  return event;
};

// pm-conversation-home FR-054 (AC-055).
test("a file dropped anywhere on the conversation is attached, and beside it the browser opens nothing", async () => {
  const { document, home, load } = fixture();
  load([alpha], [project(alpha, [dOld])]);
  globalThis.window.__gwtAttachmentUploader = async ({ file }) => ({ upload_id: `id-${file.name}` });
  const message = home().querySelector("[data-home-greeting] p");
  message.dispatchEvent(dragged(window, "dragover", []));
  await settle();
  assert.ok(home().hasAttribute("data-files-over"), "the box shows where the file goes");
  const drop = dragged(window, "drop", [{ name: "notes.txt", type: "text/plain" }]);
  message.dispatchEvent(drop);
  await settle();
  assert.equal(drop.defaultPrevented, true);
  assert.equal(home().hasAttribute("data-files-over"), false);
  assert.match(home().querySelector(".gwt-home__composer").textContent, /notes\.txt/);

  const beside = dragged(window, "drop", [{ name: "other.txt" }]);
  document.querySelector(".app-head, header, body").dispatchEvent(beside);
  assert.equal(beside.defaultPrevented, true, "the page stays gwt");
  assert.doesNotMatch(home().textContent, /other\.txt/);
});

// pm-conversation-home FR-056 (AC-057).
test("where a person types by touch, Enter is a new line and the button sends", async () => {
  const { home, load, sends } = fixture();
  load([alpha], [project(alpha, [])]);
  const draft = () => home().querySelector(".gwt-home__draft");
  const enter = extra => {
    let stopped = false;
    handlers(draft()).onKeyDown({ key: "Enter", currentTarget: draft(), preventDefault() { stopped = true; }, ...extra });
    return stopped;
  };
  handlers(draft()).onChange({ target: { value: "Look at the footer" } });
  await settle();
  window.matchMedia = query => ({ matches: query === "(hover: none) and (pointer: coarse)" });
  assert.equal(enter(), false, "the box starts a new line");
  assert.equal(sends().length, 0);
  assert.equal(enter({ metaKey: true }), true, "a keyboard at hand still sends");
  assert.equal(sends().length, 1);
  window.matchMedia = () => ({ matches: false });
  assert.equal(enter({ shiftKey: true }), false);
  assert.equal(enter({ keyCode: 229 }), false, "the end of a conversion is no Enter");
});

// pm-conversation-home FR-060 (AC-061).
test("while gwt cannot be reached, what is written stays and cannot be sent", async () => {
  const { app, home, load, sockets, timers } = fixture();
  load([alpha], [project(alpha, [])]);
  handlers(home().querySelector(".gwt-home__draft")).onChange({ target: { value: "Look at the footer" } });
  await settle();
  const send = () => home().querySelector("[data-home-send]");
  const said = () => home().querySelector(".gwt-home__composer-status").textContent;
  assert.equal(send().disabled, false);
  sockets[0].close();
  sockets[0].handlers.close();
  await settle();
  assert.equal(send().disabled, true);
  assert.match(said(), /cannot be reached.*What you wrote stays here/);
  assert.doesNotMatch(said(), /[Rr]econnect/, "there is no such button");
  timers.at(-1)();
  sockets.at(-1).open();
  await settle();
  assert.deepEqual([send().disabled, said(), handlers(home().querySelector(".gwt-home__draft")).value], [false, "", "Look at the footer"]);
});

// pm-conversation-home FR-063 (AC-064).
test("a sent picture is seen large when it is pressed, one after the other, and Escape goes back", async () => {
  const { document, home, load, sends, socket } = fixture();
  load([alpha], [project(alpha, [])]);
  globalThis.window.__gwtAttachmentUploader = async ({ file }) => ({ upload_id: `id-${file.name}` });
  const made = URL.createObjectURL;
  URL.createObjectURL = file => `blob:${file.name}`;
  try {
    handlers(home()).onDrop({ dataTransfer: { files: [{ name: "a.png", type: "image/png" }, { name: "notes.txt" }, { name: "b.png", type: "image/png" }] }, preventDefault() {} });
    await settle();
  } finally { URL.createObjectURL = made; }
  handlers(home().querySelector(".gwt-home__composer")).onSubmit({ preventDefault() {} });
  socket.deliver({ kind: "pane_send_result", request_id: sends()[0].request_id, ok: true });
  await settle();
  const sent = home().querySelector("[data-home-sent]");
  assert.deepEqual([...sent.querySelectorAll("[data-picture]")].map(node => node.dataset.picture), ["a.png", "b.png"]);
  assert.equal(sent.querySelector(".gwt-home__attachments").textContent, "notes.txt");
  await click(sent.querySelector('[data-picture="b.png"]'));
  const viewer = () => document.querySelector("body > [data-picture-viewer] [role=dialog]");
  assert.deepEqual([viewer().getAttribute("aria-label"), viewer().querySelector("img").getAttribute("src")], ["b.png", "blob:b.png"]);
  await click(viewer().querySelector('[aria-label="Next picture"]'));
  assert.match(viewer().textContent, /a\.png1 of 2/);
  document.dispatchEvent(Object.assign(new window.Event("keydown", { bubbles: true, cancelable: true }), { key: "Escape" }));
  await settle();
  assert.equal(viewer(), null);
});

test("words for a question that ended meanwhile are kept, not sent to the PM", async () => {
  const { app, socket, home, topics, reads, sends, answers, load } = fixture();
  load([alpha], [project(alpha, [dNew, dOld])]);
  const read = projects => { socket.deliver({ kind: "hub_state", hub: { app_version: "9.9.9", projects: [alpha], recent_projects: [] } });
    socket.deliver({ kind: "home_conversation", request_id: reads().at(-1).request_id, projects }); };
  const status = () => home().querySelector(".gwt-home__composer-status").textContent;
  await click(topics()[0].querySelector("[data-home-reply]"));
  assert.match(home().querySelector("[data-home-replychip]").textContent, /Approve the plan for the refresh/);
  read([project(alpha, [], { waiting_count: null, error: "The queue is busy." })]);
  await settle();
  assert.match(status(), /cannot be checked right now/);
  read([project(alpha, [dNew])]);
  await settle();
  assert.match(home().querySelector("[data-home-replychip]").textContent, /Approve the plan for the refresh/);
  assert.match(status(), /no longer open/);
  assert.equal(app.home.actions.submit("Yes, but on Monday", alpha.project_key), false);
  assert.deepEqual([sends().length, answers().length], [0, 0]);
  await click(home().querySelector(".gwt-home__replychip-clear"));
  assert.equal(status(), "");
  assert.equal(app.home.actions.submit("Yes, but on Monday", alpha.project_key), true, "sent as a message once the person says so");
  assert.equal(sends().length, 1);
});
