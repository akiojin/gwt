import { useEffect, useRef } from "react";
import { AccountChoice } from "../components/AccountChoice.jsx";
import { SettingsSelect } from "../components/SettingsControls.jsx";
import { TaskMark } from "../components/TaskMark.jsx";
import { focusElement } from "../hosts/focus.js";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

// Opening a project for the first time. The host (crates/gwt/web/open-project.js)
// derives everything shown here; this surface only draws it.
const selectModel = state => state;

function Pick({ view, actions, titleRef }) {
  const sources = useSlidingMark('[aria-pressed="true"]');
  const label = { github: view.query, folder: view.path, url: view.url }[view.source];
  const placeholder = { github: view.queryHint, folder: view.pathPlaceholder, url: view.urlPlaceholder }[view.source];
  const submit = view.source === "github" ? (view.busy ? view.searchingLabel : view.search) : view.go;
  return (
    <>
      <h2 tabIndex={-1} ref={titleRef}>{view.title}</h2>
      <p className="gwt-initial__lead">{view.lead}</p>
      <div className="settings-segment gwt-open__sources" role="group" aria-label={view.title} ref={sources}>
        {view.tabs.map(tab => (
          <button key={tab.id} type="button" data-open-source={tab.id} aria-pressed={tab.id === view.source} onClick={() => actions.source(tab.id)}>{tab.label}</button>
        ))}
      </div>
      <form className="gwt-open__form" key={view.source} onSubmit={event => { event.preventDefault(); actions.submit(); }}>
        <label>
          {label}
          <input type="text" data-open-input autoComplete="off" spellCheck={false} placeholder={placeholder} defaultValue={view.value} onInput={event => actions.type(event.currentTarget.value)} />
        </label>
        <button type="submit" className="wizard-button primary" data-open-submit disabled={!view.canGo || view.busy}>{submit}</button>
        {view.source === "folder" ? (
          <button type="button" className="wizard-button" data-open-choose disabled={view.choosing} onClick={actions.choose}>{view.choosing ? view.choosingLabel : view.choose}</button>
        ) : null}
      </form>
      {view.listing ? <p className="gwt-initial__lead" role="status">{view.listingLabel}</p> : null}
      {view.results ? <h3 className="gwt-open__list-title">{view.results.title}</h3> : null}
      {view.results ? (
        <ul className="gwt-initial__list" data-open-results>
          {view.results.rows.length ? view.results.rows.map(result => (
            <li key={result.id}>
              <button type="button" className="gwt-open__result" onClick={() => actions.select(result.id)}><b>{result.name}{result.mark ? <span className="gwt-open__mark">{result.mark}</span> : null}</b><span>{result.detail}</span></button>
            </li>
          )) : <li className="gwt-initial__row">{view.results.none}</li>}
        </ul>
      ) : null}
    </>
  );
}

// What gwt does now, and what comes after it.
function Work({ view, actions, titleRef }) {
  return (
    <>
      <h2 tabIndex={-1} ref={titleRef}>{view.title}</h2>
      <p className="gwt-initial__lead" role="status">{view.lead}</p>
      <ol className="gwt-initial__list gwt-open__steps" data-open-steps>
        {view.steps.map(step => (
          <li className="gwt-initial__row" key={step.label} data-state={step.state} aria-current={step.state === "running" ? "step" : undefined}>
            <TaskMark state={{ done: "done", running: "running", next: "idle" }[step.state]} label={{ done: say`Done`, running: say`Now`, next: say`Next` }[step.state]} />
            <span>{step.label}</span>
          </li>
        ))}
      </ol>
      {view.cancel ? <div className="gwt-initial__nav"><button type="button" className="wizard-button" data-open-cancel onClick={actions.back}>{view.cancel}</button></div> : null}
    </>
  );
}

function Keep({ view, actions, disabled }) {
  return (
    <div className="account-choice gwt-open__keep" data-open-keep={view.value}>
      <div className="account-choice__modes" role="radiogroup" aria-label={view.label}>
        {view.ways.map(way => (
          <label key={way.id} className="account-choice__mode">
            <input type="radio" name="gwt-open-keep" value={way.id} checked={way.id === view.value} disabled={disabled} onChange={() => actions.keep(way.id)} />
            <span><b>{way.title}</b> <span>{way.text}</span></span>
          </label>
        ))}
      </div>
      {view.value === "github" ? (
        <div className="gwt-open__form">
          <label>
            {view.name}
            <input type="text" data-open-github-name autoComplete="off" spellCheck={false} maxLength={100} disabled={disabled}
              defaultValue={view.githubName} onInput={event => actions.nameOnGithub(event.currentTarget.value)} />
          </label>
        </div>
      ) : null}
    </div>
  );
}

