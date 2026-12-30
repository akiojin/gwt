import { useState } from "react";

// Issue #7741 (SPEC #7007 items 77-82): adding an execution environment and
// what can be changed on one. Every choice comes from the backend; one that
// is not available stays visible, disabled, with its reason.

// Every project that takes new ones starts using this one at once
// (runtime-environment-model FR-021), so it is said before it is added.
export function LaterProjects({ projects }) {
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

// The other tools on one account's plan. A tool that may not use it stays
// listed with the reason.
export function SharedTools({ account, choices = [], sharing, saving, onOpen, onAdd }) {
  if (!account || (!choices.length && !sharing.length)) return null;
  return (
    <section className="exec-env__detail" aria-label="Other tools on this plan">
      <h2>Other tools on this plan</h2>
      <ul className="gwt-env__choices gwt-account__tools">
        {sharing.map(item => (
          <li key={item.id}>
            <span><b>{item.toolName}</b></span>
            <button type="button" aria-label={`Details for ${item.toolName}`} onClick={() => onOpen(item.id)}>Details</button>
          </li>
        ))}
        {choices.map(item => (
          <li key={item.tool} data-blocked={item.blockedReason ? "" : undefined}>
            <span><b>{item.toolName}</b>{item.blockedReason || item.note ? <span>{item.blockedReason || item.note}</span> : null}</span>
            {item.blockedReason ? null : (
              <button type="button" aria-label={`Use this plan in ${item.toolName}`} disabled={saving} onClick={() => onAdd({ account_id: account.id, via_tool: item.tool, name: item.name })}>Use here</button>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}

// `automatic` is what stands there until the person gives a name.
export function EnvironmentName({ name, automatic = null, onSave }) {
  const [value, setValue] = useState(name);
  const next = value.trim();
  return (
    <form className="gwt-env__name" aria-label="Name" onSubmit={event => { event.preventDefault(); if (next && next !== name) onSave(next); }}>
      <label className="exec-env__field">
        <span>Name</span>
        <input type="text" value={value} placeholder={automatic || undefined} onChange={event => setValue(event.target.value)} />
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

const PLACES = { Host: "this computer", Docker: "Docker" };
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
        For the tasks that gwt starts by itself. When you start one by hand, you choose there.
        Whether they run on this computer or in Docker is chosen for each project, in its settings.
      </p>
      {runtime.runtime_target ? (
        <>
          <p className="exec-env__hint" data-runs-on-earlier="">{`Saved here earlier: runs on ${PLACES[runtime.runtime_target] || runtime.runtime_target}. It still applies in the projects that have not chosen.`}</p>
          <button type="button" onClick={() => onSave({ runtime_target: null })}>Clear saved place</button>
        </>
      ) : null}
      {select("Windows shell", "windows_shell", WINDOWS_SHELLS, !shellSupported)}
      <p className="exec-env__hint">
        {shellSupported ? "Windows shell is used when a task runs on this computer itself. Not set keeps what each project saved earlier, or the default shell." : "Windows shell can be changed only on Windows."}
      </p>
    </section>
  );
}

// Issue #4777: a model, Skip permissions and Fast mode are not set here. One
// saved here earlier is named and can only be cleared.
export function EnvironmentRuntime({ environment, model, onSave }) {
  const runtime = environment.runtime || {};
  const savedEarlier = [runtime.model && `Model ${runtime.model}`, runtime.skip_permissions && "Skip permissions", runtime.fast_mode && "Fast mode"].filter(Boolean);
  if (!savedEarlier.length) return null;
  return (
    <section aria-label="Runtime options">
      <h3>Saved options</h3>
      <p className="exec-env__hint">
        gwt chooses the model and the speed now. These were saved here earlier and still apply to the tasks that start here.
      </p>
      <p className="exec-env__hint">
        {[
          `Saved here earlier: ${savedEarlier.join(", ")}.`,
          runtime.model && "The saved model is used instead of the one gwt would choose.",
          runtime.skip_permissions && "Skip permissions counts only when gwt starts the task by itself.",
        ].filter(Boolean).join(" ")}
      </p>
      <button type="button" disabled={model.saving} onClick={() => onSave({ model: null, skip_permissions: false, fast_mode: false })}>Clear saved options</button>
    </section>
  );
}
