// @vitest-environment linkedom
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { ExecutionEnvironments } from "../src/surfaces/ExecutionEnvironments.jsx";
import { accountPools, accountRows, addChoices, connectionRows, environmentRows, providerRows } from "../../web/execution-environments.js";
import { createUiStateStore } from "../../web/ui-state-store.js";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const RESET = "2026-11-21T06:00:00Z";
const claude = (extra = {}) => ({
  provider: "claude_code",
  account_label: "work@example.test",
  plan: "Max",
  state: { kind: "ok" },
  limit_reached: false,
  windows: [
    { kind: "five_hour", used_percent: 12, resets_at: "2026-11-20T09:00:00Z" },
    { kind: "weekly", used_percent: 58, resets_at: RESET },
    { kind: "opus_weekly", used_percent: 99, resets_at: RESET },
  ],
  ...extra,
});
const codex = (extra = {}) => ({
  provider: "codex",
  state: { kind: "ok" },
  limit_reached: false,
  windows: [{ kind: "weekly", used_percent: 90, resets_at: RESET }],
  ...extra,
});
// SPEC #7347: the backend's provider list, sent with every usage snapshot.
const descriptor = (provider, display_name, short_label, default_account_id) =>
  ({ provider, display_name, short_label, acquisition: "none", default_account_id });
const PROVIDERS = [
  descriptor("claude_code", "Claude Code", "CC", "claude"),
  descriptor("codex", "Codex", "CX", "codex"),
  descriptor("grok_build", "Grok Build", "GB", "grok"),
  descriptor("antigravity", "Antigravity CLI", "AG", "agy"),
  descriptor("opencode", "OpenCode", "OC", "opencode"),
  descriptor("openclaw", "OpenClaw", "OW", "openclaw"),
  descriptor("hermes", "Hermes Agent", "HA", "hermes"),
  descriptor("copilot", "GitHub Copilot", "GH", "gh"),
  descriptor("muse_code", "Muse Code", "MC", "muse"),
  descriptor("qwen_code", "Qwen Code", "QC", "qwen"),
  descriptor("zcode", "ZCode", "ZC", "zcode"),
];
const agents = [
  { id: "claude", name: "Claude Code", installed: true, installed_version: "2.1.3", update_available: false },
  { id: "codex", name: "Codex", installed: true, installed_version: "0.164.0", update_available: true },
];

// Issue #7741: the environments are the backend's definitions.
const definition = (id, extra = {}) => ({
  id, name: id === "claude" ? "Claude Code 1" : "Codex 1", kind: "set", account_id: id,
  account_name: id === "claude" ? "Claude Code 1" : "Codex 1",
  via_tool: id, via_tool_name: id === "claude" ? "Claude Code" : "Codex",
  runtime: {}, tool_installed: true, projects: [],
  delete_blocked_reason: "Created with the account. It is deleted when the account is deleted.", ...extra,
});
const hermes = (extra = {}) => definition("claude:hermes", {
  name: "Claude Code 1 (via Hermes Agent)", kind: "via", account_id: "claude", account_name: "Claude Code 1",
  via_tool: "hermes", via_tool_name: "Hermes Agent", delete_blocked_reason: undefined,
  runtime_read_only_reason: "Hermes Agent reads these from its own settings file. Change them there.",
  tool_settings: { path: "/home/.hermes/config.yaml", values: [{ label: "Provider", value: "zai" }, { label: "Model", value: "glm-4.6" }] },
  projects: [{ project_root: "/p/alpha", title: "alpha", priority: 2 }], ...extra,
});
const definitionsOf = (...environments) => ({
  accounts: [
    { id: "claude", tool: "claude", tool_name: "Claude Code", service_name: "Claude", name: "Claude Code 1", sign_in: "signed_in" },
    { id: "codex", tool: "codex", tool_name: "Codex", service_name: "ChatGPT", name: "Codex 1", sign_in: "signed_in" },
  ],
  environments,
  pm: { saved: false, entries: environments.filter(item => item.kind === "set").map(item => ({ environment_id: item.id })) },
  pool_providers: [
    { tool: "claude", tool_name: "Claude Code", service_name: "Claude" },
    { tool: "gh", tool_name: "GitHub Copilot", service_name: "GitHub Copilot" },
    { tool: "agy", tool_name: "Antigravity CLI", service_name: "Google", blocked_reason: "This tool is not installed. Install it first." },
  ],
  via_options: [
    { account_id: "claude", via_tool: "hermes", via_tool_name: "Hermes Agent", blocked_reason: "Anthropic allows a Claude plan only in its own apps." },
    { account_id: "claude", via_tool: "openclaw", via_tool_name: "OpenClaw", blocked_reason: "Anthropic allows a Claude plan only in its own apps." },
    { account_id: "claude", via_tool: "opencode", via_tool_name: "OpenCode", blocked_reason: "OpenCode is not installed. Install it in Tool management." },
    { account_id: "codex", via_tool: "openclaw", via_tool_name: "OpenClaw" },
  ],
});
const DEFAULT_DEFINITIONS = definitionsOf(definition("claude"), definition("codex"));