// The one question about the files of a new project. Nothing is chosen before
// the person does.
function Trust({ view, actions, disabled }) {
  return (
    <div className="account-choice gwt-open__trust" data-open-trust={view.value}>
      <h3 id="gwt-open-trust">{view.label}</h3>
      <p className="gwt-initial__lead" id="gwt-open-trust-text">{view.text}</p>
      <div className="account-choice__modes" role="radiogroup" aria-labelledby="gwt-open-trust" aria-describedby="gwt-open-trust-text" aria-required="true">
        {view.ways.map(way => (
          <label key={way.id} className="account-choice__mode">
            <input type="radio" name="gwt-open-trust" value={way.id} checked={way.id === view.value} disabled={disabled} onChange={() => actions.trust(way.id)} />
            <span><b>{way.title}</b> <span>{way.text}</span></span>
          </label>
        ))}
      </div>
    </div>
  );
}

function Confirm({ view, actions, titleRef }) {
  return (
    <>
      <h2 tabIndex={-1} ref={titleRef}>{view.title}</h2>
      <p className="gwt-initial__lead">{view.lead}</p>
      {view.note ? <p className="gwt-initial__notice">{view.note}</p> : null}
      {view.warning ? <p className="gwt-initial__notice gwt-initial__error" role="alert" data-open-warning>{view.warning}</p> : null}
      {view.keep ? <Keep view={view.keep} actions={actions} disabled={view.opening} /> : null}
      {view.rows.length ? (
        <ul className="gwt-initial__list gwt-open__rows">
          {view.rows.map(row => (
            <li className="gwt-initial__row" key={row.id} data-open-row={row.id}>
              <span className="gwt-initial__text"><b>{row.label}</b><span data-mono={row.mono || undefined}>{row.value}</span>{row.note ? <span>{row.note}</span> : null}</span>
              {row.action ? <button type="button" className="wizard-button" aria-label={`${row.action}: ${row.label}`} aria-expanded={row.choice ? row.open : undefined} disabled={view.opening || view.choosing} onClick={row.choice ? actions.showAccounts : actions.choose}>{row.action}</button> : null}
              {row.turn ? <input type="checkbox" role="switch" className="settings-checkbox settings-switch" data-open-auto aria-label={row.turn.label}
                checked={row.turn.on} disabled={view.opening} onChange={() => actions.turnAuto(!row.turn.on)} /> : null}
              {row.pick ? <SettingsSelect aria-label={row.label} data-open-base="" value={row.pick.value} disabled={view.opening || row.pick.busy}
                choices={row.pick.names.map(name => [name, name || say`Choose…`])} onChoose={actions.useBase} /> : null}
              {row.open ? <AccountChoice choice={row.choice} disabled={view.opening} onChoose={actions.useAccounts} /> : null}
            </li>
          ))}
        </ul>
      ) : null}
      {view.trust ? <Trust view={view.trust} actions={actions} disabled={view.opening} /> : null}
      {view.facts.length ? (
        <details className="gwt-open__facts" key={view.factsTitle} open={view.factsOpen || undefined}>
          <summary>{view.factsTitle}</summary>
          {view.factsNote ? <p className="gwt-initial__lead">{view.factsNote}</p> : null}
          <dl>{view.facts.map(fact => <div key={fact.label}><dt>{fact.label}</dt><dd>{fact.value}</dd></div>)}</dl>
        </details>
      ) : null}
      <div className="gwt-initial__nav">
        <button type="button" className="wizard-button" data-setup-back disabled={view.opening} onClick={actions.back}>{view.back}</button>
        {view.again ? <button type="button" className="wizard-button" data-open-again onClick={actions.again}>{view.again}</button> : null}
        {view.showStart ? <button type="button" className="wizard-button primary" data-open-start disabled={!view.canStart} onClick={actions.start}>{view.start}</button> : null}
      </div>
    </>
  );
}

export function OpenProject({ store, actions }) {
  const view = useStoreSelector(store, selectModel);
  const titleRef = useRef(null);
  const mounted = useRef(false);
  useEffect(() => {
    if (mounted.current) focusElement(titleRef.current);
    mounted.current = true;
  }, [view.step]);
  return (
    <section className="gwt-initial" data-open-project data-open-step={view.step} aria-labelledby="gwt-open-heading">
      <h1 className="gwt-open__heading" id="gwt-open-heading">{view.heading}</h1>
      <div className="gwt-initial__card">
        <p className="gwt-initial__status" role="status">{view.status}</p>
        {view.error ? (
          <p className="gwt-initial__error gwt-open__error" role="alert" data-open-error>
            {view.error}{view.existingUrl ? <> <a href={view.existingUrl}>{say`Open it`}</a></> : null}
          </p>
        ) : null}
        {view.step === "confirm" ? <Confirm view={view.confirm} actions={actions} titleRef={titleRef} />
          : view.work ? <Work view={view.work} actions={actions} titleRef={titleRef} />
            : <Pick view={view.pick} actions={actions} titleRef={titleRef} />}
      </div>
    </section>
  );
}
