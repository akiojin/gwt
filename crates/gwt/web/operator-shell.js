// SPEC-2356 — Operator Design System: chrome shell wiring.
// Imports the small theme/hotkey modules and assembles the project bar
// theme toggle, the hotkey reference and the state of the status strip.

import { decisionWaitsView, monitorPresentation, needYou } from "./project-page-metadata.js";
import { createThemeManager, createBrowserEnv } from "./theme-manager.js";
import { createHotkeyManager } from "./hotkey.js";
import { mountIsland, setDocumentTheme } from "./react/islands.js";
import { installShortcuts } from "./shortcuts.js";
import { wireThemeToggle as wireSegmentedThemeToggle } from "./theme-toggle.js";
import { formatElapsed } from "./time-format.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

const sentences = parts => parts.filter(Boolean).reduce((all, part) => say`${all}. ${part}`);

export function initOperatorShell(deps = {}) {
  const doc = deps.document ?? document;
  const win = deps.window ?? window;
  // Ends when a page of another kind takes over.
  const { signal } = deps;

  const markDegraded = (label, error) => {
    try { console.warn(`operator shell ${label} failed`, error); } catch { /* no-op */ }
  };

  const themeManager = deps.themeManager ?? createThemeManagerSafe(doc, win, markDegraded, signal);
  const hotkey = deps.hotkey ?? createHotkeyManager();

  let toggleHotkeys = () => {};
  safeWire("theme toggle", () => wireThemeToggle({ doc, themeManager }), markDegraded);
  safeWire("legacy chrome keys", () => removeLegacyChromeKeys(win), markDegraded);
  safeWire("shortcuts", () => {
    toggleHotkeys = installShortcuts({ document: doc, signal, container: doc.getElementById("op-hotkeys"), hotkey, run: id => runCommand(doc, id) });
  }, markDegraded);

  return { themeManager, hotkey, toggleHotkeys };
}

function safeWire(label, fn, onError) {
  try {
    fn();
  } catch (error) {
    onError(label, error);
  }
}

function createThemeManagerSafe(doc, win, onError, signal) {
  try {
    return createThemeManager(createBrowserEnv(doc, win), { signal });
  } catch (error) {
    onError("theme manager", error);
    setDocumentTheme(doc, "dark");
    return createFallbackThemeManager();
  }
}

function createFallbackThemeManager() {
  return {
    getPreference() { return "auto"; },
    getEffective() { return "dark"; },
    setTheme() {},
    subscribe() { return () => {}; },
  };
}

// ------------------------------------------------------------
// Legacy chrome key migration (SPEC-2356 Phase 9, kept in the rail era)
// ------------------------------------------------------------
// The rail is grid-docked and always visible; the hover-reveal machinery and
// the rail update badge are gone (the Update CTA floats fixed bottom-right —
// user verification 2026-06-12). Only the one-shot localStorage migration
// survives so legacy keys keep getting cleaned up.

function removeLegacyChromeKeys(win) {
  const storage = safeLocalStorage(win);
  if (!storage) return;
  try { storage.removeItem("gwt:ui:sidebar-collapsed"); } catch { /* no-op */ }
  try { storage.removeItem("gwt:ui:window-controls"); } catch { /* no-op */ }
}

function safeLocalStorage(win) {
  try { return win.localStorage ?? null; } catch { return null; }
}

// ------------------------------------------------------------
// Theme toggle (Project Bar) — segmented radiogroup
// ------------------------------------------------------------
// SPEC-2356 FR-024: AUTO / DARK / LIGHT are exposed as a parallel radiogroup
// so AUTO is reachable from any state in a single click. Implementation lives
// in `/theme-toggle.js` so it is unit-testable under Node.

function wireThemeToggle(opts) {
  wireSegmentedThemeToggle(opts);
}

// ------------------------------------------------------------
// Status Strip
// ------------------------------------------------------------
// What the strip shows. Each source is watched per display frame, so a burst of
// messages draws once.

const NO_OWNER = { known: false, state: undefined, label: say`Connecting`, detail: "", canRestart: false, restarting: false, asking: false };

