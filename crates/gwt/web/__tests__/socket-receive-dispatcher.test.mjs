import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createAgentActivityModel } from "../agent-activity-model.js";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import {
  DEFAULT_COALESCE_KINDS,
  DEFAULT_MAX_STREAMED_BEFORE_STATE,
  coalesceEvents,
  createProjectionSpliceReceiver,
  createSocketReceiveDispatcher,
} from "../socket-receive-dispatcher.js";

const here = dirname(fileURLToPath(import.meta.url));
const dispatcherSource = readFileSync(resolve(here, "../socket-receive-dispatcher.js"), "utf8");

function manualScheduler() {
  const pending = [];
  return {
    schedule: (cb) => {
      pending.push(cb);
    },
    runOnce() {
      const cb = pending.shift();
      if (cb) cb();
    },
    runAll() {
      while (pending.length > 0) {
        const cb = pending.shift();
        cb();
      }
    },
    pendingCount() {
      return pending.length;
    },
  };
}

function browserScheduler(t) {
  const frames = new Map();
  const timers = new Map();
  let nextId = 0;
  for (const [key, replacement] of Object.entries({
    requestAnimationFrame: (cb) => {
      frames.set(++nextId, cb);
      return nextId;
    },
    cancelAnimationFrame: (id) => frames.delete(id),
  })) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value: replacement });
    t.after(() => {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    });
  }
  t.mock.method(globalThis, "setTimeout", (cb, delay) => {
    timers.set(++nextId, { cb, delay });
    return nextId;
  });
  t.mock.method(globalThis, "clearTimeout", (id) => timers.delete(id));
  return { frames, timers };
}

test("default scheduler advances state while animation frames are suspended", (t) => {
  const received = [];
  const { frames, timers } = browserScheduler(t);
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    now: () => 0,
  });

  dispatcher.handle({ data: JSON.stringify({ kind: "workspace_state", revision: 1 }) });
  dispatcher.handle({ data: JSON.stringify({ kind: "workspace_state", revision: 2 }) });
  const staleFrame = frames.values().next().value;
  assert.equal(timers.size, 1, "a timer must progress the queue without a frame or focus event");
  const timer = timers.values().next().value;
  assert.ok(timer.delay <= 1000, "fallback must be scheduled within the AC-13 bound");
  timer.cb();

  assert.deepEqual(received, [{ kind: "workspace_state", revision: 2 }]);
  assert.equal(frames.size, 0, "timer winner cancels the suspended frame");
  staleFrame();
  assert.equal(received.length, 1, "a late frame cannot repeat delivery");

  const tasks = [];
  for (const [key, replacement] of Object.entries({
    document: { hidden: true },
    MessageChannel: class {
      constructor() {
        this.closed = 0;
        this.posted = 0;
        this.port1 = { onmessage: null, close: () => this.closed++ };
        this.port2 = { postMessage: () => this.posted++, close: () => this.closed++ };
        tasks.push(this);
      }
    },
  })) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value: replacement });
    t.after(() => {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    });
  }
  t.after(() => dispatcher.dispose());
  dispatcher.handle({ data: JSON.stringify({ kind: "workspace_state", revision: 3 }) });
  dispatcher.handle({ data: JSON.stringify({ kind: "workspace_state", revision: 4 }) });
  assert.equal(tasks.length, 1, "hidden input must schedule a yielding task without timer/frame progress");
  assert.equal(tasks[0].posted, 1);
  assert.equal(timers.size + frames.size, 0, "hidden delivery must not depend on clamped timers or suspended frames");
  tasks[0].port1.onmessage();
  assert.deepEqual(received, [{ kind: "workspace_state", revision: 2 }, { kind: "workspace_state", revision: 4 }]);
  assert.equal(tasks[0].closed, 2, "delivery closes both task ports");
  dispatcher.enqueue({ kind: "workspace_state", revision: 5 });
  const staleTask = tasks[1].port1.onmessage;
  dispatcher.dispose();
  assert.equal(tasks[1].closed, 2, "dispose closes both pending task ports");
  staleTask();
  assert.equal(received.length, 2, "a disposed task cannot deliver stale input");
});

test("animation frame winner cancels its fallback timer", (t) => {
  const received = [];
  const { frames, timers } = browserScheduler(t);
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    now: () => 0,
  });
  dispatcher.enqueue({ kind: "terminal_output", data: "a" });
  assert.equal(timers.size, 1);
  const staleTimer = timers.values().next().value.cb;
  frames.values().next().value();

  assert.equal(timers.size, 0, "normal frame delivery leaves no timer behind");
  staleTimer();
  assert.deepEqual(received, [{ kind: "terminal_output", data: "a" }]);
});

