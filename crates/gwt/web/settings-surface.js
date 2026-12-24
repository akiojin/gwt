import { shortIdentifier } from "./time-format.js";
// SPEC-3064 Phase 3 (E4) — Settings windows surface extracted from app.js.
// Owns the Settings window body (tabbed System / Custom Agents / Agent
// Backends / Usage & Limits surface), the customAgentsModel /
// agentBackendsModel / systemSettingsModel stores, the Teams channel link
// converters, the add-from-preset flow, the autostart appliers, and the
// systemSettingsInteractionGuard that defers destructive System panel
// re-renders while a native <select> dropdown is open. Pure movement from
// app.js: behavior, DOM output, and WS protocol are unchanged; the moved
// code keeps its original app.js indentation.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - createNode(tag, className, textContent): shared DOM helper owned by
//   app.js (also used by Board / wizard surfaces).
// - focusWindowLocally(windowId): local z-order focus bookkeeping.
// - activeProjectTab(): active project tab accessor.
// - focusOrSpawnPreset(preset): focus-or-spawn a preset window (used by the
//   document-level "settings:open" dispatch).
// - renderUsagePanel(panel): Usage & Limits panel renderer. Instance
//   function created by createProviderUsageSurface in app.js (its usage
//   snapshot state lives there), so it must be injected rather than
//   imported as a sibling module.
// - getIndexStatus: per-project shared index status snapshot owned by the
//   Project Index surface instance created in app.js (E3).
import { createInteractionGuard } from "./interaction-guard.js";
import { renderIndexSettingsPanel } from "./index-settings-panel.js";
import { renderCustomAgentEnvEditor } from "./custom-agent-env-editor.js";
import { renderHookCenterPanel, hookRepairUnavailableReason } from "./hook-center-panel.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createRepositoryLabelChip } from "./ui-content.js";
import { ultrafastUnavailableReason } from "./launch-controls.js";
import { bindControlExplanations, setControlExplanation } from "./control-explanations.js";
import { SETUP_REVIEW_STEPS, firstRunSetupUrlPath } from "./first-run-setup.js";

function renderUpdateSettingsStatus(panel, status, send) {
  const document = panel.ownerDocument;
  panel.replaceChildren();
  const values = document.createElement("p");
  values.className = "settings-help";
  const configured = status.auto_apply_updates;
  values.textContent = `Saved: ${configured == null ? "Default (Off)" : configured ? "On" : "Off"} · Effective: ${status.auto_apply_updates_effective ? "On" : "Off"}`;
  panel.appendChild(values);
  // Issue #7248 AC-2: the last settled apply (outcome, target, expected /
  // observed version, time) and this session's last apply error, whatever the
  // update CTA status was when it arrived.
  renderApplyOutcome();
  const drain = status.update_drain;
  const pending = document.createElement("p");
  pending.className = "settings-help";
  pending.textContent = drain ? `Update ${drain.version} pending · ${drain.reason || "waiting"}` : "No update pending";
  panel.appendChild(pending);
  if (!drain) return;
  const list = document.createElement("ul");
  list.className = "settings-help";
  list.setAttribute("aria-label", "Update blockers");
  for (const blocker of drain.blocking || []) {
    const item = document.createElement("li");
    switch (blocker.kind) {
      case "active_pane": item.textContent = `Agent: ${blocker.label} (${blocker.state})`; break;
      case "pending_acquire_claim": item.textContent = `Pending claim: #${blocker.issue_number}`; break;
      case "active_execution": item.textContent = `Active execution: ${blocker.worktree}`; break;
      case "held_verification_lease": item.textContent = `Verification: ${blocker.lease_id}`; break;
      default: item.textContent = blocker.kind || "Waiting for work to finish";
    }
    list.appendChild(item);
  }
  if (!list.children.length) pending.textContent += " · waiting for quiet observations";
  panel.appendChild(list);

  function renderApplyOutcome() {
    const result = status.last_apply_result;
    const line = document.createElement("p");
    line.className = "settings-help";
    line.dataset.updateLastApplyResult = "true";
    if (!result) {
      line.textContent = "Last update: none recorded";
    } else if (result.outcome === "failure") {
      line.setAttribute("role", "alert");
      line.textContent = `Last update: Failed · v${result.from_version} → v${result.to_version} · expected v${result.to_version}, observed v${result.observed_version} · ${result.recorded_at}`
        + (result.message ? ` · ${result.message}` : "");
    } else {
      line.textContent = `Last update: Succeeded · v${result.from_version} → v${result.to_version} · observed v${result.observed_version} · ${result.recorded_at}`;
    }
    panel.appendChild(line);
    const error = status.last_apply_error;
    if (error) {
      const errorLine = document.createElement("p");
      errorLine.className = "settings-help";
      errorLine.dataset.updateLastApplyError = "true";
      errorLine.setAttribute("role", "alert");
      errorLine.textContent = `Last apply error: ${error.stage || "Update"} — ${error.reason || "Unknown reason"} · ${error.at}`;
      panel.appendChild(errorLine);
    }
    if (!error && result?.outcome !== "failure") return;
    const openLog = document.createElement("button");
    openLog.type = "button";
    openLog.className = "wizard-button is-compact";
    openLog.dataset.updateOpenLog = "true";
    openLog.textContent = "Open update log";
    openLog.addEventListener("click", () => {
      const message = { kind: "open_update_log" };
      if (error?.log_path) message.log_path = error.log_path;
      send?.(message);
    });
    panel.appendChild(openLog);
  }
}

function settingsTabId(windowId, tabId) {
  return `settings-${windowId}-tab-${tabId}`;
}

function settingsPanelId(windowId, tabId) {
  return `settings-${windowId}-panel-${tabId}`;
}

function linkSettingsPanel(panel, windowId, tabId) {
  panel.id = settingsPanelId(windowId, tabId);
  panel.setAttribute("aria-labelledby", settingsTabId(windowId, tabId));
}

// Keep vendor banners and build hashes in diagnostics, not comparison columns.
function supportedAgentVersion(value) {
  return value?.match(/(?:^|[\s(])v?(\d+\.\d+\.\d+(?:-[\da-z.-]+)?)(?:\+[\da-z.-]+)?(?=$|[\s)])/i)?.[1] || null;
}

// SPEC #5017: maintain the built-in catalog without changing launch profiles.
function renderSupportedAgentsPanel(panel, agents, options) {
  const document = panel.ownerDocument;
  if (agents === null) {
    panel.replaceChildren();
    const loading = document.createElement("p");
    loading.className = "settings-help";
    loading.setAttribute("role", "status");
    loading.textContent = "Loading agent detection…";
    panel.appendChild(loading);
    return;
  }
  const send = options?.send || (() => {});
  const maintenance = options?.maintenanceByAgent || new Map();
  const busy = Array.from(maintenance.values()).some((entry) => entry.pending);
  // Keep the local checkbox mounted while catalog tables advance in a frame.
  const automaticLabel = panel.querySelector(".settings-checkbox-label") || document.createElement("label");
  for (const child of [...panel.childNodes]) if (child !== automaticLabel) child.remove();
  automaticLabel.className = "settings-checkbox-label";
  const automatic = automaticLabel.querySelector("input") || document.createElement("input");
  automatic.type = "checkbox";
  automatic.className = "settings-checkbox";
  automatic.setAttribute("aria-label", "Automatically update agents");
  automatic.checked = options?.autoUpdate === true;
  automatic.disabled = busy;
  automatic.onchange = () => {
    send({ kind: "set_agent_auto_update", enabled: automatic.checked });
  };
  if (!automatic.parentNode) {
    automaticLabel.appendChild(automatic);
    automaticLabel.appendChild(document.createTextNode("Automatically update agents"));
  }
  if (automaticLabel.parentNode !== panel) panel.appendChild(automaticLabel);
  const help = document.createElement("p");
  help.className = "settings-help";
  help.textContent = "At the next app startup, update installed agents with a verified update route and a known newer version. "
    + "A tool is skipped while an agent window, including the Project Manager, is running it. "
    + "Nothing is installed automatically. Manual installs and updates of a tool are refused while an agent window "
    + "is running that tool; close those windows and retry. Update failures leave launches available.";
  panel.appendChild(help);
  const globalResult = maintenance.get("");
  if (globalResult?.message) {
    const status = document.createElement("p");
    status.className = "settings-status";
    status.setAttribute("role", globalResult.success === false ? "alert" : "status");
    status.textContent = globalResult.message;
    panel.appendChild(status);
  }
  const table = document.createElement("table");
  table.className = "settings-supported-agents";
  table.setAttribute("aria-label", "Supported agents and installed versions");
  const head = document.createElement("thead");
  const header = document.createElement("tr");
  head.appendChild(header);
  table.appendChild(head);
  for (const label of ["Agent", "Status", "Installed version", "Available version", "Actions"]) {
    const cell = document.createElement("th");
    cell.setAttribute("scope", "col");
    cell.textContent = label;
    cell.title = label;
    header.appendChild(cell);
  }
  const body = document.createElement("tbody");
  table.appendChild(body);
  for (const agent of agents) {
    const row = document.createElement("tr");
    body.appendChild(row);
    row.dataset.agentId = agent.id;
    const rawVersion = agent.installed_version?.trim();
    const version = supportedAgentVersion(rawVersion);
    const values = [
      `${agent.name} (${agent.id})`,
      agent.installed ? "Installed" : "Not installed",
      agent.installed
        ? version || "Unknown"
        : "Not installed",
      agent.available_version
        ? agent.up_to_date
          ? `${agent.available_version} · Latest`
          : agent.available_version
        : "Unknown",
    ];
    for (const value of values) {
      const cell = document.createElement("td");
      cell.textContent = value;
      cell.title = value;
      row.appendChild(cell);
    }
    if (agent.installed) row.children[2].title = rawVersion || "Installed version unavailable";
    row.children[3].title = agent.update_check_error || agent.available_version || "Available version unavailable";
    const actions = document.createElement("td");
    const action = !agent.installed && agent.install_supported
      ? "install"
      : agent.installed && agent.update_available ? "update" : null;
    if (action) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "wizard-button";
      const label = `${action === "install" ? "Install" : "Update"} ${agent.name}`;
      button.textContent = action === "install" ? "Install" : "Update";
      button.setAttribute("aria-label", label);
      button.disabled = busy;
      button.addEventListener("click", () => {
        send({ kind: "maintain_supported_agent", agent_id: agent.id, action });
      });
      actions.appendChild(button);
    }
    const result = maintenance.get(agent.id);
    if (result?.message) {
      const status = document.createElement("p");
      status.className = "settings-status settings-agent-maintenance-result";
      status.dataset.agentMaintenanceId = agent.id;
      status.setAttribute("role", result.success === false ? "alert" : "status");
      status.textContent = `${agent.name}: ${result.message}`;
      if (result.before_version || result.after_version) {
        status.textContent += ` Before: ${result.before_version || "Unknown (version unavailable)"}. `
          + `After: ${result.after_version || "Unknown (version unavailable)"}.`;
      }
      status.title = status.textContent;
      panel.appendChild(status);
    }
    row.appendChild(actions);
  }
  panel.appendChild(table);
}

function scopeSettingsControlIds(panel) {
  for (const control of panel.querySelectorAll("input[id], select[id]")) {
    const id = control.id;
    control.id = `${panel.id}-${id}`;
    for (const label of panel.querySelectorAll("label[for]")) {
      if (label.getAttribute("for") === id) label.setAttribute("for", control.id);
    }
  }
}



function renderIssuesSettingsPanel(panel, options) {
  const { project, status, send, launchControls = [], catalog = {}, autonomyControl = null } = options;
  const document = panel.ownerDocument;
  const labelsScrollTop = panel.querySelector(".settings-label-options")?.scrollTop ?? 0;
  const focusedLabel = panel.dataset.pendingLabelFocus ?? (panel.contains(document.activeElement) ? document.activeElement?.dataset.repositoryLabel : undefined);
  const restoreRefreshFocus = panel.contains(document.activeElement) && document.activeElement?.dataset.action === "refresh-repository-labels";
  panel.replaceChildren();
  const heading = document.createElement("h3");
  heading.className = "settings-section-heading";
  heading.textContent = `Project settings · ${project?.name || project?.project_root || "No project"}`;
  panel.appendChild(heading);
  const description = document.createElement("p");
  description.className = "settings-help settings-issues-description";
  description.textContent = project?.project_root || "Open a project to configure Issues.";
  description.title = description.textContent;
  panel.appendChild(description);
  const group = name => {
    const section = document.createElement("fieldset");
    section.className = "settings-section";
    section.disabled = !status;
    const legend = document.createElement("legend");
    legend.textContent = name;
    section.appendChild(legend);
    panel.appendChild(section);
    return section;
  };
  const row = (section, name, control) => {
    const label = document.createElement("label");
    label.className = "settings-field";
    const caption = document.createElement("span");
    caption.textContent = name;
    label.appendChild(caption);
    label.appendChild(control);
    section.appendChild(label);
    return label;
  };
  const field = (section, name, type, value) => {
    const input = document.createElement("input");
    input.type = type;
    input.className = type === "checkbox" ? "settings-checkbox" : "settings-input";
    input.setAttribute("aria-label", name);
    if (type === "checkbox") input.checked = value === true;
    else input.value = String(value ?? "");
    row(section, name, input);
    return input;
  };
  const launch = group("Launch control");
  // Issue #7728: monitoring has no switch of its own. It follows the one
  // project stop/start, shared with the Hub project list.
  if (autonomyControl) {
    const field = document.createElement("div");
    field.className = "settings-field";
    field.dataset.settingsLaunchAction = "project-autonomy";
    const caption = document.createElement("span");
    caption.textContent = "Project";
    field.append(caption, autonomyControl.element);
    setControlExplanation(autonomyControl.element, "Stop or start this project. Stopping halts new Issue assignments and the Project Manager patrol together; agents already working finish first.", "settings-project-autonomy");
    launch.appendChild(field);
  }
  for (const [action, name, key, kind] of [
    ["monitor-autonomous", "Autonomous", "autonomous_mode", "set_issue_monitor_autonomous_mode"],
  ]) {
    const slot = document.createElement("span");
    let control = launchControls.find(control => control.dataset.action === action);
    if (!control) {
      control = document.createElement("input");
      control.type = "checkbox";
      control.className = "settings-checkbox";
      control.dataset.action = action;
      control.setAttribute("aria-label", name);
      control.addEventListener("change", () => {
        const enabled = control.checked;
        control.checked = control.dataset.confirmed === "true";
        send({ kind, enabled });
      });
    }
    control.checked = status?.[key] === true;
    control.dataset.confirmed = String(control.checked);
    control.disabled = !status;
    setControlExplanation(control, "Allow eligible issues to run without waiting for human approval. Also send structured gwt feedback without a dialog; free text is excluded. This is separate from Auto capacity. Feedback needs existing GH_TOKEN/GITHUB_TOKEN credentials; GitHub CLI sign-in alone keeps it unsent.", `settings-${action}`);
    slot.appendChild(control);
    row(launch, name, slot).dataset.settingsLaunchAction = action;
  }
  const replenishment = group("Refill");
  const refill = field(replenishment, "Auto-refill", "checkbox", status?.terminal_queue_auto_refill);
  const limit = field(replenishment, "Refill limit", "number", status?.terminal_queue_auto_refill_limit ?? 0);
  setControlExplanation(refill, "Automatically add eligible issues to the launch queue when it has fewer issues than the refill limit.", "settings-auto-refill");
  setControlExplanation(limit, "Target number of eligible issues kept in the launch queue by Auto-refill. Turning Auto-refill on with 0 uses the default limit of 3.", "settings-refill-limit");
  limit.min = "0";
  limit.step = "1";
  const saveRefill = () => {
    const value = Number(limit.value);
    if (Number.isInteger(value) && value >= 0) send({ kind: "set_issue_monitor_auto_refill", enabled: refill.checked, limit: value });
  };
  refill.addEventListener("change", saveRefill);
  limit.addEventListener("change", saveRefill);
  const target = group("Target");
  const labels = document.createElement("div");
  labels.className = "settings-label-options";
  labels.setAttribute("role", "group");
  labels.setAttribute("aria-label", "Allowed labels");
  setControlExplanation(labels, "Only matching issues enter the launch queue. Select one or more repository labels, or clear all selections to allow every label.", "settings-allowed-labels");
  const help = document.createElement("p");
  help.className = "settings-help";
  help.textContent = "Match any selected label. No selection allows all labels.";
  target.appendChild(help);
  target.appendChild(labels);
  const labelKey = name => name.replace(/[A-Z]/g, character => character.toLowerCase());
  const activeLabel = name => labelKey(name.trim()) !== "auto-merge";
  const selected = new Set((status?.allowed_labels || []).filter(activeLabel));
  const available = new Map((catalog.labels || []).filter(label => activeLabel(label.name)).map(label => [labelKey(label.name), label]));
  const names = [...available.values()].map(label => label.name)
    .concat([...selected].filter(name => !available.has(labelKey(name))));
  for (const name of names) {
    const label = document.createElement("label");
    label.className = "settings-label-option";
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.setAttribute("aria-label", name);
    checkbox.dataset.repositoryLabel = name;
    const wasSelected = [...selected].some(value => labelKey(value) === labelKey(name));
    checkbox.checked = wasSelected;
    checkbox.disabled = options.labelsPending === true;
    checkbox.addEventListener("change", () => {
      const next = [...selected].filter(value => labelKey(value) !== labelKey(name));
      if (checkbox.checked) next.push(name);
      checkbox.checked = wasSelected;
      panel.dataset.pendingLabelFocus = name;
      for (const input of labels.querySelectorAll("input")) input.disabled = true;
      send({ kind: "set_issue_monitor_allowed_labels", allowed_labels: next });
    });
    label.appendChild(checkbox);
    label.appendChild(createRepositoryLabelChip(document, name, available.get(labelKey(name))?.color));
    if (catalog.loaded && !available.has(labelKey(name))) {
      const missing = document.createElement("span");
      missing.className = "settings-help";
      missing.textContent = "Unavailable on GitHub";
      label.appendChild(missing);
    }
    labels.appendChild(label);
  }
  if (!names.length) {
    const empty = document.createElement("p");
    empty.className = "settings-help";
    empty.textContent = catalog.loaded ? "This repository has no labels." : "Loading repository labels…";
    labels.appendChild(empty);
  }
  if (catalog.error) {
    const error = document.createElement("p");
    error.className = "settings-help";
    error.setAttribute("role", "alert");
    error.textContent = catalog.error;
    target.appendChild(error);
  }
  const refresh = document.createElement("button");
  refresh.type = "button";
  refresh.className = "wizard-button is-compact";
  refresh.textContent = "Refresh labels";
  refresh.dataset.action = "refresh-repository-labels";
  refresh.setAttribute("aria-label", "Refresh repository labels");
  refresh.addEventListener("click", () => send({ kind: "get_repository_labels", refresh: true }));
  target.appendChild(refresh);
  if (restoreRefreshFocus) refresh.focus({ preventScroll: true });
  else if (focusedLabel !== undefined && !options.labelsPending) {
    const replacement = [...labels.querySelectorAll("input")].find(input => input.dataset.repositoryLabel === focusedLabel);
    (replacement || refresh).focus({ preventScroll: true });
    delete panel.dataset.pendingLabelFocus;
  }
  labels.scrollTop = labelsScrollTop;
}

