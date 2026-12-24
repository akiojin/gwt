import assert from "node:assert/strict";
import { test } from "node:test";
import { createAgentActivityModel, createAgentRosterModel, createAgentScheduleModel, createMemberTuningModel, createLandedMetricModel } from "../agent-activity-model.js";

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

test("roster receipts are project-scoped and stale revisions cannot undo a member change", async () => {
  const { createAgentRosterModel } = await import("../agent-activity-model.js");
  const { model, applyAgentRosterSnapshot, applyAgentRosterError } = createAgentRosterModel("project");
  const member = { agent_member_id: "member-1", name: "Ada", enabled: true };
  applyAgentRosterSnapshot({ project_key: "other", revision: 4, members: [member] });
  assert.equal(model.read().members.length, 0);
  applyAgentRosterSnapshot({ project_key: "project", revision: 3, members: [member], capacity: 1 });
  assert.equal(model.read().members[0].member_id, "member-1");
  applyAgentRosterSnapshot({ project_key: "project", revision: 2, members: [] });
  assert.equal(model.read().members.length, 1);
  applyAgentRosterSnapshot({ project_key: "project", revision: 3, members: [member], error: "stale revision; refresh and retry" });
  assert.match(model.read().error, /refresh/);
  applyAgentRosterError({ project_key: "project", message: "Read unavailable" });
  assert.equal(model.read().error, "Read unavailable");
});

const namedRoster = (revision, name = "Ada", overrides = {}) => ({ project_key: "project", revision,
  members: [{ agent_member_id: "m1", name, enabled: true, assignment: { session_id: "s1" }, agent_id: "codex", history: [{ name: "Ada" }] },
    { agent_member_id: "m2", name: "Resting", enabled: false }], ...overrides });
function nameController(sent) {
  const frames = new Set(), controller = createAgentRosterModel("project", { onRename: request => sent.push(request),
    scheduleFrame: callback => { frames.add(callback); return () => frames.delete(callback); } });
  return { ...controller, flush() { for (const callback of [...frames]) { frames.delete(callback); callback(); } } };
}

test("PM member names use the shared writer with lossless roster revisions", () => {
  const sent = [], { model, editAgentMemberName, applyAgentRosterSnapshot } = nameController(sent);
  const snapshot = (revision, name = "Project Manager") => ({ project_key: "project",
    revision: Number(revision), revision_decimal: revision,
    members: [{ agent_member_id: "pm", name, enabled: true, is_pm: true,
      pm_eligible: true, pm_project_key: "project", assignment: { role: "pm", session_id: "pm-session" } }] });
  applyAgentRosterSnapshot(snapshot("18446744073709551614"));
  editAgentMemberName("pm", "Maple");
  assert.equal(sent.length, 1);
  assert.equal(sent[0].expected_revision, "18446744073709551614");
  assert.deepEqual(sent[0].action, { kind: "rename", member_id: "pm", name: "Maple" });
  applyAgentRosterSnapshot(snapshot("18446744073709551615", "Maple"), sent[0].request_id);
  assert.equal(model.read().name_edits.pm.status, "saved");
  assert.equal(model.read().members[0].assignment.session_id, "pm-session");
  applyAgentRosterSnapshot(snapshot("18446744073709551614", "Older name"));
  applyAgentRosterSnapshot(snapshot("18446744073709551616", "Overflow"));
  assert.equal(model.read().members[0].name, "Maple");
});

