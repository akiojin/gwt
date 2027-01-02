// The Tasks screen (SPEC issue-window-sole-work-surface FR-046..FR-064,
// AC-039..AC-059): order, filters, the bar for selected rows, and what the
// detail says about a failure, the agents and the way to Home.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";
import { withStandings } from "./task-standings.mjs";
import { shownIn, typeInto } from "./type-into.mjs";

const url = path => new URL(path, import.meta.url).href;
const importSurface = () => import("../knowledge-kanban-surface.js");
const issue = (number, monitor_state = null, extra = {}) => ({ number, title: `Issue ${number}`, state: "open",
  labels: [], is_spec: false, monitor_state, queue_position: null, related_work_refs: [], ...extra });
const agent = (id, number, extra = {}) => ({ id, preset: "agent", session_id: `s-${id}`, linked_issue_number: number, status: "running", ...extra });

// `asked` says for a task what only gwt knows of it (task-standings.mjs).
async function mount({ windows = [], asked = () => null, detail, blocked = {}, surface: extra = {} } = {}) {
  const { createKnowledgeKanbanSurface } = await importSurface();
  const { document, window } = parseHTML("<!doctype html><html><body><div id='issues'></div></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const body = document.getElementById("issues");
  const win = { id: "win-1", preset: "issue" };
  const sent = [];
  const byIssue = {};
  for (const item of windows) (byIssue[item.linked_issue_number] ??= []).push({ window_id: item.id, session_id: item.session_id });
  const surface = withStandings(createKnowledgeKanbanSurface({
    scheduleFrame: run => { run(); return () => {}; },
    send: message => { sent.push(message); }, sendKnowledgeSemanticSearchNow: () => true,
    createNode: (tag, className, text) => {
      const node = document.createElement(tag);
      if (className) node.className = className;
      if (text !== undefined && text !== null) node.textContent = String(text);
      return node;
    },
    windowMap: new Map([[win.id, body]]), workspaceWindowById: id => id === win.id ? win : null,
    getWorkspaceWindows: () => [win, ...windows], pendingIndexOpenTargetsByPreset: new Map(),
    knowledgeKindForPreset: () => "issue", focusWindowLocally() {}, sendWindowFocus() {}, focusOrSpawnPreset() {},
    startByHand() {}, launchPending: {},
    agentActivityModel: createUiStateStore({ snapshot: { host_id: "host", observed_at: "2026-12-24T00:00:00Z" }, byIssue, agents: [], count: windows.length, issueCount: 0, pmCount: 0 }),
    windowDisplayTitle: item => item.id, windowRoleBadgeLabel: () => "Codex", ...extra,
  }), number => ({ asked: asked(number), detail, blocked: blocked[number], agents: windows.filter(item => item.linked_issue_number === number).map(item => item.status) }));
  surface.mountKnowledgeWindow(win, body);
  const load = sent.find(message => message.kind === "load_knowledge_bridge");
  const show = entries => surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: win.id, knowledge_kind: "issue",
    request_id: load.request_id, entries, refresh_enabled: true });
  const action = name => body.querySelector(`[data-action="${name}"]`);
  const filter = name => body.querySelector(`[data-issue-list-filter="${name}"]`);
  const rows = () => [...body.querySelectorAll(".knowledge-row")].map(row => [Number(row.dataset.issueNumber), row.querySelector(".task-row__state").textContent]);
  const openDetail = (entry, detail = {}) => {
    surface.requestKnowledgeDetail(win.id, "issue", entry.number);
    const state = surface.knowledgeBridgeStateMap.get(win.id);
    state.detailLoading = false;
    state.detail = { number: entry.number, title: entry.title, state: entry.state, labels: [], sections: [], related_works: [], ...detail };
    surface.renderKnowledgeBridge(win.id);
    return body.querySelector(".knowledge-detail-pane");
  };
  return { surface, body, sent, show, action, filter, rows, openDetail, close: () => surface.clearKnowledgeBridgeState(win.id) };
}

// A question about every task is registered.
const ASKED = () => "waiting";

test("AC-039: every issue is listed once, in the order a person looks", async t => {
  const page = await mount({ windows: [agent("run", 3), agent("ask", 8, { status: "waiting" }), agent("broken", 9, { status: "error" })] });
  t.after(page.close);
  page.show([issue(1, "needs_human", { error_message: "Which format?" }), issue(2, "launch_failed", { error_message: "no such tool" }),
    issue(3, "launched"), issue(4, "blocked_by_claim"), issue(5, "queued", { queue_position: 1 }), issue(6),
    issue(7, null, { state: "closed" }), issue(8, "launched"), issue(9, "launched")]);
  assert.deepEqual(page.rows(), [[8, "Needs you"], [9, "Error"], [2, "Error"], [3, "Running"], [4, "Stuck"], [1, "Stuck"],
    [5, "Queued · 1"], [6, "Not queued"]]);
});

// project-per-browser-tab FR-051: the list, the navigation and the numbers say the same.
test("a failure that nothing goes on with any more is stopped, not an error", async t => {
  const page = await mount({ windows: [agent("broken", 9, { status: "error" })],
    asked: number => ({ 2: "stopped", 3: "error", 9: "stopped" })[number] ?? null });
  t.after(page.close);
  page.show([issue(2, "launch_failed", { error_message: "no such tool" }), issue(3, "agent_failed", { error_message: "it ended" }), issue(9, "agent_failed", { error_message: "it broke" })]);
  assert.deepEqual(page.rows(), [[3, "Error"], [9, "Stopped"], [2, "Stopped"]]);
  assert.match(page.body.querySelector('.knowledge-row[data-issue-number="2"]').textContent, /no such tool/);
});

// FR-061, decision-queue FR-019: the navigation knows whom a waiting agent waits for.
test("only what the person answers needs them, and a task says who stopped it", async t => {
  const asked = { 3: "paused", 4: "waiting", 5: "running", 6: "waiting" };
  const windows = [agent("limit", 3, { status: "waiting" }), agent("asks", 4, { status: "waiting" }), agent("both", 5), agent("both-2", 5, { status: "waiting" }), agent("goes-on", 6)];
  const page = await mount({ windows, asked: number => asked[number] ?? null, detail: "claude usage limit reached — reset time unknown",
    surface: { windowCatalogModel: createUiStateStore({ catalog: { appState: { tabs: [{ workspace: { windows: [{ id: "win-1", preset: "issue" }, ...windows] } }] }, runtimeStates: {}, waitingDetails: { limit: "claude usage limit reached — reset time unknown" } } }) } });
  t.after(page.close);
  const status = stops => page.surface.applySchedulerStatus({ enabled: true, state: "active", active_count: 4, max_active_agents: 8, terminal_queue: [], ...stops });
  status({ task_stops: [{ issue_number: 7, state: "stopped", by: "person", at: "2026-12-25T05:30:00Z", reason: "" }] });
  page.show([issue(3, "launched"), issue(4, "launched"), issue(5, "launched"), issue(6, "launched"), issue(7)]);
  page.show([issue(7, "needs_human")]);
  assert.deepEqual(page.rows(), [[7, "Stopped"]], "a page that just opened has the stops before the rows of the queue");
  page.show([issue(3, "launched"), issue(4, "launched"), issue(5, "launched"), issue(6, "launched"), issue(7)]);
  page.surface.applySchedulerInbox([{ issue: { number: 7, title: "Seven", state: "open" }, state: "needs_human", error_message: "stopped: no reason given",
    stuck: { kind: "decision", reason: "no reason given" } }]);
  assert.deepEqual(page.rows(), [[6, "Needs you"], [4, "Needs you"], [5, "Running"], [7, "Stopped"], [3, "Stuck"]]);
  const row = number => page.body.querySelector(`.knowledge-row[data-issue-number="${number}"]`).textContent;
  assert.match(row(3), /The usage limit of Claude is reached\. It goes on when it resets\./);
  assert.match(row(6), /A question about it waits for your answer\./);
  assert.match(row(7), /You stopped this task at /);
  assert.doesNotMatch(row(7), /decision|no reason given/);
  // The "Issue" tab says the same, and nothing about a start that is over.
  const told = number => { const pane = page.openDetail(issue(number, number === 7 ? "needs_human" : "launched"));
    return [pane.querySelector(".issue-detail-status").textContent, /Next to start|in line to start/.test(pane.textContent)]; };
  assert.match(told(3)[0], /^StuckThe usage limit of Claude is reached\. It goes on when it resets\.$/);
  assert.match(told(7)[0], /^StoppedYou stopped this task at [^.]+\.?$/);
  assert.deepEqual([told(3)[1], told(4)[1]], [false, false]);
  page.show([issue(3, "launched"), issue(4, "launched"), issue(5, "launched"), issue(6, "launched"), issue(7)]);
  asked[3] = "running";
  page.surface.tellStandings();
  assert.deepEqual(page.rows().find(([number]) => number === 3), [3, "Running"]);
  // An empty list is left out on the way here; the last one must not stay.
  status({});
  assert.doesNotMatch(row(7), /You stopped/);
});

test("AC-040: the filters count what they show, and closed issues are not in the list", async t => {
  const page = await mount();
  t.after(page.close);
  page.show([issue(1, "launch_failed"), issue(2), issue(3, null, { state: "closed" }), issue(4, "released")]);
  const labels = [...page.body.querySelectorAll("[data-issue-list-filter]")].map(node => node.textContent);
  assert.deepEqual(labels, ["All 3", "Active 1", "Queued 0", "Not queued 1", "Finished"]);
  assert.equal(page.filter("open").getAttribute("aria-pressed"), "true");
  assert.deepEqual(page.rows()[1], [4, "Finished"], "work that landed on an issue GitHub still has open stays reachable");
  page.filter("active").click();
  assert.deepEqual(page.rows(), [[1, "Error"]]);

  const search = page.body.querySelector(".knowledge-search");
  search.value = "nothing like this";
  search.dispatchEvent(new window.Event("input", { bubbles: true }));
  assert.deepEqual(page.rows(), []);
  assert.match(page.body.querySelector(".issue-list-empty").textContent, /No open task matches “nothing like this”/);
  page.action("issue-list-search").click();
  await new Promise(resolve => setTimeout(resolve));
  assert.equal(search.value, "");
  assert.deepEqual(page.rows(), [[1, "Error"]]);
});

