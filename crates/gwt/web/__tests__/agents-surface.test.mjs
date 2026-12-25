import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { readFileSync } from "node:fs";
import { createUiStateStore } from "../ui-state-store.js";
import { createPmSettingsPanel } from "../pm-settings-panel.js";
import { installSettingsOpenHandler } from "../settings-surface.js";
import { createAgentsSurface } from "../agents-surface.js";
import { projectPm } from "../app-chrome.js";
import { createAgentRosterModel, createMemberTuningModel } from "../agent-activity-model.js";

// Times follow the reader's clock.
process.env.TZ = "Asia/Tokyo";

const source = readFileSync(new URL("../agents-surface.js", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/works-agents.css", import.meta.url), "utf8");

test("mobile Agents checkboxes override the shared form's last-child minimum", () => {
  assert.match(styles, /@media \(max-width: 600px\)\s*\{[^}]*:root\[data-theme\] \.agents-surface input\.settings-checkbox\s*\{[^}]*min-width:\s*44px;[^}]*min-height:\s*44px;/);
});

const members = [
  { member_id: "m1", name: "One", assignment: { session_id: "s1" }, provider: "Codex", model: "GPT-6", created_at: "2026-10-20T00:00:00Z", issue_count: 3, landed_count: 2, active_seconds: 7200, tokens: 5000, history: [
    { session_id: "s0", role: "pm", name: "Recorded author", provider: "claude", model: "recorded-model", issue_number: 4000, title: "Earlier", result: "landed", started_at: "2026-10-20T00:00:00Z", ended_at: "2026-10-20T02:00:00Z" },
    { session_id: "s2", issue_number: 4600, title: "Later", result: null, started_at: "2026-10-22T00:00:00Z", ended_at: "2026-10-22T02:00:00Z" },
  ] },
  { member_id: "m2", name: "Two", provider: null, model: null, created_at: null, issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
];
const current = { window_id: "one", session_id: "s1", runtime_incarnation: 4, issue_number: 4777, is_pm: false };
async function fixture({ onOpenWork = () => {}, onNavigateProject = () => {}, onContinueSavedWork = () => {}, isContinuePending, schedule, switching, executionModel, environmentView, onSetEnvironmentPriority, tuningController, pmSettingsPanel, onReloadProfile = null, storage, unknownRoster = false } = {}) {
  const { document, window } = parseHTML("<main></main>");
  // linkedom does not track focus; keep that browser state local to this fixture.
  let activeElement = null;
  Object.defineProperty(document, "activeElement", { get: () => activeElement });
  const createElement = document.createElement.bind(document);
  document.createElement = (...args) => { const node = createElement(...args); node.focus = () => { activeElement = node; }; return node; };
  const frames = new Set(); const options = { scheduleFrame: fn => { frames.add(fn); return () => frames.delete(fn); } };
  const renamed = [], rosterController = createAgentRosterModel("project", { ...options, onRename: request => renamed.push(request) });
  const rosterModel = rosterController.model;
  rosterController.applyAgentRosterSnapshot({ project_key: "project", members: members.map(member => ({ ...member, agent_member_id: member.member_id })), revision: 3, revision_decimal: "3", capacity: 2, recommended_capacity: 6, past_contributors: [{ name: "Earlier author", kind: "implementation", issue_numbers: [4000], first_posted_at: "2026-10-20T00:00:00Z", last_posted_at: "2026-10-20T01:00:00Z", post_count: 4 }] });
  const scheduleModel = schedule ? createUiStateStore(schedule, options) : undefined;
  const switchModel = switching ? createUiStateStore(switching, options) : undefined;
  const executionEnvironmentsModel = environmentView ? createUiStateStore({ view: environmentView }, options) : undefined;
  const activityModel = createUiStateStore({ agents: [current], count: 1 }, options);
  const windowCatalogModel = createUiStateStore({ catalog: { runtimeStates: {}, version: 1, appState: { active_tab_id: "p", tabs: [{ id: "p", workspace: { windows: [{ id: "one", session_id: "s1", agent_member_id: "m1", dynamic_title: "Current issue", status: "running" }] } }] } } }, options);
  const supportedAgentsModel = createUiStateStore({ agents: [{ id: "codex", name: "Codex" }, { id: "claude", name: "Claude Code" }] }, options);
  const customAgentsModel = createUiStateStore({ catalog: { loaded: true, agents: [{ id: "custom-cli", display_name: "Custom CLI" }] } }, options);
  const opened = [], traitsSaved = [], avatarsSaved = [], moved = [], removed = [], added = [], reassigned = [], refreshed = [], switched = [], saved = [], continued = [];
  if (unknownRoster) rosterModel.update(state => ({ ...state, revision: null, members: [] }));
  const surface = createAgentsSurface({ document, storage, executionModel, executionEnvironmentsModel, onSetEnvironmentPriority, projectTitle: "Alpha", rosterModel, tuningController, pmSettingsPanel, onReloadProfile, activityModel, windowCatalogModel, supportedAgentsModel, customAgentsModel, scheduleModel, switchModel, onNavigateProject, onRenameMember: rosterController.editAgentMemberName, onRetryName: rosterController.retryAgentMemberName, isContinuePending, onContinueSavedWork: workId => { continued.push(workId); onContinueSavedWork(workId); }, onSwitch: action => { switched.push(action); switchModel.update(state => ({ ...state, pending: action })); }, onOpenSavedWork: intent => saved.push(intent), onReassign: action => reassigned.push(action), onRefreshSchedule: () => refreshed.push(true), onAddMember: (...args) => { added.push({ name: args[0], extra: args.length - 1 }); rosterModel.update(state => ({ ...state, error: null })); }, onMoveMember: (id, direction) => moved.push([id, direction]), onSetTraits: (id, traits) => traitsSaved.push([id, traits]), onSetAvatar: (id, avatar) => avatarsSaved.push([id, avatar]), onRemoveMember: id => removed.push(id), onOpenWork: assignment => { opened.push(assignment); onOpenWork(assignment); } });
  for (const node of surface.element.querySelectorAll("select, input")) node.focus = () => { activeElement = node; };
  document.querySelector("main").append(surface.element);
  const flush = () => { for (const fn of [...frames]) { frames.delete(fn); fn(); } };
  return { traitsSaved, avatarsSaved, moved, removed, surface, document, window, frames, flush, rosterModel, rosterController, renamed, supportedAgentsModel, customAgentsModel, activityModel, windowCatalogModel, scheduleModel, opened, added, reassigned, refreshed, switchModel, switched, saved, continued, executionEnvironmentsModel };
}

test("Agent environment priority removes the last override and shows a deletion fallback on its member row", async () => {
  const writes = [];
  const environmentView = {
    environments: [{ id: "codex", name: "Codex pool" }],
    agent_priorities: { m1: { environment_ids: ["codex"], reverted_to_project: false } },
  };
  const f = await fixture({ environmentView, onSetEnvironmentPriority: (...args) => writes.push(args) });
  f.surface.setView("ledger");
  const panel = f.surface.element.querySelector(".roster-detail [data-member-environments]");
  const downgrade = panel.querySelector('[aria-label="Allow downgrade for Codex pool"]');
  assert.equal(downgrade.checked, false);
  downgrade.checked = true;
  downgrade.click();
  panel.querySelector('[aria-label="Remove Codex pool"]').click();
  assert.deepEqual(writes, [["m1", ["codex"], ["codex"]], ["m1", [], []]]);
  f.executionEnvironmentsModel.update(() => ({
    view: { environments: [], agent_priorities: { m1: { environment_ids: [], reverted_to_project: true } } },
  }));
  f.flush();
  assert.match(panel.textContent, /Returned to the project's order/);
  assert.match(f.surface.element.querySelector('[data-member-id="m1"]').textContent, /Returned to the project's order/);
  assert.doesNotMatch(f.surface.element.querySelector('[data-member-id="m2"]').textContent, /Returned to the project's order/);
  f.surface.dispose();
});

test("Agents autosaves inline names while retaining native input, focus, invalid drafts and per-member selection drafts", async () => {
  const f = await fixture(), input = f.surface.element.querySelector('[aria-label="Display name"]');
  assert.ok(input, "selected registered member has an inline display name field");
  assert.equal(input.classList.contains("settings-input"), true);
  assert.match(styles, /\.roster-name-field\s*\{[^}]*flex-direction:\s*column[^}]*var\(--space-/s);
  assert.equal(input.value, "One");
  input.focus(); input.value = "  Maple  "; input.dispatchEvent(new f.window.Event("input"));
  assert.equal(f.renamed.length, 1); assert.equal(f.renamed[0].action.name, "Maple");
  f.flush(); assert.match(f.surface.element.querySelector(".roster-name-status").textContent, /Saving/);
  f.windowCatalogModel.update(state => ({ catalog: { ...state.catalog, version: 2 } }));
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => ({ ...member, tokens: 6000 })) }));
  f.supportedAgentsModel.update(state => ({ agents: [...state.agents] })); f.flush();
  assert.ok(f.surface.element.querySelector('[aria-label="Display name"]') === input && input.isConnected && f.document.activeElement === input);
  input.value = " "; input.dispatchEvent(new f.window.Event("input")); f.flush();
  assert.equal(input.getAttribute("aria-invalid"), "true"); assert.equal(input.value, " ");
  assert.match(f.surface.element.querySelector(".roster-name-status").textContent, /display name/i);
  f.surface.selectMember("m2"); f.surface.selectMember("m1");
  assert.ok(f.surface.element.querySelector('[aria-label="Display name"]') === input);
  assert.equal(input.value, " ", "switching selection retains each member's draft");
  const host = f.document.createElement("aside"); f.surface.setPreviewHost(host);
  assert.equal(host.querySelector('[aria-label="Display name"]').disabled, true);
  assert.equal(host.querySelector('input:not([disabled]), button:not([disabled])'), null);
  assert.equal(f.surface.element.querySelector('[data-action="save-name"], [data-action="edit-name"]'), null);
  f.surface.dispose();
});

test("Agents waits for IME completion and exposes correlated failure retry without losing the draft", async () => {
  const f = await fixture(), input = f.surface.element.querySelector('[aria-label="Display name"]');
  assert.ok(input, "inline name field is present");
  input.dispatchEvent(new f.window.Event("compositionstart")); input.value = "か";
  input.dispatchEvent(new f.window.Event("input")); assert.equal(f.renamed.length, 0);
  input.value = "楓"; input.dispatchEvent(new f.window.Event("compositionend"));
  input.dispatchEvent(new f.window.Event("input")); assert.equal(f.renamed.length, 1, "the final input event does not duplicate the write");
  f.rosterController.applyAgentRosterError({ project_key: "project", request_id: f.renamed[0].request_id, message: "Roster changed; retry" }); f.flush();
  assert.equal(input.value, "楓"); assert.equal(input.getAttribute("aria-invalid"), "true");
  const retry = f.surface.element.querySelector('[data-action="retry-name"]'); assert.equal(retry?.textContent, "Retry name");
  retry.click(); assert.equal(f.renamed.length, 2); assert.equal(f.renamed[1].action.name, "楓");
  f.rosterController.applyAgentRosterSnapshot({ project_key: "project", revision: 4,
    members: members.map(member => ({ ...member, agent_member_id: member.member_id, name: member.member_id === "m1" ? "楓" : member.name })) }, f.renamed[1].request_id); f.flush();
  assert.equal(f.surface.element.querySelector(".roster-name-status").textContent, "Saved");
  assert.equal(f.surface.element.querySelector(".roster-detail h3").textContent, "楓");
  assert.equal(input.getAttribute("aria-invalid"), "false"); f.surface.dispose();
});

test("selection changes never commit an interrupted IME draft through trailing native events", async () => {
  const f = await fixture(), input = f.surface.element.querySelector('[aria-label="Display name"]');
  input.dispatchEvent(new f.window.Event("compositionstart")); input.value = "み";
  input.dispatchEvent(new f.window.Event("input")); f.surface.selectMember("m2");
  input.dispatchEvent(new f.window.Event("compositionend")); input.dispatchEvent(new f.window.Event("input"));
  assert.equal(f.renamed.length, 0, "detaching an unfinished input does not submit a name");
  f.surface.selectMember("m1"); assert.equal(input.value, "み");
  input.value = "実"; input.dispatchEvent(new f.window.Event("input"));
  assert.equal(f.renamed.length, 1, "a later explicit completed edit can resume autosave"); f.surface.dispose();
});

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
  assert.match(app, /onRenameMember:\s*editAgentMemberName/);
});

