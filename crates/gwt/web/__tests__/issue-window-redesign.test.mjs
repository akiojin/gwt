import { monitorDiagnostic } from "../agent-completion-notifications.js";
// SPEC #3885 Phase 5 (Issue #4559, T-032..T-035): the Issue window's two-band
// toolbar, the "+ New" popover, the ⚠ monitor pill, and the detail pane order.
// These are the SPEC #3885 T-0xx tasks, not the SPEC #3200 T-032/T-033/T-035
// that live in `crates/gwt/src/issue_monitor.rs`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";

const here = dirname(fileURLToPath(import.meta.url));

async function importSurfaceModule() {
  const source = readFileSync(resolve(here, "../knowledge-kanban-surface.js"), "utf8")
    .replace(
      'from "/focus-trap.js"',
      'from "data:text/javascript,export function createFocusTrap(){return()=>{}}"',
    )
    .replace(
      'from "./launch-pending-controller.js"',
      'from "data:text/javascript,export function createLaunchOperationId(){return%20%22t%22}"',
    );
  return import(`data:text/javascript;base64,${Buffer.from(source.replace('from "./agent-completion-notifications.js"', `from "${new URL("../agent-completion-notifications.js", import.meta.url).href}"`).replace('from "./agent-kanban-surface.js"', `from "${new URL("../agent-kanban-surface.js", import.meta.url).href}"`).replace('from "./control-explanations.js"', `from "${new URL("../control-explanations.js", import.meta.url).href}"`).replace('from "./ui-state-store.js"', `from "${new URL("../ui-state-store.js", import.meta.url).href}"`).replace('from "./ui-content.js"', `from "${new URL("../ui-content.js", import.meta.url).href}"`)).toString("base64")}`);
}

function entry(number, monitorState, extra = {}) {
  return {
    number,
    title: `Issue ${number}`,
    state: "open",
    labels: ["bug"],
    is_spec: false,
    monitor_state: monitorState,
    queue_position: null,
    related_work_refs: [],
    ...extra,
  };
}

async function makeFixture(options = {}) {
  const mod = await importSurfaceModule();
  const { document, window } = parseHTML("<!doctype html><html><head></head><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const body = document.createElement("div");
  document.body.appendChild(body);
  const windowData = { id: "win-1", preset: "issue" };
  const sent = [];
  const reported = [];
  const resolved = [];
  const surface = mod.createKnowledgeKanbanSurface({
    scheduleFrame: run => { run(); return () => {}; },
    send: (message) => sent.push(message),
    sendKnowledgeSemanticSearchNow: (message) => {
      sent.push(message);
      return true;
    },
    createNode: (tag, className, text) => {
      const node = document.createElement(tag);
      if (className) node.className = className;
      if (text !== undefined && text !== null) node.textContent = String(text);
      return node;
    },
    createKnowledgeMarkdownBody: (section) => {
      const node = document.createElement("div");
      node.textContent = section?.body || "";
      return node;
    },
    windowMap: new Map([[windowData.id, body]]),
    workspaceWindowById: (id) => (id === windowData.id ? windowData : null),
    getWorkspaceWindows: () => [windowData, ...(options.windows || [])],
    pendingIndexOpenTargetsByPreset: new Map(),
    knowledgeKindForPreset: () => "issue",
    focusWindowLocally() {},
    sendWindowFocus() {},
    focusOrSpawnPreset() {},
    openIssueLaunchWizard() {},
    launchPending: {},
    reportSurfaceError: (error) => reported.push(error),
    resolveSurfaceError: (key) => resolved.push(key),
    ...options.surface,
  });
  surface.mountKnowledgeWindow(windowData, body);
  const state = surface.knowledgeBridgeStateMap.get("win-1");
  return { body, document, mod, sent, surface, state, reported, resolved };
}

const STATUS = {
  enabled: true,
  state: "active",
  queue_len: 3,
  active_count: 1,
  max_active_agents: 2,
  launch_profile_source: "saved",
  launch_profile_summary: "codex / gpt-5 / high",
};

// --- T-032 / AC-23 ---------------------------------------------------------

test("AC-23: the toolbar is two bands and no summary/settings/quick/error/status rows exist", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const root = body.querySelector(".issue-bridge-root");
  const bands = [...root.children].filter(
    (node) =>
      node.classList.contains("workspace-toolbar") ||
      node.classList.contains("knowledge-monitor-bar"),
  );
  assert.equal(bands.length, 2, "exactly the Issue band and the Issues band");
  for (const gone of [
    ".knowledge-monitor-panel",
    ".knowledge-monitor-summary",
    ".knowledge-monitor-settings-copy",
    ".knowledge-monitor-effective-copy",
    ".knowledge-monitor-quick",
    ".knowledge-monitor-quick-title",
    ".knowledge-monitor-blackout",
    ".knowledge-monitor-error",
    ".knowledge-status",
  ]) {
    assert.equal(body.querySelector(gone), null, `${gone} is not in the DOM`);
  }
  const toolbar = root.querySelector(".workspace-toolbar");
  assert.ok(toolbar.querySelector('[data-action="issue-new"]'), "+ New sits in band 1");
  assert.ok(toolbar.querySelector('[data-action="refresh-knowledge"]'), "↻ sits in band 1");
});

test("AC-23: the Issues summary carries only status, counts and frequent controls", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const bar = body.querySelector(".knowledge-monitor-bar");
  const pill = bar.querySelector(".knowledge-monitor-pill");

  assert.equal(pill.textContent, "Stopped");
  // Issue #7728 AC-2: no Start/Stop here; monitoring follows the project stop/start.
  assert.equal(bar.querySelector('[data-action="monitor-toggle"]'), null);
  assert.equal(bar.querySelector('[data-role="monitor-state"]').textContent, "Not assigning");

  surface.applyIssueMonitorStatus(STATUS);
  assert.equal(pill.textContent, "Running");
  assert.equal(pill.dataset.tone, "active");
  assert.equal(bar.querySelector('[data-metric="active"]').textContent, "Active —", "no runtime census has been received");
  assert.equal(bar.querySelector('[data-metric="queue"]').textContent, "Queue 3");
  assert.equal(bar.querySelector('[data-role="monitor-state"]').textContent, "Assigning");
  assert.ok(bar.querySelector('[data-action="monitor-autonomous"][role="switch"]'));
  for (const selector of [".knowledge-monitor-max-active", '[data-action="monitor-auto-apply"]', ".knowledge-monitor-labels", ".knowledge-monitor-pool"]) {
    assert.equal(body.querySelector(selector), null, `${selector} belongs to Settings`);
  }

  surface.applyIssueMonitorStatus({
    ...STATUS,
    quota_hold: { provider: "codex", reset_at: "2026-09-04T09:30:00Z" },
  });
  assert.equal(pill.textContent, "Waiting · Hold");
  assert.match(pill.title, /Provider codex/);
  assert.match(pill.title, /Reset 2026-09-04T09:30:00Z/);

  surface.applyIssueMonitorStatus({ ...STATUS, enabled: false, state: "disabled" });
  assert.equal(pill.textContent, "Stopped");
  assert.equal(pill.title, "");
});

test("AC-23: labelled settings holds the settings copy and the held fallback in its tooltip", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const gear = body.querySelector('.knowledge-monitor-bar [data-action="monitor-settings"]');
  assert.equal(gear.textContent, "⚙ Issues settings");

  surface.applyIssueMonitorStatus({
    ...STATUS,
    effective_launch_profile: {
      agent_id: "claude",
      summary: "claude / opus / high",
      reason: "codex held until 2026-09-21T08:41:00Z",
    },
  });
  assert.match(gear.title, /^Agent settings Saved: codex \/ gpt-5 \/ high/);
  assert.match(gear.title, /Launching with claude \/ opus \/ high \(codex held until 2026-09-21T08:41:00Z\)/);

  surface.applyIssueMonitorStatus(STATUS);
  assert.equal(gear.title, "Agent settings Saved: codex / gpt-5 / high");
});

