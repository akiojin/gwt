// The Tasks screen (issue-window-sole-work-surface FR-059 to FR-064): what it
// shows, from the rows the Issues surface already derived and the project's
// themes. Nothing here reads or draws anything.

import { AGENT_STATES } from "./task-sessions.js";
import { dateAndClock } from "./time-format.js";
import { say } from "./say.js";

// `rank` puts what needs a person first. A queued task adds its position.
export const TASK_GROUPS = Object.freeze({
  needs: { label: say`Needs you`, mark: "waiting", rank: 0,
    help: say`Work that waits for a person: a decision, an agent that asked for input, or a merged change that only a person can check.` },
  error: { label: say`Error`, mark: "error", rank: 1, help: say`The agent could not be started or did not complete the task.` },
  active: { label: say`Running`, mark: "running", rank: 2, help: say`An agent on this computer works on this task.` },
  stopped: { label: say`Stuck`, mark: "stopped", rank: 3, help: say`This task cannot move on yet. Its row says what it waits for.` },
  done: { label: say`Finished`, mark: "done", rank: 4, help: say`The work is merged and the issue is still open on GitHub.` },
  queued: { label: say`Queued`, mark: "queued", rank: 1e3, help: say`This task starts by itself when its turn comes.` },
  backlog: { label: say`Not queued`, mark: "idle", rank: 2e5, help: say`This task is open and does not start until it is in the queue.` },
});

// Stopped on purpose, which is no trouble to look at.
const STOPPED = Object.freeze({ label: say`Stopped`, help: say`This task was stopped. It does not start again until it is put back in the queue.` });

const FILTERS = [
  { key: "open", label: say`All`, groups: Object.keys(TASK_GROUPS) },
  { key: "active", label: say`Active##filter`, groups: ["needs", "error", "active", "stopped"] },
  { key: "waiting", label: say`Queued`, groups: ["queued"] },
  { key: "unqueued", label: say`Not queued`, groups: ["backlog"], optional: true },
  // Read from the records when it is chosen, so it has no count.
  { key: "finished", label: say`Finished`, groups: null },
];

// `past` says that it stopped, or that its agent rests, since days ago (project-per-browser-tab FR-052).
const inGroups = (task, key, groups) => groups.includes(task.group) && !(key === "active" && task.past);

const NO_THEME = "none";
const THEME_PILLS = { almost_done: say`Almost done`, stopped: say`Stopped`, finished: say`Finished` };
const ENDED = ["stopped", "finished"];
const WAITING_SHOWN = 4;
const PAGE = 50;

const isWaiting = task => task.group === "queued" || task.group === "backlog";
// One that ended or rests since days ago comes after what waits.
const PAST_RANK = 5e5;
const rankOf = task => task.past ? PAST_RANK : TASK_GROUPS[task.group].rank + (task.group === "queued" ? task.position || 0 : 0);
const byRank = (a, b) => rankOf(a) - rankOf(b) || b.number - a.number;

function taskRow(task, { theme = "", selectable = false, checked = false }) {
  const group = TASK_GROUPS[task.group];
  return {
    number: task.number, title: task.title, group: task.group, mark: task.idle ? "idle" : group.mark, help: task.halted ? STOPPED.help : group.help,
    state: task.idle ? say`Idle` : task.halted ? STOPPED.label : task.group === "queued" && task.position ? say`Queued · ${task.position}` : group.label,
    who: task.who, notes: theme ? [{ key: "theme", text: theme }, ...task.notes] : task.notes, reason: task.reason, failed: task.group === "error",
    pills: task.pills, selectable, checked, worker: task.worker ?? null,
  };
}

// The tasks a person can start by hand, in the order they would start.
export const startableTasks = tasks => tasks.filter(isWaiting).sort(byRank).slice(0, 60).map(({ number, title }) => ({ number, title }));

// The same words where a task is shown outside the list.
export function taskState(task) {
  const { mark, help, state, reason, failed } = taskRow(task, {});
  return { mark, help, state, reason, failed };
}

