import assert from "node:assert/strict";
import { test } from "node:test";
import { createAgentActivityModel, createAgentRosterModel, createAgentScheduleModel, createLandedMetricModel } from "../agent-activity-model.js";

test("Landed metrics reject foreign, late and disconnected responses and expire conservatively", () => {
  let mono = 1000, wall = 10000, project = "project", timer;
  const sent = [], ids = ["one", "two", "three"];
  const metric = createLandedMetricModel({
    projectKey: () => project, now: () => mono, wallNow: () => wall,
    requestId: () => ids.shift(), send: message => { sent.push(message); return "sent"; },
    setTimer: (callback, delay) => { timer = { callback, delay }; return timer; },
    clearTimer: () => {},
  });
  assert.equal(metric.request(), true);
  assert.equal(metric.apply({ project_key: "other", request_id: "one", count: 3, valid_for_ms: 1000 }), false);
  assert.equal(metric.apply({ project_key: "project", request_id: "old", count: 3, valid_for_ms: 1000 }), false);
  mono += 200; wall += 200;
  assert.equal(metric.apply({ project_key: "project", request_id: "one", count: 0, valid_for_ms: 1000 }), true);
  assert.equal(metric.model.read().count, 0);
  assert.equal(timer.delay, 800, "subtract the full request/response duration");
  mono += 800; wall += 800; timer.callback();
  assert.equal(metric.model.read().count, null);
  assert.equal(metric.request(), true);
  metric.clear();
  assert.equal(metric.apply({ project_key: "project", request_id: "two", count: 2, valid_for_ms: 1000 }), false);
  assert.equal(metric.request(), true);
  project = "another";
  assert.equal(metric.apply({ project_key: "project", request_id: "three", count: 2, valid_for_ms: 1000 }), false);
  assert.equal(metric.model.read().count, null);
});

test("Landed expiry preserves a newer request and send failures remain unknown", () => {
  let mono = 0, wall = 10000, timer, calls = 0;
  const metric = createLandedMetricModel({
    projectKey: () => "project", now: () => mono, wallNow: () => wall,
    requestId: () => String(++calls), send: () => "sent",
    setTimer: callback => { timer = callback; return callback; }, clearTimer: () => {},
  });
  metric.request();
  assert.equal(metric.apply({ project_key: "project", request_id: "1", count: 1, valid_for_ms: 1000 }), true);
  mono = 900; wall += 900;
  metric.request();
  mono = 1000; wall += 100; timer();
  assert.equal(metric.model.read().count, null);
  assert.equal(metric.apply({ project_key: "project", request_id: "2", count: 2, valid_for_ms: 1000 }), true);
  assert.equal(metric.model.read().count, 2);
  const unavailable = createLandedMetricModel({ projectKey: () => "project", requestId: () => "x",
    now: () => 0, wallNow: () => 0, send: () => { throw new Error("closed"); } });
  assert.equal(unavailable.request(), false);
  assert.equal(unavailable.model.read().count, null);
});