async function mount(reported, {
  view = { name: "environments", key: null }, loaded = true, definitions = DEFAULT_DEFINITIONS, extra = {},
} = {}) {
  const snapshot = { providers: PROVIDERS, ...reported };
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  // linkedom has no focus; record the target the surface chose instead.
  const focused = [];
  window.HTMLElement.prototype.focus = function focus() { focused.push(this); };
  const known = loaded ? definitions : null;
  const state = () => ({
    loaded, definitions: known,
    rows: connectionRows(known, accountPools(known, accountRows(snapshot)), environmentRows(known, snapshot, agents)),
    choices: addChoices(known), activeSessions: known?.active_sessions || [], providerUsage: providerRows(snapshot),
    error: null, saving: false, saved: false, ...extra,
  });
  const model = createUiStateStore({ ...state(), view }, { scheduleFrame: callback => { callback(); return () => {}; } });
  const calls = { tools: 0, collection: [], rendered: [], added: [], updated: [], deleted: [], pool: [], priority: [] };
  const navigate = (name, key = null) => model.update(current => ({ ...current, view: { name, key } }));
  const root = createRoot(document.body);
  await act(async () => root.render(React.createElement(ExecutionEnvironments, {
    store: model,
    getAccountUsage: (provider, poolAccountId) => {
      calls.rendered.push(`${provider}:${poolAccountId}`);
      return { account: { provider }, descriptor: { display_name: `usage card for ${provider}:${poolAccountId}` } };
    },
    onNavigate: navigate,
    onOpenToolManagement: () => { calls.tools += 1; },
    onSetUsageCollection: (provider, enabled) => calls.collection.push([provider, enabled]),
    onCheckAgain: () => { calls.checked = (calls.checked || 0) + 1; },
    onAdd: input => calls.added.push(input),
    onUpdate: (id, change) => calls.updated.push([id, change]),
    onDelete: id => calls.deleted.push(id),
    onSetProjectEnvironments: ids => calls.priority.push(ids),
    onAddPoolAccount: tool => calls.pool.push(["add", tool]),
    onSignInPoolAccount: id => calls.pool.push(["sign-in", id]),
    onSaveCopilotAccount: (...values) => calls.pool.push(["save-copilot", ...values]),
    onMove: (id, direction) => calls.pool.push(["move", id, direction]),
    onRename: (id, name) => calls.pool.push(["rename", id, name]),
    onUseForPm: (id, used) => calls.pool.push(["pm", id, used]),
    onUsePoolAccount: id => calls.pool.push(["use", id]),
    onDeletePoolAccount: id => calls.pool.push(["delete", id]),
    onResumeNextPoolAccount: id => calls.pool.push(["resume", id]),
  })));
  const click = async element => { await act(async () => { element.click(); }); };
  const change = async (select, value) => {
    await act(async () => {
      for (const option of select.options) option.selected = option.value === value;
      select.dispatchEvent(new window.Event("change", { bubbles: true }));
    });
  };
  const button = label => [...document.querySelectorAll("button")].find(item =>
    item.textContent.trim() === label || item.getAttribute("aria-label") === label);
  return { document, model, calls, click, change, button, focused };
}

