/* gui-full-refresh FR-009 — the projects and tasks of the navigation. */
import { test } from "node:test";
import assert from "node:assert/strict";

import { cleanMark, createSideList } from "../side-list.js";

const A = "aaaaaaaaaaaaaaaa", B = "bbbbbbbbbbbbbbbb";
const project = (project_key, title, more = {}) => ({ project_key, title, running: 0, error: false, disconnected: false, ...more });
const task = (id, state, more = {}) => ({ id, project_key: A, issue_number: null, title: id, state, started_at_ms: null, window_id: null, ...more });
const whole = (projects, tasks) => ({ kind: "side_list", full: true, projects, tasks, removed: [] });
const change = (projects, tasks, removed = []) => ({ kind: "side_list", full: false, projects, tasks, removed });
const ids = rows => rows.map(row => row.id);

test("the first list replaces everything, and a change touches only its own rows", () => {
  const side = createSideList({ currentKey: A });
  assert.equal(side.store.read().loaded, false);
  assert.equal(side.receive({ kind: "hub_state" }), false);
  side.receive(change([], [task("early", "running")]));
  assert.equal(side.store.read().loaded, false, "a change without its list says nothing");
  assert.equal(side.store.read().counts, null, "a number that has not arrived is no zero");

  side.receive(whole([project(A, "gwt", { running: 1 }), project(B, "bt")], [task(`${A}:1`, "running", { issue_number: 1, title: "First" }), task("w", "idle")]));
  const [first, second] = side.store.read().projects;
  assert.deepEqual([first.name, first.icon, first.mark, first.note, first.current], ["gwt", "G", "running", "1 task running", true]);
  assert.equal(first.url, `/p/${A}?view=chat`, "choosing a project opens the chat with its PM");
  assert.equal(second.mark, "", "a quiet project has no mark");

  side.receive(change([project(B, "bt", { error: true })], [task(`${A}:1`, "error", { issue_number: 1, title: "First" }), task("n", "running")], ["w"]));
  assert.deepEqual(side.store.read().projects.map(row => row.mark), ["running", "error"]);
  assert.deepEqual(ids(side.store.read().tasks), [`${A}:1`, "n"]);
  assert.deepEqual(side.store.read().more, []);
});

test("tasks are ordered by who waits, and the rest is folded", () => {
  const side = createSideList();
  const running = Array.from({ length: 9 }, (_, index) => task(`run-${index}`, "running", { started_at_ms: index }));
  side.receive(whole([project(A, "gwt")], [task("idle", "idle"), ...running, task("stopped", "stopped", { issue_number: 7 }), task("error", "error"), task("waiting", "waiting")]));
  const { tasks, more, counts } = side.store.read();
  assert.deepEqual([counts.running, counts.waiting, counts.error], [9, 1, 1], "the numbers count the folded rows too");
  assert.equal(counts.label, "Open Tasks. In all projects: 9 running, 1 needs you, 1 error");
  assert.equal(counts.url, `/p/${A}?view=issues`);
  assert.deepEqual(ids(tasks), ["waiting", "error", "run-8", "run-7", "run-6", "run-5", "run-4", "run-3"]);
  assert.deepEqual(ids(more), ["run-2", "run-1", "run-0", "stopped", "idle"]);
  assert.deepEqual(tasks.slice(0, 3).map(row => row.stateLabel), ["Needs you", "Error", "Running"]);
});

