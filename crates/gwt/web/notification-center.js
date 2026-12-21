// SPEC #3206 v2 — notification center: bell + unread badge + history drawer.
//
// Every notification the operator can miss (agent completion / attention /
// Board mention / autonomous Issues events / surface errors) is
// recorded here regardless of whether a transient toast was shown (FR-011).
// The center is a pure sink (FR-016): it never decides whether to fire and it
// never dedups the callers' singleton ids. Issue #5016 AC-HS3: a notice whose
// content is identical to a live row (kind, id, level, title, Issue, message)
// is one more occurrence of that row — the row keeps an occurrence count and
// the latest time, and moves to the top. Different content stays separate.
//
// Issue #7520 — one aggregation rule for every level. FR-016's "the history
// does not dedup" means that no event is dropped: each one is counted and
// re-arms unread. It does not mean one row per event. A row is one cause on
// one Issue or surface, and its identity never includes the parts that vary
// between occurrences of that cause (timestamps, durations, request counts):
// errors and keyed surface notices name the cause with `key`; other notices
// use their content, or the caller's `identity` when the text itself varies.
// The row then shows the latest text.
//
// History is session-scoped and in-memory (FR-013). Its immutable model owns
// aggregation, unread state and retention; the shared toast stack renders rows.
// Only explicit dismiss, clear-all and the retained-count cap retire a row.

import { createDetachedIslandContainer, focusWithoutScroll, mountIsland, revealNotification } from "./react/islands.js";
import { createFocusTrap } from "./focus-trap.js";
import { createUiStateStore } from "./ui-state-store.js";

const DEFAULT_MAX_RETAINED = 100;
const HISTORY_LEVELS = ["info", "success", "warn", "error", "done", "neutral"];

// Issue #7732 (SPEC #7007 item 211, US-5) — every notice is one of three
// categories. A decision waits for the user, a completion report says that
// work finished, and everything else is information.
const NOTIFICATION_CATEGORIES = Object.freeze(["decision", "report", "info"]);

/**
 * The one place a notice's category is decided, for every `record*` call. A
 * source that knows its category names it with `category`; the others are
 * read from what they already carry: a `needs_human` transition or an agent waiting for input is
 * a decision, a `done` notice is a completion report.
 */
function notificationCategory(notice) {
  if (NOTIFICATION_CATEGORIES.includes(notice?.category)) return notice.category;
  if (notice?.transition === "needs_human" || notice?.kind === "needs_human"
    || (notice?.kind === "attention" && notice.level === "warn")) return "decision";
  return notice?.level === "done" ? "report" : "info";
}
const CATEGORY_LABEL = {
  decision: "Decision",
  report: "Completion report",
  info: "Info",
};

function countByCategory(rows) {
  const counts = { decision: 0, report: 0, info: 0 };
  for (const row of rows) counts[row.category] += 1;
  return counts;
}

