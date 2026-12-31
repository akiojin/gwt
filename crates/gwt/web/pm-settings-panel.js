// SPEC-3431 FR-026 / FR-132 — shared Project Manager settings editor.
//
// Settings windows are independent DOM mounts over one controller snapshot.
// The controller owns every PM settings event so entry points and Settings
// rendering cannot grow separate mutation paths.

import { reasoningName } from "./agent-avatar.js";
import { bindControlExplanations } from "./control-explanations.js";
import { projectOperationStatus } from "./project-page-metadata.js";
import { createUiStateStore } from "./ui-state-store.js";
import { mountIsland } from "./react/islands.js";
import { formatObservedTime, shortIdentifier } from "./time-format.js";
import { say, said } from "./say.js";

const DEFAULT_LOOP_INTERVAL_SECS = 60;
const MIN_LOOP_INTERVAL_SECS = 10;
const MAX_U64 = 18446744073709551615n;
// Issue #7728: the patrol has no switch of its own; it follows the project stop/start.
const PATROL_HELP =
  say`The Project Manager patrol follows the project stop/start in Project settings and the project list. The conversation stays available while the project is stopped.`;
const AUTO_START_HELP =
  say`Start the Project Manager automatically when a project opens. This applies to all projects.`;
const LOOP_INTERVAL_HELP =
  say`How often it looks for tasks that stopped or finished, while a project is not stopped. Minimum: 10 seconds. Default: 60 seconds.`;
const RUNNING_HELP = say`The tool, model and effort of the conversation that runs now.`;
const PENDING_HELP = say`This conversation keeps the tool, model and effort it started with. If the tool changed, start over with a new conversation.`;
// Issue #8639: the reason every PM operation is disabled before the first pm_status.
const LOADING_REASON = say`Available after the Project Manager status loads.`;
const RESTART_CONFIRM =
  say`Restart the Project Manager and resume the previous conversation?\n\nIf the configured agent cannot resume it, a new conversation will start.`;
const RESTART_NEW_CONFIRM =
  say`Restart the Project Manager with a new conversation?\n\nHistory is not carried over.`;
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
    isStarting: false,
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
    isStarting: status?.is_starting === true,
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
// Project and Monitor state affect patrol, never the resident PM process.
function pmStateOf(state) {
  if (state?.received === false) return { kind: "loading", text: say`Loading Project Manager status…` };
  if (!state?.available) return { kind: "unavailable", text: say`Project Manager unavailable for this project.` };
  if (state.isRunning) return { kind: "running", text: say`Running` };
  // The reason may be a whole sentence with its own full stop.
  const block = state.startBlock && { ...state.startBlock, reason: said(String(state.startBlock.reason || "")).replace(/[.。]$/, ""),
    requiredOperation: said(state.startBlock.requiredOperation) };
  if (block && !block.restartClearsIt) {
    return { kind: "blocked", text: `${say`The Project Manager cannot start: ${block.reason}. Restarting will not clear this.`} ${block.requiredOperation}` };
  }
  if (block) return { kind: "stopped", text: `${say`The Project Manager is not running: ${block.reason}.`} ${block.requiredOperation}` };
  if (state.isStarting) return { kind: "starting", text: say`Starting` };
  return { kind: "stopped", text: say`Not running` };
}

function projectState(state, monitor, execution) {
  return projectOperationStatus(pmStateOf(state), Boolean(state.available && state.paused), monitor, execution);
}

export function projectManagerState(status, monitor, execution) {
  const own = status?.available === true;
  return projectState(own ? normalizeStatus(status) : { available: false }, monitor, execution);
}