test("AC-040: a closed issue opens in the detail, and a list of only closed issues says where they are", async t => {
  let home = 0;
  const page = await mount({ surface: { openHome: () => { home += 1; } } });
  t.after(page.close);
  const closed = issue(3, null, { state: "closed" });
  page.show([closed]);
  assert.equal(page.body.querySelectorAll(".knowledge-row").length, 0);
  assert.match(page.body.querySelector(".issue-list-empty").textContent, /^No open tasksClosed tasks open from their theme, Search or a link\./);
  page.action("issue-list-closed").click();
  assert.equal(home, 1);
  assert.match(page.openDetail(closed).textContent, /This issue is closed\. It is shown because you opened it\./);
});

test("AC-052: a search that lost its rows by meaning does not pass for a complete one", async t => {
  const page = await mount();
  t.after(page.close);
  page.show([issue(1), issue(2)]);
  const search = page.body.querySelector(".knowledge-search");
  const state = page.surface.knowledgeBridgeStateMap.get("win-1");
  const answer = (query, entries, extra) => {
    search.value = query;
    search.dispatchEvent(new window.Event("input", { bubbles: true }));
    clearTimeout(state.pendingSearchTimer);
    state.pendingSearchTimer = null;
    state.inFlightSearchIntent = { requestId: 77, kind: "issue", query, generation: state.searchGeneration,
      selectionGeneration: state.selectionGeneration };
    page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_search_results", id: "win-1", knowledge_kind: "issue",
      request_id: 77, query, entries, selected_number: null, refresh_enabled: true, ...extra });
  };
  const empty = () => page.body.querySelector(".issue-list-empty p")?.textContent ?? null;
  const gap = () => page.body.querySelector(".issue-search-gap")?.textContent ?? null;

  answer("slow start", [], { semantic_unavailable: true });
  assert.match(empty(), /^Searching by meaning is not working/);
  assert.equal(gap(), null, "the reason is said once");

  answer("Issue 1", [issue(1)], { semantic_unavailable: true });
  assert.equal(empty(), null);
  assert.match(gap(), /only an exact number, title or label is found/);

  answer("slow start", [], { semantic_retry: { error_code: "INDEX_NOT_READY", retryable: true, retry_after_ms: 5000 } });
  assert.match(empty(), /not ready yet.*updates by itself/);
  assert.equal(gap(), null);

  answer("Issue 1", [issue(1)], {});
  assert.equal(gap(), null);
  answer("slow start", [], {});
  assert.equal(empty(), "No open task matches “slow start”.");
});

test("AC-069: a note for the agent is read, saved and kept as a draft when it is refused", async t => {
  const startNoteModel = createUiStateStore(null);
  const page = await mount({ surface: { startNoteModel } });
  t.after(page.close);
  page.show([issue(4, "queued", { queue_position: 1 }), issue(5, "launch_failed")]);
  const pane = page.openDetail(issue(4));
  const field = () => pane.querySelector('[data-issue-draft="start-note:4"]');
  const asked = kind => page.sent.filter(message => message.kind === kind);
  const answer = (request, change) => startNoteModel.update(() => ({ kind: "start_note", request_id: request.request_id, issue_number: 4, ...change }));
  assert.equal(asked("load_start_note").length, 1);
  assert.equal(pane.querySelector("[data-start-note] summary").textContent, "Leave a note for the agent");
  assert.ok(field().disabled, "nothing can be written over a note that was not read");
  answer(asked("load_start_note")[0], {});
  assert.ok(!field().disabled);

  typeInto(field(), "Keep the old shortcut.");
  page.action("save-start-note").closest("form").dispatchEvent(new page.body.ownerDocument.defaultView.Event("submit", { bubbles: true, cancelable: true }));
  const [save] = asked("save_start_note");
  assert.deepEqual([save.issue_number, save.text], [4, "Keep the old shortcut."]);
  answer(save, { error: "The disk is full." });
  assert.match(pane.querySelector(".issue-edit-error").textContent, /The disk is full/);
  assert.equal(shownIn(field()), "Keep the old shortcut.");
  page.action("save-start-note").closest("form").dispatchEvent(new page.body.ownerDocument.defaultView.Event("submit", { bubbles: true, cancelable: true }));
  answer(asked("save_start_note")[1], { note: { text: "Keep the old shortcut.", written_at: "2026-12-26T00:00:00Z" } });
  assert.equal(pane.querySelector("[data-start-note] summary").textContent, "Note for the agent");
  assert.equal(page.action("save-start-note").textContent, "Saved");
  assert.equal(asked("load_start_note").length, 1, "drawing the task again does not read it again");

  page.openDetail(issue(5));
  assert.equal(pane.querySelector("[data-start-note]"), null, "a task that was started has its conversation");
});

test("AC-039: the detail names the state like the list, with the cause beside it", async t => {
  const page = await mount();
  t.after(page.close);
  const claimed = issue(4, "blocked_by_claim"), failed = issue(2, "launch_failed");
  page.show([claimed, failed, issue(6)]);
  const status = entry => [...page.openDetail(entry).querySelectorAll(".issue-detail-state, .issue-detail-status .knowledge-row-badge")]
    .map(node => node.textContent);
  assert.deepEqual(status(claimed), ["Stuck", "Blocked by claim"]);
  assert.deepEqual(status(failed), ["Error", "Launch failed"]);
});

