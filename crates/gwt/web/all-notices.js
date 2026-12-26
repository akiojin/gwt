import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { NOTIFICATION_CATEGORIES, CATEGORY_LABEL, countByCategory } from "./notification-center.js";
import { createUiStateStore } from "./ui-state-store.js";

// The notices of every open project and of this machine
// (notification-toast-center FR-033 to FR-037). gwt keeps the list and sends
// it whole once and then only what changed; this keeps it, counts it for the
// bell and draws it. Reading or dismissing a row asks gwt, whose answer every
// page gets, so no page counts on its own.

const LEAD = "What the PM and the agents reported in every open project.";

function withChange(list, { full, notices = [], removed = [], dropped = 0 }) {
  if (!full && !list.loaded) return list;
  const rows = new Map(full ? [] : list.rows.map(row => [row.id, row]));
  for (const id of removed) rows.delete(id);
  for (const row of notices) rows.set(row.id, row);
  return { loaded: true, dropped, rows: [...rows.values()].sort((a, b) => Date.parse(b.latest_at) - Date.parse(a.latest_at)) };
}

/**
 * @param {object} opts
 * @param {Document} opts.document
 * @param {(message: object) => void} opts.send
 * @param {(projectKey: string) => string} opts.projectName
 * @param {(notice: object) => void} opts.open opens what a notice names
 * @param {() => void} opts.openSettings
 * @param {(bell: {count: number, decisions: number, hasError: boolean}) => void} opts.onCount
 */
export function createAllNotices({ document, send, projectName, open, openSettings, onCount, now = () => new Date() }) {
  const element = createDetachedIslandContainer(document);
  const store = createUiStateStore({ loaded: false, dropped: 0, rows: [] });
  let filter = "all";
  let shown = false;
  let island = null;

  const mark = (ids, action) => { if (ids.length) send({ kind: "mark_notices", ids, action }); };
  const find = id => store.read().rows.find(row => row.id === id);
  const unread = () => store.read().rows.filter(row => row.unread);

  function shownRow(row) {
    return {
      id: row.id, level: row.level, category: row.category, kind: row.window_id ? "attention" : "issue-monitor",
      surface: false, key: "", title: row.title ?? "Issues", genericTitle: !row.title, message: row.message,
      project: row.project_key === null ? null : projectName(row.project_key), issueNumber: row.issue_number,
      count: row.count, occurrences: row.times.map(at => ({ at })), latestAt: row.latest_at,
      details: row.details, hadDetails: row.had_details, unread: row.unread, resolved: row.resolved, activatable: true,
    };
  }

  function draw() {
    if (!shown) return;
    const { rows, dropped } = store.read();
    const view = {
      rows: rows.map(shownRow), dropped, filter, now: now(), unread: unread().length, lead: LEAD, openSettings,
      categories: NOTIFICATION_CATEGORIES, categoryLabels: CATEGORY_LABEL, categoryCounts: countByCategory(rows),
      ...actions,
    };
    if (island) island.update(view);
    else island = mountIsland("notification-center", element, view);
  }

  const markRead = id => { if (find(id)?.unread) mark([id], "read"); };
  const actions = {
    bindRow: () => {},
    markRead,
    activate(id) {
      const row = find(id);
      markRead(id);
      if (row) open(row);
    },
    markAllRead: () => mark(unread().map(row => row.id), "read"),
    dismiss: id => mark([id], "dismiss"),
    clear: () => mark(store.read().rows.filter(row => filter === "all" || row.category === filter).map(row => row.id), "dismiss"),
    setFilter(next) { filter = next; draw(); },
  };

  store.subscribe(state => state.rows, () => {
    const waiting = unread();
    onCount({
      count: waiting.length,
      decisions: waiting.filter(row => row.category === "decision").length,
      hasError: waiting.some(row => row.level === "error"),
    });
    draw();
  });

  return {
    element,
    receive(event) {
      if (event?.kind !== "notice_list") return false;
      store.update(list => withChange(list, event));
      return true;
    },
    // The screen is drawn only while it shows.
    setShown(next) {
      shown = next;
      draw();
    },
    // The names of the projects arrive on their own.
    refresh: draw,
  };
}
