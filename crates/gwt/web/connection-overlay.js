// SPEC-2359 W-17 (FR-399) — explicit full-screen overlay while the
// WebSocket bridge is down.
//
// During an outage every interaction needs the socket, so clicks were
// silently queued or dropped and the app read as "frozen". The overlay makes
// the outage state explicit and blocks interaction until the bridge is back.
// A grace period keeps quick reconnect flaps from flashing it.

import { createUiStateStore } from "./ui-state-store.js";
import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";

export const CONNECTION_OVERLAY_GRACE_MS = 1500;

// An outage that lasts says since when, and what to do. The chat and the
// overlay say the same.
export const LONG_OUTAGE_MS = 60_000;
export const stillLost = lostAt => ({
  title: "gwt is still not connected",
  text: `Reconnecting by itself since ${new Date(lostAt).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}. gwt may have stopped.`,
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
