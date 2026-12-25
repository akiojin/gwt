import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { AUTOMATIC_REPORTS_NOTE, bindControlExplanations, setControlExplanation } from "../control-explanations.js";
import { createUiStateStore } from "../ui-state-store.js";
import { createInteractionGuard } from "../interaction-guard.js";
import { renderCustomAgentEnvEditor } from "../custom-agent-env-editor.js";
import * as uiContent from "../ui-content.js";
import { renderHookCenterPanel, hookRepairUnavailableReason } from "../hook-center-panel.js";
import { SETUP_REVIEW_STEPS, firstRunSetupUrlPath } from "../first-run-setup.js";
import { NO_SUPPORTED_AGENTS, createSupportedAgents, supportedAgentMaintained, supportedAgentsListed } from "../supported-agents.js";

const source = readFileSync(new URL("../settings-surface.js", import.meta.url), "utf8");
const toolChoices = {
  agents: [
    { id: "codex", name: "Codex", is_custom: false, default_model: "gpt-6-astra", supports_fast_mode: true, supports_skip_permissions: true,
      session_modes: ["Normal", "Continue", "Resume"], models: [
        { value: "gpt-6-astra", label: "Astra", default_reasoning: "medium", reasoning_options: [{ value: "medium", label: "Medium" }, { value: "high", label: "High" }] },
        { value: "gpt-6-luna", label: "Luna", default_reasoning: "medium", reasoning_options: [{ value: "medium", label: "Medium" }] },
      ] },
    { id: "claude", name: "Claude Code", is_custom: false, default_model: "", default_reasoning: "auto", supports_fast_mode: true, supports_skip_permissions: true,
      session_modes: ["Normal", "Continue", "Resume"], models: [
        { value: "", label: "Default", default_reasoning: "auto", reasoning_options: [{ value: "auto", label: "Auto" }] },
        { value: "haiku", label: "Haiku", default_reasoning: null, reasoning_options: [] },
      ] },
    { id: "hermes", name: "Hermes Agent", is_custom: false, default_model: "", models: [], model_suggestions: ["fixture-model", "other-model"],
      session_modes: ["Normal"], supports_model_input: true },
    { id: "custom", name: "Configured custom", is_custom: true, models: [], session_modes: ["Normal"], supports_model_input: false },
  ], docker_services: ["dev", "worker"], default_docker_service: "dev",
};

function selectValue(control, value) {
  let option = [...control.options].find(option => option.value === value);
  if (!option) {
    option = control.ownerDocument.createElement("option");
    option.value = value;
    control.appendChild(option);
  }
  option.selected = true;
}
function load(name, bindings = {}) {
  if (name === "renderIssuesSettingsPanel") bindings = { ...bindings,
    settingsRow: load("settingsRow"), settingsSwitch: load("settingsSwitch"), projectCapacityNote: load("projectCapacityNote") };
  bindings = { AUTOMATIC_REPORTS_NOTE, setControlExplanation, ...bindings };
  const start = source.indexOf(`function ${name}(`);
  assert.notEqual(start, -1, `missing ${name}`);
  const open = source.indexOf("{", source.indexOf(")", start));
  let depth = 1, end = open + 1;
  while (depth && end < source.length) {
    if (source[end] === "{") depth++;
    if (source[end] === "}") depth--;
    end++;
  }
  return Function(...Object.keys(bindings), `return (${source.slice(start, end)})`)(...Object.values(bindings));
}

test("Settings entry points reuse the open settings, or remember the section for the one that opens", () => {
  const { document, CustomEvent } = parseHTML('<html><body><div id="normal"></div></body></html>');
  const normal = document.getElementById("normal");
  normal.dataset.settingsProjectRoot = "/A";
  normal.hidden = true;
  const selected = [], focused = [], pending = [];
  load("installSettingsOpenHandler", { switchSettingsTab: (body, target) => {
    assert.equal(body.hidden, false, "reveal the surface before focusing its section");
    selected.push([body.id, target]);
  } })({
    document, settingsWindowBodies: new Set([normal]), activeProjectTab: () => ({ project_root: "/A" }),
    focusOrSpawnPreset: (...args) => { focused.push(args); normal.hidden = false; },
    setPendingTarget: (...args) => pending.push(args),
  });
  const open = detail => document.dispatchEvent(new CustomEvent("settings:open", { detail }));
  open({ target: "pm" });
  open({ section: "issues" });
  assert.deepEqual(selected, [["normal", "pm"], ["normal", "issues"]]);
  assert.deepEqual(pending, []);
  normal.remove();
  open({ target: "pm" });
  assert.deepEqual(pending, [["pm", null]]);
  assert.deepEqual(focused.at(-1), ["settings", { surfaceOwner: null }]);
});

