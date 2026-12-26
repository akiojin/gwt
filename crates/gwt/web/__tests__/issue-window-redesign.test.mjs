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
import { openTasksMenu } from "./knowledge-surface-module.mjs";
import { typeInto } from "./type-into.mjs";

const here = dirname(fileURLToPath(import.meta.url));

const importSurfaceModule = () => import("../knowledge-kanban-surface.js");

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
  const opened = [];
  const windowMap = new Map([[windowData.id, body]]);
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
    windowMap,
    workspaceWindowById: (id) => (id === windowData.id ? windowData : null),
    getWorkspaceWindows: () => [windowData, ...(options.windows || [])],
    ...(options.issueThemes ? { issueThemes: options.issueThemes, taskAddedModel: options.taskAddedModel } : {}),
    pendingIndexOpenTargetsByPreset: new Map(),
    knowledgeKindForPreset: () => "issue",
    focusWindowLocally() {},
    sendWindowFocus() {},
    focusOrSpawnPreset() {},
    openIssueLaunchWizard() {},
    launchPending: {},
    reportSurfaceError: (error) => reported.push(error),
    resolveSurfaceError: (key) => resolved.push(key),
    openSurfaceNotice: (key) => { opened.push(key); return true; },
    projectAutonomy: () => ({ autonomy: { monitor_enabled: true, pm_paused: false, active_agents: 0 } }),
    ...options.surface,
  });
  surface.mountKnowledgeWindow(windowData, body);
  const state = surface.knowledgeBridgeStateMap.get("win-1");
  return { body, document, mod, sent, surface, state, reported, resolved, opened, windowMap };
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

// The key of the failure the "Details" button on the run bar opens, or "".
function failureShown({ body, opened }) {
  const button = body.querySelector('[data-action="monitor-diagnostics"]');
  button?.click();
  return button ? opened.at(-1) : "";
}

// --- T-032 / AC-23 ---------------------------------------------------------

test("AC-23: the switch, the search and the filters stand above the tasks and nothing else does", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  surface.applySchedulerStatus(STATUS);
  const screen = body.querySelector(".tasks-screen");
  assert.ok(screen.children[0].matches(".task-run") && screen.children[1].matches(".task-bar"));
  for (const gone of [
    ".knowledge-monitor-bar", ".knowledge-status", ".workspace-toolbar", ".knowledge-monitor-max-active",
    '[data-action="monitor-toggle"]', '[data-action="monitor-auto-apply"]', '[data-action="monitor-autonomous"]',
  ]) assert.ok(!body.querySelector(gone), `${gone} is not on the screen`);
  assert.ok(screen.querySelector('.task-bar [data-action="issue-new"]'));
});

test("AC-23: labelled settings holds the settings copy and the held fallback in its tooltip", async (t) => {
  const { body, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const gear = body.querySelector('[data-action="monitor-settings"]');

  surface.applySchedulerStatus({
    ...STATUS,
    effective_launch_profile: {
      agent_id: "claude",
      summary: "claude / opus / high",
      reason: "codex held until 2026-09-21T08:41:00Z",
    },
  });
  assert.match(gear.title, /^Agent settings Saved: codex \/ gpt-5 \/ high/);
  assert.match(gear.title, /Launching with claude \/ opus \/ high \(codex held until 2026-09-21T08:41:00Z\)/);

  surface.applySchedulerStatus(STATUS);
  assert.equal(gear.title, "Agent settings Saved: codex / gpt-5 / high");
});

test("AC-23: reading from GitHub again says when it was last read", async (t) => {
  const { body, sent, surface } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const loads = () => sent.filter((message) => message.kind === "load_knowledge_bridge");
  surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue",
    request_id: loads()[0].request_id, entries: [entry(1, "queued", { queue_position: 1 }), entry(2, null)],
    selected_number: null, empty_message: "", refresh_enabled: true });
  let label;
  body.addEventListener("click", ({ target }) => { label = target.closest('[data-action="refresh-knowledge"]')?.textContent ?? label; }, true);
  await openTasksMenu(body, '[data-action="refresh-knowledge"]');
  assert.match(label, /^Read from GitHub againLast read \d{2}:\d{2}/);
  assert.equal(loads().length, 2);
  assert.equal(loads()[1].refresh, true);
});

