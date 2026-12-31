import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { say, said } from "./say.js";

// First-run setup (Issue #7731, SPEC #7007 slice N-4). Rendered by the React
// surface `FirstRunSetup` (crates/gwt/web-react); this host owns the state
// and every string the screen shows.
//
// The screen is the same whether the machine still needs it or it was opened
// again from Settings: it always shows the machine's current state. Whether
// it is required is the backend's `needs_setup`, never a "seen" mark.
//
// Two gates, both enforced again by the backend:
// - Tools: without a registered tool the setup does not go further, and the
//   screen says why.
// - Project Manager: a dedicated member is created before the first project.

const SETUP_STEPS = Object.freeze(["welcome", "tools", "pm", "project", "done"]);
export const firstRunSetupUrlPath = step => `/?view=setup&step=${step}`;

const COPY = {
  heading: say`First-run setup`,
  lead: say`Get this computer ready for agents. Every step stays available from Settings.`,
  loading: say`Reading this computer's setup…`,
  disconnected: say`Setup is not connected. It continues when the connection is back.`,
  steps: { welcome: say`Welcome`, tools: say`Tools`, pm: say`Project Manager`, project: say`Project`, done: say`Done` },
  back: say`Back`,
  welcome: {
    title: say`Welcome to gwt`,
    group: say`What you will set up`,
    rows: [
      { title: say`A tool (required)`, detail: say`At least one agent tool is registered, so agents can run on this computer.` },
      { title: say`The Project Manager (required)`, detail: say`Name the dedicated Project Manager for this computer.` },
      { title: say`A project (optional)`, detail: say`Open your first project now, or any time later.` },
    ],
    next: say`Start — Tools`,
  },
  tools: {
    title: say`Register a tool`,
    lead: say`Agents run with the agent tools installed on this computer. gwt registers each supported tool it finds.`,
    registered: say`Registered`,
    notInstalled: say`Not installed`,
    noneTitle: say`No tool is registered yet`,
    noneDetail: say`Install a supported agent tool, such as Claude Code or Codex, and sign in to it. Then choose Check again.`,
    retry: say`Check again`,
    next: say`Next — Project Manager`,
    blocked: say`Next is unavailable because no tool is registered on this computer.`,
  },
  pm: {
    title: say`Project Manager`,
    lead: say`One dedicated Project Manager serves every project on this computer.`,
    row: say`Project Manager`,
    rowDetail: say`Enter a name for the Project Manager.`,
    name: say`Name of the new agent`,
    namePlaceholder: say`Name`,
    next: say`Next — Project`,
    saving: say`Saving…`,
    needName: say`Next becomes available once the new agent has a name.`,
  },
  project: {
    title: say`Open a project`,
    lead: say`Open your first project (optional).`,
    openFolder: { label: say`Open Folder…`, detail: say`Use a folder on this computer as a project.` },
    clone: { label: say`Clone from GitHub…`, detail: say`Pick a repository or paste a Git URL. It is cloned, then opened.` },
    next: say`Next — Done`,
    note: say`You can continue without opening a project.`,
  },
  done: {
    title: say`You are ready`,
    lead: say`Setup is complete. The Project Manager starts when a project opens, and you talk to it on Home.`,
    tools: count => (count === 1 ? say`1 tool registered.` : say`${count} tools registered.`),
    pm: name => say`${name} serves as Project Manager.`,
    project: say`Open one any time with Open a project, under Projects at the left.`,
    doneBadge: say`Done`,
    laterBadge: say`Any time`,
    home: say`Go to Home`,
  },
};

const EMPTY_STATE = Object.freeze({
  step: "welcome", loaded: false, connected: false, view: null, error: "",
  name: "", pending: null,
});

function installedTools(state) {
  return (state.view?.tools || []).filter(tool => tool.installed);
}

// A later step never opens ahead of an unmet gate: the step asked for becomes
// the gate's own step. Before the first snapshot the gates are unknown, so the
// step asked for is kept and settled by that snapshot.
function reachable(state, step) {
  if (!state.loaded) return step;
  const after = gate => SETUP_STEPS.indexOf(step) > SETUP_STEPS.indexOf(gate);
  if (!installedTools(state).length && after("tools")) return "tools";
  if (!state.view.pm && after("pm")) return "pm";
  return step;
}

// Retain the draft name until a save succeeds.
function withSnapshot(state, view) {
  const saved = state.pending === "save" && Boolean(view.pm);
  const next = { ...state, loaded: true, view, error: "", pending: null, name: saved ? "" : state.name };
  // A saved Project Manager opens the step after it.
  next.step = reachable(next, saved && state.step === "pm" ? "project" : state.step);
  return next;
}

