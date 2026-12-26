import { memo, useLayoutEffect, useRef } from "react";

// The element a terminal lives in. xterm fills it and keeps what a redraw would
// lose (the scroll position, the selection, half-typed input), so React makes
// the element once and never draws into it. `open` hands it to the terminal,
// and again only when another terminal or session takes its place: the terminal
// itself is kept outside React and moves between these elements. A function that
// `open` returns gives the terminal back once this element is done with it.
// `windowId` names the window that files dropped on the terminal belong to.
//
// Everything else that a parent passes may change on every update without
// reaching the terminal.
export const TerminalHost = memo(function TerminalHost({ id, sessionId, windowId, open, onPress, onSelect }) {
  const root = useRef(null);
  const latest = useRef(open);
  latest.current = open;
  useLayoutEffect(() => {
    const giveBack = latest.current?.(id, root.current);
    return typeof giveBack === "function" ? giveBack : undefined;
  }, [id, sessionId]);
  return <div ref={root} className="terminal-root" data-window-id={windowId} onMouseDown={onPress} onClick={onSelect} />;
});

// A place that shows an agent's terminal while nothing else does. Another screen
// moves the terminal away for as long as it shows it, so a place left empty takes
// it back when it is next drawn on a page that is shown.
export function BorrowedTerminal({ id, open }) {
  const root = useRef(null);
  const taken = useRef(false);
  useLayoutEffect(() => {
    if (root.current.firstChild || (taken.current && root.current.closest("[hidden]"))) return;
    taken.current = true;
    open(id, root.current);
  });
  // A stray press must not start a drag of the window around it.
  return <div ref={root} className="terminal-root" onMouseDown={event => event.stopPropagation()} />;
}
