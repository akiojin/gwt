// The settings of the open project, and how other screens open Settings.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { bindControlExplanations, setControlExplanation } from "../control-explanations.js";
import { createProjectAutonomyControl } from "../project-autonomy.js";
import { createProjectExecutionPolicyModel, projectExecutionStatus } from "../project-execution-policy-model.js";
import { createUiStateStore } from "../ui-state-store.js";
import { typeInto } from "./type-into.mjs";
import { choose, chosen, createSettings, enterNumber, flip, openTab, panel, rowTitles, settle } from "./settings-harness.mjs";

const autonomous = body => body.querySelector('[aria-label="Work without asking"]');

test("other screens open one section of the open window, or of the one that opens next", () => {
  const { document, body, show, open, focused, sent } = createSettings();
  const selected = [];
  document.addEventListener("settings:section-changed", event => selected.push(event.detail));
  const at = host => host.querySelector('[role="tab"][aria-selected="true"]').dataset.settingsTab;
  open({ target: "pm" });
  assert.deepEqual(focused.at(-1), ["settings", { surfaceOwner: null }]);
  show(body);
  assert.equal(at(body), "pm");
  assert.equal(panel(body, "pm").getAttribute("tabindex"), "-1", "the reader is taken to it");
  let focus = 0, scrolled = null;
  const issues = panel(body, "issues");
  issues.focus = () => { focus += 1; };
  issues.scrollIntoView = options => { scrolled = options; };
  open({ section: "issues", project_root: "/projects/A" });
  assert.deepEqual([at(body), focus, scrolled], ["issues", 1, { block: "start" }]);
  assert.deepEqual(selected.at(-1), { windowId: "settings", section: "issues" });
  open({ section: "issues" });
  assert.equal(focus, 2, "asked for again, it is shown again");
  openTab(body, "issues");
  assert.equal(focus, 2, "a press on a tab leaves the keyboard on the tab");
  sent.length = 0;
  open({ section: "general" });
  assert.ok(sent.some(message => message.kind === "get_update_settings"));
  for (const moved of ["agents", "hooks"]) {
    open({ section: "general" });
    open({ section: moved });
    assert.equal(at(body), "issues", moved);
  }
  open({ section: "index" });
  assert.deepEqual(focused.at(-1), ["index"]);
});

test("Settings beside the Project Manager is its own window and scrolls its own content", () => {
  const { document, body, show, open } = createSettings();
  show(body);
  open({ section: "work", surface_owner: "pm" });
  assert.equal(body.querySelector(".settings-root").dataset.settingsSection, "general");
  const beside = show(document.body.appendChild(document.createElement("main")), "beside", { surface_owner: "pm" });
  assert.equal(beside.querySelector(".settings-root").dataset.settingsSection, "work");
  const scroller = beside.querySelector(".settings-body"), project = panel(beside, "issues");
  Object.defineProperty(scroller, "offsetTop", { value: 20 });
  Object.defineProperty(project, "offsetTop", { value: 120 });
  project.scrollIntoView = () => assert.fail("must not scroll the document or outer app chrome");
  open({ section: "issues", surface_owner: "pm" });
  assert.equal(scroller.scrollTop, 100);
});

// FR-038.
test("this computer and this project have a screen each, and a link leads to the other", () => {
  const { document, surface, body, show, open } = createSettings();
  surface.chooseSettingsScreen("project");
  show(body);
  const at = () => [body.querySelector(".settings-root").dataset.settingsScreen, body.querySelector(".settings-root").dataset.settingsSection];
  const tabs = () => [...body.querySelectorAll(".settings-tab-group")].filter(group => !group.hasAttribute("hidden"))
    .flatMap(group => [...group.querySelectorAll('[role="tab"]')]).map(tab => tab.dataset.settingsTab);
  assert.deepEqual([at(), tabs()], [["project", "issues"], ["issues", "team"]]);
  assert.match(body.querySelector(".settings-toolbar").textContent, /^Project settingsThese apply only to Project A\./);
  assert.ok(!panel(body, "issues").hasAttribute("tabindex"), "the navigation leaves the keyboard where it is");
  const selected = [];
  document.addEventListener("settings:section-changed", event => selected.push(event.detail.section));
  body.querySelector("[data-settings-switch]").click();
  assert.deepEqual(at(), ["machine", "general"]);
  assert.deepEqual(tabs(), ["general", "pm", "work", "environment", "board", "metrics", "system"]);
  assert.match(body.querySelector(".settings-toolbar").textContent, /^gwt settingsThese apply to every project on this computer\. Project settings$/);
  openTab(body, "metrics");
  open({ section: "team" });
  assert.deepEqual(at(), ["project", "team"], "a link opens the screen its section is on");
  surface.chooseSettingsScreen("machine");
  assert.deepEqual(at(), ["machine", "metrics"], "each screen opens where it was left");
  body.querySelector('[data-settings-panel="general"] [data-settings-link="issues"]').click();
  assert.deepEqual(at(), ["project", "issues"]);
  assert.deepEqual(selected, ["general", "metrics", "team", "metrics", "issues"]);
  for (const link of ["general", "environment"]) {
    panel(body, "issues").querySelector(`[data-settings-link="${link}"]`).click();
    assert.deepEqual(at(), ["machine", link]);
  }
});

