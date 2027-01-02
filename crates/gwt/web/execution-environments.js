import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { planText } from "./initial-setup.js";
import { AGENT_TOOL_VIEWS } from "./agent-tools.js";
import { say, said } from "./say.js";

// "a or b", in the order they come.
const anyOf = names => names.reduce((list, name) => say`${list} or ${name}`);

// Issue #7648 (SPEC #7007 T-030): the Execution environments screen is the
// one place provider usage, reset times and limit state are shown. This
// module derives its rows from the provider usage snapshot (SPEC-2970) and
// the supported agent catalog (SPEC #5017); it never invents an account, a
// sign-in state or a pool member the backend did not report.

// SPEC #7347 FR-004: what a provider is called, its short label and its
// default account come from the backend's provider list (`providers` of the
// usage snapshot). Nothing here is keyed by a provider name, so a provider
// the backend adds is listed and drawn without changes to this module.
function providerDescriptor(providers, provider) {
  return (providers || []).find(descriptor => descriptor?.provider === provider) || null;
}

// The pool account a usage row belongs to (Issue #7841). A row from before
// accounts were pooled describes the provider's default account.
export function usagePoolAccountId(account, providers = []) {
  return account?.pool_account_id || providerDescriptor(providers, account?.provider)?.default_account_id || null;
}

const SIGN_IN = Object.freeze({
  signed_in: Object.freeze({ kind: "signed_in", label: say`Signed in` }),
  signed_out: Object.freeze({ kind: "signed_out", label: say`Not signed in` }),
  unknown: Object.freeze({ kind: "unknown", label: say`Sign-in unknown` }),
});

function usageProviderName(providers, provider) {
  return providerDescriptor(providers, provider)?.display_name || String(provider || say`Unknown`);
}

function usageWindowPercent(window) {
  const value = window?.used_percent;
  if (typeof value !== "number" &&
      !(typeof value === "string" && value.trim() !== "")) return null;
  const percent = Number(value);
  return Number.isFinite(percent) ? Math.max(0, Math.min(100, percent)) : null;
}

const readable = account => ["ok", "stale"].includes(account?.state?.kind);

// Model-specific weekly windows are sub-limits of the shared quota.
const SUB_LIMIT_WINDOWS = new Set(["opus_weekly", "sonnet_weekly", "fable_weekly"]);

// The window nearest its limit among the shared windows of a readable account.
function usageGoverningWindow(account) {
  if (!readable(account)) return null;
  let governing = null;
  for (const window of account.windows || []) {
    if (SUB_LIMIT_WINDOWS.has(window.kind)) continue;
    const percent = usageWindowPercent(window);
    if (percent == null) continue;
    if (!governing || percent > governing.percent) governing = { window, percent };
  }
  return governing;
}

function usageSummaryPercent(account) {
  return usageGoverningWindow(account)?.percent ?? null;
}

// Credits a full subscription falls back to (Codex reports them).
function creditStatus(account) {
  if (!account.credits || !readable(account)) return null;
  const full = (account.windows || []).some(window =>
    ["five_hour", "weekly"].includes(window.kind) && usageWindowPercent(window) === 100);
  return {
    active: full && account.credits.has_credits === true,
    exhausted: full && account.credits.has_credits === false,
  };
}

function usageDisplayLimitReached(account) {
  const credits = creditStatus(account);
  return Boolean(!credits?.active && (account.limit_reached || credits?.exhausted));
}

function usageSeverity(account) {
  if (usageDisplayLimitReached(account)) return "danger";
  if (creditStatus(account)?.active) return "normal";
  const percent = usageSummaryPercent(account);
  if (percent == null) return "";
  if (percent >= 95) return "danger";
  if (percent >= 80) return "warning";
  return "normal";
}

function creditBalance(credits) {
  if (credits.unlimited) return say`unlimited`;
  const known = Number.isFinite(credits.balance) && credits.balance >= 0;
  return say`${known ? credits.balance.toLocaleString("en-US", { maximumFractionDigits: 2 }) : "—"} credits`;
}

// What is known about the account's usage data. A degraded state is named
// instead of being shown as zero usage.
function accountStatus(account) {
  const state = account.state || {};
  switch (state.kind) {
    case "disabled":
      return { kind: "disabled", label: say`Usage collection is off` };
    case "no_data":
      return { kind: "no_data", label: say`No usage data yet` };
    case "unavailable":
      return { kind: "unavailable", label: state.reason ? say`Unavailable — ${said(state.reason)}` : say`Unavailable` };
    case "stale":
      return { kind: "stale", label: say`Last read ${Math.round((state.age_secs || 0) / 60)} min ago` };
    case "unknown":
      return { kind: "unknown", label: state.reason ? say`Usage unknown (${said(state.reason)})` : say`Usage unknown` };
    default:
      return { kind: "ok", label: say`Up to date` };
  }
}

// A limit gwt itself saw this account hit, kept even when the provider
// reports no usage (Issue #7841 AC-2).
function lastLimit(account) {
  const limit = account.last_limit;
  if (!limit?.detected_at) return null;
  return { detectedAt: limit.detected_at, resetsAt: limit.resets_at || null };
}

