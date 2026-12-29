import { useId, useState } from "react";
import { CopilotTokenFields, submitCopilot } from "./AccountPool.jsx";
import { LaterProjects } from "./ExecutionEnvironmentForms.jsx";

// Adding an account (tools-and-accounts FR-005): first whose it is, then how
// it is used there. Every choice comes from the backend; one that is not
// available stays visible, disabled, with its reason.

// tools-and-accounts FR-034: a local model is never used without a choice.
export const CHOSEN_ONLY = "gwt does not start work with it by itself. Choose it under Account when you start an agent.";
const KEEPS_KEY = "gwt keeps the key in the credential store of this computer. The screen shows only its last 4 characters.";

function Makers({ choices, onPick }) {
  return (
    <div className="gwt-env__choices gwt-account__makers">
      {choices.map(choice => (
        <button key={choice.id} type="button" data-maker={choice.id} disabled={Boolean(choice.blockedReason)} onClick={() => onPick(choice.id)}>
          <span className="gwt-account__maker">{choice.maker ? `${choice.maker} ` : ""}<b>{choice.product}</b></span>
          <span>{choice.blockedReason || (choice.id === "local" ? "A server on this computer or your network. It costs nothing."
            : choice.ways.map(way => way.label).join(" or "))}</span>
          <span className="gwt-account__maker-tool">{choice.toolName}</span>
        </button>
      ))}
    </div>
  );
}

function Key({ label, required = true, hint, onChange }) {
  return (
    <>
      <label className="exec-env__field">
        <span>{label}</span>
        <input type="password" name="key" autoComplete="off" spellCheck={false} required={required} onChange={onChange} />
      </label>
      <p className="exec-env__hint">{hint}</p>
    </>
  );
}

// What the server answered: its models, and the tools that can use it.
export function ModelPicker({ id, label = "Model", models, value, onChange, unlisted = "This server does not list its models. Type the name it uses." }) {
  return (
    <label className="exec-env__field">
      <span>{label}</span>
      {models?.length ? (
        <select name="model" value={value} required onChange={event => onChange(event.target.value)}>
          <option value="">Choose a model</option>
          {(value && !models.includes(value) ? [value, ...models] : models).map(model => <option key={model} value={model}>{model}</option>)}
        </select>
      ) : (
        <input type="text" name="model" value={value} required autoComplete="off" spellCheck={false} aria-describedby={id} onChange={event => onChange(event.target.value)} />
      )}
      {models?.length ? null : <small id={id}>{unlisted}</small>}
    </label>
  );
}

export function ServerTools({ tools }) {
  if (!tools.length) return <p className="exec-env__reason">No tool of gwt can use this server: it speaks none of the APIs they need.</p>;
  return <p className="exec-env__hint">{`Tools that can use it: ${tools.map(tool => (tool.installed ? tool.name : `${tool.name} (not installed)`)).join(", ")}.`}</p>;
}

// How gwt uses the key of another company (tools-and-accounts FR-040 to
// FR-044): what it costs, with which model, and where the work goes. `on` is
// left out while the key is not saved. Only GLM stands in for Claude and Codex
// (launch-resolver FR-029).
export function CompanyUse({ service, billing, startsWith = [], on = null }) {
  const sent = `When a task moves here from another account, it goes on in a new conversation with a model of ${service}, and what the task sends goes to ${service}.`;
  return (
    <div className="exec-env__hint gwt-account__use" data-billing={billing || "unknown"}>
      {billing === "plan" ? <p>This key belongs to a plan with a fixed price. gwt uses it by itself, like your other accounts.</p> : (
        <p data-paid>
          {billing === "per_use" ? <b>{`Each use costs money: ${service} bills you for what gwt uses with it.`}</b> : <b>gwt does not know yet whether each use of this key costs money.</b>}
          {on === false ? " gwt uses it by itself only after you turn it on." : " gwt uses it by itself, but only when no plan has room."}
        </p>
      )}
      <p>{startsWith.length ? `Work that gwt starts by itself uses ${startsWith.join(" or ")}, and only for small tasks. ${service === "Z.ai" ? "While every Claude and Codex account is at its limit, it does ordinary tasks too. " : ""}Design tasks and the Project Manager do not use this account. ${sent}`
        : "gwt cannot tell how strong these models are, so it does not start work with them by itself. Choose this account under Account when you start an agent."}</p>
    </div>
  );
}

