import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import * as terminalOutput from "../terminal-output-buffer.js";

import {
  DEFAULT_CATCH_UP_BUDGET_MS,
  DEFAULT_CATCH_UP_THRESHOLD_BYTES,
  DEFAULT_MAX_CHARS_PER_FLUSH,
  DEFAULT_MAX_TOTAL_CHARS_PER_FLUSH,
  DEFAULT_MAX_WINDOWS_PER_FLUSH,
  createTerminalOutputBatcher,
} from "../terminal-output-buffer.js";

function manualScheduler() {
  const pending = [];
  return {
    schedule: (cb) => {
      pending.push(cb);
      return pending.length;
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

function cursorScheduler() {
  const pending = [];
  let head = 0;
  function compact() {
    if (head > 32 && head * 2 >= pending.length) {
      pending.splice(0, head);
      head = 0;
    }
  }
  return {
    schedule: (cb) => {
      pending.push(cb);
      return pending.length - head;
    },
    runOnce() {
      const cb = pending[head];
      if (cb) {
        head += 1;
        compact();
        cb();
      }
    },
    runAll() {
      while (head < pending.length) {
        const cb = pending[head];
        head += 1;
        compact();
        cb();
      }
    },
    pendingCount() {
      return pending.length - head;
    },
  };
}

test("RAW retention stops an oversized pane before decoding, including blocked output", () => {
  const scheduler = manualScheduler(), writes = [], failures = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxPendingBytesPerWindow: 6,
    projectForWindow: () => "cold-project",
    canWrite: () => false,
    write: (id, text) => writes.push([id, text]),
    onError: (error, id, project) => failures.push([id, project]),
  });
  assert.equal(batcher.enqueue("cold", "abcdef"), true);
  assert.equal(batcher.enqueue("cold", "g"), false);
  assert.equal(batcher.enqueue("cold", "discarded suffix"), false);
  scheduler.runAll();
  assert.deepEqual(writes, []);
  assert.deepEqual(failures, [["cold", "cold-project"]]);
  assert.equal(batcher.pendingCount(), 0);
});

test("RAW project capacity includes issued writes until their own callback completes", () => {
  const scheduler = manualScheduler(), callbacks = [], writes = [], failures = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxPendingBytesPerWindow: 6,
    maxPendingBytesPerProject: 8,
    projectForWindow: id => id === "other" ? "other-project" : "project",
    write: (id, text, done) => { writes.push([id, text]); callbacks.push(done); },
    onError: (error, id) => failures.push(id),
  });
  batcher.enqueue("one", "12345");
  scheduler.runAll(); // Moving bytes to xterm is not releasing capacity.
  assert.equal(batcher.enqueue("two", "6789"), false);
  assert.equal(batcher.enqueue("other", "ABCDE"), true);
  assert.deepEqual(failures, ["two"]);
  callbacks[0]();
  callbacks[0](); // A duplicate/late completion cannot release another write.
  batcher.clear("two");
  assert.equal(batcher.enqueue("two", "6789"), true);
  scheduler.runAll();
  assert.deepEqual(writes, [["one", "12345"], ["other", "ABCDE"], ["two", "6789"]]);
  batcher.clear("one");
  batcher.enqueue("one", "1234");
  scheduler.runAll();
  callbacks[0]();
  assert.equal(batcher.enqueue("two", "X"), false, "old callbacks must not free newer bytes");
  batcher.clear("two");
  batcher.enqueue("two", "6789");
  scheduler.runAll();
  callbacks[2](); // This write was still in flight when clear invalidated it.
  assert.equal(batcher.enqueue("one", "X"), false, "disposed write callbacks cannot free a new account");
});

function staleHarness(options = {}) {
  const scheduler = manualScheduler(), shown = new Set(), writes = [], failures = [], dropped = [], refreshes = [], timers = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxPendingBytesPerWindow: 6,
    maxPendingBytesPerProject: 10,
    projectForWindow: () => "project",
    isShown: id => shown.has(id),
    canWrite: id => shown.has(id),
    write: (id, text, done) => { writes.push([id, text]); done(); },
    onError: (error, id) => failures.push(id),
    onStale: id => dropped.push(id),
    onNeedsSnapshot: id => refreshes.push(id),
    setTimer: callback => timers.push(callback),
    ...options,
  });
  return { scheduler, shown, writes, failures, dropped, refreshes, timers, batcher };
}

test("a terminal nobody looks at drops its backlog and asks for one snapshot when shown", () => {
  const { scheduler, shown, writes, failures, dropped, refreshes, batcher } = staleHarness();
  batcher.enqueue("hidden", "abcdef");
  assert.equal(batcher.enqueue("hidden", "g"), false);
  assert.equal(batcher.enqueue("hidden", "more"), false);
  scheduler.runAll();
  assert.deepEqual([failures, dropped, refreshes], [[], ["hidden"], []]);
  assert.equal(batcher.pendingCount("hidden"), 0);
  shown.add("hidden");
  batcher.schedulePending("hidden");
  batcher.schedulePending("hidden");
  assert.equal(batcher.enqueue("hidden", "torn"), false, "output before the snapshot has a gap in front of it");
  scheduler.runAll();
  assert.deepEqual([writes, refreshes], [[], ["hidden"]]);
  batcher.beginSnapshot("hidden");
  batcher.enqueue("hidden", "next");
  batcher.finishSnapshot("hidden");
  scheduler.runAll();
  assert.deepEqual([writes, refreshes, failures], [[["hidden", "next"]], ["hidden"], []]);
});