test("shared member tuning serializes each role and preserves drafts through conflict, IME and reconnect", () => {
  const sent = [], frames = new Set();
  const controller = createMemberTuningModel("project", { onSave: request => sent.push(request),
    scheduleFrame: callback => { frames.add(callback); return () => frames.delete(callback); } });
  const { model, applyTuningSnapshot, editTuning, applyTuningError, retryTuning, disconnectTuning } = controller;
  const saved = (role, revision, model = null, reasoning = null) => ({ project_key: "project", role,
    member_id: "m1", agent_id: "codex", model, reasoning, revision });
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  applyTuningSnapshot(saved("implementation", "core-1"));
  controller.applyPmTuningStatus({ project_key: "project", available: true, configured_member_id: "m1",
    profile_revision: "pm-1", configured_agent_id: "codex", configured_model: null, configured_reasoning: null });
  editTuning("implementation", "m1", { model: "custom/model", reasoning: "high" });
  assert.deepEqual(sent[0].action, { kind: "set_tuning", member_id: "m1", model: "custom/model",
    reasoning: "high", expected_core_revision: "core-1" });
  assert.equal(sent[0].expected_revision, undefined, "a target core token is the only tuning CAS");
  editTuning("implementation", "m1", { model: "newer/model" });
  editTuning("pm", "m1", { model: "pm/model" });
  assert.equal(sent.length, 2, "different roles have independent serialized writers");
  assert.equal(sent[1].kind, "set_pm_launch_profile");
  assert.equal(sent[1].project_key, "project");
  assert.equal(sent[1].member_id, "m1");
  assert.equal(sent[1].expected_profile_revision, "pm-1");
  applyTuningError({ project_key: "other", role: "pm", member_id: "m1", request_id: sent[1].request_id, message: "foreign" });
  assert.equal(model.read().targets["pm:m1"].status, "saving");
  applyTuningSnapshot(saved("implementation", "core-2", "custom/model", "high"), sent[0].request_id);
  flush();
  assert.equal(sent.length, 3);
  assert.equal(sent[2].action.model, "newer/model");
  assert.equal(sent[2].action.expected_core_revision, "core-2");
  editTuning("implementation", "m1", { model: "ま" }, { composing: true });
  applyTuningSnapshot(saved("implementation", "core-3", "newer/model", "high"), sent[2].request_id);
  flush();
  assert.equal(model.read().targets["implementation:m1"].draft.model, "ま");
  assert.equal(model.read().targets["implementation:m1"].status, "editing");
  applyTuningError({ project_key: "project", role: "pm", member_id: "m1", request_id: "old", message: "stale" });
  assert.equal(model.read().targets["pm:m1"].status, "saving");
  applyTuningError({ project_key: "project", role: "pm", member_id: "m1", request_id: sent[1].request_id,
    message: "Unsupported reasoning", field: "reasoning" });
  applyTuningSnapshot(saved("pm", "pm-2", "pm/model"));
  assert.equal(model.read().targets["pm:m1"].status, "error", "equal readback cannot validate a rejected profile");
  retryTuning("pm", "m1");
  assert.equal(sent[3].expected_profile_revision, "pm-2", "Retry is backend validation even for equal values");
  disconnectTuning(); flush();
  assert.equal(sent.length, 4, "reconnect never blindly replays a CAS write");
  assert.match(model.read().targets["pm:m1"].error, /Connection lost/);
  applyTuningSnapshot(saved("pm", "pm-3", "other/model"), sent[1].request_id);
  assert.equal(model.read().targets["pm:m1"].draft.model, "pm/model");
});

test("implementation tuning changes tool and nullable execution overrides through the same CAS", () => {
  const sent = [], controller = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  const saved = (revision, extra = {}) => ({ project_key: "project", role: "implementation", member_id: "m",
    agent_id: "codex", model: "old-model", reasoning: "high", revision, ...extra });
  const target = () => controller.model.read().targets["implementation:m"];
  controller.applyTuningSnapshot(saved("r1"));
  controller.editTuning("implementation", "m", { agent_id: "claude" });
  assert.deepEqual(sent[0].action, { kind: "set_tuning", member_id: "m", agent_id: "claude",
    model: null, reasoning: null, expected_core_revision: "r1" });
  controller.applyTuningSnapshot(saved("r2", { agent_id: "claude", model: null, reasoning: null }), sent[0].request_id);
  controller.editTuning("implementation", "m", { runtime_target: "Docker" });
  assert.deepEqual(sent[1].action, { kind: "set_tuning", member_id: "m", model: null, reasoning: null,
    runtime_target: "Docker", expected_core_revision: "r2" });
  controller.applyTuningSnapshot(saved("r3", { agent_id: "claude", model: null, reasoning: null }), sent[1].request_id);
  assert.equal(target().status, "error", "an incomplete ACK cannot certify requested overrides");
  controller.retryTuning("implementation", "m");
  controller.applyTuningSnapshot(saved("r4", { agent_id: "claude", model: null, reasoning: null,
    runtime_target: "Docker" }), sent[2].request_id);
  assert.equal(target().status, "saved");
  controller.editTuning("implementation", "m", { runtime_target: null });
  assert.equal(sent[3].action.runtime_target, null);
  controller.applyTuningSnapshot(saved("r5", { agent_id: "claude", model: null, reasoning: null }), sent[3].request_id);
  assert.equal(target().status, "error", "clearing an override also requires an explicit ACK");
  assert.equal(target().canonical.runtime_target, "Docker", "an incomplete ACK cannot erase the last confirmed override");
  controller.retryTuning("implementation", "m");
  assert.equal(sent[4].action.runtime_target, null);
  controller.applyRosterTuningSnapshot({ project_key: "project", members: [{ agent_member_id: "m",
    saved_implementation_core_revision: "r6", saved_implementation_core: { agent_id: "claude", model: null,
      reasoning: null, runtime_target: null } }] }, undefined, { accepted: true });
  assert.equal(target().canonical.runtime_target, null);
  // #4777: a value saved by an earlier version is ignored and never sent.
  controller.applyTuningSnapshot(saved("r7", { agent_id: "claude", model: null, reasoning: null,
    runtime_target: null, skip_permissions: true }));
  const beforePermissions = sent.length;
  controller.editTuning("implementation", "m", { skip_permissions: false });
  assert.equal(sent.length, beforePermissions);
  assert.equal(Object.hasOwn(target().draft, "skip_permissions"), false);
  const beforeComposition = sent.length;
  controller.editTuning("implementation", "m", { model: "未" }, { composing: true });
  controller.editTuning("implementation", "m", { runtime_target: "Host" });
  assert.equal(sent.length, beforeComposition, "changing runtime cannot commit an unfinished model");
  assert.equal(target().composing, true);
});

