/* pm-conversation-home FR-032 to FR-034 — the Needs you tab: every waiting
 * question answered where it stands, what the PM changed first, and what was
 * answered or taken back. */
import { mock, test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createProjectChat } from "../project-chat.js";
import { capturePresses } from "./fixtures/pointer.mjs";

const KEY = "aaaaaaaaaaaaaaaa";
const settle = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
const at = minutes => new Date(Date.now() - minutes * 60_000).toISOString();

const question = (id, extra = {}) => ({
  id, issue: 42, kind: "product", target: id, question: `Question ${id}?`, materials: `What led to ${id}.`,
  options: ["Keep it", "Change it"], option_effects: [], recommendation: "Keep it", reason: "Nothing breaks.",
  impact: "Only the list changes.", status: "open", created_at: at(5), deferred_seq: null, ...extra,
});
const undoCard = question("undo", { issue: null, kind: "pm_decision", target: "pm-operation:scheduler.config",
  question: "Keep or undo the PM's `scheduler.config` changes?", materials: "Max active 6 → 5",
  options: ["Keep — ratify what the PM did", "Undo — the PM rolls the change back"], recommendation: "Keep — ratify what the PM did" });

async function page(queue, t = null) {
  const { document, window } = parseHTML('<!doctype html><html><body><div id="chat"></div><div id="needs"></div></body></html>');
  Object.assign(window, { location: new URL(`http://localhost/p/${KEY}`),
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {} });
  globalThis.document = document;
  globalThis.window = window;
  const pointer = t && capturePresses(window, t);
  const sent = [], opened = [], host = name => document.getElementById(name);
  const chat = createProjectChat({ document, window, projectKey: KEY, send: message => { sent.push(message); return "sent"; },
    onOpenThemes() {}, onDecisionsChange() {}, onOpenTask: (key, issue, windowId) => opened.push(windowId ? [key, issue, windowId] : [key, issue]),
    onAskPm() { chat.setHost("needs", null); chat.setHost("chat", host("chat")); } });
  const last = kind => sent.filter(message => message.kind === kind).at(-1);
  const deliver = async decisions => {
    chat.receive({ kind: "home_conversation", request_id: last("load_home_conversation").request_id, pm: null,
      projects: [{ project_key: KEY, title: "Alpha", pm_available: true, waiting_count: decisions.decisions.length, ...decisions }] });
    await settle();
  };
  chat.connected();
  chat.setHost("needs", host("needs"));
  await deliver(queue);
  const find = selector => document.querySelector(selector);
  const card = id => find(`[data-home-topic="${KEY}:${id}"]`);
  const press = async node => { node.click(); await settle(); };
  const type = async (node, text) => {
    node.value = text;
    node.dispatchEvent(new window.Event("input", { bubbles: true }));
    await settle();
  };
  return { chat, document, pointer, find, card, press, type, last, opened, deliver, host };
}