/** Session history data, independent of the drawer or its DOM lifetime. */
export function createNotificationHistory({ maxRetained = DEFAULT_MAX_RETAINED, now = () => new Date() } = {}) {
  const store = createUiStateStore({ rows: [], dropped: 0, open: false, unreadCount: 0, unreadHasError: false,
    categoryCounts: countByCategory([]) });
  // Commands stay outside snapshots; retained row IDs own their callbacks.
  const activations = new Map();
  let nextId = 0;

  function publish(next) {
    const dropped = maxRetained > 0 ? Math.max(0, next.rows.length - maxRetained) : 0;
    const rows = dropped ? next.rows.slice(0, maxRetained) : next.rows;
    const retained = new Set(rows.map(row => row.id));
    for (const id of activations.keys()) if (!retained.has(id)) activations.delete(id);
    store.update(() => ({ ...next, rows, dropped: next.dropped + dropped,
      unreadCount: rows.filter(row => row.unread).length,
      categoryCounts: countByCategory(rows),
      unreadHasError: rows.some(row => row.unread && row.level === "error") }));
  }

  function record(notice, surface = false, incrementOccurrence = false) {
    if (!notice) return null;
    const state = store.read();
    const level = HISTORY_LEVELS.includes(notice.level) ? notice.level : "info";
    const title = notice.title || "Notification";
    const message = notice.message == null ? null : String(notice.message);
    const key = surface && notice.key != null ? String(notice.key) : "";
    const projectRoot = notice.projectRoot || null;
    const identity = surface ? null : JSON.stringify([
      notice.kind == null ? "" : String(notice.kind), notice.id == null ? "" : String(notice.id),
      level, title, notice.issueNumber || "", notice.identity == null ? message : ["identity", String(notice.identity)],
    ]);
    const previous = state.rows.find(row => row.projectRoot === projectRoot &&
      (surface ? key && row.surface && row.key === key : !row.surface && row.identity === identity));
    const id = previous?.id ?? ++nextId;
    if (typeof notice.onActivate === "function") activations.set(id, notice.onActivate);
    else if (surface) activations.delete(id);
    const needsAttention = !surface || incrementOccurrence || !previous || previous.resolved
      || previous.level !== level || previous.title !== title || (previous.message ?? "") !== (message ?? "");
    // A keyed status refresh changes the live presentation, not the event history.
    // A repeated stall is an occurrence even when it does not re-arm unread.
    const latestAt = now().toISOString();
    const append = !previous || !surface || incrementOccurrence || notice.occurrence === true;
    const original = notice.originalMessage ?? message;
    const occurrences = append ? [...(previous?.occurrences ?? []), {
      at: latestAt, title, message: original, details: notice.details && notice.details !== original ? String(notice.details) : null,
    }] : previous.occurrences;
    const row = { id, surface, key, identity, projectRoot,
      kind: surface ? incrementOccurrence ? "error" : "surface-notice" : notice.kind == null ? "" : String(notice.kind),
      level, category: notificationCategory({ ...notice, level }),
      title: previous && incrementOccurrence && notice.title == null ? previous.title : title,
      message: previous && incrementOccurrence && notice.message == null ? previous.message : message,
      issueNumber: surface ? null : notice.issueNumber || null,
      details: surface && notice.details ? String(notice.details) : null,
      latestAt, occurrences, count: occurrences.length,
      resolved: false, unread: !!previous?.unread || (!state.open && needsAttention),
      activatable: activations.has(id) };
    const rows = surface && previous
      ? state.rows.map(entry => entry.id === id ? row : entry)
      : [row, ...state.rows.filter(entry => entry.id !== id)];
    publish({ ...state, rows });
    return id;
  }

  function dismiss(id) {
    const state = store.read();
    if (!state.rows.some(row => row.id === id)) return false;
    publish({ ...state, rows: state.rows.filter(row => row.id !== id) });
    return true;
  }

  function keyedRow(key, projectRoot = null) {
    return key == null || String(key) === "" ? null : store.read().rows.find(row => row.surface && row.projectRoot === projectRoot && row.key === String(key));
  }

  return Object.freeze({
    read: store.read, subscribe: store.subscribe,
    record: notice => record(notice),
    recordSurfaceNotice: notice => record(notice, true),
    recordError: notice => notice ? record({ ...notice, level: "error" }, true, true) : null,
    activate: id => activations.get(id)?.(),
    dismiss,
    keyedRow,
    resolveError(key, projectRoot) {
      const row = keyedRow(key, projectRoot);
      if (!row) return false;
      const state = store.read();
      publish({ ...state, rows: state.rows.map(entry => entry.id === row.id ? { ...entry, resolved: true, unread: false } : entry) });
      return true;
    },
    removeNotice: key => { const row = keyedRow(key); return row ? dismiss(row.id) : false; },
    setOpen(open) {
      const state = store.read();
      if (state.open === open) return;
      publish({ ...state, open, rows: open ? state.rows.map(row => row.unread ? { ...row, unread: false } : row) : state.rows });
    },
    clearAll: () => publish({ ...store.read(), rows: [] }),
  });
}

/**
 * @param {object} opts
 * @param {Document} opts.document
 * @param {number} [opts.maxRetained] retained-row cap (default 100)
 * @param {Function} [opts.focusTrap] createFocusTrap-compatible factory
 * @param {() => Date} [opts.now] clock (tests)
 */
