// Settings > PM: how every Project Manager of this computer is, and the
// rules and standing instructions they follow (settings-and-profiles FR-039, FR-040).
//
// Nothing polls. gwt is asked when the section opens, on a press, and when the
// navigation's list of projects changes while the section is open.

import { createSection } from "./team-settings.js";
import { overallStarts } from "./pm-notices.js";
import { formatClockTime } from "./time-format.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

export function conditionText({ state, detail, next_step: next, returns_at: returns }) {
  switch (state) {
    case "running": return say`Running`;
    case "starting": return say`Starting`;
    case "waiting": return detail ? say`Needs you in its terminal: ${said(detail)}` : say`Needs you in its terminal`;
    case "limit": return returns ? say`At its limit. It goes on ${formatClockTime(returns).text}.` : say`At its limit. It goes on when the limit resets.`;
    case "blocked": return `${say`It could not start: ${said(String(detail)).replace(/[.。]$/, "")}.`} ${said(next ?? "")}`.trim();
    default: return say`Not running`;
  }
}
const described = row => ({ ...row, text: conditionText(row) });

// The overall PM has no screen of its own to put it right, so its row has the
// buttons and leaves out the way through a project's settings.
function describedOverall(row) {
  const held = ["stopped", "blocked", "waiting"].includes(row.state);
  return { ...described({ ...row, next_step: undefined }), starts: held ? overallStarts(row.block) : [] };
}

/** `changes(listener)` calls back when a PM may have changed, and answers what
 * ends that. `starts` holds the answer to a start of the overall PM. `open` holds the ways to a PM: home(), chat(key) and fix(key). */
export function createPmOverview({ send, replies, starts, changes, projectKey, open }) {
  const section = createSection({
    replies, kind: "load_pm_overview", island: "pm-overview",
    send: ({ kind, request_id }) => send({ kind, request_id }),
    // An overall PM that is on without a row is about to get its place.
    keep: ({ overall_on: on, overall, projects }) => ({ projects: projects.map(described),
      overall: on ? describedOverall(overall ?? { state: "starting" }) : null }),
  });
  const start = createUiStateStore({ asked: null, error: "" });
  let request = 0;
  function startOverall(id) {
    request += 1;
    const message = { kind: "start_overall_pm", request_id: request, ...(id === "overall-start-over" ? { new_conversation: true } : {}) };
    const sent = send(message) !== "unavailable";
    start.update(() => (sent ? { asked: id, error: "" } : { asked: null, error: say`Not connected to gwt. Try again once the connection is back.` }));
  }
  starts?.subscribe(reply => reply, reply => {
    if (reply?.request_id !== request) return;
    start.update(() => ({ asked: null, error: said(reply.error ?? "") }));
    section.refresh();
  });
  return Object.freeze({
    connected: section.connected,
    mount(container) {
      const release = section.mount(container, { projectKey, open, start, startOverall });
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
    addRule: (scope, text, rule) => ask("add_rule", { scope, text, rule }),
    changeRule: (scope, id, { text, rule, stops }) => ask("change_rule", { scope, id, text, rule, stops }),
    startAnew: scope => ask("start_anew", { scope }),
  }),
});

/** How each Project Manager did, and what another tool found when it checked
 * them (pm-evaluation-and-audit FR-032). One project is open at a time. */
export function createPmReview({ send, replies }) {
  const open = createUiStateStore(null);
  let asked = 0, started = 0;
  const section = createSection({
    replies, kind: "pm_review", island: "pm-review",
    send: message => {
      const shown = open.read();
      asked = message.request_id;
      if (message.action === "run") started = asked;
      return send(shown ? { shown, ...message } : message);
    },
    // A busy gwt has no list; the one on screen stays.
    keep: (view, before) => (view.projects.length || !before ? view : before),
    actions: ask => ({
      show: key => { open.update(() => key); if (key) ask("status"); },
      turn: enabled => ask("switch", { enabled }),
      check: () => ask("run"),
      mark: (decision, needless) => ask("needless", { decision, needless }),
    }),
  });
  // A check ends long after it began; by then something else may be asked.
  replies.subscribe(reply => reply, reply => {
    if (reply?.request_id === started && started !== asked) section.refresh();
  });
  return Object.freeze({ connected: section.connected, mount: container => section.mount(container, { open }) });
}