// decision-queue FR-019, project-per-browser-tab FR-044.
test("the foot counts what waits for the person where every badge does, and an agent at its limit is not in it", () => {
  const side = createSideList({ currentKey: A });
  side.receive(whole([project(A, "gwt"), project(B, "bt")], [task("limit", "paused", { issue_number: 4 }), task("run", "running"), task("error", "error")]));
  const [error, run, limit] = side.store.read().tasks;
  assert.deepEqual([error.id, run.id, limit.id, limit.state, limit.stateLabel, limit.folded], ["error", "run", "limit", "stopped", "Stuck", false]);
  assert.equal(side.store.read().counts.waiting, 0);
  side.setWaiting({ [A]: 0, [B]: 2, c: null });
  const { counts } = side.store.read();
  assert.deepEqual([counts.waiting, counts.url, counts.label], [2, "/?view=decisions", "Open Needs you. In all projects: 1 running, 2 need you, 1 error"], "two questions, and no task of theirs");
  assert.deepEqual([side.store.read().own.running, side.store.read().own.waiting, side.store.read().own.error, side.store.read().own.paused], [1, 0, 1, 1], "the bar of the project's page counts its own");
  side.setWaiting({ [A]: 1, [B]: 2, c: null });
  assert.equal(side.store.read().own.waiting, 1);
  side.receive({ kind: "side_list", full: false, projects: [], removed: [], tasks: [task("ask-here", "waiting")] });
  assert.deepEqual([side.store.read().own.asking, side.store.read().own.waiting, side.store.read().own.trouble], [1, 1, false], "a task that asks is known at once");
  side.receive({ kind: "side_list", full: false, projects: [], removed: ["ask-here"], tasks: [] });
  side.setWaiting({ [A]: 0, [B]: 2, c: null });
  side.receive({ kind: "side_list", full: false, projects: [], removed: [], tasks: [task("asks", "waiting", { project_key: B })] });
  assert.deepEqual([side.store.read().counts.waiting, side.store.read().counts.url], [2, `/p/${B}?view=issues`]);
});

test("a single task that would be folded is shown by its name", () => {
  const side = createSideList();
  side.receive(whole([project(A, "gwt")], [task("shell", "idle")]));
  assert.deepEqual(ids(side.store.read().tasks), ["shell"]);
  assert.deepEqual(side.store.read().more, []);
  side.receive(whole([project(A, "gwt")], [task("shell", "idle"), task("other", "idle")]));
  assert.deepEqual(ids(side.store.read().more), ["other", "shell"]);
});

// project-per-browser-tab FR-051.
test("what stopped days ago is not listed, but opens and answers as before", () => {
  const side = createSideList({ currentKey: A });
  const past = Array.from({ length: 98 }, (_, index) => task(`old-${index}`, "stopped", { issue_number: index + 100, recent: false, window_id: `tab::${index}` }));
  side.receive(whole([project(A, "gwt")], [...past, task("rests", "idle", { recent: false }), task("ended", "stopped", { recent: true, issue_number: 2 }), task("asks", "waiting", { recent: true, issue_number: 1 })]));
  const { tasks, more, counts, own } = side.store.read();
  assert.deepEqual([ids(tasks), ids(more)], [["asks", "ended"], []]);
  assert.deepEqual([counts.error, counts.waiting, own.error], [0, 1, 0]);
  assert.equal(side.taskInWindow("tab::3").issue, 103);
  // FR-052: the other screens ask here as well.
  assert.deepEqual([side.isPast(A, 100), side.isPast(A, 1), side.isPast(A, 5)], [true, false, false]);
  assert.deepEqual([side.isPastAgent("tab::3"), side.isPastAgent("tab::earlier-pm")], [true, true]);
  side.setOpenTask({ issue: 100, lone: null, title: "old-0" });
  assert.deepEqual(ids(side.store.read().tasks), ["asks", "old-0", "ended"]);
  side.setOpenTask(null);
  side.receive(whole([project(A, "gwt")], past));
  assert.deepEqual([side.store.read().tasks, side.store.read().more, side.store.read().counts.url], [[], [], null]);
});

// gui-full-refresh FR-009, AC-019.
test("the open task is marked, and stands in sight even when it is folded or not at work", () => {
  const side = createSideList({ currentKey: A });
  const running = Array.from({ length: 9 }, (_, index) => task(`run-${index}`, "running", { started_at_ms: index, issue_number: index + 1 }));
  side.receive(whole([project(A, "gwt"), project(B, "bt")], [...running, task("other", "running", { project_key: B, issue_number: 1, started_at_ms: 50 }), task("w", "idle", { window_id: "tab::9" })]));
  const marked = () => side.store.read().tasks.filter(row => row.current).map(row => row.id);
  assert.deepEqual(marked(), []);
  side.setOpenTask({ issue: 1, lone: null, title: "run-0" });
  assert.deepEqual(marked(), ["run-0"], "the same number in another project is another task");
  assert.deepEqual([side.store.read().tasks.length, side.store.read().more.some(row => row.id === "run-0")], [9, false]);
  side.setOpenTask({ issue: null, lone: "tab::9", title: "w" });
  assert.deepEqual(marked(), ["w"]);
  side.setOpenTask({ issue: 77, lone: null, title: "Waits in line" });
  assert.deepEqual(side.store.read().tasks.at(-1).title, "#77 Waits in line");
  side.setOpenTask(null);
  assert.deepEqual([marked(), side.store.read().tasks.length], [[], 8]);
});