test("Issue #5321: only a current failure is offered; waiting and stopped history are not", async (t) => {
  const page = await makeFixture();
  const { surface } = page;
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  for (const [status, key] of [
    [{ enabled: false, state: "disabled", last_error: "old error", agent_blackout: "old blackout" }, ""],
    [{ state: "idle", active_count: 0, queue_len: 0, last_error: "old error" }, ""],
    [{ active_count: 2 }, ""],
    [{ state: "quota_hold", quota_hold: { provider: "codex", reset_at: "2099-01-01T00:00:00Z" }, agent_blackout: "held provider" }, ""],
    [{ state: "active", last_error: "old issue failure" }, ""],
    [{ state: "error", last_error: "scan failed" }, monitorDiagnostic({ message: "scan failed" }).key],
  ]) {
    surface.applySchedulerStatus({ ...STATUS, agent_blackout: null, last_error: null, quota_hold: null, ...status });
    assert.equal(failureShown(page), key);
  }
});

// --- T-033 / AC-24 ---------------------------------------------------------

test("AC-24: + Task adds a task with its words, its theme and its place in the queue", async (t) => {
  const taskAddedModel = createUiStateStore({ reply: {} });
  const answer = reply => taskAddedModel.update(() => ({ reply }));
  const { body, document, sent, surface } = await makeFixture({
    taskAddedModel, issueThemes: () => ({ themes: [{ number: 70, title: "Refresh", status: "in_progress", issues: [] }, { number: 71, title: "Old", status: "stopped", issues: [] }],
      truncated: false, completedToday: null }),
  });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  body.querySelector('[data-action="issue-new"]').click();

  const backdrop = document.querySelector(".modal-backdrop.issue-new-popover");
  assert.ok(backdrop.classList.contains("open"));
  const dialog = backdrop.querySelector(".modal-shell");
  assert.equal(dialog.getAttribute("role"), "dialog");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.ok(dialog.getAttribute("aria-labelledby"));
  for (const part of [".modal-header", ".modal-body", ".modal-footer"]) assert.ok(dialog.querySelector(part), part);
  const field = name => dialog.querySelector(`[data-role="issue-new-${name}"]`);
  const submit = () => dialog[Object.keys(dialog).find(key => key.startsWith("__reactProps$"))].onSubmit({ preventDefault() {} });
  const asked = () => sent.filter(message => message.kind === "add_task");

  // An empty title sends nothing. Only open themes take tasks.
  submit();
  assert.deepEqual(asked(), []);
  assert.deepEqual([...field("theme").querySelectorAll("option")].map(option => option.textContent), ["None", "Refresh"]);

  typeInto(field("title"), "  Search the logs  ");
  typeInto(field("body"), "Find a word.");
  field("theme")[Object.keys(field("theme")).find(key => key.startsWith("__reactProps$"))].onChange({ target: { value: "70" } });
  // Add is off while it waits, so the dialog takes the focus and Escape still closes it.
  let kept = false;
  dialog.focus = () => { kept = true; };
  Object.defineProperty(document, "activeElement", { configurable: true, value: dialog.querySelector('[data-action="issue-new-register"]') });
  submit();
  assert.ok(kept);
  delete document.activeElement;
  assert.deepEqual(asked(), [{ kind: "add_task", request_id: 1, title: "Search the logs", body: "Find a word.", theme: 70, queue: true }]);
  // A second press while GitHub answers adds no second task.
  submit();
  assert.equal(asked().length, 1);
  assert.ok(backdrop.classList.contains("open"), "it waits for the answer");
  for (const name of ["title", "body", "theme", "queue"]) assert.ok(field(name).hasAttribute("disabled"), `${name} waits too`);
  // Closed meanwhile, a refusal still reaches the person.
  dialog.querySelector('[data-action="issue-new-cancel"]').click();
  assert.equal(backdrop.classList.contains("open"), false);

  answer({ kind: "task_added", request_id: 1, error: "Theme #70 is closed, so no Issue was put under it." });
  assert.match(dialog.querySelector("[role=alert]").textContent, /is closed/);
  assert.ok(backdrop.classList.contains("open"));
  assert.equal(field("body").value, "Find a word.", "a refusal loses nothing");
  submit();
  answer({ kind: "task_added", request_id: 1, task: { number: 11, title: "Old answer", warnings: [] } });
  assert.ok(backdrop.classList.contains("open"), "an answer to an older request changes nothing");
  answer({ kind: "task_added", request_id: 2, task: { number: 12, title: "Search the logs", theme: 70, warnings: ["A warning."] } });
  assert.equal(backdrop.classList.contains("open"), false);
  assert.equal(body.querySelector(".issue-queue-feedback").textContent, "Added #12 to “Refresh”. A warning.");
  // The new task opens, and its number in the list opens it again.
  const opened = () => sent.filter(({ kind }) => kind === "select_knowledge_bridge_entry").map(({ number }) => number);
  assert.deepEqual(opened(), [12]);
  body.querySelector(".tasks-screen .issue-queue-feedback button").click();
  assert.deepEqual(opened(), [12, 12]);

  body.querySelector('[data-action="issue-new"]').click();
  assert.equal(field("title").value, "", "the dialog opens empty again");
  typeInto(field("title"), "Half written");
  dialog.querySelector('[data-action="issue-new-cancel"]').click();
  body.querySelector('[data-action="issue-new"]').click();
  assert.equal(field("title").value, "Half written", "closing it by mistake loses nothing");

  surface.handleKnowledgeTransportChange(true);
  submit();
  surface.handleKnowledgeTransportChange(false);
  assert.match(dialog.querySelector("[role=alert]").textContent, /connection to gwt was lost/);
  assert.equal(field("title").value, "Half written");
  surface.handleKnowledgeTransportChange(true);
  submit();
  assert.equal(asked().length, 4, "the person adds it again, not the page");
});

