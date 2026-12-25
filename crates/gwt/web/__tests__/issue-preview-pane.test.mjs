// SPEC-3671 P3 — the Issue window's read-only agent preview pane.
//
// The pane mirrors the agent working on the selected Issue. It attaches no input
// path (FR-008), shows exactly one terminal at a time (FR-009), offers Windowize as
// its only control (FR-010), and never opens a canvas window when the agent errors
// or waits for a human ruling (FR-011).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseHTML } from "linkedom";
import { createAgentActivityModel } from "../agent-activity-model.js";

const here = dirname(fileURLToPath(import.meta.url));
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");

const importSurfaceModule = () => import("../knowledge-kanban-surface.js");

function knowledgeEntry(number) {
  return {
    number,
    title: `Issue ${number}`,
    state: "open",
    meta: "",
    labels: [],
    linked_branch_count: 0,
    related_work_count: 0,
    related_session_count: 0,
    match_score: null,
    phase: null,
    has_unknown_phase: false,
    is_spec: false,
    monitor_state: "launched",
    queue_position: null,
    exclusion_reason: null,
  };
}

function createNode(document, tagName, className, text) {
  const node = document.createElement(tagName);
  if (className) node.className = className;
  if (text !== undefined && text !== null) node.textContent = String(text);
  return node;
}

function previewWindow(id, issueNumber, overrides = {}) {
  return {
    id,
    session_id: `session-${id}`,
    preset: "agent",
    title: `Agent ${id}`,
    agent_id: "codex",
    status: "running",
    placement: {
      kind: "issue_preview",
      issue_window_id: "win-1",
      issue_number: issueNumber,
    },
    ...overrides,
  };
}

async function makeFixture({ workspaceWindows = [] } = {}) {
  const mod = await importSurfaceModule();
  const { document, window } = parseHTML(
    "<!doctype html><html><head></head><body></body></html>",
  );
  globalThis.document = document;
  globalThis.window = window;
  const body = document.createElement("div");
  document.body.appendChild(body);
  const issueWindow = { id: "win-1", preset: "issue" };
  const sent = [];
  const terminalMounts = [];
  const windowized = [];
  const stateSince = new Map();
  let windows = [issueWindow, ...workspaceWindows];
  let monitorOpen = false;
  const activity = createAgentActivityModel("fixture");
  activity.applyAgentActivitySnapshot({ project_key: "fixture", host_id: "host", observed_at: new Date().toISOString(),
    agents: workspaceWindows.map(target => ({ window_id: target.id, session_id: target.session_id ?? `session-${target.id}`,
      runtime_incarnation: 1, issue_number: target.placement?.issue_number, is_pm: false })) });
  const surface = mod.createKnowledgeKanbanSurface({
    agentActivityModel: activity.model,
    scheduleFrame: run => { run(); return () => {}; },
    send: (message) => sent.push(message),
    sendKnowledgeSemanticSearchNow: (message) => {
      sent.push(message);
      return true;
    },
    createNode: (...args) => createNode(document, ...args),
    createKnowledgeMarkdownBody: () => document.createElement("div"),
    windowMap: new Map([[issueWindow.id, body]]),
    workspaceWindowById: (id) => windows.find((entry) => entry.id === id) || null,
    getWorkspaceWindows: () => windows,
    pendingIndexOpenTargetsByPreset: new Map(),
    knowledgeKindForPreset: () => "issue",
    focusWindowLocally() {},
    sendWindowFocus() {},
    focusOrSpawnPreset() {},
    openIssueLaunchWizard() {},
    launchPending: {},
    isAgentsSurfaceMounted: () => monitorOpen,
    createTerminalRuntime: (id, root, options) => {
      terminalMounts.push({ id, root, options });
      return { id };
    },
    windowDisplayTitle: (windowData) => windowData?.title || windowData?.id,
    windowRoleBadgeLabel: (windowData) => windowData?.agent_id || "Agent",
    windowizeIssuePreviewWindow: (id) => windowized.push(id),
    // Issue #3884: the Issue row status row reads the live activity line and
    // the moment the runtime state was last observed to change.
    windowActivityDetail: (windowData) => windowData?.dynamic_title_detail || "",
    windowRuntimeStateSince: (id) => stateSince.get(id) ?? null,
  });
  surface.mountKnowledgeWindow(issueWindow, body);
  const load = sent.find((message) => message.kind === "load_knowledge_bridge");
  assert.ok(load, "Issue surface requests its cache-backed rows");
  return {
    body,
    document,
    load,
    mod,
    sent,
    surface,
    terminalMounts,
    window,
    windowized,
    stateSince,
    setMonitorOpen: (open) => { monitorOpen = open; surface.renderKnowledgeBridge("win-1"); },
    setWindows: (next) => {
      windows = [issueWindow, ...next];
    },
  };
}