test("the next tasks of all projects are the first in line, but not of one that cannot be reached", () => {
  const side = createSideList();
  const next = (issue_number, position) => ({ issue_number, title: `Task ${issue_number}`, position });
  side.receive(whole([project(A, "gwt", { next: [next(4, 2), next(5, 3)] }), project(B, "bt", { next: [next(9, 1), next(8, 4)] })], []));
  assert.deepEqual(side.store.read().next.map(row => [row.title, row.project, row.position, row.url]), [
    ["#9 Task 9", "bt", 1, `/p/${B}?issue=9`], ["#4 Task 4", "gwt", 2, `/p/${A}?issue=4`], ["#5 Task 5", "gwt", 3, `/p/${A}?issue=5`],
  ]);
  side.receive(change([project(B, "bt", { disconnected: true, next: [next(9, 1)] })], []));
  assert.deepEqual(side.store.read().next.map(row => row.issue), [4, 5]);
});

test("a project whose PM failed says so before a task's error", () => {
  const side = createSideList();
  side.receive(whole([project(A, "gwt", { pm_error: true, error: true }), project(B, "bt", { error: true })], []));
  assert.deepEqual(side.store.read().projects.map(row => [row.mark, row.note]),
    [["error", "The PM stopped with an error"], ["error", "A task has an error"]]);
});

test("a task's row names it and its address opens it", () => {
  const side = createSideList();
  side.receive(whole([project(A, "gwt")], [task(`${A}:42`, "running", { issue_number: 42, title: "Faster start", window_id: "tab::agent" })]));
  const [row] = side.store.read().tasks;
  assert.equal(row.title, "#42 Faster start");
  assert.equal(row.project, "gwt");
  assert.equal(row.url, `/p/${A}?issue=42&window=tab%3A%3Aagent`);
  side.receive(change([], [task(`${A}:42`, "paused", { issue_number: 42, window_id: "tab::limit", agent_id: "codex" })]));
  const [paused] = side.store.read().tasks;
  assert.equal(paused.tool, "Codex");
  assert.equal(paused.url, `/p/${A}?issue=42&window=tab%3A%3Alimit`);
});

test("a project shows its waiting decisions, but not an unknown count or one it cannot reach", () => {
  const side = createSideList();
  side.receive(whole([project(A, "gwt"), project(B, "bt", { disconnected: true })], []));
  side.setWaiting({ [A]: 2, [B]: 1 });
  assert.deepEqual(side.store.read().projects.map(row => row.needs), [2, 0]);
  assert.equal(side.store.read().projects[0].needsLabel, "2 need you");
  assert.equal(side.store.read().projects[1].note, "Not connected");
  side.setWaiting({ [A]: null });
  assert.equal(side.store.read().projects[0].needs, 0, "unknown is not a number");
});

// project-per-browser-tab FR-045.
test("a project's mark is its first letter until another project shares it", () => {
  const icons = (...projects) => {
    const side = createSideList();
    side.receive(whole(projects.map(([title, mark], index) => project(String(index).repeat(16), title, mark && { mark })), []));
    return side.store.read().projects.map(row => row.icon);
  };
  assert.deepEqual(icons(["gwt"], ["bt"]), ["G", "B"]);
  assert.deepEqual(icons(["game-server"], ["gwt"], ["gameTools"], ["bt"]), ["GS", "GW", "GT", "B"]);
  assert.deepEqual(icons(["app"], ["api"], ["application"], ["apple"]), ["AP", "A2", "A3", "A4"]);
  assert.deepEqual(icons(["設計"], ["設備"]), ["設計", "設備"]);
  assert.deepEqual(icons(["gwt", "BT"], ["bt"], ["blog", "📚"]), ["BT", "B2", "📚"], "a chosen mark stays and the others make way");
});

