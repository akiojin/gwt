import { useLayoutEffect } from "react";

// How long gwt may take to do what was pressed.
export const ASKED_MS = 2000;
// How long the second press of a double press may follow, and how far from it.
const TWICE_MS = 500, SAME_PLACE_PX = 24;
const CONTROL = "button, a, summary, label, input, textarea, select";
// There is one pointer, so one press is remembered, whatever screen took it.
let last = null, changed = -Infinity;

// An answered question or a removed rule makes room, and the next one may stand
// under the pointer before the person has seen it. A press that follows at the
// same place was meant for what stood there, so the next one does not take it.
// A press with a key goes to what has the focus, and is never held back.
function meantForTheOneBefore({ clientX: x, clientY: y, detail, target }) {
  const pressed = target.closest?.(CONTROL);
  if (!detail || !pressed) return false;
  const now = performance.now();
  if (last && changed >= last.at && changed - last.at < ASKED_MS && now - changed < TWICE_MS && pressed !== last.pressed
    && Math.hypot(x - last.x, y - last.y) <= SAME_PLACE_PX) return true;
  last = { at: now, x, y, pressed };
  return false;
}

export function steadyPress(event) {
  if (!meantForTheOneBefore(event)) return false;
  event.preventDefault();
  event.stopPropagation();
  return true;
}
export const rowsChanged = () => { changed = performance.now(); };

// For what holds the questions that are named by `order`: its onClickCapture.
export function useSteadyPress(order) {
  useLayoutEffect(rowsChanged, [order]);
  return steadyPress;
}
