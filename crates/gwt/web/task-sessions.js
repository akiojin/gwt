import { knownToolName, reasoningName } from "./agent-avatar.js";
import { clockTime, givenUp, issueRecord, sharedAgentOf, startWaitHelp, startWaitLabel, startWaitsOf, stuckView, unheardView, waitsForAnswer } from "./monitor-issues.js";
import { cardOf } from "./needs-you.js";
import { decisionItemFromQueue } from "./pm-chat.js";
import { standingView, waitingNow } from "./task-standing.js";
import { clockOf, dateAndClock, dateOf, waitInWords } from "./time-format.js";

// One task as its screen needs it, from what the page already holds: the
// windows and agents of the project, the roster's records and the issue's own
// place in the queue. Nothing is requested, and what nobody recorded is left out.
export const AGENT_STATES = { starting: "Starting", running: "Running", waiting: "Waiting", idle: "Idle", ready: "Idle", stopped: "Stopped", exited: "Stopped",
  error: "Error", interrupted: "Interrupted" };
const KINDS = { implementation: "Implementation", bug_fix: "Bug fix", design: "Design", verification: "Verification" };
const RUNNING = new Set(["starting", "running", "waiting", "idle", "ready"]);
const LEVELS = { level_1: "Level 1", level_2: "Level 2", level_3: "Level 3" };
// The states an issue stays in until someone puts it back into the queue.
const FAILED = new Set(["launch_failed", "agent_failed"]);

const text = value => typeof value === "string" ? value.trim() : "";
const inWords = detail => waitInWords(detail) || text(detail);
export const toolName = id => knownToolName(id) || text(id);
// Agents are told apart by the tool they run on, and a reviewer says so.
const toolOf = (id, review, nameOf) => {
  const tool = nameOf?.(id) || toolName(id);
  return { tool: tool || "This tool", name: `${tool || "Agent"}${review ? " · Review" : ""}` };
};

const starting = value => value ? value.charAt(0).toUpperCase() + value.slice(1) : "";

const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });

const tokensOf = ({ input, cached, output }) => [["in", input], ["cached", cached], ["out", output]]
  .map(([label, value]) => `${compact.format(value)} ${label}`).join(" · ");

// The task with what it used in all, as gwt read it from the conversations. A
// conversation nobody can measure is named, never counted as nothing.
export function withTokens(task, used) {
  if (!used) return task;
  const { tokens } = used, state = { reading: Boolean(used.requestId), error: used.error, facts: [] };
  if (!tokens) return { ...task, tokens: state };
  const measured = tokens.input + tokens.cached + tokens.output > 0;
  state.facts = [["Tokens", measured ? tokensOf(tokens) : tokens.unknown > 0 ? "Unknown" : "None yet"],
    ["Not all counted", tokens.unknown > 0 && measured ? `${tokens.unknown} of ${tokens.conversations} conversations used more than gwt can read.` : ""],
    ["Read again", tokens.restarts > 0 ? `${compact.format(tokens.read_again)} to begin ${tokens.restarts} more ${tokens.restarts === 1 ? "conversation" : "conversations"}` : ""]]
    .filter(([, value]) => value);
  // An agent that ended has no measurement of its own any more.
  const withOwn = session => {
    const own = tokens.agents?.[session.id];
    if (!own || !session.facts || session.facts.some(([label]) => label === "Tokens")) return session;
    const sum = own.input + own.cached + own.output > 0 ? tokensOf(own) : "";
    const value = own.unknown ? sum ? `${sum}, and more that is unknown` : "Unknown" : sum;
    return value ? { ...session, facts: [...session.facts, ["Tokens", value]] } : session;
  };
  return { ...task, sessions: task.sessions.map(withOwn), tokens: state };
}

// When it last used tokens, from its measured minutes.
function activeOf(minutes) {
  if (!minutes?.some(Number.isFinite)) return "";
  const last = minutes.findLastIndex(value => value > 0), ago = minutes.length - 1 - last;
  return last < 0 ? `No activity in the last ${minutes.length} minutes` : ago <= 1 ? "Active now" : `Active ${ago} minutes ago`;
}

// Its newest check: how it stands in a few words, and why it keeps the work
// open. The wait is told by its start, so nothing has to count along.
const TURNS = { worktree_claim: "another check runs in the same folder", cargo_target: "another check or a clean-up uses the same build folder",
  host_admission: "every check slot of this computer is taken", disk_space: "this computer has too little free disk space for it" };
