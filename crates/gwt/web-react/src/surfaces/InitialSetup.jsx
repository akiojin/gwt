import { useEffect, useRef } from "react";
import { ProjectsFolder } from "./ProjectsFolder.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";

// The first setup, on one screen. The host (crates/gwt/web/initial-setup.js)
// derives everything shown here; this surface only draws it.
const selectModel = state => state;

function Terminal({ id, onMount }) {
  const element = useRef(null);
  useEffect(() => onMount(element.current, id), [id, onMount]);
  return <div className="gwt-initial__terminal" data-setup-terminal ref={element} />;
}

function Identity({ identity, actions }) {
  return (
    <form className="gwt-initial__identity" onSubmit={event => { event.preventDefault(); actions.saveIdentity(); }}>
      <label>
        {identity.labels.name}
        <input type="text" autoComplete="name" data-git-name defaultValue={identity.name} onInput={event => actions.identity({ gitName: event.currentTarget.value })} />
      </label>
      <label>
        {identity.labels.email}
        <input type="email" autoComplete="email" data-git-email defaultValue={identity.email} onInput={event => actions.identity({ gitEmail: event.currentTarget.value })} />
      </label>
      <button type="submit" className="wizard-button primary" data-git-save disabled={!identity.canSave}>{identity.saving ? identity.labels.saving : identity.labels.save}</button>
    </form>
  );
}

// The field alone holds the key: the host gets it once, on submit.
function ApiKey({ tool, form, onSave }) {
  return (
    <form className="gwt-initial__identity" onSubmit={event => { event.preventDefault(); onSave(tool, event.currentTarget.elements.key.value); }}>
      <label>
        {form.label}
        <input type="password" name="key" autoComplete="off" spellCheck={false} required data-setup-key readOnly={form.saving} />
      </label>
      <button type="submit" className="wizard-button primary" data-setup-key-save disabled={form.saving}>{form.save}</button>
    </form>
  );
}

// Signing in or an API key: which one, and what each costs, before either starts.
function Ways({ id, ways, onPick }) {
  return (
    <div className="gwt-initial__ways" role="group" aria-label={ways.question}>
      {ways.choices.map(choice => (
        <button key={choice.kind} type="button" data-setup-action={choice.kind} onClick={() => onPick(choice.kind, id)}>
          <b>{choice.label}</b><span>{choice.note}</span>
        </button>
      ))}
    </div>
  );
}

// One thing the setup checks, or one tool of the Tools screen
// (tools-and-accounts FR-028), which has nothing to sign in to in its row.
export function CheckRow({ row, identity, copyLabel, actions }) {
  const ready = row.state === "ready" && !row.busy;
  const accounts = `gwt-initial-accounts-${row.id}`;
  return (
    <li className="gwt-initial__check" data-setup-check={row.id} data-state={row.busy ? "busy" : row.state}>
      <div className="gwt-initial__row">
        {row.order ? <span className="gwt-initial__mark" aria-hidden="true">{ready ? "✓" : row.order}</span> : null}
        <span className="gwt-initial__text">{row.opens ? <button type="button" className="gwt-initial__open" aria-label={`Details for ${row.name}`} onClick={() => actions.row("open", row.id)}><b>{row.name}</b></button> : <b>{row.name}</b>}{row.detail ? <span>{row.detail}</span> : null}</span>
        <span className="gwt-initial__controls">
          {row.busy ? <span className="gwt-initial__busy" role="status">{row.busy}</span> : null}
          {row.accounts ? (
            <button type="button" className="gwt-initial__count" data-setup-action="accounts" aria-expanded={row.accounts.open} aria-controls={row.accounts.open ? accounts : undefined} aria-label={`${row.accounts.label}: ${row.name}`} onClick={() => actions.row("accounts", row.id)}>{row.accounts.label}</button>
          ) : null}
          {row.actions.map(action => (
            <button key={action.kind} type="button" className={`wizard-button${action.primary && !row.waits ? " primary" : ""}`} data-setup-action={action.kind} aria-label={`${action.label}: ${row.name}`} disabled={row.waits || action.disabled} onClick={() => actions.row(action.kind, row.id)}>
              {action.label}
            </button>
          ))}
        </span>
      </div>
      {row.accounts?.open || row.ways || row.error || row.help || row.identity || row.login || row.key ? (
        <div className="gwt-initial__more">
          {row.accounts?.open ? <ul className="gwt-initial__accounts" id={accounts}>{row.accounts.names.map(item => item.id ? (
            <li key={item.id}><button type="button" onClick={() => actions.row("account", item.id)}>{item.title}</button>{item.state.kind === "signed_out" ? ` · ${item.state.label}` : ""}</li>
          ) : <li key={item}>{item}</li>)}</ul> : null}
          {row.error ? <p className="gwt-initial__error" role="alert">{row.error}</p> : null}
          {row.help ? <p>{row.help}</p> : null}
          {row.command ? (
            <div className="gwt-initial__command">
              <code>{row.command}</code>
              <button type="button" className="wizard-button" onClick={() => actions.copy(row.command)}>{copyLabel}</button>
            </div>
          ) : null}
          {row.ways ? <Ways id={row.id} ways={row.ways} onPick={actions.row} /> : null}
          {row.key ? <ApiKey tool={row.id} form={row.key} onSave={actions.saveKey} /> : null}
          {row.identity ? <Identity identity={identity} actions={actions} /> : null}
          {row.login ? <Terminal id={row.login} onMount={actions.mountTerminal} /> : null}
        </div>
      ) : null}
    </li>
  );
}

