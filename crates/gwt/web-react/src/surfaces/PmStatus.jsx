function valid(value) {
  return Boolean(value) && Number.isFinite(Date.parse(value));
}

function Time({ label, value }) {
  if (!valid(value)) return null;
  const text = new Date(value).toLocaleString();
  return <>{label}<time title={text} dateTime={value}>{text}</time></>;
}

function issueLabel(issue) {
  return [issue.issue_number ? `#${issue.issue_number}` : "", issue.title].filter(Boolean).join(" ");
}

function Facts({ facts, attention }) {
  if (!facts) return <p>Loading Issues facts…</p>;
  const connected = facts.source === "daemon";
  const known = connected || facts.source === "degraded_cache";
  const windows = facts.active_windows;
  return <>
    {known && <p className="pm-chat__current-meta">{connected ? "Issues: Connected" : "Issues: Cached (Issues disconnected)"}</p>}
    {facts.error && <p className="pm-chat__current-stale">{facts.error}</p>}
    {Array.isArray(windows) && (windows.length > 0 || (connected && !facts.inventory_incomplete)) && <>
      <p>Active windows: {windows.length}{facts.inventory_incomplete && " (partial list)"}</p>
      {windows.length > 0 && <ul>{windows.map((item, i) => <li key={i}>{issueLabel(item) || "Agent window"}
        <Time label=" — Last activity " value={item.last_activity_at} /></li>)}</ul>}
    </>}
    {facts.queue_head ? <p>Queue head: {issueLabel(facts.queue_head) || "Untitled issue"}</p> : known && <p>Queue head: None</p>}
    {attention != null && <p>Needs your attention: {attention}</p>}
    {facts.release ? <p>Release: #{facts.release.number} {facts.release.title}</p> : facts.release_observed_at && <p>Release: No active PR</p>}
    {facts.pending_update ? <p>Pending update: v{facts.pending_update}</p> : facts.update_known && <p>Pending update: None</p>}
    {valid(facts.release_observed_at) && <p className="pm-chat__current-meta"><Time label="Release PR observed: " value={facts.release_observed_at} /></p>}
  </>;
}

export function PmStatus({ state, attention }) {
  const current = state.current;
  const staleAt = state.error && state.currentUpdatedAt;
  const status = current?.status;
  const waiting = status?.items.filter(item => item.kind === "waiting").length;
  const trigger = status ? `Next: ${status.next_trigger}` : "No current status reported yet.";
  const stale = current?.stale_minutes != null ? `PM has not updated for ${current.stale_minutes} minutes` : "";
  const updated = valid(status?.updated_at);
  return <section className="pm-chat__current" aria-label="PM status">
    <details>
      <summary className="pm-chat__current-summary">
        <span className="pm-chat__current-heading"><strong>PM status</strong>
          <span>{status ? `${status.items.length - waiting} working · ${waiting} waiting` : "Status unavailable"}</span></span>
        <span className="pm-chat__current-next"><span title={trigger}>{trigger}</span>
          {status && <span> · User action: {status.user_action ? "Requested" : "None"}</span>}</span>
        {(updated || stale || staleAt) && <span className="pm-chat__current-meta">
          <Time label="Updated: " value={status?.updated_at} />
          {stale && <span className="pm-chat__current-stale">{updated && " · "}{stale}</span>}
          {staleAt && <span className="pm-chat__current-stale"> · Refresh failed. Last updated: {new Date(staleAt).toLocaleString()}</span>}
        </span>}
      </summary>
      <div className="pm-chat__current-content">
        <section className="pm-chat__current-authored" aria-label="PM notes">
          <h3>PM notes</h3>
          {status ? <>
            <ul>{status.items.map((item, i) => <li key={i}>{item.kind === "waiting" ? "Waiting" : "Working"}: {item.text}
              <Time label=" — Started " value={item.started_at} /></li>)}</ul>
            <p>{trigger}</p><p>User action: {status.user_action || "None"}</p>
            {updated && <p className="pm-chat__current-meta"><Time label="Updated: " value={status.updated_at} /></p>}
            {stale && <p className="pm-chat__current-stale" role="status">{stale}</p>}
          </> : <p>{trigger}</p>}
        </section>
        <section className="pm-chat__current-facts" aria-label="Live facts">
          <h3>Live facts</h3><Facts facts={current?.facts} attention={attention} />
        </section>
      </div>
    </details>
  </section>;
}
