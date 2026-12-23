/* SPEC-3431 FR-026 / FR-132 — shared Project Manager settings editor.
 *
 * Agent roster hosts PM operations. The settings command and existing
 * settings views share one controller.
 *
 * These are DOM-level contract assertions over the real index.html +
 * components.css plus wiring assertions over app.js / operator-shell.js — a
 * handler that exists but is never reached is the failure mode this file
 * exists to prevent.
 */

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

// React detects input-event support once at import time. Supply a browser
// document so focus events do not select the legacy IE attachEvent path.
const previousWindow = globalThis.window;
const previousDocument = globalThis.document;
const browser = parseHTML("<html><body></body></html>");
browser.document.oninput = null;
globalThis.window = browser.window;
globalThis.document = browser.document;
test.after(() => {
  globalThis.window = previousWindow;
  globalThis.document = previousDocument;
});
const { createMemberTuningModel } = await import("../agent-activity-model.js");
const { createPmSettingsPanel, projectManagerState } = await import("../pm-settings-panel.js");
const { renderMemberTuningControls } = await import("../settings-surface.js");

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(resolve(here, "../index.html"), "utf8");
const componentsCss = readFileSync(resolve(here, "../styles/components.css"), "utf8");
const appJs = readFileSync(resolve(here, "../app.js"), "utf8");

test("PM patrol uses the same project and monitor state on both surfaces", () => {
  const running = { available: true, is_running: true };
  const patrol = (pm, enabled, effective_state) => projectManagerState(pm, { enabled }, { effective_state }).patrol;
  assert.equal(patrol(running,true,"running"),"Autonomous loop active");
  assert.equal(patrol(running,false,"running"),"Issues monitoring stopped");
  assert.equal(patrol(running,true,"stopped"),"Autonomous loop stopped with the project");
  assert.equal(patrol({...running, paused:true},true,"running"),"Autonomous loop stopped with the project");
  assert.equal(patrol({...running,is_running:false},true,"running"),"");
});

test("#8521: one read-only project status resolves conflicting PM, Monitor and execution inputs", () => {
  for (const [run, paused, enabled, effective, label, patrol] of [
    [true, false, true, "running", "Running", "Autonomous loop active"],
    [false, false, true, "running", "PM stopped", ""],
    [false, false, true, "stopped", "Project stopped", ""],
    [true, true, true, "running", "Project stopped", "Autonomous loop stopped with the project"],
    [true, false, false, "stopping", "Project stopping", "Autonomous loop stopped with the project"],
    [true, false, false, "running", "Off", "Issues monitoring stopped"],
    [true, false, true, "waiting", "Waiting", "Project waiting"],
    [true, false, true, "selection_pending", "Selection pending", "Project selection pending"],
    [true, false, true, "unknown", "Unknown", "Project status unavailable"],
  ]) {
    const result = projectManagerState({ available: true, is_running: run, paused },
      { enabled, state: "active" }, { effective_state: effective });
    assert.deepEqual([result.label, result.patrol], [label, patrol]);
    assert.ok(Object.isFrozen(result));
  }
});

test("#8521: missing observations, degraded execution and Monitor holds never claim active patrol", () => {
  const pm = { available: true, is_running: true };
  const running = { effective_state: "running" };
  const enabled = { enabled: true };
  for (const [monitor, execution, label, patrol] of [
    [null, running, "Unknown", "Issues monitoring status unavailable"],
    [enabled, null, "Unknown", "Project status unavailable"],
    [enabled, { ...running, degraded: true }, "Unknown", "Project status unavailable"],
    [{ ...enabled, state: "error" }, running, "Error", "Issues monitoring: Error"],
    [{ ...enabled, state: "auth_required" }, running, "Sign-in needed", "Issues monitoring: Sign-in needed"],
    [{ ...enabled, quota_hold: { provider: "provider", reset_at: "later" } }, running, "On hold", "Issues monitoring: On hold"],
  ]) {
    const status = projectManagerState(pm, monitor, execution);
    assert.deepEqual([status.label, status.patrol], [label, patrol]);
  }
});

const RUNNING_STATUS = {
  project_key: "project", configured_member_id: "pm-member", profile_revision: "profile-token",
  available: true,
  auto_start: true,
  paused: false,
  configured_agent_id: "claude",
  configured_model: null,
  configured_reasoning: null,
  loop_interval_secs: 60,
  running_agent_id: "claude",
  running_model: null,
  running_reasoning: null,
  is_running: true,
  agent_options: [
    { id: "claude", name: "Claude Code" },
    { id: "codex", name: "Codex" },
    { id: "grok", name: "Grok Build" },
  ],
};

const GROK_RUNNING_STATUS = {
  ...RUNNING_STATUS,
  configured_agent_id: "grok",
  configured_model: "team/grok-code-fast",
  configured_reasoning: "high",
  running_agent_id: "grok",
  running_model: "team/grok-code-fast",
  running_reasoning: "high",
};

function fixture({ unavailable = false, confirmAnswer = true, mounts = 1, projectName = () => "Readable project", executionModel } = {}) {
  const { document } = parseHTML(html);
  document.getElementById("pm-settings-panel")?.remove();
  const sent = [];
  const confirmed = [], openedMembers = [], reloaded = [], openedAgents = [];
  const frames = new Set();
  const flush = () => {
    const callbacks = [...frames];
    frames.clear();
    callbacks.forEach(callback => callback());
  };
  const tuningController = createMemberTuningModel("project", { onSave: event => sent.push(event), scheduleFrame: callback => { frames.add(callback); return () => frames.delete(callback); } });
  const panel = createPmSettingsPanel({
    projectKey: "project", projectName, onOpenAgents: () => openedAgents.push(true), onOpenMember: memberId => openedMembers.push(memberId), onReloadProfile: () => reloaded.push(true),
    document,
    executionModel, projectTitle: "Alpha",
    scheduleFrame(callback) { frames.add(callback); return () => frames.delete(callback); },
    send: (event) => unavailable ? "unavailable" : sent.push(event),
    confirm: (message) => {
      confirmed.push(message);
      return confirmAnswer;
    },
  });
  const views = [];
  for (let index = 0; index < mounts; index += 1) {
    const view = document.createElement("section");
    view.className = "settings-panel";
    view.dataset.settingsPanel = "project-manager";
    document.body.appendChild(view);
    panel.mount(view);
    views.push(view);
  }
  const applyPanelStatus = panel.applyStatus.bind(panel);
  const applyStatus = status => { tuningController.applyPmTuningStatus(status); applyPanelStatus(status); };
  // Existing interaction assertions observe a completed display frame.
  panel.applyStatus = status => { applyStatus(status); flush(); };
  return { document, sent, confirmed, panel, views, applyStatus, frames, flush, tuningController, openedMembers, reloaded, openedAgents };
}

function changeEvent(document) {
  return new document.defaultView.Event("change");
}

function required(root, selector) {
  const node = root.querySelector(selector);
  assert.ok(node, `expected ${selector}`);
  return node;
}

function sharedPrimitiveRule(className) {
  const match = componentsCss.match(
    new RegExp(`:root\\[data-theme\\]\\s+\\.${className}\\s*\\{([^}]*)\\}`),
  );
  assert.ok(match, `expected shared .${className} rule`);
  return match[1];
}

