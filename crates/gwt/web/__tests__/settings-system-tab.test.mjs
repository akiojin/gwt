// SPEC-1933 Phase: System Settings (Output Language) — DOM / CSS structure
//
// Settings ウィンドウのタブ化と System タブの Language select が
// Operator Design tokens を使い、つぎはぎ実装になっていないことを
// CSS とレンダラのソースパターンで検証する（kanban-structure と同じ手法）。
//
// SPEC-3064 Phase 3 (E4): the Settings window renderer moved from app.js to
// settings-surface.js. Renderer/source patterns are pinned against the
// extracted module; receive() dispatch case arms stay pinned to app.js.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";
import { createAgentsSurface } from "../agents-surface.js";
import { createInteractionGuard } from "../interaction-guard.js";
import { AUTOMATIC_REPORTS_NOTE, bindControlExplanations, setControlExplanation } from "../control-explanations.js";
import { renderCustomAgentEnvEditor } from "../custom-agent-env-editor.js";
import { renderHookCenterPanel, hookRepairUnavailableReason } from "../hook-center-panel.js";
import { SETUP_REVIEW_STEPS, firstRunSetupUrlPath } from "../first-run-setup.js";

const here = dirname(fileURLToPath(import.meta.url));
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");
const settingsSource = readFileSync(resolve(here, "../settings-surface.js"), "utf8");
const agentsSource = readFileSync(resolve(here, "../agents-surface.js"), "utf8");
const componentsCss = readFileSync(
  resolve(here, "../styles/components.css"),
  "utf8",
);

function extractFunctionSource(source, name) {
  const start = source.indexOf(`function ${name}(`);
  assert.notEqual(start, -1, `missing function ${name}`);
  const braceStart = source.indexOf("{", start);
  assert.notEqual(braceStart, -1, `missing body for ${name}`);
  let depth = 0;
  for (let i = braceStart; i < source.length; i += 1) {
    const ch = source[i];
    if (ch === "{") depth += 1;
    if (ch === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(start, i + 1);
    }
  }
  assert.fail(`unterminated function ${name}`);
}

function loadFunction(name) {
  return Function(`"use strict"; return (${extractFunctionSource(settingsSource, name)});`)();
}

function loadFunctionWithDeps(name, deps) {
  const dependencySources = deps
    .map((dep) => extractFunctionSource(settingsSource, dep))
    .join("\n");
  return Function(
    `"use strict"; ${dependencySources}; return (${extractFunctionSource(settingsSource, name)});`,
  )();
}

function createSettingsHarness({ scheduleFrame, onSend, mountEnvironmentSets, mountNotificationSettings, mountProjectAgents, getThemeManager, activeProjectTab = () => ({ project_root: "/projects/A", title: "Project A" }) } = {}) {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  // linkedom exposes HTMLSelectElement.value as getter-only.
  Object.defineProperty(window.HTMLSelectElement.prototype, "value", { configurable: true, writable: true, value: "" });
  const sent = [];
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const frameScheduler = scheduleFrame || (callback => { frames.add(callback); return () => frames.delete(callback); });
  const factory = Function("AUTOMATIC_REPORTS_NOTE", "document", "window", "createInteractionGuard", "createUiStateStore", "setControlExplanation", "bindControlExplanations",
    "renderIndexSettingsPanel", "renderCustomAgentEnvEditor", "renderHookCenterPanel", "hookRepairUnavailableReason",
    "SETUP_REVIEW_STEPS", "firstRunSetupUrlPath", `${settingsSource
      .replace(/^import .*;\r?\n/gm, "")
      .replace(/^export /gm, "")}\nreturn createSettingsSurface;`)(
    AUTOMATIC_REPORTS_NOTE, document, window, createInteractionGuard, createUiStateStore, setControlExplanation, bindControlExplanations, () => {}, renderCustomAgentEnvEditor, renderHookCenterPanel, hookRepairUnavailableReason,
    SETUP_REVIEW_STEPS, firstRunSetupUrlPath,
  );
  const surface = factory({
    scheduleFrame: frameScheduler,
    send: message => { const result = onSend?.(message); sent.push(message); return result; },
    createNode(tag, className, text) {
      const node = document.createElement(tag);
      if (className) node.className = className;
      if (text) node.textContent = text;
      return node;
    },
    focusWindowLocally() {},
    activeProjectTab,
    focusOrSpawnPreset() {}, renderUsagePanel() {}, mountEnvironmentSets, mountNotificationSettings, mountProjectAgents, getThemeManager,
    indexStatusByProjectRoot: new Map(), pmSettingsPanel: { mount() {} },
    mountIssues(_windowData, host) {
      host.innerHTML = '<div class="issue-bridge-root"><div class="knowledge-monitor-bar"></div><div class="workspace-toolbar"></div><button data-action="monitor-settings"></button></div>';
    },
  });
  const body = document.querySelector("main");
  return { surface, body, document, window, sent, flush };
}

test("Hook Center is a project Settings tab that starts a read-only audit on selection", () => {
  const { surface, body, sent } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const tab = body.querySelector('[data-settings-tab="hooks"]');
  assert.ok(tab, "Hook Center tab must be available in project Settings");
  assert.equal(tab.textContent, "Hook Center");
  assert.equal(body.querySelector('[data-action="repair-managed-hooks"]').disabled, true, "regeneration requires a successful audit");
  assert.equal(sent.filter(message => message.kind === "get_hook_doctor").length, 0);
  tab.click();
  const requests = sent.filter(message => message.kind === "get_hook_doctor");
  assert.equal(requests.length, 1);
  assert.deepEqual(requests[0], { kind: "get_hook_doctor", request_id: 1, repair: false });
});

test("Hook Center correlates immutable replies and keeps repair explicit through errors and retry", () => {
  const { surface, body, sent, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  body.querySelector('[data-settings-tab="hooks"]').click();
  flush();
  const panel = body.querySelector('[data-settings-panel="hooks"]');
  const requests = () => sent.filter(message => message.kind === "get_hook_doctor");
  const initial = surface.hookDoctorModel.read();
  for (const event of [
    { project_root: "/projects/B", request_id: 1 },
    { project_root: "/projects/A", request_id: 99 },
  ]) surface.applyHookDoctorEvent({ kind: "hook_doctor", ...event, report: { health: { status: "ready" } }, error: null });
  assert.equal(surface.hookDoctorModel.read(), initial, "foreign and stale replies are ignored");
  assert.match(panel.textContent, /Loading hook audit/);
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 1, report: null, error: "Audit unavailable" });
  flush();
  assert.equal(panel.querySelector('[role="alert"]').textContent, "Audit unavailable");
  assert.equal(panel.querySelector('[data-action="repair-managed-hooks"]').disabled, true);
  panel.querySelector('[data-action="refresh-hook-audit"]').click();
  assert.deepEqual(requests().at(-1), { kind: "get_hook_doctor", request_id: 2, repair: false });
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 1, report: { health: { status: "ready" } }, error: null });
  const report = { health: { status: "needs_attention" }, repair: null, repair_plan: { automatic: ["regenerate_managed_provider_configs"] } };
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 2, report, error: null });
  report.health.status = "ready";
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].report.health.status, "needs_attention");
  assert.equal(initial["/projects/A"].pending, true);
  assert.ok(Object.isFrozen(surface.hookDoctorModel.read()["/projects/A"].report.health));
  flush();
  assert.match(panel.textContent, /Needs attention/);
  const staleRepair = panel.querySelector('[data-action="repair-managed-hooks"]');
  assert.equal(staleRepair.disabled, false, "a successful audit with no bad config permits regeneration");
  panel.querySelector('[data-action="refresh-hook-audit"]').click();
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 3,
    report: { ...report, configuration_audit: { configs: [{ state: "unreadable", path: "/projects/A/.claude/settings.local.json" }] } }, error: null });
  staleRepair.click();
  assert.equal(requests().length, 3, "send rechecks the latest model while the enabled DOM awaits its frame");
  flush();
  assert.equal(panel.querySelector('[data-action="repair-managed-hooks"]').disabled, true);
  assert.equal(panel.querySelector('[data-action="refresh-hook-audit"]').disabled, false);
  assert.match(panel.textContent, /Fix the listed invalid or unreadable configuration, then refresh before regenerating\./);
  panel.querySelector('[data-action="refresh-hook-audit"]').click();
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 4, report, error: null });
  flush();
  const repair = panel.querySelector('[data-action="repair-managed-hooks"]');
  assert.equal(repair.disabled, false, "a fresh successful audit re-enables regeneration");
  repair.click();
  repair.click();
  assert.deepEqual(requests().at(-1), { kind: "get_hook_doctor", request_id: 5, repair: true });
  assert.equal(requests().length, 5, "pending repair cannot be sent twice");
  flush();
  assert.equal(panel.querySelector('[data-action="repair-managed-hooks"]').disabled, true);
  assert.match(panel.textContent, /Regenerating managed hook configuration/);
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 5, report: { ...report, repair: { repaired: true } }, error: null });
  flush();
  assert.match(panel.textContent, /Managed configuration regenerated/);
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].lastRepairOutcome, "regenerated");
  panel.querySelector('[data-action="refresh-hook-audit"]').click();
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 6, report, error: null });
  flush();
  assert.match(panel.textContent, /Latest audit: Read-only/);
  assert.match(panel.textContent, /Last repair: Managed configuration regenerated/);
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].lastRepairOutcome, "regenerated", "a later audit preserves the confirmed repair outcome");
  assert.match(panel.textContent, /Trust registration and a new agent session require separate verification/);
});

test("Hook Center unavailable repair send clears pending and reports its unconfirmed outcome", () => {
  const { surface, body, flush } = createSettingsHarness({ onSend: message => message.kind === "get_hook_doctor" && message.repair ? "unavailable" : "sent" });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  body.querySelector('[data-settings-tab="hooks"]').click();
  surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id: 1,
    report: { health: { status: "ready" }, repair: null }, error: null });
  flush();
  const panel = body.querySelector('[data-settings-panel="hooks"]');
  panel.querySelector('[data-action="repair-managed-hooks"]').click();
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].pending, false);
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].lastRepairOutcome, "unknown");
  flush();
  assert.match(panel.querySelector('[role="alert"]').textContent, /Reconnect and refresh/);
  assert.match(panel.textContent, /will not be retried automatically/);
  assert.equal(panel.querySelector('[data-action="refresh-hook-audit"]').disabled, false);
});

test("Hook Center has no audit or repair authority without an active project", () => {
  const { surface, body, sent, flush } = createSettingsHarness({ activeProjectTab: () => null });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  body.querySelector('[data-settings-tab="hooks"]').click();
  flush();
  const panel = body.querySelector('[data-settings-panel="hooks"]');
  assert.match(panel.textContent, /Open a project to audit managed hooks/);
  assert.ok([...panel.querySelectorAll("button")].every(button => button.disabled));
  assert.equal(sent.filter(message => message.kind === "get_hook_doctor").length, 0);
});

test("Hook Center reconnect recovers pending reads independently of mounted views without replaying repairs", () => {
  const { surface, body, document, sent, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const hooks = body.querySelector('[data-settings-tab="hooks"]');
  const system = body.querySelector('[data-settings-tab="system"]');
  const requests = () => sent.filter(message => message.kind === "get_hook_doctor");
  const reply = (request_id, report) => surface.applyHookDoctorEvent({ kind: "hook_doctor", project_root: "/projects/A", request_id, report, error: null });
  hooks.click();
  system.click();
  assert.equal(typeof surface.resyncHookDoctor, "function", "normal reconnect has a scoped Hook Doctor recovery entry point");
  surface.resyncHookDoctor();
  assert.deepEqual(requests(), [
    { kind: "get_hook_doctor", request_id: 1, repair: false },
    { kind: "get_hook_doctor", request_id: 2, repair: false },
  ], "a lost pending audit is replaced even while its tab is hidden");
  reply(1, { health: { status: "degraded" } });
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].pending, true);
  hooks.click();
  assert.equal(requests().length, 2, "reopening waits for the new read instead of becoming stuck on the old request");
  reply(2, { health: { status: "ready" }, repair: null });
  flush();
  const panel = body.querySelector('[data-settings-panel="hooks"]');
  panel.querySelector('[data-action="repair-managed-hooks"]').click();
  system.click();
  surface.resyncSettings();
  assert.deepEqual(requests().slice(-2), [
    { kind: "get_hook_doctor", request_id: 3, repair: true },
    { kind: "get_hook_doctor", request_id: 4, repair: false },
  ]);
  reply(3, { repair: { repaired: true } });
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].pending, true, "stale repair success is ignored");
  reply(4, { health: { status: "ready" }, repair: null });
  flush();
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].pending, false);
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].lastRepairOutcome, "unknown");
  assert.match(panel.textContent, /Last repair: Outcome unknown/);
  assert.match(panel.textContent, /Latest audit: Read-only/);
  assert.doesNotMatch(panel.textContent, /No repair requested/);
  hooks.click();
  assert.equal(requests().at(-1).request_id, 5);
  body.remove();
  surface.resyncHookDoctor();
  assert.deepEqual(requests().at(-1), { kind: "get_hook_doctor", request_id: 6, repair: false },
    "ordinary reconnect recovers pending reads after Settings closes");
  surface.resyncSettings();
  assert.deepEqual(requests().at(-1), { kind: "get_hook_doctor", request_id: 7, repair: false },
    "forced reconnect also recovers pending reads without a mounted Settings view");
  const reopened = document.createElement("main");
  document.body.appendChild(reopened);
  surface.renderSettingsWindow(reopened, { id: "settings-reopened", title: "Settings" });
  reopened.querySelector('[data-settings-tab="hooks"]').click();
  assert.equal(requests().length, 7, "reopened view waits for the replacement request");
  reply(5, { health: { status: "degraded" } });
  reply(6, { health: { status: "degraded" } });
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].pending, true);
  reply(7, { health: { status: "ready" }, repair: null });
  flush();
  assert.equal(reopened.querySelector('[data-settings-panel="hooks"]').dataset.hookAuditStatus, "loaded");
  assert.equal(surface.hookDoctorModel.read()["/projects/A"].lastRepairOutcome, "unknown", "read recovery and reopening cannot clear an unconfirmed repair");
  assert.match(reopened.textContent, /Last repair: Outcome unknown/);
});

