import { ultrafastUnavailableReason } from "../launch-controls.js";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { bindControlExplanations, setControlExplanation } from "../control-explanations.js";
import { createUiStateStore } from "../ui-state-store.js";
import { createInteractionGuard } from "../interaction-guard.js";
import { renderCustomAgentEnvEditor } from "../custom-agent-env-editor.js";
import * as uiContent from "../ui-content.js";
import { renderHookCenterPanel, hookRepairUnavailableReason } from "../hook-center-panel.js";
import { SETUP_REVIEW_STEPS, firstRunSetupUrlPath } from "../first-run-setup.js";
import { shortIdentifier } from "../time-format.js";

const source = readFileSync(new URL("../settings-surface.js", import.meta.url), "utf8");
const candidateChoices = {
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

const candidateMembers = ["codex", "claude", "hermes", "custom"].map(agent_id => ({
  member_id: `m-${agent_id}`, agent_member_id: `m-${agent_id}`, agent_id, name: agent_id, enabled: true,
}));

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
  bindings = { setControlExplanation, shortIdentifier, ultrafastUnavailableReason, createRepositoryLabelChip: uiContent.createRepositoryLabelChip, ...(name === "renderAgentsSettingsPanel" ? { renderMemberTuningControls: load("renderMemberTuningControls") } : {}), ...bindings };
  const start = source.indexOf(`function ${name}(`);
  assert.notEqual(start, -1, `missing ${name}`);
  const open = source.indexOf("{", source.indexOf(")", start));
  let depth = 1, end = open + 1;
  while (depth && end < source.length) {
    if (source[end] === "{") depth++;
    if (source[end] === "}") depth--;
    end++;
  }
  const loaded = Function(...Object.keys(bindings), `return (${source.slice(start, end)})`)(...Object.values(bindings));
  return name === "renderAgentsSettingsPanel" ? (panel, options) => loaded(panel, { availableMembers: candidateMembers, ...options }) : loaded;
}

test("Settings entry points reuse only the requested surface owner", () => {
  const { document, CustomEvent } = parseHTML('<html><body><div id="normal"></div><div id="pm"></div></body></html>');
  const normal = document.getElementById("normal"), pm = document.getElementById("pm");
  for (const body of [normal, pm]) {
    body.dataset.settingsProjectRoot = "/A";
    body.hidden = true;
  }
  pm.dataset.surfaceOwner = "pm";
  const selected = [], focused = [], pending = [];
  load("installSettingsOpenHandler", { switchSettingsTab: (body, target) => {
    assert.equal(body.hidden, false, "reveal the surface before focusing its section");
    selected.push([body.id, target]);
  } })({
    document, onOpenAgents: () => focused.push(["agents"]), settingsWindowBodies: new Set([normal, pm]), activeProjectTab: () => ({ project_root: "/A" }),
    focusOrSpawnPreset: (...args) => {
      focused.push(args);
      (args[1].surfaceOwner === "pm" ? pm : normal).hidden = false;
    }, setPendingTarget: (...args) => pending.push(args),
  });
  document.dispatchEvent(new CustomEvent("settings:open", { detail: { target: "project-manager", surface_owner: "pm" } }));
  document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } }));
  assert.deepEqual(selected, [["normal", "issues"]]);
  assert.deepEqual(focused, [["agents"], ["settings", { surfaceOwner: null }]]);
  pm.remove();
  document.dispatchEvent(new CustomEvent("settings:open", { detail: { target: "project-manager", surface_owner: "pm" } }));
  assert.deepEqual(pending, []);
  assert.deepEqual(focused.at(-1), ["agents"]);
});

test("Reopening an existing System Settings window reloads CLI update preferences", () => {
  const { document, CustomEvent } = parseHTML('<html><body><div id="settings"></div></body></html>');
  const body = document.getElementById("settings");
  body.dataset.settingsProjectRoot = "/A";
  const sent = [];
  load("installSettingsOpenHandler", { switchSettingsTab: () => {} })({
    document, settingsWindowBodies: new Set([body]), activeProjectTab: () => ({ project_root: "/A" }),
    focusOrSpawnPreset: () => {}, setPendingTarget: () => assert.fail("reuse the existing window"),
    send: message => sent.push(message),
  });
  document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "system" } }));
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

test("Issues Settings keeps labels and values together and sends existing project controls", () => {
  const { document, Event } = parseHTML("<html><body><section></section></body></html>");
  const panel = document.querySelector("section"), sent = [];
  load("renderIssuesSettingsPanel")(panel, {
    project: { project_root: "/projects/A", name: "Project A" },
    status: { enabled: true, autonomous_mode: false, max_active_agents: 4,
      max_active_agents_override: 4, terminal_queue_auto_refill: false,
      terminal_queue_auto_refill_limit: 3, allowed_labels: ["auto-merge"] },
    catalog: { loaded: true, labels: [{ name: "auto-merge", color: "008800" }, { name: "bug", color: "ff0000" }] },
    send: message => sent.push(message),
    autonomyControl: { element: Object.assign(document.createElement("span"), { textContent: "Running" }) },
  });
  assert.match(panel.textContent, /Project settings.*Project A/);
  assert.deepEqual([...panel.querySelectorAll("legend")].map(el => el.textContent), ["Launch control", "Refill", "Target"]);
  assert.equal(panel.firstElementChild.tagName, "H3", "project identity precedes settings groups");
  assert.equal(panel.querySelectorAll('[aria-label="Max active"]').length, 0, "capacity is managed outside Project settings");
  assert.equal(panel.querySelector('[aria-label="Max active mode"]'), null);
  assert.equal(panel.querySelector('[aria-label="Apply Max active"]'), null);
  assert.equal(panel.querySelector(".settings-issues-capacity"), null);
  assert.equal(panel.querySelector('[aria-label="Auto-refill"]').closest("fieldset").querySelector("legend").textContent, "Refill");
  assert.equal(panel.querySelector('[aria-label="Allowed labels"]').closest("fieldset").querySelector("legend").textContent, "Target");
  assert.deepEqual([...panel.querySelector("fieldset").querySelectorAll(".settings-field > :first-child")].map(el => el.textContent), ["Project", "Autonomous"]);
  // Issue #7728 AC-2: monitoring has no switch of its own; the project stop/start replaces it.
  assert.equal(panel.querySelector('[aria-label="Monitoring"]'), null);
  assert.match(panel.querySelector('[data-settings-launch-action="project-autonomy"] > span:last-child').getAttribute("aria-description") || "", /Stopping halts new Issue assignments and the Project Manager patrol together/);
  const change = (name, value) => {
    const control = panel.querySelector(`[aria-label="${name}"]`);
    assert.ok(control, name);
    if (control.type === "checkbox") control.checked = value;
    else control.value = value;
    control.dispatchEvent(new Event("change"));
  };
  change("Auto-refill", true);
  change("Refill limit", "5");
  assert.ok(!panel.querySelector('[aria-label="auto-merge"]'));
  change("bug", true);
  assert.deepEqual(sent, [
    { kind: "set_issue_monitor_auto_refill", enabled: true, limit: 3 },
    { kind: "set_issue_monitor_auto_refill", enabled: true, limit: 5 },
    { kind: "set_issue_monitor_allowed_labels", allowed_labels: ["bug"] },
  ]);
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
  const launchControls = [...panel.querySelectorAll('[data-action]')];
  render(panel, { ...options, launchControls });
  assert.equal(panel.querySelector('[aria-label="Autonomous"]'), launchControls[0]);
  launchControls[0].checked = true;
  launchControls[0].dispatchEvent(new Event("change"));
  assert.deepEqual(sent, [{ kind: "set_issue_monitor_autonomous_mode", enabled: true }]);
  const css = readFileSync(new URL("../styles/components.css", import.meta.url), "utf8");
  assert.match(css, /\[data-settings-issues-controls\] \.settings-field\s*\{[^}]*grid-template-columns:\s*140px minmax\(0, 1fr\)/);
});

