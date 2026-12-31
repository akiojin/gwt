import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { say, said } from "./say.js";

// Themes host (Issue 7643, SPEC 7007 T-025). Rendered by the React surface
// `ProjectThemes` (crates/gwt/web-react). A theme is a GitHub Issue that has
// sub-issues: the backend reads them (`load_themes` → `themes`) together with
// the number of tasks finished today, and this host only derives rows and
// keeps what the screen is doing: which theme is open, the delete
// confirmation, and the request it is waiting on. The themes are listed on the
// Tasks screen, which reads `view()`; this screen is one theme. A theme the PM recorded
// from the conversation on Home names the message it came from (Issue 7644).

const NOT_CONNECTED = say`Not connected to gwt. Try again once the connection is back.`;
const INTERRUPTED = say`The connection to gwt was lost before it answered. Check the theme below, and try again if nothing changed.`;

// The finished themes that stay in sight. Every stopped one does, because it
// can be started again.
const FINISHED_SHOWN = 3;
const CHANGES = ["delete_theme", "change_theme"];

const statusOf = (theme, total, completed) => {
  const kind = theme.state?.kind;
  if (kind === "stopped") return "stopped";
  if (kind === "done") return "finished";
  // Every issue is completed and the theme is still open: the PM checks its
  // conditions.
  return total > 0 && completed === total ? "almost_done" : "in_progress";
};

function endedRows(view) {
  let finished = 0;
  return themeRows(view?.ended).filter(theme => theme.status === "stopped" || (theme.status === "finished" && ++finished <= FINISHED_SHOWN));
}

function themeRows(themes) {
  return (themes || []).map(theme => {
    const total = Math.max(0, Number(theme.issues_total) || 0);
    const completed = Math.min(total, Math.max(0, Number(theme.issues_completed) || 0));
    return {
      number: theme.number,
      title: theme.title,
      summary: theme.summary || "",
      purpose: theme.purpose ?? theme.summary ?? "",
      doneWhen: theme.done_when || [],
      state: theme.state || null,
      url: theme.url,
      total,
      completed,
      completedToday: Math.min(completed, Math.max(0, Number(theme.issues_completed_today) || 0)),
      percent: total ? Math.round((completed / total) * 100) : 0,
      status: statusOf(theme, total, completed),
      recordedFrom: theme.recorded_from?.session_id && theme.recorded_from?.message_id ? {
        sessionId: theme.recorded_from.session_id,
        messageId: theme.recorded_from.message_id,
        recordedAt: theme.recorded_from.recorded_at || "",
      } : null,
      issues: (theme.issues || []).map(issue => ({
        number: issue.number,
        title: issue.title,
        completed: issue.state === "closed",
        url: issue.url,
        inRepository: Boolean(issue.in_repository),
      })),
    };
  });
}

// The host reads no further than this.
const MAX_FURTHER = 9;
const canReadRest = ({ truncated, further }) => truncated && further < MAX_FURTHER;

const INITIAL = Object.freeze({
  loaded: false, loading: false, error: null, themes: [], completedToday: 0, truncated: false,
  // How often the person had the rest of a list read that was cut off.
  further: 0,
  selected: null, dialog: null, deleting: false, deleteError: null,
  // What the Tasks list says of the open theme's tasks, by number.
  states: {},
  // What is being changed: "describe", "stop", "restart" or "unfinished", from
  // the moment its form is open.
  change: null, changing: false, changeError: null,
  // The theme whose stop was refused, which may be half done: GitHub has it
  // stopped, and its tasks wait in the queue. Stopping again finishes it.
  stopRefused: null,
});

// What the Project Manager is told, in the person's words. It brings the
// running work to an end, or adds what is missing. An agent reads it, so it is
// not translated.
const TOLD = {
  stop: ({ title, number }) => `I stopped the theme “${title}” (#${number}). Bring the work that is running under it to a clean end, and queue nothing of it.`,
  restart: ({ title, number }) => `I started the theme “${title}” (#${number}) again. The tasks that were waiting are back in the queue.`,
  unfinished: ({ title, number }, why) => `The theme “${title}” (#${number}) is not finished yet: ${why}\nAdd the work that is missing.`,
};

