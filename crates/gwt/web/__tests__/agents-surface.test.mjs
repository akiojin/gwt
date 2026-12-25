import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { readFileSync } from "node:fs";
import { createUiStateStore } from "../ui-state-store.js";
import { createAgentsSurface } from "../agents-surface.js";
import { projectPm } from "../app-chrome.js";
import { createAgentRosterModel } from "../agent-activity-model.js";

// Times follow the reader's clock.
process.env.TZ = "Asia/Tokyo";

const source = readFileSync(new URL("../agents-surface.js", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/works-agents.css", import.meta.url), "utf8");

const members = [
  { member_id: "m1", name: "One", assignment: { session_id: "s1" }, provider: "Codex", model: "GPT-6", created_at: "2026-10-20T00:00:00Z", issue_count: 3, landed_count: 2, active_seconds: 7200, tokens: 5000, history: [
    { session_id: "s0", role: "pm", name: "Recorded author", provider: "claude", model: "recorded-model", issue_number: 4000, title: "Earlier", result: "landed", started_at: "2026-10-20T00:00:00Z", ended_at: "2026-10-20T02:00:00Z" },
    { session_id: "s2", issue_number: 4600, title: "Later", result: null, started_at: "2026-10-22T00:00:00Z", ended_at: "2026-10-22T02:00:00Z" },
  ] },
  { member_id: "m2", name: "Two", provider: null, model: null, created_at: null, issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
];
const current = { window_id: "one", session_id: "s1", runtime_incarnation: 4, issue_number: 4777, is_pm: false };
async function fixture({ onOpenWork = () => {}, onContinueSavedWork = () => {}, isContinuePending, schedule, switching, storage, unknownRoster = false } = {}) {
  const { document, window } = parseHTML("<main></main>");
  // linkedom does not track focus; keep that browser state local to this fixture.
  let activeElement = null;
  Object.defineProperty(document, "activeElement", { get: () => activeElement });
  const createElement = document.createElement.bind(document);
  document.createElement = (...args) => { const node = createElement(...args); node.focus = () => { activeElement = node; }; return node; };
  const frames = new Set(); const options = { scheduleFrame: fn => { frames.add(fn); return () => frames.delete(fn); } };
  const rosterController = createAgentRosterModel("project", options);
  const rosterModel = rosterController.model;
  rosterController.applyAgentRosterSnapshot({ project_key: "project", members: members.map(member => ({ ...member, agent_member_id: member.member_id })), revision: 3, revision_decimal: "3", capacity: 2, recommended_capacity: 6, past_contributors: [{ name: "Earlier author", kind: "implementation", issue_numbers: [4000], first_posted_at: "2026-10-20T00:00:00Z", last_posted_at: "2026-10-20T01:00:00Z", post_count: 4 }] });
  const scheduleModel = schedule ? createUiStateStore(schedule, options) : undefined;
  const switchModel = switching ? createUiStateStore(switching, options) : undefined;
  const activityModel = createUiStateStore({ agents: [current], count: 1 }, options);
  const windowCatalogModel = createUiStateStore({ catalog: { runtimeStates: {}, version: 1, appState: { active_tab_id: "p", tabs: [{ id: "p", workspace: { windows: [{ id: "one", session_id: "s1", agent_member_id: "m1", dynamic_title: "Current issue", status: "running" }] } }] } } }, options);
  const opened = [], reassigned = [], refreshed = [], switched = [], saved = [], continued = [];
  if (unknownRoster) rosterModel.update(state => ({ ...state, revision: null, members: [] }));
  const surface = createAgentsSurface({ document, storage, rosterModel, activityModel, windowCatalogModel, scheduleModel, switchModel, isContinuePending, onContinueSavedWork: workId => { continued.push(workId); onContinueSavedWork(workId); }, onSwitch: action => { switched.push(action); switchModel.update(state => ({ ...state, pending: action })); }, onOpenSavedWork: intent => saved.push(intent), onReassign: action => reassigned.push(action), onRefreshSchedule: () => refreshed.push(true), onOpenWork: assignment => { opened.push(assignment); onOpenWork(assignment); } });
  for (const node of surface.element.querySelectorAll("select, input")) node.focus = () => { activeElement = node; };
  document.querySelector("main").append(surface.element);
  const flush = () => { for (const fn of [...frames]) { frames.delete(fn); fn(); } };
  return { surface, document, window, frames, flush, rosterModel, rosterController, activityModel, windowCatalogModel, scheduleModel, opened, reassigned, refreshed, switchModel, switched, saved, continued };
}

test("Project window titles follow current member names only for an exact assigned Session", () => {
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  const definition = app.match(/      function windowDisplayTitle\(windowData\) \{[\s\S]*?\n      \}/)[0];
  const member = { member_id: "m1", name: "Maple", assignment: { session_id: "s1" } };
  const rosterModel = { read: () => ({ project_key: "p1", revision: "1", members: [member] }) };
  const title = new Function("rosterModel", "isAgentWindowPreset", "PM_WINDOW_TITLE", "projectPm", `${definition}; return windowDisplayTitle;`)(rosterModel, preset => preset === "agent", "Project Manager", projectPm);
  const data = { preset: "agent", session_id: "s1", agent_name: "Historical name", dynamic_title: "Current issue" };
  assert.equal(title(data), "Maple — Current issue");
  assert.equal(title({ ...data, session_id: "s2", agent_member_id: "m1" }), "Historical name — Current issue");
  assert.equal(title({ ...data, is_pm: true }), "Project Manager · Historical name — Starting");
  assert.equal(data.agent_name, "Historical name", "current display never mutates Session or window history");
  const renderKeyFunctions = ["appendRenderKeyPart", "appendWindowPlacementRenderKey", "workspaceWindowsRenderKey"]
    .map(name => app.match(new RegExp(`      function ${name}\\([^]*?\\n      \\}`))[0]).join("\n");
  const renderKey = new Function("windowDisplayTitle", "worksHost", "appState", "allProjectWindowIds", "windowWorktreeForm",
    `${renderKeyFunctions}; return workspaceWindowsRenderKey;`)(title, null, { active_tab_id: "p" }, () => ["w"], () => "");
  const workspace = { windows: [{ ...data, id: "w" }] }, previousKey = renderKey(workspace);
  member.name = "Birch";
  assert.notEqual(renderKey(workspace), previousKey, "roster rename invalidates the existing title render key without mutating a window");
  assert.match(app, /applyAgentRosterSnapshot\(event\.roster, event\.request_id\)/);
});

test("Agents replaces the old terminal surface with the approved roster contract", () => {
  assert.match(source, /rosterModel/);
  assert.doesNotMatch(source, /agents-grid|agent-tile|All agents|Columns|openTab|localStorage|mountTerminal/);
});

test("Agent history keeps Team and Past tabs, four real aggregates and reverse history", async () => {
  const f = await fixture();
  assert.deepEqual([...f.surface.element.querySelectorAll('[role="tab"]')].map(tab => tab.textContent), ["Team", "Past"]);
  assert.equal(f.surface.element.querySelectorAll(".roster-row").length, 2);
  assert.equal(f.surface.element.querySelectorAll(".roster-detail .roster-stat").length, 4);
  assert.equal(f.surface.element.querySelector(".roster-current-config").textContent, "Recorded name: — · Tool: — · Recorded model: —");
  const started = root => root.querySelector(".roster-current-start")?.textContent;
  assert.equal(started(f.surface.element), "Started: —");
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id !== "m1" ? member : { ...member,
    saved_manual_profile: { agent_id: "codex", model: "saved-model", reasoning: "high", runtime_target: "Docker", docker_service: "worker", skip_permissions: false },
    saved_manual_revision: `manual-profile-v1:${"a".repeat(64)}`,
    history: [...member.history, { session_id: "s1", started_at: "2026-10-23T09:15:00+09:00", role: "implementation", name: "Launch author", provider: "codex", model: "launch-model" }],
  }) })); f.flush();
  assert.doesNotMatch(f.surface.element.querySelector(".roster-detail").textContent, /saved-model/);
  assert.equal(f.surface.element.querySelector(".roster-current-config").textContent, "Recorded name: Launch author · Tool: codex · Recorded model: launch-model");
  assert.equal(started(f.surface.element), "Started: 2026-10-23 09:15");
  assert.equal(f.surface.element.querySelector('.roster-current-role').textContent, 'Role: Implementation');
  assert.deepEqual([...f.surface.element.querySelectorAll('.roster-history-role')].map(node => node.textContent), ['Role: —', 'Role: Project Manager']);
  const history = [...f.surface.element.querySelectorAll(".roster-history li")];
  assert.match(history[0].textContent, /Now.*#4777.*Current issue/s);
  assert.match(history[1].textContent, /Later/); assert.match(history[2].textContent, /Earlier/);
  assert.equal(history[1].querySelector(".roster-history-config")?.textContent, "Recorded name: — · Tool: — · Recorded model: —");
  assert.equal(history[2].querySelector(".roster-history-config")?.textContent, "Recorded name: Recorded author · Tool: claude · Recorded model: recorded-model");
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => ({ ...member, name: "Renamed current", provider: "codex", model: "current-model" })) })); f.flush();
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] h3').textContent, "Renamed current");
  assert.doesNotMatch(f.surface.element.querySelector(".roster-detail").textContent, /saved-model/);
  assert.equal(f.surface.element.querySelector(".roster-current-config").textContent, "Recorded name: Launch author · Tool: codex · Recorded model: launch-model");
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-history-config")].map(node => node.textContent), [
    "Recorded name: — · Tool: — · Recorded model: —", "Recorded name: Recorded author · Tool: claude · Recorded model: recorded-model",
  ]);
  assert.equal(f.surface.selectMember("m2"), true);
  assert.ok(f.document.activeElement === f.surface.element.querySelector('.roster-row[data-member-id="m2"]'), "selection restores keyboard focus to the new selected row");
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-detail .roster-stat b")].map(node => node.textContent), ["Not measured", "Not measured", "Not measured", "Not measured"]);
  assert.equal(f.surface.element.querySelector(".roster-detail .roster-open"), null, "idle members have no current terminal link");
  assert.equal(f.surface.selectMember("missing"), false);
});