test("Custom Agent replies commit immutable snapshots shared by all mounts and registration catalogs", () => {
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const { surface, body, document, sent } = createSettingsHarness({ scheduleFrame(callback) {
    frames.add(callback);
    return () => frames.delete(callback);
  } });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "settings-second", title: "Settings" });
  surface.applySupportedAgentList({ agents: [{ id: "codex", name: "Codex" }] });
  const initial = surface.customAgentsModel.read();
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_error", code: "unavailable", message: "Catalog unavailable" });
  const agent = { id: "fixture-cli", display_name: "Fixture CLI", command: "fixture", env: { TOKEN: "***REDACTED***" } };
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [agent] });
  const loaded = surface.customAgentsModel.read();
  agent.env.TOKEN = "mutated";
  assert.equal(initial.catalog.loading, true);
  assert.deepEqual(initial.catalog.agents, []);
  assert.equal(loaded.catalog.agents[0].env.TOKEN, "***REDACTED***");
  assert.equal(loaded.catalog.loading, false);
  flush();
  for (const host of [body, second]) {
    assert.match(host.querySelector('[data-role="settings-scroll"]').textContent, /Fixture CLI/);
  }
  const scrolls = [body, second].map(host => host.querySelector('[data-role="settings-scroll"]'));
  const renders = [0, 0];
  scrolls.forEach((scroll, index) => {
    const append = scroll.appendChild.bind(scroll);
    scroll.appendChild = node => {
      if (node.tagName === "BUTTON") renders[index]++;
      return append(node);
    };
  });
  for (let index = 0; index < 50; index++) {
    surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [
      { ...loaded.catalog.agents[0], display_name: `Burst ${index}` },
    ] });
  }
  assert.equal(surface.customAgentsModel.read().catalog.agents[0].display_name, "Burst 49");
  assert.deepEqual(renders, [0, 0], "only the Custom Agents list waits for the frame");
  assert.equal(frames.size, 1, "the burst reserves one frame");
  flush();
  assert.deepEqual(renders, [1, 1], "both mounts draw the latest shared snapshot once");
  for (const scroll of scrolls) assert.match(scroll.textContent, /Burst 49/);
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "ja" });
  flush();
  assert.deepEqual(renders, [1, 1], "an unrelated Settings store does not rebuild the list");
  body.querySelector('[aria-label="Edit agent environment"]').click();
  const draft = body.querySelector('[aria-label="Environment value"]');
  draft.value = "unsaved-draft";
  const reads = sent.filter(message => message.kind === "list_custom_agents").length;
  surface.resyncSettings();
  surface.resyncSettings();
  assert.ok(body.querySelector('[aria-label="Environment value"]') === draft,
    "recovery reads preserve the existing environment input");
  assert.equal(draft.value, "unsaved-draft");
  assert.equal(sent.filter(message => message.kind === "list_custom_agents").length, reads + 2);
  assert.equal(sent.filter(message => message.kind === "update_custom_agent").length, 0);
  const refreshed = { ...surface.customAgentsModel.read().catalog.agents[0],
    display_name: "Refreshed CLI", command: "new-fixture", default_args: ["--fresh"] };
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [refreshed] });
  assert.equal(surface.customAgentsModel.read().catalog.agents[0].command, "new-fixture");
  flush();
  assert.equal(body.querySelector('[aria-label="Environment value"]') === draft, true,
    "catalog replies retain the live environment editor until the user settles it");
  assert.equal(draft.isConnected, true);
  assert.equal(draft.value, "unsaved-draft");
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_error", code: "unavailable", message: "Refresh unavailable" });
  flush();
  assert.equal(body.querySelector('[aria-label="Environment value"]') === draft, true);
  assert.equal(draft.value, "unsaved-draft");
  assert.match(body.querySelector('[data-role="settings-scroll"]').textContent, /Refresh unavailable/,
    "an open editor must not hide current status feedback");
  assert.equal(body.querySelector('[data-role="custom-agent-status"] .mock-label').style.color,
    "var(--color-state-blocked)", "status feedback uses the shared Operator state token");
  draft.value = "saved-value";
  body.querySelector('[aria-label="Save environment changes"]').click();
  assert.equal(body.querySelector('[aria-label="Save environment changes"]') === null, true,
    "saving closes the editor synchronously before a second click can resend it");
  const saves = sent.filter(message => message.kind === "update_custom_agent");
  assert.equal(saves.length, 1);
  assert.equal(saves[0].agent.env.TOKEN, "saved-value");
  assert.equal(saves[0].agent.display_name, "Refreshed CLI");
  assert.equal(saves[0].agent.command, "new-fixture");
  assert.deepEqual(saves[0].agent.default_args, ["--fresh"]);
  body.querySelector('[aria-label="Edit agent environment"]').click();
  const nextDraft = body.querySelector('[aria-label="Environment value"]');
  nextDraft.value = "fresh-unsaved-draft";
  flush();
  assert.equal(nextDraft.isConnected, true, "an already rendered save snapshot cannot replace a reopened editor");
  assert.equal(nextDraft.value, "fresh-unsaved-draft");
  body.querySelector('[aria-label="Cancel environment editing"]').click();
  assert.match(body.querySelector('[data-role="settings-scroll"]').textContent, /Refreshed CLI/,
    "cancel renders the latest saved catalog");
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_saved", agent: { ...agent, display_name: "Updated CLI", env: {} } });
  assert.equal(loaded.catalog.agents[0].display_name, "Fixture CLI", "past snapshot stays immutable");
  assert.equal(surface.customAgentsModel.read().catalog.agents.length, 1, "save replaces the existing agent");
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_saved", agent: { id: "other", command: "other" } });
  assert.equal(surface.customAgentsModel.read().catalog.agents.length, 2, "save inserts a new agent");
  surface.applyCustomAgentsReceiveEvent({ kind: "backend_connection_result", models: ["fixture-model"] });
  flush();
  for (const host of [body, second]) {
    assert.match(host.querySelector('[data-role="settings-scroll"]').textContent, /Updated CLI/);
    assert.match(host.querySelector('[data-role="settings-scroll"]').textContent, /returned 1 model/);
  }
  const detachedText = second.textContent;
  second.remove();
  body.querySelector('[aria-label="Edit agent environment"]').click();
  const savesBeforeRemoval = sent.filter(message => message.kind === "update_custom_agent").length;
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_deleted", agent_id: "fixture-cli" });
  body.querySelector('[aria-label="Save environment changes"]').click();
  assert.equal(sent.filter(message => message.kind === "update_custom_agent").length, savesBeforeRemoval,
    "a save racing the removal reply cannot recreate a missing agent");
  assert.equal(body.querySelector('[aria-label="Save environment changes"]'), null);
  assert.match(body.querySelector('[data-role="settings-scroll"]').textContent, /no longer available/);
  assert.equal(second.textContent, detachedText, "detached mount is no longer rendered");
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_error", code: "invalid", message: "Fixture rejected" });
  assert.equal(surface.customAgentsModel.read().catalog.loading, false);
  const reopened = document.createElement("main");
  document.body.appendChild(reopened);
  surface.renderSettingsWindow(reopened, { id: "settings-reopened", title: "Settings" });
  assert.match(reopened.querySelector('[data-role="settings-scroll"]').textContent, /Fixture rejected/);
  assert.match(reopened.querySelector('[data-role="settings-scroll"]').textContent, /other/);
  flush();
  assert.match(body.querySelector('[data-role="settings-scroll"]').textContent, /Error \[invalid\]: Fixture rejected/);
  assert.equal(second.textContent, detachedText, "pending rendering excludes the detached mount");
});

test("Agent Backend replies commit immutable per-agent catalogs for all Settings mounts", () => {
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const { surface, body, document, sent } = createSettingsHarness({ scheduleFrame(callback) {
    frames.add(callback);
    return () => frames.delete(callback);
  } });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "settings-second", title: "Settings" });
  const panels = [body, second].map(host => host.querySelector('[data-settings-panel="agent-backends"]'));
  const renders = [0, 0];
  panels.forEach((panel, index) => {
    const append = panel.appendChild.bind(panel);
    panel.appendChild = node => {
      if (node.dataset.agent === "claudeCode") renders[index]++;
      return append(node);
    };
  });
  assert.equal(typeof surface.agentBackendsModel?.read, "function", "backend catalog must expose immutable snapshots");
  const initial = surface.agentBackendsModel.read();
  const profile = { id: "fixture", display_name: "Fixture backend", base_url: "https://example.invalid", model: "fixture-model" };
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_list", agent: "claudeCode", backends: [profile] });
  const loaded = surface.agentBackendsModel.read();
  profile.display_name = "mutated outside the model";
  assert.equal(loaded.backends.claudeCode[0].display_name, "Fixture backend");
  assert.deepEqual(initial.backends.claudeCode, []);
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_list", agent: "codex", backends: [{ id: "codex-fixture" }] });
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_saved", agent: "claudeCode", profile: { ...profile, display_name: "Updated backend" } });
  assert.equal(surface.agentBackendsModel.read().backends.claudeCode.length, 1);
  assert.equal(loaded.backends.claudeCode[0].display_name, "Fixture backend", "upsert must preserve previous snapshots");
  assert.equal(surface.customAgentsModel.read().statusMessage, 'Saved backend "fixture" for claudeCode.',
    "save feedback remains synchronous");
  assert.deepEqual(renders, [0, 0], "model updates defer only the Backend presentation");
  for (let index = 0; index < 50; index++) {
    surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_list", agent: "claudeCode",
      backends: [{ ...profile, display_name: "Updated backend", model: `burst-${index}` }] });
  }
  assert.equal(surface.agentBackendsModel.read().backends.claudeCode[0].model, "burst-49");
  assert.ok(frames.size > 0, "the burst waits for scheduled presentation");
  flush();
  assert.deepEqual(renders, [1, 1], "each mount draws the latest shared snapshot once");
  for (const host of [body, second]) {
    const panel = host.querySelector('[data-settings-panel="agent-backends"]');
    assert.match(panel.textContent, /Updated backend/);
    assert.match(panel.textContent, /codex-fixture/);
    assert.match(panel.textContent, /burst-49/);
  }
  const detachedText = second.textContent;
  second.remove();
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_deleted", agent: "claudeCode", id: "fixture" });
  assert.equal(second.textContent, detachedText, "detached mounts no longer render");
  assert.equal(surface.agentBackendsModel.read().backends.codex.length, 1, "delete preserves the other agent");
  assert.equal(surface.customAgentsModel.read().statusMessage, 'Deleted backend "fixture" for claudeCode.');
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_error", message: "Backend unavailable" });
  assert.equal(surface.customAgentsModel.read().statusMessage, "Backend unavailable", "errors keep the existing shared status channel");
  surface.resyncSettings();
  assert.ok(sent.some(message => message.kind === "list_agent_backends" && message.agent === "codex"));
  const reopened = document.createElement("main");
  document.body.appendChild(reopened);
  surface.renderSettingsWindow(reopened, { id: "settings-reopened", title: "Settings" });
  assert.match(reopened.querySelector('[data-settings-panel="agent-backends"]').textContent, /codex-fixture/);
  assert.match(reopened.querySelector('[data-settings-panel="agent-backends"]').textContent, /No Claude Code backend profiles/,
    "a late mount reads current state before the pending frame");
  flush();
  assert.deepEqual(renders, [2, 1], "a detached mount is excluded from pending rendering");
  assert.equal(second.textContent, detachedText);
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_error", message: "Still unavailable" });
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "ja" });
  flush();
  assert.deepEqual(renders, [2, 1], "shared status feedback and unrelated Settings updates do not redraw Backends");
  assert.match(body.querySelector('[data-settings-panel="agent-backends"]').textContent, /No Claude Code backend profiles/);
});

test("Update status batches snapshots while toggles and failed-save rollback remain synchronous", () => {
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const { surface, body, document } = createSettingsHarness({ scheduleFrame(callback) {
    frames.add(callback);
    return () => frames.delete(callback);
  } });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "settings-second", title: "Settings" });
  second.dataset.settingsProjectRoot = "/projects/B";
  const panels = [body, second].map(host => host.querySelector("[data-update-settings-status]"));
  const toggles = [body, second].map(host => host.querySelector('[aria-label="Auto-apply updates"]'));
  const renders = [0, 0];
  panels.forEach((panel, index) => {
    const replace = panel.replaceChildren.bind(panel);
    panel.replaceChildren = (...nodes) => { renders[index]++; return replace(...nodes); };
  });
  const status = { auto_apply_updates: true, auto_apply_updates_effective: true, update_drain: null };
  surface.applyGlobalUpdateSettings({ status, project_root: "/projects/A" });
  for (const toggle of toggles) {
    assert.equal(toggle.checked, true);
    assert.equal(toggle.disabled, false);
  }
  assert.deepEqual(renders, [0, 0], "only status rendering waits for a frame");
  flush();
  assert.deepEqual(renders, [1, 1]);
  renders.fill(0);
  for (let index = 1; index <= 50; index++) {
    surface.applyGlobalUpdateSettings({ project_root: "/projects/A", status: { ...status,
      update_drain: { version: `fixture-${index}`, blocking: [] },
    } });
  }
  assert.equal(frames.size, 1);
  assert.deepEqual(renders, [0, 0]);
  const detachedText = panels[1].textContent;
  const late = document.createElement("main");
  document.body.appendChild(late);
  surface.renderSettingsWindow(late, { id: "settings-late", title: "Settings" });
  const latePanel = late.querySelector("[data-update-settings-status]");
  assert.match(latePanel.textContent, /fixture-50/, "late mounts read the current snapshot synchronously");
  const lateNode = latePanel.firstChild;
  flush();
  assert.deepEqual(renders, [1, 0], "another project's drain cannot redraw this status");
  assert.match(panels[0].textContent, /fixture-50/);
  assert.equal(latePanel.firstChild, lateNode, "pending frames do not redraw a hydrated mount");
  assert.equal(panels[1].textContent, detachedText);
  toggles[0].checked = false;
  surface.applyGlobalUpdateSettings({ kind: "system_settings_error" });
  assert.equal(toggles[0].checked, true, "a same-value error restores the authoritative toggle immediately");
  flush();
  assert.deepEqual(renders, [1, 0], "same-value rollback does not rebuild status");
  second.remove();
  surface.applyGlobalUpdateSettings({ project_root: "/projects/B", status: { ...status,
    update_drain: { version: "detached", blocking: [] },
  } });
  flush();
  assert.deepEqual(renders, [1, 0], "detached and unrelated mounts are not rendered");
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "ja" });
  flush();
  assert.deepEqual(renders, [1, 0], "another Settings store does not render update status");
});

