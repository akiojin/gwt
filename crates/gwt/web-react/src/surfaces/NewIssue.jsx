import { SheetClose } from "../components/SheetClose.jsx";
import { useLayoutEffect, useRef } from "react";
import { focusElement } from "../hosts/focus.js";
import { TaskMark } from "../components/TaskMark.jsx";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const selectState = state => state;

// Every string this dialog shows.
const COPY = {
  title: say`Add a task`,
  pm: say`Tell the Project Manager what you want, and it writes the tasks for you. Add one here when you already know it.`,
  askPm: say`Talk to the PM`,
  name: say`Title`,
  similar: say`There is already a similar task.`,
  body: say`What is wanted`,
  bodyHint: say`What should change, and when is it done?`,
  theme: say`Theme`,
  noTheme: say`None`,
  queue: say`Put it in the queue, and start it when a place opens`,
  cancel: say`Cancel`,
  add: say`Add`,
  adding: say`Adding…`,
};

// A task that a person already knows (theme-management FR-025). The store keeps
// what is typed, so a refusal, or closing the dialog, loses nothing.
export function NewIssue({ store, onChange, onAdd, onOpenIssue, onAskPm, onClose }) {
  const { open, title, body, theme, queue, similar, themes, adding, error } = useStoreSelector(store, selectState);
  const dialog = useFocusTrap(open);
  const input = useRef(null);
  useLayoutEffect(() => { if (open) focusElement(input.current); }, [open]);
  const add = event => {
    event.preventDefault();
    if (!title.trim()) focusElement(input.current);
    else if (!adding) {
      // The form is off until the answer comes, so nothing typed meanwhile is
      // lost with it, and a field that is off drops the focus. The dialog keeps
      // it, so Escape still closes.
      focusElement(dialog.current);
      onAdd();
    }
  };
  const onKeyDown = event => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    onClose();
  };
  return (
    <div className={`modal-backdrop issue-new-popover${open ? " open" : ""}`} aria-hidden={open ? undefined : "true"}
      onMouseDown={event => event.stopPropagation()} onClick={event => { if (event.target === event.currentTarget) onClose(); }}>
      <form ref={dialog} className="modal-shell issue-new-dialog" role="dialog" aria-modal="true" aria-labelledby="issue-new-heading" tabIndex={-1}
        onKeyDown={onKeyDown} onSubmit={add}>
        <header className="modal-header"><h2 id="issue-new-heading">{COPY.title}</h2><SheetClose onClose={onClose} /></header>
        <div className="modal-body issue-new-body">
          <div className="issue-new-pm"><p>{COPY.pm}</p>
            <button type="button" className="wizard-button is-compact" data-action="issue-new-ask" onClick={onAskPm}>{COPY.askPm}</button></div>
          <label className="issue-new-field">
            <span>{COPY.name}</span>
            <input ref={input} type="text" className="issue-new-title" data-role="issue-new-title" maxLength={256} value={title} disabled={adding}
              onChange={event => onChange({ title: event.target.value })} />
          </label>
          <div className="issue-new-similar" role="status">
            {similar.length > 0 ? <>
              <p>{COPY.similar}</p>
              {similar.map(issue => <button key={issue.number} type="button" className="text-button" onClick={() => onOpenIssue(issue.number)}>
                <TaskMark state={issue.mark} />{`#${issue.number} ${issue.title}`}<small>{issue.state}</small></button>)}
            </> : null}
          </div>
          <label className="issue-new-field">
            <span>{COPY.body}</span>
            <textarea className="issue-new-title" data-role="issue-new-body" rows={5} placeholder={COPY.bodyHint} value={body} disabled={adding}
              onChange={event => onChange({ body: event.target.value })} />
          </label>
          <label className="issue-new-field">
            <span>{COPY.theme}</span>
            <select className="issue-new-title" data-role="issue-new-theme" value={theme ?? ""} disabled={adding}
              onChange={event => onChange({ theme: Number(event.target.value) || null })}>
              <option value="">{COPY.noTheme}</option>
              {themes.map(item => <option key={item.number} value={item.number}>{item.title}</option>)}
            </select>
          </label>
          <label className="issue-new-check">
            <input type="checkbox" data-role="issue-new-queue" checked={queue} disabled={adding} onChange={event => onChange({ queue: event.target.checked })} />
            <span>{COPY.queue}</span>
          </label>
          {error ? <p className="issue-new-error" role="alert">{error}</p> : null}
        </div>
        <footer className="modal-footer">
          <button type="button" className="wizard-button" data-action="issue-new-cancel" onClick={onClose}>{COPY.cancel}</button>
          <button type="submit" className="wizard-button primary" data-action="issue-new-register" disabled={adding}>{adding ? COPY.adding : COPY.add}</button>
        </footer>
      </form>
    </div>
  );
}