test("PM tuning normalizes Grok auto and retains newer observed canonical against a late ACK", () => {
  const sent = [], c = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  const saved = (revision, model, reasoning = null) => ({ project_key: "project", role: "pm", member_id: "m", agent_id: "grok", revision, model, reasoning });
  c.applyTuningSnapshot(saved("a", "old")); c.editTuning("pm", "m", { model: "new", reasoning: " AuTo " });
  assert.equal(sent[0].reasoning, null);
  c.applyTuningSnapshot(saved("c", "other"));
  c.applyTuningSnapshot(saved("b", "new"), sent[0].request_id);
  assert.equal(c.model.read().targets["pm:m"].canonical.revision, "c");
  assert.equal(c.model.read().targets["pm:m"].blocked, true);
  c.retryTuning("pm", "m"); const request = sent.at(-1);
  c.setPmMember("replacement");
  c.applyTuningSnapshot(saved("d", "new"), request.request_id);
  assert.equal(c.model.read().targets["pm:m"].canonical.revision, "c");
  assert.equal(c.model.read().targets["pm:m"].pending, null);
  assert.match(c.model.read().targets["pm:m"].error, /Project Manager.*changed/);
});

test("tuning receipts reject foreign, unrelated and old results before canonical hydration", () => {
  const sent = [], c = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  const core = (revision, model) => ({ agent_member_id: "m", saved_implementation_core: { agent_id: "codex", model }, saved_implementation_core_revision: revision });
  c.applyRosterTuningSnapshot({ project_key: "project", members: [core("a", "old")] });
  c.editTuning("implementation", "m", { model: "new" });
  c.applyRosterTuningSnapshot({ project_key: "other", members: [core("foreign", "bad")] }, sent[0].request_id);
  c.applyRosterTuningSnapshot({ project_key: "project", members: [core("old-ack", "bad")] }, "unrelated");
  assert.equal(c.model.read().targets["implementation:m"].canonical.revision, "a");
  c.applyRosterTuningSnapshot({ project_key: "project", members: [core("b", "new")] }, sent[0].request_id);
  assert.equal(c.model.read().targets["implementation:m"].status, "saved");
  c.setPmMember("m"); c.applyTuningSnapshot({ project_key: "project", role: "pm", member_id: "m", revision: "p-a", agent_id: "grok", model: "old" });
  c.editTuning("pm", "m", { model: "new" }); const request = sent.at(-1);
  const result = { project_key: "project", member_id: "m", request_id: request.request_id, success: true, profile_revision: "p-b", profile: { agent_id: "grok", model: "new", reasoning: null } };
  c.applyPmTuningResult({ ...result, request_id: "old", profile_revision: "bad" });
  assert.equal(c.model.read().targets["pm:m"].canonical.revision, "p-a");
  c.applyPmTuningResult(result); assert.equal(c.model.read().targets["pm:m"].status, "saved");
  c.editTuning("pm", "m", { reasoning: "invalid" });
  c.applyPmTuningResult({ ...result, request_id: sent.at(-1).request_id, success: false, message: "Unsupported", field: "reasoning" });
  assert.equal(c.model.read().targets["pm:m"].status, "error");
  assert.equal(c.model.read().targets["pm:m"].draft.reasoning, "invalid");
});

