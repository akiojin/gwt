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

function localTime(date, now, timeZone) {
  const at = parts(date, timeZone), today = parts(now, timeZone);
  const day = offset => dayKey(parts(new Date(now.getTime() + offset), timeZone));
  const clock = `${at.hour}:${at.minute}`;
  return dayKey(at) === dayKey(today) ? `today ${clock}`
    : dayKey(at) === day(-DAY) ? `yesterday ${clock}`
      : dayKey(at) === day(DAY) ? `tomorrow ${clock}`
        : `${at.month} ${at.day}${at.year === today.year ? "" : `, ${at.year}`}, ${clock}`;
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
  return { text: localTime(new Date(time), now, timeZone), title: value };
}

// A hash or ID is shown by its first eight characters; the full value is the title.
export function shortIdentifier(value) {
  const full = String(value ?? "");
  const body = full.includes(":") ? full.slice(full.lastIndexOf(":") + 1) : full;
  return { text: body.length > 8 ? body.slice(0, 8) : body, title: full };
}
