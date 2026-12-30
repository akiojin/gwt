// What the settings say about the state they show.
import { knownToolName } from "../../../web/agent-avatar.js";
import { formatClockTime } from "../../../web/time-format.js";
import { say, said } from "../../../web/say.js";

// A project has no limit of its own (core/work-slots FR-008).
export function projectCapacityNote(status) {
  const limit = status?.max_active_agents;
  if (!Number.isInteger(limit)) return say`Not known yet.`;
  return limit === 1 ? say`Up to 1 task, the limit of this computer. All projects share it.`
    : say`Up to ${limit} tasks, the limit of this computer. All projects share it.`;
}

// How long measurements can be kept, in days. Any other saved value stays
// offered until another one is chosen.
const daysText = count => (count === 1 ? say`1 day` : say`${count} days`);
const RETENTION_CHOICES = [...[7, 30, 90].map(count => [count, daysText(count)]), [365, say`1 year`]];

export function retentionChoices(days) {
  if (RETENTION_CHOICES.some(([value]) => value === days)) return RETENTION_CHOICES;
  return [...RETENTION_CHOICES, [days, days === 0 ? say`Keep everything` : daysText(days)]];
}

// While a busy computer gets fewer tasks than the setting allows, how many and
// why (core/work-slots FR-005).
export function tasksAtOnceNote({ loaded, workerCount, lowerWhenBusy }, capacity) {
  if (loaded && workerCount === null) return say`gwt shows the number once it has read every project.`;
  if (!lowerWhenBusy || !capacity?.measurement_complete || !Number.isInteger(workerCount)) return "";
  const elsewhere = Math.max(0, (capacity.other_live_agents || 0) - (capacity.other_pm_agents || 0));
  const now = (capacity.recommended_worker_limit || 0) + elsewhere + (capacity.own_untracked_workers || 0);
  if (now >= workerCount) return "";
  const short = String(capacity.limiting_constraint || "").split(",").filter(Boolean)
    .map(name => ({ cpu: "CPU", ram: say`memory##RAM`, disk: say`disk space` })[name] || name);
  if (!short.length) return say`Up to ${now} for now.`;
  return say`Up to ${now} for now, because this computer is short of ${short.reduce((before, name) => say`${before} and ${name}##resource`)}.`;
}

// What one check of first-run-setup FR-015 found, and which GitHub sign-in puts
// it right. A check that could not run never reads as something missing.
export function setupCheckText(check) {
  if (!check) return { text: say`Not checked yet.` };
  const unknown = {
    offline: say`Could not check: this computer is offline.`,
    timed_out: say`Could not check: it took too long.`,
  }[check.reason] || say`Could not check.`;
  if (check.id === "github") {
    if (check.state === "ready") return { text: check.account ? say`Signed in as ${check.account}.` : say`Signed in.` };
    if (check.reason === "not_installed") return { text: say`The GitHub CLI (gh) is not installed. Install it, then check again.`, attention: true };
    if (check.reason === "not_signed_in") return { text: say`Not signed in. gwt cannot read tasks or merge changes until you are.`, signIn: "account", attention: true };
    if (check.reason === "permission_needed") {
      const missing = check.missing.join(", ");
      return {
        text: check.account ? say`Signed in as ${check.account} without a permission gwt needs: ${missing}.` : say`Signed in without a permission gwt needs: ${missing}.`,
        signIn: "permission", attention: true,
      };
    }
    return { text: unknown };
  }
  if (check.id === "git") {
    if (check.state === "ready") return { text: say`Changes are recorded as ${check.account} <${check.email}>.` };
    if (check.reason === "not_installed") return { text: say`Git is not installed. Install it, then check again.`, attention: true };
    if (check.reason === "identity_needed") return { text: say`Git has no name or email address to record changes with.`, attention: true };
    return { text: unknown };
  }
  if (check.id === "node" || check.id === "docker") {
    if (check.state === "ready") return { text: say`Installed.` };
    if (check.reason !== "not_installed") return { text: unknown };
    return { text: check.id === "node" ? say`Not installed. Some agent tools need it to be installed.`
      : say`Not installed. Only projects whose tasks run in Docker need it.` };
  }
  const name = knownToolName(check.id) || check.id;
  if (check.state === "ready") return { text: say`${name}: signed in` };
  return { text: { not_installed: say`${name}: not installed`, not_signed_in: say`${name}: not signed in` }[check.reason] || say`${name}: could not check` };
}

const shellName = path => path.split(/[\\/]/).pop() || path;

