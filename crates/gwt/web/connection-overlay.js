// SPEC-2359 W-17 (FR-399) — explicit full-screen overlay while the
// WebSocket bridge is down.
//
// During an outage every interaction needs the socket, so clicks were
// silently queued or dropped and the app read as "frozen". The overlay makes
// the outage state explicit and blocks interaction until the bridge is back.
// A grace period keeps quick reconnect flaps from flashing it.

import { createUiStateStore } from "./ui-state-store.js";
import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";
import { clockOf } from "./time-format.js";

export const CONNECTION_OVERLAY_GRACE_MS = 1500;

// Presses that start, stop, order or remove work, and the switches that let
// work start by itself. Held back until the page is connected again, they would
// act on a state the person has not seen, so they are refused instead
// (issue-monitor-autonomous-mode FR-065, launch-flow-responsiveness AS-6.1c).
const LIVE_ONLY = new Set([
  "set_project_autonomy", "set_issue_monitor_autonomous_mode", "set_issue_monitor_delivery_limits", "set_issue_monitor_tier",
  "issue_monitor_queue_push", "issue_monitor_queue_remove", "issue_monitor_queue_move", "issue_monitor_queue_adopt",
  "reorder_issue_monitor_issues", "issue_monitor_requeue",
  "start_by_hand", "continue_work", "resume_workspace_agent", "close_work",
  "stop_window", "close_window", "restart_window", "restart_pm_agent", "start_overall_pm", "change_container", "set_pm_auto_start", "set_pm_loop_interval",
  "run_branch_cleanup", "run_workspace_cleanup", "restore_workspace_state_copy", "set_closed_project_listed",
]);
// The screens of these say themselves that nothing was sent.
const SAID_THERE = new Set(["start_by_hand", "restart_pm_agent", "start_overall_pm", "change_container", "run_branch_cleanup", "run_workspace_cleanup"]);
// The same for what clears something from the list of what can be cleared.
const CLEARS = new Set(["set_clearing", "clear_saved_work", "clear_build_cache", "set_projects_aside"]);
export const NOT_SENT = "gwt is not connected, so nothing changed. Try again once it is connected.";

// What to do with `message` on a lost connection: "refuse", "refuse-aloud"
// (nobody else tells the person) or "wait".
export function whileDisconnected(message) {
  if (message.kind === "repository" && CLEARS.has(message.action)) return "refuse";
  if (!LIVE_ONLY.has(message.kind)) return "wait";
  return SAID_THERE.has(message.kind) || message.force_stop ? "refuse" : "refuse-aloud";
}

// An outage that lasts says since when, and what to do. The chat and the
// overlay say the same.
export const LONG_OUTAGE_MS = 60_000;
export const stillLost = lostAt => ({
  title: "gwt is still not connected",
  text: `Reconnecting by itself since ${clockOf(lostAt)}. gwt may have stopped.`,
  steps: ["If gwt is closed on this computer, open it again.", "If it is open and this does not change, quit gwt and open it again."],
});

export function createConnectionOverlay({
  document: documentRef,
  setTimeoutFn = (callback, ms) => setTimeout(callback, ms),
  clearTimeoutFn = (timer) => clearTimeout(timer),
  onInputDropped = () => {},
  now = () => Date.now(),
} = {}) {
  let graceTimer = null; // Then the one of a long outage.
  let lostAt = null;
  let long = null;
  const store = createUiStateStore({ visible: false, long: null });
  let container = null;
  let island = null;
  let inputDropped = false;
  let disposed = false;
  let quiet = false;
  let lost = false;
  const draw = () => store.update(() => ({ visible: lost && !quiet, long }));

  function reportInputDropped() {
    inputDropped = true;
    // Input feedback must not wait for the overlay's reconnect grace period.
    onInputDropped(false);
  }

  function show() {
    graceTimer = null;
    if (disposed || !documentRef?.body) return;
    graceTimer = setTimeoutFn(() => {
      graceTimer = null;
      long = stillLost(lostAt);
      draw();
    }, LONG_OUTAGE_MS);
    if (!island) {
      container = createIslandContainer(documentRef.body);
      island = mountIsland("connection-overlay", container, { store });
    }
    lost = true;
    draw();
  }

  function cancelGraceTimer() {
    if (graceTimer !== null) {
      clearTimeoutFn(graceTimer);
      graceTimer = null;
    }
  }

  function setConnected(connected) {
    if (disposed) return;
    if (connected) {
      cancelGraceTimer();
      lost = false;
      long = null;
      draw();
      if (inputDropped) {
        inputDropped = false;
        onInputDropped(true);
      }
      return;
    }
    if (lost || graceTimer !== null) return;
    lostAt = now();
    graceTimer = setTimeoutFn(show, CONNECTION_OVERLAY_GRACE_MS);
  }

  // The chat says it itself and sends nothing while the connection is down, so
  // it is not covered.
  function setQuiet(next) {
    quiet = next;
    if (!disposed) draw();
  }

  function dispose() {
    if (disposed) return;
    disposed = true;
    cancelGraceTimer();
    island?.unmount();
    if (container) removeIslandContainer(container);
    store.dispose();
  }

  return { setConnected, setQuiet, reportInputDropped, dispose };
}
