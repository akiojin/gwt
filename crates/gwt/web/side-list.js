import { knownToolName } from "./agent-avatar.js";
import { conditionsOf, heightOf, houseOf, sizeOf, workerOf } from "./site-work.js";
import { formatClockTime } from "./time-format.js";
import { createUiStateStore } from "./ui-state-store.js";
import { projectDisplayName } from "./project-page-metadata.js";
import { HUB_DECISIONS_URL_PATH, projectSessionUrlPath, projectUrlPath } from "./frontend-route.js";

// The projects and tasks in the navigation on the left of every page
// (gui-full-refresh FR-009). The server sends the whole list once and then
// only what changed (project-per-browser-tab FR-044); this keeps the list and
// derives the rows that `SideLists` in `AppChrome.jsx` draws.

// The most pressing first. `waiting` is only what the person answers or does;
// gwt goes on with a `paused` one by itself, or the PM looks at it. The states after it are folded.
const STATES = Object.freeze({
  waiting: "Needs you", error: "Error", running: "Running", paused: "Stuck", stopped: "Stopped", idle: "Idle",
});
const ORDER = Object.keys(STATES);
const FOLDED_FROM = ORDER.indexOf("stopped");
// What stopped or rested days ago is no news: it is on the Tasks screen of its
// project (project-per-browser-tab FR-051). An older gwt does not say it.
const isOld = task => task.recent === false && ORDER.indexOf(task.state) >= FOLDED_FROM;
// Work without an Issue is done when it stops, whatever its age: the history of
// its project has it (gui-full-refresh FR-009, AC-021). It asks the state that
// was sent, because a `paused` one has the same mark.
const isPutAway = task => isOld(task) || (task.state === "stopped" && task.issue_number == null);
const TASKS_SHOWN = 8;
// The first tasks in line of all projects together (project-list-screen FR-009).
const NEXT_SHOWN = 3;
// The agents that stand on Home, and what they do there.
const PARTY_SHOWN = 4, AT_WORK = ["waiting", "error", "running"];

// The street of one project, or of all: who works, then what was finished last.
const BUILT_SHOWN = 16;
function townOf(rows, projects, now) {
  const team = rows.filter(row => row.windowId && row.tool && AT_WORK.includes(row.state));
  const latest = projects.flatMap(project => (project.town?.latest ?? []).map(task => ({ ...task, key: project.project_key })))
    .sort((a, b) => Date.parse(b.landed_at) - Date.parse(a.landed_at));
  const total = projects.reduce((sum, project) => sum + (project.town?.total ?? 0), 0), today = new Date(now).toDateString(), isToday = task => new Date(task.landed_at).toDateString() === today;
  if (!team.length && !total) return null;
  return {
    count: team.length, members: team.toSorted((a, b) => (b.state === "running") - (a.state === "running")).slice(0, PARTY_SHOWN), total, size: sizeOf(total),
    today: projects.reduce((sum, project) => sum + (project.town?.today ?? 0), 0),
    // Lights are on in what was finished today.
    built: latest.slice(0, BUILT_SHOWN).map(task => ({ id: `${task.key}:${task.issue_number}`, number: task.issue_number, title: `#${task.issue_number} ${task.title}`,
      url: projectSessionUrlPath(task.key, { issue: task.issue_number }), house: houseOf({ number: task.issue_number, title: task.title, labels: task.labels ?? [] }, 5, { lit: isToday(task) }) })),
    url: projects.length === 1 ? `${projectUrlPath(projects[0].project_key)}?view=issues` : null,
  };
}

const plural = (count, noun) => `${count} ${noun}${count === 1 ? "" : "s"}`;

function withChange(list, { full, projects = [], tasks = [], removed = [], pm = null }) {
  if (full) return { loaded: true, projects, tasks, pm };
  if (!list.loaded) return list;
  const changedProjects = new Map(projects.map(project => [project.project_key, project]));
  const changedTasks = new Map(tasks.map(task => [task.id, task]));
  const gone = new Set(removed);
  const kept = list.tasks.filter(task => !gone.has(task.id)).map(task => {
    const next = changedTasks.get(task.id) ?? task;
    changedTasks.delete(task.id);
    return next;
  });
  return {
    loaded: true,
    projects: list.projects.map(project => changedProjects.get(project.project_key) ?? project),
    tasks: [...kept, ...changedTasks.values()],
    pm,
  };
}