test("Agents replaces the old terminal surface with the approved roster contract", () => {
  assert.match(source, /rosterModel/);
  assert.doesNotMatch(source, /agents-grid|agent-tile|All agents|Columns|openTab|localStorage|mountTerminal/);
});

test("Agents identifies the exact PM before the implementation pool without adding a member", async () => {
  const f = await fixture();
  f.surface.setView("ledger");
  const pm = { id: "pm", session_id: "pm-session", agent_name: "Yuu", is_pm: true, status: "running" };
  const withPm = name => {
    const catalog = f.windowCatalogModel.read().catalog, project = catalog.appState.tabs[0];
    f.windowCatalogModel.update(() => ({ catalog: { ...catalog, version: catalog.version + 1,
      appState: { ...catalog.appState, tabs: [{ ...project, workspace: {
        windows: [...project.workspace.windows.filter(window => window.id !== pm.id), { ...pm, agent_name: name }],
      } }] } } }));
  };
  withPm("Yuu");
  f.activityModel.update(() => ({ count: 2, agents: [current,
    { window_id: pm.id, session_id: pm.session_id, runtime_incarnation: 2, is_pm: true }] }));
  f.flush();
  const identity = f.surface.element.querySelector(".roster-pm-identity");
  assert.ok(identity && !identity.hidden);
  assert.equal(identity.getAttribute("role"), "group");
  assert.equal(identity.querySelector(".roster-pm-name").textContent, "Yuu");
  const target = f.activityModel.read().agents[1];
  assert.equal(f.surface.selectPm({ ...target, session_id: "old" }), false);
  assert.equal(f.surface.selectPm(target), true);
  identity.querySelector('[data-action="pm-terminal"]').click();
  assert.deepEqual(f.opened, [], "the dedicated PM terminal action must not route to Monitor");
  identity.querySelector("button.roster-pm-name").click();
  assert.deepEqual(f.opened, [target]);
  const reason = "Claude Code requires confirmation to continue a session from another account";
  const waiting = waitingDetails => {
    f.windowCatalogModel.update(({ catalog }) => ({ catalog: { ...catalog, waitingDetails, version: catalog.version + 1 } }));
    f.flush();
  };
  waiting({ pm: reason, one: reason });
  assert.equal(identity.querySelector(".roster-pm-wait").textContent, `Waiting for input · ${reason}`);
  assert.equal(f.surface.element.querySelector('[data-member-id="m1"] .roster-purpose').textContent, `Waiting for input · ${reason}`);
  waiting({});
  assert.ok(identity.querySelector(".roster-pm-wait").hidden);
  assert.equal(identity.querySelector(".window-role-badge").textContent, "PM");
  const children = [...f.surface.element.children];
  assert.ok(children.indexOf(identity) < children.indexOf(f.surface.element.querySelector(".roster-team")));
  assert.deepEqual([...identity.querySelectorAll("button")].map(button => button.textContent), ["Yuu", "Open PM terminal"]);
  assert.equal(f.surface.element.querySelector(".roster-count").textContent, "2");
  assert.equal(f.surface.element.querySelectorAll(".roster-list .roster-row").length, 2);
  assert.equal(f.surface.element.querySelector('.roster-row[aria-selected="true"]').dataset.memberId, "m1");
  withPm("Yuu updated"); f.flush();
  assert.equal(identity.querySelector(".roster-pm-name").textContent, "Yuu updated");
  const staleName = identity.querySelector("button.roster-pm-name");
  pm.status = "error";
  withPm("Yuu updated");
  f.activityModel.update(() => ({ count: 1, agents: [current] }));
  staleName.click(); // The activity changed before the next render.
  f.flush();
  assert.deepEqual(f.opened, [target], "a retired PM cannot reopen its old live terminal");
  assert.equal(identity.hidden, false, "an errored PM keeps its terminal action");
  pm.status = "running";
  withPm("Yuu updated");
  f.activityModel.update(state => ({ ...state, snapshot: { project_key: "this-project" } }));
  f.windowCatalogModel.update(state => ({ catalog: { ...state.catalog, version: state.catalog.version + 1,
    appState: { ...state.catalog.appState, tabs: state.catalog.appState.tabs.map(tab => ({ ...tab, project_key: "another-project" })) } } }));
  f.flush();
  assert.equal(identity.querySelectorAll("button").length, 0, "release PM actions when the project changes");
  assert.equal(identity.hidden, true, "another project's catalog cannot supply the current PM's name");
  f.activityModel.update(() => ({ count: 1, agents: [current] })); f.flush();
  assert.equal(identity.hidden, true, "a stale PM catalog window cannot supply a live identity");
});

test("Agents updates the registration meter in place and releases it on disposal", async () => {
  const f = await fixture();
  const root = f.surface.element;
  const meter = root.querySelector('[role="meter"]');
  assert.equal(meter.getAttribute("aria-valuenow"), "2");
  assert.equal(meter.getAttribute("aria-valuemax"), "7.5");
  f.rosterModel.update(state => ({ ...state, recommended_capacity: null, capacity: 4 }));
  f.flush();
  assert.ok(root.querySelector('[role="meter"]') === meter);
  assert.equal(meter.getAttribute("aria-valuemax"), "5");
  assert.equal(meter.querySelector(".roster-capacity-fill").style.width, "40%");
  assert.equal(meter.querySelector(".roster-capacity-limit").hidden, true);
  f.surface.dispose();
  f.rosterModel.update(state => ({ ...state, capacity: 1 }));
  f.activityModel.update(() => ({ agents: [], count: 0 }));
  f.windowCatalogModel.update(() => ({ catalog: null }));
  assert.equal(f.frames.size, 0, "disposed roster, activity and catalog subscriptions schedule no renders");
  assert.equal(root.querySelectorAll('[role="meter"], .roster-count, .roster-capacity-note').length, 0);
});

