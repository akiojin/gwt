import { createUiStateStore } from "./ui-state-store.js";
import { prepareAvatarUpload } from "./agent-avatar.js";
import { agentRow, editorView, plainAgent } from "./agent-editor-model.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";

// The first setup in two steps (first-run-setup FR-014 to FR-022),
// for a machine that uses the overall Project Manager. Rendered by the React
// surface `InitialSetup`; this host owns the state and every string.
//
// Step 1 connects what agents need. The checks come from the backend, which
// tells something missing apart from something it could not check; only the
// person's press installs or signs in. Step 2 names the Project Manager and
// the agents. They are a draft here until Start: nothing exists before it.

const COPY = {
  brand: "Set up gwt",
  steps: ["Connect", "Project Manager and agents"],
  connect: {
    ready: "Everything is ready",
    readyLead: "gwt uses what it found on this computer.",
    missing: "Get this computer ready",
    missingLead: "Anything missing can be added from here.",
    checking: "Checking this computer…",
    tools: "Tools",
    toolsHint: "One is enough to start",
    records: "Records of the work",
    again: "Check again",
    next: "Next",
    copy: "Copy",
    apiKey: {
      label: service => `${service} API key`,
      note: service => `${service} bills you for what gwt uses with this key.`,
      save: "Add", saving: "Checking the key…",
    },
    identity: { name: "Name", email: "Email", save: "Save", saving: "Saving…" },
    needs: list => `You can go on once ${list} ready.`,
  },
  crew: {
    title: "Your Project Manager and agents",
    lead: "You can start as it is and change everything later.",
    notice: "The Project Manager and the agents change files and run commands without asking each time. What they use comes from the accounts you added.",
    pm: "Overall Project Manager",
    pmNote: "gwt picks the model. The Project Manager always runs on the strongest level.",
    agents: "Agents",
    count: n => (n === 1 ? "Works on one thing at a time" : `Work on up to ${n} things at a time`),
    agentsNote: "The number of agents is the number of things worked on at once. The model for each one follows the level the Project Manager gives the work.",
    alone: " With a single agent, gwt opens a separate session just to check its changes.",
    environments: "Execution environments",
    environmentsHint: "A tool and what it connects to",
    environmentsNote: "Made from the tools you signed in to. You can add more later.",
    official: "Its own sign-in",
    edit: "Edit",
    add: "Add an agent",
    back: "Back",
    start: "Start",
    starting: "Starting…",
    done: "Go to Home",
    created: "These already exist on this computer. You can change them in Settings.",
  },
  offline: "The connection to gwt was lost. It continues when the connection is back.",
};

const NAMES = { claude: "Claude Code", codex: "Codex", github: "GitHub", git: "Git" };
const OFFICIAL = { claude: "Claude", codex: "ChatGPT" };

const toolName = id => NAMES[id] || id;
const isTool = id => id !== "github" && id !== "git";

// What installing does, said before the person agrees to it.
function planText(plan) {
  return [
    `gwt runs this command. It comes from ${plan.source}.`,
    plan.also_installs ? `It also installs ${plan.also_installs}.` : "",
    plan.may_edit_shell_startup ? "It may add a line to your shell's startup file, so that the tool runs by name in new terminals." : "",
  ].filter(Boolean).join(" ");
}

