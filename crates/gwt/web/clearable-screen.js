import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { isPushed } from "./repository-screen.js";

// What can be cleared (SPEC repository-browser-window FR-100 to FR-106):
// folders of finished tasks, changes set aside before a cleanup, and records of
// projects nobody uses anymore. Rendered by the React surface `ClearableScreen`.
//
// This host reads the three lists and then asks about one row at a time, so
// closing the screen ends the reading with the row under way. Nothing is polled.
// Rows can be picked and cleared only after a person switched that on; the
// backend checks the switch and every row again.

// What is asked before something goes, and what is said after. The questions are
// what `confirm-sheet.js` takes: a text, then its title and button.
const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;

const CLEARING_COPY = Object.freeze({
  allow: [
    "You can then choose what to delete or move aside here.\nNothing goes by itself, and gwt checks each thing once more right before it goes.\nThis applies to every project on this computer.",
    { title: "Let this screen clear things?", action: "Allow", danger: false },
  ],
  keepFor: days => [
    `Once a day, gwt deletes the saved changes older than ${days} days in every project it runs tasks for on this computer.\nOnly those with everything already in the base branch go. The others stay, however old they are.`,
    { title: "Delete old saved changes by themselves?", action: "Turn on" },
  ],
  saved: {
    ask: (count, base) => [
      `Everything in ${count === 1 ? "it" : "them"} is in ${base ? `origin/${base}` : "the base branch"}.\ngwt checks once more, and keeps any that holds something else.`,
      { title: `Delete ${plural(count, "saved change")}?`, action: "Delete" },
    ],
    done: (gone, kept) => `${plural(gone, "saved change")} deleted.${kept ? ` ${kept} ${kept === 1 ? "stays" : "stay"}, and the list says why.` : ""}`,
  },
  projects: {
    ask: count => [
      `gwt moves ${count === 1 ? "it" : "them"} to a folder of its own and deletes nothing.\nThat frees no space until you delete that folder yourself.`,
      { title: `Move the records of ${plural(count, "project")} aside?`, action: "Move aside", danger: false },
    ],
    done: (moved, folder) => `The records of ${plural(moved, "project")} are now in ${folder}. Nothing was deleted. To free the space, delete that folder yourself.`,
  },
});

// Other screens count their requests from elsewhere on the same replies.
const FIRST_REQUEST = 1_000_000_000;
const NOT_CONNECTED = "Not connected to gwt. Try again once the connection is back.";
const CONNECTION_LOST = "The connection was lost before everything was checked. It starts again once gwt is back.";

const CONNECTION_LOST_WHILE_CHANGING = "The connection was lost before gwt answered, so this may or may not have happened. It is read again once gwt is back.";

// `rows` is null until the list was read. A row is waiting, checking, clear or
// stays; `reason` says why it stays.
const SECTION = Object.freeze({ rows: null, error: null });
const INITIAL = Object.freeze({
  base: null, folders: SECTION, saved: { ...SECTION, total: 0 }, projects: { ...SECTION, total: 0, bytes: 0 },
  checking: false, interrupted: null, showAll: Object.freeze({}),
  // `clearing` is null until the setting was read. `everyProject`: also those
  // the listing had no room for.
  clearing: null, setting: Object.freeze({ saving: false, error: null }),
  picked: Object.freeze({ folders: [], saved: [], projects: [] }), everyProject: false,
  acting: null, done: Object.freeze({}),
});