test("Agents keeps Team and Past tabs, capacity, member details, four real aggregates and reverse history", async () => {
  const f = await fixture();
  assert.equal(f.surface.element.querySelector('.roster-member-id')?.textContent, 'Member ID: m1');
  assert.equal(f.surface.element.querySelector('.roster-current-role')?.textContent, 'Role: —');
  assert.deepEqual([...f.surface.element.querySelectorAll('[role="tab"]')].map(tab => tab.textContent), ["Team", "Past"]);
  assert.equal(f.surface.element.querySelector(".roster-count").textContent, "2");
  assert.match(f.surface.element.querySelector(".roster-capacity").textContent, /Recommended.*6/);
  assert.equal(f.surface.element.querySelectorAll(".roster-row").length, 2);
  assert.equal(f.surface.element.querySelectorAll(".roster-detail .roster-stat").length, 4);
  // Issue #7647 AC-3: a member has no tool of its own in the ledger.
  assert.match(f.surface.element.querySelector(".roster-detail-heading").textContent, /Member since 2026-10-20/);
  assert.doesNotMatch(f.surface.element.querySelector(".roster-detail-heading").textContent, /Registered tool|Codex/);
  for (const key of ["agent_id", "model", "reasoning"])
    assert.equal(f.surface.element.querySelector(`[data-member-tuning-field="${key}"]`)?.closest("[data-member-tuning-launch]")?.hidden, true, `${key} is not offered for an implementation member`);
  assert.doesNotMatch(f.surface.element.textContent, /registered tool|Choose a name and tool/i);
  assert.doesNotMatch(f.surface.element.querySelector(".roster-detail-heading").textContent, /GPT-6/);
  assert.equal(f.surface.element.querySelector(".roster-saved-settings"), null, "no saved tool, model or reasoning is shown for a member");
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
  assert.equal(f.surface.element.querySelector(".roster-detail h3").textContent, "Renamed current");
  assert.doesNotMatch(f.surface.element.querySelector(".roster-detail").textContent, /saved-model/);
  assert.equal(f.surface.element.querySelector(".roster-current-config").textContent, "Recorded name: Launch author · Tool: codex · Recorded model: launch-model");
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-history-config")].map(node => node.textContent), [
    "Recorded name: — · Tool: — · Recorded model: —", "Recorded name: Recorded author · Tool: claude · Recorded model: recorded-model",
  ]);
  const preview = f.document.createElement("aside"); f.surface.setPreviewHost(preview);
  assert.equal(started(preview), started(f.surface.element));
  assert.equal(preview.querySelector(".roster-current-config").textContent, f.surface.element.querySelector(".roster-current-config").textContent);
  assert.deepEqual([...preview.querySelectorAll(".roster-history-config")].map(node => node.textContent), [...f.surface.element.querySelectorAll(".roster-history-config")].map(node => node.textContent));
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
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy 1 \/ Team 2/,
    "an observed child stays busy while its window catalog is hydrating");
  assert.doesNotMatch(f.surface.element.querySelector('.roster-row[data-member-id="m1"]').textContent,
    /Waiting for the next issue|Activity unavailable/);
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-purpose').textContent, "Issue #4777");
  f.windowCatalogModel.update(() => ({ catalog: { ...catalog, version: 3,
    appState: { ...catalog.appState, tabs: [
      { ...project, workspace: { windows: [] } }, { ...project, id: "sibling" },
    ] } } }));
  f.flush();
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy 1 \/ Team 2/);
  const task = f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-purpose');
  assert.equal(task.textContent, "Current issue", "window metadata enriches the same observed assignment across tabs");
  task.click();
  assert.deepEqual(f.opened, [current]);
  f.activityModel.update(state => ({ ...state, snapshot: { project_key: "this-project" } }));
  f.windowCatalogModel.update(() => ({ catalog: { ...catalog, version: 4,
    appState: { ...catalog.appState, tabs: [{ ...project, project_key: "another-project" }] } } }));
  f.flush();
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy 1 \/ Team 2/);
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
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy 2 \/ Team 2/);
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
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy 2 \/ Team 2/,
    "Busy counts the implementation member and the review window that both hold slots");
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
  const preview = f.document.createElement("aside"); f.surface.setPreviewHost(preview);
  assert.equal(preview.querySelector(".roster-review button").disabled, true);
  f.activityModel.update(state => ({ ...state, count: 1, agents: state.agents.filter(agent => !agent.review_dispatch) }));
  currentOpen.click();
  assert.deepEqual(f.opened, [target, target], "a detached button cannot open a retired review");
  assert.equal(f.surface.selectReview(currentTarget), false);
  f.flush();
  assert.equal(reviews.hidden, true, "the list hides once no review window runs");
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy 1 \/ Team 2/);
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

test("Agents planned controls use Operator styles and stay inert in split previews", async () => {
  const f = await fixture({ schedule: planned() }), host = f.document.createElement("aside");
  f.document.querySelector("main").append(host); f.surface.setPreviewHost(host);
  assert.ok(host.querySelector("select"));
  assert.equal(host.querySelector("select:not([disabled])"), null);
  assert.match(styles, /\.roster-plan-controls\s*\{[^}]*flex-wrap:\s*wrap/s);
  assert.match(styles, /\.agents-surface select\s*\{[^}]*var\(--color-/s);
  assert.doesNotMatch(styles, /#[0-9a-f]{3,8}\b|rgba?\(/i);
  assert.doesNotMatch(source, /position:\s*fixed/);
  // Issue #7646: the only modal is the delete confirmation on the shared primitive.
  assert.equal(source.match(/modal-backdrop/g).length, 1);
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

test("Agents add and rest actions target a member and Past shows measured contributor data", async () => {
  const f = await fixture();
  const name = f.surface.element.querySelector('[aria-label="Name for new member"]');
  name.value = "Maple"; name.dispatchEvent(new f.window.Event("input"));
  f.surface.element.querySelector('[data-action="add"]').click();
  assert.deepEqual(f.added, [{ name: "Maple", extra: 0 }]);
  f.surface.element.querySelector('[data-tab="past"]').click();
  assert.equal(f.surface.element.querySelector(".roster-team").hidden, true);
  assert.match(f.surface.element.querySelector(".roster-past").textContent, /Earlier author.*Implementation.*#4000.*2026-10-20.*4/s);
  assert.equal(f.surface.element.querySelectorAll(".roster-past .roster-stat").length, 4);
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

test("Agents batches shared updates, keeps stable member selection, and releases read-only previews", async () => {
  const f = await fixture(); const host = f.document.createElement("aside"); f.document.querySelector("main").append(host);
  f.surface.selectMember("m2"); f.surface.setPreviewHost(host);
  for (let i = 0; i < 8; i++) f.rosterModel.update(state => ({ ...state, members: state.members.map(m => m.member_id === "m2" ? { ...m, name: `Member ${i}` } : m) }));
  assert.equal(f.frames.size, 1); assert.match(f.surface.element.querySelector(".roster-detail").textContent, /Two/);
  f.flush(); assert.match(f.surface.element.querySelector(".roster-detail").textContent, /Member 7/);
  assert.match(host.textContent, /Member 7/);
  assert.equal(host.querySelector("button:not([disabled])"), null);
  f.rosterModel.update(state => ({ ...state, error: "Read unavailable", past_complete: false })); f.flush();
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-past-kpis .roster-stat b")].map(node => node.textContent), ["—", "—", "—", "—"]);
  assert.match(f.surface.element.textContent, /Read unavailable/);
  f.activityModel.update(() => ({ agents: [], count: null })); f.surface.selectMember("m1"); f.flush();
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy — \/ Team 2/);
  assert.match(f.surface.element.querySelector('.roster-row[data-member-id="m1"]').textContent, /Activity unavailable/);
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m1"] .roster-current, .roster-detail .roster-open'), null);
  assert.match(f.surface.element.querySelector(".roster-detail").textContent, /Activity unavailable/);
  assert.match(f.surface.element.querySelector('.roster-row[data-member-id="m2"]').textContent, /Waiting for the next issue/);
  const notice = () => f.surface.element.querySelector(".roster-detail p.roster-description");
  const original = notice();
  assert.equal(original.textContent, "Activity unavailable");
  f.surface.sync();
  const retained = notice() === original;
  f.surface.dispose(); assert.equal(host.childNodes.length, 0); assert.equal(f.frames.size, 0);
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
  assert.equal(f.surface.element.querySelector(".roster-count").textContent, "3");
  assert.equal(f.surface.element.querySelector(".roster-capacity-value").textContent, "1");
  assert.match(f.surface.element.querySelector('.roster-row[data-member-id="m1"]').textContent, /Working/);
  const rested = f.surface.element.querySelector('.roster-row[data-member-id="rested-idle"]');
  assert.ok(rested, "a legacy member remains registered without a live assignment");
  assert.equal(rested.querySelector(".roster-state").textContent, "Waiting");
  assert.match(rested.querySelector(".roster-purpose").textContent, /Waiting for the next issue/);
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Registered 3/);
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-row")].map(row => row.dataset.memberId), ["m1", "m2", "rested-idle"]);
  assert.equal(f.surface.element.querySelector('[data-action="rest"], [data-action="activate"]'), null);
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
  assert.equal(f.surface.element.querySelector(".roster-count").textContent, "3");
  assert.match(f.surface.element.querySelector(".roster-capacity-note").textContent, /Busy —/);
  assert.deepEqual(f.added, []);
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
  assert.equal(restored.surface.element.querySelector('.roster-detail h3').textContent, "Two");
  assert.deepEqual(restored.added, []);
  const preview = restored.document.createElement("aside"); restored.surface.setPreviewHost(preview);
  preview.querySelector('[data-member-id="m1"]').click();
  assert.deepEqual(writes, beforeHydration, "read-only preview cannot change selection");
  restored.rosterModel.update(state => ({ ...state, revision: 4, members: [state.members[0]] })); restored.flush();
  assert.equal(restored.surface.element.querySelector('[data-member-id="m1"]').getAttribute("aria-selected"), "true");
  assert.equal(writes.at(-1), "m1", "known removal saves the existing fallback");
  restored.rosterModel.update(state => ({ ...state, revision: 5, members: [] })); restored.flush();
  assert.equal(writes.at(-1), null, "a known empty roster clears the stale preference");
  restored.surface.dispose();
});

test("registration collisions identify the existing member without writing", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, members: [
    ...state.members,
    { member_id: "rest-first", name: "Earlier", agent_id: "claude", enabled: false, history: [] },
    { member_id: "rest-target", name: "Maple", agent_id: "codex", enabled: false, history: [] },
  ] })); f.flush();
  const input = f.surface.element.querySelector('[aria-label="Name for new member"]');
  input.value = " MAPLE "; input.dispatchEvent(new f.window.Event("input"));
  const error = f.surface.element.querySelector("#roster-registration-error");
  assert.match(error.textContent, /Maple is already registered/i);
  assert.doesNotMatch(error.textContent, /codex/i);
  assert.equal(f.surface.element.querySelector('[data-action="add"]').disabled, true);
  error.querySelector("button").click();
  const row = f.surface.element.querySelector('[data-member-id="rest-target"]');
  assert.equal(row.getAttribute("aria-selected"), "true");
  assert.equal(f.document.activeElement, row);
  assert.deepEqual(f.added, []);
  f.surface.dispose();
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

test("one member row shows both project assignments without granting foreign terminal access", async () => {
  const navigated = [], f = await fixture({ onNavigateProject: (key, work) => navigated.push([key, work]) });
  f.surface.setView("ledger");
  const summaries = [
    { project_key: "project", project_name: "Alpha", session_id: "s1", issue_number: 4777, state: "Recorded Running" },
    { project_key: "project-b", project_name: "Beta", session_id: "foreign", issue_number: null, state: "Recorded Waiting" },
  ];
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member =>
    member.member_id === "m1" ? { ...member, active_assignments: summaries } : member) })); f.flush();
  const row = f.surface.element.querySelector('.roster-row[data-member-id="m1"]');
  const local = row.querySelector('[data-assignment-project="project"]');
  const foreign = row.querySelector('[data-assignment-project="project-b"]');
  assert.equal(local?.textContent, "Alpha · #4777 · Recorded Running");
  assert.equal(foreign?.textContent, "Beta · No issue · Recorded Waiting");
  assert.equal(f.surface.element.querySelectorAll('.roster-row[data-member-id="m1"]').length, 1);
  assert.equal(row.querySelectorAll(".roster-purpose").length, 1, "the local current-work control stays distinct");
  foreign.click();
  assert.deepEqual(navigated, [["project-b", { issue: null, session: "foreign" }]], "the link names the exact Session");
  assert.deepEqual(f.opened, [], "foreign summary only navigates to its own project");
  local.click();
  assert.deepEqual(f.opened, [current], "local input still requires the exact current census");
  const preview = f.document.createElement("aside"); f.surface.setPreviewHost(preview);
  assert.equal(preview.querySelector('[data-assignment-project="project-b"]').disabled, true);
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member =>
    member.member_id === "m1" ? { ...member, active_assignments: summaries.slice(1) } : member) })); f.flush();
  assert.equal(row.querySelectorAll("[data-assignment-project]").length, 1);
  const remaining = row.querySelector('[data-assignment-project="project-b"]');
  assert.equal(remaining.textContent, "Beta · No issue · Recorded Waiting");
  f.surface.dispose();
  assert.deepEqual({ retained: remaining === foreign, left: row.querySelectorAll("[data-assignment-project]").length },
    { retained: true, left: 0 });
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