test("Agents current pill, row task and Now task open the exact assignment, while idle members only select", async () => {
  const f = await fixture();
  f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-current').click();
  f.surface.element.querySelector(".roster-now button").click();
  const task = f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-purpose');
  assert.equal(task.tagName, "BUTTON"); task.click();
  assert.deepEqual(f.opened, [current, current, current]);
  const row = task.closest(".roster-row"), pill = row.querySelector(".roster-current");
  task.focus();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1" ? { ...member, name: "Updated member", tokens: 6000 } : member) }));
  f.windowCatalogModel.update(state => ({ catalog: { ...state.catalog, version: 2, appState: { ...state.catalog.appState,
    tabs: [{ id: "p", workspace: { windows: [{ id: "one", session_id: "s1", dynamic_title: "Updated purpose" }] } }] } } }));
  f.flush();
  assert.ok(f.surface.element.querySelector('.roster-row[data-member-id="m1"]') === row, "ordinary frames retain the same member row");
  assert.ok(row.querySelector(".roster-purpose") === task);
  assert.ok(row.querySelector(".roster-current") === pill);
  assert.ok(task.isConnected && f.document.activeElement === task, "ordinary frames retain the native keyboard target");
  assert.equal(task.textContent, "Updated purpose");
  assert.equal(row.querySelector("h3").textContent, "Updated member");
  // Issue #8512: statistics are shown in the member details only, not in the row.
  assert.equal(row.querySelector(".roster-stat"), null);
  f.rosterModel.update(state => ({ ...state, members: [...state.members].reverse() })); f.flush();
  assert.deepEqual([...row.parentElement.children].map(node => node.dataset.memberId), ["m2", "m1"]);
  f.rosterModel.update(state => ({ ...state, members: [...state.members].reverse() })); f.flush();
  assert.deepEqual([...row.parentElement.children].map(node => node.dataset.memberId), ["m1", "m2"]);
  assert.ok(row.querySelector(".roster-purpose") === task && task.isConnected, "reordered members retain exact native controls");
  const now = f.surface.element.querySelector(".roster-now button");
  const open = f.surface.element.querySelector(".roster-open");
  now.focus();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1" ? { ...member, tokens: 7000 } : member) }));
  f.flush();
  assert.ok(f.surface.element.querySelector(".roster-now button") === now && now.isConnected && f.document.activeElement === now,
    "ordinary telemetry retains the native current-work keyboard target");
  assert.ok(f.surface.element.querySelector(".roster-open") === open, "ordinary telemetry retains the native detail action");
  f.surface.selectMember("m2"); assert.equal(row.getAttribute("aria-selected"), "false");
  f.surface.selectMember("m1"); assert.equal(row.getAttribute("aria-selected"), "true");
  const successor = { ...current, runtime_incarnation: 5 };
  f.activityModel.update(() => ({ agents: [successor], count: 1 })); task.click(); pill.click(); now.click(); open.click();
  assert.equal(f.opened.length, 3, "captured buttons never redirect to a successor runtime");
  f.flush(); assert.equal(row.isConnected, false);
  f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-purpose').click();
  assert.deepEqual(f.opened[3], successor);
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m2"] .roster-purpose').tagName, "SPAN");
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m2"] .roster-current'), null);
  f.activityModel.update(() => ({ agents: [], count: 0 }));
  f.surface.element.querySelector(".roster-now button").click();
  task.click();
  assert.equal(f.opened.length, 4, "links captured before the frame must recheck live membership");
  f.flush(); assert.equal(f.surface.element.querySelector(".roster-now"), null);
});

