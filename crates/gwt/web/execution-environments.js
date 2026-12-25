import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, createIslandContainer, mountIsland } from "./react/islands.js";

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
  signed_in: Object.freeze({ kind: "signed_in", label: "Signed in" }),
  signed_out: Object.freeze({ kind: "signed_out", label: "Not signed in" }),
  unknown: Object.freeze({ kind: "unknown", label: "Sign-in unknown" }),
});

function usageProviderName(providers, provider) {
  return providerDescriptor(providers, provider)?.display_name || String(provider || "Unknown");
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
  if (credits.unlimited) return "unlimited";
  return Number.isFinite(credits.balance) && credits.balance >= 0
    ? `${credits.balance.toLocaleString("en-US", { maximumFractionDigits: 2 })} credits` : "— credits";
}

// What is known about the account's usage data. A degraded state is named
// instead of being shown as zero usage.
function accountStatus(account) {
  const state = account.state || {};
  switch (state.kind) {
    case "disabled":
      return { kind: "disabled", label: "Usage collection is off" };
    case "no_data":
      return { kind: "no_data", label: "No usage data yet" };
    case "unavailable":
      return { kind: "unavailable", label: state.reason ? `Unavailable — ${state.reason}` : "Unavailable" };
    case "stale":
      return { kind: "stale", label: `Last read ${Math.round((state.age_secs || 0) / 60)} min ago` };
    case "unknown":
      return { kind: "unknown", label: state.reason ? `Usage unknown (${state.reason})` : "Usage unknown" };
    default:
      return { kind: "ok", label: "Up to date" };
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
    if (credits?.active) usage = `Using credits · ${creditBalance(account.credits)}`;
    else if (governing) usage = `${Math.round(governing.percent)}% used`;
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
      naReason = `gwt has no way to read ${name} usage; its limits are unknown.`;
    } else if (kind === "unavailable") {
      const reason = account.status.label.replace(/^Unavailable(?: — )?/, "");
      naReason = `${name} usage could not be read${reason ? ` (${reason})` : ""}; its limits are unknown.`;
    }
    return {
      provider: descriptor.provider,
      name,
      shortLabel: descriptor.short_label || name.slice(0, 2).toUpperCase(),
      account,
      na,
      naReason,
      usage: na ? "n/a" : account.usage || account.status.label,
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
  const availableTools = new Set((view?.pool_providers || []).filter(option => !option.blocked_reason).map(option => option.tool));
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
      managed: account.id !== account.tool,
      canSignIn: !account.sign_in_blocked_reason && availableTools.has(account.tool),
      deleteBlockedReason: account.delete_blocked_reason,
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
      account.canMoveUp = index > 0;
      account.canMoveDown = index < pool.accounts.length - 1;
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
      updateAvailable: Boolean(agent?.update_available),
      availability,
      account,
      runtime: environment.runtime || {},
      deleteBlockedReason: environment.delete_blocked_reason || null,
      readOnlyReason: environment.runtime_read_only_reason || null,
      toolSettings: environment.tool_settings || null,
      settingsProblem: environment.settings_problem || null,
      projects: environment.projects || [],
      deleteImpact: environment.delete_impact,
    };
  });
}

