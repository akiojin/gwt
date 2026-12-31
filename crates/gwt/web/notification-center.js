// SPEC #3206 v2 — notification center: bell + unread badge + history screen
// (specs/gui/notification-toast-center.md v4).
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
// The immutable history model owns aggregation, unread state and retention; the
// React screen renders its rows. Unread is per row (FR-014): showing the
// screen reads nothing, using or opening a row does. Only explicit dismiss,
// clear and the retained-count cap retire a row. `storage` keeps the rows
// across a reload (FR-032).

import { createIslandContainer, mountIsland, placeIslandContainer, revealNotification } from "./react/islands.js";
import { shownNotice } from "./notice-list.js";
import { createUiStateStore } from "./ui-state-store.js";
import { isPastNotice } from "./recent.js";
import { say } from "./say.js";

const DEFAULT_MAX_RETAINED = 100;
const HISTORY_LEVELS = ["info", "success", "warn", "error", "done", "neutral"];

// Issue #7732 (SPEC #7007 item 211, US-5) — every notice is one of three
// categories. A decision waits for the user, a completion report says that
// work finished, and everything else is information. Issue #8522: the source
// decides the category and names it with `category`; the center shows that
// value and never infers one. A notice without a category is information.
export const NOTIFICATION_CATEGORIES = Object.freeze(["decision", "report", "info"]);
export const CATEGORY_LABEL = Object.freeze({
  decision: say`Needs you`,
  report: say`Finished`,
  info: say`Info`,
});

/** What the bell and the category tabs count. The bell tells nothing of days ago (FR-048). */
export function countNotices(rows, now) {
  const unread = rows.filter(row => row.unread && !isPastNotice(row, now));
  const categoryCounts = { decision: 0, report: 0, info: 0 };
  for (const row of rows) categoryCounts[row.category] += 1;
  return {
    unreadCount: unread.length,
    unreadDecisions: unread.filter(row => row.category === "decision").length,
    unreadHasError: unread.some(row => row.level === "error"),
    categoryCounts,
  };
}

// cyrb53, a 53-bit string hash. A row is matched by this value and not by its
// key or identity, because those can hold a whole diagnostic that must not be
// written to storage.
function matchValue(parts) {
  const text = JSON.stringify(parts);
  let high = 0xdeadbeef;
  let low = 0x41c6ce57;
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    high = Math.imul(high ^ code, 2654435761);
    low = Math.imul(low ^ code, 1597334677);
  }
  high = Math.imul(high ^ (high >>> 16), 2246822507) ^ Math.imul(low ^ (low >>> 13), 3266489909);
  low = Math.imul(low ^ (low >>> 16), 2246822507) ^ Math.imul(high ^ (high >>> 13), 3266489909);
  return (4294967296 * (2097151 & low) + (high >>> 0)).toString(36);
}

const surfaceMatch = (key, projectRoot) => matchValue(["surface", projectRoot ?? null, String(key)]);

function targetOf(notice) {
  if (notice.target) return notice.target;
  return Number.isInteger(notice.issueNumber) && notice.issueNumber > 0
    ? { type: "issue", number: notice.issueNumber } : null;
}

/**
 * History data, independent of the screen or its DOM lifetime.
 *
 * `openTarget(target)` opens what a notice names: `{type: "issue", number}`,
 * `{type: "window", id}` or `{type: "surface", surface}`. A notice can also
 * bring its own `onActivate`, which lives as long as the page.
 */