export function mountStatusStrip({ document: doc, view = doc.defaultView, onFocusWindow, sendRestart } = {}) {
  const container = doc.getElementById("app-foot-strip");
  const store = createUiStateStore({ connected: true, counts: telemetryCountsView({}, "—"), stuck: "",
    monitor: schedulerView(), health: { ...runtimeHealthView({ state: "warming" }), summary: null }, owner: NO_OWNER });
  const set = change => store.update(state => ({ ...state, ...change }));
  let sort = RUNTIME_HEALTH_DEFAULT_SORT, snapshot = null, owner = null;
  const drawHealth = () => { if (snapshot) set({ health: runtimeHealthView(snapshot, sort) }); };
  const island = mountIsland("status-strip", container, { store, view, url: view.location?.origin ?? "", onFocusWindow, formatElapsed,
    onOpenTasks: () => runCommand(doc, "open-tasks"),
    onOpenAutoRun: () => runCommand(doc, "open-issue-monitor"),
    onSort: mode => { sort = mode; drawHealth(); },
    onAskRestart: () => owner?.ask(), onCancelRestart: () => owner?.cancel(), onConfirmRestart: () => owner?.confirm() });
  const watches = [];
  const watch = stop => { watches.push(stop); return stop; };
  return {
    setConnected: connected => set({ connected }),
    applyTelemetryCounts: counts => store.update(state => ({ ...state, counts: telemetryCountsView(counts, state.counts.branches) })),
    // SPEC #5016 AC-HS1/HS2: the derived operator summary owns the stuck
    // summary, the "Run automatically" status, its counts and the combined attention.
    watchSummary(model) {
      const stuck = model.subscribeFrame(state => state?.stuck ?? "", value => set({ stuck: value }));
      let selected, selectedKey;
      const monitor = model.subscribeFrame(state => {
        const next = schedulerView({ status: state.autoRun, projectStatus: state.projectStatus, attention: state.awaitingDecision?.summary ?? "",
          counts: { queue: state.queued ?? 0, active: state.active ?? 0, maxActive: state.maxActive ?? 1 } });
        // Only what the strip shows may ask for a frame.
        const key = JSON.stringify(next);
        if (selectedKey !== key) { selectedKey = key; selected = next; }
        return selected;
      }, value => set({ monitor: value }));
      return watch(() => { stuck(); monitor(); });
    },
    watchRuntimeHealth: model => watch(model.subscribeFrame(state => state, state => {
      if (state) { snapshot = state; drawHealth(); }
    })),
    watchOwnerHealth(model) {
      owner = createOwnerRestart({ model, sendRestart, read: () => store.read().owner, set: value => set({ owner: value }) });
      return watch(owner.stop);
    },
    dispose() { for (const stop of watches.splice(0)) stop(); island.unmount(); store.dispose(); },
  };
}

function telemetryCountsView(counts, branches) {
  const running = Number(counts.running ?? 0);
  // Issue #3884 AC-3: the running agents that are inline terminals in the Issue
  // window, so "Running 6" next to an empty Agents view explains itself.
  const inline = Math.max(0, Number(counts.running_inline ?? 0));
  // SPEC #5016 AC-HS1: the server's BLOCK count, the agents that need someone.
  const waiting = Number(counts.waiting ?? 0), idle = Number(counts.idle ?? 0), error = Number(counts.error ?? 0);
  const works = "branches" in counts ? counts.branches ?? "—" : branches;
  return {
    running, waiting, idle, error, branches: works,
    // What the numbers mean, for the button that holds them.
    label: sentences([say`Open Tasks`, inline
      ? say`In this project: ${running} running (${inline} shown inside Tasks), ${needYou(waiting)}, ${error} with errors, ${idle} idle`
      : say`In this project: ${running} running, ${needYou(waiting)}, ${error} with errors, ${idle} idle`,
    works !== "—" && say`Work: ${works}`]),
    runningNote: inline && inline <= running ? say`${inline} of ${running} running agents are shown inside Tasks` : "",
  };
}

