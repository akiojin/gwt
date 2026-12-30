import { createIslandContainer, mountIsland } from "./react/islands.js";
import { say } from "./say.js";

// What a computer that knew registered agents is told once (work-slots
// FR-025), and what the overall Project Manager changes for one that worked
// without it (first-run-setup FR-023). The backend keeps saying it until the person has read it, so a
// page that was closed too early loses nothing.

function linesOf({ worker_count: count, earlier_personalities: texts }) {
  const now = Number.isInteger(count)
    ? `Tasks at once on this computer: ${count}. `
    : "";
  return [
    say`gwt picks a tool and an account for each task by itself.`,
    say`${now}You can change the number in Settings, under Tasks.`,
    say`The names your agents had stay in the history, and running work goes on.`,
    ...(texts?.length
      ? [say`What you wrote about how each agent should work is no longer used. You can read and copy it in Settings, under Tasks.`]
      : []),
  ];
}

const OVERALL_PM_LINES = [
  say`Write to it here. It passes what you say on to the Project Manager of the right project, and tells you here what comes back.`,
  say`Each project keeps its own Project Manager, its settings and its conversation. Running work goes on.`,
  say`It is one more agent that runs, so it uses some of your plans too.`,
];

// One at a time: the next one shows once this one was read.
function noticeOf(event) {
  if (event.registration_notice) return { title: say`You no longer register agents`, lines: linesOf(event), read: "registration_notice_read" };
  if (event.overall_pm_notice) return { title: say`One Project Manager for all your projects`, lines: OVERALL_PM_LINES, read: "overall_pm_notice_read" };
  return null;
}

export function createRegistrationNotice({ container, send }) {
  let island = null;
  return {
    receive(event) {
      const notice = noticeOf(event);
      if (!notice) {
        island?.unmount();
        island = null;
        return;
      }
      const { title, lines, read } = notice;
      const props = { title, lines, actions: { read: () => send({ kind: "update_machine_settings", [read]: true }) } };
      if (island) island.update(props);
      else island = mountIsland("registration-notice", createIslandContainer(container), props);
    },
  };
}