test("accepted roster generations hydrate Read receipts and reject late tuning ACK rollback", () => {
  const sent = [], c = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  const roster = createAgentRosterModel("project");
  const snapshot = (revision, token, model) => ({ project_key: "project", revision, members: [{ agent_member_id: "m", name: "Member", saved_implementation_core_revision: token, saved_implementation_core: { agent_id: "codex", model } }] });
  const receive = (view, requestId) => c.applyRosterTuningSnapshot(view, requestId, { accepted: roster.applyAgentRosterSnapshot(view, requestId) });
  receive(snapshot(10, "a", "old"), "initial-read");
  assert.ok(c.model.read().targets["implementation:m"], "accepted Read hydrates the core");
  assert.equal(c.model.read().targets["implementation:m"].canonical.revision, "a");
  c.editTuning("implementation", "m", { model: "new" }); const request = sent[0];
  receive(snapshot(12, "c", "other-writer"), "eligibility-receipt");
  assert.equal(c.model.read().targets["implementation:m"].canonical.revision, "c");
  assert.equal(c.model.read().targets["implementation:m"].pending.request_id, request.request_id);
  receive(snapshot(11, "b", "new"), request.request_id);
  assert.equal(c.model.read().targets["implementation:m"].canonical.revision, "c");
  assert.equal(c.model.read().targets["implementation:m"].pending, null);
  assert.equal(c.model.read().targets["implementation:m"].blocked, true);
  receive(snapshot(13, "d", "reload"), "explicit-reload");
  receive(snapshot(12, "old", "stale"), "old-read");
  assert.equal(c.model.read().targets["implementation:m"].canonical.revision, "d");
  receive({ ...snapshot(14, "foreign", "bad"), project_key: "foreign" }, "foreign-read");
  assert.equal(c.model.read().targets["implementation:m"].canonical.revision, "d");
});

test("fresh missing implementation core revokes shared mutation authority without losing the draft", () => {
  const sent = [], c = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  const member = { agent_member_id: "m", saved_implementation_core_revision: "known", saved_implementation_core: { agent_id: "codex", model: "saved" } };
  c.applyRosterTuningSnapshot({ project_key: "project", members: [member] });
  c.editTuning("implementation", "m", { model: "draft" });
  c.applyRosterTuningError({ project_key: "project", request_id: sent[0].request_id, message: "Refused" });
  c.applyRosterTuningSnapshot({ project_key: "project", members: [{ agent_member_id: "m" }] });
  assert.equal(c.model.read().targets["implementation:m"].available, false);
  c.editTuning("implementation", "m", { model: "unsafe" }); c.retryTuning("implementation", "m");
  assert.equal(sent.length, 1); assert.equal(c.model.read().targets["implementation:m"].draft.model, "draft");
  c.applyRosterTuningSnapshot({ project_key: "project", members: [{ ...member, saved_implementation_core_revision: "fresh" }] });
  assert.equal(c.model.read().targets["implementation:m"].available, true);
});

test("a correlated roster refusal remains an error even when canonical readback equals the submitted values", () => {
  const sent = [], c = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  const member = (token, model) => ({ agent_member_id: "m", saved_implementation_core_revision: token, saved_implementation_core: { agent_id: "codex", model } });
  c.applyRosterTuningSnapshot({ project_key: "project", members: [member("a", "saved")] });
  c.editTuning("implementation", "m", { model: "intended" });
  c.applyRosterTuningSnapshot({ project_key: "project", members: [member("b", "intended")], error: "Prepared registry: reload before retrying" }, sent[0].request_id, { accepted: true });
  const target = c.model.read().targets["implementation:m"];
  assert.equal(target.canonical.revision, "b"); assert.equal(target.draft.model, "intended");
  assert.equal(target.status, "error"); assert.equal(target.blocked, true); assert.equal(target.pending, null);
  assert.match(target.error, /Prepared registry/);
  c.retryTuning("implementation", "m"); assert.equal(sent.length, 2);
  assert.equal(sent[1].action.expected_core_revision, "b");
});

