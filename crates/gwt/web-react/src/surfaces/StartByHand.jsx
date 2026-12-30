import { useStoreSelector } from "../store/useStoreSelector.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { rowName } from "./plain-text.js";
import { Sheet } from "./Sheet.jsx";
import { say, said } from "../../../web/say.js";

// Every start a person makes, on one sheet (launch-wizard FR-192). What can be
// chosen, and why it cannot start yet, comes from `start-by-hand.js`.
const selectView = view => view;
const TARGETS = [["task", say`Task`], ["one_off", say`One-off task`], ["terminal", say`Terminal only`]];

const Field = ({ label, note, children }) => (
  <label className="start-field"><span>{label}</span>{children}{note ? <small>{note}</small> : null}</label>
);

// The search takes seconds, and by then the pointer is on its way to Start. The
// answer has its place from the beginning, so nothing below it moves.
function Similar({ advisory, disabled, onOpen }) {
  if (!advisory.results.length) {
    return <div className="start-similar"><p className="start-similar__note" role="status">{advisory.loading ? say`Looking for similar work…`
      : advisory.searched ? say`No similar work was found.` : say`Similar work that is already there shows up here.`}</p></div>;
  }
  return (
    <section className="start-similar" aria-label={say`Similar work`}>
      <p>{say`Similar work is already there. Open it, or go on to start anew.`}</p>
      <ul tabIndex={0}>{advisory.results.map((result, index) => (
        <li key={index}>
          <span><b>{rowName(result.title)}</b><small>{[result.kind, result.subtitle].filter(Boolean).join(" · ")}</small></span>
          {result.opens ? <button type="button" className="wizard-button is-compact" disabled={disabled} aria-label={say`Open ${rowName(result.title)}`} onClick={() => onOpen(index)}>{say`Open`}</button> : null}
        </li>))}</ul>
    </section>
  );
}

function Form({ view, actions }) {
  const { form, choices } = view, agent = form.target !== "terminal";
  return (
    <fieldset className="start-form" disabled={view.starting}>
      <p className="start-note">{say`gwt normally starts tasks in order. Start one here only when it cannot wait.`}</p>
      <div className="start-field"><span id="start-what">{say`What to start`}</span>
        <div className="settings-segment" role="group" aria-labelledby="start-what">{TARGETS.map(([id, label]) => (
          <button key={id} type="button" data-start-target={id} aria-pressed={form.target === id} onClick={() => actions.choose(id)}>{label}</button>))}</div>
        {agent ? null : <small>{say`Opens a plain terminal without AI.`}</small>}
      </div>
      {form.target === "task" ? (
        <Field label={say`Task`}>
          <select className="settings-select" data-start-field="task" aria-label={say`Task`} value={form.issue ?? ""} disabled={!view.tasks.length} onChange={event => actions.setIssue(Number(event.target.value))}>
            {view.tasks.length ? view.tasks.map(task => <option key={task.number} value={task.number}>{`#${task.number} ${task.title}`.trim()}</option>)
              : <option value="">{say`No task is waiting to start`}</option>}
          </select>
        </Field>
      ) : null}
      {form.target === "one_off" ? <>
        <Field label={say`What to do`}>
          <textarea data-start-field="request" aria-label={say`What to do`} rows={3} value={form.request} placeholder={say`e.g. Check the updates of what this project depends on`}
            onChange={event => actions.setRequest(event.target.value)} />
        </Field>
        <Similar advisory={view.advisory} disabled={view.starting} onOpen={actions.openSimilar} />
      </> : null}
      {agent ? (
        <Field label={say`Tool`} note={view.toolNote}>
          <select className="settings-select" data-start-field="tool" aria-label={say`Tool`} value={form.tool} onChange={event => actions.setTool(event.target.value)}>
            <option value="">{say`gwt picks`}</option>
            {choices.tools.filter(tool => tool.tool).map(tool => (
              <option key={tool.tool} value={tool.tool} disabled={Boolean(tool.unavailable)}>{!tool.unavailable ? tool.name : tool.unavailable.startsWith(tool.name) ? said(tool.unavailable) : `${tool.name} · ${said(tool.unavailable)}`}</option>))}
          </select>
        </Field>
      ) : null}
      {view.reasons.length ? <ul className="start-reasons" aria-label={say`Why no tool can start this work`}>{view.reasons.map(reason => <li key={reason}>{reason}</li>)}</ul> : null}
      <Field label={say`Branch`}>
        <select className="settings-select" data-start-field="branch" aria-label={say`Branch`} value={form.branch} onChange={event => actions.setBranch(event.target.value)}>
          <option value="">{say`Make a new one`}</option>
          {choices.local.length ? <optgroup label={say`On this computer`}>{choices.local.map(name => <option key={name} value={name}>{name}</option>)}</optgroup> : null}
          {choices.remote.length ? <optgroup label={say`On GitHub`}>{choices.remote.map(name => <option key={name} value={name}>{name}</option>)}</optgroup> : null}
        </select>
      </Field>
      {/* What the read says comes and goes by itself, so its line stays. */}
      <p className={`start-read${choices.error ? " start-problem" : ""}`} role={choices.error ? "alert" : "status"}>{choices.loading ? say`Reading the branches…`
        : choices.error ? <>{choices.error} <button type="button" className="task-link" onClick={actions.reload}>{say`Try again`}</button></> : null}</p>
      {agent ? (
        <Field label={say`Where it runs`} note={view.placeNote}>
          <select className="settings-select" data-start-field="place" aria-label={say`Where it runs`} value={form.docker ? "docker" : "host"} onChange={event => actions.setDocker(event.target.value === "docker")}>
            <option value="host">{say`This computer`}</option>
            <option value="docker" disabled={!choices.docker}>{choices.docker || choices.loading ? "Docker" : say`Docker (not set up in this project)`}</option>
          </select>
        </Field>
      ) : null}
    </fieldset>
  );
}

