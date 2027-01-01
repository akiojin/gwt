import { useLayoutEffect, useRef } from "react";
import { PixelMark, hasMark } from "./Pixel.jsx";
import { pop } from "../hosts/motion.js";
import { useTurningMark } from "../hosts/useTurningMark.js";

// What a task is doing, everywhere a task shows. The shape says it, the colour
// repeats it, and the label says it to a screen reader.
// `still` keeps the mark of nothing running from turning.
export function TaskMark({ state, label, still = false }) {
  const mark = useTurningMark(state === "running" && !still);
  const element = useRef(null), last = useRef(state);
  useLayoutEffect(() => {
    if (last.current !== state && element.current) pop(element.current);
    last.current = state;
  }, [state]);
  if (!hasMark(state)) return null;
  return (
    <span className="task-mark" data-state={state} title={label} ref={element}>
      <PixelMark state={state} ref={mark} />
      {label ? <span className="task-mark__label">{label}</span> : null}
    </span>
  );
}
