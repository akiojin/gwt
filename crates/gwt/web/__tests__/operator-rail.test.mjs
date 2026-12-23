/* SPEC-3038 — Command Rail behavior.
 *
 * The 56px Command Rail is grid-docked and always visible: the SPEC-2356
 * hover-reveal state machine (peek 帯 + data-op-sidebar) is retired. This
 * suite asserts the rail-era operator-shell behavior:
 *   - init never sets reveal dataset attributes
 *   - the one-shot legacy localStorage migration stays
 *   - rail [data-cmd] items dispatch op:command
 * (The rail update badge was retired with the Update CTA returning to its
 * fixed bottom-right home — user verification 2026-06-12.)
 */

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(resolve(here, "../index.html"), "utf8");

// SPEC #5016 AC-HS1: the derived operator summary lives in the page metadata.
// A Home (non-project) instance needs no real document to derive it.
const operatorSummary = (createProjectPageMetadata, scheduleFrame = run => { run(); return () => {}; }) =>
  createProjectPageMetadata({ project: false, scheduleFrame, send() {},
    document: { title: "", addEventListener() {}, querySelector: () => null },
    window: { addEventListener() {}, navigator: {} } });

test("Issues strip batches the latest status while model reads and other subscribers stay synchronous", async () => {
  const { subscribeIssueMonitorStatus } = await importOperatorShell();
  const fixture = await mountFixture();
  const frames = new Set();
  const model = createUiStateStore({ status: { enabled: false } }, {
    scheduleFrame(callback) { frames.add(callback); return () => frames.delete(callback); },
  });
  let unsubscribe = () => {};
  try {
    // SPEC #5016 AC-HS1: the strip reads the derived operator summary fed by the model.
    const { createProjectPageMetadata } = await import("../project-page-metadata.js");
    const operator = operatorSummary(createProjectPageMetadata,
      callback => { frames.add(callback); return () => frames.delete(callback); });
    const bridge = model.subscribe(state => state, state => operator.applyMonitor(state));
    const strip = subscribeIssueMonitorStatus(fixture.document, operator.summary);
    unsubscribe = () => { strip(); bridge(); };
    const cell = fixture.document.getElementById("op-strip-issue-monitor");
    const value = fixture.document.getElementById("op-strip-issue-monitor-value");
    assert.equal(value.textContent, "Off", "initial status renders immediately");
    let synchronousStatus;
    model.subscribe(state => state.status, status => { synchronousStatus = status; });
    let renders = 0;
    const setAttribute = cell.setAttribute.bind(cell);
    cell.setAttribute = (...args) => { if (args[0] === "aria-label") renders++; return setAttribute(...args); };
    const previous = model.read();
    for (let index = 0; index < 50; index++) {
      model.update(state => ({ ...state, status: { enabled: true, state: "active", queue_len: index, active_count: 1 },
        counts: { queue: index, active: 1, maxActive: 1 } }));
    }
    assert.equal(model.read().status.queue_len, 49);
    assert.equal(synchronousStatus.queue_len, 49);
    assert.equal(previous.status.enabled, false);
    assert.equal(value.textContent, "Off");
    assert.equal(renders, 0);
    assert.equal(frames.size, 1);
    const flush = () => { const callbacks = [...frames]; frames.clear(); callbacks.forEach(callback => callback()); };
    flush();
    assert.equal(value.textContent, "Running · 49 queued · 1 of 1 active");
    assert.equal(renders, 1);
    model.update(state => ({ ...state, unrelated: true }));
    flush();
    assert.equal(renders, 1);
    model.update(state => ({ ...state, status: { ...state.status, total_candidates: 73, allowed_labels: ["ready"] },
      counts: { ...state.counts } }));
    assert.equal(frames.size, 0, "status fields outside the strip and equal counts must not reserve a frame");
    flush();
    assert.equal(renders, 1, "unchanged strip presentation must not redraw");
    for (const summary of ["Awaiting attention 1 | Needs human 1", "Awaiting attention 2 | Review holds 2", "Awaiting attention 3 | PM steering 3"]) {
      model.update(state => ({ ...state, decisionAttention: { summary } }));
      flush();
      assert.ok(cell.title.includes(summary));
    }
    model.update(state => ({ ...state, status: { ...state.status, quota_hold: { provider: "codex", reset_at: "tomorrow" } } }));
    flush();
    assert.equal(value.textContent, "On hold · 49 queued · 1 of 1 active");
    assert.match(cell.title, /Provider codex.*Reset tomorrow/);
    model.update(state => ({ ...state, status: { enabled: true, state: "error", last_error: "scan failed" } }));
    flush();
    assert.equal(cell.classList.contains("op-status-strip__cell--alert"), true);
    assert.match(cell.title, /scan failed/);
    model.update(state => ({ ...state, status: { enabled: true, state: "idle" },
      counts: { queue: 0, active: 0, maxActive: 1 } }));
    flush();
    assert.equal(value.textContent, "Idle · 0 queued · 0 of 1 active");
    assert.equal(cell.classList.contains("op-status-strip__cell--alert"), false);
    model.update(state => ({ ...state, status: { ...state.status, state: "scan_waiting" } }));
    flush();
    assert.equal(value.textContent, "Idle · 0 queued · 0 of 1 active");
    assert.equal(cell.dataset.state, "scan_waiting", "equal labels must not hide a changed semantic state");
    const commands = [];
    fixture.document.addEventListener("op:command", event => commands.push(event.detail.id));
    cell.dispatchEvent(new fixture.window.Event("click"));
    assert.deepEqual(commands, ["open-issue-monitor"]);
    model.update(state => ({ ...state, status: { enabled: false } }));
    assert.equal(frames.size, 1);
    unsubscribe();
    assert.equal(frames.size, 0);
    assert.equal(value.textContent, "Idle · 0 queued · 0 of 1 active");
  } finally { unsubscribe(); model.dispose(); fixture.dispose(); }
});

