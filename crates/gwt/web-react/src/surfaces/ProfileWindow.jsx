import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { focusWithoutScroll } from "../hosts/focus.js";
import { useSecretInput } from "../hosts/secret-input.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { assignedText } from "./settings-texts.js";
import { say } from "../../../web/say.js";

// SPEC profile-window FR-027: shown in place of every value until Show.
const HIDDEN_VALUE = "••••••••";

const setsText = count => (count === 1 ? say`1 set` : say`${count} sets`);
const variablesText = count => (count === 1 ? say`1 variable` : say`${count} variables`);

const nameOf = entry => entry.key.trim();

function Button({ label, action, className = "", children, ...rest }) {
  return <button type="button" className={`wizard-button is-compact${className}`} aria-label={label}
    data-action={action} {...rest}>{children}</button>;
}

function Status({ state }) {
  const { error, saving, loading, snapshot } = state;
  const text = error
    || (saving && say`Saving environment variable set…`)
    || (loading && say`Loading environment variable sets…`)
    || say`For this computer's own work: ${snapshot?.active_profile || "default"} · ${setsText(snapshot?.profiles?.length || 0)}`;
  const tone = error ? " error" : loading || saving ? " info" : "";
  return <div className={`profile-status${tone}`} role="status">{text}</div>;
}

// A save starts when a click on one of these buttons leaves a field, and a
// button it disabled would lose that click. Only other requests disable them.
function SetRow({ profile, selected, waiting, actions }) {
  const { name, description, env_vars: variables, disabled_env: notPassed } = profile;
  return <div className={`profile-row${selected ? " selected" : ""}`} data-profile={name}>
    <button type="button" className="profile-row-select" aria-current={selected ? "true" : undefined}
      onClick={() => actions.selectSet(name)}>
      <span className="profile-row-header">
        <span className="profile-row-title">{name}</span>
        {profile.is_active && <span className="profile-chip active">{say`For this computer's own work`}</span>}
        {profile.is_default && <span className="profile-chip">{say`Built-in`}</span>}
      </span>
      {description && <span className="profile-row-copy">{description}</span>}
      <span className="profile-row-meta">{[
        variablesText(variables.length),
        say`${notPassed.length} not passed`,
        assignedText(profile),
      ].join(" · ")}</span>
    </button>
    <div className="profile-row-actions">
      {!profile.is_active && <Button action="activate-profile" label={say`Use ${name} for this computer's own work`}
        disabled={waiting} onClick={() => actions.activateSet(name)}>{say`Use for own work`}</Button>}
      {!profile.is_default && <Button action="delete-profile" label={say`Delete ${name}`}
        disabled={waiting || Boolean(profile.is_active)}
        title={profile.is_active ? say`Choose another set for this computer's own work before deleting this one.` : undefined}
        onClick={() => actions.deleteSet(name)}>{say`Delete`}</Button>}
    </div>
  </div>;
}

function SetList({ state, actions }) {
  const { snapshot, loading, saving, selectedProfile, newSetName } = state;
  const profiles = snapshot?.profiles || [];
  return <div className="profile-card profile-list-pane">
    <p className="profile-group-help">{say`Group variables under a name and pass them to agents. Each project can use its own set. One of them is for this computer's own work: the Project Managers, and checking, installing and updating the tools.`}</p>
    <div className="profile-list">
      {!loading && !profiles.length && <p className="profile-empty-copy">{say`No environment variable sets yet. Name one below to start.`}</p>}
      {profiles.map(profile => <SetRow key={profile.name} profile={profile} selected={profile.name === selectedProfile}
        waiting={loading && !saving} actions={actions} />)}
    </div>
    <form className="profile-inline-form profile-new-set" onSubmit={event => { event.preventDefault(); actions.createSet(); }}>
      <input type="text" autoComplete="off" placeholder={say`New set name`} aria-label={say`Name of the new environment variable set`}
        value={newSetName} onChange={event => actions.typeNewSet(event.target.value)} />
      <Button type="submit" action="new-profile" label={say`New environment variable set`} disabled={!newSetName.trim()}>{say`Add set`}</Button>
    </form>
  </div>;
}

function Group({ title, help, children }) {
  return <section className="profile-group">
    <h3 className="profile-group-title">{title}</h3>
    {help && <p className="profile-group-help">{help}</p>}
    {children}
  </section>;
}

function KeyCell({ name, note }) {
  return <div className="profile-env-name">
    <div className="profile-env-key" title={name}>{name}</div>
    {note && <div className="profile-env-note">{note}</div>}
  </div>;
}

