import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ProjectIcon } from "../components/ProjectIcon.jsx";
import { SettingsButton, SettingsCopy, SettingsLink, SettingsNumber, SettingsSelect, SettingsSwitch } from "../components/SettingsControls.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SwitchWait, waitingProps } from "../components/SwitchWait.jsx";
import { explainedProps } from "../components/explained.js";
import { takeFile } from "../hosts/file-input.js";
import { focusElement } from "../hosts/focus.js";
import { DrawnBy, MountPoint } from "../hosts/MountPoint.jsx";
import { useAwaitedAnswer } from "../hosts/useAwaitedAnswer.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { TasksAtOnce } from "./SettingsMachine.jsx";
import { mergeWaitChoices, mergeWaitText, projectCapacityNote } from "./settings-texts.js";

const selectState = state => state;
const NOTHING = {};
const PROJECT = { key: "settings-project-autonomy",
  text: "Stop or start this project. Stopping stops starting new tasks and the Project Manager patrol together; agents already working finish first." };

const MARKS = ["🌱", "📦", "🧰", "🎮", "📚", "🧪", "🛒", "🗓️"];
const selectProjects = state => state.projects;
const markNote = project => project.picture ? "You chose this image."
  : project.ownIcon ? "You chose this mark."
    : project.wideIcon ? "Another open project starts with the same letter, so this one has more than one."
      : "The first letter of its name.";

// The images of the project's repository, and any file of this computer.
function Pictures({ store, chosen, onChoose }) {
  const { pictures, error } = useStoreSelector(store, selectState);
  const input = useRef(null);
  return <div className="settings-mark-pictures">
    <p className="settings-help" id="settings-mark-pictures">Or an image</p>
    <div className="settings-mark-choices" role="group" aria-labelledby="settings-mark-pictures">
      {(pictures ?? []).map(({ path, data }) => <button key={path} type="button" className="settings-mark-choice" title={path} aria-label={path}
        aria-pressed={chosen === path} onClick={() => onChoose(data, path)}><img src={data} alt="" draggable={false} /></button>)}
      <button type="button" className="wizard-button" onClick={() => input.current.click()}>Choose a file…</button>
      <input ref={input} type="file" accept="image/*,.ico" hidden data-mark-file="" onChange={event => {
        const file = takeFile(event.currentTarget);
        if (file) onChoose(file, file.name);
      }} />
    </div>
    <p className="settings-help" role="status">{error ? `The icons of this project could not be listed: ${error}`
      : pictures === null ? "Looking for icons in this project…"
        : pictures.length ? "" : "This project has no icon files."}</p>
  </div>;
}

// FR-042 and FR-044: what stands for this project in the navigation of every page.
function Mark({ side, store, pictures, actions }) {
  const projects = useStoreSelector(side, selectProjects);
  const { pending, error, saved } = useStoreSelector(store, selectState);
  // What is being chosen: letters in `text`, or an image in `picture`. The form
  // leaves once the mark is saved.
  const [form, setForm] = useState(null);
  const field = useRef(null), change = useRef(null), asked = useRef(0);
  const open = form !== null && form.saved === saved, left = form !== null && !open;
  useLayoutEffect(() => { if (open) focusElement(field.current); }, [open]);
  useLayoutEffect(() => { if (left) { setForm(null); focusElement(change.current); } }, [left]);
  const project = projects.find(project => project.current);
  if (!project) return null;
  const mark = open ? actions.cleanMark(form.text) : "";
  const other = mark && projects.find(other => other !== project && other.icon === mark);
  const picture = open ? form.picture : null;
  const choose = text => { asked.current += 1; setForm({ text, saved }); };
  const start = () => { choose(""); actions.listPictures(); };
  // The last image that was asked for counts, not the last one that is ready.
  const choosePicture = async (source, name) => {
    const ask = asked.current += 1;
    let chosen;
    try { chosen = { text: "", picture: await actions.drawPicture(source), name, saved }; } catch (failure) { chosen = { problem: failure.message }; }
    if (asked.current === ask) setForm(form => form && { ...form, problem: "", ...chosen });
  };
  return <div data-settings-mark="">
    <h3 className="settings-card-title">Appearance</h3>
    <div className="settings-card">
      <SettingsRow title="Mark" help={markNote(project)} details={open ? <form className="settings-mark-form" onSubmit={event => {
        event.preventDefault();
        if (picture) actions.setProjectMark({ picture });
        else if (mark && !other) actions.setProjectMark({ mark });
      }}>
        <div className="settings-mark-choices" role="group" aria-label="Choose an emoji">
          {MARKS.map(choice => <button key={choice} type="button" className="settings-mark-choice" aria-pressed={mark === choice} onClick={() => choose(choice)}>{choice}</button>)}
        </div>
        <label className="settings-inline-field">Up to two letters, or one emoji
          <input ref={field} type="text" className="settings-input" autoComplete="off" maxLength={24} value={form.text} onChange={event => choose(event.target.value)} /></label>
        <Pictures store={pictures} chosen={picture ? form.name : null} onChoose={choosePicture} />
        {picture ? <p className="settings-help settings-mark-chosen"><ProjectIcon project={{ picture }} /> {form.name}</p> : null}
        <div className="settings-link-row">
          <button type="submit" className="wizard-button" disabled={!(picture || (mark && !other)) || pending}>Use this mark</button>
          {project.ownIcon ? <SettingsButton disabled={pending} onClick={() => actions.setProjectMark({})}>Back to automatic</SettingsButton> : null}
        </div>
        <p className="settings-help settings-row-reason" role="alert">{form.problem || (other ? `${other.name} has this mark now.` : error)}</p>
      </form> : null}>
        <ProjectIcon project={project} />
        <button ref={change} type="button" className="wizard-button" aria-expanded={open} onClick={() => open ? setForm(null) : start()}>{open ? "Cancel" : "Change"}</button>
      </SettingsRow>
    </div>
  </div>;
}

