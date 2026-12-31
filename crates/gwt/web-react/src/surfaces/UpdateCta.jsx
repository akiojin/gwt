import { say } from "../../../web/say.js";

// Keep the notice shell as the React root so it stays beside the toast region.
export function UpdateCta({ status, text, title = text, onApply, onDismiss, onCancel, cancelling }) {
  if (status === "scheduled") {
    return (
      <>
        <div id="update-cta" className="update-cta is-scheduled" data-status={status}>{text}</div>
        <button type="button" className="update-cta update-cta__cancel"
          data-update-cta-cancel="true" disabled={cancelling} onClick={onCancel}>{say`Cancel automatic update`}</button>
      </>
    );
  }
  const applying = status === "applying";
  return (
    <>
      <button type="button" id="update-cta" data-update-cta-action="true" data-status={status}
        className={status === "available" ? "update-cta" : `update-cta is-${status}`}
        title={title} aria-label={text} aria-live="polite" disabled={applying} onClick={onApply}>
        {text}
      </button>
      {!applying && (
        <button type="button" className="update-cta__dismiss" data-update-cta-dismiss="true"
          title={say`Dismiss update notification`} aria-label={say`Dismiss update notification`}
          onClick={onDismiss}>×</button>
      )}
    </>
  );
}
