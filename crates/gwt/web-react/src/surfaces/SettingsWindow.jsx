import { useLayoutEffect, useRef } from "react";
import { SettingsLink } from "../components/SettingsControls.jsx";
import { Help } from "../components/SettingsRow.jsx";
import { MountPoint } from "../hosts/MountPoint.jsx";
import { revealSection, revealTab } from "../hosts/settings-section.js";
import { useControlExplanations } from "../hosts/useControlExplanations.js";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { SettingsGeneral } from "./SettingsGeneral.jsx";
import { SettingsBoard, SettingsMeasurement, SettingsSystem, SettingsWork } from "./SettingsMachine.jsx";
import { SettingsProject } from "./SettingsProject.jsx";
import { AgentBackends, CustomAgents } from "./SettingsTools.jsx";

const selectState = state => state;

// SPEC settings-and-profiles FR-024: the tabs of the two screens, in this
// order. The agents' tools stay with this computer until their own screens
// replace them.
const GROUPS = [
  { scope: "machine", screen: "machine", sections: [
    ["general", "General", SettingsGeneral],
    ["pm", "PM", ({ active, mounts }) => <>
      <MountPoint mount={mounts.pmOverview} active={active} />
      <MountPoint mount={mounts.pmReview} active={active} />
      <MountPoint mount={mounts.projectManager} />
      <MountPoint mount={mounts.standingEverywhere} active={active} />
    </>],
    ["work", "Tasks", SettingsWork],
    // Nothing of an environment variable is read before the tab opens.
    ["environment", "Environment variables", ({ active, project, actions, mounts }) => (!mounts.environmentSets ? <Help>Open a project to see and change the sets.</Help> : <>
      {project.root ? <Help>Which set a project passes to its tasks is chosen in <SettingsLink section="issues" actions={actions}>Project settings</SettingsLink>.</Help> : null}
      <MountPoint className="react-island" mount={mounts.environmentSets} active={active} keep />
    </>)],
    ["board", "Notifications & messages", SettingsBoard],
    ["metrics", "Measurement", SettingsMeasurement],
    ["system", "Phone & system", SettingsSystem],
  ] },
  { scope: "tools", screen: "machine", label: "Agents and tools", sections: [
    // Built-in backend profiles stay apart from External CLI agents (FR-099).
    ["custom-agents", "Custom Agents", CustomAgents],
    ["agent-backends", "Agent Backends", AgentBackends],
  ] },
  { scope: "project", screen: "project", sections: [
    ["issues", "This project", SettingsProject],
    ["team", "Team", ({ active, project, mounts }) => (project.root
      ? <MountPoint className="react-island" mount={mounts.team} active={active} /> : <Help>Open a project first.</Help>)],
  ] },
];

// What a phone has of them (mobile-remote-access FR-055).
const ON_PHONE = [{ scope: "project", screen: "project", sections: [["issues", "This project", SettingsProject]] }];

function SaveStatus({ store }) {
  const { statusMessage, statusKind } = useStoreSelector(store, selectState);
  return <p className="settings-status settings-save-status" data-role="system-settings-status" role="status" data-kind={statusKind || undefined}>{statusMessage || ""}</p>;
}

// FR-038: what the screen applies to, and the way to the other one.
function Heading({ screen, project, phone, actions }) {
  const other = text => <button type="button" className="text-button" data-settings-switch="" onClick={() => actions.openScreen(screen === "project" ? "machine" : "project")}>{text}</button>;
  return <header className="settings-toolbar">
    <h2 className="settings-heading">{screen === "project" ? "Project settings" : "gwt settings"}</h2>
    {screen === "project"
      ? <p className="settings-scope">These apply only to <b>{project.name}</b>. {phone ? "The rest is set on the computer." : other("gwt settings")}</p>
      : <p className="settings-scope">These apply to every project on this computer. {project.root ? other("Project settings") : null}</p>}
  </header>;
}

// The settings of this computer, or those of the open project. Every panel is
// there from the start; the section that is open shows.
export function SettingsWindow({ windowId, project, machineOnly, phone, surfaceOwner, section: sections, stores, actions, ...shared }) {
  const groups = phone ? ON_PHONE : machineOnly ? GROUPS.filter(group => group.screen === "machine") : GROUPS;
  const { target, screen, focus } = useStoreSelector(sections, selectState);
  const pm = useStoreSelector(stores.pmStatus, selectState).kind;
  const tabs = useSlidingMark('.settings-tab[aria-selected="true"]', "::after");
  const root = useRef(null), scroller = useRef(null), panel = useRef(null), tab = useRef(null);
  useControlExplanations(root, `settings-control-explanation-${windowId}`);
  useLayoutEffect(() => revealTab(tab.current), [target, focus]);
  useLayoutEffect(() => { if (focus) revealSection(panel.current, surfaceOwner === "pm" ? scroller.current : null); }, [focus]);
  const tabId = id => `settings-${windowId}-tab-${id}`, panelId = id => `settings-${windowId}-panel-${id}`;
  return (
    <div ref={root} className="settings-root" data-settings-section={target} data-settings-screen={screen} onMouseDown={actions.pressed}>
      <Heading screen={screen} project={project} phone={phone} actions={actions} />
      <div className="settings-layout">
        {phone ? null : <nav className="settings-tabs" role="tablist" aria-label="Settings sections" ref={tabs}>
          {groups.map(({ scope, screen: place, label, sections: entries }) => (
            <div key={scope} className="settings-tab-group" role="presentation" data-settings-scope={scope} hidden={place !== screen}>
              {label ? <span className="settings-label">{label}</span> : null}
              {entries.map(([id, text]) => (
                <button key={id} ref={id === target ? tab : undefined} type="button" role="tab" id={tabId(id)} className={`settings-tab${id === target ? " active" : ""}`}
                  aria-selected={id === target} aria-controls={panelId(id)} data-settings-tab={id} onClick={() => actions.openSection(id)}>
                  {text}{id === "pm" && pm === "blocked" ? <span className="settings-tab-mark" data-kind="error">Can&apos;t start</span> : null}</button>
              ))}
            </div>
          ))}
        </nav>}
        <div ref={scroller} className="settings-body" data-system-settings-content="">
          {groups.flatMap(({ sections: entries }) => entries).map(([id, , Section]) => (
            <section key={id} ref={id === target ? panel : undefined} id={panelId(id)} role="tabpanel" aria-labelledby={tabId(id)} data-settings-panel={id}
              className={`settings-panel${id === "issues" ? " settings-issues-panel" : ""}${id === target ? "" : " hidden"}`}>
              <Section id={`${panelId(id)}-content`} windowId={windowId} active={id === target} project={project} phone={phone} stores={stores} actions={actions} {...shared} />
            </section>
          ))}
          <SaveStatus store={stores.system} />
        </div>
      </div>
    </div>
  );
}
