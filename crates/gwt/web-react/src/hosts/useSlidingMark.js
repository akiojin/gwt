import { useLayoutEffect, useRef } from "react";
import { slideMark } from "./motion.js";

// For a row of choices whose chosen one matches `chosen`. Nothing is measured
// until another one is chosen.
export function useSlidingMark(chosen, pseudo = "::before") {
  const list = useRef(null), last = useRef(null);
  useLayoutEffect(() => {
    const now = list.current?.querySelector(chosen) ?? null;
    const before = last.current;
    last.current = now;
    if (now && before && now !== before && before.isConnected) slideMark(before, now, pseudo);
  });
  return list;
}
