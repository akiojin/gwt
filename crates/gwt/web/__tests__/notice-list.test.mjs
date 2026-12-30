// notification-toast-center FR-038: a project's page shows the notices gwt
// keeps, beside those of the page itself, and tells of new ones in the corner.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { createNotificationCenter } from "../notification-center.js";
import { createNoticeCards, createNoticeList } from "../notice-list.js";

const HERE = "0123456789abcdef";
const ELSEWHERE = "fedcba9876543210";
const originalWindow = globalThis.window;
test.afterEach(() => { globalThis.window = originalWindow; });

function notice(id, change = {}) {
  return { id, project_key: HERE, category: "info", level: "info", title: null, message: `Message ${id}`, details: null,
    had_details: false, issue_number: null, window_id: null, state: null, latest_at: "2026-12-26T04:00:00Z",
    times: ["2026-12-26T04:00:00Z"], count: 1, unread: true, resolved: false, ...change };
}
const waiting = (id, change) => notice(id, { category: "decision", level: "warn", title: "Waiting for input",
  message: "Fix the login is waiting for your input.", issue_number: 19, window_id: "agent-1", ...change });
const includes = row => row.project_key === null || row.project_key === HERE;

function page() {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.window = window;
  const sent = [], opened = [], cards = [], gone = [], unread = [];
  let project = "";
  const list = createNoticeList({ send: message => sent.push(message) });
  const corner = createNoticeCards({ list, includes, show: (card, rows) => cards.push({ ...card, rows }), dismiss: id => gone.push(id) });
  const center = createNotificationCenter({
    now: () => new Date("2026-12-26T05:00:00Z"), projectName: () => project,
    kept: { list, includes, open: row => opened.push(row.id) },
  });
  center.mount(document.body);
  center.onUnreadChange(count => unread.push(count));
  center.onOpenChange(open => { if (open) corner.listOpened(); });
  center.open();
  return {
    center, cards, gone, opened, sent, unread, document,
    name(next) { project = next; center.projectNamed(); },
    whole: (...notices) => list.receive({ kind: "notice_list", full: true, dropped: 0, removed: [], notices }),
    change: (notices, removed = []) => list.receive({ kind: "notice_list", full: false, dropped: 0, notices, removed }),
    texts: () => [...document.querySelectorAll(".notification-center__item")].map(row => (row.querySelector(".notification-center__message") ?? row.querySelector(".notification-center__title")).textContent),
    sources: () => [...document.querySelectorAll(".notification-center__source")].map(source => source.textContent),
  };
}
const press = (document, node) => node.dispatchEvent(new document.defaultView.Event("click", { bubbles: true }));

test("the page's own rows and those of gwt are one history, without other projects", () => {
  const { center, document, name, sent, sources, texts, unread, whole, change } = page();
  center.recordError({ key: "load", category: "info", message: "The list could not be read" });
  whole(notice("new", { latest_at: "2026-12-26T06:00:00Z", issue_number: 8 }), notice("other", { project_key: ELSEWHERE }),
    waiting("wait"), notice("machine", { project_key: null, latest_at: "2026-12-26T03:00:00Z" }));
  assert.deepEqual(texts(), ["Message new", "The list could not be read", "Fix the login is waiting for your input.", "Message machine"]);
  name("gwt");
  assert.deepEqual(sources(), ["gwt #8", "gwt #19", "This computer"], "the name of the project came later");
  assert.deepEqual([center.unreadCount(), center.unreadDecisions(), center.unreadHasError()], [4, 1, true]);
  const before = unread.length;
  change([notice("other", { project_key: ELSEWHERE, count: 2 })]);
  assert.equal(unread.length, before, "another project changes nothing here");

  press(document, [...document.querySelectorAll("button")].find(button => button.textContent === "Mark 4 as read"));
  assert.deepEqual(sent, [{ kind: "mark_notices", ids: ["new", "wait", "machine"], action: "read" }]);
  assert.equal(center.unreadCount(), 3, "gwt says when its rows were read");
  center.clearAll();
  assert.deepEqual(sent.at(-1), { kind: "mark_notices", ids: ["new", "wait", "machine"], action: "dismiss" });
  change([], ["new", "wait", "machine"]);
  assert.deepEqual(texts(), []);
});

test("a row opens what it names, and what lasts is found by what it is", () => {
  const { center, opened, sent, whole } = page();
  whole(waiting("wait"), notice("over", { state: "no_agent", level: "error", resolved: true, unread: false }),
    notice("scan", { state: "issues_failure", level: "error" }));
  center.activate("wait");
  assert.deepEqual(opened, ["wait"]);
  assert.equal(center.open({ state: "no_agent" }), false, "it is over");
  assert.equal(center.open({ state: "issues_failure" }), true);
  assert.deepEqual(sent.map(({ ids, action }) => [ids[0], action]), [["wait", "read"], ["scan", "read"]]);
});