const second = { id: "claude-2", tool: "claude", tool_name: "Claude Code", service_name: "Claude", name: "Claude Code 2", sign_in: "signed_out" };
const withSecond = (...environments) => {
  const view = definitionsOf(...environments);
  return { ...view, accounts: [view.accounts[0], second, view.accounts[1]] };
};
const detail = key => ({ name: "detail", key });
const rowOf = (document, id) => document.querySelector(`[data-environment="${id}"]`);
const submit = async document => act(async () => {
  document.querySelector("form.gwt-env__form").dispatchEvent(new document.defaultView.Event("submit", { bubbles: true, cancelable: true }));
});

test("Issue #8713 keeps the tool sections in order and has no section of its own for accounts", async () => {
  const { document } = await mount({ accounts: [] });
  const sections = [...document.querySelectorAll("[data-tool-section]")];
  assert.deepEqual(sections.map(item => item.textContent), ["Agents", "Tools", "Execution environments", "Distribution", "Hooks"]);
  assert.equal(sections[2].getAttribute("aria-current"), "page");
});

test("a row is one tool and what it connects to, with every window of its plan", async () => {
  const { document } = await mount({ accounts: [claude(), codex({ limit_reached: true })] }, { definitions: withSecond(definition("claude"), definition("codex")) });
  const rows = [...document.querySelectorAll("[data-environment]")];
  assert.deepEqual(rows.map(row => [row.dataset.environment, row.querySelector(".gwt-env__place").textContent, row.querySelector("b").textContent]), [
    ["claude", "1", "Claude Code 1"], ["claude-2", "2", "Claude Code 2"], ["codex", "3", "Codex 1"],
  ]);
  assert.match(rows[0].textContent, /Claude Code × Claude sign-in/);
  assert.deepEqual([...rows[0].querySelectorAll(".op-usage-win__lbl")].map(item => item.textContent), ["5-hour", "Weekly", "Opus weekly"]);
  assert.equal(rows[1].querySelector(".gwt-env__state").textContent, "Sign-in needed");
  assert.equal(rows[2].querySelector(".gwt-env__state").textContent, "Limit reached");
  assert.doesNotMatch(document.body.textContent, /account/i, "people see tools and execution environments only");
});

// spec-coverage G083, G090 and G092.
test("unreadable, old and paid usage are told apart from an unused plan", async () => {
  const stateOf = async account => {
    const { document } = await mount({ accounts: [account] });
    return rowOf(document, account.provider === "codex" ? "codex" : "claude").querySelector(".gwt-env__state")?.textContent;
  };
  assert.equal(await stateOf(claude({ state: { kind: "unknown", reason: "no official source" }, windows: [] })), "Usage unknown (no official source)");
  assert.equal(await stateOf(claude({ state: { kind: "disabled" }, windows: [] })), "Usage collection is off");
  assert.equal(await stateOf(claude({ state: { kind: "stale", age_secs: 600 } })), "Last read 10 min ago");
  assert.equal(await stateOf(codex({ limit_reached: true, credits: { has_credits: true, balance: 12.5 }, windows: [{ kind: "weekly", used_percent: 100 }] })), "Using credits · 12.5 credits");
  assert.equal(await stateOf(claude()), undefined);
});

test("rows are signed in to and moved from the list", async () => {
  const definitions = withSecond(definition("claude"), definition("codex"));
  definitions.pool_providers.push({ tool: "claude", tool_name: "Claude Code", service_name: "Claude" });
  const { click, button, calls } = await mount({ accounts: [claude(), codex()] }, { definitions });
  assert.equal(button("Sign in to Claude Code 1"), undefined);
  await click(button("Sign in to Claude Code 2"));
  assert.equal(button("Move Claude Code 1 up").disabled, true);
  assert.equal(button("Move Codex 1 down").disabled, true);
  await click(button("Move Codex 1 up"));
  assert.deepEqual(calls.pool, [["sign-in", "claude-2"], ["move", "codex", "up"]]);
});

