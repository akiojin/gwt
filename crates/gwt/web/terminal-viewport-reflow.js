// SPEC-2008 Phase 24 — operation-shape primitives for host resize and tab
// visibility transitions. Pure module so __tests__ can drive the
// behavior with linkedom + stubs (`.gwt/work/memory.md` 2026-05-07 memory —
// window interaction features must be covered by behavior tests, not just
// source-string contracts).

import { scheduleTerminalTask } from "./terminal-output-buffer.js";
import { focusTerminal, setPaneHidden, writeTerminal } from "./react/islands.js";

const DEFAULT_MAX_TERMINAL_FITS_PER_FRAME = 4;
const DEFAULT_MAX_TERMINAL_REFRESHES_PER_FRAME = 4;

function defaultScheduleFrame(callback) {
  return scheduleTerminalTask(callback, globalThis);
}

// Initial readiness must advance even when an inactive window receives no
// animation frames. Ordinary fit/refresh queues keep their frame budgets.
export function scheduleTerminalInitialFit(callback) {
  return scheduleTerminalTask(callback, globalThis);
}

function normalizeMaxTerminalFitsPerFrame(value) {
  if (!Number.isFinite(value) || value <= 0) {
    return DEFAULT_MAX_TERMINAL_FITS_PER_FRAME;
  }
  return Math.floor(value);
}

function normalizeMaxTerminalRefreshesPerFrame(value) {
  if (!Number.isFinite(value) || value <= 0) {
    return DEFAULT_MAX_TERMINAL_REFRESHES_PER_FRAME;
  }
  return Math.floor(value);
}

/**
 * Decode a replacement snapshot independently from the live streaming UTF-8
 * decoder and return a fresh decoder for subsequent live output.
 *
 * Discard the old live decoder's incomplete prefix. A snapshot can carry its
 * own unfinished UTF-8 scalar from the backend parser, so retain that fresh
 * decoder's streaming state for the following live bytes.
 */
export function decodeTerminalSnapshotBoundary(
  snapshotBytes,
  createDecoder = () => new TextDecoder(),
) {
  const nextLiveDecoder = createDecoder();
  return {
    snapshotText: nextLiveDecoder.decode(snapshotBytes, { stream: true }),
    nextLiveDecoder,
  };
}

/**
 * Serialize replacement snapshots behind xterm's asynchronous write queue.
 *
 * xterm writes that were already issued cannot be cancelled. The first empty
 * write is therefore a barrier: its callback runs only after older writes have
 * drained. Snapshot receipts remain latest-wins while a barrier or snapshot is
 * in flight, and only the final snapshot publishes its decoder and completion
 * effects.
 */
export function createTerminalSnapshotWriteCoordinator({
  terminal,
  hasPendingSnapshot,
  takePendingSnapshot,
  discardPendingSnapshot,
  decodeSnapshot,
  isRuntimeCurrent,
  installLiveDecoder,
  onSnapshotFailureSettled = () => {},
  onLatestSnapshotWritten,
  onError = () => {},
}) {
  let writeInFlight = false;
  let viewport = null;

  function reportError(error, stage) {
    if (!isRuntimeCurrent()) {
      return;
    }
    try {
      onError(error, stage);
    } catch {
      // Error reporting must never poison xterm's asynchronous write queue.
    }
  }

  function releaseFailedSnapshot(error, stage, { discardPending = false } = {}) {
    writeInFlight = false;
    viewport = null;
    if (!isRuntimeCurrent()) {
      return;
    }
    if (discardPending) {
      try {
        discardPendingSnapshot();
      } catch (discardError) {
        reportError(discardError, "discard");
      }
    }
    reportError(error, stage);
    if (hasPendingSnapshot()) {
      start();
      return;
    }
    try {
      onSnapshotFailureSettled();
    } catch (settlementError) {
      reportError(settlementError, "failure-settlement");
    }
  }

  function writeLatestSnapshot() {
    if (!isRuntimeCurrent()) {
      return;
    }
    let pending;
    try {
      pending = takePendingSnapshot();
    } catch (error) {
      releaseFailedSnapshot(error, "take", { discardPending: true });
      return;
    }
    if (!pending.present) {
      writeInFlight = false;
      return;
    }

    let snapshotText;
    let nextLiveDecoder;
    try {
      ({ snapshotText, nextLiveDecoder } = decodeSnapshot(pending.snapshot));
    } catch (error) {
      releaseFailedSnapshot(error, "decode");
      return;
    }
    try {
      if (!viewport) {
        const buffer = terminal.buffer.active;
        viewport = { line: buffer.viewportY, atBottom: buffer.viewportY >= buffer.baseY };
      }
      terminal.reset();
    } catch (error) {
      releaseFailedSnapshot(error, "reset");
      return;
    }
    try {
      writeTerminal(terminal, snapshotText, () => {
        if (!isRuntimeCurrent()) {
          return;
        }
        if (hasPendingSnapshot()) {
          writeLatestSnapshot();
          return;
        }

        writeInFlight = false;
        try {
          if (viewport.atBottom) terminal.scrollToBottom();
          else terminal.scrollToLine(viewport.line);
        } catch (error) {
          reportError(error, "viewport");
        }
        viewport = null;
        try {
          installLiveDecoder(nextLiveDecoder);
        } catch (error) {
          reportError(error, "install-decoder");
        }
        try {
          onLatestSnapshotWritten();
        } catch (error) {
          reportError(error, "completion");
        }
      });
    } catch (error) {
      releaseFailedSnapshot(error, "snapshot-write");
    }
  }

  function start() {
    if (writeInFlight || !hasPendingSnapshot() || !isRuntimeCurrent()) {
      return false;
    }
    writeInFlight = true;
    try {
      writeTerminal(terminal, "", () => {
        if (!isRuntimeCurrent()) {
          return;
        }
        writeLatestSnapshot();
      });
    } catch (error) {
      releaseFailedSnapshot(error, "barrier-write", { discardPending: true });
      return false;
    }
    return true;
  }

  function shouldDeferOutput() {
    return writeInFlight || hasPendingSnapshot();
  }

  function recordUserScroll() {
    if (!writeInFlight || !viewport || !isRuntimeCurrent()) return;
    // A wheel/touch gesture can land while xterm is still parsing the
    // replacement. Its newer intent must win over the pre-write position.
    const buffer = terminal.buffer.active;
    viewport = { line: buffer.viewportY, atBottom: buffer.viewportY >= buffer.baseY };
  }

  return Object.freeze({ shouldDeferOutput, start, recordUserScroll });
}