test("a hidden terminal whose snapshot still waits drops that snapshot with its backlog", () => {
  const { shown, failures, dropped, refreshes, batcher } = staleHarness();
  batcher.beginSnapshot("hidden");
  batcher.enqueue("hidden", "abcdef");
  batcher.enqueue("hidden", "g");
  assert.deepEqual([failures, dropped], [[], ["hidden"]]);
  batcher.finishSnapshot("hidden"); // The old snapshot must not bridge the gap.
  assert.equal(batcher.enqueue("hidden", "h"), false);
  shown.add("hidden");
  assert.equal(batcher.enqueue("hidden", "i"), false);
  assert.deepEqual(refreshes, ["hidden"], "output reaching a shown terminal also asks");
});

test("a snapshot that never comes ends in the recovery of a failed terminal", () => {
  const { shown, failures, refreshes, timers, batcher } = staleHarness();
  for (const id of ["answered", "silent"]) {
    batcher.enqueue(id, "abcdef");
    batcher.enqueue(id, "g");
    shown.add(id);
    batcher.schedulePending(id);
  }
  assert.deepEqual(refreshes, ["answered", "silent"]);
  batcher.beginSnapshot("answered");
  timers.forEach(callback => callback());
  assert.deepEqual(failures, ["silent"]);
});

test("a full project drops the largest hidden backlog before it fails a shown terminal", () => {
  const { scheduler, shown, writes, failures, dropped, batcher } = staleHarness();
  shown.add("shown");
  batcher.enqueue("small", "ab");
  batcher.enqueue("large", "abcdef");
  assert.equal(batcher.enqueue("shown", "wxyz"), true);
  scheduler.runAll();
  assert.deepEqual([writes, failures, dropped], [[["shown", "wxyz"]], [], ["large"]]);
  assert.equal(batcher.pendingCount("small"), 1);
});

test("a shown terminal still fails when it exceeds its own limit", () => {
  const { shown, failures, dropped, batcher } = staleHarness();
  shown.add("shown");
  batcher.enqueue("hidden", "ab");
  batcher.enqueue("shown", "abcdef");
  assert.equal(batcher.enqueue("shown", "g"), false);
  assert.deepEqual([failures, dropped], [["shown"], []]);
  assert.equal(batcher.pendingCount("hidden"), 1);
});

test("a closed terminal leaves nothing stale behind for a new one with its id", () => {
  const { shown, refreshes, batcher } = staleHarness();
  for (const forget of [() => batcher.clear("pane"), () => batcher.prune(new Set())]) {
    batcher.enqueue("pane", "abcdef");
    batcher.enqueue("pane", "g");
    forget();
    shown.add("pane");
    assert.equal(batcher.enqueue("pane", "new"), true);
    shown.clear();
    batcher.clear("pane");
  }
  assert.deepEqual(refreshes, []);
});

test("catalog pruning reclaims unmounted output without touching retained panes", () => {
  const scheduler = manualScheduler();
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxPendingBytesPerWindow: 6,
    maxPendingBytesPerProject: 8,
    canWrite: () => false,
    write() { assert.fail("unmounted output must not be written"); },
  });
  batcher.enqueue("orphan", "12345");
  batcher.enqueue("kept", "ab");
  assert.deepEqual(batcher.prune(new Set(["kept"])), ["orphan"]);
  assert.equal(batcher.enqueue("kept", "cdef"), true);
  assert.equal(batcher.pendingCount("kept"), 2);
  assert.equal(batcher.pendingCount("orphan"), 0);
  assert.deepEqual(batcher.prune(new Set(["kept"])), []);
});

test("a recovery snapshot retains its bounded suffix until success and drops a failed suffix", () => {
  const scheduler = manualScheduler(), writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxPendingBytesPerWindow: 6,
    write: (id, text, done) => { writes.push(text); done(); },
  });
  batcher.invalidate("pane", new Error("torn stream"));
  batcher.beginSnapshot("pane");
  assert.equal(batcher.enqueue("pane", "new"), true);
  scheduler.runAll();
  assert.deepEqual(writes, []);
  batcher.beginSnapshot("pane"); // A newer snapshot supersedes the suffix.
  batcher.enqueue("pane", "latest");
  batcher.finishSnapshot("pane");
  scheduler.runAll();
  assert.deepEqual(writes, ["latest"]);
  batcher.beginSnapshot("pane");
  batcher.enqueue("pane", "broken");
  batcher.invalidate("pane", new Error("snapshot decode failed"));
  assert.equal(batcher.enqueue("pane", "suffix"), false);
  batcher.beginSnapshot("pane");
  batcher.enqueue("pane", "ok");
  batcher.finishSnapshot("pane");
  scheduler.runAll();
  assert.deepEqual(writes, ["latest", "ok"]);
  batcher.beginSnapshot("pane");
  batcher.enqueue("pane", "held");
  assert.equal(batcher.enqueue("pane", "overflow"), false);
  batcher.finishSnapshot("pane"); // Old completion follows suffix overflow.
  assert.equal(batcher.enqueue("pane", "gap"), false);
});