// One row per account the backend reported: its usage, reset and limit
// state, each read from the same snapshot. Rows are keyed by provider and
// pool account; a row from before accounts were pooled is the default one.
export function accountRows(snapshot, now = Date.now()) {
  const providers = snapshot?.providers || [];
  return (snapshot?.accounts || []).map(account => {
    const status = accountStatus(account);
    const credits = creditStatus(account);
    const governing = readable(account) ? usageGoverningWindow(account) : null;
    const limit = lastLimit(account);
    // A provider that reports usage decides its own limit state; without
    // usage, a limit gwt saw counts until the reset it announced.
    const limitPending = !readable(account) && limit?.resetsAt != null && Date.parse(limit.resetsAt) > now;
    const limitReached = usageDisplayLimitReached(account) || limitPending;
    let usage = null;
    if (credits?.active) usage = say`Using credits · ${creditBalance(account.credits)}`;
    else if (governing) usage = say`${Math.round(governing.percent)}% used`;
    return {
      provider: account.provider,
      poolAccountId: usagePoolAccountId(account, providers),
      name: usageProviderName(providers, account.provider),
      accountLabel: account.account_label || null,
      plan: account.plan || null,
      status,
      usage,
      usedPercent: credits?.active ? null : governing?.percent ?? null,
      resetsAt: governing?.window.resets_at || null,
      limitReached,
      lastLimit: limit,
      usingCredits: Boolean(credits?.active),
      // Issue #4777: what is left is shown per window, never as one number.
      windows: readable(account) ? account.windows || [] : [],
      credits: readable(account) && account.credits ? creditBalance(account.credits) : null,
      severity: limitPending ? "danger" : usageSeverity(account),
      collectionEnabled: status.kind !== "disabled",
    };
  });
}

// SPEC #7347 AC-1 / AC-2: one row per provider the backend lists, in its
// order, with the default account's usage. A provider whose usage cannot be
// read is listed as n/a with the reason, never hidden.
export function providerRows(snapshot, now = Date.now()) {
  const accounts = accountRows(snapshot, now);
  return (snapshot?.providers || []).map(descriptor => {
    const name = descriptor.display_name || descriptor.provider;
    const own = accounts.filter(row => row.provider === descriptor.provider);
    const account = own.find(row => row.poolAccountId === descriptor.default_account_id) || own[0] || null;
    const kind = account?.status.kind;
    const na = !account || kind === "unknown" || kind === "unavailable";
    let naReason = null;
    if (!account || kind === "unknown") {
      naReason = say`gwt has no way to read ${name} usage; its limits are unknown.`;
    } else if (kind === "unavailable") {
      const reason = snapshot.accounts[accounts.indexOf(account)].state?.reason;
      naReason = reason ? say`${name} usage could not be read (${said(reason)}); its limits are unknown.`
        : say`${name} usage could not be read; its limits are unknown.`;
    }
    return {
      provider: descriptor.provider,
      name,
      shortLabel: descriptor.short_label || name.slice(0, 2).toUpperCase(),
      account,
      na,
      naReason,
      usage: na ? say`n/a##usage` : account.usage || account.status.label,
      resetsAt: na ? null : account.resetsAt,
      severity: na ? "" : account.severity,
      limitReached: Boolean(account?.limitReached),
    };
  });
}

// Issue #7841: the registered accounts, one pool per tool in priority order,
// each joined with its own usage row. The first account is the one in use.
export function accountPools(view, usage) {
  const pools = [];
  const registered = Array.isArray(view?.pool_providers);
  const availableTools = new Set((view?.pool_providers || []).filter(option => !option.blocked_reason || option.one_account_here).map(option => option.tool));
  // A sign-in there replaces the one that is here (tools-and-accounts FR-048).
  const replaced = new Set((view?.pool_providers || []).filter(option => option.one_account_here).map(option => option.tool));
  for (const account of view?.accounts || []) {
    let pool = pools.find(candidate => candidate.tool === account.tool);
    if (!pool) {
      pool = { tool: account.tool, toolName: account.tool_name || account.tool, accounts: [] };
      pools.push(pool);
    }
    // Pool account ids are unique, so the account's own row is found by id.
    const row = usage.find(candidate => candidate.poolAccountId === account.id) || null;
    const signIn = SIGN_IN[account.sign_in] || SIGN_IN.unknown;
    const signedIn = signIn.kind === "signed_in";
    pool.accounts.push({
      id: account.id,
      name: account.name,
      tool: account.tool,
      provider: row?.provider || null,
      signIn,
      signInIdentity: account.sign_in_identity,
      registered,
      signedIn,
      replacesSignIn: signedIn && replaced.has(account.tool),
      managed: account.id !== account.tool,
      canSignIn: !account.sign_in_blocked_reason && availableTools.has(account.tool),
      deleteBlockedReason: said(account.delete_blocked_reason),
      deleteImpact: account.delete_impact,
      usage: row,
    });
  }
  for (const pool of pools) {
    const first = registered && pool.accounts.some(account => account.signIn.kind !== "unknown")
      ? pool.accounts.find(account => account.signedIn)
      : pool.accounts[0];
    pool.accounts.forEach((account, index) => {
      account.inUse = account === first;
      account.canUse = account.signedIn && index > 0;
    });
  }
  return pools;
}