/**
 * Coalesce terminal viewport fit requests through one bounded frame queue.
 *
 * Fitting an xterm terminal can force render/measure work and optionally
 * persist PTY geometry. Render and resize paths can request many fits before
 * the next paint; this scheduler keeps those fits ordered while preventing one
 * frame from draining every terminal in a large workspace.
 */
export function createTerminalFitScheduler({
  schedule = defaultScheduleFrame,
  fitTerminal,
  maxFitsPerFrame = DEFAULT_MAX_TERMINAL_FITS_PER_FRAME,
} = {}) {
  if (typeof fitTerminal !== "function") {
    throw new TypeError("createTerminalFitScheduler requires a fitTerminal callback");
  }
  const scheduleImpl = typeof schedule === "function" ? schedule : defaultScheduleFrame;
  const fitsPerFrame = normalizeMaxTerminalFitsPerFrame(maxFitsPerFrame);
  const pending = new Map();
  let scheduled = false;

  function scheduleFlush() {
    if (scheduled) {
      return;
    }
    scheduled = true;
    scheduleImpl(flushPending);
  }

  function enqueue(windowId, { persist = false } = {}) {
    if (windowId === null || windowId === undefined || windowId === "") {
      return false;
    }
    const id = String(windowId);
    const existing = pending.get(id);
    pending.set(id, { persist: Boolean(existing?.persist || persist) });
    scheduleFlush();
    return true;
  }

  function flushPending() {
    scheduled = false;
    let flushed = 0;
    for (const [windowId, state] of Array.from(pending.entries())) {
      if (flushed >= fitsPerFrame) {
        break;
      }
      if (!pending.has(windowId)) {
        continue;
      }
      pending.delete(windowId);
      fitTerminal(windowId, state.persist);
      flushed += 1;
    }
    if (pending.size > 0) {
      scheduleFlush();
    }
    return flushed;
  }

  function pendingCount() {
    return pending.size;
  }

  return {
    enqueue,
    flushPending,
    pendingCount,
  };
}

/**
 * Coalesce terminal viewport refresh requests through one bounded frame queue.
 *
 * xterm refresh is render work. Terminal output, scroll, and visibility paths
 * can request refreshes for many terminals before paint; this scheduler keeps
 * each window refreshed at most once per burst while limiting how many refresh
 * calls run in one frame.
 */