test("plans accept only canonical project revisions and keep the current plan until readback", () => {
  const { model, applyAgentScheduleSnapshot, applyAgentScheduleError,
    beginAgentScheduleRequest, clearAgentSchedule } = createAgentScheduleModel("project");
  const snapshot = { project_key: "project", roster_revision: 3, queue_revision: "queue-3",
    schedule_revision: 2, members: [{ agent_member_id: "m1", issues: [{ issue_number: 42, reason: "queue_order" }], empty_reason: null }] };
  applyAgentScheduleSnapshot({ ...snapshot, project_key: "other" });
  assert.equal(model.read().snapshot, null);
  applyAgentScheduleSnapshot(snapshot);
  const action = { kind: "reassign", issue_number: 42, source_member_id: "m1", target_member_id: "m2",
    expected_roster_revision: 3, expected_queue_revision: "queue-3", expected_schedule_revision: 2 };
  assert.equal(beginAgentScheduleRequest(action), true);
  assert.equal(beginAgentScheduleRequest(action), false, "only one move can be pending");
  assert.equal(model.read().pending, true);
  assert.deepEqual(model.read().snapshot, snapshot, "sending is not a successful move");
  applyAgentScheduleSnapshot({ ...snapshot });
  assert.equal(model.read().pending, true, "a delayed pre-move read is not the move's acknowledgement");
  applyAgentScheduleError({ project_key: "other", message: "unrelated" });
  assert.equal(model.read().pending, true);
  applyAgentScheduleError({ project_key: "project", message: "Schedule changed; refresh and retry" });
  assert.deepEqual(model.read().snapshot, snapshot);
  assert.equal(model.read().pending, false);
  assert.match(model.read().error, /refresh/);
  assert.equal(beginAgentScheduleRequest(action), false, "an error requires a canonical refresh");
  assert.equal(beginAgentScheduleRequest({ kind: "read" }), true);
  assert.equal(beginAgentScheduleRequest({ kind: "read" }), true, "Refresh recovers a lost response");
  applyAgentScheduleSnapshot({ ...snapshot, schedule_revision: 1 });
  assert.equal(model.read().pending, true, "a stale reply cannot ACK the pending read");
  const saved = { ...snapshot, schedule_revision: 3, members: [{ agent_member_id: "m2", issues: [{ issue_number: 42, reason: "assigned_by_you" }] }] };
  applyAgentScheduleSnapshot(saved);
  assert.deepEqual(model.read().snapshot, saved);
  assert.equal(model.read().error, null);
  assert.equal(model.read().pending, false);
  assert.equal(beginAgentScheduleRequest(action), false, "a captured stale action cannot be submitted");
  applyAgentScheduleSnapshot({ ...snapshot, roster_revision: 2, schedule_revision: 4 });
  assert.deepEqual(model.read().snapshot, saved, "an older roster cannot resurrect members");
  clearAgentSchedule();
  assert.equal(model.read().snapshot, null, "disconnect invalidates mutation authority");
  assert.equal(beginAgentScheduleRequest(action), false);
});

const namedRoster = (revision, name = "Ada", overrides = {}) => ({ project_key: "project", revision,
  members: [{ agent_member_id: "m1", name, enabled: true, assignment: { session_id: "s1" }, agent_id: "codex", history: [{ name: "Ada" }] },
    { agent_member_id: "m2", name: "Resting", enabled: false }], ...overrides });
function nameController(sent) {
  const frames = new Set(), controller = createAgentRosterModel("project", { onRename: request => sent.push(request),
    scheduleFrame: callback => { frames.add(callback); return () => frames.delete(callback); } });
  return { ...controller, flush() { for (const callback of [...frames]) { frames.delete(callback); callback(); } } };
}

const usageMinute = (offset, tokens) => ({
  started_at: new Date(Date.UTC(2026, 10, 17, 12, offset)).toISOString(), tokens,
});

test("the roster takes only this project's answers, and an old answer changes nothing", () => {
  const c = createAgentRosterModel("project", { scheduleFrame: fn => { fn(); return () => {}; } });
  const snapshot = { project_key: "project", revision: 3, members: [{ agent_member_id: "a", name: "One" }], error: null };
  assert.equal(c.applyAgentRosterSnapshot({ ...snapshot, project_key: "other" }), false);
  assert.equal(c.applyAgentRosterSnapshot(snapshot), true);
  assert.equal(c.applyAgentRosterSnapshot({ ...snapshot, revision: 2, members: [] }), false);
  assert.deepEqual(c.model.read().members.map(member => [member.member_id, member.name]), [["a", "One"]]);
  assert.equal(c.beginAgentRosterRequest({ project_key: "project", request_id: "r1", action: { kind: "rename" } }), false);
  assert.equal(c.beginAgentRosterRequest({ project_key: "project", request_id: "r2", action: { kind: "read" } }), true);
  c.applyAgentRosterError({ project_key: "project", request_id: "r1", message: "old" });
  assert.equal(c.model.read().error, null);
  c.applyAgentRosterError({ project_key: "project", request_id: "r2", message: "cannot read" });
  assert.equal(c.model.read().error, "cannot read");
  c.beginAgentRosterRequest({ project_key: "project", request_id: "r3", action: { kind: "read" } });
  c.applyAgentRosterSnapshot(snapshot, "r3");
  assert.equal(c.model.read().error, null, "a read that works clears the error it saw");
});