// A mark is up to two letters or one emoji, as a person counts them.
const segmenter = typeof Intl === "undefined" || !Intl.Segmenter ? null : new Intl.Segmenter(undefined, { granularity: "grapheme" });
const letters = text => segmenter ? Array.from(segmenter.segment(text), part => part.segment) : Array.from(text);
export function cleanMark(text) {
  const typed = letters(String(text ?? "").replace(/\s+/gu, ""));
  return typed.slice(0, /\p{Extended_Pictographic}/u.test(typed[0] ?? "") ? 1 : 2).join("").toUpperCase();
}

const firstLetter = name => (letters(name)[0] ?? "?").toUpperCase();
// The heads of the first two words, or the first two letters of one word.
function twoLetters(name) {
  const words = name.split(/[-_./\s]+|(?<=[a-z0-9])(?=[A-Z])/u).filter(Boolean);
  return (words.length > 1 ? firstLetter(words[0]) + firstLetter(words[1]) : letters(name).slice(0, 2).join("")).toUpperCase();
}

// The mark of every open project. The first letter does until two projects
// share it; both then get two letters, and a number where those are the same.
// A mark that a person chose stays, and the others make way for it.
function projectMarks(projects) {
  const named = projects.map(project => ({ project, name: projectDisplayName(project) }));
  const taken = new Set(projects.map(project => project.mark).filter(Boolean));
  const marks = new Map(projects.filter(project => project.mark).map(project => [project.project_key, project.mark]));
  const heads = new Map();
  for (const { name } of named) heads.set(firstLetter(name), (heads.get(firstLetter(name)) ?? 0) + 1);
  for (const { project, name } of named) {
    if (marks.has(project.project_key)) continue;
    const head = firstLetter(name);
    const wanted = [...(heads.get(head) > 1 ? [] : [head]), twoLetters(name)];
    for (let number = 2; wanted.every(mark => taken.has(mark)); number += 1) wanted.push(`${head}${number}`);
    const mark = wanted.find(mark => !taken.has(mark));
    taken.add(mark);
    marks.set(project.project_key, mark);
  }
  return marks;
}

function projectRow(project, waiting, current, icon, errors) {
  const name = projectDisplayName(project);
  const needs = Number.isSafeInteger(waiting) && waiting > 0 && !project.disconnected ? waiting : 0;
  const [mark, note] = project.disconnected ? ["error", "Not connected"]
    : project.pm_error ? ["error", "The PM stopped with an error"]
      : project.error ? ["error", "A task has an error"]
        : project.running ? ["running", `${plural(project.running, "task")} running`] : ["", ""];
  return {
    pm: project.pm_error && project.pm === "stopped" ? "error" : project.pm ?? null,
    key: project.project_key, name, icon, wideIcon: letters(icon).length > 1, picture: project.picture ?? null, ownIcon: Boolean(project.mark || project.picture),
    url: `${projectUrlPath(project.project_key)}?view=chat`,
    // What keeps the project itself from working, and its tasks with an error,
    // for the list of projects (project-list-screen FR-012).
    trouble: project.disconnected || project.pm_error ? note : "", errors: project.disconnected ? 0 : errors,
    limit: project.limit && !project.disconnected ? `At the usage limit.${project.limit.returns_at ? ` It goes on ${formatClockTime(project.limit.returns_at).text}.` : ""}` : "",
    mark, note, running: project.running, places: project.places || 0, needs, needsLabel: needs ? `${needs} ${needs === 1 ? "needs" : "need"} you` : "",
    current: project.project_key === current,
  };
}