test("Issue #4777 member links cannot follow the same runtime IDs into another host or project", async () => {
  const f = await fixture();
  const links = () => [".roster-workers .roster-purpose", ".roster-current", ".roster-now button", ".roster-open"]
    .map(selector => f.surface.element.querySelector(selector));
  for (const snapshot of [{ host_id: "next" }, { host_id: "next", project_key: "beta" }]) {
    const previous = links();
    f.activityModel.update(state => ({ ...state, snapshot }));
    for (const button of previous) button.click();
    assert.equal(f.opened.length, 0, "old actions must reject the new scope before repaint");
    f.flush();
    for (const button of links()) button.click();
    assert.deepEqual(f.opened.splice(0), [current, current, current, current]);
  }
});

test("Issue #6362 Agents keeps census-proven work busy before catalog hydration and across project tabs", async () => {
  const f = await fixture();
  const catalog = f.windowCatalogModel.read().catalog;
  const project = catalog.appState.tabs[0];
  f.windowCatalogModel.update(() => ({ catalog: { ...catalog, version: 2,
    appState: { ...catalog.appState, tabs: [{ ...project, workspace: { windows: [] } }] } } }));
  f.flush();
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-state').textContent, "Working on #4777",
    "an observed child stays busy while its window catalog is hydrating");
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-purpose').textContent, "Issue #4777");
  f.windowCatalogModel.update(() => ({ catalog: { ...catalog, version: 3,
    appState: { ...catalog.appState, tabs: [
      { ...project, workspace: { windows: [] } }, { ...project, id: "sibling" },
    ] } } }));
  f.flush();
  const task = f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-purpose');
  assert.equal(task.textContent, "Current issue", "window metadata enriches the same observed assignment across tabs");
  task.click();
  assert.deepEqual(f.opened, [current]);
  f.activityModel.update(state => ({ ...state, snapshot: { project_key: "this-project" } }));
  f.windowCatalogModel.update(() => ({ catalog: { ...catalog, version: 4,
    appState: { ...catalog.appState, tabs: [{ ...project, project_key: "another-project" }] } } }));
  f.flush();
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-purpose').textContent,
    "Issue #4777", "another project's catalog cannot enrich the observed assignment");
  f.surface.dispose();
});

test("Issue #4777 review shows only the target's implementers and a reserved reviewer counts once", async () => {
  const f = await fixture();
  const review = { window_id: "review", session_id: "r1", runtime_incarnation: 1, issue_number: 4777, is_pm: false, review_dispatch: true };
  f.activityModel.update(state => ({ ...state, count: 2, agents: [current, review] }));
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => ({ ...member, history: [
    { session_id: "past", role: member.member_id === "m1" ? "implementation" : "review", issue_number: 4777 },
    { session_id: "other", role: "implementation", issue_number: 4000 },
  ] })) }));
  f.flush();
  assert.equal(f.surface.element.querySelector(".roster-implementers")?.textContent, "Implemented by One");
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2"
    ? { ...member, assignment: { session_id: "r1", role: "review" } } : member) }));
  f.flush();
  assert.equal(f.surface.element.querySelector(".roster-review"), null);
  f.surface.element.querySelector('[data-member-id="m2"] .roster-purpose').click();
  assert.deepEqual(f.opened, [review]);
  f.surface.dispose();
});

test("disposing Agents releases active review rows and their controls", async () => {
  const f = await fixture();
  const review = { window_id: "review", session_id: "r1", runtime_incarnation: 1, review_dispatch: true };
  f.activityModel.update(state => ({ ...state, count: 2, agents: [current, review] }));
  f.flush();
  const list = f.surface.element.querySelector(".roster-reviews");
  assert.ok(list.querySelector(".roster-review button"));
  f.surface.dispose();
  assert.equal(list.querySelectorAll(".roster-review, button").length, 0);
});

test("Issue #7035 Agents lists slot-occupying review windows with name, target and state, and counts them as busy", async () => {
  const f = await fixture();
  f.activityModel.update(state => ({ ...state, count: 2, agents: [...state.agents,
    { window_id: "review", session_id: "r1", runtime_incarnation: 1, issue_number: 2970, is_pm: false, review_dispatch: true, agent_name: "ウタ" }] }));
  f.flush();
  const reviews = f.surface.element.querySelector('[aria-label="Review windows"]');
  assert.ok(reviews && !reviews.hidden, "running review windows are listed in Team");
  const row = reviews.querySelector('.roster-row[data-review-session-id="r1"]');
  assert.ok(row, "one row per observed review window");
  assert.equal(row.querySelector("h3").textContent, "ウタ");
  assert.equal(row.querySelector(".roster-purpose").textContent, "Review · Issue #2970");
  assert.equal(row.querySelector(".roster-state").textContent, "Reviewing #2970");
  assert.equal(row.querySelector(".roster-implementers")?.textContent, "Implementer unknown");
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="r1"]'), null, "a reviewer is not a roster member");
  const target = f.activityModel.read().agents[1], open = row.querySelector("button.roster-purpose");
  assert.ok(open, "a review task is keyboard reachable like a member's current task");
  open.click();
  assert.deepEqual(f.opened, [target]);
  assert.equal(f.surface.selectReview(target), true);
  assert.equal(f.document.activeElement, open);
  f.surface.sync();
  assert.ok(open === reviews.querySelector("button"), "the same review retains its button");
  assert.ok(f.document.activeElement === f.surface.element.querySelector(".roster-review button"), "readback preserves keyboard focus on the same review");
  assert.equal(f.surface.selectReview({ ...target, runtime_incarnation: 2 }), false);
  for (const snapshot of [{ host_id: "next" }, { host_id: "next", project_key: "beta" }]) {
    const previous = f.surface.element.querySelector(".roster-review button");
    previous.focus();
    const old = f.activityModel.read().snapshot;
    f.activityModel.update(state => ({ ...state, snapshot }));
    previous.click();
    assert.equal(f.opened.length, 1, "an old review button cannot follow a scope change");
    assert.equal(f.surface.selectReview({ ...target, hostId: old?.host_id, projectKey: old?.project_key }), false);
    f.flush();
    const fresh = f.surface.element.querySelector(".roster-review button");
    assert.ok(fresh !== previous && f.document.activeElement !== fresh, "focus cannot follow a scope change");
    assert.equal(f.surface.selectReview({ ...target, hostId: snapshot.host_id, projectKey: snapshot.project_key }), true);
    assert.equal(f.document.activeElement, fresh);
  }
  const currentOpen = f.surface.element.querySelector(".roster-review button");
  const currentTarget = { ...target, hostId: "next", projectKey: "beta" };
  currentOpen.click();
  assert.deepEqual(f.opened, [target, target]);
  f.activityModel.update(state => ({ ...state, count: null }));
  currentOpen.click();
  assert.equal(f.opened.length, 2, "unknown activity cannot authorize the retained review button");
  assert.equal(f.surface.selectReview(currentTarget), false);
  f.activityModel.update(state => ({ ...state, count: 2 }));
  f.activityModel.update(state => ({ ...state, count: 1, agents: state.agents.filter(agent => !agent.review_dispatch) }));
  currentOpen.click();
  assert.deepEqual(f.opened, [target, target], "a detached button cannot open a retired review");
  assert.equal(f.surface.selectReview(currentTarget), false);
  f.flush();
  assert.equal(reviews.hidden, true, "the list hides once no review window runs");
  f.surface.dispose();
});