// Where this project is. New projects have their own setting, for every project.
const LEFT_OUT = { secret: "It may hold a password or a key", unreadable: "It could not be read" };
const repositoryName = root => root.split(/[\\/]/).filter(Boolean).at(-1)?.replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^-+/, "") || "";

// What would go to GitHub. Only the record that shows here is sent.
function ProjectRecord({ record, root, named, busy, sending, onSend }) {
  const [name, setName] = useState(null);
  const asked = name ?? repositoryName(root), { doubtful = [], more_doubtful: more = 0, refused } = record;
  if (refused) return <Help className="settings-help settings-row-attention" data-project-github-refused="">{refused}</Help>;
  return <form className="settings-inline-form" onSubmit={event => { event.preventDefault(); if (!busy) onSend({ name: asked.trim(), commit: record.commit, branch: record.branch }); }}>
    <Help>{`${record.files === 1 ? "1 file goes" : `${record.files} files go`} there from the branch ${record.branch}, with everything recorded in Git before. Changes that are not committed, and other branches, stay here.`}</Help>
    {doubtful.length ? <>
      <Help className="settings-help settings-row-attention">Look at these first. What was sent once stays in the history, also when the file is removed later.</Help>
      <ul className="settings-help" data-project-github-doubtful="">
        {doubtful.map(file => <li key={file.path}><code>{file.path}</code>{` · ${LEFT_OUT[file.why] || file.why}`}</li>)}
        {more ? <li>{more === 1 ? "1 more file" : `${more} more files`}</li> : null}
      </ul>
    </> : <Help>No file looks like a password or a key. Earlier versions of the files were not read, and gwt cannot find every secret.</Help>}
    {named ? null : <label className="settings-inline-field">Name on GitHub
      <input type="text" className="settings-input" required maxLength="100" value={asked} disabled={busy} onChange={event => setName(event.target.value)} /></label>}
    <SettingsButton type="submit" disabled={busy || !(named || asked.trim())}>{sending ? "Sending…" : `${named ? "Send" : "Create and send"}${doubtful.length ? " them too" : ""}`}</SettingsButton>
  </form>;
}

// workspace-initialization FR-074: what goes there shows before anything does.
function OnGithub({ store, project, actions }) {
  const { root, known, address, unsent, record, pending, error, sent } = useStoreSelector(store, selectState);
  if (root !== project.root || !known) return null;
  const place = <code className="settings-value">{(address || "").replace(/^https:\/\/github\.com\/|\.git$/g, "")}</code>;
  if (address && !unsent) return <SettingsRow title="GitHub" help={sent ? "The project is there now. Close it and open it again, and its tasks can start." : "The repository of this project."} data-project-github="there">{place}</SettingsRow>;
  const busy = Boolean(pending), looking = pending === "look";
  return <SettingsRow title="GitHub" data-project-github={unsent ? "unsent" : "here"}
    help={unsent ? "The repository is made, but the project did not get there yet." : "This project is only on this computer. Tasks need GitHub. gwt can make a private repository that only you can see, and everything gwt remembers of the project stays."}
    details={<>
      {unsent ? place : null}
      {record ? <ProjectRecord record={record} root={root} named={unsent} busy={busy} sending={pending === "send"} onSend={actions.putProjectOnGithub} /> : null}
      <Help className="settings-help settings-row-attention" role="status" hidden={!error}>{error}</Help>
    </>}>
    <SettingsButton data-project-github-look="" onClick={actions.lookAtProjectRecord} disabled={busy}>
      {looking ? "Looking…" : pending === "send" ? "Sending…" : record ? "Look again" : unsent ? "Send it…" : "Put on GitHub…"}</SettingsButton>
  </SettingsRow>;
}

