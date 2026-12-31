// Shared time labels for the task surfaces (SPEC #7007). The relative
// label carries the glanceable age; the exact local time stays attached
// through <time datetime> and title text so the recorded moment remains
// reachable from the formatted display (AC-6/AC-9).
import { say } from "../../../web/say.js";
import { dateAndClock, dateOf } from "../../../web/time-format.js";

export function relativeTimeLabel(iso) {
  if (!iso) return null;
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return null;
  const diffMs = Date.now() - then;
  if (diffMs < 0) return dateOf(iso);
  const minutes = Math.floor(diffMs / 60_000);
  if (minutes < 1) return say`just now`;
  if (minutes < 60) return minutes === 1 ? say`1 minute ago` : say`${minutes} minutes ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return hours === 1 ? say`1 hour ago` : say`${hours} hours ago`;
  const days = Math.floor(hours / 24);
  if (days < 7) return days === 1 ? say`1 day ago` : say`${days} days ago`;
  return dateOf(iso);
}

export function localTimeLabel(iso) {
  if (!iso) return null;
  const then = new Date(iso);
  if (Number.isNaN(then.getTime())) return null;
  return dateAndClock(then);
}
