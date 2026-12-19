import { useResumePickerDialog } from "../hosts/useResumePickerDialog.js";

// Trim a full worktree path down to the last two segments so the picker
// row stays scannable on small modals. e.g.
// `/Users/akiojin/Workbench/gwt/work/20260518-0818` becomes
// `gwt / work/20260518-0818`. Leading-slash paths drop the absolute
// prefix so the user sees "what" not "where".
function shortenWorktreePath(path) {
  if (typeof path !== "string" || !path) return "";
  const trimmed = path.replace(/\\+/g, "/").replace(/\/+$/, "");
  const parts = trimmed.split("/").filter(Boolean);
  if (parts.length <= 2) return trimmed;
  return `${parts[parts.length - 2]} / ${parts[parts.length - 1]}`;
}

// Convert an ISO 8601 timestamp into a compact relative string ("3m ago"
// / "2h ago" / "yesterday") so the row sticks to one line instead of
// showing the full RFC-3339 form. Falls back to the raw value when
// parsing fails so the picker never silently drops a timestamp.
function formatRelativeTime(iso) {
  if (typeof iso !== "string" || !iso) return "";
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) return iso;
  const diff = Date.now() - ms;
  if (diff < 0) return new Date(ms).toLocaleString();
  const sec = Math.floor(diff / 1000);
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  if (hr < 24) return `${hr}h ago`;
  const days = Math.floor(hr / 24);
  if (days < 7) return `${days}d ago`;
  return new Date(ms).toLocaleDateString();
}

const lifecycleLabels = new Map([
  ["running", "Running"], ["interrupted", "Interrupted"], ["active", "Active"],
]);

function SessionRow({ agent, pendingSessionId, onPick }) {
  const name = agent.display_name || agent.agent_id;
  const lifecycle = lifecycleLabels.get(agent.lifecycle_status);
  const label = lifecycle || (agent.resume_kind === "native_picker" ? "Open picker" : "Conversation");
  const metadata = [
    ["Branch", agent.branch],
    ["Worktree", shortenWorktreePath(agent.worktree_path)],
    ["Last", formatRelativeTime(agent.last_activity_at)],
  ].filter(([, value]) => value);
  return <button type="button"
    className={`workspace-resume-picker-row${agent.session_id === pendingSessionId ? " is-pending" : ""}`}
    data-session-id={agent.session_id} data-execution-intent="resume"
    aria-label={`Open ${name} Session (${label})`} disabled={!!pendingSessionId}
    onClick={event => {
      event.preventDefault();
      event.stopPropagation();
      onPick(agent);
    }}>
    <div className="workspace-resume-picker-row-heading">
      <span className="workspace-resume-picker-row-name">{name}</span>
      <span className={`workspace-resume-picker-row-tag is-${lifecycle ? agent.lifecycle_status : "conversation"}`}>{label}</span>
    </div>
    {metadata.length > 0 && <div className="workspace-resume-picker-row-meta">
      {metadata.map(([key, value]) => <div key={key} className="workspace-resume-picker-row-meta-line">
        <span className="workspace-resume-picker-row-meta-label">{key}</span>
        <span className="workspace-resume-picker-row-meta-value">{value}</span>
      </div>)}
    </div>}
  </button>;
}

export function WorkspaceResumePicker(props) {
  const { open, agents, pendingSessionId, error, onPick, onDismiss } = props;
  const cancel = useResumePickerDialog(props);
  if (!open) return null;
  return <>
    <h2 className="workspace-resume-picker-title" id="workspace-resume-picker-title">Open Session</h2>
    <p className="workspace-resume-picker-subtitle">Open a previous conversation and keep talking in it. Use Continue work to start a new linked execution for this Work.</p>
    {agents.length === 0
      ? <div className="workspace-resume-picker-empty" role="status">No sessions are available to resume. Use Continue work to start working again.</div>
      : <div className="workspace-resume-picker-list">
        {agents.map(agent => <SessionRow key={agent.session_id} agent={agent} pendingSessionId={pendingSessionId} onPick={onPick} />)}
      </div>}
    {pendingSessionId && <div className="workspace-resume-picker-pending" role="status" aria-live="polite">Opening session... waiting for the agent window.</div>}
    {error && <div className="workspace-resume-picker-error" role="alert">{error}</div>}
    <div className="workspace-resume-picker-actions">
      <button ref={cancel} type="button" className="wizard-button workspace-resume-picker-cancel" onClick={event => {
        event.preventDefault();
        event.stopPropagation();
        onDismiss();
      }}>Cancel</button>
    </div>
  </>;
}