// Each theme with its tasks: what moves first, then the first few that wait.
function sections({ tasks, themes, filter, folds, shown }) {
  const owner = new Map(themes.flatMap(theme => theme.issues.filter(issue => issue.inRepository).map(issue => [issue.number, theme.number])));
  const build = (id, theme) => {
    const own = tasks.filter(task => (owner.get(task.number) ?? NO_THEME) === id);
    const moving = own.filter(task => !isWaiting(task) && !task.past), waiting = own.filter(isWaiting), past = own.filter(task => task.past);
    // What ended days ago waits until a person asks for it (project-per-browser-tab FR-052).
    const pastShown = Boolean(shown[`past:${id}`]);
    const pill = THEME_PILLS[theme?.status] ?? "", finished = Boolean(pill);
    const limit = shown[id] ?? WAITING_SHOWN;
    const rest = Math.max(0, waiting.length - limit);
    const folded = folds[id] ?? finished;
    return {
      id: String(id), title: theme?.title ?? (themes.length ? say`Tasks without a theme` : say`Tasks`), number: theme?.number ?? null, purpose: (theme?.purpose || "").split("\n")[0],
      progress: theme ? { done: theme.completed, total: theme.total, percent: theme.percent } : null,
      pill, folded, count: own.length, rows: folded ? [] : [...moving, ...waiting.slice(0, limit), ...(pastShown ? past : [])].map(task => taskRow(task, {})),
      empty: own.length ? "" : theme && theme.total === theme.completed && theme.total ? say`All of its tasks are finished.` : theme && !theme.total ? say`The PM is planning this theme. Its tasks appear here.` : say`No tasks are left here.`,
      more: folded || !rest ? null : { rest, next: limit + PAGE },
      less: !folded && !rest && waiting.length > WAITING_SHOWN,
      past: folded ? 0 : past.length, pastShown,
      rank: ENDED.includes(theme?.status) ? 3e6 : finished ? 2e6 : own.length ? Math.min(...own.map(rankOf)) : 1e6,
    };
  };
  const all = [...themes.map(theme => build(theme.number, theme)), build(NO_THEME, null)];
  return all.filter(section => section.count || (section.number !== null && filter === "open"))
    .map((section, index) => [section, index])
    .sort(([a, i], [b, j]) => (a.number === null) - (b.number === null) || a.rank - b.rank || i - j)
    .map(([{ rank, ...section }]) => section);
}

// Rows found by exact words alone must not pass for the whole answer.
const SEARCH_UNAVAILABLE = [say`Searching by meaning is not working, so only an exact number, title or label is found.`,
  say`Ask the Project Manager on Home to check the search index.`].join(" ");

function emptyView({ query, filter, total, closed, searchGap }) {
  if (query) return { kind: "search", title: say`No tasks match`, action: say`Clear search`,
    text: searchGap === "unavailable" ? SEARCH_UNAVAILABLE
      : searchGap === "waiting" ? say`Searching by meaning is not ready yet, and no title or number matches exactly. This list updates by itself when it is ready.`
        : closed ? say`No open task matches “${query}”. Closed tasks open from their theme, Search or a link.` : say`No open task matches “${query}”.` };
  if (total) return { kind: "filter", title: filter === "active" ? say`No task is active` : say`No tasks here`,
    text: filter === "active" ? say`Queued tasks start as places open.` : say`No tasks are in this state.`, action: say`Show all tasks` };
  if (closed) return { kind: "closed", title: say`No open tasks`, text: say`Closed tasks open from their theme, Search or a link.`, action: say`Go to Home` };
  return { kind: "none", title: say`No tasks yet`,
    text: say`Tell the Project Manager what you want done. It sorts the work into themes and tasks that appear here.`, action: say`Talk to the PM` };
}

export function tasksView({ tasks, themes = [], filter = "open", query = "", picked = new Set(),
  folds = {}, shown = {}, closed = 0, ready = true, unread = false, searchGap = "" }) {
  const themeNumbers = new Set(themes.map(theme => theme.number));
  const listed = tasks.filter(task => !themeNumbers.has(task.number) && !task.theme).sort(byRank);
  const text = query.trim();
  // A search finds what is put away, too.
  const matches = (task, key, groups) => text ? groups.includes(task.group) : inGroups(task, key, groups);
  const count = key => {
    const { groups } = FILTERS.find(item => item.key === key);
    return groups && (unread ? "—" : listed.filter(task => matches(task, key, groups)).length);
  };
  const filters = FILTERS.map(({ key, label, optional }) => ({ key, label, count: count(key), current: key === filter, optional }))
    .filter(item => !item.optional || item.count || item.current).map(({ optional, ...item }) => item);
  if (unread && filter !== "finished") return { filters: filters.filter(item => item.key !== "unqueued" || item.current), list: null, sections: [], searchNote: "", empty: null };
  if (filter === "finished") return { filters, list: null, sections: [], searchNote: "", empty: null };
  const { groups: wanted } = FILTERS.find(item => item.key === filter);
  const inFilter = listed.filter(task => matches(task, filter, wanted));
  // A search and one state are each one list, where rows can be selected.
  const flat = Boolean(text) || filter === "waiting" || filter === "unqueued";
  let list = null, groups = [];
  if (flat) {
    const titles = new Map(themes.flatMap(theme => theme.issues.map(issue => [issue.number, theme.title])));
    const limit = shown.list ?? PAGE;
    list = {
      rows: inFilter.slice(0, limit).map(task => taskRow(task, { theme: titles.get(task.number),
        selectable: task.movable, checked: picked.has(task.number) })),
      more: inFilter.length > limit ? { rest: inFilter.length - limit, next: limit + PAGE } : null,
    };
  } else {
    groups = sections({ tasks: inFilter, themes, filter, folds, shown });
  }
  const nothing = flat ? !inFilter.length : !groups.length;
  return { filters, list: nothing ? null : list, sections: groups,
    searchNote: text && !nothing && searchGap === "unavailable" ? SEARCH_UNAVAILABLE : "",
    empty: nothing && ready ? emptyView({ query: text, filter, total: listed.length, closed, searchGap }) : null };
}

