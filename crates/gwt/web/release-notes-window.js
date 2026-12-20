// SPEC #2780 — Release Notes window.
//
// Renders the bundled CHANGELOG payload returned by the backend as a
// floating window: left sidebar lists every released version, right pane
// renders the selected version's notes. Each section carries `body_tree`, the
// host's typed Markdown node tree, which React maps to elements (SPEC #5016
// AC-019); payloads without it retain a plain text list.
//
// Wired into app.js: `#app-version` click and the `#update-modal` "View
// release notes" link both send `open_release_notes` over WebSocket. The
// backend replies with `release_notes_payload` (or `release_notes_error`)
// and `app.js` forwards it here.

import {
  focusWithoutScroll,
  mountIsland,
  createIslandContainer,
  removeIslandContainer,
} from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

let releaseNotesRequestSequence = 0;

export function createReleaseNotesWindow({
  document,
  send = () => {},
  generateId = () =>
    `release-notes-${Date.now()}-${++releaseNotesRequestSequence}`,
  // SPEC #2780 v2 Amendment (FR-014, Codex review on PR #2917): the update
  // CTA modal must be in `downloading` state before `apply_update_to_version`
  // fires, otherwise UpdateProgress / UpdateReady events arriving from the
  // backend are dropped by update-cta.js (which gates on `status ===
  // "applying"`). The host (app.js) wires this to
  // `updateCtaController.beginDownloadingFor`.
  beginUpdateDownloading = () => {},
  scheduleFrame,
} = {}) {
  if (!document) {
    throw new Error("createReleaseNotesWindow requires a document");
  }

  const model = createUiStateStore(
    {
      entries: [],
      selectedVersion: null,
      currentVersion: null,
      error: null,
      visible: false,
    },
    { scheduleFrame },
  );
  const state = {
    root: null,
    island: null,
    container: null,
    focusReturn: null,
    keydownHandler: null,
    pendingFocusVersion: null,
    lastRequestId: null,
    requestPending: false,
    requestQueued: false,
    mode: "release_notes",
  };

  function apply(version) {
    sendApply(version);
    close();
  }

  function sendApply(version) {
    // Open the update modal in `downloading` state BEFORE notifying the
    // backend so the subsequent UpdateProgress / UpdateReady events land
    // on a modal that is ready to render them (update-cta.js drops them
    // when `status !== "applying"`).
    try {
      beginUpdateDownloading(version);
    } catch {
      // beginUpdateDownloading is a UI hint, not a hard dependency. Apply
      // proceeds even if it throws so the backend pipeline still runs.
    }
    send({ kind: "apply_update_to_version", version });
  }

  function props(snapshot) {
    return {
      snapshot,
      title: state.mode === "about" ? "About GWT" : "Release notes",
      select,
      close,
      apply,
    };
  }

  // Keep the shell synchronous, but coalesce incoming payloads until the frame.
  model.subscribe(
    (snapshot) => snapshot.visible,
    (visible) => {
      if (!visible || state.root) return;
      state.container = createIslandContainer(document.body);
      state.island = mountIsland("release-notes", state.container, props(null));
      state.root = state.container.firstElementChild;
      state.keydownHandler = (event) => {
        if (event.key === "Escape") {
          event.preventDefault?.();
          close();
        }
      };
      document.addEventListener("keydown", state.keydownHandler);
      focusWithoutScroll(state.root);
    },
  );
  model.subscribeFrame(
    (snapshot) => snapshot,
    (snapshot) => {
      if (snapshot.visible) state.island.update(props(snapshot));
    },
  );

  function select(version) {
    if (!version) {
      return;
    }
    const snapshot = model.read();
    const exists = snapshot.entries.some((e) => e.version === version);
    const selectedVersion = exists
      ? version
      : snapshot.entries[0]
        ? snapshot.entries[0].version
        : null;
    model.update((current) => ({ ...current, selectedVersion }));
  }

  function open(focusVersion = null) {
    state.mode = "release_notes";
    requestReleaseNotes(focusVersion);
  }

  function openAbout(focusVersion = null) {
    state.mode = "about";
    requestReleaseNotes(focusVersion);
  }

  function requestReleaseNotes(focusVersion = null, retry = false) {
    state.pendingFocusVersion = focusVersion;
    if (!retry) state.focusReturn = document.activeElement;
    const id = generateId();
    state.lastRequestId = id;
    state.requestPending = true;
    state.requestQueued =
      send({
        kind: "open_release_notes",
        id,
        focus_version: focusVersion || null,
      }) === "queued";
  }

  function reconnect(replayedRequestId = null) {
    if (!state.requestPending) return;
    if (state.requestQueued) {
      // Only the actual replay can promote a queued read to a sent owner.
      if (replayedRequestId === state.lastRequestId)
        state.requestQueued = false;
      return;
    }
    requestReleaseNotes(state.pendingFocusVersion, true);
  }

  function handlePayload(payload) {
    if (!payload || !Array.isArray(payload.entries)) {
      return;
    }
    if (
      payload.id &&
      state.lastRequestId &&
      (!state.requestPending || payload.id !== state.lastRequestId)
    )
      return;
    state.requestPending = false;
    state.requestQueued = false;
    // SPEC #2780 v2 Amendment (FR-013): payload now carries the running
    // version so the Update action button can pick the right label.
    const currentVersion =
      typeof payload.current_version === "string"
        ? payload.current_version
        : null;
    const requested =
      payload.focus_version ||
      state.pendingFocusVersion ||
      (payload.entries[0] && payload.entries[0].version) ||
      null;
    model.update(() => ({
      entries: payload.entries.map((entry) => ({
        ...entry,
        sections: (entry.sections || []).map((section) => ({
          ...section,
          // SPEC #5016 AC-019: the host sends a typed Markdown tree; HTML
          // from an older host is never rendered.
          content:
            Array.isArray(section.body_tree) && section.body_tree.length
              ? { type: "markdown_tree", nodes: section.body_tree }
              : null,
        })),
      })),
      currentVersion,
      selectedVersion: requested,
      error: null,
      visible: true,
    }));
    state.pendingFocusVersion = null;
  }

  function handleError(message, id = null) {
    if (
      id &&
      state.lastRequestId &&
      (!state.requestPending || id !== state.lastRequestId)
    )
      return;
    state.requestPending = false;
    state.requestQueued = false;
    model.update((current) => ({
      ...current,
      entries: [],
      selectedVersion: null,
      error: message || "Release notes could not be loaded.",
      visible: true,
    }));
  }

  function close() {
    state.requestPending = false;
    state.requestQueued = false;
    model.update((current) => ({ ...current, visible: false }));
    state.island?.unmount();
    if (state.container) removeIslandContainer(state.container);
    if (state.keydownHandler) {
      document.removeEventListener("keydown", state.keydownHandler);
    }
    const focusReturn = state.focusReturn;
    state.root = null;
    state.container = null;
    state.island = null;
    state.keydownHandler = null;
    state.focusReturn = null;
    focusWithoutScroll(focusReturn);
  }

  function isOpen() {
    return Boolean(state.root && state.root.parentElement);
  }

  function selectedVersion() {
    return model.read().selectedVersion;
  }

  return {
    open,
    openAbout,
    reconnect,
    handlePayload,
    handleError,
    close,
    isOpen,
    selectedVersion,
    // Exposed for tests; not part of the public WS contract.
    _select: select,
    _state: state,
  };
}
