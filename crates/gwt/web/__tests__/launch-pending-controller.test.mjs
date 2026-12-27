// SPEC-2359 W-17 (FR-398) — pending state for Resume / Launch requests.
//
// The controller is the single owner of "a Resume/Launch request is in
// flight": entry points call begin() before sending (double-click guard),
// the dispatcher settles on the backend ack/error, and a timeout clears a
// stuck pending entry when the backend never answers.

import { test } from "node:test";
import assert from "node:assert/strict";
import {
  continueWorkOutcomeNotice,
  createContinueWorkDispatcher,
  createLaunchPendingController,
  isStrongContinueWorkSuccess,
  launchTimeoutNotice,
  LAUNCH_PENDING_TIMEOUT_MS,
  workCloseNotice,
  workClosePendingKey,
} from "../launch-pending-controller.js";
import { createUiStateStore } from "../ui-state-store.js";

const APP_SOURCE = await import("node:fs").then(({ readFileSync }) =>
  readFileSync(new URL("../app.js", import.meta.url), "utf8")
);

function sourceBetween(source, startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  assert.ok(start >= 0, `missing source marker: ${startMarker}`);
  const end = source.indexOf(endMarker, start + startMarker.length);
  assert.ok(end > start, `missing source marker after ${startMarker}: ${endMarker}`);
  return source.slice(start, end);
}

function bracedBlockAfter(source, marker) {
  const markerIndex = source.indexOf(marker);
  assert.ok(markerIndex >= 0, `missing block marker: ${marker}`);
  const open = source.indexOf("{", markerIndex + marker.length);
  assert.ok(open >= 0, `missing opening brace after: ${marker}`);
  let depth = 0;
  for (let index = open; index < source.length; index += 1) {
    if (source[index] === "{") depth += 1;
    if (source[index] === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(open + 1, index);
    }
  }
  assert.fail(`missing closing brace after: ${marker}`);
}

function createFakeTimers() {
  const timers = new Map();
  let nextId = 1;
  return {
    setTimeoutFn(callback, ms) {
      const id = nextId;
      nextId += 1;
      timers.set(id, { callback, ms });
      return id;
    },
    clearTimeoutFn(id) {
      timers.delete(id);
    },
    fire(id) {
      const timer = timers.get(id);
      timers.delete(id);
      if (timer) timer.callback();
    },
    fireAll() {
      for (const id of [...timers.keys()]) this.fire(id);
    },
    size() {
      return timers.size;
    },
  };
}

test("begin marks the key pending once and guards double-sends", () => {
  const timers = createFakeTimers();
  const controller = createLaunchPendingController(timers);

  assert.equal(controller.begin("session:work-1", "Resume"), true);
  assert.equal(controller.isPending("session:work-1"), true);
  assert.equal(
    controller.begin("session:work-1", "Resume"),
    false,
    "second begin for the same key must be rejected (double-click guard)",
  );
  assert.equal(controller.pendingCount(), 1);
});

test("settleAck clears pending by session id and by branch", () => {
  const timers = createFakeTimers();
  const controller = createLaunchPendingController(timers);

  controller.begin("session:work-1", "Resume");
  controller.begin("branch:feature/x", "Resume");

  controller.settleAck({ session_id: "work-1", branch: "feature/x" });

  assert.equal(controller.isPending("session:work-1"), false);
  assert.equal(controller.isPending("branch:feature/x"), false);
  assert.equal(timers.size(), 0, "settling clears the timeout timers");
});

test("settleAck ignores an earlier operation for the same Session retry", () => {
  const timers = createFakeTimers();
  const controller = createLaunchPendingController(timers);

  controller.begin("session:work-1", "Resume", "resume-operation-2");

  assert.equal(controller.settleAck({
    session_id: "work-1",
    operation_id: "resume-operation-1",
  }), false);
  assert.equal(controller.isPending("session:work-1"), true);
  assert.equal(controller.settleAck({
    session_id: "work-1",
    operation_id: "resume-operation-2",
  }), true);
});

test("settleWhere clears every key with the given prefix", () => {
  const timers = createFakeTimers();
  const controller = createLaunchPendingController(timers);

  controller.begin("branch:feature/a", "Resume");
  controller.begin("branch:feature/b", "Resume");
  controller.begin("session:work-1", "Resume");

  controller.settleWhere("branch:");

  assert.equal(controller.isPending("branch:feature/a"), false);
  assert.equal(controller.isPending("branch:feature/b"), false);
  assert.equal(controller.isPending("session:work-1"), true);
});