function schedulerView({ status = {}, projectStatus, attention = "", counts = { queue: 0, active: 0, maxActive: 1 } } = {}) {
  const view = schedulerStatusStripView(status, counts, projectStatus);
  const detail = projectStatus?.detail;
  const read = view.needsHuman == null ? "" : say`Needs attention: ${view.needsHuman}`;
  const waiting = attention || (status.enabled === false ? "" : read);
  // That nobody waits is in the title: it takes no room in the bar.
  // While nothing starts by itself, nobody goes on with these: they are on the Tasks screen.
  const needsHuman = view.needsHuman && status.enabled !== false ? read : "";
  const waits = decisionWaitsView(status.decision_waits, projectStatus?.kind, { enabled: status.enabled });
  return {
    state: view.state, value: view.value, alert: view.alert || Boolean(waits?.stopped), needsHuman, waits,
    label: sentences([say`Open Tasks: ${view.value}`, detail, waiting, waits?.text]),
    // Issue #8516: say what this is; the full value stays here when the strip ellipsizes it.
    title: [say`Open Tasks`, view.title, detail, waiting, waits?.text, say`While it is on, tasks start in the PM's order as places open.`].filter(Boolean).join(" | "),
  };
}

function schedulerStatusStripView(status, counts, projectStatus) {
  const { state, label, quotaHold, monitorState = state } = projectStatus ?? monitorPresentation(status);
  const { queue, active, maxActive } = counts;
  const needsHuman = status.needs_human_count ?? null;

  if (state === "disabled") {
    return {
      state,
      value: label,
      needsHuman,
      title: say`Run automatically: ${label}`,
      alert: false,
    };
  }

  const value = say`${label} · ${queue} queued · ${active} of ${maxActive} active`;
  const lastError = typeof status.last_error === "string" ? status.last_error.trim() : "";
  const quotaHoldDetail = monitorState === "quota_hold"
    ? say`Provider ${quotaHold.provider} | Reset ${quotaHold.reset_at}`
    : "";
  const detail = [quotaHoldDetail, said(lastError)].filter(Boolean).join(" | ");
  return {
    state,
    value,
    needsHuman,
    title: detail ? say`Run automatically: ${value} | ${detail}` : say`Run automatically: ${value}`,
    alert: monitorState === "error" || monitorState === "auth_required",
  };
}

// ------------------------------------------------------------
// Runtime health cell (SPEC-3107)
// ------------------------------------------------------------

const RUNTIME_HEALTH_SCROLL_PROCESS_THRESHOLD = 10;
const RUNTIME_HEALTH_DEFAULT_SORT = "load";
const RUNTIME_HEALTH_SORT_MODES = [
  { mode: "load", label: say`Load` },
  { mode: "cpu", label: "CPU" },
  { mode: "mem", label: say`Mem` },
];
const RUNTIME_HEALTH_LOAD_CPU_UNIT = 20;
const RUNTIME_HEALTH_LOAD_MEMORY_UNIT = 512 * 1024 * 1024;
const RUNTIME_HEALTH_CPU_UNITS =
  say`Aggregate CPU is logical-core-normalized host share (0–100%); process rows use 1 core = 100%.`;

function runtimeHealthView(snapshot, sort = RUNTIME_HEALTH_DEFAULT_SORT) {
  const queue = snapshot.queue || {};
  const state = runtimeHealthState(snapshot.state);
  const cpu = formatRuntimeAggregateCpu(snapshot.cpu_percent), memory = formatRuntimeMemory(snapshot.memory_bytes, true);
  const level = runtimeHealthStateLabel(state, true);
  const usage = [cpu !== "--" && `CPU ${cpu}`, memory !== "--" && say`Memory ${memory}`].filter(Boolean).join(" · ");
  const reading = [level, usage].filter(Boolean).join(" · ");
  const raw = Array.isArray(snapshot.processes) ? snapshot.processes : [];
  const processes = runtimeHealthDisplayProcesses(raw, sort);
  return {
    state, level, usage, sort,
    label: say`Runtime performance ${reading}. ${RUNTIME_HEALTH_CPU_UNITS}`,
    title: runtimeHealthTitle(reading, snapshot, queue),
    summary: [
      [say`State`, runtimeHealthStateLabel(state)], ["CPU", cpu], [say`Memory`, formatRuntimeMemory(snapshot.memory_bytes)],
      [say`Processes`, `${Number(snapshot.process_count) || 0}/${Number(snapshot.runner_count) || 0}`],
    ],
    units: RUNTIME_HEALTH_CPU_UNITS,
    queue: [
      [say`clients`, Number(queue.client_count) || 0], [say`queued`, Number(queue.queued_entries) || 0],
      [say`dirty`, Number(queue.dirty_panes) || 0], [say`dropped`, signedDelta(queue.dropped_lossy_delta)],
    ],
    sorts: RUNTIME_HEALTH_SORT_MODES,
    scroll: processes.length > RUNTIME_HEALTH_SCROLL_PROCESS_THRESHOLD,
    processes: processes.map((process, index) => {
      const share = Number(process.cpu_percent);
      return {
        key: `${process.pid ?? "none"}:${index}`, role: process.role || "process",
        name: runtimeHealthProcessNameLabel(process), pid: runtimeHealthProcessPidLabel(process),
        cpu: formatRuntimeCpu(process.cpu_percent), memory: formatRuntimeMemory(process.memory_bytes),
        heat: runtimeHealthProcessHeat(process.cpu_percent), agent: runtimeHealthProcessLooksLikeAgent(process),
        share: Number.isFinite(share) ? Math.max(0, Math.min(share, 100)) : null,
        windowId: runtimeHealthFocusWindowId(process),
      };
    }),
    note: runtimeHealthProcessSummary(processes, raw, sort),
  };
}