test("without a project there is no way to project settings", () => {
  const { body, show } = createSettings({ project: null });
  show(body);
  assert.equal(body.querySelector('[data-settings-switch], [data-settings-link="issues"], [data-settings-place]'), null);
});

test("the folder of the project is copied whole, and the button says whether it was", async context => {
  const copied = [], answers = [true, false];
  const { body, show } = createSettings({ copyText: async text => { copied.push(text); return answers.shift(); } });
  show(body);
  const copy = body.querySelector('[aria-label="Copy the folder of this project"]');
  // A failure stays to be read; the next press asks again.
  const turn = async () => { for (let left = 5; left; left -= 1) await new Promise(resolve => setImmediate(resolve)); };
  context.mock.timers.enable({ apis: ["setTimeout"] });
  for (const [said, later] of [["Copied", "Copy"], ["Not copied", "Not copied"]]) {
    copy.click();
    await turn();
    assert.equal(copy.textContent, said);
    context.mock.timers.tick(2000);
    await turn();
    assert.equal(copy.textContent, later);
  }
  assert.deepEqual(copied, ["/projects/A", "/projects/A"]);
});

test("the tools have a screen of their own", () => {
  let opened = 0;
  const { body, show, open } = createSettings({ onOpenTools: () => { opened += 1; } });
  show(body);
  open({ section: "supported-agents" });
  body.querySelector('[data-action="manage-agent-tools"]').click();
  assert.equal(opened, 2);
});

// Issue #8511: the control is drawn while the settings are being drawn, and
// what the project is doing stands below it from the start.
test("the project's state stands below its stop and start", () => {
  const policy = createProjectExecutionPolicyModel("0123456789abcdef");
  const { surface, document, body, show } = createSettings({ createProjectAutonomyControl: options =>
    createProjectAutonomyControl({ ...options, document, execution: projectExecutionStatus(policy.model, options) }) });
  show(body);
  const row = body.querySelector('[data-settings-launch-action="project-autonomy"]');
  const line = row.querySelector("[data-project-execution-status]");
  assert.equal(line?.textContent, "Project A: Unknown · Not known yet");
  assert.ok([...row.querySelectorAll('[role="status"]')].at(-1) === line, "below the control's own state");
  surface.applyIssueSettingsStatus({ enabled: true, active_count: 0 }, "/projects/A");
  policy.applyStatus({ project_key: "0123456789abcdef", generation: 1, revision: 1, choice: "continue", effective_state: "running", start_reason: "user_continue" });
  assert.match(row.textContent, /Project A: Running · Continued by you/);
  assert.ok(row.querySelector("[data-project-execution-status]") === line);
});

