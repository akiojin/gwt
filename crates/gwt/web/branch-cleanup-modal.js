import { createFocusTrap } from "./focus-trap.js";
import { mountIsland } from "./react/islands.js";

const islands = new WeakMap();

export function renderBranchCleanupModal({ windowId, state, dialogEl, ...options }) {
  const model = windowId ? state?.cleanupModal : null;
  const props = { ...options, dialogEl, model, createTrap: createFocusTrap };
  const island = islands.get(dialogEl);
  if (island) island.update(props);
  else islands.set(dialogEl, mountIsland("branch-cleanup-modal", dialogEl, props));
}
