import test from "node:test";
import assert from "node:assert/strict";
import { accountPools, accountRows, environmentRows, providerRows, toolRows, toolVersion, usagePoolAccountId, accountColumn, addChoices, connectionRows, moveRequest } from "../execution-environments.js";
import { NO_SUPPORTED_AGENTS, agentVersionsListed, createSupportedAgents, supportedAgentMaintained, supportedAgentsListed } from "../supported-agents.js";

// Issue #7648 (SPEC #7007 T-030): rows of the Execution environments screen
// are derived from the provider usage snapshot and the tool catalog.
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
// SPEC #7347: the backend's provider list, in display order.
const descriptor = (provider, display_name, short_label, acquisition, default_account_id) =>
  ({ provider, display_name, short_label, acquisition, default_account_id });
const PROVIDERS = [
  descriptor("claude_code", "Claude Code", "CC", "api", "claude"),
  descriptor("codex", "Codex", "CX", "cli_output", "codex"),
  descriptor("grok_build", "Grok Build", "GB", "none", "grok"),
  descriptor("antigravity", "Antigravity CLI", "AG", "none", "agy"),
  descriptor("opencode", "OpenCode", "OC", "none", "opencode"),
  descriptor("openclaw", "OpenClaw", "OW", "none", "openclaw"),
  descriptor("hermes", "Hermes Agent", "HA", "none", "hermes"),
  descriptor("copilot", "GitHub Copilot", "GH", "none", "gh"),
  descriptor("muse_code", "Muse Code", "MC", "none", "muse"),
];
const agents = [
  { id: "claude", name: "Claude Code", installed: true, installed_version: "2.1.3", update_available: false },
  { id: "codex", name: "Codex", installed: true, installed_version: "0.164.0", update_available: true },
];

// AC-2: usage, reset and limit state are read from the snapshot as reported.
test("account rows report the governing window's usage, reset and limit state", () => {
  const [row] = accountRows({ accounts: [claude()] });
  assert.equal(row.usage, "58% used", "model sub-limits do not govern the shared quota");
  assert.equal(row.resetsAt, RESET);
  assert.equal(row.limitReached, false);
  assert.equal(row.severity, "normal");

  const [limited] = accountRows({ accounts: [claude({ limit_reached: true })] });
  assert.equal(limited.limitReached, true);
  assert.equal(limited.severity, "danger");

  const [warn, danger] = accountRows({ accounts: [
    codex({ windows: [{ kind: "weekly", used_percent: 80 }] }),
    codex({ windows: [{ kind: "weekly", used_percent: 95 }] }),
  ] });
  assert.deepEqual([warn.severity, danger.severity], ["warning", "danger"]);
});

test("a degraded account names its state instead of showing zero usage", () => {
  const rows = accountRows({ accounts: [
    claude({ state: { kind: "disabled" }, windows: [] }),
    codex({ state: { kind: "no_data" }, windows: [] }),
    codex({ state: { kind: "unavailable", reason: "token expired" }, windows: [] }),
    codex({ state: { kind: "stale", age_secs: 600 } }),
    codex({ state: { kind: "unknown", reason: "No official usage source" }, windows: [] }),
  ] });
  assert.deepEqual(rows.map(row => row.usage), [null, null, null, "90% used", null]);
  assert.deepEqual(rows.map(row => row.status.label), [
    "Usage collection is off", "No usage data yet", "Unavailable — token expired", "Last read 10 min ago",
    "Usage unknown (No official usage source)",
  ]);
  assert.equal(rows[0].collectionEnabled, false);
});

test("a full Codex subscription distinguishes available credits from an exhausted limit", () => {
  const full = { windows: [{ kind: "weekly", used_percent: 100, resets_at: RESET }] };
  const [paying] = accountRows({ accounts: [codex({ ...full, credits: { has_credits: true, balance: 12.5 } })] });
  assert.equal(paying.usage, "Using credits · 12.5 credits");
  assert.equal(paying.usingCredits, true);
  assert.equal(paying.limitReached, false);
  const [out] = accountRows({ accounts: [codex({ ...full, credits: { has_credits: false, balance: 0 } })] });
  assert.equal(out.limitReached, true);
  assert.equal(out.usage, "100% used");
});

// Issue #7741: environments are the backend's definitions; usage belongs to
// the account and is shown on the environment that runs the account's own tool.
const definition = (id, extra = {}) => ({
  id, name: `${id} name`, kind: "set", account_id: id, account_name: `${id} account`,
  via_tool: id, via_tool_name: id === "claude" ? "Claude Code" : "Codex",
  runtime: {}, tool_installed: true, projects: [], ...extra,
});
const view = (...environments) => ({
  accounts: [{ id: "claude", tool: "claude", name: "Claude Code 1" }, { id: "codex", tool: "codex", name: "Codex 1" }],
  environments,
});
const NOW = Date.parse("2026-11-24T03:00:00Z");

test("an environment row joins its definition with the account's usage and the tool's version", () => {
  const snapshot = { providers: PROVIDERS, accounts: [claude({ limit_reached: true }), codex()] };
  const rows = environmentRows(view(definition("claude"), definition("codex")), snapshot, agents);
  assert.deepEqual(rows.map(row => [row.id, row.via, row.toolVersion, row.availability, row.usageProvider]), [
    ["claude", "Claude Code", "2.1.3", "limit", "claude_code"],
    ["codex", "Codex", "0.164.0", "available", "codex"],
  ]);
  assert.equal(rows[1].updateAvailable, true);
  assert.equal(rows[0].account.usage, "58% used");
  assert.deepEqual(environmentRows(null, snapshot, agents), [], "nothing is shown before the definitions arrive");
});

