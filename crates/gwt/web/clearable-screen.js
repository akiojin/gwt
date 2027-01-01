import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";

// What can be cleared (SPEC repository-browser-window FR-100 to FR-103):
// folders of finished tasks, changes set aside before a cleanup, and records of
// projects nobody uses anymore. Rendered by the React surface `ClearableScreen`.
//
// This host reads the three lists and then asks about one row at a time, so
// closing the screen ends the reading with the row under way. Nothing is polled
// and nothing here deletes.

// Other screens count their requests from elsewhere on the same replies.
const FIRST_REQUEST = 1_000_000_000;
const NOT_CONNECTED = "Not connected to gwt. Try again once the connection is back.";
const CONNECTION_LOST = "The connection was lost before everything was checked. It starts again once gwt is back.";

// `rows` is null until the list was read. A row is waiting, checking, clear or
// stays; `reason` says why it stays.
const SECTION = Object.freeze({ rows: null, error: null });
const INITIAL = Object.freeze({
  base: null, folders: SECTION, saved: { ...SECTION, total: 0 }, projects: { ...SECTION, total: 0, bytes: 0 },
  checking: false, interrupted: null, showAll: Object.freeze({}),
});

export function createClearableScreen({ document, send, repliesModel, onBack, scheduleFrame }) {
  const model = createUiStateStore(INITIAL, { scheduleFrame });
  let lastRequest = FIRST_REQUEST;
  const waiting = new Map();
  // What is still to be asked, one after the other. A new reading replaces it.
  let queue = [];
  let shown = false;
  let interrupted = false;

  const patch = changes => model.update(state => ({ ...state, ...changes }));
  const patchSection = (section, changes) => model.update(state => ({ ...state, [section]: { ...state[section], ...changes } }));
  const patchRow = (section, key, changes) => model.update(state => ({
    ...state,
    [section]: { ...state[section], rows: state[section].rows.map(row => (row.key === key ? { ...row, ...changes } : row)) },
  }));

  function request(message, onReply, onFail) {
    lastRequest += 1;
    const requestId = lastRequest;
    waiting.set(requestId, { onReply, onFail });
    if (send({ kind: "repository", request_id: requestId, ...message }) === "unavailable") {
      waiting.delete(requestId);
      onFail(NOT_CONNECTED);
    }
  }

  const release = repliesModel.subscribe(state => state.reply, reply => {
    const entry = reply && waiting.get(reply.request_id);
    if (!entry) return;
    waiting.delete(reply.request_id);
    if (reply.reply === "refused") entry.onFail(reply.message);
    else entry.onReply(reply);
  });

  // One question at a time: each reads folders or the history of the project.
  function next() {
    const ask = queue.shift();
    patch({ checking: Boolean(ask) });
    ask?.();
  }
  function add(questions) {
    queue.push(...questions);
    if (!model.read().checking) next();
  }

  const checkFolder = ({ key, branch, path }) => () => {
    patchRow("folders", key, { state: "checking" });
    const stays = reason => { patchRow("folders", key, { state: "stays", reason }); next(); };
    request({ action: "check_cleanup", branches: [branch] }, ({ kept }) => {
      if (kept) { stays(kept); return; }
      patchRow("folders", key, { state: "clear" });
      measureFolder({ key, path })();
    }, stays);
  };
  const measureFolder = ({ key, path }) => () => {
    request({ action: "measure_folder", worktree: path },
      ({ bytes }) => { patchRow("folders", key, { bytes }); next(); },
      // Its size is all that is missing, and the row says so.
      () => { patchRow("folders", key, { bytes: null, unmeasured: true }); next(); });
  };
  const checkSaved = ({ key, commit }) => () => {
    patchRow("saved", key, { state: "checking" });
    request({ action: "check_saved_work", commit },
      ({ kept }) => { patchRow("saved", key, kept ? { state: "stays", reason: kept } : { state: "clear" }); next(); },
      reason => { patchRow("saved", key, { state: "stays", reason }); next(); });
  };

  function reload() {
    waiting.clear();
    queue = [];
    interrupted = false;
    model.update(({ showAll }) => ({ ...INITIAL, showAll }));
    request({ action: "load" }, ({ view }) => {
      const rows = view.worktrees.map(row => {
        const reason = row.kept || (row.branch ? null : "No branch is checked out");
        return { key: row.path, path: row.path, place: row.place, branch: row.branch, readable: row.readable,
          state: reason ? "stays" : "waiting", reason, bytes: null };
      });
      patch({ base: view.base, folders: { rows, error: null } });
      add(rows.filter(row => row.state === "waiting").map(checkFolder));
    }, error => patchSection("folders", { error }));
    request({ action: "saved_work" }, ({ saved_work: { total, copies } }) => {
      const rows = copies.map(copy => ({ key: `${copy.commit}:${copy.branch}:${copy.saved_at}`, commit: copy.commit, branch: copy.branch,
        savedAt: copy.saved_at, files: copy.files, fileCount: copy.file_count, state: "waiting", reason: null }));
      patch({ saved: { rows, total, error: null } });
      add(rows.map(checkSaved));
    }, error => patchSection("saved", { error }));
    request({ action: "unused_projects" }, ({ unused_projects: { total, bytes, projects } }) => patch({ projects: {
      rows: projects.map(project => ({ key: project.id, folder: project.folder, lastUsed: project.last_used, bytes: project.bytes, state: "clear" })),
      total, bytes, error: null,
    } }), error => patchSection("projects", { error }));
  }

  const actions = {
    reload,
    back: () => onBack(),
    showAll: list => model.update(state => ({ ...state, showAll: { ...state.showAll, [list]: true } })),
    // What stays can be large too: its size tells what is worth finishing.
    measureStaying: () => {
      const rows = model.read().folders.rows.filter(row => row.state === "stays" && row.readable && row.bytes === null && !row.unmeasured);
      add(rows.map(measureFolder));
      patchSection("folders", { measured: true });
    },
  };
  const container = createDetachedIslandContainer(document);
  const island = mountIsland("clearable-screen", container, { store: model, actions });

  function stop() {
    const cut = waiting.size > 0;
    waiting.clear();
    queue = [];
    patch({ checking: false });
    return cut;
  }
  return Object.freeze({
    element: container,
    setShown(show) {
      shown = show;
      if (show) reload();
      else { stop(); interrupted = false; }
    },
    updateConnection(connected) {
      if (!connected) {
        if (stop()) {
          interrupted = true;
          patch({ interrupted: CONNECTION_LOST });
        }
      } else if (interrupted && shown) reload();
    },
    dispose() { release(); island.unmount(); },
  });
}