// One row per execution environment the backend has defined (Issue #7741).
// Usage is the account's, so it is shown on the environment that runs the
// account's own tool; a tool that reads its own settings reports none. An
// account's own environment runs its pool: it shows the pool's size and the
// account in use (Issue #7841 AC-3).
export function environmentRows(view, snapshot, agents, now = Date.now()) {
  const usage = accountRows(snapshot, now);
  const pools = accountPools(view, usage);
  const accounts = view?.accounts || [];
  return (view?.environments || []).map(environment => {
    const registered = accounts.find(account => account.id === environment.account_id) || null;
    const pool = environment.kind === "set" ? pools.find(candidate => candidate.tool === registered?.tool) || null : null;
    const inUse = pool?.accounts.find(account => account.inUse) || null;
    const account = inUse?.usage || null;
    const agent = Array.isArray(agents)
      ? agents.find(candidate => candidate.id === environment.via_tool) || null : null;
    const availability = !environment.tool_installed ? "not_installed"
      : account?.limitReached ? "limit"
        : account && (account.status.kind === "ok" || account.status.kind === "stale") ? "available" : "unknown";
    return {
      id: environment.id,
      name: environment.name,
      kind: environment.kind,
      accountName: inUse?.name || environment.account_name,
      poolSize: pool ? pool.accounts.length : null,
      inUseAccountId: inUse?.id || null,
      usageProvider: account?.provider || null,
      via: environment.via_tool_name,
      viaTool: environment.via_tool,
      accountId: environment.account_id,
      installed: Boolean(environment.tool_installed),
      toolVersion: agent?.installed_version?.trim() || null,
      updateAvailable: Boolean(agent?.update_available && !agent.kept_version),
      availability,
      account,
      runtime: environment.runtime || {},
      deleteBlockedReason: said(environment.delete_blocked_reason) || null,
      readOnlyReason: said(environment.runtime_read_only_reason) || null,
      toolSettings: environment.tool_settings || null,
      settingsProblem: environment.settings_problem || null,
      projects: environment.projects || [],
      deleteImpact: environment.delete_impact,
    };
  });
}

// What a row says about whether it can be used now. The first reason wins.
function rowState({ environment, signIn, usage }) {
  if (!environment.installed) return { kind: "not_installed", label: say`Tool not installed` };
  if (environment.settingsProblem) return { kind: "settings", label: say`Settings file needs a fix` };
  if (signIn.kind === "signed_out") return { kind: "signed_out", label: say`Sign-in needed` };
  if (usage?.limitReached) return { kind: "limit", label: say`Limit reached` };
  if (usage?.usingCredits) return { kind: "credits", label: say`Using credits · ${usage.credits}` };
  if (!usage || !["ok", "stale"].includes(usage.status.kind)) {
    return { kind: "unknown", label: usage ? usage.status.label : say`Usage unknown` };
  }
  return { kind: "available", label: usage.status.kind === "stale" ? usage.status.label : "" };
}

// The screen's rows: one per tool and what it connects to. A tool with two
// sign-ins has two rows. They follow the machine's order, and the rows of one
// tool stay together because its sign-ins are tried one after another.
export function connectionRows(view, pools, environments) {
  const order = (view?.pm?.entries || []).map(entry => entry.environment_id);
  const place = environment => {
    const index = order.indexOf(environment.id);
    return index < 0 ? order.length : index;
  };
  const accounts = view?.accounts || [];
  const services = new Map(accounts.map(account => [account.id, account.service_name || account.tool_name]));
  const keys = new Set(accounts.filter(account => account.key_end).map(account => account.id));
  const groups = [...environments].sort((left, right) => place(left) - place(right));
  return groups.flatMap(environment => {
    const pool = environment.kind === "set"
      ? pools.find(candidate => candidate.tool === environment.viaTool) : null;
    const listed = order.includes(environment.id);
    const base = {
      environment,
      tool: environment.viaTool,
      toolName: environment.via,
      hookNote: hookNote(view, environment.viaTool),
      listed,
    };
    if (!pool) {
      const signIn = SIGN_IN.unknown;
      const service = services.get(environment.accountId) || environment.accountName;
      return [{
        ...base, id: environment.id, account: null, name: environment.name,
        connection: say`${service} plan, set up in ${environment.via}`, signIn, usage: null,
        state: rowState({ environment, signIn, usage: null }),
        deleteBlockedReason: environment.deleteBlockedReason, deleteImpact: environment.deleteImpact,
      }];
    }
    return pool.accounts.map(account => ({
      ...base, id: account.id, account,
      name: pool.accounts.length === 1 ? environment.name : account.name,
      connection: view?.accounts_found_on_a_key?.[account.id] != null ? pool.toolName : say`${services.get(account.id) || pool.toolName} sign-in`,
      signIn: account.signIn, usage: account.usage,
      state: rowState({ environment, signIn: account.signIn, usage: account.usage }),
      deleteBlockedReason: account.deleteBlockedReason, deleteImpact: account.deleteImpact,
      endsAt: account.tool === "claude" && view?.accounts_found_on_a_key?.[account.id] == null ? ENDS_AT_ANTHROPIC : null,
      keyMaker: keys.has(account.id) ? MAKERS[account.tool] || services.get(account.id) : null,
    }));
  });
}

// Where a sign-in that left this computer ends for good. Only Anthropic says
// how to end one of them (multi-account-pool-proxy FR-026).
const ENDS_AT_ANTHROPIC = say`To end it at Anthropic too, remove the Claude Code sign-in on claude.ai under Settings > Account.`;
// Who gives out the accounts of each tool.
const MAKERS = { claude: "Anthropic", codex: "OpenAI", grok: "xAI", gh: "GitHub", agy: "Google", muse: "Meta" };

// The maker's own page of what is left and what it costs. Only addresses the
// makers name themselves; the others have none here.
const PLAN_PAGES = {
  claude: { sign_in: "https://claude.ai/settings/usage", api_key: "https://platform.claude.com/cost" },
  codex: { sign_in: "https://chatgpt.com/codex/settings/usage" },
};

// A key that was on before the update costs no more by the update alone, until
// the person turns it off and on (tools-and-accounts FR-053).
const LAST_RESORT = say`Tasks start here only when nothing else has room, and running ones do not move here. Turn it off and on to use it like the others`;
const LAST_RESORT_IN_THE_LIST = say`Tasks use it only when nothing else has room`;
// One that somebody signed in to outside gwt (tools-and-accounts FR-051).
const FOUND_TEXT = say`Signed in outside gwt, so gwt uses it only after you turn it on`;

