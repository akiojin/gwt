import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";
import { html, openLoadDetail, operatorPage, settled } from "./operator-page.mjs";
import { createUiStateStore } from "../ui-state-store.js";

const here = dirname(fileURLToPath(import.meta.url));
const runtimeCpuUnitsPattern =
  /aggregate CPU.*logical-core-normalized host share.*process rows.*1 core\s*=\s*100%/i;

// SPEC #5016 AC-HS1: the derived operator summary lives in the page metadata.
// A Home (non-project) instance needs no real document to derive it.
const operatorSummary = (createProjectPageMetadata, scheduleFrame = run => { run(); return () => {}; }) =>
  createProjectPageMetadata({ project: false, scheduleFrame, send() {},
    document: { title: "", addEventListener() {}, querySelector: () => null },
    window: { addEventListener() {}, navigator: {} } });

test("Issues strip reads shared attention summaries on model-only updates", async () => {
  const { subscribeOperatorSummary } = await importOperatorShell();
  const { createProjectPageMetadata } = await import("../project-page-metadata.js");
  const { document } = operatorPage();
  // SPEC #5016 AC-HS1: the strip reads only the derived operator summary.
  const model = createUiStateStore({ status: { enabled: false }, decisionAttention: {
    count: null, summary: "",
  } }, { scheduleFrame: run => { run(); return () => {}; } });
  const operator = operatorSummary(createProjectPageMetadata);
  const bridge = model.subscribe(state => state, state => operator.applyMonitor(state));
  const unsubscribe = subscribeOperatorSummary(document, operator.summary);
  const cell = document.getElementById("op-strip-issue-monitor");
  const attention = "Awaiting attention 2 | Needs human 1 | Review holds 1 | PM steering 1";
  model.update(state => ({ ...state, decisionAttention: { count: 2, summary: attention } }));
  assert.ok(cell.title.includes(attention));
  // SPEC #5016 AC-HS2: the strip must not recombine component summaries itself.
  model.update(state => ({ ...state, humanAttention: { count: 9, summary: "Needs human 9", byIssue: {} } }));
  assert.equal(cell.title.includes("Needs human 9"), false);
  model.update(state => ({ ...state, decisionAttention: { count: 0,
    summary: "Awaiting attention 0 | Needs human 0 | Review holds 0 | PM steering 0" } }));
  assert.match(cell.title, /Awaiting attention 0/);
  assert.equal(document.getElementById("op-strip-issue-monitor-value").textContent, "Off");
  model.update(state => ({ ...state, status: { enabled: true, state: "active" },
    counts: { queue: 3, active: 1, maxActive: 2 } }));
  assert.equal(document.getElementById("op-strip-issue-monitor-value").textContent, "Running · 3 queued · 1 of 2 active");
  model.update(state => ({ ...state, counts: { queue: 0, active: 0, maxActive: 0 } }));
  assert.equal(document.getElementById("op-strip-issue-monitor-value").textContent, "Running · 0 queued · 0 of 0 active");
  model.update(state => ({ ...state, decisionAttention: { count: null, summary: "" },
    status: { ...state.status, needs_human_count: 2 } }));
  const count = document.getElementById("op-strip-needs-human");
  assert.equal(count.hidden, false);
  assert.equal(count.textContent, "Needs attention: 2");
  assert.match(cell.getAttribute("aria-label"), /Needs attention: 2/);
  model.update(state => ({ ...state, status: { ...state.status, needs_human_count: 0 } }));
  assert.equal(count.hidden, true, "nobody waits, so the bar says nothing");
  assert.match(cell.title, /Needs attention: 0/, "and the title tells it from a count that is not known");
  model.update(state => ({ ...state, status: { enabled: false } }));
  assert.equal(count.hidden, true);
  unsubscribe(); bridge();
});

