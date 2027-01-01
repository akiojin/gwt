import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";

// The Branches screen of a project (SPEC repository-browser-window
// FR-077 to FR-097, SPEC 7007). Rendered by the React surface
// `RepositoryScreen` (crates/gwt/web-react). This host asks the backend for
// the repository, for what a cleanup would keep and for files, and keeps what
// the screen is doing. Nothing is polled: it reads when the screen opens, on
// Refresh and after a cleanup. GitHub itself is asked only when a person checks.

// The backend knows this screen by a fixed id; it is not a backend window.
export const REPOSITORY_SCREEN_ID = "repository-screen";

const NOT_CONNECTED = "Not connected to gwt. Try again once the connection is back.";
const WORKTREE_GONE = "The worktree this file is in can't be read anymore. It may have been moved or cleaned up.";
const CONNECTION_LOST = "The connection was lost before the answer came. Try again.";

const INITIAL = Object.freeze({
  loaded: false, loading: false, error: null, view: null,
  selected: Object.freeze([]), showAll: Object.freeze({ branches: false, github: false, worktrees: false }),
  github: Object.freeze({ checking: false, error: null }),
  checking: null, checkError: null, savedCopied: null,
  auto: Object.freeze({ saving: false, confirm: false, error: null }),
  files: Object.freeze({ worktree: null, folders: {}, path: null, content: null, loading: false, error: null, copied: null, jump: 0 }),
});

// Branches a person may pick for a cleanup: what the listing found no reason
// to keep. Whether they can really go is only known once each one is checked.
function cleanupCandidates(view) {
  const worktrees = (view?.worktrees || []).filter(row => row.branch && !row.kept).map(row => row.branch);
  const alone = (view?.branches || []).filter(row => !row.kept).map(row => row.name);
  return { worktrees, alone, all: [...new Set([...worktrees, ...alone])] };
}

// Whether `branch` still has the branch of the same name on GitHub.
export function isPushed(view, branch) {
  const row = view.branches.find(candidate => candidate.name === branch);
  return Boolean(row && !row.upstream_gone && row.upstream === `origin/${branch}`);
}

