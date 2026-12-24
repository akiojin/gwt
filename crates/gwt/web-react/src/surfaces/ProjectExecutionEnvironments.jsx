import { useId, useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectModel = state => state;

// Issue #7732 (SPEC #7007 items 194 and 233): the Project Manager's own list
// on this machine. Its order is the order the environments are tried in.
const PM = Object.freeze({
  legend: "Project Manager execution environments",
  help: "The execution environments kept for the Project Manager on this machine. The order is the priority. "
    + "This list is separate from each project's list.",
  // The list is kept and guarded here; starting the Project Manager from it is not built yet.
  note: "The Project Manager's sessions do not follow this list yet. They start with the agent assigned in the agent ledger.",
  listLabel: "Project Manager execution environments, in priority order",
  unavailable: "No execution environment is registered on this machine yet.",
  unsaved: "This list was made from the accounts registered on this machine. It is saved the first time you change it.",
  removeLastReason: "Keep at least one. The Project Manager cannot start a session without an execution environment.",
});

// SPEC settings-and-profiles FR-034: a project only chooses which of this
// machine's execution environments it uses; it has no order of its own.
const PROJECT = Object.freeze({
  title: "Available execution environments",
  lead: "Choose the ones this project may use. They are tried in this computer's order.",
  unavailable: "Open a project to choose its execution environments.",
  unsaved: "Nothing is chosen for this project yet. The ones switched on are what its agents start with today.",
  ownOrder: names => `This project still tries them in its own saved order: ${names.join(", ")}. The next change here puts them in this computer's order.`,
  last: "At least one stays on. A project with none cannot start a session.",
  notInstalled: tool => `${tool} is not installed on this computer.`,
  manage: "Manage execution environments",
  later: "Also use the ones added to this computer later",
  laterOn: "What you add or sign in to later is used here too.",
  laterOff: "What you add or sign in to later stays off here until you turn it on.",
  ownList: "This project keeps its own choice. An environment added to this computer later stays off here.",
  same: "Same as this computer",
  sameAsk: "Use every execution environment and sign-in of this computer in this project, also ones added later?",
  sameYes: "Use them all",
  signIns: "Sign-ins this project uses, tried in this order",
  lastSignIn: "At least one sign-in stays on. To use none, turn the whole environment off.",
  leaveSignIn: name => `Stop using ${name} in this project? Work that is running now goes on. The sign-in stays on this computer.`,
  leave: "Stop using it",
  cancel: "Cancel",
  dockerHelp: "Docker service and lifecycle apply only when Issues starts an agent in Docker in this project. "
    + "Launch Agent keeps its own choices. Choose a service to set its lifecycle. "
    + "Not set keeps what this project saved earlier, or the default service.",
});

function entryName(entry) {
  return entry.name || `${entry.tool_name} (not registered as an execution environment)`;
}

// Environments the Project Manager's list does not hold yet.
function addableEnvironments(view) {
  const listed = new Set((view?.pm?.entries || []).map(entry => entry.environment_id));
  return (view?.environments || []).filter(environment => !listed.has(environment.id))
    .map(({ id, name }) => ({ id, name }));
}

// What an environment connects to: the sign-ins of its tool in the order they
// are tried, or the plan another tool uses.
function connection(view, environment) {
  const accounts = view.accounts || [];
  const account = accounts.find(item => item.id === environment.account_id);
  if (environment.kind === "set") {
    const names = accounts.filter(item => item.tool === account?.tool).map(item => item.name);
    if (names.length > 1) {
      const order = `Sign-ins, tried in this order: ${names.join(", ")}`;
      return environment.name === environment.via_tool_name ? order : `${environment.via_tool_name} · ${order}`;
    }
    return environment.via_tool_name;
  }
  const service = account?.service_name || environment.account_name;
  return service ? `${service} plan, set up in ${environment.via_tool_name}` : environment.via_tool_name;
}

// The sign-ins of an environment that has several, each on or off for the
// project (runtime-environment-model FR-020).
function projectSignIns(view, environment) {
  if (environment.kind !== "set" || !view.project) return [];
  const off = view.project.sign_ins_off || [];
  const accounts = view.accounts || [];
  const tool = accounts.find(account => account.id === environment.account_id)?.tool;
  const signIns = accounts.filter(account => account.tool === tool).map(({ id, name }) => ({ id, name, on: !off.includes(id) }));
  const used = signIns.filter(signIn => signIn.on).length;
  return signIns.length > 1 ? signIns.map(signIn => ({ ...signIn, last: signIn.on && used === 1 })) : [];
}

// Every environment of this machine in its order, then what only this project
// still launches. `turned` is the whole choice a press of the switch saves.
function projectEnvironmentChoices(view) {
  const entries = view?.project?.entries || [];
  const machine = (view?.pm?.entries || []).map(entry => entry.environment_id);
  const place = id => (machine.includes(id) ? machine.indexOf(id) : machine.length);
  const known = [...(view?.environments || [])].sort((left, right) => place(left.id) - place(right.id));
  const rows = [
    ...known.map(environment => ({
      id: environment.id, name: environment.name, tool: environment.via_tool, toolName: environment.via_tool_name,
      detail: connection(view, environment), installed: environment.tool_installed !== false,
      entry: entries.find(entry => entry.environment_id === environment.id) || null,
      signIns: projectSignIns(view, environment),
    })),
    ...entries.filter(entry => !known.some(environment => environment.id === entry.environment_id)).map(entry => ({
      id: entry.environment_id, name: entryName(entry), tool: entry.tool, toolName: entry.tool_name,
      detail: entry.tool_name, installed: true, entry, signIns: [],
    })),
  ];
  const on = rows.filter(row => row.entry);
  return {
    rows: rows.map(row => ({
      ...row, on: Boolean(row.entry), last: Boolean(row.entry) && on.length === 1,
      turned: rows.filter(candidate => (candidate === row ? !row.entry : candidate.entry)).map(candidate => candidate.id),
    })),
    ownOrder: on.some((row, index) => entries[index].environment_id !== row.id) ? entries.map(entryName) : null,
  };
}

const OWN_SETTING = ["", "Not set"];
const DOCKER_LIFECYCLES = [
  OWN_SETTING, ["Start", "Start if needed, then launch"], ["Restart", "Restart, then launch"], ["Recreate", "Recreate, then launch"],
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
      <select className="settings-select" aria-label={`${label} for ${name}`} value={value} disabled={disabled}
        onChange={event => change(event.target.value || null)}>
        {options.map(([id, text]) => <option key={id} value={id}>{text}</option>)}
      </select>
    </label>
  );
  return (
    <div className="project-environments__docker">
      {field("Docker service", service, [
        OWN_SETTING,
        ...(known ? [] : [[service, `${service} (not in this project's Docker setup)`]]),
        ...services.map(id => [id, id]),
      ], false, next => onSaveDocker(entry.environment_id, { docker_service: next }))}
      {field("Docker lifecycle", lifecycle, DOCKER_LIFECYCLES, !service, next => onSaveDocker(entry.environment_id, {
        docker_lifecycle_intent: next,
      }))}
    </div>
  );
}