test("System replies advance one immutable snapshot for all mounts, including while guarded", () => {
  const { surface, body, document, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "settings-second", title: "Settings" });
  const initial = surface.systemSettingsModel.read();
  const resource = { enabled: true, preset: "custom", priority: "idle", cpu_limit_percent: 35, build_jobs: 2 };
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "en", board_provider: "slack", agent_resource: resource });
  flush();
  const loaded = surface.systemSettingsModel.read();
  resource.build_jobs = 99;
  assert.equal(loaded.agentResource.buildJobs, 2, "wire objects cannot mutate committed state");
  assert.equal(initial.loaded, false);
  for (const host of [body, second]) {
    assert.equal(host.querySelector('[id$="-settings-system-codex-hooks"]').checked, true);
    assert.equal(host.querySelector('[id$="-settings-system-agent-build-jobs"]').value, "2");
  }
  const select = body.querySelector('[id$="-settings-system-language"]');
  surface.systemSettingsInteractionGuard.activate();
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", language: "ja", codex_trust_managed_hooks: false });
  flush();
  surface.applyAutostartStatus({ enabled: true });
  surface.applyBoardAuthStatus({ slack: true });
  flush();
  assert.equal(surface.systemSettingsModel.read().language, "ja", "guard delays DOM only");
  assert.equal(body.querySelector('[id$="-settings-system-language"]'), select);
  assert.equal(body.querySelector('[id$="-settings-system-codex-hooks"]').checked, true);
  assert.equal(loaded.language, "en", "an earlier snapshot stays immutable");
  surface.systemSettingsInteractionGuard.release();
  for (const host of [body, second]) {
    assert.equal(host.querySelector('[id$="-settings-system-codex-hooks"]').checked, false);
    assert.equal(host.querySelector("[data-role='system-settings-status']").textContent, "Saved system settings.");
  }
  const detached = second.innerHTML;
  second.remove();
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Denied" });
  flush();
  assert.equal(body.querySelector("[data-role='system-settings-status']").textContent, "Denied");
  assert.equal(second.innerHTML, detached, "removed mounts no longer render");
});

test("System snapshots batch each mounted panel while local controls and autostart stay synchronous", () => {
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const { surface, body, document, window } = createSettingsHarness({
    scheduleFrame(callback) { frames.add(callback); return () => frames.delete(callback); },
    onSend(message) {
      if (message.kind === "update_autostart") {
        for (const host of [body, second]) assert.equal(host.querySelector('[id$="-settings-system-autostart"]').disabled, true);
      }
    },
  });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "second", title: "Settings" });
  surface.applyAutostartStatus({ enabled: false });
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "en" });
  surface.resyncSettings();
  flush();
  const initial = surface.systemSettingsModel.read();
  const panels = [body, second].map(host => host.querySelector('[data-system-settings-content]'));
  const statuses = panels.map(panel => panel.querySelector('[data-role="system-settings-status"]'));
  const draws = [0, 0];
  let prototype = statuses[0];
  while (!Object.hasOwn(prototype, "textContent")) prototype = Object.getPrototypeOf(prototype);
  const descriptor = Object.getOwnPropertyDescriptor(prototype, "textContent");
  statuses.forEach((status, index) => Object.defineProperty(status, "textContent", {
    get() { return descriptor.get.call(this); },
    set(value) { draws[index]++; descriptor.set.call(this, value); },
  }));
  for (let index = 1; index <= 50; index++) {
    surface.applySystemSettingsEvent({ kind: "system_settings", language: index === 50 ? "ja" : "en",
      agent_resource: { build_jobs: index },
    });
  }
  assert.equal(surface.systemSettingsModel.read().agentResource.buildJobs, 50);
  assert.equal(initial.language, "en");
  assert.equal(initial.agentResource.buildJobs, null);
  assert.deepEqual(draws, [0, 0], "scalar patches must wait for the frame too");
  assert.equal(frames.size, 1);
  const late = document.createElement("main");
  document.body.appendChild(late);
  surface.renderSettingsWindow(late, { id: "late", title: "Settings" });
  assert.equal(late.querySelector('[id$="-settings-system-agent-build-jobs"]').value, "50");
  const lateNode = late.querySelector("[data-system-settings-content]").firstChild;
  flush();
  assert.equal(late.querySelector("[data-system-settings-content]").firstChild, lateNode);
  assert.deepEqual(draws, [1, 1]);
  for (const panel of panels) assert.equal(panel.querySelector('[id$="-settings-system-agent-build-jobs"]').value, "50");
  surface.applySettingsRepositoryLabels({ project_root: "/projects/A", loaded: true, labels: [] });
  flush();
  assert.deepEqual(draws, [1, 1], "an unrelated store does not render System");
  const resource = body.querySelector('[id$="-settings-system-agent-resource-enabled"]');
  resource.checked = false;
  resource.dispatchEvent(new window.Event("change"));
  assert.equal(body.querySelector('[id$="-settings-system-agent-build-jobs"]').disabled, true);
  const syncDraws = [...draws];
  flush();
  assert.deepEqual(draws, syncDraws, "a frame does not repeat a synchronous local render");
  surface.applyAutostartStatus({ enabled: false });
  const autostart = body.querySelector('[id$="-settings-system-autostart"]');
  autostart.checked = true;
  autostart.dispatchEvent(new window.Event("change"));
  surface.applyAutostartError({ message: "Rejected" });
  assert.equal(autostart.checked, false);
  assert.equal(autostart.disabled, false);
  assert.equal(body.querySelector('[data-role="autostart-settings-status"]').textContent, "Rejected");
  const restoredDraws = [...draws];
  flush();
  assert.deepEqual(draws, restoredDraws);
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "en" });
  second.remove();
  flush();
  assert.equal(draws[1], restoredDraws[1], "a detached mount is not rendered");
});

test("System local resource edits use current model values and preserve wire validation", () => {
  const { surface, body, window, sent, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "ja", agent_resource: {
    enabled: true, preset: "custom", priority: "idle", cpu_limit_percent: 35, build_jobs: 2,
  } });
  flush();
  const previous = surface.systemSettingsModel.read();
  const jobs = body.querySelector('[id$="-settings-system-agent-build-jobs"]');
  const trust = body.querySelector('[id$="-settings-system-codex-hooks"]');
  surface.systemSettingsInteractionGuard.activate();
  jobs.value = "4";
  jobs.dispatchEvent(new window.Event("change"));
  assert.equal(body.querySelector("[data-role='system-settings-status']").textContent, "Saving…",
    "safe status feedback remains visible while destructive rendering is guarded");
  assert.deepEqual(sent.at(-1), { kind: "update_system_settings", language: "ja", agent_resource: {
    enabled: true, preset: "custom", priority: "idle", cpu_limit_percent: 35, build_jobs: 4,
  } });
  assert.equal(previous.agentResource.buildJobs, 2);
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Denied while focused" });
  flush();
  assert.equal(body.querySelector("[data-role='system-settings-status']").textContent, "Denied while focused");
  surface.systemSettingsInteractionGuard.release();
  assert.ok(body.querySelector('[id$="-settings-system-codex-hooks"]') === trust,
    "flushing a local input change must retain its neighboring click target");
  trust.checked = false;
  trust.dispatchEvent(new window.Event("change"));
  assert.deepEqual(sent.at(-1), { kind: "update_system_settings", language: "ja", codex_trust_managed_hooks: false });
  const cpu = body.querySelector('[id$="-settings-system-agent-cpu-limit"]');
  const count = sent.length;
  cpu.value = "101";
  cpu.dispatchEvent(new window.Event("change"));
  assert.equal(sent.length, count);
  assert.equal(surface.systemSettingsModel.read().agentResource.cpuLimitPercent, 35);
  assert.equal(surface.systemSettingsModel.read().statusKind, "error");
});

test("Board auth snapshots jointly render Settings and survive guarded System refreshes", () => {
  const { surface, body, document, flush } = createSettingsHarness();
  surface.applySystemSettingsEvent({ kind: "system_settings", board_provider: "slack" });
  flush();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "settings-second", title: "Settings" });
  const previous = surface.systemSettingsModel.read();
  surface.applyBoardAuthStatus({ slack: true, slack_client_id: "client-a", message: "Connected" });
  flush();
  const signedIn = surface.systemSettingsModel.read();
  assert.ok(Object.isFrozen(signedIn.boardConfig));
  assert.equal(previous.boardAuth.slack, false, "later replies cannot mutate earlier snapshots");
  for (const host of [body, second]) {
    assert.equal(host.querySelector(".board-auth-status").dataset.signedIn, "true");
    assert.equal(host.querySelector('input[id$="-settings-board-slack-client-id"]').value, "client-a");
  }
  surface.systemSettingsInteractionGuard.activate();
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", language: "ja" });
  flush();
  surface.applyBoardAuthStatus({ slack: false, slack_client_id: "client-b" });
  flush();
  assert.equal(surface.systemSettingsModel.read().boardAuth.slack, false,
    "the shared model updates while a dropdown is open");
  assert.equal(body.querySelector(".board-auth-status").dataset.signedIn, "true");
  surface.systemSettingsInteractionGuard.release();
  assert.equal(surface.systemSettingsModel.read().language, "ja", "the queued System reply still flushes");
  assert.equal(signedIn.boardAuth.slack, true);
  surface.renderSystemPanelInAllSettingsWindows();
  for (const host of [body, second]) {
    assert.equal(host.querySelector(".board-auth-status").dataset.signedIn, "false");
    assert.equal(host.querySelector('input[id$="-settings-board-slack-client-id"]').value, "client-b");
  }
  second.remove();
  surface.applyBoardAuthStatus({ slack: true });
  flush();
  assert.equal(second.querySelector(".board-auth-status").dataset.signedIn, "false",
    "detached mounts are removed from the subscription");
});

test("Autostart snapshots jointly render mounted Settings and remain immutable across replies", () => {
  const { surface, body, document, window } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "settings-second", title: "Settings" });
  const snapshot = surface.systemSettingsModel.read();
  assert.ok(Object.isFrozen(snapshot));
  surface.applyAutostartStatus({ enabled: false });
  for (const host of [body, second]) {
    assert.equal(host.querySelector('input[id$="-settings-system-autostart"]').disabled, false);
  }
  const checkbox = body.querySelector('input[id$="-settings-system-autostart"]');
  checkbox.checked = true;
  checkbox.dispatchEvent(new window.Event("change"));
  const pending = surface.systemSettingsModel.read();
  assert.equal(pending.autostartPending, true);
  for (const host of [body, second]) {
    assert.equal(host.querySelector('input[id$="-settings-system-autostart"]').checked, true);
    assert.equal(host.querySelector('[data-role="autostart-settings-status"]').textContent, "Saving…");
  }
  surface.applyAutostartError({ message: "Could not save" });
  assert.equal(pending.autostartPending, true, "later replies cannot mutate an earlier snapshot");
  assert.equal(snapshot.autostartChecking, true);
  for (const host of [body, second]) {
    assert.equal(host.querySelector('input[id$="-settings-system-autostart"]').checked, false);
    assert.equal(host.querySelector('[data-role="autostart-settings-status"]').textContent, "Could not save");
  }
  second.remove();
  surface.systemSettingsInteractionGuard.activate();
  surface.applyAutostartStatus({ enabled: true }, "Saved login launch setting.");
  assert.equal(surface.systemSettingsModel.read().autostartEnabled, true,
    "the model advances even while destructive rendering waits");
  assert.equal(body.querySelector('input[id$="-settings-system-autostart"]').checked, false);
  surface.systemSettingsInteractionGuard.release();
  assert.equal(body.querySelector('input[id$="-settings-system-autostart"]').checked, true);
  assert.equal(body.querySelector('[data-role="autostart-settings-status"]').textContent, "Saved login launch setting.");
  surface.systemSettingsInteractionGuard.activate();
  surface.applySystemSettingsEvent({ kind: "system_settings_updated",
    language: "ja", codex_trust_managed_hooks: false, board_provider: "teams",
  });
  surface.renderSystemPanelInAllSettingsWindows();
  surface.applyAutostartStatus({ enabled: false });
  surface.systemSettingsInteractionGuard.release();
  assert.equal(surface.systemSettingsModel.read().language, "ja",
    "a subscribed refresh must not replace another System reply waiting in the shared guard");
  assert.equal(surface.systemSettingsModel.read().codexTrustManagedHooks, false);
  assert.equal(surface.systemSettingsModel.read().boardProvider, "teams");
  assert.equal(body.querySelector('input[id$="-settings-system-autostart"]').checked, false);
});