test("Agents registers an explicit name alone, with no tool, model or reasoning, and preserves rejected drafts", async () => {
  const f = await fixture();
  for (const label of ["Tool for new member", "Model for new member", "Reasoning for new member"])
    assert.equal(f.surface.element.querySelector(`[aria-label="${label}"]`), null, `${label} is not asked`);
  const name = f.surface.element.querySelector('[aria-label="Name for new member"]');
  assert.ok(name, "registration exposes an accessible display name field");
  assert.equal(name.classList.contains("settings-input"), true, "registration reuses the tokenized shared input primitive");
  // Issue #7646 AC-5 (item 44): PM eligibility is not an attribute of a member.
  assert.equal(f.surface.element.querySelector('[aria-label="PM eligible for new member"]'), null, "registration asks no eligibility");
  const register = f.surface.element.querySelector('[data-action="add"]');
  const input = value => { name.value = value; name.dispatchEvent(new f.window.Event("input")); };
  assert.equal(register.disabled, true, "empty names cannot register");
  input("  oNe  ");
  assert.equal(register.disabled, true, "normalized duplicates are rejected");
  assert.equal(name.getAttribute("aria-invalid"), "true");
  input("  Maple  ");
  assert.equal(register.title, "Register this name.");
  register.click();
  assert.deepEqual(f.added, [{ name: "Maple", extra: 0 }]);
  f.rosterModel.update(state => ({ ...state, error: "Agent roster changed; reload before retrying" })); f.flush();
  assert.equal(name.value, "  Maple  ", "backend rejection retains the draft");
  name.focus(); f.rosterModel.update(state => ({ ...state, revision: state.revision + 1, error: null })); f.flush();
  assert.ok(f.surface.element.querySelector('[aria-label="Name for new member"]') === name && f.document.activeElement === name);
  const preview = f.document.createElement("aside"); f.surface.setPreviewHost(preview);
  assert.equal(preview.querySelector('[aria-label="Name for new member"]').disabled, true);
  assert.equal(register.disabled, false, "a rejected request can be retried");
  f.rosterModel.update(state => ({ ...state, revision: state.revision + 1,
    members: [...state.members, { member_id: "other-writer", name: "Maple", enabled: true }] })); f.flush();
  assert.equal(name.value, "  Maple  ", "a later read must not mistake another writer's member for the rejected registration");
  f.rosterModel.update(state => ({ ...state, error: "Agent roster changed; reload before retrying" })); f.flush();
  input("Cedar"); register.click();
  assert.deepEqual(f.added.at(-1), { name: "Cedar", extra: 0 });
  f.rosterModel.update(state => ({ ...state, error: "Refused" })); f.flush();
  register.click();
  f.activityModel.update(state => ({ ...state, count: 2 })); f.flush();
  f.rosterModel.update(state => ({ ...state, revision: state.revision + 1, error: null,
    members: [...state.members, { member_id: "retry", name: "Cedar", enabled: true }] })); f.flush();
  assert.equal(name.value, "", "retry success clears the submitted draft after unrelated activity redraw");
});

test("configured PM remains a selectable named member with lossless roster revision and role controls", async () => {
  const f = await fixture();
  f.rosterController.applyAgentRosterSnapshot({ project_key: 'project', revision_decimal: '18446744073709551614', members: [{ ...members[0], agent_member_id: 'm1', is_pm: true, pm_project_key: 'project', pm_eligible: true, assignment: { role: 'pm' } }], capacity: 0 });
  f.flush();
  assert.equal(f.surface.element.querySelectorAll('.roster-row').length, 1);
  assert.equal(f.surface.selectMember('m1'), true);
  assert.equal(f.surface.element.querySelector('[aria-label="Display name"]').disabled, false);
  assert.equal(f.surface.element.querySelector('[data-action="pm-eligible"]'), null, "the ledger shows no PM eligibility");
  assert.doesNotMatch(f.surface.element.querySelector('.roster-detail').textContent, /PM eligible/);
  assert.match(f.surface.element.querySelector('.roster-row').textContent, /Project Manager/);
});

test("#8553: the dedicated PM is fixed first and only workers have a preset kind", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2"
    ? { ...member, traits: { dedicated_pm: true, proficiency: "level_3" } } : { ...member, pm_project_key: "project", assignment: { role: "pm" } }) }));
  f.flush();
  const root = f.surface.element;
  assert.equal(root.querySelector(".roster-row").dataset.memberId, "m2");
  assert.equal(root.querySelector(".roster-workers .roster-row").dataset.memberId, "m1");
  assert.equal(root.querySelector('[data-action="select-pm"]'), null);
  assert.equal(root.querySelector('.roster-row .roster-order').hidden, true);
  const field = key => root.querySelector('[data-trait="' + key + '"]');
  const choose = (key, value) => {
    [...field(key).options].find(o => o.value === value).selected = true;
    field(key).dispatchEvent(new f.window.Event("change"));
  };
  choose("preset_kind", "bug_fix");
  assert.equal(field("reasoning_level").value, "high");
  choose("proficiency", "level_2");
  root.querySelector('[data-action="save-traits"]').click();
  assert.deepEqual(f.traitsSaved.at(-1), ["m1", { preset_kind: "bug_fix", proficiency: "level_2", reasoning_level: "high" }]);
  f.surface.selectMember("m2"); f.flush();
  assert.ok(field("preset_kind").closest("label").hidden);
  assert.equal(field("proficiency").value, "level_3");
  assert.equal(root.querySelector('[data-member-tuning-field="reasoning"]'), null);
  choose("reasoning_level", "low");
  root.querySelector('[data-action="save-traits"]').click();
  assert.deepEqual(f.traitsSaved.at(-1), ["m2", { dedicated_pm: true, proficiency: "level_3", reasoning_level: "low" }]);
  f.surface.dispose();
});

