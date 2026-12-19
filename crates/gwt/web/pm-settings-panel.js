// SPEC-3431 FR-026 / FR-132 — shared Project Manager settings editor.
//
// Settings windows are independent DOM mounts over one controller snapshot.
// The controller owns every PM settings event so entry points and Settings
// rendering cannot grow separate mutation paths.

import { bindControlExplanations, setControlExplanation } from "./control-explanations.js";
import { createUiStateStore } from "./ui-state-store.js";
import { agentAvatar } from "./agent-avatar.js";

const DEFAULT_LOOP_INTERVAL_SECS = 60;
const MIN_LOOP_INTERVAL_SECS = 10;
const MAX_U64 = 18446744073709551615n;
// Issue #7728: the patrol has no switch of its own; it follows the project stop/start.
const PATROL_HELP =
  "The Project Manager patrol follows the project stop/start in Settings > Issues and the project list. The conversation stays available while the project is stopped.";
const AUTO_START_HELP =
  "Start the Project Manager automatically when a project opens. This setting applies to all projects.";
const LOOP_INTERVAL_HELP =
  "Default: 60 seconds. Minimum: 10 seconds. Changes apply to all projects on the next cycle without restarting the Project Manager.";
const PROFILE_HELP =
  "Agent, model, and effort changes apply after restart for all projects. Changing agents requires a new conversation.";
// Issue #8639: the reason every PM operation is disabled before the first pm_status.
const LOADING_REASON = "Available after the Project Manager status loads.";
const RESTART_CONFIRM =
  "Restart the Project Manager and resume the previous conversation?\n\n"
  + "If the configured agent cannot resume it, a new conversation will start.";
const RESTART_NEW_CONFIRM =
  "Restart the Project Manager with a new conversation?\n\nHistory is not carried over.";
function normalizedLoopInterval(value) {
  const decimal = String(value ?? "").trim();
  if (!/^\d+$/.test(decimal)) return String(DEFAULT_LOOP_INTERVAL_SECS);
  try {
    const interval = BigInt(decimal);
    return interval >= BigInt(MIN_LOOP_INTERVAL_SECS) && interval <= MAX_U64
      ? interval.toString()
      : String(DEFAULT_LOOP_INTERVAL_SECS);
  } catch {
    return String(DEFAULT_LOOP_INTERVAL_SECS);
  }
}

// Before the first pm_status, keep controls unavailable while exposing the
// effective interval default. This prevents edits from targeting an unknown
// project during hydration.
function emptyStatus() {
  return {
    // Issue #8639 AC-1: no pm_status yet. Loading, not unavailable.
    received: false,
    available: false,
    paused: false,
    autoStart: true,
    configuredAgentId: "",
    configuredModel: "",
    configuredReasoning: "",
    loopIntervalSecs: String(DEFAULT_LOOP_INTERVAL_SECS),
    runningAgentId: "",
    runningModel: "",
    runningReasoning: "",
    isRunning: false,
    agentOptions: [],
  };
}

function normalizeStatus(status) {
  const options = Array.isArray(status?.agent_options) ? status.agent_options : [];
  return {
    projectKey: status?.project_key,
    memberId: status?.configured_member_id,
    runningMemberId: status?.running_member_id,
    profileRevision: status?.profile_revision,
    available: status?.available !== false,
    paused: Boolean(status?.paused),
    autoStart: status?.auto_start !== false,
    configuredAgentId: String(status?.configured_agent_id ?? ""),
    configuredModel: String(status?.configured_model ?? ""),
    configuredReasoning: String(status?.configured_reasoning ?? ""),
    loopIntervalSecs: normalizedLoopInterval(
      status?.loop_interval_secs_decimal ?? status?.loop_interval_secs,
    ),
    runningAgentId: String(status?.running_agent_id ?? ""),
    runningModel: String(status?.running_model ?? ""),
    runningReasoning: String(status?.running_reasoning ?? ""),
    isRunning: Boolean(status?.is_running),
    // #4486 AC-7: a start refusal a Restart cannot clear. Absent means the
    // button is worth offering.
    startBlock: status?.start_block
      ? {
          kind: String(status.start_block.kind ?? ""),
          reason: String(status.start_block.reason ?? ""),
          requiredOperation: String(status.start_block.required_operation ?? ""),
          observedAt: String(status.start_block.observed_at ?? ""),
          // Trust the payload rather than re-deriving from `kind`: the backend
          // owns which refusals are permanent, and a panel that guesses would
          // silently disagree the first time a transient variant is added.
          restartClearsIt: Boolean(status.start_block.restart_clears_it),
        }
      : null,
    agentOptions: options
      .filter((option) => option && option.id)
      .map((option) => ({
        id: String(option.id),
        name: String(option.name ?? option.id),
      })),
  };
}