test("Issue #5531: mounted Settings recovers all lost reads without replaying writes or replacing input", () => {
  const { surface, body, document, sent } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  assert.equal(sent.filter(message => message.kind === "get_autostart_status").length, 1);
  assert.equal(surface.systemSettingsModel.read().autostartChecking, true);
  assert.equal(body.querySelector('[data-role="autostart-settings-status"]').textContent,
    "Checking login launch status…");
  const secondBody = document.createElement("main");
  document.body.appendChild(secondBody);
  surface.renderSettingsWindow(secondBody, { id: "settings-second", title: "Settings" });
  assert.equal(sent.filter(message => message.kind === "get_autostart_status").length, 1,
    "another mount does not duplicate a pending status read");
  secondBody.remove();
  const draft = body.querySelector('[aria-label="Allowed labels"]');
  draft.value = "keep-my-draft";
  assert.equal(surface.customAgentsModel.read().catalog.loading, true);
  sent.length = 0;
  surface.resyncSettings();
  assert.deepEqual(sent, [
    { kind: "get_project_environment_set" },
    { kind: "list_issue_monitor" }, { kind: "get_repository_labels", refresh: false }, { kind: "get_execution_environments" },
    { kind: "list_supported_agents" }, { kind: "get_system_settings" }, { kind: "get_machine_settings" },
    { kind: "get_update_settings" }, { kind: "get_board_auth_status" },
    { kind: "get_autostart_status" }, { kind: "list_custom_agents" },
    { kind: "list_agent_backends", agent: "claudeCode" },
    { kind: "list_agent_backends", agent: "codex" },
    { kind: "get_setup_checks" },
  ]);
  assert.equal(body.querySelector('[aria-label="Allowed labels"]'), draft);
  assert.equal(draft.value, "keep-my-draft");
  sent.length = 0;
  body.remove();
  surface.resyncSettings();
  assert.deepEqual(sent, [{ kind: "get_system_settings" }], "only shared Works presentation settings are read without a Settings mount");
});

test("Issue #5531: recovered System snapshots preserve unsaved provider and OAuth inputs", () => {
  const { surface, body, window, flush } = createSettingsHarness();
  surface.applySystemSettingsEvent({ kind: "system_settings", board_provider: "slack" });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const secret = body.querySelector('input[type="password"]');
  const port = body.querySelector(".board-oauth-port-form input");
  secret.value = "unsaved-secret";
  secret.dispatchEvent(new window.Event("input", { bubbles: true }));
  port.value = "9876";
  port.dispatchEvent(new window.Event("input", { bubbles: true }));
  surface.resyncSettings();
  surface.applyBoardAuthStatus({ oauth_redirect_port: 8765 });
  flush();
  assert.equal(body.querySelector('input[type="password"]'), secret);
  assert.equal(secret.value, "unsaved-secret");
  assert.equal(body.querySelector(".board-oauth-port-form input"), port);
  assert.equal(port.value, "9876");
  body.querySelector(".board-config-form button").click();
  body.querySelector(".board-oauth-port-form button").click();
  surface.renderSystemPanelInAllSettingsWindows();
  assert.notEqual(body.querySelector('input[type="password"]'), secret,
    "explicit saves allow the next authoritative snapshot to render");
  assert.equal(body.querySelector('input[type="password"]').value, "");
});

test("Issue #5531: dirty provider drafts keep autostart pending and error state synchronized", () => {
  const { surface, body, window, sent } = createSettingsHarness();
  surface.applySystemSettingsEvent({ kind: "system_settings", board_provider: "slack" });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  surface.applyAutostartStatus({ enabled: false });
  surface.applySystemSettingsEvent({ kind: "system_settings_updated" });
  surface.renderSystemPanelInAllSettingsWindows();
  const secret = body.querySelector('input[type="password"]');
  secret.value = "unsaved-secret";
  secret.dispatchEvent(new window.Event("input", { bubbles: true }));
  const port = body.querySelector(".board-oauth-port-form input");
  port.value = "9876";
  port.dispatchEvent(new window.Event("input", { bubbles: true }));
  const autostart = body.querySelector('input[id$="-settings-system-autostart"]');
  autostart.checked = true;
  autostart.dispatchEvent(new window.Event("change"));
  const pendingDisabled = autostart.disabled;
  const status = body.querySelector('[data-role="autostart-settings-status"]');
  assert.equal(status.textContent, "Saving…");
  sent.length = 0;
  surface.resyncSettings();
  assert.equal(sent.filter(message => message.kind === "get_autostart_status").length, 1);
  assert.equal(sent.some(message => message.kind === "update_autostart"), false,
    "recovery probes status without retrying the pending mutation");
  assert.equal(surface.systemSettingsModel.read().autostartPending, true);
  surface.applyAutostartError({ message: "Login launch could not be saved." });
  assert.equal(autostart.checked, false, "a failed write restores the authoritative checkbox value");
  assert.equal(autostart.disabled, false, "the error releases the pending checkbox");
  assert.equal(pendingDisabled, true, "the checkbox is disabled while its write is pending");
  assert.equal(status.textContent, "Login launch could not be saved.");
  assert.equal(status.dataset.kind, "error");
  assert.equal(body.querySelector('[data-role="system-settings-status"]').textContent,
    "Saved system settings.");
  surface.resyncSettings();
  assert.equal(autostart.disabled, true, "a recovery query disables the known checkbox until its reply");
  assert.equal(status.textContent, "Checking login launch status…");
  surface.applyAutostartStatus({ enabled: true });
  assert.equal(autostart.checked, true);
  assert.equal(autostart.disabled, false);
  assert.equal(status.textContent, "");
  assert.equal(status.dataset.kind, undefined);
  assert.equal(body.querySelector('input[type="password"]'), secret);
  assert.equal(secret.value, "unsaved-secret");
  assert.equal(port.value, "9876");
});

test("Supported Agents renders the catalog, identifiers, versions, and install actions", () => {
  const { document } = parseHTML("<html><body><section></section></body></html>");
  const panel = document.querySelector("section");
  const render = loadFunctionWithDeps("renderSupportedAgentsPanel", ["supportedAgentVersion"]);
  render(panel, [
    { id: "claude", name: "Claude Code", installed: true, installed_version: "2.1.0" },
    { id: "codex", name: "Codex", installed: true, installed_version: null },
    { id: "grok", name: "Grok Build", installed: false, installed_version: null, install_supported: true },
  ]);
  const rows = panel.querySelectorAll("[data-agent-id]");
  assert.equal(rows.length, 3);
  assert.match(rows[0].textContent, /Claude Code.*Installed.*2\.1\.0/);
  assert.equal(rows[1].children[2].textContent, "Unknown");
  assert.match(rows[1].children[2].title, /version unavailable/i);
  assert.match(rows[2].textContent, /Grok Build.*Not installed/);
  assert.equal(rows[2].children[2].textContent, "Not installed");
  assert.match(rows[0].textContent, /\(claude\)/);
  assert.equal(rows[2].querySelector("button")?.getAttribute("aria-label"), "Install Grok Build");
  assert.equal(panel.querySelectorAll("th[scope='col']").length, 5);
  render(panel, null);
  assert.match(panel.textContent, /Loading agent detection/);
  assert.equal(panel.querySelectorAll("[data-agent-id]").length, 0);
});

test("Issue #5594 normalizes the five reported CLI outputs without losing diagnostic details", () => {
  const normalize = loadFunction("supportedAgentVersion");
  const examples = [
    ["2.1.301 (Claude Code)", "2.1.301"],
    ["codex-cli 0.162.1", "0.162.1"],
    ["grok 1.0.46 (2765805b9442) [stable]", "1.0.46"],
    ["OpenClaw 2026.3.23-2 (7ffe7e4)", "2026.3.23-2"],
    ["Unknown (version unavailable)", null],
  ];
  for (const [raw, version] of examples) assert.equal(normalize(raw), version, raw);
  const { document } = parseHTML("<section></section>");
  const panel = document.querySelector("section");
  const render = loadFunctionWithDeps("renderSupportedAgentsPanel", ["supportedAgentVersion"]);
  render(panel, examples.map(([raw], index) => ({
    id: String(index), name: "Agent", installed: true, installed_version: raw,
    update_check_error: "Release channel cannot be verified. Run the native updater manually.",
  })));
  for (const [index, row] of [...panel.querySelectorAll("tbody tr")].entries()) {
    assert.equal(row.children[2].textContent, examples[index][1] || "Unknown");
    assert.equal(row.children[2].title, examples[index][0]);
    assert.equal(row.children[3].textContent, "Unknown");
    assert.match(row.children[3].title, /Release channel cannot be verified/);
  }
});

test("Supported Agents sends maintenance requests and exposes failures and automatic update conditions", () => {
  const { document, Event } = parseHTML("<html><body><section></section></body></html>");
  const panel = document.querySelector("section");
  const render = loadFunctionWithDeps("renderSupportedAgentsPanel", ["supportedAgentVersion"]);
  const messages = [];
  const agents = [
    { id: "opencode", name: "OpenCode", installed: false, install_supported: true },
    { id: "grok", name: "Grok Build", installed: true, installed_version: "1.0.0", available_version: "2.0.0", update_available: true },
  ];
  const options = { send: (message) => messages.push(message), autoUpdate: false };
  render(panel, agents, options);
  const install = panel.querySelector('[aria-label="Install OpenCode"]');
  assert.ok(install, "a missing supported agent needs an Install action");
  assert.equal(install.textContent, "Install");
  assert.equal(panel.querySelector('[aria-label="Update Grok Build"]').textContent, "Update");
  install.click();
  panel.querySelector('[aria-label="Update Grok Build"]').click();
  const automatic = panel.querySelector('[aria-label="Automatically update agents"]');
  assert.equal(automatic.checked, false);
  automatic.checked = true;
  automatic.dispatchEvent(new Event("change"));
  assert.deepEqual(messages, [
    { kind: "maintain_supported_agent", agent_id: "opencode", action: "install" },
    { kind: "maintain_supported_agent", agent_id: "grok", action: "update" },
    { kind: "set_agent_auto_update", enabled: true },
  ]);
  assert.match(panel.textContent, /next.*startup/i);
  assert.match(panel.textContent, /installed agents with a verified update route/i);
  // Issue #7744: only the windows running a tool hold back its maintenance.
  assert.match(panel.textContent, /refused while an agent window is running that tool/i);
  const supportedAgentsModel = createUiStateStore({
    agents, autoUpdate: false, maintenanceByAgent: {},
  });
  const handlers = Function("supportedAgentsModel", "send", `
    ${extractFunctionSource(settingsSource, "supportedAgentPanelOptions")}
    ${extractFunctionSource(settingsSource, "applySupportedAgentList")}
    ${extractFunctionSource(settingsSource, "applySupportedAgentMaintenance")}
    return { supportedAgentPanelOptions, applySupportedAgentList, applySupportedAgentMaintenance };
  `)(supportedAgentsModel, message => messages.push(message));
  let renders = 0;
  supportedAgentsModel.subscribe(state => state, state => {
    renders += 1;
    render(panel, state.agents, handlers.supportedAgentPanelOptions());
  });
  handlers.applySupportedAgentMaintenance({ agent_id: "opencode", pending: true, message: "Installing OpenCode…" });
  assert.equal(panel.querySelector('[aria-label="Install OpenCode"]').disabled, true);
  assert.equal(panel.querySelector('[aria-label="Update Grok Build"]').disabled, true);
  handlers.applySupportedAgentList({ agents, auto_update: false, maintenance_pending: false });
  assert.equal(panel.querySelector('[aria-label="Install OpenCode"]').disabled, false,
    "an authoritative snapshot recovers a missed completion notification");
  handlers.applySupportedAgentMaintenance({ agent_id: "",
    pending: false, success: false, message: "Cannot save automatic updates. Check configuration permissions and retry.",
  });
  assert.equal(panel.querySelector('[aria-label="Automatically update agents"]').checked, false);
  assert.match(panel.querySelector('[role="alert"]').textContent, /Cannot save automatic updates/);
  const retry = panel.querySelector('[aria-label="Automatically update agents"]');
  retry.checked = true;
  const rendersBeforeRetry = renders;
  retry.dispatchEvent(new Event("change"));
  assert.equal(renders, rendersBeforeRetry + 1, "synchronous model subscribers see the local draft");
  assert.equal(supportedAgentsModel.read().autoUpdate, false, "confirmed settings wait for the backend");
  assert.equal(supportedAgentsModel.read().autoUpdateDraft, true);
  assert.equal(retry.checked, true);
  handlers.applySupportedAgentList({ agents, auto_update: true, maintenance_pending: false });
  assert.ok(!panel.querySelector('[role="alert"]'), "a successful retry clears the prior setting-save error");
  assert.equal(panel.querySelector('[aria-label="Automatically update agents"]').checked, true);
  handlers.applySupportedAgentMaintenance({ agent_id: "opencode", pending: false, success: false, message: "Registry unavailable. Check your connection and retry." });
  assert.match(panel.querySelector('[role="alert"]').textContent, /Check your connection and retry/);
  const result = panel.querySelector('[data-agent-maintenance-id="opencode"]');
  assert.ok(result, "maintenance guidance needs an agent-labelled result");
  assert.equal(result.parentNode, panel, "long recovery instructions must stay outside clipped table cells");
  assert.match(result.textContent, /^OpenCode: Registry unavailable/);
  assert.equal(result.title, result.textContent);
  assert.match(componentsCss, /\.settings-agent-maintenance-result\s*\{[^}]*overflow-wrap:\s*anywhere/s);
  assert.equal(panel.querySelector('[aria-label="Install OpenCode"]').disabled, false);
  agents[1].installed_version = "grok 2.0.0";
  agents[1].update_available = false;
  agents[1].up_to_date = true;
  handlers.applySupportedAgentList({ agents, auto_update: true, maintenance_pending: false });
  assert.match(panel.querySelector('[data-agent-id="grok"]').textContent, /Latest/);
  assert.equal(panel.querySelector('[aria-label="Update Grok Build"]'), null);
});