test("the Tasks screen says how many tasks wait for the PM's decision and since when (launch-resolver FR-006)", async t => {
  let pmKind = "running";
  const page = await mount({ surface: { projectAutonomy: () => ({ pmKind, autonomy: { monitor_enabled: true, pm_paused: false, active_agents: 0 } }) } });
  t.after(page.close);
  const show = decision_waits => page.surface.applySchedulerStatus({ enabled: true, state: "idle", active_count: 0, max_active_agents: 2, decision_waits });
  const note = () => page.body.querySelector('[data-role="decision-waits"]');
  show(undefined);
  page.show([issue(5, "queued", { queue_position: 1 })]);
  assert.equal(note(), null);
  show({ count: 2, since: "2026-12-25T14:00:00Z" });
  assert.match(note().textContent, /^2 tasks wait for the Project Manager's decision, the first one since .+\.$/);
  assert.equal(note().hasAttribute("data-stopped"), false);
  pmKind = "stopped";
  show({ count: 2, since: "2026-12-25T14:00:00Z", unread: 1 });
  assert.match(note().textContent, /The Project Manager is not running, so they do not start\.$/);
  assert.equal(note().getAttribute("data-stopped"), "true");
  // project-per-browser-tab FR-052: with "Run automatically" off, old waits are
  // no news, and one that is new brings the line back.
  const off = decision_waits => page.surface.applySchedulerStatus({ enabled: false, state: "disabled", active_count: 0, max_active_agents: 2, decision_waits });
  const since = new Date(Date.now() - 9 * 864e5).toISOString();
  off({ count: 2, since, newest: since });
  assert.equal(note(), null);
  off({ count: 2, since, newest: new Date(Date.now() - 60_000).toISOString() });
  assert.match(note().textContent, /^2 tasks wait/);
});

// project-per-browser-tab FR-052, issue-window-sole-work-surface FR-067.
test("one-off agents that stopped, or ended days ago, stand behind one button that opens and folds them", async t => {
  const works = [{ id: "w", agents: [], works: [{ id: "w-1", agents: [{ session_id: "s-1", sessions: [{ started_at: new Date(2026, 0, 2, 14, 2).toISOString() }] }] }] }];
  const page = await mount({ windows: [agent("idle", undefined, { status: "idle", title: "Try a font" }), agent("stopped", undefined, { status: "stopped", title: "Codex", session_id: "s-1" }),
    agent("pm", undefined, { status: "stopped", title: "pm/resident" })],
    surface: { getActiveWorkProjection: () => ({ active_works: works }), taskAsked: { subscribe: null, past: number => number === 7, pastAgent: id => id === "idle" } } });
  t.after(page.close);
  page.show([]);
  const button = () => page.action("show-stopped-agents"), names = () => [...page.body.querySelectorAll('[data-task-section="one-off"] .task-row__title')].map(node => node.textContent);
  assert.deepEqual([names(), button().textContent, button().getAttribute("aria-expanded")], [[], "Not running, 2", "false"]);
  assert.doesNotMatch(page.body.textContent, /No tasks yet/, "there is work, only old");
  const press = async () => { button().click(); await new Promise(setImmediate); };
  await press();
  assert.deepEqual([names(), button().textContent, button().getAttribute("aria-expanded")], [["Try a font", "Codex"], "Not running, 2", "true"]);
  assert.match(page.body.querySelector('[data-window-id="stopped"]').textContent, /Started Jan 2(, 2026)?, 14:02/);
  await press();
  assert.deepEqual([names(), button().getAttribute("aria-expanded")], [[], "false"]);
});

// project-per-browser-tab FR-052.
test("a task whose agent rests since days ago is not among the active ones", async t => {
  const page = await mount({ windows: [agent("old", 7, { status: "idle" }), agent("new", 8, { status: "idle" })],
    surface: { taskAsked: { subscribe: null, past: number => number === 7, pastAgent: () => false } } });
  t.after(page.close);
  page.show([issue(7, "launched"), issue(8, "launched"), issue(9)]);
  assert.deepEqual(page.rows().map(([number]) => number), [8, 9]);
  page.action("show-past-tasks").click();
  await new Promise(setImmediate);
  assert.deepEqual(page.rows().map(([number]) => number), [8, 9, 7]);
  assert.match(page.filter("active").textContent, /1/);
});

// github-identity-separation FR-053, task-conversation-screen FR-073.
test("the Tasks screen says that gwt cannot write to GitHub, and which task it cannot follow", async t => {
  let stop = null, chats = 0;
  const works = [{ id: "w-4", status_category: "active", agents: [{ session_id: "s-4" }], managed_hook_health: { status: "degraded" } }];
  const page = await mount({ windows: [agent("a", 4)], surface: { githubStop: () => stop, openChat: () => { chats += 1; }, getActiveWorkProjection: () => ({ active_works: works }) } });
  t.after(page.close);
  const show = () => { page.surface.applySchedulerStatus({ enabled: true, state: "idle", active_count: 1, max_active_agents: 2 });
    page.show([issue(4, "launched", { related_work_refs: [{ id: "w-4" }] }), issue(5, "queued", { queue_position: 1 })]); };
  show();
  const bar = () => page.body.querySelector('[data-role="github-stop"]');
  const note = number => page.body.querySelector(`[data-issue-number="${number}"] [data-key="unwatched"]`)?.textContent ?? null;
  assert.equal(bar(), null);
  assert.deepEqual([note(4), note(5)], ["gwt cannot follow this agent: its hooks do not work", null]);
  stop = { title: "gwt cannot write to GitHub" };
  show();
  assert.equal(bar().textContent, "gwt cannot write to GitHub.");
  page.body.querySelector('[data-action="github-stop"]').click();
  assert.equal(chats, 1);
});

test("AC-067: a stuck task says what it waits for, in its row and in its Issue", async t => {
  const blocked = { 7: { kind: "external", reason: "The vendor has not answered." }, 8: { kind: null, reason: "Written before kinds." } };
  const page = await mount({ blocked });
  t.after(page.close);
  const claimed = issue(4, "blocked_by_claim", { blocked_by_owner: "other-mac", stuck: { kind: "conflict", reason: "Another gwt works on this task: other-mac." } });
  page.show([claimed, issue(5, "blocked_by_dependency", { exclusion_reason: "Waiting for #4.", stuck: { kind: "dependency", reason: "Waits until #4 is done." } }),
    issue(6, "needs_human", { error_message: "Which format?", stuck: { kind: "decision", reason: "Which format?" } }),
    issue(7), issue(8), issue(9, "awaiting_verification", { stuck: { kind: "weather", reason: "Rain" } }), issue(10, "awaiting_measurement", { stuck: { kind: "information", reason: "The change is in. Its measured results are not there yet." } })]);
  const said = number => { const row = page.body.querySelector(`[data-issue-number="${number}"]`);
    return [row.querySelector(".task-row__state").textContent, ...["stuck", "elsewhere", "reason"].map(key => row.querySelector(`small [data-key="${key}"]`)?.textContent ?? "")]; };
  assert.deepEqual([4, 5, 6, 7, 8, 9, 10].map(said), [
    ["Stuck", "Waits for other work", "", "Another gwt works on this task: other-mac."],
    ["Stuck", "Waits for another task", "", "Waits until #4 is done."],
    ["Stuck", "Waits for a decision", "", "Which format?"],
    ["Stuck", "Waits for someone outside the project", "", "The vendor has not answered."],
    ["Stuck", "", "", "Written before kinds."],
    ["Stuck", "", "", "Rain"],
    ["Stuck", "Waits for information", "", "The change is in. Its measured results are not there yet."],
  ]);
  assert.equal(page.openDetail(claimed).querySelector('.issue-detail-status [data-key="reason"]').textContent,
    "Waits for other work: Another gwt works on this task: other-mac.");
});

test("AC-049: an issue in the queue says why it does not start, and says nothing when nothing holds it", async t => {
  let started = true;
  const page = await mount({ surface: { projectAutonomy: () => ({ autonomy: { monitor_enabled: started, pm_paused: !started, active_agents: 0 } }), formatResume: value => ({ text: `today ${value.slice(11, 16)}`, title: value }) } });
  t.after(page.close);
  const waiting = issue(5, "queued", { queue_position: 1 });
  const status = change => page.surface.applySchedulerStatus({ enabled: true, state: "active", active_count: 0, max_active_agents: 2,
    terminal_queue: [{ number: 5 }], ...change });
  page.show([waiting]);
  const note = () => page.body.querySelector('[data-role="run-note"]').textContent;
  const detail = () => page.body.querySelector(".issue-detail-wait")?.textContent ?? null;
  status({});
  page.openDetail(waiting);
  assert.equal(note(), "Tasks start in the PM's order as places open.");
  status({ enabled: true, state: "disabled" });
  assert.equal(note(), "Tasks start in the PM's order as places open.", "a started project is not called stopped before its next scan");
  assert.equal(detail(), "It starts as soon as a place is free.");
  for (const [change, text] of [
    [{ state: "auth_required" }, /sign in again/],
    [{ github_budget: { core: { throttled: true, backoff_until: "2026-12-25T14:00:00Z" } } }, /GitHub's request limit is reached\. The queue goes on today 14:00\./],
    [{ state: "quota_hold", quota_hold: { provider: "codex", reset_at: "2026-12-25T18:30:00Z" } }, /AI tool's limit is reached\. The queue goes on today 18:30\./],
    [{ state: "quota_hold", quota_hold: { provider: "codex", reset_at: "2099-01-01T18:30:00Z" } }, /today 18:30\. Codex sometimes gives a free reset\./],
    [{ active_count: 2 }, /All 2 places are in use/],
  ]) {
    status(change);
    assert.match(note(), text);
    assert.match(detail(), text);
  }
  const early = { throttled: true, backoff_until: "2026-12-25T14:00:00Z" };
  const late = { throttled: true, backoff_until: "2026-12-25T15:00:00Z" };
  status({ github_budget: { core: late, graphql: early } });
  assert.match(note(), /today 14:00/);
  status({ github_budget: { core: { throttled: false }, graphql: early } });
  assert.match(note(), /GraphQL.*today 14:00/);
  status({ github_budget: { core: { ...late, shared_limit: true }, graphql: early } });
  assert.match(note(), /today 15:00/);
  status({ github_budget: { core: { ...late, shared_limit: true }, graphql: { throttled: false } } });
  assert.match(note(), /Reset time unknown.*today 15:00/);
  status({ github_budget: { core: { throttled: true }, graphql: early } });
  assert.match(note(), /Reset time unknown/);
  status({ github_budget: { core: { throttled: false }, graphql: { throttled: false } } });
  assert.doesNotMatch(note(), /GitHub/);
  started = false;
  status({ enabled: false, state: "disabled" });
  assert.equal(note(), "Stopped. Turn it on, and the queue goes on from the top.");
  assert.match(detail(), /project is stopped/);
  started = true;
  status({});
  page.show([issue(5, "not_ready", { queue_position: 1, exclusion_reason: "no acceptance criteria" })]);
  assert.equal(note(), "Tasks start in the PM's order as places open.", "one issue's reason is not the project's");
  assert.match(page.body.querySelector('.knowledge-row [data-key="reason"]').textContent, /no acceptance criteria/);
  page.openDetail(issue(5, "not_ready", { queue_position: 1 }));
  assert.equal(detail(), "no acceptance criteria");
  page.show([issue(5, "not_ready", { queue_position: 1, exclusion_reason: "queue #12, #13 instead" })]);
  page.openDetail(issue(5, "not_ready", { queue_position: 1 }));
  assert.equal(detail(), "queue #12, #13 instead");
  page.body.querySelectorAll(".issue-detail-wait button")[1].click();
  assert.equal(page.sent.findLast(message => message.kind === "select_knowledge_bridge_entry").number, 13);
  const held = issue(5, "queued", { queue_position: 1, start_waits: [{ code: "dependency", message: "Waiting for #12." }, { code: "slots_full", message: "All 2 places are in use." }] });
  page.show([held]);
  page.openDetail(held);
  const waits = () => [...page.body.querySelectorAll(".issue-detail-wait p")].map(line => line.textContent);
  assert.deepEqual(waits(), ["Waiting for #12.", "All 2 places are in use."], "scheduler FR-072: every reason, the issue's own first");
  status({ drain: { deadline_ms: 1 } });
  assert.match(waits()[0], /project is stopping/);
});

test("a press opens the task once someone worked on it, and its Issue before that", async t => {
  const opened = [];
  const page = await mount({ windows: [agent("a", 5), agent("b", 5)], surface: { openTask: number => number === 5 && opened.push(number) > 0,
    agentModel: id => id === "a" ? "sonnet-5" : undefined } });
  t.after(page.close);
  page.show([issue(5, "launched"), issue(6)]);
  const press = number => page.body.querySelector(`[data-issue-number="${number}"] .knowledge-row-select`).click();
  const asked = () => page.sent.filter(message => message.kind === "select_knowledge_bridge_entry").map(message => message.number);
  press(5);
  assert.deepEqual([opened, asked()], [[5], []]);
  assert.match(page.body.querySelector('[data-issue-number="5"] [data-key="who"]').textContent, /Codex · sonnet-5/);
  press(6);
  assert.deepEqual([opened, asked()], [[5], [6]]);
});

test("a task that did not begin says where it stands, beside its neighbours in the queue", async t => {
  const begun = new Set([4]), opened = [];
  const page = await mount({ surface: { openTask: (number, { probe, terminal = false } = {}) => begun.has(number) && (probe || opened.push([number, terminal]) > 0) } });
  t.after(page.close);
  page.surface.applySchedulerStatus({ enabled: true, state: "active", active_count: 0, max_active_agents: 2, terminal_queue: [1, 2, 3, 4].map(number => ({ number })) });
  const entries = [issue(1, "queued"), issue(2, "queued"), issue(3, "queued"), issue(4, "queued"), issue(5)];
  page.show(entries);
  const place = () => page.body.querySelector(".issue-place");
  const near = () => [...place().querySelectorAll("li button")].map(button => [button.textContent, button.disabled]);
  page.openDetail(entries[2]);
  assert.equal(place().querySelector("h4").textContent, "3 in line to start");
  assert.deepEqual(near(), [["2#2 Issue 2", false], ["3#3 Issue 3", true], ["4#4 Issue 4", false]]);
  place().querySelector('[data-near-task="4"]').click();
  assert.deepEqual(opened, [[4, false]], "a task that began opens its conversation");
  place().querySelector('[data-near-task="2"]').click();
  assert.equal(page.sent.findLast(message => message.kind === "select_knowledge_bridge_entry").number, 2);
  page.openDetail(entries[4]);
  assert.equal(place().querySelector("h4").textContent, "Not in the queue yet");
  assert.equal(page.body.querySelectorAll("[data-task-view]").length, 0);
  page.openDetail(entries[3]);
  page.body.querySelector('[data-task-view="terminal"]').click();
  assert.deepEqual(opened.at(-1), [4, true]);
  page.surface.showTaskList();
  assert.equal(page.body.querySelector(".issue-bridge-root").dataset.previewHidden, "true");
});

test("a task that is not ready says what to do about it, and leads there (scheduler FR-072)", async t => {
  const asked = [], page = await mount({ surface: { askProjectManager: about => asked.push(about) } });
  t.after(page.close);
  page.surface.applySchedulerStatus({ enabled: true, state: "active", active_count: 0, max_active_agents: 2, terminal_queue: [1, 2].map(number => ({ number })) });
  const waits = (code, message, link) => ({ start_waits: [{ code, message, detail: "no acceptance criteria heading found (the Issue body is scanned)", ...(link ? { link } : {}) }] });
  const link = "https://github.com/o/r/settings/branches";
  const entries = [{ ...issue(1, "not_ready"), ...waits("criteria_missing", "Nobody has written yet what counts as done.") },
    { ...issue(2, "not_ready"), ...waits("branch_protection", "GitHub does not protect this project's base branch yet.", link) }];
  page.show(entries);
  const place = () => page.body.querySelector(".issue-place");
  page.openDetail(entries[0]);
  assert.match(place().textContent, /what counts as done/);
  assert.doesNotMatch(place().textContent, /acceptance criteria heading/);
  place().querySelector('[data-action="ask-for-help"]').click();
  assert.deepEqual(asked, [{ number: 1, title: "Issue 1", request: "Please write what counts as done for this task." }]);
  page.openDetail(entries[1]);
  assert.match(place().textContent, /does not protect/);
  assert.equal(place().querySelector('[data-action="open-branch-settings"]').getAttribute("href"), link);
});

test("what came of a queue change is said on the task where it was pressed, with the way on (FR-075)", async t => {
  const page = await mount();
  t.after(page.close);
  const entries = [issue(1), issue(2)];
  page.show(entries);
  let pane = page.openDetail(entries[0]);
  const said = () => pane.querySelector(".issue-queue-feedback").textContent;
  const pushed = () => page.sent.filter(message => message.kind === "issue_monitor_queue_push");
  assert.equal(said(), "");
  pane.querySelector('[data-action="queue-push"]').click();
  assert.match(said(), /waiting/);
  page.surface.applySchedulerQueueResult({ operation: "push", issue_numbers: [1], error: "not added.",
    held: [{ issue_number: 1, machine: "studio", working: false }] });
  assert.equal(said(), "Not added. Issue #1 is in the queue of studio.");
  pane.querySelector('[data-action="queue-anyway"]').click();
  assert.deepEqual(pushed().at(-1), { kind: "issue_monitor_queue_push", issue_numbers: [1], force: true });
  page.surface.applySchedulerQueueResult({ operation: "push", issue_numbers: [1] });
  assert.equal(said(), "Task #1: added to the queue.");
  assert.equal(pane.querySelector('[data-action="queue-anyway"]'), null);
  const inbox = state => page.surface.applySchedulerInbox([{ issue: { number: 1, title: "Issue 1", state: "open" }, state }]);
  inbox("queued");
  assert.equal(said(), "Task #1: added to the queue.");
  inbox("launching");
  assert.equal(said(), "", "it started, so the queue is no news");
  page.surface.applySchedulerQueueResult({ operation: "push", issue_numbers: [1, 3] });
  inbox("launched");
  assert.match(said(), /#1, Task #3: added/, "the other one still waits");
  pane = page.openDetail(entries[1]);
  assert.equal(said(), "", "another task does not say it");
});

test("a task nobody worked on yet shows its question, answered there, and what is on record (FR-076)", async t => {
  const replies = createUiStateStore(null), begun = new Set([2]);
  const page = await mount({ asked: ASKED, surface: { taskReplies: replies, projectKey: "p", openTask: number => begun.has(number) } });
  t.after(page.close);
  const entries = [issue(1, "needs_human"), issue(2)];
  page.show(entries);
  const pane = page.openDetail(entries[0]);
  const asked = kind => page.sent.filter(message => message.kind === kind);
  const reply = event => replies.update(() => event);
  const notes = extra => reply({ kind: "task_notes", request_id: asked("load_task_notes").at(-1).request_id, issue_number: 1, entries: [], ...extra });
  const post = (id, kind, extra = {}) => ({ id, kind, author: "agent", title: id, body: `about ${id}`, related_owners: ["#1"], created_at: "2026-12-25T01:00:00Z", ...extra });
  const question = { id: "d1", issue: 1, question: "Which tab comes first?", options: ["Issue", "Logs"], recommendation: "Logs" };
  assert.equal(asked("load_task_notes").length, 1);
  assert.equal(page.action("answer-on-home").textContent, "Answer in Needs you");
  notes({ question, entries: [post("tabs", "decision"), post("split", "handoff"), post("colour", "question"),
    post("end", "status", { parent_id: "colour", discussion: { question_id: "colour", ending: "withdrawn" } })] });
  assert.match(pane.querySelector("[data-question]").textContent, /Which tab comes first\?/);
  assert.equal(page.action("answer-on-home"), null);
  assert.deepEqual([...pane.querySelectorAll("[data-note] b")].map(node => node.textContent), ["Decided", "Handed over", "Withdrawn"]);
  pane.querySelector('[data-question] [data-home-answer], [data-question] .need-option, [data-question] button').click();
  assert.equal(asked("answer_decision").length, 1);
  assert.deepEqual({ ...asked("answer_decision")[0], request_id: 0, answer: "" }, { kind: "answer_decision", answer: "", id: "p", request_id: 0, decision_id: "d1" });
  reply({ kind: "decision_result", id: "p", request_id: asked("answer_decision")[0].request_id, decision_id: "d1", action: "answer", ok: true });
  assert.equal(pane.querySelector("[data-question]"), null);
  assert.match(pane.querySelector("[data-answered]").textContent, /Your answer/);
  notes({ question });
  assert.equal(pane.querySelector("[data-question]"), null, "a read from before the answer does not ask it again");
  pane.querySelector('[data-action="take-back"]').click();
  reply({ kind: "decision_result", id: "p", request_id: asked("reopen_decision")[0].request_id, decision_id: "d1", action: "reopen", ok: true });
  notes({ question });
  assert.ok(pane.querySelector("[data-question]"));
  const reads = asked("load_task_notes").length;
  page.openDetail(entries[1]);
  reply({ kind: "task_notes_changed" });
  assert.equal(asked("load_task_notes").length, reads, "a task that began has all this in its conversation");
});

test("after gwt was opened again, the list begins with the tasks that did not go on (FR-077)", async t => {
  const stopped = { id: "w1", preset: "agent", session_id: "s1", linked_issue_number: 1, status: "stopped" };
  const catalog = left => ({ catalog: { appState: { tabs: [{ workspace: { windows: [{ id: "win-1" }, stopped], not_resumed: left } }] }, runtimeStates: {} } });
  const windowCatalogModel = createUiStateStore(catalog([{ session_id: "s1", reason: "too_old", message: "This agent had not worked for a long time." }]));
  const opened = [];
  const page = await mount({ surface: { windowCatalogModel, getWorkspaceWindows: () => [{ id: "win-1", preset: "issue" }, stopped],
    launchPending: { isPending: () => false, begin: () => true }, openTask: (number, options) => options?.probe || opened.push(number) > 0 } });
  t.after(page.close);
  page.show([issue(1, "agent_failed"), issue(2)]);
  const box = () => page.body.querySelector('[data-task-section="not-resumed"]');
  assert.match(box().textContent, /1 task did not go on when gwt was opened again.*#1Issue 1.*not worked for a long time/s);
  assert.equal(page.body.querySelector(".task-section"), box());
  page.action("resume-left").click();
  assert.deepEqual(page.sent.filter(({ kind }) => kind === "resume_workspace_agent").map(message => message.session_id), ["s1"]);
  page.action("put-back-left").click();
  assert.deepEqual(page.sent.at(-1), { kind: "issue_monitor_requeue", issue_number: 1 });
  page.action("open-left").click();
  assert.deepEqual(opened, [1]);
  page.filter("waiting").click();
  assert.equal(box(), null);
});

test("each reason a task waits has its way out beside it, where gwt has one (FR-078)", async t => {
  const went = [], running = [];
  const page = await mount({ surface: { openAccounts: () => went.push("accounts"), openDecisions: () => went.push("needs"), openGithubSignIn: () => went.push("sign-in"),
    projectAutonomy: () => ({ autonomy: { monitor_enabled: false, pm_paused: true, active_agents: 0 }, onSetRunning: value => running.push(value) }) } });
  t.after(page.close);
  document.addEventListener("settings:open", event => went.push(event.detail.section));
  page.surface.applySchedulerStatus({ enabled: true, state: "active", active_count: 0, max_active_agents: 2, terminal_queue: [{ number: 1 }] });
  const show = (...codes) => {
    const entry = { ...issue(1, "queued"), start_waits: codes.map(code => ({ code, message: `Because of ${code}.`, detail: code === "queued_under_other_name" ? "old-mac" : undefined })) };
    page.show([entry]);
    page.openDetail(entry);
    return [...page.body.querySelectorAll(".issue-place__help button")];
  };
  assert.deepEqual(show("retry_later", "github_limit", "memory_low"), [], "what lifts by itself has no button");
  assert.deepEqual(show("tool_sign_in", "settings_missing", "slots_full").map(button => button.textContent), ["Open Tools and accounts", "Change Tasks at once"]);
  for (const code of ["usage_limit", "first_order", "github_sign_in", "slots_full"]) show(code)[0].click();
  assert.deepEqual(went, ["accounts", "needs", "sign-in", "work"]);
  show("queued_under_other_name")[0].click();
  assert.deepEqual(page.sent.findLast(message => message.kind.startsWith("issue_monitor_queue")), { kind: "issue_monitor_queue_adopt", terminal: "old-mac" });
  page.surface.applySchedulerQueueResult({ operation: "adopt", issue_numbers: [] });
  assert.match(page.body.querySelector(".knowledge-detail-pane .issue-queue-feedback").textContent, /in this computer's queue now/);
  const [button] = show("auto_start_stopped");
  assert.equal(button.getAttribute("aria-label"), "Run automatically");
  button.click();
  assert.deepEqual(running, [true]);
});

test("a task opens on GitHub once its Issue was read, wherever the repository is there (FR-079)", async t => {
  const page = await mount();
  t.after(page.close);
  page.show([issue(1)]);
  page.openDetail(issue(1));
  assert.equal(page.action("open-on-github"), null);
  page.openDetail(issue(1), { url: "https://github.com/o/r/issues/1" });
  assert.equal(page.action("open-on-github").getAttribute("href"), "https://github.com/o/r/issues/1");
});

test("while the tasks are read the list has their shape, and a read that failed can be tried again there (FR-080)", async t => {
  const page = await mount();
  t.after(page.close);
  const loads = () => page.sent.filter(({ kind }) => kind === "load_knowledge_bridge");
  assert.ok(page.body.querySelector(".task-unread"));
  assert.equal(page.body.querySelector('.task-note[role="status"]').textContent, "Reading the tasks…");
  page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_error", id: "win-1", knowledge_kind: "issue", request_id: loads()[0].request_id, message: "no" });
  assert.equal(page.body.querySelector(".task-unread"), null);
  page.action("load-again").click();
  assert.equal(loads().length, 2);
  assert.ok(page.body.querySelector(".task-unread"));
  page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "win-1", knowledge_kind: "issue", request_id: loads()[1].request_id, entries: [issue(1)], refresh_enabled: true });
  assert.deepEqual([page.body.querySelector(".task-unread"), page.action("load-again"), page.rows().length], [null, null, 1]);
});

test("a project without issues says how work starts and leads to Home", async t => {
  let home = 0;
  const page = await mount({ surface: { openHome: () => { home += 1; } } });
  t.after(page.close);
  page.show([]);
  assert.match(page.body.querySelector(".issue-list-empty").textContent, /No tasks yet/);
  page.action("issue-list-none").click();
  assert.equal(home, 1);
});

test("AC-041: selected issues move together in one message and nothing moves before the server says so", async t => {
  const page = await mount();
  t.after(page.close);
  page.surface.applySchedulerStatus({ enabled: true, terminal_queue: [{ number: 1 }, { number: 2 }, { number: 3 }] });
  page.show([issue(1, "queued"), issue(2, "queued"), issue(3, "queued"), issue(4), issue(5)]);
  const pick = number => page.body.querySelector(`[data-issue-number="${number}"] [data-action="queue-select"]`).click();
  assert.ok(!page.body.querySelector(".task-pick"), "the list by theme has no boxes to tick");
  page.filter("unqueued").click();
  for (const number of [4, 5]) pick(number);
  assert.equal(page.body.querySelector(".issue-bulk-count").textContent, "2 selected");
  assert.equal(page.action("bulk-queue-remove").disabled, true);
  page.action("bulk-queue-push").click();
  assert.deepEqual(page.sent.at(-1), { kind: "issue_monitor_queue_push", issue_numbers: [4, 5] });
  assert.equal(page.rows().length, 2);
  assert.match(page.body.querySelector(".issue-queue-feedback").textContent, /waiting for server confirmation/);
  assert.ok(!page.body.querySelector(".issue-bulk-bar"));

  page.filter("waiting").click();
  for (const number of [2, 3]) pick(number);
  page.action("bulk-queue-front").click();
  assert.deepEqual(page.sent.at(-1), { kind: "reorder_issue_monitor_issues", issue_numbers: [2, 3, 1] });
  pick(1);
  assert.equal(page.action("bulk-queue-front").disabled, true, "it already starts first");
  page.action("bulk-queue-remove").click();
  assert.deepEqual(page.sent.at(-1), { kind: "issue_monitor_queue_remove", issue_numbers: [1] });
  pick(3);
  page.action("bulk-clear").click();
  assert.ok(!page.body.querySelector(".issue-bulk-bar"));
});

test("AC-042: a failed issue says what happened, its impact and the next step without operation names", async t => {
  const page = await mount();
  t.after(page.close);
  const failed = issue(2, "launch_failed", { error_message: "cannot launch successor: work-2 has invalid lineage" });
  page.surface.applySchedulerInbox([{ issue: { number: 2, title: "Issue 2", state: "open" }, state: "launch_failed", error_message: failed.error_message }]);
  page.show([failed]);
  const failure = page.openDetail(failed).querySelector(".issue-detail-failure");
  assert.deepEqual([...failure.querySelectorAll("dt")].map(node => node.textContent), ["What happened", "Impact", "Next"]);
  assert.match(failure.textContent, /invalid lineage.*No agent is working.*Close that work under Related Work/);
  assert.doesNotMatch(page.body.textContent, /issue\.monitor\.|workspace\./);
});

test("a question supersedes the previous failure in the list and detail", async t => {
  const page = await mount({ windows: [agent("asks", 4, { status: "waiting" })] });
  t.after(page.close);
  const entry = issue(4, "agent_failed", { error_message: "Old failure" });
  page.surface.applySchedulerInbox([{ issue: { number: 4, state: "open" }, state: "agent_failed", error_message: entry.error_message }]);
  page.show([entry]);
  assert.deepEqual(page.rows(), [[4, "Needs you"]]);
  const pane = page.openDetail(entry);
  assert.equal(Boolean(pane.querySelector(".issue-detail-failure")), false);
  assert.doesNotMatch(page.body.textContent, /Old failure|return the issue to the queue/i);
});

test("a merged task is done although its agent's window is still open", async t => {
  const page = await mount({ windows: [agent("a", 3, { status: "idle" }), agent("b", 4, { status: "running" }), agent("c", 5, { status: "idle" })] });
  t.after(page.close);
  page.show([issue(3, "merged"), issue(4, "merged"), issue(5, "launched")]);
  assert.deepEqual(page.rows(), [[5, "Idle"], [4, "Running"], [3, "Finished"]], "an agent that still works keeps its task at work");
  const badges = [...page.openDetail(issue(5, "launched")).querySelectorAll(".issue-detail-status span")].map(node => node.textContent);
  assert.ok(badges.includes("Agent is idle") && !badges.includes("Idle"), badges.join());
});

test("AC-042: the detail lists every run on the issue and opens each one's terminal", async t => {
  const focused = [];
  const page = await mount({ windows: [agent("a", 3), agent("b", 3, { status: "waiting" })],
    surface: { focusWindowLocally: id => focused.push(id) } });
  t.after(page.close);
  const entry = issue(3, "launched");
  page.show([entry]);
  assert.deepEqual([...page.body.querySelectorAll('.knowledge-row [data-key="who"]')].map(node => node.textContent), ["Codex"], "a row names the tools");
  const rows = [...page.openDetail(entry).querySelectorAll(".issue-detail-agent")];
  assert.deepEqual(rows.map(row => [row.querySelector(".issue-detail-agent-name").textContent, row.querySelector(".knowledge-row-badge").textContent]),
    [["a", "Running"], ["b", "Needs input"]]);
  rows[1].querySelector('[data-action="open-agent-terminal"]').click();
  assert.deepEqual(focused, ["b"]);
});

// FR-086, AC-086; FR-061: a spec Issue of the old form is an ordinary row.
test("a task's details stand between its theme and its spec, in words for a task", async t => {
  const opened = [], read = [];
  const rules = Array.from({ length: 6 }, (_, index) => ({ id: `FR-00${index + 1}`, nodes: [{ type: "paragraph", children: [{ type: "text", text: `Rule ${index + 1}.` }] }] }));
  const page = await mount({ surface: { openTask: () => true, openSpec: (...spec) => opened.push(spec), readSpecRules: number => read.push(number),
    parentThemeForIssue: number => number === 1 ? { number: 90, title: "Checkout", url: "https://example.test/90", total: 2, completed: 1 } : null,
    specsForIssue: number => number === 1 ? [{ id: "stock", title: "Stock", rules }] : [],
  } });
  t.after(page.close);
  const entry = issue(1, null, { is_spec: true, labels: ["gwt-spec"] }), other = issue(2);
  page.show([entry, other, issue(90, null, { labels: ["gwt-theme"] })]);
  assert.deepEqual(page.rows().map(([number]) => number), [2, 1], "a theme is no task before the themes are read");
  assert.doesNotMatch(page.body.querySelector('.knowledge-row[data-issue-number="1"]').textContent, /Spec/);
  const pane = page.openDetail(entry, { sections: [{ title: "Acceptance Criteria", body: "- [ ] AC-1: Counted", content: { type: "acceptance", items: [{ id: "AC-1", text: "Counted", done: false }] } }] });
  assert.equal(pane.querySelector(".issue-detail-header > :first-child").textContent, "ThemeCheckout›");
  assert.equal(pane.querySelector('[role="progressbar"][aria-label^="Theme"]'), null, "the theme's own screen counts it");
  assert.deepEqual([...pane.querySelectorAll(".task-talk__tabs button")].map(node => node.textContent), ["Conversation", "Terminal", "Details"]);
  const spec = pane.querySelector(".task-spec");
  assert.match(spec.textContent, /^Spec: Stock/);
  assert.match(spec.previousElementSibling.textContent, /^Done when/);
  assert.deepEqual(read, [1], "once for each task that is opened");
  assert.match(spec.textContent, /This task takes care of these 6 rules\.FR-001Rule 1\./);
  assert.equal(spec.querySelectorAll("div > ul > li").length, 4);
  assert.equal(spec.querySelector("details summary").textContent, "2 more");
  assert.equal(spec.querySelectorAll("details li").length, 2);
  spec.querySelector('[data-open-spec="stock"]').click();
  assert.deepEqual(opened, [["stock", 1, "Issue 1"]]);
  const plain = page.openDetail(other);
  assert.deepEqual([plain.querySelector(".task-spec"), plain.querySelector(".task-theme")], [null, null]);
  assert.equal(page.action("close-issue").textContent, "Close task");
});

test("AC-043: the detail leads to Home and to the theme; nothing is sent from here", async t => {
  const calls = [];
  const page = await mount({ asked: ASKED, surface: {
    openDecisions: () => calls.push("decisions"), askProjectManager: value => calls.push(value), openTheme: number => calls.push(number),
    parentThemeForIssue: () => ({ number: 90, title: "Checkout", url: "https://example.test/90", total: 2, completed: 1 }),
  } });
  t.after(page.close);
  const entry = issue(1, "needs_human", { error_message: "Which format?" });
  page.show([entry]);
  page.openDetail(entry);
  const before = page.sent.length;
  for (const name of ["answer-on-home", "ask-pm", "open-theme"]) page.action(name).click();
  assert.deepEqual(calls, ["decisions", { number: 1, title: "Issue 1" }, 90]);
  assert.equal(page.sent.length, before);
});

const markdown = body => ({ title: "Comment 1", body, body_tree: [{ kind: "paragraph", children: [{ kind: "text", text: body }] }] });
const submit = form => form.dispatchEvent(new globalThis.window.Event("submit", { bubbles: true, cancelable: true }));
async function edited(t, options) {
  const page = await mount(options);
  t.after(page.close);
  const entry = issue(6);
  page.show([entry]);
  const detail = { title: "Issue 6", state: "open", sections: [{ title: "Description", body: "Body", content: { type: "markdown_tree", nodes: [], body: "Body" } }] };
  const pane = page.openDetail(entry, detail);
  const request = () => page.sent.filter(message => message.kind === "edit_issue").at(-1);
  const answer = extra => page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue",
    request_id: request().request_id, detail: { number: 6, labels: [], related_works: [], ...detail, ...extra } });
  const refuse = message => page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_error", id: "win-1", knowledge_kind: "issue",
    request_id: request().request_id, message });
  return { ...page, pane, request, answer, refuse };
}