test("Issue #6922: Refill limit displays the saved zero and confirmed default after enabling", () => {
  const { document } = parseHTML("<section></section>");
  const panel = document.querySelector("section");
  const render = load("renderIssuesSettingsPanel");
  const options = { project: { name: "A" }, send: () => {} };
  render(panel, { ...options, status: { terminal_queue_auto_refill:false } });
  assert.equal(panel.querySelector('[aria-label="Refill limit"]').value, "0", "missing saved fields use the stored default");
  render(panel, { ...options, status: { terminal_queue_auto_refill:false,terminal_queue_auto_refill_limit:0 } });
  assert.equal(panel.querySelector('[aria-label="Refill limit"]').value, "0");
  render(panel, { ...options, status: { terminal_queue_auto_refill:true,terminal_queue_auto_refill_limit:3 } });
  assert.equal(panel.querySelector('[aria-label="Refill limit"]').value, "3");
});

test("Project settings never writes capacity when opened, remounted or updated", () => {
  const { document } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  const render = load("renderIssuesSettingsPanel");
  for (const status of [
    { max_active_agents: 0, max_active_agents_override: null },
    { max_active_agents: 2, max_active_agents_override: 8 },
    { agent_roster_capacity: 5, agent_roster_revision: 3, max_active_agents: 2 },
  ]) {
    render(panel, { project: { project_root: "/A" }, status, send: message => sent.push(message),
      launchControls: [...panel.querySelectorAll("[data-action]")] });
    assert.equal(panel.querySelectorAll('[aria-label^="Max active"], [aria-label="Apply Max active"], .settings-issues-capacity').length, 0);
    assert.doesNotMatch(panel.textContent, /This project allocation|Measuring capacity|All projects on this machine/);
    assert.equal(panel.querySelectorAll('[data-action="monitor-autonomous"]').length, 1);
    assert.equal(panel.querySelectorAll('[data-action="monitor-toggle"]').length, 0);
  }
  assert.deepEqual(sent, []);
});

test("AC-6: Issues Settings exposes explanations for launch, refill and targeting", t => {
  const { document } = parseHTML("<html><body><section></section></body></html>");
  const panel = document.querySelector("section"), sent = [];
  const explanations = bindControlExplanations({ document, root: panel, id: "settings-explanation" });
  t.after(() => explanations.dispose());
  load("renderIssuesSettingsPanel")(panel, { project: { project_root: "/A" },
    status: { max_active_agents: 4, max_active_agents_override: null }, send: message => sent.push(message) });
  for (const [name, meaning] of [
    ["Autonomous", /human approval.*structured gwt feedback.*without.*dialog.*free text.*capacity.*GH_TOKEN.*GitHub CLI.*unsent/i],
    ["Auto-refill", /automatically.*queue/i], ["Refill limit", /0.*default limit of 3/i],
    ["Allowed labels", /matching issues/i],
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
  const refill = panel.querySelector('[aria-label="Auto-refill"]');
  refill.dispatchEvent(new document.defaultView.Event("focusin", { bubbles: true }));
  load("renderIssuesSettingsPanel")(panel, { project: { project_root: "/A" },
    status: { max_active_agents: 5, max_active_agents_override: null }, send: message => sent.push(message) });
  panel.dispatchEvent(new document.defaultView.Event("control-explanations:refresh"));
  assert.equal(explanations.visible, true, "a Settings redraw keeps a focused explanation readable");
  const replacement = panel.querySelector('[aria-label="Auto-refill"]');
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

test("Candidates preserve runtime choices and project isolation without editing implementation defaults", () => {
  const { document, Event } = parseHTML('<section id="a"></section><section id="b"></section>');
  const a = document.getElementById("a"), b = document.getElementById("b"), sent = [];
  const render = load("renderAgentsSettingsPanel");
  render(a, { profiles: [{ agent_member_id: "m-codex", agent_id: "codex", model: "retired", reasoning: "custom", runtime_target: "Docker", docker_service: "saved-service", prefer_for: ["type:fix"] }, { agent_member_id: "m-claude", agent_id: "claude" }], choices: candidateChoices, send: message => sent.push(message) });
  render(b, { profiles: [{ agent_member_id: "m-claude", agent_id: "claude" }], choices: candidateChoices, send: () => assert.fail("wrong project") });
  assert.equal(a.querySelector('[data-profile-field="model"]'), null);
  assert.equal(a.querySelector('[data-profile-field="reasoning"]'), null);
  const docker = a.querySelector('[data-profile-field="docker_service"]');
  assert.deepEqual([...docker.options].map(option => option.value), ["", "dev", "worker", "saved-service"]);
  selectValue(docker, "worker"); docker.dispatchEvent(new Event("change", { bubbles: true }));
  assert.equal(sent[0].profiles[0].docker_service, "worker");
  assert.deepEqual(sent[0].profiles[0].prefer_for, ["type:fix"]);
  assert.equal(Object.hasOwn(sent[0].profiles[0], "model"), false);
  assert.equal(Object.hasOwn(sent[0].profiles[0], "reasoning"), false);
  a.querySelector('[aria-label="Move down codex"]').click();
  assert.deepEqual(sent.at(-1).profiles.map(profile => profile.agent_id), ["claude", "codex"]);
  assert.match(a.textContent, /The first member in the list fixes the launch tool/);
  assert.equal(b.querySelector('[data-profile-field="agent_member_id"]').value, "m-claude");
});

test("candidate fields save exactly once on change, never on incomplete input", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  load("renderAgentsSettingsPanel")(panel, {
    profiles: [{ agent_member_id: "m-codex", agent_id: "codex", model: "gpt-6-astra" }], choices: candidateChoices,
    send: message => sent.push(message),
  });
  for (const input of panel.querySelectorAll('fieldset [data-profile-field]')) {
    if (input.disabled) continue;
    if (input.type === "checkbox") input.checked = !input.checked;
    else if (input.localName === "select") input.options[0].selected = true;
    else input.value = "new-value";
    const before = sent.length;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    assert.equal(sent.length, before, "typing does not persist partial values");
    input.dispatchEvent(new Event("change", { bubbles: true }));
    assert.equal(sent.length, before + 1, input.dataset.profileField);
    assert.equal(sent.at(-1).kind, "issue_monitor_profiles_set");
    input.dispatchEvent(new Event("blur"));
    assert.equal(sent.length, before + 1, "blur does not duplicate change");
  }
  assert.ok(sent.length >= 6, "enabled fields autosave");
  assert.equal(Boolean(panel.querySelector('[data-action="save-profiles"]')), false);
});

test("a correlated save reconciles untouched fields and preserves newer input", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section");
  load("renderAgentsSettingsPanel")(panel, {
    profiles: [{ agent_member_id: "m-codex", agent_id: "codex", docker_service: "old", windows_shell: "high", runtime_target: "Docker" }], choices: candidateChoices,
    send: () => { panel.dataset.pendingRequest = "7"; panel.dataset.saving = "true"; },
  });
  const model = panel.querySelector('[data-profile-field="docker_service"]');
  const reasoning = panel.querySelector('[data-profile-field="windows_shell"]');
  selectValue(model, "saved");
  model.dispatchEvent(new Event("change", { bubbles: true }));
  selectValue(reasoning, "unfinished");
  reasoning.dispatchEvent(new Event("input", { bubbles: true }));
  const reconcile = load("reconcileCandidateSave");
  reconcile(panel, { request_id: 6, profiles: [{ agent_member_id: "m-codex", agent_id: "codex", docker_service: "stale" }] });
  assert.equal(model.value, "saved", "stale ACK is ignored");
  reconcile(panel, { request_id: 7, profiles: [{ agent_member_id: "m-codex", agent_id: "codex", docker_service: "normalized", windows_shell: "high" }] });
  assert.equal(model.value, "normalized");
  assert.equal(reasoning.value, "unfinished");
  assert.equal(panel.dataset.dirty, "true");
  assert.equal(panel.dataset.saving, "false");
  selectValue(reasoning, "high");
  model.dispatchEvent(new Event("change", { bubbles: true }));
  reconcile(panel, { request_id: 7, profiles: [{ agent_member_id: "m-codex", agent_id: "codex", docker_service: "normalized", windows_shell: "high" }] });
  assert.equal(panel.dataset.dirty, "false");
  assert.match(panel.querySelector('[data-candidate-status]').textContent, /Saved candidates/);
});

test("a rejected autosave identifies the edited field and retains its value", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section");
  load("renderAgentsSettingsPanel")(panel, {
    profiles: [{ agent_member_id: "m-codex", agent_id: "codex", prefer_for: [] }, { agent_member_id: "m-claude", agent_id: "claude", prefer_for: [] }], choices: candidateChoices,
    send: () => { panel.dataset.pendingRequest = "1"; },
  });
  const input = panel.querySelector('[data-profile-field="prefer_for"]');
  input.value = "invalid";
  input.dispatchEvent(new Event("change", { bubbles: true }));
  load("renderCandidateSaveError")(panel, { request_id: 1, message: 'prefer_for entry "invalid" must match a supported tag' });
  assert.equal(input.value, "invalid");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.match(input.closest("label").nextElementSibling.textContent, /prefer_for entry "invalid"/);
  const model = panel.querySelector('[aria-label="Docker service claude"]');
  selectValue(model, "valid-model");
  model.dispatchEvent(new Event("change", { bubbles: true }));
  load("renderCandidateSaveError")(panel, { request_id: 1, message: 'prefer_for entry "invalid" must match a supported tag' });
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(model.hasAttribute("aria-invalid"), false);
});

test("structural saves wait for their correlated response before allowing row edits", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  load("renderAgentsSettingsPanel")(panel, {
    profiles: [{ agent_member_id: "m-claude", agent_id: "claude", model: "sonnet" }, { agent_member_id: "m-codex", agent_id: "codex", model: "gpt" }],
    send: message => { sent.push(message); panel.dataset.pendingRequest = "1"; },
  });
  panel.querySelector('[aria-label="Move up codex"]').click();
  const model = panel.querySelector('[aria-label="Docker service claude"]');
  assert.equal(model.disabled, true);
  model.dispatchEvent(new Event("change", { bubbles: true }));
  assert.equal(sent.length, 1);
  assert.equal(load("reconcileCandidateSave")(panel, { request_id: 1, profiles: sent[0].profiles }), true,
    "structural ACK requests an authoritative redraw");
});

