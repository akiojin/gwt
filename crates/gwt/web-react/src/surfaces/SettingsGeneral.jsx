import { useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { SettingsButton, SettingsLink, SettingsSegment, SettingsSelect, SettingsSwitch } from "../components/SettingsControls.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { focusElement } from "../hosts/focus.js";
import { MountPoint } from "../hosts/MountPoint.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { pythonText } from "../../../web/setup-python.js";
import { formatClockTime } from "../../../web/time-format.js";
import { githubUse, lastUpdateText, setupCheckText, shellChoices, updateBlocker } from "./settings-texts.js";
import { say, said } from "../../../web/say.js";

const selectState = state => state;
const FRAME = { frame: true };
const LANGUAGES = [["auto", say`Auto`], ["en", "English"], ["ja", "日本語"], ["zh", "简体中文"]];
const THEMES = [["auto", say`Auto`], ["light", say`Light`], ["dark", say`Dark`]];
const OPEN_SCREENS = [["home", say`Home`], ["last", say`The last screen`]];
const UPDATE_HOURS = [["any", say`Any time`], ["night", say`At night only`]];
const themeButton = choice => ({ "data-theme-choice": choice });

// The same preference as the navigation's toggle, which owns the page-wide ids,
// so this one carries none.
function ThemeChoice({ theme }) {
  const preference = useSyncExternalStore(theme.subscribe, theme.getPreference);
  return <SettingsSegment label={say`Theme##screen`} choices={THEMES} value={preference} buttonProps={themeButton} onChoose={theme.setTheme} />;
}

// Issue #7248 AC-2: the last settled update (outcome, target, expected and
// observed version, time) and this session's last error, then what an update
// that waits is waiting for.
function UpdateState({ store, projectRoot, onOpenLog }) {
  const state = useStoreSelector(store, selectState, FRAME);
  if (!state.loaded) return null;
  const { last_apply_result: result, last_apply_error: error } = state;
  const drain = state.drains[projectRoot], blocking = drain?.blocking || [];
  return <>
    {result ? <Help data-update-last-apply-result="true" role={result.outcome === "failure" ? "alert" : undefined}>{lastUpdateText(result)}</Help> : null}
    {state.awaiting_os_restart ? <Help data-update-os-restart="true" role="status">{say`v${state.awaiting_os_restart} is installed. Restart Windows to start using it.`}</Help> : null}
    {error ? <Help data-update-last-apply-error="true" role="alert">
      {say`The update stopped: ${said(error.stage) || say`Update`} — ${said(error.reason) || say`Unknown reason`} · ${formatClockTime(error.at).text}`}</Help> : null}
    {onOpenLog && (error || result?.outcome === "failure") ? <button type="button" className="wizard-button is-compact" data-update-open-log="true"
      onClick={onOpenLog}>{say`Open update log`}</button> : null}
    {drain ? <Help>{blocking.length ? say`Version ${drain.version} waits for these to finish:` : say`Version ${drain.version} is ready. gwt updates shortly.`}</Help> : null}
    {drain ? <ul className="settings-help" aria-label={say`Update blockers`}>
      {blocking.map((blocker, index) => <li key={index}>{updateBlocker(blocker)}</li>)}
    </ul> : null}
  </>;
}

function AutoApplyUpdates({ store, onSwitch }) {
  const { loaded, auto_apply_updates_effective: effective, draft } = useStoreSelector(store, selectState);
  return <SettingsSwitch aria-label={say`Update automatically`} checked={draft ?? effective} disabled={!loaded} onSwitch={onSwitch} />;
}

// installer-and-update FR-RC6: it only matters while gwt updates by itself.
function UpdateHours({ store, onChoose }) {
  const { loaded, auto_apply_updates_effective: effective, draft, update_hours: hours, hoursDraft } = useStoreSelector(store, selectState);
  if (!loaded || !(draft ?? effective)) return null;
  return <SettingsRow title={say`When to update`} help={say`At night only means from 23:00 to 6:00. Until then an update waits, and tasks start as usual. You can still update by hand at any time.`}>
    <SettingsSelect data-update-hours aria-label={say`When to update`} choices={UPDATE_HOURS} value={hoursDraft ?? hours ?? "any"} onChoose={onChoose} />
  </SettingsRow>;
}

function UpdateCheck({ store }) {
  const { label } = useStoreSelector(store, selectState);
  return <Help data-update-check-status role="status">{said(label)}</Help>;
}

function Language({ id, store, onChoose }) {
  const { language } = useStoreSelector(store, selectState);
  return <SettingsRow title={say`Language`} labelFor={id}
    help={say`gwt's screens, the PM's replies and what the agents write. Auto follows this computer.`}>
    <SettingsSelect id={id} value={language || "auto"} choices={LANGUAGES} onChoose={onChoose} />
  </SettingsRow>;
}

function Machine({ store, save }) {
  const state = useStoreSelector(store, selectState);
  const { choices, missing } = shellChoices(state);
  return <>
    <SettingsRow title={say`When gwt opens`} help={say`What Open in browser in the gwt menu shows. If that project is closed by then, Home opens.`}>
      <SettingsSelect data-machine-setting="open-screen" aria-label={say`When gwt opens`} disabled={!state.loaded} choices={OPEN_SCREENS}
        value={state.draft.open_screen ?? state.openScreen} onChoose={value => save({ open_screen: value })} />
    </SettingsRow>
    <SettingsRow title={say`Terminal shell`} help={say`Used by the next terminal you open. Terminals and agents already running keep theirs.`}
      details={<p className="settings-help settings-row-reason" data-machine-setting="shell-note" hidden={!missing}>
        {missing ? say`${state.terminalShell} is not on this computer now, so new terminals use Automatic.` : ""}</p>}>
      <SettingsSelect data-machine-setting="shell" aria-label={say`Terminal shell`} disabled={!state.loaded} choices={choices}
        value={state.draft.terminal_shell ?? (state.terminalShell || "")} onChoose={value => save({ terminal_shell: value })} />
    </SettingsRow>
    <SettingsRow title={say`Settings folder`} help={say`Where gwt keeps its settings.`}>
      <code className="settings-value" data-machine-setting="directory">{state.settingsDirectory || say`Loading…`}</code>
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
      {field("git-name", say`Name`, "text", "name", name)}
      {field("git-email", say`Email address`, "email", "email", email)}
      <button type="submit" className="wizard-button" data-setup-part="git-save" disabled={pending}>{say`Save`}</button>
      <SettingsButton onClick={() => setForm(null)}>{say`Cancel`}</SettingsButton>
    </form>
  </>}>
    <SettingsButton data-setup-part="git-change" aria-label={say`Change the name and email address Git records`}
      hidden={!git || git.reason === "not_installed" || open} onClick={() => setForm({ name, email })}>{say`Change`}</SettingsButton>
  </SettingsRow>;
}