test("Reopening an existing Settings window on General reloads CLI update preferences", () => {
  const { document, CustomEvent } = parseHTML('<html><body><div id="settings"></div></body></html>');
  const body = document.getElementById("settings");
  body.dataset.settingsProjectRoot = "/A";
  const sent = [];
  load("installSettingsOpenHandler", { switchSettingsTab: () => {} })({
    document, settingsWindowBodies: new Set([body]), activeProjectTab: () => ({ project_root: "/A" }),
    focusOrSpawnPreset: () => {}, setPendingTarget: () => assert.fail("reuse the existing window"),
    send: message => sent.push(message),
  });
  document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "general" } }));
  assert.deepEqual(sent, [{ kind: "get_update_settings" }]);
});

test("PM auxiliary Settings scrolls its own content without scrolling app chrome", () => {
  const { document } = parseHTML('<div id="settings" data-surface-owner="pm"><div class="settings-body"><section class="settings-panel" data-settings-panel="project-manager"></section></div></div>');
  const body = document.getElementById("settings"), scroller = body.querySelector(".settings-body"), panel = body.querySelector("section");
  Object.defineProperty(scroller, "offsetTop", { value: 20 });
  Object.defineProperty(panel, "offsetTop", { value: 120 });
  panel.scrollIntoView = () => assert.fail("must not scroll the document or outer app chrome");
  let focused = false;
  panel.focus = options => { focused = options.preventScroll; };
  load("switchSettingsTab")(body, "project-manager", true);
  assert.equal(scroller.scrollTop, 100);
  assert.equal(focused, true);
});

test("Issues Settings sends existing project controls and offers no label choice", () => {
  const { document, Event } = parseHTML("<html><body><section></section></body></html>");
  const panel = document.querySelector("section"), sent = [];
  load("renderIssuesSettingsPanel")(panel, {
    project: { project_root: "/projects/A", name: "Project A" },
    status: { enabled: true, autonomous_mode: false, max_active_agents: 4,
      max_active_agents_override: 4 },
    send: message => sent.push(message),
    autonomyControl: { element: Object.assign(document.createElement("span"), { textContent: "Running" }) },
  });
  assert.match(panel.textContent, /Project settings.*Project A/);
  assert.deepEqual([...panel.querySelectorAll(".settings-row-title")].map(el => el.textContent),
    ["Project", "Autonomous", "At the same time"]);
  assert.equal(panel.firstElementChild.tagName, "H3", "project identity precedes settings groups");
  assert.equal(panel.querySelectorAll('[aria-label="Max active"]').length, 0, "capacity is managed outside Project settings");
  assert.equal(panel.querySelector('[aria-label="Max active mode"]'), null);
  assert.equal(panel.querySelector('[aria-label="Apply Max active"]'), null);
  assert.equal(panel.querySelector(".settings-issues-capacity"), null);
  // Issue #7728 AC-2: monitoring has no switch of its own; the project stop/start replaces it.
  assert.equal(panel.querySelector('[aria-label="Monitoring"]'), null);
  assert.match(panel.querySelector('[data-settings-launch-action="project-autonomy"] .settings-row-control > span').getAttribute("aria-description") || "", /Stopping halts new Issue assignments and the Project Manager patrol together/);
  const change = (name, value) => {
    const control = panel.querySelector(`[aria-label="${name}"]`);
    assert.ok(control, name);
    if (control.type === "checkbox") control.checked = value;
    else control.value = value;
    control.dispatchEvent(new Event("change"));
  };
  assert.doesNotMatch(panel.textContent, /label/i, "labels no longer choose which Issues start");
  change("Autonomous", true);
  assert.equal(panel.querySelector('[aria-label="Autonomous"]').checked, false, "wait for the confirmed server status");
  assert.deepEqual(sent.slice(-1), [
    { kind: "set_issue_monitor_autonomous_mode", enabled: true },
  ], "Settings owns independent controls connected to the same project model");
});