for (const stage of ["merge", "write"]) {
  test(`${stage} failure stops the torn stream until snapshot clear`, (t) => {
    t.mock.method(console, "warn", () => {});
    const scheduler = manualScheduler();
    const writes = [], failures = [];
    const fault = new Error(`one-shot ${stage} failure`);
    let project = "source-project";
    let armed = true;
    const failOnce = (at, windowId) => {
      if (armed && stage === at && windowId === "pm") {
        armed = false;
        throw fault;
      }
    };
    const batcher = createTerminalOutputBatcher({
      schedule: scheduler.schedule,
      maxCharsPerFlush: 3,
      projectForWindow: () => project,
      mergeChunks: (chunks, id) => { failOnce("merge", id); return chunks.join(""); },
      write: (id, text) => { failOnce("write", id); writes.push([id, text]); },
      onError: (error, id, origin) => {
        failures.push([error, id, batcher.enqueue(id, "REENTRANT"), origin]);
        throw new Error("recovery callback failed");
      },
    });
    batcher.enqueue("pm", "BAD");
    batcher.enqueue("pm", "TORN SUFFIX");
    batcher.enqueue("peer", "OK");
    scheduler.runAll();
    assert.deepEqual(writes, [["peer", "OK"]]);
    assert.deepEqual(failures, [[fault, "pm", false, "source-project"]]);
    assert.equal(batcher.pendingCount(), 0);
    assert.equal(batcher.enqueue("pm", "INTERVENING"), false);
    assert.equal(batcher.schedulePending("pm"), false);
    assert.equal(batcher.flushNow("pm"), false);
    batcher.clear("pm", { preserveFailure: true }); // Receipt is not success.
    assert.equal(batcher.enqueue("pm", "AFTER FAILED SNAPSHOT"), false);
    const snapshotFault = new Error("replacement snapshot failed");
    batcher.invalidate("pm", snapshotFault);
    assert.deepEqual(failures.at(-1), [snapshotFault, "pm", false, "source-project"]);
    batcher.clear("pm"); // Successful replacement releases the stop.
    assert.equal(batcher.enqueue("pm", "RECOVERED"), true);
    scheduler.runAll();
    assert.deepEqual(writes, [["peer", "OK"], ["pm", "RECOVERED"]]);
    assert.equal(failures.length, 2);
    batcher.clear("pm");
    batcher.enqueue("pm", "BAD");
    project = "other-project";
    armed = true;
    scheduler.runAll();
    assert.equal(failures.at(-1)[3], "source-project", "a delayed fault retains its allocation's project after dequeue");
  });
}

function hiddenTasks(t, hidden = true) {
  const tasks = manualScheduler();
  const listeners = new Set(), stalled = [];
  const visibility = { hidden,
    addEventListener: (type, listener) => { assert.equal(type, "visibilitychange"); listeners.add(listener); },
    removeEventListener: (type, listener) => { assert.equal(type, "visibilitychange"); listeners.delete(listener); },
  };
  let closed = 0;
  for (const [key, value] of Object.entries({
    document: visibility,
    MessageChannel: class {
      port1 = { onmessage: null, close: () => { closed += 1; } };
      port2 = { close: () => { closed += 1; },
        postMessage: () => tasks.schedule(() => this.port1.onmessage?.()) };
    },
    requestAnimationFrame: callback => {
      assert.equal(visibility.hidden, false, "hidden work must not wait for an animation frame");
      stalled.push(callback); return stalled.length;
    },
    cancelAnimationFrame: () => {},
  })) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    });
  }
  // Native background timers may be clamped; do not advance them in this test.
  t.mock.method(globalThis, "setTimeout", callback => { stalled.push(callback); return stalled.length; });
  t.mock.method(globalThis, "clearTimeout", () => {});
  return { tasks, stalled, closed: () => closed, listeners,
    hide() { visibility.hidden = true; for (const listener of [...listeners]) listener(); },
  };
}

test("output queued while visible drains once after the document becomes hidden", (t) => {
  const { tasks, stalled, closed, listeners, hide } = hiddenTasks(t, false);
  const writes = [];
  const batcher = createTerminalOutputBatcher({ write: (id, text) => writes.push([id, text]) });
  batcher.enqueue("agent", "a");
  batcher.enqueue("agent", "b");
  hide();
  assert.equal(tasks.pendingCount(), 1, "pending output must escape suspended frames and timers");
  tasks.runAll();
  for (const callback of stalled) callback();
  assert.deepEqual(writes, [["agent", "ab"]]);
  assert.equal(closed(), 2);
  assert.equal(listeners.size, 0);
});

test("hidden output batches advance by tasks while preserving order and window budgets", (t) => {
  const { tasks, closed } = hiddenTasks(t);
  const writes = [];
  const batcher = createTerminalOutputBatcher({ maxWindowsPerFlush: 1,
    write: (id, text) => writes.push([id, text]) });
  batcher.enqueue("first", "a");
  batcher.enqueue("first", "b");
  batcher.enqueue("second", "c");
  assert.deepEqual(writes, []);
  assert.equal(tasks.pendingCount(), 1);
  tasks.runOnce();
  assert.deepEqual(writes, [["first", "ab"]]);
  assert.equal(tasks.pendingCount(), 1);
  tasks.runOnce();
  assert.deepEqual(writes, [["first", "ab"], ["second", "c"]]);
  assert.equal(closed(), 4, "both ports close after each one-shot task");
});

