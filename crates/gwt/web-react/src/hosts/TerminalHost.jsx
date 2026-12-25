import { memo, useLayoutEffect, useRef } from "react";

// The element a terminal lives in. xterm fills it and keeps what a redraw would
// lose (the scroll position, the selection, half-typed input), so React makes
// the element once and never draws into it. `open` hands it to the terminal,
// and again only when another terminal or session takes its place: the terminal
// itself is kept outside React and moves between these elements.
//
// Everything else that a parent passes may change on every update without
// reaching the terminal.
export const TerminalHost = memo(function TerminalHost({ id, sessionId, open, onPress, onSelect }) {
  const root = useRef(null);
  const latest = useRef(open);
  latest.current = open;
  useLayoutEffect(() => { latest.current?.(id, root.current); }, [id, sessionId]);
  return <div ref={root} className="terminal-root" onMouseDown={onPress} onClick={onSelect} />;
});
