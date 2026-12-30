import { useModalDialog } from "../hosts/useModalDialog.js";
import { Sheet } from "./Sheet.jsx";
import { say } from "../../../web/say.js";

const labels = { pending: "Queued", running: say`Running`, done: say`Done`, failed: say`Failed` };
const risks = { remote_tracking: "remote-tracking", unmerged: say`Its work is not in the base branch`, protected_base: "protected base (remote kept)" };

function mergeTargetText(target) {
  if (!target) return "";
  if (target.kind === "gone") return "upstream is gone";
  if (target.kind === "checked") return say`Its work is in ${target.reference}, and nothing in it would be lost.`;
  if (target.kind === "judged_on_run") {
    return say`Checked again before anything is deleted. It stays if its work is not in the base branch or if anything would be lost.`;
  }
  return target.reference ? `merged to ${target.reference}` : "";
}

function resultSummary(results) {
  const counts = { success: 0, partial: 0, failed: 0 };
  for (const { status } of results || []) counts[status] = (counts[status] || 0) + 1;
  return [[counts.success, "cleaned up"], [counts.partial, "partly cleaned up"], [counts.failed, "failed"]]
    .filter(([count]) => count > 0).map(([count, word]) => `${count} ${word}`).join(", ");
}

const Close = ({ onCancel, primary = false }) =>
  <button type="button" className={primary ? "wizard-button primary" : "wizard-button"} onClick={onCancel}>{say`Close`}</button>;

function Running({ model, selectedEntries, onCancel }) {
  const current = model.progress?.current;
  const items = Array.isArray(model.progress?.items) ? model.progress.items : [];
  const count = Math.max(selectedEntries.length, items.length, 1);
  const branches = `${count} branch${count === 1 ? "" : "es"}`;
  const copy = current
    ? say`Cleaning ${current.index} of ${current.total}: ${current.branch}`
    : items.length ? say`Preparing cleanup queue for ${branches}.` : say`Running cleanup for ${branches}.`;
  return <Sheet title={say`Cleaning up branches`} actions={model.connectionInterrupted && <Close onCancel={onCancel} />}>
    <div className={`branch-cleanup-running${current ? "" : " is-preparing"}`} role="status" aria-live="polite">{copy}</div>
    {current?.message && <div className="branch-cleanup-item-copy">{current.message}</div>}
    {items.length > 0 && <div className="branch-cleanup-progress-list" aria-live="polite">
      {items.map(item => {
        const status = item.status || "pending";
        return <div key={item.branch} className={`branch-cleanup-progress-item ${status}`} data-status={status}>
          <span className="branch-cleanup-progress-branch">{item.branch}</span>
          <span className="branch-cleanup-progress-status">{labels[status] || status}</span>
          {item.message && <span className="branch-cleanup-progress-message">{item.message}</span>}
        </div>;
      })}
    </div>}
    {model.connectionInterrupted && <div className="branch-cleanup-connection-status" role="status" aria-live="polite">{say`Reconnecting to cleanup status…`}</div>}
  </Sheet>;
}

function BranchItem({ branch, execution, status, tone, copy, risks }) {
  return <div className="branch-cleanup-item" data-tone={tone}>
    <div className="branch-cleanup-item-header">
      <div className="branch-cleanup-item-title">{branch}</div>
      <span className={`branch-cleanup-badge ${tone}`}>{status}</span>
    </div>
    <div className="branch-cleanup-item-copy">{copy}</div>
    {execution && execution !== branch && <div className="branch-cleanup-item-copy">Executed as {execution}</div>}
    {risks?.length > 0 && <div className="branch-cleanup-item-copy">{risks.join(", ")}</div>}
  </div>;
}

function Results({ model, onCancel }) {
  return <Sheet title={say`Cleanup result`} actions={<Close primary onCancel={onCancel} />}>
    <div className="branch-cleanup-results-summary">{resultSummary(model.results)}</div>
    <div className="branch-cleanup-list">
      {model.results?.map(({ branch, execution_branch, status, message }) =>
        <BranchItem key={branch} branch={branch} execution={execution_branch} status={status}
          tone={status === "partial" ? "risky" : status === "failed" ? "failed" : "safe"} copy={message} />)}
    </div>
  </Sheet>;
}

// What the check before this dialog would leave alone, and why.
function Kept({ kept }) {
  if (!kept?.length) return null;
  return <>
    <h3 className="branch-cleanup-kept-title">{say`These stay`}</h3>
    <div className="branch-cleanup-list" data-cleanup-kept>
      {kept.map(({ branch, reason }) => <BranchItem key={branch} branch={branch} status="stays" tone="blocked" copy={reason} />)}
    </div>
  </>;
}

function Confirm({ selectedEntries, model, onCancel, onSubmit,
  onDeleteRemoteToggle, onForceFilesystemDeleteToggle }) {
  const count = selectedEntries.length;
  const supportsRemote = selectedEntries.some(entry => entry.cleanup.upstream);
  const protectedBase = selectedEntries.some(entry => entry.cleanup.risks?.includes("protected_base"));
  const checked = selectedEntries.some(entry => entry.cleanup.merge_target?.kind === "checked");
  if (count === 0) {
    return <Sheet title={say`Nothing can be cleaned up`} actions={<Close primary onCancel={onCancel} />}><Kept kept={model.kept} /></Sheet>;
  }
  return <Sheet title={say`Clean up branches`} actions={<>
    <button type="button" className="wizard-button" onClick={onCancel}>{say`Cancel`}</button>
    <button type="button" className="wizard-button primary" onClick={onSubmit}>{say`Run cleanup`}</button>
  </>}>
    <div className="branch-cleanup-results-summary">Delete {count} selected branch{count === 1 ? "" : "es"}{checked ? (count === 1 ? " with its worktree" : ", each with its worktree") : ""}.</div>
    {checked && <p className="branch-cleanup-item-copy">{say`The local branch goes, and its worktree with it if it has one. The task's own records are copied first, and each one is checked again before it is deleted.`}</p>}
    <div className="branch-cleanup-list">
      {selectedEntries.map(({ name, cleanup }) =>
        <BranchItem key={name} branch={name} execution={cleanup.execution_branch}
          status={cleanup.availability} tone={cleanup.availability}
          copy={mergeTargetText(cleanup.merge_target) || say`Not merged`} risks={cleanup.risks?.map(risk => risks[risk] || "warning")} />)}
    </div>
    <Kept kept={model.kept} />
    {supportsRemote && <label className="branch-cleanup-toggle-row">
      <input type="checkbox" disabled={protectedBase} checked={!protectedBase && !!model.deleteRemote}
        onChange={event => onDeleteRemoteToggle(event.target.checked)} />
      <span>{protectedBase ? say`Remote base branches are protected and won't be deleted` : say`Also delete matching remote branches`}</span>
    </label>}
    <label className="branch-cleanup-toggle-row">
      <input type="checkbox" checked={!!model.forceFilesystemDelete}
        onChange={event => onForceFilesystemDeleteToggle?.(event.target.checked)} />
      <span>{say`Force remove remaining worktree files`}</span>
    </label>
  </Sheet>;
}

export function BranchCleanupModal({ modalEl, dialogEl, model, ...props }) {
  useModalDialog(modalEl, dialogEl, model);
  if (!model?.open) return null;
  if (model.stage === "running") return <Running model={model} {...props} />;
  if (model.stage === "result") return <Results model={model} {...props} />;
  return <Confirm model={model} {...props} />;
}
