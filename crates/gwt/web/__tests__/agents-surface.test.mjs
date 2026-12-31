// The project's Agent history: one row for each time a tool worked on a task.
// work-slots FR-020, agent-windows-tabs-split FR-023 / AC-028 / AC-140.
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { readFileSync } from "node:fs";
import { createUiStateStore } from "../ui-state-store.js";
import { createAgentsSurface } from "../agents-surface.js";
import { createAgentRosterModel } from "../agent-activity-model.js";

// Times follow the reader's clock.
process.env.TZ = "Asia/Tokyo";

const session = (id, start, extra = {}) => ({ session_id: id, role: "implementation", name: "Old name", provider: "codex", model: "model-a",
  reasoning: null, environment: "Codex pool", issue_number: 4600, title: "Later", result: "Completed",
  started_at: `2026-10-${start}:00:00Z`, ended_at: null, ...extra });
const members = [
  { member_id: "m1", name: "Slot one", history: [
    session("s0", "20T00", { role: "pm", provider: "claude", issue_number: null, title: null, ended_at: "2026-10-20T02:00:00Z" }),
    session("s2", "22T00", { ended_at: "2026-10-22T02:00:00Z" }),
    session("s1", "23T00", { issue_number: 4777, title: "Shared state model", result: "Running" }),
  ] },
  { member_id: "m2", name: "Slot two", history: [] },
];
const current = { window_id: "one", session_id: "s1", runtime_incarnation: 4, issue_number: 4777, is_pm: false };
const planned = () => ({ snapshot: { roster_revision: 3, members: [
  { agent_member_id: "m1", issues: [{ issue_number: 5002, reason: "queue_order" }, { issue_number: 5003, reason: "assigned_by_you" }] }] }, error: null, pending: false });
// What a press changes inside the drawing itself shows right after it.
const drawn = () => new Promise(resolve => setTimeout(resolve));
const switching = () => ({ intents: [], pending: null, error: null, disconnected: false });

function fixture({ agents = [current], schedule = planned(), switches = switching(), roster = {}, isContinuePending, look = null } = {}) {
  const { document } = parseHTML("<main></main>");
  const frames = new Set(), options = { scheduleFrame: fn => { frames.add(fn); return () => frames.delete(fn); } };
  const controller = createAgentRosterModel("project", options);
  controller.applyAgentRosterSnapshot({ project_key: "project", project_name: "Alpha", repository: "acme/alpha", revision: 3, revision_decimal: "3",
    members: members.map(member => ({ ...member, agent_member_id: member.member_id })), past_contributors: [], ...roster });
  const rosterModel = controller.model;
  const activityModel = createUiStateStore({ agents, count: agents.length, snapshot: { host_id: "h", project_key: "p" } }, options);
  const windowCatalogModel = createUiStateStore({ catalog: { runtimeStates: {} } }, options);
  const scheduleModel = createUiStateStore(schedule, options), switchModel = createUiStateStore(switches, options), sideModel = createUiStateStore({ pmLook: look }, options);
  const opened = [], issues = [], switched = [], saved = [], continued = [];
  const surface = createAgentsSurface({ document, rosterModel, activityModel, windowCatalogModel, scheduleModel, switchModel, sideModel, isContinuePending,
    onSwitch: action => { switched.push(action); switchModel.update(state => ({ ...state, pending: action })); },
    onOpenSavedWork: intent => saved.push(intent), onContinueSavedWork: id => continued.push(id),
    onOpenWork: agent => opened.push(agent), onOpenIssue: number => issues.push(number) });
  document.querySelector("main").append(surface.element);
  const flush = () => { for (const fn of [...frames]) { frames.delete(fn); fn(); } };
  const all = selector => [...surface.element.querySelectorAll(selector)], find = selector => surface.element.querySelector(selector);
  const rows = () => all(".agent-history__row").map(row => ["task", "tool", "period", "result"].map(part => row.querySelector(`.agent-history__${part}`).textContent));
  return { surface, flush, rosterModel, activityModel, windowCatalogModel, scheduleModel, switchModel, sideModel, frames, opened, issues, switched, saved, continued, all, find, rows };
}