const planned = () => ({ snapshot: { project_key: "project", roster_revision: 3, queue_revision: "queue-v1:one", schedule_revision: 7,
  members: [{ agent_member_id: "m1", issues: [{ issue_number: 5002, reason: "same_spec_continuation" }, { issue_number: 5003, reason: "queue_order" }, { issue_number: 5004, reason: "assigned_by_you" }], empty_reason: null },
    { agent_member_id: "m2", issues: [], empty_reason: "No queued issue" }] }, error: null, pending: false });

async function chooseTarget(f, issue = 5002) {
  const entry = f.surface.element.querySelector(`.roster-plan[data-issue-number="${issue}"]`);
  assert.ok(entry, "canonical plan has a reassignment control");
  const select = entry.querySelector("select");
  select.querySelector('option[value="m2"]').selected = true;
  select.dispatchEvent(new f.window.Event("change", { bubbles: true }));
  await Promise.resolve();
  return entry.querySelector("button");
}

test("Agents inserts canonical ordered plans and reasons before history without inventing an idle assignment", async () => {
  const f = await fixture({ schedule: planned() });
  const section = f.surface.element.querySelector(".roster-plans");
  assert.ok(section, "selected member shows canonical plans");
  assert.ok(section.previousElementSibling.querySelector(".roster-now"), "current work precedes future plans");
  assert.deepEqual([...section.querySelectorAll(".roster-plan")].map(node => node.dataset.issueNumber), ["5002", "5003", "5004"]);
  assert.deepEqual([...section.querySelectorAll(".roster-plan-reason")].map(node => node.textContent), ["Same SPEC continuation", "Queue order", "Assigned by you"]);
  assert.equal(section.nextElementSibling.className, "roster-history");
  assert.equal(section.querySelector("select").getAttribute("aria-label"), "Assign issue #5002 to member");
  assert.deepEqual([...section.querySelectorAll("select")[0].querySelectorAll("option")].map(node => node.value), ["", "m2"]);
  f.surface.selectMember("m2");
  assert.match(f.surface.element.querySelector(".roster-plans").textContent, /No queued issue/);
  assert.equal(f.surface.element.querySelector(".roster-plans select"), null);
  assert.equal(f.surface.element.querySelector(".roster-now"), null);
});

test("Agents reassigns once with captured revisions and waits for canonical readback", async () => {
  const f = await fixture({ schedule: planned() });
  const button = await chooseTarget(f); button.click(); button.click();
  assert.deepEqual(f.reassigned, [{ kind: "reassign", issue_number: 5002, source_member_id: "m1", target_member_id: "m2", expected_roster_revision: 3, expected_queue_revision: "queue-v1:one", expected_schedule_revision: 7 }]);
  assert.match(f.surface.element.querySelector(".roster-plans").textContent, /Updating plans/);
  assert.equal(f.surface.element.querySelectorAll('.roster-plan[data-issue-number="5002"]').length, 1, "sending does not optimistically move the issue");
  f.scheduleModel.update(state => ({ ...state, pending: true })); f.flush();
  assert.equal(f.surface.element.querySelector(".roster-plan select").disabled, true);
  f.surface.element.querySelector('.roster-plans [data-action="refresh-plans"]').click();
  assert.deepEqual(f.refreshed, [true], "Refresh remains reachable after response loss");
  f.scheduleModel.update(state => ({ ...state, pending: false })); f.flush();
  assert.doesNotMatch(f.surface.element.querySelector(".roster-plans").textContent, /Updating plans/, "a canonical unchanged read releases the local response-loss guard");
  (await chooseTarget(f)).click(); assert.equal(f.reassigned.length, 2);
  f.scheduleModel.update(state => ({ ...state, pending: false, snapshot: { ...state.snapshot, schedule_revision: 8, members: [
    { agent_member_id: "m1", issues: state.snapshot.members[0].issues.slice(1), empty_reason: null },
    { agent_member_id: "m2", issues: [state.snapshot.members[0].issues[0]], empty_reason: null },
  ] } })); f.flush();
  assert.equal(f.surface.element.querySelector('.roster-plan[data-issue-number="5002"]'), null);
  const updated = f.surface.element.querySelector(".roster-plans");
  assert.ok(updated.previousElementSibling.classList.contains("roster-current-work"), "changed plans remain after the retained current work");
  assert.equal(updated.nextElementSibling.className, "roster-history");
  f.surface.selectMember("m2");
  assert.equal(f.surface.element.querySelector('.roster-plan[data-issue-number="5002"]')?.dataset.issueNumber, "5002");
});

test("Issue #8526: Agents assigns a waiting issue once with the revisions it read", async () => {
  const schedule = planned();
  schedule.snapshot = { ...schedule.snapshot, unassigned: [{ issue_number: 6001, cause: "undecided", since: "2026-12-24T00:00:00Z" }] };
  const f = await fixture({ schedule });
  const row = f.surface.element.querySelector('[aria-label="Waiting for an assignment"] li');
  const select = row.querySelector("select");
  select.querySelector('option[value="m2"]').selected = true;
  select.dispatchEvent(new f.window.Event("change", { bubbles: true }));
  await Promise.resolve();
  const button = row.querySelector("button"); button.click(); button.click();
  assert.deepEqual(f.reassigned, [{ kind: "assign", issue_number: 6001, member_id: "m2", expected_roster_revision: 3,
    expected_queue_revision: "queue-v1:one", expected_schedule_revision: 7 }]);
});

test("Issue #8526: Agents does not assign on plans newer than the ones shown", async () => {
  const schedule = planned();
  schedule.snapshot = { ...schedule.snapshot, unassigned: [{ issue_number: 6001, cause: "undecided", since: "2026-12-24T00:00:00Z" }] };
  const f = await fixture({ schedule });
  const row = f.surface.element.querySelector('[aria-label="Waiting for an assignment"] li');
  const select = row.querySelector("select");
  select.querySelector('option[value="m2"]').selected = true;
  select.dispatchEvent(new f.window.Event("change", { bubbles: true }));
  await Promise.resolve();
  f.scheduleModel.update(state => ({ ...state, snapshot: { ...state.snapshot, schedule_revision: 8 } }));
  row.querySelector("button").click();
  assert.equal(f.reassigned.length, 0);
});