// The buttons for the selected tasks (FR-048): each sends one message that
// carries every task it changes.
export function selectionView({ tasks, picked, queue }) {
  const chosen = tasks.filter(task => task.movable && picked.has(task.number)).map(task => task.number);
  if (!chosen.length) return null;
  const inside = chosen.filter(number => queue.includes(number)), outside = chosen.filter(number => !queue.includes(number));
  const front = [...queue.filter(number => inside.includes(number)), ...queue.filter(number => !inside.includes(number))];
  return { count: chosen.length, actions: [
    { id: "bulk-queue-push", label: say`Add to queue`, enabled: outside.length > 0, message: { kind: "issue_monitor_queue_push", issue_numbers: outside } },
    { id: "bulk-queue-front", label: say`Move to front`, enabled: front.some((number, index) => number !== queue[index]),
      message: { kind: "reorder_issue_monitor_issues", issue_numbers: front } },
    { id: "bulk-queue-remove", label: say`Remove from queue`, enabled: inside.length > 0, message: { kind: "issue_monitor_queue_remove", issue_numbers: inside } },
  ] };
}

// Tasks that wait under another computer name (issue-auto-improve-monitor
// FR-167). A renamed computer leaves its queue there, and nothing starts it.
export function otherNameNotes(held = []) {
  return held.filter(({ issue_numbers: numbers }) => numbers?.length).map(({ name, issue_numbers: numbers }) => ({
    name, change: { kind: "issue_monitor_queue_adopt", terminal: name },
    text: numbers.length === 1 ? say`Task #${numbers[0]} is queued under another computer name, “${name}”, and does not start here.`
      : say`${numbers.length} tasks are queued under another computer name, “${name}”, and do not start here.`,
  }));
}

// The one line under "Run automatically".
export function runNote({ state, agents = 0, queued = 0, held = "", tasksOn = false }) {
  if (state === "unknown") return say`Waiting for the state of this project.`;
  if (state === "stop_pending") return agents === 1 ? say`Stopping. 1 agent finishes its work first.` : say`Stopping. ${agents} agents finish their work first.`;
  if (state === "partial" && tasksOn) return say`Tasks start, but the PM is stopped. Turn it on to start the PM too.`;
  if (state === "stopped" || state === "partial") return queued ? say`Stopped. Turn it on, and the queue goes on from the top.` : say`Stopped. Nothing starts by itself.`;
  return held || (queued ? say`Tasks start in the PM's order as places open.` : say`Tasks start in the PM's order. Nothing is queued now.`);
}

const ONE_OFF_MARKS = { starting: "running", running: "running", waiting: "waiting", error: "error", idle: "idle", ready: "idle" };

// The branch that only a Project Manager works on (pm_registry.rs).
export const PM_BRANCH = "pm/resident";
// A conversation with a Project Manager is no task, neither the one of now nor
// an earlier one, which no record names any more.
const isPmWindow = data => Boolean(data.is_pm) || [data.title, data.dynamic_title_detail].includes(PM_BRANCH);

