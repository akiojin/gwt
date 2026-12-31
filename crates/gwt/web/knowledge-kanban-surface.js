import { isContainedPlacement } from "./agent-kanban-surface.js";
import { AUTOMATIC_REPORTS_NOTE } from "./control-explanations.js";
import { freeResetHint } from "./chat-notices.js";
import { cleanupBlockedTitle, closeBlockedText, prStateText } from "./issue-other-surface.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, createIslandContainer, focusElement, mountIsland, placeIslandContainer, projectAutonomyState } from "./react/islands.js";
import { createFinishedWork, finishedView, resultsView } from "./finished-work.js";
import { givenUp, reviewInWords, sharedAgentOf, startWaitHelp, startWaitLabel, startWaitsOf, stuckView, unheardView, waitsForAnswer } from "./monitor-issues.js";
import { decisionWaitsView } from "./project-page-metadata.js";
import { createStartNotes } from "./start-notes.js";
import { createIssueTalk } from "./issue-talk.js";
import { howItRuns, stopOf } from "./task-sessions.js";
import { waitInWords } from "./time-format.js";
import { TASK_GROUPS, isLooseAgent, looseWork, notResumedView, otherNameNotes, runNote, selectionView, startableTasks, taskState, tasksView, askedView } from "./tasks-view.js";
import { monitorDiagnostic } from "./agent-completion-notifications.js";
// The Issues window: its cached entries, search and detail requests, the
// scheduler controls, and what the window shows. It is drawn by IssueWindow.jsx.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - windowMap / workspaceWindowById / getWorkspaceWindows: workspace window lookups.
// - pendingIndexOpenTargetsByPreset: index-open handoff targets by preset.
// - knowledgeKindForPreset(preset): Issue/SPEC kind mapping.
// - focusWindowLocally(windowId) / sendWindowFocus(windowId): focus paths.
// - startByHand({ issue, fromQueue }): the sheet that starts an agent by hand.
//   `fromQueue`: it is the queue's own work that starts now.

// - launchPending: shared Resume/Launch pending controller.
import { createLaunchOperationId, workClosePendingKey } from "./launch-pending-controller.js";
import { shownPath } from "./home-path.js";
import { say, said } from "./say.js";

const MONITOR_STATE_VIEWS = Object.freeze({
  queued: Object.freeze({ label: say`Queued`, tone: "idle" }),
  awaiting_measurement: Object.freeze({ label: say`Awaiting measurement`, tone: "idle" }),
  awaiting_verification: Object.freeze({ label: say`Awaiting verification`, tone: "idle" }),
  not_ready: Object.freeze({ label: say`Not ready`, tone: "needs-input" }),
  source_excluded: Object.freeze({ label: say`Needs triage`, tone: "needs-input" }),
  launching: Object.freeze({ label: say`Launching`, tone: "active" }),
  launched: Object.freeze({ label: say`Launched`, tone: "active" }),
  merged: Object.freeze({ label: say`Merged`, tone: "done" }),
  released: Object.freeze({ label: say`Released`, tone: "done" }),
  launch_failed: Object.freeze({ label: say`Launch failed`, tone: "blocked" }),
  agent_failed: Object.freeze({ label: say`Agent failed`, tone: "blocked" }),
  blocked_by_claim: Object.freeze({ label: say`Blocked by claim`, tone: "needs-input" }),
  blocked_by_dependency: Object.freeze({ label: say`Blocked by dependency`, tone: "needs-input" }),
  bundled_with: Object.freeze({ label: say`Bundled`, tone: "idle" }),
  skipped: Object.freeze({ label: say`Skipped`, tone: "idle" }),
  needs_human: Object.freeze({ label: say`Cannot go on by itself`, tone: "needs-input" }),
});

export function monitorStateView(value) {
  const reported = typeof value === "string" ? value.trim().toLowerCase() : "";
  const state = reported === "hold_excluded" ? "source_excluded" : reported;
  if (!state) return null;
  const known = MONITOR_STATE_VIEWS[state];
  return known
    ? { state, label: known.label, tone: known.tone }
    : { state, label: say`Unknown (${state})`, tone: "needs-input" };
}

// SPEC-3671 FR-011: an auto-launched agent that errors or waits for a human ruling
// announces itself through this badge. It never opens an agent view.
const ISSUE_PREVIEW_STATUS_VIEWS = Object.freeze({
  running: Object.freeze({ label: say`Running`, tone: "active" }),
  starting: Object.freeze({ label: say`Starting`, tone: "active" }),
  idle: Object.freeze({ label: say`Idle`, tone: "idle" }),
  waiting: Object.freeze({ label: say`Needs input`, tone: "needs-input" }),
  stopped: Object.freeze({ label: say`Stopped`, tone: "idle" }),
  error: Object.freeze({ label: say`Error`, tone: "blocked" }),
});

// Issue #3884: compact elapsed-time label for the Issue row status row
// ("<1m", "7m", "1h 05m", "1d 2h"); empty when the duration is unknown.
export function formatAgentElapsed(ms) {
  if (ms === null || ms === undefined || ms === "") return "";
  const value = Number(ms);
  if (!Number.isFinite(value) || value < 0) return "";
  const minutes = Math.floor(value / 60000);
  if (minutes < 1) return "<1m";
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ${String(minutes % 60).padStart(2, "0")}m`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

// SPEC #3885 T-020: the agent's own start time, broadcast by the backend with
// the window, is the elapsed clock. `windowRuntimeStateSince` only knows when
// this frontend last saw the state change, so it restarts at every reload and
// at every state transition; it stays the fallback for a window whose runtime
// the backend cannot name (a restored window with no live PTY).
function issueAgentElapsedMs(windowData, observedSince, now = Date.now()) {
  const started = Number(windowData?.runtime_started_at_ms);
  const since = Number.isFinite(started) && started > 0 ? started : Number(observedSince);
  if (!Number.isFinite(since) || since <= 0) return null;
  return Math.max(0, now - since);
}

function issuePreviewStatusView(windowData) {
  const status = String(windowData?.status || "").trim().toLowerCase();
  const known = ISSUE_PREVIEW_STATUS_VIEWS[status];
  return known
    ? { status, label: known.label, tone: known.tone }
    : { status, label: status ? say`Unknown (${status})` : say`Unknown`, tone: "needs-input" };
}

function normalizeWorkBranch(value) {
  const text = String(value || "").trim();
  if (!text) return "";
  return text.replace(/^refs\/heads\//, "").replace(/^origin\//, "");
}

// SPEC-3671 FR-012: join an Issue row to the active Work projection the frontend
// already receives. The Issue row carries only the backend's correlation
// (`related_work_refs`); every displayed field stays owned by the projection, so
// there is no second derivation of Work state and no new data path.
export function issueWorkRowForEntry(projection, entry) {
  const refs = Array.isArray(entry?.related_work_refs) ? entry.related_work_refs : [];
  if (refs.length === 0) return null;
  const works = Array.isArray(projection?.active_works) ? projection.active_works : [];
  if (works.length === 0) return null;
  const refIds = new Set(refs.map((ref) => ref?.id).filter(Boolean));
  const byId = works.find((work) => refIds.has(work?.id));
  if (byId) return byId;
  const refBranches = new Set(
    refs.map((ref) => normalizeWorkBranch(ref?.branch)).filter(Boolean),
  );
  if (refBranches.size === 0) return null;
  return works.find((work) => refBranches.has(normalizeWorkBranch(work?.branch))) || null;
}

// SPEC-3671 FR-007 / FR-009: the previews the given Issue window is responsible for
// mirroring. A preview whose host Issue window no longer exists is adopted by any Issue
// window so an auto-launched agent is never left unreachable.
export function issuePreviewWindowsForIssue(windows, issueWindowId, issueNumber) {
  const number = Number(issueNumber);
  if (!Number.isFinite(number)) return [];
  const list = Array.isArray(windows) ? windows : [];
  const knownIds = new Set(list.map((windowData) => windowData?.id).filter(Boolean));
  return list.filter((windowData) => {
    const placement = windowData?.placement;
    if (placement?.kind !== "issue_preview") return false;
    if (Number(placement.issue_number) !== number) return false;
    return (
      placement.issue_window_id === issueWindowId ||
      !knownIds.has(placement.issue_window_id)
    );
  });
}

// SPEC #3885 Phase 2 (T-004 / FR-006): the Issue row state model. A row shows
// exactly one primary badge, at most two pieces of secondary information, and at
// most two visible actions; the remaining actions go to the row's overflow menu.
// The model is pure so the limits are testable without the DOM.
const ISSUE_ROW_SECONDARY_LIMIT = 2;
const ISSUE_ROW_ACTION_LIMIT = 2;
const ISSUE_ROW_LIVE_AGENT_STATUSES = new Set(["running", "starting", "idle", "waiting", "error"]);
// SPEC #3885 FR-015: an agent that is still running can be stopped; one that
// already exited or errored offers RESTART in its window chrome instead.
const ISSUE_ROW_STOPPABLE_AGENT_STATUSES = new Set([
  "running",
  "starting",
  "idle",
  "waiting",
]);
const ISSUE_ROW_LAUNCH_NOW_STATES = new Set(["queued", "launch_failed", "agent_failed"]);
// Issue #3628 (AC-3): the states that hold a row out of the queue. Launch Now
// only opens the sheet of a start and never touches the hold, so returning a row to the
// queue *without* starting an agent had no control at all and meant hand-editing
// issue-monitor.json. Offered only where such a hold exists, so the button never
// promises a change that cannot happen.
const ISSUE_ROW_REQUEUE_STATES = new Set(["launch_failed", "agent_failed", "needs_human", "awaiting_measurement", "awaiting_verification"]);
const ISSUE_ROW_WORK_LANE_VIEWS = Object.freeze({
  closed: Object.freeze({ label: say`Finished`, tone: "done" }),
  remote: Object.freeze({ label: say`Remote`, tone: "remote" }),
  needs_attention: Object.freeze({ label: say`Needs attention`, tone: "needs-input" }),
  running: Object.freeze({ label: say`Active`, tone: "active" }),
  paused: Object.freeze({ label: say`Paused`, tone: "idle" }),
});

function issueEntryStateKey(entry) {
  return String(entry?.state || "open").toLowerCase() === "closed" ? "closed" : "open";
}

// Membership drives queue commands; the displayed column additionally reads lifecycle.
export function isIssueInTerminalQueue(entry) {
  return Number.isFinite(entry?.queue_position);
}

function issueStopReason(entry) {
  const message = String(entry?.error_message || "").trim();
  return entry?.monitor_state === "needs_human" && message.startsWith("stopped: ")
    ? message.slice("stopped: ".length) : null;
}

function issueLaunchAttemptsExhausted(entry) {
  return entry?.monitor_state === "needs_human" &&
    givenUp(entry.error_message).tries > 0;
}

function issueLaunchRecovery(entry) {
  if (!["queued", "launch_failed", "agent_failed", "needs_human"].includes(entry?.monitor_state)) return "";
  const message = String(entry?.error_message || "");
  if (/has invalid lineage|unrelated Work lineage/.test(message)) {
    return say`The branch belongs to older work. Close that work under Related Work, then return the issue to the queue.`;
  }
  if (/owner mismatch|owner or execution container mismatch/.test(message)) {
    return say`Another piece of work owns this branch. Check Related Work before starting again.`;
  }
  if (message.includes("Launch timed out: no window was created within")) {
    return say`No agent window opened in time. Return the issue to the queue to try again.`;
  }
  if (message.trim() && (["launch_failed", "agent_failed"].includes(entry.monitor_state) || issueLaunchAttemptsExhausted(entry))) {
    return entry.monitor_state === "agent_failed"
      ? say`Check the agent output, then return the issue to the queue.`
      : say`Fix the cause, then return the issue to the queue.`;
  }
  return "";
}

export function issueQueueColumn(entry, work = null, localLive = false) {
  if (localLive === true) return "active";
  if (issueEntryStateKey(entry) === "closed" || ["merged", "released"].includes(entry.monitor_state)) {
    return "done";
  }
  if (issueStopReason(entry) !== null) return "backlog";
  // Reservations, window status and historical Work activity are not child
  // liveness evidence. Keep their existing action/authority rules separate.
  if (["needs_human", "awaiting_measurement", "awaiting_verification", "blocked_by_claim", "launch_failed", "agent_failed"].includes(entry.monitor_state)) return "backlog";
  if (work?.status_category === "blocked") return "backlog";
  return isIssueInTerminalQueue(entry) ? "queued" : "backlog";
}

// FR-046: the headings of the Issues list, in the order a person should look at
// them. They are also the only names of an issue's state: a row adds the cause.
// `queued` and `backlog` keep their queue names because they are the two sides
// of the launch queue, the only headings a row can be moved between.
// FR-054: why an issue in the launch queue does not start now. The project's
// own reasons come before the issue's: they hold every row. `null` means
// nothing holds it and the next free agent starts it.
function issueWaitReason({ entry, state, status, counts, at = value => value }) {
  const github = Object.values(status?.github_budget || {}).filter(resource => resource?.throttled === true)
    .map(resource => resource.backoff_until).filter(Boolean).sort().at(-1);
  // `code` is the scheduler's name of the same reason, where it has one.
  const project = (text, code = "") => ({ scope: "project", text, code });
  if (status?.drain) return project(say`The project is stopping. Agents finish their work, and nothing new starts.`);
  if (state === "disabled" && status?.enabled !== true) return project(say`The project is stopped. Start it, and the queue goes on from the top.`, "auto_start_stopped");
  if (state === "auth_required") return project(say`An AI tool needs you to sign in again. The queue goes on after that.`, "tool_sign_in");
  if (state === "update_drain") return project(say`gwt is getting ready to update. The queue goes on after the update.`);
  if (state === "github_budget_hold") {
    return project(github ? say`GitHub's request limit is reached. The queue goes on ${at(github)}.`
      : say`GitHub's request limit is reached. The queue goes on when it resets.`);
  }
  if (state === "quota_hold") {
    const { provider, reset_at: until } = status?.quota_hold ?? {};
    return project([until ? say`The AI tool's limit is reached. The queue goes on ${at(until)}.` : say`The AI tool's limit is reached. The queue goes on when it resets.`,
      freeResetHint({ provider, until }).trim()].filter(Boolean).join(" "), "usage_limit");
  }
  if (state === "settings_required") return project(say`No account on this computer can work on tasks yet. Add one in Tools and accounts, then turn this off and on again.`, "settings_missing");
  if (state === "error") return project(say`The last check of the queue failed. gwt tries again by itself.`);
  if (entry?.monitor_state === "not_ready") {
    return { scope: "issue", text: startWaitLabel(startWaitsOf(entry)[0]) || said(String(entry.exclusion_reason || entry.error_message || "").trim())
      || say`The issue has no acceptance criteria or plan yet. It starts once they are written.` };
  }
  if (counts?.maxActive > 0 && counts.active >= counts.maxActive) {
    return project(counts.maxActive === 1 ? say`The one place is in use. The next task starts when its task finishes.`
      : say`All ${counts.maxActive} places are in use. The next task starts when one of them finishes.`, "slots_full");
  }
  return null;
}

// What the scheduler leaves out of its status while there is none of it. The
// last one received must not stand in for it: a task that is back in the queue
// is not stopped any more.
const SENT_ONLY_WHEN_SET = Object.freeze({
  task_stops: undefined, person_stops: undefined, incident: undefined, decision_waits: undefined, delivery_limits: undefined,
  queued_under_other_names: undefined, queued_elsewhere: undefined, automatic_start_notice: undefined, max_active_last_change: undefined,
  update_drain: undefined, update_drain_release: undefined, provider_quota_holds: undefined,
});

const ISSUE_STOPPED_MONITOR_STATES = new Set([
  "awaiting_measurement", "awaiting_verification", "blocked_by_claim", "blocked_by_dependency",
]);

// `agentStatuses` are the reported states of the windows of the live agents.
// `asked` is the task's state in the navigation (side-list.js), which knows
// whom a waiting agent waits for: the person, or nobody ("paused").
function issueListGroup(entry, work = null, localLive = false, agentStatuses = [], asked = null) {
  const group = ownIssueListGroup(entry, work, localLive, agentStatuses, asked);
  // A failure that nothing goes on with any more only stands still.
  return group === "error" && asked === "stopped" ? "stopped" : group;
}

function ownIssueListGroup(entry, work, localLive, agentStatuses, asked) {
  const column = issueQueueColumn(entry, work, localLive);
  // A decision about it waits, whatever its agent does meanwhile.
  if (asked === "waiting" && column !== "done") return "needs";
  // The window of an agent stays open after the merge, and holds no work.
  if (["merged", "released"].includes(entry?.monitor_state) && !(entry.own_checks > 0) && !entry.human_attention
    && agentStatuses.length > 0 && agentStatuses.every(status => status === "idle")) return "done";
  if (column === "active") {
    if (issueEntryStateKey(entry) === "closed") return "active";
    if (agentStatuses.includes("waiting") && [null, "paused"].includes(asked)) return asked ? "stopped" : "needs";
    const works = agentStatuses.some(status => ["running", "starting"].includes(status));
    if (agentStatuses.length > 0 && (agentStatuses.every(status => status === "error") || (asked === "error" && !works))) return "error";
    // gwt gave it up. The Project Manager looks at it first, and the person
    // only once a question is there (decision-queue FR-019).
    return entry?.human_attention && !works ? "stopped" : "active";
  }
  if (column !== "backlog") return column;
  if (issueStopReason(entry) !== null) return "stopped";
  if (entry?.own_checks > 0) return "needs";
  if (entry?.monitor_state === "needs_human") return "stopped";
  if (["launch_failed", "agent_failed"].includes(entry?.monitor_state)) return "error";
  return ISSUE_STOPPED_MONITOR_STATES.has(entry?.monitor_state) || work?.status_category === "blocked"
    ? "stopped" : "backlog";
}

// What the agent of this work said it waits for, while its last post says so.
const agentStuck = work => work?.status_category !== "blocked" ? null
  : [work, ...(work.works || [])].flatMap(item => item.agents || []).find(agent => agent.stuck)?.stuck ?? null;
// What a stuck task waits for: its own state says it, or its agent did.
const stuckOn = (group, entry, work) => group === "stopped" || entry.own_checks > 0 ? stuckView(entry.stuck ?? agentStuck(work)) : null;

function issueRowPrimaryView({ entry, attention, inlineWindow, surfaceWindow, localLive = null }) {
  if (issueStopReason(entry) !== null) return { key: "monitor:held", label: say`Stopped`, tone: "idle" };
  const live = inlineWindow || surfaceWindow;
  if (live && localLive !== false) {
    const view = issuePreviewStatusView(live);
    if (ISSUE_ROW_LIVE_AGENT_STATUSES.has(view.status)) {
      return { key: `agent:${view.status}`, label: view.label, tone: view.tone };
    }
  }
  const monitor = monitorStateView(entry?.monitor_state);
  if (entry?.own_checks > 0) return { key: "monitor:own_checks", label: say`Ready to check`, tone: "needs-input" };
  if (monitor) {
    return { key: `monitor:${monitor.state}`, label: monitor.label, tone: monitor.tone };
  }
  const lane = ISSUE_ROW_WORK_LANE_VIEWS[attention?.lane];
  if (lane) {
    if (attention.lane === "running" && localLive === false) {
      return { key: "work:recorded", label: say`Recorded work`, tone: "idle" };
    }
    return { key: `work:${attention.lane}`, label: lane.label, tone: lane.tone };
  }
  return issueEntryStateKey(entry) === "closed"
    ? { key: "issue:closed", label: say`Closed`, tone: "done" }
    : { key: "issue:open", label: say`Open##state`, tone: "idle" };
}

function issueQueuePriorityLabel(entry) {
  if (entry.priority_reason === "pm_demoted") return say`Normal · PM demoted`;
  return entry.priority === "urgent" ? say`Urgent` : say`Normal`;
}

function legacyMonitorExclusionReason(entry) {
  return monitorStateView(entry?.monitor_state)?.state === "source_excluded" &&
    ["hold label: hold", "excluded by label: hold"].includes(String(entry?.exclusion_reason || "").trim().toLowerCase())
    ? say`This exclusion was reported by an older monitor. Refresh to confirm queue membership.` : "";
}