// What one check says, and what the person can do about it.
function rowOf(state, check) {
  const { id, reason, tool } = check;
  const plan = tool?.install;
  const row = { id, name: tool?.name || toolName(id), state: check.state, detail: "", actions: [], error: state.errors[id] || "" };
  const act = (kind, label, primary = true) => row.actions.push({ kind, label, primary });
  if (state.login?.target === id) {
    row.busy = "Waiting for you";
    row.detail = "Follow the sign-in below or in the browser it opens.";
    row.login = state.login.id;
    act("cancelSignIn", "Cancel", false);
    return row;
  }
  if (state.key?.target === id && tool?.api_key) {
    const { service, refusal } = tool.api_key;
    const { saving } = state.key;
    const copy = COPY.connect.apiKey;
    row.key = refusal ? null : { label: copy.label(service), note: copy.note(service), save: saving ? copy.saving : copy.save, saving: saving || !state.connected };
    row.help = refusal || "";
    if (!saving) act("cancelKey", refusal ? "Close" : "Cancel", false);
    return row;
  }
  if (state.installing[id]) {
    row.busy = "Installing";
    row.detail = "Installing on this computer.";
    return row;
  }
  if (check.state === "ready") {
    row.detail = id === "git" ? `Records changes as ${check.account} (${check.email})`
      : tool?.accounts?.length ? tool.accounts.join(", ")
        : check.account ? `Signed in as ${check.account}` : "Signed in";
    if (tool?.runs_work === false) row.detail += ". gwt does not start work with it by itself.";
    if (tool?.add_account) act("addAccount", "Add account", false);
    if (tool?.api_key) act("apiKey", "Add API key", false);
    return row;
  }
  // A tool that is not installed is its name and one button; what stands in
  // the way of installing it comes with the press (first-run-setup FR-037).
  if (reason === "not_installed" && isTool(id)) {
    const byHand = check.needs_first === "node" || !plan;
    if (state.plan !== id) {
      act("plan", row.error ? "Try again" : byHand && !check.needs_first ? "How to install" : "Install");
      if (row.error && plan) {
        row.command = check.install_command || "";
        row.help = "To install it yourself, run this in a terminal, then press Check again.";
      }
      return row;
    }
    act("cancelInstall", byHand ? "Close" : "Cancel", false);
    if (check.needs_first === "node") {
      row.command = check.install_command || "";
      row.help = `It needs Node.js, which is not installed. ${row.command ? "To install Node.js, run this in a terminal, then press Check again."
        : "Install Node.js as nodejs.org describes, then press Check again."}`;
    } else if (!plan) {
      row.command = tool?.install_page || "";
      row.help = `Its maker offers no command that installs it. ${row.command ? "Install it as this page describes" : "Install it yourself"}, then press Check again.`;
    } else {
      row.help = planText(plan);
      row.command = plan.command;
      act("install", "Install now");
    }
  } else if (reason === "not_installed") {
    row.detail = id === "github" ? "Used for issues and for merging changes. GitHub CLI (gh) is not installed."
      : "Used to record changes. Not installed.";
    row.command = check.install_command || "";
    row.help = row.command
      ? "To install it yourself, run this in a terminal, then press Check again."
      : id === "git" ? "Install Git with your system's package manager, then press Check again."
        : "Install GitHub CLI (gh) as cli.github.com describes, then press Check again.";
  } else if (reason === "not_signed_in") {
    row.detail = id === "github" ? "Used for issues and for merging changes" : "";
    act("signIn", "Sign in");
    if (tool?.api_key) act("apiKey", "Use an API key", false);
  } else if (reason === "no_answer") {
    row.detail = tool?.sign_in === "elsewhere" ? "Installed. Sign in to it from its own app or command line."
      : "Installed. It has no way to tell gwt whether it is signed in.";
    if (tool?.sign_in === "in_tool") act("signIn", "Open to sign in", false);
  } else if (reason === "permission_needed") {
    row.detail = `${check.account ? `Signed in as ${check.account}, but a` : "A"} permission is missing`;
    row.help = `Missing: ${(check.missing || []).join(", ")}. gwt needs it to merge changes, including changes to a project's checks.`;
    act("addPermission", "Add permission");
  } else if (reason === "identity_needed") {
    row.detail = "The name and email address for recording changes are not set.";
    row.identity = true;
  } else {
    row.detail = reason === "offline" ? "Could not check: this computer is offline."
      : reason === "timed_out" ? "Could not check: it took too long to answer."
        : "Could not check.";
    if (id === "git" || tool?.sign_in === "elsewhere") return row;
    if (reason === "check_failed") act("signIn", "Sign in", false);
    if (tool?.api_key) act("apiKey", "Use an API key", false);
  }
  return row;
}