test("a question, finished work and a failed agent show a card once; the rest stays in the history", () => {
  const { cards, change, gone, whole } = page();
  whole(waiting("wait"), notice("done", { category: "report", level: "done", message: "Issue #8 finished" }),
    waiting("read", { unread: false }), waiting("elsewhere", { project_key: ELSEWHERE }));
  assert.deepEqual(cards.map(card => [card.id, card.title, card.message, card.timeoutMs]),
    [["notice-wait", "Waiting for input", "Fix the login is waiting for your input.", 14_000]],
    "a page that opens tells of the agent that needs the person now");
  cards.length = 0;

  const failure = notice("failed", { level: "error", title: "Agent error", message: "Fix the login hit an error.", details: "exit 1", window_id: "agent-2" });
  change([notice("scan", { level: "error" }), notice("report", { category: "report", level: "done" }), failure,
    notice("decide", { category: "decision", level: "error", title: "This task is stuck", message: "A decision is needed." })]);
  assert.deepEqual(cards.map(card => [card.id, card.title, card.message, card.timeoutMs]), [
    ["notice-decide", "This task is stuck", "A decision is needed.", 0],
    ["notice-failed", "Agent error", "Fix the login hit an error: exit 1", 0],
    ["notice-report", "Message report", null, 8_000],
  ]);
  cards.length = 0;

  whole(waiting("wait"), failure);
  assert.deepEqual(cards, [], "a connection that comes back repeats nothing");
  assert.ok(["notice-decide", "notice-report"].every(id => gone.includes(id)), "their rows are gone");
  gone.length = 0;
  change([waiting("wait", { unread: false, resolved: true }), { ...failure, latest_at: "2026-12-26T04:10:00Z", count: 2 }]);
  assert.deepEqual(gone, ["notice-wait"], "the agent went on");
  assert.deepEqual(cards.map(card => card.id), ["notice-failed"], "it failed again");
});

test("what waited before the page opened is one card, and it leaves with the last of it", () => {
  const { cards, change, gone, whole } = page();
  const asks = id => waiting(id, { window_id: `agent-${id}` });
  whole(...["a", "b", "c", "d", "e"].map(asks), notice("done", { category: "report", level: "done" }), waiting("elsewhere", { project_key: ELSEWHERE, window_id: "x" }));
  assert.deepEqual(cards.map(card => [card.title, card.level, card.timeoutMs, card.rows.length]), [["5 agents need you", "warn", 14_000, 5]]);
  change([{ ...asks("a"), unread: false }]);
  assert.ok(!gone.includes(cards[0].id), "four still wait");
  change([], ["b", "c", "d", "e"]);
  assert.ok(gone.includes(cards[0].id));
  change([asks("f"), asks("g")]);
  assert.deepEqual(cards.slice(1).map(card => card.id), ["notice-g", "notice-f"], "what happens now has a card of its own");

  const other = page();
  other.whole(asks("a"), notice("failed", { level: "error", title: "Agent error", window_id: "agent-2" }));
  assert.deepEqual(other.cards.map(card => [card.title, card.timeoutMs]), [["2 agents need a look", 0]], "a failure stays until it is seen");
  other.center.close();
  assert.deepEqual(other.gone, []);
  other.center.open();
  assert.deepEqual(other.gone, ["notice-together"], "the bell led to the same list");
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  assert.match(app, /notificationCenter\.onOpenChange\(open => \{ if \(open\) noticeCards\.listOpened\(\); \}\);/);

  const home = [], both = createNoticeList({ send() {} });
  createNoticeCards({ list: both, includes: () => true, show: card => home.push(card.title), dismiss() {} });
  both.receive({ kind: "notice_list", full: true, notices: [asks("a"), { ...asks("b"), window_id: "agent-a", project_key: ELSEWHERE }] });
  assert.deepEqual(home, ["2 agents need you"], "the same window number in two projects is two agents");
});

test("a page takes the list from its Hub connection and answers there", () => {
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  const body = name => app.match(new RegExp(`function ${name}\\(kind\\) \\{([\\s\\S]*?)\\n {6}\\}`))[1];
  const answers = new Function("kind", body("isHubNavigationResult"));
  const asks = new Function("kind", body("isHubNavigationMessage"));
  assert.equal(answers("notice_list"), true);
  assert.equal(asks("mark_notices"), true);
  assert.equal(asks("frontend_ready"), false);
});
