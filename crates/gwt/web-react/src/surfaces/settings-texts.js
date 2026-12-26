// What the settings say about the state they show.

// A project has no limit of its own (core/work-slots FR-008).
export function projectCapacityNote(status) {
  const limit = status?.max_active_agents;
  if (!Number.isInteger(limit)) return "Not known yet.";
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
  return [...RETENTION_CHOICES, [days, days === 0 ? "Keep everything" : `${days} day${days === 1 ? "" : "s"}`]];
}

// While a busy computer gets fewer tasks than the setting allows, how many and
// why (core/work-slots FR-005).
export function tasksAtOnceNote({ loaded, workerCount, lowerWhenBusy }, capacity) {
  if (loaded && workerCount === null) return "gwt shows the number once it has read every project.";
  if (!lowerWhenBusy || !capacity?.measurement_complete || !Number.isInteger(workerCount)) return "";
  const elsewhere = Math.max(0, (capacity.other_live_agents || 0) - (capacity.other_pm_agents || 0));
  const now = (capacity.recommended_worker_limit || 0) + elsewhere + (capacity.own_untracked_workers || 0);
  if (now >= workerCount) return "";
  const short = String(capacity.limiting_constraint || "").split(",").filter(Boolean)
    .map(name => ({ cpu: "CPU", ram: "memory", disk: "disk space" })[name] || name);
  return `Up to ${now} for now${short.length ? `, because this computer is short of ${short.join(" and ")}` : ""}.`;
}

const SETUP_TOOL_NAMES = { claude: "Claude Code", codex: "Codex" };

// What one check of first-run-setup FR-015 found, and the command that fixes a
// GitHub sign-in. A check that could not run never reads as something missing.
export function setupCheckText(check) {
  if (!check) return { text: "Not checked yet." };
  const unknown = {
    offline: "Could not check: this computer is offline.",
    timed_out: "Could not check: it took too long.",
  }[check.reason] || "Could not check.";
  const signIn = "gh auth login --hostname github.com --git-protocol https --web --scopes workflow";
  if (check.id === "github") {
    if (check.state === "ready") return { text: check.account ? `Signed in as ${check.account}.` : "Signed in." };
    if (check.reason === "not_installed") return { text: "The GitHub CLI (gh) is not installed. Install it, then check again.", attention: true };
    if (check.reason === "not_signed_in") return { text: "Not signed in. Run this in a terminal, then check again.", command: signIn, attention: true };
    if (check.reason === "permission_needed") {
      return {
        text: `Signed in${check.account ? ` as ${check.account}` : ""} without a permission gwt needs: ${check.missing.join(", ")}. Run this in a terminal, then check again.`,
        command: "gh auth refresh --hostname github.com --scopes workflow", attention: true,
      };
    }
    return { text: unknown };
  }
  if (check.id === "git") {
    if (check.state === "ready") return { text: `Changes are recorded as ${check.account} <${check.email}>.` };
    if (check.reason === "not_installed") return { text: "Git is not installed. Install it, then check again.", attention: true };
    if (check.reason === "identity_needed") return { text: "Git has no name or email address to record changes with.", attention: true };
    return { text: unknown };
  }
  if (check.id === "node" || check.id === "docker") {
    if (check.state === "ready") return { text: "Installed." };
    if (check.reason !== "not_installed") return { text: unknown };
    return { text: check.id === "node" ? "Not installed. Some agent tools need it to be installed."
      : "Not installed. Only projects whose tasks run in Docker need it." };
  }
  const name = SETUP_TOOL_NAMES[check.id] || check.id;
  if (check.state === "ready") return { text: `${name}: signed in` };
  return { text: `${name}: ${{ not_installed: "not installed", not_signed_in: "not signed in" }[check.reason] || "could not check"}` };
}

const shellName = path => path.split(/[\\/]/).pop() || path;

// The shells this computer has, and the saved one when it is gone.
export function shellChoices({ terminalShell: saved, terminalShells }) {
  const missing = Boolean(saved) && !terminalShells.includes(saved);
  return {
    missing,
    choices: [["", "Automatic (login shell)"], ...terminalShells.map(path => [path, shellName(path)]),
      ...(missing ? [[saved, `${shellName(saved)} (not found)`]] : [])],
  };
}

// The projects that use a set of environment variables. gwt has no name for a
// project that is not in its list any more, so those are only counted.
export function assignedText({ assigned_projects: names = [], assigned_project_count: count = 0 }) {
  const shown = names.slice(0, names.length > 4 ? 3 : 4), others = Math.max(count, names.length) - shown.length;
  if (!shown.length) return others ? `Assigned to ${others} ${others === 1 ? "project" : "projects"}` : "Not assigned to a project";
  if (others) return `Assigned to ${shown.join(", ")} and ${others} more`;
  return `Assigned to ${shown.join(", ")}`;
}

// What keeps an update from being applied now.
export function updateBlocker(blocker) {
  switch (blocker.kind) {
    case "active_pane": return `Agent: ${blocker.label} (${blocker.state})`;
    case "pending_acquire_claim": return `Task #${blocker.issue_number}, which is about to start`;
    case "active_execution": return `A change being made in ${blocker.worktree}`;
    case "held_verification_lease": return "A check of finished work";
    default: return blocker.kind || "Waiting for work to finish";
  }
}

export function lastUpdateText(result) {
  if (!result) return "Last update: none recorded";
  const versions = `v${result.from_version} → v${result.to_version}`;
  if (result.outcome !== "failure") return `Last update: Succeeded · ${versions} · observed v${result.observed_version} · ${result.recorded_at}`;
  return `Last update: Failed · ${versions} · expected v${result.to_version}, observed v${result.observed_version} · ${result.recorded_at}`
    + (result.message ? ` · ${result.message}` : "");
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
