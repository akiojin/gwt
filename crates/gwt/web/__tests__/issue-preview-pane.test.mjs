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
import { withStandings } from "./task-standings.mjs";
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
  const screens = new Map();
  const windowized = [];
  const stateSince = new Map();
  let windows = [issueWindow, ...workspaceWindows];
  const activity = createAgentActivityModel("fixture");
  activity.applyAgentActivitySnapshot({ project_key: "fixture", host_id: "host", observed_at: new Date().toISOString(),
    agents: workspaceWindows.map(target => ({ window_id: target.id, session_id: target.session_id ?? `session-${target.id}`,
      runtime_incarnation: 1, issue_number: target.placement?.issue_number, is_pm: false })) });
  const surface = withStandings(mod.createKnowledgeKanbanSurface({
    agentActivityModel: activity.model,
    scheduleFrame: run => { run(); return () => {}; },
    send: (message) => sent.push(message),
    sendKnowledgeSemanticSearchNow: (message) => {
      sent.push(message);
      return true;
    },
    windowMap: new Map([[issueWindow.id, body]]),
    workspaceWindowById: (id) => windows.find((entry) => entry.id === id) || null,
    getWorkspaceWindows: () => windows,
    pendingIndexOpenTargetsByPreset: new Map(),
    knowledgeKindForPreset: () => "issue",
    focusWindowLocally() {},
    sendWindowFocus() {},
    focusOrSpawnPreset() {},
    startByHand() {},
    launchPending: {},
    createTerminalRuntime: (id, root, options) => {
      terminalMounts.push({ id, root, options });
      if (!screens.has(id)) screens.set(id, document.createElement("div"));
      root.appendChild(screens.get(id));
      return { id };
    },
    windowDisplayTitle: (windowData) => windowData?.title || windowData?.id,
    windowRoleBadgeLabel: (windowData) => windowData?.agent_id || "Agent",
    windowizeIssuePreviewWindow: (id) => windowized.push(id),
    // Issue #3884: the Issue row status row reads the live activity line and
    // the moment the runtime state was last observed to change.
    windowActivityDetail: (windowData) => windowData?.dynamic_title_detail || "",
    windowRuntimeStateSince: (id) => stateSince.get(id) ?? null,
  }), number => ({ agents: (activity.model.read().byIssue[number] ?? [])
    .map(agent => workspaceWindows.find(item => item.id === agent.window_id)?.status ?? "running") }), [activity.model]);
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
  const openWindow = () => fixture.body.querySelector('.knowledge-detail-pane [data-action="open-window"]');
  assert.ok(!openWindow(),
    "a proven agent still belongs to its existing Issue host");
  fixture.setWindows([agent]);
  fixture.surface.renderKnowledgeBridge("win-1");
  openWindow().click();
  assert.deepEqual(fixture.windowized, [agent.id],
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
  fixture.body.querySelector('[data-action="close-issue-preview"]').click();
  fixture.surface.renderKnowledgeBridge("win-1");
  assert.equal(fixture.body.querySelector(".issue-bridge-root").dataset.previewHidden, "true");
  fixture.body.querySelector('[data-issue-number="3671"] .knowledge-row-select').click();
  assert.equal(root.dataset.previewHidden, "false");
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

// issue-window-sole-work-surface FR-068: the terminal has one place.
test("the page of an Issue holds no terminal of its own", async (t) => {
  const fixture = await makeFixture({ workspaceWindows: [previewWindow("agent-1", 3671)] });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], 3671);
  const detail = fixture.body.querySelector(".knowledge-detail-pane");
  assert.equal(detail.querySelectorAll(".terminal-root").length, 0);
  assert.equal(fixture.terminalMounts.length, 0);
  assert.doesNotMatch(detail.querySelector(".issue-detail-tabs").textContent, /Output/);
});

// FR-010.
test("Open window hands the agent over, and then shows where it is", async (t) => {
  const fixture = await makeFixture({ workspaceWindows: [previewWindow("agent-1", 3671)] });
  t.after(() => fixture.surface.clearKnowledgeBridgeState("win-1"));
  applyEntries(fixture.surface, fixture.load, [knowledgeEntry(3671)], 3671);
  const openWindow = () => fixture.body.querySelector('.knowledge-detail-pane [data-action="open-window"]');
  openWindow().click();
  assert.deepEqual(fixture.windowized, ["agent-1"]);
  // The Canvas response can arrive before Work projection reports its agent.
  fixture.setWindows([previewWindow("agent-1", 3671, {
    placement: { kind: "canvas" }, linked_issue_number: 3671,
  })]);
  fixture.surface.renderKnowledgeBridge("win-1");
  openWindow().click();
  assert.deepEqual(fixture.windowized, ["agent-1"], "it is shown where it is, not opened again");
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

    const badge = fixture.body.querySelector(".knowledge-detail-pane .issue-detail-status .knowledge-row-badge");
    assert.equal(badge.textContent, label);
    assert.equal(badge.dataset.tone, tone);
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

// FR-008 wiring contract: the shared terminal runtime must honour readOnly on every
// input path, and app.js must pass it through from the Issue surface.
test("app.js wires the read-only mirror and the Windowize handoff", () => {
  assert.match(
    appSource,
    /createTerminalRuntime:\s*hostTerminal,/,
    "the Issue surface receives the shared terminal runtime factory",
  );
  const host = extractFunctionBody(appSource, "hostTerminal");
  assert.match(host, /terminalHosts\.set\(id, \{ root, options \}\)[\s\S]*: createTerminalRuntime\(id, root, options\)/,
    "the preview passes readOnly on, and keeps its place while the agent's own screen shows the terminal");
  assert.match(extractFunctionBody(appSource, "returnTerminal"), /hosted \? host\.options : \{\}/, "a returned terminal is read-only in the preview again");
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

test("Issue #3884: formatAgentElapsed renders compact durations", async () => {
  const { formatAgentElapsed } = await importSurfaceModule();
  assert.equal(formatAgentElapsed(null), "");
  assert.equal(formatAgentElapsed(-5), "");
  assert.equal(formatAgentElapsed(20 * 1000), "<1m");
  assert.equal(formatAgentElapsed(7 * 60 * 1000), "7m");
  assert.equal(formatAgentElapsed(65 * 60 * 1000), "1h 05m");
  assert.equal(formatAgentElapsed(26 * 60 * 60 * 1000), "1d 2h");
});

test("the Issue of a task takes the place of the list, and stands beside the terminals side by side while it is open", () => {
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  assert.match(css, /\.issue-bridge-root\[data-preview-hidden="true"\] \.knowledge-detail-pane\s*\{\s*display: none/);
  assert.match(css, /\[data-preview-hidden="false"\]\[data-view-mode="list"\] \.knowledge-list-pane\s*\{\s*visibility: hidden/, "the list keeps its scroll");
  assert.match(css, /\[data-view-mode="split"\]\[data-preview-hidden="false"\] \.issue-list-shell\s*\{\s*grid-template-columns: minmax\(0, 1fr\) minmax\(320px, 34%\)/);
});

test("a first load that takes long says so in the list", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  t.mock.timers.tick(5_000);
  assert.match(body.querySelector('.tasks-screen > .task-note[role="status"]').textContent, /taking longer than usual/);
});