test("AC-044: a new title is sent with the one on screen and shows once GitHub took it", async t => {
  const page = await edited(t);
  page.action("rename-issue").click();
  typeInto(page.body.querySelector('[data-issue-draft="title:6"]'), "Clearer title");
  submit(page.body.querySelector(".issue-title-form"));
  assert.deepEqual(page.request().change, { kind: "rename", title: "Clearer title", previous: "Issue 6" });
  assert.equal(page.action("save-issue-title").disabled, true);

  page.refuse('The title was changed to "Other" meanwhile. Check it and try again.');
  assert.match(page.body.querySelector(".issue-title-form [role=alert]").textContent, /"Other" meanwhile/);
  assert.equal(page.body.querySelector('[data-issue-draft="title:6"]').value, "Clearer title");

  submit(page.body.querySelector(".issue-title-form"));
  page.answer({ title: "Clearer title" });
  assert.equal(page.body.querySelector(".issue-detail-title").textContent, "Clearer title");
  assert.match(page.body.querySelector('.knowledge-row[data-issue-number="6"]').textContent, /Clearer title/);
});

test("AC-044: the row's copy of an issue cannot be changed before the issue itself arrives", async t => {
  const page = await mount();
  t.after(page.close);
  page.show([issue(6)]);
  page.surface.requestKnowledgeDetail("win-1", "issue", 6);
  assert.match(page.body.querySelector(".issue-detail-title").textContent, /Issue 6/);
  for (const action of ["rename-issue", "close-issue"]) assert.equal(page.action(action), null, action);
  const request = page.sent.filter(message => message.kind === "select_knowledge_bridge_entry").at(-1);
  page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue", request_id: request.request_id,
    detail: { number: 6, title: "Issue 6", state: "open", labels: [], sections: [], related_works: [] } });
  for (const action of ["rename-issue", "close-issue"]) assert.ok(page.action(action), action);
});

