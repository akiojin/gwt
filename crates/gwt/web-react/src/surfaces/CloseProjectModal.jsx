import { useStoreSelector } from "../store/useStoreSelector.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useFallbackFocus } from "../hosts/useFallbackFocus.js";

const selectState = state => state;

export function CloseProjectModal({ store, onCancel, onConfirm, onReconcile, onRetry, createTrap }) {
  const { preview, intent, unknown, absent, retrySameIntent } = useStoreSelector(store, selectState);
  const showPreview = Boolean(preview?.choice_required);
  const showReconcile = !showPreview && Boolean(intent && unknown);
  const open = showPreview || showReconcile;
  const { fallback, optionalRef } = useFallbackFocus();
  const dialog = useFocusTrap(showPreview ? "preview" : showReconcile ? "reconcile" : null, createTrap);
  return <div id="close-project-modal" className={`modal-backdrop${open ? " open" : ""}`}
    aria-hidden={open ? undefined : "true"} onClick={event => { if (event.target === event.currentTarget && showPreview) onCancel(); }}>
    {open && <div className="modal-shell" role="dialog" aria-modal="true" aria-labelledby="close-project-title" tabIndex={-1} ref={dialog}>
      <header className="modal-header"><h2 id="close-project-title">{showPreview ? "Close Project?" : "Check Project Choice"}</h2></header>
      <div className="modal-body">{showPreview ? <>
        <p>{preview.title}: {preview.project_wide ? `close all ${preview.view_count ?? "observed"} project views` : "close the last project view"}.</p>
        <p>Continue keeps requested work running. Stop saves and drains this project. Cancel keeps this view open.</p>
        <ul>{preview.running_agents.map((agent, index) => <li key={index}>{agent.display_name}{agent.branch ? ` (${agent.branch})` : ""}</li>)}</ul>
      </> : <p>{absent ? "No saved receipt was observed. The request may still be in flight. Check status before continuing." : "The result is unconfirmed. Check the saved choice before retrying."}</p>}</div>
      <footer className="modal-footer">{showPreview ? <>
        <button type="button" className="text-button" data-role="close-project-cancel" onClick={onCancel}>Cancel</button>
        <button type="button" className="wizard-button primary" data-role="close-project-continue" onClick={() => onConfirm("continue")}>Continue</button>
        <button type="button" className="wizard-button destructive" data-role="close-project-stop" onClick={() => onConfirm("stop")}>Stop</button>
      </> : <>
        <button type="button" className="wizard-button" ref={fallback} onClick={onReconcile}>Check status</button>
        {retrySameIntent && <button type="button" className="wizard-button" ref={optionalRef} onClick={() => onRetry(intent)}>Retry same choice</button>}
      </>}</footer>
    </div>}
  </div>;
}
