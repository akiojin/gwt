import { useEffect, useId, useState } from "react";
import { CopilotTokenFields, submitCopilot } from "./AccountPool.jsx";

// Issue #7741 (SPEC #7007 items 77-82): adding an execution environment and
// what can be changed on one. Every choice comes from the backend; one that
// is not available stays visible, disabled, with its reason.

function Choice({ name, checked, label, hint, reason, onPick }) {
  return (
    <label className="gwt-env__choice" data-blocked={reason ? "" : undefined}>
      <input type="radio" name={name} checked={checked} disabled={Boolean(reason)} onChange={onPick} />
      <span><b>{label}</b>{reason || hint ? <span>{reason || hint}</span> : null}</span>
    </label>
  );
}

// Every project that takes new ones starts using this one at once
// (runtime-environment-model FR-021), so it is said before it is added.
function LaterProjects({ projects }) {
  if (!projects.length) return null;
  return (
    <div className="exec-env__hint exec-env__later" data-later-projects>
      <p>{projects.length === 1 ? "1 project will use it as soon as you add it:" : `${projects.length} projects will use it as soon as you add it:`}</p>
      <ul>
        {projects.map(project => (
          <li key={project.id}>{project.url ? <a href={project.url} target="_blank" rel="noopener">{project.title}</a> : project.title}</li>
        ))}
      </ul>
      <p>What a project uses is set in its settings.</p>
    </div>
  );
}