test("a mark that is typed is cut to two letters or one emoji", () => {
  assert.deepEqual(["", "  ", "a", "gwt", " g w ", "🗓️🎮", "a🎮", "👩‍💻x"].map(cleanMark), ["", "", "A", "GW", "GW", "🗓️", "A🎮", "👩‍💻"]);
});

test("the mark of a project stands beside its tasks, and says whether a person chose it", () => {
  const side = createSideList();
  side.receive(whole([project(A, "gwt", { mark: "GX" }), project(B, "bt")], [task("t", "running")]));
  const { projects, tasks } = side.store.read();
  assert.deepEqual(projects.map(row => [row.icon, row.wideIcon, row.ownIcon]), [["GX", true, true], ["B", false, false]]);
  assert.deepEqual([tasks[0].icon, tasks[0].wideIcon], ["GX", true]);
});

test("a chosen image stands for the project and its tasks, with the letters behind it", () => {
  const side = createSideList();
  side.receive(whole([project(A, "gwt", { picture: "/project-pictures/1.png" }), project(B, "bt")], [task("t", "running")]));
  const { projects, tasks } = side.store.read();
  assert.deepEqual(projects.map(row => [row.icon, row.picture, row.ownIcon]), [["G", "/project-pictures/1.png", true], ["B", null, false]]);
  assert.deepEqual([tasks[0].icon, tasks[0].picture], ["G", "/project-pictures/1.png"]);
});

test("another project taking over the page moves the mark of the one in view, and nothing else", () => {
  const side = createSideList({ currentKey: A });
  side.receive(whole([project(A, "gwt", { running: 1 }), project(B, "bt")], [task("w", "running")]));
  const before = side.store.read();
  side.setCurrent(B);
  const after = side.store.read();
  assert.deepEqual(after.projects.map(row => row.current), [false, true]);
  assert.deepEqual(after.projects.map(({ current: _current, ...row }) => row), before.projects.map(({ current: _current, ...row }) => row));
  assert.equal(after.loaded, true);
  assert.deepEqual(after.counts, before.counts);
  side.setCurrent(B);
  assert.equal(side.store.read(), after, "the same project again draws nothing");
});

// gui-full-refresh FR-009, AC-021; project-per-browser-tab FR-051/052.
test("stopped lone work is hidden until opened and returns once resumed", () => {
  const side = createSideList({ currentKey: A });
  const issue = task("issue", "stopped", { issue_number: 42, recent: true });
  const lone = ["Codex", "Claude Code", "Start Work"].map((id, index) =>
    task(id, "stopped", { window_id: `tab::${index}`, recent: true }));
  const paused = task("paused", "paused", { window_id: "tab::paused" });
  const snapshot = whole([project(A, "gwt"), project(B, "bt")], [issue, ...lone, paused]);
  for (let reload = 0; reload < 2; reload++) {
    side.receive(snapshot);
    const { tasks, more } = side.store.read();
    assert.deepEqual(new Set([...tasks, ...more].map(row => row.id)), new Set(["issue", "paused"]));
  }
  side.setOpenTask({ issue: null, lone: "tab::0", title: "Codex" });
  assert.deepEqual(side.store.read().tasks.filter(row => row.current).map(row => row.id), ["Codex"]);
  side.setOpenTask(null);
  assert.equal([...side.store.read().tasks, ...side.store.read().more].some(row => row.id === "Codex"), false);
  side.receive(change([], [{ ...lone[0], state: "running" }]));
  assert.equal([...side.store.read().tasks, ...side.store.read().more].filter(row => row.id === "Codex").length, 1);
  side.receive(change([], [lone[0]]));
  assert.equal([...side.store.read().tasks, ...side.store.read().more].some(row => row.id === "Codex"), false);
});

