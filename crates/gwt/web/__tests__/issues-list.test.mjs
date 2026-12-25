// The Issues list of mock v4 (SPEC issue-window-sole-work-surface FR-046..FR-050,
// AC-039..AC-043): headings, filters, the bar for selected rows, and what the
// detail says about a failure, the agents and the way to Home.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";
import { keepHomeQuote, takeHomeQuote } from "../home-quote.js";

const url = path => new URL(path, import.meta.url).href;
async function importSurface() {
  let source = readFileSync(new URL("../knowledge-kanban-surface.js", import.meta.url), "utf8")
    .replace('from "/focus-trap.js"', 'from "data:text/javascript,export function createFocusTrap(){return()=>{}}"')
    .replace('from "./launch-pending-controller.js"', 'from "data:text/javascript,export function createLaunchOperationId(){return%20%22t%22}"');
  source = source.replace(/from "\.\/([^"]+)"/g, (_, name) => `from "${url(`../${name}`)}"`);
  return import(`data:text/javascript;base64,${Buffer.from(source).toString("base64")}`);
}
const issue = (number, monitor_state = null, extra = {}) => ({ number, title: `Issue ${number}`, state: "open",
  labels: [], is_spec: false, monitor_state, queue_position: null, related_work_refs: [], ...extra });
const agent = (id, number, extra = {}) => ({ id, preset: "agent", session_id: `s-${id}`, linked_issue_number: number, status: "running", ...extra });

async function mount({ windows = [], surface: extra = {} } = {}) {
  const { createKnowledgeKanbanSurface } = await importSurface();
  const { document, window } = parseHTML("<!doctype html><html><body><div id='issues'></div></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const body = document.getElementById("issues");
  const win = { id: "win-1", preset: "issue" };
  const sent = [];
  const byIssue = {};
  for (const item of windows) (byIssue[item.linked_issue_number] ??= []).push({ window_id: item.id, session_id: item.session_id });
  const surface = createKnowledgeKanbanSurface({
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
    openIssueLaunchWizard() {}, launchPending: {},
    agentActivityModel: createUiStateStore({ snapshot: { host_id: "host", observed_at: "2026-12-24T00:00:00Z" }, byIssue, agents: [], count: windows.length, issueCount: 0, pmCount: 0 }),
    windowDisplayTitle: item => item.id, windowRoleBadgeLabel: () => "Codex", ...extra,
  });
  surface.mountKnowledgeWindow(win, body);
  const load = sent.find(message => message.kind === "load_knowledge_bridge");
  const show = entries => surface.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: win.id, knowledge_kind: "issue",
    request_id: load.request_id, entries, refresh_enabled: true });
  const action = name => body.querySelector(`[data-action="${name}"]`);
  const filter = name => body.querySelector(`[data-issue-list-filter="${name}"]`);
  const headings = () => [...body.querySelectorAll("[data-queue-column]")].filter(node => !node.hidden)
    .map(node => [node.querySelector("h3").textContent, [...node.querySelectorAll(".knowledge-row")].map(row => Number(row.dataset.issueNumber))]);
  const openDetail = (entry, detail = {}) => {
    surface.requestKnowledgeDetail(win.id, "issue", entry.number);
    const state = surface.knowledgeBridgeStateMap.get(win.id);
    state.detailLoading = false;
    state.detail = { number: entry.number, title: entry.title, state: entry.state, labels: [], sections: [], related_works: [], ...detail };
    surface.renderKnowledgeBridge(win.id);
    return body.querySelector(".knowledge-detail-pane");
  };
  return { surface, body, sent, show, action, filter, headings, openDetail, close: () => surface.clearKnowledgeBridgeState(win.id) };
}

