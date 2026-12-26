import { SheetClose } from "../components/SheetClose.jsx";
import { useState } from "react";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;

// A folder typed by hand, where the system's own dialog cannot be used. `path`
// and `onEdit` come from a host that fills the field in itself.
export function OpenProjectPathForm({ onOpen, path, onEdit, open }) {
  const [typed, setTyped] = useState("");
  const value = path ?? typed, edit = onEdit ?? setTyped, folder = value.trim();
  return (
    <details open={open}>
      <summary>Enter folder path…</summary>
      <label className="clone-project-field">
        <span className="clone-project-field-label">Project folder path</span>
        <input type="text" data-open-project-path="" spellCheck={false} placeholder="Full folder path" value={value}
          onInput={event => edit(event.currentTarget.value)}
          onKeyDown={event => { if (event.key === "Enter" && folder) { event.preventDefault(); onOpen(folder); } }} />
      </label>
      <button type="button" className="wizard-button" data-open-project-submit="" disabled={!folder} onClick={() => onOpen(folder)}>Open path</button>
    </details>
  );
}

// Opening another project from a project's page. It stays until the project
// opened, so a path that failed can be corrected.
export function OpenProjectPathDialog({ store, onChoose, onOpen, onEdit, onClose }) {
  const { open, pending, message, path } = useStoreSelector(store, selectState);
  const dialog = useFocusTrap(open, null, { focusDialog: true });
  return (
    <div id="open-project-path-modal" className={`modal-backdrop${open ? " open" : ""}`} aria-hidden={open ? undefined : "true"}
      onClick={event => { if (event.target === event.currentTarget) onClose(); }}
      onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onClose(); } }}>
      <div className="modal-shell" role="dialog" aria-modal="true" aria-labelledby="open-project-path-title" aria-busy={open && pending} tabIndex={-1} ref={dialog}>
        <div className="modal-header"><h2 id="open-project-path-title">Open Project</h2><SheetClose onClose={onClose} /></div>
        <div className="modal-body">
          <p className="project-picker-copy" role="status" hidden={!message}>{message}</p>
          <OpenProjectPathForm open path={path} onEdit={onEdit} onOpen={onOpen} />
        </div>
        <div className="modal-footer">
          <button type="button" className="text-button" onClick={onClose}>Close</button>
          <button type="button" className="wizard-button" onClick={onChoose}>{pending ? "Choosing folder…" : "Choose Folder…"}</button>
        </div>
      </div>
    </div>
  );
}