function accessibleName(root, control) {
  const ariaLabel = control.getAttribute("aria-label")?.trim();
  if (ariaLabel) return ariaLabel;
  const wrappingLabel = control.closest("label")?.textContent?.trim();
  if (wrappingLabel) return wrappingLabel;
  const id = control.getAttribute("id");
  return id ? root.querySelector(`label[for="${id}"]`)?.textContent?.trim() || "" : "";
}

function assertIntervalError(view, copyPattern) {
  const error = required(view, '[data-role="pm-loop-interval-error"]');
  assert.ok(error.classList.contains("settings-status"));
  assert.equal(error.dataset.kind, "error");
  assert.match(error.textContent, copyPattern);
  assert.doesNotMatch(error.textContent, /[\u3040-\u30ff\u3400-\u9fff]/);
}

test("FR-132: Settings mount は英語の PM controls と shared primitives を使う", () => {
  const { views } = fixture();
  const view = views[0];

  assert.ok(view.querySelector(".settings-section"));
  const interval = required(view, '[data-role="pm-loop-interval"]');
  const autoStart = required(view, '[data-role="pm-auto-start"]');
  assert.ok(interval.classList.contains("settings-input"));
  assert.ok(autoStart.classList.contains("settings-checkbox"));
  assert.match(accessibleName(view, interval), /Loop interval/i);
  assert.match(accessibleName(view, autoStart), /Auto start/i);
  assert.doesNotMatch(
    view.textContent,
    /[\u3040-\u30ff\u3400-\u9fff]/,
    "PM Settings copy must stay English",
  );
});

test("AC-6: PM Settings explains existing controls on focus and hover without acting", () => {
  const { document, sent, confirmed, panel, views } = fixture({ mounts: 2 });
  panel.applyStatus(RUNNING_STATUS);
  const view = views[0];
  for (const [role, meaning] of [
    ["pm-autonomy-status", /follows the project stop\/start/i],
    ["pm-loop-interval", /Minimum: 10 seconds/i],
    ["pm-auto-start", /automatically.*opens.*all projects/i], ["pm-restart", /resume/i],
  ]) {
    const control = required(view, `[data-role="${role}"]`);
    const text = control.getAttribute("aria-description") || "";
    assert.match(text, meaning, role);
    control.dispatchEvent(new document.defaultView.Event("focusin", { bubbles: true }));
    const popup = document.getElementById(control.getAttribute("aria-describedby")?.split(/\s+/).at(-1));
    assert.ok(popup, "focus associates the explanation with its control");
    assert.equal(popup.hidden, false);
    assert.equal(popup.textContent, text);
    control.dispatchEvent(new document.defaultView.Event("focusout", { bubbles: true }));
    control.dispatchEvent(new document.defaultView.Event("mouseover", { bubbles: true }));
    assert.equal(popup.hidden, false);
    assert.equal(popup.textContent, text);
    control.dispatchEvent(new document.defaultView.Event("mouseout", { bubbles: true }));
  }
  const interval = required(view, '[data-role="pm-loop-interval"]');
  interval.dispatchEvent(new document.defaultView.Event("focusin", { bubbles: true }));
  assert.match(interval.getAttribute("aria-describedby"), /pm-loop-interval-error-\d+ /,
    "tooltip association preserves the existing validation description");
  const firstPopupId = interval.getAttribute("aria-describedby").split(/\s+/).at(-1);
  const second = required(views[1], '[data-role="pm-auto-start"]');
  second.dispatchEvent(new document.defaultView.Event("focusin", { bubbles: true }));
  assert.notEqual(second.getAttribute("aria-describedby"), firstPopupId, "Settings mounts have separate tooltip identities");
  assert.equal(typeof panel.unmount, "function", "window deletion needs explicit tooltip cleanup");
  panel.unmount(views[0]);
  views[0].remove();
  assert.equal(document.getElementById(firstPopupId), null, "unmount disposes immediately without another status");
  assert.ok(document.getElementById(second.getAttribute("aria-describedby")), "other Settings mounts remain live");
  panel.applyStatus({ ...RUNNING_STATUS, loop_interval_secs: 84 });
  assert.equal(interval.value, "60", "unmounted controls no longer receive snapshots");
  assert.equal(required(views[1], '[data-role="pm-loop-interval"]').value, "84");
  document.body.appendChild(view);
  panel.mount(view);
  assert.equal(required(view, '[data-role="pm-loop-interval"]').value, "84",
    "remount pulls the latest committed snapshot");
  assert.match(readFileSync(resolve(here, "../agents-surface.js"), "utf8"), /pmSettingsPanel\?\.unmount/);
  assert.deepEqual(sent, []);
  assert.deepEqual(confirmed, []);
});

test("#8519: no standalone PM gear or overlay remains", () => {
  const { document } = parseHTML(html);
  assert.equal(document.querySelector("#op-pm-settings-button, #pm-settings-panel"), null);
  assert.doesNotMatch(componentsCss, /\.pm-launcher-gear/);
  assert.match(appJs, /openAgents\("ledger"\)/);
});

test("FR-132: command route to Agents without mutation", () => {
  const { document, panel, sent, openedAgents } = fixture({ mounts: 0 });
  panel.bindEntryPoints({ document });
  document.dispatchEvent(new document.defaultView.CustomEvent("op:command", { detail: { id: "pm-settings" } }));
  assert.deepEqual(openedAgents, [true]);
  assert.deepEqual(sent, []);
});

test("own operations retain drafts and refuse writes on incomplete or foreign status", () => {
  const { document, panel, sent } = fixture();
  panel.applyStatus({ ...RUNNING_STATUS, auto_start: false, loop_interval_secs: 75 });
  assert.match(document.querySelector('[data-settings-panel="project-manager"] h3').textContent, /Project Manager · Readable project/);
  const interval = document.querySelector('[data-role="pm-loop-interval"]');
  const auto = document.querySelector('[data-role="pm-auto-start"]');
  interval.value = "77";
  panel.applyStatus({ ...RUNNING_STATUS, auto_start: undefined, loop_interval_secs: 90 });
  assert.equal(interval.value, "77"); assert.equal(auto.checked, false); assert.equal(interval.disabled, true);
  interval.dispatchEvent(changeEvent(document)); auto.dispatchEvent(changeEvent(document));
  assert.deepEqual(sent, []);
  panel.applyStatus({ ...RUNNING_STATUS, project_key: "foreign", auto_start: true, loop_interval_secs: 99 });
  assert.equal(interval.value, "77"); assert.equal(auto.checked, false); assert.equal(interval.disabled, true);
  panel.applyStatus({ ...RUNNING_STATUS, configured_member_id: null, profile_revision: null, configured_agent_id: null, loop_interval_secs: 80 });
  assert.equal(interval.disabled, false); assert.equal(interval.value, "80");
});