export function createNotificationHistory({
  maxRetained = DEFAULT_MAX_RETAINED, now = () => new Date(), openTarget = null, projectName = () => "", saved = null,
} = {}) {
  // Commands stay outside snapshots; retained row IDs own their callbacks.
  const activations = new Map();
  let nextId = 0;
  const summarize = (rows, dropped, open) => ({ rows, dropped, open, ...countNotices(rows, now()) });
  const canOpen = (id, target) => activations.has(id) || Boolean(target && openTarget);
  const restoredRows = (saved?.rows ?? []).slice(0, maxRetained > 0 ? maxRetained : undefined).map(row => {
    const id = ++nextId;
    return { ...row, id, key: "", details: null, restored: true, toastId: null, activatable: canOpen(id, row.target) };
  });
  const store = createUiStateStore(summarize(restoredRows, saved?.dropped ?? 0, false));

  function publish({ rows, dropped, open }) {
    const overflow = maxRetained > 0 ? Math.max(0, rows.length - maxRetained) : 0;
    const kept = overflow ? rows.slice(0, maxRetained) : rows;
    const retained = new Set(kept.map(row => row.id));
    for (const id of activations.keys()) if (!retained.has(id)) activations.delete(id);
    store.update(() => summarize(kept, dropped + overflow, open));
  }

  function updateRows(change) {
    const state = store.read();
    publish({ ...state, rows: state.rows.map(change) });
  }

  function record(notice, surface = false, incrementOccurrence = false) {
    if (!notice) return null;
    const state = store.read();
    const level = HISTORY_LEVELS.includes(notice.level) ? notice.level : "info";
    const title = notice.title || say`Notification`;
    const message = notice.message == null ? null : String(notice.message);
    const key = surface && notice.key != null ? String(notice.key) : "";
    const projectRoot = notice.projectRoot || null;
    const kind = surface ? incrementOccurrence ? "error" : "surface-notice" : notice.kind == null ? "" : String(notice.kind);
    const match = !surface ? matchValue(["notice", projectRoot,
      kind, notice.id == null ? "" : String(notice.id),
      level, title, notice.issueNumber || "", notice.identity == null ? message : ["identity", String(notice.identity)],
    ]) : key ? surfaceMatch(key, projectRoot) : null;
    const previous = match && state.rows.find(row => row.match === match);
    const id = previous?.id ?? ++nextId;
    if (typeof notice.onActivate === "function") activations.set(id, notice.onActivate);
    else if (surface) activations.delete(id);
    const target = targetOf(notice) ?? (surface ? null : previous?.target ?? null);
    const toastId = notice.id == null ? null : String(notice.id);
    const details = surface && notice.details ? String(notice.details) : null;
    const changed = !previous || previous.resolved || previous.level !== level || previous.title !== title
      || (previous.message ?? "") !== (message ?? "");
    // A page that starts reports its current conditions again (`condition`).
    // The first such report of a restored row is no new occurrence.
    if (previous?.restored && !changed && notice.condition) {
      updateRows(row => row.id === id
        ? { ...row, key, details, target, toastId, restored: false, activatable: canOpen(id, target) } : row);
      return id;
    }
    // A keyed status refresh changes the live presentation, not the event history.
    // A repeated stall is an occurrence even when it does not re-arm unread.
    const latestAt = now().toISOString();
    const append = !previous || !surface || incrementOccurrence || notice.occurrence === true;
    const original = notice.originalMessage ?? message;
    const occurrences = append ? [...(previous?.occurrences ?? []), {
      at: latestAt, title, message: original, details: notice.details && notice.details !== original ? String(notice.details) : null,
    }] : previous.occurrences;
    const project = notice.project === undefined ? projectName() || "" : notice.project;
    const row = { id, match: match ?? `row-${latestAt}-${id}`, surface, key, projectRoot, project, kind,
      level, category: NOTIFICATION_CATEGORIES.includes(notice.category) ? notice.category : "info",
      title: previous && incrementOccurrence && notice.title == null ? previous.title : title,
      message: previous && incrementOccurrence && notice.message == null ? previous.message : message,
      // The title only names where the notice comes from, so the row leads
      // with its message.
      genericTitle: Boolean(notice.genericTitle && message),
      issueNumber: notice.issueNumber || null, target, toastId, details,
      latestAt, occurrences, count: (previous?.count ?? 0) + (append ? 1 : 0),
      resolved: false, restored: false,
      unread: !!previous?.unread || !surface || incrementOccurrence || changed,
      activatable: canOpen(id, target) };
    const rows = surface && previous
      ? state.rows.map(entry => entry.id === id ? row : entry)
      : [row, ...state.rows.filter(entry => entry.id !== id)];
    publish({ ...state, rows });
    return id;
  }

  function keep(predicate) {
    const state = store.read();
    const rows = state.rows.filter(predicate);
    if (rows.length === state.rows.length) return false;
    publish({ ...state, rows });
    return true;
  }

  function markRead(predicate) {
    if (store.read().rows.some(row => row.unread && predicate(row))) {
      updateRows(row => row.unread && predicate(row) ? { ...row, unread: false } : row);
    }
  }

  function keyedRow(key, projectRoot = null) {
    if (key == null || String(key) === "") return null;
    const match = surfaceMatch(key, projectRoot);
    return store.read().rows.find(row => row.match === match);
  }

  const dismiss = id => keep(row => row.id !== id);
  return Object.freeze({
    read: store.read, subscribe: store.subscribe,
    record: notice => record(notice),
    recordSurfaceNotice: notice => record(notice, true),
    recordError: notice => notice ? record({ ...notice, level: "error" }, true, true) : null,
    /** Reads the row and opens what it names. */
    activate(id) {
      const row = store.read().rows.find(entry => entry.id === id);
      const run = activations.get(id);
      markRead(entry => entry.id === id);
      if (run) run();
      else if (row?.activatable) openTarget(row.target);
    },
    markRead: id => markRead(row => row.id === id),
    markAllRead: () => markRead(row => !isPastNotice(row, now())),
    dismiss,
    keyedRow,
    resolveError(key, projectRoot) {
      const row = keyedRow(key, projectRoot);
      if (!row) return false;
      updateRows(entry => entry.id === row.id ? { ...entry, resolved: true, unread: false } : entry);
      return true;
    },
    setOpen(open) {
      const state = store.read();
      if (state.open !== open) publish({ ...state, open });
    },
    clear: (goes = () => true) => keep(row => !goes(row)),
    applyRemoteChange({ removed, read }) {
      const gone = new Set(removed);
      const seen = new Set(read);
      markRead(row => seen.has(row.match));
      keep(row => !gone.has(row.match));
    },
  });
}