test("#9052: Traits name the model each tool starts for the chosen proficiency", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, tuning_choices: [
    { id: "claude", name: "Claude Code", models: [{ value: "opus", label: "Opus" }, { value: "fable", label: "Fable" }], level_models: { level_1: "sonnet", level_2: "opus", level_3: "fable" } },
    { id: "codex", name: "Codex", models: [], level_models: { level_1: "gpt-7-terra", level_2: "gpt-8-sol", level_3: null } },
    { id: "grok", name: "Grok Build", models: [] },
  ] }));
  f.flush();
  const root = f.surface.element, note = root.querySelector("[data-level-models]"), field = root.querySelector('[data-trait="proficiency"]');
  const choose = value => { [...field.options].find(o => o.value === value).selected = true; field.dispatchEvent(new f.window.Event("change")); };
  assert.equal(note.previousElementSibling, field.closest("label"), "the models stand right below the level");
  assert.equal(note.hidden, true);
  choose("level_2");
  assert.equal(note.textContent, "Model for Level 2. Claude Code: Opus. Codex: gpt-8-sol. Other tools use the model set in the tool. A higher level uses up the plan's limits faster; choose a lower level for this agent to save them.");
  choose("level_3");
  assert.match(note.textContent, /Claude Code: Fable\. Codex: no model listed now\./);
  choose("");
  assert.equal(note.hidden, true);
  f.surface.dispose();
});

test("project app shares one tuning controller and routes role receipts without reconnect replay", () => {
  const app = readFileSync(new URL('../app.js', import.meta.url), 'utf8');
  assert.equal((app.match(/= createMemberTuningModel\(routeProjectKey/g) || []).length, 1);
  assert.match(app, /case "pm_status":\s*tuningController\.applyPmTuningStatus\(event\)/);
  assert.match(app, /case "pm_launch_profile_result":\s*tuningController\.applyPmTuningResult\(event\)/);
  assert.match(app, /tuningController\.applyRosterTuningSnapshot\(event\.roster, event\.request_id, \{ accepted \}\)/);
  assert.match(app, /tuningController\.applyRosterTuningError\(event\)/);
  assert.match(app, /tuningController\.disconnectTuning\(\)/);
  assert.match(app, /if \(!beginAgentRosterRequest\(request\)\) return;/);
  assert.match(app, /message\.kind === "set_pm_launch_profile"/);
  assert.match(app, /project_key: routeProjectKey, request_id: createLaunchOperationId\("roster"\)/);
});

test("a deconfigured retained PM keeps its assignment and role", async () => {
  const f = await fixture();
  const assignment = { role: 'pm', session_id: 'old-pm' };
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === 'm1' ? { ...member, pm_project_key: null, assignment } : { ...member, pm_project_key: 'project', pm_eligible: true }) })); f.flush();
  assert.equal(f.surface.element.querySelector("[data-pm-badge]").hidden, true);
  assert.deepEqual(f.rosterModel.read().members[0].assignment, assignment);
  assert.match(f.surface.element.querySelector('.roster-row[data-member-id="m1"]').textContent, /retained|Finishing/);
});


test("shared PM availability disables Agents edits and Retry until a fresh canonical reload", async () => {
  const sent = [], c = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  c.setPmMember("m1");
  const snapshot = { project_key: "project", role: "pm", member_id: "m1", agent_id: "codex", revision: "known", model: "saved" };
  c.applyTuningSnapshot(snapshot);
  const f = await fixture({ tuningController: c });
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1" ? { ...member, pm_project_key: "project", traits: { dedicated_pm: true } } : member) })); f.flush();
  c.editTuning("pm", "m1", { model: "draft" });
  c.applyTuningError({ project_key: "project", role: "pm", member_id: "m1", request_id: sent[0].request_id, message: "Refused" });
  const panel = createPmSettingsPanel({ document: f.document, projectKey: "project" });
  const receiveStatus = status => { c.applyPmTuningStatus(status); panel.applyStatus(status); };
  receiveStatus({ project_key: "project", available: false }); f.surface.sync();
  const input = f.surface.element.querySelector('[data-member-tuning-field="model"]');
  assert.equal(input.value, "draft"); assert.equal(input.disabled, true);
  assert.equal(f.surface.element.querySelector('[data-action="retry-tuning"]').disabled, true);
  c.editTuning("pm", "m1", { model: "unsafe" }); c.retryTuning("pm", "m1");
  assert.equal(sent.length, 1); assert.equal(c.model.read().targets["pm:m1"].draft.model, "draft");
  receiveStatus({ project_key: "project", available: true, configured_member_id: "m1", profile_revision: "fresh", configured_agent_id: "codex", configured_model: "saved" }); f.surface.sync();
  assert.equal(input.disabled, false); assert.equal(input.value, "draft");
});


test("ordinary roster rejection receipts show current role/registration diagnostics without replaying stale errors", async () => {
  const f = await fixture({ schedule: planned(), switching: switchingState() });
  const begin = (kind, request_id, rest = {}) => f.rosterController.beginAgentRosterRequest({ kind: "agent_roster", project_key: "project", request_id, action: { kind, ...rest }, expected_revision: f.rosterModel.read().revision });
  const rosterSnapshot = (revision, error = null) => ({ project_key: "project", revision, members: f.rosterModel.read().members.map(member => ({ ...member, agent_member_id: member.member_id })), error });
  const name = f.surface.element.querySelector('[aria-label="Name for new member"]'); name.value = "New member"; name.dispatchEvent(new f.window.Event("input"));
  assert.equal(begin("activate", "activate-current", { member_id: "m2" }), false);
  assert.equal(begin("rest", "rest-current", { member_id: "m2" }), false);
  assert.equal(begin("add", "add-current", { name: "New member", agent_id: "codex" }), true);
  f.rosterController.applyAgentRosterError({ project_key: "project", request_id: "add-current", message: "Roster changed. Reload before retrying registration." }); f.flush();
  assert.match(f.surface.element.querySelector('.roster-error').textContent, /Reload before retrying registration/);
  assert.equal(name.value, "New member");
  begin("select_pm", "select-current", { member_id: "m2" });
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(4, "Member is selected in an implementation pool; remove it before selecting PM."), "select-current"); f.flush();
  assert.match(f.surface.element.querySelector('.roster-error').textContent, /implementation pool/);
  assert.equal(f.rosterModel.read().members[1].pm_project_key, undefined);
  begin("read", "recovery-read");
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(4), "recovery-read"); f.flush();
  assert.equal(f.rosterModel.read().error, null, "fresh matching Reload clears the refusal");
  f.scheduleModel.update(state => ({ ...state, snapshot: { ...state.snapshot, roster_revision: 4 } })); f.flush();
  assert.equal(f.surface.element.querySelector('[data-action="switch-next"]').disabled, false, "fresh Reload recovers the existing roster.error-dependent switch path");
  assert.equal(name.value, "New member");
  f.surface.selectMember("m2");
  begin("select_pm", "delayed-current", { member_id: "m2" });
  f.flush();
  assert.equal(f.surface.element.querySelector('[data-action="select-pm"]'), null);
  begin("read", "parallel-read");
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(6), "parallel-read");
  f.flush();
  assert.equal(f.rosterModel.read().pending_roster.request_id, "delayed-current", "Read never consumes the mutation");
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(5, "Selection refused: member is busy."), "delayed-current"); f.flush();
  assert.equal(f.rosterModel.read().revision, 6, "old response does not hydrate old canonical");
  assert.equal(f.rosterModel.read().pending_roster, null);
  assert.equal(f.rosterModel.read().members[1].pm_project_key, undefined, "correlated refusal keeps the canonical PM");
  assert.match(f.rosterModel.read().error, /Selection refused/);
  begin("read", "superseded-read"); begin("read", "current-read");
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(6), "superseded-read");
  assert.match(f.rosterModel.read().error, /Selection refused/, "superseded Read cannot clear the banner");
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(6), "current-read");
  assert.equal(f.rosterModel.read().error, null);
  begin("move", "move-current", { member_id: "m2", direction: "up" });
  f.rosterController.applyAgentRosterUsage([], "/project");
  assert.equal(f.rosterModel.read().error, null, "usage refresh cannot revive the prior operation rejection");
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(7), "move-current"); f.flush();
  assert.equal(f.rosterModel.read().error, null);
  f.rosterController.applyAgentRosterError({ project_key: "project", request_id: "select-current", message: "Old role rejection" });
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(4, "Old snapshot rejection"), "add-current");
  f.rosterController.applyAgentRosterError({ project_key: "project", request_id: "unrelated-name", message: "Old name rejection" });
  f.rosterController.applyAgentRosterError({ project_key: "project", request_id: "unrelated-tuning", message: "Old tuning rejection" }); f.flush();
  assert.equal(f.rosterModel.read().error, null); assert.equal(f.surface.element.querySelector('.roster-error').hidden, true);
  begin("read", "read-before-next-failure");
  begin("select_pm", "next-current", { member_id: "m2" });
  f.rosterController.applyAgentRosterError({ project_key: "project", request_id: "next-current", message: "New current refusal" });
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(7), "read-before-next-failure");
  assert.equal(f.rosterModel.read().error, "New current refusal", "older Read cannot clear a newer operation refusal");
  begin("read", "current-recovery");
  f.rosterController.applyAgentRosterSnapshot({ ...rosterSnapshot(8), project_key: "foreign" }, "current-recovery");
  f.rosterController.applyAgentRosterSnapshot(rosterSnapshot(6), "current-recovery");
  assert.equal(f.rosterModel.read().error, "New current refusal", "foreign/old Reads cannot recover the current banner");
});