test("each session is one row, newest first, told by its task, tool, model, time and result", () => {
  const f = fixture();
  assert.deepEqual(f.rows(), [
    ["#4777 Shared state model", "Implementation · Codex · model-a", "Since 2026-10-23 09:00", "Working"],
    ["#4600 Later", "Implementation · Codex · model-a", "2026-10-22 09:00 – 2026-10-22 11:00", "Completed"],
    ["PProject Manager", "Claude Code · model-a", "2026-10-20 09:00 – 2026-10-20 11:00", "Completed"],
  ]);
  assert.equal(f.find("[data-history-scope]").textContent, "Project Alpha · acme/alpha");
  assert.equal(f.all('[role="tab"]').length, 0, "there is no Team and no Past beside it");
});

test("nobody is listed, and an old record's name stands only in its details, without a face", async () => {
  const f = fixture();
  assert.equal(f.all("img").length, 0);
  assert.doesNotMatch(f.surface.element.textContent, /Slot one|Slot two/);
  const row = f.all(".agent-history__row")[1], details = row.querySelector(".agent-history__details"), button = row.querySelector('[data-action="details"]');
  for (const part of row.children) if (part !== details) assert.doesNotMatch(part.textContent, /Old name/);
  assert.equal(details.hidden, true);
  assert.equal(button.getAttribute("aria-expanded"), "false");
  assert.deepEqual([...details.querySelectorAll("dl > div")].map(item => [...item.children].map(part => part.textContent)),
    [["Tool and account", "Codex pool"], ["Thinking", "Tool default"], ["Name in the old record", "Old name"]]);
  button.click();
  await drawn();
  assert.equal(f.all(".agent-history__details")[1].hidden, false);
  assert.equal(button.getAttribute("aria-controls"), details.id);
});

test("only the Project Manager shows a name and a face, with its role, and a new one at once", () => {
  const f = fixture({ look: { name: "Test Pilot", drawing: "fox" } });
  const row = () => f.find('[data-role="pm"] .agent-history__pm');
  assert.equal(row().textContent, "🦊Test Pilot (Alpha PM)");
  assert.equal(f.all(".gwt-home__face").length, 1);
  f.sideModel.update(() => ({ pmLook: { name: "Other Name", picture: "/project-pictures/a.png" } })); f.flush();
  assert.equal(row().textContent, "Other Name (Alpha PM)");
  assert.equal(row().querySelector("img").getAttribute("src"), "/project-pictures/a.png");
});

test("sessions of nobody listed any more, and ones that only left messages, stay in the same list", () => {
  const f = fixture({ roster: { earlier_history: [session("e1", "21T00", { issue_number: 4100, title: "Kept" })], earlier_unlisted: 7,
    past_contributors: [{ session_id: "c1", kind: "review", name: "Older name", issue_numbers: [4000], other_repository_issue_numbers: [12],
      first_posted_at: "2026-10-19T00:00:00Z", last_posted_at: "2026-10-19T01:00:00Z", post_count: 4 },
      // One of the seven: its session is on record.
      { session_id: "c0", kind: "implementation", name: "Older name", issue_numbers: [3900], first_posted_at: "2026-10-18T00:00:00Z", recorded: true }] } });
  assert.deepEqual(f.all(".agent-history__row").map(row => row.dataset.sessionId.split(":")[0]), ["s1", "s2", "e1", "s0", "c1"]);
  assert.deepEqual(f.rows().at(-1), ["#4000, #12 (another repository)", "Review", "2026-10-19 09:00 – 2026-10-19 10:00", "Not recorded"]);
  assert.match(f.all(".agent-history__details").at(-1).textContent, /Messages4/);
  assert.match(f.all(".agent-history__empty").at(-1).textContent, /^7 older records are kept on this computer/);
});