test("Supported Agents batches catalogs while local operations and authoritative recovery stay current", () => {
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const { surface, body, document, window, sent } = createSettingsHarness({
    scheduleFrame(callback) { frames.add(callback); return () => frames.delete(callback); },
    onSend(message) {
      if (message.kind === "maintain_supported_agent") {
        for (const host of [body, second]) {
          assert.equal(host.querySelector('[aria-label="Install OpenCode"]').disabled, true,
            "all mounts disable maintenance actions before sending");
        }
      }
    },
  });
  surface.renderSettingsWindow(body, { id: "supported-first", title: "Settings" });
  const second = document.createElement("main");
  document.body.appendChild(second);
  surface.renderSettingsWindow(second, { id: "supported-second", title: "Settings" });
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [] });
  const agents = [{ id: "opencode", name: "OpenCode", installed: false, install_supported: true }];
  surface.applySupportedAgentList({ agents, auto_update: false });
  flush();
  const panels = [body, second].map(host => host.querySelector('[data-settings-panel="supported-agents"]'));
  const tables = panels.map(panel => panel.querySelector("table"));
  const draws = [0, 0];
  panels.forEach((panel, index) => {
    const append = panel.appendChild.bind(panel);
    panel.appendChild = node => { if (node.tagName === "TABLE") draws[index]++; return append(node); };
  });
  for (let index = 0; index < 50; index++) {
    surface.applySupportedAgentList({ agents: [{ ...agents[0], name: `OpenCode ${index}` }], auto_update: false });
  }
  assert.deepEqual(draws, [0, 0], "catalog burst leaves DOM unchanged until the frame");
  assert.equal(panels[0].querySelector("table"), tables[0]);
  assert.equal(frames.size, 1);
  assert.equal(surface.supportedAgentsModel.read().agents[0].name, "OpenCode 49",
    "registration catalog readers observe the latest immutable tool snapshot before paint");
  // The pending snapshot must not overwrite a later local checkbox edit.
  const automatic = panels[0].querySelector('[aria-label="Automatically update agents"]');
  automatic.checked = true;
  automatic.dispatchEvent(new window.Event("change"));
  assert.deepEqual(draws, [0, 0], "local toggle commits without synchronous DOM reconstruction");
  flush();
  assert.deepEqual(draws, [1, 1]);
  for (const panel of panels) {
    assert.match(panel.textContent, /OpenCode 49/);
    assert.equal(panel.querySelector('[aria-label="Automatically update agents"]').checked, true);
  }
  assert.equal(panels[0].querySelector('[aria-label="Automatically update agents"]'), automatic);
  surface.applySupportedAgentMaintenance({ agent_id: "", pending: false, success: false, message: "Save denied" });
  flush();
  assert.equal(automatic.checked, false, "global failure alone rolls back the unconfirmed toggle");
  assert.match(panels[0].querySelector('[role="alert"]').textContent, /Save denied/);
  surface.applySupportedAgentList({ agents, auto_update: false });
  // A late mount draws current state synchronously and does not skip pending siblings.
  const late = document.createElement("main");
  document.body.appendChild(late);
  surface.renderSettingsWindow(late, { id: "supported-late", title: "Settings" });
  const lateTable = late.querySelector('[data-settings-panel="supported-agents"] table');
  assert.match(lateTable.textContent, /OpenCode/);
  flush();
  assert.equal(late.querySelector('[data-settings-panel="supported-agents"] table'), lateTable);
  assert.equal(panels[0].querySelector('[role="alert"]'), null);
  panels[0].querySelector('[aria-label="Install OpenCode"]').click();
  const before = [...draws];
  flush();
  assert.deepEqual(draws, before, "the frame skips the snapshot already rendered before maintenance send");
  assert.deepEqual(sent.filter(message => message.kind === "maintain_supported_agent"), [
    { kind: "maintain_supported_agent", agent_id: "opencode", action: "install" },
  ]);
  second.remove();
  const detachedDraws = draws[1];
  surface.applySupportedAgentList({ agents, auto_update: true });
  flush();
  assert.equal(draws[1], detachedDraws);
  assert.equal(automatic.checked, true);
  const beforeUnrelated = [...draws];
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "ja" });
  flush();
  assert.deepEqual(draws, beforeUnrelated);
});

test("Supported Agents uses the shared Settings tab and refreshes from its backend snapshot", () => {
  const { surface, body } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  assert.equal(body.querySelector('[data-settings-tab="supported-agents"]').textContent, "Supported Agents");
  assert.match(settingsSource, /linkSettingsPanel\(panelSupportedAgents, windowData\.id, "supported-agents"\)/);
  assert.match(settingsSource, /send\(\{\s*kind:\s*"list_supported_agents"\s*\}\)/);
  assert.match(appSource, /case "supported_agent_list":[\s\S]{0,200}applySupportedAgentList\(event\)/);
  assert.match(appSource, /case "supported_agent_maintenance":[\s\S]{0,200}applySupportedAgentMaintenance\(event\)/);
  assert.match(extractFunctionSource(appSource, "handleSocketOpen"), /requestSupportedAgentRefresh\(\)/);
  const messages = [];
  const bodies = new Set();
  const refresh = Function("settingsWindowBodies", "purgeDetachedSettingsBodies", "send", `
    ${extractFunctionSource(settingsSource, "requestSupportedAgentRefresh")}
    return requestSupportedAgentRefresh;
  `)(bodies, () => {}, message => messages.push(message));
  refresh();
  assert.equal(messages.length, 0, "reconnect without Settings does not probe agent metadata");
  bodies.add({});
  refresh();
  assert.deepEqual(messages, [{ kind: "list_supported_agents" }]);
});

test("Supported Agents table uses Operator tokens in both themes", () => {
  const table = componentsCss.match(/:root\[data-theme\]\s+\.settings-supported-agents\s*\{([^}]*)\}/);
  assert.ok(table, "Supported Agents table must use the shared dual-theme scope");
  assert.match(table[1], /var\(--font-body\)/);
  assert.match(table[1], /var\(--color-text\)/);
  const cells = componentsCss.match(/\.settings-supported-agents td\s*\{([^}]*)\}/);
  assert.ok(cells, "Supported Agents cells must have token-based spacing");
  assert.match(cells[1], /var\(--space-/);
  assert.match(cells[1], /var\(--color-border\)/);
  assert.doesNotMatch(table[1] + cells[1], /#[\da-f]{3,8}\b|\brgba?\(/i);
  assert.match(table[1], /table-layout:\s*fixed/);
  assert.match(cells[1], /white-space:\s*nowrap/);
  assert.match(cells[1], /text-overflow:\s*ellipsis/);
  const button = componentsCss.match(/\.settings-supported-agents \.wizard-button\s*\{([^}]*)\}/);
  assert.ok(button, "action buttons need a shared width and one-line labels");
  assert.match(button[1], /width:/);
  assert.match(button[1], /white-space:\s*nowrap/);
  assert.doesNotMatch(button[1], /#[\da-f]{3,8}\b|\brgba?\(/i);
});

test("two Settings System panels keep labels associated with controls in their own window", () => {
  const { document } = parseHTML(`<main><section id="settings-left-system"></section><section id="settings-right-system"></section></main>`);
  const scopeSettingsControlIds = loadFunction("scopeSettingsControlIds");
  const panels = [...document.querySelectorAll("section")];
  for (const panel of panels) {
    panel.innerHTML = '<label for="settings-system-language">Output Language</label><select id="settings-system-language"><option>English</option></select>';
    scopeSettingsControlIds(panel);
    const target = panel.querySelector("label").getAttribute("for");
    assert.equal(document.getElementById(target), panel.querySelector("select"));
  }
  assert.notEqual(panels[0].querySelector("select").id, panels[1].querySelector("select").id);
});

test("components.css declares the settings tab and panel surfaces under :root[data-theme]", () => {
  // Every Settings primitive must live inside the dual-theme scope so it
  // honors Dark Operator / Light Drafting alongside the rest of the shell.
  for (const klass of [
    ".settings-root",
    ".settings-toolbar",
    ".settings-heading",
    ".settings-tabs",
    ".settings-tab",
    ".settings-panel",
    ".settings-section",
    ".settings-select",
    ".settings-checkbox-label",
    ".settings-checkbox",
    ".settings-help",
    ".settings-status",
  ]) {
    const pattern = new RegExp(
      `:root\\[data-theme\\]\\s+${klass.replace(".", "\\.")}\\b`,
    );
    assert.match(
      componentsCss,
      pattern,
      `expected components.css to define ${klass} under :root[data-theme]`,
    );
  }
});

test("settings-tab uses Operator color/space tokens (no hardcoded colors)", () => {
  // Pull the .settings-tab declaration block and verify it threads design
  // tokens, not raw color literals — this is the contract that prevents
  // patchwork-style additions from drifting away from the design system.
  const block = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-tab\s*\{([\s\S]*?)\}/,
  );
  assert.ok(block, "expected .settings-tab block in components.css");
  const body = block[1];
  assert.match(body, /var\(--color-surface-elevated\)/);
  assert.match(body, /var\(--color-border\)/);
  assert.match(body, /var\(--color-text\)/);
  assert.match(body, /var\(--font-body\)/);
  assert.match(body, /var\(--radius-md\)/);
  // No raw hex / rgb literals snuck in.
  assert.doesNotMatch(body, /#[0-9a-fA-F]{3,8}\b/, "no hex color literals");
  assert.doesNotMatch(body, /\brgb\(/, "no raw rgb() literals");
});

test("Settings keeps grouped navigation beside a flexible content pane", () => {
  const toolbarBlock = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-toolbar\s*\{([\s\S]*?)\}/,
  );
  assert.ok(toolbarBlock, "expected .settings-toolbar block in components.css");
  assert.match(
    toolbarBlock[1],
    /flex-wrap:\s*wrap/,
    "settings toolbar must wrap instead of clipping the tab strip",
  );

  const tabsBlock = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-tabs\s*\{([\s\S]*?)\}/,
  );
  assert.ok(tabsBlock, "expected .settings-tabs block in components.css");
  assert.match(tabsBlock[1], /flex-direction:\s*column/);
  assert.match(tabsBlock[1], /min-width:\s*0/);
  assert.match(tabsBlock[1], /overflow-y:\s*auto/);
  assert.match(componentsCss, /\.settings-layout\s*\{[^}]*grid-template-columns:[^}]*minmax\(0, 1fr\)/);
  assert.match(componentsCss, /\.settings-field\s*\{[^}]*align-items:\s*center/);
  assert.match(componentsCss, /\.settings-body\s*\{[^}]*overflow:\s*auto/);
  assert.match(componentsCss, /@media\s*\(max-width:\s*600px\)[\s\S]*?\.settings-layout\s*\{[^}]*grid-template-columns:\s*minmax\(0, 1fr\)/);
});

test("settings-tab[aria-selected=true] uses the accent tint", () => {
  // The active state must inherit the Operator accent so the tab strip
  // picks up the same accent as Project Bar / Sidebar Layers / etc.
  const block = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-tab\[aria-selected="true"\]\s*\{([\s\S]*?)\}/,
  );
  assert.ok(
    block,
    "expected .settings-tab[aria-selected=true] block in components.css",
  );
  assert.match(block[1], /var\(--color-accent\)/);
});

test("settings-select uses --color-focus-ring on focus-visible", () => {
  // Focus visibility must reuse the same accent as the rest of the app.
  const block = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-select:focus-visible\s*\{([\s\S]*?)\}/,
  );
  assert.ok(block, "expected .settings-select:focus-visible block");
  assert.match(block[1], /var\(--color-focus-ring\)/);
});

function createAgentsPmSettingsHarness(pmSettingsPanel = null) {
  const { document } = parseHTML("<!doctype html><body><main></main></body>");
  const options = { scheduleFrame: () => () => {} };
  const surface = createAgentsSurface({
    document,
    rosterModel: createUiStateStore({ revision: 1, members: [], past_contributors: [] }, options),
    activityModel: createUiStateStore({ agents: [], count: 0 }, options),
    windowCatalogModel: createUiStateStore({ catalog: { appState: { tabs: [] }, version: 1 } }, options),
    pmSettingsPanel,
  });
  document.querySelector("main").append(surface.element);
  return { document, surface };
}

test("Settings opens on General with the machine tabs first, then tools and the project", () => {
  const { surface, body } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const groups = [...body.querySelectorAll(".settings-tab-group")].map(group =>
    [...group.querySelectorAll('[role="tab"]')].map(tab => tab.textContent));
  assert.deepEqual(groups, [
    ["General", "PM", "Work", "Environment variables", "Notifications & Board", "Measurement", "System"],
    ["Supported Agents", "Custom Agents", "Agent Backends", "Usage & Limits"],
    ["This project", "Hook Center"],
  ]);
  assert.match(body.querySelector('[data-settings-scope="project"]').textContent, /Project settings · Project A/);
  const shown = () => [...body.querySelectorAll('[role="tabpanel"]')]
    .filter(panel => !panel.classList.contains("hidden")).map(panel => panel.dataset.settingsPanel);
  assert.deepEqual(shown(), ["general"]);
  assert.equal(body.querySelector('[data-settings-tab="general"]').getAttribute("aria-selected"), "true");
  body.querySelector('[data-settings-tab="metrics"]').click();
  assert.deepEqual(shown(), ["metrics"]);
  for (const tab of body.querySelectorAll('[role="tab"]')) {
    assert.ok(body.querySelector(`[id="${tab.getAttribute("aria-controls")}"][role="tabpanel"]`), tab.textContent);
  }
});

test("every machine setting has one place", () => {
  const { surface, body } = createSettingsHarness();
  surface.applySystemSettingsEvent({ kind: "system_settings", agent_resource: { preset: "custom" } });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const titles = id => [...body.querySelectorAll(`[data-settings-panel="${id}"] .settings-row-title`)].map(title => title.textContent);
  assert.deepEqual(titles("general"), ["Theme", "Output Language", "Terminal shell", "Settings folder",
    "Auto-apply updates", "Keyboard shortcuts", "Review first-run setup", "GitHub", "Git", "Agent tools"]);
  assert.deepEqual(titles("pm"), ["Agents"]);
  assert.deepEqual(titles("work"), ["Agent limit", "Isolate agent process trees", "Resource preset", "Agent process priority",
    "CPU limit per agent (%, Windows)", "Build parallelism per agent (jobs)", "Trust gwt-managed Codex hooks", "Monitor output lines"]);
  assert.deepEqual(titles("board"), ["Board provider"]);
  assert.deepEqual(titles("metrics"), ["Always-on measurement", "Keep measurements for"]);
  assert.deepEqual(titles("system"), ["Menu bar icon", "Launch GWT at login", "Logs"]);
  for (const label of body.querySelectorAll("label.settings-row-title")) {
    assert.ok(body.querySelector(`[id="${label.getAttribute("for")}"]`), `${label.textContent} names its control`);
  }
});