test("this project starts, stops and works without asking, and never writes a capacity", () => {
  const controls = [];
  const { surface, document, body, show, sent } = createSettings({ createProjectAutonomyControl: options => {
    const control = { element: document.createElement("span"), shown: [], ended: false, ...options,
      update(value) { control.shown.push(value); }, unmount() { control.ended = true; } };
    controls.push(control);
    return control;
  } });
  show(body);
  const project = panel(body, "issues"), [control] = controls;
  assert.match(project.textContent, /^PlaceFolder of this project\/projects\/A.*How work runs/);
  assert.deepEqual(rowTitles(project).slice(0, 5), ["Folder of this project", "Project Manager", "Run automatically", "Work without asking", "Tasks at once"]);
  assert.ok(project.contains(control.element));
  assert.equal(control.projectTitle(), "Project A");
  assert.equal(control.switchLabel, "Run automatically");
  assert.deepEqual(control.shown, [null]);
  assert.equal(project.querySelector("fieldset").hasAttribute("disabled"), true);
  assert.equal(autonomous(body).disabled, true);
  const running = { enabled: true, autonomous_mode: false, active_count: 2, drain: "d" };
  surface.applyIssueSettingsStatus(running, "/projects/A");
  assert.deepEqual(control.shown.at(-1), { monitor_enabled: true, pm_paused: null, active_agents: 2, drain: "d", start_notice: false, snapshot: running });
  // Issue #7728 AC-2: monitoring has no switch of its own.
  assert.equal(project.querySelector('[aria-label="Monitoring"], [aria-label^="Max active"], [data-settings-candidates], [data-profile-field]'), null);
  assert.doesNotMatch(project.querySelector("[data-settings-issues-controls]").textContent, /label|candidate|Prefer for|This project allocation/i);
  assert.match(control.element.parentElement.getAttribute("aria-description"), /Stopping stops starting new tasks and the Project Manager patrol together/);
  sent.length = 0;
  const toggle = autonomous(body);
  flip(toggle);
  assert.deepEqual(sent, [{ kind: "set_issue_monitor_autonomous_mode", enabled: true }]);
  assert.equal(toggle.checked, false, "wait for the confirmed server status");
  assert.equal(toggle.getAttribute("aria-disabled"), "true");
  assert.match(toggle.parentElement.textContent, /Changing…/);
  flip(toggle);
  assert.equal(sent.length, 1, "a second press before the answer sends nothing");
  surface.applyIssueSettingsStatus({ ...running }, "/projects/A");
  assert.deepEqual([toggle.checked, toggle.hasAttribute("aria-disabled")], [false, false], "what gwt says ends the wait, also a refusal");
  control.send(false, true, false);
  assert.deepEqual(sent.at(-1), { kind: "set_project_autonomy", running: false, force_stop: true });
  for (const [status, note] of [
    [{ max_active_agents_override: null }, "Not known yet."],
    [{ max_active_agents: 2, max_active_agents_override: 8 }, "Up to 2 tasks, the limit of this computer. All projects share it."],
    [{ agent_roster_capacity: 5, agent_roster_revision: 3, max_active_agents: 2 }, "Up to 2 tasks, the limit of this computer. All projects share it."],
    [{ agent_roster_capacity: 1, max_active_agents: 4 }, "Up to 4 tasks, the limit of this computer. All projects share it."],
  ]) {
    surface.applyIssueSettingsStatus({ ...status, autonomous_mode: true }, "/projects/A");
    assert.equal(project.querySelector("[data-project-capacity] .settings-help").textContent, note);
  }
  assert.ok(autonomous(body) === toggle && toggle.checked, "a status keeps the switch under the pointer");
  assert.equal(sent.length, 2, "showing a status saves nothing");
  project.querySelector('[data-action="open-work-settings"]').click();
  assert.equal(body.querySelector(".settings-root").dataset.settingsSection, "work");
  surface.disposeSettingsBody(body);
  assert.equal(control.ended, true);
});

// issue-monitor-autonomous-mode FR-177.
test("the wait for a merge and the corrections are read and changed for one project", () => {
  const { surface, body, show, sent } = createSettings();
  show(body);
  const limit = name => body.querySelector(`[data-project-limit="${name}"]`);
  const status = limits => surface.applyIssueSettingsStatus({ autonomous_mode: false,
    delivery_limits: { ...limits, defaults: { merge_wait_minutes: 60, fix_rounds: 5 } } }, "/projects/A");
  surface.applyIssueSettingsStatus({ autonomous_mode: false }, "/projects/A");
  assert.equal(limit("merge-wait"), null, "a backend that says nothing about them shows none");
  status({ merge_wait_minutes: 60, fix_rounds: 5 });
  assert.equal(chosen(limit("merge-wait")), "60");
  assert.equal(limit("fix-rounds").value, "5");
  sent.length = 0;
  choose(limit("merge-wait"), "1440");
  assert.deepEqual(sent.at(-1), { kind: "set_issue_monitor_delivery_limits", merge_wait_minutes: 1440 });
  const reads = readFileSync(new URL("../../tests/scheduler_protocol_test.rs", import.meta.url), "utf8");
  assert.ok(reads.includes(JSON.stringify(sent.at(-1))), "gwt reads it as it is sent");
  enterNumber(limit("fix-rounds"), "0");
  assert.deepEqual(sent.at(-1), { kind: "set_issue_monitor_delivery_limits", fix_rounds: 0 });
  enterNumber(limit("fix-rounds"), "-1");
  enterNumber(limit("fix-rounds"), "");
  assert.equal(sent.length, 2, "what is no count is not sent");
  status({ merge_wait_minutes: 95, fix_rounds: 0 });
  assert.equal(limit("merge-wait").querySelector('[value="95"]').textContent, "95 minutes", "a value set elsewhere has a choice of its own");
  assert.equal(chosen(limit("merge-wait")), "95");
  assert.equal(limit("fix-rounds").value, "0");
  assert.deepEqual([...limit("merge-wait").querySelectorAll("option")].map(option => option.textContent),
    ["30 minutes", "1 hour", "95 minutes", "3 hours", "6 hours", "12 hours", "1 day", "3 days", "7 days"]);
});

test("a window left from another project changes nothing in the open one", () => {
  const project = { project_root: "/projects/A", title: "A" };
  const { surface, body, show, sent } = createSettings({ project });
  show(body);
  surface.applyIssueSettingsStatus({ autonomous_mode: false }, "/projects/A");
  surface.applyIssueSettingsStatus({ autonomous_mode: true }, "/projects/B");
  assert.equal(autonomous(body).checked, false);
  project.project_root = "/projects/B";
  sent.length = 0;
  flip(autonomous(body));
  assert.deepEqual(sent, []);
});