test("vendored xterm coalesces hidden redraws and cancels disposed work without frames", (t) => {
  const { tasks, stalled, listeners, hide } = hiddenTasks(t);
  const source = readFileSync(new URL("../vendor/xterm/xterm.mjs", import.meta.url), "utf8");
  const start = source.indexOf("Ws=class{") + 3;
  const end = source.indexOf(",zs={}", start);
  assert.ok(start > 3 && end > start, "pinned xterm RenderDebouncer is present");
  const Debouncer = new Function("gwtScheduleTerminalTask", `return (${source.slice(start, end)});`)(
    (...args) => terminalOutput.scheduleTerminalTask(...args));
  const draws = [], callbacks = [];
  const debouncer = new Debouncer((first, last) => draws.push([first, last]), { window: globalThis });
  debouncer.refresh(0, 1, 4);
  debouncer.refresh(1, 3, 4);
  const handle = debouncer.addRefreshCallback(() => callbacks.push("done"));
  assert.notEqual(handle, undefined, "xterm decorations use the handle to deduplicate callbacks");
  assert.deepEqual(draws, []);
  assert.equal(tasks.pendingCount(), 1);
  tasks.runOnce();
  assert.deepEqual(draws, [[0, 3]]);
  assert.deepEqual(callbacks, ["done"]);
  debouncer.refresh(0, 1, 4);
  debouncer.dispose();
  tasks.runAll();
  assert.deepEqual(draws, [[0, 3]], "disposed terminal must not redraw");

  globalThis.document.hidden = false;
  const pending = new Debouncer((first, last) => draws.push([first, last]), { window: globalThis });
  pending.refresh(1, 2, 4);
  hide();
  assert.equal(tasks.pendingCount(), 1, "a visible redraw must survive a hidden transition");
  tasks.runAll();
  for (const callback of stalled) callback();
  assert.deepEqual(draws, [[0, 3], [1, 2]]);
  assert.equal(listeners.size, 0);
  globalThis.document.hidden = false;
  pending.refresh(0, 1, 4);
  pending.dispose();
  hide();
  tasks.runAll();
  for (const callback of stalled) callback();
  assert.equal(listeners.size, 0, "disposed redraws release the pending visibility listener");
  assert.deepEqual(draws, [[0, 3], [1, 2]]);
});

test("vendored xterm refreshes a laid-out hidden terminal after stale nonintersection", () => {
  const source = readFileSync(new URL("../vendor/xterm/xterm.mjs", import.meta.url), "utf8");
  const start = source.indexOf("sr=class extends Ie{") + 3;
  const end = source.indexOf(";sr=B(", start);
  assert.ok(start > 3 && end > start, "pinned xterm RenderService is present");
  const RenderService = new Function("Ie", `return (${source.slice(start, end)});`)(class {});
  const events = [];
  const host = { clientWidth: 800, clientHeight: 400 };
  const service = {
    _isPaused: true, _needsFullRefresh: true, _rowCount: 4,
    // The self-sized xterm root alone cannot prove its host has layout.
    _screenElement: { isConnected: true, parentElement: { clientWidth: 800, clientHeight: 400, parentElement: host } },
    _charSizeService: { hasValidSize: true },
    _coreBrowserService: { window: { document: { hidden: true } } },
    _coreService: { decPrivateModes: { synchronizedOutput: false } },
    _pausedResizeTask: { flush: () => events.push("resize") },
    _syncOutputHandler: { flush() {}, bufferRows: (first, last) => events.push(["buffer", first, last]) },
    _renderDebouncer: { refresh: (first, last, rows) => events.push(["render", first, last, rows]) },
    refreshRows: RenderService.prototype.refreshRows,
  };
  service.refreshRows(1, 1, true);
  assert.deepEqual(events, ["resize", ["render", 0, 3, 4]], "recover the full viewport through the existing debouncer");
  assert.equal(service._isPaused, true, "native intersection state stays unchanged");
  assert.equal(service._needsFullRefresh, false);
  assert.equal(service._isNextRenderRedrawOnly, false);

  events.length = 0;
  service._coreService.decPrivateModes.synchronizedOutput = true;
  RenderService.prototype._fullRefresh.call(service);
  assert.deepEqual(events, [["buffer", 0, 3]], "resize can draw, so synchronized output must defer it too");
  service._coreService.decPrivateModes.synchronizedOutput = false;
  RenderService.prototype._fullRefresh.call(service);
  assert.deepEqual(events, [["buffer", 0, 3], "resize", ["render", 0, 3, 4]]);

  events.length = 0;
  host.clientHeight = 0;
  RenderService.prototype._fullRefresh.call(service);
  host.clientHeight = 400;
  service._coreBrowserService.window.document.hidden = false;
  RenderService.prototype._fullRefresh.call(service);
  service._coreBrowserService.window.document.hidden = true;
  service._charSizeService.hasValidSize = false;
  RenderService.prototype._fullRefresh.call(service);
  service._charSizeService.hasValidSize = true;
  service._screenElement.isConnected = false;
  RenderService.prototype._fullRefresh.call(service);
  assert.deepEqual(events, [], "zero-size, visible offscreen, invalid-size and detached terminals remain paused");
  assert.equal(service._needsFullRefresh, true);
});

test("vendored xterm parser starts and yields hidden tasks at its existing budget", (t) => {
  const { tasks, stalled, listeners, hide } = hiddenTasks(t);
  const source = readFileSync(new URL("../vendor/xterm/xterm.mjs", import.meta.url), "utf8");
  const start = source.indexOf("In=class extends Ie{") + 3;
  const end = source.indexOf(",Nn=class", start);
  assert.ok(start > 3 && end > start, "pinned xterm WriteBuffer is present");
  let clock = 1;
  const Parser = new Function("Ie", "et", "performance", "gwtScheduleTerminalTask",
    `return (${source.slice(start, end)});`)(
    class { _register(value) { return value; } }, class { event() {} fire() {} },
    { now: () => clock }, callback => terminalOutput.scheduleTerminalTask(callback));
  const parsed = [], done = [];
  const parser = new Parser(text => { parsed.push(text); clock += 13; });
  parser.write("a", () => done.push("a"));
  parser.write("b", () => done.push("b"));
  assert.deepEqual(parsed, []);
  assert.equal(tasks.pendingCount(), 1);
  tasks.runOnce();
  assert.deepEqual(parsed, ["a"]);
  assert.deepEqual(done, ["a"]);
  assert.equal(tasks.pendingCount(), 1, "12ms budget yields to another task");
  tasks.runOnce();
  assert.deepEqual(parsed, ["a", "b"]);
  assert.deepEqual(done, ["a", "b"]);
  assert.equal(tasks.pendingCount(), 0);
  globalThis.document.hidden = false;
  parser.write("c", () => done.push("c"));
  hide();
  assert.equal(tasks.pendingCount(), 1, "a visible parser task must survive a hidden transition");
  tasks.runAll();
  for (const callback of stalled) callback();
  assert.deepEqual(parsed, ["a", "b", "c"]);
  assert.deepEqual(done, ["a", "b", "c"]);
  assert.equal(listeners.size, 0);
});