test("idempotent kinds collapse to the most recent occurrence", () => {
  const queue = [
    { kind: "workspace_state", n: 1 },
    { kind: "terminal_output", id: "a", data: "x" },
    { kind: "workspace_state", n: 2 },
    { kind: "active_work_projection", v: 1 },
    { kind: "workspace_state", n: 3 },
    { kind: "active_work_projection", v: 2 },
  ];

  const coalesced = coalesceEvents(queue, DEFAULT_COALESCE_KINDS);
  assert.deepEqual(coalesced, [
    { kind: "terminal_output", id: "a", data: "x" },
    { kind: "workspace_state", n: 3 },
    { kind: "active_work_projection", v: 2 },
  ]);
});

test("non-coalesce kinds preserve order and multiplicity", () => {
  const queue = [
    { kind: "terminal_output", data: "a" },
    { kind: "terminal_output", data: "b" },
    { kind: "notification", id: 1 },
    { kind: "terminal_output", data: "c" },
    { kind: "notification", id: 2 },
  ];

  const coalesced = coalesceEvents(queue, DEFAULT_COALESCE_KINDS);
  assert.deepEqual(coalesced, queue);
});

test("terminal snapshots preserve workspace identity and following output order", () => {
  const queue = [
    { kind: "workspace_state", session: "old" },
    { kind: "terminal_output", id: "agent", data: "old output" },
    { kind: "workspace_state", session: "new" },
    { kind: "active_work_projection", session: "new" },
    { kind: "terminal_snapshot", id: "agent", data: "new snapshot" },
    { kind: "terminal_output", id: "agent", data: "new output" },
  ];

  assert.deepEqual(coalesceEvents(queue), queue);
});

// These fence tests exercise caller-supplied scoped outcomes independently
// of the production census snapshot's default ordered-state policy.
const SAMPLE_ORDERED_STATE_KINDS = new Set([
  "project_scoped_notice",
  "project_scoped_alert",
]);

test("project snapshots stay after the workspace state that activates their project", () => {
  const workspace = {
    kind: "workspace_state",
    workspace: { active_tab_id: "project-b" },
  };
  const candidates = {
    kind: "project_scoped_notice",
    project_root: "/projects/b",
    candidates: [{ id: "impr-b" }],
  };
  const otherProjectCandidates = {
    kind: "project_scoped_notice",
    project_root: "/projects/a",
    candidates: [{ id: "impr-a" }],
  };

  assert.deepEqual(
    coalesceEvents(
      [workspace, otherProjectCandidates, candidates],
      DEFAULT_COALESCE_KINDS,
      { orderedStateKinds: SAMPLE_ORDERED_STATE_KINDS },
    ),
    [workspace, otherProjectCandidates, candidates],
    "project-scoped snapshots must preserve multiplicity without overtaking activation state",
  );
});

test("project action outcomes stay behind the workspace activation fence", () => {
  const workspace = {
    kind: "workspace_state",
    workspace: { active_tab_id: "project-b" },
  };
  const staleError = {
    kind: "project_scoped_alert",
    project_root: "/projects/a",
    message: "stale project error",
  };
  const candidates = {
    kind: "project_scoped_notice",
    project_root: "/projects/b",
    candidates: [{ id: "impr-b" }],
  };

  assert.deepEqual(
    coalesceEvents([workspace, staleError, candidates], DEFAULT_COALESCE_KINDS, {
      orderedStateKinds: SAMPLE_ORDERED_STATE_KINDS,
    }),
    [workspace, staleError, candidates],
    "the active-project fence must run before scoped action outcomes",
  );
});

test("latest workspace activation stays ahead of outcomes across rapid project switches", () => {
  const workspaceB = {
    kind: "workspace_state",
    workspace: { active_tab_id: "project-b" },
  };
  const staleError = {
    kind: "project_scoped_alert",
    project_root: "/projects/a",
    message: "stale project error",
  };
  const workspaceC = {
    kind: "workspace_state",
    workspace: { active_tab_id: "project-c" },
  };
  const candidatesC = {
    kind: "project_scoped_notice",
    project_root: "/projects/c",
    candidates: [{ id: "impr-c" }],
  };

  assert.deepEqual(
    coalesceEvents(
      [workspaceB, staleError, workspaceC, candidatesC],
      DEFAULT_COALESCE_KINDS,
      { orderedStateKinds: SAMPLE_ORDERED_STATE_KINDS },
    ),
    [workspaceC, staleError, candidatesC],
    "the surviving activation must update the frontend fence before stale outcomes",
  );
});

test("default coalescing policy mirrors backend latest-wins event policy", () => {
  for (const kind of [
    "workspace_state",
    "active_work_projection",
    "window_list",
    "runtime_health",
    "project_index_status",
    "launch_wizard_state",
    "update_state",
  ]) {
    assert.equal(
      DEFAULT_COALESCE_KINDS.has(kind),
      true,
      `${kind} should collapse to the latest event`,
    );
  }

  for (const kind of [
    "terminal_output",
    "terminal_snapshot",
    "runtime_hook_event",
    "local_agent_activity",
  ]) {
    assert.equal(
      DEFAULT_COALESCE_KINDS.has(kind),
      false,
      `${kind} must preserve delivery semantics`,
    );
  }
});