export function createTerminalViewportRefreshScheduler({
  schedule = defaultScheduleFrame,
  canRefresh,
  refresh,
  markPending,
  maxRefreshesPerFrame = DEFAULT_MAX_TERMINAL_REFRESHES_PER_FRAME,
} = {}) {
  if (typeof refresh !== "function") {
    throw new TypeError("createTerminalViewportRefreshScheduler requires a refresh callback");
  }
  const scheduleImpl = typeof schedule === "function" ? schedule : defaultScheduleFrame;
  const canRefreshImpl = typeof canRefresh === "function" ? canRefresh : () => true;
  const markPendingImpl = typeof markPending === "function" ? markPending : () => {};
  const refreshesPerFrame = normalizeMaxTerminalRefreshesPerFrame(maxRefreshesPerFrame);
  const pending = new Set();
  let scheduled = false;

  function scheduleFlush() {
    if (scheduled) {
      return;
    }
    scheduled = true;
    scheduleImpl(flushPending);
  }

  function enqueue(windowId) {
    if (windowId === null || windowId === undefined || windowId === "") {
      return false;
    }
    pending.add(String(windowId));
    scheduleFlush();
    return true;
  }

  function clear(windowId) {
    if (windowId === null || windowId === undefined || windowId === "") {
      return false;
    }
    return pending.delete(String(windowId));
  }

  function hasPending(windowId) {
    if (windowId === null || windowId === undefined || windowId === "") {
      return false;
    }
    return pending.has(String(windowId));
  }

  function flushPending() {
    scheduled = false;
    let refreshed = 0;
    for (const windowId of Array.from(pending.values())) {
      if (refreshed >= refreshesPerFrame) {
        break;
      }
      if (!pending.has(windowId)) {
        continue;
      }
      pending.delete(windowId);
      if (!canRefreshImpl(windowId)) {
        markPendingImpl(windowId);
        continue;
      }
      refresh(windowId);
      refreshed += 1;
    }
    if (pending.size > 0) {
      scheduleFlush();
    }
    return refreshed;
  }

  function pendingCount() {
    return pending.size;
  }

  return {
    enqueue,
    clear,
    hasPending,
    flushPending,
    pendingCount,
  };
}

/**
 * Attach a host `window.resize` listener that refreshes every visible
 * terminal viewport. The caller supplies the terminal id iterator,
 * predicate, and per-id fit hook so the controller stays decoupled from
 * the IIFE-scoped state in `app.js`.
 *
 * Returns a `dispose` function that detaches the listener — useful for
 * tests, harmless in production (bound to the lifetime of the page).
 */
export function attachHostResizeReflow({
  window,
  terminalIds,
  canRefreshViewport,
  fitTerminal,
  beforeFan,
}) {
  if (!window || typeof window.addEventListener !== "function") {
    throw new TypeError("attachHostResizeReflow requires a DOM window");
  }
  const hasRaf = typeof window.requestAnimationFrame === "function";
  let rafId = null;
  const run = () => {
    rafId = null;
    if (typeof beforeFan === "function") beforeFan();
    for (const windowId of terminalIds()) {
      if (typeof canRefreshViewport === "function" && !canRefreshViewport(windowId)) {
        continue;
      }
      fitTerminal(windowId, true);
    }
  };
  const handler = () => {
    if (hasRaf) {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(run);
    } else {
      run();
    }
  };
  window.addEventListener("resize", handler);
  return () => {
    if (rafId !== null && hasRaf) window.cancelAnimationFrame(rafId);
    window.removeEventListener("resize", handler);
  };
}

/**
 * Re-fit a terminal whenever its CONTAINER element actually changes size.
 *
 * Reflow used to be wired only to specific lifecycle events: the manual
 * drag-resize handler, the host `window.resize` fan-out, and tab/focus
 * activation. Any size change that does NOT go through one of those paths —
 * maximize / restore driven by a server `workspace_state`, restore-from-
 * minimize at the same stored geometry, tile / stack / align, or a
 * `runTerminalActivationSequence` that silently no-opped because it ran
 * against an unsettled (0-size) layout box — left the xterm grid at its old
 * row count. The grown container then renders the xterm background as a black
 * band below the last row (and the backend PTY never learns the new size).
 *
 * A `ResizeObserver` fires AFTER layout settles for ANY cause, so routing it
 * through `fitTerminal` (which already gates on `elementHasLayoutBox` and
 * resyncs the PTY) closes every such gap with a single observer instead of
 * patching each lifecycle event. Notifications coalesce through one animation
 * frame, and an unchanged-size guard prevents the initial `observe()` callback
 * (and any spurious notification) from triggering a redundant fit.
 *
 * `shouldSkip()` lets the caller defer to a bespoke path that already owns
 * reflow — the manual drag-resize handler fits per frame and sends the final
 * geometry on pointer-up, so the observer should not also resync the PTY on
 * every frame while a window is being dragged by its resize handle.
 *
 * Returns a `dispose` function that cancels any pending frame and disconnects
 * the observer.
 */
export function attachContainerResizeReflow({
  element,
  windowId,
  fitTerminal,
  shouldSkip,
  ResizeObserverImpl = typeof ResizeObserver === "function" ? ResizeObserver : null,
  requestFrame,
  cancelFrame,
}) {
  if (!element || typeof ResizeObserverImpl !== "function" || typeof fitTerminal !== "function") {
    return () => {};
  }
  const schedule =
    typeof requestFrame === "function"
      ? requestFrame
      : typeof requestAnimationFrame === "function"
        ? (cb) => requestAnimationFrame(cb)
        : (cb) => {
            cb();
            return null;
          };
  const unschedule =
    typeof cancelFrame === "function"
      ? cancelFrame
      : typeof cancelAnimationFrame === "function"
        ? (id) => cancelAnimationFrame(id)
        : () => {};
  let frame = null;
  let lastWidth = element.clientWidth;
  let lastHeight = element.clientHeight;
  const observer = new ResizeObserverImpl(() => {
    const width = element.clientWidth;
    const height = element.clientHeight;
    if (width === lastWidth && height === lastHeight) return;
    lastWidth = width;
    lastHeight = height;
    if (typeof shouldSkip === "function" && shouldSkip()) return;
    if (frame !== null) return;
    frame = schedule(() => {
      frame = null;
      fitTerminal(windowId, true);
    });
  });
  observer.observe(element);
  return () => {
    if (frame !== null) unschedule(frame);
    observer.disconnect();
  };
}