test("the landing view chooses the open project's environments and a page without a project has none", async () => {
  const withProject = {
    ...DEFAULT_DEFINITIONS,
    project: {
      project_root: "/p/alpha", saved: true,
      entries: [
        { environment_id: "codex", tool: "codex", tool_name: "Codex", name: "Codex 1" },
        { environment_id: "claude", tool: "claude", tool_name: "Claude Code", name: "Claude Code 1" },
      ],
    },
  };
  const { document, click, button, calls } = await mount({ accounts: [] }, { definitions: withProject });
  const list = document.querySelector('[data-environment-list="project"]');
  assert.ok(list, "the project's choice is on the screen");
  assert.deepEqual([...list.querySelectorAll(".project-environments__name")].map(item => item.textContent),
    DEFAULT_DEFINITIONS.environments.map(item => item.name));
  // It is already on the screen it would link to.
  assert.equal(list.querySelector('[data-action="environment-manage"]'), null);
  await click(list.querySelector('[data-environment-id="claude"] input'));
  assert.deepEqual(calls.priority, [["codex"]]);

  const hub = await mount({ accounts: [] });
  assert.equal(hub.document.querySelector('[data-environment-list="project"]'), null);
});

test("empty and loading states are told apart", async () => {
  const empty = await mount({ accounts: [] }, { definitions: definitionsOf() });
  assert.match(empty.document.body.textContent, /No execution environments yet/);
  const loading = await mount(null, { loaded: false });
  assert.match(loading.document.body.textContent, /Loading execution environments…/);
});

test("a row opens its detail with the usage card, its sign-in and the projects that use it", async () => {
  const listed = definition("codex", { projects: [{ project_root: "/p/alpha", title: "alpha", priority: 2 }] });
  const { document, click, button, calls, focused } = await mount({ accounts: [codex({ account_label: "work@example.test", plan: "Plus" })] }, { definitions: definitionsOf(listed) });
  assert.deepEqual(focused, [], "the first render leaves focus alone");
  await click(button("Details for Codex 1"));
  assert.equal(document.querySelector("h1").textContent, "Codex 1");
  assert.equal(focused.at(-1), document.querySelector("h1"));
  assert.equal(document.querySelector("[data-usage-slot] .op-usage-card__name").textContent, "usage card for codex:codex");
  assert.ok(calls.rendered.includes("codex:codex"));
  assert.match(document.body.textContent, /Signed in · work@example\.test · Plus/);
  assert.equal(document.querySelector("[data-used-by]").textContent, "alpha (number 2)");
  await click(button("Tool update available"));
  assert.equal(calls.tools, 1);
});

test("Claude usage collection is switched from the detail", async () => {
  const off = claude({ state: { kind: "disabled" }, windows: [] });
  const { document, click, calls } = await mount({ accounts: [off] }, { view: detail("claude") });
  const checkbox = document.querySelector('[aria-label="Usage and limits"] input[type=checkbox]');
  assert.equal(checkbox.checked, false);
  await click(checkbox);
  assert.deepEqual(calls.collection, [["claude_code", true]]);
});

test("an environment that shares a plan says so, and one the Project Manager leaves out can be added", async () => {
  const definitions = definitionsOf(definition("claude"), hermes());
  const own = await mount({ accounts: [claude()] }, { definitions, view: detail("claude") });
  assert.match(own.document.body.textContent, /Claude Code 1 \(via Hermes Agent\) uses the same plan/);
  const only = own.document.querySelector('[aria-label="Tool and connection"] input[type=checkbox]');
  assert.deepEqual([only.checked, only.disabled], [true, true], "the last one stays");
  const via = await mount({ accounts: [claude()] }, { definitions, view: detail("claude:hermes") });
  const use = via.document.querySelector('[aria-label="Tool and connection"] input[type=checkbox]');
  assert.equal(use.checked, false);
  await via.click(use);
  assert.deepEqual(via.calls.pool, [["pm", "claude:hermes", true]]);
});

test("adding starts with the tool and explains what cannot be connected", async () => {
  const { document, click, button, calls } = await mount({ accounts: [claude()] });
  await click(button("Add an execution environment"));
  const choice = text => [...document.querySelectorAll(".gwt-env__choice")].find(item => item.querySelector("b").textContent === text);
  assert.equal(choice("Antigravity CLI").querySelector("input").disabled, true);
  assert.match(choice("Antigravity CLI").textContent, /not installed/);
  assert.match(choice("Hermes Agent").textContent, /only in its own apps/);
  assert.equal(button("Start sign-in").disabled, true);

  await click(choice("Claude Code").querySelector("input"));
  assert.ok(choice("Sign in to Claude"));
  await submit(document);
  assert.deepEqual(calls.pool, [["add", "claude"]]);

  await click(choice("OpenClaw").querySelector("input"));
  assert.match(choice("Claude plan").textContent, /only in its own apps/);
  assert.match(document.body.textContent, /gwt reads its settings and does not change them/);
  await submit(document);
  assert.deepEqual(calls.added, [{ account_id: "codex", via_tool: "openclaw", name: "ChatGPT (OpenClaw)" }]);
});

