import { createUiStateStore } from "./ui-state-store.js";
import { projectDisplayName } from "./project-page-metadata.js";
import { projectSessionUrlPath, projectUrlPath } from "./frontend-route.js";

// The projects and tasks in the navigation on the left of every page
// (gui-full-refresh FR-009). The server sends the whole list once and then
// only what changed (project-per-browser-tab FR-044); this keeps the list and
// derives the rows that `SideLists` in `AppChrome.jsx` draws.

// The most pressing first. The states after `running` are folded.
const STATES = Object.freeze({
  waiting: "Needs you", error: "Error", running: "Running", stopped: "Stopped", idle: "Idle",
});
const ORDER = Object.keys(STATES);
const FOLDED_FROM = ORDER.indexOf("stopped");
const TASKS_SHOWN = 8;
// The first tasks in line of all projects together (project-list-screen FR-009).
const NEXT_SHOWN = 3;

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

function projectRow(project, waiting, current) {
  const name = projectDisplayName(project);
  const needs = Number.isSafeInteger(waiting) && waiting > 0 && !project.disconnected ? waiting : 0;
  const [mark, note] = project.disconnected ? ["error", "Not connected"]
    : project.pm_error ? ["error", "The PM stopped with an error"]
      : project.error ? ["error", "A task has an error"]
        : project.running ? ["running", `${plural(project.running, "task")} running`] : ["", ""];
  return {
    key: project.project_key, name, initial: Array.from(name)[0].toUpperCase(),
    url: `${projectUrlPath(project.project_key)}?view=chat`,
    mark, note, running: project.running, needs, needsLabel: needs ? `${plural(needs, "decision")} waiting` : "",
    current: project.project_key === current,
  };
}

// Every row a page draws, from the list, the waiting decisions of each project
// and the project the page shows.
function sideView({ list, waiting, currentKey }) {
  const projects = list.projects.map(project => projectRow(project, waiting[project.project_key], currentKey));
  const byKey = new Map(projects.map(project => [project.key, project]));
  const rows = list.tasks
    .map(task => ({ task, order: ORDER.indexOf(task.state) }))
    .sort((a, b) => a.order - b.order || (b.task.started_at_ms || 0) - (a.task.started_at_ms || 0) || a.task.id.localeCompare(b.task.id))
    .map(({ task, order }) => {
      const project = byKey.get(task.project_key);
      const title = task.issue_number == null ? task.title : `#${task.issue_number} ${task.title}`;
      return {
        id: task.id, projectKey: task.project_key, project: project?.name ?? "", initial: project?.initial ?? "",
        issue: task.issue_number ?? null, windowId: task.window_id ?? null, title, name: task.title,
        state: task.state, stateLabel: STATES[task.state] ?? "", folded: order >= FOLDED_FROM,
        url: projectSessionUrlPath(task.project_key, { issue: task.issue_number, window: task.window_id }),
      };
    });
  const next = list.projects
    .filter(project => !project.disconnected)
    .flatMap(project => (project.next ?? []).map(({ issue_number: issue, title, position }) => ({
      id: `${project.project_key}:${issue}`, projectKey: project.project_key, project: byKey.get(project.project_key).name,
      issue, title: `#${issue} ${title}`, position, url: projectSessionUrlPath(project.project_key, { issue }),
    })))
    .sort((a, b) => a.position - b.position)
    .slice(0, NEXT_SHOWN);
  const shown = rows.filter(row => !row.folded).slice(0, TASKS_SHOWN);
  return { loaded: list.loaded, projects, tasks: shown, more: rows.filter(row => !shown.includes(row)), next, pm: list.pm };
}

export function createSideList({ currentKey = null } = {}) {
  let list = { loaded: false, projects: [], tasks: [], pm: null };
  let waiting = {};
  const store = createUiStateStore(sideView({ list, waiting, currentKey }));
  const draw = () => store.update(() => sideView({ list, waiting, currentKey }));
  return {
    store,
    receive(event) {
      if (event?.kind !== "side_list") return false;
      list = withChange(list, event);
      draw();
      return true;
    },
    // The waiting decisions by project key; a project that could not be read is null.
    setWaiting(counts) {
      if (JSON.stringify(counts) === JSON.stringify(waiting)) return;
      waiting = counts;
      draw();
    },
  };
}
