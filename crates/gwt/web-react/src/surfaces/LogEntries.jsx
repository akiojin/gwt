import { memo } from "react";

function severityLabel(entry) {
  return String(entry.severity || "info").toUpperCase();
}

const LogRow = memo(function LogRow({ entry, selected, severity, time, onSelect }) {
  return (
    <button type="button" className={selected ? "logs-entry selected" : "logs-entry"}
      aria-current={selected ? "true" : undefined} onClick={() => onSelect(entry)}>
      <div className="logs-entry-header">
        <span className={`logs-severity-chip ${severity}`}>{severityLabel(entry)}</span>
        <span className="logs-entry-source">{entry.source || "gwt"}</span>
        <span className="logs-entry-time">{time}</span>
      </div>
      <div className="logs-entry-message">{entry.message || "(empty log event)"}</div>
      {entry.detail && <div className="logs-entry-detail">{entry.detail}</div>}
    </button>
  );
});

function LogDetail({ entry, timestampLabel }) {
  if (!entry) {
    return <div className="logs-empty workspace-empty-state">Select a log entry to inspect details.</div>;
  }
  return (
    <>
      <div className="mock-label">Log detail</div>
      <div className="logs-detail-message">{entry.message || "(empty log event)"}</div>
      <div className="logs-detail-meta">
        {severityLabel(entry)} · {entry.source || "gwt"} · {timestampLabel(entry.timestamp)}
      </div>
      {entry.detail && <pre className="logs-detail-block">{entry.detail}</pre>}
      {Object.keys(entry.fields || {}).length > 0 && (
        <pre className="logs-detail-block">{JSON.stringify(entry.fields, null, 2)}</pre>
      )}
    </>
  );
}

export function LogEntries({ entries, selectedEntry, loading, normalizeSeverity, timestampLabel, onSelect }) {
  return (
    <>
      <div className="logs-timeline">
        {!loading && entries.length === 0 && (
          <div className="logs-empty workspace-empty-state">No log entries match.</div>
        )}
        {entries.map(entry => (
          <LogRow key={entry.id} entry={entry} selected={selectedEntry?.id === entry.id}
            severity={normalizeSeverity(entry.severity)} time={timestampLabel(entry.timestamp)}
            onSelect={onSelect} />
        ))}
      </div>
      <div className="logs-detail-pane">
        <LogDetail entry={selectedEntry} timestampLabel={timestampLabel} />
      </div>
    </>
  );
}