test("the environment variable set of a project waits for its answer", async () => {
  const { createUiStateStore } = await import("../ui-state-store.js");
  const projectEnvironmentSetsModel = createUiStateStore({});
  const { body, show, sent } = createSettings({ projectEnvironmentSetsModel });
  show(body);
  const select = body.querySelector("[data-project-environment-set]"), status = body.querySelector("[data-project-environment-set-status]");
  const receive = event => projectEnvironmentSetsModel.update(state => ({ ...state, "/projects/A": event }));
  assert.deepEqual([select.disabled, status.textContent], [true, "Loading environment variable sets…"]);
  receive({ names: ["default", "work"], assigned: "default" });
  assert.deepEqual([...select.querySelectorAll("option")].map(option => option.textContent), ["Pass nothing", "default", "work"]);
  assert.deepEqual([select.disabled, status.textContent], [false, ""]);
  choose(select, "work");
  assert.deepEqual(sent.at(-1), { kind: "set_project_environment_set", name: "work" });
  assert.equal(select.disabled, true);
  receive({ names: ["default", "work"], assigned: "work" });
  choose(select, "");
  assert.deepEqual(sent.at(-1), { kind: "set_project_environment_set", name: null });
  receive({ names: [], error: "Could not read the sets." });
  assert.deepEqual([select.disabled, status.textContent], [true, "Could not read the sets."]);
});

const UPDATE = { auto_apply_updates: true, auto_apply_updates_effective: true, update_drain: null };

test("the update settings show how the last update ended and what the next one waits for", () => {
  const { surface, body, show, flush, sent } = createSettings();
  show(body);
  const shown = body.querySelector("[data-update-settings-status]"), toggle = body.querySelector('[aria-label="Update automatically"]');
  const answer = (status, project_root = "/projects/A") => surface.applyGlobalUpdateSettings({ status, project_root });
  assert.deepEqual([toggle.disabled, shown.textContent], [true, ""]);
  answer({ auto_apply_updates: null, auto_apply_updates_effective: false,
    update_drain: { version: "9.120.0", blocking: [
      { kind: "active_pane", label: "Fix #4271", state: "Running" },
      { kind: "pending_acquire_claim", issue_number: 12 },
      { kind: "active_execution", worktree: "/work/issue-13" },
      { kind: "held_verification_lease", lease_id: "verification-14" },
    ] } });
  assert.deepEqual([toggle.disabled, toggle.checked], [false, false], "the switch follows at once");
  flush();
  assert.match(shown.textContent, /^Version 9\.120\.0 waits for these to finish:/);
  assert.deepEqual([...shown.querySelectorAll("li")].map(item => item.textContent),
    ["Agent: Fix #4271 (Running)", "Task #12, which is about to start", "A change being made in /work/issue-13", "A check of finished work"]);
  answer(UPDATE, "/projects/B");
  answer(UPDATE);
  flush();
  assert.equal(shown.textContent, "", "the switch says the rest");
  const settled = { from_version: "9.119.0", to_version: "9.120.0", recorded_at: "2026-12-01T00:00:00Z" };
  answer({ ...UPDATE, last_apply_result: { ...settled, outcome: "success", observed_version: "9.120.0" } });
  flush();
  assert.match(shown.textContent, /^Updated from 9\.119\.0 to 9\.120\.0, .+\.$/);
  answer({ ...UPDATE, last_apply_result: { ...settled, outcome: "failure", observed_version: "9.119.0", message: "The installer stopped." } });
  flush();
  assert.match(shown.textContent, /^Could not update to 9\.120\.0, .+\. gwt is still 9\.119\.0\. The installer stopped\./);
  flip(toggle);
  assert.deepEqual(sent.at(-1), { kind: "set_auto_apply_updates", enabled: false });
  assert.equal(toggle.checked, false);
  surface.applyGlobalUpdateSettings({ kind: "system_settings_error" });
  assert.equal(toggle.checked, true, "failed OFF must not look saved");
});

// installer-and-update FR-RC6.
test("the hours of automatic updates are chosen while they are on", () => {
  const { surface, body, show, sent } = createSettings();
  show(body);
  const answer = status => surface.applyGlobalUpdateSettings({ status: { ...UPDATE, ...status }, project_root: "/projects/A" });
  const select = () => body.querySelector("[data-update-hours]");
  answer({ auto_apply_updates_effective: false });
  assert.equal(select(), null);
  answer({ update_hours: "any" });
  assert.equal(select().value, "any");
  choose(select(), "night");
  assert.deepEqual(sent.at(-1), { kind: "set_update_hours", hours: "night" });
  assert.equal(select().value, "night");
  surface.applyGlobalUpdateSettings({ kind: "system_settings_error" });
  assert.equal(select().value, "any", "hours that were not saved must not look saved");
});