test("an environment keeps its row when its tool is missing or reports no usage", () => {
  const through = definition("claude:hermes", {
    kind: "via", account_id: "claude", via_tool: "hermes", via_tool_name: "Hermes Agent",
    runtime_read_only_reason: "Hermes Agent reads these from its own settings file.",
    tool_settings: { path: "/home/.hermes/config.yaml", values: [{ label: "Model", value: "glm-4.6" }] },
    projects: [{ project_root: "/p/alpha", title: "alpha", priority: 1 }],
  });
  const rows = environmentRows(
    view(definition("claude", { tool_installed: false, delete_blocked_reason: "Created with the account." }), through, definition("codex")),
    { accounts: [claude(), codex({ state: { kind: "no_data" }, windows: [] })] }, agents);
  assert.deepEqual(rows.map(row => row.availability), ["not_installed", "unknown", "unknown"]);
  assert.equal(rows[0].deleteBlockedReason, "Created with the account.");
  assert.equal(rows[1].account, null, "the account's usage is not repeated on another tool");
  assert.equal(rows[1].readOnlyReason, "Hermes Agent reads these from its own settings file.");
  assert.equal(rows[1].toolSettings.values[0].value, "glm-4.6");
  assert.deepEqual(rows[1].projects.map(project => project.title), ["alpha"]);
});

// Issue #7841 AC-1 / AC-4: rows are keyed by provider and pool account; a
// row from before accounts were pooled is the provider's default account,
// as the provider list names it (SPEC #7347 FR-004).
test("usage rows are keyed by pool account and old rows read as the default account", () => {
  assert.equal(usagePoolAccountId(claude(), PROVIDERS), "claude");
  assert.equal(usagePoolAccountId(codex(), PROVIDERS), "codex");
  assert.equal(usagePoolAccountId(claude({ pool_account_id: "claude-2" }), PROVIDERS), "claude-2");
  assert.equal(usagePoolAccountId({ provider: "copilot" }, PROVIDERS), "gh");
  assert.equal(usagePoolAccountId({ provider: "copilot" }), null, "no list, no guess");
});

// Issue #7841 AC-2: a tool without an official usage source says so, and a
// limit gwt saw stays visible until the reset it announced.
test("an account without an official usage source names the reason and keeps the last limit", () => {
  const grok = (last_limit) => ({
    provider: "grok_build", pool_account_id: "grok", state: { kind: "unknown", reason: "no official usage source" },
    windows: [], limit_reached: false, last_limit,
  });
  const [pending] = accountRows({ accounts: [grok({ detected_at: "2026-11-24T02:00:00Z", resets_at: "2026-11-24T06:00:00Z" })] }, NOW);
  assert.equal(pending.usage, null);
  assert.equal(pending.status.label, "Usage unknown (no official usage source)");
  assert.deepEqual(pending.lastLimit, { detectedAt: "2026-11-24T02:00:00Z", resetsAt: "2026-11-24T06:00:00Z" });
  assert.equal(pending.limitReached, true, "the announced reset has not come yet");
  const [reset] = accountRows({ accounts: [grok({ detected_at: "2026-11-24T00:00:00Z", resets_at: "2026-11-24T01:00:00Z" })] }, NOW);
  assert.equal(reset.limitReached, false);
  assert.equal(reset.lastLimit.resetsAt, "2026-11-24T01:00:00Z", "the last limit is still shown after its reset");
  const [readableLimit] = accountRows({ accounts: [codex({ last_limit: { detected_at: "2026-11-24T02:00:00Z", resets_at: "2026-11-24T06:00:00Z" } })] }, NOW);
  assert.equal(readableLimit.limitReached, false, "a provider that reports usage decides its own limit state");
});

// Issue #7841 AC-1: accounts are grouped into one pool per tool, in priority
// order, each joined with its own usage and sign-in state.
test("accounts form one pool per tool with their own usage and sign-in state", () => {
  const definitions = {
    accounts: [
      { id: "claude", tool: "claude", tool_name: "Claude Code", name: "Claude Code 1", sign_in: "signed_in" },
      { id: "codex", tool: "codex", tool_name: "Codex", name: "Codex 1", sign_in: "signed_in" },
      { id: "claude-2", tool: "claude", tool_name: "Claude Code", name: "Claude Code 2", sign_in: "signed_out" },
      { id: "agy", tool: "agy", tool_name: "Antigravity", name: "Antigravity 1", sign_in: "unknown" },
    ],
  };
  const usage = accountRows({ providers: PROVIDERS, accounts: [
    codex(), claude(), claude({ pool_account_id: "claude-2", account_label: "second@example.test", plan: "Pro" }),
  ] }, NOW);
  const pools = accountPools(definitions, usage);
  assert.deepEqual(pools.map(pool => [pool.tool, pool.toolName, pool.accounts.map(account => account.id)]), [
    ["claude", "Claude Code", ["claude", "claude-2"]],
    ["codex", "Codex", ["codex"]],
    ["agy", "Antigravity", ["agy"]],
  ]);
  const [first, second] = pools[0].accounts;
  assert.equal(first.inUse, true);
  assert.equal(second.inUse, false);
  assert.equal(first.usage.accountLabel, "work@example.test");
  assert.equal(second.usage.accountLabel, "second@example.test");
  assert.equal(second.usage.plan, "Pro");
  assert.deepEqual([first.signIn.label, second.signIn.label, pools[2].accounts[0].signIn.label],
    ["Signed in", "Not signed in", "Sign-in unknown"]);
  assert.equal(pools[2].accounts[0].usage, null, "no row is invented for an account the poller did not report");
});

// Issue #7841 AC-3: an account's own environment shows its pool's size and
// the account in use, with that account's usage.
test("an account's own environment shows the pool size and the account in use", () => {
  const definitions = {
    accounts: [
      { id: "claude-2", tool: "claude", name: "Claude Code 2" },
      { id: "claude", tool: "claude", name: "Claude Code 1" },
      { id: "codex", tool: "codex", name: "Codex 1" },
    ],
    environments: [definition("claude"), definition("codex")],
  };
  const snapshot = { providers: PROVIDERS, accounts: [claude({ limit_reached: true }), codex(), claude({ pool_account_id: "claude-2" })] };
  const [own, single] = environmentRows(definitions, snapshot, agents, NOW);
  assert.deepEqual([own.poolSize, own.accountName, own.inUseAccountId, own.availability], [2, "Claude Code 2", "claude-2", "available"]);
  assert.equal(own.account.poolAccountId, "claude-2", "usage is the account in use, not the provider's default");
  assert.deepEqual([single.poolSize, single.accountName], [1, "Codex 1"]);
});