test("the strip counts the tasks that wait for the PM and says for how long (launch-resolver FR-006)", async () => {
  const { subscribeOperatorSummary } = await importOperatorShell();
  const { createProjectPageMetadata } = await import("../project-page-metadata.js");
  const { document } = operatorPage();
  const operator = operatorSummary(createProjectPageMetadata);
  const unsubscribe = subscribeOperatorSummary(document, operator.summary);
  const cell = document.getElementById("op-strip-issue-monitor");
  const waits = () => document.getElementById("op-strip-decision-waits")?.textContent ?? null;
  const since = new Date(Date.now() - (2 * 60 + 5) * 60_000).toISOString();
  const show = (decision_waits, kind) => operator.applyMonitor({ status: { enabled: true, state: "idle", decision_waits } },
    { kind, state: "pm", label: "PM", detail: "" });
  show(undefined, "running");
  assert.equal(waits(), null, "nothing waits, so nothing is said");
  show({ count: 3, since }, "running");
  assert.equal(waits(), "3 wait for the PM · 2 h");
  assert.match(cell.title, /3 tasks wait for the Project Manager's decision, the first one since [^|]+\./);
  assert.doesNotMatch(cell.title, /not running/);
  assert.doesNotMatch(cell.className, /--alert/);
  show({ count: 1, since }, "stopped");
  assert.equal(waits(), "1 waits for the PM · 2 h");
  assert.match(cell.getAttribute("aria-label"), /1 task waits for the Project Manager's decision since .+\. The Project Manager is not running, so it does not start\./);
  assert.match(cell.className, /--alert/);
  // project-per-browser-tab FR-052: while nothing starts by itself, what waits
  // since days ago holds nothing up. The Tasks screen still has it.
  const off = minutes => operator.applyMonitor({ status: { enabled: false, state: "disabled", needs_human_count: 5,
    decision_waits: { count: 39, since: new Date(Date.now() - minutes * 60_000).toISOString() } } }, { kind: "running", state: "pm", label: "PM", detail: "" });
  off(9000);
  assert.equal(waits(), null);
  assert.equal(document.getElementById("op-strip-needs-human").hidden, true);
  assert.doesNotMatch(cell.title, /39|Needs attention/);
  off(60);
  assert.equal(waits(), "39 wait for the PM · 1 h");
  unsubscribe();
});

test("the BLOCK tooltip in the strip reads the derived stuck summary", async () => {
  const { subscribeOperatorSummary, applyTelemetryCounts } = await importOperatorShell();
  const { createActiveWorkProjectionModel } = await import("../issue-other-surface.js");
  const { createProjectPageMetadata } = await import("../project-page-metadata.js");
  const { document } = operatorPage();
  const { model, applyActiveWorkProjectionReceiveEvent: receive } = createActiveWorkProjectionModel();
  const operator = operatorSummary(createProjectPageMetadata);
  operator.update({ running_count: 3, block_count: 7, idle_count: 0, error_count: 0, revision: 1 });
  const bridge = model.subscribe(state => state?.projection?.attentionSummary?.summary ?? "", summary => operator.applyStuck(summary));
  const unsubscribe = subscribeOperatorSummary(document, operator.summary);
  applyTelemetryCounts(document, { running: 3, waiting: 7 });
  const strip = document.querySelector(".op-status-strip__cell--waiting");
  const unchangedCounts = () => {
    assert.equal(document.getElementById("op-strip-waiting").textContent, "7");
  };
  for (const reason of ["Await token", "Await review"]) {
    receive({ kind: "active_work_projection", projection: { id: "project",
      active_works: [{ id: "w", title: "Ship change", blocked_reason: reason }] } });
    const expected = model.read().projection.attentionSummary.summary;
    assert.equal(operator.summary.read().stuck, expected, "the derived state owns the stuck summary");
    // Initial delivery is frame-batched; awaiting its task observes the actual subscription.
    await new Promise(resolve => setTimeout(resolve, 100));
    assert.equal(strip.title, expected);
    unchangedCounts();
  }
  // A surface that still reads the raw Work projection would show this.
  model.update(state => ({ ...state, projection: { ...state.projection, attentionSummary: { summary: "raw only" } } }));
  operator.applyStuck("derived only");
  await new Promise(resolve => setTimeout(resolve, 100));
  assert.equal(strip.title, "derived only");
  receive({ kind: "active_work_projection", projection: null });
  await new Promise(resolve => setTimeout(resolve, 100));
  assert.equal(strip.title, "");
  unchangedCounts();
  unsubscribe(); bridge(); model.dispose();
});

test("runtime health batches a frame into the same latest immutable cell and detail snapshot", async () => {
  const { subscribeRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof subscribeRuntimeHealth, "function");
  const { document, window } = operatorPage();
  const frames = new Set();
  const model = createUiStateStore(null, {
    scheduleFrame(callback) { frames.add(callback); return () => frames.delete(callback); },
  });
  const unsubscribe = subscribeRuntimeHealth(document, model);
  const cell = document.getElementById("op-strip-runtime-health-value");
  const initial = cell.textContent;
  model.update(() => ({ state: "warn", cpu_percent: 40, processes: [] }));
  const payload = { state: "hot", cpu_percent: 80, memory_bytes: 1024 ** 3,
    processes: [{ pid: 7, name: "original", cpu_percent: 80, memory_bytes: 1024 ** 3 }] };
  model.update(() => payload);
  const previous = model.read();
  assert.equal(previous.cpu_percent, 80, "model reads stay synchronous");
  assert.equal(cell.textContent, initial, "updates must wait for the display frame");
  assert.equal(frames.size, 1, "a burst schedules only one display frame");
  const flush = () => {
    const callbacks = [...frames];
    frames.clear();
    callbacks.forEach(callback => callback());
  };
  payload.processes[0].name = "mutated";
  payload.cpu_percent = 5;
  flush();
  const detail = await openLoadDetail(document, window);
  detail.querySelector('[data-sort="cpu"]')?.dispatchEvent(new window.Event("click"));
  assert.equal(cell.textContent, "High · CPU 80% · Memory 1.0 GiB");
  assert.match(detail.textContent, /original/);
  assert.doesNotMatch(detail.textContent, /mutated/);
  assert.equal(previous.processes[0].name, "original");
  model.update(() => ({ state: "ok", cpu_percent: 5, processes: [] }));
  assert.equal(cell.textContent, "High · CPU 80% · Memory 1.0 GiB");
  flush();
  assert.match(cell.textContent, /^Normal · CPU 5%/);
  assert.doesNotMatch(detail.textContent, /original/);
  assert.equal(previous.cpu_percent, 80);
  const last = cell.textContent;
  model.update(() => ({ state: "warn", cpu_percent: 50 }));
  assert.equal(frames.size, 1);
  const cancelled = [...frames][0];
  unsubscribe();
  assert.equal(frames.size, 0, "unmount cancels the pending display frame");
  cancelled();
  model.update(() => ({ state: "hot", cpu_percent: 90 }));
  assert.equal(cell.textContent, last);
  assert.equal(frames.size, 0);
});

// The bar itself keeps no timer; how long the first task has waited is read
// again once a minute, on the minute, and not in a hidden window.
test("the waiting time follows the minute and cancels all work while hidden", async () => {
  const { subscribeOperatorSummary } = await importOperatorShell();
  const { createProjectPageMetadata } = await import("../project-page-metadata.js");
  let now = new Date(2026, 0, 1, 12, 34, 56, 250).getTime();
  let nextId = 0;
  const timers = new Map();
  const win = {
    Date: class extends Date { constructor() { super(now); } },
    setTimeout(callback, delay) { const id = ++nextId; timers.set(id, { callback, delay }); return id; },
    clearTimeout(id) { timers.delete(id); },
    requestAnimationFrame() { assert.fail("the strip must not request animation frames"); },
  };
  const { document, window, strip } = operatorPage(win);
  assert.equal(timers.size, 0, "a strip where nothing waits keeps no timer");
  const operator = operatorSummary(createProjectPageMetadata);
  subscribeOperatorSummary(document, operator.summary);
  operator.applyMonitor({ status: { enabled: true, state: "idle", decision_waits: { count: 1, since: new Date(now - 120_000).toISOString() } } },
    { kind: "running", state: "pm", label: "PM", detail: "" });
  await settled();
  const setHidden = async hidden => {
    Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
    document.dispatchEvent(new window.Event("visibilitychange"));
    await settled();
    await settled();
  };
  const waits = document.getElementById("op-strip-decision-waits");
  assert.equal(waits.textContent, "1 waits for the PM · 2 min");
  assert.deepEqual([...timers.values()].map(({ delay }) => delay), [3750]);
  now += 60_000;
  const [id, timer] = [...timers.entries()][0];
  timers.delete(id);
  timer.callback();
  await settled();
  await settled();
  assert.equal(waits.textContent, "1 waits for the PM · 3 min");
  await setHidden(true);
  assert.equal(timers.size, 0);
  now += 60_000;
  await setHidden(false);
  assert.equal(waits.textContent, "1 waits for the PM · 4 min");
  assert.equal(timers.size, 1);
  await setHidden(false);
  assert.equal(timers.size, 1, "repeated visibility events must not duplicate timers");
  strip.dispose();
  assert.equal(timers.size, 0, "a strip that is gone keeps no timer");
});

test("Operator shell fails open when browser storage and media APIs are unavailable", async () => {
  const { initOperatorShell } = await importOperatorShell();
  const { document, window } = operatorPage();

  const brokenWindow = {
    ...window,
    setTimeout: () => 0,
    clearTimeout() {},
    localStorage: throwingStorage(),
    sessionStorage: throwingStorage(),
    matchMedia: () => {
      throw new Error("matchMedia unavailable");
    },
  };

  const originalWarn = console.warn;
  console.warn = () => {};
  try {
    assert.doesNotThrow(() => initOperatorShell({ document, window: brokenWindow }));
  } finally {
    console.warn = originalWarn;
  }
});

test("Operator shell keeps no reveal state for the navigation (SPEC-3038)", async () => {
  // SPEC-3038 US-1: the rail is grid-docked, so init must not install any
  // hover-reveal machinery or reveal dataset attributes. The one-shot legacy
  // localStorage migration from SPEC-2356 Phase 9 stays.
  const { initOperatorShell } = await importOperatorShell();
  const { document, window } = operatorPage();
  const storage = memoryStorage();
  storage.setItem("gwt:ui:sidebar-collapsed", "true");
  storage.setItem("gwt:ui:window-controls", "hidden");
  const testWindow = {
    ...window,
    setTimeout: () => 0,
    clearTimeout() {},
    localStorage: storage,
    sessionStorage: memoryStorage(),
    matchMedia: () => ({
      matches: false,
      media: "",
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
      onchange: null,
      dispatchEvent: () => false,
    }),
  };

  const originalWarn = console.warn;
  const originalCustomEvent = globalThis.CustomEvent;
  console.warn = () => {};
  globalThis.CustomEvent = window.CustomEvent;
  try {
    initOperatorShell({ document, window: testWindow });

    assert.equal(
      document.getElementById("op-sidebar-edge-toggle"),
      null,
      "<< chip toggle must not exist",
    );
    assert.equal(
      document.getElementById("op-window-controls-edge-toggle"),
      null,
      "vv chip toggle must not exist",
    );

    assert.equal(
      document.querySelector(".op-sidebar-peek"),
      null,
      "the peek 帯 is retired — the rail is always visible",
    );
    assert.equal(
      document.querySelector(".op-window-controls-peek"),
      null,
      "window controls peek 帯 stays retired",
    );

    // FR-032: legacy keys must be removed on init.
    assert.equal(storage.getItem("gwt:ui:sidebar-collapsed"), null);
    assert.equal(storage.getItem("gwt:ui:window-controls"), null);

    // No reveal state: the rail needs no data-op-* attributes, ever.
    assert.equal(document.documentElement.dataset.opSidebar, undefined);
    assert.equal(document.documentElement.dataset.opWindowControls, undefined);

    // Storage must remain untouched (no chrome persistence).
    assert.equal(storage.getItem("gwt:ui:sidebar-collapsed"), null);
    assert.equal(storage.getItem("gwt:ui:window-controls"), null);
  } finally {
    console.warn = originalWarn;
    globalThis.CustomEvent = originalCustomEvent;
  }
});

test("Issue #3340 AS-03: runtime counts never render MISSION completion", async () => {
  const { applyTelemetryCounts } = await importOperatorShell();
  assert.equal(typeof applyTelemetryCounts, "function");
  const { document } = operatorPage();

  applyTelemetryCounts(document, { running: 2, idle: 1, waiting: 1, error: 1, branches: 4, done: 5, agents: 5 });
  assert.ok(!document.getElementById("op-strip-mission"), "no MISSION value");
  assert.ok(!document.querySelector(".op-status-strip__cell--mission, .op-status-strip__cell--complete"), "no completion cell");
  for (const [id, value] of Object.entries({ running: "2", idle: "1", waiting: "1", error: "1" })) {
    assert.equal(document.getElementById(`op-strip-${id}`).textContent, value);
  }
});

test("Load names available readings and distinguishes zero CPU from no sample", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  const { document } = operatorPage();
  const value = document.getElementById("op-strip-runtime-health-value");
  assert.equal(value.textContent.trim(), "Warming up");
  applyRuntimeHealth(document, { state: "warming" });
  assert.equal(value.textContent, "Warming up");
  applyRuntimeHealth(document, { state: "ok", cpu_percent: 0 });
  assert.equal(value.textContent, "Normal · CPU 0%");
});

test("Load title starts with the full reading when the strip truncates it", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  const { document } = operatorPage();
  applyRuntimeHealth(document, { state: "ok", cpu_percent: 3, memory_bytes: 1.2 * 1024 ** 3 });
  const reading = document.getElementById("op-strip-runtime-health-value").textContent;
  const title = document.getElementById("op-strip-runtime-health").getAttribute("title");
  assert.equal(reading, "Normal · CPU 3% · Memory 1.2 GiB");
  assert.equal(title.split(" | ")[0], reading);
});