// Issue #7248 AC-2.
test("the last update says how it went, and a failure opens its log", () => {
  let logs = 0;
  const { surface, body, show, flush } = createSettings({ onOpenLogs: () => { logs += 1; } });
  show(body);
  const shown = body.querySelector("[data-update-settings-status]");
  const answer = last_apply_result => { surface.applyGlobalUpdateSettings({ status: { ...UPDATE, last_apply_result }, project_root: "/projects/A" }); flush(); };
  const result = { outcome: "success", from_version: "1.0.0", to_version: "1.1.0", observed_version: "1.1.0", recorded_at: "today" };
  answer(result);
  assert.match(shown.textContent, /^Updated from 1\.0\.0 to 1\.1\.0\./);
  assert.equal(shown.querySelector("[data-update-open-log]"), null);
  answer({ ...result, outcome: "failure", observed_version: "1.0.0", message: "Not replaced" });
  assert.match(shown.querySelector("[data-update-last-apply-result]").textContent, /^Could not update to 1\.1\.0\. gwt is still 1\.0\.0\. Not replaced/);
  surface.applyUpdateApplyFailure({ stage: "Download", reason: "Offline", log_path: "/logs/update.log" });
  flush();
  assert.match(shown.querySelector("[data-update-last-apply-error]").textContent, /Download — Offline/);
  shown.querySelector("[data-update-open-log]").click();
  assert.equal(logs, 1, "gwt's own log, on the page itself");
  surface.applyUpdateCheckLabel("Up to date");
  assert.equal(body.querySelector("[data-update-check-status]").textContent, "Up to date");
  assert.match(readFileSync(new URL("../app.js", import.meta.url), "utf8"), /case "system_settings_error":\s*applyGlobalUpdateSettings\(event\)/);
});

test("AC-6: a control of this project explains itself to the pointer and the keyboard", () => {
  const { surface, document, body, show, sent } = createSettings();
  show(body);
  openTab(body, "issues");
  surface.applyIssueSettingsStatus({ max_active_agents: 4 }, "/projects/A");
  const popup = document.getElementById("settings-control-explanation-settings"), control = autonomous(body), asked = sent.length;
  const event = name => control.dispatchEvent(new document.defaultView.Event(name, { bubbles: true }));
  const text = control.getAttribute("aria-description");
  assert.match(text, /for your approval.*without asking you.*Anyone can read them on GitHub.*never your text.*GH_TOKEN.*GitHub CLI.*unsent.*capacity/i);
  for (const [enter, leave] of [["mouseover", "mouseout"], ["focusin", "focusout"]]) {
    event(enter);
    assert.deepEqual([popup.hidden, popup.textContent], [false, text], enter);
    event(leave);
  }
  event("focusin");
  surface.applyIssueSettingsStatus({ max_active_agents: 5 }, "/projects/A");
  assert.equal(popup.hidden, false, "a status keeps a focused explanation readable");
  assert.equal(control.getAttribute("aria-describedby"), popup.id);
  assert.equal(sent.length, asked, "reading an explanation changes nothing");
});