test("runtime_health collapses to the latest snapshot", () => {
  const queue = [
    { kind: "runtime_health", snapshot: { cpu_percent: 10 } },
    { kind: "terminal_output", id: "shell", data: "echo" },
    { kind: "runtime_health", snapshot: { cpu_percent: 42 } },
  ];

  const coalesced = coalesceEvents(queue, DEFAULT_COALESCE_KINDS);
  assert.deepEqual(coalesced, [
    { kind: "terminal_output", id: "shell", data: "echo" },
    { kind: "runtime_health", snapshot: { cpu_percent: 42 } },
  ]);
});

test("launch_wizard_state null tombstone wins during coalescing", () => {
  const coalesced = coalesceEvents(
    [
      { kind: "launch_wizard_state", wizard: { id: "wizard-1" } },
      { kind: "terminal_output", id: "agent", data: "ready" },
      { kind: "launch_wizard_state", wizard: null },
    ],
    DEFAULT_COALESCE_KINDS,
  );

  assert.deepEqual(coalesced, [
    { kind: "terminal_output", id: "agent", data: "ready" },
    { kind: "launch_wizard_state", wizard: null },
  ]);
});

test("dispatcher flushes once per frame and renders only the latest workspace_state", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
  });

  for (let i = 0; i < 100; i += 1) {
    dispatcher.enqueue({ kind: "workspace_state", revision: i });
  }
  assert.equal(received.length, 0, "no synchronous receive() calls");
  assert.equal(scheduler.pendingCount(), 1, "one frame scheduled");

  scheduler.runOnce();
  assert.equal(received.length, 1, "only the latest workspace_state reaches receive()");
  assert.deepEqual(received[0], { kind: "workspace_state", revision: 99 });
});

test("ordered terminal_output stream is delivered in arrival order", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
  });

  for (let i = 0; i < 50; i += 1) {
    dispatcher.enqueue({ kind: "terminal_output", id: "shell", data: String(i) });
  }
  scheduler.runOnce();

  assert.equal(received.length, 50, "every terminal_output reaches receive()");
  assert.equal(received[0].data, "0");
  assert.equal(received[49].data, "49");
});

test("budget overflow defers remaining events to the next frame", () => {
  const received = [];
  const scheduler = manualScheduler();
  let virtualClock = 0;
  const dispatcher = createSocketReceiveDispatcher({
    receive: () => {
      virtualClock += 5; // simulate 5ms per receive
    },
    schedule: scheduler.schedule,
    now: () => virtualClock,
    budgetMs: 8,
  });
  // Wrap receive so we can also record what was processed.
  const inner = dispatcher;
  inner.enqueue({ kind: "terminal_output", data: "a" });
  inner.enqueue({ kind: "terminal_output", data: "b" });
  inner.enqueue({ kind: "terminal_output", data: "c" });

  scheduler.runOnce();
  // After 2 events, virtualClock = 10ms > 8ms budget, so 3rd event is deferred.
  assert.equal(scheduler.pendingCount(), 1, "remaining events scheduled for next frame");
  scheduler.runOnce();
  assert.equal(scheduler.pendingCount(), 0, "all events drained across two frames");
});

test("budget deferral moves only linear work for growing backlogs", (t) => {
  for (const count of [64, 256, 1024]) {
    const scheduler = manualScheduler();
    const received = [];
    let clock = 0;
    let moved = 0;
    const unshift = Array.prototype.unshift;
    const slice = Array.prototype.slice;
    const concat = Array.prototype.concat;
    const dispatcher = createSocketReceiveDispatcher({
      receive(event) { received.push(event.index); clock += 10; },
      schedule: scheduler.schedule,
      now: () => clock,
    });
    for (let index = 0; index < count; index += 1) {
      dispatcher.enqueue({ kind: "terminal_output", index });
    }
    // Count copied/shifted elements rather than timing the runner. A repeated
    // single-item prepend performs 1+2+...+N moves; bulk copies stay linear.
    Array.prototype.unshift = function (...items) {
      moved += this.length + items.length;
      return unshift.apply(this, items);
    };
    Array.prototype.slice = function (start = 0, end = this.length) {
      const result = slice.call(this, start, end);
      moved += result.length;
      return result;
    };
    Array.prototype.concat = function (...items) {
      const result = concat.apply(this, items);
      moved += result.length;
      return result;
    };
    try { scheduler.runOnce(); }
    finally {
      Array.prototype.unshift = unshift;
      Array.prototype.slice = slice;
      Array.prototype.concat = concat;
    }
    assert.ok(moved <= count * 4, `${count} entries required ${moved} element moves`);
    t.diagnostic(`${count} queued entries: ${moved} copied/shifted elements in one budgeted flush`);
    assert.equal(dispatcher.pendingCount(), count - 1);
    scheduler.runAll();
    assert.deepEqual(received, Array.from({ length: count }, (_, index) => index));
  }
});