/**
 * Apply the `.hidden` mutation for a single tab and notify the caller when
 * a hidden -> visible transition occurs against a terminal-bearing window.
 * Returns `true` if the activation hook was fired.
 */
export function applyVisibilityTransition({
  element,
  shouldHide,
  hasTerminal,
  onReveal,
}) {
  if (!element) return false;
  const wasHidden = element.hidden === true;
  setPaneHidden(element, !!shouldHide);
  const becameVisible = wasHidden && !shouldHide;
  if (becameVisible && hasTerminal && typeof onReveal === "function") {
    onReveal();
    return true;
  }
  return false;
}

function idSet(values) {
  const set = new Set();
  for (const value of values || []) {
    if (value === null || value === undefined) continue;
    set.add(String(value));
  }
  return set;
}

function providedIdSet(value) {
  if (!value || typeof value.has !== "function" || typeof value[Symbol.iterator] !== "function") {
    return null;
  }
  return value;
}

/**
 * Classify mounted workspace windows during a project-tab render.
 *
 * Active-project windows are visible, windows that still belong to another
 * project tab stay mounted but hidden, and only windows missing from every
 * project tab are safe to dispose. This keeps inactive terminal xterm
 * runtimes alive so returning to a project can reflow instead of recreating
 * the terminal surface from scratch.
 */
export function classifyProjectWindowVisibility({
  activeWindowIds,
  activeWindowIdSet,
  allProjectWindowIds,
  allProjectWindowIdSet,
  mountedWindowIds,
}) {
  const active = providedIdSet(activeWindowIdSet) || idSet(activeWindowIds);
  const all = providedIdSet(allProjectWindowIdSet) || idSet(allProjectWindowIds);
  const visible = Array.from(active);
  const hidden = [];
  const removed = [];

  for (const windowId of mountedWindowIds || []) {
    const id = String(windowId);
    if (active.has(id)) continue;
    if (all.has(id)) {
      hidden.push(id);
    } else {
      removed.push(id);
    }
  }

  return { visible, hidden, removed };
}

/**
 * Predicate used by both the host resize fan-out and the existing
 * `fitTerminal` short-circuit. Only the current DOM layout controls refresh;
 * surface ownership and actual DOM layout determine visibility.
 */
export function viewportEligibleForRefresh({ element }) {
  if (element && element.isConnected === false) return false;
  if (element && element.hidden) return false;
  return true;
}

/**
 * Re-arm a viewport refresh that was requested while the terminal was
 * temporarily ineligible for refresh (hidden tab, hidden document, or an
 * unsettled layout). The pending flag is caller-owned so app.js can store it
 * on each terminal runtime without this pure helper knowing about terminalMap.
 *
 * Returns true when the pending refresh was consumed. Callers may provide an
 * optional continuation, or schedule the authoritative follow-up themselves.
 */
export function rearmRefreshOnVisible({
  hasPendingRefresh,
  canRefresh,
  clearPendingRefresh,
  scheduleRefresh,
}) {
  const pending =
    typeof hasPendingRefresh === "function"
      ? hasPendingRefresh()
      : Boolean(hasPendingRefresh);
  if (!pending) return false;
  if (typeof canRefresh === "function" && !canRefresh()) return false;
  if (typeof clearPendingRefresh === "function") clearPendingRefresh();
  if (typeof scheduleRefresh === "function") scheduleRefresh();
  return true;
}

/**
 * Resolve caller-owned pending refresh state after an activation attempt.
 *
 * Persisted geometry and the caller-owned authoritative pending flag both
 * require settlement. A failed authoritative attempt must stay pending for a
 * later visibility or layout recovery, while a successful one clears that
 * intent. Ordinary queued redraws are intentionally excluded: they may block
 * the focus fast path, but focus-only failures must not promote them into
 * persistent geometry work.
 */
export function resolveTerminalViewportRefreshSettlement({
  activationRan,
  shouldPersistGeometry = false,
  hasAuthoritativePendingRefresh = false,
} = {}) {
  const authoritative =
    shouldPersistGeometry === true || hasAuthoritativePendingRefresh === true;
  return {
    shouldUpdate: authoritative,
    pending: authoritative && activationRan !== true,
  };
}