function runtimeHealthState(state) {
  return ["warming", "ok", "warn", "hot"].includes(state) ? state : "ok";
}

function runtimeHealthStateLabel(state, expanded = false) {
  switch (runtimeHealthState(state)) {
    case "hot":
      return say`High`;
    case "warn":
      return say`Elevated`;
    case "warming":
      return expanded ? say`Warming up` : say`Warming`;
    default:
      return expanded ? say`Normal` : "OK";
  }
}

function formatRuntimeCpu(cpu) {
  if (typeof cpu !== "number" || !Number.isFinite(cpu)) return "--";
  return `${Math.round(cpu)}%`;
}

function formatRuntimeAggregateCpu(cpu) {
  if (typeof cpu !== "number" || !Number.isFinite(cpu)) return "--";
  return formatRuntimeCpu(Math.min(100, Math.max(0, cpu)));
}

function formatRuntimeMemory(bytes, expanded = false) {
  const value = Number(bytes) || 0;
  if (value <= 0) return "--";
  const mib = value / (1024 * 1024);
  if (mib < 1024) return `${Math.round(mib)}${expanded ? " MiB" : "M"}`;
  return `${(mib / 1024).toFixed(1)}${expanded ? " GiB" : "G"}`;
}

function signedDelta(value) {
  const delta = Number(value) || 0;
  return delta > 0 ? `+${delta}` : String(delta);
}

function runtimeHealthTitle(reading, snapshot, queue) {
  return [
    reading,
    RUNTIME_HEALTH_CPU_UNITS,
    say`State: ${runtimeHealthStateLabel(snapshot.state)}`,
    say`Processes: ${Number(snapshot.process_count) || 0}`,
    say`Runners: ${Number(snapshot.runner_count) || 0}`,
    say`Queued events: ${Number(queue.queued_entries) || 0}`,
    say`Dropped events: ${signedDelta(queue.dropped_lossy_delta)}`,
  ].join(" | ");
}

function runtimeHealthFocusWindowId(process) {
  return typeof process?.focus_window_id === "string" && process.focus_window_id.trim()
    ? process.focus_window_id
    : null;
}

function runtimeHealthProcessHeat(cpu) {
  const value = Number(cpu);
  if (!Number.isFinite(value)) return "unknown";
  if (value >= 20) return "hot";
  if (value >= 5) return "warm";
  return "idle";
}

function runtimeHealthProcessLooksLikeAgent(process) {
  return ["agent", "codex", "claude", "docker"].includes(String(process?.role || ""));
}