test("overflow replaces a bounded backlog with one snapshot recovery", () => {
  const scheduler = manualScheduler();
  const received = [];
  const recovery = [];
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
    maxQueueSize: 8,
    onResync(reason) {
      recovery.push(reason);
      dispatcher.enqueue({ kind: "terminal_snapshot", id: "pane", revision: 99 });
    },
  });
  for (let index = 0; index < 1000; index += 1) {
    if (index % 2) dispatcher.handle({ data: JSON.stringify({ kind: "terminal_output", index }) });
    else dispatcher.enqueue({ kind: "terminal_output", index });
    assert.ok(dispatcher.pendingCount() <= 8, "all inbound paths share the limit");
  }
  scheduler.runAll();
  assert.deepEqual(recovery, ["overflow"]);
  assert.deepEqual(received, [{ kind: "terminal_snapshot", id: "pane", revision: 99 }]);
});

test("resume discards stale frames before requesting authoritative state and dispose cancels delivery", () => {
  const scheduler = manualScheduler();
  const received = [];
  const recovery = [];
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
    onResync: (reason) => recovery.push(reason),
  });
  dispatcher.enqueue({ kind: "terminal_output", data: "stale" });
  dispatcher.resume();
  dispatcher.enqueue({ kind: "terminal_snapshot", data: "fresh" });
  scheduler.runAll();
  assert.deepEqual(recovery, ["visible"]);
  assert.deepEqual(received, [{ kind: "terminal_snapshot", data: "fresh" }]);
  dispatcher.enqueue({ kind: "terminal_output", data: "old socket" });
  dispatcher.dispose();
  dispatcher.resume();
  scheduler.runAll();
  assert.equal(received.length, 1);
  assert.equal(recovery.length, 1);
  assert.equal(dispatcher.pendingCount(), 0);
});

test("handle() accepts both WebSocket message events and pre-parsed payloads", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
  });

  dispatcher.handle({ data: JSON.stringify({ kind: "notification", id: 1 }) });
  dispatcher.handle({ kind: "notification", id: 2 });
  scheduler.runOnce();

  assert.deepEqual(received, [
    { kind: "notification", id: 1 },
    { kind: "notification", id: 2 },
  ]);
});

test("handle() defers string WebSocket JSON.parse until scheduled flush", () => {
  const received = [];
  const scheduler = manualScheduler();
  const originalParse = JSON.parse;
  let parseCalls = 0;
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
  });

  JSON.parse = (source, reviver) => {
    parseCalls += 1;
    return originalParse.call(JSON, source, reviver);
  };
  try {
    dispatcher.handle({
      data: JSON.stringify({ kind: "terminal_output", id: "shell", data: "0" }),
    });

    assert.equal(parseCalls, 0, "string handle() must not parse synchronously");
    assert.equal(received.length, 0, "receive remains deferred until flush");
    assert.equal(scheduler.pendingCount(), 1, "one frame is scheduled");

    scheduler.runOnce();

    assert.equal(parseCalls, 1, "flush parses the raw payload before receive()");
    assert.deepEqual(received, [
      { kind: "terminal_output", id: "shell", data: "0" },
    ]);
  } finally {
    JSON.parse = originalParse;
  }
});

test("string idempotent events coalesce before full JSON.parse", () => {
  const received = [];
  const scheduler = manualScheduler();
  const originalParse = JSON.parse;
  let parseCalls = 0;
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
  });

  JSON.parse = (source, reviver) => {
    parseCalls += 1;
    return originalParse.call(JSON, source, reviver);
  };
  try {
    for (let i = 0; i < 25; i += 1) {
      dispatcher.handle({
        data: JSON.stringify({ kind: "workspace_state", revision: i }),
      });
    }

    assert.equal(parseCalls, 0, "queued raw strings must not parse during handle()");
    scheduler.runOnce();

    assert.equal(parseCalls, 1, "only the latest coalesced state is parsed");
    assert.deepEqual(received, [{ kind: "workspace_state", revision: 24 }]);
  } finally {
    JSON.parse = originalParse;
  }
});