// Every account of this computer in the order of use, one row each, whatever
// its tool or its maker (tools-and-accounts FR-020). `rows` are the rows of
// `connectionRows`, `usage` those of `accountRows` for the keys of other
// companies; neither has one for a local model.
export function accountColumn(view, rows, usage = []) {
  const accounts = new Map((view?.accounts || []).map(account => [account.id, account]));
  const servers = new Map((view?.model_servers || []).map(server => [server.id, server]));
  const off = new Set(view?.accounts_off || []);
  const found = view?.accounts_found_on_a_key || {};
  const lastResorts = new Set(view?.accounts_only_new_work_takes || []);
  const outside = new Set(view?.accounts_found || []);
  const note = id => outside.has(id) && off.has(id) ? FOUND_TEXT : lastResorts.has(id) ? LAST_RESORT : "";
  const order = view?.account_order || [...accounts.keys(), ...servers.keys()];
  const column = order.flatMap(id => {
    const server = servers.get(id);
    if (server) return [serverRow(server, usage.find(item => item.poolAccountId === id) || null)];
    const account = accounts.get(id);
    const row = rows.find(item => item.id === id);
    if (!account || !row) return [];
    const named = account.given_name || null;
    const end = account.key_end || found[id];
    const who = end ? say`API key ••••${end}`
      : account.email || row.usage?.accountLabel || row.account?.signInIdentity || account.name;
    const maker = MAKERS[account.tool] || "";
    const product = account.key_end ? "API" : found[id] != null ? account.tool_name : account.service_name || account.tool_name;
    return [{
      id, kind: account.key_end ? "api_key" : "sign_in",
      maker: product.startsWith(maker) ? "" : maker, product, name: named || who, title: !named && (account.key_end || who === account.name) ? who : `${product} ${named || who}`, who, named,
      detail: [named ? who : "", outside.has(id) ? note(id) : lastResorts.has(id) ? LAST_RESORT_IN_THE_LIST : ""].filter(Boolean).join(" · "),
      note: note(id), addedOnPhone: account.added_on_phone || null,
      tools: toolsOf(view, account), usage: row.usage, state: row.state,
      canSignIn: row.state.kind === "signed_out" && Boolean(row.account?.canSignIn), signInTool: account.tool,
      planPage: found[id] != null ? null : PLAN_PAGES[account.tool]?.[account.key_end ? "api_key" : "sign_in"] || null,
    }];
  });
  // Two sign-ins of one person are told apart by the names gwt gave them
  // (tools-and-accounts FR-043).
  const twin = row => !row.server && !row.named && column.some(other => other !== row && other.title === row.title);
  const lastOn = column.filter(row => !row.server && !off.has(row.id)).length === 1;
  // The order is the Project Manager's (launch-resolver FR-038): an account
  // that it cannot use has no number.
  const forPm = row => !view?.pm_tools || !row.server && row.tools.some(tool => view.pm_tools.includes(tool.id));
  let number = 0;
  return column.map((row, index) => ({
    ...row, place: index + 1, number: forPm(row) ? (number += 1) : null, on: !off.has(row.id),
    detail: twin(row) ? [accounts.get(row.id).name, row.detail].filter(Boolean).join(" · ") : row.detail,
    onlyOne: lastOn && !row.server && !off.has(row.id),
    canMoveUp: index > 0, canMoveDown: index < column.length - 1,
  }));
}

