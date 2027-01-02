import { useState } from "react";
import { SettingsButton, SettingsCopy, SettingsNumber, SettingsSegment, SettingsSelect, SettingsSwitch } from "../components/SettingsControls.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { MountPoint } from "../hosts/MountPoint.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { retentionChoices, tasksAtOnceNote } from "./settings-texts.js";
import { say, said } from "../../../web/say.js";

// The settings of this computer that stand under Tasks, Notifications & messages,
// Measurement and System.
const selectState = state => state;

// What the chosen speed means (core/work-slots FR-016).
const SPEEDS = [["normal", say`Standard`], ["fast", say`Fast`], ["fastest", say`Ultra Fast`]];
const SPEED_HELP = {
  normal: say`For the Project Managers and every task. Fast and Ultra Fast are used only if you choose them.`,
  fast: say`For the Project Managers and every task. In Codex it uses your plan up faster. Where a model has no Fast, it works at the standard speed.`,
  fastest: say`For the Project Managers and every task. Only some Codex models have Ultra Fast. The others work at Fast or at the standard speed.`,
};

const PRESETS = [["automatic", say`Automatic (recommended)`], ["gui-responsiveness", say`Keep this computer quick`],
  ["build-speed", say`Finish builds sooner`], ["custom", say`Custom`]];
const PRIORITIES = [["normal", say`Same as gwt`], ["below-normal", say`Lower`], ["idle", say`Lowest`]];

// The note counts what this project's scheduler last measured.
function WorkerNote({ machine, issues, projectRoot }) {
  const note = tasksAtOnceNote(machine, useStoreSelector(issues, selectState)[projectRoot]?.status?.agent_capacity);
  return <p className="settings-help settings-row-reason" data-machine-setting="workers-note" hidden={!note}>{note}</p>;
}

const EarlierText = ({ name, text, onCopy }) => <li><b>{name}</b><p>{text}</p>
  <SettingsCopy text={text} onCopy={onCopy} aria-label={say`Copy the text of ${name}`} /></li>;

// How much runs at once. A phone has these two of the whole computer
// (mobile-remote-access FR-059).
export function TasksAtOnce({ stores, project, save }) {
  const state = useStoreSelector(stores.machine, selectState);
  const { draft } = state, known = state.workerCount !== null;
  return <>
    <SettingsRow title={say`Tasks at once`} help={say`Across all projects. Project Managers are not counted. If you lower it, running tasks go on until they are done.`}
      details={<WorkerNote machine={state} issues={stores.issues} projectRoot={project.root} />}>
      <SettingsNumber data-machine-setting="workers" aria-label={say`Tasks at once`} min="1" max="32" disabled={!known} value={draft.worker_count ?? state.workerCount}
        onCommit={text => {
          // The backend says what is wrong with a number it cannot take.
          const count = Number(text);
          if (text.trim() && Number.isSafeInteger(count) && count >= 0) save({ worker_count: count });
        }} />
    </SettingsRow>
    <SettingsRow title={say`Do less while this computer is busy`} help={say`gwt starts fewer tasks while CPU, memory or disk space is short.`}>
      <SettingsSwitch data-machine-setting="lower-when-busy" aria-label={say`Do less while this computer is busy`} disabled={!known}
        checked={draft.lower_when_busy ?? state.lowerWhenBusy} onSwitch={on => save({ lower_when_busy: on })} />
    </SettingsRow>
  </>;
}

function Slots({ stores, project, save }) {
  const state = useStoreSelector(stores.machine, selectState);
  const { draft, loaded } = state;
  return <>
    <TasksAtOnce stores={stores} project={project} save={save} />
    <SettingsRow title={say`Speed`} details={<Help data-machine-setting="speed-help">{SPEED_HELP[state.speed] || SPEED_HELP.normal}</Help>}>
      <SettingsSegment label={say`Speed`} data-machine-setting="speed" choices={SPEEDS} value={state.speed} disabled={!loaded} onChoose={speed => save({ speed })} />
    </SettingsRow>
    <SettingsRow title={say`Use speeds that cost extra`} help={say`Claude charges for Fast on top of the plan. It applies only while the speed above is Fast or Ultra Fast.`}>
      <SettingsSwitch data-machine-setting="paid-speed" aria-label={say`Use speeds that cost extra`} disabled={!loaded}
        checked={draft.paid_speed_allowed ?? state.paidSpeedAllowed} onSwitch={on => save({ paid_speed_allowed: on })} />
    </SettingsRow>
  </>;
}