test("raw live census reaches its timestamp authority before an older empty replay", () => {
  const scheduler = manualScheduler(), received = [];
  const { model, applyAgentActivitySnapshot } = createAgentActivityModel("project");
  const fresh = { project_key: "project", host_id: "host", observed_at: "2026-10-26T02:25:02.118Z",
    agents: [{ window_id: "one", session_id: "session", runtime_incarnation: 4, issue_number: 4777, is_pm: false }] };
  const old = { ...fresh, observed_at: "2026-10-26T02:25:01.666Z", agents: [] };
  const dispatcher = createSocketReceiveDispatcher({ schedule: scheduler.schedule, now: () => 0,
    receive(event) { received.push(event); applyAgentActivitySnapshot(event.activity ?? event.projection?.local_agent_activity); } });
  for (const event of [{ kind: "local_agent_activity", activity: fresh }, { kind: "workspace_state" },
    { kind: "local_agent_activity", activity: old }, { kind: "active_work_projection", projection: { local_agent_activity: old } }]) {
    dispatcher.handle({ data: JSON.stringify(event) });
  }
  scheduler.runAll();
  assert.equal(received[0].kind, "workspace_state", "activate the project before scoped observations");
  assert.equal(model.read().count, 1, "an older replay cannot discard unseen live proof in the receive buffer");
  assert.deepEqual(received.filter(event => event.kind === "local_agent_activity").map(event => event.activity.observed_at),
    [fresh.observed_at, old.observed_at], "both observations reach the model in arrival order");
  dispatcher.handle({ data: JSON.stringify({ kind: "local_agent_activity", activity: { ...fresh, observed_at: "2026-10-26T02:25:03.000Z", agents: null } }) });
  dispatcher.handle({ data: JSON.stringify({ kind: "local_agent_activity", activity: fresh }) });
  scheduler.runAll();
  assert.equal(model.read().count, null, "new observed unknown must reach the same timestamp authority");
  dispatcher.dispose(); model.dispose();
});

test("flushNow synchronously drains pending events without waiting for the scheduler", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
  });

  dispatcher.enqueue({ kind: "workspace_state", revision: 1 });
  dispatcher.enqueue({ kind: "workspace_state", revision: 2 });
  dispatcher.flushNow();

  assert.equal(received.length, 1);
  assert.equal(received[0].revision, 2);

  dispatcher.enqueue({ kind: "workspace_state", revision: 3 });
  scheduler.runOnce();
  assert.equal(received.length, 1, "the old callback cannot drain a newly scheduled queue");
  scheduler.runOnce();
  assert.equal(received[1].revision, 3);
});

// Issue #2698 PR 3 — terminal_output (streamed) flushes ahead of
// idempotent kinds within the same rAF tick. Backend state
// broadcasts (workspace_state, etc.) can pile up while the user is
// typing; without prioritization, terminal echo waits behind a
// heavy renderWorkspaceState call and the user feels keystroke lag.

test("streamed events flush before idempotent kinds even when idempotent arrived first", () => {
  const queue = [
    { kind: "workspace_state", n: 1 },
    { kind: "workspace_state", n: 2 },
    { kind: "terminal_output", id: "shell", data: "echo" },
    { kind: "active_work_projection", v: 1 },
  ];

  const coalesced = coalesceEvents(queue, DEFAULT_COALESCE_KINDS);
  assert.deepEqual(coalesced, [
    { kind: "terminal_output", id: "shell", data: "echo" },
    { kind: "workspace_state", n: 2 },
    { kind: "active_work_projection", v: 1 },
  ]);
});

test("multiple streamed events maintain relative order, then idempotent follows", () => {
  const queue = [
    { kind: "workspace_state", n: 1 },
    { kind: "terminal_output", id: "a", data: "x" },
    { kind: "notification", id: 1 },
    { kind: "workspace_state", n: 2 },
    { kind: "terminal_output", id: "a", data: "y" },
    { kind: "active_work_projection", v: 5 },
  ];

  const coalesced = coalesceEvents(queue, DEFAULT_COALESCE_KINDS);
  assert.deepEqual(coalesced, [
    { kind: "terminal_output", id: "a", data: "x" },
    { kind: "notification", id: 1 },
    { kind: "terminal_output", id: "a", data: "y" },
    { kind: "workspace_state", n: 2 },
    { kind: "active_work_projection", v: 5 },
  ]);
});

test("runtime status keeps its position relative to the surviving workspace snapshot", () => {
  const starting = { kind: "workspace_state", status: "starting" };
  const idle = { kind: "terminal_status", id: "pm", status: "idle" };
  const running = { kind: "window_state", window_id: "pm", state: "running" };
  const scheduler = manualScheduler(), received = [];
  const dispatcher = createSocketReceiveDispatcher({
    receive: event => received.push(event), schedule: scheduler.schedule, now: () => 0,
  });
  for (const event of [starting, idle]) dispatcher.handle({ data: JSON.stringify(event) });
  scheduler.runAll();
  assert.deepEqual(received, [starting, idle], "SessionStart Idle must not be rolled back to Starting");
  received.length = 0;
  for (const event of [idle, starting, running]) dispatcher.handle({ data: JSON.stringify(event) });
  scheduler.runAll();
  assert.deepEqual(received, [idle, starting, running], "a newer snapshot and later hook retain their order");
  dispatcher.dispose();
});