function applyEntries(surface, load, entries, selectedNumber) {
  surface.applyKnowledgeReceiveEvent({
    kind: "knowledge_entries",
    id: "win-1",
    knowledge_kind: "issue",
    request_id: load.request_id,
    entries,
    selected_number: selectedNumber,
    empty_message: "",
    refresh_enabled: true,
  });
  if (selectedNumber != null) surface.requestKnowledgeDetail("win-1", "issue", selectedNumber);
}

test("issuePreviewWindowsForIssue binds previews to their host Issue window", async () => {
  const { issuePreviewWindowsForIssue } = await importSurfaceModule();
  const mine = previewWindow("agent-1", 3671);
  const otherIssue = previewWindow("agent-2", 3672);
  const otherHost = previewWindow("agent-3", 3671, {
    placement: {
      kind: "issue_preview",
      issue_window_id: "win-2",
      issue_number: 3671,
    },
  });
  const orphan = previewWindow("agent-4", 3671, {
    placement: {
      kind: "issue_preview",
      issue_window_id: "win-gone",
      issue_number: 3671,
    },
  });
  const canvasAgent = {
    id: "agent-5",
    preset: "agent",
    placement: { kind: "canvas" },
  };
  const windows = [
    { id: "win-1", preset: "issue" },
    { id: "win-2", preset: "issue" },
    mine,
    otherIssue,
    otherHost,
    orphan,
    canvasAgent,
  ];

  assert.deepEqual(
    issuePreviewWindowsForIssue(windows, "win-1", 3671).map((entry) => entry.id),
    ["agent-1", "agent-4"],
    "the host's own previews plus orphans whose host window is gone",
  );
  assert.deepEqual(
    issuePreviewWindowsForIssue(windows, "win-2", 3671).map((entry) => entry.id),
    ["agent-3", "agent-4"],
  );
  assert.deepEqual(issuePreviewWindowsForIssue(windows, "win-1", null), []);
  assert.deepEqual(issuePreviewWindowsForIssue(windows, "win-1", 9999), []);
});

test("AC34 census filtering preserves an existing preview host before adopting its orphan", async t => {
  const agent = previewWindow("agent-other-host", 3671, {
    placement: { kind: "issue_preview", issue_window_id: "win-2", issue_number: 3671 },
  });
  const fixture = await makeFixture({ workspaceWindows: [{ id: "win-2", preset: "issue" }, agent] });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], 3671);
  fixture.body.querySelector('[data-issue-detail-view="output"]').click();
  assert.ok(!fixture.body.querySelector(".issue-preview"),
    "a proven agent still belongs to its existing Issue host");
  fixture.setWindows([agent]);
  fixture.surface.renderKnowledgeBridge("win-1");
  assert.equal(fixture.body.querySelector(".issue-preview")?.dataset.windowId, agent.id,
    "removing its host lets this Issue window adopt the same proven agent");
});

test("Issue #5321: selection opens preview, close restores full width and selecting reopens", async (t) => {
  const fixture = await makeFixture({ workspaceWindows: [previewWindow("agent-1", 3671)] });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], null);
  const root = fixture.body.querySelector(".issue-bridge-root");
  assert.equal(root.dataset.previewHidden, "true");
  fixture.body.querySelector('[data-issue-number="3671"] .knowledge-row-select').click();
  assert.equal(root.dataset.previewHidden, "false");
  assert.ok(!fixture.body.querySelector(".issue-preview"));
  fixture.body.querySelector('[data-issue-detail-view="output"]').click();
  assert.equal(fixture.body.querySelectorAll(".issue-preview").length, 1);
  fixture.body.querySelector('[data-action="toggle-issue-preview"]').click();
  assert.ok(!fixture.body.querySelector(".issue-preview"));
  fixture.surface.renderKnowledgeBridge("win-1");
  assert.equal(fixture.body.querySelector(".issue-bridge-root").dataset.previewHidden, "true");
  fixture.body.querySelector('[data-issue-number="3671"] .knowledge-row-select').click();
  assert.equal(fixture.body.querySelectorAll(".issue-preview").length, 1);
  fixture.body.querySelector('[data-issue-detail-view="issue"]').click();
  assert.ok(!fixture.body.querySelector(".issue-preview"));
});

