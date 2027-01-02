import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createTaskScreen } from "../task-screen.js";
import { createUiStateStore } from "../ui-state-store.js";
import { standingView } from "../task-standing.js";
import { standingFor } from "./task-standings.mjs";

const { window, document } = parseHTML("<html><body></body></html>");
globalThis.window ??= window;
globalThis.document ??= document;

const agentWindow = (id, extra = {}) => ({ id, session_id: `s-${id}`, agent_id: "claude", agent_name: "Mika", preset: "agent", status: "running", linked_issue_number: 7, ...extra });

// The page around the screen: its state, what it was asked, and its terminals.
function page({ windows = [agentWindow("w1")], launches = [], inbox = {}, answer = "sent", finished = {}, merged = undefined } = {}) {
  const frames = new Set();
  const flush = () => { for (const run of [...frames]) { frames.delete(run); run(); } };
  const model = createUiStateStore({ windows, launches, inbox }, { scheduleFrame: run => { frames.add(run); return () => frames.delete(run); } });
  const sent = [], terminals = [], calls = [];
  // What gwt says of the task. `asked` is what only gwt knows of it.
  const standingOf = number => {
    const { inbox, status, windows, asked = null } = model.read(), row = inbox[number], live = windows.filter(item => !["stopped", "error"].includes(item.status));
    return standingView(standingFor({ ...row, state: row?.issue?.state, monitor_state: row?.state }, { asked, agents: live.map(item => item.status),
      queued: Boolean(status?.terminal_queue?.some(entry => entry.number === number)) }));
  };
  const screen = createTaskScreen({
    document, project: "p",
    read: () => ({ projectKey: "p", catalog: { appState: { tabs: [{ project_key: "p", workspace: { windows: model.read().windows, launches: model.read().launches } }] } },
      activity: { agents: [] }, roster: { members: [] }, telemetry: {}, inbox: model.read().inbox, status: model.read().status, finishedTaskOf: number => finished[number] && { landed_at: finished[number], pr_number: merged }, works: model.read().works, standingOf, githubStop: model.read().githubStop }),
    sources: [model],
    send: message => { sent.push(message); return answer; },
    openTerminal: request => { terminals.push(request); return () => calls.push(`back ${request.id}`); },
    onStop: (...args) => calls.push(["stop", ...args]), onOpen: () => calls.push("open"), onFinished: () => calls.push("records"), onOpenIssue: number => calls.push(`issue ${number}`), onOpenTheme: number => calls.push(`theme ${number}`), onBack: () => calls.push("list"), onAskPm: text => calls.push(`pm ${text}`), onGo: to => calls.push(`go ${to}`), onGithubRetry: () => calls.push("github again"), onReport: context => calls.push(context),
  });
  const host = document.createElement("section");
  document.body.appendChild(host);
  return { screen, model, host, sent, terminals, calls, flush, asked: kind => sent.filter(message => message.kind === kind),
    click: selector => { const node = host.querySelector(selector); assert.ok(node, selector); node.dispatchEvent(new window.Event("click", { bubbles: true })); },
    close() { screen.dispose(); host.remove(); } };
}
const reply = (request, extra = {}) => ({ kind: "session_history", request_id: request.request_id, session_id: request.session_id, history: {
  record: { running: true, continuation: { available: false, keeps_conversation: true, unavailable: "running" } },
  conversation: { conversation_id: "c", availability: "ready", messages: [{ id: "m1", role: "assistant", text: "Done.", timestamp: "2026-12-25T01:00:00Z" }], older_messages: [], has_older: false }, ...extra } });

test("a text begun in the terminal of an ended agent goes on in the conversation (agent-interruption-lifecycle FR-013)", async () => {
  const at = page({ windows: [agentWindow("w1", { status: "stopped" })] });
  at.screen.open(7, { windowId: "w1", draft: "Please a" });
  at.screen.setHost(at.host);
  const box = () => at.host.querySelector(".task-talk__composer textarea");
  const value = () => box()[Object.keys(box()).find(key => key.startsWith("__reactProps"))].value;
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(at.host.querySelector("[data-task]").dataset.tab, "conversation");
  assert.equal(value(), "Please a");
  assert.deepEqual(at.asked("continue_session"), [], "nothing is sent by itself");
  at.screen.open(7, { windowId: "w1", draft: "dd" });
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(value(), "Please a\ndd", "what stood there is kept");
  at.screen.open(7, { windowId: "w1" });
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(value(), "Please a\ndd");
  at.close();
});

// github-identity-separation FR-053.
test("a task says that gwt cannot write to GitHub, and GitHub can be asked again from there", () => {
  const at = page();
  at.screen.open(7);
  at.screen.setHost(at.host);
  assert.equal(at.host.querySelector("[data-github-stop]"), null);
  const tell = githubStop => { at.model.update(state => ({ ...state, githubStop })); at.flush(); };
  tell({ title: "gwt cannot write to GitHub", text: "The key was deleted.", action: { label: "Try again now" } });
  assert.match(at.host.querySelector("[data-github-stop]").textContent, /gwt cannot write to GitHub.*The key was deleted\./);
  at.click('[data-action="github-retry"]');
  assert.ok(at.calls.includes("github again"));
  tell({ title: "gwt cannot write to GitHub", text: "Asking GitHub…" });
  assert.equal(at.host.querySelector('[data-action="github-retry"]'), null, "one question at a time");
  tell(null);
  assert.equal(at.host.querySelector("[data-github-stop]"), null);
  at.close();
});

test("a task has a screen while an agent worked on it or none could start", () => {
  const at = page({ inbox: { 8: { state: "launch_failed", error_message: "The disk is full." }, 9: { state: "queued" } } });
  assert.deepEqual([7, 8, 9].map(number => at.screen.has(number)), [true, true, false]);
  assert.deepEqual([at.screen.has(7, "w1"), at.screen.has(7, "elsewhere")], [true, false], "a named window has to be one of the task's");
  assert.deepEqual(at.sent, [], "looking asks for nothing");
  at.close();
});