// A step that is asked about before it is taken, in the place it was pressed.
function Ask({ question, yes, onYes, onCancel }) {
  return (
    <div className="project-environments__ask" role="alertdialog" aria-label={question}>
      <p className="settings-help">{question}</p>
      <button type="button" className="wizard-button" autoFocus onClick={onYes}>{yes}</button>
      <button type="button" className="wizard-button" onClick={onCancel}>{PROJECT.cancel}</button>
    </div>
  );
}

function SignIns({ signIns, onSignIn }) {
  const id = useId();
  // Leaving one out is asked about first; using it again is not.
  const [leaving, setLeaving] = useState(null);
  const asked = signIns.find(signIn => signIn.id === leaving && signIn.on);
  const choose = (accountId, on) => {
    setLeaving(null);
    onSignIn(accountId, on);
  };
  return (
    <div className="project-environments__sign-ins" role="group" aria-label={PROJECT.signIns}>
      <p className="settings-help">{PROJECT.signIns}</p>
      <ul>
        {signIns.map(signIn => (
          <li key={signIn.id} className="settings-row" data-sign-in={signIn.id}>
            <div className="settings-row-text">
              <label className="settings-row-title" htmlFor={`${id}-${signIn.id}`}>{signIn.name}</label>
              {signIn.last ? <p className="settings-help" id={`${id}-${signIn.id}-reason`}>{PROJECT.lastSignIn}</p> : null}
              {asked === signIn ? (
                <Ask question={PROJECT.leaveSignIn(signIn.name)} yes={PROJECT.leave}
                  onYes={() => choose(signIn.id, false)} onCancel={() => setLeaving(null)} />
              ) : null}
            </div>
            <div className="settings-row-control">
              <input id={`${id}-${signIn.id}`} type="checkbox" role="switch" className="settings-checkbox settings-switch"
                checked={signIn.on} disabled={signIn.last} aria-describedby={signIn.last ? `${id}-${signIn.id}-reason` : undefined}
                onChange={() => (signIn.on ? setLeaving(signIn.id) : choose(signIn.id, true))} />
            </div>
          </li>
        ))}
      </ul>
    </div>
  );
}