// SPEC #7347 AC-1 / AC-2: every listed provider has a row, named and
// labelled as the backend lists it; one whose usage cannot be read says n/a
// and why, instead of being hidden.
test("provider rows list every provider and mark unreadable usage as n/a", () => {
  const unknown = { kind: "unknown", reason: "no official usage source" };
  const rows = providerRows({
    providers: PROVIDERS,
    accounts: [
      claude({ pool_account_id: "claude" }),
      claude({ pool_account_id: "claude-2", windows: [{ kind: "weekly", used_percent: 3 }] }),
      codex({ pool_account_id: "codex" }),
      { provider: "grok_build", pool_account_id: "grok", state: unknown, windows: [], limit_reached: false },
      { provider: "copilot", pool_account_id: "gh", state: { kind: "unavailable", reason: "timeout" }, windows: [], limit_reached: false },
    ],
  });
  assert.deepEqual(rows.map(row => [row.provider, row.name, row.shortLabel]),
    PROVIDERS.map(p => [p.provider, p.display_name, p.short_label]));
  const by = provider => rows.find(row => row.provider === provider);
  assert.equal(by("claude_code").usage, "58% used", "the default account's row");
  assert.equal(by("claude_code").na, false);
  assert.equal(by("codex").usage, "90% used");
  assert.equal(by("codex").severity, "warning");
  for (const provider of ["grok_build", "antigravity", "opencode", "openclaw", "hermes"]) {
    assert.equal(by(provider).na, true, provider);
    assert.equal(by(provider).usage, "n/a", provider);
    assert.match(by(provider).naReason, /no way to read .* usage/i, provider);
    assert.match(by(provider).naReason, /limits are unknown/i, provider);
  }
  assert.equal(by("copilot").na, true);
  assert.match(by("copilot").naReason, /could not be read \(timeout\)/);
  assert.match(by("copilot").naReason, /limits are unknown/i);
});

// SPEC #7347 AC-3: a provider the display has never heard of is listed and
// drawn from the backend's list alone.
test("a new provider is listed without display changes", () => {
  const rows = providerRows({
    providers: [...PROVIDERS, descriptor("test_dummy", "Test Dummy", "TD", "api", "dummy")],
    accounts: [{ provider: "test_dummy", pool_account_id: "dummy", state: { kind: "ok" }, limit_reached: false,
      windows: [{ kind: "five_hour", used_percent: 97, resets_at: RESET }] }],
  });
  const dummy = rows.at(-1);
  assert.deepEqual([dummy.name, dummy.shortLabel, dummy.usage, dummy.severity, dummy.na],
    ["Test Dummy", "TD", "97% used", "danger", false]);
  const [row] = accountRows({ providers: [descriptor("test_dummy", "Test Dummy", "TD", "api", "dummy")],
    accounts: [{ provider: "test_dummy", state: { kind: "ok" }, limit_reached: false, windows: [] }] });
  assert.equal(row.name, "Test Dummy");
  assert.equal(row.poolAccountId, "dummy");
});

const pooled = () => {
  const account = (id, tool, name, service_name) => ({ id, tool, name, service_name, tool_name: name.replace(/ \d$/, ""), sign_in: "signed_in" });
  const environment = (id, account_id, via_tool, kind = "set") => ({ id, name: id, kind, account_id, account_name: account_id, via_tool, via_tool_name: via_tool, tool_installed: true });
  const view = {
    accounts: [account("claude", "claude", "Claude Code 1", "Claude"), account("claude-2", "claude", "Claude Code 2", "Claude"), account("codex", "codex", "Codex 1", "ChatGPT")],
    environments: [environment("claude", "claude", "claude"), environment("codex", "codex", "codex"), environment("codex:hermes", "codex", "hermes", "via")],
    pm: { entries: ["codex", "claude"].map(environment_id => ({ environment_id })) },
    pool_providers: [{ tool: "claude", tool_name: "Claude Code", service_name: "Claude" }],
  };
  return { view, rows: connectionRows(view, accountPools(view, []), environmentRows(view, { accounts: [] }, null)) };
};

test("each sign-in and each other tool on its plan has its own details", () => {
  const { rows } = pooled();
  assert.deepEqual(rows.map(row => [row.id, row.name, row.connection, row.listed]), [
    ["codex", "codex", "ChatGPT sign-in", true],
    ["claude", "Claude Code 1", "Claude sign-in", true],
    ["claude-2", "Claude Code 2", "Claude sign-in", true],
    ["codex:hermes", "codex:hermes", "ChatGPT plan, set up in hermes", false],
  ]);
});

// tools-and-accounts FR-020 and FR-021
const inOrder = (extra = {}) => {
  const { view } = pooled();
  const server = {
    id: "model-server-1", name: "192.168.0.20:1234", address: "http://192.168.0.20:1234", model: "qwen3-coder", key_end: "9c1d",
    tools: [{ tool: "claude", name: "Claude Code", installed: true }], not_ready: null,
  };
  const key = { id: "claude-3", tool: "claude", name: "API key", tool_name: "Claude Code", service_name: "Claude", sign_in: "signed_in", key_end: "4f2a" };
  const whole = {
    ...view, accounts: [...view.accounts, key], model_servers: [server],
    account_order: ["claude", "codex", "claude-2", "claude-3", "model-server-1"], accounts_off: [], ...extra,
  };
  return { whole, column: accountColumn(whole, connectionRows(whole, accountPools(whole, []), environmentRows(whole, { accounts: [] }, null))) };
};

test("every account is one row in the order of use, whatever its tool or its maker", () => {
  const { column } = inOrder();
  assert.deepEqual(column.map(row => [row.place, row.id, row.maker, row.product, row.name, row.tools.map(tool => tool.id)]), [
    [1, "claude", "Anthropic", "Claude", "Claude Code 1", ["claude"]],
    [2, "codex", "OpenAI", "ChatGPT", "Codex 1", ["codex", "hermes"]],
    [3, "claude-2", "Anthropic", "Claude", "Claude Code 2", ["claude"]],
    [4, "claude-3", "Anthropic", "API", "API key ••••4f2a", ["claude"]],
    [5, "model-server-1", "", "Local model", "192.168.0.20:1234", ["claude"]],
  ]);
  assert.equal(column.at(-1).detail, "qwen3-coder · API key ••••9c1d");
  assert.deepEqual(column.map(row => [row.canMoveUp, row.canMoveDown]), [[false, true], [true, true], [true, true], [true, true], [true, false]]);
  assert.deepEqual(accountColumn(null, []), [], "nothing is shown before the backend answers");
});