// A company that does not say how a key is paid: then the person does.
function Billing({ service, value, onChange }) {
  const name = useId();
  return (
    <fieldset className="exec-env__field gwt-account__billing">
      <legend>{`${service} does not tell gwt how this key is paid. Which is it?`}</legend>
      <label><input type="radio" name={name} required checked={value === "plan"} onChange={() => onChange("plan")} /> <span>It belongs to a plan with a fixed price</span></label>
      <label><input type="radio" name={name} required checked={value === "per_use"} onChange={() => onChange("per_use")} /> <span>Each use costs money</span></label>
    </fieldset>
  );
}

// gwt picks the model of its own work by how strong it is.
export const BY_HAND = "Model when you start an agent yourself";

export const unlistedBy = service => `${service} did not list its models, so gwt cannot tell whether it accepts this key. Type the name of a model.`;

// The key of another company: gwt knows the address, so it asks for none.
function CompanyFields({ company, service, look, onLook, onForgetLook }) {
  const id = useId();
  const [typed, setTyped] = useState(false);
  const [model, setModel] = useState("");
  const [told, tell] = useState(null);
  const found = look?.found;
  const billing = found?.billing || told;
  const check = event => onLook({ company, key: event.currentTarget.closest("form").querySelector('[name="key"]').value.trim() });
  return (
    <>
      <Key label={`${service} API key`} hint={KEEPS_KEY} onChange={event => { setTyped(Boolean(event.target.value.trim())); setModel(""); tell(null); onForgetLook(); }} />
      <div className="exec-env__actions">
        <button type="button" disabled={!typed || look?.checking} onClick={check}>{look?.checking ? "Checking…" : "Check the key"}</button>
        <span role="status">{found?.models?.length ? `${service} accepts this key` : ""}</span>
      </div>
      {look?.error ? <p className="exec-env__error" role="alert">{look.error}</p> : null}
      {found ? (
        <>
          <ModelPicker id={`${id}-model`} label={BY_HAND} models={found.models} value={model} onChange={setModel} unlisted={unlistedBy(service)} />
          <ServerTools tools={found.tools} />
          {found.billing ? null : <Billing service={service} value={told} onChange={tell} />}
          {billing ? <CompanyUse service={service} billing={billing} startsWith={found.starts_with} /> : null}
        </>
      ) : null}
    </>
  );
}

function LocalFields({ look, onLook, onForgetLook }) {
  const id = useId();
  const [address, setAddress] = useState("");
  const [model, setModel] = useState("");
  const found = look?.found;
  const check = event => {
    const key = event.currentTarget.closest("form").querySelector('[name="key"]').value.trim();
    setModel("");
    onLook({ address: address.trim(), key });
  };
  return (
    <>
      <label className="exec-env__field">
        <span>Address</span>
        <input type="url" name="address" value={address} placeholder="http://localhost:11434" required autoComplete="off" spellCheck={false}
          onChange={event => { setAddress(event.target.value); onForgetLook(); }} />
      </label>
      <div onInput={onForgetLook}><Key label="API key (only if the server asks for one)" required={false} hint={KEEPS_KEY} /></div>
      <div className="exec-env__actions">
        <button type="button" disabled={!/^https?:\/\/\S+/.test(address.trim()) || look?.checking} onClick={check}>{look?.checking ? "Checking…" : "Check the connection"}</button>
        <span role="status">{found ? "Connected" : ""}</span>
      </div>
      {look?.error ? <p className="exec-env__error" role="alert">{look.error}</p> : null}
      {found ? (
        <>
          {found.sends_in_clear ? <p className="exec-env__reason">This connection is not encrypted. A key and the work sent to this server can be read on the way.</p> : null}
          <ModelPicker id={`${id}-model`} models={found.models} value={model} onChange={setModel} />
          <ServerTools tools={found.tools} />
        </>
      ) : null}
    </>
  );
}