test("default output scheduler drains without animation frames and ignores the losing callback", (t) => {
  const frames = new Map(), timers = new Map(), writes = [];
  let nextId = 0;
  for (const [key, value] of Object.entries({
    requestAnimationFrame: (cb) => { frames.set(++nextId, cb); return nextId; },
    cancelAnimationFrame: (id) => frames.delete(id),
  })) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    });
  }
  t.mock.method(globalThis, "setTimeout", (cb, delay) => {
    timers.set(++nextId, { cb, delay }); return nextId;
  });
  t.mock.method(globalThis, "clearTimeout", (id) => timers.delete(id));
  const batcher = createTerminalOutputBatcher({ write: (id, text) => writes.push([id, text]) });
  for (const winner of ["timer", "frame"]) {
    batcher.enqueue("agent", "a");
    batcher.enqueue("agent", "b");
    assert.equal(frames.size, 1);
    assert.equal(timers.size, 1, "output needs a fallback even when rAF exists");
    const frame = frames.values().next().value;
    const timer = timers.values().next().value;
    assert.ok(timer.delay > 0 && timer.delay <= 1000, "fallback is inside AC13's bound");
    (winner === "timer" ? timer.cb : frame)();
    assert.equal(frames.size, 0);
    assert.equal(timers.size, 0);
    assert.deepEqual(writes.at(-1), ["agent", "ab"]);
    batcher.enqueue("agent", "next");
    const count = writes.length;
    (winner === "timer" ? frame : timer.cb)();
    assert.equal(writes.length, count, "a stale loser must not drain the next batch");
    frames.values().next().value();
    assert.deepEqual(writes.at(-1), ["agent", "next"]);
  }
});

test("same-window terminal chunks batch into one ordered xterm write", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const flushed = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
    onFlush: (windowId) => flushed.push(windowId),
  });

  for (let i = 0; i < 500; i += 1) {
    batcher.enqueue("agent-1", `${i},`);
  }

  assert.equal(writes.length, 0, "enqueue must not call xterm synchronously");
  assert.equal(scheduler.pendingCount(), 1, "one frame handles the burst");

  scheduler.runOnce();

  assert.equal(writes.length, 1, "500 chunks should collapse to one write");
  assert.equal(writes[0].windowId, "agent-1");
  assert.equal(
    writes[0].text,
    Array.from({ length: 500 }, (_, i) => `${i},`).join(""),
  );
  assert.deepEqual(flushed, ["agent-1"]);
});

test("terminal output batching stays isolated per window", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-a", "a1");
  batcher.enqueue("agent-b", "b1");
  batcher.enqueue("agent-a", "a2");
  batcher.enqueue("agent-b", "b2");

  assert.equal(scheduler.pendingCount(), 1, "one shared frame drains all windows");
  scheduler.runAll();

  assert.deepEqual(writes, [
    { windowId: "agent-a", text: "a1a2" },
    { windowId: "agent-b", text: "b1b2" },
  ]);
});

test("multi-window terminal bursts schedule one shared frame", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  for (let i = 0; i < 50; i += 1) {
    const windowId = `agent-${i}`;
    batcher.enqueue(windowId, `${windowId}:a`);
    batcher.enqueue(windowId, `${windowId}:b`);
  }

  assert.equal(
    scheduler.pendingCount(),
    1,
    "one shared frame should drain all pending terminal windows",
  );

  scheduler.runAll();

  assert.equal(writes.length, 50);
  assert.deepEqual(writes.slice(0, 3), [
    { windowId: "agent-0", text: "agent-0:aagent-0:b" },
    { windowId: "agent-1", text: "agent-1:aagent-1:b" },
    { windowId: "agent-2", text: "agent-2:aagent-2:b" },
  ]);
  assert.equal(scheduler.pendingCount(), 0);
});

test("multi-window terminal bursts respect the per-frame window budget", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxWindowsPerFlush: 8,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  for (let i = 0; i < 50; i += 1) {
    batcher.enqueue(`agent-${i}`, `chunk-${i}`);
  }

  assert.equal(scheduler.pendingCount(), 1, "one shared frame is scheduled");

  scheduler.runOnce();

  assert.equal(writes.length, 8, "first frame writes only the configured window budget");
  assert.equal(
    batcher.pendingWindowCount(),
    42,
    "remaining windows stay pending for follow-up frames",
  );
  assert.equal(scheduler.pendingCount(), 1, "remaining windows schedule one follow-up frame");

  scheduler.runAll();

  assert.equal(writes.length, 50);
  assert.deepEqual(writes.slice(0, 3), [
    { windowId: "agent-0", text: "chunk-0" },
    { windowId: "agent-1", text: "chunk-1" },
    { windowId: "agent-2", text: "chunk-2" },
  ]);
  assert.deepEqual(writes.slice(-2), [
    { windowId: "agent-48", text: "chunk-48" },
    { windowId: "agent-49", text: "chunk-49" },
  ]);
  assert.equal(scheduler.pendingCount(), 0);
  assert.equal(batcher.pendingWindowCount(), 0);
});