test("Works telemetry sums measured project conversations once, preserves missing and excludes account totals", async () => {
  const { selectWorksTelemetry } = await import("../agent-activity-model.js");
  const usage = { session_id: "s1", provider: "codex", provider_session_id: "conversation", project_path: "/repo", active: true,
    state: { kind: "ok" }, input_tokens: 20, output_tokens: 0, cache_read_tokens: 10, cache_creation_tokens: null,
    context_left_pct: 80, reported_context_left_pct: null,
    telemetry: { today_input_tokens: 20, today_output_tokens: 0, today_cache_read_tokens: 10,
      today_cache_creation_tokens: null, minute_buckets: Array.from({ length: 30 }, (_, i) => usageMinute(i, 0)) } };
  const params = { projectRoot: "/repo", sessions: [usage, { ...usage, project_path: "/other", input_tokens: 999 }],
    agents: [{ window_id: "w1", session_id: "s1" }], works: [{ agents: [{ session_id: "s1" }], works: [
      { agents: [{ session_id: "old" }], execution_diagnosis: { verification_state: "failed" } },
      { agents: [{ session_id: "s1" }], execution_diagnosis: { verification_state: "passed" } },
    ] }] };
  const result = selectWorksTelemetry(params);
  assert.equal(result.today.input_tokens, 20);
  assert.equal(result.today.cache_tokens, 10);
  assert.equal(result.by_window.w1.cache_tokens, 10);
  const claude = { ...usage, provider: "claude_code", cache_creation_tokens: 3,
    model: "claude-sonnet-4-5",
    telemetry: { ...usage.telemetry, today_cache_creation_tokens: 3 } };
  const claudeResult = selectWorksTelemetry({ ...params, sessions: [claude], bySession: { s1: { model: null, branch: "pm/resident" } } });
  assert.equal(claudeResult.by_window.w1.cache_tokens, 13);
  assert.equal(claudeResult.by_window.w1.model, "claude-sonnet-4-5", "missing Session model cannot erase measured provider model");
  assert.equal(claudeResult.by_window.w1.branch, "pm/resident");
  assert.equal(claudeResult.today.cache_tokens, 13);
  const incompleteClaude = selectWorksTelemetry({ ...params, sessions: [{ ...usage, provider: "claude_code" }] });
  assert.equal(incompleteClaude.by_window.w1.cache_tokens, null);
  assert.equal(incompleteClaude.today.cache_tokens, null);
  assert.equal(result.today.output_tokens, 0);
  assert.equal(Object.hasOwn(result.today, "cost_usd"), false);
  assert.equal(Object.hasOwn(result.today, "landed_pr_count"), false);
  assert.ok(result.availability, "Works must explain the availability of Today and Fleet");
  assert.equal(result.availability.today.state, "measured");
  assert.equal(result.availability.fleet.state, "measured");
  assert.equal(result.by_window.w1.verification, "Passed");
  assert.equal(result.by_window.w1.context_remaining_percent, null, "estimated context is never presented as reported");
  assert.equal(result.fleet_tokens_per_minute.at(-1), 0);
  assert.equal(selectWorksTelemetry({ ...params, sessions: [{ ...usage, telemetry: null }] }).today.input_tokens, null);
  assert.equal(selectWorksTelemetry({ ...params, sessions: [usage, usage] }).today.input_tokens, 20);
  assert.equal(selectWorksTelemetry({ ...params, sessions: [{ ...usage, state: { kind: "no_data" }, telemetry: null }] }).by_window.w1.input_tokens, null);
  const noData = { ...usage, state: { kind: "no_data" }, telemetry: null };
  assert.equal(claudeResult.by_window.w1.substituted_for, null);
  assert.equal(selectWorksTelemetry({ ...params, sessions: [{ ...noData, substituted_for: "astra" }] }).by_window.w1.substituted_for, "astra",
    "a downgrade is known before the first measured turn");
  const absent = selectWorksTelemetry({ ...params, sessions: [noData] });
  assert.equal(absent.availability.today.state, "no_data");
  assert.equal(absent.availability.fleet.state, "no_data");
  const partial = selectWorksTelemetry({ ...params, sessions: [usage, { ...noData, provider_session_id: "history" }] });
  assert.equal(partial.today.input_tokens, null, "a partial subtotal must not become a Today total");
  assert.equal(partial.availability.today.state, "partial");
  const failed = selectWorksTelemetry({ ...params, sessions: [{ ...noData, state: { kind: "unavailable", reason: "Transcript cannot be read" } }] });
  assert.equal(failed.availability.today.state, "unavailable");
  assert.match(failed.availability.today.detail, /Transcript cannot be read/);
  assert.equal(failed.availability.fleet.state, "unavailable");
  const incomplete = selectWorksTelemetry({ ...params, sessions: [{ ...usage, telemetry: { ...usage.telemetry,
    quality: "partial", today_input_tokens: null, today_output_tokens: null,
    minute_buckets: usage.telemetry.minute_buckets.map(bucket => ({ ...bucket, tokens: null })) } }] });
  assert.equal(incomplete.availability.today.state, "partial");
  assert.equal(incomplete.availability.fleet.state, "partial");
  assert.ok(incomplete.fleet_tokens_per_minute.every(value => value === null));
});

