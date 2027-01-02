import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { mountIsland } from "../react/islands.js";
import { taskOf } from "../task-sessions.js";
import { standingView } from "../task-standing.js";
import { createTaskConversation } from "../task-conversation.js";
import { capturePresses } from "./fixtures/pointer.mjs";

const { window, document } = parseHTML("<html><body></body></html>");
globalThis.window ??= window;
globalThis.document ??= document;

const at = minute => `2026-12-25T01:${String(minute).padStart(2, "0")}:00Z`;
const agent = (id, extra = {}) => ({ id, name: `Agent ${id}`, tool: "Claude Code", windowId: `w-${id}`,
  running: true, state: "running", stateLabel: "Running", ...extra });
const task = (sessions, extra = {}) => ({ key: "p:7", number: 7, title: "Tidy the output panel", sessions, failure: null, question: null, notes: [], ...extra });
const words = (id, role, text, minute, extra = {}) => ({ id, role, text, timestamp: at(minute), ...extra });
const work = (id, after, steps, extra = {}) => ({ id, after, steps, failed: 0, open: false, latest: { kind: "shell", tool: "Bash", title: "cargo test" },
  started_at: at(1), ended_at: at(9), ...extra });

// The gwt side: remembers what was asked and answers when told to.
function screen(first, options = {}) {
  const sent = [];
  let answer = "sent";
  const opened = [];
  const model = createTaskConversation({ send: message => { if (answer !== "unavailable") sent.push(message); return answer; },
    makeId: () => `op-${sent.length}`, ...options });
  const container = document.createElement("div");
  document.body.appendChild(container);
  const island = mountIsland("task-conversation", container, { store: model.store, actions: { ...model.actions, ...options.terminalActions }, openTerminal: request => opened.push(request) });
  model.show(first);
  const last = kind => sent.findLast(message => message.kind === kind);
  return {
    model, container, sent, opened, last,
    line: answered => { answer = answered; },
    history(sessionId, messages, { running = true, conversation = {}, continuation = { available: false, keeps_conversation: true, unavailable: "running" }, not_resumed, output } = {}) {
      const request = sent.findLast(message => message.kind === "load_session_history" && message.session_id === sessionId);
      return model.receive({ kind: "session_history", request_id: request.request_id, session_id: sessionId, history: {
        record: { running, continuation, not_resumed },
        conversation: { conversation_id: `c-${sessionId}`, availability: "ready", messages, older_messages: [], has_older: false, ...conversation },
        ...(output ? { output_base64: output } : {}) } });
    },
    text: selector => [...container.querySelectorAll(selector)].map(node => node.textContent),
    click: selector => { const node = container.querySelector(selector); assert.ok(node, selector); node.dispatchEvent(new window.Event("click", { bubbles: true })); },
    close() { island.unmount(); container.remove(); model.dispose(); },
  };
}

test("the conversation opens first, with what was done folded into one line between the messages", () => {
  const page = screen(task([agent("a")]));
  page.history("a", [words("m1", "user", "Tidy the panel.", 1), words("m2", "assistant", "Done. **24** tests pass.", 9)],
    { conversation: { work: [work("k1", "m1", 12, { failed: 1, commands: 7, changed_files: 1, read_files: 3 })] } });
  assert.equal(page.container.querySelector("[data-task]").dataset.tab, "conversation");
  assert.deepEqual([...page.container.querySelectorAll("[data-item]")].map(node => node.dataset.item), ["person", "work", "agent"]);
  const row = page.container.querySelector("[data-work] > button");
  assert.match(row.textContent, /Work · 12 steps7 commands · 1 file changed · 3 files read.*cargo test.*1 failed.*8 min/);
  assert.equal(row.getAttribute("aria-expanded"), "false");
  assert.equal(page.sent.some(message => message.kind === "load_session_work"), false, "the steps are read when they are opened");
  page.close();
});

test("“…” stands from what a person sent until the agent says something (pm-conversation-home FR-020)", () => {
  const page = screen(task([agent("a")]));
  const typing = () => page.container.querySelectorAll("[data-typing]").length;
  const asked = [words("m1", "assistant", "Done.", 1), words("m2", "user", "Now the footer.", 2)];
  page.history("a", asked.slice(0, 1));
  assert.equal(typing(), 0);
  page.close();

  const again = screen(task([agent("a")]));
  again.history("a", asked);
  assert.equal(again.container.querySelector("[data-typing]").getAttribute("aria-label"), "Agent a is answering");
  assert.equal(again.container.querySelectorAll('[data-typing] [aria-hidden="true"] i').length, 3, "moving dots, which a screen reader skips");
  again.model.show(task([agent("a", { state: "waiting", stateLabel: "Waiting" })]));
  assert.equal(again.container.querySelector("[data-typing]"), null, "one that waits for the person answers nothing");
  again.close();

  const answered = screen(task([agent("a")]));
  answered.history("a", [...asked, words("m3", "assistant", "On it.", 3)]);
  assert.equal(answered.container.querySelector("[data-typing]"), null);
  answered.close();
});

test("an agent that never reported its start says so, with what to do (session-start FR-010)", async () => {
  const unheard = { cause: "unknown", reason: "It may wait for you in its terminal." };
  const page = screen(task([agent("a", { unheard })]));
  page.history("a", []);
  assert.match(page.text("[data-unheard]")[0], /Agent a has not reported yet.*has not told gwt that it started.*may wait for you in its terminal/);
  page.click('[data-action="unheard-stop"]');
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.ok(page.container.querySelector(".task-talk__stop"), "stopping asks as always");
  page.click('[data-action="unheard-terminal"]');
  assert.equal(page.container.querySelector("[data-task]").dataset.tab, "terminal");
  page.model.show(task([agent("a")]));
  assert.equal(page.container.querySelector("[data-unheard]"), null, "it goes away once the agent is heard");
  page.close();
});

test("an agent without a window says why gwt did not bring it back", () => {
  const page = screen(task([agent("a", { running: false, windowId: null })]));
  page.history("a", [words("m1", "assistant", "Half done.", 1)], { running: false, continuation: { available: true, keeps_conversation: true },
    not_resumed: { session_id: "a", reason: "too_old", message: "This agent had not worked for a long time." } });
  assert.deepEqual(page.text("[data-reason]"), ["It did not go on when gwt was opened again. This agent had not worked for a long time."]);
  page.close();
});

test("an opened line shows its steps, and stays open while the agent goes on", async () => {
  const page = screen(task([agent("a")]));
  const messages = [words("m1", "user", "Tidy the panel.", 1)];
  page.history("a", messages, { conversation: { work: [work("k1", "m1", 2, { open: true, ended_at: undefined })] } });
  assert.match(page.text("[data-work] > button")[0], /Working · 2 steps/);
  page.click("[data-work] > button");
  const asked = page.last("load_session_work");
  assert.deepEqual([asked.session_id, asked.work_id], ["a", "k1"]);
  const steps = [{ id: "s1", kind: "read", tool: "Read", title: "panel.ts", state: "done", output: "<b>plain</b>" }, { id: "s2", kind: "shell", tool: "Bash", title: "cargo test", state: "open" }];
  page.model.receive({ kind: "session_work", request_id: asked.request_id, session_id: "a", work: { id: "k1", steps, has_older: false } });
  assert.deepEqual([...page.container.querySelectorAll("[data-step-state]")].map(node => node.dataset.stepState), ["done", "open"]);
  page.click('[data-step-state="done"] button');
  await new Promise(resolve => setTimeout(resolve));
  assert.equal(page.container.querySelector("[data-step-state] pre").textContent, "<b>plain</b>", "output is shown as text");

  page.model.refresh("a");
  page.history("a", messages, { conversation: { work: [work("k1", "m1", 3)] } });
  const again = page.last("load_session_work");
  assert.notEqual(again.request_id, asked.request_id, "a line left open reads its new steps");
  page.model.receive({ kind: "session_work", request_id: again.request_id, session_id: "a", work: { id: "k1", has_older: false,
    steps: [steps[0], { ...steps[1], state: "done" }, { id: "s3", kind: "edit", tool: "Edit", title: "panel.ts", state: "done" }] } });
  assert.equal(page.container.querySelectorAll("[data-step-state]").length, 3);
  assert.equal(page.container.querySelector("[data-step-state] pre")?.textContent, "<b>plain</b>", "what was opened inside stays open");
  page.close();
});

