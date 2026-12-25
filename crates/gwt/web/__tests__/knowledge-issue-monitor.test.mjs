// SPEC #5016 — Issues rows combine cached KnowledgeListItem content
// with live inbox lifecycle state in the shared presentation model.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseHTML } from "linkedom";
import { monitorDiagnostic } from "../agent-completion-notifications.js";
import { createAgentActivityModel } from "../agent-activity-model.js";

const here = dirname(fileURLToPath(import.meta.url));

async function importSurfaceModule() {
  const source = readFileSync(
    resolve(here, "../knowledge-kanban-surface.js"),
    "utf8",
  ).replace(
    'from "/focus-trap.js"',
    'from "data:text/javascript,export function createFocusTrap(){return()=>{}}"',
  ).replace(
    'from "./launch-pending-controller.js"',
    'from "data:text/javascript,export function createLaunchOperationId(){return%20%22resume-test%22}"',
  );
  return import(
    `data:text/javascript;base64,${Buffer.from(source.replace('from "./agent-completion-notifications.js"', `from "${new URL("../agent-completion-notifications.js", import.meta.url).href}"`).replace('from "./agent-kanban-surface.js"', `from "${new URL("../agent-kanban-surface.js", import.meta.url).href}"`).replace('from "./control-explanations.js"', `from "${new URL("../control-explanations.js", import.meta.url).href}"`).replace('from "./ui-state-store.js"', `from "${new URL("../ui-state-store.js", import.meta.url).href}"`).replace('from "./ui-content.js"', `from "${new URL("../ui-content.js", import.meta.url).href}"`)).toString("base64")}`
  );
}

function knowledgeEntry(number, monitorState, queuePosition = null, options = {}) {
  return {
    number,
    title: `Issue ${number}`,
    state: options.state || "open",
    meta: "",
    labels: options.isSpec ? ["design"] : ["bug"],
    linked_branch_count: 0,
    related_work_count: 0,
    related_session_count: 0,
    match_score: null,
    phase: null,
    has_unknown_phase: false,
    is_spec: Boolean(options.isSpec),
    monitor_state: monitorState,
    queue_position: queuePosition,
    exclusion_reason: options.exclusionReason || null,
  };
}

function createNode(document, tagName, className, text) {
  const node = document.createElement(tagName);
  if (className) node.className = className;
  if (text !== undefined && text !== null) node.textContent = String(text);
  return node;
}

async function makeFixture(options = {}) {
  const mod = await importSurfaceModule();
  const activity = createAgentActivityModel("test-project");
  let observation = 0;
  const setLiveAgents = (agents) => activity.applyAgentActivitySnapshot({
    project_key: "test-project", host_id: "test-host",
    observed_at: new Date(1792840000000 + observation++).toISOString(),
    agents: agents.map((agent, index) => ({ window_id: `live-${index}`, session_id: `session-${index}`,
      runtime_incarnation: 1, is_pm: false, ...agent })),
  });
  setLiveAgents([]);
  const { document, window } = parseHTML(
    "<!doctype html><html><head></head><body></body></html>",
  );
  globalThis.document = document;
  globalThis.window = window;
  const body = document.createElement("div");
  document.body.appendChild(body);
  const windowData = { id: "win-1", preset: "issue" };
  const windowMap = new Map([[windowData.id, body]]);
  const sent = [];
  const notices = [];
  const opened = [];
  const reports = [];
  const surface = mod.createKnowledgeKanbanSurface({
    scheduleFrame: run => { run(); return () => {}; },
    agentActivityModel: activity.model,
    send: (message) => sent.push(message),
    sendKnowledgeSemanticSearchNow: (message) => {
      sent.push(message);
      return true;
    },
    createNode: (...args) => createNode(document, ...args),
    createKnowledgeMarkdownBody: () => document.createElement("div"),
    windowMap,
    workspaceWindowById: (id) => (id === windowData.id ? windowData : null),
    getWorkspaceWindows: () => [windowData],
    pendingIndexOpenTargetsByPreset: new Map(),
    knowledgeKindForPreset: () => "issue",
    focusWindowLocally() {},
    sendWindowFocus() {},
    focusOrSpawnPreset() {},
    openIssueLaunchWizard() {},
    launchPending: {},
    reportSurfaceNotice: notice => notices.push(notice),
    reportSurfaceError: error => reports.push(error),
    openSurfaceNotice: key => { opened.push(key); return true; },
    ...options,
  });
  surface.mountKnowledgeWindow(windowData, body);
  const load = sent.find((message) => message.kind === "load_knowledge_bridge");
  assert.ok(load, "Issue surface requests its cache-backed rows");
  return { body, document, mod, sent, surface, load, windowMap, notices, opened, reports, setLiveAgents, activity };
}

// SPEC #5016 AC-HS1: the strip reads only the derived operator summary, which the
// app feeds from the Issues model. Return one cleanup for both.
async function stripFromDerivedSummary(subscribeIssueMonitorStatus, document, monitorModel) {
  const { createProjectPageMetadata } = await import("../project-page-metadata.js");
  const operator = createProjectPageMetadata({ project: false, send() {},
    scheduleFrame: run => { run(); return () => {}; },
    document: { title: "", addEventListener() {}, querySelector: () => null },
    window: { addEventListener() {}, navigator: {} } });
  const bridge = monitorModel.subscribe(state => state, state => operator.applyMonitor(state));
  const strip = subscribeIssueMonitorStatus(document, operator.summary);
  return () => { strip(); bridge(); };
}

test("Issue #3165: missing saved settings explain why Start has not launched an agent", async (t) => {
  const { body, surface, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const guidance = body.querySelector('[data-role="monitor-setup-guidance"]');
  assert.ok(guidance, "Issues has contextual setup guidance");
  assert.equal(guidance.hidden, true, "unknown profile status makes no launch claim");
  assert.equal(guidance.getAttribute("role"), "status");
  const status = { enabled: false, state: "disabled", active_count: 0, queue_len: 3 };
  for (const source of ["default", "last_settings"]) {
    surface.applyIssueMonitorStatus({ ...status, launch_profile_source: source });
    assert.equal(guidance.hidden, false, "last settings are prefill, not a saved profile");
    assert.equal(guidance.textContent,
      "Agent not started: no saved Agent settings. Save Agent settings, then select Start.");
  }
  // Issue #7728 AC-2: Start lives in the one project stop/start, not here.
  assert.equal(body.querySelector('[data-action="monitor-toggle"]'), null);
  assert.equal(body.querySelector('[data-role="monitor-state"]').textContent, "Not assigning");
  surface.applyIssueMonitorStatus({ ...status, launch_profile_source: "saved" });
  assert.equal(guidance.hidden, true, "saving settings clears the recovery text");
  surface.applyIssueMonitorStatus({ ...status, launch_profile_source: "default", active_count: 1 });
  assert.equal(guidance.hidden, true, "do not claim no launch while an agent is active");
  surface.applyIssueMonitorStatus({ ...status, launch_profile_source: "default", enabled: true });
  assert.equal(guidance.hidden, true, "do not claim stopped while monitoring is enabled");
});

test("#8521: the shared Monitor snapshot releases an omitted drain even with active agents", async t => {
  const { surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const status = { enabled: false, active_count: 1 };
  surface.applyIssueMonitorStatus({ ...status, drain: { deadline_ms: 100 } });
  assert.equal(surface.issueMonitorModel.read().status.drain.deadline_ms, 100);
  surface.applyIssueMonitorStatus(status);
  assert.equal(surface.issueMonitorModel.read().status.drain, null);
});

test("Issue #5287: inbox-first startup renders every column despite GUI error and enriches late cache rows", async (t) => {
  const { body, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyIssueMonitorStatus({ enabled: true, state: "error", terminal_queue: [{ number: 2 }] });
  surface.applyIssueMonitorInbox([1, 2, 3].map(number => ({
    issue: { number, title: `Inbox issue ${number}`, state: "open", labels: ["bug"] },
    state: number === 3 ? "launched" : "queued",
    exclusion_reason: number === 1 ? "Held for acceptance review" : null,
  })));
  for (const [number, phase] of [[1, "backlog"], [2, "queued"], [3, "backlog"]]) {
    assert.equal(body.querySelectorAll(`[data-queue-column="${phase}"] [data-issue-number="${number}"]`).length, 1);
  }
  assert.match(body.querySelector('[data-issue-number="1"]').textContent, /Held for acceptance review/);
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
    request_id: load.request_id, entries: [{ ...knowledgeEntry(2, "queued", 1), state: "closed", title: "Enriched cache issue" }],
    refresh_enabled: true });
  assert.equal(body.querySelectorAll(".knowledge-row").length, 3, "late cache must not remove inbox-only rows or duplicate identities");
  assert.match(body.querySelector('[data-issue-number="2"]').textContent, /Enriched cache issue/);
  assert.equal(body.querySelectorAll('[data-queue-column="queued"] [data-issue-number="2"]').length, 1,
    "the current open inbox wins over stale cached closure");
  surface.applyIssueMonitorInbox([]);
  body.querySelector('[data-issue-list-filter="done"]').click();
  assert.equal(body.querySelectorAll(".knowledge-row").length, 1, "removed inbox-only rows must not become sticky cache entries");
});

test("Issue #5287: an initial load failure shows its cause instead of empty columns and reports a ledger diagnostic", async (t) => {
  let missing = false;
  const opened = [];
  const { body, surface, load, sent, reports } = await makeFixture({ openSurfaceNotice(key) {
    opened.push(key);
    const found = !missing;
    missing = false;
    return found;
  } });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_error", id: "win-1", knowledge_kind: "issue",
    request_id: load.request_id, message: "Issue cache could not be read" });
  const badge = body.querySelector('.knowledge-list .knowledge-notification-badge');
  assert.match(badge?.textContent || "", /Issue load failed.*Details/);
  assert.doesNotMatch(body.textContent, /Issue cache could not be read/);
  assert.equal(reports.at(-1).message, "Issue cache could not be read");
  badge.click();
  assert.equal(opened.at(-1), "issue-window:win-1:load");
  const reportCount = reports.length;
  missing = true; // The operator cleared or dismissed the existing row.
  badge.click();
  assert.equal(reports.length, reportCount + 1);
  assert.equal(reports.at(-1).message, "Issue cache could not be read");
  assert.deepEqual(opened, Array(3).fill("issue-window:win-1:load"));
  assert.ok(sent.some(event => event.kind === "report_knowledge_error" && event.id === "win-1" &&
    event.stage === "load" && event.message === "Issue cache could not be read"));
});

test("Issue #5287: a failed Issue renderer displays and reports the cause, then recovers", async (t) => {
  let failRow = false;
  const { body, surface, load, sent } = await makeFixture({ createNode(...args) {
    if (failRow && String(args[1]).split(" ").includes("knowledge-row")) {
      failRow = false;
      throw new Error("Issue card renderer failed");
    }
    return createNode(globalThis.document, ...args);
  } });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  failRow = true;
  assert.throws(() => surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
    request_id: load.request_id, entries: [knowledgeEntry(1, "queued")], refresh_enabled: true }), /Issue card renderer failed/);
  assert.match(body.querySelector('.knowledge-list .knowledge-notification-badge')?.textContent || "", /Issue rendering failed.*Details/);
  assert.doesNotMatch(body.textContent, /Issue card renderer failed/);
  assert.ok(sent.some(event => event.kind === "report_knowledge_error" && event.stage === "render" &&
    event.message === "Issue card renderer failed"));
  surface.applyIssueMonitorStatus({ enabled: true, state: "idle" });
  assert.equal(body.querySelectorAll('.knowledge-list [role="alert"]').length, 0);
  assert.equal(body.querySelectorAll(".knowledge-row").length, 1);
});

for (const stage of ["load", "render"]) {
  test(`Issue #5287: detail-only ${stage} failure stays visible and reaches diagnostics`, async (t) => {
    const { body, surface, load, sent, reports, opened } = await makeFixture({
      createNode(...args) {
        if (args[1] === "knowledge-section") throw new Error("detail Markdown failed");
        return createNode(globalThis.document, ...args);
      },
    });
    t.after(() => surface.clearKnowledgeBridgeState("win-1"));
    surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
      request_id: load.request_id, entries: [knowledgeEntry(5287, "queued", 1)], refresh_enabled: true });
    body.querySelector('[data-issue-number="5287"] .knowledge-row-select').click();
    const request = sent.findLast(message => message.kind === "select_knowledge_bridge_entry");
    const event = { id: "win-1", knowledge_kind: "issue", request_id: request.request_id };
    if (stage === "load") {
      surface.applyKnowledgeReceiveEvent({ ...event, kind: "knowledge_error", message: "detail load failed" });
    } else {
      assert.throws(() => surface.applyKnowledgeReceiveEvent({ ...event, kind: "knowledge_detail",
        detail: { number: 5287, title: "Detail", state: "open", labels: [],
          sections: [{ title: "Description", body: "Markdown" }], related_works: [] } }), /detail Markdown failed/);
    }
    assert.match(body.querySelector('.knowledge-detail-pane .knowledge-notification-badge')?.textContent || "", /Issue .* failed.*Details/);
    assert.doesNotMatch(body.querySelector(".knowledge-detail-pane").textContent, /detail .* failed/);
    assert.ok(reports.some(report => report.key === `issue-window:win-1:${stage}` && report.message.includes("detail")));
    body.querySelector('.knowledge-detail-pane .knowledge-notification-badge').click();
    assert.equal(opened.at(-1), `issue-window:win-1:${stage}`);
    assert.ok(sent.some(message => message.kind === "report_knowledge_error" && message.stage === stage
      && message.message.includes("detail")));
  });
}

test("a failed Issue window renderer does not leave another window on the previous inbox", async (t) => {
  let failRow = false;
  const fixture = await makeFixture({ createNode(...args) {
    if (failRow && String(args[1]).split(" ").includes("knowledge-row")) {
      failRow = false;
      throw new Error("first Issue view failed");
    }
    return createNode(globalThis.document, ...args);
  } });
  const { surface, document, windowMap, sent, load } = fixture;
  const second = document.createElement("div");
  document.body.appendChild(second);
  windowMap.set("win-2", second);
  surface.mountKnowledgeWindow({ id: "win-2", preset: "issue" }, second);
  t.after(() => ["win-1", "win-2"].forEach(id => surface.clearKnowledgeBridgeState(id)));
  for (const request of [load, sent.findLast(message => message.kind === "load_knowledge_bridge")]) {
    surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: request.id, knowledge_kind: "issue",
      request_id: request.request_id, entries: [knowledgeEntry(5016, "queued", 1)], refresh_enabled: true });
  }
  surface.applyIssueMonitorStatus({ terminal_queue: [{ number: 5016 }] });
  failRow = true;
  assert.throws(() => surface.applyIssueMonitorInbox([{ issue: { number: 5016 }, state: "launched" }]), /first Issue view failed/);
  assert.equal(second.querySelectorAll('[data-queue-column="active"] .knowledge-row').length, 0);
  assert.equal(second.querySelectorAll('[data-queue-column="queued"] .knowledge-row').length, 1);
  assert.match(second.querySelector('.knowledge-row').textContent, /Recorded work/);
});

