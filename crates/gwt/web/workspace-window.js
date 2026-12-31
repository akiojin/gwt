// A window of the project: its element, what its header says, and the body that
// a terminal or another screen fills.
import { createWindowElement, mountIsland, removeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

export function createWorkspaceWindow({ document, id, onTerminalSelect, onPress, onIssueAction, onHome, onRestart, onOpenIssue }) {
  const store = createUiStateStore({ surface: null, preset: null, title: "", tooltip: "", worktree: null, role: "", home: false, restart: false, focused: false, issue: null, reason: "",
    status: { state: "running", label: say`Running`, title: undefined, name: undefined, shown: true } });
  const element = createWindowElement(document, id);
  let body = null, terminalRoot = null;
  const island = mountIsland("workspace-window", element, { id, element, store, onTerminalSelect, onPress, onIssueAction, onHome, onRestart, onOpenIssue,
    onBody: found => { body = found; }, onTerminal: (_id, root) => { terminalRoot = root; } });
  return {
    element,
    body: () => body,
    terminalRoot: () => terminalRoot,
    preset: () => store.read().preset,
    set: change => store.update(state => ({ ...state, ...change })),
    dispose() { island.unmount(); store.dispose(); removeIslandContainer(element); },
  };
}