test("Candidates follow the shared roster and retain dirty or focused controls", async () => {
  const { document, Event } = parseHTML("<html><body><main></main></body></html>");
  const window = document.defaultView, sent = [];
  const frames = new Set(), flush = () => { for (const fn of [...frames]) { frames.delete(fn); fn(); } };
  const rosterModel = createUiStateStore({ revision: null, members: [] }, { scheduleFrame: fn => { frames.add(fn); return () => frames.delete(fn); } });
  let activeTuning = 0, tuningRenders = 0;
  const tuningModel = createUiStateStore({ targets: {} }, { scheduleFrame: fn => { frames.add(fn); return () => frames.delete(fn); } });
  const subscribeTuning = tuningModel.subscribeFrame.bind(tuningModel);
  tuningModel.subscribeFrame = (selector, listener) => {
    activeTuning++; const unsubscribe = subscribeTuning(selector, value => { tuningRenders++; listener(value); }); let active = true;
    return () => { if (active) { active = false; activeTuning--; unsubscribe(); } };
  };
  const factory = Function("document", "window", "createInteractionGuard", "createUiStateStore", "setControlExplanation", "bindControlExplanations",
    "renderIndexSettingsPanel", "renderCustomAgentEnvEditor", "renderHookCenterPanel", "hookRepairUnavailableReason", "createRepositoryLabelChip", "SETUP_REVIEW_STEPS", "firstRunSetupUrlPath", `${source.replace(/^import .*;\r?\n/gm, "").replace(/^export /gm, "")}\nreturn createSettingsSurface;`)(
    document, window, createInteractionGuard, createUiStateStore, setControlExplanation, () => {}, () => {}, renderCustomAgentEnvEditor, renderHookCenterPanel, hookRepairUnavailableReason, uiContent.createRepositoryLabelChip,
    SETUP_REVIEW_STEPS, firstRunSetupUrlPath);
  const surface = factory({ send: message => sent.push(message), rosterModel, tuningController: { model: tuningModel },
    scheduleFrame: fn => { frames.add(fn); return () => frames.delete(fn); },
    createNode(tag, className, text) { const node = document.createElement(tag); if (className) node.className = className; if (text) node.textContent = text; return node; },
    focusWindowLocally() {}, activeProjectTab: () => ({ project_root: "/A" }), focusOrSpawnPreset() {}, renderUsagePanel() {}, pmSettingsPanel: { mount() {} },
    mountIssues(_windowData, host) { host.innerHTML = '<div class="issue-bridge-root"><div class="knowledge-monitor-bar"></div><div class="workspace-toolbar"></div><button data-action="monitor-settings"></button></div>'; },
  });
  surface.renderSettingsWindow(document.querySelector("main"), { id: "settings" });
  const limit = document.querySelector('[data-settings-panel="system"] [data-action="monitor-limit"]');
  const auto = document.querySelector('[data-action="monitor-limit-auto"]');
  assert.ok(limit.disabled && auto.disabled);
  const status = {agent_roster_capacity:2, max_active_agents:2, max_active_agents_override:8};
  surface.applyIssueSettingsStatus(status,"/A"); flush();
  assert.equal(limit.value,"8");
  limit.value="5";
  limit.dispatchEvent(new Event("input"));
  surface.applyIssueSettingsStatus(status,"/A"); flush();
  assert.equal(limit.value,"5");
  limit.dispatchEvent(new Event("change"));
  assert.deepEqual(sent.at(-1),{kind:"set_issue_monitor_max_active_agents",max_active_agents:5});
  assert.equal(limit.value,"8");
  auto.click();
  assert.deepEqual(sent.at(-1),{kind:"set_issue_monitor_max_active_agents",max_active_agents:null});
  assert.equal(auto.disabled,false);
  surface.applyIssueSettingsStatus({...status,max_active_agents_override:null},"/A"); flush();
  assert.equal(auto.disabled,true);
  assert.equal(limit.disabled,false);

  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [{ agent_member_id: "m-claude", agent_id: "claude" }], choices: candidateChoices });
  const panel = document.querySelector("[data-settings-candidates]");
  assert.equal(panel.querySelector('[data-profile-field="new"]').disabled, true);
  assert.equal(typeof surface.refreshProfilesAfterRoster, "function");
  const readCount = () => sent.filter(message => message.kind === "get_issue_monitor_profiles").length;
  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [{ agent_id: "claude" }], choices: candidateChoices });
  rosterModel.update(() => ({ project_key: "p", revision: 1, members: candidateMembers }));
  const beforeAck = readCount();
  surface.refreshProfilesAfterRoster({ project_key: "other", revision: 1 });
  assert.equal(readCount(), beforeAck, "another project's ACK cannot authorize reads");
  surface.refreshProfilesAfterRoster({ project_key: "p", revision: 1 });
  assert.equal(readCount(), beforeAck + 1);
  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [{ agent_id: "claude" }], choices: candidateChoices });
  assert.equal(readCount(), beforeAck + 1, "a stale unbound response cannot create a retry loop");
  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [{ agent_member_id: "m-claude", agent_id: "claude" }], choices: candidateChoices });
  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [{ agent_id: "claude" }], choices: candidateChoices });
  assert.equal(readCount(), beforeAck + 2, "an unbound reply arriving after the ACK uses the same readback path");
  surface.refreshProfilesAfterRoster({ project_key: "p", revision: 1 });
  assert.equal(readCount(), beforeAck + 3, "a completed profile-only migration authorizes readback without a roster revision change");
  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [], choices: candidateChoices });
  surface.refreshProfilesAfterRoster({ project_key: "p", revision: 1 });
  assert.equal(readCount(), beforeAck + 3, "an empty saved pool is complete and does not request another read");
  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [{ agent_member_id: "m-claude", agent_id: "claude" }], choices: candidateChoices });
  flush();
  assert.equal(panel.querySelector('[data-profile-field="new"]').disabled, false);
  assert.deepEqual([...panel.querySelector('[data-profile-field="new"]').options].map(option => option.value), ["", "m-codex", "m-hermes", "m-custom"]);
  const model = panel.querySelector('[data-profile-field="docker_service"]'); selectValue(model, "draft"); model.dispatchEvent(new Event("input", { bubbles: true }));
  rosterModel.update(state => ({ revision: 2, members: state.members.map(member => ({ ...member, name: `New ${member.name}` })) })); flush();
  assert.ok(panel.querySelector('[data-profile-field="docker_service"]') === model);
  assert.equal(model.value, "draft");
  surface.applyIssueSettingsStatus({ enabled: true, autonomous_mode: true }, "/A");
  surface.applySettingsRepositoryLabels({ project_root: "/A", loaded: true, labels: [{ name: "bug", color: "d73a4a" }] });
  flush();
  const labels = document.querySelector('[aria-label="bug"]');
  labels.checked = true;
  Object.defineProperty(document, "activeElement", { value: labels, configurable: true });
  surface.applyIssueSettingsStatus({ enabled: false, autonomous_mode: false }, "/A");
  assert.equal(document.querySelector('[aria-label="bug"]').checked, false, "server status replaces an unconfirmed selection");
  assert.equal(document.querySelector('[aria-label="Autonomous"]').checked, false);
  assert.equal(document.querySelector('[aria-label="Monitoring"]'), null);
  const rosterReads = () => sent.filter(message => message.kind === "agent_roster");
  const beforeProfileAck = rosterReads().length;
  const ack = { project_root: "/A", request_id: 701, profiles: [{ agent_member_id: "m-claude", agent_id: "claude" }], choices: candidateChoices };
  surface.applyIssueMonitorProfiles(ack);
  surface.applyIssueMonitorProfiles({ ...ack, request_id: undefined });
  assert.equal(rosterReads().length, beforeProfileAck, "profile receivers only commit state, including same-frame readback");
  flush();
  assert.deepEqual(rosterReads().slice(beforeProfileAck), [{ kind: "agent_roster", action: { kind: "read" }, expected_revision: null }]);
  surface.applyIssueMonitorProfiles(ack); flush();
  assert.equal(rosterReads().length, beforeProfileAck + 1, "a replayed ACK cannot refresh the same save twice");
  surface.applyIssueMonitorProfiles({ ...ack, project_root: "/B", request_id: 702 });
  surface.applyIssueMonitorProfilesError({ project_root: "/A", request_id: 703, message: "save rejected" }); flush();
  assert.equal(rosterReads().length, beforeProfileAck + 1, "unrelated roots and failed writes cannot request a roster read");

  Object.defineProperty(document, "activeElement", { value: document.body, configurable: true });
  panel.dataset.dirty = "false";
  surface.applyIssueMonitorProfiles({ project_root: "/A", profiles: [
    { agent_member_id: "m-claude", agent_id: "claude" },
    { agent_member_id: "m-codex", agent_id: "codex" },
  ], choices: candidateChoices }); flush();
  const input = panel.querySelector('[data-profile-field="docker_service"]');
  Object.defineProperty(document, "activeElement", { value: input, configurable: true });
  surface.applyIssueSettingsStatus({ enabled: false, autonomous_mode: false }, "/A"); flush();
  const body = panel.closest("[data-settings-project-root]");
  assert.equal(body.dataset.issuesRenderDeferred, "true");
  const move = panel.querySelector('fieldset[data-agent-id="claude"] [data-action="down"]');
  Object.defineProperty(document, "activeElement", { value: document.body, configurable: true });
  const focusout = new Event("focusout", { bubbles: true });
  Object.assign(focusout, { relatedTarget: move });
  input.dispatchEvent(focusout);
  await Promise.resolve();
  assert.equal(move.isConnected, true, "focusout must preserve the button until its native click");
  Object.defineProperty(document, "activeElement", { value: move, configurable: true });
  surface.applyIssueSettingsStatus({ enabled: false, autonomous_mode: false }, "/A"); flush();
  assert.equal(move.isConnected, true, "status must preserve the now-focused button");
  const writes = () => sent.filter(message => message.kind === "issue_monitor_profiles_set");
  const beforeMove = writes().length;
  move.click();
  assert.equal(writes().length, beforeMove + 1);
  assert.deepEqual(writes().at(-1).profiles.map(profile => profile.agent_id), ["codex", "claude"]);
  Object.defineProperty(document, "activeElement", { value: document.body, configurable: true });
  const liveSubscriptions = activeTuning;
  assert.ok(liveSubscriptions > 0);
  surface.renderSettingsWindow(body, { id: "settings" });
  assert.equal(activeTuning, liveSubscriptions, "rebuild releases subscriptions of removed panels");
  body.dataset.issuesRenderDeferred = "true";
  body.querySelector('[data-profile-field="prefer_for"]').dispatchEvent(new Event("focusout", { bubbles: true }));
  surface.disposeSettingsBody(body); body.remove(); await Promise.resolve(); flush();
  assert.equal(activeTuning, 0, "close releases all candidate tuning subscriptions");
  const afterClose = tuningRenders; tuningModel.update(() => ({ targets: {} })); flush();
  assert.equal(tuningRenders, afterClose, "removed panels no longer render on tuning updates");
  const reopened = document.createElement("main"); document.body.append(reopened);
  surface.renderSettingsWindow(reopened, { id: "settings-reopened" });
  assert.equal(activeTuning, liveSubscriptions, "reopen retains only the live panels");
  reopened.remove(); surface.renderAgentBackendsPanelInAllSettingsWindows();
  assert.equal(activeTuning, 0, "detached-body purge also releases tuning subscriptions");
  document.body.append(reopened); surface.renderSettingsWindow(reopened, { id: "settings-reopened-again" });
  assert.equal(activeTuning, liveSubscriptions);
  surface.disposeSettingsBody(reopened); reopened.remove();
  assert.equal(activeTuning, 0);
});