test("a failed Issues notification cannot prevent the controls from reading committed status", async (t) => {
  const { body, surface } = await makeFixture({ reportSurfaceError() { throw new Error("notification failed"); } });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  assert.throws(() => surface.applyIssueMonitorStatus({ enabled: true, state: "active", queue_len: 1, active_count: 1, max_active_agents: 2, last_error: "scan failed" }), /notification failed/);
  assert.equal(monitorBand(body).pill.textContent, "Running");
});

test("a failed initial window subscription can be mounted again without leaving a partial registration", async (t) => {
  let failInitial = false;
  const { surface, document, windowMap, sent } = await makeFixture({ renderOtherWork() {
    if (failInitial) { failInitial = false; throw new Error("initial view failed"); }
  } });
  t.after(() => ["win-1", "win-2"].forEach(id => surface.clearKnowledgeBridgeState(id)));
  const second = document.createElement("div");
  document.body.appendChild(second);
  windowMap.set("win-2", second);
  failInitial = true;
  assert.throws(() => surface.mountKnowledgeWindow({ id: "win-2", preset: "issue" }, second), /initial view failed/);
  surface.mountKnowledgeWindow({ id: "win-2", preset: "issue" }, second);
  const load = sent.findLast(message => message.kind === "load_knowledge_bridge");
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-2", knowledge_kind: "issue",
    request_id: load.request_id, entries: [knowledgeEntry(5016, "queued", 1)], refresh_enabled: true });
  surface.applyIssueMonitorInbox([{ issue: { number: 5016 }, state: "launched" }]);
  assert.equal(second.querySelectorAll('[data-queue-column="queued"] .knowledge-row').length, 1);
});

// SPEC #3206 FR-017 — surface errors are reported to the notification center
// and the surface shows one compact indicator line instead of a red band.
function errorSpies() {
  const reported = [];
  const resolved = [];
  return {
    reported,
    resolved,
    options: {
      reportSurfaceError: (error) => reported.push(error),
      resolveSurfaceError: (key) => resolved.push(key),
    },
  };
}

test("monitor state renderer is exhaustive and never aliases an unknown state to Queued", async () => {
  const { monitorStateView } = await importSurfaceModule();
  const expected = new Map([
    ["queued", ["Queued", "idle"]],
    ["not_ready", ["Not ready", "needs-input"]],
    ["source_excluded", ["Needs triage", "needs-input"]],
    ["launching", ["Launching", "active"]],
    ["launched", ["Launched", "active"]],
    ["merged", ["Merged", "done"]],
    ["released", ["Released", "done"]],
    ["launch_failed", ["Launch failed", "blocked"]],
    ["agent_failed", ["Agent failed", "blocked"]],
    ["blocked_by_claim", ["Blocked by claim", "needs-input"]],
    ["blocked_by_dependency", ["Blocked by dependency", "needs-input"]],
    ["bundled_with", ["Bundled", "idle"]],
    ["skipped", ["Skipped", "idle"]],
    ["needs_human", ["Needs your attention", "needs-input"]],
  ]);

  for (const [state, [label, tone]] of expected) {
    assert.deepEqual(monitorStateView(state), { state, label, tone });
  }
  assert.deepEqual(monitorStateView("hold_excluded"), {
    state: "source_excluded", label: "Needs triage", tone: "needs-input",
  });
  assert.deepEqual(monitorStateView("awaiting_review"), {
    state: "awaiting_review",
    label: "Unknown (awaiting_review)",
    tone: "needs-input",
  });
  assert.equal(monitorStateView(null), null);
  assert.equal(monitorStateView(""), null);
});

// SPEC #3885 Phase 5 (T-032): the monitor summary line became the Issues
// band — one state pill plus Active / Queue metrics; quota-hold detail lives in
// the pill tooltip.
function monitorBand(body) {
  const bar = body.querySelector(".knowledge-monitor-bar");
  const pill = bar.querySelector(".knowledge-monitor-pill");
  return {
    pill,
    text: () =>
      [
        pill.textContent,
        bar.querySelector('[data-metric="queue"]').textContent,
        bar.querySelector('[data-metric="active"]').textContent,
      ].join(" | "),
  };
}

test("Monitor Queue and slots read one immutable model projection in both views", async (t) => {
  const { body, surface, document } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const source = readFileSync(resolve(here, "../operator-shell.js"), "utf8")
    .replace('from "/theme-manager.js"', `from "${new URL("../theme-manager.js", import.meta.url).href}"`)
    .replace('from "/hotkey.js"', `from "${new URL("../hotkey.js", import.meta.url).href}"`)
    .replace('from "/project-page-metadata.js"', `from "${new URL("../project-page-metadata.js", import.meta.url).href}"`)
    .replace('from "/theme-toggle.js"', `from "${new URL("../theme-toggle.js", import.meta.url).href}"`);
  const { subscribeIssueMonitorStatus } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
  const strip = document.createElement("div");
  strip.id = "op-strip-issue-monitor";
  strip.innerHTML = '<span id="op-strip-issue-monitor-value"></span>';
  document.body.appendChild(strip);
  t.after(await stripFromDerivedSummary(subscribeIssueMonitorStatus, document, surface.issueMonitorModel));
  const assertCounts = (queue, active, maxActive) => {
    assert.equal(body.querySelector('[data-metric="queue"]').textContent, `Queue ${queue}`);
    assert.equal(body.querySelector('[data-metric="capacity"]').textContent, `${active} of ${maxActive}`);
    assert.match(body.querySelector('[data-metric="active"]').getAttribute("aria-description"),
      new RegExp(`Issues agent capacity: ${active}/${maxActive}`));
    assert.equal(strip.textContent, `Running · ${queue} queued · ${active} of ${maxActive} active`);
  };
  surface.applyIssueMonitorStatus({ enabled: true, state: "active", queue_len: 3, active_count: 1, max_active_agents: 2,
    counts: { queue: 99, active: 99, maxActive: 99 } });
  const first = surface.issueMonitorModel.read().counts;
  assert.deepEqual(first, { queue: 3, active: 1, maxActive: 2 });
  assert.ok(Object.isFrozen(first));
  assertCounts(3, 1, 2);
  // A view that recounts the raw status must fail this structural regression.
  surface.issueMonitorModel.update(model => ({ ...model, status: { ...model.status,
    queue_len: 77, active_count: 77, max_active_agents: 77 } }));
  assertCounts(3, 1, 2);
  assert.equal(body.querySelector(".knowledge-monitor-pill").textContent, "Running");
  surface.applyIssueMonitorStatus({ queue_len: 0, active_count: 0, max_active_agents: 0 });
  assertCounts(0, 0, 0);
  assert.equal(body.querySelector(".knowledge-monitor-pill").textContent, "Waiting · Empty");
  surface.applyIssueMonitorStatus({ queue_len: 4 });
  assertCounts(4, 0, 0);
  assert.equal(body.querySelector(".knowledge-monitor-pill").textContent, "Waiting · Full");
  assert.deepEqual(first, { queue: 3, active: 1, maxActive: 2 }, "older snapshots stay unchanged");
  assert.match(body.querySelector('[data-metric="active"]').textContent, /^Active 0 · 0 issues · PM 0$/,
    "the live-agent census keeps its separate meaning");
});

test("awaiting attention derives one union count that the strip and Issues pill both read", async (t) => {
  const { body, surface, document } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const source = readFileSync(resolve(here, "../operator-shell.js"), "utf8")
    .replace('from "/theme-manager.js"', `from "${new URL("../theme-manager.js", import.meta.url).href}"`)
    .replace('from "/hotkey.js"', `from "${new URL("../hotkey.js", import.meta.url).href}"`)
    .replace('from "/project-page-metadata.js"', `from "${new URL("../project-page-metadata.js", import.meta.url).href}"`)
    .replace('from "/theme-toggle.js"', `from "${new URL("../theme-toggle.js", import.meta.url).href}"`);
  const { subscribeIssueMonitorStatus } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
  const strip = document.createElement("div");
  strip.id = "op-strip-issue-monitor";
  strip.innerHTML = '<span id="op-strip-issue-monitor-value"></span>';
  document.body.appendChild(strip);
  t.after(await stripFromDerivedSummary(subscribeIssueMonitorStatus, document, surface.issueMonitorModel));
  assert.equal(surface.issueMonitorModel.read().decisionAttention?.count, null,
    "no inbox snapshot is unknown, not zero");
  const steering = { reason: "Retry budget needs PM steering", requested_at: "2026-11-13T00:00:00Z", count: 2 };
  surface.applyIssueMonitorStatus({ enabled: true, state: "active", autonomous_issues: [
    { issue_number: 62, phase: "reviewing", steering,
      review_dispatch_hold: { reason: "Review capacity", since: "2026-11-13T00:00:00Z" } },
    { issue_number: 63, phase: "idle", steering },
  ] });
  surface.applyIssueMonitorInbox([61, 62, 63].map(number => ({
    issue: { number, title: `Issue ${number}`, state: "open" },
    state: number === 61 ? "needs_human" : "queued",
    error_message: number === 61 ? "Choose credentials" : undefined,
  })));
  const snapshot = surface.issueMonitorModel.read().decisionAttention;
  // Issue 62 is both a review hold and a PM steering request: one Issue, counted once.
  assert.equal(snapshot.count, 3);
  assert.equal(snapshot.summary, "Awaiting attention 3 | Needs human 1 | Review holds 1 | PM steering 2");
  assert.ok(Object.isFrozen(snapshot));
  assert.ok(strip.title.includes(snapshot.summary));
  assert.ok(monitorBand(body).pill.title.includes(snapshot.summary));
  // A view that recombines the component summaries itself must fail this regression.
  surface.issueMonitorModel.update(model => ({ ...model,
    humanAttention: { count: 9, summary: "Needs human 9", byIssue: {} } }));
  assert.equal(strip.title.includes("Needs human 9"), false);
  surface.applyIssueMonitorInbox([61, 62, 63].map(number => ({
    issue: { number, title: `Issue ${number}`, state: "open" }, state: "queued",
  })));
  assert.equal(surface.issueMonitorModel.read().decisionAttention.summary,
    "Awaiting attention 2 | Needs human 0 | Review holds 1 | PM steering 2");
  assert.ok(strip.title.includes("Awaiting attention 2"));
  assert.ok(monitorBand(body).pill.title.includes("Awaiting attention 2"));
  assert.equal(snapshot.count, 3, "older snapshots stay unchanged");
});

// SPEC #5016 HSK: unanswered PM decisions join the same combined value.
test("awaiting attention adds each PM window's unanswered decisions once", async (t) => {
  const { body, surface, document } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const source = readFileSync(resolve(here, "../operator-shell.js"), "utf8")
    .replace('from "/theme-manager.js"', `from "${new URL("../theme-manager.js", import.meta.url).href}"`)
    .replace('from "/hotkey.js"', `from "${new URL("../hotkey.js", import.meta.url).href}"`)
    .replace('from "/project-page-metadata.js"', `from "${new URL("../project-page-metadata.js", import.meta.url).href}"`)
    .replace('from "/theme-toggle.js"', `from "${new URL("../theme-toggle.js", import.meta.url).href}"`);
  const { subscribeIssueMonitorStatus } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
  const strip = document.createElement("div");
  strip.id = "op-strip-issue-monitor";
  strip.innerHTML = '<span id="op-strip-issue-monitor-value"></span>';
  document.body.appendChild(strip);
  t.after(await stripFromDerivedSummary(subscribeIssueMonitorStatus, document, surface.issueMonitorModel));
  surface.applyPmDecisions("pm-1", { waiting: 2, ids: ["d-1", "d-2"] });
  assert.equal(surface.issueMonitorModel.read().decisionAttention.summary,
    "Awaiting attention 2 | PM decisions 2", "decisions count before any inbox snapshot");
  surface.applyIssueMonitorInbox([61, 62].map(number => ({
    issue: { number, title: `Issue ${number}`, state: "open" },
    state: number === 61 ? "needs_human" : "queued",
    error_message: number === 61 ? "Choose credentials" : undefined,
  })));
  surface.applyPmDecisions("pm-2", { waiting: 1, ids: ["d-1"] });
  surface.applyPmDecisions("pm-loading", null);
  const snapshot = surface.issueMonitorModel.read().decisionAttention;
  // Decision ids are per PM window: the same id in two windows is two decisions.
  assert.equal(snapshot.count, 4);
  assert.equal(snapshot.summary, "Awaiting attention 4 | Needs human 1 | PM decisions 3");
  assert.ok(Object.isFrozen(snapshot));
  assert.ok(strip.title.includes(snapshot.summary));
  assert.ok(monitorBand(body).pill.title.includes(snapshot.summary));
  surface.applyPmDecisions("pm-1", null);
  assert.equal(surface.issueMonitorModel.read().decisionAttention.summary,
    "Awaiting attention 2 | Needs human 1 | PM decisions 1", "a closed PM window stops counting");
  assert.ok(strip.title.includes("Awaiting attention 2"));
  assert.ok(monitorBand(body).pill.title.includes("Awaiting attention 2"));
  assert.equal(snapshot.count, 4, "older snapshots stay unchanged");
});