test("the screen reads its task when it is shown, and follows the page while it is", () => {
  const at = page();
  at.screen.open(7);
  assert.deepEqual(at.sent, []);
  at.screen.setHost(at.host);
  assert.equal(at.host.querySelector("h1").textContent, "Issue #7");
  assert.deepEqual(at.calls, ["open"]);
  assert.equal(at.asked("load_session_history").length, 1);
  assert.equal(at.screen.receive(reply(at.asked("load_session_history")[0])), true);
  assert.match(at.host.querySelector("[data-message]").textContent, /Done\./);

  at.model.update(state => ({ ...state, windows: [agentWindow("w1", { status: "waiting" })] }));
  at.flush();
  assert.match(at.host.querySelector(".task-talk__status").textContent, /Needs you/);
  assert.equal(at.asked("load_session_history").length, 2, "a changed agent is read again");
  at.screen.receive(reply(at.asked("load_session_history")[1]));

  at.screen.setHost(null);
  assert.equal(at.host.childElementCount, 0);
  at.model.update(state => ({ ...state, windows: [agentWindow("w1")] }));
  at.flush();
  at.screen.connected();
  assert.equal(at.asked("load_session_history").length, 2, "nothing is read while another screen is on");
  at.screen.setHost(at.host);
  assert.ok(at.host.querySelector("[data-message]"), "what was read stands at once");
  assert.equal(at.asked("load_session_history").length, 3, "and is read again");
  at.close();
});

test("what agents put on record about the task stands in its conversation, and is read again when the messages change", async () => {
  const at = page(), asked = () => at.asked("load_task_notes");
  const post = (id, minute, extra = {}) => ({ id, kind: "decision", author: "agent", origin_agent_name: "Mika", title: id, body: `about ${id}`, related_owners: ["#7"], created_at: `2026-12-25T01:0${minute}:00Z`, ...extra });
  const shown = () => [...at.host.querySelectorAll("[data-note]")].map(node => node.dataset.note);
  assert.equal(at.screen.receive({ kind: "task_notes_changed" }), true);
  at.screen.open(7);
  assert.equal(asked().length, 0, "a task that is not on the screen reads nothing");
  at.screen.setHost(at.host);
  assert.deepEqual(asked(), [{ kind: "load_task_notes", request_id: 1, issue_number: 7 }]);
  at.screen.receive(reply(at.asked("load_session_history")[0]));
  at.screen.receive({ kind: "task_notes_changed" });
  at.screen.receive({ kind: "task_notes_changed" });
  assert.equal(asked().length, 1, "one read at a time");
  assert.equal(at.screen.receive({ kind: "task_notes", request_id: 1, issue_number: 7, entries: [post("tabs", 1)] }), true);
  assert.deepEqual(shown(), ["tabs"]);
  assert.equal(asked().length, 2, "a change during a read is read once after it");
  at.screen.receive({ kind: "task_notes", request_id: 2, issue_number: 7, entries: [], error: "The messages could not be read." });
  assert.deepEqual(shown(), ["tabs"], "a failed read takes nothing away");
  at.screen.receive({ kind: "task_notes_changed" });
  const unowned = { related_owners: [] };
  at.screen.receive({ kind: "task_notes", request_id: 3, issue_number: 7, error: "The questions could not be read.",
    unsent: [{ entry_id: "named", state: "queued" }],
    entries: [post("plain", 1, unowned), post("named", 2, { parent_id: "plain" }), post("untagged", 3, { ...unowned, parent_id: "plain" }), post("other", 4, unowned)] });
  assert.deepEqual(shown(), ["plain"], "what could be read is shown");
  at.click('[data-note="plain"] button');
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual([...at.host.querySelectorAll('[data-note="plain"] [data-unsent]')].map(node => node.textContent), ["Not on GitHub yet"]);
  assert.match(at.host.querySelector('[data-note="plain"]').textContent, /about plain.*about named.*about untagged/s, "a thread that names the task once is whole");
  const asks = paused => at.screen.receive({ kind: "task_notes", request_id: asked().at(-1).request_id, issue_number: 7, entries: [post("tabs", 1)], paused });
  const line = () => at.host.querySelector("[data-paused]")?.textContent ?? null;
  at.screen.receive({ kind: "task_notes_changed" });
  asks([{ session_id: "elsewhere", asked_by: "codex", about: "Another task" }]);
  assert.equal(line(), null, "another task's agent is not this one's");
  at.screen.receive({ kind: "task_notes_changed" });
  asks([{ session_id: "s-w1", asked_by: "codex", about: "Which folder?" }]);
  assert.match(line(), /^Paused to answer codex: “Which folder\?”/);
  at.screen.receive({ kind: "task_notes_changed" });
  asks(undefined);
  assert.equal(line(), null, "it answered and goes on");
  at.screen.open(8);
  assert.equal(asked().at(-1).issue_number, 8);
  assert.equal(at.screen.receive({ kind: "task_notes", request_id: 2, issue_number: 7, entries: [post("late", 2)] }), false);
  assert.deepEqual(shown(), []);
  at.screen.connected();
  assert.equal(asked().length, 8, "read again after the connection came back");
  at.close();
});

