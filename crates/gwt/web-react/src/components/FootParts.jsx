import { useEffect, useRef, useState } from "react";
import { copyText } from "../hosts/clipboard.js";
import { TaskMark } from "./TaskMark.jsx";

// The parts of the bar at the foot that every page shares: the address of this
// gwt, the numbers of its tasks, and the connection.

const COPIED_MS = 2000;
const COPY = { copied: "Copied", failed: "Could not copy. Select the address instead." };

// The address is read from the page, so it stands there from the first moment
// and while the connection is down. Pressing it opens nothing
// (server-url-surface FR-015).
export function ServerUrl({ url }) {
  const [said, setSaid] = useState(null);
  const button = useRef(null), timer = useRef(null), gone = useRef(false);
  useEffect(() => { gone.current = false; return () => { gone.current = true; clearTimeout(timer.current); }; }, []);
  if (!url) return null;
  const copy = async () => {
    const copied = await copyText(button.current.ownerDocument, url);
    if (gone.current) return;
    clearTimeout(timer.current);
    setSaid(copied ? "copied" : "failed");
    timer.current = setTimeout(() => setSaid(null), COPIED_MS);
  };
  return (
    <span className="foot-url">
      <span className="foot-url__address" data-server-url>{url}</span>
      <button type="button" className="foot-url__copy" ref={button} data-copy-server-url data-said={said ?? undefined}
        title="Copy the address of this gwt" aria-label="Copy the address of this gwt" onClick={copy}>
        <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
          {said === "copied" ? <path d="M5 12.5l4.5 4.5L19 7.5" /> : <><path d="M9 9h11v11H9z" /><path d="M5 15H4V4h11v1" /></>}
        </svg>
      </button>
      {said ? <span className="foot-url__said" data-copy-said>{COPY[said]}</span> : null}
    </span>
  );
}

// One number with the shape of its state; `label` says it to a screen reader
// and `title` to a pointer.
export function FootCount({ kind, mark, label, count, title, alert = false, className = "", valueProps }) {
  return (
    <span className={`op-status-strip__cell op-status-strip__cell--${kind}${alert ? " op-status-strip__cell--alert" : ""}${className}`} title={title || undefined}>
      <TaskMark state={mark} still={!count} />
      <span className="op-status-strip__label op-status-strip__label--spoken">{label}</span>
      <span className="op-status-strip__value" {...valueProps}>{count}</span>
    </span>
  );
}

export function Connection({ connected, label }) {
  return (
    <span className="op-status-strip__cell op-status-strip__cell--connection" data-connected={connected}>
      <span className="op-status-strip__live-dot" aria-hidden="true" />
      <span className="op-status-strip__label" data-role="connection-label">{label}</span>
    </span>
  );
}
