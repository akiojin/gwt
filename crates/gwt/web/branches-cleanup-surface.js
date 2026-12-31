// Branch cleanup: what a person confirmed, the run they started and what came
// of it, in one immutable model that the React dialog draws. The Branches
// screen and the Issue surfaces open it; operation ids and the sync after a
// reconnect keep a run and its result together.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - branchCleanupModal / branchCleanupDialog: modal chrome elements owned
//   by app.js (its Esc handler and backdrop click also reference them).
// - getActiveWorkProjection(): read accessor for the active Work
//   projection (app.js owns the let).
// - renderWorkspaceWindows(): late-bound Workspace Overview re-render.
import { createUiStateStore } from "/ui-state-store.js";
import { renderBranchCleanupModal as renderBranchCleanupModalView } from "/branch-cleanup-modal.js";
import { say } from "./say.js";

const WORKSPACE_CLEANUP_WINDOW_ID = "__workspace_cleanup__";

const IDLE = Object.freeze({
  open: false,
  stage: "confirm",
  // The branches to delete, as the dialog lists them, and the ones that stay.
  entries: Object.freeze([]),
  kept: Object.freeze([]),
  deleteRemote: false,
  forceFilesystemDelete: false,
  progress: null,
  results: Object.freeze([]),
  operationId: null,
  connectionInterrupted: false,
});

const queued = branches => ({
  current: null,
  items: branches.map(branch => ({ branch, status: "pending", message: "" })),
});

// Not "safe": the row comes from a listing. The backend judges the worktree
// itself once the cleanup runs.
const cleanupEntry = (branch, hasRemote, mergeTarget) => ({
  name: branch,
  cleanup: {
    availability: "ready",
    upstream: hasRemote ? `origin/${branch}` : null,
    merge_target: mergeTarget,
    execution_branch: branch,
    risks: [],
  },
});