test("an explanation stays beside its control and clears the rail", t => {
  const { document } = parseHTML('<html><body><section><button id="main">Main</button></section></body></html>');
  const panel = document.querySelector("section"), replacement = document.getElementById("main");
  setControlExplanation(replacement, "Main control", "main");
  const explanations = bindControlExplanations({ document, root: panel, id: "settings-explanation" });
  t.after(() => explanations.dispose());
  replacement.dispatchEvent(new document.defaultView.Event("focusin", { bubbles: true }));
  const viewport = document.defaultView;
  const previousViewport = { width: viewport.innerWidth, height: viewport.innerHeight };
  t.after(() => { viewport.innerWidth = previousViewport.width; viewport.innerHeight = previousViewport.height; });
  viewport.innerWidth = 400; viewport.innerHeight = 800;
  replacement.getBoundingClientRect = () => ({ left: 100, right: 200, top: 50, bottom: 74 });
  const settingsPopup = document.getElementById("settings-explanation");
  settingsPopup.getBoundingClientRect = () => ({ width: 120, height: 80 });
  explanations.refresh();
  assert.equal(settingsPopup.style.left, "100px", "the default placement remains aligned below the control");
  assert.equal(settingsPopup.style.top, "73px");

  const rail = document.createElement("nav"), control = document.createElement("button");
  rail.appendChild(control); document.body.appendChild(rail);
  setControlExplanation(control, "Works: live output and terminals");
  let railRect = { left: 0, right: 72, top: 44, bottom: 772, width: 72, height: 728 };
  rail.getBoundingClientRect = () => railRect;
  control.getBoundingClientRect = () => ({ left: 4, right: 68, top: 140, bottom: 184 });
  const railExplanations = bindControlExplanations({ document, root: rail, id: "rail-explanation", placement: "right", passThrough: true });
  t.after(() => railExplanations.dispose());
  const railPopup = document.getElementById("rail-explanation");
  railPopup.getBoundingClientRect = () => {
    const left = parseFloat(railPopup.style.left) || 0, top = parseFloat(railPopup.style.top) || 0;
    const width = Math.min(360, parseFloat(railPopup.style.maxWidth) || 360);
    return { left, right: left + width, top, bottom: top + 80, width, height: 80 };
  };
  assert.equal(railPopup.style.pointerEvents, "none", "rail explanations let native main controls receive pointer input");
  control.dispatchEvent(new viewport.Event("mouseover", { bubbles: true }));
  assert.equal(railPopup.style.left, "72px", "a side explanation clears every rail control");
  assert.equal(railPopup.style.maxWidth, "320px", "the popup shrinks to the available right space at 400px");
  const toPadding = new viewport.Event("mouseout", { bubbles: true });
  Object.assign(toPadding, { relatedTarget: rail }); control.dispatchEvent(toPadding);
  assert.equal(railExplanations.visible, true, "rail padding bridges the pointer into the hoverable popup");
  const toPopup = new viewport.Event("mouseout", { bubbles: true });
  Object.assign(toPopup, { relatedTarget: panel, clientX: 80, clientY: 150 }); rail.dispatchEvent(toPopup);
  const readPopup = new viewport.Event("pointermove", { bubbles: true });
  Object.assign(readPopup, { clientX: 80, clientY: 150 }); document.dispatchEvent(readPopup);
  assert.equal(railExplanations.visible, true, "a transparent popup stays readable from its real pointer coordinates");
  const leavePopup = new viewport.Event("pointermove", { bubbles: true });
  Object.assign(leavePopup, { clientX: 399, clientY: 799 }); document.dispatchEvent(leavePopup);
  assert.equal(railExplanations.visible, false, "leaving both rail and popup dismisses the explanation");
  control.dispatchEvent(new viewport.Event("focusin", { bubbles: true }));
  replacement.dispatchEvent(new viewport.Event("focusin", { bubbles: true }));
  assert.equal(railExplanations.visible, false, "outside keyboard focus dismisses the rail explanation");
  assert.equal(settingsPopup.hidden, false, "the focused main control retains its own explanation");
  assert.equal(document.querySelectorAll('[role="tooltip"]:not([hidden])').length, 1);
  control.dispatchEvent(new viewport.Event("mouseover", { bubbles: true }));
  let nativePointerDown = 0;
  replacement.addEventListener("pointerdown", () => { nativePointerDown += 1; });
  const press = new viewport.Event("pointerdown", { bubbles: true, cancelable: true }); replacement.dispatchEvent(press);
  assert.equal(nativePointerDown, 1, "outside pointer input proceeds through its original handler");
  assert.equal(press.defaultPrevented, false);
  assert.equal(railExplanations.visible, false);
  control.dispatchEvent(new viewport.Event("mouseover", { bubbles: true }));
  const escape = new viewport.Event("keydown", { bubbles: true, cancelable: true });
  Object.assign(escape, { key: "Escape" }); control.dispatchEvent(escape);
  assert.equal(railExplanations.visible, false);
  document.dispatchEvent(readPopup); railExplanations.refresh();
  assert.equal(railExplanations.visible, false, "pointer geometry and refresh never reopen an Escape-dismissed explanation");
  control.dispatchEvent(new viewport.Event("mouseover", { bubbles: true }));
  railRect = { left: 0, right: 400, top: 44, bottom: 180, width: 400, height: 136 };
  railExplanations.refresh();
  assert.ok(parseFloat(railPopup.style.top) >= railRect.bottom, "the wrapped top strip stays clear of explanations");
  assert.ok(parseFloat(railPopup.style.left) + Math.min(360, parseFloat(railPopup.style.maxWidth)) <= 392);
});

// workspace-initialization FR-070 and AC-057.
test("the branch changes are merged into can be chosen, and a refusal keeps what holds", async () => {
  const { surface, body, show, sent } = createSettings();
  show(body);
  openTab(body, "issues");
  surface.applyIssueSettingsStatus({ project_root: "/tmp/gwt", enabled: false });
  assert.ok(sent.some(message => message.kind === "get_project_base_branch"));
  const select = () => body.querySelector("[data-project-base]"), note = () => body.querySelector("[data-project-base-note]");
  const options = () => [...select().querySelectorAll("option")].map(option => option.textContent);
  assert.equal(select().disabled, true, "nothing can be chosen before the answer");
  const branches = ["develop", "main", "release/next"];
  surface.applyProjectBaseBranch({ branch: "develop", automatic: "develop", branches });
  await settle();
  assert.deepEqual(options(), ["Automatic (develop)", "main", "release/next"]);
  choose(select(), "release/next");
  assert.deepEqual(sent.at(-1), { kind: "set_project_base_branch", branch: "release/next" });
  surface.applyProjectBaseBranch({ branch: "develop", automatic: "develop", branches, error: "Tasks are running. Change the branch after they finish." });
  await settle();
  assert.equal(note().textContent, "Tasks are running. Change the branch after they finish.");
  assert.equal(chosen(select()), "");

  choose(select(), "release/next");
  surface.applyProjectBaseBranch({ branch: "release/next", automatic: "develop", branches });
  await settle();
  assert.equal(note().hidden, true);
  assert.equal(chosen(select()), "release/next");
  // Gone from GitHub: it is said, and stays until another one is chosen.
  surface.applyProjectBaseBranch({ branch: "release/next", automatic: "develop", branches: ["develop", "main"] });
  await settle();
  assert.match(note().textContent, /release\/next is not on GitHub any more/);
  choose(select(), "");
  assert.deepEqual(sent.at(-1), { kind: "set_project_base_branch", branch: null });
});

