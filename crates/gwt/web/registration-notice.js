import { createIslandContainer, mountIsland } from "./react/islands.js";

// What a computer that knew registered agents is told once (work-slots
// FR-025). The backend keeps saying it until the person has read it, so a
// page that was closed too early loses nothing.

function linesOf({ worker_count: count, earlier_personalities: texts }) {
  const now = Number.isInteger(count)
    ? `Up to ${count} ${count === 1 ? "task runs" : "tasks run"} at once on this computer. `
    : "";
  return [
    "gwt picks a tool and an account for each task by itself.",
    `${now}You can change the number in Settings, under Tasks.`,
    "The names your agents had stay in the history, and running work goes on.",
    ...(texts?.length
      ? ["What you wrote about how each agent should work is no longer used. You can read and copy it in Settings, under Tasks."]
      : []),
  ];
}

export function createRegistrationNotice({ container, send }) {
  let island = null;
  const actions = { read: () => send({ kind: "update_machine_settings", registration_notice_read: true }) };
  return {
    receive(event) {
      if (!event.registration_notice) {
        island?.unmount();
        island = null;
        return;
      }
      const props = { lines: linesOf(event), actions };
      if (island) island.update(props);
      else island = mountIsland("registration-notice", createIslandContainer(container), props);
    },
  };
}