test("FR-132: late and existing mounts share the latest frame snapshot while actions read synchronously", () => {
  const { document, sent, panel, views, applyStatus, frames, flush, tuningController } = fixture();
  applyStatus({ ...RUNNING_STATUS, loop_interval_secs: 70 });
  applyStatus({
    ...RUNNING_STATUS,
    auto_start: false,
    configured_agent_id: "codex",
    configured_model: "gpt-5.1-codex-max",
    loop_interval_secs: 42,
  });
  assert.equal(required(views[0], '[data-role="pm-loop-interval"]').value, "",
    "received updates must wait for the display frame");
  assert.equal(frames.size, 1, "PM operational status reserves one frame for every mount");

  const lateView = document.createElement("section");
  lateView.className = "settings-panel";
  lateView.dataset.settingsPanel = "project-manager";
  document.body.appendChild(lateView);
  panel.mount(lateView);
  views.push(lateView);
  assert.equal(required(lateView, '[data-role="pm-loop-interval"]').value, "42",
    "a late mount immediately reads the latest model");
  flush();

  for (const view of views) {
    assert.equal(required(view, '[data-role="pm-auto-start"]').checked, false);
    // Issue #8513: the saved profile is read from the one shared tuning target.
    assert.equal(tuningController.model.read().targets["pm:pm-member"].canonical.agent_id, "codex");
    assert.equal(tuningController.model.read().targets["pm:pm-member"].canonical.model, "gpt-5.1-codex-max");
    assert.equal(required(view, '[data-role="pm-loop-interval"]').value, "42");
  }

  panel.applyStatus({ ...RUNNING_STATUS, loop_interval_secs: 84 });
  for (const view of views) {
    assert.equal(required(view, '[data-role="pm-loop-interval"]').value, "84");
  }

  applyStatus({ available: false });
  required(views[0], '[data-role="pm-restart"]').click();
  assert.deepEqual(sent, [], "an action rejects unavailable state before its frame renders");
  const detachedInterval = required(views[0], '[data-role="pm-loop-interval"]');
  panel.unmount(views[0]);
  lateView.remove();
  applyStatus(RUNNING_STATUS); // Synchronous pruning releases the detached view.
  assert.equal(frames.size, 0, "unmount/prune cancels the last pending display frame");
  flush();
  assert.equal(detachedInterval.value, "84");
});

test("a failing PM settings mount does not leave another mount on the old snapshot", () => {
  // Fail one mount during its view-model projection, before React commits.
  let failNext = false;
  const { panel, views } = fixture({ mounts: 2, projectName() {
    if (failNext) {
      failNext = false;
      throw new Error("failed settings renderer");
    }
    return "Readable project";
  } });
  failNext = true;
  assert.throws(
    () => panel.applyStatus({ ...RUNNING_STATUS, loop_interval_secs: 84 }),
    /failed settings renderer/,
  );
  assert.equal(required(views[1], '[data-role="pm-loop-interval"]').value, "84");
});

test("FR-132: active-project status replacement updates every mount without leaking the prior project", () => {
  const { panel, views, tuningController } = fixture({ mounts: 2 });
  panel.applyStatus({
    ...RUNNING_STATUS,
    configured_agent_id: "claude",
    configured_model: "claude-opus-4-1",
    loop_interval_secs: 30,
  });

  panel.applyStatus({
    ...RUNNING_STATUS,
    configured_agent_id: "codex",
    configured_model: "gpt-5.1-codex-max",
    loop_interval_secs: 75,
    running_agent_id: "codex",
  });

  for (const view of views) {
    assert.equal(tuningController.model.read().targets["pm:pm-member"].canonical.model, "gpt-5.1-codex-max");
    assert.equal(required(view, '[data-role="pm-loop-interval"]').value, "75");
    assert.doesNotMatch(view.textContent, /claude-opus-4-1/);
  }
});

test("FR-026: Running as は稼働中エージェントを名乗る", () => {
  const { document, panel } = fixture();
  panel.applyStatus({ ...RUNNING_STATUS, running_agent_id: "codex" });
  const running = document.querySelector('[data-role="pm-running-as"]');
  assert.ok(running, "Running as 行が必要");
  assert.match(running.textContent, /Running as:/);
  assert.match(running.textContent, /Codex/, "稼働中の agent 名を出す");

  panel.applyStatus({ ...RUNNING_STATUS, is_running: false, running_agent_id: null });
  assert.match(
    document.querySelector('[data-role="pm-running-as"]').textContent,
    /Not running/,
    "停止中は稼働中を名乗らない",
  );
});

test("PM status preserves unlisted saved profile facts without mounting another editor", () => {
  const { document, sent, panel, tuningController } = fixture();
  panel.applyStatus({ ...GROK_RUNNING_STATUS, configured_reasoning: "provider-experimental" });
  const profile = tuningController.model.read().targets["pm:pm-member"].canonical;
  assert.equal(profile.model, "team/grok-code-fast"); assert.equal(profile.reasoning, "provider-experimental");
  assert.equal(tuningController.model.read().targets["pm:pm-member"].draft.reasoning, "provider-experimental");
  assert.equal(Boolean(document.querySelector('[data-member-tuning-field]')), false); assert.equal(sent.length, 0);
});

test("Issue #7030: shared PM editor restores Codex speed and keeps Claude speed separate", () => {
  const { document, sent, panel, tuningController, flush } = fixture();
  const host = document.createElement("aside"); document.body.append(host);
  let reason;
  const render = () => renderMemberTuningControls(host, {
    target: tuningController.model.read().targets["pm:pm-member"],
    choices: { agents: [{ id: "codex", name: "Codex", default_model: "listed", models: [
      { value: "listed", label: "Listed", reasoning_options: [], ultrafast_unavailable_reason: reason },
    ] }] },
    onEdit: patch => tuningController.editTuning("pm", "pm-member", patch),
  });
  panel.applyStatus({ ...RUNNING_STATUS, configured_agent_id: "codex", configured_model: null, configured_codex_speed: "ultrafast" }); render();
  const speed = required(host, '[data-member-tuning-field="speed"]');
  const support = required(host, "[data-ultrafast-support]");
  const saved = speed.querySelector('option[value="ultrafast"]');
  assert.equal(speed.value, "ultrafast", "unknown availability keeps the saved speed");
  assert.equal(saved.textContent, "Ultrafast (unavailable)"); assert.equal(saved.disabled, true);
  assert.match(support.textContent, /^Choose a model/); assert.equal(sent.length, 0);
  panel.applyStatus({ ...RUNNING_STATUS, configured_agent_id: "codex", configured_model: "listed", configured_codex_speed: "ultrafast", profile_revision: "pm-listed" }); render();
  assert.match(support.textContent, /availability is unknown/); assert.equal(saved.isConnected, false);
  reason = "Codex does not offer Ultrafast for listed on this account."; render();
  assert.equal(support.textContent, reason); assert.equal(support.hidden, false);
  reason = null; render(); assert.equal(support.hidden, true);
  assert.equal(speed.querySelector('option[value="ultrafast"]').disabled, false);
  assert.equal(speed.value, "ultrafast");
  assert.deepEqual([...speed.querySelectorAll("option")].map(option => option.value), ["", "off", "fast", "ultrafast"]);
  speed.querySelector('option[value="fast"]').selected = true; speed.dispatchEvent(changeEvent(document));
  const request = sent.at(-1);
  assert.equal(request.codex_speed, "fast"); assert.equal(request.fast_mode, undefined);
  assert.equal(request.member_id, "pm-member"); assert.equal(request.expected_profile_revision, "pm-listed");
  tuningController.applyPmTuningResult({ project_key: "project", member_id: "pm-member", request_id: request.request_id,
    success: true, profile_revision: "pm-speed-next", profile: { agent_id: "codex", model: "listed", reasoning: null, codex_speed: "fast" } });
  flush(); render(); assert.equal(host.querySelector('[data-member-tuning-status]').textContent, "Saved");
  speed.querySelector('option[value=""]').selected = true; speed.dispatchEvent(changeEvent(document));
  assert.equal(sent.at(-1).codex_speed, undefined, "the inherited choice clears the provider override");
  tuningController.applyPmTuningResult({ project_key: "project", member_id: "pm-member", request_id: sent.at(-1).request_id,
    success: true, profile_revision: "pm-speed-inherited", profile: { agent_id: "codex", model: "listed", reasoning: null, codex_speed: "fast" } });
  flush(); render(); assert.match(host.querySelector('[data-member-tuning-status]').textContent, /changed elsewhere/);
  assert.equal(speed.value, "", "a receipt retaining Fast cannot replace the clear-override draft");
  tuningController.retryTuning("pm", "pm-member");
  assert.equal(sent.at(-1).expected_profile_revision, "pm-speed-inherited");
  tuningController.applyPmTuningResult({ project_key: "project", member_id: "pm-member", request_id: sent.at(-1).request_id,
    success: true, profile_revision: "pm-speed-clear", profile: { agent_id: "codex", model: "listed", reasoning: null, codex_speed: null } });
  flush(); render(); assert.equal(host.querySelector('[data-member-tuning-status]').textContent, "Saved");
  assert.equal(speed.value, "", "a None receipt confirms the inherited setting");
  panel.applyStatus({ ...RUNNING_STATUS, profile_revision: "pm-speed-claude", configured_fast_mode: true }); render();
  assert.deepEqual([...speed.querySelectorAll("option")].map(option => option.value), ["", "off", "fast"]);
  assert.equal(speed.value, "fast");
  speed.querySelector('option[value="off"]').selected = true; speed.dispatchEvent(changeEvent(document));
  assert.equal(sent.at(-1).fast_mode, false); assert.equal(sent.at(-1).codex_speed, undefined);
  const claudeRequest = sent.at(-1);
  tuningController.editTuning("pm", "pm-member", { agent_id: "codex" });
  tuningController.applyPmTuningResult({ project_key: "project", member_id: "pm-member", request_id: claudeRequest.request_id,
    success: true, profile_revision: "pm-speed-off", profile: { agent_id: "claude", model: null, reasoning: null, fast_mode: false } });
  flush(); assert.equal(sent.at(-1).agent_id, "codex");
  assert.equal(sent.at(-1).fast_mode, undefined); assert.equal(sent.at(-1).codex_speed, undefined, "changing tools does not carry the previous speed");
  assert.equal(document.querySelector('[data-role="pm-speed-select"]'), null, "profile editing stays in Agents");
});