test("Agents refuses stale plan controls and preserves plans with Refresh recovery on errors", async () => {
  const f = await fixture({ schedule: planned() });
  const stale = await chooseTarget(f);
  f.scheduleModel.update(state => ({ ...state, snapshot: { ...state.snapshot, schedule_revision: 8 } }));
  stale.click();
  assert.equal(f.reassigned.length, 0);
  assert.match(f.surface.element.querySelector(".roster-plans").textContent, /changed.*Refresh/i);
  f.scheduleModel.update(state => ({ ...state, error: "Readback unavailable", pending: false })); f.flush();
  assert.match(f.surface.element.querySelector(".roster-plans").textContent, /Readback unavailable/);
  assert.equal(f.surface.element.querySelector(".roster-plan button").disabled, true);
  assert.match(f.surface.element.querySelector(".roster-plan button").getAttribute("aria-description"), /Refresh plans/);
  assert.equal(f.surface.element.querySelectorAll(".roster-plan").length, 3);
  f.surface.element.querySelector('.roster-plans [data-action="refresh-plans"]').click();
  assert.deepEqual(f.refreshed, [true]);
  f.scheduleModel.update(() => planned()); f.rosterModel.update(state => ({ ...state, revision: 4 })); f.flush();
  assert.equal(f.surface.element.querySelector(".roster-plan button").disabled, true);
  assert.match(f.surface.element.querySelector(".roster-plan button").getAttribute("aria-description"), /Refresh plans/);
  f.scheduleModel.update(() => ({ snapshot: null, error: null, pending: false })); f.flush();
  assert.match(f.surface.element.querySelector(".roster-plans").textContent, /Plans unavailable/);
});

test("Agents planned controls use Operator styles", async () => {
  const f = await fixture({ schedule: planned() });
  assert.ok(f.surface.element.querySelector("select"));
  assert.match(styles, /\.roster-plan-controls\s*\{[^}]*flex-wrap:\s*wrap/s);
  assert.match(styles, /\.agents-surface select\s*\{[^}]*var\(--color-/s);
  assert.doesNotMatch(styles, /#[0-9a-f]{3,8}\b|rgba?\(/i);
  assert.doesNotMatch(source, /position:\s*fixed/);
  assert.doesNotMatch(source, /modal-backdrop/);
  assert.equal(f.surface.element.querySelector('[role="dialog"], .modal-backdrop'), null, "planned controls stay inline");
  f.surface.dispose();
});

test("Agents keeps a selected plan control and keyboard focus across unrelated catalog, usage and switch progress updates", async () => {
  const f = await fixture({ schedule: planned(), switching: switchingState() }); await chooseTarget(f);
  const section = f.surface.element.querySelector(".roster-plans"), select = section.querySelector("select"), button = section.querySelector(".roster-plan button");
  select.focus();
  f.windowCatalogModel.update(state => ({ catalog: { ...state.catalog, version: 2 } }));
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => ({ ...member, tokens: 6000 })) })); f.flush();
  assert.ok(f.surface.element.querySelector(".roster-plans") === section, "unchanged plan controls remain attached while surrounding details refresh");
  assert.ok(section.querySelector("select") === select);
  assert.equal(select.value, "m2"); assert.equal(button.disabled, false);
  assert.ok(select.isConnected); assert.ok(f.document.activeElement === select);
  f.switchModel.update(state => ({ ...state, intents: [{ operation_id: "op", member_id: "m1", source_issue_number: 4777, target_issue_number: 5002, stage: "checkpointing" }] })); f.flush();
  assert.ok(f.surface.element.querySelector(".roster-plans select") === select, "switch progress preserves Reassign controls");
  assert.ok(f.document.activeElement === select); assert.equal(select.value, "m2");
  f.surface.dispose();
  assert.equal(section.querySelectorAll("button, select").length, 0, "disposing unmounts plans and switch controls");
  assert.equal(section.isConnected, false);
});

test("Issue #4777 AC-HO1/AC-HO2: Past names its project and separates another repository's issues", async () => {
  const f = await fixture();
  const panel = f.surface.element.querySelector(".roster-past");
  const author = { ...f.rosterModel.read().past_contributors[0], session_id: "author", other_repository_issue_numbers: [4000] };
  f.rosterModel.update(state => ({ ...state, project_name: "Alpha", repository: "acme/alpha", past_contributors: [author] }));
  f.flush();
  assert.equal(panel.querySelector("[data-history-scope]").textContent, "Project Alpha · acme/alpha");
  assert.equal(f.surface.element.querySelector(".agent-history [data-history-scope]").textContent, "Project Alpha · acme/alpha");
  assert.equal(panel.querySelector('td[data-label="Issues"]').textContent, "#4000, #4000 (another repository)");
});

test("Past keeps a contributor row across updates and releases the panel contents on disposal", async () => {
  const f = await fixture();
  const panel = f.surface.element.querySelector(".roster-past");
  const author = { ...f.rosterModel.read().past_contributors[0], session_id: "author" };
  f.rosterModel.update(state => ({ ...state, past_contributors: [author] }));
  f.flush();
  const row = panel.querySelector("tbody tr");
  f.rosterModel.update(state => ({ ...state, past_contributors: [
    { ...author, session_id: "reviewer", kind: "review" }, { ...author, post_count: 5 },
  ] }));
  f.flush();
  assert.ok(panel.querySelectorAll("tbody tr")[1] === row, "the same session retains its row");
  assert.equal(row.lastElementChild.textContent, "5");
  f.surface.dispose();
  assert.equal(panel.childElementCount, 0);
});

test("Agents batches shared updates, keeps stable member selection, and releases its resources", async () => {
  const f = await fixture();
  f.surface.selectMember("m2");
  for (let i = 0; i < 8; i++) f.rosterModel.update(state => ({ ...state, members: state.members.map(m => m.member_id === "m2" ? { ...m, name: `Member ${i}` } : m) }));
  const shown = () => f.surface.element.querySelector('.roster-row[data-member-id="m2"] h3').textContent;
  assert.equal(f.frames.size, 1); assert.equal(shown(), "Two");
  f.flush(); assert.equal(shown(), "Member 7");
  f.rosterModel.update(state => ({ ...state, error: "Read unavailable", past_complete: false })); f.flush();
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-past-kpis .roster-stat b")].map(node => node.textContent), ["—", "—", "—", "—"]);
  assert.match(f.surface.element.textContent, /Read unavailable/);
  f.activityModel.update(() => ({ agents: [], count: null })); f.surface.selectMember("m1"); f.flush();
  assert.match(f.surface.element.querySelector('.roster-row[data-member-id="m1"]').textContent, /Activity unavailable/);
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-current, .roster-detail .roster-open'), null);
  assert.match(f.surface.element.querySelector(".roster-detail").textContent, /Activity unavailable/);
  assert.match(f.surface.element.querySelector('.roster-row[data-member-id="m2"]').textContent, /Waiting for the next issue/);
  const notice = () => f.surface.element.querySelector(".roster-detail p.roster-description");
  const original = notice();
  assert.equal(original.textContent, "Activity unavailable");
  f.surface.sync();
  const retained = notice() === original;
  f.surface.dispose(); assert.equal(f.frames.size, 0);
  assert.deepEqual({ retained, remaining: !!notice() }, { retained: true, remaining: false });
});


