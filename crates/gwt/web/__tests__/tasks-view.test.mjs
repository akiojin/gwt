// What the Tasks screen shows (issue-window-sole-work-surface FR-059 to FR-064).
import assert from "node:assert/strict";
import { test } from "node:test";
import { PM_BRANCH, looseWork, notResumedView, runNote, selectionView, tasksView, askedView } from "../tasks-view.js";

const task = (number, group = "backlog", extra = {}) => ({ number, title: `Task ${number}`, group, position: null, idle: false,
  movable: ["queued", "backlog"].includes(group), who: [], reason: "", notes: [], pills: [], ...extra });
const theme = (number, issues, extra = {}) => ({ number, title: `Theme ${number}`, total: issues.length, completed: 0, percent: 0,
  status: "in_progress", issues: issues.map(issue => ({ number: issue, inRepository: true })), ...extra });
const numbers = rows => rows.map(row => row.number);

test("tasks stand under their theme, and the theme with the most urgent task comes first", () => {
  const { sections, filters } = tasksView({
    themes: [theme(10, [1, 2]), theme(20, [3]), theme(30, [], { status: "almost_done", completed: 2, total: 2 })],
    tasks: [task(1, "queued", { position: 1 }), task(2, "active"), task(3, "needs"), task(4), task(10), task(20), task(30)],
  });
  assert.deepEqual(sections.map(section => [section.title, numbers(section.rows), section.folded]),
    [["Theme 20", [3], false], ["Theme 10", [2, 1], false], ["Theme 30", [], true], ["Tasks without a theme", [4], false]],
    "a theme's own issue is no task, a finished theme is folded, and tasks without a theme come last");
  assert.deepEqual(filters.map(({ label, count }) => [label, count]), [["All", 4], ["Active", 2], ["Queued", 1], ["Not queued", 1], ["Finished", null]]);
});

// FR-063: a heading says what its theme is for, and a theme is no task even
// before the themes are read.
test("a theme's heading carries its purpose, and a marked theme is never a row", () => {
  const { sections } = tasksView({ themes: [theme(10, [1], { purpose: "Orders arrive sooner.\nMore words." }), theme(20, [])], tasks: [task(1), task(2)] });
  assert.deepEqual(sections.map(({ number, purpose, empty }) => [number, purpose, empty]),
    [[10, "Orders arrive sooner.", ""], [20, "", "The PM is planning this theme. Its tasks appear here."], [null, "", ""]]);
  const unread = tasksView({ tasks: [task(1), task(10, "backlog", { theme: true })] });
  assert.deepEqual([numbers(unread.sections[0].rows), unread.filters[0].count], [[1], 1]);
  assert.deepEqual(numbers(tasksView({ tasks: [task(10, "backlog", { theme: true }), task(1)], query: "x" }).list.rows), [1]);
});

// theme-management FR-020: a theme that ended keeps its tasks together, folded
// under everything that goes on.
test("a stopped theme and a finished one say so and stand last", () => {
  const { sections } = tasksView({
    themes: [theme(10, [1], { status: "stopped" }), theme(20, [2]), theme(30, [9], { status: "finished", completed: 1 }), theme(40, [8], { status: "almost_done", completed: 1 })],
    tasks: [task(1, "queued", { position: 1 }), task(2)],
  });
  assert.deepEqual(sections.map(({ title, pill, folded, count }) => [title, pill, folded, count]),
    [["Theme 20", "", false, 1], ["Theme 40", "Almost done", true, 0], ["Theme 10", "Stopped", true, 1], ["Theme 30", "Finished", true, 0]]);
});

test("a section shows everything that moves and four that wait", () => {
  const tasks = [...Array.from({ length: 6 }, (_, index) => task(index + 1, "active")),
    ...Array.from({ length: 60 }, (_, index) => task(index + 101, "queued", { position: index + 1 }))];
  const [first] = tasksView({ tasks }).sections;
  assert.equal(first.title, "Tasks");
  assert.deepEqual(numbers(first.rows), [6, 5, 4, 3, 2, 1, 101, 102, 103, 104]);
  assert.deepEqual(first.more, { rest: 56, next: 54 });
  const [more] = tasksView({ tasks, shown: { none: 60 } }).sections;
  assert.deepEqual([more.rows.length, more.more, more.less], [66, null, true]);
  const [folded] = tasksView({ tasks, folds: { none: true } }).sections;
  assert.deepEqual([folded.rows, folded.more, folded.count], [[], null, 66]);
});

