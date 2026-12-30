// What a screen tells by itself: what is at work, what waits for an answer, and
// what ended in the last three days. Anything older is neither shown nor
// counted until a person looks for it (project-per-browser-tab FR-052). gwt
// says it of a task (`recent`, side_list.rs); this says it of everything else.
export const RECENT_MS = 3 * 24 * 60 * 60 * 1000;

// `at` is a time as text or in milliseconds. One that is not known is recent.
export function isPast(at, now = Date.now()) {
  const time = typeof at === "number" ? at : Date.parse(at ?? "");
  return Number.isFinite(time) && Number(now) - time > RECENT_MS;
}
