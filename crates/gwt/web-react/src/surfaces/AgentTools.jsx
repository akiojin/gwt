import { useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { CustomAgentEnvEditor } from "./CustomAgentEnvEditor.jsx";
import { say } from "../../../web/say.js";

// Beside gwt's own list of tools until they are retired
// (tools-and-accounts FR-054): the commands a person added, and the providers
// saved for Claude Code and Codex.

const selectState = state => state;
const FRAME = { frame: true };
const Card = ({ title, children, ...rest }) => <section className="exec-env__detail" {...rest}>{title ? <h2>{title}</h2> : null}{children}</section>;

function CustomAgent({ agent, editing, actions }) {
  // The editor keeps what is typed while the list is read again.
  const [draft, setDraft] = useState(null);
  if (editing && !draft) setDraft(agent);
  else if (!editing && draft) setDraft(null);
  const env = agent.env || {};
  return <Card title={agent.display_name || agent.id}>
    <div className="agent-tools__row">
      <span>{`${agent.id} · ${agent.command} · ${say`${Object.keys(env).length} env entries`}${env.ANTHROPIC_BASE_URL ? ` · ${env.ANTHROPIC_BASE_URL}` : ""}`}</span>
      <button type="button" className="icon-button" aria-label={say`Edit agent environment`} title={say`Edit environment`} onClick={() => actions.editCustomAgent(editing ? null : agent.id)}>✎</button>
      <button type="button" className="icon-button" aria-label={say`Delete agent`} onClick={() => actions.deleteCustomAgent(agent.id)}>×</button>
    </div>
    {editing && draft ? <CustomAgentEnvEditor agent={draft} onSave={actions.saveCustomAgent} onCancel={() => actions.editCustomAgent(null)} /> : null}
  </Card>;
}

function CustomAgents({ stores, actions, onNavigate }) {
  const { catalog, statusMessage, statusKind } = useStoreSelector(stores.customAgents, selectState, FRAME);
  const { id: editing } = useStoreSelector(stores.customAgentEditor, selectState);
  return <>
    {/* SPEC-1921 Phase 63H / T326: Backend Override has a place of its own, so
        its profiles are never taken for External CLI rows. */}
    <div className="exec-env__actions"><button type="button" onClick={() => onNavigate("agent-backends")}>{say`Add another provider for Claude Code in Agent Backends`}</button></div>
    {statusMessage ? <p className={statusKind === "error" ? "exec-env__error" : "exec-env__hint"} role="status" data-role="custom-agent-status" data-kind={statusKind || undefined}>{statusMessage}</p> : null}
    {catalog.agents.length ? catalog.agents.map(agent => <CustomAgent key={agent.id} agent={agent} editing={agent.id === editing} actions={actions} />)
      : <Card><p className="exec-env__hint">{catalog.loading ? say`Loading custom agents…` : say`No custom agents configured yet.`}</p></Card>}
  </>;
}

const BACKEND_AGENTS = [
  ["claudeCode", "Claude Code", say`None is added, so Claude Code uses Anthropic itself.`],
  ["codex", "Codex", say`None is added, so Codex uses OpenAI itself.`],
];

// SPEC-1921 FR-099: the saved backends of each built-in agent. The API key is
// taken out before a profile reaches the page.
function AgentBackends({ stores }) {
  const { backends } = useStoreSelector(stores.agentBackends, selectState, FRAME);
  return BACKEND_AGENTS.map(([agent, name, none]) => <Card key={agent} title={name} data-agent={agent}>
    <div className="agent-backends-list" data-role="agent-backends-list" data-agent={agent}>
      {(backends[agent] || []).map(profile => <div key={profile.id} className="agent-backend-row" data-backend-id={profile.id}>
        <strong>{profile.display_name || profile.displayName || profile.id}</strong>
        <span>{` · ${profile.base_url || profile.baseUrl || ""} · ${profile.model || ""}`}</span>
      </div>)}
      {backends[agent]?.length ? null : <p className="exec-env__hint">{none}</p>}
    </div>
  </Card>);
}

export const AGENT_TOOLS = [
  ["custom-agents", say`Custom Agents`, say`Commands you added yourself, and their environment variables`, CustomAgents],
  ["agent-backends", say`Agent Backends`, say`Other providers saved for Claude Code and Codex`, AgentBackends],
];

// The ways to them, under the tools.
export function MoreTools({ onNavigate }) {
  return <Card title={say`More tool settings`} aria-label={say`More tool settings`}>
    <ul className="gwt-env__choices gwt-account__tools">
      {AGENT_TOOLS.map(([id, title, about]) => <li key={id} data-agent-tool={id}>
        <span><b>{title}</b><span>{about}</span></span>
        <button type="button" aria-label={say`Open ${title}`} onClick={() => onNavigate(id)}>{say`Open`}</button>
      </li>)}
    </ul>
  </Card>;
}

export function AgentTool({ tool: [id, title, about, Body], parts, headingRef, onNavigate }) {
  return <>
    <div className="exec-env__header">
      <button type="button" className="exec-env__back" onClick={() => onNavigate("tools")}>{say`← Tools`}</button>
      <h1 ref={headingRef} tabIndex={-1}>{title}</h1>
      <p className="exec-env__lead">{say`${about}.`}</p>
    </div>
    <div className="agent-tools" data-agent-tool-panel={id}><Body {...parts} onNavigate={onNavigate} /></div>
  </>;
}
