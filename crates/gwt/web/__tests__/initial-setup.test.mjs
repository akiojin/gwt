// The first setup in two steps (specs/gui/first-run-setup.md FR-014 to FR-022).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import { mountHubApp } from "../hub-app.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const tools = [{ name: "Claude Code", tool: "claude", installed: true }];
const proposal = { created: false, pm: { name: "Mio" }, agents: [{ name: "Ren" }, { name: "Sora" }] };
const view = (crew = proposal, needs_setup = true) =>
  ({ kind: "first_run_setup", view: { tools, members: [], pm: null, needs_setup, name_max_chars: 40, crew } });
const ready = id => ({ id, state: "ready", account: "Example", email: "dev@example.com" });
const checks = (over = {}) => {
  const list = ["claude", "codex", "github", "git"].map(id => over[id] || ready(id));
  const ok = id => list.find(check => check.id === id).state === "ready";
  return { kind: "setup_checks", checks: list, can_continue: (ok("claude") || ok("codex")) && ok("github") && ok("git") };
};

function fixture({ first = view(), found = checks(), search = "" } = {}) {
  const { document, window } = parseHTML(indexHtml);
  const sockets = [];
  class FakeSocket {
    static OPEN = 1;
    constructor() { this.readyState = 0; this.handlers = {}; this.sent = []; sockets.push(this); }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    send(raw) { this.sent.push(JSON.parse(raw)); }
    deliver(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const win = Object.assign(window, {
    location: { href: `http://127.0.0.1:4545/${search}`, pathname: "/" },
    WebSocket: FakeSocket,
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
    requestAnimationFrame: callback => { callback(); return 1; }, cancelAnimationFrame() {},
  });
  mountHubApp({ window: win, document });
  const socket = sockets[0];
  socket.readyState = 1;
  socket.handlers.open();
  socket.deliver(first);
  if (found) socket.deliver(found);
  const setup = () => document.querySelector("[data-initial-setup]");
  const find = selector => setup().querySelector(selector);
  const sent = kind => socket.sent.filter(message => message.kind === kind);
  const type = (selector, value) => {
    const input = find(selector);
    input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  };
  // linkedom neither submits a form nor ticks a box on a click.
  const submit = selector => find(selector).closest("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  const tick = selector => { const box = find(selector); box.checked = true; box.click(); };
  return { document, socket, setup, find, sent, type, submit, tick, press: selector => find(selector).click(), hub: () => document.querySelector("[data-hub]").dataset.hubView };
}

test("AC-008: a ready machine goes from its checks to Home with what is proposed", () => {
  const { hub, setup, find, press, sent, socket, document } = fixture();
  assert.equal(hub(), "setup");
  assert.equal(document.querySelector("[data-setup]").parentElement.hidden, true, "the earlier setup is not shown");
  assert.equal(document.body.classList.contains("route-body--setup"), true);
  assert.equal(sent("get_setup_checks").length, 1);
  assert.equal(setup().querySelector("h2").textContent, "Everything is ready");
  press("[data-setup-next]");
  assert.equal(setup().dataset.setupStep, "2");
  assert.deepEqual([...setup().querySelectorAll("[data-setup-person] b")].map(name => name.textContent), ["Mio", "Ren", "Sora"]);
  assert.match(setup().textContent, /change files and run commands without asking/);
  assert.match(setup().textContent, /up to 2 things at a time/);
  assert.equal(sent("start_first_run_setup").length, 0, "nothing starts before Start");
  press("[data-setup-start]");
  assert.deepEqual(sent("start_first_run_setup"), [
    { kind: "start_first_run_setup", crew: { pm: { name: "Mio" }, agents: [{ name: "Ren" }, { name: "Sora" }] } },
  ]);
  assert.equal(sent("set_claude_account_usage_enabled").length, 0, "usage is read only after a yes");
  assert.equal(find("[data-setup-start]").disabled, true);
  socket.deliver(view({ ...proposal, created: true }, false));
  assert.equal(hub(), "home");
  assert.equal(document.body.classList.contains("route-body--setup"), false);
});

test("a machine without the two-step setup keeps the earlier one", () => {
  const plain = view();
  delete plain.view.crew;
  const old = fixture({ first: plain, found: null });
  assert.equal(old.setup().parentElement.hidden, true);
  assert.equal(old.document.querySelector("[data-setup]").parentElement.hidden, false);
  assert.equal(old.sent("get_setup_checks").length, 0);
});

test("AC-009: something missing and something that could not be checked read differently", () => {
  const { find, setup } = fixture({ found: checks({
    claude: { id: "claude", state: "missing", reason: "not_installed", install_command: "npm install -g example" },
    codex: { id: "codex", state: "missing", reason: "not_signed_in" },
    github: { id: "github", state: "unknown", reason: "offline" },
  }) });
  assert.match(find('[data-setup-check="claude"]').textContent, /Not installed/);
  assert.match(find('[data-setup-check="codex"]').textContent, /Sign in/);
  assert.match(find('[data-setup-check="github"]').textContent, /Could not check: this computer is offline/);
  assert.equal(find('[data-setup-check="github"]').dataset.state, "unknown");
  assert.equal(find("[data-setup-next]").disabled, true);
  assert.match(setup().querySelector("[data-setup-reason]").textContent, /one tool and GitHub are ready/);
  assert.ok(find("[data-setup-check-again]"));
});

test("a failed install says why and how to do it by hand, then checks again", () => {
  const missing = { id: "claude", state: "missing", reason: "not_installed", install_command: "npm install -g example" };
  const { find, press, sent, socket } = fixture({ found: checks({ claude: missing }) });
  assert.equal(find('[data-setup-check="claude"] code'), null);
  press('[data-setup-check="claude"] [data-setup-action="install"]');
  assert.deepEqual(sent("maintain_supported_agent"), [{ kind: "maintain_supported_agent", agent_id: "claude", action: "install" }]);
  assert.equal(find('[data-setup-check="claude"]').dataset.state, "busy");
  socket.deliver({ kind: "supported_agent_maintenance", agent_id: "claude", pending: false, success: false, message: "npm was not found." });
  assert.equal(sent("get_setup_checks").length, 2);
  const row = find('[data-setup-check="claude"]');
  assert.match(row.textContent, /npm was not found\./);
  assert.equal(row.querySelector("code").textContent, "npm install -g example");
  assert.match(row.textContent, /Try again/);
});

// spec-coverage G108: an install that cannot work is not offered.
test("a tool that needs Node.js says so while Node.js is missing", () => {
  const codex = command => ({ id: "codex", state: "missing", reason: "not_installed", needs_first: "node", ...(command && { install_command: command }) });
  const known = fixture({ found: checks({ codex: codex("brew install node") }) });
  const row = known.find('[data-setup-check="codex"]');
  assert.match(row.textContent, /needs Node\.js, which is missing too/);
  assert.equal(row.querySelector('[data-setup-action="install"]'), null);
  assert.equal(row.querySelector("code").textContent, "brew install node");
  const other = fixture({ found: checks({ codex: codex() }) });
  assert.match(other.find('[data-setup-check="codex"]').textContent, /as nodejs\.org describes/);
});

test("signing in opens its own terminal and leaving it closes it", () => {
  const { find, press, sent, socket } = fixture({ found: checks({ codex: { id: "codex", state: "missing", reason: "not_signed_in" }, github: { id: "github", state: "missing", reason: "permission_needed", account: "octo", missing: ["workflow"] } }) });
  press('[data-setup-check="codex"] [data-setup-action="signIn"]');
  assert.deepEqual(sent("start_tool_sign_in"), [{ kind: "start_tool_sign_in", tool: "codex" }]);
  socket.deliver({ kind: "pool_account_login_started", login_id: "l1", account_id: "codex" });
  assert.ok(find('[data-setup-check="codex"] [data-setup-terminal]'));
  press('[data-setup-check="codex"] [data-setup-action="cancelSignIn"]');
  assert.deepEqual(sent("close_pool_account_login"), [{ kind: "close_pool_account_login", login_id: "l1" }]);
  assert.equal(find("[data-setup-terminal]"), null);

  press('[data-setup-check="github"] [data-setup-action="addPermission"]');
  assert.deepEqual(sent("start_github_sign_in"), [{ kind: "start_github_sign_in", add_permission: true }]);
  socket.deliver({ kind: "pool_account_login_started", login_id: "l2", account_id: "github" });
  socket.deliver({ kind: "pool_account_login_finished", login_id: "l2" });
  assert.equal(sent("get_setup_checks").length, 2);
});

test("Git's name and email are saved from here", () => {
  const { find, type, submit, sent } = fixture({ found: checks({ git: { id: "git", state: "missing", reason: "identity_needed" } }) });
  assert.equal(find("[data-git-save]").disabled, true);
  type("[data-git-name]", "Example");
  type("[data-git-email]", "dev@example.com");
  assert.equal(find("[data-git-save]").disabled, false);
  submit("[data-git-save]");
  assert.deepEqual(sent("save_git_identity"), [{ kind: "save_git_identity", name: "Example", email: "dev@example.com" }]);
});

test("AC-011: agents can be added, changed and removed down to one", () => {
  const { setup, find, press, submit, type, sent } = fixture();
  press("[data-setup-next]");
  const edit = at => setup().querySelectorAll("[data-setup-person] button")[at].click();
  edit(1);
  assert.equal(find("[data-agent-save]").disabled, false);
  type("[data-agent-name]", "mio");
  assert.match(find("[data-agent-reason]").textContent, /already used/);
  type("[data-agent-name]", "Kai");
  type("[data-agent-personality]", "Short answers.");
  setup().querySelectorAll('[data-agent-editor] [role="radio"]')[3].click();
  submit("[data-agent-save]");
  assert.equal(find("[data-agent-editor]"), null);
  edit(2);
  press("[data-agent-remove]");
  assert.match(setup().textContent, /Works on one thing at a time/);
  assert.match(setup().textContent, /separate session just to check/);
  edit(1);
  assert.equal(find("[data-agent-remove]").disabled, true);
  press("[data-agent-cancel]");
  press("[data-setup-start]");
  assert.deepEqual(sent("start_first_run_setup")[0].crew, {
    pm: { name: "Mio" },
    agents: [{ name: "Kai", avatar: { kind: "default", color: 3 }, personality: "Short answers." }],
  });
});

test("a refused start says why and keeps what was written", () => {
  const { find, press, socket, setup, hub } = fixture();
  press("[data-setup-next]");
  press("[data-setup-start]");
  socket.deliver({ kind: "first_run_setup_error", message: "Could not start: the disk is full." });
  assert.match(find("[data-setup-error]").textContent, /disk is full/);
  assert.equal(find("[data-setup-start]").disabled, false);
  assert.equal(setup().dataset.setupStep, "2");
  assert.equal(hub(), "setup");
});

test("Claude's usage is read only when the person allows it", () => {
  const { tick, press, sent } = fixture();
  press("[data-setup-next]");
  tick("[data-setup-read-usage]");
  press("[data-setup-start]");
  assert.deepEqual(sent("set_claude_account_usage_enabled"), [{ kind: "set_claude_account_usage_enabled", enabled: true }]);
});