test("Runtime health renderer updates severity-first compact PERF values", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();

  applyRuntimeHealth(document, {
    state: "warn",
    cpu_percent: 42.4,
    memory_bytes: 768 * 1024 * 1024,
    process_count: 3,
    runner_count: 1,
    queue: {
      client_count: 2,
      queued_entries: 4,
      dirty_panes: 1,
      dropped_lossy_delta: 2,
    },
    processes: [],
  });

  const cell = document.getElementById("op-strip-runtime-health");
  const value = document.getElementById("op-strip-runtime-health-value");
  assert.equal(cell?.dataset.state, "warn");
  assert.equal(value?.textContent, "Elevated · CPU 42% · Memory 768 MiB");
  assert.match(cell?.getAttribute("title") ?? "", /Processes: 3/);
  assert.match(cell?.getAttribute("title") ?? "", /Dropped events: \+2/);
  assert.match(cell?.getAttribute("title") ?? "", runtimeCpuUnitsPattern);
  assert.match(cell?.getAttribute("aria-label") ?? "", /Elevated.*42%.*768 MiB/);
  assert.match(cell?.getAttribute("aria-label") ?? "", runtimeCpuUnitsPattern);

  const detail = await openLoadDetail(document, window, "focusin");
  assert.equal(detail?.hidden, false, "keyboard focus must expose runtime detail");
  assert.match(detail?.textContent ?? "", runtimeCpuUnitsPattern);
});

