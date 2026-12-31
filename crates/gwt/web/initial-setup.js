import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { pythonText } from "./setup-python.js";
import { say, said } from "./say.js";

// The first setup on one screen in two parts (first-run-setup FR-036 to
// FR-043), for a machine that uses the overall Project Manager. Rendered by
// the React surface `InitialSetup`; this host owns the state and every string.
//
// First what every machine needs, then at least one tool. The checks come from
// the backend, which tells something missing apart from something it could not
// check; only the person's press installs or signs in. Nobody is asked to name
// the Project Manager or the agents: Start takes what gwt proposes.

const COPY = {
  brand: say`Set up gwt`,
  title: say`Get gwt ready`,
  lead: say`You can start once the items on top are done and one tool has an account.`,
  checking: say`Checking this computer…`,
  required: say`Required`,
  requiredHint: say`In this order`,
  folder: { title: say`Where projects go`, hint: say`You can start without changing this` },
  tools: say`Tools`,
  toolsHint: say`At least one. You can add more later in Settings`,
  search: say`For searching`,
  searchHint: say`You can start without it`,
  again: say`Check again`,
  copy: say`Copy`,
  addAccount: say`Add account`,
  accounts: n => (n === 1 ? say`1 account` : say`${n} accounts`),
  signedIn: say`Signed in`,
  billed: { note: who => say`${who} bills you for what gwt uses with this sign-in.`, use: say`Use it`, left: name => say`your OK to pay for ${name}` },
  ways: {
    question: name => say`How do you use ${name}?`,
    signIn: { label: say`Sign in`, note: say`Uses the plan you have with its maker.` },
    apiKey: { label: say`API key`, note: service => say`${service} bills you for what gwt uses with it.` },
  },
  apiKey: { label: service => say`${service} API key`, save: say`Add`, saving: say`Checking the key…` },
  identity: { name: say`Name`, email: say`Email`, save: say`Save`, saving: say`Saving…` },
  about: say`The Project Manager and the tasks change files and run commands without asking each time. What they use comes from the accounts you add here.`,
  app: say`gwt's GitHub App`,
  left: (count, list) => say`${count} left: ${list}.`,
  start: say`Start`,
  starting: say`Starting…`,
  done: say`Go to Home`,
  offline: say`The connection to gwt was lost. It continues when the connection is back.`,
};

const NAMES = { claude: "Claude Code", codex: "Codex", github: "GitHub", git: "Git", python: "Python" };

const toolName = id => NAMES[id] || id;
const isTool = id => !["github", "git", "node", "docker", "python"].includes(id);

// What installing does, said before the person agrees to it.
export function planText(plan) {
  return plan.may_edit_shell_startup
    ? say`gwt runs this command. It comes from ${plan.source}. It may add a line to your shell's startup file, so that the tool runs by name in new terminals.`
    : say`gwt runs this command. It comes from ${plan.source}.`;
}

// A tool whose one sign-in is billed by use counts once the person has said
// so, for the one who bills now. Adding an API key in gwt was that word already.
const waitsForOk = (state, { id, tool }) => Boolean(tool?.billed_by) && !(tool.accounts?.length > 1) && state.agreed[id] !== tool.billed_by;
const runsWork = check => isTool(check.id) && check.state === "ready" && check.tool?.runs_work !== false;

