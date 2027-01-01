import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { isPushed } from "./repository-screen.js";
import { sizeInWords } from "./size-format.js";

// What can be cleared (SPEC repository-browser-window FR-100 to FR-109):
// folders of finished tasks, build caches, changes set aside before a cleanup,
// and records of projects nobody uses anymore. Rendered by the React surface `ClearableScreen`.
//
// This host reads the lists and then asks about one row at a time, so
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
  builds: {
    ask: (count, bytes) => [
      `This deletes ${count === 1 ? "its target folder" : "their target folders"}${bytes ? ` and frees about ${sizeInWords(bytes)}` : ""}. The next build starts from nothing and takes longer.\nYour work stays, also what is not committed. gwt checks once more, and keeps any that is in use.`,
      { title: `Delete ${plural(count, "build cache")}?`, action: "Delete" },
    ],
    done: (gone, bytes, kept) => `${plural(gone, "build cache")} deleted${bytes ? `, about ${sizeInWords(bytes)}` : ""}.${kept ? ` ${kept} ${kept === 1 ? "stays" : "stay"}, and the list says why.` : ""}`,
    cut: "The connection was lost: the one under way may still go, and the rest was left as it is.",
  },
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

// A build cache is a row of its own beside the one of its folder.
const buildKey = path => `build:${path}`;
// What the backend may read a folder for.
const MEASURES = new Set(["measure_folder", "check_build_cache"]);
// Other screens count their requests from elsewhere on the same replies.
const FIRST_REQUEST = 1_000_000_000;
const NOT_CONNECTED = "Not connected to gwt. Try again once the connection is back.";
const CONNECTION_LOST = "The connection was lost before everything was checked. It starts again once gwt is back.";

const CONNECTION_LOST_WHILE_CHANGING = "The connection was lost before gwt answered, so this may or may not have happened. It is read again once gwt is back.";

