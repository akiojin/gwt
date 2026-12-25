// The first setup in two steps (first-run-setup FR-014 to FR-022).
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
  // linkedom does not submit a form on a click.
  const submit = selector => find(selector).closest("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  return { document, socket, setup, find, sent, type, submit, press: selector => find(selector).click(), hub: () => document.querySelector("[data-hub]").dataset.hubView };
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
  assert.match(find('[data-setup-check="claude"]').textContent, /install/i);
  assert.match(find('[data-setup-check="codex"]').textContent, /Sign in/);
  assert.match(find('[data-setup-check="github"]').textContent, /Could not check: this computer is offline/);
  assert.equal(find('[data-setup-check="github"]').dataset.state, "unknown");
  assert.equal(find("[data-setup-next]").disabled, true);
  assert.match(setup().querySelector("[data-setup-reason]").textContent, /one tool that can do the work and GitHub are ready/);
  assert.ok(find("[data-setup-check-again]"));
});

const installable = (over = {}) => ({
  name: "Claude Code", sign_in: "terminal", runs_work: true,
  install: { command: "npm install -g example", source: "npm", may_edit_shell_startup: true, ...over },
});

// tools-and-accounts FR-012: nothing is installed before the person has seen
// the command, where it comes from, and what else changes.
test("installing shows what it does first, and starts only on the second press", () => {
  const missing = { id: "hermes", state: "missing", reason: "not_installed", tool: { ...installable({ source: "hermesagent.com", also_installs: "Python and Node.js" }), name: "Hermes Agent" } };
  const { find, press, sent } = fixture({ found: checks({ codex: missing }) });
  const row = () => find('[data-setup-check="hermes"]');
  assert.match(row().textContent, /^Hermes Agent/, "a tool brings its own name");
  press('[data-setup-check="hermes"] [data-setup-action="plan"]');
  assert.equal(sent("maintain_supported_agent").length, 0);
  assert.equal(row().querySelector("code").textContent, "npm install -g example");
  assert.match(row().textContent, /from hermesagent\.com.*also installs Python and Node\.js.*startup file/);
  press('[data-setup-check="hermes"] [data-setup-action="cancelInstall"]');
  assert.equal(row().querySelector("code"), null);
  press('[data-setup-check="hermes"] [data-setup-action="plan"]');
  press('[data-setup-check="hermes"] [data-setup-action="install"]');
  assert.deepEqual(sent("maintain_supported_agent"), [{ kind: "maintain_supported_agent", agent_id: "hermes", action: "install" }]);
});

test("a tool gwt cannot install or ask about says so", () => {
  const { find, press, sent } = fixture({ found: { ...checks(), checks: [...checks().checks,
    { id: "zcode", state: "missing", reason: "not_installed", tool: { name: "ZCode", sign_in: "elsewhere", runs_work: false, install_page: "https://example.test/install" } },
    { id: "qwen", state: "unknown", reason: "no_answer", tool: { name: "Qwen Code", sign_in: "in_tool", runs_work: false } },
  ] } });
  const zcode = find('[data-setup-check="zcode"]');
  assert.equal(zcode.querySelector("code"), null);
  press('[data-setup-check="zcode"] [data-setup-action="plan"]');
  assert.equal(zcode.querySelector('[data-setup-action="install"]'), null);
  assert.equal(zcode.querySelector("code").textContent, "https://example.test/install");
  assert.match(find('[data-setup-check="qwen"]').textContent, /no way to tell gwt/);
  press('[data-setup-check="qwen"] [data-setup-action="signIn"]');
  assert.deepEqual(sent("start_tool_sign_in"), [{ kind: "start_tool_sign_in", tool: "qwen" }]);
});