test("rail: 起動時に reveal 系 dataset 属性を一切設定しない", async () => {
  const fixture = await mountFixture();
  try {
    fixture.init();
    assert.equal(fixture.document.documentElement.dataset.opSidebar, undefined);
    assert.equal(fixture.document.documentElement.dataset.opWindowControls, undefined);
    assert.equal(
      fixture.document.querySelector(".op-sidebar-peek"),
      null,
      "peek 帯 must not exist in the rail era",
    );
    assert.ok(fixture.document.getElementById("op-rail"), "expected #op-rail");
  } finally {
    fixture.dispose();
  }
});

test("rail commands: Intake is absent and an existing [data-cmd] item still dispatches op:command", async () => {
  const fixture = await mountFixture();
  try {
    assert.equal(
      fixture.document.querySelector('.op-rail__item[data-cmd="intake-session"]'),
      null,
      "deprecated Intake session rail item must be removed",
    );
    assert.equal(
      fixture.document.querySelector('.op-rail__item[data-cmd="start-work"]'),
      null,
      "Start Work rail item must be removed",
    );
    fixture.init();
    const received = [];
    fixture.document.addEventListener("op:command", (event) => {
      received.push(event.detail?.id);
    });
    const stopAll = fixture.document.querySelector(
      '.op-rail__item[data-cmd="stop-all-windows"]',
    );
    assert.equal(Boolean(stopAll), false, "Stop all agents must be absent from the rail");
    const logs = fixture.document.querySelector('.op-rail__item[data-cmd="open-logs"]');
    assert.ok(logs, "Logs stays directly reachable from the rail");
    logs.dispatchEvent(new fixture.window.Event("click", { bubbles: true }));
    assert.deepEqual(received, ["open-logs"]);
  } finally {
    fixture.dispose();
  }
});

test("rail: retired window list and Add window controls are absent", async () => {
  const { applyTelemetryCounts } = await importOperatorShell();
  const { document } = parseHTML(html);
  applyTelemetryCounts(document, { windows: 3 });
  for (const id of ["window-list-button", "window-list-panel", "op-rail-window-count", "add-button", "preset-modal"]) {
    assert.equal(Boolean(document.getElementById(id)), false, `${id} must be removed`);
  }
});

