import { createUiStateStore } from "./ui-state-store.js";
import { toolName } from "./task-sessions.js";

// The project's finished tasks and how its work ended
// (issue-window-sole-work-surface FR-065, FR-066). They are read when the
// Tasks screen shows them, never on a timer.

const OFFLINE = "Not connected. Try again when the connection is back.";

export function createFinishedWork({ send, repliesModel }) {
  const store = createUiStateStore({ rows: null, finished: null, error: "", loading: false });
  let request = 0;
  const receive = event => {
    if (event.request_id !== request) return;
    store.update(state => event.error ? { ...state, loading: false, error: event.error }
      : { rows: event.rows || [], finished: event.finished || [], loading: false, error: "" });
  };
  repliesModel?.subscribe(({ reply }) => reply, reply => { if (reply) receive(reply); });
  return {
    store,
    load() {
      request += 1;
      store.update(state => ({ ...state, loading: true, error: "" }));
      send({ kind: "load_finished_work", request_id: request });
    },
    // A reply from before a reconnect never comes.
    disconnected() {
      if (store.read().loading) store.update(state => ({ ...state, loading: false, error: OFFLINE }));
    },
  };
}

const DAY = new Intl.DateTimeFormat("en", { weekday: "short", month: "short", day: "numeric" });
const startOfDay = value => new Date(value).setHours(0, 0, 0, 0);

const workTime = minutes => minutes == null ? "" : minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${minutes % 60}m`;

const clock = value => {
  const at = new Date(value);
  return Number.isNaN(at.getTime()) ? "" : at.toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit", hour12: false });
};

// The finished tasks by day, the latest first.
function finishedDays(finished = [], { query = "", now = Date.now() } = {}) {
  const text = query.trim().toLowerCase(), number = text.replace(/^#/, "");
  const today = startOfDay(now), yesterday = startOfDay(today - 1);
  const days = new Map();
  for (const task of finished) {
    const title = task.title || `Issue #${task.issue_number}`;
    if (text && !title.toLowerCase().includes(text) && !String(task.issue_number).includes(number)) continue;
    const day = startOfDay(task.landed_at);
    const label = day === today ? "Today" : day === yesterday ? "Yesterday" : Number.isNaN(day) ? "Earlier" : DAY.format(day);
    if (!days.has(label)) days.set(label, []);
    days.get(label).push({ number: task.issue_number, title, at: clock(task.landed_at),
      work: [toolName(task.tool), task.model].filter(Boolean).join(" · "), time: workTime(task.minutes) });
  }
  return [...days].map(([label, rows]) => ({ label, rows }));
}

export function finishedView({ finished, error, loading }, options) {
  return { error, loading, searching: Boolean(options?.query?.trim()), days: finished && finishedDays(finished, options) };
}

const KINDS = { design: "Design", implementation: "Implementation", bug_fix: "Bug fix", verification: "Verification" };
const LEVELS = { level_1: "Level 1", level_2: "Level 2", level_3: "Level 3" };
const KIND_ORDER = Object.keys(KINDS);
const place = kind => { const index = KIND_ORDER.indexOf(kind); return index < 0 ? KIND_ORDER.length : index; };

const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
// What gwt measures now. A value it could not read is left out.
function measured({ tokens, verification } = {}) {
  const used = [["in", tokens?.input], ["cached", tokens?.cached], ["out", tokens?.output]].filter(([, value]) => Number.isFinite(value))
    .map(([label, value]) => `${compact.format(value)} ${label}`).join(" · ");
  return [used && `Tokens used today: ${used}`,
    Number.isInteger(verification?.capacity) && `Verification runs on this machine: ${verification.running} of ${verification.capacity}`].filter(Boolean);
}

// How the work of each kind and level ended, by kind and the highest level
// first, and what gwt measures now.
export function resultsView({ rows, error, loading }, now) {
  return { error, loading, measured: measured(now), rows: rows && [...rows].sort((left, right) => place(left.kind) - place(right.kind)
    || String(right.level || "").localeCompare(String(left.level || "")) || right.done - left.done
    || String(left.model || left.tool).localeCompare(String(right.model || right.tool)))
    .map(row => ({ id: [row.kind, row.level, row.tool, row.model].join(":"), kind: KINDS[row.kind] || "Kind not set", level: LEVELS[row.level] || "No level",
      model: row.model || "Tool default", tool: toolName(row.tool),
      counts: [["Finished", row.done], ["First try", row.first_try], ["Returned", row.sent_back], ["Raised", row.raised], ["Gave up", row.gave_up]],
      time: workTime(row.median_minutes) || "—" })) };
}