// SPEC #5016 HSV: unresolved reviews join the same Issue union.
test("awaiting attention counts an Issue with an unresolved review once", async (t) => {
  const { body, surface, document } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const source = readFileSync(resolve(here, "../operator-shell.js"), "utf8")
    .replace('from "/theme-manager.js"', `from "${new URL("../theme-manager.js", import.meta.url).href}"`)
    .replace('from "/hotkey.js"', `from "${new URL("../hotkey.js", import.meta.url).href}"`)
    .replace('from "/project-page-metadata.js"', `from "${new URL("../project-page-metadata.js", import.meta.url).href}"`)
    .replace('from "/theme-toggle.js"', `from "${new URL("../theme-toggle.js", import.meta.url).href}"`);
  const { subscribeIssueMonitorStatus } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
  const strip = document.createElement("div");
  strip.id = "op-strip-issue-monitor";
  strip.innerHTML = '<span id="op-strip-issue-monitor-value"></span>';
  document.body.appendChild(strip);
  t.after(await stripFromDerivedSummary(subscribeIssueMonitorStatus, document, surface.issueMonitorModel));
  surface.applyIssueMonitorInbox([71, 72].map(number => ({
    issue: { number, title: `Issue ${number}`, state: "open" },
    state: number === 71 ? "needs_human" : "queued",
    error_message: number === 71 ? "Choose credentials" : undefined,
  })));
  surface.applyPmReviewAttention("pm-1", [
    { pr_number: 801, issue_numbers: [71], reason: "Changes requested" },
    { pr_number: 802, issue_numbers: [72], reason: "2 unresolved review threads" },
    { pr_number: 803, issue_numbers: [], reason: "Changes requested" },
  ]);
  // The same PR observed by a second PM window is still one review.
  surface.applyPmReviewAttention("pm-2", [{ pr_number: 802, issue_numbers: [72], reason: "Changes requested" }]);
  surface.applyPmReviewAttention("pm-loading", null);
  const snapshot = surface.issueMonitorModel.read().decisionAttention;
  // #71 needs a human and has a review: one Issue. #803 has no Issue: its own entry.
  assert.equal(snapshot.count, 3);
  assert.equal(snapshot.summary, "Awaiting attention 3 | Needs human 1 | Unresolved reviews 3");
  assert.ok(Object.isFrozen(snapshot));
  assert.ok(strip.title.includes(snapshot.summary));
  assert.ok(monitorBand(body).pill.title.includes(snapshot.summary));
  surface.applyPmReviewAttention("pm-1", null);
  assert.equal(surface.issueMonitorModel.read().decisionAttention.summary,
    "Awaiting attention 2 | Needs human 1 | Unresolved reviews 1", "a closed PM window stops counting");
  assert.ok(strip.title.includes("Awaiting attention 2"));
  assert.ok(monitorBand(body).pill.title.includes("Awaiting attention 2"));
  assert.equal(snapshot.count, 3, "older snapshots stay unchanged");
});

test("needs_human derives one immutable count and reason for shared Issue views", async (t) => {
  const { body, surface, sent, mod } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  assert.equal(surface.issueMonitorModel.read().humanAttention?.count, null,
    "no inbox snapshot is unknown, not zero");
  const item = (number, state, error_message, issueState = "open") => ({
    issue: { number, title: `Issue ${number}`, state: issueState }, state, error_message,
  });
  surface.applyIssueMonitorInbox([
    item(41, "needs_human", "Old reason"), item(41, "needs_human", "Choose credentials"),
    item(42, "needs_human", "stopped: PM paused"),
    item(43, "needs_human", "SessionStart readiness pending: stale", "closed"),
    item(44, "launched", "Running"),
  ]);
  const snapshot = surface.issueMonitorModel.read().humanAttention;
  assert.deepEqual(snapshot, { count: 1, summary: "Needs human 1",
    byIssue: { 41: { reason: "Choose credentials" } } });
  assert.ok(Object.isFrozen(snapshot.byIssue[41]));
  assert.equal(Boolean(body.querySelector('[data-issue-number="43"] [data-key="reason"]')), false,
    "a closed issue must not bypass the shared attention snapshot with a raw reason");
  assert.equal(mod.issueRowStateModel({ entry: {
    ...knowledgeEntry(41, "needs_human"), human_attention: snapshot.byIssue[41],
    error_message: "Stale view-local reason",
  } }).secondary[0].label, snapshot.byIssue[41].reason);
  assert.match(monitorBand(body).pill.title, /Needs human 1/);
  body.querySelector('[data-issue-number="41"] .knowledge-row-select').click();
  const request = sent.findLast(message => message.kind === "select_knowledge_bridge_entry");
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue",
    request_id: request.request_id, detail: { number: 41, title: "Issue 41", state: "open",
      labels: [], sections: [], related_works: [] } });
  const reason = () => body.querySelector('[data-issue-number="41"] [data-key="reason"]')?.textContent;
  const detailReason = () => body.querySelector('.issue-detail-status [data-key="reason"]')?.textContent;
  assert.equal(reason(), snapshot.byIssue[41].reason);
  assert.equal(detailReason(), reason());
  surface.applyIssueMonitorStatus({ enabled: true, needs_human_count: 99 });
  assert.equal(surface.issueMonitorModel.read().humanAttention.count, 99);
  assert.equal(surface.issueMonitorModel.read().decisionAttention.count, null,
    "different snapshot memberships leave the combined total unknown");
  assert.match(monitorBand(body).pill.title, /Needs human 99/);
  surface.applyIssueMonitorInbox([item(41, "needs_human", undefined)]);
  assert.equal(reason(), "Human decision required");
  assert.equal(detailReason(), reason());
  surface.applyIssueMonitorInbox([item(41, "queued", undefined)]);
  assert.equal(surface.issueMonitorModel.read().humanAttention.count, 99);
  assert.equal(reason(), undefined);
  assert.equal(detailReason(), undefined);
  surface.applyIssueMonitorStatus({ enabled: true, needs_human_count: null });
  assert.equal(surface.issueMonitorModel.read().humanAttention.count, null);
  surface.applyIssueMonitorStatus({ enabled: true, needs_human_count: 0 });
  surface.applyIssueMonitorInbox([]);
  assert.deepEqual(surface.issueMonitorModel.read().humanAttention,
    { count: 0, summary: "Needs human 0", byIssue: {} });
  assert.equal(snapshot.byIssue[41].reason, "Choose credentials");
});

test("Issue #7536 external verification waits do not retain stale decision attention", async (t) => {
  const { surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyIssueMonitorStatus({ autonomous_issues: [{ issue_number: 7536, phase: "implementing",
    needs_human: false, review_dispatch_hold: { reason: "Old dispatch hold" },
    steering: { reason: "Old steering request" } }] });
  surface.applyIssueMonitorInbox([{ issue: { number: 7536, state: "open" }, state: "awaiting_verification" }]);
  const snapshot = surface.issueMonitorModel.read();
  assert.equal(snapshot.humanAttention.count, 0);
  assert.equal(snapshot.reviewAttention.count, 0);
  assert.equal(snapshot.steeringAttention.count, 0);
  assert.equal(snapshot.decisionAttention.count, 0);
});

test("review holds derive shared counts and reasons from current status and open inbox", async (t) => {
  const { body, surface, sent, mod } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const record = (issue_number, phase = "implementing", reason = "max_active reached (2/2)") => ({
    issue_number, phase, review_dispatch_hold: { reason, since: "2026-11-12T15:00:00Z" },
  });
  const status = { autonomous_issues: [record(51, "implementing", "Old reason"), record(51),
    record(52), record(53), record(54, "merged"), record(55)] };
  surface.applyIssueMonitorStatus(status);
  assert.equal(surface.issueMonitorModel.read().reviewAttention?.count, null,
    "status without an inbox snapshot is unknown");
  const inbox = [51, 52, 53, 54, 55].map(number => ({
    issue: { number, title: `Issue ${number}`, state: number === 53 ? "closed" : "open" },
    state: [52, 55].includes(number) ? "needs_human" : "launched",
    error_message: number === 52 ? "stopped: PM paused" : undefined,
  }));
  surface.applyIssueMonitorInbox(inbox);
  const snapshot = surface.issueMonitorModel.read().reviewAttention;
  assert.deepEqual(snapshot, { count: 1, summary: "Review holds 1",
    byIssue: { 51: { reason: "max_active reached (2/2)" } } });
  assert.ok(Object.isFrozen(snapshot.byIssue[51]));
  assert.equal(mod.issueRowStateModel({ entry: {
    ...knowledgeEntry(51, "launched"), review_attention: snapshot.byIssue[51],
  } }).secondary[0].label, snapshot.byIssue[51].reason);
  assert.match(monitorBand(body).pill.title, /Review holds 1/);
  body.querySelector('[data-issue-number="51"] .knowledge-row-select').click();
  const request = sent.findLast(message => message.kind === "select_knowledge_bridge_entry");
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue",
    request_id: request.request_id, detail: { number: 51, title: "Issue 51", state: "open",
      labels: [], sections: [], related_works: [] } });
  const rowReason = () => body.querySelector('[data-issue-number="51"] [data-key="reason"]')?.textContent;
  const detailReason = () => body.querySelector('.issue-detail-status [data-key="reason"]')?.textContent;
  assert.equal(rowReason(), snapshot.byIssue[51].reason);
  assert.equal(detailReason(), rowReason());
  surface.applyIssueMonitorStatus({ enabled: true });
  assert.equal(surface.issueMonitorModel.read().reviewAttention.count, 0,
    "omitting the status list must clear old holds");
  assert.equal(rowReason(), undefined);
  assert.equal(detailReason(), undefined);
  surface.applyIssueMonitorStatus(status);
  assert.equal(surface.issueMonitorModel.read().reviewAttention.count, 1,
    "inbox-first updates derive the same value");
  for (const state of ["launch_failed", "agent_failed"]) {
    surface.applyIssueMonitorInbox([{ ...inbox[0], state, error_message: "Implementation failed" }]);
    assert.equal(surface.issueMonitorModel.read().reviewAttention.count, 0,
      "a terminal inbox overrides the earlier review hold");
    assert.equal(rowReason(), "Implementation failed");
    assert.equal(detailReason(), undefined);
  }
  surface.applyIssueMonitorInbox([{ ...inbox[0], issue: { ...inbox[0].issue, state: "closed" } }]);
  assert.equal(surface.issueMonitorModel.read().reviewAttention.count, 0);
  assert.equal(rowReason(), undefined);
  assert.equal(detailReason(), undefined);
  assert.equal(snapshot.byIssue[51].reason, "max_active reached (2/2)");
});

test("PM steering derives shared issue counts and current reasons", async (t) => {
  const { body, surface, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const record = (issue_number, phase = "idle", reason = "Retry budget needs PM steering") => ({
    issue_number, phase, steering: { reason, requested_at: "2026-11-13T00:00:00Z", count: 9 },
  });
  surface.applyIssueMonitorInbox([{ issue: { number: 51, state: "open" }, state: "queued" }]);
  assert.equal(surface.issueMonitorModel.read().steeringAttention?.count, null,
    "inbox without a status snapshot is unknown");
  const status = { autonomous_issues: [record(51, "idle", "Old reason"), record(51),
    record(52), record(53), record(54, "merged"), record(55), record(56, "unknown")] };
  surface.applyIssueMonitorStatus(status);
  const inbox = [51, 52, 53, 54, 55, 56].map(number => ({
    issue: { number, title: `Issue ${number}`, state: number === 53 ? "closed" : "open" },
    state: [52, 55].includes(number) ? "needs_human" : "queued",
    error_message: number === 52 ? "stopped: PM paused" : undefined,
  }));
  surface.applyIssueMonitorInbox(inbox);
  const snapshot = surface.issueMonitorModel.read().steeringAttention;
  assert.deepEqual(snapshot, { count: 1, summary: "PM steering 1",
    byIssue: { 51: { reason: "Retry budget needs PM steering" } } });
  assert.ok(Object.isFrozen(snapshot.byIssue[51]));
  assert.match(monitorBand(body).pill.title, /PM steering 1/);
  body.querySelector('[data-issue-number="51"] .knowledge-row-select').click();
  const request = sent.findLast(message => message.kind === "select_knowledge_bridge_entry");
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue",
    request_id: request.request_id, detail: { number: 51, title: "Issue 51", state: "open",
      labels: [], sections: [], related_works: [] } });
  const rowReason = () => body.querySelector('[data-issue-number="51"] [data-key="reason"]')?.textContent;
  const detailReason = () => body.querySelector('.issue-detail-status [data-key="reason"]')?.textContent;
  assert.equal(rowReason(), snapshot.byIssue[51].reason);
  assert.equal(detailReason(), rowReason());
  for (const state of ["launch_failed", "agent_failed"]) {
    surface.applyIssueMonitorInbox([{ ...inbox[0], state, error_message: "Latest failure" }]);
    assert.equal(surface.issueMonitorModel.read().steeringAttention.count, 1,
      "failed attempts can legitimately require PM steering");
    assert.equal(rowReason(), "Latest failure", "an older steering request must not hide a new failure");
    assert.equal(detailReason(), rowReason());
  }
  surface.applyIssueMonitorInbox([{ ...inbox[0], state: "not_ready", exclusion_reason: "Latest readiness blocker" }]);
  assert.equal(rowReason(), "Latest readiness blocker", "current readiness must outrank an older steering request");
  assert.equal(detailReason(), rowReason());
  surface.applyIssueMonitorInbox([inbox[0]]);
  const held = record(51, "reviewing", " ");
  held.review_dispatch_hold = { reason: "Review capacity", since: "2026-11-13T00:00:00Z" };
  surface.applyIssueMonitorStatus({ autonomous_issues: [held] });
  assert.equal(surface.issueMonitorModel.read().steeringAttention.byIssue[51].reason, "PM steering requested");
  assert.equal(surface.issueMonitorModel.read().reviewAttention.count, 1);
  assert.equal(rowReason(), "PM steering requested", "PM steering and automatic review holds remain distinct");
  surface.applyIssueMonitorStatus({ autonomous_issues: [{ issue_number: 51, phase: "idle" }] });
  assert.equal(surface.issueMonitorModel.read().steeringAttention.count, 0);
  assert.equal(rowReason(), undefined);
  assert.equal(detailReason(), undefined);
  surface.applyIssueMonitorStatus(status);
  assert.equal(surface.issueMonitorModel.read().steeringAttention.count, 1);
  surface.applyIssueMonitorInbox([{ ...inbox[0], issue: { ...inbox[0].issue, state: "closed" } }]);
  assert.equal(surface.issueMonitorModel.read().steeringAttention.count, 0);
  surface.applyIssueMonitorInbox([inbox[0]]);
  surface.applyIssueMonitorStatus({ enabled: true });
  assert.equal(surface.issueMonitorModel.read().steeringAttention.count, 0, "omitted status list clears old requests");
  assert.equal(snapshot.byIssue[51].reason, "Retry budget needs PM steering");
});

