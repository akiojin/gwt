import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { Sheet } from "./Sheet.jsx";
import { say } from "../../../web/say.js";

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
      {asked ? <div className="modal-shell is-sheet" role="alertdialog" aria-modal="true" aria-labelledby="confirm-sheet-title" aria-describedby="confirm-sheet-text" tabIndex={-1} ref={dialog}>
        <Sheet title={asked.title} titleId="confirm-sheet-title" bodyId="confirm-sheet-text" onClose={no} actions={<>
          <button type="button" className="wizard-button" data-confirm="no" onClick={no}>{say`Cancel`}</button>
          <button type="button" className={`wizard-button ${asked.danger ? "destructive" : "primary"}`} data-confirm="yes" onClick={() => onAnswer(true)}>{asked.action}</button>
        </>}>
          <p>{asked.question}</p>
          {asked.details.map(line => <p key={line} className="confirm-sheet__detail">{line}</p>)}
        </Sheet>
      </div> : null}
    </div>
  );
}
