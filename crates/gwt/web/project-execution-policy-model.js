import { createUiStateStore } from './ui-state-store.js';
import { formatObservedTime } from './time-format.js';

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

const labels = { running: 'Running', waiting: 'Waiting', stopped: 'Stopped', stopping: 'Stopping',
  selection_pending: 'Selection pending', unknown: 'Unknown' };

// Hub, Agents and the shared PM editor consume this same project-owned snapshot.
// Issue #8515: the reason a project is in its state, as a sentence.
const START_REASONS = {
  user_continue: 'Continued by you', user_stop: 'Stopped by you', authorized_resume: 'Resumed after a restart',
  drain_pending: 'Stopping after current work finishes', drain_unconfirmed: 'Stop not yet confirmed',
  window_open: 'A project window is open', view_disconnected: 'The project view disconnected',
  actual_view_required: 'Open the project to choose', shutdown_requested: 'Shutdown requested',
  gui_quit: 'The app was closed', gui_presence_expired: 'The app stopped responding',
  policy_unreadable: 'The saved choice could not be read', runtime_observation_unavailable: 'Not observed yet',
  runtime_observation_unreadable: 'The runtime state could not be read', runtime_observation_revoked: 'Observation ended',
  runtime_status_unavailable: 'The runtime status is unavailable', private: 'Not shared',
};
function startReasonText(reason) {
  if (!reason) return 'Observation unavailable';
  return START_REASONS[reason] || (reason.startsWith('runtime_unavailable') ? 'The runtime is unavailable' : 'Other reason');
}

export function mountProjectExecutionStatus(container, model, { projectTitle = '', onSettings } = {}) {
  const doc = container.ownerDocument;
  const line = doc.createElement('p'); line.className = 'settings-status';
  line.dataset.projectExecutionStatus = ''; line.setAttribute('role', 'status');
  line.setAttribute('aria-live', 'polite'); container.append(line);
  const unsubscribe = model.subscribe(state => state, state => {
    const snapshot = state.snapshot;
    const title = typeof projectTitle === 'function' ? projectTitle() : projectTitle;
    const stateLabel = labels[snapshot?.effective_state] || 'Unknown';
    const unknown = state.disconnected || !snapshot || snapshot.degraded || snapshot.effective_state === 'unknown';
    const observed = formatObservedTime(snapshot?.observed_at);
    const known = unknown ? state.lastKnown : null;
    const last = known && known.observed_at !== snapshot?.observed_at ? formatObservedTime(known.observed_at) : null;
    let current = unknown ? 'Unknown' : stateLabel;
    if (known) current += ` · Last known: ${labels[known.effective_state] || 'Unknown'}`;
    if (last) current += ` · ${last.text}`;
    const choice = snapshot?.choice === 'continue' ? 'Continue' : snapshot?.choice === 'stop' ? 'Stop' : !snapshot || snapshot.degraded ? 'Unknown' : 'None';
    const reason = startReasonText(snapshot?.start_reason);
    line.title = last?.title
      ? `Last known: ${last.title}` + (observed.title ? `\nObserved: ${observed.title}` : '')
      : observed.title;
    line.textContent = `Project${title ? ` · ${title}` : ''}: ${current} · Saved choice: ${choice} · ${reason} · Observed ${observed.text}${snapshot?.degraded ? ' · Degraded' : ''}`;
    line.dataset.state = unknown ? 'unknown' : snapshot.effective_state;
    if (state.disconnected || (snapshot && unknown)) {
      const problem = state.disconnected ? 'Connection lost.' : 'Project activity could not be verified.';
      line.textContent += ` · ${problem} The status may be out of date. Reload the project to check it.`;
    }
  });
  if (onSettings) {
    const button = doc.createElement('button'); button.type = 'button'; button.className = 'text-button';
    button.textContent = 'Project Manager settings'; button.addEventListener('click', onSettings); container.append(button);
  }
  return unsubscribe;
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
