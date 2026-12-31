import { useLayoutEffect, useRef } from "react";

// React's onChange is the browser's `input`. Some fields act only once a value
// is settled, which is the browser's own `change`: a slider when it is let go
// or moved by a key, a text field when it is left or Enter is pressed.
export function useNativeChange(handler) {
  const element = useRef(null);
  const latest = useRef(handler);
  latest.current = handler;
  useLayoutEffect(() => {
    const node = element.current;
    const settled = () => latest.current(node.value);
    node.addEventListener("change", settled);
    return () => node.removeEventListener("change", settled);
  }, []);
  return element;
}