test("idempotent state is delivered after a bounded streamed chunk during heavy backlog", () => {
  const queue = [];
  for (let i = 0; i < 500; i += 1) {
    queue.push({ kind: "terminal_output", id: "shell", data: String(i) });
  }
  queue.push({ kind: "workspace_state", revision: 7 });

  const coalesced = coalesceEvents(queue, DEFAULT_COALESCE_KINDS, {
    maxStreamedBeforeState: DEFAULT_MAX_STREAMED_BEFORE_STATE,
  });
  const stateIndex = coalesced.findIndex(
    (event) => event.kind === "workspace_state",
  );
  const streamed = coalesced.filter((event) => event.kind === "terminal_output");

  assert.equal(stateIndex, DEFAULT_MAX_STREAMED_BEFORE_STATE);
  assert.ok(500 / stateIndex >= 10);
  assert.equal(streamed.length, 500);
  assert.equal(streamed[0].data, "0");
  assert.equal(streamed[499].data, "499");
});

test("small streamed bursts still flush before idempotent state", () => {
  const queue = [];
  for (let i = 0; i < 4; i += 1) {
    queue.push({ kind: "terminal_output", id: "shell", data: String(i) });
  }
  queue.push({ kind: "workspace_state", revision: 1 });

  const coalesced = coalesceEvents(queue, DEFAULT_COALESCE_KINDS, {
    maxStreamedBeforeState: DEFAULT_MAX_STREAMED_BEFORE_STATE,
  });

  assert.deepEqual(
    coalesced.map((event) => event.kind),
    [
      "terminal_output",
      "terminal_output",
      "terminal_output",
      "terminal_output",
      "workspace_state",
    ],
  );
});

test("dispatcher threads streamed chunk budget into receive order", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
    maxStreamedBeforeState: 2,
  });

  for (let i = 0; i < 5; i += 1) {
    dispatcher.enqueue({
      kind: "terminal_output",
      id: "shell",
      data: String(i),
    });
  }
  dispatcher.enqueue({ kind: "workspace_state", revision: 1 });
  scheduler.runOnce();

  assert.deepEqual(
    received.map((event) => `${event.kind}:${event.data ?? event.revision}`),
    [
      "terminal_output:0",
      "terminal_output:1",
      "workspace_state:1",
      "terminal_output:2",
      "terminal_output:3",
      "terminal_output:4",
    ],
  );
});

test("dispatcher delivers terminal_output ahead of pending workspace_state in the same flush", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
  });

  // 20 idempotent state updates piled up before a single terminal echo.
  for (let i = 0; i < 20; i += 1) {
    dispatcher.enqueue({ kind: "workspace_state", revision: i });
  }
  dispatcher.enqueue({ kind: "terminal_output", id: "shell", data: "a" });
  scheduler.runOnce();

  assert.equal(received.length, 2, "coalesced workspace_state + 1 terminal_output");
  assert.equal(received[0].kind, "terminal_output", "echo lands first");
  assert.equal(received[1].kind, "workspace_state", "state update follows");
});

test("dispatcher emits sanitized trace metadata for parse and receive timing", () => {
  const traces = [];
  const scheduler = manualScheduler();
  let virtualClock = 0;
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => {
      assert.equal(event.data, "must-not-leak");
      virtualClock += 4;
    },
    schedule: scheduler.schedule,
    now: () => virtualClock,
    onTrace: (kind, fields) => traces.push({ kind, ...fields }),
  });

  dispatcher.handle({
    data: JSON.stringify({ kind: "terminal_output", data: "must-not-leak" }),
  });
  scheduler.runOnce();

  assert.deepEqual(
    traces.map((trace) => trace.kind),
    ["ws_message", "ws_flush_start", "ws_receive", "ws_flush_end"],
  );
  assert.equal(traces[0].event_kind, "terminal_output");
  assert.equal(traces[2].event_kind, "terminal_output");
  assert.equal(traces[2].duration_ms, 4);
  assert.equal(JSON.stringify(traces).includes("must-not-leak"), false);
});

