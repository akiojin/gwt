import { memo, useState } from "react";
import { flushSync } from "react-dom";

// Issue #3979 (user ruling 2026-09-05) — triage rows. The drawer is the surface
// where unhandled notices get CLEARED, not read, so a row's first job is to say
// how urgent it is. The six caller-facing levels collapse onto three actionable
// severities plus a neutral rest state, and every severity is encoded twice:
// a color (never the accent) and a marker shape + glyph, so the row stays
// readable in grayscale and under forced-colors.
const SEVERITY_BY_LEVEL = {
  error: "critical",
  warn: "warning",
  success: "good",
  info: "neutral",
  done: "neutral",
  neutral: "neutral",
};
const SEVERITY_GLYPH = {
  critical: "!",
  warning: "▲",
  good: "✓",
  neutral: "·",
};
const SEVERITY_LABEL = {
  critical: "Critical",
  warning: "Warning",
  good: "Good",
  neutral: "Neutral",
};

function severityForLevel(level) {
  return SEVERITY_BY_LEVEL[level] || "neutral";
}

function formatClock(date) {
  try {
    return date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  } catch {
    return date.toISOString().slice(11, 16);
  }
}

function Occurrences({ entries }) {
  const [expanded, setExpanded] = useState(false);
  return (
    <details className="notification-center__occurrences"
      onToggle={event => flushSync(() => setExpanded(event.currentTarget.open))}
      onClick={event => event.stopPropagation()}
      onKeyDown={event => { if (event.key === "Enter" || event.key === " ") event.stopPropagation(); }}>
      <summary tabIndex={0}>Occurrence history</summary>
      <ol className="notification-center__occurrence-list">
        {expanded && entries.map((entry, index) => (
          <li key={index}>
            <time dateTime={entry.at}>{new Date(entry.at).toLocaleString()}</time>
            {[entry.title, entry.message, entry.details].filter(Boolean).join("\n")}
          </li>
        ))}
      </ol>
    </details>
  );
}

const ToastRow = memo(function ToastRow({ row, className, categoryLabels, activate, dismiss, finish, bindRow }) {
  const severity = categoryLabels && severityForLevel(row.level);
  const jump = row.activatable ? () => activate(row.id) : undefined;
  return (
    <div ref={node => bindRow(row.id, node)} className={className + "__item"}
      data-level={row.level} data-toast-id={row.toastId} data-leaving={row.leaving || undefined}
      data-kind={row.kind} data-category={row.category} data-severity={severity}
      data-error-key={row.surface && row.key || undefined} data-resolved={row.surface ? row.resolved : undefined}
      role={jump && "button"} tabIndex={jump && 0} onClick={jump}
      onKeyDown={jump && (event => {
        if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) {
          event.preventDefault();
          jump();
        }
      })}
      onTransitionEnd={row.leaving ? () => finish(row.id) : undefined}>
      {severity && <span className="notification-center__severity" data-severity={severity}
        role="img" aria-label={SEVERITY_LABEL[severity]}>{SEVERITY_GLYPH[severity]}</span>}
      <div className={className + "__title"}>
        {row.title}{row.issueNumber ? " #" + row.issueNumber : ""}
        {row.count > 1 && <span className="notification-center__count" title={row.count + " occurrences"}>×{row.count}</span>}
      </div>
      {row.dismissible !== false && (
        <button type="button" className={className + "__dismiss"} aria-label="Dismiss notification"
          onClick={event => { event.stopPropagation(); dismiss(row.id); }}>×</button>
      )}
      {categoryLabels && <span className="notification-center__category" data-category={row.category}>{categoryLabels[row.category]}</span>}
      {row.message != null && <div className={className + "__message"}>{row.message}</div>}
      {row.details && (
        <details className="notification-center__details">
          <summary tabIndex={0}>Details</summary>
          <div className="notification-center__details-content">{row.details}</div>
        </details>
      )}
      {row.latestAt && <time className="notification-center__time" dateTime={row.latestAt}>{formatClock(new Date(row.latestAt))}</time>}
      {row.count > 1 && <Occurrences entries={row.occurrences} />}
    </div>
  );
});

export function ToastStack({ rows, ...props }) {
  return (
    <div className={props.className + "__list"}>
      {rows.map(row => <ToastRow key={row.id} row={row} {...props} />)}
    </div>
  );
}
