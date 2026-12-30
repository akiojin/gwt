import { useState } from "react";
import { mayShowChange } from "./motion.js";

// For what CSS moves when `value` changes: false when the new value is to
// stand there at once.
export function useShownChange(value) {
  const [kept, setKept] = useState({ value, moves: true });
  if (kept.value !== value) setKept({ value, moves: mayShowChange(globalThis.window) });
  return kept.moves;
}
