import { createUiStateStore } from "./ui-state-store.js";
import { createIslandContainer, mountIsland } from "./react/islands.js";

// Where new projects go on this computer (settings-and-profiles FR-036). The
// first setup and Settings show the same value with the same surface,
// `ProjectsFolder`; this host owns the state and every string.

const COPY = {
  title: "Where projects go",
  change: "Change", label: "Folder", choose: "Choose folder…", choosing: "Choosing folder…",
  save: "Put projects here", saving: "Saving…", cancel: "Cancel",
  inside_title: "What gwt makes inside, for example",
};
const HELP = {
  setup: "New projects are made in this folder. You can change this later in Settings.",
  settings: "New projects are made in this folder. Projects you already have stay where they are.",
};

// The folders one project brings, under the chosen one.
function insideOf(folder) {
  const parts = folder.trim().split(/[/\\]+/).filter(Boolean);
  return [
    [0, `${parts.at(-1) || folder.trim()}/`, ""],
    [1, "my-project/", "One for each project"],
    [2, "my-project.git/", "The record of changes"],
    [2, "work/issue-41/", "One for each task, named after its branch"],
  ].map(([depth, name, note]) => ({ depth, name, note }));
}

function viewOf(state) {
  const { path, draft, saving, choosing, connected } = state;
  return {
    ...COPY, help: HELP, path, note: state.note, error: state.error,
    editing: draft !== null, draft: draft ?? "",
    inside: (draft ?? path).trim() ? insideOf(draft ?? path) : [],
    choose: choosing ? COPY.choosing : COPY.choose,
    save: saving ? COPY.saving : COPY.save,
    busy: saving || choosing || !connected,
    canSave: Boolean(draft?.trim()) && !saving && !choosing && connected,
  };
}

const EMPTY = Object.freeze({ path: "", note: "", error: "", draft: null, saving: false, choosing: false, connected: true });

/**
 * @param send forwards a frontend event; answers "unavailable" while the
 *   connection is lost.
 * @param chooseFolder opens the system's folder dialog and answers whether it
 *   did. What becomes of it comes back through `folderChosen`.
 */
export function createProjectsFolder({ send, chooseFolder }) {
  const state = createUiStateStore(EMPTY);
  const model = createUiStateStore(viewOf(EMPTY));
  state.subscribe(current => current, current => model.update(() => viewOf(current)));
  const set = patch => state.update(current => ({ ...current, ...patch }));

  const actions = {
    open: () => set({ draft: state.read().path, error: "" }),
    cancel: () => set({ draft: null, error: "" }),
    type: draft => set({ draft, error: "" }),
    choose: () => { if (chooseFolder()) set({ choosing: true, error: "" }); },
    save: () => {
      const { draft, path } = state.read();
      if (!model.read().canSave) return;
      if (draft.trim() === path) set({ draft: null, error: "" });
      else if (send({ kind: "update_machine_settings", projects_folder: draft.trim() }) !== "unavailable") set({ saving: true, error: "" });
    },
  };

  // Answers whether this was the reply to a folder saved from here.
  function receive(event) {
    const { saving, draft } = state.read();
    set({
      path: event.projects_folder || "", note: event.projects_folder_note || "", saving: false,
      ...(saving ? { error: event.error || "", draft: event.error ? draft : null } : {}),
    });
    return saving;
  }

  return {
    store: model, actions,
    mount: (container, place) => mountIsland("projects-folder", createIslandContainer(container), { store: model, actions, place }),
    receive,
    // The system's own dialog is closed; `path` is what was chosen, if any.
    folderChosen(path, message = "") {
      if (path) set({ draft: path, choosing: false });
      else if (state.read().choosing) set({ choosing: false, error: message });
    },
    connected: () => set({ connected: true }),
    connectionLost: () => set({ connected: false, saving: false, choosing: false }),
  };
}