test("Issues band presents and clears the quota-hold provider and reset", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const band = monitorBand(body);

  surface.applyIssueMonitorStatus({
    enabled: true,
    state: "idle",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
    launch_profile_source: "saved",
    launch_profile_summary: "configured",
    quota_hold: {
      provider: "codex",
      reset_at: "2026-09-04T09:30:00Z",
    },
  });

  assert.equal(band.text(), "Waiting · Hold | Queue 3 | Active 0 · 0 issues · PM 0");
  assert.equal(band.pill.title, "Provider codex | Reset 2026-09-04T09:30:00Z");

  surface.applyIssueMonitorStatus({
    enabled: true,
    state: "idle",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
    launch_profile_source: "saved",
    launch_profile_summary: "configured",
  });

  assert.equal(band.text(), "Running | Queue 3 | Active 0 · 0 issues · PM 0");
  assert.equal(band.pill.title, "");
});

test("Issue #5603: GitHub API read limits explain the reason and retry time, then clear", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const band = monitorBand(body);
  const status = { enabled: true, state: "idle", queue_len: 3, active_count: 0,
    max_active_agents: 2, last_error: null };
  const budget = {
    core: { throttled: true, reason: "budget_reserve: resource=core remaining=0 reserve=1000",
      backoff_until: "2026-10-16T01:59:53Z" },
    graphql: { throttled: false },
  };
  surface.applyIssueMonitorStatus({ ...status, github_budget: budget });
  assert.equal(band.pill.textContent, "Limited · GitHub");
  assert.equal(band.pill.dataset.tone, "idle");
  assert.match(band.pill.title, /GitHub API reads limited.*core.*budget_reserve/);
  assert.match(band.pill.title, /Retry 2026-10-16T01:59:53Z/);

  surface.applyIssueMonitorStatus({ ...status, state: "error", last_error: "unrelated scan fault", github_budget: budget });
  assert.equal(band.pill.textContent, "⚠ Error");
  assert.match(band.pill.title, /Details in notifications.*GitHub API reads limited.*core.*budget_reserve/);
  assert.match(band.pill.title, /Retry 2026-10-16T01:59:53Z/);

  surface.applyIssueMonitorStatus({ ...status, enabled: false, state: "disabled" });
  assert.equal(band.pill.textContent, "Stopped");
  assert.equal(band.pill.title, "");
  surface.applyIssueMonitorStatus({ ...status, state: "idle", last_error: null });
  assert.equal(band.pill.textContent, "Running");
  assert.equal(band.pill.title, "");
});

// Issue #4366 AC-6 / AC-6b: a hold never rewrites the saved settings line; the
// launch target and its reason are a separate line (now of the ⚙ tooltip) that
// exists only while held.
test("Issues keeps the saved agent settings and shows the held fallback separately", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const gear = body.querySelector('.knowledge-monitor-bar [data-action="monitor-settings"]');
  const saved = {
    enabled: true,
    state: "active",
    queue_len: 1,
    active_count: 1,
    max_active_agents: 1,
    launch_profile_source: "saved",
    launch_profile_summary: "codex / gpt-5 / high",
  };

  surface.applyIssueMonitorStatus({
    ...saved,
    effective_launch_profile: {
      index: 1,
      agent_id: "claude",
      summary: "claude / opus / high",
      reason: "codex held until 2026-09-21T08:41:00Z; re-verification launch at 2026-09-15T10:00:00Z",
    },
  });

  const [settingsLine, effectiveLine] = gear.title.split("\n");
  assert.equal(settingsLine, "Agent settings Saved: codex / gpt-5 / high");
  assert.match(effectiveLine, /^Launching with claude \/ opus \/ high/);
  assert.match(effectiveLine, /codex held until 2026-09-21T08:41:00Z/);
  assert.match(effectiveLine, /re-verification launch at 2026-09-15T10:00:00Z/);

  surface.applyIssueMonitorStatus(saved);

  assert.equal(gear.title, "Agent settings Saved: codex / gpt-5 / high");
});

test("Issues renders the JSON gui_status contract and follows updated limits", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const response = {
    queue: [42, 43], active_launches: [44], max_active: 4,
    gui_status: {
      enabled: true, state: "active", queue_len: 2, active_count: 1,
      max_active_agents: 4, auto_apply_updates: true, last_error: null,
    },
  };
  surface.applyIssueMonitorStatus(response.gui_status);
  surface.applyIssueMonitorInbox([{ issue: { number: 44, title: "Running issue", state: "open" }, state: "launched" }]);
  assert.match(monitorBand(body).text(),
    new RegExp(`Queue ${response.queue.length} \\| Active 0 · 0 issues · PM 0`));
  surface.applyIssueMonitorStatus({ ...response.gui_status, max_active_agents: 5 });
  assert.match(monitorBand(body).text(), /Active 0 · 0 issues · PM 0/);
});

function capacityStatus(overrides = {}) {
  return {
    enabled: true, state: "idle", active_count: 0, max_active_agents: 3,
    max_active_agents_override: null,
    agent_capacity: {
      measurement_complete: true, machine_budget: 6, recommended_worker_limit: 3,
      recommended_implementation_count: 4, recommended_total_count: 5,
      machine_live_agents: 5, own_live_agents: 3, own_pm_agents: 1, other_live_agents: 2,
      gui_cpu_millicores: 375, limiting_constraint: "cpu",
      reason: "CPU limits capacity after GUI, other projects and PM reservations.",
      constraints: [{ resource: "cpu", capacity: 6, binding: true, reason: "GUI CPU reserved" }],
    },
    ...overrides,
  };
}

test("Issue #3620: capacity details open in the center without generating passive healthy notices", async (t) => {
  const { body, surface, notices, opened } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const status = capacityStatus({ max_active_agents: 0 });
  status.agent_capacity.recommended_worker_limit = 0;
  status.agent_capacity.constraints.push({
    resource: "disk", capacity: 18446744073709551615, binding: false,
    reason: "measured target 0 bytes; no additional target storage required",
  });
  surface.applyIssueMonitorStatus(status);
  assert.equal(body.querySelector('[data-metric="active"]').textContent, "Active 0 · 0 issues · PM 0");
  assert.equal(notices.length, 0, "healthy capacity does not create a notification on opening a window");
  body.querySelector(".knowledge-monitor-capacity-badge").click();
  assert.deepEqual(opened, ["issue-monitor:capacity"]);
  assert.match(notices[0].details, /0 monitor workers.*4 implementation agents.*5 total including PM/);
  assert.match(notices[0].details, /Machine budget: 6.*Machine live: 5.*This project: 3.*PM: 1.*Other projects: 2/);
  assert.match(notices[0].details, /GUI CPU reserved: 0\.375 cores/);
  assert.match(notices[0].details, /CPU: 6.*limiting.*GUI CPU reserved/);
  assert.match(notices[0].details, /Disk: unlimited agent slots.*no additional target storage required/);
  assert.equal(body.querySelector(".knowledge-monitor-capacity"), null, "no inline diagnostic block");
});

test("Issue #3620: capacity badges follow confirmed manual and automatic limits", async (t) => {
  const { body, surface, notices } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyIssueMonitorStatus(capacityStatus({ max_active_agents: 7, max_active_agents_override: 7 }));
  assert.equal(body.querySelector('[data-metric="active"]').textContent, "Active 0 · 0 issues · PM 0");
  const badge = body.querySelector(".knowledge-monitor-capacity-badge");
  assert.equal(badge.hidden, false);
  assert.match(badge.textContent, /Over recommended.*Details/);
  assert.equal(badge.dataset.tone, "info");
  assert.match(notices.at(-1).message, /Lower Max active if slow/);
  assert.match(notices.at(-1).details, /Verification may not finish/);
  const sharedManual = capacityStatus({ max_active_agents: 3, max_active_agents_override: 5 });
  const noticeCount = notices.length;
  surface.applyIssueMonitorStatus(sharedManual);
  assert.equal(badge.textContent, "Capacity 3 · Details", "other-project consumption does not make the shared request excessive");
  assert.equal(notices.length, noticeCount, "the request fits the machine worker recommendation of five");
  surface.applyIssueMonitorStatus({ ...sharedManual,
    agent_capacity: { ...sharedManual.agent_capacity, measurement_complete: false } });
  assert.equal(badge.dataset.tone, "info", "Manual remains configured when the project receives fewer workers");
  assert.equal(notices.at(-1).level, "info");
  assert.match(notices.at(-1).message, /Capacity pending.*Manual limit 5.*no action needed/);
  surface.applyIssueMonitorStatus(capacityStatus());
  assert.equal(body.querySelector('[data-metric="active"]').textContent, "Active 0 · 0 issues · PM 0");
  surface.applyIssueMonitorStatus({ max_active_agents: 3, max_active_agents_override: null });
  assert.equal(badge.hidden, true, "omitted capacity cannot retain a stale badge");
});

test("Issue #5284: capacity uses one keyed notice with unique center-only diagnostics and a linked badge", async (t) => {
  const { body, surface, notices, opened } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const diskReason = "Disk measurement unavailable; check that the worktree volume is mounted and free at least 4 GiB.";
  const reason = `inventory_complete=false; own_pm=0; child_identity_missing ×37; target: /Users/example/target; ${diskReason}; ${diskReason}`;
  const status = capacityStatus({ max_active_agents: 9, max_active_agents_override: 9 });
  status.agent_capacity = { ...status.agent_capacity, measurement_complete: false, machine_budget: null,
    recommended_worker_limit: 0, reason, constraints: [
      { resource: "disk", capacity: null, binding: true, reason: diskReason },
    ] };
  surface.applyIssueMonitorStatus(status);
  assert.equal(body.querySelector('[data-metric="active"]').textContent, "Active 0 · 0 issues · PM 0");
  const badge = body.querySelector(".knowledge-monitor-capacity-badge");
  assert.equal(badge.textContent, "Capacity pending · Details");
  assert.equal(badge.dataset.tone, "info");
  assert.doesNotMatch(body.textContent, /inventory_complete|own_pm|child_identity|\/Users\//);
  assert.equal(body.querySelector(".knowledge-monitor-capacity-warning"), null);
  assert.equal(body.querySelector(".knowledge-monitor-capacity"), null);
  assert.equal(notices.length, 1);
  assert.equal(notices[0].key, "issue-monitor:capacity");
  assert.equal(notices[0].level, "info");
  assert.match(notices[0].message, /Capacity pending.*manual limit 9.*no action needed/i);
  assert.match(notices[0].details, /Machine budget: unknown[\s\S]*Disk: unknown/);
  assert.ok(notices[0].details.includes("/Users/example/target"));
  assert.equal(notices[0].details.split(diskReason).length - 1, 1);
  assert.equal(notices[0].details.split("child_identity_missing").length - 1, 1);
  surface.applyIssueMonitorStatus(status);
  assert.equal(notices.length, 1, "identical broadcasts do not report another occurrence");
  badge.click();
  assert.equal(opened.at(-1), "issue-monitor:capacity");
  surface.applyIssueMonitorStatus({ ...status, max_active_agents_override: null, max_active_agents: 9 });
  assert.equal(badge.dataset.tone, "info");
  assert.equal(notices.at(-1).level, "info");
  assert.match(notices.at(-1).message, /Auto limit 9 retained/);
  surface.applyIssueMonitorStatus({ ...status, max_active_agents_override: null, max_active_agents: 0 });
  assert.equal(badge.dataset.tone, "warning");
  assert.equal(notices.at(-1).key, notices[0].key);
  assert.equal(notices.at(-1).level, "warn");
  assert.match(notices.at(-1).message, /Wait or set Max active manually/);
});

test("Issue #3620: the Operator strip preserves a zero effective worker cap", async () => {
  const source = readFileSync(resolve(here, "../operator-shell.js"), "utf8")
    .replace('from "/theme-manager.js"', `from "${new URL("../theme-manager.js", import.meta.url).href}"`)
    .replace('from "/hotkey.js"', `from "${new URL("../hotkey.js", import.meta.url).href}"`)
    .replace('from "/project-page-metadata.js"', `from "${new URL("../project-page-metadata.js", import.meta.url).href}"`)
    .replace('from "/theme-toggle.js"', `from "${new URL("../theme-toggle.js", import.meta.url).href}"`);
  const { renderIssueMonitorStatus } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
  const { document } = parseHTML('<div id="op-strip-issue-monitor"><span id="op-strip-issue-monitor-value"></span></div>');
  renderIssueMonitorStatus(document, { status: { enabled: true, state: "idle" },
    counts: { queue: 2, active: 0, maxActive: 0 } });
  assert.equal(document.getElementById("op-strip-issue-monitor-value").textContent, "Idle · 2 queued · 0 of 0 active");
});

test("Issues band preserves higher-priority states around quota-hold metadata", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const band = monitorBand(body);
  const quotaHold = {
    provider: "codex",
    reset_at: "2026-09-04T09:30:00Z",
  };

  surface.applyIssueMonitorStatus({
    enabled: true,
    state: "error",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
    last_error: "issue #3785: failed",
    quota_hold: quotaHold,
  });

  assert.equal(band.text(), "⚠ Error | Queue 3 | Active 0 · 0 issues · PM 0");
  assert.equal(band.pill.title, "Details in notifications");
  // FR-017: no red monitor banner; the error text is read in the
  // notification center, and the pill only says that one exists.
  assert.equal(body.querySelector(".knowledge-monitor-error"), null);
  assert.equal(body.querySelector(".surface-error-indicator"), null);

  surface.applyIssueMonitorStatus({
    enabled: false,
    state: "disabled",
    queue_len: 3,
    active_count: 0,
    max_active_agents: 2,
    quota_hold: quotaHold,
  });

  assert.equal(band.text(), "Stopped | Queue 3 | Active 0 · 0 issues · PM 0");
  assert.equal(band.pill.title, "");

  surface.applyIssueMonitorInbox([{ issue: { number: 44, title: "Running issue", state: "open" }, state: "launched" }]);
  for (const state of ["active", "launching"]) {
    surface.applyIssueMonitorStatus({
      enabled: true,
      state,
      queue_len: 3,
      active_count: 1,
      max_active_agents: 2,
      quota_hold: quotaHold,
    });

    assert.equal(band.text(), "Waiting · Hold | Queue 3 | Active 0 · 0 issues · PM 0");
    assert.equal(band.pill.title, "Provider codex | Reset 2026-09-04T09:30:00Z | Awaiting attention 0 | Needs human 0 | Review holds 0 | PM steering 0");
  }

  surface.applyIssueMonitorStatus({
    enabled: true,
    state: "launching",
    queue_len: 3,
    active_count: 1,
    max_active_agents: 2,
    quota_hold: {},
  });

  assert.equal(band.text(), "Running | Queue 3 | Active 0 · 0 issues · PM 0");
  assert.doesNotMatch(band.pill.title, /Quota hold|Provider|Reset|undefined/);
});

