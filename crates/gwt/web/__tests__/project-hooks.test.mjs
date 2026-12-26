import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createProjectHooks } from "../project-hooks.js";

function fixture({ answer = true, root = "/project" } = {}) {
  const { document, window } = parseHTML("<main></main>");
  globalThis.window = window;
  globalThis.document = document;
  Object.defineProperty(window.HTMLSelectElement.prototype, "value", { configurable: true, writable: true, value: "" });
  const sent = [];
  const asked = [];
  let online = true;
  const hooks = createProjectHooks({
    send: message => { if (!online) return "unavailable"; sent.push(message); return "sent"; },
    projectRoot: () => root, confirm: question => { asked.push(question); return answer; },
  });
  const reply = (report, error = null, over = {}) => hooks.receive({
    kind: "hook_doctor", project_root: "/project", request_id: sent.at(-1).request_id, report, error, ...over,
  });
  const container = document.querySelector("main");
  return { hooks, sent, asked, reply, container, window, offline: () => { online = false; }, online: () => { online = true; } };
}

const configs = (...rows) => ({ configuration_audit: { configs: rows } });
const scripts = (hooks, over = {}) => ({ user_hooks: { hooks, error: null, change_error: null, ...over } });

test("looking repairs gwt's own part, and only what it could not repair is said, on its tool", () => {
  const { hooks, sent, reply } = fixture();
  hooks.check();
  hooks.check();
  assert.deepEqual(sent, [{ kind: "get_hook_doctor", repair: true, request_id: 1 }], "one look at a time");
  reply({ ...configs({ provider: "claude", path: "/project/.claude/settings.local.json", state: "present" }), ...scripts([]) });
  assert.deepEqual(hooks.store.read().problems, {});

  hooks.check();
  reply({
    ...configs(
      { provider: "claude", path: "/project/.claude/settings.local.json", state: "invalid_json", error: "expected value" },
      { provider: "codex", path: "/project/.codex/hooks.json", state: "present" },
    ),
    repair_error: { tool: "claude", message: "failed to regenerate Claude hook settings: expected value" },
  });
  const { problems } = hooks.store.read();
  assert.deepEqual(Object.keys(problems), ["claude"]);
  assert.match(problems.claude, /cannot follow this tool in this project\. \/project\/\.claude\/settings\.local\.json is not valid JSON: expected value\./);

  hooks.check();
  reply({ ...configs({ provider: "codex", path: "x", state: "present" }), repair_error: { tool: "codex", message: "Permission denied" } });
  assert.match(hooks.store.read().problems.codex, /Permission denied\. Correct that, then open Tools again\./);
  hooks.check();
  reply({ ...configs(), repair_error: { tool: null, message: "No space left" } });
  assert.deepEqual(Object.keys(hooks.store.read().problems), ["claude", "codex"], "a failure about no one tool shows on both");
  hooks.check();
  reply(configs({ provider: "claude", path: "x", state: "missing", error: "not found" }));
  assert.deepEqual(hooks.store.read().problems, {}, "a tool that never ran here has no file yet");
});

test("hooks gwt does not touch are no problem, and are told apart with their place", () => {
  const { hooks, reply } = fixture();
  hooks.check();
  reply({
    ...configs(
      { provider: "claude", path: "/project/.claude/settings.local.json", state: "present", unverified_hooks: [{ event: "Stop", group: 1, handler: 0, reason: "x" }] },
      { provider: "codex", path: "/project/.codex/hooks.json", state: "present", unverified_hooks: [] },
    ),
    codex_hook_audit: { trust: { disabled_gwt_hooks: ["C:\\project\\.codex\\hooks.json:pre_tool_use:0:2"] } },
  });
  const { problems, left } = hooks.store.read();
  assert.deepEqual(problems, {});
  assert.deepEqual(left, {
    claude: { unverified: [{ path: "/project/.claude/settings.local.json", event: "Stop", group: 2, hook: 1 }], disabled: [] },
    codex: { unverified: [], disabled: [{ path: "C:\\project\\.codex\\hooks.json", event: "pre_tool_use", group: 1, hook: 3 }] },
  });
  hooks.check();
  reply({ ...configs({ provider: "claude", path: "x", state: "present", unverified_hooks: [] }), codex_hook_audit: null });
  assert.deepEqual(hooks.store.read().left, {}, "gone once it was put right");
});