test("legacy roster entries are waiting once work ends and retain their identity across readback", async () => {
  let workSurface;
  const f = await fixture({ onOpenWork: assignment => workSurface.openWork(assignment) });
  f.surface.selectMember("m2");
  f.rosterModel.update(state => ({ ...state, capacity: 1, members: [
    ...state.members.map(member => member.member_id === "m1" ? { ...member, enabled: false } : member),
    { member_id: "rested-idle", name: "Rested idle", enabled: false, assignment: null, history: [] },
  ] })); f.flush();
  const { createWorksSurface } = await import("../works-surface.js");
  workSurface = createWorksSurface({ document: f.document, windowCatalogModel: f.windowCatalogModel, activityModel: f.activityModel, rosterModel: f.rosterModel,
    windowDisplayTitle: data => data.dynamic_title || data.title || "Agent", mountTerminal() {}, mountPreview() { return () => {}; },
    onSelectMember: id => f.surface.selectMember(id) });
  f.document.querySelector("main").append(workSurface.element); workSurface.sync();
  workSurface.element.querySelector(".work-member").click();
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"]')?.getAttribute("aria-selected"), "true");
  assert.match(f.surface.element.querySelector('.roster-row[data-member-id="m1"]').textContent, /Working/);
  const rested = f.surface.element.querySelector('.roster-row[data-member-id="rested-idle"]');
  assert.ok(rested, "a legacy member remains registered without a live assignment");
  assert.equal(rested.querySelector(".roster-state").textContent, "Waiting");
  assert.match(rested.querySelector(".roster-purpose").textContent, /Waiting for the next issue/);
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-row")].map(row => row.dataset.memberId), ["m1", "m2", "rested-idle"]);
  f.surface.element.querySelector(".roster-now button").click();
  assert.deepEqual(f.opened, [current]); assert.equal(workSurface.isVisible("one"), true);
  f.activityModel.update(() => ({ agents: [], count: 0 })); f.flush();
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-state').textContent, "Waiting");
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"]').getAttribute("aria-selected"), "true");
  assert.match(f.surface.element.querySelector(".roster-detail").textContent, /Recorded author/);
  f.surface.selectMember("rested-idle");
  f.activityModel.update(() => ({ agents: [], count: null })); f.flush();
  const saved = f.rosterModel.read();
  f.rosterController.applyAgentRosterSnapshot({ ...saved, project_key: "project", revision: 4,
    members: saved.members.map(member => ({ ...member, agent_member_id: member.member_id })) }); f.flush();
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="rested-idle"]'), rested);
  assert.equal(rested.getAttribute("aria-selected"), "true");
  workSurface.dispose(); f.surface.dispose();
});


test("Agents restores the selected member without writes during unknown hydration", async () => {
  const values = new Map(), writes = [];
  const storage = { get: key => values.get(key), set: (key, value) => { values.set(key, value); writes.push(value); }, delete: key => { values.delete(key); writes.push(null); } };
  const first = await fixture({ storage });
  first.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2" ? { ...member, enabled: false } : member) })); first.flush();
  first.surface.selectMember("m2");
  const known = first.rosterModel.read(); first.surface.dispose();
  const restored = await fixture({ storage, unknownRoster: true });
  const beforeHydration = [...writes];
  restored.windowCatalogModel.update(state => ({ catalog: { ...state.catalog, version: 2 } })); restored.flush();
  assert.deepEqual(writes, beforeHydration, "unknown roster must not discard the selection");
  restored.rosterModel.update(() => known); restored.flush();
  assert.equal(restored.surface.element.querySelector('[data-member-id="m2"]').getAttribute("aria-selected"), "true");
  restored.rosterModel.update(state => ({ ...state, revision: 4, members: [state.members[0]] })); restored.flush();
  assert.equal(restored.surface.element.querySelector('[data-member-id="m1"]').getAttribute("aria-selected"), "true");
  assert.equal(writes.at(-1), "m1", "known removal saves the existing fallback");
  restored.rosterModel.update(state => ({ ...state, revision: 5, members: [] })); restored.flush();
  assert.equal(writes.at(-1), null, "a known empty roster clears the stale preference");
  restored.surface.dispose();
});

test("an observation timestamp alone preserves roster detail, controls and selection", async () => {
  const f = await fixture();
  const detail = f.surface.element.querySelector(".roster-detail").firstElementChild;
  const currentControl = f.surface.element.querySelector(".roster-now button");
  const terminal = f.surface.element.querySelector(".roster-open");
  const row = f.surface.element.querySelector('.roster-row[data-member-id="m1"]');
  for (let i = 0; i < 8; i++) f.activityModel.update(state => ({ ...state, snapshot: { observed_at: `2026-10-25T00:00:0${i}Z` } }));
  assert.equal(f.frames.size, 0, "census watermarks do not schedule presentation work");
  f.flush();
  assert.ok(f.surface.element.querySelector(".roster-detail").firstElementChild === detail);
  assert.ok(f.surface.element.querySelector(".roster-now button") === currentControl);
  assert.ok(f.surface.element.querySelector('.roster-row[data-member-id="m1"]') === row);
  assert.equal(row.getAttribute("aria-selected"), "true");
  f.surface.dispose();
  f.activityModel.update(() => ({ agents: [], count: 0 }));
  f.rosterModel.update(state => ({ ...state, members: [] }));
  f.windowCatalogModel.update(() => ({ catalog: null }));
  assert.deepEqual({
    connected: currentControl.isConnected,
    terminal: terminal.isConnected,
    actions: f.surface.element.querySelectorAll(".roster-actions").length,
    rows: f.surface.element.querySelectorAll(".roster-now").length,
    sections: f.surface.element.querySelectorAll(".roster-current-work").length,
    pending: f.frames.size,
  }, { connected: false, terminal: false, actions: 0, rows: 0, sections: 0, pending: 0 });
});

test("a row shows this project's assignments only, and opens the exact one", async () => {
  const f = await fixture();
  const summaries = [
    { project_key: "project", project_name: "Alpha", session_id: "s1", issue_number: 4777, state: "Recorded Running" },
    { project_key: "project-b", project_name: "Beta", session_id: "foreign", issue_number: null, state: "Recorded Waiting" },
  ];
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member =>
    member.member_id === "m1" ? { ...member, active_assignments: summaries } : member) })); f.flush();
  const row = f.surface.element.querySelector('.roster-row[data-member-id="m1"]');
  assert.deepEqual([...row.querySelectorAll("[data-assignment-project]")].map(node => node.textContent), ["Alpha · #4777 · Recorded Running"]);
  assert.equal(row.querySelectorAll(".roster-purpose").length, 1, "the current-work control stays distinct");
  row.querySelector('[data-assignment-project="project"]').click();
  assert.deepEqual(f.opened, [current], "it still requires the exact current census");
  f.surface.dispose();
  assert.equal(row.querySelectorAll("[data-assignment-project]").length, 0);
});


const switchingState = () => ({ snapshot: { project_key: "project", intents: [] }, intents: [], pending: null, error: null, disconnected: false });

