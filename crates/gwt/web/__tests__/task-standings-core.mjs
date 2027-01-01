// Stands in for gwt in the tests of the pages: how each task stands, from the
// table that `src/task_state/tests.rs` writes and checks. Nothing is decided here
// a second time; this only finds the place in that table. The browser tests load
// this file, too (playwright/tests/_helpers/embedded-frontend.ts).
const ENDS = new Set(["needs_human", "launch_failed", "agent_failed"]);

export function standIn(TABLE) {
  // `row` is a row of the queue's inbox or an entry of the list. `agents` are the
  // statuses of the live agents. `asked` says what only gwt knows: a "waiting"
  // decision, a wait that gwt goes on after ("paused"), or an old end ("stopped").
  function standingFor(row, { agents = [], asked = null, queued = false, blocked = null, detail = null } = {}) {
    const has = status => agents.includes(status), works = has("running") || has("starting");
    let state = row.monitor_state ?? null;
    if (state === "hold_excluded") state = "source_excluded";
    // A closed Issue is finished once no agent of it is left.
    if (String(row.state).toLowerCase() === "closed" && !works && !["merged", "released"].includes(state)) {
      return !["idle", "waiting", "error"].some(has) ? TABLE.released.nobody
        : has("waiting") ? asked === null || asked === "waiting" ? TABLE.launched.asks : TABLE.launched.works : TABLE.launched.idle;
    }
    if (!TABLE[state] || state === "queued") state = queued ? "queued" : "launched";
    const line = TABLE[state], said = row.error_message?.replace(/^stopped: /, "") || "";
    const beside = asked === "waiting" ? agents.includes("waiting") ? "asks" : "decision"
      : has("waiting") && asked === null ? "asks" : works || asked === "running" ? "works" : has("error") || has("waiting") && asked === "error" ? "broke"
        : has("waiting") ? "waits" : has("idle") ? "idle"
          : state === "needs_human" && row.error_message?.startsWith("stopped: ") ? "stopped" : row.own_checks > 0 ? "own_checks" : "nobody";
    const standing = line[beside];
    if (beside === "waits" && detail) return { ...standing, reason: detail };
    // Its turn comes, whatever its row says, unless the queue holds it.
    if (beside === "nobody" && queued && (standing.state === "not_queued" || state === "blocked_by_dependency")) return TABLE.queued.nobody;
    if (beside === "nobody" && blocked && standing.state === "not_queued") return { ...TABLE.blocked_by_claim.nobody, ...blocked };
    if (asked === "stopped" && (beside === "broke" || ENDS.has(state))) return { ...TABLE.needs_human.stopped, reason: row.stuck?.reason || said || standing.reason };
    if (!["nobody", "own_checks", "stopped"].includes(beside) && !(beside === "idle" && standing.state === "stuck")) return standing;
    const reason = row.stuck?.reason || said || standing.reason;
    return { ...standing, ...(row.stuck?.kind ? { kind: row.stuck.kind } : {}), ...(reason ? { reason } : {}) };
  }

  // Lets `surface` hear how its tasks stand whenever what gwt knows changed. `tell`
  // does the same at once, after a change in what `more` answers for a number.
  // `sources` are the models whose change gwt hears of, too, and `known` gives the
  // numbers of tasks that gwt knows and this page has no row of.
  function withStandings(surface, more = () => ({}), sources = [], known = () => []) {
    let told = "";
    const tell = () => {
      const { inboxByIssue, status } = surface.schedulerModel.read();
      const rows = new Map(known().map(number => [number, {}]));
      for (const state of surface.knowledgeBridgeStateMap.values()) for (const entry of state.baseEntries || state.entries || []) rows.set(entry.number, entry);
      for (const item of Object.values(inboxByIssue)) {
        rows.set(item.issue.number, { queue_position: rows.get(item.issue.number)?.queue_position, ...item, state: item.issue.state, monitor_state: item.state });
      }
      for (const stop of status.task_stops || []) {
        if (stop.state === "stopped" && rows.has(stop.issue_number)) rows.set(stop.issue_number, { error_message: `stopped: ${stop.reason}`, ...rows.get(stop.issue_number) });
      }
      const line = Array.isArray(status.terminal_queue) ? new Set(status.terminal_queue.map(entry => entry.number)) : null;
      const tasks = Object.fromEntries([...rows].map(([number, row]) =>
        [number, standingFor(row, { queued: line ? line.has(number) : Number.isFinite(row.queue_position), ...more(number) })]));
      // gwt sends a change, not the same again.
      if (told === (told = JSON.stringify(tasks))) return;
      surface.applyTaskStandings({ kind: "task_standings", revision: (surface.schedulerModel.read().standings?.revision ?? 0) + 1, full: true, tasks, removed: [] });
    };
    for (const source of sources) source.subscribe(state => state, tell);
    const after = work => (...given) => { const result = work(...given); tell(); return result; };
    return { ...surface, tellStandings: tell, ...Object.fromEntries(["applySchedulerInbox", "applySchedulerStatus", "applyKnowledgeReceiveEvent"]
      .map(name => [name, after(surface[name])])) };
  }

  return { standingFor, withStandings };
}
