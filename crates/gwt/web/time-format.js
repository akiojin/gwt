// Issue #8515: times and identifiers read as product copy. A time is shown
// relative to now with its local clock time; the exact value stays in title.

const MINUTE = 60_000, HOUR = 60 * MINUTE, DAY = 24 * HOUR;

function parts(date, timeZone) {
  const values = Object.fromEntries(new Intl.DateTimeFormat("en-US", {
    timeZone, year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
  }).formatToParts(date).map(part => [part.type, part.value]));
  return values;
}

function dayKey(values) {
  return `${values.year}-${values.month}-${values.day}`;
}

export function formatObservedTime(value, { now = new Date(), timeZone } = {}) {
  const time = typeof value === "string" && value ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) return { text: "Not observed", title: "" };
  const date = new Date(time), elapsed = Math.max(0, now.getTime() - time);
  const relative = elapsed < MINUTE ? "just now"
    : elapsed < HOUR ? `${Math.floor(elapsed / MINUTE)} min ago`
      : elapsed < DAY ? `${Math.floor(elapsed / HOUR)} h ago`
        : `${Math.floor(elapsed / DAY)} days ago`;
  return { text: `${relative} (${localTime(date, now, timeZone)})`, title: value };
}

function localTime(date, now, timeZone, before = " ") {
  const at = parts(date, timeZone), today = parts(now, timeZone);
  const day = offset => dayKey(parts(new Date(now.getTime() + offset), timeZone));
  const clock = `${at.hour}:${at.minute}`;
  return dayKey(at) === dayKey(today) ? `today${before}${clock}`
    : dayKey(at) === day(-DAY) ? `yesterday${before}${clock}`
      : dayKey(at) === day(DAY) ? `tomorrow${before}${clock}`
        : `${at.month} ${at.day}${at.year === today.year ? "" : `, ${at.year}`}${before === " " ? ", " : before}${clock}`;
}

// The one way a moment is written where its age says too little: "13:05",
// "Dec 27, 13:05" and "Dec 27, 2026", whatever language the browser is in.
const momentOf = value => { const at = new Date(value ?? NaN); return Number.isNaN(at.getTime()) ? null : at; };
export function clockOf(value) {
  const date = momentOf(value), at = date && parts(date);
  return at ? `${at.hour}:${at.minute}` : "";
}
export function dateOf(value) {
  const date = momentOf(value), at = date && parts(date);
  return at ? `${at.month} ${at.day}, ${at.year}` : "";
}
export function dateAndClock(value, now = new Date()) {
  const date = momentOf(value), at = date && parts(date);
  return at ? `${at.month} ${at.day}${at.year === parts(now).year ? "" : `, ${at.year}`}, ${at.hour}:${at.minute}` : "";
}

// "14:30", or with the date when it is another day; "" when it is not a time.
export function clockTime(value) {
  if (!value) return "";
  return new Date(value).toDateString() === new Date().toDateString() ? clockOf(value) : dateAndClock(value);
}

// How long something has lasted, in its largest unit.
export function formatElapsed(value, now = new Date()) {
  const time = typeof value === "string" && value ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) return "";
  const elapsed = Math.max(0, now.getTime() - time);
  if (elapsed < MINUTE) return "under 1 min";
  if (elapsed < HOUR) return `${Math.floor(elapsed / MINUTE)} min`;
  if (elapsed < DAY) return `${Math.floor(elapsed / HOUR)} h`;
  const days = Math.floor(elapsed / DAY);
  return days === 1 ? "1 day" : `${days} days`;
}

// When something goes on again: a moment ahead, told by the clock alone. It
// reads the same until then, so nothing has to redraw it.
export function formatClockTime(value, { now = new Date(), timeZone } = {}) {
  const time = typeof value === "string" && value ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) return { text: "when it resets", title: "" };
  return { text: localTime(new Date(time), now, timeZone, " at "), title: value };
}

// The words gwt keeps for an agent that waits without asking anybody, as a
// person says them, or "" when they say something else (pm_limit.rs, pm_hold.rs).
export function waitInWords(detail, options) {
  const said = typeof detail === "string" ? detail.trim() : "", again = until => `It goes on ${formatClockTime(until, options).text}.`;
  const limit = /^(\S.*?) usage limit reached(?: \u2014 (?:resumes after (\S+)|reset time unknown))?$/.exec(said);
  if (limit) return `The usage limit of ${limit[1][0].toUpperCase()}${limit[1].slice(1)} is reached. ${again(limit[2])}`;
  if (said === "Resuming with another account") return "It goes on with another account.";
  const held = /^Waiting to resume \((.+?)\)(?:\.? (.+))?$/.exec(said);
  if (!held) return "";
  const resets = /^account (?:resets at (\S+)|reset time unknown)$/.exec(held[1]);
  return resets ? `Every account it can use is at its limit. ${again(resets[1])}` : `It cannot go on: ${held[1]}.${held[2] ? ` ${held[2]}` : ""}`;
}

// A hash or ID is shown by its first eight characters; the full value is the title.
export function shortIdentifier(value) {
  const full = String(value ?? "");
  const body = full.includes(":") ? full.slice(full.lastIndexOf(":") + 1) : full;
  return { text: body.length > 8 ? body.slice(0, 8) : body, title: full };
}