// What one check says, and what the person can do about it.
function rowOf(state, check) {
  const { id, reason, tool } = check;
  const canAdd = Boolean(tool?.add_account || reason === "not_signed_in");
  const plan = tool?.install;
  const row = { id, name: tool?.name || toolName(id), state: check.state, detail: "", actions: [], error: said(state.errors[id] || "") };
  const act = (kind, label, primary = true) => row.actions.push({ kind, label, primary });
  // One button adds an account; where the tool takes an API key as well, the
  // press asks which of the two it is.
  const offerAccount = primary => {
    if (state.ways === id && tool?.api_key) {
      act("cancelWays", say`Cancel`, false);
      row.ways = {
        question: COPY.ways.question(row.name),
        choices: [
          canAdd ? { kind: check.state === "ready" ? "addAccount" : "signIn", ...COPY.ways.signIn } : null,
          { kind: "apiKey", label: COPY.ways.apiKey.label, note: COPY.ways.apiKey.note(tool.api_key.service) },
        ].filter(Boolean),
      };
    } else if (tool?.api_key) act("ways", COPY.addAccount, primary);
    else if (canAdd) act(check.state === "ready" ? "addAccount" : "signIn", COPY.addAccount, primary);
  };
  if (state.login?.target === id) {
    row.busy = say`Waiting for you`;
    row.detail = say`Follow the sign-in below or in the browser it opens.`;
    row.login = state.login.id;
    act("cancelSignIn", say`Cancel`, false);
    return row;
  }
  if (state.key?.target === id && tool?.api_key) {
    const { service, refusal } = tool.api_key;
    const { saving } = state.key;
    const copy = COPY.apiKey;
    row.key = refusal ? null : { label: copy.label(service), save: saving ? copy.saving : copy.save, saving: saving || !state.connected };
    row.help = said(refusal || "");
    if (!saving) act("cancelKey", refusal ? say`Close` : say`Cancel`, false);
    return row;
  }
  if (state.installing[id]) {
    row.busy = say`Installing`;
    row.detail = say`Installing on this computer.`;
    return row;
  }
  if (check.state === "ready") {
    if (!isTool(id)) {
      row.detail = id === "git" ? say`Records changes as ${check.account} (${check.email})` : say`Signed in as ${check.account}`;
      return row;
    }
    const names = tool?.accounts?.length ? tool.accounts : [check.account || COPY.signedIn];
    row.accounts = { label: COPY.accounts(names.length), open: state.open === id, names };
    if (tool?.runs_work === false) row.detail = say`gwt does not start work with it by itself.`;
    else if (tool?.billed_by) {
      row.detail = COPY.billed.note(said(tool.billed_by));
      if (state.ways !== id && waitsForOk(state, check) && !hasUsableTool(state)) act("payByUse", COPY.billed.use);
    }
    offerAccount(false);
    return row;
  }
  // A tool that is not installed is its name and one button; what stands in
  // the way of installing it comes with the press (first-run-setup FR-037).
  if (reason === "not_installed" && isTool(id)) {
    const byHand = check.needs_first === "node" || !plan;
    if (state.plan !== id) {
      act("plan", row.error ? say`Try again` : byHand && !check.needs_first ? say`How to install` : say`Install`, false);
      if (row.error && plan) {
        row.command = check.install_command || "";
        row.help = say`To install it yourself, run this in a terminal, then press Check again.`;
      }
      return row;
    }
    act("cancelInstall", byHand ? say`Close` : say`Cancel`, false);
    if (check.needs_first === "node") {
      row.command = check.install_command || "";
      row.help = row.command
        ? say`It needs Node.js, which is not installed. To install Node.js, run this in a terminal, then press Check again.`
        : say`It needs Node.js, which is not installed. Install Node.js as nodejs.org describes, then press Check again.`;
    } else if (!plan) {
      row.help = say`Its maker offers no command that installs it. Install it yourself, then press Check again.`;
    } else {
      row.help = planText(plan);
      row.command = plan.command;
      act("install", say`Install now`);
    }
  } else if (id === "python") {
    const { needs, next, command } = pythonText(check);
    row.detail = needs;
    row.command = command;
    row.help = next;
  } else if (reason === "not_installed") {
    row.detail = id === "github" ? say`Used for issues and for merging changes. GitHub CLI (gh) is not installed.`
      : say`Used to record changes. Not installed.`;
    row.command = check.install_command || "";
    row.help = row.command
      ? say`To install it yourself, run this in a terminal, then press Check again.`
      : id === "git" ? say`Install Git with your system's package manager, then press Check again.`
        : say`Install GitHub CLI (gh) as cli.github.com describes, then press Check again.`;
  } else if (reason === "not_signed_in") {
    if (isTool(id)) offerAccount(true);
    else {
      row.detail = say`Used for issues and for merging changes`;
      act("signIn", say`Sign in`);
    }
  } else if (reason === "no_answer") {
    row.detail = say`Installed. It has no way to tell gwt whether it is signed in.`;
    if (tool?.sign_in === "in_tool") act("signIn", say`Open to sign in`, false);
  } else if (reason === "permission_needed") {
    row.detail = check.account ? say`Signed in as ${check.account}, but a permission is missing` : say`A permission is missing`;
    row.help = say`Missing: ${(check.missing || []).join(", ")}. gwt needs it to merge changes, including changes to a project's checks.`;
    act("addPermission", say`Add permission`);
  } else if (reason === "identity_needed") {
    row.detail = say`The name and email address for recording changes are not set.`;
    row.identity = true;
  } else {
    row.detail = reason === "offline" ? say`Could not check: this computer is offline.`
      : reason === "timed_out" ? say`Could not check: it took too long to answer.`
        : say`Could not check.`;
    if (id === "git") return row;
    if (reason === "check_failed") act("signIn", say`Sign in`, false);
    if (tool?.api_key) act("apiKey", say`Use an API key`, false);
  }
  return row;
}