// launch-resolver FR-038: the order is the Project Manager's
test("only the accounts the Project Manager uses are numbered", () => {
  const numbers = extra => inOrder(extra).column.map(row => [row.place, row.number]);
  assert.deepEqual(numbers({ pm_tools: ["claude"] }), [[1, 1], [2, null], [3, 2], [4, 3], [5, null]]);
  assert.deepEqual(numbers({ pm_tools: ["claude", "codex"] }).map(([, number]) => number), [1, 2, 3, 4, null]);
});

// tools-and-accounts FR-043
test("two sign-ins that look the same are told apart", () => {
  const { whole } = inOrder();
  const details = extra => {
    const accounts = whole.accounts.map(account => account.key_end ? account : { ...account, email: "dev@example.com", ...extra[account.id] });
    return inOrder({ accounts }).column.slice(0, 3).map(row => [row.title, row.detail]);
  };
  assert.deepEqual(details({}), [["Claude dev@example.com", "Claude Code 1"], ["ChatGPT dev@example.com", ""], ["Claude dev@example.com", "Claude Code 2"]]);
  assert.deepEqual(details({ claude: { given_name: "Night" } })[0], ["Claude Night", "dev@example.com"]);
  assert.deepEqual(details({ claude: { email: "team@example.com" } }).map(([, detail]) => detail), ["", "", ""]);
});

// tools-and-accounts FR-034, FR-042 to FR-044
test("a key of another company is a row of that company, used like the other accounts", () => {
  const { whole } = inOrder();
  const company = { id: "zai", name: "Z.ai", product: "GLM", tools: [] };
  const key = { id: "model-server-2", name: "Z.ai …77aa", address: "", company, key_end: "77aa", model: "glm-5.4", tools: [{ tool: "claude", name: "Claude Code", installed: true }] };
  const rowOf = server => inOrder({ model_servers: [...whole.model_servers, server], account_order: [...whole.account_order, server.id] }).column.at(-1);
  const row = rowOf(key);
  assert.deepEqual([row.maker, row.product, row.name, row.detail, row.title, row.state.label], ["Z.ai", "GLM", "API key ••••77aa", "glm-5.4", "GLM API key ••••77aa", "Used only when you choose it"], "gwt knows the strength of none of its models");
  const usage = [{ poolAccountId: key.id, status: { kind: "ok" }, limitReached: true }];
  const automatic = { ...key, starts_with: ["glm-5.3"] };
  const read = accountColumn({ ...whole, model_servers: [automatic], account_order: [key.id] }, [], usage)[0];
  assert.deepEqual([read.detail, read.state.label, read.usage], ["glm-5.3", "Limit reached", usage[0]]);
  const waiting = accountColumn({ ...whole, model_servers: [automatic], account_order: [key.id], accounts_off: [key.id] }, [])[0];
  assert.equal(waiting.on, false, "a key from an earlier gwt waits for the switch");
  const named = rowOf({ ...key, given_name: "Night", company: { ...company, name: "DeepSeek", product: "DeepSeek" }, not_ready: "Choose a model." });
  assert.deepEqual([named.maker, named.title, named.detail, named.state.label], ["", "DeepSeek Night", "API key ••••77aa · glm-5.4", "Choose a model."]);
  const choices = addChoices({ pool_providers: [], other_companies: [{ ...company, tools: key.tools }] });
  assert.deepEqual(choices.map(item => [item.id, item.maker, item.product, item.toolName, item.ways.map(way => way.kind)]),
    [["company:zai", "Z.ai", "GLM", "Claude Code", ["company"]], ["local", "", "Local model", "", ["local"]]]);
});

test("an account goes by its mail address, or by the name the person gave it", () => {
  const { whole } = inOrder();
  const accounts = whole.accounts.map(account => account.id === "claude" ? { ...account, email: "one@example.test" }
    : account.id === "claude-2" ? { ...account, email: "two@example.test", given_name: "Night work" } : account);
  const { column } = inOrder({ accounts });
  assert.deepEqual([column[0], column[2]].map(row => [row.name, row.detail]), [["one@example.test", ""], ["Night work", "two@example.test"]]);
  assert.deepEqual(column.map(row => row.title), ["Claude one@example.test", "Codex 1", "Claude Night work", "API key ••••4f2a", "Local model 192.168.0.20:1234"]);
});

