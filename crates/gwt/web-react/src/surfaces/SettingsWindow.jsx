import { useLayoutEffect, useRef } from "react";
import { ToolNavigation } from "../components/ToolNavigation.jsx";
import { Help } from "../components/SettingsRow.jsx";
import { DrawnBy, MountPoint } from "../hosts/MountPoint.jsx";
import { revealSection, revealTab } from "../hosts/settings-section.js";
import { useControlExplanations } from "../hosts/useControlExplanations.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { SettingsGeneral } from "./SettingsGeneral.jsx";
import { SettingsBoard, SettingsMeasurement, SettingsSystem, SettingsWork } from "./SettingsMachine.jsx";
import { SettingsProject } from "./SettingsProject.jsx";
import { AgentBackends, CustomAgents, SupportedAgents } from "./SettingsTools.jsx";

const selectState = state => state;
const TOOL_SECTIONS = { "supported-agents": "tools", hooks: "hooks" };

// SPEC settings-and-profiles FR-024: the tabs of Settings, in this order. The
// first group is this computer; the others stay reachable here until their own
// screens replace them.
const GROUPS = [
  { scope: "machine", sections: [
    ["general", "General", SettingsGeneral],
    ["pm", "PM", ({ mounts }) => <MountPoint mount={mounts.projectManager} />],
    ["work", "Work", SettingsWork],
    // Nothing of an environment variable is read before the tab opens.
    ["environment", "Environment variables", ({ active, mounts }) => <MountPoint className="react-island" mount={mounts.environmentSets} active={active} keep />],
    ["board", "Notifications & Board", SettingsBoard],
    ["metrics", "Measurement", SettingsMeasurement],
    ["system", "System", SettingsSystem],
  ] },
  { scope: "tools", label: "Agents and tools", sections: [
    ["supported-agents", "Supported Agents", SupportedAgents],
    // Built-in backend profiles stay apart from External CLI agents (FR-099).
    ["custom-agents", "Custom Agents", CustomAgents],
    ["agent-backends", "Agent Backends", AgentBackends],
    ["usage", "Usage & Limits", ({ mounts }) => <MountPoint className="react-island" mount={mounts.usage} />],
  ] },
  { scope: "project", sections: [
    ["issues", "This project", SettingsProject],
    ["team", "Team", ({ active, project, mounts }) => (project.root
      ? <MountPoint className="react-island" mount={mounts.team} active={active} /> : <Help>Open a project first.</Help>)],
    ["hooks", "Hook Center", HookCenterPanel],
  ] },
];

function HookCenterPanel({ project, stores, mounts }) {
  const state = useStoreSelector(stores.hooks, selectState, { frame: true })[project.root];
  return <DrawnBy className="react-island" draw={mounts.drawHooks} value={state} />;
}

function SaveStatus({ store }) {
  const { statusMessage, statusKind } = useStoreSelector(store, selectState);
  return <p className="settings-status settings-save-status" data-role="system-settings-status" role="status" data-kind={statusKind || undefined}>{statusMessage || ""}</p>;
}

// The settings of this computer, of the agents' tools and of the open project.
// Every panel is there from the start; the section that is open shows.
export function SettingsWindow({ windowId, title, project, surfaceOwner, section: sections, stores, actions, ...shared }) {
  const { target, focus } = useStoreSelector(sections, selectState);
  const root = useRef(null), scroller = useRef(null), panel = useRef(null), tab = useRef(null);
  useControlExplanations(root, `settings-control-explanation-${windowId}`);
  useLayoutEffect(() => revealTab(tab.current), [target]);
  useLayoutEffect(() => { if (focus) revealSection(panel.current, surfaceOwner === "pm" ? scroller.current : null); }, [focus]);
  const tabId = id => `settings-${windowId}-tab-${id}`, panelId = id => `settings-${windowId}-panel-${id}`;
  return (
    <div ref={root} className="settings-root" data-settings-section={target} data-settings-project-root={project.root} onMouseDown={actions.pressed}>
      <ToolNavigation current={TOOL_SECTIONS[target]} actions={actions.tools} />
      <header className="settings-toolbar"><h2 className="settings-heading">{title}</h2></header>
      <div className="settings-layout">
        <nav className="settings-tabs" role="tablist" aria-label="Settings sections">
          {GROUPS.map(({ scope, label = scope === "project" ? `Project settings · ${project.name}` : null, sections: entries }) => (
            <div key={scope} className="settings-tab-group" role="presentation" data-settings-scope={scope}>
              {label ? <span className="settings-label">{label}</span> : null}
              {entries.map(([id, text]) => (
                <button key={id} ref={id === target ? tab : undefined} type="button" role="tab" id={tabId(id)} className={`settings-tab${id === target ? " active" : ""}`}
                  aria-selected={id === target} aria-controls={panelId(id)} data-settings-tab={id} onClick={() => actions.openSection(id)}>{text}</button>
              ))}
            </div>
          ))}
        </nav>
        <div ref={scroller} className="settings-body" data-system-settings-content="">
          {GROUPS.flatMap(({ sections: entries }) => entries).map(([id, , Section]) => (
            <section key={id} ref={id === target ? panel : undefined} id={panelId(id)} role="tabpanel" aria-labelledby={tabId(id)} data-settings-panel={id}
              className={`settings-panel${id === "issues" ? " settings-issues-panel" : ""}${id === target ? "" : " hidden"}`}>
              <Section id={`${panelId(id)}-content`} windowId={windowId} active={id === target} project={project} stores={stores} actions={actions} {...shared} />
            </section>
          ))}
          <SaveStatus store={stores.system} />
        </div>
      </div>
    </div>
  );
}
