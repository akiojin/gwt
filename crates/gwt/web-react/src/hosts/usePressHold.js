import { useEffect, useReducer, useRef } from "react";

// A click follows the release at once, a tap a little later. Nobody presses
// longer than this, but a release outside the window may never be heard.
const CLICK_MS = 80, LONGEST_PRESS_MS = 3000;

// Follows one press from its beginning. `letGo` is called before the click
// reaches anything, so what the click does shows at once; `show` follows when
// the click is over, for what waited. Returns what ends it early.
export function followPress(view, letGo, show) {
  let timer = 0;
  const heard = [["pointerup", released], ["pointercancel", released], ["click", clicked]];
  const deafen = () => { for (const [name, listener] of heard) view.removeEventListener(name, listener, true); };
  const endIn = ms => {
    clearTimeout(timer);
    timer = setTimeout(() => { deafen(); letGo(); show(); }, ms);
  };
  function released() { endIn(CLICK_MS); }
  function clicked() {
    deafen();
    letGo();
    clearTimeout(timer);
    timer = setTimeout(show);
  }
  for (const [name, listener] of heard) view.addEventListener(name, listener, true);
  endIn(LONGEST_PRESS_MS);
  return () => { deafen(); clearTimeout(timer); };
}

// What a screen shows, as it was when the press began, so that nothing slips
// away under the pointer (operator-design-system FR-095). The second value is
// the onPointerDownCapture of what is held.
export function usePressHold(value) {
  const shown = useRef(value), held = useRef(false), stop = useRef(null), [, again] = useReducer(count => count + 1, 0);
  if (!held.current) shown.current = value;
  useEffect(() => () => stop.current?.(), []);
  return [shown.current, event => {
    stop.current?.();
    held.current = true;
    stop.current = followPress(event.currentTarget.ownerDocument.defaultView, () => { held.current = false; }, again);
  }];
}