test("answers of another project or an earlier look are ignored, and no project means no look", () => {
  const { hooks, sent, reply } = fixture();
  hooks.check();
  const failed = { repair_error: { tool: "codex", message: "x" } };
  reply(failed, null, { project_root: "/other" });
  reply(failed, null, { request_id: 99 });
  assert.equal(hooks.store.read().pending, 1);
  assert.deepEqual(hooks.store.read().problems, {});
  reply(null, "The audit could not start.");
  assert.equal(hooks.store.read().error, "The audit could not start.");
  assert.equal(sent.length, 1);
  const none = fixture({ root: null });
  none.hooks.check();
  assert.deepEqual(none.sent, []);
});

test("a script is added, refused with its reason, and removed after one question", async () => {
  const { hooks, sent, asked, reply, container, window } = fixture();
  hooks.mount(container);
  assert.match(container.textContent, /Loading…/);
  hooks.check();
  reply(scripts([{ timing: "session_start", script: "/gone/setup.sh", state: "missing" }]));
  const rows = () => [...container.querySelectorAll('[data-role="user-hook"]')];
  assert.match(rows()[0].textContent, /setup\.sh.*When a session starts.*The file is not there\. gwt does not start it\./);

  const field = container.querySelector('[data-role="user-hook-script"]');
  const type = value => { field.value = value; field.dispatchEvent(new window.Event("input", { bubbles: true })); };
  const submit = () => container.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  submit();
  assert.equal(sent.length, 1, "nothing is added without a script");
  type("missing.sh");
  submit();
  assert.deepEqual(sent.at(-1), { kind: "update_user_hooks", change: { action: "register", timing: "session_start", script: "missing.sh" }, request_id: 2 });
  reply(scripts([], { change_error: "No file exists at /project/missing.sh." }));
  assert.equal(container.querySelector('[role="alert"]').textContent, "No file exists at /project/missing.sh.");
  submit();
  assert.equal(sent.at(-1).change.script, "missing.sh", "what was typed stays after a refusal");
  reply(scripts([{ timing: "session_start", script: "/project/missing.sh", state: "ready" }]));
  assert.equal(container.querySelector('[role="alert"]'), null);
  submit();
  assert.equal(sent.at(-1).request_id, 3, "an added script leaves the field empty");

  // One that is turned off stays on the list.
  rows()[0].querySelector('[data-action="switch-user-hook"]').click();
  assert.deepEqual(sent.at(-1).change, { action: "switch", timing: "session_start", script: "/project/missing.sh", on: false });
  reply(scripts([{ timing: "session_start", script: "/project/missing.sh", on: false, state: "ready" }]));
  assert.equal(rows()[0].querySelector('[data-action="switch-user-hook"]').checked, false);

  rows()[0].querySelector("button").click();
  await new Promise(setImmediate);
  assert.match(asked[0], /The file stays\./);
  assert.deepEqual(sent.at(-1).change, { action: "remove", timing: "session_start", script: "/project/missing.sh" });
  reply(scripts([]));
  assert.match(container.textContent, /None yet\./);
});

test("a refused question removes nothing, and a change is never sent twice", async () => {
  const { hooks, sent, reply, container, offline, online } = fixture({ answer: false });
  hooks.mount(container);
  hooks.check();
  reply(scripts([{ timing: "stop", script: "/project/a.sh", state: "ready" }]));
  container.querySelector('[data-action="remove-user-hook"]').click();
  await new Promise(setImmediate);
  assert.equal(sent.length, 1);

  const again = fixture();
  again.hooks.mount(again.container);
  again.hooks.connected();
  assert.deepEqual(again.sent, [], "a page that never looked does not look when it connects");
  again.hooks.check();
  again.reply(scripts([{ timing: "stop", script: "/project/a.sh", state: "ready" }]));
  again.container.querySelector('[data-action="remove-user-hook"]').click();
  await new Promise(setImmediate);
  again.hooks.connected();
  assert.deepEqual(again.sent.map(message => message.kind), ["get_hook_doctor", "update_user_hooks", "get_hook_doctor"]);
  assert.match(again.container.querySelector('[role="alert"]').textContent, /may not have been made/);
  again.reply(scripts([]));
  assert.match(again.container.querySelector('[role="alert"]').textContent, /may not have been made/, "it stands beside the list that was read again");
  again.hooks.check();
  again.reply(scripts([]));
  assert.equal(again.container.querySelector('[role="alert"]'), null, "it goes with the next look");
  again.offline();
  again.hooks.check();
  assert.equal(again.hooks.store.read().pending, 0, "a lost connection leaves nothing waiting");
  again.online();
  offline(); online();
});