test("Runtime health renderer shows structured diagnostic hover detail", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();

  applyRuntimeHealth(document, {
    state: "hot",
    cpu_percent: 501.2,
    memory_bytes: 2 * 1024 * 1024 * 1024,
    process_count: 2,
    runner_count: 1,
    queue: {
      client_count: 1,
      queued_entries: 7,
      dirty_panes: 2,
      dropped_lossy_delta: 3,
    },
    processes: [
      {
        pid: 101,
        parent_pid: null,
        role: "gwt",
        name: "gwt",
        cpu_percent: 82.8,
        memory_bytes: 1536 * 1024 * 1024,
      },
      {
        pid: 202,
        parent_pid: 101,
        role: "runner",
        name: "chroma_index_runner",
        cpu_percent: 118.4,
        memory_bytes: 512 * 1024 * 1024,
      },
    ],
  });


  const detail = await openLoadDetail(document, window);
  assert.ok(detail, "expected runtime health detail surface");
  assert.equal(detail?.hidden, false);

  const summary = detail?.querySelector(".op-runtime-health-detail__summary");
  const queue = detail?.querySelector(".op-runtime-health-detail__queue");
  const processRows = detail?.querySelectorAll(".op-runtime-health-detail__process") ?? [];
  assert.ok(summary, "expected summary chips");
  assert.ok(queue, "expected queue diagnostics");
  assert.equal(processRows.length, 2);
  assert.equal(
    document.getElementById("op-strip-runtime-health-value")?.textContent,
    "High · CPU 100% · Memory 2.0 GiB",
    "legacy aggregate payloads must clamp to the host-share ceiling",
  );
  assert.match(summary?.textContent ?? "", /StateHigh/);
  assert.match(summary?.textContent ?? "", /100%/);
  assert.doesNotMatch(summary?.textContent ?? "", /501%/);
  assert.match(summary?.textContent ?? "", /2.0G/);
  assert.match(detail?.textContent ?? "", runtimeCpuUnitsPattern);
  assert.match(queue?.textContent ?? "", /queued/i);
  assert.match(queue?.textContent ?? "", /7/);

  const runnerRow = [...processRows].find((row) =>
    row.textContent?.includes("chroma_index_runner"),
  );
  assert.ok(runnerRow, "expected runner process row");
  assert.equal(
    runnerRow?.querySelector(".op-runtime-health-detail__process-role")?.textContent,
    "runner",
  );
  assert.match(
    runnerRow?.querySelector(".op-runtime-health-detail__process-name")?.textContent ?? "",
    /chroma_index_runner/,
  );
  assert.match(
    runnerRow?.querySelector(".op-runtime-health-detail__process-metric")?.textContent ?? "",
    /118%/,
    "process rows keep the 1 core = 100% convention and are not aggregate-clamped",
  );
  assert.equal(
    detail?.querySelector("button.op-runtime-health-detail__process"),
    null,
    "process rows without focus targets must stay diagnostic-only",
  );
});

