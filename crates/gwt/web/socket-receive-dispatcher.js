import { defaultScheduleFrame } from "./ui-state-store.js";

// Issue #2694 Phase C — coalesced, rAF-flushed dispatch for WebSocket inbound
// events.
//
// Previously `handleSocketMessage(event)` ran `JSON.parse(event.data)` then
// invoked the 150+ case `receive()` switch synchronously, so a burst of
// inbound events (Codex thinking stream, board updates, workspace_state
// during window operations, ...) saturated the main thread and made clicks /
// tab switches / settings interactions feel stuck on Windows.
//
// `createSocketReceiveDispatcher` wraps `receive` so:
// - inbound events accumulate in a queue,
// - visible queues flush on a frame/timer race; hidden queues use the shared
//   UI scheduler's yielding task instead of clamped timers,
// - string payloads keep full JSON.parse work inside the scheduled flush budget,
// - idempotent global-state kinds (e.g. workspace_state) collapse to the
//   latest occurrence, sparing redundant DOM mutations,
// - long streamed-event backlogs deliver a bounded chunk before latest state so
//   tab/project updates are not starved behind terminal output,
// - per-flush time budget (default 8ms) bounds long tasks; remaining events
//   defer to the next scheduled flush.

const DEFAULT_BUDGET_MS = 8;
const DEFAULT_MAX_QUEUE_SIZE = 2048;
export const DEFAULT_MAX_STREAMED_BEFORE_STATE = 32;

// Snapshot kinds that must preserve multiplicity and their position relative
// to coalesced state. They are not latency-sensitive streams: moving them
// ahead of workspace_state can make project-scoped snapshots fail their
// active-project fence. Census observations must all reach the model's
// observed_at authority: an older cache replay can arrive after fresh proof.
const DEFAULT_ORDERED_STATE_KINDS = Object.freeze(new Set(["local_agent_activity"]));

// Idempotent kinds where only the latest occurrence carries information. Any
// kind not in this set preserves original order and every occurrence.
export const DEFAULT_COALESCE_KINDS = Object.freeze(
  new Set([
    "hub_state",
    "workspace_state",
    "active_work_projection",
    "active_work_projection_patch",
    "window_list",
    "provider_usage",
    "runtime_health",
    "project_owner_health",
    "project_index_status",
    "launch_wizard_state",
    "launch_wizard_open",
    "agent_options_state",
    "update_state",
    "knowledge_bridge_state",
    "system_status",
    "issue_monitor_status",
    "pm_status",
    "log_stream_gap",
    "task_notes_changed",
  ]),
);