// gwt's GitHub App draws its own words and dialogs (crates/gwt/web/github-apps.js).
function AppRow({ app, onMount }) {
  const element = useRef(null);
  useEffect(() => onMount(element.current), [onMount]);
  return (
    <li className="gwt-initial__check" data-setup-check="github-app" data-state={!app.possible ? "skipped" : app.ready ? "ready" : "missing"}>
      <div className="gwt-initial__row">
        <span className="gwt-initial__mark" aria-hidden="true">{!app.possible ? "–" : app.ready ? "✓" : app.order}</span>
        <div className="gwt-initial__app" ref={element} />
      </div>
    </li>
  );
}

function GroupTitle({ title, hint }) {
  return <h3 className="gwt-initial__group">{title}{hint ? <span>{hint}</span> : null}</h3>;
}

function Checks({ part, group, view, actions }) {
  return (
    <section data-setup-part={part}>
      <GroupTitle title={group.title} hint={group.hint} />
      <ul className="gwt-initial__list">
        {group.rows.map(row => <CheckRow key={row.id} row={row} identity={view.identity} copyLabel={view.copyLabel} actions={actions} />)}
        {group.app ? <AppRow app={group.app} onMount={actions.mountApp} /> : null}
      </ul>
    </section>
  );
}

export function InitialSetup({ store, actions }) {
  const view = useStoreSelector(store, selectModel);
  return (
    <section className="gwt-initial" data-initial-setup aria-labelledby="gwt-initial-brand">
      <header className="gwt-initial__brand"><span aria-hidden="true">g</span><h1 id="gwt-initial-brand">{view.brand}</h1>{view.computer ? <span data-setup-computer>{view.computer}</span> : null}</header>
      <div className="gwt-initial__card">
        <p className="gwt-initial__status" role="status">{view.status}</p>
        {view.error ? <p className="gwt-initial__error" role="alert" data-setup-error>{view.error}</p> : null}
        <h2>{view.title}</h2>
        {view.lead ? <p className="gwt-initial__lead">{view.lead}</p> : null}
        {view.required ? <Checks part="required" group={view.required} view={view} actions={actions} /> : null}
        {view.folder ? (
          <section data-setup-part="folder">
            <GroupTitle title={view.folder.title} hint={view.folder.hint} />
            <div className="gwt-initial__list"><ProjectsFolder {...actions.folder} place="setup" /></div>
          </section>
        ) : null}
        {view.tools ? <Checks part="tools" group={view.tools} view={view} actions={actions} /> : null}
        {view.optional ? <Checks part="optional" group={view.optional} view={view} actions={actions} /> : null}
        <div className="gwt-initial__go">
          <p data-setup-about>{view.about}</p>
          <div className="gwt-initial__nav">
            {view.reason ? <p id="gwt-initial-reason" data-setup-reason>{view.reason}</p> : null}
            {view.showAgain ? (
              <button type="button" className="wizard-button" data-setup-check-again disabled={view.checking} onClick={actions.check}>{view.checking ? view.checkingLabel : view.again}</button>
            ) : null}
            <button type="button" className="wizard-button primary" data-setup-start disabled={!view.canStart} aria-describedby={view.reason ? "gwt-initial-reason" : undefined} onClick={actions.start}>{view.start}</button>
          </div>
        </div>
      </div>
    </section>
  );
}