test("Issue rows render monitor projections and send controls from the full canonical queue", async (t) => {
  const { body, document, sent, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({
    kind: "knowledge_entries",
    id: "win-1",
    knowledge_kind: "issue",
    request_id: load.request_id,
    entries: [
      knowledgeEntry(42, "queued", 1, { isSpec: true }),
      knowledgeEntry(43, "launching"),
      knowledgeEntry(44, "queued", 2),
      knowledgeEntry(45, "source_excluded", null, {
        exclusionReason: "untrusted external Issue; PM triage required; use a separate curated execution owner",
      }),
      knowledgeEntry(46, "queued", 3, { state: "closed" }),
      knowledgeEntry(47, "needs_human"),
      knowledgeEntry(48, "awaiting_review"),
      knowledgeEntry(49, null),
    ],
    selected_number: 42,
    empty_message: "",
    refresh_enabled: true,
  });
  surface.applyIssueMonitorStatus({
    enabled: false,
    state: "disabled",
    queue_len: 3,
    active_count: 1,
    max_active_agents: 2,
    total_candidates: 8,
    autonomous_mode: false,
    launch_profile_source: "last_settings",
    launch_profile_summary: "codex / host",
  });

  const row42 = body.querySelector('[data-issue-number="42"]');
  const row43 = body.querySelector('[data-issue-number="43"]');
  const row44 = body.querySelector('[data-issue-number="44"]');
  const row45 = body.querySelector('[data-issue-number="45"]');
  const row48 = body.querySelector('[data-issue-number="48"]');
  const row49 = body.querySelector('[data-issue-number="49"]');
  assert.equal(row42.tagName, "DIV", "row shell is not an interactive element");
  assert.ok(row42.querySelector(":scope > .knowledge-row-select"));
  assert.ok(row42.querySelector(":scope > .knowledge-row-actions"));
  assert.equal(row42.querySelector("button button"), null, "no nested interactive controls");
  // SPEC #3885 T-004: the Issues state is the row's single primary badge.
  assert.equal(row42.querySelector(".knowledge-row-badge").textContent, "Queued");
  assert.equal(row42.querySelectorAll(".knowledge-row-badge").length, 1);
  assert.match(row42.textContent, /Queue 1/);
  assert.equal(row45.querySelector(".knowledge-row-badge").textContent, "Needs triage");
  assert.match(row45.textContent, /untrusted external Issue; PM triage required; use a separate curated execution owner/);
  assert.match(row45.querySelector(".knowledge-row-badge").dataset.issueExplanation, /source.*trust.*triage/i);
  assert.doesNotMatch(row45.querySelector(".knowledge-row-badge").dataset.issueExplanation, /hold label/i);
  assert.equal(row48.querySelector(".knowledge-row-badge").textContent, "Unknown (awaiting_review)");
  assert.equal(row48.querySelector(".knowledge-row-badge").dataset.tone, "needs-input");
  assert.equal(row49.querySelector(".knowledge-row-badge").textContent, "Open");
  assert.equal(row49.querySelector(".knowledge-row-badge").dataset.stateKey, "issue:open");

  row43.click();
  assert.deepEqual(sent.at(-1), {
    kind: "select_knowledge_bridge_entry",
    id: "win-1",
    knowledge_kind: "issue",
    request_id: 2,
    number: 43,
  });

  row42.querySelector('[data-action="launch-now"]').click();
  assert.deepEqual(sent.at(-1), {
    kind: "issue_monitor_launch_now",
    issue_number: 42,
    linked_issue_kind: "spec",
  });

  // Queue reordering lives in the row's overflow menu (SPEC #3885 AC-5).
  const moveUp = row44.querySelector('.knowledge-row-menu [data-action="move-up"]');
  assert.ok(moveUp, "Move up is reachable from the overflow menu");
  moveUp.click();
  assert.deepEqual(sent.at(-1), {
    kind: "issue_monitor_queue_move",
    issue_number: 44,
    position: 0,
  });

  for (const selector of [
    ".knowledge-monitor-max-active", ".knowledge-monitor-labels", ".knowledge-monitor-pool",
    '[data-action="monitor-auto-apply"]',
    '[data-action="monitor-capacity-auto"]',
  ]) assert.equal(body.querySelector(selector), null, `${selector} belongs in Settings`);

  assert.equal(body.querySelector('[data-action="monitor-toggle"]'), null, "Issues has no own Start/Stop");
  body.querySelector('[data-action="monitor-autonomous"]').click();
  assert.deepEqual(sent.at(-1), {
    kind: "set_issue_monitor_autonomous_mode",
    enabled: true,
  });
  let settingsSection;
  document.addEventListener("settings:open", event => { settingsSection = event.detail.section; });
  const gear = body.querySelector('[data-action="monitor-settings"]');
  assert.equal(gear.getAttribute("aria-label"), "Issues settings");
  gear.click();
  assert.equal(settingsSection, "issues");

  // SPEC #3885 T-033: quick register moved into the "+ New" popover.
  body.querySelector('[data-action="issue-new"]').click();
  document.querySelector('[data-role="issue-new-title"]').value = "Investigate flaky release gate";
  document.querySelector('[data-action="issue-new-register-launch"]').click();
  assert.deepEqual(sent.at(-1), {
    kind: "quick_register_issue",
    title: "Investigate flaky release gate",
    launch: true,
  });

  assert.equal(monitorBand(body).text(), "Stopped | Queue 3 | Active 0 · 0 issues · PM 0");
  assert.equal(body.querySelector('[data-role="monitor-state"]').textContent, "Not assigning");
  // Issue #3561: the click above only sent the request; the switch still shows
  // the server state (Off) until a status confirms the change.
  assert.equal(
    body.querySelector('[data-action="monitor-autonomous"]').getAttribute("aria-checked"),
    "false",
  );
  surface.applyIssueMonitorStatus({ autonomous_mode: true });
  assert.equal(body.querySelector('[data-action="monitor-autonomous"]').getAttribute("aria-checked"), "true");
  assert.equal(document.querySelector(".issue-monitor-card"), null);
  for (const [state, exclusion_reason] of [
    ["hold_excluded", "hold label: hold"],
    ["source_excluded", "Excluded by label: hold"],
  ]) {
    surface.applyIssueMonitorInbox([{ issue: { number: 45 }, state, exclusion_reason }]);
    const stale = body.querySelector('[data-issue-number="45"]');
    const message = "This exclusion was reported by an older monitor. Refresh to confirm queue membership.";
    assert.match(stale.textContent, /This exclusion was reported by an older monitor\. Refresh to confirm queue membership\./);
    assert.equal(stale.querySelector(".knowledge-row-badge").dataset.issueExplanation, message);
    assert.doesNotMatch(stale.textContent, /hold label: hold|Excluded by label: hold/);
  }
});

// --- Issue #3561: the Autonomous toggle is a state switch, never an action ---
// The label names the setting, the state word + aria-checked carry the value,
// and the server status is the only thing that ever moves the display.

test("Issue #3561: Autonomous switch exposes aria-checked and shows server state only", async (t) => {
  const spies = errorSpies();
  const { body, sent, surface } = await makeFixture(spies.options);
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const status = (autonomous, extra = {}) => ({
    enabled: false,
    state: "disabled",
    queue_len: 0,
    active_count: 0,
    max_active_agents: 1,
    total_candidates: 0,
    autonomous_mode: autonomous,
    ...extra,
  });
  const toggle = body.querySelector('[data-action="monitor-autonomous"]');
  const stateWord = () =>
    toggle.querySelector(".knowledge-monitor-switch__state").textContent;

  // AC-1 / AC-2: a WAI-ARIA switch with a fixed accessible name.
  assert.equal(toggle.tagName, "BUTTON");
  assert.equal(toggle.getAttribute("role"), "switch");
  assert.equal(toggle.getAttribute("aria-label"), "Autonomous mode");
  assert.equal(
    toggle.querySelector(".knowledge-monitor-switch__label").textContent,
    "Autonomous",
  );
  assert.ok(toggle.querySelector(".knowledge-monitor-switch__track .knowledge-monitor-switch__knob"));

  surface.applyIssueMonitorStatus(status(false));
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  assert.equal(toggle.dataset.enabled, "false");
  assert.equal(stateWord(), "Off");

  // AC-3 / AC-4: a click sends the request and nothing else. No optimistic
  // value is rendered before the server confirms.
  toggle.click();
  assert.deepEqual(sent.at(-1), {
    kind: "set_issue_monitor_autonomous_mode",
    enabled: true,
  });
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  assert.equal(stateWord(), "Off");

  // Send failure: the backend answers a rejected control with a status
  // snapshot carrying last_error and the real (unchanged) value.
  surface.applyIssueMonitorStatus(
    status(false, { state: "error", last_error: "autonomous-mode: control rejected" }),
  );
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  assert.equal(stateWord(), "Off");
  assert.equal(spies.reported.length, 1);

  // Success: only the server status flips the switch.
  surface.applyIssueMonitorStatus(status(true));
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(toggle.dataset.enabled, "true");
  assert.equal(stateWord(), "On");

  // Server truth wins over the local expectation: a click toward Off followed
  // by a status that still says On keeps On.
  toggle.click();
  assert.deepEqual(sent.at(-1), {
    kind: "set_issue_monitor_autonomous_mode",
    enabled: false,
  });
  surface.applyIssueMonitorStatus(status(true));
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(stateWord(), "On");

  // Issue #7728 AC-2: assignment is a read-only state here; the project
  // stop/start in Settings and the project list is the only action.
  const assignment = body.querySelector('[data-role="monitor-state"]');
  assert.equal(body.querySelector('[data-action="monitor-toggle"]'), null);
  assert.equal(assignment.textContent, "Not assigning");
  surface.applyIssueMonitorStatus(status(true, { enabled: true, state: "idle" }));
  assert.equal(assignment.textContent, "Assigning");
  assert.equal(monitorBand(body).pill.textContent, "Waiting · Empty");
});

// --- SPEC #3206 FR-017: errors are read in ONE place (notification center) ---
// User ruling 2026-09-04: the Issue window shows no error surface of its own.
// It reports every error to the notification center and renders nothing.

test("Issue #6932 counts scan occurrences without treating repeated snapshots or continued diagnostics as new errors", async (t) => {
  const spies = errorSpies();
  const { surface } = await makeFixture(spies.options);
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const status = { enabled: true, state: "error", queue_len: 0, active_count: 0, max_active_agents: 1,
    last_error_source: "scan_failure", last_error: "Issues scan failed at open-pr-readback stage: deadline exceeded after 30s", last_scan_at: "2026-11-09T00:00:00Z" };
  surface.applyIssueMonitorStatus(status);
  surface.applyIssueMonitorStatus(status);
  assert.equal(spies.reported.length, 1);
  surface.applyIssueMonitorStatus({ ...status, last_scan_at: "2026-11-09T00:01:00Z", last_error: status.last_error.replace("30s", "31s") });
  assert.equal(spies.reported.length, 2);
  assert.equal(spies.reported[0].key, spies.reported[1].key);
  for (const disposition of ["stale_readback", "previous_candidates"]) {
    surface.applyIssueMonitorStatus({ ...status, last_error: `scan continued: candidate-load failed (continued_with_${disposition}): offline` });
  }
  assert.equal(spies.reported.length, 2);
  assert.deepEqual(spies.resolved, [spies.reported[0].key]);
  surface.applyIssueMonitorStatus({ ...status, last_error_source: "failed_issues", last_error: "issue #42: previous failure" });
  surface.applyIssueMonitorStatus({ ...status, last_error_source: "failed_issues", last_error: "issue #42: previous failure", last_scan_at: "2026-11-09T01:00:00Z" });
  assert.equal(spies.reported.length, 3, "a healthy scan does not repeat a retained Issue failure");
});

test("FR-017 / #5284: current Issues error is read in the center through the labelled diagnostics action", async (t) => {
  const spies = errorSpies();
  const { body, surface, opened } = await makeFixture(spies.options);
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  assert.equal(body.querySelector(".knowledge-monitor-error"), null, "no red banner");
  assert.equal(body.querySelector(".surface-error-indicator"), null, "no compact indicator either");

  surface.applyIssueMonitorStatus({ enabled: true, state: "error", queue_len: 0, active_count: 0, max_active_agents: 1, last_error: "issue #3785: scan failed" });
  assert.deepEqual(spies.reported, [
    { key: monitorDiagnostic({ message: "issue #3785: scan failed" }).key, title: "Issues",
      message: "The Issues scan failed. Issue information may be out of date. Check Issues before starting more work.",
      details: "issue #3785: scan failed" },
  ]);
  assert.equal(body.querySelector(".surface-error-indicator"), null, "still nothing in the surface");
  body.querySelector('[data-action="monitor-diagnostics"]').click();
  assert.equal(opened.at(-1), monitorDiagnostic({ message: "issue #3785: scan failed" }).key);

  // issue_monitor_status is re-broadcast constantly — an unchanged error is
  // not a new occurrence.
  surface.applyIssueMonitorStatus({ enabled: true, state: "error", queue_len: 0, active_count: 0, max_active_agents: 1, last_error: "issue #3785: scan failed" });
  assert.equal(spies.reported.length, 1);

  surface.applyIssueMonitorStatus({ enabled: true, state: "idle", queue_len: 0, active_count: 0, max_active_agents: 1, last_error: null });
  assert.deepEqual(spies.resolved, [monitorDiagnostic({ message: "issue #3785: scan failed" }).key], "recovery resolves the center row");
});

test("FR-017: Issue window load errors report to the center without a red status band", async (t) => {
  const spies = errorSpies();
  const { body, surface, load } = await makeFixture(spies.options);
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  // SPEC #3885 T-032: the Issue window has no status row at all.
  assert.equal(body.querySelector(".knowledge-status"), null);

  surface.applyKnowledgeReceiveEvent({
    kind: "knowledge_error",
    id: "win-1",
    knowledge_kind: "issue",
    request_id: load.request_id,
    message: "gh issue list: github_rate_limited (resets 09:30Z)",
  });
  assert.equal(body.querySelector(".knowledge-status"), null, "no red band");
  assert.doesNotMatch(
    body.querySelector('[data-action="refresh-knowledge"]').title,
    /github_rate_limited/,
    "and no error text in the surface",
  );
  assert.deepEqual(spies.reported, [
    { key: "issue-window:win-1:load", title: "Issue window", message: "gh issue list: github_rate_limited (resets 09:30Z)" },
  ]);

  // A successful reload resolves the window's error automatically.
  surface.applyKnowledgeReceiveEvent({
    kind: "knowledge_entries",
    id: "win-1",
    knowledge_kind: "issue",
    request_id: load.request_id,
    entries: [knowledgeEntry(42, "queued", 1)],
    selected_number: 42,
    empty_message: "",
    refresh_enabled: true,
  });
  assert.ok(spies.resolved.includes("issue-window:win-1:load"));
});

// Issue #3628 AC-5: on 2026-08-17 nine issues sat in `agent_failed`, nothing
// ran at all, and the monitor panel still read healthy. `last_error` was
// already occupied by one of those per-issue failures, so the outage needs its
// own channel or it stays invisible exactly when it matters. SPEC #3885 T-034
// moved that channel from a banner row to the ⚠ pill + the notification center.
test("A fleet outage is shown even while a per-issue error occupies the error line", async (t) => {
  const spies = errorSpies();
  const { body, surface } = await makeFixture(spies.options);
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));

  assert.equal(body.querySelector(".knowledge-monitor-blackout"), null, "no banner row");
  const pill = monitorBand(body).pill;
  assert.equal(pill.title, "", "a healthy fleet shows nothing");

  surface.applyIssueMonitorStatus({
    enabled: true,
    state: "error",
    queue_len: 9,
    active_count: 0,
    max_active_agents: 3,
    total_candidates: 9,
    autonomous_mode: false,
    launch_profile_source: "saved",
    launch_profile_summary: "codex / host",
    last_error: "issue #2338: an execution generation already exists",
    agent_blackout:
      "No implementation agent has been running for 1800s while 9 issue(s) were runnable; the fleet has been down since 2026-08-17T00:00:00Z",
  });

  assert.equal(pill.textContent, "⚠ Error");
  assert.match(spies.reported[0].message, /No implementation agent.*waiting.*Check/);
  assert.doesNotMatch(spies.reported[0].message, /2026-08-17T/);
  assert.equal(pill.dataset.notificationKey, "issue-monitor:agent_blackout", "the outage outranks the per-issue error");
  assert.equal(pill.title, "Details in notifications");
  // FR-017 (user ruling 2026-09-04): errors are read in the notification
  // center. The outage reports under its own key, so it never competes for the
  // single `last_error` slot the per-issue failure already holds.
  assert.deepEqual(
    spies.reported.map((entry) => [entry.key, entry.details]),
    [
      [
        "issue-monitor:agent_blackout",
        "No implementation agent has been running for 1800s while 9 issue(s) were runnable; the fleet has been down since 2026-08-17T00:00:00Z",
      ],
      [monitorDiagnostic({ message: "issue #2338: an execution generation already exists" }).key, "issue #2338: an execution generation already exists"],
    ],
    "the per-issue error keeps its own channel rather than being overwritten",
  );
});