export function createSocketReceiveDispatcher({
  receive,
  schedule,
  now,
  budgetMs = DEFAULT_BUDGET_MS,
  coalesceKinds = DEFAULT_COALESCE_KINDS,
  orderedStateKinds = DEFAULT_ORDERED_STATE_KINDS,
  maxStreamedBeforeState = DEFAULT_MAX_STREAMED_BEFORE_STATE,
  maxQueueSize = DEFAULT_MAX_QUEUE_SIZE,
  onResync,
  onTrace,
  shouldTrace,
  // Issue #3365 — continuing past a throwing receive() is the right
  // resilience call, but the failure must not stay console-only. The
  // dispatcher reports each swallowed error here so the app can surface a
  // user-visible degradation notice.
  onReceiveError,
} = {}) {
  if (typeof receive !== "function") {
    throw new TypeError(
      "createSocketReceiveDispatcher requires a receive callback",
    );
  }
  const scheduleImpl = schedule ?? defaultScheduleFrame;
  const nowImpl = now ?? (() => {
    if (typeof performance !== "undefined" && typeof performance.now === "function") {
      return performance.now();
    }
    return Date.now();
  });
  const traceImpl = typeof onTrace === "function" ? onTrace : null;
  const shouldTraceImpl = typeof shouldTrace === "function" ? shouldTrace : null;

  const queueLimit = Number.isSafeInteger(maxQueueSize) && maxQueueSize > 0
    ? maxQueueSize : DEFAULT_MAX_QUEUE_SIZE;
  let queue = [];
  let pendingFlush = null;
  let resyncReason = null;
  let disposed = false;

  function cancelFlush() {
    const reservation = pendingFlush;
    pendingFlush = null;
    if (typeof reservation?.cancel === "function") reservation.cancel();
  }

  function invalidate(reason) {
    queue = [];
    resyncReason = reason;
    scheduleFlush();
  }

  function append(entry) {
    if (disposed || resyncReason) return;
    if (queue.length >= queueLimit) {
      // Discard the whole obsolete stream, including this event. A single
      // scheduled recovery requests snapshots instead of replaying gaps.
      invalidate("overflow");
      return;
    }
    queue.push(entry);
    scheduleFlush();
  }

  function scheduleFlush() {
    if (disposed || pendingFlush) return;
    const reservation = { cancel: null };
    pendingFlush = reservation;
    reservation.cancel = scheduleImpl(() => {
      // A timer/frame race or flushNow may have already consumed this flush.
      if (pendingFlush === reservation) flush();
    });
  }

  function traceActive() {
    if (!traceImpl) {
      return false;
    }
    if (!shouldTraceImpl) {
      return true;
    }
    try {
      return Boolean(shouldTraceImpl());
    } catch (_) {
      return false;
    }
  }

  function trace(kind, fieldsFactory = () => ({})) {
    if (!traceActive()) {
      return;
    }
    try {
      const fields = fieldsFactory();
      traceImpl(kind, fields);
    } catch (_) {
      // Diagnostics must never affect the interactive event path.
    }
  }

  function flush() {
    cancelFlush();
    if (disposed) return;
    if (resyncReason) {
      const reason = resyncReason;
      resyncReason = null;
      onResync?.(reason);
      return;
    }
    if (queue.length === 0) {
      return;
    }
    const ready = coalesceQueuedEntries(queue, coalesceKinds, {
      maxStreamedBeforeState,
      orderedStateKinds,
    });
    queue = [];
    const start = nowImpl();
    trace("ws_flush_start", () => ({
      ready_count: ready.length,
    }));
    let cursor = 0;
    while (cursor < ready.length) {
      const entry = ready[cursor];
      const eventKind = queuedEntryKind(entry);
      const receiveStart = nowImpl();
      try {
        const event = queuedEntryPayload(entry);
        receive(event);
        trace("ws_receive", () => ({
          event_kind: event && event.kind,
          duration_ms: nowImpl() - receiveStart,
          deferred_parse: entry && entry.type === "raw",
        }));
      } catch (error) {
        trace("ws_receive", () => ({
          event_kind: eventKind,
          duration_ms: nowImpl() - receiveStart,
          threw: true,
          error_name: error && error.name,
        }));
        console.warn(
          "[ws-dispatcher] receive threw for %s",
          eventKind,
          error,
        );
        if (typeof onReceiveError === "function") {
          try {
            onReceiveError(error, eventKind);
          } catch (_) {
            // The error reporter must never take down the event path.
          }
        }
        // Later ANSI chunks depend on the screen this packet produced.
        // Discard the torn suffix and recover an authoritative snapshot.
        if (!disposed && (eventKind === "terminal_output" || eventKind === "terminal_snapshot")) {
          invalidate("receive-error");
        }
      }
      cursor += 1;
      if (disposed || resyncReason) return;
      if (cursor < ready.length && nowImpl() - start > budgetMs) {
        // Preserve events enqueued by receive(), without N single-item
        // prepends shifting the remainder N times.
        if (ready.length - cursor + queue.length > queueLimit) {
          invalidate("overflow");
          return;
        }
        queue = ready.slice(cursor).concat(queue);
        trace("ws_flush_defer", () => ({
          processed_count: cursor,
          remaining_count: ready.length - cursor,
          duration_ms: nowImpl() - start,
        }));
        scheduleFlush();
        return;
      }
    }
    trace("ws_flush_end", () => ({
      processed_count: cursor,
      duration_ms: nowImpl() - start,
    }));
  }

  function enqueue(event) {
    append(parsedQueueEntry(event));
  }

  function handle(messageEvent) {
    const parseStart = nowImpl();
    if (messageEvent && typeof messageEvent.data === "string") {
      const entry = rawQueueEntry(messageEvent.data);
      trace("ws_message", () => ({
        event_kind: entry.kind,
        parse_ms: nowImpl() - parseStart,
        deferred_parse: true,
      }));
      append(entry);
    } else if (
      messageEvent
      && typeof messageEvent === "object"
      && Object.hasOwn(messageEvent, "kind")
    ) {
      const entry = parsedQueueEntry(messageEvent);
      trace("ws_message", () => ({
        event_kind: entry.kind,
        parse_ms: nowImpl() - parseStart,
      }));
      append(entry);
    } else {
      throw new TypeError(
        "createSocketReceiveDispatcher.handle expects a WebSocket message event or parsed payload",
      );
    }
  }

  function flushNow() {
    if (pendingFlush || queue.length > 0 || resyncReason) {
      flush();
    }
  }

  function pendingCount() {
    return queue.length;
  }

  function resume() {
    if (disposed) return;
    invalidate("visible");
    flushNow();
  }

  function dispose() {
    disposed = true;
    cancelFlush();
    queue = [];
    resyncReason = null;
  }

  return { handle, enqueue, flushNow, pendingCount, resume, dispose };
}