const Place = ({ project, github, actions }) => <div data-settings-place="">
  <h3 className="settings-card-title">Place</h3>
  <div className="settings-card">
    <SettingsRow title="Folder of this project" details={<>
      <code className="settings-value">{project.root}</code>
      <Help>Where new projects go is chosen in <SettingsLink section="general" actions={actions}>gwt settings</SettingsLink>.</Help>
    </>}>
      <SettingsCopy text={project.root} onCopy={actions.copyText} aria-label="Copy the folder of this project" />
    </SettingsRow>
    <OnGithub store={github} project={project} actions={actions} />
  </div>
</div>;

// What the PM of this project does now. Its own tab has the rest.
function ProjectManager({ store, actions }) {
  const { kind, text } = useStoreSelector(store, selectState);
  return <SettingsRow title="Project Manager" data-project-pm={kind}
    details={<p className="settings-status" data-kind={kind === "blocked" ? "error" : undefined}>{text || "Reading how it is…"}</p>}>
    <SettingsButton onClick={actions.openChat}>Open chat</SettingsButton>
    <SettingsButton onClick={() => actions.openSection("pm", true)}>{kind === "blocked" ? "Fix" : "Settings"}</SettingsButton>
  </SettingsRow>;
}

const CloseProject = ({ project, onClose }) => <div data-settings-close-project="">
  <h3 className="settings-card-title">Close</h3>
  <div className="settings-card">
    <SettingsRow title="Close this project" help="You choose what happens to the tasks that are running. Nothing is deleted, and you can open it again from Projects.">
      <SettingsButton onClick={onClose} aria-label={`Close ${project.name}…`}>Close project…</SettingsButton>
    </SettingsRow>
  </div>
</div>;

// issue-monitor-autonomous-mode FR-177. Both show what the server confirmed.
function DeliveryLimits({ limits, actions }) {
  return <>
    <SettingsRow title="Wait for a merge" help={`If a pull request has not merged after this long, gwt stops waiting and sends the task back to be corrected. gwt starts with ${mergeWaitText(limits.defaults.merge_wait_minutes)}.`}>
      <SettingsSelect data-project-limit="merge-wait" aria-label="Wait for a merge" value={limits.merge_wait_minutes} choices={mergeWaitChoices(limits.merge_wait_minutes)}
        onChoose={minutes => actions.setDeliveryLimits({ merge_wait_minutes: Number(minutes) })} />
    </SettingsRow>
    <SettingsRow title="Corrections of one pull request" help={`An agent corrects a pull request by itself up to this many times. After that the Project Manager decides. With 0 it never does. gwt starts with ${limits.defaults.fix_rounds}. More corrections use more of your plan.`}>
      <SettingsNumber data-project-limit="fix-rounds" aria-label="Corrections of one pull request" min="0" max="20" value={limits.fix_rounds}
        onCommit={text => {
          // The backend says what is wrong with a number it cannot take.
          const count = Number(text);
          if (text.trim() && Number.isSafeInteger(count) && count >= 0) actions.setDeliveryLimits({ fix_rounds: count });
        }} />
    </SettingsRow>
  </>;
}

// workspace-initialization FR-070. It shows what holds, not what was pressed.
function BaseBranch({ store, root, actions }) {
  const base = useStoreSelector(store, selectState);
  if (base.root !== root) return null;
  const { branch = "", automatic = "", branches = [], pending, error } = base;
  const chosen = branch !== automatic ? branch : "", gone = chosen && !pending && !branches.includes(chosen);
  const note = error || (gone ? `${chosen} is not on GitHub any more, so no new task can start. Choose another branch.` : "");
  return <SettingsRow title="Merge changes into" help="New tasks start from this branch and are merged back into it. You can change it while no task is running."
    details={<Help className="settings-help settings-row-attention" data-project-base-note="" role="status" hidden={!note}>{note}</Help>}>
    <SettingsSelect data-project-base="" aria-label="Merge changes into" disabled={pending || !(branch || branches.length)} value={chosen}
      choices={[["", pending && !branch ? "Loading…" : automatic ? `Automatic (${automatic})` : "Automatic"],
        ...branches.filter(name => name !== automatic).map(name => [name, name]), ...(gone ? [[chosen, `${chosen} (not found)`]] : [])]}
      onChoose={name => actions.chooseBaseBranch(name || null)} />
  </SettingsRow>;
}

