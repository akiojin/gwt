// SPEC #3885 Phase 2b remainder (Issue #4082 AC-1) — T-018 / T-005 / T-019 / T-020.
//
// The Issue window has two view modes (FR-014): the list (default, one read-only
// status row per running agent) and the split view, which lays the running
// Issues out as "Issue detail + interactive terminal" pairs. Switching modes
// reparents the same terminal runtime, so the PTY, its scrollback and the
// selection survive. After Windowize the pair shows the "Shown in Works" face
// instead of a second input face (US-4 / FR-003a), and a pair can be expanded
// or shrunk in place (T-005). Stopping an agent lives only in the row's ⋯ menu
// (FR-015), and the status row's elapsed time comes from the backend's agent
// start time when the backend sends one (T-020).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseHTML } from "linkedom";
import { withStandings } from "./task-standings.mjs";
import { createAgentActivityModel } from "../agent-activity-model.js";
import { openTasksMenu } from "./knowledge-surface-module.mjs";
import { createUiStateStore } from "../ui-state-store.js";

const here = dirname(fileURLToPath(import.meta.url));
const appCss = readFileSync(resolve(here, "../styles/app.css"), "utf8");
const tokensCss = readFileSync(resolve(here, "../styles/tokens.css"), "utf8");
const typographyCss = readFileSync(resolve(here, "../styles/typography.css"), "utf8");

const importSurfaceModule = () => import("../knowledge-kanban-surface.js");

function knowledgeEntry(number, overrides = {}) {
  return {
    number,
    title: `Issue ${number}`,
    state: "open",
    meta: "",
    labels: [],
    linked_branch_count: 0,
    match_score: null,
    is_spec: false,
    monitor_state: "launched",
    queue_position: null,
    exclusion_reason: null,
    related_work_refs: [],
    ...overrides,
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
    linked_issue_number: issueNumber,
    placement: { kind: "issue_preview", issue_window_id: "win-1", issue_number: issueNumber },
    ...overrides,
  };
}

