import { useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { SettingsButton, SettingsLink, SettingsSegment, SettingsSelect, SettingsSwitch } from "../components/SettingsControls.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { focusElement } from "../hosts/focus.js";
import { MountPoint } from "../hosts/MountPoint.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { pythonText } from "../../../web/setup-python.js";
import { lastUpdateText, setupCheckText, shellChoices, updateBlocker } from "./settings-texts.js";

const selectState = state => state;
const FRAME = { frame: true };
const LANGUAGES = [["auto", "Auto (OS locale)"], ["en", "English"], ["ja", "日本語"]];
const THEMES = [["auto", "Auto"], ["light", "Light"], ["dark", "Dark"]];
const OPEN_SCREENS = [["home", "Home"], ["last", "The last screen"]];
const UPDATE_HOURS = [["any", "Any time"], ["night", "At night only"]];
const themeButton = choice => ({ "data-theme-choice": choice });

// The same preference as the navigation's toggle, which owns the page-wide ids,
// so this one carries none.
function ThemeChoice({ theme }) {
  const preference = useSyncExternalStore(theme.subscribe, theme.getPreference);
  return <SettingsSegment label="Theme" choices={THEMES} value={preference} buttonProps={themeButton} onChoose={theme.setTheme} />;
}

// Issue #7248 AC-2: the last settled update (outcome, target, expected and
// observed version, time) and this session's last error, then what an update
// that waits is waiting for.
function UpdateState({ store, projectRoot, onOpenLog }) {
  const state = useStoreSelector(store, selectState, FRAME);
  if (!state.loaded) return null;
  const { auto_apply_updates: saved, last_apply_result: result, last_apply_error: error } = state;
  const drain = state.drains[projectRoot], blocking = drain?.blocking || [];
  return <>
    <Help>{`Saved: ${saved == null ? "Default (Off)" : saved ? "On" : "Off"} · Effective: ${state.auto_apply_updates_effective ? "On" : "Off"}`}</Help>
    <Help data-update-last-apply-result="true" role={result?.outcome === "failure" ? "alert" : undefined}>{lastUpdateText(result)}</Help>
    {state.awaiting_os_restart ? <Help data-update-os-restart="true" role="status">{`v${state.awaiting_os_restart} is installed. Restart Windows to start using it.`}</Help> : null}
    {error ? <Help data-update-last-apply-error="true" role="alert">
      {`Last apply error: ${error.stage || "Update"} — ${error.reason || "Unknown reason"} · ${error.at}`}</Help> : null}
    {onOpenLog && (error || result?.outcome === "failure") ? <button type="button" className="wizard-button is-compact" data-update-open-log="true"
      onClick={onOpenLog}>Open update log</button> : null}
    <Help>{drain ? `Update ${drain.version} pending · ${drain.reason || "waiting"}${blocking.length ? "" : " · waiting for quiet observations"}` : "No update pending"}</Help>
    {drain ? <ul className="settings-help" aria-label="Update blockers">
      {blocking.map((blocker, index) => <li key={index}>{updateBlocker(blocker)}</li>)}
    </ul> : null}
  </>;
}

function AutoApplyUpdates({ store, onSwitch }) {
  const { loaded, auto_apply_updates_effective: effective, draft } = useStoreSelector(store, selectState);
  return <SettingsSwitch aria-label="Auto-apply updates" checked={draft ?? effective} disabled={!loaded} onSwitch={onSwitch} />;
}

// installer-and-update FR-RC6: it only matters while gwt updates by itself.
function UpdateHours({ store, onChoose }) {
  const { loaded, auto_apply_updates_effective: effective, draft, update_hours: hours, hoursDraft } = useStoreSelector(store, selectState);
  if (!loaded || !(draft ?? effective)) return null;
  return <SettingsRow title="When to update" help="At night only means from 23:00 to 6:00. Until then an update waits, and tasks start as usual. You can still update by hand at any time.">
    <SettingsSelect data-update-hours aria-label="When to update" choices={UPDATE_HOURS} value={hoursDraft ?? hours ?? "any"} onChoose={onChoose} />
  </SettingsRow>;
}

function UpdateCheck({ store }) {
  const { label } = useStoreSelector(store, selectState);
  return <Help data-update-check-status role="status">{label}</Help>;
}

function Language({ id, store, onChoose }) {
  const { language } = useStoreSelector(store, selectState);
  return <SettingsRow title="Output Language" labelFor={id}
    help="Used for narrative outputs (work summaries and messages between agents). Settings UI text and gwtd subcommands stay English.">
    <SettingsSelect id={id} value={language || "auto"} choices={LANGUAGES} onChoose={onChoose} />
  </SettingsRow>;
}

function Machine({ store, save }) {
  const state = useStoreSelector(store, selectState);
  const { choices, missing } = shellChoices(state);
  return <>
    <SettingsRow title="When gwt opens" help="What Open in browser in the gwt menu shows. If that project is closed by then, Home opens.">
      <SettingsSelect data-machine-setting="open-screen" aria-label="When gwt opens" disabled={!state.loaded} choices={OPEN_SCREENS}
        value={state.draft.open_screen ?? state.openScreen} onChoose={value => save({ open_screen: value })} />
    </SettingsRow>
    <SettingsRow title="Terminal shell" help="Used by the next terminal you open. Terminals and agents already running keep theirs."
      details={<p className="settings-help settings-row-reason" data-machine-setting="shell-note" hidden={!missing}>
        {missing ? `${state.terminalShell} is not on this computer now, so new terminals use Automatic.` : ""}</p>}>
      <SettingsSelect data-machine-setting="shell" aria-label="Terminal shell" disabled={!state.loaded} choices={choices}
        value={state.draft.terminal_shell ?? (state.terminalShell || "")} onChoose={value => save({ terminal_shell: value })} />
    </SettingsRow>
    <SettingsRow title="Settings folder" help="Where gwt keeps its settings.">
      <code className="settings-value" data-machine-setting="directory">{state.settingsDirectory || "Loading…"}</code>
    </SettingsRow>
  </>;
}

function GitIdentity({ git, found, pending, error, onSave }) {
  const [form, setForm] = useState(null);
  const first = useRef(null);
  const open = form !== null;
  useLayoutEffect(() => { if (open) focusElement(first.current); }, [open]);
  // The form leaves once Git records what was sent.
  const saved = form?.sent && !pending && !error && git?.state === "ready" && git.account === form.sent.name && git.email === form.sent.email;
  if (saved) setForm(null);
  const { name, email } = form || { name: git?.account || "", email: git?.email || "" };
  const field = (part, label, type, key, value) => <label className="settings-inline-field">{label}
    <input ref={key === "name" ? first : undefined} type={type} className="settings-input" required data-setup-part={part} value={value}
      onChange={event => { const typed = event.target.value; setForm(form => ({ ...form, sent: null, [key]: typed })); }} /></label>;
  return <SettingsRow title="Git" details={<>
    <Help data-setup-part="git" className={`settings-help${found.attention ? " settings-row-attention" : ""}`}>{found.text}</Help>
    <form className="settings-inline-form" data-setup-part="git-form" hidden={!open} onSubmit={event => {
      event.preventDefault();
      const sent = { name: name.trim(), email: email.trim() };
      setForm({ name, email, sent });
      onSave(sent);
    }}>
      {field("git-name", "Name", "text", "name", name)}
      {field("git-email", "Email address", "email", "email", email)}
      <button type="submit" className="wizard-button" data-setup-part="git-save" disabled={pending}>Save</button>
      <SettingsButton onClick={() => setForm(null)}>Cancel</SettingsButton>
    </form>
  </>}>
    <SettingsButton data-setup-part="git-change" aria-label="Change the name and email address Git records"
      hidden={!git || git.reason === "not_installed" || open} onClick={() => setForm({ name, email })}>Change</SettingsButton>
  </SettingsRow>;
}

// FR-032: the state of what gwt uses.
function SetupChecks({ store, actions }) {
  const { checks, pending, error } = useStoreSelector(store, selectState);
  const read = check => pending && !checks ? { text: "Checking…" } : setupCheckText(check);
  const find = id => checks?.find(check => check.id === id);
  const github = read(find("github"));
  const tools = checks?.filter(check => !["github", "git", "node", "docker", "python"].includes(check.id)) || [];
  const python = find("python") && pythonText(find("python"));
  return <div className="settings-card" data-setup-checks>
    <SettingsRow title="GitHub" details={<>
      <Help data-setup-part="github" className={`settings-help${github.attention ? " settings-row-attention" : ""}`}>{github.text}</Help>
      <code className="settings-value" data-setup-part="github-command" hidden={!github.command}>{github.command || ""}</code>
    </>}>
      <SettingsButton data-setup-part="github-terminal" hidden={!github.command || !actions.openTerminal} onClick={actions.openTerminal}>Open a terminal</SettingsButton>
      <SettingsButton data-setup-part="check" aria-label="Check what gwt uses again" disabled={pending} onClick={() => actions.checkSetup()}>
        {pending ? "Checking…" : "Check again"}</SettingsButton>
    </SettingsRow>
    <GitIdentity git={find("git")} found={read(find("git"))} pending={pending} error={error} onSave={actions.checkSetup} />
    <SettingsRow title="Agent tools" details={<Help data-setup-part="tools">
      {tools.length ? tools.map(check => setupCheckText(check).text).join(" · ") : read(null).text}</Help>}>
      <SettingsButton data-action="manage-agent-tools" onClick={actions.manageTools}>Manage tools</SettingsButton>
    </SettingsRow>
    {[["node", "Node.js"], ["docker", "Docker"]].map(([id, title]) => (
      <SettingsRow key={id} title={title} details={<Help data-setup-part={id}>{read(find(id)).text}</Help>} />
    ))}
    {python ? <SettingsRow title="Python" details={<>
      <Help data-setup-part="python" className="settings-help settings-row-attention">Only searching needs it. {python.needs} {python.next}</Help>
      <code className="settings-value" data-setup-part="python-command" hidden={!python.command}>{python.command}</code>
    </>}>
      <SettingsButton data-setup-part="python-terminal" hidden={!python.command || !actions.openTerminal} onClick={actions.openTerminal}>Open a terminal</SettingsButton>
    </SettingsRow> : null}
    <p className="settings-status settings-card-error" data-setup-part="error" role="alert">{error}</p>
  </div>;
}

export function SettingsGeneral({ id, active, project, theme, setupUrl, stores, actions, mounts }) {
  return <>
    <div className="settings-card">
      <SettingsRow title="Theme" help="Auto follows this computer's appearance.">
        <div className="settings-theme-control">{theme ? <ThemeChoice theme={theme} /> : null}</div>
      </SettingsRow>
      <Language id={`${id}-settings-system-language`} store={stores.system} onChoose={actions.setLanguage} />
      <MountPoint mount={mounts.projectsFolder} />
      {project.root ? <Help className="settings-help settings-card-link">Where {project.name} is now stands in its <SettingsLink section="issues" actions={actions}>Project settings</SettingsLink>.</Help> : null}
      <Machine store={stores.machine} save={actions.saveMachine} />
      <SettingsRow title="Auto-apply updates"
        help="Applies across all projects when at least one open project works without asking. Updates wait until agents finish."
        details={<>
          <div data-update-settings-status role="status"><UpdateState store={stores.update} projectRoot={project.root} onOpenLog={actions.openLogs} /></div>
          <UpdateCheck store={stores.updateCheck} />
        </>}>
        <SettingsButton data-action="check-for-updates" onClick={actions.checkForUpdates}>Check for updates</SettingsButton>
        <AutoApplyUpdates store={stores.update} onSwitch={actions.setAutoApplyUpdates} />
      </SettingsRow>
      <UpdateHours store={stores.update} onChoose={actions.setUpdateHours} />
      <SettingsRow title="Keyboard shortcuts" help="Every key you can use in gwt." data-settings-keyboard="">
        <SettingsButton data-action="open-shortcuts" onClick={actions.openShortcuts}>View shortcuts</SettingsButton>
      </SettingsRow>
      <SettingsRow title="How to use gwt" help="Answers to what people ask most.">
        <SettingsButton data-action="open-guide" onClick={actions.openGuide}>Read</SettingsButton>
      </SettingsRow>
      <SettingsRow title="Report a gwt bug" help="You see everything that is sent before it goes to the developers of gwt.">
        <SettingsButton data-action="report-bug" onClick={actions.reportBug}>Report a bug</SettingsButton>
      </SettingsRow>
      {/* Issue #7731: the first-run setup stays reachable from here. */}
      <SettingsRow title="Review first-run setup" help="Open the setup again. It shows what this computer has now." data-first-run-setup-review>
        <a className="wizard-button" href={setupUrl}>Open the setup</a>
      </SettingsRow>
    </div>
    <h3 className="settings-card-title">What gwt uses</h3>
    <SetupChecks store={stores.setup} actions={actions} />
    <MountPoint mount={mounts.githubApps} active={active} keep />
  </>;
}
