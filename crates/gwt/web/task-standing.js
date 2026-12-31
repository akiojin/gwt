// How each task stands, as gwt says it (work-item-model-unification FR-018).
// gwt decides it once for every screen, the Project Manager and the commands;
// this file only puts it into the groups of the Tasks screen.

const GROUPS = { needs_you: "needs", error: "error", running: "active", stuck: "stopped", queued: "queued", not_queued: "backlog", finished: "done" };

// gwt has nothing to say of a task that is in no queue and has no agent.
const quiet = closed => ({ state: closed ? "finished" : "not_queued" });

// A task leaves the queue as its Issue is closed, and gwt then hears only of the
// windows that stay. How the agent in one of them ended says nothing any more.
const over = ({ state }, closed) => closed && ["error", "stuck", "not_queued"].includes(state);

// The standings by issue number, after what gwt sent.
export function withStandings(before, { full, tasks, removed }) {
  const now = { ...(full ? {} : before), ...tasks };
  for (const number of removed || []) delete now[number];
  return now;
}

// `halted`: somebody stopped it, or nothing goes on with it any more. `paused`:
// its agent waits for something gwt goes on with. `idle`: its agent has nothing to do.
export function standingView(standing, { closed = false } = {}) {
  const { state, pause = null, kind = null, reason = "", next = null } = !standing || over(standing, closed) ? quiet(closed) : standing;
  return { group: GROUPS[state] ?? "backlog", halted: pause === "stopped", paused: pause === "waits", idle: pause === "idle", kind, reason, next };
}