test("Agents owns a stable project operations host and readonly preview", async () => {
  let mount, unmount;
  const panel = { mount: host => { mount = host; host.innerHTML = '<button>Pause</button>'; }, unmount: host => { unmount = host; } };
  const f = await fixture({ pmSettingsPanel: panel });
  const host = f.surface.element.querySelector('[data-role="pm-project-operations"]');
  assert.equal(host, mount); const input = f.surface.element.querySelector('[aria-label="Display name"]');
  const preview = f.document.createElement("aside"); f.surface.setPreviewHost(preview);
  assert.equal(preview.querySelector('[data-role="pm-project-operations"] button').disabled, true);
  f.surface.selectMember("m2"); f.surface.selectMember("m1");
  assert.equal(f.surface.element.querySelector('[data-role="pm-project-operations"]'), host);
  assert.equal(f.surface.element.querySelector('[aria-label="Display name"]'), input);
  f.surface.dispose(); assert.equal(unmount, host);
});

test("PM navigation retains its member through initial roster hydration and respects explicit selection", async () => {
  const writes = [], storage = { get: () => "m1", set: (_, value) => writes.push(value), delete() {} };
  const f = await fixture({ storage }), loaded = f.rosterModel.read();
  f.rosterModel.update(state => ({ ...state, revision: null, members: [] })); f.flush();
  f.surface.element.querySelector('[data-tab="past"]').click();
  f.surface.openPmSettings("m2");
  assert.equal(writes.at(-1), "m2", "explicit PM navigation replaces the saved selection");
  f.windowCatalogModel.update(state => ({ catalog: { ...state.catalog, version: 2 } })); f.flush();
  f.rosterModel.update(() => loaded); f.flush();
  assert.equal(f.surface.element.querySelector(".roster-team").hidden, false);
  assert.equal(f.surface.element.querySelector('[aria-label="Display name"]').value, "Two");
  f.rosterModel.update(state => ({ ...state, revision: null, members: [state.members[0]] })); f.flush();
  f.surface.openPmSettings("m2");
  assert.equal(f.surface.selectMember("m1"), true);
  f.rosterModel.update(() => loaded); f.flush();
  assert.equal(f.surface.element.querySelector('[aria-label="Display name"]').value, "One");
  f.surface.openPmSettings("missing");
  assert.equal(f.surface.element.querySelector('[aria-label="Display name"]').value, "One");
  f.surface.dispose();
});

test("PM entries reveal Team from Past with known and unknown members", async () => {
  const f = await fixture(), sent = [];
  const panel = createPmSettingsPanel({ document: f.document, projectKey: "project", send: message => sent.push(message), onOpenAgents: id => f.surface.openPmSettings(id) });
  panel.bindEntryPoints({ document: f.document });
  installSettingsOpenHandler({ document: f.document, settingsWindowBodies: new Set(), onOpenAgents: () => panel.openAgents(), focusOrSpawnPreset: () => assert.fail("no settings window"), setPendingTarget: () => assert.fail("no pending tab") });
  const past = f.surface.element.querySelector('[data-tab="past"]'), team = f.surface.element.querySelector('.roster-team');
  const name = f.surface.element.querySelector('[aria-label="Display name"]');
  name.dispatchEvent(new f.window.Event("compositionstart")); name.value = "unfinished"; name.dispatchEvent(new f.window.Event("input"));
  past.click(); assert.equal(team.hidden, true); panel.openAgents(); assert.equal(team.hidden, false);
  assert.equal(f.surface.element.querySelector('[aria-label="Display name"]'), name); assert.equal(name.value, "unfinished");
  panel.applyStatus({ project_key: "project", available: true, paused: false, auto_start: true, loop_interval_secs: 60, configured_member_id: "m2" });
  past.click(); f.document.dispatchEvent(new f.window.CustomEvent("op:command", { detail: { id: "pm-settings" } }));
  assert.equal(team.hidden, false); assert.equal(f.surface.element.querySelector('[aria-label="Display name"]').value, "Two");
  panel.applyStatus({ project_key: "project", available: true, paused: false, auto_start: true, loop_interval_secs: 60, configured_member_id: "not-in-roster" });
  past.click(); panel.openAgents(); assert.equal(team.hidden, false); assert.equal(f.surface.element.querySelector('[aria-label="Display name"]').value, "Two");
  past.click(); f.document.dispatchEvent(new f.window.CustomEvent("settings:open", { detail: { target: "project-manager" } }));
  assert.equal(team.hidden, false); assert.deepEqual(sent, []); f.surface.dispose();
});


// Issue #8511: the project execution line is not a PM state and leaves Agents;
// the PM operations sit at the top of Team, above member registration.
test("Agents shows no project execution line and puts the PM operations above registration", async () => {
  const { createProjectExecutionPolicyModel } = await import('../project-execution-policy-model.js');
  const policy = createProjectExecutionPolicyModel('alpha');
  const f = await fixture({ executionModel: policy.model });
  assert.equal(f.surface.element.querySelector('[data-project-execution-status]'), null);
  assert.ok(![...f.surface.element.querySelectorAll('button')].some(button => button.textContent === 'Project Manager settings'));
  const team = f.surface.element.querySelector('.roster-team');
  assert.equal(team.firstElementChild.dataset.role, 'pm-project-operations');
  f.surface.dispose();
});

test("#8506 PM traits explain profile precedence and reset when the same member changes role", async () => {
  const f = await fixture();
  f.surface.selectMember("m1");
  const changeRole = dedicated_pm => {
    f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
      ? { ...member, traits: { dedicated_pm } } : member) }));
    f.flush();
  };
  changeRole(true);
  const traits = f.surface.element.querySelector(".roster-detail [data-member-traits]");
  const speedDefault = () => traits.querySelector('[data-trait="speed"] option').textContent;
  assert.match(traits.textContent, /saved profile sets the tool, and the model if one is chosen there; otherwise Proficiency sets it/);
  assert.match(traits.textContent, /Traits control reasoning and override profile speed/);
  assert.equal(speedDefault(), "Use profile speed");
  assert.ok(traits.querySelector("[data-effective-reasoning]"), "launch reasoning stays with its setting, outside the avatar row");
  changeRole(false);
  assert.doesNotMatch(traits.textContent, /saved profile/);
  assert.equal(speedDefault(), "Tool default");
  f.surface.dispose();
});

// Issue #8513: 0 differs from "not measured", the capacity names what it counts,
// and the PM detail says which reasoning a launch actually uses.
test("Agents tells 0 from not measured, names the member count, and states the PM's launch reasoning", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
    ? { ...member, issue_count: 0, pm_project_key: "project", traits: { dedicated_pm: true, reasoning_level: "high" } } : member) })); f.flush();
  const statValues = () => [...f.surface.element.querySelectorAll(".roster-detail .roster-stat b")].map(node => node.textContent);
  f.surface.selectMember("m1"); f.flush();
  assert.equal(statValues()[0], "0", "a measured zero reads 0");
  const assigned = f.surface.element.querySelector(".roster-detail .roster-stat b");
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
    ? { ...member, issue_count: 3 } : member) })); f.flush();
  const retained = assigned === f.surface.element.querySelector(".roster-detail .roster-stat b");
  assert.equal(statValues()[0], "3");
  const note = () => f.surface.element.querySelector(".roster-detail [data-effective-reasoning]");
  assert.equal(note().hidden, false);
  assert.match(note().textContent, /Reasoning at launch: High, from Traits\./);
  const pmNote = note();
  f.surface.selectMember("m2"); f.flush();
  assert.equal(!!pmNote.parentNode, false, "selection releases the previous PM explanation");
  assert.deepEqual(statValues(), ["Not measured", "Not measured", "Not measured", "Not measured"]);
  assert.ok(!note() || note().hidden, "an implementation member has no PM launch reasoning");
  const capacity = f.surface.element.querySelector(".roster-capacity").textContent;
  assert.doesNotMatch(capacity, /Concurrent capacity/);
  assert.match(capacity, /Members available for implementation/);
  assert.match(capacity, /not a limit on how many run at once/);
  f.surface.dispose();
  f.rosterModel.update(state => ({ ...state, members: [] }));
  assert.deepEqual({ retained, sections: f.surface.element.querySelectorAll(".roster-stats").length, pending: f.frames.size },
    { retained: true, sections: 0, pending: 0 });
});

