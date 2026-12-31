import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { agentAvatar, knownToolName } from "./agent-avatar.js";
import { waitInWords } from "./time-format.js";
import { locale, said, say } from "./say.js";

const configuredPm = member => member?.traits?.dedicated_pm === true;
const holdsPmRole = member => !!member && (member.is_pm || configuredPm(member) || member.assignment?.role === "pm");
const rosterReady = roster => roster.revision !== null && roster.revision !== undefined;
const finite = value => typeof value === "number" && Number.isFinite(value);
const number = value => finite(value) ? new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 }).format(value) : "—";
const activityPresentation = state => JSON.stringify([state.count, state.snapshot?.host_id, state.snapshot?.project_key, (state.agents || []).map(agent =>
  [agent.window_id, agent.session_id, agent.runtime_incarnation, agent.issue_number, agent.is_pm, agent.review_dispatch, agent.agent_name])
  .sort((left, right) => String(left[0]).localeCompare(String(right[0])))]);
// Times read by the reader's own clock.
function date(value) {
  const time = value ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) return "—";
  const at = new Date(time), pad = part => String(part).padStart(2, "0");
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}`;
}

export function createAgentsSurface({ document, storage, rosterModel, activityModel, windowCatalogModel,
  scheduleModel, switchModel, onSwitch = () => {}, onOpenSavedWork = () => {}, onContinueSavedWork = () => {}, isContinuePending = () => false, onReassign = () => {}, onRefreshSchedule = () => {},
  onOpenWork = () => {}, onOpenIssue }) {
  const element = createDetachedIslandContainer(document);
  const selectionKey = "gwt:ui:agents-selected-member";
  const savedSelection = storage?.get(selectionKey);
  let selectedId = typeof savedSelection === "string" && savedSelection ? savedSelection : null, tab = "team", disposed = false;
  let renderedRoster, renderedActivity, renderedCatalog, renderedSchedule, renderedSwitch;
  let renderedPlans = null;
  const historyPlansStore = createUiStateStore({ members: [], pmMemberIds: [], rosterRevision: null, schedule: {} });
  let island = null;
  // The next drawing moves the keyboard focus here, once.
  let focusRequest = null;
  let submittedSnapshot = null, scheduleNotice = "", pendingSource = null;
  const emptySwitch = { intents: [], pending: null, error: null, disconnected: false };
  const switchState = () => switchModel?.read() || emptySwitch;
  const scheduleState = () => scheduleModel?.read() || { snapshot: null, error: null, pending: false };
  function liveWork(member) {
    if (!member?.assignment?.session_id) return null;
    // The project-scoped child census proves membership independently of
    // catalog hydration and whichever project tab is currently selected.
    return (activityModel.read().agents || []).find(assignment => !assignment.is_pm
      && assignment.session_id === member.assignment.session_id) || null;
  }
  // A reserved review already has a member row and occupies only one slot.
  const liveReviews = () => (activityModel.read().agents || []).filter(assignment => !assignment.is_pm && assignment.review_dispatch
    && !rosterModel.read().members.some(member => member.assignment?.session_id && member.assignment.session_id === assignment.session_id));
  function exactTarget(target, agents) {
    const { count, snapshot } = activityModel.read();
    return !disposed && finite(count) && target && target.hostId === snapshot?.host_id && target.projectKey === snapshot?.project_key
      && agents.find(agent => agent.window_id === target.window_id && agent.session_id === target.session_id
        && agent.runtime_incarnation === target.runtime_incarnation);
  }
  const exactReview = target => exactTarget(target, liveReviews());
  function reviewKey(review) {
    const { snapshot } = activityModel.read();
    return JSON.stringify([snapshot?.host_id, snapshot?.project_key, review.window_id, review.session_id, review.runtime_incarnation]);
  }
  function selectReview(target) {
    const review = exactReview(target);
    if (!review) return false;
    tab = "team";
    focusRequest = { reviewKey: reviewKey(review) };
    sync();
    return true;
  }
  function openReview(target) {
    const current = exactReview(target);
    if (current) onOpenWork(current);
  }
  function workTitle(assignment) {
    const app = windowCatalogModel.read().catalog.appState, activity = activityModel.read();
    const data = (app.tabs || []).filter(tab => !activity.snapshot?.project_key
      || tab.project_key === activity.snapshot.project_key).flatMap(tab => tab.workspace?.windows || [])
      .find(data => data.id === assignment.window_id && data.session_id === assignment.session_id);
    return assignment.current_task || data?.dynamic_title || data?.title || (assignment.issue_number ? say`Issue #${assignment.issue_number}` : "—");
  }
  function recordedConfig(item) {
    return say`Recorded name: ${item?.name || "—"} · Tool: ${knownToolName(item?.provider) || item?.provider || "—"} · Recorded model: ${item?.model || "—"}`;
  }
  const recordedRole = item => say`Role: ${{ pm: say`Project Manager`, review: say`Review`, implementation: say`Implementation` }[item?.role] || "—"}`;
  function workTarget(current) {
    if (!current) return null;
    const { snapshot } = activityModel.read();
    return { window_id: current.window_id, session_id: current.session_id, runtime_incarnation: current.runtime_incarnation,
      hostId: snapshot?.host_id, projectKey: snapshot?.project_key };
  }
  function openCurrent(memberId, expected) {
    const member = rosterModel.read().members.find(member => member.member_id === memberId);
    const current = liveWork(member);
    if (current && exactTarget(expected, [current])) onOpenWork(current);
  }
  function setSelectedMember(memberId) {
    if (memberId === selectedId) return;
    selectedId = memberId;
    if (memberId) storage?.set(selectionKey, memberId);
    else storage?.delete(selectionKey);
  }
  function selectMember(memberId) {
    if (disposed || !rosterModel.read().members.some(member => member.member_id === memberId)) return false;
    setSelectedMember(memberId); tab = "team"; focusRequest = { memberId }; sync();
    return true;
  }
  function switchControls(member, current) {
    const switching = switchState(), intent = switching.intents.find(intent => intent.member_id === member.member_id);
    const request = switching.pending?.kind === "request" && switching.pending.member_id === member.member_id ? switching.pending : null;
    const returning = !request && intent?.disposition === "save_and_return";
    const notice = switching.notice?.member_id === member.member_id ? switching.notice.message : null;
    let progress = "";
    if (intent || request || switching.error || notice) {
      const source = request ? pendingSource?.operation_id === request.operation_id ? pendingSource.issue_number : current?.issue_number : intent?.source_issue_number;
      const target = request?.target_issue_number ?? intent?.target_issue_number;
      const sourceLabel = source ? `#${source}` : say`Current issue`;
      const subject = returning ? sourceLabel : `${sourceLabel} → ${target ? `#${target}` : say`Next issue`}`;
      const stage = { requested: say`Waiting to save current work`, checkpointing: say`Saving current work…`, checkpoint_verified: say`Current work saved`, stopping_current: say`Stopping current work…`, launching_next: say`Launching next issue…`, returned: say`Slot returned. Waiting to resume…`, resuming: say`Resuming saved work…`, completed: returning ? say`Saved work resumed` : say`Switch completed`, cancelled: say`Switch cancelled`, failed: say`Switch failed`, unknown: say`Unknown. Refresh to check the switch.` }[intent?.stage] || say`Awaiting switch receipt…`;
      progress = !request && !switching.error && notice && (!intent || ["completed", "cancelled", "failed"].includes(intent.stage)) ? notice : `${subject} · ${switching.disconnected ? say`Unknown. Reconnect and refresh to check the switch.` : said(switching.error) || (request ? say`Awaiting switch receipt…` : stage)}${!switching.disconnected && !request && intent?.reason ? ` · ${said(intent.reason)}` : ""}`;
    }
    const cancellable = intent && !returning && !switching.disconnected && ["requested", "checkpointing", "checkpoint_verified"].includes(intent.stage);
    const savedWorkId = intent?.can_resume_saved === true && typeof intent.saved_work_id === "string" && intent.saved_work_id.trim() ? intent.saved_work_id : null;
    const target = workTarget(current);
    return {
      progress, cancellable, savedWorkId, operationId: intent?.operation_id,
      failed: intent?.stage === "failed", pending: !!switching.pending, disconnected: switching.disconnected,
      continuing: !!savedWorkId && isContinuePending(savedWorkId),
      disabledReason: switching.disconnected ? say`Reconnect before switching issues.`
        : switching.error || intent?.stage === "unknown" ? say`Refresh plans to check the switch before trying again.`
        : switching.pending ? say`Wait for the current switch request to finish.`
        : intent && !["completed", "cancelled", "failed"].includes(intent.stage) ? say`A switch is already in progress.` : undefined,
      onCancel() {
        const latest = switchState(), active = latest.intents.find(value => value.operation_id === intent.operation_id);
        if (!latest.pending && !latest.disconnected && active && ["requested", "checkpointing", "checkpoint_verified"].includes(active.stage)) { onSwitch({ kind: "cancel", operation_id: intent.operation_id }); sync(); }
      },
      onRecover() {
        const source = liveWork(rosterModel.read().members.find(value => value.member_id === member.member_id));
        if (source && source.issue_number === intent.source_issue_number && (!intent.source_session_id || source.session_id === intent.source_session_id)) openCurrent(member.member_id, target);
        else onOpenSavedWork(intent);
      },
      onContinue() {
        const latest = switchState(), active = latest.intents.find(value => value.operation_id === intent.operation_id);
        if (!latest.disconnected && active?.can_resume_saved === true && active.saved_work_id === savedWorkId && !isContinuePending(savedWorkId)) { onContinueSavedWork(savedWorkId); sync(); }
      },
    };
  }
  // Issue #8526: decide who takes a queued issue that nobody was assigned.
  function onAssign(issueNumber, memberId, displayed) {
    const { snapshot, pending, error } = scheduleState(), roster = rosterModel.read();
    if (pending || submittedSnapshot || error || !snapshot || roster.revision !== snapshot.roster_revision) return;
    const target = roster.members.find(member => member.member_id === memberId && !holdsPmRole(member));
    // The choice was made on the plans the person saw, not on newer ones.
    if (displayed !== snapshot || !target || !snapshot.unassigned?.some(wait => wait.issue_number === issueNumber)) {
      scheduleNotice = say`Plans changed. Refresh plans before reassigning.`; sync(); return;
    }
    submittedSnapshot = snapshot;
    onReassign({ kind: "assign", issue_number: issueNumber, member_id: target.member_id,
      expected_roster_revision: snapshot.roster_revision, expected_queue_revision: snapshot.queue_revision, expected_schedule_revision: snapshot.schedule_revision });
    sync();
  }
  function memberPlans(member, current) {
    const state = scheduleState(), snapshot = state.snapshot;
    const pending = state.pending || submittedSnapshot === snapshot && snapshot !== null;
    const inputs = [member.member_id, rosterModel.read().revision, rosterModel.read().error, snapshot, state.error, pending, scheduleNotice, JSON.stringify(workTarget(current)), current?.issue_number];
    // Reset local choices only when the plan or its source changes, never on switch progress.
    if (!renderedPlans?.inputs.every((value, index) => value === inputs[index])) {
      renderedPlans = { inputs, key: (renderedPlans?.key ?? 0) + 1 };
    }
    const plan = snapshot?.members.find(plan => plan.agent_member_id === member.member_id);
    const stale = snapshot && snapshot.roster_revision !== rosterModel.read().revision;
    const blockedReason = state.error ? say`Refresh plans before reassigning.`
      : pending ? say`Updating plans. Wait before reassigning.`
      : stale ? say`Plans changed. Refresh plans before reassigning.` : undefined;
    return {
      resetKey: renderedPlans.key, plan, blockedReason, switching: switchControls(member, current),
      status: said(state.error) || scheduleNotice || (pending ? say`Updating plans…` : stale ? say`Plans changed. Refresh plans before reassigning.` : ""),
      targets: rosterModel.read().members.filter(target => !holdsPmRole(target) && target.member_id !== member.member_id),
      switchFrom: switchModel && Number.isSafeInteger(current?.issue_number) && current.issue_number > 0 && !blockedReason && !rosterModel.read().error
        ? current.issue_number : null,
      onRefresh() { submittedSnapshot = null; scheduleNotice = ""; onRefreshSchedule(); sync(); },
      onReassign(issue, targetId) {
        const latest = scheduleState(), roster = rosterModel.read();
        if (latest.pending || submittedSnapshot || latest.error) return;
        const source = roster.members.find(target => target.member_id === member.member_id);
        const target = roster.members.find(target => target.member_id === targetId && !holdsPmRole(target) && target.member_id !== member.member_id);
        if (latest.snapshot !== snapshot || roster.revision !== snapshot.roster_revision || !source || !target) {
          scheduleNotice = say`Plans changed. Refresh plans before reassigning.`; sync(); return;
        }
        submittedSnapshot = snapshot;
        onReassign({ kind: "reassign", issue_number: issue.issue_number, source_member_id: member.member_id, target_member_id: target.member_id,
          expected_roster_revision: snapshot.roster_revision, expected_queue_revision: snapshot.queue_revision, expected_schedule_revision: snapshot.schedule_revision });
        sync();
      },
      onSwitch(issue) {
        const latest = scheduleState(), roster = rosterModel.read(), switching = switchState();
        const source = roster.members.find(value => value.member_id === member.member_id && !value.is_pm), live = liveWork(source);
        if (switching.pending || switching.disconnected || switching.error || switching.intents.some(value => value.member_id === member.member_id && !["completed", "cancelled", "failed"].includes(value.stage))) return;
        if (latest.pending || submittedSnapshot || latest.error || roster.error || latest.snapshot !== snapshot || roster.revision !== snapshot.roster_revision ||
            !live || live.window_id !== current.window_id || live.session_id !== current.session_id || live.runtime_incarnation !== current.runtime_incarnation || live.issue_number !== current.issue_number) {
          scheduleNotice = say`Plans or current work changed. Refresh plans before switching.`; sync(); return;
        }
        const operationId = globalThis.crypto.randomUUID(); pendingSource = { operation_id: operationId, issue_number: current.issue_number };
        onSwitch({ kind: "request", operation_id: operationId, member_id: member.member_id,
          expected_roster_revision: snapshot.roster_revision, target_issue_number: issue.issue_number }); sync();
      },
    };
  }
  // gwt keeps slots of its own for the work of agents. One that never worked in
  // this project is nobody to read about (work-slots FR-027).
  function everWorked(member, planned) {
    return holdsPmRole(member) || !!liveWork(member) || !!member.assignment?.session_id || !!member.history?.length
      || !!member.active_assignments?.length || member.issue_count > 0 || !!member.last_issue_number || planned.has(member.member_id);
  }
  function memberRow(member) {
    const current = liveWork(member), target = workTarget(current);
    const unavailable = member.assignment?.session_id && activityModel.read().count === null;
    const reason = current && windowCatalogModel.read().catalog.waitingDetails?.[current.window_id];
    const purpose = reason ? waitInWords(reason) || say`Waiting for input · ${said(reason)}` : holdsPmRole(member) ? `${configuredPm(member) ? say`Project Manager` : say`Project Manager assignment retained`}${member.pm_project_key && member.pm_project_key !== rosterModel.read().project_key ? ` · ${member.pm_project_key}` : ""}` : current ? workTitle(current) : unavailable ? say`Activity unavailable` : say`No task now`;
    return {
      // A new run of the member's work is another row: a control that was
      // about to be pressed never opens the work that followed.
      key: JSON.stringify([member.member_id, target]),
      memberId: member.member_id, name: member.name, avatar: agentAvatar(member),
      purpose,
      state: current ? current.issue_number ? say`Working on #${current.issue_number}` : say`Working`
        : holdsPmRole(member) ? "" : unavailable ? say`Activity unavailable` : say`Not working`,
      onWork: current ? () => openCurrent(member.member_id, target) : null,
      summaries: (member.active_assignments || []).filter(summary => summary.project_key === rosterModel.read().project_key),
      currentSession: current?.session_id,
      onOpen(summary) {
        const roster = rosterModel.read();
        const latest = roster.members.find(item => item.member_id === member.member_id);
        if (!latest?.active_assignments?.some(item => item.project_key === summary.project_key && item.session_id === summary.session_id)) return;
        if (liveWork(latest)?.session_id === summary.session_id) openCurrent(member.member_id, target);
        else selectMember(member.member_id);
      },
    };
  }
  function onTab(next) { if (!disposed) { tab = next; sync(); } }
  function sync() {
    if (disposed) return;
    const roster = rosterModel.read(), activity = activityModel.read(), catalog = windowCatalogModel.read().catalog;
    const schedule = scheduleState();
    if (submittedSnapshot && (schedule.error || schedule.snapshot !== submittedSnapshot)) submittedSnapshot = null;
    const planned = new Set((schedule.snapshot?.members || []).filter(plan => plan.issues?.length).map(plan => plan.agent_member_id));
    const everyone = roster.members || [];
    const members = everyone.filter(member => everWorked(member, planned));
    if (rosterReady(roster) && !members.some(member => member.member_id === selectedId)) {
      setSelectedMember(members[0]?.member_id || null);
    }
    const selected = members.find(member => member.member_id === selectedId);
    const current = liveWork(selected), target = workTarget(current);
    const activityUnavailable = !!selected?.assignment?.session_id && activity.count === null;
    const focus = focusRequest;
    focusRequest = null;
    const view = {
      tab, error: said(roster.error) || "", focus, catalogVersion: catalog.version,
      pm: members.filter(configuredPm).map(memberRow),
      workers: members.filter(member => !configuredPm(member)).map(memberRow),
      selectedId,
      selected: selected ? {
        plans: memberPlans(selected, current), activityUnavailable, member: selected, number, date, recordedConfig, recordedRole,
        current, currentKey: JSON.stringify([selected.member_id, target]), title: current && workTitle(current),
        onOpen: () => openCurrent(selected.member_id, target),
      } : null,
      reviews: liveReviews().map(review => ({
        key: reviewKey(review),
        target: { ...review, hostId: activity.snapshot?.host_id, projectKey: activity.snapshot?.project_key },
        glyph: agentAvatar({ name: review.agent_name || say`Reviewer` }).glyph,
        implementers: members.filter(member => review.issue_number && member.history?.some(item =>
          item.role === "implementation" && !item.other_repository && item.issue_number === review.issue_number)).map(member => member.name),
      })),
      reviewsDisabled: !finite(activity.count),
      past: { contributors: roster.past_contributors || [], complete: roster.past_complete,
        projectName: roster.project_name, repository: roster.repository, date, number },
      plansStore: historyPlansStore, onTab, onSelect: selectMember, onAssign, onOpenIssue, onOpenReview: openReview,
    };
    if (island) island.update(view);
    else island = mountIsland("agent-history", element, view);
    const assignBlockedReason = schedule.pending || submittedSnapshot ? say`Updating plans. Wait before assigning.` : undefined;
    historyPlansStore.update(state => state.members === everyone && state.schedule === schedule && state.rosterRevision === roster.revision
      && state.assignBlockedReason === assignBlockedReason && state.projectName === roster.project_name && state.repository === roster.repository ? state
      : { members: everyone, pmMemberIds: everyone.filter(holdsPmRole).map(member => member.member_id), rosterRevision: roster.revision, schedule, assignBlockedReason,
        projectName: roster.project_name, repository: roster.repository });
    renderedRoster = roster; renderedActivity = activityPresentation(activity); renderedCatalog = catalog; renderedSchedule = schedule; renderedSwitch = switchState();
  }
  sync();
  const unsubscribers = [rosterModel.subscribeFrame(state => state, value => { if (value !== renderedRoster) sync(); }), activityModel.subscribeFrame(activityPresentation, value => { if (value !== renderedActivity) sync(); }), windowCatalogModel.subscribeFrame(state => state.catalog, value => { if (value !== renderedCatalog) sync(); })];
  if (scheduleModel) unsubscribers.push(scheduleModel.subscribeFrame(state => state, value => { if (value !== renderedSchedule) { scheduleNotice = ""; sync(); } }));
  if (switchModel) unsubscribers.push(switchModel.subscribeFrame(state => state, value => { if (value !== renderedSwitch) sync(); }));
  return {
    element, sync, selectMember, selectReview,
    dispose() {
      if (disposed) return;
      disposed = true;
      island.unmount();
      for (const unsubscribe of unsubscribers) unsubscribe();
    },
  };
}