// --- T-034 / AC-24 ---------------------------------------------------------

test("AC-24: a monitor error offers its center item without adding a row", async (t) => {
  const page = await makeFixture();
  const { body, surface, reported } = page;
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const root = body.querySelector(".tasks-screen");
  const childCount = root.childElementCount;

  surface.applySchedulerStatus({
    ...STATUS,
    state: "error",
    last_error: "issue #3785: scan failed\nstack line",
  });
  assert.deepEqual(reported, [], "gwt keeps the notice of it");
  assert.equal(failureShown(page), monitorDiagnostic({ message: "issue #3785: scan failed\nstack line" }).key);
  assert.equal(root.childElementCount, childCount, "no row is added to the screen");
});

test("AC-24: a fleet outage is announced through the button and the center, not a banner row", async (t) => {
  const page = await makeFixture();
  const { surface, reported, resolved } = page;
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  const outage = "No implementation agent has been running for 1800s while 9 issue(s) were runnable";

  surface.applySchedulerStatus({ ...STATUS, agent_blackout: outage });
  assert.deepEqual(reported, [], "gwt keeps the notice of it");
  assert.equal(failureShown(page), "issue-monitor:agent_blackout");

  surface.applySchedulerStatus(STATUS);
  assert.equal(failureShown(page), "");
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

test("AC-25: the detail pane renders in FR-023 order ", async (t) => {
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
  assert.equal(pill.textContent, "Queued");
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
  assert.equal(sections[0].hasAttribute("open"), true, "the summary section is expanded");
  assert.equal(sections[1].hasAttribute("open"), false, "other sections are folded to their heading");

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

test("Issue #5284: linked notices use Operator tokens without an overlay", () => {
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  const block = css.split("/* Issue #5284: linked status only; diagnostics live in notifications. */")[1]?.split("/* /Issue #5284 */")[0];
  assert.ok(block, "linked notice styles are present");
  assert.match(block, /white-space:\s*nowrap/);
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
  assert.equal(operations().getAttribute("aria-label"), "Task #11 operations");
  const priority = operations().querySelector('[data-operation="priority"]');
  assert.match(priority.textContent, /Position 2 of 2 in the launch queue/);
  assert.deepEqual(
    [...priority.querySelectorAll("[data-action]")].map(node => [node.dataset.action, node.disabled]),
    [["move-up", false], ["move-down", true]],
  );
  // Each action has one button: "Move to top" stands in the band above.
  assert.equal(body.querySelectorAll('.issue-detail-actions > [data-action="move-to-top"]').length, 1);
  priority.querySelector('[data-action="move-up"]').click();
  assert.deepEqual(sent.at(-1), { kind: "issue_monitor_queue_move", issue_number: 11, position: 0 });

  assert.ok(!operations().querySelector('[data-operation="autonomous"]'));

  // A task outside the queue is offered the way in once, in the band.
  selectDetail(state, 12);
  surface.renderKnowledgeBridge("win-1");
  assert.ok(!operations().querySelector('[data-action="set-autonomous-target"]'));
  const backlog = operations().querySelector('[data-operation="priority"]');
  assert.match(backlog.textContent, /Not in the launch queue/);
  assert.equal(backlog.querySelector("[data-action]"), null);
  const push = body.querySelectorAll('[data-action="queue-push"]');
  assert.equal(push.length, 1);
  push[0].click();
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
  surface.applySchedulerStatus({ ...STATUS, terminal_queue: [{ number: 11, queued_by: "auto-refill" }] });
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
  const block = css.split("/* Issue #5321: selection preview. */")[1]?.split("/* /Issue #5321 */")[0];
  assert.ok(block);
  assert.match(block, /@container/);
  assert.match(block, /@container[^}]+\.issue-bridge-root\[data-view-mode="split"\]/, "two panes become one where they do not fit");
  assert.doesNotMatch(block, /#[\da-f]{3,8}\b|\brgba?\(|\bposition:\s*(?:fixed|absolute)/i);
});

test("T-7a: current Issue controls explain themselves on focus and hover without acting", async (t) => {
  const { body, document, surface, state, sent } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued", { queue_position: 1, queued_by: "auto-refill" })];
  state.selectedNumber = 11;
  state.previewHidden = false;
  state.detail = { number: 11, title: "Issue 11", labels: [], sections: [] };
  surface.applySchedulerStatus(STATUS);
  surface.renderKnowledgeBridge("win-1");
  const root = body.querySelector(".issue-bridge-root");
  const event = (target, type, extra = {}) => {
    const e = new window.Event(type, { bubbles: true });
    Object.assign(e, extra);
    target.dispatchEvent(e);
  };
  const close = root.querySelector('[data-action="close-issue-preview"]');
  const before = sent.length;
  event(close, "focusin");
  const popup = document.getElementById(close.getAttribute("aria-describedby"));
  assert.ok(popup, "focused control is associated with its visible explanation");
  assert.equal(popup.getAttribute("role"), "tooltip");
  assert.ok(popup.classList.contains("op-runtime-health-detail"), "reuse the existing popover shell");
  assert.equal(popup.hidden, false);
  assert.match(popup.textContent, /return to the list/i);
  event(close, "focusout");
  const state11 = () => root.querySelector(".issue-detail-status .knowledge-row-badge");
  let heading = state11();
  assert.equal(heading.getAttribute("tabindex"), "0", "a static state is keyboard reachable");
  event(heading, "mouseover");
  assert.equal(popup.hidden, false);
  assert.match(popup.textContent, /scheduler starts it when a place is free/i);
  event(document, "scroll");
  assert.equal(popup.hidden, false, "scrolling the anchor into view keeps its explanation readable");
  event(heading, "mouseout", { relatedTarget: popup });
  assert.equal(popup.hidden, false, "the explanation stays visible while reading it");
  surface.applySchedulerStatus(STATUS);
  assert.equal(popup.hidden, false, "a monitor redraw keeps a hovered explanation readable");
  surface.renderKnowledgeBridge("win-1");
  heading = state11();
  assert.equal(heading.getAttribute("aria-describedby"), popup.id, "the redrawn state owns the visible explanation");
  const at = bottom => { heading.getBoundingClientRect = () => ({ left: 20, right: 220, top: bottom - 30, bottom, width: 200, height: 30 }); };
  at(130);
  event(heading, "mouseover");
  assert.equal(popup.style.top, "129px");
  event(popup, "mouseenter");
  at(168);
  surface.applySchedulerStatus({ ...STATUS, queue_len: 9 });
  assert.equal(popup.style.top, "129px", "an explanation stays under the pointer that reads it");
  event(popup, "mouseleave");
  event(heading, "mouseover");
  assert.equal(popup.style.top, "167px", "it follows the state again afterwards");
  event(heading, "mouseout");
  event(popup, "mouseleave");
  assert.equal(popup.hidden, true);
  event(heading, "focusin");
  assert.match(popup.textContent, /scheduler starts it when a place is free/i, "focus exposes the same explanation as hover");
  assert.equal(sent.length, before, "reading explanations sends no control messages");
  assert.match(root.querySelector(".issue-detail-provenance").getAttribute("aria-description"), /earlier version of gwt/i);
  event(heading, "focusout");
  event(heading, "mouseover");
  event(document, "keydown", { key: "Escape" });
  assert.equal(popup.hidden, true, "Escape also dismisses a hovered explanation when focus is outside the window");
  event(document, "scroll");
  assert.equal(popup.hidden, true, "scrolling cannot reopen a dismissed explanation");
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
  for (const [number, meaning] of [[11, /launch requirements/i], [12, /agent is working/i], [13, /work is paused/i]]) {
    selectDetail(state, number);
    surface.renderKnowledgeBridge("win-1");
    assert.match(body.querySelector(".issue-detail-status .knowledge-row-badge").getAttribute("aria-description"), meaning);
  }
  state.selectedNumber = 12;
  state.previewHidden = false;
  state.detail = { number: 12, title: "Issue 12", sections: [] };
  for (const [viewMode, selector] of [["list", ".issue-detail-status .knowledge-row-badge"], ["split", ".issue-split-pair .knowledge-row-badge"]]) {
    state.viewMode = viewMode;
    surface.renderKnowledgeBridge("win-1");
    const badge = body.querySelector(selector);
    assert.equal(badge?.getAttribute("tabindex"), "0", `${viewMode} status is keyboard reachable`);
    badge.dispatchEvent(new window.Event("focusin", { bubbles: true }));
    assert.match(document.getElementById(badge.getAttribute("aria-describedby"))?.textContent, /agent is working/i);
  }
});

test("T-7a: two Issue windows keep independent explanation identities and cleanup", async (t) => {
  const { body, document, surface, windowMap } = await makeFixture();
  const second = document.createElement("div");
  document.body.appendChild(second);
  windowMap.set("win-2", second);
  surface.mountKnowledgeWindow({ id: "win-2", preset: "issue" }, second);
  t.after(() => { surface.clearKnowledgeBridgeState("win-1"); surface.clearKnowledgeBridgeState("win-2"); });
  const focus = target => target.dispatchEvent(new window.Event("focusin", { bubbles: true }));
  for (const id of ["win-1", "win-2"]) {
    const state = surface.knowledgeBridgeStateMap.get(id);
    state.entries = [entry(11, "queued")];
    selectDetail(state, 11);
    surface.renderKnowledgeBridge(id);
  }
  const [firstControl, secondControl] = [body, second].map(root => root.querySelector('[data-action="close-issue-preview"]'));
  focus(firstControl);
  focus(secondControl);
  const firstId = firstControl.getAttribute("aria-describedby");
  const secondId = secondControl.getAttribute("aria-describedby");
  assert.ok(firstId && secondId);
  assert.notEqual(firstId, secondId);
  surface.clearKnowledgeBridgeState("win-1");
  assert.equal(document.getElementById(firstId), null);
  assert.match(document.getElementById(secondId)?.textContent, /return to the list/i);
});

test("T-7b.2a: a task's page shows only reported minimums and agent failures with attempt history", async (t) => {
  const { body, surface, state } = await makeFixture();
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued"), entry(12, "queued"), entry(13, "queued")];
  surface.applySchedulerStatus({ ...STATUS, tier_facts: [
    { issue_number: 11, recorded_launch_tier: 0, history_floor: 2, minimum_tier_override: 0,
      agent_failures: 2, next_minimum_tier: 2 },
    { issue_number: 12, history_floor: 2, minimum_tier_override: 1, agent_failures: 9, next_minimum_tier: 2 },
    { issue_number: 13, recorded_landing_tier: 0, history_floor: 1, agent_failures: 1 },
  ] });
  const chips = number => {
    selectDetail(state, number);
    surface.renderKnowledgeBridge("win-1");
    return [...body.querySelectorAll(".issue-detail-tier .knowledge-monitor-chip")];
  };
  const [minimum, failures] = chips(11);
  assert.deepEqual([minimum.textContent, failures.textContent], ["Min tier 0", "2 agent failures"]);
  assert.match(minimum.getAttribute("aria-description"), /zero-based.*not a profile lock.*availability.*higher/i);
  assert.match(failures.getAttribute("aria-description"), /Failures do not increase reasoning effort/);
  assert.equal(chips(12).length, 0, "override and counters alone do not prove launch-attempt history");
  assert.deepEqual(chips(13).map(node => node.textContent), ["1 agent failure"], "no invented next tier or Fixed from history floor");
  surface.applySchedulerStatus({ ...STATUS });
  assert.ok(!body.querySelector(".issue-detail-tier"), "omitted facts clear stale chips");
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
  const report = value => surface.applySchedulerStatus({ ...STATUS, tier_config_token: "observed-config", tier_facts: [value] });
  report(facts);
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
  surface.applySchedulerStatus({ ...STATUS, tier_config_token: "config", tier_facts: [{ issue_number: 11, tier_count: 3,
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
  assert.doesNotMatch(body.querySelector(".issue-detail-tier").textContent, /Running tier|gpt-6-luna/,
    "a stale running window without current activity cannot prove a running tier");
  agentActivityModel.update(() => ({ byIssue: { 11: [{ window_id: agent.id, session_id: agent.session_id }] } }));
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog, runtimeStates: { [agent.id]: "stopped" } } }));
  assert.doesNotMatch(body.querySelector(".issue-detail-tier").textContent, /Running tier|gpt-6-luna/);
});

test("Issues list bursts render once while controls and notifications stay synchronous", async (t) => {
  const frames = new Set();
  let renders = 0;
  const { body, surface, state, resolved } = await makeFixture({ surface: {
    scheduleFrame(run) { frames.add(run); return () => frames.delete(run); },
    renderOtherWork() { renders++; },
  } });
  t.after(() => surface.clearKnowledgeBridgeState("win-1"));
  state.entries = [entry(11, "queued")];
  surface.renderKnowledgeBridge("win-1");
  const row = body.querySelector(".knowledge-row");
  const before = surface.schedulerModel.read();
  renders = 0;
  for (let i = 0; i < 50; i++) {
    surface.applySchedulerStatus({ ...STATUS, enabled: false, queue_len: i,
      last_error: i === 0 ? "Transient error" : "", tier_facts: [{ issue_number: 11,
        recorded_launch_tier: 0, minimum_tier_override: i,
      }],
    });
    surface.applySchedulerInbox([{ issue: { number: 11 }, state: i % 2 ? "launched" : "queued" }]);
  }
  assert.equal(surface.schedulerModel.read().status.queue_len, 49);
  assert.equal(surface.schedulerModel.read().inboxByIssue[11].state, "launched");
  assert.equal(before.status.queue_len, 0, "previous snapshots remain immutable");
  assert.ok(resolved.includes(monitorDiagnostic({ message: "Transient error" }).key), "error recovery stays synchronous");
  assert.equal(surface.schedulerModel.read().counts.queue, 49, "the shared counts stay current");
  assert.equal(renders, 0, "Issues receipts wait for the shared frame before rendering the list");
  assert.equal(body.querySelector(".knowledge-row"), row);
  assert.equal(frames.size, 1);
  for (const run of [...frames]) { frames.delete(run); run(); }
  assert.equal(renders, 1, "status and inbox use the same latest render");
  assert.ok(body.querySelector('[data-group="backlog"][data-issue-number="11"]'));
  surface.applySchedulerStatus({ ...STATUS, queue_len: 50 });
  body.querySelector(".knowledge-row-select").click();
  assert.equal(state.selectedNumber, 11, "selection stays synchronous with a pending frame");
  surface.applySchedulerQueueResult({ operation: "move", issue_numbers: [11] });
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
  let drawn = 0;
  const { body, surface, state, sent } = await makeFixture({ surface: {
    windowCatalogModel: model,
    renderOtherWork() { drawn++; },
  } });
  t.after(() => { surface.clearKnowledgeBridgeState("win-1"); model.dispose(); });
  state.entries = [entry(11, "launched")];
  surface.applySchedulerStatus({ ...STATUS, tier_facts: [{ issue_number: 11,
    confirmed_launch: { tier: 0, window_id: "agent-11", delivery_id: "delivery-11" },
  }] });
  const previous = model.read();
  const row = body.querySelector(".knowledge-row");
  drawn = 0;
  model.update(current => ({ catalog: { ...current.catalog, focusedId: "win-1", version: 1 } }));
  assert.equal(frames.size, 0, "unrelated focus changes do not render Issues");
  for (let i = 0; i < 50; i++) model.update(current => ({ catalog: {
    ...current.catalog, runtimeStates: { "agent-11": i % 2 ? "idle" : "running" },
  } }));
  assert.equal(model.read().catalog.runtimeStates["agent-11"], "idle", "model commits synchronously");
  assert.deepEqual(previous.catalog.runtimeStates, {}, "prior snapshots remain immutable");
  assert.equal(drawn, 0, "catalog receipts wait for the shared frame");
  assert.equal(body.querySelector(".knowledge-row"), row);
  assert.equal(frames.size, 1);
  for (const run of [...frames]) { frames.delete(run); run(); }
  assert.equal(drawn, 1, "only the latest runtime presentation is built");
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
  selectDetail(state, 11);
  const facts = { issue_number: 11, confirmed_launch: { tier: 0, window_id: agent.id, delivery_id: "delivery-11" } };
  const report = value => surface.applySchedulerStatus({ ...STATUS, tier_facts: [value] });
  const running = () => body.querySelector(".issue-detail-tier")?.textContent.match(/Running tier \d/)?.[0] ?? null;
  report(facts);
  assert.equal(running(), "Running tier 0", "confirmation itself proves a launch, without recorded history");
  const selectedRow = body.querySelector(".knowledge-row-select");
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog, focusedId: "win-1", version: 1 } }));
  assert.ok(body.querySelector(".knowledge-row-select") === selectedRow, "focusing the Issues window must preserve the click target");
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog,
    appState: { tabs: [{ workspace: { windows: [agent, { id: "win-1", z_index: 2 }] } }] },
  } }));
  assert.ok(body.querySelector(".knowledge-row-select") === selectedRow, "the server focus response must preserve the pressed row");
  report({ ...facts, recorded_launch_tier: 2 });
  assert.equal(running(), "Running tier 0", "history never replaces exact tier");
  for (const status of ["stopped", "unknown", "", "starting", "idle", "waiting", "error"]) {
    windowCatalogModel.update(model => ({ catalog: { ...model.catalog, runtimeStates: { [agent.id]: status } } }));
    assert.equal(running(), null, `${status || "empty"} raw state overrides persisted running`);
  }
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog, runtimeStates: { [agent.id]: "running" } } }));
  assert.equal(running(), "Running tier 0");
  report({ ...facts, confirmed_launch: { ...facts.confirmed_launch, window_id: "different-agent" } });
  assert.equal(running(), null, "another running window for this issue cannot prove the confirmation");
  report({ ...facts, confirmed_launch: { ...facts.confirmed_launch, delivery_id: "" } });
  assert.equal(running(), null, "incomplete confirmation fails closed");
  report(facts);
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog,
    appState: { tabs: [{ workspace: { windows: [{ ...agent, linked_issue_number: 12 }] } }] },
  } }));
  assert.equal(running(), null, "a replaced issue identity clears Running");
  windowCatalogModel.update(model => ({ catalog: { ...model.catalog,
    appState: { tabs: [{ workspace: { windows: [] } }] },
  } }));
  assert.equal(running(), null, "removed windows cannot remain Running");
  surface.applySchedulerStatus(STATUS);
  assert.equal(running(), null);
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