function ProjectRow({ row, onSave, onSignIn, docker }) {
  const id = useId();
  const reason = row.last ? PROJECT.last : "";
  const signIns = row.entry ? row.signIns : [];
  // The switches below say more than the line that names the sign-ins.
  const detail = signIns.length ? row.toolName : row.detail;
  return (
    <li className="project-environments__choice" data-environment-id={row.id}>
      <div className="settings-row">
        <div className="settings-row-text">
          <label className="settings-row-title project-environments__name" htmlFor={id}>{row.name}</label>
          {detail === row.name ? null : <p className="settings-help">{detail}</p>}
          {row.installed ? null : <p className="settings-help settings-row-attention">{PROJECT.notInstalled(row.toolName)}</p>}
          {reason ? <p className="settings-help" id={`${id}-reason`}>{reason}</p> : null}
        </div>
        <div className="settings-row-control">
          <input id={id} type="checkbox" role="switch" className="settings-checkbox settings-switch" checked={row.on}
            disabled={row.last} aria-describedby={reason ? `${id}-reason` : undefined} onChange={() => onSave(row.turned)} />
        </div>
      </div>
      {signIns.length ? <SignIns signIns={signIns} onSignIn={onSignIn} /> : null}
      {docker && row.entry ? <DockerFields entry={row.entry} name={row.name} {...docker} /> : null}
    </li>
  );
}

function ProjectChoices({ view, error, onSave, onSaveDocker, onSignIn, onLater, onSameAsComputer, onManage }) {
  const laterId = useId();
  const [asking, setAsking] = useState(false);
  const entries = view?.project?.entries || [];
  const services = view?.project?.docker_services || [];
  const docker = services.length > 0 || entries.some(entry => entry.docker_service) ? { services, onSaveDocker } : null;
  const { rows, ownOrder } = projectEnvironmentChoices(view);
  const { follows = false, takes_later: later = false } = view?.project || {};
  const changed = !follows || !later || rows.some(row => !row.on) || (view.project.sign_ins_off || []).length > 0;
  return (
    <section className="project-environments" aria-label={PROJECT.title} data-environment-list="project">
      <h3 className="settings-card-title">{PROJECT.title}</h3>
      <p className="settings-help">{entries.length ? PROJECT.lead : view ? PROJECT.unavailable : "Loading execution environments…"}</p>
      {entries.length ? (
        <>
          <ul className="settings-card project-environments__choices" aria-label={PROJECT.title}>
            {rows.map(row => <ProjectRow key={row.id} row={row} onSave={onSave} onSignIn={onSignIn} docker={docker} />)}
          </ul>
          {follows || later ? (
            <div className="settings-row" data-later="">
              <div className="settings-row-text">
                <label className="settings-row-title" htmlFor={laterId}>{PROJECT.later}</label>
                <p className="settings-help" id={`${laterId}-help`}>{later ? PROJECT.laterOn : PROJECT.laterOff}</p>
              </div>
              <div className="settings-row-control">
                <input id={laterId} type="checkbox" role="switch" className="settings-checkbox settings-switch" checked={later}
                  aria-describedby={`${laterId}-help`} onChange={() => onLater(!later)} />
              </div>
            </div>
          ) : null}
          {view.project.saved ? follows || later ? null : <p className="settings-help">{PROJECT.ownList}</p>
            : <p className="settings-help">{PROJECT.unsaved}</p>}
          {view.project.saved && ownOrder ? <p className="settings-help" data-own-order="">{PROJECT.ownOrder(ownOrder)}</p> : null}
          {docker ? <p className="settings-help" data-docker-help="">{PROJECT.dockerHelp}</p> : null}
          {asking ? (
            <Ask question={PROJECT.sameAsk} yes={PROJECT.sameYes} onCancel={() => setAsking(false)}
              onYes={() => { setAsking(false); onSameAsComputer(); }} />
          ) : null}
          <div className="project-agents__actions">
            {changed && !asking ? <button type="button" className="wizard-button" onClick={() => setAsking(true)}>{PROJECT.same}</button> : null}
            {onManage ? (
              <button type="button" className="wizard-button" data-action="environment-manage" onClick={onManage}>{PROJECT.manage}</button>
            ) : null}
          </div>
        </>
      ) : null}
      {error ? <p className="settings-status" data-kind="error" role="alert">{error}</p> : null}
    </section>
  );
}

