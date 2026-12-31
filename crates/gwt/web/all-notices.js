import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { NOTIFICATION_CATEGORIES, CATEGORY_LABEL, countNotices } from "./notification-center.js";
import { createNoticeList, shownNotice } from "./notice-list.js";
import { isPastNotice } from "./recent.js";

// The Notifications screen of Home: the notices of every open project and of
// this machine (notification-toast-center FR-037).

const LEAD = "What the PM and the agents reported in every open project.";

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
  const list = createNoticeList({ send });
  let filter = "all";
  let shown = false;
  let island = null;

  function draw() {
    if (!shown) return;
    const { rows, dropped } = list.read();
    const { unreadCount, categoryCounts } = countNotices(rows, now());
    const view = {
      rows: rows.map(row => shownNotice(row, row.project_key === null ? null : projectName(row.project_key))),
      dropped, filter, now: now(), unread: unreadCount, lead: LEAD, openSettings,
      categories: NOTIFICATION_CATEGORIES, categoryLabels: CATEGORY_LABEL, categoryCounts,
      ...actions,
    };
    if (island) island.update(view);
    else island = mountIsland("notification-center", element, view);
  }

  const actions = {
    bindRow: () => {},
    markRead: id => list.markRead([id]),
    activate(id) {
      const row = list.find(id);
      list.markRead([id]);
      if (row) open(row);
    },
    markAllRead: () => list.markRead(list.read().rows.filter(row => !isPastNotice(row, now())).map(row => row.id)),
    dismiss: id => list.dismiss([id]),
    // Without `earlier`, what is folded stays (FR-048).
    clear: ({ earlier }) => list.dismiss(list.read().rows
      .filter(row => (filter === "all" || row.category === filter) && (earlier || !isPastNotice(row, now()))).map(row => row.id)),
    setFilter(next) { filter = next; draw(); },
  };

  list.subscribe(rows => {
    const { unreadCount, unreadDecisions, unreadHasError } = countNotices(rows, now());
    onCount({ count: unreadCount, decisions: unreadDecisions, hasError: unreadHasError });
    draw();
  });

  return {
    element, list, activate: actions.activate,
    receive: list.receive,
    // The screen is drawn only while it shows.
    setShown(next) {
      shown = next;
      draw();
    },
    // The names of the projects arrive on their own.
    refresh: draw,
  };
}