const CHECKED = { running: "Running", passed: "Passed", failed: "Failed", interrupted: "Interrupted", outdated: "Out of date" };
// The agent looks busy or still, and only this says that it waits.
const WAITS_FOR_CHECK = new Set(["waiting", "deferred"]);
const howLong = seconds => seconds % 60 || seconds < 60 ? `${seconds} seconds` : seconds === 60 ? "1 minute" : `${seconds / 60} minutes`;
function checkOf(check) {
  if (!check) return { fact: "", open: "" };
  const at = clockTime(check.since), began = clockTime(check.waiting_since), why = TURNS[check.wait_reason] ? `: ${TURNS[check.wait_reason]}` : "";
  const limit = Number.isFinite(check.limit_seconds) && check.limit_seconds > 0 ? howLong(check.limit_seconds) : "";
  if (check.state === "waiting") return { fact: `Waiting for its turn${began ? ` since ${began}` : ""}`,
    open: `Waits for its turn${began ? ` since ${began}` : ""}${why}.${limit ? ` It waits up to ${limit}.` : ""}` };
  if (check.state === "deferred") return { fact: "Its turn did not come",
    open: `Its turn did not come${limit ? ` within ${limit}` : ""}${began ? `, waiting since ${began}` : ""}${why}. It has to run again.` };
  const said = CHECKED[check.state];
  return { fact: said ? `${said}${at && check.state !== "running" ? ` at ${at}` : ""}` : "",
    open: { failed: `Failed${at ? ` at ${at}` : ""}.`, interrupted: "It was cut off before it ended, so it has to run again.",
      outdated: "The code changed while it ran, so it has to run again." }[check.state] ?? "" };
}

// Why gwt did not bring an agent back when it was opened again.
export const notResumed = view => text(view?.message) && `It did not go on when gwt was opened again. ${text(view.message)}`;

// Why gwt started it on its account. Only what the launch recorded is said.
const ACCOUNT_CHOICES = {
  asked: "It was set for this agent, whatever the order of the accounts.",
  conversation: "The conversation belongs to this account.",
  after_limit: "The account before it reached its limit.",
  only: "It is the only account of this tool that gwt may use here.",
  first: "It comes first in the order of the accounts.",
  turn: "The accounts of this tool take turns, and it was the next one.",
  room: "The accounts before it had little left.",
  most_left: "No account that gwt may pick had much left, and this one had the most.",
  next_usable: "The account gwt would have picked could not be used.",
};
const accountChoice = choice => ACCOUNT_CHOICES[choice] ?? "";

function factsOf({ measured = {}, record, member, branch, sessionId, startedAt, check }) {
  const tokens = [["in", measured.input_tokens], ["cached", measured.cache_tokens], ["out", measured.output_tokens]].filter(([, value]) => Number.isFinite(value))
    .map(([label, value]) => `${compact.format(value)} ${label}`).join(" · ");
  const at = [measured.branch ?? branch, measured.ahead_of_base > 0 && `${measured.ahead_of_base} ahead of ${measured.base_branch}`].filter(Boolean).join(" · ");
  // A model that stands in is named with the one that was asked for.
  const model = measured.substituted_for ? `${measured.model || "Tool default"} (instead of ${measured.substituted_for})` : measured.model ?? record?.model ?? member?.model;
  return [["Kind", KINDS[measured.kind]], ["Level", LEVELS[measured.level]], ["Reasoning", reasoningName(measured.reasoning ?? record?.reasoning)],
    ["Model", model], ["Tool and account", measured.environment ?? record?.environment],
    ["Why this account", accountChoice(measured.account_choice ?? record?.account_choice)],
    ["Context left", Number.isFinite(measured.context_remaining_percent) ? `${measured.context_remaining_percent}%` : ""],
    ["Branch", at], ["Verification", check || measured.verification], ["Activity", activeOf(measured.tokens_per_minute)],
    ["Tokens", tokens], ["Last action", lastActionOf(measured.last_action)], ["Started", clockTime(measured.started_at ?? startedAt)],
    ["Session", sessionId]].filter(([, value]) => value);
}