// Work that belongs to no issue: agents started by hand, and terminals. They
// have no other place, so they stand under the whole list (FR-067).
export const isLooseAgent = (data, issueOf) => ["agent", "claude", "codex"].includes(data.preset) && !isPmWindow(data) && !issueOf(data);
// `startedOf` says when the conversation of a window began, if that is known.
export function looseWork({ windows, filter = "open", query = "", issueOf, toolOf, startedOf = () => null, isPastAgent = () => false, all = false }) {
  const words = query.trim().toLowerCase(), none = { agents: [], stopped: null, terminals: [] };
  if (!["open", "active"].includes(filter)) return none;
  const titleOf = data => data.purpose_title || data.title || "";
  const named = windows.filter(data => isLooseAgent(data, issueOf)).map(data => ({ data, tool: toolOf(data) || say`Agent` })).map(row => ({ ...row, title: titleOf(row.data) || row.tool }));
  const agents = named.map(({ data, tool, title }) => {
    // Rows with the same name are told apart by when each began.
    const began = title === tool || named.some(other => other.data !== data && other.title === title) ? dateAndClock(startedOf(data)) : "";
    return { id: data.id, mark: ONE_OFF_MARKS[data.status] ?? "stopped", state: AGENT_STATES[data.status] ?? say`Unknown`, title,
      meta: [title === tool && (began || data.branch) ? "" : tool, data.branch, began && say`Started ${began}`].filter(Boolean) };
  });
  if (words) return { ...none, agents: agents.filter(({ title, meta }) => [title, ...meta].some(text => text.toLowerCase().includes(words))) };
  // What stopped, or ended days ago, waits behind one line until a person asks for it.
  const rests = ({ id, mark }) => mark === "stopped" || (["idle", "error"].includes(mark) && isPastAgent(id));
  const stopped = agents.filter(rests), others = agents.filter(agent => !rests(agent));
  if (filter === "active") return { ...none, agents: others.filter(agent => agent.mark !== "idle") };
  return {
    agents: others,
    stopped: stopped.length ? { label: stopped.every(({ mark }) => mark === "stopped") ? say`Stopped, ${stopped.length}` : say`Not running, ${stopped.length}`, open: all, agents: all ? stopped : [] } : null,
    terminals: windows.filter(data => data.preset === "shell").map(data => ({ id: data.id, title: titleOf(data) || say`Terminal`, meta: data.branch || "" })),
  };
}

// Agents that did not go on after gwt was opened again (FR-077), one line for
// each task. A task that is queued, worked on or done goes its own way.
const GOES_ON = new Set(["active", "queued", "done"]);
// Its conversation can be opened again, and nothing but a person holds it.
const RESUMABLE = new Set(["interrupted_repeatedly", "too_old"]);
export function notResumedView({ left = [], windows, tasks, issueOf, isPastAgent = () => false, busy = () => false, shown = WAITING_SHOWN }) {
  const byNumber = new Map(tasks.map(task => [task.number, task])), rows = new Map();
  for (const { session_id: session, reason, message } of left) {
    const data = windows.find(item => item.session_id === session && !isPmWindow(item)), number = data && issueOf(data), task = byNumber.get(number);
    if (!data || (number ? !task || GOES_ON.has(task.group) : false)) continue;
    // What stopped days ago is no news. The task stays in the list, and says why.
    if (task ? task.past : isPastAgent(data.id)) continue;
    rows.set(number || data.id, { key: String(number || data.id), number: number || null, windowId: data.id, title: task?.title || data.purpose_title || data.title || say`One-off task`, reason: message,
      resume: RESUMABLE.has(reason) ? { session, busy: Boolean(busy(session)) } : null, putBack: task?.putBack ?? null });
  }
  const all = [...rows.values()];
  if (!all.length) return null;
  return { title: all.length === 1 ? say`1 task did not go on when gwt was opened again` : say`${all.length} tasks did not go on when gwt was opened again`, rows: all.slice(0, shown),
    more: all.length > shown ? { rest: all.length - shown, next: shown + PAGE } : null };
}

const REQUEST_STATES = { pending: say`Not started`, in_progress: say`In progress`, waiting: say`Waiting`, completed: say`Done`, cancelled: say`Cancelled` };
const requestOpen = request => !["completed", "cancelled"].includes(request.status);

// What the person asked the PM (FR-083), from the PM's own record: the open
// requests first, each with what holds it or comes next.
export function askedView({ overview, problem = null, filter = "open", query = "", folded = true, shown = WAITING_SHOWN }) {
  const text = query.trim().toLowerCase();
  if (filter !== "open" || (!problem && overview?.state !== "ready")) return null;
  const all = overview?.tasks ?? [], pending = text ? 0 : overview?.pending_intake ?? 0;
  const matching = all.filter(request => !text || (request.title || "").toLowerCase().includes(text));
  if (!matching.length && !pending && (text || !problem)) return null;
  const rows = [...matching.filter(requestOpen), ...matching.filter(request => !requestOpen(request))];
  const open = rows.filter(requestOpen).length, total = overview?.total ?? 0;
  return {
    title: say`What you asked the PM`, folded: text ? false : folded, problem, pending,
    tally: [say`${open} open`, rows.length > open ? say`${rows.length - open} ended` : ""].filter(Boolean).join(" · "),
    rows: rows.slice(0, shown).map(({ key, title, status, wait_reason: wait, next_action: next, review_required: review, child_progress: parts }) => ({
      key, title: title || say`Untitled request`, state: REQUEST_STATES[status] ?? "",
      notes: [requestOpen({ status }) ? wait || next : "", review ? say`The PM checks it again` : "", parts ? say`${parts.completed} of ${parts.total} parts done` : ""].filter(Boolean),
    })),
    more: rows.length > shown ? { rest: rows.length - shown, next: shown + PAGE } : null,
    unlisted: total > all.length && !text ? say`Only the first ${all.length} of ${total} requests are listed.` : "",
  };
}
