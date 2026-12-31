import { useId, useState } from "react";
import { CopilotTokenFields, submitCopilot } from "./AccountPool.jsx";
import { LaterProjects } from "./ExecutionEnvironmentForms.jsx";
import { say } from "../../../web/say.js";

// Adding an account (tools-and-accounts FR-005): first whose it is, then how
// it is used there. Every choice comes from the backend; one that is not
// available stays visible, disabled, with its reason.

// tools-and-accounts FR-034: a local model is never used without a choice.
export const CHOSEN_ONLY = say`gwt does not start work with it by itself. Choose it under Account when you start an agent.`;
const KEEPS_KEY = say`gwt keeps the key in the credential store of this computer. The screen shows only its last 4 characters.`;

// "a or b", in the order they come.
const anyOf = names => names.reduce((list, name) => say`${list} or ${name}`);

function Makers({ choices, onPick }) {
  return (
    <div className="gwt-env__choices gwt-account__makers">
      {choices.map(choice => (
        <button key={choice.id} type="button" data-maker={choice.id} disabled={Boolean(choice.blockedReason)} onClick={() => onPick(choice.id)}>
          <span className="gwt-account__maker">{choice.maker ? `${choice.maker} ` : ""}<b>{choice.product}</b></span>
          <span>{choice.blockedReason || (choice.id === "local" ? say`A server on this computer or your network. It costs nothing.`
            : anyOf(choice.ways.map(way => way.label)))}</span>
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
export function ModelPicker({ id, label = say`Model`, models, value, onChange, unlisted = say`This server does not list its models. Type the name it uses.` }) {
  return (
    <label className="exec-env__field">
      <span>{label}</span>
      {models?.length ? (
        <select name="model" value={value} required onChange={event => onChange(event.target.value)}>
          <option value="">{say`Choose a model`}</option>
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
  if (!tools.length) return <p className="exec-env__reason">{say`No tool of gwt can use this server: it speaks none of the APIs they need.`}</p>;
  return <p className="exec-env__hint">{say`Tools that can use it: ${tools.map(tool => (tool.installed ? tool.name : say`${tool.name} (not installed)`)).join(", ")}.`}</p>;
}

// What a person who adds a key has to know (tools-and-accounts FR-043).
const USED_BY_ITSELF = say`gwt uses this account by itself, also when your other accounts reach their limits.`;

// How gwt uses the key of another company (tools-and-accounts FR-042 and
// FR-046): with which model, and where the work goes.
export function CompanyUse({ service, startsWith = [] }) {
  const sent = say`When a task moves here from another account, it goes on in a new conversation with a model of ${service}, and what the task sends goes to ${service}.`;
  const uses = startsWith.length > 1 ? say`Work that gwt starts by itself uses ${anyOf(startsWith)}, on tasks these models are strong enough for. The Project Manager does not use this account.`
    : say`Work that gwt starts by itself uses ${startsWith[0]}, on tasks it is strong enough for. The Project Manager does not use this account.`;
  return (
    <p className="exec-env__hint">{startsWith.length ? `${uses} ${sent}`
      : say`gwt cannot tell how strong these models are, so it does not start work with them by itself. Choose this account under Account when you start an agent.`}</p>
  );
}

// gwt picks the model of its own work by how strong it is.
export const BY_HAND = say`Model when you start an agent yourself`;

export const unlistedBy = service => say`${service} did not list its models, so gwt cannot tell whether it accepts this key. Type the name of a model.`;

// The key of another company: gwt knows the address, so it asks for none.
function CompanyFields({ company, service, look, onLook, onForgetLook }) {
  const id = useId();
  const [typed, setTyped] = useState(false);
  const [model, setModel] = useState("");
  const found = look?.found;
  const check = event => onLook({ company, key: event.currentTarget.closest("form").querySelector('[name="key"]').value.trim() });
  return (
    <>
      <Key label={say`${service} API key`} hint={KEEPS_KEY} onChange={event => { setTyped(Boolean(event.target.value.trim())); setModel(""); onForgetLook(); }} />
      <div className="exec-env__actions">
        <button type="button" disabled={!typed || look?.checking} onClick={check}>{look?.checking ? say`Checking…` : say`Check the key`}</button>
        <span role="status">{found?.models?.length ? say`${service} accepts this key` : ""}</span>
      </div>
      {look?.error ? <p className="exec-env__error" role="alert">{look.error}</p> : null}
      {found ? (
        <>
          <ModelPicker id={`${id}-model`} label={BY_HAND} models={found.models} value={model} onChange={setModel} unlisted={unlistedBy(service)} />
          <ServerTools tools={found.tools} />
          {found.starts_with?.length ? <p className="exec-env__hint">{USED_BY_ITSELF}</p> : null}
          <CompanyUse service={service} startsWith={found.starts_with} />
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
        <span>{say`Address`}</span>
        <input type="url" name="address" value={address} placeholder="http://localhost:11434" required autoComplete="off" spellCheck={false}
          onChange={event => { setAddress(event.target.value); onForgetLook(); }} />
      </label>
      <div onInput={onForgetLook}><Key label={say`API key (only if the server asks for one)`} required={false} hint={KEEPS_KEY} /></div>
      <div className="exec-env__actions">
        <button type="button" disabled={!/^https?:\/\/\S+/.test(address.trim()) || look?.checking} onClick={check}>{look?.checking ? say`Checking…` : say`Check the connection`}</button>
        <span role="status">{found ? say`Connected` : ""}</span>
      </div>
      {look?.error ? <p className="exec-env__error" role="alert">{look.error}</p> : null}
      {found ? (
        <>
          {found.sends_in_clear ? <p className="exec-env__reason">{say`This connection is not encrypted. A key and the work sent to this server can be read on the way.`}</p> : null}
          <ModelPicker id={`${id}-model`} models={found.models} value={model} onChange={setModel} />
          <ServerTools tools={found.tools} />
        </>
      ) : null}
    </>
  );
}

function addTitle(choice) {
  if (!choice) return say`Add account`;
  if (choice.id === "local") return say`Add a local model`;
  const account = [choice.maker, choice.product].filter(Boolean).join(" ");
  return /^[aeiou]/i.test(account) ? say`Add an ${account} account` : say`Add a ${account} account`;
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
    if (way.kind === "sign_in") actions.onSignIn(choice.tool);
    else if (way.kind === "token") submitCopilot(form, (login, token) => actions.onSaveCopilot(null, login, token));
    else if (way.kind === "api_key") actions.onSaveApiKey(choice.tool, field("key"));
    else if (model.look?.found) actions.onAddServer({ ...(choice.company ? { company: choice.company } : { address: field("address") }), model: field("model"), ...(field("key") && { key: field("key") }) });
  };
  const looks = way?.kind === "local" || way?.kind === "company";
  const ready = way && !way.refusal && (!looks || Boolean(model.look?.found));
  return (
    <>
      <div className="exec-env__header">
        <button type="button" className="exec-env__back" onClick={() => actions.onNavigate("environments")}>{say`← Accounts`}</button>
        <h1 ref={headingRef} tabIndex={-1}>{addTitle(choice)}</h1>
        <p className="exec-env__lead">{choice?.toolName ? say`Used by ${choice.toolName}.` : choice ? say`Connects to a model that runs on this computer or your network.` : say`Choose the plan or the model to use.`}</p>
      </div>
      {!model.loaded ? <p className="exec-env__hint" role="status">{say`Loading…`}</p> : null}
      {!choice ? <Makers choices={choices} onPick={pick} /> : (
        <form className="gwt-env__form" aria-label={say`Add account`} key={`${choice.id}:${way.kind}`} onSubmit={submit}>
          <button type="button" className="exec-env__back" onClick={back}>{say`← Choose another`}</button>
          {choice.ways.length > 1 ? (
            <div className="gwt-account__ways" role="group" aria-label={say`How to use it`}>
              {choice.ways.map(item => <button key={item.kind} type="button" aria-pressed={item === way} onClick={() => choose(item.kind)}>{item.label}</button>)}
            </div>
          ) : null}
          {way.refusal ? <p className="exec-env__reason">{way.refusal}</p>
            : way.kind === "sign_in" ? <p className="exec-env__hint">{say`gwt opens the sign-in of ${choice.toolName}. It uses the plan you have with ${choice.maker || choice.product}.`}</p>
              : way.kind === "token" ? <CopilotTokenFields />
                : way.kind === "api_key" ? (
                  <>
                    <p>{USED_BY_ITSELF}</p>
                    <Key label={say`${way.service} API key`} hint={KEEPS_KEY} />
                  </>
                ) : way.kind === "company" ? (
                  <CompanyFields company={choice.company} service={way.service} look={model.look} onLook={actions.onLook} onForgetLook={actions.onForgetLook} />
                ) : <LocalFields look={model.look} onLook={actions.onLook} onForgetLook={actions.onForgetLook} />}
          {choice.note ? <p className="exec-env__hint">{choice.note}</p> : null}
          {way.kind === "local" ? null : <LaterProjects projects={model.laterProjects || []} />}
          {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
          <div className="exec-env__actions">
            <button type="button" onClick={() => actions.onNavigate("environments")}>{say`Cancel`}</button>
            <button type="submit" className="exec-env__primary" disabled={!ready || model.saving} aria-describedby={looks && !ready ? `${id}-why` : undefined}>
              {way.kind === "sign_in" ? say`Start sign-in` : model.saving ? say`Adding…` : say`Add`}
            </button>
          </div>
          {looks && !ready ? <p className="exec-env__reason" id={`${id}-why`}>{way.kind === "local" ? say`Check the connection first.` : say`Check the key first.`}</p> : null}
        </form>
      )}
    </>
  );
}