export function createBranchesCleanupSurface({
  send,
  branchCleanupModal,
  branchCleanupDialog,
  getActiveWorkProjection,
  renderWorkspaceWindows,
}) {
  const cleanupModel = createUiStateStore({ owner: null, byWindowId: {} });
  // Issue #4433: every cleanup run carries an id the backend echoes on
  // progress / result, so a client that reconnects mid-cleanup can
  // re-subscribe to the run it started and drop a superseded run's events.
  let operationSequence = 0;

  const readBranchCleanupState = windowId => cleanupModel.read().byWindowId[windowId] || null;

  function updateCleanup(windowId, changes) {
    cleanupModel.update(current => ({
      owner: windowId,
      byWindowId: {
        ...current.byWindowId,
        [windowId]: { ...IDLE, ...current.byWindowId[windowId], ...changes, windowId },
      },
    }));
  }

  function newOperationId(windowId) {
    operationSequence += 1;
    const safeWindowId = String(windowId || "cleanup").replace(/[^a-zA-Z0-9_-]/g, "-");
    return `${safeWindowId}-${Date.now()}-${operationSequence}`;
  }

  // The Workspace detail passes the selected row, the list header passes ALL
  // merged rows; without either, the projection's own candidate is used. With
  // a real window id the run reports each branch; the synthetic id keeps the
  // single-candidate wire.
  function openWorkspaceCleanup(candidateOverride, sourceWindowId) {
    const candidates = [candidateOverride || getActiveWorkProjection()?.cleanup_candidate]
      .flat().filter(candidate => candidate?.branch);
    if (candidates.length === 0) return;
    updateCleanup(sourceWindowId || WORKSPACE_CLEANUP_WINDOW_ID, {
      ...IDLE,
      open: true,
      entries: candidates.map(candidate =>
        cleanupEntry(candidate.branch, candidate.remote_delete_available, { kind: "judged_on_run" })),
    });
  }

  // The Branches screen checks what a person picked before it asks: `ready`
  // passed every check a moment ago, `kept` would stay and says why. Only
  // `ready` is sent, and the backend judges each one again.
  function openCheckedCleanup(ownerId, { base, ready, kept }) {
    updateCleanup(ownerId, {
      ...IDLE,
      open: true,
      entries: ready.map(({ branch, pushed }) =>
        cleanupEntry(branch, pushed, { kind: "checked", reference: `origin/${base}` })),
      kept,
    });
  }

  function closeBranchCleanupModal(windowId = cleanupModel.read().owner) {
    const state = readBranchCleanupState(windowId);
    if (!state || (state.stage === "running" && !state.connectionInterrupted)) return;
    cleanupModel.update(current => ({
      owner: current.owner === windowId ? null : current.owner,
      byWindowId: { ...current.byWindowId, [windowId]: { ...IDLE, windowId } },
    }));
    if (state.operationId) {
      send({ kind: "clear_branch_cleanup_status", id: windowId, operation_id: state.operationId });
    }
  }

  function runBranchCleanup(windowId) {
    const { entries, deleteRemote, forceFilesystemDelete } = readBranchCleanupState(windowId);
    const branches = entries.map(entry => entry.name);
    if (branches.length === 0) return;
    const operationId = newOperationId(windowId);
    updateCleanup(windowId, {
      stage: "running", progress: queued(branches), results: [], operationId, connectionInterrupted: false,
    });
    const options = {
      delete_remote: deleteRemote,
      force_filesystem_delete: forceFilesystemDelete,
      operation_id: operationId,
    };
    const sent = send(windowId === WORKSPACE_CLEANUP_WINDOW_ID
      ? { kind: "run_workspace_cleanup", branch: branches[0], ...options }
      : { kind: "run_branch_cleanup", id: windowId, branches, ...options });
    if (sent === "unavailable") failRunningBranchCleanup(windowId, say`gwt is not connected, so nothing was deleted. Try again once it is connected.`);
  }

  function applyProgress(windowId, event) {
    const state = readBranchCleanupState(windowId) || IDLE;
    const progress = state.progress || queued(
      state.entries.length > 0 ? state.entries.map(entry => entry.name) : [event.branch]);
    const detail = {
      branch: event.branch,
      executionBranch: event.execution_branch || null,
      message: event.message || "",
    };
    const item = { ...detail, status: event.phase || "running" };
    updateCleanup(windowId, {
      open: true,
      stage: "running",
      operationId: event.operation_id || state.operationId,
      connectionInterrupted: false,
      progress: {
        current: { ...detail, index: event.index, total: event.total, phase: event.phase },
        items: progress.items.some(candidate => candidate.branch === event.branch)
          ? progress.items.map(candidate => (candidate.branch === event.branch ? item : candidate))
          : [...progress.items, item],
      },
    });
  }

  // A refused request ends the run it was for; it says nothing about any other.
  function failRunningBranchCleanup(windowId, message) {
    const state = readBranchCleanupState(windowId);
    if (state?.stage !== "running") return;
    const branches = state.entries.length > 0 ? state.entries.map(entry => entry.name) : [say`Cleanup request`];
    updateCleanup(windowId, {
      open: true,
      stage: "result",
      results: branches.map(branch => ({ branch, execution_branch: null, status: "failed", message })),
      connectionInterrupted: false,
    });
  }

  // Issue #4433: losing the WebSocket says nothing about the cleanup, which
  // keeps running on the backend. Mark the status feed as interrupted
  // instead of inventing a failure the user would act on.
  function markRunningBranchCleanupsInterrupted() {
    for (const [windowId, state] of Object.entries(cleanupModel.read().byWindowId)) {
      if (state.stage === "running") updateCleanup(windowId, { open: true, connectionInterrupted: true });
    }
  }

  // Issue #4433 AC-2: after reconnecting, re-subscribe to every cleanup
  // this client still shows as running. The backend replies with the
  // operation's latest progress or its final result.
  function syncRunningBranchCleanups(windowIds = Object.keys(cleanupModel.read().byWindowId)) {
    for (const windowId of windowIds) {
      const state = readBranchCleanupState(windowId);
      if (state?.stage !== "running" || !state.operationId) continue;
      send({ kind: "sync_branch_cleanup", id: windowId, operation_id: state.operationId });
    }
  }

  // Issue #4433: progress is broadcast, so it can land on a client that never
  // started the run — a reloaded page, or a second window. Adopt it into the
  // running view, except when it would rewind a cleanup that has already
  // reported its result or interrupt a confirm dialog the user is still
  // filling in.
  function isAdoptable(state, event) {
    if (state.stage === "running") return true;
    if (state.stage === "result") return false;
    return !state.open && Boolean(event.operation_id);
  }

  // Issue #4433: a tagged event from any run other than the one this
  // window is showing belongs to a superseded cleanup and is dropped.
  const isStale = (state, event) => Boolean(
    event.operation_id && state.operationId && state.operationId !== event.operation_id);

  // Window removal releases the canonical cleanup snapshot and active owner.
  function clearBranchCleanupForWindow(windowId) {
    cleanupModel.update(current => {
      if (!current.byWindowId[windowId]) return current;
      const byWindowId = { ...current.byWindowId };
      delete byWindowId[windowId];
      return { owner: current.owner === windowId ? null : current.owner, byWindowId };
    });
  }

  function applyBranchCleanupReceiveEvent(event) {
    const state = readBranchCleanupState(event.id) || IDLE;
    switch (event.kind) {
      case "branch_cleanup_result":
        if (isStale(state, event)) break;
        updateCleanup(event.id, {
          open: true,
          stage: "result",
          entries: [],
          results: event.results || [],
          connectionInterrupted: false,
          operationId: event.operation_id || state.operationId,
        });
        break;
      case "branch_cleanup_progress":
        if (isStale(state, event) || !isAdoptable(state, event)) break;
        applyProgress(event.id, event);
        break;
      case "branch_error":
        failRunningBranchCleanup(event.id, event.message);
        break;
      default:
        break;
    }
  }

  function renderBranchCleanupModal(model) {
    const windowId = model?.windowId;
    renderBranchCleanupModalView({
      modalEl: branchCleanupModal,
      dialogEl: branchCleanupDialog,
      windowId,
      state: model && { cleanupModal: model },
      selectedEntries: model?.entries || IDLE.entries,
      onCancel: () => closeBranchCleanupModal(windowId),
      onSubmit: () => runBranchCleanup(windowId),
      onDeleteRemoteToggle: checked => updateCleanup(windowId, { deleteRemote: checked }),
      onForceFilesystemDeleteToggle: checked => updateCleanup(windowId, { forceFilesystemDelete: checked }),
    });
  }

  // Stable active-window selectors isolate unrelated changes. Separate
  // subscribers keep one view's failure from preventing the other update.
  const active = state => state.byWindowId[state.owner] || null;
  cleanupModel.subscribe(active, renderBranchCleanupModal);
  // Opening/starting locally must retain the trigger node for Cancel's
  // focus restoration. Backend progress, results and interruptions refresh
  // the Workspace rows.
  cleanupModel.subscribe(active, state => {
    if (state?.stage === "result" || state?.progress?.current || state?.connectionInterrupted) {
      renderWorkspaceWindows();
    }
  });

  return {
    readBranchCleanupState,
    closeBranchCleanupModal,
    markRunningBranchCleanupsInterrupted,
    syncRunningBranchCleanups,
    openWorkspaceCleanup,
    openCheckedCleanup,
    clearBranchCleanupForWindow,
    applyBranchCleanupReceiveEvent,
  };
}