function runtimeHealthDisplayProcesses(processes, sortMode = RUNTIME_HEALTH_DEFAULT_SORT) {
  if (!Array.isArray(processes) || processes.length === 0) return [];

  const byPid = new Map();
  for (const process of processes) {
    const pid = Number(process?.pid);
    if (Number.isFinite(pid)) byPid.set(pid, process);
  }

  const groups = new Map();
  const standalone = [];
  for (const process of processes) {
    if (!runtimeHealthProcessShouldGroup(process)) {
      standalone.push(process);
      continue;
    }
    const rootPid = runtimeHealthProcessGroupRootPid(process, byPid);
    if (!groups.has(rootPid)) groups.set(rootPid, []);
    groups.get(rootPid).push(process);
  }

  const display = [...standalone];
  for (const group of groups.values()) {
    display.push(runtimeHealthProcessGroupView(group));
  }
  display.sort((left, right) =>
    compareRuntimeHealthProcesses(left, right, runtimeHealthSortMode(sortMode)),
  );
  return display;
}

function runtimeHealthProcessShouldGroup(process) {
  return ["codex", "claude", "docker"].includes(String(process?.role || ""));
}

function runtimeHealthProcessGroupRootPid(process, byPid) {
  const role = String(process?.role || "");
  let current = process;
  const seen = new Set();
  while (current && !seen.has(Number(current.pid))) {
    seen.add(Number(current.pid));
    const parent = byPid.get(Number(current.parent_pid));
    if (!parent || String(parent.role || "") !== role) break;
    current = parent;
  }
  return Number(current?.pid ?? process?.pid);
}

function runtimeHealthProcessGroupView(group) {
  if (group.length <= 1) return group[0];
  const primary = [...group].sort(compareRuntimeHealthGroupPrimary)[0] || group[0];
  const cpuValues = group
    .map((process) => Number(process.cpu_percent))
    .filter((value) => Number.isFinite(value));
  const memoryValues = group
    .map((process) => Number(process.memory_bytes))
    .filter((value) => Number.isFinite(value));
  const memoryBytes =
    memoryValues.length > 0 ? memoryValues.reduce((sum, value) => sum + value, 0) : null;
  const focusWindowId =
    runtimeHealthFocusWindowId(primary) ||
    group.map(runtimeHealthFocusWindowId).find((windowId) => windowId) ||
    null;

  return {
    ...primary,
    name: runtimeHealthProcessRoleLabel(primary),
    cpu_percent:
      cpuValues.length > 0 ? cpuValues.reduce((sum, value) => sum + value, 0) : null,
    memory_bytes: memoryBytes,
    focus_window_id: focusWindowId,
    process_count: group.length,
  };
}

function compareRuntimeHealthGroupPrimary(left, right) {
  const cpuCompare =
    runtimeHealthNumeric(right.cpu_percent) - runtimeHealthNumeric(left.cpu_percent);
  if (cpuCompare !== 0) return cpuCompare;
  const memoryCompare =
    runtimeHealthNumeric(right.memory_bytes) - runtimeHealthNumeric(left.memory_bytes);
  if (memoryCompare !== 0) return memoryCompare;
  const wrapperCompare = runtimeHealthWrapperRank(left) - runtimeHealthWrapperRank(right);
  if (wrapperCompare !== 0) return wrapperCompare;
  return runtimeHealthNumeric(left.pid) - runtimeHealthNumeric(right.pid);
}

function compareRuntimeHealthProcesses(left, right, sortMode = RUNTIME_HEALTH_DEFAULT_SORT) {
  if (sortMode === "load") {
    const loadCompare = runtimeHealthProcessLoadScore(right) - runtimeHealthProcessLoadScore(left);
    if (loadCompare !== 0) return loadCompare;
  }
  if (sortMode === "mem") {
    const memoryCompare =
      runtimeHealthNumeric(right.memory_bytes) - runtimeHealthNumeric(left.memory_bytes);
    if (memoryCompare !== 0) return memoryCompare;
  }
  const cpuCompare =
    runtimeHealthNumeric(right.cpu_percent) - runtimeHealthNumeric(left.cpu_percent);
  if (cpuCompare !== 0) return cpuCompare;
  const memoryCompare =
    runtimeHealthNumeric(right.memory_bytes) - runtimeHealthNumeric(left.memory_bytes);
  if (memoryCompare !== 0) return memoryCompare;
  return runtimeHealthNumeric(left.pid) - runtimeHealthNumeric(right.pid);
}

function runtimeHealthWrapperRank(process) {
  const name = String(process?.name || "").toLowerCase();
  return name === "node" || name.startsWith("npm") || name.startsWith("npx") ? 1 : 0;
}