/**
 * Route a terminal fit without ever treating a hidden or unresolved grid as
 * authoritative. Persisted requests stay pending until a later visible fit
 * can measure the terminal and publish fresh cols/rows.
 */
export function runTerminalFitRequest({
  persist = false,
  canFit,
  activate,
  markPending,
  clearPending,
}) {
  if (typeof canFit === "function" && !canFit()) {
    if (persist && typeof markPending === "function") {
      markPending();
    }
    return null;
  }
  const activation = typeof activate === "function" ? activate() : null;
  if (persist) {
    if (activation?.ran === true) {
      if (typeof clearPending === "function") {
        clearPending();
      }
    } else if (typeof markPending === "function") {
      markPending();
    }
  }
  return activation;
}

/**
 * A reveal has exactly one authoritative geometry owner. Pending viewport
 * state is consumed first, then every reveal submits one persisted request to
 * the activation scheduler, where an existing frame can OR-coalesce it.
 */
export function runTerminalRevealActivation({
  schedulePendingOutput,
  consumePendingRefresh,
  scheduleActivation,
}) {
  const pendingOutputScheduled =
    typeof schedulePendingOutput === "function" && schedulePendingOutput() === true;
  const options = { shouldPersistGeometry: true };
  const pendingRefreshConsumed =
    typeof consumePendingRefresh === "function" &&
    consumePendingRefresh() === true;
  let activationScheduled = false;
  if (typeof scheduleActivation === "function") {
    scheduleActivation(options);
    activationScheduled = true;
  }
  return { pendingOutputScheduled, pendingRefreshConsumed, activationScheduled };
}

/**
 * Coalesce activation requests targeting the same scheduled frame. Persistence
 * is monotonic: a later authoritative request upgrades existing focus-only
 * work, while later focus-only requests cannot downgrade it. The reason follows
 * the first request at the strongest persistence level.
 */
export function mergeTerminalActivationIntent(currentIntent, nextIntent = {}) {
  const next = {
    shouldPersistGeometry: nextIntent?.shouldPersistGeometry === true,
    reason:
      typeof nextIntent?.reason === "string" && nextIntent.reason.length > 0
        ? nextIntent.reason
        : "focus_activation",
  };
  if (!currentIntent) {
    return next;
  }

  const current = {
    shouldPersistGeometry: currentIntent.shouldPersistGeometry === true,
    reason:
      typeof currentIntent.reason === "string" && currentIntent.reason.length > 0
        ? currentIntent.reason
        : "focus_activation",
  };
  if (!current.shouldPersistGeometry && next.shouldPersistGeometry) {
    return next;
  }
  return current;
}

/**
 * Return the effective activation intent and an empty pending slot. Keeping the
 * state transition pure lets callers consume exactly once from an existing rAF.
 */
export function takeTerminalActivationIntent(pendingIntent) {
  if (!pendingIntent) {
    return { intent: null, pendingIntent: null };
  }
  return {
    intent: mergeTerminalActivationIntent(null, pendingIntent),
    pendingIntent: null,
  };
}

/**
 * Treat loaded document fonts as a one-shot xterm cell-metric invalidation.
 * Runtime ids are read only when the promise resolves, so terminals removed
 * while fonts load are never recreated or updated by a stale callback.
 */
export function observeTerminalFontMetricsReady({
  fontsReady,
  terminalIds,
  canRefresh,
  scheduleFit,
  markPending,
}) {
  if (!fontsReady || typeof fontsReady.then !== "function") {
    return false;
  }
  fontsReady.then(
    () => {
      const currentIds =
        typeof terminalIds === "function" ? Array.from(terminalIds()) : [];
      for (const value of currentIds) {
        const windowId = String(value);
        if (typeof canRefresh === "function" && canRefresh(windowId)) {
          if (typeof scheduleFit === "function") {
            scheduleFit(windowId, true);
          }
        } else if (typeof markPending === "function") {
          markPending(windowId);
        }
      }
    },
    () => {},
  );
  return true;
}

/**
 * SPEC-2008 Phase 26.A regression fix (Issue #2832): a window can be
 * structurally visible (`.hidden = false`, not minimized) yet still have
 * no layout box at the moment the initial-fit `requestAnimationFrame`
 * fires — flex/grid layout has not propagated to the descendants, custom
 * fonts have not loaded, or the workspace is mid-render. In that state
 * `fitAddon.fit()` resolves against a 0-sized parent and silently leaves
 * xterm at its default 80×24 grid; flipping `isReady = true` then flushes
 * `deferredWrites` into that broken grid, producing the Claude-Code
 * startup corruption that ships until the next resize/move.
 *
 * The handshake should defer until the container has a real layout box.
 * `clientWidth` / `clientHeight` is preferred over `getBoundingClientRect`
 * because it ignores transforms and is cheap to read in a rAF callback.
 * `null` / missing elements fall through to `true` so non-DOM callers
 * (e.g. test fixtures without a workspace window registered) do not
 * regress.
 */
