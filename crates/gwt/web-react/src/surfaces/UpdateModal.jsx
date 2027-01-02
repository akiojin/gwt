import { SheetClose } from "../components/SheetClose.jsx";
import { useLayoutEffect, useRef } from "react";
import { createFocusTrap } from "../hosts/createFocusTrap.js";
import { focusWithoutScroll } from "../hosts/focus.js";
import { elsewhereNow, interruption, listed, runningNow } from "../components/update-impact.js";
import { say, said } from "../../../web/say.js";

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

// Where an update stands. `checking` starts when the last byte has arrived.
const STEPS = [say`Download`, say`Check`, say`Restart`];
function UpdateSteps({ current }) {
  return <ol className="update-modal__steps" aria-label={say`Steps of the update`}>
    {STEPS.map((step, index) => (
      <li key={step} data-state={index < current ? "done" : index === current ? "current" : "next"}
        aria-current={index === current ? "step" : undefined}>
        <span className="update-modal__step-mark" aria-hidden="true">{index < current ? "✓" : index + 1}</span>{step}
      </li>
    ))}
  </ol>;
}

function restartEffect(impact) {
  const { agents, continuing, others, toolUpdate } = interruption(impact);
  if (!impact.blocking.length) {
    return say`Restart now installs the update and restarts gwt.`;
  }
  const wait = say`Apply after all agents finish waits until nothing is running.`;
  if (toolUpdate) return `${say`gwt cannot restart while an AI tool is being updated.`} ${wait}`;
  if (!continuing) return `${say`Restart now stops them.`} ${wait}`;
  const kept = continuing === agents
    ? say`The agents keep working while gwt restarts, and their windows come back.`
    : say`${continuing} of ${agents} agents keep working while gwt restarts. Restart now stops the others.`;
  return [kept, others && say`Tasks about to start and checks are interrupted, and begin again.`, wait].filter(Boolean).join(" ");
}