// worktree-cleanup FR-022. Removing files without being asked each time is
// confirmed once, here as for one project.
export const CLEANUPS = [["off", say`Keep them`], ["propose", say`Only tell me`], ["auto", say`Clean up automatically`]];
export function AskAutomaticCleanup({ onCancel, onConfirm }) {
  return <div className="settings-ask" role="group" aria-label={say`Clean up without asking each time?`} data-machine-setting="cleanup-ask">
    <b>{say`Clean up without asking each time?`}</b>
    <Help>{say`Once an issue is closed, gwt deletes its folder and its local branch by itself. It keeps a folder with uncommitted changes, commits that are not merged, files such as .env, or an agent at work. Tasks that are already finished are left alone.`}</Help>
    <div className="settings-link-row">
      <SettingsButton onClick={onCancel}>{say`Cancel`}</SettingsButton>
      <SettingsButton onClick={onConfirm}>{say`Turn on`}</SettingsButton>
    </div>
  </div>;
}

function FinishedFolders({ store, save }) {
  const { loaded, draft, worktreeCleanup } = useStoreSelector(store, selectState);
  const [asking, setAsking] = useState(false);
  return <SettingsRow title={say`Folders of finished tasks`} help={say`What gwt does with the folder of a task once its issue is closed. It keeps whatever it cannot prove safe to delete. A project can have its own choice, in its Project settings.`}
    details={asking ? <AskAutomaticCleanup onCancel={() => setAsking(false)}
      onConfirm={() => { setAsking(false); save({ worktree_cleanup: "auto" }); }} /> : null}>
    <SettingsSelect data-machine-setting="cleanup" aria-label={say`Folders of finished tasks`} disabled={!loaded} choices={CLEANUPS}
      value={asking ? "auto" : draft.worktree_cleanup ?? worktreeCleanup}
      onChoose={mode => { setAsking(mode === "auto"); if (mode !== "auto") save({ worktree_cleanup: mode }); }} />
  </SettingsRow>;
}

// SPEC #1921 Phase 86 (#3813): agent process-tree resource isolation. The
// preset carries the intent, and Custom is the only place with numbers.
function AgentResources({ id, store, actions }) {
  const { agentResource: resource, codexTrustManagedHooks } = useStoreSelector(store, selectState);
  const on = resource.enabled !== false, change = actions.setAgentResource;
  const control = name => `${id}-settings-system-${name}`;
  return <div className="settings-slot">
    <SettingsRow title={say`Let tasks give way to your own work`} labelFor={control("agent-resource-enabled")}
      help={say`Tasks, and everything they start such as builds, get the computer after gwt and your other apps. On Windows each task also has a limit on the CPU.`}>
      <SettingsSwitch id={control("agent-resource-enabled")} checked={on} onSwitch={enabled => change({ enabled })} />
    </SettingsRow>
    <SettingsRow title={say`How tasks share this computer`} labelFor={control("agent-preset")}
      help={say`Automatic divides the CPU between the tasks that can run at once. Keep this computer quick gives them half of that, at the lowest priority. Finish builds sooner sets no limit.`}>
      <SettingsSelect id={control("agent-preset")} value={resource.preset || "automatic"} choices={PRESETS} disabled={!on} onChoose={preset => change({ preset })} />
    </SettingsRow>
    <div className="settings-slot" data-role="agent-resource-custom" hidden={resource.preset !== "custom"}>
      <SettingsRow title={say`Priority of a task`} labelFor={control("agent-priority")}>
        <SettingsSelect id={control("agent-priority")} value={resource.priority || "below-normal"} choices={PRIORITIES} disabled={!on} onChoose={priority => change({ priority })} />
      </SettingsRow>
      <SettingsRow title={say`CPU limit of a task (%, Windows)`} labelFor={control("agent-cpu-limit")}
        help={say`Empty is automatic: the CPU divided by the tasks that can run at once. macOS and Linux have no such limit. Use the priority there.`}>
        <SettingsNumber id={control("agent-cpu-limit")} min="1" max="100" placeholder={say`Automatic`} disabled={!on} value={resource.cpuLimitPercent} onCommit={actions.setCpuLimit} />
      </SettingsRow>
      <SettingsRow title={say`Build steps of a task at once`} labelFor={control("agent-build-jobs")}
        help={say`Empty is automatic: the cores of this computer divided by the tasks that can run at once. Build tools such as Cargo and Make follow it. A value your project already sets for them wins.`}>
        <SettingsNumber id={control("agent-build-jobs")} min="1" placeholder={say`Automatic`} disabled={!on} value={resource.buildJobs} onCommit={actions.setBuildJobs} />
      </SettingsRow>
    </div>
    <SettingsRow title={say`Let Codex run gwt's checks`} labelFor={control("codex-hooks")}
      help={say`Codex asks before it runs a command it does not know. With this on, gwt marks the commands it wrote itself as trusted, and no others.`}>
      <SettingsSwitch id={control("codex-hooks")} checked={codexTrustManagedHooks !== false} onSwitch={actions.setCodexTrust} />
    </SettingsRow>
  </div>;
}

