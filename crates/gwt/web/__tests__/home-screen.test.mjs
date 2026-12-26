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
  const messages = () => [...document.querySelectorAll(".gwt-home__timeline > .gwt-home__msg:not([data-home-greeting])")];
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
  assert.match(home.messages()[0].textContent, /Answered: Yes|Answered: 1\. Yes/);
  assert.equal(home.messages()[0].querySelector("[data-home-option]"), null);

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
  assert.equal(home.$("[data-home-cancel]"), null, "a message already passed on is moved, not cancelled");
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
  assert.equal(home.document.querySelectorAll("[data-home-candidates] [data-home-move]").length, 2);
  await click(home.$("[data-home-cancel]"));
  const [cancel] = home.sent("home_message_cancel");
  assert.equal(cancel.message_id, "6");
  home.socket.deliver({ kind: "home_message_result", request_id: cancel.request_id, message_id: "6", ok: false, error: "late" });
  await settle();
  assert.match(home.$(".gwt-home__status--error").textContent, /was not made/);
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