test("Candidates disable addition with an accessible reason when the catalog is exhausted", () => {
  const { document } = parseHTML("<section></section>");
  const panel = document.querySelector("section");
  load("renderAgentsSettingsPanel")(panel, {
    profiles: [{ agent_member_id: "m-codex", agent_id: "Codex" }], availableMembers: [candidateMembers[0]],
    send: () => assert.fail("no available candidate"),
  });
  assert.equal(panel.querySelector('[data-action="add-candidate"]').disabled, true);
  assert.match(panel.querySelector('[data-candidate-status]').textContent, /All registered members.*candidate pool/);
});

test("Use registered profiles repairs stale fixed tools without changing the pool order", () => {
  const { document } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  const render = load("renderAgentsSettingsPanel");
  const profiles = [
    { agent_member_id: "m-claude", agent_id: "codex", codex_speed: "ultrafast", prefer_for: ["label:bug"],
      model: "codex-only", reasoning: "high", version: "0.1.0", session_mode: "Continue", fast_mode: true,
      runtime_target: "Docker", docker_service: "worker" },
    { agent_member_id: "m-codex", agent_id: "Codex", codex_speed: "fast" },
  ];
  const options = { profiles, choices: candidateChoices, send: message => sent.push(message) };
  render(panel, options);
  assert.deepEqual(sent, [], "loading stale settings does not write them");
  const repair = panel.querySelector('button[aria-label="Use registered profiles"]');
  assert.ok(repair);
  repair.click();
  assert.equal(repair.disabled, true);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, "issue_monitor_profiles_set");
  assert.deepEqual(sent[0].profiles.map(({ agent_member_id, agent_id, codex_speed }) =>
    [agent_member_id, agent_id, codex_speed]), [["m-claude", "claude", "off"], ["m-codex", "codex", "fast"]]);
  const { model, reasoning, version, session_mode, fast_mode, prefer_for, runtime_target, docker_service } = sent[0].profiles[0];
  assert.deepEqual({ model, reasoning, version, session_mode, fast_mode, prefer_for, runtime_target, docker_service }, {
    model: null, reasoning: null, version: null, session_mode: "Normal", fast_mode: false,
    prefer_for: ["label:bug"], runtime_target: "Docker", docker_service: "worker",
  });

  render(panel, { ...options, profiles: sent[0].profiles });
  assert.equal(panel.querySelector('[data-action="repair-candidates"]'), null);
  const unavailable = candidateMembers.map(member => member.agent_id === "claude" ? { ...member, is_pm: true } : member);
  render(panel, { ...options, availableMembers: unavailable });
  assert.equal(panel.querySelector('[data-action="repair-candidates"]'), null);
});

