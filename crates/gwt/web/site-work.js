// The building site (task-site): one task is one building. This file
// turns what gwt recorded into what is seen, and says no more than the record.

import { say } from "./say.js";

const whole = value => (Number.isSafeInteger(value) && value >= 0 ? value : null);
export function conditionsOf(record) {
  const total = whole(record?.conditions?.total), met = whole(record?.conditions?.met);
  return total && met !== null ? { met: Math.min(met, total), total } : null;
}
// What is on record of a task. After its change is in, the scheduler keeps no more
// of it, while its agent still puts things in order: that is the carrier's work.
export const recordOf = ({ autonomous_issues: records } = {}, row, number) => records?.find(item => item?.issue_number === number)
  ?? (["merged", "released"].includes(row?.state) ? { phase: "delivering" } : null);
const failedOf = record => Object.keys(record?.gate_hold?.failed_checks ?? {}).sort().join();

// Who has the work now. Only the foreman, the PM, is there whatever happens.
//   architect  nothing is committed yet      carpenter  writes code
//   inspector  a review or the checks        carrier    it passed and goes in
//   repairer   checks failed, or the review sent it back
export function tradeOf(state, { record = null, commits = null, reviewing = false } = {}) {
  if (state === "waiting") return "foreman";
  if (!["running", "starting"].includes(state)) return null;
  if (failedOf(record) || record?.review_failure && record.phase !== "reviewing") return "repairer";
  if (record?.phase === "delivering") return "carrier";
  if (reviewing || record?.phase === "reviewing" || record?.gate_hold?.reason) return "inspector";
  return commits === 0 ? "architect" : "carpenter";
}
// The one figure that stands for a task in a list.
export const workerOf = (state, facts) => {
  const trade = tradeOf(state, facts);
  return trade ? { trade, busy: true } : { done: { trade: "foreman", busy: false }, error: { trade: "repairer", busy: false } }[state] ?? null;
};

const WORDS = Object.freeze({ limited: say`Rests until the limit is over`, error: say`Stopped`, done: say`Done`, architect: say`Getting started`, carpenter: say`Writing code`, inspector: say`Being checked`, carrier: say`Delivering the change`, repairer: say`Fixing what failed`, foreman: say`Waits for your answer` });

// What kind of building a task puts up, from what its Issue says of itself: a
// label first, then how its title begins (`fix(gui): …`). Whatever says nothing is
// a house, and its number chooses one of three roofs.
const KINDS = Object.freeze({
  shop: ["feat", "feature", "enhancement"], garage: ["fix", "bug", "bugfix", "hotfix"], clock: ["test", "tests", "testing", "ci", "build"],
  library: ["docs", "doc", "documentation", "spec"], mill: ["perf", "performance"],
});
export const HOUSE_ROWS = Object.freeze({ shop: 3, garage: 4, clock: 5, library: 6, mill: 7 });
const kindIn = word => Object.keys(KINDS).find(kind => KINDS[kind].includes(word)) ?? null;
export function kindOf({ title = "", labels = [], spec = false } = {}) {
  for (const label of labels) { const kind = kindIn(String(label?.name ?? label).toLowerCase().replace(/^(kind|type)[:/ ]+/, "")); if (kind) return kind; }
  return kindIn(/^([a-z]+)(\([^)]*\))?!?:/i.exec(title ?? "")?.[1]?.toLowerCase()) ?? (spec ? "library" : null);
}
export const houseOf = (issue, height, { lit = true } = {}) => ({ row: HOUSE_ROWS[kindOf(issue)] ?? Math.abs(issue.number ?? 0) % 3, height, lit });

// A town of hundreds is not drawn house by house: the latest ones stand in the
// street, and all before them are the far town, which has five sizes.
export const sizeOf = built => [10, 50, 200, 1000].filter(from => built >= from).length;

// How far the building is, from 0 (bare ground) to 5 (done, the lights are on).
// Without a list of conditions it follows the commits, and never past the walls.
const STEP = .25;
export function heightOf({ state, conditions, commits, phase }) {
  if (state === "done") return 5;
  const share = conditions ? conditions.met / conditions.total : phase === "delivering" ? 1 : phase === "reviewing" ? 2 / 3 : Math.min(.5, (commits ?? 1) / 6);
  if (!share && !commits) return 0;
  return Math.floor((1 + 3 * share) / STEP) * STEP;
}

// One task as its site, or null when nothing was begun.
export function siteOf(task, { state, record = null, issue = {}, town = null, lit = true }) {
  if (task.number === null || !state) return null;
  const session = task.sessions.find(item => item.running && !item.review) ?? task.sessions[0];
  if (!session) return null;
  const limited = Boolean(session.limitTold && session.state === "waiting"), now = limited ? "limited" : state === "interrupted" ? "error" : state;
  if (!["running", "starting", "waiting", "done", "error", "limited"].includes(now)) return null;
  const commits = whole(session.commits), conditions = conditionsOf(record), sentBack = whole(record?.sent_back) ?? 0;
  const trade = tradeOf(now, { record, commits, reviewing: Boolean(session.review && session.running) });
  const seen = { foreman: true, architect: true, carpenter: commits !== 0, inspector: Boolean(sentBack || conditions?.met) };
  // Those who had their part stay on the site.
  const crew = [...new Set([...Object.keys(seen).filter(name => seen[name]), ...(trade ? [trade] : [])])];
  const height = heightOf({ state: now, conditions, commits, phase: record?.phase });
  const house = houseOf({ number: task.number, title: task.title, ...issue }, height, { lit });
  return { key: task.key, house, size: town?.size ?? 0, beside: (town?.built ?? []).find(built => built.number !== task.number && built.house.row !== house.row)?.house ?? null, says: WORDS[now] ?? WORDS[trade] ?? "", state: now, trade, crew, commits, conditions, sentBack, tool: session.tool, height, returned: record?.review_failure?.reviewed_sha ?? null, failedChecks: failedOf(record) };
}

// What a change of the record shows: the one thing that matters most.
function happened(before, after) {
  if (!before || before.key !== after.key) return null;
  const turned = after.state !== before.state;
  if (after.state === "done") return turned ? "finish" : null;
  if (turned && ["error", "limited"].includes(after.state)) return after.state === "error" ? "failed" : "left";
  if (turned && ["error", "limited"].includes(before.state)) return "returned";
  if (after.returned && after.returned !== before.returned || after.sentBack > before.sentBack) return "sent_back";
  if (after.failedChecks && after.failedChecks !== before.failedChecks) return "blocked";
  if (before.conditions?.total === after.conditions?.total && (after.conditions?.met ?? 0) > (before.conditions?.met ?? 0)) return "met";
  if (after.tool !== before.tool) return "swap";
  if (after.commits !== null && before.commits !== null && after.commits > before.commits) return "commit";
  if (after.trade !== before.trade) return "handed_on";
  return null;
}

// Follows the task on the screen. The first sight tells nothing: what happened
// before is not played again, and each thing is told once.
export function createSite() {
  let last = null;
  return {
    // Until the record was read it is not `known` what is new in it.
    follow(site, known = true) {
      if (!site) { last = null; return null; }
      const event = last?.known ? happened(last, site) : null, same = last?.key === site.key;
      last = { ...site, known, event: event ?? (same ? last.event : null), turn: event ? last.turn + 1 : same ? last.turn : 0,
        from: event ? { house: last.house, height: last.height, crew: last.crew } : same ? last.from : null };
      return last;
    },
  };
}