export function AddAccount({ model, tool = null, headingRef, actions }) {
  const id = useId();
  const [picked, pick] = useState(() => (model.choices || []).find(item => tool && item.tool === tool && !item.blockedReason)?.id ?? null);
  const [chosen, choose] = useState(null);
  const choices = model.choices || [];
  const choice = choices.find(item => item.id === picked) || null;
  const way = choice ? choice.ways.find(item => item.kind === chosen) || choice.ways[0] : null;
  const back = () => { pick(null); choose(null); actions.onForgetLook(); };
  const submit = event => {
    event.preventDefault();
    if (!way || model.saving) return;
    const form = event.currentTarget;
    const field = name => form.querySelector(`[name="${name}"]`)?.value.trim() || "";
    const billing = form.querySelector("[data-billing]")?.dataset.billing;
    if (way.kind === "sign_in") actions.onSignIn(choice.tool);
    else if (way.kind === "token") submitCopilot(form, (login, token) => actions.onSaveCopilot(null, login, token));
    else if (way.kind === "api_key") actions.onSaveApiKey(choice.tool, field("key"));
    else if (model.look?.found) actions.onAddServer({ ...(choice.company ? { company: choice.company } : { address: field("address") }), model: field("model"), ...(billing && { billing }), ...(field("key") && { key: field("key") }) });
  };
  const looks = way?.kind === "local" || way?.kind === "company";
  const ready = way && !way.refusal && (!looks || Boolean(model.look?.found));
  return (
    <>
      <div className="exec-env__header">
        <button type="button" className="exec-env__back" onClick={() => actions.onNavigate("environments")}>← Accounts</button>
        <h1 ref={headingRef} tabIndex={-1}>{choice ? choice.id === "local" ? "Add a local model" : `Add ${/^[aeiou]/i.test(choice.maker || choice.product) ? "an" : "a"} ${[choice.maker, choice.product].filter(Boolean).join(" ")} account` : "Add account"}</h1>
        <p className="exec-env__lead">{choice?.toolName ? `Used by ${choice.toolName}.` : choice ? "Connects to a model that runs on this computer or your network." : "Choose the plan or the model to use."}</p>
      </div>
      {!model.loaded ? <p className="exec-env__hint" role="status">Loading…</p> : null}
      {!choice ? <Makers choices={choices} onPick={pick} /> : (
        <form className="gwt-env__form" aria-label="Add account" key={`${choice.id}:${way.kind}`} onSubmit={submit}>
          <button type="button" className="exec-env__back" onClick={back}>← Choose another</button>
          {choice.ways.length > 1 ? (
            <div className="gwt-account__ways" role="group" aria-label="How to use it">
              {choice.ways.map(item => <button key={item.kind} type="button" aria-pressed={item === way} onClick={() => choose(item.kind)}>{item.label}</button>)}
            </div>
          ) : null}
          {way.refusal ? <p className="exec-env__reason">{way.refusal}</p>
            : way.kind === "sign_in" ? <p className="exec-env__hint">{`gwt opens the sign-in of ${choice.toolName}. It uses the plan you have with ${choice.maker || choice.product}.`}</p>
              : way.kind === "token" ? <CopilotTokenFields />
                : way.kind === "api_key" ? (
                  <>
                    <p>{`${way.service} bills you for what gwt uses with it.`}</p>
                    <Key label={`${way.service} API key`} hint={KEEPS_KEY} />
                  </>
                ) : way.kind === "company" ? (
                  <CompanyFields company={choice.company} service={way.service} look={model.look} onLook={actions.onLook} onForgetLook={actions.onForgetLook} />
                ) : <LocalFields look={model.look} onLook={actions.onLook} onForgetLook={actions.onForgetLook} />}
          {choice.note ? <p className="exec-env__hint">{choice.note}</p> : null}
          {way.kind === "local" ? null : <LaterProjects projects={model.laterProjects || []} />}
          {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
          <div className="exec-env__actions">
            <button type="button" onClick={() => actions.onNavigate("environments")}>Cancel</button>
            <button type="submit" className="exec-env__primary" disabled={!ready || model.saving} aria-describedby={looks && !ready ? `${id}-why` : undefined}>
              {way.kind === "sign_in" ? "Start sign-in" : model.saving ? "Adding…" : "Add"}
            </button>
          </div>
          {looks && !ready ? <p className="exec-env__reason" id={`${id}-why`}>{way.kind === "local" ? "Check the connection first." : "Check the key first."}</p> : null}
        </form>
      )}
    </>
  );
}