test("Settings launch controls retain their nodes and save once across status redraws", () => {
  const { document, Event } = parseHTML('<section data-settings-issues-controls></section>');
  const panel = document.querySelector("section"), sent = [];
  const render = load("renderIssuesSettingsPanel");
  const options = { project: { name: "A" }, status: { enabled: true }, send: message => sent.push(message) };
  render(panel, options);
  const launchControls = [...panel.querySelectorAll('[data-action="monitor-autonomous"]')];
  render(panel, { ...options, launchControls });
  assert.equal(panel.querySelector('[aria-label="Autonomous"]'), launchControls[0]);
  launchControls[0].checked = true;
  launchControls[0].dispatchEvent(new Event("change"));
  assert.deepEqual(sent, [{ kind: "set_issue_monitor_autonomous_mode", enabled: true }]);
});

test("Project settings never writes capacity when opened, remounted or updated", () => {
  const { document } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  const render = load("renderIssuesSettingsPanel");
  for (const [status, note] of [
    [{ max_active_agents_override: null }, "Not known yet."],
    [{ max_active_agents: 2, max_active_agents_override: 8 }, "Up to 2 things, the limit of this computer."],
    [{ agent_roster_capacity: 5, agent_roster_revision: 3, max_active_agents: 2 }, "Up to 2 things: the lower of 5 agents and this computer's limit of 2."],
    [{ agent_roster_capacity: 1, max_active_agents: 4 }, "Up to 1 thing: the lower of 1 agent and this computer's limit of 4."],
  ]) {
    render(panel, { project: { project_root: "/A" }, status, send: message => sent.push(message),
      launchControls: [...panel.querySelectorAll("[data-action]")] });
    assert.equal(panel.querySelectorAll('[aria-label^="Max active"], [aria-label="Apply Max active"], .settings-issues-capacity').length, 0);
    assert.equal(panel.querySelector("[data-project-capacity] .settings-help").textContent, note);
    assert.doesNotMatch(panel.textContent, /This project allocation|Measuring capacity|All projects on this machine/);
    assert.equal(panel.querySelectorAll('[data-action="monitor-autonomous"]').length, 1);
    assert.equal(panel.querySelectorAll('[data-action="monitor-toggle"]').length, 0);
  }
  assert.deepEqual(sent, []);
});

