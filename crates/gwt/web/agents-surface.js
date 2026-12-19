import { shortIdentifier } from "./time-format.js";
import { renderMemberTuningControls } from "./settings-surface.js";
import { createFocusTrap } from "./focus-trap.js";
import { createUiStateStore } from "./ui-state-store.js";
import { mountIsland } from "./react/islands.js";
import { AVATAR_PRESETS, AVATAR_UPLOAD_TYPES, agentAvatar, prepareAvatarUpload } from "./agent-avatar.js";

const configuredPm = member => member?.traits?.dedicated_pm === true;
// Issue #8514: a disabled control says why, on hover and to assistive tech.
const IN_PROGRESS = "Another ledger change is in progress.";
function explainDisabled(button, title, reason) {
  button.disabled = Boolean(reason);
  button.title = reason ? `${title} — ${reason}` : title;
  if (reason) button.setAttribute("aria-description", reason); else button.removeAttribute("aria-description");
}
const holdsPmRole = member => !!member && (member.is_pm || configuredPm(member) || member.assignment?.role === "pm");
// Draw `member`'s avatar (Issues #7635 / #7636) into an existing node: an
// uploaded image as an <img>, otherwise its glyph.
function renderAgentAvatar(node, member) {
  const view = agentAvatar(member);
  const img = node.querySelector(":scope > img.agent-avatar-image");
  if (view.imageUrl) {
    if (!img) {
      const created = node.ownerDocument.createElement("img"); created.className = "agent-avatar-image"; created.alt = "";
      created.src = view.imageUrl; node.replaceChildren(created);
    } else if (img.getAttribute("src") !== view.imageUrl) img.src = view.imageUrl;
  } else if (img || node.textContent !== view.glyph) node.textContent = view.glyph;
  node.dataset.avatarKind = view.kind;
  if (view.presetId) node.dataset.avatarPreset = view.presetId;
  else delete node.dataset.avatarPreset;
  return node;
}
const rosterReady = roster => roster.revision !== null && roster.revision !== undefined;
const finite = value => typeof value === "number" && Number.isFinite(value);
const number = value => finite(value) ? new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 }).format(value) : "—";
const hours = value => finite(value) ? `${Math.round(value / 3600 * 10) / 10}h` : "—";
// Issue #8513: a statistic that was never measured is not a zero.
const measured = (value, format) => finite(value) ? format(value) : "Not measured";
const activityPresentation = state => JSON.stringify([state.count, state.snapshot?.host_id, state.snapshot?.project_key, (state.agents || []).map(agent =>
  [agent.window_id, agent.session_id, agent.runtime_incarnation, agent.issue_number, agent.is_pm, agent.review_dispatch, agent.agent_name])
  .sort((left, right) => String(left[0]).localeCompare(String(right[0])))]);
// Issue #7647: an agent's fixed traits. The steps are common to every tool; the
// launched tool takes the nearest step it has at or below the chosen one.
const TRAIT_CHOICES = {
  preset_kind: [["implementation", "Implementation"], ["bug_fix", "Bug fix"], ["design", "Design"], ["verification", "Verification"]],
  proficiency: [["level_1", "Level 1"], ["level_2", "Level 2"], ["level_3", "Level 3"]],
  reasoning_level: [["low", "Low"], ["standard", "Standard"], ["high", "High"], ["max", "Max"]],
  speed: [["normal", "Normal"], ["fast", "Fast"], ["fastest", "Fastest"]] };
const PERSONALITY_MAX_CHARS = 4000;
const ENVIRONMENT_ORDER_RESTORED = "Returned to the project's order";
const savedTraits = member => ({
  preset_kind: member?.traits?.preset_kind || "", proficiency: member?.traits?.proficiency || "",
  reasoning_level: member?.traits?.reasoning_level || "", speed: member?.traits?.speed || "", personality: member?.traits?.personality || "" });
const traitLabel = (name, value) => TRAIT_CHOICES[name].find(([id]) => id === value)?.[1] || "";
const traitsSummary = member => {
  const traits = savedTraits(member), excerpt = traits.personality.split("\n")[0].trim();
  return [traitLabel("preset_kind", traits.preset_kind), traitLabel("proficiency", traits.proficiency), traits.reasoning_level && `Reasoning ${traitLabel("reasoning_level", traits.reasoning_level)}`,
    traits.speed && `Speed ${traitLabel("speed", traits.speed)}`, excerpt].filter(Boolean).join(" · ");
};
const date = value => value && Number.isFinite(Date.parse(value)) ? new Date(value).toISOString().replace("T", " ").slice(0, 16) : "—";