test("AC-039: every issue is under exactly one heading, in the order a person looks", async t => {
  const page = await mount({ windows: [agent("run", 3), agent("ask", 8, { status: "waiting" }), agent("broken", 9, { status: "error" })] });
  t.after(page.close);
  page.show([issue(1, "needs_human", { error_message: "Which format?" }), issue(2, "launch_failed", { error_message: "no such tool" }),
    issue(3, "launched"), issue(4, "blocked_by_claim"), issue(5, "queued", { queue_position: 1 }), issue(6),
    issue(7, null, { state: "closed" }), issue(8, "launched"), issue(9, "launched")]);
  assert.deepEqual(page.headings(), [["Needs you · 2", [1, 8]], ["Error · 2", [2, 9]], ["Stuck · 1", [4]],
    ["Running · 1", [3]], ["Waiting to start · 1", [5]], ["Not in the queue · 1", [6]]]);
});

test("AC-040: the filters count what they show, and closed issues are not in the list", async t => {
  const page = await mount();
  t.after(page.close);
  page.show([issue(1, "launch_failed"), issue(2), issue(3, null, { state: "closed" }), issue(4, "released")]);
  const labels = [...page.body.querySelectorAll("[data-issue-list-filter]")].map(node => node.textContent);
  assert.deepEqual(labels, ["Open 3", "In progress 1", "Waiting to start 0", "Not in the queue 1"]);
  assert.equal(page.filter("open").getAttribute("aria-pressed"), "true");
  assert.deepEqual(page.headings().at(-1), ["Done · 1", [4]], "work that landed on an issue GitHub still has open stays reachable");
  page.filter("active").click();
  assert.deepEqual(page.headings(), [["Error · 1", [1]]]);

  const search = page.body.querySelector(".knowledge-search");
  search.value = "nothing like this";
  search.dispatchEvent(new window.Event("input", { bubbles: true }));
  assert.deepEqual(page.headings(), []);
  assert.match(page.body.querySelector(".issue-list-empty").textContent, /No issues match “nothing like this”/);
  page.action("issue-list-search").click();
  assert.equal(search.value, "");
  assert.deepEqual(page.headings(), [["Error · 1", [1]]]);
});