test("AC-6: Issues Settings exposes explanations for launch", t => {
  const { document } = parseHTML("<html><body><section></section></body></html>");
  const panel = document.querySelector("section"), sent = [];
  const explanations = bindControlExplanations({ document, root: panel, id: "settings-explanation" });
  t.after(() => explanations.dispose());
  load("renderIssuesSettingsPanel")(panel, { project: { project_root: "/A" },
    status: { max_active_agents: 4, max_active_agents_override: null }, send: message => sent.push(message) });
  for (const [name, meaning] of [
    ["Autonomous", /human approval.*without asking you.*Anyone can read them on GitHub.*never your text.*GH_TOKEN.*GitHub CLI.*unsent.*capacity/i],
  ]) {
    const control = panel.querySelector(`[aria-label="${name}"]`);
    assert.match(control.getAttribute("aria-description") || "", meaning, name);
    assert.equal(control.dataset.issueExplanation, control.getAttribute("aria-description"));
    assert.ok(control.dataset.issueExplanationKey, "status redraw can find the replacement control");
    if (!control.disabled) {
      control.dispatchEvent(new document.defaultView.Event("focusin", { bubbles: true }));
      assert.equal(document.getElementById("settings-explanation").textContent, control.getAttribute("aria-description"));
      assert.equal(explanations.visible, true);
      control.dispatchEvent(new document.defaultView.Event("focusout", { bubbles: true }));
    }
    control.dispatchEvent(new document.defaultView.Event("mouseover", { bubbles: true }));
    assert.equal(document.getElementById("settings-explanation").textContent, control.getAttribute("aria-description"));
    assert.equal(explanations.visible, true);
    control.dispatchEvent(new document.defaultView.Event("mouseout", { bubbles: true }));
  }
  const autonomous = panel.querySelector('[aria-label="Autonomous"]');
  autonomous.dispatchEvent(new document.defaultView.Event("focusin", { bubbles: true }));
  load("renderIssuesSettingsPanel")(panel, { project: { project_root: "/A" },
    status: { max_active_agents: 5, max_active_agents_override: null }, send: message => sent.push(message) });
  panel.dispatchEvent(new document.defaultView.Event("control-explanations:refresh"));
  assert.equal(explanations.visible, true, "a Settings redraw keeps a focused explanation readable");
  const replacement = panel.querySelector('[aria-label="Autonomous"]');
  assert.equal(replacement.getAttribute("aria-describedby"), "settings-explanation");
  assert.equal(document.getElementById("settings-explanation").textContent, replacement.getAttribute("aria-description"));
  assert.deepEqual(sent, [], "registering explanations does not change settings");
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

// Issue #4777 AC-CAND1: choosing which agent starts first moved to Agents, and
// which tool starts to Available execution environments.
test("Issues settings follow the server status and offer no launch candidates", async () => {
  const { document, Event } = parseHTML("<html><body><main></main></body></html>");
  const window = document.defaultView, sent = [];
  const frames = new Set(), flush = () => { for (const fn of [...frames]) { frames.delete(fn); fn(); } };
  const factory = Function("AUTOMATIC_REPORTS_NOTE", "NO_SUPPORTED_AGENTS", "createSupportedAgents", "supportedAgentMaintained", "supportedAgentsListed", "document", "window", "createInteractionGuard", "createUiStateStore", "setControlExplanation", "bindControlExplanations",
    "renderIndexSettingsPanel", "renderCustomAgentEnvEditor", "renderHookCenterPanel", "hookRepairUnavailableReason", "SETUP_REVIEW_STEPS", "firstRunSetupUrlPath", `${source.replace(/^import .*;\r?\n/gm, "").replace(/^export /gm, "")}\nreturn createSettingsSurface;`)(
    AUTOMATIC_REPORTS_NOTE, NO_SUPPORTED_AGENTS, createSupportedAgents, supportedAgentMaintained, supportedAgentsListed, document, window, createInteractionGuard, createUiStateStore, setControlExplanation, () => {}, () => {}, renderCustomAgentEnvEditor, renderHookCenterPanel, hookRepairUnavailableReason,
    SETUP_REVIEW_STEPS, firstRunSetupUrlPath);
  const surface = factory({ send: message => sent.push(message),
    scheduleFrame: fn => { frames.add(fn); return () => frames.delete(fn); },
    createNode(tag, className, text) { const node = document.createElement(tag); if (className) node.className = className; if (text) node.textContent = text; return node; },
    focusWindowLocally() {}, activeProjectTab: () => ({ project_root: "/A" }), focusOrSpawnPreset() {}, renderUsagePanel() {}, pmSettingsPanel: { mount() {} },
  });
  const body = document.querySelector("main");
  surface.renderSettingsWindow(body, { id: "settings" });
  surface.applyIssueSettingsStatus({ enabled: true, autonomous_mode: true }, "/A");
  flush();
  surface.applyIssueSettingsStatus({ enabled: false, autonomous_mode: false }, "/A");
  assert.equal(document.querySelector('[aria-label="Autonomous"]').checked, false);
  assert.equal(document.querySelector('[aria-label="Monitoring"]'), null);

  const issues = body.querySelector('[data-settings-panel="issues"]');
  assert.ok(issues.querySelector("[data-settings-environments]"), "the tools stay on this screen");
  assert.equal(body.querySelector("[data-settings-candidates], [data-profile-field]"), null);
  assert.doesNotMatch(issues.textContent, /candidate|Prefer for|Use registered profiles|Session mode/i);
  assert.deepEqual(sent.filter(message => /issue_monitor_profiles/.test(message.kind)), []);

  // A status that arrives while a field is edited waits until the field is left.
  const input = document.createElement("input");
  issues.querySelector("[data-settings-issues-controls]").append(input);
  Object.defineProperty(document, "activeElement", { value: input, configurable: true });
  surface.applyIssueSettingsStatus({ enabled: true, autonomous_mode: true }, "/A");
  assert.equal(body.dataset.issuesRenderDeferred, "true");
  assert.equal(input.isConnected, true);
  Object.defineProperty(document, "activeElement", { value: document.body, configurable: true });
  input.dispatchEvent(new Event("focusout", { bubbles: true }));
  await Promise.resolve();
  assert.equal(body.dataset.issuesRenderDeferred, undefined);
  assert.equal(document.querySelector('[aria-label="Autonomous"]').checked, true);
});

test("section-addressed Settings selects and focuses the requested project panel", () => {
  const { document, CustomEvent } = parseHTML('<html><body><div id="settings"><button class="settings-tab" data-settings-tab="issues"></button><section class="settings-panel" data-settings-panel="issues"></section></div></body></html>');
  const body = document.getElementById("settings");
  body.dataset.settingsProjectRoot = "/A";
  body.dataset.settingsWindowId = "settings-A";
  const unbound = body.cloneNode(true);
  delete unbound.dataset.settingsProjectRoot;
  document.body.prepend(unbound);
  const panel = body.querySelector("section");
  let selectedSection;
  body.addEventListener("settings:section-changed", event => { selectedSection = event.detail; });
  let focused = 0, scrollOptions, spawned = 0;
  panel.focus = () => focused++;
  panel.scrollIntoView = options => { scrollOptions = options; };
  const start = source.indexOf("export function switchSettingsTab");
  const end = source.indexOf("export function createSettingsSurface", start);
  const install = Function(`${source.slice(start, end).replaceAll("export ", "")}; return installSettingsOpenHandler;`)();
  install({ document, settingsWindowBodies: new Set([unbound, body]), activeProjectTab: () => ({ project_root: "/A" }), focusOrSpawnPreset: () => spawned++, setPendingTarget: () => assert.fail("existing window") });
  document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues", project_root: "/A" } }));
  assert.equal(body.querySelector("button").getAttribute("aria-selected"), "true");
  assert.equal(focused, 1);
  assert.deepEqual(scrollOptions, { block: "start" });
  assert.equal(spawned, 1);
  assert.deepEqual(selectedSection, { windowId: "settings-A", section: "issues" });
});

test("Settings contains execution settings without mounting the Issues Kanban", () => {
  assert.match(source, /\["issues", "This project"\]/);
  assert.doesNotMatch(source, /mountIssues\(windowData, issuesHost\)/);
  assert.match(source, /Auto-apply updates/);
  assert.match(source, /at least one open project.*Autonomous/);
  assert.match(source, /set_auto_apply_updates/);
  assert.doesNotMatch(source, /set_issue_monitor_auto_apply_updates/);
  assert.doesNotMatch(source, /style\.cssText\s*=/);
});

test("System update settings show saved and effective values and the blocking drain", () => {
  const { document } = parseHTML('<html><body><section></section></body></html>');
  const panel = document.querySelector("section");
  const render = load("renderUpdateSettingsStatus");
  render(panel, { auto_apply_updates: null, auto_apply_updates_effective: false,
    update_drain: { version: "9.120.0", blocking: [
      { kind: "active_pane", label: "Fix #4271", state: "Running" },
      { kind: "pending_acquire_claim", issue_number: 12 },
      { kind: "active_execution", worktree: "/work/issue-13" },
      { kind: "held_verification_lease", lease_id: "verification-14" },
    ] } });
  assert.match(panel.textContent, /Saved: Default \(Off\).*Effective: Off/);
  assert.match(panel.textContent, /Update 9\.120\.0 pending/);
  assert.equal(panel.querySelectorAll("li").length, 4);
  for (const expected of ["Fix #4271", "#12", "/work/issue-13", "verification-14"]) {
    assert.ok(panel.textContent.includes(expected), expected);
  }
  render(panel, { auto_apply_updates: true, auto_apply_updates_effective: true, update_drain: null });
  assert.match(panel.textContent, /Saved: On.*Effective: On.*No update pending/);
  assert.equal(panel.querySelectorAll("li").length, 0);
});

test("failed update preference save restores the last authoritative toggle value", () => {
  let state = { auto_apply_updates: true, auto_apply_updates_effective: true, loaded: true, drains: {} };
  const { document } = parseHTML('<input type="checkbox">');
  const toggle = document.querySelector("input");
  toggle.checked = false;
  const globalUpdateModel = { update(reducer) {
    state = reducer(state);
    toggle.checked = state.auto_apply_updates_effective;
  } };
  load("applyGlobalUpdateSettings", { globalUpdateModel })({ kind: "system_settings_error" });
  assert.equal(toggle.checked, true, "failed OFF must not look saved");
  assert.equal(state.auto_apply_updates, true);
  assert.match(readFileSync(new URL("../app.js", import.meta.url), "utf8"), /case "system_settings_error":\s*applyGlobalUpdateSettings\(event\)/);
});
