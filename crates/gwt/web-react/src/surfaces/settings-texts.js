// What the settings say about the state they show.
import { knownToolName } from "../../../web/agent-avatar.js";
import { formatClockTime } from "../../../web/time-format.js";
import { say } from "../../../web/say.js";

// A project has no limit of its own (core/work-slots FR-008).
export function projectCapacityNote(status) {
  const limit = status?.max_active_agents;
  if (!Number.isInteger(limit)) return say`Not known yet.`;
  return `Up to ${limit} task${limit === 1 ? "" : "s"}, the limit of this computer. All projects share it.`;
}

// How long measurements can be kept, in days. Any other saved value stays
// offered until another one is chosen.
const RETENTION_CHOICES = [
  [7, "7 days"],
  [30, "30 days"],
  [90, "90 days"],
  [365, "1 year"],
];

export function retentionChoices(days) {
  if (RETENTION_CHOICES.some(([value]) => value === days)) return RETENTION_CHOICES;
  return [...RETENTION_CHOICES, [days, days === 0 ? say`Keep everything` : `${days} day${days === 1 ? "" : "s"}`]];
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
    .map(name => ({ cpu: "CPU", ram: "memory", disk: "disk space" })[name] || name);
  return `Up to ${now} for now${short.length ? `, because this computer is short of ${short.join(" and ")}` : ""}.`;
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
      return {
        text: `Signed in${check.account ? ` as ${check.account}` : ""} without a permission gwt needs: ${check.missing.join(", ")}.`,
        signIn: "permission", attention: true,
      };
    }
    return { text: unknown };
  }
  if (check.id === "git") {
    if (check.state === "ready") return { text: `Changes are recorded as ${check.account} <${check.email}>.` };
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
  return { text: `${name}: ${{ not_installed: "not installed", not_signed_in: "not signed in" }[check.reason] || "could not check"}` };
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
  if (!shown.length) return others ? `Assigned to ${others} ${others === 1 ? "project" : "projects"}` : say`Not assigned to a project`;
  if (others) return say`Assigned to ${shown.join(", ")} and ${others} more`;
  return say`Assigned to ${shown.join(", ")}`;
}

// What keeps an update from being applied now.
export function updateBlocker(blocker) {
  switch (blocker.kind) {
    case "active_pane": return say`Agent: ${blocker.label} (${blocker.state})`;
    case "pending_acquire_claim": return say`Task #${blocker.issue_number}, which is about to start`;
    case "active_execution": return say`A change being made in ${blocker.worktree}`;
    case "held_verification_lease": return say`A check of finished work`;
    default: return blocker.kind || say`Waiting for work to finish`;
  }
}

export function lastUpdateText(result) {
  const { text, title } = formatClockTime(result.recorded_at), at = title ? `, ${text}` : "";
  if (result.outcome !== "failure") return say`Updated from ${result.from_version} to ${result.to_version}${at}.`;
  return say`Could not update to ${result.to_version}${at}. gwt is still ${result.observed_version}.${result.message ? ` ${result.message}` : ""}`;
}

// How long gwt can wait for a merge. The value of this project is always one
// of the choices, also when it was set elsewhere.
const MERGE_WAITS = [30, 60, 180, 360, 720, 1440, 4320, 10080];
export function mergeWaitText(minutes) {
  const [count, unit] = minutes % 1440 === 0 ? [minutes / 1440, "day"] : minutes % 60 === 0 ? [minutes / 60, "hour"] : [minutes, "minute"];
  return `${count} ${unit}${count === 1 ? "" : "s"}`;
}
export const mergeWaitChoices = minutes =>
  [...new Set([...MERGE_WAITS, minutes])].sort((a, b) => a - b).map(choice => [choice, mergeWaitText(choice)]);

const GITHUB_APIS = [["core", "REST"], ["graphql", "GraphQL"]];
const points = count => `${count.toLocaleString("en-US")} point${count === 1 ? "" : "s"}`;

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
      const name = `${who === "agent" ? "Agents" : "gwt"}: ${what?.trim() || "other requests"}`;
      if (cost > 0) uses.set(name, (uses.get(name) || 0) + cost);
    }
  }
  const sorted = [...uses].sort((left, right) => right[1] - left[1]);
  const rest = sorted.slice(most).reduce((sum, [, cost]) => sum + cost, 0);
  const held = apis.map(([id]) => budget[id]).filter(api => api.throttled);
  const until = held.map(api => api.backoff_until).filter(Boolean).sort().at(-1);
  return {
    text: apis.map(([id, name]) => `${name}: ${points(budget[id].points_last_hour || 0)}`).join(" · "),
    held: held.length ? `gwt waits before it asks for more${until ? `, until ${formatClockTime(until).text}` : ""}.` : "",
    uses: [...sorted.slice(0, most), ...(rest ? [[say`Everything else`, rest]] : [])].map(([name, cost]) => ({ name, cost: points(cost) })),
  };
}
