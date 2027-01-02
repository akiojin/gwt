import { createRef, useRef, useState } from "react";
import { say } from "../../../web/say.js";

function cloneModeArgs(modeArgs) {
  if (!modeArgs) return modeArgs;
  return {
    normal: [...(modeArgs.normal || [])],
    continue: [...(modeArgs.continue || [])],
    resume: [...(modeArgs.resume || [])],
  };
}

function makeRow(id, name = "", value = "") {
  return { id, name, value, nameRef: createRef(), valueRef: createRef() };
}

function initialRows(env) {
  const entries = Object.entries(env || {});
  if (!entries.length) entries.push(["", ""]);
  return entries.map(([name, value], id) => makeRow(id, name, value));
}

export function CustomAgentEnvEditor({ agent, onSave, onCancel }) {
  const [rows, setRows] = useState(() => initialRows(agent.env));
  const nextId = useRef(rows.length);

  function add() {
    const id = nextId.current++;
    setRows(previous => [...previous, makeRow(id)]);
  }

  function save() {
    const env = {};
    for (const { nameRef, valueRef } of rows) {
      const key = nameRef.current.value.trim();
      if (key) env[key] = valueRef.current.value;
    }
    onSave({
      ...agent,
      default_args: [...(agent.default_args || [])],
      mode_args: cloneModeArgs(agent.mode_args),
      skip_permissions_args: [...(agent.skip_permissions_args || [])],
      env,
    });
  }

  return <section className="custom-agent-env-editor" data-role="custom-agent-env-editor" data-agent-id={agent.id}>
    <h3 className="custom-agent-env-title">{say`Environment`}</h3>
    <div className="custom-agent-env-rows" data-role="custom-agent-env-rows">
      {rows.map(({ id, name, value, nameRef, valueRef }) => (
        <div key={id} className="custom-agent-env-row" data-role="custom-agent-env-row">
          <input className="custom-agent-env-input" data-role="custom-agent-env-key" aria-label={say`Environment key`}
            placeholder="KEY" ref={nameRef} defaultValue={name} />
          <input className="custom-agent-env-input" data-role="custom-agent-env-value" aria-label={say`Environment value`}
            placeholder={say`value`} ref={valueRef} defaultValue={value} />
          <button type="button" className="icon-button custom-agent-env-remove" data-role="custom-agent-env-remove"
            aria-label={say`Remove environment row`} onClick={() => setRows(previous => previous.filter(row => row.id !== id))}>×</button>
        </div>
      ))}
    </div>
    <div className="custom-agent-env-actions">
      <button type="button" className="wizard-button custom-agent-env-add" data-role="custom-agent-env-add"
        aria-label={say`Add environment row`} onClick={add}>{say`+ Env`}</button>
      <button type="button" className="wizard-button custom-agent-env-save" data-role="custom-agent-env-save"
        aria-label={say`Save environment changes`} onClick={save}>{say`Save`}</button>
      <button type="button" className="wizard-button custom-agent-env-cancel" data-role="custom-agent-env-cancel"
        aria-label={say`Cancel environment editing`} onClick={() => onCancel()}>{say`Cancel`}</button>
    </div>
  </section>;
}