export function elementHasLayoutBox(element) {
  if (!element) return true;
  if (typeof element.clientWidth === "number" && typeof element.clientHeight === "number") {
    return element.clientWidth > 0 && element.clientHeight > 0;
  }
  if (typeof element.getBoundingClientRect === "function") {
    const rect = element.getBoundingClientRect();
    return !!rect && rect.width > 0 && rect.height > 0;
  }
  return true;
}

function currentTerminalGrid(terminal) {
  return {
    cols: typeof terminal?.cols === "number" ? terminal.cols : 0,
    rows: typeof terminal?.rows === "number" ? terminal.rows : 0,
  };
}

function fitAddonCanResolveDimensions(fitAddon) {
  if (typeof fitAddon?.proposeDimensions !== "function") return true;
  const dimensions = fitAddon.proposeDimensions();
  return (
    !!dimensions &&
    Number.isFinite(dimensions.cols) &&
    Number.isFinite(dimensions.rows) &&
    dimensions.cols > 0 &&
    dimensions.rows > 0
  );
}

function activationResult({
  ran,
  cols,
  rows,
  fastPath = false,
  gridChanged = false,
  geometrySent = false,
  reason,
}) {
  return {
    ran,
    cols,
    rows,
    fastPath,
    gridChanged,
    geometrySent,
    reason: reason || (ran ? "activated" : "not-run"),
  };
}

function terminalActivationLayoutSnapshot(runtime) {
  const terminal = runtime?.terminal;
  const parent = terminal?.element?.parentElement;
  if (!terminal || !parent || !elementHasLayoutBox(parent)) {
    return null;
  }
  let width = typeof parent.clientWidth === "number" ? parent.clientWidth : 0;
  let height = typeof parent.clientHeight === "number" ? parent.clientHeight : 0;
  if ((width <= 0 || height <= 0) && typeof parent.getBoundingClientRect === "function") {
    const rect = parent.getBoundingClientRect();
    if (width <= 0 && Number.isFinite(rect?.width)) {
      width = rect.width;
    }
    if (height <= 0 && Number.isFinite(rect?.height)) {
      height = rect.height;
    }
  }
  if (width <= 0 || height <= 0) {
    return null;
  }
  const grid = currentTerminalGrid(terminal);
  return {
    width,
    height,
    cols: grid.cols,
    rows: grid.rows,
  };
}

function terminalActivationFastPathState({
  runtime,
  pendingOutputCount = 0,
  hasPendingRefresh = false,
}) {
  if (!runtime || !runtime.terminal || !runtime.fitAddon) {
    return { eligible: false, reason: "runtime-missing", snapshot: null };
  }
  if (runtime.isReady !== true) {
    return { eligible: false, reason: "runtime-not-ready", snapshot: null };
  }
  if (Number(pendingOutputCount) > 0) {
    return { eligible: false, reason: "pending-output", snapshot: null };
  }
  if (hasPendingRefresh === true) {
    return { eligible: false, reason: "pending-refresh", snapshot: null };
  }
  const snapshot = terminalActivationLayoutSnapshot(runtime);
  if (!snapshot) {
    return { eligible: false, reason: "layout-pending", snapshot: null };
  }
  const previous = runtime.lastSuccessfulActivationSnapshot;
  if (!previous) {
    return { eligible: false, reason: "no-previous-snapshot", snapshot };
  }
  if (snapshot.width !== previous.width || snapshot.height !== previous.height) {
    return { eligible: false, reason: "layout-changed", snapshot };
  }
  if (snapshot.cols !== previous.cols || snapshot.rows !== previous.rows) {
    return { eligible: false, reason: "grid-changed", snapshot };
  }
  return { eligible: true, reason: "same-grid", snapshot };
}

/**
 * SPEC-2008 Phase 26.B / FR-056 — terminal activation must render BEFORE
 * fit. Phase 24 activation called fitAddon.fit() first, then scheduled a
 * later viewport refresh. But fitAddon.proposeDimensions() returns
 * `undefined` whenever `_renderService.dimensions.css.cell.width === 0`,
 * which is the state right after a hidden → visible transition (xterm
 * cell metrics are only populated by an actual render). The previous
 * activation therefore became a silent no-op and the viewport stayed
 * stuck on the pre-hidden cols/rows until the next OS resize.
 *
 * This helper centralises the post-activation sequence so the operation
 * shape is testable (`__tests__/terminal-viewport-reflow.test.mjs`) and
 * any future caller (snapshot replay, project switch, manual rehydrate)
 * goes through the same render-before-fit ordering.
 *
 * Steps, in order:
 *   1. `terminal.refresh(0, rows-1)` — force xterm to paint a frame so
 *      `_renderService.dimensions.css.cell.{width,height}` are non-zero.
 *   2. `parentElement.getBoundingClientRect()` — force a synchronous
 *      layout flush before fit reads the container size, otherwise the
 *      previous render's pending style changes can leave the parent
 *      `getComputedStyle` width/height at the pre-visibility value.
 *   3. `fitAddon.fit()` — proposeDimensions now sees non-zero cell width
 *      and returns the correct cols/rows.
 *   4. `sendGeometry(windowId, cols, rows)` — sync backend PTY size.
 *   5. `terminal.focus()` — restore keyboard focus.
 *
 * Returns `{ ran, cols, rows, fastPath, gridChanged, geometrySent, reason }`
 * so tests and UI trace can pin which path executed.
 */
