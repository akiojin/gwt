// Settings > PM: how every Project Manager of this computer is, and the
// standing instructions they follow (settings-and-profiles FR-039, FR-040).
//
// Nothing polls. gwt is asked when the section opens, on a press, and when the
// navigation's list of projects changes while the section is open.

import { createSection } from "./team-settings.js";
import { formatClockTime } from "./time-format.js";

export function conditionText({ state, detail, next_step: next, returns_at: returns }) {
  switch (state) {
    case "running": return "Running";
    case "starting": return "Starting";
    case "waiting": return detail ? `Waiting for you in its terminal: ${detail}` : "Waiting for you in its terminal";
    case "limit": return returns ? `At its limit. It goes on ${formatClockTime(returns).text}.` : "At its limit. It goes on when the limit resets.";
    case "blocked": return `It could not start: ${String(detail).replace(/\.$/, "")}. ${next ?? ""}`.trim();
    default: return "Not running";
  }
}
const described = row => ({ ...row, text: conditionText(row) });

/** `changes(listener)` calls back when a PM may have changed, and answers what
 * ends that. `open` holds the ways to a PM: home(), chat(key) and fix(key). */
export function createPmOverview({ send, replies, changes, projectKey, open }) {
  const section = createSection({
    replies, kind: "load_pm_overview", island: "pm-overview",
    send: ({ kind, request_id }) => send({ kind, request_id }),
    // An overall PM that is on without a row is about to get its place.
    keep: ({ overall_on: on, overall, projects }) => ({ projects: projects.map(described),
      overall: on ? described(overall ?? { state: "starting" }) : null }),
  });
  return Object.freeze({
    connected: section.connected,
    mount(container) {
      const release = section.mount(container, { projectKey, open });
      const quiet = changes(section.refresh);
      return () => { quiet(); release(); };
    },
  });
}

export const createStandingInstructions = ({ send, replies }) => createSection({
  send, replies, kind: "standing_instructions", island: "standing-instructions",
  // What was read stays on screen when gwt is too busy to read it again.
  keep: (view, before) => (view.lists.length ? view : before ?? view),
  words: ({ project = false }) => (project ? "project" : "every project"),
  actions: ask => ({
    add: (scope, text) => ask("add", { scope, text }),
    withdraw: (scope, id) => ask("withdraw", { scope, id }),
  }),
});