test("#8920: disabled plan actions explain the actual blocker visually and to screen readers", async () => {
  const f = await fixture({ schedule: planned(), switching: switchingState() });
  const plan = () => f.surface.element.querySelector('.roster-plan[data-issue-number="5002"]');
  const check = (button, pattern) => {
    assert.equal(button.disabled, true);
    const reason = button.getAttribute("aria-description");
    assert.match(reason, pattern);
    assert.ok(plan().textContent.includes(reason));
  };
  const reassign = () => plan().querySelector('button[aria-label^="Reassign"]');
  const next = () => plan().querySelector('[data-action="switch-next"]');
  check(reassign(), /choose a member/i);
  assert.equal(next().disabled, false, "switch uses the current member");
  await chooseTarget(f);
  assert.equal(reassign().getAttribute("aria-description"), null);
  for (const [patch, reason] of [
    [{ disconnected: true }, /reconnect/i],
    [{ error: "Lost response" }, /refresh/i],
    [{ intents: [{ member_id: "m1", stage: "unknown" }] }, /refresh/i],
    [{ pending: { member_id: "m1" } }, /request/i],
    [{ intents: [{ member_id: "m1", stage: "checkpointing" }] }, /in progress/i],
  ]) {
    f.switchModel.update(() => ({ ...switchingState(), ...patch })); f.flush();
    check(next(), reason);
  }
  f.switchModel.update(switchingState); f.flush();
  assert.equal(next().getAttribute("aria-description"), null);
  f.scheduleModel.update(state => ({ ...state, pending: true })); f.flush();
  check(reassign(), /updating/i);
  f.surface.dispose();
});

test("Agents switches only the next planned issue from an exact live source and sends one stable request", async () => {
  const f = await fixture({ schedule: planned(), switching: switchingState() });
  const buttons = f.surface.element.querySelectorAll('[data-action="switch-next"]');
  assert.equal(buttons.length, 1);
  assert.equal(buttons[0].textContent, "Switch to next issue");
  assert.equal(buttons[0].closest(".roster-plan").dataset.issueNumber, "5002");
  buttons[0].click(); buttons[0].click();
  assert.equal(f.switched.length, 1);
  const action = f.switched[0];
  assert.match(action.operation_id, /^[0-9a-f-]{36}$/i);
  assert.deepEqual(Object.keys(action).sort(), ["expected_roster_revision", "kind", "member_id", "operation_id", "target_issue_number"]);
  assert.deepEqual({ ...action, operation_id: "id" }, { kind: "request", operation_id: "id", member_id: "m1", expected_roster_revision: 3, target_issue_number: 5002 });
  const status = f.surface.element.querySelector(".roster-switch-status");
  assert.equal(status.getAttribute("role"), "status");
  assert.equal(status.getAttribute("aria-live"), "polite");
  assert.match(status.textContent, /#4777.*#5002.*Awaiting/s);
  assert.equal(f.surface.element.querySelector('[data-action="switch-next"]').disabled, true);
  f.surface.selectMember("m2");
  assert.equal(f.surface.element.querySelector('[data-action="switch-next"]'), null, "an idle member never supplies a source");
  f.surface.dispose();
});

test("Agents rechecks captured live source and schedule authority before switching", async () => {
  const f = await fixture({ schedule: planned(), switching: switchingState() });
  let button = f.surface.element.querySelector('[data-action="switch-next"]');
  assert.ok(button);
  f.activityModel.update(() => ({ count: 1, agents: [{ ...current, runtime_incarnation: 5 }] }));
  button.click();
  assert.equal(f.switched.length, 0, "a new child incarnation cannot reuse a captured source");
  f.flush(); button = f.surface.element.querySelector('[data-action="switch-next"]');
  f.scheduleModel.update(state => ({ ...state, snapshot: { ...state.snapshot, schedule_revision: 8 } }));
  button.click();
  assert.equal(f.switched.length, 0);
  f.activityModel.update(() => ({ count: 1, agents: [{ ...current, is_pm: true }] })); f.flush();
  assert.equal(f.surface.element.querySelector('[data-action="switch-next"]'), null, "PM and stale window records are not sources");
  f.surface.dispose();
});

test("Agents announces switch stages, cancels before stop, and offers saved Works after failure", async () => {
  const f = await fixture({ schedule: planned(), switching: switchingState() });
  const intent = { operation_id: "op", member_id: "m1", source_issue_number: 4777, target_issue_number: 5002, stage: "checkpointing" };
  const progress = value => { f.switchModel.update(state => ({ ...state, intents: [value], pending: null })); f.flush(); };
  progress(intent);
  assert.match(f.surface.element.querySelector(".roster-switch-status").textContent, /#4777.*#5002.*Saving/s);
  const cancel = f.surface.element.querySelector('[data-action="cancel-switch"]');
  assert.ok(cancel); cancel.click(); cancel.click();
  assert.deepEqual(f.switched, [{ kind: "cancel", operation_id: "op" }]);
  progress({ ...intent, stage: "stopping_current" });
  assert.match(f.surface.element.querySelector(".roster-switch-status").textContent, /Stopping current/);
  assert.equal(f.surface.element.querySelector('[data-action="cancel-switch"]'), null);
  progress({ ...intent, stage: "launching_next" });
  assert.match(f.surface.element.querySelector(".roster-switch-status").textContent, /Launching next/);
  progress({ ...intent, stage: "failed", reason: "Launch failed; saved work is retained" });
  const recovery = f.surface.element.querySelector('[data-action="open-saved-work"]');
  assert.equal(recovery?.textContent, "Open saved work in Monitor"); recovery.click();
  assert.deepEqual(f.opened, [current], "a pre-stop failure focuses the exact still-live source in Monitor");
  assert.deepEqual(f.saved, []);
  f.activityModel.update(state => ({ ...state, snapshot: { host_id: "next" } }));
  recovery.click();
  assert.equal(f.opened.length, 1);
  f.flush();
  f.surface.element.querySelector('[data-action="open-saved-work"]').click();
  assert.equal(f.opened.length, 2, "recovery is rebound to the new host after repaint");
  f.switchModel.update(state => ({ ...state, disconnected: true })); f.flush();
  assert.match(f.surface.element.querySelector(".roster-switch-status").textContent, /Unknown.*Reconnect/s);
  f.switchModel.update(() => ({ ...switchingState(), intents: [{ ...intent, stage: "completed" }], notice: { member_id: "m1", message: "No saved request was observed. Request again to recheck the current member." } })); f.flush();
  const absent = f.surface.element.querySelector(".roster-switch-status");
  assert.equal(absent?.getAttribute("role"), "status");
  assert.equal(absent?.textContent, "No saved request was observed. Request again to recheck the current member.");
  assert.equal(f.surface.element.querySelector('[data-action="switch-next"]').disabled, false);
  f.surface.dispose();
});

test("Project app routes switch receipts and reads switches with Agents refresh without a poller", () => {
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  assert.match(app, /case "agent_switch":\s*applyAgentSwitchSnapshot\(event\.snapshot\)/);
  assert.match(app, /case "agent_switch_error":\s*applyAgentSwitchError\(event\)/);
  assert.match(app, /send\(\{ kind: "agent_switch", action \}\)/);
  assert.match(app, /onRefreshSchedule:.*requestAgentSwitch\(\)/);
  assert.match(app, /if \(host && changed\).*requestAgentSwitch\(\)/);
  assert.match(app, /clearAgentSwitch\(\)/);
});


test("Agents continues only server-eligible saved work through the existing correlated dispatcher", async () => {
  const { createContinueWorkDispatcher, createLaunchPendingController } = await import("../launch-pending-controller.js");
  let dispatcher, pending;
  const f = await fixture({ schedule: planned(), switching: switchingState(), onContinueSavedWork: id => dispatcher.dispatch(id), isContinuePending: id => pending.isPending(`continue:${id}`) });
  const sent = [];
  pending = createLaunchPendingController({ onChange: () => f.surface.sync(), setTimeoutFn: () => 1, clearTimeoutFn() {} });
  dispatcher = createContinueWorkDispatcher({ launchPending: pending, send: action => sent.push(action) });
  const intent = { operation_id: "switch-operation", member_id: "m1", source_issue_number: 4777, target_issue_number: 5002, stage: "unknown", saved_work_id: "opaque-saved-work", can_resume_saved: false };
  const update = value => { f.switchModel.update(state => ({ ...state, intents: [value] })); f.flush(); };
  update(intent);
  assert.equal(f.surface.element.querySelector('[data-action="continue-saved-work"]'), null, "an opaque Work id alone cannot authorize continuation");
  update({ ...intent, saved_work_id: null, can_resume_saved: true });
  assert.equal(f.surface.element.querySelector('[data-action="continue-saved-work"]'), null);
  update({ ...intent, can_resume_saved: true });
  const button = f.surface.element.querySelector('[data-action="continue-saved-work"]');
  assert.equal(button?.textContent, "Continue saved work");
  button.click(); button.click();
  assert.deepEqual(f.continued, ["opaque-saved-work"]);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, "continue_work"); assert.equal(sent[0].work_id, "opaque-saved-work");
  assert.match(sent[0].operation_id, /^continue-[0-9a-f-]{36}$/i);
  assert.equal(button.disabled, true);
  const outcome = { kind: "continue_work_outcome", operation_id: sent[0].operation_id, work_id: "opaque-saved-work", outcome: "failed", message: "Source authority changed" };
  assert.deepEqual(dispatcher.handleOutcome(outcome), outcome);
  assert.equal(button.disabled, false, "the real outcome settles existing continuation pending state");
  assert.match(f.surface.element.querySelector(".roster-switch-status").textContent, /Unknown/);
  assert.doesNotMatch(f.surface.element.querySelector(".roster-switch-status").textContent, /completed|continued successfully/i);
  update({ ...intent, stage: "launching_next", can_resume_saved: true });
  assert.ok(f.surface.element.querySelector('[data-action="continue-saved-work"]'), "saved source recovery does not require an automatic-exit receipt");
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  assert.match(app, /onContinueSavedWork:.*continueWorkDispatcher\.dispatch\(workId\)/);
  f.surface.dispose();
});

test("#8553: the dedicated PM is fixed first", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2"
    ? { ...member, traits: { dedicated_pm: true } } : member) }));
  f.flush();
  const root = f.surface.element;
  assert.equal(root.querySelector(".roster-row").dataset.memberId, "m2");
  assert.equal(root.querySelector(".roster-workers .roster-row").dataset.memberId, "m1");
  assert.equal(root.querySelector("input, .roster-row button[data-action]"), null, "agents are not edited here");
  f.surface.dispose();
});

