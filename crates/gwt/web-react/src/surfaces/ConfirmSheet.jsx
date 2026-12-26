import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;

// One question before an act that cannot be taken back. It opens on Cancel.
export function ConfirmSheet({ store, onAnswer }) {
  const asked = useStoreSelector(store, selectState);
  const dialog = useFocusTrap(asked);
  const no = () => onAnswer(false);
  return (
    <div className={`modal-backdrop confirm-sheet${asked ? " open" : ""}`} aria-hidden={asked ? undefined : "true"}
      onClick={event => { if (event.target === event.currentTarget) no(); }}
      onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); no(); } }}>
      {asked ? <div className="modal-shell" role="alertdialog" aria-modal="true" aria-labelledby="confirm-sheet-title" aria-describedby="confirm-sheet-text" tabIndex={-1} ref={dialog}>
        <div className="modal-header"><h2 id="confirm-sheet-title">{asked.title}</h2></div>
        <div className="modal-body" id="confirm-sheet-text">
          <p>{asked.question}</p>
          {asked.details.map(line => <p key={line} className="confirm-sheet__detail">{line}</p>)}
        </div>
        <div className="modal-footer">
          <button type="button" className="wizard-button" data-confirm="no" onClick={no}>Cancel</button>
          <button type="button" className={`wizard-button ${asked.danger ? "destructive" : "primary"}`} data-confirm="yes" onClick={() => onAnswer(true)}>{asked.action}</button>
        </div>
      </div> : null}
    </div>
  );
}