test("large terminal output queues drain without per-chunk Array.shift", () => {
  const scheduler = cursorScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxCharsPerFlush: 10000,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  const chunks = Array.from({ length: 2000 }, (_, index) => `${index},`);
  for (const chunk of chunks) {
    batcher.enqueue("agent-large", chunk);
  }

  assert.equal(scheduler.pendingCount(), 1);

  const originalShift = Array.prototype.shift;
  let shiftCalls = 0;
  Array.prototype.shift = function patchedShift(...args) {
    shiftCalls += 1;
    return originalShift.apply(this, args);
  };
  try {
    scheduler.runOnce();
  } finally {
    Array.prototype.shift = originalShift;
  }

  assert.equal(
    shiftCalls,
    0,
    "large output backlog drain must not move the array once per chunk",
  );
  assert.deepEqual(writes, [
    { windowId: "agent-large", text: chunks.join("") },
  ]);
  assert.equal(batcher.pendingCount("agent-large"), 0);
  assert.equal(batcher.pendingWindowCount(), 0);
});

test("partial queue drains report only the unconsumed tail", () => {
  const scheduler = cursorScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxCharsPerFlush: 4,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-tail", "aa");
  batcher.enqueue("agent-tail", "bb");
  batcher.enqueue("agent-tail", "cc");
  batcher.enqueue("agent-tail", "dd");

  scheduler.runOnce();

  assert.deepEqual(writes, [{ windowId: "agent-tail", text: "aabb" }]);
  assert.equal(batcher.pendingCount("agent-tail"), 2);
  assert.equal(batcher.pendingCount(), 2);
  assert.equal(batcher.pendingWindowCount(), 1);
  assert.equal(scheduler.pendingCount(), 1);

  scheduler.runOnce();

  assert.deepEqual(writes, [
    { windowId: "agent-tail", text: "aabb" },
    { windowId: "agent-tail", text: "ccdd" },
  ]);
  assert.equal(batcher.pendingCount("agent-tail"), 0);
  assert.equal(batcher.pendingCount(), 0);
  assert.equal(batcher.pendingWindowCount(), 0);
});

test("multi-window terminal bursts respect the aggregate per-frame character budget", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxWindowsPerFlush: 8,
    maxTotalCharsPerFlush: 10,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-0", "aaaaa");
  batcher.enqueue("agent-1", "bbbbb");
  batcher.enqueue("agent-2", "ccccc");
  batcher.enqueue("agent-3", "ddddd");

  scheduler.runOnce();

  assert.deepEqual(writes, [
    { windowId: "agent-0", text: "aaaaa" },
    { windowId: "agent-1", text: "bbbbb" },
  ]);
  assert.equal(batcher.pendingWindowCount(), 2);
  assert.equal(scheduler.pendingCount(), 1, "remaining text schedules one follow-up frame");

  scheduler.runAll();

  assert.deepEqual(writes, [
    { windowId: "agent-0", text: "aaaaa" },
    { windowId: "agent-1", text: "bbbbb" },
    { windowId: "agent-2", text: "ccccc" },
    { windowId: "agent-3", text: "ddddd" },
  ]);
  assert.equal(batcher.pendingWindowCount(), 0);
});

test("aggregate frame budget does not split a single oversized chunk", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxTotalCharsPerFlush: 10,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-big", "xxxxxxxxxxxx");
  batcher.enqueue("agent-small", "ok");
  batcher.enqueue("agent-tail", "zz");

  scheduler.runOnce();

  assert.deepEqual(writes, [
    { windowId: "agent-big", text: "xxxxxxxxxxxx" },
  ]);
  assert.equal(batcher.pendingWindowCount(), 2);
  assert.equal(scheduler.pendingCount(), 1);

  scheduler.runAll();

  assert.deepEqual(writes, [
    { windowId: "agent-big", text: "xxxxxxxxxxxx" },
    { windowId: "agent-small", text: "ok" },
    { windowId: "agent-tail", text: "zz" },
  ]);
});

test("hidden terminal output remains queued without decode write or scheduler spin", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const mergeCalls = [];
  const eligibility = new Map([
    ["agent-hidden", false],
    ["agent-visible", true],
  ]);
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    canWrite: (windowId) => eligibility.get(windowId) !== false,
    mergeChunks: (chunks, windowId) => {
      mergeCalls.push({ windowId, chunks: [...chunks] });
      return chunks.join("");
    },
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-hidden", "hidden-a");
  batcher.enqueue("agent-hidden", "hidden-b");
  batcher.enqueue("agent-visible", "visible");

  scheduler.runOnce();

  assert.deepEqual(mergeCalls, [
    { windowId: "agent-visible", chunks: ["visible"] },
  ]);
  assert.deepEqual(writes, [{ windowId: "agent-visible", text: "visible" }]);
  assert.equal(batcher.pendingCount("agent-hidden"), 2);
  assert.equal(batcher.pendingWindowCount(), 1);
  assert.equal(
    scheduler.pendingCount(),
    0,
    "ineligible-only pending output must not schedule a follow-up spin",
  );
});