test("FR-121: Running as は稼働中の agent/model/effort を configured 値と分けて表示する", () => {
  const { document, panel, tuningController } = fixture();
  panel.applyStatus({
    ...GROK_RUNNING_STATUS,
    configured_model: "team/grok-code-quality",
    configured_reasoning: "max",
    running_model: "team/grok-code-fast",
    running_reasoning: "medium",
  });

  const running = document.querySelector('[data-role="pm-running-as"]');
  assert.match(running.textContent, /Grok Build/, "running agent を表示する");
  assert.match(
    running.textContent,
    /team\/grok-code-fast/,
    "configured model ではなく running model を表示する",
  );
  assert.match(running.textContent, /medium/i, "running effort を表示する");

  const saved = tuningController.model.read().targets["pm:pm-member"].canonical;
  assert.equal(saved.model, "team/grok-code-quality"); assert.equal(saved.reasoning, "max");

});

test("FR-026: Auto start トグルは set_pm_auto_start を送る", () => {
  const { document, sent, panel } = fixture();
  panel.applyStatus(RUNNING_STATUS);

  const toggle = document.querySelector('[data-role="pm-auto-start"]');
  assert.ok(toggle, "Auto start トグルが必要");
  assert.equal(toggle.checked, true, "backend の値を反映する");

  toggle.checked = false;
  toggle.dispatchEvent(changeEvent(document));
  assert.deepEqual(sent.at(-1), { kind: "set_pm_auto_start", enabled: false });

  toggle.checked = true;
  toggle.dispatchEvent(changeEvent(document));
  assert.deepEqual(sent.at(-1), { kind: "set_pm_auto_start", enabled: true });
});

// Issue #7728 AC-2: the patrol has no Pause/Resume of its own. It follows
// the one project stop/start and only reports the state it is in.
test("#7728 AC-2: the PM patrol follows the project stop/start without its own switch", () => {
  const { document, views, sent, panel } = fixture({ mounts: 2 });
  panel.applyExecutionStatus({ effective_state: "running" });
  panel.applyMonitorStatus({ enabled: true });
  panel.applyStatus({ ...RUNNING_STATUS, paused: true });
  const lateView = document.createElement("section");
  document.body.appendChild(lateView);
  panel.mount(lateView);
  views.push(lateView);
  for (const view of views) {
    assert.equal(view.querySelector('[data-role="pm-pause-toggle"]'), null, "no independent pause control");
    assert.equal([...view.querySelectorAll("button")].some(button => /^(Pause|Resume)$/.test(button.textContent)), false);
    const status = required(view, '[data-role="pm-autonomy-status"]');
    assert.ok(status.classList.contains("settings-status"));
    assert.equal(status.textContent, "Autonomous loop stopped with the project");
    assert.equal(status.getAttribute("role"), "status");
    assert.equal(status.getAttribute("aria-live"), "polite");
    assert.match(view.textContent, /follows the project stop\/start/);
  }
  panel.applyStatus({ ...RUNNING_STATUS, paused: false });
  for (const view of views) {
    assert.equal(required(view, '[data-role="pm-autonomy-status"]').textContent, "Autonomous loop active");
  }
  assert.equal(sent.some(message => message.kind === "set_pm_paused"), false);
});

test("FR-132: missing loop interval remains unknown and disabled", () => {
  const { views, panel } = fixture();
  const statusWithoutInterval = { ...RUNNING_STATUS };
  delete statusWithoutInterval.loop_interval_secs;
  panel.applyStatus(statusWithoutInterval);

  const input = views[0].querySelector('[data-role="pm-loop-interval"]');
  assert.ok(input, "loop interval input is required");
  assert.equal(input.type, "number");
  assert.equal(input.getAttribute("min"), "10");
  assert.equal(input.value, "");
  assert.equal(input.disabled, true);
});

test("FR-132: unavailable project clears and disables every PM editor mount", () => {
  const { document, sent, views, panel } = fixture({ mounts: 2 });
  panel.applyStatus(RUNNING_STATUS);

  panel.applyStatus({ available: false });

  for (const view of views) {
    assert.match(
      required(view, '[data-role="pm-running-as"]').textContent,
      /unavailable/i,
    );
    assert.match(required(view, '[data-role="pm-configured-profile"]').textContent, /unavailable/i);
    assert.equal(required(view, '[data-role="pm-loop-interval"]').value, "60");
    for (const control of view.querySelectorAll("input, select, button")) {
      assert.equal(control.disabled, true);
    }
  }

  required(views[0], '[data-role="pm-auto-start"]').dispatchEvent(changeEvent(document));
  assert.deepEqual(sent, []);
});

test("FR-132: interval 9 emits no event and explains the 10 second minimum", () => {
  const { document, sent, views, panel } = fixture();
  panel.applyStatus(RUNNING_STATUS);
  const input = required(views[0], '[data-role="pm-loop-interval"]');

  input.value = "9";
  input.dispatchEvent(changeEvent(document));
  assert.deepEqual(sent, []);
  assertIntervalError(views[0], /at least 10 seconds/i);
  const error = required(views[0], '[data-role="pm-loop-interval-error"]');
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(error.getAttribute("aria-live"), "polite");
  assert.equal(input.getAttribute("aria-describedby"), error.id);
});

