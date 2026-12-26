import { useStoreSelector } from "../store/useStoreSelector.js";

// Where new projects go, for the first setup and for Settings. The host
// (crates/gwt/web/projects-folder.js) derives everything shown here.
const selectView = view => view;

function Inside({ view }) {
  if (!view.inside.length) return null;
  return (
    <figure className="gwt-folder__inside">
      <figcaption>{view.inside_title}</figcaption>
      <ul>
        {view.inside.map(({ depth, name, note }) => (
          <li key={name} data-depth={depth}><code>{name}</code><span>{note}</span></li>
        ))}
      </ul>
    </figure>
  );
}

function Editor({ view, actions }) {
  return (
    <form className="gwt-folder__form" onSubmit={event => { event.preventDefault(); actions.save(); }}>
      <div className="gwt-folder__field">
        <label>
          {view.label}
          <input type="text" data-projects-folder-input autoComplete="off" autoCapitalize="off" spellCheck={false} value={view.draft} aria-invalid={view.error ? true : undefined} onChange={event => actions.type(event.currentTarget.value)} />
        </label>
        <button type="button" className="wizard-button" data-projects-folder-choose disabled={view.busy} onClick={actions.choose}>{view.choose}</button>
      </div>
      {view.error ? <p className="gwt-folder__error" role="alert">{view.error}</p> : null}
      {view.draftNote ? <p className="gwt-folder__note" role="status" data-projects-folder-look>{view.draftNote}</p> : null}
      <Inside view={view} />
      <div className="gwt-folder__end">
        <button type="button" className="wizard-button" data-projects-folder-cancel onClick={actions.cancel}>{view.cancel}</button>
        <button type="submit" className="wizard-button primary" data-projects-folder-save disabled={!view.canSave}>{view.save}</button>
      </div>
    </form>
  );
}

export function ProjectsFolder({ store, actions, place }) {
  const view = useStoreSelector(store, selectView);
  const settings = place === "settings";
  return (
    <div className="gwt-folder" data-projects-folder={place}>
      <div className={settings ? "settings-row" : "gwt-folder__row"}>
        <div className={settings ? "settings-row-text" : "gwt-folder__text"}>
          {settings ? <span className="settings-row-title">{view.title}</span> : null}
          {settings ? <p className="settings-help">{view.help[place]}</p> : null}
          <b className="gwt-folder__path" data-projects-folder-path>{view.path || "…"}</b>
          {settings ? null : <span>{view.help[place]}</span>}
          {view.note ? <p className="gwt-folder__note" data-projects-folder-note>{view.note}</p> : null}
        </div>
        {view.editing ? null : (
          <div className={settings ? "settings-row-control" : undefined}>
            <button type="button" className="wizard-button" data-projects-folder-change aria-label={`${view.change}: ${view.title}`} disabled={!view.path || view.busy} onClick={actions.open}>{view.change}</button>
          </div>
        )}
      </div>
      {view.editing ? <Editor view={view} actions={actions} /> : settings ? <Inside view={view} /> : null}
    </div>
  );
}
