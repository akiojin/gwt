import { AccountChoice } from "../components/AccountChoice.jsx";
import { SettingsSelect } from "../components/SettingsControls.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say, said } from "../../../web/say.js";

const selectModel = state => state;

const TITLE = say`Accounts this project uses`;
const DOCKER = [
  say`Docker service and lifecycle apply only when the scheduler starts an agent in Docker in this project.`,
  say`Launch Agent keeps its own choices. Choose a service to set its lifecycle.`,
  say`Not set keeps what this project saved earlier, or the default service.`,
].join(" ");

function entryName(entry) {
  return entry.name || entry.tool_name;
}

const OWN_SETTING = ["", say`Not set`];
const DOCKER_LIFECYCLES = [
  OWN_SETTING, ["Start", say`Start if needed, then launch`], ["Restart", say`Restart, then launch`], ["Recreate", say`Recreate, then launch`],
];

// Issue #4777: a Docker service belongs to one project, so it is chosen on
// that project's list and not on the shared execution environment. A change
// names only its own value: this screen may show an old value of the other one.
function DockerFields({ entry, name, services, onSaveDocker }) {
  const service = entry.docker_service || "";
  const lifecycle = entry.docker_lifecycle_intent || "";
  const known = !service || services.includes(service);
  const field = (label, value, options, disabled, change) => (
    <label className="settings-field">
      <span>{label}</span>
      <select className="settings-select" aria-label={say`${label} for ${name}`} value={value} disabled={disabled}
        onChange={event => change(event.target.value || null)}>
        {options.map(([id, text]) => <option key={id} value={id}>{text}</option>)}
      </select>
    </label>
  );
  return (
    <div className="project-environments__docker">
      {field(say`Docker service`, service, [
        OWN_SETTING,
        ...(known ? [] : [[service, say`${service} (not in this project's Docker setup)`]]),
        ...services.map(id => [id, id]),
      ], false, next => onSaveDocker(entry.environment_id, { docker_service: next }))}
      {field(say`Docker lifecycle`, lifecycle, DOCKER_LIFECYCLES, !service, next => onSaveDocker(entry.environment_id, {
        docker_lifecycle_intent: next,
      }))}
    </div>
  );
}

// settings-and-profiles FR-034: the accounts of one project, inside its
// settings.
export function ProjectExecutionEnvironments({ store, onChoose = () => {}, onRunOn = () => {}, onSaveDocker = () => {}, onManage = () => {} }) {
  const { loaded = false, choice = null, place = null, docker = null, later = false, error = null } = useStoreSelector(store, selectModel) || {};
  const manage = <button key="manage" type="button" className="account-choice__link" data-action="environment-manage" onClick={onManage}>{say`Tools and accounts`}</button>;
  return (
    <section className="project-environments" aria-label={TITLE} data-project-accounts>
      <h3 className="settings-card-title">{TITLE}{choice?.rows.length ? <span className="account-choice__summary">{choice.summary}</span> : null}</h3>
      {!choice ? <p className="settings-help">{loaded ? say`Open a project to choose its accounts.` : say`Loading accounts…`}</p>
        : !choice.rows.length ? <p className="settings-help">{say`There are no accounts yet. The Project Manager and the tasks need one. Add it in ${manage}.`}</p>
          : (
            <>
              <AccountChoice choice={choice} onChoose={onChoose} />
              {later ? <p className="settings-help" data-later>{say`This project was set up earlier so that accounts you add later are used here too. That ends with your next change here.`}</p> : null}
              <p className="settings-help">
                {choice.rows.some(row => row.last) ? `${say`At least one stays checked.`} ` : ""}
                {choice.same ? "" : `${say`A change applies to the next task that starts.`} `}
                {say`The order of use is this computer's. Add others in ${manage}.`}
              </p>
            </>
          )}
      {place ? (
        <>
          <h3 className="settings-card-title">{say`Where tasks run`}</h3>
          <div className="settings-card">
            <div className="settings-row">
              <div className="settings-row-text"><span className="settings-row-title">{say`Runs on`}</span><span className="settings-help" data-runs-on-note="">{place.text}</span></div>
              <SettingsSelect aria-label={say`Runs on`} value={place.docker ? place.value : "Host"} disabled={!place.docker}
                choices={[...(place.docker && !place.value ? [["", say`Choose…`]] : []), ["Host", say`This computer`], ["Docker", "Docker"]]} onChoose={onRunOn} />
            </div>
          </div>
        </>
      ) : null}
      {docker ? (
        <>
          <h3 className="settings-card-title">Docker</h3>
          <ul className="settings-card project-environments__choices" aria-label="Docker">
            {docker.entries.map(entry => (
              <li key={entry.environment_id} className="project-environments__choice" data-environment-id={entry.environment_id}>
                <div className="settings-row"><div className="settings-row-text"><span className="settings-row-title project-environments__name">{entryName(entry)}</span></div></div>
                <DockerFields entry={entry} name={entryName(entry)} services={docker.services} onSaveDocker={onSaveDocker} />
              </li>
            ))}
          </ul>
          <p className="settings-help" data-docker-help="">{DOCKER}</p>
        </>
      ) : null}
      {error ? <p className="settings-status" data-kind="error" role="alert">{said(error)}</p> : null}
    </section>
  );
}