function Row({ entry, index, ids, onSave }) {
  const last = index === ids.length - 1;
  const only = ids.length === 1;
  const move = offset => () => {
    const next = [...ids];
    [next[index], next[index + offset]] = [next[index + offset], next[index]];
    onSave(next);
  };
  const name = entryName(entry);
  const reasonId = `pm-environment-reason-${index}`;
  return (
    <li className="project-environments__item" data-environment-id={entry.environment_id}>
      <div className="project-environments__text">
        <span className="project-environments__name">{`${index + 1}. ${name}`}</span>
        <span className="settings-help">{`Via ${entry.tool_name}`}</span>
      </div>
      <div className="project-environments__actions">
        <button type="button" className="wizard-button" aria-label={`Move up ${name}`} disabled={index === 0}
          title={index === 0 ? "Already first" : undefined} onClick={move(-1)}>Move up</button>
        <button type="button" className="wizard-button" aria-label={`Move down ${name}`} disabled={last}
          title={last ? "Already last" : undefined} onClick={move(1)}>Move down</button>
        <button type="button" className="wizard-button" aria-label={`Remove ${name}`} disabled={only}
          aria-describedby={only ? reasonId : undefined}
          onClick={() => onSave(ids.filter(id => id !== entry.environment_id))}>Remove</button>
      </div>
      {only ? <p className="settings-help project-environments__reason" id={reasonId}>{PM.removeLastReason}</p> : null}
    </li>
  );
}

function Add({ view, ids, onSave }) {
  const addable = addableEnvironments(view);
  const first = addable[0] || null;
  const [picked, setPicked] = useState(null);
  // A pick that left the list falls back to the first choice.
  const chosen = addable.some(candidate => candidate.id === picked) ? picked : first?.id;
  return (
    <>
      <form
        className="project-environments__add"
        onSubmit={event => {
          event.preventDefault();
          if (chosen) onSave([...ids, chosen]);
        }}
      >
        <label className="settings-field">
          <span>Add an execution environment</span>
          <select className="settings-select" value={chosen || ""} disabled={!first} onChange={event => setPicked(event.target.value)}>
            {addable.map(candidate => <option key={candidate.id} value={candidate.id}>{candidate.name}</option>)}
          </select>
        </label>
        <button type="submit" className="wizard-button" disabled={!first}>Add to the end</button>
      </form>
      {first ? null : <p className="settings-help project-environments__reason">Every execution environment is already on the list.</p>}
    </>
  );
}

export function ProjectExecutionEnvironments({ store, onSave = () => {}, onSaveDocker = () => {}, onSignIn = () => {}, onLater = () => {}, onSameAsComputer = () => {}, onManage = () => {} }) {
  const { view = null, error = null } = useStoreSelector(store, selectModel) || {};
  return <ProjectChoices view={view} error={error} onSave={onSave} onSaveDocker={onSaveDocker} onSignIn={onSignIn} onLater={onLater} onSameAsComputer={onSameAsComputer} onManage={onManage} />;
}

// Issue #7648 AC-6: the same choice on the Execution environments screen,
// drawn from that screen's own view. It has no "Manage" link: it is already there.
export function ProjectPriorityList({ view, onSave = () => {}, onSaveDocker = () => {}, onSignIn = () => {}, onLater = () => {}, onSameAsComputer = () => {} }) {
  return <ProjectChoices view={view} error={null} onSave={onSave} onSaveDocker={onSaveDocker} onSignIn={onSignIn} onLater={onLater} onSameAsComputer={onSameAsComputer} onManage={null} />;
}

export function PmExecutionEnvironments({ store, onSave = () => {}, onManage = () => {} }) {
  const { view = null, error = null } = useStoreSelector(store, selectModel) || {};
  const entries = view?.pm?.entries || [];
  const ids = entries.map(entry => entry.environment_id);
  return (
    <fieldset className="settings-section project-environments" data-environment-list="pm">
      <legend>{PM.legend}</legend>
      <p className="settings-help">{PM.help}</p>
      <p className="settings-help">{PM.note}</p>
      {entries.length === 0 ? (
        <p className="settings-help">{view ? PM.unavailable : "Loading execution environments…"}</p>
      ) : (
        <>
          <ol className="project-environments__list" aria-label={PM.listLabel}>
            {entries.map((entry, index) => <Row key={entry.environment_id} entry={entry} index={index} ids={ids} onSave={onSave} />)}
          </ol>
          {view.pm.saved ? null : <p className="settings-help">{PM.unsaved}</p>}
          <Add view={view} ids={ids} onSave={onSave} />
          <button type="button" className="wizard-button" data-action="environment-manage" onClick={onManage}>
            Manage execution environments
          </button>
          {error ? <p className="settings-status" data-kind="error" role="alert">{error}</p> : null}
        </>
      )}
    </fieldset>
  );
}