// Issue #7728: monitoring has no switch of its own. It follows the one project
// stop and start, shared with the Hub project list.
function HowWorkRuns({ active, project, phone, base, state, pmPaused, pmStatus, reportsNote, actions, mounts }) {
  const { status } = state;
  const autonomy = useMemo(() => ({ status, pmPaused }), [status, pmPaused]);
  const [, waiting, press] = useAwaitedAnswer(status);
  return <div data-settings-issues-controls="">
    {project.root ? null : <Help>Open a project first.</Help>}
    <h3 className="settings-card-title">How work runs</h3>
    <fieldset className="settings-card settings-project-work" aria-label="How work runs" disabled={!status}>
      {project.root && !phone ? <ProjectManager store={pmStatus} actions={actions} /> : null}
      {mounts.autonomy ? <SettingsRow title="Run automatically" help="Tasks start in the PM's order as places open. Turned off, nothing new starts, and agents already working finish first." data-settings-launch-action="project-autonomy">
        <DrawnBy className="react-island" start={mounts.autonomy} value={autonomy} {...explainedProps(PROJECT)} />
      </SettingsRow> : null}
      <SettingsRow title="Work without asking" help={phone && status?.autonomous_mode !== true ? "Agents wait for your approval. This is turned on at the computer." : "Agents go on without waiting for your approval."} data-settings-launch-action="monitor-autonomous">
        {/* It shows what the server confirmed, not what was pressed. */}
        <SwitchWait waiting={waiting} />
        <SettingsSwitch data-action="monitor-autonomous" aria-label="Work without asking" disabled={!status || (phone && status.autonomous_mode !== true)} checked={status?.autonomous_mode === true}
          {...waitingProps(waiting)} onSwitch={enabled => { if (!waiting) press(actions.setAutonomous(enabled)); }}
          {...explainedProps({ key: "settings-monitor-autonomous",
            text: `Agents start eligible tasks and go on without waiting for your approval. ${reportsNote} Sending needs a GitHub token in GH_TOKEN or GITHUB_TOKEN; GitHub CLI sign-in alone keeps the reports unsent. This is separate from Auto capacity.` })} />
      </SettingsRow>
      {phone ? null : <SettingsRow title="Tasks at once" help={projectCapacityNote(status)} data-project-capacity="">
        <SettingsButton data-action="open-work-settings" onClick={actions.openWork}>Change the limit</SettingsButton>
      </SettingsRow>}
      {status?.delivery_limits ? <DeliveryLimits limits={status.delivery_limits} actions={actions} /> : null}
      {project.root ? <BaseBranch store={base} root={project.root} actions={actions} /> : null}
      {project.root && !phone && mounts.cleanup ? <MountPoint mount={mounts.cleanup} active={active} /> : null}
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
        help={'Agents that start in this project get these. With "Pass nothing" they get none. The Project Managers get the set that this computer uses for its own work.'}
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

export function SettingsProject({ windowId, active, project, phone, reportsNote, stores, actions, mounts }) {
  const state = useStoreSelector(stores.issues, selectState)[project.root] || NOTHING;
  const { paused } = useStoreSelector(stores.projectManager, selectState);
  const { environments = null, environmentsError = null } = state;
  const view = useMemo(() => ({ view: environments, error: environmentsError }), [environments, environmentsError]);
  return <>
    {phone ? <>
      <h3 className="settings-card-title">The whole computer</h3>
      <div className="settings-card"><TasksAtOnce stores={stores} project={project} save={actions.saveMachine} /></div>
    </> : null}
    {project.root && !phone ? <Mark side={stores.side} store={stores.projectMark} pictures={stores.projectPictures} actions={actions} /> : null}
    {project.root && !phone ? <Place project={project} github={stores.projectGithub} actions={actions} /> : null}
    <HowWorkRuns active={active} project={project} phone={phone} base={stores.projectBase} state={state} pmPaused={paused} pmStatus={stores.pmStatus} reportsNote={reportsNote} actions={actions} mounts={mounts} />
    {/* What the PM of this project always follows. */}
    <MountPoint mount={mounts.standingHere} active={active && Boolean(project.root)} />
    {phone ? <MountPoint mount={mounts.memory} /> : <>
      {/* Which GitHub identity this project uses. */}
      <MountPoint mount={mounts.githubIdentity} active={active && Boolean(project.root)} keep />
      <DrawnBy data-settings-environments="" start={mounts.environments} value={view} />
      {/* Its containers, when it uses Docker Compose. */}
      <MountPoint mount={mounts.containers} active={active && Boolean(project.root)} />
    </>}
    {project.root && !phone ? <>
      <EnvironmentVariables id={`settings-${windowId}-environment-set`} store={stores.environmentSets} project={project} actions={actions} />
      <MountPoint mount={mounts.scripts} />
      <MountPoint mount={mounts.memory} />
      {actions.closeProject ? <CloseProject project={project} onClose={actions.closeProject} /> : null}
    </> : null}
  </>;
}
