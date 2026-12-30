// notification-toast-center FR-032: the history survives a reload and a
// restart of gwt. Each project keeps its own copy in this browser, and the
// project's other tabs learn from it which notices were read or removed.
//
// Only the text a row shows is kept. Diagnostic details can hold output of
// other programs, so they stay in memory.

const VERSION = 1;
const SAVE_DELAY_MS = 250;
const MAX_OCCURRENCES = 10;
const MAX_TEXT = 1_000;

const keptText = value => (value == null ? null : String(value).slice(0, MAX_TEXT));

function savedRow(row) {
  return {
    match: row.match, surface: row.surface, projectRoot: row.projectRoot, project: row.project,
    kind: row.kind, level: row.level, category: row.category, title: keptText(row.title),
    message: keptText(row.message), genericTitle: row.genericTitle, issueNumber: row.issueNumber, target: row.target,
    latestAt: row.latestAt, count: row.count, resolved: row.resolved, unread: row.unread,
    hadDetails: Boolean(row.details || row.hadDetails),
    occurrences: row.occurrences.slice(-MAX_OCCURRENCES)
      .map(entry => ({ at: entry.at, title: keptText(entry.title), message: keptText(entry.message) })),
  };
}

function parse(text) {
  try {
    const saved = JSON.parse(text);
    if (saved?.version !== VERSION || !Array.isArray(saved.rows)) return null;
    const rows = saved.rows.filter(row => row && typeof row.match === "string"
      && Array.isArray(row.occurrences) && !Number.isNaN(Date.parse(row.latestAt)));
    return { rows, dropped: Number.isInteger(saved.dropped) ? saved.dropped : 0 };
  } catch {
    return null;
  }
}

/**
 * @param {object} opts
 * @param {Window} opts.window
 * @param {string} opts.projectKey
 * @param {AbortSignal} [opts.signal] ends when the project leaves the page
 */
export function createNotificationStorage({ window: windowRef, projectKey, signal }) {
  const key = `gwt:notifications:${projectKey}`;
  let pending = null;
  let timer = null;

  function flush() {
    windowRef.clearTimeout(timer);
    timer = null;
    if (!pending) return;
    const { rows, dropped } = pending;
    pending = null;
    try {
      windowRef.localStorage.setItem(key, JSON.stringify({ version: VERSION, dropped, rows: rows.map(savedRow) }));
    } catch {
      windowRef.console?.warn?.("gwt: the notification history could not be kept in this browser");
    }
  }

  windowRef.addEventListener("pagehide", flush, { signal });
  signal?.addEventListener("abort", flush);
  return Object.freeze({
    load() {
      try {
        return parse(windowRef.localStorage.getItem(key));
      } catch {
        return null;
      }
    },
    save(state) {
      pending = state;
      timer ??= windowRef.setTimeout(flush, SAVE_DELAY_MS);
    },
    flush,
    /** `listener({ removed, read })` gets the rows another tab removed or read. */
    onRemoteChange(listener) {
      windowRef.addEventListener("storage", event => {
        if (event.key !== key) return;
        const before = parse(event.oldValue);
        const after = parse(event.newValue);
        if (!before || !after) return;
        const next = new Map(after.rows.map(row => [row.match, row]));
        const removed = before.rows.filter(row => !next.has(row.match)).map(row => row.match);
        const read = before.rows.filter(row => row.unread && next.get(row.match)?.unread === false).map(row => row.match);
        if (removed.length || read.length) listener({ removed, read });
      }, { signal });
    },
  });
}