test("a search and one state are one list with boxes to tick, fifty at a time", () => {
  const tasks = Array.from({ length: 120 }, (_, index) => task(index + 1));
  const { list, sections } = tasksView({ tasks, themes: [theme(500, [120])], filter: "unqueued", picked: new Set([119]) });
  assert.deepEqual(sections, []);
  assert.deepEqual([list.rows.length, list.more], [50, { rest: 70, next: 100 }]);
  assert.deepEqual(list.rows[0].notes, [{ key: "theme", text: "Theme 500" }], "the list says each task's theme");
  assert.deepEqual([list.rows[0].checked, list.rows[1].checked, list.rows[1].selectable], [false, true, true]);
  const found = tasksView({ tasks: [task(1, "active")], query: "one" }).list;
  assert.equal(found.rows[0].selectable, false, "a running task cannot be moved in the queue");
});

test("a task says its place in the queue, and an idle agent is not called running", () => {
  const rows = tasksView({ tasks: [task(1, "queued", { position: 3 }), task(2, "active", { idle: true }), task(3, "stopped", { reason: "Claimed" })] }).sections[0].rows;
  assert.deepEqual(rows.map(row => [row.number, row.state, row.mark, row.reason]),
    [[2, "Idle", "idle", ""], [3, "Stuck", "stopped", "Claimed"], [1, "Queued · 3", "queued", ""]]);
});

test("an empty list says why and what to do, and nothing before the first read", () => {
  const empty = input => tasksView({ tasks: [], ...input }).empty;
  assert.equal(empty({ ready: false }), null);
  assert.deepEqual([empty({}), empty({ closed: 2 }), empty({ query: "x" }), empty({ tasks: [task(1)], filter: "active" })].map(view => [view.kind, view.action]),
    [["none", "Talk to the PM"], ["closed", "Go to Home"], ["search", "Clear search"], ["filter", "Show all tasks"]]);
});

test("the selection offers one message for each change", () => {
  const tasks = [task(1, "queued"), task(2, "queued"), task(3), task(4, "active")];
  const actions = picked => Object.fromEntries(selectionView({ tasks, picked: new Set(picked), queue: [1, 2] }).actions.map(item => [item.id, item]));
  assert.equal(selectionView({ tasks, picked: new Set([4]), queue: [1, 2] }), null);
  assert.deepEqual(actions([2, 3])["bulk-queue-push"].message, { kind: "issue_monitor_queue_push", issue_numbers: [3] });
  assert.deepEqual(actions([2])["bulk-queue-front"].message, { kind: "reorder_issue_monitor_issues", issue_numbers: [2, 1] });
  assert.equal(actions([1])["bulk-queue-front"].enabled, false, "it is in front already");
  assert.deepEqual(actions([1, 3])["bulk-queue-remove"].message, { kind: "issue_monitor_queue_remove", issue_numbers: [1] });
});

test("the note under the switch says what the project does now", () => {
  assert.match(runNote({ state: "stopped", queued: 2 }), /goes on from the top/);
  assert.match(runNote({ state: "stopped" }), /Nothing starts by itself/);
  assert.match(runNote({ state: "stop_pending", agents: 1 }), /1 agent finishes its work/);
  assert.match(runNote({ state: "stop_pending", agents: 2 }), /2 agents finish their work/);
  assert.equal(runNote({ state: "running", held: "All 2 places are in use." }), "All 2 places are in use.");
  assert.match(runNote({ state: "running" }), /Nothing is queued now/);
});

test("work without an issue stands under the whole list: agents by title and tool, then terminals", () => {
  const windows = [
    { id: "pm", preset: "agent", is_pm: true, status: "running" },
    { id: "owned", preset: "agent", linked_issue_number: 7, status: "running" },
    { id: "hand", preset: "agent", purpose_title: "Try the new parser", branch: "work/try", status: "running" },
    { id: "rest", preset: "codex", title: "Codex", status: "idle" },
    { id: "sh", preset: "shell", title: "Shell", branch: "develop", status: "running" },
    { id: "logs", preset: "logs", title: "Logs" },
  ];
  const at = options => looseWork({ windows, issueOf: data => data.linked_issue_number, toolOf: data => data.preset === "codex" ? "Codex" : "Claude Code", ...options });
  assert.deepEqual(at({}), {
    stopped: null,
    agents: [{ id: "hand", mark: "running", state: "Running", title: "Try the new parser", meta: ["Claude Code", "work/try"] },
      { id: "rest", mark: "idle", state: "Idle", title: "Codex", meta: ["Codex"] }],
    terminals: [{ id: "sh", title: "Shell", meta: "develop" }],
  });
  assert.deepEqual(at({ filter: "active" }), { agents: at({}).agents.slice(0, 1), stopped: null, terminals: [] });
  for (const filter of ["waiting", "finished"]) assert.deepEqual(at({ filter }), { agents: [], stopped: null, terminals: [] });
  // project-per-browser-tab FR-052: what works is never of the past.
  const old = { isPastAgent: () => true };
  assert.deepEqual([at(old).agents.map(agent => agent.id), at(old).stopped], [["hand"], { label: "Not running, 1", open: false, agents: [] }]);
  assert.deepEqual(at({ ...old, all: true }).stopped.agents.map(agent => agent.id), ["rest"]);
});