export function SettingsWork({ id, project, stores, actions }) {
  const texts = useStoreSelector(stores.machine, selectState).earlierPersonalities;
  return <>
    <div className="settings-card">
      <Slots stores={stores} project={project} save={actions.saveMachine} />
      <FinishedFolders store={stores.machine} save={actions.saveMachine} />
      <AgentResources id={id} store={stores.system} actions={actions} />
    </div>
    {/* What was written for registered agents stays readable (FR-018). */}
    <div className="settings-earlier" data-machine-setting="earlier-personalities" hidden={!texts.length}>
      <h3 className="settings-card-title">{say`Written for your agents earlier`}</h3>
      <Help>{say`gwt no longer registers agents and does not pass these texts to new tasks. To keep a rule, copy it to the project's AGENTS.md or CLAUDE.md.`}</Help>
      <ul>{texts.map(({ name, text }, index) => <EarlierText key={`${index}:${name}`} name={name} text={text} onCopy={actions.copyText} />)}</ul>
    </div>
  </>;
}

// Slack and Teams are no longer offered for the messages. A computer that still
// keeps them there sees that, and can bring them back here.
function MessagePlace({ store, onKeepHere }) {
  const remote = { slack: "Slack", teams: "Teams" }[useStoreSelector(store, selectState).boardProvider];
  return <SettingsRow title={say`Stored in`} help={remote
    ? say`The messages are still kept in ${remote}, which gwt no longer offers. The saved ${remote} settings stay as they are.` : say`All messages are kept on this computer. Sharing adds a copy on GitHub.`}>
    {remote ? <SettingsButton data-action="board-keep-here" onClick={onKeepHere}>{say`Keep them on this computer`}</SettingsButton> : null}
  </SettingsRow>;
}

// FR-018: the rows of the notifications and their state belong to their own surface.
export function SettingsBoard({ active, stores, actions, mounts }) {
  return <>
    <MountPoint className="settings-notifications" mount={mounts.notifications} active={active} keep />
    <h3 className="settings-card-title">{say`Messages between agents`}</h3>
    <div className="settings-card">
      <MessagePlace store={stores.system} onKeepHere={actions.keepBoardHere} />
      <MountPoint mount={mounts.messageStorage} active={active} keep />
    </div>
  </>;
}

// The number counts what the list of projects shows for today.
function DailyTokens({ store, save }) {
  const { loaded, draft, dailyTokens } = useStoreSelector(store, selectState);
  return <SettingsRow title={say`Tell me when a day's tokens pass`} help={say`In millions, for everything this computer runs. gwt tells you once that day, and work goes on. Empty is off.`}>
    <SettingsNumber data-machine-setting="daily-tokens" aria-label={say`Million tokens a day`} min="1" max="1000000" placeholder={say`Off`} disabled={!loaded}
      value={(draft.daily_tokens_millions ?? dailyTokens) || null}
      onCommit={text => { if (/^\d*$/.test(text.trim())) save({ daily_tokens_millions: Number(text) }); }} />
  </SettingsRow>;
}