function parsedQueueEntry(event) {
  return {
    type: "parsed",
    kind: event && event.kind,
    payload: event,
  };
}

const KIND_HINT_PATTERN = /"kind"\s*:\s*"([^"\\]*)"/;

function rawQueueEntry(data) {
  return {
    type: "raw",
    kind: extractKindHint(data),
    payload: data,
  };
}

function extractKindHint(data) {
  if (typeof data !== "string") {
    return "";
  }
  const match = KIND_HINT_PATTERN.exec(data);
  return match ? match[1] : "";
}

function queuedEntryKind(entry) {
  return entry && entry.kind;
}

function queuedEntryPayload(entry) {
  if (entry && entry.type === "raw") {
    return JSON.parse(entry.payload);
  }
  return entry ? entry.payload : entry;
}

function coalesceQueuedEntries(
  queue,
  coalesceKinds = DEFAULT_COALESCE_KINDS,
  {
    maxStreamedBeforeState = DEFAULT_MAX_STREAMED_BEFORE_STATE,
    orderedStateKinds = DEFAULT_ORDERED_STATE_KINDS,
  } = {},
) {
  return coalesceByKind(queue, coalesceKinds, {
    maxStreamedBeforeState,
    orderedStateKinds,
    kindFor: queuedEntryKind,
  });
}

export function coalesceEvents(
  queue,
  coalesceKinds = DEFAULT_COALESCE_KINDS,
  {
    maxStreamedBeforeState = DEFAULT_MAX_STREAMED_BEFORE_STATE,
    orderedStateKinds = DEFAULT_ORDERED_STATE_KINDS,
  } = {},
) {
  return coalesceByKind(queue, coalesceKinds, {
    maxStreamedBeforeState,
    orderedStateKinds,
    kindFor: (event) => event && event.kind,
  });
}

function coalesceByKind(
  queue,
  coalesceKinds = DEFAULT_COALESCE_KINDS,
  {
    maxStreamedBeforeState = DEFAULT_MAX_STREAMED_BEFORE_STATE,
    orderedStateKinds = DEFAULT_ORDERED_STATE_KINDS,
    kindFor,
  } = {},
) {
  if (!queue || queue.length <= 1) {
    return queue ? queue.slice() : [];
  }
  // A snapshot belongs to the workspace identity that preceded it. Keep this
  // batch ordered, including output on either side of the snapshot, so a new
  // session's screen cannot be applied to a runtime that is about to retire.
  if (queue.some((entry) => kindFor(entry) === "terminal_snapshot")) {
    return queue.slice();
  }
  const streamedChunkLimit = normalizeStreamedChunkLimit(maxStreamedBeforeState);
  const lastIndexByKind = new Map();
  for (let i = 0; i < queue.length; i += 1) {
    const kind = kindFor(queue[i]);
    if (kind && coalesceKinds.has(kind)) {
      lastIndexByKind.set(kind, i);
    }
  }
  if (lastIndexByKind.size === 0) {
    return queue.slice();
  }
  // Issue #2698 PR 3 — partition the result so streamed events are
  // delivered ahead of state updates. terminal_output / notification / error need low
  // round-trip latency; a single rAF tick that flushes 20 piled-up
  // workspace_state messages before the next keystroke echo makes
  // typing feel sluggish on Windows even when CPU is idle. The
  // relative order WITHIN each partition is preserved from the
  // original queue.
  const streamed = [];
  const activationState = [];
  const state = [];
  for (let i = 0; i < queue.length; i += 1) {
    const event = queue[i];
    const kind = kindFor(event);
    if (kind && coalesceKinds.has(kind)) {
      if (lastIndexByKind.get(kind) === i) {
        if (kind === "workspace_state") {
          activationState.push(event);
        } else {
          state.push(event);
        }
      }
    } else if (kind === "terminal_status" || kind === "window_state") {
      // Workspace snapshots also carry runtime status. Keep both status event
      // forms in arrival order with the surviving snapshot, or an older
      // Starting snapshot can overwrite the SessionStart Idle that followed it.
      activationState.push(event);
    } else if (kind && orderedStateKinds.has(kind)) {
      state.push(event);
    } else {
      streamed.push(event);
    }
  }
  // Apply project activation and runtime status before scoped snapshots and action
  // outcomes. A dropped intermediate workspace_state must not leave a stale
  // project outcome ahead of the latest active-project fence.
  const orderedState = activationState.concat(state);
  if (streamed.length <= streamedChunkLimit || orderedState.length === 0) {
    return streamed.concat(orderedState);
  }
  return streamed
    .slice(0, streamedChunkLimit)
    .concat(orderedState, streamed.slice(streamedChunkLimit));
}