test("the question a task waits with is answered under its conversation", () => {
  const at = page(), asked = () => at.asked("answer_decision"), box = () => at.host.querySelector("[data-question]");
  const question = { id: "d1", issue: 7, question: "Which tab comes first?", options: ["Issue", "Logs"], recommendation: "Logs" };
  const notes = extra => at.screen.receive({ kind: "task_notes", request_id: at.asked("load_task_notes").at(-1).request_id, issue_number: 7, entries: [], ...extra });
  const result = extra => at.screen.receive({ kind: "decision_result", id: "p", request_id: asked().at(-1).request_id, decision_id: "d1", action: "answer", ...extra });
  at.screen.open(7);
  at.screen.setHost(at.host);
  at.screen.receive(reply(at.asked("load_session_history")[0]));
  assert.equal(box(), null);
  notes({ question, error: "The messages could not be read." });
  assert.match(box().textContent, /Which tab comes first\?/);
  assert.match(box().querySelector('[data-home-option="1"]').textContent, /Recommended/);
  at.click("[data-need-ask]");
  assert.equal(at.calls.at(-1), "pm About “Which tab comes first?” (#7): ", "the PM can be asked first, and nothing is sent");
  assert.deepEqual(asked(), []);
  at.click('[data-home-option="1"]');
  const { request_id, ...sent } = asked()[0];
  assert.deepEqual(sent, { kind: "answer_decision", id: "p", decision_id: "d1", answer: "2. Logs" });
  assert.equal(box().querySelector('[data-home-option="0"]').disabled, true);
  at.screen.receive({ kind: "task_notes_changed" });
  notes({ question });
  assert.equal(box().querySelector('[data-home-option="0"]').disabled, true, "a read meanwhile lets nothing be answered twice");
  assert.equal(at.screen.receive({ kind: "decision_result", id: "elsewhere", request_id, decision_id: "d1", ok: true }), false);
  assert.ok(box());
  assert.equal(result({ ok: false, error: "Answered already." }), true);
  assert.match(box().querySelector('[role="alert"]').textContent, /Answered already\./);
  notes({ error: "gwt is busy." });
  assert.match(box().querySelector('[role="alert"]').textContent, /Answered already\./, "a read that failed does not take the question away");
  at.click("[data-home-defer]");
  const later = at.asked("defer_decision")[0];
  assert.deepEqual(later, { kind: "defer_decision", id: "p", request_id: later.request_id, decision_id: "d1" });
  at.screen.receive({ kind: "decision_result", id: "p", request_id: later.request_id, decision_id: "d1", action: "defer", ok: true });
  assert.match(box().querySelector(".need-pill").textContent, /Decide later/, "a question for later stays with its task");
  at.click('[data-home-option="0"]');
  assert.equal(result({ ok: true }), true);
  assert.equal(box(), null);
  notes({ question });
  assert.equal(box(), null, "a reply from before the answer does not ask again");
  assert.match(at.host.querySelector("[data-answered]").textContent, /Which tab comes first\?Your answer: Issue/);
  at.click('[data-action="take-back"]');
  const undo = at.asked("reopen_decision")[0];
  assert.deepEqual(undo, { kind: "reopen_decision", id: "p", request_id: undo.request_id, decision_id: "d1" });
  const undone = extra => at.screen.receive({ kind: "decision_result", id: "p", request_id: at.asked("reopen_decision").at(-1).request_id, decision_id: "d1", action: "reopen", ...extra });
  assert.equal(undone({ ok: false, error: "A newer question asks this now." }), true);
  assert.match(at.host.querySelector("[data-answered]").textContent, /A newer question asks this now\./);
  at.click('[data-action="take-back"]');
  undone({ ok: true });
  notes({ question });
  assert.ok(box(), "the question waits again");
  // FR-016: what was answered stays where it was said.
  notes({ answers: [{ id: "d1", question: "Which tab comes first?", answer: "1. Issue", by: "user", at: "2026-12-26T01:00:00Z" }] });
  assert.match(at.host.querySelector('[data-item="answer"] [data-given="d1"]').textContent, /Which tab comes first\?Your answer: Issue/);
  at.close();
});

test("a question whose answer was taken back on another screen waits here again", () => {
  const at = page(), box = () => at.host.querySelector("[data-question]");
  const question = { id: "d1", issue: 7, question: "Which tab comes first?", options: ["Issue", "Logs"] };
  const notes = extra => at.screen.receive({ kind: "task_notes", request_id: at.asked("load_task_notes").at(-1).request_id, issue_number: 7, entries: [], ...extra });
  at.screen.open(7);
  at.screen.setHost(at.host);
  notes({ question });
  at.click('[data-home-option="0"]');
  at.screen.receive({ kind: "decision_result", id: "p", request_id: at.asked("answer_decision")[0].request_id, decision_id: "d1", action: "answer", ok: true });
  notes({});
  assert.equal(box(), null);
  at.screen.receive({ kind: "task_notes_changed" });
  notes({ question });
  assert.ok(box(), "what was read after the answer tells how it is now");
  assert.equal(at.host.querySelector("[data-answered]"), null);
  assert.equal(box().querySelector('[data-home-option="0"]').disabled, false);
  at.close();
});

test("a connection that went while another screen stood here leaves no read waiting", () => {
  const at = page(), asked = () => at.asked("load_task_notes");
  at.screen.open(7);
  at.screen.setHost(at.host);
  at.screen.setHost(null);
  at.screen.connected();
  assert.equal(asked().length, 1, "a screen that is not shown reads nothing");
  at.screen.setHost(at.host);
  assert.equal(asked().length, 2, "it is read again when it is shown");
  at.close();
});

test("a terminal goes back to its window when the screen leaves it", () => {
  const at = page();
  at.screen.open(7);
  at.screen.setHost(at.host);
  at.screen.receive(reply(at.asked("load_session_history")[0]));
  at.click('[data-view="terminal"]');
  assert.deepEqual(at.terminals.map(({ id, output }) => [id, output]), [["w1", null]]);
  at.click('[data-view="conversation"]');
  assert.deepEqual(at.calls, ["open", "back w1"]);
  at.click('[data-view="terminal"]');
  at.screen.setHost(null);
  assert.deepEqual(at.calls, ["open", "back w1", "back w1"]);
  at.close();
});

test("a task that could not start goes back into the queue from here", () => {
  const at = page({ windows: [], inbox: { 8: { state: "launch_failed", error_message: "The disk is full." } } });
  at.screen.open(8);
  at.screen.setHost(at.host);
  assert.match(at.host.querySelector("[data-task-failure]").textContent, /The disk is full\./);
  at.click('[data-action="retry"]');
  assert.deepEqual(at.asked("issue_monitor_requeue"), [{ kind: "issue_monitor_requeue", issue_number: 8 }]);
  at.click('[data-action="open-issue"]');
  at.click('[data-action="back"]');
  assert.deepEqual(at.calls, ["open", "issue 8", "list"]);
  at.close();
});

