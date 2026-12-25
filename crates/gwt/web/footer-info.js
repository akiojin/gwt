// The bar at the bottom: the version of gwt, and whether the Project Manager runs.
import { mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

// Issue #8511: once pm_status arrives it decides running, not the pane alone.
function projectManagerFooter({ pmWindow = null, paused = false, projectStatus = null } = {}) {
  const known = projectStatus?.kind === "loading" ? null : projectStatus;
  const running = known ? known.kind === "running"
    : pmWindow && pmWindow.status !== "stopped" && pmWindow.status !== "error";
  const state = known?.kind === "starting" ? "starting" : running ? "running" : pmWindow ? "stopped" : "absent";
  return {
    state, paused: String(paused),
    title: [known?.text || `Project Manager (${state})`, known?.patrol, paused && "Autonomous loop paused"].filter(Boolean).join(" · "),
  };
}

export function createFooterInfo({ document, onVersion }) {
  const store = createUiStateStore({ version: "", pm: projectManagerFooter() });
  mountIsland("footer-info", document.getElementById("app-foot-info"), { store, onVersion });
  return {
    setVersion: version => store.update(state => state.version === version ? state : { ...state, version }),
    setProjectManager: facts => store.update(state => ({ ...state, pm: projectManagerFooter(facts) })),
  };
}