// How a task runs, and who decided it: "How it runs" of its details. Only the
// Project Manager changes it, so nothing here is a control.
const DECIDERS = { pm: "The PM decided it", person: "You decided it" };
export function howItRuns(work, { open = false, agents = [], toolName, formatTime = value => ({ text: value }) } = {}) {
  if (!work || !(open || work.decided_by)) return null;
  const at = work.decided_at ? ` ${formatTime(work.decided_at).text}` : "";
  const decided = `${DECIDERS[work.decided_by] ?? "It was decided"}${at && ` · ${at.trim()}`}`;
  const tool = work.tool && (toolName?.(work.tool) || work.tool);
  const running = agents.filter(agent => agent.account);
  return [
    { id: "kind", title: "Kind", value: KINDS[work.kind] ?? "Not decided", note: work.kind ? "" : "The PM decides it before the task starts." },
    { id: "level", title: "Level", value: LEVELS[work.level] ?? "Not decided",
      note: work.level_decided ? decided : "The first level of this kind of task. The PM raises it when the work is returned." },
    { id: "reasoning", title: "Reasoning", value: reasoningName(work.reasoning),
      note: work.reasoning_decided ? decided : "Decided by the kind of task." },
    ...(running.length ? running.map(agent => ({ id: `account:${agent.id}`, title: running.length > 1 ? `Account (${agent.name})` : "Account", value: agent.account, note: accountChoice(agent.choice), opens: "accounts" }))
      : open ? [{ id: "account", title: "Account", value: "", note: tool ? `The PM picked ${tool}. ${work.tool_reason ? `Reason: ${work.tool_reason}. ` : ""}At its limit, gwt uses another one.`
        : "gwt picks a tool when the task starts, and the accounts of that tool take turns." }] : []),
  ];
}

// Verification and hook states that need nobody's attention.
const QUIET_CHECKS = new Set(["", "fresh", "fresh_with_quarantine", "missing_record", "running", "not_evaluated"]);
const QUIET_HOOKS = new Set(["", "ready", "self_healed", "waiting_for_first_hook_event"]);
// gwt sends what the agent posted last and when, as "status · <time>".
function lastActionOf(value) {
  const [, kind, at] = /^(.*) · (\d{4}-\d\d-\d\dT\S+)$/.exec(text(value)) ?? [];
  return at ? `${starting(kind)} at ${clockTime(at)}` : value;
}
const plain = value => starting(String(value || "").replaceAll("_", " ").trim());

// When an agent worked on the task and on what, as gwt recorded it
// (task-conversation-screen FR-091). What nobody recorded stays empty.
function workedOf(sessionId, record, startedAt, works) {
  const began = record?.started_at ?? startedAt, ended = record?.ended_at, from = clockTime(began);
  const until = dateOf(began) === dateOf(ended) ? clockOf(ended) : dateAndClock(ended);
  const { row, child } = workOf(sessionId, works);
  const own = [child, row].flatMap(work => work?.agents || []).find(agent => agent.session_id === sessionId && text(agent.title_summary));
  return { at: Date.parse(began) || 0, when: from && until ? `${from} – ${until}` : from ? `Started ${from}` : until ? `Ended ${clockTime(ended)}` : "",
    about: text(record?.title) || text(own?.title_summary) };
}