export function createRepositoryScreen({
  document, send, repliesModel, onOpenIssue, onOpenWindow, onStart, onCleanUp, onOpenClearable = () => {},
  // The tasks that run now with what each does (side-list.js).
  side = createUiStateStore({ tasks: [], more: [] }),
  copyText = async () => { throw new Error("no clipboard"); }, scheduleFrame,
}) {
  const model = createUiStateStore(INITIAL, { scheduleFrame });
  let nextRequestId = 1;
  // The newest request of each slot; an answer to any older one is dropped.
  const waiting = new Map();
  let interrupted = false;
  // The file another screen asked to show, until the repository is read.
  let wanted = null;
  let jumps = 0;

  const patch = changes => model.update(state => ({ ...state, ...changes }));
  const patchFiles = changes => model.update(state => ({ ...state, files: { ...state.files, ...changes } }));
  const patchFolder = (path, folder) => model.update(state => ({
    ...state,
    files: { ...state.files, folders: { ...state.files.folders, [path]: { ...state.files.folders[path], ...folder } } },
  }));

  function request(slot, message, onReply, onFail) {
    const requestId = nextRequestId++;
    waiting.set(slot, { requestId, onReply, onFail });
    if (send({ kind: "repository", request_id: requestId, ...message }) === "unavailable") {
      waiting.delete(slot);
      onFail(NOT_CONNECTED);
    }
  }

  const release = repliesModel.subscribe(state => state.reply, reply => {
    if (!reply) return;
    // A cleanup may have changed what the screen shows; opening it reads anyway.
    if (reply.kind === "branch_cleanup_result") {
      if (!container.hidden) reload();
      return;
    }
    const slot = [...waiting].find(([, entry]) => entry.requestId === reply.request_id)?.[0];
    if (slot === undefined) return;
    const { onReply, onFail } = waiting.get(slot);
    // A check answers once per branch; everything else answers once.
    if (reply.reply !== "cleanup_check" || reply.index >= reply.total) waiting.delete(slot);
    if (reply.reply === "refused") onFail(reply.message);
    else onReply(reply);
  });

  function reload() {
    waiting.delete("check");
    patch({ loading: true, error: null, checking: null, checkError: null, savedCopied: null });
    request("load", { action: "load" }, ({ view }) => show(view), error => patch({ loading: false, error }));
  }

  function checkGithub() {
    if (model.read().github.checking) return;
    patch({ github: { checking: true, error: null } });
    request("github", { action: "check_github" }, ({ view }) => {
      // A read under way may have looked before the fetch, and this answer
      // before what that read is for: both give way to a new one.
      const reading = waiting.has("load");
      patch({ github: INITIAL.github });
      show(view);
      if (reading) reload();
    }, error => patch({ github: { checking: false, error } }));
  }

  function show(view) {
    const allowed = new Set(cleanupCandidates(view).all);
    const { files } = model.read();
    const readable = view.worktrees.filter(row => row.readable);
    const shown = readable.find(row => row.path === files.worktree);
    model.update(state => ({
      ...state, loaded: true, loading: false, error: null, view,
      selected: state.selected.filter(branch => allowed.has(branch)),
    }));
    if (!shown && !findWanted(readable)) openWorktree((readable.find(row => !row.pm) ?? readable[0])?.path ?? null);
    else if (shown && files.folders[""]?.error) openFolder("");
    if (wanted) showWanted(readable);
  }

  function openWorktree(path) {
    for (const slot of [...waiting.keys()]) {
      if (slot === "file" || slot.startsWith("folder:")) waiting.delete(slot);
    }
    patchFiles({ worktree: path, folders: {}, path: null, content: null, loading: false, error: null, copied: null, jump: 0 });
    if (path !== null) openFolder("");
  }

  // Another screen knows a worktree by its real path, which can be written
  // differently here; a branch is checked out in one worktree at most.
  const findWanted = readable => wanted && (readable.find(row => row.path === wanted.worktree)
    || readable.find(row => wanted.branch && row.branch === wanted.branch));

  function showWanted(readable) {
    const { path } = wanted;
    const row = findWanted(readable);
    wanted = null;
    if (!row) {
      waiting.delete("file");
      patchFiles({ path, content: null, loading: false, error: WORKTREE_GONE, copied: null, jump: ++jumps });
      return;
    }
    if (row.path !== model.read().files.worktree) openWorktree(row.path);
    else openFolder("");
    const names = path.split("/");
    for (let depth = 1; depth < names.length; depth += 1) openFolder(names.slice(0, depth).join("/"));
    readFile(path, ++jumps);
  }

  function openFolder(directory) {
    const { worktree } = model.read().files;
    patchFolder(directory, { open: true, loading: true, error: null });
    request(`folder:${directory}`, { action: "list_files", worktree, directory },
      ({ entries, truncated }) => patchFolder(directory, { loading: false, entries, truncated }),
      error => patchFolder(directory, { loading: false, error }));
  }

  // `jump` brings the file into sight; a file chosen here already is.
  function readFile(path, jump = 0) {
    const { worktree } = model.read().files;
    patchFiles({ path, content: null, loading: true, error: null, copied: null, jump });
    request("file", { action: "read_file", worktree, path },
      ({ content }) => patchFiles({ loading: false, content }),
      error => patchFiles({ loading: false, error }));
  }

  function check() {
    const { selected, checking } = model.read();
    if (!selected.length || checking) return;
    const checks = [];
    patch({ checking: { done: 0, total: selected.length }, checkError: null });
    request("check", { action: "check_cleanup", branches: [...selected] }, reply => {
      checks.push({ branch: reply.branch, kept: reply.kept ?? null });
      if (reply.index < reply.total) {
        patch({ checking: { done: reply.index, total: reply.total } });
        return;
      }
      patch({ checking: null });
      const { view } = model.read();
      onCleanUp({
        base: view.base,
        ready: checks.filter(entry => !entry.kept).map(({ branch }) => ({ branch, pushed: isPushed(view, branch) })),
        kept: checks.filter(entry => entry.kept).map(({ branch, kept }) => ({ branch, reason: kept })),
      });
    }, error => patch({ checking: null, checkError: error }));
  }

  function saveAuto(mode) {
    model.update(state => ({ ...state, auto: { saving: true, confirm: false, error: null } }));
    request("auto", { action: "set_auto_cleanup", mode }, ({ auto_cleanup: next }) => model.update(state => ({
      ...state, auto: INITIAL.auto, view: { ...state.view, auto_cleanup: next },
    })), error => model.update(state => ({ ...state, auto: { saving: false, confirm: false, error } })));
  }

  const actions = {
    reload,
    toggle: branch => model.update(state => ({
      ...state, checkError: null,
      selected: state.selected.includes(branch)
        ? state.selected.filter(candidate => candidate !== branch) : [...state.selected, branch],
    })),
    selectMerged: () => model.update(state => ({ ...state, checkError: null, selected: cleanupCandidates(state.view).worktrees })),
    clearSelection: () => patch({ selected: [], checkError: null }),
    showAll: section => model.update(state => ({ ...state, showAll: { ...state.showAll, [section]: true } })),
    check,
    checkGithub,
    openIssue: number => onOpenIssue(number),
    openConversation: windowId => onOpenWindow(windowId),
    start: branch => onStart(branch),
    openClearable: () => onOpenClearable(),
    openWorktree: path => { wanted = null; openWorktree(path); },
    toggleFolder: directory => {
      patchFiles({ jump: 0 });
      const folder = model.read().files.folders[directory];
      if (folder?.open) patchFolder(directory, { open: false });
      else if (folder?.entries) patchFolder(directory, { open: true });
      else openFolder(directory);
    },
    openFile: path => { wanted = null; readFile(path); },
    copyPath: async path => {
      let copied = "Path copied.";
      try { await copyText(path); } catch { copied = "The path could not be copied."; }
      if (model.read().files.path === path) patchFiles({ copied });
    },
    copyRestore: async ({ commit, restore }) => {
      patch({ savedCopied: null });
      let copied = true;
      try { await copyText(restore); } catch { copied = false; }
      patch({ savedCopied: { commit, copied } });
    },
    // Removing files without being asked each time is confirmed once.
    chooseAuto: mode => {
      if (mode === "auto") model.update(state => ({ ...state, auto: { saving: false, confirm: true, error: null } }));
      else saveAuto(mode);
    },
    confirmAuto: () => saveAuto("auto"),
    cancelAuto: () => model.update(state => ({ ...state, auto: INITIAL.auto })),
  };
  const container = createDetachedIslandContainer(document);
  const island = mountIsland("repository-screen", container, { store: model, side, actions });

  // A lost connection answers nothing anymore: say so instead of waiting, and
  // read the repository again if that read was the one cut off.
  function updateConnection(connected) {
    if (connected) {
      if (!interrupted) return;
      interrupted = false;
      reload();
      return;
    }
    interrupted ||= waiting.has("load");
    const cut = [...waiting.values()];
    waiting.clear();
    for (const { onFail } of cut) onFail(CONNECTION_LOST);
  }
  return {
    element: container, reload, updateConnection,
    // Show one file of a worktree. Opening the screen reads the repository, so
    // only a screen that is open already has to read it here.
    showFile(target) {
      wanted = target;
      if (!container.hidden) reload();
    },
    dispose() { release(); island.unmount(); },
  };
}
