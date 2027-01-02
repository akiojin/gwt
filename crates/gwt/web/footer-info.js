// The bar at the bottom: the version of gwt, and whether the Project Manager runs.
import { mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

const PM_STATES = { starting: say`starting`, running: say`running`, limit: say`limit##state of the PM`, stopped: say`stopped`, absent: say`absent` };

// Issue #8511: once pm_status arrives it decides running, not the pane alone.
function projectManagerFooter({ pmWindow = null, paused = false, projectStatus = null, limited = false } = {}) {
  const known = projectStatus?.kind === "loading" ? null : projectStatus;
  const running = known ? known.kind === "running"
    : pmWindow && pmWindow.status !== "stopped" && pmWindow.status !== "error";
  const state = known?.kind === "starting" ? "starting" : running ? limited ? "limit" : "running" : pmWindow ? "stopped" : "absent";
  return {
    state, paused: String(paused),
    title: [known?.text || say`Project Manager (${PM_STATES[state]})`, known?.patrol, paused && say`Patrol paused`].filter(Boolean).join(" · "),
  };
}

export function createFooterInfo({ document, onVersion }) {
  const store = createUiStateStore({ version: "", pm: projectManagerFooter() });
  let known = {};
  const setProjectManager = facts => {
    known = { ...known, ...facts };
    store.update(state => ({ ...state, pm: projectManagerFooter(known) }));
  };
  mountIsland("footer-info", document.getElementById("app-foot-info"), { store, onVersion });
  return {
    setVersion: version => store.update(state => state.version === version ? state : { ...state, version }),
    setProjectManager,
  };
}