test("Issue #5396: list reloads and identical details retain the preview DOM", async (t) => {
  const fixture = await makeFixture();
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  const entry = knowledgeEntry(5396);
  applyEntries(fixture.surface, fixture.load, [entry], null);
  assert.equal(fixture.sent.filter(message => message.kind === "select_knowledge_bridge_entry").length, 0);
  fixture.surface.requestKnowledgeDetail("win-1", "issue", entry.number);
  const request = fixture.sent.at(-1);
  const completion = {
    kind: "knowledge_detail", id: request.id, knowledge_kind: "issue",
    request_id: request.request_id,
    detail: { ...entry, sections: [{ title: "Description", body: "Original body" }], related_works: [] },
  };
  fixture.surface.applyKnowledgeReceiveEvent(completion);
  const pane = fixture.body.querySelector(".knowledge-detail-pane");
  const title = pane.querySelector(".knowledge-detail-title");
  const section = pane.querySelector(".knowledge-section");
  section.open = false;
  let replacements = 0;
  let previousTitle = title;
  for (let index = 0; index < 20; index++) {
    fixture.surface.applyKnowledgeReceiveEvent({
      kind: "knowledge_entries", id: fixture.load.id, knowledge_kind: "issue",
      request_id: fixture.load.request_id, entries: [entry], selected_number: entry.number,
      refresh_enabled: true,
    });
    if (pane.querySelector(".knowledge-detail-title") !== previousTitle) replacements++;
    previousTitle = pane.querySelector(".knowledge-detail-title");
    fixture.surface.applyKnowledgeReceiveEvent(JSON.parse(JSON.stringify(completion)));
    if (pane.querySelector(".knowledge-detail-title") !== previousTitle) replacements++;
    previousTitle = pane.querySelector(".knowledge-detail-title");
  }
  t.diagnostic(JSON.stringify({ replies: 40, previewReplacements: replacements }));
  assert.ok(pane.querySelector(".knowledge-detail-title") === title, "unchanged preview retains its DOM");
  assert.ok(pane.querySelector(".knowledge-section") === section);
  assert.equal(section.open, false, "native disclosure state survives list/detail replays");
  fixture.surface.applyKnowledgeReceiveEvent({ ...completion,
    detail: { ...completion.detail, sections: [{ title: "Description", body: "Changed body" }] },
  });
  assert.match(pane.querySelector(".knowledge-section-body").textContent, /Changed body/, "changed content still renders");
  assert.equal(section.open, false, "and it stays folded, as the person left it");
  const error = { kind: "knowledge_error", id: request.id, knowledge_kind: "issue",
    request_id: request.request_id, message: "Detail unavailable" };
  fixture.surface.applyKnowledgeReceiveEvent(error);
  const noticeCount = pane.querySelectorAll(".knowledge-notification-badge").length;
  assert.equal(noticeCount, 1);
  fixture.surface.applyKnowledgeReceiveEvent(error);
  assert.equal(pane.querySelectorAll(".knowledge-notification-badge").length, noticeCount,
    "retained panes must not append duplicate detail error notices");
});

// FR-007 / FR-008.
test("selecting an Issue mirrors its agent read-only in the right pane", async (t) => {
  const fixture = await makeFixture({ workspaceWindows: [previewWindow("agent-1", 3671)] });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], 3671);

  fixture.body.querySelector('[data-issue-detail-view="output"]').click();
  const preview = fixture.body.querySelector(".issue-preview");
  assert.ok(preview, "the selected Issue's agent is mirrored in the detail pane");
  assert.equal(preview.dataset.windowId, "agent-1");
  assert.equal(preview.querySelector(".issue-preview-title").textContent, "Agent agent-1");
  assert.equal(preview.querySelector(".issue-preview-meta").textContent, "codex");

  assert.equal(fixture.terminalMounts.length, 1);
  assert.equal(fixture.terminalMounts[0].id, "agent-1");
  assert.deepEqual(
    fixture.terminalMounts[0].options,
    { readOnly: true },
    "FR-008: the mirror mounts read-only so no input path is attached",
  );
  assert.equal(
    fixture.terminalMounts[0].root,
    preview.querySelector(".issue-preview-terminal .terminal-root"),
  );
});

