import { useRef } from "react";
import { copyText } from "../hosts/clipboard.js";
import { useCopied } from "../hosts/useCopied.js";
import { CopyMark } from "./CopyMark.jsx";
import { RollingNumber } from "./RollingNumber.jsx";
import { TaskMark } from "./TaskMark.jsx";
import { say } from "../../../web/say.js";

// The parts of the bar at the foot that every page shares: the address of this
// gwt, the numbers of its tasks, and the connection.

const COPY = { copied: say`Copied`, failed: say`Could not copy. Select the address instead.` };

// The address is read from the page, so it stands there from the first moment
// and while the connection is down. Pressing it opens nothing
// (server-url-surface FR-015).
export function ServerUrl({ url }) {
  const button = useRef(null);
  const [said, copy] = useCopied(() => copyText(button.current.ownerDocument, url));
  if (!url) return null;
  return (
    <span className="foot-url">
      <span className="foot-url__address" data-server-url>{url}</span>
      <button type="button" className="foot-url__copy" ref={button} data-copy-server-url data-said={said ?? undefined}
        title={say`Copy the address of this gwt`} aria-label={say`Copy the address of this gwt`} onClick={copy}>
        <CopyMark copied={said === "copied"} />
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
      <span className="op-status-strip__value" {...valueProps}><RollingNumber value={count} /></span>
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
