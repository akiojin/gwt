import { useId, useState } from "react";
import { BY_HAND, CHOSEN_ONLY, CompanyUse, ModelPicker, ServerTools, unlistedBy } from "./AddAccount.jsx";
import { AddedOnPhone, EnvironmentName } from "./ExecutionEnvironmentForms.jsx";
import { say, said } from "../../../web/say.js";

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
        <button type="button" className="exec-env__back" onClick={() => onNavigate("environments")}>{say`← Accounts`}</button>
        <h1 ref={headingRef} tabIndex={-1}>{row.name}</h1>
        <p className="exec-env__lead" data-state={row.state.kind}>{said(server.not_ready) || (company ? say`API key of ${company.name}` : say`Local model`)}</p>
      </div>
      <EnvironmentName key={server.name} name={server.name} onSave={value => change("rename", { name: value })} />
      <section className="exec-env__detail" aria-label={say`Connection`}>
        <dl className="exec-env__facts">
          {company ? null : <div><dt>{say`Address`}</dt><dd><code>{server.address}</code></dd></div>}
          <div>
            <dt>{say`API key`}</dt>
            <dd>
              {server.key_end ? <code>{`••••${server.key_end}`}</code> : say`None`}
              {entering ? null : <> <button type="button" disabled={saving} onClick={() => enter(true)}>{server.key_end ? say`Replace` : say`Add`}</button></>}
              {server.key_end && !entering && !company ? <> <button type="button" disabled={saving} onClick={() => change("set_key")}>{say`Remove`}</button></> : null}
            </dd>
          </div>
        </dl>
        <AddedOnPhone added={server.added_on_phone} />
        {entering ? (
          <form className="gwt-env__name" aria-label={say`API key`} onSubmit={event => {
            event.preventDefault();
            const key = event.currentTarget.querySelector('[name="key"]').value.trim();
            if (!key) return;
            enter(false);
            change("set_key", { key });
          }}>
            <label className="exec-env__field"><span>{say`API key`}</span><input type="password" name="key" autoComplete="off" spellCheck={false} required /></label>
            <button type="button" onClick={() => enter(false)}>{say`Cancel`}</button>
            <button type="submit" disabled={saving}>{say`Save`}</button>
          </form>
        ) : null}
        <form className="gwt-env__name" aria-label={say`Model`} onSubmit={event => { event.preventDefault(); if (name.trim()) change("choose_model", { model: name.trim() }); }}>
          <ModelPicker id={`${id}-model`} models={server.models} value={name} onChange={setName} {...(company && { label: BY_HAND, unlisted: unlistedBy(company.name) })} />
          <button type="submit" disabled={saving || !name.trim() || name.trim() === server.model}>{say`Use this model`}</button>
          <button type="button" disabled={saving} onClick={() => change("refresh")}>{say`Read the list again`}</button>
        </form>
        <ServerTools tools={server.tools} />
        <label className="settings-toggle">
          <input type="checkbox" className="settings-checkbox settings-switch" checked={row.on} disabled={saving} onChange={() => onUse(row.id, !row.on)} />
          <span>{say`Use this account on this computer`}</span>
        </label>
        {company ? <CompanyUse service={company.name} startsWith={server.starts_with} /> : <p className="exec-env__hint">{CHOSEN_ONLY}</p>}
      </section>
      {children}
      <p className="exec-env__status" role="status">{saving ? say`Saving…` : model.saved ? say`Saved` : ""}</p>
      {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
      <div className="exec-env__actions">
        {asking ? (
          <>
            <span>{company ? say`gwt forgets this key. It stays valid at ${company.name} until you delete it there.` : say`gwt forgets this server and its key. The server itself is not changed.`}</span>
            <button type="button" onClick={() => ask(false)}>{say`Cancel`}</button>
            <button type="button" className="exec-env__danger" disabled={saving} onClick={() => change("delete")}>{say`Delete`}</button>
          </>
        ) : <button type="button" className="exec-env__danger" disabled={saving} onClick={() => ask(true)}>{say`Delete…`}</button>}
      </div>
    </>
  );
}