test("Fleet averages five completed minutes with timestamp-aligned coverage", async () => {
  const { selectWorksTelemetry } = await import("../agent-activity-model.js");
  const session = (name, offset, spike) => ({
    session_id: name, provider: "codex", project_path: "/repo", active: true, state: { kind: "ok" },
    telemetry: { minute_buckets: Array.from({ length: 30 }, (_, index) =>
      usageMinute(index + offset, index === 29 ? 1000 : index + offset === 28 ? spike : 10)) },
  });
  const first = session("one", 0, 50), second = session("two", 0, 100);
  const agents = [first, second].map(row => ({ window_id: row.session_id, session_id: row.session_id }));
  const fleet = (...sessions) => selectWorksTelemetry({ sessions, projectRoot: "/repo", agents }).fleet_tokens_per_minute;
  assert.equal(fleet(first, second).length, 25);
  assert.deepEqual(fleet(first, second).slice(-2), [20, 46]);
  assert.deepEqual(fleet(first, session("two", 1, 100)).slice(-3), [20, 46, null],
    "the previous shared minute stays measured across unequal observation boundaries");
  const missing = session("two", 0, 100);
  missing.telemetry.minute_buckets[27].tokens = null;
  assert.deepEqual(fleet(first, missing).slice(-3), [20, null, null]);
  assert.ok(fleet(first).every(value => value === null));
});

const agent = (id, issue_number = null, is_pm = false) => ({
  window_id: `project::${id}`, session_id: `session-${id}`,
  runtime_incarnation: 1, issue_number, is_pm,
});
const snapshot = (agents, overrides = {}) => ({ project_key: "project", host_id: "host",
  observed_at: "2026-10-24T14:00:00Z", agents, ...overrides });

test("AC34 one shared census counts agents, distinct issues and PM independently", () => {
  const { model, applyAgentActivitySnapshot, clearAgentActivity } = createAgentActivityModel("project");
  assert.equal(model.read().count, null, "missing evidence is unknown, not a measured zero");
  const pm = agent("pm", null, true);
  const agents = [pm, agent("one", 4777), agent("two", 4777), agent("three", 5016), agent("four", 3431)];
  applyAgentActivitySnapshot(snapshot([...agents, pm]));
  assert.equal(model.read().count, 5);
  assert.equal(model.read().issueCount, 3);
  assert.equal(model.read().pmCount, 1);
  assert.equal(model.read().byIssue[4777].length, 2);
  applyAgentActivitySnapshot(snapshot(agents.slice(0, 2), { observed_at: "2026-10-24T14:00:01Z" }));
  assert.equal(model.read().count, 2, "a child exit removes membership without a Work mutation");
  applyAgentActivitySnapshot(snapshot(agents));
  assert.equal(model.read().count, 2, "an older projection cannot resurrect exited children");
  applyAgentActivitySnapshot(snapshot(agents, { project_key: "other", observed_at: "2026-10-24T14:00:02Z" }));
  assert.equal(model.read().count, 2, "another project cannot replace this census");
  clearAgentActivity();
  assert.equal(model.read().count, null, "disconnection invalidates the census");
  applyAgentActivitySnapshot(snapshot([]));
  assert.equal(model.read().count, 0, "an observed empty census is a measured zero");
});

test("AC34 unmeasured projections preserve the census and observed unknown keeps its watermark", () => {
  const { model, applyAgentActivitySnapshot } = createAgentActivityModel("project");
  const agents = [agent("one", 4777)];
  applyAgentActivitySnapshot(snapshot(agents));
  applyAgentActivitySnapshot(undefined);
  assert.equal(model.read().count, 1, "a cleanup producer without a census cannot erase measured activity");
  applyAgentActivitySnapshot(snapshot(null, { observed_at: "2026-10-24T14:00:02Z" }));
  assert.equal(model.read().count, null, "an unavailable observation is unknown, not zero");
  applyAgentActivitySnapshot(snapshot(agents, { observed_at: "2026-10-24T14:00:01Z" }));
  assert.equal(model.read().count, null, "an older positive cannot replace an unavailable observation");
  applyAgentActivitySnapshot(snapshot([], { observed_at: "2026-10-24T14:00:03Z" }));
  assert.equal(model.read().count, 0, "a fresh empty observation is a measured zero");
});