// Issue #3628 AC-3: a row whose launch died had no GUI recovery at all. The
// existing Launch Now only opens the wizard, so an operator who wanted the row
// back in the queue without starting an agent had to hand-edit the state file.
test("A failed row offers a requeue that returns it to the queue without launching", async (t) => {
  const { body, sent, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({
    kind: "knowledge_entries",
    id: "win-1",
    knowledge_kind: "issue",
    request_id: load.request_id,
    entries: [
      knowledgeEntry(3628, "agent_failed"),
      knowledgeEntry(3629, "launch_failed"),
      knowledgeEntry(3630, "queued", 1),
      knowledgeEntry(3631, "launched"),
      knowledgeEntry(3632, "needs_human"),
    ],
    selected_number: 3628,
    empty_message: "",
    refresh_enabled: true,
  });

  const failedRow = body.querySelector('[data-issue-number="3628"]');
  const requeue = failedRow.querySelector('[data-action="requeue-issue"]');
  assert.ok(requeue, "an agent_failed row must offer the recovery");
  assert.equal(
    requeue.getAttribute("aria-label"),
    "Return to the queue Issue #3628",
    "the control must say it requeues rather than launches",
  );
  requeue.click();
  assert.deepEqual(sent.at(-1), {
    kind: "issue_monitor_requeue",
    issue_number: 3628,
  });

  body
    .querySelector('[data-issue-number="3629"]')
    .querySelector('[data-action="requeue-issue"]')
    .click();
  assert.deepEqual(sent.at(-1), {
    kind: "issue_monitor_requeue",
    issue_number: 3629,
  });

  // The recovery releases a failure hold. Offering it where no hold exists
  // would promise a state change that cannot happen.
  for (const number of [3630, 3631, 3632]) {
    assert.equal(
      body
        .querySelector(`[data-issue-number="${number}"]`)
        .querySelector('[data-action="requeue-issue"]'),
      null,
      `#${number} holds no failure and must not offer the recovery`,
    );
  }
});

// #4499: terminal queue membership is the Issue board's source of truth.
test("Issues is one list with state headings, labelled controls and one filter row", async (t) => {
  const { body, surface, load, setLiveAgents } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  setLiveAgents([{ issue_number: 3 }]);
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[knowledgeEntry(1,"queued"), {...knowledgeEntry(2,"queued",1),queued_by:"operator"}, knowledgeEntry(3,"launching"),knowledgeEntry(4,null,null,{state:"closed"})],refresh_enabled:true});
  const columns = [...body.querySelectorAll("[data-queue-column]")];
  assert.deepEqual(columns.map(c=>c.dataset.queueColumn),["needs","error","stopped","active","queued","backlog","done"]);
  assert.deepEqual(columns.filter(c=>!c.hidden).map(c=>[c.dataset.queueColumn,Number(c.querySelector("[data-issue-number]").dataset.issueNumber)]),
    [["active",3],["queued",2],["backlog",1]], "empty headings and finished issues stay out of the open list");
  body.querySelector('[data-issue-list-filter="done"]').click();
  assert.deepEqual(columns.filter(c=>!c.hidden).map(c=>[c.dataset.queueColumn,Number(c.querySelector("[data-issue-number]").dataset.issueNumber)]),[["done",4]]);
  body.querySelector('[data-issue-list-filter="open"]').click();
  assert.match(columns[4].textContent,/operator/i);
  assert.equal(body.querySelector("[data-issue-filter], [data-issue-lane-filter]"),null);
  assert.equal(body.querySelector('[data-issue-view="list"]').textContent,"List");
  assert.equal(body.querySelector('[data-action="monitor-settings"]').getAttribute("aria-label"), "Issues settings");
  const controls = body.querySelector('.knowledge-monitor-controls');
  assert.ok(controls.querySelector('[data-action="monitor-auto-refill"]'));
  assert.ok(controls.querySelector('[data-action="monitor-autonomous"]'));
  for (const [action, label] of [["monitor-auto-refill", "Auto-refill"], ["monitor-autonomous", "Autonomous"],
    ["monitor-settings", "Issues settings"]]) {
    assert.ok(controls.querySelector(`[data-action="${action}"]`).textContent.includes(label), `${action} has a visible label`);
  }

});

test("AC-M1: approved header reads status, actions, then one filter row", async (t) => {
  const { body, surface, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const root = body.querySelector(".issue-bridge-root");
  const band = root.querySelector(".knowledge-monitor-bar");
  const status = band.querySelector(".knowledge-monitor-status");
  const controls = band.querySelector(".knowledge-monitor-controls");
  const filter = root.querySelector(".workspace-toolbar");
  assert.ok(root.firstElementChild === band, "status band precedes filter");
  assert.ok(status.nextElementSibling === controls, "actions follow status");
  assert.ok(band.nextElementSibling === filter, "filter follows actions");
  assert.equal(status.querySelector("button, input, select"), null, "status is read-only");
  assert.deepEqual([...status.querySelectorAll(".issue-monitor-stat-label")].map(node => node.textContent),
    ["Issues", "Agent slots", "Queued", "Not in the queue", "Verification slots", "Last scan"]);
  surface.applyIssueMonitorStatus({enabled:true,state:"idle",active_count:1,max_active_agents:3,
    max_active_agents_override:3,queue_len:2,unqueued_open_count:8,last_scan_at:"2026-10-25T00:00:00Z",
    verification_capacity:{capacity:4,running:1,available:3}});
  assert.equal(status.querySelector('[data-metric="capacity"]').textContent,"1 of 3");
  assert.equal(status.querySelector('[data-metric="backlog"]').textContent,"8");
  assert.equal(status.querySelector('[data-metric="last-scan"]').textContent,"00:00:00 UTC");
  const verification = status.querySelector('[data-metric="verification"]');
  assert.equal(verification.textContent,"1 of 4 · 3 available");
  assert.match(verification.getAttribute("aria-description"), /1 running, 3 available, capacity 4/);
  assert.equal(verification.getAttribute("title"), null, "no stale native unavailable tooltip");
  surface.applyIssueMonitorStatus({verification_capacity:{capacity:4,running:0,available:4}});
  assert.equal(verification.textContent,"0 of 4 · 4 available");
  surface.applyIssueMonitorStatus({});
  assert.equal(verification.textContent,"Unavailable", "missing observations clear stale measured values");
  surface.applyIssueMonitorStatus({enabled:true,state:"idle",active_count:1,max_active_agents:3,max_active_agents_override:3});
  assert.ok(!controls.querySelector('[data-action="monitor-limit"]'));
  assert.ok(!controls.querySelector('[data-action="monitor-limit-auto"]'));
  assert.equal(controls.querySelector('[data-role="monitor-state"]').dataset.state,"running");
  surface.applyIssueMonitorStatus({max_active_agents:3, agent_capacity:{own_live_agents:1, other_live_agents:2}});
  assert.match(controls.querySelector('[data-role="agent-consumption"]').textContent,/This project 1 · Other projects 2/);
});

test("AC-M2: column rules, five-item Backlog and explicit card provenance match the mock", async (t) => {
  const { body, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[...Array.from({length:7},(_,index)=>knowledgeEntry(index+1,null)),
      {...knowledgeEntry(8,"queued",1),queued_by:"operator"},
      {...knowledgeEntry(9,"queued",2),queued_by:"auto-refill"}],refresh_enabled:true});
  const backlog=body.querySelector('[data-queue-column="backlog"]');
  assert.ok(backlog.querySelector('.issue-queue-rule'), 'column rule is visible text');
  assert.match(backlog.querySelector('.issue-queue-rule').textContent,/Will not launch/);
  assert.match(body.querySelector('[data-queue-column="queued"] .issue-queue-rule').textContent,/top to bottom/);
  assert.equal(backlog.querySelectorAll('.knowledge-row').length,5);
  const more=backlog.querySelector('[data-action="show-backlog"]');
  assert.match(more.textContent,/2 more/);
  more.click();
  assert.equal(backlog.querySelectorAll('.knowledge-row').length,7);
  for (const [number,source,label] of [[8,"manual","You"],[9,"auto","Auto"]]) {
    const row=body.querySelector(`[data-issue-number="${number}"]`);
    assert.equal(row.dataset.queueSource,source);
    assert.equal(row.querySelector('.issue-card-provenance').textContent,label);
    assert.equal(row.querySelector('.issue-card-label').textContent,"bug");
    const numberNode=row.querySelector('.knowledge-row-number');
    assert.equal(numberNode.nextElementSibling.className,"knowledge-row-title");
  }
});

test("Issue board auto-refill renders confirmed state and preserves the configured limit", async (t) => {
  const { body, surface, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const toggle = body.querySelector('[data-action="monitor-auto-refill"]');
  assert.ok(toggle);
  assert.equal(toggle.getAttribute("role"), "switch");
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  surface.applyIssueMonitorStatus({terminal_queue_auto_refill:false, terminal_queue_auto_refill_limit:5});
  toggle.click();
  assert.deepEqual(sent.at(-1), {kind:"set_issue_monitor_auto_refill", enabled:true, limit:5});
  assert.equal(toggle.getAttribute("aria-checked"), "false", "request does not optimistically enable refill");
  assert.equal(toggle.querySelector('.knowledge-monitor-switch__state').textContent, "Off");
  surface.applyIssueMonitorStatus({terminal_queue_auto_refill:true, terminal_queue_auto_refill_limit:5});
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(toggle.querySelector('.knowledge-monitor-switch__state').textContent, "On");
  toggle.click();
  assert.deepEqual(sent.at(-1), {kind:"set_issue_monitor_auto_refill", enabled:false, limit:5});
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  surface.applyIssueMonitorStatus({terminal_queue_auto_refill:false, terminal_queue_auto_refill_limit:0});
  toggle.click();
  assert.deepEqual(sent.at(-1), {kind:"set_issue_monitor_auto_refill", enabled:true, limit:0});
});

test("Issue #6922: stopped Auto-refill explains Start beside the switch and in the empty queue", async (t) => {
  const { body, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[],refresh_enabled:true});
  const hint = () => body.querySelector('[data-role="monitor-refill-guidance"]');
  const empty = () => body.querySelector('[data-queue-column="queued"] .knowledge-empty');
  surface.applyIssueMonitorStatus({enabled:false,terminal_queue_auto_refill:true,terminal_queue:[]});
  assert.ok(hint(), "the stopped explanation is visible near Issues controls");
  assert.equal(hint().hidden, false);
  assert.equal(hint().getAttribute("role"), "status");
  assert.equal(hint().textContent, "Start the project to begin Auto-refill.");
  assert.match(empty().textContent, /Start the project to begin Auto-refill/);
  surface.applyIssueMonitorStatus({enabled:true});
  assert.equal(hint().hidden, true);
  assert.doesNotMatch(empty().textContent, /Start the project/);
  surface.applyIssueMonitorStatus({enabled:false,terminal_queue_auto_refill:false});
  assert.equal(hint().hidden, true);
  assert.match(empty().textContent, /turn on Auto-refill/);
});