function renderCandidateSaveError(panel, event) {
  if (!event || Number(panel.dataset.pendingRequest) !== event.request_id) return;
  panel.dataset.saving = "false";
  delete panel.dataset.pendingRequest;
  for (const [control, disabled] of panel.candidateDisabledControls || []) control.disabled = disabled;
  panel.candidateStructuralSave = false;
  const feedback = panel.querySelector("[data-candidate-status]");
  if (feedback) {
    feedback.textContent = event.message;
    feedback.dataset.kind = "error";
    feedback.setAttribute("role", "alert");
    const field = event.message.match(/\b(prefer_for|agent_member_id|agent_id|model|reasoning|session_mode|runtime_target|docker_service|docker_lifecycle_intent|windows_shell|skip_permissions|fast_mode)\b/)?.[1];
    const row = panel.candidateSaveTarget?.closest("fieldset") || panel;
    const rejectedTag = event.message.match(/prefer_for entry ("(?:\\.|[^"\\])*")/)?.[1];
    const rejectedInput = rejectedTag && [...panel.querySelectorAll('[data-profile-field="prefer_for"]')]
      .find(control => control.value.split(",").some(tag => tag.trim() === JSON.parse(rejectedTag)));
    const input = rejectedInput || (field && row.querySelector(`[data-profile-field="${field}"]`)) || panel.candidateSaveTarget;
    if (input?.isConnected) {
      input.setAttribute("aria-invalid", "true");
      input.closest(".settings-field")?.after(feedback);
    }
  }
}

function reconcileCandidateSave(panel, event) {
  if (!event || Number(panel.dataset.pendingRequest) !== event.request_id) return;
  panel.dataset.saving = "false";
  delete panel.dataset.pendingRequest;
  if (panel.candidateStructuralSave) {
    panel.dataset.dirty = "false";
    panel.candidateStructuralSave = false;
    return true;
  }
  let dirty = [...panel.candidateSubmittedValues || []].some(([input, value]) =>
    (input.type === "checkbox" ? input.checked : input.value) !== value);
  const focused = panel.ownerDocument.activeElement;
  for (const [index, row] of [...panel.querySelectorAll("fieldset[data-agent-id]")].entries()) {
    const profile = event.profiles?.[index];
    if (!profile) continue;
    for (const input of row.querySelectorAll("[data-profile-field]")) {
      const value = input.type === "checkbox" ? input.checked : input.value;
      if (panel.candidateSubmittedValues?.get(input) !== value) {
        dirty = true;
        continue;
      }
      // Even a successful normalization must not move a live text cursor.
      if (input === focused) continue;
      const key = input.dataset.profileField;
      if (key === "model" || key === "reasoning") continue;
      if (input.dataset.inheritedDefault !== undefined && !input.dataset.profileEdited && profile[key] == null) continue;
      if (input.type === "checkbox") input.checked = profile[key] === true;
      else {
        const saved = key === "prefer_for" ? (profile[key] || []).join(", ")
          : key === "runtime_target" && profile.runtime_inherit ? "Inherit"
            : String(profile[key] ?? ({ session_mode: "Normal", runtime_target: "Host", docker_lifecycle_intent: "Connect" }[key] || ""));
        if (input.localName === "select") {
          if (![...input.options].some(option => option.value === saved)) {
            const option = panel.ownerDocument.createElement("option");
            option.value = saved;
            option.textContent = saved || "Auto";
            input.appendChild(option);
          }
          [...input.options].find(option => option.value === saved).selected = true;
        } else input.value = saved;
      }
    }
  }
  if (!dirty) for (const invalid of panel.querySelectorAll('[aria-invalid="true"]')) invalid.removeAttribute("aria-invalid");
  panel.dataset.dirty = String(dirty);
  const feedback = panel.querySelector("[data-candidate-status]");
  if (feedback && !(dirty && feedback.dataset.kind === "error")) {
    feedback.textContent = "Saved candidates.";
    feedback.dataset.kind = "success";
    feedback.setAttribute("role", "status");
  }
}

export function renderMemberTuningControls(host, options) {
  const { target, choices = null, available = true, launchFields = true, onEdit = () => {}, onRetry = () => {}, onReload = null, onReloadCatalog = null } = options;
  const editable = available && target?.available !== false;
  const document = host.ownerDocument;
  host.dataset.memberTuningHost = "";
  const identity = target ? `${target.canonical.role}:${target.canonical.member_id}` : "unavailable";
  if (host.memberTuningIdentity !== identity) {
    host.replaceChildren(); host.memberTuningIdentity = identity;
    const owns = control => host.memberTuningIdentity === identity && host.isConnected && control.isConnected && host.contains(control);
    const title = document.createElement("h4"); title.textContent = target?.canonical.role === "pm" ? "Saved Project Manager profile" : "Saved implementation settings"; host.append(title);
    // Issue #7647: the agent ledger offers no tool, model or reasoning for a
    // member; those controls stay in the document, unshown, for the shared
    // state below.
    const launchHost = launchFields ? host : host.appendChild(Object.assign(document.createElement("div"), { hidden: true }));
    if (!launchFields) launchHost.dataset.memberTuningLaunch = "";
    for (const [key, caption] of [["agent_id", "Tool"], ["model", "Model"], ["reasoning", "Reasoning"]]) {
      if (key === "reasoning" && (target?.canonical.role === "pm" || (!target && launchFields))) continue;
      const label = document.createElement("label"); label.className = "settings-field";
      const text = document.createElement("span"); text.textContent = caption;
      const selectTool = key === "agent_id" && target?.canonical.role === "implementation";
      const input = document.createElement(selectTool ? "select" : "input");
      if (!selectTool) input.type = "text";
      input.className = selectTool ? "settings-select" : "settings-input";
      input.dataset.memberTuningField = key; input.setAttribute("aria-label", caption);
      if (selectTool) {
        input.addEventListener("change", () => {
          if (!owns(input) || input.disabled || ![...input.options].some(option => option.value === input.value && !option.disabled)) return;
          if (input.value !== host.memberTuningAgentId) for (const field of host.querySelectorAll('input[data-member-tuning-field]')) { field.memberComposing = false; field.value = ""; }
          host.memberTuningOptions.onEdit({ agent_id: input.value });
        });
        label.append(text, input); launchHost.append(label); continue;
      }
      const list = document.createElement("datalist"); list.id = `member-tuning-${key}-${Math.random().toString(36).slice(2)}`;
      input.setAttribute("list", list.id); label.append(text, input, list); launchHost.append(label);
      const edit = composing => { if (owns(input) && !input.disabled) host.memberTuningOptions.onEdit({ [key]: input.value }, { composing }); };
      input.addEventListener("compositionstart", () => { input.memberComposing = owns(input); if (input.memberComposing) edit(true); });
      input.addEventListener("compositionend", () => { const completed = input.memberComposing && owns(input); input.memberComposing = false; if (completed) edit(false); });
      input.addEventListener("input", event => edit(input.memberComposing || event.isComposing === true));
    }
    if (target?.canonical.role === "implementation") {
      const label = document.createElement("label"); label.className = "settings-field";
      const text = document.createElement("span"); text.textContent = "Runtime";
      const control = document.createElement("select"); control.className = "settings-select";
      control.dataset.memberTuningField = "runtime_target"; control.setAttribute("aria-label", "Runtime");
      for (const [value, name] of [["", "Inherit launch runtime"], ["Host", "Host"], ["Docker", "Docker"]]) { const option = document.createElement("option"); option.value = value; option.textContent = name; control.append(option); }
      control.addEventListener("change", () => {
        if (owns(control) && !control.disabled) host.memberTuningOptions.onEdit({ runtime_target: control.value || null });
      });
      label.append(text, control); host.append(label);
      const support = document.createElement("p"); support.className = "settings-help"; support.dataset.permissionsSupport = ""; support.setAttribute("role", "status"); host.append(support);
      const scope = document.createElement("p"); scope.className = "settings-help";
      scope.textContent = "Saved member settings apply to new saved-profile candidate launches. Launch Agent uses its current form; Auto uses tier settings. Current work, history and resumed conversations keep their recorded settings. Inherit uses each route's existing defaults; Docker availability is checked at launch."; host.append(scope);
      const tools = document.createElement("button"); tools.type = "button"; tools.className = "wizard-button"; tools.dataset.action = "manage-tools"; tools.textContent = "Manage tools";
      tools.title = "Open supported tools to manage installation and updates.";
      tools.addEventListener("click", () => { if (owns(tools) && !tools.disabled) document.dispatchEvent(new document.defaultView.CustomEvent("settings:open", { detail: { target: "supported-agents" } })); });
      host.append(tools);
      const signIn = document.createElement("button"); signIn.type = "button"; signIn.className = "wizard-button"; signIn.dataset.action = "sign-in-shell"; signIn.textContent = "Open shell for sign-in";
      signIn.title = "Open a shell and use your tool's native sign-in command. No command runs automatically.";
      signIn.addEventListener("click", () => { if (owns(signIn) && !signIn.disabled) document.dispatchEvent(new document.defaultView.CustomEvent("op:command", { detail: { id: "spawn-shell" } })); });
      host.append(signIn);
    }
    if (target?.canonical.role === "pm") {
      const label = document.createElement("label"); label.className = "settings-field";
      const caption = document.createElement("span"); caption.textContent = "Speed";
      const speed = document.createElement("select"); speed.className = "settings-select";
      speed.dataset.memberTuningField = "speed"; speed.setAttribute("aria-label", "Speed");
      setControlExplanation(speed, "Codex reports which speeds this account can use with each model. Changes apply after restart.", "pm-speed");
      speed.addEventListener("change", () => { if (owns(speed) && !speed.disabled) host.memberTuningOptions.onEdit({ speed: speed.value }); });
      label.append(caption, speed); host.append(label);
      const support = document.createElement("p"); support.className = "settings-help"; support.setAttribute("role", "status");
      support.dataset.ultrafastSupport = ""; host.append(support);
    }
    const modelUnavailable = document.createElement("p");
    modelUnavailable.className = "settings-help";
    modelUnavailable.setAttribute("role", "status");
    modelUnavailable.dataset.modelUnavailable = "";
    launchHost.append(modelUnavailable);
    const catalogStatus = document.createElement("p");
    catalogStatus.className = "settings-help"; catalogStatus.setAttribute("role", "status");
    catalogStatus.dataset.modelCatalogStatus = ""; launchHost.append(catalogStatus);
    const retryCatalog = document.createElement("button"); retryCatalog.type = "button"; retryCatalog.className = "wizard-button";
    retryCatalog.textContent = "Retry model catalog"; retryCatalog.dataset.action = "retry-model-catalog";
    retryCatalog.addEventListener("click", () => { if (owns(retryCatalog) && !retryCatalog.disabled) host.memberTuningOptions.onReloadCatalog?.(); });
    launchHost.append(retryCatalog);
    const revision = document.createElement("p"); revision.className = "settings-help"; revision.dataset.memberTuningRevision = ""; host.append(revision);
    const status = document.createElement("p"); status.className = "settings-status"; status.dataset.memberTuningStatus = ""; status.setAttribute("role", "status"); host.append(status);
    const retry = document.createElement("button"); retry.type = "button"; retry.className = "wizard-button"; retry.textContent = "Retry profile"; retry.dataset.action = "retry-tuning";
    retry.addEventListener("click", () => { if (owns(retry) && !retry.disabled) host.memberTuningOptions.onRetry(); }); host.append(retry);
    const reload = document.createElement("button"); reload.type = "button"; reload.className = "wizard-button"; reload.textContent = "Reload profile"; reload.dataset.action = "reload-tuning";
    reload.addEventListener("click", () => { if (owns(reload) && !reload.disabled) host.memberTuningOptions.onReload?.(); }); host.append(reload);
  }
  host.memberTuningOptions = { onEdit, onRetry, onReload, onReloadCatalog };
  host.memberTuningAgentId = target?.draft.agent_id;
  const catalog = Array.isArray(choices) ? choices : choices?.agents || [];
  const agentChoices = target?.canonical.role === "pm" && target.canonical.agent_options
    ? target.canonical.agent_options.map(option => catalog.find(agent => agent.id === option.id) || option) : catalog;
  const entry = agentChoices.find(agent => agent.id === target?.draft.agent_id);
  const selectedModel = entry?.models?.find(model => model.value === target?.draft.model);
  for (const input of host.querySelectorAll("input[data-member-tuning-field]")) {
    const key = input.dataset.memberTuningField, value = target?.draft[key] ?? "";
    if (!input.memberComposing && input.value !== value) input.value = value;
    input.disabled = !target || !editable;
    input.setAttribute("aria-invalid", String(!!target?.error && (!target.field || target.field === key)));
    const suggestions = key === "agent_id" ? agentChoices.map(agent => agent.id)
      : key === "model" ? [...(entry?.models || []).map(model => model.value), ...(entry?.model_suggestions || [])]
        : (selectedModel?.reasoning_options || entry?.reasoning_options || []).map(option => typeof option === "string" ? option : option.value);
    const list = input.parentElement.querySelector("datalist"); list.replaceChildren();
    for (const value of suggestions) {
      const option = document.createElement("option"); option.value = value;
      if (key === "model") option.label = entry?.models?.find(model => model.value === value)?.label || value;
      list.append(option);
    }
  }
  const tool = host.querySelector('select[data-member-tuning-field="agent_id"]');
  if (tool) {
    const current = target?.draft.agent_id || "";
    tool.replaceChildren();
    for (const agent of agentChoices) { const option = document.createElement("option"); option.value = agent.id; option.textContent = agent.name || agent.id; tool.append(option); }
    if (!agentChoices.some(agent => agent.id === current)) {
      const option = document.createElement("option"); option.value = current; option.textContent = `${current || "Tool"} · Catalog unavailable`; option.selected = true; option.disabled = true; tool.append(option);
    }
    const selectedTool = [...tool.options].find(option => option.value === current);
    if (selectedTool) selectedTool.selected = true;
    tool.disabled = !target || !editable || !agentChoices.length;
    tool.setAttribute("aria-invalid", String(!!target?.error && (!target.field || target.field === "agent_id")));
    const runtime = host.querySelector('[data-member-tuning-field="runtime_target"]');
    const runtimeChoice = [...runtime.options].find(option => option.value === (target?.draft.runtime_target ?? ""));
    if (runtimeChoice) runtimeChoice.selected = true;
    runtime.disabled = !target || !editable;
    runtime.setAttribute("aria-invalid", String(!!target?.error && (!target.field || target.field === "runtime_target")));
    const support = host.querySelector('[data-permissions-support]');
    support.textContent = entry?.supports_skip_permissions === true ? ""
      : entry ? "This tool does not support skipping permission prompts, so a new session cannot start undelivered work on an Issue with it."
        : "Whether this tool can skip permission prompts is unknown until the tool catalog loads.";
    support.hidden = !support.textContent;
  }
  const speed = host.querySelector('[data-member-tuning-field="speed"]');
  if (speed) {
    const agentId = target?.draft.agent_id;
    speed.parentElement.hidden = !["codex", "claude"].includes(agentId);
    speed.disabled = !target || !editable;
    const selected = agentId === "codex" ? target?.draft.codex_speed || ""
      : typeof target?.draft.fast_mode === "boolean" ? target.draft.fast_mode ? "fast" : "off" : "";
    // Without a saved model this editor cannot tell which one Codex will use.
    const unavailable = agentId !== "codex" ? "" : target?.draft.model
      ? ultrafastUnavailableReason(entry?.models?.find(model => model.value === target.draft.model)?.ultrafast_unavailable_reason)
      : "Choose a model to see whether Codex offers Ultrafast for it.";
    speed.replaceChildren();
    // A saved Ultrafast stays visible when unavailable, but cannot be chosen.
    for (const value of ["", "off", "fast", ...(agentId === "codex" && (!unavailable || selected === "ultrafast") ? ["ultrafast"] : [])]) {
      const option = document.createElement("option"); option.value = value;
      option.textContent = value === "" ? "Agent Settings default" : value === "ultrafast" ? unavailable ? "Ultrafast (unavailable)" : "Ultrafast" : value === "fast" ? "Fast" : "Off";
      option.disabled = value === "ultrafast" && Boolean(unavailable);
      option.selected = value === selected; speed.append(option);
    }
    const support = host.querySelector("[data-ultrafast-support]");
    support.textContent = unavailable; support.hidden = !unavailable;
    speed.setAttribute("aria-invalid", String(!!target?.error && (!target.field || ["codex_speed", "fast_mode"].includes(target.field))));
  }
  const model = target?.draft.model;
  const unlisted = Boolean(entry && (entry.id === "codex" || entry.models?.length) && model && !selectedModel);
  const modelUnavailable = host.querySelector("[data-model-unavailable]");
  modelUnavailable.textContent = unlisted
    ? `Model ${model} is not listed in the current ${entry.name} catalog. Your value is kept and not replaced; an unlisted model may still be supported.`
    : "";
  modelUnavailable.hidden = !unlisted;
  const catalogStatus = host.querySelector("[data-model-catalog-status]");
  catalogStatus.textContent = entry?.model_catalog_warning || "";
  catalogStatus.hidden = !catalogStatus.textContent;
  const retryCatalog = host.querySelector('[data-action="retry-model-catalog"]');
  retryCatalog.hidden = !catalogStatus.textContent || !onReloadCatalog;
  retryCatalog.disabled = !onReloadCatalog;
  // Issue #8515: a short revision; the full hash stays on hover.
  const revision = host.querySelector("[data-member-tuning-revision]"), shortRevision = target ? shortIdentifier(target.canonical.revision) : null;
  revision.textContent = shortRevision ? `Revision: ${shortRevision.text}` : "Settings unavailable. Reload registered members.";
  revision.title = shortRevision?.title || "";
  host.querySelector("[data-member-tuning-status]").textContent = !editable ? "Settings unavailable. Reload the current profile; your draft is retained." : target?.error || ({ saving: "Saving…", queued: "Saving…", saved: "Saved" }[target?.status] || "");
  const retry = host.querySelector('[data-action="retry-tuning"]'); retry.hidden = !target?.blocked; retry.disabled = !editable || !!target?.composing || !!target?.pending;
  host.querySelector('[data-action="reload-tuning"]').disabled = !onReload;
}