test("member tokens use measured conversations and never count Codex cache twice", async () => {
  const { selectWorksTelemetry } = await import("../agent-activity-model.js");
  const row = { project_path: "/repo", state: { kind: "ok" }, output_tokens: 2, active: true };
  const result = selectWorksTelemetry({ projectRoot: "/repo", sessions: [
    { ...row, provider: "codex", provider_session_id: "c1", agent_member_id: "m1", input_tokens: 20, cache_read_tokens: 10, cache_creation_tokens: 0 },
    { ...row, provider: "claude_code", provider_session_id: "c2", agent_member_id: "m2", input_tokens: 5, cache_read_tokens: 7, cache_creation_tokens: 3 },
    { ...row, provider: "claude_code", provider_session_id: "c3", agent_member_id: "m3", input_tokens: 5, cache_read_tokens: null, cache_creation_tokens: 3 },
  ] });
  assert.equal(result.by_member.m1, 22);
  assert.equal(result.by_member.m2, 17);
  assert.equal(result.by_member.m3, null);
});


test("switch requests retain their identity until matching project receipts and reject duplicates", async () => {
  const { createAgentSwitchModel } = await import("../agent-activity-model.js");
  assert.equal(typeof createAgentSwitchModel, "function");
  const { model, beginAgentSwitchRequest, applyAgentSwitchSnapshot, applyAgentSwitchError } = createAgentSwitchModel("project");
  const action = { kind: "request", operation_id: "operation-one", member_id: "m1", expected_roster_revision: 3, target_issue_number: 5002 };
  assert.equal(beginAgentSwitchRequest(action), true);
  assert.deepEqual(model.read().pending, action);
  assert.equal(beginAgentSwitchRequest(action), false);
  applyAgentSwitchError({ project_key: "project", operation_id: "older-operation", message: "Earlier request failed" });
  applyAgentSwitchError({ project_key: "project", message: "An earlier read failed" });
  assert.deepEqual(model.read().pending, action, "uncorrelated errors cannot acknowledge a switch");
  assert.equal(model.read().error, null);
  const intent = { operation_id: action.operation_id, member_id: "m1", source_issue_number: 4777, target_issue_number: 5002, stage: "requested", reason: "Waiting for a safe checkpoint" };
  applyAgentSwitchSnapshot({ project_key: "other", intents: [intent] });
  applyAgentSwitchError({ project_key: "other", message: "No" });
  applyAgentSwitchSnapshot({ project_key: "project", intents: [{ ...intent, operation_id: "older-operation", stage: "completed" }] });
  assert.deepEqual(model.read().pending, action);
  assert.equal(model.read().intents.length, 0, "a delayed unrelated receipt cannot become this switch");
  applyAgentSwitchSnapshot({ project_key: "project", intents: [intent] });
  assert.equal(model.read().pending, null);
  assert.deepEqual(model.read().intents, [intent]);
  assert.equal(beginAgentSwitchRequest({ ...action, operation_id: "another" }), false, "an active switch owns the member");
});

test("switch cancellation and disconnect preserve unknown outcomes without stale progress or success", async () => {
  const { createAgentSwitchModel } = await import("../agent-activity-model.js");
  assert.equal(typeof createAgentSwitchModel, "function");
  const { model, beginAgentSwitchRequest, applyAgentSwitchSnapshot, clearAgentSwitch } = createAgentSwitchModel("project");
  const intent = { operation_id: "operation-one", member_id: "m1", source_issue_number: 4777, target_issue_number: 5002, stage: "checkpoint_verified" };
  const receipt = value => applyAgentSwitchSnapshot({ project_key: "project", intents: [value] });
  receipt(intent);
  assert.equal(beginAgentSwitchRequest({ kind: "cancel", operation_id: intent.operation_id }), true);
  assert.equal(beginAgentSwitchRequest({ kind: "cancel", operation_id: intent.operation_id }), false);
  receipt({ ...intent, stage: "checkpointing" });
  assert.equal(model.read().intents[0].stage, "checkpoint_verified");
  assert.equal(model.read().pending.kind, "cancel", "an old progress event does not acknowledge cancellation");
  receipt({ ...intent, stage: "cancelled" });
  assert.equal(model.read().pending, null);
  const action = { kind: "request", operation_id: "operation-two", member_id: "m1", expected_roster_revision: 3, target_issue_number: 5003 };
  assert.equal(beginAgentSwitchRequest(action), true);
  clearAgentSwitch();
  assert.equal(model.read().disconnected, true);
  assert.deepEqual(model.read().pending, action, "response loss retains the request identity");
  receipt({ ...intent, stage: "completed" });
  assert.deepEqual(model.read().pending, action, "an older operation cannot confirm a new switch");
  receipt({ ...intent, operation_id: action.operation_id, target_issue_number: 5003, stage: "stopping_current" });
  assert.equal(model.read().disconnected, false);
  assert.equal(model.read().pending, null);
  assert.equal(beginAgentSwitchRequest({ kind: "cancel", operation_id: action.operation_id }), false, "stopping is past the cancel boundary");
});


