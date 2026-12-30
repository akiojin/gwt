import { useEffect, useReducer, useRef } from "react";

// A click follows the release at once, a tap a little later. Nobody presses
// longer than this, but a release outside the window may never be heard.
const CLICK_MS = 80, LONGEST_PRESS_MS = 3000;

// Calls `onEnd` once, after what was pressed has had its click.
export function followPress(view, onEnd) {
  let timer = 0;
  const stop = () => {
    clearTimeout(timer);
    for (const [name, listener] of [["pointerup", released], ["pointercancel", released], ["click", clicked]]) view.removeEventListener(name, listener, true);
  };
  const endIn = ms => {
    clearTimeout(timer);
    timer = setTimeout(() => { stop(); onEnd(); }, ms);
  };
  const released = () => endIn(CLICK_MS), clicked = () => endIn(0);
  for (const [name, listener] of [["pointerup", released], ["pointercancel", released], ["click", clicked]]) view.addEventListener(name, listener, true);
  endIn(LONGEST_PRESS_MS);
  return stop;
}

// What a screen shows, as it was when the press began, so that nothing slips
// away under the pointer (operator-design-system FR-095). The second value is
// the onPointerDownCapture of what is held.
export function usePressHold(value) {
  const shown = useRef(value), press = useRef(null), [, again] = useReducer(count => count + 1, 0);
  if (!press.current) shown.current = value;
  useEffect(() => () => press.current?.(), []);
  return [shown.current, event => {
    press.current?.();
    press.current = followPress(event.currentTarget.ownerDocument.defaultView, () => { press.current = null; again(); });
  }];
}
