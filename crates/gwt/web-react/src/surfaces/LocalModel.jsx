import { useId, useState } from "react";
import { ModelPicker, ServerTools } from "./AddAccount.jsx";
import { EnvironmentName } from "./ExecutionEnvironmentForms.jsx";

// The details of one local model (tools-and-accounts FR-015 to FR-018).
export function LocalModel({ row, model, headingRef, onNavigate, onUse, onChange }) {
  const id = useId();
  const { server } = row;
  const [name, setName] = useState(server.model || "");
  const [entering, enter] = useState(false);
  const [asking, ask] = useState(false);
  const { saving } = model;
  const change = (kind, more = {}) => onChange({ kind, id: server.id, ...more });
  return (
    <>
      <div className="exec-env__header">
        <button type="button" className="exec-env__back" onClick={() => onNavigate("environments")}>← Accounts</button>
        <h1 ref={headingRef} tabIndex={-1}>{row.name}</h1>
        <p className="exec-env__lead" data-state={row.state.kind}>{row.state.label || "Local model"}</p>
      </div>
      <EnvironmentName key={server.name} name={server.name} onSave={value => change("rename", { name: value })} />
      <section className="exec-env__detail" aria-label="Connection">
        <dl className="exec-env__facts">
          <div><dt>Address</dt><dd><code>{server.address}</code></dd></div>
          <div>
            <dt>API key</dt>
            <dd>
              {server.key_end ? <code>{`••••${server.key_end}`}</code> : "None"}
              {entering ? null : <> <button type="button" disabled={saving} onClick={() => enter(true)}>{server.key_end ? "Replace" : "Add"}</button></>}
              {server.key_end && !entering ? <> <button type="button" disabled={saving} onClick={() => change("set_key")}>Remove</button></> : null}
            </dd>
          </div>
        </dl>
        {entering ? (
          <form className="gwt-env__name" aria-label="API key" onSubmit={event => {
            event.preventDefault();
            const key = event.currentTarget.querySelector('[name="key"]').value.trim();
            if (!key) return;
            enter(false);
            change("set_key", { key });
          }}>
            <label className="exec-env__field"><span>API key</span><input type="password" name="key" autoComplete="off" spellCheck={false} required /></label>
            <button type="button" onClick={() => enter(false)}>Cancel</button>
            <button type="submit" disabled={saving}>Save</button>
          </form>
        ) : null}
        <form className="gwt-env__name" aria-label="Model" onSubmit={event => { event.preventDefault(); if (name.trim()) change("choose_model", { model: name.trim() }); }}>
          <ModelPicker id={`${id}-model`} models={server.models} value={name} onChange={setName} />
          <button type="submit" disabled={saving || !name.trim() || name.trim() === server.model}>Use this model</button>
          <button type="button" disabled={saving} onClick={() => change("refresh")}>Read the list again</button>
        </form>
        <ServerTools tools={server.tools} />
        <label className="settings-toggle">
          <input type="checkbox" className="settings-checkbox settings-switch" checked={row.on} disabled={saving} onChange={() => onUse(row.id, !row.on)} />
          <span>Use this account on this computer</span>
        </label>
        <p className="exec-env__hint">gwt does not start work with a local model by itself. Choose it when you start a task.</p>
      </section>
      <p className="exec-env__status" role="status">{saving ? "Saving…" : model.saved ? "Saved" : ""}</p>
      {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
      <div className="exec-env__actions">
        {asking ? (
          <>
            <span>gwt forgets this server and its key. The server itself is not changed.</span>
            <button type="button" onClick={() => ask(false)}>Cancel</button>
            <button type="button" className="exec-env__danger" disabled={saving} onClick={() => change("delete")}>Delete</button>
          </>
        ) : <button type="button" className="exec-env__danger" disabled={saving} onClick={() => ask(true)}>Delete…</button>}
      </div>
    </>
  );
}
