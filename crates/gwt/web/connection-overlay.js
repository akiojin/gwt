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

export function createConnectionOverlay({
  document: documentRef,
  setTimeoutFn = (callback, ms) => setTimeout(callback, ms),
  clearTimeoutFn = (timer) => clearTimeout(timer),
  onInputDropped = () => {},
} = {}) {
  let graceTimer = null;
  const store = createUiStateStore({ visible: false });
  let container = null;
  let island = null;
  let inputDropped = false;
  let disposed = false;

  function reportInputDropped() {
    inputDropped = true;
    // Input feedback must not wait for the overlay's reconnect grace period.
    onInputDropped(false);
  }

  function show() {
    graceTimer = null;
    if (disposed || !documentRef?.body) return;
    if (!island) {
      container = createIslandContainer(documentRef.body);
      island = mountIsland("connection-overlay", container, { store });
    }
    store.update(() => ({ visible: true }));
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
      if (store.read().visible) store.update(() => ({ visible: false }));
      if (inputDropped) {
        inputDropped = false;
        onInputDropped(true);
      }
      return;
    }
    if (store.read().visible || graceTimer !== null) return;
    graceTimer = setTimeoutFn(show, CONNECTION_OVERLAY_GRACE_MS);
  }

  function dispose() {
    if (disposed) return;
    disposed = true;
    cancelGraceTimer();
    island?.unmount();
    if (container) removeIslandContainer(container);
    store.dispose();
  }

  return { setConnected, reportInputDropped, dispose };
}