// FR-009.
test("only one agent terminal is mirrored at a time", async (t) => {
  const fixture = await makeFixture({
    workspaceWindows: [
      previewWindow("agent-1", 3671),
      previewWindow("agent-2", 3672),
      previewWindow("agent-3", 3673),
    ],
  });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(
    fixture.surface,
    fixture.load,
    [knowledgeEntry(3671), knowledgeEntry(3672), knowledgeEntry(3673)],
    3671,
  );

  fixture.body.querySelector('[data-issue-detail-view="output"]').click();
  assert.equal(fixture.body.querySelectorAll(".issue-preview").length, 1);
  assert.equal(fixture.body.querySelector(".issue-preview").dataset.windowId, "agent-1");

  fixture.body.querySelector('[data-issue-number="3672"]').click();

  assert.equal(
    fixture.body.querySelectorAll(".issue-preview").length,
    1,
    "switching selection replaces the mirror instead of stacking terminals",
  );
  assert.equal(fixture.body.querySelector(".issue-preview").dataset.windowId, "agent-2");
  assert.deepEqual(
    fixture.terminalMounts.map((mount) => mount.id),
    ["agent-1", "agent-2"],
  );
});

// FR-010.
test("Windowize hands the mirrored agent back to the canvas", async (t) => {
  const fixture = await makeFixture({ workspaceWindows: [previewWindow("agent-1", 3671)] });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], 3671);

  fixture.body.querySelector('[data-issue-detail-view="output"]').click();
  const windowize = fixture.body.querySelector('.issue-preview [data-action="windowize-issue-preview"]');
  assert.ok(windowize, "the mirror offers a Windowize control");
  windowize.click();

  assert.deepEqual(fixture.windowized, ["agent-1"]);
  // The Canvas response can arrive before Work projection reports its agent.
  fixture.setWindows([previewWindow("agent-1", 3671, {
    placement: { kind: "canvas" }, linked_issue_number: 3671,
  })]);
  fixture.surface.renderKnowledgeBridge("win-1");
  const detail = fixture.body.querySelector(".knowledge-detail-pane");
  assert.match(detail.querySelector(".issue-preview-empty")?.textContent || "", /Shown in Monitor/);
  assert.ok(detail.querySelector('[data-action="focus-surface-window"]'));
  assert.equal(detail.querySelectorAll(".terminal-root").length, 0);
});

// FR-011.
test("an errored or waiting agent is badged, never auto-opened on the canvas", async (t) => {
  for (const [status, label, tone] of [
    ["error", "Error", "blocked"],
    ["waiting", "Needs input", "needs-input"],
  ]) {
    const fixture = await makeFixture({
      workspaceWindows: [previewWindow("agent-1", 3671, { status })],
    });
    t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
    applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], 3671);

    fixture.body.querySelector('[data-issue-detail-view="output"]').click();
    const badge = fixture.body.querySelector(".issue-preview .knowledge-monitor-chip");
    assert.equal(badge.textContent, label);
    assert.equal(badge.dataset.tone, tone);
    assert.equal(badge.dataset.status, status);
    assert.deepEqual(
      fixture.windowized,
      [],
      "an unhealthy agent must not be pushed onto the canvas on its own",
    );
    assert.equal(
      fixture.sent.some((message) => message.kind === "undock_agent_window"),
      false,
    );
  }
});

test("no preview pane is rendered when the Issue has no auto-launched agent", async (t) => {
  const fixture = await makeFixture();
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], 3671);

  assert.ok(!fixture.body.querySelector(".issue-preview"));
  assert.equal(fixture.terminalMounts.length, 0);
});

