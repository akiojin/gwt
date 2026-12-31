import { useId, useState } from "react";
import { BY_HAND, CompanyUse, ModelPicker, ServerTools, unlistedBy } from "./AddAccount.jsx";
import { EnvironmentName } from "./ExecutionEnvironmentForms.jsx";

// Which tasks gwt gives a local model by itself (tools-and-accounts FR-057 and
// FR-058). Only the person knows how strong the model is.
function OwnWork({ value = "asked", disabled, onChange }) {
  const id = useId();
  return (
    <>
      <label className="exec-env__field">
        <span>Tasks gwt gives it by itself</span>
        <select name="own_work" value={value} disabled={disabled} aria-describedby={id} onChange={event => onChange(event.target.value)}>
          <option value="asked">None. I choose it when I start an agent</option>
          <option value="level_1">Easy tasks (Level 1)</option>
          <option value="level_2">Level 1 and 2</option>
          <option value="level_3">Every level</option>
        </select>
      </label>
      <p className="exec-env__hint" id={id}>
        {value === "asked" ? "Choose it under Account when you start an agent."
          : "The Project Manager does not use it, and it reviews work only when nothing else can. While its server does not answer, these tasks go to your other plans, never to an account that is billed for each use."}
      </p>
    </>
  );
}

// The details of one local model (tools-and-accounts FR-015 to FR-018), or of
// a key of another company (FR-034), which has no address and keeps its key.
export function LocalModel({ row, model, headingRef, onNavigate, onUse, onChange, children }) {
  const id = useId();
  const { server } = row;
  const { company } = server;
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
        <p className="exec-env__lead" data-state={row.state.kind}>{server.not_ready || server.stopped || (company ? `API key of ${company.name}` : "Local model")}</p>
      </div>
      <EnvironmentName key={server.name} name={server.name} onSave={value => change("rename", { name: value })} />
      <section className="exec-env__detail" aria-label="Connection">
        <dl className="exec-env__facts">
          {company ? null : <div><dt>Address</dt><dd><code>{server.address}</code></dd></div>}
          <div>
            <dt>API key</dt>
            <dd>
              {server.key_end ? <code>{`••••${server.key_end}`}</code> : "None"}
              {entering ? null : <> <button type="button" disabled={saving} onClick={() => enter(true)}>{server.key_end ? "Replace" : "Add"}</button></>}
              {server.key_end && !entering && !company ? <> <button type="button" disabled={saving} onClick={() => change("set_key")}>Remove</button></> : null}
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
          <ModelPicker id={`${id}-model`} models={server.models} value={name} onChange={setName} {...(company && { label: BY_HAND, unlisted: unlistedBy(company.name) })} />
          <button type="submit" disabled={saving || !name.trim() || name.trim() === server.model}>Use this model</button>
          <button type="button" disabled={saving} onClick={() => change("refresh")}>Read the list again</button>
        </form>
        <ServerTools tools={server.tools} />
        <label className="settings-toggle">
          <input type="checkbox" className="settings-checkbox settings-switch" checked={row.on} disabled={saving} onChange={() => onUse(row.id, !row.on)} />
          <span>Use this account on this computer</span>
        </label>
        {company ? <CompanyUse service={company.name} startsWith={server.starts_with} />
          : <OwnWork value={server.own_work} disabled={saving} onChange={own_work => change("choose_own_work", { own_work })} />}
      </section>
      {children}
      <p className="exec-env__status" role="status">{saving ? "Saving…" : model.saved ? "Saved" : ""}</p>
      {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
      <div className="exec-env__actions">
        {asking ? (
          <>
            <span>{company ? `gwt forgets this key. It stays valid at ${company.name} until you delete it there.` : "gwt forgets this server and its key. The server itself is not changed."}</span>
            <button type="button" onClick={() => ask(false)}>Cancel</button>
            <button type="button" className="exec-env__danger" disabled={saving} onClick={() => change("delete")}>Delete</button>
          </>
        ) : <button type="button" className="exec-env__danger" disabled={saving} onClick={() => ask(true)}>Delete…</button>}
      </div>
    </>
  );
}