export function createClearableScreen({ document, send, repliesModel, onBack, onCleanUp, confirm, scheduleFrame }) {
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

  // `change`: the request changes something, so its answer still counts after the
  // screen was left or read again.
  function request(message, onReply, onFail, change = false) {
    lastRequest += 1;
    const requestId = lastRequest;
    waiting.set(requestId, { onReply, onFail, change });
    if (send({ kind: "repository", request_id: requestId, ...message }) === "unavailable") {
      waiting.delete(requestId);
      onFail(NOT_CONNECTED);
    }
  }

  const release = repliesModel.subscribe(state => state.reply, reply => {
    if (reply?.kind === "branch_cleanup_result") {
      if (shown) showCleanedUp(reply.results ?? []);
      return;
    }
    const entry = reply && waiting.get(reply.request_id);
    if (!entry) return;
    waiting.delete(reply.request_id);
    if (reply.reply === "refused") entry.onFail(reply.message);
    else entry.onReply(reply);
  });

  const forgetReads = () => {
    for (const [id, { change }] of waiting) if (!change) waiting.delete(id);
  };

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

  const say = (section, text, failed = false) => model.update(state => ({ ...state, done: { ...state.done, [section]: { text, failed } } }));
  const pick = (section, keys, everyProject = false) => model.update(state => ({
    ...state, picked: { ...state.picked, [section]: keys }, everyProject: section === "projects" ? everyProject : state.everyProject,
  }));
  // Rows that went leave the list, and one that stays after all says why.
  function settleRows(section, gone, stayed) {
    model.update(state => {
      const { rows } = state[section];
      if (!rows) return state;
      const left = rows.filter(row => !gone(row));
      return {
        ...state,
        [section]: { ...state[section], rows: left.map(row => {
          const reason = stayed(row);
          return reason ? { ...row, state: "stays", reason } : row;
        }), total: (state[section].total ?? rows.length) - (rows.length - left.length) },
        picked: { ...state.picked, [section]: [] },
      };
    });
  }

  function showCleanedUp(results) {
    const of = new Map(results.map(result => [result.branch, result]));
    settleRows("folders", row => ["success", "partial"].includes(of.get(row.branch)?.status),
      row => of.get(row.branch)?.status === "failed" && of.get(row.branch).message);
  }

  function saveSetting(changes) {
    patch({ setting: { saving: true, error: null } });
    request({ action: "set_clearing", ...changes },
      ({ clearing }) => patch({ clearing, setting: INITIAL.setting, picked: INITIAL.picked, everyProject: false }),
      error => patch({ setting: { saving: false, error } }), true);
  }

  function deleteSaved(commits) {
    patch({ acting: "saved" });
    request({ action: "clear_saved_work", commits }, ({ cleared: { commits: gone, kept } }) => {
      patch({ acting: null });
      const reasons = new Map(kept.map(({ commit, reason }) => [commit, reason]));
      settleRows("saved", row => gone.includes(row.commit), row => reasons.get(row.commit));
      say("saved", CLEARING_COPY.saved.done(gone.length, kept.length));
    }, error => { patch({ acting: null }); say("saved", error, true); }, true);
  }

  function moveProjects(choice) {
    patch({ acting: "projects" });
    request({ action: "set_projects_aside", ...choice },
      ({ moved, folder }) => {
        patch({ acting: null });
        say("projects", CLEARING_COPY.projects.done(moved, folder));
        if (shown) readProjects();
      }, error => {
        patch({ acting: null });
        say("projects", error, true);
        if (shown) readProjects();
      }, true);
  }

  function readProjects() {
    pick("projects", []);
    request({ action: "unused_projects" }, ({ unused_projects: { total, bytes, manifest, projects } }) => patch({ projects: {
      rows: projects.map(project => ({ key: project.id, folder: project.folder, lastUsed: project.last_used, bytes: project.bytes, state: "clear" })),
      total, bytes, manifest, error: null,
    } }), error => patchSection("projects", { rows: null, total: 0, bytes: 0, error }));
  }

  function reload() {
    forgetReads();
    queue = [];
    interrupted = false;
    // What the last change came to stays: it says where things went.
    model.update(({ showAll, setting, acting, done }) => ({ ...INITIAL, showAll, setting, acting, done }));
    request({ action: "load" }, ({ view }) => {
      const rows = view.worktrees.map(row => {
        const reason = row.kept || (row.branch ? null : "No branch is checked out");
        return { key: row.path, path: row.path, place: row.place, branch: row.branch, readable: row.readable,
          state: reason ? "stays" : "waiting", reason, bytes: null };
      });
      patch({ base: view.base, folders: { rows: rows.map(row => ({ ...row, pushed: isPushed(view, row.branch) })), error: null } });
      add(rows.filter(row => row.state === "waiting").map(checkFolder));
    }, error => patchSection("folders", { error }));
    request({ action: "saved_work" }, ({ saved_work: { total, copies } }) => {
      const rows = copies.map(copy => ({ key: `${copy.commit}:${copy.branch}:${copy.saved_at}`, commit: copy.commit, branch: copy.branch,
        savedAt: copy.saved_at, files: copy.files, fileCount: copy.file_count, state: "waiting", reason: null }));
      patch({ saved: { rows, total, error: null } });
      add(rows.map(checkSaved));
    }, error => patchSection("saved", { error }));
    readProjects();
    request({ action: "clearing" }, ({ clearing }) => patch({ clearing }), error => patch({ setting: { saving: false, error } }));
  }

  const actions = {
    reload: () => { patch({ done: INITIAL.done, setting: INITIAL.setting }); reload(); },
    back: () => onBack(),
    showAll: list => model.update(state => ({ ...state, showAll: { ...state.showAll, [list]: true } })),
    // What stays can be large too: its size tells what is worth finishing.
    measureStaying: () => {
      const rows = model.read().folders.rows.filter(row => row.state === "stays" && row.readable && row.bytes === null && !row.unmeasured);
      add(rows.map(measureFolder));
      patchSection("folders", { measured: true });
    },
    setAllowed: async allowed => {
      if (allowed && !await confirm(...CLEARING_COPY.allow)) return;
      // How long saved changes are kept is chosen anew each time.
      saveSetting({ allowed, saved_work_days: 0 });
    },
    setDays: async days => {
      if (days && !await confirm(...CLEARING_COPY.keepFor(days))) return;
      saveSetting({ saved_work_days: days });
    },
    toggle: (section, key) => {
      const { picked } = model.read();
      pick(section, picked[section].includes(key) ? picked[section].filter(other => other !== key) : [...picked[section], key]);
    },
    pickAll: section => pick(section, model.read()[section].rows.filter(row => row.state === "clear").map(row => row.key), true),
    pickNone: section => pick(section, []),
    clear: async section => {
      // As the person saw it: the lists may be read again behind the question.
      const { picked, everyProject, folders, saved, projects, base } = model.read();
      if (section === "folders") {
        onCleanUp({ base, kept: [], ready: folders.rows.filter(row => picked.folders.includes(row.key)).map(({ branch, pushed }) => ({ branch, pushed })) });
        return;
      }
      const commits = [...new Set((saved.rows ?? []).filter(row => picked.saved.includes(row.key)).map(row => row.commit))];
      const count = section === "projects" && everyProject ? projects.total : picked[section].length;
      if (!await confirm(...CLEARING_COPY[section].ask(count, base))) return;
      if (section === "saved") deleteSaved(commits);
      else moveProjects({ manifest: projects.manifest, projects: everyProject ? [] : picked.projects, all: everyProject });
    },
  };
  const container = createDetachedIslandContainer(document);
  const island = mountIsland("clearable-screen", container, { store: model, actions });

  function stop() {
    const cut = waiting.size > 0;
    forgetReads();
    queue = [];
    patch({ checking: false });
    return cut;
  }
  return Object.freeze({
    element: container,
    setShown(show) {
      shown = show;
      if (show) reload();
      else {
        stop();
        interrupted = false;
        // It was seen. What comes in from now on waits for the next visit.
        patch({ done: INITIAL.done });
      }
    },
    updateConnection(connected) {
      if (!connected) {
        const cut = stop();
        // No answer comes anymore, and what is left is read on the next connection.
        for (const { onFail } of waiting.values()) onFail(CONNECTION_LOST_WHILE_CHANGING);
        waiting.clear();
        if (cut) {
          interrupted = true;
          patch({ interrupted: CONNECTION_LOST });
        }
      } else if (interrupted && shown) reload();
    },
    dispose() { release(); island.unmount(); },
  });
}