test("FR-039 (安心): applyTelemetryCounts が waiting を WAITING cell に反映しアラート点滅する", async () => {
  // The WAITING cell mirrors ERROR: waiting drives both the count value
  // and the --alert pulse so an agent waiting for the operator stays loud.
  const { applyTelemetryCounts } = await importOperatorShell();
  const { document } = parseHTML(html);
  const value = document.getElementById("op-strip-waiting");
  const cell = document.querySelector(".op-status-strip__cell--waiting");
  assert.ok(value, "expected #op-strip-waiting value in the strip");
  assert.ok(cell, "expected .op-status-strip__cell--waiting cell in the strip");
  // SPEC #5016 AC-HS1: the cell shows the server BLOCK count under the same pulse contract.
  assert.equal(cell.querySelector(".op-status-strip__label").textContent, "Blocked");
  assert.equal(value.getAttribute("aria-label"), "Agents that need you, including stopped and errored agents");

  applyTelemetryCounts(document, { waiting: 2 });
  assert.equal(value.textContent, "2");
  assert.ok(
    cell.classList.contains("op-status-strip__cell--alert"),
    "WAITING cell pulses while agents wait for input",
  );

  applyTelemetryCounts(document, { waiting: 0 });
  assert.equal(value.textContent, "0");
  assert.ok(
    !cell.classList.contains("op-status-strip__cell--alert"),
    "WAITING cell stops pulsing once no agent is waiting",
  );
});