test("switch refresh selects the latest timestamped operation without terminal regression", async () => {
  const { createAgentSwitchModel } = await import("../agent-activity-model.js");
  const { model, applyAgentSwitchSnapshot } = createAgentSwitchModel("project");
  const old = { operation_id: "old", member_id: "m1", source_issue_number: 4777, target_issue_number: 5002, stage: "completed", created_at: "2026-10-25T00:00:00Z" };
  const latest = { ...old, operation_id: "new", target_issue_number: 5003, stage: "failed", created_at: "2026-10-25T00:01:00Z" };
  applyAgentSwitchSnapshot({ project_key: "project", intents: [old] });
  applyAgentSwitchSnapshot({ project_key: "project", intents: [latest, old] });
  assert.deepEqual(model.read().intents, [latest], "refresh observes a later switch by the same member");
  applyAgentSwitchSnapshot({ project_key: "project", intents: [old, { ...latest, stage: "stopping_current" }] });
  assert.deepEqual(model.read().intents, [latest], "an old progress receipt cannot undo the final result");
});

test("saved work tracks return, resume, and recovery without a target issue", async () => {
  const { createAgentSwitchModel } = await import("../agent-activity-model.js");
  const { model, applyAgentSwitchSnapshot, beginAgentSwitchRequest } = createAgentSwitchModel("project");
  const intent = { operation_id: "return", member_id: "m1", source_issue_number: 4777, disposition: "save_and_return" };
  const observe = stage => {
    applyAgentSwitchSnapshot({ project_key: "project", intents: [{ ...intent, stage }] });
    return model.read().intents[0]?.stage;
  };
  assert.equal(observe("checkpoint_verified"), "checkpoint_verified");
  assert.equal(beginAgentSwitchRequest({ kind: "cancel", operation_id: intent.operation_id }), false);
  assert.equal(observe("stopping_current"), "stopping_current");
  assert.equal(observe("returned"), "returned");
  assert.equal(observe("resuming"), "resuming");
  assert.equal(observe("returned"), "returned");
  assert.equal(observe("checkpoint_verified"), "returned");
  assert.equal(observe("completed"), "completed");
  assert.equal(observe("resuming"), "completed");
});