test("FR-132: fractional interval emits no event and requests integer seconds", () => {
  const { document, sent, views, panel } = fixture();
  panel.applyStatus(RUNNING_STATUS);
  const input = required(views[0], '[data-role="pm-loop-interval"]');

  input.value = "10.5";
  input.dispatchEvent(changeEvent(document));
  assert.deepEqual(sent, []);
  assertIntervalError(
    views[0],
    /(?:whole|integer)[^.]*seconds|seconds[^.]*(?:whole|integer)/i,
  );
});

test("FR-132: boundary loop interval 10 emits set_pm_loop_interval", () => {
  const { document, sent, views, panel } = fixture();
  panel.applyStatus(RUNNING_STATUS);
  const input = required(views[0], '[data-role="pm-loop-interval"]');
  input.value = "10";
  input.dispatchEvent(changeEvent(document));

  assert.deepEqual(sent, [
    { kind: "set_pm_loop_interval", loop_interval_secs: 10 },
  ]);
  assert.equal(input.getAttribute("aria-invalid"), "false");
});

test("FR-132: u64 status and edits stay exact beyond JavaScript's safe integer range", () => {
  const { document, sent, views, panel } = fixture();
  panel.applyStatus({
    ...RUNNING_STATUS,
    loop_interval_secs: 18446744073709552000,
    loop_interval_secs_decimal: "18446744073709551615",
  });
  const input = required(views[0], '[data-role="pm-loop-interval"]');
  assert.equal(input.value, "18446744073709551615");

  input.dispatchEvent(changeEvent(document));
  assert.deepEqual(sent, [
    {
      kind: "set_pm_loop_interval",
      loop_interval_secs: "18446744073709551615",
    },
  ]);
});

test("FR-026: Restart は confirm を通ったときだけ restart_pm_agent を送る", () => {
  const declined = fixture({ confirmAnswer: false });
  declined.panel.applyStatus(RUNNING_STATUS);
  required(declined.document, '[data-role="pm-restart"]').click();
  assert.equal(declined.confirmed.length, 1, "確認は必ず出す");
  assert.equal(
    declined.sent.some((event) => event.kind === "restart_pm_agent"),
    false,
    "キャンセルしたら再起動しない",
  );
  assert.match(declined.confirmed[0], /resume/i);

  const accepted = fixture({ confirmAnswer: true });
  accepted.panel.applyStatus(RUNNING_STATUS);
  required(accepted.document, '[data-role="pm-restart"]').click();
  assert.deepEqual(accepted.sent.at(-1), { kind: "restart_pm_agent" });
  const fresh = required(accepted.document, '[data-role="pm-restart-new"]');
  fresh.click();
  assert.match(accepted.confirmed.at(-1), /history is not carried over/i);
  assert.deepEqual(accepted.sent.at(-1), { kind: "restart_pm_agent", new_conversation: true });
});

test("Issue #7542: a failed PM launch is shown as not running and keeps Restart available", () => {
  const { document, panel, sent } = fixture();
  const block = { kind: "launch_failed", permanent: false, restart_clears_it: true, reason: "the launch was refused", required_operation: "Press Restart Project Manager in Settings.", observed_at: "2026-11-17T10:00:00Z" };
  panel.applyStatus({ ...RUNNING_STATUS, is_running: false, running_agent_id: null, start_block: block });
  // Issue #8511: the start block is the one PM state line, not a second line.
  assert.equal(document.querySelector('[data-role="pm-start-block"]'), null);
  const line = required(document, '[data-role="pm-running-as"]');
  assert.equal(line.hidden, false);
  assert.equal(line.textContent, "The Project Manager is not running: the launch was refused. Press Restart Project Manager in Settings.");
  const restart = required(document, '[data-role="pm-restart"]');
  assert.equal(restart.disabled, false);
  restart.click();
  assert.deepEqual(sent.at(-1), { kind: "restart_pm_agent" });

  panel.applyStatus({ ...RUNNING_STATUS, is_running: false, start_block: { ...block, kind: "migration_pending", permanent: true, restart_clears_it: false } });
  assert.match(line.textContent, /Restarting will not clear this/);
  assert.equal(restart.disabled, true);
  const fresh = required(document, '[data-role="pm-restart-new"]');
  assert.equal(fresh.disabled, true);
  panel.applyStatus({ ...RUNNING_STATUS, is_running: false, start_block: { ...block, kind: "registration_review", permanent: true, restart_clears_it: false } });
  assert.equal(restart.disabled, true);
  assert.equal(fresh.disabled, false);
  fresh.click();
  assert.deepEqual(sent.at(-1), { kind: "restart_pm_agent", new_conversation: true });
});

test("Issue #7030: inherited PM model and effort do not create a false Pending chip", () => {
  const { document, panel } = fixture();
  panel.applyStatus({ ...RUNNING_STATUS, running_model: "gpt-6-astra", running_reasoning: "high" });
  assert.equal(document.querySelector('[data-role="pm-pending-chip"]').hidden, true);
});

test("FR-026: Pending チップは configured != running のときだけ出る", () => {
  const { document, panel } = fixture();

  panel.applyStatus(RUNNING_STATUS);
  const chip = document.querySelector('[data-role="pm-pending-chip"]');
  assert.ok(chip, "Pending チップの器が必要");
  assert.equal(chip.hidden, true, "設定と稼働が一致していれば出さない");

  panel.applyStatus({ ...RUNNING_STATUS, configured_agent_id: "codex" });
  assert.equal(chip.hidden, false, "設定を変えたら再起動待ちを出す");
  assert.match(chip.textContent, /restart/i);

  // 停止中は「反映待ち」ではなく単に止まっているだけなので出さない。
  panel.applyStatus({
    ...RUNNING_STATUS,
    configured_agent_id: "codex",
    is_running: false,
    running_agent_id: null,
  });
  assert.equal(chip.hidden, true, "停止中に pending は意味を持たない");
});