test("Issue #7813: empty Queued column states why Auto-refill adds nothing", async (t) => {
  const { body, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[knowledgeEntry(1,null)],refresh_enabled:true});
  const empty = () => body.querySelector('[data-queue-column="queued"] .knowledge-empty');
  surface.applyIssueMonitorStatus({enabled:true,terminal_queue_auto_refill:true,terminal_queue_auto_refill_limit:4,terminal_queue:[]});
  assert.match(empty().textContent, /next Issues scan/);
  surface.applyIssueMonitorStatus({terminal_queue_refill_hold:"limit_reached"});
  assert.doesNotMatch(empty().textContent, /next Issues scan/);
  assert.match(empty().textContent, /refill limit \(4\)/);
  surface.applyIssueMonitorStatus({terminal_queue_refill_hold:"no_candidates"});
  assert.doesNotMatch(empty().textContent, /next Issues scan/);
  assert.match(empty().textContent, /no eligible issue/);
});

test("Issue queue drops include hold-labeled cards and retain server projection", async (t) => {
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[{...knowledgeEntry(1,null),labels:["hold"]},knowledgeEntry(2,null),
      {...knowledgeEntry(3,"queued",1),labels:["hold"]}],refresh_enabled:true});
  assert.equal(body.querySelector('[data-issue-number="1"] .knowledge-row-badge').textContent, "Open");
  assert.equal(body.querySelector('[data-issue-number="3"] .knowledge-row-badge').textContent, "Queued");
  for (const number of [1,2]) body.querySelector(`[data-issue-number="${number}"] [data-action="queue-select"]`).click();
  const drop=(column,number)=> { const event=new window.Event("drop",{bubbles:true,cancelable:true}); event.dataTransfer={getData:()=>String(number)}; body.querySelector(`[data-queue-column="${column}"]`).dispatchEvent(event); };
  const before=sent.length;
  drop("queued",1);
  assert.equal(sent.length,before+1);
  assert.deepEqual(sent.at(-1),{kind:"issue_monitor_queue_push",issue_numbers:[1,2]});
  assert.ok(body.querySelector('[data-queue-column="backlog"] [data-issue-number="1"]'));
  drop("active",1);
  assert.equal(sent.length,before+1);
  assert.match(body.querySelector('[data-queue-column="active"] .issue-queue-column-notice').textContent,
    /system controls.*Stop agent/i);
  drop("backlog",3);
  assert.deepEqual(sent.at(-1),{kind:"issue_monitor_queue_remove",issue_numbers:[3]});
});

test("Issue #4499 queue drops explain missing cards, invalid data and unchanged columns", async (t) => {
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind:"knowledge_entries", id:"win-1", knowledge_kind:"issue",
    request_id:load.request_id, entries:[knowledgeEntry(1,null)], refresh_enabled:true });
  const drop = (phase, raw) => {
    const event = new window.Event("drop", {bubbles:true,cancelable:true});
    event.dataTransfer = {getData:() => raw};
    body.querySelector(`[data-queue-column="${phase}"]`).dispatchEvent(event);
  };
  const before = sent.length;
  drop("queued", "99");
  assert.match(body.querySelector(".issue-queue-feedback").textContent, /Issue #99.*no longer.*Refresh/i);
  drop("queued", "1-not-an-issue");
  assert.match(body.querySelector(".issue-queue-feedback").textContent, /Drop an issue into Waiting to start/i);
  drop("backlog", "1");
  assert.match(body.querySelector(".issue-queue-feedback").textContent, /Issue #1.*already.*Not in the queue/);
  assert.equal(sent.length, before, "invalid and unchanged drops send no queue mutation");
});

test("Issue #4499 drag response matches the approved mock: accept/reject affordance and a column-top reason that clears in 4s", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind:"knowledge_entries", id:"win-1", knowledge_kind:"issue",
    request_id:load.request_id, entries:[knowledgeEntry(1,null)], refresh_enabled:true });
  const column = phase => body.querySelector(`[data-queue-column="${phase}"]`);
  const fire = (target, type) => {
    const event = new window.Event(type, {bubbles:true,cancelable:true});
    event.dataTransfer = {dropEffect:"move", types:["text/plain"], getData:() => "1"};
    target.dispatchEvent(event);
    return event;
  };
  const notice = phase => column(phase).querySelector(".issue-queue-column-notice");
  const before = sent.length;

  for (const phase of ["backlog", "queued"]) {
    fire(column(phase), "dragenter");
    assert.equal(column(phase).dataset.dropState, "accept", `${phase} shows it accepts the card`);
    const over = fire(column(phase), "dragover");
    assert.equal(over.defaultPrevented, true, `${phase} allows the drop`);
    assert.equal(over.dataTransfer.dropEffect, "move");
    fire(column(phase), "dragleave");
    assert.equal(column(phase).dataset.dropState, undefined, `${phase} clears the affordance on leave`);
  }

  const overActive = fire(column("active"), "dragover");
  assert.equal(overActive.dataTransfer.dropEffect, "none", "Active refuses the drop with dropEffect=none");
  assert.equal(overActive.defaultPrevented, false, "Active does not become a drop target");
  assert.equal(column("active").dataset.dropState, "reject", "Active shows the rejection color");
  assert.ok(notice("active"), "the reason is shown in the refused column");
  assert.equal(column("active").querySelector(".issue-queue-heading").nextElementSibling, notice("active"),
    "the reason sits under the heading");
  assert.equal(notice("active").getAttribute("role"), "status");
  assert.match(notice("active").textContent, /system controls.*while an implementation agent runs.*Stop agent/i);
  fire(column("active"), "dragleave");
  assert.equal(column("active").dataset.dropState, undefined);
  assert.ok(notice("active"), "the reason outlives the drag so the user can read it");

  fire(column("done"), "drop");
  assert.equal(notice("active"), null, "only the last refused column explains itself");
  assert.match(notice("done").textContent, /Landed issues cannot be moved.*fresh launch/i);
  assert.equal(sent.length, before, "refused columns never send a queue mutation");

  t.mock.timers.tick(3999);
  assert.ok(notice("done"), "the reason stays for about four seconds");
  t.mock.timers.tick(1);
  assert.equal(notice("done"), null, "the reason clears itself after about four seconds");

  fire(column("queued"), "dragenter");
  fire(body.querySelector('[data-issue-number="1"]'), "dragend");
  assert.equal(column("queued").dataset.dropState, undefined, "ending the drag clears every affordance");
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  for (const selector of ['[data-drop-state="accept"]', '[data-drop-state="reject"]', ".issue-queue-column-notice {"]) {
    const rule = css.split("\n").find(line => line.includes(selector));
    assert.ok(rule, `${selector} is styled`);
    assert.match(rule, /var\(--color-state-/, `${selector} uses Operator state tokens`);
    assert.doesNotMatch(rule, /#[0-9a-f]{3,8}\b|rgb\(/i, `${selector} has no raw colors`);
  }
});

test("Issue #4499 queue receipts show accepted changes and exact server refusal reasons", async (t) => {
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind:"knowledge_entries", id:"win-1", knowledge_kind:"issue",
    request_id:load.request_id, entries:[knowledgeEntry(1,null)], refresh_enabled:true });
  const event = new window.Event("drop", {bubbles:true,cancelable:true});
  event.dataTransfer = {getData:() => "1"};
  body.querySelector('[data-queue-column="queued"]').dispatchEvent(event);
  assert.deepEqual(sent.at(-1), {kind:"issue_monitor_queue_push",issue_numbers:[1]});
  surface.applyIssueMonitorQueueResult({ kind:"issue_monitor_queue_result", operation:"push", issue_numbers:[1],
    error:"Queue change rejected: queue is unavailable" });
  assert.match(body.querySelector(".issue-queue-feedback").textContent, /Issue #1.*Queue change rejected: queue is unavailable/);
  assert.ok(body.querySelector('[data-queue-column="backlog"] [data-issue-number="1"]'));
  surface.applyIssueMonitorQueueResult({ kind:"issue_monitor_queue_result", operation:"push", issue_numbers:[1], error:null });
  assert.match(body.querySelector(".issue-queue-feedback").textContent, /Issue #1.*added to.*queue/i);
  assert.ok(body.querySelector('[data-queue-column="backlog"] [data-issue-number="1"]'), "the receipt does not invent membership");
  surface.applyIssueMonitorStatus({terminal_queue:[{number:1,queued_by:"operator"}]});
  assert.ok(body.querySelector('[data-queue-column="queued"] [data-issue-number="1"]'));
  assert.match(body.querySelector(".issue-queue-feedback").textContent, /added to.*queue/i, "projection updates retain the result");
  surface.applyIssueMonitorQueueResult({ kind:"issue_monitor_queue_result", operation:"remove", issue_numbers:[1], error:null });
  assert.match(body.querySelector(".issue-queue-feedback").textContent, /Issue #1.*removed from.*queue/i);
});

test("terminal queue broadcasts control membership, provenance and confirmed order", async (t) => {
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[knowledgeEntry(1,"queued",1),knowledgeEntry(2,"queued",2)],refresh_enabled:true});
  surface.applyIssueMonitorStatus({terminal_queue:[],terminal_queue_auto_refill:false});
  assert.equal(body.querySelectorAll('[data-queue-column="queued"] .knowledge-row').length,0);
  assert.match(body.querySelector('[data-queue-column="queued"]').textContent,/Nothing will launch until an issue is queued/);
  surface.applyIssueMonitorStatus({terminal_queue:[{number:2,queued_by:"auto-refill"},{number:1,queued_by:"operator"}]});
  const queued=()=>[...body.querySelectorAll('[data-queue-column="queued"] .knowledge-row')].map(row=>Number(row.dataset.issueNumber));
  assert.deepEqual(queued(),[2,1]);
  assert.match(body.querySelector('[data-queue-column="queued"]').textContent,/auto-refill/);
  const event=new window.Event("drop",{bubbles:true,cancelable:true});
  event.dataTransfer={getData:()=>"1"};
  body.querySelector('[data-queue-column="queued"] [data-issue-number="2"]').dispatchEvent(event);
  assert.deepEqual(sent.at(-1),{kind:"issue_monitor_queue_move",issue_number:1,position:0});
  assert.deepEqual(queued(),[2,1],"server confirmation controls order");
  surface.applyIssueMonitorStatus({terminal_queue:[{number:1,queued_by:"operator"},{number:2,queued_by:"auto-refill"}]});
  assert.deepEqual(queued(),[1,2]);
});