test("AC-23: ↻ carries the cached count and the refreshed time in its tooltip", async (t) => {
  const { body, sent, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const load = sent.find((message) => message.kind === "load_knowledge_bridge");
  surface.applyKnowledgeReceiveEvent({
    kind: "knowledge_entries",
    id: "win-1",
    knowledge_kind: "issue",
    request_id: load.request_id,
    entries: [entry(1, "queued", { queue_position: 1 }), entry(2, null)],
    selected_number: null,
    empty_message: "",
    refresh_enabled: true,
  });
  const refresh = body.querySelector('[data-action="refresh-knowledge"]');
  assert.match(refresh.title, /2 cached/);
  assert.match(refresh.title, /Refreshed \d{2}:\d{2}/);
});

test("Issue #5321: four states distinguish current failures, waiting and stopped history", async (t) => {
  const { body, surface, reported } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const pill = body.querySelector(".knowledge-monitor-pill");
  for (const [status, label, tone] of [
    [{ enabled: false, state: "disabled", last_error: "old error", agent_blackout: "old blackout" }, "Stopped", "idle"],
    [{ state: "idle", active_count: 0, queue_len: 0, last_error: "old error" }, "Waiting · Empty", "idle"],
    [{ active_count: 2 }, "Waiting · Full", "idle"],
    [{ state: "quota_hold", quota_hold: { provider: "codex", reset_at: "2099-01-01T00:00:00Z" }, agent_blackout: "held provider" }, "Waiting · Hold", "idle"],
    [{ state: "active", last_error: "old issue failure" }, "Running", "active"],
    [{ state: "error", last_error: "scan failed" }, "⚠ Error", "blocked"],
  ]) {
    surface.applyIssueMonitorStatus({ ...STATUS, agent_blackout: null, last_error: null, quota_hold: null, ...status });
    assert.equal(pill.textContent, label);
    assert.equal(pill.dataset.tone, tone);
  }
  assert.ok(reported.some(item => item.details === "old error"), "history remains in notifications");
});

// --- T-033 / AC-24 ---------------------------------------------------------

test("AC-24: + New opens a modal-primitive popover that registers and launches", async (t) => {
  const { body, document, sent, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  body.querySelector('[data-action="issue-new"]').click();

  const backdrop = document.querySelector(".modal-backdrop.issue-new-popover");
  assert.ok(backdrop, "the popover is a .modal-backdrop");
  assert.ok(backdrop.classList.contains("open"));
  const dialog = backdrop.querySelector(".modal-shell");
  assert.equal(dialog.getAttribute("role"), "dialog");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.ok(dialog.getAttribute("aria-labelledby"));
  assert.ok(dialog.querySelector(".modal-header"));
  assert.ok(dialog.querySelector(".modal-body"));
  assert.ok(dialog.querySelector(".modal-footer"));

  const title = dialog.querySelector('[data-role="issue-new-title"]');
  // Issue #7729 AC-1: auto-merge is the PR-side mark, not a registration option.
  assert.equal(dialog.querySelector('[data-role="issue-new-auto-merge"]'), null);
  assert.equal(dialog.querySelector('input[type="checkbox"]'), null);
  assert.doesNotMatch(dialog.textContent, /auto-merge/i);

  // An empty title sends nothing.
  const before = sent.length;
  dialog.querySelector('[data-action="issue-new-register"]').click();
  assert.equal(sent.length, before);

  title.value = "  Investigate flaky release gate  ";
  dialog.querySelector('[data-action="issue-new-register-launch"]').click();
  assert.deepEqual(sent.at(-1), {
    kind: "quick_register_issue",
    title: "Investigate flaky release gate",
    launch: true,
  });
  assert.equal(backdrop.classList.contains("open"), false, "the popover closes");

  body.querySelector('[data-action="issue-new"]').click();
  assert.equal(title.value, "", "the popover reopens empty");
  title.value = "Plain register";
  dialog.querySelector('[data-action="issue-new-register"]').click();
  assert.deepEqual(sent.at(-1), {
    kind: "quick_register_issue",
    title: "Plain register",
    launch: false,
  });

  surface.applyIssueRegistrationResult({ level: "error", message: "Issue registration failed", issue_number: null });
  body.querySelector('[data-action="issue-new"]').click();
  assert.equal(title.value, "Plain register", "a refused registration gives the title back");
  dialog.querySelector('[data-action="issue-new-register"]').click();
  surface.applyIssueRegistrationResult({ level: "info", message: "Issue registered", issue_number: 12 });
  body.querySelector('[data-action="issue-new"]').click();
  assert.equal(title.value, "", "a registered title is not offered again");

  title.value = "Slow refusal";
  dialog.querySelector('[data-action="issue-new-register"]').click();
  body.querySelector('[data-action="issue-new"]').click();
  assert.equal(title.value, "");
  surface.applyIssueRegistrationResult({ level: "error", message: "Issue registration failed", issue_number: null });
  assert.equal(title.value, "Slow refusal", "a refusal that arrives later still gives the title back");
});

// --- T-034 / AC-24 ---------------------------------------------------------

test("AC-24: a monitor error links the pill to its center item without adding a row", async (t) => {
  const { body, surface, reported } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const root = body.querySelector(".issue-bridge-root");
  const childCount = root.childElementCount;
  const pill = body.querySelector(".knowledge-monitor-pill");

  surface.applyIssueMonitorStatus({
    ...STATUS,
    state: "error",
    last_error: "issue #3785: scan failed\nstack line",
  });
  assert.equal(pill.textContent, "⚠ Error");
  assert.equal(pill.dataset.tone, "blocked");
  assert.equal(pill.title, "Details in notifications");
  assert.equal(pill.dataset.notificationKey, monitorDiagnostic({ message: "issue #3785: scan failed\nstack line" }).key);
  assert.equal(root.childElementCount, childCount, "no row is added to the toolbar");
  assert.deepEqual(reported.at(-1), {
    key: monitorDiagnostic({ message: "issue #3785: scan failed\nstack line" }).key,
    title: "Issues",
    message: "The Issues scan failed. Issue information may be out of date. Check Issues before starting more work.",
    details: "issue #3785: scan failed\nstack line",
  });
});

test("AC-24: a fleet outage is announced through the pill and the center, not a banner row", async (t) => {
  const { body, surface, reported, resolved } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const pill = body.querySelector(".knowledge-monitor-pill");
  const outage = "No implementation agent has been running for 1800s while 9 issue(s) were runnable";

  surface.applyIssueMonitorStatus({ ...STATUS, agent_blackout: outage });
  assert.equal(pill.textContent, "⚠ Error");
  assert.equal(pill.title, "Details in notifications");
  assert.equal(pill.dataset.notificationKey, "issue-monitor:agent_blackout");
  assert.deepEqual(reported.at(-1), {
    key: "issue-monitor:agent_blackout",
    title: "Issues",
    message: "No implementation agent is running. Ready issues are waiting. Check agent availability in Agents.",
    details: outage,
  });

  surface.applyIssueMonitorStatus(STATUS);
  assert.equal(pill.textContent, "Running");
  assert.ok(resolved.includes("issue-monitor:agent_blackout"));
});

// --- T-035 / AC-25 ---------------------------------------------------------

test("AC-25: issueAcceptanceProgress counts only `- [ ] AC-N:` lines", async () => {
  const { issueAcceptanceProgress } = await importSurfaceModule();
  const progress = issueAcceptanceProgress([
    "## 受け入れ基準",
    "- [x] AC-1: first",
    "- [ ] AC-2: second",
    "  - [X] AC-10: nested done",
    "- [ ] AC-Z: not numbered",
    "- [ ] Not an AC",
    "* [x] AC-3: star bullet",
  ].join("\n"));
  assert.equal(progress.total, 4);
  assert.equal(progress.done, 3);
  assert.deepEqual(
    progress.items.map((item) => [item.id, item.done, item.text]),
    [
      ["AC-1", true, "first"],
      ["AC-2", false, "second"],
      ["AC-10", true, "nested done"],
      ["AC-3", true, "star bullet"],
    ],
  );
  assert.deepEqual(issueAcceptanceProgress(""), { items: [], done: 0, total: 0 });
  assert.deepEqual(issueAcceptanceProgress(null), { items: [], done: 0, total: 0 });
});

for (const [name, example] of [
  ["indented code", "    - [ ] AC-1: example"],
  ["ordered list fence", "10. sample\n    ```md\n    - [ ] AC-1: example\n    ```"],
  ["HTML comment", "<!--\n- [ ] AC-1: example\n-->"],
  ["unclosed list fence", "- sample\n  ```\n  - [ ] AC-1: example"],
  ["list marker fence", "- ```\n  - [ ] AC-1: example\n  ```"],
  ["nested CRLF fence", "- sample\r\n  ~~~\r\n  - [ ] AC-1: example\r\n  ~~~"],
]) {
  test(`#8905 AC formatting follows the task after ${name}`, async () => {
    const { issueAcceptanceProgress } = await importSurfaceModule();
    const body = example + "\n\n- [ ] AC-1: **actual**\n- [x] AC-2: `next`";
    const line = example.split("\n").length + 2;
    const task = (source_line, checked, label, node) => ({
      source_line, checked, children: [{ type: "paragraph", children: [{ type: "text", text: label }, node] }],
    });
    const actual = { type: "strong", children: [{ type: "text", text: "actual" }] };
    const next = { type: "code", text: "next" };
    const nodes = [{ type: "list", items: [
      task(line, false, "AC-1: ", actual), task(line + 1, true, "AC-2: ", next),
    ] }];
    const { items, total, done } = issueAcceptanceProgress(body, nodes);
    assert.deepEqual([done, total], [1, 3]);
    assert.deepEqual(items[0], { id: "AC-1", done: false, text: "example" });
    assert.deepEqual(items[1].nodes?.[0].children.at(-1), actual);
    assert.deepEqual(items[2].nodes?.[0].children.at(-1), next);
  });
}

test("#8905 identical source rows use only the parser-selected line", async () => {
  const { issueAcceptanceProgress } = await importSurfaceModule();
  const row = "- [ ] AC-1: **same**";
  const body = ["```", row, "```", "", row].join("\r\n");
  const task = { checked: false, source_line: 5, children: [{ type: "paragraph", children: [
    { type: "text", text: "AC-1: " }, { type: "strong", children: [{ type: "text", text: "same" }] },
  ] }] };
  const nodes = [{ type: "list", items: [task] }];
  const formatted = () => issueAcceptanceProgress(body, nodes).items.map(item => Boolean(item.nodes));
  assert.deepEqual(formatted(), [false, true]);
  task.source_line = 4;
  assert.deepEqual(formatted(), [false, false]);
});

test("#8534 fenced AC examples cannot claim a real task's formatting", async () => {
  const { issueAcceptanceProgress } = await importSurfaceModule();
  const strong = { type: "strong", children: [{ type: "text", text: "actual" }] };
  const task = { checked: false, children: [{ type: "paragraph", children: [
    { type: "text", text: "AC-1: " }, strong,
  ] }] };
  const nodes = [{ type: "list", items: [task] }];
  // A shorter run inside a longer fence must not close the example.
  for (const [open, close] of [["```", "```"], ["~~~~md\n~~~", "~~~~"]]) {
    const markdown = [open, "- [ ] AC-1: example", close, "", "- [ ] AC-1: **actual**"].join("\n");
    const { items, total, done } = issueAcceptanceProgress(markdown, nodes);
    assert.deepEqual([done, total], [0, 2]);
    assert.deepEqual(items[0], { id: "AC-1", done: false, text: "example" });
    assert.deepEqual(items[1].nodes[0].children.at(-1), strong);
  }
});

test("#8354 AC summaries reuse matching task paragraphs without changing the full body", async () => {
  const { issueAcceptanceProgress } = await importSurfaceModule();
  const task = (label, text) => ({ checked: false, children: [{ type: "paragraph", children: [
    { type: "text", text: label }, { type: "code", text },
  ] }] });
  const parent = task("AC-1: ", "one");
  parent.children.push({ type: "list", items: [task("AC-2: ", "two")] });
  const nodes = [{ type: "list", items: [task("Other: ", "ignored"), parent] }];
  const progress = issueAcceptanceProgress("- [ ] AC-1: `one`\n  - [ ] AC-2: `two`\n- [x] AC-3: fallback", nodes);
  assert.deepEqual(progress.items.map(row => row.nodes?.[0].children.at(-1).text), ["one", "two", undefined]);
  assert.equal(parent.children[0].children[0].text, "AC-1: ");
  assert.equal(progress.items[2].text, "fallback");
});

test("AC-25: issueDetailActionModel gives each state its FR-023 action set", async () => {
  const { issueDetailActionModel } = await importSurfaceModule();

  const queued = issueDetailActionModel({
    entry: entry(1, "queued", { queue_position: 2 }),
    queue: { index: 1, length: 3 },
  });
  assert.equal(queued.phase, "queue");
  assert.deepEqual(queued.actions, ["launch-now", "move-to-top"]);
  assert.ok(queued.actions.length <= 3);

  const liveWindow = { id: "agent-1", status: "running", placement: { kind: "canvas" } };
  const running = issueDetailActionModel({
    entry: entry(2, "launched"),
    surfaceWindow: liveWindow,
  });
  assert.equal(running.phase, "running");
  assert.deepEqual(running.actions, ["open-window"]);
  assert.ok(running.overflow.includes("stop-agent"), "Stop lives behind ⋯");
  assert.equal(running.actions.includes("stop-agent"), false);

  const failed = issueDetailActionModel({ entry: entry(3, "agent_failed") });
  assert.ok(
    [...failed.actions, ...failed.overflow].includes("requeue-issue"),
    "Requeue stays reachable",
  );

  const done = issueDetailActionModel({
    entry: entry(4, "merged"),
    work: { id: "w", pr_number: 7, pr_url: "https://github.com/o/r/pull/7" },
  });
  assert.equal(done.phase, "done");
  assert.deepEqual(done.actions, ["open-pr"]);

  const backlog = issueDetailActionModel({ entry: entry(5, null) });
  assert.ok(backlog.actions.includes("launch-agent"));
  for (const model of [queued, running, failed, done, backlog]) {
    assert.ok(model.actions.length <= 3, "at most 3 visible actions");
  }
});

test("AC-25: the detail pane renders in FR-023 order with the row's badge vocabulary", async (t) => {
  const { body, sent, surface, state } = await makeFixture({
    surface: {
      getActiveWorkProjection: () => ({
        active_works: [
          { id: "work-1", branch: "work/issue-11", pr_number: 9, pr_state: "OPEN", pr_url: "https://x/pull/9" },
        ],
      }),
    },
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const queued = entry(11, "queued", {
    queue_position: 2,
    related_work_refs: [{ id: "work-1", branch: "work/issue-11" }],
  });
  state.entries = [entry(10, "queued", { queue_position: 1 }), queued];
  state.baseEntries = state.entries.slice();
  state.selectedNumber = 11;
  state.previewHidden = false;
  state.detail = {
    number: 11,
    title: "Issue 11",
    subtitle: "#11 · Open",
    state: "open",
    labels: ["bug"],
    launch_issue_number: 11,
    sections: [
      { title: "Description", body: "## Summary\n\nbody\n\n- [x] AC-1: one\n- [ ] AC-2: two" },
      { title: "Comment 1", body: "a comment" },
    ].map(section => ({ ...section, content: { type: "markdown", body: section.body, body_html: "" } })),
    related_works: [],
  };
  surface.renderKnowledgeBridge("win-1");

  const pane = body.querySelector(".knowledge-detail-pane");
  const order = [
    ".issue-detail-id",
    ".knowledge-detail-title",
    ".issue-detail-status",
    ".issue-detail-actions",
    ".issue-detail-ac",
    ".issue-detail-body",
  ].map((selector) => {
    const node = pane.querySelector(selector);
    assert.ok(node, `${selector} renders`);
    return node;
  });
  const documentOrder = [...pane.querySelectorAll("*")];
  const positions = order.map((node) => documentOrder.indexOf(node));
  assert.deepEqual(
    positions,
    positions.slice().sort((left, right) => left - right),
    "FR-023 order is kept",
  );

  assert.match(order[0].textContent, /#11/);
  assert.match(order[0].textContent, /work\/issue-11/);
  const pill = order[2].querySelector(".knowledge-row-badge");
  const row = body.querySelector('.knowledge-row[data-issue-number="11"] .knowledge-row-badge');
  assert.equal(pill.textContent, row.textContent, "same vocabulary as the row badge");
  assert.match(order[2].textContent, /PR #9/);

  const actionIds = [...order[3].querySelectorAll(":scope > [data-action]")].map(
    (node) => node.dataset.action,
  );
  assert.deepEqual(actionIds, ["launch-now", "move-to-top"]);

  const gauge = order[4].querySelector('[role="progressbar"]');
  assert.equal(gauge.getAttribute("aria-valuenow"), "1");
  assert.equal(gauge.getAttribute("aria-valuemax"), "2");
  assert.match(order[4].textContent, /1 \/ 2/);
  assert.equal(order[4].querySelectorAll("li").length, 2);

  const sections = [...pane.querySelectorAll(".issue-detail-body details.knowledge-section")];
  assert.equal(sections.length, 2);
  assert.equal(sections[0].open, true, "the summary section is expanded");
  assert.equal(sections[1].open, false, "other sections are folded to their heading");

  order[3].querySelector('[data-action="move-to-top"]').click();
  assert.deepEqual(sent.at(-1), {
    kind: "issue_monitor_queue_move",
    issue_number: 11,
    position: 0,
  });
});

test("Issue #5321: the default board has no open preview", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  assert.equal(body.querySelector(".issue-bridge-root").dataset.previewHidden, "true");
  assert.equal(body.querySelector(".knowledge-detail-pane").hidden, true);
  assert.equal(body.querySelector('[data-action="toggle-issue-preview"]').hidden, true);
});

// --- AC-28: tokens only ----------------------------------------------------

test("AC-28: the Phase 5 CSS uses Operator tokens only", () => {
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  const start = css.indexOf("/* SPEC #3885 Phase 5");
  const end = css.indexOf("/* /SPEC #3885 Phase 5 */");
  assert.ok(start >= 0 && end > start, "the Phase 5 block is delimited");
  const block = css.slice(start, end).replace(/\/\*[\s\S]*?\*\//g, "");
  assert.doesNotMatch(block, /#[0-9a-fA-F]{3,8}\b/, "no raw hex");
  assert.doesNotMatch(block, /\brgba?\(/, "no raw rgb");
  assert.doesNotMatch(block, /\bposition:\s*fixed/, "no private overlay shell");
});

test("Issue #5284: capacity uses a linked badge and Operator tokens without an overlay", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const badge = body.querySelector(".knowledge-monitor-capacity-badge");
  assert.equal(badge?.tagName, "BUTTON");
  assert.equal(badge.getAttribute("aria-haspopup"), "dialog");
  assert.equal(body.querySelector(".knowledge-monitor-capacity"), null);
  assert.equal(body.querySelector(".knowledge-monitor-capacity-warning"), null);
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  const block = css.split("/* Issue #5284: linked status only; diagnostics live in notifications. */")[1]?.split(".issue-new-body")[0];
  assert.ok(block, "linked capacity styles are present");
  assert.match(block, /white-space:\s*nowrap/);
  assert.match(block, /var\(--color-state-needs-input\)/);
  assert.doesNotMatch(block, /#[\da-f]{3,8}\b|\brgba?\(|\bposition:\s*(?:fixed|absolute)/i);
});

// --- Issue #7729 (SPEC #7007 N-2) ------------------------------------------

function selectDetail(state, number, extra = {}) {
  state.selectedNumber = number;
  state.previewHidden = false;
  state.detail = { number, title: `Issue ${number}`, state: "open", labels: [], sections: [], related_works: [], ...extra };
}

test("Issue #8630: queue operations replace the autonomous label toggle", async (t) => {
  const { body, sent, surface, state } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const target = { labels: ["auto-merge"] };
  state.entries = [entry(10, "queued", { queue_position: 1 }), entry(11, "queued", { queue_position: 2, ...target }), entry(12, null)];
  state.baseEntries = state.entries.slice();
  selectDetail(state, 11);
  surface.renderKnowledgeBridge("win-1");

  const operations = () => body.querySelector(".issue-detail-operations");
  assert.equal(operations().getAttribute("aria-label"), "Issue #11 operations");
  const priority = operations().querySelector('[data-operation="priority"]');
  assert.match(priority.textContent, /Position 2 of 2 in the launch queue/);
  assert.deepEqual(
    [...priority.querySelectorAll("[data-action]")].map(node => [node.dataset.action, node.disabled]),
    [["move-to-top", false], ["move-up", false], ["move-down", true]],
  );
  priority.querySelector('[data-action="move-up"]').click();
  assert.deepEqual(sent.at(-1), { kind: "issue_monitor_queue_move", issue_number: 11, position: 0 });

  assert.ok(!operations().querySelector('[data-operation="autonomous"]'));

  // An Issue outside the queue is offered the way in, in the same place.
  selectDetail(state, 12);
  surface.renderKnowledgeBridge("win-1");
  assert.ok(!operations().querySelector('[data-action="set-autonomous-target"]'));
  const backlog = operations().querySelector('[data-operation="priority"]');
  assert.match(backlog.textContent, /Not in the launch queue/);
  backlog.querySelector('[data-action="queue-push"]').click();
  assert.deepEqual(sent.at(-1), { kind: "issue_monitor_queue_push", issue_numbers: [12] });
});


test("Issue #7729 AC-2: the detail opens the current terminal and reaches past sessions", async (t) => {
  const agent = { id: "agent-11", status: "running", linked_issue_number: 11, preset: "agent", session_id: "s-live" };
  const focused = [];
  const agentActivityModel = createUiStateStore({ byIssue: { 11: [{ window_id: agent.id, session_id: agent.session_id }] } },
    { scheduleFrame: run => { run(); return () => {}; } });
  const { body, surface, state } = await makeFixture({
    windows: [agent],
    surface: { agentActivityModel, focusWindowLocally: id => focused.push(id), launchPending: { isPending: () => false } },
  });
  t.after(() => { surface.clearKnowledgeBridgeState("win-1"); agentActivityModel.dispose(); });
  state.entries = [entry(11, "launched"), entry(12, null)];
  state.baseEntries = state.entries.slice();
  selectDetail(state, 11, { related_works: [{ id: "work-1", title: "Work", agents: [{
    agent_id: "codex", session_id: "s-live", sessions: [
      { agent_session_id: "conv-current", is_active: true },
      { agent_session_id: "conv-older", is_active: false },
      { agent_session_id: "conv-oldest", is_active: false },
    ] }] }] });
  surface.renderKnowledgeBridge("win-1");

  const sessions = body.querySelector('.issue-detail-operations [data-operation="sessions"]');
  const open = sessions.querySelector('[data-action="open-terminal"]');
  assert.equal(body.querySelectorAll('.knowledge-detail-pane [data-action="open-window"]').length, 1,
    "the action band keeps the only open-window control");
  assert.equal(open.textContent, "Open terminal");
  open.click();
  assert.deepEqual(focused, ["agent-11"]);
  assert.match(sessions.textContent, /Current session · 2 past sessions/);
  const past = sessions.querySelector('[data-action="show-past-sessions"]');
  const related = body.querySelector(".knowledge-related-works");
  let revealed = 0;
  related.scrollIntoView = () => { revealed += 1; };
  past.click();
  assert.equal(revealed, 1);
  assert.equal(related.getAttribute("tabindex"), "-1");
  assert.equal(body.querySelectorAll(".knowledge-related-session").length, 3);

  selectDetail(state, 12);
  surface.renderKnowledgeBridge("win-1");
  const idle = body.querySelector('.issue-detail-operations [data-operation="sessions"]');
  assert.match(idle.textContent, /No current session · No past sessions/);
  assert.equal(idle.querySelector("[data-action]"), null);
});

test("queue detail provenance follows authoritative terminal queue", async (t) => {
  const { body, surface, state } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued", { queued_by: "operator" })];
  state.selectedNumber = 11;
  state.previewHidden = false;
  state.detail = { number: 11, title: "Issue 11", labels: [], sections: [] };
  surface.applyIssueMonitorStatus({ ...STATUS, terminal_queue: [{ number: 11, queued_by: "auto-refill" }] });
  surface.renderKnowledgeBridge("win-1");
  assert.equal(body.querySelector(".issue-detail-provenance")?.textContent, "Queued by: Earlier version");
});


test("Issue #5321: responsive preview reuses the shared nonmodal dialog primitive and tokens", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const pane = body.querySelector(".knowledge-detail-pane");
  assert.ok(pane.classList.contains("modal-shell"));
  assert.equal(pane.getAttribute("role"), "dialog");
  assert.equal(pane.getAttribute("aria-modal"), "false");
  assert.ok(pane.getAttribute("aria-label"));
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  const block = css.split("/* Issue #5321: compact summary and selection preview. */")[1]?.split("/* /Issue #5321 */")[0];
  assert.ok(block);
  assert.match(block, /@container/);
  assert.match(block, /@container[^}]+\.issue-bridge-root\[data-view-mode="list"\]/, "only the list uses the narrow overlay; Split keeps its two panes");
  assert.doesNotMatch(block, /#[\da-f]{3,8}\b|\brgba?\(|\bposition:\s*(?:fixed|absolute)/i);
});

test("T-7a: current Issue controls explain themselves on focus and hover without acting", async (t) => {
  const { body, document, surface, state, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued", { queue_position: 1, queued_by: "auto-refill" })];
  state.selectedNumber = 11;
  state.previewHidden = false;
  state.detail = { number: 11, title: "Issue 11", labels: [], sections: [] };
  surface.applyIssueMonitorStatus(STATUS);
  surface.renderKnowledgeBridge("win-1");
  const root = body.querySelector(".issue-bridge-root");
  const event = (target, type, extra = {}) => {
    const e = new window.Event(type, { bubbles: true });
    Object.assign(e, extra);
    target.dispatchEvent(e);
  };
  const autonomous = root.querySelector('[data-action="monitor-autonomous"]');
  const before = sent.length;
  event(autonomous, "focusin");
  const popup = document.getElementById(autonomous.getAttribute("aria-describedby"));
  assert.ok(popup, "focused control is associated with its visible explanation");
  assert.equal(popup.getAttribute("role"), "tooltip");
  assert.ok(popup.classList.contains("op-runtime-health-detail"), "reuse the existing popover shell");
  assert.equal(popup.hidden, false);
  assert.match(popup.textContent, /without waiting for human approval/i);
  event(autonomous, "mouseover");
  event(autonomous, "keydown", { key: "Escape" });
  assert.equal(popup.hidden, true, "Escape dismisses without changing focus or settings");
  event(autonomous, "mouseout");
  assert.equal(popup.hidden, true, "pointer departure must not reopen an Escape-dismissed explanation");
  event(autonomous, "focusout");
  let heading = root.querySelector('[data-queue-column="queued"] .issue-queue-heading');
  assert.equal(heading.getAttribute("tabindex"), "0", "static headings are keyboard reachable");
  event(heading, "mouseover");
  assert.equal(popup.hidden, false);
  assert.match(popup.textContent, /launch order/i);
  event(document, "scroll");
  assert.equal(popup.hidden, false, "scrolling the anchor into view keeps its explanation readable");
  event(heading, "mouseout", { relatedTarget: popup });
  assert.equal(popup.hidden, false, "the explanation stays visible while reading it");
  surface.applyIssueMonitorStatus(STATUS);
  assert.equal(popup.hidden, false, "a monitor redraw keeps a hovered explanation readable");
  heading = root.querySelector('[data-queue-column="queued"] .issue-queue-heading');
  assert.equal(heading.getAttribute("aria-describedby"), popup.id, "the redrawn heading owns the visible explanation");
  const at = bottom => { heading.getBoundingClientRect = () => ({ left: 20, right: 220, top: bottom - 30, bottom, width: 200, height: 30 }); };
  at(130);
  event(heading, "mouseover");
  assert.equal(popup.style.top, "129px");
  event(popup, "mouseenter");
  at(168);
  surface.applyIssueMonitorStatus({ ...STATUS, queue_len: 9 });
  assert.equal(popup.style.top, "129px", "an explanation stays under the pointer that reads it");
  event(popup, "mouseleave");
  event(heading, "mouseover");
  assert.equal(popup.style.top, "167px", "it follows the heading again afterwards");
  event(heading, "mouseout");
  event(popup, "mouseleave");
  assert.equal(popup.hidden, true);
  event(heading, "focusin");
  assert.match(popup.textContent, /launch order/i, "focus exposes the same explanation as hover");
  assert.equal(sent.length, before, "reading explanations sends no control messages");
  for (const selector of [
    '.knowledge-monitor-pill', '[data-metric="active"]', '[data-metric="queue"]',
    '[data-action="monitor-settings"]', '[data-role="monitor-state"]',
    '[data-action="close-issue-preview"]', '.issue-detail-provenance',
  ]) {
    assert.ok(root.querySelector(selector)?.getAttribute("aria-description"), `${selector} has an accessible explanation`);
  }
  const select = root.querySelector('.knowledge-row[data-issue-number="11"] .knowledge-row-select');
  const pill = root.querySelector('.knowledge-monitor-pill');
  assert.equal(pill.tagName, "SPAN", "read-only status remains keyboard reachable for its explanation");
  assert.equal(pill.getAttribute("aria-disabled"), "true", "no notification action is available");
  pill.click();
  assert.equal(sent.length, before, "an unavailable notification action sends no control messages");
  assert.match(select.getAttribute("aria-description"), /earlier version of gwt/i);
  assert.equal(select.querySelectorAll('[tabindex="0"]').length, 0, "no extra tab stops inside a button");
  event(heading, "focusout");
  event(heading, "mouseover");
  event(document, "keydown", { key: "Escape" });
  assert.equal(popup.hidden, true, "Escape also dismisses a hovered explanation when focus is outside the window");
  event(document, "scroll");
  assert.equal(popup.hidden, true, "scrolling cannot reopen a dismissed explanation");
  const selectBadge = select.querySelector(".knowledge-row-badge");
  event(selectBadge, "mouseover");
  event(selectBadge, "mouseout", { relatedTarget: select });
  assert.equal(popup.hidden, false, "moving from a badge through its card keeps the explanation readable");
  event(select, "mouseout", { relatedTarget: popup });
  assert.equal(popup.hidden, false, "card explanation is reachable beyond the card's actions");
  event(popup, "mouseleave");
  event(heading, "mouseover");
  event(heading, "pointerdown");
  assert.equal(popup.hidden, true, "beginning a pointer action dismisses the explanation");
  event(heading, "focusin");
  assert.equal(popup.hidden, true, "pointer-derived focus cannot reopen an explanation over the next action");
  event(document, "pointerup");
  event(heading, "mouseover", { buttons: 1 });
  assert.equal(popup.hidden, true, "pointer movement with a held button cannot obstruct dragging");
  event(heading, "dragstart");
  event(heading, "mouseover");
  assert.equal(popup.hidden, true, "native dragging suppresses hover explanations");
  event(heading, "dragend");
  event(heading, "mouseover");
  assert.equal(popup.hidden, false, "hover explanations resume after the drag");
  event(heading, "mouseout");
  const returned = root.querySelector('.knowledge-row[data-issue-number="11"] .knowledge-row-select');
  let focused = 0;
  returned.focus = () => { focused += 1; event(returned, "focusin"); };
  root.querySelector('[data-action="close-issue-preview"]').click();
  assert.equal(focused, 1, "closing the detail returns to its row");
  event(returned, "mouseover");
  event(returned, "mouseout");
  assert.equal(popup.hidden, true, "the returned focus opens no explanation over the list");
  surface.clearKnowledgeBridgeState("win-1");
  assert.equal(popup.isConnected, false, "closing a window removes its detached explanation");
});

test("T-7a: known monitor, agent and Work states explain their meaning", async (t) => {
  const agent = { id: "agent-12", status: "running", placement: { kind: "issue_preview", issue_window_id: "win-1", issue_number: 12 } };
  const { body, document, surface, state } = await makeFixture({
    windows: [agent],
    surface: {
      agentActivityModel: createUiStateStore({ byIssue: { 12: [{ window_id: agent.id }] }, count: 1,
        issueCount: 1, pmCount: 0, snapshot: { observed_at: "2026-10-24T14:00:00Z" } }),
      getActiveWorkProjection: () => ({ active_works: [{ id: "work-13" }] }),
      workAttentionFor: () => ({ lane: "paused" }),
    },
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "not_ready"), entry(12, null), entry(13, null, { related_work_refs: [{ id: "work-13" }] })];
  surface.renderKnowledgeBridge("win-1");
  for (const [number, meaning] of [[11, /launch requirements/i], [12, /agent is working/i], [13, /work is paused/i]]) {
    const select = body.querySelector(`.knowledge-row[data-issue-number="${number}"] .knowledge-row-select`);
    assert.match(select.getAttribute("aria-description"), meaning);
  }
  state.selectedNumber = 12;
  state.previewHidden = false;
  state.issueDetailView = "output";
  state.detail = { number: 12, title: "Issue 12", sections: [] };
  for (const [viewMode, selector] of [["list", ".issue-preview .knowledge-monitor-chip"], ["split", ".issue-split-pair .knowledge-row-badge"]]) {
    state.viewMode = viewMode;
    surface.renderKnowledgeBridge("win-1");
    const badge = body.querySelector(selector);
    assert.equal(badge?.getAttribute("tabindex"), "0", `${viewMode} status is keyboard reachable`);
    badge.dispatchEvent(new window.Event("focusin", { bubbles: true }));
    assert.match(document.getElementById(badge.getAttribute("aria-describedby"))?.textContent, /agent is working/i);
  }
});

test("T-7a: two Issue windows keep independent explanation identities and cleanup", async (t) => {
  const { body, document, surface } = await makeFixture();
  const second = document.createElement("div");
  document.body.appendChild(second);
  surface.mountKnowledgeWindow({ id: "win-2", preset: "issue" }, second);
  t.after(() => { surface.clearKnowledgeBridgeState("win-1"); surface.clearKnowledgeBridgeState("win-2"); });
  const focus = target => target.dispatchEvent(new window.Event("focusin", { bubbles: true }));
  const firstControl = body.querySelector('[data-action="monitor-autonomous"]');
  const secondControl = second.querySelector('[data-role="monitor-state"]');
  focus(firstControl);
  focus(secondControl);
  const firstId = firstControl.getAttribute("aria-describedby");
  const secondId = secondControl.getAttribute("aria-describedby");
  assert.ok(firstId && secondId);
  assert.notEqual(firstId, secondId);
  surface.clearKnowledgeBridgeState("win-1");
  assert.equal(document.getElementById(firstId), null);
  assert.match(document.getElementById(secondId)?.textContent, /queued issues/i);
});

test("T-7b.2a: tier chips show only reported minimums and agent failures with attempt history", async (t) => {
  const { body, surface, state } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued"), entry(12, "queued"), entry(13, "queued")];
  surface.applyIssueMonitorStatus({ ...STATUS, tier_facts: [
    { issue_number: 11, recorded_launch_tier: 0, history_floor: 2, minimum_tier_override: 0,
      agent_failures: 2, next_minimum_tier: 2 },
    { issue_number: 12, history_floor: 2, minimum_tier_override: 1, agent_failures: 9, next_minimum_tier: 2 },
    { issue_number: 13, recorded_landing_tier: 0, history_floor: 1, agent_failures: 1 },
  ] });
  const chips = number => [...body.querySelectorAll(`[data-issue-number="${number}"] [data-kind="tier"]`)];
  assert.deepEqual(chips(11).map(node => node.textContent), ["Min tier 0", "2 agent failures"]);
  assert.match(chips(11)[1].getAttribute("aria-description"), /Failures do not increase reasoning effort/);
  assert.deepEqual(chips(12), [], "override and counters alone do not prove launch-attempt history");
  assert.deepEqual(chips(13).map(node => node.textContent), ["1 agent failure"], "no invented next tier or Fixed from history floor");
  for (const chip of [...chips(11), ...chips(13)]) {
    assert.ok(chip.classList.contains("knowledge-monitor-chip"), "reuse the Operator chip primitive");
    assert.equal(chip.hasAttribute("tabindex"), false, "no nested tab stop inside the row button");
    assert.ok(chip.getAttribute("aria-description"));
  }
  const select = body.querySelector('[data-issue-number="11"] .knowledge-row-select');
  assert.match(select.getAttribute("aria-description"), /zero-based/);
  assert.match(select.getAttribute("aria-description"), /minimum.*not.*lock/i);
  assert.match(select.getAttribute("aria-description"), /availability.*higher/i);
  assert.doesNotMatch(select.getAttribute("aria-description"), /currently running|successfully started/i);
  surface.applyIssueMonitorStatus({ ...STATUS });
  assert.equal(body.querySelectorAll('[data-kind="tier"]').length, 0, "omitted facts clear stale chips");
});

test("Issue #4499: next tier and per-Issue raise use confirmed selection and CAS without inventing history", async (t) => {
  const { body, surface, state, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued"), entry(12, "queued")];
  state.selectedNumber = 11;
  state.previewHidden = false;
  state.detail = { number: 11, title: "Issue 11", labels: [], sections: [
    { title: "Description", content: { type: "markdown", body: "Issue body" } },
    { title: "Acceptance criteria", content: { type: "markdown", body: "- [ ] AC-1: expected behavior" } },
  ] };
  const facts = { issue_number: 11, tier_count: 3, next_minimum_tier: 0,
    next_launch: { tier: 1, agent_id: "claude", model: "sonnet", reasoning: "medium" } };
  const report = value => surface.applyIssueMonitorStatus({ ...STATUS, tier_config_token: "observed-config", tier_facts: [value] });
  report(facts);
  assert.equal(body.querySelector('[data-issue-number="11"] [data-key="tier-next"]')?.textContent, "Next tier 1");
  assert.equal(body.querySelector('[data-issue-number="12"] [data-key="tier-next"]'), null);
  const preview = () => body.querySelector(".issue-detail-tier");
  assert.match(preview()?.textContent || "", /claude.*sonnet.*medium/);
  assert.match(preview().textContent, /launch-time checks/i);
  preview().querySelector('[data-action="raise-issue-tier"]').click();
  assert.deepEqual(sent.at(-1), { kind: "set_issue_monitor_tier", issue_number: 11, tier: 2, expected_config_token: "observed-config" });
  assert.match(preview().textContent, /Next tier 1/, "sending does not optimistically change the selected tier");
  const readingBody = body.querySelector(".issue-detail-body");
  readingBody.scrollTop = 90;
  const acceptance = [...readingBody.querySelectorAll("details")].at(-1);
  acceptance.open = true;
  report({ ...facts, minimum_tier_override: 2, next_launch: { ...facts.next_launch, tier: 2 } });
  assert.ok(body.querySelector(".issue-detail-body") === readingBody, "tier confirmation retains the connected body");
  assert.equal(acceptance.open, true);
  assert.equal(readingBody.scrollTop, 90);
  assert.match(preview().textContent, /Next tier 2/, "unchanged detail rerenders after confirmed tier changes");
  assert.equal(preview().querySelector('[data-action="raise-issue-tier"]').disabled, true);
  assert.match(preview().textContent, /Highest configured tier/i);
  state.issueDetailView = "output";
  surface.renderKnowledgeBridge("win-1");
  assert.match(preview().textContent, /Next tier 2/, "Output keeps the same tier controls");
  report({ ...facts, next_launch: undefined, next_launch_unavailable_reason: "Every provider is held" });
  assert.match(preview().textContent, /Every provider is held/);
  assert.equal(preview().querySelector('[data-action="raise-issue-tier"]').disabled, true);
});

test("Issue #4499: running profile is separate from next-tier overrides in both preview tabs", async (t) => {
  const agent = { id: "agent-11", session_id: "session-11", status: "running", linked_issue_number: 11 };
  const agentActivityModel = createUiStateStore({ byIssue: { 11: [{ window_id: agent.id, session_id: agent.session_id }] } },
    { scheduleFrame: run => { run(); return () => {}; } });
  const windowCatalogModel = createUiStateStore({ catalog: {
    appState: { tabs: [{ workspace: { windows: [agent, { id: "win-1" }] } }] }, runtimeStates: {},
  } }, { scheduleFrame: run => { run(); return () => {}; } });
  const { body, surface, state } = await makeFixture({ surface: { windowCatalogModel, agentActivityModel } });
  t.after(() => { surface.clearKnowledgeBridgeState("win-1"); windowCatalogModel.dispose(); agentActivityModel.dispose(); });
  state.entries = [entry(11, "launched")]; state.selectedNumber = 11; state.previewHidden = false;
  state.detail = { number: 11, title: "Issue 11", labels: [], sections: [] };
  surface.applyIssueMonitorStatus({ ...STATUS, tier_config_token: "config", tier_facts: [{ issue_number: 11, tier_count: 3,
    next_launch: { tier: 1, agent_id: "claude", model: "sonnet", reasoning: "medium" },
    confirmed_launch: { tier: 0, window_id: agent.id, delivery_id: "delivery-11",
      profile: { agent_id: "codex", model: "gpt-6-luna", reasoning: "low" } },
  }] });
  for (const view of ["issue", "output"]) {
    state.issueDetailView = view; surface.renderKnowledgeBridge("win-1");
    assert.match(body.querySelector(".issue-detail-tier")?.textContent || "", /Running tier 0.*codex.*gpt-6-luna.*low/);
    assert.match(body.querySelector(".issue-detail-tier").textContent, /next launch/i);
  }
  agentActivityModel.update(() => ({ byIssue: {} }));
  assert.ok(!body.querySelector('[data-key="tier-running"]'), "a stale running window without current activity cannot prove a running tier");
  assert.doesNotMatch(body.querySelector(".issue-detail-tier").textContent, /Running tier|gpt-6-luna/);
  agentActivityModel.update(() => ({ byIssue: { 11: [{ window_id: agent.id, session_id: agent.session_id }] } }));
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog, runtimeStates: { [agent.id]: "stopped" } } }));
  assert.doesNotMatch(body.querySelector(".issue-detail-tier").textContent, /Running tier|gpt-6-luna/);
});

test("Issues list bursts render once while controls and notifications stay synchronous", async (t) => {
  const frames = new Set();
  let renders = 0;
  const { body, surface, state, reported, resolved, sent } = await makeFixture({ surface: {
    scheduleFrame(run) { frames.add(run); return () => frames.delete(run); },
    renderOtherWork() { renders++; },
  } });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued")];
  surface.renderKnowledgeBridge("win-1");
  const row = body.querySelector(".knowledge-row");
  const before = surface.issueMonitorModel.read();
  renders = 0;
  for (let i = 0; i < 50; i++) {
    surface.applyIssueMonitorStatus({ ...STATUS, enabled: false, queue_len: i,
      last_error: i === 0 ? "Transient error" : "", tier_facts: [{ issue_number: 11,
        recorded_launch_tier: 0, minimum_tier_override: i,
      }],
    });
    surface.applyIssueMonitorInbox([{ issue: { number: 11 }, state: i % 2 ? "launched" : "queued" }]);
  }
  assert.equal(surface.issueMonitorModel.read().status.queue_len, 49);
  assert.equal(surface.issueMonitorModel.read().inboxByIssue[11].state, "launched");
  assert.equal(before.status.queue_len, 0, "previous snapshots remain immutable");
  assert.ok(reported.some(error => error.details === "Transient error"), "transient errors are not coalesced away");
  assert.ok(resolved.includes(monitorDiagnostic({ message: "Transient error" }).key), "error recovery stays synchronous");
  assert.equal(body.querySelector('[data-metric="queue"]').textContent, "Queue 49", "independent controls stay current");
  assert.equal(body.querySelector('[data-metric="active"]').textContent, "Active —", "inbox updates cannot prove local child liveness");
  body.querySelector('[data-action="monitor-autonomous"]').click();
  assert.ok(sent.some(message => message.kind === "set_issue_monitor_autonomous_mode"));
  assert.equal(renders, 0, "Issues receipts wait for the shared frame before rendering the list");
  assert.equal(body.querySelector(".knowledge-row"), row);
  assert.equal(frames.size, 1);
  for (const run of [...frames]) { frames.delete(run); run(); }
  assert.equal(renders, 1, "status and inbox use the same latest render");
  assert.match(body.querySelector(".knowledge-row").textContent, /Min tier 49/);
  assert.ok(body.querySelector('[data-queue-column="backlog"] [data-issue-number="11"]'));
  surface.applyIssueMonitorStatus({ ...STATUS, queue_len: 50 });
  body.querySelector(".knowledge-row-select").click();
  assert.equal(state.selectedNumber, 11, "selection stays synchronous with a pending frame");
  surface.applyIssueMonitorQueueResult({ operation: "move", issue_numbers: [11] });
  assert.match(body.textContent, /queue order updated/, "queue replies do not wait for a frame");
  surface.clearKnowledgeBridgeState("win-1");
  assert.equal(frames.size, 0, "closing cancels the pending view");
  assert.equal(surface.knowledgeBridgeStateMap.has("win-1"), false);
});

test("Issue catalog bursts render the latest snapshot once and cancel on close", async (t) => {
  const frames = new Set();
  const catalog = { appState: { tabs: [{ workspace: { windows: [
    { id: "agent-11", status: "running", linked_issue_number: 11 },
  ] } }] }, runtimeStates: {} };
  const model = createUiStateStore({ catalog }, { scheduleFrame(run) {
    frames.add(run);
    return () => frames.delete(run);
  } });
  let rows = 0;
  const { body, surface, state, sent } = await makeFixture({ surface: {
    windowCatalogModel: model,
    createNode(tag, className, text) {
      if (className === "knowledge-row") rows++;
      const node = document.createElement(tag);
      if (className) node.className = className;
      if (text != null) node.textContent = String(text);
      return node;
    },
  } });
  t.after(() => { surface.clearKnowledgeBridgeState("win-1"); model.dispose(); });
  state.entries = [entry(11, "launched")];
  surface.applyIssueMonitorStatus({ ...STATUS, tier_facts: [{ issue_number: 11,
    confirmed_launch: { tier: 0, window_id: "agent-11", delivery_id: "delivery-11" },
  }] });
  const previous = model.read();
  const row = body.querySelector(".knowledge-row");
  rows = 0;
  model.update(current => ({ catalog: { ...current.catalog, focusedId: "win-1", version: 1 } }));
  assert.equal(frames.size, 0, "unrelated focus changes do not render Issues");
  for (let i = 0; i < 50; i++) model.update(current => ({ catalog: {
    ...current.catalog, runtimeStates: { "agent-11": i % 2 ? "idle" : "running" },
  } }));
  assert.equal(model.read().catalog.runtimeStates["agent-11"], "idle", "model commits synchronously");
  assert.deepEqual(previous.catalog.runtimeStates, {}, "prior snapshots remain immutable");
  assert.equal(rows, 0, "catalog receipts wait for the shared frame");
  assert.equal(body.querySelector(".knowledge-row"), row);
  assert.equal(frames.size, 1);
  for (const run of [...frames]) { frames.delete(run); run(); }
  assert.equal(rows, 1, "only the latest runtime presentation is built");
  assert.equal(body.querySelector('[data-key="tier-running"]'), null);
  model.update(current => ({ catalog: { ...current.catalog, runtimeStates: { "agent-11": "running" } } }));
  body.querySelector(".knowledge-row-select").click();
  assert.equal(state.selectedNumber, 11, "local selection stays synchronous while a frame is held");
  assert.ok(sent.some(message => message.kind === "select_knowledge_bridge_entry" && message.number === 11));
  assert.equal(body.querySelector(".knowledge-row-select").getAttribute("aria-current"), "true", "displayed Issue remains the selected action target");
  surface.clearKnowledgeBridgeState("win-1");
  assert.equal(frames.size, 0, "closing cancels the pending frame");
  assert.equal(surface.knowledgeBridgeStateMap.has("win-1"), false);
});

test("T-7b.2b.2: Running tier follows exact confirmation and raw catalog runtime", async (t) => {
  const agent = { id: "agent-11", status: "running", linked_issue_number: 11 };
  const windowCatalogModel = createUiStateStore({ catalog: {
    appState: { tabs: [{ workspace: { windows: [agent, { id: "win-1", z_index: 1 }] } }] }, runtimeStates: {},
  } }, { scheduleFrame: run => { run(); return () => {}; } });
  const { body, surface, state } = await makeFixture({ surface: { windowCatalogModel } });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "launched")];
  const facts = { issue_number: 11, confirmed_launch: { tier: 0, window_id: agent.id, delivery_id: "delivery-11" } };
  const report = value => surface.applyIssueMonitorStatus({ ...STATUS, tier_facts: [value] });
  const chip = () => body.querySelector('[data-key="tier-running"]');
  report(facts);
  assert.equal(chip()?.textContent, "Running tier 0", "confirmation itself proves a launch, without recorded history");
  const selectedRow = body.querySelector(".knowledge-row-select");
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog, focusedId: "win-1", version: 1 } }));
  assert.ok(body.querySelector(".knowledge-row-select") === selectedRow, "focusing the Issues window must preserve the click target");
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog,
    appState: { tabs: [{ workspace: { windows: [agent, { id: "win-1", z_index: 2 }] } }] },
  } }));
  assert.ok(body.querySelector(".knowledge-row-select") === selectedRow, "the server focus response must preserve the pressed row");
  assert.ok(chip().classList.contains("knowledge-monitor-chip"));
  assert.equal(chip().hasAttribute("tabindex"), false);
  assert.match(body.querySelector(".knowledge-row-select").getAttribute("aria-description"), /acknowledged.*zero-based.*running/i);
  report({ ...facts, recorded_launch_tier: 2 });
  assert.equal(chip()?.textContent, "Running tier 0", "history never replaces exact tier");
  for (const status of ["stopped", "unknown", "", "starting", "idle", "waiting", "error"]) {
    windowCatalogModel.update(model => ({ catalog: { ...model.catalog, runtimeStates: { [agent.id]: status } } }));
    assert.equal(chip(), null, `${status || "empty"} raw state overrides persisted running`);
  }
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog, runtimeStates: { [agent.id]: "running" } } }));
  assert.equal(chip()?.textContent, "Running tier 0");
  report({ ...facts, confirmed_launch: { ...facts.confirmed_launch, window_id: "different-agent" } });
  assert.equal(chip(), null, "another running window for this issue cannot prove the confirmation");
  report({ ...facts, confirmed_launch: { ...facts.confirmed_launch, delivery_id: "" } });
  assert.equal(chip(), null, "incomplete confirmation fails closed");
  report(facts);
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog,
    appState: { tabs: [{ workspace: { windows: [{ ...agent, linked_issue_number: 12 }] } }] },
  } }));
  assert.equal(chip(), null, "a replaced issue identity clears Running");
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog,
    appState: { tabs: [{ workspace: { windows: [] } }] },
  } }));
  assert.equal(chip(), null, "removed windows cannot remain Running");
  surface.applyIssueMonitorStatus(STATUS);
  assert.doesNotMatch(body.querySelector(".knowledge-row-select").getAttribute("aria-description"), /acknowledged/i);
  surface.clearKnowledgeBridgeState("win-1");
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog, runtimeStates: {} } }));
  assert.equal(surface.knowledgeBridgeStateMap.has("win-1"), false, "catalog subscription is disposed with the window");
});

test("T-7a: explanation styling extends the shared popover with Operator tokens", () => {
  const css = readFileSync(resolve(here, "../styles/components.css"), "utf8");
  const block = css.match(/\/\* SPEC-4777 T-7a explanations \*\/([\s\S]*?)\/\* \/SPEC-4777 T-7a \*\//)?.[1];
  assert.ok(block, "the targeted explanation styling exists");
  assert.match(block, /var\(--font-body\)/);
  assert.match(block, /var\(--type-sm\)/);
  assert.doesNotMatch(block, /#[0-9a-fA-F]{3,8}\b|\brgba?\(|position:\s*fixed/);
  const tokens = readFileSync(resolve(here, "../styles/tokens.css"), "utf8")
    + readFileSync(resolve(here, "../styles/typography.css"), "utf8");
  for (const [, name] of block.matchAll(/var\((--[a-z-]+)\)/g)) {
    assert.ok(tokens.includes(`${name}:`), `${name} is a defined Operator token`);
  }
});