// The value stays out of titles and accessible names, so nothing but the
// shown field holds it.
function RevealButton({ name, shown, onToggle }) {
  const label = name ? shown ? say`Hide the value of ${name}` : say`Show the value of ${name}`
    : shown ? say`Hide the value of the new variable` : say`Show the value of the new variable`;
  return <Button action="toggle-value" label={label}
    aria-pressed={Boolean(shown)} onClick={onToggle}>{shown ? say`Hide` : say`Show`}</Button>;
}

// A row whose value this set decides: one of the computer's variables, or an
// added one, whose name can be edited.
function VariableRow({ row, entry, actions, valueRef, onRemove }) {
  const name = nameOf(entry);
  const fromComputer = row.kind === "os";
  const input = useSecretInput(entry.value);
  useLayoutEffect(() => valueRef(entry.id, input.current), [valueRef, entry.id, input]);
  return <div className="profile-env-row is-override" data-env-kind={row.kind} data-env-key={name}>
    {fromComputer ? <KeyCell name={name} note={say`Replaces this computer's value`} />
      : <input type="text" placeholder="KEY" autoComplete="off" spellCheck={false} aria-label={say`Environment variable key`}
        aria-invalid={entry.keyTaken} value={entry.typedKey ?? entry.key}
        onChange={event => actions.typeKey(row, event.target.value)} onBlur={actions.flush} />}
    <input ref={input} type={entry.shown ? "text" : "password"} autoComplete="off" spellCheck={false}
      placeholder={entry.untouched ? say`Not saved until you type a value` : say`Empty value`}
      aria-label={name ? say`Set value for ${name}` : say`Set value for the new variable`}
      onChange={event => actions.typeValue(entry.id, event.target.value)} onBlur={actions.flush} />
    <div className="profile-env-actions">
      <RevealButton name={name} shown={entry.shown} onToggle={() => actions.toggleValue(entry.id)} />
      <Button action="remove-variable" onClick={() => onRemove(entry.id)}
        label={fromComputer ? say`Use this computer's value for ${name} again` : name ? say`Remove ${name}` : say`Remove the new variable`}>
        {fromComputer ? say`Reset` : say`Remove`}</Button>
    </div>
  </div>;
}

function NotPassedGroup({ state, actions, nameRef, onChanged }) {
  const { rows, draft, notPassedName } = state;
  const name = notPassedName.trim();
  const taken = name !== "" && [...draft.envVars.map(nameOf), ...draft.disabledEnv].includes(name);
  return <Group title={say`Not passed`} help={say`Agents and terminals start without these variables of this computer.`}>
    <div className="profile-env-list">
      {rows.notPassed.map(({ kind, key }) => <div key={key} className="profile-env-row is-disabled" data-env-kind={kind} data-env-key={key}>
        <KeyCell name={key} note={kind === "os" ? "" : say`This computer has no such variable now`} />
        <div className="profile-env-actions">
          <Button action="pass-variable" label={say`Pass ${key} again`}
            onClick={() => { actions.passVariable(key); onChanged(); }}>{say`Pass again`}</Button>
        </div>
      </div>)}
      {!rows.notPassed.length && <p className="profile-empty-copy">{say`Every variable of this computer is passed.`}</p>}
    </div>
    <form className="profile-inline-form" onSubmit={event => {
      event.preventDefault();
      if (!name || taken) return;
      actions.addNotPassed();
      onChanged();
    }}>
      <input ref={nameRef} className="profile-not-passed-name" type="text" placeholder="KEY" autoComplete="off" spellCheck={false}
        aria-label={say`Name of a variable not to pass`} aria-invalid={name ? taken : undefined}
        value={notPassedName} onChange={event => actions.typeNotPassed(event.target.value)} />
      <Button type="submit" label={say`Add to the variables not passed`} disabled={!name || taken}>{say`Add`}</Button>
    </form>
  </Group>;
}