test("Issue #3165: dependency warnings update without changing queue order", async (t) => {
  const { body, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
    request_id: load.request_id, entries: [knowledgeEntry(42, "queued", 1), knowledgeEntry(43, "queued", 2)],
    refresh_enabled: true });
  surface.applyIssueMonitorStatus({ terminal_queue: [{ number: 42 }, { number: 43 }] });
  surface.applyIssueMonitorInbox([{ issue: { number: 42 }, state: "blocked_by_dependency",
    exclusion_reason: "Blocked by #44", dependency: { blocked_by: [{ number: 44 }], cycle: false, bundle_with: [] } }]);
  const row = () => body.querySelector('[data-queue-column="queued"] [data-issue-number="42"]');
  const assertOrder = () => assert.deepEqual([...body.querySelectorAll('[data-queue-column="queued"] .knowledge-row')]
    .map(item => Number(item.dataset.issueNumber)), [42, 43]);
  assert.ok(row());
  assert.equal(row().querySelector(".knowledge-row-badge").textContent, "Blocked by dependency");
  assert.equal(row().querySelector(".knowledge-row-badge").dataset.tone, "needs-input");
  assert.match(row().textContent, /Blocked by #44/);
  assert.doesNotMatch(row().textContent, /\(hold\)/);
  assertOrder();
  const warning = "Dependency cycle detected; cyclic dependencies ignored";
  surface.applyIssueMonitorInbox([{ issue: { number: 42 }, state: "blocked_by_dependency",
    exclusion_reason: `Blocked by #44; ${warning}`,
    dependency: { blocked_by: [{ number: 44 }], cycle: true, bundle_with: [] } }]);
  assert.match(row().textContent, /Blocked by #44; Dependency cycle detected; cyclic dependencies ignored/);
  assert.equal(row().querySelector(".knowledge-row-badge").textContent, "Blocked by dependency");
  assertOrder();
  surface.applyIssueMonitorInbox([{ issue: { number: 42 }, state: "queued", exclusion_reason: warning,
    dependency: { blocked_by: [], cycle: true, bundle_with: [] } }]);
  assert.equal(row().querySelector(".knowledge-row-badge").textContent, "Queued");
  assert.ok(row().textContent.includes(warning));
  assert.doesNotMatch(row().textContent, /Blocked by #44/);
  assertOrder();
  surface.applyIssueMonitorInbox([{ issue: { number: 42 }, state: "queued", exclusion_reason: null,
    dependency: { blocked_by: [], cycle: false, bundle_with: [] } }]);
  assert.doesNotMatch(row().textContent, /Dependency cycle|Blocked by #44/);
  assertOrder();
});

test("issues one agent works on together show each other", async (t) => {
  const { body, surface, load } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
    request_id: load.request_id, entries: [knowledgeEntry(42, "queued", 1), knowledgeEntry(43, "queued", 2)],
    refresh_enabled: true });
  surface.applyIssueMonitorStatus({ terminal_queue: [{ number: 42 }, { number: 43 }] });
  surface.applyIssueMonitorInbox([
    { issue: { number: 42 }, state: "queued", exclusion_reason: null,
      dependency: { blocked_by: [], cycle: false, bundle_with: [43, 44] } },
    { issue: { number: 43 }, state: "bundled_with", exclusion_reason: "Bundled with #42",
      start_waits: [{ code: "bundled_with", message: "Worked on together with #42.", blocked_by: [42] }],
      dependency: { blocked_by: [], cycle: false, bundle_with: [], bundled_with: 42 } }]);
  const row = (number) => body.querySelector(`[data-queue-column="queued"] [data-issue-number="${number}"]`);
  assert.match(row(42).textContent, /With #43, #44/);
  assert.equal(row(43).querySelector(".knowledge-row-badge").textContent, "Bundled");
  assert.match(row(43).textContent, /Worked on together with #42\./);
});

test("AC34 a proven local child moves a queued row to Active while retaining terminal queue operations", async (t) => {
  const { body, surface, load, sent, mod, setLiveAgents } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const cached = {kind:"knowledge_entries", id:"win-1", knowledge_kind:"issue", request_id:load.request_id,
    entries:[knowledgeEntry(5016,"queued",2), knowledgeEntry(2,"queued",3)], refresh_enabled:true};
  surface.applyKnowledgeReceiveEvent(cached);
  surface.applyIssueMonitorStatus({terminal_queue:[99,5016,2].map(number=>({number,queued_by:"operator"}))});
  const rows = phase => [...body.querySelectorAll(`[data-queue-column="${phase}"] .knowledge-row`)].map(row=>Number(row.dataset.issueNumber));
  assert.deepEqual(rows("queued"), [5016,2]);
  surface.applyIssueMonitorInbox([{issue:{number:5016},state:"launched"}]);
  const activeMember = { ...cached.entries[0], monitor_state:"launched" };
  assert.equal(mod.isIssueInTerminalQueue(activeMember), true);
  assert.equal(mod.issueQueueColumn(activeMember), 'queued', 'a launch reservation cannot prove a live child');
  setLiveAgents([{ issue_number: 5016 }]);
  surface.renderAllKnowledgeBridgeWindows();
  assert.deepEqual(rows("queued"), [2]);
  assert.deepEqual(rows("active"), [5016]);
  surface.applyKnowledgeReceiveEvent(cached);
  assert.deepEqual(rows("active"), [5016], 'a late cached response cannot undo the live launch');
  body.querySelector('[data-issue-number="2"] [data-action="move-up"]').click();
  assert.deepEqual(sent.at(-1), {kind:"issue_monitor_queue_move",issue_number:2,position:1},
    'move uses the full terminal queue including the active row and uncached predecessor');
});

test("Issue #4862 failed launches leave Active despite stale Work and show the current failure reason", async (t) => {
  const failures = [[42, "launch_failed", "Launch failed"], [43, "agent_failed", "Agent failed"]];
  const { body, surface, load } = await makeFixture({
    getActiveWorkProjection: () => ({ active_works: failures.map(([number]) => ({
      id: `work-${number}`, active_agents: 1,
    })) }),
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const cached = { kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue", request_id: load.request_id,
    entries: failures.map(([number]) => ({ ...knowledgeEntry(number, "launched"), related_work_refs: [{ id: `work-${number}` }] })),
    refresh_enabled: true };
  surface.applyKnowledgeReceiveEvent(cached);
  const inbox = failures.map(([number, state]) => ({ issue: { number }, state, launched_window_id: null,
    error_message: `Issue ${number}: successor has invalid lineage` }));
  surface.applyIssueMonitorInbox(inbox);
  surface.applyKnowledgeReceiveEvent(cached);
  for (const [number, state, badge] of failures) {
    const row = body.querySelector(`[data-queue-column="${state === "needs_human" ? "needs" : "error"}"] [data-issue-number="${number}"]`);
    assert.ok(row, "a failed launch with no window must not inherit stale Work activity");
    assert.equal(row.querySelector(".knowledge-row-badge").textContent, badge);
    assert.match(row.querySelector('[data-kind="reason"]').textContent, /successor has invalid lineage/);
    assert.match(row.querySelector('[data-key="recovery"]')?.textContent || "", /Close that work under Related Work, then return the issue to the queue/);
    assert.ok(row.querySelector('[data-action="requeue-issue"]'));
    assert.equal(body.querySelector(`[data-queue-column="active"] [data-issue-number="${number}"]`), null);
  }
  surface.applyIssueMonitorInbox(inbox.map(({ error_message, ...item }) => item));
  assert.equal(body.querySelector('[data-kind="reason"]'), null, "omitted failure reasons clear the previous diagnosis");
  surface.applyIssueMonitorInbox([{ issue: { number: 43 }, state: "needs_human",
    error_message: "autonomous launch attempts exhausted (3/3) with an unchanging failure: Launch timed out: no window was created within 120s" }]);
  const capped = body.querySelector('[data-queue-column="needs"] [data-issue-number="43"]');
  assert.ok(capped, "a capped launch failure must also ignore stale Work activity");
  assert.match(capped.querySelector('[data-key="recovery"]').textContent, /No agent window opened in time/);
  surface.applyIssueMonitorInbox([{ issue: { number: 43 }, state: "needs_human",
    error_message: "autonomous launch attempts exhausted (3/3) with an unchanging failure: successor work-43-next is duplicated; use workspace.close" }]);
  const unclassified = body.querySelector('[data-queue-column="needs"] [data-issue-number="43"]');
  assert.ok(unclassified, "an unclassified capped launch failure must also ignore stale Work activity");
  assert.equal(unclassified.querySelector('[data-key="recovery"]').textContent, "Fix the cause, then return the issue to the queue.");
});

test("Issue #4862 a live inbox stop replaces stale cached activity outside the terminal queue", async (t) => {
  const { body, surface, load } = await makeFixture({
    getActiveWorkProjection: () => ({ active_works: [{ id: "work-42", active_agents: 1 }] }),
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const cached = { kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue", request_id: load.request_id,
    entries: [{ ...knowledgeEntry(42, "launched"), related_work_refs: [{ id: "work-42" }] }], refresh_enabled: true };
  surface.applyKnowledgeReceiveEvent(cached);
  surface.applyIssueMonitorStatus({ terminal_queue: [] });
  surface.applyIssueMonitorInbox([{ issue: { number: 42 }, state: "needs_human", error_message: "stopped: PM chose to pause" }]);
  surface.applyKnowledgeReceiveEvent(cached);
  const held = body.querySelector('[data-queue-column="stopped"] [data-issue-number="42"]');
  assert.ok(held, "a stop outside the terminal queue still overrides stale Work activity");
  assert.equal(held.querySelector(".knowledge-row-badge").textContent, "Held");
  assert.equal(held.querySelector(".knowledge-row-badge").dataset.tone, "idle");
  assert.equal(held.querySelector('[data-key="reason"]').textContent, "PM chose to pause");
  assert.equal(held.querySelector('[data-key="recovery"]'), null);
  assert.equal(body.querySelector('[data-queue-column="active"] [data-issue-number="42"]'), null);
});

test("Issue #4862 an actual same-owner running pane outranks a stale failed inbox state", async (t) => {
  const pane = { id: "agent-42", session_id: "session-42", preset: "agent", agent_id: "codex", status: "running",
    placement: { kind: "issue_preview", issue_window_id: "win-1", issue_number: 42 } };
  const { body, surface, load, setLiveAgents } = await makeFixture({ getWorkspaceWindows: () => [pane] });
  setLiveAgents([{ window_id: pane.id, session_id: pane.session_id, issue_number: 42 }]);
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue", request_id: load.request_id,
    entries: [knowledgeEntry(42, "launched")], refresh_enabled: true });
  surface.applyIssueMonitorInbox([{ issue: { number: 42 }, state: "launch_failed", error_message: "old failed attempt" }]);
  const active = body.querySelector('[data-queue-column="active"] [data-issue-number="42"]');
  assert.ok(active, "a real running pane is stronger evidence than a stale failure");
  assert.equal(active.querySelector(".knowledge-row-badge").textContent, "Running");
  assert.equal(body.querySelector('[data-queue-column="backlog"] [data-issue-number="42"]'), null);
});

test("Issue #4862 a live pane wins over an earlier terminal preview", async (t) => {
  const terminal = { id: "old-agent", session_id: "old-session", preset: "agent", agent_id: "codex", status: "error",
    placement: { kind: "issue_preview", issue_window_id: "win-1", issue_number: 42 } };
  const live = { ...terminal, id: "live-agent", status: "running", linked_issue_number: 42 };
  const { body, surface, load, setLiveAgents } = await makeFixture({
    getWorkspaceWindows: () => [terminal, live],
    getActiveWorkProjection: () => ({ active_works: [{ id: "work-42", agents: [{ window_id: live.id }] }] }),
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue", request_id: load.request_id,
    entries: [{ ...knowledgeEntry(42, "launched"), related_work_refs: [{ id: "work-42" }] }], refresh_enabled: true });
  setLiveAgents([{ window_id: live.id, session_id: live.session_id, issue_number: 42 }]);
  for (const placement of [terminal.placement, { kind: "canvas" }]) {
    live.placement = placement;
    surface.applyIssueMonitorInbox([{ issue: { number: 42 }, state: "launch_failed", error_message: `old failed attempt: ${placement.kind}` }]);
    const active = body.querySelector('[data-queue-column="active"] [data-issue-number="42"]');
    assert.ok(active, `the live ${placement.kind} pane must outrank the earlier error preview`);
    assert.equal(active.querySelector(".knowledge-row-badge").textContent, "Running");
  }
});

test("queue drag uses terminal positions when a queued issue is not cached", async (t) => {
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[knowledgeEntry(1,"queued",2),knowledgeEntry(2,"queued",3)],refresh_enabled:true});
  surface.applyIssueMonitorStatus({terminal_queue:[99,1,2].map(number=>({number,queued_by:"operator"}))});
  const drop=new window.Event("drop",{bubbles:true,cancelable:true});
  drop.dataTransfer={getData:()=>"2"};
  body.querySelector('[data-queue-column="queued"] [data-issue-number="1"]').dispatchEvent(drop);
  assert.deepEqual(sent.at(-1),{kind:"issue_monitor_queue_move",issue_number:2,position:1});
});

test("queue row move preserves uncached predecessors and waits for server order", async (t) => {
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({kind:"knowledge_entries",id:"win-1",knowledge_kind:"issue",request_id:load.request_id,
    entries:[knowledgeEntry(1,"queued",2),knowledgeEntry(2,"queued",3)],refresh_enabled:true});
  surface.applyIssueMonitorStatus({terminal_queue:[99,1,2].map(number=>({number,queued_by:"operator"}))});
  body.querySelector('[data-issue-number="2"] [data-action="move-up"]').click();
  assert.deepEqual(sent.at(-1),{kind:"issue_monitor_queue_move",issue_number:2,position:1});
  assert.equal(body.querySelector('[data-queue-column="queued"] .knowledge-row').dataset.issueNumber,"1");
  const firstVisibleUp=body.querySelector('[data-issue-number="1"] [data-action="move-up"]');
  assert.equal(firstVisibleUp.disabled,false,"uncached predecessor remains reachable");
  firstVisibleUp.click();
  assert.deepEqual(sent.at(-1),{kind:"issue_monitor_queue_move",issue_number:1,position:0});
});

test("Issue refresh preserves the Other disclosure node during user interaction", async (t) => {
  const { body, surface } = await makeFixture({
    renderOtherWork(parent) {
      if (!parent.querySelector(".issue-other-group")) {
        const other = parent.ownerDocument.createElement("details");
        other.className = "issue-other-group";
        parent.appendChild(other);
      }
    },
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const other = body.querySelector(".issue-other-group");
  other.setAttribute("open", "");
  surface.renderKnowledgeBridge("win-1");
  assert.ok(body.querySelector(".issue-other-group") === other,
    "Other disclosure identity survives refresh");
  assert.equal(other.hasAttribute("open"), true);
  assert.ok(body.querySelector(".knowledge-list").lastElementChild === other);
});


test("queue priority displays canonical reasons and observed assignment without inventing an actor", async (t) => {
  const { body, surface, load, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
    request_id: load.request_id, entries: [1, 2, 3].map(number => knowledgeEntry(number, "queued", number)), refresh_enabled: true });
  surface.applyIssueMonitorStatus({ terminal_queue: [
    { number: 1, queued_by: "urgent", priority: "urgent", priority_reason: "urgent", assigned_by: "alice", assigned_at: "2026-10-03T01:00:00Z" },
    { number: 2, priority: "normal", priority_reason: "normal_order" },
    { number: 3, priority: "normal", priority_reason: "pm_demoted", assigned_by: "pm-session", assigned_at: "2026-10-03T02:00:00Z" },
  ] });
  for (const [number, label] of [[1, "Urgent"], [2, undefined], [3, "Normal · PM demoted"]]) {
    const row = body.querySelector(`[data-issue-number="${number}"]`);
    assert.equal(row.querySelector('[data-key="queue-priority"]')?.textContent, label);
    assert.equal(row.querySelector('[data-key="queue"]')?.textContent, `Queue ${number}${number === 1 ? " · urgent" : ""}`);
  }
  for (const [number, actor, time] of [[1, "alice", "2026-10-03T01:00:00Z"], [2, "Unknown", "Not observed"]]) {
    body.querySelector(`[data-issue-number="${number}"] .knowledge-row-select`).click();
    const request = sent.findLast(message => message.kind === "select_knowledge_bridge_entry");
    surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue", request_id: request.request_id,
      detail: { number, title: `Issue ${number}`, state: "open", labels: [], sections: [], related_works: [] } });
    if (number === 1) assert.equal(body.querySelector(".issue-detail-provenance").textContent, "Queued by: Urgent label");
    assert.equal(body.querySelector(".issue-detail-priority-assignment").textContent, `Priority assigned by: ${actor} · Assigned at: ${time}`);
  }
});

test("Issue #4783: Related Work closes only an exact backend-approved child Work", async (t) => {
  const projection = { active_works: [{ id: "workspace-1", branch: "work/one",
    manual_close_allowed: true,
    works: [
      { id: "orphan-work", lifecycle_state: "paused", manual_close_allowed: true },
      { id: "live-work", lifecycle_state: "active", manual_close_allowed: false,
        close_blocked_reason: "live_agent" },
    ],
  }] };
  const { body, surface, load, sent } = await makeFixture({
    getActiveWorkProjection: () => projection,
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
    request_id: load.request_id, entries: [knowledgeEntry(1, "launched")], refresh_enabled: true });
  body.querySelector('.knowledge-row-select').click();
  const request = sent.findLast(message => message.kind === "select_knowledge_bridge_entry");
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue",
    request_id: request.request_id, detail: { number: 1, title: "Issue 1", state: "open",
      labels: [], sections: [], related_works: ["orphan-work", "live-work", "unmatched-work"].map(id => ({
        id, title: id, branch: "work/one", status_category: "idle", agents: [],
      })) } });

  const cards = [...body.querySelectorAll(".knowledge-related-work")];
  assert.equal(cards.length, 3, "restored Work remains visible without an agent");
  const buttons = card => [...card.querySelectorAll(".workspace-detail-work-actions button")];
  assert.deepEqual(buttons(cards[0]).map(button => button.textContent), ["Done", "Discard"]);
  buttons(cards[0])[0].click();
  buttons(cards[0])[1].click();
  assert.deepEqual(sent.filter(message => message.kind === "close_work"), [
    { kind: "close_work", work_id: "orphan-work", close_kind: "done" },
    { kind: "close_work", work_id: "orphan-work", close_kind: "discarded" },
  ]);
  assert.equal(buttons(cards[1]).length, 2);
  for (const button of buttons(cards[1])) {
    assert.ok(button.disabled);
    assert.equal(button.title, "live_agent");
  }
  assert.equal(buttons(cards[2]).length, 0, "branch equality must not supply close authority");
});
