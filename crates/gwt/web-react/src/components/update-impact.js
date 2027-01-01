// What a restart of gwt for an update would stop now, in words. The updates
// screen and the confirmation before the restart say the same.
// An update of an agent tool that gwt runs in the background holds the restart
// like a pane, but it is no agent, and gwt does not restart before it is done.
const TOOL_UPDATE = "agent-maintenance";
const kindOf = item => (item.window_id === TOOL_UPDATE ? "tool_update" : item.kind);
const countOf = (impact, kind) => impact?.blocking.filter(item => kindOf(item) === kind).length ?? 0;

const KINDS = [
  ["active_pane", "agent"],
  ["tool_update", "update of an AI tool", "updates of AI tools"],
  ["pending_acquire_claim", "task about to start", "tasks about to start"],
  ["held_verification_lease", "check of finished work", "checks of finished work"],
  ["active_execution", "change being made", "changes being made"],
];

export function runningNow(impact) {
  return KINDS.map(([kind, one, many = `${one}s`]) => [countOf(impact, kind), one, many])
    .filter(([count]) => count).map(([count, one, many]) => `${count} ${count === 1 ? one : many}`);
}

// How much of it belongs to other projects, for a phone that shows one.
export function elsewhereNow(impact) {
  const count = impact?.blocking.filter(item => item.elsewhere && item.kind === "active_pane").length ?? 0;
  return count ? `${count} of the agents ${count === 1 ? "works" : "work"} in other projects.` : "";
}

// Agents in a seat host go on while gwt restarts, so they stop nothing.
export function interruption(impact) {
  const agents = countOf(impact, "active_pane");
  const continuing = Math.min(impact?.continuing_agents ?? 0, agents);
  const others = countOf(impact, "pending_acquire_claim") + countOf(impact, "held_verification_lease");
  const toolUpdate = countOf(impact, "tool_update") > 0;
  const harmless = agents > 0 && continuing === agents && others === 0 && !toolUpdate;
  return { agents, continuing, others, toolUpdate, stopsWork: Boolean(impact?.blocking.length) && !harmless };
}
