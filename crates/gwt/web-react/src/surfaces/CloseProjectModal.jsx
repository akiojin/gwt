import { SheetClose } from "../components/SheetClose.jsx";
import { useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useFallbackFocus } from "../hosts/useFallbackFocus.js";
import { say } from "../../../web/say.js";

const selectState = state => state;

const CHOICES = [
  { value: "continue", label: say`Let the agents keep working`, detail: say`Work already asked for runs to the end.` },
  { value: "stop", label: say`Stop the work too`, detail: say`gwt saves the work and lets it wind down.` },
];

function ClosePreview({ preview, onCancel, onConfirm }) {
  const [choice, setChoice] = useState("continue");
  const agents = preview.running_agents;
  return <>
    <div className="modal-body close-project">
      <p>{!preview.project_wide ? say`${preview.title}: close the last project view. The files and conversations stay.`
        : preview.view_count == null ? say`${preview.title}: close all observed project views. The files and conversations stay.`
          : say`${preview.title}: close all ${preview.view_count} project views. The files and conversations stay.`}</p>
      <fieldset className="close-project__choices">
        <legend>{!agents.length ? say`The project's work` : agents.length === 1 ? say`1 agent is working` : say`${agents.length} agents are working`}</legend>
        {CHOICES.map(item => <label key={item.value} className="close-project__choice">
          {/* A click, or an arrow key's click, chooses; onChange only keeps the input controlled. */}
          <input type="radio" name="close-project-choice" value={item.value} data-role={`close-project-${item.value}`}
            checked={choice === item.value} onChange={() => {}} onClick={() => setChoice(item.value)} />
          <span><b>{item.label}</b><small>{item.detail}</small></span>
        </label>)}
      </fieldset>
      {agents.length > 0 && <ul>{agents.map((agent, index) => <li key={index}>{agent.display_name}{agent.branch ? ` (${agent.branch})` : ""}</li>)}</ul>}
    </div>
    <footer className="modal-footer">
      <button type="button" className="text-button" data-role="close-project-cancel" onClick={onCancel}>{say`Cancel`}</button>
      <button type="button" className={`wizard-button ${choice === "stop" ? "destructive" : "primary"}`} data-role="close-project-confirm"
        onClick={() => onConfirm(choice)}>{choice === "stop" ? say`Stop and close` : say`Close project`}</button>
    </footer>
  </>;
}

export function CloseProjectModal({ store, onCancel, onConfirm, onReconcile, onRetry }) {
  const { preview, intent, unknown, absent, retrySameIntent } = useStoreSelector(store, selectState);
  const showPreview = Boolean(preview?.choice_required);
  const showReconcile = !showPreview && Boolean(intent && unknown);
  const open = showPreview || showReconcile;
  const { fallback, optionalRef } = useFallbackFocus();
  const dialog = useFocusTrap(showPreview ? "preview" : showReconcile ? "reconcile" : null);
  return <div id="close-project-modal" className={`modal-backdrop${open ? " open" : ""}`}
    aria-hidden={open ? undefined : "true"} onClick={event => { if (event.target === event.currentTarget && showPreview) onCancel(); }}>
    {open && <div className="modal-shell" role="dialog" aria-modal="true" aria-labelledby="close-project-title" tabIndex={-1} ref={dialog}>
      <header className="modal-header"><h2 id="close-project-title">{showPreview ? say`Close Project?` : say`Check Project Choice`}</h2>{showPreview ? <SheetClose onClose={onCancel} /> : null}</header>
      {showPreview ? <ClosePreview key={preview.token?.nonce} preview={preview} onCancel={onCancel} onConfirm={onConfirm} /> : <>
        <div className="modal-body"><p>{absent ? say`No saved receipt was observed. The request may still be in flight. Check status before continuing.` : say`The result is unconfirmed. Check the saved choice before retrying.`}</p></div>
        <footer className="modal-footer">
          <button type="button" className="wizard-button" ref={fallback} onClick={onReconcile}>{say`Check status`}</button>
          {retrySameIntent && <button type="button" className="wizard-button" ref={optionalRef} onClick={() => onRetry(intent)}>{say`Retry same choice`}</button>}
        </footer>
      </>}
    </div>}
  </div>;
}