function normalizeStreamedChunkLimit(value) {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return DEFAULT_MAX_STREAMED_BEFORE_STATE;
  }
  return Math.floor(value);
}

// Issue #8121: an opted-in project socket (`projection_splice=2`) receives a
// tracked kind either as its usual text or as a binary splice against the
// preceding frame of the same kind. Layout (little endian), mirroring
// project_transport/projection_splice.rs: "GWP\x01", channel u8, base seq u64,
// seq u64, rebuilt UTF-8 length u32, then `00 offset:u32 len:u32` (copy from
// the base) or `01 len:u32 bytes` (literal) until the end of the frame.
const SPLICE_CHANNELS = new Map([
  ["active_work_projection", 1],
  ["active_work_projection_patch", 2],
  ["agent_roster", 3],
]);
const SPLICE_HEADER_BYTES = 25;

export function createProjectionSpliceReceiver() {
  const bases = new Map();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder("utf-8", { fatal: true });

  function reject(reason) {
    bases.clear();
    throw new Error(`projection splice rejected: ${reason}`);
  }

  // Every text of a tracked kind is the next frame of its stream. Its bytes
  // are only materialized when a splice actually refers to it.
  function text(data) {
    const channel = SPLICE_CHANNELS.get(extractKindHint(data));
    if (!channel) return;
    bases.set(channel, { seq: (bases.get(channel)?.seq ?? 0) + 1, text: data, bytes: null });
  }

  function binary(buffer) {
    const wire = new Uint8Array(buffer);
    if (wire.length < SPLICE_HEADER_BYTES
      || wire[0] !== 0x47 || wire[1] !== 0x57 || wire[2] !== 0x50 || wire[3] !== 0x01) {
      reject("header");
    }
    const view = new DataView(wire.buffer, wire.byteOffset, wire.byteLength);
    const channel = wire[4];
    const base = bases.get(channel);
    const baseSeq = view.getBigUint64(5, true);
    if (!base || baseSeq !== BigInt(base.seq)) reject("base sequence");
    if (view.getBigUint64(13, true) !== baseSeq + 1n) reject("sequence");
    base.bytes ??= encoder.encode(base.text);
    const size = view.getUint32(21, true);
    const next = new Uint8Array(size);
    let at = SPLICE_HEADER_BYTES;
    let written = 0;
    while (at < wire.length) {
      const op = wire[at];
      const wide = op === 0 ? 9 : 5;
      if (op > 1 || at + wide > wire.length) reject("instruction");
      const length = view.getUint32(at + wide - 4, true);
      if (written + length > size) reject("length");
      if (op === 0) {
        const offset = view.getUint32(at + 1, true);
        if (offset + length > base.bytes.length) reject("copy range");
        next.set(base.bytes.subarray(offset, offset + length), written);
        at += wide;
      } else {
        if (at + wide + length > wire.length) reject("literal range");
        next.set(wire.subarray(at + wide, at + wide + length), written);
        at += wide + length;
      }
      written += length;
    }
    if (written !== size) reject("length");
    let rebuilt;
    try {
      rebuilt = decoder.decode(next);
    } catch {
      reject("utf-8");
    }
    if (SPLICE_CHANNELS.get(extractKindHint(rebuilt)) !== channel) reject("kind");
    bases.set(channel, { seq: base.seq + 1, text: rebuilt, bytes: next });
    return rebuilt;
  }

  return { text, binary };
}
