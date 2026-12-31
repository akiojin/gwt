// The tools gwt supports, their versions, and what installing or updating one
// of them came to. The settings and the Tools screen read the same model.

import { say } from "./say.js";

// `supported_agent_list`: what the backend knows replaces what was pending.
export function supportedAgentsListed(state, event) {
  const maintenanceByAgent = { ...state.maintenanceByAgent };
  // A list of versions whose answer was lost with the connection is asked again.
  const versionsByAgent = { ...state.versionsByAgent };
  for (const [id, versions] of Object.entries(versionsByAgent)) if (versions.pending) delete versionsByAgent[id];
  delete maintenanceByAgent[""];
  if (event.maintenance_pending) {
    maintenanceByAgent[""] = { pending: true, message: say`Agent maintenance is in progress.` };
  } else {
    for (const [id, result] of Object.entries(maintenanceByAgent)) {
      if (result.pending) delete maintenanceByAgent[id];
    }
  }
  return { agents: event.agents, autoUpdate: event.auto_update === true, autoUpdateDraft: null, toolAutoUpdateDrafts: {}, versionsByAgent, maintenanceByAgent };
}

// `supported_agent_maintenance`
// `asked` is what the person asked for, which the event does not say.
export function supportedAgentMaintained(state, event, asked = state.maintenanceByAgent[event.agent_id]) {
  const refused = event.agent_id === "" && event.success === false;
  const versionsByAgent = { ...state.versionsByAgent };
  if (event.success) delete versionsByAgent[event.agent_id];
  return {
    ...state,
    autoUpdateDraft: refused ? null : state.autoUpdateDraft,
    toolAutoUpdateDrafts: refused ? {} : state.toolAutoUpdateDrafts,
    versionsByAgent,
    // The answer that it began does not say again what was asked for.
    maintenanceByAgent: { ...state.maintenanceByAgent, [event.agent_id]: event.pending ? { ...event, keep: asked?.keep, official: asked?.official } : event },
  };
}

// `agent_versions`: what one tool can go back to.
export function agentVersionsListed(state, event) {
  return { ...state, versionsByAgent: { ...state.versionsByAgent, [event.agent_id]: event } };
}

export const NO_SUPPORTED_AGENTS = { agents: null, autoUpdate: false, autoUpdateDraft: null, toolAutoUpdateDrafts: {}, versionsByAgent: {}, maintenanceByAgent: {} };

export function createSupportedAgents({ send, model }) {
  // Every view shows the request before it leaves.
  const begin = message => {
    if (message.kind === "maintain_supported_agent") {
      model.update(state => supportedAgentMaintained(state, {
        agent_id: message.agent_id, pending: true, message: message.action === "install" ? say`Installing…` : say`Updating…`,
      }));
    } else if (message.kind === "keep_agent_version") {
      model.update(state => supportedAgentMaintained(state, { agent_id: message.agent_id, pending: true, message: "" }, { keep: true }));
    } else if (message.kind === "use_official_agent") {
      model.update(state => supportedAgentMaintained(state, { agent_id: message.agent_id, pending: true, message: "" }, { official: true }));
    } else if (message.kind === "list_agent_versions") {
      model.update(state => agentVersionsListed(state, { agent_id: message.agent_id, pending: true, versions: [] }));
    } else if (message.kind === "set_agent_auto_update") {
      model.update(state => message.agent_id
        ? { ...state, toolAutoUpdateDrafts: { ...state.toolAutoUpdateDrafts, [message.agent_id]: message.enabled } }
        : { ...state, autoUpdateDraft: message.enabled === true });
    }
  };
  return { model, begin, send: message => { begin(message); return send(message); } };
}
