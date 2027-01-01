import { createUiStateStore } from "./ui-state-store.js";
import { toolName } from "./task-sessions.js";
import { clockOf } from "./time-format.js";

// The project's finished tasks and how its work ended
// (issue-window-sole-work-surface FR-065, FR-066). They are read when the
// Tasks screen shows them, never on a timer.

const OFFLINE = "Not connected. Try again when the connection is back.";

export function createFinishedWork({ send, repliesModel }) {
  const store = createUiStateStore({ rows: null, tools: null, finished: null, error: "", loading: false });
  let request = 0;
  const receive = event => {
    if (event.request_id !== request) return;
    // The id of a local model says nothing to a person.
    const named = work => (work || []).map(one => event.names?.[one.tool] ? { ...one, name: event.names[one.tool] } : one);
    store.update(state => event.error ? { ...state, loading: false, error: event.error }
      : { rows: named(event.rows), tools: event.tools || [], finished: named(event.finished), loading: false, error: "" });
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
    days.get(label).push({ number: task.issue_number, title, at: clockOf(task.landed_at),
      work: [task.name || toolName(task.tool), task.model].filter(Boolean).join(" · "), time: workTime(task.minutes),
      decided: task.own_decisions ? `${task.own_decisions} decided without asking you` : "" });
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
    Number.isInteger(verification?.capacity) && `Checks running on this computer: ${verification.running} of ${verification.capacity}`].filter(Boolean);
}

// The work after which the results of a tool count (launch-resolver FR-035).
const ENOUGH = 10;

// Why the draw takes a tool as often as it does (launch-resolver FR-038).
function whyChance({ chance, last_resort, score }) {
  if (last_resort) return "Used only when no other tool has room";
  if (chance == null) return "Takes no new work now";
  if (!score || score.finished < ENOUGH) return `Its results count once it has finished ${ENOUGH}`;
  const than = (value, more, less) => value >= 1.1 ? more : value <= 0.9 ? less : "";
  const found = [than(score.quality, "less of its work comes back", "more of its work comes back"), than(score.speed, "it is faster", "it is slower")].filter(Boolean);
  if (!found.length) return "As good and as fast as usual";
  const text = found.join(" and ");
  return `${text[0].toUpperCase()}${text.slice(1)} than usual`;
}

function toolRow({ tool, name, level, model, chance, last_resort, score }) {
  const counts = score || { finished: 0, first_try: 0, returned: 0, corrected: 0 };
  return { id: `${level}:${tool}`, tool: name || toolName(tool), level: LEVELS[level], model, chance: chance == null ? "—" : `${chance}%`, why: whyChance({ chance, last_resort, score }),
    counts: [["Finished", counts.finished], ["First try", counts.first_try], ["Came back", counts.returned + counts.corrected]],
    time: workTime(score?.worked_minutes) || "—" };
}

// How the work of each kind and level ended, by kind and the highest level
// first, and what gwt measures now.
export function resultsView({ rows, tools, error, loading }, now) {
  return { error, loading, measured: measured(now), tools: (tools || []).map(toolRow), rows: rows && [...rows].sort((left, right) => place(left.kind) - place(right.kind)
    || String(right.level || "").localeCompare(String(left.level || "")) || right.done - left.done
    || String(left.model || left.tool).localeCompare(String(right.model || right.tool)))
    .map(row => ({ id: [row.kind, row.level, row.tool, row.model].join(":"), kind: KINDS[row.kind] || "Kind not set", level: LEVELS[row.level] || "No level",
      model: row.model || "Tool default", tool: row.name || toolName(row.tool),
      counts: [["Finished", row.done], ["First try", row.first_try], ["Returned", row.sent_back], ["Raised", row.raised], ["Gave up", row.gave_up]],
      time: workTime(row.median_minutes) || "—" })) };
}