// FR-008 wiring contract: the shared terminal runtime must honour readOnly on every
// input path, and app.js must pass it through from the Issue surface.
test("app.js wires the read-only mirror and the Windowize handoff", () => {
  assert.match(
    appSource,
    /createTerminalRuntime:\s*\(id,\s*terminalRoot,\s*options\)\s*=>\s*\n?\s*createTerminalRuntime\(id,\s*terminalRoot,\s*\{ \.\.\.options, readOnly: Boolean\(worksHost\) \|\| options\?\.readOnly \}\)/,
    "the Issue surface receives the shared terminal runtime factory",
  );
  assert.match(
    appSource,
    /windowizeIssuePreviewWindow:\s*\(id\)\s*=>\s*\{[\s\S]*undockAgentWindowMessage\(/,
    "Windowize reuses the undock_agent_window transition",
  );

  const createRuntime = extractFunctionBody(appSource, "createTerminalRuntime");
  assert.match(
    createRuntime,
    /terminalMap\.get\(windowId\)\?\.readOnly === true[\s\S]*return;/,
    "onData must drop input for a read-only mirror",
  );
  assert.match(createRuntime, /\{ readOnly: options\.readOnly === true \}/);

  const bindings = extractFunctionBody(appSource, "attachTerminalContainerBindings");
  for (const installer of [
    "installTerminalImagePasteHandlers",
    "installTerminalFileDropHandlers",
    "installTerminalContextMenuHandlers",
  ]) {
    assert.match(
      bindings,
      new RegExp(`readOnly\\s*\\n?\\s*\\?\\s*noopCleanup\\s*\\n?\\s*:\\s*${installer}`),
      `${installer} must not be attached for a read-only mirror`,
    );
  }
  assert.match(
    bindings,
    /if \(readOnly \|\| terminalMap\.get\(windowId\)\?\.isReady !== true\)/,
    "wheel-driven PTY writes must be suppressed for a read-only mirror",
  );
});

function extractFunctionBody(source, name) {
  const start = source.indexOf(`function ${name}(`);
  assert.notEqual(start, -1, `expected function ${name} in app.js`);
  const paramsOpen = source.indexOf("(", start);
  let parenDepth = 0;
  let paramsClose = -1;
  for (let i = paramsOpen; i < source.length; i += 1) {
    const char = source[i];
    if (char === "(") parenDepth += 1;
    if (char === ")") {
      parenDepth -= 1;
      if (parenDepth === 0) {
        paramsClose = i;
        break;
      }
    }
  }
  assert.notEqual(paramsClose, -1, `expected function ${name} parameters`);
  const open = source.indexOf("{", paramsClose);
  let depth = 0;
  for (let i = open; i < source.length; i += 1) {
    const char = source[i];
    if (char === "{") depth += 1;
    if (char === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(open + 1, i);
    }
  }
  assert.fail(`expected function ${name} body`);
}

// Issue #3884 AC-6 (PM ruling 2026-09-02): every launched Issue row carries a
// read-only status row — agent name, state, last activity line, elapsed time —
// whether or not the row is selected. It mounts no terminal; the interactive
// terminal is SPEC #3885's concern.
test("Issue #3884: every launched Issue row shows a read-only agent status row without selection", async (t) => {
  const fixture = await makeFixture({
    workspaceWindows: [
      previewWindow("agent-1", 3671, { dynamic_title_detail: "Running cargo test" }),
      previewWindow("agent-2", 3672, { status: "waiting" }),
    ],
  });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  fixture.stateSince.set("agent-1", Date.now() - 7 * 60 * 1000);
  applyEntries(
    fixture.surface,
    fixture.load,
    [knowledgeEntry(3671), knowledgeEntry(3672), knowledgeEntry(3673)],
    null,
  );

  const rows = [...fixture.body.querySelectorAll(".issue-agent-status")];
  assert.deepEqual(
    rows.map((row) => row.dataset.windowId),
    ["agent-2", "agent-1"],
    "the agent that waits for input comes first; one status row per running agent, none for the Issue without an agent",
  );
  for (const row of rows) {
    const issueRow = row.closest(".knowledge-row");
    assert.ok(issueRow, "the status row lives inside its Issue row");
    assert.equal(issueRow.dataset.issueNumber, row.dataset.agentIssue);
    assert.equal(row.dataset.issueNumber, undefined, "the status row never aliases the row's id");
    assert.equal(row.closest(".knowledge-row-select"), null, "outside the select button");
    assert.equal(row.querySelector(".terminal-root"), null, "a status row mounts no terminal");
  }
  assert.equal(fixture.terminalMounts.length, 0, "no terminal is mounted while nothing is selected");

  const first = rows[1];
  assert.equal(first.querySelector(".issue-agent-status-title").textContent, "Agent agent-1");
  assert.equal(first.querySelector(".issue-agent-status-meta").textContent, "codex");
  // SPEC #3885 AC-5: the agent state is the Issue row's single primary badge;
  // the status row itself carries no second badge.
  assert.equal(first.querySelector(".knowledge-monitor-chip"), null);
  const badge = first.closest(".knowledge-row").querySelector(".knowledge-row-badge");
  assert.equal(badge.textContent, "Running");
  assert.equal(badge.dataset.tone, "active");
  assert.equal(first.querySelector(".issue-agent-status-elapsed").textContent, "7m");

  const second = rows[0];
  assert.equal(
    second.closest(".knowledge-row").querySelector(".knowledge-row-badge").textContent,
    "Needs input",
  );
  assert.equal(
    second.querySelector(".issue-agent-status-elapsed").textContent,
    "",
    "elapsed is blank until a state change has been observed",
  );
  assert.doesNotMatch(first.textContent, /preview/i, "UI copy never says preview");

  const windowize = first.querySelector('[data-action="windowize-issue-preview"]');
  assert.ok(windowize, "the status row offers Windowize as its hand-off");
  windowize.click();
  assert.deepEqual(fixture.windowized, ["agent-1"]);
});

test("Issue #3884: clicking the status row is not a selection gesture, selecting keeps it", async (t) => {
  const fixture = await makeFixture({ workspaceWindows: [previewWindow("agent-1", 3671)] });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], null);

  fixture.body
    .querySelector(".issue-agent-status-title")
    .dispatchEvent(new fixture.window.Event("click", { bubbles: true }));
  assert.equal(
    fixture.sent.some((message) => message.kind === "select_knowledge_bridge_entry"),
    false,
  );

  fixture.body.querySelector('[data-issue-number="3671"] .knowledge-row-select').click();
  assert.equal(
    fixture.sent.filter((message) => message.kind === "select_knowledge_bridge_entry").length,
    1,
  );
  assert.equal(fixture.body.querySelectorAll(".issue-agent-status").length, 1);
  fixture.body.querySelector('[data-issue-detail-view="output"]').click();
  // FR-007 still holds: the selected Issue's agent is mirrored read-only.
  assert.equal(fixture.body.querySelectorAll(".issue-preview").length, 1);
  assert.deepEqual(fixture.terminalMounts[0].options, { readOnly: true });
});

