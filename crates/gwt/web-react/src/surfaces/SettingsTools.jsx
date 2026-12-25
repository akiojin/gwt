import { useState } from "react";
import { Help } from "../components/SettingsRow.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { CustomAgentEnvEditor } from "./CustomAgentEnvEditor.jsx";

const selectState = state => state;
const FRAME = { frame: true };
const STATUS_COLOR = { error: "var(--color-state-blocked)", success: "var(--color-state-success)" };
const Section = ({ label, labelStyle, children, ...rest }) => <div className="mock-section" {...rest}>
  {label ? <div className="mock-label" style={labelStyle}>{label}</div> : null}{children}</div>;

function CustomAgent({ agent, editing, actions }) {
  // The editor keeps what is typed while the list is read again.
  const [draft, setDraft] = useState(null);
  if (editing && !draft) setDraft(agent);
  else if (!editing && draft) setDraft(null);
  const env = agent.env || {};
  return <Section label={agent.display_name || agent.id}>
    <div className="mock-row">
      <span>{`${agent.id} · ${agent.command} · ${Object.keys(env).length} env entries${env.ANTHROPIC_BASE_URL ? ` · ${env.ANTHROPIC_BASE_URL}` : ""}`}</span>
      <button type="button" className="icon-button" aria-label="Edit agent environment" title="Edit environment" onClick={() => actions.editCustomAgent(editing ? null : agent.id)}>✎</button>
      <button type="button" className="icon-button" aria-label="Delete agent" onClick={() => actions.deleteCustomAgent(agent.id)}>×</button>
    </div>
    {editing && draft ? <CustomAgentEnvEditor agent={draft} onSave={actions.saveCustomAgent} onCancel={() => actions.editCustomAgent(null)} /> : null}
  </Section>;
}

export function CustomAgents({ stores, actions }) {
  const { catalog, statusMessage, statusKind } = useStoreSelector(stores.customAgents, selectState, FRAME);
  const { id: editing } = useStoreSelector(stores.customAgentEditor, selectState);
  return <>
    {/* SPEC-1921 Phase 63H / T326: Backend Override has a place of its own, so
        its profiles are never taken for External CLI rows. */}
    <button type="button" className="wizard-button" style={{ margin: "8px 0" }} onClick={actions.openAgentBackends}>＋ Add Claude Code backend (moved to Agent Backends)</button>
    {statusMessage ? <Section label="Status" labelStyle={{ color: STATUS_COLOR[statusKind] || "var(--color-text-muted)" }} data-role="custom-agent-status">
      <div className="mock-row"><span>{statusMessage}</span></div></Section> : null}
    {catalog.agents.length ? catalog.agents.map(agent => <CustomAgent key={agent.id} agent={agent} editing={agent.id === editing} actions={actions} />)
      : <Section><div className="mock-row"><span>{catalog.loading ? "Loading custom agents…" : "No custom agents configured yet."}</span></div></Section>}
  </>;
}

const BACKEND_AGENTS = [
  ["claudeCode", "Claude Code", "No Claude Code backend profiles saved. Default Anthropic upstream is used."],
  ["codex", "Codex", "No Codex backend profiles saved. Default OpenAI upstream is used."],
];

// SPEC-1921 FR-099: the saved backends of each built-in agent. The API key is
// taken out before a profile reaches the page.
export function AgentBackends({ stores }) {
  const { backends } = useStoreSelector(stores.agentBackends, selectState, FRAME);
  return BACKEND_AGENTS.map(([agent, name, none]) => <div key={agent} className="settings-section" data-agent={agent}>
    <h3 className="settings-section-heading">{name}</h3>
    <div className="agent-backends-list" data-role="agent-backends-list" data-agent={agent}>
      {(backends[agent] || []).map(profile => <div key={profile.id} className="agent-backend-row" data-backend-id={profile.id}>
        <strong>{profile.display_name || profile.displayName || profile.id}</strong>
        <span className="settings-help">{` · ${profile.base_url || profile.baseUrl || ""} · ${profile.model || ""}`}</span>
      </div>)}
      {backends[agent]?.length ? null : <Help>{none}</Help>}
    </div>
  </div>);
}