test("member name autosave serializes latest drafts and accepts only correlated receipts", () => {
  const sent = [], { model, editAgentMemberName, applyAgentRosterSnapshot, applyAgentRosterError, flush } = nameController(sent);
  applyAgentRosterSnapshot(namedRoster(3));
  editAgentMemberName("m1", "  Maple  ");
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0].action, { kind: "rename", member_id: "m1", name: "Maple" });
  assert.equal(sent[0].expected_revision, 3); assert.ok(sent[0].request_id);
  assert.equal(model.read().members[0].name, "Ada", "sending never changes canonical identity");
  editAgentMemberName("m1", "Cedar"); editAgentMemberName("m1", "Birch");
  applyAgentRosterSnapshot(namedRoster(3));
  applyAgentRosterError({ project_key: "project", request_id: "older", message: "Old error" });
  assert.equal(sent.length, 1, "uncorrelated traffic cannot release the serialized writer");
  applyAgentRosterSnapshot(namedRoster(4, "Maple"), sent[0].request_id);
  assert.equal(sent.length, 1, "a receive handler only commits state; queued transport waits for the model effect frame");
  flush();
  assert.equal(sent.length, 2);
  assert.equal(sent[1].action.name, "Birch"); assert.equal(sent[1].expected_revision, 4);
  assert.notEqual(sent[1].request_id, sent[0].request_id);
  applyAgentRosterSnapshot(namedRoster(5, "Birch"), sent[1].request_id);
  assert.equal(model.read().name_edits.m1.status, "saved");
  assert.equal(model.read().name_edits.m1.value, "Birch");
  assert.equal(model.read().members[0].member_id, "m1");
  assert.deepEqual(model.read().members[0].assignment, { session_id: "s1" });
  assert.deepEqual(model.read().members[0].history, [{ name: "Ada" }]);
  applyAgentRosterSnapshot(namedRoster(6, "Current canonical name"));
  assert.equal(model.read().name_edits.m1.value, "Current canonical name", "a completed draft follows a later canonical rename");
});

test("shared tuning preserves a raw word separator through ACK and equal readback", () => {
  const sent = [], c = createMemberTuningModel("project", { onSave: request => sent.push(request) });
  const snapshot = (revision, model) => ({ project_key: "project", role: "implementation", member_id: "m", agent_id: "codex", revision, model });
  c.applyTuningSnapshot(snapshot("a", "saved"));
  c.editTuning("implementation", "m", { model: "private" });
  c.editTuning("implementation", "m", { model: "private " });
  c.applyTuningSnapshot(snapshot("b", "private"), sent[0].request_id);
  assert.equal(c.model.read().targets["implementation:m"].draft.model, "private ", "ACK keeps raw input");
  c.applyTuningSnapshot(snapshot("b", "private"));
  assert.equal(c.model.read().targets["implementation:m"].draft.model, "private ", "equal readback keeps the next word separator");
  c.editTuning("implementation", "m", { model: `${c.model.read().targets["implementation:m"].draft.model}model` });
  assert.equal(sent[1].action.model, "private model");
  c.applyTuningSnapshot(snapshot("c", "private model"), sent[1].request_id);
  c.applyTuningSnapshot(snapshot("d", "changed elsewhere"));
  assert.equal(c.model.read().targets["implementation:m"].draft.model, "changed elsewhere", "changed canonical still updates an untouched saved target");
});