test("Issues status strip cell stays visible and requests the canonical Issue entry", async () => {
  const { renderIssueMonitorStatus } = await importOperatorShell();
  const { document, window } = parseHTML(html);
  const originalCustomEvent = globalThis.CustomEvent;
  globalThis.CustomEvent = window.CustomEvent;
  try {
    const cell = document.getElementById("op-strip-issue-monitor");
    const value = document.getElementById("op-strip-issue-monitor-value");
    assert.ok(cell, "expected Issues status cell in the strip");
    assert.ok(value, "expected Issues status value in the strip");
    assert.equal(cell.getAttribute("aria-label"), "Open Issues: Off");
    assert.match(cell.getAttribute("title"), /^Open Issues.*Auto-run: Off/);
    assert.match(cell.getAttribute("title"), /starts agents on queued Issues automatically/, "Issue #8516: title says what Auto-run is");

    const commands = [];
    document.addEventListener("op:command", (event) => {
      commands.push(event.detail?.id);
    });

    renderIssueMonitorStatus(document, {
      enabled: true,
      state: "launching",
      queue_len: 3,
      active_count: 1,
      max_active_agents: 2,
    });

    assert.equal(value.textContent, "Running · 3 queued · 1 of 2 active");
    assert.equal(cell.dataset.state, "launching");
    assert.equal(cell.getAttribute("aria-label"), "Open Issues: Running · 3 queued · 1 of 2 active");
    assert.match(cell.getAttribute("title"), /^Open Issues.*Running · 3 queued · 1 of 2 active.*starts agents on queued Issues automatically/,
      "Issue #8516: the full value stays in title when the strip ellipsizes it");
    assert.equal(cell.classList.contains("op-status-strip__cell--alert"), false);

    renderIssueMonitorStatus(document, {
      enabled: true,
      state: "error",
      queue_len: 3,
      active_count: 0,
      max_active_agents: 2,
      last_error: "issue #3165: failed",
    });

    assert.equal(value.textContent, "Error · 3 queued · 0 of 2 active");
    assert.equal(cell.dataset.state, "error");
    assert.equal(cell.classList.contains("op-status-strip__cell--alert"), true);
    assert.match(cell.getAttribute("title") ?? "", /issue #3165: failed/);

    cell.dispatchEvent(new window.Event("click", { bubbles: true }));
    assert.deepEqual(commands, ["open-issue-monitor"]);
  } finally {
    globalThis.CustomEvent = originalCustomEvent;
  }
});

test("Issues status strip distinguishes and clears a quota hold", async () => {
  const { renderIssueMonitorStatus } = await importOperatorShell();
  const { document } = parseHTML(html);
  const cell = document.getElementById("op-strip-issue-monitor");
  const value = document.getElementById("op-strip-issue-monitor-value");

  renderIssueMonitorStatus(document, {
    enabled: true,
    state: "idle",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
    quota_hold: {
      provider: "codex",
      reset_at: "2026-09-04T09:30:00Z",
    },
  });

  const quotaHoldValue = value.textContent;
  const quotaHoldState = cell.dataset.state;
  const quotaHoldTitle = cell.getAttribute("title") ?? "";

  renderIssueMonitorStatus(document, {
    enabled: true,
    state: "idle",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
  });

  assert.equal(value.textContent, "Idle · 3 queued · 0 of 2 active");
  assert.equal(cell.dataset.state, "idle");
  assert.doesNotMatch(cell.getAttribute("title") ?? "", /Provider|Reset/);
  assert.equal(quotaHoldValue, "On hold · 3 queued · 0 of 2 active");
  assert.doesNotMatch(quotaHoldValue, /Idle/i);
  assert.equal(quotaHoldState, "quota_hold");
  assert.match(quotaHoldTitle, /Provider codex/);
  assert.match(quotaHoldTitle, /Reset 2026-09-04T09:30:00Z/);
});

test("Issues status strip preserves higher-priority states around quota-hold metadata", async () => {
  const { renderIssueMonitorStatus } = await importOperatorShell();
  const { document } = parseHTML(html);
  const cell = document.getElementById("op-strip-issue-monitor");
  const value = document.getElementById("op-strip-issue-monitor-value");
  const quotaHold = {
    provider: "codex",
    reset_at: "2026-09-04T09:30:00Z",
  };

  renderIssueMonitorStatus(document, {
    enabled: true,
    state: "error",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
    last_error: "issue #3785: failed",
    quota_hold: quotaHold,
  });

  assert.equal(value.textContent, "Error · 3 queued · 0 of 2 active");
  assert.equal(cell.dataset.state, "error");
  assert.equal(cell.classList.contains("op-status-strip__cell--alert"), true);
  assert.match(cell.getAttribute("title") ?? "", /issue #3785: failed/);
  assert.doesNotMatch(cell.getAttribute("title") ?? "", /Provider|Reset/);

  renderIssueMonitorStatus(document, {
    enabled: false,
    state: "disabled",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
    quota_hold: quotaHold,
  });

  assert.equal(value.textContent, "Off");
  assert.equal(cell.dataset.state, "disabled");
  assert.equal(cell.classList.contains("op-status-strip__cell--alert"), false);
  assert.doesNotMatch(cell.getAttribute("title") ?? "", /Provider|Reset/);

  for (const state of ["active", "launching"]) {
    renderIssueMonitorStatus(document, {
      enabled: true,
      state,
      queue_len: 3,
      active_count: 1,
      max_active_agents: 2,
      quota_hold: quotaHold,
    });

    assert.equal(value.textContent, "On hold · 3 queued · 1 of 2 active");
    assert.equal(cell.dataset.state, "quota_hold");
    assert.match(cell.getAttribute("title") ?? "", /Provider codex/);
    assert.match(cell.getAttribute("title") ?? "", /Reset 2026-09-04T09:30:00Z/);
  }

  renderIssueMonitorStatus(document, {
    enabled: true,
    state: "active",
    queue_len: 3,
    active_count: 1,
    max_active_agents: 2,
    quota_hold: {},
  });

  assert.equal(value.textContent, "Running · 3 queued · 1 of 2 active");
  assert.equal(cell.dataset.state, "active");
  assert.doesNotMatch(cell.getAttribute("title") ?? "", /Provider|Reset|undefined/);
});

test("migration: 起動時に旧 localStorage キーが removeItem される", async () => {
  const fixture = await mountFixture();
  try {
    fixture.storage.setItem("gwt:ui:sidebar-collapsed", "true");
    fixture.storage.setItem("gwt:ui:window-controls", "hidden");
    fixture.init();
    assert.equal(fixture.storage.getItem("gwt:ui:sidebar-collapsed"), null);
    assert.equal(fixture.storage.getItem("gwt:ui:window-controls"), null);
  } finally {
    fixture.dispose();
  }
});

test("migration: hover-reveal 機構と旧 chip ボタンは operator-shell から消えている", async () => {
  const operatorShell = readFileSync(resolve(here, "../operator-shell.js"), "utf8");
  assert.doesNotMatch(
    operatorShell,
    /createHoverRevealController/,
    "hover-reveal state machine must be removed in the rail era",
  );
  assert.doesNotMatch(
    operatorShell,
    /op-sidebar-peek/,
    "operator-shell.js must not reference the retired peek 帯",
  );
  assert.doesNotMatch(
    operatorShell,
    /op-sidebar-edge-toggle|op-window-controls-edge-toggle/,
    "operator-shell.js は廃止 chip ボタン id を参照してはならない",
  );
  assert.doesNotMatch(
    operatorShell,
    /hotkey\.register\("cmd\+\\\\"/,
    "Cmd+\\\\ hotkey は廃止されたまま",
  );
  assert.doesNotMatch(
    operatorShell,
    /SIDEBAR_COLLAPSED_KEY\s*=\s*"gwt:ui:sidebar-collapsed"/,
    "旧永続化キー定義は削除されたまま",
  );
  assert.match(
    operatorShell,
    /removeItem\("gwt:ui:sidebar-collapsed"\)/,
    "起動時に sidebar-collapsed migration の removeItem が呼ばれること",
  );
  assert.match(
    operatorShell,
    /removeItem\("gwt:ui:window-controls"\)/,
    "起動時に window-controls migration の removeItem が呼ばれること",
  );
});

// ---------------------------------------------------------------------------
// Fixture helpers
// ---------------------------------------------------------------------------

async function mountFixture({ reducedMotion = false } = {}) {
  const { initOperatorShell } = await importOperatorShell();
  const { document, window } = parseHTML(html);
  const storage = memoryStorage();
  const sessionStorage = memoryStorage();
  const matchMedia = (query) => {
    if (typeof query !== "string") return staticMatch(false);
    if (query.includes("prefers-reduced-motion: reduce")) return staticMatch(reducedMotion);
    return staticMatch(false);
  };
  const testWindow = {
    ...window,
    localStorage: storage,
    sessionStorage,
    matchMedia,
  };

  const originalWarn = console.warn;
  const originalCustomEvent = globalThis.CustomEvent;
  console.warn = () => {};
  globalThis.CustomEvent = window.CustomEvent;

  return {
    document,
    window,
    storage,
    init() {
      initOperatorShell({ document, window: testWindow });
    },
    dispose() {
      console.warn = originalWarn;
      globalThis.CustomEvent = originalCustomEvent;
    },
  };
}

function staticMatch(matches) {
  return {
    matches,
    media: "",
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    onchange: null,
    dispatchEvent: () => false,
  };
}

function memoryStorage() {
  const values = new Map();
  return {
    getItem(key) {
      return values.has(key) ? values.get(key) : null;
    },
    setItem(key, value) {
      values.set(key, String(value));
    },
    removeItem(key) {
      values.delete(key);
    },
  };
}

async function importOperatorShell() {
  const modulePath = resolve(here, "../operator-shell.js");
  const source = readFileSync(modulePath, "utf8")
    .replace('from "/theme-manager.js"', `from "${pathToFileURL(resolve(here, "../theme-manager.js")).href}"`)
    .replace('from "/hotkey.js"', `from "${pathToFileURL(resolve(here, "../hotkey.js")).href}"`)
    .replace('from "/project-page-metadata.js"', `from "${new URL("../project-page-metadata.js", import.meta.url).href}"`)
    .replace('from "/theme-toggle.js"', `from "${pathToFileURL(resolve(here, "../theme-toggle.js")).href}"`);
  const module = await import(`data:text/javascript,${encodeURIComponent(source)}`);
  // Standalone view fixtures supply the same snapshot contract as the app model.
  return { ...module, renderIssueMonitorStatus: (doc, status) => module.renderIssueMonitorStatus(doc, {
    status, counts: { queue: status.queue_len ?? 0, active: status.active_count ?? 0,
      maxActive: status.max_active_agents ?? 1 },
  }) };
}