export function renderAgentsSettingsPanel(panel, options) {
  const { project, profiles, send, availableMembers = null, choices = null, tuningController = null, onReloadProfile = null } = options;
  const document = panel.ownerDocument;
  for (const unsubscribe of panel.candidateTuningUnsubscribers || []) unsubscribe();
  panel.candidateTuningUnsubscribers = [];
  panel.replaceChildren();
  panel.dataset.dirty = "false";
  panel.oninput = event => {
    if (!event.target.closest("[data-member-tuning-host]")) panel.dataset.dirty = "true";
  };
  const heading = document.createElement("h3");
  heading.className = "settings-section-heading";
  heading.textContent = `Project settings · ${project?.name || project?.project_root || "No project"}`;
  panel.appendChild(heading);
  const help = document.createElement("p");
  help.className = "settings-help";
  help.textContent = `${project?.project_root || "Open a project"} · Each candidate selects a registered member with a fixed tool. The first member in the list fixes the launch tool. Only selected members using that tool are tried in order. If none is available, new launches wait; tools never switch automatically. Changes apply to future launches.`;
  panel.appendChild(help);
  if (!profiles) {
    help.textContent += " Loading launch profiles…";
    return;
  }
  const feedback = document.createElement("p");
  feedback.className = "settings-status";
  feedback.dataset.candidateStatus = "";
  const showFeedback = (message, error = false) => {
    feedback.textContent = message;
    feedback.dataset.kind = error ? "error" : "info";
    feedback.setAttribute("role", error ? "alert" : "status");
    if (error) panel.dataset.dirty = "true";
  };
  // Match resolve_agent_id aliases and the backend's provider comparison.
  const providerAliases = new Map([
    ["claudecode", "claude"], ["claude-code", "claude"], ["claude code", "claude"],
    ["grok build", "grok"], ["grok-build", "grok"],
    ["antigravity", "agy"], ["antigravity cli", "agy"], ["antigravity-cli", "agy"],
    ["open-code", "opencode"], ["open-claw", "openclaw"],
    ["hermes agent", "hermes"], ["hermes-agent", "hermes"],
    ["copilot", "gh"], ["github copilot", "gh"], ["github-copilot", "gh"],
    ["musecode", "muse"], ["muse code", "muse"], ["muse-code", "muse"],
    ["qwencode", "qwen"], ["qwen code", "qwen"], ["qwen-code", "qwen"],
    ["z-code", "zcode"], ["z code", "zcode"],
  ]);
  const provider = agentId => {
    const id = String(agentId ?? "").trim().replace(/[A-Z]/g, character => character.toLowerCase());
    return providerAliases.get(id) || id;
  };
  const implementationEligible = member => !member.is_pm && !member.pm_project_key && member.assignment?.role !== "pm";
  const rows = [];
  const setChoices = (input, options, value) => {
    input.replaceChildren();
    const entries = options.map(option => typeof option === "string" ? { value: option, label: option || "Auto" } : option);
    const saved = String(value ?? "");
    if (!entries.some(option => option.value === saved)) entries.push({ value: saved, label: saved || "Auto" });
    for (const entry of entries) {
      const option = document.createElement("option");
      option.value = entry.value;
      option.textContent = entry.label;
      option.selected = entry.value === saved;
      input.appendChild(option);
    }
  };
  const field = (parent, name, key, value, type = "text", choices = null) => {
    const label = document.createElement("label");
    label.className = "settings-field";
    const span = document.createElement("span");
    span.textContent = name;
    label.appendChild(span);
    const input = document.createElement(choices ? "select" : "input");
    if (choices) setChoices(input, choices, value);
    else input.type = type;
    input.className = choices ? "settings-select" : type === "checkbox" ? "settings-checkbox" : "settings-input";
    input.dataset.profileField = key;
    input.setAttribute("aria-label", `${name} ${parent.dataset.profileLabel || parent.dataset.agentId || "candidate"}`);
    if (type === "checkbox") input.checked = value === true;
    else if (!choices) input.value = String(value ?? "");
    label.appendChild(input);
    parent.appendChild(label);
    if (key !== "new") input.addEventListener("change", () => {
      if (!input.disabled) {
        input.dataset.profileEdited = "true";
        parent.updateCandidateChoices?.(key);
        submit(draft(), input);
      }
    });
    return input;
  };
  const draft = (repair = false) => rows.map(({ row, profile, staleTool }) => {
    const { model: _model, reasoning: _reasoning, ...next } = profile;
    for (const input of row.querySelectorAll("[data-profile-field]")) {
      const key = input.dataset.profileField;
      if (key === "model" || key === "reasoning") continue;
      if (input.dataset.inheritedDefault !== undefined && !input.dataset.profileEdited) continue;
      next[key] = input.type === "checkbox" ? input.checked
        : key === "prefer_for" ? input.value.split(",").map(v => v.trim()).filter(Boolean)
          : input.value.trim() || null;
    }
    // Issue #7729 AC-4: "Inherit" is a choice of its own, not a third place.
    // The place the candidate last named stays saved under it.
    next.runtime_inherit = next.runtime_target === "Inherit";
    if (next.runtime_inherit) next.runtime_target = profile.runtime_target || "Host";
    const member = availableMembers?.find(member => (member.member_id || member.agent_member_id) === next.agent_member_id);
    if (member) next.agent_id = member.agent_id;
    // Issue #4777 AC-046: Codex launches from codex_speed, the other tools from
    // fast_mode. Another member starts from its own saved speed, so none is sent.
    const fast = row.querySelector('[data-profile-field="fast_mode"]'), fastChosen = Boolean(fast.dataset.profileEdited);
    if (next.agent_member_id !== profile.agent_member_id && !fastChosen) {
      delete next.codex_speed; delete next.fast_mode;
    } else if (provider(next.agent_id) === "codex") {
      if (fastChosen) next.codex_speed = fast.checked ? "fast" : "off";
      next.fast_mode = false;
    } else if (next.codex_speed) next.codex_speed = "off";
    if (repair && staleTool) {
      // Sparse writes otherwise inherit these settings from the old tool by member ID.
      Object.assign(next, { model: null, reasoning: null, version: null, session_mode: "Normal", fast_mode: false, codex_speed: "off" });
      if (!choices?.agents.find(tool => provider(tool.id) === provider(next.agent_id))?.supports_skip_permissions) next.skip_permissions = false;
    }
    return next;
  });
  const submit = (next, input = null) => {
    panel.candidateSaveTarget = input;
    panel.candidateSubmittedValues = new Map([...panel.querySelectorAll("[data-profile-field]")]
      .map(control => [control, control.type === "checkbox" ? control.checked : control.value]));
    // Structural responses change row identities. Freeze those controls until
    // the correlated result so input cannot attach to a different candidate.
    panel.candidateStructuralSave = input === null;
    panel.candidateDisabledControls = new Map();
    if (panel.candidateStructuralSave) {
      for (const control of panel.querySelectorAll("input, select, button")) {
        if (control.closest("[data-member-tuning-host]")) continue;
        panel.candidateDisabledControls.set(control, control.disabled);
        control.disabled = true;
      }
    }
    showFeedback("Saving candidates…");
    send({ kind: "issue_monitor_profiles_set", profiles: next });
  };
  const button = (parent, title, action, callback) => {
    const node = document.createElement("button");
    node.type = "button";
    node.className = "wizard-button";
    node.textContent = title;
    node.dataset.action = action;
    node.setAttribute("aria-label", title);
    node.addEventListener("click", callback);
    parent.appendChild(node);
    return node;
  };
  const poolHeading = document.createElement("h3");
  poolHeading.className = "settings-section-heading";
  poolHeading.textContent = "Candidates";
  panel.appendChild(poolHeading);
  for (const [index, profile] of profiles.entries()) {
    const row = document.createElement("fieldset");
    row.className = "settings-section";
    row.dataset.agentId = profile.agent_id;
    row.dataset.agentMemberId = profile.agent_member_id || "";
    const savedMember = availableMembers?.find(member => (member.member_id || member.agent_member_id) === profile.agent_member_id);
    row.dataset.profileLabel = savedMember?.name || profile.agent_id;
    const legend = document.createElement("legend");
    legend.textContent = `${index + 1}. ${savedMember?.name || profile.agent_member_id || "Unavailable member"}`;
    row.appendChild(legend);
    panel.appendChild(row);
    const staleTool = savedMember?.agent_id && implementationEligible(savedMember)
      && provider(savedMember.agent_id) !== provider(profile.agent_id);
    rows.push({ row, profile, staleTool });
    const memberChoices = (availableMembers || []).filter(implementationEligible).map(member => ({ value: member.member_id || member.agent_member_id,
      label: `${member.name} (${choices?.agents.find(tool => provider(tool.id) === provider(member.agent_id))?.name || member.agent_id})` }));
    if ((!savedMember || !implementationEligible(savedMember)) && profile.agent_member_id) memberChoices.push({ value: profile.agent_member_id, label: `${profile.agent_member_id} · Unavailable member` });
    const agent = field(row, "Agent", "agent_member_id", profile.agent_member_id || "", "text", memberChoices);
    agent.disabled = availableMembers === null;
    const toolField = document.createElement("label"); toolField.className = "settings-field";
    const toolCaption = document.createElement("span"), toolValue = document.createElement("output");
    toolCaption.textContent = "Tool"; toolValue.dataset.profileTool = "";
    toolField.append(toolCaption, toolValue); row.append(toolField);
    const memberStatus = document.createElement("p"); memberStatus.className = "settings-help"; memberStatus.setAttribute("role", "status"); row.append(memberStatus);
    const selectedMember = () => availableMembers?.find(member => (member.member_id || member.agent_member_id) === agent.value);
    let previousTool = provider(profile.agent_id);
    const capabilities = () => choices?.agents.find(entry => provider(entry.id) === provider(selectedMember()?.agent_id || profile.agent_id));
    const initial = capabilities();
    field(row, "Prefer for", "prefer_for", (profile.prefer_for || []).join(", "));
    const mode = field(row, "Session mode", "session_mode", profile.session_mode || "Normal", "text", []);
    // Issue #7729 AC-4 (SPEC #7007 item 197): where the candidate runs. Docker
    // is offered only in a project that has a Docker setup; a saved Docker
    // choice stays visible, and the launch falls back to the host.
    const dockerAvailable = (choices?.docker_services || []).length > 0;
    const runtime = field(row, "Runs on", "runtime_target", profile.runtime_inherit ? "Inherit" : profile.runtime_target || "Host", "text", [
      { value: "Inherit", label: "Inherit (this project's last launch)" }, "Host", ...(dockerAvailable ? ["Docker"] : []),
    ]);
    const docker = field(row, "Docker service", "docker_service", profile.docker_service ?? "", "text", [
      { value: "", label: choices?.default_docker_service ? `Auto (${choices.default_docker_service})` : "Auto" },
      ...(choices?.docker_services || []),
    ]);
    const lifecycle = field(row, "Docker lifecycle", "docker_lifecycle_intent", profile.docker_lifecycle_intent || "Connect", "text", [
      { value: "Connect", label: "Connect only" }, { value: "Start", label: "Start then launch" },
      { value: "Restart", label: "Restart then launch" }, { value: "Recreate", label: "Recreate then launch" },
      { value: "CreateAndStart", label: "Create and start then launch" },
    ]);
    const runtimeNote = document.createElement("p"); runtimeNote.className = "settings-help"; runtimeNote.dataset.profileRuntimeNote = "";
    runtimeNote.setAttribute("role", "status"); row.append(runtimeNote);
    const shell = field(row, "Windows shell", "windows_shell", profile.windows_shell || "", "text", ["", "command_prompt", "windows_power_shell", "power_shell_7"]);
    const skip = field(row, "Skip permissions", "skip_permissions", profile.skip_permissions, "checkbox");
    const fast = field(row, "Fast mode", "fast_mode", provider(profile.agent_id) === "codex"
      ? ["fast", "ultrafast"].includes(profile.codex_speed) : profile.fast_mode, "checkbox");
    const tuning = document.createElement("section"); row.append(tuning);
    const syncTuning = () => {
      const memberId = agent.value, role = "implementation";
      renderMemberTuningControls(tuning, { onReload: onReloadProfile, target: tuningController?.model.read().targets[`${role}:${memberId}`], choices,
        onEdit: (patch, options) => tuningController?.editTuning(role, memberId, patch, options),
        onRetry: () => tuningController?.retryTuning(role, memberId) });
    };
    panel.candidateTuningUnsubscribers ||= [];
    if (tuningController) panel.candidateTuningUnsubscribers.push(tuningController.model.subscribeFrame(state => state, syncTuning));
    row.updateCandidateChoices = changed => {
      const entry = capabilities();
      const member = selectedMember();
      const tool = member?.agent_id || profile.agent_id;
      const agentChanged = changed === "agent_member_id" && previousTool !== provider(tool);
      previousTool = provider(tool);
      row.dataset.agentMemberId = agent.value;
      row.dataset.agentId = tool;
      const memberLabel = member?.name || agent.value || "Unavailable member";
      row.dataset.profileLabel = memberLabel;
      legend.textContent = `${index + 1}. ${memberLabel}`;
      for (const input of row.querySelectorAll("[data-profile-field]")) {
        const caption = input.closest("label")?.querySelector("span")?.textContent;
        if (caption) input.setAttribute("aria-label", `${caption} ${memberLabel}`);
      }
      for (const button of row.querySelectorAll("button[data-action]")) {
        const action = button.dataset.action;
        button.setAttribute("aria-label", action === "remove" ? `Remove ${memberLabel}` : `Move ${action} ${memberLabel}`);
        button.textContent = action === "remove" ? `Remove ${memberLabel}` : `Move ${action} ${memberLabel}`;
      }
      toolValue.setAttribute("aria-label", `Tool ${memberLabel}`);
      toolValue.textContent = entry?.name || tool;
      memberStatus.textContent = availableMembers === null ? "Loading registered members…" : !member
        ? "Selected member is unavailable. Choose a registered member; no substitute will be launched."
        : !implementationEligible(member) ? "This member holds a Project Manager role and is unavailable for implementation launches." : "";
      memberStatus.hidden = !memberStatus.textContent;
      if (changed === "agent_member_id") { fast.checked = false; delete fast.dataset.profileEdited; }
      if (!changed || agentChanged) {
        setChoices(mode, entry?.session_modes || ["Normal"], agentChanged ? "Normal" : mode.value);
        mode.disabled = !entry || entry.session_modes.length <= 1;
        if (agentChanged && !entry?.supports_skip_permissions) skip.checked = false;
      }
      syncTuning();
      skip.disabled = !entry?.supports_skip_permissions;
      fast.disabled = !entry?.supports_fast_mode;
      const onDocker = runtime.value === "Docker";
      docker.disabled = lifecycle.disabled = !onDocker;
      docker.closest("label").hidden = lifecycle.closest("label").hidden = !onDocker;
      runtimeNote.textContent = runtime.value === "Inherit"
        ? "Runs where this project's last launch ran. With no earlier launch, it runs on the host."
        : onDocker && !dockerAvailable ? "This project has no Docker setup, so launches run on the host." : "";
      runtimeNote.hidden = !runtimeNote.textContent;
      shell.disabled = onDocker || !choices?.windows_shell_supported;
    };
    row.updateCandidateChoices();
    for (const [direction, offset] of [["up", -1], ["down", 1]]) {
      const move = button(row, `Move ${direction} ${row.dataset.profileLabel}`, direction, () => {
        const next = draft();
        [next[index], next[index + offset]] = [next[index + offset], next[index]];
        submit(next);
      });
      move.disabled = index + offset < 0 || index + offset >= profiles.length;
    }
    const remove = button(row, `Remove ${row.dataset.profileLabel}`, "remove", () => submit(draft().filter((_, i) => i !== index)));
    remove.disabled = profiles.length <= 1;
  }
  if (rows.some(({ staleTool }) => staleTool)) {
    const repair = button(panel, "Use registered profiles", "repair-candidates", () => submit(draft(true)));
    poolHeading.after(repair);
  }
  const add = document.createElement("section");
  add.className = "settings-section";
  panel.appendChild(add);
  const remaining = (availableMembers || []).filter(member => implementationEligible(member) && !profiles.some(profile => profile.agent_member_id === (member.member_id || member.agent_member_id)));
  const candidate = field(add, "Add candidate", "new", "", "text", [{ value: "", label: "Select a registered member…" },
    ...remaining.map(member => ({ value: member.member_id || member.agent_member_id, label: `${member.name} (${member.agent_id})` }))]);
  const addButton = button(add, "Add candidate", "add-candidate", () => {
    const memberId = candidate.value.trim(), next = draft();
    const member = availableMembers?.find(member => (member.member_id || member.agent_member_id) === memberId);
    if (!memberId) showFeedback("Select a registered member to add.", true);
    else if (next.some(profile => profile.agent_member_id === memberId)) showFeedback(`Member ${memberId} is already in the candidate pool.`, true);
    else if (!member) showFeedback(`Unknown member: ${memberId}. Select a registered member.`, true);
    else submit([...next, { agent_member_id: memberId, agent_id: member.agent_id }]);
  });
  candidate.disabled = addButton.disabled = availableMembers === null || remaining.length === 0;
  showFeedback(availableMembers === null ? "Loading registered members…"
    : remaining.length === 0 ? "All registered members are already in the candidate pool." : "Select a registered member to add.");
  add.appendChild(feedback);
}

export function switchSettingsTab(body, target, focus = false) {
  const showCandidates = target === "agents";
  if (showCandidates) target = "issues";
  body.dataset.settingsSection = target;
  body.toolNavigation?.show(target === "supported-agents" ? "tools" : target === "hooks" ? "hooks" : null);
  const tabs = body.querySelectorAll(".settings-tab");
  tabs.forEach((tab) => {
    const isSelected = tab.dataset.settingsTab === target;
    tab.setAttribute("aria-selected", String(isSelected));
    tab.classList.toggle("active", isSelected);
  });
  const panels = body.querySelectorAll(".settings-panel");
  panels.forEach((panel) => {
    panel.classList.toggle("hidden", panel.dataset.settingsPanel !== target);
    if (focus && panel.dataset.settingsPanel === target) {
      panel.tabIndex = -1;
      const destination = showCandidates ? panel.querySelector("[data-settings-candidates]") || panel : panel;
      destination.tabIndex = -1;
      const scroller = body.dataset.surfaceOwner === "pm" ? body.querySelector(".settings-body") : null;
      if (scroller) scroller.scrollTop = Math.max(0, destination.offsetTop - scroller.offsetTop);
      else destination.scrollIntoView?.({ block: "start" });
      destination.focus({ preventScroll: true });
    }
  });
  body.dispatchEvent(new body.ownerDocument.defaultView.CustomEvent("settings:section-changed", { bubbles: true,
    detail: { windowId: body.dataset.settingsWindowId, section: target } }));
}

export function installSettingsOpenHandler(options) {
  const {
    document,
    send,
    settingsWindowBodies,
    focusOrSpawnPreset,
    setPendingTarget,
    activeProjectTab,
  } = options;
  document.addEventListener("settings:open", (event) => {
    const target = event?.detail?.section || event?.detail?.target || "system";
    const projectRoot = event?.detail?.project_root || activeProjectTab?.()?.project_root || "";
    const surfaceOwner = event?.detail?.surface_owner === "pm" ? "pm" : null;
    if (target === "project-manager") {
      (options.onOpenAgents || (() => focusOrSpawnPreset("agents")))();
      return;
    }
    if (target === "index") {
      focusOrSpawnPreset("index");
      return;
    }
    const existingBody = Array.from(settingsWindowBodies).find(
      (settingsBody) => settingsBody.isConnected && (settingsBody.dataset.settingsProjectRoot || "") === projectRoot
        && (settingsBody.dataset.surfaceOwner || null) === surfaceOwner,
    );
    if (existingBody) {
      focusOrSpawnPreset("settings", { surfaceOwner });
      switchSettingsTab(existingBody, target, true);
      if (target === "system") send({ kind: "get_update_settings" });
      return;
    }
    setPendingTarget(target, surfaceOwner);
    focusOrSpawnPreset("settings", { surfaceOwner });
  });
}