// launch-profile-candidate-pool FR-4153
test("a mistake in a tool's settings file names the file, the line and the next step", async () => {
  const problem = { path: "/home/dev/.codex/config.toml", line: 12, reason: "It does not follow the TOML format." };
  const definitions = definitionsOf(definition("codex", { settings_problem: problem }));
  const { document, click, button, calls } = await mount({ accounts: [] }, { definitions });
  assert.match(document.querySelector(".gwt-env__row").textContent, /Settings file needs a fix/);
  await click(document.querySelector(".gwt-env__open"));
  const section = document.querySelector("[data-settings-problem]");
  assert.match(section.textContent, /Codex cannot read its settings file.*config\.toml.*Look at line 12/);
  await click(button("Check again"));
  assert.equal(calls.checked, 1);
});

// runtime-environment-model FR-021
test("the projects that would use a new one at once are named before it is added", async () => {
  const laterProjects = [
    { id: "a", title: "alpha", signInsOnly: false, url: "/p/a?view=settings" },
    { id: "b", title: "beta", signInsOnly: true, url: "/p/b?view=settings" },
  ];
  const { document, click } = await mount({ accounts: [claude()] }, { view: { name: "add", key: null }, extra: { laterProjects } });
  const choice = text => [...document.querySelectorAll(".gwt-env__choice")].find(item => item.querySelector("b").textContent === text);
  assert.equal(document.querySelector("[data-later-projects]"), null);
  await click(choice("Claude Code").querySelector("input"));
  assert.match(document.querySelector("[data-later-projects]").textContent, /^2 projects will use it/);
  assert.equal(document.querySelector("[data-later-projects] a").getAttribute("href"), "/p/a?view=settings");
  // One that keeps its own list only takes another sign-in of what it has.
  await click(choice("OpenClaw").querySelector("input"));
  assert.match(document.querySelector("[data-later-projects]").textContent, /^1 project will use it as soon as you add it:alphaWhat/);
});

test("Copilot takes a masked token instead of a sign-in terminal", async () => {
  const { document, click, calls } = await mount({ accounts: [] }, { view: { name: "add", key: null } });
  await click([...document.querySelectorAll(".gwt-env__choice")].find(item => item.querySelector("b").textContent === "GitHub Copilot").querySelector("input"));
  const token = document.querySelector('[name="token"]');
  assert.equal(token.getAttribute("type"), "password");
  document.querySelector('[name="login"]').value = "octo";
  token.value = "fixture";
  document.querySelector("form.gwt-env__form").reset = () => {};
  await submit(document);
  assert.deepEqual(calls.pool, [["save-copilot", null, "octo", "fixture"]]);
});

// Issue #8925 and AC-3: the tool's own environment can be narrowed to one model.
test("a saved model stays editable without becoming a suggestion", async () => {
  const saved = definition("claude", { runtime: { model: "claude-opus-4-8" } });
  const { document, calls } = await mount({ accounts: [claude()] }, {
    definitions: { ...definitionsOf(saved), model_choices: { claude: [{ label: "Default", value: "" }, { label: "Opus", value: "opus" }] } },
    view: detail("claude"),
  });
  const input = document.querySelector('input[placeholder="Chosen by gwt"]');
  assert.equal(input.value, "claude-opus-4-8");
  const list = document.getElementById(input.getAttribute("list"));
  assert.deepEqual([...list.querySelectorAll("option")].map(option => option.value), ["opus"]);
  assert.deepEqual(calls.updated, []);
});

