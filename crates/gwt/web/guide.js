import { createIslandContainer, mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

// "How to use gwt" (settings-and-profiles FR-041): short answers to what people
// ask most, opened from the settings. Nothing here depends on the project.
const TOPICS = Object.freeze([
  { id: "ask", title: say`What you can ask the Project Manager`,
    text: say`Write as you would to a person: what you want made or fixed, what comes first, what to stop, or what to tell you every Monday. It asks back when something is unclear, and makes the tasks itself.` },
  { id: "needs", title: say`What “Needs you” means`,
    text: say`The Project Manager or an agent waits for your answer there. As soon as you answer, the task that waited goes on.` },
  { id: "home", title: say`Home, and the screens of a project`,
    text: say`On Home you talk about all of your projects. To talk about one project alone, choose it on the left: its tasks, specs, search and branches are there too. The number beside a project is how many answers it waits for.` },
  { id: "tasks", title: say`Why a task has not started`,
    text: say`Tasks start by themselves while “Run automatically” is on, in the order of the queue. A task that is not queued waits for you or the Project Manager to queue it. Open the task to see what it waits for.` },
  { id: "accounts", title: say`When a plan reaches its limit`,
    text: say`gwt goes on with the next account that has room, in the order under Tools and accounts. When every account is at its limit, the work waits until one has room again.` },
  { id: "stop", title: say`Stop the work`,
    text: say`Stop one task on its own page, or a whole project in its settings, where agents at work finish first. Nothing is deleted, and you can start again. The Project Manager does not start a project again that you stopped.` },
  { id: "worktrees", title: say`Clean up worktrees`,
    text: say`A worktree that no task uses and that has no unsaved changes can be deleted on the Branches screen of its project. gwt keeps every worktree it cannot prove safe to delete.` },
  { id: "terminals", title: say`When a task cannot open a terminal`,
    text: say`Every task runs in a terminal, and a computer has only so many. When a task says that it could not open one, close the terminals you no longer use and start the task again.` },
  { id: "phone", title: say`Use gwt from your phone`,
    text: say`Turn on Phone connection under Phone & system in gwt settings, press “Add a phone”, and read the code with the phone. The phone then talks to this computer directly. It is still being tested.` },
]);

export function createGuide({ document }) {
  const store = createUiStateStore({ open: false });
  const set = open => store.update(() => ({ open }));
  mountIsland("guide", createIslandContainer(document.body), { store, topics: TOPICS, onClose: () => set(false) });
  return { open: () => set(true) };
}