// What an agent's record still lacks: why its work is not finished.
// The place an agent works in, and its own work there.
function workOf(sessionId, works) {
  const owns = work => work.agents?.some(agent => agent.session_id === sessionId);
  const row = works.find(work => owns(work) || work.works?.some(owns));
  return { row, child: row?.works?.find(owns) };
}
// How far the agent says it is, and what it does next. The words gwt fills in
// itself, when an agent starts and stops, are not among them. gwt collects what
// was said as a list, and its last line is the newest.
const FILLED_IN = /^(?:.+ is running|\d+ active agents|Check Board for latest updates|\.\.\. \d+ earlier updates omitted|.+ started (?:work|review) on .+|.+ is ready for the next instruction on .+)$/;
function said(value) {
  const lines = String(value ?? "").split("\n").map(text).filter(Boolean);
  if (!lines.every(line => line.startsWith("- "))) return FILLED_IN.test(text(value)) ? "" : text(value);
  return lines.map(line => line.slice(2)).filter(line => !FILLED_IN.test(line)).at(-1) ?? "";
}
function progressOf(sessionId, works) {
  const { row } = workOf(sessionId, works);
  return [["Now", said(row?.progress_summary)], ["Next", said(row?.next_action)]].filter(([, value]) => value);
}
// What it said it waits for. An agent that works again waits for nothing.
const BUSY = new Set(["starting", "running"]);
function agentStuck(sessions, works) {
  for (const { id } of sessions) {
    const { row, child } = workOf(id, works);
    const own = [child, row].flatMap(work => work?.agents || []).find(agent => agent.session_id === id && agent.stuck);
    if (own) return stuckView(own.stuck);
  }
  return null;
}
// What can be done about it, in the order gwt offers it. An operation without
// words here says nothing to a person.
const RECOVERIES = {
  "gwt-execute": "The agent goes on with the task", "execution.continue": "The agent goes on with the task", "execution.reopen": "The agent goes on with the task",
  "execution.adopt": "The agent that works here now takes the task over",
  "execution.repair": "gwt repairs the record of this work", "execution.rebind": "gwt repairs the record of this work",
  "verify.plan": "The agent runs the checks again", "verify.run": "The agent runs the checks again", relaunch: "Start the task again",
};
// The model that runs in place of the one gwt asked for. The tool changed it by
// itself and leaves no reason (task-conversation-screen FR-083).
const standInOf = measured => measured?.substituted_for ? { asked: measured.substituted_for, runs: measured.model || "its own default" } : null;
// gwt's own watch over an agent does not work: it goes on unseen.
function unwatchedOf(sessionId, works) {
  const hooks = workOf(sessionId, works).row?.managed_hook_health;
  return hooks?.status === "degraded" ? { issues: (hooks.issues || []).map(text).filter(Boolean) } : null;
}
function openOf(sessionId, works, automatic, check) {
  const { row, child } = workOf(sessionId, works);
  const diagnosis = child?.execution_diagnosis || {}, hooks = row?.managed_hook_health;
  const broken = ["stale", "host_unreachable", "corrupt"].includes(diagnosis.binding_state);
  return [["Blocked by", diagnosis.blocked_reason], ["Missing check", diagnosis.missing_verification], ["Checks", check],
    ["Verification state", !QUIET_CHECKS.has(String(diagnosis.verification_state || "")) && plain(diagnosis.verification_state)],
    ["Work record", broken && [plain(diagnosis.binding_state), plain(diagnosis.binding_cause)].filter(Boolean).join(": ")],
    ["Merge waits for", automatic?.gate], ["Review", automatic?.review],
    ["Repair", diagnosis.repair?.outcome && plain(diagnosis.repair.outcome)],
    ["Still open", (diagnosis.open_obligations || []).map(name => name === "pr" ? "Pull request" : plain(name)).join(", ")],
    ["Hooks", !QUIET_HOOKS.has(String(hooks?.status || "")) && [plain(hooks.status), ...(hooks.issues || [])].filter(Boolean).join(": ")],
    ["What fixes it", diagnosis.blocked_reason || diagnosis.missing_verification || broken
      ? [...new Set((diagnosis.available_recoveries || []).map(name => RECOVERIES[name]).filter(Boolean))].join(". ") : ""],
    ["Tries", automatic?.attempts > 1 && `${automatic.attempts} automatic tries`]].filter(([, value]) => value);
}

// How far a stop of this task is, or who stopped it, when and why
// (issue-monitor-autonomous-mode FR-175, FR-176).
export function stopOf(status, number) {
  const stop = (status?.task_stops || []).find(item => item?.issue_number === number);
  if (!stop) return null;
  const at = clockTime(stop.at), reason = text(stop.reason), detail = text(stop.detail);
  if (stop.state === "saving") return { state: "saving", line: "It saves its work first, then it stops.", detail };
  if (stop.state === "not_saved") return { state: "not_saved", line: "It did not save its work, so it still runs.", detail };
  const by = { person: "You stopped this task", project_manager: "The Project Manager stopped this task" }[stop.by] ?? "This task was stopped";
  return { state: "stopped", at: Date.parse(stop.at), line: `${by}${at ? ` at ${at}` : ""}.${reason ? ` “${reason}”` : ""}`,
    detail: `${stop.saved_commit ? `Its work is saved in ${stop.saved_commit.slice(0, 10)}. ` : ""}It does not start again by itself.` };
}

const listed = words => words.length < 2 ? words.join("") : `${words.slice(0, -1).join(", ")} and ${words.at(-1)}`;

// What an ended try leaves, and which other tasks it holds up (FR-014). Each is
// said only when the page holds a record of it.
function aroundOf(number, sessions, works, inbox, status) {
  const row = sessions.map(({ id }) => workOf(id, works).row).find(Boolean)
    ?? works.find(work => number !== null && work.linked_issue_numbers?.includes(number));
  const branch = text(row?.branch), folder = text(row?.worktree_path);
  const kept = [branch && `the branch ${branch}`, folder && "its folder", row?.pr_number && `PR #${row.pr_number}`, sessions.length > 0 && "the conversation"].filter(Boolean);
  const waiting = number === null ? [] : Object.entries(inbox || {}).filter(([, item]) => item?.issue?.state !== "closed"
    && item?.dependency?.blocked_by?.some(blocker => blocker.number === number)).map(([key]) => Number(key)).sort((a, b) => a - b);
  const others = status?.agent_blackout ? "No agent can start now, so they wait too."
    : waiting.length ? `${listed(waiting.slice(0, 3).map(issue => `#${issue}`).concat(waiting.length > 3 ? `${waiting.length - 3} more` : []))} ${waiting.length === 1 ? "waits" : "wait"} until this one is finished.`
      : inbox?.[number] ? "None waits for this one." : "";
  return { ...(kept.length ? { kept: starting(`${listed(kept)}.`) } : {}), ...(others ? { others } : {}) };
}

