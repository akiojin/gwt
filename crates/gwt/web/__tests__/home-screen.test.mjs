/* Issue #7007 (SPEC pm-conversation-home FR-023 to FR-026, FR-036) — Home: the
 * chat with the overall Project Manager, and what waits beside it.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { mountHubApp } from "../hub-app.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const ALPHA = "0123456789abcdef", BETA = "fedcba9876543210";
// One moment for the whole file: what was made at the same minute keeps its order.
const now = Date.now();
const at = minutes => new Date(now - minutes * 60_000).toISOString();
const decision = (id, question, extra = {}) => ({ id, question, materials: question, options: ["Yes", "No"],
  recommendation: "Yes", reason: null, impact: null, status: "open", created_at: at(20), deferred_seq: null, ...extra });
const projectView = (key, title, decisions = [], messages = []) => ({ project_key: key, title, pm_available: true,
  waiting_count: decisions.length, decisions,
  conversation: { availability: "available", conversation_id: `c-${key}`, messages } });
const pm = { name: "Tsumugi", avatar: null };
const overall = (messages, extra = {}) => ({ pm_state: "running", replying: false, messages, before: null,
  waiting_total: 0, unreadable: [], error: null, ...extra });
const owner = (id, minutes, text, extra = {}) => ({ id, at: at(minutes), author: "owner", text, cancelled: false,
  sent_to: [], candidates: [], source: null, decision: null, ...extra });
const fromPm = (id, minutes, text, extra = {}) => ({ ...owner(id, minutes, text, extra), author: "pm" });
const sentTo = (key, name, state = "delivered", theme = null) => ({ project_key: key, name, theme, state });

const settle = async () => {
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
};
const click = async node => { node.click(); await settle(); };

function fixture(search = "") {
  const { document, window } = parseHTML(indexHtml);
  globalThis.document = document;
  globalThis.window = window;
  let socket = null;
  const ticks = [];
  class FakeSocket {
    static OPEN = 1;
    constructor() { this.readyState = 0; this.handlers = {}; this.sent = []; socket = this; }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    send(raw) { this.sent.push(JSON.parse(raw)); }
    close() { this.readyState = 3; }
    deliver(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  mountHubApp({ document, window: Object.assign(window, {
    location: { href: `http://127.0.0.1:4545/${search}`, pathname: "/" }, WebSocket: FakeSocket,
    setTimeout: () => 1, clearTimeout() {}, setInterval: callback => ticks.push(callback), clearInterval() {},
  }) });
  socket.readyState = 1;
  socket.handlers.open();
  const sent = kind => socket.sent.filter(message => message.kind === kind);
  const read = extra => socket.deliver({ kind: "home_conversation",
    request_id: sent("load_home_conversation").at(-1).request_id, pm, ...extra });
  const load = async (projects, all) => {
    socket.deliver({ kind: "hub_state", hub: { app_version: "9.9.9", recent_projects: [],
      projects: projects.map(project => ({ id: project.title, project_key: project.project_key, title: project.title, kind: "git" })) } });
    read({ projects, all });
    await settle();
  };
  const $ = selector => document.querySelector(selector);
  // linkedom has no input value tracking, so the draft goes to React's handler.
  const handlers = node => node[Object.keys(node).find(key => key.startsWith("__reactProps"))];
  const type = async text => {
    handlers($(".gwt-home__draft")).onChange({ target: { value: text } });
    await settle();
  };
  const submit = async () => {
    handlers($(".gwt-home__composer")).onSubmit({ preventDefault() {} });
    await settle();
  };
  const messages = () => [...document.querySelectorAll(".gwt-home__timeline > :is(.gwt-home__msg, .gwt-home__line):not([data-home-greeting])")];
  const draft = () => handlers($(".gwt-home__draft")).value;
  return { document, socket, sent, read, load, $, type, submit, draft, messages, tick: () => ticks.forEach(run => run()) };
}

test("AC-021: Home is one chat with nothing to switch, with or without the overall PM", async () => {
  for (const all of [undefined, overall([fromPm("1", 5, "Both are on track.")])]) {
    const home = fixture();
    await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], all);
    assert.ok(home.$("[data-home]"));
    assert.equal(home.document.querySelectorAll(".home-screen nav").length, 0);
    assert.equal(home.$("[data-home-needs]"), null, "nothing waits, so nothing stands beside the chat");
    assert.equal(home.$(".gwt-home__name").textContent, "Project Manager");
    assert.equal(/Overall Project Manager/.test(home.$(".gwt-home__sub").textContent), Boolean(all));
    assert.equal(Boolean(home.$(".gwt-home__composer select")), !all, "the overall PM chooses the project");
  }
});

test("AC-035: what waits in every project stands beside the chat and opens where it is answered", async () => {
  const deferred = decision("d-5", "Rename it?", { issue: null, deferred_seq: 1 });
  const projects = [projectView(ALPHA, "Alpha"),
    projectView(BETA, "Beta", [decision("d 4", "Publish on Friday?", { issue: 31 }), deferred])];
  for (const all of [undefined, overall([])]) {
    const home = fixture();
    await home.load(projects, all);
    const side = home.$("[data-home-needs]");
    assert.deepEqual([...side.querySelectorAll("[data-home-needs-project]")].map(node => [node.textContent, node.getAttribute("href")]),
      [["Beta2", `/p/${BETA}?view=needs`]], "a project where nothing waits is not listed");
    const items = [...side.querySelectorAll("[data-home-needs-item]")];
    assert.match(items[0].textContent, /Publish on Friday\?.*#31 · 20/);
    assert.deepEqual(items.map(node => node.getAttribute("href")), [`/p/${BETA}?view=needs&decision=d+4`, `/p/${BETA}?view=needs&decision=d-5`]);
    const toggle = side.querySelector("button");
    assert.match(toggle.textContent, /Needs you2Beta 2/);
    await click(toggle);
    assert.equal(toggle.getAttribute("aria-expanded"), "true");
    assert.ok(side.hasAttribute("data-open"));

    const before = home.sent("home_answer_decision").length;
    await click(home.$('[data-decision-waiting] [data-home-option="0"]'));
    const answer = home.sent("home_answer_decision")[before];
    home.socket.deliver({ kind: "decision_result", request_id: answer.request_id, decision_id: answer.decision_id, ok: true, decisions: { waiting_count: 1, items: [deferred] } });
    await settle();
    assert.deepEqual([...home.document.querySelectorAll("[data-home-needs-item]")].map(node => node.dataset.homeNeedsItem), [`${BETA}:d-5`]);
  }
});

// SPEC pm-conversation-home FR-067 (AC-068).
test("a question that waited since before this page is told once it is taken back, and no message is lost", async () => {
  const home = fixture();
  const waiting = decision("q", "Publish on Friday?", { created_at: at(500) });
  const inChat = (minutes, item) => fromPm(item.id, minutes, "", { decision: { project_key: BETA, name: "Beta", decision: item } });
  const talk = (from, to) => Array.from({ length: from - to + 1 }, (_, index) => owner(`m${from - index}`, from - index, `Message ${from - index}`));
  const texts = () => home.messages().map(node => /Message \d+|Publish on Friday/.exec(node.textContent)?.[0]);
  const all = messages => overall(messages, { before: "more" });
  await home.load([projectView(BETA, "Beta", [waiting])], all([inChat(500, waiting), ...talk(30, 28)]));
  // Newer messages push the page on; the question still comes with it.
  home.tick();
  home.read({ projects: [projectView(BETA, "Beta", [waiting])], all: all([inChat(500, waiting), ...talk(29, 26)]) });
  await settle();
  assert.deepEqual(texts(), ["Publish on Friday", "Message 30", "Message 29", "Message 28", "Message 27", "Message 26"]);
  const gone = { ...waiting, status: "withdrawn", withdrawal: { gone: "expired", subject: "Friday", reason: "Friday has passed.", withdrawn_at: at(25) } };
  home.tick();
  home.read({ projects: [projectView(BETA, "Beta")], all: all([...talk(28, 26), inChat(25, gone)]) });
  await settle();
  assert.deepEqual(texts(), ["Message 30", "Message 29", "Message 28", "Message 27", "Message 26", "Publish on Friday"]);
  assert.match(home.messages().at(-1).textContent, /Beta.*Taken back: Friday has passed\./);
  // Decided after all, it is an old question again, and the messages stay.
  const again = { ...waiting, earlier: [{ withdrawal: gone.withdrawal, reopened_at: at(1) }] };
  home.tick();
  home.read({ projects: [projectView(BETA, "Beta", [again])], all: all([inChat(500, again), ...talk(27, 24)]) });
  await settle();
  assert.deepEqual(texts(), ["Publish on Friday", "Message 30", "Message 29", "Message 28", "Message 27", "Message 26", "Message 25", "Message 24"]);
  // What no project that is open here asked cannot be taken up from here.
  home.tick();
  home.read({ projects: [projectView(ALPHA, "Alpha")], all: all([...talk(27, 24), inChat(5, gone)]) });
  await settle();
  assert.equal(home.document.querySelector("[data-home-decide]"), null);
});

// project-per-browser-tab FR-052.
test("without the overall PM, Home tells what was taken back lately, unless it was an old question", async () => {
  const home = fixture();
  const gone = (id, minutes, extra) => decision(id, `Question ${id}?`, { created_at: at(minutes + 60), ...extra, withdrawal: { gone: "expired", subject: "Friday", reason: "Too late.", withdrawn_at: at(minutes) } });
  await home.load([{ ...projectView(ALPHA, "Alpha", [], []), withdrawn: [gone("new", 5), gone("old", 5000), gone("asked-long-ago", 5, { created_at: at(70_000) })] }], null);
  assert.deepEqual([...home.document.querySelectorAll("[data-home-withdrawn]")].map(node => node.dataset.homeWithdrawn), [`${ALPHA}:new`]);
});

// pm-conversation-home FR-071.
test("on Home each project tells its own newest beginning, and none from before the messages read", async () => {
  const home = fixture();
  const began = (...minutes) => minutes.map(ago => ({ at: at(ago), reason: `${ago} minutes ago` }));
  const talk = (key, title, messages, minutes, hasOlder = false) => {
    const project = projectView(key, title, [], messages);
    return { ...project, conversation: { ...project.conversation, has_older: hasOlder }, new_conversations: began(...minutes) };
  };
  const said = { id: "m-1", role: "assistant", text: "I am here", timestamp: at(100) };
  await home.load([talk(ALPHA, "Alpha", [said], [200, 40, 20], true), talk(BETA, "Beta", [], [50, 30])], null);
  const lines = [...home.document.querySelectorAll('[data-chat-notice="new-conversation"]')].map(node => node.textContent.match(/\d+ minutes ago/)[0]);
  assert.deepEqual(lines, ["30 minutes ago", "20 minutes ago"]);
});

// pm-conversation-home FR-071.
test("the chat with the overall PM says nothing of an old question that was taken back", async () => {
  const home = fixture();
  const gone = (id, asked) => decision(id, `Question ${id}?`, { created_at: at(asked), status: "withdrawn", withdrawal: { gone: "expired", subject: "Friday", reason: "Too late.", withdrawn_at: at(1) } });
  const told = [gone("new", 60), gone("old", 70_000)].map((item, index) => fromPm(`m-${index}`, 1, item.question, { decision: { project_key: ALPHA, name: "Alpha", decision: item } }));
  await home.load([projectView(ALPHA, "Alpha")], overall(told));
  const text = home.$(".gwt-home__timeline").textContent;
  assert.match(text, /Question new\?/);
  assert.doesNotMatch(text, /Question old\?/);
});

// project-per-browser-tab FR-052.
test("the chat of Home does not bring back what was answered days ago", async () => {
  const home = fixture();
  const answered = (id, minutes) => ({ id, issue: null, question: `Question ${id}?`, answer: { text: "1. Yes", by: "user", answered_at: at(minutes) } });
  await home.load([{ ...projectView(ALPHA, "Alpha"), answered: [answered("new", 5), answered("old", 5000)] }], overall([owner("m-1", 2, "Go on")]));
  const text = home.$(".gwt-home__timeline").textContent;
  assert.match(text, /Question new\?/);
  assert.doesNotMatch(text, /Question old\?/);
});

test("AC-035: a project whose decisions cannot be read is named in the chat, never counted as none", async () => {
  const home = fixture();
  await home.load([{ ...projectView(ALPHA, "Alpha"), error: "busy" }, projectView(BETA, "Beta", [decision("d-6", "Merge it?")])], overall([]));
  assert.match(home.$(".gwt-home__note--error").textContent, /Alpha could not be read/);
  assert.equal(home.document.querySelectorAll("[data-home-needs-project]").length, 1);
});

test("AC-022: All sends to the overall PM and answers any project's decision in the chat", async () => {
  const home = fixture();
  const waiting = decision("d-1", "Publish on Friday?");
  const projects = [projectView(ALPHA, "Alpha"), projectView(BETA, "Beta", [waiting])];
  await home.load(projects, overall([fromPm("1", 10, "", { decision: { project_key: BETA, name: "Beta", decision: waiting } })]));
  const card = home.messages()[0];
  assert.match(card.querySelector(".gwt-home__meta").textContent, /Beta/);
  await click(card.querySelector('[data-home-option="0"]'));
  const answer = home.sent("home_answer_decision")[0];
  assert.deepEqual([answer.project_key, answer.decision_id, answer.answer], [BETA, "d-1", "1. Yes"]);
  home.socket.deliver({ kind: "decision_result", request_id: answer.request_id, decision_id: "d-1", ok: true, decisions: { waiting_count: 0, items: [] } });
  await settle();
  assert.match(home.messages()[0].textContent, /Publish on Friday\?.*Answered: Yes/);
  assert.equal(home.messages()[0].querySelector("[data-home-option]"), null);
  // The record has the answer too, and it can be taken back from here.
  const answered = { ...waiting, status: "answered", answer: { text: "1. Yes", by: "user", answered_at: at(0) } };
  const kept = extra => overall([fromPm("1", 10, "", { decision: { project_key: BETA, name: "Beta", decision: { ...answered, ...extra } } })]);
  home.read({ projects: [projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], all: kept() });
  await settle();
  await click(home.messages()[0].querySelector("[data-home-take-back]"));
  const back = home.sent("home_reopen_decision")[0];
  assert.deepEqual([back.project_key, back.decision_id], [BETA, "d-1"]);
  home.socket.deliver({ kind: "decision_result", request_id: back.request_id, decision_id: "d-1", ok: false, error: "It was already sent." });
  await settle();
  assert.match(home.messages()[0].querySelector('[role="alert"]').textContent, /already sent/);

  // The PM took it back: it stays, with why, and can be decided from here (AC-068).
  const { answer: _answer, ...open } = answered;
  const gone = { ...open, status: "withdrawn", withdrawal: { gone: "pr_merged", subject: "PR #9", reason: "It went in as it was.", withdrawn_at: at(0) } };
  const takenBack = extra => overall([fromPm("1", 10, "", { decision: { project_key: BETA, name: "Beta", decision: { ...gone, ...extra } } })]);
  home.read({ projects: [projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], all: takenBack() });
  await settle();
  assert.match(home.messages()[0].textContent, /Publish on Friday\?.*Taken back: It went in as it was\./);
  await click(home.messages()[0].querySelector("[data-home-decide]"));
  assert.equal(home.sent("home_reopen_decision").at(-1).decision_id, "d-1");
  home.socket.deliver({ kind: "decision_result", request_id: home.sent("home_reopen_decision").at(-1).request_id, decision_id: "d-1", ok: true, decisions: { waiting_count: 1, items: [{ ...waiting, earlier: [{ withdrawal: gone.withdrawal, reopened_at: at(0) }] }] } });
  await settle();
  assert.ok(home.messages()[0].querySelector("[data-home-option]"), "it waits here again");

  await home.type("Stop releases until January");
  await home.submit();
  const [message] = home.sent("home_pm_send");
  assert.equal(message.text, "Stop releases until January");
  assert.equal("project_key" in message, false);
  home.socket.deliver({ kind: "pane_send_result", ok: true, request_id: message.request_id, message_id: "9" });
  await settle();
  assert.match(home.messages().at(-1).textContent, /Received/);
  assert.equal(home.draft(), "");
  home.read({ projects, all: overall([owner("9", 0, "Stop releases until January")]) });
  await settle();
  assert.equal(home.messages().filter(node => /Stop releases/.test(node.textContent)).length, 1);
});

// decision-queue FR-026 (AC-016): the overall PM's own question.
test("the overall PM's own question is answered in the chat, and no project is made of it", async () => {
  const OWN = "00000000000000aa", projects = [projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")];
  const asked = decision("d-7", "Which project first?", { options: ["Alpha", "Beta"] });
  const queue = (decisions = [], extra = {}) => ({ project_key: OWN, title: "Overall PM", pm_available: false, waiting_count: decisions.length, decisions, ...extra });
  const chat = (question, own) => overall([fromPm("1", 10, "", { decision: { project_key: OWN, name: "Overall PM", decision: question } })], { own });
  const home = fixture();
  await home.load(projects, chat(asked, queue([asked])));
  const card = () => home.messages()[0];
  assert.match(card().textContent, /Overall PM.*Which project first\?/s);
  assert.equal(card().querySelectorAll("[data-home-option]").length, 2);
  assert.match(home.$(".gwt-home__sub").textContent, /1 decision needs you/);
  assert.deepEqual([...home.document.querySelectorAll("[data-home-needs-project], [data-home-needs-item]")].map(node => node.getAttribute("href")),
    ["/?view=decisions", "/?view=decisions"], "it has no project page");

  await click(card().querySelector('[data-home-option="0"]'));
  const [answer] = home.sent("home_answer_decision");
  assert.deepEqual([answer.project_key, answer.decision_id, answer.answer], [OWN, "d-7", "1. Alpha"]);
  home.socket.deliver({ kind: "decision_result", request_id: answer.request_id, decision_id: "d-7", ok: true, decisions: { waiting_count: 0, items: [] } });
  await settle();
  assert.match(card().textContent, /Answered: Alpha/);
  assert.match(home.$(".gwt-home__sub").textContent, /No decision needs you/);
  assert.equal(home.$("[data-home-needs]"), null);

  home.tick();
  // One that ended elsewhere has no buttons, and says so.
  home.read({ projects, all: chat({ ...asked, id: "d-8" }, queue()) });
  await settle();
  const ended = home.messages().find(node => /no longer open/.test(node.textContent));
  assert.equal(ended.querySelectorAll("[data-home-option], [data-home-own]").length, 0);

  // Taken back, it can be decided after all.
  const gone = { ...asked, status: "withdrawn", withdrawal: { gone: "expired", subject: "Dec 24", reason: "Too late.", withdrawn_at: at(0) } };
  home.tick();
  home.read({ projects, all: chat({ ...gone, id: "d-9" }, queue([], { withdrawn: [{ ...gone, id: "d-9" }] })) });
  await settle();
  await click(home.$("[data-home-decide]"));
  assert.deepEqual([home.sent("home_reopen_decision")[0].project_key, home.sent("home_reopen_decision")[0].decision_id], [OWN, "d-9"]);

  // It is not a project to write to or to pass a message to.
  assert.equal(home.document.querySelectorAll(".gwt-home__composer select option").length, 0);
  assert.doesNotMatch(home.$(".gwt-home__greeting, [data-home-greeting]").textContent, /Overall PM\b/);

  // The page of all decisions has it beside those of the projects.
  const list = fixture("?view=decisions");
  await list.load([projectView(ALPHA, "Alpha", [decision("d-1", "Ship it?")])], chat(asked, queue([asked])));
  const cards = [...list.document.querySelectorAll("[data-need-card], .need-card")].map(node => node.textContent);
  assert.equal(cards.filter(text => /Which project first\?/.test(text)).length, 1);
  assert.equal(cards.length, 2);

  // An unreadable queue is said, never counted as none.
  const lost = fixture();
  await lost.load(projects, overall([], { own: queue([], { error: "busy" }), unreadable: [{ project_key: OWN, name: "Overall PM", reason: "busy" }] }));
  assert.match(lost.document.body.textContent, /Decisions for Overall PM could not be read/);
  assert.match(lost.$(".gwt-home__sub").textContent, /unavailable/);
});

test("a waiting decision is in All even when no loaded message carries it", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha", [decision("d-2", "Keep the old address?")])], overall([]));
  assert.match(home.messages()[0].textContent, /Keep the old address\?/);
  assert.ok(home.messages()[0].querySelector("[data-home-option]"));
});

test("AC-023: a message shows where it went and one action moves it", async () => {
  const home = fixture();
  const projects = [projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")];
  await home.load(projects, overall([owner("5", 3, "Use the white photo", { sent_to: [sentTo(ALPHA, "Alpha", "delivered", "Winter page")] })]));
  const target = home.$(".gwt-home__route-target");
  assert.match(target.textContent, /Alpha.*Winter page.*Passed on/);
  await click(home.$(`[data-home-move="${BETA}"]`));
  const [move] = home.sent("home_message_move");
  assert.deepEqual([move.message_id, move.project_keys], ["5", [BETA]]);
  home.socket.deliver({ kind: "home_message_result", request_id: move.request_id, message_id: "5", ok: true, error: null });
  await settle();
  assert.match(home.$(".gwt-home__route-target").textContent, /Beta.*Waiting/);
});

test("AC-023: an undecided message offers its candidates and can be cancelled", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], overall([
    owner("6", 2, "Make it larger", { candidates: [sentTo(ALPHA, "Alpha", "queued"), sentTo(BETA, "Beta", "queued")] })]));
  assert.equal(home.document.querySelectorAll("[data-home-candidates] > label").length, 2);
  await click(home.$("[data-home-cancel]"));
  const [cancel] = home.sent("home_message_cancel");
  assert.equal(cancel.message_id, "6");
  home.socket.deliver({ kind: "home_message_result", request_id: cancel.request_id, message_id: "6", ok: false, error: "late" });
  await settle();
  assert.match(home.$(".gwt-home__status--error").textContent, /was not made/);
});

// FR-057.
test("AC-058: a message that was passed on can still be cancelled, once what that does is read", async () => {
  const home = fixture();
  const projects = [projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")];
  const said = extra => overall([owner("5", 3, "Use the white photo", { sent_to: [sentTo(ALPHA, "Alpha"), sentTo(BETA, "Beta", "queued")], ...extra })]);
  await home.load(projects, said());
  await click(home.$("[data-home-cancel]"));
  assert.equal(home.sent("home_message_cancel").length, 0);
  assert.match(home.$("[data-home-cancel-ask]").textContent, /Alpha already has it\. Its PM is told to stop.*What is done stays done/, "Beta never had it");
  await click(home.$("[data-home-cancel-ask] button"));
  assert.equal(home.$("[data-home-cancel-ask]"), null);
  await click(home.$("[data-home-cancel]"));
  await click(home.$("[data-home-cancel-confirm]"));
  const [cancel] = home.sent("home_message_cancel");
  assert.equal(cancel.message_id, "5");
  home.socket.deliver({ kind: "home_message_result", request_id: cancel.request_id, message_id: "5", ok: true, error: null });
  await settle();
  assert.match(home.messages()[0].textContent, /Use the white photo.*Cancelled\. A PM that already had it is told to stop/);
  assert.equal(home.$("[data-home-cancel], [data-home-route], [data-home-move]"), null);
  home.read({ projects, all: said({ cancelled: true }) });
  await settle();
  assert.equal(home.$("[data-home-route]"), null, "the record then says passed on for all of them, which is not so");
});

test("AC-036: an undecided message goes to every project chosen, also one the PM did not name", async () => {
  const home = fixture();
  const GAMMA = "1111222233334444";
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta"), projectView(GAMMA, "Gamma")], overall([
    owner("6", 2, "Update the year", { candidates: [sentTo(ALPHA, "Alpha", "queued", "Winter page"), sentTo(BETA, "Beta", "queued")] })]));
  const pass = () => home.$("[data-home-pass]");
  const choose = async key => { home.$(`[data-home-candidate="${key}"]`).click(); await settle(); };
  assert.match(home.$("[data-home-candidates] > label").textContent, /Alpha.*Winter page/);
  assert.equal(pass().disabled, true, "nothing is chosen for the person");
  await choose(ALPHA);
  assert.equal(pass().textContent, "Pass on");
  await choose(GAMMA);
  assert.equal(pass().textContent, "Pass on to 2 projects");
  await click(pass());
  assert.deepEqual(home.sent("home_message_move").map(({ message_id: id, project_keys: keys }) => [id, keys]), [["6", [ALPHA, GAMMA]]]);
});

test("AC-037: a passed message says why it is not read yet", async () => {
  const home = fixture();
  const GAMMA = "1111222233334444", DELTA = "5555666677778888", OMEGA = "9999000011112222";
  const limit = { returns_at: new Date(Date.now() + 3_600_000).toISOString() };
  await home.load([{ ...projectView(ALPHA, "Alpha"), pm_limit: limit }, projectView(BETA, "Beta"), projectView(GAMMA, "Gamma"), projectView(OMEGA, "Omega")],
    overall([owner("5", 3, "Use the white photo", { sent_to: [sentTo(ALPHA, "Alpha", "queued"),
      { ...sentTo(BETA, "Beta", "queued"), reason: "This project's PM is not running." }, sentTo(GAMMA, "Gamma", "queued"),
      { ...sentTo(DELTA, "Delta", "unavailable"), reason: "The project is not open." }, sentTo(OMEGA, "Omega")] })]));
  const rows = [...home.document.querySelectorAll(".gwt-home__route-item")].map(node => node.textContent);
  assert.match(rows[0], /Alpha.*usage limit\. It reads this when the limit resets \(\S+ at \d\d:\d\d\)/);
  assert.match(rows[1], /Beta.*is not running/);
  assert.match(rows[2], /Gamma.*finishes what it is on/);
  assert.match(rows[3], /Delta.*Not passed on yet.*project is closed.*Open it and pass this on/);
  assert.equal(rows[4], "OmegaPassed on");
  let opened = null;
  home.document.defaultView.location.assign = url => { opened = url; };
  await click(home.$(".gwt-home__route-target"));
  assert.equal(opened, `/p/${ALPHA}?view=chat`);
  // Its address opens a closed project, and what waits for it goes on (AC-062).
  await click(home.$("[data-home-open-project]"));
  assert.equal(opened, `/p/${DELTA}?view=chat`);
});

// FR-062 (AC-063).
test("who speaks stands above the balloon, once while they go on, and a project's own chat does not repeat its name", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], overall([owner("1", 60, "Check it"), owner("2", 59, "And the footer"),
    fromPm("3", 50, "Both pass."), fromPm("4", 49, "Merged."), fromPm("5", 20, "Alpha is done.")]));
  const names = home.messages().map(node => node.querySelector(".gwt-home__meta-name")?.textContent ?? null);
  assert.deepEqual(names, ["You", null, "Project Manager", null, "Project Manager"], "after a while the name and the time stand there again");
  assert.deepEqual(home.messages().map(node => node.querySelector(".gwt-home__words").textContent), ["Check it", "And the footer", "Both pass.", "Merged.", "Alpha is done."]);
  assert.equal(home.messages()[1].getAttribute("aria-label"), "You");
  assert.ok(home.messages()[3].querySelector("[data-home-reply]"), "each can be answered");
  assert.equal(home.$("[data-home-to]").textContent, "To Project Manager");
  assert.equal(home.$("[data-home-send]").getAttribute("aria-label"), "Send");
});

test("while the first read is under way the chat shows the shape of words", async () => {
  const home = fixture();
  assert.equal(home.$("[data-home-greeting] [role=status]").getAttribute("aria-label"), "Checking what needs you…");
  await home.load([projectView(ALPHA, "Alpha")], undefined);
  assert.equal(home.$(".gwt-home__loading"), null);
});

// FR-061 (AC-062).
test("a task's number in the PM's words opens that task, and no other number does", async () => {
  const home = fixture();
  const tree = [{ type: "paragraph", children: [{ type: "text", text: "Merged #42 and PR #43, see " }, { type: "code", text: "#44" },
    { type: "link", href: "https://example.com", children: [{ type: "text", text: "#45" }] }, { type: "text", text: " and #4a." }] }];
  const said = (id, role, extra) => ({ id, role, text: "Merged #42", timestamp: at(5), ...extra });
  await home.load([projectView(ALPHA, "Alpha", [], [said("m1", "assistant", { text_tree: tree }), said("m2", "user"), said("m3", "assistant")])], undefined);
  assert.deepEqual([...home.document.querySelectorAll("[data-task-number]")].map(node => node.dataset.taskNumber), ["42", "42"]);
  assert.match(home.messages()[0].textContent, /Merged #42 and PR #43, see #44#45 and #4a\./);
  let opened = null;
  home.document.defaultView.location.assign = url => { opened = url; };
  await click(home.$('[data-task-number="42"]'));
  assert.equal(opened, `/p/${ALPHA}?issue=42`);

  const all = fixture();
  await all.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], overall([fromPm("7", 3, "Finished #42.", { source: { project_key: BETA } }), fromPm("8", 2, "Nothing on #42.")]));
  assert.equal(all.document.querySelectorAll("[data-task-number]").length, 1, "whose number it is must be known");
});

test("AC-038: a decision in the chat says what each answer changes and opens its task", async () => {
  const home = fixture();
  const waiting = decision("d-1", "Publish on Friday?", { issue: 42, option_effects: ["Readers see it this week.", "It waits for the photos."] });
  await home.load([projectView(ALPHA, "Alpha", [waiting])], undefined);
  const options = [...home.document.querySelectorAll("[data-home-option]")];
  assert.equal(options[0].textContent, "YesRecommendedReaders see it this week.");
  assert.equal(options[1].textContent, "NoIt waits for the photos.");
  await click(home.$("[data-home-own]"));
  assert.match(home.$("[data-home-replychip]").textContent, /Publish on Friday\?/);
  assert.equal(home.$('[data-home-task="42"]').getAttribute("aria-label"), "Open task #42");
});

test("AC-038: in All, an answer in one's own words goes to the decision's project", async () => {
  const home = fixture();
  const waiting = decision("d-1", "Publish on Friday?");
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta", [waiting])],
    overall([fromPm("1", 10, "", { decision: { project_key: BETA, name: "Beta", decision: waiting } })]));
  await click(home.$("[data-home-own]"));
  await home.type("Only the first page");
  assert.equal(home.$("[data-home-send]").disabled, false);
  await home.submit();
  const [answer] = home.sent("home_answer_decision");
  assert.deepEqual([answer.project_key, answer.decision_id, answer.answer], [BETA, "d-1", "Only the first page"]);
  assert.equal(home.sent("home_pm_send").length, 0);
});

// FR-058 (AC-059).
test("what the PM changed first is no plain question, and the PM can be asked about it", async () => {
  const home = fixture();
  const changed = decision("d-9", "Run five tasks at once?", { target: "pm-operation:1", options: ["Keep", "Put it back"] });
  const allowed = decision("d-8", "Delete the old branch?", { confirms: { operation: "x" } });
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta", [changed, allowed])], overall([]));
  assert.deepEqual(home.messages().map(node => node.querySelector(".gwt-home__chip").textContent).sort(), ["Changed first", "Needs your approval"]);
  await click(home.$('[data-asks="changed"] [data-home-ask]'));
  assert.equal(home.draft(), "About “Run five tasks at once?” (Beta): ");
  assert.equal(home.sent("home_pm_send").length, 0);

  // decision-queue FR-033: in words, never the raw record.
  const told = fixture();
  await told.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta", [{ ...changed, question: "The PM changed whether gwt updates itself. Keep or undo it?", materials: '- t: {"auto_apply_updates":true} (attempt a)',
    changed: { place: "gwt on this computer", older: 1, changes: [{ at: "2026-12-26T06:00:00Z", attempt_id: "a", reason: "A fix waits", rows: [{ label: "Update gwt by itself", before: "Off", after: "On" }] }] } }])], overall([]));
  const words = told.$('[data-asks="changed"]').textContent;
  assert.match(words, /Update gwt by itself: Off → On.*Why: A fix waits.*Changed 2 times\. Needs you shows each change\./s);
  assert.doesNotMatch(words, /auto_apply_updates|attempt/);

  const several = fixture();
  await several.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta", [allowed])], undefined);
  assert.equal(several.$("[data-home-ask]"), null, "which PM would be asked is not known");
});

test("AC-025: a channel tells the overall PM's hand-over from what was written there", async () => {
  const home = fixture();
  const said = (id, minutes, author) => ({ id, role: "user", text: "Use the white photo", timestamp: at(minutes), ...(author ? { author } : {}) });
  await home.load([projectView(ALPHA, "Alpha", [], [said("m1", 9), said("m2", 4, "overall_pm")])], undefined);
  const [own, passed] = home.messages();
  assert.match(own.querySelector(".gwt-home__meta").textContent, /^You/);
  assert.match(passed.querySelector(".gwt-home__meta").textContent, /^Overall Project Manager.*passed on your message/);
  assert.ok(passed.classList.contains("gwt-home__msg--pm"));
});

test("AC-025: the names of sent files stay after a reload", async () => {
  const token = "0123456789abcdef0123456789abcdef";
  const files = `Files: ["/w/.gwt/drop-files/${token}-plan.pdf", "C:\\\\w\\\\.gwt\\\\drop-files\\\\${token}-a \\"b\\".png"]`;
  const names = node => [...node.querySelectorAll("[data-picture], .gwt-home__attachments li")].map(item => item.dataset.picture ?? item.textContent).sort().reverse();
  const channel = fixture();
  await channel.load([projectView(ALPHA, "Alpha", [], [
    { id: "m1", role: "user", text: `Follow these\n\n${files}`, timestamp: at(4) },
    { id: "m2", role: "user", text: 'Read this\n\nFile: "/etc/hosts"', timestamp: at(3) },
    { id: "m3", role: "user", text: 'Read this\n\nFile: "/tmp/drop-files/config.json"', timestamp: at(2) }])], undefined);
  const [sent, typed, near] = channel.messages();
  assert.equal(sent.querySelector("p:not(.gwt-home__meta)").textContent, "Follow these");
  assert.deepEqual(names(sent), ["plan.pdf", 'a "b".png']);
  assert.match(typed.textContent, /\/etc\/hosts/, "a path that gwt did not store stays as it was written");
  assert.match(near.textContent, /\/tmp\/drop-files\/config\.json/);

  const all = fixture();
  await all.load([projectView(ALPHA, "Alpha")], overall([owner("5", 3, "Follow these", { attachments: [{ name: "plan.pdf" }] })]));
  assert.deepEqual(names(all.messages()[0]), ["plan.pdf"]);
});

test("AC-024: a report links to the project PM's own message on that project's page", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")],
    overall([fromPm("7", 3, "Alpha finished the fix.", { source: { project_key: ALPHA, message_id: "m1" } })]));
  assert.equal(home.$("[data-home-source]").getAttribute("href"), `/p/${ALPHA}?view=chat&message=m1`);
});

test("All loads older pages in front of the chat and keeps them on the next read", async () => {
  const home = fixture();
  const projects = [projectView(ALPHA, "Alpha")];
  await home.load(projects, overall([fromPm("20", 2, "Newest")], { before: 20 }));
  const log = home.$(".gwt-home__timeline");
  Object.defineProperties(log, { scrollTop: { value: 0, writable: true }, scrollHeight: { value: 900 }, clientHeight: { value: 300 } });
  log.getBoundingClientRect = () => ({ top: 0, bottom: 300 });
  for (const node of home.messages()) node.getBoundingClientRect = () => ({ top: 0, bottom: 10 });
  log.dispatchEvent(new home.document.defaultView.Event("scroll", { bubbles: true }));
  await settle();
  const older = home.sent("load_home_conversation").at(-1);
  assert.equal(older.all_before, 20);
  home.read({ projects, all: overall([fromPm("19", 9, "Older")]) });
  home.tick();
  home.read({ projects, all: overall([fromPm("20", 2, "Newest"), fromPm("21", 1, "Later")], { before: 20 }) });
  await settle();
  assert.deepEqual(home.messages().map(node => node.querySelector("p:last-child, .markdown")?.textContent), ["Older", "Newest"],
    "the older page stays, and the newest message waits below the place being read");
});

test("a refused read keeps the chat with the overall PM", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha")], overall([fromPm("1", 5, "On track.")]));
  home.tick();
  home.read({ pm: undefined, projects: [{ ...projectView(ALPHA, "Alpha"), error: "busy", conversation: undefined }] });
  await settle();
  assert.match(home.$(".gwt-home__sub").textContent, /Overall Project Manager/);
  assert.match(home.messages()[0].textContent, /On track/);
});

// FR-040 to FR-042 (AC-039, AC-041).
const later = new Date(Date.now() + 3_600_000).toISOString();
const pmNotice = home => home.$('[data-chat-notice="pm"]');
const hint = home => home.$(".gwt-home__composer-status").textContent;

test("AC-039: at its usage limit a PM says when it answers, and what was sent is kept and can be cancelled", async () => {
  const home = fixture();
  const limited = held => ({ ...projectView(ALPHA, "Alpha"), pm_limit: { returns_at: later }, held });
  await home.load([limited([])], undefined);
  assert.match(pmNotice(home).textContent, /usage limit\. It answers \w+ at \d.*What you send is kept/);
  assert.equal(pmNotice(home).querySelector("button"), null, "it goes on by itself");
  assert.match(hint(home), /You can send now\. The PM reads it \w+ at \d/);
  await home.type("Look at the footer");
  assert.equal(home.$("[data-home-send]").disabled, false);
  await home.submit();
  const { request_id: request, name } = home.sent("home_pm_send")[0];
  home.socket.deliver({ kind: "pane_send_result", ok: true, message_id: "h-1", request_id: request });
  home.read({ projects: [{ ...limited([{ id: "h-1", at: at(0), text: "Look at the footer" }]), names: { "h-1": name } }] });
  await settle();
  const said = home.messages().filter(message => message.textContent.includes("Look at the footer"));
  assert.equal(said.length, 1, "shown once");
  assert.match(said[0].textContent, /Kept\. The PM reads it \w+ at \d/);
  assert.equal(home.$("[data-home-reply-waiting], .gwt-home__reply-waiting"), null, "nobody is replying");
  await click(home.$("[data-home-held-cancel]"));
  const cancel = home.sent("home_message_cancel")[0];
  assert.equal(cancel.message_id, "h-1");
  home.socket.deliver({ kind: "home_message_result", request_id: cancel.request_id, message_id: "h-1", ok: true });
  await settle();
  assert.equal(home.messages().filter(message => message.textContent.includes("Look at the footer")).length, 0);
});

test("words of a phone whose access ended are shown as not sent, and can be cancelled", async () => {
  const home = fixture();
  await home.load([{ ...projectView(ALPHA, "Alpha"), pm_limit: { returns_at: later },
    held: [{ id: "h-1", at: at(0), text: "Look at the footer", access_ended: true }] }], undefined);
  const said = home.messages().find(message => message.textContent.includes("Look at the footer"));
  assert.match(said.textContent, /Not sent\. You ended the access of the phone it came from\./);
  assert.doesNotMatch(said.textContent, /The PM reads it/);
  assert.ok(said.querySelector("[data-home-held-cancel]"));
});

test("AC-039: the overall PM tells its own limit in All", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha")], overall([], { pm_limit: { returns_at: null } }));
  assert.match(pmNotice(home).textContent, /overall Project Manager is at its usage limit\. It answers when the limit resets/);
  assert.match(hint(home), /You can send now/);
});

// FR-054, AC-054.
test("AC-054: Home says why the overall PM could not start, and starts it again", async () => {
  const home = fixture();
  const held = pm_hold => overall([], { pm_state: "stopped", pm_hold });
  const block = kind => ({ why: "stopped", block: { kind, reason: "claude ended at once.", required_operation: "x", restart_clears_it: true } });
  const buttons = () => [...pmNotice(home).querySelectorAll("button")].map(button => button.textContent);
  await home.load([projectView(ALPHA, "Alpha")], held(block("launch_failed")));
  assert.match(pmNotice(home).textContent, /overall Project Manager could not start.*claude ended at once\./);
  assert.ok(!home.$("[data-home-pm-note]"), "it is said once");
  assert.deepEqual(buttons(), ["Start again", "Start a new conversation"]);
  await click(pmNotice(home).querySelector("button"));
  const [asked] = home.sent("start_overall_pm");
  assert.equal(asked.new_conversation, undefined);
  assert.deepEqual(buttons(), ["Starting…", "Start a new conversation"]);
  assert.ok([...pmNotice(home).querySelectorAll("button")].every(button => button.disabled));
  home.socket.deliver({ kind: "overall_pm_start", request_id: asked.request_id, error: "The Project Manager is already starting." });
  await settle();
  assert.match(pmNotice(home).textContent, /already starting/);
  assert.deepEqual(buttons(), ["Start again", "Start a new conversation"]);
  // Its earlier conversation may be another one's, so only a new one is offered.
  home.tick();
  home.read({ projects: [projectView(ALPHA, "Alpha")], all: held(block("registration_review")) });
  await settle();
  assert.match(pmNotice(home).textContent, /claude ended at once/, "the refusal went with the state it was for");
  assert.deepEqual(buttons(), ["Start a new conversation"]);
  await click(pmNotice(home).querySelector("button"));
  assert.equal(home.sent("start_overall_pm")[1].new_conversation, true);
  home.tick();
  home.read({ projects: [projectView(ALPHA, "Alpha")], all: overall([], { pm_state: "starting", pm_hold: { why: "starting" } }) });
  await settle();
  assert.ok(!pmNotice(home));
  assert.match(home.$("[data-home-pm-note]").textContent, /is starting/);
  home.tick();
  home.read({ projects: [projectView(ALPHA, "Alpha")], all: held({ why: "asking", detail: "Approval needed" }) });
  await settle();
  assert.match(pmNotice(home).textContent, /waits for an answer in its terminal.*Approval needed/);
  await home.type("Hello");
  assert.equal(home.$("[data-home-send]").disabled, false, "what is sent is kept");
});

test("AC-041: Home says why a project's PM does not answer and leads to the project", async () => {
  const cases = [
    [{ why: "stopped" }, /is not running/, false],
    [{ why: "stopped", block: { kind: "launch_failed", reason: "claude was not found", required_operation: "x", restart_clears_it: true } }, /could not start.*claude was not found/, false],
    [{ why: "asking", detail: "Approval needed" }, /in its terminal.*It says: Approval needed/, true],
    [{ why: "no_account", detail: "no signed-in account for this tool." }, /no account.*No signed-in account for this tool\./, true],
  ];
  for (const [pm_hold, said, sendable] of cases) {
    const home = fixture();
    await home.load([{ ...projectView(ALPHA, "Alpha"), pm_hold }], undefined);
    assert.match(pmNotice(home).textContent, said);
    assert.deepEqual([...pmNotice(home).querySelectorAll("button")].map(button => button.dataset.noticeAction), ["open-project"]);
    await home.type("Hello");
    assert.equal(!home.$("[data-home-send]").disabled, sendable, pm_hold.why);
    assert.notEqual(hint(home), "");
    let opened = null;
    home.document.defaultView.location.assign = url => { opened = url; };
    await click(pmNotice(home).querySelector("button"));
    assert.equal(opened, `/p/${ALPHA}`);
  }
  const home = fixture();
  await home.load([{ ...projectView(ALPHA, "Alpha"), pm_hold: { why: "starting" } }], undefined);
  assert.equal(pmNotice(home), null);
  assert.match(hint(home), /is starting/);
});

test("the overall PM's words can be replied to, and its new conversation is told", async () => {
  const home = fixture();
  await home.load([projectView("a".repeat(16), "Alpha")], overall([fromPm("m-1", 30, "Alpha is done."), owner("m-2", 5, "> Alpha is done.\n\nThanks")],
    { new_conversations: [{ at: at(10), reason: "You asked for a new conversation." }] }));
  assert.equal(home.$("[data-home-terminal]"), null, "Home draws no terminals");
  const kinds = [...home.$(".gwt-home__timeline").children].map(node => node.textContent);
  const mark = kinds.findIndex(text => /overall Project Manager started a new conversation.*You asked/.test(text));
  assert.match(kinds[mark - 1], /Alpha is done/);
  assert.match(kinds[mark + 1], /Thanks/);
  assert.equal(home.$("[data-home-quote]").dataset.homeQuote, "all:m-1");

  await click(home.$("[data-home-reply]"));
  await home.type("Start the next one");
  await home.submit();
  const [send] = home.sent("home_pm_send");
  assert.equal(send.project_key, undefined);
  assert.equal(send.text, "> Alpha is done.\n\nStart the next one");
});

// pm-conversation-home FR-046.
test("a reply to a project's PM keeps its name and waits while the overall PM's chat is there", async () => {
  for (const [role, name] of [["user", "you in Alpha"], ["assistant", "Alpha PM"]]) {
    const home = fixture();
    const projects = [projectView(ALPHA, "Alpha", [], [{ id: "x-1", role, text: "Keep it", timestamp: at(30) }]), projectView(BETA, "Beta")];
    await home.load(projects);
    await click(home.$(`[data-home-reply="${ALPHA}:x-1"]`));
    await home.type("Sure?");
    await home.load(projects, overall([fromPm("m-1", 10, "All good.")]));
    assert.equal(home.$("[data-home-replychip] span").textContent, `Replying to ${name}`);
    await home.submit();
    assert.deepEqual(home.sent("home_pm_send"), []);
    assert.match(home.$(".gwt-home__composer-status").textContent, /^The chat you are replying to is not here right now\./);
  }
});

// pm-conversation-home FR-046, AC-079.
test("an own message in the chat with the overall PM can be replied to once it is passed on, and not when it was cancelled", async () => {
  const home = fixture();
  const messages = [owner("m-1", 30, "Update both", { sent_to: [sentTo(ALPHA, "Alpha"), sentTo(BETA, "Beta")] }), owner("m-2", 20, "Waits", { sent_to: [sentTo(ALPHA, "Alpha"), sentTo(BETA, "Beta", "queued")] }),
    owner("m-3", 15, "Taken back", { cancelled: true }), owner("m-4", 12, "How is it?"), fromPm("m-5", 10, "All good."), owner("m-6", 5, "> **Me:** Update both\n\nIs that done?")];
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], overall(messages));
  const offered = [...home.document.querySelectorAll("[data-home-reply]")].map(node => node.dataset.homeReply);
  assert.deepEqual(offered, ["all:m-1", "all:m-4", "all:m-5", "all:m-6"]);
  assert.equal(home.$("[data-home-quote]").dataset.homeQuote, "all:m-1");
  assert.ok(home.$("[data-home-reply='all:m-1']").closest(".gwt-home__msg").querySelector("[data-home-cancel]"), "it can still be cancelled");
  await click(home.$("[data-home-reply='all:m-6']"));
  await home.type("Tell me");
  await home.submit();
  assert.deepEqual(home.sent("home_pm_send").map(({ text }) => text), ["> **Me:** Is that done?\n\nTell me"]);
  assert.deepEqual([home.sent("home_message_move"), home.sent("home_answer_decision")], [[], []], "nothing of before is done again");

  // One that is passed on while the reply is written is still what it answers;
  // one that is cancelled is not.
  home.socket.deliver({ kind: "pane_send_result", request_id: home.sent("home_pm_send")[0].request_id, ok: true });
  await settle();
  const among = change => home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], overall(messages.map(message => ({ ...message, ...change[message.id] }))));
  await click(home.$("[data-home-reply='all:m-4']"));
  await home.type("The left one");
  await among({ "m-4": { sent_to: [sentTo(ALPHA, "Alpha", "queued")] } });
  assert.match(home.$("[data-home-replychip]").textContent, /How is it\?/);
  await home.submit();
  assert.equal(home.sent("home_pm_send").at(-1).text, "> **Me:** How is it?\n\nThe left one");
  home.socket.deliver({ kind: "pane_send_result", request_id: home.sent("home_pm_send").at(-1).request_id, ok: true });
  await settle();
  await click(home.$("[data-home-reply='all:m-1']"));
  assert.ok(home.$("[data-home-replychip]"), "it is chosen");
  await home.type("And this");
  await among({ "m-1": { cancelled: true } });
  assert.ok(!home.$("[data-home-replychip]"));
  await home.submit();
  assert.equal(home.sent("home_pm_send").at(-1).text, "And this");
});