test("dispatcher builds trace metadata lazily", () => {
  assert.match(dispatcherSource, /function\s+trace\(\s*kind,\s*fieldsFactory/);
  assert.doesNotMatch(
    dispatcherSource,
    /trace\(\s*["']ws_[^"']+["']\s*,\s*\{/,
    "trace call sites must pass factories so inactive tracing skips field allocation",
  );
});

test("dispatcher skips trace callbacks while shouldTrace is false", () => {
  const traces = [];
  const received = [];
  const scheduler = manualScheduler();
  let shouldTrace = false;
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => received.push(event),
    schedule: scheduler.schedule,
    now: () => 0,
    onTrace: (kind, fields) => traces.push({ kind, ...fields }),
    shouldTrace: () => shouldTrace,
  });

  for (let i = 0; i < 25; i += 1) {
    dispatcher.handle({
      data: JSON.stringify({ kind: "terminal_output", id: "shell", data: String(i) }),
    });
  }
  scheduler.runOnce();

  assert.equal(received.length, 25);
  assert.deepEqual(traces, [], "inactive tracing must not call onTrace");

  shouldTrace = true;
  dispatcher.handle({
    data: JSON.stringify({ kind: "terminal_output", id: "shell", data: "active" }),
  });
  scheduler.runOnce();

  assert.deepEqual(
    traces.map((trace) => trace.kind),
    ["ws_message", "ws_flush_start", "ws_receive", "ws_flush_end"],
    "trace events must resume once shouldTrace returns true",
  );
});

// Issue #3365 — swallowed receive() failures must become visible. The
// dispatcher keeps continuing with the remaining events (a poisoned event
// must not stall the stream), but it now reports each failure through
// `onReceiveError` so app.js can surface a degradation banner instead of a
// console-only warn.
test("onReceiveError reports a throwing receive and the flush continues", () => {
  const received = [];
  const errors = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => {
      if (event.kind === "workspace_state") {
        throw new Error("render exploded");
      }
      received.push(event);
    },
    schedule: scheduler.schedule,
    now: () => 0,
    onReceiveError: (error, eventKind) => errors.push({ error, eventKind }),
  });

  dispatcher.enqueue({ kind: "workspace_state", revision: 1 });
  dispatcher.enqueue({ kind: "terminal_output", id: "shell", data: "still alive" });
  scheduler.runOnce();

  assert.equal(received.length, 1, "events after the failure must still be delivered");
  assert.equal(received[0].kind, "terminal_output");
  assert.equal(errors.length, 1);
  assert.equal(errors[0].eventKind, "workspace_state");
  assert.match(String(errors[0].error), /render exploded/);
});

test("a failed terminal receive discards the torn stream and requests one snapshot recovery", () => {
  for (const kind of ["terminal_output", "terminal_snapshot"]) {
    const scheduler = manualScheduler();
    const received = [], errors = [], recovery = [];
    const dispatcher = createSocketReceiveDispatcher({
      receive(event) {
        if (event.data === "failed") {
          dispatcher.enqueue({ kind: "terminal_output", data: "reentrant suffix" });
          throw new Error("terminal subscriber failed");
        }
        received.push(event.data);
      },
      schedule: scheduler.schedule,
      now: () => 0,
      onReceiveError: (error, eventKind) => errors.push(eventKind),
      onResync(reason) {
        recovery.push(reason);
        dispatcher.enqueue({ kind: "terminal_snapshot", data: "fresh snapshot" });
      },
    });
    dispatcher.handle({ data: JSON.stringify({ kind, data: "failed" }) });
    dispatcher.enqueue({ kind: "terminal_output", data: "queued suffix" });
    scheduler.runOnce();
    dispatcher.enqueue({ kind: "terminal_output", data: "intervening suffix" });
    scheduler.runAll();
    assert.deepEqual(errors, [kind]);
    assert.deepEqual(recovery, ["receive-error"]);
    assert.deepEqual(received, ["fresh snapshot"]);
  }
});

test("onReceiveError receives the kind hint for raw string payloads", () => {
  const errors = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: () => {
      throw new Error("boom");
    },
    schedule: scheduler.schedule,
    now: () => 0,
    onReceiveError: (error, eventKind) => errors.push(eventKind),
  });

  dispatcher.handle({ data: JSON.stringify({ kind: "window_list", windows: [] }) });
  scheduler.runOnce();

  assert.deepEqual(errors, ["window_list"]);
});

test("a throwing onReceiveError does not break the flush", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => {
      if (event.kind === "workspace_state") {
        throw new Error("render exploded");
      }
      received.push(event);
    },
    schedule: scheduler.schedule,
    now: () => 0,
    onReceiveError: () => {
      throw new Error("reporter exploded");
    },
  });

  dispatcher.enqueue({ kind: "workspace_state", revision: 1 });
  dispatcher.enqueue({ kind: "terminal_output", id: "shell", data: "still alive" });
  assert.doesNotThrow(() => scheduler.runOnce());
  assert.equal(received.length, 1);
});

test("a throwing receive without onReceiveError keeps the legacy warn-and-continue path", () => {
  const received = [];
  const scheduler = manualScheduler();
  const dispatcher = createSocketReceiveDispatcher({
    receive: (event) => {
      if (event.kind === "workspace_state") {
        throw new Error("render exploded");
      }
      received.push(event);
    },
    schedule: scheduler.schedule,
    now: () => 0,
  });

  dispatcher.enqueue({ kind: "workspace_state", revision: 1 });
  dispatcher.enqueue({ kind: "terminal_output", id: "shell", data: "still alive" });
  assert.doesNotThrow(() => scheduler.runOnce());
  assert.equal(received.length, 1);
});