function sentence(items) {
  return items.length < 2 ? items.join("") : say`${items.slice(0, -1).reduce((list, item) => say`${list}, ${item}`)} and ${items.at(-1)}`;
}

const hasUsableTool = state => Boolean(state.checks?.some(check => runsWork(check) && !waitsForOk(state, check)));

function missingOf(state) {
  const { checks, appReady } = state;
  const billed = checks?.find(runsWork);
  const ready = id => checks?.find(check => check.id === id)?.state === "ready";
  return [
    ready("git") ? "" : "Git",
    ready("github") ? "" : "GitHub",
    appReady ? "" : COPY.app,
    hasUsableTool(state) ? "" : billed ? COPY.billed.left(billed.tool.name || toolName(billed.id)) : say`a tool with an account`,
  ].filter(Boolean);
}

function setupView(state) {
  const checks = state.checks || [];
  const by = id => checks.find(check => check.id === id);
  const missing = missingOf(state);
  const can = state.canContinue && state.appReady && hasUsableTool(state);
  // Signing in to GitHub sets up Git too, so it comes after it.
  const required = ["git", "github"].filter(by).map((id, index) => ({
    ...rowOf(state, by(id)), order: index + 1, waits: id === "github" && by("git")?.state === "missing",
  }));
  return {
    brand: COPY.brand,
    computer: state.computer || "",
    status: state.connected ? "" : COPY.offline,
    error: said(state.error),
    title: state.checks ? COPY.title : COPY.checking,
    lead: state.checks ? COPY.lead : "",
    required: state.checks ? {
      title: COPY.required, hint: COPY.requiredHint, rows: required,
      app: { order: required.length + 1, ready: state.appReady, possible: state.appPossible },
    } : null,
    folder: state.checks ? COPY.folder : null,
    tools: state.checks ? { title: COPY.tools, hint: COPY.toolsHint, rows: checks.filter(check => isTool(check.id)).map(check => rowOf(state, check)) } : null,
    optional: by("python") ? { title: COPY.search, hint: COPY.searchHint, rows: [rowOf(state, by("python"))] } : null,
    again: COPY.again,
    checking: state.checking,
    checkingLabel: say`Checking…`,
    showAgain: checks.some(check => check.state !== "ready"),
    about: COPY.about,
    reason: !state.checks || can || state.created ? ""
      : missing.length ? COPY.left(missing.length, sentence(missing)) : state.checking ? COPY.checking : "",
    start: state.created ? COPY.done : state.starting ? COPY.starting : COPY.start,
    canStart: state.connected && !state.starting && (state.created || (can && Boolean(state.crew))),
    copyLabel: COPY.copy,
    identity: {
      labels: COPY.identity,
      name: state.gitName, email: state.gitEmail, saving: state.savingIdentity,
      canSave: Boolean(state.gitName.trim()) && /^\S+@\S+\.\S+$/.test(state.gitEmail.trim()) && !state.savingIdentity && state.connected,
    },
  };
}

const EMPTY = Object.freeze({
  connected: false, active: false, checks: null, canContinue: false, appReady: false, appPossible: true, checking: false,
  installing: {}, agreed: {}, plan: null, errors: {}, open: null, ways: null, signingIn: null, adding: false, key: null, login: null, gitName: "", gitEmail: "", savingIdentity: false,
  crew: null, created: false, starting: false, error: "",
});

// The fields that are saved, without the ones that were left empty.
const plainAgent = agent => ({
  name: agent.name.trim(),
  ...(agent.avatar && { avatar: agent.avatar }),
  ...(agent.speed && { speed: agent.speed }),
  ...(agent.personality?.trim() && { personality: agent.personality.trim() }),
});