async function makeFixture(t, { workspaceWindows = [], projection = null } = {}) {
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
  const focused = [];
  const stateSince = new Map();
  let windows = [issueWindow, ...workspaceWindows];
  const activity = createAgentActivityModel("fixture");
  activity.applyAgentActivitySnapshot({ project_key: "fixture", host_id: "host", observed_at: new Date().toISOString(),
    agents: workspaceWindows.map(target => ({ window_id: target.id, session_id: target.session_id,
      runtime_incarnation: 1, issue_number: target.linked_issue_number ?? target.placement?.issue_number,
      is_pm: false })) });
  const replies = createUiStateStore(null);
  const surface = withStandings(mod.createKnowledgeKanbanSurface({
    taskReplies: replies,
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
    focusWindowLocally: (id) => focused.push(id),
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
    windowActivityDetail: (windowData) => windowData?.dynamic_title_detail || "",
    windowRuntimeStateSince: (id) => stateSince.get(id) ?? null,
    getActiveWorkProjection: () => projection,
  }), number => ({ agents: (activity.model.read().byIssue[number] ?? [])
    .map(agent => workspaceWindows.find(item => item.id === agent.window_id)?.status ?? "running") }), [activity.model]);
  surface.mountKnowledgeWindow(issueWindow, body);
  // The mounted surface keeps a 60s auto-refresh interval alive; clearing the
  // bridge state releases it so the test runner can exit.
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const load = sent.find((message) => message.kind === "load_knowledge_bridge");
  assert.ok(Boolean(load), "Issue surface requests its cache-backed rows");
  return { window, replies,
    body,
    document,
    load,
    mod,
    sent,
    surface,
    terminalMounts,
    screens,
    windowized,
    focused,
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

function click(node) {
  node.dispatchEvent(new node.ownerDocument.defaultView.Event("click", { bubbles: true }));
}

function viewButton(body, mode) {
  return body.querySelector(`[data-issue-view="${mode}"]`);
}

const openSplit = body => openTasksMenu(body, '[data-issue-view="split"]');

function pairs(body) {
  return [...body.querySelectorAll(".issue-split-pair")];
}

test("FR-014: the Issue window opens as the list and offers the terminals side by side", async (t) => {
  const fx = await makeFixture(t, {
    workspaceWindows: [previewWindow("agent-1", 3671), previewWindow("agent-2", 3672)],
  });
  applyEntries(fx.surface, fx.load, [knowledgeEntry(3671), knowledgeEntry(3672)], 3671);
  const root = fx.body.querySelector(".issue-bridge-root");
  assert.equal(root.dataset.viewMode, "list", "list is the default view mode (AC-14)");
  assert.equal(pairs(fx.body).length, 0, "no pairs in list mode");
  await openSplit(fx.body);
  assert.equal(root.dataset.viewMode, "split");
  assert.equal(fx.body.querySelectorAll(".tasks-screen .knowledge-row").length, 0);
  assert.ok(viewButton(fx.body, "list"), "the way back to the tasks stands above the pairs");
});

test("T-018: split mode lays out one detail + interactive terminal pair per running Issue", async (t) => {
  const fx = await makeFixture(t, {
    workspaceWindows: [
      previewWindow("agent-1", 3671, { dynamic_title_detail: "Running cargo test" }),
      previewWindow("agent-2", 3672),
    ],
  });
  applyEntries(
    fx.surface,
    fx.load,
    [knowledgeEntry(3671), knowledgeEntry(3672), knowledgeEntry(3673)],
    3671,
  );
  fx.terminalMounts.length = 0;

  await openSplit(fx.body);

  const root = fx.body.querySelector(".issue-bridge-root");
  assert.equal(root.dataset.viewMode, "split");
  const list = pairs(fx.body);
  assert.deepEqual(
    list.map((pair) => pair.dataset.issueNumber),
    ["3671", "3672"],
    "only Issues with a running agent become pairs (US-7)",
  );
  assert.deepEqual(
    list.map((pair) => pair.dataset.windowId),
    ["agent-1", "agent-2"],
  );
  assert.equal(fx.body.querySelectorAll(".issue-preview").length, 0, "no second face");

  const first = list[0];
  assert.equal(first.querySelector(".knowledge-row-badge").textContent, "Running");
  assert.equal(first.querySelector(".knowledge-row-badge").dataset.tone, "active");
  assert.equal(first.querySelector(".issue-split-title").textContent, "Issue 3671");
  assert.equal(first.querySelector(".issue-split-number").textContent, "#3671");
  assert.equal(first.querySelector(".issue-split-output").textContent, "Running cargo test");
  assert.ok(Boolean(first.querySelector(".issue-split-terminal .terminal-root")));
  assert.ok(first.classList.contains("selected"), "the selection carries over");
  assert.equal(first.getAttribute("aria-current"), "true");
  assert.ok(!list[1].classList.contains("selected"));

  const mounts = fx.terminalMounts.filter((mount) => mount.options?.readOnly !== true);
  assert.deepEqual(
    mounts.map((mount) => mount.id),
    ["agent-1", "agent-2"],
    "each pair mounts its runtime as an interactive terminal",
  );
  assert.ok(
    fx.terminalMounts.every((mount) => mount.options?.readOnly === false),
    "split mode never mounts a read-only mirror",
  );

  click(list[1].querySelector(".issue-split-header"));
  const select = fx.sent.filter((m) => m.kind === "select_knowledge_bridge_entry").at(-1);
  assert.equal(select?.number, 3672, "clicking a pair header selects its Issue");
});

// FR-014: up to four stand side by side, and the person chooses which.
test("the terminals that stand side by side are chosen above them", async (t) => {
  const numbers = [3671, 3672, 3673, 3674, 3675];
  const fx = await makeFixture(t, { workspaceWindows: numbers.map((number, index) => previewWindow(`agent-${index + 1}`, number)) });
  applyEntries(fx.surface, fx.load, numbers.map(number => knowledgeEntry(number)), null);
  await openSplit(fx.body);
  const shown = () => pairs(fx.body).map(pair => pair.dataset.windowId);
  const choice = id => fx.body.querySelector(`[data-pair-choice="${id}"]`);
  assert.deepEqual(shown(), ["agent-1", "agent-2", "agent-3", "agent-4"]);
  assert.equal(choice("agent-5").getAttribute("aria-pressed"), "false");
  click(choice("agent-5"));
  assert.deepEqual(shown(), ["agent-2", "agent-3", "agent-4", "agent-5"], "a fifth takes the place of the first chosen");
  for (const id of ["agent-2", "agent-3", "agent-4", "agent-5"]) click(choice(id));
  assert.deepEqual(shown(), ["agent-5"], "one always stays");
  const root = fx.body.querySelector(".issue-bridge-root");
  assert.equal(root.dataset.previewHidden, "true", "the terminals have the whole width");
  click(fx.body.querySelector(".issue-split-header"));
  assert.equal(root.dataset.previewHidden, "false");
  click(fx.body.querySelector('[data-action="close-issue-preview"]'));
  assert.equal(root.dataset.previewHidden, "true");
});

// The whole mock of 2026-12: an agent without an Issue stands there as well.
test("a one-off task can stand beside the others, and leads to its own screen", async (t) => {
  const loose = { ...previewWindow("agent-9", null), linked_issue_number: undefined, placement: undefined, purpose_title: "Tidy the notes" };
  const fx = await makeFixture(t, { workspaceWindows: [previewWindow("agent-1", 3671), loose, { ...loose, id: "agent-10", status: "stopped" }] });
  applyEntries(fx.surface, fx.load, [knowledgeEntry(3671)], null);
  await openSplit(fx.body);
  assert.deepEqual(pairs(fx.body).map(pair => pair.dataset.windowId), ["agent-1", "agent-9"], "one that ended has no terminal to show");
  assert.match(fx.body.querySelector('[data-pair-choice="agent-9"]').textContent, /^One-off .*Tidy the notes$/);
  const pair = pairs(fx.body)[1];
  assert.match(pair.querySelector(".issue-split-number").textContent, /^One-off task/);
  assert.deepEqual([...pair.querySelectorAll(".knowledge-row-action")].map(button => button.textContent), ["Expand"], "what is done to a task has no place here");
  assert.ok(fx.terminalMounts.some(mount => mount.id === "agent-9" && mount.options?.readOnly === false));
});

test("T-018: switching back to list restores the tasks and leaves the runtime alone", async (t) => {
  const fx = await makeFixture(t, {
    workspaceWindows: [previewWindow("agent-1", 3671), previewWindow("agent-2", 3672)],
  });
  applyEntries(fx.surface, fx.load, [knowledgeEntry(3671), knowledgeEntry(3672)], 3671);
  await openSplit(fx.body);
  fx.body.querySelector('.issue-split-header').click();
  assert.equal(fx.body.querySelectorAll(".knowledge-detail-pane .terminal-root").length, 0,
    "detail-only selection must not steal the interactive Split terminal");
  fx.terminalMounts.length = 0;
  const before = fx.sent.length;

  click(viewButton(fx.body, "list"));

  assert.equal(fx.body.querySelector(".issue-bridge-root").dataset.viewMode, "list");
  assert.equal(pairs(fx.body).length, 0);
  assert.equal(fx.body.querySelectorAll(".knowledge-row").length, 2);
  assert.equal(
    fx.body.querySelector(".knowledge-row[data-selected]")?.dataset.issueNumber,
    "3671",
    "the selection survives the round trip",
  );
  assert.deepEqual(fx.terminalMounts, [], "the page of the Issue asks for no terminal");
  const lifecycle = fx.sent
    .slice(before)
    .filter((m) => ["close_window", "stop_window", "restart_window"].includes(m.kind));
  assert.deepEqual(lifecycle, [], "switching views never touches the PTY");
});

test("US-4 / FR-003a: a Windowized agent's pair shows the canvas face, not a second terminal", async (t) => {
  const projection = {
    active_works: [
      {
        id: "work-3671",
        branch: "work/issue-3671",
        agents: [{ window_id: "agent-1", session_id: "s-1" }],
      },
    ],
  };
  const fx = await makeFixture(t, {
    workspaceWindows: [
      previewWindow("agent-1", 3671, { placement: { kind: "canvas" } }),
      previewWindow("agent-2", 3672),
    ],
    projection,
  });
  applyEntries(
    fx.surface,
    fx.load,
    [
      knowledgeEntry(3671, {
        related_work_refs: [{ id: "work-3671", branch: "work/issue-3671", updated_at: "" }],
      }),
      knowledgeEntry(3672),
    ],
    3671,
  );
  const detail = fx.body.querySelector(".knowledge-detail-pane");
  assert.ok(detail.querySelector('[data-action="open-window"]'));
  assert.equal(detail.querySelectorAll(".terminal-root").length, 0);
  fx.terminalMounts.length = 0;

  await openSplit(fx.body);

  const list = pairs(fx.body);
  assert.deepEqual(list.map((pair) => pair.dataset.issueNumber), ["3671", "3672"]);
  const inAgents = list[0];
  assert.ok(inAgents.classList.contains("is-in-agents"));
  assert.match(inAgents.querySelector(".issue-split-placeholder").textContent, /Shown in its own window/);
  assert.equal(Boolean(inAgents.querySelector(".terminal-root")), false, "no second input face");
  assert.ok(Boolean(inAgents.querySelector('[data-action="focus-surface-window"]')));
  assert.equal(Boolean(inAgents.querySelector('[data-action="windowize-issue-preview"]')), false);
  assert.deepEqual(
    fx.terminalMounts.map((mount) => mount.id),
    ["agent-2"],
    "only the inline agent mounts a terminal",
  );

  click(inAgents.querySelector('[data-action="focus-surface-window"]'));
  assert.deepEqual(fx.focused, ["agent-1"]);

  // FR-011: the Windowized window names its own Issue, so an Issue with no agent
  // never adopts it as its canvas face.
  const { issueSurfaceAgentWindowsForIssue } = fx.mod;
  const windowized = previewWindow("agent-1", 3671, { placement: { kind: "canvas" } });
  assert.deepEqual(
    issueSurfaceAgentWindowsForIssue([windowized], null, ["agent-1"], 3671).map((w) => w.id),
    ["agent-1"],
  );
  assert.deepEqual(
    issueSurfaceAgentWindowsForIssue([windowized], null, ["agent-1"], 3999).map((w) => w.id),
    [],
    "a remembered Windowize belongs to the Issue the window is linked to",
  );

  // The inline pair keeps Windowize as its hand-off to the canvas.
  click(list[1].querySelector('[data-action="windowize-issue-preview"]'));
  assert.deepEqual(fx.windowized, ["agent-2"]);
});

test("T-005: a split pair expands and shrinks in place without remounting its terminal", async (t) => {
  const fx = await makeFixture(t, {
    workspaceWindows: [previewWindow("agent-1", 3671), previewWindow("agent-2", 3672)],
  });
  const entries = [knowledgeEntry(3671), knowledgeEntry(3672)];
  applyEntries(fx.surface, fx.load, entries, 3671);
  await openSplit(fx.body);

  let first = pairs(fx.body)[0];
  assert.equal(first.dataset.size, "normal");
  const toggle = first.querySelector('[data-action="toggle-pair-size"]');
  assert.ok(Boolean(toggle), "each pair carries an expand / shrink control");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  fx.terminalMounts.length = 0;

  click(toggle);
  first = pairs(fx.body)[0];
  assert.equal(first.dataset.size, "expanded");
  assert.equal(
    first.querySelector('[data-action="toggle-pair-size"]').getAttribute("aria-expanded"),
    "true",
  );
  assert.equal(pairs(fx.body)[1].dataset.size, "normal", "only the toggled pair grows");
  assert.ok(Boolean(first.querySelector(".issue-split-terminal .terminal-root")), "the terminal stays");

  // A data refresh keeps the size.
  applyEntries(fx.surface, fx.load, entries, 3671);
  assert.equal(pairs(fx.body)[0].dataset.size, "expanded");

  click(pairs(fx.body)[0].querySelector('[data-action="toggle-pair-size"]'));
  assert.equal(pairs(fx.body)[0].dataset.size, "normal");
});

test("a refresh keeps each pair, its open menu and its terminal, and an empty pair takes its terminal back", async (t) => {
  const fx = await makeFixture(t, { workspaceWindows: [previewWindow("agent-1", 3671), previewWindow("agent-2", 3672)] });
  const entries = [knowledgeEntry(3671), knowledgeEntry(3672)];
  applyEntries(fx.surface, fx.load, entries, 3671);
  await openSplit(fx.body);
  const [pair] = pairs(fx.body);
  const menu = pair.querySelector(".knowledge-row-menu");
  menu.setAttribute("open", "");
  fx.terminalMounts.length = 0;
  fx.surface.renderKnowledgeBridge("win-1");
  assert.ok(pairs(fx.body)[0] === pair);
  assert.ok(pair.querySelector(".knowledge-row-menu") === menu && menu.hasAttribute("open"));
  assert.deepEqual(fx.terminalMounts, [], "a terminal that is in its place is left alone");

  // The task's own screen showed the terminal and put it somewhere else.
  fx.screens.get("agent-1").remove();
  fx.body.setAttribute("hidden", "");
  fx.surface.renderKnowledgeBridge("win-1");
  assert.deepEqual(fx.terminalMounts, [], "a page nobody sees takes nothing");
  fx.body.removeAttribute("hidden");
  fx.surface.renderKnowledgeBridge("win-1");
  assert.deepEqual(fx.terminalMounts.map(mount => mount.id), ["agent-1"]);
  assert.ok(pair.querySelector(".issue-split-terminal .terminal-root").firstChild === fx.screens.get("agent-1"));

  click(pairs(fx.body)[1].querySelector(".issue-split-title"));
  assert.deepEqual(pairs(fx.body).map(item => item.classList.contains("selected")), [false, true], "the pressed pair is the selected one");
});

test("FR-015: stopping an agent is offered only in the ⋯ menu", async (t) => {
  const fx = await makeFixture(t, {
    workspaceWindows: [
      previewWindow("agent-1", 3671),
      previewWindow("agent-2", 3672, { status: "stopped" }),
    ],
  });
  applyEntries(fx.surface, fx.load, [knowledgeEntry(3671), knowledgeEntry(3672)], 3671);

  const detail = fx.body.querySelector(".knowledge-detail-pane");
  const stop = detail.querySelector('[data-action="stop-agent"]');
  assert.equal(stop?.getAttribute("role"), "menuitem", "the task's ⋯ menu offers the stop, never a visible button");

  // FR-074: it asks how to stop, as on the task's conversation, and only the answer stops.
  const stops = () => fx.sent.filter(({ kind }) => ["stop_window", "stop_task"].includes(kind));
  click(stop);
  assert.deepEqual(stops(), []);
  assert.equal(detail.querySelectorAll('.task-talk__stop input[type="radio"]').length, 4);
  click(detail.querySelector('[data-action="stop-cancel"]'));
  assert.deepEqual([detail.querySelector(".task-talk__stop"), stops()], [null, []]);
  click(detail.querySelector('[data-action="stop-agent"]'));
  detail.querySelector(".task-talk__stop").dispatchEvent(new fx.window.Event("submit", { bubbles: true, cancelable: true }));
  await new Promise(resolve => setTimeout(resolve));
  const { request_id: id, ...asked } = stops()[0];
  assert.deepEqual(asked, { kind: "stop_task", issue_number: 3671, how: "after_save", next: "hold" });
  assert.match(detail.querySelector("[data-stop]").textContent, /Stopping…/);
  fx.replies.update(() => ({ kind: "stop_task_result", request_id: id, issue_number: 3671, error: "The stop was not recorded." }));
  assert.match(detail.querySelector('[data-stop] [role="alert"]').textContent, /not recorded/);

  fx.surface.requestKnowledgeDetail("win-1", "issue", 3672);
  assert.equal(Boolean(detail.querySelector('[data-action="stop-agent"]')), false,
    "a stopped agent has nothing to stop",
  );

  // The same offer exists in split mode, in the pair's menu.
  await openSplit(fx.body);
  const pair = pairs(fx.body)[0];
  click(pair.querySelector('.knowledge-row-menu [data-action="stop-agent"]'));
  assert.ok(pair.querySelector(".task-talk__stop"), "the pair asks where it was pressed");
  assert.equal(detail.querySelector(".task-talk__stop"), null);
});

test("T-020: a pair's elapsed time prefers the backend agent start time", async (t) => {
  const now = Date.now();
  const fx = await makeFixture(t, {
    workspaceWindows: [
      previewWindow("agent-1", 3671, { runtime_started_at_ms: now - 125 * 60_000 }),
      previewWindow("agent-2", 3672),
    ],
  });
  fx.stateSince.set("agent-1", now - 60_000);
  fx.stateSince.set("agent-2", now - 3 * 60_000);
  applyEntries(fx.surface, fx.load, [knowledgeEntry(3671), knowledgeEntry(3672)], 3671);
  await openSplit(fx.body);
  assert.deepEqual(pairs(fx.body).map(pair => pair.querySelector(".issue-split-elapsed").textContent), ["2h 05m", "3m"],
    "without a backend start time the observed state change remains the fallback");
});

test("AC-6: the split view CSS is Operator-token only", () => {
  const start = appCss.indexOf(".issue-split-pair");
  assert.ok(start >= 0, "app.css styles the split pair");
  // Declarations only: an Issue reference like "#3885" inside a comment is not a
  // color literal.
  const block = appCss
    .slice(start, appCss.indexOf(".issue-window-header", start))
    .replace(/\/\*[\s\S]*?\*\//g, "");
  assert.ok(block.length > 0);
  assert.doesNotMatch(block, /#[0-9a-f]{3,8}\b/i, "no raw hex colors");
  assert.doesNotMatch(block, /rgba?\(/, "no raw rgb colors");
  for (const token of block.match(/var\(--[a-z0-9-]+\)/g) || []) {
    const name = token.slice(4, -1);
    assert.ok(
      tokensCss.includes(`${name}:`) || typographyCss.includes(`${name}:`),
      `${name} is an Operator token`,
    );
  }
});