test("a long line shows its newest steps, and the earlier ones in front of them when asked", () => {
  const page = screen(task([agent("a")]));
  const step = number => ({ id: `s${number}`, kind: "shell", tool: "Bash", title: `step ${number}`, state: "done" });
  const answer = (steps, has_older) => { const asked = page.last("load_session_work");
    page.model.receive({ kind: "session_work", request_id: asked.request_id, session_id: "a", work: { id: "k1", steps, has_older } }); return asked; };
  const shown = () => page.text(".task-talk__steps code");
  page.history("a", [words("m1", "user", "Go.", 1)], { conversation: { work: [work("k1", "m1", 4)] } });
  page.click("[data-work] > button");
  answer([step(3), step(4)], true);
  page.click("[data-action=older-steps]");
  assert.equal(answer([step(1), step(2)], false).before, "s3");
  assert.deepEqual(shown(), ["step 1", "step 2", "step 3", "step 4"]);
  assert.equal(page.container.querySelector("[data-action=older-steps]"), null);
  page.model.refresh();
  page.history("a", [words("m1", "user", "Go.", 1)], { conversation: { work: [work("k1", "m1", 5)] } });
  answer([step(4), step(5)], true);
  assert.deepEqual(shown(), ["step 1", "step 2", "step 3", "step 4", "step 5"]);
  assert.equal(page.container.querySelector("[data-action=older-steps]"), null);
  page.close();
});

test("without a connection nothing is lost: the text stays and the conversation is read on reconnect", () => {
  const page = screen(task([agent("a")]));
  page.history("a", [words("m1", "assistant", "Hello.", 1)]);
  page.line("unavailable");
  page.model.actions.edit("Go on");
  page.model.actions.submit();
  assert.equal(page.model.store.read().composer.draft, "Go on");
  assert.match(page.text(".task-talk__composer p")[0], /Not connected/);
  page.model.show(task([agent("b", { running: false, state: "stopped" })], { key: "p:8" }));
  assert.match(page.text("[role=alert]")[0], /Not connected/);
  assert.match(page.text(".task-talk__composer p")[0], /could not be read/);
  page.line("sent");
  page.model.refresh();
  page.history("b", [words("m2", "assistant", "Back.", 1)]);
  assert.equal(page.container.querySelector("[role=alert]"), null);
  assert.equal(page.container.querySelectorAll("[data-message]").length, 1);
  page.close();
});

test("an agent that is not running has nothing in progress", () => {
  const page = screen(task([agent("a", { running: false, state: "stopped" })]));
  page.history("a", [words("m1", "user", "Go.", 1)], { running: false, continuation: { available: true, keeps_conversation: true },
    conversation: { work: [work("k1", "m1", 2, { open: true })] } });
  assert.match(page.text("[data-work] > button")[0], /^Work · 2 steps/);
  page.close();
});

test("the limit that gwt tells above is not told again by the tool, and an earlier one stays", () => {
  const hit = (id, minute) => words(id, "assistant", "You've hit your 5-hour limit · resets 8:17am (UTC)", minute);
  const said = limited => {
    const page = screen(task([agent("a", { state: "waiting", limitTold: limited })]));
    page.history("a", [hit("m1", 1), words("m2", "assistant", "Goes on.", 2), hit("m3", 3)], { conversation: { work: [work("k1", "m3", 1)] } });
    const shown = [...page.container.querySelectorAll("[data-message]")].map(node => node.dataset.message);
    assert.equal(page.text("[data-work] > button").length, 1);
    page.close();
    return shown;
  };
  assert.deepEqual([said(true), said(false)], [["m1", "m2"], ["m1", "m2", "m3"]]);
  const page = screen(task([agent("b"), agent("a", { state: "waiting", limitTold: true })]));
  page.history("b", [words("b1", "assistant", "Works.", 1)]);
  page.history("a", [hit("a1", 2)]);
  assert.equal(page.container.querySelectorAll('[data-message="a1"]').length, 1, "gwt tells above only of the selected agent");
  page.close();
});

test("what gwt told the agent at the start is not shown as the person's words", () => {
  const page = screen(task([agent("a")]));
  page.history("a", [words("m1", "user", "Work on Issue 7.", 1, { author: "gwt" }), words("m2", "assistant", "Reading.", 2)]);
  assert.equal(page.container.querySelector(".task-talk__message--me"), null);
  assert.match(page.text("[data-item=brief]")[0], /gwt started this agent/);
  page.close();
});

test("two agents on one task make one conversation, in the order things were said", () => {
  const page = screen(task([agent("a"), agent("b", { name: "Codex · Review" })], {
    notes: [{ id: "n1", kind: "handover", title: "Ready for review", text: "All done", at: at(5), author: "Agent a" }] }));
  page.history("a", [words("a1", "assistant", "Written.", 4), words("a2", "assistant", "Fixed.", 8)]);
  page.history("b", [words("b1", "assistant", "One finding.", 6)]);
  assert.deepEqual([...page.container.querySelectorAll("[data-item] [data-message], [data-item] [data-note]")].map(node => node.dataset.message ?? node.dataset.note), ["a1", "n1", "b1", "a2"]);
  assert.deepEqual(page.text(".task-talk__agents b"), ["Agent a", "Codex · Review"]);
  page.click('[data-session="b"]');
  assert.equal(page.model.store.read().composer.sessionId, "b", "what is written goes to the chosen agent");
  page.close();
});

test("nothing older than the shortest loaded record is shown while the other agent has more to read", () => {
  const page = screen(task([agent("a"), agent("b")]));
  page.history("a", [words("a1", "assistant", "Early.", 1), words("a2", "assistant", "Late.", 9)]);
  page.history("b", [words("b2", "assistant", "Middle.", 5)], { conversation: { has_older: true } });
  assert.deepEqual([...page.container.querySelectorAll("[data-message]")].map(node => node.dataset.message), ["b2", "a2"]);
  page.click("[data-action=older]");
  const asked = page.last("load_session_history");
  assert.deepEqual([asked.session_id, asked.before], ["b", "b2"]);
  page.model.receive({ kind: "session_history", request_id: asked.request_id, session_id: "b", history: { record: { running: true }, conversation: {
    conversation_id: "c-b", availability: "ready", messages: [words("b2", "assistant", "Middle.", 5)], older_messages: [words("b1", "assistant", "First.", 0)], has_older: false } } });
  assert.deepEqual([...page.container.querySelectorAll("[data-message]")].map(node => node.dataset.message), ["b1", "a1", "b2", "a2"]);
  assert.equal(page.container.querySelector("[data-action=older]"), null);
  page.close();
});

