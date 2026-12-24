import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";

export function renderCustomAgentEnvEditor({ document, agent, onSave, onCancel }) {
  const container = createDetachedIslandContainer(document);
  mountIsland("custom-agent-env-editor", container, { agent, onSave, onCancel });
  return container;
}
