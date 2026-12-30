import { say, said } from "../../../web/say.js";
import { scopeName } from "../../../web/index-settings-panel.js";

const STATES = {
  ready: say`ready`, skipped: say`skipped##index`, error: say`error`, repairing: say`repairing`, repair_required: say`repair required`, unknown: say`unknown`,
};

function Card({ kind, label, value, detail }) {
  return (
    <div className="settings-index-summary-card" data-health-kind={kind}>
      <span className="settings-index-summary-label">{label}</span>
      <strong>{value}</strong>
      {detail && <span className="settings-index-summary-detail">{detail}</span>}
    </div>
  );
}

// `work` is the rebuild someone asked for: "running", or "failed" with why.
function HealthCell({ scope, hash, view, span, rebuild, work, failure }) {
  const state = !view ? "settings-index-cell-empty" : view.healthy ? "ready" : "unhealthy";
  const label = work === "running" ? say`rebuilding` : work === "failed" ? say`rebuild failed`
    : view?.healthy ? STATES.ready : view?.reason || say`unhealthy`;
  return (
    <td className={`settings-index-cell ${state}`} data-scope={scope} data-worktree-hash={hash} colSpan={span}>
      {!view ? "—" : <>
        <div className="settings-index-cell-status">{label}</div>
        {work === "failed" && failure && <div className="settings-index-cell-failure" role="alert">{said(failure)}</div>}
        <div className="settings-index-cell-meta">
          <span>{say`${view.document_count ?? 0} docs`}</span>
          {view.last_repair_at && <span data-role="last-repair-at">{say`last ${view.last_repair_at.slice(0, 16).replace("T", " ")}`}</span>}
        </div>
        <button type="button" className="settings-index-rebuild" data-action="rebuild-cell"
          disabled={work === "running"}
          data-scope={scope} data-worktree-hash={hash} onClick={() => rebuild(scope, hash)}>{say`Rebuild`}</button>
      </>}
    </td>
  );
}

export function IndexSettings({ projectRoot, status, summary, shared, perWorktree, refresh, rebuild }) {
  if (!projectRoot || !status) return (
    <div className="settings-help settings-index-empty" data-role="index-settings-empty">
      <strong>{say`Status unavailable.`}</strong>{" "}
      {projectRoot ? <button type="button" className="settings-index-refresh" data-action="refresh-index-status"
        onClick={refresh}>{say`Refresh status`}</button> : say`Select a project.`}
    </div>
  );
  const scopes = status.scopes || {};
  const hashes = Object.keys(status.worktrees || {}).sort();
  if (!hashes.length && !shared.some(id => scopes[id]) && !perWorktree.some(id => Object.keys(scopes[id] || {}).length)) {
    return <p className="settings-help" data-role="index-settings-status">
      {summary.state === "repair_required" ? say`Project index status: repair_required.` : say`Project index status: ${STATES[summary.state] ?? summary.state}.`}
      {summary.detail && ` ${said(summary.detail)}`}
    </p>;
  }
  const attention = summary.scopeTotal - summary.scopeReadyCount;
  const kind = attention ? "degraded" : "ready";
  const work = (scope, hash) => {
    const key = [`${scope}:${hash}`, scope].find(entry => status.rebuilds?.[entry]);
    return key ? { work: status.rebuilds[key], failure: status.rebuildErrors?.[key] } : {};
  };
  return (
    <>
      <div className="settings-index-summary" data-role="index-health-summary">
        <Card label={say`State`} kind={kind} value={STATES[summary.state] ?? summary.state.replaceAll("_", " ")} />
        <Card label={say`Search scopes`} kind="ready" value={say`Ready ${summary.scopeReadyCount}/${summary.scopeTotal}`} />
        <Card label={say`Attention`} kind={kind} value={attention ? say`${attention} need attention` : say`None`}
          detail={summary.attentionScopes.map(item => item.label).join(", ")} />
      </div>
      <h3 className="settings-section-heading">{say`Project index health`}</h3>
      <table className="settings-index-table" data-role="index-settings-table">
        <thead><tr>
          <th scope="col">{say`Scope`}</th>
          {hashes.length ? hashes.map(hash => (
            <th key={hash} scope="col" data-worktree-hash={hash}>{status.worktrees[hash]?.branch || hash}</th>
          )) : <th scope="col">{say`Repo`}</th>}
        </tr></thead>
        <tbody>
          {[...shared, ...perWorktree].map(scope => {
            const repo = shared.includes(scope);
            return (
              <tr key={scope} data-scope={scope}>
                <th scope="row">{scopeName(scope)}
                  {(repo || hashes.length > 0) && <button type="button" className="settings-index-rebuild-all"
                    data-scope={scope} data-action="rebuild-scope" onClick={() => rebuild(scope)}>{say`Rebuild all`}</button>}
                </th>
                {repo || !hashes.length
                  ? <HealthCell scope={scope} span={repo ? hashes.length || 1 : undefined}
                      view={repo ? scopes[scope] : null} rebuild={rebuild} {...work(scope)} />
                  : hashes.map(hash => <HealthCell key={hash} scope={scope} hash={hash}
                      view={scopes[scope]?.[hash]} rebuild={rebuild} {...work(scope, hash)} />)}
              </tr>
            );
          })}
        </tbody>
      </table>
    </>
  );
}