export function createProjectThemes({
  document, send, repliesModel, onOpenIssue, onOpenConversation, onClose = () => {}, onTellProjectManager = () => {}, onAskProjectManager, scheduleFrame,
  getProjectKey = () => null, onHierarchyChange = () => {}, taskStates = () => ({}),
}) {
  const model = createUiStateStore(INITIAL, { scheduleFrame });
  let nextRequestId = 1;
  // The request this screen is waiting on; any other reply is stale.
  let pending = null;
  let hierarchyProject = null;
  let parents = new Map();
  let interruptedProject = null;
  // How far the person wants the themes read, until an answer came.
  let wanted = 0;
  const readingRest = () => pending !== null && pending.further > model.read().further;

  const failure = (kind, message) => ({ [kind === "delete_theme" ? "deleteError" : kind === "change_theme" ? "changeError" : "error"]: message });

  function request(message, waiting, further = model.read().further) {
    const requestId = nextRequestId++;
    if (send({ ...message, ...(further ? { further } : {}), request_id: requestId }) === "unavailable") {
      pending = null;
      model.update(state => ({
        ...state, loading: false, deleting: false, changing: false, ...failure(message.kind, NOT_CONNECTED),
      }));
      return;
    }
    pending = { requestId, further, kind: message.kind, number: message.number ?? null, project: getProjectKey(), change: message.change ?? null, why: message.why };
    model.update(state => ({ ...state, ...waiting }));
    if (readingRest()) onHierarchyChange();
  }
  function reload() {
    // A change answers with the themes too, and its own answer must be seen.
    if (CHANGES.includes(pending?.kind) && pending.project === getProjectKey()) return;
    // Nor does it cut short a longer read that the person asked for.
    request({ kind: "load_themes" }, { loading: true, error: null }, Math.max(model.read().further, wanted));
  }
  function applyReply(reply) {
    if (!reply || !pending || reply.request_id !== pending.requestId || pending.project !== getProjectKey()) return;
    const answered = pending;
    pending = null;
    const asked = answered.further > model.read().further;
    if (answered.kind === "load_themes") wanted = 0;
    if (reply.kind === "theme_error") {
      model.update(state => ({
        ...state, loading: false, deleting: false, changing: false, ...failure(answered.kind, said(reply.message)),
        ...(answered.change === "stop" ? { stopRefused: answered.number } : {}),
      }));
      if (asked) onHierarchyChange();
      return;
    }
    const changed = answered.kind === "change_theme";
    const theme = changed ? model.read().themes.find(candidate => candidate.number === answered.number) : null;
    const themes = [...themeRows(reply.view?.themes), ...endedRows(reply.view)];
    hierarchyProject = answered.project;
    const nextParents = new Map();
    for (const theme of themes) {
      for (const issue of theme.issues) {
        if (issue.inRepository) nextParents.set(issue.number, theme);
      }
    }
    const deleted = answered.kind === "delete_theme";
    model.update(state => ({
      ...state, loaded: true, loading: false, deleting: false, error: null, deleteError: null,
      themes,
      completedToday: reply.view?.completed_today ?? null,
      truncated: Boolean(reply.view?.truncated),
      further: answered.further,
      dialog: deleted ? null : state.dialog,
      ...(changed ? { change: null, changing: false, changeError: null, stopRefused: state.stopRefused === answered.number ? null : state.stopRefused } : {}),
      selected: themes.some(theme => theme.number === state.selected) ? state.selected : null,
    }));
    parents = nextParents;
    refreshStates();
    onHierarchyChange();
    if (deleted) onClose({ deleted: answered.number });
    if (theme) TOLD[answered.change] && onTellProjectManager(TOLD[answered.change](theme, answered.why));
  }
  function refreshStates() {
    const { selected, themes, states } = model.read();
    const theme = themes.find(candidate => candidate.number === selected);
    if (!theme) return;
    const next = taskStates(theme.issues.filter(issue => issue.inRepository && !issue.completed).map(issue => issue.number));
    if (JSON.stringify(next) !== JSON.stringify(states)) model.update(state => ({ ...state, states: next }));
  }
  const release = repliesModel.subscribe(state => state.reply, applyReply);

  // The themes stay as they are until the longer list is there.
  function readRest() {
    if (pending || !canReadRest(model.read())) return;
    wanted = model.read().further + 1;
    reload();
  }

  const actions = {
    reload,
    readRest,
    openTheme: number => {
      model.update(state => ({ ...state, selected: number, change: null, changeError: null, states: {} }));
      refreshStates();
    },
    closeTheme: () => {
      model.update(state => ({ ...state, selected: null, dialog: null, deleteError: null, change: null, changeError: null }));
      onClose({});
    },
    openIssue: number => onOpenIssue(number),
    openConversation: ({ sessionId, messageId }) => onOpenConversation?.({ sessionId, messageId }),
    askDelete: number => model.update(state => ({ ...state, dialog: { number }, deleteError: null })),
    cancelDelete: () => model.update(state => (state.deleting ? state : { ...state, dialog: null, deleteError: null })),
    confirmDelete: () => {
      const number = model.read().dialog?.number;
      if (number == null || model.read().deleting || model.read().changing) return;
      request({ kind: "delete_theme", number }, { deleting: true, deleteError: null });
    },
    // A change starts with its form, except starting again, which undoes one.
    startChange: change => model.update(state => (state.changing ? state : { ...state, change, changeError: null })),
    cancelChange: () => {
      const { changing, changeError } = model.read();
      if (changing) return;
      model.update(state => ({ ...state, change: null, changeError: null }));
      // The refusal may have been about newer words on GitHub.
      if (changeError) reload();
    },
    confirmChange: (change, details = {}) => {
      const { selected: number, changing, deleting } = model.read();
      if (number == null || changing || deleting) return;
      request({ kind: "change_theme", number, change, ...details }, { change, changing: true, changeError: null });
    },
    askProjectManager: onAskProjectManager && (theme => onAskProjectManager({ theme: theme.number, title: theme.title })),
  };
  const container = createDetachedIslandContainer(document);
  const island = mountIsland("project-themes", container, { store: model, actions });
  function dispose() {
    release();
    island.unmount();
  }
  function loadHierarchy() {
    const project = getProjectKey();
    if (project && hierarchyProject !== project && pending?.project !== project) reload();
  }
  function parentTheme(number) {
    return hierarchyProject === getProjectKey() ? parents.get(number) : undefined;
  }
  function view() {
    const { themes, truncated, completedToday, error } = model.read();
    return hierarchyProject !== null && hierarchyProject === getProjectKey()
      ? { themes, truncated, completedToday, reading: readingRest(), error, readRest: canReadRest(model.read()) ? readRest : null } : { themes: [], truncated: false, completedToday: null };
  }
  function updateConnection(connected) {
    if (!connected && pending) {
      const { kind, number, change, project } = pending, asked = readingRest();
      interruptedProject = project;
      pending = null;
      if (asked) onHierarchyChange();
      // The answer went to the lost connection. Nothing is sent twice: the
      // themes are read again, and the person sees what became of it.
      if (CHANGES.includes(kind)) {
        model.update(state => ({
          ...state, deleting: false, changing: false, ...failure(kind, INTERRUPTED), ...(change === "stop" ? { stopRefused: number } : {}),
        }));
      }
    } else if (connected && interruptedProject === getProjectKey() && interruptedProject !== null) {
      interruptedProject = null;
      if (!pending) reload();
    }
  }
  return { element: container, openTheme: actions.openTheme, reload, loadHierarchy, parentTheme, view, refreshStates, updateConnection, dispose };
}