test("a task gwt gave up is put back from here, and one that only waits says for what", () => {
  const at = page({ windows: [], inbox: { 8: { state: "needs_human", error_message: "autonomous attempts exhausted (3/3): The disk is full.", issue: { state: "open" } } } });
  at.screen.open(8);
  at.screen.setHost(at.host);
  const said = at.host.querySelector("[data-task-failure]");
  assert.match(said.textContent, /^It cannot go on by itselfThe disk is full\.gwt tried it 3 times/);
  assert.equal(said.querySelector('[data-action="retry"]').textContent, "Put it back in the queue");
  at.click('[data-action="retry"]');
  assert.deepEqual(at.asked("issue_monitor_requeue"), [{ kind: "issue_monitor_requeue", issue_number: 8 }]);
  const again = at.host.querySelector('[data-action="retry"]');
  assert.deepEqual([again.textContent, again.getAttribute("aria-busy")], ["Putting it back…", "true"]);
  at.close();
});

test("the agent shortcut begins with that agent's terminal, once", () => {
  const at = page({ windows: [agentWindow("w1"), agentWindow("w2", { agent_id: "codex" })] });
  at.screen.open(7, { windowId: "w2", terminal: true });
  at.screen.setHost(at.host);
  assert.equal(at.terminals.at(-1)?.id, "w2");
  at.screen.open(7, { windowId: "w1" });
  assert.deepEqual(at.calls.filter(call => String(call).startsWith("back")), ["back w2"]);
  assert.equal(at.terminals.length, 1, "a link without it begins with the conversation");
  at.close();
});

test("a link to one of a task's agents begins with that agent", () => {
  const at = page({ windows: [agentWindow("w1"), agentWindow("w2", { agent_id: "codex" })] });
  at.screen.open(7, { title: "Output tabs", windowId: "w2" });
  at.screen.setHost(at.host);
  assert.equal(at.host.querySelector("h1").textContent, "#7Output tabs");
  assert.equal(at.host.querySelector("textarea").getAttribute("aria-label"), "Message to Codex");
  at.click('[data-session="s-w1"]');
  at.model.update(state => ({ ...state }));
  at.flush();
  assert.equal(at.host.querySelector("textarea").getAttribute("aria-label"), "Message to Claude Code", "only the first look follows the link");
  at.screen.open(7, { windowId: "w2" });
  assert.equal(at.host.querySelector("textarea").getAttribute("aria-label"), "Message to Codex");
  assert.equal(at.host.querySelector("h1").textContent, "#7Output tabs");
  at.close();
});

const settle = () => new Promise(resolve => setTimeout(resolve));
function type(at, selector, value) {
  const node = at.host.querySelector(selector);
  assert.ok(node, selector);
  const props = node[Object.keys(node).find(key => key.startsWith("__reactProps$"))];
  props.onChange({ target: { value } });
}
const press = (at, selector) => { const node = at.host.querySelector(selector); node[Object.keys(node).find(key => key.startsWith("__reactProps$"))].onSubmit({ preventDefault() {} }); };

test("a person answers what agents wrote to each other, and keeps the words that did not arrive", async () => {
  const at = page();
  at.screen.open(7);
  at.screen.setHost(at.host);
  at.screen.receive(reply(at.asked("load_session_history")[0]));
  at.screen.receive({ kind: "task_notes", request_id: at.asked("load_task_notes")[0].request_id, issue_number: 7, entries: [
    { id: "n1", kind: "question", origin_agent_name: "Codex", title: "Which color?", body: "Blue?", related_owners: ["#7"], created_at: "2026-12-25T01:01:00Z" }] });
  at.click("[data-note] > button");
  await settle();
  type(at, "[data-note] textarea", "Green");
  await settle();
  press(at, "[data-note] form");
  const asked = () => at.asked("reply_to_task_note");
  assert.deepEqual([asked()[0].issue_number, asked()[0].note_id, asked()[0].text], [7, "n1", "Green"]);
  at.screen.connected();
  await settle();
  assert.match(at.host.querySelector("[data-note] [role=alert]").textContent, /connection was lost/);
  assert.equal(at.host.querySelector("[data-note] textarea").value ?? "Green", "Green");
  press(at, "[data-note] form");
  assert.equal(at.screen.receive({ kind: "task_note_reply", request_id: asked()[1].request_id, issue_number: 7 }), true);
  await settle();
  assert.equal(at.host.querySelector("[data-note] [role=alert]"), null);
  assert.equal(at.host.querySelector("[data-action=reply]").disabled, true, "the field is empty again");
  at.close();
});

