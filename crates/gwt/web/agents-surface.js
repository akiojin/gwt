import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { pmFace, pmText } from "./pm-look.js";
import { createProjectOperationId } from "./project-execution-policy-model.js";

const finite = value => typeof value === "number" && Number.isFinite(value);
const OVER = ["completed", "cancelled", "failed"];
const CANCELLABLE = ["requested", "checkpointing", "checkpoint_verified"];
const activityPresentation = state => JSON.stringify([state.count, state.snapshot?.host_id, state.snapshot?.project_key, (state.agents || []).map(agent =>
  [agent.window_id, agent.session_id, agent.runtime_incarnation, agent.issue_number, agent.is_pm, agent.review_dispatch])
  .sort((left, right) => String(left[0]).localeCompare(String(right[0])))]);

const recorded = (item, more = {}) => ({
  key: item.session_id, role: item.role, title: item.title,
  issues: item.issue_number ? [{ number: item.issue_number, otherRepository: item.other_repository === true }] : [],
  provider: item.provider, model: item.model, reasoning: item.reasoning, environment: item.environment,
  recordedName: item.name || "", result: item.result, startedAt: item.started_at, endedAt: item.ended_at, ...more,
});

// One row for each session that worked here, newest first: those that run now,
// those that are recorded, and those that only left messages behind.
function historyRows(roster, live = [], liveKnown = false) {
  const rows = new Map();
  const running = new Map(live.map(agent => [agent.session_id, agent]));
  const add = (item, memberId = null) => {
    const agent = running.get(item.session_id);
    rows.set(item.session_id, recorded(item, { memberId, known: liveKnown, live: agent || null }));
  };
  for (const member of roster.members || []) for (const item of member.history || []) add(item, member.member_id);
  for (const item of roster.earlier_history || []) if (!rows.has(item.session_id)) add(item);
  for (const agent of live) {
    if (rows.has(agent.session_id)) continue;
    rows.set(agent.session_id, recorded({ session_id: agent.session_id, issue_number: agent.issue_number, title: agent.current_task,
      role: agent.is_pm ? "pm" : agent.review_dispatch ? "review" : "implementation" }, { memberId: null, known: true, live: agent }));
  }
  for (const item of roster.past_contributors || []) {
    // One on record is listed above, or counted among the older ones.
    if (item.recorded || rows.has(item.session_id)) continue;
    rows.set(item.session_id, { key: item.session_id, role: item.kind, title: "", many: true, known: liveKnown, live: null, memberId: null,
      issues: [...(item.issue_numbers || []).map(number => ({ number, otherRepository: false })),
        ...(item.other_repository_issue_numbers || []).map(number => ({ number, otherRepository: true }))],
      recordedName: item.name || "", posts: item.post_count, startedAt: item.first_posted_at, endedAt: item.last_posted_at });
  }
  const at = row => (row.live ? Infinity : Date.parse(row.startedAt || row.endedAt) || 0);
  return [...rows.values()].sort((left, right) => (at(left) === at(right)
    ? (Date.parse(right.startedAt) || 0) - (Date.parse(left.startedAt) || 0) : at(right) > at(left) ? 1 : -1));
}

const STAGES = { requested: "Waiting to save current work", checkpointing: "Saving current work…", checkpoint_verified: "Current work saved",
  stopping_current: "Stopping current work…", launching_next: "Launching next issue…", returned: "Slot returned. Waiting to resume…",
  resuming: "Resuming saved work…", failed: "Switch failed", unknown: "Unknown. Refresh to check the switch." };

