import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { say } from "./say.js";

// Issue #7728: host of the one project stop/start. The status, the Start /
// Stop action and the stop confirmation are drawn by the React surface
// `ProjectAutonomy` (crates/gwt/web-react); the Hub project list and Settings
// mount it through this host, Settings and the Tasks screen as a switch, so
// all send the same `set_project_autonomy`.
export function projectAutonomyOperation({ send, onForceStopResult }) {
  return (running, forceStop, automatic, now) => {
    const result = send(running, forceStop, automatic, now);
    if (forceStop) onForceStopResult?.(result === "unavailable"
      ? say`Force stop was not sent. Reconnect and confirm Force stop again.` : "");
    return result;
  };
}

export function createProjectAutonomyControl({ document, projectTitle = "", send, onForceStopResult, execution = null, switchLabel = "" }) {
  const element = createDetachedIslandContainer(document);
  const title = () => (typeof projectTitle === "function" ? projectTitle() : projectTitle);
  const onSetRunning = projectAutonomyOperation({ send, onForceStopResult });
  let shown = null;
  const props = () => ({ autonomy: shown, execution: execution?.read() ?? null, projectTitle: title(), onSetRunning, switchLabel, showState: Boolean(switchLabel) });
  const island = mountIsland("project-autonomy", element, props());
  const release = execution?.subscribe(() => island.update(props()));
  return {
    element,
    update(autonomy) { shown = autonomy; island.update(props()); },
    unmount() { release?.(); island.unmount(); },
  };
}
