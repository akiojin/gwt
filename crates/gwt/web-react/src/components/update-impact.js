import { say } from "../../../web/say.js";

// What a restart of gwt for an update would stop now, in words. The updates
// screen and the confirmation before the restart say the same.
// An update of an agent tool that gwt runs in the background holds the restart
// like a pane, but it is no agent, and gwt does not restart before it is done.
const TOOL_UPDATE = "agent-maintenance";
const kindOf = item => (item.window_id === TOOL_UPDATE ? "tool_update" : item.kind);
const countOf = (impact, kind) => impact?.blocking.filter(item => kindOf(item) === kind).length ?? 0;

const KINDS = [
  ["active_pane", count => count === 1 ? say`1 agent` : say`${count} agents`],
  ["tool_update", count => count === 1 ? say`1 update of an AI tool` : say`${count} updates of AI tools`],
  ["pending_acquire_claim", count => count === 1 ? say`1 task about to start` : say`${count} tasks about to start`],
  ["held_verification_lease", count => count === 1 ? say`1 check of finished work` : say`${count} checks of finished work`],
  ["active_execution", count => count === 1 ? say`1 change being made` : say`${count} changes being made`],
];

export function runningNow(impact) {
  return KINDS.map(([kind, words]) => [countOf(impact, kind), words]).filter(([count]) => count).map(([count, words]) => words(count));
}
export const listed = names => names.reduce((all, name) => say`${all}, ${name}`);

// How much of it belongs to other projects, for a phone that shows one.
export function elsewhereNow(impact) {
  const count = impact?.blocking.filter(item => item.elsewhere && item.kind === "active_pane").length ?? 0;
  return count ? count === 1 ? say`1 of the agents works in other projects.` : say`${count} of the agents work in other projects.` : "";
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
