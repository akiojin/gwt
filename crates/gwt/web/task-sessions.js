import { agentAvatar } from "./agent-avatar.js";
import { clockTime } from "./monitor-issues.js";

// One task as its screen needs it, from what the page already holds: the
// windows and agents of the project, the roster's records and the issue's own
// place in the queue. Nothing is requested, and what nobody recorded is left out.
const TOOLS = { claude: "Claude Code", "claude-code": "Claude Code", codex: "Codex" };
const STATES = { starting: "Starting", running: "Running", waiting: "Waiting", idle: "Idle", ready: "Idle", stopped: "Stopped", exited: "Stopped",
  error: "Error", interrupted: "Interrupted" };
const RUNNING = new Set(["starting", "running", "waiting", "idle", "ready"]);
const LEVELS = { level_1: "Level 1", level_2: "Level 2", level_3: "Level 3" };
// The states an issue stays in until someone puts it back into the queue.
const FAILED = new Set(["launch_failed", "agent_failed"]);

const text = value => typeof value === "string" ? value.trim() : "";
const starting = value => value ? value.charAt(0).toUpperCase() + value.slice(1) : "";

function factsOf({ measured = {}, record, member, branch, sessionId, startedAt }) {
  return [["Level", LEVELS[measured.level]], ["Reasoning", starting(measured.reasoning ?? record?.reasoning)],
    ["Model", measured.model ?? record?.model ?? member?.model], ["Execution environment", measured.environment ?? record?.environment],
    ["Context left", Number.isFinite(measured.context_remaining_percent) ? `${measured.context_remaining_percent}%` : ""],
    ["Branch", measured.branch ?? branch], ["Verification", measured.verification], ["Started", clockTime(measured.started_at ?? startedAt)],
    ["Session", sessionId]].filter(([, value]) => value);
}

export function taskOf(number, { projectKey, title = "", catalog, activity, roster, telemetry, inbox }) {
  const windows = (catalog.appState.tabs || []).filter(tab => tab.project_key === projectKey);
  const launches = new Map(windows.flatMap(tab => tab.workspace?.launches || []).map(launch => [launch.window_id, launch]));
  const members = roster?.members || [];
  // The activity of another project says nothing about this one.
  const live = activity.snapshot && activity.snapshot.project_key !== projectKey ? [] : activity.agents || [];
  const recordOf = id => {
    for (const member of members) {
      const record = (member.history || []).find(item => item.session_id === id);
      if (record || member.assignment?.session_id === id) return { member, record };
    }
    return {};
  };
  const open = windows.flatMap(tab => tab.workspace?.windows || []).flatMap(window => {
    const agent = live.find(item => item.window_id === window.id && (!window.session_id || item.session_id === window.session_id));
    if (window.is_pm || window.preset === "shell" || (agent?.issue_number ?? window.linked_issue_number) !== number) return [];
    const status = catalog.runtimeStates?.[window.id] ?? window.status, running = RUNNING.has(status), sessionId = window.session_id ?? agent?.session_id;
    const { member, record } = recordOf(sessionId), launch = launches.get(window.id) ?? null;
    const name = text(member?.name) || text(window.agent_name) || text(agent?.agent_name) || "Agent";
    const review = agent ? Boolean(agent.review_dispatch) : record?.role === "review";
    return [{ launch, running, session: sessionId && {
      id: sessionId, windowId: window.id, name, role: review ? "Review" : "Work", tool: TOOLS[window.agent_id] ?? (text(window.agent_id) || "This tool"),
      avatar: agentAvatar(member ?? { name }), running, state: running && launch ? "starting" : status, stateLabel: running && launch ? "Starting" : STATES[status] ?? "Unknown",
      reason: text((status === "waiting" ? catalog.waitingDetails : catalog.haltDetails)?.[window.id]),
      launch: launch && { stage: launch.stage, failure: launch.failure ?? null },
      facts: factsOf({ measured: telemetry?.by_window?.[window.id], record, member, branch: window.branch, sessionId }),
    } }];
  });
  let sessions = open.map(item => item.session).filter(Boolean);
  if (sessions.some(session => session.running)) sessions = sessions.filter(session => session.running);
  // With nobody at work, the last one who was: its conversation can go on.
  if (!sessions.length) {
    const past = members.flatMap(member => (member.history || []).filter(record => record.issue_number === number).map(record => ({ member, record })))
      .sort((left, right) => (Date.parse(right.record.started_at) || 0) - (Date.parse(left.record.started_at) || 0))[0];
    if (past) {
      const { member, record } = past, name = text(record.name) || member.name;
      sessions = [{ id: record.session_id, windowId: null, name, role: record.role === "review" ? "Review" : "Work", tool: TOOLS[record.provider] ?? (text(record.provider) || "This tool"),
        avatar: agentAvatar(member), running: false, state: "stopped", stateLabel: "Stopped", reason: "", launch: null,
        facts: factsOf({ record, member, sessionId: record.session_id, startedAt: record.started_at }) }];
    }
  }
  const item = inbox?.[number], refused = open.find(entry => entry.launch?.failure);
  const failed = FAILED.has(item?.state) && item.issue?.state !== "closed";
  const failure = failed || refused ? {
    stopped: item?.state === "agent_failed",
    reason: text(item?.error_message) || text(refused?.launch.failure) || "gwt recorded no reason.",
    // It waits outside the queue until it is put back.
    automatic: false, canRetry: failed,
  } : null;
  return { key: `${projectKey}:${number}`, number, title: text(title) || text(item?.issue?.title) || `Issue #${number}`, sessions, failure, question: null, notes: [] };
}