// The model the React surface renders, derived from the setup state.
function firstRunSetupView(state) {
  const tools = state.view?.tools || [];
  const toolRegistered = installedTools(state).length > 0;
  const reached = state.step;
  const index = SETUP_STEPS.indexOf(reached);
  const name = state.name.trim();
  const pm = state.view?.pm;
  const chosen = Boolean(pm || name);
  return {
    heading: COPY.heading,
    lead: COPY.lead,
    status: !state.loaded ? (state.connected ? COPY.loading : COPY.disconnected) : !state.connected ? COPY.disconnected : "",
    error: said(state.error),
    loaded: state.loaded,
    step: reached,
    steps: SETUP_STEPS.map((step, at) => ({
      id: step, label: `${at + 1}. ${COPY.steps[step]}`,
      state: at < index ? "done" : at === index ? "current" : "todo",
    })),
    back: COPY.back,
    welcome: COPY.welcome,
    tools: {
      ...COPY.tools,
      items: tools.map(tool => ({
        name: tool.name, installed: Boolean(tool.installed),
        badge: tool.installed ? COPY.tools.registered : COPY.tools.notInstalled,
      })),
      registered: toolRegistered,
      reason: toolRegistered ? "" : COPY.tools.blocked,
    },
    pm: {
      ...COPY.pm,
      rowDetail: pm?.name || COPY.pm.rowDetail,
      naming: !pm,
      nameValue: state.name,
      nameMax: state.view?.name_max_chars || 40,
      canSave: chosen && !state.pending && state.connected,
      next: state.pending === "save" ? COPY.pm.saving : COPY.pm.next,
      reason: chosen ? "" : COPY.pm.needName,
    },
    project: COPY.project,
    done: {
      title: COPY.done.title, lead: COPY.done.lead, home: COPY.done.home,
      rows: [
        { title: COPY.steps.tools, detail: COPY.done.tools(installedTools(state).length), badge: COPY.done.doneBadge, state: "done" },
        { title: COPY.steps.pm, detail: COPY.done.pm(state.view?.pm?.name || ""), badge: COPY.done.doneBadge, state: "done" },
        { title: COPY.steps.project, detail: COPY.done.project, badge: COPY.done.laterBadge, state: "later" },
      ],
    },
  };
}

export function createFirstRunSetup({ document, send, onAddProject, onHome, onRequired = () => {} }) {
  const state = createUiStateStore(EMPTY_STATE);
  const model = createUiStateStore(firstRunSetupView(state.read()));
  state.subscribe(current => current, current => model.update(() => firstRunSetupView(current)));
  // Whether this machine still needs the setup, once the backend has said so.
  state.subscribe(current => (current.loaded ? Boolean(current.view.needs_setup) : null), needed => {
    if (needed !== null) onRequired(needed);
  });
  const set = patch => state.update(current => ({ ...current, ...patch }));
  // Reads and saves share one reply type. Keep only one request outstanding
  // per Hub connection so a late tool refresh can never complete a save.
  const request = (refresh = false) => {
    if (state.read().pending) return;
    if (send({ kind: "get_first_run_setup", ...(refresh && { refresh }) }) !== "unavailable") set({ pending: "read" });
  };
  const goTo = step => {
    if (SETUP_STEPS.includes(step)) state.update(current => ({ ...current, step: reachable(current, step), error: "" }));
  };

  const element = createDetachedIslandContainer(document);
  mountIsland("first-run-setup", element, {
    store: model,
    actions: {
      goTo,
      retry: () => request(true),
      rename: name => set({ name, error: "" }),
      save: () => {
        const current = state.read();
        if (!model.read().pm.canSave) return;
        if (current.view.pm) return goTo("project");
        const message = { kind: "save_first_run_setup", pm_name: current.name.trim() };
        if (send(message) === "unavailable") return;
        set({ pending: "save", error: "" });
      },
      openFolder: () => onAddProject("folder"),
      clone: () => onAddProject("github"),
      home: () => onHome(),
    },
  });

  function connected() {
    set({ connected: true });
    request();
  }

  // A save in flight has no answer coming; the next snapshot tells.
  function connectionLost() {
    set({ connected: false, pending: null });
  }

  // Returns true when the event belonged to the setup.
  function receive(event) {
    if (event?.kind === "first_run_setup") {
      if (state.read().pending) state.update(current => withSnapshot(current, event.view || {}));
      return true;
    }
    if (event?.kind === "first_run_setup_error") {
      if (state.read().pending) set({ pending: null, error: event.message || say`Setup could not be saved.` });
      return true;
    }
    return false;
  }

  return { element, showStep: goTo, connected, connectionLost, receive };
}