test("Runtime health focusable process rows call the focus callback", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();
  const focused = [];

  applyRuntimeHealth(
    document,
    {
      state: "warn",
      cpu_percent: 64.2,
      memory_bytes: 768 * 1024 * 1024,
      process_count: 2,
      runner_count: 0,
      queue: {
        client_count: 1,
        queued_entries: 0,
        dirty_panes: 0,
        dropped_lossy_delta: 0,
      },
      processes: [
        {
          pid: 301,
          parent_pid: 300,
          role: "codex",
          name: "codex",
          cpu_percent: 52.4,
          memory_bytes: 512 * 1024 * 1024,
          focus_window_id: "agent-window-1",
        },
        {
          pid: 401,
          parent_pid: null,
          role: "gwtd",
          name: "gwtd",
          cpu_percent: 2.1,
          memory_bytes: 128 * 1024 * 1024,
        },
      ],
    },
    {
      focusWindow: (windowId) => focused.push(windowId),
    },
  );

  const detail = await openLoadDetail(document, window);
  const focusableRows =
    detail?.querySelectorAll(".op-runtime-health-detail__process--focusable") ?? [];
  assert.equal(focusableRows.length, 1);
  assert.equal(focusableRows[0]?.tagName, "BUTTON");
  assert.equal(focusableRows[0]?.getAttribute("type"), "button");
  assert.match(focusableRows[0]?.getAttribute("aria-label") ?? "", /Focus codex process 301/);

  const staticRows =
    detail?.querySelectorAll(".op-runtime-health-detail__process:not(button)") ?? [];
  assert.equal(staticRows.length, 1, "process rows without a focus target stay plain diagnostics");

  focusableRows[0]?.dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.deepEqual(focused, ["agent-window-1"]);
});

test("Runtime health groups Codex launcher and native child processes", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();
  const focused = [];

  applyRuntimeHealth(
    document,
    {
      state: "hot",
      cpu_percent: 84.2,
      memory_bytes: 924 * 1024 * 1024,
      process_count: 5,
      runner_count: 0,
      queue: {
        client_count: 1,
        queued_entries: 0,
        dirty_panes: 0,
        dropped_lossy_delta: 0,
      },
      processes: [
        {
          pid: 101,
          parent_pid: null,
          role: "codex",
          name: "node",
          cpu_percent: 2.4,
          memory_bytes: 48 * 1024 * 1024,
          focus_window_id: "codex-window-1",
        },
        {
          pid: 102,
          parent_pid: 101,
          role: "codex",
          name: "codex",
          cpu_percent: 37.6,
          memory_bytes: 260 * 1024 * 1024,
          focus_window_id: "codex-window-1",
        },
        {
          pid: 201,
          parent_pid: null,
          role: "codex",
          name: "node",
          cpu_percent: 0.1,
          memory_bytes: 48 * 1024 * 1024,
        },
        {
          pid: 202,
          parent_pid: 201,
          role: "codex",
          name: "codex",
          cpu_percent: 5.5,
          memory_bytes: 220 * 1024 * 1024,
        },
        {
          pid: 301,
          parent_pid: null,
          role: "gwtd",
          name: "gwtd",
          cpu_percent: 1.0,
          memory_bytes: 12 * 1024 * 1024,
        },
      ],
    },
    {
      focusWindow: (windowId) => focused.push(windowId),
    },
  );

  const detail = await openLoadDetail(document, window);
  const processRows = [...(detail?.querySelectorAll(".op-runtime-health-detail__process") ?? [])];
  const codexRows = processRows.filter((row) =>
    row.querySelector(".op-runtime-health-detail__process-role")?.textContent?.includes("codex"),
  );
  const focusableRows =
    detail?.querySelectorAll(".op-runtime-health-detail__process--focusable") ?? [];

  assert.equal(processRows.length, 3, "two Codex process pairs should render as two group rows");
  assert.equal(codexRows.length, 2);
  assert.match(codexRows[0]?.textContent ?? "", /codex \(2 proc\)/);
  assert.match(codexRows[0]?.textContent ?? "", /102\+1/);
  assert.match(codexRows[0]?.textContent ?? "", /40%/);
  assert.match(codexRows[0]?.textContent ?? "", /308M/);
  assert.equal(focusableRows.length, 1);

  focusableRows[0]?.dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.deepEqual(focused, ["codex-window-1"]);
});

test("Runtime health detail defaults to Load sort and switches to CPU and Mem", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();

  applyRuntimeHealth(document, {
    state: "hot",
    cpu_percent: 122,
    memory_bytes: 5 * 1024 * 1024 * 1024,
    process_count: 3,
    runner_count: 1,
    queue: {
      client_count: 1,
      queued_entries: 0,
      dirty_panes: 0,
      dropped_lossy_delta: 0,
    },
    processes: [
      {
        pid: 701,
        parent_pid: null,
        role: "runner",
        name: "memory-hog",
        cpu_percent: 2,
        memory_bytes: 3 * 1024 * 1024 * 1024,
      },
      {
        pid: 702,
        parent_pid: null,
        role: "gwt",
        name: "cpu-burn",
        cpu_percent: 90,
        memory_bytes: 128 * 1024 * 1024,
      },
      {
        pid: 703,
        parent_pid: null,
        role: "gwtd",
        name: "balanced",
        cpu_percent: 20,
        memory_bytes: 768 * 1024 * 1024,
      },
    ],
  });

  const detail = await openLoadDetail(document, window);
  const rowNames = () =>
    [...(detail?.querySelectorAll(".op-runtime-health-detail__process-name") ?? [])].map(
      (node) => node.textContent,
    );
  const sortButton = (label) =>
    [...(detail?.querySelectorAll(".op-runtime-health-detail__sort-button") ?? [])].find(
      (button) => button.textContent === label,
    );
  const sortSummary = () =>
    detail?.querySelector(".op-runtime-health-detail__process-more")?.textContent ?? "";

  assert.deepEqual(rowNames(), ["memory-hog", "cpu-burn", "balanced"]);
  assert.match(sortSummary(), /sorted by Load/);
  assert.equal(sortButton("Load")?.getAttribute("aria-pressed"), "true");

  sortButton("CPU")?.dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.deepEqual(rowNames(), ["cpu-burn", "balanced", "memory-hog"]);
  assert.match(sortSummary(), /sorted by CPU/);
  assert.equal(sortButton("CPU")?.getAttribute("aria-pressed"), "true");

  sortButton("Mem")?.dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.deepEqual(rowNames(), ["memory-hog", "balanced", "cpu-burn"]);
  assert.match(sortSummary(), /sorted by Mem/);
  assert.equal(sortButton("Mem")?.getAttribute("aria-pressed"), "true");
});