/**
 * The screen of the history. The page places `element` through `setHost`;
 * `show` and `hide` ask the page to bring the screen up or to go back.
 *
 * @param {object} opts
 * @param {number} [opts.maxRetained] retained-row cap (default 100)
 * @param {() => Date} [opts.now] clock (tests)
 * @param {() => void} [opts.show]
 * @param {() => void} [opts.hide]
 * @param {(target: object) => void} [opts.openTarget]
 * @param {() => string} [opts.projectName] the project a notice without `project` belongs to
 * @param {object} [opts.storage] see notification-storage.js
 * @param {{list: object, includes: (row: object) => boolean, open: (row: object) => void}} [opts.kept]
 *   the notices gwt keeps (notice-list.js), which of them belong here and how one opens
 * @param {(id: number, toastId: string | null) => void} [opts.onSettled] a notice was read, resolved or removed
 */
export function createNotificationCenter({
  maxRetained = DEFAULT_MAX_RETAINED,
  now = () => new Date(),
  show = null,
  hide = null,
  openTarget = null,
  projectName,
  storage = null,
  kept = null,
  onSettled = () => {},
} = {}) {
  const renderedRows = new Map();
  const bindRow = (id, node) => {
    if (node) renderedRows.set(id, node);
    else renderedRows.delete(id);
  };

  let element = null;
  let island = null;
  let parking = null;
  let footer = null;
  let filter = "all";
  // Whether what is more than three days old is in sight (FR-048).
  let earlier = false;
  const history = createNotificationHistory({ maxRetained, now, openTarget, projectName, saved: storage?.load() });
  const unreadListeners = new Set();
  const openListeners = new Set();
  const unreadCount = () => read().unreadCount;
  const unreadDecisions = () => read().unreadDecisions;
  const unreadHasError = () => read().unreadHasError;

  // The rows of the page itself and those gwt keeps, as one history (FR-038).
  // gwt names its rows with text, the page numbers its own.
  // What gwt dropped is counted for all projects together, so Home says it.
  const keptRows = () => kept ? kept.list.read().rows.filter(kept.includes) : [];
  const name = () => projectName?.() ?? "";
  let drawnName = null;
  const isKept = id => typeof id === "string";
  function read() {
    const own = history.read();
    const others = keptRows();
    // A notice can have grown old since the last change.
    if (!others.length) return { ...own, ...countNotices(own.rows, now()) };
    const rows = [...own.rows, ...others.map(row => shownNotice(row, row.project_key === null ? null : name()))]
      .sort((a, b) => Date.parse(b.latestAt) - Date.parse(a.latestAt));
    return { ...own, rows, ...countNotices(rows, now()) };
  }

  function markRead(id) {
    if (isKept(id)) kept.list.markRead([id]);
    else history.markRead(id);
  }

  function activate(id) {
    if (!isKept(id)) { history.activate(id); return; }
    const row = kept.list.find(id);
    markRead(id);
    if (row) kept.open(row);
  }

  function dismiss(id) {
    if (isKept(id)) kept.list.dismiss([id]);
    else history.dismiss(id);
  }

  function markAllRead() {
    history.markAllRead();
    kept?.list.markRead(keptRows().filter(row => !isPastNotice(row, now())).map(row => row.id));
  }

  /** What is folded stays, unless `all` says otherwise (FR-048). */
  function clear(category, { all = earlier } = {}) {
    const goes = row => (!category || row.category === category) && (all || !isPastNotice(row, now()));
    history.clear(goes);
    kept?.list.dismiss(keptRows().filter(goes).map(row => row.id));
  }

  function notify(listeners, ...values) {
    for (const listener of listeners) {
      try {
        listener(...values);
      } catch (error) {
        console.error("notification-center listener failed", error);
      }
    }
  }

  function view() {
    const { rows, categoryCounts, dropped, unreadCount: unread } = read();
    return {
      rows, categoryCounts, dropped, unread, filter, now: now(),
      categories: NOTIFICATION_CATEGORIES, categoryLabels: CATEGORY_LABEL,
      bindRow, bindFooter: node => { footer = node; },
      activate, dismiss, markRead, markAllRead, setFilter,
      clear: () => clear(filter === "all" ? null : filter),
      earlier, setEarlier,
    };
  }

  function draw() {
    drawnName = name();
    if (island) island.update(view());
    else if (element) island = mountIsland("notification-center", element, view());
  }

  function setFilter(next) {
    filter = next;
    draw();
  }

  function setEarlier(next) {
    earlier = next;
    draw();
  }

  function settleToasts(previousRows, rows) {
    const current = new Map(rows.map(row => [row.id, row]));
    for (const row of previousRows) {
      if (!row.unread || current.get(row.id)?.unread) continue;
      // A card can already show a newer notice of the same id.
      const replaced = row.toastId && rows.some(other => other.id !== row.id && other.unread && other.toastId === row.toastId);
      onSettled(row.id, replaced ? null : row.toastId);
    }
  }

  function mount(parent) {
    if (!parent || element) return element;
    parking = parent;
    element = createIslandContainer(parent);
    placeIslandContainer(element, null, parking);
    let previousRows = history.read().rows;
    history.subscribe(state => state, ({ rows, dropped }) => {
      draw();
      if (rows !== previousRows) {
        const before = previousRows;
        previousRows = rows;
        storage?.save({ rows, dropped });
        notify(unreadListeners, unreadCount(), unreadHasError());
        settleToasts(before, rows);
      }
    });
    storage?.onRemoteChange(history.applyRemoteChange);
    let keptBefore = keptRows();
    kept?.list.subscribe(() => {
      const rows = keptRows();
      if (rows.length === keptBefore.length && rows.every((row, index) => row === keptBefore[index])) return;
      keptBefore = rows;
      draw();
      notify(unreadListeners, unreadCount(), unreadHasError());
    });
    return element;
  }

  function setHost(host) {
    if (!element) return;
    placeIslandContainer(element, host, parking);
    if (history.read().open === Boolean(host)) return;
    history.setOpen(Boolean(host));
    // The screen counts anew, and the bell says the same.
    notify(unreadListeners, unreadCount(), unreadHasError());
    notify(openListeners, Boolean(host));
  }

  // Rows enter the history only once the screen exists, so none is recorded
  // before the page can show it.
  const recorder = method => notice => element ? history[method](notice) : null;

  /** `target` is the key of a notice of this page, or `{state}` for what gwt says lasts. */
  function open(target, projectRoot) {
    if (!history.read().open) (show ?? (() => setHost(parking)))();
    if (target == null) return undefined;
    const row = target.state
      ? keptRows().find(kept => kept.state === target.state && !kept.resolved)
      : history.keyedRow(target, projectRoot);
    if (!row) return false;
    if (filter !== "all" && filter !== row.category) setFilter("all");
    if (!earlier && isPastNotice(row, now())) setEarlier(true);
    const entry = renderedRows.get(row.id);
    if (!entry) return false;
    markRead(row.id);
    revealNotification(entry);
    return true;
  }

  function close() {
    if (history.read().open) (hide ?? (() => setHost(null)))();
  }

  function subscribeTo(listeners) {
    return listener => {
      if (typeof listener !== "function") return () => {};
      listeners.add(listener);
      return () => listeners.delete(listener);
    };
  }

  return Object.freeze({
    mount,
    setHost,
    record: recorder("record"),
    recordSurfaceNotice: recorder("recordSurfaceNotice"),
    recordError: recorder("recordError"),
    resolveError: history.resolveError,
    activate,
    open,
    close,
    toggle: () => (history.read().open ? close() : open()),
    isOpen: () => history.read().open,
    unreadCount,
    unreadDecisions,
    unreadHasError,
    markAllRead,
    clearAll: () => clear(null, { all: true }),
    onUnreadChange: subscribeTo(unreadListeners),
    onOpenChange: subscribeTo(openListeners),
    read,
    // The name of the project can arrive after its notices.
    projectNamed() { if (drawnName !== name()) draw(); },
    count: () => read().rows.length,
    droppedCount: () => read().dropped,
    element: () => element,
    footer: () => footer,
    rowElement: id => renderedRows.get(id) ?? null,
  });
}
