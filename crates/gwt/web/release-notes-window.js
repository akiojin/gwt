// SPEC release-notes-window (#2780) — the "gwt updates" screen.
//
// One screen in the surface area for this gwt: its version, the state of its
// update and what changed in every release. React draws it
// (`ReleaseNotesWindow` in crates/gwt/web-react); this host owns the change
// list and which releases are open. The update state is not kept here: it is
// the update CTA's own overview, and every update button calls the CTA's
// handlers, so nothing is applied without the CTA's confirmation.
//
// `open_release_notes` answers with `release_notes_payload` (or
// `release_notes_error`), which app.js forwards here. Each section carries
// `body_tree`, the host's typed Markdown node tree, which React maps to
// elements (SPEC #5016 AC-019).

import { mountIsland, createDetachedIslandContainer } from "./react/islands.js";
import { formatObservedTime } from "./time-format.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

let releaseNotesRequestSequence = 0;
const IMPACT_INTERVAL_MS = 30_000;

const NO_UPDATE_STATE = createUiStateStore({ phase: "idle" });

export function createReleaseNotesWindow({
  document,
  send = () => {},
  generateId = () =>
    `release-notes-${Date.now()}-${++releaseNotesRequestSequence}`,
  // The update modal must be in `downloading` state before
  // `apply_update_to_version` fires, otherwise UpdateProgress / UpdateReady
  // are dropped by update-cta.js (FR-014).
  beginUpdateDownloading = () => {},
  // Brings the screen to the front; the app hosts it as a surface.
  show = () => {},
  overviewModel = NO_UPDATE_STATE,
  overviewActions = {},
  // The running version as the page knows it before the notes arrive.
  getVersions = () => ({ current: null, latest: null }),
  phone = false,
  scheduleFrame,
} = {}) {
  if (!document) {
    throw new Error("createReleaseNotesWindow requires a document");
  }

  const model = createUiStateStore(
    {
      entries: [],
      open: [],
      focus: null,
      currentVersion: null,
      loading: false,
      error: null,
      // A release whose notes were asked for once and could not be read.
      missing: null,
    },
    { scheduleFrame },
  );
  const element = createDetachedIslandContainer(document);
  const state = {
    visible: false,
    pendingFocusVersion: null,
    lastRequestId: null,
    requestPending: false,
    requestQueued: false,
  };
  let focusSequence = 0;
  let impactTimer = null;

  const actions = {
    ...overviewActions,
    // gwt's own log is on the computer.
    ...(phone && { openLog: null }),
    toggle,
    // `sure`: the person was asked about an older version, and said yes.
    apply(version, { sure = false } = {}) {
      try {
        beginUpdateDownloading(version);
      } catch {
        // A UI hint, not a hard dependency: the backend pipeline still runs.
      }
      send({ kind: "apply_update_to_version", version, ...(sure && { sure }) });
    },
  };

  function props() {
    const overview = overviewModel.read();
    return {
      notes: model.read(),
      overview,
      currentVersion: getVersions().current || model.read().currentVersion,
      checkedAt: overview.checkedAt ? formatObservedTime(overview.checkedAt) : null,
      history: (overview.history || []).map(result => ({ ...result, at: formatObservedTime(result.recorded_at) })),
      actions,
    };
  }

  const island = mountIsland("release-notes", element, props());
  const paint = () => { if (state.visible) island.update(props()); };
  model.subscribeFrame((snapshot) => snapshot, paint);
  // Only the asked release needed the network: the notes that ship with this
  // gwt can still be read.
  model.subscribe((snapshot) => snapshot.missing, (missing) => {
    if (missing && !model.read().entries.length) request(null);
  });
  overviewModel.subscribeFrame((snapshot) => snapshot, () => {
    paint();
    watchImpact();
    readNewRelease();
  });

  function toggle(version) {
    model.update((current) => ({
      ...current,
      open: current.open.includes(version)
        ? current.open.filter((other) => other !== version)
        : [...current.open, version],
    }));
  }

  // The version label, "View release notes" and About all open this screen.
  function open(focusVersion = null) {
    request(focusVersion);
    show();
  }

  // The app shows or hides the screen (rail, split view or `open`).
  function setVisible(visible) {
    if (state.visible === visible) return;
    state.visible = visible;
    watchImpact();
    if (!visible) return;
    const { current, latest } = getVersions();
    if (!state.requestPending && !model.read().entries.length) request(latest || current);
    overviewActions.refresh?.();
    paint();
    readNewRelease();
  }

  // What an update would stop changes while the screen is read (FR-040). It is
  // asked for only while an update is offered on the open screen.
  function watchImpact() {
    const wanted = state.visible && ["available", "ready"].includes(overviewModel.read().phase);
    if (wanted === (impactTimer !== null)) return;
    clearInterval(impactTimer);
    impactTimer = null;
    if (!wanted) return;
    impactTimer = setInterval(() => overviewActions.readImpact?.(), IMPACT_INTERVAL_MS);
    impactTimer.unref?.();
    overviewActions.readImpact?.();
  }

  // The backend staged, put off or discarded a release.
  function refreshStaged() {
    if (state.visible) overviewActions.refresh?.();
  }

  // A release found while the screen is open is newer than the bundled notes.
  function readNewRelease() {
    const { latest } = getVersions();
    const { entries, missing } = model.read();
    if (!state.visible || state.requestPending || !latest || !entries.length
      || missing === latest
      || entries.some((entry) => entry.version === latest)) return;
    request(latest);
  }

  function request(focusVersion = null) {
    state.pendingFocusVersion = focusVersion || null;
    const id = generateId();
    state.lastRequestId = id;
    state.requestPending = true;
    model.update((current) => ({ ...current, loading: true }));
    state.requestQueued =
      send({
        kind: "open_release_notes",
        id,
        focus_version: state.pendingFocusVersion,
      }) === "queued";
  }

  function reconnect(replayedRequestId = null) {
    if (impactTimer !== null) overviewActions.readImpact?.({ again: true });
    if (!state.requestPending) return;
    if (state.requestQueued) {
      // Only the actual replay can promote a queued read to a sent owner.
      if (replayedRequestId === state.lastRequestId)
        state.requestQueued = false;
      return;
    }
    request(state.pendingFocusVersion);
  }

  function settles(id) {
    if (id && state.lastRequestId && (!state.requestPending || id !== state.lastRequestId))
      return false;
    state.requestPending = false;
    state.requestQueued = false;
    return true;
  }

  function handlePayload(payload) {
    if (!payload || !Array.isArray(payload.entries) || !settles(payload.id)) return;
    const entries = payload.entries.map((entry) => ({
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
    }));
    const requested = payload.focus_version || state.pendingFocusVersion;
    const focused = entries.find((entry) => entry.version === requested)?.version
      ?? (model.read().missing ? null : entries[0]?.version ?? null);
    state.pendingFocusVersion = null;
    model.update((current) => ({
      missing: current.missing === focused ? null : current.missing,
      entries,
      currentVersion:
        typeof payload.current_version === "string" ? payload.current_version : null,
      open: [...new Set([...current.open, ...(focused ? [focused] : [])])],
      focus: focused ? { version: focused, serial: ++focusSequence } : null,
      loading: false,
      // The error of the release that could not be read stays beside the rest.
      error: current.missing && current.missing !== focused ? current.error : null,
    }));
  }

  function handleError(message, id = null) {
    if (!settles(id)) return;
    const missing = state.pendingFocusVersion;
    model.update((current) => ({
      ...current,
      loading: false,
      error: said(message) || say`Release notes could not be loaded.`,
      missing: missing || current.missing,
    }));
  }

  return { element, open, openAbout: open, setVisible, refreshStaged, reconnect, handlePayload, handleError };
}