test("member name autosave preserves a word separator through ACK, no-op and readback", () => {
  const sent = [], { model, editAgentMemberName, applyAgentRosterSnapshot, flush } = nameController(sent);
  applyAgentRosterSnapshot(namedRoster(3));
  editAgentMemberName("m1", "Maple ");
  assert.equal(sent[0].action.name, "Maple", "only the saved name is trimmed");
  applyAgentRosterSnapshot(namedRoster(4, "Maple"), sent[0].request_id);
  flush();
  assert.equal(model.read().name_edits.m1.value, "Maple ", "ACK preserves the next word's separator");
  editAgentMemberName("m1", "Maple  ");
  applyAgentRosterSnapshot(namedRoster(4, "Maple"));
  flush();
  assert.equal(sent.length, 1, "whitespace-only edits do not send another write");
  assert.equal(model.read().name_edits.m1.value, "Maple  ", "no-op and readback preserve the raw draft");
  editAgentMemberName("m1", `${model.read().name_edits.m1.value}renamed`);
  assert.equal(sent[1].action.name, "Maple  renamed");
  applyAgentRosterSnapshot(namedRoster(5, "Maple  renamed"), sent[1].request_id);
  applyAgentRosterSnapshot(namedRoster(6, "Changed elsewhere"));
  assert.equal(model.read().name_edits.m1.value, "Changed elsewhere", "a different canonical name still updates the completed draft");
});

test("member names preserve invalid and composing drafts without submitting them", () => {
  const sent = [], { model, editAgentMemberName, applyAgentRosterSnapshot } = nameController(sent);
  applyAgentRosterSnapshot(namedRoster(3));
  editAgentMemberName("m1", "   ");
  assert.equal(model.read().name_edits.m1.value, "   "); assert.match(model.read().name_edits.m1.error, /display name/i);
  editAgentMemberName("m1", "  rEsTiNg  ");
  assert.match(model.read().name_edits.m1.error, /already registered/);
  editAgentMemberName("m1", "ま", { composing: true });
  assert.equal(sent.length, 0);
  editAgentMemberName("m1", "楓");
  assert.equal(sent.length, 1);
  editAgentMemberName("m1", "", { composing: true });
  applyAgentRosterSnapshot(namedRoster(4, "楓"), sent[0].request_id);
  assert.equal(model.read().name_edits.m1.value, "", "an earlier success never erases unfinished IME input");
  editAgentMemberName("m1", "");
  assert.equal(sent.length, 1); assert.match(model.read().name_edits.m1.error, /display name/i);
});

test("stale or failed name receipts retain drafts until explicit retry at the current revision", () => {
  const sent = [], controller = nameController(sent);
  const { model, editAgentMemberName, retryAgentMemberName, applyAgentRosterSnapshot, applyAgentRosterError } = controller;
  applyAgentRosterSnapshot(namedRoster(3)); editAgentMemberName("m1", "Maple");
  applyAgentRosterSnapshot(namedRoster(5, "Another writer"));
  applyAgentRosterSnapshot(namedRoster(4, "Maple"), sent[0].request_id);
  assert.equal(model.read().revision, 5); assert.equal(model.read().members[0].name, "Another writer");
  assert.equal(model.read().name_edits.m1.value, "Maple"); assert.equal(model.read().name_edits.m1.status, "error");
  applyAgentRosterSnapshot(namedRoster(6, "Another writer")); editAgentMemberName("m1", "Cedar");
  assert.equal(sent.length, 1, "conflicts require an explicit retry, even after further editing or refresh");
  retryAgentMemberName("m1"); assert.equal(sent.length, 2); assert.equal(sent[1].expected_revision, 6);
  applyAgentRosterError({ project_key: "other", request_id: sent[1].request_id, message: "Unrelated" });
  assert.equal(model.read().name_edits.m1.status, "saving");
  applyAgentRosterError({ project_key: "project", request_id: sent[1].request_id, message: "Connection lost; retry" });
  assert.equal(model.read().name_edits.m1.status, "error"); assert.equal(model.read().name_edits.m1.value, "Cedar");
  retryAgentMemberName("m1");
  applyAgentRosterSnapshot(namedRoster(7, "Cedar"), sent[2].request_id);
  assert.equal(model.read().name_edits.m1.status, "saved");
});

