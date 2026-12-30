// @vitest-environment linkedom
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { ExecutionEnvironments } from "../src/surfaces/ExecutionEnvironments.jsx";
import { accountColumn, accountPools, accountRows, addChoices, connectionRows, environmentRows, providerRows, toolRows, toolVersion } from "../../web/execution-environments.js";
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
  view = { name: "environments", key: null }, loaded = true, definitions = DEFAULT_DEFINITIONS, extra = {}, consumption = null,
} = {}) {
  const snapshot = { providers: PROVIDERS, ...reported };
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  // linkedom has no focus; record the target the surface chose instead.
  const focused = [];
  window.HTMLElement.prototype.focus = function focus() { focused.push(this); };
  const known = loaded ? definitions : null;
  const rows = connectionRows(known, accountPools(known, accountRows(snapshot)), environmentRows(known, snapshot, agents));
  const state = () => ({
    loaded, definitions: known, rows, column: accountColumn(known, rows),
    choices: addChoices(known), activeSessions: known?.active_sessions || [], providerUsage: providerRows(snapshot),
    error: null, saving: false, saved: false, ...extra,
  });
  const model = createUiStateStore({ ...state(), view }, { scheduleFrame: callback => { callback(); return () => {}; } });
  const calls = { tools: [], collection: [], rendered: [], added: [], updated: [], deleted: [], pool: [], server: [] };
  const navigate = (name, key = null) => model.update(current => ({ ...current, view: { name, key } }));
  const root = createRoot(document.body);
  await act(async () => root.render(React.createElement(ExecutionEnvironments, {
    store: model,
    getAccountUsage: (provider, poolAccountId) => {
      calls.rendered.push(`${provider}:${poolAccountId}`);
      return { account: { provider }, consumption, descriptor: { display_name: `usage card for ${provider}:${poolAccountId}` } };
    },
    onNavigate: navigate,
    onTool: (kind, id) => calls.tools.push([kind, id]),
    onCopy: text => calls.tools.push(["copy", text]),
    onVersions: id => calls.tools.push(["versions", id]),
    onUseOfficial: id => calls.tools.push(["official", id]),
    onKeep: (id, version) => calls.tools.push(["keep", id, version]),
    onAutoUpdate: (enabled, id) => calls.tools.push(["auto", enabled, ...(id ? [id] : [])]),
    onSetUsageCollection: (provider, enabled) => calls.collection.push([provider, enabled]),
    onCheckAgain: () => { calls.checked = (calls.checked || 0) + 1; },
    onAdd: input => calls.added.push(input),
    onUpdate: (id, change) => calls.updated.push([id, change]),
    onDelete: id => calls.deleted.push(id),
    onAddPoolAccount: tool => calls.pool.push(["add", tool]),
    onSignInPoolAccount: id => calls.pool.push(["sign-in", id]),
    onSaveCopilotAccount: (...values) => calls.pool.push(["save-copilot", ...values]),
    onMove: (id, to) => calls.pool.push(["move", id, to]),
    onUse: (id, on) => calls.pool.push(["on", id, on]),
    onSaveApiKey: (tool, key) => calls.pool.push(["api-key", tool, key]),
    onLook: asked => calls.server.push(["look", asked]),
    onForgetLook: () => calls.server.push(["forget"]),
    onAddServer: input => calls.server.push(["add", input]),
    onChangeServer: action => calls.server.push(["change", action]),
    onRename: (id, name) => calls.pool.push(["rename", id, name]),
    onUseForPm: (id, used) => calls.pool.push(["pm", id, used]),
    onDeletePoolAccount: id => calls.pool.push(["delete", id]),
    onResumeNextPoolAccount: (id, account) => calls.pool.push(["resume", id, account]),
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
  const type = async (element, value) => { await act(async () => {
    // linkedom reports no change of a controlled field to React.
    element[Object.keys(element).find(key => key.startsWith("__reactProps"))].onChange({ target: { value } });
  }); };
  return { document, model, calls, click, change, type, button, focused };
}

const second = { id: "claude-2", tool: "claude", tool_name: "Claude Code", service_name: "Claude", name: "Claude Code 2", sign_in: "signed_out" };
const withSecond = (...environments) => {
  const view = definitionsOf(...environments);
  return { ...view, accounts: [view.accounts[0], second, view.accounts[1]] };
};
const detail = key => ({ name: "detail", key });
const rowOf = (document, id) => document.querySelector(`[data-account="${id}"]`);
const submit = async document => act(async () => {
  document.querySelector("form.gwt-env__form").dispatchEvent(new document.defaultView.Event("submit", { bubbles: true, cancelable: true }));
});

test("Issue #8713 puts the accounts first and has no section for distribution or hooks", async () => {
  const { document } = await mount({ accounts: [] });
  const sections = [...document.querySelectorAll("[data-tool-section]")];
  assert.deepEqual(sections.map(item => item.textContent), ["Accounts", "Tools"]);
  assert.equal(sections[0].getAttribute("aria-current"), "page");
});

test("a row is one account with its maker, its tools and every window of its plan", async () => {
  const { document } = await mount({ accounts: [claude(), codex({ limit_reached: true })] }, { definitions: withSecond(definition("claude"), definition("codex")) });
  const rows = [...document.querySelectorAll("[data-account]")];
  assert.deepEqual(rows.map(row => [row.dataset.account, row.querySelector(".gwt-env__place").textContent, row.querySelector(".gwt-account__maker").textContent]), [
    ["claude", "1", "Anthropic Claude"], ["claude-2", "2", "Anthropic Claude"], ["codex", "3", "OpenAI ChatGPT"],
  ]);
  assert.match(rows[0].querySelector(".gwt-env__open").textContent, /work@example\.test/);
  assert.equal(rows[0].querySelector(".gwt-account__tools-used").textContent, "Claude Code");
  assert.deepEqual([...rows[0].querySelectorAll(".op-usage-win__lbl")].map(item => item.textContent), ["5-hour", "Weekly", "Opus weekly"]);
  assert.equal(rows[1].querySelector(".gwt-env__state").textContent, "Sign-in needed");
  assert.equal(rows[2].querySelector(".gwt-env__state").textContent, "Limit reached");
  assert.doesNotMatch(document.body.textContent, /environment/i, "people see tools and accounts only");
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

const accountsOf = document => [...document.querySelectorAll("[data-account]")].map(row => row.dataset.account);

test("accounts are signed in to, moved and switched off from the list", async () => {
  const definitions = withSecond(definition("claude"), definition("codex"));
  definitions.pool_providers.push({ tool: "claude", tool_name: "Claude Code", service_name: "Claude" });
  const { document, click, button, calls } = await mount({ accounts: [claude(), codex()] }, { definitions });
  assert.deepEqual(accountsOf(document), ["claude", "claude-2", "codex"]);
  const press = (id, name) => rowOf(document, id).querySelector(`[data-move="${name}"]`);
  await click(button("Sign in to Claude Code 2"));
  assert.equal(press("claude", "up").disabled, true);
  assert.equal(press("codex", "down").disabled, true);
  await click(press("codex", "up"));
  assert.match(document.querySelector('.repo-screen__sr[role="status"]').textContent, /^Codex 1 is number 2 now\.$/);
  assert.deepEqual([...document.querySelectorAll("[data-moved]")].map(row => row.dataset.account), ["codex"], "the row that moved stands out");
  assert.match(document.querySelector("[data-same-chance]").textContent, /all are equally likely, also one that is billed for each use/);
  await click(rowOf(document, "claude").querySelector('[role="switch"]'));
  assert.deepEqual(calls.pool, [["sign-in", "claude-2"], ["move", "codex", 1], ["on", "claude", false]]);
});

// tools-and-accounts FR-048 and AC-054.
test("a tool that keeps one account says what a new sign-in replaces", async () => {
  const google = signIn => {
    const definitions = definitionsOf(definition("codex"), definition("agy", { name: "Antigravity CLI 1", account_name: "Antigravity CLI 1", via_tool: "agy", via_tool_name: "Antigravity CLI" }));
    definitions.accounts.push({ id: "agy", tool: "agy", tool_name: "Antigravity CLI", service_name: "Google", name: "Antigravity CLI 1", sign_in: signIn, email: "dev@example.test" });
    const here = signIn === "signed_in";
    definitions.pool_providers = [{ tool: "agy", tool_name: "Antigravity CLI", service_name: "Google", ...(here && { one_account_here: true, blocked_reason: "Antigravity CLI keeps one account at a time." }) }];
    definitions.active_sessions = [{ id: "s", title: "Fix the shelf", execution_account: { account_id: "agy" }, account_switches: [] }];
    return mount({ accounts: [codex()] }, { definitions, view: detail("agy") });
  };
  const here = await google("signed_in");
  await here.click(here.button("Sign in with another account"));
  const dialog = here.document.querySelector('[role="dialog"]');
  assert.match(dialog.textContent, /keeps one account at a time\. gwt signs out dev@example\.test first.*They stopFix the shelf/);
  assert.deepEqual(here.calls.pool, [], "nothing is signed out before the answer");
  await here.click(here.button("Cancel"));
  assert.equal(here.document.querySelector('[role="dialog"]'), null);
  await here.click(here.button("Sign in with another account"));
  await here.click(here.button("Sign out and sign in"));
  assert.deepEqual(here.calls.pool, [["sign-in", "agy"]]);

  const signedOut = await google("signed_out");
  await signedOut.click(signedOut.button("Sign in"));
  assert.deepEqual(signedOut.calls.pool, [["sign-in", "agy"]]);
});

test("a second press at the same spot goes on with the account that just moved", async () => {
  const { document, model, calls } = await mount({ accounts: [claude(), codex()] }, { definitions: withSecond(definition("claude"), definition("codex")) });
  const press = async (id, at) => act(async () => {
    const event = new document.defaultView.Event("click", { bubbles: true });
    Object.defineProperties(event, { clientX: { value: 500 }, clientY: { value: 200 }, detail: { value: 1 }, timeStamp: { value: at } });
    rowOf(document, id).querySelector('[data-move="down"]').dispatchEvent(event);
  });
  await press("claude", 1000);
  await act(async () => model.update(state => {
    const [first, second, third] = state.column;
    return { ...state, column: [{ ...second, place: 1, canMoveUp: false }, { ...first, place: 2, canMoveUp: true }, third] };
  }));
  // The other account is under the pointer now.
  await press("claude-2", 1600);
  assert.deepEqual(calls.pool, [["move", "claude", 1], ["move", "claude", 2]]);
  await press("claude-2", 9000);
  assert.deepEqual(calls.pool.at(-1), ["move", "claude-2", 1], "later, a press is for the row it is on");
});

test("the list says when the Project Manager moves, and where a project chooses its accounts", async () => {
  const { document } = await mount({ accounts: [codex()] }, { definitions: definitionsOf(definition("codex")),
    extra: { projectAccounts: [{ id: "a", title: "alpha", same: true, accounts: ["codex"], url: "/p/a?view=project-settings" }] } });
  assert.match(document.querySelector(".gwt-env__moves").textContent, /less than 20% of its plan is left.*It does not move back by itself/);
  assert.deepEqual([...document.querySelectorAll("[data-account-projects] a")].map(link => [link.textContent, link.getAttribute("href")]), [["alpha", "/p/a?view=project-settings"]]);
});

test("the tab of the tools counts the ones that need something", async () => {
  const tool = (id, more) => ({ id, name: id, installed: true, error: "", items: [], actions: [], ...more });
  const item = kind => ({ id: kind, title: kind, state: { kind, label: "" } });
  const { document } = await mount({ accounts: [codex()] }, { definitions: definitionsOf(definition("codex")), extra: { tools: [
    tool("a", { error: "Settings cannot be read." }), tool("b", { items: [item("signed_out")] }),
    tool("c", { items: [item("signed_out"), item("ok")] }), tool("d", { installed: false, error: "It failed." }), tool("e"),
  ] } });
  const tab = document.querySelector('[data-tool-section="tools"]');
  assert.deepEqual([tab.textContent, tab.getAttribute("aria-label")], ["Tools2", "Tools section, 2 need you"]);
});

test("empty and loading states are told apart", async () => {
  const empty = await mount({ accounts: [] }, { definitions: definitionsOf() });
  assert.match(empty.document.body.textContent, /No accounts yet/);
  const loading = await mount(null, { loaded: false });
  assert.match(loading.document.body.textContent, /Loading accounts…/);
});

test("a row opens its detail with the usage card and its sign-in", async () => {
  const { document, model, click, button, calls, focused } = await mount({ accounts: [codex({ account_label: "work@example.test", plan: "Plus" })] }, { definitions: definitionsOf(definition("codex")) });
  assert.deepEqual(focused, [], "the first render leaves focus alone");
  await click(rowOf(document, "codex").querySelector(".gwt-env__open"));
  assert.equal(document.querySelector("h1").textContent, "OpenAI ChatGPT");
  assert.equal(focused.at(-1), document.querySelector("h1"));
  assert.equal(document.querySelector("[data-usage-slot] .op-usage-card__name").textContent, "usage card for codex:codex");
  assert.ok(calls.rendered.includes("codex:codex"));
  assert.match(document.body.textContent, /Signed in · work@example\.test · Plus/);
  await click(button("Tool update available"));
  assert.deepEqual(model.read().view, { name: "tool", key: "codex" });
});

// tools-and-accounts FR-032
test("an account says which projects use it, and a deletion which ones it stops", async () => {
  const projectAccounts = [
    { id: "a", title: "alpha", same: true, accounts: ["claude", "codex"], url: "/p/a?view=settings" },
    { id: "b", title: "beta", same: false, accounts: ["codex"], url: "/p/b?view=settings" },
    { id: "c", title: "gamma", same: false, accounts: ["claude", "codex"], url: null },
    { id: "d", title: "delta", same: false, accounts: ["claude"], url: null },
  ];
  const definitions = definitionsOf(definition("claude"), definition("codex", { delete_blocked_reason: undefined }));
  const { document, click, button } = await mount({ accounts: [codex()] }, { definitions, view: detail("codex"), extra: { projectAccounts } });
  assert.deepEqual([...document.querySelectorAll("[data-project]")].map(item => item.querySelector("span > span").textContent), [
    "Same as this computer, so it is used", "Chosen, so it is used", "Chosen, so it is used", "Not chosen, so it is not used"]);
  const change = document.querySelector('[data-project="b"] a');
  assert.deepEqual([change.getAttribute("href"), change.hasAttribute("target")], ["/p/b?view=settings", false], "it opens in this tab, as every other link");
  await click(button("Delete"));
  assert.match(document.querySelector("[data-only-in]").textContent, /^beta uses only this account/);

  const off = await mount({ accounts: [codex()] }, { definitions: { ...definitions, accounts_off: ["codex"] }, view: detail("codex"), extra: { projectAccounts } });
  assert.deepEqual([...off.document.querySelectorAll("[data-project]")].map(item => item.querySelector("span > span").textContent), [
    "Same as this computer, but the account is turned off on this computer", "Chosen, but the account is turned off on this computer",
    "Chosen, but the account is turned off on this computer", "Not chosen, so it is not used"]);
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
  assert.match(own.document.body.textContent, /Hermes Agent uses the same plan/);
  const only = own.document.querySelector('[aria-label="Tool and connection"] input[type=checkbox]');
  assert.deepEqual([only.checked, only.disabled], [true, true], "the last one stays");
  const via = await mount({ accounts: [claude()] }, { definitions, view: detail("claude:hermes") });
  const use = via.document.querySelector('[aria-label="Tool and connection"] input[type=checkbox]');
  assert.equal(use.checked, false);
  await via.click(use);
  assert.deepEqual(via.calls.pool, [["pm", "claude:hermes", true]]);
});

const makerOf = (document, id) => document.querySelector(`[data-maker="${id}"]`);
const withKeys = (view = DEFAULT_DEFINITIONS) => ({
  ...view, pool_providers: view.pool_providers.map(item => (item.tool === "claude" ? { ...item, api_key: { service: "Anthropic" } } : item)),
});

test("adding starts with whose account it is, and a plan needs only its sign-in", async () => {
  const { document, click, button, calls } = await mount({ accounts: [claude()] });
  await click(button("Add account"));
  assert.deepEqual([...document.querySelectorAll("[data-maker]")].map(item => item.dataset.maker), ["claude", "gh", "agy", "local"]);
  assert.equal(makerOf(document, "agy").disabled, true);
  assert.match(makerOf(document, "agy").textContent, /not installed/);
  await click(makerOf(document, "claude"));
  assert.equal(document.querySelector("h1").textContent, "Add an Anthropic Claude account");
  assert.equal(document.querySelector('[aria-label="How to use it"]'), null, "there is only one way");
  await submit(document);
  assert.deepEqual(calls.pool, [["add", "claude"]]);
});

// tools-and-accounts FR-023: choosing the key is the person's choice, and that
// gwt uses it by itself is said there in one line.
test("an API key is chosen by the person, who sees that gwt uses it by itself", async () => {
  const { document, click, button, calls } = await mount({ accounts: [claude()] }, { definitions: withKeys(), view: { name: "add", key: null } });
  await click(makerOf(document, "claude"));
  assert.doesNotMatch(document.body.textContent, /uses this account by itself/);
  await click(button("API key"));
  assert.match(document.body.textContent, /gwt uses this account by itself, also when your other accounts reach their limits\./);
  const key = document.querySelector('[name="key"]');
  assert.equal(key.getAttribute("type"), "password");
  key.value = " fixture-key ";
  await submit(document);
  assert.deepEqual(calls.pool, [["api-key", "claude", "fixture-key"]]);
});

// tools-and-accounts FR-015 to FR-018
test("a local model is looked at first, then added with one of its models", async () => {
  const { document, model, click, change, type, button, calls } = await mount({ accounts: [] }, { view: { name: "add", key: null } });
  await click(makerOf(document, "local"));
  assert.equal(button("Add").disabled, true);
  assert.equal(button("Check the connection").disabled, true);
  await type(document.querySelector('[name="address"]'), "http://192.168.0.20:1234");
  document.querySelector('[name="key"]').value = "fixture-key";
  await click(button("Check the connection"));
  assert.deepEqual(calls.server.at(-1), ["look", { address: "http://192.168.0.20:1234", key: "fixture-key" }]);
  const look = found => act(async () => model.update(state => ({ ...state, look: { address: "http://192.168.0.20:1234", checking: false, found: null, error: null, ...found } })));
  await look({ error: "The server did not answer." });
  assert.equal(document.querySelector('[role="alert"]').textContent, "The server did not answer.");
  await look({ found: { models: ["one", "two"], sends_in_clear: true, tools: [{ tool: "claude", name: "Claude Code", installed: true }, { tool: "codex", name: "Codex", installed: false }] } });
  assert.match(document.body.textContent, /not encrypted/);
  assert.match(document.body.textContent, /Tools that can use it: Claude Code, Codex \(not installed\)\./);
  await change(document.querySelector('[name="model"]'), "two");
  await submit(document);
  assert.deepEqual(calls.server.at(-1), ["add", { address: "http://192.168.0.20:1234", model: "two", key: "fixture-key" }]);
});

// tools-and-accounts FR-034
const ZAI = { id: "zai", name: "Z.ai", product: "GLM", tools: [{ tool: "claude", name: "Claude Code", installed: true }, { tool: "codex", name: "Codex", installed: false }] };

test("the key of another company needs no address, and a model of it is chosen", async () => {
  const definitions = { ...DEFAULT_DEFINITIONS, other_companies: [ZAI, { ...ZAI, id: "deepseek", name: "DeepSeek", product: "DeepSeek", refusal: "This computer keeps no keys." }] };
  const { document, model, click, change, type, button, calls } = await mount({ accounts: [] }, { definitions, view: { name: "add", key: null } });
  assert.equal(makerOf(document, "company:deepseek").disabled, true);
  assert.match(makerOf(document, "company:deepseek").textContent, /^DeepSeekThis computer keeps no keys\./);
  await click(makerOf(document, "company:zai"));
  assert.equal(document.querySelector("h1").textContent, "Add a Z.ai GLM account");
  assert.match(document.body.textContent, /Used by Claude Code, Codex\./);
  assert.equal(document.querySelector('[name="address"]'), null);
  assert.deepEqual([button("Check the key").disabled, button("Add").disabled], [true, true]);
  document.querySelector('[name="key"]').value = "fixture-key";
  await type(document.querySelector('[name="key"]'), "fixture-key");
  await click(button("Check the key"));
  assert.deepEqual(calls.server.at(-1), ["look", { company: "zai", key: "fixture-key" }]);
  const look = found => act(async () => model.update(state => ({ ...state, look: { address: "", company: "zai", checking: false, found: null, error: null, ...found } })));
  await look({ found: { tools: ZAI.tools } });
  assert.match(document.body.textContent, /Z\.ai did not list its models, so gwt cannot tell whether it accepts this key/);
  assert.doesNotMatch(document.body.textContent, /accepts this key$/m);
  assert.match(document.body.textContent, /gwt cannot tell how strong these models are/);
  assert.doesNotMatch(document.body.textContent, /uses this account by itself/);
  await look({ found: { models: ["glm-5.3", "glm-5.4"], tools: ZAI.tools, starts_with: ["glm-5.3"] } });
  assert.match(document.body.textContent, /Z\.ai accepts this key/);
  // tools-and-accounts FR-043: that is said, and nothing is asked.
  assert.match(document.body.textContent, /gwt uses this account by itself, also when your other accounts reach their limits\./);
  assert.equal(document.querySelector('input[type="radio"]'), null);
  assert.match(document.body.textContent, /Work that gwt starts by itself uses glm-5\.3, on tasks it is strong enough for\. The Project Manager does not use this account\. When a task moves here .* in a new conversation .* goes to Z\.ai\./);
  await change(document.querySelector('[name="model"]'), "glm-5.4");
  await submit(document);
  assert.deepEqual(calls.server.at(-1), ["add", { company: "zai", model: "glm-5.4", key: "fixture-key" }]);
});

test("a key of another company is replaced, not taken away", async () => {
  const server = { id: "model-server-2", name: "Z.ai …9c1d", address: "", company: ZAI, model: "glm-5.4", models: ["glm-5.4"], key_end: "9c1d", tools: ZAI.tools };
  const { document, click, button } = await mount({ accounts: [] }, { definitions: { ...DEFAULT_DEFINITIONS, model_servers: [server] }, view: detail("model-server-2") });
  assert.equal(document.querySelector("h1").textContent, "API key ••••9c1d");
  assert.match(document.body.textContent, /API key of Z\.ai/);
  assert.match(document.body.textContent, /cannot tell how strong these models are/);
  assert.ok(document.querySelector('[aria-label="Usage and limits"]'));
  assert.doesNotMatch(document.body.textContent, /Address/);
  assert.ok(button("Replace"));
  assert.equal([...document.querySelectorAll("button")].some(item => item.textContent === "Remove"), false);
  await click(button("Delete…"));
  assert.match(document.body.textContent, /It stays valid at Z\.ai until you delete it there/);
});

test("a local model's key, model and name change on its own page", async () => {
  const server = { id: "model-server-1", name: "192.168.0.20:1234", address: "http://192.168.0.20:1234", model: "one", models: ["one", "two"], key_end: "9c1d", tools: [], not_ready: null };
  const { document, change, click, button, calls } = await mount({ accounts: [] }, { definitions: { ...DEFAULT_DEFINITIONS, model_servers: [server] }, view: detail("model-server-1") });
  assert.match(document.body.textContent, /••••9c1d/);
  assert.match(document.body.textContent, /No tool of gwt can use this server/);
  await change(document.querySelector('[name="model"]'), "two");
  await act(async () => document.querySelector('form[aria-label="Model"]').dispatchEvent(new document.defaultView.Event("submit", { bubbles: true, cancelable: true })));
  await click(button("Read the list again"));
  await click(button("Remove"));
  await click(button("Delete…"));
  await click(button("Delete"));
  assert.deepEqual(calls.server, ["choose_model", "refresh", "set_key", "delete"].map(kind =>
    ["change", { kind, id: "model-server-1", ...(kind === "choose_model" && { model: "two" }) }]));
});

test("another tool takes the plan of an account from its details", async () => {
  const own = await mount({ accounts: [claude()] }, { view: detail("claude") });
  const section = own.document.querySelector('[aria-label="Other tools on this plan"]');
  assert.match(section.textContent, /Hermes Agent.*only in its own apps/);
  assert.equal(section.querySelector("button"), null);
  const { click, button, calls } = await mount({ accounts: [codex()] }, { view: detail("codex") });
  await click(button("Use this plan in OpenClaw"));
  assert.deepEqual(calls.added, [{ account_id: "codex", via_tool: "openclaw", name: "ChatGPT (OpenClaw)" }]);
  const shared = await mount({ accounts: [claude()] }, { definitions: definitionsOf(definition("claude"), hermes()), view: detail("claude") });
  assert.deepEqual([...shared.document.querySelectorAll('[aria-label="Other tools on this plan"] button')].map(item => item.getAttribute("aria-label")),
    ["Details for Hermes Agent"], "the account's own tool is not among the others");
});

// launch-profile-candidate-pool FR-4153
test("a mistake in a tool's settings file names the file, the line and the next step", async () => {
  const problem = { path: "/home/dev/.codex/config.toml", line: 12, reason: "It does not follow the TOML format." };
  const definitions = definitionsOf(definition("codex", { settings_problem: problem }));
  const { document, click, button, calls } = await mount({ accounts: [] }, { definitions });
  assert.match(rowOf(document, "codex").textContent, /Settings file needs a fix/);
  await click(rowOf(document, "codex").querySelector(".gwt-env__open"));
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
  assert.equal(document.querySelector("[data-later-projects]"), null);
  await click(makerOf(document, "claude"));
  assert.match(document.querySelector("[data-later-projects]").textContent, /^2 projects will use it/);
  assert.equal(document.querySelector("[data-later-projects] a").getAttribute("href"), "/p/a?view=settings");
});

test("Copilot takes a masked token instead of a sign-in terminal", async () => {
  const { document, click, calls } = await mount({ accounts: [] }, { view: { name: "add", key: null } });
  await click(makerOf(document, "gh"));
  const token = document.querySelector('[name="token"]');
  assert.equal(token.getAttribute("type"), "password");
  document.querySelector('[name="login"]').value = "octo";
  token.value = "fixture";
  document.querySelector("form.gwt-env__form").reset = () => {};
  await submit(document);
  assert.deepEqual(calls.pool, [["save-copilot", null, "octo", "fixture"]]);
});

// Issue #4777, agent-registry AC-027: Model, Skip permissions and Fast mode are
// not set on an environment. One saved here earlier is named and only cleared.
test("an environment offers no agent setting and only clears one saved earlier", async () => {
  const edit = async runtime => mount({ accounts: [claude()] }, { definitions: definitionsOf(definition("claude", { runtime })), view: detail("claude") });
  const runtime = document => document.querySelector('[aria-label="Runtime options"]');
  const clearButton = document => [...document.querySelectorAll("button")].find(item => item.textContent === "Clear saved options");
  const plain = await edit({ skip_permissions: false, fast_mode: false });
  assert.equal(runtime(plain.document), null, "nothing to set here");

  // AC-PERM5: the whole sentences, so the form cannot promise other launches.
  const scope = "gwt chooses the model and the speed now. These were saved here earlier and still apply to the tasks that start here.";
  const hints = document => [...runtime(document).querySelectorAll(".exec-env__hint")].map(item => item.textContent);
  const { document, click, calls } = await edit({ model: "claude-opus-4-8", skip_permissions: true, fast_mode: true, runtime_target: "Docker" });
  assert.equal(runtime(document).querySelector("input"), null, "a saved option is only cleared");
  assert.deepEqual(hints(document), [scope,
    "Saved here earlier: Model claude-opus-4-8, Skip permissions, Fast mode. The saved model is used instead of the one gwt would choose. Skip permissions counts only when gwt starts the task by itself."]);
  const modelOnly = await edit({ model: "opus", skip_permissions: false, fast_mode: false });
  assert.deepEqual(hints(modelOnly.document), [scope,
    "Saved here earlier: Model opus. The saved model is used instead of the one gwt would choose."]);
  await click(clearButton(document));
  assert.deepEqual(calls.updated, [
    ["claude", { runtime: { model: null, skip_permissions: false, fast_mode: false, runtime_target: "Docker" } }],
  ]);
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
test("an account sets its Windows shell, and only gives up a place it saved earlier", async () => {
  const edit = (environment, supported) => mount({ accounts: [claude()] }, {
    definitions: { ...definitionsOf(environment), windows_shell_supported: supported },
    view: { name: "detail", key: environment.id },
  });
  const field = (document, label) => [...document.querySelectorAll('[aria-label="Where it runs"] label')]
    .find(item => item.querySelector("span").textContent === label).querySelector("select");

  const own = await edit(definition("claude", { runtime: { model: "opus", skip_permissions: false, fast_mode: false, windows_shell: "power_shell_7" } }), true);
  const places = document => [...document.querySelectorAll('[aria-label="Where it runs"] label')].map(item => item.querySelector("span").textContent);
  // runtime-environment-model FR-042: each project says where its tasks run.
  assert.deepEqual(places(own.document), ["Windows shell"]);
  assert.equal(field(own.document, "Windows shell").value, "power_shell_7");
  assert.equal(own.document.querySelector("[data-runs-on-earlier]"), null);
  const unset = await edit(definition("claude", { runtime: { model: "opus", skip_permissions: false, fast_mode: false } }), true);
  await unset.change(field(unset.document, "Windows shell"), "power_shell_7");
  assert.deepEqual(unset.calls.updated, [["claude", { runtime: {
    model: "opus", skip_permissions: false, fast_mode: false, windows_shell: "power_shell_7",
  } }]]);

  const via = await edit(hermes({ runtime: { runtime_target: "Docker" } }), false);
  assert.equal(field(via.document, "Windows shell").disabled, true, "only Windows has these shells");
  const hints = document => [...document.querySelectorAll('[aria-label="Where it runs"] .exec-env__hint')].map(item => item.textContent);
  // AC-RUN5: the whole sentences, so the form cannot promise other launches.
  const scope = "For the tasks that gwt starts by itself. When you start one by hand, you choose there. "
    + "Whether they run on this computer or in Docker is chosen for each project, in its settings.";
  assert.deepEqual(hints(own.document), [scope,
    "Windows shell is used when a task runs on this computer itself. Not set keeps what each project saved earlier, or the default shell."]);
  assert.deepEqual(hints(via.document), [scope,
    "Saved here earlier: runs on Docker. It still applies in the projects that have not chosen.",
    "Windows shell can be changed only on Windows."]);
  await via.click(via.button("Clear saved place"));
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
  assert.match(dialog.textContent, /gwt could not tell whether these use it.*Hermes review/s);
  assert.deepEqual(calls.deleted, []);
  await click(remove());
  assert.deepEqual(calls.deleted, ["claude:hermes"]);

  const pooled = await mount({ accounts: [claude()] }, { definitions: withSecond(definition("claude")), view: detail("claude-2") });
  const last = () => [...pooled.document.querySelectorAll("button")].filter(item => item.textContent === "Delete").at(-1);
  await pooled.click(last());
  await pooled.click(last());
  assert.deepEqual(pooled.calls.pool, [["delete", "claude-2"]]);
});

// runtime-environment-model FR-033, tools-and-accounts FR-023.
test("deleting an account says that its key or sign-in leaves this computer", async () => {
  const goes = async second => {
    const definitions = withSecond(definition("claude"));
    definitions.accounts = definitions.accounts.map(account => account.id === "claude-2" ? { ...account, ...second } : account);
    const { document, click } = await mount({ accounts: [claude()] }, { definitions, view: detail("claude-2") });
    await click([...document.querySelectorAll("button")].filter(item => item.textContent === "Delete").at(-1));
    return document.querySelector("[data-what-goes]").textContent;
  };
  assert.equal(await goes({}), "gwt stops using this sign-in, in every tool that uses the same plan, and deletes it from this computer once no task uses it. To end it at Anthropic too, remove the Claude Code sign-in on claude.ai under Settings > Account.");
  assert.equal(await goes({ key_end: "4f2a" }), "gwt deletes this key from this computer once no task uses it. It stays valid at Anthropic until you delete it there.");
});

// multi-account-pool-proxy AC-008: nobody tells what is left, but the tool's own logs say what was used.
test("an account whose limits are unknown still shows what it used", async () => {
  const unknown = { ...claude(), state: { kind: "unknown", reason: "no official usage source" }, windows: [] };
  const breakdown = { input: 60, output: 7, cached: 40 };
  const asked = { definitions: definitionsOf(definition("claude")), view: detail("claude") };
  const { document } = await mount({ accounts: [unknown] }, { ...asked, consumption: { provider: "claude_code", today: breakdown, this_week: breakdown, days: [], partial: true } });
  const section = document.querySelector('[aria-label="Usage and limits"]');
  assert.match(section.textContent, /^Usage and limitsClaude Code does not say how much is left\. gwt notices a limit only when a session reaches it\./);
  assert.deepEqual([...section.querySelectorAll("[data-tokens-used] .op-usage-cgrid__num")].map(item => item.textContent), ["60+", "7+", "40+", "60+", "7+", "40+"]);
  const silent = await mount({ accounts: [unknown] }, asked);
  assert.equal(silent.document.querySelector("[data-tokens-used]"), null);
  assert.match(silent.document.body.textContent, /Usage unknown \(no official usage source\)\. gwt notices/);
});

test("a refused request is shown where it was made", async () => {
  const { document } = await mount({ accounts: [claude()] }, { view: detail("claude"), extra: { error: "This tool and account no longer exist here." } });
  assert.equal(document.querySelector('[role="alert"]').textContent, "This tool and account no longer exist here.");
});

test("a task can go on with each other account", async () => {
  const definitions = { ...withSecond(definition("claude")), active_sessions: [
    { id: "w1", title: "Fix the parser", is_pm: false, execution_account: { account_id: "claude" }, other_account_ids: ["claude-2", "claude-3"], account_switches: [{ at: "t", from: "claude-2", to: "claude", reason: "rate_limit" }] },
  ] };
  const { document, click, button, calls } = await mount({ accounts: [claude()] }, { definitions });
  assert.match(document.querySelector("[data-account-session]").textContent, /Using Claude work@example\.test.*Claude Code 2 → Claude work@example\.test \(rate limit\)/s);
  await click(button("Go on with Claude Code 2"));
  await click(button("Go on with claude-3"));
  assert.deepEqual(calls.pool, [["resume", "w1", "claude-2"], ["resume", "w1", "claude-3"]]);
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

// tools-and-accounts FR-028 and FR-029: the tools beside the accounts.
const toolCatalog = (extra = {}) => ({
  autoUpdate: false, maintenanceByAgent: {}, agents: [
    ...agents.map(agent => ({ ...agent, available_version: "0.165.0" })),
    { id: "opencode", name: "OpenCode", installed: false, install: { command: "npm install -g opencode-ai", source: "npm", may_edit_shell_startup: false } },
  ], ...extra,
});
const mountTools = async (shown, view = { name: "tools", key: null }, extra = {}) => {
  const known = definitionsOf(definition("claude"), definition("codex"));
  const rows = connectionRows(known, accountPools(known, accountRows({ accounts: [] })), environmentRows(known, { accounts: [] }, agents));
  return mount({ accounts: [] }, { definitions: known, view, extra: {
    tools: toolRows(toolCatalog(extra), accountColumn(known, rows), [{ id: "codex", tool: "codex" }], shown),
    toolsLoaded: true, autoUpdate: false, toolsError: "",
  } });
};

test("the tools are rows with a name and buttons, and a press opens the rest", async () => {
  const { document, click, button, calls } = await mountTools({ accounts: "claude" });
  assert.equal(document.querySelector("h1").textContent, "Tools");
  assert.equal(document.querySelector('[data-tool-section="tools"]').getAttribute("aria-current"), "page");
  const row = id => document.querySelector(`[data-setup-check="${id}"]`);
  assert.equal(row("opencode").querySelector(".gwt-initial__row").textContent, "OpenCodeInstall");
  assert.equal(row("codex").querySelector(".gwt-initial__row").textContent, "Codex1 accountUpdateAdd account");
  await click(button("Install: OpenCode"));
  await click(button("Add account: Codex"));
  await click(button("Details for Codex"));
  await click(row("claude").querySelector(".gwt-initial__accounts button"));
  const auto = document.querySelector(".settings-toggle input");
  await act(async () => auto[Object.keys(auto).find(key => key.startsWith("__reactProps"))].onChange({ target: { checked: true } }));
  assert.deepEqual(calls.tools, [["plan", "opencode"], ["addAccount", "codex"], ["open", "codex"], ["account", "claude"], ["auto", true]]);
});

const press = (input, target = {}) => act(async () => input[Object.keys(input).find(key => key.startsWith("__reactProps"))].onChange({ target }));

test("FR-039: a tool's details choose its own automatic update, and the list says which tools have one", async () => {
  const own = { agents: [{ ...agents[0], auto_update_refusal: "Claude Code updates itself." }, { ...agents[1], auto_update: false }] };
  const { document, calls } = await mountTools({}, { name: "tool", key: "codex" }, own);
  const ways = [...document.querySelectorAll('[role="radiogroup"] label')];
  assert.deepEqual(ways.map(way => [way.querySelector("b").textContent, way.querySelector("input").checked]), [
    ["Same as all tools", false], ["Update when gwt starts", false], ["Do not update by itself", true],
  ]);
  assert.equal(document.querySelector(".settings-toggle"), null, "the choice for all tools is on the list");
  for (const way of ways) await press(way.querySelector("input"));
  assert.deepEqual(calls.tools, [["auto", null, "codex"], ["auto", true, "codex"], ["auto", false, "codex"]]);

  const fixed = await mountTools({}, { name: "tool", key: "claude" }, own);
  assert.match(fixed.document.body.textContent, /Claude Code updates itself\./);
  assert.equal(fixed.document.querySelector('[role="radiogroup"]'), null);

  const list = await mountTools({}, undefined, own);
  assert.deepEqual([...list.document.querySelectorAll(".gwt-tools__updates > div")].map(row => row.textContent), ["Always offCodex", "Not updated by gwtClaude Code"]);
});

test("FR-040: a person goes back to a version, stays on it, and lets it go", async () => {
  const at = (keep, id = "codex") => mountTools({}, { name: "tool", key: id }, { agents: [
    { ...agents[0], keep_refusal: "No way back." }, { ...agents[1], ...keep.agent }], versionsByAgent: keep.versions || {} });
  const start = await at({});
  await start.click(start.button("Choose a version"));
  assert.deepEqual(start.calls.tools, [["versions", "codex"]]);

  const listed = await at({ versions: { codex: { versions: [{ version: "0.160.0", published: "2026-10-01T00:00:00Z" }] } } });
  const use = () => listed.button("Use this version");
  assert.equal(use().disabled, true, "nothing is chosen yet");
  await press(listed.document.querySelector(".gwt-tools__versions select"), { value: "0.160.0" });
  await listed.click(use());
  assert.deepEqual(listed.calls.tools, [["keep", "codex", "0.160.0"]]);

  const kept = await at({ agent: { kept_version: toolVersion(agents[1].installed_version) } });
  assert.match(kept.document.body.textContent, /is not updated while gwt keeps/);
  assert.equal(kept.document.querySelector('[role="radiogroup"]'), null);
  await kept.click(kept.button("Stop keeping it"));
  assert.deepEqual(kept.calls.tools, [["keep", "codex", null]]);

  const gone = await at({ agent: { kept_version: "0.1.0" } });
  assert.match(gone.document.body.textContent, /gwt's copy of 0\.1\.0 is gone/);
  const refused = await at({}, "claude");
  assert.match(refused.document.body.textContent, /No way back\./);
});

test("FR-041: what goes is named before the switch to the official copy, and nothing is shown when that is the only one", async () => {
  const npm = { path: "/usr/local/bin/codex", version: "codex-cli 0.164.0", by: "npm", official: false, removal: "npm uninstall -g --prefix /usr/local @openai/codex" };
  const official = { path: "/Users/me/.local/bin/codex", version: "codex-cli 0.165.0", official: true };
  const install = { command: "curl -fsSL https://chatgpt.com/codex/install.sh | sh", source: "chatgpt.com" };
  const at = (copies, extra = {}) => mountTools({}, { name: "tool", key: "codex" }, { agents: [agents[0], { ...agents[1], copies, install, ...extra }] });
  const box = page => page.document.querySelector(".gwt-tools__copies");

  const one = await at([npm]);
  assert.match(box(one).textContent, /did not come from its maker's own installer\. gwt goes on updating it/);
  assert.match(box(one).textContent, /installer from chatgpt\.com.*then removes this one\./);
  assert.match(box(one).textContent, /sign-ins, settings and conversations stay/);
  assert.ok(box(one).textContent.includes(install.command) && box(one).textContent.includes(npm.removal));
  await one.click(one.button("Switch to the official one"));
  assert.deepEqual(one.calls.tools, [["official", "codex"]]);

  const two = await at([npm, official], { update_available: true });
  assert.match(box(two).textContent, /2 copies of Codex\. gwt uses the first, and updates none/);
  assert.match(box(two).textContent, /then removes this:\/usr\/local\/bin\/codexCommands/);
  assert.equal(two.button("Update"), undefined);

  const theirs = await at([{ ...npm, by_hand: true }]);
  assert.match(box(theirs).textContent, /removes nothing.*An administrator has to remove this one.*npm uninstall/);
  const unknown = await at([{ path: "/opt/codex", official: false }]);
  assert.match(box(unknown).textContent, /remove it yourself afterwards: \/opt\/codex/);
  assert.doesNotMatch(box(unknown).textContent, /goes on updating/);

  assert.equal(box(await at([])), null);
  const list = await mountTools({}, undefined, { agents: [{ ...agents[0], copies: [npm] }, { ...agents[1], copies: [npm, official] }] });
  const facts = [...list.document.querySelectorAll(".gwt-tools__updates > div")].map(row => row.textContent);
  assert.ok(facts.includes("Installed more than onceCodex") && facts.includes("Not its maker's installerClaude Code"), facts.join());
});

test("an update that failed while gwt started keeps its reason on the page", async () => {
  const failed = { ...agents[1], available_version: "0.180.0", update_failure: "gwt could not update it by itself. npm stopped with status 7." };
  const at = async more => (await mountTools({}, { name: "tool", key: "codex" }, { autoUpdate: true, agents: [{ ...failed, ...more }] })).document;
  const document = await at({});
  assert.equal(document.querySelector('[aria-label="Version"] [role="alert"]').textContent, failed.update_failure);
  assert.ok([...document.querySelectorAll('[aria-label="Version"] button')].some(button => button.textContent === "Update" && !button.disabled));
  // There the person decides first, or has turned automatic updates off.
  const copy = path => ({ path, official: false, version: "0.164.0", by: "npm" });
  for (const more of [{ kept_version: "0.164.0" }, { copies: [copy("/a/codex"), copy("/b/codex")] }, { auto_update: false }]) {
    assert.doesNotMatch((await at(more)).body.textContent, /could not update it by itself/);
  }
});

test("a tool's details never call an unknown version up to date", async () => {
  const extra = { agents: [{ ...agents[0], update_check_error: "The npm registry did not answer." }] };
  const { document, model, click, button } = await mountTools({}, { name: "tool", key: "claude" }, extra);
  assert.equal(document.querySelector("h1").textContent, "Claude Code");
  assert.match(document.body.textContent, /The npm registry did not answer\./);
  assert.doesNotMatch(document.body.textContent, /Up to date/);
  await click(button("← Tools"));
  assert.equal(model.read().view.name, "tools");
});