function sentence(items) {
  return items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

function connectView(state) {
  const checks = state.checks || [];
  const ready = id => checks.some(check => check.id === id && check.state === "ready");
  const missing = [
    checks.some(check => isTool(check.id) && check.state === "ready" && check.tool?.runs_work !== false) ? "" : "one tool that can do the work",
    ready("github") ? "" : "GitHub",
    ready("git") ? "" : "Git",
  ].filter(Boolean);
  const can = state.canContinue;
  const copy = COPY.connect;
  const rows = checks.map(check => rowOf(state, check));
  return {
    title: !state.checks ? copy.checking : can ? copy.ready : copy.missing,
    lead: !state.checks ? "" : can ? copy.readyLead : copy.missingLead,
    groups: !state.checks ? [] : [
      { title: copy.tools, hint: copy.toolsHint, rows: rows.filter(row => isTool(row.id)) },
      { title: copy.records, hint: "", rows: rows.filter(row => !isTool(row.id)) },
    ],
    again: copy.again,
    checking: state.checking,
    showAgain: Boolean(state.checks) && checks.some(check => check.state !== "ready"),
    next: copy.next,
    canNext: can && state.connected,
    reason: state.checks && !can ? copy.needs(`${sentence(missing)} ${missing.length > 1 ? "are" : "is"}`) : "",
    copyLabel: copy.copy,
    identity: {
      labels: copy.identity,
      name: state.gitName, email: state.gitEmail, saving: state.savingIdentity,
      canSave: Boolean(state.gitName.trim()) && /^\S+@\S+\.\S+$/.test(state.gitEmail.trim()) && !state.savingIdentity && state.connected,
    },
  };
}

function crewView(state) {
  const { pm, agents } = state.crew;
  const copy = COPY.crew;
  return {
    ...copy,
    count: copy.count(agents.length),
    agentsNote: copy.agentsNote + (agents.length === 1 ? copy.alone : ""),
    pmRow: agentRow(pm),
    rows: agents.map(agentRow),
    environmentRows: (state.view?.tools || []).filter(tool => tool.installed).map((tool, index) => ({
      order: index + 1, name: tool.name,
      detail: OFFICIAL[tool.tool] ? `${toolName(tool.tool)} × ${OFFICIAL[tool.tool]}` : `${toolName(tool.tool)} × ${copy.official}`,
    })),
    readOnly: state.created,
    start: state.created ? copy.done : state.starting ? copy.starting : copy.start,
    canStart: state.connected && !state.starting,
  };
}

function setupView(state) {
  return {
    brand: COPY.brand,
    step: state.step,
    steps: COPY.steps.map((label, index) => ({
      label, state: index + 1 < state.step ? "done" : index + 1 === state.step ? "current" : "todo",
    })),
    status: state.connected ? "" : COPY.offline,
    error: state.error,
    connect: connectView(state),
    crew: state.crew ? crewView(state) : null,
    editor: state.crew ? editorView(state.editor, state.crew, { pmNote: COPY.crew.pmNote }) : null,
  };
}

const EMPTY = Object.freeze({
  connected: false, active: false, step: 1, checks: null, canContinue: false, checking: false,
  installing: {}, plan: null, errors: {}, signingIn: null, adding: false, key: null, login: null, gitName: "", gitEmail: "", savingIdentity: false,
  view: null, crew: null, created: false, starting: false, error: "", editor: null,
});

export function createInitialSetup({ document, send, events, onHome, openLoginTerminal, createCanvas, copyText = text => document.defaultView.navigator.clipboard?.writeText(text) }) {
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
    set(current => ({ errors: { ...current.errors, [target]: "" }, signingIn: target, adding }));
    send(message);
  };
  const editorDraft = patch => set(current => (current.editor
    ? { editor: { ...current.editor, draft: { ...current.editor.draft, ...patch }, avatarError: "" } } : {}));

  const actions = {
    check,
    next: () => {
      if (!model.read().connect.canNext) return;
      // The tools signed in to on step 1 appear as execution environments.
      send({ kind: "get_first_run_setup", refresh: true });
      closeLogin();
      set({ step: 2, error: "" });
    },
    back: () => set({ step: 1, error: "" }),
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
        set(current => ({ key: { target: id, saving: false }, errors: { ...current.errors, [id]: "" } }));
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
    copy: text => copyText(text),
    identity: patch => set(patch),
    saveIdentity: () => {
      const { identity } = model.read().connect;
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
    edit: index => set(({ crew }) => ({
      editor: { index, draft: { ...(index === "pm" ? crew.pm : crew.agents[index]) } },
    })),
    add: () => set(({ crew, spares }) => {
      const used = new Set([crew.pm, ...crew.agents].map(agent => agent.name.toLowerCase()));
      const name = (spares || []).find(spare => !used.has(spare.toLowerCase())) || `Agent ${crew.agents.length + 1}`;
      return { editor: { index: null, draft: { name } } };
    }),
    change: editorDraft,
    chooseImage: async file => {
      const { avatar, error } = await prepareAvatarUpload(file, { createCanvas });
      if (avatar) editorDraft({ avatar });
      else set(current => (current.editor ? { editor: { ...current.editor, avatarError: error } } : {}));
    },
    cancelEdit: () => set({ editor: null }),
    saveEdit: () => {
      if (!model.read().editor?.canSave) return;
      set(({ crew, editor }) => {
        const agent = plainAgent(editor.draft);
        const agents = editor.index === null ? [...crew.agents, agent]
          : crew.agents.map((before, at) => (at === editor.index ? agent : before));
        return { editor: null, crew: editor.index === "pm" ? { ...crew, pm: agent } : { ...crew, agents } };
      });
    },
    remove: () => {
      if (!model.read().editor?.canRemove) return;
      set(({ crew, editor }) => ({
        editor: null, crew: { ...crew, agents: crew.agents.filter((_, at) => at !== editor.index) },
      }));
    },
    start: () => {
      const current = state.read();
      if (current.created) return onHome();
      if (!model.read().crew?.canStart) return undefined;
      const crew = { pm: plainAgent(current.crew.pm), agents: current.crew.agents.map(plainAgent) };
      if (send({ kind: "start_first_run_setup", crew }) === "unavailable") return undefined;
      set({ starting: true, error: "" });
      return undefined;
    },
  };

  const element = createDetachedIslandContainer(document);
  mountIsland("initial-setup", element, { store: model, actions });

  // The setup view, which other parts of the page read too: nothing is
  // consumed here. Returns whether this machine uses the setup in two steps.
  function applyView(view) {
    const crew = view?.crew;
    if (!crew) return false;
    const { created, pm, agents } = crew;
    const first = !state.read().active;
    const started = state.read().starting && created;
    set(current => ({
      active: true, view, created, starting: false,
      // A proposal is taken once; what the person wrote since then stays.
      crew: created || !current.crew ? { pm, agents } : current.crew,
      spares: created || !current.crew ? [] : [...(current.spares || []), pm.name, ...agents.map(agent => agent.name)],
    }));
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
        set({ checks: event.checks || [], canContinue: Boolean(event.can_continue), checking: false, savingIdentity: false });
        break;
      case "first_run_setup_error":
        set({ error: event.message || "gwt could not do this.", starting: false, checking: false, savingIdentity: false, signingIn: null });
        break;
      case "supported_agent_maintenance":
        set(({ installing, errors }) => ({
          installing: { ...installing, [event.agent_id]: false },
          errors: { ...errors, [event.agent_id]: event.success ? "" : event.message || "It could not be installed." },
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
          set(({ key, errors }) => ({ key: { ...key, saving: false }, errors: { ...errors, [key.target]: event.message || "The key could not be added." } }));
          break;
        }
        set(current => ({ signingIn: null, adding: false, errors: { ...current.errors, [current.signingIn]: event.message || "The account could not be added." } }));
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
    set({ connected: false, checking: false, savingIdentity: false, starting: false, login: null, signingIn: null, key: null, installing: {} });
  }

  function connected() {
    set({ connected: true });
    if (state.read().active) check();
  }

  return {
    element, applyView, connected, connectionLost,
    showStep: step => { if (step === "welcome" || step === "tools") set({ step: 1 }); else if (step === "pm" && model.read().connect.canNext) set({ step: 2 }); },
    leave: closeLogin,
  };
}
