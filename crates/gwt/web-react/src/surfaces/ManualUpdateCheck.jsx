import { createPortal } from "react-dom";
import { say } from "../../../web/say.js";

export function ManualUpdateCheck({
  checking, label, state, detail, reason, failure, installUrl, canRetry, onCheck, onRetry,
}) {
  return (
    <>
      <button className="arrange-button" id="update-check-button" type="button"
        title={say`Check for updates now`} disabled={checking} onClick={onCheck}>{say`Check`}</button>
      <span className="update-check-status" id="update-check-status" role="status"
        aria-live="polite" title={label} data-state={state}>{state === "failed" ? say`Check failed` : label}</span>
      {detail && createPortal(
        <>
          <p id="update-check-reason" hidden={!reason}>{reason}</p>
          <p className="update-check-failure" id="update-check-failure" hidden={!failure}>{failure}</p>
          <div className="update-check-actions">
            <button className="arrange-button" id="update-check-retry" type="button"
              hidden={!canRetry} disabled={checking} onClick={onRetry}>{say`Retry update`}</button>
            <a id="update-check-install" target="_blank" rel="noopener noreferrer"
              hidden={!installUrl} href={installUrl}>{say`Manual install`}</a>
          </div>
        </>, detail,
      )}
    </>
  );
}