function agentLabel(state, agentId) {
  if (!agentId) return "";
  const match = state.agentOptions.find((option) => option.id === agentId);
  return match ? match.name : agentId;
}

// Issue #8511: the one Project Manager state, decided from pm_status alone.
// Agents and the rail PM dot both read it, so they never disagree.
function pmStateOf(state) {
  if (state?.received === false) return { kind: "loading", text: "Loading Project Manager status…" };
  if (!state?.available) return { kind: "unavailable", text: "Project Manager unavailable for this project." };
  if (state.isRunning) return { kind: "running", text: "Running" };
  const block = state.startBlock;
  if (block && !block.restartClearsIt) {
    return { kind: "blocked", text: `The Project Manager cannot start: ${block.reason}. `
      + `Restarting will not clear this. ${block.requiredOperation}` };
  }
  if (block) return { kind: "stopped", text: `The Project Manager is not running: ${block.reason}. ${block.requiredOperation}` };
  return { kind: "stopped", text: "Not running" };
}

function projectState(state, monitor, execution) {
  const pm = pmStateOf(state);
  const stopped = state.paused || ["stopped", "stopping"].includes(execution?.effective_state);
  const patrol = pm.kind !== "running" ? ""
    : stopped ? "Autonomous loop stopped with the project"
    : monitor?.enabled === false ? "Issues monitoring stopped"
    : execution?.degraded || execution?.effective_state === "unknown" ? "Project status unavailable"
    : "Autonomous loop active";
  return { ...pm, patrol };
}

export function projectManagerState(status, monitor, execution) {
  const own = status?.available === true;
  return projectState(own ? normalizeStatus(status) : { available: false }, monitor, execution);
}