// workspace-initialization FR-074 and FR-075.
test("a project that is only on this computer shows what goes to GitHub before it is sent", async () => {
  const { surface, body, show, sent } = createSettings();
  show(body);
  openTab(body, "issues");
  const asked = () => sent.filter(message => message.kind === "project_on_github");
  const row = () => body.querySelector("[data-project-github]"), button = () => row().querySelector("[data-project-github-look]"), form = () => row().querySelector("form");
  const answer = async event => { surface.applyProjectOnGithub(event); await settle(); };
  assert.deepEqual(asked(), [{ kind: "project_on_github" }]);
  assert.equal(row(), null, "nothing is offered before the answer");
  await answer({});
  assert.match(row().textContent, /only on this computer/);
  assert.equal(form(), null);
  button().click(); await settle();
  assert.deepEqual(asked().at(-1), { kind: "project_on_github", look: true });
  assert.equal(button().disabled, true);
  await answer({ record: { commit: "c1", branch: "main", files: 2, refused: "film.mov is over 100 MB." } });
  assert.equal(form(), null, "nothing is made for what GitHub refuses");
  assert.match(row().textContent, /film\.mov is over 100 MB/);
  const record = { commit: "c2", branch: "main", files: 2, doubtful: [{ path: "config.toml", why: "secret" }], more_doubtful: 1 };
  await answer({ record });
  assert.match(row().textContent, /2 files go there from the branch main/);
  assert.deepEqual([...row().querySelectorAll("li")].map(item => item.textContent), ["config.toml · It may hold a password or a key", "1 more file"]);
  assert.equal(form().querySelector("input").value, "A", "the folder's name");
  const submit = async () => {
    form().dispatchEvent(new (body.ownerDocument.defaultView.Event)("submit", { bubbles: true, cancelable: true }));
    await settle();
  };
  assert.equal(form().querySelector("button").textContent, "Create and send them too");
  await submit();
  const send = { name: "A", commit: "c2", branch: "main" };
  assert.deepEqual(asked().at(-1), { kind: "project_on_github", send });
  const count = asked().length;
  await submit();
  assert.equal(asked().length, count, "one press sends once");
  await answer({ error: "GitHub already has a repository of yours named A. Choose another name." });
  assert.match(row().querySelector("[role=status]").textContent, /Choose another name/);
  assert.equal(form().querySelector("input").value, "A", "the name can be put right");
  const address = "https://github.com/person/gwt.git";
  await answer({ address, unsent: true, error: "The files could not be sent." });
  assert.equal(row().dataset.projectGithub, "unsent");
  assert.equal(form().querySelector("input"), null, "it has its name");
  assert.equal(row().querySelector("code").textContent, "person/gwt", "and where it goes shows");
  await submit();
  assert.deepEqual(asked().at(-1), { kind: "project_on_github", send });
  await answer({ address, unsent: true, sending: true });
  assert.equal(button().textContent, "Sending…", "a page that opens meanwhile waits too");
  await answer({ address });
  assert.equal(row().querySelector("code").textContent, "person/gwt");
  assert.match(row().textContent, /open it again/);
});

test("a project's mark can be chosen, may not be another project's, and can go back to automatic", async () => {
  const mine = { key: "a", name: "gwt", icon: "GW", wideIcon: true, ownIcon: false, current: true };
  const sideStore = createUiStateStore({ projects: [mine, { key: "b", name: "game", icon: "GA", wideIcon: true, ownIcon: false, current: false }] });
  const { surface, body, show, sent } = createSettings({ sideStore });
  show(body);
  openTab(body, "issues");
  const mark = () => body.querySelector("[data-settings-mark]");
  const button = name => [...mark().querySelectorAll("button")].find(button => button.textContent === name);
  assert.equal(mark().querySelector(".side-row__icon").textContent, "GW");
  assert.match(mark().textContent, /Another open project starts with the same letter/);
  button("Change").click();
  await settle();
  assert.equal(button("Use this mark").disabled, true, "nothing is typed");
  typeInto(mark().querySelector("input"), "gamma");
  await settle();
  assert.match(mark().querySelector('[role="alert"]').textContent, /game has this mark now/);
  assert.equal(button("Use this mark").disabled, true);
  button("📚").click();
  await settle();
  assert.equal(button("📚").getAttribute("aria-pressed"), "true");
  const submit = () => mark().querySelector("form").dispatchEvent(new globalThis.window.Event("submit", { bubbles: true, cancelable: true }));
  submit();
  assert.deepEqual(sent.at(-1), { kind: "set_project_mark", mark: "📚", picture: null });
  surface.applyProjectMark({ error: "game already has this mark." });
  await settle();
  assert.match(mark().querySelector('[role="alert"]').textContent, /game already has this mark/, "a refusal keeps what was typed");
  submit();
  surface.applyProjectMark({});
  sideStore.update(({ projects }) => ({ projects: [{ ...mine, icon: "📚", wideIcon: false, ownIcon: true }, projects[1]] }));
  await settle();
  assert.equal(mark().querySelector("form"), null, "it closes once the mark is saved");
  button("Change").click();
  await settle();
  button("Back to automatic").click();
  assert.deepEqual(sent.at(-1), { kind: "set_project_mark", mark: null, picture: null });
});

