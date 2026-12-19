import { createFocusTrap } from "./focus-trap.js";
import { mountIsland } from "./react/islands.js";

const islands = new WeakMap();

export function renderMigrationModal({ modalEl, dialogEl, state, onMigrate, onClose }) {
  const props = { modalEl, dialogEl, model: state?.migrationModal, createTrap: createFocusTrap, onMigrate, onClose };
  const island = islands.get(dialogEl);
  if (island) island.update(props);
  else islands.set(dialogEl, mountIsland("migration-modal", dialogEl, props));
}
