/* Issue #7007 (SPEC pm-conversation-home FR-023 to FR-026) — Home's three
 * places: All (the overall Project Manager), Channels (a project's Project
 * Manager) and Sessions (the work of every project).
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { keepHomeQuote } from "../home-quote.js";
import { mountHubApp } from "../hub-app.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const ALPHA = "0123456789abcdef", BETA = "fedcba9876543210";
const at = minutes => new Date(Date.now() - minutes * 60_000).toISOString();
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

function fixture(search = "", sessionStorage = undefined) {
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
    location: { href: `http://127.0.0.1:4545/${search}`, pathname: "/" }, WebSocket: FakeSocket, sessionStorage,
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

test("without the overall PM, Home stays the one conversation", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha")], undefined);
  assert.equal(home.$(".gwt-places"), null);
  assert.ok(home.$("[data-home]"));
});

test("AC-021: Home opens on All and offers three places without a summary panel", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], overall([fromPm("1", 5, "Both are on track.")]));
  assert.deepEqual([...home.document.querySelectorAll(".gwt-places__nav button")].map(node => node.textContent), ["All", "Channels", "Sessions"]);
  assert.equal(home.$('[data-home-open="all"]').getAttribute("aria-current"), "page");
  assert.equal(home.$(".gwt-home__name").textContent, "Project Manager");
  assert.match(home.$(".gwt-home__sub").textContent, /Overall Project Manager/);
  assert.equal(home.$(".gwt-home__composer select"), null);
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
  assert.equal(home.document.querySelectorAll("[data-home-candidates] > label").length, 2);
  await click(home.$("[data-home-cancel]"));
  const [cancel] = home.sent("home_message_cancel");
  assert.equal(cancel.message_id, "6");
  home.socket.deliver({ kind: "home_message_result", request_id: cancel.request_id, message_id: "6", ok: false, error: "late" });
  await settle();
  assert.match(home.$(".gwt-home__status--error").textContent, /was not made/);
});

test("AC-035: an undecided message goes to every project chosen, also one the PM did not name", async () => {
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

test("AC-036: a passed message says why it is not read yet", async () => {
  const home = fixture();
  const GAMMA = "1111222233334444", DELTA = "5555666677778888", OMEGA = "9999000011112222";
  const limit = { returns_at: new Date(Date.now() + 3_600_000).toISOString() };
  await home.load([{ ...projectView(ALPHA, "Alpha"), pm_limit: limit }, projectView(BETA, "Beta"), projectView(GAMMA, "Gamma"), projectView(OMEGA, "Omega")],
    overall([owner("5", 3, "Use the white photo", { sent_to: [sentTo(ALPHA, "Alpha", "queued"),
      { ...sentTo(BETA, "Beta", "queued"), reason: "This project's PM is not running." }, sentTo(GAMMA, "Gamma", "queued"),
      { ...sentTo(DELTA, "Delta", "unavailable"), reason: "The project is not open." }, sentTo(OMEGA, "Omega")] })]));
  const rows = [...home.document.querySelectorAll(".gwt-home__route-item")].map(node => node.textContent);
  assert.match(rows[0], /Alpha.*usage limit\. It reads this when the limit resets \(\S+ \d\d:\d\d\)/);
  assert.match(rows[1], /Beta.*is not running/);
  assert.match(rows[2], /Gamma.*finishes what it is on/);
  assert.match(rows[3], /Delta.*Not passed on yet.*project is closed.*Open Projects/);
  assert.equal(rows[4], "OmegaPassed on");
});

test("AC-037: a decision in the chat says what each answer changes and opens its task", async () => {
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

test("AC-037: in All, an answer in one's own words goes to the decision's project", async () => {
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
  const names = node => [...node.querySelectorAll(".gwt-home__attachments li")].map(item => item.textContent);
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

test("AC-024: a report in All opens the project PM's own message in its channel", async () => {
  const home = fixture();
  const projects = [projectView(ALPHA, "Alpha", [], [{ id: "m1", role: "assistant", text: "Tests pass on #12.", timestamp: at(4) }]), projectView(BETA, "Beta")];
  await home.load(projects, overall([fromPm("7", 3, "Alpha finished the fix.", { source: { project_key: ALPHA, message_id: "m1" } })]));
  await click(home.$("[data-home-source]"));
  assert.equal(home.$(".gwt-home__name").textContent, "Alpha PM");
  assert.match(home.$(".gwt-home__msg.is-highlighted").textContent, /Tests pass on #12/);
  await click(home.$("[data-home-back]"));
  assert.ok(home.$('[data-home-list="channels"]'));
});

test("a channel is the chat with that project's PM and keeps its own draft", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta", [decision("d-3", "Merge it?")])], overall([]));
  await home.type("half written");
  await click(home.$('[data-home-open="channels"]'));
  assert.equal(home.$(`[data-home-channel="${ALPHA}"] .gwt-home__chip`), null);
  assert.ok(home.$(`[data-home-channel="${BETA}"] .gwt-home__chip`));
  await click(home.$(`[data-home-channel="${ALPHA}"]`));
  assert.equal(home.draft(), "");
  assert.equal(home.document.querySelectorAll("[data-home-option]").length, 0, "another project's decision stays out");
  assert.equal(home.$("[data-home-project-link]").getAttribute("href"), `/p/${ALPHA}`);
  await home.type("Hello Alpha");
  await home.submit();
  assert.equal(home.sent("home_pm_send")[0].project_key, ALPHA);
  await click(home.$('[data-home-open="all"]'));
  assert.equal(home.draft(), "half written");
  home.socket.deliver({ kind: "pane_send_result", ok: true, request_id: home.sent("home_pm_send")[0].request_id });
  await settle();
  assert.equal(home.draft(), "half written", "a send from a channel clears only that channel");
});

test("AC-021: Sessions lists the work of every project and adds no request", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha"), projectView(BETA, "Beta")], overall([]));
  await click(home.$('[data-home-open="sessions"]'));
  home.socket.deliver({ kind: "home_sessions", request_id: home.sent("load_home_sessions")[0].request_id, unreadable: [], sessions: [
    { project_key: ALPHA, project_name: "Alpha", issue_number: 12, title: "Fix the map", theme: "Rainy days", tool: "Codex", state: "waiting", window_id: "w::1", updated_at: at(1) },
    { project_key: BETA, project_name: "Beta", issue_number: 31, title: "Resize photos", theme: null, tool: "Claude Code", state: "stopped", window_id: null, updated_at: at(9) }] });
  await settle();
  const rows = [...home.document.querySelectorAll("[data-home-session]")];
  assert.match(rows[0].textContent, /#12 Fix the map.*Alpha · Rainy days.*Codex.*Waiting.*Needs you/);
  assert.equal(rows[0].getAttribute("href"), `/p/${ALPHA}?issue=12&window=w%3A%3A1`);
  assert.equal(rows[1].getAttribute("href"), `/p/${BETA}?issue=31`);
  const before = home.socket.sent.length;
  home.tick();
  home.tick();
  assert.deepEqual(home.socket.sent.slice(before).map(message => message.kind).sort(), ["load_home_conversation", "load_home_sessions"]);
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

test("a refused read keeps the three places", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha")], overall([fromPm("1", 5, "On track.")]));
  home.tick();
  home.read({ pm: undefined, projects: [{ ...projectView(ALPHA, "Alpha"), error: "busy", conversation: undefined }] });
  await settle();
  assert.ok(home.$(".gwt-places"));
  assert.match(home.messages()[0].textContent, /On track/);
});

test("an issue quoted on its project's page waits in that project's message box and is not sent", async () => {
  const items = new Map();
  const sessionStorage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value), removeItem: key => items.delete(key) };
  for (const all of [undefined, overall([])]) {
    keepHomeQuote({ sessionStorage }, { project: BETA, number: 12, title: "Export fails" });
    const home = fixture(`?project=${BETA}`, sessionStorage);
    await home.load([projectView(ALPHA, "alpha"), projectView(BETA, "beta")], all);
    assert.equal(home.draft(), "About issue #12 “Export fails”:\n");
    assert.deepEqual(home.sent("home_pm_send"), []);
    assert.equal(items.size, 0, "a reload does not quote it again");
  }
});

// FR-039 to FR-041 (AC-038, AC-040).
const later = new Date(Date.now() + 3_600_000).toISOString();
const openChannel = async (home, ...load) => {
  await home.load(...load);
  await click(home.$('[data-home-open="channels"]'));
  await click(home.$(`[data-home-channel="${ALPHA}"]`));
};
const pmNotice = home => home.$('[data-chat-notice="pm"]');
const hint = home => home.$(".gwt-home__composer-status").textContent;

test("AC-038: at its usage limit a PM says when it answers, and what was sent is kept and can be cancelled", async () => {
  const home = fixture();
  const limited = held => ({ ...projectView(ALPHA, "Alpha"), pm_limit: { returns_at: later }, held });
  await openChannel(home, [limited([]), projectView(BETA, "Beta")], overall([]));
  assert.match(pmNotice(home).textContent, /usage limit\. It answers \w+ \d.*What you send is kept/);
  assert.equal(pmNotice(home).querySelector("button"), null, "it goes on by itself");
  assert.match(hint(home), /You can send now\. The PM reads it \w+ \d/);
  await home.type("Look at the footer");
  assert.equal(home.$("[data-home-send]").disabled, false);
  await home.submit();
  home.socket.deliver({ kind: "pane_send_result", ok: true, message_id: "h-1", request_id: home.sent("home_pm_send")[0].request_id });
  home.read({ projects: [limited([{ id: "h-1", at: at(0), text: "Look at the footer" }]), projectView(BETA, "Beta")], all: overall([]) });
  await settle();
  const said = home.messages().filter(message => message.textContent.includes("Look at the footer"));
  assert.equal(said.length, 1, "shown once");
  assert.match(said[0].textContent, /Kept\. The PM reads it \w+ \d/);
  assert.equal(home.$("[data-home-reply-waiting], .gwt-home__reply-waiting"), null, "nobody is replying");
  await click(home.$("[data-home-held-cancel]"));
  const cancel = home.sent("home_message_cancel")[0];
  assert.equal(cancel.message_id, "h-1");
  home.socket.deliver({ kind: "home_message_result", request_id: cancel.request_id, message_id: "h-1", ok: true });
  await settle();
  assert.equal(home.messages().filter(message => message.textContent.includes("Look at the footer")).length, 0);
});

test("AC-038: the overall PM tells its own limit in All", async () => {
  const home = fixture();
  await home.load([projectView(ALPHA, "Alpha")], overall([], { pm_limit: { returns_at: null } }));
  assert.match(pmNotice(home).textContent, /overall Project Manager is at its usage limit\. It answers when the limit resets/);
  assert.match(hint(home), /You can send now/);
});

test("AC-040: Home says why a project's PM does not answer and leads to the project", async () => {
  const cases = [
    [{ why: "stopped" }, /is not running/, false],
    [{ why: "stopped", block: { kind: "launch_failed", reason: "claude was not found", required_operation: "x", restart_clears_it: true } }, /could not start.*claude was not found/, false],
    [{ why: "asking", detail: "Approval needed" }, /in its terminal.*It says: Approval needed/, true],
    [{ why: "no_account", detail: "no signed-in account for this tool." }, /no account.*No signed-in account for this tool\./, true],
  ];
  for (const [pm_hold, said, sendable] of cases) {
    const home = fixture();
    await openChannel(home, [{ ...projectView(ALPHA, "Alpha"), pm_hold }], overall([]));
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
  await openChannel(home, [{ ...projectView(ALPHA, "Alpha"), pm_hold: { why: "starting" } }], overall([]));
  assert.equal(pmNotice(home), null);
  assert.match(hint(home), /is starting/);
});