export function runTerminalActivationSequence({
  runtime,
  windowId,
  shouldFocus = true,
  shouldPersistGeometry = true,
  syncGeometryOnGridChange = false,
  allowFastPath = false,
  pendingOutputCount = 0,
  hasPendingRefresh = false,
  sendGeometry,
}) {
  if (!runtime || !runtime.terminal || !runtime.fitAddon) {
    return activationResult({ ran: false, cols: 0, rows: 0, reason: "runtime-missing" });
  }
  const { terminal, fitAddon } = runtime;
  const currentGrid = currentTerminalGrid(terminal);
  // Relative cursor moves were generated for the current grid. A fit must
  // not change their wrap width while asynchronous output is still parsing.
  if (runtime.prepareFit?.() === false) {
    return activationResult({
      ran: false,
      cols: currentGrid.cols,
      rows: currentGrid.rows,
      reason: "output-pending",
    });
  }
  let fullActivationReason = "activated";
  if (allowFastPath && !shouldPersistGeometry) {
    const fastPath = terminalActivationFastPathState({
      runtime,
      pendingOutputCount,
      hasPendingRefresh,
    });
    if (fastPath.eligible) {
      if (shouldFocus) {
        focusTerminal(terminal);
      }
      return activationResult({
        ran: true,
        cols: fastPath.snapshot.cols,
        rows: fastPath.snapshot.rows,
        fastPath: true,
        reason: "same-grid",
      });
    }
    fullActivationReason = fastPath.reason;
  }
  const parent = terminal.element && terminal.element.parentElement;
  if (parent && !elementHasLayoutBox(parent)) {
    return activationResult({
      ran: false,
      cols: currentGrid.cols,
      rows: currentGrid.rows,
      reason: "layout-pending",
    });
  }
  const rowsForRefresh = Math.max((terminal.rows || 1) - 1, 0);
  terminal.refresh(0, rowsForRefresh);
  if (parent && typeof parent.getBoundingClientRect === "function") {
    parent.getBoundingClientRect();
  }
  if (!fitAddonCanResolveDimensions(fitAddon)) {
    return activationResult({
      ran: false,
      cols: currentGrid.cols,
      rows: currentGrid.rows,
      reason: "fit-dimensions-unavailable",
    });
  }
  const buffer = terminal.buffer?.active;
  const wasAtBottom = buffer && buffer.viewportY >= buffer.baseY;
  fitAddon.fit();
  // Reflow can leave a tail reader one line above the new bottom. Restore
  // that intent before the native resize redraw, without moving history readers.
  if (wasAtBottom) terminal.scrollToBottom();
  const fittedGrid = currentTerminalGrid(terminal);
  const gridChanged =
    fittedGrid.cols !== currentGrid.cols || fittedGrid.rows !== currentGrid.rows;
  let geometrySent = false;
  if (
    (shouldPersistGeometry || (syncGeometryOnGridChange && gridChanged)) &&
    typeof sendGeometry === "function"
  ) {
    sendGeometry(windowId, fittedGrid.cols, fittedGrid.rows);
    geometrySent = true;
  }
  if (shouldFocus) {
    focusTerminal(terminal);
  }
  const snapshot = terminalActivationLayoutSnapshot(runtime);
  if (snapshot) {
    runtime.lastSuccessfulActivationSnapshot = snapshot;
  }
  return activationResult({
    ran: true,
    cols: fittedGrid.cols,
    rows: fittedGrid.rows,
    gridChanged,
    geometrySent,
    reason: fullActivationReason,
  });
}