// Every row a page draws, from the list, the waiting decisions of each project
// and the project the page shows.
function sideView({ list, waiting, currentKey, open }) {
  const marks = projectMarks(list.projects);
  const errorsOf = key => list.tasks.reduce((count, task) => count + (task.project_key === key && task.state === "error"), 0);
  const projects = list.projects.map(project => projectRow(project, waiting[project.project_key], currentKey, marks.get(project.project_key), errorsOf(project.project_key)));
  const byKey = new Map(projects.map(project => [project.key, project]));
  const everyRow = list.tasks
    .map(task => ({ task, order: ORDER.indexOf(task.state) }))
    .sort((a, b) => a.order - b.order || (b.task.started_at_ms || 0) - (a.task.started_at_ms || 0) || a.task.id.localeCompare(b.task.id))
    .map(({ task, order }) => {
      const project = byKey.get(task.project_key);
      const title = task.issue_number == null ? task.title : `#${task.issue_number} ${task.title}`;
      return {
        id: task.id, projectKey: task.project_key, project: project?.name ?? "", icon: project?.icon ?? "", wideIcon: project?.wideIcon ?? false, picture: project?.picture ?? null,
        issue: task.issue_number ?? null, windowId: task.window_id ?? null, title, name: task.title, tool: knownToolName(task.agent_id),
        // Its building and who works on it (task-site).
        worker: workerOf(task.state, { record: task.record, commits: task.commits ?? null }),
        house: houseOf({ number: task.issue_number, title: task.title, labels: task.labels ?? [] }, heightOf({ state: task.state, conditions: conditionsOf(task.record), commits: task.commits ?? null, phase: task.record?.phase })),
        // Its mark is the one of a task that is stuck.
        state: task.state === "paused" ? "stopped" : task.state, stateLabel: STATES[task.state] ?? "", folded: order >= FOLDED_FROM,
        url: projectSessionUrlPath(task.project_key, { issue: task.issue_number, window: task.window_id }),
        current: Boolean(open) && task.project_key === currentKey && (open.issue == null ? task.window_id === open.lone : task.issue_number === open.issue),
        old: isOld(task), putAway: isPutAway(task),
      };
    });
  const rows = everyRow.filter(row => !row.putAway), old = everyRow.filter(row => row.putAway);
  const next = list.projects
    .filter(project => !project.disconnected)
    .flatMap(project => (project.next ?? []).map(({ issue_number: issue, title, position }) => ({
      id: `${project.project_key}:${issue}`, projectKey: project.project_key, project: byKey.get(project.project_key).name,
      issue, title: `#${issue} ${title}`, position, url: projectSessionUrlPath(project.project_key, { issue }),
    })))
    .sort((a, b) => a.position - b.position)
    .slice(0, NEXT_SHOWN);
  // The open task is always in sight, also when it is folded or does not run.
  const here = everyRow.find(row => row.current) ?? (open && list.loaded && open.issue != null && byKey.has(currentKey) ? { id: `${currentKey}:open`, projectKey: currentKey,
    project: byKey.get(currentKey).name, icon: byKey.get(currentKey).icon, wideIcon: byKey.get(currentKey).wideIcon, picture: byKey.get(currentKey).picture,
    issue: open.issue, windowId: null, title: [`#${open.issue}`, open.title].filter(Boolean).join(" "), name: open.title || `#${open.issue}`, state: "", stateLabel: "", folded: false, old: false, putAway: false,
    url: projectSessionUrlPath(currentKey, { issue: open.issue }), current: true } : null);
  const first = rows.filter(row => !row.folded).slice(0, TASKS_SHOWN);
  const shown = here && !first.includes(here) ? [...first, here] : [...first];
  const more = rows.filter(row => !shown.includes(row));
  // One task takes no more room than the button that would hide it.
  if (more.length === 1) shown.push(more.pop());
  const inState = state => rows.reduce((count, row) => count + (row.state === state), 0);
  const [running, error] = ["running", "error"].map(inState);
  // What needs the person is counted in one place, which every badge shows
  // (decision-queue FR-019). A question can also be about no task at all.
  // Until it has been counted, the tasks say it.
  const known = Object.values(waiting).filter(Number.isSafeInteger);
  const asking = known.length ? known.reduce((sum, count) => sum + Math.max(0, count), 0) : inState("waiting");
  const inTasks = !asking || rows[0]?.state === "waiting";
  // The numbers in the bar at the foot of a page without a project. They lead
  // to the tasks of the project whose task presses most, or to the questions.
  const counts = list.loaded ? { running, waiting: asking, error, url: !inTasks ? HUB_DECISIONS_URL_PATH : rows.length ? `${projectUrlPath(rows[0].projectKey)}?view=issues` : null,
    label: `Open ${inTasks ? "Tasks" : "Needs you"}. In all projects: ${running} running, ${asking} ${asking === 1 ? "needs" : "need"} you, ${plural(error, "error")}` } : null;
  // The same for the project of this page, for its own bar.
  const ownIn = state => list.tasks.reduce((count, task) => count + (task.project_key === currentKey && task.state === state), 0);
  const own = list.loaded && currentKey ? { ...Object.fromEntries(ORDER.map(state => [state, ownIn(state)])),
    // What its row says: the questions, once they are counted, and its trouble.
    ...(Number.isSafeInteger(waiting[currentKey]) && { waiting: projects.find(project => project.current)?.needs ?? Math.max(0, waiting[currentKey]) }),
    asking: ownIn("waiting"), trouble: projects.some(project => project.current && project.trouble) } : null;
  const now = Date.now(), party = townOf(rows, list.projects, now);
  const town = currentKey ? townOf(rows.filter(row => row.projectKey === currentKey), list.projects.filter(project => project.project_key === currentKey), now) : null;
  return { loaded: list.loaded, counts, own, projects, tasks: shown, more, old, next, pm: list.pm, party, town };
}