export function createInitialSetup({ document, send, events, onHome, openLoginTerminal, projectsFolder, githubApps, copyText = text => document.defaultView.navigator.clipboard?.writeText(text) }) {
  const state = createUiStateStore(EMPTY);
  const model = createUiStateStore(setupView(EMPTY));
  state.subscribe(current => current, current => model.update(() => setupView(current)));
  const set = patch => state.update(current => ({ ...current, ...(typeof patch === "function" ? patch(current) : patch) }));
  // The bytes of the open sign-in never enter the state.
  let login = null;

  const check = () => {
    if (state.read().checking) return;
    if (send({ kind: "get_setup_checks" }) !== "unavailable") set({ checking: true, error: "" });
  };
  const closeLogin = () => {
    if (!login) return;
    send({ kind: "close_pool_account_login", login_id: login.id });
    login = null;
    set({ login: null });
  };
  // An added account answers with an id of its own, not with its tool's.
  const startSignIn = (target, message, adding = false) => {
    closeLogin();
    set(current => ({ errors: { ...current.errors, [target]: "" }, signingIn: target, adding, ways: null }));
    send(message);
  };

  const actions = {
    check,
    row: (kind, id) => {
      if (kind === "plan") {
        set(current => ({ plan: id, errors: { ...current.errors, [id]: "" } }));
      } else if (kind === "cancelInstall") {
        set({ plan: null });
      } else if (kind === "install") {
        set(current => ({ plan: null, installing: { ...current.installing, [id]: true }, errors: { ...current.errors, [id]: "" } }));
        send({ kind: "maintain_supported_agent", agent_id: id, action: "install" });
      } else if (kind === "signIn") {
        startSignIn(id, id === "github" ? { kind: "start_github_sign_in" } : { kind: "start_tool_sign_in", tool: id });
      } else if (kind === "addAccount") {
        const unfinished = state.read().checks?.find(check => check.id === id)?.tool?.add_account?.unfinished;
        startSignIn(id, unfinished ? { kind: "sign_in_pool_account", account_id: unfinished } : { kind: "add_pool_account", tool: id }, true);
      } else if (kind === "apiKey") {
        closeLogin();
        set(current => ({ key: { target: id, saving: false }, ways: null, errors: { ...current.errors, [id]: "" } }));
      } else if (kind === "ways") {
        set(current => ({ ways: id, key: null, errors: { ...current.errors, [id]: "" } }));
      } else if (kind === "cancelWays") {
        set({ ways: null });
      } else if (kind === "payByUse") {
        set(current => ({ agreed: { ...current.agreed, [id]: current.checks?.find(check => check.id === id)?.tool?.billed_by } }));
        // Kept on this computer: work starts with it by itself only after this.
        send({ kind: "set_account_used", account_id: id, on: true });
      } else if (kind === "accounts") {
        set(current => ({ open: current.open === id ? null : id }));
      } else if (kind === "cancelKey") {
        set({ key: null });
      } else if (kind === "addPermission") {
        startSignIn(id, { kind: "start_github_sign_in", add_permission: true });
      } else if (kind === "cancelSignIn") {
        closeLogin();
      }
    },
    // The key goes to the backend and never enters the state.
    saveKey: (tool, key) => {
      if (!key.trim() || state.read().key?.saving) return;
      if (send({ kind: "save_api_key_account", tool, key: key.trim() }) === "unavailable") return;
      set(current => ({ key: { target: tool, saving: true }, errors: { ...current.errors, [tool]: "" } }));
    },
    // The same value and the same screen as in Settings.
    mountApp: element => githubApps.mountSetup(element, {
      // Also ready where this computer cannot use an App at all.
      onReady: (ready, possible) => {
        set({ appReady: ready, appPossible: possible });
        // Only the backend says that everything is there.
        const current = state.read();
        if (!current.canContinue && !missingOf(current).length) check();
      },
    }).unmount,
    folder: { store: projectsFolder.store, actions: projectsFolder.actions },
    copy: text => copyText(text),
    identity: patch => set(patch),
    saveIdentity: () => {
      const { identity } = model.read();
      if (!identity.canSave) return;
      send({ kind: "save_git_identity", name: identity.name.trim(), email: identity.email.trim() });
      set({ savingIdentity: true, error: "" });
    },
    mountTerminal: (element, id) => {
      if (login?.id !== id) return undefined;
      const current = login;
      const terminal = openLoginTerminal(element, data => {
        if (login === current) send({ kind: "pool_account_login_input", login_id: id, data });
      });
      current.terminal = terminal;
      for (const chunk of current.chunks.splice(0)) terminal.appendOutput(chunk);
      return () => {
        terminal.dispose();
        current.terminal = null;
      };
    },
    start: () => {
      const current = state.read();
      if (current.created) return onHome();
      if (!model.read().canStart) return undefined;
      if (send({ kind: "start_first_run_setup", crew: current.crew }) === "unavailable") return undefined;
      set({ starting: true, error: "" });
      return undefined;
    },
  };

  const element = createDetachedIslandContainer(document);
  mountIsland("initial-setup", element, { store: model, actions });

  // The setup view, which other parts of the page read too: nothing is
  // consumed here. Returns whether this machine uses this setup.
  function applyView(view) {
    const crew = view?.crew;
    if (!crew) return false;
    const { created, pm, agents } = crew;
    const first = !state.read().active;
    const started = state.read().starting && created;
    set({ active: true, created, starting: false, crew: { pm: plainAgent(pm), agents: agents.map(plainAgent) } });
    if (first) check();
    if (started) onHome();
    return true;
  }

  // Every event of the page passes here; only what this setup asked for counts.
  events.subscribe(event => event, event => {
    if (event && state.read().active && belongs(event, state.read())) apply(event);
  });
  function apply(event) {
    switch (event.kind) {
      case "setup_checks":
        githubApps.setSignedIn((event.checks || []).some(({ id, state: found }) => id === "github" && found === "ready"));
        set({ checks: event.checks || [], canContinue: Boolean(event.can_continue), checking: false, savingIdentity: false });
        break;
      case "first_run_setup_error":
        set({ error: event.message || say`gwt could not do this.`, starting: false, checking: false, savingIdentity: false, signingIn: null });
        break;
      case "supported_agent_maintenance":
        set(({ installing, errors }) => ({
          installing: { ...installing, [event.agent_id]: false },
          errors: { ...errors, [event.agent_id]: event.success ? "" : event.message || say`It could not be installed.` },
        }));
        check();
        break;
      case "pool_account_login_started":
        login = { id: event.login_id, chunks: [], terminal: null };
        set(current => ({ signingIn: null, adding: false, login: { id: event.login_id, target: current.signingIn } }));
        break;
      case "execution_environments":
        set({ key: null });
        check();
        break;
      case "execution_environment_error":
        if (state.read().key?.saving) {
          set(({ key, errors }) => ({ key: { ...key, saving: false }, errors: { ...errors, [key.target]: event.message || say`The key could not be added.` } }));
          break;
        }
        set(current => ({ signingIn: null, adding: false, errors: { ...current.errors, [current.signingIn]: event.message || say`The account could not be added.` } }));
        break;
      case "pool_account_login_output":
        if (login.terminal) login.terminal.appendOutput(event.data_base64);
        else login.chunks.push(event.data_base64);
        break;
      default:
        login = null;
        set({ login: null, checking: false });
        check();
    }
  }
  // Whether the event answers something this setup asked for.
  function belongs(event, current) {
    switch (event?.kind) {
      case "setup_checks": return true;
      case "first_run_setup_error":
        return Boolean(current.starting || current.checking || current.savingIdentity || current.signingIn);
      case "supported_agent_maintenance": return Boolean(current.installing[event.agent_id]) && !event.pending;
      case "pool_account_login_started": return Boolean(current.signingIn) && (current.adding || current.signingIn === event.account_id);
      case "execution_environments": return Boolean(current.key?.saving);
      case "execution_environment_error": return Boolean(current.key?.saving || (current.adding && current.signingIn));
      case "pool_account_login_output":
      case "pool_account_login_finished": return current.login?.id === event.login_id;
      default: return false;
    }
  }
  // Answers to requests in flight do not come after a lost connection.
  function connectionLost() {
    login = null;
    set({ connected: false, checking: false, savingIdentity: false, starting: false, login: null, signingIn: null, ways: null, key: null, installing: {} });
  }

  function connected() {
    set({ connected: true });
    if (state.read().active) check();
  }

  return {
    element, applyView, connected, connectionLost,
    leave: closeLogin,
    setComputer: computer => set({ computer }),
  };
}
