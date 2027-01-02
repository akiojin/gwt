// Project settings: what gwt does with the folders of finished tasks in this
// project (worktree-cleanup FR-022). The Branches screen has the same choice.
import { createUiStateStore } from "./ui-state-store.js";
import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";
import { say } from "./say.js";

// The Branches screen counts its requests from 1 on the same replies.
const FIRST_REQUEST = 2_000_000_000;
const NOT_CONNECTED = say`gwt is not connected. Try again once it is.`;
const EMPTY = Object.freeze({ cleanup: null, pending: false, asking: false, error: "" });

export function createProjectCleanup({ send, repliesModel }) {
  const model = createUiStateStore(EMPTY);
  const set = patch => model.update(state => ({ ...state, ...patch }));
  let request = FIRST_REQUEST;

  function ask(message) {
    request += 1;
    set({ pending: true, asking: false, error: "" });
    if (send({ kind: "repository", request_id: request, ...message }) === "unavailable") set({ pending: false, error: NOT_CONNECTED });
  }

  repliesModel.subscribe(state => state.reply, reply => {
    // A later press already asked for something newer.
    if (!reply || reply.request_id !== request) return;
    if (reply.reply === "auto_cleanup") set({ pending: false, cleanup: reply.auto_cleanup });
    else set({ pending: false, error: reply.message || say`gwt could not read this.` });
  });

  const save = mode => ask({ action: "set_auto_cleanup", mode });
  const actions = Object.freeze({
    // Deleting without being asked each time is confirmed once.
    choose: mode => (mode === "auto" ? set({ asking: true, error: "" }) : save(mode)),
    confirm: () => save("auto"),
    cancel: () => set({ asking: false }),
  });

  return Object.freeze({
    mount(container) {
      model.update(() => EMPTY);
      const host = createIslandContainer(container);
      const island = mountIsland("project-cleanup", host, { store: model, actions });
      ask({ action: "auto_cleanup" });
      return () => {
        request += 1;
        island.unmount();
        removeIslandContainer(host);
      };
    },
  });
}
