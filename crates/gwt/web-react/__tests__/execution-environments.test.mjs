// @vitest-environment linkedom
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { ExecutionEnvironments } from "../src/surfaces/ExecutionEnvironments.jsx";
import { accountPools, accountRows, environmentRows, providerRows } from "../../web/execution-environments.js";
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
    { id: "claude", tool: "claude", tool_name: "Claude Code", name: "Claude Code 1", sign_in: "signed_in" },
    { id: "codex", tool: "codex", tool_name: "Codex", name: "Codex 1", sign_in: "signed_in" },
  ],
  environments,
  via_options: [
    { account_id: "claude", via_tool: "hermes", via_tool_name: "Hermes Agent", blocked_reason: 'Hermes Agent is already registered as "Claude Code 1 (via Hermes Agent)".' },
    { account_id: "claude", via_tool: "openclaw", via_tool_name: "OpenClaw" },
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
  const state = () => ({
    loaded, accounts: accountRows(snapshot), pools: accountPools(loaded ? definitions : null, accountRows(snapshot)),
    environments: environmentRows(loaded ? definitions : null, snapshot, agents),
    providerUsage: providerRows(snapshot),
    definitions: loaded ? definitions : null,
    registeredAccounts: definitions.accounts, viaOptions: definitions.via_options, error: null, saving: false, saved: false, ...extra,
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
    onAdd: input => calls.added.push(input),
    onUpdate: (id, change) => calls.updated.push([id, change]),
    onDelete: id => calls.deleted.push(id),
    onSetProjectEnvironments: ids => calls.priority.push(ids),
    onAddPoolAccount: tool => calls.pool.push(["add", tool]),
    onSignInPoolAccount: id => calls.pool.push(["sign-in", id]),
    onSaveCopilotAccount: (...values) => calls.pool.push(["save-copilot", ...values]),
    onMovePoolAccount: (id, direction) => calls.pool.push(["move", id, direction]),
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

test("Issue #8713 keeps the six tool sections in order and marks the parent of each detail", async () => {
  const { document, model, calls, click } = await mount({ accounts: [] });
  const nav = document.querySelector('nav[aria-label="Tool sections"]');
  assert.ok(nav);
  const items = [...nav.querySelectorAll("button")];
  assert.deepEqual(items.map(item => item.textContent), ["Agents", "Tools", "Accounts", "Execution environments", "Distribution", "Hooks"]);
  assert.equal(items[4].getAttribute("aria-disabled"), "true");
  assert.match(items[4].title, /not available/i);
  await click(items[1]);
  assert.equal(calls.tools, 1);
  await click(items[2]);
  assert.equal(model.read().view.name, "accounts");
  for (const name of ["account", "add", "edit", "delete", "environments"]) {
    await act(async () => model.update(state => ({ ...state, view: { name, key: "missing" } })));
    assert.deepEqual([...nav.querySelectorAll('[aria-current="page"]')].map(node => node.textContent),
      [name === "account" ? "Accounts" : "Execution environments"]);
  }
});

test("Copilot enrollment uses a masked token input instead of a login terminal", async () => {
  const { document, click, button, calls } = await mount({ accounts: [] }, {
    view: { name: "accounts", key: null },
    extra: { poolProviders: [{ tool: "gh", tool_name: "GitHub Copilot" }] },
  });
  await click(button("Add an account"));
  const dialog = document.querySelector('[role="dialog"]');
  assert.ok(dialog.querySelector('input[name="login"]'));
  assert.equal(dialog.querySelector('input[name="token"]').type, "password");
  assert.ok(button("Save Copilot account"));
  assert.equal(button("Open login terminal"), undefined);
  const token = dialog.querySelector('input[name="token"]');
  const form = dialog.querySelector("form");
  form.reset = () => { token.value = ""; };
  dialog.querySelector('input[name="login"]').value = "fixture-user";
  token.value = "github_pat_FIXTURE_ONLY";
  await act(async () => {
    form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  assert.equal(token.value, "");
  assert.deepEqual(calls.pool, [["save-copilot", null, "fixture-user", "github_pat_FIXTURE_ONLY"]]);
});

test("account management shows pending sign-in, pool order and affected sessions before deletion", async () => {
  const view = {
    pool_providers: [{ tool: "codex", tool_name: "Codex" }, {
      tool: "agy", tool_name: "Antigravity", blocked_reason: "Antigravity supports one account.",
    }],
    accounts: [
      { id: "codex", tool: "codex", tool_name: "Codex", name: "Codex 1", sign_in: "signed_in" },
      { id: "codex-2", tool: "codex", tool_name: "Codex", name: "Codex 2", sign_in: "signed_out",
        delete_impact: { sessions: ["Issue agent"], agents: ["Reviewer"] } },
    ],
    active_sessions: [{
      id: "pm", title: "Project Manager", is_pm: true, execution_account: { account_id: "codex" },
      account_switches: [{ from: "codex-2", to: "codex", reason: "rate_limit", at: RESET }],
    }],
  };
  const usage = { accounts: [codex()] };
  const { document, click, button, calls, focused } = await mount(usage, {
    view: { name: "accounts", key: null },
    definitions: view,
    extra: { poolProviders: view.pool_providers, activeSessions: view.active_sessions },
  });
  const rows = [...document.querySelectorAll("[data-account]")];
  assert.deepEqual(rows.map(row => row.dataset.account), ["codex", "codex-2"]);
  assert.match(rows[0].textContent, /First choice/);
  assert.match(rows[1].textContent, /Waiting for sign-in/);
  assert.doesNotMatch(rows[1].textContent, /90% used/, "the default account's usage is not given to an added account");
  assert.equal(accountPools(view, accountRows({
    accounts: [codex(), codex({ pool_account_id: "codex-2", windows: [{ kind: "weekly", used_percent: 42 }] })],
  }))[0].accounts[1].usage.usage, "42% used", "a measured pool account displays its own usage");
  assert.equal(button("Use Codex 2").disabled, true);
  await click(button("Sign in to Codex 2"));
  await click(button("Move Codex 2 up"));
  assert.deepEqual(calls.pool, [["sign-in", "codex-2"], ["move", "codex-2", "up"]]);

  await click(button("Delete Codex 2"));
  const dialog = document.querySelector('[role="dialog"].modal-shell');
  assert.equal(dialog.parentElement.classList.contains("modal-backdrop"), true);
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.deepEqual(["header", "body", "footer"].map(part => Boolean(dialog.querySelector(`.modal-${part}`))), [true, true, true]);
  assert.match(dialog.textContent, /Issue agent/);
  assert.match(dialog.textContent, /Reviewer/);
  assert.equal(focused.at(-1).textContent, "Cancel");
  await click(dialog.querySelector(".modal-footer button:last-child"));
  assert.deepEqual(calls.pool.at(-1), ["delete", "codex-2"]);

  const active = document.querySelector('[data-account-session="pm"]');
  assert.match(active.textContent, /Codex 2 → Codex 1 \(rate limit\)/);
  await click(active.querySelector("button"));
  assert.deepEqual(calls.pool.at(-1), ["resume", "pm"]);

  await click(button("Add an account"));
  const add = document.querySelector('[role="dialog"].modal-shell');
  assert.equal(add.querySelector('option[value="agy"]').hasAttribute("disabled"), true);
  assert.match(add.textContent, /Antigravity supports one account/);
  await act(async () => add.querySelector("form").dispatchEvent(new document.defaultView.Event("submit", { bubbles: true, cancelable: true })));
  assert.deepEqual(calls.pool.at(-1), ["add", "codex"]);
});

// AC-1: every environment's state is visible on the landing view.
test("the landing view lists every environment with its tool, usage and limit state", async () => {
  const { document } = await mount({ accounts: [claude({ limit_reached: true }), codex()] });
  assert.equal(document.querySelector("h1").textContent, "Execution environments");
  const cards = [...document.querySelectorAll("[data-environment]")];
  assert.deepEqual(cards.map(card => card.dataset.environment), ["claude", "codex"]);
  assert.match(cards[0].textContent, /Limit reached/);
  assert.match(cards[0].textContent, /Using Claude Code 1 · 1 account in pool · Via Claude Code 2\.1\.3 · Not on any project's list/);
  assert.match(cards[0].textContent, /58% used · resets /);
  const time = cards[0].querySelector("time");
  // linkedom keeps React's property spelling; browsers serialize `datetime`.
  assert.equal(time.getAttribute("datetime") ?? time.getAttribute("dateTime"), RESET);
  assert.match(cards[1].textContent, /Available/);
  assert.match(cards[1].textContent, /90% used/);
});

// Issue #7648 AC-6: the open project's priority list is edited on this screen.
test("the landing view edits the open project's priority list and a page without a project has none", async () => {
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
  assert.ok(list, "the priority list is on the screen");
  assert.deepEqual([...list.querySelectorAll(".project-environments__name")].map(item => item.textContent),
    ["1. Codex 1", "2. Claude Code 1"]);
  // It is already on the screen it would link to.
  assert.equal(list.querySelector('[data-action="environment-manage"]'), null);
  await click(button("Move down Codex 1"));
  await click(button("Remove Claude Code 1"));
  assert.deepEqual(calls.priority, [["claude", "codex"], ["codex"]]);

  const hub = await mount({ accounts: [] });
  assert.equal(hub.document.querySelector('[data-environment-list="project"]'), null);
});

test("empty and loading states are told apart", async () => {
  const empty = await mount({ accounts: [] }, { definitions: definitionsOf() });
  assert.match(empty.document.body.textContent, /No execution environments yet/);
  const loading = await mount(null, { loaded: false });
  assert.match(loading.document.body.textContent, /Loading execution environments…/);
});

test("every account row opens its detail and the detail hosts the usage card", async () => {
  const { document, click, button, calls } = await mount({ accounts: [claude(), codex()] });
  await click(button("Accounts"));
  assert.equal(document.querySelector("h1").textContent, "Accounts");
  const rows = [...document.querySelectorAll("[data-account]")];
  assert.equal(rows.length, 2);
  for (const row of rows) assert.ok(row.querySelector("button"), "each account row has a way to its detail");
  assert.match(rows[0].textContent, /Claude Code · work@example\.test · Max · Signed in · Up to date/);

  await click(button("Details for the Codex 1 account"));
  assert.equal(document.querySelector("h1").textContent, "Codex 1 account");
  assert.equal(document.querySelector("[data-usage-slot] .op-usage-card__name").textContent, "usage card for codex:codex");
  assert.ok(calls.rendered.includes("codex:codex"));
  assert.equal(document.querySelector("input[type=checkbox]"), null, "Codex usage has no opt-in");

  await click(button("← Accounts"));
  await click(button("Details for the Claude Code 1 account"));
  assert.equal(document.querySelector("[data-usage-slot] .op-usage-card__name").textContent, "usage card for claude_code:claude");
  await click(button("← Accounts"));
  await click(button("← Execution environments"));
  assert.equal(document.querySelector("h1").textContent, "Execution environments");
});

// Issue #7841 AC-1 / AC-2 / AC-3: one row per account, grouped by pool, with
// its provider, name, plan, sign-in, usage, reset and limit state; a tool
// without an official usage source says so and keeps the last limit seen.
test("Accounts lists each pool's accounts with their own usage, sign-in and limits", async () => {
  const definitions = {
    ...definitionsOf(definition("claude"), definition("codex")),
    accounts: [
      { id: "claude", tool: "claude", tool_name: "Claude Code", name: "Claude Code 1", sign_in: "signed_in" },
      { id: "codex", tool: "codex", tool_name: "Codex", name: "Codex 1", sign_in: "signed_in" },
      { id: "claude-2", tool: "claude", tool_name: "Claude Code", name: "Claude Code 2", sign_in: "signed_out" },
      { id: "grok", tool: "grok", tool_name: "Grok Build", name: "Grok Build 1", sign_in: "signed_in" },
    ],
  };
  const grok = {
    provider: "grok_build", pool_account_id: "grok", state: { kind: "unknown", reason: "no official usage source" },
    windows: [], limit_reached: false, last_limit: { detected_at: "2026-11-24T02:00:00Z", resets_at: "2099-11-24T06:00:00Z" },
  };
  const second = claude({ pool_account_id: "claude-2", account_label: "second@example.test", plan: "Pro", limit_reached: true });
  const { document, click, button } = await mount({ accounts: [codex(), claude(), second, grok] }, {
    definitions, view: { name: "accounts", key: null },
  });
  const pools = [...document.querySelectorAll("[data-pool]")];
  assert.deepEqual(pools.map(pool => pool.dataset.pool), ["claude", "codex", "grok"]);
  assert.match(pools[0].textContent, /2 accounts in pool, in priority order/);
  const rows = [...pools[0].querySelectorAll("[data-account]")];
  assert.deepEqual(rows.map(row => row.dataset.account), ["claude", "claude-2"]);
  assert.match(rows[0].textContent, /In use/);
  assert.doesNotMatch(rows[1].textContent, /In use/);
  assert.match(rows[1].textContent, /Claude Code · second@example\.test · Pro · Not signed in/);
  assert.match(rows[1].textContent, /Limit reached/);
  assert.match(rows[1].textContent, /58% used · resets /);

  const grokRow = document.querySelector('[data-account="grok"]');
  assert.match(grokRow.textContent, /Usage unknown \(no official usage source\)/);
  assert.match(grokRow.textContent, /Last limit hit .* · resets /);
  assert.match(grokRow.textContent, /Limit reached/);

  await click(button("Details for the Grok Build 1 account"));
  assert.equal(document.querySelector("h1").textContent, "Grok Build 1 account");
  assert.equal(document.querySelector("[data-usage-slot]"), null, "no usage card is drawn without usage");
  assert.match(document.body.textContent, /Usage unknown \(no official usage source\)/);
  assert.match(document.body.textContent, /Last limit hit/);
});

// Issue #7841 AC-3: the environment row names its pool's size and the
// account in use, and opens that account.
test("an account's own environment shows its pool size and the account in use", async () => {
  const definitions = {
    ...definitionsOf(definition("claude"), definition("codex")),
    accounts: [
      { id: "claude-2", tool: "claude", tool_name: "Claude Code", name: "Claude Code 2", sign_in: "signed_in" },
      { id: "claude", tool: "claude", tool_name: "Claude Code", name: "Claude Code 1", sign_in: "signed_in" },
      { id: "codex", tool: "codex", tool_name: "Codex", name: "Codex 1", sign_in: "signed_in" },
    ],
  };
  const { document, click, button } = await mount({ accounts: [claude(), codex(), claude({ pool_account_id: "claude-2" })] }, { definitions });
  const [own] = [...document.querySelectorAll("[data-environment]")];
  assert.match(own.textContent, /Using Claude Code 2 · 2 accounts in pool · Via Claude Code/);
  await click(button("Open the Claude Code 2 account"));
  assert.equal(document.querySelector("h1").textContent, "Claude Code 2 account");
});

test("Claude usage collection is switched from its account detail", async () => {
  const off = claude({ state: { kind: "disabled" }, windows: [] });
  const { document, click, calls } = await mount({ accounts: [off] }, { view: { name: "account", key: "claude" } });
  const checkbox = document.querySelector("input[type=checkbox]");
  assert.equal(checkbox.checked, false);
  await click(checkbox);
  assert.deepEqual(calls.collection, [["claude_code", true]]);
});

test("tool management stays a link to Settings from both list views", async () => {
  const { click, button, calls } = await mount({ accounts: [codex()] });
  await click(button("Tool management"));
  await click(button("Update Codex in Tool management"));
  await click(button("Accounts"));
  await click(button("Tool management"));
  assert.equal(calls.tools, 3);
});

test("moving between views puts focus on the new heading", async () => {
  const { document, click, button, focused } = await mount({ accounts: [codex()] });
  assert.deepEqual(focused, [], "the first render leaves focus alone");
  await click(button("Accounts"));
  assert.equal(focused.at(-1), document.querySelector("h1"));
});

// Issue #7741 AC-1: an account's own environment cannot be deleted here, and
// the row says why; an environment registered through a tool can.
test("a row offers what can be done to it and shows why Delete is unavailable", async () => {
  const { document } = await mount({ accounts: [claude()] }, { definitions: definitionsOf(definition("claude"), hermes()) });
  const [own, through] = [...document.querySelectorAll("[data-environment]")];
  const ownDelete = own.querySelector('button[aria-label="Delete Claude Code 1"]');
  assert.equal(ownDelete.disabled, true);
  assert.match(document.getElementById(ownDelete.getAttribute("aria-describedby")).textContent, /deleted when the account is deleted/);
  assert.ok(own.querySelector('button[aria-label="Edit Claude Code 1"]'));

  assert.equal(through.dataset.kind, "via");
  assert.equal(through.querySelector('button[aria-label="Delete Claude Code 1 (via Hermes Agent)"]').disabled, false);
  assert.ok(through.querySelector('button[aria-label="Details for Claude Code 1 (via Hermes Agent)"]'));
  assert.match(through.textContent, /Used by alpha/);
  assert.match(through.textContent, /usage is not reported here/);
  assert.equal(through.querySelector('button[aria-label^="Open the"]'), null, "usage is not repeated on another tool");
});

test("registering through a tool offers every tool and explains the ones that cannot be chosen", async () => {
  const { document, click, button, calls } = await mount({ accounts: [claude()] });
  await click(button("Add an execution environment"));
  assert.equal(document.querySelector("h1").textContent, "Add an execution environment");
  const [, tool] = [...document.querySelectorAll("select")];
  assert.deepEqual([...tool.querySelectorAll("option")].map(option => [option.value, option.hasAttribute("disabled")]), [
    ["hermes", true], ["openclaw", false], ["opencode", true],
  ]);
  const reasons = [...document.querySelectorAll("[data-blocked-tool]")].map(item => item.textContent);
  assert.equal(reasons.length, 2);
  assert.match(reasons[0], /Hermes Agent — Hermes Agent is already registered/);
  assert.match(reasons[1], /OpenCode — OpenCode is not installed/);
  assert.equal(document.querySelector('input[type="text"]').value, "Claude Code 1 (via OpenClaw)");
  assert.match(document.body.textContent, /Runtime options are not set here/);

  await act(async () => { document.querySelector("form").dispatchEvent(new document.defaultView.Event("submit", { bubbles: true, cancelable: true })); });
  assert.deepEqual(calls.added, [{ account_id: "claude", via_tool: "openclaw", name: "Claude Code 1 (via OpenClaw)" }]);
});

// AC-3: the account's own tool has editable runtime options.
test("a saved Claude version stays editable without becoming a family suggestion (#8925)", async () => {
  const saved = definition("claude", { runtime: { model: "claude-opus-4-8" } });
  const { document, calls } = await mount({ accounts: [claude()] }, {
    definitions: { ...definitionsOf(saved), model_choices: { claude: [
      { label: "Default", value: "" }, { label: "Opus", value: "opus" },
    ] } },
    view: { name: "edit", key: "claude" },
  });
  const input = document.querySelector('input[placeholder="Tool default"]');
  assert.equal(input.value, "claude-opus-4-8");
  const list = document.getElementById(input.getAttribute("list"));
  assert.deepEqual([...list.querySelectorAll("option")].map(option => option.value), ["opus"]);
  assert.deepEqual(calls.updated, []);
});

// Issue #4777, agent-registry AC-027: Skip permissions and Fast mode are set on
// the agent. A value saved here earlier is named and can only be cleared.
test("an environment offers no agent setting and only clears one saved earlier", async () => {
  const edit = async runtime => mount({ accounts: [claude()] }, {
    definitions: definitionsOf(definition("claude", { runtime })), view: { name: "edit", key: "claude" },
  });
  const clearButton = document => [...document.querySelectorAll("button")].find(item => item.textContent === "Clear saved options");
  const plain = await edit({ model: "opus", skip_permissions: false, fast_mode: false });
  assert.equal(plain.document.querySelectorAll("input[type=checkbox]").length, 0);
  assert.match(plain.document.body.textContent, /set on each agent/);
  assert.equal(clearButton(plain.document), undefined);

  const { document, click, calls } = await edit({ model: "opus", skip_permissions: true, fast_mode: true });
  assert.equal(document.querySelectorAll("input[type=checkbox]").length, 0);
  const hints = [...document.querySelectorAll(".exec-env__hint")].map(item => item.textContent);
  // AC-PERM5: the whole sentences, so the form cannot promise other launches.
  assert.ok(hints.includes("Runtime options apply only when Issues starts an agent here, or when you assign an agent to an Issue in Launch Agent."), hints.join("\n"));
  assert.ok(hints.includes("Saved here earlier: Skip permissions, Fast mode. Skip permissions counts only when Issues starts an agent here. An agent's own Speed overrides Fast mode."), hints.join("\n"));
  const fastOnly = await edit({ model: "opus", skip_permissions: false, fast_mode: true });
  assert.match(fastOnly.document.body.textContent, /Saved here earlier: Fast mode\. An agent's own Speed overrides Fast mode\./);
  await click(clearButton(document));
  assert.deepEqual(calls.updated, [
    ["claude", { runtime: { model: "opus", skip_permissions: false, fast_mode: false } }],
  ]);
});

test("an account's own environment edits its model and cannot be deleted here", async () => {
  const saved = definition("claude", { runtime: { model: "opus", skip_permissions: false, fast_mode: false } });
  const { document } = await mount({ accounts: [claude()] }, {
    definitions: definitionsOf(saved), view: { name: "edit", key: "claude" },
  });
  assert.equal(document.querySelector("h1").textContent, "Edit Claude Code 1");
  assert.equal(document.querySelector(".exec-env__lead").textContent, "Changes are saved as you make them. Running sessions are not affected.");
  const model = document.querySelector('input[placeholder="Tool default"]');
  assert.equal(model.value, "opus");
  const remove = [...document.querySelectorAll("button")].find(item => item.textContent === "Delete");
  assert.equal(remove.disabled, true);
});

// AC-3: a tool that reads its own settings is shown read-only.
test("an environment through a tool that reads its own settings shows them read-only", async () => {
  const { document } = await mount({ accounts: [claude()] }, {
    definitions: definitionsOf(definition("claude"), hermes()), view: { name: "edit", key: "claude:hermes" },
  });
  assert.equal(document.querySelector("h1").textContent, "Claude Code 1 (via Hermes Agent)");
  assert.equal(document.querySelectorAll("input[type=checkbox]").length, 0, "no runtime option can be changed here");
  assert.equal(document.querySelector('input[placeholder="Tool default"]'), null);
  const facts = [...document.querySelectorAll('[aria-label="Current settings"] dl > div')].map(row => row.textContent);
  assert.deepEqual(facts, ["Providerzai", "Modelglm-4.6"]);
  assert.match(document.body.textContent, /reads these from its own settings file/);
  assert.match(document.body.textContent, /\/home\/\.hermes\/config\.yaml/);
  assert.match(document.querySelector("[data-used-by]").textContent, /Used by alpha \(priority 2\)/);
});

// Issue #4777, runtime-environment-model FR-024: where a session runs and the
// Windows shell are set on the environment, whatever tool it goes through.
test("an environment sets where it runs and its Windows shell without losing its other options", async () => {
  const edit = (environment, supported) => mount({ accounts: [claude()] }, {
    definitions: { ...definitionsOf(environment), windows_shell_supported: supported },
    view: { name: "edit", key: environment.id },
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

// AC-4: the confirmation names the projects that use the environment.
test("deleting an environment names the projects that use it before it is deleted", async () => {
  const { document, click, button, calls } = await mount({ accounts: [claude()] }, {
    definitions: definitionsOf(definition("claude"), { ...hermes(), delete_impact: { unknown_sessions: ["Hermes review"] } }),
  });
  await click(button("Delete Claude Code 1 (via Hermes Agent)"));
  assert.equal(document.querySelector("h1").textContent, "Delete this execution environment?");
  const projects = [...document.querySelectorAll("[data-project]")].map(item => item.textContent);
  assert.deepEqual(projects, ["alpha — priority 2"]);
  assert.match(document.body.textContent, /taken off the list of each of these projects/);
  assert.match(document.body.textContent, /The Claude Code 1 account and its other environments stay/);
  assert.match(document.body.textContent, /Impact unknown.*Hermes review/s);
  assert.deepEqual(calls.deleted, []);
  await click(button("Delete"));
  assert.deepEqual(calls.deleted, ["claude:hermes"]);
});

test("a refused request is shown where it was made", async () => {
  const { document } = await mount({ accounts: [claude()] }, {
    view: { name: "edit", key: "claude" }, extra: { error: "This execution environment no longer exists." },
  });
  assert.equal(document.querySelector('[role="alert"]').textContent, "This execution environment no longer exists.");
});

// SPEC #7347 AC-1 / AC-2: Accounts lists every provider with a label, its
// default account's usage, or n/a with the reason as a tooltip.
test("Accounts lists every provider and marks unreadable usage as n/a", async () => {
  const grok = { provider: "grok_build", pool_account_id: "grok",
    state: { kind: "unknown", reason: "no official usage source" }, windows: [], limit_reached: false };
  const { document } = await mount({ accounts: [claude({ pool_account_id: "claude" }), codex({ pool_account_id: "codex" }), grok] },
    { view: { name: "accounts", key: null } });
  const section = document.querySelector("[aria-label='Usage by provider']");
  assert.ok(section, "the provider list is on Accounts");
  const items = [...section.querySelectorAll("[data-provider]")];
  assert.deepEqual(items.map(item => item.dataset.provider), PROVIDERS.map(p => p.provider));
  const item = provider => items.find(row => row.dataset.provider === provider);
  assert.match(item("claude_code").textContent, /CC.*Claude Code.*58% used/);
  assert.equal(item("codex").dataset.severity, "warning");
  for (const provider of ["grok_build", "opencode", "copilot"]) {
    assert.match(item(provider).textContent, /n\/a/, provider);
    assert.match(item(provider).getAttribute("title"), /limits are unknown/, provider);
    assert.equal(item(provider).dataset.na, "true");
  }
  assert.equal(item("claude_code").getAttribute("title"), null);
});