const MACHINE = { kind: "machine_settings", settings_directory: "~/.gwt", terminal_shell: null,
  terminal_shells: ["/bin/zsh", "/opt/homebrew/bin/fish"], measurement_enabled: true, measurement_retention_days: 30 };

test("the terminal shell and measurement settings save one field and follow the answer", () => {
  const { surface, body, window, sent } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const setting = name => body.querySelector(`[data-machine-setting="${name}"]`);
  const status = () => body.querySelector('[data-role="system-settings-status"]').textContent;
  assert.ok(setting("shell").disabled && setting("measurement").disabled && setting("retention").disabled, "unknown settings cannot be changed");
  surface.applyMachineSettings(MACHINE);
  assert.equal(setting("directory").textContent, "~/.gwt");
  assert.deepEqual([...setting("shell").querySelectorAll("option")].map(option => option.textContent),
    ["Automatic (login shell)", "zsh", "fish"]);
  assert.equal(status(), "", "a read claims no save");

  setting("shell").value = "/opt/homebrew/bin/fish";
  setting("shell").dispatchEvent(new window.Event("change"));
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", terminal_shell: "/opt/homebrew/bin/fish" });
  surface.applyMachineSettings({ ...MACHINE, terminal_shell: "/opt/homebrew/bin/fish" });
  assert.equal(surface.systemSettingsModel.read().statusMessage, "Saved.");

  setting("measurement").checked = false;
  setting("measurement").dispatchEvent(new window.Event("change"));
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", measurement_enabled: false });
  assert.equal(setting("retention-note").hidden, true);
  surface.applyMachineSettings({ ...MACHINE, measurement_enabled: false });
  assert.equal(setting("retention").disabled, true);
  assert.equal(setting("retention-note").hidden, false, "the row says why it cannot be used");

  surface.applyMachineSettings({ ...MACHINE, error: "this shell is not available on this computer" });
  assert.match(surface.systemSettingsModel.read().statusMessage, /not saved: this shell is not available/);
  assert.equal(setting("measurement").checked, true, "a refused change shows the saved state");
});

test("a saved shell that is gone and a retention set in the config file stay visible", () => {
  const { surface, body } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  surface.applyMachineSettings({ ...MACHINE, terminal_shell: "/opt/old/fish", measurement_retention_days: 0 });
  const options = name => [...body.querySelector(`[data-machine-setting="${name}"]`).querySelectorAll("option")]
    .map(option => option.textContent);
  assert.equal(options("shell").at(-1), "fish (not found)");
  assert.match(body.querySelector('[data-machine-setting="shell-note"]').textContent, /new terminals use Automatic/);
  assert.equal(options("retention").at(-1), "Keep everything");
});

test("the environment tab mounts its sets once, when it opens for the first time", () => {
  const mounted = [];
  const { surface, body } = createSettingsHarness({ mountEnvironmentSets: (windowData, host) => {
    mounted.push(windowData.id);
    host.innerHTML = '<div class="profile-root"></div>';
  } });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  assert.deepEqual(mounted, [], "no environment value is read before");
  const tab = id => body.querySelector(`[data-settings-tab="${id}"]`);
  tab("environment").click();
  tab("general").click();
  tab("environment").click();
  assert.deepEqual(mounted, ["settings"]);
});