test("a rejected rename converges when its exact canonical member already has the requested name", () => {
  const sent = [], { model, editAgentMemberName, applyAgentRosterSnapshot, applyAgentRosterError,
    applyAgentRosterUsage, retryAgentMemberName } = nameController(sent);
  applyAgentRosterSnapshot(namedRoster(3)); editAgentMemberName("m1", "Maple");
  const rejected = namedRoster(4, "Maple", { error: "Agent roster changed; reload before retrying" });
  applyAgentRosterSnapshot(rejected, sent[0].request_id);
  assert.equal(model.read().name_edits.m1.status, "saved", "canonical equality confirms the desired result despite the rejected CAS");
  assert.equal(model.read().name_edits.m1.blocked, false);
  assert.equal(model.read().name_edits.m1.error, "");
  assert.equal(model.read().error, null);
  retryAgentMemberName("m1");
  assert.equal(sent.length, 1, "a confirmed name needs no duplicate write");
  applyAgentRosterSnapshot(rejected, sent[0].request_id);
  applyAgentRosterUsage([], "/project");
  assert.equal(model.read().error, null, "late failed receipts and usage updates cannot resurrect the error");
  assert.equal(model.read().name_edits.m1.status, "saved");
  applyAgentRosterError({ project_key: "project", message: "Registration failed" });
  editAgentMemberName("m1", "Maple");
  assert.equal(model.read().error, "Registration failed", "a name no-op must preserve unrelated operation errors");
});

test("fresh canonical readback clears a lost rename's retry while preserving a newer draft and IME", () => {
  const sent = [], { model, editAgentMemberName, applyAgentRosterSnapshot, applyAgentRosterError } = nameController(sent);
  applyAgentRosterSnapshot(namedRoster(3)); editAgentMemberName("m1", "Maple");
  applyAgentRosterError({ project_key: "project", request_id: sent[0].request_id, message: "Connection lost" });
  applyAgentRosterSnapshot(namedRoster(4, "Another writer"));
  assert.equal(model.read().name_edits.m1.status, "error");
  applyAgentRosterSnapshot(namedRoster(5, "Maple"));
  assert.equal(model.read().name_edits.m1.status, "saved");
  assert.equal(model.read().name_edits.m1.blocked, false);
  editAgentMemberName("m1", "Cedar");
  editAgentMemberName("m1", "ま", { composing: true });
  applyAgentRosterSnapshot(namedRoster(6, "Cedar", { error: "Agent roster changed; reload before retrying" }), sent[1].request_id);
  assert.equal(model.read().name_edits.m1.value, "ま");
  assert.equal(model.read().name_edits.m1.status, "editing", "the old request cannot mark unfinished IME as saved");
  assert.equal(model.read().name_edits.m1.error, "");
  assert.equal(model.read().error, null);
  editAgentMemberName("m1", "Pine");
  applyAgentRosterError({ project_key: "project", request_id: sent[2].request_id, message: "Connection lost" });
  editAgentMemberName("m1", "ま", { composing: true });
  applyAgentRosterSnapshot(namedRoster(7, "Pine"));
  assert.equal(model.read().name_edits.m1.status, "editing");
  editAgentMemberName("m1", "Pine ");
  assert.equal(model.read().name_edits.m1.value, "Pine ");
  assert.equal(model.read().name_edits.m1.status, "saved", "finishing IME at the confirmed name clears the retry");
  assert.equal(model.read().name_edits.m1.blocked, false);
  assert.equal(sent.length, 3);
});

test("the name writer preserves other member drafts and revalidates coalesced edits after readback", () => {
  const sent = [], { model, editAgentMemberName, applyAgentRosterSnapshot, clearAgentRosterRename, flush } = nameController(sent);
  applyAgentRosterSnapshot(namedRoster(3));
  editAgentMemberName("m1", "Maple"); editAgentMemberName("m1", "Cedar"); editAgentMemberName("m2", "Birch");
  assert.equal(sent.length, 1);
  applyAgentRosterSnapshot(namedRoster(4, "Maple", { members: [
    { agent_member_id: "m1", name: "Maple", enabled: true }, { agent_member_id: "m2", name: "Cedar", enabled: false },
  ] }), sent[0].request_id);
  assert.equal(model.read().name_edits.m1.status, "invalid");
  assert.match(model.read().name_edits.m1.error, /already registered/);
  flush();
  assert.equal(sent.length, 2); assert.equal(sent[1].action.member_id, "m2");
  assert.equal(sent[1].action.name, "Birch"); assert.equal(sent[1].expected_revision, 4);
  clearAgentRosterRename();
  assert.equal(model.read().pending_name, null); assert.equal(model.read().name_edits.m2.status, "error");
  assert.match(model.read().name_edits.m2.error, /Connection lost/);
});

const usageMinute = (offset, tokens) => ({
  started_at: new Date(Date.UTC(2026, 10, 17, 12, offset)).toISOString(), tokens,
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
