import { mountIsland } from "./react/islands.js";

const islands = new WeakMap();

export function renderMigrationModal({ modalEl, dialogEl, state, onMigrate, onLeave }) {
  const props = { modalEl, dialogEl, model: state?.migrationModal, onMigrate, onLeave };
  const island = islands.get(dialogEl);
  if (island) island.update(props);
  else islands.set(dialogEl, mountIsland("migration-modal", dialogEl, props));
}