// Issue #8513: 0 differs from "not measured".
test("Agents tells 0 from not measured", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
    ? { ...member, issue_count: 0 } : member) })); f.flush();
  const statValues = () => [...f.surface.element.querySelectorAll(".roster-detail .roster-stat b")].map(node => node.textContent);
  f.surface.selectMember("m1"); f.flush();
  assert.equal(statValues()[0], "0", "a measured zero reads 0");
  const assigned = f.surface.element.querySelector(".roster-detail .roster-stat b");
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
    ? { ...member, issue_count: 3 } : member) })); f.flush();
  const retained = assigned === f.surface.element.querySelector(".roster-detail .roster-stat b");
  assert.equal(statValues()[0], "3");
  f.surface.selectMember("m2"); f.flush();
  assert.deepEqual(statValues(), ["Not measured", "Not measured", "Not measured", "Not measured"]);
  f.surface.dispose();
  f.rosterModel.update(state => ({ ...state, members: [] }));
  assert.deepEqual({ retained, sections: f.surface.element.querySelectorAll(".roster-stats").length, pending: f.frames.size },
    { retained: true, sections: 0, pending: 0 });
});

// Issue #7649 (SPEC #7007 T-031): history and planned assignments belong to
// the project's Agent history screen.
const historyAndPlans = surface => ({
  pastTab: surface.element.querySelector(".roster-tabs"),
  past: surface.element.querySelector(".roster-past"),
  plans: surface.element.querySelector(".roster-plans"),
  current: surface.element.querySelector(".roster-current-work"),
  history: surface.element.querySelector(".roster-history:not(.roster-current-work)"),
  project: surface.element.querySelector(".agent-history-plans-host"),
});

test("AC-1/AC-2: the project's agents screen lists every member's history and the assignment plan", async () => {
  const f = await fixture({ schedule: planned() });
  assert.equal(f.surface.element.querySelector("h2").textContent, "Agent history");
  for (const [name, node] of Object.entries(historyAndPlans(f.surface))) assert.equal(node.hidden, name === "past", `${name} is shown on Agent history`);
  const host = f.surface.element.querySelector(".agent-history-plans-host");
  assert.equal(host.closest(".roster-team") !== null, true);
  const rows = [...host.querySelectorAll('table[aria-label="Agent history"] tbody tr')].map(row => row.dataset.sessionId);
  assert.deepEqual(rows, ["s2", "s0"]);
  assert.equal(host.querySelector('tr[data-session-id="s0"]').dataset.role, "pm");
  assert.match(host.querySelector('tr[data-session-id="s0"]').textContent, /recorded-model/);
  assert.deepEqual([...host.querySelectorAll('[aria-label="Planned assignments"] li')].map(item => `${item.dataset.memberId}:${item.dataset.issueNumber}`),
    ["m1:5002", "m1:5003", "m1:5004"]);
  f.surface.dispose();
});

test("assignment history keeps sessions across reordering and releases rows on disposal", async () => {
  const f = await fixture();
  const rows = () => [...f.surface.element.querySelectorAll(".roster-history:not(.roster-current-work) li")];
  const [later, earlier] = rows();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id !== "m1" ? member : {
    ...member, history: member.history.map(item => item.session_id !== "s0" ? item : {
      ...item, ended_at: "2026-10-24T00:00:00Z", result: "updated",
    }),
  }) }));
  f.flush();
  const [first, second] = rows();
  const result = first.lastElementChild.textContent;
  f.surface.dispose();
  f.rosterModel.update(state => ({ ...state, members: [] }));
  f.activityModel.update(() => ({ agents: [], count: 0 }));
  f.windowCatalogModel.update(() => ({ catalog: null }));
  assert.deepEqual({ moved: first === earlier && second === later, result, remaining: rows().length, pending: f.frames.size },
    { moved: true, result: "updated", remaining: 0, pending: 0 });
});
