// The tools gwt supports, their versions, and what installing or updating one
// of them came to. The settings and the Tools screen read the same model.

// `supported_agent_list`: what the backend knows replaces what was pending.
export function supportedAgentsListed(state, event) {
  const maintenanceByAgent = { ...state.maintenanceByAgent };
  delete maintenanceByAgent[""];
  if (event.maintenance_pending) {
    maintenanceByAgent[""] = { pending: true, message: "Agent maintenance is in progress." };
  } else {
    for (const [id, result] of Object.entries(maintenanceByAgent)) {
      if (result.pending) delete maintenanceByAgent[id];
    }
  }
  return { agents: event.agents, autoUpdate: event.auto_update === true, autoUpdateDraft: null, toolAutoUpdateDrafts: {}, maintenanceByAgent };
}

// `supported_agent_maintenance`
export function supportedAgentMaintained(state, event) {
  const refused = event.agent_id === "" && event.success === false;
  return {
    ...state,
    autoUpdateDraft: refused ? null : state.autoUpdateDraft,
    toolAutoUpdateDrafts: refused ? {} : state.toolAutoUpdateDrafts,
    maintenanceByAgent: { ...state.maintenanceByAgent, [event.agent_id]: event },
  };
}

export const NO_SUPPORTED_AGENTS = { agents: null, autoUpdate: false, autoUpdateDraft: null, toolAutoUpdateDrafts: {}, maintenanceByAgent: {} };

export function createSupportedAgents({ send, model }) {
  // Every view shows the request before it leaves.
  const begin = message => {
    if (message.kind === "maintain_supported_agent") {
      model.update(state => supportedAgentMaintained(state, {
        agent_id: message.agent_id, pending: true, message: message.action === "install" ? "Installing…" : "Updating…",
      }));
    } else if (message.kind === "set_agent_auto_update") {
      model.update(state => message.agent_id
        ? { ...state, toolAutoUpdateDrafts: { ...state.toolAutoUpdateDrafts, [message.agent_id]: message.enabled } }
        : { ...state, autoUpdateDraft: message.enabled === true });
    }
  };
  return { model, begin, send: message => { begin(message); return send(message); } };
}