export function createSideList({ currentKey: firstKey = null } = {}) {
  let currentKey = firstKey;
  let list = { loaded: false, projects: [], tasks: [], pm: null };
  let waiting = {}, open = null;
  const store = createUiStateStore(sideView({ list, waiting, currentKey, open }));
  const draw = () => store.update(() => sideView({ list, waiting, currentKey, open }));
  return {
    store,
    receive(event) {
      if (event?.kind !== "side_list") return false;
      list = withChange(list, event);
      draw();
      return true;
    },
    // The state of one task, or null while it is not in the list.
    stateOf(projectKey, issue) {
      return list.tasks.find(task => task.issue_number === issue && task.project_key === projectKey)?.state ?? null;
    },
    // It stopped or rested days ago (project-per-browser-tab FR-052).
    isPast(projectKey, issue) {
      return isOld(list.tasks.find(task => task.issue_number === issue && task.project_key === projectKey) ?? {});
    },
    // The same for an agent without a task. The list leaves out an earlier
    // Project Manager of the project, which is a record.
    isPastAgent(windowId) {
      const task = list.tasks.find(task => task.window_id === windowId);
      return list.loaded && (!task || isOld(task));
    },
    taskInWindow(windowId) {
      const { tasks, more, old } = store.read();
      return [...tasks, ...more, ...old].find(task => task.windowId === windowId) ?? null;
    },
    taskOf(projectKey, issue) {
      const { tasks, more, old } = store.read();
      return [...tasks, ...more, ...old].find(task => task.projectKey === projectKey && task.issue === issue) ?? null;
    },
    // Another project has taken over the page: only the marks of what is in view
    // move, and the rows stay as they are.
    setCurrent(projectKey) {
      if (projectKey === currentKey) return;
      currentKey = projectKey;
      open = null;
      draw();
    },
    // The task in view on this page ({ issue, lone, title }, as task-screen.js
    // says it), or null on another screen.
    setOpenTask(task) {
      if (JSON.stringify(task) === JSON.stringify(open)) return;
      open = task;
      draw();
    },
    // The waiting decisions by project key; a project that could not be read is null.
    setWaiting(counts) {
      if (JSON.stringify(counts) === JSON.stringify(waiting)) return;
      waiting = counts;
      draw();
    },
  };
}
