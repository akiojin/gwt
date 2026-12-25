import { AgentEditor, Avatar } from "../components/AgentEditor.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";

// The agents of one project, in Settings. The host owns the state, the rules
// and the strings; see project-agents.js.
function Agent({ row, view, actions }) {
  const button = (label, onClick, disabled = false) => (
    <button type="button" className="wizard-button" aria-label={`${label}: ${row.name}`} disabled={view.busy || disabled} onClick={onClick}>{label}</button>
  );
  return (
    <li className="settings-row" data-project-agent={row.id} data-off={row.off || undefined}>
      <Avatar avatar={row.avatar} />
      <div className="settings-row-text">
        <span className="settings-row-title">
          {row.name}
          {row.speed ? <span className="gwt-crew__speed">{row.speed}</span> : null}
          {row.tag ? <span className="gwt-crew__speed" data-agent-tag="">{row.tag}</span> : null}
        </span>
        <p className="settings-help">{row.detail}</p>
        {view.canChange && row.last ? <p className="settings-help">{view.last}</p> : null}
      </div>
      {view.canChange ? (
        <div className="settings-row-control">
          {row.off ? button(view.on, () => actions.useAgain(row.id)) : (
            <>
              {row.canReset ? button(view.reset, () => actions.reset(row.id)) : null}
              {button(view.edit, () => actions.edit(row.id))}
              {button(view.off, () => actions.leaveOut(row.id), row.last)}
            </>
          )}
        </div>
      ) : null}
    </li>
  );
}

export function ProjectAgents({ store, actions }) {
  const view = useStoreSelector(store, state => state);
  return (
    <>
      <section className="project-agents" aria-label={view.title}>
        <h3 className="settings-card-title">{view.title}{view.rows.length ? <span>{view.count}</span> : null}</h3>
        <p className="settings-help">{view.lead}</p>
        {view.rows.length ? (
          <ul className="settings-card" aria-label={view.title}>
            {view.rows.map(row => <Agent key={row.id} row={row} view={view} actions={actions} />)}
          </ul>
        ) : <p className="settings-help">{view.loaded ? view.none : view.loading}</p>}
        <div className="project-agents__actions">
          {view.canChange ? <button type="button" className="wizard-button" data-project-agent-add="" disabled={view.busy} onClick={actions.add}>{view.add}</button> : null}
          {view.canReset ? <button type="button" className="wizard-button" data-project-agent-reset="" disabled={view.busy} onClick={actions.resetAll}>{view.resetAll}</button> : null}
          <button type="button" className="wizard-button" data-project-agent-open="" onClick={actions.open}>{view.open}</button>
        </div>
        <p className="settings-status" role="status">{view.status}</p>
        {view.error ? <p className="settings-status" data-kind="error" role="alert">{view.error}</p> : null}
      </section>
      {view.editor ? <AgentEditor view={view.editor} actions={actions} /> : null}
    </>
  );
}