// issue-window-sole-work-surface FR-067.
test("no Project Manager stands among the tasks, and what stopped is one line that says when each began", () => {
  const stopped = (id, more) => ({ id, preset: "agent", status: "stopped", title: "Claude Code", ...more });
  const windows = [
    { id: "pm", preset: "agent", is_pm: true, status: "running" },
    // Another conversation took its place, or its title was made from the branch.
    stopped("earlier", { title: PM_BRANCH }), stopped("failed", { title: "Codex", dynamic_title_detail: PM_BRANCH, status: "error" }),
    { id: "hand", preset: "agent", purpose_title: "Try the new parser", status: "running" },
    stopped("one"), stopped("two", { status: "interrupted" }), stopped("lost"),
    stopped("fonts", { purpose_title: "Try a font", branch: "work/fonts" }),
  ];
  const began = { one: new Date(2026, 11, 30, 14, 2).getTime(), two: new Date(2026, 11, 31, 9, 5).toISOString(), fonts: 1 };
  const at = options => looseWork({ windows, issueOf: () => null, toolOf: () => "Claude Code", startedOf: data => began[data.id] ?? null, ...options });
  const names = ({ agents }) => agents.map(({ title, meta }) => [title, ...meta]);
  assert.deepEqual([names(at({})), at({}).stopped], [[["Try the new parser", "Claude Code"]], { label: "Stopped, 4", open: false, agents: [] }]);
  const open = at({ all: true }).stopped;
  assert.equal(open.open, true);
  assert.deepEqual(names(open).map(row => row.join(" | ").replace(", 2026", "")), ["Claude Code | Started Dec 30, 14:02", "Claude Code | Started Dec 31, 09:05", "Claude Code | Claude Code", "Try a font | Claude Code | work/fonts"]);
  assert.equal(at({ filter: "active" }).stopped, null);
  // A search finds them, and still no Project Manager.
  assert.deepEqual(names(at({ query: "FONT" })), [["Try a font", "Claude Code", "work/fonts"]]);
  assert.deepEqual(at({ query: "resident" }).agents, []);
  const left = ["earlier", "fonts"].map(id => ({ session_id: id, reason: "too_old", message: "why" }));
  assert.deepEqual(notResumedView({ left, tasks: [], windows: windows.map(data => ({ ...data, session_id: data.id })), issueOf: () => null }).rows.map(row => row.title), ["Try a font"]);
});

test("agents that did not go on are one line for each task, with only the ways on that fit (FR-077)", () => {
  const windows = [1, 2, 3, 4].map(number => ({ id: `w${number}`, session_id: `s${number}`, linked_issue_number: number }));
  windows.push({ id: "alone", session_id: "s5", purpose_title: "Try a font" }, { id: "pm", session_id: "s6", is_pm: true });
  const left = [["s1", "interrupted_repeatedly"], ["s2", "place_missing"], ["s3", "too_old"], ["s4", "too_old"], ["s5", "too_old"], ["s6", "too_old"], ["gone", "too_old"]]
    .map(([session_id, reason]) => ({ session_id, reason, message: `why ${session_id}` }));
  const tasks = [task(1, "error", { putBack: "requeue-issue" }), task(2, "backlog", { putBack: "queue-push" }), task(3, "queued"), task(4, "active")];
  const view = extra => notResumedView({ left, windows, tasks, issueOf: data => data.linked_issue_number, ...extra });
  assert.equal(view().title, "3 tasks did not go on when gwt was opened again");
  assert.deepEqual(view().rows.map(row => [row.number, row.title, row.reason, row.resume?.session ?? null, row.putBack]),
    [[1, "Task 1", "why s1", "s1", "requeue-issue"], [2, "Task 2", "why s2", null, "queue-push"], [null, "Try a font", "why s5", "s5", null]],
    "a task that waits its turn or is worked on is not among them");
  assert.deepEqual([view({ shown: 1 }).rows.length, view({ shown: 1 }).more.rest], [1, 2]);
  assert.equal(view({ left: [] }), null);
  assert.equal(view({ left: left.slice(0, 1) }).title, "1 task did not go on when gwt was opened again");
});