test("AC-050: the description is edited as GitHub holds it, and a refused save keeps the text", async t => {
  const page = await edited(t);
  page.action("edit-issue-body").click();
  const field = () => page.body.querySelector('[data-issue-draft="body:6"]');
  assert.equal(shownIn(field()), "Body");
  typeInto(field(), "Body\n\nMore");
  submit(page.body.querySelector(".issue-body-form"));
  assert.deepEqual(page.request().change, { kind: "body", body: "Body\n\nMore", previous: "Body" });
  assert.equal(page.action("save-issue-body").disabled, true);

  page.refuse("The description was changed meanwhile.");
  assert.match(page.body.querySelector(".issue-body-form [role=alert]").textContent, /changed meanwhile/);
  assert.equal(field().value, "Body\n\nMore");

  submit(page.body.querySelector(".issue-body-form"));
  page.answer({ sections: [{ ...markdown("Body\n\nMore"), title: "Description" }] });
  assert.equal(field(), null);

  // Nothing to save sends nothing.
  page.action("edit-issue-body").click();
  submit(page.body.querySelector(".issue-body-form"));
  assert.equal(field(), null);
  assert.equal(page.sent.filter(message => message.kind === "edit_issue").length, 2);
});

// The task is read again, and holds what GitHub has by now.
const reread = (page, detail) => {
  const request = page.sent.filter(message => message.kind === "select_knowledge_bridge_entry").at(-1);
  assert.ok(request, "the task is read again");
  page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue", request_id: request.request_id,
    detail: { number: 6, title: "Issue 6", state: "open", labels: [], related_works: [], sections: [], ...detail } });
};
const described = body => ({ sections: [{ ...markdown(body), title: "Description" }] });