test("Agent limit says what Auto allows now and what holds it there", () => {
  const { surface, body, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const note = status => {
    surface.applyIssueSettingsStatus(status, "/projects/A");
    flush();
    return body.querySelector("[data-agent-limit-note]").textContent;
  };
  const capacity = { measurement_complete: true, recommended_worker_limit: 3, limiting_constraint: "ram" };
  assert.equal(note({ max_active_agents: 3, agent_capacity: capacity }), "Auto now allows 3 agents, held by memory.");
  assert.equal(note({ max_active_agents: 1, agent_capacity: { measurement_complete: false } }),
    "Auto now allows 1 agent. Measuring what this computer can carry…");
  assert.equal(note({ max_active_agents: 8, max_active_agents_override: 8, agent_capacity: capacity }),
    "Fixed at 8 agents. Auto would allow 3 agents now. Lower it if this computer slows down.");
});

test("General says what gwt lacks and how to fix it, and checks only when shown or asked", () => {
  const { surface, body, window, sent } = createSettingsHarness();
  const checks = () => sent.filter(message => message.kind === "get_setup_checks").length;
  const part = name => body.querySelector(`[data-setup-part="${name}"]`);
  const answer = (github, git = { id: "git", state: "ready", account: "Aoi", email: "aoi@example.test" }) => {
    part("check").click();
    surface.applySetupChecks({ kind: "setup_checks", checks: [{ id: "claude", state: "ready" },
      { id: "codex", state: "missing", reason: "not_installed" }, { id: "github", ...github }, git] });
  };
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  assert.equal(checks(), 1);
  assert.equal(part("github").textContent, "Checking…");
  surface.applySetupChecks({ kind: "setup_checks", checks: [] });

  answer({ state: "ready", account: "octo" });
  assert.equal(part("github").textContent, "Signed in as octo.");
  assert.equal(part("github-command").hidden, true);
  assert.equal(part("git").textContent, "Changes are recorded as Aoi <aoi@example.test>.");
  assert.equal(part("tools").textContent, "Claude Code: signed in · Codex: not installed");

  answer({ state: "missing", reason: "not_signed_in" });
  assert.match(part("github").textContent, /Not signed in/);
  assert.match(part("github-command").textContent, /^gh auth login /);
  assert.equal(part("github-terminal").hidden, false);
  answer({ state: "missing", reason: "permission_needed", account: "octo", missing: ["workflow"] });
  assert.match(part("github").textContent, /as octo without a permission gwt needs: workflow/);
  assert.match(part("github-command").textContent, /^gh auth refresh /);
  answer({ state: "unknown", reason: "offline" }, { id: "git", state: "missing", reason: "identity_needed" });
  assert.equal(part("github").textContent, "Could not check: this computer is offline.");
  assert.equal(part("github").classList.contains("settings-row-attention"), false, "unknown is not missing");
  assert.match(part("git").textContent, /no name or email/);

  part("git-change").click();
  part("git-name").value = " Aoi ";
  part("git-email").value = "aoi@example.test";
  part("git-form").dispatchEvent(new window.Event("submit", { cancelable: true }));
  assert.deepEqual(sent.at(-1), { kind: "save_git_identity", name: "Aoi", email: "aoi@example.test" });
  surface.applySetupChecks({ kind: "first_run_setup_error", message: "Enter an email address." });
  assert.equal(part("error").textContent, "Enter an email address.");
  assert.equal(part("git-form").hidden, false, "a refused save keeps the form");
  part("git-form").dispatchEvent(new window.Event("submit", { cancelable: true }));
  surface.applySetupChecks({ kind: "setup_checks", checks: [{ id: "git", state: "ready", account: "Aoi", email: "aoi@example.test" }] });
  assert.equal(part("git-form").hidden, true);

  const before = checks();
  for (const id of ["work", "general", "system"]) body.querySelector(`[data-settings-tab="${id}"]`).click();
  assert.equal(checks(), before, "moving between tabs checks nothing again");
});

test("opening Settings on another section checks nothing", () => {
  const { surface, body, document, sent } = createSettingsHarness();
  document.dispatchEvent(new document.defaultView.CustomEvent("settings:open", { detail: { section: "issues" } }));
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  assert.equal(sent.filter(message => message.kind === "get_setup_checks").length, 0);
});

test("a saved message leaves with the tab it belongs to and an error stays", () => {
  const { surface, body, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const message = () => { flush(); return body.querySelector('[data-role="system-settings-status"]').textContent; };
  surface.applySystemSettingsEvent({ kind: "system_settings_updated" });
  assert.equal(message(), "Saved system settings.");
  body.querySelector('[data-settings-tab="work"]').click();
  assert.equal(message(), "");
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Disk full" });
  body.querySelector('[data-settings-tab="general"]').click();
  assert.equal(message(), "Disk full");
});

test("Settings keeps Custom Agents while Agents owns Project Manager operations", () => {
  const renderSource = extractFunctionSource(settingsSource, "renderSettingsWindow");
  assert.match(renderSource, /toolbar\.className\s*=\s*"settings-toolbar"/);
  assert.match(renderSource, /tabs\.setAttribute\("role",\s*"tablist"\)/);
  assert.match(settingsSource, /\["custom-agents", "Custom Agents"\]/);
  assert.doesNotMatch(settingsSource, /\["project-manager",/);
  const { surface } = createAgentsPmSettingsHarness();
  assert.ok(surface.element.querySelector('[data-role="pm-project-operations"]'));
  surface.dispose();
});

test("Agents mounts and unmounts the shared Project Manager editor controller", () => {
  const mounted = [], unmounted = [];
  const { surface } = createAgentsPmSettingsHarness({
    mount: node => mounted.push(node), unmount: node => unmounted.push(node),
  });
  const host = surface.element.querySelector('[data-role="pm-project-operations"]');
  assert.equal(mounted.length, 1);
  assert.equal(mounted[0], host);
  assert.equal(host.parentElement, surface.element.querySelector(".roster-team"));
  assert.equal(host.isConnected, true);
  assert.match(agentsSource, /pmSettingsPanel\?\.mount\(element\.querySelector\('\[data-role="pm-project-operations"\]'\)\)/);
  assert.doesNotMatch(agentsSource, /set_pm_(?:auto_start|launch_profile|loop_interval)/,
    "Agents must mount the shared editor without duplicating PM event construction");
  surface.dispose();
  assert.deepEqual(unmounted, [host]);
});

test("Project Manager operations belong to an accessible Agents Team tabpanel", () => {
  const { document, surface } = createAgentsPmSettingsHarness();
  const host = surface.element.querySelector('[data-role="pm-project-operations"]');
  assert.equal(host.getAttribute("aria-label"), "Project Manager operations");
  const panel = host.closest('[role="tabpanel"]');
  const tab = document.getElementById(panel.getAttribute("aria-labelledby"));
  assert.equal(tab.getAttribute("role"), "tab");
  assert.equal(tab.getAttribute("aria-controls"), panel.id);
  assert.equal(tab.dataset.tab, "team");
  assert.equal(tab.getAttribute("aria-selected"), "true");
  assert.equal(panel.hidden, false);
  surface.element.querySelector('[data-tab="past"]').click();
  assert.equal(tab.getAttribute("aria-selected"), "false");
  assert.equal(panel.hidden, true);
  tab.click();
  assert.equal(tab.getAttribute("aria-selected"), "true");
  assert.equal(panel.hidden, false);
  surface.dispose();
});

test("settings:open routes Project Manager settings to the existing Agents editor", () => {
  const { document, surface } = createAgentsPmSettingsHarness();
  const framed = [];
  surface.element.querySelector('[data-tab="past"]').click();
  const installSettingsOpenHandler = loadFunctionWithDeps("installSettingsOpenHandler", ["switchSettingsTab"]);
  installSettingsOpenHandler({
    document,
    settingsWindowBodies: new Set(),
    onOpenAgents: () => { framed.push("agents"); surface.openPmSettings(); },
    focusOrSpawnPreset: () => assert.fail("the shared Agents editor must own PM settings"),
    setPendingTarget: () => assert.fail("PM settings must not pend a Settings tab"),
  });
  document.dispatchEvent(new document.defaultView.CustomEvent("settings:open", {
    detail: { target: "project-manager" },
  }));
  assert.deepEqual(framed, ["agents"]);
  assert.equal(surface.element.querySelector('[data-tab="team"]').getAttribute("aria-selected"), "true");
  assert.equal(surface.element.querySelector(".roster-team").hidden, false);
  assert.equal(surface.element.querySelector(".roster-past").hidden, true);
  surface.dispose();
});

test("System tab Language select offers Auto / English / 日本語", () => {
  // SPEC-1933 NFR-005: Language select labels are the single approved
  // exception to the English-only UI rule. Verify all three options exist
  // and use the expected raw values.
  for (const opt of [
    /value:\s*"auto",\s*text:\s*"Auto \(OS locale\)"/,
    /value:\s*"en",\s*text:\s*"English"/,
    /value:\s*"ja",\s*text:\s*"日本語"/,
  ]) {
    assert.match(
      settingsSource,
      opt,
      `Language select missing option: ${opt}`,
    );
  }
});

test("renderSystemPanel sends update_system_settings on select change", () => {
  // The select listener must propagate the new raw value to the backend
  // via the WebSocket protocol (SPEC-1933 FR-007). Verify both the kind
  // and the payload field name.
  assert.match(
    settingsSource,
    /send\(\{\s*kind:\s*"update_system_settings",\s*language:\s*next\s*\}\)/,
    "expected select onChange to send update_system_settings",
  );
});

test("renderSystemPanel exposes Codex managed hook trust opt-in", () => {
  assert.match(
    settingsSource,
    /title:\s*"Trust gwt-managed Codex hooks"/,
    "expected System tab Codex hook trust checkbox label",
  );
  assert.match(
    settingsSource,
    /codexTrustManagedHooks:\s*true/,
    "expected Codex hook trust UI state to default on",
  );
  assert.match(
    settingsSource,
    /checked:\s*state\.codexTrustManagedHooks\s*!==\s*false/,
    "expected unchecked only when config explicitly disables Codex hook trust",
  );
  assert.match(
    settingsSource,
    /send\(\{\s*kind:\s*"update_system_settings",\s*language:\s*systemSettingsModel\.read\(\)\.language\s*\|\|\s*"auto",\s*codex_trust_managed_hooks:\s*next,\s*\}\)/,
    "expected checkbox onChange to send codex_trust_managed_hooks",
  );
});

test("System tab Board provider select offers Local/Slack/Teams as selectable (SPEC-2963)", () => {
  // SPEC-2963 Phase 5: slack/teams are now real, selectable options (sign-in
  // gated rather than disabled "coming soon").
  assert.match(
    settingsSource,
    /id\s*=\s*"settings-system-board-provider"/,
    "expected a Board provider select with the canonical id",
  );
  for (const provider of ["local", "slack", "teams"]) {
    assert.match(
      settingsSource,
      new RegExp(`value:\\s*"${provider}"`),
      `${provider} must be a Board provider option`,
    );
  }
});

test("System tab exposes remote provider sign-in affordance + auth status (SPEC-2963)", () => {
  assert.match(settingsSource, /"board-auth-status"/, "expected an auth status element");
  assert.match(
    settingsSource,
    /kind:\s*"board_provider_sign_in",\s*provider:\s*selectedProvider/,
    "Sign in button must send board_provider_sign_in",
  );
  assert.match(
    settingsSource,
    /kind:\s*"board_provider_sign_out",\s*provider:\s*selectedProvider/,
    "Sign out button must send board_provider_sign_out",
  );
  assert.match(
    settingsSource,
    /kind:\s*"get_board_auth_status"/,
    "panel must fetch board auth status",
  );
  assert.match(
    appSource,
    /case\s+"board_auth_status":/,
    "dispatch must handle board_auth_status",
  );
});

test("System tab exposes remote provider config form that saves via update_board_provider_config (SPEC-2963)", () => {
  // FR-006: client_id / default_channel / tenant_id / secret editable from the
  // UI instead of hand-editing config.toml.
  assert.match(
    settingsSource,
    /board-config-form/,
    "expected a provider config form container",
  );
  assert.match(
    settingsSource,
    /"settings-board-slack-client-id"/,
    "Slack client id input must exist",
  );
  assert.match(
    settingsSource,
    /"settings-board-slack-secret"/,
    "Slack client secret input must exist",
  );
  assert.match(
    settingsSource,
    /"settings-board-teams-tenant-id"/,
    "Teams tenant id input must exist",
  );
  assert.match(
    settingsSource,
    /kind:\s*"update_board_provider_config"/,
    "Save button must send update_board_provider_config",
  );
  // The secret must only be sent when the user typed one (empty box keeps the
  // stored secret), so it is conditional rather than always included.
  assert.match(
    settingsSource,
    /secretInput\.value\.length\s*>\s*0/,
    "secret must be sent only when the user typed a value",
  );
  // Dispatch must store the non-secret config view for prefill.
  assert.match(
    settingsSource,
    /slackClientId:\s*event\.slack_client_id/,
    "dispatch must prefill slack client id from board_auth_status",
  );
  // The secret field clears after Save by design; an explicit saved-state note
  // must make persistence obvious instead of looking like data loss.
  assert.match(
    settingsSource,
    /board-secret-state/,
    "a client-secret saved-state indicator must exist",
  );
  assert.match(
    settingsSource,
    /A client secret is saved/,
    "the saved-state indicator must confirm the secret persisted",
  );
});

test("System tab accepts a Teams channel link without exposing Team ID fields (SPEC-2963 Phase 9)", () => {
  assert.match(
    settingsSource,
    /function\s+parseTeamsChannelLink\(/,
    "expected a helper that parses a copied Teams channel link",
  );
  assert.match(
    settingsSource,
    /function\s+composeTeamsDefaultChannel\(/,
    "expected the parsed Teams link to save as team_id/channel_id",
  );
  assert.match(
    settingsSource,
    /function\s+formatTeamsChannelLink\(/,
    "expected saved team_id/channel_id config to render back into the link field",
  );
  assert.match(
    settingsSource,
    /"settings-board-teams-channel-link"/,
    "Teams channel link paste input must exist",
  );
  assert.doesNotMatch(
    settingsSource,
    /"settings-board-teams-team-id"/,
    "Teams Team ID must not be exposed as a separate input",
  );
  assert.doesNotMatch(
    settingsSource,
    /"settings-board-teams-channel-id"/,
    "Teams Channel ID must not be exposed as a separate input",
  );
  assert.match(
    settingsSource,
    /const\s+parsedTeamsChannel\s*=\s*parseTeamsChannelLink\(\s*teamsChannelLinkValue\s*,?\s*\)/,
    "Save must parse the Teams channel link",
  );
  assert.match(
    settingsSource,
    /default_channel:\s*nextTeamsDefaultChannel/,
    "Save payload must use the parsed or preserved Teams channel",
  );
  assert.match(
    settingsSource,
    /let\s+nextTeamsDefaultChannel\s*=\s*cfg\.teamsDefaultChannel\s*\|\|\s*""/,
    "saving client/tenant settings without a new link must preserve the existing channel",
  );
  assert.match(
    settingsSource,
    /formatTeamsChannelLink\(\s*cfg\.teamsDefaultChannel,\s*cfg\.teamsTenantId,?\s*\)/,
    "saved channel must remain visible in the Teams channel link field after rerender",
  );
});

test("Teams channel helpers parse and rehydrate channel links without losing the saved channel (SPEC-2963 Phase 9)", () => {
  const parseTeamsChannelLink = loadFunction("parseTeamsChannelLink");
  const formatTeamsChannelLink = loadFunctionWithDeps("formatTeamsChannelLink", [
    "parseTeamsDefaultChannel",
  ]);
  const composeTeamsDefaultChannel = loadFunction("composeTeamsDefaultChannel");
  const teamId = "0abf2b52-ada6-40ee-96ba-c8010f5be083";
  const channelId = "19:04685a0564cd4f7eb712f8152167360a@thread.skype";
  const tenantId = "0ff7b59c-80f2-4925-99ca-f6d55b11d31c";
  const defaultChannel = `${teamId}/${channelId}`;

  assert.deepEqual(
    parseTeamsChannelLink(
      `https://teams.microsoft.com/l/channel/${encodeURIComponent(channelId)}/gwt-test?groupId=${teamId}&tenantId=${tenantId}`,
    ),
    { teamId, channelId },
  );
  assert.equal(composeTeamsDefaultChannel(teamId, channelId), defaultChannel);
  assert.deepEqual(parseTeamsChannelLink(formatTeamsChannelLink(defaultChannel, tenantId)), {
    teamId,
    channelId,
  });
  assert.equal(parseTeamsChannelLink("not a Teams link"), null);
});

test("System tab exposes an editable OAuth callback port + redirect URL hint (SPEC-2963 FR-005)", () => {
  // The OAuth redirect must use a fixed, registerable loopback port; the UI
  // exposes it (default 8765) and shows the exact URL to register.
  assert.match(
    settingsSource,
    /"settings-board-oauth-port"/,
    "OAuth callback port input must exist",
  );
  assert.match(
    settingsSource,
    /127\.0\.0\.1:\$\{[^}]+\}\/oauth\/callback/,
    "the redirect URL hint must show http://127.0.0.1:<port>/oauth/callback",
  );
  assert.match(
    settingsSource,
    /kind:\s*"update_board_oauth_port"/,
    "Save port must send update_board_oauth_port",
  );
  assert.match(
    settingsSource,
    /oauthRedirectPort:\s*event\.oauth_redirect_port/,
    "dispatch must prefill the OAuth port from board_auth_status",
  );
});

test("renderSystemPanel sends update_system_settings with board_provider on change (SPEC-2959)", () => {
  assert.match(
    settingsSource,
    /kind:\s*"update_system_settings",[\s\S]*?board_provider:\s*next/,
    "Board provider select onChange must send update_system_settings with board_provider",
  );
});

test("System tab exposes Launch GWT at login autostart control", () => {
  assert.match(
    settingsSource,
    /autostartEnabled:\s*false/,
    "expected System settings state to track autostart enabled status",
  );
  assert.match(
    settingsSource,
    /autostartPreviousEnabled:\s*false/,
    "expected System settings state to retain the previous autostart value for failed updates",
  );
  assert.match(
    settingsSource,
    /autostartEnabled:\s*state\.autostartPending\s*\?\s*state\.autostartPreviousEnabled\s*===\s*true/,
    "expected autostart update errors to restore the last confirmed value",
  );
  assert.match(
    settingsSource,
    /title:\s*"Launch GWT at login"/,
    "expected System tab autostart checkbox label",
  );
  assert.match(
    settingsSource,
    /send\(\{\s*kind:\s*"update_autostart",\s*enabled:\s*next\s*\}\)/,
    "expected autostart checkbox onChange to send update_autostart",
  );
});

test("autostart checking and failures stay local and preserve the last confirmed state", () => {
  const { surface, body, window, sent, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  surface.systemSettingsModel.update(state => ({ ...state, statusMessage: "Saved system settings.", statusKind: "success" }));
  sent.length = 0;
  const render = () => { flush(); return body.querySelector('[data-system-settings-slot="system"]'); };
  const toggle = () => render().querySelector('input[type="checkbox"]');
  assert.equal(toggle().disabled, true, "unknown autostart cannot be changed");
  assert.match(render().textContent, /Checking login launch status/);

  surface.applyAutostartError({ message: "Status query timed out." });
  assert.equal(toggle().disabled, true, "failed initial status remains unknown");
  assert.match(render().textContent, /unavailable.*Status query timed out/i);
  assert.doesNotMatch(render().textContent, /Checking login launch status/);

  surface.applyAutostartStatus({ enabled: true, mechanism: "fixture", install_path: "/fixture/gwt" });
  surface.systemSettingsModel.update(state => ({ ...state, autostartPreviousEnabled: false, autostartChecking: true }));
  surface.applyAutostartError({ message: "Refresh query unavailable." });
  assert.equal(surface.systemSettingsModel.read().autostartEnabled, true, "refresh failure preserves the last confirmed value");
  assert.equal(toggle().disabled, false);
  assert.equal(toggle().checked, true);
  toggle().checked = false;
  toggle().dispatchEvent(new window.Event("change"));
  assert.equal(toggle().disabled, true, "saving disables only the autostart control");
  assert.deepEqual(sent, [{ kind: "update_autostart", enabled: false }]);
  surface.applyAutostartError({ message: "Update denied." });
  assert.equal(toggle().checked, true, "failed update restores the known value");
  assert.equal(toggle().disabled, false, "known status allows retry");
  assert.match(render().textContent, /Update denied/);
  surface.applyAutostartStatus({ enabled: false }, "Saved login launch setting.");
  assert.match(render().textContent, /Saved login launch setting/);
  assert.equal(surface.systemSettingsModel.read().statusMessage, "Saved system settings.");
  assert.equal(surface.systemSettingsModel.read().statusKind, "success");
  const requestSource = extractFunctionSource(settingsSource, "requestSettingsSnapshots");
  assert.match(requestSource, /const shouldRequestAutostartStatus = recovering \|\| \(!autostart\.autostartPending\s*&& !autostart\.autostartChecking\)/,
    "reopening Settings must preserve an in-flight query or update");
  assert.match(requestSource, /if \(shouldRequestAutostartStatus\)\s*\{\s*systemSettingsModel\.update\([\s\S]{0,100}autostartChecking: true/,
    "only a new query starts checking");
  assert.match(requestSource, /if \(shouldRequestAutostartStatus\)\s*\{[\s\S]*?send\(\{ kind: "get_autostart_status" \}\)/,
    "use the same decision when sending the query");
});

test("renderSettingsWindow requests current settings via get_system_settings", () => {
  assert.match(
    settingsSource,
    /send\(\{\s*kind:\s*"get_system_settings"\s*\}\)/,
    "expected renderSettingsWindow to send get_system_settings on open",
  );
  assert.match(
    settingsSource,
    /send\(\{\s*kind:\s*"get_autostart_status"\s*\}\)/,
    "expected renderSettingsWindow to send get_autostart_status on open",
  );
});

test("Frontend dispatches all system_settings and autostart backend events", () => {
  // The dispatch must handle the three reply variants from
  // crates/gwt/src/system_settings.rs: SystemSettings (load),
  // SystemSettingsUpdated (save success), SystemSettingsError (failure).
  for (const kind of [
    /case\s+"system_settings":/,
    /case\s+"system_settings_updated":/,
    /case\s+"system_settings_error":/,
    /case\s+"autostart_status":/,
    /case\s+"autostart_error":/,
  ]) {
    assert.match(
      appSource,
      kind,
      `expected backend event dispatch case: ${kind}`,
    );
  }
});

test("app.js consumes #about hash by opening the About GWT version surface", () => {
  assert.match(
    appSource,
    /window\.addEventListener\(\s*"hashchange",\s*consumeAboutHash/,
    "expected app.js to listen for #about hash changes",
  );
  assert.match(
    appSource,
    /window\.location\.hash\s*===\s*"#about"/,
    "expected app.js to detect #about hash exactly",
  );
  assert.match(
    appSource,
    /releaseNotesWindow\.openAbout\(versionState\.current\s*\|\|\s*null\)/,
    "expected #about to open the About GWT version surface",
  );
});

test("Custom Agents panel keeps the data-role='settings-scroll' hook for the legacy renderer", () => {
  // renderSettingsAgentList queries [data-role='settings-scroll'] to find
  // its target. Moving it onto the Custom Agents panel preserves the
  // existing list/edit flow without rewriting that surface.
  assert.match(
    settingsSource,
    /panelAgents\.dataset\.role\s*=\s*"settings-scroll"/,
    "Custom Agents panel must carry data-role='settings-scroll'",
  );
});

test("Custom Agents panel wires the env editor to update_custom_agent", () => {
  assert.match(
    settingsSource,
    /from "\.\/custom-agent-env-editor\.js"/,
    "settings surface must import the custom agent env editor module",
  );
  assert.match(
    settingsSource,
    /renderCustomAgentEnvEditor\(\{/,
    "renderSettingsAgentList must mount the env editor",
  );
  assert.match(
    settingsSource,
    /kind:\s*"update_custom_agent",\s*agent:\s*updatedAgent/,
    "env editor save must send update_custom_agent with the edited agent",
  );
});

test("switchSettingsTab toggles aria-selected and hidden together", () => {
  // The active / hidden contract: aria-selected on the tab and the .hidden
  // class on every panel except the matching one must change in lockstep.
  // Without this, screen readers and the visual state can desync.
  assert.match(
    settingsSource,
    /aria-selected/,
    "switchSettingsTab must update aria-selected",
  );
  assert.match(
    settingsSource,
    /panel\.classList\.toggle\(\s*"hidden"/,
    "switchSettingsTab must toggle hidden on non-active panels",
  );
});

test("renderSystemPanel exposes agent process-tree resource controls (#3813)", () => {
  assert.match(
    settingsSource,
    /agentResource:\s*\{\s*enabled:\s*true,\s*preset:\s*"automatic",\s*priority:\s*"below-normal",\s*cpuLimitPercent:\s*null,\s*buildJobs:\s*null,?\s*\}/,
    "expected agent resource UI state to default to enabled / automatic preset",
  );
  for (const id of [
    "settings-system-agent-resource-enabled",
    "settings-system-agent-preset",
    "settings-system-agent-priority",
    "settings-system-agent-cpu-limit",
    "settings-system-agent-build-jobs",
  ]) {
    assert.match(
      settingsSource,
      new RegExp(`id(?:\\s*=|:)\\s*"${id}"`),
      `expected agent resource control with id ${id}`,
    );
  }
  assert.match(
    settingsSource,
    /kind:\s*"update_system_settings",\s*language:\s*systemSettingsModel\.read\(\)\.language\s*\|\|\s*"auto",\s*agent_resource:/,
    "expected agent resource controls to send the complete agent_resource object",
  );
  assert.match(
    settingsSource,
    /function parseOptionalPositiveInteger\(/,
    "expected empty numeric inputs to resolve to automatic (null) mode",
  );
  assert.match(
    settingsSource,
    /normalizeAgentResource\(event\.agent_resource, state\.agentResource\)/,
    "expected model commits to normalize agent resource state",
  );
  assert.match(
    settingsSource,
    /presetSelect\.className\s*=\s*"settings-select"/,
    "expected the preset select to reuse the shared settings-select primitive",
  );
  for (const [value, label] of [
    ["automatic", "Automatic (recommended)"],
    ["gui-responsiveness", "Prioritize GUI responsiveness"],
    ["build-speed", "Prioritize build speed"],
    ["custom", "Custom"],
  ]) {
    const escapedLabel = label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    assert.match(
      settingsSource,
      new RegExp(`value:\\s*"${value}",\\s*text:\\s*"${escapedLabel}"`),
      `expected preset option ${value} labelled "${label}"`,
    );
  }
  assert.match(
    settingsSource,
    /customSection\.hidden\s*=\s*agentResource\.preset\s*!==\s*"custom"/,
    "expected numeric / priority controls to be shown only for the Custom preset",
  );
  assert.match(
    componentsCss,
    /\.settings-section\[hidden\]\s*\{\s*display:\s*none;/,
    "expected the hidden attribute to win over the flex display of settings sections",
  );
  assert.doesNotMatch(
    settingsSource,
    /Cargo build jobs/,
    "expected the parallelism control to use generic build vocabulary, not cargo",
  );
  assert.match(
    settingsSource,
    /prioritySelect\.className\s*=\s*"settings-select"/,
    "expected the priority select to reuse the shared settings-select primitive",
  );
  assert.match(
    settingsSource,
    /cpuInput\.className\s*=\s*"settings-input"/,
    "expected numeric inputs to reuse the shared settings-input primitive",
  );
});

test("app.js delegates complete System events to the shared model (#3813)", () => {
  assert.match(appSource, /case "system_settings":\s*case "system_settings_updated":\s*applySystemSettingsEvent\(event\);/);
  assert.match(settingsSource, /agentResource: normalizeAgentResource\(event\.agent_resource, state\.agentResource\)/);
});


test("Works output lines use the System writer and keep invalid or rejected drafts out of the shared setting", () => {
  const { surface, body, window, sent, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const input = () => body.querySelector('[aria-label="Monitor output lines"]');
  assert.ok(input(), "System settings exposes the saved Works line count");
  assert.equal(input().value, "3");
  assert.equal(input().getAttribute("min"), "3"); assert.equal(input().getAttribute("max"), "10"); assert.equal(input().getAttribute("step"), "1");
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "ja" }); flush();
  assert.equal(surface.systemSettingsModel.read().worksPreviewLines, 3);
  input().value = "5"; input().dispatchEvent(new window.Event("change"));
  assert.deepEqual(sent.at(-1), { kind: "update_system_settings", language: "ja", works_preview_lines: 5 });
  assert.equal(surface.systemSettingsModel.read().worksPreviewLines, 3, "only saved backend values reach Works");
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", works_preview_lines: 5 }); flush();
  assert.equal(input().value, "5");
  assert.equal(surface.systemSettingsModel.read().worksPreviewLines, 5);
  const count = sent.length;
  for (const invalid of ["", "2", "11", "4.5"]) {
    input().value = invalid; input().dispatchEvent(new window.Event("change")); flush();
    assert.equal(sent.length, count);
    assert.equal(surface.systemSettingsModel.read().worksPreviewLines, 5);
    assert.match(body.textContent, /whole number from 3 to 10/);
  }
  input().value = "10"; input().dispatchEvent(new window.Event("change"));
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Storage unavailable" }); flush();
  assert.equal(input().value, "5"); assert.equal(surface.systemSettingsModel.read().worksPreviewLines, 5);
  assert.match(body.textContent, /Storage unavailable/);
});

test("Works loads its saved output line count on reconnect without a Settings mount", () => {
  const { surface, sent } = createSettingsHarness();
  surface.resyncSettings();
  assert.deepEqual(sent, [{ kind: "get_system_settings" }]);
});

// Issue #7731 AC-1: the setup is not a one-time screen. Settings links to
// each of its steps on the Hub page.
test("Issue #7731: Application settings link to every step of the first-run setup", () => {
  const { surface, body } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const section = body.querySelector("[data-first-run-setup-review]");
  assert.equal(section.querySelector(".settings-row-title").textContent, "Review first-run setup");
  assert.deepEqual([...section.querySelectorAll("a")].map(link => [link.textContent, link.getAttribute("href")]), [
    ["Welcome", "/?view=setup&step=welcome"],
    ["Tools", "/?view=setup&step=tools"],
    ["Project Manager", "/?view=setup&step=pm"],
    ["Open a project", "/?view=setup&step=project"],
  ]);
});

// Issue #7646 AC-2: Application settings keep only a link to the agent
// ledger. Members are never edited from Settings.
test("Issue #7646: Application settings link to the agent ledger without editing it", () => {
  assert.match(settingsSource, /action: "open-agent-ledger"/);
  assert.match(settingsSource, /CustomEvent\("agents:open"\)/);
  assert.match(appSource, /addEventListener\("agents:open", \(\) => openAgents\("ledger"\)\)/);
  assert.doesNotMatch(settingsSource, /kind:\s*"(add|rest|activate|rename|move|remove|select_pm|set_pm_eligibility)"/,
    "Settings sends no member change");
});

// Issue #7248 AC-2: the last apply result and this session's last apply error
// stay visible in Settings status with a route to the update log.
test("issue #7248: Settings update status shows the last apply result and the last apply error", () => {
  const { surface, body, sent, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const panel = () => body.querySelector("[data-update-settings-status]");
  surface.applyGlobalUpdateSettings({ project_root: "/projects/A", status: {
    auto_apply_updates: true, auto_apply_updates_effective: true, update_drain: null,
    last_apply_result: {
      outcome: "failure", from_version: "1.0.0", to_version: "1.1.0", observed_version: "1.0.0",
      attempt: 2, recorded_at: "2026-11-11T00:00:00Z", message: "version mismatch",
    },
  } });
  flush();
  const result = panel().querySelector("[data-update-last-apply-result]");
  assert.ok(result, "the last apply result has its own line");
  assert.equal(result.getAttribute("role"), "alert");
  assert.match(result.textContent, /Last update: Failed · v1\.0\.0 → v1\.1\.0 · expected v1\.1\.0, observed v1\.0\.0 · 2026-11-11T00:00:00Z/);
  assert.match(result.textContent, /version mismatch/);
  const openLog = panel().querySelector("[data-update-open-log]");
  assert.ok(openLog, "a failed apply links to the update log");
  openLog.click();
  assert.deepEqual(sent.at(-1), { kind: "open_update_log" });

  surface.applyUpdateApplyFailure({ stage: "Download asset", reason: "network down", log_path: "/logs/update.log" });
  flush();
  const error = panel().querySelector("[data-update-last-apply-error]");
  assert.ok(error, "an in-session failure reaches Settings whatever the CTA status");
  assert.match(error.textContent, /Last apply error: Download asset — network down · /);
  panel().querySelector("[data-update-open-log]").click();
  assert.deepEqual(sent.at(-1), { kind: "open_update_log", log_path: "/logs/update.log" });

  surface.applyGlobalUpdateSettings({ project_root: "/projects/A", status: {
    auto_apply_updates: true, auto_apply_updates_effective: true, update_drain: null,
    last_apply_result: {
      outcome: "success", from_version: "1.0.0", to_version: "1.1.0", observed_version: "1.1.0",
      attempt: 1, recorded_at: "2026-11-12T00:00:00Z",
    },
  } });
  flush();
  assert.match(panel().querySelector("[data-update-last-apply-result]").textContent,
    /Last update: Succeeded · v1\.0\.0 → v1\.1\.0 · observed v1\.1\.0 · 2026-11-12T00:00:00Z/);
  assert.ok(panel().querySelector("[data-update-last-apply-error]"), "a later success keeps the session error visible");
});

test("issue #7248: Settings update status says when no apply has been recorded", () => {
  const { surface, body, flush } = createSettingsHarness();
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  surface.applyGlobalUpdateSettings({ project_root: "/projects/A", status: {
    auto_apply_updates: false, auto_apply_updates_effective: false, update_drain: null,
  } });
  flush();
  const panel = body.querySelector("[data-update-settings-status]");
  assert.match(panel.querySelector("[data-update-last-apply-result]").textContent, /Last update: none recorded/);
  assert.equal(panel.querySelector("[data-update-open-log]"), null);
});

test("General shows the shared theme preference and the latest update check", () => {
  let preference = "auto";
  const watchers = new Set();
  const manager = {
    getPreference: () => preference,
    setTheme(value) { preference = value; for (const notify of watchers) notify(); },
    subscribe(notify) { watchers.add(notify); return () => watchers.delete(notify); },
  };
  const { surface, body } = createSettingsHarness({ getThemeManager: () => manager });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  const pressed = () => body.querySelector('[data-theme-choice][aria-pressed="true"]').textContent;
  assert.equal(pressed(), "Auto");
  manager.setTheme("dark");
  assert.equal(pressed(), "Dark", "a change made in the navigation shows here");
  body.querySelector('[data-theme-choice="light"]').click();
  assert.equal(preference, "light");
  assert.equal(pressed(), "Light");
  assert.equal(body.querySelector(".settings-segment [id]"), null, "the navigation's toggle owns the page-wide ids");

  surface.applyUpdateCheckLabel("Up to date");
  assert.equal(body.querySelector("[data-update-check-status]").textContent, "Up to date");
});

test("this computer's notifications are placed when their tab first opens and released with the window", () => {
  const hosts = [];
  let released = 0;
  const { surface, body } = createSettingsHarness({ mountNotificationSettings: host => {
    hosts.push(host);
    return { unmount: () => { released += 1; } };
  } });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  assert.equal(hosts.length, 0, "opening Settings asks nothing about notifications");
  const open = id => body.querySelector(`[data-settings-tab="${id}"]`).click();
  open("board");
  open("general");
  open("board");
  assert.equal(hosts.length, 1);
  assert.ok(body.querySelector('[data-settings-panel="board"]').contains(hosts[0]));
  assert.equal(body.querySelector('[data-settings-panel="board"] .settings-card-title').textContent, "Board");
  surface.disposeSettingsBody(body);
  assert.equal(released, 1);
});

test("project settings run from how work runs to the environment variables, and hold every earlier control", () => {
  const hosts = [];
  let released = 0;
  const { surface, body, flush } = createSettingsHarness({ mountProjectAgents: host => {
    hosts.push(host);
    host.append(Object.assign(host.ownerDocument.createElement("h3"), { className: "settings-card-title", textContent: "Agents" }));
    return { unmount: () => { released += 1; } };
  } });
  surface.renderSettingsWindow(body, { id: "settings", title: "Settings" });
  assert.equal(hosts.length, 0, "the agents are read when the tab opens");
  body.querySelector('[data-settings-tab="issues"]').click();
  surface.applyIssueSettingsStatus({ enabled: true, max_active_agents: 4, agent_roster_capacity: 2 }, "/projects/A");
  flush();
  const panel = body.querySelector('[data-settings-panel="issues"]');
  assert.deepEqual([...panel.querySelectorAll(".settings-card-title")].map(title => title.textContent),
    ["How work runs", "Agents", "Environment variables"], "the execution environments come from their own surface");
  assert.ok(panel.querySelector("[data-settings-environments]").compareDocumentPosition(panel.querySelector("[data-project-environment-set]"))
    & 4, "the variables come after the execution environments");
  for (const name of ["Autonomous", "Auto-refill", "Refill limit", "Allowed labels"]) assert.ok(panel.querySelector(`[aria-label="${name}"]`), name);
  assert.match(panel.textContent, /With "Pass nothing" they get none\. The Project Manager always gets the set "default"/);
  surface.disposeSettingsBody(body);
  assert.equal(released, 1);
});
