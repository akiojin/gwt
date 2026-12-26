import { mountIsland } from "./react/islands.js";
// SPEC-2359 US-42 — Workspace Resume Picker modal.
//
// Rendered when the user opens a historical Session from the Work surface.
// Lists conversation-capable candidates so the user can reopen one in-place
// with input enabled. Producing continuation authority is recovered by the
// backend continuation coordinator when the session is linked; Work-level
// Continue work owns successor generations.

import { createLaunchOperationId } from "./launch-pending-controller.js";

function isResumableSessionCandidate(agent) {
  return Boolean(agent?.session_id) && agent.resume_kind !== "metadata_only";
}

/**
 * Factory used by app.js to create the in-memory state and wire DOM-
 * agnostic helpers. Returns `{ open, render, handleAgentsList,
 * handleError, isOpen }` for the dispatcher to call from the WebSocket
 * loop. Keeping state local to the factory avoids leaking through the
 * app-level `state` object and keeps the unit test surface narrow.
 */
export function createWorkspaceResumePickerController({
  modalEl,
  dialogEl,
  send,
  launchPending,
  createOperationId = () => createLaunchOperationId("resume"),
}) {
  const state = {
    open: false,
    agents: [],
    workspaceId: null,
    listOperationId: null,
    error: "",
    // SPEC-2359 W-17 (FR-398): session id of the in-flight resume. The modal
    // stays open in a pending state until the backend acks
    // (`workspace_resume_agent_started`) or errors — no optimistic close.
    pendingSessionId: null,
    pendingOperationId: null,
  };

  function reconcilePendingTimeout() {
    if (
      !state.pendingSessionId
      || !launchPending
      || typeof launchPending.isPending !== "function"
      || launchPending.isPending(`session:${state.pendingSessionId}`)
    ) {
      return;
    }
    state.pendingSessionId = null;
    state.pendingOperationId = null;
    state.error = "Opening this Session timed out; check the connection and retry.";
  }

  function close() {
    state.open = false;
    state.agents = [];
    state.workspaceId = null;
    state.listOperationId = null;
    state.error = "";
    state.pendingSessionId = null;
    state.pendingOperationId = null;
    render();
  }

  function pick(agent) {
    if (!agent || !agent.session_id) return;
    if (state.pendingSessionId) return;
    state.error = "";
    const operationId = String(createOperationId?.() || "").trim();
    if (!operationId) {
      state.error = "Cannot create a Resume request identifier.";
      render();
      return;
    }
    if (
      launchPending
      && !launchPending.begin(
        `session:${agent.session_id}`,
        "Open session",
        operationId,
      )
    ) {
      // The same Session is already opening from another surface.
      return;
    }
    if (typeof send === "function") {
      const sent = send({
        kind: "resume_workspace_agent",
        operation_id: operationId,
        session_id: agent.session_id,
      });
      if (sent === "unavailable") {
        launchPending?.release(`session:${agent.session_id}`);
        state.error = "gwt is not connected, so nothing was started. Try again once it is connected.";
        render();
        return;
      }
    }
    state.pendingSessionId = agent.session_id;
    state.pendingOperationId = operationId;
    render();
  }

  let island;
  function render() {
    reconcilePendingTimeout();
    if (!modalEl || !dialogEl || (!island && !state.open)) return;
    const active = dialogEl.ownerDocument.activeElement;
    const props = {
      modalEl, dialogEl,
      open: state.open, pendingSessionId: state.pendingSessionId, error: state.error,
      agents: state.agents.filter(isResumableSessionCandidate),
      focusedSessionId: dialogEl.contains(active) ? active?.dataset?.sessionId : null,
      onPick: pick, onDismiss: close,
    };
    if (island) island.update(props);
    else island = mountIsland("workspace-resume-picker", dialogEl, props);
  }

  return {
    isOpen: () => state.open,
    open: (workspaceId) => {
      const operationId = String(createOperationId?.() || "").trim();
      state.open = true;
      state.agents = [];
      state.workspaceId = workspaceId ?? null;
      state.listOperationId = operationId || null;
      state.error = operationId
        ? ""
        : "Cannot create a Session list request identifier.";
      render();
      return operationId || null;
    },
    handleAgentsList: (event) => {
      if (!state.open) {
        // Backend can broadcast list updates while the picker is closed if
        // the user already dismissed; ignore those rather than re-opening
        // the modal unexpectedly.
        return;
      }
      const eventWorkspaceId = event?.workspace_id ?? null;
      if (
        eventWorkspaceId !== state.workspaceId
        || String(event?.operation_id || "") !== state.listOperationId
      ) {
        return;
      }
      state.agents = Array.isArray(event?.agents) ? event.agents : [];
      render();
    },
    // SPEC-2359 W-17 (FR-398): backend ack that the resume was accepted —
    // the agent window is spawning (or an existing one was focused), so the
    // picker's job is done.
    handleStarted: (event) => {
      const sessionId = event?.session_id;
      if (!state.open) return;
      if (
        !state.pendingSessionId
        || sessionId !== state.pendingSessionId
        || String(event?.operation_id || "") !== state.pendingOperationId
      ) {
        return;
      }
      close();
    },
    handleError: (event) => {
      const sessionId = event?.session_id;
      if (
        !state.open
        || !state.pendingSessionId
        || sessionId !== state.pendingSessionId
        || String(event?.operation_id || "") !== state.pendingOperationId
      ) {
        return;
      }
      state.pendingSessionId = null;
      state.pendingOperationId = null;
      state.error = event?.message || "Failed to open the selected session.";
      render();
    },
    dismiss: close,
    render,
  };
}
