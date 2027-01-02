import { createToastRegion, mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

// SPEC #3206 — shared floating-toast primitive.
//
// `createToastStack` is the reusable mechanics (mount / push / level rim /
// dismiss / newest-on-top / bounded cap) behind every floating toast region.
// Callers supply the region's class + CSS and map their notice onto push();
// firing, dedup and gating stay in the callers (the primitive is a pure DOM
// sink). It powers the bottom-right `alerts` region (completion / attention /
// board-mention, one managed stack instead of hand-coded offsets).

const DEFAULT_LEVELS = ["info", "success", "warn", "error", "done", "neutral"];

function makeLevelNormalizer(levels, fallback) {
  const set = new Set((levels && levels.length ? levels : DEFAULT_LEVELS).map((l) => l.toLowerCase()));
  const safeFallback = set.has(fallback) ? fallback : [...set][0];
  return (value) => {
    const level = typeof value === "string" ? value.toLowerCase() : "";
    return set.has(level) ? level : safeFallback;
  };
}

/** The corner cards of a page (notification-toast-center FR-027), in `parent`. */
export function createNoticeStack(document, parent) {
  const stack = createToastStack({
    document,
    className: "toast-alerts",
    ariaRole: "status",
    ariaLive: "polite",
    ariaLabel: say`Agent notifications`,
    newestOnTop: true,
    animateDismiss: true,
    // The oldest card leaves first; the history keeps every notice.
    maxRetained: 5,
    levels: ["neutral", "info", "warn", "error", "done"],
    defaultLevel: "neutral",
  });
  stack.mount(parent);
  return stack;
}

/**
 * Create one floating toast region.
 *
 * @param {object} opts
 * @param {Document} opts.document
 * @param {string} opts.className BEM root, e.g. "toast-alerts";
 *   items derive `${className}__item|__title|__message|__dismiss|__list`.
 * @param {string} [opts.styleText] CSS injected once into <head>.
 * @param {string} [opts.styleMarker] attribute used to dedupe the <style>.
 * @param {string} [opts.ariaRole] region role (default "log").
 * @param {string} [opts.ariaLive] region aria-live (default "polite").
 * @param {string} [opts.ariaLabel] region aria-label.
 * @param {number} [opts.maxRetained] retained-item cap; 0 = unbounded.
 * @param {boolean} [opts.newestOnTop] prepend new items (default true).
 * @param {string[]} [opts.levels] allowed level keywords.
 * @param {string} [opts.defaultLevel] fallback level for unknown input.
 * @param {boolean} [opts.dismissOnActivate] remove an item after its
 *   onActivate ran (default true = transient alerts). Pass false to allow repeated activation.
 */
export function createToastStack({
  document,
  className,
  styleText = "",
  styleMarker,
  ariaRole = "log",
  ariaLive = "polite",
  ariaLabel,
  maxRetained = 0,
  newestOnTop = true,
  levels,
  defaultLevel = "info",
  animateDismiss = false,
  dismissMs = 320,
  dismissOnActivate = true,
} = {}) {
  if (!document) {
    throw new Error("createToastStack requires a document");
  }
  if (!className) {
    throw new Error("createToastStack requires a className");
  }
  const normalizeLevel = makeLevelNormalizer(levels, defaultLevel);
  const setTimer = (fn, ms) => {
    const view = document.defaultView;
    const host = view && typeof view.setTimeout === "function" ? view : globalThis;
    return host.setTimeout(fn, ms);
  };
  const rows = createUiStateStore([]);
  const nodes = new Map();
  const actions = new Map();
  let island;
  let serial = 0;
  let dropped = 0;

  function bindRow(id, node) {
    if (node) nodes.set(id, node);
    else nodes.delete(id);
  }

  function props(items) {
    return { rows: items, className, bindRow, activate, dismiss: leave, finish };
  }

  rows.subscribe(items => items, items => {
    const retained = new Set(items.map(item => item.id));
    for (const id of actions.keys()) if (!retained.has(id)) actions.delete(id);
    island?.update(props(items));
  });

  function mount(parent) {
    if (!parent) return null;
    const container = createToastRegion(parent, { className, ariaRole, ariaLive, ariaLabel, styleText, styleMarker });
    island = mountIsland("toast-stack", container, props(rows.read()));
    return container;
  }

  function finish(id) {
    if (nodes.has(id)) rows.update(items => items.filter(item => item.id !== id));
  }

  function leave(id) {
    const row = rows.read().find(item => item.id === id);
    if (!row || row.leaving) return;
    if (!animateDismiss) return finish(id);
    rows.update(items => items.map(item => item === row ? { ...item, leaving: true } : item));
    setTimer(() => finish(id), dismissMs);
  }

  function activate(id) {
    actions.get(id)?.();
    if (dismissOnActivate) leave(id);
  }

  function push(notice) {
    if (!island) return null;
    // Every replacement gets a fresh identity so stale timers cannot retire it.
    const id = ++serial;
    const toastId = notice?.id == null ? null : String(notice.id);
    const activatable = typeof notice?.onActivate === "function";
    if (activatable) actions.set(id, notice.onActivate);
    const row = {
      id, toastId, activatable, level: normalizeLevel(notice?.level),
      title: String(notice?.title || ""), dismissible: notice?.dismissible !== false,
      message: notice?.message == null ? null : String(notice.message),
      source: notice?.source ? String(notice.source) : null,
    };
    rows.update(items => {
      const retained = items.filter(item => toastId === null || item.toastId !== toastId);
      if (maxRetained > 0 && retained.length >= maxRetained) {
        if (newestOnTop) retained.pop();
        else retained.shift();
        dropped++;
      }
      return newestOnTop ? [row, ...retained] : [...retained, row];
    });
    if (notice?.timeoutMs > 0) leaveAfter(id, notice.timeoutMs);
    return nodes.get(id);
  }

  // A card waits behind an open dialog, so its time goes on only in sight.
  function leaveAfter(id, left) {
    if (left <= 0) return leave(id);
    const from = Date.now(), waits = document.querySelector(".modal-backdrop.open");
    setTimer(() => { if (nodes.has(id)) leaveAfter(id, waits ? left : left - (Date.now() - from)); }, Math.min(left, 1000));
  }

  function dismiss(id) {
    if (id == null) return;
    const row = rows.read().find(item => item.toastId === String(id));
    if (row) leave(row.id);
  }

  return Object.freeze({
    mount, push, dismiss,
    count: () => rows.read().length,
    droppedCount: () => dropped,
    clear: () => { if (island) rows.update(() => []); },
  });
}