export function createAgentsSurface({ document, mountToolNavigation, storage, executionEnvironmentsModel, rosterModel, activityModel, windowCatalogModel,
  tuningController, pmSettingsPanel, scheduleModel, switchModel, onSwitch = () => {}, onOpenSavedWork = () => {}, onContinueSavedWork = () => {}, isContinuePending = () => false, onReassign = () => {}, onRefreshSchedule = () => {},
  onAddMember = () => {}, onMoveMember = () => {}, onRemoveMember = () => {}, onSetTraits = () => {}, onSetEnvironmentPriority = () => {}, onSetAvatar = () => {}, onRenameMember = () => {}, onRetryName = () => {}, onNavigateProject = () => {}, onReloadProfile = null, onOpenWork = () => {}, onOpenPmTerminal = () => {} }) {
  const element = document.createElement("section"); element.className = "agents-surface"; element.setAttribute("aria-label", "Agents");
  element.innerHTML = `<header class="roster-heading"><h2>Agents</h2><div class="roster-tabs" role="tablist" aria-label="Agent roster views" data-project-only><button type="button" id="roster-tab-team" data-tab="team" role="tab" aria-controls="roster-team" aria-selected="true">Team</button><button type="button" id="roster-tab-past" data-tab="past" role="tab" aria-controls="roster-past" aria-selected="false" tabindex="-1">Past</button></div></header>
    <div class="roster-pm-identity" role="group" aria-label="Project Manager" hidden><button type="button" class="roster-pm-name"></button><span class="roster-pm-wait" hidden></span><span class="window-role-badge">PM</span><button type="button" class="wizard-button" data-action="pm-terminal">Open PM terminal</button></div>
    <p class="roster-error" role="status" hidden></p><section class="roster-team" id="roster-team" role="tabpanel" aria-labelledby="roster-tab-team"><section data-role="pm-project-operations" aria-label="Project Manager operations"></section><div class="roster-capacity"><div><b class="roster-count">—</b><span> registered members<br>Members available for implementation <b class="roster-capacity-value">—</b></span><small class="settings-help roster-capacity-help">Registered members enabled for implementation work. It is not a limit on how many run at once.</small></div><div class="roster-capacity-scale"><div class="roster-capacity-bar" role="meter" aria-label="Registered members"><span class="roster-capacity-fill"></span><span class="roster-capacity-limit"></span></div><small class="roster-capacity-note"></small></div><label class="settings-field">Name for new member<input class="settings-input" type="text" aria-label="Name for new member" aria-describedby="roster-registration-error" autocomplete="off" required></label><button type="button" data-action="add">Register</button><p id="roster-registration-error" class="roster-error" role="status" hidden></p></div>
    <p class="roster-description">Named members are reused across issues. Sessions use the project's available execution environments in the agent's order, when set. Current work and terminals are in Works.</p><div class="roster-split"><div><div class="roster-list roster-fixed-pm" role="list" aria-label="Project Manager" hidden></div><div class="roster-list roster-workers" role="list" aria-label="Team members"></div><div class="roster-list roster-reviews" role="list" aria-label="Review windows" hidden></div><button type="button" class="roster-add" data-action="add"><span aria-hidden="true">＋</span> Register a member · Choose a name above</button></div><aside class="roster-detail" aria-label="Selected member"></aside></div><div class="react-island agent-history-plans-host" data-project-only></div></section>
    <section class="roster-past" id="roster-past" role="tabpanel" aria-labelledby="roster-tab-past" data-project-only hidden><div class="roster-past-kpis"></div><p class="roster-description">Previous contributors recorded in sessions and Board. Periods are shown in UTC.</p><table><thead><tr><th>Agent</th><th>Kind</th><th>Issues</th><th>Period (UTC)</th><th>Posts</th></tr></thead><tbody></tbody></table><p class="roster-past-empty">No previous contributors are recorded.</p></section>`;
  const nameInput = element.querySelector('[aria-label="Name for new member"]');
  let nameTouched = false, registeredDraft = null;
  const registrationComposing = new Set();
  const registrationError = element.querySelector("#roster-registration-error");
  const registrationMessage = document.createElement("span");
  const showConflict = document.createElement("button");
  showConflict.type = "button"; showConflict.textContent = "Show member"; showConflict.hidden = true;
  registrationError.append(registrationMessage, showConflict);
  const registrationConflict = () => rosterModel.read().members.find(member =>
    member.name.trim().toLowerCase() === nameInput.value.trim().toLowerCase());
  showConflict.addEventListener("click", () => {
    const member = registrationConflict();
    if (!member || !selectMember(member.member_id)) return;
    memberRows.get(member.member_id)?.row.scrollIntoView?.({ block: "nearest" });
  });
  function syncRegistration() {
    const roster = rosterModel.read(), name = nameInput.value.trim();
    if (roster.error) registeredDraft = null;
    if (registeredDraft && roster.members.some(member => !registeredDraft.ids.has(member.member_id)
      && member.name === registeredDraft.name)) {
      if (!registrationComposing.has(nameInput) && name === registeredDraft.name) { nameInput.value = ""; nameTouched = false; }
      registeredDraft = null;
    }
    const draft = nameInput.value.trim();
    const conflict = registrationConflict();
    const error = !draft ? "Enter a display name." : conflict
      ? `${conflict.name} is already registered and uses this name. ` : "";
    registrationMessage.textContent = nameTouched ? error : "";
    showConflict.hidden = !nameTouched || !conflict;
    registrationError.hidden = !nameTouched || !error;
    nameInput.setAttribute("aria-invalid", String(nameTouched && !!error));
    for (const button of element.querySelectorAll('[data-action="add"]')) {
      explainDisabled(button, "Register this name.", !rosterReady(roster) ? "Registered members are still loading."
        : registrationComposing.size > 0 ? "Finish typing the name first." : error.trim() || null);
    }
  }
  const selectionKey = "gwt:ui:agents-selected-member";
  const savedSelection = storage?.get(selectionKey);
  let selectedId = typeof savedSelection === "string" && savedSelection ? savedSelection : null, tab = "team", previewElement = null, disposed = false;
  let renderedRoster, renderedActivity, renderedCatalog, renderedSchedule, renderedSwitch;
  let renderedPlans = null;
  // Issue #7649 (SPEC #7007 T-031, design item 25): one roster, two screens.
  // "project" is the project's agents screen, which adds every member's
  // history and the assignment plan. "ledger" is the machine-wide ledger,
  // which shows no history, current work or planned assignment.
  const toolNavigation = mountToolNavigation?.(element);
  let view = "project";
  const historyPlansStore = createUiStateStore({ members: [], pmMemberIds: [], rosterRevision: null, schedule: {} });
  const historyPlans = mountIsland("agent-history-plans", element.querySelector(".agent-history-plans-host"), { store: historyPlansStore });
  let renderedDetail = null;
  const memberRows = new Map();
  const nameFields = new Map();
  const memberPriority = memberId => executionEnvironmentsModel?.read().view?.agent_priorities?.[memberId];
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
  const reviewTargets = new WeakMap();
  function exactTarget(target, agents) {
    const { count, snapshot } = activityModel.read();
    return !disposed && finite(count) && target && target.hostId === snapshot?.host_id && target.projectKey === snapshot?.project_key
      && agents.find(agent => agent.window_id === target.window_id && agent.session_id === target.session_id
        && agent.runtime_incarnation === target.runtime_incarnation);
  }
  const exactReview = target => exactTarget(target, liveReviews());
  const exactPm = target => exactTarget(target, (activityModel.read().agents || []).filter(agent => agent.is_pm));
  function selectPm(target) {
    if (disposed || !exactPm(target)) return false;
    sync();
    const identity = element.querySelector(".roster-pm-identity");
    if (identity.hidden || identity.dataset.sessionId !== target.session_id) return false;
    identity.querySelector(".roster-pm-name").focus();
    return true;
  }
  function selectReview(target) {
    const review = exactReview(target);
    if (!review) return false;
    if (tab !== "team" || renderedActivity !== activityPresentation(activityModel.read())) { tab = "team"; sync(); }
    const row = [...element.querySelectorAll(".roster-review")].find(row => row.dataset.reviewSessionId === review.session_id
      && row.dataset.windowId === review.window_id && row.dataset.runtimeIncarnation === String(review.runtime_incarnation));
    row?.querySelector("button")?.focus(); row?.scrollIntoView?.({ block: "nearest" });
    return !!row;
  }
  function renderReviews() {
    const host = element.querySelector(".roster-reviews"), reviews = liveReviews();
    const { snapshot } = activityModel.read();
    const focused = exactTarget(reviewTargets.get(document.activeElement), reviews);
    let focusTarget = null;
    host.replaceChildren(...reviews.map(review => {
      const row = document.createElement("article"); row.className = "roster-row roster-review"; row.setAttribute("role", "listitem");
      row.dataset.reviewSessionId = review.session_id;
      row.dataset.windowId = review.window_id; row.dataset.runtimeIncarnation = String(review.runtime_incarnation);
      const who = document.createElement("div"), name = document.createElement("h3"), purpose = document.createElement("button"), state = document.createElement("span");
      who.className = "roster-who"; purpose.className = "roster-purpose"; state.className = "roster-state";
      name.textContent = review.agent_name || "Reviewer";
      purpose.textContent = review.issue_number ? `Review · Issue #${review.issue_number}` : "Review"; purpose.title = purpose.textContent;
      purpose.type = "button"; purpose.setAttribute("aria-label", `Open ${name.textContent} review terminal`);
      purpose.disabled = !finite(activityModel.read().count);
      const target = { ...review, hostId: snapshot?.host_id, projectKey: snapshot?.project_key };
      reviewTargets.set(purpose, target);
      purpose.addEventListener("click", () => { const current = exactReview(target); if (current) onOpenWork(current); });
      if (focused === review) focusTarget = purpose;
      state.textContent = `Reviewing${review.issue_number ? ` #${review.issue_number}` : ""}`;
      const implementers = document.createElement("small");
      implementers.className = "roster-implementers";
      const names = rosterModel.read().members.filter(member => review.issue_number && member.history?.some(item =>
        item.role === "implementation" && item.issue_number === review.issue_number)).map(member => member.name);
      implementers.textContent = names.length ? `Implemented by ${names.join(", ")}` : "Implementer unknown";
      who.append(name, purpose, implementers); row.append(avatar({ name: name.textContent }), who, state);
      return row;
    }));
    focusTarget?.focus({ preventScroll: true });
    host.hidden = reviews.length === 0;
    return reviews.length;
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
  function stats(member, className = "") {
    const result = document.createElement("div"); result.className = `roster-stats ${className}`;
    for (const [label, value] of [["Assigned issues", measured(member.issue_count, number)], ["Landed", measured(member.landed_count, number)], ["Active time", measured(member.active_seconds, hours)], ["Tokens", measured(member.tokens, number)]]) {
      const stat = document.createElement("div"); stat.className = "roster-stat";
      const b = document.createElement("b"), span = document.createElement("span"); b.textContent = value; span.textContent = label; stat.append(b, span); result.append(stat);
    }
    return result;
  }
  function avatar(member) {
    const result = document.createElement("span"); result.className = "roster-avatar"; result.setAttribute("aria-hidden", "true"); return renderAgentAvatar(result, member);
  }
  function setSelectedMember(memberId) {
    if (memberId === selectedId) return;
    if (nameFields.has(selectedId)) nameFields.get(selectedId).composing = false;
    selectedId = memberId;
    if (memberId) storage?.set(selectionKey, memberId);
    else storage?.delete(selectionKey);
  }
  function selectMember(memberId) {
    if (disposed || !rosterModel.read().members.some(member => member.member_id === memberId)) return false;
    // Removing an IME target is not a commit. Preserve that unfinished draft
    // until a later input explicitly supplies a completed value.
    setSelectedMember(memberId); tab = "team"; sync();
    [...element.querySelectorAll(".roster-row")].find(row => row.dataset.memberId === memberId)?.focus({ preventScroll: true });
    return true;
  }
  function openPmSettings(memberId) {
    if (disposed) return;
    if (memberId && !rosterReady(rosterModel.read())) {
      setSelectedMember(memberId); tab = "team"; sync();
      return;
    }
    if (memberId && memberId !== selectedId && rosterModel.read().members.some(member => member.member_id === memberId)) {
      selectMember(memberId);
      return;
    }
    if (tab !== "team") { tab = "team"; sync(); }
  }
  function syncSwitchControls(section, member, current) {
    const switching = switchState(), intent = switching.intents.find(intent => intent.member_id === member.member_id);
    const request = switching.pending?.kind === "request" && switching.pending.member_id === member.member_id ? switching.pending : null;
    const returning = !request && intent?.disposition === "save_and_return";
    const notice = switching.notice?.member_id === member.member_id ? switching.notice.message : null;
    const host = section.querySelector(".roster-switch");
    let progress = host.querySelector(".roster-switch-status");
    if (intent || request || switching.error || notice) {
      if (!progress) { progress = document.createElement("p"); progress.className = "roster-plan-status roster-switch-status"; progress.setAttribute("role", "status"); progress.setAttribute("aria-live", "polite"); host.prepend(progress); }
      const source = request ? pendingSource?.operation_id === request.operation_id ? pendingSource.issue_number : current?.issue_number : intent?.source_issue_number;
      const target = request?.target_issue_number ?? intent?.target_issue_number;
      const sourceLabel = source ? `#${source}` : "Current issue";
      const subject = returning ? sourceLabel : `${sourceLabel} → ${target ? `#${target}` : "Next issue"}`;
      const stage = { requested: "Waiting to save current work", checkpointing: "Saving current work…", checkpoint_verified: "Current work saved", stopping_current: "Stopping current work…", launching_next: "Launching next issue…", returned: "Slot returned. Waiting to resume…", resuming: "Resuming saved work…", completed: returning ? "Saved work resumed" : "Switch completed", cancelled: "Switch cancelled", failed: "Switch failed", unknown: "Unknown. Refresh to check the switch." }[intent?.stage] || "Awaiting switch receipt…";
      progress.textContent = !request && !switching.error && notice && (!intent || ["completed", "cancelled", "failed"].includes(intent.stage)) ? notice : `${subject} · ${switching.disconnected ? "Unknown. Reconnect and refresh to check the switch." : switching.error || (request ? "Awaiting switch receipt…" : stage)}${!switching.disconnected && !request && intent?.reason ? ` · ${intent.reason}` : ""}`;
    } else progress?.remove();
    let cancel = host.querySelector('[data-action="cancel-switch"]');
    const cancellable = intent && !returning && !switching.disconnected && ["requested", "checkpointing", "checkpoint_verified"].includes(intent.stage);
    if (cancel && (!cancellable || cancel.dataset.operationId !== intent.operation_id)) { cancel.remove(); cancel = null; }
    if (cancellable) {
      if (!cancel) {
        cancel = document.createElement("button"); cancel.type = "button"; cancel.dataset.action = "cancel-switch"; cancel.dataset.operationId = intent.operation_id; cancel.textContent = "Cancel switch";
        cancel.addEventListener("click", () => {
          const latest = switchState(), active = latest.intents.find(value => value.operation_id === intent.operation_id);
          if (!latest.pending && !latest.disconnected && active && ["requested", "checkpointing", "checkpoint_verified"].includes(active.stage)) { onSwitch({ kind: "cancel", operation_id: intent.operation_id }); sync(); }
        }); host.append(cancel);
      }
      cancel.disabled = !!switching.pending;
    }
    let recover = host.querySelector('[data-action="open-saved-work"]');
    if (recover && (intent?.stage !== "failed" || recover.dataset.operationId !== intent.operation_id)) { recover.remove(); recover = null; }
    if (intent?.stage === "failed" && !recover) {
      recover = document.createElement("button"); recover.type = "button"; recover.dataset.action = "open-saved-work"; recover.dataset.operationId = intent.operation_id; recover.textContent = "Open saved work in Works";
      const target = workTarget(current);
      recover.addEventListener("click", () => {
        const source = liveWork(rosterModel.read().members.find(value => value.member_id === member.member_id));
        if (source && source.issue_number === intent.source_issue_number && (!intent.source_session_id || source.session_id === intent.source_session_id)) openCurrent(member.member_id, target);
        else onOpenSavedWork(intent);
      }); host.append(recover);
    }
    let continueSaved = host.querySelector('[data-action="continue-saved-work"]');
    const savedWorkId = intent?.can_resume_saved === true && typeof intent.saved_work_id === "string" && intent.saved_work_id.trim() ? intent.saved_work_id : null;
    if (continueSaved && (!savedWorkId || continueSaved.dataset.operationId !== intent.operation_id || continueSaved.dataset.workId !== savedWorkId)) { continueSaved.remove(); continueSaved = null; }
    if (savedWorkId) {
      if (!continueSaved) {
        continueSaved = document.createElement("button"); continueSaved.type = "button"; continueSaved.dataset.action = "continue-saved-work";
        continueSaved.dataset.operationId = intent.operation_id; continueSaved.dataset.workId = savedWorkId;
        continueSaved.addEventListener("click", () => {
          const latest = switchState(), active = latest.intents.find(value => value.operation_id === intent.operation_id);
          if (!latest.disconnected && active?.can_resume_saved === true && active.saved_work_id === savedWorkId && !isContinuePending(savedWorkId)) { onContinueSavedWork(savedWorkId); sync(); }
        }); host.append(continueSaved);
      }
      continueSaved.disabled = switching.disconnected || isContinuePending(savedWorkId);
      continueSaved.textContent = isContinuePending(savedWorkId) ? "Continuing saved work…" : "Continue saved work";
    }
    for (const change of section.querySelectorAll('[data-action="switch-next"]')) change.disabled = !!switching.pending || switching.disconnected || !!switching.error || !!intent && !["completed", "cancelled", "failed"].includes(intent.stage);
  }
  function renderPlans(member) {
    const state = scheduleState(), snapshot = state.snapshot;
    const pending = state.pending || submittedSnapshot === snapshot && snapshot !== null;
    const current = liveWork(member);
    const inputs = [member.member_id, rosterModel.read().revision, rosterModel.read().error, snapshot, state.error, pending, scheduleNotice, JSON.stringify(workTarget(current)), current?.issue_number];
    if (renderedPlans?.inputs.every((value, index) => value === inputs[index])) { syncSwitchControls(renderedPlans.section, member, current); return renderedPlans.section; }
    const section = document.createElement("section"); section.className = "roster-plans";
    renderedPlans = { inputs, section };
    const header = document.createElement("header"), heading = document.createElement("h4"), refresh = document.createElement("button");
    heading.textContent = "Next planned issues"; refresh.type = "button"; refresh.dataset.action = "refresh-plans"; refresh.textContent = "Refresh plans";
    refresh.addEventListener("click", () => { submittedSnapshot = null; scheduleNotice = ""; onRefreshSchedule(); sync(); });
    header.append(heading, refresh); section.append(header);
    const plan = snapshot?.members.find(plan => plan.agent_member_id === member.member_id);
    const stale = snapshot && snapshot.roster_revision !== rosterModel.read().revision;
    const status = document.createElement("p"); status.className = "roster-plan-status"; status.setAttribute("role", "status");
    status.textContent = state.error || scheduleNotice || (pending ? "Updating plans…" : stale ? "Plans changed. Refresh plans before reassigning." : "");
    status.hidden = !status.textContent; section.append(status);
    const switchHost = document.createElement("div"); switchHost.className = "roster-switch"; section.append(switchHost);
    if (!plan?.issues.length) {
      const empty = document.createElement("p"); empty.className = "roster-plan-empty";
      empty.textContent = plan ? "No queued issue" : "Plans unavailable. Refresh plans to try again."; section.append(empty); syncSwitchControls(section, member, current); return section;
    }
    const list = document.createElement("ol");
    for (const issue of plan.issues) {
      const item = document.createElement("li"); item.className = "roster-plan"; item.dataset.issueNumber = String(issue.issue_number);
      const title = document.createElement("strong"), reason = document.createElement("span");
      title.textContent = `#${issue.issue_number}`; reason.className = "roster-plan-reason";
      reason.textContent = { same_spec_continuation: "Same SPEC continuation", queue_order: "Queue order", assigned_by_you: "Assigned by you" }[issue.reason] || "Reason unavailable";
      const controls = document.createElement("div"); controls.className = "roster-plan-controls";
      const select = document.createElement("select"), reassign = document.createElement("button");
      select.setAttribute("aria-label", `Assign issue #${issue.issue_number} to member`);
      const placeholder = document.createElement("option"); placeholder.value = ""; placeholder.textContent = "Choose member"; select.append(placeholder);
      for (const target of rosterModel.read().members.filter(target => !holdsPmRole(target) && target.member_id !== member.member_id)) {
        const option = document.createElement("option"); option.value = target.member_id; option.textContent = target.name; select.append(option);
      }
      const blocked = pending || !!state.error || stale;
      select.disabled = blocked || select.options.length <= 1;
      reassign.type = "button"; reassign.textContent = "Reassign"; reassign.setAttribute("aria-label", `Reassign issue #${issue.issue_number}`); reassign.disabled = true;
      select.addEventListener("change", () => { reassign.disabled = blocked || !select.value; });
      reassign.addEventListener("click", () => {
        const latest = scheduleState(), roster = rosterModel.read();
        if (latest.pending || submittedSnapshot || latest.error) return;
        const source = roster.members.find(target => target.member_id === member.member_id);
        const target = roster.members.find(target => target.member_id === select.value && !holdsPmRole(target) && target.member_id !== member.member_id);
        if (latest.snapshot !== snapshot || roster.revision !== snapshot.roster_revision || !source || !target) {
          scheduleNotice = "Plans changed. Refresh plans before reassigning."; sync(); return;
        }
        submittedSnapshot = snapshot;
        onReassign({ kind: "reassign", issue_number: issue.issue_number, source_member_id: member.member_id, target_member_id: target.member_id,
          expected_roster_revision: snapshot.roster_revision, expected_queue_revision: snapshot.queue_revision, expected_schedule_revision: snapshot.schedule_revision });
        sync();
      });
      controls.append(select, reassign);
      if (switchModel && issue === plan.issues[0] && current && Number.isSafeInteger(current.issue_number) && current.issue_number > 0 && !blocked && !rosterModel.read().error) {
        const change = document.createElement("button"); change.type = "button"; change.dataset.action = "switch-next"; change.textContent = "Switch to next issue";
        change.setAttribute("aria-label", `Switch from issue #${current.issue_number} to next issue #${issue.issue_number}`);
        change.disabled = true;
        change.addEventListener("click", () => {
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
        }); controls.append(change);
      }
      item.append(title, reason, controls); list.append(item);
    }
    section.append(list); syncSwitchControls(section, member, current); return section;
  }
  function renderDetail(member) {
    const panel = element.querySelector(".roster-detail"), plans = member ? renderPlans(member) : null;
    const head = member ? memberNameField(member) : null;
    const current = liveWork(member), target = workTarget(current);
    const key = member ? JSON.stringify([member.member_id, target]) : null;
    if (renderedDetail?.key !== key) renderedDetail = null;
    let currentWork = renderedDetail?.currentWork, actions = renderedDetail?.actions;
    // Refresh presentation around unchanged native controls without detaching
    // their keyboard targets. A different member/runtime retires those controls.
    for (const child of [...panel.childNodes]) if (child !== head && child !== plans && child !== currentWork && child !== actions) child.remove();
    if (!member) { panel.textContent = "No registered members. Add a member to begin."; return; }
    if (plans.parentElement !== panel) panel.insertBefore(plans, actions || null);
    if (head.parentElement !== panel) panel.prepend(head);
    panel.insertBefore(stats(member), currentWork || plans);
    const history = document.createElement("section"); history.className = "roster-history"; history.innerHTML = "<h4>Assignment history</h4><ol></ol>";
    const ol = history.querySelector("ol");
    if (current) {
      if (!currentWork) {
        currentWork = document.createElement("section"); currentWork.className = "roster-history roster-current-work";
        currentWork.innerHTML = "<h4>Current work</h4><ol></ol>";
        const li = document.createElement("li"); li.className = "roster-now";
        const label = document.createElement("small"), button = document.createElement("button"), config = document.createElement("small"), role = document.createElement("small"), result = document.createElement("span");
        const start = document.createElement("small"); start.className = "roster-current-start";
        config.className = "roster-current-config";
        role.className = "roster-current-role";
        label.textContent = "Now"; button.type = "button";
        button.addEventListener("click", () => openCurrent(member.member_id, target)); result.textContent = "Current work"; li.append(label, button, start, config, role, result);
        currentWork.querySelector("ol").append(li); panel.insertBefore(currentWork, plans);
      }
      currentWork.querySelector("button").textContent = `${current.issue_number ? `#${current.issue_number}` : "—"} ${workTitle(current)}`;
      const record = member.history?.find(item => item.session_id === current.session_id);
      const started = date(record?.started_at);
      currentWork.querySelector(".roster-current-start").textContent = started === "—" ? "Started: —" : `Started: ${started} UTC`;
      currentWork.querySelector(".roster-current-config").textContent = recordedConfig(record);
      currentWork.querySelector(".roster-current-role").textContent = recordedRole(record);
    }
    const historyEntries = [...(member.history || [])].filter(item => !current || item.session_id !== current.session_id).sort((a, b) => (Date.parse(b.ended_at || b.started_at) || 0) - (Date.parse(a.ended_at || a.started_at) || 0));
    for (const item of historyEntries) {
      const li = document.createElement("li"), time = document.createElement("small"), title = document.createElement("span"), result = document.createElement("small");
      time.textContent = `${date(item.started_at)} – ${date(item.ended_at)} UTC`; title.textContent = `${item.issue_number ? `#${item.issue_number}` : "—"} ${item.title || "—"}`; result.textContent = item.result || "—";
      const config = document.createElement("small"); config.className = "roster-history-config";
      config.textContent = recordedConfig(item);
      const role = document.createElement("small"); role.className = "roster-history-role"; role.textContent = recordedRole(item);
      li.append(time, title, config, role, result); ol.append(li);
    }
    if (!ol.childNodes.length) { const empty = document.createElement("li"); empty.textContent = "No assignment history yet."; ol.append(empty); }
    if (member.assignment?.session_id && activityModel.read().count === null) {
      const unavailable = document.createElement("p"); unavailable.className = "roster-description"; unavailable.textContent = "Activity unavailable"; panel.append(unavailable);
    }
    if (current && !actions) {
      actions = document.createElement("div"); actions.className = "roster-actions";
      if (current) { const open = document.createElement("button"); open.type = "button"; open.className = "roster-open"; open.textContent = "Open terminal in Works"; open.addEventListener("click", () => openCurrent(member.member_id, target)); actions.append(open); }
      panel.append(actions);
    }
    panel.insertBefore(history, actions || null);
    renderedDetail = { key, currentWork, actions };
  }
  function syncEnvironmentPriority(panel, memberId) {
    const { view, agentPriorityPending, agentPriorityError } = executionEnvironmentsModel.read();
    const environments = view?.environments || [];
    const priority = memberPriority(memberId);
    const ids = priority?.environment_ids || [];
    const allowed = priority?.downgrade_environment_ids || [];
    const list = panel.querySelector("ol"), picker = panel.querySelector("select");
    const disabled = !view || !!agentPriorityPending;
    const key = JSON.stringify([environments.map(({ id, name }) => [id, name]), ids]);
    if (panel.dataset.environmentKey !== key) {
      const previousPick = picker.value;
      picker.replaceChildren(...environments.filter(environment => !ids.includes(environment.id)).map(environment => {
        const option = document.createElement("option"); option.value = environment.id; option.textContent = environment.name;
        option.selected = option.value === previousPick;
        return option;
      }));
      list.replaceChildren(...ids.map((id, index) => {
        const name = environments.find(environment => environment.id === id)?.name || id;
        const row = document.createElement("li"); row.className = "project-environments__item"; row.dataset.environmentId = id;
        const title = document.createElement("span"); title.className = "project-environments__name"; title.textContent = name;
        const actions = document.createElement("div"); actions.className = "project-environments__actions";
        for (const [label, offset] of [["Move up", -1], ["Move down", 1], ["Remove", 0]]) {
          const button = document.createElement("button"); button.type = "button"; button.className = "wizard-button"; button.textContent = label;
          button.setAttribute("aria-label", `${label} ${name}`);
          const target = index + offset, edge = target < 0 || target >= ids.length;
          button.dataset.edge = String(edge);
          button.addEventListener("click", () => {
            if (button.disabled || executionEnvironmentsModel.read().agentPriorityPending) return;
            const next = [...(memberPriority(memberId)?.environment_ids || [])];
            const from = next.indexOf(id), to = from + offset;
            if (from < 0 || to < 0 || to >= next.length) return;
            if (offset) [next[from], next[to]] = [next[to], next[from]];
            else next.splice(from, 1);
            onSetEnvironmentPriority(memberId, next, next.filter(value => memberPriority(memberId)?.downgrade_environment_ids?.includes(value)));
          });
          actions.append(button);
        }
        const label = document.createElement("label");
        label.className = "settings-checkbox-label";
        const allow = document.createElement("input");
        allow.type = "checkbox";
        allow.className = "settings-checkbox";
        allow.setAttribute("aria-label", `Allow downgrade for ${name}`);
        allow.addEventListener("change", () => {
          const current = memberPriority(memberId);
          if (allow.disabled || !current?.environment_ids.includes(id) || executionEnvironmentsModel.read().agentPriorityPending) return;
          const selected = current.environment_ids.filter(value => value === id ? allow.checked : current.downgrade_environment_ids?.includes(value));
          onSetEnvironmentPriority(memberId, current.environment_ids, selected);
        });
        label.append(allow, "Allow downgrade");
        row.append(title, label, actions);
        return row;
      }));
      panel.dataset.environmentKey = key;
    }
    for (const allow of list.querySelectorAll("input")) {
      allow.disabled = disabled;
      if (!agentPriorityPending) allow.checked = allowed.includes(allow.closest("li").dataset.environmentId);
    }
    list.hidden = ids.length === 0;
    const status = panel.querySelector("[role=status]");
    status.textContent = !view ? "Loading execution environments…" : priority?.reverted_to_project
      ? ENVIRONMENT_ORDER_RESTORED : ids.length ? "" : "Using the project's order";
    const hasOptions = picker.options.length > 0;
    panel.querySelector("form").hidden = !hasOptions;
    picker.disabled = panel.querySelector("[type=submit]").disabled = disabled || !hasOptions;
    for (const button of list.querySelectorAll("button")) button.disabled = disabled || button.dataset.edge === "true";
    const error = panel.querySelector("[role=alert]");
    error.textContent = agentPriorityError?.memberId === memberId ? agentPriorityError.message : "";
    error.hidden = !error.textContent;
  }
  function memberNameField(member) {
    let field = nameFields.get(member.member_id);
    if (!field) {
      const head = document.createElement("header"); head.className = "roster-detail-heading";
      const who = document.createElement("div"), name = document.createElement("h3"), meta = document.createElement("p");
      const label = document.createElement("label"); label.className = "settings-field roster-name-field"; label.textContent = "Display name";
      const input = document.createElement("input"); input.type = "text"; input.className = "settings-input";
      input.setAttribute("aria-label", "Display name"); input.setAttribute("autocomplete", "off"); input.required = true;
      const status = document.createElement("p"); status.className = "roster-name-status"; status.id = `roster-name-status-${member.member_id}`;
      status.setAttribute("role", "status"); status.setAttribute("aria-live", "polite"); input.setAttribute("aria-describedby", status.id);
      const retry = document.createElement("button"); retry.type = "button"; retry.dataset.action = "retry-name"; retry.textContent = "Retry name";
      retry.addEventListener("click", () => { onRetryName(member.member_id); sync(); });
      field = { head, input, status, retry, composing: false }; nameFields.set(member.member_id, field);
      const edit = composing => { onRenameMember(member.member_id, input.value, { composing }); sync(); };
      input.addEventListener("compositionstart", () => { field.composing = true; edit(true); });
      input.addEventListener("compositionend", () => {
        const completed = field.composing && selectedId === member.member_id && input.isConnected;
        field.composing = false; if (completed) edit(false);
      });
      input.addEventListener("input", event => {
        if (selectedId === member.member_id && input.isConnected) edit(field.composing || event.isComposing === true);
      });
      const tuning = document.createElement("section"); tuning.dataset.memberTuning = "";
      const traits = document.createElement("section"); traits.className = "roster-traits"; traits.dataset.memberTraits = ""; traits.setAttribute("aria-label", "Traits");
      traits.innerHTML = `<h4>Traits</h4><p class="settings-help">These settings are saved for every tool this agent uses.</p>${
        Object.entries({ preset_kind: "Preset", proficiency: "Proficiency", reasoning_level: "Reasoning level", speed: "Speed" }).map(([name, title]) => `<label class="settings-field roster-name-field">${title}<select aria-label="${title}" data-trait="${name}"><option value="">${["proficiency", "preset_kind"].includes(name) ? "Not set" : "Tool default"}</option>${
          TRAIT_CHOICES[name].map(([value, text]) => `<option value="${value}">${text}</option>`).join("")}</select></label>`).join("")
      }<label class="settings-field roster-name-field">Personality<textarea aria-label="Personality" data-trait="personality" rows="4" maxlength="${PERSONALITY_MAX_CHARS}" placeholder="Instructions this agent reads when a session starts"></textarea></label><p class="settings-help">The tool takes the nearest reasoning and speed step it has at or below the chosen one.</p><button type="button" data-action="save-traits">Save traits</button>`;
      field.traits = traits; field.traitsDraft = null;
      const draft = () => Object.fromEntries([...traits.querySelectorAll("[data-trait]")].map(control => [control.dataset.trait, control.value || ""]));
      for (const control of traits.querySelectorAll("[data-trait]")) for (const type of ["change", "input"]) control.addEventListener(type, () => {
        field.traitsDraft = draft();
        if (control.dataset.trait === "preset_kind" && control.value) {
          field.traitsDraft.reasoning_level = control.value === "implementation" ? "standard" : "high";
        }
        sync();
      });
      traits.querySelector('[data-action="save-traits"]').addEventListener("click", () => {
        const roster = rosterModel.read(), latest = roster.members.find(item => item.member_id === member.member_id);
        if (disposed || !latest || !field.traitsDraft || !rosterReady(roster) || roster.pending_roster) return;
        const next = { ...field.traitsDraft, personality: field.traitsDraft.personality.trim() };
        if (configuredPm(latest)) delete next.preset_kind;
        if (latest.traits?.dedicated_pm) next.dedicated_pm = true;
        onSetTraits(latest.member_id, Object.fromEntries(Object.entries(next).filter(([, value]) => value)));
      });
      if (executionEnvironmentsModel) {
        const priority = document.createElement("fieldset");
        priority.className = "settings-section project-environments"; priority.dataset.memberEnvironments = "";
        priority.innerHTML = `<legend>Execution environment priority</legend>
          <p class="settings-help">Only environments allowed by the project can be used. Clear the list to use the project's order.</p>
          <ol class="project-environments__list" aria-label="Execution environments in priority order"></ol>
          <p class="settings-help" role="status"></p>
          <form class="project-environments__add"><label class="settings-field"><span>Add an execution environment</span><select class="settings-select"></select></label><button type="submit" class="wizard-button">Add to the end</button></form>
          <p class="settings-status" data-kind="error" role="alert" hidden></p>`;
        priority.querySelector("form").addEventListener("submit", event => {
          event.preventDefault();
          const selected = priority.querySelector("select").value;
          const ids = memberPriority(member.member_id)?.environment_ids || [];
          if (selected && !ids.includes(selected) && !executionEnvironmentsModel.read().agentPriorityPending) {
            onSetEnvironmentPriority(member.member_id, [...ids, selected], memberPriority(member.member_id)?.downgrade_environment_ids || []);
          }
        });
        field.environmentPriority = priority;
      }
      // Issue #7635: the avatar is the agent's own; choosing one changes every display of it.
      const avatarPicker = document.createElement("section"); avatarPicker.className = "roster-avatar-picker"; avatarPicker.dataset.memberAvatar = "";
      const avatarTitle = document.createElement("h4"); avatarTitle.id = `roster-avatar-title-${member.member_id}`; avatarTitle.textContent = "Avatar";
      const avatarChoices = document.createElement("div"); avatarChoices.className = "roster-avatar-choices"; avatarChoices.setAttribute("role", "radiogroup"); avatarChoices.setAttribute("aria-labelledby", avatarTitle.id);
      for (const choice of [{ id: "default", label: "Initial" }, ...AVATAR_PRESETS]) {
        const button = document.createElement("button"); button.type = "button"; button.className = "roster-avatar roster-avatar-choice";
        button.dataset.avatarChoice = choice.id; button.setAttribute("role", "radio"); button.setAttribute("aria-label", choice.label); button.title = choice.label;
        button.addEventListener("click", () => {
          const roster = rosterModel.read(), latest = roster.members.find(item => item.member_id === member.member_id);
          if (disposed || !latest || !rosterReady(roster) || roster.pending_roster || button.getAttribute("aria-checked") === "true") return;
          showAvatarError(""); onSetAvatar(latest.member_id, choice.id === "default" ? { kind: "default" } : { kind: "preset", preset_id: choice.id });
        });
        avatarChoices.append(button);
      }
      // Issue #7636 (T-018): an image picked from this machine. It is cropped
      // and scaled here and saved only in the local ledger; a refused file
      // shows why and leaves the saved avatar untouched.
      const upload = document.createElement("button"); upload.type = "button"; upload.className = "roster-avatar roster-avatar-choice";
      upload.dataset.avatarChoice = "upload"; upload.setAttribute("role", "radio"); upload.setAttribute("aria-label", "Upload image"); upload.title = "Upload image";
      const file = document.createElement("input"); file.type = "file"; file.accept = AVATAR_UPLOAD_TYPES.join(","); file.hidden = true; file.tabIndex = -1; file.dataset.avatarFile = "";
      const avatarError = document.createElement("p"); avatarError.className = "roster-avatar-error"; avatarError.setAttribute("role", "alert"); avatarError.hidden = true;
      const showAvatarError = message => { avatarError.textContent = message || ""; avatarError.hidden = !message; };
      upload.addEventListener("click", () => { if (!disposed && !upload.disabled) file.click(); });
      file.addEventListener("change", async () => {
        const picked = file.files?.[0]; file.value = "";
        if (!picked || disposed) return;
        const prepared = await prepareAvatarUpload(picked, { createCanvas: () => document.createElement("canvas") });
        const roster = rosterModel.read(), latest = roster.members.find(item => item.member_id === member.member_id);
        if (disposed || !latest) return;
        if (prepared.error) { showAvatarError(prepared.error); return; }
        if (!rosterReady(roster) || roster.pending_roster) { showAvatarError("Another ledger change is in progress. Try again."); return; }
        showAvatarError(""); onSetAvatar(latest.member_id, prepared.avatar);
      });
      avatarChoices.append(upload);
      // Issue #8514: choosing and removing an image are explicit controls.
      const chooseImage = document.createElement("button"); chooseImage.type = "button"; chooseImage.className = "text-button";
      chooseImage.dataset.action = "choose-avatar-image"; chooseImage.textContent = "Choose image…";
      chooseImage.addEventListener("click", () => { if (!disposed && !chooseImage.disabled) file.click(); });
      const removeImage = document.createElement("button"); removeImage.type = "button"; removeImage.className = "text-button";
      removeImage.dataset.action = "remove-avatar-image"; removeImage.textContent = "Remove image"; removeImage.hidden = true;
      removeImage.addEventListener("click", () => {
        const roster = rosterModel.read(), latest = roster.members.find(item => item.member_id === member.member_id);
        if (disposed || !latest || removeImage.disabled || !rosterReady(roster) || roster.pending_roster) return;
        showAvatarError(""); onSetAvatar(latest.member_id, { kind: "default" });
      });
      avatarPicker.append(avatarTitle, avatarChoices, chooseImage, removeImage, file, avatarError); field.avatarPicker = avatarPicker; field.showAvatarError = showAvatarError;
      label.append(input); who.append(name, meta, label, status, retry, avatarPicker, traits, tuning);
      if (field.environmentPriority) who.append(field.environmentPriority);
      field.avatar = avatar(member); head.append(field.avatar, who);
    }
    const edit = rosterModel.read().name_edits?.[member.member_id];
    field.head.querySelector("h3").textContent = member.name;
    field.head.querySelector("p").textContent = `Member since ${date(member.created_at)} UTC`;
    let memberId = field.head.querySelector(".roster-member-id");
    if (!memberId) { memberId = document.createElement("p"); memberId.className = "roster-member-id"; field.head.querySelector("p").after(memberId); }
    // Issue #8515: a short member ID; the full ID stays on hover.
    const shortId = shortIdentifier(member.member_id);
    memberId.textContent = `Member ID: ${shortId.text}`; memberId.title = shortId.title;
    const value = edit?.value ?? member.name;
    if (field.input.value !== value) field.input.value = value;
    field.input.disabled = !rosterReady(rosterModel.read());
    field.input.setAttribute("aria-invalid", String(!!edit?.error));
    field.status.textContent = edit?.error || ({ saving: "Saving…", queued: "Saving…", saved: "Saved" }[edit?.status] || "");
    field.status.hidden = !field.status.textContent;
    field.retry.hidden = !edit?.blocked;
    field.retry.disabled = edit?.composing || edit?.status === "invalid" || !!rosterModel.read().pending_name;
    const foreign = member.pm_project_key && member.pm_project_key !== rosterModel.read().project_key;
    // Issue #8514: the configured Project Manager is a state, shown as a badge.
    let pmBadge = field.head.querySelector("[data-pm-badge]");
    if (!pmBadge) { pmBadge = document.createElement("span"); pmBadge.className = "window-role-badge"; pmBadge.dataset.pmBadge = ""; pmBadge.textContent = "Configured Project Manager"; field.traits.before(pmBadge); }
    const badge = !foreign && configuredPm(member);
    pmBadge.hidden = !badge;
    field.traits.querySelector('[data-trait="preset_kind"]').closest("label").hidden = configuredPm(member);
    const saved = savedTraits(member), same = draft => !!draft && Object.keys(saved).every(name => (name === "personality" ? draft[name].trim() : draft[name]) === saved[name]);
    // A draft stays until the ledger holds the same values, so a refused save loses nothing.
    if (same(field.traitsDraft)) field.traitsDraft = null;
    const held = !rosterReady(rosterModel.read()) || !!rosterModel.read().pending_roster;
    for (const control of field.traits.querySelectorAll("[data-trait]")) {
      const value = (field.traitsDraft || saved)[control.dataset.trait];
      if ((control.value || "") !== value) {
        // Selecting one option of a single select deselects the others.
        if (control.tagName === "SELECT") [...control.options].find(option => option.value === value).selected = true;
        else control.value = value;
      }
      control.disabled = !rosterReady(rosterModel.read());
    }
    explainDisabled(field.traits.querySelector('[data-action="save-traits"]'), "Save traits", held ? IN_PROGRESS : !field.traitsDraft ? "No changes to save." : null);
    if (field.environmentPriority) syncEnvironmentPriority(field.environmentPriority, member.member_id);
    const shown = renderAgentAvatar(field.avatar, member).dataset;
    for (const button of field.avatarPicker.querySelectorAll("[data-avatar-choice]")) {
      const id = button.dataset.avatarChoice;
      if (id === "default") renderAgentAvatar(button, { name: member.name });
      else if (id === "upload") { if (shown.avatarKind === "upload") renderAgentAvatar(button, member); else if (button.textContent !== "＋") button.textContent = "＋"; }
      else button.textContent = AVATAR_PRESETS.find(preset => preset.id === id).glyph;
      button.setAttribute("aria-checked", String(id === (shown.avatarKind === "upload" ? "upload" : shown.avatarPreset || "default")));
      button.disabled = held;
    }
    const removeImage = field.avatarPicker.querySelector('[data-action="remove-avatar-image"]');
    removeImage.hidden = shown.avatarKind !== "upload"; removeImage.disabled = held;
    explainDisabled(field.avatarPicker.querySelector('[data-action="choose-avatar-image"]'), "Choose an image from this computer", held ? IN_PROGRESS : null);
    // Issue #7647 (SPEC #7007 item 27): a member has no tool of its own, so
    // the ledger offers none, nor a model or reasoning for it. Only the
    // Project Manager keeps those here, until it has its own list of
    // execution environments (item 194).
    const role = configuredPm(member) ? "pm" : "implementation";
    // Issue #8513: a launch applies the member's Traits reasoning over the
    // profile's Reasoning; say which one the PM actually starts with.
    let effective = field.head.querySelector("[data-effective-reasoning]");
    if (!effective) { effective = document.createElement("p"); effective.className = "settings-help"; effective.dataset.effectiveReasoning = ""; field.head.append(effective); }
    const traitReasoning = savedTraits(member).reasoning_level;
    effective.hidden = role !== "pm";
    effective.textContent = role !== "pm" ? "" : traitReasoning
      ? `Reasoning at launch: ${traitLabel("reasoning_level", traitReasoning)}, from Traits.`
      : "Reasoning at launch: tool default.";
    renderMemberTuningControls(field.head.querySelector("[data-member-tuning]"), { launchFields: role === "pm", target: foreign ? null : tuningController?.model.read().targets[`${role}:${member.member_id}`], choices: rosterModel.read().tuning_choices, onReload: foreign ? null : onReloadProfile, onReloadCatalog: foreign ? null : onReloadProfile,
      onEdit: (patch, options) => tuningController?.editTuning(role, member.member_id, patch, options),
      onRetry: () => tuningController?.retryTuning(role, member.member_id) });
    return field.head;
  }
  function renderPast(contributors, complete) {
    const kpis = element.querySelector(".roster-past-kpis"); kpis.replaceChildren();
    for (const [label, value] of [["Contributors", contributors.length], ["Implementation", contributors.filter(item => item.kind === "implementation").length], ["Review", contributors.filter(item => item.kind === "review").length], ["Posts", contributors.every(item => finite(item.post_count)) ? contributors.reduce((total, item) => total + item.post_count, 0) : null]]) {
      const stat = document.createElement("div"); stat.className = "roster-stat"; const b = document.createElement("b"), span = document.createElement("span"); b.textContent = number(complete === false ? null : value); span.textContent = label; stat.append(b, span); kpis.append(stat);
    }
    const body = element.querySelector(".roster-past tbody"); body.replaceChildren();
    for (const contributor of contributors) {
      const row = document.createElement("tr");
      const kind = { implementation: "Implementation", review: "Review" }[contributor.kind] || contributor.kind || "—";
      for (const [index, value] of [contributor.name || "—", kind, contributor.issue_numbers?.length ? contributor.issue_numbers.map(n => `#${n}`).join(", ") : "—", `${date(contributor.first_posted_at)} – ${date(contributor.last_posted_at)}`, number(contributor.post_count)].entries()) {
        const td = document.createElement("td"); td.dataset.label = ["Agent", "Kind", "Issues", "Period (UTC)", "Posts"][index]; td.textContent = value; row.append(td);
      }
      body.append(row);
    }
    element.querySelector(".roster-past-empty").hidden = contributors.length > 0;
    element.querySelector(".roster-past-empty").textContent = complete === false ? "Previous contributor data is unavailable." : "No previous contributors are recorded.";
  }
  function setView(next) {
    if (next === view || !["ledger", "project"].includes(next)) return;
    view = next;
    toolNavigation?.show(view === "ledger" ? "agents" : null);
    sync();
  }
  function syncPreview() {
    if (!previewElement) return;
    const clone = element.cloneNode(true); clone.classList.add("agents-surface--preview"); clone.setAttribute("aria-label", "Agents read-only preview");
    for (const node of clone.querySelectorAll("[id]")) node.removeAttribute("id");
    for (const control of clone.querySelectorAll("button, select, input, textarea")) { control.disabled = true; control.tabIndex = -1; }
    for (const row of clone.querySelectorAll(".roster-row")) row.tabIndex = -1;
    previewElement.replaceChildren(clone);
  }
  function setPreviewHost(host) {
    if (previewElement?.parentElement === host) return;
    previewElement?.remove(); previewElement = null;
    if (!host || disposed) return;
    previewElement = document.createElement("div"); previewElement.className = "roster-preview-host"; host.append(previewElement); syncPreview();
  }
  // Issue #7646 (A-26): one shared dialog confirms a deletion. What blocks it
  // is read from the live roster each time, so reassigning the Project Manager
  // lifts the guard without a reload.
  const removal = document.createElement("div"); removal.className = "modal-backdrop"; removal.id = "roster-delete-modal"; removal.setAttribute("aria-hidden", "true");
  const removalShell = document.createElement("div"); removalShell.className = "modal-shell"; removalShell.setAttribute("role", "dialog"); removalShell.setAttribute("aria-modal", "true");
  removalShell.setAttribute("aria-labelledby", "roster-delete-title"); removalShell.tabIndex = -1; removal.append(removalShell); document.body.append(removal);
  let removalId = null, releaseRemovalTrap = null, removalReturnFocus = null;
  const removalBlocker = member => holdsPmRole(member)
    ? `${member.name} is the Project Manager${member.pm_project_key && member.pm_project_key !== rosterModel.read().project_key ? ` for project ${member.pm_project_key}` : " for this project"}. It cannot be removed.`
    : member.assignment || member.active_assignments?.length ? `${member.name} is assigned to work. Wait for that work to finish, then delete this member.` : null;
  function closeRemoval() {
    if (removalId === null) return;
    removalId = null; removal.classList.remove("open"); removal.setAttribute("aria-hidden", "true");
    releaseRemovalTrap?.(); releaseRemovalTrap = null; removalReturnFocus?.focus?.(); removalReturnFocus = null;
  }
  function renderRemoval() {
    const member = rosterModel.read().members.find(member => member.member_id === removalId);
    if (!member) { closeRemoval(); return; }
    const blocker = removalBlocker(member);
    const header = document.createElement("header"); header.className = "modal-header";
    const title = document.createElement("h2"); title.id = "roster-delete-title"; title.textContent = blocker ? `${member.name} cannot be deleted` : `Delete ${member.name}?`; header.append(title);
    const body = document.createElement("div"); body.className = "modal-body";
    const copy = document.createElement("p"); copy.textContent = blocker || `${member.name} leaves the ledger on this machine for every project. Recorded history stays. This cannot be undone.`; body.append(copy);
    const footer = document.createElement("footer"); footer.className = "modal-footer";
    const cancel = document.createElement("button"); cancel.type = "button"; cancel.className = "text-button"; cancel.dataset.role = "roster-delete-cancel"; cancel.textContent = blocker ? "Close" : "Cancel";
    cancel.addEventListener("click", closeRemoval); footer.append(cancel);
    if (!blocker) {
      const confirm = document.createElement("button"); confirm.type = "button"; confirm.className = "wizard-button destructive"; confirm.dataset.role = "roster-delete-confirm"; confirm.textContent = "Delete";
      confirm.addEventListener("click", () => {
        const roster = rosterModel.read(), latest = roster.members.find(member => member.member_id === removalId);
        if (!latest || removalBlocker(latest) || !rosterReady(roster) || roster.pending_roster) { renderRemoval(); return; }
        closeRemoval(); onRemoveMember(latest.member_id);
      });
      footer.append(confirm);
    }
    removalShell.replaceChildren(header, body, footer);
    releaseRemovalTrap?.(); releaseRemovalTrap = createFocusTrap(removalShell, { document }); cancel.focus();
  }
  function openRemoval(memberId, opener) {
    removalReturnFocus = opener; removalId = memberId;
    removal.classList.add("open"); removal.removeAttribute("aria-hidden"); renderRemoval();
  }
  removal.addEventListener("click", event => { if (event.target === removal) closeRemoval(); });
  const removalEscape = event => { if (removalId !== null && event.key === "Escape") { event.preventDefault(); event.stopPropagation(); closeRemoval(); } };
  document.addEventListener("keydown", removalEscape);
  function memberRow(member, index, count) {
    const current = liveWork(member), target = workTarget(current), key = JSON.stringify(target);
    let cached = memberRows.get(member.member_id);
    if (!cached || cached.key !== key) {
      cached?.row.remove();
      const row = document.createElement("article"); row.className = "roster-row"; row.dataset.memberId = member.member_id; row.setAttribute("role", "listitem"); row.tabIndex = 0;
      const who = document.createElement("div"); who.className = "roster-who";
      const name = document.createElement("h3"), purpose = document.createElement(current ? "button" : "span"); purpose.className = "roster-purpose";
      const state = document.createElement(current ? "button" : "span"); state.className = `roster-state${current ? " roster-current" : ""}`;
      if (current) {
        for (const button of [purpose, state]) {
          button.type = "button";
          button.addEventListener("click", event => { event.stopPropagation(); openCurrent(member.member_id, target); });
        }
        state.title = "Open current work in Works";
      }
      const assignments = document.createElement("div"); assignments.className = "roster-assignments";
      assignments.setAttribute("role", "group"); assignments.setAttribute("aria-label", "Project assignments");
      // Issue #7646: the ledger order is the assignee priority.
      const order = document.createElement("div"); order.className = "roster-order"; order.setAttribute("role", "group");
      const position = document.createElement("span"); position.className = "roster-order-position"; order.append(position);
      for (const [action, glyph] of [["move-up", "▲"], ["move-down", "▼"], ["remove", "Delete"]]) {
        const button = document.createElement("button"); button.type = "button"; button.dataset.action = action; button.textContent = glyph;
        button.addEventListener("click", () => {
          const roster = rosterModel.read(), latest = roster.members.find(item => item.member_id === member.member_id);
          if (disposed || !latest || !rosterReady(roster) || roster.pending_roster) return;
          if (configuredPm(latest)) return;
          if (action === "remove") openRemoval(latest.member_id, button);
          else onMoveMember(latest.member_id, action === "move-up" ? "up" : "down");
        });
        order.append(button);
      }
      // The controls sit at the row's trailing edge, so the body of the row stays the selection target.
      const traits = document.createElement("span"); traits.className = "roster-row-traits";
      const priorityNotice = document.createElement("span"); priorityNotice.className = "settings-help"; priorityNotice.dataset.environmentPriorityNotice = ""; priorityNotice.hidden = true;
      who.append(name, purpose, traits, priorityNotice, assignments); row.append(avatar(member), who, state, order);
      row.addEventListener("click", event => { if (!event.target.closest("button")) selectMember(member.member_id); });
      row.addEventListener("keydown", event => { if (event.target === row && ["Enter", " "].includes(event.key)) { event.preventDefault(); selectMember(member.member_id); } });
      cached = { key, row }; memberRows.set(member.member_id, cached);
    }
    const { row } = cached, unavailable = member.assignment?.session_id && activityModel.read().count === null;
    row.setAttribute("aria-selected", String(member.member_id === selectedId));
    renderAgentAvatar(row.querySelector(".roster-avatar"), member);
    row.querySelector("h3").textContent = member.name;
    const order = row.querySelector(".roster-order"), held = !rosterReady(rosterModel.read()) || !!rosterModel.read().pending_roster;
    order.hidden = configuredPm(member);
    order.setAttribute("aria-label", `Order and deletion for ${member.name}`);
    order.querySelector(".roster-order-position").textContent = String(index + 1);
    order.querySelector(".roster-order-position").title = "Assignment priority";
    for (const [action, label, edge] of [["move-up", `Move ${member.name} up`, index === 0 && `${member.name} is already first.`],
      ["move-down", `Move ${member.name} down`, index === count - 1 && `${member.name} is already last.`], ["remove", `Delete ${member.name}`, removalBlocker(member)]]) {
      const button = order.querySelector(`[data-action="${action}"]`);
      button.setAttribute("aria-label", label); explainDisabled(button, label, held ? IN_PROGRESS : edge || (configuredPm(member) ? "The Project Manager is fixed." : null));
    }
    const purpose = row.querySelector(".roster-purpose");
    const reason = current && windowCatalogModel.read().catalog.waitingDetails?.[current.window_id];
    purpose.textContent = reason ? `Waiting for input · ${reason}` : holdsPmRole(member) ? `${configuredPm(member) ? "Project Manager" : "Project Manager assignment retained"}${member.pm_project_key && member.pm_project_key !== rosterModel.read().project_key ? ` · ${member.pm_project_key}` : ""}` : current ? workTitle(current) : unavailable ? "Activity unavailable" : "Waiting for the next issue"; purpose.title = purpose.textContent;
    const traits = row.querySelector(".roster-row-traits");
    traits.textContent = traitsSummary(member); traits.title = traits.textContent; traits.hidden = !traits.textContent;
    const priorityNotice = row.querySelector("[data-environment-priority-notice]");
    priorityNotice.hidden = !memberPriority(member.member_id)?.reverted_to_project;
    priorityNotice.textContent = priorityNotice.hidden ? "" : ENVIRONMENT_ORDER_RESTORED;
    const summaries = member.active_assignments || [], summariesKey = JSON.stringify(summaries);
    if (cached.summariesKey !== summariesKey) {
      const assignments = row.querySelector(".roster-assignments"); assignments.replaceChildren();
      for (const summary of summaries) {
        const button = document.createElement("button"); button.type = "button"; button.className = "roster-assignment";
        button.dataset.assignmentProject = summary.project_key;
        button.textContent = `${summary.project_name || "Unknown project"} · ${summary.issue_number ? `#${summary.issue_number}` : "No issue"} · ${summary.state || "Unknown"}`;
        button.title = summary.project_key === rosterModel.read().project_key
          ? current?.session_id === summary.session_id ? "Open current work in Works" : "Select this member"
          : `Open project ${summary.project_name || "Unknown project"}`;
        button.addEventListener("click", () => {
          const latest = rosterModel.read().members.find(item => item.member_id === member.member_id);
          if (!latest?.active_assignments?.some(item => item.project_key === summary.project_key && item.session_id === summary.session_id)) return;
          if (summary.project_key !== rosterModel.read().project_key) { onNavigateProject(summary.project_key); return; }
          const current = liveWork(latest);
          if (current?.session_id === summary.session_id) openCurrent(member.member_id, target);
          else selectMember(member.member_id);
        });
        assignments.append(button);
      }
      assignments.hidden = !summaries.length; cached.summariesKey = summariesKey;
    }
    row.querySelector(".roster-state").textContent = current ? `In Works${current.issue_number ? ` #${current.issue_number}` : ""}` : unavailable ? "Activity unavailable" : "Waiting";
    return row;
  }
  function sync() {
    if (disposed) return;
    const roster = rosterModel.read(), activity = activityModel.read(), catalog = windowCatalogModel.read().catalog;
    const windows = (catalog.appState.tabs || []).filter(tab => !activity.snapshot?.project_key
      || tab.project_key === activity.snapshot.project_key).flatMap(tab => tab.workspace?.windows || []);
    const livePm = (activity.agents || []).find(agent => agent.is_pm && agent.session_id);
    const currentPm = livePm && windows.find(window => window.is_pm && window.id === livePm.window_id
      && window.session_id === livePm.session_id);
    const pm = currentPm || windows.find(window => window.is_pm && window.session_id && ["stopped", "error"].includes(window.status));
    const identity = element.querySelector(".roster-pm-identity");
    identity.hidden = !pm;
    identity.dataset.sessionId = currentPm?.session_id || "";
    const pmWait = identity.querySelector(".roster-pm-wait");
    const reason = pm && catalog.waitingDetails?.[pm.id];
    pmWait.hidden = !reason;
    pmWait.textContent = reason ? `Waiting for input · ${reason}` : "";
    identity.querySelector('[data-action="pm-terminal"]').onclick = pm ? () => onOpenPmTerminal(pm.id, pm.session_id) : null;
    const pmName = identity.querySelector(".roster-pm-name");
    pmName.textContent = pm?.agent_name || (pm ? "Project Manager" : "");
    pmName.disabled = !currentPm || !finite(activity.count);
    pmName.onclick = null;
    pmName.removeAttribute("aria-label");
    if (!pmName.disabled) {
      const target = { ...livePm, hostId: activity.snapshot?.host_id, projectKey: activity.snapshot?.project_key };
      pmName.setAttribute("aria-label", `View ${pmName.textContent} in Works`);
      pmName.onclick = () => {
        const current = exactPm(target);
        if (current) onOpenWork(current);
      };
    }
    const schedule = scheduleState();
    if (submittedSnapshot && (schedule.error || schedule.snapshot !== submittedSnapshot)) submittedSnapshot = null;
    const members = roster.members || [];
    const memberCount = members.length;
    if (rosterReady(roster) && !members.some(member => member.member_id === selectedId)) {
      setSelectedMember(members[0]?.member_id || null);
    }
    const selected = members.find(member => member.member_id === selectedId);
    element.querySelector(".roster-count").textContent = String(memberCount);
    element.querySelector(".roster-capacity-value").textContent = number(roster.capacity);
    const scale = Math.max(memberCount, roster.recommended_capacity || 0, roster.capacity || 0, 1) * 1.25;
    const bar = element.querySelector(".roster-capacity-bar"); bar.setAttribute("aria-valuemin", "0"); bar.setAttribute("aria-valuemax", String(scale)); bar.setAttribute("aria-valuenow", String(memberCount));
    element.querySelector(".roster-capacity-fill").style.width = `${memberCount / scale * 100}%`;
    const limit = element.querySelector(".roster-capacity-limit"); limit.hidden = !finite(roster.recommended_capacity); limit.style.left = `${(roster.recommended_capacity || 0) / scale * 100}%`;
    const reviewCount = renderReviews();
    element.querySelector(".roster-capacity-note").textContent = `Registered ${number(rosterReady(roster) ? members.length : null)} · Busy ${number(activity.count === null ? null : members.filter(member => liveWork(member)).length + reviewCount)} / Team ${memberCount} · Recommended capacity ${number(roster.recommended_capacity)}${finite(roster.recommended_capacity) && memberCount > roster.recommended_capacity ? " · Above recommended capacity" : ""}`;
    const error = element.querySelector(".roster-error"); error.textContent = roster.error || ""; error.hidden = !roster.error;
    const fixed = element.querySelector(".roster-fixed-pm"), workers = element.querySelector(".roster-workers");
    const memberIds = new Set(members.map(member => member.member_id));
    for (const [id, { row }] of memberRows) if (!memberIds.has(id)) { row.remove(); memberRows.delete(id); }
    const focusedRow = document.activeElement?.closest(".roster-row");
    for (const list of [fixed, workers]) {
      const rows = members.filter(member => configuredPm(member) === (list === fixed));
      list.hidden = !rows.length;
      let anchor = null;
      for (const [index, member] of [...rows.entries()].reverse()) {
        const row = memberRow(member, index, rows.length);
        if (row.parentElement !== list || (row !== focusedRow && row.nextElementSibling !== anchor)) list.insertBefore(row, anchor);
        anchor = row;
      }
    }
    if (removalId !== null) renderRemoval();
    renderDetail(selected); renderPast(roster.past_contributors || [], roster.past_complete);
    const ledger = view === "ledger";
    if (ledger) tab = "team";
    element.dataset.view = view;
    element.querySelector(".roster-heading h2").textContent = ledger ? "Agents" : "Agent history & plans";
    for (const node of element.querySelectorAll(".roster-detail > .roster-plans, .roster-detail > .roster-history")) node.dataset.projectOnly = "";
    for (const node of element.querySelectorAll("[data-project-only]")) node.hidden = ledger;
    historyPlansStore.update(state => state.members === members && state.schedule === schedule && state.rosterRevision === roster.revision ? state
      : { members, pmMemberIds: members.filter(holdsPmRole).map(member => member.member_id), rosterRevision: roster.revision, schedule });
    for (const button of element.querySelectorAll("[data-tab]")) { const active = button.dataset.tab === tab; button.setAttribute("aria-selected", String(active)); button.tabIndex = active ? 0 : -1; }
    element.querySelector(".roster-team").hidden = tab !== "team"; element.querySelector(".roster-past").hidden = tab !== "past";
    element.dataset.catalogVersion = String(catalog.version);
    syncRegistration();
    renderedRoster = roster; renderedActivity = activityPresentation(activity); renderedCatalog = catalog; renderedSchedule = schedule; renderedSwitch = switchState(); syncPreview();
  }
  for (const button of element.querySelectorAll('[data-action="add"]')) button.addEventListener("click", () => {
    nameTouched = true; syncRegistration();
    if (button.disabled) return;
    registeredDraft = { name: nameInput.value.trim(), ids: new Set(rosterModel.read().members.map(member => member.member_id)) };
    onAddMember(registeredDraft.name);
  });
  for (const input of [nameInput]) {
    input.addEventListener("compositionstart", () => { registrationComposing.add(input); syncRegistration(); });
    input.addEventListener("compositionend", () => { registrationComposing.delete(input); syncRegistration(); syncPreview(); });
    input.addEventListener("input", event => {
      if (input === nameInput) nameTouched = true;
      if (event.isComposing === true) registrationComposing.add(input);
      syncRegistration(); syncPreview();
    });
  }
  for (const button of element.querySelectorAll("[data-tab]")) {
    button.addEventListener("click", () => { tab = button.dataset.tab; sync(); });
    button.addEventListener("keydown", event => { if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return; event.preventDefault(); tab = event.key === "Home" ? "team" : event.key === "End" ? "past" : tab === "team" ? "past" : "team"; sync(); element.querySelector(`[data-tab="${tab}"]`).focus(); });
  }
  pmSettingsPanel?.mount(element.querySelector('[data-role="pm-project-operations"]'));
  sync();
  const unsubscribers = [rosterModel.subscribeFrame(state => state, value => { if (value !== renderedRoster) sync(); }), activityModel.subscribeFrame(activityPresentation, value => { if (value !== renderedActivity) sync(); }), windowCatalogModel.subscribeFrame(state => state.catalog, value => { if (value !== renderedCatalog) sync(); })];
  if (tuningController) unsubscribers.push(tuningController.model.subscribeFrame(state => state, sync));
  if (executionEnvironmentsModel) unsubscribers.push(executionEnvironmentsModel.subscribeFrame(state => state, sync));
  if (scheduleModel) unsubscribers.push(scheduleModel.subscribeFrame(state => state, value => { if (value !== renderedSchedule) { scheduleNotice = ""; sync(); } }));
  if (switchModel) unsubscribers.push(switchModel.subscribeFrame(state => state, value => { if (value !== renderedSwitch) sync(); }));
  return { element, sync, syncPreview, selectMember, selectReview, selectPm, openPmSettings, setPreviewHost, setView, get view() { return view; }, dispose() { if (disposed) return; toolNavigation?.unmount(); historyPlans.unmount(); pmSettingsPanel?.unmount(element.querySelector('[data-role="pm-project-operations"]')); for (const unsubscribe of unsubscribers) unsubscribe(); setPreviewHost(null); closeRemoval(); document.removeEventListener("keydown", removalEscape); removal.remove(); disposed = true; } };
}