test("FR-132: theme-scoped shared Settings primitives consume tokens without raw colors", () => {
  for (const className of [
    "settings-section",
    "settings-label",
    "settings-select",
    "settings-input",
    "settings-checkbox",
    "settings-help",
    "settings-status",
  ]) {
    const body = sharedPrimitiveRule(className);
    assert.match(body, /var\(--/, `.${className} must consume an Operator token`);
    assert.doesNotMatch(
      body,
      /#[0-9a-fA-F]{3,8}\b|\brgba?\(/,
      `.${className} must not introduce a raw color`,
    );
  }
});

test("FR-121: Pending チップは agent が同じでも model 差分を検出する", () => {
  const { document, panel } = fixture();
  panel.applyStatus({
    ...GROK_RUNNING_STATUS,
    configured_model: "team/grok-code-quality",
    running_model: "team/grok-code-fast",
  });

  const chip = document.querySelector('[data-role="pm-pending-chip"]');
  assert.equal(chip.hidden, false, "model だけの変更も再起動待ちになる");
});

test("FR-121: Pending チップは agent/model が同じでも effort 差分を検出する", () => {
  const { document, panel } = fixture();
  panel.applyStatus({
    ...GROK_RUNNING_STATUS,
    configured_reasoning: "max",
    running_reasoning: "high",
  });

  const chip = document.querySelector('[data-role="pm-pending-chip"]');
  assert.equal(chip.hidden, false, "effort だけの変更も再起動待ちになる");
});

test("FR-132: app owns one controller and applies pm_status to it", () => {
  assert.match(appJs, /import \{ createPmSettingsPanel \} from "\/pm-settings-panel\.js"/);
  assert.equal(
    appJs.match(/\bcreatePmSettingsPanel\s*\(/g)?.length ?? 0,
    1,
    "app must instantiate exactly one shared PM settings controller",
  );
  assert.match(appJs, /pmSettingsPanel\.bindEntryPoints\(\{\s*document\s*\}\)/);
  assert.match(
    appJs,
    /case "pm_status":[\s\S]{0,200}applyPmSettingsReceiveEvent\(/,
    "pm_status が受信ディスパッチに繋がっていること",
  );
  assert.match(
    appJs,
    /__gwtPmSettingsTestApi\s*=\s*Object\.freeze\(\{[\s\S]{0,160}pmSettingsPanel\.mount\(container\)/,
    "Playwright bridge must mount the app-owned controller, not a test-only duplicate",
  );
});


test("PM Settings routes its known member to Agents without sending a profile write", () => {
  const { document, sent, panel, openedMembers } = fixture(); panel.applyStatus(RUNNING_STATUS);
  document.querySelector('[data-role="pm-open-member"]').click();
  assert.deepEqual(openedMembers, ["pm-member"]); assert.equal(sent.length, 0);
});

test("foreign PM status routes to its project before editing and cannot send through the current socket", () => {
  const { document, sent, panel } = fixture(); panel.applyStatus({ ...RUNNING_STATUS, project_key: 'foreign' });
  assert.equal(document.querySelector('[data-role="pm-open-member"]').disabled, true);
  document.querySelector('[data-role="pm-auto-start"]').dispatchEvent(changeEvent(document));
  assert.equal(sent.length, 0);
});

test("unknown PM status disables shared profile authority, preserves the draft and offers explicit reload", () => {
  const { document, sent, panel, tuningController: c, reloaded } = fixture(); panel.applyStatus(RUNNING_STATUS);
  c.editTuning("pm", "pm-member", { model: "unfinished" });
  panel.applyStatus({ ...RUNNING_STATUS, configured_member_id: null, profile_revision: null, configured_agent_id: null });
  const target = c.model.read().targets["pm:pm-member"];
  assert.equal(target.draft.model, "unfinished"); assert.equal(target.available, false);
  assert.match(document.querySelector('[data-role="pm-configured-profile"]').textContent, /unavailable/i);
  // Issue #8512: Reload profile lives once, in the member details.
  assert.equal(document.querySelector('[data-role="pm-reload-profile"]'), null);
  assert.match(document.querySelector('[data-role="pm-configured-profile"]').textContent, /Reload profile in the Project Manager's member details/);
  c.editTuning("pm", "pm-member", { model: "unsafe" }); assert.equal(sent.length, 1);
});

test("PM pending change includes member identity even when tool/model/reasoning match", () => {
  const { document, panel } = fixture(); panel.applyStatus({ ...RUNNING_STATUS, running_member_id: 'previous-pm' });
  assert.match(document.querySelector('[data-role="pm-pending-chip"]').textContent, /Restart with New Conversation/);
  assert.equal(document.querySelector('[data-role="pm-pending-chip"]').hidden, false);
});

test("PM Settings keeps operational controls and routes profile editing to Agents", () => {
  const { document, panel } = fixture(); panel.applyStatus(RUNNING_STATUS);
  assert.equal(Boolean(document.querySelector('[data-member-tuning-field]')), false);
  assert.ok(document.querySelector('[data-role="pm-open-member"]'));
  for (const role of ['pm-running-as', 'pm-pending-chip', 'pm-auto-start', 'pm-loop-interval', 'pm-restart']) assert.ok(document.querySelector(`[data-role="${role}"]`));
});

test("PM tuning rejects missing project authority and incomplete own identity without overwriting its retained profile", () => {
  const { panel, tuningController: c, sent } = fixture(); panel.applyStatus(RUNNING_STATUS);
  const known = c.model.read().targets['pm:pm-member'].canonical;
  const { project_key: _project, ...unqualified } = RUNNING_STATUS;
  panel.applyStatus({ ...unqualified, profile_revision: 'unqualified-token', configured_model: 'unqualified-model' });
  let target = c.model.read().targets['pm:pm-member'];
  assert.equal(target.available, false, 'a route fallback cannot authorize an unqualified status');
  assert.deepEqual(target.canonical, known);
  panel.applyStatus(RUNNING_STATUS);
  panel.applyStatus({ ...RUNNING_STATUS, configured_member_id: null, profile_revision: 'anonymous-token', configured_model: 'anonymous-model' });
  target = c.model.read().targets['pm:pm-member'];
  assert.equal(target.available, false, 'an absent configured UUID cannot reuse displayed identity');
  assert.deepEqual(target.canonical, known);
  c.editTuning('pm', 'pm-member', { model: 'must-not-send' }); assert.equal(sent.length, 0);
});

test("an explicit foreign PM status leaves a healthy own tuning target unchanged", () => {
  const { panel, tuningController: c } = fixture(); panel.applyStatus(RUNNING_STATUS);
  const known = c.model.read();
  panel.applyStatus({ ...RUNNING_STATUS, project_key: 'foreign', configured_member_id: 'foreign-member', profile_revision: 'foreign-token', configured_model: 'foreign-model' });
  assert.deepEqual(c.model.read(), known, 'foreign metadata neither hydrates nor revokes the current project target');
});

test("a late PM receipt after authority revocation cannot restore edits or replay a newer draft", () => {
  const { panel, tuningController: c, sent, flush } = fixture(); panel.applyStatus(RUNNING_STATUS);
  c.editTuning('pm', 'pm-member', { model: 'submitted' }); const request = sent[0];
  c.editTuning('pm', 'pm-member', { model: 'newer draft' });
  panel.applyStatus({ ...RUNNING_STATUS, profile_revision: null, configured_agent_id: null });
  c.applyPmTuningResult({ project_key: 'project', member_id: 'pm-member', request_id: request.request_id, success: true,
    profile_revision: 'receipt-token', profile: { agent_id: 'claude', model: 'submitted', reasoning: null } }); flush();
  assert.equal(c.model.read().targets['pm:pm-member'].available, false, 'matching late result alone cannot restore authority');
  assert.equal(c.model.read().targets['pm:pm-member'].draft.model, 'newer draft');
  c.editTuning('pm', 'pm-member', { model: 'must-not-send' }); assert.equal(sent.length, 1);
  panel.applyStatus({ ...RUNNING_STATUS, profile_revision: 'fresh-token', configured_model: 'submitted' }); flush();
  assert.equal(c.model.read().targets['pm:pm-member'].available, true);
  assert.equal(c.model.read().targets['pm:pm-member'].draft.model, 'newer draft');
  assert.equal(sent.length, 1, 'fresh status restores reviewable editing without replaying the interrupted write');
  c.editTuning('pm', 'pm-member', { model: 'reviewed draft' }); c.retryTuning('pm', 'pm-member');
  const nextRequest = sent[1]; assert.ok(nextRequest, 'an explicit reviewed edit/retry can save after fresh status');
  panel.applyStatus({ ...RUNNING_STATUS, profile_revision: null });
  c.applyPmTuningResult({ project_key: 'project', member_id: 'pm-member', request_id: nextRequest.request_id, success: false,
    profile_revision: 'failure-readback-token', profile: { agent_id: 'claude', model: 'submitted', reasoning: null }, message: 'Profile refused' });
  assert.equal(c.model.read().targets['pm:pm-member'].available, false, 'failed canonical readback also cannot restore authority');
  assert.equal(c.model.read().targets['pm:pm-member'].draft.model, 'reviewed draft');
});

// Issue #8511: the project execution line (Waiting while a window is open) is
// not a PM state; it lives with the project stop/start in Settings > Issues.
test("PM settings do not show the project execution line", async () => {
  const { createProjectExecutionPolicyModel } = await import('../project-execution-policy-model.js');
  const policy = createProjectExecutionPolicyModel('alpha');
  const { views, panel } = fixture({ executionModel: policy.model });
  panel.applyStatus(RUNNING_STATUS);
  policy.applyStatus({ project_key: 'alpha', generation: 1, revision: 2, choice: 'continue', effective_state: 'waiting', start_reason: 'user_continue', observed_at: '2026-11-03T10:00:00Z' });
  assert.equal(views[0].querySelector('[data-project-execution-status]'), null);
  assert.doesNotMatch(views[0].textContent, /Waiting|Saved choice/);
  assert.match(appJs, /createProjectAutonomyControl: options => \{[\s\S]{0,240}mountProjectExecutionStatus\(control\.element/,
    "the project execution line moves next to the project stop/start control");
});

// Issue #8513: the saved profile is shown once, in the PM member details; the
// panel keeps only the guidance for when it is unavailable.
test("PM settings do not repeat the saved profile shown in the member details", () => {
  const { document, panel } = fixture();
  panel.applyStatus(RUNNING_STATUS);
  const line = document.querySelector('[data-role="pm-configured-profile"]');
  assert.ok(!line || line.hidden, "no second saved-profile summary while the profile is known");
  assert.doesNotMatch(document.body.textContent, /Saved profile:/);
  panel.applyStatus({ ...RUNNING_STATUS, configured_member_id: null, profile_revision: null, configured_agent_id: null });
  assert.equal(document.querySelector('[data-role="pm-configured-profile"]').hidden, false);
});

// Issue #8511: one PM state from pm_status; never "patrolling" while stopped.
test("Agents shows exactly one PM state line, and the patrol line only while the PM runs", () => {
  const { panel, views } = fixture();
  panel.applyExecutionStatus({ effective_state: "running" });
  panel.applyMonitorStatus({ enabled: true });
  const view = views[0];
  const line = () => required(view, '[data-role="pm-running-as"]');
  const patrol = () => required(view, '[data-role="pm-autonomy-status"]');
  const block = { kind: "launch_failed", restart_clears_it: true, reason: "the launch was refused", required_operation: "Press Restart Project Manager.", observed_at: "2026-12-11T00:00:00Z" };
  const cases = [
    [{ ...RUNNING_STATUS, is_running: false, is_starting: true, running_agent_id: null }, "starting", /^Starting$/, null],
    [RUNNING_STATUS, "running", /^Running as: Claude Code$/, "Autonomous loop active"],
    [{ ...RUNNING_STATUS, paused: true }, "running", /^Running as/, "Autonomous loop stopped with the project"],
    [{ ...RUNNING_STATUS, is_running: false, running_agent_id: null }, "stopped", /^Not running$/, null],
    [{ ...RUNNING_STATUS, is_running: false, start_block: block }, "stopped", /not running: the launch was refused/, null],
    [{ ...RUNNING_STATUS, is_running: false, start_block: { ...block, restart_clears_it: false } }, "blocked", /cannot start: the launch was refused\. Restarting will not clear this/, null],
  ];
  for (const [status, kind, text, patrolText] of cases) {
    panel.applyStatus(status);
    assert.equal(line().dataset.pmState, kind);
    assert.match(line().textContent, text);
    assert.equal(view.querySelectorAll('[data-role="pm-running-as"], [data-role="pm-start-block"]').length, 1);
    if (patrolText) {
      assert.equal(patrol().hidden, false);
      assert.equal(patrol().textContent, patrolText);
    } else {
      assert.equal(patrol().hidden, true, `${kind}: a stopped PM is never shown as patrolling`);
      assert.doesNotMatch(view.textContent, /Autonomous loop active/);
    }
  }
  const order = [...view.querySelectorAll('[data-role]')].map(node => node.dataset.role);
  assert.ok(order.indexOf("pm-restart") < order.indexOf("pm-configured-profile"), "Restart sits with the PM state at the top");
  assert.ok(order.indexOf("pm-restart") < order.indexOf("pm-auto-start"));
  assert.match(view.textContent, /When a project opens/, "Auto start is a next-open preference, apart from the state");
});

// Issue #7646 AC-6 (A-26): project settings carry a row naming the PM that
// looks after this project, and it follows a reassignment in the ledger.
test("PM settings name the Project Manager looking after this project and follow a reassignment", () => {
  const { document, panel, flush } = fixture();
  panel.applyStatus(RUNNING_STATUS);
  const row = () => document.querySelector('[data-role="pm-watching"]');
  assert.ok(row(), "the PM row is part of the project settings");
  assert.match(row().textContent, /Project Manager for this project/);
  panel.setPmMember({ name: "Hikari" }); flush();
  assert.match(row().textContent, /Hikari is this device's Project Manager/);
  assert.ok(row().querySelector(".roster-avatar"), "the row shows the PM's avatar");
  panel.setPmMember({ name: "Aoi" }); flush();
  assert.match(row().textContent, /Aoi is this device's Project Manager/);
  assert.doesNotMatch(row().textContent, /Hikari/);
});

// Issue #8639 AC-1: before the first pm_status the panel is loading, not
// unavailable. The buttons stay disabled and say why.
test("#8639: the panel says it is loading until the first PM status arrives", () => {
  const { panel, views: [view], flush } = fixture();
  flush();
  const status = required(view, '[data-role="pm-running-as"]');
  assert.equal(status.textContent, "Loading Project Manager status…");
  assert.equal(status.dataset.pmState, "loading");
  for (const role of ["pm-restart", "pm-restart-new", "pm-repair", "pm-open-member"]) {
    const button = required(view, `[data-role="${role}"]`);
    assert.equal(button.disabled, true, `${role} waits for the status`);
    assert.match(button.dataset.issueExplanation || "", /status loads/, `${role} says why it is disabled`);
  }

  panel.applyStatus(RUNNING_STATUS);
  assert.doesNotMatch(status.textContent, /Loading/);
  const restart = required(view, '[data-role="pm-restart"]');
  assert.equal(restart.disabled, false);
  assert.doesNotMatch(restart.dataset.issueExplanation, /status loads/);
  assert.equal(required(view, '[data-role="pm-repair"]').hasAttribute("data-issue-explanation"), false);

  panel.applyStatus({ available: false });
  assert.equal(status.textContent, "Project Manager unavailable for this project.",
    "a delivered unavailable status still says unavailable");
});

// Issue #8639 AC-2: an empty PM name only means "no PM" once the roster has
// arrived; before that the First-run setup hint would send people the wrong way.
test("#8639: the First-run setup hint waits for the roster", () => {
  const { document, panel, flush } = fixture();
  const row = () => document.querySelector('[data-role="pm-watching"]');
  panel.setPmMember({ name: "" }); flush();
  assert.doesNotMatch(row().textContent, /First-run setup/);
  panel.setPmMember({ name: "", known: true }); flush();
  assert.match(row().textContent, /First-run setup/);
  panel.setPmMember({ name: "Hikari", known: true }); flush();
  assert.match(row().textContent, /Hikari is this device's Project Manager/);
  assert.match(appJs, /pmSettingsPanel\.setPmMember\(\{ name, avatar, known \}\)/,
    "app.js tells the panel whether the roster has arrived");
});

test("#8553: patrol and drain changes preserve pending interval edits and validation", () => {
  const { panel, views: [view], sent } = fixture();
  panel.applyStatus(RUNNING_STATUS);
  const interval = required(view, '[data-role="pm-loop-interval"]');
  interval.value = "7";
  interval.dispatchEvent(changeEvent(view.ownerDocument));
  panel.applyMonitorStatus({ enabled: false });
  assert.equal(required(view, '[data-role="pm-autonomy-status"]').textContent, "Issues monitoring stopped");
  panel.applyExecutionStatus({ effective_state: "stopped" });
  assert.equal(required(view, '[data-role="pm-autonomy-status"]').textContent, "Autonomous loop stopped with the project");
  assert.equal(interval.value, "7");
  assert.equal(interval.getAttribute("aria-invalid"), "true");
  assert.deepEqual(sent, []);
});

test("#8920: PM repair distinguishes matching prefixes and only sends the original Session ID", async () => {
  const { formatObservedTime } = await import("../time-format.js");
  const { panel, views: [view], sent, confirmed } = fixture();
  panel.applyStatus({ ...RUNNING_STATUS, is_running: false });
  required(view, '[data-role="pm-repair"]').click();
  const ids = ["session:12345678-aaaa", "session:12345678-bbbb"];
  const created_at = "2026-12-14T05:06:07Z";
  panel.applyRepair({ project_key: "project", revision: "r", reason: "Wrong project",
    candidates: ids.map(session_id => ({ session_id, created_at, agent_id: "codex" })) });
  const register = required(view, '[data-role="pm-repair-register"]');
  const reason = register.getAttribute("aria-description");
  assert.match(reason, /choose a session/i);
  assert.ok(view.textContent.includes(reason));
  const select = required(view, '[data-role="pm-repair-session"]');
  const labels = [...select.options].slice(1).map(option => option.textContent);
  assert.notEqual(labels[0], labels[1]);
  for (const label of labels) {
    assert.ok(label.includes(formatObservedTime(created_at).text));
    assert.ok(label.includes("12345678") && !label.includes(created_at) && !ids.some(id => label.includes(id)));
  }
  select.options[2].selected = true;
  select.dispatchEvent(new view.ownerDocument.defaultView.Event("change", { bubbles: true }));
  assert.equal(register.getAttribute("aria-description"), null);
  assert.equal(required(view, ".pm-repair-options details code").textContent, ids[1]);
  register.click();
  assert.ok(confirmed.at(-1).includes(labels[1]) && !confirmed.at(-1).includes(ids[1]));
  assert.equal(sent.at(-1).session_id, ids[1]);
});

test("#8553: repair requires an explicit local Session and current registration revision", () => {
  const { panel, views: [view], sent } = fixture();
  const find = role => required(view, `[data-role="pm-repair${role}"]`);
  assert.match(appJs, /case "pm_repair":\s*pmRepairModel.update/);
  assert.match(appJs, /pmRepairModel.subscribe.*pmSettingsPanel.applyRepair\(event\)/);
  panel.applyStatus({ ...RUNNING_STATUS, is_running: false });
  find("").click();
  assert.deepEqual(sent, [{ kind: "get_pm_repair", project_key: "project" }]);
  const receipt = { project_key: "project", revision: "r1", reason: "Different project",
    candidates: [{ session_id: "a", agent_id: "codex", created_at: "2026-12-14" }] };
  panel.applyRepair({ ...receipt, project_key: "other" });
  assert.doesNotMatch(view.textContent, /Different project/);
  panel.applyRepair(receipt);
  assert.match(view.textContent, /Different project/);
  assert.ok(view.querySelector('[data-react-island="pm-registration-repair"]'));
  const chooseSession = select => {
    select.options[1].selected = true;
    select.dispatchEvent(new view.ownerDocument.defaultView.Event("change", { bubbles: true }));
  };
  const previous = find("-session");
  chooseSession(previous);
  assert.equal(find("-register").disabled, false);
  panel.applyRepair({ ...receipt, candidates: [...receipt.candidates] });
  const select = find("-session");
  assert.equal(select.options.length, 2);
  assert.equal(find("-register").disabled, true);
  chooseSession(select);
  find("-register").click();
  assert.deepEqual(sent.at(-1), { kind: "repair_pm_registration", project_key: "project", revision: "r1", session_id: "a" });
  panel.applyRepair({ ...receipt, error: "Registration changed" });
  assert.match(view.textContent, /Registration changed/);
  assert.equal(view.querySelector('[data-role="pm-repair-register"]'), null);
  find("").click();
  panel.applyRepair({ ...receipt, reason: null });
  assert.equal(view.querySelector('[data-role="pm-repair-unlink"]'), null);
  find("").click();
  panel.applyRepair({ ...receipt, revision: "r2", candidates: [] });
  find("-unlink").click();
  assert.deepEqual(sent.at(-1), { kind: "repair_pm_registration", project_key: "project", revision: "r2", session_id: null });
  panel.applyRepair({ ...receipt, saved: true });
  assert.equal(view.querySelector('[data-role="pm-repair-unlink"]'), null);
});

test("#8553: Agents offers the shared force-stop control only during a project drain", () => {
  const { document } = parseHTML(html);
  const sent = [];
  const element = document.createElement("div");
  let update, force;
  const panel = createPmSettingsPanel({ document, projectKey: "project", send: event => sent.push(event),
    createProjectAutonomyControl(options) {
      force = options.send;
      return { element, update: value => { update = value; }, unmount: () => element.remove() };
    } });
  const root = document.createElement("div");
  document.body.append(root);
  panel.mount(root);
  panel.applyStatus({ ...RUNNING_STATUS, paused: true });
  const drain = { deadline_ms: 100, targets: [{ issue_number: 1 }] };
  panel.applyMonitorStatus({ enabled: false, active_count: 1, drain });
  assert.equal(update.drain, drain);
  assert.equal(element.isConnected, true);
  const target = { deadline_ms: 100, target: drain.targets[0] };
  force(false, target);
  assert.deepEqual(sent, [{ kind: "set_project_autonomy", running: false, force_stop: target }]);
  panel.applyMonitorStatus({ enabled: false, active_count: 0 });
  assert.equal(element.isConnected, false);
});

test("#8530 PM restart shows project-scoped refusal and failed sends beside the controls", () => {
  const { panel, document, flush } = fixture();
  panel.applyStatus(RUNNING_STATUS);
  panel.applyRestartRejected(null);
  panel.applyRestartRejected({ project_key: "foreign", message: "Wrong project" });
  flush();
  assert.equal(document.querySelector("[data-role=pm-restart-error]"), null);
  panel.applyRestartRejected({ project_key: "project", message: "Could not lock PM registration." });
  panel.applyStatus(RUNNING_STATUS);
  flush();
  assert.match(required(document, "[data-role=pm-restart-error]").textContent, /lock PM registration/);
  required(document, "[data-role=pm-restart]").click();
  flush();
  assert.equal(document.querySelector("[data-role=pm-restart-error]"), null);
  const offline = fixture({ unavailable: true });
  offline.panel.applyStatus(RUNNING_STATUS);
  required(offline.document, "[data-role=pm-restart-new]").click();
  offline.flush();
  assert.match(required(offline.document, "[data-role=pm-restart-error]").textContent, /Reconnect/);
});