export function createAgentsSurface({ document, rosterModel, activityModel, windowCatalogModel, scheduleModel, switchModel, sideModel,
  onSwitch = () => {}, onOpenSavedWork = () => {}, onContinueSavedWork = () => {}, isContinuePending = () => false,
  onOpenWork = () => {}, onOpenIssue }) {
  const element = createDetachedIslandContainer(document);
  let disposed = false, island = null, notice = "", pendingSource = null;
  let renderedRoster, renderedActivity, renderedCatalog, renderedSchedule, renderedSwitch;
  const pmLook = () => sideModel?.read().pmLook ?? null;
  const switchState = () => switchModel?.read() || { intents: [], pending: null, error: null, disconnected: false };
  const scheduleState = () => scheduleModel?.read() || { snapshot: null, error: null, pending: false };
  const liveAgents = () => activityModel.read().agents || [];
  const sameRun = (left, right) => left.window_id === right.window_id && left.session_id === right.session_id
    && left.runtime_incarnation === right.runtime_incarnation;
  const scopeOf = ({ snapshot }) => JSON.stringify([snapshot?.host_id, snapshot?.project_key]);
  // What was pressed on the row of one run never reaches the run after it, nor
  // another project.
  function stillRuns(agent, scope) {
    const activity = activityModel.read();
    return !disposed && finite(activity.count) && scopeOf(activity) === scope && liveAgents().find(current => sameRun(current, agent));
  }
  function open(agent, scope) {
    const current = stillRuns(agent, scope);
    if (current) onOpenWork(current);
  }
  function nextTasks(memberId, agent, scope) {
    const { snapshot, error, pending } = scheduleState(), roster = rosterModel.read(), switching = switchState();
    const issues = snapshot?.members?.find(plan => plan.agent_member_id === memberId)?.issues || [];
    if (!issues.length) return null;
    const busy = switching.intents.some(intent => intent.member_id === memberId && !OVER.includes(intent.stage));
    const blocked = error || roster.error || snapshot.roster_revision !== roster.revision ? "The plan changed. Open this screen again to read it."
      : pending ? "The plan is being read."
      : switching.disconnected ? "Available when gwt is connected again."
      : switching.error ? "The last switch could not be checked. Open this screen again."
      : switching.pending || busy ? "A switch is already in progress." : "";
    return { issues, blocked, onSwitch: switchModel && agent.issue_number > 0 ? issue => {
      const latest = scheduleState(), now = switchState(), current = stillRuns(agent, scope);
      if (now.pending || now.disconnected || now.error) return;
      if (latest.snapshot !== snapshot || latest.error || latest.pending || rosterModel.read().revision !== snapshot.roster_revision
          || !current || current.issue_number !== agent.issue_number) {
        notice = "The plan or the current work changed. Look at it again before you switch.";
        sync();
        return;
      }
      const operationId = createProjectOperationId();
      pendingSource = { operationId, issue: agent.issue_number };
      onSwitch({ kind: "request", operation_id: operationId, member_id: memberId,
        expected_roster_revision: snapshot.roster_revision, target_issue_number: issue.issue_number });
      sync();
    } : null };
  }
  function switches() {
    const state = switchState(), request = state.pending?.kind === "request" ? state.pending : null;
    const found = operationId => switchState().intents.find(intent => intent.operation_id === operationId);
    const line = (from, to, text) => `${from ? `#${from}` : "Current issue"} → ${to ? `#${to}` : "Next issue"} · ${text}`;
    const shown = state.intents.filter(intent => !OVER.includes(intent.stage) || intent.stage === "failed" || intent.can_resume_saved === true).map(intent => {
      const returning = intent.disposition === "save_and_return", workId = String(intent.saved_work_id || "").trim();
      const text = state.disconnected ? "Unknown. Reconnect and refresh to check the switch." : state.error
        || `${STAGES[intent.stage] || (intent.stage === "completed" ? "Switch completed" : "Switch cancelled")}${intent.reason ? ` · ${intent.reason}` : ""}`;
      return {
        key: intent.operation_id, pending: !!state.pending, disconnected: state.disconnected,
        progress: returning ? `${intent.source_issue_number ? `#${intent.source_issue_number}` : "Current issue"} · ${text}`
          : line(intent.source_issue_number, intent.target_issue_number, text),
        onCancel: !returning && !state.disconnected && CANCELLABLE.includes(intent.stage) ? () => {
          const latest = switchState(), active = found(intent.operation_id);
          if (latest.pending || latest.disconnected || !CANCELLABLE.includes(active?.stage)) return;
          onSwitch({ kind: "cancel", operation_id: intent.operation_id });
          sync();
        } : null,
        onRecover: intent.stage === "failed" ? () => onOpenSavedWork(intent) : null,
        continuing: !!workId && isContinuePending(workId),
        onContinue: intent.can_resume_saved === true && workId ? () => {
          const active = found(intent.operation_id);
          if (switchState().disconnected || active?.can_resume_saved !== true || active.saved_work_id !== intent.saved_work_id || isContinuePending(workId)) return;
          onContinueSavedWork(workId);
          sync();
        } : null,
      };
    });
    if (request && !found(request.operation_id)) shown.unshift({ key: request.operation_id, pending: true,
      progress: line(pendingSource?.operationId === request.operation_id && pendingSource.issue, request.target_issue_number,
        state.disconnected ? "Unknown. Reconnect and refresh to check the switch." : "Waiting for an answer…") });
    return shown;
  }
  function sync() {
    if (disposed) return;
    const roster = rosterModel.read(), activity = activityModel.read(), { catalog } = windowCatalogModel.read();
    const scope = scopeOf(activity);
    const rows = historyRows(roster, liveAgents(), finite(activity.count)).map(({ live, memberId, ...row }) => {
      if (!live) return { ...row, live: false };
      return { ...row, live: true, waiting: catalog.runtimeStates?.[live.window_id] === "waiting", onOpen: () => open(live, scope),
        // A new run is another row, so that no button changes its target.
        key: `${row.key}:${live.runtime_incarnation}`,
        next: memberId && row.role !== "pm" ? nextTasks(memberId, live, scope) : null };
    });
    const view = { error: roster.error || "", notice, pm: { text: pmLook()?.name ? pmText(pmLook(), roster.project_name) : "Project Manager", face: pmFace(pmLook()) }, projectName: roster.project_name, repository: roster.repository,
      rows, older: roster.earlier_unlisted || 0, complete: roster.past_complete, switches: switches(), onOpenIssue };
    if (island) island.update(view);
    else island = mountIsland("agent-history", element, view);
    renderedRoster = roster; renderedActivity = activityPresentation(activity); renderedCatalog = catalog;
    renderedSchedule = scheduleState(); renderedSwitch = switchState();
  }
  sync();
  const unsubscribers = [
    rosterModel.subscribeFrame(state => state, value => { if (value !== renderedRoster) sync(); }),
    activityModel.subscribeFrame(activityPresentation, value => { if (value !== renderedActivity) sync(); }),
    windowCatalogModel.subscribeFrame(state => state.catalog, value => { if (value !== renderedCatalog) sync(); }),
    sideModel?.subscribeFrame(state => state.pmLook, sync),
    scheduleModel?.subscribeFrame(state => state, value => { if (value !== renderedSchedule) { notice = ""; sync(); } }),
    switchModel?.subscribeFrame(state => state, value => { if (value !== renderedSwitch) sync(); }),
  ].filter(Boolean);
  return {
    element, sync,
    dispose() {
      if (disposed) return;
      disposed = true;
      island.unmount();
      for (const unsubscribe of unsubscribers) unsubscribe();
    },
  };
}