test("Runtime health Load sort uses grouped process totals", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();

  applyRuntimeHealth(document, {
    state: "hot",
    cpu_percent: 82,
    memory_bytes: 3 * 1024 * 1024 * 1024,
    process_count: 3,
    runner_count: 0,
    queue: {
      client_count: 1,
      queued_entries: 0,
      dirty_panes: 0,
      dropped_lossy_delta: 0,
    },
    processes: [
      {
        pid: 801,
        parent_pid: null,
        role: "codex",
        name: "node",
        cpu_percent: 1,
        memory_bytes: 512 * 1024 * 1024,
      },
      {
        pid: 802,
        parent_pid: 801,
        role: "codex",
        name: "codex",
        cpu_percent: 3,
        memory_bytes: 1536 * 1024 * 1024,
      },
      {
        pid: 803,
        parent_pid: null,
        role: "gwt",
        name: "gwt",
        cpu_percent: 70,
        memory_bytes: 128 * 1024 * 1024,
      },
    ],
  });

  const detail = await openLoadDetail(document, window);
  const processRows = [...(detail?.querySelectorAll(".op-runtime-health-detail__process") ?? [])];

  assert.equal(processRows.length, 2);
  assert.match(processRows[0]?.textContent ?? "", /codex \(2 proc\)/);
  assert.match(processRows[0]?.textContent ?? "", /2.0G/);
  assert.match(
    detail?.querySelector(".op-runtime-health-detail__process-more")?.textContent ?? "",
    /Showing 2 groups \/ 3 processes sorted by Load/,
  );
});

test("Runtime health detail scrolls all process rows and highlights heavy focusable rows", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();
  const focused = [];
  const processes = Array.from({ length: 24 }, (_, index) => ({
    pid: 1000 + index,
    parent_pid: index === 0 ? null : 1000,
    role: index % 2 === 0 ? "runner" : "gwt",
    name: index % 2 === 0 ? "python3" : "gwt",
    cpu_percent: 60 - index,
    memory_bytes: (256 + index) * 1024 * 1024,
  }));
  processes[0] = {
    pid: 1000,
    parent_pid: null,
    role: "codex",
    name: "codex",
    cpu_percent: 72.4,
    memory_bytes: 768 * 1024 * 1024,
    focus_window_id: "heavy-agent-window",
  };
  processes[23] = {
    pid: 2023,
    parent_pid: 1000,
    role: "docker",
    name: "docker",
    cpu_percent: 0.2,
    memory_bytes: 128 * 1024 * 1024,
    focus_window_id: "docker-agent-window",
  };

  applyRuntimeHealth(
    document,
    {
      state: "hot",
      cpu_percent: 120,
      memory_bytes: 4 * 1024 * 1024 * 1024,
      process_count: 24,
      runner_count: 0,
      queue: {
        client_count: 1,
        queued_entries: 0,
        dirty_panes: 0,
        dropped_lossy_delta: 0,
      },
      processes,
    },
    {
      focusWindow: (windowId) => focused.push(windowId),
    },
  );

  const detail = await openLoadDetail(document, window);
  const processList = detail?.querySelector(".op-runtime-health-detail__process-list");
  const processRows = detail?.querySelectorAll(".op-runtime-health-detail__process") ?? [];
  const focusableRows =
    detail?.querySelectorAll(".op-runtime-health-detail__process--focusable") ?? [];
  assert.equal(processList?.dataset.scroll, "true");
  assert.equal(processRows.length, 24);
  assert.equal(focusableRows.length, 2);
  assert.equal(processRows[0]?.dataset.heat, "hot");
  assert.equal(processRows[0]?.dataset.agent, "true");
  assert.match(processRows[0]?.textContent ?? "", /codex/);
  assert.match(focusableRows[1]?.textContent ?? "", /docker/);
  assert.match(
    detail?.querySelector(".op-runtime-health-detail__process-more")?.textContent ?? "",
    /Showing 24 processes sorted by Load/,
  );

  focusableRows[1]?.dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.deepEqual(focused, ["docker-agent-window"]);
});

test("Runtime health detail scroll area clamps to the viewport", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  assert.equal(typeof applyRuntimeHealth, "function");
  const { document, window } = operatorPage();
  for (const [side, size] of [["innerWidth", 760], ["innerHeight", 520]]) Object.defineProperty(window, side, { configurable: true, value: size });

  const processes = Array.from({ length: 24 }, (_, index) => ({
    pid: 1000 + index,
    parent_pid: index === 0 ? null : 1000,
    role: index % 2 === 0 ? "runner" : "gwt",
    name: index % 2 === 0 ? "python3" : "gwt",
    cpu_percent: 16 - index,
    memory_bytes: (256 + index) * 1024 * 1024,
  }));

  applyRuntimeHealth(document, {
    state: "hot",
    cpu_percent: 42,
    memory_bytes: 3 * 1024 * 1024 * 1024,
    process_count: 25,
    runner_count: 0,
    queue: {
      client_count: 1,
      queued_entries: 0,
      dirty_panes: 0,
      dropped_lossy_delta: 0,
    },
    processes,
  });

  const cell = document.getElementById("op-strip-runtime-health");
  cell.getBoundingClientRect = () => ({
    left: 680,
    top: 488,
    right: 744,
    bottom: 520,
    width: 64,
    height: 32,
  });
  cell.dispatchEvent(new window.Event("mouseenter", { bubbles: true }));

  const detail = await openLoadDetail(document, window);
  const processRows = detail?.querySelectorAll(".op-runtime-health-detail__process") ?? [];
  const processList = detail?.querySelector(".op-runtime-health-detail__process-list");
  assert.equal(processRows.length, 24);
  assert.equal(processList?.dataset.scroll, "true");
  assert.match(
    detail?.querySelector(".op-runtime-health-detail__process-more")?.textContent ?? "",
    /Showing 24 processes sorted by Load/,
  );
  assert.equal(detail?.style.maxHeight, "472px");
  assert.equal(detail?.style.left, "332px");
  assert.equal(detail?.style.bottom, "40px");
});