test("a merged task lists what is left to check, and takes the person's own answer", async () => {
  const waits = { state: "awaiting_verification", issue: { state: "open", title: "List" } };
  const at = page({ windows: [], inbox: { 7: waits } });
  assert.equal(at.screen.has(7), true, "a task that only waits has a screen too");
  at.screen.open(7);
  assert.equal(at.asked("load_merged_checks").length, 0);
  at.screen.setHost(at.host);
  const asked = () => at.asked("load_merged_checks");
  assert.deepEqual(asked().map(message => message.issue_number), [7]);
  const checks = extra => [{ id: "AC-2", text: "Reads well", by: "user", done: false, ...extra }, { id: "AC-3", text: "Opens on Windows", by: "other_computer", verifier: "the office PC", done: false }];
  const answer = (index, list, extra = {}) => at.screen.receive({ kind: "merged_checks", request_id: asked()[index].request_id, issue_number: 7, tasks: list ? [{ issue_number: 7, title: "List", checks: list }] : [], ...extra });
  answer(0, checks());
  const rows = () => [...at.host.querySelectorAll("[data-check] small:first-of-type")].map(node => node.textContent);
  assert.equal(at.host.querySelector("[data-merged-checks]").dataset.mergedChecks, "2");
  assert.deepEqual(rows(), ["You check this", "Checked on another computer · the office PC"]);
  assert.equal(at.host.querySelectorAll("[data-action=check-works]").length, 1, "only the person's own check is answered here");

  at.click("[data-action=check-fails]");
  await settle();
  type(at, "[data-check] textarea", "The text is cut off.");
  await settle();
  press(at, "[data-check] form");
  const { request_id, ...report } = at.asked("report_merged_check")[0];
  assert.deepEqual(report, { kind: "report_merged_check", issue_number: 7, criterion_id: "AC-2", text: "Reads well", works: false, note: "The text is cut off." });
  const said = name => { const button = at.host.querySelector(`[data-action=${name}]`); return [button.textContent, button.getAttribute("aria-busy")]; };
  await settle();
  assert.deepEqual(said("check-send"), ["Telling the PM…", "true"]);
  at.screen.receive({ kind: "pane_send_result", request_id, ok: false, error: "No Project Manager is running." });
  await settle();
  assert.match(at.host.querySelector("[data-check] [role=alert]").textContent, /No Project Manager/);
  press(at, "[data-check] form");
  at.screen.receive({ kind: "pane_send_result", request_id: at.asked("report_merged_check")[1].request_id, ok: true });
  await settle();
  assert.match(rows()[0], /does not work/);
  assert.equal(at.host.querySelector("[data-action=check-works]"), null);

  at.screen.receive({ kind: "task_notes_changed" });
  answer(1, null, { error: "The checks could not be read." });
  assert.equal(rows().length, 2, "a read that failed takes nothing away");
  at.screen.receive({ kind: "task_notes_changed" });
  answer(2, checks({ evidence: "Fixed in PR 12." }));
  await settle();
  assert.ok(at.host.querySelector("[data-action=check-works]"), "after a new result the person looks again");
  at.click("[data-action=check-works]");
  await settle();
  assert.deepEqual([said("check-works"), said("check-fails")], [["Telling the PM it works…", "true"], ["It does not", null]], "only the one that was pressed is under way");
  at.screen.receive({ kind: "task_notes_changed" });
  answer(3, checks({ done: true }));
  assert.equal(at.host.querySelector("[data-merged-checks]").dataset.mergedChecks, "1");
  at.model.update(state => ({ ...state, inbox: { 7: { ...waits, state: "merged" } } }));
  at.flush();
  assert.equal(at.host.querySelector("[data-merged-checks]"), null);
  at.close();
});

test("an agent that was started by hand has the same screen without an issue", () => {
  const at = page({ windows: [agentWindow("w1", { linked_issue_number: null }), agentWindow("w2")] });
  assert.deepEqual([at.screen.has(null, "w1"), at.screen.has(null, "gone")], [true, false]);
  at.screen.open(null, { title: "Try the new parser", windowId: "w1" });
  at.screen.setHost(at.host);
  assert.equal(at.host.querySelector("h1").textContent, "Try the new parser");
  assert.equal(at.host.querySelectorAll('[data-action="open-issue"]').length, 0);
  assert.deepEqual([at.asked("load_session_history").length, at.asked("load_task_notes").length], [1, 0]);
  at.screen.receive(reply(at.asked("load_session_history")[0]));
  at.model.update(state => ({ ...state, windows: [agentWindow("w2")] }));
  at.flush();
  assert.match(at.host.querySelector("[data-message]").textContent, /Done\./, "what was said stays when the window is closed");
  at.screen.open(7);
  assert.equal(at.host.querySelector("h1").textContent, "Issue #7");
  at.close();
});

test("an agent started by hand that failed before it had a conversation says why on the same screen", () => {
  const at = page({ windows: [agentWindow("w1", { linked_issue_number: null, session_id: null, status: "error" })],
    launches: [{ window_id: "w1", stage: "docker_image", failure: "No such image." }] });
  assert.equal(at.screen.has(null, "w1"), true);
  at.screen.open(null, { title: "Try the new parser", windowId: "w1" });
  at.screen.setHost(at.host);
  assert.equal(at.host.querySelector("h1").textContent, "Try the new parser");
  assert.match(at.host.querySelector("[data-task-failure]").textContent, /Could not start.*No such image\./);
  assert.equal(at.host.querySelector('[data-action="retry"]'), null, "it is in no queue to be put back into");
  assert.equal(at.asked("load_session_history").length, 0);
  at.close();
});

test("a task is stopped as a whole and follows what the scheduler says about it", () => {
  const at = page(), asked = () => at.asked("stop_task"), stops = task_stops => { at.model.update(state => ({ ...state, status: { task_stops } })); at.flush(); };
  at.screen.open(7);
  at.screen.setHost(at.host);
  stops([{ issue_number: 7, state: "not_saved", detail: "The turn ended without a commit." }]);
  assert.match(at.host.querySelector("[data-stop=not_saved]").textContent, /did not save its work.*without a commit/);
  at.click("[data-action=stop-now]");
  assert.deepEqual(asked()[0], { kind: "stop_task", request_id: asked()[0].request_id, issue_number: 7, how: "now" });
  assert.equal(at.host.querySelector("[data-action=stop-now]").disabled, true);
  assert.equal(at.screen.receive({ kind: "stop_task_result", request_id: -1, issue_number: 7 }), false);
  at.screen.receive({ kind: "stop_task_result", request_id: asked()[0].request_id, issue_number: 7, error: "No agent works on this task any more." });
  assert.match(at.host.querySelector('[data-stop] [role="alert"]').textContent, /No agent works/);
  stops([{ issue_number: 7, state: "stopped", by: "project_manager", at: "2026-12-25T01:00:00Z", reason: "Wrong order", saved_commit: "0123456789abcdef" }, { issue_number: 8, state: "saving" }]);
  assert.match(at.host.querySelector("[data-stop=stopped]").textContent, /The Project Manager stopped this task at .* “Wrong order”Its work is saved in 0123456789\./);
  at.click("[data-action=put-back]");
  assert.deepEqual(at.asked("issue_monitor_queue_push"), [{ kind: "issue_monitor_queue_push", issue_numbers: [7] }]);
  at.close();
});

