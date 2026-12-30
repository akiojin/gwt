// What Tools and accounts has beside gwt's own list of tools: the commands a
// person added (Custom Agents) and the providers saved for Claude Code and
// Codex (Agent Backends). Both are to be retired (custom-agents-removal and
// agent-backends-removal), so all this page knows of them is here.
import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

// Their views on that screen.
export const AGENT_TOOL_VIEWS = ["custom-agents", "agent-backends"];

export function createAgentTools({ send, confirm, scheduleFrame }) {
  // Secrets in the environment of an agent are taken out by the backend before
  // they reach this page (see redact_secrets_in_agent).
  const customAgentsModel = createUiStateStore({
    catalog: { agents: [], loading: false, loaded: false },
    statusMessage: "",
    statusKind: "",
  }, { scheduleFrame });
  const customAgentEditorModel = createUiStateStore({ id: null });
  // SPEC-1921 FR-099: the saved backends of each built-in agent. What came of
  // a change is said in the status of Custom Agents.
  const agentBackendsModel = createUiStateStore({ backends: { claudeCode: [], codex: [] }, loadingAgent: null }, { scheduleFrame });

  function request() {
    // Keep a known catalog and any unsaved environment editor while it is read again.
    customAgentsModel.update(state => state.catalog.loading || state.catalog.agents.length > 0 ? state : ({ ...state,
      catalog: { ...state.catalog, loading: true },
    }));
    send({ kind: "list_custom_agents" });
    for (const agent of ["claudeCode", "codex"]) {
      send({ kind: "list_agent_backends", agent });
    }
  }

  const setSettingsStatus = (statusMessage, statusKind) => customAgentsModel.update(state => ({ ...state, statusMessage, statusKind }));
  const editCustomAgent = id => customAgentEditorModel.update(() => ({ id }));
  function saveCustomAgent(draft) {
    const current = customAgentsModel.read().catalog.agents.find(agent => agent.id === draft.id);
    editCustomAgent(null);
    if (!current) {
      setSettingsStatus(say`Custom agent is no longer available.`, "error");
      return;
    }
    setSettingsStatus(say`Saving custom agent…`, "info");
    send({ kind: "update_custom_agent", agent: { ...current, env: draft.env } });
  }
  async function deleteCustomAgent(id) {
    if (await confirm(say`Delete "${id}"?\nThe tool itself stays on this computer.`, { title: say`Delete this agent`, action: say`Delete` })) send({ kind: "delete_custom_agent", agent_id: id });
  }

  function applyAgentBackendsReceiveEvent(event) {
    const key = event.agent;
    if (event.kind === "agent_backend_list" && key) {
      agentBackendsModel.update(state => ({ ...state,
        backends: { ...state.backends, [key]: event.backends || [] }, loadingAgent: null,
      }));
    } else if (event.kind === "agent_backend_saved" && key && event.profile) {
      agentBackendsModel.update(state => {
        const profiles = [...(state.backends[key] || [])];
        const index = profiles.findIndex(profile => profile.id === event.profile.id);
        if (index >= 0) profiles[index] = event.profile;
        else profiles.push(event.profile);
        return { ...state, backends: { ...state.backends, [key]: profiles } };
      });
      setSettingsStatus(say`Saved backend "${event.profile.id}" for ${key}.`, "success");
    } else if (event.kind === "agent_backend_deleted" && key && event.id) {
      agentBackendsModel.update(state => ({ ...state, backends: { ...state.backends,
        [key]: (state.backends[key] || []).filter(profile => profile.id !== event.id),
      } }));
      setSettingsStatus(say`Deleted backend "${event.id}" for ${key}.`, "success");
    } else if (event.kind === "agent_backend_error") {
      setSettingsStatus(said(event.message) || say`Agent backend error.`, "error");
    }
  }

  function applyCustomAgentsReceiveEvent(event) {
    if (event.kind === "custom_agent_deleted" && customAgentEditorModel.read().id === event.agent_id) editCustomAgent(null);
    customAgentsModel.update(state => {
      switch (event.kind) {
        case "custom_agent_list":
          return { ...state, catalog: { agents: event.agents || [], loading: false, loaded: true } };
        case "custom_agent_saved": {
          const agents = [...state.catalog.agents];
          if (event.agent) {
            const index = agents.findIndex(agent => agent.id === event.agent.id);
            if (index >= 0) agents[index] = event.agent;
            else agents.push(event.agent);
          }
          return { ...state, catalog: { ...state.catalog, agents, loading: false },
            statusMessage: say`Saved custom agent "${event.agent ? event.agent.id : "?"}".`, statusKind: "success" };
        }
        case "custom_agent_deleted":
          return { ...state, catalog: { ...state.catalog,
              agents: state.catalog.agents.filter(agent => agent.id !== event.agent_id) },
            statusMessage: say`Deleted custom agent "${event.agent_id}".`, statusKind: "success" };
        case "custom_agent_error":
          return { ...state, catalog: { ...state.catalog, loading: false, loaded: true },
            statusMessage: say`Error [${event.code}]: ${said(event.message)}`, statusKind: "error" };
        case "backend_connection_result":
          return { ...state, statusMessage: say`/v1/models returned ${event.models.length} model(s).`, statusKind: "success" };
        default: return state;
      }
    });
  }

  return {
    request, applyAgentBackendsReceiveEvent, applyCustomAgentsReceiveEvent, customAgentsModel,
    // What the views draw from and do.
    view: Object.freeze({
      stores: { customAgents: customAgentsModel, customAgentEditor: customAgentEditorModel, agentBackends: agentBackendsModel },
      actions: { editCustomAgent, saveCustomAgent, deleteCustomAgent },
    }),
  };
}