// `rows` is null until the list was read. A row is waiting, checking, clear or
// stays; `reason` says why it stays.
const SECTION = Object.freeze({ rows: null, error: null });
const INITIAL = Object.freeze({
  base: null, folders: SECTION, builds: { ...SECTION, freeBytes: null }, saved: { ...SECTION, total: 0 }, projects: { ...SECTION, total: 0, bytes: 0 },
  checking: false, interrupted: null, showAll: Object.freeze({}),
  // `clearing` is null until the setting was read. `everyProject`: also those
  // the listing had no room for.
  clearing: null, setting: Object.freeze({ saving: false, error: null }),
  picked: Object.freeze({ folders: [], builds: [], saved: [], projects: [] }), everyProject: false,
  // `acting` names the section something goes from; `gone` of `going` are done.
  acting: null, progress: null, done: Object.freeze({}),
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
    waiting.set(requestId, { onReply, onFail, change, measures: MEASURES.has(message.action) });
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
    let measuring = false;
    for (const [id, { change, measures }] of waiting) {
      measuring ||= measures;
      if (!change) waiting.delete(id);
    }
    // A large folder is read for a while; nobody waits for its size anymore.
    if (measuring) {
      lastRequest += 1;
      send({ kind: "repository", request_id: lastRequest, action: "stop_measuring" });
    }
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
      ({ size: { bytes, build_cache: buildBytes } }) => {
        patchRow("folders", key, { bytes, buildBytes });
        // The same reading told the size of its build cache.
        if (model.read().builds.rows) patchRow("builds", buildKey(path), { bytes: buildBytes });
        next();
      },
      // Its size is all that is missing, and the row says so.
      () => { patchRow("folders", key, { bytes: null, unmeasured: true }); next(); });
  };
  const checkBuild = ({ key, path }) => () => {
    const { folders, builds } = model.read();
    const known = folders.rows?.find(row => row.path === path)?.buildBytes;
    // It went, or was found in use, since this was put in the queue.
    if (builds.rows?.find(row => row.key === key)?.state !== "waiting") { next(); return; }
    patchRow("builds", key, { state: "checking" });
    const measured = known !== undefined;
    request({ action: "check_build_cache", worktree: path, measured },
      ({ kept, bytes }) => { patchRow("builds", key, kept ? { state: "stays", reason: kept } : { state: "clear", bytes: measured ? known : bytes }); next(); },
      reason => { patchRow("builds", key, { state: "stays", reason }); next(); });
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
  // The ticks are taken away, or only the one of `key`.
  function settleRows(section, gone, stayed, key = null) {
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
        picked: { ...state.picked, [section]: key === null ? [] : state.picked[section].filter(other => other !== key) },
      };
    });
  }

  function showCleanedUp(results) {
    const of = new Map(results.map(result => [result.branch, result]));
    settleRows("folders", row => ["success", "partial"].includes(of.get(row.branch)?.status),
      row => of.get(row.branch)?.status === "failed" && of.get(row.branch).message);
    // The build cache went with its folder.
    settleRows("builds", row => ["success", "partial"].includes(of.get(row.branch)?.status), () => null);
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

  // One folder at a time: a large cache takes a while, and what is left can
  // still stay as it is.
  function deleteBuilds(rows) {
    let gone = 0;
    let bytes = 0;
    let kept = 0;
    const finish = (text, failed = false) => { patch({ acting: null, progress: null }); say("builds", text, failed); };
    const deleteNext = at => {
      if (at === rows.length) { finish(CLEARING_COPY.builds.done(gone, bytes, kept)); return; }
      const { key, path } = rows[at];
      patch({ acting: "builds", progress: { at: at + 1, of: rows.length } });
      request({ action: "clear_build_cache", worktree: path }, reply => {
        bytes += reply.bytes;
        if (reply.kept) kept += 1;
        else gone += 1;
        settleRows("builds", row => row.key === key && !reply.kept, row => row.key === key && reply.kept, key);
        patchSection("builds", { freeBytes: reply.free_bytes });
        const { bytes: listed } = model.read().builds.rows?.find(row => row.key === key) ?? {};
        // What stays in part is smaller now.
        if (listed) patchRow("builds", key, { bytes: Math.max(0, listed - reply.bytes) });
        model.update(state => (state.folders.rows ? { ...state, folders: { ...state.folders, rows: state.folders.rows.map(row => (
          row.path === path && row.buildBytes !== undefined ? { ...row, bytes: Math.max(0, row.bytes - reply.bytes), buildBytes: Math.max(0, row.buildBytes - reply.bytes) } : row)) } } : state));
        deleteNext(at + 1);
      }, error => finish(gone ? `${CLEARING_COPY.builds.done(gone, bytes, kept)} ${error === CONNECTION_LOST_WHILE_CHANGING ? CLEARING_COPY.builds.cut : error}` : error, true), true);
    };
    deleteNext(0);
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

  // After the folders: their names come from there, and so does the size of a
  // cache whose whole folder was measured.
  function readBuilds() {
    request({ action: "build_caches" }, ({ build_caches: { caches, free_bytes: freeBytes } }) => {
      const folders = new Map(model.read().folders.rows.map(row => [row.key, row]));
      const rows = caches.map(({ worktree, kept }) => {
        const folder = folders.get(worktree);
        return { key: buildKey(worktree), path: worktree, place: folder?.place ?? worktree, branch: folder?.branch ?? null,
          state: kept ? "stays" : "waiting", reason: kept, bytes: folder?.buildBytes ?? null };
      });
      patch({ builds: { rows, error: null, freeBytes } });
      add(rows.filter(row => row.state === "waiting").map(checkBuild));
    }, error => patchSection("builds", { error }));
  }

  function reload() {
    forgetReads();
    queue = [];
    interrupted = false;
    // What the last change came to stays: it says where things went.
    model.update(({ showAll, setting, acting, progress, done }) => ({ ...INITIAL, showAll, setting, acting, progress, done }));
    request({ action: "load" }, ({ view }) => {
      const rows = view.worktrees.map(row => {
        const reason = row.kept || (row.branch ? null : "No branch is checked out");
        return { key: row.path, path: row.path, place: row.place, branch: row.branch, readable: row.readable,
          state: reason ? "stays" : "waiting", reason, bytes: null };
      });
      patch({ base: view.base, folders: { rows: rows.map(row => ({ ...row, pushed: isPushed(view, row.branch) })), error: null } });
      add(rows.filter(row => row.state === "waiting").map(checkFolder));
      readBuilds();
    }, error => { patchSection("folders", { error }); patchSection("builds", { error }); });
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
      const { picked, everyProject, folders, builds, saved, projects, base } = model.read();
      if (section === "folders") {
        onCleanUp({ base, kept: [], ready: folders.rows.filter(row => picked.folders.includes(row.key)).map(({ branch, pushed }) => ({ branch, pushed })) });
        return;
      }
      if (section === "builds") {
        const rows = builds.rows.filter(row => picked.builds.includes(row.key));
        if (await confirm(...CLEARING_COPY.builds.ask(rows.length, rows.reduce((sum, { bytes }) => sum + (bytes ?? 0), 0)))) deleteBuilds(rows);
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