test("what is written in a finished task becomes the next task, once", () => {
  const at = page({ windows: [agentWindow("w1", { status: "stopped" })], inbox: { 7: { state: "merged", issue: { title: "Tidy", state: "open" } } } });
  const asked = () => at.asked("add_follow_up_task"), form = () => at.host.querySelector("[data-follow-up]");
  at.screen.open(7);
  at.screen.setHost(at.host);
  assert.equal(at.host.querySelectorAll("[data-action=send]").length, 0, "the agent before gets nothing more");
  const write = text => { const box = form().querySelector("textarea"); box.value = text; box.dispatchEvent(new window.Event("input", { bubbles: true })); };
  const submit = () => form().dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  submit();
  assert.deepEqual(asked(), [], "nothing is made of nothing");
  write("Say it on the phone too.");
  submit();
  submit();
  assert.deepEqual(asked(), [{ kind: "add_follow_up_task", request_id: asked()[0].request_id, issue_number: 7, text: "Say it on the phone too." }]);
  const add = () => form().querySelector("[data-action=add-follow-up]");
  assert.deepEqual([add().textContent, add().getAttribute("aria-busy")], ["Adding…", "true"]);
  const answer = extra => at.screen.receive({ kind: "follow_up_task_result", request_id: asked().at(-1).request_id, issue_number: 7, ...extra });
  assert.equal(answer({ message: "No new task was made: offline" }), true);
  assert.match(form().textContent, /No new task was made: offline/);
  assert.deepEqual([add().textContent, add().getAttribute("aria-busy")], ["Add task", null]);
  assert.equal(form().querySelector("textarea").value, "Say it on the phone too.", "the text is kept");
  submit();
  at.screen.connected();
  assert.match(form().textContent, /The connection to gwt was lost/);
  submit();
  answer({ created: 12, title: "Say it on the phone too", message: "It is under no theme: offline." });
  assert.match(form().textContent, /Added #12 Say it on the phone tooIt is under no theme/);
  assert.equal(form().querySelector("textarea").value, "");
  assert.equal(at.asked("list_issue_monitor").length, 1);
  at.click("[data-action=open-follow-up]");
  assert.ok(at.calls.includes("issue 12"));
  at.close();
});

test("a tab puts the details away where they lie over the conversation", async () => {
  const at = page({ windows: [agentWindow("w1")] });
  at.screen.open(7);
  at.screen.setHost(at.host);
  const wide = (selector, width) => Object.defineProperty(at.host.querySelector(selector), "offsetWidth", { configurable: true, value: width });
  const open = async width => {
    at.click('[data-action="facts"]');
    await settle();
    wide(".task-talk__body", 900);
    wide(".task-talk__facts", width);
  };
  await open(320);
  at.click('[data-view="terminal"]');
  await settle();
  assert.ok(at.host.querySelector(".task-talk__facts"), "beside the conversation they stay");
  at.click('[data-action="facts"]');
  await settle();
  await open(900);
  at.click('[data-view="conversation"]');
  await settle();
  assert.equal(at.host.querySelector(".task-talk__facts"), null);
  at.close();
});

test("what the whole task used is read once its details are opened", async () => {
  const at = page({ windows: [agentWindow("w1", { status: "stopped" })] });
  at.screen.open(7);
  at.screen.setHost(at.host);
  assert.deepEqual(at.asked("load_task_tokens"), [], "a task on the screen reads nothing more");
  at.click('[data-action="facts"]');
  await settle();
  const [request] = at.asked("load_task_tokens");
  assert.equal(request.issue_number, 7);
  const used = () => at.host.querySelector(".task-talk__used")?.textContent ?? "";
  assert.match(used(), /Adding up/);
  const tokens = { input: 1200, cached: 0, output: 30, conversations: 1, unknown: 0, restarts: 0, read_again: 0, agents: {} };
  assert.equal(at.screen.receive({ kind: "task_tokens", request_id: request.request_id + 1, tokens }), false);
  assert.equal(at.screen.receive({ kind: "task_tokens", request_id: request.request_id, tokens }), true);
  await settle();
  assert.match(used(), /1\.2K in · 0 cached · 30 out/);
  at.click('[data-action="facts"]');
  await settle();
  at.click('[data-action="facts"]');
  await settle();
  const again = at.asked("load_task_tokens").at(-1);
  assert.notEqual(again.request_id, request.request_id, "opened again, it is read anew");
  at.screen.receive({ kind: "task_tokens", request_id: again.request_id, error: "The records could not be read: gone" });
  await settle();
  assert.match(used(), /1\.2K in.*could not be read/, "what was read before stays");
  at.close();
});

test("the mark at the top says how the task stands, not how its last agent ended (FR-067)", () => {
  const at = page({ windows: [agentWindow("w1", { status: "stopped" })], finished: { 7: "2026-12-25T05:30:00Z" } });
  const says = change => {
    at.model.update(state => ({ ...state, ...change }));
    at.flush();
    const status = at.host.querySelector(".task-talk__head .task-talk__status");
    return [status.dataset.state, status.textContent];
  };
  const row = (state, extra = {}) => ({ 7: { state, issue: { number: 7, state: "open", title: "Tabs" }, ...extra } });
  const queue = numbers => ({ terminal_queue: numbers.map(number => ({ number })) });
  at.screen.open(7);
  at.screen.setHost(at.host);
  assert.deepEqual(says({}), ["stopped", "Stopped"], "without a record of the task its agent speaks");
  assert.deepEqual(says({ inbox: row("queued"), status: queue([5, 7]) }), ["queued", "Queued · 2"]);
  assert.deepEqual(says({ inbox: row("needs_human", { error_message: "stuck" }), status: queue([]) }), ["stopped", "Stuck"], "the Project Manager looks at it first");
  assert.deepEqual(says({ asked: "waiting" }), ["waiting", "Needs you"], "a registered question needs the person");
  says({ asked: null });
  assert.deepEqual(says({ inbox: row("agent_failed") }), ["error", "Error"]);
  // project-per-browser-tab FR-051.
  assert.deepEqual(says({ asked: "stopped" }), ["stopped", "Stopped"], "it failed days ago, and nothing goes on with it");
  assert.deepEqual(says({ inbox: row("queued"), status: queue([5, 7]) }), ["queued", "Queued · 2"], "it is back in line");
  says({ asked: null, status: queue([]) });
  assert.deepEqual(says({ inbox: row("awaiting_verification", { own_checks: 1 }) }), ["waiting", "Needs you"]);
  assert.equal(at.host.querySelector("[data-finished-at]"), null);
  assert.deepEqual(says({ inbox: row("merged") }), ["done", "Finished"]);
  assert.match(at.host.querySelector("[data-finished-at]").textContent, /^Finished at .*\d\d:\d\d$/);
  assert.deepEqual(says({ inbox: row("launched"), windows: [agentWindow("w1", { status: "idle" })] }), ["idle", "Idle"], "one agent at work says it better");
  assert.deepEqual(says({ windows: [agentWindow("w1"), agentWindow("w2")] }), ["running", "Running"]);
  assert.deepEqual(says({ windows: [agentWindow("w1"), agentWindow("w2", { status: "waiting" })] }), ["waiting", "Needs you"]);
  assert.deepEqual(says({ asked: "paused", windows: [agentWindow("w1", { status: "waiting" })] }), ["stopped", "Stuck"], "gwt goes on by itself after a usage limit");
  assert.deepEqual(says({ asked: "waiting" }), ["waiting", "Needs you"], "a decision waits while its agent works");
  at.close();
});

test("a finished task says what came of it and leads to its pull request (FR-085)", () => {
  const inbox = { 7: { state: "merged", issue: { number: 7, state: "closed", title: "Tabs", url: "https://github.test/o/r/issues/7" } } };
  const at = page({ windows: [agentWindow("w1", { status: "stopped" })], finished: { 7: "2026-12-25T05:30:00Z" }, merged: 31, inbox });
  const shows = change => { at.model.update(state => ({ ...state, ...change })); at.flush(); return at.host.querySelector("[data-finished-at]"); };
  const link = () => at.host.querySelector("[data-result-pr]");
  at.screen.open(7);
  at.screen.setHost(at.host);
  assert.match(shows({}).textContent, /^Finished at .*Pull request #31$/);
  assert.equal(link().getAttribute("href"), "https://github.test/o/r/pull/31", "its folder may be gone by then");
  assert.equal(at.calls.includes("records"), false, "what is known is not read");
  const works = [{ id: "w0", linked_issue_numbers: [7], pr_number: 30, pr_url: "https://github.test/o/r/pull/30" }, { id: "w", linked_issue_numbers: [7], progress_summary: "- Codex is running\n- The output has tabs, and each keeps its place.", pr_number: 31, pr_url: "https://github.test/o/r/pull/31#x" }];
  assert.equal(shows({ works }).querySelector("[data-result]").textContent, "The output has tabs, and each keeps its place.");
  assert.equal(link().getAttribute("href"), "https://github.test/o/r/pull/31#x", "the one that gwt saw merged");
  assert.equal(shows({ works: [{ ...works[1], work_summary: "feat: tabs for the output" }] }).querySelector("[data-result]").textContent, "feat: tabs for the output");
  // The window of its agent stays open after the merge.
  assert.ok(shows({ windows: [agentWindow("w1", { status: "idle" })] }).querySelector("[data-result]"));
  assert.equal(at.host.querySelector(".task-talk__head .task-talk__status").textContent, "Finished");
  shows({ works: [{ ...works[1], pr_url: "javascript:alert(1)" }], inbox: { 7: { ...inbox[7], issue: { ...inbox[7].issue, url: "" } } } });
  assert.equal(link(), null, "an address that is no page of the pull request is not a link");
  assert.match(at.host.querySelector("[data-finished-at]").textContent, /Pull request #31$/);
  at.close();
});

test("a finished task whose end is not known yet has the record read once (FR-085)", () => {
  const at = page({ windows: [], inbox: { 7: { state: "merged", issue: { number: 7, state: "closed", title: "Tabs" } } } });
  at.screen.open(7);
  at.screen.setHost(at.host);
  at.model.update(state => ({ ...state, works: [] }));
  at.flush();
  assert.equal(at.calls.filter(call => call === "records").length, 1);
  at.close();
});

test("a task that waits again is moved in the queue from its conversation (FR-068, FR-069)", () => {
  const issue = (number, extra = {}) => ({ state: "queued", issue: { number, state: "open", title: `Task ${number}` }, ...extra });
  const start_waits = [{ code: "dependency", message: "Waiting for #5 to finish.", blocked_by: [5] }, { code: "criteria_missing", message: "Nobody has written yet what counts as done." },
    { code: "slots_full", message: "Waiting for a running issue to finish." }];
  const at = page({ windows: [agentWindow("w1", { status: "stopped" })], inbox: { 5: issue(5), 7: issue(7, { start_waits }), 8: issue(8) } });
  const queue = numbers => { at.model.update(state => ({ ...state, status: { terminal_queue: numbers.map(number => ({ number })) } })); at.flush(); };
  at.screen.open(7);
  at.screen.setHost(at.host);
  queue([5, 7, 8]);
  const place = () => at.host.querySelector('[aria-label="Where this task stands"]');
  assert.equal(place().querySelector("h2").textContent, "2 in line to start");
  assert.deepEqual([...place().querySelectorAll("[data-near-task]")].map(node => node.textContent), ["1#5 Task 5", "2#7 Task 7", "3#8 Task 8"]);
  at.click('[data-help="task"]');
  at.click('[data-help="ask"]');
  at.click('[data-help="limit"]');
  at.click('[data-task-number="5"]');
  assert.deepEqual(at.calls.slice(1), ["issue 5", "pm About issue #7 “Task 7”:\nPlease write what counts as done for this task.", "go limit", "issue 5"]);
  at.click('[data-action="queue-top"]');
  at.click('[data-action="queue-down"]');
  assert.deepEqual(at.asked("issue_monitor_queue_move"), [{ kind: "issue_monitor_queue_move", issue_number: 7, position: 0 }, { kind: "issue_monitor_queue_move", issue_number: 7, position: 2 }]);
  const result = extra => at.screen.receive({ kind: "issue_monitor_queue_result", issue_numbers: [7], ...extra });
  assert.equal(result({ operation: "push" }), false, "the reply to another change says nothing here");
  assert.equal(result({ operation: "move", error: "The queue changed meanwhile." }), true);
  assert.match(place().querySelector('[role="alert"]').textContent, /The queue changed meanwhile\./);
  queue([7, 5, 8]);
  assert.equal(place().querySelector("h2").textContent, "Next to start");
  assert.equal(place().querySelector('[data-action="queue-up"]').disabled, true);
  at.click('[data-action="queue-remove"]');
  assert.deepEqual(at.asked("issue_monitor_queue_remove"), [{ kind: "issue_monitor_queue_remove", issue_numbers: [7] }]);
  result({ operation: "remove" });
  queue([5, 8]);
  assert.equal(place().querySelector("h2").textContent, "Not in the queue");
  at.click('[data-action="queue-add"]');
  assert.deepEqual(at.asked("issue_monitor_queue_push"), [{ kind: "issue_monitor_queue_push", issue_numbers: [7] }]);
  result({ operation: "push", held: [{ issue_number: 7, machine: "studio", working: false }] });
  assert.match(place().querySelector('[role="alert"]').textContent, /Not added\. It is in the queue of studio\./);
  at.close();
});

test("a task that could not start is reported as gwt's own problem, with its number and reason (FR-070)", () => {
  const at = page({ windows: [], inbox: { 8: { state: "launch_failed", error_message: "The disk is full." } } });
  at.screen.open(8);
  at.screen.setHost(at.host);
  at.click('[data-action="report-bug"]');
  assert.deepEqual(at.calls.at(-1), { message: "Task #8 could not start: The disk is full." });
  at.model.update(state => ({ ...state, inbox: { 8: { state: "agent_failed", error_message: "The tool ended with code 1." } } }));
  at.flush();
  at.click('[data-action="report-bug"]');
  assert.equal(at.calls.at(-1).message, "Task #8 stopped part-way: The tool ended with code 1.");
  at.close();
});

test("a finished task lists what was decided without asking, and one is changed from there (FR-086)", async () => {
  const inbox = { 7: { state: "merged", issue: { number: 7, state: "closed", title: "Tabs" } } };
  const at = page({ windows: [agentWindow("w1", { status: "stopped" })], finished: { 7: "2026-12-25T05:30:00Z" }, merged: 31, inbox });
  const box = () => at.host.querySelector(".task-talk__decided"), texts = () => [...at.host.querySelectorAll("[data-decision] > p")].map(node => node.textContent);
  const answer = extra => { at.screen.receive({ kind: "task_notes", request_id: at.asked("load_task_notes").at(-1).request_id, issue_number: 7, entries: [], ...extra }); };
  const again = extra => { at.screen.receive({ kind: "task_notes_changed" }); answer(extra); };
  const own = (texts, pull_request) => ({ own_decisions: { items: texts.map((text, index) => ({ entry_id: `e${index}`, at: "2026-12-25T01:00:00Z", text })), pull_request } });
  at.screen.open(7);
  at.screen.setHost(at.host);
  assert.equal(box(), null);
  answer(own(["Kept the old name. Reason: scripts use it.", `Long ${"word ".repeat(60)}`, "Third", "Fourth", "Fifth"], "listed"));
  assert.match(box().querySelector("h2").textContent, /Decided without asking you/);
  assert.equal(texts().length, 3, "a long list is folded");
  const tick = () => new Promise(resolve => setTimeout(resolve, 0));
  at.click("[data-action=more-decisions]");
  await tick();
  assert.equal(texts().length, 5);
  assert.equal(at.host.querySelectorAll("[data-folded]").length, 1);
  at.click("[data-action=whole-decision]");
  await tick();
  assert.equal(at.host.querySelectorAll("[data-folded]").length, 0);
  assert.equal(at.host.querySelector("[data-question]"), null, "nothing waits for an answer");

  at.click("[data-action=change-decision]");
  await tick();
  const field = at.host.querySelector("[data-follow-up] textarea");
  assert.equal(field[Object.keys(field).find(key => key.startsWith("__reactProps"))].value, "Change this: Kept the old name. Reason: scripts use it.\nInstead: ");
  assert.deepEqual(at.asked("add_follow_up_task"), [], "nothing is sent by itself");

  // None, not said, and what gwt cannot know are three answers.
  const note = () => at.host.querySelector("[data-decided-note]")?.textContent;
  again(own([], "none"));
  assert.deepEqual([box(), note()], [null, undefined]);
  again(own([], "unsaid"));
  assert.match(note(), /did not say whether it decided anything/);
  again(own([], "listed"));
  assert.match(note(), /in its pull request/);
  again(own([]));
  assert.deepEqual([box(), note()], [null, undefined], "work from before gwt asked for it");
  again(own(["Kept the old name"], "none"));
  assert.deepEqual(texts(), ["Kept the old name"], "what is on record counts");
  again({ error: "The Board could not be read." });
  assert.deepEqual(texts(), ["Kept the old name"], "a read that failed takes nothing away");
  // An agent that works on it again is not done deciding.
  at.model.update(state => ({ ...state, windows: [agentWindow("w1")] }));
  at.flush();
  assert.equal(box(), null);
  at.close();
});