export function createPmSettingsPanel({ document, send, confirm, scheduleFrame, projectKey, createProjectAutonomyControl, projectName = () => "", onOpenMember = () => {}, onOpenAgents = () => {}, onRender = () => {}, onNavigateProject = () => {} } = {}) {
  if (!document) throw new TypeError("createPmSettingsPanel requires a document");
  const dispatch = typeof send === "function" ? send : () => {};
  const ask = typeof confirm === "function"
    ? confirm
    : (message) => Boolean(document.defaultView?.confirm?.(message));

  const model = createUiStateStore(emptyStatus(), { scheduleFrame });
  // Issue #7646 AC-6 (A-26): the PM the ledger designates for this project,
  // the same one the footer names.
  const pmMember = createUiStateStore({ name: "", avatar: null, known: false }, { scheduleFrame });
  const canEdit = () => { const state = model.read(); return state.available && !!projectKey && state.projectKey === projectKey; };
  const mounts = new Map();
  const boundDocuments = new Set();
  let nextErrorId = 0;
  let monitorStatus = null, executionStatus = null;
  let repairView = null;

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function releaseMount(container) {
    const view = mounts.get(container);
    if (repairView === view) repairView = null;
    view?.drain?.unmount();
    view?.unsubscribe?.();
    view?.explanations.dispose();
    mounts.delete(container);
  }

  // Show the same overdue targets and confirmation as Settings, without
  // introducing another general Stop / Start switch on Agents.
  function renderDrain(view) {
    const status = monitorStatus;
    if (!createProjectAutonomyControl || !canEdit() || !model.read().paused
      || status?.enabled !== false || !status.drain || !(status.active_count > 0)) {
      view.drain?.unmount();
      view.drain = null;
      view.drainHost.replaceChildren();
      view.drainHost.hidden = true;
      return;
    }
    if (!view.drain) {
      view.drain = createProjectAutonomyControl({ document, projectTitle: projectName,
        send: (running, force_stop) => {
          if (!force_stop || running || !canEdit() || !view.drain) return "unavailable";
          return dispatch({ kind: "set_project_autonomy", running, force_stop });
        } });
      view.drainHost.replaceChildren(view.drain.element);
    }
    view.drainHost.hidden = false;
    view.drain.update({ monitor_enabled: false, pm_paused: true, active_agents: status.active_count, drain: status.drain });
  }

  function closeRepair() {
    if (!repairView) return;
    repairView.repairBody.replaceChildren();
    repairView.repairBody.hidden = true;
    repairView = null;
  }

  function applyRepair(event) {
    if (!repairView || event?.project_key !== projectKey) return;
    if (event.saved) return closeRepair();
    const { repairBody } = repairView;
    repairBody.replaceChildren();
    const note = el("p", "settings-status", event.error || event.reason || "No invalid registration for this project.");
    note.setAttribute("role", event.error ? "alert" : "status");
    repairBody.append(note);
    if (event.error || !event.revision) return;
    const save = sessionId => {
      if (repairView?.repairBody !== repairBody || !repairBody.isConnected || model.read().repairProjectKey !== projectKey) return;
      const action = sessionId ? `Register Session ${sessionId} as Project Manager` : "Unlink the invalid PM registration";
      if (!ask(`${action} for ${projectName() || projectKey}?\n\nSaved Sessions and other projects will be preserved.`)) return;
      repairBody.replaceChildren(el("p", "settings-status", "Saving registration…"));
      if (dispatch({ kind: "repair_pm_registration", project_key: projectKey, revision: event.revision, session_id: sessionId }) === "unavailable") {
        repairBody.textContent = "Disconnected. Reopen Repair PM registration after reconnecting.";
      }
    };
    if (event.reason) {
      const unlink = el("button", "wizard-button", "Unlink invalid registration");
      unlink.type = "button";
      unlink.dataset.role = "pm-repair-unlink";
      unlink.addEventListener("click", () => save(null));
      repairBody.append(unlink);
    }
    if (event.candidates?.length) {
      const label = el("label", "pm-repair-candidates", "Verified Sessions for this project");
      const select = el("select", "settings-select");
      select.dataset.role = "pm-repair-session";
      select.append(newOption("", "Choose a Session…"));
      for (const candidate of event.candidates) {
        select.append(newOption(candidate.session_id, `${candidate.agent_id} · ${candidate.created_at} · ${candidate.session_id}`));
      }
      const register = el("button", "wizard-button", "Register selected Session");
      register.type = "button";
      register.dataset.role = "pm-repair-register";
      register.disabled = true;
      select.addEventListener("change", () => { register.disabled = !select.value; });
      register.addEventListener("click", () => { if (!register.disabled && select.value) save(select.value); });
      label.append(select);
      repairBody.append(label, register);
    } else {
      repairBody.append(el("p", "settings-help", "No eligible Sessions. To start over, use Restart with New Conversation."));
    }
    const cancel = el("button", "text-button", "Cancel");
    cancel.type = "button";
    cancel.addEventListener("click", closeRepair);
    repairBody.append(cancel);
  }

  function newOption(value, text) {
    const option = el("option", "", text);
    option.value = value;
    return option;
  }

  function pruneDetachedMounts() {
    for (const container of mounts.keys()) {
      if (!container.isConnected) {
        releaseMount(container);
      }
    }
  }

  // Prune before notifying mounted views. Initial mount rendering also works
  // while Settings is still building its detached DOM.
  model.subscribe(state => state, pruneDetachedMounts);

  function renderPmMember(view, member) {
    const avatar = agentAvatar(member);
    if (avatar.imageUrl) {
      const image = document.createElement("img"); image.className = "agent-avatar-image"; image.alt = ""; image.src = avatar.imageUrl;
      view.watchingAvatar.replaceChildren(image);
    } else view.watchingAvatar.textContent = avatar.glyph;
    view.watchingAvatar.hidden = !member.name;
    view.watchingName.textContent = member.name
      ? `${member.name} is this device's Project Manager.`
      : member.known ? "To create a Project Manager, open First-run setup in Settings." : "";
  }

  // Issue status and project execution events must not reset an interval
  // being edited or dismiss its validation message.
  function renderPatrol(view, patrol) {
    view.autonomyStatus.hidden = !patrol;
    view.autonomyStatus.textContent = patrol;
    setControlExplanation(view.autonomyStatus,
      `${patrol}. ${PATROL_HELP}`, "pm-autonomy-status");
  }

  function updatePatrol() {
    const { patrol } = projectState(model.read(), monitorStatus, executionStatus);
    for (const view of mounts.values()) {
      if (view.autonomyStatus.textContent === patrol) continue;
      renderPatrol(view, patrol);
      view.explanations.refresh();
      onRender();
    }
  }

  function renderView(view, state) {
    view.heading.textContent = `Project Manager · ${projectName() || projectKey || "Unknown project"}`;
    const runningName = agentLabel(state, state.runningAgentId);
    const runningProfile = [runningName];
    if (state.runningModel) runningProfile.push(`Model: ${state.runningModel}`);
    if (state.runningReasoning) {
      runningProfile.push(`Effort: ${state.runningReasoning}`);
    }
    const pmState = projectState(state, monitorStatus, executionStatus);
    view.runningLine.dataset.pmState = pmState.kind;
    view.runningLine.textContent = pmState.kind === "running" && runningName
      ? `Running as: ${runningProfile.join(" · ")}`
      : pmState.text;
    renderPatrol(view, pmState.patrol);
    renderDrain(view);

    const differentMember = state.memberId && state.runningMemberId && state.memberId !== state.runningMemberId;
    view.pendingChip.textContent = differentMember
      ? "This conversation stays with its original agent. Use Restart with New Conversation to switch to the dedicated Project Manager."
      : "Pending profile change — restart to apply.";
    view.pendingChip.hidden = !(
      state.isRunning
      && state.runningAgentId !== ""
      && state.configuredAgentId !== ""
      && (
        differentMember
        || state.configuredAgentId !== state.runningAgentId
        || (state.configuredModel !== "" && state.configuredModel !== state.runningModel)
        || (state.configuredReasoning !== "" && state.configuredReasoning !== state.runningReasoning)
      )
    );

    const foreign = state.foreignProjectKey;
    view.repair.disabled = !projectKey || state.repairProjectKey !== projectKey;
    if (view.repair.disabled) closeRepair();
    // Issue #8513: the saved profile is shown once, in the PM member details
    // (the shared tuning target). This line only guides recovery when it is unknown.
    const profileKnown = state.available && state.profileRevision && state.configuredAgentId;
    view.profileStatus.hidden = Boolean(profileKnown);
    view.profileStatus.textContent = profileKnown ? ""
      : "Saved profile unavailable. Use Reload profile in the Project Manager's member details; any Agents draft is retained.";
    view.openMember.disabled = !canEdit() || !state.memberId;
    view.navigate.hidden = !foreign; view.navigate.disabled = !foreign; view.navigate.textContent = foreign ? `Open project ${state.foreignProjectKey}` : "";
    view.navigate.onclick = () => onNavigateProject(state.foreignProjectKey);
    if (state.available) {
      view.intervalInput.value = String(state.loopIntervalSecs);
      view.autoStartInput.checked = state.autoStart;
    }
    for (const control of [
      view.intervalInput,
      view.autoStartInput,
      view.restart,
      view.restartNew,
    ]) {
      control.disabled = !canEdit();
    }
    // #4486 AC-7: when the PM is held back by something a Restart cannot
    // clear, the state line says so and names the operation that can. Leaving
    // the button live invites people to press it repeatedly while nothing changes.
    if (pmState.kind === "blocked") {
      view.restart.disabled = true;
      view.restartNew.disabled = !canEdit() || state.startBlock.kind !== "registration_review";
    }
    // Issue #8639 AC-1: until the first pm_status, every operation is disabled
    // and says it is waiting for the status rather than leaving it unexplained.
    const loading = pmState.kind === "loading";
    for (const [control, text, key] of [
      [view.restart, RESTART_CONFIRM, "pm-restart"],
      [view.restartNew, RESTART_NEW_CONFIRM, "pm-restart-new"],
      [view.repair, null, "pm-repair"],
      [view.openMember, null, "pm-open-member"],
    ]) {
      if (loading) setControlExplanation(control, LOADING_REASON, key);
      else if (text) setControlExplanation(control, text, key);
      else clearControlExplanation(control);
    }
    view.intervalError.hidden = true;
    view.intervalError.textContent = "";
    view.intervalInput.setAttribute("aria-invalid", "false");
    view.explanations.refresh();
    onRender();
  }

  function clearControlExplanation(control) {
    delete control.dataset.issueExplanation;
    delete control.dataset.issueExplanationKey;
    control.removeAttribute("aria-description");
  }

  function setIntervalError(view, message) {
    view.intervalError.textContent = message;
    view.intervalError.dataset.kind = "error";
    view.intervalError.hidden = false;
    view.intervalInput.setAttribute("aria-invalid", "true");
  }

  function sendLoopInterval(view) {
    const state = model.read();
    if (!canEdit()) return;
    const decimal = view.intervalInput.value.trim();
    if (!/^\d+$/.test(decimal)) {
      setIntervalError(view, "Enter a whole number of seconds.");
      return;
    }
    const interval = BigInt(decimal);
    if (interval < BigInt(MIN_LOOP_INTERVAL_SECS)) {
      setIntervalError(view, "Loop interval must be at least 10 seconds.");
      return;
    }
    if (interval > MAX_U64) {
      setIntervalError(view, "Loop interval exceeds the supported range.");
      return;
    }
    view.intervalError.hidden = true;
    view.intervalError.textContent = "";
    view.intervalInput.setAttribute("aria-invalid", "false");
    dispatch({
      kind: "set_pm_loop_interval",
      loop_interval_secs: interval <= BigInt(Number.MAX_SAFE_INTEGER)
        ? Number(interval)
        : interval.toString(),
    });
  }

  function build(container) {
    container.replaceChildren();

    const section = el("div", "settings-section");
    const heading = el("h3", "settings-section-heading");
    section.appendChild(heading);

    const watching = el("div", "settings-field pm-watching");
    watching.dataset.role = "pm-watching";
    const watchingAvatar = el("span", "roster-avatar");
    watchingAvatar.setAttribute("aria-hidden", "true");
    const watchingText = el("div");
    watchingText.appendChild(el("span", "settings-label", "Project Manager for this project"));
    const watchingName = el("p", "settings-help");
    watchingText.appendChild(watchingName);
    watching.append(watchingAvatar, watchingText);
    section.appendChild(watching);

    const runningLine = el("p", "settings-status");
    runningLine.dataset.role = "pm-running-as";
    section.appendChild(runningLine);

    const autonomyStatus = el("p", "settings-status");
    autonomyStatus.dataset.role = "pm-autonomy-status";
    autonomyStatus.setAttribute("role", "status");
    autonomyStatus.setAttribute("aria-live", "polite");
    section.appendChild(autonomyStatus);
    section.appendChild(el("p", "settings-help", PATROL_HELP));

    // Issue #8511: Restart sits with the PM state, above everything else.
    const restart = el("button", "wizard-button", "Restart Project Manager");
    restart.type = "button";
    restart.dataset.role = "pm-restart";
    section.appendChild(restart);
    const restartNew = el("button", "wizard-button", "Restart with New Conversation");
    restartNew.type = "button";
    restartNew.dataset.role = "pm-restart-new";
    section.appendChild(restartNew);
    const repair = el("button", "wizard-button", "Repair PM registration");
    repair.type = "button";
    repair.dataset.role = "pm-repair";
    const repairBody = el("div", "pm-repair-options");
    const drainHost = el("div");
    repairBody.hidden = drainHost.hidden = true;
    section.append(repair, repairBody, drainHost);

    const pendingChip = el(
      "p",
      "settings-status",
      "",
    );
    pendingChip.dataset.role = "pm-pending-chip";
    pendingChip.hidden = true;
    section.appendChild(pendingChip);

    const navigate = el("button", "wizard-button"); navigate.type = "button"; navigate.hidden = true; section.append(navigate);
    const profileStatus = el("p", "settings-status"); profileStatus.dataset.role = "pm-configured-profile"; profileStatus.setAttribute("role", "status"); section.append(profileStatus);
    const openMember = el("button", "wizard-button", "Edit member in Agents"); openMember.type = "button"; openMember.dataset.role = "pm-open-member";
    openMember.addEventListener("click", () => { if (canEdit() && model.read().memberId) onOpenMember(model.read().memberId); }); section.append(openMember);
    section.appendChild(el("p", "settings-help", PROFILE_HELP));

    const intervalField = el("label", "settings-field");
    intervalField.appendChild(el("span", "settings-label", "Loop interval (seconds)"));
    const intervalInput = el("input", "settings-input");
    intervalInput.type = "number";
    intervalInput.min = String(MIN_LOOP_INTERVAL_SECS);
    intervalInput.step = "1";
    intervalInput.dataset.role = "pm-loop-interval";
    intervalInput.setAttribute("aria-invalid", "false");
    intervalField.appendChild(intervalInput);
    section.appendChild(intervalField);
    section.appendChild(el("p", "settings-help", LOOP_INTERVAL_HELP));

    const intervalError = el("p", "settings-status");
    intervalError.dataset.role = "pm-loop-interval-error";
    intervalError.dataset.kind = "error";
    intervalError.id = `pm-loop-interval-error-${++nextErrorId}`;
    intervalError.setAttribute("role", "alert");
    intervalError.setAttribute("aria-live", "polite");
    intervalError.hidden = true;
    intervalInput.setAttribute("aria-describedby", intervalError.id);
    section.appendChild(intervalError);

    const autoField = el("label", "settings-checkbox-label");
    const autoStartInput = el("input", "settings-checkbox");
    autoStartInput.type = "checkbox";
    autoStartInput.dataset.role = "pm-auto-start";
    autoField.appendChild(autoStartInput);
    autoField.appendChild(el("span", "", "Auto start when a project opens"));
    // A preference for the next open, kept apart from the current state above.
    section.appendChild(el("span", "settings-label", "When a project opens"));
    section.appendChild(autoField);
    section.appendChild(el("p", "settings-help", AUTO_START_HELP));

    container.appendChild(section);

    for (const [control, text, key] of [
      [runningLine, "The agent, model and effort of the current Project Manager session. Saved profile changes apply after restart.", "pm-running-as"],
      [pendingChip, PROFILE_HELP, "pm-pending-chip"],
      [intervalInput, LOOP_INTERVAL_HELP, "pm-loop-interval"],
      [autoStartInput, AUTO_START_HELP, "pm-auto-start"],
      [restart, RESTART_CONFIRM, "pm-restart"],
      [restartNew, RESTART_NEW_CONFIRM, "pm-restart-new"],
    ]) setControlExplanation(control, text, key);
    const explanations = bindControlExplanations({ document, root: container, id: `pm-control-explanation-${intervalError.id}` });

    const view = {
      repair, repairBody, drainHost,
      heading, navigate, profileStatus, openMember, watchingAvatar, watchingName,
      autoStartInput,
      autonomyStatus,
      explanations,
      intervalError,
      intervalInput,
      pendingChip,
      restart,
      restartNew,
      runningLine,
    };

    repair.addEventListener("click", () => {
      if (!projectKey || model.read().foreignProjectKey) return;
      closeRepair();
      repairView = view;
      repairBody.hidden = false;
      repairBody.append(el("p", "settings-status", "Checking PM registration…"));
      dispatch({ kind: "get_pm_repair", project_key: projectKey });
    });

    intervalInput.addEventListener("change", () => sendLoopInterval(view));
    autoStartInput.addEventListener("change", () => {
      if (!canEdit()) return;
      dispatch({
        kind: "set_pm_auto_start",
        enabled: Boolean(autoStartInput.checked),
      });
    });
    function restartPm(newConversation) {
      const state = model.read();
      if (!canEdit()) return;
      // Guard the action as well as the control: a stale render or a
      // programmatic click must not spend a restart on a block it cannot clear.
      const review = newConversation && state.startBlock?.kind === "registration_review";
      if (state.startBlock && !state.startBlock.restartClearsIt && !review) return;
      const question = newConversation ? RESTART_NEW_CONFIRM : RESTART_CONFIRM;
      if (!ask(review ? question + "\nThe unverified registration will stay in the migration backup." : question)) return;
      dispatch(newConversation
        ? { kind: "restart_pm_agent", new_conversation: true }
        : { kind: "restart_pm_agent" });
    }
    restart.addEventListener("click", () => restartPm(false));
    restartNew.addEventListener("click", () => restartPm(true));

    return view;
  }

  function openSettings() {
    onOpenAgents(model.read().memberId);
  }

  function applyPmSettingsReceiveEvent(status) {
    const interval = status?.loop_interval_secs_decimal ?? status?.loop_interval_secs;
    const decimal = String(interval ?? "").trim();
    let validInterval = false;
    try { validInterval = /^\d+$/.test(decimal) && BigInt(decimal) >= BigInt(MIN_LOOP_INTERVAL_SECS) && BigInt(decimal) <= MAX_U64; } catch {}
    const own = !!projectKey && status?.project_key === projectKey && status.available === true
      && typeof status.paused === "boolean" && typeof status.auto_start === "boolean" && validInterval;
    model.update(previous => {
      if (!own) return { ...previous, received: true, available: false, repairProjectKey: status?.project_key,
        foreignProjectKey: status?.project_key && status.project_key !== projectKey ? status.project_key : null };
      const next = normalizeStatus(status);
      return { ...next, received: true, repairProjectKey: status.project_key, foreignProjectKey: null };
    });
  }

  return {
    openAgents: openSettings,
    mount(container) {
      if (!container) {
        throw new TypeError("pmSettingsPanel.mount requires a container");
      }
      pruneDetachedMounts();
      releaseMount(container);
      const view = build(container);
      mounts.set(container, view);
      const subscriptions = [model.subscribeFrame(state => state, state => renderView(view, state)),
        pmMember.subscribeFrame(state => state, member => renderPmMember(view, member))];
      view.unsubscribe = () => subscriptions.forEach(unsubscribe => unsubscribe());
      return this;
    },
    unmount(container) {
      releaseMount(container);
      return this;
    },
    applyStatus: applyPmSettingsReceiveEvent,
    applyRepair,
    applyMonitorStatus(status) {
      monitorStatus = status;
      for (const view of mounts.values()) renderDrain(view);
      updatePatrol();
    },
    applyExecutionStatus(status) {
      executionStatus = status;
      updatePatrol();
    },
    // Issue #8639 AC-2: `known` says the roster has arrived, so an empty name
    // means "no PM" rather than "not loaded yet".
    setPmMember({ name = "", avatar = null, known = false } = {}) {
      pmMember.update(() => ({ name: String(name || "").trim(), avatar: avatar || null, known: Boolean(known) }));
    },
    bindEntryPoints({ document: entryDocument = document } = {}) {
      if (!entryDocument || boundDocuments.has(entryDocument)) return this;
      boundDocuments.add(entryDocument);

      entryDocument
        .getElementById("op-pm-settings-button")
        ?.addEventListener("click", (event) => {
          event.preventDefault();
          event.stopPropagation();
          openSettings(entryDocument);
        });
      entryDocument.addEventListener("op:command", (event) => {
        if (event.detail?.id !== "pm-settings") return;
        openSettings(entryDocument);
      });
      return this;
    },
  };
}