// project-per-browser-tab FR-052.
test("what stopped days ago waits behind a button, and is not active", () => {
  const tasks = [task(1, "stopped", { past: true, halted: true }), task(2, "error", { past: true }), task(3, "queued", { position: 1 }), task(4, "error"), task(5, "active"), task(6, "active", { idle: true, past: true })];
  const numbers = view => (view.list ? view.list.rows : view.sections.flatMap(section => section.rows)).map(row => row.number);
  const all = tasksView({ tasks });
  assert.deepEqual([numbers(all), all.sections[0].past, all.sections[0].count], [[4, 5, 3], 3, 6]);
  assert.deepEqual(numbers(tasksView({ tasks, shown: { "past:none": 1 } })), [4, 5, 3, 6, 2, 1]);
  assert.deepEqual(all.filters.map(({ key, count }) => [key, count]).slice(0, 2), [["open", 6], ["active", 2]]);
  assert.deepEqual(numbers(tasksView({ tasks, filter: "active" })), [4, 5]);
  assert.deepEqual(numbers(tasksView({ tasks, query: "task" })), [4, 5, 3, 6, 2, 1], "a search finds them");
  assert.deepEqual(numbers(tasksView({ tasks, filter: "active", query: "task" })), [4, 5, 6, 2, 1], "also among the active ones");
  assert.equal(tasksView({ tasks, filter: "active", query: "task" }).filters[1].count, 5, "and the count is the one of the list");
  const windows = [1, 4, 0].map(number => ({ id: `w${number}`, session_id: `s${number}`, linked_issue_number: number, purpose_title: `Agent ${number}` }));
  const lines = isPastAgent => notResumedView({ windows, tasks, isPastAgent, issueOf: data => data.linked_issue_number, left: windows.map(({ session_id }) => ({ session_id, reason: "too_old", message: "why" })) }).rows.map(row => row.number);
  assert.deepEqual(lines(id => id === "w0"), [4]);
  // An agent without a task says so for itself.
  assert.deepEqual(lines(() => false), [4, null]);
});

test("before the tasks were read, nothing is counted and nothing is called empty (FR-080)", () => {
  const view = tasksView({ tasks: [], themes: [theme(70, [1])], unread: true, ready: false });
  assert.deepEqual(view.filters.map(({ label, count }) => [label, count]), [["All", "—"], ["Active", "—"], ["Queued", "—"], ["Finished", null]]);
  assert.deepEqual([view.list, view.sections, view.empty], [null, [], null]);
});

test("what the person asked the PM: open requests first, folded, with what holds them (FR-083)", () => {
  const overview = { state: "ready", total: 60, pending_intake: 2, tasks: [
    { key: "a", title: "Send the report", status: "completed" },
    { key: "b", title: "Fix the login", status: "waiting", wait_reason: "Waits for the token", review_required: true, child_progress: { completed: 1, total: 2 } },
    ...["c", "d", "e", "f"].map(key => ({ key, title: key, status: "pending" })),
  ] };
  const view = askedView({ overview });
  assert.deepEqual([view.folded, view.tally, view.pending], [true, "5 open · 1 ended", 2]);
  assert.deepEqual(view.rows[0], { key: "b", title: "Fix the login", state: "Waiting", notes: ["Waits for the token", "The PM checks it again", "1 of 2 parts done"] });
  assert.deepEqual(view.more, { rest: 2, next: 54 });
  assert.match(view.unlisted, /first 6 of 60/);
  const found = askedView({ overview, query: "report" });
  assert.deepEqual([found.folded, found.rows.map(row => row.key), found.unlisted], [false, ["a"], ""]);
  assert.equal(askedView({ overview, query: "nothing like it" }), null);
  assert.equal(askedView({ overview, filter: "active" }), null);
  assert.equal(askedView({ overview: { state: "absent" } }), null);
  assert.equal(askedView({ overview: null, problem: "Requests could not be read." }).problem, "Requests could not be read.");
});
