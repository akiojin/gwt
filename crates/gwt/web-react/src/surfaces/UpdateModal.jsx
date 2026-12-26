import { SheetClose } from "../components/SheetClose.jsx";
import { useLayoutEffect, useRef } from "react";
import { createFocusTrap } from "../hosts/createFocusTrap.js";
import { focusWithoutScroll } from "../hosts/focus.js";

function Action({ name, primary, children, ...props }) {
  const marker = { [`data-update-modal-${name}`]: "true" };
  return <button type="button" {...marker} {...props}
    className={`update-modal__btn update-modal__btn--${primary ? "primary" : "secondary"}`}>
    {children}
  </button>;
}

function DownloadProgress({ progress }) {
  const { downloaded, total } = progress ?? {};
  const percent = total ? Math.max(0, Math.min(100, Math.round(downloaded / total * 100))) : 0;
  const formatBytes = bytes => `${((bytes ?? 0) / (1024 * 1024)).toFixed(1)} MB`;
  return <>
    <div className="update-modal__progress" role="progressbar" aria-valuemin="0"
      aria-valuemax="100" aria-valuenow={percent} data-update-modal-progress="true">
      <div className="update-modal__progress-fill" style={{ width: `${percent}%` }} />
    </div>
    <p className="update-modal__bytes" data-update-modal-byte-counter="true">
      {formatBytes(downloaded)} / {formatBytes(total)}
    </p>
  </>;
}

const countOf = (impact, kind) => impact?.blocking.filter(item => item.kind === kind).length ?? 0;

// Agents in a seat host go on while gwt restarts, so they stop nothing.
function interruption(impact) {
  const agents = countOf(impact, "active_pane");
  const continuing = Math.min(impact?.continuing_agents ?? 0, agents);
  const others = countOf(impact, "pending_acquire_claim") + countOf(impact, "held_verification_lease");
  const harmless = agents > 0 && continuing === agents && others === 0;
  return { agents, continuing, others, stopsWork: Boolean(impact?.blocking.length) && !harmless };
}

function restartEffect(impact) {
  const { agents, continuing, others } = interruption(impact);
  if (!impact.blocking.length) {
    return "No active agents, pending claims or verification leases were found. Restart now installs the update and restarts gwt.";
  }
  const wait = "Apply after all agents finish waits for the host to be quiet.";
  if (!continuing) return `Restart now stops these agents and interrupts pending claims and verification. ${wait}`;
  const kept = continuing === agents
    ? "The agents keep working while gwt restarts, and their windows come back."
    : `${continuing} of ${agents} agents keep working while gwt restarts. Restart now stops the others.`;
  return `${kept}${others ? " Pending claims and verification are interrupted." : ""} ${wait}`;
}

function RestartImpact({ impact }) {
  if (!impact) return <p className="update-modal__hint" role="status">Checking which agents and tasks would be interrupted…</p>;
  const count = kind => countOf(impact, kind);
  return <>
    <p className="update-modal__hint">
      Running / Starting agents: {count("active_pane")}. Pending claims: {count("pending_acquire_claim")}. Verification leases: {count("held_verification_lease")}. Active executions: {count("active_execution")}.
    </p>
    <p className="update-modal__hint">Affected tasks: {impact.issue_numbers.map(number => `#${number}`).join(", ") || "none"}.</p>
    <p className="update-modal__hint">{restartEffect(impact)}</p>
  </>;
}

export function UpdateModal(props) {
  const { state, version, anyway, impact, submitted, onCancelRestart } = props;
  const dialog = useRef(null);
  const busy = interruption(impact).stopsWork;
  const confirming = state === "restart-preview" || state === "restart-confirm";
  useLayoutEffect(() => {
    const panel = dialog.current;
    const release = createFocusTrap(panel, { document: panel.ownerDocument });
    focusWithoutScroll(panel.querySelector(busy ? "[data-update-modal-wait-for-idle]" : "button:not([disabled])"));
    return release;
  }, [state, version, anyway, busy]);

  let title, body, actions;
  if (state === "downloading") {
    title = "Updating gwt";
    body = <>
      <p className="update-modal__version" data-update-modal-version="true">Downloading v{version}</p>
      <DownloadProgress progress={props.progress} />
    </>;
    actions = <Action name="cancel" onClick={props.onCancel}>Cancel</Action>;
  } else if (state === "ready") {
    title = "Update ready";
    body = <>
      <p className="update-modal__version">gwt v{version} is ready to install.</p>
      <p className="update-modal__hint">{anyway
        ? `The scheduler is letting its agents finish and will apply it automatically once the host is quiet. ${props.waiting} Apply now anyway restarts gwt immediately through the same graceful path; Stop waiting releases the drain and keeps the update staged.`
        : "Restart now to launch the new version."}</p>
      {props.openReleaseNotes && <button type="button" className="update-modal__link"
        data-update-modal-release-notes="true" onClick={() => props.openReleaseNotes(version)}>View release notes</button>}
    </>;
    actions = <>
      {anyway ? <Action name="stop-waiting" onClick={props.onStopWaiting}>Stop waiting</Action>
        : <Action name="later" onClick={props.onLater}>Later</Action>}
      <Action name="restart-now" primary onClick={props.onRestart}>{anyway ? "Apply now anyway" : "Restart now"}</Action>
    </>;
  } else if (state === "failed") {
    title = "⚠ Update failed";
    body = <dl className="update-modal__details">
      <dt>Stage</dt><dd data-update-modal-stage="true">{props.stage || "Unknown stage"}</dd>
      <dt>Reason</dt><dd data-update-modal-reason="true">{props.reason || "Unknown reason"}</dd>
      <dt>Log</dt><dd data-update-modal-log="true">{props.logPath || ""}</dd>
    </dl>;
    actions = <>
      <Action name="open-log" onClick={props.onOpenLog}>Open log</Action>
      <Action name="retry" onClick={props.onRetry}>Retry</Action>
      <Action name="close" onClick={props.onClose}>Close</Action>
    </>;
  } else if (confirming) {
    title = busy ? "Restart gwt and stop active work?" : "Restart gwt?";
    body = <>
      <p className="update-modal__version">gwt v{version} is ready to install.</p>
      <RestartImpact impact={impact} />
    </>;
    actions = <>
      <Action name="cancel-restart" disabled={submitted} onClick={onCancelRestart}>Cancel</Action>
      <Action name="wait-for-idle" primary={busy} disabled={!impact || submitted} onClick={props.onWait}>Apply after all agents finish</Action>
      <Action name="confirm-restart" primary={!busy} disabled={!impact || submitted} onClick={props.onConfirm}>Restart now</Action>
    </>;
  }
  return <div id="update-modal" className="modal-backdrop open update-modal" data-state={state}
    data-version={version} data-variant={state === "ready" ? (anyway ? "anyway" : "ready") : undefined}
    onClick={event => { if (confirming && event.target === event.currentTarget) onCancelRestart(); }}>
    <div key={`${state}:${version}:${anyway}`} className="update-modal__panel modal-shell" data-state={confirming ? undefined : state}
      role="dialog" aria-modal="true" aria-labelledby="update-modal-title" tabIndex={-1} ref={dialog}
      onKeyDown={event => {
        if (confirming && event.key === "Escape") {
          event.preventDefault();
          onCancelRestart();
        }
      }}>
      <div className="modal-header"><h2 id="update-modal-title">{title}</h2>{confirming ? <SheetClose disabled={submitted} onClose={onCancelRestart} /> : null}</div>
      <div className="modal-body">{body}</div>
      <div className="update-modal__actions modal-footer">{actions}</div>
    </div>
  </div>;
}