test("Issue #4777 a candidate's Fast mode is saved as the speed its own tool launches with", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  const render = load("renderAgentsSettingsPanel");
  const show = profile => render(panel, { profiles: [profile], choices: candidateChoices, send: message => sent.push(message) });
  const input = key => panel.querySelector(`[data-profile-field="${key}"]`);
  const change = target => target.dispatchEvent(new Event("change", { bubbles: true }));
  const saved = () => { const { codex_speed, fast_mode } = sent.at(-1).profiles[0]; return { codex_speed, fast_mode }; };

  show({ agent_member_id: "m-codex", agent_id: "codex", codex_speed: "off", fast_mode: false });
  input("fast_mode").checked = true; change(input("fast_mode"));
  assert.deepEqual(saved(), { codex_speed: "fast", fast_mode: false }, "Codex launches from codex_speed");

  show({ agent_member_id: "m-codex", agent_id: "codex", codex_speed: "ultrafast", fast_mode: false });
  assert.equal(input("fast_mode").checked, true, "a faster saved speed is not shown as off");
  change(input("prefer_for"));
  assert.deepEqual(saved(), { codex_speed: "ultrafast", fast_mode: false }, "another edit keeps Ultrafast");

  selectValue(input("agent_member_id"), "m-claude"); change(input("agent_member_id"));
  assert.equal(sent.at(-1).profiles[0].agent_id, "claude");
  const switched = sent.at(-1).profiles[0];
  assert.deepEqual([Object.hasOwn(switched, "codex_speed"), Object.hasOwn(switched, "fast_mode")], [false, false],
    "another member starts from its own saved speed, not the previous one");
  input("fast_mode").checked = true; change(input("fast_mode"));
  assert.deepEqual(saved(), { codex_speed: "off", fast_mode: true }, "a choice made for the new member is saved");

  show({ agent_member_id: "m-claude", agent_id: "claude", codex_speed: "off", fast_mode: false });
  input("fast_mode").checked = true; change(input("fast_mode"));
  assert.deepEqual(saved(), { codex_speed: "off", fast_mode: true });
});

