/* pm-conversation-home FR-035 — what is wrong with gwt as a whole is told in the
 * chat, once per cause, and marked on Home everywhere else. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createChatNotices, noticeMark } from "../chat-notices.js";
import { createProjectChat } from "../project-chat.js";
import { accountsWaiting } from "../project-execution-environments.js";

const START = Date.parse("2026-12-25T10:00:00Z");

function clock() {
  let at = START, next = 1;
  const timers = new Map();
  return {
    timers,
    options: { now: () => at, setTimeoutFn: (run, delay) => { timers.set(next, { run, due: at + delay }); return next++; }, clearTimeoutFn: id => timers.delete(id) },
    pass(ms) {
      const end = at + ms;
      for (;;) {
        const [id, timer] = [...timers].filter(([, { due }]) => due <= end).sort(([, a], [, b]) => a.due - b.due)[0] ?? [];
        if (!timer) break;
        timers.delete(id);
        at = timer.due;
        timer.run();
      }
      at = end;
    },
  };
}

test("a lost connection is one notice that changes in place and leaves one line when it is back", () => {
  const time = clock();
  const notices = createChatNotices(time.options);
  const { store } = notices;
  notices.setConnected(false);
  time.pass(1000);
  notices.setConnected(true);
  assert.deepEqual(store.read(), { live: [], past: [] }, "a quick reconnect shows nothing");
  notices.setConnected(false);
  time.pass(2000);
  notices.setConnected(false);
  assert.equal(store.read().live.length, 1);
  assert.match(store.read().live[0].title, /was lost/);
  assert.deepEqual(noticeMark(store.read().live), { tone: "wait", label: "Connection to gwt was lost" });
  time.pass(60_000);
  assert.equal(store.read().live.length, 1);
  assert.equal(store.read().live[0].tone, "error");
  assert.equal(store.read().live[0].steps.length, 2, "only a long outage says what the person can do");
  notices.setConnected(true);
  assert.deepEqual(store.read().live, []);
  assert.match(store.read().past[0].text, /Connected again/);
  assert.equal(noticeMark(store.read().live), null);
  assert.equal(time.timers.size, 0);
});

test("GitHub's limit is told once, and ends by itself at its time", () => {
  const time = clock();
  const { store, setGithubLimit } = createChatNotices(time.options);
  setGithubLimit(null);
  setGithubLimit({ until: "not a time" });
  assert.deepEqual(store.read().live, []);
  const until = new Date(START + 600_000).toISOString();
  setGithubLimit({ until, resources: ["graphql"] });
  const first = store.read();
  setGithubLimit({ until, resources: ["graphql", "core"] });
  assert.equal(store.read(), first, "the same limit draws nothing");
  assert.match(first.live[0].title, /request limit is reached\. New tasks start from /);
  time.pass(600_000);
  assert.deepEqual(store.read().live, []);
  assert.match(store.read().past[0].text, /limit is over/);
});

test("AC-054: a GitHub sign-in that ended is told once, with the way back, until it works again", () => {
  const { store, setGithubSignIn } = createChatNotices(clock().options);
  setGithubSignIn(undefined);
  assert.deepEqual(store.read().live, []);
  setGithubSignIn({ problem: "signed_out" });
  const first = store.read();
  setGithubSignIn({ problem: "signed_out" });
  assert.equal(store.read(), first, "the same problem draws nothing");
  assert.equal(first.live[0].action.label, "Sign in to GitHub");
  assert.deepEqual(noticeMark(first.live), { tone: "error", label: "gwt is signed out of GitHub" });
  setGithubSignIn({ problem: "permission_missing", missing: ["workflow"] });
  assert.equal(store.read().live.length, 1);
  assert.match(store.read().live[0].text, /lacks: workflow\./);
  assert.deepEqual(store.read().live[0].action, { id: "github-permission", label: "Add permission" });
  setGithubSignIn(null);
  assert.deepEqual(store.read().live, []);
  assert.match(store.read().past[0].text, /signed in to GitHub again/);
});

test("github-identity-separation AC-027: the App's install is offered in the project alone, and put away without a trace", () => {
  const { store, setAppGuide } = createChatNotices(clock().options);
  setAppGuide(null);
  setAppGuide({ done: "gwt-octo[bot]" });
  assert.deepEqual(store.read(), { live: [], past: [] }, "an App in use was never offered");
  setAppGuide({ repository: "octo/tool" });
  assert.match(store.read().live[0].title, /octo\/tool$/);
  assert.equal(noticeMark(store.read().live), null);
  setAppGuide(null);
  assert.deepEqual(store.read(), { live: [], past: [] });
  setAppGuide({ repository: "octo/tool" });
  setAppGuide({ done: "gwt-octo[bot]" });
  assert.match(store.read().past[0].text, /gwt writes here as gwt-octo\[bot\] now/);
});

test("github-identity-separation AC-028: why the App cannot write is told once, and a check says what came of it", () => {
  const { store, setAppStop, setAppCheck } = createChatNotices(clock().options);
  setAppStop(null);
  setAppCheck({ error: "" });
  assert.deepEqual(store.read(), { live: [], past: [] });
  const stop = { reason: "GitHub answered 503.", retry_at: START / 1000 + 60, projects: ["p"] };
  setAppStop(stop);
  const first = store.read();
  setAppStop({ ...stop });
  assert.equal(store.read(), first, "the same stop draws nothing");
  assert.match(first.live[0].text, /^GitHub answered 503\. .*It tries again by itself after /);
  assert.equal(noticeMark(first.live), null, "it is told in the projects that use the App");
  setAppCheck({ asking: true });
  assert.match(store.read().live[0].text, /^Asking GitHub…/);
  assert.equal(store.read().live[0].action, undefined);
  setAppCheck({ error: "GitHub answered 502." });
  assert.match(store.read().live[0].text, /^Asked GitHub again: GitHub answered 502\./);
  assert.equal(store.read().live[0].action.id, "github-app-retry");
  setAppCheck({ error: "" });
  assert.deepEqual(store.read().live, []);
  assert.match(store.read().past[0].text, /can write to GitHub again/);
  setAppStop({ ...stop });
  assert.deepEqual(store.read().live, [], "the page that lists the old stop once more says nothing");
  setAppStop(null);
  assert.equal(store.read().past.length, 1);
});

test("the chat holds the notice at its end, then the past one where it happened, and nothing to press", async () => {
  const { document, window } = parseHTML('<!doctype html><html><body><div id="chat"></div></body></html>');
  Object.assign(window, { location: new URL("http://localhost/p/aaaaaaaaaaaaaaaa"), setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {} });
  globalThis.document = document;
  globalThis.window = window;
  const time = clock();
  const notices = createChatNotices(time.options);
  const settle = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  const sent = [];
  const chat = createProjectChat({ document, window, projectKey: "aaaaaaaaaaaaaaaa", notices, send: message => { sent.push(message); return "sent"; } });
  chat.connected();
  chat.setHost("chat", document.getElementById("chat"));
  const message = (id, minute) => ({ id, role: "assistant", text: `Message ${id}`, timestamp: new Date(START + minute * 60_000).toISOString() });
  const deliver = async messages => {
    chat.receive({ kind: "home_conversation", request_id: sent.at(-1).request_id, pm: null, projects: [{ project_key: "aaaaaaaaaaaaaaaa", title: "Alpha",
      pm_available: true, waiting_count: 0, decisions: [], conversation: { availability: "ready", conversation_id: "one", messages } }] });
    await settle();
  };
  await deliver([message("before", -5)]);
  notices.setGithubLimit({ until: new Date(START + 3_600_000).toISOString() });
  await settle();
  assert.ok(!document.querySelector("[data-chat-notice]"), "GitHub's limit is told on Home");
  notices.setConnected(false);
  time.pass(2000);
  await settle();
  const log = document.querySelector('[role="log"]');
  assert.equal(log.lastElementChild.dataset.chatNotice, "connection");
  assert.equal(log.lastElementChild.querySelector("button"), null);
  // tools-and-accounts FR-033: the project's own accounts are told here too.
  notices.setAccounts({ reason: "unusable" });
  await settle();
  const opened = [];
  document.addEventListener("settings:open", event => opened.push(event.detail));
  document.querySelector('[data-chat-notice="accounts"] button').click();
  assert.deepEqual(opened, [{ target: "issues" }]);
  notices.setAccounts(null);
  time.pass(120_000);
  notices.setConnected(true);
  chat.connected();
  await deliver([message("before", -5), message("after", 9)]);
  const lines = [...log.children].map(node => node.textContent);
  const at = text => lines.findIndex(line => line.includes(text));
  assert.ok(at("Message before") < at("Connected again") && at("Connected again") < at("Message after"), lines.join(" | "));
  assert.equal(document.querySelector('[data-chat-notice="connection"]'), null);
});

// tools-and-accounts FR-033
test("a project whose chosen accounts cannot start anything says why, and offers to choose again", () => {
  const time = clock();
  const notices = createChatNotices(time.options);
  const live = () => notices.store.read().live;
  notices.setAccounts(null);
  assert.deepEqual(live(), []);
  notices.setAccounts({ reason: "limit", until: START + 3_600_000 });
  notices.setAccounts({ reason: "limit", until: START + 3_600_000 });
  assert.equal(live().length, 1);
  assert.match(live()[0].text, /does not switch to another account\. It goes on by itself when the first one has room again at \d/);
  assert.equal(live()[0].action.id, "choose-accounts");
  assert.equal(noticeMark(live()), null, "Home says nothing of one project");
  notices.setAccounts({ reason: "limit", until: null });
  assert.match(live()[0].text, /when one of them has room again\.$/);
  // provider-rate-limit-reset AC-016.
  notices.setAccounts({ reason: "limit", until: null, provider: "codex" });
  assert.match(live()[0].text, /Codex sometimes gives a free reset\. Ask the Project Manager/);
  notices.setAccounts({ reason: "limit", until: START + 3_600_000, provider: "codex" });
  assert.doesNotMatch(live()[0].text, /free reset/);
  notices.setAccounts({ reason: "limit", until: START + 2 * 86_400_000, provider: "codex" });
  assert.match(live()[0].text, /free reset/);
  notices.setAccounts({ reason: "unusable" });
  assert.equal(live().length, 1);
  assert.equal(live()[0].tone, "error");
  notices.setAccounts(null);
  assert.deepEqual(live(), []);
  assert.match(notices.store.read().past.at(-1).text, /can use again/);
});

test("the chosen accounts wait only when every one of them does", () => {
  const environment = id => ({ id, name: id, kind: "set", account_id: id, via_tool: id, via_tool_name: id, tool_installed: true });
  const account = (id, tool, sign_in = "signed_in") => ({ id, tool, tool_name: tool, name: id, sign_in });
  const view = (accounts, same = false) => ({
    accounts: [account("claude", "claude"), account("claude-2", "claude"), account("codex", "codex", "signed_out")],
    environments: [environment("claude"), environment("codex")],
    pm: { entries: [{ environment_id: "claude" }, { environment_id: "codex" }] }, project: { same, accounts },
  });
  const at = hours => new Date(Date.now() + hours * 3_600_000).toISOString();
  const row = (pool_account_id, used_percent, hours) => ({ provider: "claude_code", pool_account_id, state: { kind: "ok" },
    limit_reached: used_percent === 100, windows: [{ kind: "five_hour", used_percent, resets_at: at(hours) }] });
  const usage = (...accounts) => ({ providers: [{ provider: "claude_code", display_name: "Claude Code", default_account_id: "claude" }], accounts });
  const full = usage(row("claude", 100, 3), row("claude-2", 100, 1));
  const waiting = accountsWaiting(view(["claude", "claude-2", "codex"]), full);
  assert.equal(waiting.reason, "limit");
  assert.ok(Math.abs(waiting.until - Date.parse(at(1))) < 5000, "the first one that is back");
  assert.equal(waiting.provider, null, "Claude has no free reset");
  // The limit that was seen last is over, and the usage read since tells of the next.
  const over = { ...row("claude", 100, 2), last_limit: { observed_at: at(-6), resets_at: at(-1) } };
  assert.ok(Math.abs(accountsWaiting(view(["claude"]), usage(over)).until - Date.parse(at(2))) < 5000);
  assert.equal(accountsWaiting(view(["claude", "claude-2"], true), full), null);
  assert.equal(accountsWaiting(view(["claude", "claude-2"]), usage(row("claude", 100, 3), row("claude-2", 40, 1))), null);
  assert.deepEqual(accountsWaiting(view(["codex"]), full), { reason: "unusable" });
  assert.deepEqual(accountsWaiting(view([]), full), { reason: "unusable" });
  assert.equal(accountsWaiting(null, full), null);
});

// pm-conversation-home AC-039, AC-041.
test("the project's chat puts a PM right that does not answer, and says why a start was refused", async () => {
  const { document, window } = parseHTML('<!doctype html><html><body><div id="chat"></div></body></html>');
  Object.assign(window, { location: new URL("http://localhost/p/aaaaaaaaaaaaaaaa"), setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {} });
  globalThis.document = document;
  globalThis.window = window;
  const notices = createChatNotices(clock().options);
  const settle = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  const sent = [], pressed = [];
  let request = 0;
  const chat = createProjectChat({ document, window, projectKey: "aaaaaaaaaaaaaaaa", notices, send: message => { sent.push(message); return "sent"; },
    onPmAction: (id, notice) => pressed.push([id, notice.windowId]) });
  chat.connected();
  chat.setHost("chat", document.getElementById("chat"));
  const read = async extra => {
    request += 100;
    chat.receive({ kind: "home_conversation", request_id: request, pm: null, projects: [{ project_key: "aaaaaaaaaaaaaaaa", title: "Alpha",
      pm_available: true, waiting_count: 0, decisions: [], ...extra }] });
    await settle();
  };
  const notice = () => document.querySelector('[data-chat-notice="pm"]');
  const button = id => notice().querySelector(`[data-notice-action="${id}"]`);
  const actions = () => [...notice().querySelectorAll("button")].map(node => node.dataset.noticeAction);

  await read({ pm_hold: { why: "stopped", block: { kind: "launch_failed", reason: "claude was not found", required_operation: "Retry it.", restart_clears_it: true } } });
  assert.deepEqual(actions(), ["pm-start", "pm-settings"]);
  assert.doesNotMatch(notice().textContent, /Retry it/, "the button is the operation");
  button("pm-start").click();
  await settle();
  assert.equal(button("pm-start").disabled, true);
  chat.pmStartRefused("Restart request declined. The project is stopped.");
  await settle();
  assert.match(notice().textContent, /declined\. The project is stopped\./);
  assert.equal(button("pm-start").disabled, false);

  await read({ pm_hold: { why: "stopped", block: { kind: "registration_review", reason: "Not verified.", required_operation: "Repair the registration.", restart_clears_it: false } } });
  assert.deepEqual(actions(), ["pm-settings"], "a start would be refused again");
  assert.match(notice().textContent, /Repair the registration\./);

  await read({ pm_window_id: "tab-1::pm", pm_hold: { why: "asking" } });
  button("pm-terminal").click();
  assert.deepEqual(pressed, [["pm-start", null], ["pm-terminal", "tab-1::pm"]]);
  await read({ pm_hold: { why: "no_account", detail: "other tools only." } });
  assert.deepEqual(actions(), ["pm-accounts", "pm-settings"]);

  await read({ pm_hold: { why: "signed_out", tool: "Claude Code" } });
  assert.deepEqual(actions(), ["pm-accounts", "pm-terminal"]);
  assert.match(notice().textContent, /signed out of Claude Code/);

  await read({ pm_limit: { returns_at: null } });
  assert.match(notice().textContent, /It answers when the limit resets/);
  notices.setAccounts({ reason: "limit", until: null });
  await settle();
  assert.equal(notice(), null, "the chosen accounts say it already");
  assert.ok(document.querySelector('[data-chat-notice="accounts"]'));
  await read({});
  notices.setAccounts(null);
  await settle();
  assert.equal(notice(), null);
});

// pm-conversation-home AC-067.
test("Home says which projects do not run by themselves, and goes quiet when they do", () => {
  const { store, setAutomaticOff } = createChatNotices(clock().options);
  const live = () => store.read().live;
  setAutomaticOff([], 3);
  assert.deepEqual(live(), []);
  setAutomaticOff(["Alpha"], 3);
  assert.equal(live().length, 1);
  assert.equal(live()[0].title, "Run automatically is off in Alpha");
  assert.match(live()[0].text, /^No task starts there by itself/);
  assert.equal(noticeMark(live()), null, "the person chose it, so nothing is wrong");
  const before = store.read();
  setAutomaticOff(["Alpha"], 3);
  assert.equal(store.read(), before, "the same news draws nothing again");
  setAutomaticOff(["Alpha", "Beta"], 3);
  assert.equal(live()[0].title, "Run automatically is off in Alpha and Beta");
  setAutomaticOff(["Alpha", "Beta", "Gamma"], 4);
  assert.equal(live()[0].title, "Run automatically is off in 3 projects");
  assert.deepEqual(live()[0].steps, ["Alpha", "Beta", "Gamma"]);
  setAutomaticOff(["Alpha", "Beta", "Gamma"], 3);
  assert.equal(live()[0].title, "Run automatically is off in every project");
  assert.match(live()[0].text, /^No task starts by itself/);
  setAutomaticOff(["Alpha"], 1);
  assert.equal(live()[0].title, "Run automatically is off in Alpha", "the only project has a name");
  setAutomaticOff([], 1);
  assert.deepEqual(store.read(), { live: [], past: [] });
});