// What came of a finished task: the title of its pull request, or what its agent
// said last of the work, and the pull request itself (task-conversation-screen
// FR-085). gwt's own record of the merge says which one it was; GitHub's page of
// it stands beside the one of the issue.
function resultOf(number, sessions, works, item, landed) {
  const rows = [...sessions.map(({ id }) => workOf(id, works).row), ...works.filter(work => work.linked_issue_numbers?.includes(number))].filter(Boolean);
  const pr = landed?.pr_number ?? rows.find(row => row.pr_number)?.pr_number ?? null;
  const row = pr ? rows.find(row => row.pr_number === pr) : rows[0], page = /^(https:\/\/[^\s?#]+)\/issues\/\d+$/.exec(item?.issue?.url ?? "")?.[1];
  const url = /^https:\/\//.test(row?.pr_url ?? "") ? row.pr_url : page ? `${page}/pull/${pr}` : "";
  // The words of the issue itself stand above already.
  const purpose = text(row?.work_summary), words = purpose && purpose !== text(item?.issue?.title) ? purpose : said(row?.progress_summary);
  return words || pr ? { text: words, pr: pr ? { number: pr, url } : null } : null;
}

// What its agents decided without asking (FR-086). A pull request that does not
// say it is not one without such decisions.
const NOT_LISTED_HERE = {
  listed: "It decided some things without asking you. They are in its pull request.",
  unsaid: "It did not say whether it decided anything without asking you.",
};
export function decidedOf(own) {
  const items = (own?.items || []).map((item, index) => ({ id: `${item.entry_id}:${index}`, text: item.text }));
  const note = items.length ? "" : NOT_LISTED_HERE[own?.pull_request] ?? "";
  return items.length || note ? { items, note } : null;
}

// A task gwt does not start again by itself: why, after how many tries, and
// whether putting it back is what it needs (scheduler FR-014, FR-068).
function heldOf(status, number, item, begun) {
  const { tries, reason } = givenUp(item.error_message), canRetry = !waitsForAnswer(status, number);
  return { held: true, stopped: begun, reason: reason || "gwt recorded no reason.",
    detail: [tries > 0 && `gwt tried it ${tries === 1 ? "once" : `${tries} times`} and does not try again by itself.`,
      canRetry ? "Putting it back starts the count of tries again." : "It goes on once its question is answered."].filter(Boolean).join(" "),
    automatic: false, canRetry };
}

// Once the pane of a start is closed, only its reason says that Docker was it.
const failedAtDocker = reason => /(^|[^\w/.-])docker(-compose)?(?![\w/-])/i.test(reason);

// Every counted try that failed, the first one first, with the agent that worked
// on it then (task-conversation-screen FR-080). One try alone is the reason
// that already stands above.
function triesOf(automatic, history) {
  const tries = automatic?.tries || [];
  if (tries.length < 2) return {};
  const before = tries.map(item => Date.parse(item.failed_at) || 0);
  return { tries: tries.map((item, index) => {
    const who = history.find(({ at }) => at && at <= before[index] && !(index && at <= before[index - 1]));
    return { number: item.number, at: clockTime(item.failed_at), name: who?.name ?? "", reason: text(item.reason) || "gwt recorded no reason." };
  }) };
}
// Where a queued task stands: its turn, and the tasks next to it. The queue
// keeps numbers alone, so a name comes from the task's own row.
function placeOf(position, inbox, queue) {
  const from = Math.max(0, Math.min(position - 2, queue.length - 3));
  return { title: position === 1 ? "Next to start" : `${position} in line to start`, position, length: queue.length,
    near: queue.length < 2 ? [] : queue.slice(from, from + 3).map(({ number }, index) =>
      ({ number, title: text(inbox?.[number]?.issue?.title), position: from + index + 1, current: from + index + 1 === position })) };
}
const NEXT = [{ text: "It starts as soon as a place is free.", help: null }];
const IN_LINE = [{ text: "It starts once the tasks before it have started and a place is free.", help: null }];
const DRAINS = { text: "The project is stopping. Agents finish their work, and nothing new starts.", help: null };
// The person took it out here a moment ago, and can put it back.
export const OUT_OF_QUEUE = { place: { title: "Not in the queue", position: 0, length: 0, near: [] },
  waits: [{ text: "The PM decides when it joins the queue. If it is urgent, add it here.", help: null }] };

// An agent that was started by hand belongs to no issue; `loneWindow` names its
// window, and that agent is the whole task.
export function taskOf(number, { projectKey, title = "", loneWindow = null, catalog, activity, roster, telemetry, inbox, works = [], themeOf = () => null, finishedOf = () => false, finishedTaskOf = () => null, standingOf = () => standingView(null), toolName, status }) {
  const automatic = issueRecord(status, number);
  const item = inbox?.[number];
  const finished = !loneWindow && (["merged", "released"].includes(item?.state) || item?.issue?.state === "closed" || finishedOf(number));
  const standing = loneWindow ? null : standingOf(number, finished);
  const waitReason = waitingNow(standing) ? standing.reason : "";
  const windows = (catalog.appState.tabs || []).filter(tab => tab.project_key === projectKey);
  const launches = new Map(windows.flatMap(tab => tab.workspace?.launches || []).map(launch => [launch.window_id, launch]));
  const left = new Map(windows.flatMap(tab => tab.workspace?.not_resumed || []).map(view => [view.session_id, view]));
  const members = roster?.members || [];
  // The activity of another project says nothing about this one.
  const live = activity.snapshot && activity.snapshot.project_key !== projectKey ? [] : activity.agents || [];
  const recordOf = id => {
    for (const member of members) {
      const record = (member.history || []).find(item => item.session_id === id);
      if (record || member.assignment?.session_id === id) return { member, record };
    }
    return {};
  };
  const open = windows.flatMap(tab => tab.workspace?.windows || []).flatMap(window => {
    const agent = live.find(item => item.window_id === window.id && (!window.session_id || item.session_id === window.session_id));
    if (window.is_pm || window.preset === "shell") return [];
    if (loneWindow ? window.id !== loneWindow : (agent?.issue_number ?? window.linked_issue_number) !== number) return [];
    const status = catalog.runtimeStates?.[window.id] ?? window.status, running = RUNNING.has(status), sessionId = window.session_id ?? agent?.session_id;
    const { member, record } = recordOf(sessionId), launch = launches.get(window.id) ?? null;
    const review = agent ? Boolean(agent.review_dispatch) : record?.role === "review", check = checkOf(agent?.verification);
    // One that ended, or waits for its limit, does nothing now.
    // Only gwt masks tool failures. Until its reason arrives, show just the heading.
    const detail = status === "waiting" ? catalog.waitingDetails?.[window.id] : catalog.haltDetails?.[window.id];
    const heading = text(detail).match(/^(?:Provider API error|Turn stopped)/)?.[0];
    const waiting = heading ? waitReason || heading : detail || waitReason;
    const halted = heading ? (standing?.group === "error" && standing.reason) || heading : detail;
    const limited = status === "waiting" && Boolean(waitInWords(waiting));
    return [{ launch, running, startedAt: Number(window.runtime_started_at_ms) || 0, session: sessionId && {
      id: sessionId, windowId: window.id, ...toolOf(window.agent_id, review, toolName), running, state: running && launch ? "starting" : status, stateLabel: running && launch ? "Starting" : AGENT_STATES[status] ?? "Unknown",
      reason: (!running && notResumed(left.get(sessionId))) || (status === "waiting" ? inWords(waiting)
        // One that ended does not go on when its limit resets.
        : waitInWords(halted) ? "" : text(halted)),
      // gwt says until when, so the tool's own words for it add nothing.
      limitTold: limited && /usage limit reached \u2014 resumes after /.test(waiting),
      unheard: running ? unheardView(catalog.startDetails?.[window.id]) : null,
      standsIn: running && !launch ? standInOf(telemetry?.by_window?.[window.id]) : null,
      unwatched: running && !launch ? unwatchedOf(sessionId, works) : null,
      launch: launch && { stage: launch.stage, failure: launch.failure ?? null },
      worked: running ? null : workedOf(sessionId, record, telemetry?.by_window?.[window.id]?.started_at, works),
      review, commits: telemetry?.by_window?.[window.id]?.ahead_of_base ?? null,
      facts: factsOf({ measured: telemetry?.by_window?.[window.id], record, member, branch: window.branch, sessionId, check: check.fact }),
      open: openOf(sessionId, works, review ? null : automatic, check.open), progress: [...WAITS_FOR_CHECK.has(agent?.verification?.state) ? [["Checks", check.open]] : [], ...(running && !limited ? progressOf(sessionId, works) : [])],
    } }];
  });
  const here = open.map(item => item.session).filter(Boolean), working = here.filter(session => session.running);
  // Everyone who worked on it before, the last one first, whether its window is
  // still open or not. The same number in another repository is another task.
  const past = loneWindow ? [] : here.filter(session => !session.running).concat(members.flatMap(member => (member.history || [])
    .filter(record => record.issue_number === number && !record.other_repository).map(record => ({ member, record })))
    .map(({ member, record }) => ({ id: record.session_id, windowId: null, ...toolOf(record.provider, record.role === "review", toolName), running: false, state: "stopped", stateLabel: "Stopped",
      reason: "", launch: null, worked: workedOf(record.session_id, record, undefined, works), facts: factsOf({ record, member, sessionId: record.session_id, startedAt: record.started_at }) })))
    .filter(({ id }, index, all) => !working.some(session => session.id === id) && all.findIndex(session => session.id === id) === index)
    .sort((left, right) => right.worked.at - left.worked.at);
  // With nobody at work, the last one who was: its conversation can go on. Who
  // only checked the work stands behind those who did it.
  const ended = past.filter(({ windowId }) => windowId);
  const sessions = working.length ? working : loneWindow ? here : ended.length ? [...ended.filter(({ review }) => !review), ...ended.filter(({ review }) => review)] : past.slice(0, 1);
  const earlier = past.filter(({ id }) => !sessions.some(session => session.id === id));
  const history = members.flatMap(member => (member.history || []).filter(record => !loneWindow && record.issue_number === number && record.role !== "review"))
    .map(record => ({ at: Date.parse(record.started_at) || 0, name: toolOf(record.provider, false, toolName).name })).sort((left, right) => right.at - left.at);
  // Keep failed launches in history without offering a retry during a live wait.
  const showFailure = !waitingNow(standing);
  const refused = showFailure && open.filter(entry => entry.launch?.failure)
    // The try that failed last: panes stand in the order they were opened.
    .reduce((last, entry) => (last && last.startedAt > entry.startedAt ? last : entry), null);
  const failed = showFailure && FAILED.has(item?.state) && item.issue?.state !== "closed";
  const failure = failed || refused ? {
    stopped: item?.state === "agent_failed",
    reason: text(item?.error_message) || text(refused?.launch.failure) || "gwt recorded no reason.",
    // It waits outside the queue until it is put back.
    automatic: false, canRetry: failed, ...triesOf(automatic, history), ...aroundOf(number, sessions, works, inbox, status),
    // It never got past its container, so this computer itself may still do.
    ...(number && item?.state !== "agent_failed" && (refused ? refused.launch.stage?.startsWith("docker_") : failedAtDocker(text(item?.error_message))) ? { inDocker: true } : {}),
  } : null;
  // gwt gave it up, and only a person or the Project Manager starts it again.
  // A task that was started again after a stop says no more of it.
  const atWork = sessions.some(session => session.running), recorded = stopOf(status, number);
  const again = recorded?.state === "stopped" && open.some(item => item.running && item.startedAt > recorded.at);
  const stop = again ? null : recorded, unclosed = item?.issue?.state !== "closed";
  const held = showFailure && !failure && item?.state === "needs_human" && unclosed && stop?.state !== "stopped"
    ? { ...heldOf(status, number, item, sessions.length > 0), ...triesOf(automatic, history), ...aroundOf(number, sessions, works, inbox, status) } : null;
  // Nobody works on it yet, and this is what it waits for.
  const queue = status?.terminal_queue || [], position = queue.findIndex(entry => entry.number === number) + 1;
  const place = position && unclosed && !atWork && !failure && !held && stop?.state !== "stopped" ? placeOf(position, inbox, queue) : null;
  let waits = unclosed && !atWork ? startWaitsOf(item).map(wait => ({ text: startWaitLabel(wait), help: startWaitHelp(wait) })) : [];
  if (place && status.drain) waits = [DRAINS, ...waits];
  if (place && !waits.length) waits = position === 1 ? NEXT : IN_LINE;
  const busy = sessions.some(session => BUSY.has(session.state));
  if (loneWindow) return { key: `${projectKey}:${loneWindow}`, number: null, title: text(title) || "One-off task", sessions, earlier, past, failure, stuck: busy || failure ? null : agentStuck(sessions, works), together: [], theme: null, question: null, notes: [] };
  // A stop, a failure and a task that was given up say so themselves.
  const stuck = standing.group !== "stopped" || standing.halted || standing.paused || failure || held || stop ? null : stuckView(standing);
  return { key: `${projectKey}:${number}`, number, title: text(title) || text(item?.issue?.title) || `Issue #${number}`, sessions, earlier, past, failure: failure ?? held, waits, stuck, together: unclosed ? sharedAgentOf(number, inbox) : [],
    theme: themeOf(number) ?? null, finished, over: finished && !busy, finishedAt: finished ? clockTime(finishedTaskOf(number)?.landed_at) : "", result: finished && !busy ? resultOf(number, sessions, works, item, finishedTaskOf(number)) : null, position, place, ownChecks: item?.own_checks > 0, stop, standing,
    question: null, notes: [] };
}

// What agents and the Project Manager put on record about this task, one line
// each with its replies. Reports of ordinary progress stay out: the agents'
// own words already say it.
// The decision that waits for the person, in the words the queue has for it.
export const questionFrom = queued => {
  const item = decisionItemFromQueue(queued);
  return { ...cardOf({ id: item.id, issue: null, item, status: null, error: null }), busy: false };
};

const NOTED = { decision: "decision", handoff: "handover", question: "question", blocked: "blocked", impact: "finding" };

// A post that GitHub does not hold yet, while the Board is shared there
// (board-remote-discussion-sync FR-013).
const UNSENT = { held: "Goes to GitHub once it is settled", queued: "Not on GitHub yet", unconfirmed: "Not on GitHub yet", failed: "GitHub did not take it" };

// What an agent concluded, and whether another one looked and agrees
// (multi-agent-discussion-mode FR-061).
const CONCLUDED = { agreed: "agreed", alone: "one_agent", disputed: "disputed", replaced: "replaced" };
const confirmation = ({ state, agreed, differed, open_points: open }) => [
  agreed.length ? `Checked by ${agreed.join(", ")}` : state === "alone" ? "No other agent has confirmed it" : "",
  differed.length ? `${differed.join(", ")} found otherwise` : "", ...(open.length ? [`Still open: ${open.join("; ")}`] : []),
].filter(Boolean);

export function notesOf(number, entries, { disagreements = [], conclusions = [], unsent = [] } = {}) {
  const waiting = new Map(unsent.map(post => [post.entry_id, post.error === "other_repository" ? "Kept here: written for another repository" : UNSENT[post.state]]));
  const owned = entry => (entry.related_owners || []).some(owner => String(owner).trim().replace(/^#/, "") === String(number));
  const byId = new Map(entries.map(entry => [entry.id, entry]));
  const rootOf = entry => {
    const seen = new Set();
    while (byId.has(entry.parent_id) && !seen.has(entry.id)) { seen.add(entry.id); entry = byId.get(entry.parent_id); }
    return entry;
  };
  // A thread in which any post names the task is shown whole.
  const about = new Set(entries.filter(owned).map(entry => rootOf(entry).id));
  const threads = new Map();
  // Agents that disagree: still open, or open and with nothing new to say.
  const opened = new Map(entries.filter(entry => entry.discussion?.type === "open_disagreement").map(entry => [rootOf(entry).id, "settled"]));
  for (const { entry_id: id, stalled } of disagreements) if (byId.has(id)) opened.set(rootOf(byId.get(id)).id, stalled ? "stalled" : "disagreement");
  const concluded = new Map(conclusions.filter(it => byId.has(it.entry_id)).map(it => [rootOf(byId.get(it.entry_id)).id, it]));
  for (const entry of entries) {
    const root = rootOf(entry);
    if ((concluded.has(root.id) || NOTED[root.kind] || opened.has(root.id)) && about.has(root.id)) threads.set(root.id, [...(threads.get(root.id) || []), entry]);
  }
  // Closing a question is a post of its own, on the thread or beside it, and
  // says how it ended: resolved, escalated or withdrawn.
  const closed = new Map(entries.filter(entry => entry.discussion?.question_id).map(entry => [entry.discussion.question_id, entry]));
  const said = entry => ({ author: text(entry.origin_agent_name) || text(entry.author) || "gwt", at: entry.created_at, text: entry.body ?? "", text_tree: entry.body_tree, ...(waiting.get(entry.id) && { unsent: waiting.get(entry.id) }) });
  return [...threads].map(([id, posts]) => {
    const root = byId.get(id), end = closed.get(id);
    const replies = posts.filter(entry => entry.id !== id);
    if (end && !replies.includes(end)) replies.push(end);
    replies.sort((left, right) => Date.parse(left.created_at) - Date.parse(right.created_at));
    // A disagreement that nobody ended is said first.
    const unsettled = opened.get(id) !== "settled" ? opened.get(id) : null, conclusion = concluded.get(id);
    return { id, kind: unsettled ?? (conclusion && CONCLUDED[conclusion.state]) ?? opened.get(id) ?? (end ? end.discussion.ending : NOTED[root.kind]), title: text(root.title), ...said(root), checks: conclusion ? confirmation(conclusion) : [], replies: replies.map(said) };
  });
}