// Issue #4777, agent-registry AC-027: Skip permissions and Fast mode are set on
// the agent. A value saved here earlier is named and can only be cleared.
test("an environment offers no agent setting and only clears one saved earlier", async () => {
  const edit = async runtime => mount({ accounts: [claude()] }, { definitions: definitionsOf(definition("claude", { runtime })), view: detail("claude") });
  const runtime = document => document.querySelector('[aria-label="Runtime options"]');
  const clearButton = document => [...document.querySelectorAll("button")].find(item => item.textContent === "Clear saved options");
  const plain = await edit({ model: "opus", skip_permissions: false, fast_mode: false });
  assert.equal(runtime(plain.document).querySelectorAll("input[type=checkbox]").length, 0);
  assert.equal(clearButton(plain.document), undefined);

  const { document, click, calls } = await edit({ model: "opus", skip_permissions: true, fast_mode: true });
  const hints = [...document.querySelectorAll(".exec-env__hint")].map(item => item.textContent);
  // AC-PERM5: the whole sentences, so the form cannot promise other launches.
  assert.ok(hints.includes("Runtime options apply only when Issues starts an agent here, or when you assign an agent to an Issue in Launch Agent."), hints.join("\n"));
  assert.ok(hints.includes("Saved here earlier: Skip permissions, Fast mode. Skip permissions counts only when Issues starts an agent here. An agent's own Speed overrides Fast mode."), hints.join("\n"));
  await click(clearButton(document));
  assert.deepEqual(calls.updated, [["claude", { runtime: { model: "opus", skip_permissions: false, fast_mode: false } }]]);
});

// AC-3: a tool that reads its own settings is shown read-only.
test("an environment through a tool that reads its own settings shows them read-only", async () => {
  const { document } = await mount({ accounts: [claude()] }, { definitions: definitionsOf(definition("claude"), hermes()), view: detail("claude:hermes") });
  assert.equal(document.querySelector("h1").textContent, "Claude Code 1 (via Hermes Agent)");
  assert.equal(document.querySelector('[aria-label="Runtime options"]'), null, "no runtime option can be changed here");
  const facts = [...document.querySelectorAll('[aria-label="Current settings"] dl > div')].map(row => row.textContent);
  assert.deepEqual(facts, ["Providerzai", "Modelglm-4.6"]);
  assert.match(document.body.textContent, /reads these from its own settings file/);
  assert.match(document.body.textContent, /\/home\/\.hermes\/config\.yaml/);
});

// Issue #4777, runtime-environment-model FR-024: where a session runs and the
// Windows shell are set on the environment, whatever tool it goes through.
test("an environment sets where it runs and its Windows shell without losing its other options", async () => {
  const edit = (environment, supported) => mount({ accounts: [claude()] }, {
    definitions: { ...definitionsOf(environment), windows_shell_supported: supported },
    view: { name: "detail", key: environment.id },
  });
  const field = (document, label) => [...document.querySelectorAll('[aria-label="Where it runs"] label')]
    .find(item => item.querySelector("span").textContent === label).querySelector("select");
  const values = select => [...select.options].map(option => option.value);

  const own = await edit(definition("claude", { runtime: { model: "opus", skip_permissions: false, fast_mode: false, windows_shell: "power_shell_7" } }), true);
  assert.deepEqual(values(field(own.document, "Runs on")), ["", "Host", "Docker"]);
  assert.equal(field(own.document, "Runs on").value, "");
  assert.equal(field(own.document, "Windows shell").value, "power_shell_7");
  await own.change(field(own.document, "Runs on"), "Docker");
  assert.deepEqual(own.calls.updated, [["claude", { runtime: {
    model: "opus", skip_permissions: false, fast_mode: false, windows_shell: "power_shell_7", runtime_target: "Docker",
  } }]]);

  const via = await edit(hermes({ runtime: { runtime_target: "Docker" } }), false);
  assert.equal(field(via.document, "Runs on").value, "Docker");
  assert.equal(field(via.document, "Windows shell").disabled, true, "only Windows has these shells");
  const hints = document => [...document.querySelectorAll('[aria-label="Where it runs"] .exec-env__hint')].map(item => item.textContent);
  // AC-RUN5: the whole sentences, so the form cannot promise other launches.
  const scope = "These apply only when Issues starts an agent here. Launch Agent keeps its own choices.";
  const runsOn = "An agent's own Runtime overrides Runs on. A project without a Docker setup runs on the host. "
    + "Not set keeps what each project saved earlier; without a saved choice, the agent runs on the host in the default shell.";
  assert.deepEqual(hints(own.document), [scope, runsOn, "Windows shell is used when the agent runs on the host."]);
  assert.deepEqual(hints(via.document), [scope, runsOn, "Windows shell can be changed only on Windows."]);
  await via.change(field(via.document, "Runs on"), "");
  assert.deepEqual(via.calls.updated, [["claude:hermes", { runtime: {
    model: null, skip_permissions: false, fast_mode: false, runtime_target: null,
  } }]]);
});