// GitHub limits what one computer asks in an hour. Only an open project tells
// how much that is.
function GithubUse({ issues, root }) {
  const budget = useStoreSelector(issues, state => state[root]?.status?.github_budget);
  const use = githubUse(budget);
  if (!use) return null;
  return <SettingsRow title={say`Asked GitHub in the last hour`} data-github-use=""
    help={say`GitHub allows a number of points each hour, one number for REST and one for GraphQL. When either runs out, gwt waits for the next hour.`} details={<>
      <Help data-setup-part="github-use">{use.text}</Help>
      {use.held ? <Help className="settings-help settings-row-attention">{use.held}</Help> : null}
      {use.uses.length ? <details className="settings-help"><summary>{say`What asked the most`}</summary>
        <ul className="settings-use-list">{use.uses.map(({ name, cost }) => <li key={name}><span>{name}</span><span>{cost}</span></li>)}</ul></details> : null}
    </>} />;
}

// FR-032: the state of what gwt uses.
function SetupChecks({ store, issues, root, actions }) {
  const { checks, pending, error } = useStoreSelector(store, selectState);
  const read = check => pending && !checks ? { text: say`Checking…` } : setupCheckText(check);
  const find = id => checks?.find(check => check.id === id);
  const github = read(find("github"));
  const tools = checks?.filter(check => !["github", "git", "node", "docker", "python"].includes(check.id)) || [];
  const python = find("python") && pythonText(find("python"));
  return <div className="settings-card" data-setup-checks>
    <SettingsRow title="GitHub" details={<>
      <Help data-setup-part="github" className={`settings-help${github.attention ? " settings-row-attention" : ""}`}>{github.text}</Help>
    </>}>
      <SettingsButton data-setup-part="github-sign-in" hidden={!github.signIn} onClick={() => actions.signInToGithub(github.signIn === "permission")}>
        {github.signIn === "permission" ? say`Add permission` : say`Sign in to GitHub`}</SettingsButton>
      <SettingsButton data-setup-part="check" aria-label={pending ? say`Checking… What gwt uses` : say`Check again What gwt uses`} disabled={pending} onClick={() => actions.checkSetup()}>
        {pending ? say`Checking…` : say`Check again`}</SettingsButton>
    </SettingsRow>
    <GithubUse issues={issues} root={root} />
    <GitIdentity git={find("git")} found={read(find("git"))} pending={pending} error={error} onSave={actions.checkSetup} />
    <SettingsRow title={say`Agent tools`} details={<Help data-setup-part="tools">
      {tools.length ? tools.map(check => setupCheckText(check).text).join(" · ") : read(null).text}</Help>}>
      <SettingsButton data-action="manage-agent-tools" onClick={actions.manageTools}>{say`Manage tools`}</SettingsButton>
    </SettingsRow>
    {[["node", "Node.js"], ["docker", "Docker"]].map(([id, title]) => (
      <SettingsRow key={id} title={title} details={<Help data-setup-part={id}>{read(find(id)).text}</Help>} />
    ))}
    {python ? <SettingsRow title="Python" details={<>
      <Help data-setup-part="python" className="settings-help settings-row-attention">{say`Only searching needs it.`} {python.needs} {python.next}</Help>
      <code className="settings-value" data-setup-part="python-command" hidden={!python.command}>{python.command}</code>
    </>}>
      <SettingsButton data-setup-part="python-terminal" hidden={!python.command || !actions.openTerminal} onClick={actions.openTerminal}>{say`Open a terminal`}</SettingsButton>
    </SettingsRow> : null}
    <p className="settings-status settings-card-error" data-setup-part="error" role="alert">{said(error)}</p>
  </div>;
}

