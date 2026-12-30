import { useLayoutEffect, useRef } from "react";
import { pop } from "../hosts/motion.js";
import { useTurningMark } from "../hosts/useTurningMark.js";

// What a task is doing, everywhere a task shows. The shape says it, the colour
// repeats it, and the label says it to a screen reader.
const SHAPES = {
  waiting: <><circle cx="8" cy="8" r="6" /><path d="M5.4 8h5.2" /></>,
  error: <><circle className="task-mark__solid" cx="8" cy="8" r="6.8" /><path className="task-mark__cut" d="M5.8 5.8l4.4 4.4m0-4.4l-4.4 4.4" /></>,
  running: <><circle className="task-mark__track" cx="8" cy="8" r="6" /><path d="M8 2a6 6 0 1 1-6 6" /><path className="task-mark__solid" d="M8 4.1a3.9 3.9 0 0 1 0 7.8z" /></>,
  stopped: <><circle cx="8" cy="8" r="6" /><path d="M6.6 5.8v4.4M9.4 5.8v4.4" /></>,
  queued: <circle cx="8" cy="8" r="6" strokeDasharray="2.4 2.3" />,
  idle: <circle cx="8" cy="8" r="6" strokeDasharray="2.4 2.3" />,
  checking: <><circle cx="8" cy="8" r="6" /><path d="M5.3 8.2l1.8 1.8 3.6-3.9" /></>,
  done: <><circle className="task-mark__solid" cx="8" cy="8" r="6.8" /><path className="task-mark__cut" d="M5.1 8.2l2 2 3.8-4.1" /></>,
};

// `still` keeps the mark of nothing running from turning.
export function TaskMark({ state, label, still = false }) {
  const mark = useTurningMark(state === "running" && !still);
  const element = useRef(null), last = useRef(state);
  useLayoutEffect(() => {
    if (last.current !== state && element.current) pop(element.current);
    last.current = state;
  }, [state]);
  if (!SHAPES[state]) return null;
  return (
    <span className="task-mark" data-state={state} title={label} ref={element}>
      <svg ref={mark} viewBox="0 0 16 16" aria-hidden="true" focusable="false">{SHAPES[state]}</svg>
      {label ? <span className="task-mark__label">{label}</span> : null}
    </span>
  );
}