export function createPmSettingsPanel({ document, send, confirm, scheduleFrame, projectKey, createProjectAutonomyControl, projectName = () => "", onOpenSettings = () => {}, onOpenAccounts = () => {}, onOpenTerminal = () => {}, onNavigateProject = () => {} } = {}) {
  if (!document) throw new TypeError("createPmSettingsPanel requires a document");
  const dispatch = typeof send === "function" ? send : () => {};
  const ask = confirm;

  const model = createUiStateStore(emptyStatus(), { scheduleFrame });
  const canEdit = () => { const state = model.read(); return state.available && !!projectKey && state.projectKey === projectKey; };
  const mounts = new Map();
  const boundDocuments = new Set();
  let nextErrorId = 0;
  let monitorStatus = null, executionStatus = null;
  // The Project Manager's terminal, and what it waits for there.
  let terminal = { windowId: "", waiting: "" };
  // Publish one immutable snapshot, even before a settings view is mounted.
  const projection = createUiStateStore(projectState(model.read(), null, null), { scheduleFrame });
  function publishStatus() {
    const next = projectState(model.read(), monitorStatus, executionStatus);
    projection.update(previous => JSON.stringify(previous) === JSON.stringify(next) ? previous : next);
  }
  model.subscribe(state => state, publishStatus);
  let repairView = null;

  function paint(view) {
    if (view.island) view.island.update(view.props);
    else view.island = mountIsland("pm-settings", view.container, view.props);
    view.explanations.refresh();
  }

  function releaseMount(container) {
    const view = mounts.get(container);
    if (repairView === view) repairView = null;
    view?.drain?.unmount();
    view?.unsubscribe?.();
    view?.explanations.dispose();
    view?.island?.unmount();
    mounts.delete(container);
  }

  // Show the same overdue targets and confirmation as Settings, without
  // introducing another general Stop / Start switch here.
  function renderDrain(view) {
    const status = monitorStatus;
    if (!createProjectAutonomyControl || !canEdit() || !model.read().paused
      || status?.enabled !== false || !status.drain || !(status.active_count > 0)) {
      view.drain?.unmount();
      view.drain = null;
      view.props.drain = null;
      return;
    }
    if (!view.drain) {
      view.drain = createProjectAutonomyControl({ document, projectTitle: projectName,
        send: (running, force_stop) => {
          if (!force_stop || running || !canEdit() || !view.drain) return "unavailable";
          return dispatch({ kind: "set_project_autonomy", running, force_stop });
        } });
      view.props.drain = view.drain.element;
    }
    view.drain.update({ monitor_enabled: false, pm_paused: true, active_agents: status.active_count, drain: status.drain, snapshot: status });
  }

  function showRepair(view, props) {
    view.props.repair = props ? { receipt: view.receipt, props } : null;
    paint(view);
  }

  function closeRepair() {
    if (!repairView) return;
    const view = repairView;
    repairView = null;
    showRepair(view, null);
  }

  function setRestartError(message) {
    model.update(state => ({ ...state, restartError: message }));
  }

  function applyRepair(event) {
    if (!repairView || event?.project_key !== projectKey) return;
    if (event.saved) {
      setRestartError(null);
      return closeRepair();
    }
    const view = repairView;
    // A new receipt invalidates the previous selection even at the same revision.
    const key = ++view.receipt;
    const candidates = (event.candidates ?? []).map(({ session_id, agent_id, created_at }, index) => {
      const time = formatObservedTime(created_at);
      const id = shortIdentifier(session_id);
      // A receipt-local number distinguishes even identical agents, times and ID prefixes.
      const label = `${index + 1}. ${agent_id} · ${id.text} · ${time.text}`;
      return { id: session_id, label, title: [id.title, time.title].filter(Boolean).join(" · ") };
    });
    const current = () => repairView === view && view.receipt === key && view.container.isConnected
      && model.read().repairProjectKey === projectKey;
    const save = async sessionId => {
      if (!current()) return;
      const candidate = candidates.find(item => item.id === sessionId);
      if (sessionId !== null && !candidate) return;
      const project = projectName() || projectKey;
      const agreed = await ask(candidate ? say`Register Session ${candidate.label} as Project Manager for ${project}?\nSaved sessions and other projects stay.`
        : say`Unlink the invalid PM registration for ${project}?\nSaved sessions and other projects stay.`,
        { title: say`Repair the PM`, action: candidate ? say`Register` : say`Unlink`, danger: !candidate });
      if (!agreed || !current()) return;
      showRepair(view, { message: say`Saving registration…` });
      if (dispatch({ kind: "repair_pm_registration", project_key: projectKey, revision: event.revision, session_id: sessionId }) === "unavailable") {
        showRepair(view, { message: say`Disconnected. Press Choose again after reconnecting.`, error: true });
      }
    };
    showRepair(view, {
      message: said(event.error || event.reason) || say`No invalid registration for this project.`,
      error: Boolean(event.error),
      allowUnlink: Boolean(event.reason),
      candidates,
      onSave: !event.error && event.revision ? save : null,
      onCancel: closeRepair,
    });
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

  // Patrol and roster notifications do not commit or reset an interval draft.
  function updatePatrol() {
    publishStatus();
    for (const view of mounts.values()) {
      const previous = view.props.pmState;
      const next = projection.read();
      const drain = view.props.drain;
      renderDrain(view);
      if (previous === next && drain === view.props.drain) continue;
      view.props.pmState = next;
      paint(view);
    }
  }

  function renderView(view, state) {
    const name = agentLabel(state, state.runningAgentId);
    const profile = [name];
    if (state.runningModel) profile.push(say`Model: ${state.runningModel}`);
    if (state.runningReasoning) profile.push(say`Reasoning: ${reasoningName(state.runningReasoning)}`);
    const pmState = projection.read();
    const repairEnabled = Boolean(projectKey && state.repairProjectKey === projectKey);
    if (!repairEnabled && repairView === view) {
      repairView = null;
      view.props.repair = null;
    }
    Object.assign(view.props, {
      state, pmState, repairEnabled, terminal, editable: canEdit(), error: "",
      heading: say`Project Manager · ${projectName() || projectKey || say`Unknown project`}`,
      running: pmState.kind === "running" && name ? say`Running as: ${profile.join(" · ")}` : pmState.text,
    });
    renderDrain(view);
    paint(view);
  }

  function setIntervalError(view, message) {
    view.props.error = message;
    paint(view);
  }

  function sendLoopInterval(view, value) {
    if (!canEdit()) return;
    const decimal = value.trim();
    if (!/^\d+$/.test(decimal)) {
      setIntervalError(view, say`Enter a whole number of seconds.`);
      return;
    }
    const interval = BigInt(decimal);
    if (interval < BigInt(MIN_LOOP_INTERVAL_SECS)) {
      setIntervalError(view, say`Enter 10 seconds or more.`);
      return;
    }
    if (interval > MAX_U64) {
      setIntervalError(view, say`This number is too large.`);
      return;
    }
    setIntervalError(view, "");
    dispatch({
      kind: "set_pm_loop_interval",
      loop_interval_secs: interval <= BigInt(Number.MAX_SAFE_INTEGER)
        ? Number(interval)
        : interval.toString(),
    });
  }

  function build(container) {
    const errorId = `pm-loop-interval-error-${++nextErrorId}`;
    const view = {
      container,
      explanations: bindControlExplanations({ document, root: container, id: `pm-control-explanation-${errorId}` }),
      receipt: 0,
      props: {
        errorId,
        help: {
          patrol: PATROL_HELP, autoStart: AUTO_START_HELP, interval: LOOP_INTERVAL_HELP,
          minimum: MIN_LOOP_INTERVAL_SECS, running: RUNNING_HELP, pending: PENDING_HELP, loading: LOADING_REASON,
          restart: RESTART_CONFIRM, restartNew: RESTART_NEW_CONFIRM,
        },
        onRestart: restartPm,
        onInterval: value => sendLoopInterval(view, value),
        onAutoStart(enabled) {
          if (canEdit()) dispatch({ kind: "set_pm_auto_start", enabled });
        },
        onNavigate: onNavigateProject,
        onOpenTerminal: () => { if (terminal.windowId) onOpenTerminal(terminal.windowId); },
        onOpenAccounts,
        onRepair() {
          if (!projectKey || model.read().repairProjectKey !== projectKey) return;
          closeRepair();
          repairView = view;
          showRepair(view, { message: say`Checking PM registration…` });
          if (dispatch({ kind: "get_pm_repair", project_key: projectKey }) === "unavailable") {
            showRepair(view, { message: say`Disconnected. Press Choose again after reconnecting.`, error: true });
          }
        },
      },
    };
    // Guard the action as well as the control: a stale render or a
    // programmatic click must not spend a restart on a block it cannot clear.
    function canRestart(newConversation) {
      const { startBlock } = model.read();
      return canEdit() && (!startBlock || startBlock.restartClearsIt || newConversation && startBlock.kind === "registration_review");
    }
    async function restartPm(newConversation) {
      if (!canRestart(newConversation)) return;
      const review = newConversation && model.read().startBlock?.kind === "registration_review";
      const question = newConversation ? RESTART_NEW_CONFIRM : RESTART_CONFIRM;
      const agreed = await ask(review ? `${question}\n${say`The unverified registration will stay in the migration backup.`}` : question,
        { title: say`Restart the PM`, action: newConversation ? say`Start over` : say`Restart`, danger: Boolean(newConversation) });
      // The state can have changed while the question was open.
      if (!agreed || !canRestart(newConversation)) return;
      const result = dispatch(newConversation
        ? { kind: "restart_pm_agent", new_conversation: true }
        : { kind: "restart_pm_agent" });
      setRestartError(result === "unavailable"
        ? say`Restart was not sent. Reconnect and try again.` : null);
    }
    return view;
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
      return { ...next, restartError: previous.restartError, received: true, repairProjectKey: status.project_key, foreignProjectKey: null };
    });
  }

  return {
    subscribeProjectStatus: listener => projection.subscribe(state => state, listener),
    mount(container) {
      if (!container) {
        throw new TypeError("pmSettingsPanel.mount requires a container");
      }
      pruneDetachedMounts();
      releaseMount(container);
      const view = build(container);
      mounts.set(container, view);
      view.unsubscribe = model.subscribeFrame(state => state, state => renderView(view, state));
      return this;
    },
    unmount(container) {
      releaseMount(container);
      return this;
    },
    applyStatus: applyPmSettingsReceiveEvent,
    applyRepair,
    applyRestartRejected(event) {
      if (projectKey && event?.project_key === projectKey) setRestartError(said(event.message));
    },
    applyMonitorStatus(status) {
      monitorStatus = status;
      updatePatrol();
    },
    applyTerminal(next) {
      if (next.windowId === terminal.windowId && next.waiting === terminal.waiting) return;
      terminal = next;
      for (const view of mounts.values()) { view.props.terminal = terminal; paint(view); }
    },
    applyExecutionStatus(status) {
      executionStatus = status;
      updatePatrol();
    },
    bindEntryPoints({ document: entryDocument = document, signal } = {}) {
      if (!entryDocument || boundDocuments.has(entryDocument)) return this;
      boundDocuments.add(entryDocument);

      entryDocument.addEventListener("op:command", (event) => {
        if (event.detail?.id !== "pm-settings") return;
        onOpenSettings();
      }, { signal });
      return this;
    },
  };
}
