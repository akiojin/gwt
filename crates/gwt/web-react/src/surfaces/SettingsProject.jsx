import { useMemo } from "react";
import { SettingsButton, SettingsCopy, SettingsLink, SettingsSwitch } from "../components/SettingsControls.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { explainedProps } from "../components/explained.js";
import { DrawnBy, MountPoint } from "../hosts/MountPoint.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { projectCapacityNote } from "./settings-texts.js";

const selectState = state => state;
const NOTHING = {};
const PROJECT = { key: "settings-project-autonomy",
  text: "Stop or start this project. Stopping halts new Issue assignments and the Project Manager patrol together; agents already working finish first." };

// Where this project is. New projects have their own setting, for every project.
const Place = ({ project, actions }) => <div data-settings-place="">
  <h3 className="settings-card-title">Place</h3>
  <div className="settings-card">
    <SettingsRow title="Folder of this project" details={<>
      <code className="settings-value">{project.root}</code>
      <Help>Where new projects go is chosen in <SettingsLink section="general" actions={actions}>gwt settings</SettingsLink>.</Help>
    </>}>
      <SettingsCopy text={project.root} onCopy={actions.copyText} aria-label="Copy the folder of this project" />
    </SettingsRow>
  </div>
</div>;

// Issue #7728: monitoring has no switch of its own. It follows the one project
// stop and start, shared with the Hub project list.
function HowWorkRuns({ project, state, pmPaused, reportsNote, actions, mounts }) {
  const { status } = state;
  const autonomy = useMemo(() => ({ status, pmPaused }), [status, pmPaused]);
  return <div data-settings-issues-controls="">
    {project.root ? null : <Help>Open a project first.</Help>}
    <h3 className="settings-card-title">How work runs</h3>
    <fieldset className="settings-card settings-project-work" aria-label="How work runs" disabled={!status}>
      {mounts.autonomy ? <SettingsRow title="Project" help="Stopping starts nothing new. Agents already working finish first." stacked data-settings-launch-action="project-autonomy">
        <DrawnBy className="react-island" start={mounts.autonomy} value={autonomy} {...explainedProps(PROJECT)} />
      </SettingsRow> : null}
      <SettingsRow title="Autonomous" help="Eligible issues start without waiting for your approval." data-settings-launch-action="monitor-autonomous">
        {/* It shows what the server confirmed, not what was pressed. */}
        <SettingsSwitch data-action="monitor-autonomous" aria-label="Autonomous" disabled={!status} checked={status?.autonomous_mode === true} onSwitch={actions.setAutonomous}
          {...explainedProps({ key: "settings-monitor-autonomous",
            text: `Allow eligible issues to run without waiting for human approval. ${reportsNote} Sending needs a GitHub token in GH_TOKEN or GITHUB_TOKEN; GitHub CLI sign-in alone keeps the reports unsent. This is separate from Auto capacity.` })} />
      </SettingsRow>
      <SettingsRow title="At the same time" help={projectCapacityNote(status)} data-project-capacity="">
        <SettingsButton data-action="open-work-settings" onClick={actions.openWork}>Change the limit</SettingsButton>
      </SettingsRow>
      <SettingsRow title="Folders of finished tasks" help="Whether gwt cleans them up for this project. Until you choose, it does what gwt settings say.">
        <SettingsButton data-action="open-branches" onClick={actions.openBranches}>Choose in Branches</SettingsButton>
      </SettingsRow>
    </fieldset>
  </div>;
}

// The variables that agents of this project start with.
function EnvironmentVariables({ id, store, project, actions }) {
  const event = useStoreSelector(store, selectState)[project.root];
  const names = event?.names || [], loading = !event;
  return <div>
    <h3 className="settings-card-title">Environment variables</h3>
    <div className="settings-card">
      <SettingsRow title="Environment variable set" labelFor={id}
        help={'Agents that start in this project get these. With "Pass nothing" they get none. The Project Manager always gets the set "default".'}
        details={<>
          <Help data-project-environment-set-status="" role="status">{loading ? "Loading environment variable sets…" : event.error || ""}</Help>
          <Help>Sets are made and changed in <SettingsLink section="environment" actions={actions}>gwt settings</SettingsLink>.</Help>
        </>}>
        <select id={id} className="settings-select" data-project-environment-set="" value={loading ? "" : event.assigned || ""}
          disabled={loading || event.saving === true || Boolean(event.error && !names.length)} onChange={change => actions.chooseEnvironmentSet(change.target.value || null)}>
          <option value="">{loading ? "Loading…" : "Pass nothing"}</option>
          {names.map(name => <option key={name} value={name}>{name}</option>)}
        </select>
      </SettingsRow>
    </div>
  </div>;
}

export function SettingsProject({ windowId, active, project, reportsNote, stores, actions, mounts }) {
  const state = useStoreSelector(stores.issues, selectState)[project.root] || NOTHING;
  const { paused } = useStoreSelector(stores.projectManager, selectState);
  const { environments = null, environmentsError = null } = state;
  const view = useMemo(() => ({ view: environments, error: environmentsError }), [environments, environmentsError]);
  return <>
    {project.root ? <Place project={project} actions={actions} /> : null}
    <HowWorkRuns project={project} state={state} pmPaused={paused} reportsNote={reportsNote} actions={actions} mounts={mounts} />
    {/* What the PM of this project always follows. */}
    <MountPoint mount={mounts.standingHere} active={active && Boolean(project.root)} />
    {/* Which GitHub identity this project uses. */}
    <MountPoint mount={mounts.githubIdentity} active={active && Boolean(project.root)} keep />
    <DrawnBy data-settings-environments="" start={mounts.environments} value={view} />
    {/* Its containers, when it uses Docker Compose. */}
    <MountPoint mount={mounts.containers} active={active && Boolean(project.root)} />
    {project.root ? <>
      <EnvironmentVariables id={`settings-${windowId}-environment-set`} store={stores.environmentSets} project={project} actions={actions} />
      <MountPoint mount={mounts.scripts} />
      <MountPoint mount={mounts.memory} />
    </> : null}
  </>;
}