export function createNotificationCenter({
  document,
  maxRetained = DEFAULT_MAX_RETAINED,
  focusTrap = createFocusTrap,
  now = () => new Date(),
} = {}) {
  if (!document) {
    throw new Error("createNotificationCenter requires a document");
  }

  const renderedRows = new Map();
  const bindRow = (id, node) => {
    if (node) renderedRows.set(id, node);
    else renderedRows.delete(id);
  };

  let drawer = null;
  const history = createNotificationHistory({ maxRetained, now });
  let focusReturn = null;
  let releaseFocusTrap = null;
  const unreadListeners = new Set();
  const openListeners = new Set();
  const unreadCount = () => history.read().unreadCount;
  const unreadHasError = () => history.read().unreadHasError;

  function notifyUnread() {
    const count = unreadCount();
    const hasError = unreadHasError();
    for (const listener of unreadListeners) {
      try {
        listener(count, hasError);
      } catch (error) {
        console.error("notification-center unread listener failed", error);
      }
    }
  }

  function notifyOpen() {
    for (const listener of openListeners) {
      try {
        listener(history.read().open);
      } catch (error) {
        console.error("notification-center open listener failed", error);
      }
    }
  }

  function mount(parent) {
    if (!parent || drawer) {
      return drawer;
    }
    const props = {
      parent, drawerRef: node => { drawer = node; }, close, clearAll,
      categories: NOTIFICATION_CATEGORIES, categoryLabels: CATEGORY_LABEL,
      bindRow, activate: history.activate, dismiss: history.dismiss,
    };
    let island;
    let previousRows = history.read().rows;
    history.subscribe(state => state, ({ rows, categoryCounts, open }) => {
      const view = { ...props, rows, categoryCounts, open };
      if (island) island.update(view);
      else island = mountIsland("notification-center", createDetachedIslandContainer(document), view);
      if (rows !== previousRows) {
        previousRows = rows;
        notifyUnread();
      }
    });
    return drawer;
  }

  /**
   * Record one notification into the history.
   * `notice` = { kind, level, title?, message?, issueNumber?, identity?, onActivate? }.
   * Callers' `id` / `timeoutMs` are deliberately NOT forwarded as toast ids and
   * the history never auto-expires; `id` only separates content identities.
   */
  function record(notice) {
    return drawer ? renderedRows.get(history.record(notice)) ?? null : null;
  }

  function recordSurfaceNotice(notice) {
    return drawer ? renderedRows.get(history.recordSurfaceNotice(notice)) ?? null : null;
  }

  function recordError(notice) {
    return drawer ? renderedRows.get(history.recordError(notice)) ?? null : null;
  }

  function open(key, projectRoot) {
    if (!history.read().open) {
      history.setOpen(true);
      focusReturn = document.activeElement;
      if (drawer) {
        focusWithoutScroll(drawer);
        if (typeof releaseFocusTrap === "function") {
          releaseFocusTrap();
        }
        releaseFocusTrap = focusTrap(drawer, { document });
      }
      notifyOpen();
    }
    if (key == null) return;
    const row = history.keyedRow(key, projectRoot);
    const entry = row && renderedRows.get(row.id);
    if (!entry) return false;
    revealNotification(entry);
    return true;
  }

  function close() {
    if (!history.read().open) {
      return;
    }
    history.setOpen(false);
    if (typeof releaseFocusTrap === "function") {
      releaseFocusTrap();
      releaseFocusTrap = null;
    }
    focusWithoutScroll(focusReturn);
    focusReturn = null;
    notifyOpen();
  }

  function toggle() {
    if (history.read().open) {
      close();
    } else {
      open();
    }
  }

  function clearAll() {
    history.clearAll();
  }

  function onUnreadChange(listener) {
    if (typeof listener !== "function") {
      return () => {};
    }
    unreadListeners.add(listener);
    return () => unreadListeners.delete(listener);
  }

  function onOpenChange(listener) {
    if (typeof listener !== "function") {
      return () => {};
    }
    openListeners.add(listener);
    return () => openListeners.delete(listener);
  }

  return Object.freeze({
    mount,
    record,
    recordSurfaceNotice,
    recordError,
    resolveError: history.resolveError,
    removeNotice: history.removeNotice,
    open,
    close,
    toggle,
    isOpen: () => history.read().open,
    unreadCount,
    unreadHasError,
    clearAll,
    onUnreadChange,
    onOpenChange,
    read: history.read,
    subscribe: history.subscribe,
    count: () => history.read().rows.length,
    droppedCount: () => history.read().dropped,
    element: () => drawer,
  });
}
