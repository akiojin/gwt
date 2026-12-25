import { createUiStateStore } from "./ui-state-store.js";
import { mountIsland } from "./react/islands.js";
import { agentAvatar } from "./agent-avatar.js";

const configuredPm = member => member?.traits?.dedicated_pm === true;
const holdsPmRole = member => !!member && (member.is_pm || configuredPm(member) || member.assignment?.role === "pm");
const rosterReady = roster => roster.revision !== null && roster.revision !== undefined;
const finite = value => typeof value === "number" && Number.isFinite(value);
const number = value => finite(value) ? new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 }).format(value) : "—";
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
  const element = document.createElement("section"); element.className = "agents-surface";
  element.setAttribute("aria-label", "Agent history");
  element.innerHTML = `<header class="roster-heading"><h2>Agent history</h2><div class="roster-tabs" role="tablist" aria-label="Agent history views"><button type="button" id="roster-tab-team" data-tab="team" role="tab" aria-controls="roster-team" aria-selected="true">Team</button><button type="button" id="roster-tab-past" data-tab="past" role="tab" aria-controls="roster-past" aria-selected="false" tabindex="-1">Past</button></div></header>
    <p class="roster-error" role="status" hidden></p><section class="roster-team" id="roster-team" role="tabpanel" aria-labelledby="roster-tab-team"><div class="roster-split"><div><div class="roster-list roster-fixed-pm" role="list" aria-label="Project Manager" hidden></div><div class="roster-list roster-workers" role="list" aria-label="Team members"></div><div class="roster-list roster-reviews" role="list" aria-label="Review windows" hidden></div></div><aside class="roster-detail" aria-label="Selected member"></aside></div><div class="react-island agent-history-plans-host"></div></section>
    <section class="roster-past" id="roster-past" role="tabpanel" aria-labelledby="roster-tab-past" hidden></section>`;
  const selectionKey = "gwt:ui:agents-selected-member";
  const savedSelection = storage?.get(selectionKey);
  let selectedId = typeof savedSelection === "string" && savedSelection ? savedSelection : null, tab = "team", disposed = false;
  let renderedRoster, renderedActivity, renderedCatalog, renderedSchedule, renderedSwitch;
  let renderedPlans = null;
  const historyPlansStore = createUiStateStore({ members: [], pmMemberIds: [], rosterRevision: null, schedule: {} });
  const historyPlans = mountIsland("agent-history-plans", element.querySelector(".agent-history-plans-host"), { store: historyPlansStore, onOpenIssue });
  const memberRows = new Map();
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
  const statsHost = document.createElement("div");
  statsHost.className = "roster-stats";
  const plansHost = document.createElement("section");
  plansHost.className = "roster-plans";
  const currentHost = document.createElement("section");
  currentHost.className = "roster-history roster-current-work";
  const activityHost = document.createElement("div");
  activityHost.className = "react-island";
  const assignmentHost = document.createElement("section");
  assignmentHost.className = "roster-history";
  const actionsHost = document.createElement("div");
  actionsHost.className = "roster-actions";
  const pastHost = element.querySelector(".roster-past");
  const reviewHost = element.querySelector(".roster-reviews");
  function exactTarget(target, agents) {
    const { count, snapshot } = activityModel.read();
    return !disposed && finite(count) && target && target.hostId === snapshot?.host_id && target.projectKey === snapshot?.project_key
      && agents.find(agent => agent.window_id === target.window_id && agent.session_id === target.session_id
        && agent.runtime_incarnation === target.runtime_incarnation);
  }
  const exactReview = target => exactTarget(target, liveReviews());
  function selectReview(target) {
    const review = exactReview(target);
    if (!review) return false;
    if (tab !== "team" || renderedActivity !== activityPresentation(activityModel.read())) { tab = "team"; sync(); }
    const row = [...element.querySelectorAll(".roster-review")].find(row => row.dataset.reviewSessionId === review.session_id
      && row.dataset.windowId === review.window_id && row.dataset.runtimeIncarnation === String(review.runtime_incarnation));
    row?.querySelector("button")?.focus(); row?.scrollIntoView?.({ block: "nearest" });
    return !!row;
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
    return assignment.current_task || data?.dynamic_title || data?.title || (assignment.issue_number ? `Issue #${assignment.issue_number}` : "—");
  }
  function recordedConfig(item) {
    return `Recorded name: ${item?.name || "—"} · Tool: ${item?.provider || "—"} · Recorded model: ${item?.model || "—"}`;
  }
  const recordedRole = item => `Role: ${{ pm: "Project Manager", review: "Review", implementation: "Implementation" }[item?.role] || "—"}`;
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
    setSelectedMember(memberId); tab = "team"; sync();
    [...element.querySelectorAll(".roster-row")].find(row => row.dataset.memberId === memberId)?.focus({ preventScroll: true });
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
      const sourceLabel = source ? `#${source}` : "Current issue";
      const subject = returning ? sourceLabel : `${sourceLabel} → ${target ? `#${target}` : "Next issue"}`;
      const stage = { requested: "Waiting to save current work", checkpointing: "Saving current work…", checkpoint_verified: "Current work saved", stopping_current: "Stopping current work…", launching_next: "Launching next issue…", returned: "Slot returned. Waiting to resume…", resuming: "Resuming saved work…", completed: returning ? "Saved work resumed" : "Switch completed", cancelled: "Switch cancelled", failed: "Switch failed", unknown: "Unknown. Refresh to check the switch." }[intent?.stage] || "Awaiting switch receipt…";
      progress = !request && !switching.error && notice && (!intent || ["completed", "cancelled", "failed"].includes(intent.stage)) ? notice : `${subject} · ${switching.disconnected ? "Unknown. Reconnect and refresh to check the switch." : switching.error || (request ? "Awaiting switch receipt…" : stage)}${!switching.disconnected && !request && intent?.reason ? ` · ${intent.reason}` : ""}`;
    }
    const cancellable = intent && !returning && !switching.disconnected && ["requested", "checkpointing", "checkpoint_verified"].includes(intent.stage);
    const savedWorkId = intent?.can_resume_saved === true && typeof intent.saved_work_id === "string" && intent.saved_work_id.trim() ? intent.saved_work_id : null;
    const target = workTarget(current);
    return {
      progress, cancellable, savedWorkId, operationId: intent?.operation_id,
      failed: intent?.stage === "failed", pending: !!switching.pending, disconnected: switching.disconnected,
      continuing: !!savedWorkId && isContinuePending(savedWorkId),
      disabledReason: switching.disconnected ? "Reconnect before switching issues."
        : switching.error || intent?.stage === "unknown" ? "Refresh plans to check the switch before trying again."
        : switching.pending ? "Wait for the current switch request to finish."
        : intent && !["completed", "cancelled", "failed"].includes(intent.stage) ? "A switch is already in progress." : undefined,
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
      scheduleNotice = "Plans changed. Refresh plans before reassigning."; sync(); return;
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
    const blockedReason = state.error ? "Refresh plans before reassigning."
      : pending ? "Updating plans. Wait before reassigning."
      : stale ? "Plans changed. Refresh plans before reassigning." : undefined;
    return {
      resetKey: renderedPlans.key, plan, blockedReason, switching: switchControls(member, current),
      status: state.error || scheduleNotice || (pending ? "Updating plans…" : stale ? "Plans changed. Refresh plans before reassigning." : ""),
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
          scheduleNotice = "Plans changed. Refresh plans before reassigning."; sync(); return;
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
          scheduleNotice = "Plans or current work changed. Refresh plans before switching."; sync(); return;
        }
        const operationId = globalThis.crypto.randomUUID(); pendingSource = { operation_id: operationId, issue_number: current.issue_number };
        onSwitch({ kind: "request", operation_id: operationId, member_id: member.member_id,
          expected_roster_revision: snapshot.roster_revision, target_issue_number: issue.issue_number }); sync();
      },
    };
  }
  function renderDetail(member, current, activityUnavailable) {
    const panel = element.querySelector(".roster-detail");
    // Retain mounted hosts so presentation updates preserve native focus.
    const retained = new Set([statsHost, plansHost, assignmentHost]);
    if (activityUnavailable) retained.add(activityHost);
    if (current) { retained.add(currentHost); retained.add(actionsHost); }
    for (const child of [...panel.childNodes]) if (!retained.has(child)) child.remove();
    if (!member) { panel.textContent = "Nobody has worked here yet."; return; }
    if (assignmentHost.parentElement !== panel) panel.append(assignmentHost);
    if (activityUnavailable && activityHost.parentElement !== panel) panel.insertBefore(activityHost, assignmentHost);
    if (plansHost.parentElement !== panel) panel.insertBefore(plansHost, activityUnavailable ? activityHost : assignmentHost);
    if (current && currentHost.parentElement !== panel) panel.insertBefore(currentHost, plansHost);
    if (statsHost.parentElement !== panel) panel.insertBefore(statsHost, current ? currentHost : plansHost);
    if (current && actionsHost.parentElement !== panel) panel.append(actionsHost);
  }
  function memberRow(member, rowContents) {
    const current = liveWork(member), target = workTarget(current), key = JSON.stringify(target);
    let cached = memberRows.get(member.member_id);
    if (!cached || cached.key !== key) {
      cached?.row.remove();
      const row = document.createElement("article"); row.className = "roster-row"; row.dataset.memberId = member.member_id; row.setAttribute("role", "listitem"); row.tabIndex = 0;
      row.addEventListener("click", event => { if (!event.target.closest("button")) selectMember(member.member_id); });
      row.addEventListener("keydown", event => { if (event.target === row && ["Enter", " "].includes(event.key)) { event.preventDefault(); selectMember(member.member_id); } });
      cached = { key, row }; memberRows.set(member.member_id, cached);
    }
    const { row } = cached, unavailable = member.assignment?.session_id && activityModel.read().count === null;
    row.setAttribute("aria-selected", String(member.member_id === selectedId));
    const reason = current && windowCatalogModel.read().catalog.waitingDetails?.[current.window_id];
    const purpose = reason ? `Waiting for input · ${reason}` : holdsPmRole(member) ? `${configuredPm(member) ? "Project Manager" : "Project Manager assignment retained"}${member.pm_project_key && member.pm_project_key !== rosterModel.read().project_key ? ` · ${member.pm_project_key}` : ""}` : current ? workTitle(current) : unavailable ? "Activity unavailable" : "Waiting for the next issue";
    const summaries = (member.active_assignments || []).filter(summary => summary.project_key === rosterModel.read().project_key);
    rowContents.push({
      host: row, memberId: member.member_id, name: member.name, avatar: agentAvatar(member),
      purpose,
      state: current ? `Working${current.issue_number ? ` on #${current.issue_number}` : ""}`
        : holdsPmRole(member) ? "" : unavailable ? "Activity unavailable" : "Waiting",
      onWork: current ? () => openCurrent(member.member_id, target) : null,
      summaries,
      currentSession: current?.session_id,
      onOpen(summary) {
        const roster = rosterModel.read();
        const latest = roster.members.find(item => item.member_id === member.member_id);
        if (!latest?.active_assignments?.some(item => item.project_key === summary.project_key && item.session_id === summary.session_id)) return;
        if (liveWork(latest)?.session_id === summary.session_id) openCurrent(member.member_id, target);
        else selectMember(member.member_id);
      },
    });
    return row;
  }
  function sync() {
    if (disposed) return;
    const roster = rosterModel.read(), activity = activityModel.read(), catalog = windowCatalogModel.read().catalog;
    const schedule = scheduleState();
    if (submittedSnapshot && (schedule.error || schedule.snapshot !== submittedSnapshot)) submittedSnapshot = null;
    const members = roster.members || [];
    if (rosterReady(roster) && !members.some(member => member.member_id === selectedId)) {
      setSelectedMember(members[0]?.member_id || null);
    }
    const selected = members.find(member => member.member_id === selectedId);
    const current = liveWork(selected), target = workTarget(current);
    const activityUnavailable = !!selected?.assignment?.session_id && activity.count === null;
    const detailKey = selected ? JSON.stringify([selected.member_id, target]) : null;
    const reviews = liveReviews();
    reviewHost.hidden = reviews.length === 0;
    const rowContents = [];
    const error = element.querySelector(".roster-error"); error.textContent = roster.error || ""; error.hidden = !roster.error;
    const fixed = element.querySelector(".roster-fixed-pm"), workers = element.querySelector(".roster-workers");
    const memberIds = new Set(members.map(member => member.member_id));
    for (const [id, { row }] of memberRows) if (!memberIds.has(id)) { row.remove(); memberRows.delete(id); }
    const focusedRow = document.activeElement?.closest(".roster-row");
    for (const list of [fixed, workers]) {
      const rows = members.filter(member => configuredPm(member) === (list === fixed));
      list.hidden = !rows.length;
      let anchor = null;
      for (const member of rows.toReversed()) {
        const row = memberRow(member, rowContents);
        if (row.parentElement !== list || (row !== focusedRow && row.nextElementSibling !== anchor)) list.insertBefore(row, anchor);
        anchor = row;
      }
    }
    // Commit before selectReview looks up the button.
    historyPlans.update({
      store: historyPlansStore, onAssign, onOpenIssue, rowContents, reviewHost, onOpenReview: openReview,
      assignment: selected && {
        plansHost, plans: memberPlans(selected, current),
        activityHost, activityUnavailable,
        host: assignmentHost, statsHost, number, member: selected, current, date, recordedConfig, recordedRole,
        currentHost, actionsHost, detailKey, title: current && workTitle(current), onOpen: () => openCurrent(selected.member_id, target),
      },
      past: { host: pastHost, contributors: roster.past_contributors || [], complete: roster.past_complete,
        projectName: roster.project_name, repository: roster.repository, date, number },
      disabled: !finite(activity.count),
      reviews: reviews.map(review => ({
        target: { ...review, hostId: activity.snapshot?.host_id, projectKey: activity.snapshot?.project_key },
        glyph: agentAvatar({ name: review.agent_name || "Reviewer" }).glyph,
        implementers: members.filter(member => review.issue_number && member.history?.some(item =>
          item.role === "implementation" && !item.other_repository && item.issue_number === review.issue_number)).map(member => member.name),
      })),
    });
    renderDetail(selected, current, activityUnavailable);
    const assignBlockedReason = schedule.pending || submittedSnapshot ? "Updating plans. Wait before assigning." : undefined;
    historyPlansStore.update(state => state.members === members && state.schedule === schedule && state.rosterRevision === roster.revision
      && state.assignBlockedReason === assignBlockedReason && state.projectName === roster.project_name && state.repository === roster.repository ? state
      : { members, pmMemberIds: members.filter(holdsPmRole).map(member => member.member_id), rosterRevision: roster.revision, schedule, assignBlockedReason,
        projectName: roster.project_name, repository: roster.repository });
    for (const button of element.querySelectorAll("[data-tab]")) { const active = button.dataset.tab === tab; button.setAttribute("aria-selected", String(active)); button.tabIndex = active ? 0 : -1; }
    element.querySelector(".roster-team").hidden = tab !== "team"; pastHost.hidden = tab !== "past";
    element.dataset.catalogVersion = String(catalog.version);
    renderedRoster = roster; renderedActivity = activityPresentation(activity); renderedCatalog = catalog; renderedSchedule = schedule; renderedSwitch = switchState();
  }
  for (const button of element.querySelectorAll("[data-tab]")) {
    button.addEventListener("click", () => { tab = button.dataset.tab; sync(); });
    button.addEventListener("keydown", event => { if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return; event.preventDefault(); tab = event.key === "Home" ? "team" : event.key === "End" ? "past" : tab === "team" ? "past" : "team"; sync(); element.querySelector(`[data-tab="${tab}"]`).focus(); });
  }
  sync();
  const unsubscribers = [rosterModel.subscribeFrame(state => state, value => { if (value !== renderedRoster) sync(); }), activityModel.subscribeFrame(activityPresentation, value => { if (value !== renderedActivity) sync(); }), windowCatalogModel.subscribeFrame(state => state.catalog, value => { if (value !== renderedCatalog) sync(); })];
  if (scheduleModel) unsubscribers.push(scheduleModel.subscribeFrame(state => state, value => { if (value !== renderedSchedule) { scheduleNotice = ""; sync(); } }));
  if (switchModel) unsubscribers.push(switchModel.subscribeFrame(state => state, value => { if (value !== renderedSwitch) sync(); }));
  return { element, sync, selectMember, selectReview, dispose() { if (disposed) return; historyPlans.unmount(); plansHost.remove(); statsHost.remove(); currentHost.remove(); activityHost.remove(); assignmentHost.remove(); actionsHost.remove(); for (const unsubscribe of unsubscribers) unsubscribe(); disposed = true; } };
}