export function SettingsMeasurement({ active, stores, actions, mounts }) {
  const { loaded, draft, measurementEnabled, measurementRetentionDays: days } = useStoreSelector(stores.machine, selectState);
  return <>
    <div className="settings-card">
      <SettingsRow title={say`Always-on measurement`}
        help={say`Records how long gwt's own work takes. Turning it off stops new records and keeps the ones already saved.`}>
        <SettingsSwitch data-machine-setting="measurement" aria-label={say`Always-on measurement`} disabled={!loaded}
          checked={draft.measurement_enabled ?? measurementEnabled} onSwitch={on => actions.saveMachine({ measurement_enabled: on })} />
      </SettingsRow>
      <SettingsRow title={say`Keep measurements for`} help={say`Older records are deleted, also when you shorten this.`}
        details={<p className="settings-help settings-row-reason" data-machine-setting="retention-note" hidden={measurementEnabled}>{say`Unavailable while measurement is off.`}</p>}>
        <SettingsSelect data-machine-setting="retention" aria-label={say`Keep measurements for`} disabled={!loaded || !measurementEnabled} choices={retentionChoices(days)}
          value={draft.measurement_retention_days ?? days} onChoose={value => actions.saveMachine({ measurement_retention_days: Number(value) })} />
      </SettingsRow>
      <DailyTokens store={stores.machine} save={actions.saveMachine} />
    </div>
    {mounts.developerMode ? <MountPoint className="settings-card" mount={mounts.developerMode} active={active} /> : null}
  </>;
}

function autostartStatus(state) {
  if (state.autostartPending) return { text: say`Saving…`, kind: "info" };
  if (state.autostartChecking) return { text: say`Checking login launch status…`, kind: "info" };
  const message = said(state.autostartStatusMessage) || "";
  return { text: !state.autostartLoaded && message ? say`Login launch status unavailable. ${message}` : message, kind: state.autostartStatusKind || undefined };
}

function Autostart({ id, store, onSwitch, onRetry }) {
  const state = useStoreSelector(store, selectState);
  const { text, kind } = autostartStatus(state), busy = state.autostartChecking || state.autostartPending;
  return <SettingsRow title={say`Launch gwt at login`} labelFor={id}
    help={say`Starts gwt in the menu bar when you log in. The browser does not open automatically.`}
    details={<>
      <p className="settings-status" data-role="autostart-settings-status" role="status" aria-live="polite" data-kind={kind}>{text}</p>
    </>}>
    {!state.autostartLoaded && !busy && text ? <SettingsButton data-action="retry-autostart" onClick={onRetry}>{say`Try again`}</SettingsButton> : null}
    <SettingsSwitch id={id} checked={state.autostartEnabled === true}
      disabled={!state.autostartLoaded || state.autostartChecking === true || state.autostartPending === true} onSwitch={onSwitch} />
  </SettingsRow>;
}

export function SettingsSystem({ id, active, project, stores, actions, mounts }) {
  return <>
    <div className="settings-card">
      <SettingsRow title={say`Menu bar icon`}
        help={say`gwt stays in the menu bar or system tray while it runs. Its menu opens gwt or one of your projects, shows how many agents run or fail in each, copies the server URL and quits gwt.`} />
      <Autostart id={`${id}-settings-system-autostart`} store={stores.system} onSwitch={actions.setAutostart} onRetry={actions.retryAutostart} />
      {actions.openLogs ? <SettingsRow title={say`Logs`} help={say`What gwt, its background process, updates and terminals recorded.`}>
        <SettingsButton data-action="open-logs" onClick={actions.openLogs}>{say`Open logs`}</SettingsButton>
      </SettingsRow> : null}
    </div>
    {/* Issue #6476: read only while shown; an open pairing ends with it. */}
    {mounts.phone ? <>
      <h3 className="settings-card-title">{say`Phone connection`}</h3>
      <MountPoint className="settings-card" data-settings-phone="" mount={mounts.phone} active={active} />
    </> : null}
    {/* What is shared belongs to a project, so gwt answers for the open one. */}
    {mounts.ownComputers && project.root ? <>
      <h3 className="settings-card-title">{say`My computers`}</h3>
      <MountPoint data-settings-own-computers="" mount={mounts.ownComputers} active={active} />
    </> : null}
  </>;
}