export function SettingsGeneral({ id, active, project, theme, setupUrl, stores, actions, mounts }) {
  return <>
    <div className="settings-card">
      <SettingsRow title={say`Theme##screen`} help={say`Auto follows this computer's appearance.`}>
        <div className="settings-theme-control">{theme ? <ThemeChoice theme={theme} /> : null}</div>
      </SettingsRow>
      <Language id={`${id}-settings-system-language`} store={stores.system} onChoose={actions.setLanguage} />
      <MountPoint mount={mounts.projectsFolder} />
      {project.root ? <Help className="settings-help settings-card-link">{say`Where ${project.name} is now stands in its ${<SettingsLink key="link" section="issues" actions={actions}>{say`Project settings`}</SettingsLink>}.`}</Help> : null}
      <Machine store={stores.machine} save={actions.saveMachine} />
      <SettingsRow title={say`Update automatically`}
        help={say`Applies across all projects when at least one open project works without asking. Updates wait until agents finish.`}
        details={<>
          <div data-update-settings-status role="status"><UpdateState store={stores.update} projectRoot={project.root} onOpenLog={actions.openLogs} /></div>
          <UpdateCheck store={stores.updateCheck} />
        </>}>
        <SettingsButton data-action="check-for-updates" onClick={actions.checkForUpdates}>{say`Check for updates`}</SettingsButton>
        <AutoApplyUpdates store={stores.update} onSwitch={actions.setAutoApplyUpdates} />
      </SettingsRow>
      <UpdateHours store={stores.update} onChoose={actions.setUpdateHours} />
      <SettingsRow title={say`Keyboard shortcuts`} help={say`Every key you can use in gwt.`} data-settings-keyboard="">
        <SettingsButton data-action="open-shortcuts" onClick={actions.openShortcuts}>{say`View shortcuts`}</SettingsButton>
      </SettingsRow>
      <SettingsRow title={say`How to use gwt`} help={say`Answers to what people ask most.`}>
        <SettingsButton data-action="open-guide" onClick={actions.openGuide}>{say`Read`}</SettingsButton>
      </SettingsRow>
      <SettingsRow title={say`Report a gwt bug`} help={say`You see everything that is sent before it goes to the developers of gwt.`}>
        <SettingsButton data-action="report-bug" onClick={actions.reportBug}>{say`Report a bug`}</SettingsButton>
      </SettingsRow>
      {/* Issue #7731: the first-run setup stays reachable from here. */}
      <SettingsRow title={say`Review first-run setup`} help={say`Open the setup again. It shows what this computer has now.`} data-first-run-setup-review>
        <a className="wizard-button" href={setupUrl}>{say`Open the setup`}</a>
      </SettingsRow>
    </div>
    <h3 className="settings-card-title">{say`What gwt uses`}</h3>
    <SetupChecks store={stores.setup} issues={stores.issues} root={project.root} actions={actions} />
    <MountPoint mount={mounts.githubApps} active={active} keep />
  </>;
}
