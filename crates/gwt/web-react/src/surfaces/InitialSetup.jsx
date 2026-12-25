import { useEffect, useRef } from "react";
import { AgentEditor, Avatar } from "../components/AgentEditor.jsx";
import { focusElement } from "../hosts/focus.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

// The first setup in two steps. The host (crates/gwt/web/initial-setup.js)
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

function CheckRow({ row, identity, copyLabel, actions }) {
  return (
    <li className="gwt-initial__check" data-setup-check={row.id} data-state={row.busy ? "busy" : row.state}>
      <div className="gwt-initial__row">
        <span className="gwt-initial__mark" aria-hidden="true">{row.state === "ready" && !row.busy ? "✓" : ""}</span>
        <span className="gwt-initial__text"><b>{row.name}</b><span>{row.detail}</span></span>
        <span className="gwt-initial__controls">
          {row.busy ? <span className="gwt-initial__busy" role="status">{row.busy}</span> : null}
          {row.actions.map(action => (
            <button key={action.kind} type="button" className={`wizard-button${action.primary ? " primary" : ""}`} data-setup-action={action.kind} aria-label={`${action.label}: ${row.name}`} onClick={() => actions.row(action.kind, row.id)}>
              {action.label}
            </button>
          ))}
        </span>
      </div>
      {row.error || row.help || row.identity || row.login || row.key ? (
        <div className="gwt-initial__more">
          {row.error ? <p className="gwt-initial__error" role="alert">{row.error}</p> : null}
          {row.help ? <p>{row.help}</p> : null}
          {row.command ? (
            <div className="gwt-initial__command">
              <code>{row.command}</code>
              <button type="button" className="wizard-button" onClick={() => actions.copy(row.command)}>{copyLabel}</button>
            </div>
          ) : null}
          {row.key ? <p>{row.key.note}</p> : null}
          {row.key ? <ApiKey tool={row.id} form={row.key} onSave={actions.saveKey} /> : null}
          {row.identity ? <Identity identity={identity} actions={actions} /> : null}
          {row.login ? <Terminal id={row.login} onMount={actions.mountTerminal} /> : null}
        </div>
      ) : null}
    </li>
  );
}

function GroupTitle({ title, hint }) {
  return <h3 className="gwt-initial__group">{title}{hint ? <span>{hint}</span> : null}</h3>;
}

function Connect({ view, actions, titleRef }) {
  return (
    <>
      <h2 tabIndex={-1} ref={titleRef}>{view.title}</h2>
      {view.lead ? <p className="gwt-initial__lead">{view.lead}</p> : null}
      {view.groups.map(group => (
        <section key={group.title}>
          <GroupTitle title={group.title} hint={group.hint} />
          <ul className="gwt-initial__list">
            {group.rows.map(row => <CheckRow key={row.id} row={row} identity={view.identity} copyLabel={view.copyLabel} actions={actions} />)}
          </ul>
        </section>
      ))}
      <div className="gwt-initial__nav">
        {view.reason ? <p id="gwt-initial-reason" data-setup-reason>{view.reason}</p> : null}
        {view.showAgain ? (
          <button type="button" className="wizard-button" data-setup-check-again disabled={view.checking} onClick={actions.check}>{view.checking ? "Checking…" : view.again}</button>
        ) : null}
        <button type="button" className="wizard-button primary" data-setup-next disabled={!view.canNext} aria-describedby={view.reason ? "gwt-initial-reason" : undefined} onClick={actions.next}>{view.next}</button>
      </div>
    </>
  );
}

function Person({ row, tag, label, onEdit }) {
  return (
    <li className="gwt-initial__row" data-setup-person={tag}>
      <Avatar avatar={row.avatar} />
      <span className="gwt-initial__text"><b>{row.name}</b><span data-empty={row.empty || undefined}>{row.detail}</span></span>
      {onEdit ? <button type="button" className="wizard-button" aria-label={`${label}: ${row.name}`} onClick={onEdit}>{label}</button> : null}
    </li>
  );
}

function Crew({ view, actions, titleRef }) {
  return (
    <>
      <h2 tabIndex={-1} ref={titleRef}>{view.title}</h2>
      <p className="gwt-initial__lead">{view.readOnly ? view.created : view.lead}</p>
      <p className="gwt-initial__notice">{view.notice}</p>
      <GroupTitle title={view.pm} />
      <ul className="gwt-initial__list"><Person row={view.pmRow} tag="pm" label={view.edit} onEdit={view.readOnly ? null : () => actions.edit("pm")} /></ul>
      <p className="gwt-initial__note">{view.pmNote}</p>
      <GroupTitle title={view.agents} hint={view.count} />
      <ul className="gwt-initial__list">
        {view.rows.map((row, index) => <Person key={row.name} row={row} tag="agent" label={view.edit} onEdit={view.readOnly ? null : () => actions.edit(index)} />)}
        {view.readOnly ? null : <li className="gwt-initial__row"><button type="button" className="wizard-button" data-setup-add-agent onClick={actions.add}>{view.add}</button></li>}
      </ul>
      <p className="gwt-initial__note">{view.agentsNote}</p>
      <GroupTitle title={view.environments} hint={view.environmentsHint} />
      <ol className="gwt-initial__list">
        {view.environmentRows.map(row => (
          <li className="gwt-initial__row" key={row.name} data-setup-environment>
            <span className="gwt-initial__order">{row.order}</span>
            <span className="gwt-initial__text"><b>{row.name}</b><span>{row.detail}</span></span>
          </li>
        ))}
      </ol>
      <p className="gwt-initial__note">{view.environmentsNote}</p>
      <div className="gwt-initial__nav">
        <button type="button" className="wizard-button" data-setup-back onClick={actions.back}>{view.back}</button>
        <button type="button" className="wizard-button primary" data-setup-start disabled={!view.canStart} onClick={actions.start}>{view.start}</button>
      </div>
    </>
  );
}

export function InitialSetup({ store, actions }) {
  const view = useStoreSelector(store, selectModel);
  const titleRef = useRef(null);
  const mounted = useRef(false);
  // Moving to the other step moves the reader to its title.
  useEffect(() => {
    if (mounted.current) focusElement(titleRef.current);
    mounted.current = true;
  }, [view.step]);
  return (
    <section className="gwt-initial" data-initial-setup data-setup-step={view.step} aria-labelledby="gwt-initial-brand">
      <header className="gwt-initial__brand"><span aria-hidden="true">g</span><h1 id="gwt-initial-brand">{view.brand}</h1></header>
      <ol className="gwt-initial__steps">
        {view.steps.map((step, index) => (
          <li key={step.label} data-state={step.state} aria-current={step.state === "current" ? "step" : undefined}>
            <span aria-hidden="true">{step.state === "done" ? "✓" : index + 1}</span>{step.label}
          </li>
        ))}
      </ol>
      <div className="gwt-initial__card">
        <p className="gwt-initial__status" role="status">{view.status}</p>
        {view.error ? <p className="gwt-initial__error" role="alert" data-setup-error>{view.error}</p> : null}
        {view.step === 2 && view.crew
          ? <Crew view={view.crew} actions={actions} titleRef={titleRef} />
          : <Connect view={view.connect} actions={actions} titleRef={titleRef} />}
      </div>
      {view.editor ? <AgentEditor view={view.editor} actions={actions} /> : null}
    </section>
  );
}
