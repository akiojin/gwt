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
  const at = parts(date, timeZone), today = parts(now, timeZone);
  const yesterday = parts(new Date(now.getTime() - DAY), timeZone);
  const clock = `${at.hour}:${at.minute}`;
  const local = dayKey(at) === dayKey(today) ? `today ${clock}`
    : dayKey(at) === dayKey(yesterday) ? `yesterday ${clock}`
      : `${at.month} ${at.day}${at.year === today.year ? "" : `, ${at.year}`}, ${clock}`;
  return { text: `${relative} (${local})`, title: value };
}

// A hash or ID is shown by its first eight characters; the full value is the title.
export function shortIdentifier(value) {
  const full = String(value ?? "");
  const body = full.includes(":") ? full.slice(full.lastIndexOf(":") + 1) : full;
  return { text: body.length > 8 ? body.slice(0, 8) : body, title: full };
}