test("a mark that the lost connection took says so and can be chosen again", async () => {
  const mine = { key: "a", name: "gwt", icon: "GW", wideIcon: true, ownIcon: true, current: true };
  let delivery = "sent";
  const { surface, body, show, sent } = createSettings({ sideStore: createUiStateStore({ projects: [mine] }), onSend: () => delivery });
  show(body);
  openTab(body, "issues");
  const mark = () => body.querySelector("[data-settings-mark]");
  const button = name => [...mark().querySelectorAll("button")].find(button => button.textContent === name);
  button("Change").click();
  await settle();
  button("Back to automatic").click();
  await settle();
  assert.equal(button("Back to automatic").disabled, true);
  surface.resyncSettings();
  await settle();
  assert.equal(button("Back to automatic").disabled, false);
  assert.match(mark().querySelector('[role="alert"]').textContent, /connection was lost, so this change may not have been made/);
  delivery = "queued";
  button("Back to automatic").click();
  surface.resyncSettings();
  await settle();
  assert.equal(button("Back to automatic").disabled, true, "one that waited for the connection is on its way now");
  surface.applyProjectMark({});
  assert.equal(sent.filter(message => message.kind === "set_project_mark").length, 2);
});

test("an image of the repository or of this computer can be the mark", async () => {
  const mine = { key: "a", name: "gwt", icon: "G", wideIcon: false, picture: null, ownIcon: false, current: true };
  const sideStore = createUiStateStore({ projects: [mine] });
  const draw = async (window, source) => {
    if (source.includes("broken")) throw new Error("This file could not be read as an image. Choose another one.");
    return "data:image/png;base64,DRAWN";
  };
  const { surface, body, show, sent, window } = createSettings({ sideStore, draw });
  show(body);
  openTab(body, "issues");
  const mark = () => body.querySelector("[data-settings-mark]");
  const button = name => [...mark().querySelectorAll("button")].find(button => (button.getAttribute("aria-label") ?? button.textContent) === name);
  const submit = () => mark().querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  button("Change").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "list_project_pictures" });
  assert.match(mark().textContent, /Looking for icons in this project/);
  surface.applyProjectPictures({ pictures: [{ path: "assets/icon.svg", data: "data:image/svg+xml;base64,AAAA" }, { path: "bad.png", data: "data:image/png;base64,broken" }] });
  await settle();
  typeInto(mark().querySelector('input[type="text"]'), "x");
  button("assets/icon.svg").click();
  await settle();
  assert.equal(button("assets/icon.svg").getAttribute("aria-pressed"), "true");
  assert.equal(mark().querySelector('input[type="text"]').value, "", "one mark is chosen at a time");
  assert.equal(mark().querySelector(".settings-mark-chosen img").getAttribute("src"), "data:image/png;base64,DRAWN");
  button("bad.png").click();
  await settle();
  assert.match(mark().querySelector('[role="alert"]').textContent, /could not be read as an image/);
  assert.equal(button("assets/icon.svg").getAttribute("aria-pressed"), "true", "a file that fails keeps the choice");
  submit();
  assert.deepEqual(sent.at(-1), { kind: "set_project_mark", mark: null, picture: "DRAWN" });
  surface.applyProjectMark({});
  sideStore.update(() => ({ projects: [{ ...mine, picture: "/project-pictures/1.png", ownIcon: true }] }));
  await settle();
  assert.equal(mark().querySelector("form"), null);
  const icon = () => mark().querySelector(".side-row__icon");
  assert.equal(icon().querySelector("img").getAttribute("src"), "/project-pictures/1.png");
  assert.match(mark().textContent, /You chose this image/);
  icon().querySelector("img").dispatchEvent(new window.Event("error"));
  await settle();
  assert.equal(icon().textContent, "G", "the letters come back when the image cannot be shown");

  button("Change").click();
  await settle();
  surface.applyProjectPictures({ pictures: [] });
  await settle();
  assert.match(mark().textContent, /This project has no icon files/);
  button("Back to automatic").click();
  assert.deepEqual(sent.at(-1), { kind: "set_project_mark", mark: null, picture: null });
});