test("a tool whose conversation cannot be read shows its terminal alone", () => {
  const page = screen(task([agent("a", { tool: "Other tool" })]));
  page.history("a", [], { conversation: { availability: "unsupported" } });
  assert.equal(page.container.querySelector("[data-task]").dataset.tab, "terminal");
  assert.equal(page.container.querySelectorAll(".task-talk__tabs [data-view]").length, 0);
  assert.match(page.text("[data-unreadable]")[0], /cannot read Other tool's conversation/);
  assert.deepEqual(page.opened.map(({ id, output }) => [id, output]), [["w-a", null]]);
  page.close();
});

// agent-interruption-lifecycle FR-073.
test("a text for an ended agent whose conversation cannot be read has a box until it was sent", () => {
  const ended = task([agent("a", { tool: "Other tool", running: false, state: "stopped" })]);
  const page = screen(ended);
  const read = running => page.history("a", [], { running, conversation: { availability: "unsupported" }, continuation: { available: !running, keeps_conversation: false } });
  const tab = () => page.container.querySelector("[data-task]").dataset.tab;
  const box = () => page.container.querySelector(".task-talk__composer textarea");
  read(false);
  read(false);
  assert.deepEqual([tab(), box()], ["terminal", null]);
  page.model.actions.select("a", "conversation");
  page.model.actions.continueDraft("P");
  assert.equal(tab(), "conversation");
  assert.ok(box());
  assert.equal(page.model.store.read().composer.draft, "P");
  page.model.actions.edit("");
  assert.ok(box(), "it does not go away under the person's hands");
  page.click('[data-view="terminal"]');
  assert.equal(tab(), "terminal");
  page.click('[data-view="conversation"]');
  page.model.actions.edit("Please go on");
  page.model.show(task([agent("b")], { key: "p:8" }));
  page.model.show(ended);
  read(false);
  assert.equal(tab(), "conversation", "a text that was kept can be reached");
  page.model.actions.submit();
  assert.equal(page.last("continue_session").text, "Please go on");
  page.model.receive({ kind: "session_continue_result", operation_id: page.last("continue_session").operation_id, outcome: "started" });
  page.model.show(task([agent("a", { tool: "Other tool" })]));
  read(true);
  assert.deepEqual([tab(), box()], ["terminal", null], "the agent that started again shows its terminal");
  page.close();
});

test("a terminal can be copied from, given files and sent the keys a phone lacks", () => {
  const done = [], terminalActions = Object.fromEntries(["copyOutput", "attachFiles", "sendKey"].map(name => [name, (...args) => done.push([name, ...args])]));
  const page = screen(task([agent("a")]), { terminalActions });
  page.history("a", [words("m1", "assistant", "Done.", 1)]);
  assert.equal(page.container.querySelector("[data-action=copy-output]"), null);
  page.click('[data-view="terminal"]');
  page.click("[data-action=copy-output]");
  page.click("[data-action=attach-files]");
  for (const key of page.container.querySelectorAll('[aria-label="Keys"] button')) key.dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.deepEqual(done, [["copyOutput", "w-a"], ["attachFiles", "w-a"], ...["\u001b", "\t", "\u001b[A", "\u001b[B", "\u0003"].map(data => ["sendKey", "w-a", data])]);

  assert.equal(page.container.querySelector("[data-action=paste-text]"), null, "no Paste where the browser keeps the clipboard to itself");

  // What an ended agent left can only be copied.
  page.model.show(task([agent("a", { running: false, state: "stopped", windowId: null })]));
  page.history("a", [], { running: false });
  page.history("a", [], { running: false, output: "b2s=" });
  assert.ok(page.container.querySelector("[data-action=copy-output]"));
  assert.equal(page.container.querySelector('[data-action=attach-files], [aria-label="Keys"]'), null);
  page.close();
});

test("on a phone a terminal that runs is opened on the phone's own page", () => {
  const opened = [], done = () => assert.fail("a terminal that is not here has no buttons");
  const page = screen(task([agent("a")]), { terminalActions: { openElsewhere: id => opened.push(id), copyOutput: done, attachFiles: done, sendKey: done } });
  page.history("a", [words("m1", "assistant", "Done.", 1)]);
  page.click('[data-view="terminal"]');
  assert.equal(page.container.querySelector('.terminal-root, [aria-label="Terminal actions"], [aria-label="Keys"]'), null);
  page.click("[data-action=open-terminal]");
  assert.deepEqual(opened, ["w-a"]);

  page.model.show(task([agent("a", { running: false, state: "stopped", windowId: null })]));
  page.history("a", [], { running: false });
  page.history("a", [], { running: false, output: "b2s=" });
  assert.ok(page.container.querySelector(".terminal-root"), "what an ended one left is read here");
  page.close();
});

test("the terminal of an ended agent shows its last output, read only when it is looked at", () => {
  const page = screen(task([agent("a", { running: false, state: "stopped" })]));
  const ended = { running: false, continuation: { available: true, keeps_conversation: true } };
  page.history("a", [words("m1", "assistant", "Done.", 1)], ended);
  assert.equal(page.sent.some(message => message.include_output), false);
  page.click('[data-view="terminal"]');
  assert.equal(page.last("load_session_history").include_output, true);
  assert.equal(page.opened.length, 0);
  page.history("a", [words("m1", "assistant", "Done.", 1)], { ...ended, output: "b3V0" });
  assert.deepEqual(page.opened.map(({ output }) => output), ["b3V0"]);
  page.close();
});

test("text goes to a running agent's terminal, and is kept until it is known to have arrived", () => {
  const page = screen(task([agent("a")]));
  const first = [words("m1", "assistant", "Hello.", 1)];
  page.history("a", first);
  page.model.actions.edit("Also the footer");
  page.model.actions.submit();
  const asked = page.last("pane_send_input");
  assert.deepEqual([asked.session_id, asked.text], ["a", "Also the footer\r"]);
  page.model.receive({ kind: "pane_send_result", ok: false, error: "The pane is gone.", request_id: asked.request_id });
  assert.equal(page.model.store.read().composer.draft, "Also the footer");
  assert.match(page.text(".task-talk__composer p")[0], /The pane is gone/);

  page.model.actions.submit();
  page.model.receive({ kind: "pane_send_result", ok: true, request_id: page.last("pane_send_input").request_id });
  assert.equal(page.model.store.read().composer.draft, "");
  assert.equal(page.container.querySelectorAll("[data-sent]").length, 1);
  page.history("a", [...first, words("m2", "user", "Also the footer", 2)]);
  assert.equal(page.container.querySelectorAll("[data-sent]").length, 0, "the agent's own record takes its place");
  page.close();
});

test("text can be sent from a page opened over plain HTTP, where the browser makes no UUID", t => {
  Object.defineProperty(globalThis.crypto, "randomUUID", { configurable: true, value: undefined });
  t.after(() => delete globalThis.crypto.randomUUID);
  const page = screen(task([agent("a")]), { makeId: undefined });
  page.history("a", [words("m1", "assistant", "Hello.", 1)]);
  for (const text of ["One", "Two"]) {
    page.model.actions.edit(text);
    page.model.actions.submit();
    page.model.receive({ kind: "pane_send_result", ok: true, request_id: page.last("pane_send_input").request_id });
  }
  assert.equal(page.model.store.read().composer.draft, "");
  assert.equal(page.container.querySelectorAll("[data-sent]").length, 2);
  page.close();
});

test("text to an ended agent continues it, and a refusal keeps the text", () => {
  const page = screen(task([agent("a", { running: false, state: "stopped" })]));
  page.history("a", [words("m1", "assistant", "Done.", 1)], { running: false, continuation: { available: true, keeps_conversation: false } });
  assert.match(page.text(".task-talk__composer p")[0], /A new one starts/);
  const write = () => { page.model.actions.edit("Go on"); page.model.actions.submit(); return page.last("continue_session"); };
  let asked = write();
  assert.deepEqual([asked.session_id, asked.text], ["a", "Go on"]);
  page.model.receive({ kind: "session_continue_result", operation_id: asked.operation_id, session_id: "a", outcome: "refused", message: "No place." });
  assert.equal(page.model.store.read().composer.draft, "Go on");
  asked = write();
  page.model.receive({ kind: "session_continue_result", operation_id: asked.operation_id, session_id: "a", outcome: "continuing" });
  assert.equal(page.model.store.read().composer.sending, true, "how it ended comes with the work's own outcome");
  page.model.receive({ kind: "continue_work_outcome", operation_id: asked.operation_id, outcome: "started_with_handoff" });
  assert.equal(page.model.store.read().composer.draft, "");
  page.close();
});

test("an agent that cannot go on says why and takes no text", () => {
  const page = screen(task([agent("a", { running: false, state: "stopped" })]));
  page.history("a", [words("m1", "assistant", "Done.", 1)], { running: false, continuation: { available: false, keeps_conversation: false, unavailable: "place_missing" } });
  assert.match(page.text(".task-talk__composer p")[0], /no longer exist/);
  assert.equal(page.container.querySelector("textarea").hasAttribute("disabled"), true);
  page.close();
});

// docker-devcontainer-ui FR-034.
test("a start that failed in its container can go on without Docker", () => {
  const failure = { stopped: false, reason: "Docker is not running.", automatic: false, canRetry: true };
  let started = 0;
  const page = screen(task([], { failure }), { terminalActions: { startOnHost: () => { started += 1; } } });
  assert.equal(page.container.querySelector("[data-action=start-on-host]"), null, "nothing says that Docker was the reason");
  page.model.show(task([], { failure: { ...failure, inDocker: true } }));
  assert.equal(page.container.querySelector("[data-action=start-on-host]").textContent, "Start without Docker");
  page.click("[data-action=start-on-host]");
  assert.equal(started, 1);
  page.close();
});

test("a task that could not start stands on the same screen, with its reason and a retry", () => {
  const retried = [];
  let connected = false;
  const failure = { stopped: false, reason: "The worktree could not be made.", automatic: false, canRetry: true };
  const page = screen(task([], { failure }), { onRetry: which => { retried.push(which.key); return connected ? "sent" : "unavailable"; } });
  assert.match(page.text("[data-task-failure]")[0], /Could not start.*The worktree could not be made\..*Not by itself/);
  assert.equal(page.container.querySelector(".task-talk__composer"), null);
  page.click("[data-action=retry]");
  assert.match(page.text("[data-task-failure]")[0], /Not connected to gwt/);
  connected = true;
  page.click("[data-action=retry]");
  assert.equal(page.container.querySelector("[data-action=retry]").hasAttribute("disabled"), true);
  page.model.show(task([], { failure: { ...failure, reason: "No room on the disk." } }));
  assert.equal(page.container.querySelector("[data-action=retry]").hasAttribute("disabled"), false, "a new reason can be retried again");
  assert.equal(retried.length, 2);
  page.model.show(task([agent("a", { launch: { stage: "docker_image" } })]));
  assert.equal(page.container.querySelector("[data-task-failure]"), null);
  assert.match(page.text("[data-launch-stage]")[0], /Agent a is starting.*container image/);
  assert.deepEqual([...page.container.querySelectorAll("[data-stage-state]")].map(node => node.dataset.stageState), ["done", "done", "done", "now", "next", "next", "next"]);
  page.close();
});

test("a stuck task says what it waits for under the conversation, unless a question says it", () => {
  const stuck = { kind: "decision", label: "Waits for a decision", reason: "Keep the old files?" };
  const page = screen(task([], { stuck }));
  const said = (extra = {}) => { page.model.show(task([], extra)); return page.text("[data-stuck]"); };
  assert.deepEqual(page.text("[data-stuck]"), ["StuckWaits for a decisionKeep the old files?"]);
  assert.equal(page.container.textContent.includes("No agent has worked"), false);
  assert.deepEqual(said({ stuck: { kind: null, label: "", reason: "Written before kinds." } }), ["StuckWritten before kinds."]);
  assert.deepEqual(said(), []);
  assert.deepEqual(said({ stuck, question: { id: "d1", question: "Keep them?", options: ["Yes", "No"], balance: [], facts: [], busy: false } }), []);
  page.close();
});

test("a reply for the task shown before changes nothing", () => {
  const page = screen(task([agent("a")]));
  const asked = page.last("load_session_history");
  page.model.show(task([agent("b")], { key: "p:8", title: "Another" }));
  assert.equal(page.model.receive({ kind: "session_history", request_id: asked.request_id, session_id: "a", history: { record: {}, conversation: { messages: [words("m1", "assistant", "Old.", 1)] } } }), false);
  assert.equal(page.container.querySelector("[data-message]"), null);
  page.close();
});

test("a state change reads the agent once more, and lines that did not change keep their elements", () => {
  const page = screen(task([agent("a")]));
  const first = words("m1", "assistant", "Hello.", 1);
  page.history("a", [first]);
  const asked = () => page.sent.filter(message => message.kind === "load_session_history").length;
  const item = page.model.store.read().items[0], count = asked();
  page.model.show(task([agent("a")]));
  assert.equal(asked(), count, "the same state asks for nothing");
  page.model.show(task([agent("a", { state: "waiting", stateLabel: "Waiting" })]));
  page.model.refresh("a");
  assert.equal(asked(), count + 1, "one read at a time");
  page.history("a", [{ ...first }, words("m2", "assistant", "More.", 2)]);
  assert.equal(asked(), count + 2, "a change during the read is read after it");
  page.model.show(task([agent("a", { state: "waiting", stateLabel: "Waiting" })]));
  assert.equal(page.model.store.read().items[0].message, item.message);
  page.close();
});

test("stopping a task asks once, for how it ends and what follows", async () => {
  const stopped = [];
  const page = screen(task([agent("a")]), { onStop: (of, session, options) => stopped.push([of.number, session.windowId, options]) });
  const submit = () => page.container.querySelector("form.task-talk__stop").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  const drawn = () => new Promise(resolve => setTimeout(resolve));
  page.click("[data-action=stop]");
  await drawn();
  page.click("[data-action=stop-cancel]");
  await drawn();
  assert.equal(page.container.querySelector("[data-action=stop-confirm]"), null);
  page.click("[data-action=stop]");
  await drawn();
  assert.deepEqual([...page.container.querySelectorAll('.task-talk__stop input[type="radio"]')].filter(node => node.checked).map(node => node.value), ["after_save", "hold"]);
  submit();
  assert.deepEqual(stopped, [[7, "w-a", { how: "after_save", next: "hold" }]]);
  page.model.show(task([agent("a", { running: false, state: "stopped" })]));
  assert.equal(page.container.querySelector("[data-action=stop]"), null);
  page.close();
});

test("a stop on its way can be taken back or hurried, and a stopped task put back into the queue", () => {
  const stopped = [], back = [];
  const page = screen(task([agent("a")], { stop: { state: "saving", line: "It saves its work first, then it stops.", detail: "" } }),
    { onStop: (_task, _session, options) => stopped.push(options), onPutBack: of => back.push(of.number) });
  assert.equal(page.container.querySelectorAll("[data-action=stop]").length, 0);
  page.click("[data-action=stop-keep]");
  page.click("[data-action=stop-now]");
  assert.deepEqual(stopped, [{ how: "keep" }, { how: "now" }]);
  page.model.show(task([agent("a", { running: false })], { stop: { state: "stopped", line: "You stopped this task at 14:05.", detail: "It does not start again by itself.", error: "Not now." } }));
  assert.match(page.text("[data-stop=stopped]")[0], /You stopped this task at 14:05\..*Not now\./);
  page.click("[data-action=put-back]");
  assert.deepEqual(back, [7]);
  page.close();
});

test("a pending question is answered in the conversation", async () => {
  const answers = [];
  const question = { id: "q1", question: "Keep the old file?", lead: "", deferred: false, balance: [{ label: "Still unknown", value: "Who reads it." }], facts: [{ label: "Impact", value: "The panel grows." }],
    options: [{ value: "Keep", label: "Keep", effect: "Nothing changes.", recommended: true }, { value: "Remove", label: "Remove", effect: "", recommended: false }] };
  const page = screen(task([agent("a")], { question }), { onAnswer: (asked, answer) => answers.push([asked.id, answer]) });
  assert.match(page.text('[data-question] [data-home-option="0"]')[0], /Keep.*Recommended.*Nothing changes\./);
  page.click('[data-question] [data-home-option="1"]');
  page.click("[data-question] [data-home-defer]");
  assert.deepEqual(answers, [["q1", "2. Remove"], ["q1", null]]);
  assert.match(page.text("[data-question] .need-facts")[0], /Still unknown.*Who reads it\./);
  page.click("[data-question] [data-need-details]");
  await new Promise(resolve => setTimeout(resolve));
  assert.match(page.text("[data-question] .need-facts")[1], /Impact.*The panel grows\./);
  page.close();
});

const asks = (questions, id = "q1") => ({ conversation: { asking: { id, message_id: "m2", questions } } });
const database = { question: "Which database?", multiple: false, options: [{ label: "PostgreSQL (Recommended)", description: "Needs a server" }, { label: "SQLite" }] };
const waits = () => agent("a", { state: "waiting", stateLabel: "Needs you", reason: "Claude Code asks you something." });
const asked = [words("m1", "user", "Set it up.", 1), words("m2", "assistant", "Which database?\n- PostgreSQL (Recommended)\n- SQLite", 2)];

test("what an agent asks in its terminal is answered with one press below the conversation (FR-089)", () => {
  const page = screen(task([waits()]));
  page.history("a", asked, asks([database]));
  assert.deepEqual(page.text("[data-item]").length, 1, "the question stands once, with its choices");
  assert.match(page.text("[data-agent-question]")[0], /Needs your answer.*Which database\?.*PostgreSQLRecommendedNeeds a server.*SQLite/);
  assert.equal(page.container.querySelector("[data-reason]"), null);
  page.click('[data-home-option="0"]');
  assert.deepEqual({ ...page.last("answer_agent_question"), request_id: 0 }, { kind: "answer_agent_question", session_id: "a", asking: "q1", request_id: 0,
    answers: [{ question: "Which database?", multiple: false, options: ["PostgreSQL (Recommended)", "SQLite"], chosen: [0] }] });
  page.click('[data-home-option="1"]');
  const sent = () => page.sent.filter(message => message.kind === "answer_agent_question");
  assert.equal(sent().length, 1, "one answer at a time");

  // It did not arrive: the question takes an answer again.
  const reply = (ok, error) => page.model.receive({ kind: "pane_send_result", request_id: sent().at(-1).request_id, ok, error });
  reply(false, "The answer did not go through. Look at its terminal.");
  assert.match(page.text("[data-agent-question] [role=alert]")[0], /did not go through/);
  // What is written below is the person's own answer to it.
  assert.match(page.container.querySelector("textarea").getAttribute("placeholder"), /own words/);
  page.model.actions.edit("MySQL, please ");
  page.model.actions.submit();
  assert.deepEqual(sent().at(-1).answers, [{ question: "Which database?", multiple: false, options: ["PostgreSQL (Recommended)", "SQLite"], chosen: [], words: "MySQL, please" }]);
  assert.equal(page.last("pane_send_input"), undefined);
  reply(true);
  assert.equal(page.model.store.read().composer.draft, "");

  page.model.show(task([agent("a")]));
  assert.equal(page.container.querySelector("[data-agent-question]"), null, "an agent that works again asks nothing");
  assert.equal(page.text("[data-item]").length, 2);
  page.close();
});

test("a double press on an answer never answers what the agent asks next (operator-design-system FR-094)", async t => {
  const pointer = capturePresses(window, t);
  const page = screen(task([waits()]));
  page.history("a", asked, asks([database]));
  const answers = () => page.sent.filter(message => message.kind === "answer_agent_question").map(message => message.asking);
  const press = detail => pointer(page.container.querySelector('[data-home-option="0"]'), { detail });
  press(1);
  page.model.receive({ kind: "pane_send_result", request_id: page.last("answer_agent_question").request_id, ok: true });
  page.model.show(task([agent("a")]));
  page.model.show(task([waits()]));
  page.history("a", asked, asks([{ ...database, question: "Which port?" }], "q2"));
  await new Promise(resolve => setTimeout(resolve));
  assert.match(page.text("[data-agent-question]")[0], /Which port\?/);
  press(2);
  assert.deepEqual(answers(), ["q1"]);
  press(0);
  assert.deepEqual(answers(), ["q1", "q2"]);
  page.close();
});

test("several questions, and one that takes several answers, are sent together", () => {
  const page = screen(task([waits()]));
  const checks = { question: "Which checks?", multiple: true, options: [{ label: "Lint" }, { label: "Test" }, { label: "Build" }] };
  page.history("a", asked, asks([database, checks]));
  assert.equal(page.container.querySelector("textarea").disabled, true);
  assert.match(page.text(".task-talk__composer")[0], /Answer the question above first/);
  const send = () => page.container.querySelector('[data-action="send-answers"]'), { chooseOption, writeAnswer, sendAnswers } = page.model.actions;
  for (const option of [2, 1, 0, 1]) chooseOption("a", 1, option);
  assert.equal(send().disabled, true, "the first question has no answer yet");
  chooseOption("a", 0, 1);
  writeAnswer("a", 0, " ");
  assert.equal(send().disabled, true);
  writeAnswer("a", 0, "MySQL");
  assert.equal(send().disabled, false);
  sendAnswers("a");
  assert.deepEqual(page.last("answer_agent_question").answers.map(({ chosen, words }) => [chosen, words]), [[[], "MySQL"], [[0, 2], undefined]]);
  assert.equal(page.container.querySelectorAll("fieldset[disabled]").length, 2);
  page.model.lost();
  assert.match(page.text("[data-agent-question] [role=alert]")[0], /connection was lost/);

  // Its terminal says where it is answered.
  page.model.actions.showTerminal("a");
  assert.match(page.text(".task-talk__asks")[0], /Which database\?/);
  page.click('[data-action="answer-in-conversation"]');
  assert.equal(page.container.querySelector("[data-task]").dataset.tab, "conversation");
  // The next question starts afresh.
  page.model.refresh("a");
  page.history("a", asked, asks([checks], "q2"));
  assert.equal(page.container.querySelectorAll("[data-agent-question] [checked]").length, 0);
  assert.equal(page.container.querySelector("[data-agent-question] [role=alert]"), null);
  page.close();
});

test("the conversation goes on into the agents who worked on the task before, one at a time", () => {
  const page = screen(task([agent("a")], { earlier: [agent("b", { running: false, windowId: null }), agent("c", { running: false, windowId: null })] }));
  page.history("a", [words("a1", "assistant", "The third part.", 30)]);
  assert.deepEqual(page.sent.map(message => message.session_id), ["a"], "nobody else is read before it is asked for");
  const items = () => page.text("[data-item]").map(text => text.match(/The \w+ part/)[0]), older = '[data-action="older"]';
  page.click(older);
  assert.equal(page.last("load_session_history").session_id, "b");
  assert.equal(page.container.querySelector(older).disabled, true);
  page.history("b", [words("b1", "assistant", "The second part.", 20)], { running: false });
  assert.deepEqual(items(), ["The second part", "The third part"]);
  assert.equal(page.container.querySelector(".task-talk__agents"), null, "only who works on it now can be chosen");
  // Another agent takes over: who was read stays where it was.
  page.model.show(task([agent("d")], { earlier: [agent("a", { running: false, windowId: null }), agent("b", { running: false, windowId: null }), agent("c", { running: false, windowId: null })] }));
  page.history("d", []);
  assert.deepEqual(items(), ["The second part", "The third part"]);
  page.click(older);
  page.history("c", [words("c1", "assistant", "The first part.", 10)], { running: false });
  assert.deepEqual(items(), ["The first part", "The second part", "The third part"]);
  assert.equal(page.container.querySelector(older), null);
  page.close();
});

const before = (id, when, about, extra = {}) => agent(id, { running: false, windowId: null, state: "stopped", stateLabel: "Stopped", worked: { at: 1, when, about }, ...extra });

test("the past of a task is one closed line, and who is picked there is read alone (FR-091)", async () => {
  const b = before("b", "Dec 24, 10:00 – 11:00", "The parser"), c = before("c", "", "", { state: "error", stateLabel: "Error" });
  const now = { earlier: [b, c], past: [b, c], failure: { reason: "It could not go on.", canRetry: true } };
  const page = screen(task([agent("a")], now));
  page.history("a", [words("a1", "assistant", "Now.", 30)]);
  const status = () => page.text(".task-talk__head .task-talk__status"), line = '[data-action="work-history"]';
  assert.deepEqual([page.text("[data-past]"), page.text(line), status()], [[], ["Work history2▾"], ["Running"]]);
  page.click(line);
  await settle();
  assert.deepEqual(page.text("[data-past]"), ["Dec 24, 10:00 – 11:00Agent bThe parser", "Time not recordedAgent cErrorWork not recorded"]);
  page.click('[data-past="c"]');
  await settle();
  assert.deepEqual([page.last("load_session_history").session_id, page.text("[data-past]")], ["c", []]);
  page.history("c", [words("c1", "assistant", "Then.", 10)], { running: false });
  const seen = () => [...page.container.querySelectorAll("[data-message]")].map(node => node.dataset.message);
  assert.deepEqual([seen(), status(), page.text("[data-task-failure]"), page.model.store.read().composer], [["c1"], ["Running"], [], null]);
  assert.ok(page.container.querySelector('[data-action="stop"]'), "the agent at work can still be stopped");
  // News of the task does not take the reader away, and joins nobody else.
  page.model.show(task([agent("a", { state: "idle", stateLabel: "Idle" })], now));
  assert.deepEqual([seen(), status()], [["c1"], ["Idle"]]);
  page.click('[data-action="leave-past"]');
  assert.deepEqual([seen(), page.text("[data-task-failure]").length, page.model.store.read().composer.sessionId], [["a1"], 1, "a"]);
  // One that is at work again is no past any more.
  page.model.actions.readPast("b");
  page.model.show(task([agent("b")], { earlier: [c], past: [c] }));
  assert.deepEqual([page.container.querySelector("[data-reading-past]"), page.model.store.read().composer.sessionId], [null, "b"]);
  page.model.show(task([agent("b")]));
  assert.equal(page.container.querySelector(line), null, "nobody worked on it before");
  page.close();
});

test("with nobody at work, one of the past that can go on still takes a text, and the state at the top stays", async () => {
  const a = before("a", "Dec 24, 10:00 – 11:00", "The parser", { windowId: "w-a" }), b = before("b", "Dec 23, 10:00 – 11:00", "The form", { windowId: "w-b", state: "error", stateLabel: "Error" });
  const page = screen(task([a, b], { past: [a, b] }));
  const continuation = { available: true, keeps_conversation: true };
  page.history("a", [], { running: false, continuation });
  page.history("b", [words("b1", "assistant", "Half done.", 5)], { running: false, continuation });
  assert.deepEqual([page.text(".task-talk__agents"), page.text(".task-talk__head .task-talk__status")], [[], ["Stopped"]]);
  page.click('[data-action="work-history"]');
  await settle();
  page.click('[data-past="b"]');
  await settle();
  assert.deepEqual([page.model.store.read().composer.sessionId, page.text(".task-talk__head .task-talk__status")], ["b", ["Stopped"]]);
  page.model.actions.edit("Go on with the form");
  page.model.actions.submit();
  assert.equal(page.last("continue_session").session_id, "b");
  page.model.actions.openTab("terminal");
  assert.deepEqual([page.last("load_session_history").session_id, page.last("load_session_history").include_output], ["b", true]);
  // It goes on as an agent of its own, and the reader goes with it.
  page.model.receive({ kind: "session_continue_result", operation_id: page.last("continue_session").operation_id, outcome: "started" });
  assert.deepEqual([page.model.store.read().past, page.model.store.read().composer.sessionId], [null, "b"]);
  page.model.show(task([agent("next")], { earlier: [a, b], past: [a, b] }));
  assert.deepEqual([page.model.store.read().past, page.model.store.read().composer?.sessionId], [null, "next"]);
  // Who is picked now is only read, also when something was sent to it before.
  page.model.actions.readPast("b");
  page.model.show(task([agent("next", { state: "idle", stateLabel: "Idle" })], { earlier: [a, b], past: [a, b] }));
  assert.equal(page.model.store.read().past?.id, "b");
  page.close();
});

test("with nobody at work, the task stands for the last one who was, until a person picks or writes to another", () => {
  const over = (id, state) => before(id, "", "", { windowId: `w-${id}`, state, stateLabel: state === "error" ? "Error" : "Stopped" });
  const a = over("a", "stopped"), b = over("b", "error"), past = [b, a];
  const told = page => { const { current, composer } = page.model.store.read(); return [current.id, composer.sessionId]; };
  // The records of when each worked come after the windows.
  const page = screen(task([a, b], { past: [a, b] }));
  for (const id of ["a", "b"]) page.history(id, [], { running: false, continuation: { available: true } });
  page.model.show(task([b, a], { past }));
  assert.deepEqual(told(page), ["b", "b"]);
  // Two that were at work end, and the one that was in front ended first.
  page.model.show(task([agent("a"), agent("b")]));
  page.model.actions.select("a");
  page.model.show(task([b, a], { past }));
  assert.deepEqual(told(page), ["b", "b"]);
  // What is being written stays with whom it is for, and so does a pick.
  page.model.actions.showTerminal("a");
  page.model.show(task([b, a], { past }));
  assert.deepEqual(told(page), ["b", "a"]);
  page.model.show(task([agent("a"), agent("b")]));
  page.model.actions.edit("Go on");
  page.model.show(task([b, a], { past }));
  assert.deepEqual([told(page), page.model.store.read().composer.draft], [["b", "a"], "Go on"]);
  page.close();
});

test("one of the past opens with its conversation, offers no next task beside an agent at work, and is written to once it works again", () => {
  const b = before("b", "Dec 24, 10:00 – 11:00", "The parser"), now = { finished: true, earlier: [b], past: [b] };
  const page = screen(task([agent("a")], now));
  page.model.actions.openTab("terminal");
  page.model.actions.readPast("b");
  const { tab, followUp, composer } = page.model.store.read();
  assert.deepEqual([tab, followUp, composer], ["conversation", null, null]);
  page.model.show(task([agent("a"), agent("b")], { finished: true }));
  assert.deepEqual([page.model.store.read().past, page.model.store.read().composer.sessionId], [null, "b"]);
  page.close();
});

test("an agent that ends far down the list of the past brings in nobody who was not asked for", () => {
  const c = before("c", "Dec 24, 10:00 – 11:00", "The parser"), d = before("d", "Dec 23, 10:00 – 11:00", "The form"), b = before("b", "", "");
  const page = screen(task([agent("a"), agent("b")], { earlier: [c, d], past: [c, d] }));
  page.model.show(task([agent("a")], { earlier: [c, d, b], past: [c, d, b] }));
  for (const id of ["a", "b"]) page.history(id, [words(`${id}1`, "assistant", "Said.", 30)]);
  const read = () => [...new Set(page.sent.filter(({ kind }) => kind === "load_session_history").map(message => message.session_id))];
  assert.deepEqual(read(), ["a", "b"]);
  page.model.actions.loadOlder();
  assert.deepEqual(read(), ["a", "b", "c"], "the last one who is not there yet follows");
  page.close();
});

test("the theme and what the agent runs on stand under the name of the task", () => {
  const themes = [];
  const page = screen(task([agent("a", { facts: [["Kind", "Design"], ["Level", "Level 2"], ["Context left", "61%"], ["Branch", "work/7"]] })], { theme: { number: 3, title: "Panels" } }),
    { terminalActions: { openTheme: number => themes.push(number) } });
  assert.deepEqual(page.text(".task-talk__glance > *"), ["ThemePanels›", "Level 2", "Design", "61% context left"]);
  page.click('[data-action="open-theme"]');
  assert.deepEqual(themes, [3]);
  page.model.show(task([agent("a")]));
  assert.equal(page.container.querySelector(".task-talk__glance"), null, "nothing measured takes no room");
  page.close();
});

const settle = () => new Promise(resolve => setTimeout(resolve));
const chosen = (name, type = "text/plain") => new File(["words"], name, { type });
const chips = page => [...page.container.querySelectorAll(".task-talk__composer [data-file]")].map(node => [node.dataset.file, node.dataset.fileState]);

test("a message goes with its files once each has its place in the agent's folder", async () => {
  let finish;
  const page = screen(task([agent("a")]), { upload: file => new Promise(resolve => { finish = () => resolve({ upload_id: `u-${file.name}`, filename: file.name, size: 3 }); }) });
  const send = () => page.container.querySelector("[data-action=send]").disabled;
  page.history("a", [words("m1", "assistant", "Hello.", 1)]);
  assert.equal(send(), true);
  page.model.actions.addFiles([chosen("build.log")]);
  assert.deepEqual([chips(page), send()], [[["build.log", "adding"]], true]);
  assert.match(page.text(".task-talk__composer p")[0], /once its files are added/);
  finish();
  await settle();
  assert.deepEqual([chips(page), send()], [[["build.log", "ready"]], false], "a file alone is a message");

  page.model.actions.edit("Why does it fail?");
  page.model.actions.submit();
  const staged = page.last("stage_session_files");
  assert.deepEqual([staged.session_id, staged.files], ["a", [{ upload_id: "u-build.log", filename: "build.log", size: 3, source: "uploaded" }]]);
  assert.equal(page.last("pane_send_input"), undefined, "the message waits for the place of its file");
  const place = 'File: ".gwt/drop-files/0123456789abcdef0123456789abcdef-build.log"';
  page.model.receive({ kind: "session_files", request_id: staged.request_id, session_id: "a", prompt: place });
  const first = page.last("pane_send_input");
  assert.equal(first.text, `Why does it fail?\n\n${place}\r`);
  page.model.receive({ kind: "pane_send_result", request_id: first.request_id, ok: false, error: "The agent is busy." });
  assert.deepEqual([page.model.store.read().composer.draft, chips(page)], ["Why does it fail?", [["build.log", "ready"]]], "nothing is lost");
  page.model.actions.submit();
  assert.equal(page.sent.filter(message => message.kind === "stage_session_files").length, 1, "a file that has its place is not put there twice");
  page.model.receive({ kind: "pane_send_result", request_id: page.last("pane_send_input").request_id, ok: true });
  assert.deepEqual([page.model.store.read().composer.draft, chips(page)], ["", []]);
  assert.match(page.text("[data-sent]")[0], /Why does it fail\?build\.log$/);
  page.history("a", [words("m1", "assistant", "Hello.", 1), words("m2", "user", `Why does it fail?\n\n${place}`, 2)]);
  assert.equal(page.container.querySelector("[data-sent]"), null);
  assert.deepEqual([page.text("[data-message=m2] .task-talk__plain"), page.text("[data-message=m2] [data-file]")], [["Why does it fail?"], ["build.log"]]);
  page.close();
});

test("files that could not be placed keep the words, and the ended agent starts without them", async () => {
  const page = screen(task([agent("a", { running: false, state: "stopped" })]), { upload: async file => ({ upload_id: file.name }) });
  page.history("a", [words("m1", "assistant", "Hello.", 1)], { running: false, continuation: { available: true, keeps_conversation: true } });
  page.model.actions.edit("Go on");
  page.model.actions.addFiles([chosen("a.txt")]);
  await settle();
  page.model.actions.submit();
  page.model.receive({ kind: "session_files", request_id: page.last("stage_session_files").request_id, session_id: "a", error: "This agent's work folder is gone." });
  assert.equal(page.last("continue_session"), undefined);
  assert.deepEqual([page.model.store.read().composer.draft, chips(page)], ["Go on", [["a.txt", "failed"]]]);
  assert.match(page.text(".task-talk__composer p")[0], /work folder is gone/);
  page.click('[aria-label="Remove a.txt"]');
  page.model.actions.submit();
  assert.equal(page.last("continue_session").text, "Go on");
  page.close();
});

test("what was under way when the connection went is kept, and read again", () => {
  const page = screen(task([agent("a")]));
  const reads = () => page.sent.filter(message => message.kind === "load_session_history").length;
  page.history("a", [words("m1", "assistant", "Hello.", 1)]);
  page.model.actions.edit("Go on");
  page.model.actions.submit();
  page.model.refresh();
  assert.equal(reads(), 2);
  page.model.lost();
  page.model.refresh();
  assert.equal(reads(), 3, "a read that got no reply does not stand in the way");
  assert.equal(page.model.store.read().composer.draft, "Go on");
  assert.match(page.text(".task-talk__composer p")[0], /connection was lost/);
  page.close();
});

test("what a person wrote for a task goes out and stays while they look at another one", async () => {
  const other = task([agent("b")], { key: "p:8", number: 8, title: "Another" });
  const page = screen(task([agent("a")]), { upload: async file => ({ upload_id: file.name }) });
  const composer = () => page.model.store.read().composer;
  page.history("a", [words("m1", "assistant", "Hello.", 1)]);
  page.model.actions.edit("Why does it fail?");
  page.model.actions.addFiles([chosen("build.log")]);
  await settle();
  page.model.actions.submit();
  page.model.show(other);
  const place = 'File: ".gwt/drop-files/0123456789abcdef0123456789abcdef-build.log"';
  assert.equal(page.model.receive({ kind: "session_files", request_id: page.last("stage_session_files").request_id, session_id: "a", prompt: place }), true);
  assert.deepEqual(page.sent.filter(message => message.kind === "pane_send_input").map(({ session_id, text }) => [session_id, text]), [["a", `Why does it fail?\n\n${place}\r`]]);
  assert.equal(composer().draft, "", "nothing of it stands at the other task");
  page.model.actions.edit("Half a thought");
  page.model.receive({ kind: "pane_send_result", request_id: page.last("pane_send_input").request_id, ok: false, error: "The agent is busy." });
  page.model.show(task([agent("a")]));
  assert.deepEqual([composer().draft, composer().error, chips(page)], ["Why does it fail?", "The agent is busy.", [["build.log", "ready"]]]);
  assert.equal(page.sent.filter(message => message.kind === "load_session_history" && message.session_id === "a").length, 2, "its conversation is read again");
  page.model.actions.submit();
  page.model.show(other);
  assert.equal(composer().draft, "Half a thought");
  page.model.receive({ kind: "pane_send_result", request_id: page.last("pane_send_input").request_id, ok: true });
  page.model.show(task([agent("a")]));
  assert.deepEqual([composer().draft, chips(page)], ["", []], "what arrived is not offered again");
  page.close();
});

test("the next task written in a finished one is kept, and its result waits there", () => {
  const made = [];
  const finished = task([agent("a", { running: false, state: "stopped" })], { finished: true });
  const other = task([agent("b", { running: false, state: "stopped" })], { key: "p:8", number: 8, finished: true });
  const page = screen(finished, { onFollowUp: number => made.push(number) });
  const box = () => page.model.store.read().followUp;
  page.model.actions.editFollowUp("Then the footer.");
  page.model.show(other);
  assert.equal(box().draft, "");
  page.model.show(finished);
  assert.equal(box().draft, "Then the footer.");
  page.model.actions.addFollowUp();
  page.model.show(other);
  page.model.receive({ kind: "follow_up_task_result", request_id: page.last("add_follow_up_task").request_id, created: 12, title: "Then the footer." });
  assert.deepEqual([box().made, made], [null, [12]]);
  page.model.show(finished);
  assert.deepEqual([box().draft, box().made.number], ["", 12]);
  page.close();
});

// pm-conversation-home FR-054 (AC-055).
test("a file dropped anywhere on the task's conversation goes to its message, and not while its terminal shows", async () => {
  const page = screen(task([agent("a")]), { upload: async () => ({ upload_id: "u-1" }) });
  page.history("a", [words("m1", "assistant", "Half done.", 1)]);
  const drop = node => {
    const event = new window.Event("drop", { bubbles: true, cancelable: true });
    event.dataTransfer = { types: ["Files"], files: [chosen("build.log")] };
    node.dispatchEvent(event);
    return event.defaultPrevented;
  };
  assert.equal(drop(page.container.querySelector("[data-item]")), true);
  assert.deepEqual(chips(page).map(([name]) => name), ["build.log"]);
  page.model.actions.openTab("terminal");
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(page.container.querySelector("[data-takes-files]"), null, "the terminal takes its own");
  page.close();
});

test("a question stands above the terminal, and is answered there when no conversation can be read", () => {
  const question = { id: "d1", question: "Which tab comes first?", lead: "", balance: [], facts: [], options: [{ value: "Issue", label: "Issue", effect: "" }, { value: "Logs", label: "Logs", effect: "" }] };
  const answers = [];
  const page = screen(task([agent("a", { tool: "Grok Build" })], { question }), { onAnswer: (asked, answer) => answers.push([asked.id, answer]) });
  page.history("a", [], { conversation: { availability: "unsupported" } });
  assert.equal(page.container.querySelector("[data-task]").dataset.tab, "terminal");
  assert.match(page.text("[data-question]")[0], /Which tab comes first\?/);
  page.click('[data-home-option="1"]');
  assert.deepEqual(answers, [["d1", "2. Logs"]]);
  page.close();

  const readable = screen(task([agent("a")], { question }));
  readable.history("a", [words("m1", "assistant", "Done.", 1)]);
  readable.click('[data-view="terminal"]');
  assert.match(readable.text("[data-question]")[0], /Which tab comes first\?/);
  assert.equal(readable.container.querySelector("[data-home-option]"), null, "it is answered in one place");
  readable.click('[data-action="answer-in-conversation"]');
  assert.equal(readable.container.querySelector("[data-task]").dataset.tab, "conversation");
  assert.ok(readable.container.querySelector('[data-question] [data-home-option="1"]'));
  readable.close();
});

test("a running agent's terminal takes a paste, and says how text is selected in it", () => {
  const pasted = [], page = screen(task([agent("a")]), { terminalActions: { copyOutput() {}, attachFiles() {}, pasteText: id => pasted.push(id), selectKey: "Shift" } });
  page.history("a", [words("m1", "assistant", "Done.", 1)]);
  page.click('[data-view="terminal"]');
  assert.deepEqual(page.text(".task-talk__tools > *"), ["Hold Shift to select text", "Copy", "Paste", "Attach"]);
  page.click("[data-action=paste-text]");
  assert.deepEqual(pasted, ["w-a"]);
  page.model.show(task([agent("a", { running: false, state: "stopped", windowId: null })]));
  page.history("a", [], { running: false });
  page.history("a", [], { running: false, output: "b2s=" });
  assert.deepEqual(page.text(".task-talk__tools > *"), ["Copy"], "nothing can be pasted into what an ended agent left");
  page.close();
});

test("a waiting task never replaces a masked provider failure with raw window output", () => {
  const window = { id: "w1", session_id: "s1", linked_issue_number: 7, agent_id: "codex", status: "waiting" };
  const catalog = { appState: { tabs: [{ project_key: "p", workspace: { windows: [window] } }] }, waitingDetails: {} };
  for (const header of ["Provider API error", "Turn stopped"]) {
    catalog.waitingDetails.w1 = header + ": user@example.invalid";
    const sources = { projectKey: "p", catalog, activity: {}, inbox: {} };
    assert.equal(taskOf(7, sources).sessions[0].reason, header);
    for (const state of [{ state: "needs_you" }, { state: "stuck", pause: "waits" }]) {
      const reason = header + ": [masked]";
      const task = taskOf(7, { ...sources, standingOf: () => standingView({ ...state, reason }) });
      assert.equal(task.sessions[0].reason, reason);
    }
    const halted = { ...catalog, runtimeStates: { w1: "error" }, haltDetails: catalog.waitingDetails };
    const reason = header + ": [masked]";
    assert.equal(taskOf(7, { ...sources, catalog: halted, standingOf: () => standingView({ state: "error", reason }) }).sessions[0].reason, reason);
  }
});

test("a live wait keeps a previous failure in history without offering a retry", t => {
  const windows = ["error", "waiting"].map((status, i) => ({
    id: `w${i}`, session_id: `s${i}`, linked_issue_number: 7, agent_id: "codex", status,
  }));
  const launches = [{ window_id: "w0", failure: "Old failure", stage: "worktree" }];
  const history = [{ issue_number: 7, session_id: "s0", provider: "codex", started_at: at(1) }];
  const sources = {
    projectKey: "p", catalog: { appState: { tabs: [{ project_key: "p", workspace: { windows, launches } }] } },
    activity: { agents: [] }, roster: { members: [{ history }] }, inbox: {}, telemetry: {},
    standingOf: () => standingView({ state: "stuck", pause: "waits", next: "gwt", reason: "Usage limit reached." }),
  };
  const page = screen(taskOf(7, sources), { onRetry: () => assert.fail("no retry during a wait") });
  t.after(page.close);
  for (const state of ["launched", "agent_failed"]) {
    sources.inbox[7] = { state, issue: { state: "open" }, error_message: "Old failure" };
    const current = taskOf(7, sources);
    page.model.show(current);
    assert.deepEqual(current.earlier.map(session => session.id), ["s0"]);
    assert.deepEqual(page.text("[data-task-failure], [data-action=retry]"), []);
    page.model.actions.retry();
  }
  const reason = page.text("[data-reason]");
  page.model.show(taskOf(7, { ...sources, standingOf: () => standingView({ state: "needs_you", next: "person", reason: "Which file?" }) }));
  assert.deepEqual(page.text("[data-task-failure], [data-action=retry]"), []);
  page.model.actions.retry();
  assert.deepEqual(page.text("[data-reason]"), ["Which file?"]);
  assert.deepEqual(reason, ["Usage limit reached."]);
  const failed = taskOf(7, { ...sources, standingOf: () => standingView({ state: "error", reason: "Old failure" }) });
  assert.equal(failed.failure.reason, "Old failure");
});
