import { createIslandContainer, mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

// "How to use gwt" (settings-and-profiles FR-038): short answers to what people
// ask most, opened from the settings. Nothing here depends on the project.
const TOPICS = Object.freeze([
  { id: "needs", title: "What “Needs you” means",
    text: "The Project Manager or an agent waits for your answer there. As soon as you answer, the task that waited goes on." },
  { id: "home", title: "Home, and the screens of a project",
    text: "On Home you talk about all of your projects. To talk about one project alone, choose it on the left: its tasks, specs, search and branches are there too. The number beside a project is how many answers it waits for." },
  { id: "worktrees", title: "Clean up worktrees",
    text: "A worktree that no task uses and that has no unsaved changes can be deleted on the Branches screen of its project. gwt keeps every worktree it cannot prove safe to delete." },
  { id: "terminals", title: "When a task cannot open a terminal",
    text: "Every task runs in a terminal, and a computer has only so many. When a task says that it could not open one, close the terminals you no longer use and start the task again." },
]);

export function createGuide({ document }) {
  const store = createUiStateStore({ open: false });
  const set = open => store.update(() => ({ open }));
  mountIsland("guide", createIslandContainer(document.body), { store, topics: TOPICS, onClose: () => set(false) });
  return { open: () => set(true) };
}