test("only a correlated Unknown read may release an absent local switch for a new explicit request", async t => {
  const crypto = globalThis.crypto, descriptor = Object.getOwnPropertyDescriptor(crypto, "randomUUID");
  t.after(() => {
    if (descriptor) Object.defineProperty(crypto, "randomUUID", descriptor);
    else delete crypto.randomUUID;
  });
  Object.defineProperty(crypto, "randomUUID", { configurable: true, value: undefined });
  const { createAgentSwitchModel } = await import("../agent-activity-model.js");
  const { model, beginAgentSwitchRequest, applyAgentSwitchSnapshot, clearAgentSwitch } = createAgentSwitchModel("project");
  const action = { kind: "request", operation_id: "operation-one", member_id: "m1", expected_roster_revision: 3, target_issue_number: 5002 };
  beginAgentSwitchRequest(action);
  const earlierRead = { kind: "read" }; beginAgentSwitchRequest(earlierRead);
  assert.equal(typeof earlierRead.request_id, "string");
  assert.ok(earlierRead.request_id.length > 0, "read correlation does not require the secure-context UUID API");
  clearAgentSwitch();
  applyAgentSwitchSnapshot({ project_key: "project", request_id: earlierRead.request_id, intents: [] });
  assert.deepEqual(model.read().pending, action, "a read issued before Unknown is not recovery evidence");
  const recoveryRead = { kind: "read" }; beginAgentSwitchRequest(recoveryRead);
  assert.notEqual(recoveryRead.request_id, earlierRead.request_id);
  applyAgentSwitchSnapshot({ project_key: "project", intents: [] });
  applyAgentSwitchSnapshot({ project_key: "other", request_id: recoveryRead.request_id, intents: [] });
  assert.deepEqual(model.read().pending, action, "tick and other-project snapshots cannot release the request");
  applyAgentSwitchSnapshot({ project_key: "project", request_id: recoveryRead.request_id, intents: [] });
  assert.equal(model.read().pending, null);
  assert.equal(model.read().disconnected, false);
  assert.equal(model.read().notice.message, "No saved request was observed. Request again to recheck the current member.");
  assert.equal(model.read().intents.length, 0, "absence never fabricates a terminal result");
  const next = { ...action, operation_id: "operation-two" };
  assert.equal(beginAgentSwitchRequest(next), true, "only a fresh explicit click starts another operation");
  applyAgentSwitchSnapshot({ project_key: "project", request_id: recoveryRead.request_id, intents: [] });
  assert.deepEqual(model.read().pending, next, "the old correlated read cannot release a newer request");
});


test("server Unknown keeps saved-source recovery against old progress and accepts an explicit recovery receipt", async () => {
  const { createAgentSwitchModel } = await import("../agent-activity-model.js");
  const { model, applyAgentSwitchSnapshot } = createAgentSwitchModel("project");
  const unknown = { operation_id: "operation", member_id: "m1", source_issue_number: 4777, target_issue_number: 5002,
    stage: "unknown", saved_work_id: "saved-source", can_resume_saved: true };
  const receipt = intent => applyAgentSwitchSnapshot({ project_key: "project", intents: [intent] });
  receipt(unknown);
  receipt({ ...unknown, stage: "stopping_current", saved_work_id: null, can_resume_saved: false });
  assert.deepEqual(model.read().intents, [unknown], "a delayed read cannot hide canonical Unknown recovery");
  receipt({ ...unknown, stage: "cancelled", can_resume_saved: false });
  assert.equal(model.read().intents[0].stage, "cancelled", "the explicit saved-source recovery receipt remains observable");
});

test("AC16 equal usage pushes keep the roster and Works telemetry snapshots", async () => {
  const { selectWorksTelemetry, retainWorksTelemetry } = await import("../agent-activity-model.js");
  const { model, applyAgentRosterSnapshot, applyAgentRosterUsage } = createAgentRosterModel("project");
  applyAgentRosterSnapshot({ project_key: "project", revision: 1, members: [{ agent_member_id: "m1", name: "One" }] });
  const usage = tokens => [{ project_path: "/repo", state: { kind: "ok" }, active: true, provider: "codex", provider_session_id: "c1",
    session_id: "s1", agent_member_id: "m1", input_tokens: tokens, cache_read_tokens: 0, cache_creation_tokens: 0, output_tokens: 0,
    telemetry: { minute_buckets: [{ started_at: "2026-11-14T00:00:00Z", tokens }] } }];
  applyAgentRosterUsage(usage(5), "/repo");
  const roster = model.read();
  assert.equal(roster.members[0].tokens, 5);
  applyAgentRosterUsage(usage(5), "/repo");
  applyAgentRosterUsage([...usage(9).map(row => ({ ...row, project_path: "/other" })), ...usage(5)], "/repo");
  assert.equal(model.read(), roster, "an equal member usage push keeps the roster snapshot");
  applyAgentRosterUsage(usage(6), "/repo");
  assert.equal(model.read().members[0].tokens, 6, "a changed member usage still reaches the roster");

  const select = tokens => selectWorksTelemetry({ projectRoot: "/repo", sessions: usage(tokens),
    agents: [{ window_id: "w1", session_id: "s1" }], bySession: { s1: { branch: "work/one" } } });
  const telemetry = select(5);
  assert.equal(retainWorksTelemetry(telemetry, select(5)), telemetry, "equal telemetry keeps the rendered snapshot");
  const changed = select(6);
  assert.equal(retainWorksTelemetry(telemetry, changed), changed);
  assert.equal(retainWorksTelemetry(null, telemetry), telemetry);
});