test("Issue #3884: formatAgentElapsed renders compact durations", async () => {
  const { formatAgentElapsed } = await importSurfaceModule();
  assert.equal(formatAgentElapsed(null), "");
  assert.equal(formatAgentElapsed(-5), "");
  assert.equal(formatAgentElapsed(20 * 1000), "<1m");
  assert.equal(formatAgentElapsed(7 * 60 * 1000), "7m");
  assert.equal(formatAgentElapsed(65 * 60 * 1000), "1h 05m");
  assert.equal(formatAgentElapsed(26 * 60 * 60 * 1000), "1d 2h");
});

test("queue output explains queued and completed issues without agents", async (t) => {
  const fixture = await makeFixture();
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  const state = fixture.surface.ensureKnowledgeBridgeState("win-1", "issue");
  for (const [extra, reason] of [
    [{ queue_position: 1, monitor_state: null }, "Waiting in queue. No agent has started."],
    [{ state: "closed", monitor_state: "released" }, "This issue is completed. No agent is running."],
  ]) {
    state.entries = [{ ...knowledgeEntry(3671), ...extra }];
    state.selectedNumber = 3671;
    state.issueDetailView = "output";
    fixture.surface.requestKnowledgeDetail("win-1", "issue", 3671);
    assert.equal(fixture.body.querySelector(".issue-preview-empty")?.textContent, reason);
  }
});

test("the hidden preview gives the Issues list the full width", () => {
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  assert.match(css, /\[data-preview-hidden="true"\] \.issue-list-shell\s*\{[^}]*grid-template-columns:\s*minmax\(0, 1fr\)/);
});

test("the preview takes the terminal back once the Monitor that borrowed it is closed", async t => {
  const { body, load, surface, terminalMounts, setMonitorOpen } = await makeFixture({ workspaceWindows: [previewWindow("agent-1", 3671)] });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(surface, load, [knowledgeEntry(3671)], 3671);
  body.querySelector('[data-issue-detail-view="output"]').click();
  assert.equal(terminalMounts.length, 1);
  setMonitorOpen(true);
  surface.renderKnowledgeBridge("win-1");
  assert.equal(terminalMounts.length, 1, "an open Monitor keeps the terminal");
  setMonitorOpen(false);
  assert.equal(terminalMounts.length, 2);
  assert.equal(terminalMounts[1].root, body.querySelector(".issue-preview .terminal-root"));
  surface.renderKnowledgeBridge("win-1");
  assert.equal(terminalMounts.length, 2, "and it is not taken again on every update");
});

test("a first load that takes long says so in the list", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  t.mock.timers.tick(5_000);
  assert.match(body.querySelector('.knowledge-empty[role="status"]').textContent, /taking longer than usual/);
});