// What a row says about whether it can be used now. The first reason wins.
function rowState({ environment, signIn, usage }) {
  if (!environment.installed) return { kind: "not_installed", label: "Tool not installed" };
  if (environment.settingsProblem) return { kind: "settings", label: "Settings file needs a fix" };
  if (signIn.kind === "signed_out") return { kind: "signed_out", label: "Sign-in needed" };
  if (usage?.limitReached) return { kind: "limit", label: "Limit reached" };
  if (usage?.usingCredits) return { kind: "credits", label: `Using credits · ${usage.credits}` };
  if (!usage || !["ok", "stale"].includes(usage.status.kind)) {
    return { kind: "unknown", label: usage ? usage.status.label : "Usage unknown" };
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
  const groups = [...environments].sort((left, right) => place(left) - place(right));
  const rows = groups.flatMap((environment, groupIndex) => {
    const pool = environment.kind === "set"
      ? pools.find(candidate => candidate.tool === environment.viaTool) : null;
    const listed = order.includes(environment.id);
    const base = {
      environment,
      tool: environment.viaTool,
      toolName: environment.via,
      hookNote: hookNote(view, environment.viaTool),
      listed,
      canMoveGroupUp: listed && groupIndex > 0,
      canMoveGroupDown: listed && groupIndex < order.length - 1,
    };
    if (!pool) {
      const signIn = SIGN_IN.unknown;
      const service = services.get(environment.accountId) || environment.accountName;
      return [{
        ...base, id: environment.id, account: null, name: environment.name,
        connection: `${service} plan, set up in ${environment.via}`, signIn, usage: null,
        state: rowState({ environment, signIn, usage: null }),
        canMoveUp: base.canMoveGroupUp, canMoveDown: base.canMoveGroupDown,
        deleteBlockedReason: environment.deleteBlockedReason, deleteImpact: environment.deleteImpact,
      }];
    }
    return pool.accounts.map((account, index) => ({
      ...base, id: account.id, account,
      name: pool.accounts.length === 1 ? environment.name : account.name,
      connection: `${services.get(account.id) || pool.toolName} sign-in`,
      signIn: account.signIn, usage: account.usage,
      state: rowState({ environment, signIn: account.signIn, usage: account.usage }),
      canMoveUp: index > 0 || base.canMoveGroupUp,
      canMoveDown: index < pool.accounts.length - 1 || base.canMoveGroupDown,
      deleteBlockedReason: account.deleteBlockedReason, deleteImpact: account.deleteImpact,
    }));
  });
  return rows.map((row, index) => ({ ...row, place: row.listed ? index + 1 : null }));
}

// The request that moves a row: inside its tool's sign-ins, or the whole tool.
export function moveRequest(row, rows, direction) {
  const step = direction === "up" ? -1 : 1;
  const neighbor = rows[rows.indexOf(row) + step];
  if (row.account && neighbor?.account && neighbor.tool === row.tool) {
    return { kind: "move_pool_account", account_id: row.account.id, direction };
  }
  const ids = [...new Set(rows.filter(item => item.listed).map(item => item.environment.id))];
  const from = ids.indexOf(row.environment.id);
  if (from < 0 || from + step < 0 || from + step >= ids.length) return null;
  [ids[from], ids[from + step]] = [ids[from + step], ids[from]];
  return { kind: "set_pm_execution_environments", environment_ids: ids };
}

// Tools gwt's hooks do not reach run without its checks on commands.
const NO_HOOKS = "gwt cannot stop a forbidden command in this tool.";
const hookNote = (view, tool) => view?.tools_without_hooks?.includes(tool) ? NO_HOOKS : null;

// What the Add steps offer: each tool, and what it can connect to. A choice
// that is not available stays listed with its reason.
export function addChoices(view) {
  const tools = [];
  const toolOf = (id, name) => {
    let tool = tools.find(item => item.id === id);
    if (!tool) tools.push(tool = { id, name, note: hookNote(view, id), connections: [] });
    return tool;
  };
  for (const option of view?.pool_providers || []) {
    toolOf(option.tool, option.tool_name).connections.push({
      id: "sign-in", kind: "sign_in", label: `Sign in to ${option.service_name || option.tool_name}`,
      hint: "Uses the plan you sign in with.", blockedReason: option.blocked_reason || null,
    });
  }
  const accounts = view?.accounts || [];
  for (const option of view?.via_options || []) {
    const account = accounts.find(item => item.id === option.account_id);
    const service = account?.service_name || account?.tool_name || option.account_id;
    const several = accounts.filter(item => item.tool === account?.tool).length > 1;
    toolOf(option.via_tool, option.via_tool_name).connections.push({
      id: `account:${option.account_id}`, kind: "account", accountId: option.account_id,
      label: `${service} plan${several ? ` (${account.name})` : ""}`,
      name: `${service} (${option.via_tool_name})`,
      hint: "Shares what is left of the plan.", blockedReason: option.blocked_reason || null,
    });
  }
  return tools;
}

const VIEWS = new Set(["environments", "detail", "add"]);
// Links from before sign-ins and environments became one list.
const FORMER_VIEWS = { accounts: "environments", account: "detail", edit: "detail" };

// The ledger and Settings still own their DOM. Mount the same React
// navigation before their content and release it with the owning screen.
export function createToolNavigation(parent, actions) {
  let island;
  return {
    show(current) {
      if (island) island.update({ actions, current });
      else if (current) {
        const host = createIslandContainer(parent, parent.firstChild);
        island = mountIsland("tool-navigation", host, { actions, current });
      }
    },
    unmount: () => island?.unmount(),
  };
}

// Execution environments host. Rendered by the React surface
// `ExecutionEnvironments` (crates/gwt/web-react). The definitions come from
// the backend (`execution_environments`); the usage snapshot and the tool
// catalog stay owned by their models. This host only derives rows.
export function createExecutionEnvironments({
  document, projectUrl = null, usageModel, supportedAgentsModel, getAccountUsage,
  toolActions, onOpenToolManagement, onSetUsageCollection, openLoginTerminal, loginEventModel, definitionsModel = null, send = () => {}, scheduleFrame,
}) {
  let definitions = null;
  let login = null;
  // Whether this screen is waiting for an answer to its own request.
  let pending = false;
  const derive = () => {
    const snapshot = usageModel.read();
    const agents = supportedAgentsModel?.read()?.agents ?? null;
    const accounts = accountRows(snapshot);
    return {
      loaded: definitions != null,
      definitions,
      rows: connectionRows(definitions, accountPools(definitions, accounts), environmentRows(definitions, snapshot, agents)),
      choices: addChoices(definitions),
      laterProjects: (definitions?.later_projects || []).map(project => ({
        id: project.project_key, title: project.title, signInsOnly: Boolean(project.sign_ins_only),
        url: projectUrl ? `${projectUrl(project.project_key)}?view=settings` : null,
      })),
      activeSessions: definitions?.active_sessions || [],
      providerUsage: providerRows(snapshot),
    };
  };
  const model = createUiStateStore({
    ...derive(), view: { name: "environments", key: null }, error: null, saving: false, saved: false,
  }, { scheduleFrame });
  const refresh = () => model.update(state => ({ ...state, ...derive() }));
  const releases = [usageModel.subscribe(state => state, refresh)];
  if (supportedAgentsModel) releases.push(supportedAgentsModel.subscribe(state => state.agents, refresh));
  // What to show once the pending request is answered.
  let afterSave = null;
  function open(requested = "environments", key = null) {
    const name = FORMER_VIEWS[requested] || requested;
    if (!VIEWS.has(name)) return;
    closeLogin(false);
    afterSave = null;
    model.update(state => ({
      ...state, error: null, saved: false,
      view: { name, key: name === "detail" ? key : null },
    }));
  }
  function request(message, next = null) {
    afterSave = next;
    pending = true;
    model.update(state => ({ ...state, saving: true, saved: false, error: null }));
    if (send(message) === "unavailable") applyError("The connection is unavailable. Try again when it reconnects.");
  }
  // `execution_environments`: the definitions after a read or a change.
  function applyView(view) {
    definitions = view;
    pending = false;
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
    model.update(state => ({ ...state, saving: false, saved: false, error: message }));
  }
  function applyLoginEvent(event) {
    if (event.kind === "pool_account_login_started") {
      if (container.hidden) {
        send({ kind: "close_pool_account_login", login_id: event.login_id });
        return;
      }
      login = { id: event.login_id, chunks: [], terminal: null };
      model.update(state => ({
        ...state, error: null, saving: false, view: state.view.name === "add" ? { name: "environments", key: null } : state.view,
        login: { id: event.login_id, accountId: event.account_id, finished: false },
      }));
      return;
    }
    if (event.login_id !== login?.id) return;
    if (event.kind === "pool_account_login_output") {
      if (login.terminal) login.terminal.appendOutput(event.data_base64);
      else login.chunks.push(event.data_base64);
    } else if (event.kind === "pool_account_login_finished") {
      model.update(state => ({ ...state, login: { ...state.login, finished: true, checking: true } }));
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
  function closeLogin(refresh = true) {
    if (!login) return;
    const { id } = login;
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
    releases.push(definitionsModel.subscribe(state => state.refusal, refusal => { if (refusal) applyError(refusal.message); }));
  }
  const container = createDetachedIslandContainer(document);
  if (loginEventModel) releases.push(loginEventModel.subscribe(state => state, event => { if (event) applyLoginEvent(event); }));
  const island = mountIsland("execution-environments", container, {
    store: model, getAccountUsage, onNavigate: open, toolActions, onOpenToolManagement, onSetUsageCollection,
    onAdd: input => request({ kind: "add_execution_environment", ...input }, { name: "environments", key: null }),
    onCheckAgain: () => request({ kind: "get_execution_environments" }),
    onUpdate: (id, change) => request({ kind: "update_execution_environment", environment_id: id, ...change }),
    onDelete: id => request({ kind: "delete_execution_environment", environment_id: id }, { name: "environments", key: null }),
    onSetProjectEnvironments: ids => request({ kind: "set_project_execution_environments", environment_ids: ids }),
    onUseComputerEnvironments: () => request({ kind: "use_computer_environments" }),
    onSetProjectLater: on => request({ kind: "set_project_takes_later", on }),
    onSetProjectSignIn: (id, on) => request({ kind: "set_project_sign_in", account_id: id, on }),
    onSetProjectDocker: (id, docker) => request({ kind: "set_project_environment_docker", environment_id: id, ...docker }),
    onMove: (id, direction) => {
      const { rows } = model.read();
      const row = rows.find(item => item.id === id);
      const message = row && moveRequest(row, rows, direction);
      if (message) request(message);
    },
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
    onSignInPoolAccount: account_id => request({ kind: "sign_in_pool_account", account_id }),
    onSaveCopilotAccount: (account_id, login, token) => request({ kind: "save_copilot_account", account_id, login, token }),
    onUsePoolAccount: account_id => request({ kind: "use_pool_account", account_id }),
    onDeletePoolAccount: account_id => request({ kind: "delete_pool_account", account_id }, { name: "environments", key: null }),
    onResumeNextPoolAccount: id => request({ kind: "resume_next_pool_account", id }),
    onMountLoginTerminal: mountLoginTerminal, onCloseLogin: () => closeLogin(),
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
  function connectionLost() {
    loginEventModel?.update(() => null);
    if (login || pending) {
      const message = login
        ? "The login terminal closed when the connection was lost."
        : "The connection was lost before the request was confirmed.";
      login = null;
      pending = false;
      afterSave = null;
      model.update(state => ({ ...state, login: null, saving: false, error: message }));
    }
  }
  return { element: container, open, reload, refreshVisibleAccounts, closeLogin, connectionLost, dispose };
}