// Issue #8121: the wire layout mirrors project_transport/projection_splice.rs.
function spliceFrame(channel, baseSeq, seq, size, ops) {
  const encoder = new TextEncoder();
  const parts = [];
  for (const op of ops) {
    if (typeof op === "string") {
      const raw = encoder.encode(op);
      const head = new DataView(new ArrayBuffer(5));
      head.setUint8(0, 1);
      head.setUint32(1, raw.length, true);
      parts.push(new Uint8Array(head.buffer), raw);
    } else {
      const copy = new DataView(new ArrayBuffer(9));
      copy.setUint8(0, 0);
      copy.setUint32(1, op[0], true);
      copy.setUint32(5, op[1], true);
      parts.push(new Uint8Array(copy.buffer));
    }
  }
  const header = new DataView(new ArrayBuffer(25));
  [0x47, 0x57, 0x50, 0x01].forEach((byte, index) => header.setUint8(index, byte));
  header.setUint8(4, channel);
  header.setBigUint64(5, BigInt(baseSeq), true);
  header.setBigUint64(13, BigInt(seq), true);
  header.setUint32(21, size, true);
  const wire = new Uint8Array(25 + parts.reduce((sum, part) => sum + part.length, 0));
  wire.set(new Uint8Array(header.buffer), 0);
  let at = 25;
  for (const part of parts) {
    wire.set(part, at);
    at += part.length;
  }
  return wire.buffer;
}

const utf8Length = (text) => new TextEncoder().encode(text).length;

test("projection splices rebuild each kind from its own preceding frame", () => {
  const receiver = createProjectionSpliceReceiver();
  const full = '{"kind":"active_work_projection","value":"日本語1"}';
  const roster = '{"kind":"agent_roster","value":"a"}';
  receiver.text(full);
  receiver.text('{"kind":"provider_usage"}');
  receiver.text(roster);

  // "…日本語" is 9 UTF-8 bytes: offsets count bytes, not UTF-16 units.
  const prefix = utf8Length('{"kind":"active_work_projection","value":"日本語');
  const next = '{"kind":"active_work_projection","value":"日本語2"}';
  assert.equal(
    receiver.binary(spliceFrame(1, 1, 2, utf8Length(next), [[0, prefix], "2", [prefix + 1, 2]])),
    next,
  );
  // The rebuilt text is the base of the following splice on that channel.
  const third = '{"kind":"active_work_projection","value":"日本語3"}';
  assert.equal(
    receiver.binary(spliceFrame(1, 2, 3, utf8Length(third), [[0, prefix], "3", [prefix + 1, 2]])),
    third,
  );
  const rosterNext = '{"kind":"agent_roster","value":"b"}';
  assert.equal(
    receiver.binary(spliceFrame(3, 1, 2, utf8Length(rosterNext), [[0, 32], "b", [33, 2]])),
    rosterNext,
  );
  // A plain text of a tracked kind advances that channel's sequence.
  receiver.text(full);
  assert.equal(
    receiver.binary(spliceFrame(1, 4, 5, utf8Length(next), [[0, prefix], "2", [prefix + 1, 2]])),
    next,
  );
});

test("projection splices reject frames that do not continue the stream", () => {
  const base = '{"kind":"active_work_projection","value":"1"}';
  const size = utf8Length(base);
  const good = [[0, 42], "2", [43, 2]];
  const cases = {
    "no base": (receiver) => receiver.binary(spliceFrame(2, 1, 2, size, good)),
    "stale base": (receiver) => receiver.binary(spliceFrame(1, 2, 3, size, good)),
    "sequence gap": (receiver) => receiver.binary(spliceFrame(1, 1, 3, size, good)),
    "copy outside base": (receiver) => receiver.binary(spliceFrame(1, 1, 2, size, [[40, 99]])),
    "short output": (receiver) => receiver.binary(spliceFrame(1, 1, 2, size, [[0, 42]])),
    "long output": (receiver) => receiver.binary(spliceFrame(1, 1, 2, 10, good)),
    "split multibyte": (receiver) => {
      receiver.text('{"kind":"active_work_projection","value":"日"}');
      return receiver.binary(spliceFrame(1, 2, 3, 45, [[0, 43], [45, 2]]));
    },
    "other kind": (receiver) => receiver.binary(
      spliceFrame(1, 1, 2, utf8Length('{"kind":"agent_roster","value":"12345678"}'),
        ['{"kind":"agent_roster","value":"12345678"}']),
    ),
    "bad magic": (receiver) => receiver.binary(new Uint8Array(40).buffer),
    "truncated": (receiver) => receiver.binary(spliceFrame(1, 1, 2, size, good).slice(0, 30)),
  };
  for (const [name, run] of Object.entries(cases)) {
    const receiver = createProjectionSpliceReceiver();
    receiver.text(base);
    assert.throws(() => run(receiver), /projection splice/, name);
  }
});