const Holder = ({ holder }) => (
  <div className="start-form">
    <p><b>{say`An agent already works on this.`}</b></p>
    <p>{holder.holder_summary || say`Stop it and start again, or go on with the one that is there.`}</p>
    {[!holder.stop_available && holder.stop_unavailable_reason, !holder.move_available && holder.move_unavailable_reason].filter(Boolean)
      .map(reason => <small key={reason}>{said(reason)}</small>)}
  </div>
);

export function StartByHand({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  const dialog = useFocusTrap(Boolean(view), null, { focusDialog: true });
  const holder = view?.holder;
  return (
    <div className={`modal-backdrop start-by-hand${view ? " open" : ""}`} aria-hidden={view ? undefined : "true"}
      onClick={event => { if (event.target === event.currentTarget && !view?.starting && !view?.form.request.trim()) actions.cancel(); }}>
      {view ? <div className="modal-shell is-sheet" role="dialog" aria-modal="true" aria-labelledby="start-by-hand-title" aria-busy={view.starting} tabIndex={-1} ref={dialog}>
        <Sheet title={say`Start by hand`} titleId="start-by-hand-title" bodyId="start-by-hand-body" onClose={actions.cancel} closing={view.starting} actions={<>
          {view.message || view.error || view.hold && !holder ? <p className={`start-foot${view.error ? " start-problem" : ""}`} role={view.error ? "alert" : "status"}>{view.message || view.error || view.hold}</p> : null}
          <button type="button" className="wizard-button" data-start-action="cancel" disabled={view.locked} onClick={actions.cancel}>{say`Cancel`}</button>
          {holder ? <>
            <button type="button" className="wizard-button destructive" data-start-action="replace" disabled={Boolean(view.asked) || holder.stop_available !== true}
              onClick={() => actions.answerHolder("stop_and_start_successor")}>{view.asked === "stop_and_start_successor" ? say`Stopping…` : say`Stop it and start again`}</button>
            <button type="button" className="wizard-button primary" data-start-action="show" disabled={Boolean(view.asked) || holder.move_available !== true}
              onClick={() => actions.answerHolder("move_existing_pane")}>{view.asked === "move_existing_pane" ? say`Opening…` : say`Go on with it`}</button>
          </> : <button type="button" className="wizard-button primary" data-start-action="start" disabled={view.starting || Boolean(view.hold)} onClick={actions.start}>{view.starting ? say`Starting…` : say`Start`}</button>}
        </>}>
          {holder ? <Holder holder={holder} /> : <Form view={view} actions={actions} />}
        </Sheet>
      </div> : null}
    </div>
  );
}