/**
 * Issue #2924: stray `C` byte appears in Claude Code's prompt buffer on
 * launch even though the user pressed nothing. xterm.js can emit `onData`
 * firings before the SPEC-2008 Phase 26.A initial-fit handshake has
 * completed — for example application-response sequences echoed during
 * the deferredWrites flush itself, or focus side-effects raised while the
 * runtime is still resolving its cell metrics. The user reports the
 * symptom is Claude-Code-only, deterministic, single-byte, and a real
 * stdin byte (Backspace removes it, Enter sends it). Mirror the
 * `deferredWrites` readiness contract: while `runtime.isReady === false`,
 * drop the input rather than forwarding it to PTY: deferring would still
 * deliver the contaminant once the handshake completed.
 *
 * What a person types is no contaminant. On a page that was busy while it
 * opened, a key can come before the first fit; it is `typed`, and held on the
 * runtime itself (holdTypedEarly) until takeTypedEarly, so it ends with a
 * terminal that never becomes ready and reaches no other.
 *
 * Returns `{ forward: true }` when the byte stream should be sent to PTY,
 * `{ forward: false, hold: true, reason: <slug> }` when it is to be held, and
 * `{ forward: false, reason: <slug> }` when it should be dropped. The
 * reason is included so callers can emit a structured trace entry that
 * survives `gwt_input_trace` log filtering.
 *
 * The gate is intentionally lenient when no runtime is registered or the
 * runtime predates SPEC-2008 Phase 26.A (no `isReady` field), so non-PTY
 * terminal surfaces and legacy callers keep working unchanged.
 */
export function gateTerminalInputForReadiness({ runtime, data: _data, typed = false }) {
  if (!runtime) return { forward: true };
  if (runtime.isReady === false) {
    if (typed) return { forward: false, hold: true, reason: "typed-before-ready" };
    return { forward: false, reason: "runtime-not-ready" };
  }
  return { forward: true };
}

// A terminal has its size a few frames after it opens. When that took longer,
// its program may ask something else by now, and what was typed is no answer.
const TYPED_EARLY_MS = 2_000;

/** Holds what a person typed into `runtime` before it was ready. */
export function holdTypedEarly(runtime, data, now = performance.now()) {
  runtime.typedEarly ??= { since: now, data: [] };
  runtime.typedEarly.data.push(data);
}

/** The contaminant of #2924. Whatever else is dropped before the first fit is of a person. */
// eslint-disable-next-line no-control-regex
export const isOneAsciiByte = data => /^[\x00-\x7f]$/.test(data);

/** A paste before the first fit is not held, so what is typed around it is only a part. */
export function dropTypedEarly(runtime) {
  runtime.typedEarly = { since: -Infinity, data: [] };
}

/**
 * What was typed into `runtime` before it was ready, key by key and whole. It
 * is nothing when it is old, and when it holds no text: Enter and the arrows
 * alone would choose in a question that nobody has seen yet.
 */
export function takeTypedEarly(runtime, now = performance.now()) {
  const typed = runtime.typedEarly;
  runtime.typedEarly = null;
  if (!typed || now - typed.since > TYPED_EARLY_MS) return [];
  // eslint-disable-next-line no-control-regex
  return typed.data.some(data => /^[^\x00-\x1f\x7f]/.test(data)) ? typed.data : [];
}

const SMALLEST_LETTERS = 5;

/**
 * mobile-remote-access FR-030: a terminal has the size of the screen that used
 * it last. While that is a phone, this page draws it at the phone's columns
 * and rows, so that every fit of the page ends there, until a person uses the
 * terminal here. `refit(id, here)` says whether this page then sizes the
 * terminal; of several pages only the one a person uses does.
 */
export function createPhoneGrids({ refit, release, changed }) {
  const grids = new Map();
  const drop = (windowId, here) => {
    if (!grids.delete(windowId)) return false;
    changed(windowId);
    refit(windowId, here);
    return true;
  };
  return {
    has: (windowId) => grids.has(windowId),
    fitAddon(windowId, terminal, own) {
      const { fontSize } = terminal.options;
      const letters = (size) => {
        if (terminal.options.fontSize !== size) terminal.options.fontSize = size;
      };
      return {
        proposeDimensions: () => grids.get(windowId) ?? own.proposeDimensions(),
        fit() {
          const grid = grids.get(windowId);
          letters(fontSize);
          if (!grid) return own.fit();
          // A tall phone has more lines than a low window here: smaller letters
          // keep the last ones in view.
          for (let size = fontSize; size >= SMALLEST_LETTERS; size -= 1) {
            letters(size);
            const room = own.proposeDimensions();
            if (!room || (room.cols >= grid.cols && room.rows >= grid.rows)) break;
          }
          if (terminal.cols !== grid.cols || terminal.rows !== grid.rows) {
            terminal.resize(grid.cols, grid.rows);
          }
        },
      };
    },
    receive({ id, grid }) {
      if (!grid) return drop(id, false);
      const [cols, rows] = grid;
      const held = grids.get(id);
      if (held?.cols === cols && held.rows === rows) return false;
      grids.set(id, { cols, rows });
      changed(id);
      refit(id, false);
      return true;
    },
    use(windowId) {
      if (!grids.has(windowId)) return false;
      release(windowId);
      return drop(windowId, true);
    },
    /** A restarted gwt does not know the phone's sizes. It names the ones that
     *  still hold when this page sends its own. */
    reconnect() {
      for (const windowId of [...grids.keys()]) drop(windowId, true);
    },
    /** A later terminal can get the id of one that was closed. */
    forget(windowId) {
      grids.delete(windowId);
    },
  };
}