test("a task that opens or closes again on GitHub is read again while it is open here (FR-051)", async t => {
  const page = await mount();
  t.after(page.close);
  const reads = () => page.sent.filter(message => message.kind === "select_knowledge_bridge_entry").length;
  const open = () => page.action("close-issue") !== null;
  page.show([issue(6)]);
  page.surface.requestKnowledgeDetail("win-1", "issue", 6);
  reread(page, {});
  page.show([issue(6)]);
  assert.equal(reads(), 1, "nothing changed");
  page.show([issue(6, undefined, { state: "closed" })]);
  assert.equal(reads(), 2);
  reread(page, { state: "closed" });
  assert.equal(open(), false);
  page.show([issue(6)]);
  assert.equal(reads(), 3);
  reread(page, {});
  assert.equal(open(), true, "it does not stay closed on the page");
  // The list drops a closed issue when it is read from GitHub again.
  page.show([issue(7)]);
  assert.equal(reads(), 4);
  reread(page, { state: "closed" });
  assert.equal(open(), false);
  page.show([issue(7)]);
  assert.equal(reads(), 4, "it is read once");
});

test("AC-050: a description that changed while it is edited is not overwritten by the first Save", async t => {
  const page = await edited(t);
  page.action("edit-issue-body").click();
  const field = () => page.body.querySelector('[data-issue-draft="body:6"]');
  const save = () => submit(page.body.querySelector(".issue-body-form"));
  typeInto(field(), "My words");
  // The task is read again while the person writes.
  page.surface.requestKnowledgeDetail("win-1", "issue", 6);
  reread(page, described("Agent's words"));
  assert.equal(shownIn(field()), "My words");
  save();
  assert.deepEqual(page.request().change, { kind: "body", body: "My words", previous: "Body" });

  // Refused: the newer text is on screen, and a second Save is on purpose.
  page.refuse("The description was changed meanwhile.");
  reread(page, described("Agent's words"));
  assert.equal(shownIn(field()), "My words");
  assert.match(page.body.querySelector(".issue-detail-body").textContent, /Newer description on GitHub.*Agent's words/);
  assert.match(page.body.querySelector(".issue-body-form [role=alert]").textContent, /Save again to replace it/);
  save();
  assert.equal(page.request().change.previous, "Agent's words");

  // Changed once more meanwhile: that text is not overwritten unseen either.
  page.refuse("The description was changed meanwhile.");
  reread(page, described("Third text"));
  assert.match(page.body.querySelector(".issue-detail-body").textContent, /Third text/);
  save();
  page.answer(described("My words"));
  assert.equal(field(), null);
  assert.doesNotMatch(page.body.querySelector(".issue-detail-body").textContent, /Newer description/);
});

test("AC-044: a title that changed while it is edited is told, and the next Save replaces it", async t => {
  const page = await edited(t);
  const save = () => submit(page.body.querySelector(".issue-title-form"));
  page.action("rename-issue").click();
  typeInto(page.body.querySelector('[data-issue-draft="title:6"]'), "My title");
  page.surface.requestKnowledgeDetail("win-1", "issue", 6);
  reread(page, { title: "Agent's title" });
  save();
  assert.equal(page.request().change.previous, "Issue 6");
  page.refuse('The title was changed to "Agent\'s title" meanwhile.');
  reread(page, { title: "Agent's title" });
  assert.match(page.body.querySelector(".issue-title-form [role=alert]").textContent, /"Agent's title" now/);
  assert.equal(shownIn(page.body.querySelector('[data-issue-draft="title:6"]')), "My title");
  save();
  assert.deepEqual(page.request().change, { kind: "rename", title: "My title", previous: "Agent's title" });
});

test("AC-050: a refusal for another reason does not let the next Save overwrite unseen", async t => {
  const page = await edited(t);
  page.action("edit-issue-body").click();
  typeInto(page.body.querySelector('[data-issue-draft="body:6"]'), "My words");
  submit(page.body.querySelector(".issue-body-form"));
  page.refuse("GitHub did not change the description.");
  reread(page, described("Body"));
  assert.match(page.body.querySelector(".issue-body-form [role=alert]").textContent, /GitHub did not change/);
  assert.doesNotMatch(page.body.querySelector(".issue-detail-body").textContent, /Newer description/);
  submit(page.body.querySelector(".issue-body-form"));
  assert.equal(page.request().change.previous, "Body");
});

for (const forced of [false, true]) {
  test(`an edit whose answer is lost with the connection can be sent again (${forced ? "page repaired" : "reconnected"})`, async t => {
    const page = await edited(t);
    const { surface } = page;
    const connection = online => {
      surface.handleKnowledgeTransportChange(online, online && forced);
      if (online && forced) surface.resyncKnowledge(["win-1"]);
    };
    connection(true);
    page.action("edit-issue-body").click();
    const field = () => page.body.querySelector('[data-issue-draft="body:6"]');
    typeInto(field(), "My words");
    submit(page.body.querySelector(".issue-body-form"));
    assert.equal(field().disabled, true);
    connection(false);
    assert.equal(field().disabled, false);
    assert.equal(shownIn(field()), "My words");
    assert.match(page.body.querySelector(".issue-body-form [role=alert]").textContent, /connection to gwt was lost/);
    connection(true);
    reread(page, described("Body"));
    assert.doesNotMatch(page.body.querySelector(".issue-detail-body").textContent, /Loading detail/);
    submit(page.body.querySelector(".issue-body-form"));
    assert.equal(page.request().change.previous, "Body");

    // Lost again, but this time GitHub had taken it.
    connection(false);
    connection(true);
    reread(page, described("My words"));
    assert.equal(field(), null);
  });

  test(`a task opened as the connection is replaced does not stay on Loading detail (${forced ? "page repaired" : "reconnected"})`, async t => {
    const page = await mount();
    t.after(page.close);
    page.show([issue(6), issue(7)]);
    const { surface } = page;
    const selects = () => page.sent.filter(message => message.kind === "select_knowledge_bridge_entry");
    const connection = online => {
      surface.handleKnowledgeTransportChange(online, online && forced);
      if (online && forced) surface.resyncKnowledge(["win-1"]);
    };
    const loading = () => /Loading detail/.test(page.body.querySelector(".knowledge-detail-pane").textContent);
    connection(true);
    surface.requestKnowledgeDetail("win-1", "issue", 6);
    connection(false);
    connection(false);
    connection(true);
    assert.deepEqual(selects().map(message => message.number), [6, 6], "the read that was lost is asked for once more");
    assert.equal(loading(), true);
    reread(page, {});
    assert.equal(loading(), false);

    // Opened while offline: the page sends that request itself once it is back.
    connection(false);
    surface.requestKnowledgeDetail("win-1", "issue", 7);
    connection(true);
    assert.deepEqual(selects().map(message => message.number), [6, 6, 7]);
    reread(page, { number: 7, title: "Issue 7" });
    assert.equal(loading(), false);
    connection(false);
    connection(true);
    assert.equal(selects().length, 3, "a task that was read is not read again");
  });
}

test("AC-046: a close whose answer is lost stops the agents once the task is seen closed", async t => {
  const page = await edited(t, { windows: [agent("run", 6)] });
  page.surface.handleKnowledgeTransportChange(true);
  page.action("close-issue").click();
  page.action("close-issue-not-needed").click();
  page.surface.handleKnowledgeTransportChange(false);
  const stops = () => page.sent.filter(message => message.kind === "stop_window").map(message => message.id);
  assert.deepEqual(stops(), []);
  page.surface.handleKnowledgeTransportChange(true);
  reread(page, { state: "closed" });
  assert.deepEqual(stops(), ["run"]);
});

test("AC-046: two issues closed one after the other each stop their agent or say why not", async t => {
  const page = await mount({ windows: [agent("six", 6), agent("seven", 7), agent("eight", 8)] });
  t.after(page.close);
  page.show([issue(6), issue(7), issue(8)]);
  const closes = [6, 7, 8].map(number => {
    page.openDetail(issue(number), { sections: [{ ...markdown("Body"), title: "Description" }] });
    page.action("close-issue").click();
    page.action("close-issue-not-needed").click();
    return page.sent.filter(message => message.kind === "edit_issue").at(-1);
  });
  const receive = event => page.surface.applyKnowledgeReceiveEvent({ id: "win-1", knowledge_kind: "issue", ...event });
  const closed = ({ request_id, number }) => receive({ kind: "knowledge_detail", request_id,
    detail: { number, title: `Issue ${number}`, state: "closed", labels: [], sections: [], related_works: [] } });
  const stops = () => page.sent.filter(message => message.kind === "stop_window").map(message => message.id);
  closed(closes[0]);
  assert.deepEqual(stops(), ["six"]);
  receive({ kind: "knowledge_error", request_id: closes[1].request_id, message: "GitHub did not close the issue." });
  closed(closes[2]);
  assert.deepEqual(stops(), ["six", "eight"]);
  page.openDetail(issue(7), { sections: [{ ...markdown("Body"), title: "Description" }] });
  assert.match(page.body.querySelector(".issue-close-confirm [role=alert]").textContent, /did not close/);
});

test("a task opened before the Tasks screen was ever shown is read and shown", async t => {
  const targets = new Map([["issue", { knowledgeKind: "issue", number: 900 }]]);
  const page = await mount({ surface: { pendingIndexOpenTargetsByPreset: targets } });
  t.after(page.close);
  // The list need not hold the task, such as one that was closed.
  page.show([issue(6)]);
  const request = page.sent.find(message => message.kind === "select_knowledge_bridge_entry");
  assert.equal(request?.number, 900);
  page.surface.applyKnowledgeReceiveEvent({ kind: "knowledge_detail", id: "win-1", knowledge_kind: "issue", request_id: request.request_id,
    detail: { number: 900, title: "Old task", state: "closed", labels: [], sections: [], related_works: [] } });
  assert.equal(page.body.querySelector(".issue-detail-title").textContent, "Old task");
  assert.equal(targets.size, 0);
});

test("AC-051: a similar open issue is offered before a second one is registered", async t => {
  const page = await edited(t);
  page.show([issue(6), { ...issue(7), title: "Export the board as Markdown" },
    { ...issue(8), title: "Export the board as Markdown files", state: "closed" }]);
  page.action("issue-new").click();
  const title = page.body.ownerDocument.querySelector('[data-role="issue-new-title"]');
  const similar = () => [...page.body.ownerDocument.querySelectorAll(".issue-new-similar button")];
  typeInto(title, "Export board to Markdown");
  assert.deepEqual(similar().map(button => button.textContent), ["#7 Export the board as MarkdownNot queued"]);
  typeInto(title, "Rotate the log files");
  assert.deepEqual(similar(), []);
  typeInto(title, "export the board");
  similar()[0].click();
  assert.equal(page.sent.at(-1).number, 7);
  assert.equal(page.body.ownerDocument.querySelector(".issue-new-popover").classList.contains("open"), false);
});

test("AC-045: a comment is posted once, keeps its draft when refused, and shows who wrote it and when", async t => {
  const page = await edited(t, { surface: { formatTime: value => ({ text: `at ${value}`, title: value }) } });
  assert.match(page.body.querySelector(".issue-comments").textContent, /No comments yet/);
  typeInto(page.body.querySelector('[data-issue-draft="comment:6"]'), "Please use CSV");
  submit(page.body.querySelector(".issue-comment-form"));
  submit(page.body.querySelector(".issue-comment-form"));
  assert.equal(page.sent.filter(message => message.kind === "edit_issue").length, 1);
  page.refuse("GitHub did not post the comment.");
  assert.equal(page.body.querySelector('[data-issue-draft="comment:6"]').value, "Please use CSV");
  assert.match(page.body.querySelector(".issue-comment-form [role=alert]").textContent, /did not post/);

  submit(page.body.querySelector(".issue-comment-form"));
  page.answer({ sections: [{ ...markdown("Please use CSV"), comment: { author: "octocat", created_at: "2026-12-24T01:00:00Z" } },
    { ...markdown("x".repeat(900)), title: "Comment 2", comment: {} }] });
  const comments = [...page.body.querySelectorAll(".issue-comment")];
  assert.deepEqual(comments.map(node => [node.querySelector("summary").textContent, node.hasAttribute("open")]),
    [["octocatat 2026-12-24T01:00:00Z", true], ["Comment 2", false]]);
  assert.equal(page.body.querySelector('[data-issue-draft="comment:6"]').value, "");
});

test("AC-046: closing says what happens first and stops the agents only after GitHub closed the issue", async t => {
  const page = await edited(t, { windows: [agent("run", 6)] });
  page.action("close-issue").click();
  assert.match(page.body.querySelector(".issue-close-confirm").textContent, /run stops working on it\.The GitHub issue is closed too\./);
  page.action("close-issue-done").click();
  assert.deepEqual(page.request().change, { kind: "close", reason: "completed" });
  page.refuse("This issue cannot be closed as done.");
  const stops = () => page.sent.filter(message => message.kind === "stop_window").map(message => message.id);
  assert.deepEqual(stops(), []);
  assert.match(page.body.querySelector(".issue-close-confirm [role=alert]").textContent, /cannot be closed as done/);

  page.action("close-issue-not-needed").click();
  page.answer({ state: "closed" });
  assert.deepEqual(stops(), ["run"]);
  assert.equal(page.body.querySelector(".issue-close-confirm"), null);
  assert.equal(page.action("close-issue"), null);
  assert.equal(page.action("rename-issue"), null);
});

test("AC-047: the pull request says which checks, review and merge conditions are open, and nothing it did not see", async t => {
  const work = { id: "w", pr_number: 21, pr_url: "https://github.com/example/repo/pull/21", pr_state: "OPEN" };
  const page = await mount({ surface: { getActiveWorkProjection: () => ({ active_works: [work] }) } });
  t.after(page.close);
  const entry = issue(6, null, { related_work_refs: [{ id: "w" }] });
  page.show([entry]);
  page.openDetail(entry);
  const facts = () => [...page.body.querySelectorAll(".issue-pull-request dt")]
    .map(node => [node.textContent, node.nextElementSibling.textContent]);
  const status = record => {
    page.surface.applySchedulerStatus({ autonomous_issues: [{ issue_number: 6, attempts: 1, ...record }] });
    page.surface.renderKnowledgeBridge("win-1");
  };
  assert.deepEqual(facts(), [["State", "Open"]]);
  assert.equal(page.body.querySelector(".issue-pull-request a").href, work.pr_url);

  status({ phase: "reviewing", attempts: 2, gate_hold: { since: "", scans: 1, reason:
    "ci: required checks of develop not passed: Unit (failed), Lint (pending); review: the independent review did not pass; mergeability: PR has merge conflicts with its base branch" } });
  assert.deepEqual(facts(), [["State", "Open"], ["Checks", "Failed: Unit. Not finished: Lint"], ["Review", "In progress"],
    ["Merge", "On hold: PR has merge conflicts with its base branch"], ["Attempts", "2"]]);

  // task-conversation-screen FR-081: each failed check opens its own result.
  status({ gate_hold: { since: "", scans: 1, reason: "ci: required checks of develop not passed: Unit (failed), Old (failed), Lint (pending)",
    failed_checks: { Unit: "https://github.com/example/repo/actions/runs/1/job/2", Old: "javascript:alert(1)" } } });
  assert.deepEqual([...page.body.querySelectorAll(".issue-check-result a")].map(link => [link.textContent, link.href]),
    [["See the result of Unit", "https://github.com/example/repo/actions/runs/1/job/2"]]);

  status({ phase: "reviewing", review_failure: { reviewed_sha: "a", criteria: [{ id: "AC-1", evidence: "no test" }] } });
  assert.deepEqual(facts(), [["State", "Open"], ["Review", "Changes needed\nAC-1: no test"]]);

  status({ phase: "delivering" });
  assert.deepEqual(facts().slice(1), [["Checks", "Passed"], ["Review", "Passed"], ["Merge", "Ready. Waiting for GitHub to merge it."]]);

  // pr-management AC-008, AC-009.
  status({ phase: "delivering", gate_hold: { since: "", scans: 0, reason: "checking: GitHub has not said whether the PR can merge" } });
  assert.deepEqual(facts().slice(1), [["Checks", "Passed"], ["Review", "Passed"], ["Merge", "GitHub is still checking whether it can be merged."]]);
  status({ phase: "delivering", gate_hold: { since: "", scans: 0, reason: "approval: required on GitHub" } });
  assert.deepEqual(facts().slice(1), [["Checks", "Passed"], ["Review", "Passed"], ["Merge", "Waiting for an approval on GitHub. It merges by itself after that."]]);
  status({ phase: "reviewing", gate_hold: { since: "", scans: 1, reason: "review: changes requested on GitHub; hold: A reviewer asked for changes on GitHub." } });
  assert.deepEqual(facts().slice(1), [["Checks", "Passed"], ["Review", "Changes requested on GitHub"],
    ["Merge", "On hold: A reviewer asked for changes on GitHub."]]);
});

test("an issue that closed is not in line, although the queue still lists it", async t => {
  const page = await mount();
  t.after(page.close);
  const entry = issue(6, "queued", { queue_position: 1 });
  page.show([entry]);
  const pane = page.openDetail(entry);
  assert.match(pane.textContent, /Queued/);
  page.openDetail({ ...entry, state: "closed" });
  assert.match(pane.textContent, /This issue is closed/);
  assert.match(pane.textContent, /Finished/);
  assert.doesNotMatch(pane.textContent, /Queued|Next to start|Launch now/);
});

test("a newer standing after reopening supersedes the old closed detail", async t => {
  const page = await mount();
  t.after(page.close);
  const entry = issue(6);
  page.show([entry]);
  const pane = page.openDetail({ ...entry, state: "closed" });
  page.surface.applySchedulerInbox([{ issue: entry, state: "queued" }]);
  page.surface.applySchedulerStatus({ enabled: true, terminal_queue: [{ number: 6 }] });
  page.surface.renderKnowledgeBridge("win-1");
  assert.deepEqual(page.rows(), [[6, "Queued · 1"]]);
  assert.match(pane.querySelector(".issue-detail-status").textContent, /Queued/);
  assert.doesNotMatch(pane.querySelector(".issue-detail-status").textContent, /Finished|Closed/);
});

test("a pull request that was open when the task ended is not said to be open", async t => {
  const work = { id: "w", pr_number: 21, pr_url: "https://github.com/example/repo/pull/21", pr_state: "OPEN" };
  const page = await mount({ surface: { getActiveWorkProjection: () => ({ active_works: [work] }) } });
  t.after(page.close);
  const entry = issue(6, null, { state: "closed", related_work_refs: [{ id: "w" }] });
  page.show([entry]);
  page.openDetail(entry);
  assert.equal(page.body.querySelector(".issue-pull-request dd").textContent, "Not read since the task ended");
  assert.match(page.body.textContent, /PR #21/);
  assert.doesNotMatch(page.body.textContent, /PR #21 · OPEN/);
});

test("tasks that one agent does together name each other, and the PM can be asked to separate them", async t => {
  const asked = [];
  const page = await mount({ surface: { askProjectManager: request => asked.push(request) } });
  t.after(page.close);
  const entry = issue(6);
  page.show([entry, issue(7), issue(8)]);
  const share = members => page.surface.applySchedulerInbox([
    { issue: { number: 6 }, state: "launched", dependency: { blocked_by: [], cycle: false, bundle_with: [7, 8] } },
    { issue: { number: 7 }, state: members.includes(7) ? "bundled_with" : "queued", dependency: { blocked_by: [], cycle: false, bundle_with: [], ...(members.includes(7) ? { bundled_with: 6 } : {}) } }]);
  share([7]);
  page.openDetail(entry);
  const others = () => [...page.body.querySelectorAll('[data-action="open-together"]')].map(node => node.textContent);
  assert.deepEqual(others(), ["#7"], "one that was not taken in is not named");
  page.action("ask-to-separate").click();
  assert.deepEqual(asked, [{ number: 6, title: "Issue 6", request: "Please give this task an agent of its own, apart from #7." }]);
  share([]);
  page.surface.renderKnowledgeBridge("win-1");
  assert.deepEqual(others(), []);
});

// issue-completion-settlement FR-034.
test("a merged task that only the person can check needs them, and other checks after the merge do not", async t => {
  const page = await mount();
  t.after(page.close);
  const reason = "The change is in. 2 things are left for you to check.";
  page.show([issue(4, "awaiting_verification", { own_checks: 2, stuck: { kind: "decision", reason } }), issue(5, "awaiting_verification")]);
  assert.deepEqual(page.rows(), [[4, "Needs you"], [5, "Stuck"]]);
  assert.match(page.body.querySelector('[data-issue-number="4"] small').textContent, /2 things are left for you to check/);
});

// operator-design-system FR-095.
test("a task that is pressed goes to its new place after it is let go, whichever section that is in", async t => {
  const page = await mount();
  t.after(page.close);
  page.show([issue(1, "launched"), issue(2, "queued", { queue_position: 1 }), issue(3)]);
  const order = () => page.rows().map(([number]) => number), before = order();
  const row = page.body.querySelector('[data-issue-number="3"] .knowledge-row-select');
  row.dispatchEvent(new window.Event("pointerdown", { bubbles: true }));
  page.show([issue(1, "launched"), issue(2, "queued", { queue_position: 1 }), issue(3, "agent_failed")]);
  assert.deepEqual(order(), before);
  window.dispatchEvent(new window.Event("pointerup"));
  await new Promise(resolve => setTimeout(resolve, 100));
  assert.deepEqual(order(), [3, 2, 1]);
});

test("what a press on a task does shows with the click, and does not wait for the rows", async t => {
  const page = await mount();
  t.after(page.close);
  page.show([issue(1), issue(2)]);
  page.filter("unqueued").click();
  await new Promise(resolve => setImmediate(resolve));
  const box = page.body.querySelector('[data-issue-number="1"] [data-action="queue-select"]');
  box.dispatchEvent(new window.Event("pointerdown", { bubbles: true }));
  window.dispatchEvent(new window.Event("pointerup"));
  // The window hears a click first; linkedom has no way down from it.
  window.dispatchEvent(new window.Event("click"));
  box.click();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(page.body.querySelector('[data-issue-number="1"] [data-action="queue-select"]').checked, true);
  assert.ok(page.body.querySelector('[data-action="bulk-clear"]'));
});