function runtimeHealthNumeric(value) {
  const number = Number(value);
  return Number.isFinite(number) ? number : 0;
}

function runtimeHealthProcessLoadScore(process) {
  return Math.max(
    runtimeHealthNumeric(process?.cpu_percent) / RUNTIME_HEALTH_LOAD_CPU_UNIT,
    runtimeHealthNumeric(process?.memory_bytes) / RUNTIME_HEALTH_LOAD_MEMORY_UNIT,
  );
}

function runtimeHealthSortMode(mode) {
  return RUNTIME_HEALTH_SORT_MODES.some((candidate) => candidate.mode === mode)
    ? mode
    : RUNTIME_HEALTH_DEFAULT_SORT;
}

function runtimeHealthSortLabel(mode) {
  const normalized = runtimeHealthSortMode(mode);
  return (
    RUNTIME_HEALTH_SORT_MODES.find((candidate) => candidate.mode === normalized)?.label || say`Load`
  );
}

function runtimeHealthProcessRoleLabel(process) {
  const role = String(process?.role || "").trim();
  return role || "process";
}

function runtimeHealthProcessNameLabel(process) {
  const name = process?.name || say`unknown`;
  const count = Number(process?.process_count);
  return Number.isFinite(count) && count > 1 ? say`${name} (${count} proc)` : name;
}

function runtimeHealthProcessPidLabel(process) {
  const pid = process?.pid ?? "--";
  const count = Number(process?.process_count);
  return Number.isFinite(count) && count > 1 ? `${pid}+${count - 1}` : pid;
}

function runtimeHealthProcessSummary(
  processes,
  rawProcesses,
  sortMode = RUNTIME_HEALTH_DEFAULT_SORT,
) {
  const sortLabel = runtimeHealthSortLabel(sortMode);
  if (rawProcesses.length !== processes.length) {
    return (
      say`Showing ${processes.length} groups / ${rawProcesses.length} processes sorted by ${sortLabel}`
    );
  }
  return say`Showing ${processes.length} processes sorted by ${sortLabel}`;
}

// ------------------------------------------------------------
// Operator command bus
// ------------------------------------------------------------

function runCommand(doc, id) {
  doc.dispatchEvent(new CustomEvent("op:command", { detail: { id } }));
}

// ------------------------------------------------------------
// Restarting the project's daemon
// ------------------------------------------------------------
// It stops agents, so it waits for a yes that names the daemon now shown: news
// of another one, or of a recovery, takes the question back.

const OWNER_LABELS = { healthy: say`Ready`, degraded: say`Unavailable`, wedged: say`Not responding` };

function createOwnerRestart({ model, sendRestart, read, set }) {
  let health = null, asked = null;
  const change = next => set({ ...read(), ...next });
  const cancel = () => { asked = null; if (read().asking) change({ asking: false }); };
  const stop = model.subscribeFrame(state => state, next => {
    if (next?.state !== "wedged" || next?.recovery_id !== health?.recovery_id) asked = null;
    health = next;
    const state = health && Object.hasOwn(OWNER_LABELS, health.state) ? health.state : "connecting";
    // A backend refusal keeps the owner wedged. A new observation reopens
    // the explicit confirmation path; the backend consumes each token once.
    set({ known: Boolean(health) || read().known, state: health ? state : read().state, label: health ? OWNER_LABELS[state] ?? say`Connecting` : read().label,
      detail: said(health?.detail || ""), canRestart: Boolean(health?.state === "wedged" && health.recovery_id && sendRestart),
      restarting: false, asking: asked !== null });
  });
  return {
    ask() {
      if (!read().canRestart || read().restarting) return;
      asked = health.recovery_id;
      change({ asking: true });
    },
    cancel,
    confirm() {
      const current = model.read();
      if (!asked || current?.state !== "wedged" || current.recovery_id !== asked || read().restarting) return;
      const recoveryId = asked;
      asked = null;
      change({ asking: false, restarting: true });
      if (sendRestart({ kind: "restart_wedged_owner", confirmed: true, recovery_id: recoveryId }) !== "sent") change({ restarting: false });
    },
    stop() { stop(); cancel(); },
  };
}
