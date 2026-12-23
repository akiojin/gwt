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

function LogEntries({ entries, selectedEntry, loading, normalizeSeverity, timestampLabel, onSelect }) {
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

export function LogsWindow({
  entries, total, loading, error, unreadAlerts, scope, severity, processKind, query,
  onRefresh, onUnread, onScope, onSeverity, onProcessKind, onQuery, onFocusWindow, ...entryProps
}) {
  return (
    <div className="logs-root" onMouseDown={onFocusWindow}>
      <div className="workspace-toolbar is-stacked">
        <div className="workspace-toolbar-main">
          <div className="knowledge-heading">Structured logs</div>
          <div className={error ? "logs-status error" : loading ? "logs-status info" : "logs-status"}>
            {error || (loading ? "Loading logs..." : `${entries.length} visible / ${total} total`)}
          </div>
        </div>
        <div className="workspace-toolbar-actions">
          <button className="text-button logs-unread-button" type="button"
            hidden={unreadAlerts === 0} onClick={onUnread}>
            {unreadAlerts === 1 ? "1 unread alert" : `${unreadAlerts} unread alerts`}
          </button>
          <button className="icon-button" data-action="refresh-logs" aria-label="Refresh logs" onClick={onRefresh}>↻</button>
        </div>
      </div>
      <div className="logs-filter-bar">
        <label className="logs-filter-field">
          <span>Scope</span>
          <select className="logs-scope-select" value={scope}
            onChange={event => onScope(event.target.value)}>
            <option value="project">Project</option>
            <option value="global">Global</option>
          </select>
        </label>
        <label className="logs-filter-field">
          <span>Severity</span>
          <select className="logs-severity-select" value={severity}
            onChange={event => onSeverity(event.target.value)}>
            <option value="debug">Debug+</option>
            <option value="info">Info+</option>
            <option value="warn">Warn+</option>
            <option value="error">Error</option>
          </select>
        </label>
        <label className="logs-filter-field">
          <span>Process</span>
          <select className="logs-process-kind-select" value={processKind}
            onChange={event => onProcessKind(event.target.value)}>
            <option value="">All</option>
            <option value="gh">gh</option>
            <option value="git">git</option>
            <option value="docker">docker</option>
            <option value="agent">agent</option>
            <option value="runner">runner</option>
          </select>
        </label>
        <label className="logs-filter-field">
          <span>Search</span>
          <input className="logs-search-input" type="search" value={query}
            onInput={event => onQuery(event.target.value)} placeholder="Filter message, source, or fields" />
        </label>
      </div>
      <div className="logs-layout workspace-split">
        <LogEntries entries={entries} loading={loading} {...entryProps} />
      </div>
    </div>
  );
}