test("a rejected candidate save shows its reason inline and preserves the draft", () => {
  const { document } = parseHTML('<div id="settings"><section data-settings-candidates data-saving="true" data-dirty="true" data-pending-request="1"><input value="draft model"><p data-candidate-status></p></section></div>');
  const body = document.getElementById("settings");
  body.dataset.settingsProjectRoot = "/A";
  const apply = load("renderCandidateSaveError");
  const panel = body.querySelector("section");
  apply(panel, { request_id: 2, message: "Unrelated save rejected" });
  assert.equal(panel.dataset.saving, "true", "a stale failure must not cancel this save");
  panel.dataset.saving = "false"; // Editing while the save is in flight keeps the pending request.
  apply(panel, { request_id: 1, message: "Candidate save rejected" });
  assert.equal(panel.dataset.saving, "false");
  assert.equal(panel.dataset.dirty, "true");
  assert.equal(panel.querySelector("input").value, "draft model");
  assert.equal(panel.querySelector('[role="alert"]').textContent, "Candidate save rejected");
  assert.match(readFileSync(new URL("../app.js", import.meta.url), "utf8"), /case "issue_monitor_profiles_write_failed":\s*applyIssueMonitorProfilesError\(event\)/);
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
  assert.match(source, /buildSettingsTab\("issues", "Issues execution settings"/);
  assert.doesNotMatch(source, /mountIssues\(windowData, issuesHost\)/);
  assert.match(source, /aria-orientation.*vertical/);
  assert.match(source, /Application settings/);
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


test("Agents Settings binds registered members and keeps tool choices fixed", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  const availableMembers = [
    { member_id: "a", name: "Aster", agent_id: "codex", enabled: true },
    { member_id: "b", name: "Birch", agent_id: "codex", enabled: true },
    { member_id: "c", name: "Cedar", agent_id: "claude", enabled: true },
  ];
  load("renderAgentsSettingsPanel")(panel, { availableMembers, choices: candidateChoices,
    profiles: [{ agent_member_id: "a", agent_id: "codex", model: "gpt-6-astra", reasoning: "high" }],
    send: message => sent.push(message) });
  const member = panel.querySelector('[data-profile-field="agent_member_id"]');
  assert.ok(member, "Agent selects registered member identity");
  assert.deepEqual([...member.options].map(option => option.value), ["a", "b", "c"]);
  assert.equal(panel.querySelector('[data-profile-field="agent_id"]'), null, "tool is not editable");
  assert.equal(panel.querySelector('[data-profile-tool]').textContent, "Codex");
  selectValue(member, "b"); member.dispatchEvent(new Event("change", { bubbles: true }));
  assert.equal(panel.querySelector("legend").textContent, "1. Birch");
  assert.equal(member.getAttribute("aria-label"), "Agent Birch");
  assert.ok(panel.querySelector('[aria-label="Docker service Birch"]'));
  assert.equal(panel.querySelector('[aria-label="Move up Birch"]').textContent, "Move up Birch");
  assert.ok(panel.querySelector('[aria-label="Remove Birch"]'));

  assert.deepEqual(sent.at(-1).profiles[0], { agent_member_id: "b", agent_id: "codex", docker_service: null, docker_lifecycle_intent: "Connect", prefer_for: [], session_mode: "Normal", runtime_target: "Host", runtime_inherit: false, windows_shell: null, skip_permissions: false });
  selectValue(member, "c"); member.dispatchEvent(new Event("change", { bubbles: true }));
  assert.equal(sent.at(-1).profiles[0].agent_id, "claude");
  assert.equal(Object.hasOwn(sent.at(-1).profiles[0], "model"), false);
  assert.equal(Object.hasOwn(sent.at(-1).profiles[0], "reasoning"), false);
  assert.equal(panel.querySelector('[data-profile-tool]').textContent, "Claude Code");
  const add = panel.querySelector('[data-profile-field="new"]');
  selectValue(add, "a"); panel.querySelector('[data-action="add-candidate"]').click();
  assert.deepEqual(sent.at(-1).profiles.map(profile => profile.agent_member_id), ["c", "a"]);
  assert.equal(sent.at(-1).profiles[1].agent_id, "codex");
});

test("Agents Settings preserves unavailable and legacy members without provider substitution", () => {
  const { document } = parseHTML("<section></section>");
  const panel = document.querySelector("section");
  load("renderAgentsSettingsPanel")(panel, { choices: candidateChoices,
    availableMembers: [{ member_id: "rest", name: "Legacy member", agent_id: "codex", enabled: false }],
    profiles: [{ agent_member_id: "rest", agent_id: "codex" }, { agent_member_id: "missing", agent_id: "claude", model: "saved-model" }],
    send: () => assert.fail("rendering must not substitute a member") });
  assert.match(panel.querySelector('[data-agent-member-id="rest"]').textContent, /Legacy member/);
  assert.doesNotMatch(panel.querySelector('[data-agent-member-id="rest"]').textContent, /Resting/);
  assert.match(panel.querySelector('[data-agent-member-id="missing"]').textContent, /unavailable/i);
  assert.equal(panel.querySelector('[data-agent-member-id="missing"] [data-profile-field="agent_member_id"]').value, "missing");
  assert.equal(panel.querySelector('[data-agent-member-id="missing"] [data-member-tuning-field="model"]').disabled, true);
});

test("Issue #7729 AC-4: a candidate names Inherit, Host or Docker, its service and its lifecycle", () => {
  const { document, Event } = parseHTML('<section id="docker"></section><section id="plain"></section>');
  const panel = document.getElementById("docker"), plain = document.getElementById("plain"), sent = [];
  const render = load("renderAgentsSettingsPanel");
  const change = (control, value) => { selectValue(control, value); control.dispatchEvent(new Event("change", { bubbles: true })); };
  render(panel, { profiles: [{ agent_member_id: "m-codex", agent_id: "codex", runtime_target: "Docker", docker_service: "worker", docker_lifecycle_intent: "Restart" }],
    choices: candidateChoices, send: message => sent.push(message) });
  const runtime = panel.querySelector('[data-profile-field="runtime_target"]');
  assert.equal(runtime.getAttribute("aria-label"), "Runs on codex");
  assert.deepEqual([...runtime.options].map(option => [option.value, option.textContent]),
    [["Inherit", "Inherit (this project's last launch)"], ["Host", "Host"], ["Docker", "Docker"]]);
  assert.equal(runtime.value, "Docker");
  const service = panel.querySelector('[data-profile-field="docker_service"]');
  const lifecycle = panel.querySelector('[data-profile-field="docker_lifecycle_intent"]');
  assert.deepEqual([...lifecycle.options].map(option => [option.value, option.textContent]), [
    ["Connect", "Connect only"], ["Start", "Start then launch"], ["Restart", "Restart then launch"],
    ["Recreate", "Recreate then launch"], ["CreateAndStart", "Create and start then launch"],
  ]);
  assert.equal(lifecycle.value, "Restart");
  assert.equal(service.closest("label").hidden, false);
  assert.equal(lifecycle.closest("label").hidden, false);

  change(lifecycle, "Recreate");
  assert.deepEqual([sent.at(-1).profiles[0].runtime_target, sent.at(-1).profiles[0].runtime_inherit,
    sent.at(-1).profiles[0].docker_service, sent.at(-1).profiles[0].docker_lifecycle_intent], ["Docker", false, "worker", "Recreate"]);

  change(runtime, "Inherit");
  assert.equal(sent.at(-1).profiles[0].runtime_inherit, true);
  assert.equal(sent.at(-1).profiles[0].runtime_target, "Docker", "the place it last named is kept for the day it stops inheriting");
  assert.equal(service.closest("label").hidden, true, "an inheriting candidate names no service");
  assert.equal(lifecycle.closest("label").hidden, true);
  assert.match(panel.querySelector("[data-profile-runtime-note]").textContent, /where this project's last launch ran/);

  // Item 197 (1): without a Docker setup, Docker is not offered at all.
  render(plain, { profiles: [{ agent_member_id: "m-codex", agent_id: "codex", runtime_inherit: true, runtime_target: "Host" },
    { agent_member_id: "m-claude", agent_id: "claude", runtime_target: "Docker", docker_service: "gone" }],
    choices: { ...candidateChoices, docker_services: [], default_docker_service: null }, send: message => sent.push(message) });
  const [inherit, saved] = plain.querySelectorAll('[data-profile-field="runtime_target"]');
  assert.deepEqual([...inherit.options].map(option => option.value), ["Inherit", "Host"]);
  assert.equal(inherit.value, "Inherit");
  assert.equal(plain.querySelector('[data-profile-field="docker_service"]').closest("label").hidden, true);
  // Item 197 (2): a saved Docker choice is shown as saved, and the fallback is named.
  assert.deepEqual([...saved.options].map(option => option.value), ["Inherit", "Host", "Docker"]);
  assert.equal(saved.value, "Docker");
  assert.match(plain.querySelectorAll("[data-profile-runtime-note]")[1].textContent, /no Docker setup.*host/i);
});

test("candidate vector omits implementation tuning even when inherited from its saved profile", () => {
  const { document, Event } = parseHTML('<section></section>');
  const panel = document.querySelector('section'), sent = [];
  load('renderAgentsSettingsPanel')(panel, { profiles: [{ agent_member_id: 'm-codex', agent_id: 'codex', model: 'saved', reasoning: 'custom' }], choices: candidateChoices, send: value => sent.push(value) });
  const runtime = panel.querySelector('[data-profile-field="runtime_target"]');
  selectValue(runtime, 'Docker'); runtime.dispatchEvent(new Event('change', { bubbles: true }));
  assert.equal(Object.hasOwn(sent[0].profiles[0], 'model'), false);
  assert.equal(Object.hasOwn(sent[0].profiles[0], 'reasoning'), false);
});

test("shared member tuning preserves custom values and target revision without candidate writes", () => {
  const { document, Event } = parseHTML('<section></section>');
  const panel = document.querySelector('section'), edits = [];
  const target = { canonical: { role: 'implementation', member_id: 'm', agent_id: 'claude', revision: 'exact-token' }, draft: { agent_id: 'claude', model: 'opusplan', reasoning: 'custom-effort' }, status: 'saved' };
  load('renderMemberTuningControls')(panel, { target, choices: candidateChoices.agents, onEdit: (...args) => edits.push(args) });
  const model = panel.querySelector('[data-member-tuning-field="model"]');
  assert.equal(model.value, 'opusplan');
  assert.ok(model.parentElement.querySelector('datalist option[value=haiku]'), 'roster tuning choices use the shared list projection');
  assert.equal(model.parentElement.querySelector('datalist option[value=haiku]').label, 'Haiku');
  assert.equal(panel.querySelector('[data-member-tuning-field="reasoning"]').value, 'custom-effort');
  assert.equal(panel.querySelector('[data-member-tuning-field="agent_id"]').disabled, false);
  model.value = 'unlisted'; model.dispatchEvent(new Event('input'));
  assert.deepEqual(edits[0], [{ model: 'unlisted' }, { composing: false }]);
  assert.equal(panel.querySelector('[data-profile-field]'), null);
  // Issue #8515: the revision is shortened; the exact token stays on hover.
  assert.equal(panel.querySelector('[data-member-tuning-revision]').title, 'exact-token');
  assert.doesNotMatch(panel.textContent, /exact-token/);
});

test("implementation execution controls preserve inheritance and offer only supported permission skipping", () => {
  const { document, Event } = parseHTML('<section></section>');
  const panel = document.querySelector('section'), edits = [], navigations = [], commands = [];
  document.addEventListener('settings:open', event => navigations.push(event.detail));
  document.addEventListener('op:command', event => commands.push(event.detail));
  const target = { canonical: { role: 'implementation', member_id: 'm', revision: 'r1' },
    draft: { agent_id: 'codex', model: null, reasoning: null, runtime_target: null, skip_permissions: null }, status: 'saved' };
  const render = () => load('renderMemberTuningControls')(panel, { target, choices: candidateChoices, onEdit: patch => edits.push(patch) });
  render();
  const tool = panel.querySelector('[data-member-tuning-field="agent_id"]');
  const runtime = panel.querySelector('[data-member-tuning-field="runtime_target"]');
  const permissions = panel.querySelector('[data-member-tuning-field="skip_permissions"]');
  assert.equal(tool.tagName, 'SELECT'); assert.equal(tool.disabled, false);
  assert.deepEqual([...tool.options].map(option => option.value), candidateChoices.agents.map(agent => agent.id));
  assert.equal(runtime.value, ''); assert.equal(permissions.value, '');
  // #4777: with a tool that can skip prompts, work on an Issue never waits at one.
  assert.equal(panel.querySelector('[data-permissions-support]').textContent,
    'A new session that starts undelivered work on an Issue runs without permission prompts, whatever Permissions says.');
  // The rest of the panel must hold for every tool, so it promises no prompt-free start.
  assert.doesNotMatch(panel.textContent, /prompt-free/);
  selectValue(runtime, 'Docker'); runtime.dispatchEvent(new Event('change'));
  selectValue(permissions, 'false'); permissions.dispatchEvent(new Event('change'));
  selectValue(tool, 'claude'); tool.dispatchEvent(new Event('change'));
  assert.deepEqual(edits, [{ runtime_target: 'Docker' }, { skip_permissions: false }, { agent_id: 'claude' }]);
  target.draft = { ...target.draft, agent_id: 'custom', runtime_target: 'Docker', skip_permissions: true }; render();
  assert.equal(panel.querySelector('[data-member-tuning-field="runtime_target"]'), runtime);
  assert.equal([...permissions.options].find(option => option.value === 'true').disabled, true);
  assert.equal(permissions.disabled, false, 'inherit and require remain available to clear unsupported skipping');
  assert.match(panel.querySelector('[data-permissions-support]').textContent, /does not support/i);
  // #4777: a tool that cannot skip prompts is refused for work on an Issue, so
  // the guidance must not offer another Permissions choice as a way around it.
  const support = panel.querySelector('[data-permissions-support]');
  assert.match(support.textContent, /a new session cannot start undelivered work on an Issue with it/);
  assert.doesNotMatch(support.textContent, /Use inherited settings|require prompts/);
  assert.doesNotMatch(panel.textContent, /Work on an Issue always starts/);
  selectValue(permissions, 'true'); permissions.dispatchEvent(new Event('change'));
  assert.equal(edits.length, 3, 'unsupported synthetic selection is refused');
  selectValue(permissions, ''); permissions.dispatchEvent(new Event('change'));
  assert.deepEqual(edits.at(-1), { skip_permissions: null });
  const model = panel.querySelector('[data-member-tuning-field="model"]');
  model.dispatchEvent(new Event('compositionstart')); edits.length = 0;
  selectValue(tool, 'claude'); tool.dispatchEvent(new Event('change'));
  model.dispatchEvent(new Event('compositionend'));
  assert.deepEqual(edits, [{ agent_id: 'claude' }], 'a provider change retires the previous model composition');
  panel.querySelector('[data-action="manage-tools"]').click();
  assert.deepEqual(navigations, [{ target: 'supported-agents' }]);
  const signIn = panel.querySelector('[data-action="sign-in-shell"]');
  assert.ok(signIn, 'member settings provide the existing shell route for native sign-in');
  signIn.click();
  assert.deepEqual(commands, [{ id: 'spawn-shell' }]);
  assert.deepEqual(edits, [{ agent_id: 'claude' }], 'navigation never changes settings or sends a command');
  panel.remove(); signIn.click();
  assert.equal(commands.length, 1, 'a detached editor cannot open a shell');
});

test("Codex shared tuning keeps catalog order without treating unlisted models as unsupported", () => {
  const { document, Event } = parseHTML('<section></section>');
  const panel = document.querySelector('section'), edits = [];
  const target = { canonical: { role: 'implementation', member_id: 'm-codex', agent_id: 'codex', revision: 'core-token' },
    draft: { agent_id: 'codex', model: 'retired-model', reasoning: 'high' }, status: 'saved' };
  const render = () => load('renderMemberTuningControls')(panel, { target, choices: candidateChoices.agents,
    onEdit: (...args) => edits.push(args) });
  render();
  const model = panel.querySelector('[data-member-tuning-field="model"]');
  assert.deepEqual([...model.parentElement.querySelectorAll('datalist option')].map(option => ({ value: option.value, label: option.label })),
    candidateChoices.agents[0].models.map(({ value, label }) => ({ value, label })));
  assert.equal(model.value, 'retired-model');
  const notice = panel.querySelector('[data-model-unavailable]');
  assert.equal(notice.hidden, false);
  assert.equal(notice.textContent,
    'Model retired-model is not listed in the current Codex catalog. Your value is kept and not replaced; an unlisted model may still be supported.');
  assert.deepEqual(edits, [], 'catalog refresh must not replace a saved model');
  model.value = 'gpt-6-luna'; model.dispatchEvent(new Event('input'));
  assert.deepEqual(edits, [[{ model: 'gpt-6-luna' }, { composing: false }]], 'edits keep the model id, not its display label');
  target.draft.model = 'gpt-6-luna'; render();
  assert.equal(notice.hidden, true, 'choosing a listed model clears the notice');
});

test("Codex shared tuning warns about a saved model even when the public catalog is empty", () => {
  const { document } = parseHTML('<section></section>');
  const choices = structuredClone(candidateChoices);
  choices.agents.find(agent => agent.id === 'codex').models = [];
  const panel = document.querySelector('section');
  const target = { canonical: { role: 'implementation', member_id: 'm-codex', agent_id: 'codex', revision: 'core-token' },
    draft: { agent_id: 'codex', model: 'retired-model', reasoning: 'high' }, status: 'saved' };
  load('renderMemberTuningControls')(panel, { target, choices, onEdit: () => assert.fail('render must not write tuning') });
  assert.equal(panel.querySelector('[data-member-tuning-field="model"]').value, 'retired-model');
  assert.equal(panel.querySelector('[data-model-unavailable]').hidden, false);
  assert.match(panel.querySelector('[data-model-unavailable]').textContent, /retired-model/);
  assert.match(panel.querySelector('[data-model-unavailable]').textContent, /an unlisted model may still be supported/);
});

test("shared tuning reports catalog failure and retries without changing either role's draft", () => {
  for (const role of ['implementation', 'pm']) {
    const { document, Event } = parseHTML('<section></section>'), host = document.querySelector('section');
    const choices = structuredClone(candidateChoices), edits = [];
    choices.agents[0].model_catalog_warning = 'The live Codex model catalog is unavailable. Saved values are kept.';
    const target = { canonical: { role, member_id: 'member', revision: 'r1' },
      draft: { agent_id: 'codex', model: 'private-draft', reasoning: 'high' }, status: 'editing' };
    let retries = 0;
    const options = { target, choices, onEdit: patch => edits.push(patch), onReloadCatalog: () => retries++ };
    const render = load('renderMemberTuningControls'); render(host, options);
    const input = host.querySelector('[data-member-tuning-field="model"]');
    input.dispatchEvent(new Event('compositionstart')); edits.length = 0;
    const status = host.querySelector('[data-model-catalog-status]');
    assert.equal(status?.getAttribute('role'), 'status');
    assert.match(status.textContent, /live Codex model catalog is unavailable/);
    const retry = host.querySelector('[data-action="retry-model-catalog"]');
    assert.equal(retry.classList.contains('wizard-button'), true);
    retry.click(); assert.equal(retries, 1); assert.deepEqual(edits, []);
    delete choices.agents[0].model_catalog_warning; render(host, options);
    assert.equal(host.querySelector('[data-member-tuning-field="model"]'), input);
    assert.equal(input.value, 'private-draft'); assert.equal(input.memberComposing, true);
    assert.equal(status.hidden, true); assert.equal(retry.hidden, true); assert.deepEqual(edits, []);
  }
});

test("implementation candidate choices exclude configured or retained PM roles", () => {
  const { document } = parseHTML('<section></section>'), panel = document.querySelector('section');
  load('renderAgentsSettingsPanel')(panel, { profiles: [], availableMembers: [
    { member_id: 'pm', agent_id: 'codex', name: 'PM', enabled: true, pm_project_key: 'project' },
    { member_id: 'held', agent_id: 'codex', name: 'Held PM', enabled: true, assignment: { role: 'pm' } },
    { member_id: 'impl', agent_id: 'codex', name: 'Implementation', enabled: true },
  ], choices: candidateChoices, send: () => assert.fail('render is read only') });
  assert.deepEqual([...panel.querySelector('[data-profile-field="new"]').options].map(option => option.value), ['', 'impl']);
});

test("retired shared tuning inputs cannot finish another member's composition", async () => {
  const { createMemberTuningModel } = await import('../agent-activity-model.js');
  const { document, Event } = parseHTML('<section></section>'), host = document.querySelector('section'), sent = [];
  const c = createMemberTuningModel('project', { onSave: request => sent.push(request) });
  for (const member_id of ['a', 'b']) c.applyTuningSnapshot({ project_key: 'project', role: 'implementation', member_id, agent_id: 'codex', revision: member_id, model: member_id });
  const render = memberId => load('renderMemberTuningControls')(host, { target: c.model.read().targets[`implementation:${memberId}`], onEdit: (patch, options) => c.editTuning('implementation', memberId, patch, options) });
  render('a'); const old = host.querySelector('[data-member-tuning-field="model"]');
  old.dispatchEvent(new Event('compositionstart')); old.value = 'unfinished a'; old.dispatchEvent(new Event('input'));
  render('b'); old.dispatchEvent(new Event('compositionend')); old.dispatchEvent(new Event('input'));
  assert.equal(sent.length, 0, 'retired composition must save neither member');
  assert.equal(c.model.read().targets['implementation:a'].draft.model, 'unfinished a');
  assert.equal(c.model.read().targets['implementation:b'].draft.model, 'b');
  const current = host.querySelector('[data-member-tuning-field="model"]'); current.value = 'proper b'; current.dispatchEvent(new Event('input'));
  assert.equal(sent[0].action.member_id, 'b'); assert.equal(sent[0].action.model, 'proper b');
  render('a'); const restored = host.querySelector('[data-member-tuning-field="model"]');
  assert.equal(restored.value, 'unfinished a'); restored.value = 'proper a'; restored.dispatchEvent(new Event('input'));
  assert.equal(sent[1].action.member_id, 'a'); assert.equal(sent[1].action.model, 'proper a');
});

test("legacy PM Settings target opens Agents and never creates a PM tab", () => {
  const { document, CustomEvent } = parseHTML('<div></div>'); const opened = [];
  load("installSettingsOpenHandler", { switchSettingsTab: () => assert.fail("no PM tab") })({
    document, settingsWindowBodies: new Set(), activeProjectTab: () => null,
    focusOrSpawnPreset: preset => opened.push(preset), setPendingTarget: () => assert.fail("no pending PM tab") });
  document.dispatchEvent(new CustomEvent("settings:open", { detail: { target: "project-manager" } }));
  assert.deepEqual(opened, ["agents"]);
  assert.doesNotMatch(source, /buildSettingsTab\(\s*"project-manager"/);
});


test("Repository label picker preserves missing selections, refresh errors and scroll position", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  const render = load("renderIssuesSettingsPanel");
  const options = { project: { name: "A" }, status: { allowed_labels: ["removed"] },
    catalog: { loaded: true, labels: [{ name: "bug", color: "d73a4a" }], error: "GitHub unavailable" },
    send: event => sent.push(event) };
  render(panel, options);
  assert.equal(panel.querySelector('[aria-label="Allowed labels"]').tagName, "DIV");
  assert.equal(panel.querySelector('input[type="text"]'), null);
  assert.match(panel.querySelector('[role="alert"]').textContent, /GitHub unavailable/);
  const missing = panel.querySelector('[aria-label="removed"]');
  assert.equal(missing.checked, true);
  assert.match(missing.closest("label").textContent, /Unavailable/);
  const bug = panel.querySelector('[aria-label="bug"]');
  bug.checked = true; bug.dispatchEvent(new Event("change"));
  assert.deepEqual(sent.pop(), { kind: "set_issue_monitor_allowed_labels", allowed_labels: ["removed", "bug"] });
  assert.equal(bug.checked, false, "rejected or pending changes retain the authoritative selection");
  panel.querySelector('[aria-label="Refresh repository labels"]').click();
  assert.deepEqual(sent.pop(), { kind: "get_repository_labels", refresh: true });
  panel.querySelector('.settings-label-options').scrollTop = 120;
  render(panel, { ...options, catalog: { loaded: false, labels: [] } });
  assert.equal(panel.querySelector('.settings-label-options').scrollTop, 120, "status redraw keeps the label list position");
  assert.doesNotMatch(panel.textContent, /Unavailable/);
  assert.equal(panel.querySelector('[aria-label="removed"]').checked, true);
});


test("Repository label picker matches saved ASCII casing and serializes saves", () => {
  const { document, Event } = parseHTML("<section></section>");
  const panel = document.querySelector("section"), sent = [];
  load("renderIssuesSettingsPanel")(panel, { status: { allowed_labels: ["BUG"] },
    catalog: { loaded: true, labels: [{ name: "bug", color: "d73a4a" }, { name: "help", color: "008800" }] },
    send: event => sent.push(event) });
  assert.doesNotMatch(panel.textContent, /Unavailable/);
  const bug = panel.querySelector('[aria-label="bug"]');
  assert.equal(bug.checked, true);
  bug.checked = false; bug.dispatchEvent(new Event("change"));
  assert.equal(bug.checked, true, "wait for server confirmation");
  assert.deepEqual(sent, [{ kind: "set_issue_monitor_allowed_labels", allowed_labels: [] }]);
  assert.ok([...panel.querySelectorAll('[data-repository-label]')].every(input => input.disabled));
});