test("quiesced hidden terminal output does not reschedule until reveal", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const eligibility = new Map([["agent-hidden", false]]);
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    canWrite: (windowId) => eligibility.get(windowId) !== false,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-hidden", "hidden-a");
  scheduler.runOnce();

  assert.deepEqual(writes, []);
  assert.equal(batcher.pendingCount("agent-hidden"), 1);
  assert.equal(scheduler.pendingCount(), 0);

  batcher.enqueue("agent-hidden", "hidden-b");
  batcher.enqueue("agent-hidden", "hidden-c");

  assert.equal(
    scheduler.pendingCount(),
    0,
    "already-quiesced hidden output must not create empty scheduler frames",
  );
  assert.equal(batcher.pendingCount("agent-hidden"), 3);

  eligibility.set("agent-hidden", true);
  assert.equal(batcher.schedulePending("agent-hidden"), true);
  assert.equal(scheduler.pendingCount(), 1);

  scheduler.runOnce();

  assert.deepEqual(writes, [
    { windowId: "agent-hidden", text: "hidden-ahidden-bhidden-c" },
  ]);
  assert.equal(batcher.pendingCount("agent-hidden"), 0);
  assert.equal(scheduler.pendingCount(), 0);
});

test("quiesced hidden terminal output does not block visible output scheduling", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const eligibility = new Map([
    ["agent-hidden", false],
    ["agent-visible", true],
  ]);
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    canWrite: (windowId) => eligibility.get(windowId) !== false,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-hidden", "hidden-a");
  scheduler.runOnce();
  assert.equal(scheduler.pendingCount(), 0);

  batcher.enqueue("agent-hidden", "hidden-b");
  assert.equal(scheduler.pendingCount(), 0);

  batcher.enqueue("agent-visible", "visible");

  assert.equal(
    scheduler.pendingCount(),
    1,
    "eligible output must still schedule while hidden output is quiesced",
  );

  scheduler.runOnce();

  assert.deepEqual(writes, [{ windowId: "agent-visible", text: "visible" }]);
  assert.equal(batcher.pendingCount("agent-hidden"), 2);
  assert.equal(batcher.pendingWindowCount(), 1);
  assert.equal(scheduler.pendingCount(), 0);
});

test("schedulePending resumes hidden queued output through the budgeted flush path", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const eligibility = new Map([["agent-hidden", false]]);
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    canWrite: (windowId) => eligibility.get(windowId) !== false,
    maxCharsPerFlush: 6,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-hidden", "aa");
  batcher.enqueue("agent-hidden", "bb");
  batcher.enqueue("agent-hidden", "cc");
  batcher.enqueue("agent-hidden", "dd");
  scheduler.runOnce();

  assert.deepEqual(writes, []);
  assert.equal(batcher.pendingCount("agent-hidden"), 4);
  assert.equal(scheduler.pendingCount(), 0);

  eligibility.set("agent-hidden", true);
  assert.equal(batcher.schedulePending("agent-hidden"), true);
  assert.equal(scheduler.pendingCount(), 1);

  scheduler.runOnce();

  assert.deepEqual(writes, [{ windowId: "agent-hidden", text: "aabbcc" }]);
  assert.equal(
    batcher.pendingCount("agent-hidden"),
    1,
    "existing per-window budget must still hold after reveal",
  );
  assert.equal(scheduler.pendingCount(), 1, "remaining chunks use one follow-up frame");

  scheduler.runOnce();

  assert.deepEqual(writes, [
    { windowId: "agent-hidden", text: "aabbcc" },
    { windowId: "agent-hidden", text: "dd" },
  ]);
  assert.equal(batcher.pendingCount("agent-hidden"), 0);
  assert.equal(scheduler.pendingCount(), 0);
});

test("flushNow drains a window before its scheduled frame", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const flushed = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
    onFlush: (windowId) => flushed.push(windowId),
  });

  batcher.enqueue("agent-1", "before");
  assert.equal(batcher.flushNow("agent-1"), true);
  assert.deepEqual(writes, [{ windowId: "agent-1", text: "before" }]);
  assert.deepEqual(flushed, ["agent-1"]);

  scheduler.runAll();
  assert.equal(writes.length, 1, "stale scheduled frames must no-op after flushNow");
});

test("clear drops pending output for a window", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-1", "old");
  batcher.enqueue("agent-2", "keep");
  batcher.clear("agent-1");

  scheduler.runAll();

  assert.deepEqual(writes, [{ windowId: "agent-2", text: "keep" }]);
  assert.equal(batcher.pendingCount("agent-1"), 0);
});

test("flush budget rolls excess chunks into later scheduled flushes without splitting chunks", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxCharsPerFlush: 5,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-1", "ab");
  batcher.enqueue("agent-1", "cd");
  batcher.enqueue("agent-1", "ef");
  batcher.enqueue("agent-1", "gh");

  scheduler.runOnce();
  assert.deepEqual(writes, [{ windowId: "agent-1", text: "abcd" }]);
  assert.equal(scheduler.pendingCount(), 1, "remaining chunks schedule another frame");

  scheduler.runOnce();
  assert.deepEqual(writes, [
    { windowId: "agent-1", text: "abcd" },
    { windowId: "agent-1", text: "efgh" },
  ]);
});

test("mergeChunks runs during the scheduled flush with original chunk order", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const mergeCalls = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    mergeChunks: (chunks, windowId) => {
      mergeCalls.push({ windowId, chunks: [...chunks] });
      return chunks.map((chunk) => chunk.toUpperCase()).join("|");
    },
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      done();
    },
  });

  batcher.enqueue("agent-1", "ab");
  batcher.enqueue("agent-1", "cd");

  assert.deepEqual(mergeCalls, [], "merge must not run on enqueue");

  scheduler.runOnce();

  assert.deepEqual(mergeCalls, [
    { windowId: "agent-1", chunks: ["ab", "cd"] },
  ]);
  assert.deepEqual(writes, [{ windowId: "agent-1", text: "AB|CD" }]);
});