// Issue #8514: every disabled control says why, the only PM cannot be deleted
// before the dialog opens, the configured PM is a badge, and an uploaded image
// can be previewed and removed.
test("Agents explains every disabled control and blocks deleting the PM before the dialog", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
    ? { ...member, pm_project_key: "project", traits: { dedicated_pm: true } } : member) })); f.flush();
  const reason = button => button.getAttribute("aria-description") || "";
  const register = f.surface.element.querySelector('.roster-capacity [data-action="add"]');
  assert.equal(register.disabled, true);
  assert.match(reason(register), /Enter a display name/, "Register says why before the name field is touched");
  const row = id => f.surface.element.querySelector(`.roster-row[data-member-id="${id}"]`);
  const up = row("m1").querySelector('[data-action="move-up"]'), down = row("m2").querySelector('[data-action="move-down"]');
  assert.equal(up.disabled, true); assert.match(reason(up), /already first/i);
  assert.equal(down.disabled, true); assert.match(reason(down), /already last/i);
  const remove = row("m1").querySelector('[data-action="remove"]');
  assert.equal(remove.disabled, true, "the Project Manager cannot be deleted from the row");
  assert.match(reason(remove), /is the Project Manager.*cannot be removed/);
  assert.equal(row("m2").querySelector('[data-action="remove"]').disabled, false);
  assert.equal(reason(row("m2").querySelector('[data-action="remove"]')), "", "an enabled control carries no disabled reason");
  f.surface.selectMember("m1"); f.flush();
  const detail = f.surface.element.querySelector(".roster-detail");
  assert.equal(detail.querySelector('[data-action="select-pm"]')?.hidden ?? true, true, "the configured PM is not a button");
  assert.equal(detail.querySelector("[data-pm-badge]").textContent, "Configured Project Manager");
  const save = detail.querySelector('[data-action="save-traits"]');
  assert.equal(save.disabled, true); assert.match(reason(save), /No changes to save/);
  f.surface.selectMember("m2"); f.flush();
  const selectPm = detail.querySelector('[data-action="select-pm"]');
  assert.equal(selectPm, null);
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2"
    ? { ...member, avatar: { kind: "upload", image: "data:image/png;base64,iVBORw0KGgo=" } } : member) })); f.flush();
  const removeImage = detail.querySelector('[data-action="remove-avatar-image"]');
  assert.equal(removeImage.hidden, false);
  assert.ok(detail.querySelector('[data-avatar-choice="upload"] img'), "the chosen image is previewed");
  removeImage.click();
  assert.deepEqual(f.avatarsSaved.at(-1), ["m2", { kind: "default" }]);
  assert.ok(detail.querySelector('[data-action="choose-avatar-image"]'), "an explicit control chooses an image");
  f.surface.dispose();
});

// Issue #7646 AC-3: the ledger order is the assignee priority, so every row
// carries its own move controls.
test("ledger rows reorder members and disable moves at the list edges", async () => {
  const f = await fixture();
  const control = (id, action) => f.surface.element.querySelector(`.roster-row[data-member-id="${id}"] [data-action="${action}"]`);
  assert.equal(control("m1", "move-up").disabled, true);
  assert.equal(control("m1", "move-down").disabled, false);
  assert.equal(control("m2", "move-up").disabled, false);
  assert.equal(control("m2", "move-down").disabled, true);
  assert.equal(control("m2", "move-up").getAttribute("aria-label"), "Move Two up");
  assert.equal(f.surface.element.querySelector('.roster-row[data-member-id="m2"] .roster-order-position').textContent, "2");
  control("m2", "move-up").click();
  control("m1", "move-down").click();
  assert.deepEqual(f.moved, [["m2", "up"], ["m1", "down"]]);
  f.rosterModel.update(state => ({ ...state, members: [...state.members].reverse() })); f.flush();
  assert.deepEqual([...f.surface.element.querySelectorAll(".roster-list .roster-row")].map(row => row.dataset.memberId), ["m2", "m1"]);
  assert.equal(control("m2", "move-up").disabled, true);
  assert.equal(control("m1", "move-down").disabled, true);
  f.rosterModel.update(state => ({ ...state, pending_roster: { request_id: "r", action: { kind: "move" } } })); f.flush();
  assert.equal(control("m1", "move-up").disabled, true, "a pending member change holds further moves");
  f.surface.dispose();
});

// Issue #7646 (A-26): deletion is confirmed in the shared dialog, and the
// Project Manager guard reads the live assignment instead of a static flag.
test("ledger deletion confirms in a shared dialog and follows the current Project Manager", async () => {
  const f = await fixture();
  const dialog = () => f.document.querySelector("#roster-delete-modal");
  const remove = id => f.surface.element.querySelector(`.roster-row[data-member-id="${id}"] [data-action="remove"]`);
  assert.equal(dialog().classList.contains("modal-backdrop"), true);
  assert.equal(dialog().classList.contains("open"), false);
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2" ? { ...member, pm_eligible: true, pm_project_key: "project", traits: { dedicated_pm: true } } : member) })); f.flush();
  remove("m2").click();
  const shell = dialog().querySelector(".modal-shell");
  assert.equal(dialog().classList.contains("open"), false, "the fixed PM cannot be removed");
  // Reassigning the Project Manager lifts the guard without a reload.
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2" ? { ...member, pm_project_key: null, traits: {} } : member) })); f.flush();
  remove("m2").click();
  assert.equal(shell.getAttribute("role"), "dialog"); assert.equal(shell.getAttribute("aria-modal"), "true");
  assert.equal(f.document.getElementById(shell.getAttribute("aria-labelledby")).textContent, "Delete Two?");
  assert.match(shell.querySelector(".modal-body").textContent, /every project/);
  // The guard is read again at confirmation, not at the time the dialog opened.
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2" ? { ...member, pm_project_key: "project", traits: { dedicated_pm: true } } : member) }));
  shell.querySelector('[data-role="roster-delete-confirm"]').click();
  assert.deepEqual(f.removed, []);
  assert.equal(f.document.getElementById(shell.getAttribute("aria-labelledby")).textContent, "Two cannot be deleted");
  assert.match(shell.querySelector(".modal-body").textContent, /Two is the Project Manager.*cannot be removed/);
  shell.querySelector('[data-role="roster-delete-cancel"]').click();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m2" ? { ...member, pm_project_key: null, traits: {} } : member) })); f.flush();
  remove("m2").click(); shell.querySelector('[data-role="roster-delete-confirm"]').click();
  assert.deepEqual(f.removed, ["m2"]);
  assert.equal(dialog().classList.contains("open"), false);
  // Work arrives after the enabled button rendered but before its click.
  const assigned = f.rosterModel.read().members;
  f.rosterModel.update(state => ({ ...state, members: assigned.map(member => member.member_id === "m1" ? { ...member, assignment: null } : member) })); f.flush();
  assert.equal(remove("m1").disabled, false);
  f.rosterModel.update(state => ({ ...state, members: assigned }));
  remove("m1").click();
  assert.match(shell.querySelector(".modal-body").textContent, /One is assigned to work/);
  assert.equal(shell.querySelector('[data-role="roster-delete-confirm"]'), null);
  f.surface.dispose();
  assert.equal(dialog(), null, "the dialog leaves with its surface");
});

