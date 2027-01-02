// How each task stands, as gwt says it (work-item-model-unification FR-018).
// gwt decides it once for every screen, the Project Manager and the commands;
// this file only puts it into the groups of the Tasks screen.

const GROUPS = { needs_you: "needs", error: "error", running: "active", stuck: "stopped", queued: "queued", not_queued: "backlog", finished: "done" };

// The person answers a question, or gwt resumes the task on its own.
// In either case an earlier launch failure is history.
export const waitingNow = standing => standing?.paused || standing?.group === "needs";

// A gap requires a new connection and its complete snapshot.
export function withStandings(before, { revision, full, tasks, removed }) {
  if (!Number.isSafeInteger(revision) || revision < 1) return null;
  if (before && revision <= before.revision) return before;
  if (full) return { revision, tasks };
  if (!before || revision !== before.revision + 1) return null;
  const now = { ...before.tasks, ...tasks };
  for (const number of removed || []) delete now[number];
  return { revision, tasks: now };
}

// `halted`: somebody stopped it, or nothing goes on with it any more. `paused`:
// its agent waits for something gwt goes on with. `idle`: its agent has nothing to do.
export function standingView(standing, { closed = false } = {}) {
  // Only uncatalogued tasks lack an answer. Never override a supplied state.
  const { state, pause = null, kind = null, reason = "", next = null, by_agent: byAgent = false } = standing ?? {};
  const fallback = closed ? "done" : "backlog";
  return { group: GROUPS[state] ?? fallback, halted: pause === "stopped", paused: pause === "waits", idle: pause === "idle", kind, reason, next, byAgent };
}