test("a task opens from its number, and another repository's never opens this one's", () => {
  const f = fixture({ roster: { earlier_history: [session("e1", "21T00", { issue_number: 4600, other_repository: true })] } });
  const links = f.all("[data-open-issue]");
  assert.deepEqual(links.map(link => link.dataset.openIssue), ["4777", "4600"]);
  links[1].click();
  assert.deepEqual(f.issues, [4600]);
  assert.match(f.rows()[2][0], /^#4600 \(another repository\)/);
});

test("what was recorded as running and is not running now says so", () => {
  const f = fixture({ agents: [] });
  assert.equal(f.rows()[0][3], "Not running now");
  assert.equal(f.find('[data-action="open-session"]'), null);
  f.activityModel.update(state => ({ ...state, count: null })); f.flush();
  assert.equal(f.rows()[0][3], "Running", "what is not known now is told as it was recorded");
});

test("a running session opens exactly its own run, and one that waits says so", () => {
  const f = fixture();
  const button = f.find('[data-action="open-session"]');
  button.click();
  assert.deepEqual(f.opened, [current]);
  f.windowCatalogModel.update(() => ({ catalog: { runtimeStates: { one: "waiting" } } })); f.flush();
  assert.equal(f.rows()[0][3], "Waiting for input");
  f.activityModel.update(state => ({ ...state, agents: [{ ...current, runtime_incarnation: 5 }] }));
  button.click();
  assert.equal(f.opened.length, 1, "a button drawn for the run before it opens nothing");
  f.flush();
  f.find('[data-action="open-session"]').click();
  assert.equal(f.opened.at(-1).runtime_incarnation, 5);
});

test("a session gwt has no record of yet is listed while it runs", () => {
  const f = fixture({ agents: [current, { window_id: "two", session_id: "new", runtime_incarnation: 1, issue_number: 4900, current_task: "Fresh", review_dispatch: { target: 1 } }] });
  const row = f.rows().find(([task]) => task === "#4900 Fresh");
  assert.deepEqual(row.slice(1), ["Review", "Time not recorded", "Working"]);
});

test("the running row holds its next tasks, and only the first can be switched to, once", () => {
  const f = fixture();
  const next = f.find(".agent-history__next");
  assert.deepEqual([...next.querySelectorAll("li")].map(item => item.textContent), ["#5002 Queue orderSwitch to this task", "#5003 Assigned by you"]);
  assert.equal(f.all(".agent-history__next").length, 1);
  const button = next.querySelector('[data-action="switch-next"]');
  button.click(); button.click();
  assert.equal(f.switched.length, 1);
  const { operation_id, ...rest } = f.switched[0];
  assert.match(operation_id, /^[0-9a-f-]{36}$/);
  assert.deepEqual(rest, { kind: "request", member_id: "m1", expected_roster_revision: 3, target_issue_number: 5002 });
  assert.match(f.find(".agent-history__switches").textContent, /^#4777 → #5002 · Waiting for an answer…/);
  f.flush();
  assert.equal(f.find('[data-action="switch-next"]').disabled, true);
  assert.match(f.find(".agent-history__next").textContent, /A switch is already in progress\./);
});

test("a switch pressed on an older plan or another task changes nothing and says why", () => {
  for (const change of [f => f.scheduleModel.update(() => planned()), f => f.activityModel.update(state => ({ ...state, agents: [{ ...current, issue_number: 4778 }] })),
    f => f.rosterModel.update(state => ({ ...state, revision: 4 }))]) {
    const f = fixture();
    const button = f.find('[data-action="switch-next"]');
    change(f);
    button.click();
    assert.equal(f.switched.length, 0);
    assert.equal(f.find(".agent-history__error").textContent, "The plan or the current work changed. Look at it again before you switch.");
  }
  const f = fixture({ schedule: { ...planned(), snapshot: { ...planned().snapshot, roster_revision: 2 } } });
  assert.equal(f.find('[data-action="switch-next"]').disabled, true, "a plan of another revision is not acted on");
});

test("a switch tells its stage, can be stopped before the work stops, and leads to saved work after a failure", () => {
  const f = fixture();
  const intent = { operation_id: "op", member_id: "m1", source_issue_number: 4777, target_issue_number: 5002, stage: "checkpointing" };
  const show = extra => { f.switchModel.update(state => ({ ...state, pending: null, intents: [{ ...intent, ...extra }] })); f.flush(); return f.find(".agent-history__switches"); };
  assert.match(show({}).textContent, /#4777 → #5002 · Saving current work…/);
  f.find('[data-action="cancel-switch"]').click();
  assert.deepEqual(f.switched, [{ kind: "cancel", operation_id: "op" }]);
  assert.match(show({ stage: "stopping_current" }).textContent, /Stopping current work…/);
  assert.equal(f.find('[data-action="cancel-switch"]'), null);
  assert.match(show({ stage: "failed", reason: "no room" }).textContent, /Switch failed · no room/);
  f.find('[data-action="open-saved-work"]').click();
  assert.equal(f.saved[0].operation_id, "op");
  assert.equal(show({ stage: "completed" }), null, "a finished one is no longer told");
});

test("saved work goes on only where the server says it can", () => {
  const pending = new Set(), f = fixture({ isContinuePending: id => pending.has(id) });
  const show = extra => { f.switchModel.update(state => ({ ...state, intents: [{ operation_id: "op", member_id: "m1", stage: "unknown", saved_work_id: "work", ...extra }] })); f.flush(); };
  show({ can_resume_saved: false });
  assert.equal(f.find('[data-action="continue-saved-work"]'), null);
  show({ can_resume_saved: true });
  f.find('[data-action="continue-saved-work"]').click();
  assert.deepEqual(f.continued, ["work"]);
  pending.add("work"); f.surface.sync();
  assert.equal(f.find('[data-action="continue-saved-work"]').disabled, true);
});

test("a long history is drawn in parts", async () => {
  const f = fixture({ agents: [], roster: { members: [], earlier_history: Array.from({ length: 120 }, (_, index) => session(`e${index}`, "20T00")), earlier_unlisted: 1 } });
  assert.equal(f.all(".agent-history__row").length, 50);
  assert.equal(f.all(".agent-history__empty").length, 0);
  for (let press = 0; press < 2; press++) { f.find(".agent-history__more").click(); await drawn(); }
  assert.equal(f.all(".agent-history__row").length, 120);
  assert.equal(f.find(".agent-history__more"), null);
  assert.match(f.find(".agent-history__empty").textContent, /^1 older record is kept/);
});

test("an empty or unreadable history says which it is", () => {
  const empty = fixture({ agents: [], roster: { members: [], past_complete: true } });
  assert.match(empty.surface.element.textContent, /Nothing has run in this project yet\./);
  const partial = fixture({ agents: [], roster: { members: [], past_complete: false } });
  assert.match(partial.surface.element.textContent, /The history could not be read in full\./);
});

test("news that changes no row draws nothing again, and a closed screen lets go of everything", async () => {
  const f = fixture();
  const row = f.find(".agent-history__row");
  f.find('[data-action="details"]').click();
  await drawn();
  f.activityModel.update(state => ({ ...state, observed_at_ms: 9 })); f.flush();
  f.rosterModel.update(state => ({ ...state, members: [...state.members].reverse() })); f.flush();
  assert.equal(f.find(".agent-history__row"), row);
  assert.equal(f.find(".agent-history__details").hidden, false, "what was opened stays open");
  f.surface.dispose();
  assert.equal(f.surface.element.childElementCount, 0);
  f.rosterModel.update(state => ({ ...state, members: [] })); f.flush();
  assert.equal(f.surface.element.childElementCount, 0);
});

test("the project screen reads the plan and the switches when it opens, and polls nothing", () => {
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  assert.match(app, /case "agent_switch":\s*applyAgentSwitchSnapshot\(event\.snapshot\)/);
  assert.match(app, /case "agent_switch_error":\s*applyAgentSwitchError\(event\)/);
  assert.match(app, /setRosterHost = hostedScreen\([\s\S]{0,200}requestAgentSwitch\(\)/);
  assert.match(app, /clearAgentSwitch\(\)/);
});
