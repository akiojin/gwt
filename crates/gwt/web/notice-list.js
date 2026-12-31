import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

// The notices gwt keeps for every open project and this machine
// (notification-toast-center FR-033 to FR-036), as one page has them. gwt
// sends the list whole once and then only what changed. Reading or dismissing
// a row asks gwt, whose answer every page gets, so no page decides on its own.

function withChange(list, { full, notices = [], removed = [], dropped = 0 }) {
  if (!full && !list.loaded) return list;
  const rows = new Map(full ? [] : list.rows.map(row => [row.id, row]));
  for (const id of removed) rows.delete(id);
  for (const row of notices) rows.set(row.id, row);
  return { loaded: true, dropped, rows: [...rows.values()].sort((a, b) => Date.parse(b.latest_at) - Date.parse(a.latest_at)) };
}

/** @param {{send: (message: object) => void}} opts */
export function createNoticeList({ send }) {
  const store = createUiStateStore({ loaded: false, dropped: 0, rows: [] });
  const mark = (ids, action) => { if (ids.length) send({ kind: "mark_notices", ids, action }); };
  return Object.freeze({
    read: store.read,
    subscribe: listener => store.subscribe(state => state.rows, listener),
    receive: event => store.update(list => withChange(list, event)),
    find: id => store.read().rows.find(row => row.id === id),
    markRead: ids => mark(ids.filter(id => store.read().rows.some(row => row.id === id && row.unread)), "read"),
    dismiss: ids => mark(ids, "dismiss"),
  });
}

/** A row the way the Notifications screen draws it. `project` is null for this machine. */
export function shownNotice(row, project) {
  return {
    id: row.id, level: row.level, category: row.category, kind: row.window_id ? "attention" : "issue-monitor",
    surface: false, key: "", title: row.title ?? say`Scheduler`, genericTitle: !row.title, message: row.message,
    project, issueNumber: row.issue_number, count: row.count, occurrences: row.times.map(at => ({ at })),
    latestAt: row.latest_at, details: row.details, hadDetails: row.had_details, unread: row.unread,
    resolved: row.resolved, state: row.state ?? null, activatable: true,
  };
}

const TOGETHER = "notice-together";
const SHOWN_MS = Object.freeze({ decision: 14_000, report: 8_000 });

/**
 * The corner cards of a project's page (FR-020, FR-027, FR-030): a question,
 * finished work and a failed agent each show once, when they happen. The card
 * leaves when its row was read or is over. What waited before the page opened
 * is one card, however many agents it is.
 *
 * @param {object} opts
 * @param {ReturnType<typeof createNoticeList>} opts.list
 * @param {(row: object) => boolean} opts.includes the rows of this page
 * @param {(card: object, rows: object[]) => void} opts.show a card and the rows it stands for
 * @param {(id: string) => void} opts.dismiss
 */
export function createNoticeCards({ list, includes, show, dismiss }) {
  const cardId = row => `notice-${row.id}`;
  const open = row => row.unread && !row.resolved;
  const failed = row => row.level === "error";
  // Two projects can each have a window of the same number.
  const agents = rows => new Set(rows.map(row => `${row.project_key} ${row.window_id}`)).size;
  let before = null, together = [];
  const showTogether = rows => {
    const lasts = rows.some(failed), count = agents(rows);
    together = rows.map(row => row.id);
    show({
      id: TOGETHER, level: lasts ? "error" : "warn", title: lasts ? say`${count} agents need a look` : say`${count} agents need you`,
      message: say`Open Notifications to see them one by one.`, dismissible: true, timeoutMs: lasts ? 0 : SHOWN_MS.decision,
    }, rows);
  };
  list.subscribe(rows => {
    const known = before && new Map(before.map(row => [row.id, row]));
    before = list.read().loaded ? rows : null;
    if (!before) return;
    const now = new Map(rows.map(row => [row.id, row]));
    for (const row of known?.values() ?? []) {
      if (open(row) && !(now.has(row.id) && open(now.get(row.id)))) dismiss(cardId(row));
    }
    if (together.length) {
      together = together.filter(id => now.has(id) && open(now.get(id)));
      if (!together.length) dismiss(TOGETHER);
    }
    // A page that opens tells only of the agents that need the person now.
    const fresh = [...rows].reverse().filter(row => includes(row) && open(row) && (row.category !== "info" || failed(row) && row.window_id)
      && (known ? known.get(row.id)?.latest_at !== row.latest_at : row.window_id));
    if (!known && agents(fresh) > 1) return showTogether(fresh);
    for (const row of fresh) {
      const news = said(row.message), message = row.window_id && row.details ? say`${news.replace(/[.。]$/, "")}: ${said(row.details)}` : news;
      show({
        id: cardId(row), level: row.level, title: said(row.title) ?? message, message: row.title ? message : null,
        dismissible: true, timeoutMs: failed(row) ? 0 : SHOWN_MS[row.category],
      }, [row]);
    }
  });
  // The list is on the screen: the card that leads to it has done its work.
  return { listOpened() { if (together.length) dismiss(TOGETHER); together = []; } };
}