// AC-4: the confirmation says what goes and what stays.
test("deleting names what is lost first, and a tool's own sign-in says why it stays", async () => {
  const own = await mount({ accounts: [claude()] }, {
    definitions: { ...definitionsOf(definition("claude")), accounts: [{ ...definitionsOf().accounts[0], delete_blocked_reason: "This is the tool's own sign-in." }] },
    view: detail("claude"),
  });
  const blocked = [...own.document.querySelectorAll("button")].find(item => item.textContent === "Delete");
  assert.equal(blocked.disabled, true);
  assert.equal(own.document.getElementById(blocked.getAttribute("aria-describedby")).textContent, "This is the tool's own sign-in.");

  const { document, click, calls } = await mount({ accounts: [claude()] }, {
    definitions: definitionsOf(definition("claude"), { ...hermes(), delete_impact: { unknown_sessions: ["Hermes review"] } }), view: detail("claude:hermes"),
  });
  const remove = () => [...document.querySelectorAll("button")].filter(item => item.textContent === "Delete").at(-1);
  await click(remove());
  const dialog = document.querySelector('[role="dialog"]');
  assert.match(dialog.textContent, /The sign-in inside Hermes Agent stays\./);
  assert.match(dialog.textContent, /Taken off the list of alpha\./);
  assert.match(dialog.textContent, /Impact unknown.*Hermes review/s);
  assert.deepEqual(calls.deleted, []);
  await click(remove());
  assert.deepEqual(calls.deleted, ["claude:hermes"]);

  const pooled = await mount({ accounts: [claude()] }, { definitions: withSecond(definition("claude")), view: detail("claude-2") });
  const last = () => [...pooled.document.querySelectorAll("button")].filter(item => item.textContent === "Delete").at(-1);
  await pooled.click(last());
  await pooled.click(last());
  assert.deepEqual(pooled.calls.pool, [["delete", "claude-2"]]);
});

test("a refused request is shown where it was made", async () => {
  const { document } = await mount({ accounts: [claude()] }, { view: detail("claude"), extra: { error: "This execution environment no longer exists." } });
  assert.equal(document.querySelector('[role="alert"]').textContent, "This execution environment no longer exists.");
});

test("sessions can be resumed on the next sign-in", async () => {
  const definitions = { ...withSecond(definition("claude")), active_sessions: [
    { id: "w1", title: "Fix the parser", is_pm: false, execution_account: { account_id: "claude" }, account_switches: [{ at: "t", from: "claude-2", to: "claude", reason: "rate_limit" }] },
  ] };
  const { document, click, button, calls } = await mount({ accounts: [claude()] }, { definitions });
  assert.match(document.querySelector("[data-account-session]").textContent, /Using Claude Code 1.*Claude Code 2 → Claude Code 1 \(rate limit\)/s);
  await click(button("Resume on the next sign-in"));
  assert.deepEqual(calls.pool, [["resume", "w1"]]);
});

// SPEC #7347 AC-1 / AC-2: every provider with a label and its usage, or n/a
// with the reason as a tooltip.
test("the usage of every tool marks unreadable usage as n/a", async () => {
  const grok = { provider: "grok_build", pool_account_id: "grok", state: { kind: "unknown", reason: "no official usage source" }, windows: [], limit_reached: false };
  const { document } = await mount({ accounts: [claude({ pool_account_id: "claude" }), codex({ pool_account_id: "codex" }), grok] });
  const items = [...document.querySelectorAll(".exec-env__providers [data-provider]")];
  assert.deepEqual(items.map(item => item.dataset.provider), PROVIDERS.map(p => p.provider));
  const item = provider => items.find(row => row.dataset.provider === provider);
  assert.match(item("claude_code").textContent, /CC.*Claude Code.*58% used/);
  for (const provider of ["grok_build", "opencode", "copilot"]) {
    assert.match(item(provider).textContent, /n\/a/, provider);
    assert.match(item(provider).getAttribute("title"), /limits are unknown/, provider);
  }
});
