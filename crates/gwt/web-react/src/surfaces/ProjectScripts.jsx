import { useStoreSelector } from "../store/useStoreSelector.js";
import { say, said } from "../../../web/say.js";

// The person's own scripts that gwt starts (skill-system-and-hooks FR-216), in
// the settings of the project. The host is crates/gwt/web/project-hooks.js.
const selectView = view => view;
const TIMINGS = [["session_start", say`When a session starts`], ["pre_tool", say`Before a tool is used`], ["post_tool", say`After a tool was used`], ["stop", say`When an agent has answered`]];
const PROBLEMS = { missing: say`The file is not there.`, not_a_file: say`This is not a file.`, not_executable: say`The file is not executable.` };
const timingLabel = timing => TIMINGS.find(([value]) => value === timing)?.[1] || timing;

function AddScript({ view, actions }) {
  return (
    <form className="gwt-scripts__add" onSubmit={event => { event.preventDefault(); actions.register(); }}>
      <label className="settings-field"><span>{say`When##script`}</span>
        <select className="settings-select" data-role="user-hook-timing" aria-label={say`When##script`} value={view.timing} onChange={event => actions.type({ timing: event.currentTarget.value })}>
          {TIMINGS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select>
      </label>
      <label className="settings-field"><span>{say`Script`}</span>
        <input type="text" className="settings-input" data-role="user-hook-script" aria-label={say`Script`} placeholder=".gwt/hooks/notify.sh" autoComplete="off" autoCapitalize="off" spellCheck={false} value={view.script} onInput={event => actions.type({ script: event.currentTarget.value })} />
      </label>
      <button type="submit" className="wizard-button" data-action="register-user-hook" disabled={!view.script.trim() || Boolean(view.pending)}>{say`Add script`}</button>
      {view.changeError ? <p className="settings-status" data-role="user-hook-change-error" role="alert">{said(view.changeError)}</p> : null}
    </form>
  );
}

export function ProjectScripts({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  return (
    <section className="gwt-scripts" aria-labelledby="project-scripts-title">
      <h3 className="settings-card-title" id="project-scripts-title">{say`Your scripts`}</h3>
      <div className="settings-card">
        <p className="settings-help">{say`gwt starts these in this project and does not wait for them. They are saved on this computer, not in the repository.`}</p>
        {view.error ? <p className="settings-status" role="alert">{said(view.error)}</p> : null}
        {!view.scripts && !view.error ? <p className="settings-help" role="status">{say`Loading…`}</p> : null}
        {view.scripts && !view.scripts.length && !view.error ? <p className="settings-help">{say`None yet.`}</p> : null}
        {view.scripts?.length ? (
          <ul>{view.scripts.map(({ timing, script, state, on = true }) => (
            <li key={`${timing} ${script}`} data-role="user-hook" data-state={state}>
              <span><b>{script.split(/[\\/]/).pop()}</b><span>{timingLabel(timing)}</span><code>{script}</code>
                {PROBLEMS[state] ? <span className="settings-status" data-state="error">{say`${PROBLEMS[state]} gwt does not start it.`}</span> : null}</span>
              <input type="checkbox" className="settings-checkbox settings-switch" data-action="switch-user-hook" checked={on} disabled={Boolean(view.pending)} aria-label={say`Start ${script}: ${timingLabel(timing)}`} onChange={() => actions.turn(timing, script, !on)} />
              <button type="button" className="wizard-button" data-action="remove-user-hook" disabled={Boolean(view.pending)} aria-label={say`Remove ${script}: ${timingLabel(timing)}`} onClick={() => actions.unregister(timing, script)}>{say`Remove`}</button>
            </li>
          ))}</ul>
        ) : null}
        <AddScript view={view} actions={actions} />
      </div>
    </section>
  );
}