// Rows, and with them the values, enter the page only while it is open.
function ComputerGroup({ state, actions, summaryRef, onSet, onSkip }) {
  const { computerOpen, shownComputerValues, rows: { computer } } = state;
  const [sought, seek] = useState("");
  const words = sought.trim().toLowerCase();
  const found = words ? computer.filter(({ key }) => key.toLowerCase().includes(words)) : computer;
  return <details className="profile-group profile-computer" open={computerOpen}
    onToggle={event => actions.openComputer(event.currentTarget.open)}>
    <summary ref={summaryRef} className="profile-group-title">{say`From this computer · ${variablesText(computer.length)}`}</summary>
    <p className="profile-group-help">{say`Passed as they are, unless this set gives them a value or leaves them out.`}</p>
    {computerOpen && computer.length > 8 ? <input type="search" className="profile-computer-search" autoComplete="off" spellCheck={false} placeholder={say`Find by name`}
      aria-label={say`Find a variable of this computer by its name`} value={sought} onChange={event => seek(event.target.value)} /> : null}
    <div className="profile-env-list">
      {computerOpen && words && !found.length ? <p className="profile-empty-copy">{say`No variable of this computer has that in its name.`}</p> : null}
      {computerOpen && found.map(({ key, value }) => {
        const shown = shownComputerValues.includes(key);
        return <div key={key} className="profile-env-row is-use_os" data-env-kind="os" data-env-key={key}>
          <KeyCell name={key} />
          <div className="profile-env-os-value">{shown ? value : HIDDEN_VALUE}</div>
          <div className="profile-env-actions">
            <RevealButton name={key} shown={shown} onToggle={() => actions.toggleComputerValue(key)} />
            <Button action="set-value" label={say`Set a value for ${key}`} onClick={() => onSet(key)}>{say`Set a value`}</Button>
            <Button action="skip-variable" label={say`Don't pass ${key}`} onClick={() => onSkip(key)}>{say`Don't pass`}</Button>
          </div>
        </div>;
      })}
    </div>
  </details>;
}

// The store commits before an action returns, so the keyboard can move to
// what the action just put on the page.
function Editor({ state, actions }) {
  const { draft, rows, selectedProfile } = state;
  const values = useRef(new Map());
  const valueRef = useRef((id, node) => {
    values.current.set(id, node);
    return () => { values.current.delete(id); };
  }).current;
  const addRef = useRef(null);
  const notPassedRef = useRef(null);
  const summaryRef = useRef(null);
  useEffect(() => () => actions.setEditing(false), [actions]);
  const entries = new Map(draft.envVars.map(entry => [entry.id, entry]));
  return <>
    <Group title={say`Name and description`}>
      <div className="profile-fields">
        <label className="profile-field"><span>{say`Name`}</span>
          <input type="text" value={draft.name} onChange={event => actions.edit({ name: event.target.value })} onBlur={actions.flush} />
        </label>
        <label className="profile-field"><span>{say`Description`}</span>
          <textarea className="profile-textarea" rows={1} value={draft.description}
            onChange={event => actions.edit({ description: event.target.value })} onBlur={actions.flush} />
        </label>
      </div>
    </Group>
    <Group title={say`Variables in "${selectedProfile}"`}>
      <div className="profile-env-list">
        {rows.variables.map(row => <VariableRow key={row.id} row={row} entry={entries.get(row.id)} actions={actions} valueRef={valueRef}
          onRemove={id => { actions.removeVariable(id); focusWithoutScroll(addRef.current); }} />)}
        {!rows.variables.length && <p className="profile-empty-copy">{say`No variables in this set.`}</p>}
      </div>
      <button ref={addRef} type="button" className="wizard-button is-compact profile-env-add-row"
        onClick={actions.addVariable}>{say`+ Add variable`}</button>
    </Group>
    <NotPassedGroup state={state} actions={actions} nameRef={notPassedRef} onChanged={() => focusWithoutScroll(notPassedRef.current)} />
    <ComputerGroup state={state} actions={actions} summaryRef={summaryRef}
      onSet={key => focusWithoutScroll(values.current.get(actions.setComputerValue(key)))}
      onSkip={key => { actions.skipVariable(key); focusWithoutScroll(summaryRef.current); }} />
    <p className="profile-group-help">{say`Changes apply to the next session that starts.`}</p>
  </>;
}

export function ProfileWindow({ store, select, actions }) {
  const state = useStoreSelector(store, select);
  return <div className="profile-root" onMouseDown={actions.focusWindow}
    onFocus={event => actions.setEditing(["INPUT", "TEXTAREA"].includes(event.target.tagName))}
    onBlur={() => actions.setEditing(false)}>
    <div className="profile-head">
      <div className="knowledge-heading" role="heading" aria-level={3}>{say`Environment variables`}</div>
      <Status state={state} />
      <button type="button" className="icon-button" data-action="refresh-profile" aria-label={say`Refresh environment variable sets`}
        onClick={event => { event.stopPropagation(); actions.refresh(); }}>↻</button>
    </div>
    <SetList state={state} actions={actions} />
    <div className="profile-card profile-editor-pane">
      {state.draft && <Editor key={state.draft.id} state={state} actions={actions} />}
    </div>
  </div>;
}