test("a waiting question shows why, its choices and what each one changes, and is answered in place", async () => {
  const { card, press, last, opened } = await page({ decisions: [question("list", { option_effects: ["The list stays.", "The list moves left."] })] });
  const shown = card("list");
  assert.match(shown.querySelector(".need-head").textContent, /Question list\?.*Decision · #42/);
  assert.equal(shown.querySelector(".need-card__lead").textContent, "Nothing breaks.", "the reason behind the recommendation comes first");
  const [keep, change] = shown.querySelectorAll("[data-home-option]");
  assert.equal(keep.getAttribute("aria-label"), "Keep it");
  assert.match(keep.textContent, /Recommended.*The list stays\./);
  assert.doesNotMatch(change.textContent, /Recommended/);
  await press(shown.querySelector(".need-head"));
  assert.deepEqual(opened, [[KEY, 42]], "one press opens the task");
  await press(change);
  assert.deepEqual([last("home_answer_decision").decision_id, last("home_answer_decision").answer], ["list", "2. Change it"]);
});

// decision-queue FR-036: which question is old is the queue's to say.
test("an old question says how long it waits, and stands behind the newer ones", async () => {
  const { card, document } = await page({ decisions: [question("old", { created_at: at(50 * 24 * 60), asked_days_ago: 50 }), question("new")] });
  assert.deepEqual([...document.querySelectorAll("article[data-home-topic]")].map(node => node.getAttribute("data-home-topic").split(":")[1]), ["new", "old"]);
  assert.equal(card("old").querySelector("[data-need-old]").textContent, "Asked 50 days ago. It may not matter any more.");
  assert.equal(card("old").querySelectorAll("[data-home-option]").length, 2, "it is answered as before");
  assert.equal(card("new").querySelector("[data-need-old]"), null);
});

test("a question is answered in the person's own words, without leaving the card", async () => {
  const { card, press, type, last } = await page({ decisions: [question("name")] });
  await press(card("name").querySelector("[data-need-own]"));
  const send = () => card("name").querySelector('.need-own button[type="submit"]');
  assert.equal(send().disabled, true);
  await type(card("name").querySelector("textarea"), "Call it Tasks");
  assert.equal(send().disabled, false);
  card("name").querySelector(".need-own").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  assert.equal(last("home_answer_decision").answer, "Call it Tasks", "sent as written, with no option number");
});

test("the details hold what the card leaves out, and a card without a recommendation says what happened", async () => {
  const { card, press } = await page({ decisions: [question("a"), question("b", { recommendation: null, reason: null })] });
  assert.equal(card("a").querySelector(".need-facts"), null);
  await press(card("a").querySelector("[data-need-details]"));
  const labels = id => [...card(id).querySelectorAll(".need-facts dt")].map(node => node.textContent);
  assert.deepEqual(labels("a"), ["What happened", "Recommended", "Impact", "Waiting"]);
  assert.equal(card("b").querySelector(".need-card__lead").textContent, "What led to b.");
  await press(card("b").querySelector("[data-need-details]"));
  assert.deepEqual(labels("b"), ["Impact", "Waiting"]);
});

// SPEC decision-queue FR-031 (AC-020).
test("what speaks against the recommendation and what is unknown stand on the card", async () => {
  const both = { against: "Two people use the old place.", unknowns: "None found." };
  const { card, find, press } = await page({ decisions: [question("list", both), question("older")],
    withdrawn: [question("gone", { ...both, withdrawal: { gone: "pr_merged", subject: "PR #9", reason: "It went in.", withdrawn_at: at(60) } })] });
  const rows = node => [...node.querySelectorAll(".need-facts > div")].map(row => [...row.children].map(part => part.textContent));
  const said = [["Speaks against it", both.against], ["Still unknown", both.unknowns]];
  assert.deepEqual(rows(card("list")), said, "without opening the details");
  assert.deepEqual(rows(card("older")), [], "a card from before says nothing it was not told");
  await press(find("[data-need-show-taken-back]"));
  const back = find('[data-need-taken-back="gone"]');
  await press(back.querySelector("button"));
  assert.deepEqual(rows(back).slice(-2), said);
});

test("a change the PM already made stands apart, with keep and undo", async () => {
  const { find, press, last } = await page({ decisions: [question("list"), undoCard] });
  const changed = find('[data-needs="changed"]');
  assert.match(changed.querySelector("h2").textContent, /The PM changed these first1 to check/);
  assert.equal(changed.querySelectorAll(".need-card").length, 1);
  assert.equal(changed.querySelector(".need-card__lead").textContent, "Max active 6 → 5");
  const options = [...changed.querySelectorAll("[data-home-option]")];
  assert.deepEqual(options.map(option => option.getAttribute("aria-label")), ["Keep", "Undo"]);
  assert.ok(!changed.querySelector("button.need-head"), "there is no task to open");
  await press(options[1]);
  assert.equal(last("home_answer_decision").answer, "2. Undo — the PM rolls the change back", "the queue gets the whole option");
});

// SPEC decision-queue FR-033, pm-conversation-home FR-064.
const rowsIn = node => [...node.querySelectorAll(".need-facts > div")].map(row => [...row.children].map(part => part.textContent));
const change = (id, minutes, before, after, extra = {}) => ({ at: at(minutes), attempt_id: id, rows: [{ label: "Update gwt by itself", before, after }], ...extra });
const settingsCard = extra => question("settings", { ...undoCard, id: "settings", target: "pm-operation:update.settings.set",
  question: "The PM changed whether gwt updates itself. Keep or undo it?", materials: '- t: {"auto_apply_updates":true} (attempt run-1)', ...extra });

test("a change the PM made reads as what changed, from what to what, why, where and when", async () => {
  const { card, press, last } = await page({ decisions: [settingsCard({ changed: { place: "gwt on this computer",
    changes: [change("run-1", 9, "Off", "On", { reason: "The fix is in the next version" })] } })] });
  const shown = card("settings");
  assert.match(shown.querySelector(".need-head b").textContent, /^The PM changed whether gwt updates itself\. Keep or undo it\?$/);
  const rows = rowsIn(shown);
  assert.deepEqual(rows.slice(0, 3), [["Update gwt by itself", "Off → On"], ["Why", "The fix is in the next version"], ["Where", "gwt on this computer"]]);
  assert.equal(rows[3][0], "When");
  assert.ok(shown.querySelector("[data-need-change] time"));
  assert.equal(shown.querySelector(".need-facts s").textContent, "Off", "the value before is struck through");
  await press(shown.querySelector("[data-need-details]"));
  assert.doesNotMatch(shown.textContent, /run-1|auto_apply_updates|update\.settings\.set/, "no raw record");
  await press([...shown.querySelectorAll("[data-home-option]")][0]);
  assert.equal(last("home_answer_decision").answer, "1. Keep — ratify what the PM did");
});

test("several changes on one card stand newest first and none is lost", async () => {
  const changes = [5, 4, 3, 2].map(run => change(`run-${run}`, 10 - run, run % 2 ? "Off" : "On", run % 2 ? "On" : "Off"));
  const { card, press } = await page({ decisions: [settingsCard({ materials: ["- t0: {} (attempt old)", ...changes.map(({ attempt_id: id }) => `- t: {} (attempt ${id})`)].join("\n"),
    changed: { place: "gwt on this computer", older: 1, changes } })] });
  const shown = card("settings");
  assert.match(shown.querySelector(".need-card__lead").textContent, /Changed 5 times.*newest first.*all of them/);
  const values = () => [...shown.querySelectorAll("[data-need-change]")].map(node => rowsIn(node)[0][1]);
  assert.deepEqual(values(), ["Off → On", "On → Off", "Off → On"], "the newest three");
  await press(shown.querySelector("[data-need-details]"));
  assert.equal(values().length, 4);
  assert.deepEqual(rowsIn(shown).find(([label]) => label === "1 older change"), ["1 older change", "- t0: {} (attempt old)"], "what an older gwt wrote stays as it was");
});

test("an approval says what it allows with every value, and keeps the exact request", async () => {
  const { card, press } = await page({ decisions: [question("allow", { issue: null, kind: "pm_decision", target: "pm-confirm:update.hours.set:1", confirms: { operation: "update.hours.set" },
    question: "Allow the PM to change when gwt updates itself, just this once?", materials: "Changes when gwt updates by itself.\n\nRequested values:\n- hours: \"night\"",
    options: ["Approve — run it once", "Decline — do not run it"], recommendation: null, reason: "gwt runs this only after you approve it.",
    changed: { place: "gwt on this computer", effect: "Changes when gwt updates by itself.", changes: [{ at: at(1), reason: "You work in the daytime",
      rows: [{ label: "Updates may start", after: "Only from 23:00 to 6:00" }, { label: "Sound", before: "On", after: "On" }] }] } })] });
  const shown = card("allow");
  assert.equal(shown.querySelector(".need-card__lead").textContent, "Changes when gwt updates by itself.");
  assert.deepEqual(rowsIn(shown), [["Updates may start", "Only from 23:00 to 6:00"], ["Sound", "On (no change)"], ["Why", "You work in the daytime"], ["Where", "gwt on this computer"]],
    "it has not run, so there is no time");
  await press(shown.querySelector("[data-need-details]"));
  assert.match(rowsIn(shown).find(([label]) => label === "Exact request")[1], /- hours: "night"/);
});

// pm-agent FR-3431-R9.
test("a rule waits for its yes with its words, what it takes the place of and which one wins", async () => {
  const proposal = (id, rule, more = {}, rows = []) => question(id, { issue: null, kind: "pm_decision", target: "user-rule", recommendation: "",
    question: `Add this rule? Ask first: ${rule.text}`, options: ["Add the rule — It holds from the next step on", "Not now — Nothing changes"],
    rule: { scope: "every_project", rule, original: "Ask me before you close anything", ...more },
    changed: { place: "", changes: [{ at: at(1), rows: [{ label: "Rule", after: rule.text }, ...rows, { label: "Holds for", after: "x" }, { label: "You said", after: "x" }] }] } });
  const ask = { kind: "ask_first", text: "Closing Issues" };
  const { card, press, last } = await page({ decisions: [
    proposal("add", ask, {}, [{ label: "gwt stops AI before it can", after: "close an Issue" }, { label: "Where both fit", after: "This one wins over Go ahead: Everything else" }]),
    proposal("change", { kind: "go_ahead", text: "Closing old Issues" }, { scope: "project", replaces: { id: "r", rule: ask } },
      [{ label: "gwt no longer stops AI before it can", after: "close an Issue" }]),
    proposal("end", ask, { rule: undefined, replaces: { id: "r", rule: ask } }),
  ] });
  const add = card("add");
  assert.match(add.querySelector(".need-head").textContent, /Add this rule\?.*Rule/);
  assert.match(add.textContent, /Ask firstClosing IssuesAI leaves the step undone until you answer\./);
  assert.match(add.textContent, /gwt stops AI before it can: close an Issue/);
  assert.match(add.textContent, /Where both fitThis one wins over Go ahead: Everything else/);
  assert.match(add.textContent, /Holds forThe PMs and agents of every project.*You saidAsk me before you close anything/);
  const change = card("change");
  assert.equal(change.querySelector("s").textContent, "Closing Issues", "the old one is struck out");
  assert.match(change.textContent, /Change this rule\?.*Go aheadClosing old Issues.*The PM and the agents of this project/s);
  assert.match(change.textContent, /gwt no longer stops AI before it can: close an Issue/, "nothing is let go of unsaid");
  assert.match(card("end").textContent, /Remove this rule\?/);
  assert.equal(card("end").querySelector("s").textContent, "Closing Issues");
  await press(add.querySelector("[data-home-option]"));
  const { decision_id: id, answer } = last("home_answer_decision");
  assert.deepEqual([id, answer], ["add", "1. Add the rule — It holds from the next step on"]);
});

test("a change that was taken back is told in words too", async () => {
  const { find, press } = await page({ decisions: [], withdrawn: [settingsCard({ withdrawal: { gone: "expired", subject: "today", reason: "Over.", withdrawn_at: at(3) },
    changed: { place: "gwt on this computer", changes: [change("run-1", 9, "Off", "On")] } })] });
  await press(find("[data-need-show-taken-back]"));
  const back = find('[data-need-taken-back="settings"]');
  await press(back.querySelector("button"));
  assert.deepEqual(rowsIn(back).find(([label]) => label === "What was asked"), ["What was asked", "Update gwt by itself: Off → On"]);
});

test("what was answered and what the PM took back stay readable", async () => {
  const answered = [{ id: "old", issue: 7, question: "Which storage?", answer: { text: "1. Keep JSON", by: "user", answered_at: at(30) } }];
  const withdrawn = [question("gone", { withdrawal: { gone: "pr_merged", subject: "PR #9", reason: "It went in as it was.", withdrawn_at: at(60) } })];
  const { find, press } = await page({ decisions: [], answered, withdrawn });
  assert.match(find("[data-needs-empty]").textContent, /Nothing needs you/);
  assert.match(find('[data-needs="answered"]').textContent, /Which storage\?.*Answer: Keep JSON · #7/);
  assert.equal(find('[data-need-taken-back="gone"]'), null, "the PM's record waits until it is wanted");
  assert.match(find('[data-needs="taken-back"] h2').textContent, /Taken back by the PM1/);
  await press(find("[data-need-show-taken-back]"));
  const back = find('[data-need-taken-back="gone"]');
  assert.match(back.textContent, /It went in as it was\./);
  assert.ok(!back.querySelector(".need-facts"));
  await press(back.querySelector(".need-head"));
  assert.match(back.textContent, /PR #9 was merged.*What led to gone\..*Keep it \/ Change it/s);
});

test("an answer moves to Answered with the queue's own reply, and a refused one says so on its card", async () => {
  const { chat, card, find, press, last } = await page({ decisions: [question("a"), question("b")] });
  await press(card("a").querySelector('[data-home-option="0"]'));
  assert.equal(card("b").querySelector('[data-home-option="0"]').disabled, true, "one answer at a time");
  const reply = (ok, decisions, error = null) => chat.receive({ kind: "decision_result", id: KEY, decision_id: "a", action: "answer", ok, error,
    request_id: last("home_answer_decision").request_id, decisions });
  reply(false, { waiting_count: 2, items: [question("a"), question("b")] }, "refused");
  await settle();
  assert.match(card("a").querySelector('[role="alert"]').textContent, /rejected the answer/);
  await press(card("a").querySelector('[data-home-option="0"]'));
  reply(true, { waiting_count: 1, items: [question("b")],
    answered: [{ id: "a", issue: 42, question: "Question a?", answer: { text: "1. Keep it", by: "user", answered_at: at(0) } }] });
  await settle();
  assert.ok(!card("a"));
  assert.match(find('[data-needs="answered"]').textContent, /Question a\?/);
  assert.equal(find("[data-home-waitjump]").textContent, "1 decision needs you");
});

test("an answer is taken back, and what the PM took back is decided after all", async () => {
  const answered = [
    { id: "old", issue: 7, question: "Which storage?", can_take_back: true, answer: { text: "1. Keep JSON", by: "user", answered_at: at(30) } },
    { id: "once", issue: null, question: "Allow it once?", can_take_back: false, answer: { text: "1. Approve", by: "user", answered_at: at(40) } },
  ];
  const gone = (id, why) => question(id, { withdrawal: { gone: why, subject: "PR #9", reason: "It went in as it was.", withdrawn_at: at(60) } });
  const { chat, card, find, press, last } = await page({ decisions: [], answered, withdrawn: [gone("gone", "pr_merged"), gone("replaced", "replaced")] });
  const button = selector => find(selector).querySelector("[data-need-reopen]");
  assert.equal(button('[data-need-answered="once"]'), null, "what it allowed has happened");
  await press(button('[data-need-answered="old"]'));
  const asked = last("home_reopen_decision");
  assert.deepEqual([asked.project_key, asked.decision_id], [KEY, "old"]);
  assert.match(find('[data-need-answered="old"] [role="status"]').textContent, /Putting the question back/);
  const reply = (id, ok, decisions, error = null) => chat.receive({ kind: "decision_result", id: KEY, decision_id: id, action: "reopen", ok, error,
    request_id: last("home_reopen_decision").request_id, decisions });
  reply("old", false, null, "#7 is finished.");
  await settle();
  assert.equal(find('[data-need-answered="old"] [role="alert"]').textContent, "#7 is finished.");
  await press(button('[data-need-answered="old"]'));
  const back = question("old", { question: "Which storage?", earlier: [{ answer: answered[0].answer, reopened_at: at(0) }] });
  reply("old", true, { waiting_count: 1, items: [back], answered: [answered[1]], withdrawn: [gone("gone", "pr_merged"), gone("replaced", "replaced")] });
  await settle();
  await press(card("old").querySelector("[data-need-details]"));
  assert.match(card("old").querySelector(".need-facts").textContent, /Answer you took backKeep JSON/);

  await press(find("[data-need-show-taken-back]"));
  for (const id of ["gone", "replaced"]) await press(find(`[data-need-taken-back="${id}"] .need-head`));
  assert.equal(button('[data-need-taken-back="replaced"]'), null, "a newer question asks it");
  assert.equal(button('[data-need-taken-back="gone"]').textContent, "Decide this myself");
  await press(button('[data-need-taken-back="gone"]'));
  assert.equal(last("home_reopen_decision").decision_id, "gone");
});

// SPEC pm-conversation-home FR-067 (AC-068).
test("a question the PM took back stays in the conversation, with why, and can be decided there", async () => {
  const { chat, document, deliver, host, press, last, find } = await page({ decisions: [question("a"), question("b")] });
  chat.setHost("needs", null);
  chat.setHost("chat", host("chat"));
  await settle();
  assert.ok(document.querySelector("[data-home-topic$=':a']"));
  const gone = (id, why, minutes) => question(id, { withdrawal: { gone: why, subject: "PR #9", reason: "It went in as it was.", withdrawn_at: at(minutes) } });
  await deliver({ decisions: [question("b")], withdrawn: [gone("a", "pr_merged", 0), gone("old", "replaced", 90)] });
  const line = id => document.querySelector(`[data-home-withdrawn$=":${id}"]`);
  assert.equal(document.querySelector("[data-home-topic$=':a']"), null);
  assert.match(line("a").textContent, /Question a\?.*Taken back: It went in as it was\./);
  assert.equal(line("a").querySelector(".task-mark").dataset.state, "stopped", "it is told apart from an answer");
  assert.equal(line("old").querySelector("[data-home-decide]"), null, "a newer question asks it");
  assert.equal(find("[data-home-waitjump]").textContent, "1 decision needs you");
  await press(line("a").querySelector("[data-home-decide]"));
  const asked = last("home_reopen_decision");
  assert.equal(asked.decision_id, "a");
  assert.match(line("a").textContent, /Putting the question back/);
  chat.receive({ kind: "decision_result", id: KEY, decision_id: "a", action: "reopen", ok: true, error: null, request_id: asked.request_id,
    decisions: { waiting_count: 2, items: [question("a"), question("b")], withdrawn: [gone("old", "replaced", 90)] } });
  await settle();
  assert.equal(line("a"), null);
  assert.ok(document.querySelector("[data-home-topic$=':a']"));
});

test("a question answered here waits here again once its answer was taken back", async () => {
  const { card, press, chat, last, deliver, host } = await page({ decisions: [question("a")] });
  await press(card("a").querySelector('[data-home-option="0"]'));
  chat.receive({ kind: "decision_result", id: KEY, decision_id: "a", action: "answer", ok: true, error: null,
    request_id: last("home_answer_decision").request_id, decisions: { waiting_count: 0, items: [] } });
  await settle();
  await deliver({ decisions: [question("a")] });
  assert.ok(!card("a"), "a read from before the answer brings nothing back");
  chat.setHost("needs", null);
  chat.setHost("needs", host("needs"));
  await deliver({ decisions: [question("a", { earlier: [{ answer: { text: "1. Keep it" }, reopened_at: at(0) }] })] });
  assert.ok(card("a"));
});

test("a read from before an answer was taken back does not hide the question again", async () => {
  const answered = [{ id: "a", issue: 42, question: "Question a?", can_take_back: true, answer: { text: "1. Keep it", by: "user", answered_at: at(1) } }];
  const { chat, card, find, press, last } = await page({ decisions: [], answered });
  chat.connected();
  const early = last("load_home_conversation").request_id;
  await press(find('[data-need-answered="a"] [data-need-reopen]'));
  const back = question("a", { earlier: [{ answer: answered[0].answer, reopened_at: at(0) }] });
  chat.receive({ kind: "decision_result", id: KEY, decision_id: "a", action: "reopen", ok: true, error: null,
    request_id: last("home_reopen_decision").request_id, decisions: { waiting_count: 1, items: [back] } });
  await settle();
  assert.ok(card("a"));
  chat.receive({ kind: "home_conversation", request_id: early, pm: null,
    projects: [{ project_key: KEY, title: "Alpha", pm_available: true, waiting_count: 0, decisions: [], answered }] });
  await settle();
  assert.ok(card("a"), "the older read is dropped");
});

// pm-conversation-home FR-059 (AC-060).
test("an answered question stays in the chat, also after a reload, and can be taken back there", async t => {
  // Local noon keeps b (11:40), e (11:55) and the reload distinct in every time zone.
  t.mock.timers.enable({ apis: ["Date"], now: new Date(2026, 11, 26, 12) });
  const { chat, last, deliver, host, document, press } = await page({ decisions: [] });
  chat.setHost("needs", null);
  chat.setHost("chat", host("chat"));
  const said = (id, minutes, text) => ({ id, role: "assistant", text, timestamp: at(minutes) });
  const row = (id, minutes, answer, extra = {}) => ({ id, issue: 7, question: `Question ${id}?`, can_take_back: true, ...extra, answer: { text: answer, by: "user", answered_at: at(minutes), ...extra.answer } });
  const b = row("b", 20, "2. Keep it");
  await deliver({ decisions: [], answered: [b, row("c", 15, "Yes", { answer: { by: "pm" } }), row("d", 90, "Old"), row("e", 5, "1. Send it", { can_take_back: false })],
    conversation: { conversation_id: "c", has_older: true, messages: [said("m1", 30, "First"), said("m2", 10, "Second")] } });
  const lines = [...document.querySelectorAll(".gwt-home__timeline > article:not([data-home-greeting])")].map(node => node.textContent);
  assert.equal(lines.length, 4, "neither the PM's own answer nor one from before what is read");
  assert.match(lines[1], /Question b\? #7Answered: Keep it/);
  const time = document.querySelector("[data-home-answered$=':b'] time");
  assert.equal(time.getAttribute("dateTime"), b.answer.answered_at, "the saved answer time survives reload (FR-062)");
  assert.equal(time.textContent, "11:40");
  assert.match(lines[3], /Question e\?.*Answered: Send it/);
  assert.equal(document.querySelectorAll("[data-home-take-back]").length, 1);
  await press(document.querySelector("[data-home-take-back]"));
  const reopen = last("home_reopen_decision");
  assert.deepEqual([reopen.project_key, reopen.decision_id], [KEY, "b"]);
  assert.match(document.querySelector("[data-home-answered$=':b']").textContent, /Putting the question back/);
  chat.receive({ kind: "decision_result", id: KEY, decision_id: "b", action: "reopen", ok: true, error: null, request_id: reopen.request_id,
    decisions: { waiting_count: 1, items: [question("b", { earlier: [{ answer: { text: "2. Keep it" }, reopened_at: at(0) }] })], answered: [] } });
  await settle();
  assert.ok(document.querySelector("[data-home-topic$=':b'] [data-home-option]"), "it waits again");
  assert.equal(document.querySelector("[data-home-answered$=':b']"), null);
});

test("what gwt tells the PM by itself leaves the draft alone", async () => {
  const { chat, last, host } = await page({ decisions: [] });
  chat.setHost("needs", null);
  chat.setHost("chat", host("chat"));
  await settle();
  const draft = () => host("chat").querySelector(".gwt-home__draft");
  draft()[Object.keys(draft()).find(key => key.startsWith("__reactProps$"))].onChange({ target: { value: "Half a message" } });
  await settle();
  chat.tell("I stopped the theme.");
  const sent = last("home_pm_send");
  assert.match(sent.text, /I stopped the theme/);
  chat.receive({ kind: "pane_send_result", request_id: sent.request_id, ok: true, error: null });
  await settle();
  assert.equal(draft().value, "Half a message");
});

test("what gwt tells the PM goes before the talk was read, and opens nothing", async () => {
  const { document, window } = parseHTML('<!doctype html><html><body></body></html>');
  Object.assign(window, { location: new URL(`http://localhost/p/${KEY}`), setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {} });
  Object.assign(globalThis, { document, window });
  const sent = [], opened = [];
  const chat = createProjectChat({ document, window, projectKey: KEY, send: message => { sent.push(message); return "sent"; },
    onOpenThemes() {}, onDecisionsChange() {}, onOpenTask() {}, onAskPm: () => opened.push("chat") });
  chat.connected();
  chat.tell("I stopped the theme.");
  await settle();
  assert.deepEqual(sent.filter(({ kind }) => kind === "home_pm_send").map(({ project_key: key, text }) => [key, text]), [[KEY, "I stopped the theme.\r"]]);
  assert.deepEqual(opened, []);
});

test("asking the PM opens the chat with the question in the draft, beside what was already typed", async () => {
  const { chat, card, press, type, host } = await page({ decisions: [question("a")] });
  const draft = () => host("chat").querySelector(".gwt-home__draft");
  chat.setHost("needs", null);
  chat.setHost("chat", host("chat"));
  await settle();
  // This DOM hides a typed value from React's onChange, so call it as React does.
  draft()[Object.keys(draft()).find(key => key.startsWith("__reactProps$"))].onChange({ target: { value: "Half a message" } });
  await settle();
  chat.setHost("chat", null);
  chat.setHost("needs", host("needs"));
  await settle();
  await press(card("a").querySelector("[data-need-ask]"));
  assert.equal(draft().value, "Half a message\n\nAbout “Question a?” (#42): ");
});

test("an unreadable queue is not taken for an empty one", async () => {
  const { find } = await page({ decisions: [], waiting_count: null, error: "unreadable" });
  assert.match(find("[data-needs-empty]").textContent, /could not be read/);
});

// issue-completion-settlement FR-034.
test("a merged task that only the person can check stands here, and one press opens it", async () => {
  const checks = [{ issue_number: 7, title: "Tidy the panel", count: 2 }, { issue_number: 9, title: "Export", count: 1 }];
  const { chat, find, press, opened, deliver, host } = await page({ decisions: [], checks });
  const reread = () => { chat.setHost("needs", null); chat.setHost("needs", host("needs")); };
  assert.equal(find("[data-needs-empty]"), null, "something needs the person");
  assert.equal(find("[data-home-waitjump]").textContent, "2 merged tasks to check");
  assert.match(find('[data-needs="checks"]').textContent, /Merged, ready for you to check/);
  assert.match(find('[data-need-check="7"]').textContent, /Tidy the panel.*Merged\. 2 things are left for you to check · #7/);
  assert.match(find('[data-need-check="9"]').textContent, /One thing is left/);
  await press(find('[data-need-check="7"] .need-head'));
  assert.deepEqual(opened, [[KEY, 7]]);
  reread();
  await deliver({ decisions: [question("a")], checks: checks.slice(1) });
  assert.equal(find("[data-home-waitjump]").textContent, "1 decision needs you · 1 merged task to check");
  reread();
  await deliver({ decisions: [] });
  assert.equal(find('[data-needs="checks"]'), null);
  assert.ok(find("[data-needs-empty]"));
});

// decision-queue FR-019 (AC-010).
test("an agent that asks in its terminal stands here, and one press opens that terminal", async () => {
  const asking = [{ window_id: "tab-1::agent-1", issue_number: 42, title: "Tidy the panel", detail: "Approval needed" }, { window_id: "tab-1::agent-2", title: "Try a library" }];
  const { chat, host, find, press, opened, deliver } = await page({ decisions: [], asking });
  assert.equal(find("[data-needs-empty]"), null, "something needs the person");
  assert.equal(find("[data-home-waitjump]").textContent, "2 agents waiting in their terminal");
  const rows = [...find('[data-needs="asking"]').querySelectorAll("[data-need-asking]")];
  assert.match(rows[0].textContent, /Tidy the panel.*Approval needed · #42/);
  assert.match(rows[1].textContent, /Try a library.*Asks in its terminal/);
  await press(rows[0].querySelector(".need-head"));
  await press(rows[1].querySelector(".need-head"));
  assert.deepEqual(opened, [[KEY, 42, "tab-1::agent-1"], [KEY, null, "tab-1::agent-2"]]);
  chat.setHost("needs", null);
  chat.setHost("needs", host("needs"));
  await deliver({ decisions: [question("a")], asking: asking.slice(1), checks: [{ issue_number: 7, title: "Export", count: 1 }] });
  assert.equal(find("[data-home-waitjump]").textContent, "1 decision needs you · 1 agent waiting in its terminal · 1 merged task to check");
});

const answered = (id, extra = {}) => ({ id, issue: 7, question: `Question ${id}?`, answer: { text: "1. Keep JSON", by: "user", answered_at: at(90) }, ...extra });

// SPEC decision-queue FR-032 (AC-021).
test("an answer says where it is written down, or that nobody has written it yet", async () => {
  const { find } = await page({ decisions: [], answered_count: 4, unrecorded_count: 1, answered: [
    answered("new", { waits_for_record: true }),
    answered("kept", { record: { place: "#7 and the decision-queue spec", recorded_at: at(5) } }),
    answered("plain", { record: { unneeded: "The spec says so already", recorded_at: at(5) } }),
    answered("older"),
  ] });
  const said = id => find(`[data-need-answered="${id}"] [data-need-record]`)?.textContent ?? null;
  assert.equal(find('[data-needs="answered"] h2').textContent, "Answered1 not written down yet");
  assert.equal(said("new"), "Not written down yet");
  assert.equal(said("kept"), "Written in #7 and the decision-queue spec");
  assert.equal(said("plain"), "Nothing to write: The spec says so already");
  assert.equal(said("older"), null, "an answer from before gwt asked for it says nothing");
  assert.equal(find(".need-find"), null, "a short list needs no search");
});

// SPEC pm-conversation-home FR-051 (AC-051).
test("earlier answers are found by their words, and older ones are shown on request", async () => {
  const { chat, find, press, type, last, deliver } = await page({ decisions: [], answered_count: 26, answered: [answered("a"), answered("b")] });
  window.setTimeout = run => { run(); return 1; };
  const asked = () => last("load_home_conversation").answers;
  assert.equal(asked(), undefined, "the newest answers need no asking");
  assert.equal(find('[data-needs="answered"] h2 span').textContent, "26");
  await press(find("[data-need-more]"));
  assert.deepEqual(asked(), { words: "", limit: 40 });
  await type(find(".need-find"), "json #7");
  assert.deepEqual(asked(), { words: "json #7", limit: 20 });
  await deliver({ decisions: [], answered_count: 1, answered: [answered("b")] });
  assert.equal(find('[data-needs="answered"] h2 span').textContent, "1 answer");
  assert.equal(find("[data-need-more]"), null);
  chat.connected();
  assert.deepEqual(asked(), { words: "json #7", limit: 20 }, "the next read keeps to the search");
  await type(find(".need-find"), "nothing like it");
  await deliver({ decisions: [], answered_count: 0, answered: [] });
  assert.match(find('[data-needs="answered"]').textContent, /No earlier answer has these words/);
  assert.ok(find(".need-find"), "the words can still be changed");
  await type(find(".need-find"), "");
  assert.equal(asked(), undefined);
});

// SPEC project-per-browser-tab FR-052.
test("an answer from days ago waits until a person asks for it, and then no page is read", async () => {
  const old = answered("old", { answer: { text: "1. Keep JSON", by: "user", answered_at: at(5000) } });
  const { find, press, last } = await page({ decisions: [], answered: [answered("new"), old] });
  assert.ok(find('[data-need-answered="new"]'));
  assert.equal(find('[data-need-answered="old"]'), null);
  assert.equal(find('[data-needs="answered"] h2 span').textContent, "2", "it is counted, not lost");
  const before = last("load_home_conversation");
  await press(find("[data-need-more]"));
  assert.ok(find('[data-need-answered="old"]'));
  assert.equal(find("[data-need-more]"), null);
  assert.equal(last("load_home_conversation"), before);
});

// SPEC decision-queue FR-031: gwt's own cards recommend nothing, and what a yes
// brings with it stands on them all the same.
test("a card without a recommendation still says what the answer means", async () => {
  const ask = question("ask", { recommendation: null, reason: "Your PM answers, and that uses your plan.",
    options: ["Let our PMs talk", "Not now"], confirms: { operation: "pm.team_question.person", params_sha256: "0" } });
  const { card } = await page({ decisions: [ask] });
  const text = card("ask").textContent;
  assert.match(text, /What led to ask\./);
  assert.match(text, /that uses your plan/);
});

// operator-design-system FR-094.
for (const [way, where] of [["on the Needs you tab", "needs"], ["in the conversation with the PM", "chat"]]) {
  test(`the second press of a double press never answers the next question ${way}`, async t => {
    let clock = 10_000;
    mock.method(performance, "now", () => clock);
    t.after(() => mock.restoreAll());
    const first = question("first"), second = question("second"), third = question("third");
    const { chat, card, last, host, pointer } = await page({ decisions: [first, second, third] }, t);
    if (where === "chat") { chat.setHost("needs", null); chat.setHost("chat", host("chat")); await settle(); }
    const choice = id => card(id).querySelector('[data-home-option="0"]');
    const pressAt = async (node, { after = 0, ...press } = {}) => {
      clock += after;
      pointer(node, press);
      await settle();
    };
    const answered = () => last("home_answer_decision")?.decision_id;
    const taken = async (id, rest) => {
      clock += 100;
      chat.receive({ kind: "decision_result", id: KEY, request_id: last("home_answer_decision").request_id, decision_id: id, action: "answer", ok: true, error: null,
        decisions: { waiting_count: rest.length, items: rest } });
      await settle();
    };
    await pressAt(choice("first"));
    assert.equal(answered(), "first");
    await taken("first", [second, third]);
    await pressAt(choice("second"), { x: 204, y: 297, detail: 2, after: 150 });
    assert.equal(answered(), "first", "the press was meant for the question before");
    await pressAt(choice("second"), { detail: 0 });
    assert.equal(answered(), "second", "a key waits for nothing");

    await taken("second", [third]);
    await pressAt(choice("third"), { y: 420, after: 150 });
    assert.equal(answered(), "third", "another place is another press");
  });
}

test("a press at the same place counts again as soon as a double press is over", async t => {
  let clock = 10_000;
  mock.method(performance, "now", () => clock);
  t.after(() => mock.restoreAll());
  const { chat, card, last, pointer } = await page({ decisions: [question("first"), question("second")] }, t);
  const press = async id => {
    pointer(card(id).querySelector('[data-home-option="0"]'));
    await settle();
  };
  await press("first");
  chat.receive({ kind: "decision_result", id: KEY, request_id: last("home_answer_decision").request_id, decision_id: "first", action: "answer", ok: true, error: null,
    decisions: { waiting_count: 1, items: [question("second")] } });
  await settle();
  clock += 499;
  await press("second");
  assert.equal(last("home_answer_decision").decision_id, "first");
  clock += 1;
  await press("second");
  assert.equal(last("home_answer_decision").decision_id, "second");
});