function throwingStorage() {
  return {
    getItem() {
      throw new Error("storage unavailable");
    },
    setItem() {
      throw new Error("storage unavailable");
    },
    removeItem() {
      throw new Error("storage unavailable");
    },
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

const importOperatorShell = () => import("./operator-page.mjs");

// Issue #3884 AC-3: the RUNNING cell tells how many of the running agents live
// as inline terminals inside the Issue window (SPEC-3671 `issue_preview`
// placement) instead of on the canvas, so "RUNNING 6" with an empty canvas is
// no longer a contradiction.
test("Issue #3884 AC-3: RUNNING cell breaks out inline-terminal agents", async () => {
  const { applyTelemetryCounts } = await importOperatorShell();
  const { document } = operatorPage();
  const cell = document.querySelector(".op-status-strip__cell--running"), button = document.getElementById("op-strip-tasks");

  applyTelemetryCounts(document, { running: 6, running_inline: 5 });
  assert.equal(document.getElementById("op-strip-running").textContent, "6");
  assert.match(cell.title, /5 of 6 running agents are shown inside Tasks/, "the title explains where the agents are");
  assert.match(button.getAttribute("aria-label"), /6 running \(5 shown inside Tasks\)/);

  // No breakdown when nothing runs inline, and none from counts without it.
  for (const counts of [{ running: 1, running_inline: 0 }, { running: 2 }]) {
    applyTelemetryCounts(document, counts);
    assert.equal(cell.title, "");
    assert.doesNotMatch(button.getAttribute("aria-label"), /inside Tasks/);
  }
});

// AC-5: the project owner lane is independent of the browser connection.
test("project health renders its immutable latest frame without changing ONLINE", async () => {
  const { subscribeProjectOwnerHealth } = await importOperatorShell();
  const { document } = operatorPage();
  const frames = new Set();
  const model = createUiStateStore(null, {
    scheduleFrame(callback) { frames.add(callback); return () => frames.delete(callback); },
  });
  const unsubscribe = subscribeProjectOwnerHealth(document, model);
  const cell = document.querySelector("[data-project-owner-health]");
  const initial = cell.getAttribute("data-state");
  const health = { state: "degraded", detail: "Project connection lost" };
  model.update(() => health);
  health.state = "healthy";
  assert.equal(cell.getAttribute("data-state"), initial, "receive only commits immutable data until the display frame");
  const flush = () => { const pending = [...frames]; frames.clear(); pending.forEach(callback => callback()); };
  flush();
  assert.equal(cell.getAttribute("data-state"), "degraded");
  assert.match(cell.textContent, /unavailable/i);
  assert.equal(cell.title, "Project connection lost");
  assert.equal(document.querySelector('[data-role="connection-label"]').textContent, "Connected");
  model.update(() => ({ state: "healthy", detail: null }));
  flush();
  assert.equal(cell.getAttribute("data-state"), "healthy");
  assert.match(cell.textContent, /ready/i);
  model.update(() => ({ state: "degraded" }));
  unsubscribe();
  assert.equal(frames.size, 0, "unmount cancels the pending frame");
});


test("Issue #6992: wedged recovery requires a current explicit confirmation", async () => {
  const { subscribeProjectOwnerHealth } = await importOperatorShell();
  const { document } = operatorPage();
  const frames = new Set();
  const model = createUiStateStore(null, {
    scheduleFrame(callback) { frames.add(callback); return () => frames.delete(callback); },
  });
  const sent = [];
  const unsubscribe = subscribeProjectOwnerHealth(document, model, { send: message => { sent.push(message); return "sent"; } });
  const flush = () => { const pending = [...frames]; frames.clear(); pending.forEach(callback => callback()); };
  model.update(() => ({ state: "wedged", recovery_id: "wedge-test-1", detail: "Health timed out repeatedly" })); flush();
  const cell = document.querySelector("[data-project-owner-health]");
  assert.equal(cell.getAttribute("data-state"), "wedged");
  assert.match(cell.textContent, /Not responding/);
  const restart = cell.querySelector("[data-owner-restart]");
  assert.ok(restart);
  restart.click();
  const modal = document.querySelector("#owner-restart-modal");
  const dialog = modal.querySelector(".modal-shell");
  assert.equal(dialog.getAttribute("role"), "dialog");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  for (const primitive of ["modal-header", "modal-body", "modal-footer"]) assert.ok(dialog.querySelector(`.${primitive}`));
  assert.match(modal.textContent, /all agents/i);
  assert.match(modal.textContent, /SIGTERM.*SIGKILL/s);
  assert.equal(sent.length, 0, "opening the dialog grants no termination authority");
  modal.querySelector("[data-owner-restart-cancel]").click();
  assert.equal(sent.length, 0);
  restart.click();
  model.update(() => ({ state: "healthy" })); flush();
  assert.equal(modal.classList.contains("open"), false, "recovery invalidates stale confirmation");
  assert.equal(restart.hidden, true);
  model.update(() => ({ state: "wedged", recovery_id: "wedge-test-1" })); flush();
  restart.click();
  model.update(() => ({ state: "wedged", recovery_id: "wedge-test-2" }));
  modal.querySelector("[data-owner-restart-confirm]").click();
  assert.equal(sent.length, 0, "receive invalidates confirmation before its display frame");
  flush();
  assert.equal(modal.classList.contains("open"), false, "a different wedged incarnation invalidates the old confirmation");
  modal.querySelector("[data-owner-restart-confirm]").click();
  assert.equal(sent.length, 0);
  restart.click();
  modal.querySelector("[data-owner-restart-confirm]").click();
  assert.deepEqual(sent, [{ kind: "restart_wedged_owner", confirmed: true, recovery_id: "wedge-test-2" }]);
  assert.equal(modal.classList.contains("open"), false);
  assert.equal(restart.disabled, true, "duplicate clicks do not replay confirmation");
  model.update(() => ({ state: "wedged", recovery_id: "wedge-test-2", detail: "Diagnostics could not be saved; retry available" })); flush();
  assert.equal(restart.disabled, false, "a fresh health observation allows retry after backend refusal");
  restart.click();
  assert.equal(modal.classList.contains("open"), true);
  assert.equal(sent.length, 1, "retry still requires a new explicit confirmation");
  modal.querySelector("[data-owner-restart-cancel]").click();
  unsubscribe();
  assert.equal(modal.classList.contains("open"), false);
});

// SPEC #5016 AC-HS2: one input sequence drives every operator surface. Each value
// shown on two surfaces must come out identical, or this test fails.
test("AC-HS2: the strip and tab title never disagree on one input", async () => {
  const { applyTelemetryCounts, subscribeOperatorSummary } = await importOperatorShell();
  const { createProjectPageMetadata } = await import("../project-page-metadata.js");
  const { document } = operatorPage();
  const frames = new Set();
  const scheduleFrame = fn => { frames.add(fn); return () => frames.delete(fn); };
  const flush = () => { while (frames.size) for (const fn of [...frames]) { frames.delete(fn); fn(); } };
  document.hasFocus = () => false;
  const window = { addEventListener() {}, navigator: {}, getComputedStyle: () => ({ getPropertyValue: () => "" }) };
  const metadata = createProjectPageMetadata({ document, window, scheduleFrame, send() {} });
  metadata.setProjectName("Repo");
  // The production wiring: the strip subscribes to the derived summary, as in app.js.
  const appSource = readFileSync(resolve(here, "../app.js"), "utf8");
  assert.deepEqual(appSource.match(/statusStrip\.watchSummary\([A-Za-z]+\)/g), ["statusStrip.watchSummary(projectAgentSummaryModel)"],
    "the strip reads only the derived operator summary");
  const unsubscribe = subscribeOperatorSummary(document, metadata.summary);
  const strip = () => {
    const summary = metadata.summary.read();
    applyTelemetryCounts(document, { running: summary.running, idle: summary.idle, waiting: summary.block, error: summary.error });
  };
  const inputs = [
    { aggregate: { running_count: 3, block_count: 2, idle_count: 1, error_count: 0 },
      monitor: { status: { enabled: true, state: "active" }, counts: { queue: 4, active: 1, maxActive: 2 },
        decisionAttention: { count: 2, summary: "Awaiting attention 2 | Needs human 1 | Review holds 1 | PM steering 0" } },
      stuck: "Ship change: Await review" },
    { aggregate: { running_count: 0, block_count: 5, idle_count: 0, error_count: 1 },
      monitor: { status: { enabled: true, state: "active" }, counts: { queue: 0, active: 0, maxActive: 2 },
        decisionAttention: { count: 0, summary: "Awaiting attention 0 | Needs human 0 | Review holds 0 | PM steering 0" } },
      stuck: "" },
  ];
  for (const [index, { aggregate, monitor, stuck }] of inputs.entries()) {
    metadata.update({ ...aggregate, unread: false, revision: index + 1 });
    metadata.applyMonitor(monitor);
    metadata.applyStuck(stuck);
    flush(); strip(); await new Promise(resolve => setTimeout(resolve, 100)); flush();
    const derived = metadata.summary.read();
    const [, titleRunning, titleBlock] = document.title.match(/(\d+) running · (\d+) needs? you/);
    const shown = {
      running: [titleRunning, document.getElementById("op-strip-running").textContent],
      block: [titleBlock, document.getElementById("op-strip-waiting").textContent],
      stuck: [document.querySelector(".op-status-strip__cell--waiting").title],
    };
    for (const [key, values] of Object.entries(shown)) {
      assert.equal(new Set(values).size, 1, `${key} differs between surfaces: ${JSON.stringify(values)}`);
    }
    assert.deepEqual(shown.running[0], String(derived.running));
    assert.deepEqual(shown.block[0], String(derived.block));
    assert.equal(shown.stuck[0], derived.stuck);
    const queueView = document.getElementById("op-strip-issue-monitor-value").textContent;
    assert.equal(queueView, `Running · ${derived.queued} queued · ${derived.active} of ${derived.maxActive} active`,
      "the strip queue counts are the derived counts");
    assert.ok(document.getElementById("op-strip-issue-monitor").title.includes(derived.awaitingDecision.summary),
      "the strip attention is the derived awaiting-decision summary");
  }
  unsubscribe();
});

// runtime-health-status-strip FR-007: a finger does not point, so a press opens
// the detail too.
test("pressing the Load cell opens its detail", async () => {
  const { applyRuntimeHealth } = await importOperatorShell();
  const { document, window } = operatorPage();
  applyRuntimeHealth(document, { state: "ok", cpu_percent: 3, memory_bytes: 1024 ** 3 });
  const cell = document.getElementById("op-strip-runtime-health");
  assert.deepEqual([cell.tagName, cell.getAttribute("aria-expanded")], ["BUTTON", "false"]);
  const detail = await openLoadDetail(document, window, "click");
  assert.match(detail.textContent, /Processes/);
  assert.equal(cell.getAttribute("aria-expanded"), "true");
});