function RestartImpact({ impact, phone }) {
  if (!impact) return <p className="update-modal__hint" role="status">{say`Checking which agents and tasks would be interrupted…`}</p>;
  const interrupted = runningNow(impact), elsewhere = elsewhereNow(impact);
  return <>
    <p className="update-modal__hint">{interrupted.length ? [say`Now: ${listed(interrupted)}.`, elsewhere].filter(Boolean).join(" ") : say`Nothing is running.`}</p>
    {impact.issue_numbers.length ? <p className="update-modal__hint">{say`Tasks: ${listed(impact.issue_numbers.map(number => `#${number}`))}.`}</p> : null}
    <p className="update-modal__hint">{restartEffect(impact)}</p>
    {phone ? <p className="update-modal__hint">{say`This page connects again by itself when gwt is back. If gwt does not come back, someone has to open it on the computer.`}</p> : null}
  </>;
}

export function UpdateModal(props) {
  const { state, version, anyway, impact, onCancelRestart } = props;
  const dialog = useRef(null);
  const busy = interruption(impact).stopsWork;
  const confirming = state === "restart-preview" || state === "restart-confirm";
  const closable = confirming || state === "restarting";
  useLayoutEffect(() => {
    const panel = dialog.current;
    const release = createFocusTrap(panel, { document: panel.ownerDocument });
    focusWithoutScroll(panel.querySelector(busy && confirming ? "[data-update-modal-wait-for-idle]" : "button:not([disabled])"));
    return release;
  }, [state, version, anyway, busy]);

  let title, body, actions;
  if (state === "downloading") {
    const { downloaded, total } = props.progress ?? {};
    const checking = Boolean(total) && downloaded >= total;
    title = say`Updating gwt`;
    body = <>
      <UpdateSteps current={checking ? 1 : 0} />
      <p className="update-modal__version" data-update-modal-version="true" role="status">{checking ? say`Checking v${version} before it is used` : say`Downloading v${version}`}</p>
      <DownloadProgress progress={props.progress} />
    </>;
    actions = <Action name="cancel" onClick={props.onCancel}>{say`Cancel`}</Action>;
  } else if (state === "ready") {
    title = say`Update ready`;
    body = <>
      <p className="update-modal__version">{say`gwt v${version} is ready to install.`}</p>
      <p className="update-modal__hint">{anyway
        ? [say`gwt starts no new tasks and updates by itself once the running ones finish.`, say`Apply now anyway restarts gwt at once.`,
          say`Stop waiting lets tasks start again and keeps the update for later.`].join(" ")
        : say`Restart now to launch the new version.`}</p>
      {anyway ? <>
        <p className="update-modal__hint">{props.waitingFor.length ? say`Waiting for:` : say`Waiting until nothing is running.`}</p>
        {props.waitingFor.length ? <ul className="update-modal__waiting">
          {props.waitingFor.map(({ key, project, title, state }) => <li key={key}>
            <span>{[project, title].filter(Boolean).join(": ")}</span>{state ? <small>{state}</small> : null}
          </li>)}
        </ul> : null}
      </> : null}
      {props.openReleaseNotes && <button type="button" className="update-modal__link"
        data-update-modal-release-notes="true" onClick={() => props.openReleaseNotes(version)}>{say`View release notes`}</button>}
    </>;
    actions = <>
      {anyway ? <Action name="stop-waiting" onClick={props.onStopWaiting}>{say`Stop waiting`}</Action>
        : <Action name="later" onClick={props.onLater}>{say`Later`}</Action>}
      <Action name="restart-now" primary onClick={props.onRestart}>{anyway ? say`Apply now anyway` : say`Restart now`}</Action>
    </>;
  } else if (state === "failed") {
    title = say`⚠ Update failed`;
    body = <dl className="update-modal__details">
      <dt>{say`Stage`}</dt><dd data-update-modal-stage="true">{said(props.stage) || say`Unknown stage`}</dd>
      <dt>{say`Reason`}</dt><dd data-update-modal-reason="true">{said(props.reason) || say`Unknown reason`}</dd>
      {props.phone ? null : <><dt>{say`Log`}</dt><dd data-update-modal-log="true">{props.logPath || ""}</dd></>}
    </dl>;
    actions = <>
      {props.phone ? null : <Action name="open-log" onClick={props.onOpenLog}>{say`Open log`}</Action>}
      <Action name="retry" onClick={props.onRetry}>{say`Retry`}</Action>
      <Action name="close" onClick={props.onClose}>{say`Close`}</Action>
    </>;
  } else if (state === "restarting") {
    title = say`Updating gwt`;
    body = <>
      <UpdateSteps current={2} />
      <p className="update-modal__version" role="status">{props.lost
        ? say`gwt v${version} is starting. This page connects again by itself.`
        : say`Restarting gwt to use v${version}. This page connects again by itself.`}</p>
      {props.lost ? <p className="update-modal__hint">{say`If it does not come back in a few minutes, open gwt again on the computer it runs on.`}</p> : null}
    </>;
    // gwt can put the restart off, and says why outside this dialog.
    actions = <Action name="close" onClick={onCancelRestart}>{say`Close`}</Action>;
  } else if (confirming) {
    title = busy ? say`Restart gwt and stop active work?` : say`Restart gwt?`;
    body = <>
      <p className="update-modal__version">{say`gwt v${version} is ready to install.`}</p>
      <RestartImpact impact={impact} phone={props.phone} />
    </>;
    actions = <>
      <Action name="cancel-restart" onClick={onCancelRestart}>{say`Cancel`}</Action>
      <Action name="wait-for-idle" primary={busy} disabled={!impact} onClick={props.onWait}>{say`Apply after all agents finish`}</Action>
      <Action name="confirm-restart" primary={!busy} disabled={!impact} onClick={props.onConfirm}>{say`Restart now`}</Action>
    </>;
  }
  return <div id="update-modal" className="modal-backdrop open update-modal" data-state={state}
    data-version={version} data-variant={state === "ready" ? (anyway ? "anyway" : "ready") : undefined}
    onClick={event => { if (closable && event.target === event.currentTarget) onCancelRestart(); }}>
    <div key={`${state}:${version}:${anyway}`} className="update-modal__panel modal-shell is-sheet" data-state={confirming ? undefined : state}
      role="dialog" aria-modal="true" aria-labelledby="update-modal-title" tabIndex={-1} ref={dialog}
      onKeyDown={event => {
        if (closable && event.key === "Escape") {
          event.preventDefault();
          onCancelRestart();
        }
      }}>
      <div className="modal-header"><h2 id="update-modal-title">{title}</h2>{confirming ? <SheetClose onClose={onCancelRestart} /> : null}</div>
      <div className="modal-body">{body}</div>
      <div className="update-modal__actions modal-footer">{actions}</div>
    </div>
  </div>;
}