// The shells this computer has, and the saved one when it is gone.
export function shellChoices({ terminalShell: saved, terminalShells }) {
  const missing = Boolean(saved) && !terminalShells.includes(saved);
  return {
    missing,
    choices: [["", say`Automatic (login shell)`], ...terminalShells.map(path => [path, shellName(path)]),
      ...(missing ? [[saved, say`${shellName(saved)} (not found)`]] : [])],
  };
}

// The projects that use a set of environment variables. gwt has no name for a
// project that is not in its list any more, so those are only counted.
export function assignedText({ assigned_projects: names = [], assigned_project_count: count = 0 }) {
  const shown = names.slice(0, names.length > 4 ? 3 : 4), others = Math.max(count, names.length) - shown.length;
  if (!shown.length) return others === 1 ? say`Assigned to 1 project`
    : others ? say`Assigned to ${others} projects` : say`Not assigned to a project`;
  if (others) return say`Assigned to ${shown.join(", ")} and ${others} more`;
  return say`Assigned to ${shown.join(", ")}`;
}

const AGENT_STATES = { running: say`running`, starting: say`starting` };

// What keeps an update from being applied now.
export function updateBlocker(blocker) {
  switch (blocker.kind) {
    case "active_pane": return say`Agent: ${blocker.label} (${AGENT_STATES[blocker.state] ?? blocker.state})`;
    case "pending_acquire_claim": return say`Task #${blocker.issue_number}, which is about to start`;
    case "active_execution": return say`A change being made in ${blocker.worktree}`;
    case "held_verification_lease": return say`A check of finished work`;
    default: return blocker.kind || say`Waiting for work to finish`;
  }
}

export function lastUpdateText(result) {
  const { text, title } = formatClockTime(result.recorded_at), { from_version: from, to_version: to, observed_version: now, message } = result;
  if (result.outcome !== "failure") return title ? say`Updated from ${from} to ${to}, ${text}.` : say`Updated from ${from} to ${to}.`;
  const failed = title ? say`Could not update to ${to}, ${text}. gwt is still ${now}.` : say`Could not update to ${to}. gwt is still ${now}.`;
  return message ? `${failed} ${said(message)}` : failed;
}

// How long gwt can wait for a merge. The value of this project is always one
// of the choices, also when it was set elsewhere.
const MERGE_WAITS = [30, 60, 180, 360, 720, 1440, 4320, 10080];
export function mergeWaitText(minutes) {
  if (minutes % 1440 === 0) return daysText(minutes / 1440);
  if (minutes % 60 === 0) return minutes === 60 ? say`1 hour` : say`${minutes / 60} hours`;
  return minutes === 1 ? say`1 minute` : say`${minutes} minutes`;
}
export const mergeWaitChoices = minutes =>
  [...new Set([...MERGE_WAITS, minutes])].sort((a, b) => a - b).map(choice => [choice, mergeWaitText(choice)]);

const GITHUB_APIS = [["core", "REST"], ["graphql", "GraphQL"]];
const points = count => (count === 1 ? say`1 point` : say`${count.toLocaleString("en-US")} points`);

// What this computer asked GitHub in the last hour, and what asked the most
// (github-api-budget FR-007). `null` before gwt told anything.
export function githubUse(budget, most = 5) {
  const apis = GITHUB_APIS.filter(([id]) => budget?.[id]);
  if (!apis.length) return null;
  const uses = new Map();
  for (const [id] of apis) {
    for (const [source, cost] of Object.entries(budget[id].cost_last_hour_by_source || {})) {
      // "gwtd gh pr list [caller]" or "agent gh pr list".
      const [, who, what] = source.match(/^(\S+)(?: (?:gh|http))?\s*([^[]*)/) || [];
      const asked = what?.trim() || say`other requests`, name = who === "agent" ? say`Agents: ${asked}` : `gwt: ${asked}`;
      if (cost > 0) uses.set(name, (uses.get(name) || 0) + cost);
    }
  }
  const sorted = [...uses].sort((left, right) => right[1] - left[1]);
  const rest = sorted.slice(most).reduce((sum, [, cost]) => sum + cost, 0);
  const held = apis.map(([id]) => budget[id]).filter(api => api.throttled);
  const until = held.map(api => api.backoff_until).filter(Boolean).sort().at(-1);
  return {
    text: apis.map(([id, name]) => `${name}: ${points(budget[id].points_last_hour || 0)}`).join(" · "),
    held: !held.length ? "" : until ? say`gwt waits before it asks for more, until ${formatClockTime(until).text}.` : say`gwt waits before it asks for more.`,
    uses: [...sorted.slice(0, most), ...(rest ? [[say`Everything else`, rest]] : [])].map(([name, cost]) => ({ name, cost: points(cost) })),
  };
}
