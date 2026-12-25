import { useLayoutEffect, useRef } from "react";
import { focusElement } from "../hosts/focus.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;

// The title of a new issue. The store keeps what is typed, because a title that
// could not be registered comes back to it.
export function NewIssue({ store, onTitle, onRegister, onOpenIssue, onClose }) {
  const { open, title, similar } = useStoreSelector(store, selectState);
  const dialog = useFocusTrap(open);
  const input = useRef(null);
  useLayoutEffect(() => { if (open) focusElement(input.current); }, [open]);
  const register = launch => {
    if (!title.trim()) focusElement(input.current);
    else onRegister(title.trim(), launch);
  };
  const onKeyDown = event => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose();
    } else if (event.key === "Enter" && event.target === input.current && !event.nativeEvent.isComposing) {
      event.preventDefault();
      register(false);
    }
  };
  return (
    <div className={`modal-backdrop issue-new-popover${open ? " open" : ""}`} aria-hidden={open ? undefined : "true"}
      onMouseDown={event => event.stopPropagation()} onClick={event => { if (event.target === event.currentTarget) onClose(); }}>
      <div ref={dialog} className="modal-shell issue-new-dialog" role="dialog" aria-modal="true" aria-labelledby="issue-new-heading" tabIndex={-1} onKeyDown={onKeyDown}>
        <header className="modal-header"><h2 id="issue-new-heading">New Issue</h2></header>
        <div className="modal-body issue-new-body">
          <label className="issue-new-field">
            <span>Title</span>
            <input ref={input} type="text" className="issue-new-title" data-role="issue-new-title" placeholder="Issue title" value={title}
              onChange={event => onTitle(event.target.value)} />
          </label>
          <div className="issue-new-similar" role="status">
            {similar.length > 0 ? <>
              <p>There is already a similar issue.</p>
              {similar.map(issue => <button key={issue.number} type="button" className="text-button" onClick={() => onOpenIssue(issue.number)}>{`#${issue.number} ${issue.title}`}</button>)}
            </> : null}
          </div>
        </div>
        <footer className="modal-footer">
          <button type="button" className="text-button" data-action="issue-new-cancel" onClick={onClose}>Cancel</button>
          <button type="button" className="wizard-button" data-action="issue-new-register" onClick={() => register(false)}>Register</button>
          <button type="button" className="wizard-button primary" data-action="issue-new-register-launch" onClick={() => register(true)}>{"Register & launch"}</button>
        </footer>
      </div>
    </div>
  );
}