test("ledger row controls keep Operator tokens and touch targets", () => {
  assert.match(styles, /\.roster-order\s*\{[^}]*var\(--space-/);
  const block = styles.match(/\.roster-order[^{]*\{[^}]*\}/g).join("\n");
  assert.doesNotMatch(block, /#[0-9a-f]{3,8}\b|\brgba?\(|\bhsla?\(/i);
});

// Issue #7649 (SPEC #7007 T-031): history and planned assignments belong to
// the project's agents screen. The ledger shows neither.
const historyAndPlans = surface => ({
  pastTab: surface.element.querySelector(".roster-tabs"),
  past: surface.element.querySelector(".roster-past"),
  plans: surface.element.querySelector(".roster-plans"),
  current: surface.element.querySelector(".roster-current-work"),
  history: surface.element.querySelector(".roster-history:not(.roster-current-work)"),
  project: surface.element.querySelector(".agent-history-plans-host"),
});

test("AC-3: the ledger shows no history, current work or planned assignments", async () => {
  const f = await fixture({ schedule: planned() });
  assert.equal(f.surface.element.dataset.view, "project");
  f.surface.element.querySelector('[data-tab="past"]').click();
  f.surface.setView("ledger");
  assert.equal(f.surface.element.dataset.view, "ledger");
  assert.equal(f.surface.element.querySelector("h2").textContent, "Agent roster");
  for (const [name, node] of Object.entries(historyAndPlans(f.surface))) {
    assert.ok(node, `${name} exists`);
    assert.equal(node.hidden, true, `${name} is hidden in the ledger`);
  }
  assert.equal(f.surface.element.querySelector(".roster-team").hidden, false, "the ledger always shows the member list");
  assert.match(styles, /\.agents-surface \[hidden\],[^{]*\{ display: none !important; \}/, "hidden parts take no space");
});

test("AC-1/AC-2: the project's agents screen lists every member's history and the assignment plan", async () => {
  const f = await fixture({ schedule: planned() });
  f.surface.setView("ledger"); f.surface.setView("project");
  assert.equal(f.surface.element.querySelector("h2").textContent, "Agent history");
  for (const [name, node] of Object.entries(historyAndPlans(f.surface))) assert.equal(node.hidden, name === "past", `${name} follows the project view`);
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

// Issue #7647 AC-1 / AC-2: the ledger shows and saves an agent's fixed traits.
test("the ledger shows and saves each member's traits and keeps the draft until it is saved", async () => {
  const f = await fixture(), root = f.surface.element;
  f.surface.setView("ledger");
  const traits = () => root.querySelector(".roster-detail [data-member-traits]");
  const field = name => traits().querySelector(`[data-trait="${name}"]`);
  const save = () => traits().querySelector('[data-action="save-traits"]');
  // linkedom selects have no value setter and report no value before a choice.
  const value = name => field(name).value ?? "";
  const choose = (name, value) => { [...field(name).options].find(option => option.value === value).selected = true; field(name).dispatchEvent(new f.window.Event("change")); };
  assert.deepEqual([...field("reasoning_level").options].map(option => [option.value, option.textContent]),
    [["", "Tool default"], ["low", "Low"], ["standard", "Standard"], ["high", "High"], ["max", "Max"]]);
  assert.deepEqual([...field("speed").options].map(option => [option.value, option.textContent]),
    [["", "Tool default"], ["normal", "Normal"], ["fast", "Fast"], ["fastest", "Fastest"]]);
  assert.equal(field("personality").tagName, "TEXTAREA");
  assert.equal(field("personality").getAttribute("maxlength"), "4000");
  assert.equal(value("reasoning_level"), ""); assert.equal(value("personality"), "");
  assert.equal(save().disabled, true, "nothing to save until a trait changes");
  assert.match(traits().textContent, /saved for every tool/);
  assert.equal(root.querySelector('.roster-row[data-member-id="m1"] .roster-row-traits').hidden, true);

  choose("reasoning_level", "max");
  field("personality").value = "  Verify before changing.\nReport early.  "; field("personality").dispatchEvent(new f.window.Event("input"));
  assert.equal(save().disabled, false);
  assert.deepEqual(f.traitsSaved, [], "editing alone sends nothing");
  f.activityModel.update(state => ({ ...state })); f.flush();
  assert.equal(value("reasoning_level"), "max", "an unrelated update keeps the draft");
  save().click();
  assert.deepEqual(f.traitsSaved, [["m1", { reasoning_level: "max", personality: "Verify before changing.\nReport early." }]]);

  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
    ? { ...member, traits: { reasoning_level: "max", personality: "Verify before changing.\nReport early." } } : member) })); f.flush();
  assert.equal(save().disabled, true, "the draft is settled once the ledger holds it");
  assert.equal(value("personality"), "Verify before changing.\nReport early.");
  const summary = root.querySelector('.roster-row[data-member-id="m1"] .roster-row-traits');
  assert.equal(summary.hidden, false);
  assert.equal(summary.textContent, "Reasoning Max · Verify before changing.");
  assert.equal(root.querySelector('.roster-row[data-member-id="m2"] .roster-row-traits').hidden, true);

  choose("speed", "fast");
  f.rosterModel.update(state => ({ ...state, pending_roster: { request_id: "r", action: { kind: "move" } } })); f.flush();
  assert.equal(save().disabled, true, "another pending ledger change holds the save");
  save().click(); assert.equal(f.traitsSaved.length, 1);
  f.rosterModel.update(state => ({ ...state, pending_roster: null })); f.flush();
  save().click();
  assert.deepEqual(f.traitsSaved[1], ["m1", { reasoning_level: "max", speed: "fast", personality: "Verify before changing.\nReport early." }]);

  root.querySelector('.roster-row[data-member-id="m2"] h3').click(); f.flush();
  assert.equal(value("reasoning_level"), "", "each member has its own traits");
  assert.match(styles, /\.roster-traits textarea\s*\{[^}]*resize:\s*vertical/s);
  assert.match(source, /querySelectorAll\("button, select, input, textarea"\)/, "a split preview keeps the personality read-only");
  f.surface.dispose();
});

// Issue #7635 AC-1 / AC-2 / AC-4: every ledger row and the detail draw the
// member's avatar, and the detail chooses a preset or the default.
test("the ledger draws each member's avatar and saves a chosen preset", async () => {
  const f = await fixture(), root = f.surface.element;
  const rowAvatar = id => root.querySelector(`.roster-row[data-member-id="${id}"] .roster-avatar`);
  const detailAvatar = () => root.querySelector(".roster-detail .roster-detail-heading .roster-avatar");
  const picker = () => root.querySelector(".roster-detail [data-member-avatar]");
  const choice = id => picker().querySelector(`[data-avatar-choice="${id}"]`);
  assert.equal(rowAvatar("m1").textContent, "O", "an unset member shows its initial");
  assert.equal(rowAvatar("m2").textContent, "T");
  assert.deepEqual([...picker().querySelectorAll("[data-avatar-choice]")].map(button => button.dataset.avatarChoice),
    ["default", "cat", "owl", "bear", "fox", "penguin", "robot", "upload"]);
  assert.equal(choice("default").getAttribute("aria-checked"), "true");

  choice("fox").click();
  assert.deepEqual(f.avatarsSaved, [["m1", { kind: "preset", preset_id: "fox" }]]);
  f.rosterModel.update(state => ({ ...state, revision: "4", members: state.members.map(member => member.member_id === "m1"
    ? { ...member, avatar: { kind: "preset", preset_id: "fox" } } : member) })); f.flush();
  assert.equal(rowAvatar("m1").textContent, "🦊", "the row follows the saved preset");
  assert.equal(detailAvatar().textContent, "🦊", "the detail follows the saved preset");
  assert.equal(choice("fox").getAttribute("aria-checked"), "true");
  assert.equal(choice("default").getAttribute("aria-checked"), "false");
  choice("fox").click();
  assert.equal(f.avatarsSaved.length, 1, "choosing the current avatar sends nothing");

  f.rosterModel.update(state => ({ ...state, pending_roster: { request_id: "r", action: { kind: "move" } } })); f.flush();
  assert.equal(choice("cat").disabled, true, "another pending ledger change holds the choice");
  f.rosterModel.update(state => ({ ...state, pending_roster: null })); f.flush();
  choice("default").click();
  assert.deepEqual(f.avatarsSaved[1], ["m1", { kind: "default" }]);
  assert.equal(rowAvatar("m2").textContent, "T", "each member keeps its own avatar");
  f.surface.dispose();
});

// Issue #7636 AC-1 / AC-2 / AC-3: an uploaded image is drawn in the row and
// the detail, a refused file says why without saving, and a preset or the
// initial can be chosen again at any time.
test("the ledger draws an uploaded avatar, refuses a bad file and returns to a preset", async () => {
  const f = await fixture(), root = f.surface.element;
  const image = "data:image/png;base64,iVBORw0KGgo=";
  const picker = () => root.querySelector(".roster-detail [data-member-avatar]");
  const choice = id => picker().querySelector(`[data-avatar-choice="${id}"]`);
  const error = () => picker().querySelector(".roster-avatar-error");
  assert.equal(choice("upload").getAttribute("aria-label"), "Upload image");
  assert.equal(error().hidden, true);

  const file = picker().querySelector("input[type=file][data-avatar-file]");
  assert.match(file.accept, /image\/png/);
  let opened = 0; file.click = () => { opened++; };
  choice("upload").click();
  assert.equal(opened, 1, "the upload choice opens the file picker");
  Object.defineProperty(file, "files", { configurable: true, value: [{ type: "image/svg+xml", size: 10 }] });
  file.dispatchEvent(new f.window.Event("change"));
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(error().hidden, false, "an unsupported file says why");
  assert.match(error().textContent, /PNG, JPEG, WebP or GIF/);
  assert.equal(f.avatarsSaved.length, 0, "a refused file saves nothing");

  f.rosterModel.update(state => ({ ...state, revision: "4", members: state.members.map(member => member.member_id === "m1"
    ? { ...member, avatar: { kind: "upload", image } } : member) })); f.flush();
  for (const node of [root.querySelector('.roster-row[data-member-id="m1"] .roster-avatar'), root.querySelector(".roster-detail .roster-detail-heading .roster-avatar"), choice("upload")]) {
    assert.equal(node.querySelector("img.agent-avatar-image")?.getAttribute("src"), image);
  }
  assert.equal(choice("upload").getAttribute("aria-checked"), "true");
  assert.equal(choice("default").getAttribute("aria-checked"), "false");

  choice("owl").click();
  assert.equal(error().hidden, true, "a new choice clears the message");
  assert.deepEqual(f.avatarsSaved, [["m1", { kind: "preset", preset_id: "owl" }]]);
  f.rosterModel.update(state => ({ ...state, revision: "5", members: state.members.map(member => member.member_id === "m1"
    ? { ...member, avatar: { kind: "preset", preset_id: "owl" } } : member) })); f.flush();
  assert.equal(root.querySelector('.roster-row[data-member-id="m1"] .roster-avatar').textContent, "🦉");
  assert.equal(root.querySelector('.roster-row[data-member-id="m1"] .roster-avatar img'), null);
  assert.equal(choice("upload").textContent, "＋");
  f.surface.dispose();
});

// Issue #8515: the member ID is shortened; the full value stays in the title.
test("Agents shows a short member ID with the full ID on hover", async () => {
  const f = await fixture();
  f.rosterModel.update(state => ({ ...state, members: state.members.map(member => member.member_id === "m1"
    ? { ...member, member_id: "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0", agent_member_id: "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0" } : member) })); f.flush();
  f.surface.selectMember("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"); f.flush();
  const id = f.surface.element.querySelector(".roster-member-id");
  assert.equal(id.textContent, "Member ID: 0f1e2d3c");
  assert.equal(id.title, "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0");
  const heading = id.closest("header");
  assert.equal(heading.querySelector("h3").textContent, "One");
  assert.match(id.previousElementSibling.textContent, /^Member since \d{4}-\d{2}-\d{2} \d{2}:\d{2}$/);
  f.surface.dispose();
  assert.ok(!heading.querySelector("h3, .roster-member-id"));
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
