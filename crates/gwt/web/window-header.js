// The header of a workspace window: what it shows, and its place in the window.
import { createIslandContainer, mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

export function createWindowHeader({ element, ...handlers }) {
  const store = createUiStateStore({ title: "", tooltip: "", worktree: null, role: "", home: false, restart: false, openIssue: false, reason: "",
    status: { state: "running", label: "Running", title: undefined, name: undefined, shown: true } });
  const island = mountIsland("window-header", createIslandContainer(element, element.querySelector(".window-body")), { store, ...handlers });
  return {
    set: change => store.update(state => ({ ...state, ...change })),
    dispose() { island.unmount(); store.dispose(); },
  };
}