test("defaults expose bounded per-frame budgets", () => {
  assert.equal(DEFAULT_MAX_CHARS_PER_FLUSH, 65536);
  assert.equal(DEFAULT_MAX_WINDOWS_PER_FLUSH, 8);
  assert.equal(DEFAULT_MAX_TOTAL_CHARS_PER_FLUSH, DEFAULT_MAX_CHARS_PER_FLUSH);
});

test("catch-up defaults stay below the retention cap so catch-up can engage", () => {
  assert.equal(DEFAULT_CATCH_UP_THRESHOLD_BYTES, 256 * 1024);
  assert.equal(DEFAULT_CATCH_UP_BUDGET_MS, 8);
  assert.ok(
    DEFAULT_CATCH_UP_THRESHOLD_BYTES < 512 * 1024,
    "catch-up must trigger before the per-window retention limit fails the window",
  );
});

// Issue #7553 fixture: a 320KB backlog in 8KB chunks — what a busy agent
// window accumulates while hidden, short of the 512KB retention cap.
function enqueueBacklogFixture(batcher, windowId, chunks = 40) {
  const chunk = "x".repeat(8192);
  for (let i = 0; i < chunks; i += 1) {
    assert.equal(batcher.enqueue(windowId, chunk), true);
  }
  return chunk.repeat(chunks);
}

test("large backlogs drain one capped slice per frame when catch-up is disabled", () => {
  const scheduler = manualScheduler();
  const writes = [];
  let clock = 0;
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    catchUpThresholdBytes: Number.MAX_SAFE_INTEGER,
    now: () => clock,
    write: (windowId, text, done) => {
      writes.push(text);
      clock += 1;
      done();
    },
  });
  const expected = enqueueBacklogFixture(batcher, "agent-1");

  let frames = 0;
  while (scheduler.pendingCount() > 0 && frames < 100) {
    scheduler.runOnce();
    frames += 1;
  }

  assert.equal(frames, 5, "320KB at 64KB per frame needs five scheduled frames");
  assert.equal(writes.length, 5);
  assert.equal(writes.join(""), expected);
  assert.equal(batcher.pendingCount("agent-1"), 0);
});

test("catch-up drain empties a large backlog inside one scheduled flush", () => {
  const scheduler = manualScheduler();
  const writes = [];
  let clock = 0;
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    now: () => clock,
    write: (windowId, text, done) => {
      writes.push(text);
      clock += 1;
      done();
    },
  });
  const expected = enqueueBacklogFixture(batcher, "agent-1");

  scheduler.runOnce();

  assert.equal(writes.length, 5, "the same five capped slices are written");
  assert.ok(writes.every((text) => text.length <= DEFAULT_MAX_CHARS_PER_FLUSH));
  assert.equal(writes.join(""), expected, "catch-up preserves chunk order");
  assert.equal(batcher.pendingCount("agent-1"), 0);
  assert.equal(scheduler.pendingCount(), 0, "no follow-up frame is needed");
});

test("catch-up drain stops at the time budget and reschedules the remainder", () => {
  const scheduler = manualScheduler();
  const writes = [];
  let clock = 0;
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    now: () => clock,
    write: (windowId, text, done) => {
      writes.push(text);
      clock += 4;
      done();
    },
  });
  const expected = enqueueBacklogFixture(batcher, "agent-1");

  scheduler.runOnce();

  assert.equal(writes.length, 2, "two 4ms passes fit the 8ms catch-up budget");
  assert.equal(batcher.pendingCount("agent-1"), 24, "the tail stays queued");
  assert.equal(scheduler.pendingCount(), 1, "the remainder schedules a follow-up flush");

  scheduler.runAll();

  assert.equal(writes.join(""), expected);
  assert.equal(batcher.pendingCount("agent-1"), 0);
});

test("small live bursts never enter catch-up even with budget to spare", () => {
  const scheduler = manualScheduler();
  const writes = [];
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    maxCharsPerFlush: 100,
    now: () => 0,
    write: (windowId, text, done) => {
      writes.push(text);
      done();
    },
  });

  batcher.enqueue("agent-1", "a".repeat(100));
  batcher.enqueue("agent-1", "b".repeat(100));
  batcher.enqueue("agent-1", "c".repeat(100));

  scheduler.runOnce();

  assert.deepEqual(writes, ["a".repeat(100)], "one capped slice per frame below the threshold");
  assert.equal(batcher.pendingCount("agent-1"), 2);
  assert.equal(scheduler.pendingCount(), 1, "remaining chunks use a follow-up frame");
});

test("catch-up does not starve a small window queued ahead of the backlog", () => {
  const scheduler = manualScheduler();
  const writes = [];
  let clock = 0;
  const batcher = createTerminalOutputBatcher({
    schedule: scheduler.schedule,
    now: () => clock,
    write: (windowId, text, done) => {
      writes.push({ windowId, text });
      clock += 1;
      done();
    },
  });

  batcher.enqueue("agent-small", "hello");
  const expected = enqueueBacklogFixture(batcher, "agent-big");

  scheduler.runOnce();

  assert.equal(writes[0].windowId, "agent-small", "the small window keeps its first-pass slot");
  assert.equal(writes[0].text, "hello");
  const bigWrites = writes.filter((entry) => entry.windowId === "agent-big");
  assert.equal(bigWrites.map((entry) => entry.text).join(""), expected);
  assert.ok(bigWrites.every((entry) => entry.text.length <= DEFAULT_MAX_CHARS_PER_FLUSH));
  assert.equal(batcher.pendingCount(), 0);
  assert.equal(scheduler.pendingCount(), 0);
});
