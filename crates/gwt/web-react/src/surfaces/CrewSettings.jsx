import { useId } from "react";
import { AgentEditor, Avatar } from "../components/AgentEditor.jsx";
import { ToolNavigation } from "../components/ToolNavigation.jsx";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

// The Project Manager and the agents of this machine. The host owns the state,
// the rules and the strings; see crew-settings.js.
function Person({ row, busy, edit, onEdit }) {
  return (
    <li className="gwt-initial__row" data-crew-member>
      <Avatar avatar={row.avatar} />
      <span className="gwt-initial__text">
        <b>{row.name}{row.speed ? <span className="gwt-crew__speed">{row.speed}</span> : null}</b>
        <span data-empty={row.empty || undefined}>{row.detail}</span>
      </span>
      {row.now ? <span className="gwt-crew__now">{row.now}</span> : null}
      <button type="button" className="wizard-button" aria-label={`${edit} ${row.name}`} disabled={busy} onClick={onEdit}>{edit}</button>
    </li>
  );
}

function RemoveQuestion({ view, actions }) {
  const id = useId();
  const dialog = useFocusTrap(true);
  return (
    <div className="modal-backdrop open gwt-agent-editor" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); actions.cancelRemove(); } }}>
      <div ref={dialog} className="modal-shell" role="alertdialog" aria-modal="true" aria-labelledby={`${id}-title`} aria-describedby={`${id}-detail`}>
        <header className="modal-header"><h2 id={`${id}-title`}>{view.title}</h2></header>
        <div className="modal-body"><p id={`${id}-detail`}>{view.detail}</p></div>
        <footer className="modal-footer">
          <button type="button" className="wizard-button" onClick={actions.cancelRemove}>{view.cancel}</button>
          <button type="button" className="wizard-button destructive" data-crew-remove onClick={actions.confirmRemove}>{view.confirm}</button>
        </footer>
      </div>
    </div>
  );
}

export function CrewSettings({ store, actions, toolActions }) {
  const view = useStoreSelector(store, state => state);
  return (
    <>
    <section className="exec-env" aria-label={view.title} data-crew-settings>
      <ToolNavigation current="agents" actions={{ ...toolActions, agents: () => {} }} />
      <div className="gwt-env__top">
        <div className="exec-env__header">
          <h1 tabIndex={-1}>{view.title}</h1>
          <p className="exec-env__lead">{view.lead}</p>
        </div>
        <button type="button" className="exec-env__primary" data-crew-add disabled={view.busy || !view.pmRow} onClick={actions.add}>{view.add}</button>
      </div>
      <p className="gwt-initial__status" role="status">{view.status}</p>
      {view.error ? <p className="exec-env__error" role="alert">{view.error}</p> : null}
      {view.pmRow ? (
        <>
          <section className="gwt-crew__group">
            <h2>{view.pm}</h2>
            <ul className="gwt-initial__list" aria-label={view.pm}>
              <Person row={view.pmRow} busy={view.busy} edit={view.edit} onEdit={() => actions.edit("pm")} />
            </ul>
            <p className="exec-env__hint">{view.pmNote}</p>
          </section>
          <section className="gwt-crew__group">
            <h2>{view.agents} <span>{view.count}</span></h2>
            <ul className="gwt-initial__list" aria-label={view.agents}>
              {view.rows.map((row, index) => <Person key={index} row={row} busy={view.busy} edit={view.edit} onEdit={() => actions.edit(index)} />)}
            </ul>
          </section>
        </>
      ) : null}
    </section>
    {view.editor ? <AgentEditor view={view.editor} actions={actions} /> : null}
    {view.removing ? <RemoveQuestion view={view.removing} actions={actions} /> : null}
    </>
  );
}