function serverRow(server, usage) {
  const { company } = server;
  if (company) {
    const key = say`API key ••••${server.key_end || ""}`;
    const maker = company.product.startsWith(company.name) ? "" : company.name;
    return {
      ...serverState(server), ...companyState(server, usage), kind: "company", maker, product: company.product,
      name: server.given_name || key, title: `${company.product} ${server.given_name || key}`,
      detail: [server.given_name ? key : "", anyOf(server.starts_with?.length ? server.starts_with : [server.model])].filter(Boolean).join(" · "),
      usage,
    };
  }
  const host = server.address.replace(/^https?:\/\//, "");
  const named = server.name !== host;
  const about = [server.model, server.key_end ? say`API key ••••${server.key_end}` : ""].filter(Boolean).join(" · ");
  return {
    ...serverState(server), kind: "local", maker: "", product: say`Local model`,
    name: named ? server.name : host, title: say`Local model ${named ? server.name : host}`, detail: named ? [host, about].filter(Boolean).join(" · ") : about,
  };
}

// The key of another company takes work by itself (tools-and-accounts FR-042),
// unless gwt knows the strength of none of its models.
function companyState(server, usage) {
  if (server.not_ready || !server.starts_with?.length) return {};
  return { state: rowState({ environment: { installed: server.tools.some(tool => tool.installed) }, signIn: SIGN_IN.unknown, usage }) };
}

function serverState(server) {
  return {
    id: server.id, server,
    tools: server.tools.map(tool => ({ id: tool.tool, name: tool.name, installed: tool.installed })), usage: null,
    state: server.not_ready ? { kind: "settings", label: said(server.not_ready) } : { kind: "available", label: say`Used only when you choose it` },
    canSignIn: false,
  };
}

// The tool an account signs in to, and the others that use the same plan.
function toolsOf(view, account) {
  const environments = (view?.environments || []).filter(item => item.kind === "set"
    ? item.via_tool === account.tool : item.account_id === account.id);
  return environments.map(item => ({ id: item.via_tool, name: item.via_tool_name, installed: Boolean(item.tool_installed) }));
}

// The request that moves an account: the whole column as it is afterwards.
export function moveRequest(column, id, to) {
  const ids = column.map(row => row.id);
  const from = ids.indexOf(id);
  if (from < 0 || to < 0 || to >= ids.length || to === from) return null;
  ids.splice(to, 0, ...ids.splice(from, 1));
  return { kind: "set_account_order", account_ids: ids };
}

// Tools gwt's hooks do not reach run without its checks on commands.
const NO_HOOKS = say`gwt cannot stop a forbidden command in this tool.`;
const hookNote = (view, tool) => view?.tools_without_hooks?.includes(tool) ? NO_HOOKS : null;

// What can be added: every maker's accounts with the ways to use them, the keys
// of other companies, and a local model. A choice that is not available stays listed with its reason.
export function addChoices(view) {
  const choices = (view?.pool_providers || []).map(option => {
    const maker = MAKERS[option.tool] || "";
    const product = option.service_name || option.tool_name;
    return {
      id: option.tool, maker: product.startsWith(maker) ? "" : maker, product, tool: option.tool, toolName: option.tool_name,
      note: hookNote(view, option.tool), blockedReason: said(option.blocked_reason) || null,
      ways: [
        { kind: option.tool === "gh" ? "token" : "sign_in", label: say`Sign in` },
        ...(option.api_key ? [{ kind: "api_key", label: say`API key`, service: option.api_key.service, refusal: said(option.api_key.refusal) || null }] : []),
      ],
    };
  });
  const companies = (view?.other_companies || []).map(({ id, name, product, tools, refusal }) => ({
    id: `company:${id}`, company: id, maker: product.startsWith(name) ? "" : name, product, tool: null, toolName: tools.map(tool => tool.name).join(", "),
    blockedReason: said(refusal) || null, ways: [{ kind: "company", label: say`API key`, service: name }],
  }));
  return view ? [...choices, ...companies, { id: "local", maker: "", product: say`Local model`, toolName: "", blockedReason: null, ways: [{ kind: "local", label: say`Local model` }] }] : [];
}

// The version alone, without the name and the build a tool prints with it
// (Issue #5594).
export function toolVersion(value) {
  return value?.match(/(?:^|[\s(])v?(\d+\.\d+\.\d+(?:-[\da-z.-]+)?)(?:\+[\da-z.-]+)?(?=$|[\s)])/i)?.[1] || null;
}

// Every tool gwt supports, one row each (tools-and-accounts FR-028): its name
// and what can be done with it. `tools` is the state of `supported-agents.js`,
// `column` the rows of `accountColumn`; the row has the shape the first setup
// draws (`InitialSetup.jsx`).
// How a tool is updated by itself (FR-039): its own choice, or null for the
// one for all tools. Without `refusal` there is something to choose.
function autoUpdateOf(tools, agent) {
  const drafts = tools.toolAutoUpdateDrafts || {};
  const own = (agent.id in drafts ? drafts[agent.id] : agent.auto_update) ?? null;
  return { own, on: own ?? tools.autoUpdateDraft ?? tools.autoUpdate ?? false, refusal: said(agent.auto_update_refusal) || null };
}

// Which version the agents gwt starts use (FR-040). `kept` is the one kept,
// `lost` says that gwt's copy of it is gone.
function versionOf(tools, agent) {
  const kept = agent.kept_version || null;
  const { pending = false, versions = null, error = null } = tools.versionsByAgent?.[agent.id] || {};
  return { kept, lost: Boolean(kept) && toolVersion(agent.installed_version) !== kept, refusal: said(agent.keep_refusal) || null, reading: pending, choices: pending ? null : versions, error: said(error) };
}

// The copies of a tool that did not come from its maker's own way, or beside
// it (FR-041). null when the official one is alone, as it should be. `updates`
// says that gwt goes on updating the one that is there.
function copiesOf(agent) {
  const copies = agent.copies || [];
  if (!copies.length) return null;
  return {
    several: copies.length > 1, command: agent.install?.command || "", source: agent.install?.source || "", editsShell: Boolean(agent.install?.may_edit_shell_startup),
    updates: copies.length === 1 && copies[0].by === "npm" && !agent.auto_update_refusal,
    items: copies.map(copy => ({
      path: copy.path, official: copy.official, version: toolVersion(copy.version) || say`does not run`,
      way: copy.official ? say`its maker's installer` : copy.by || say`not known`, removal: copy.removal || "", byHand: Boolean(copy.by_hand),
    })),
  };
}

// Why the update at the start of gwt failed (FR-039). Where the person decides
// before the next one, that is what the details say, and where gwt updates
// nothing by itself, there is nothing to put right.
function updateFailureOf(tools, agent) {
  return agent.kept_version || (agent.copies || []).length > 1 || !autoUpdateOf(tools, agent).on ? null : agent.update_failure;
}

export function toolRows(tools, column, choices, shown = {}, { problems = {}, left = {} } = {}) {
  const busy = Object.values(tools?.maintenanceByAgent || {}).some(result => result.pending);
  return (tools?.agents || []).map(agent => {
    const result = tools.maintenanceByAgent?.[agent.id];
    const accounts = column.filter(row => row.tools.some(tool => tool.id === agent.id));
    const row = {
      id: agent.id, name: agent.name, state: agent.installed ? "ready" : "missing", detail: "", actions: [],
      opens: agent.installed, installed: agent.installed, version: toolVersion(agent.installed_version), latest: agent.available_version || null,
      latestError: said(agent.update_check_error) || null, upToDate: agent.up_to_date, updateAvailable: agent.update_available,
      items: accounts.map(({ id, title, name, state }) => ({ id, title, name, state })),
      canAdd: choices.some(choice => choice.tool === agent.id && !choice.blockedReason),
      error: result && !result.pending && result.success === false ? said(result.message)
        : agent.installed && !result?.pending ? problems[agent.id] || (!result && said(updateFailureOf(tools, agent))) || "" : "",
      left: (agent.installed && left[agent.id]) || null,
      autoUpdate: autoUpdateOf(tools, agent), keep: versionOf(tools, agent), copies: agent.installed ? copiesOf(agent) : null,
    };
    const act = (kind, label, primary = false, disabled = false) => row.actions.push({ kind, label, primary, disabled });
    if (result?.pending) return { ...row, busy: result.keep ? say`Changing the version` : result.official ? say`Switching to the official one` : agent.installed ? say`Updating` : say`Installing` };
    if (agent.installed) {
      if (agent.update_available && !agent.kept_version && !row.copies?.several) act("update", say`Update`, false, busy);
      if (accounts.length) {
        row.accounts = { label: accounts.length === 1 ? say`1 account` : say`${accounts.length} accounts`, open: shown.accounts === agent.id, names: row.items };
      }
      if (row.canAdd) act("addAccount", say`Add account`, !accounts.length);
      // What the person still has to do, such as the terminal's own PATH.
      if (result?.success) row.help = said(result.message);
      return row;
    }
    const { install: plan, needs_node: needsNode } = agent;
    const byHand = needsNode || !plan;
    if (shown.plan !== agent.id) {
      act("plan", row.error ? say`Try again` : byHand && !needsNode ? say`How to install` : say`Install`);
      if (row.error && plan) Object.assign(row, { command: plan.command, help: say`To install it yourself, run this in a terminal.` });
      return row;
    }
    act("cancelPlan", byHand ? say`Close` : say`Cancel`);
    if (needsNode) row.help = say`It needs Node.js, which is not installed. Install Node.js as nodejs.org describes, then open this again.`;
    else if (!plan) row.help = say`Its maker offers no command that installs it. Install it yourself.`;
    else {
      Object.assign(row, { command: plan.command, help: planText(plan) });
      act("install", say`Install now`, true, busy);
    }
    return row;
  });
}

const TOOL_VIEWS = ["tools", "tool", ...AGENT_TOOL_VIEWS];
const VIEWS = new Set(["environments", "detail", "add", ...TOOL_VIEWS]);
// Links from before sign-ins and environments became one list.
const FORMER_VIEWS = { accounts: "environments", account: "detail", edit: "detail" };

// Execution environments host. Rendered by the React surface
// `ExecutionEnvironments` (crates/gwt/web-react). The definitions come from
// the backend (`execution_environments`); the usage snapshot and the tool
// catalog stay owned by their models. This host only derives rows.
export function createExecutionEnvironments({
  document, projectUrl = null, taskUrl = null, usageModel, supportedAgents, getAccountUsage,
  toolActions, onSetUsageCollection, openLoginTerminal, loginEventModel, definitionsModel = null, projectHooks = null, agentTools = null, send = () => {}, scheduleFrame,
  phone = null, openLoginText = null,
}) {
  let definitions = null;
  let login = null;
  // Whether this screen is waiting for an answer to its own request.
  let pending = false;
  // The order the person made, shown until every move is answered.
  let order = null;
  let moves = 0;
  // Which tool shows its accounts, or how it is installed.
  let shown = {};
  const supportedAgentsModel = supportedAgents?.model;
  const derive = () => {
    const snapshot = usageModel.read();
    const agents = supportedAgentsModel?.read()?.agents ?? null;
    const accounts = accountRows(snapshot);
    const rows = connectionRows(definitions, accountPools(definitions, accounts), environmentRows(definitions, snapshot, agents));
    const column = accountColumn(definitions && order ? { ...definitions, account_order: order } : definitions, rows, accounts);
    const choices = addChoices(definitions);
    const tools = supportedAgentsModel?.read();
    const projects = (definitions?.project_accounts || []).map(project => ({
      id: project.project_key, title: project.title, same: project.same, accounts: project.accounts,
      later: project.takes_later, signInsOnly: Boolean(project.sign_ins_only),
      // The phone's settings of a project have no accounts in them.
      url: projectUrl && !phone ? `${projectUrl(project.project_key)}?view=project-settings` : null,
    }));
    return {
      loaded: definitions != null,
      definitions,
      rows,
      column,
      choices,
      tools: toolRows(tools, column, choices, shown, projectHooks?.store.read()),
      toolsLoaded: agents != null,
      autoUpdate: tools?.autoUpdateDraft ?? tools?.autoUpdate ?? false,
      toolsError: tools?.maintenanceByAgent?.[""]?.success === false ? said(tools.maintenanceByAgent[""].message) : "",
      projectAccounts: projects,
      laterProjects: projects.filter(project => project.later),
      activeSessions: (definitions?.active_sessions || []).map(session => ({ ...session,
        url: taskUrl && session.issue_number && session.project_key ? taskUrl(session.project_key, session.issue_number) : null })),
      providerUsage: providerRows(snapshot),
    };
  };
  const model = createUiStateStore({
    ...derive(), view: { name: "environments", key: null }, error: null, saving: false, saved: false, look: null,
  }, { scheduleFrame });
  const refresh = () => model.update(state => ({ ...state, ...derive() }));
  const releases = [usageModel.subscribe(state => state, refresh)];
  if (supportedAgentsModel) releases.push(supportedAgentsModel.subscribe(state => state, refresh));
  if (projectHooks) for (const part of ["problems", "left"]) releases.push(projectHooks.store.subscribe(state => state[part], refresh));
  // What to show once the pending request is answered.
  let afterSave = null;
  function open(requested = "environments", key = null) {
    const name = FORMER_VIEWS[requested] || requested;
    if (!VIEWS.has(name)) return;
    // The phone says itself that these are on the computer.
    if (phone && TOOL_VIEWS.includes(name)) return void phone.mayShow("tools");
    closeLogin(false);
    afterSave = null;
    if (AGENT_TOOL_VIEWS.includes(name)) agentTools?.request();
    if (TOOL_VIEWS.includes(name)) {
      if (!TOOL_VIEWS.includes(model.read().view.name)) {
        shown = {};
        send({ kind: "list_supported_agents" });
        projectHooks?.check();
      }
    }
    model.update(state => ({
      ...state, ...derive(), error: null, saved: false, look: null,
      view: { name, key: ["detail", "add", "tool"].includes(name) ? key : null },
    }));
  }
  function request(message, next = null) {
    afterSave = next;
    pending = true;
    model.update(state => ({ ...state, saving: true, saved: false, error: null }));
    if (send(message) === "unavailable") applyError(say`The connection is unavailable. Try again when it reconnects.`);
  }
  // `execution_environments`: the definitions after a read or a change.
  function applyView(view) {
    definitions = view;
    pending = false;
    moves = Math.max(0, moves - 1);
    if (!moves) order = null;
    const next = afterSave;
    afterSave = null;
    model.update(state => ({
      ...state, ...derive(), error: null, saved: state.saving, saving: false,
      login: state.login?.checking ? { ...state.login, checking: false } : state.login,
      view: next && state.saving ? next : state.view,
    }));
  }
  // `execution_environment_error`: the request was refused; say why in place.
  // A refusal of a request this screen did not send belongs elsewhere.
  function applyError(message) {
    if (!pending) return;
    pending = false;
    afterSave = null;
    moves = 0;
    order = null;
    model.update(state => ({ ...state, ...derive(), saving: false, saved: false, error: message }));
  }
  // `model_server_look`: what a server offers, before anything is saved.
  function applyLook(event) {
    model.update(state => (state.look && state.look.address === event.address && state.look.company === (event.company || null)
      ? { ...state, look: { ...state.look, checking: false, found: event.look || null, error: said(event.error) || null } } : state));
  }
  function applyLoginEvent(event) {
    if (event.kind === "pool_account_login_started") {
      if (container.hidden) {
        // A phone that comes back to it asks again once this screen is open.
        if (!phone) send({ kind: "close_pool_account_login", login_id: event.login_id });
        return;
      }
      const typed = login?.id === event.login_id ? login.typed : [];
      if (phone) login?.terminal?.dispose();
      login = { id: event.login_id, chunks: [], terminal: null, typed };
      if (phone && openLoginText) {
        const current = login;
        login.terminal = openLoginText(text => {
          if (login === current) model.update(state => ({ ...state, login: { ...state.login, text, typed: [...typed] } }));
        });
      }
      model.update(state => ({
        ...state, error: null, saving: false, view: state.view.name === "add" ? { name: "environments", key: null } : state.view,
        login: { id: event.login_id, accountId: event.account_id, finished: false, ...(phone && { text: "", typed }) },
      }));
      if (event.said_base64) login.terminal?.appendOutput(event.said_base64);
      return;
    }
    if (event.login_id !== login?.id) return;
    if (event.kind === "pool_account_login_output") {
      if (login.terminal) login.terminal.appendOutput(event.data_base64);
      else login.chunks.push(event.data_base64);
    } else if (event.kind === "pool_account_login_finished") {
      model.update(state => ({ ...state, login: { ...state.login, finished: true, away: false, checking: true, alreadyAdded: event.already_added } }));
      reload();
    }
  }
  function mountLoginTerminal(element, id) {
    if (!openLoginTerminal || login?.id !== id) return undefined;
    const current = login;
    const terminal = openLoginTerminal(element, data => {
      if (login === current && !model.read().login?.finished) send({ kind: "pool_account_login_input", login_id: id, data });
    });
    current.terminal = terminal;
    for (const chunk of current.chunks) terminal.appendOutput(chunk);
    current.chunks.length = 0;
    return () => {
      terminal.dispose();
      current.terminal = null;
    };
  }
  // What a person at a phone answers, as the terminal would send it. Enter
  // comes by itself: some tools take both at once for a pasted text.
  function answerLogin(words) {
    const current = login;
    if (!current) return;
    const type = data => {
      if (login === current && !model.read().login?.finished) send({ kind: "pool_account_login_input", login_id: current.id, data });
    };
    if (!words) return type("\r");
    // A number chooses from a list. Anything longer is not shown again.
    if (words.length > 3) current.typed.push(words);
    type(words);
    setTimeout(() => type("\r"), 100);
  }
  function closeLogin(refresh = true) {
    if (!login) return;
    const { id } = login;
    if (phone) login.terminal?.dispose();
    login = null;
    const finished = model.read().login?.finished;
    model.update(state => ({ ...state, login: null }));
    if (!finished) {
      send({ kind: "close_pool_account_login", login_id: id });
      if (refresh) reload();
    }
  }
  if (definitionsModel) {
    releases.push(definitionsModel.subscribe(state => state.view, view => { if (view) applyView(view); }));
    releases.push(definitionsModel.subscribe(state => state.look, look => { if (look) applyLook(look); }));
    releases.push(definitionsModel.subscribe(state => state.refusal, refusal => { if (refusal) applyError(said(refusal.message)); }));
  }
  const container = createDetachedIslandContainer(document);
  if (loginEventModel) releases.push(loginEventModel.subscribe(state => state, event => { if (event) applyLoginEvent(event); }));
  const island = mountIsland("execution-environments", container, {
    store: model, getAccountUsage, onNavigate: open, toolActions, onSetUsageCollection, agentTools: agentTools?.view,
    onTool: (kind, id) => {
      if (kind === "accounts") shown = { accounts: shown.accounts === id ? null : id };
      else if (kind === "plan") shown = { plan: id };
      else if (kind === "cancelPlan") shown = {};
      else if (kind === "addAccount") { open("add", id); return; }
      else if (kind === "account") { open("detail", id); return; }
      else if (kind === "open") { open("tool", id); return; }
      else {
        shown = {};
        supportedAgents.send({ kind: "maintain_supported_agent", agent_id: id, action: kind });
      }
      refresh();
    },
    onCopy: text => document.defaultView.navigator.clipboard?.writeText(text),
    onVersions: id => supportedAgents.send({ kind: "list_agent_versions", agent_id: id }),
    onUseOfficial: id => supportedAgents.send({ kind: "use_official_agent", agent_id: id }),
    onKeep: (id, version) => supportedAgents.send({ kind: "keep_agent_version", agent_id: id, version }),
    onAutoUpdate: (enabled, id = null) => supportedAgents.send({ kind: "set_agent_auto_update", ...(id && { agent_id: id }), enabled }),
    onCheckAgain: () => request({ kind: "get_execution_environments" }),
    onUpdate: (id, change) => request({ kind: "update_execution_environment", environment_id: id, ...change }),
    onDelete: id => request({ kind: "delete_execution_environment", environment_id: id, sure: true }, { name: "environments", key: null }),
    onMove: (id, to) => {
      const message = moveRequest(model.read().column, id, to);
      if (!message) return;
      order = message.account_ids;
      moves += 1;
      refresh();
      request(message);
    },
    onUse: (account_id, on) => request({ kind: "set_account_used", account_id, on }),
    onSaveApiKey: (tool, key) => request({ kind: "save_api_key_account", tool, key }, { name: "environments", key: null }),
    // The key is asked for again when the server is added: no state keeps it.
    onLook: ({ address = "", company = null, key }) => {
      model.update(state => ({ ...state, error: null, look: { address, company, checking: true, found: null, error: null } }));
      if (send({ kind: "model_server", action: { kind: "look", ...(company ? { company } : { address }), ...(key && { key }) } }) === "unavailable") {
        applyLook({ address, company, error: say`The connection is unavailable. Try again when it reconnects.` });
      }
    },
    onForgetLook: () => { if (model.read().look) model.update(state => ({ ...state, look: null })); },
    onAddServer: input => request({ kind: "model_server", action: { kind: "add", ...input } }, { name: "environments", key: null }),
    onChangeServer: action => request({ kind: "model_server", action, ...(action.kind === "delete" && { sure: true }) }, action.kind === "delete" ? { name: "environments", key: null } : null),
    onUseForPm: (id, used) => {
      const { rows } = model.read();
      const row = rows.find(item => item.id === id);
      if (!row) return;
      const listed = [...new Set(rows.filter(item => item.listed).map(item => item.environment.id))].filter(item => item !== row.environment.id);
      const environment_ids = used ? [...listed, row.environment.id] : listed;
      if (environment_ids.length) request({ kind: "set_pm_execution_environments", environment_ids });
    },
    onRename: (id, name) => {
      const row = model.read().rows.find(item => item.id === id);
      if (row?.account) request({ kind: "rename_pool_account", account_id: id, name });
      else if (row) request({ kind: "update_execution_environment", environment_id: row.environment.id, name });
    },
    onAddPoolAccount: tool => request({ kind: "add_pool_account", tool }),
    // Where it signs out the account that is here, the person was asked.
    onSignInPoolAccount: account_id => request({ kind: "sign_in_pool_account", account_id, sure: true }),
    onSaveCopilotAccount: (account_id, login, token) => request({ kind: "save_copilot_account", account_id, login, token }),
    onDeletePoolAccount: account_id => request({ kind: "delete_pool_account", account_id, sure: true }, { name: "environments", key: null }),
    onResumeNextPoolAccount: (id, account_id) => request({ kind: "resume_next_pool_account", id, account_id }),
    onMountLoginTerminal: mountLoginTerminal, onCloseLogin: () => closeLogin(), onPhone: Boolean(phone), onAnswerLogin: answerLogin,
  });
  function dispose() {
    closeLogin(false);
    for (const release of releases) release?.();
    island.unmount();
  }
  function reload() {
    pending = true;
    send({ kind: "get_execution_environments" });
  }
  function refreshVisibleAccounts() {
    if (!container.hidden && !pending && model.read().view.name === "environments") reload();
  }
  // An answer that was on its way when the connection dropped never comes.
  function reconnected() {
    if (AGENT_TOOL_VIEWS.includes(model.read().view.name)) agentTools?.request();
    // The answer brings all that the sign-in said, or that it is over.
    if (phone && login && !model.read().login?.finished) send({ kind: "pool_account_login_input", login_id: login.id, data: "" });
  }
  function connectionLost() {
    loginEventModel?.update(() => null);
    // A person at a phone leaves this page to sign in on another, and the
    // computer waits for them.
    if (phone && login) {
      pending = false;
      return void model.update(state => ({ ...state, login: { ...state.login, away: !state.login.finished } }));
    }
    if (login || pending) {
      const message = login
        ? say`The login terminal closed when the connection was lost.`
        : say`The connection was lost before the request was confirmed.`;
      login = null;
      pending = false;
      afterSave = null;
      moves = 0;
      order = null;
      model.update(state => ({ ...state, login: null, saving: false, error: message, look: null }));
    }
  }
  return { element: container, open, reload, refreshVisibleAccounts, closeLogin, reconnected, connectionLost, dispose };
}
