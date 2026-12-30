import { createUiStateStore } from './ui-state-store.js';
import { formatObservedTime } from './time-format.js';
import { say } from "./say.js";

// LAN HTTP origins expose getRandomValues even when randomUUID is unavailable.
export function createProjectOperationId() {
  if (typeof globalThis.crypto?.randomUUID === 'function') return globalThis.crypto.randomUUID();
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64; bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function createProjectExecutionPolicyModel(projectKey) {
  const model = createUiStateStore({ snapshot: null, lastKnown: null, disconnected: false });
  let generationFence = null, reconnectGeneration = null;
  function applyStatus(snapshot) {
    if (snapshot?.project_key !== projectKey || !Number.isSafeInteger(snapshot.generation)
      || !Number.isSafeInteger(snapshot.revision)) return;
    model.update(state => {
      const previous = state.snapshot;
      if (generationFence !== null && snapshot.generation !== generationFence) return state;
      const reconnect = snapshot.generation === reconnectGeneration;
      if (previous && !reconnect && snapshot.generation < previous.generation) return state;
      const sameGeneration = [previous, state.lastKnown].filter(value => value?.generation === snapshot.generation);
      if (!reconnect && sameGeneration.some(value => Date.parse(snapshot.observed_at) < Date.parse(value.observed_at) ||
        !snapshot.degraded && (snapshot.revision < value.revision ||
          Number.isSafeInteger(snapshot.view_set_revision) && Number.isSafeInteger(value.view_set_revision)
            && snapshot.view_set_revision < value.view_set_revision))) return state;
      reconnectGeneration = null;
      return { snapshot, lastKnown: !snapshot.degraded && snapshot.effective_state !== 'unknown' ? snapshot : state.lastKnown,
        disconnected: false };
    });
  }
  return { model, applyStatus,
    // Only the active authenticated view challenge (or first fresh Hub
    // catalog) can reset an incarnation. Disconnection grants no reset.
    bindGeneration(generation, { strict = true } = {}) {
      if (!Number.isSafeInteger(generation)) return;
      generationFence = strict ? generation : null;
      reconnectGeneration = model.read().snapshot?.generation !== generation ? generation : null;
    },
    connectionLost() { model.update(state => ({ ...state, disconnected: true })); } };
}

const labels = { running: say`Running`, waiting: say`Waiting`, stopped: say`Stopped`, stopping: say`Stopping`,
  selection_pending: say`Not chosen yet`, unknown: say`Unknown` };

// Hub, Agents and the shared PM editor consume this same project-owned snapshot.
// Issue #8515: the reason a project is in its state, as a sentence.
const START_REASONS = {
  user_continue: say`Continued by you`, user_stop: say`Stopped by you`, authorized_resume: say`Resumed after a restart`,
  drain_pending: say`Stopping after current work finishes`, drain_unconfirmed: say`Stop not yet confirmed`,
  window_open: say`It is open in a window`, view_disconnected: say`The project view disconnected`,
  actual_view_required: say`Open the project to choose`, shutdown_requested: say`Shutdown requested`,
  gui_quit: say`The app was closed`, gui_presence_expired: say`The app stopped responding`,
  policy_unreadable: say`The saved choice could not be read`, runtime_observation_unavailable: say`Not observed yet`,
  runtime_observation_unreadable: say`The runtime state could not be read`, runtime_observation_revoked: say`Observation ended`,
  runtime_status_unavailable: say`The runtime status is unavailable`, private: say`Not shared`,
};
function startReasonText(reason) {
  if (!reason) return say`Not known yet`;
  return START_REASONS[reason] || (reason.startsWith('runtime_unavailable') ? say`The runtime is unavailable` : '');
}

function executionStatusView(state, title) {
  const snapshot = state.snapshot;
  const unknown = state.disconnected || !snapshot || snapshot.degraded || snapshot.effective_state === 'unknown';
  const observed = formatObservedTime(snapshot?.observed_at);
  const known = unknown ? state.lastKnown : null;
  const last = known && known.observed_at !== snapshot?.observed_at ? formatObservedTime(known.observed_at) : null;
  const current = [unknown ? say`Unknown` : labels[snapshot.effective_state] || say`Unknown`,
    known ? say`Last known: ${labels[known.effective_state] || say`Unknown`}` : '', last?.text].filter(Boolean).join(' · ');
  // No choice of the person is the usual case, and says nothing.
  const said = ['user_continue', 'user_stop'].includes(snapshot?.start_reason);
  const choice = said ? '' : snapshot?.choice === 'continue' ? say`You chose to continue` : snapshot?.choice === 'stop' ? say`You chose to stop` : '';
  const problem = state.disconnected ? say`Connection lost.` : snapshot && unknown ? say`Project activity could not be verified.` : '';
  return {
    tone: unknown ? 'unknown' : snapshot.effective_state,
    title: last?.title
      ? [say`Last known: ${last.title}`, observed.title && say`Observed: ${observed.title}`].filter(Boolean).join('\n')
      : observed.title,
    text: [say`${title || say`This project`}: ${current}`, choice, startReasonText(snapshot?.start_reason),
      snapshot?.observed_at ? say`Checked ${observed.text}` : ''].filter(Boolean).join(' · ')
      + (problem ? ` · ${problem} ${say`The status may be out of date. Reload the project to check it.`}` : ''),
  };
}

// What the project control shows below its state: `read` it, and `subscribe`
// to what it says next.
export function projectExecutionStatus(model, { projectTitle = '' } = {}) {
  const view = state => executionStatusView(state, typeof projectTitle === 'function' ? projectTitle() : projectTitle);
  return { read: () => view(model.read()), subscribe: show => model.subscribe(state => state, state => show(view(state))) };
}

export function createProjectViewReadiness({ document, projectKey, send, viewId = createProjectOperationId(),
  scheduleFrame = callback => typeof requestAnimationFrame === 'function' ? requestAnimationFrame(callback) : callback() }) {
  let challenge = null, rendered = false, acknowledged = null, scheduled = false, connection = 0, opened = false;
  // Issue #7665: a page whose visible view was already registered is still
  // open after its host restarts. A background tab is not a new open, and it
  // receives no animation frame, so it re-registers without waiting for one.
  const blocked = () => !rendered || !challenge || acknowledged === challenge.nonce
    || (document.visibilityState === 'hidden' && !opened);
  function ready() {
    if (blocked() || scheduled) return;
    scheduled = true;
    const generation = connection;
    (document.visibilityState === 'hidden' ? callback => callback() : scheduleFrame)(() => {
      if (generation !== connection) return;
      scheduled = false;
      if (blocked()) return;
      acknowledged = challenge.nonce;
      opened = true;
      send({ kind: 'project_view_ready', generation: challenge.generation, nonce: challenge.nonce, view_id: viewId });
    });
  }
  return { challenge(value) { if (value?.project_key === projectKey) { challenge = value; ready(); } },
    rendered() { rendered = true; ready(); }, visible: ready, closed() { opened = false; },
    connectionLost() { connection += 1; challenge = null; rendered = false; acknowledged = null; scheduled = false; } };
}