test("a failed install says why and how to do it by hand, then checks again", () => {
  const missing = { id: "claude", state: "missing", reason: "not_installed", install_command: "npm install -g example", tool: installable() };
  const { find, press, sent, socket } = fixture({ found: checks({ claude: missing }) });
  assert.equal(find('[data-setup-check="claude"] code'), null);
  press('[data-setup-check="claude"] [data-setup-action="plan"]');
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
  known.press('[data-setup-check="codex"] [data-setup-action="plan"]');
  assert.match(row.textContent, /needs Node\.js, which is not installed/);
  assert.equal(row.querySelector('[data-setup-action="install"]'), null);
  assert.equal(row.querySelector("code").textContent, "brew install node");
  const other = fixture({ found: checks({ codex: codex() }) });
  other.press('[data-setup-check="codex"] [data-setup-action="plan"]');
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

// Decided 2026-12-25: the switch is in the details of the Claude account only.
test("reading Claude's usage is neither offered nor turned on here", () => {
  const { setup, press, sent } = fixture();
  press("[data-setup-next]");
  assert.equal(setup().querySelector("[data-setup-read-usage]"), null);
  press("[data-setup-start]");
  assert.equal(sent("set_claude_account_usage_enabled").length, 0);
});

test("a tool that is not installed is its name and one button", () => {
  const { find, setup } = fixture({ found: checks({
    claude: { id: "claude", state: "missing", reason: "not_installed", tool: installable() },
    codex: { ...ready("codex"), tool: { name: "Codex", sign_in: "terminal", runs_work: true, accounts: ["a@example.com", "b@example.com"], add_account: "new" } },
  }) });
  const rows = [...setup().querySelectorAll("[data-setup-check]")].map(row => row.dataset.setupCheck);
  assert.deepEqual(rows, ["claude", "codex", "github", "git"], "installed or not, in one order");
  assert.equal(find('[data-setup-check="claude"]').textContent, "Claude CodeInstall");
  assert.match(find('[data-setup-check="codex"]').textContent, /a@example\.com, b@example\.com.*Add account/);
});

test("an account is added under its tool, and one left half way is finished first", () => {
  const codex = add_account => checks({ codex: { ...ready("codex"), tool: { name: "Codex", sign_in: "terminal", runs_work: true, accounts: ["a@example.com"], add_account } } });
  const { find, press, sent, socket } = fixture({ found: codex("new") });
  const add = '[data-setup-check="codex"] [data-setup-action="addAccount"]';
  press(add);
  assert.deepEqual(sent("add_pool_account"), [{ kind: "add_pool_account", tool: "codex" }]);
  socket.deliver({ kind: "pool_account_login_started", login_id: "l1", account_id: "codex-2" });
  assert.ok(find('[data-setup-check="codex"] [data-setup-terminal]'));
  press('[data-setup-check="codex"] [data-setup-action="cancelSignIn"]');
  assert.deepEqual(sent("close_pool_account_login"), [{ kind: "close_pool_account_login", login_id: "l1" }]);

  socket.deliver(codex({ unfinished: "codex-2" }));
  press(add);
  assert.deepEqual(sent("sign_in_pool_account"), [{ kind: "sign_in_pool_account", account_id: "codex-2" }]);
  socket.deliver({ kind: "execution_environment_error", message: "Could not open the sign-in terminal." });
  assert.match(find('[data-setup-check="codex"]').textContent, /Could not open the sign-in terminal/);
});

test("a person with only an API key adds it here, and one line says it costs money", () => {
  const claude = (tool, rest = { state: "missing", reason: "not_signed_in" }) => checks({
    claude: { id: "claude", ...rest, tool: { name: "Claude Code", sign_in: "terminal", runs_work: true, ...tool } },
  });
  const { find, press, sent, socket, document } = fixture({ found: claude({ api_key: { service: "Anthropic" } }) });
  const row = '[data-setup-check="claude"]';
  press(`${row} [data-setup-action="apiKey"]`);
  assert.match(find(row).textContent, /Anthropic bills you for what gwt uses with this key/);
  assert.equal(find(`${row} [data-setup-key]`).getAttribute("type"), "password");

  const submit = () => {
    const form = find(`${row} form`);
    // linkedom has no named form controls.
    Object.defineProperty(form, "elements", { configurable: true, value: { key: { value: " sk-fixture " } } });
    form.dispatchEvent(new document.defaultView.Event("submit", { bubbles: true, cancelable: true }));
  };
  submit();
  const saved = { kind: "save_api_key_account", tool: "claude", key: "sk-fixture" };
  assert.deepEqual(sent("save_api_key_account"), [saved]);
  assert.equal(find(`${row} [data-setup-key-save]`).disabled, true);
  submit();
  assert.equal(sent("save_api_key_account").length, 1, "one press, one request");
  socket.deliver({ kind: "execution_environment_error", message: "The server refused this API key." });
  assert.match(find(`${row} [role="alert"]`).textContent, /refused this API key/);
  assert.ok(find(`${row} [data-setup-key]`), "the field stays for another try");

  submit();
  const asked = sent("get_setup_checks").length;
  socket.deliver({ kind: "execution_environments" });
  assert.equal(sent("get_setup_checks").length, asked + 1);
  socket.deliver(claude({ accounts: ["Anthropic …ture"], api_key: { service: "Anthropic" } }, { state: "ready" }));
  assert.match(find(row).textContent, /Anthropic …ture/);
  assert.equal(find(`${row} [data-setup-key]`), null);
  assert.equal(find("[data-setup-next]").disabled, false);
});

test("a computer that cannot keep a key says so instead of asking for one", () => {
  const { find, press } = fixture({ found: checks({
    codex: { id: "codex", state: "missing", reason: "not_signed_in", tool: { name: "Codex", sign_in: "terminal", runs_work: true, api_key: { service: "OpenAI", refusal: "This computer has no credential store that gwt can use." } } },
  }) });
  press('[data-setup-check="codex"] [data-setup-action="apiKey"]');
  assert.match(find('[data-setup-check="codex"]').textContent, /no credential store/);
  assert.equal(find('[data-setup-check="codex"] [data-setup-key]'), null);
  press('[data-setup-check="codex"] [data-setup-action="cancelKey"]');
  assert.ok(find('[data-setup-check="codex"] [data-setup-action="signIn"]'));
});
