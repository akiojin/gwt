// The first setup on one screen (first-run-setup FR-036 to FR-043).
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

const mine = (status, over = {}) => ({ kind: "github_apps", view: {
  repository: "", identity: { kind: "login" }, others: [], leftovers: [],
  mine: { account: "octo", repository: "", status, missing_permissions: [], installed_on: [], used_by: [], ...over },
} });
const appReady = mine("created", { name: "gwt-octo", bot_login: "gwt-octo[bot]", record_id: "a1" });

function fixture({ first = view(), found = checks(), search = "", app = appReady } = {}) {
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
    location: { href: `http://127.0.0.1:4545/${search}`, hostname: "127.0.0.1", pathname: "/" },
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
  if (found && app) socket.deliver(app);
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

test("AC-022: a ready machine goes to Home with one press, with what is proposed", () => {
  const { hub, setup, find, press, sent, socket, document } = fixture();
  assert.equal(hub(), "setup");
  assert.equal(document.querySelector("[data-setup]").parentElement.hidden, true, "the earlier setup is not shown");
  assert.equal(document.body.classList.contains("route-body--setup"), true);
  assert.equal(sent("get_setup_checks").length, 1);
  assert.doesNotMatch(setup().textContent, /Mio|Ren|Sora|Next|Back/, "nobody has to be named, and there are no steps");
  assert.equal(find("[data-setup-reason]"), null);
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

test("the setup names the computer it is for", () => {
  const { socket, setup, find } = fixture();
  assert.equal(find("[data-setup-computer]"), null);
  socket.deliver({ kind: "hub_state", hub: { device_name: "Studio Mac", projects: [], recent_projects: [] } });
  assert.equal(setup().querySelector("[data-setup-computer]").textContent, "Studio Mac");
});

test("AC-027: what every machine needs comes first and in order, then the tools", () => {
  const { find, setup } = fixture({ found: checks({
    git: { id: "git", state: "missing", reason: "identity_needed" },
    github: { id: "github", state: "missing", reason: "not_signed_in" },
  }) });
  const ids = part => [...find(`[data-setup-part="${part}"]`).querySelectorAll("[data-setup-check]")].map(row => row.dataset.setupCheck);
  assert.deepEqual([...setup().querySelectorAll("[data-setup-part]")].map(part => part.dataset.setupPart), ["required", "folder", "tools"]);
  assert.deepEqual(ids("required"), ["git", "github", "github-app"]);
  assert.deepEqual(ids("tools"), ["claude", "codex"]);
  assert.equal(find('[data-setup-check="github"] [data-setup-action="signIn"]').disabled, true, "Git comes first");
  assert.equal(find("[data-setup-reason]").textContent, "2 left: Git and GitHub.");
  assert.equal(find("[data-setup-start]").disabled, true);
});

// setup-prerequisites-discoverability FR-001 and AC-003: only the search needs
// Python, so it has a place of its own and holds nothing back.
test("a missing Python is named with how to get it, and gwt starts without it", () => {
  const all = checks();
  const python = { id: "python", state: "missing", reason: "not_installed", versions: "Python 3.10 to 3.14", install_command: "brew install python@3.13",
    found: ["/usr/bin/python3 is Python 3.9.6"] };
  const { find, setup, socket } = fixture({ found: { ...all, checks: [...all.checks, python] } });
  const row = find('[data-setup-part="optional"] [data-setup-check="python"]');
  assert.match(row.textContent, /Needs Python 3\.10 to 3\.14\. Found, but not usable: \/usr\/bin\/python3 is Python 3\.9\.6\./);
  assert.equal(row.querySelector("code").textContent, "brew install python@3.13");
  assert.equal(row.querySelector("[data-setup-action]"), null, "gwt does not install it");
  assert.equal(find('[data-setup-part="tools"] [data-setup-check="python"]'), null);
  assert.equal(find("[data-setup-start]").disabled, false);
  assert.equal(find("[data-setup-reason]"), null);
  assert.ok(find("[data-setup-check-again]"));
  socket.deliver({ ...all, checks: [...all.checks, { ...python, install_command: undefined, found: [] }] });
  assert.match(setup().textContent, /Install one of them from python\.org or with your system's package manager/);
  assert.equal(find('[data-setup-check="python"] code'), null);
  socket.deliver(all);
  assert.equal(find('[data-setup-check="python"]'), null, "nothing stands there once it is found");
});

// github-identity-separation FR-051: the App is looked for once GitHub knows
// who the person is, and nothing starts before this computer can use it.
test("AC-028: gwt's GitHub App is the third thing every machine needs", () => {
  const found = checks();
  const { document, find, press, sent, socket } = fixture({ found: { ...found, can_continue: false }, app: mine("not_created") });
  const row = () => find('[data-setup-check="github-app"]');
  assert.equal(row().querySelector(".gwt-initial__mark").textContent, "3");
  assert.deepEqual(sent("github_apps").map(message => [message.action.kind, Boolean(message.person)]), [["read", false], ["find", true]]);
  assert.equal(find("[data-setup-reason]").textContent, "1 left: gwt's GitHub App.");
  socket.deliver(mine("not_created"));
  assert.match(row().textContent, /Create/);
  press("[data-github-app-start]");
  assert.ok(document.querySelector("[data-github-app-sheet=not_created]"), "its dialog is on the page");
  document.querySelector("[data-github-app-close]").click();
  assert.equal(find("[data-setup-start]").disabled, true);
  assert.equal(sent("get_setup_checks").length, 1);

  socket.deliver(appReady);
  assert.equal(row().dataset.state, "ready");
  assert.equal(sent("get_setup_checks").length, 2, "only the backend says that everything is there");
  assert.equal(find("[data-setup-start]").disabled, true);
  socket.deliver(found);
  assert.equal(find("[data-setup-start]").disabled, false);
});

// github-identity-separation FR-051: on Linux gwt has nowhere to keep the key.
test("AC-033: where no App can be used, the setup starts without it", () => {
  const none = mine("not_created");
  none.view.unavailable = "This computer has no credential store.";
  const { find } = fixture({ app: none });
  const row = find('[data-setup-check="github-app"]');
  assert.equal(row.dataset.state, "skipped");
  assert.equal(row.querySelector(".gwt-initial__mark").textContent, "–");
  assert.match(row.textContent, /gwt writes with your own login/);
  assert.equal(find("[data-setup-start]").disabled, false);
});

test("AC-025: what Start allows is said whether or not it can be pressed", () => {
  for (const over of [{}, { github: { id: "github", state: "missing", reason: "not_signed_in" } }]) {
    const { find } = fixture({ found: checks(over) });
    assert.match(find("[data-setup-about]").textContent, /change files and run commands without asking/);
  }
});

test("a machine without this setup keeps the earlier one", () => {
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
  assert.match(find('[data-setup-check="codex"]').textContent, /Add account/);
  assert.match(find('[data-setup-check="github"]').textContent, /Could not check: this computer is offline/);
  assert.equal(find('[data-setup-check="github"]').dataset.state, "unknown");
  assert.equal(find("[data-setup-start]").disabled, true);
  assert.match(setup().querySelector("[data-setup-reason]").textContent, /^2 left: GitHub and a tool with an account\.$/);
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

test("a refused start says why and can be pressed again", () => {
  const { find, press, socket, hub } = fixture();
  press("[data-setup-start]");
  socket.deliver({ kind: "first_run_setup_error", message: "Could not start: the disk is full." });
  assert.match(find("[data-setup-error]").textContent, /disk is full/);
  assert.equal(find("[data-setup-start]").disabled, false);
  assert.equal(hub(), "setup");
});

// Decided 2026-12-25: the switch is in the details of the Claude account only.
test("reading Claude's usage is neither offered nor turned on here", () => {
  const { setup, press, sent } = fixture();
  assert.equal(setup().querySelector("[data-setup-read-usage]"), null);
  press("[data-setup-start]");
  assert.equal(sent("set_claude_account_usage_enabled").length, 0);
});

test("a tool that is not installed is its name and one button", () => {
  const { find, setup, press } = fixture({ found: checks({
    claude: { id: "claude", state: "missing", reason: "not_installed", tool: installable() },
    codex: { ...ready("codex"), tool: { name: "Codex", sign_in: "terminal", runs_work: true, accounts: ["a@example.com", "b@example.com"], add_account: "new" } },
  }) });
  const rows = [...setup().querySelectorAll("[data-setup-check]")].map(row => row.dataset.setupCheck);
  assert.deepEqual(rows, ["git", "github", "github-app", "claude", "codex"], "installed or not, in one order");
  assert.equal(find('[data-setup-check="claude"]').textContent, "Claude CodeInstall");
  const codex = find('[data-setup-check="codex"]');
  assert.equal(codex.textContent, "Codex2 accountsAdd account");
  press('[data-setup-check="codex"] [data-setup-action="accounts"]');
  assert.deepEqual([...codex.querySelectorAll(".gwt-initial__accounts li")].map(name => name.textContent), ["a@example.com", "b@example.com"]);
  press('[data-setup-check="codex"] [data-setup-action="accounts"]');
  assert.equal(codex.querySelector(".gwt-initial__accounts"), null);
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
  assert.equal(find(row).textContent, "Claude CodeAdd account", "one button, whatever the kind");
  press(`${row} [data-setup-action="ways"]`);
  assert.match(find(`${row} [data-setup-action="signIn"]`).textContent, /plan/);
  assert.match(find(`${row} [data-setup-action="apiKey"]`).textContent, /Anthropic bills you for what gwt uses with it/);
  press(`${row} [data-setup-action="apiKey"]`);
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
  press(`${row} [data-setup-action="accounts"]`);
  assert.match(find(row).textContent, /Anthropic …ture/);
  assert.equal(find(`${row} [data-setup-key]`), null);
  assert.equal(find("[data-setup-start]").disabled, false);
});

// AC-024: a key found on the computer costs money for each use, so the person
// says yes to it before Start.
test("AC-024: a sign-in that is billed by use starts gwt only after the person's yes", () => {
  const billed = { ...ready("codex"), tool: { name: "Codex", runs_work: true, accounts: [], api_key: { service: "OpenAI" }, billed_by: "OpenAI" } };
  const none = { id: "claude", state: "missing", reason: "not_installed" };
  const row = '[data-setup-check="codex"]';
  const { find, press, socket, sent } = fixture({ found: checks({ codex: billed, claude: none }) });
  assert.match(find(row).textContent, /OpenAI bills you for what gwt uses with this sign-in/);
  assert.equal(find("[data-setup-reason]").textContent, "1 left: your OK to pay for Codex.");
  assert.equal(find("[data-setup-start]").disabled, true);
  press(`${row} [data-setup-action="payByUse"]`);
  assert.equal(find("[data-setup-start]").disabled, false);
  assert.equal(find(`${row} [data-setup-action="payByUse"]`), null);
  assert.match(find(row).textContent, /OpenAI bills you/, "it still says what it costs");
  assert.deepEqual(sent("set_account_used"), [{ kind: "set_account_used", account_id: "codex", on: true }], "the yes is kept");
  socket.deliver(checks({ codex: billed, claude: none }));
  assert.equal(find("[data-setup-start]").disabled, false, "checking again does not ask again");
  socket.deliver(checks({ codex: { ...billed, tool: { ...billed.tool, billed_by: "Your cloud provider" } }, claude: none }));
  assert.equal(find("[data-setup-start]").disabled, true, "the yes was to OpenAI's bill and to no other");
  press(`${row} [data-setup-action="payByUse"]`);
  press("[data-setup-start]");
  assert.equal(sent("start_first_run_setup").length, 1);

  const beside = fixture({ found: checks({ codex: billed }) });
  assert.equal(beside.find("[data-setup-start]").disabled, false, "a plan is there too");
  assert.equal(beside.find(`${row} [data-setup-action="payByUse"]`), null);
  assert.match(beside.find(row).textContent, /OpenAI bills you/);
});

test("a computer that cannot keep a key says so instead of asking for one", () => {
  const { find, press } = fixture({ found: checks({
    codex: { id: "codex", state: "missing", reason: "not_signed_in", tool: { name: "Codex", sign_in: "terminal", runs_work: true, api_key: { service: "OpenAI", refusal: "This computer has no credential store that gwt can use." } } },
  }) });
  press('[data-setup-check="codex"] [data-setup-action="ways"]');
  press('[data-setup-check="codex"] [data-setup-action="apiKey"]');
  assert.match(find('[data-setup-check="codex"]').textContent, /no credential store/);
  assert.equal(find('[data-setup-check="codex"] [data-setup-key]'), null);
  press('[data-setup-check="codex"] [data-setup-action="cancelKey"]');
  press('[data-setup-check="codex"] [data-setup-action="ways"]');
  assert.ok(find('[data-setup-check="codex"] [data-setup-action="signIn"]'));
});

test("AC-026: where projects go is shown with a value in force, and changing it is up to the person", () => {
  const { find, press, sent, socket, setup, submit } = fixture();
  assert.equal(sent("get_machine_settings").length, 1);
  const settings = over => socket.deliver({ kind: "machine_settings", projects_folder: "/home/example/Workspace", ...over });
  assert.equal(find("[data-projects-folder-change]").disabled, true, "nothing is guessed before the answer");
  settings();
  assert.equal(find("[data-projects-folder-path]").textContent, "/home/example/Workspace");
  assert.equal(find("[data-setup-start]").disabled, false, "the first value is enough to go on");

  press("[data-projects-folder-change]");
  const picker = (kind, over) => socket.deliver({ kind, purpose: "clone_parent", request_id: 7, ...over });
  press("[data-projects-folder-choose]");
  assert.equal(sent("select_clone_project_parent").length, 1);
  picker("picker_started");
  assert.equal(find("[data-projects-folder-choose]").disabled, true);
  picker("picker_cancelled");
  assert.equal(find("[data-projects-folder-input]").value, "/home/example/Workspace");
  press("[data-projects-folder-choose]");
  picker("picker_started", { request_id: 8 });
  picker("picker_selected", { request_id: 8, path: "/data/code" });
  assert.equal(find("[data-projects-folder-input]").value, "/data/code");
  assert.match(find(".gwt-folder__inside").textContent, /code\/.*my-project\//, "it shows what is made there");
  // settings-and-profiles FR-036: what to know of it is said before it is saved.
  assert.deepEqual(sent("look_at_projects_folder"), [{ kind: "look_at_projects_folder", folder: "/data/code" }]);
  socket.deliver({ kind: "projects_folder_look", folder: "/data/other", error: "this is a file, not a folder" });
  assert.ok(!find("[data-projects-folder-look]") && !find(".gwt-folder__error"), "an answer for another folder says nothing");
  socket.deliver({ kind: "projects_folder_look", folder: "/data/code", error: "gwt cannot write there; choose another folder" });
  assert.match(find(".gwt-folder__error").textContent, /cannot write there/);
  assert.equal(find("[data-projects-folder-save]").disabled, true);
  socket.deliver({ kind: "projects_folder_look", folder: "/data/code", note: "This folder is not there yet. gwt makes it with the first project." });
  assert.match(find("[data-projects-folder-look]").textContent, /not there yet/);
  assert.equal(sent("update_machine_settings").length, 0, "choosing alone changes nothing");
  submit("[data-projects-folder-save]");
  assert.deepEqual(sent("update_machine_settings"), [{ kind: "update_machine_settings", projects_folder: "/data/code" }]);

  settings({ error: "this is a file, not a folder" });
  assert.match(setup().querySelector("[data-projects-folder] [role=alert]").textContent, /not a folder/);
  assert.equal(find("[data-projects-folder-input]").value, "/data/code", "what was written stays to be corrected");
  submit("[data-projects-folder-save]");
  settings({ projects_folder: "/data/code", projects_folder_note: "This is on an external drive." });
  assert.equal(find("[data-projects-folder-input]"), null);
  assert.equal(find("[data-projects-folder-path]").textContent, "/data/code");
  assert.match(find("[data-projects-folder-note]").textContent, /external drive/);

  press("[data-projects-folder-change]");
  press("[data-projects-folder-cancel]");
  assert.equal(sent("update_machine_settings").length, 2);
});