// #9910: one row stands for every agent of an Issue, and the list names the agent that speaks for it.
test("only stopped lone work is put away: a failure, a wait and the records stay through changes and reloads", () => {
  const side = createSideList({ currentKey: A });
  const lone = ["lone-1", "lone-2", "lone-3"].map((id, index) => task(id, "stopped", { window_id: `tab::${id}`, recent: index < 2 }));
  const issue = (state, agent) => task(`${A}:42`, state, { issue_number: 42, recent: true, window_id: `tab::${agent}` });
  const sent = new Map([issue("error", "earlier"), ...lone].map(row => [row.id, row]));
  const load = () => side.receive(whole([project(A, "gwt")], [...sent.values()]));
  const seen = () => [...side.store.read().tasks, ...side.store.read().more].map(row => [row.id, row.stateLabel, row.windowId]).sort();
  const records = () => lone.map(row => [side.taskInWindow(row.window_id)?.id, side.isPastAgent(row.window_id)]);
  const kept = [["lone-1", false], ["lone-2", false], ["lone-3", true]];
  const reads = (rows, what) => {
    assert.deepEqual(seen(), rows, what);
    assert.deepEqual(records(), kept, `${what}: the records`);
  };
  const both = (row, rows) => {
    sent.set(row.id, row);
    side.receive(change([], [row]));
    reads(rows, `${row.id} ${row.state}, changed`);
    load();
    reads(rows, `${row.id} ${row.state}, reloaded`);
  };
  load();
  reads([[`${A}:42`, "Error", "tab::earlier"]], "first");
  assert.equal(side.store.read().counts.error, 1);
  for (const [state, agent, label] of [["waiting", "current", "Needs you"], ["paused", "current", "Stuck"], ["running", "current", "Running"],
    ["idle", "current", "Idle"], ["stopped", "current", "Stopped"], ["error", "earlier", "Error"]]) {
    both(issue(state, agent), [[`${A}:42`, label, `tab::${agent}`]]);
  }
  for (const [state, label] of [["running", "Running"], ["waiting", "Needs you"], ["paused", "Stuck"], ["error", "Error"], ["idle", "Idle"]]) {
    both({ ...lone[0], state }, [[`${A}:42`, "Error", "tab::earlier"], ["lone-1", label, "tab::lone-1"]]);
  }
  both(lone[0], [[`${A}:42`, "Error", "tab::earlier"]]);
});

test("the street shows who works, those who run first, and what was finished last", () => {
  const side = createSideList();
  const works = (id, state, agent_id, more = {}) => task(id, state, { agent_id, window_id: `tab::${id}`, ...more });
  const party = () => side.store.read().party, today = new Date().toISOString();
  side.receive(whole([project(A, "gwt")], [works("rests", "idle", "codex")]));
  assert.equal(party(), null, "nobody works and nothing was built");
  side.receive(change([], [works("asks", "waiting", "claude"), works("goes", "running", "codex", { issue_number: 7, name: "fix: x" }), works("held", "running", "grok", { window_id: null })]));
  assert.deepEqual([party().count, party().members.map(row => [row.id, row.worker.trade])], [2, [["goes", "carpenter"], ["asks", "foreman"]]], "a task without an agent does not stand there");
  side.receive(change([], ["a", "b", "c"].map(id => works(id, "running", "claude"))));
  assert.deepEqual([party().count, party().members.length], [5, 4]);
  assert.ok(party().members.every(row => row.state === "running"));
  const latest = Array.from({ length: 20 }, (_, i) => ({ issue_number: i + 1, title: i ? "x" : "perf: x", labels: [], landed_at: i ? "2026-01-01T00:00:00Z" : today }));
  side.receive(whole([project(A, "gwt", { town: { total: 312, today: 1, latest } })], []));
  assert.deepEqual([party().count, party().total, party().today, party().size, party().built.length], [0, 312, 1, 3, 16], "all that came before is only a number and a size");
  assert.deepEqual(party().built.slice(0, 2).map(({ number, house }) => [number, house.row, house.lit]), [[1, 7, true], [2, 2, false]], "the lights are on in what was finished today");
});