// tools-and-accounts FR-036.
test("an account's own page has the tasks that use it, and names the account they go on with", async () => {
  const { parseHTML } = await import("linkedom");
  const { document, window } = parseHTML("<main></main>");
  Object.assign(globalThis, { document, window, requestAnimationFrame: run => setImmediate(run), cancelAnimationFrame: () => {} });
  const { createExecutionEnvironments } = await import("../execution-environments.js");
  const { createUiStateStore } = await import("../ui-state-store.js");
  const definitionsModel = createUiStateStore({ view: null, look: null, refusal: null });
  const settle = async () => { for (let turn = 0; turn < 20; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  const store = value => ({ read: () => value, subscribe: () => () => {} });
  const sent = [];
  const screen = createExecutionEnvironments({
    document, definitionsModel, usageModel: store({ providers: PROVIDERS, accounts: [] }), getAccountUsage: () => ({}), send: message => { sent.push(message); },
    taskUrl: (key, issue) => `/p/${key}?issue=${issue}`, scheduleFrame: run => run(),
  });
  const session = (id, account, next) => ({ id, title: `Task of ${id}`, is_pm: false, execution_account: { account_id: account }, account_switches: [], issue_number: 7, project_key: "0123456789abcdef", ...(next && { other_account_ids: [next] }) });
  definitionsModel.update(state => ({ ...state, view: { ...pooled().view, active_sessions: [session("one", "claude", "claude-2"), session("two", "codex", null)] } }));
  document.querySelector("main").append(screen.element);
  screen.open("detail", "claude");
  await settle();
  const rows = [...screen.element.querySelectorAll("[data-account-session]")];
  assert.deepEqual(rows.map(row => row.dataset.accountSession), ["one"], "only the tasks of this account");
  assert.equal(rows[0].querySelector("a").getAttribute("href"), "/p/0123456789abcdef?issue=7");
  const button = rows[0].querySelector("button");
  assert.match(button.textContent, /^Go on with .*Claude Code 2/);
  button.click();
  assert.deepEqual(sent.at(-1), { kind: "resume_next_pool_account", id: "one", account_id: "claude-2" });
  screen.open("detail", "codex");
  await settle();
  assert.match(screen.element.querySelector('[data-account-session="two"]').textContent, /No other account of this tool is signed in\./);
});

// mobile-remote-access AC-086 and AC-087.
test("a phone signs in with a link, a code and a field, and comes back to the same sign-in", async () => {
  const { parseHTML } = await import("linkedom");
  const { document, window } = parseHTML("<main></main>");
  Object.assign(globalThis, { document, window, requestAnimationFrame: run => setImmediate(run), cancelAnimationFrame: () => {} });
  const { createExecutionEnvironments } = await import("../execution-environments.js");
  const { createUiStateStore } = await import("../ui-state-store.js");
  const definitionsModel = createUiStateStore({ view: null, look: null, refusal: null });
  const loginEventModel = createUiStateStore(null);
  const settle = async (ms = 0) => { await new Promise(resolve => setTimeout(resolve, ms)); for (let turn = 0; turn < 20; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  const store = value => ({ read: () => value, subscribe: () => () => {} });
  const [sent, later] = [[], []];
  const openLoginText = onText => {
    let all = "";
    return { appendOutput: data => onText(all += atob(data)), dispose: () => {} };
  };
  const screen = createExecutionEnvironments({
    document, definitionsModel, loginEventModel, usageModel: store({ providers: PROVIDERS, accounts: [] }), getAccountUsage: () => ({}), send: message => { sent.push(message); },
    scheduleFrame: run => run(), phone: { mayShow: name => { later.push(name); return false; } }, openLoginText,
  });
  const view = pooled().view;
  definitionsModel.update(state => ({ ...state, view: { ...view, accounts: view.accounts.map(account => account.id === "codex" ? { ...account, added_on_phone: { phone: "My phone", at: "2027-01-01T12:00:00Z" } } : account) } }));
  document.querySelector("main").append(screen.element);
  screen.open("tools");
  assert.deepEqual(later, ["tools"], "the tools are on the computer");
  screen.open("detail", "codex");
  await settle();
  assert.match(screen.element.querySelector("[data-added-on-phone]").textContent, /^Added from the phone “My phone” on .*2027|^Added from the phone “My phone” on /);

  const tell = event => loginEventModel.update(() => event);
  tell({ kind: "pool_account_login_started", login_id: "l", account_id: "codex" });
  tell({ kind: "pool_account_login_output", login_id: "l", data_base64: btoa("Open https://auth.openai.com/codex/device\nand enter ABCD-12345") });
  await settle();
  const dialog = () => document.querySelector("[data-phone-login]");
  assert.equal(document.querySelector("[data-account-login-terminal]"), null, "no terminal on a phone");
  assert.equal(dialog().querySelector("[data-sign-in-page]").getAttribute("href"), "https://auth.openai.com/codex/device");
  assert.equal(dialog().querySelector("[data-sign-in-code]").textContent, "ABCD-12345");
  assert.match(dialog().querySelector("[data-otherwise]").textContent, /device code in ChatGPT.*API key/);

  // The person is on the maker's page, and the phone drops this connection.
  screen.connectionLost();
  await settle();
  assert.match(document.querySelector('[role="status"].exec-env__hint').textContent, /Connecting to the computer again/);
  screen.reconnected();
  assert.deepEqual(sent.at(-1), { kind: "pool_account_login_input", login_id: "l", data: "" });
  tell({ kind: "pool_account_login_started", login_id: "l", account_id: "codex", said_base64: btoa("Paste code here >") });
  await settle();
  assert.match(dialog().textContent, /Paste code here >/);

  const field = dialog().querySelector('[name="answer"]');
  field.value = "one-time#code";
  field.dispatchEvent(new window.Event("input", { bubbles: true }));
  await settle();
  dialog().querySelector("form").reset = () => { field.value = ""; };
  dialog().querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  await settle(200);
  assert.deepEqual(sent.slice(-2).map(message => message.data), ["one-time#code", "\r"]);
  assert.equal(field.value, "");
  tell({ kind: "pool_account_login_output", login_id: "l", data_base64: btoa(" one-time#code") });
  await settle();
  assert.doesNotMatch(dialog().textContent, /one-time#code/, "what was typed is not shown again");
  tell({ kind: "pool_account_login_finished", login_id: "l" });
  await settle();
  assert.equal(dialog().querySelector("form, a, [data-sign-in-code]"), null, "a sign-in that ended asks for nothing more");
  screen.dispose();
});

test("the text of a sign-in gives its links and its code", async () => {
  const { readLogin, terminalText } = await import("../login-text.js");
  const line = (text, isWrapped = false) => ({ isWrapped, translateToString: () => text });
  const lines = [line("Visit https://claude.com/cai/oauth/author"), line("ize?state=a", true), line(""), line(""), line("")];
  assert.equal(terminalText({ length: lines.length, getLine: index => lines[index] }), "Visit https://claude.com/cai/oauth/authorize?state=a");
  const long = `https://accounts.x.ai/oauth2/device?user_code=WXYZ-1234&${"a".repeat(80)}`;
  const { links, code, parts } = readLogin(`Go to ${long}.\nCode: WXYZ-1234 (https://docs.x.ai)`);
  assert.deepEqual(links.map(link => link.host), ["accounts.x.ai", "docs.x.ai"]);
  assert.equal(links[0].href, long);
  assert.equal(code, "WXYZ-1234");
  assert.equal(parts.map(part => part.text).join(""), "Go to accounts.x.ai/….\nCode: WXYZ-1234 (https://docs.x.ai)");
  assert.equal(readLogin("no ABCDE-1234-FGHI here").code, null);
});

// runtime-environment-model FR-042.
test("where tasks run is chosen on the project, and what an account kept from before can only be cleared", async () => {
  const { parseHTML } = await import("linkedom");
  const { document, window } = parseHTML("<main></main>");
  Object.assign(globalThis, { document, window, requestAnimationFrame: run => setImmediate(run), cancelAnimationFrame: () => {} });
  const { renderProjectExecutionEnvironments } = await import("../project-execution-environments.js");
  const { createExecutionEnvironments } = await import("../execution-environments.js");
  const { createUiStateStore } = await import("../ui-state-store.js");
  const settle = async () => { for (let turn = 0; turn < 20; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  const main = document.querySelector("main");
  const sent = [];
  const { view } = pooled();
  const show = async project => {
    renderProjectExecutionEnvironments(main, { send: message => sent.push(message), view: { ...view, project: { project_root: "/w", same: true, accounts: ["claude"], ...project } } });
    await settle();
    return main.querySelector('select[aria-label="Runs on"]');
  };
  const entries = [{ environment_id: "claude", tool: "claude", tool_name: "Claude Code", name: "Claude Code 1" }];
  assert.equal((await show({ entries, runs_on: "Docker" })).disabled, true, "nothing to run in");
  assert.match(main.querySelector("[data-runs-on-note]").textContent, /no Docker setup/);
  const place = await show({ entries, docker_services: ["app"], runs_on: "Host" });
  assert.deepEqual([place.disabled, place.value], [false, "Host"]);
  assert.equal(main.querySelector('[aria-label="Docker"]'), null, "its services wait until it runs there");
  // linkedom only reads the value of a select.
  Object.defineProperty(place, "value", { value: "Docker", configurable: true });
  place.dispatchEvent(new window.Event("change", { bubbles: true }));
  assert.deepEqual(sent.at(-1), { kind: "set_project_runs_on", target: "Docker" });
  delete place.value;
  await show({ entries, docker_services: ["app"], runs_on: "Docker" });
  assert.ok(main.querySelector('[aria-label="Docker service for Claude Code 1"]'));
  assert.equal((await show({ entries, docker_services: ["app"] })).value, "", "its accounts differ");

  const environments = view.environments.map(item => item.id === "claude" ? { ...item, runtime: { model: null, skip_permissions: false, fast_mode: false, runtime_target: "Docker" } } : item);
  const store = value => ({ read: () => value, subscribe: () => () => {} });
  const screen = createExecutionEnvironments({
    document, definitionsModel: createUiStateStore({ view: { ...view, environments }, look: null, refusal: null }), usageModel: store({ providers: PROVIDERS, accounts: [] }),
    getAccountUsage: () => ({}), send: message => { sent.push(message); }, scheduleFrame: run => run(),
  });
  main.replaceChildren(screen.element);
  screen.open("detail", "claude");
  await settle();
  assert.equal(screen.element.querySelector("[data-plan-page]").getAttribute("href"), "https://claude.ai/settings/usage");
  const earlier = screen.element.querySelector("[data-runs-on-earlier]");
  assert.match(earlier.textContent, /runs on Docker/);
  earlier.nextElementSibling.click();
  assert.equal(sent.at(-1).kind, "update_execution_environment");
  assert.equal(sent.at(-1).runtime.runtime_target ?? null, null);
});

test("the last account that can start work by itself stays on", () => {
  const { column } = inOrder({ accounts_off: ["codex", "claude-2", "claude-3"] });
  assert.deepEqual(column.map(row => [row.on, row.onlyOne]), [[true, true], [false, false], [false, false], [false, false], [true, false]],
    "a local model is used only when it is chosen, so it does not count");
});

// tools-and-accounts FR-008
test("a key gwt found is off until it is turned on, and says which key it is", () => {
  const row = extra => inOrder({ accounts_found_on_a_key: { codex: "9f3e" }, ...extra }).column.find(item => item.id === "codex");
  const read = extra => [row(extra).on, row(extra).title, row(extra).detail, row(extra).note];
  assert.deepEqual(read({ accounts_off: ["codex"] }), [false, "Codex API key ••••9f3e", "", ""]);
  assert.deepEqual(read(), [true, "Codex API key ••••9f3e", "", ""]);
  assert.equal(row({ accounts_found_on_a_key: { codex: "" } }).name, "Codex 1", "its key cannot be read");
  assert.match(row({ accounts_only_new_work_takes: ["codex"] }).note, /^Tasks start here only when nothing else has room/);
  assert.equal(row({ accounts_only_new_work_takes: ["codex"] }).detail, "Tasks use it only when nothing else has room");
  assert.deepEqual(inOrder({ accounts_found_on_a_key: { codex: "" }, accounts_off: ["codex", "claude-2", "claude-3"] }).column[0].onlyOne, true);
});

// tools-and-accounts FR-051
test("a sign-in that gwt only found says so until it is turned on", () => {
  const detail = extra => inOrder({ accounts_found: ["codex"], ...extra }).column.filter(row => row.id === "codex").map(row => [row.on, row.detail])[0];
  assert.deepEqual(detail({ accounts_off: ["codex"] }), [false, "Signed in outside gwt, so gwt uses it only after you turn it on"]);
  assert.deepEqual(detail(), [true, ""]);
});

test("a move sends the whole order", () => {
  const { column } = inOrder();
  assert.deepEqual(moveRequest(column, "claude-2", 0), { kind: "set_account_order", account_ids: ["claude-2", "claude", "codex", "claude-3", "model-server-1"] });
  assert.deepEqual(moveRequest(column, "claude", 4).account_ids, ["codex", "claude-2", "claude-3", "model-server-1", "claude"]);
  for (const [id, to] of [["claude", 0], ["claude", -1], ["claude", 5], ["gone", 1]]) assert.equal(moveRequest(column, id, to), null);
});

test("adding offers each maker with its ways, and a local model last", () => {
  const { view } = pooled();
  const pool_providers = [
    { ...view.pool_providers[0], api_key: { service: "Anthropic" } },
    { tool: "gh", tool_name: "GitHub Copilot", service_name: "GitHub Copilot" },
    { tool: "agy", tool_name: "Antigravity CLI", service_name: "Google", blocked_reason: "Install it first." },
  ];
  assert.deepEqual(addChoices({ ...view, pool_providers }).map(item => [item.maker, item.product, item.ways.map(way => way.kind), item.blockedReason]), [
    ["Anthropic", "Claude", ["sign_in", "api_key"], null],
    ["", "GitHub Copilot", ["token"], null],
    ["", "Google", ["sign_in"], "Install it first."],
    ["", "Local model", ["local"], null],
  ]);
  assert.deepEqual(addChoices(null), []);
});

test("a tool gwt's hooks do not reach says so where it is chosen and where it is shown", () => {
  const { view } = pooled();
  assert.ok(addChoices(view).every(choice => !choice.note));
  const id = view.environments[0].via_tool;
  const marked = { ...view, tools_without_hooks: [id] };
  const notes = addChoices(marked).filter(tool => tool.note).map(tool => tool.id);
  assert.ok(notes.every(tool => tool === id));
  const rows = connectionRows(marked, accountPools(marked, []), environmentRows(marked, { accounts: [] }, null));
  assert.deepEqual([...new Set(rows.filter(row => row.hookNote).map(row => row.tool))], [id]);
  assert.match(rows.find(row => row.hookNote).hookNote, /cannot stop a forbidden command/);
});

// tools-and-accounts FR-028: one row per tool, its name and its buttons only.
const plan = { command: "npm install -g opencode-ai", source: "npm", may_edit_shell_startup: false };
const catalog = {
  autoUpdate: false, maintenanceByAgent: {},
  agents: [
    { id: "claude", name: "Claude Code", installed: true, installed_version: "2.1.3", available_version: "2.1.3", up_to_date: true, update_available: false },
    { id: "codex", name: "Codex", installed: true, installed_version: "0.164.0", available_version: "0.165.0", up_to_date: false, update_available: true },
    { id: "opencode", name: "OpenCode", installed: false, install: plan },
    { id: "gh", name: "GitHub Copilot", installed: false, install: plan, needs_node: true },
    { id: "other", name: "Other CLI", installed: false },
  ],
};
const used = [{ id: "claude", title: "me@example.test", name: null, state: { kind: "available", label: "" }, tools: [{ id: "claude" }] }];
const canAdd = [{ id: "claude", tool: "claude" }, { id: "codex", tool: "codex" }];
const kinds = row => row.actions.map(action => action.kind);
const tool = (rows, id) => rows.find(row => row.id === id);

test("a tool's row holds its name and what can be done with it", () => {
  const rows = toolRows(catalog, used, canAdd);
  assert.deepEqual(rows.map(row => [row.name, row.accounts?.label ?? null, row.actions.map(action => action.label)]), [
    ["Claude Code", "1 account", ["Add account"]],
    ["Codex", null, ["Update", "Add account"]],
    ["OpenCode", null, ["Install"]],
    ["GitHub Copilot", null, ["Install"]],
    ["Other CLI", null, ["How to install"]],
  ]);
  assert.ok(rows.every(row => !row.help && !row.command && !row.error && !row.detail), "nothing else until a press");
  assert.deepEqual(tool(toolRows(catalog, used, canAdd, { accounts: "claude" }), "claude").accounts.names.map(item => item.title), ["me@example.test"]);
});

test("installing says what it does first, and offers no command that would fail", () => {
  const open = toolRows(catalog, used, canAdd, { plan: "opencode" });
  assert.deepEqual(kinds(tool(open, "opencode")), ["cancelPlan", "install"]);
  assert.equal(tool(open, "opencode").command, plan.command);
  assert.match(tool(open, "opencode").help, /It comes from npm\./);
  const node = tool(toolRows(catalog, used, canAdd, { plan: "gh" }), "gh");
  assert.deepEqual(kinds(node), ["cancelPlan"]);
  assert.match(node.help, /needs Node\.js/);
  assert.equal(node.command, undefined);
  const byHand = tool(toolRows(catalog, used, canAdd, { plan: "other" }), "other");
  assert.deepEqual(kinds(byHand), ["cancelPlan"]);
  assert.match(byHand.help, /Install it yourself\./);
});

test("FR-039: a tool follows the choice for all tools until it has its own", () => {
  const agents = catalog.agents.map(agent => agent.id === "codex" ? { ...agent, auto_update: false }
    : agent.id === "claude" ? { ...agent, auto_update_refusal: "Claude Code updates itself." } : agent);
  const of = (id, extra = {}) => tool(toolRows({ ...catalog, agents, ...extra }, used, canAdd), id).autoUpdate;
  assert.deepEqual(of("codex", { autoUpdate: true }), { own: false, on: false, refusal: null });
  assert.deepEqual(of("opencode", { autoUpdate: true }), { own: null, on: true, refusal: null });
  assert.deepEqual(of("opencode", { autoUpdate: true, autoUpdateDraft: false }), { own: null, on: false, refusal: null });
  assert.equal(of("claude").refusal, "Claude Code updates itself.");
  // A press shows before the answer, also when it takes the choice away.
  assert.equal(of("codex", { autoUpdate: true, toolAutoUpdateDrafts: { codex: null } }).own, null);
  assert.equal(of("codex", { toolAutoUpdateDrafts: { codex: true } }).own, true);
});

test("FR-040: a kept version is shown, and an update of it is only said", () => {
  const agents = catalog.agents.map(agent => agent.id === "codex" ? { ...agent, kept_version: "0.164.0" }
    : agent.id === "claude" ? { ...agent, keep_refusal: "No way back." } : agent);
  const of = (id, extra = {}) => tool(toolRows({ ...catalog, agents, ...extra }, used, canAdd), id);
  assert.equal(of("codex").keep.kept, "0.164.0");
  assert.equal(of("codex").keep.lost, false);
  assert.equal(of("codex").updateAvailable, true);
  assert.deepEqual(kinds(of("codex")), ["addAccount"], "no Update while it is kept");
  assert.equal(of("claude").keep.refusal, "No way back.");
  assert.equal(of("claude").keep.kept, null);
  const gone = catalog.agents.map(agent => agent.id === "codex" ? { ...agent, kept_version: "0.150.0" } : agent);
  assert.equal(tool(toolRows({ ...catalog, agents: gone }, used, canAdd), "codex").keep.lost, true);
  assert.equal(of("codex", { maintenanceByAgent: { codex: { pending: true, keep: true } } }).busy, "Changing the version");
});

test("FR-040: the versions to choose from are asked for, and old once one is kept", () => {
  let state = { ...NO_SUPPORTED_AGENTS };
  const sent = [];
  const model = { update: change => { state = change(state); }, read: () => state };
  const agents = createSupportedAgents({ send: message => sent.push(message), model });
  const read = () => toolRows({ ...state, agents: catalog.agents }, used, canAdd).find(row => row.id === "codex").keep;
  agents.send({ kind: "list_agent_versions", agent_id: "codex" });
  assert.equal(read().reading, true);
  model.update(current => agentVersionsListed(current, { agent_id: "codex", versions: [{ version: "0.163.0", published: "" }] }));
  assert.deepEqual([read().reading, read().choices.length], [false, 1]);
  agents.send({ kind: "keep_agent_version", agent_id: "codex", version: "0.163.0" });
  model.update(current => supportedAgentMaintained(current, { agent_id: "codex", pending: true, message: "" }));
  assert.equal(toolRows({ ...state, agents: catalog.agents }, used, canAdd).find(row => row.id === "codex").busy, "Changing the version");
  model.update(current => supportedAgentMaintained(current, { agent_id: "codex", pending: false, success: false, message: "No." }));
  assert.equal(read().choices.length, 1, "a failure leaves the choice");
  model.update(current => supportedAgentMaintained(current, { agent_id: "codex", pending: false, success: true, message: "" }));
  assert.equal(read().choices, null);
  agents.send({ kind: "list_agent_versions", agent_id: "codex" });
  model.update(current => supportedAgentsListed(current, { agents: catalog.agents }));
  assert.equal(read().reading, false, "an answer lost with the connection does not wait forever");
  assert.equal(sent.length, 3);
});

test("FR-041: two copies are not updated, and the switch says what it does", () => {
  const copies = [{ path: "/usr/local/bin/codex", version: "codex-cli 0.164.0", by: "npm", official: false }, { path: "/home/me/.local/bin/codex", official: true }];
  const agents = shown => catalog.agents.map(agent => agent.id === "codex" ? { ...agent, copies: shown } : agent);
  const of = (shown, extra = {}) => tool(toolRows({ ...catalog, agents: agents(shown), ...extra }, used, canAdd), "codex");
  assert.ok(kinds(of(copies.slice(0, 1))).includes("update"), "one goes on as it is");
  assert.equal(of(copies.slice(0, 1)).copies.updates, true);
  assert.ok(!kinds(of(copies)).includes("update"));
  assert.deepEqual(of(copies).copies.items.map(item => [item.version, item.way]), [["0.164.0", "npm"], ["does not run", "its maker's installer"]]);
  assert.equal(of([]).copies, null);

  let state = { ...NO_SUPPORTED_AGENTS };
  const sent = [];
  const model = { update: change => { state = change(state); }, read: () => state };
  createSupportedAgents({ send: message => sent.push(message), model }).send({ kind: "use_official_agent", agent_id: "codex" });
  model.update(current => supportedAgentMaintained(current, { agent_id: "codex", pending: true, message: "" }));
  assert.equal(of(copies, { maintenanceByAgent: state.maintenanceByAgent }).busy, "Switching to the official one");
  assert.deepEqual(sent, [{ kind: "use_official_agent", agent_id: "codex" }]);
});

test("what is left to do after an install, and what gwt could not repair, are said on the tool's row", () => {
  const maintenanceByAgent = { codex: { pending: false, success: true, message: "Installed Codex.\nAdd it to your terminal's PATH." } };
  const problems = { claude: "gwt cannot follow this tool in this project.", codex: "Later.", opencode: "Not installed, so nothing to follow." };
  const rows = toolRows({ ...catalog, maintenanceByAgent }, used, canAdd, {}, { problems });
  assert.match(tool(rows, "codex").help, /terminal's PATH/);
  assert.equal(tool(rows, "claude").error, problems.claude);
  assert.equal(tool(rows, "opencode").error, "");
  const failed = toolRows({ ...catalog, maintenanceByAgent: { claude: { pending: false, success: false, message: "In use." } } }, used, canAdd, {}, { problems });
  assert.equal(tool(failed, "claude").error, "In use.", "the answer to what was just pressed comes first");
});

test("Issue #5594: a version is shown without the name and the build beside it", () => {
  const shown = { "2.1.301 (Claude Code)": "2.1.301", "codex-cli 0.162.1": "0.162.1", "grok 1.0.46 (2765805b9442) [stable]": "1.0.46",
    "OpenClaw 2026.3.23-2 (7ffe7e4)": "2026.3.23-2", "Unknown (version unavailable)": null, "v1.2.3+build.5": "1.2.3" };
  for (const [raw, version] of Object.entries(shown)) assert.equal(toolVersion(raw), version, raw);
  assert.equal(toolVersion(null), null);
});

test("one tool is installed at a time and a failure stays on its row", () => {
  const pending = toolRows({ ...catalog, maintenanceByAgent: { opencode: { pending: true, message: "" } } }, used, canAdd, { plan: "opencode" });
  assert.equal(tool(pending, "opencode").busy, "Installing");
  assert.equal(tool(pending, "codex").actions.find(action => action.kind === "update").disabled, true);
  assert.equal(tool(pending, "codex").actions.find(action => action.kind === "addAccount").disabled, false, "adding an account does not wait");
  const failed = toolRows({ ...catalog, maintenanceByAgent: { opencode: { pending: false, success: false, message: "Registry unavailable." } } }, used, canAdd);
  assert.deepEqual(failed.filter(row => row.error).map(row => row.id), ["opencode"]);
  assert.equal(tool(failed, "opencode").actions[0].label, "Try again");
  assert.equal(tool(failed, "opencode").command, plan.command);
});