// Tool first, then what it connects to, the same two steps for every tool.
export function AddEnvironment({ model, headingRef, onNavigate, onAdd, onSignIn, onSaveCopilot }) {
  const id = useId();
  const [toolId, setToolId] = useState(null);
  const [chosen, choose] = useState(null);
  const [name, setName] = useState(null);
  const tools = model.choices || [];
  const tool = tools.find(item => item.id === toolId) || null;
  const usable = (tool?.connections || []).filter(item => !item.blockedReason);
  const connection = usable.find(item => item.id === chosen) || (usable.length === 1 ? usable[0] : null);
  const copilot = tool?.id === "gh" && connection?.kind === "sign_in";
  const label = connection?.kind === "account" ? "Add" : copilot ? "Save sign-in" : "Start sign-in";
  return (
    <>
      <div className="exec-env__header">
        <button type="button" className="exec-env__back" onClick={() => onNavigate("environments")}>← Execution environments</button>
        <h1 ref={headingRef} tabIndex={-1}>Add an execution environment</h1>
        <p className="exec-env__lead">Choose a tool, then what it connects to.</p>
      </div>
      {!model.loaded ? <p className="exec-env__hint" role="status">Loading tools…</p> : null}
      <form className="gwt-env__form" aria-label="Add an execution environment" onSubmit={event => {
        event.preventDefault();
        if (!connection || model.saving) return;
        if (connection.kind === "account") onAdd({ account_id: connection.accountId, via_tool: tool.id, name: (name ?? connection.name).trim() || null });
        else if (copilot) submitCopilot(event.currentTarget, (login, token) => onSaveCopilot(null, login, token));
        else onSignIn(tool.id);
      }}>
        <fieldset>
          <legend>Tool</legend>
          <div className="gwt-env__choices">
            {tools.map(item => {
              // One reason for every connection is the tool's own; several are read per connection.
              const reasons = new Set(item.connections.map(option => option.blockedReason));
              return <Choice key={item.id} name={`${id}-tool`} checked={tool?.id === item.id} label={item.name}
                hint={reasons.has(null) ? item.note : "Nothing else can be connected now. Choose it to see why."}
                reason={reasons.size === 1 ? [...reasons][0] : null} onPick={() => { setToolId(item.id); choose(null); setName(null); }} />;
            })}
          </div>
        </fieldset>
        {tool ? (
          <fieldset>
            <legend>{`Connect ${tool.name} to`}</legend>
            <div className="gwt-env__choices">
              {tool.connections.map(item => (
                <Choice key={item.id} name={`${id}-connection`} checked={connection?.id === item.id} label={item.label} hint={item.hint}
                  reason={item.blockedReason} onPick={() => { choose(item.id); setName(null); }} />
              ))}
            </div>
          </fieldset>
        ) : null}
        {connection?.kind === "account" ? (
          <>
            <label className="exec-env__field">
              <span>Name</span>
              <input type="text" value={name ?? connection.name} onChange={event => setName(event.target.value)} />
            </label>
            <p className="exec-env__hint">{`Sign in to this plan in ${tool.name} itself. gwt reads its settings and does not change them.`}</p>
          </>
        ) : copilot ? <CopilotTokenFields /> : null}
        {connection ? <LaterProjects projects={(model.laterProjects || []).filter(project => connection.kind === "sign_in" || !project.signInsOnly)} /> : null}
        {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
        <div className="exec-env__actions">
          <button type="button" onClick={() => onNavigate("environments")}>Cancel</button>
          <button type="submit" className="exec-env__primary" disabled={!connection || model.saving}>{label}</button>
        </div>
        {connection ? null : <p className="exec-env__reason">{tool ? "Choose what it connects to." : "Choose a tool."}</p>}
      </form>
    </>
  );
}

export function EnvironmentName({ name, onSave }) {
  const [value, setValue] = useState(name);
  const next = value.trim();
  return (
    <form className="gwt-env__name" aria-label="Name" onSubmit={event => { event.preventDefault(); if (next && next !== name) onSave(next); }}>
      <label className="exec-env__field">
        <span>Name</span>
        <input type="text" value={value} onChange={event => setValue(event.target.value)} />
      </label>
      <button type="submit" disabled={!next || next === name}>Rename</button>
    </form>
  );
}

export function ToolSettings({ environment }) {
  const settings = environment.toolSettings || { values: [] };
  return (
    <section className="exec-env__detail" aria-label="Current settings">
      <h2>{`Current settings (read from ${environment.via})`}</h2>
      {settings.values.length === 0 ? (
        <p className="exec-env__hint">No provider or model is set in its settings file yet.</p>
      ) : (
        <dl className="exec-env__facts">
          {settings.values.map(setting => (
            <div key={setting.label}><dt>{setting.label}</dt><dd>{setting.value}</dd></div>
          ))}
        </dl>
      )}
      <p className="exec-env__hint">
        {environment.readOnlyReason}
        {settings.path ? <>{" File: "}<code>{settings.path}</code></> : null}
      </p>
    </section>
  );
}

const RUNS_ON = [["", "Not set"], ["Host", "Host"], ["Docker", "Docker"]];
const WINDOWS_SHELLS = [
  ["", "Not set"], ["command_prompt", "Command Prompt"],
  ["windows_power_shell", "Windows PowerShell"], ["power_shell_7", "PowerShell 7"],
];

// Issue #4777: gwt decides these, so they are set here for every tool.
export function WhereItRuns({ runtime, shellSupported, onSave }) {
  const select = (label, key, options, disabled) => (
    <label className="exec-env__field">
      <span>{label}</span>
      <select value={runtime[key] || ""} disabled={disabled} onChange={event => onSave({ [key]: event.target.value || null })}>
        {options.map(([value, text]) => <option key={value} value={value}>{text}</option>)}
      </select>
    </label>
  );
  return (
    <section aria-label="Where it runs">
      <h3>Where it runs</h3>
      <p className="exec-env__hint">
        These apply only when Issues starts an agent here. Launch Agent keeps its own choices.
      </p>
      {select("Runs on", "runtime_target", RUNS_ON, false)}
      <p className="exec-env__hint">
        An agent&apos;s own Runtime overrides Runs on. A project without a Docker setup runs on the host.
        Not set keeps what each project saved earlier; without a saved choice, the agent runs on the host in the default shell.
      </p>
      {select("Windows shell", "windows_shell", WINDOWS_SHELLS, !shellSupported)}
      <p className="exec-env__hint">
        {shellSupported ? "Windows shell is used when the agent runs on the host." : "Windows shell can be changed only on Windows."}
      </p>
    </section>
  );
}

// The Project Manager chooses the level for each piece of work and gwt the
// model. A model saved here narrows this environment to that one.
export function EnvironmentRuntime({ environment, model, onSave }) {
  const runtime = environment.runtime || {};
  const listId = useId();
  const [modelName, setModelName] = useState(runtime.model || "");
  // Another window may have saved; follow the saved values when they change.
  useEffect(() => { setModelName(runtime.model || ""); }, [environment.id, runtime.model]);
  // The wizard's empty Default row is represented by clearing this editable field.
  const choices = (model.definitions?.model_choices?.[environment.viaTool] || []).filter(row => row.value);
  const saveModel = () => {
    const next = modelName.trim();
    if (next !== (runtime.model || "")) onSave({ model: next || null });
  };
  // Issue #4777: these moved to the agent. One saved here earlier can be cleared.
  const savedEarlier = [runtime.skip_permissions && "Skip permissions", runtime.fast_mode && "Fast mode"].filter(Boolean);
  return (
    <section aria-label="Runtime options">
      <h3>Only one model</h3>
      <label className="exec-env__field">
        <span>Model</span>
        <input type="text" list={choices.length ? listId : undefined} value={modelName} placeholder="Chosen by gwt"
          onChange={event => setModelName(event.target.value)} onBlur={saveModel}
          onKeyDown={event => { if (event.key === "Enter") saveModel(); }} />
      </label>
      {choices.length > 0 ? (
        <datalist id={listId}>{choices.map(row => <option key={row.value} value={row.value} label={row.label} />)}</datalist>
      ) : null}
      <p className="exec-env__hint">
        Runtime options apply only when Issues starts an agent here, or when you assign an agent to an Issue in Launch Agent.
      </p>
      <p className="exec-env__hint">Leave this empty in most cases, so that gwt can choose the model.</p>
      {savedEarlier.length > 0 ? (
        <>
          <p className="exec-env__hint">
            {[
              `Saved here earlier: ${savedEarlier.join(", ")}.`,
              runtime.skip_permissions && "Skip permissions counts only when Issues starts an agent here.",
              runtime.fast_mode && "An agent's own Speed overrides Fast mode.",
            ].filter(Boolean).join(" ")}
          </p>
          <button type="button" disabled={model.saving} onClick={() => onSave({ skip_permissions: false, fast_mode: false })}>Clear saved options</button>
        </>
      ) : null}
    </section>
  );
}