test("timeout clears the pending entry and surfaces a one-shot notice", () => {
  const timers = createFakeTimers();
  let changes = 0;
  const controller = createLaunchPendingController({
    ...timers,
    onChange: () => {
      changes += 1;
    },
  });

  controller.begin("session:work-1", "Resume");
  assert.equal(changes, 1, "begin notifies listeners");

  timers.fireAll();

  assert.equal(controller.isPending("session:work-1"), false);
  assert.equal(changes, 2, "timeout notifies listeners");
  const notice = controller.consumeTimeoutNotice();
  assert.match(notice, /timed out/i);
  assert.equal(
    controller.consumeTimeoutNotice(),
    "",
    "notice is one-shot — consuming clears it",
  );
});

test("launch timeout maps to a sticky visible error toast in the app shell", () => {
  assert.deepEqual(launchTimeoutNotice("Continue work request timed out"), {
    level: "error",
    title: "Launch timed out",
    message: "Continue work request timed out",
  });
  assert.match(APP_SOURCE, /launchTimeoutNotice\(notice\)/);
  assert.match(
    APP_SOURCE,
    /id:\s*`launch-timeout-/,
    "the timeout notice must reach the shared visible toast stack",
  );
});

test("a refused Done or Discard says why, and a close that got through says nothing", () => {
  const error = "Its agent is still running. Stop the agent first.";
  assert.deepEqual(workCloseNotice({ work_id: "work-1", error }),
    { level: "error", title: "The work is not closed", message: error });
  assert.equal(workCloseNotice({ work_id: "work-1" }), null);
  assert.equal(launchTimeoutNotice("Close work request timed out; check the connection and retry.").title, "No answer yet");

  // The shell settles the wait either way, so the buttons come back.
  const settled = [], pushed = [], dismissed = [];
  const body = sourceBetween(APP_SOURCE, "const workCloseModel = createUiStateStore(null);", "function handleContinueWorkOutcome");
  const model = new Function("createUiStateStore", "launchPending", "alertsToasts", "workCloseNotice", "workClosePendingKey",
    `${body}; return workCloseModel;`)(createUiStateStore, { settle: key => settled.push(key) },
    { push: toast => pushed.push(toast), dismiss: id => dismissed.push(id) }, workCloseNotice, workClosePendingKey);
  model.update(() => ({ work_id: "work-1", error }));
  model.update(() => ({ work_id: "work-1" }));
  assert.deepEqual(settled, ["close:work-1", "close:work-1"]);
  assert.deepEqual(pushed.map(({ id, message }) => [id, message]), [["close-work-work-1", error]]);
  assert.deepEqual(dismissed, ["close-work-work-1"]);
});

test("launch pending changes immediately redraw the Knowledge surface (FR-630)", () => {
  const launchPendingSource = sourceBetween(
    APP_SOURCE,
    "const launchPending = createLaunchPendingController({",
    "const continueWorkDispatcher = createContinueWorkDispatcher({",
  );
  const onChangeSource = bracedBlockAfter(launchPendingSource, "onChange: () =>");

  assert.match(
    onChangeSource,
    /(?:renderKnowledgeBridge|renderAllKnowledge\w*)\(/,
    "pending begin, exact settlement, and timeout must redraw Related Work immediately",
  );
});

test("workspace Resume errors settle exactly before sticky feedback and cache-first refresh (FR-629)", () => {
  const errorCase = sourceBetween(
    APP_SOURCE,
    'case "workspace_resume_agent_error":',
    'case "workspace_resume_agent_started":',
  );
  const settleMatch = errorCase.match(
    /const\s+([A-Za-z_$][\w$]*)\s*=\s*launchPending\.settleAck\(event\)/,
  );

  assert.ok(settleMatch, "the shared exact-settle result must be retained");
  assert.equal(
    errorCase.match(/launchPending\.settleAck\(event\)/g)?.length,
    1,
    "the shared pending entry must settle exactly once",
  );

  const settledName = settleMatch[1];
  const settledBlock = bracedBlockAfter(errorCase, `if (${settledName})`);
  assert.match(settledBlock, /alertsToasts\.push\(\{/);
  assert.match(settledBlock, /level:\s*"error"/);
  assert.match(settledBlock, /event\?\.message|event\.message/);
  assert.match(settledBlock, /dismissible:\s*true/);
  assert.match(
    settledBlock,
    /timeoutMs:\s*0/,
    "Resume failures must remain visible until dismissed",
  );
  assert.match(
    settledBlock,
    /scheduleKnowledgeRelatedWorkRefresh\(true\)/,
    "an exact Resume failure must refresh Related Work through its cache-first scheduler",
  );
  assert.equal(
    errorCase.match(/alertsToasts\.push\(\{/g)?.length,
    1,
    "the Resume error case must not show feedback outside the exact-settle guard",
  );
  assert.equal(
    errorCase.match(/scheduleKnowledgeRelatedWorkRefresh\(true\)/g)?.length,
    1,
    "the Resume error case must not refresh outside the exact-settle guard",
  );
});

test("timeout duration uses the exported constant", () => {
  const recorded = [];
  const controller = createLaunchPendingController({
    setTimeoutFn(callback, ms) {
      recorded.push(ms);
      return 1;
    },
    clearTimeoutFn() {},
  });
  controller.begin("session:work-1", "Resume");
  assert.deepEqual(recorded, [LAUNCH_PENDING_TIMEOUT_MS]);
});

test("correlated Continue work settles only the exact operation and Work", () => {
  const timers = createFakeTimers();
  const controller = createLaunchPendingController(timers);

  assert.equal(
    controller.beginCorrelated(
      "continue:work-1",
      "continue-operation-1",
      "work-1",
      "Continue work",
    ),
    true,
  );
  assert.equal(
    controller.beginCorrelated(
      "continue:work-1",
      "continue-operation-2",
      "work-1",
      "Continue work",
    ),
    false,
    "a duplicate click cannot replace the in-flight operation",
  );
  assert.equal(
    controller.settleCorrelated({
      kind: "continue_work_outcome",
      operation_id: "stale-operation",
      work_id: "work-1",
    }),
    false,
    "a stale operation result has zero effect",
  );
  assert.equal(controller.isPending("continue:work-1"), true);
  assert.equal(
    controller.settleCorrelated({
      kind: "continue_work_outcome",
      operation_id: "continue-operation-1",
      work_id: "foreign-work",
    }),
    false,
    "a result for another Work has zero effect",
  );
  assert.equal(controller.isPending("continue:work-1"), true);
  assert.equal(
    controller.settleCorrelated({
      kind: "continue_work_outcome",
      operation_id: "continue-operation-1",
      work_id: "work-1",
    }),
    true,
  );
  assert.equal(controller.isPending("continue:work-1"), false);
});

test("Continue work timeout retains its operation id for an idempotent retry", () => {
  const timers = createFakeTimers();
  const controller = createLaunchPendingController(timers);

  controller.beginCorrelated(
    "continue:work-1",
    "continue-operation-1",
    "work-1",
    "Continue work",
  );
  timers.fireAll();

  assert.equal(controller.isPending("continue:work-1"), false);
  assert.equal(
    controller.correlatedOperation("continue:work-1"),
    "continue-operation-1",
    "timeout must retain the operation selected for authoritative retry",
  );
  assert.equal(controller.retryCorrelated("continue:work-1"), true);
  assert.equal(controller.isPending("continue:work-1"), true);
  assert.equal(
    controller.correlatedOperation("continue:work-1"),
    "continue-operation-1",
  );
});

test("Continue work dispatcher emits only opaque Work intent and reuses its operation on retry", () => {
  const timers = createFakeTimers();
  const pending = createLaunchPendingController(timers);
  const sent = [];
  let operationCount = 0;
  const dispatcher = createContinueWorkDispatcher({
    launchPending: pending,
    send: (message) => sent.push(message),
    createOperationId: () => `continue-operation-${++operationCount}`,
  });

  assert.equal(dispatcher.dispatch("work-opaque-1"), true);
  assert.deepEqual(sent, [{
    kind: "continue_work",
    operation_id: "continue-operation-1",
    work_id: "work-opaque-1",
  }]);
  assert.deepEqual(
    Object.keys(sent[0]).sort(),
    ["kind", "operation_id", "work_id"],
    "Session, conversation, generation, binding, and Host authority never cross the public wire",
  );

  assert.equal(
    dispatcher.dispatch("work-opaque-1"),
    false,
    "a duplicate click cannot send a second request",
  );
  timers.fireAll();
  assert.equal(dispatcher.dispatch("work-opaque-1"), true);
  assert.equal(sent.length, 2);
  assert.equal(
    sent[1].operation_id,
    "continue-operation-1",
    "a timeout retry preserves the idempotency key",
  );
  dispatcher.handleOutcome({
    kind: "continue_work_outcome",
    operation_id: "continue-operation-1",
    work_id: "work-opaque-1",
    outcome: "failed",
    error_code: "continuation_reconciliation_required",
    retryable: true,
  });
  assert.equal(pending.isPending("continue:work-opaque-1"), false);
  assert.equal(dispatcher.dispatch("work-opaque-1"), true);
  assert.equal(sent[2].operation_id, "continue-operation-1");
  dispatcher.handleOutcome({
    kind: "continue_work_outcome",
    operation_id: "continue-operation-1",
    work_id: "work-opaque-1",
    outcome: "failed",
    error_code: "candidate_launch_failed",
    retryable: true,
  });
  assert.equal(dispatcher.dispatch("work-opaque-1"), true);
  assert.equal(sent[3].operation_id, "continue-operation-2");
});

test("Continue work dispatcher ignores stale outcomes and settles only strong exact correlation", () => {
  const timers = createFakeTimers();
  const pending = createLaunchPendingController(timers);
  const dispatcher = createContinueWorkDispatcher({
    launchPending: pending,
    send() {},
    createOperationId: () => "continue-operation-1",
  });
  dispatcher.dispatch("work-opaque-1", { x: 0, y: 0, width: 1, height: 1 });

  assert.equal(dispatcher.handleOutcome({
    kind: "continue_work_outcome",
    operation_id: "stale-operation",
    work_id: "work-opaque-1",
    outcome: "continued_conversation",
  }), null);
  assert.equal(pending.isPending("continue:work-opaque-1"), true);

  assert.equal(dispatcher.handleOutcome({
    kind: "continue_work_outcome",
    operation_id: "continue-operation-1",
    work_id: "work-opaque-1",
    outcome: "continued_conversation",
    retryable: false,
  })?.outcome, "continued_conversation");
  assert.equal(pending.isPending("continue:work-opaque-1"), false);
});

test("Continue work outcome presentation distinguishes strong success, fallback, conflict, and failure", () => {
  assert.equal(isStrongContinueWorkSuccess({ outcome: "focused_existing" }), true);
  assert.equal(isStrongContinueWorkSuccess({ outcome: "continued_conversation" }), true);
  assert.equal(isStrongContinueWorkSuccess({ outcome: "started_with_handoff" }), true);
  assert.equal(isStrongContinueWorkSuccess({ outcome: "conflict_unknown" }), false);
  assert.equal(isStrongContinueWorkSuccess({ outcome: "failed" }), false);

  assert.deepEqual(
    continueWorkOutcomeNotice({ outcome: "started_with_handoff" }),
    {
      level: "info",
      title: "Work continued",
      message: "The previous conversation was unavailable, so a new conversation started with handoff context.",
    },
  );
  assert.deepEqual(
    continueWorkOutcomeNotice({
      outcome: "conflict_unknown",
      message: "The current owner could not be verified.",
      retryable: true,
    }),
    {
      level: "warn",
      title: "Continue work needs attention",
      message: "The current owner could not be verified.",
    },
  );
  assert.deepEqual(
    continueWorkOutcomeNotice({
      outcome: "failed",
      message: "The candidate did not become ready.",
      retryable: true,
    }),
    {
      level: "error",
      title: "Continue work failed",
      message: "The candidate did not become ready. You can try again.",
    },
  );
});

test("a Resume that was accepted and then failed is told, once", () => {
  const launchPending = createLaunchPendingController({
    setTimeoutFn: () => 1,
    clearTimeoutFn: () => {},
  });
  const dispatcher = createContinueWorkDispatcher({ launchPending, send: () => {} });
  const outcome = (operationId, kind) => ({
    kind: "continue_work_outcome",
    operation_id: operationId,
    work_id: "work-1",
    outcome: kind,
  });
  const accept = (operationId) => {
    launchPending.begin("session:session-1", "Resume", operationId);
    launchPending.settleAck({
      kind: "workspace_resume_agent_started",
      operation_id: operationId,
      session_id: "session-1",
    });
    assert.equal(launchPending.isPending("session:session-1"), false);
  };

  accept("resume-1");
  const failed = outcome("resume-1", "failed");
  assert.equal(dispatcher.handleOutcome(failed), failed);
  assert.equal(dispatcher.handleOutcome(failed), null, "told once");

  accept("resume-2");
  const unknown = outcome("resume-2", "conflict_unknown");
  assert.equal(dispatcher.handleOutcome(unknown), unknown);

  accept("resume-3");
  assert.equal(dispatcher.handleOutcome(outcome("resume-3", "continued_conversation")), null);
  assert.equal(dispatcher.handleOutcome(outcome("somebody-else", "failed")), null);
});

// launch-flow-responsiveness AS-6.1c: a start that never left the page is not
// waited for, and the next press asks for the same start.
test("a Continue work that could not be sent frees the button and keeps its operation", () => {
  const cleared = [];
  const launchPending = createLaunchPendingController({ setTimeoutFn: () => 1, clearTimeoutFn: timer => cleared.push(timer) });
  const sent = [];
  let answer = "unavailable", made = 0;
  const dispatcher = createContinueWorkDispatcher({ launchPending, createOperationId: () => `operation-${++made}`,
    send: message => { sent.push(message); return answer; } });
  assert.equal(dispatcher.dispatch("work-1"), false);
  assert.equal(launchPending.pendingCount(), 0);
  assert.deepEqual(cleared, [1]);
  answer = "sent";
  assert.equal(dispatcher.dispatch("work-1"), true);
  assert.equal(launchPending.pendingCount(), 1);
  assert.deepEqual(sent.map(message => message.operation_id), ["operation-1", "operation-1"]);
});