export function createSettingsSurface({
  mountToolNavigation,
  send,
  createNode,
  focusWindowLocally,
  activeProjectTab,
  focusOrSpawnPreset,
  renderUsagePanel,
  getIndexStatus,
  onOpenAgents,
  rosterModel,
  tuningController,
  onReloadProfile,
  renderProjectEnvironments = null,
  renderPmEnvironments = null,
  projectEnvironmentSetsModel = createUiStateStore({}),
  // Issue #7728: the PM half of the project stop/start state.
  projectAutonomyPmModel = createUiStateStore({ paused: null }),
  createProjectAutonomyControl = null,
  phoneConnection = null,
  scheduleFrame,
}) {
      // Issue #2698 PR 4 — same guard applied to the System Settings
      // Output Language `<select>`. Backend echoes `system_settings`
      // and `system_settings_updated` events; if either arrives while
      // the user has the dropdown open, `renderSystemPanel()` does a
      // `while (panel.firstChild) panel.removeChild(panel.firstChild)`
      // pass that destroys the live `<select>` and breaks the user's
      // commit. Delegated listeners scope to `select.settings-select`
      // so the guard covers every Settings window without per-window
      // wiring.
      function applyBoardAuthStatus(event) {
        systemSettingsModel.update(state => ({
          ...state,
          boardAuth: { slack: event.slack === true, teams: event.teams === true },
          boardAuthMessage: event.message || "",
          boardConfig: {
            slackClientId: event.slack_client_id || "",
            slackDefaultChannel: event.slack_default_channel || "",
            slackHasSecret: event.slack_has_secret === true,
            teamsClientId: event.teams_client_id || "",
            teamsTenantId: event.teams_tenant_id || "",
            teamsDefaultChannel: event.teams_default_channel || "",
            oauthRedirectPort: event.oauth_redirect_port || 8765,
          },
        }));
      }

      function applyAutostartStatus(event, statusMessage = systemSettingsModel.read().autostartPending
        ? "Saved login launch setting." : "") {
        systemSettingsModel.update(state => ({
          ...state,
          autostartEnabled: event.enabled === true,
          autostartPreviousEnabled: event.enabled === true,
          autostartMechanism: event.mechanism || "",
          autostartInstallPath: event.install_path || "",
          autostartLoaded: true,
          autostartPending: false,
          autostartChecking: false,
          autostartStatusMessage: statusMessage,
          autostartStatusKind: statusMessage ? "success" : "",
        }));
      }

      function applyAutostartError(event) {
        systemSettingsModel.update(state => ({
          ...state,
          autostartEnabled: state.autostartPending
            ? state.autostartPreviousEnabled === true : state.autostartEnabled,
          autostartPending: false,
          autostartChecking: false,
          autostartStatusMessage: event.message || (state.autostartLoaded
            ? "Failed to update login launch setting."
            : "Failed to check login launch status."),
          autostartStatusKind: "error",
        }));
      }

      // SPEC #1921 Phase 86 (#3813): the backend echoes the complete agent
      // resource policy on every system_settings / system_settings_updated
      // event; it is authoritative over any optimistic local edit.
      function normalizeAgentResource(snapshot, previous) {
        if (!snapshot || typeof snapshot !== "object") return previous;
        return {
          enabled: snapshot.enabled !== false,
          preset: typeof snapshot.preset === "string" && snapshot.preset ? snapshot.preset : "automatic",
          priority: typeof snapshot.priority === "string" && snapshot.priority ? snapshot.priority : "below-normal",
          cpuLimitPercent: Number.isInteger(snapshot.cpu_limit_percent) ? snapshot.cpu_limit_percent : null,
          buildJobs: Number.isInteger(snapshot.build_jobs) ? snapshot.build_jobs : null,
        };
      }

      function applySystemSettingsEvent(event) {
        systemSettingsModel.update(state => {
          if (event.kind === "system_settings_error") {
            return { ...state, statusMessage: event.message || "Failed to update system settings.", statusKind: "error" };
          }
          const updated = event.kind === "system_settings_updated";
          const clearStatus = !state.statusMessage || state.statusKind === "info";
          return {
            ...state,
            language: event.language || (updated ? state.language : "auto"),
            worksPreviewLines: Number.isInteger(event.works_preview_lines) && event.works_preview_lines >= 3 && event.works_preview_lines <= 10
              ? event.works_preview_lines : updated ? state.worksPreviewLines : 3,
            codexTrustManagedHooks: event.codex_trust_managed_hooks !== false,
            boardProvider: event.board_provider || state.boardProvider || "local",
            agentResource: normalizeAgentResource(event.agent_resource, state.agentResource),
            loaded: state.loaded || !updated,
            statusMessage: updated ? "Saved system settings." : clearStatus ? "" : state.statusMessage,
            statusKind: updated ? "success" : clearStatus ? "" : state.statusKind,
          };
        });
      }

      // Empty input = automatic (null). A non-integer or value below 1 is
      // invalid (undefined) and is rejected before anything is sent.
      function parseOptionalPositiveInteger(raw) {
        const text = String(raw ?? "").trim();
        if (text === "") {
          return null;
        }
        const value = Number(text);
        if (!Number.isInteger(value) || value < 1) {
          return undefined;
        }
        return value;
      }

      function agentResourceWirePayload() {
        const resource = systemSettingsModel.read().agentResource;
        return {
          enabled: resource.enabled !== false,
          preset: resource.preset || "automatic",
          priority: resource.priority || "below-normal",
          cpu_limit_percent: Number.isInteger(resource.cpuLimitPercent)
            ? resource.cpuLimitPercent
            : null,
          build_jobs: Number.isInteger(resource.buildJobs)
            ? resource.buildJobs
            : null,
        };
      }

      const systemSettingsInteractionGuard = createInteractionGuard({
        onFlush: () => renderSystemPanelInAllSettingsWindows(),
      });


      // All DOM nodes are built via createElement + textContent to avoid
      // innerHTML with mixed trust. Secrets in env tables are redacted by
      // the backend before reaching this layer (see redact_secrets_in_agent).
      let renderedCustomAgentsState = null;
      const customAgentsModel = createUiStateStore({
        catalog: { agents: [], loading: false, loaded: false },
        statusMessage: "",
        statusKind: "",
      }, { scheduleFrame });
      // SPEC-1921 2026-05-18 amendment / FR-099: Settings > Agent Backends
      // per-built-in backend profile state. `backends` is keyed by
      // BuiltinAgentId string ("claudeCode" / "codex"). Status messages keep
      // using the shared Custom Agents status channel.
      const agentBackendsModel = createUiStateStore({
        backends: { claudeCode: [], codex: [] },
        loadingAgent: null,
      }, { scheduleFrame });
      // SPEC-1933 US-4: System tab state. `language` is the raw stored value
      // (auto/en/ja); the backend `system_settings` reply seeds it.
      const systemSettingsModel = createUiStateStore({
        language: "auto",
        worksPreviewLines: 3,
        codexTrustManagedHooks: true,
        // SPEC #1921 Phase 86 (#3813): agent process-tree resource policy.
        // Numeric null = automatic (derived from max active agents / cores).
        agentResource: {
          enabled: true,
          preset: "automatic",
          priority: "below-normal",
          cpuLimitPercent: null,
          buildJobs: null,
        },
        // SPEC-2959/2963: selected Board backend (local/slack/teams).
        boardProvider: "local",
        loaded: false,
        statusMessage: "",
        statusKind: "",
        // SPEC-2963: remote provider sign-in state + last sign-in message.
        boardAuth: { slack: false, teams: false },
        boardAuthMessage: "",
        // SPEC-2963: editable (non-secret) provider config for the settings UI.
        // Secrets are never echoed back; `*HasSecret` flags reflect store state.
        boardConfig: {
          slackClientId: "",
          slackDefaultChannel: "",
          slackHasSecret: false,
          teamsClientId: "",
          teamsTenantId: "",
          teamsDefaultChannel: "",
          oauthRedirectPort: 8765,
        },
        autostartEnabled: false,
        autostartPreviousEnabled: false,
        autostartMechanism: "",
        autostartInstallPath: "",
        autostartLoaded: false,
        autostartPending: false,
        autostartChecking: false,
        autostartStatusMessage: "",
        autostartStatusKind: "",
      }, { scheduleFrame });
      // Renderer cache only: the model remains the sole source of settings values.
      const renderedSystemPanels = new WeakMap();
      const settingsWindowBodies = new Set();
      function renderProjectEnvironmentSet(body, snapshots = projectEnvironmentSetsModel.read()) {
        const event = snapshots[body.dataset.settingsProjectRoot];
        const select = body.querySelector("[data-project-environment-set]");
        if (!event || !select) return;
        const names = event.names || [];
        const options = [createNode("option", "", "None"), ...names.map(name => createNode("option", "", name))];
        options[0].value = "";
        select.replaceChildren(...options);
        select.value = event.assigned || "";
        select.disabled = Boolean(event.error && !names.length);
        body.querySelector("[data-project-environment-set-status]").textContent =
          event.error || "Applies to new agent sessions in this project.";
      }
      projectEnvironmentSetsModel.subscribe(state => state, state => {
        for (const body of settingsWindowBodies) {
          renderProjectEnvironmentSet(body, state);
        }
      });
      const hookDoctorModel = createUiStateStore({}, { scheduleFrame });
      let nextHookDoctorRequest = 0;
      function requestHookDoctor(projectRoot, repair = false, recovering = false, userHookChange = null) {
        if (!projectRoot || projectRoot !== activeProjectTab()?.project_root) return;
        const current = hookDoctorModel.read()[projectRoot];
        if (repair && hookRepairUnavailableReason(current)) return;
        if (!recovering && current?.pending) return;
        const requestId = ++nextHookDoctorRequest;
        hookDoctorModel.update(state => ({ ...state, [projectRoot]: {
          report: null, error: null, requestId, pending: true, repairRequested: repair,
          lastRepairOutcome: repair ? "unknown" : current?.lastRepairOutcome ?? null,
        } }));
        const result = send(userHookChange
          ? { kind: "update_user_hooks", request_id: requestId, change: userHookChange }
          : { kind: "get_hook_doctor", request_id: requestId, repair });
        if ((repair || userHookChange) && result === "unavailable") hookDoctorModel.update(state => ({ ...state, [projectRoot]: {
          ...state[projectRoot], pending: false,
          error: repair
            ? "Repair could not be confirmed on this connection. Reconnect and refresh the audit; the repair will not be retried automatically."
            : "The hook change could not be confirmed on this connection. Reconnect and refresh the audit; the change will not be retried automatically.",
        } }));
      }
      function applyHookDoctorEvent(event) {
        const current = hookDoctorModel.read()[event.project_root];
        if (!current?.pending || current.requestId !== event.request_id) return;
        hookDoctorModel.update(state => ({ ...state, [event.project_root]: {
          ...current, pending: false, report: event.report || null,
          error: event.error || (event.report ? null : "Hook audit did not return a report."),
          lastRepairOutcome: current.repairRequested
            ? !event.error && event.report?.repair?.repaired === true ? "regenerated"
              : !event.error && event.report?.repair?.repaired === false ? "no_changes" : "unknown"
            : current.lastRepairOutcome,
        } }));
      }
      function renderHookCenterPanels(state = hookDoctorModel.read()) {
        purgeDetachedSettingsBodies();
        for (const body of settingsWindowBodies) {
          const panel = body.querySelector('[data-settings-panel="hooks"]');
          if (!panel) continue;
          const root = body.dataset.settingsProjectRoot || "";
          renderHookCenterPanel(panel, {
            projectRoot: root, state: state[root], available: Boolean(root && root === activeProjectTab()?.project_root),
            onRefresh: () => requestHookDoctor(root), onRepair: () => requestHookDoctor(root, true),
            onChangeUserHook: change => requestHookDoctor(root, false, false, change),
          });
        }
      }
      hookDoctorModel.subscribeFrame(state => state, renderHookCenterPanels);
      agentBackendsModel.subscribeFrame(state => state, state => {
        renderAgentBackendsPanelInAllSettingsWindows(state);
      });
      // Autostart must disable before send and recover immediately. Other
      // received snapshots only change presentation on the next shared frame.
      let previousSystemSettingsState = systemSettingsModel.read();
      systemSettingsModel.subscribe(state => state, state => {
        const autostartChanged = Object.keys(state).some(key => key.startsWith("autostart")
          && !Object.is(previousSystemSettingsState[key], state[key]));
        previousSystemSettingsState = state;
        if (autostartChanged) renderSystemPanelInAllSettingsWindows(state);
      });
      systemSettingsModel.subscribeFrame(state => state, state => {
        renderSystemPanelInAllSettingsWindows(state, true);
      });
      let nextProfilesRequest = 0;
      let nextLabelsRequest = 0;
      const issueSettingsModel = createUiStateStore({}, { scheduleFrame });
      issueSettingsModel.subscribeFrame(state => {
        const root = activeProjectTab()?.project_root;
        return root ? state[root]?.profilesSaveToken : null;
      }, token => {
        const root = activeProjectTab()?.project_root;
        if (!root || !token || issueSettingsModel.read()[root]?.profilesSaveToken !== token) return;
        send({ kind: "agent_roster", action: { kind: "read" }, expected_revision: null });
      });
      const globalUpdateModel = createUiStateStore({ auto_apply_updates: null, auto_apply_updates_effective: false, loaded: false, drains: {} }, { scheduleFrame });
      const renderedUpdateStatuses = new WeakMap();
      function renderUpdateStatus(body, state) {
        const panel = body.querySelector('[data-update-settings-status]');
        if (!panel || !state.loaded) return;
        const root = body.dataset.settingsProjectRoot || "";
        const previous = renderedUpdateStatuses.get(panel);
        if (previous && previous.auto_apply_updates === state.auto_apply_updates
          && previous.auto_apply_updates_effective === state.auto_apply_updates_effective
          && previous.last_apply_result === state.last_apply_result
          && previous.last_apply_error === state.last_apply_error
          && previous.drains[root] === state.drains[root]) return;
        renderUpdateSettingsStatus(panel, { ...state, update_drain: state.drains[root] || null }, send);
        renderedUpdateStatuses.set(panel, state);
      }
      // Preserve synchronous control reconciliation, including same-value save errors.
      globalUpdateModel.subscribe(state => state, state => {
        purgeDetachedSettingsBodies();
        for (const body of settingsWindowBodies) {
          const toggle = body.querySelector('[aria-label="Auto-apply updates"]');
          if (toggle) {
            toggle.checked = state.auto_apply_updates_effective;
            toggle.disabled = !state.loaded;
          }
        }
      });
      globalUpdateModel.subscribeFrame(state => state, state => {
        purgeDetachedSettingsBodies();
        for (const body of settingsWindowBodies) renderUpdateStatus(body, state);
      });
      function applyGlobalUpdateSettings(event) {
        if (!event.status) {
          globalUpdateModel.update(state => ({ ...state }));
          return;
        }
        globalUpdateModel.update(state => ({ ...state, ...event.status, loaded: true,
          drains: { ...state.drains, [event.project_root || ""]: event.status.update_drain },
        }));
      }
      function applyUpdateApplyFailure(failure) {
        if (!failure) return;
        globalUpdateModel.update(state => ({ ...state,
          last_apply_error: { ...failure, at: new Date().toISOString() } }));
      }
      function projectSettingsSnapshot(body) {
        const root = body.dataset.settingsProjectRoot || "";
        return issueSettingsModel.read()[root] || {};
      }
      // Issue #7728: one control per Settings window, re-rendered in place.
      function projectAutonomyControl(body, status, dispatch) {
        if (!createProjectAutonomyControl) return null;
        body.projectAutonomyControl ??= createProjectAutonomyControl({
          projectTitle: () => body.dataset.settingsProjectName || "",
          send: (running, force_stop) => body.projectAutonomyDispatch?.({ kind: "set_project_autonomy", running, ...(force_stop && { force_stop }) }),
        });
        body.projectAutonomyDispatch = dispatch;
        const pmPaused = projectAutonomyPmModel.read().paused;
        body.projectAutonomyControl.update(status ? {
          monitor_enabled: status.enabled === true, pm_paused: pmPaused, active_agents: status.active_count ?? 0, drain: status.drain,
        } : null);
        return body.projectAutonomyControl;
      }
      projectAutonomyPmModel.subscribe(state => state.paused, () => {
        purgeDetachedSettingsBodies();
        for (const body of settingsWindowBodies) renderProjectSettings(body);
      });
      function renderProjectSettings(body) {
        const root = body.dataset.settingsProjectRoot || "";
        const current = projectSettingsSnapshot(body);
        const limit = body.querySelector('[data-action="monitor-limit"]');
        if (limit) {
          const override = current.status?.max_active_agents_override;
          limit.disabled = !current.status || activeProjectTab()?.project_root !== root;
          if (!limit.dataset.draft) limit.value = String(override ?? "");
          body.querySelector('[data-action="monitor-limit-auto"]').disabled = limit.disabled || override == null;
        }
        const project = { project_root: root, name: body.dataset.settingsProjectName };
        const launchControls = [...body.querySelectorAll('[data-action="monitor-autonomous"]')];
        for (const control of launchControls) {
          control.checked = current.status?.autonomous_mode === true;
          control.dataset.confirmed = String(control.checked);
          control.disabled = !current.status;
        }
        const focusedLaunchControl = launchControls.find(control => control === document.activeElement);
        const agentsPanel = body.querySelector("[data-settings-candidates]");
        if (agentsPanel) renderCandidateSaveError(agentsPanel, current.profilesFailure);
        if (agentsPanel && reconcileCandidateSave(agentsPanel, {
          request_id: current.profilesRequestId, profiles: current.profiles,
        })) body.querySelector('[data-settings-tab="issues"]')?.focus();
        const dispatch = message => {
          // Project WebSockets own mutation authority. Never replay this
          // window's edit through a different active project's connection.
          if (!root || activeProjectTab()?.project_root !== root) return "unavailable";
          if (message.kind === "set_issue_monitor_allowed_labels") {
            message.request_id = ++nextLabelsRequest;
            issueSettingsModel.update(state => ({ ...state, [root]: { ...state[root],
              labelsExpected: message.allowed_labels, labelsRequestId: message.request_id,
            } }));
          }
          if (message.kind === "issue_monitor_profiles_set") {
            message.request_id = ++nextProfilesRequest;
            const panel = body.querySelector("[data-settings-candidates]");
            if (panel) {
              panel.dataset.dirty = "true";
              panel.dataset.saving = "true";
              panel.dataset.pendingRequest = String(message.request_id);
            }
          }
          return send(message);
        };
        // Issue #7741: the project's available execution environments.
        const environmentsPanel = body.querySelector("[data-settings-environments]");
        if (environmentsPanel) renderProjectEnvironments?.(environmentsPanel, {
          view: current.environments || null, error: current.environmentsError || null,
          send: message => {
            if (!root || activeProjectTab()?.project_root !== root) return;
            issueSettingsModel.update(state => ({ ...state, [root]: { ...state[root], environmentsPending: true, environmentsError: null } }));
            send(message);
          },
        });
        const availableMembers = rosterModel?.read().revision == null ? null : rosterModel.read().members;
        for (const [section, render] of [["issues", renderIssuesSettingsPanel], ["agents", renderAgentsSettingsPanel]]) {
          const panel = body.querySelector(section === "issues" ? "[data-settings-issues-controls]" : "[data-settings-candidates]");
          // A field's focusout can flush here between a button's mousedown and click.
          const editing = panel?.contains(document.activeElement)
            && document.activeElement?.matches(section === "agents" ? "input, select, textarea, button" : "input:not([type=checkbox]), select, textarea");
          if (editing) body.dataset.issuesRenderDeferred = "true";
          if (panel && !editing && !(section === "agents" && panel.dataset.dirty === "true")) render(panel, {
            project, status: current.status, catalog: current.catalog, labelsPending: Array.isArray(current.labelsExpected), profiles: current.profiles, choices: current.choices, send: dispatch, launchControls,
            autonomyControl: section === "issues" ? projectAutonomyControl(body, current.status, dispatch) : null,
            availableMembers, tuningController, onReloadProfile,
          });
        }
        focusedLaunchControl?.focus({ preventScroll: true });
        body.settingsExplanations?.refresh();
      }
      function applySettingsRepositoryLabels(event) {
        if (!event.project_root) return;
        issueSettingsModel.update(state => ({ ...state, [event.project_root]: {
          ...state[event.project_root], catalog: !event.loaded && state[event.project_root]?.catalog?.loaded
            ? { ...state[event.project_root].catalog, error: event.error } : event,
        } }));
      }
      function applySettingsLabelsFailure(event) {
        issueSettingsModel.update(state => {
          const root = event.project_root || Object.keys(state).find(key => state[key]?.labelsRequestId === event.request_id);
          if (!root || (event.request_id != null && event.request_id !== state[root]?.labelsRequestId)) return state;
          return { ...state, [root]: { ...state[root], labelsExpected: null, labelsRequestId: null } };
        });
      }
      function applyIssueSettingsStatus(status, projectRoot) {
        if (!projectRoot) return;
        globalUpdateModel.update(state => ({ ...state, drains: { ...state.drains, [projectRoot]: status.update_drain } }));
        issueSettingsModel.update(state => {
          const current = state[projectRoot] || {};
          const keys = values => (values || []).map(value => value.replace(/[A-Z]/g, character => character.toLowerCase())).sort();
          const confirmed = !current.labelsExpected || JSON.stringify(keys(status.allowed_labels)) === JSON.stringify(keys(current.labelsExpected));
          return { ...state, [projectRoot]: { ...current, status,
            labelsExpected: confirmed ? null : current.labelsExpected,
            labelsRequestId: confirmed ? null : current.labelsRequestId,
          } };
        });
      }
      // Issue #7741: `execution_environments` carries the list of the project
      // the reply was scoped to.
      // Issue #7732: the Project Manager's own list is saved with this
      // machine, so every reply carries it, with or without a project.
      const pmEnvironmentsModel = createUiStateStore({ view: null, pending: false, error: null }, { scheduleFrame });
      function renderPmEnvironmentsPanel(body, state = pmEnvironmentsModel.read()) {
        const panel = body.querySelector("[data-settings-pm-environments]");
        if (panel) renderPmEnvironments?.(panel, {
          view: state.view, error: state.error,
          send: message => {
            pmEnvironmentsModel.update(current => ({ ...current, pending: true, error: null }));
            send(message);
          },
        });
      }
      pmEnvironmentsModel.subscribe(state => state, state => {
        purgeDetachedSettingsBodies();
        for (const body of settingsWindowBodies) renderPmEnvironmentsPanel(body, state);
      });
      function applyExecutionEnvironments(view) {
        if (view) pmEnvironmentsModel.update(() => ({ view, pending: false, error: null }));
        const root = view?.project?.project_root;
        if (!root) return;
        issueSettingsModel.update(state => ({ ...state, [root]: {
          ...state[root], environments: view, environmentsPending: false, environmentsError: null,
        } }));
      }
      // Only a save this window sent is answered here; other refusals belong
      // to the Execution environments screen.
      function applyExecutionEnvironmentError(event) {
        if (pmEnvironmentsModel.read().pending) {
          pmEnvironmentsModel.update(state => ({ ...state, pending: false, error: event.message }));
          return;
        }
        const root = event.project_root;
        if (!root) return;
        issueSettingsModel.update(state => state[root]?.environmentsPending ? { ...state, [root]: {
          ...state[root], environmentsPending: false, environmentsError: event.message,
        } } : state);
      }
      function applyIssueMonitorProfiles(event) {
        const root = event.project_root;
        if (!root) return;
        const bound = Array.isArray(event.profiles) && event.profiles.every(profile => profile.agent_member_id);
        issueSettingsModel.update(state => ({ ...state, [root]: {
          ...state[root], profiles: event.profiles, choices: event.choices, profilesRequestId: event.request_id,
          profilesSaveToken: event.request_id == null ? state[root]?.profilesSaveToken : JSON.stringify([root, event.request_id]),
          rosterProfilesPending: bound ? false : state[root]?.rosterProfilesPending,
        } }));
      }
      function refreshProfilesAfterRoster(roster) {
        issueSettingsModel.update(state => ({ ...state, completedRoster: roster }));
      }
      issueSettingsModel.subscribe(state => state.completedRoster, roster => {
        purgeDetachedSettingsBodies();
        const root = activeProjectTab()?.project_root;
        if (!root || ![...settingsWindowBodies].some(body => body.dataset.settingsProjectRoot === root)) return;
        if (typeof roster?.project_key !== "string" || roster.project_key !== rosterModel?.read().project_key) return;
        // This wire ACK follows the producer's committed migration, even
        // when only profiles changed and the roster revision stayed equal.
        issueSettingsModel.update(state => ({ ...state, [root]: { ...state[root], rosterProfilesReady: true, rosterProfilesPending: false } }));
      });
      function refreshUnboundProfiles() {
        const root = activeProjectTab()?.project_root;
        if (!root || ![...settingsWindowBodies].some(body => body.dataset.settingsProjectRoot === root)) return;
        const current = issueSettingsModel.read()[root];
        if (!current?.rosterProfilesReady || current.rosterProfilesPending
          || Array.isArray(current.profiles) && current.profiles.every(profile => profile.agent_member_id)) return;
        issueSettingsModel.update(state => ({ ...state, [root]: { ...state[root], rosterProfilesPending: true } }));
        send({ kind: "get_issue_monitor_profiles" });
      }
      function applyIssueMonitorProfilesError(event) {
        if (!event.project_root) return;
        issueSettingsModel.update(state => ({ ...state, [event.project_root]: {
          ...state[event.project_root], profilesFailure: event,
        } }));
      }
      issueSettingsModel.subscribe(state => state, () => {
        purgeDetachedSettingsBodies();
        refreshUnboundProfiles();
        for (const body of settingsWindowBodies) {
          renderProjectSettings(body);
        }
      });
      const supportedAgentsModel = createUiStateStore({
        agents: null,
        autoUpdate: false,
        autoUpdateDraft: null,
        maintenanceByAgent: {},
      }, { scheduleFrame });
      const renderedSupportedAgentPanels = new WeakMap();

      function supportedAgentPanelOptions() {
        const state = supportedAgentsModel.read();
        return {
          autoUpdate: state.autoUpdateDraft ?? state.autoUpdate,
          maintenanceByAgent: new Map(Object.entries(state.maintenanceByAgent)),
          send(message) {
            if (message.kind === "maintain_supported_agent") {
              supportedAgentsModel.update(current => ({
                ...current,
                maintenanceByAgent: {
                  ...current.maintenanceByAgent,
                  [message.agent_id]: {
                    pending: true,
                    message: message.action === "install" ? "Installing…" : "Updating…",
                  },
                },
              }));
              renderSupportedAgentPanels();
            } else if (message.kind === "set_agent_auto_update") {
              supportedAgentsModel.update(current => ({ ...current, autoUpdateDraft: message.enabled === true }));
            }
            send(message);
          },
        };
      }

      function renderSupportedAgentPanels() {
        purgeDetachedSettingsBodies();
        const state = supportedAgentsModel.read();
        for (const body of settingsWindowBodies) {
          const panel = body.querySelector("[data-settings-panel='supported-agents']");
          if (panel && renderedSupportedAgentPanels.get(panel) !== state) {
            renderSupportedAgentsPanel(panel, state.agents, supportedAgentPanelOptions());
            renderedSupportedAgentPanels.set(panel, state);
          }
        }
      }

      function applySupportedAgentList(event) {
        supportedAgentsModel.update(state => {
          const maintenanceByAgent = { ...state.maintenanceByAgent };
          delete maintenanceByAgent[""];
          if (event.maintenance_pending) {
            maintenanceByAgent[""] = { pending: true, message: "Agent maintenance is in progress." };
          } else {
            for (const [id, result] of Object.entries(maintenanceByAgent)) {
              if (result.pending) delete maintenanceByAgent[id];
            }
          }
          return {
            agents: event.agents,
            autoUpdate: event.auto_update === true,
            autoUpdateDraft: null,
            maintenanceByAgent,
          };
        });
      }

      function applySupportedAgentMaintenance(event) {
        supportedAgentsModel.update(state => ({
          ...state,
          autoUpdateDraft: event.agent_id === "" && event.success === false ? null : state.autoUpdateDraft,
          maintenanceByAgent: { ...state.maintenanceByAgent, [event.agent_id]: event },
        }));
      }

      supportedAgentsModel.subscribeFrame(state => state, () => renderSupportedAgentPanels());
      customAgentsModel.subscribeFrame(state => state, state => {
        if (state !== renderedCustomAgentsState) renderSettingsAgentList(state);
      });
      rosterModel?.subscribeFrame(state => state, () => {
        purgeDetachedSettingsBodies();
        for (const body of settingsWindowBodies) renderProjectSettings(body);
      });

      function requestSupportedAgentRefresh() {
        purgeDetachedSettingsBodies();
        if (settingsWindowBodies.size) send({ kind: "list_supported_agents" });
      }

      function requestSettingsSnapshots(recovering = false) {
        if (activeProjectTab()?.project_root) {
          send({ kind: "get_project_environment_set" });
          send({ kind: "list_issue_monitor" });
          send({ kind: "get_repository_labels", refresh: false });
          send({ kind: "get_issue_monitor_profiles" });
          send({ kind: "get_execution_environments" });
          send({ kind: "agent_roster", action: { kind: "read" }, expected_revision: null });
        } else {
          send({ kind: "get_execution_environments" });
        }
        send({ kind: "list_supported_agents" });
        send({ kind: "get_system_settings" });
        send({ kind: "get_update_settings" });
        send({ kind: "get_board_auth_status" });
        const autostart = systemSettingsModel.read();
        const shouldRequestAutostartStatus = recovering || (!autostart.autostartPending
          && !autostart.autostartChecking);
        if (shouldRequestAutostartStatus) {
          systemSettingsModel.update(state => ({ ...state, autostartChecking: true,
            autostartStatusMessage: "", autostartStatusKind: "",
          }));
          send({ kind: "get_autostart_status" });
        }
        const customAgents = customAgentsModel.read().catalog;
        if (recovering || (!customAgents.loading && customAgents.agents.length === 0)) {
          // Keep a known catalog and any unsaved environment editor while reads recover.
          customAgentsModel.update(state => state.catalog.loading || state.catalog.agents.length > 0 ? state : ({ ...state,
            catalog: { ...state.catalog, loading: true },
          }));
          send({ kind: "list_custom_agents" });
        }
        for (const agent of ["claudeCode", "codex"]) {
          send({ kind: "list_agent_backends", agent });
        }
      }

      function resyncHookDoctor() {
        purgeDetachedSettingsBodies();
        const root = activeProjectTab()?.project_root;
        // Lost replies must recover after leaving the tab; never replay repair.
        if (hookDoctorModel.read()[root]?.pending
          || [...settingsWindowBodies].some(body => body.dataset.settingsProjectRoot === root && body.dataset.settingsSection === "hooks")) requestHookDoctor(root, false, true);
        renderHookCenterPanels();
      }

      function resyncSettings() {
        purgeDetachedSettingsBodies();
        if (settingsWindowBodies.size) {
          requestSettingsSnapshots(true);
          renderSystemPanelInAllSettingsWindows();
        } else {
          // Works shares this global presentation setting without mounting Settings.
          send({ kind: "get_system_settings" });
        }
        resyncHookDoctor();
      }
      let editingCustomAgentId = null;

      function createDiv(className) {
        const el = document.createElement("div");
        if (className) el.className = className;
        return el;
      }

      function disposeSettingsBody(body) {
        if (!body) return;
        body.settingsExplanations?.dispose();
        body.toolNavigation?.unmount();
        body.toolNavigation = null;
        body.releasePhoneConnection?.();
        body.releasePhoneConnection = null;
        body.projectAutonomyControl?.unmount?.();
        body.projectAutonomyControl = null;
        for (const panel of body.querySelectorAll("[data-settings-candidates]")) {
          for (const unsubscribe of panel.candidateTuningUnsubscribers || []) unsubscribe();
          panel.candidateTuningUnsubscribers = [];
        }
        settingsWindowBodies.delete(body);
      }

      function purgeDetachedSettingsBodies() {
        for (const body of Array.from(settingsWindowBodies)) {
          if (!body.isConnected) {
            disposeSettingsBody(body);
          }
        }
      }

      // SPEC-1933 Phase: System Settings (Output Language).
      // Build a tabbed Settings surface (System | Custom Agents) using
      // Operator Design tokens. Existing renderSettingsAgentList continues
      // to populate the Custom Agents panel via [data-role='settings-scroll'].
      function renderSettingsWindow(body, windowData) {
        // Sweep detached bodies up-front so repeated open/close cycles do
        // not accumulate references.
        purgeDetachedSettingsBodies();
        disposeSettingsBody(body);
        while (body.firstChild) body.removeChild(body.firstChild);
        const project = activeProjectTab();
        body.dataset.settingsSection = "system";
        body.dataset.settingsWindowId = windowData.id;
        body.dataset.surfaceOwner = windowData.surface_owner || "";
        body.dataset.settingsProjectRoot = project?.project_root || "";
        body.dataset.settingsProjectName = project?.name || project?.title || project?.project_root?.split(/[\\/]/).pop() || "No project";

        const root = createDiv("settings-root");
        body.settingsExplanations = bindControlExplanations({ document, root, id: `settings-control-explanation-${windowData.id}` });

        const toolbar = document.createElement("header");
        toolbar.className = "settings-toolbar";
        const heading = document.createElement("h2");
        heading.className = "settings-heading";
        heading.textContent = windowData.title || "Settings";

        const tabs = document.createElement("nav");
        tabs.className = "settings-tabs";
        tabs.setAttribute("role", "tablist");
        tabs.setAttribute("aria-orientation", "vertical");
        tabs.setAttribute("aria-label", "Settings sections");
        const appScope = createNode("span", "settings-label", "Application settings");
        tabs.appendChild(appScope);
        tabs.appendChild(buildSettingsTab("system", "System", false, windowData.id));
        tabs.appendChild(
          buildSettingsTab("supported-agents", "Supported Agents", false, windowData.id),
        );
        tabs.appendChild(
          buildSettingsTab("custom-agents", "Custom Agents", false, windowData.id),
        );
        // SPEC-1921 2026-05-18 amendment / FR-099: Agent Backends tab is the
        // dedicated surface for Claude Code / Codex Backend Override profiles.
        // Kept distinct from `custom-agents` so External CLI rows and
        // built-in LLM redirection have separate physical UI.
        tabs.appendChild(
          buildSettingsTab("agent-backends", "Agent Backends", false, windowData.id),
        );
        // SPEC-2970: provider usage display preferences (Claude opt-in).
        tabs.appendChild(
          buildSettingsTab("usage", "Usage & Limits", false, windowData.id),
        );
        if (phoneConnection) tabs.appendChild(buildSettingsTab("phone", "Phone connection", false, windowData.id));
        tabs.appendChild(createNode("span", "settings-label", `Project settings · ${body.dataset.settingsProjectName}`));
        tabs.appendChild(buildSettingsTab("issues", "Issues execution settings", false, windowData.id));
        tabs.appendChild(buildSettingsTab("hooks", "Hook Center", false, windowData.id));

        toolbar.appendChild(heading);

        const bodyEl = createDiv("settings-body");

        const panelSystem = document.createElement("section");
        panelSystem.className = "settings-panel";
        panelSystem.setAttribute("role", "tabpanel");
        panelSystem.dataset.settingsPanel = "system";
        linkSettingsPanel(panelSystem, windowData.id, "system");
        panelSystem.appendChild(createNode("h3", "settings-section-heading", "Application settings"));
        const updateSection = createDiv("settings-section");
        const updateLabel = createNode("label", "settings-checkbox-label");
        const updateToggle = document.createElement("input");
        updateToggle.type = "checkbox";
        updateToggle.className = "settings-checkbox";
        updateToggle.setAttribute("aria-label", "Auto-apply updates");
        updateToggle.checked = globalUpdateModel.read().auto_apply_updates_effective;
        updateToggle.disabled = !globalUpdateModel.read().loaded;
        updateToggle.addEventListener("change", () => send({ kind: "set_auto_apply_updates", enabled: updateToggle.checked }));
        updateLabel.appendChild(updateToggle);
        updateLabel.appendChild(document.createTextNode("Auto-apply updates"));
        updateSection.appendChild(updateLabel);
        updateSection.appendChild(createNode("p", "settings-help", "Applies across all projects when at least one open project has Autonomous enabled. Updates wait until agents finish."));
        const updateStatus = createDiv();
        updateStatus.dataset.updateSettingsStatus = "";
        updateStatus.setAttribute("role", "status");
        updateSection.appendChild(updateStatus);
        panelSystem.appendChild(updateSection);
        panelSystem.appendChild(createNode("h3", "settings-section-heading", "Performance"));
        const performanceSection = createDiv("settings-section");
        const limitLabel = createNode("label", "settings-field", "Agent limit");
        const agentLimit = createNode("input", "settings-input");
        agentLimit.type = "number";
        agentLimit.min = "1";
        agentLimit.step = "1";
        agentLimit.placeholder = "Auto";
        agentLimit.setAttribute("aria-label", "Agent limit");
        agentLimit.dataset.action = "monitor-limit";
        agentLimit.disabled = true;
        limitLabel.appendChild(agentLimit);
        const automatic = createNode("button", "wizard-button is-compact", "Auto");
        automatic.type = "button";
        automatic.dataset.action = "monitor-limit-auto";
        automatic.setAttribute("aria-label", "Set Agent limit to Auto");
        automatic.disabled = true;
        const resetLimit = () => {
          delete agentLimit.dataset.draft;
          agentLimit.value = String(projectSettingsSnapshot(body).status?.max_active_agents_override ?? "");
        };
        const setLimit = value => {
          if (body.dataset.settingsProjectRoot && activeProjectTab()?.project_root === body.dataset.settingsProjectRoot) {
            send({ kind: "set_issue_monitor_max_active_agents", max_active_agents: value });
          }
          resetLimit();
        };
        agentLimit.addEventListener("input", () => { agentLimit.dataset.draft = "true"; });
        agentLimit.addEventListener("blur", resetLimit);
        agentLimit.addEventListener("change", () => {
          const value = Number(agentLimit.value);
          if (!agentLimit.disabled && Number.isSafeInteger(value) && value > 0) setLimit(value);
          else resetLimit();
        });
        automatic.addEventListener("click", () => { if (!automatic.disabled) setLimit(null); });
        performanceSection.append(limitLabel, automatic, createNode("p", "settings-help",
          "Shared across all projects. Existing agents continue running when the limit changes."));
        panelSystem.appendChild(performanceSection);
        // Issue #7646: members, their order and deletion live in the agent
        // ledger. Settings only links there.
        const ledgerSection = createDiv("settings-section");
        ledgerSection.appendChild(createNode("p", "settings-help", "Agent members, their order and deletion are managed in the agent ledger."));
        const ledgerLink = createNode("button", "wizard-button", "Open agent ledger");
        ledgerLink.type = "button";
        ledgerLink.dataset.action = "open-agent-ledger";
        ledgerLink.addEventListener("click", () => document.dispatchEvent(new document.defaultView.CustomEvent("agents:open")));
        ledgerSection.appendChild(ledgerLink);
        panelSystem.appendChild(ledgerSection);
        // Issue #7732: the Project Manager's execution environments.
        const pmEnvironments = createDiv();
        pmEnvironments.dataset.settingsPmEnvironments = "";
        panelSystem.appendChild(pmEnvironments);
        // Issue #7731: every step of the first-run setup stays reachable
        // from here. The setup lives on the Hub page.
        const setupSection = createDiv("settings-section");
        setupSection.dataset.firstRunSetupReview = "";
        setupSection.appendChild(createNode("h4", "settings-section-heading", "Review first-run setup"));
        setupSection.appendChild(createNode("p", "settings-help", "Open any step of the setup again. It shows this machine's current state."));
        const setupLinks = createDiv("settings-link-row");
        for (const { step, label } of SETUP_REVIEW_STEPS) {
          const link = createNode("a", "wizard-button", label);
          link.href = firstRunSetupUrlPath(step);
          link.dataset.setupStep = step;
          setupLinks.appendChild(link);
        }
        setupSection.appendChild(setupLinks);
        panelSystem.appendChild(setupSection);
        const systemContent = createDiv();
        systemContent.id = `${panelSystem.id}-content`;
        systemContent.dataset.systemSettingsContent = "";
        panelSystem.appendChild(systemContent);

        const panelSupportedAgents = document.createElement("section");
        panelSupportedAgents.className = "settings-panel hidden";
        panelSupportedAgents.setAttribute("role", "tabpanel");
        panelSupportedAgents.dataset.settingsPanel = "supported-agents";
        linkSettingsPanel(panelSupportedAgents, windowData.id, "supported-agents");

        const panelAgents = document.createElement("section");
        panelAgents.className = "settings-panel hidden";
        panelAgents.setAttribute("role", "tabpanel");
        panelAgents.dataset.settingsPanel = "custom-agents";
        linkSettingsPanel(panelAgents, windowData.id, "custom-agents");
        // Existing renderSettingsAgentList queries this attribute to inject
        // the Add button and agent rows.
        panelAgents.dataset.role = "settings-scroll";

        const panelBackends = document.createElement("section");
        panelBackends.className = "settings-panel hidden";
        panelBackends.setAttribute("role", "tabpanel");
        panelBackends.dataset.settingsPanel = "agent-backends";
        linkSettingsPanel(panelBackends, windowData.id, "agent-backends");
        panelBackends.dataset.role = "settings-scroll";

        const panelUsage = document.createElement("section");
        panelUsage.className = "settings-panel hidden";
        panelUsage.setAttribute("role", "tabpanel");
        panelUsage.dataset.settingsPanel = "usage";
        linkSettingsPanel(panelUsage, windowData.id, "usage");
        panelUsage.dataset.role = "settings-scroll";

        bodyEl.appendChild(panelSystem);
        bodyEl.appendChild(panelSupportedAgents);
        bodyEl.appendChild(panelAgents);
        bodyEl.appendChild(panelBackends);
        bodyEl.appendChild(panelUsage);
        const panelPhone = document.createElement("section");
        panelPhone.className = "settings-panel hidden";
        panelPhone.setAttribute("role", "tabpanel");
        panelPhone.dataset.settingsPanel = "phone";
        linkSettingsPanel(panelPhone, windowData.id, "phone");
        panelPhone.appendChild(createNode("h3", "settings-section-heading", "Phone connection"));
        const phoneContent = createDiv();
        phoneContent.dataset.settingsPhone = "";
        panelPhone.appendChild(phoneContent);
        bodyEl.appendChild(panelPhone);
        const panelIssues = document.createElement("section");
        panelIssues.className = "settings-panel settings-issues-panel hidden";
        panelIssues.setAttribute("role", "tabpanel");
        panelIssues.dataset.settingsPanel = "issues";
        linkSettingsPanel(panelIssues, windowData.id, "issues");
        bodyEl.appendChild(panelIssues);
        const panelHooks = document.createElement("section");
        panelHooks.className = "settings-panel hidden";
        panelHooks.setAttribute("role", "tabpanel");
        panelHooks.dataset.settingsPanel = "hooks";
        linkSettingsPanel(panelHooks, windowData.id, "hooks");
        bodyEl.appendChild(panelHooks);
        const controls = createDiv();
        controls.dataset.settingsIssuesControls = "";
        panelIssues.appendChild(controls);
        if (project?.project_root) {
          const environmentSet = createNode("fieldset", "settings-section");
          environmentSet.appendChild(createNode("legend", "", "Environment variables"));
          const field = createNode("label", "settings-field");
          field.appendChild(createNode("span", "", "Environment variable set"));
          const select = createNode("select", "settings-select");
          select.dataset.projectEnvironmentSet = "";
          select.disabled = true;
          field.appendChild(select);
          environmentSet.appendChild(field);
          const status = createNode("p", "settings-help", "Loading environment variable sets…");
          status.setAttribute("role", "status");
          status.dataset.projectEnvironmentSetStatus = "";
          environmentSet.appendChild(status);
          select.addEventListener("change", () => {
            if (activeProjectTab()?.project_root !== project.project_root) return;
            select.disabled = true;
            send({ kind: "set_project_environment_set", name: select.value || null });
          });
          panelIssues.appendChild(environmentSet);
        }
        const environments = createDiv();
        environments.dataset.settingsEnvironments = "";
        panelIssues.appendChild(environments);
        const candidates = createDiv();
        candidates.dataset.settingsCandidates = "";
        panelIssues.appendChild(candidates);

        const layout = createDiv("settings-layout");
        layout.appendChild(tabs);
        layout.appendChild(bodyEl);
        body.toolNavigation = mountToolNavigation?.(root);
        root.appendChild(toolbar);
        root.appendChild(layout);
        body.appendChild(root);

        tabs.addEventListener("click", (e) => {
          const btn = e.target.closest("[data-settings-tab]");
          if (!btn) return;
          switchSettingsTab(body, btn.dataset.settingsTab);
        });
        tabs.addEventListener("keydown", (e) => {
          if (e.key !== "Enter" && e.key !== " ") return;
          const btn = e.target.closest("[data-settings-tab]");
          if (!btn) return;
          e.preventDefault();
          switchSettingsTab(body, btn.dataset.settingsTab);
        });

        body.addEventListener("mousedown", () => {
          focusWindowLocally(windowData.id);
          send({ kind: "focus_window", id: windowData.id });
        });
        settingsWindowBodies.add(body);
        body.addEventListener("settings:section-changed", event => {
          // Issue #6476: read only while shown; an open pairing ends with it.
          body.releasePhoneConnection?.();
          body.releasePhoneConnection = event.detail.section === "phone"
            ? phoneConnection?.mount(body.querySelector("[data-settings-phone]")) : null;
          if (event.detail.section === "hooks") requestHookDoctor(body.dataset.settingsProjectRoot);
          if (event.detail.section === "issues" && body.dataset.settingsProjectRoot) {
            send({ kind: "get_project_environment_set" });
          }
        });
        renderHookCenterPanels();
        renderUpdateStatus(body, globalUpdateModel.read());
        body.addEventListener("focusout", event => {
          // activeElement can still be BODY until the next focusin fires.
          const candidates = event.target.closest?.("[data-settings-candidates]");
          if (candidates && event.relatedTarget?.closest?.("[data-settings-candidates]") === candidates) return;
          queueMicrotask(() => {
            if (!body.isConnected || !settingsWindowBodies.has(body)) return;
            if (body.dataset.issuesRenderDeferred === "true") {
              delete body.dataset.issuesRenderDeferred;
              renderProjectSettings(body);
            }
          });
        });
        renderProjectSettings(body);
        renderProjectEnvironmentSet(body);
        renderPmEnvironmentsPanel(body);
        requestSettingsSnapshots();
        renderSystemPanel(systemContent);
        renderSupportedAgentsPanel(panelSupportedAgents, supportedAgentsModel.read().agents, supportedAgentPanelOptions());
        renderedSupportedAgentPanels.set(panelSupportedAgents, supportedAgentsModel.read());
        renderUsagePanel(panelUsage);
        renderSettingsAgentList();
        // SPEC-1921 2026-05-18 amendment / FR-099: hydrate the Agent
        // Backends panel for both built-in agents that support Backend
        // Override (Claude Code, Codex). The backend returns the redacted
        // list (api_key replaced with `***REDACTED***`).
        renderAgentBackendsPanel(panelBackends);

        // Honour any pending settings:open dispatch (e.g. from the badge
        // click) by switching to the requested tab once the panel is mounted.
        const target = pendingSettingsTabTargets.get(windowData.surface_owner || null);
        switchSettingsTab(body, target || "system", Boolean(target));
        pendingSettingsTabTargets.delete(windowData.surface_owner || null);
      }

      const pendingSettingsTabTargets = new Map();

      function renderIndexPanel(panel) {
        const activeProjectRoot = activeProjectTab()?.project_root || "";
        const status =
          getIndexStatus(activeProjectRoot);
        renderIndexSettingsPanel({
          panel,
          status,
          projectRoot: activeProjectRoot,
          send,
        });
      }

      // SPEC-1921 2026-05-18 amendment / FR-099: render the `Agent Backends`
      // Settings tab body. Two `[data-agent]` sections (`claudeCode` /
      // `codex`) host the per-built-in backend lists; each saved backend
      // renders as a row with the redacted profile shape. The Add /
      // Edit / Delete affordances will land alongside the protocol
      // dispatch when the inline forms move out of the legacy
      // `Custom Agents` tab (T308 follow-up). Today the panel exposes a
      // read-only mirror that confirms FR-101 silent migration produced
      // the expected `[builtinAgents.claudeCode.backends.*]` rows.
      function renderAgentBackendsPanel(panel, state = agentBackendsModel.read()) {
        while (panel.firstChild) panel.removeChild(panel.firstChild);

        for (const agent of ["claudeCode", "codex"]) {
          const section = createDiv("settings-section");
          section.dataset.agent = agent;

          const heading = document.createElement("h3");
          heading.className = "settings-section-heading";
          heading.textContent =
            agent === "claudeCode" ? "Claude Code" : "Codex";
          section.appendChild(heading);

          const list = createDiv("agent-backends-list");
          list.dataset.role = "agent-backends-list";
          list.dataset.agent = agent;
          renderAgentBackendsList(list, agent, state);
          section.appendChild(list);

          panel.appendChild(section);
        }
      }

      function renderAgentBackendsList(container, agent, state = agentBackendsModel.read()) {
        while (container.firstChild) container.removeChild(container.firstChild);
        const profiles = state.backends[agent] || [];
        if (profiles.length === 0) {
          const empty = document.createElement("p");
          empty.className = "settings-help";
          empty.textContent =
            agent === "claudeCode"
              ? "No Claude Code backend profiles saved. Default Anthropic upstream is used."
              : "No Codex backend profiles saved. Default OpenAI upstream is used.";
          container.appendChild(empty);
          return;
        }
        for (const profile of profiles) {
          const row = createDiv("agent-backend-row");
          row.dataset.backendId = profile.id;
          const title = document.createElement("strong");
          title.textContent =
            profile.display_name || profile.displayName || profile.id;
          row.appendChild(title);
          const detail = document.createElement("span");
          detail.className = "settings-help";
          const baseUrl = profile.base_url || profile.baseUrl || "";
          const model = profile.model || "";
          detail.textContent = ` · ${baseUrl} · ${model}`;
          row.appendChild(detail);
          container.appendChild(row);
        }
      }

      function renderAgentBackendsPanelInAllSettingsWindows(state = agentBackendsModel.read()) {
        for (const settingsBody of Array.from(settingsWindowBodies)) {
          if (!settingsBody.isConnected) {
            disposeSettingsBody(settingsBody);
            continue;
          }
          const panel = settingsBody.querySelector(
            "[data-settings-panel='agent-backends']",
          );
          if (panel) renderAgentBackendsPanel(panel, state);
        }
      }

      function renderIndexPanelInAllSettingsWindows() {
        for (const settingsBody of Array.from(settingsWindowBodies)) {
          if (!settingsBody.isConnected) {
            disposeSettingsBody(settingsBody);
            continue;
          }
          const panel = settingsBody.querySelector(
            "[data-settings-panel='index']",
          );
          if (panel) renderIndexPanel(panel);
        }
      }

      function requestFullIndexStatusRefresh() {
        const activeProjectRoot = activeProjectTab()?.project_root || "";
        if (!activeProjectRoot) return;
        send({ kind: "refresh_index_status", project_root: activeProjectRoot });
      }

      installSettingsOpenHandler({
        document,
        send,
        settingsWindowBodies,
        onOpenAgents,
        focusOrSpawnPreset,
        activeProjectTab,
        setPendingTarget: (target, surfaceOwner) => {
          pendingSettingsTabTargets.set(surfaceOwner, target);
        },
      });

      function buildSettingsTab(id, label, selected, windowId) {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = selected ? "settings-tab active" : "settings-tab";
        btn.setAttribute("role", "tab");
        btn.setAttribute("aria-selected", String(selected));
        btn.id = settingsTabId(windowId, id);
        btn.setAttribute("aria-controls", settingsPanelId(windowId, id));
        btn.dataset.settingsTab = id;
        btn.textContent = label;
        return btn;
      }

      function composeTeamsDefaultChannel(teamId, channelId) {
        const team = String(teamId || "").trim();
        const channel = String(channelId || "").trim();
        if (!team && !channel) return "";
        if (!team) return channel;
        if (!channel) return team;
        return `${team}/${channel}`;
      }

      function parseTeamsDefaultChannel(value) {
        const raw = String(value || "").trim();
        if (!raw) return { teamId: "", channelId: "" };
        const slash = raw.indexOf("/");
        if (slash === -1) return { teamId: "", channelId: raw };
        return {
          teamId: raw.slice(0, slash).trim(),
          channelId: raw.slice(slash + 1).trim(),
        };
      }

      function formatTeamsChannelLink(defaultChannel, tenantId) {
        const { teamId, channelId } = parseTeamsDefaultChannel(defaultChannel);
        if (!teamId || !channelId) return "";
        const tenant = String(tenantId || "").trim();
        const params = new URLSearchParams({ groupId: teamId });
        if (tenant) params.set("tenantId", tenant);
        return `https://teams.microsoft.com/l/channel/${encodeURIComponent(channelId)}/configured-channel?${params.toString()}`;
      }

      function parseTeamsChannelLink(value) {
        const raw = String(value || "").trim();
        if (!raw) return null;
        let url;
        try {
          url = new URL(raw);
        } catch (_) {
          return null;
        }
        const teamId = (url.searchParams.get("groupId") || "").trim();
        const segments = url.pathname.split("/").filter(Boolean);
        const channelIndex = segments.findIndex(
          (segment) => segment.toLowerCase() === "channel",
        );
        const encodedChannel =
          channelIndex >= 0 ? segments[channelIndex + 1] || "" : "";
        let channelId = encodedChannel.trim();
        if (channelId) {
          try {
            channelId = decodeURIComponent(channelId);
          } catch (_) {
            // Keep the raw segment; it is still a better hint than clearing it.
          }
        }
        if (!teamId && !channelId) return null;
        return { teamId, channelId };
      }

      function syncAutostartCheckbox(autostartCheckbox, state = systemSettingsModel.read()) {
        autostartCheckbox.checked = state.autostartEnabled === true;
        autostartCheckbox.disabled = !state.autostartLoaded ||
          state.autostartChecking === true || state.autostartPending === true;
      }

      function renderAutostartStatus(autostartStatus, state = systemSettingsModel.read()) {
        if (state.autostartPending) {
          autostartStatus.textContent = "Saving…";
          autostartStatus.dataset.kind = "info";
        } else if (state.autostartChecking) {
          autostartStatus.textContent = "Checking login launch status…";
          autostartStatus.dataset.kind = "info";
        } else {
          const message = state.autostartStatusMessage || "";
          autostartStatus.textContent = !state.autostartLoaded && message
            ? `Login launch status unavailable. ${message}`
            : message;
          if (state.autostartStatusKind) {
            autostartStatus.dataset.kind = state.autostartStatusKind;
          } else {
            delete autostartStatus.dataset.kind;
          }
        }
      }

      function renderSystemPanel(panel, state = systemSettingsModel.read()) {
        // Reads used for recovery must not destroy explicit-save drafts,
        // including secrets that only exist in these input elements.
        if (panel.querySelector(".board-config-form[data-dirty='true'], .board-oauth-port-form[data-dirty='true']")) {
          const autostart = panel.querySelector("input[id$='-settings-system-autostart']");
          if (autostart) {
            syncAutostartCheckbox(autostart, state);
          }
          const autostartStatus = panel.querySelector("[data-role='autostart-settings-status']");
          if (autostartStatus) renderAutostartStatus(autostartStatus, state);
          renderSystemPanelStatus(panel, state);
          return;
        }
        const previous = renderedSystemPanels.get(panel);
        if (previous && ["boardProvider", "boardAuth", "boardAuthMessage", "boardConfig",
          "autostartLoaded", "autostartMechanism", "autostartInstallPath"]
          .every(key => Object.is(previous[key], state[key]))) {
          // Scalar changes must not detach the next pointer target when a
          // numeric input's focusout flushes the interaction guard.
          const resource = state.agentResource;
          const control = suffix => panel.querySelector(`[id$='-settings-${suffix}']`);
          for (const [suffix, value] of [
            ["system-language", state.language || "auto"],
            ["works-preview-lines", state.worksPreviewLines],
            ["system-agent-preset", resource.preset || "automatic"],
            ["system-agent-priority", resource.priority || "below-normal"],
            ["system-agent-cpu-limit", resource.cpuLimitPercent ?? ""],
            ["system-agent-build-jobs", resource.buildJobs ?? ""],
          ]) control(suffix).value = String(value);
          control("works-preview-lines").disabled = !state.loaded;
          control("system-codex-hooks").checked = state.codexTrustManagedHooks !== false;
          control("system-agent-resource-enabled").checked = resource.enabled !== false;
          for (const suffix of ["system-agent-preset", "system-agent-priority",
            "system-agent-cpu-limit", "system-agent-build-jobs"]) {
            control(suffix).disabled = resource.enabled === false;
          }
          panel.querySelector("[data-role='agent-resource-custom']").hidden = resource.preset !== "custom";
          syncAutostartCheckbox(control("system-autostart"), state);
          renderAutostartStatus(panel.querySelector("[data-role='autostart-settings-status']"), state);
          renderSystemPanelStatus(panel, state);
          renderedSystemPanels.set(panel, state);
          return;
        }
        while (panel.firstChild) panel.removeChild(panel.firstChild);

        const section = createDiv("settings-section");

        const label = document.createElement("label");
        label.className = "settings-label";
        label.setAttribute("for", "settings-system-language");
        label.textContent = "Output Language";
        section.appendChild(label);

        const select = document.createElement("select");
        select.className = "settings-select";
        select.id = "settings-system-language";
        for (const opt of [
          { value: "auto", text: "Auto (OS locale)" },
          { value: "en", text: "English" },
          { value: "ja", text: "日本語" },
        ]) {
          const option = document.createElement("option");
          option.value = opt.value;
          option.textContent = opt.text;
          select.appendChild(option);
        }
        select.value = state.language || "auto";
        select.addEventListener("change", (e) => {
          const next = e.target.value;
          systemSettingsModel.update(state => ({ ...state, language: next,
            statusMessage: "Saving…", statusKind: "info" }));
          renderSystemPanelInAllSettingsWindows();
          send({ kind: "update_system_settings", language: next });
        });
        section.appendChild(select);

        const help = document.createElement("p");
        help.className = "settings-help";
        help.textContent =
          "Used for narrative outputs (Work summaries and Board post bodies). " +
          "Settings UI text and gwtd subcommands stay English.";
        section.appendChild(help);

        const worksSection = createDiv("settings-section");
        const worksLabel = createNode("label", "settings-label", "Monitor output lines");
        worksLabel.setAttribute("for", "settings-works-preview-lines");
        const worksLines = document.createElement("input");
        worksLines.id = "settings-works-preview-lines";
        worksLines.className = "settings-input";
        worksLines.type = "number";
        worksLines.setAttribute("min", "3"); worksLines.setAttribute("max", "10"); worksLines.setAttribute("step", "1");
        worksLines.setAttribute("aria-label", "Monitor output lines");
        worksLines.value = String(state.worksPreviewLines);
        worksLines.disabled = !state.loaded;
        worksLines.addEventListener("change", () => {
          const next = Number(worksLines.value);
          if (!worksLines.value.trim() || !Number.isInteger(next) || next < 3 || next > 10) {
            systemSettingsModel.update(state => ({ ...state,
              statusMessage: "Monitor output lines must be a whole number from 3 to 10.", statusKind: "error" }));
            renderSystemPanelInAllSettingsWindows();
            return;
          }
          systemSettingsModel.update(state => ({ ...state, statusMessage: "Saving…", statusKind: "info" }));
          renderSystemPanelInAllSettingsWindows();
          send({ kind: "update_system_settings", language: systemSettingsModel.read().language || "auto", works_preview_lines: next });
        });
        worksSection.append(worksLabel, worksLines, createNode("p", "settings-help",
          "Show 3–10 lines of terminal output in Monitor and its read-only list. Default: 3. Applies across projects."));

        const trustSection = createDiv("settings-section");
        const trustLabel = document.createElement("label");
        trustLabel.className = "settings-checkbox-label";
        trustLabel.setAttribute("for", "settings-system-codex-hooks");

        const trustCheckbox = document.createElement("input");
        trustCheckbox.type = "checkbox";
        trustCheckbox.className = "settings-checkbox";
        trustCheckbox.id = "settings-system-codex-hooks";
        trustCheckbox.checked = state.codexTrustManagedHooks !== false;
        trustCheckbox.addEventListener("change", (e) => {
          const next = e.target.checked === true;
          systemSettingsModel.update(state => ({ ...state, codexTrustManagedHooks: next,
            statusMessage: "Saving…", statusKind: "info" }));
          renderSystemPanelInAllSettingsWindows();
          send({
            kind: "update_system_settings",
            language: systemSettingsModel.read().language || "auto",
            codex_trust_managed_hooks: next,
          });
        });

        const trustText = document.createElement("span");
        trustText.textContent = "Trust gwt-managed Codex hooks";
        trustLabel.appendChild(trustCheckbox);
        trustLabel.appendChild(trustText);
        trustSection.appendChild(trustLabel);

        const trustHelp = document.createElement("p");
        trustHelp.className = "settings-help";
        trustHelp.textContent =
          "Enabled by default. Registers only generated gwt hook commands in Codex hook trust state.";
        trustSection.appendChild(trustHelp);

        // SPEC #1921 Phase 86 (#3813): agent process-tree resource isolation.
        // Every control sends the complete policy object so the backend can
        // validate it as a unit and echo the authoritative result.
        const resourceSection = createDiv("settings-section");
        const agentResource = state.agentResource;
        const resourceEnabled = agentResource.enabled !== false;
        const sendAgentResourceUpdate = patch => {
          systemSettingsModel.update(state => ({ ...state,
            agentResource: { ...state.agentResource, ...patch },
            statusMessage: "Saving…", statusKind: "info" }));
          renderSystemPanelInAllSettingsWindows();
          send({
            kind: "update_system_settings",
            language: systemSettingsModel.read().language || "auto",
            agent_resource: agentResourceWirePayload(),
          });
        };
        const rejectAgentResourceInput = (message, input, previous) => {
          input.value = Number.isInteger(previous) ? String(previous) : "";
          systemSettingsModel.update(state => ({ ...state, statusMessage: message, statusKind: "error" }));
          renderSystemPanelInAllSettingsWindows();
        };

        const resourceLabel = document.createElement("label");
        resourceLabel.className = "settings-checkbox-label";
        resourceLabel.setAttribute("for", "settings-system-agent-resource-enabled");
        const resourceCheckbox = document.createElement("input");
        resourceCheckbox.type = "checkbox";
        resourceCheckbox.className = "settings-checkbox";
        resourceCheckbox.id = "settings-system-agent-resource-enabled";
        resourceCheckbox.checked = resourceEnabled;
        resourceCheckbox.addEventListener("change", (e) => {
          sendAgentResourceUpdate({ enabled: e.target.checked === true });
        });
        const resourceText = document.createElement("span");
        resourceText.textContent = "Isolate agent process trees";
        resourceLabel.appendChild(resourceCheckbox);
        resourceLabel.appendChild(resourceText);
        resourceSection.appendChild(resourceLabel);

        const resourceHelp = document.createElement("p");
        resourceHelp.className = "settings-help";
        resourceHelp.textContent =
          "Enabled by default. Agent launches (and everything they spawn: cargo, bun, tsc, " +
          "docker build, ...) run below gwt's scheduling priority; on Windows the whole tree " +
          "also gets a CPU cap.";
        resourceSection.appendChild(resourceHelp);

        // User feedback 2026-09-02: thresholds are hard to pick by hand, so the
        // preset carries the intent and Custom is the only place with numbers.
        const presetLabel = document.createElement("label");
        presetLabel.className = "settings-label";
        presetLabel.setAttribute("for", "settings-system-agent-preset");
        presetLabel.textContent = "Resource preset";
        resourceSection.appendChild(presetLabel);
        const presetSelect = document.createElement("select");
        presetSelect.className = "settings-select";
        presetSelect.id = "settings-system-agent-preset";
        for (const opt of [
          { value: "automatic", text: "Automatic (recommended)" },
          { value: "gui-responsiveness", text: "Prioritize GUI responsiveness" },
          { value: "build-speed", text: "Prioritize build speed" },
          { value: "custom", text: "Custom" },
        ]) {
          const option = document.createElement("option");
          option.value = opt.value;
          option.textContent = opt.text;
          presetSelect.appendChild(option);
        }
        presetSelect.value = agentResource.preset || "automatic";
        presetSelect.disabled = !resourceEnabled;
        presetSelect.addEventListener("change", (e) => {
          sendAgentResourceUpdate({ preset: e.target.value });
        });
        resourceSection.appendChild(presetSelect);

        const presetHelp = document.createElement("p");
        presetHelp.className = "settings-help";
        presetHelp.textContent =
          "Automatic: below-normal priority, CPU and build parallelism shared by the max " +
          "active agents. GUI responsiveness: idle priority and half of that budget. " +
          "Build speed: below-normal priority with no CPU cap and full parallelism.";
        resourceSection.appendChild(presetHelp);

        const customSection = createDiv("settings-section");
        customSection.dataset.role = "agent-resource-custom";
        customSection.hidden = agentResource.preset !== "custom";

        const priorityLabel = document.createElement("label");
        priorityLabel.className = "settings-label";
        priorityLabel.setAttribute("for", "settings-system-agent-priority");
        priorityLabel.textContent = "Agent process priority";
        customSection.appendChild(priorityLabel);
        const prioritySelect = document.createElement("select");
        prioritySelect.className = "settings-select";
        prioritySelect.id = "settings-system-agent-priority";
        for (const opt of [
          { value: "normal", text: "Normal (same as gwt)" },
          { value: "below-normal", text: "Below normal" },
          { value: "idle", text: "Idle" },
        ]) {
          const option = document.createElement("option");
          option.value = opt.value;
          option.textContent = opt.text;
          prioritySelect.appendChild(option);
        }
        prioritySelect.value = agentResource.priority || "below-normal";
        prioritySelect.disabled = !resourceEnabled;
        prioritySelect.addEventListener("change", (e) => {
          sendAgentResourceUpdate({ priority: e.target.value });
        });
        customSection.appendChild(prioritySelect);

        const cpuLabel = document.createElement("label");
        cpuLabel.className = "settings-label";
        cpuLabel.setAttribute("for", "settings-system-agent-cpu-limit");
        cpuLabel.textContent = "CPU limit per agent (%, Windows)";
        customSection.appendChild(cpuLabel);
        const cpuInput = document.createElement("input");
        cpuInput.type = "number";
        cpuInput.className = "settings-input";
        cpuInput.id = "settings-system-agent-cpu-limit";
        cpuInput.min = "1";
        cpuInput.max = "100";
        cpuInput.step = "1";
        cpuInput.placeholder = "Automatic";
        cpuInput.value = Number.isInteger(agentResource.cpuLimitPercent)
          ? String(agentResource.cpuLimitPercent)
          : "";
        cpuInput.disabled = !resourceEnabled;
        cpuInput.addEventListener("change", (e) => {
          const next = parseOptionalPositiveInteger(e.target.value);
          if (next === undefined || (next !== null && next > 100)) {
            rejectAgentResourceInput(
              "CPU limit must be a whole number between 1 and 100, or empty for automatic.",
              e.target,
              systemSettingsModel.read().agentResource.cpuLimitPercent,
            );
            return;
          }
          sendAgentResourceUpdate({ cpuLimitPercent: next });
        });
        customSection.appendChild(cpuInput);

        const jobsLabel = document.createElement("label");
        jobsLabel.className = "settings-label";
        jobsLabel.setAttribute("for", "settings-system-agent-build-jobs");
        jobsLabel.textContent = "Build parallelism per agent (jobs)";
        customSection.appendChild(jobsLabel);
        const jobsInput = document.createElement("input");
        jobsInput.type = "number";
        jobsInput.className = "settings-input";
        jobsInput.id = "settings-system-agent-build-jobs";
        jobsInput.min = "1";
        jobsInput.step = "1";
        jobsInput.placeholder = "Automatic";
        jobsInput.value = Number.isInteger(agentResource.buildJobs)
          ? String(agentResource.buildJobs)
          : "";
        jobsInput.disabled = !resourceEnabled;
        jobsInput.addEventListener("change", (e) => {
          const next = parseOptionalPositiveInteger(e.target.value);
          if (next === undefined) {
            rejectAgentResourceInput(
              "Build parallelism must be a whole number of at least 1, or empty for automatic.",
              e.target,
              systemSettingsModel.read().agentResource.buildJobs,
            );
            return;
          }
          sendAgentResourceUpdate({ buildJobs: next });
        });
        customSection.appendChild(jobsInput);

        const customHelp = document.createElement("p");
        customHelp.className = "settings-help";
        customHelp.textContent =
          "Leave a field empty for automatic values: CPU limit = 100 / max active agents, " +
          "parallelism = logical cores / max active agents. The parallelism is handed to " +
          "build tools through their environment (CARGO_BUILD_JOBS, MAKEFLAGS); an explicit " +
          "value already in the launch environment always wins.";
        customSection.appendChild(customHelp);
        resourceSection.appendChild(customSection);

        // SPEC-2959/2963: Board provider selector. `local` keeps the Board
        // offline; `slack` / `teams` are network-backed and selectable. Picking
        // a remote provider reveals its config form (client id / channel /
        // secret) and a sign-in affordance below.
        const boardSection = createDiv("settings-section");
        const boardLabel = document.createElement("label");
        boardLabel.className = "settings-label";
        boardLabel.setAttribute("for", "settings-system-board-provider");
        boardLabel.textContent = "Board provider";
        boardSection.appendChild(boardLabel);

        const boardSelect = document.createElement("select");
        boardSelect.className = "settings-select";
        boardSelect.id = "settings-system-board-provider";
        for (const opt of [
          { value: "local", text: "Local (offline)" },
          { value: "slack", text: "Slack" },
          { value: "teams", text: "Teams" },
        ]) {
          const option = document.createElement("option");
          option.value = opt.value;
          option.textContent = opt.text;
          boardSelect.appendChild(option);
        }
        boardSelect.value = state.boardProvider || "local";
        boardSelect.addEventListener("change", (e) => {
          const next = e.target.value;
          for (const form of panel.querySelectorAll("[data-dirty]")) delete form.dataset.dirty;
          systemSettingsModel.update(state => ({ ...state, boardProvider: next,
            statusMessage: "Saving…", statusKind: "info" }));
          renderSystemPanelInAllSettingsWindows();
          send({
            kind: "update_system_settings",
            language: systemSettingsModel.read().language || "auto",
            board_provider: next,
          });
        });
        boardSection.appendChild(boardSelect);

        const boardHelp = document.createElement("p");
        boardHelp.className = "settings-help";
        boardHelp.textContent =
          "Where the coordination Board is stored. Local keeps the Board offline and " +
          "on this machine. Slack / Teams require sign-in and are network-backed.";
        boardSection.appendChild(boardHelp);

        // SPEC-2963 FR-011/FR-012: sign-in affordance + auth status for the
        // selected remote provider. Local needs no sign-in.
        const selectedProvider = state.boardProvider || "local";
        if (selectedProvider === "slack" || selectedProvider === "teams") {
          // SPEC-2963 FR-006: provider config form. Non-secret fields persist to
          // config.toml; the client secret is routed to the secure credential
          // store and never echoed back (placeholder shows "configured").
          const cfg = state.boardConfig || {};
          const configForm = createDiv("settings-section board-config-form");
          configForm.dataset.provider = selectedProvider;
          configForm.addEventListener("input", () => { configForm.dataset.dirty = "true"; });

          const makeField = (id, labelText, value, opts = {}) => {
            const wrap = createDiv("settings-field");
            const fieldLabel = document.createElement("label");
            fieldLabel.className = "settings-label";
            fieldLabel.setAttribute("for", id);
            fieldLabel.textContent = labelText;
            wrap.appendChild(fieldLabel);
            const input = document.createElement("input");
            input.className = "settings-input";
            input.id = id;
            input.type = opts.password ? "password" : "text";
            input.value = value || "";
            if (opts.placeholder) input.placeholder = opts.placeholder;
            if (opts.autocomplete) input.autocomplete = opts.autocomplete;
            wrap.appendChild(input);
            configForm.appendChild(wrap);
            return input;
          };

          let clientIdInput;
          let defaultChannelInput;
          let tenantIdInput;
          let teamsChannelLinkInput;
          let secretInput;
          if (selectedProvider === "slack") {
            clientIdInput = makeField(
              "settings-board-slack-client-id",
              "Client ID",
              cfg.slackClientId,
              { placeholder: "e.g. 1234567890.1234567890" },
            );
            defaultChannelInput = makeField(
              "settings-board-slack-channel",
              "Default channel ID",
              cfg.slackDefaultChannel,
              { placeholder: "e.g. C0123456789" },
            );
            secretInput = makeField(
              "settings-board-slack-secret",
              "Client secret",
              "",
              {
                password: true,
                autocomplete: "new-password",
                placeholder: cfg.slackHasSecret
                  ? "configured — leave blank to keep"
                  : "required for Slack sign-in",
              },
            );
            // The secret is stored securely and never echoed back, so the
            // field intentionally clears after Save. Show an explicit saved
            // state so it is obvious the secret persisted (id used by tests).
            const secretState = createNode(
              "p",
              "settings-help board-secret-state",
              cfg.slackHasSecret
                ? "✓ A client secret is saved (the field stays blank for security)."
                : "No client secret saved yet.",
            );
            secretState.dataset.hasSecret = cfg.slackHasSecret ? "true" : "false";
            configForm.appendChild(secretState);
          } else {
            clientIdInput = makeField(
              "settings-board-teams-client-id",
              "Application (client) ID",
              cfg.teamsClientId,
              { placeholder: "Entra app id" },
            );
            tenantIdInput = makeField(
              "settings-board-teams-tenant-id",
              "Tenant ID",
              cfg.teamsTenantId,
              { placeholder: "tenant id / common / organizations" },
            );
            teamsChannelLinkInput = makeField(
              "settings-board-teams-channel-link",
              "Teams channel link",
              formatTeamsChannelLink(
                cfg.teamsDefaultChannel,
                cfg.teamsTenantId,
              ),
              { placeholder: "https://teams.microsoft.com/l/channel/..." },
            );
            const teamsChannelHelp = createNode(
              "p",
              "settings-help",
              cfg.teamsDefaultChannel
                ? "Saved channel link is shown here. Paste a new channel link to change it."
                : "Paste the link from Teams > Get link to channel. gwt extracts the team and channel IDs when saving.",
            );
            configForm.appendChild(teamsChannelHelp);
          }

          const saveBtn = createNode(
            "button",
            "wizard-button",
            "Save configuration",
          );
          saveBtn.type = "button";
          saveBtn.addEventListener("click", () => {
            if (selectedProvider === "teams") {
              const teamsChannelLinkValue = teamsChannelLinkInput
                ? teamsChannelLinkInput.value.trim()
                : "";
              let nextTeamsDefaultChannel = cfg.teamsDefaultChannel || "";
              if (teamsChannelLinkValue) {
                const parsedTeamsChannel = parseTeamsChannelLink(
                  teamsChannelLinkValue,
                );
                if (
                  !parsedTeamsChannel ||
                  !parsedTeamsChannel.teamId ||
                  !parsedTeamsChannel.channelId
                ) {
                  systemSettingsModel.update(state => ({ ...state,
                    statusMessage: "Paste a valid Teams channel link with groupId and /channel/...",
                    statusKind: "error" }));
                  renderSystemPanelInAllSettingsWindows();
                  return;
                }
                nextTeamsDefaultChannel = composeTeamsDefaultChannel(
                  parsedTeamsChannel.teamId,
                  parsedTeamsChannel.channelId,
                );
              }
              delete configForm.dataset.dirty;
              send({
                kind: "update_board_provider_config",
                provider: selectedProvider,
                client_id: clientIdInput ? clientIdInput.value.trim() : "",
                default_channel: nextTeamsDefaultChannel,
                tenant_id: tenantIdInput ? tenantIdInput.value.trim() : "",
              });
              return;
            }
            const payload = {
              kind: "update_board_provider_config",
              provider: selectedProvider,
              client_id: clientIdInput ? clientIdInput.value.trim() : "",
              default_channel: defaultChannelInput
                ? defaultChannelInput.value.trim()
                : "",
            };
            if (selectedProvider === "slack" && secretInput) {
              // Only send the secret when the user typed one, so an empty box
              // does not clear an already-configured secret.
              if (secretInput.value.length > 0) {
                payload.client_secret = secretInput.value;
              }
            }
            delete configForm.dataset.dirty;
            send(payload);
          });
          configForm.appendChild(saveBtn);
          boardSection.appendChild(configForm);

          // SPEC-2963 FR-005: fixed OAuth callback port. The redirect_uri must
          // exactly match a URL registered in the provider app; gwt binds this
          // loopback port so sign-in works regardless of the (ephemeral) GUI
          // server port. Editable so a busy 8765 can be changed.
          const oauthPort = Number(cfg.oauthRedirectPort) || 8765;
          const oauthForm = createDiv("settings-section board-oauth-port-form");
          const portField = createDiv("settings-field");
          const portLabel = document.createElement("label");
          portLabel.className = "settings-label";
          portLabel.setAttribute("for", "settings-board-oauth-port");
          portLabel.textContent = "OAuth callback port";
          portField.appendChild(portLabel);
          const portInput = document.createElement("input");
          portInput.className = "settings-input";
          portInput.id = "settings-board-oauth-port";
          portInput.type = "number";
          portInput.min = "1";
          portInput.max = "65535";
          portInput.value = String(oauthPort);
          portField.appendChild(portInput);
          oauthForm.appendChild(portField);

          const redirectHint = createNode(
            "p",
            "settings-help board-oauth-redirect-hint",
            "",
          );
          const renderRedirectHint = () => {
            const p = Number(portInput.value) || oauthPort;
            redirectHint.textContent =
              "Register this exact Redirect URL in the Slack/Teams app: " +
              `http://127.0.0.1:${p}/oauth/callback`;
          };
          renderRedirectHint();
          portInput.addEventListener("input", renderRedirectHint);
          portInput.addEventListener("input", () => { oauthForm.dataset.dirty = "true"; });
          oauthForm.appendChild(redirectHint);

          const savePortBtn = createNode("button", "wizard-button", "Save port");
          savePortBtn.type = "button";
          savePortBtn.addEventListener("click", () => {
            const next = Number(portInput.value);
            delete oauthForm.dataset.dirty;
            send({
              kind: "update_board_oauth_port",
              port: Number.isFinite(next) && next > 0 ? Math.floor(next) : 0,
            });
          });
          oauthForm.appendChild(savePortBtn);
          boardSection.appendChild(oauthForm);

          const auth = state.boardAuth || { slack: false, teams: false };
          const signedIn = auth[selectedProvider] === true;
          const authRow = createDiv("settings-section board-auth-row");
          const statusText = createNode(
            "span",
            "board-auth-status",
            signedIn
              ? `Signed in to ${selectedProvider}`
              : `Not signed in to ${selectedProvider}`,
          );
          statusText.dataset.signedIn = signedIn ? "true" : "false";
          authRow.appendChild(statusText);

          const signInBtn = createNode(
            "button",
            "wizard-button",
            signedIn ? "Re-sign in" : "Sign in",
          );
          signInBtn.type = "button";
          signInBtn.addEventListener("click", () => {
            send({ kind: "board_provider_sign_in", provider: selectedProvider });
          });
          authRow.appendChild(signInBtn);

          if (signedIn) {
            const signOutBtn = createNode("button", "text-button", "Sign out");
            signOutBtn.type = "button";
            signOutBtn.addEventListener("click", () => {
              send({ kind: "board_provider_sign_out", provider: selectedProvider });
            });
            authRow.appendChild(signOutBtn);
          }

          const refreshBtn = createNode("button", "text-button", "Refresh");
          refreshBtn.type = "button";
          refreshBtn.addEventListener("click", () => {
            send({ kind: "get_board_auth_status" });
          });
          authRow.appendChild(refreshBtn);
          boardSection.appendChild(authRow);

          if (state.boardAuthMessage) {
            boardSection.appendChild(
              createNode("p", "settings-help", state.boardAuthMessage),
            );
          }
        }

        const autostartSection = createDiv("settings-section");
        const autostartLabel = document.createElement("label");
        autostartLabel.className = "settings-checkbox-label";
        autostartLabel.setAttribute("for", "settings-system-autostart");

        const autostartCheckbox = document.createElement("input");
        autostartCheckbox.type = "checkbox";
        autostartCheckbox.className = "settings-checkbox";
        autostartCheckbox.id = "settings-system-autostart";
        syncAutostartCheckbox(autostartCheckbox, state);
        autostartCheckbox.addEventListener("change", (e) => {
          const next = e.target.checked === true;
          systemSettingsModel.update(state => ({ ...state,
            autostartPreviousEnabled: state.autostartEnabled === true,
            autostartEnabled: next, autostartPending: true,
            autostartStatusMessage: "Saving…", autostartStatusKind: "info",
          }));
          send({ kind: "update_autostart", enabled: next });
        });

        const autostartText = document.createElement("span");
        autostartText.textContent = "Launch GWT at login";
        autostartLabel.appendChild(autostartCheckbox);
        autostartLabel.appendChild(autostartText);
        autostartSection.appendChild(autostartLabel);

        const autostartHelp = document.createElement("p");
        autostartHelp.className = "settings-help";
        autostartHelp.textContent =
          "Starts GWT in the menu bar when you log in. The browser does not open automatically.";
        autostartSection.appendChild(autostartHelp);

        if (state.autostartLoaded) {
          const autostartDetail = document.createElement("p");
          autostartDetail.className = "settings-help";
          const mechanism = state.autostartMechanism || "Unknown";
          const installPath = state.autostartInstallPath || "";
          autostartDetail.textContent = installPath
            ? `Autostart: ${mechanism} · ${installPath}`
            : `Autostart: ${mechanism}`;
          autostartSection.appendChild(autostartDetail);
        }

        const autostartStatus = document.createElement("p");
        autostartStatus.className = "settings-status";
        autostartStatus.dataset.role = "autostart-settings-status";
        autostartStatus.setAttribute("role", "status");
        autostartStatus.setAttribute("aria-live", "polite");
        renderAutostartStatus(autostartStatus, state);
        autostartSection.appendChild(autostartStatus);

        const status = document.createElement("p");
        status.className = "settings-status";
        status.dataset.role = "system-settings-status";

        panel.appendChild(section);
        panel.appendChild(worksSection);
        panel.appendChild(trustSection);
        panel.appendChild(resourceSection);
        panel.appendChild(boardSection);
        panel.appendChild(autostartSection);
        panel.appendChild(status);
        scopeSettingsControlIds(panel);
        renderSystemPanelStatus(panel, state);
        renderedSystemPanels.set(panel, state);
      }

      function renderSystemPanelStatus(panel, state = systemSettingsModel.read()) {
        const status = panel.querySelector(
          "[data-role='system-settings-status']",
        );
        if (!status) return;
        status.textContent = state.statusMessage || "";
        if (state.statusKind) {
          status.dataset.kind = state.statusKind;
        } else {
          delete status.dataset.kind;
        }
      }

      function renderSystemPanelInAllSettingsWindows(state = systemSettingsModel.read(), skipAlreadyRendered = false) {
        // State commits immediately; only destructive DOM swaps wait for a
        // native select/input interaction to finish. Flush reads the latest version.
        let deferred;
        for (const body of Array.from(settingsWindowBodies)) {
          if (!body.isConnected) {
            disposeSettingsBody(body);
            continue;
          }
          const panel = body.querySelector("[data-system-settings-content]");
          if (panel && (!skipAlreadyRendered || renderedSystemPanels.get(panel) !== state)) {
            deferred ??= systemSettingsInteractionGuard.defer(true);
            if (deferred) renderSystemPanelStatus(panel, state);
            else renderSystemPanel(panel, state);
          }
        }
      }

      function renderCustomAgentStatus(scroll, state) {
        let section = scroll.querySelector('[data-role="custom-agent-status"]');
        if (!state.statusMessage) {
          section?.remove();
          return;
        }
        if (!section) {
          section = createDiv("mock-section");
          section.dataset.role = "custom-agent-status";
          const label = createDiv("mock-label");
          label.textContent = "Status";
          section.appendChild(label);
          const row = createDiv("mock-row");
          row.appendChild(document.createElement("span"));
          section.appendChild(row);
          scroll.insertBefore(section, scroll.children[1] || null);
        }
        section.querySelector(".mock-label").style.color = state.statusKind === "error"
          ? "var(--color-state-blocked)" : state.statusKind === "success"
            ? "var(--color-state-success)" : "var(--color-text-muted)";
        section.querySelector("span").textContent = state.statusMessage;
      }

      function renderSettingsAgentList(state = customAgentsModel.read()) {
        for (const body of Array.from(settingsWindowBodies)) {
          if (!body.isConnected) {
            disposeSettingsBody(body);
            continue;
          }
          const scroll = body.querySelector("[data-role='settings-scroll']");
          if (!scroll) continue;
          const editor = scroll.querySelector('[data-role="custom-agent-env-editor"]');
          if (editor?.dataset.agentId === editingCustomAgentId &&
              state.catalog.agents.some(agent => agent.id === editingCustomAgentId)) {
            // Keep the live draft and focus while the canonical catalog advances.
            renderCustomAgentStatus(scroll, state);
            continue;
          }
          while (scroll.firstChild) scroll.removeChild(scroll.firstChild);

          const addBtn = document.createElement("button");
          addBtn.className = "wizard-button";
          addBtn.style.margin = "8px 0";
          // SPEC-1921 Phase 63H / T326: the legacy
          // `+ Add Claude Code (OpenAI-compat backend)` button now points
          // users at the new `Agent Backends` tab. The underlying
          // `add_custom_agent_from_preset` dispatch is preserved for
          // existing callers (Phase 52 contract), but the entry point
          // visible in Custom Agents redirects to the proper surface so
          // External CLI rows and Backend Override profiles never get
          // conflated again.
          addBtn.textContent = "＋ Add Claude Code backend (moved to Agent Backends)";
          addBtn.addEventListener("click", (e) => {
            e.stopPropagation();
            // Switch the Settings window to the Agent Backends tab.
            const body = scroll.closest(".settings-body")?.parentElement;
            if (body) switchSettingsTab(body, "agent-backends");
            setSettingsStatus(
              "Backend Override moved to Agent Backends. Add your Claude Code / Codex backend there.",
              "success",
            );
          });
          scroll.appendChild(addBtn);
          renderCustomAgentStatus(scroll, state);

          if (state.catalog.loading && state.catalog.agents.length === 0) {
            const section = createDiv("mock-section");
            const row = createDiv("mock-row");
            const text = document.createElement("span");
            text.textContent = "Loading custom agents…";
            row.appendChild(text);
            section.appendChild(row);
            scroll.appendChild(section);
            continue;
          }

          if (state.catalog.agents.length === 0) {
            const section = createDiv("mock-section");
            const row = createDiv("mock-row");
            const text = document.createElement("span");
            text.textContent = "No custom agents configured yet.";
            row.appendChild(text);
            section.appendChild(row);
            scroll.appendChild(section);
            continue;
          }

          for (const agent of state.catalog.agents) {
            const section = createDiv("mock-section");
            const label = createDiv("mock-label");
            label.textContent = agent.display_name || agent.id;
            section.appendChild(label);
            const row = createDiv("mock-row");
            const text = document.createElement("span");
            const envCount = Object.keys(agent.env || {}).length;
            const baseUrl =
              agent.env && agent.env.ANTHROPIC_BASE_URL
                ? ` · ${agent.env.ANTHROPIC_BASE_URL}`
                : "";
            text.textContent = `${agent.id} · ${agent.command} · ${envCount} env entries${baseUrl}`;
            row.appendChild(text);
            const delBtn = document.createElement("button");
            delBtn.className = "icon-button";
            delBtn.setAttribute("aria-label", "Delete agent");
            delBtn.textContent = "×";
            delBtn.addEventListener("click", (e) => {
              e.stopPropagation();
              if (window.confirm(`Delete custom agent "${agent.id}"?`)) {
                send({ kind: "delete_custom_agent", agent_id: agent.id });
              }
            });
            const editBtn = document.createElement("button");
            editBtn.className = "icon-button";
            editBtn.setAttribute("aria-label", "Edit agent environment");
            editBtn.title = "Edit environment";
            editBtn.textContent = "✎";
            editBtn.addEventListener("click", (e) => {
              e.stopPropagation();
              editingCustomAgentId =
                editingCustomAgentId === agent.id ? null : agent.id;
              renderSettingsAgentList();
            });
            row.appendChild(editBtn);
            row.appendChild(delBtn);
            section.appendChild(row);
            if (editingCustomAgentId === agent.id) {
              const editor = renderCustomAgentEnvEditor({
                document,
                agent,
                onSave: (draftAgent) => {
                  const currentAgent = customAgentsModel.read().catalog.agents.find(entry => entry.id === draftAgent.id);
                  editingCustomAgentId = null;
                  if (!currentAgent) {
                    setSettingsStatus("Custom agent is no longer available.", "error");
                    renderSettingsAgentList();
                    return;
                  }
                  const updatedAgent = { ...currentAgent, env: draftAgent.env };
                  setSettingsStatus("Saving custom agent…", "info");
                  renderSettingsAgentList();
                  send({ kind: "update_custom_agent", agent: updatedAgent });
                },
                onCancel: () => {
                  editingCustomAgentId = null;
                  renderSettingsAgentList();
                },
              });
              section.appendChild(editor);
            }
            scroll.appendChild(section);
          }
        }
        // Local edits can render this snapshot before its scheduled frame.
        renderedCustomAgentsState = state;
      }


      function setSettingsStatus(message, kind) {
        customAgentsModel.update(state => ({
          ...state, statusMessage: message, statusKind: kind,
        }));
      }

      function applyAgentBackendsReceiveEvent(event) {
        const key = event.agent;
        if (event.kind === "agent_backend_list" && key) {
          agentBackendsModel.update(state => ({ ...state,
            backends: { ...state.backends, [key]: event.backends || [] }, loadingAgent: null,
          }));
        } else if (event.kind === "agent_backend_saved" && key && event.profile) {
          agentBackendsModel.update(state => {
            const profiles = [...(state.backends[key] || [])];
            const index = profiles.findIndex(profile => profile.id === event.profile.id);
            if (index >= 0) profiles[index] = event.profile;
            else profiles.push(event.profile);
            return { ...state, backends: { ...state.backends, [key]: profiles } };
          });
          setSettingsStatus(`Saved backend "${event.profile.id}" for ${key}.`, "success");
        } else if (event.kind === "agent_backend_deleted" && key && event.id) {
          agentBackendsModel.update(state => ({ ...state, backends: { ...state.backends,
            [key]: (state.backends[key] || []).filter(profile => profile.id !== event.id),
          } }));
          setSettingsStatus(`Deleted backend "${event.id}" for ${key}.`, "success");
        } else if (event.kind === "agent_backend_error") {
          setSettingsStatus(event.message || "Agent backend error.", "error");
        }
      }

      function applyCustomAgentsReceiveEvent(event) {
        if (event.kind === "custom_agent_deleted" && editingCustomAgentId === event.agent_id) {
          editingCustomAgentId = null;
        }
        customAgentsModel.update(state => {
          switch (event.kind) {
            case "custom_agent_list":
              return { ...state, catalog: { agents: event.agents || [], loading: false, loaded: true } };
            case "custom_agent_saved": {
              const agents = [...state.catalog.agents];
              if (event.agent) {
                const index = agents.findIndex(agent => agent.id === event.agent.id);
                if (index >= 0) agents[index] = event.agent;
                else agents.push(event.agent);
              }
              return { ...state, catalog: { ...state.catalog, agents, loading: false },
                statusMessage: `Saved custom agent "${event.agent ? event.agent.id : "?"}".`, statusKind: "success" };
            }
            case "custom_agent_deleted":
              return { ...state, catalog: { ...state.catalog,
                  agents: state.catalog.agents.filter(agent => agent.id !== event.agent_id) },
                statusMessage: `Deleted custom agent "${event.agent_id}".`, statusKind: "success" };
            case "custom_agent_error":
              return { ...state, catalog: { ...state.catalog, loading: false, loaded: true },
                statusMessage: `Error [${event.code}]: ${event.message}`, statusKind: "error" };
            case "backend_connection_result":
              return { ...state, statusMessage: `/v1/models returned ${event.models.length} model(s).`, statusKind: "success" };
            default: return state;
          }
        });
      }

      return {
        hookDoctorModel,
        applyHookDoctorEvent,
        applyGlobalUpdateSettings,
        applyUpdateApplyFailure,
        applyIssueSettingsStatus,
        applySettingsRepositoryLabels,
        applySettingsLabelsFailure,
        applyExecutionEnvironments,
        applyExecutionEnvironmentError,
        applyIssueMonitorProfiles,
        refreshProfilesAfterRoster,
        applyIssueMonitorProfilesError,
        customAgentsModel,
        supportedAgentsModel,
        agentBackendsModel,
        applyAgentBackendsReceiveEvent,
        systemSettingsModel,
        systemSettingsInteractionGuard,
        applySystemSettingsEvent,
        applyBoardAuthStatus,
        applyAutostartStatus,
        applyAutostartError,
        applyCustomAgentsReceiveEvent,
        applySupportedAgentList,
        applySupportedAgentMaintenance,
        requestSupportedAgentRefresh,
        resyncHookDoctor,
        resyncSettings,
        renderSettingsWindow,
        disposeSettingsBody,
        renderSettingsAgentList,
        renderAgentBackendsPanel,
        renderAgentBackendsPanelInAllSettingsWindows,
        renderSystemPanelInAllSettingsWindows,
        renderIndexPanelInAllSettingsWindows,
        requestFullIndexStatusRefresh,
        setSettingsStatus,
      };
}