function issueRowFacts({ entry, work, attention, primary, localLive = null }) {
  const items = [];
  if (issueEntryStateKey(entry) === "closed" && primary.key !== "issue:closed") {
    items.push({ kind: "chip", key: "closed", label: say`Closed` });
  }
  // Every gate holding a queued Issue, the ones about the Issue itself first.
  const startWaits = startWaitsOf(entry);
  const exclusion = legacyMonitorExclusionReason(entry) || startWaitLabel(startWaits[0]) ||
    String(entry?.exclusion_reason || "").trim() ||
    (primary.key === "monitor:source_excluded" ? say`Source trust review is required before automatic launches.` : "");
  const stopReason = issueStopReason(entry);
  const recovery = stopReason === null ? issueLaunchRecovery(entry) : "";
  const failureReason = stopReason ?? (["launch_failed", "agent_failed", "needs_human"].includes(entry?.monitor_state) || recovery
    ? String(entry?.error_message || "").trim() : "");
  const attentionReason =
    attention?.lane === "needs_attention" ? String(attention.reason || "").trim() : "";
  const cleanupPending = (issueEntryStateKey(entry) === "closed" || ["merged", "released"].includes(entry?.monitor_state)) &&
    issueQueueColumn(entry, work, localLive) === "active";
  const canonicalHuman = entry?.monitor_state === "needs_human" && Object.hasOwn(entry, "human_attention");
  const steeringReason = entry?.steering_attention?.reason
    ? entry?.readiness_diagnosis || failureReason || exclusion || entry.steering_attention.reason : "";
  const reason = reviewInWords(cleanupPending ? say`Session cleanup pending`
    : stopReason ?? (canonicalHuman ? entry.human_attention?.reason || ""
      : steeringReason || entry?.review_attention?.reason || entry?.readiness_diagnosis || failureReason || exclusion || attentionReason));
  // Who stopped the task, and the agent that is stuck, wrote their own words.
  const written = !cleanupPending && (stopReason !== null || reason === attentionReason);
  if (reason) {
    const title = reason === exclusion && startWaits.length > 1
      ? startWaits.map(startWaitLabel).join("\n") : "";
    items.push({ kind: "reason", key: "reason", label: written ? reason : said(reason), ...(title ? { title } : {}) });
  }
  // The Issues the agent of this one works on too.
  const bundle = Array.isArray(entry?.dependency?.bundle_with) ? entry.dependency.bundle_with : [];
  if (bundle.length && !entry.dependency.bundled_with) {
    items.push({ kind: "chip", key: "bundle", label: say`With ${bundle.map((number) => `#${number}`).join(", ")}`,
      title: say`One agent works on these issues together.` });
  }
  if (recovery) items.push({ kind: "reason", key: "recovery", label: recovery, title: recovery });
  if (localLive === false && entry?.blocked_by_owner) {
    items.push({ kind: "chip", key: "elsewhere", label: say`Claimed elsewhere`, title: entry.blocked_by_owner });
  } else if (localLive === false && primary.key !== "work:recorded" && (Number(work?.active_agents) > 0 || entry?.monitor_state === "launched")) {
    items.push({ kind: "chip", key: "recorded", label: say`Recorded work` });
  }
  if (Number.isFinite(entry?.queue_position)) {
    const terminal = String(entry?.queue_terminal || "").trim();
    items.push({
      kind: "chip",
      key: "queue",
      label: [`${say`Queue##place`} ${entry.queue_position}`, terminal, entry.queued_by].filter(Boolean).join(" · "),
    });
    if (entry.priority === "urgent" || entry.priority_reason === "pm_demoted") {
      items.push({ kind: "chip", key: "queue-priority", label: issueQueuePriorityLabel(entry) });
    }
  }
  if (work?.pr_number) {
    const prState = String(work.pr_state || "").trim();
    items.push({
      kind: "chip",
      key: "pr",
      label: prState ? `PR #${work.pr_number} · ${prStateText(prState)}` : `PR #${work.pr_number}`,
      title: work.pr_url || "",
    });
  }
  if (entry?.is_spec) {
    items.push({ kind: "chip", key: "spec", label: say`Spec` });
  }
  return items;
}

const issueRowSecondaryItems = context => issueRowFacts(context).slice(0, ISSUE_ROW_SECONDARY_LIMIT);

function issueRowActionOrder({ entry, work, attention, inlineWindow, surfaceWindow }) {
  const workActions = ["continue-work", "cleanup-work"];
  // SPEC #3885 FR-015: stopping the agent is always last and always in the
  // overflow menu, so a live run is never one stray click away from ending.
  if (surfaceWindow) {
    return {
      order: ["focus-surface-window", ...workActions, "stop-agent"],
      limit: 1,
    };
  }
  if (inlineWindow) {
    return {
      order: ["windowize-issue-preview", ...workActions, "stop-agent"],
      limit: 1,
    };
  }
  const monitor = monitorStateView(entry?.monitor_state);
  switch (monitor?.state) {
    case "queued":
      return {
        order: ["launch-now", "queue-remove", "move-up", "move-down", ...workActions],
      };
    case "awaiting_measurement":
    case "awaiting_verification":
      return { order: ["requeue-issue", ...workActions] };
    case "launch_failed":
    case "agent_failed":
      return {
        order: [
          "launch-now",
          "requeue-issue",
          "continue-work",
          "cleanup-work",
        ],
      };
    case "merged":
    case "released":
      return { order: ["cleanup-work", "continue-work"] };
    case "needs_human":
      return { order: ["requeue-issue", "continue-work", "cleanup-work"] };
    case "launching":
    case "launched":
      return { order: ["continue-work", "cleanup-work"] };
    default:
      break;
  }
  if (monitor) {
    return { order: workActions };
  }
  if (work) {
    return {
      order:
        attention?.lane === "closed"
          ? ["cleanup-work", "continue-work"]
          : workActions,
    };
  }
  // SPEC #3165 TQ-9: a Backlog Issue is the one the user puts into the queue.
  // This is the requested feature's main direction, so it sits on the row next
  // to "Start an agent" rather than behind a separate surface.
  return {
    order: issueEntryStateKey(entry) === "open" ? ["queue-push", "launch-agent"] : [],
  };
}

function issueRowActionAvailable(action, { entry, work, queue, inlineWindow, surfaceWindow }) {
  const monitor = monitorStateView(entry?.monitor_state);
  switch (action) {
    case "stop-agent": {
      const live = inlineWindow || surfaceWindow;
      return (
        Boolean(live) &&
        ISSUE_ROW_STOPPABLE_AGENT_STATUSES.has(issuePreviewStatusView(live).status)
      );
    }
    case "launch-now":
      return ISSUE_ROW_LAUNCH_NOW_STATES.has(monitor?.state);
    case "queue-push":
      return issueEntryStateKey(entry) === "open" && !monitor;
    case "queue-remove":
      return Boolean(Number.isFinite(entry?.queue_position));
    case "requeue-issue":
      return ISSUE_ROW_REQUEUE_STATES.has(monitor?.state) && entry?.waits_for_answer !== true;
    case "move-up":
    case "move-down":
      return Boolean(queue) && Number.isFinite(queue.index) && queue.index >= 0;
    case "continue-work":
      return Boolean(work);
    case "cleanup-work":
      return Boolean(work && (work.cleanup_candidate || work.cleanup_blocked_reason));
    case "open-window":
      return Boolean(inlineWindow || surfaceWindow);
    case "move-to-top":
      return Boolean(queue) && Number.isFinite(queue.index) && queue.index >= 0;
    case "open-pr":
      return Boolean(String(work?.pr_url || "").trim());
    default:
      return true;
  }
}

export function issueRowStateModel({
  entry,
  work = null,
  attention = null,
  inlineWindow = null,
  surfaceWindow = null,
  queue = null,
  localLive = null,
} = {}) {
  const context = { entry, work, attention, inlineWindow, surfaceWindow, queue, localLive };
  const primary = issueRowPrimaryView(context);
  const secondary = issueRowSecondaryItems({ ...context, primary });
  const { order, limit = ISSUE_ROW_ACTION_LIMIT } = issueRowActionOrder(context);
  const available = order.filter((action) => issueRowActionAvailable(action, context));
  return {
    primary,
    secondary,
    actions: available.slice(0, limit),
    overflow: available.slice(limit),
  };
}

// What an issue is held for, in the words its Issues row shows.
export function issueWaitingReason(entry) {
  return (entry && issueRowSecondaryItems({ entry, primary: issueRowPrimaryView({ entry }) })
    .find(item => item.key === "reason")?.label) || "";
}

// SPEC #3885 Phase 5 (T-035 / FR-023): the detail pane's AC progress. Only the
// `- [ ] AC-N:` checklist lines count — the same shape Issues'
// readiness gate reads — so the gauge never disagrees with "Missing AC".
// Open Issues whose title shares at least half of its letter pairs with
// `title`, the closest first. Pairs of letters also work for text without
// spaces between its words.
function similarIssues(title, entries) {
  const pairs = text => {
    const letters = String(text || "").toLowerCase().replace(/[\s\p{P}\p{S}]+/gu, " ").trim();
    return new Set(Array.from({ length: Math.max(0, letters.length - 1) }, (_, at) => letters.slice(at, at + 2)));
  };
  const wanted = pairs(title);
  if (wanted.size < 4) return [];
  return entries.filter(entry => entry && !entry.is_spec && entry.state !== "closed").map(entry => {
    const own = pairs(entry.title);
    return { entry, share: [...wanted].filter(pair => own.has(pair)).length / Math.max(1, Math.min(wanted.size, own.size)) };
  }).filter(item => item.share >= 0.6).sort((a, b) => b.share - a.share).slice(0, 2).map(item => item.entry);
}

const ISSUE_ACCEPTANCE_LINE = /^\s*[-*]\s+\[([ xX])\]\s+(AC-\d+):\s*(.*)$/;

// Source lines own the gauge. Only borrow formatting from matching task
// paragraphs, including nested lists, without mutating the full Issue body.
function* acceptanceTasks(nodes) {
  for (const block of nodes) {
    if (block.type !== "list") continue;
    for (const task of block.items) {
      if (typeof task.checked === "boolean") yield task;
      yield* acceptanceTasks(task.children);
    }
  }
}

export function issueAcceptanceProgress(markdown, nodes = []) {
  // Count every source row as before. Only the Markdown parser knows which
  // rows are real tasks rather than examples inside code or comments (#8905).
  const items = [];
  const byLine = new Map();
  const lines = String(markdown || "").split(/\r?\n/);
  for (const [index, line] of lines.entries()) {
    const match = ISSUE_ACCEPTANCE_LINE.exec(line);
    if (!match) continue;
    const item = { id: match[2], done: match[1] !== " ", text: match[3].trim() };
    items.push(item);
    byLine.set(index + 1, item);
  }
  for (const task of acceptanceTasks(nodes)) {
    const paragraph = task.children[0];
    if (paragraph?.type !== "paragraph" || paragraph.children[0]?.type !== "text") continue;
    const [first, ...rest] = paragraph.children;
    const match = /^(AC-\d+):\s*/.exec(first.text);
    if (!match) continue;
    const text = first.text.slice(match[0].length);
    const matches = item => item && !item.nodes && item.id === match[1] && item.done === task.checked;
    let item = byLine.get(task.source_line);
    if (task.source_line == null) {
      // Older trees have no positions. Leave ambiguous rows literal.
      const candidates = items.filter(matches);
      const hint = text || rest[0]?.text || rest[0]?.children?.[0]?.text;
      const compatible = candidates.length > 1 && hint
        ? candidates.filter(row => row.text.includes(hint)) : candidates;
      if (compatible.length === 1) item = compatible[0];
    }
    if (!matches(item)) continue;
    item.nodes = [{ type: "paragraph", children: [{ type: "text", text }, ...rest] }];
  }
  return { items, done: items.filter((item) => item.done).length, total: items.length };
}

// SPEC #3885 Phase 5 (T-035 / FR-023): one action band per state, at most three
// visible actions plus ⋯. queue = Launch now / Move to top, running = Open
// window / Move to top (⋯ keeps Requeue and Stop), done = Open PR. Every other
// state falls back to the row's own order. Only actions the row model would
// allow are offered, so the band never shows a button that cannot act.
const ISSUE_DETAIL_ACTION_LIMIT = 3;
const ISSUE_DETAIL_TERMINAL_ACTIONS = new Set(["windowize-issue-preview", "focus-surface-window"]);

function issueDetailPhase({ entry, inlineWindow, surfaceWindow }) {
  const monitor = monitorStateView(entry?.monitor_state)?.state;
  if (inlineWindow || surfaceWindow || monitor === "launching" || monitor === "launched") {
    return "running";
  }
  if (monitor === "queued") return "queue";
  if (monitor === "merged" || monitor === "released" || issueEntryStateKey(entry) === "closed") {
    return "done";
  }
  return "other";
}

export function issueDetailActionModel(context = {}) {
  const phase = issueDetailPhase(context);
  const row = issueRowStateModel(context);
  const rowActions = [...row.actions, ...row.overflow].filter(
    (action) => !ISSUE_DETAIL_TERMINAL_ACTIONS.has(action),
  );
  // The detail pane has always offered to start an agent for an open Issue with no
  // agent; the fallback band keeps it even where the row itself omits it.
  if (phase === "other" && issueEntryStateKey(context.entry) === "open" &&
      !rowActions.includes("launch-agent")) {
    rowActions.push("launch-agent");
  }
  const preferred =
    phase === "queue"
      ? ["launch-now", "move-to-top"]
      : phase === "running"
        ? ["open-window", "move-to-top"]
        : phase === "done"
          ? ["open-pr"]
          : rowActions.slice(0, ISSUE_DETAIL_ACTION_LIMIT);
  const actions = preferred
    .filter((action) => issueRowActionAvailable(action, context))
    .slice(0, ISSUE_DETAIL_ACTION_LIMIT);
  const overflow = rowActions.filter((action) => !actions.includes(action));
  return { phase, actions, overflow };
}

// SPEC #3885 T-005 / FR-003a: the Agents view of a Windowized agent. The link back
// to the Issue comes from the Work projection's agent rows (window id or session
// id) or from the ids this surface itself Windowized; only windows shown in
// Agents count, so a preview that returned to the row is never doubled.
export function issueSurfaceAgentWindowsForIssue(windows, work, rememberedIds, issueNumber) {
  const list = Array.isArray(windows) ? windows : [];
  const agents = Array.isArray(work?.agents) ? work.agents : [];
  const windowIds = new Set(agents.map((agent) => agent?.window_id).filter(Boolean));
  const sessionIds = new Set(agents.map((agent) => agent?.session_id).filter(Boolean));
  const remembered =
    rememberedIds instanceof Set ? rememberedIds : new Set(rememberedIds || []);
  const wanted = Number(issueNumber);
  return list.filter((windowData) => {
    if (!windowData?.id) return false;
    if (isContainedPlacement(windowData)) return false;
    // SPEC #3885 FR-011: a Windowized agent carries its Issue durably, so a
    // window that names a different Issue is never this row's Agents view. The
    // Work-projection and remembered-id paths below only prove "this agent is shown in
    // Agents", not which Issue owns it, and without this fence one Windowize
    // gives every Issue without an agent the same Agents view.
    const linked = Number(windowData.linked_issue_number);
    if (Number.isFinite(linked) && Number.isFinite(wanted) && linked !== wanted) {
      return false;
    }
    if (Number.isInteger(wanted) && wanted > 0 && linked === wanted) return true;
    if (remembered.has(windowData.id) || windowIds.has(windowData.id)) return true;
    return Boolean(windowData.session_id) && sessionIds.has(windowData.session_id);
  });
}

// SPEC #3885 Phase 2b (T-015 / FR-011): the Agents view of a Windowized agent is one
// composite piece — an Issue header above the interactive terminal — not a bare
// terminal window. The header reuses the row's own badge and secondary vocabulary so
// the same agent reads identically in the list and in Agents.
const ISSUE_WINDOW_HEADER_ACTION_LIMIT = 2;

const ISSUE_WINDOW_HEADER_ACTIONS = Object.freeze([
  Object.freeze({
    action: "open-issue",
    label: say`Open task`,
    aria: (number) => say`Open task #${number} in Tasks`,
  }),
]);

export function issueWindowHeaderModel({
  windowData = null,
  entry = null,
  work = null,
  attention = null,
} = {}) {
  // FR-013: a session with no Issue behind it stays a bare terminal window.
  if (windowData?.is_pm || windowData?.preset === "shell") return null;
  const issueNumber = Number(windowData?.linked_issue_number);
  if (!Number.isFinite(issueNumber) || issueNumber <= 0) return null;
  // The header is the Agents view only; in the list the same agent is the row's
  // read-only status row, and two headers for one agent would double the controls.
  if (isContainedPlacement(windowData)) return null;
  const primary = issueRowPrimaryView({
    entry,
    attention,
    inlineWindow: null,
    surfaceWindow: windowData,
  });
  return {
    issueNumber,
    title: String(entry?.title || "").trim(),
    primary,
    secondary: issueRowSecondaryItems({ entry, work, attention, primary }),
    actions: ISSUE_WINDOW_HEADER_ACTIONS.slice(0, ISSUE_WINDOW_HEADER_ACTION_LIMIT).map(
      (view) => ({
        action: view.action,
        label: view.label,
        aria: view.aria(issueNumber),
      }),
    ),
  };
}

// The state of a pull request is read less often than the task's: one that was
// open when the task ended says nothing about now.
const taskEnded = entry => issueEntryStateKey(entry) === "closed" || ["merged", "released"].includes(entry?.monitor_state);

const PR_STATE_NAMES = { open: say`Open##pr`, closed: say`Closed##pr`, merged: say`Merged` };
const inOneText = sentences => sentences.reduce((before, sentence) => say`${before}. ${sentence}`);

// FR-053: what gwt already read about the pull request. Nothing is asked
// from GitHub here, and what was not observed is never shown as passed.
function issuePullRequestFacts(work, record, ended) {
  const state = String(work?.pr_state || "").trim();
  if (ended && /^open$/i.test(state)) return [[say`State`, say`Not read since the task ended`]];
  const facts = [[say`State`, state ? PR_STATE_NAMES[state.toLowerCase()] ?? state[0].toUpperCase() + state.slice(1).toLowerCase() : say`Not observed`]];
  const settled = ["merged", "closed"].includes(state.toLowerCase());
  if (!record || settled) return facts;
  // The scheduler names each closed input as "<input>: <detail>".
  const closed = new Map(String(record.gate_hold?.reason || "").split("; ").filter(Boolean).map(item => {
    const at = item.indexOf(": ");
    return at < 0 ? ["hold", item] : [item.slice(0, at), item.slice(at + 2)];
  }));
  const passed = record.phase === "delivering";
  const checks = closed.get("ci")?.replace(/^required checks of \S+ not passed: /, "");
  if (checks) {
    const named = suffix => checks.split(", ").filter(check => check.endsWith(suffix)).map(check => check.slice(0, -suffix.length));
    const failed = named(" (failed)"), waiting = [...named(" (pending)"), ...named(" (not reported)")];
    const results = [failed.length ? say`Failed: ${failed.join(", ")}` : "", waiting.length ? say`Not finished: ${waiting.join(", ")}` : ""].filter(Boolean);
    facts.push([say`Checks`, results.length ? inOneText(results) : said(checks), failed.map(check => ({ name: check, url: record.gate_hold.failed_checks?.[check] })).filter(({ url }) => /^https:\/\//.test(url))]);
  } else if (passed || (record.gate_hold && !closed.has("branch protection"))) facts.push([say`Checks`, say`Passed`]);
  if (record.review_failure) {
    const { criteria = [], findings = [] } = record.review_failure;
    facts.push([say`Review`, [say`Changes needed`, ...criteria.map(item => `${item.id}: ${item.evidence}`), ...findings].join("\n")]);
  } else if (closed.get("review") === "changes requested on GitHub") facts.push([say`Review`, say`Changes requested on GitHub`]);
  else if (passed || (record.gate_hold && !closed.has("review"))) facts.push([say`Review`, say`Passed`]);
  else if (record.review_dispatch_hold) facts.push([say`Review`, say`Waiting to start: ${said(record.review_dispatch_hold.reason)}`]);
  else if (record.phase === "reviewing") facts.push([say`Review`, say`In progress`]);
  const merge = [
    said(closed.get("mergeability")),
    closed.has("acceptance") ? say`The acceptance criteria changed after the work started` : "",
    closed.has("sha") ? say`New commits arrived after the review` : "",
    closed.has("branch protection") ? say`The base branch has no required checks gwt could confirm` : "",
    said(closed.get("hold")),
  ].filter(Boolean);
  if (merge.length) facts.push([say`Merge`, say`On hold: ${inOneText(merge)}`]);
  else if (closed.has("approval")) facts.push([say`Merge`, say`Waiting for an approval on GitHub. It merges by itself after that.`]);
  else if (closed.has("checking")) facts.push([say`Merge`, say`GitHub is still checking whether it can be merged.`]);
  else if (passed) facts.push([say`Merge`, say`Ready. Waiting for GitHub to merge it.`]);
  if (record.attempts > 1) facts.push([say`Attempts`, String(record.attempts)]);
  return facts;
}

export function createKnowledgeKanbanSurface({
  send,
  parentThemeForIssue = () => undefined,
  loadIssueThemes = () => {},
  reloadIssueThemes = () => {},
  taskAddedModel = createUiStateStore({ reply: {} }),
  startNoteModel,
  // The project's themes as `project-themes.js` derived them.
  issueThemes = () => ({ themes: [], truncated: false, completedToday: null }),
  // What the person asked the PM: its record, as `project-requests.js` reads it.
  requests = () => ({ overview: null, problem: null }),
  openRequest = () => {},
  finishedWork = createFinishedWork({ send: () => {} }),
  todayTokens = () => null,
  // The one project stop/start: what `ProjectAutonomy` needs.
  projectAutonomy = () => ({ autonomy: null }),
  openShell = null,
  openWindow,
  openReports = () => {},
  specsForIssue = () => [],
  // An issue was opened: reads what it takes care of in its specs.
  readSpecRules = () => {},
  currentProjectRoot = () => undefined,
  // Semantic search must never use the reconnect queue. This dependency
  // performs one atomic OPEN check + socket.send and reports whether the
  // frame was written; a false result is owned by the retry lifecycle.
  sendKnowledgeSemanticSearchNow = () => false,
  // (text, { title, action }) => Promise<boolean>: gwt's own question.
  confirm,
  windowMap,
  workspaceWindowById,
  isKnowledgeWindowVisible = () => true,
  getWorkspaceWindows,
  windowCatalogModel,
  agentActivityModel,
  // The state of a task in the navigation, and its changes.
  taskAsked = { of: () => null, subscribe: null },
  scheduleFrame,
  pendingIndexOpenTargetsByPreset,
  knowledgeKindForPreset,
  focusWindowLocally,
  sendWindowFocus,
  focusOrSpawnPreset,
  startByHand = null,
  launchPending,
  // SPEC-3671 FR-007 / FR-008 / FR-010: the Issue preview pane. The terminal
  // runtime factory is the shared one from app.js; `readOnly` keeps every input
  // path unattached. `windowizeIssuePreviewWindow` performs the Agents handoff.
  createTerminalRuntime,
  windowDisplayTitle,
  windowRoleBadgeLabel,
  windowizeIssuePreviewWindow,
  // Issue #3884: the Issue row status row reads the agent's live activity line
  // (backend dynamic title detail / status detail) and the instant its runtime
  // state was last observed to change.
  windowActivityDetail,
  windowRuntimeStateSince,
  // SPEC-3671 FR-012 / FR-013: Work state and Work actions on the Issue row. The
  // projection and the derivation helpers are the Work surface's own — the Issue
  // surface never re-derives lifecycle or attention rules.
  getActiveWorkProjection,
  renderOtherWork = () => {},
  workAttentionFor,
  formatWorkLifecycleLabel,
  continueWork,
  openWorkspaceCleanup,
  // SPEC #3206 FR-017: surface errors (Issues last_error, Issue window
  // load/search failures) are reported to the notification center as error
  // rows; the bell + drawer are the single place diagnostic text is read.
  // Issue #5284 retains only linked state badges in the Issue window. Pure
  // seams keep the surface independent of the center's DOM shape.
  reportSurfaceError = () => {},
  resolveSurfaceError = () => {},
  reportSurfaceNotice = () => {},
  openSurfaceNotice = () => false,
  openLastingNotice = () => false,
  // FR-050: the ways from an Issue to Home and to its theme.
  openHome = () => {},
  openChat = () => openHome(),
  openDecisions = () => {},
  githubStop = () => null,
  // Tools and accounts, where the accounts that work on tasks are kept.
  openAccounts = () => {},
  openGithubSignIn = () => {},
  askProjectManager = () => {},
  openTheme = () => {},
  // Opens the task of an issue; false when nobody worked on it yet, which is
  // all that `probe` asks.
  openTask = () => false,
  // The conversation of an agent that works on no issue.
  openLoneAgent = () => {},
  // What the scheduler holds of a stop of this task, in words.
  taskStop = () => null,
  taskReplies,
  // The page's own project, whose questions are answered here.
  projectKey = "",
  // The model that an agent's window was measured to run on, its account, and
  // why gwt started it on that one.
  agentModel = () => null,
  agentAccount = () => null,
  agentAccountChoice = () => null,
  toolName = id => id,
  openSpec = () => {},
  // (iso) => { text, title }: a time as the other screens write it.
  formatTime = value => ({ text: value, title: value }),
  formatResume = value => ({ text: say`at ${value}`, title: value }),
}) {
      const knowledgeBridgeStateMap = new Map();
      let knowledgeTransportOnline = false;
      function issueQueueSourceExplanation(entry) {
        switch (entry.queued_by) {
          case "auto-refill": return say`An earlier version of gwt added this issue to the launch queue by itself.`;
          case "urgent": return say`The urgent label added this issue to the launch queue.`;
          case "operator": return say`An operator added this issue to the launch queue.`;
          default: return entry.queued_by ? say`Reported queue source: ${entry.queued_by}.` : say`The queue source has not been reported.`;
        }
      }

      function issueStateExplanation(primary, entry) {
        if (["agent:error", "monitor:agent_failed"].includes(primary.key)) {
          const cause = String(entry?.error_message || "").trim();
          return [say`The agent session reported an error.`, said(cause) || say`No error details were reported by the agent or the scheduler.`].join(" ");
        }
        const legacyReason = legacyMonitorExclusionReason(entry);
        if (primary.key === "monitor:source_excluded" && legacyReason) return legacyReason;
        const meanings = {
          "monitor:queued": say`This task is queued. The scheduler starts it when a place is free.`,
          "monitor:awaiting_measurement": say`Only measurement evidence remains after the merged work. Update the acceptance criteria when observations finish, or return the issue to the queue if implementation work remains.`,
          "monitor:awaiting_verification": say`Only release, main or another host verification remains after the merged work. Update the acceptance criteria after verification, or explicitly return the issue to the queue when verification can run.`,
          "monitor:own_checks": say`The change is merged. Open the task and say whether it works as it should.`,
          "monitor:not_ready": say`This task does not yet meet the scheduler's launch requirements, such as a usable plan and tasks.`,
          "monitor:source_excluded": say`This issue requires source trust triage before automatic launches.`,
          "monitor:launching": say`The scheduler is starting an agent for this task.`,
          "monitor:launched": say`The scheduler started an agent for this task.`,
          "monitor:merged": say`The current execution is complete; the GitHub issue may remain open until release.`,
          "monitor:released": say`This execution was released after completion or confirmed delivery. The GitHub issue may remain open.`,
          "monitor:launch_failed": say`The scheduler could not start an agent for this task.`,
          "monitor:agent_failed": say`The launched agent did not complete this issue successfully.`,
          "monitor:blocked_by_claim": say`Another agent holds the execution claim, so the scheduler will not start the same work twice.`,
          "monitor:skipped": say`The scheduler skipped this task during its scan.`,
          "monitor:needs_human": say`gwt does not start this task again by itself. The Project Manager looks at it. You can also put it back in the queue.`,
          "monitor:held": say`This task was stopped. It does not start again until it is put back in the queue.`,
          "agent:running": say`The agent is working on this issue.`,
          "agent:starting": say`The agent session is starting.`,
          "agent:idle": say`The agent is idle; its session remains available.`,
          "agent:waiting": say`The agent is waiting for input or approval before it can continue.`,
          "agent:stopped": say`The agent session has stopped; its output remains available.`,
          "agent:error": say`The agent session reported an error.`,
          "work:closed": say`This Work is completed or discarded.`,
          "work:remote": say`This Work is only available remotely.`,
          "work:needs_attention": say`This Work needs attention before it can continue.`,
          "work:running": say`This Work is active.`,
          "work:recorded": say`This Work records past activity; no local live agent has been observed.`,
          "work:paused": say`This Work is paused with no active agent.`,
          "issue:open": say`The issue is open on GitHub; this alone does not mean an agent is running.`,
          "issue:closed": say`The issue is closed on GitHub.`,
        };
        return meanings[primary.key] || say`Reported issue state: ${primary.label}.`;
      }
      // FR-017 bookkeeping: report each occurrence once (issue_monitor_status
      // is re-broadcast constantly; only a new diagnosis or failed scan counts) and
      // remember which of the two sources changed last for the summary line.
      const repositoryLabelsModel = createUiStateStore({}, { scheduleFrame });
      let repositoryLabelCatalogs = new Map();
      function applyRepositoryLabels(event) {
        if (!event.loaded) return;
        repositoryLabelsModel.update(state => {
          const key = event.project_root;
          if (JSON.stringify(state[key]) === JSON.stringify(event.labels)) return state;
          return { ...state, [key]: event.labels || [] };
        });
      }
      repositoryLabelsModel.subscribeFrame(state => state, catalogs => {
        repositoryLabelCatalogs = new Map(Object.entries(catalogs).map(([root, labels]) =>
          [root, new Map(labels.map(label => [label.name, label.color]))]));
        renderAllKnowledgeBridgeWindows();
      });
      let reportedSchedulerError = null;

      function schedulerErrorText() {
        return currentMonitorDiagnostic()?.message || "";
      }

      function currentMonitorDiagnostic() {
        const status = schedulerModel.read().status;
        return monitorDiagnostic({ message: status?.last_error,
          kind: status?.last_error_source,
          stage: status?.last_error_source === "scan_failure" ? status.last_scan_error?.phase : undefined });
      }

      const SCHEDULER_BLACKOUT_KEY = "issue-monitor:agent_blackout";
      let reportedSchedulerBlackout = false;
      const SCHEDULER_CAPACITY_KEY = "issue-monitor:capacity";
      let reportedSchedulerCapacity = "";
      let capacityOpened = false;

      // gwt keeps the notices of an outage and of a failure of Issues itself
      // (notification-toast-center FR-036). A page has a row of its own only
      // when the person removed gwt's and asked for the details again; it ends
      // with what it tells of.
      function syncSchedulerErrorReport() {
        syncSchedulerCapacityReport();
        const blackout = Boolean(schedulerModel.read().status?.agent_blackout);
        if (reportedSchedulerBlackout && !blackout) resolveSurfaceError(SCHEDULER_BLACKOUT_KEY);
        reportedSchedulerBlackout = blackout;
        const failure = currentMonitorDiagnostic()?.key ?? null;
        if (reportedSchedulerError && reportedSchedulerError !== failure) resolveSurfaceError(reportedSchedulerError);
        reportedSchedulerError = failure;
      }

      // gwt's log takes these errors in English, so only the screen translates.
      // They go to the log of errors too, so they are kept in English.
      const LOAD_TIMED_OUT = "Timed out loading cache-backed data", SUBTASK_NOT_SENT = "Could not edit the subtask. Reconnect and try again.";
      const LOAD_ERRORS = { [LOAD_TIMED_OUT]: say`Timed out loading cache-backed data`, [SUBTASK_NOT_SENT]: say`Could not edit the subtask. Reconnect and try again.` };
      const shownLoadError = message => LOAD_ERRORS[message] ?? said(message);

      function issueWindowErrorKey(windowId) {
        return `issue-window:${windowId}:load`;
      }

      function syncIssueWindowErrorReport(windowId, state) {
        const message = typeof state?.error === "string" ? state.error : "";
        if (message === (state.reportedError || "")) return;
        state.reportedError = message;
        if (message) {
          reportSurfaceError({ key: issueWindowErrorKey(windowId), title: say`Tasks`, message: shownLoadError(message) });
        } else {
          resolveSurfaceError(issueWindowErrorKey(windowId));
        }
      }

      const KNOWLEDGE_AUTO_REFRESH_INTERVAL_MS = 60000;
      let nextKnowledgeLoadRequestId = 1;
      let nextKnowledgeSearchRequestId = 1;
      let relatedWorkRefreshTimer = null;
      // Issue #5395: display/activity updates do not invalidate Issue correlation.
      function workAssociationKey(projection) {
        return JSON.stringify((projection?.active_works || [])
          .filter(work => work.linked_issue_numbers?.length)
          .map(work => [
            work.id, normalizeWorkBranch(work.branch),
            [...new Set(work.linked_issue_numbers || [])].sort((a, b) => a - b),
          ]).sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b))));
      }
      let issueWorkAssociationKey = workAssociationKey(getActiveWorkProjection?.());
      function schedulerCounts(status = {}, inboxByIssue = {}) {
        const count = value => Number.isInteger(value) && value >= 0 ? value : 0;
        // The queue of this computer counts too; a task that started is not in line.
        const line = (status.terminal_queue || []).filter(entry => entry.number !== status.active_issue_number
          && !["launching", "launched"].includes(inboxByIssue[entry.number]?.state)).length;
        return { queue: Math.max(count(status.queue_len), line), active: count(status.active_count),
          maxActive: count(status.max_active_agents ?? 1) };
      }

      const schedulerModel = createUiStateStore({ inboxByIssue: {}, inboxObserved: false, statusObserved: false, counts: schedulerCounts(),
        humanAttention: { count: null, summary: "", byIssue: {} },
        steeringAttention: { count: null, summary: "", byIssue: {} },
        reviewAttention: { count: null, summary: "", byIssue: {} },
        pmDecisionAttention: { count: null, summary: "", byWindow: {} },
        prReviewAttention: { count: null, summary: "", byIssue: {}, byWindow: {} },
        decisionAttention: { count: null, summary: "" }, status: {
        enabled: false,
        state: "disabled",
        queue_len: 0,
        active_count: 0,
        max_active_agents: 1,
        max_active_agents_override: null,
        agent_capacity: null,
        total_candidates: 0,
        autonomous_mode: false,
        quota_hold: null,
        github_budget: null,
      }}, { scheduleFrame });
      // Receive paths publish the window whose data changed; the synchronous
      // view pulls its current knowledge state without rendering in receive.
      const issueWindowViewModel = createUiStateStore({ windowId: null });
      // Receive publishes invalidation; the view owns projection/layout reads.
      const knowledgeEventRefreshModel = createUiStateStore({ kind: null, revision: 0 });
      const knowledgeAutoRefreshModel = createUiStateStore({ revision: 0 });
      const knowledgeCompletionViewModel = createUiStateStore({ windowId: null });


      // Issue #4366 AC-6b: what launches actually use while a provider hold
      // diverts them. Rendered on its own line so the saved settings above it
      // never appear to change because of a hold.
      function schedulerEffectiveLaunchText(effective) {
        if (!effective || typeof effective !== "object" || Array.isArray(effective)) {
          return "";
        }
        const reason = typeof effective.reason === "string" ? effective.reason.trim() : "";
        if (!reason) return "";
        const summary = typeof effective.summary === "string" ? effective.summary.trim() : "";
        const agent = typeof effective.agent_id === "string" ? effective.agent_id.trim() : "";
        const target = summary || agent;
        return target
          ? say`Launching with ${target} (${said(reason)})`
          : say`No launch candidate (${said(reason)})`;
      }

      function normalizedSchedulerQuotaHold(status) {
        const quotaHold = status?.quota_hold;
        if (!quotaHold || typeof quotaHold !== "object" || Array.isArray(quotaHold)) {
          return null;
        }
        const provider =
          typeof quotaHold.provider === "string" ? quotaHold.provider.trim() : "";
        const resetAt =
          typeof quotaHold.reset_at === "string" ? quotaHold.reset_at.trim() : "";
        return provider && resetAt ? { provider, reset_at: resetAt } : null;
      }

      function effectiveSchedulerState(status, quotaHold) {
        if (!status.enabled) return "disabled";
        const state = String(status.state || "idle");
        if (["disabled", "error", "auth_required"].includes(state)) {
          return state;
        }
        if (schedulerGitHubHeld(status)) return "github_budget_hold";
        if (
          quotaHold &&
          ["quota_hold", "active", "launching", "settings_required", "idle"].includes(state)
        ) {
          return "quota_hold";
        }
        return state === "quota_hold" ? "idle" : state;
      }

      function queuedIssueWaitReason(entry) {
        const { status, statusObserved, counts } = schedulerModel.read();
        if (!statusObserved) return null;
        return issueWaitReason({ entry, status, counts, at: value => formatResume(value).text,
          state: effectiveSchedulerState(status, status.quota_hold) });
      }

      function schedulerGitHubHeld(status) {
        const budget = status?.github_budget;
        return Boolean(status?.enabled && budget && typeof budget === "object")
          && Object.values(budget).some(resource => resource?.throttled === true);
      }

      // #5321: current backend failures remain red; history stays in the bell.
      // Which recorded failure "Issues details" opens. An outage outranks a
      // per-issue error (Issue #3628), and a hold is no failure.
      function schedulerDiagnosticsKey(state) {
        if (["disabled", "github_budget_hold", "quota_hold", "auth_required", "settings_required",
          "update_drain"].includes(state)) return "";
        if (schedulerModel.read().status.agent_blackout) return SCHEDULER_BLACKOUT_KEY;
        return state === "error" && currentMonitorDiagnostic()?.key || "";
      }

      function schedulerCapacityNotice() {
        const status = schedulerModel.read().status;
        const capacity = status.agent_capacity;
        if (!capacity) return null;
        const override = status.max_active_agents_override;
        const manual = Number.isInteger(override) && override > 0;
        const autoRetained = !manual && Number.isInteger(status.max_active_agents) && status.max_active_agents > 0;
        const machineWorkerLimit = Math.max(0, (capacity.machine_budget ?? 0)
          - (capacity.other_pm_agents ?? 0) - Math.max(capacity.own_pm_agents ?? 0, 1));
        const excess = manual ? override - machineWorkerLimit : 0;
        const incomplete = !capacity.measurement_complete;
        const attention = incomplete || excess > 0;
        const message = incomplete
          ? manual
            ? say`Measuring how many agents this computer can run. Your limit of ${override} stays; no action needed.`
            : autoRetained
              ? say`Measuring how many agents this computer can run. The automatic limit of ${status.max_active_agents} stays meanwhile.`
            : say`Measuring how many agents this computer can run. Wait, or set Tasks at once yourself.`
          : excess > 0
            ? say`${excess} over recommended. Lower Tasks at once if this computer is slow.`
            : say`This computer can run ${capacity.recommended_worker_limit} tasks at once.`;
        const shownReasons = new Set();
        const uniqueReason = (reason) => String(reason || "").split(/[;\n]+/)
          .map(part => part.trim()).filter(part => {
            if (!part || shownReasons.has(part)) return false;
            shownReasons.add(part);
            return true;
          }).map(part => said(part)).join("; ");
        const lines = [
          say`Recommended: ${capacity.recommended_worker_limit} agents for tasks · ${capacity.recommended_implementation_count} implementation agents · ${capacity.recommended_total_count} total including PM`,
          say`Agents this computer can run: ${capacity.machine_budget ?? say`unknown`} · Running now: ${capacity.machine_live_agents} · This project: ${capacity.own_live_agents} (PM: ${capacity.own_pm_agents}) · Other projects: ${capacity.other_live_agents}`,
          say`GUI CPU reserved: ${Number(capacity.gui_cpu_millicores) / 1000} cores`,
          uniqueReason(capacity.reason),
        ];
        for (const constraint of capacity.constraints || []) {
          const resource = constraint.resource === "disk" ? say`Disk` : String(constraint.resource).toUpperCase();
          const reason = uniqueReason(constraint.reason);
          const slots = constraint.capacity > Number.MAX_SAFE_INTEGER ? say`${resource}: unlimited agent slots`
            : constraint.capacity == null ? say`${resource}: unknown agent slots` : say`${resource}: ${constraint.capacity} agent slots`;
          lines.push([slots, constraint.binding && say`limiting`, reason].filter(Boolean).join(" · "));
        }
        if (attention) lines.push(say`Verification may not finish. Timing-dependent test failures may block unrelated PRs.`);
        return {
          key: SCHEDULER_CAPACITY_KEY, title: say`Tasks at once`,
          level: manual || (incomplete && autoRetained) || !attention ? "info" : "warn", message,
          details: lines.filter(Boolean).join("\n"), attention, stays: incomplete && (manual || autoRetained), tooMany: !incomplete && excess > 0,
          badge: incomplete ? say`Measuring the limit · Details`
            : excess > 0 ? say`Over recommended · Details` : say`Tasks at once: up to ${capacity.recommended_worker_limit} · Details`,
        };
      }

      function syncSchedulerCapacityReport() {
        const notice = schedulerCapacityNotice();
        if (!notice?.attention) capacityOpened = false;
        // Measuring again takes nothing back that was told about the limit.
        if (notice?.stays && !capacityOpened && reportedSchedulerCapacity && JSON.parse(reportedSchedulerCapacity).tooMany) return;
        // gwt measures again and again, and a limit that stays meanwhile needs
        // nobody: that is told only to who asked for it.
        const told = notice?.attention && (!notice.stays || capacityOpened);
        const fingerprint = told ? JSON.stringify(notice) : "";
        if (fingerprint === reportedSchedulerCapacity) return;
        reportedSchedulerCapacity = fingerprint;
        if (fingerprint) reportSurfaceNotice(notice);
        else resolveSurfaceError(SCHEDULER_CAPACITY_KEY);
      }


      // SPEC #5016 AC-HS1/HS2: the one place that combines the components.
      // An Issue in several components counts once; views read only this value.
      // PM decisions belong to a PM window, not an Issue, so they add to the
      // Issue union instead of joining it.
      function withDecisionAttention(model) {
        const issueParts = [model.humanAttention, model.reviewAttention, model.steeringAttention,
          model.prReviewAttention]
          .filter(part => part?.count != null);
        const decisions = model.pmDecisionAttention?.count != null ? model.pmDecisionAttention : null;
        const parts = decisions ? [...issueParts, decisions] : issueParts;
        if (!parts.length) return { ...model, decisionAttention: { count: null, summary: "" } };
        const human = model.humanAttention;
        // A status snapshot can include escalation IDs absent from the Inbox.
        // Without those IDs the union cannot deduplicate other attention sources.
        const count = human.count != null && human.count !== Object.keys(human.byIssue).length
          ? null : new Set(issueParts.flatMap(part => Object.keys(part.byIssue || {}))).size + (decisions?.count ?? 0);
        return { ...model, decisionAttention: { count,
          summary: [count == null ? "" : say`Awaiting attention ${count}`, ...parts.map(part => part.summary)].filter(Boolean).join(" | ") } };
      }

      // SPEC #5016 HSK: pm-chat publishes the waiting decisions of one PM
      // window; `null` (not loaded, or closed) removes that window from the
      // count. Issue #7742: the number is the gwtd decision queue's own
      // waiting count, taken as published and never recounted here, so the
      // header, the status bar and the Decide screen cannot disagree.
      function applyPmDecisions(windowId, decisions) {
        schedulerModel.update(model => {
          const byWindow = { ...model.pmDecisionAttention.byWindow };
          if (Number.isFinite(decisions?.waiting)) byWindow[windowId] = decisions.waiting;
          else delete byWindow[windowId];
          const windows = Object.values(byWindow);
          const count = windows.length ? windows.reduce((sum, waiting) => sum + waiting, 0) : null;
          return withDecisionAttention({ ...model, pmDecisionAttention: { count, byWindow,
            summary: count == null ? "" : say`PM decisions ${count}` } });
        });
      }

      // SPEC #5016 HSV: a PM window publishes the unresolved reviews its
      // current facts observed; `null` (not loaded, or closed) removes it.
      // A PR without an Issue is its own entry in the Issue union.
      function applyPmReviewAttention(windowId, items) {
        schedulerModel.update(model => {
          const byWindow = { ...model.prReviewAttention.byWindow };
          if (Array.isArray(items)) byWindow[windowId] = items.map(item => ({ ...item }));
          else delete byWindow[windowId];
          const windows = Object.values(byWindow);
          const byIssue = {};
          for (const item of windows.flat()) {
            const numbers = Array.isArray(item.issue_numbers) ? item.issue_numbers : [];
            const keys = numbers.length ? numbers.map(String) : [`pr-${item.pr_number}`];
            for (const key of keys) byIssue[key] ??= { reason: String(item.reason || "").trim() || say`Review unresolved` };
          }
          const count = windows.length ? Object.keys(byIssue).length : null;
          return withDecisionAttention({ ...model, prReviewAttention: { count, byIssue, byWindow,
            summary: count == null ? "" : say`Unresolved reviews ${count}` } });
        });
      }

      function withMonitorAttention(model) {
        const { byIssue } = model.humanAttention;
        const count = model.status.needs_human_count === undefined && model.inboxObserved
          ? Object.keys(byIssue).length : model.status.needs_human_count ?? null;
        return withDecisionAttention(withMonitorHolds({ ...model,
          humanAttention: { count, summary: count == null ? "" : say`Needs human ${count}`, byIssue } }));
      }

      function withMonitorHolds(model) {
        const records = model.status.autonomous_issues;
        if (!Array.isArray(records) || !model.inboxObserved) return model;
        // Dispatch holds include automatic capacity/retry waits, not just
        // human decisions. Join the two current snapshots once for every view.
        const current = Object.fromEntries(records.filter(record => Number.isFinite(record?.issue_number))
          .map(record => [record.issue_number, record]));
        const byIssue = Object.fromEntries(Object.values(current).filter(record => {
          const live = model.inboxByIssue[record.issue_number];
          return live && issueEntryStateKey(live.issue) === "open"
            && !["needs_human", "merged", "released", "awaiting_measurement", "awaiting_verification", "launch_failed", "agent_failed"].includes(live.state)
            && !record.needs_human && ["implementing", "reviewing"].includes(record.phase)
            && record.review_dispatch_hold;
        }).map(record => [record.issue_number, {
          reason: String(record.review_dispatch_hold.reason || "").trim() || say`Review dispatch pending`,
        }]));
        const count = Object.keys(byIssue).length;
        // Steering can concern exhausted failed attempts as well as live
        // launches. Its renewal count is not the number of waiting Issues.
        const steeringByIssue = Object.fromEntries(Object.values(current).filter(record => {
          const live = model.inboxByIssue[record.issue_number];
          return live && issueEntryStateKey(live.issue) === "open"
            && !["needs_human", "merged", "released", "awaiting_measurement", "awaiting_verification"].includes(live.state)
            && !record.needs_human && ["idle", "implementing", "reviewing", "delivering"].includes(record.phase)
            && record.steering;
        }).map(record => [record.issue_number, {
          reason: String(record.steering.reason || "").trim() || say`PM steering requested`,
        }]));
        const steeringCount = Object.keys(steeringByIssue).length;
        return { ...model, reviewAttention: { count, summary: say`Review holds ${count}`, byIssue },
          steeringAttention: { count: steeringCount, summary: say`PM steering ${steeringCount}`, byIssue: steeringByIssue } };
      }

      function applySchedulerStatus(nextStatus) {
        schedulerModel.update(model => {
          const needsHumanCount = nextStatus?.needs_human_count;
          const status = {
            ...model.status,
            ...(nextStatus && SENT_ONLY_WHEN_SET),
            ...(nextStatus || {}),
            max_active_agents_override: nextStatus?.max_active_agents_override ?? null,
            agent_roster_capacity: nextStatus?.agent_roster_capacity ?? null,
            agent_capacity: nextStatus?.agent_capacity ?? null,
            verification_capacity: nextStatus?.verification_capacity ?? null,
            needs_human_count: needsHumanCount === undefined || (Number.isSafeInteger(needsHumanCount) && needsHumanCount >= 0)
              ? needsHumanCount : null,
            quota_hold: normalizedSchedulerQuotaHold(nextStatus),
            github_budget: nextStatus?.github_budget ?? null,
            // Issue #4366 AC-6b: omitted once the hold clears, so it must not
            // survive from the previous status the way merged fields do.
            effective_launch_profile: nextStatus?.effective_launch_profile ?? null,
            // Empty facts are omitted on the wire; never retain an older snapshot.
            // Issue #3628: omitted (skip_serializing_if) once the fleet recovers.
            agent_blackout: nextStatus?.agent_blackout ?? null,
            // A completed project drain is omitted on the wire.
            drain: nextStatus?.drain ?? null,
            autonomous_issues: Array.isArray(nextStatus?.autonomous_issues) ? nextStatus.autonomous_issues : [],
          };
          return withMonitorAttention({ ...model, status, statusObserved: true, counts: schedulerCounts(status, model.inboxByIssue) });
        });
      }

      function applySchedulerInbox(items) {
        const inboxByIssue = Object.fromEntries((Array.isArray(items) ? items : [])
          .filter(item => Number.isFinite(item?.issue?.number))
          .map(item => [item.issue.number, item]));
        // SPEC #5016 AC-HS1/HS2: project reasons from the deduplicated Inbox.
        // A deliberate stop is Held, not a pending human decision.
        const byIssue = Object.fromEntries(Object.values(inboxByIssue)
          .filter(item => item.state === "needs_human" && issueEntryStateKey(item.issue) === "open"
            && issueStopReason({ monitor_state: item.state, error_message: item.error_message }) === null)
          .map(item => [item.issue.number, {
            reason: String(item.error_message || "").trim() || say`gwt recorded no reason.`,
          }]));
        schedulerModel.update(model => withMonitorAttention({ ...model, inboxByIssue, inboxObserved: true, counts: schedulerCounts(model.status, inboxByIssue),
          humanAttention: { ...model.humanAttention, byIssue } }));
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          // "Added to the queue" is no news once the task starts.
          if (!state.queueAdded?.numbers.every(number => STARTED.has(inboxByIssue[number]?.state))) continue;
          if (state.queueAdded.feedback === state.queueFeedback) state.queueFeedback = "";
          state.queueAdded = null;
          issueWindowViewModel.update(() => ({windowId}));
        }
      }

      const STARTED = new Set(["launching", "launched"]);
      const heldElsewhereText = other => other.working ? say`${other.machine} is working on Issue #${other.issue_number}.`
        : say`Issue #${other.issue_number} is in the queue of ${other.machine}.`;

      function applySchedulerQueueResult(event) {
        const issues = (event.issue_numbers || []).map(number => say`Task #${number}`).join(", ");
        const done = { push: say`${issues}: added to the queue.`, remove: say`${issues}: removed from the queue.`,
          move: say`${issues}: queue order updated.`, adopt: say`The tasks are in this computer's queue now.` }[event.operation];
        if (!done) return;
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          if (state.kind !== "issue") continue;
          // FR-256: another computer has these. Only a queue gives way, not work.
          const held = event.held || [];
          state.queueFeedback = held.length ? [say`Not added.`, ...held.map(heldElsewhereText)].join(" ")
            : !event.error ? done : event.operation === "adopt" ? said(event.error) : `${issues}: ${said(event.error)}`;
          // An adopted queue names no task; it was asked for on the one in view.
          state.queueFeedbackFor = event.issue_numbers?.length ? event.issue_numbers : [state.selectedNumber];
          state.queueAdded = event.operation === "push" && !event.error && !held.length
            ? { numbers: event.issue_numbers || [], feedback: state.queueFeedback } : null;
          // The offer stands as long as its explanation does.
          state.queueHeld = { feedback: state.queueFeedback, numbers: held.filter(other => !other.working).map(other => other.issue_number) };
          issueWindowViewModel.update(() => ({windowId}));
        }
      }

      // Tasks that wait in another computer's queue can still be added here.
      const heldOffer = state => state.queueHeld?.numbers.length && state.queueHeld.feedback === state.queueFeedback
        ? { kind: "issue_monitor_queue_push", issue_numbers: state.queueHeld.numbers, force: true } : null;

      function scheduleSchedulerProjectionRefresh() {
        knowledgeEventRefreshModel.update(model => ({ kind: "monitor", revision: model.revision + 1 }));
      }

      // theme-management FR-025: "+ Task" adds a task a person already knows.
      // One dialog serves every Issue window; it is made on first use. What was
      // typed stays until the task is added, whatever closes the dialog.
      const NEW_TASK = Object.freeze({ title: "", body: "", theme: null, queue: true, similar: [], error: "" });
      const newIssueModel = createUiStateStore({ ...NEW_TASK, open: false, adding: false, themes: [] });
      let newIssueIsland = null;
      let addTaskRequest = 0;

      // Says why nothing was added. A dialog that was closed meanwhile opens
      // again: the person would take the task for added.
      function refuseNewIssue(error) {
        newIssueModel.update(form => ({ ...form, open: true, adding: false, error }));
      }

      // The answer to the last request. The task exists from here on, so what
      // went wrong after that is said beside the list and not in the dialog.
      taskAddedModel.subscribe(({ reply }) => reply, ({ request_id: requestId, task, error }) => {
        if (requestId !== addTaskRequest || !newIssueModel.read().adding) return;
        if (!task) {
          refuseNewIssue(said(error) || say`The task could not be added.`);
          return;
        }
        // It opens where it was added from, unless the person went on meanwhile.
        let opens = newIssueModel.read().open;
        newIssueModel.update(form => ({ ...form, ...NEW_TASK, open: false, adding: false }));
        const theme = task.theme ? newIssueModel.read().themes.find(item => item.number === task.theme)?.title ?? say`theme #${task.theme}` : "";
        const added = theme ? say`Added #${task.number} to “${theme}”.` : say`Added #${task.number}.`;
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          if (state.kind !== "issue") continue;
          state.queueFeedback = [added, ...(task.warnings || []).map(warning => said(warning))].join(" ");
          state.queueFeedbackFor = [task.number];
          if (opens) requestKnowledgeDetail(windowId, "issue", task.number);
          opens = false;
          issueWindowViewModel.update(() => ({ windowId }));
          requestKnowledgeBridge(windowId, "issue");
        }
        if (task.theme) reloadIssueThemes();
      });

      // Before a second Issue for the same work is made. Only the Issues this
      // page already holds are compared, so typing reads nothing.
      function issuesLike(title) {
        const [windowId, state] = [...knowledgeBridgeStateMap].find(([, { kind }]) => kind === "issue") ?? [];
        const similar = similarIssues(title, state?.baseEntries || state?.entries || []), windows = similar.length ? issueProjectWindows(windowId) : [];
        return similar.map(entry => {
          const { mark, state } = taskState(issueTask(queueProjectedEntry(entry), windows));
          return { number: entry.number, title: entry.title, mark, state };
        });
      }

      function openNewIssue() {
        if (!newIssueIsland) {
          const container = createDetachedIslandContainer(document);
          const close = () => newIssueModel.update(form => ({ ...form, open: false }));
          placeIslandContainer(container, document.body);
          newIssueIsland = mountIsland("new-issue", container, {
            store: newIssueModel,
            onClose: close,
            onChange: change => newIssueModel.update(form => ({ ...form, ...change, error: "", ...("title" in change ? { similar: issuesLike(change.title) } : {}) })),
            onAdd() {
              const { title, body, theme, queue } = newIssueModel.read();
              addTaskRequest += 1;
              const sent = send({ kind: "add_task", request_id: addTaskRequest, title: title.trim(), body: body.trim(), theme, queue });
              newIssueModel.update(form => (sent === "unavailable"
                ? { ...form, error: say`Not connected to gwt. Try again once the connection is back.` } : { ...form, adding: true, error: "" }));
            },
            onAskPm() {
              close();
              openChat();
            },
            onOpenIssue(number) {
              close();
              const [windowId] = [...knowledgeBridgeStateMap].find(([, { kind }]) => kind === "issue") || [];
              requestKnowledgeDetail(windowId, "issue", number);
            },
          });
        }
        // Only a theme that is open takes tasks.
        const themes = issueThemes().themes.filter(({ status }) => status !== "stopped" && status !== "finished").map(({ number, title }) => ({ number, title }));
        newIssueModel.update(form => ({ ...form, open: true, themes, theme: themes.some(({ number }) => number === form.theme) ? form.theme : null }));
      }

      // A shortcut chooses the view of the Tasks screen, open or about to open.
      let openingViewMode = "list";
      function showTasksView(viewMode) {
        openingViewMode = viewMode;
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          if (state.kind !== "issue" || state.viewMode === viewMode) continue;
          state.viewMode = viewMode;
          issueWindowViewModel.update(() => ({ windowId }));
        }
      }

      function ensureKnowledgeBridgeState(windowId, knowledgeKind) {
        if (!knowledgeBridgeStateMap.has(windowId)) {
          knowledgeBridgeStateMap.set(windowId, {
            kind: normalizeKnowledgeKind(knowledgeKind),
            entries: [],
            baseEntries: [],
            entriesRevision: null,
            selectedNumber: null,
            // SPEC #3885 FR-014 / AC-14: the Issue window's view mode. List is
            // the default; split lays the running Issues out as detail +
            // terminal pairs. `expandedPairs` remembers which pairs the user
            // grew (T-005) so a data refresh does not shrink them back.
            viewMode: openingViewMode,
            previewHidden: true,
            expandedPairs: new Set(),
            // The terminals chosen to stand side by side, by window, in the order
            // they were chosen; null shows the first ones.
            chosenPairs: null,
            // SPEC #3170 FR-101: independent monotonically increasing
            // explicit-selection generation; 0 means no explicit selection.
            selectionGeneration: 0,
            // SPEC #3170 FR-099: silent semantic retry window (frontend
            // owned). generation invalidates stale timers; index walks the
            // fixed 5/10/20/30/30… ladder; active marks a degraded query so
            // reconnect can restart the sequence at 5 seconds.
            semanticRetryTimer: null,
            semanticRetryIndex: 0,
            semanticRetryGeneration: 0,
            semanticRetryActive: false,
            semanticRetryTyped: false,
            // Why the shown search result lacks its rows found by meaning:
            // "" (it has them), "waiting" (a retry runs) or "unavailable".
            semanticGap: "",
            searchGeneration: 0,
            searchIntentKind: normalizeKnowledgeKind(knowledgeKind),
            searchIntentQuery: "",
            inFlightSearchIntent: null,
            queuedSearchIntent: null,
            detail: null,
            query: "",
            loading: false,
            refreshing: false,
            searching: false,
            detailLoading: false,
            pendingSearchTimer: null,
            loadRequestId: 0,
            ownedLoadRequestIds: new Set(),
            loadSelectionGeneration: 0,
            loadSelectedNumber: null,
            detailRequestId: 0,
            detailRequestSelectionGeneration: 0,
            detailRequestNumber: null,
            // The detail's answer went to a connection that is gone.
            detailInterrupted: false,
            issueEdits: new Map(),
            searchRequestId: 0,
            inFlightSearchRequestId: 0,
            searchInFlight: false,
            queuedSearchQuery: "",
            queuedLoadRefresh: false,
            loadRecoveryTimer: null,
            loadInterrupted: false,
            loadQueued: false,
            loadSlow: false,
            error: "",
            emptyMessage: "",
            baseEmptyMessage: "",
            refreshEnabled: true,
            issueListFilter: "open",
            queueSelection: new Set(),
            taskFolds: {},
            tasksShown: {},
            autoRefreshTimer: null,
            eventRefreshDirty: false,
            autoRefreshDirty: false,
            autoRefreshChanged: false,
            autoRefreshRevision: null,
            revisionPending: false,
            cacheRevision: null,
          });
        }
        const state = knowledgeBridgeStateMap.get(windowId);
        const nextKind = normalizeKnowledgeKind(knowledgeKind || state.kind);
        if (state.kind && nextKind && state.kind !== nextKind) {
          invalidateKnowledgeSearchOwner(state, nextKind, state.query.trim());
        }
        state.kind = nextKind || state.kind;
        return state;
      }

      function knowledgeAutoRefreshIsBusy(state) {
        return (
          state.loading ||
          state.refreshing ||
          state.searching ||
          state.searchInFlight ||
          state.pendingSearchTimer !== null ||
          state.semanticRetryTimer !== null ||
          Boolean(state.inFlightSearchIntent) ||
          Boolean(state.queuedSearchIntent) ||
          state.semanticRetryActive === true
        );
      }

      function ensureKnowledgeAutoRefresh(windowId, knowledgeKind) {
        const state = ensureKnowledgeBridgeState(windowId, knowledgeKind);
        if (state.autoRefreshTimer !== null) {
          return;
        }
        state.autoRefreshTimer = setInterval(() => {
          if (
            knowledgeBridgeStateMap.get(windowId) !== state ||
            !windowMap.get(windowId)
          ) {
            clearInterval(state.autoRefreshTimer);
            state.autoRefreshTimer = null;
            return;
          }
          state.autoRefreshDirty = true;
          refreshVisibleKnowledgeWindows();
        }, KNOWLEDGE_AUTO_REFRESH_INTERVAL_MS);
      }

      function knowledgeWindowIsVisible(windowId) {
        const data = workspaceWindowById(windowId);
        const element = windowMap.get(windowId);
        return Boolean(data && element && !document.hidden &&
          !element.closest?.("[hidden]") && isKnowledgeWindowVisible(windowId));
      }

      function refreshVisibleKnowledgeWindows() {
        knowledgeAutoRefreshModel.update(model => ({ revision: model.revision + 1 }));
      }

      function flushVisibleKnowledgeWindows() {
        issueTalk.shown();
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          if (!state.autoRefreshDirty || state.revisionPending || !state.refreshEnabled ||
              knowledgeAutoRefreshIsBusy(state) || !knowledgeWindowIsVisible(windowId)) continue;
          state.autoRefreshDirty = false;
          if (state.autoRefreshChanged) {
            state.autoRefreshChanged = false;
            requestKnowledgeBridge(windowId, state.kind, false);
            continue;
          }
          state.revisionPending = true;
          send({ kind: "check_knowledge_revision", id: windowId, knowledge_kind: state.kind });
        }
      }

      function applyKnowledgeCacheRevision(event) {
        const state = knowledgeBridgeStateMap.get(event.id);
        if (!state || !state.revisionPending ||
            normalizeKnowledgeKind(event.knowledge_kind) !== normalizeKnowledgeKind(state.kind)) return;
        state.revisionPending = false;
        if (event.revision !== null && event.revision === state.cacheRevision) return;
        state.autoRefreshChanged = true;
        state.autoRefreshRevision = event.revision ?? null;
        state.autoRefreshDirty = true;
        refreshVisibleKnowledgeWindows();
      }

      function clearKnowledgeBridgeState(windowId) {
        const state = knowledgeBridgeStateMap.get(windowId);
        state?.monitorSubscriptions?.forEach(unsubscribe => unsubscribe());
        state?.drawing?.island.unmount();
        if (state?.reportedError) {
          // FR-017: a closed window's load error is no longer actionable.
          resolveSurfaceError(issueWindowErrorKey(windowId));
          state.reportedError = "";
        }
        if (state?.renderError) {
          resolveSurfaceError(`issue-window:${windowId}:render`);
        }
        if (state?.pendingSearchTimer !== null && state?.pendingSearchTimer !== undefined) {
          clearTimeout(state.pendingSearchTimer);
          state.pendingSearchTimer = null;
        }
        // AS-17.2: window destroy invalidates the silent retry owner.
        invalidateKnowledgeSemanticRetry(state);
        if (state) {
          state.queuedSearchQuery = "";
          state.queuedSearchIntent = null;
          state.inFlightSearchIntent = null;
          state.searchGeneration = (state.searchGeneration || 0) + 1;
          state.searchInFlight = false;
          state.inFlightSearchRequestId = 0;
          state.detailRequestId = 0;
          state.queuedLoadRefresh = false;
          state.loadSlow = false;
          if (state.loadRecoveryTimer !== null) {
            clearTimeout(state.loadRecoveryTimer);
            state.loadRecoveryTimer = null;
          }
          if (state.autoRefreshTimer !== null) {
            clearInterval(state.autoRefreshTimer);
            state.autoRefreshTimer = null;
          }
        }
        knowledgeBridgeStateMap.delete(windowId);
        if (knowledgeBridgeStateMap.size === 0) {
        }
        if (
          knowledgeBridgeStateMap.size === 0 &&
          relatedWorkRefreshTimer !== null
        ) {
          clearTimeout(relatedWorkRefreshTimer);
          relatedWorkRefreshTimer = null;
        }
      }

      function knowledgeEntriesAreEmpty(state) {
        return (
          (!Array.isArray(state.entries) || state.entries.length === 0) &&
          (!Array.isArray(state.baseEntries) || state.baseEntries.length === 0)
        );
      }

      function clearKnowledgeLoadRecoveryTimer(state) {
        if (state.loadRecoveryTimer === null) {
          return;
        }
        clearTimeout(state.loadRecoveryTimer);
        state.loadRecoveryTimer = null;
      }

      function scheduleKnowledgeLoadRecovery(windowId, knowledgeKind, requestId) {
        const state = ensureKnowledgeBridgeState(windowId, knowledgeKind);
        clearKnowledgeLoadRecoveryTimer(state);
        state.loadRecoveryTimer = setTimeout(() => {
          state.loadRecoveryTimer = null;
          if (
            knowledgeBridgeStateMap.get(windowId) !== state ||
            !workspaceWindowById(windowId)
          ) {
            return;
          }
          if (
            !state.loading ||
            state.loadRequestId !== requestId
          ) {
            return;
          }
          // Issue #5413: a slow cache read is still in flight. Show progress
          // instead of issuing another read that adds backend load.
          state.loadSlow = true;
          state.loadRecoveryTimer = setTimeout(() => {
            state.loadRecoveryTimer = null;
            if (
              knowledgeBridgeStateMap.get(windowId) !== state ||
              !workspaceWindowById(windowId) ||
              !state.loading ||
              state.loadRequestId !== requestId
            ) {
              return;
            }
            state.loading = false;
            state.refreshing = false;
            state.loadSlow = false;
            state.error = LOAD_TIMED_OUT;
            renderKnowledgeBridge(windowId);
          }, 55000);
          renderKnowledgeBridge(windowId);
        }, 5000);
      }

      function finishKnowledgeLoad(state, windowId, knowledgeKind) {
        clearKnowledgeLoadRecoveryTimer(state);
        state.loadInterrupted = false;
        state.loadQueued = false;
        state.loading = false;
        state.refreshing = false;
        state.loadSlow = false;
        const queuedRefresh = state.queuedLoadRefresh;
        state.queuedLoadRefresh = false;
        if (queuedRefresh && workspaceWindowById(windowId)) {
          requestKnowledgeBridge(windowId, knowledgeKind, true);
          return true;
        }
        resumeKnowledgeEventRefresh();
        return false;
      }

      function requestKnowledgeBridge(windowId, knowledgeKind, refresh = false) {
        const state = ensureKnowledgeBridgeState(windowId, knowledgeKind);
        if (state.loading) {
          state.queuedLoadRefresh = state.queuedLoadRefresh || Boolean(refresh);
          return;
        }
        // Any newly dispatched load covers earlier event invalidation, including
        // a hidden window's event when its cache revision changed on reveal.
        state.eventRefreshDirty = false;
        if (state.pendingSearchTimer !== null) {
          clearTimeout(state.pendingSearchTimer);
          state.pendingSearchTimer = null;
        }
        const requestId = nextKnowledgeLoadRequestId++;
        state.loadRequestId = requestId;
        state.loadInterrupted = false;
        state.ownedLoadRequestIds.add(requestId);
        while (state.ownedLoadRequestIds.size > 4) {
          state.ownedLoadRequestIds.delete(
            state.ownedLoadRequestIds.values().next().value,
          );
        }
        state.loadSelectionGeneration = state.selectionGeneration;
        state.loadSelectedNumber = state.selectedNumber;
        state.loading = true;
        state.loadSlow = false;
        state.refreshing = Boolean(refresh);
        state.searching = false;
        state.queuedLoadRefresh = false;
        state.error = "";
        const effectiveKind = knowledgeKind || state.kind;
        state.loadQueued = send({
          kind: "load_knowledge_bridge",
          id: windowId,
          knowledge_kind: effectiveKind,
          request_id: requestId,
          selected_number: state.selectedNumber ?? null,
          refresh,
        }) === "queued";
        // An unsent read has no backend response deadline until ordinary replay.
        if (!state.loadQueued) scheduleKnowledgeLoadRecovery(windowId, effectiveKind, requestId);
      }

      function resyncKnowledge(windowIds) {
        for (const windowId of windowIds) {
          const state = knowledgeBridgeStateMap.get(windowId);
          if (!state) continue;
          // Only an unsent owner's Refresh intent transfers to the full read.
          const refresh = state.loadQueued && (state.refreshing || state.queuedLoadRefresh);
          clearKnowledgeLoadRecoveryTimer(state);
          invalidateKnowledgeSearchOwner(state, state.kind, state.query);
          state.inFlightSearchIntent = null;
          state.searchInFlight = false;
          state.inFlightSearchRequestId = 0;
          state.searching = false;
          // A task opened while offline was asked for on this connection.
          const detailLost = state.detailInterrupted;
          if (detailLost || !state.detailLoading) state.detailRequestId = 0;
          state.revisionPending = false;
          state.ownedLoadRequestIds.clear();
          state.loading = false;
          // Keep query and selection.
          requestKnowledgeBridge(windowId, state.kind, refresh);
          if (detailLost) dispatchKnowledgeDetailRequest(windowId, state.kind, state.selectedNumber);
        }
      }

      function scheduleKnowledgeRelatedWorkRefresh(forceReload = false) {
        knowledgeEventRefreshModel.update(model => ({ kind: "projection", forceReload, revision: model.revision + 1 }));
      }

      function refreshKnowledgeWorkSnapshot(forceReload) {
        const projection = getActiveWorkProjection?.();
        const issueKey = workAssociationKey(projection);
        const associationChanged = forceReload || issueKey !== issueWorkAssociationKey;
        issueWorkAssociationKey = issueKey;
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          state.eventRefreshDirty ||= associationChanged;
          // Already committed local data must not wait for a visible-only reload.
          updateKnowledgeWorkSnapshot(state);
          renderKnowledgeBridge(windowId);
        }
        scheduleKnowledgeEventRefresh();
      }

      function updateKnowledgeWorkSnapshot(state) {
        if (!state.detail?.related_works) return;
        state.detail.related_works = state.detail.related_works.map(work => {
          const live = issueWorkRowForEntry(getActiveWorkProjection?.(), { related_work_refs: [work] });
          if (!live) return work;
          return { ...work, title: live.title, status_category: live.status_category,
            branch: live.branch, worktree_path: live.worktree_path, updated_at: live.updated_at,
            agents: (work.agents || []).map(agent => {
              const current = live.agents?.find(item => item.session_id === agent.session_id);
              return current ? { ...agent, ...current } : agent;
            }) };
        });
      }

      function scheduleKnowledgeEventRefresh() {
        if (relatedWorkRefreshTimer !== null) {
          clearTimeout(relatedWorkRefreshTimer);
        }
        relatedWorkRefreshTimer = setTimeout(() => {
          relatedWorkRefreshTimer = null;
          for (const [windowId, state] of knowledgeBridgeStateMap.entries()) {
            const windowData = workspaceWindowById(windowId);
            if (!windowData) {
              continue;
            }
            if (!isKnowledgeWindowVisible(windowId)) continue;
            if (state.eventRefreshDirty && !state.loading) {
              state.eventRefreshDirty = false;
              requestKnowledgeBridge(windowId, state.kind, false);
            }
          }
        }, 2000);
      }

      // Called after document, project-tab, and window visibility has settled.
      function resumeKnowledgeEventRefresh() {
        knowledgeEventRefreshModel.update(model => ({ kind: "resume", revision: model.revision + 1 }));
      }

      function resumeVisibleKnowledgeEventRefresh() {
        if (relatedWorkRefreshTimer !== null) return;
        if ([...knowledgeBridgeStateMap].some(([id, state]) =>
          isKnowledgeWindowVisible(id) &&
          state.eventRefreshDirty && !state.loading)) {
          scheduleKnowledgeEventRefresh();
        }
      }

      // AS-17.7 (T-953): immediate local fallback rows for a query — match
      // by number, title, metadata line, or label, case-insensitively.
      function applyLocalKnowledgeFilter(state, query) {
        const queryLower = query.toLowerCase();
        const numberQuery = queryLower.replace(/^#/, "");
        const matches = (entry) => {
          if (!entry) {
            return false;
          }
          if (numberQuery && String(entry.number ?? "").includes(numberQuery)) {
            return true;
          }
          if ((entry.title || "").toLowerCase().includes(queryLower)) {
            return true;
          }
          if ((entry.meta || "").toLowerCase().includes(queryLower)) {
            return true;
          }
          const labels = Array.isArray(entry.labels) ? entry.labels : [];
          return labels.some((label) =>
            String(label).toLowerCase().includes(queryLower),
          );
        };
        state.entries = (state.baseEntries || []).filter(matches);
      }

      function restoreKnowledgeBaseEntries(state) {
        state.entries = Array.isArray(state.baseEntries)
          ? state.baseEntries.slice()
          : [];
        state.emptyMessage = state.baseEmptyMessage || "";
        if (
          state.selectionGeneration === 0 &&
          state.selectedNumber &&
          !state.entries.some((entry) => entry.number === state.selectedNumber)
        ) {
          state.selectedNumber =
            state.entries.length > 0 ? state.entries[0].number : null;
        }
      }

      function knowledgeDetailRequestMatches(state, event) {
        if (!event.request_id) {
          // ID-less compatibility is restricted to generation zero. Once a
          // user has selected anything explicitly, identity cannot be proven
          // even if an A→B→A sequence happens to end on the same number.
          return (
            state.selectionGeneration === 0 &&
            event.detail?.number === state.selectedNumber
          );
        }
        if (event.request_id === state.detailRequestId) {
          return (
            state.detailRequestSelectionGeneration === state.selectionGeneration &&
            state.detailRequestNumber === state.selectedNumber &&
            event.detail?.number === state.selectedNumber
          );
        }
        if (event.request_id === state.loadRequestId) {
          if (state.loadSelectionGeneration !== state.selectionGeneration) {
            return false;
          }
          if (state.selectionGeneration === 0 && state.loadSelectedNumber === null) {
            return event.detail?.number === state.selectedNumber;
          }
          return (
            state.loadSelectedNumber === state.selectedNumber &&
            event.detail?.number === state.selectedNumber
          );
        }
        return false;
      }

      function normalizeKnowledgeKind(value) {
        return typeof value === "string" ? value.trim().toLowerCase() : "";
      }

      function isKnowledgeSemanticRetryDirective(value) {
        if (typeof value !== "object" || value === null) {
          return false;
        }
        const fields = Object.keys(value);
        return (
          fields.length === 3 &&
          Object.prototype.hasOwnProperty.call(value, "error_code") &&
          Object.prototype.hasOwnProperty.call(value, "retryable") &&
          Object.prototype.hasOwnProperty.call(value, "retry_after_ms") &&
          value.retryable === true &&
          value.retry_after_ms === 5000 &&
          (value.error_code === "INDEX_NOT_READY" ||
            value.error_code === "SEARCH_UNAVAILABLE")
        );
      }

      // SPEC #3170 FR-099: fixed silent retry ladder for typed transient
      // semantic failures — 5s, 10s, 20s, 30s, then 30s indefinitely.
      const KNOWLEDGE_SEMANTIC_RETRY_DELAYS = [5000, 10000, 20000, 30000];

      function invalidateKnowledgeSemanticRetry(state) {
        if (!state) {
          return;
        }
        if (state.semanticRetryTimer !== null) {
          clearTimeout(state.semanticRetryTimer);
          state.semanticRetryTimer = null;
        }
        state.semanticRetryIndex = 0;
        state.semanticRetryActive = false;
        state.semanticRetryTyped = false;
        state.semanticRetryGeneration = (state.semanticRetryGeneration || 0) + 1;
      }

      function invalidateKnowledgeSearchOwner(state, nextKind, nextQuery) {
        if (state.pendingSearchTimer !== null) {
          clearTimeout(state.pendingSearchTimer);
          state.pendingSearchTimer = null;
        }
        invalidateKnowledgeSemanticRetry(state);
        state.semanticGap = "";
        state.searchGeneration = (state.searchGeneration || 0) + 1;
        state.searchIntentKind = normalizeKnowledgeKind(nextKind);
        state.searchIntentQuery = String(nextQuery || "").trim();
        state.queuedSearchIntent = state.inFlightSearchIntent && state.searchIntentQuery
          ? {
              generation: state.searchGeneration,
              kind: state.searchIntentKind,
              query: state.searchIntentQuery,
              selectionGeneration: state.selectionGeneration,
            }
          : null;
      }

      function updateKnowledgeSearchIntent(state, knowledgeKind, query) {
        const kind = normalizeKnowledgeKind(knowledgeKind || state.kind);
        const normalizedQuery = String(query || "").trim();
        if (
          state.searchIntentKind !== kind ||
          state.searchIntentQuery !== normalizedQuery
        ) {
          invalidateKnowledgeSearchOwner(state, kind, normalizedQuery);
        }
        return {
          generation: state.searchGeneration,
          kind,
          query: normalizedQuery,
          selectionGeneration: state.selectionGeneration,
        };
      }

      function knowledgeSearchIntentIsCurrent(state, intent) {
        return Boolean(
          intent &&
          intent.generation === state.searchGeneration &&
          intent.kind === normalizeKnowledgeKind(state.kind) &&
          intent.kind === state.searchIntentKind &&
          intent.query === state.query.trim() &&
          intent.query === state.searchIntentQuery,
        );
      }

      function scheduleKnowledgeSemanticRetry(windowId, knowledgeKind, state) {
        if (state.semanticRetryTimer !== null) {
          clearTimeout(state.semanticRetryTimer);
          state.semanticRetryTimer = null;
        }
        const delay =
          KNOWLEDGE_SEMANTIC_RETRY_DELAYS[
            Math.min(
              state.semanticRetryIndex,
              KNOWLEDGE_SEMANTIC_RETRY_DELAYS.length - 1,
            )
          ];
        state.semanticRetryIndex += 1;
        state.semanticRetryActive = true;
        const retryGeneration = state.semanticRetryGeneration || 0;
        const intent = updateKnowledgeSearchIntent(
          state,
          knowledgeKind || state.kind,
          state.query,
        );
        state.semanticRetryTimer = setTimeout(() => {
          state.semanticRetryTimer = null;
          const liveState = knowledgeBridgeStateMap.get(windowId);
          if (liveState !== state) {
            return;
          }
          if (retryGeneration !== (state.semanticRetryGeneration || 0)) {
            // Stale timer from an invalidated retry window (AS-17.2).
            return;
          }
          if (!workspaceWindowById(windowId) || !knowledgeSearchIntentIsCurrent(state, intent)) {
            return;
          }
          const latestIntent = {
            ...intent,
            selectionGeneration: state.selectionGeneration,
          };
          if (state.inFlightSearchIntent) {
            // One in-flight attempt, one latest queued intent.
            state.queuedSearchIntent = latestIntent;
            state.queuedSearchQuery = latestIntent.query;
            return;
          }
          const sentNow = sendKnowledgeSemanticSearch(windowId, latestIntent);
          if (!sentNow && state.semanticRetryTyped === true) {
            scheduleKnowledgeSemanticRetry(windowId, latestIntent.kind, state);
          }
        }, delay);
      }

      // SPEC #3170 AS-17.2: disconnect invalidates every retry owner;
      // reconnect restarts a degraded still-open window/query at 5 seconds.
      function handleKnowledgeTransportChange(online, recoverSnapshots = false) {
        const disconnected = knowledgeTransportOnline && !online;
        if (disconnected) {
          startNotes.disconnected();
          issueTalk.disconnected();
        }
        else if (online) issueTalk.shown();
        knowledgeTransportOnline = online;
        // The answer went to the lost connection. gwt finds a task it already
        // added by its words, so the same button is the way on.
        if (disconnected && newIssueModel.read().adding) {
          refuseNewIssue(say`The connection to gwt was lost before it answered. Press Add again once it is back. A task that was already added is not added twice.`);
        }
        for (const [windowId, state] of knowledgeBridgeStateMap.entries()) {
          if (disconnected && state.loading && !state.loadQueued) {
            // Only a read sent before this disconnect needs a replacement.
            // Repeated offline notifications must not duplicate queued reads.
            state.loadInterrupted = true;
            clearKnowledgeLoadRecoveryTimer(state);
          }
          if (disconnected) {
            const lost = [...state.issueEdits.values()].filter(edit => edit.requestId);
            for (const edit of lost) {
              failIssueEdit(edit, say`The connection to gwt was lost before it answered. Once it is back, check whether the change is in before you try again.`);
            }
            state.detailInterrupted ||= state.detailLoading || lost.some(edit => edit.number === state.selectedNumber);
            if (lost.length > 0) renderKnowledgeDetailOnly(windowId, state);
          }
          if (online && !recoverSnapshots && state.detailInterrupted && workspaceWindowById(windowId)) {
            dispatchKnowledgeDetailRequest(windowId, state.kind, state.selectedNumber);
          }
          // Forced recovery already replaces every read through resyncKnowledge.
          if (online && !recoverSnapshots && state.loadInterrupted && workspaceWindowById(windowId)) {
            state.loadInterrupted = false;
            if (state.loading) {
              state.ownedLoadRequestIds.clear();
              state.loading = false;
              requestKnowledgeBridge(windowId, state.kind, state.refreshing || state.queuedLoadRefresh);
            }
          }
          if (online && !recoverSnapshots && state.loadQueued && workspaceWindowById(windowId)) {
            // Ordinary open flushes this owner; forced open replaces it in resync.
            state.loadQueued = false;
            scheduleKnowledgeLoadRecovery(windowId, state.kind, state.loadRequestId);
          }
          if (!online && state.revisionPending) {
            state.revisionPending = false;
            state.autoRefreshDirty = true;
          }
          if (!online) {
            const query = state.query.trim();
            const wasActive = Boolean(query) && Boolean(
              state.semanticRetryActive ||
              state.searchInFlight ||
              state.inFlightSearchIntent ||
              state.pendingSearchTimer !== null
            );
            const wasTyped = state.semanticRetryTyped === true;
            if (state.pendingSearchTimer !== null) {
              clearTimeout(state.pendingSearchTimer);
              state.pendingSearchTimer = null;
            }
            invalidateKnowledgeSemanticRetry(state);
            state.semanticRetryActive = wasActive;
            state.semanticRetryTyped = wasActive && wasTyped;
            state.searchGeneration = (state.searchGeneration || 0) + 1;
            state.searchIntentKind = normalizeKnowledgeKind(state.kind);
            state.searchIntentQuery = query;
            state.queuedSearchIntent = query
              ? {
                  generation: state.searchGeneration,
                  kind: state.searchIntentKind,
                  query,
                  selectionGeneration: state.selectionGeneration,
                }
              : null;
            state.queuedSearchQuery = query;
            state.inFlightSearchIntent = null;
            state.searchInFlight = false;
            state.inFlightSearchRequestId = 0;
            state.searching = false;
            continue;
          }
          if (!state.semanticRetryActive) {
            continue;
          }
          if (!workspaceWindowById(windowId)) {
            continue;
          }
          if (!state.query.trim()) {
            continue;
          }
          state.semanticRetryIndex = 0;
          scheduleKnowledgeSemanticRetry(windowId, state.kind, state);
        }
        if (online) refreshVisibleKnowledgeWindows();
      }

      function sendKnowledgeSemanticSearch(windowId, intent) {
        const state = knowledgeBridgeStateMap.get(windowId);
        if (
          !state ||
          !workspaceWindowById(windowId) ||
          state.inFlightSearchIntent ||
          !knowledgeSearchIntentIsCurrent(state, intent)
        ) {
          return false;
        }
        const requestId = nextKnowledgeSearchRequestId++;
        const message = {
          kind: "search_knowledge_bridge",
          id: windowId,
          knowledge_kind: intent.kind,
          query: intent.query,
          request_id: requestId,
          selected_number: state.selectedNumber ?? null,
        };
        state.searchRequestId = requestId;
        state.inFlightSearchRequestId = requestId;
        state.searchInFlight = true;
        state.searching = true;
        state.inFlightSearchIntent = { ...intent, requestId };
        if (!sendKnowledgeSemanticSearchNow(message)) {
          if (state.inFlightSearchIntent?.requestId === requestId) {
            state.searching = false;
            state.searchInFlight = false;
            state.inFlightSearchRequestId = 0;
            state.inFlightSearchIntent = null;
          }
          state.semanticRetryActive = true;
          return false;
        }
        if (
          state.queuedSearchIntent?.generation === intent.generation &&
          state.queuedSearchIntent?.kind === intent.kind &&
          state.queuedSearchIntent?.query === intent.query
        ) {
          state.queuedSearchIntent = null;
          state.queuedSearchQuery = "";
        }
        return true;
      }

      function dispatchLatestKnowledgeSearchIntent(windowId, state) {
        const nextIntent = state.queuedSearchIntent;
        state.queuedSearchIntent = null;
        state.queuedSearchQuery = "";
        if (knowledgeSearchIntentIsCurrent(state, nextIntent)) {
          return sendKnowledgeSemanticSearch(windowId, {
            ...nextIntent,
            selectionGeneration: state.selectionGeneration,
          });
        }
        state.searching = false;
        return false;
      }

      function scheduleKnowledgeSearch(windowId, knowledgeKind) {
        const state = ensureKnowledgeBridgeState(windowId, knowledgeKind);
        if (state.pendingSearchTimer !== null) {
          clearTimeout(state.pendingSearchTimer);
          state.pendingSearchTimer = null;
        }
        const query = state.query.trim();
        const intent = updateKnowledgeSearchIntent(state, knowledgeKind, query);
        state.error = "";
        if (!query) {
          state.searching = false;
          state.queuedSearchQuery = "";
          state.queuedSearchIntent = null;
          restoreKnowledgeBaseEntries(state);
          renderKnowledgeBridge(windowId);
          return;
        }
        // AS-17.7: local number/title/metadata/label filtering from
        // baseEntries is visible immediately; the semantic completion later
        // replaces it with authoritative rows.
        applyLocalKnowledgeFilter(state, query);
        queueKnowledgeSearch(windowId, state, intent);
        renderKnowledgeBridge(windowId);
      }

      // Dispatch scheduling is separate from changing the visible results so
      // an unchanged base list can resume a cancelled timer without filtering
      // authoritative semantic results or replacing their DOM.
      function queueKnowledgeSearch(windowId, state, intent) {
        if (state.loading && state.baseEntries.length === 0) {
          state.searching = true;
          return;
        }
        if (
          state.semanticRetryActive &&
          state.semanticRetryTimer !== null &&
          !state.inFlightSearchIntent
        ) {
          state.searching = false;
          return;
        }
        if (state.inFlightSearchIntent) {
          state.queuedSearchIntent = intent;
          state.queuedSearchQuery = intent.query;
          state.searching = true;
          return;
        }
        state.searching = true;
        state.pendingSearchTimer = setTimeout(() => {
          state.pendingSearchTimer = null;
          const liveState = knowledgeBridgeStateMap.get(windowId);
          if (liveState !== state || !workspaceWindowById(windowId)) {
            return;
          }
          if (!knowledgeSearchIntentIsCurrent(state, intent)) {
            return;
          }
          if (!intent.query) {
            state.searching = false;
            restoreKnowledgeBaseEntries(state);
            renderKnowledgeBridge(windowId);
            return;
          }
          if (state.inFlightSearchIntent) {
            state.queuedSearchIntent = {
              ...intent,
              selectionGeneration: state.selectionGeneration,
            };
            state.queuedSearchQuery = intent.query;
            renderKnowledgeBridge(windowId);
            return;
          }
          sendKnowledgeSemanticSearch(windowId, {
            ...intent,
            selectionGeneration: state.selectionGeneration,
          });
        }, 250);
      }

      function dispatchKnowledgeDetailRequest(
        windowId,
        knowledgeKind,
        number,
        { explicit = false, subtaskChange = null, issueChange = null } = {},
      ) {
        const state = ensureKnowledgeBridgeState(windowId, knowledgeKind);
        const previousNumber = state.selectedNumber;
        const openingPreview = explicit && state.previewHidden;
        if (explicit) {
          state.selectedNumber = number;
          state.previewHidden = false;
          // Issue/SPEC selection is a local transition before any I/O.
          state.selectionGeneration = (state.selectionGeneration || 0) + 1;
          state.error = "";
          const findRow = (rows) =>
            Array.isArray(rows)
              ? rows.find((entry) => entry && entry.number === number)
              : null;
          const row = findRow(state.entries) || findRow(state.baseEntries) ||
            issueDetailEntry(state, number);
          const authoritative = state.detail && state.detail.number === number;
          if (!authoritative) {
            state.detail = row
              ? {
                  number: row.number,
                  title: row.title || "",
                  subtitle: `#${row.number}`,
                  state: row.state || "",
                  labels: Array.isArray(row.labels) ? row.labels.slice() : [],
                  sections: [],
                  launch_issue_number: row.number,
                  related_works: [],
                  // Read from the list row until the issue itself arrives.
                  provisional: true,
                }
              : null;
          }
        } else if (number !== state.selectedNumber) {
          return false;
        }
        state.detailLoading = true;
        const requestId = nextKnowledgeLoadRequestId++;
        state.detailRequestId = requestId;
        if (issueChange) state.issueEdits.get(number).requestId = requestId;
        state.detailRequestSelectionGeneration = state.selectionGeneration;
        state.detailRequestNumber = number;
        const effectiveKind = knowledgeKind || state.kind;
        if (explicit) {
          renderKnowledgeSelection(windowId, state, previousNumber, { focusPreview: openingPreview });
        } else {
          renderKnowledgeDetailOnly(windowId, state);
        }
        const change = subtaskChange ?? issueChange;
        const message = change == null ? {
          kind: "select_knowledge_bridge_entry",
          id: windowId,
          knowledge_kind: effectiveKind,
          request_id: requestId,
          number,
        } : {
          kind: issueChange ? "edit_issue" : "edit_issue_subtask",
          id: windowId,
          request_id: requestId,
          number,
          change,
        };
        if (subtaskChange?.kind === "add") state.subtaskDraftRequest = requestId;
        if (send(message) === "unavailable" && change != null) {
          state.detailLoading = false;
          if (issueChange) failIssueEdit(state.issueEdits.get(number), say`gwt is not connected. Try again when it is.`);
          else state.error = SUBTASK_NOT_SENT;
          renderKnowledgeStatusOnly(windowId, state);
          renderKnowledgeDetailOnly(windowId, state);
          return false;
        }
        state.detailInterrupted = false;
        return true;
      }

      function requestKnowledgeDetail(windowId, knowledgeKind, number) {
        if (knowledgeKind === "issue") readSpecRules(number);
        return dispatchKnowledgeDetailRequest(
          windowId,
          knowledgeKind,
          number,
          { explicit: true },
        );
      }

      function visibleKnowledgeLabels(labels = []) {
        return Array.isArray(labels) ? labels : [];
      }

      function shortRelatedSessionId(value) {
        const text = String(value || "").trim();
        if (text.length <= 12) {
          return text || say`unknown`;
        }
        return `${text.slice(0, 8)}...${text.slice(-4)}`;
      }

      function knowledgeRelatedWorkPendingKey(sessionId) {
        return `session:${sessionId}`;
      }

      function isKnowledgeRelatedResumePending(sessionId) {
        return Boolean(
          sessionId
            && launchPending
            && launchPending.isPending(knowledgeRelatedWorkPendingKey(sessionId)),
        );
      }

      function addKnowledgeRelatedSessionId(target, value) {
        const text = String(value || "").trim();
        if (text) {
          target.add(text);
        }
      }

      function knowledgeRelatedLiveSessionIds(agent, session) {
        const ids = new Set();
        addKnowledgeRelatedSessionId(ids, session?.agent_session_id);
        addKnowledgeRelatedSessionId(ids, session?.session_id);
        if (session?.is_active !== false) {
          addKnowledgeRelatedSessionId(ids, agent?.session_id);
        }
        return ids;
      }

      function knowledgeRelatedLiveWindowCandidates() {
        const windows = [];
        const seen = new Set();
        const append = (windowData) => {
          if (!windowData) {
            return;
          }
          const key = windowData.id || windowData.session_id || windows.length;
          if (seen.has(key)) {
            return;
          }
          seen.add(key);
          windows.push(windowData);
        };
        if (windowMap) {
          for (const windowData of windowMap.values()) {
            append(windowData);
          }
        }
        if (typeof getWorkspaceWindows === "function") {
          for (const windowData of getWorkspaceWindows() || []) {
            append(windowData);
          }
        }
        return windows;
      }

      function isKnowledgeRelatedLiveWindow(windowData) {
        const status = String(windowData?.status || "").toLowerCase();
        return status !== "stopped" && status !== "error";
      }

      function buildKnowledgeRelatedLiveSessionWindowsByConversation(works) {
        const windowsBySessionId = new Map();
        for (const windowData of knowledgeRelatedLiveWindowCandidates()) {
          if (!isKnowledgeRelatedLiveWindow(windowData)) {
            continue;
          }
          const sessionId = String(windowData?.session_id || "").trim();
          if (sessionId) {
            windowsBySessionId.set(sessionId, windowData);
          }
        }
        const liveSessionWindowsByConversation = new Map();
        for (const work of works || []) {
          for (const agent of work?.agents || []) {
            const liveWindow = windowsBySessionId.get(
              String(agent?.session_id || "").trim(),
            );
            if (!liveWindow) {
              continue;
            }
            for (const session of agent?.sessions || []) {
              const conversation = String(session?.agent_session_id || "").trim();
              if (conversation && !liveSessionWindowsByConversation.has(conversation)) {
                liveSessionWindowsByConversation.set(conversation, liveWindow);
              }
            }
          }
        }
        return liveSessionWindowsByConversation;
      }

      function findKnowledgeRelatedLiveWindow(agent, session, liveSessionWindowsByConversation) {
        const conversationWindow = session?.agent_session_id
          ? liveSessionWindowsByConversation?.get(String(session.agent_session_id).trim())
          : null;
        if (conversationWindow && isKnowledgeRelatedLiveWindow(conversationWindow)) {
          return conversationWindow;
        }
        const sessionIds = knowledgeRelatedLiveSessionIds(agent, session);
        if (sessionIds.size === 0) {
          return null;
        }
        for (const windowData of knowledgeRelatedLiveWindowCandidates()) {
          const liveIds = [
            windowData?.session_id,
            windowData?.agent_session_id,
          ]
            .map((value) => String(value || "").trim())
            .filter(Boolean);
          if (!liveIds.some((value) => sessionIds.has(value))) {
            continue;
          }
          if (!isKnowledgeRelatedLiveWindow(windowData)) {
            continue;
          }
          return windowData;
        }
        return null;
      }

      function resumeKnowledgeRelatedSession(agent, session) {
        const sessionId = String(agent?.session_id || "").trim();
        if (!sessionId) {
          return false;
        }
        const operationId = createLaunchOperationId("resume");
        if (
          launchPending
          && !launchPending.begin(
            knowledgeRelatedWorkPendingKey(sessionId),
            say`Resume`,
            operationId,
          )
        ) {
          return false;
        }
        const sent = send({
          kind: "resume_workspace_agent",
          operation_id: operationId,
          session_id: sessionId,
          agent_session_id: session?.agent_session_id || null,
        });
        if (sent === "unavailable") {
          launchPending?.release(knowledgeRelatedWorkPendingKey(sessionId));
          return false;
        }
        return true;
      }

      function filteredIssueEntries(state) {
        // `state.entries` is already the immediate local filter while a
        // request is pending and becomes the authoritative semantic result
        // set on completion. Reapplying substring filtering here would hide
        // valid semantic matches whose wording differs from the query.
        const entries = new Map((Array.isArray(state.entries) ? state.entries : [])
          .map(entry => [entry.number, entry]));
        // The inbox is already a complete row source. A separate knowledge
        // load supplies details, but may still be pending when Issues data
        // arrives at startup. Keep semantic search's result set authoritative.
        if (!state.query.trim()) {
          for (const live of Object.values(schedulerModel.read().inboxByIssue)) {
            const issue = live.issue;
            if (entries.has(issue.number)) continue;
            const labels = Array.isArray(issue.labels) ? issue.labels : [];
            entries.set(issue.number, { number: issue.number, title: issue.title,
              state: issue.state, labels, is_spec: issue.is_spec === true,
              monitor_state: live.state, exclusion_reason: live.exclusion_reason, start_waits: live.start_waits,
              dependency: live.dependency, stuck: live.stuck ?? null,
              meta: "", linked_branch_count: 0, related_work_count: 0, related_session_count: 0 });
          }
        }
        return [...entries].map(([, entry]) => queueProjectedEntry(entry));
      }

      function queueProjectedEntry(entry) {
        const live = schedulerModel.read().inboxByIssue[entry.number];
        // Cache-only rows retain their Work attention until the live inbox
        // arrives; a cached descriptor is never an authoritative observation.
        entry = { ...entry };
        delete entry.human_attention;
        delete entry.review_attention;
        delete entry.steering_attention;
        if (live) entry = { ...entry, review_attention:
          schedulerModel.read().reviewAttention.byIssue[entry.number] ?? null, human_attention:
          schedulerModel.read().humanAttention.byIssue[entry.number] ?? null,
          steering_attention: schedulerModel.read().steeringAttention.byIssue[entry.number] ?? null,
          waits_for_answer: waitsForAnswer(schedulerModel.read().status, entry.number),
          state: live.issue.state ?? entry.state, monitor_state: live.state,
          exclusion_reason: live.exclusion_reason ?? null, start_waits: live.start_waits ?? [], dependency: live.dependency ?? null, blocked_by_owner: live.blocked_by_owner ?? null, stuck: live.stuck ?? null, own_checks: live.own_checks ?? 0 };
        // The list of a page that just opened arrives before the queue's rows,
        // and a task that was stopped must not ask for anybody meanwhile.
        const stopped = !live && schedulerModel.read().status.task_stops?.find(stop => stop.issue_number === entry.number && stop.state === "stopped");
        const diagnosis = stopped ? `stopped: ${stopped.reason || say`no reason given`}` : live?.error_message;
        entry = { ...entry, error_message: typeof diagnosis === "string" ? diagnosis : null,
          readiness_diagnosis: typeof diagnosis === "string" &&
          unheardView(diagnosis) ? say`It has not told gwt yet that it started. Open the task to see why.` : null };
        if (!Array.isArray(schedulerModel.read().status.terminal_queue)) return entry;
        const index = schedulerModel.read().status.terminal_queue.findIndex(item => item.number === entry.number);
        const queued = index < 0 ? null : schedulerModel.read().status.terminal_queue[index];
        return { ...entry, queue_position: index < 0 ? null : index + 1,
          queued_by: queued?.queued_by,
          priority: queued?.priority,
          priority_reason: queued?.priority_reason,
          assigned_by: queued?.assigned_by,
          assigned_at: queued?.assigned_at,
          monitor_state: index >= 0 && (!entry.monitor_state || entry.monitor_state === "queued")
            ? "queued" : index < 0 && entry.monitor_state === "queued" ? null : entry.monitor_state };
      }

      function issueQueueColumnForEntry(entry, windowId) {
        const work = issueWorkRowForEntry(getActiveWorkProjection?.(), entry);
        return issueQueueColumn(entry, work, issueHasLocalAgent(entry));
      }

      function issueHasLocalAgent(entry) {
        return Boolean(agentActivityModel?.read().byIssue[entry.number]?.length);
      }

      function issueListGroupForEntry(entry, windowId) {
        const localLive = issueHasLocalAgent(entry);
        return issueListGroup(entry, issueWorkRowForEntry(getActiveWorkProjection?.(), entry), localLive,
          localLive ? issueCurrentAgentWindows(issueProjectWindows(windowId), entry)
            .map(target => issuePreviewStatusView(target).status) : [], taskAsked.of(entry.number));
      }

      // Only an issue whose place in the launch queue a person decides can be moved.
      const issueQueueMovable = column => ["backlog", "queued"].includes(column);

      function sendIssueQueueChange(windowId, state, message) {
        const explain = text => {
          state.queueFeedback = text;
          issueWindowViewModel.update(() => ({windowId}));
        };
        try {
          const outcome = send(message);
          // The page itself says that nothing was sent without a connection.
          explain(outcome === "unavailable" ? "" : outcome === false
            ? say`Queue change could not be sent. Reconnect and try again.`
            : outcome === "queued"
              ? say`Queue change is waiting for reconnection; it has not been confirmed.`
              : say`Queue change requested; waiting for server confirmation.`);
          return outcome !== "unavailable" && outcome !== false;
        } catch (error) {
          explain(say`Queue change could not be sent: ${error.message || error}`);
          return false;
        }
      }

      // The same from a task's own screen, which says there what came of it.
      function changeQueueOfTask(windowId, state, number, message) {
        state.queueFeedbackFor = [number];
        sendIssueQueueChange(windowId, state, message);
      }

      // FR-048: what can be done with the selected rows. Every selected issue
      // goes in one message, and nothing moves until the server confirms it.


      // Issue #3884 AC-6 (PM ruling 2026-09-02) / SPEC #3885 T-004: the read-only
      // status row an Issue row carries for its auto-launched agent — name, last
      // activity line, elapsed time, Windowize — shown whether or not the row is
      // selected. The agent state itself is the row's single primary badge
      // (AC-5), so the status row carries no second badge. It mounts no terminal;
      // Windowize stays the only hand-off (FR-010). After Windowize the same slot
      // shows a "Shown in Works" face (FR-012) that offers focus, never a second
      // input face for the PTY.

      // SPEC #3885 FR-014 / T-018: one pair of the split view — the Issue's own
      // header above its interactive terminal. Everything except the terminal
      // comes from the row's state model, so the same agent reads identically
      // in both view modes and neither face invents its own vocabulary.
      function issuePairContext(windowId, state, entry) {
        const work = issueWorkRowForEntry(getActiveWorkProjection?.(), entry);
        const faces = issueRowFaces(windowId, entry, work);
        return { windowId, state, entry, work, queue: null, target: faces.inlineWindow || faces.surfaceWindow, ...faces };
      }

      function issuePairView(windowId, state, entry, reviewer = null) {
        const context = reviewer ? { ...issuePairContext(windowId, state, entry), target: reviewer, inlineWindow: reviewer, surfaceWindow: null }
          : issuePairContext(windowId, state, entry);
        const { work, target, inlineWindow, surfaceWindow } = context;
        if (!target) return null;
        const { primary, actions, overflow } = issueRowStateModel({
          entry, work, inlineWindow, surfaceWindow,
          attention: work ? workAttentionFor?.(work) || null : null,
          localLive: issueHasLocalAgent(entry),
        });
        return {
          number: entry.number, windowId: target.id, title: entry.title || say`Issue #${entry.number}`,
          role: reviewer || onReview(entry, target) ? say`Review` : "",
          expanded: state.expandedPairs.has(target.id),
          badge: { ...primary, explained: { text: issueStateExplanation(primary, entry), key: `split-state-${entry.number}` } },
          elapsed: issueAgentElapsedLabel(target), stop: issueStopView(state, entry.number, "pair"),
          output: String(windowActivityDetail?.(target) || "").trim(),
          // The terminal hand-off (Windowize / Focus) belongs to the pair itself,
          // so it is shown among the actions.
          actions: reviewer ? [] : actions.map(action => issueRowActionView(action, context)),
          overflow: reviewer ? [] : overflow.map(action => issueRowActionView(action, context)),
          // FR-003a / US-4: a second terminal would double the input path.
          terminal: inlineWindow ? issueTerminalView(inlineWindow) : null,
        };
      }

      // Every terminal of a task at work, the one of its reviewer as well, and
      // which of them stand side by side. The rest wait above, one press away.
      const PAIRS_AT_ONCE = 4;
      function issuePairs(windowId, state) {
        const windows = issueProjectWindows(windowId);
        const all = filteredIssueEntries(state).filter(issueHasLocalAgent).flatMap(entry => {
          const pair = issuePairView(windowId, state, entry);
          if (!pair) return [];
          const reviewers = issueCurrentAgentWindows(windows, entry)
            .filter(target => target.id !== pair.windowId && onReview(entry, target) && ISSUE_ROW_STOPPABLE_AGENT_STATUSES.has(issuePreviewStatusView(target).status));
          return [pair, ...reviewers.map(target => issuePairView(windowId, state, entry, target))];
        }).concat(windows.filter(data => isLooseAgent(data, windowIssue) && ISSUE_ROW_STOPPABLE_AGENT_STATUSES.has(issuePreviewStatusView(data).status))
          .map(data => loosePairView(state, data)));
        const here = new Set(all.map(pair => pair.windowId));
        const kept = (state.chosenPairs || []).filter(id => here.has(id));
        const chosen = kept.length ? kept : all.slice(0, PAIRS_AT_ONCE).map(pair => pair.windowId);
        return { pairs: all.filter(pair => chosen.includes(pair.windowId)), chosen,
          choices: all.length < 2 ? [] : all.map(({ number, windowId: id, title, role }) => ({ id, number, title, role, on: chosen.includes(id) })) };
      }

      // The terminal of an agent without a task. Its own screen holds the rest.
      function loosePairView(state, target) {
        const { status, label, tone } = issuePreviewStatusView(target), tool = windowRoleBadgeLabel?.(target) || target.agent_id || say`Agent`;
        return { number: null, windowId: target.id, title: target.purpose_title || target.title || tool, role: tool, expanded: state.expandedPairs.has(target.id),
          badge: { key: `agent:${status}`, label, tone, explained: { text: say`One-off task. It belongs to no Issue.`, key: `split-state-${target.id}` } },
          elapsed: issueAgentElapsedLabel(target), stop: null, output: String(windowActivityDetail?.(target) || "").trim(), actions: [], overflow: [], terminal: issueTerminalView(target) };
      }

      const issueTerminalView = target => ({ key: `${target.id}:${target.session_id || ""}` });

      function issuePairActions(windowId, state) {
        return {
          open: (number, id) => number === null ? openLoneAgent(id) : requestKnowledgeDetail(windowId, state.kind, number),
          run(number, action) {
            const entry = state.entries.find(item => item.number === number);
            if (entry) runIssueRowAction(action, { ...issuePairContext(windowId, state, entry), at: "pair" });
          },
          stop: issueTalk.stop,
          closeStop: () => askToStop(windowId, state, null),
          // The size stays with the window, so a data refresh keeps it.
          resize(id, expanded) {
            state.expandedPairs[expanded ? "add" : "delete"](id);
            renderKnowledgeBridge(windowId);
          },
          // One always stays. A fifth one takes the place of the first chosen.
          choose(id) {
            const { chosen } = issuePairs(windowId, state);
            const next = chosen.includes(id) ? chosen.filter(other => other !== id) : [...chosen, id].slice(-PAIRS_AT_ONCE);
            if (!next.length) return;
            state.chosenPairs = next;
            renderKnowledgeBridge(windowId);
          },
          // FR-003: this is one of the two faces that may take input.
          openTerminal: (id, root) => createTerminalRuntime?.(id, root, { readOnly: false }),
        };
      }

      // SPEC #3885 T-020: one elapsed-time source for both faces of an agent.
      function issueAgentElapsedLabel(target) {
        const elapsed = issueAgentElapsedMs(target, windowRuntimeStateSince?.(target?.id));
        return elapsed === null ? "" : formatAgentElapsed(elapsed);
      }

      // SPEC #3885 Phase 5 (T-035 / FR-023): the Issue detail pane, top to
      // bottom: number + branch, title, state pill + PR / labels, one action
      // band, the AC gauge and checklist, the agent preview, the body folded to
      // its headings (only the first, the summary, open), Related work. The
      // pill reuses the row primary badge so both read the same word.
      function issueDetailEntry(state, number) {
        for (const list of [state.entries, state.baseEntries]) {
          const found = (Array.isArray(list) ? list : []).find(
            (entry) => entry?.number === number,
          );
          if (found) return found;
        }
        return filteredIssueEntries(state).find(entry => entry.number === number) || null;
      }

      function issueAutonomousRecord(number) {
        return schedulerModel.read().status.autonomous_issues?.find(record => record?.issue_number === number) || null;
      }

      // One change a person makes to an Issue on GitHub: its title, a comment
      // or a close. `state.issueEdits` holds, by Issue, the change on its way or
      // the refusal of the last one; the drafts stay until GitHub took them.
      function issueDraft(state, field, number) {
        return state.issueDrafts?.get(`${field}:${number}`);
      }

      function setIssueDraft(state, field, number, value) {
        state.issueDrafts ??= new Map();
        if (value === undefined) {
          state.issueDrafts.delete(`${field}:${number}`);
          state.issueDraftBases?.delete(`${field}:${number}`);
        } else state.issueDrafts.set(`${field}:${number}`, value);
      }

      // What GitHub held when the person began to edit the title or description.
      // `seen` is the text a Save may replace: that one, or a newer one that the
      // person was told about.
      const issueDraftBase = (state, field, number) => state.issueDraftBases?.get(`${field}:${number}`);

      function setIssueDraftBase(state, field, number, text) {
        (state.issueDraftBases ??= new Map()).set(`${field}:${number}`, { begun: text, seen: text });
      }

      // The note for the agent, kept on this computer. Its draft goes once it
      // was kept, and stays when that was refused.
      const startNotes = createStartNotes({ send, repliesModel: startNoteModel, onChange({ number, saved }) {
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          if (state.selectedNumber !== number || !state.drawing) continue;
          if (saved) setIssueDraft(state, "start-note", number, undefined);
          renderKnowledgeDetailOnly(windowId, state);
        }
      } });

      const issueDescription = detail => String((detail.sections || []).find(section => section.title === "Description" && !section.comment)?.body || "");
      // Trailing blanks and the kind of line end are no change.
      const asShown = text => text.replace(/\r\n/g, "\n").trimEnd();

      const issueTalk = createIssueTalk({ send, project: projectKey, repliesModel: taskReplies, isShown: () => [...knowledgeBridgeStateMap.keys()].some(knowledgeWindowIsVisible), onChange(number) {
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          if (state.drawing && (state.viewMode === "split" || state.selectedNumber === number)) renderKnowledgeBridge(windowId);
        }
      } });

      // `at` is where the choice is open: on the Issue, or on its pair beside it.
      const stopAsked = (state, number, at) => state.stopAsked?.number === number && state.stopAsked.at === at;
      function askToStop(windowId, state, number, at) {
        state.stopAsked = number === null ? null : { number, at };
        renderKnowledgeBridge(windowId);
      }
      function issueStopView(state, number, at) {
        const recorded = schedulerModel.read().status.task_stops?.some(stop => stop?.issue_number === number) ? taskStop(number) : null;
        return { asking: stopAsked(state, number, at), state: issueTalk.stopOf(number, recorded) };
      }

      function submitIssueEdit(windowId, state, number, field, change, stopWindows = []) {
        state.issueEdits.set(number, { number, field, stopWindows, requestId: null, error: "" });
        dispatchKnowledgeDetailRequest(windowId, "issue", number, { issueChange: change });
      }

      function failIssueEdit(edit, message) {
        edit.requestId = null;
        edit.error = message;
        edit.unread = true;
      }

      // The task was read again after a change failed. GitHub may have taken it
      // even though the answer never came.
      function reviewFailedEdit(state) {
        const { detail } = state, edit = state.issueEdits.get(detail?.number);
        if (!edit?.unread) return null;
        edit.unread = false;
        const { number, field } = edit, draft = String(issueDraft(state, field, number));
        const taken = field === "title" ? detail.title === draft.trim()
          : field === "body" ? asShown(issueDescription(detail)) === asShown(draft)
            : field === "close" && detail.state?.toLowerCase() === "closed";
        if (taken) return settleIssueEdit(state, edit, detail);
        const base = issueDraftBase(state, field, number), now = field === "title" ? detail.title : issueDescription(detail);
        if (base && asShown(now) !== asShown(base.seen)) {
          base.seen = now;
          edit.error = field === "title" ? say`The title on GitHub is "${now}" now. Press Save again to replace it with yours.`
            : say`The description on GitHub was changed meanwhile. The newer one is below. Press Save again to replace it with yours.`;
        }
        return null;
      }

      // GitHub took the change: drop its draft and carry the new title and
      // state to the list rows, which are only read again on the next refresh.
      function settleIssueEdit(state, { number, field, stopWindows }, detail) {
        state.issueEdits.delete(number);
        setIssueDraft(state, field, number, undefined);
        const updated = rows => Array.isArray(rows) ? rows.map(row =>
          row?.number === number ? { ...row, title: detail.title, state: detail.state } : row) : rows;
        state.entries = updated(state.entries);
        state.baseEntries = updated(state.baseEntries);
        return stopWindows;
      }

      function issueEditError(state, number, field) {
        const edit = state.issueEdits.get(number);
        return edit?.field === field ? edit.error : "";
      }

      function issueEditPending(state, number, field = null) {
        const edit = state.issueEdits.get(number);
        return Boolean(edit?.requestId) && (!field || edit.field === field);
      }

      function closeIssuePreview(windowId, state) {
        state.queueFeedbackFor = null;
        state.previewHidden = true;
        renderKnowledgeBridge(windowId);
        const element = windowMap.get(windowId);
        focusElement(element?.querySelector(`.knowledge-row[data-issue-number="${state.selectedNumber}"] .knowledge-row-select`)
          || element?.querySelector(".knowledge-search"));
      }

      // The list again, as the person left it.
      function showTaskList() {
        for (const [windowId, state] of knowledgeBridgeStateMap) if (state.drawing && !state.previewHidden && state.viewMode !== "split") closeIssuePreview(windowId, state);
      }

      function issueDetailAgent(target) {
        const tool = windowRoleBadgeLabel?.(target) || target.agent_id;
        return {
          windowId: target.id, name: windowDisplayTitle?.(target) || target.id,
          tool: tool ? say`This run uses ${tool}` : say`This run uses an unknown tool`,
          activity: String(windowActivityDetail?.(target) || "").trim(),
          status: issuePreviewStatusView(target),
        };
      }

      // FR-049: a failure reads as what happened, what it means and what to do,
      // above everything else the detail holds.
      function issueDetailFailure(entry, work, localLive) {
        const recovery = issueStopReason(entry) === null ? issueLaunchRecovery(entry) : "";
        if (issueListGroup(entry, work, localLive) !== "error" && !recovery) return null;
        return [
          [say`What happened`, said(String(entry?.error_message || "").trim()) || say`The agent reported an error without any details.`],
          [say`Impact`, localLive ? say`The agent stopped working on this issue. Other issues go on.`
            : say`No agent is working on this issue. Other issues go on.`],
          [say`Next`, recovery || say`Check the agent output, then return the issue to the queue.`],
        ];
      }

      // The issue the pane shows, as its list row and its actions read it.
      function issueDetailContext(windowId, state) {
        const { detail } = state;
        const number = Number(detail?.number ?? state.selectedNumber);
        const cached = issueDetailEntry(state, number);
        let entry = queueProjectedEntry(cached || {
          number, title: detail?.title, state: detail?.state, labels: detail?.labels || [],
        });
        // The queue learns that an issue closed a while after the detail.
        const closed = Number(detail?.number) === number && detail.state?.toLowerCase() === "closed";
        if (closed && issueEntryStateKey(entry) !== "closed") {
          entry = { ...entry, state: "closed", queue_position: undefined, queued_by: undefined,
            monitor_state: entry.monitor_state === "queued" ? undefined : entry.monitor_state };
        }
        const work = issueWorkRowForEntry(getActiveWorkProjection?.(), entry);
        const faces = issueRowFaces(windowId, entry, work);
        const queued = canonicalQueuedKnowledgeEntries(state);
        const index = queued.findIndex(item => item.number === entry.number);
        return {
          windowId, state, entry, work,
          attention: work ? workAttentionFor?.(work) || null : null,
          queue: index >= 0 && !closed ? { index, length: queued.length } : null,
          ...faces,
          localLive: issueHasLocalAgent(entry),
          target: faces.inlineWindow || faces.surfaceWindow,
        };
      }

      // FR-050: an answer is given on Home, and a question about an issue
      // starts there with the issue quoted. Nothing is sent from here.
      function issueDetailHeaderView(context, detail, { number, open, closing }) {
        const { entry, work, queue, windowId } = context;
        const row = issueRowStateModel(context);
        const band = issueDetailActionModel(context);
        // FR-046: the list's name for the state comes first, then its cause.
        // The list and the conversation say how a stopped or a waiting task stands.
        const task = issueTask(entry, issueProjectWindows(windowId)), { group } = task;
        const groupName = task.halted ? taskState(task).state : TASK_GROUPS[group].label;
        const waitsForPerson = entry.human_attention || entry.review_attention || entry.steering_attention;
        const prState = String(work?.pr_state || "").trim(), stuck = stuckOn(group, entry, work);
        const source = entry.queued_by === "auto-refill" ? say`Earlier version`
          : entry.queued_by === "urgent" ? say`Urgent label` : say`Operator`;
        // What the agent or the record of a task did last says nothing more once
        // it is done, stopped or on hold.
        const plain = task.halted || task.paused || group === "done" && /^(agent|work):/.test(row.primary.key);
        return {
          branch: work?.branch || "",
          title: { text: detail.title, editable: open, draft: open ? issueDraft(context.state, "title", number) : undefined,
            busy: issueEditPending(context.state, number), error: issueEditError(context.state, number, "title") },
          status: {
            plain, group: groupName === row.primary.label && !plain ? null : { key: group, label: groupName },
            // Beside the state of the task, "Idle" alone reads as its opposite.
            badge: { ...row.primary, ...(row.primary.key === "agent:idle" ? { label: say`Agent is idle` } : null), explained: { text: issueStateExplanation(row.primary, entry), key: `detail-state-${number}` } },
            reason: task.halted || task.paused ? task.reason : waitsForPerson ? row.secondary.find(item => item.key === "reason")?.label
              : [stuck?.label, stuck?.reason].filter(Boolean).join(": "),
            pr: work?.pr_number ? `PR #${work.pr_number}${prState && !(taskEnded(entry) && /^open$/i.test(prState)) ? ` · ${prStateText(prState)}` : ""}` : "",
            labels: visibleKnowledgeLabels(detail.labels || []),
          },
          queuedBy: entry.queued_by ? { label: say`Queued by: ${source}`,
            explained: { text: issueQueueSourceExplanation(entry), key: `provenance-${number}` } } : null,
          priority: queue ? { label: say`Priority: ${issueQueuePriorityLabel(entry)}`,
            assignment: entry.assigned_by ? { by: entry.assigned_by,
              time: entry.assigned_at ? { at: entry.assigned_at, ...formatTime(entry.assigned_at) } : null } : null } : null,
          band: {
            phase: band.phase,
            actions: band.actions.map(action => action === "open-pr"
              ? { id: action, label: say`Open PR`, href: work.pr_url } : issueRowActionView(action, context)),
            overflow: band.overflow.map(action => issueRowActionView(action, context)),
          },
          github: detail.url || "",
          home: { answer: entry.monitor_state === "needs_human" && issueStopReason(entry) === null && taskAsked.of(entry.number) === "waiting", close: open && !closing },
        };
      }

      // Issue #7729 (SPEC #7007 N-2): the operations an Issue takes from its
      // detail, in one place whatever its state. Priority is the launch queue
      // order. Session controls open current and past sessions.
      function issueDetailOperations(context, detail, listed) {
        const { entry, queue } = context;
        const past = (detail.related_works || []).flatMap(work => work.agents || [])
          .flatMap(agent => agent.sessions || []).filter(session => !session.is_active).length;
        const live = issueRowActionAvailable("open-window", context);
        const started = issueHasLocalAgent(entry) || issueListGroupForEntry(entry, context.windowId) === "active";
        // A button that the band above already shows is not repeated here.
        const above = issueDetailActionModel(context).actions;
        return {
          priority: {
            status: started ? say`It has started` : queue ? say`Position ${queue.index + 1} of ${queue.length} in the launch queue` : say`Not in the launch queue`,
            actions: started ? [] : (queue ? ["move-to-top", "move-up", "move-down"] : ["queue-push"])
              .filter(action => !above.includes(action) && issueRowActionAvailable(action, context))
              .map(action => issueRowActionView(action, context)),
          },
          sessions: {
            status: [live ? say`Current session` : say`No current session`,
              past === 0 ? say`No past sessions` : past === 1 ? say`1 past session` : say`${past} past sessions`].join(" · "),
            // Its own id: the action band above already carries "open-window".
            // An agent of the list below has the button in its own row.
            open: live && !listed ? { ...issueRowActionView("open-window", context), id: "open-terminal", label: say`Open terminal`,
              aria: say`Open the terminal of the current session for task #${entry.number}` } : null,
            past: past > 0,
          },
        };
      }

      function issueDetailRelatedWorks(detail) {
        const works = Array.isArray(detail.related_works) ? detail.related_works : [];
        const liveWindows = buildKnowledgeRelatedLiveSessionWindowsByConversation(works);
        const projected = (getActiveWorkProjection?.()?.active_works || []).flatMap(workspace => workspace.works || []);
        const session = (agent, item) => {
          const live = findKnowledgeRelatedLiveWindow(agent, item, liveWindows);
          const resumable = agent.session_id && item.resumable !== false;
          return {
            label: say`Session ${shortRelatedSessionId(item.agent_session_id)}`, active: Boolean(item.is_active),
            sessionId: agent.session_id || "", conversationId: item.agent_session_id || undefined, windowId: live?.id,
            action: live ? { kind: "focus" }
              : resumable ? { kind: "resume", busy: isKnowledgeRelatedResumePending(agent.session_id) } : null,
          };
        };
        return works.map(work => {
          // Closing targets a launch-scoped Work, never its branch Workspace.
          const own = projected.find(item => item.id === work.id);
          const closable = own && !["done", "discarded"].includes(own.lifecycle_state)
            && (own.manual_close_allowed === true || own.close_blocked_reason);
          return {
            id: work.id, title: work.title || say`Untitled work`, status: work.status_category || "",
            branch: work.branch, path: shownPath(work.worktree_path),
            close: closable ? { blocked: own.manual_close_allowed === true ? undefined : closeBlockedText(own.close_blocked_reason),
              pending: Boolean(launchPending?.isPending(workClosePendingKey(work.id))) } : null,
            agents: (Array.isArray(work.agents) ? work.agents : []).map(agent => {
              const tool = agent.display_name || agent.agent_id || say`Agent`;
              return { name: agent.agent_name ? `${agent.agent_name} (${tool})` : tool,
                sessions: (Array.isArray(agent.sessions) ? agent.sessions : []).map(item => session(agent, item)) };
            }),
          };
        });
      }

      // The body of the issue: its own text, which a person can change, then
      // what the pull request, the theme, the specs and the runs say about it.
      function issueDetailBodyView(context, detail, { number, open, closing }) {
        const { windowId, state, entry, work } = context;
        const sections = detail.sections || [];
        const texts = sections.filter(section => !section.comment);
        const description = !entry.is_spec && texts[0]?.title === "Description" ? texts[0] : null;
        // Without a read section there is nothing yet to say the body is empty.
        const describable = open && sections.length > 0 && !state.detailLoading;
        const busy = issueEditPending(state, number);
        const theme = parentThemeForIssue(number);
        const subtasks = detail.subtasks || [];
        const agents = issueCurrentAgentWindows(issueProjectWindows(windowId), entry);
        const related = issueDetailRelatedWorks(detail);
        const others = texts.filter(section => section !== description);
        const base = open ? issueDraftBase(state, "body", number) : null;
        if (base && asShown(issueDescription(detail)) !== asShown(base.begun)) others.unshift({ title: say`Newer description on GitHub`, open: true,
          content: description?.content ?? { type: "markdown_tree", nodes: [], body: say`It is empty now.` } });
        const comments = sections.filter(section => section.comment);
        const editable = !entry.is_spec && detail.state?.toLowerCase() !== "closed" && !state.detailLoading && !state.error;
        const view = {
          closing: closing ? { busy, error: issueEditError(state, number, "close"),
            agents: agents.map(target => windowDisplayTitle?.(target) || target.title || say`The agent`).join(", ") } : null,
          closed: detail.state?.toLowerCase() === "closed",
          agents: agents.map(issueDetailAgent),
          pullRequest: work?.pr_number ? { number: work.pr_number, url: String(work.pr_url || "").trim(),
            facts: issuePullRequestFacts(work, issueAutonomousRecord(number), taskEnded(entry)) } : null,
          together: open ? sharedAgentOf(number, schedulerModel.read().inboxByIssue) : [],
          run: howItRuns(detail.work, { open, toolName, formatTime,
            agents: agents.map(target => ({ id: target.id, name: windowDisplayTitle?.(target) || target.title || say`Agent`, account: agentAccount(target.id), choice: agentAccountChoice(target.id) })) }),
          operations: issueDetailOperations(context, detail, agents.length > 0),
          loading: Boolean(state.detailLoading),
          theme: theme ? { number: theme.number, title: theme.title, url: theme.url,
            done: Math.min(theme.completed, theme.total), total: theme.total } : null,
          specs: specsForIssue(number),
          subtasks: { items: subtasks, total: subtasks.length, done: subtasks.filter(item => item.done).length,
            editable, draft: state.subtaskDrafts?.get(number) || "" },
          description: !entry.is_spec && (description || describable) ? {
            content: description?.content, editable: open, draft: open ? issueDraft(state, "body", number) : undefined,
            busy, saving: issueEditPending(state, number, "body"), error: issueEditError(state, number, "body"),
          } : null,
          sections: others.map((section, index) => ({ title: section.title === "Description" ? say`Description` : section.title, content: section.content, open: section.open ?? (index === 0 && !description) })),
          // A preview made from the list row has not read the comments yet.
          comments: !entry.is_spec && sections.length > 0 ? {
            items: comments.map(({ comment, title, body, content }) => ({
              author: comment.author || title, content, long: String(body || "").length > 600,
              time: comment.created_at ? { at: comment.created_at, ...formatTime(comment.created_at) } : null,
            })),
            editable: open, draft: issueDraft(state, "comment", number) || "",
            busy, posting: issueEditPending(state, number, "comment"), error: issueEditError(state, number, "comment"),
          } : null,
          related,
        };
        return { ...view, empty: !view.loading && !theme && !view.specs.length && !subtasks.length && !editable
          && !view.description && !others.length && !view.comments && !related.length };
      }

      // Everything that holds a queued task, or what comes next when nothing
      // does (scheduler FR-072), each with its way out. Gates the row has no
      // code for come first.
      function issuePlaceWaits(entry, next) {
        const waits = startWaitsOf(entry), held = queuedIssueWaitReason(entry);
        if (!waits.length) return [{ text: held?.text || next, help: startWaitHelp({ code: held?.code }) }];
        const drain = schedulerModel.read().status?.drain && held ? [{ text: held.text, help: null }] : [];
        return [...drain, ...waits.map(wait => ({ help: startWaitHelp(wait),
          text: wait.code === "not_ready" && wait.detail ? `${startWaitLabel(wait)} ${said(wait.detail)}` : startWaitLabel(wait) }))]
          .filter(({ text }, index, all) => text && all.findIndex(item => item.text === text) === index);
      }

      function helpWithWait(windowId, state, number, { to, here }) {
        if (here?.message) changeQueueOfTask(windowId, state, number, here.message);
        else if (to === "limit") document.dispatchEvent(new document.defaultView.CustomEvent("settings:open", { detail: { section: "work" } }));
        else if (to === "github") openGithubSignIn();
        else if (to === "accounts") openAccounts();
        else if (to === "needs") openDecisions();
      }

      // Where a task that did not begin stands: its turn, why it waits, and the
      // tasks next to it in the queue.
      function issuePlaceView(windowId, { entry, queue, state }) {
        const group = issueListGroupForEntry(entry, windowId);
        // The queue still names a task for a moment after it started, and one
        // that asks or waits has started too.
        if (group === "active" || issueHasLocalAgent(entry)) return null;
        if (!queue) {
          return group === "backlog"
            ? { title: say`Not in the queue yet`, waits: [{ text: say`The PM decides when it joins the queue. If it is urgent, add it here.`, help: null }], near: [] } : null;
        }
        const queued = canonicalQueuedKnowledgeEntries(state), first = queue.index === 0;
        const from = Math.max(0, Math.min(queue.index - 1, queued.length - 3));
        return {
          autonomy: projectAutonomy(),
          title: first ? say`Next to start` : say`${queue.index + 1} in line to start`,
          waits: issuePlaceWaits(entry, first ? say`It starts as soon as a place is free.`
            : say`It starts once the tasks before it have started and a place is free.`),
          near: queued.length < 2 ? [] : queued.slice(from, from + 3).map((item, index) =>
            ({ number: item.number, title: issueDetailEntry(state, item.number)?.title || "", position: from + index + 1, current: item.number === entry.number })),
        };
      }

      function issueDetailView(windowId, state, { wholePage, notice }) {
        if (wholePage && state.previewHidden === true) return { view: { hidden: true } };
        const { detail } = state;
        const shell = { head: wholePage, aside: !wholePage, notice, begun: wholePage && openTask(state.selectedNumber, { probe: true }) };
        if (!detail) return { view: { ...shell, waiting: state.detailLoading ? say`Loading detail` : say`Select a task`, choose: !state.detailLoading } };
        const context = issueDetailContext(windowId, state);
        const { entry } = context;
        const number = Number(detail.number ?? state.selectedNumber);
        const open = !entry.is_spec && !detail.provisional && detail.state?.toLowerCase() === "open";
        const at = { number, open, closing: open && issueDraft(state, "close", number) !== undefined };
        const criteria = (detail.sections || []).flatMap(section =>
          issueAcceptanceProgress(section?.body, section?.content?.nodes).items);
        return { context, view: { ...shell, issue: {
          number,
          ...issueDetailHeaderView(context, detail, at),
          stop: issueStopView(state, number, "issue"),
          queueAnswer: state.queueFeedback && state.queueFeedbackFor?.includes(number) ? { text: state.queueFeedback, held: heldOffer(state) } : null,
          place: open ? issuePlaceView(windowId, context) : null,
          startNote: detail.state?.toLowerCase() === "open" && ["queued", "backlog"].includes(issueListGroupForEntry(entry, windowId))
            ? { ...startNotes.view(number), draft: issueDraft(state, "start-note", number) } : null,
          failure: issueDetailFailure(entry, context.work, context.localLive),
          acceptance: { items: criteria, done: criteria.filter(item => item.done).length, total: criteria.length },
          ...issueDetailBodyView(context, detail, at),
        } } };
      }

      // What the pane asks for. Each reads the issue on screen at that moment.
      function issueDetailActions(windowId, drawing) {
        const state = () => knowledgeBridgeStateMap.get(windowId);
        const number = () => drawing.context.entry.number;
        const detail = () => state().detail;
        const draftOf = field => issueDraft(state(), field, number());
        const redraw = () => renderKnowledgeDetailOnly(windowId, state());
        const submit = (field, change, stop) => submitIssueEdit(windowId, state(), number(), field, change, stop);
        const seen = field => issueDraftBase(state(), field, number()).seen;
        const cancel = field => {
          setIssueDraft(state(), field, number(), undefined);
          if (state().issueEdits.get(number())?.field === field) state().issueEdits.delete(number());
          redraw();
        };
        return {
          talk: issueTalk.actions,
          closePreview: () => closeIssuePreview(windowId, state()),
          openNotice: ({ key, message }) => showIssueNotice(key, message),
          renderFailed: message => issueRenderFailed(windowId, message),
          run: action => runIssueRowAction(action, drawing.context),
          stop: options => issueTalk.stop(number(), options),
          changeQueue: message => changeQueueOfTask(windowId, state(), number(), message),
          closeStop: () => askToStop(windowId, state(), null),
          openAgent(id) {
            const target = issueProjectWindows(windowId).find(item => item.id === id);
            if (target) runIssueRowAction("open-window", { ...drawing.context, target,
              inlineWindow: isContainedPlacement(target) ? target : null, surfaceWindow: isContainedPlacement(target) ? null : target });
          },
          answerOnHome: () => openDecisions(),
          askPm: () => askProjectManager({ number: number(), title: drawing.context.entry.title }),
          askToSeparate: others => askProjectManager({ number: number(), title: drawing.context.entry.title,
            request: say`Please give this task an agent of its own, apart from ${others.map(other => `#${other}`).join(", ")}.` }),
          askForHelp: request => askProjectManager({ number: number(), title: drawing.context.entry.title, ...(request ? { request } : {}) }),
          helpWith: help => helpWithWait(windowId, state(), number(), help),
          askForChange: () => askProjectManager({ number: number(), title: drawing.context.entry.title, request: `${say`Please change how this task runs:`} ` }),
          openAccounts: () => openAccounts(),
          showResults: () => { closeIssuePreview(windowId, state()); showTasksView("results"); },
          openTheme: theme => openTheme(theme),
          openIssue: issue => openTask(issue) || requestKnowledgeDetail(windowId, "issue", issue),
          openTask: tab => openTask(number(), { terminal: tab === "terminal" }),
          openSpec: id => openSpec(id, number(), detail()?.title),
          draft: (field, value) => setIssueDraft(state(), field, number(), value),
          // Focus goes to the field, or to the answer that changes nothing.
          edit(field) {
            const text = field === "title" ? detail().title : field === "body" ? issueDescription(detail()) : null;
            setIssueDraft(state(), field, number(), text?.replace(/\r\n/g, "\n") ?? true);
            if (text !== null) setIssueDraftBase(state(), field, number(), text);
            redraw();
            focusElement(windowMap.get(windowId)?.querySelector(field === "close" ? '[data-action="cancel-close-issue"]' : `[data-issue-draft="${field}:${number()}"]`));
          },
          cancel,
          saveTitle() {
            const title = draftOf("title").trim(), previous = seen("title");
            if (!title || issueEditPending(state(), number())) return;
            if (title === previous) cancel("title");
            else submit("title", { kind: "rename", title, previous });
          },
          saveDescription() {
            const body = draftOf("body"), previous = seen("body");
            if (!body.trim() || issueEditPending(state(), number())) return;
            if (asShown(body) === asShown(previous)) cancel("body");
            else submit("body", { kind: "body", body, previous });
          },
          saveStartNote() {
            const text = draftOf("start-note");
            if (text !== undefined) startNotes.save(number(), text.trim());
          },
          postComment() {
            const body = String(draftOf("comment") || "").trim();
            if (body && !issueEditPending(state(), number())) submit("comment", { kind: "comment", body });
          },
          closeIssue(reason) {
            submit("close", { kind: "close", reason },
              issueCurrentAgentWindows(issueProjectWindows(windowId), drawing.context.entry).map(target => target.id));
          },
          draftSubtask(value) {
            state().subtaskDrafts ??= new Map();
            state().subtaskDrafts.set(number(), value);
          },
          changeSubtask: change => dispatchKnowledgeDetailRequest(windowId, "issue", number(), { subtaskChange: change }),
          openRelated({ windowId: live, sessionId, conversationId }) {
            if (live) {
              focusWindowLocally(live);
              sendWindowFocus(live);
            } else if (resumeKnowledgeRelatedSession({ session_id: sessionId }, { agent_session_id: conversationId })) redraw();
          },
          async closeWork(id, kind) {
            if (launchPending?.isPending(workClosePendingKey(id))) return;
            // Discarded work cannot be continued, so a stray press must not decide it.
            if (kind === "discarded" && !await confirm(say`Discard this work? It cannot be continued afterwards.`, { title: say`Discard this work`, action: say`Discard` })) return;
            launchPending?.begin(workClosePendingKey(id), say`Close work`);
            send({ kind: "close_work", work_id: id, close_kind: kind });
          },
        };
      }

      // Reported once for each cause, and shown where the drawing failed.
      function issueRenderFailed(windowId, message) {
        const state = knowledgeBridgeStateMap.get(windowId);
        const key = `issue-window:${windowId}:render`;
        if (state && state.renderError !== message) {
          state.renderError = message;
          send({ kind: "report_knowledge_error", id: windowId, stage: "render", message });
          reportSurfaceError({ key, title: say`Tasks`, message });
        }
        return { label: say`The task could not be drawn`, key, message };
      }

      // The window is drawn by one React root. A draw changes only the parts of
      // the view that it works out again; the others stay the same objects.
      function drawIssueWindow(state, change) {
        const { drawing } = state;
        drawing.view = { ...drawing.view, ...change };
        drawing.island.update({ view: drawing.view, actions: drawing.actions });
      }

      function mountIssueWindow(windowId, state, body) {
        state.drawing?.island.unmount();
        const drawing = { otherHost: null, context: null, view: { id: windowId, detailHidden: state.previewHidden } };
        drawing.actions = {
          tasks: issueScreenActions(windowId, state), pairs: issuePairActions(windowId, state), detail: issueDetailActions(windowId, drawing),
          pressed: () => { focusWindowLocally(windowId); sendWindowFocus(windowId); },
          placeOtherWork: host => { drawing.otherHost = host; },
          renderFailed: message => issueRenderFailed(windowId, message),
          openNotice: ({ key, message }) => showIssueNotice(key, message),
        };
        drawing.island = mountIsland("issue-window", createIslandContainer(body), { view: drawing.view, actions: drawing.actions });
        state.drawing = drawing;
      }

      // The open Issue, and its mark in the list. The list itself is not worked
      // out again. It hides the list, so a failed read is told here as well.
      function issueWindowDetail(windowId, state) {
        const notice = state.error ? { label: say`The task could not be read`, key: issueWindowErrorKey(windowId), message: shownLoadError(state.error) } : null;
        const wholePage = state.viewMode !== "split";
        const { view, context } = issueDetailView(windowId, state, { wholePage, notice });
        state.drawing.context = context;
        // Once somebody worked on it, its conversation shows what is on record.
        issueTalk.follow(view.issue && !view.begun && !view.hidden && wholePage ? view.issue.number : null);
        if (view.issue) view.issue.record = issueTalk.recordOf(view.issue.number);
        if (view.issue?.record?.question) view.issue.home.answer = false;
        return { detail: view, detailHidden: state.previewHidden, selected: wholePage && state.previewHidden ? null : state.selectedNumber };
      }

      function renderKnowledgeDetailOnly(windowId, state, { focusPreview = false } = {}) {
        if (!state.drawing) return;
        issueWindowViewModel.update(() => ({ windowId, detailOnly: true, focusPreview }));
      }

      function renderKnowledgeSelection(windowId, state, previousNumber, { focusPreview = false } = {}) {
        if (!windowMap.get(windowId)) return;
        renderKnowledgeStatusOnly(windowId, state);
        renderKnowledgeDetailOnly(windowId, state, { focusPreview });
      }

      function formatRefreshedTime(ms) {
        const date = new Date(ms);
        return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
      }

      function showIssueNotice(key, message) {
        if (openSurfaceNotice(key)) return;
        reportSurfaceError({ key, title: say`Tasks`, message });
        openSurfaceNotice(key);
      }

      function renderKnowledgeStatusOnly(windowId, state) {
        const element = windowMap.get(windowId);
        if (!element) return;
        // FR-017: Issue window errors go to the notification center, never
        // a persistent red band.
        syncIssueWindowErrorReport(windowId, state);
      }

      function canonicalQueuedKnowledgeEntries(state) {
        if (Array.isArray(schedulerModel.read().status.terminal_queue)) return schedulerModel.read().status.terminal_queue;
        const source = Array.isArray(state.baseEntries) && state.baseEntries.length > 0
          ? state.baseEntries
          : state.entries;
        return (Array.isArray(source) ? source : []).map(queueProjectedEntry)
          .filter(
            (entry) =>
              isIssueInTerminalQueue(entry),
          )
          .slice()
          .sort(
            (left, right) =>
              Number(left.queue_position) - Number(right.queue_position) ||
              Number(left.number) - Number(right.number),
          );
      }

      function moveQueuedKnowledgeEntry(windowId, state, issueNumber, direction) {
        const queued = canonicalQueuedKnowledgeEntries(state);
        const index = queued.findIndex((entry) => entry.number === issueNumber);
        const targetIndex = index + direction;
        if (index < 0 || targetIndex < 0 || targetIndex >= queued.length) return;
        changeQueueOfTask(windowId, state, issueNumber, { kind: "issue_monitor_queue_move", issue_number: issueNumber, position: targetIndex });
      }

      function moveQueuedKnowledgeEntryToTop(windowId, state, issueNumber) {
        const queued = canonicalQueuedKnowledgeEntries(state);
        const index = queued.findIndex((entry) => entry.number === issueNumber);
        if (index <= 0) return;
        changeQueueOfTask(windowId, state, issueNumber, { kind: "issue_monitor_queue_move", issue_number: issueNumber, position: 0 });
      }

      // SPEC #3885 T-004 (FR-006): every Issue action the row can offer, keyed by
      // the `data-action` the tests and the Playwright specs address.
      const ISSUE_ROW_ACTION_VIEWS = Object.freeze({
        "launch-now": Object.freeze({ label: say`Launch now`, aria: number => say`Launch now task #${number}` }),
        "queue-push": Object.freeze({
          label: say`Add to queue`,
          aria: number => say`Add to queue task #${number}`,
        }),
        "queue-remove": Object.freeze({
          label: say`Remove from queue`,
          aria: number => say`Remove from queue task #${number}`,
        }),
        "move-up": Object.freeze({ label: say`↑ Move up`, aria: number => say`Move up task #${number}` }),
        "move-down": Object.freeze({ label: say`↓ Move down`, aria: number => say`Move down task #${number}` }),
        "continue-work": Object.freeze({ label: say`Continue work`, aria: number => say`Continue work on task #${number}` }),
        "cleanup-work": Object.freeze({ label: say`Clean Up`, aria: number => say`Clean up work for task #${number}` }),
        "launch-agent": Object.freeze({ label: say`Start an agent`, aria: number => say`Start an agent for task #${number}` }),
        "windowize-issue-preview": Object.freeze({
          label: say`Windowize`,
          aria: number => say`Open the agent terminal in its own window for task #${number}`,
        }),
        "focus-surface-window": Object.freeze({
          label: say`Focus window`,
          aria: number => say`Focus the agent window for task #${number}`,
        }),
        // SPEC #3885 FR-015: the only place an agent can be stopped from.
        "stop-agent": Object.freeze({
          label: say`Stop…`,
          aria: number => say`Stop task #${number}`,
        }),
        // Issue #3628 (AC-3): release the failure hold without launching.
        "requeue-issue": Object.freeze({
          label: say`Return to queue`,
          aria: number => say`Return to the queue task #${number}`,
        }),
        // SPEC #3885 Phase 5 (T-035 / FR-023): the detail pane's action band.
        "open-window": Object.freeze({
          label: say`Open window`,
          aria: number => say`Open the agent window for task #${number}`,
        }),
        "move-to-top": Object.freeze({
          label: say`Move to top`,
          aria: number => say`Move to the top of the queue task #${number}`,
        }),
      });
      // Ids this surface Windowized, so the row keeps its "Shown in Works" face
      // even before the Work projection reports the agent's window id.
      const windowizedAgentWindowIds = new Set();

      function runIssueRowAction(action, { windowId, state, entry, work, target, inlineWindow, surfaceWindow, at = "issue" }) {
        if (action === "focus-surface-window" && surfaceWindow) target = surfaceWindow;
        switch (action) {
          case "launch-now":
            startByHand?.({ issue: entry.number, fromQueue: true });
            return;
          case "queue-push":
            changeQueueOfTask(windowId, state, entry.number, { kind: "issue_monitor_queue_push", issue_numbers: [entry.number] });
            return;
          case "queue-remove":
            changeQueueOfTask(windowId, state, entry.number, { kind: "issue_monitor_queue_remove", issue_numbers: [entry.number] });
            return;
          case "move-up":
            moveQueuedKnowledgeEntry(windowId, state, entry.number, -1);
            return;
          case "move-down":
            moveQueuedKnowledgeEntry(windowId, state, entry.number, 1);
            return;
          case "move-to-top":
            moveQueuedKnowledgeEntryToTop(windowId, state, entry.number);
            return;
          // The detail pane's single "Open window": Windowize an inline
          // preview, or focus the agent that is already in Agents.
          case "open-window":
            runIssueRowAction(
              !surfaceWindow && inlineWindow ? "windowize-issue-preview" : "focus-surface-window",
              { windowId, state, entry, work, target, surfaceWindow },
            );
            return;
          case "continue-work":
            continueWork?.(work.id);
            return;
          case "cleanup-work":
            if (work?.cleanup_candidate) {
              openWorkspaceCleanup?.(work.cleanup_candidate, windowId);
            }
            return;
          case "launch-agent":
            startByHand?.({ issue: entry.number });
            return;
          case "windowize-issue-preview":
            if (target?.id) {
              windowizedAgentWindowIds.add(target.id);
              windowizeIssuePreviewWindow?.(target.id);
            }
            return;
          case "focus-surface-window":
            if (target?.id) {
              focusWindowLocally(target.id);
              sendWindowFocus(target.id);
            }
            return;
          case "stop-agent":
            askToStop(windowId, state, entry.number, at);
            return;
          // Issue #3628 (AC-3): identity-free by design — the rows this exists
          // for have no launch left to name. The driver refuses any row a live
          // launch still owns, so the button cannot kill a running agent.
          case "requeue-issue":
            send({
              kind: "issue_monitor_requeue",
              issue_number: entry.number,
            });
            return;
          default:
            return;
        }
      }

      // How one action of an issue reads, and whether it can be taken now.
      function issueRowActionView(action, { entry, work, queue }) {
        const { label, aria } = ISSUE_ROW_ACTION_VIEWS[action] || { label: action, aria: number => `${action} task #${number}` };
        const view = { id: action, run: action, label, aria: aria(entry.number), disabled: false };
        if ((action === "move-up" || action === "move-to-top") && queue) return { ...view, disabled: queue.index <= 0 };
        if (action === "move-down" && queue) return { ...view, disabled: queue.index >= queue.length - 1 };
        if (action === "cleanup-work" && !work?.cleanup_candidate) {
          // The backend owns cleanup eligibility (live agent / live process).
          // The row must never infer it from merged state alone.
          const blockedReason = work?.cleanup_blocked_reason || "";
          return { ...view, disabled: true, blockedReason, title: cleanupBlockedTitle(blockedReason) };
        }
        return view;
      }

      function issueProjectWindows(windowId) {
        const catalog = windowCatalogModel?.read().catalog;
        const windows = (typeof getWorkspaceWindows === "function" ? getWorkspaceWindows() : [])
          .map(windowData => Object.hasOwn(catalog?.runtimeStates || {}, windowData.id)
            ? { ...windowData, status: catalog.runtimeStates[windowData.id] } : windowData);
        const tabs = catalog?.appState?.tabs;
        if (!tabs) return windows;
        const project = tabs.find(tab => tab.workspace?.windows?.some(window => window.id === windowId));
        const ids = new Set((project?.workspace?.windows || []).map(window => window.id));
        return windows.filter(window => ids.has(window.id));
      }

      function issueCurrentAgentWindows(windows, entry) {
        const agents = agentActivityModel?.read().byIssue[entry.number] || [];
        return windows.filter(target => agents.some(agent =>
          agent.window_id === target.id && agent.session_id === target.session_id));
      }

      function issueRowFaces(windowId, entry, work) {
        const windows = issueProjectWindows(windowId);
        const inline = issueCurrentAgentWindows(issuePreviewWindowsForIssue(windows, windowId, entry.number), entry);
        const surfaceWindows = issueCurrentAgentWindows(
          issueSurfaceAgentWindowsForIssue(windows, work, windowizedAgentWindowIds, entry.number), entry);
        const isLive = candidate => ISSUE_ROW_STOPPABLE_AGENT_STATUSES.has(issuePreviewStatusView(candidate).status);
        const liveSurface = surfaceWindows.find(isLive);
        if (liveSurface) return { inlineWindow: null, surfaceWindow: liveSurface };
        const inlineWindow = inline.find(isLive) || null;
        if (inlineWindow) return { inlineWindow, surfaceWindow: surfaceWindows[0] || null };
        if (surfaceWindows[0]) return { inlineWindow: null, surfaceWindow: surfaceWindows[0] };
        return { inlineWindow: inline[0] || null, surfaceWindow: null };
      }



      const onReview = (entry, target) => Boolean((agentActivityModel?.read().byIssue[entry.number] || []).find(agent => agent.window_id === target.id)?.review_dispatch);

      // One task of the list, from its Issue, its Work and the agents on it.
      function issueTask(entry, windows) {
        const local = issueHasLocalAgent(entry);
        const work = issueWorkRowForEntry(getActiveWorkProjection?.(), entry);
        const agents = local ? issueCurrentAgentWindows(windows, entry) : [];
        const statuses = agents.map(target => issuePreviewStatusView(target).status);
        const asked = taskAsked.of(entry.number), group = issueListGroup(entry, work, local, statuses, asked);
        const context = { entry, work, attention: work ? workAttentionFor?.(work) || null : null, localLive: local,
          inlineWindow: null, surfaceWindow: agents[0] || null };
        const primary = issueRowPrimaryView(context);
        const facts = issueRowFacts({ ...context, primary });
        const fact = key => facts.find(item => item.key === key)?.label;
        const wait = group === "queued" ? queuedIssueWaitReason(entry) : null;
        // The person or the PM stopped it, or its agent goes on by itself.
        const stopReason = issueStopReason(entry);
        const halted = group === "stopped" && (stopReason !== null || asked === "stopped" && ["needs_human", "launch_failed", "agent_failed"].includes(entry.monitor_state));
        const paused = local && group === "stopped" && asked === "paused" && entry.monitor_state !== "needs_human";
        const stuck = halted || paused ? null : stuckOn(group, entry, work);
        const why = halted && stopReason !== null ? stopOf(schedulerModel.read().status, entry.number)?.line || say`This task was stopped. “${stopReason}”`
          : paused ? waitInWords(agents.map(target => windowCatalogModel?.read().catalog.waitingDetails?.[target.id]).find(Boolean)) || say`It waits to go on.`
            : group === "needs" && asked === "waiting" && !entry.human_attention && !(entry.own_checks > 0) && entry.monitor_state !== "needs_human" && !statuses.includes("waiting")
              ? say`A question about it waits for your answer.` : "";
        const unwatched = group === "active" && work?.managed_hook_health?.status === "degraded";
        // The state the list has no word for says what holds the task.
        const cause = ["needs", "error", "stopped", "queued"].includes(group) && ![TASK_GROUPS.queued.label, TASK_GROUPS[group].label].includes(primary.label) ? primary.label : "";
        const idle = group === "active" && statuses.length > 0 && !statuses.some(status => ["running", "starting", "waiting"].includes(status));
        return {
          number: entry.number, title: entry.title || say`Issue #${entry.number}`, group, position: entry.queue_position ?? null,
          halted, paused, idle, past: (idle || ["stopped", "error"].includes(group)) && Boolean(taskAsked.past?.(entry.number)),
          // How it goes back into the queue, when a person can put it there.
          putBack: ["requeue-issue", "queue-push"].find(action => issueRowActionAvailable(action, { entry, work })) ?? null,
          movable: issueQueueMovable(issueQueueColumn(entry, work, local)),
          who: [...new Set(agents.map(target => [windowRoleBadgeLabel?.(target) || target.agent_id || say`Agent`,
            onReview(entry, target) && say`Review`, agentModel(target.id)].filter(Boolean).join(" · ")))],
          reason: why || fact("reason") || (wait?.scope === "issue" ? wait.text : "") || stuck?.reason || cause,
          notes: [{ key: "unwatched", text: unwatched ? say`gwt cannot follow this agent: its hooks do not work` : "" }, { key: "stuck", text: stuck?.label }, ...["queue-priority", "bundle", "recovery", "elsewhere", "recorded", "closed"]
            // Who holds the task is already the reason it is stuck.
            .filter(key => key !== "elsewhere" || stuck?.kind !== "conflict")
            .map(key => ({ key, text: fact(key) || (key === "recorded" && primary.key === "work:recorded" ? primary.label : "") }))]
            .filter(note => note.text),
          pills: [work?.pr_number ? `PR #${work.pr_number}` : ""].filter(Boolean),
          // Says so before the themes are read, too.
          theme: (entry.labels || []).includes("gwt-theme"),
        };
      }

      // The bar on top: what the project's queue does now and what limits it.
      function issueRunView(queued, running) {
        const { status, statusObserved, counts } = schedulerModel.read();
        const { autonomy, pmKind } = projectAutonomy();
        const wait = autonomy?.monitor_enabled ? queuedIssueWaitReason(null) : null;
        // Full places hold nothing while no task waits for one.
        const held = wait && (queued > 0 || wait.code !== "slots_full") ? wait.text : "";
        const capacity = schedulerCapacityNotice();
        const diagnostics = schedulerDiagnosticsKey(effectiveSchedulerState(status, normalizedSchedulerQuotaHold(status)));
        const { completedToday } = issueThemes();
        return {
          running, queued, doneToday: completedToday,
          held: Boolean(held),
          note: runNote({ state: statusObserved ? projectAutonomyState(autonomy).state : "unknown", agents: autonomy?.active_agents, queued, held, tasksOn: autonomy?.monitor_enabled === true }),
          waits: statusObserved ? decisionWaitsView(status.decision_waits, pmKind, { enabled: status.enabled }) : null,
          githubStop: githubStop()?.title ?? "",
          limit: counts.maxActive ? say`Tasks at once: ${counts.maxActive}` : say`Settings`,
          limitTitle: [status.launch_profile_source === "saved" ? say`Agent settings Saved: ${status.launch_profile_summary}` : say`Tasks start with your accounts, in the order of Tools and accounts.`,
            schedulerEffectiveLaunchText(status.effective_launch_profile)].filter(Boolean).join("\n"),
          capacity: capacity && { attention: capacity.attention, label: capacity.badge },
          failure: diagnostics ? say`Details of the failure` : "",
        };
      }

      const windowIssue = data => agentActivityModel?.read().agents?.find(agent => agent.window_id === data.id)?.issue_number
        ?? data.linked_issue_number ?? data.placement?.issue_number;

      function issueScreenView(windowId, state) {
        const windows = issueProjectWindows(windowId);
        const all = filteredIssueEntries(state);
        // FR-035: a closed issue leaves the list as soon as no agent works on it.
        const entries = all.filter(entry => issueEntryStateKey(entry) !== "closed" || issueHasLocalAgent(entry));
        const tasks = entries.map(entry => issueTask(entry, windows));
        // A selected task that started, finished or left the list is no longer selectable.
        const movable = new Set(tasks.filter(task => task.movable).map(task => task.number));
        for (const number of state.queueSelection) if (!movable.has(number)) state.queueSelection.delete(number);
        const queue = canonicalQueuedKnowledgeEntries(state).map(entry => entry.number);
        const themes = issueThemes(), { status, statusObserved } = schedulerModel.read();
        const unread = state.loading && !tasks.length && knowledgeEntriesAreEmpty(state);
        const split = state.viewMode === "split";
        const loose = looseWork({ windows, filter: state.issueListFilter, query: state.query, toolOf: data => windowRoleBadgeLabel?.(data) || data.agent_id, issueOf: windowIssue,
          isPastAgent: taskAsked.pastAgent, all: Boolean(state.tasksShown.pastAgents) });
        const list = tasksView({ tasks, themes: themes.themes, filter: state.issueListFilter, query: state.query, closed: all.length - entries.length,
          picked: state.queueSelection, folds: state.taskFolds, shown: state.tasksShown,
          ready: !state.loading && !state.error, unread, searchGap: state.semanticGap });
        const left = split || state.query.trim() || !["open", "active"].includes(state.issueListFilter) ? null : notResumedView({ tasks, windows, issueOf: windowIssue, isPastAgent: taskAsked.pastAgent,
          left: windowCatalogModel?.read().catalog.appState.tabs.flatMap(tab => tab.workspace?.not_resumed || []),
          busy: isKnowledgeRelatedResumePending, shown: state.tasksShown.left });
        const asked = split || state.viewMode === "results" ? null : askedView({ ...requests(), filter: state.issueListFilter, query: state.query, folded: state.taskFolds.asked, shown: state.tasksShown.asked });
        return { ...list, loose, asked, notResumed: left, empty: loose.agents.length || loose.past || loose.terminals.length ? null : list.empty, split, results: state.viewMode === "results" ? resultsView(finishedWork.store.read(), { tokens: todayTokens(), verification: schedulerModel.read().status?.verification_capacity }) : null,
          finished: state.issueListFilter === "finished" ? finishedView(finishedWork.store.read(), { query: state.query }) : null, query: state.query, autonomy: projectAutonomy(),
          // A task keeps its place in line while its agent works, asks or waits for its limit; it no longer waits to start.
          run: issueRunView(queue.filter(number => !tasks.some(task => task.number === number && task.group !== "queued")).length, tasks.filter(task => task.group === "active" && !task.idle).length),
          selection: selectionView({ tasks, picked: state.queueSelection, queue }), feedback: state.queueFeedback || "",
          held: heldOffer(state),
          otherNames: statusObserved ? otherNameNotes(status.queued_under_other_names) : [],
          failure: state.error ? say`The tasks could not be read · Details` : "",
          // Nothing was read yet, so there is nothing to count and nothing is "empty".
          progress: !unread ? "" : state.loadSlow ? say`Reading the tasks is taking longer than usual.` : say`Reading the tasks…`,
          themeNote: themes.truncated && !list.list && list.sections.length ? { reading: Boolean(themes.reading), error: themes.error || "", more: Boolean(themes.readRest) } : null,
          reloaded: state.refreshedAt ? say`Last read ${formatRefreshedTime(state.refreshedAt)}` : "",
          reloading: !state.refreshEnabled || (state.loading && !knowledgeEntriesAreEmpty(state)),
          reportNote: statusObserved && status.autonomous_mode && list.sections.length && state.issueListFilter === "open" ? AUTOMATIC_REPORTS_NOTE : "",
        };
      }

      function issueScreenActions(windowId, state) {
        const change = apply => (...values) => { apply(...values); issueWindowViewModel.update(() => ({ windowId })); };
        const openNotice = (key, report) => { if (key && !openSurfaceNotice(key)) { report(); openSurfaceNotice(key); } };
        return {
          open: number => openTask(number, { title: filteredIssueEntries(state).find(entry => entry.number === number)?.title })
            || requestKnowledgeDetail(windowId, state.kind, number),
          readRestOfThemes: () => issueThemes().readRest?.(),
          openTheme, openShell, openReports, openWindow, openLoneAgent,
          closeWindow: id => send({ kind: "close_window", id }),
          resume: change(session => resumeKnowledgeRelatedSession({ session_id: session })),
          putBack: change(({ number, putBack }) => {
            if (putBack === "requeue-issue") send({ kind: "issue_monitor_requeue", issue_number: number });
            else sendIssueQueueChange(windowId, state, { kind: "issue_monitor_queue_push", issue_numbers: [number] });
          }),
          startByHand,
          create: () => openNewIssue(),
          openSettings: () => document.dispatchEvent(new document.defaultView.CustomEvent("settings:open", { detail: { section: "issues" } })),
          openChat,
          openCapacity: () => {
            const notice = schedulerCapacityNotice();
            if (!notice) return;
            if (notice.attention) {
              capacityOpened = true;
              reportedSchedulerCapacity = JSON.stringify(notice);
            }
            reportSurfaceNotice(notice);
            openSurfaceNotice(notice.key);
          },
          openDiagnostics: () => {
            const { status } = schedulerModel.read();
            const key = schedulerDiagnosticsKey(effectiveSchedulerState(status, normalizedSchedulerQuotaHold(status)));
            const blackout = key === SCHEDULER_BLACKOUT_KEY;
            if (!key || openLastingNotice(blackout ? "no_agent" : "issues_failure")) return;
            const { message, details } = blackout ? { message: said(status.agent_blackout) } : currentMonitorDiagnostic();
            openNotice(key, () => reportSurfaceError({ key, title: say`Scheduler`, message, details }));
          },
          openFailure: () => openNotice(issueWindowErrorKey(windowId),
            () => reportSurfaceError({ key: issueWindowErrorKey(windowId), title: say`Tasks`, message: shownLoadError(state.error) })),
          retry: () => { requestKnowledgeBridge(windowId, state.kind); renderKnowledgeBridge(windowId); },
          reload: () => { requestKnowledgeBridge(windowId, state.kind, true); renderKnowledgeBridge(windowId); },
          search: query => { state.query = query; state.tasksShown = {}; scheduleKnowledgeSearch(windowId, state.kind); },
          loadFinished: finishedWork.load,
          setFilter: change(filter => { state.issueListFilter = filter; state.tasksShown = {}; if (filter === "finished") finishedWork.load(); }),
          setView: change(view => { state.viewMode = view; if (view === "results") finishedWork.load(); }),
          openRequest,
          fold: change((id, folded) => { state.taskFolds[id] = folded; }),
          show: change((id, count) => { state.tasksShown[id] = count; }),
          pick: change(number => { if (!state.queueSelection.delete(number)) state.queueSelection.add(number); }),
          clearPicked: change(() => state.queueSelection.clear()),
          change: message => { state.queueFeedbackFor = null; if (sendIssueQueueChange(windowId, state, message)) state.queueSelection.clear(); issueWindowViewModel.update(() => ({ windowId })); },
          leaveEmpty: kind => {
            if (kind === "none" || kind === "closed") { openHome(); return; }
            if (kind === "search") {
              state.query = "";
              scheduleKnowledgeSearch(windowId, state.kind);
            } else state.issueListFilter = "open";
            issueWindowViewModel.update(() => ({ windowId }));
          },
        };
      }

      function renderIssueKnowledgeBridge(windowId, state) {
        // SPEC #3885 FR-014 / AC-14: list is the default face; split is the one
        // that takes input.
        const split = state.viewMode === "split";
        renderKnowledgeStatusOnly(windowId, state);
        const tasks = issueScreenView(windowId, state);
        const { pairs, choices } = split ? issuePairs(windowId, state) : { pairs: null, choices: null };
        renderOtherWork(state.drawing.otherHost, windowId);
        drawIssueWindow(state, { tasks, pairs, pairChoices: choices, notice: null, ...issueWindowDetail(windowId, state),
          // Work without an Issue stands under the whole list only.
          listHidden: !split && (state.issueListFilter !== "open" || Boolean(state.query.trim())) });
      }

      function renderKnowledgeBridge(windowId) {
        const element = windowMap.get(windowId);
        if (!element) {
          return;
        }
        const state = ensureKnowledgeBridgeState(
          windowId,
          knowledgeKindForPreset(workspaceWindowById(windowId)?.preset),
        );
        // An error changes the list presentation outside the data revision.
        // The next successful completion must rebuild it to remove that state.
        if (state.error) {
          state.entriesRevision = null;
          state.entriesContent = null;
        }
        issueWindowViewModel.update(() => ({ windowId }));
      }

      function renderAllKnowledgeBridgeWindows() {
        for (const windowId of knowledgeBridgeStateMap.keys()) {
          renderKnowledgeBridge(windowId);
        }
      }
      // SPEC-3064 Phase 3 (E6d): Knowledge window mount moved verbatim from
      // app.js mountWindowBody (surface === "knowledge" branch).
      function mountKnowledgeWindow(windowData, body) {
          const knowledgeKind = knowledgeKindForPreset(windowData.preset);
          if (knowledgeKind !== "issue") return;
          loadIssueThemes();
          send({ kind: "get_repository_labels", refresh: false });
          const state = ensureKnowledgeBridgeState(
            windowData.id,
            knowledgeKind,
          );
          if (!state.monitorSubscriptions) {
            // Register views only at mount; receive-side state creation is data-only.
            // Initial rendering follows registration so a failed mount can retry.
            let mounted = false;
            state.monitorSubscriptions = [
              schedulerModel.subscribeFrame(model => model, () => {
                if (mounted) renderKnowledgeBridge(windowData.id);
              }),
            ];
            if (agentActivityModel) {
              state.monitorSubscriptions.push(agentActivityModel.subscribeFrame(model => model, () => {
                if (mounted) renderKnowledgeBridge(windowData.id);
              }));
            }
            if (taskAsked.subscribe) {
              state.monitorSubscriptions.push(taskAsked.subscribe(() => {
                if (mounted) renderKnowledgeBridge(windowData.id);
              }));
            }
            if (windowCatalogModel) {
              state.monitorSubscriptions.push(windowCatalogModel.subscribeFrame(model =>
                JSON.stringify([model.catalog.appState.tabs.flatMap(tab => tab.workspace?.not_resumed || []), model.catalog.appState.tabs.flatMap(tab => tab.workspace?.windows || [])
                  .map(windowData => [windowData.id, windowData.session_id, windowData.linked_issue_number, windowData.purpose_title,
                    windowData.placement?.kind === "issue_preview" ? windowData.placement.issue_number : null,
                    Object.hasOwn(model.catalog.runtimeStates, windowData.id)
                      ? model.catalog.runtimeStates[windowData.id] : windowData.status])]), () => {
                if (mounted) renderKnowledgeBridge(windowData.id);
              }));
            }
            mounted = true;
          }
          const pendingIndexTarget = pendingIndexOpenTargetsByPreset.get(windowData.preset);
          mountIssueWindow(windowData.id, state, body);
          if (pendingIndexTarget?.knowledgeKind === knowledgeKind) {
            pendingIndexOpenTargetsByPreset.delete(windowData.preset);
            // The list carries no detail, and need not hold the task.
            requestKnowledgeDetail(windowData.id, knowledgeKind, pendingIndexTarget.number);
          }
          send({ kind: "list_issue_monitor" });
          if (!state.loading && (!state.detail || knowledgeEntriesAreEmpty(state))) {
            requestKnowledgeBridge(
              windowData.id,
              knowledgeKind,
              false,
            );
          }
          ensureKnowledgeAutoRefresh(windowData.id, knowledgeKind);
          renderKnowledgeBridge(
            windowData.id,
          );
          return;
      }

      // SPEC-3064 Phase 3 (E6d): receive() bodies for knowledge_* events
      // moved verbatim from app.js; the case arms in app.js delegate here.
      function applyKnowledgeReceiveEvent(event) {
        switch (event.kind) {
          case "knowledge_revision": {
            applyKnowledgeCacheRevision(event);
            break;
          }
          case "knowledge_entries": {
            knowledgeCompletionViewModel.update(() => ({ windowId: event.id, entriesReceipt: event }));
            break;
          }
          case "knowledge_search_results": {
            knowledgeCompletionViewModel.update(() => ({ windowId: event.id, searchReceipt: event }));
            break;
          }
          case "knowledge_detail": {
            knowledgeCompletionViewModel.update(() => ({ windowId: event.id, detailReceipt: event }));
            break;
          }
          case "knowledge_error": {
            knowledgeCompletionViewModel.update(() => ({ windowId: event.id, errorReceipt: event }));
            break;
          }
          default:
            break;
        }
      }

      // SPEC #3885 FR-011: the Windowized agent lives in Agents, but its header
      // still shows the Issue. This is the one place that answers "what do we know
      // about Issue #N right now" so the terminal header never re-derives Issue state.
      function issueContextForNumber(issueNumber) {
        const number = Number(issueNumber);
        if (!Number.isFinite(number)) return null;
        let entry = null;
        for (const state of knowledgeBridgeStateMap.values()) {
          const lists = [state?.entries, state?.baseEntries];
          for (const list of lists) {
            if (!Array.isArray(list)) continue;
            const found = list.find((candidate) => Number(candidate?.number) === number);
            if (found) {
              entry = found;
              break;
            }
          }
          if (entry) break;
        }
        const work = entry ? issueWorkRowForEntry(getActiveWorkProjection?.(), entry) : null;
        return { entry, work, attention: work ? workAttentionFor?.(work) || null : null };
      }

      schedulerModel.subscribe(model => model.status, syncSchedulerErrorReport);
      knowledgeEventRefreshModel.subscribe(model => model, ({ kind, forceReload }) => {
        if (kind === "projection") refreshKnowledgeWorkSnapshot(forceReload);
        if (kind === "monitor") {
          for (const state of knowledgeBridgeStateMap.values()) {
            state.eventRefreshDirty = true;
          }
          scheduleKnowledgeEventRefresh();
        }
        if (kind === "resume") resumeVisibleKnowledgeEventRefresh();
      });
      knowledgeAutoRefreshModel.subscribe(model => model.revision, flushVisibleKnowledgeWindows);
      // Receive commits completion state; the synchronous view owns list,
      // selection and detail rendering.
      knowledgeCompletionViewModel.subscribe(model => model, ({ windowId, previousNumber, entriesReceipt, detailReceipt, errorReceipt, searchReceipt }) => {
        const state = knowledgeBridgeStateMap.get(windowId);
        if (!state) return;
        if (entriesReceipt) {
          const event = entriesReceipt;
          if (
            normalizeKnowledgeKind(event.knowledge_kind) !==
              normalizeKnowledgeKind(state.kind)
          ) {
            return;
          }
          if (event.request_id && !state.ownedLoadRequestIds.has(event.request_id)) {
            return;
          }
          // Issue #3297: a response that lost the race against the 5s
          // recovery timer carries a superseded request_id, but while the
          // window still has no data it is strictly better than the empty
          // view — apply it; a newer in-flight response overwrites it.
          if (
            event.request_id &&
            event.request_id !== state.loadRequestId &&
            !knowledgeEntriesAreEmpty(state)
          ) {
            return;
          }
          const queuedQuery = state.query.trim();
          const previousNumber = state.selectedNumber;
          const incomingEntries = event.entries || [];
          const previousSelectedEntry = state.baseEntries.find(entry => entry.number === previousNumber);
          const incomingSelectedEntry = incomingEntries.find(entry => entry.number === previousNumber);
          const relatedSnapshot = entry => JSON.stringify([
            entry.related_work_refs || [], entry.related_work_count || 0,
            entry.related_session_count || 0,
          ]);
          const refreshSelectedDetail = state.selectionGeneration > 0 &&
            previousSelectedEntry && incomingSelectedEntry &&
            relatedSnapshot(previousSelectedEntry) !== relatedSnapshot(incomingSelectedEntry);
          // Closed or opened again on GitHub while its detail is open. The list
          // drops a closed issue when it is read from GitHub again.
          const selectedStateChanged = state.selectionGeneration > 0 &&
            state.detail?.state && Number(state.detail.number) === previousNumber &&
            (incomingSelectedEntry ? issueEntryStateKey(state.detail) !== issueEntryStateKey(incomingSelectedEntry)
              : previousSelectedEntry && issueEntryStateKey(state.detail) === "open");
          const entriesContent = JSON.stringify(incomingEntries);
          const unchangedEntries = !state.error && !state.renderError &&
            ((typeof event.revision === "string" && event.revision.length > 0 &&
              event.revision === state.entriesRevision) || entriesContent === state.entriesContent);
          // Legacy senders without revisions also preserve identical rows.
          state.entriesContent = entriesContent;
          state.entriesRevision = event.revision || null;
          const keepSelectedNumber =
            state.selectedNumber &&
            incomingEntries.some((entry) => entry.number === state.selectedNumber);
          state.baseEntries = incomingEntries.slice();
          state.cacheRevision = event.cache_revision ?? null;
          if (state.autoRefreshChanged && state.cacheRevision !== null &&
              state.cacheRevision === state.autoRefreshRevision) {
            state.autoRefreshChanged = false;
            state.autoRefreshDirty = false;
          }
          state.baseEmptyMessage = event.empty_message || "";
          if (!queuedQuery) {
            state.entries = state.baseEntries.slice();
            state.emptyMessage = state.baseEmptyMessage;
            state.searching = false;
          }
          // FR-101: an initial-load / list completion may refresh rows
          // but must never move an explicit selection.
          if (
            state.selectionGeneration > 0 ||
            (event.request_id === state.loadRequestId &&
              state.loadSelectionGeneration !== state.selectionGeneration)
          ) {
            // keep state.selectedNumber untouched
          } else {
            state.selectedNumber = keepSelectedNumber
              ? state.selectedNumber
              : event.selected_number ?? null;
          }
          state.refreshEnabled = Boolean(event.refresh_enabled);
          state.refreshedAt = Date.now();
          state.error = "";
          // A cache-first list can precede the related-work snapshot used by
          // an explicit selection. Refresh its detail without selecting anew.
          if (refreshSelectedDetail || selectedStateChanged) {
            dispatchKnowledgeDetailRequest(windowId, state.kind, previousNumber, { explicit: false });
          }
          const renderCompletion = () => {
            if (unchangedEntries) renderKnowledgeSelection(windowId, state, previousNumber);
            else renderKnowledgeBridge(windowId);
          };
          if (finishKnowledgeLoad(state, event.id, event.knowledge_kind)) {
            renderCompletion();
            return;
          }
          if (queuedQuery) {
            if (unchangedEntries) {
              if (!state.inFlightSearchIntent && state.pendingSearchTimer === null) {
                queueKnowledgeSearch(event.id, state,
                  updateKnowledgeSearchIntent(state, event.knowledge_kind, queuedQuery));
              }
              renderCompletion();
              return;
            }
            scheduleKnowledgeSearch(
              event.id,
              event.knowledge_kind,
            );
            return;
          }
          renderCompletion();
          return;
        }
        let settled = null;
        const answered = (errorReceipt || detailReceipt)?.request_id;
        const edit = answered && [...state.issueEdits.values()].find(({ requestId }) => requestId === answered);
        if (edit && errorReceipt) {
          failIssueEdit(edit, errorReceipt.message);
          // The person may be waiting for another Issue meanwhile.
          if (answered === state.detailRequestId) state.detailLoading = false;
          // Refused because it changed there: only the newer text shows by what.
          if (issueDraftBase(state, edit.field, edit.number)) dispatchKnowledgeDetailRequest(windowId, "issue", edit.number);
          renderKnowledgeDetailOnly(windowId, state);
          return;
        }
        if (errorReceipt) {
          const event = errorReceipt;
          const isSearchError =
            typeof event.request_id === "number" && typeof event.query === "string";
          if (isSearchError) {
            const activeIntent = state.inFlightSearchIntent;
            if (!activeIntent || event.request_id !== activeIntent.requestId) {
              return;
            }
            state.inFlightSearchIntent = null;
            state.searchInFlight = false;
            state.inFlightSearchRequestId = 0;
            const responseMatchesIntent =
              normalizeKnowledgeKind(event.knowledge_kind) === activeIntent.kind &&
              event.query.trim() === activeIntent.query &&
              knowledgeSearchIntentIsCurrent(state, activeIntent);
            if (!responseMatchesIntent) {
              dispatchLatestKnowledgeSearchIntent(event.id, state);
              return;
            }
            state.queuedSearchIntent = null;
            state.queuedSearchQuery = "";
            state.searching = false;
            invalidateKnowledgeSemanticRetry(state);
            if (event.error_domain !== "non_semantic") {
              // Legacy/untyped semantic failures are deliberately silent
              // and never start the typed indefinite retry ladder.
              renderKnowledgeStatusOnly(windowId, state);
            } else {
              state.error = event.message;
              renderKnowledgeBridge(windowId);
            }
            return;
          }

          if (
            normalizeKnowledgeKind(event.knowledge_kind) !==
              normalizeKnowledgeKind(state.kind)
          ) {
            return;
          }
          const matchesLoadRequest = event.request_id === state.loadRequestId;
          const matchesDetailRequest =
            event.request_id === state.detailRequestId &&
            state.detailRequestSelectionGeneration === state.selectionGeneration &&
            state.detailRequestNumber === state.selectedNumber;
          const matchesInitialIdless =
            !event.request_id && state.selectionGeneration === 0;
          if (!matchesLoadRequest && !matchesDetailRequest && !matchesInitialIdless) {
            return;
          }
          if (
            matchesLoadRequest &&
            state.loadSelectionGeneration !== state.selectionGeneration
          ) {
            finishKnowledgeLoad(state, event.id, event.knowledge_kind);
            return;
          }
          const startedQueuedRefresh = matchesLoadRequest
            ? finishKnowledgeLoad(state, event.id, event.knowledge_kind)
            : false;
          if (matchesLoadRequest) {
            state.error = startedQueuedRefresh ? "" : event.message;
          } else {
            state.error = state.detailError = event.message;
          }
          state.searching = false;
          state.detailLoading = false;
          if (matchesLoadRequest) {
            renderKnowledgeBridge(windowId);
          } else {
            renderKnowledgeStatusOnly(windowId, state);
            renderKnowledgeDetailOnly(windowId, state);
          }
          return;
        }
        if (detailReceipt) {
          const event = detailReceipt;
          if (normalizeKnowledgeKind(event.knowledge_kind) !== normalizeKnowledgeKind(state.kind) ||
              !(edit || knowledgeDetailRequestMatches(state, event))) return;
          if (edit) {
            for (const id of settleIssueEdit(state, edit, event.detail)) send({ kind: "stop_window", id });
            // The person may have opened another Issue meanwhile.
            if (event.detail.number !== state.selectedNumber) {
              renderKnowledgeBridge(windowId);
              return;
            }
          }
          // The issue that could not be read has been read now.
          if (state.detailError && state.error === state.detailError) state.error = "";
          state.detailError = "";
          previousNumber = state.selectedNumber;
          const matchesLoadRequest =
            !event.request_id || event.request_id === state.loadRequestId;
          if (state.subtaskDraftRequest === event.request_id) {
            state.subtaskDrafts?.delete(event.detail?.number);
            state.subtaskDraftRequest = null;
          }
          state.detail = event.detail ? { ...event.detail,
            sections: (event.detail.sections || []).map(section => ({ ...section,
              content: { type: "markdown_tree", nodes: Array.isArray(section.body_tree) ? section.body_tree : [], body: section.body || "" } })) } : null;
          state.selectedNumber = event.detail?.number ?? state.selectedNumber ?? null;
          if (matchesLoadRequest) {
            finishKnowledgeLoad(state, event.id, event.knowledge_kind);
          }
          state.detailLoading = false;
          settled = edit ? null : reviewFailedEdit(state);
          for (const id of settled || []) send({ kind: "stop_window", id });
        }
        if (searchReceipt) {
          const event = searchReceipt;
          const activeIntent = state.inFlightSearchIntent;
          if (!activeIntent || event.request_id !== activeIntent.requestId) {
            return;
          }
          state.inFlightSearchIntent = null;
          state.searchInFlight = false;
          state.inFlightSearchRequestId = 0;
          const responseMatchesIntent =
            normalizeKnowledgeKind(event.knowledge_kind) === activeIntent.kind &&
            String(event.query || "").trim() === activeIntent.query &&
            knowledgeSearchIntentIsCurrent(state, activeIntent);
          if (!responseMatchesIntent) {
            dispatchLatestKnowledgeSearchIntent(event.id, state);
            return;
          }
          state.queuedSearchIntent = null;
          state.queuedSearchQuery = "";

          state.entries = (event.entries || []).slice();
          const selectionIsCurrent =
            activeIntent.selectionGeneration === state.selectionGeneration;
          if (selectionIsCurrent && state.selectionGeneration === 0) {
            state.selectedNumber = event.selected_number ?? null;
          }
          state.emptyMessage = event.empty_message || "";
          state.refreshEnabled = Boolean(event.refresh_enabled);
          state.error = "";
          state.searching = false;
          const directive = event.semantic_retry;
          const waiting = isKnowledgeSemanticRetryDirective(directive);
          state.semanticGap = waiting ? "waiting" : event.semantic_unavailable === true ? "unavailable" : "";
          if (waiting) {
            state.semanticRetryTyped = true;
            scheduleKnowledgeSemanticRetry(
              event.id,
              activeIntent.kind,
              state,
            );
          } else {
            invalidateKnowledgeSemanticRetry(state);
          }
          if (selectionIsCurrent && state.selectionGeneration === 0) {
            state.detail = null;
          }
        }
        if (detailReceipt) {
          // A new title or a closed Issue changes its row as well.
          if (edit || settled) renderKnowledgeBridge(windowId);
          renderKnowledgeSelection(windowId, state, previousNumber);
          return;
        }
        renderKnowledgeBridge(windowId);
      });
      finishedWork.store.subscribeFrame(work => work, () => {
        for (const [windowId, state] of knowledgeBridgeStateMap) {
          if (state.viewMode === "results" || state.issueListFilter === "finished") issueWindowViewModel.update(() => ({ windowId }));
        }
      });
      issueWindowViewModel.subscribe(model => model, ({ windowId, detailOnly, focusPreview }) => {
        const state = knowledgeBridgeStateMap.get(windowId);
        if (!windowMap.get(windowId) || !state?.drawing) return;
        if ((state.error || "") !== (state.reportedLoadDiagnostic || "")) {
          state.reportedLoadDiagnostic = state.error || "";
          if (state.error) {
            send({ kind: "report_knowledge_error", id: windowId, stage: "load", message: state.error });
          }
        }
        try {
          if (detailOnly) {
            drawIssueWindow(state, { ...issueWindowDetail(windowId, state),
              focusDetail: (state.drawing.view.focusDetail || 0) + (focusPreview ? 1 : 0) });
          } else renderIssueKnowledgeBridge(windowId, state);
          if (state.renderError) {
            state.renderError = "";
            resolveSurfaceError(`issue-window:${windowId}:render`);
          }
        } catch (error) {
          const message = String(error?.message || error);
          const notice = issueRenderFailed(windowId, message);
          drawIssueWindow(state, detailOnly ? { detail: { notice }, detailHidden: false } : { notice, listHidden: false });
          throw error;
        }
      });

      // Whether the issue is closed or its change is in, as far as the lists know.
      const isFinished = number => [...knowledgeBridgeStateMap.values()].some(state => state.kind === "issue"
        && (state.baseEntries || state.entries || []).some(entry => entry.number === number && issueQueueColumn(entry) === "done"));

      // What the list says of each of these tasks, for the theme that holds them.
      function taskStates(numbers) {
        const [windowId, state] = [...knowledgeBridgeStateMap].find(([, candidate]) => candidate.kind === "issue") ?? [];
        if (!state) return {};
        const windows = issueProjectWindows(windowId), wanted = new Set(numbers);
        return Object.fromEntries(filteredIssueEntries({ entries: state.baseEntries || state.entries, query: "" })
          .filter(entry => wanted.has(entry.number)).map(entry => [entry.number, taskState(issueTask(entry, windows))]));
      }

      // What "Start by hand" can offer: the tasks that wait, in their order.
      function waitingTasks() {
        const [windowId, state] = [...knowledgeBridgeStateMap].find(([, candidate]) => candidate.kind === "issue") ?? [];
        if (!state) return [];
        const windows = issueProjectWindows(windowId);
        return startableTasks(filteredIssueEntries({ entries: state.baseEntries || state.entries, query: "" })
          .filter(entry => issueEntryStateKey(entry) === "open").map(entry => issueTask(entry, windows)));
      }
      // How many tasks run now, and how many may.
      function taskRoom() {
        const { counts, statusObserved } = schedulerModel.read();
        return statusObserved && counts.maxActive ? { active: counts.active, max: counts.maxActive } : null;
      }

      return {
        taskNotesChanged: issueTalk.changed,
        isFinished,
        taskStates,
        waitingTasks,
        taskRoom,
        schedulerModel,
        knowledgeBridgeStateMap,
        issueContextForNumber,
        ensureKnowledgeBridgeState,
        clearKnowledgeBridgeState,
        requestKnowledgeBridge,
        resyncKnowledge,
        scheduleKnowledgeRelatedWorkRefresh,
        resumeKnowledgeEventRefresh,
        scheduleKnowledgeSearch,
        requestKnowledgeDetail,
        showTaskList,
        knowledgeDetailRequestMatches,
        renderKnowledgeBridge,
        renderAllKnowledgeBridgeWindows,
        mountKnowledgeWindow,
        applyKnowledgeReceiveEvent,
        applyKnowledgeCacheRevision,
        applySchedulerStatus,
        applyRepositoryLabels,
        applySchedulerInbox,
        applyPmDecisions,
        applyPmReviewAttention,
        applySchedulerQueueResult,
        scheduleSchedulerProjectionRefresh,
        handleKnowledgeTransportChange,
        refreshVisibleKnowledgeWindows,
        showTasksView,
      };
}