test("AC-040: a closed issue opens in the detail, and a list of only closed issues says where they are", async t => {
  let home = 0;
  const page = await mount({ surface: { openHome: () => { home += 1; } } });
  t.after(page.close);
  const closed = issue(3, null, { state: "closed" });
  page.show([closed]);
  assert.equal(page.body.querySelectorAll(".knowledge-row").length, 0);
  assert.match(page.body.querySelector(".issue-list-empty").textContent, /^No open issues\. Closed issues open from their theme, Search or a link\./);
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
  assert.match(empty(), /Nothing matches “slow start” here\. Searching by meaning is not working/);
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
  assert.equal(empty(), "No issues match “slow start” here.");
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

test("AC-049: an issue in the queue says why it does not start, and says nothing when nothing holds it", async t => {
  const page = await mount({ surface: { formatResume: value => ({ text: `today ${value.slice(11, 16)}`, title: value }) } });
  t.after(page.close);
  const waiting = issue(5, "queued", { queue_position: 1 });
  const status = change => page.surface.applyIssueMonitorStatus({ enabled: true, state: "active", active_count: 0, max_active_agents: 2,
    terminal_queue: [{ number: 5 }], ...change });
  page.show([waiting]);
  const rule = () => page.body.querySelector('[data-queue-column="queued"] .issue-queue-rule').textContent;
  const detail = () => page.body.querySelector(".issue-detail-wait")?.textContent ?? null;
  status({});
  page.openDetail(waiting);
  assert.equal(rule(), "Launches from top to bottom");
  status({ enabled: true, state: "disabled" });
  assert.equal(rule(), "Launches from top to bottom", "a started project is not called stopped before its next scan");
  assert.equal(detail(), null);
  for (const [change, text] of [
    [{ enabled: false, state: "disabled" }, /project is stopped/],
    [{ state: "auth_required" }, /sign in again/],
    [{ github_budget: { core: { throttled: true, backoff_until: "2026-12-25T14:00:00Z" } } }, /GitHub's request limit is reached\. The queue goes on today 14:00\./],
    [{ state: "quota_hold", quota_hold: { provider: "codex", reset_at: "2026-12-25T18:30:00Z" } }, /AI tool's limit is reached\. The queue goes on today 18:30\./],
    [{ active_count: 2 }, /All 2 places are in use/],
  ]) {
    status(change);
    assert.match(rule(), text);
    assert.match(detail(), text);
  }
  status({});
  page.show([issue(5, "not_ready", { queue_position: 1, exclusion_reason: "no acceptance criteria" })]);
  assert.equal(rule(), "Launches from top to bottom", "one issue's reason is not the project's");
  page.openDetail(issue(5, "not_ready", { queue_position: 1 }));
  assert.equal(detail(), "no acceptance criteria");
});

test("a project without issues says how work starts and leads to Home", async t => {
  let home = 0;
  const page = await mount({ surface: { openHome: () => { home += 1; } } });
  t.after(page.close);
  page.show([]);
  assert.match(page.body.querySelector(".issue-list-empty").textContent, /No issues yet/);
  page.action("issue-list-none").click();
  assert.equal(home, 1);
});

test("AC-041: selected issues move together in one message and nothing moves before the server says so", async t => {
  const page = await mount();
  t.after(page.close);
  page.surface.applyIssueMonitorStatus({ enabled: true, terminal_queue: [{ number: 1 }, { number: 2 }, { number: 3 }] });
  page.show([issue(1, "queued"), issue(2, "queued"), issue(3, "queued"), issue(4), issue(5)]);
  const pick = number => page.body.querySelector(`[data-issue-number="${number}"] [data-action="queue-select"]`).click();
  assert.equal(page.body.querySelector(".issue-bulk-bar"), null);
  for (const number of [4, 5]) pick(number);
  assert.equal(page.body.querySelector(".issue-bulk-count").textContent, "2 selected");
  assert.equal(page.action("bulk-queue-remove").disabled, true);
  page.action("bulk-queue-push").click();
  assert.deepEqual(page.sent.at(-1), { kind: "issue_monitor_queue_push", issue_numbers: [4, 5] });
  assert.equal(page.headings().find(([title]) => title.startsWith("Not in the queue"))[1].length, 2);
  assert.match(page.body.querySelector(".issue-queue-feedback").textContent, /waiting for server confirmation/);
  assert.equal(page.body.querySelector(".issue-bulk-bar"), null);

  for (const number of [2, 3]) pick(number);
  page.action("bulk-queue-front").click();
  assert.deepEqual(page.sent.at(-1), { kind: "reorder_issue_monitor_issues", issue_numbers: [2, 3, 1] });
  pick(1);
  assert.equal(page.action("bulk-queue-front").disabled, true, "it already starts first");
  page.action("bulk-queue-remove").click();
  assert.deepEqual(page.sent.at(-1), { kind: "issue_monitor_queue_remove", issue_numbers: [1] });
  pick(4);
  page.action("bulk-clear").click();
  assert.equal(page.body.querySelector(".issue-bulk-bar"), null);
});

test("AC-042: a failed issue says what happened, its impact and the next step without operation names", async t => {
  const page = await mount();
  t.after(page.close);
  const failed = issue(2, "launch_failed", { error_message: "cannot launch successor: work-2 has invalid lineage" });
  page.surface.applyIssueMonitorInbox([{ issue: { number: 2, title: "Issue 2", state: "open" }, state: "launch_failed", error_message: failed.error_message }]);
  page.show([failed]);
  const failure = page.openDetail(failed).querySelector(".issue-detail-failure");
  assert.deepEqual([...failure.querySelectorAll("dt")].map(node => node.textContent), ["What happened", "Impact", "Next"]);
  assert.match(failure.textContent, /invalid lineage.*No agent is working.*Close that work under Related Work/);
  assert.doesNotMatch(page.body.textContent, /issue\.monitor\.|workspace\./);
});

test("AC-042: the detail lists everyone on the issue by name and opens each one's terminal", async t => {
  const names = { a: "Aster", b: "Birch" };
  const focused = [];
  const page = await mount({ windows: [agent("a", 3), agent("b", 3, { status: "waiting" })],
    surface: { agentForWindow: item => ({ name: names[item.id], avatar: { glyph: "🐱" } }), focusWindowLocally: id => focused.push(id) } });
  t.after(page.close);
  const entry = issue(3, "launched");
  page.show([entry]);
  assert.deepEqual([...page.body.querySelectorAll(".issue-row-agents .issue-agent-avatar")].map(node => node.getAttribute("aria-label")), ["Aster", "Birch"]);
  const rows = [...page.openDetail(entry).querySelectorAll(".issue-detail-agent")];
  assert.deepEqual(rows.map(row => [row.querySelector(".issue-detail-agent-name").textContent, row.querySelector(".knowledge-row-badge").textContent]),
    [["Aster", "Running"], ["Birch", "Needs input"]]);
  rows[1].querySelector('[data-action="open-agent-terminal"]').click();
  assert.deepEqual(focused, ["b"]);
});

test("AC-043: the detail leads to Home and to the theme; nothing is sent from here", async t => {
  const calls = [];
  const page = await mount({ surface: {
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

test("AC-043: a quoted issue reaches Home once", () => {
  const items = new Map();
  const win = { sessionStorage: { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value), removeItem: key => items.delete(key) } };
  assert.equal(takeHomeQuote(win), null);
  keepHomeQuote(win, { project: "0123456789abcdef", number: 12, title: "Export fails" });
  assert.deepEqual(takeHomeQuote(win), { project: "0123456789abcdef", text: "About issue #12 “Export fails”:\n" });
  assert.equal(takeHomeQuote(win), null);
});

const markdown = body => ({ title: "Comment 1", body, body_tree: [{ kind: "paragraph", children: [{ kind: "text", text: body }] }] });
const typeInto = (input, value) => {
  input.value = value;
  input.dispatchEvent(new globalThis.window.Event("input", { bubbles: true }));
};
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
  assert.equal(field().value, "Body");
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

test("AC-051: a similar open issue is offered before a second one is registered", async t => {
  const page = await edited(t);
  page.show([issue(6), { ...issue(7), title: "Export the board as Markdown" },
    { ...issue(8), title: "Export the board as Markdown files", state: "closed" }]);
  page.action("issue-new").click();
  const title = page.body.ownerDocument.querySelector('[data-role="issue-new-title"]');
  const similar = () => [...page.body.ownerDocument.querySelectorAll(".issue-new-similar button")];
  typeInto(title, "Export board to Markdown");
  assert.deepEqual(similar().map(button => button.textContent), ["#7 Export the board as Markdown"]);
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
  assert.deepEqual(comments.map(node => [node.querySelector("summary").textContent, node.open]),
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
    page.surface.applyIssueMonitorStatus({ autonomous_issues: [{ issue_number: 6, attempts: 1, ...record }] });
    page.surface.renderKnowledgeBridge("win-1");
  };
  assert.deepEqual(facts(), [["State", "Open"]]);
  assert.equal(page.body.querySelector(".issue-pull-request a").href, work.pr_url);

  status({ phase: "reviewing", attempts: 2, gate_hold: { since: "", scans: 1, reason:
    "ci: required checks of develop not passed: Unit (failed), Lint (pending); review: the independent review did not pass; mergeability: PR has merge conflicts with its base branch" } });
  assert.deepEqual(facts(), [["State", "Open"], ["Checks", "Failed: Unit. Not finished: Lint"], ["Review", "In progress"],
    ["Merge", "On hold: PR has merge conflicts with its base branch"], ["Attempts", "2"]]);

  status({ phase: "reviewing", review_failure: { reviewed_sha: "a", criteria: [{ id: "AC-1", evidence: "no test" }] } });
  assert.deepEqual(facts(), [["State", "Open"], ["Review", "Changes needed\nAC-1: no test"]]);

  status({ phase: "delivering" });
  assert.deepEqual(facts().slice(1), [["Checks", "Passed"], ["Review", "Passed"], ["Merge", "Ready. Waiting for GitHub to merge it."]]);
});
