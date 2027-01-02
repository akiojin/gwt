import { knownToolName, reasoningName } from "./agent-avatar.js";
import { clockTime, givenUp, issueRecord, sharedAgentOf, startWaitHelp, startWaitLabel, startWaitsOf, stuckView, unheardView, waitsForAnswer } from "./monitor-issues.js";
import { cardOf } from "./needs-you.js";
import { decisionItemFromQueue } from "./pm-chat.js";
import { standingView, waitingNow } from "./task-standing.js";
import { waitInWords } from "./time-format.js";
import { locale, said, say } from "./say.js";

// One task as its screen needs it, from what the page already holds: the
// windows and agents of the project, the roster's records and the issue's own
// place in the queue. Nothing is requested, and what nobody recorded is left out.
export const AGENT_STATES = { starting: say`Starting`, running: say`Running`, waiting: say`Waiting`, idle: say`Idle`, ready: say`Idle`, stopped: say`Stopped`, exited: say`Stopped`,
  error: say`Error`, interrupted: say`Interrupted` };
const KINDS = { implementation: say`Implementation`, bug_fix: say`Bug fix`, design: say`Design`, verification: say`Verification` };
const RUNNING = new Set(["starting", "running", "waiting", "idle", "ready"]);
const LEVELS = { level_1: say`Level 1`, level_2: say`Level 2`, level_3: say`Level 3` };
// The states an issue stays in until someone puts it back into the queue.
const FAILED = new Set(["launch_failed", "agent_failed"]);

const text = value => typeof value === "string" ? value.trim() : "";
const inWords = detail => waitInWords(detail) || said(text(detail));
export const toolName = id => knownToolName(id) || text(id);
// Agents are told apart by the tool they run on, and a reviewer says so.
const toolOf = (id, review, nameOf) => {
  const tool = nameOf?.(id) || toolName(id);
  const name = tool || say`Agent`;
  return { tool: tool || say`This tool`, name: review ? say`${name} · Review` : name };
};
const commas = words => words.length ? words.reduce((before, word) => say`${before}, ${word}`) : "";

const compact = new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 });

// Tokens as one line. What nobody measured is left out.
export const tokensInWords = (input, cached, output) => [
  Number.isFinite(input) && say`${compact.format(input)} in`, Number.isFinite(cached) && say`${compact.format(cached)} cached`,
  Number.isFinite(output) && say`${compact.format(output)} out`].filter(Boolean).join(" · ");
const tokensOf = ({ input, cached, output }) => tokensInWords(input, cached, output);
// The fact that is looked up by its name, too.
const TOKENS = say`Tokens`;

// The task with what it used in all, as gwt read it from the conversations. A
// conversation nobody can measure is named, never counted as nothing.
export function withTokens(task, used) {
  if (!used) return task;
  const { tokens } = used, state = { reading: Boolean(used.requestId), error: used.error, facts: [] };
  if (!tokens) return { ...task, tokens: state };
  const measured = tokens.input + tokens.cached + tokens.output > 0;
  state.facts = [[TOKENS, measured ? tokensOf(tokens) : tokens.unknown > 0 ? say`Unknown` : say`None yet`],
    [say`Not all counted`, tokens.unknown > 0 && measured ? say`${tokens.unknown} of ${tokens.conversations} conversations used more than gwt can read.` : ""],
    [say`Read again##tokens`, !(tokens.restarts > 0) ? "" : tokens.restarts === 1 ? say`${compact.format(tokens.read_again)} to begin 1 more conversation`
      : say`${compact.format(tokens.read_again)} to begin ${tokens.restarts} more conversations`]]
    .filter(([, value]) => value);
  // An agent that ended has no measurement of its own any more.
  const withOwn = session => {
    const own = tokens.agents?.[session.id];
    if (!own || !session.facts || session.facts.some(([label]) => label === TOKENS)) return session;
    const sum = own.input + own.cached + own.output > 0 ? tokensOf(own) : "";
    const value = own.unknown ? sum ? say`${sum}, and more that is unknown` : say`Unknown` : sum;
    return value ? { ...session, facts: [...session.facts, [TOKENS, value]] } : session;
  };
  return { ...task, sessions: task.sessions.map(withOwn), tokens: state };
}

// When it last used tokens, from its measured minutes.
function activeOf(minutes) {
  if (!minutes?.some(Number.isFinite)) return "";
  const last = minutes.findLastIndex(value => value > 0), ago = minutes.length - 1 - last;
  return last < 0 ? say`No activity in the last ${minutes.length} minutes` : ago <= 1 ? say`Active now` : say`Active ${ago} minutes ago`;
}

// Its newest check: how it stands in a few words, and why it keeps the work
// open. The wait is told by its start, so nothing has to count along.
const TURNS = { worktree_claim: say`another check runs in the same folder`, cargo_target: say`another check or a clean-up uses the same build folder`,
  host_admission: say`every check slot of this computer is taken`, disk_space: say`this computer has too little free disk space for it` };
const CHECKED = { running: say`Running`, passed: say`Passed`, failed: say`Failed`, interrupted: say`Interrupted`, outdated: say`Out of date` };
// The agent looks busy or still, and only this says that it waits.
const WAITS_FOR_CHECK = new Set(["waiting", "deferred"]);
const howLong = seconds => seconds % 60 || seconds < 60 ? say`${seconds} seconds` : seconds === 60 ? say`1 minute` : say`${seconds / 60} minutes`;
const because = (what, why) => why ? say`${what}: ${why}.` : say`${what}.`;
function checkOf(check) {
  if (!check) return { fact: "", open: "" };
  const at = clockTime(check.since), began = clockTime(check.waiting_since), why = TURNS[check.wait_reason];
  const limit = Number.isFinite(check.limit_seconds) && check.limit_seconds > 0 ? howLong(check.limit_seconds) : "";
  if (check.state === "waiting") return { fact: began ? say`Waiting for its turn since ${began}` : say`Waiting for its turn`,
    open: [because(began ? say`Waits for its turn since ${began}` : say`Waits for its turn`, why), limit && say`It waits up to ${limit}.`].filter(Boolean).join(" ") };
  if (check.state === "deferred") return { fact: say`Its turn did not come`,
    open: `${because(limit && began ? say`Its turn did not come within ${limit}, waiting since ${began}` : limit ? say`Its turn did not come within ${limit}`
      : began ? say`Its turn did not come, waiting since ${began}` : say`Its turn did not come`, why)} ${say`It has to run again.`}` };
  const stands = CHECKED[check.state];
  return { fact: stands && at && check.state !== "running" ? say`${stands} at ${at}##time` : stands ?? "",
    open: { failed: at ? say`Failed at ${at}.` : say`Failed.`, interrupted: say`It was cut off before it ended, so it has to run again.`,
      outdated: say`The code changed while it ran, so it has to run again.` }[check.state] ?? "" };
}

// Why gwt did not bring an agent back when it was opened again.
export const notResumed = view => text(view?.message) && say`It did not go on when gwt was opened again. ${said(text(view.message))}`;

// Why gwt started it on its account. Only what the launch recorded is said.
const ACCOUNT_CHOICES = {
  asked: say`It was set for this agent, whatever the order of the accounts.`,
  conversation: say`The conversation belongs to this account.`,
  after_limit: say`The account before it reached its limit.`,
  only: say`It is the only account of this tool that gwt may use here.`,
  first: say`It comes first in the order of the accounts.`,
  turn: say`The accounts of this tool take turns, and it was the next one.`,
  room: say`The accounts before it had little left.`,
  most_left: say`No account that gwt may pick had much left, and this one had the most.`,
  next_usable: say`The account gwt would have picked could not be used.`,
};
const accountChoice = choice => ACCOUNT_CHOICES[choice] ?? "";

function factsOf({ measured = {}, record, member, branch, sessionId, startedAt, check }) {
  const tokens = tokensInWords(measured.input_tokens, measured.cache_tokens, measured.output_tokens);
  const at = [measured.branch ?? branch, measured.ahead_of_base > 0 && say`${measured.ahead_of_base} ahead of ${measured.base_branch}`].filter(Boolean).join(" · ");
  // A model that stands in is named with the one that was asked for.
  const model = measured.substituted_for ? say`${measured.model || say`Tool default`} (instead of ${measured.substituted_for})` : measured.model ?? record?.model ?? member?.model;
  return [[say`Kind`, KINDS[measured.kind]], [say`Level`, LEVELS[measured.level]], [say`Reasoning`, reasoningName(measured.reasoning ?? record?.reasoning)],
    [say`Model`, model], [say`Tool and account`, measured.environment ?? record?.environment],
    [say`Why this account`, accountChoice(measured.account_choice ?? record?.account_choice)],
    [say`Context left`, Number.isFinite(measured.context_remaining_percent) ? `${measured.context_remaining_percent}%` : ""],
    [say`Branch`, at], [say`Verification`, check || measured.verification], [say`Activity`, activeOf(measured.tokens_per_minute)],
    [TOKENS, tokens], [say`Last action`, lastActionOf(measured.last_action)], [say`Started`, clockTime(measured.started_at ?? startedAt)],
    [say`Session`, sessionId]].filter(([, value]) => value);
}

// How a task runs, and who decided it: "How it runs" of its details. Only the
// Project Manager changes it, so nothing here is a control.
const DECIDERS = { pm: say`The PM decided it`, person: say`You decided it` };
export function howItRuns(work, { open = false, agents = [], toolName, formatTime = value => ({ text: value }) } = {}) {
  if (!work || !(open || work.decided_by)) return null;
  const at = work.decided_at ? ` ${formatTime(work.decided_at).text}` : "";
  const decided = `${DECIDERS[work.decided_by] ?? say`It was decided`}${at && ` · ${at.trim()}`}`;
  const tool = work.tool && (toolName?.(work.tool) || work.tool);
  const running = agents.filter(agent => agent.account);
  return [
    { id: "kind", title: say`Kind`, value: KINDS[work.kind] ?? say`Not decided`, note: work.kind ? "" : say`The PM decides it before the task starts.` },
    { id: "level", title: say`Level`, value: LEVELS[work.level] ?? say`Not decided`,
      note: work.level_decided ? decided : say`The first level of this kind of task. The PM raises it when the work is returned.` },
    { id: "reasoning", title: say`Reasoning`, value: reasoningName(work.reasoning),
      note: work.reasoning_decided ? decided : say`Decided by the kind of task.` },
    ...(running.length ? running.map(agent => ({ id: `account:${agent.id}`, title: running.length > 1 ? say`Account (${agent.name})` : say`Account`, value: agent.account, note: accountChoice(agent.choice), opens: "accounts" }))
      : open ? [{ id: "account", title: say`Account`, value: "", note: tool ? work.tool_reason ? say`The PM picked ${tool}. Reason: ${work.tool_reason}. At its limit, gwt uses another one.` : say`The PM picked ${tool}. At its limit, gwt uses another one.`
        : say`gwt picks a tool when the task starts, and the accounts of that tool take turns.` }] : []),
  ];
}

// Verification and hook states that need nobody's attention.
const QUIET_CHECKS = new Set(["", "fresh", "fresh_with_quarantine", "missing_record", "running", "not_evaluated"]);
const QUIET_HOOKS = new Set(["", "ready", "self_healed", "waiting_for_first_hook_event"]);
// gwt sends what the agent posted last and when, as "status · <time>".
function lastActionOf(value) {
  const [, kind, at] = /^(.*) · (\d{4}-\d\d-\d\dT\S+)$/.exec(text(value)) ?? [];
  return at ? say`${POSTED[kind] ?? plain(kind)} at ${clockTime(at)}##time` : value;
}
const POSTED = { request: say`Request`, status: say`Status`, next: say`Next##work`, claim: say`Claim`, impact: say`Impact`, question: say`Question`, blocked: say`Blocked`, handoff: say`Handoff`, decision: say`Decision` };
// The states and causes that gwt records for a piece of work. One that this
// page does not know shows its own name.
const RECORDED = {
  waiting: say`Waiting`, admission_waiting: say`Admission waiting`, interrupted: say`Interrupted`, deferred: say`Deferred`, wrong_session: say`Wrong session`, wrong_owner: say`Wrong owner`, wrong_generation: say`Wrong generation`,
  stale_fingerprint: say`Stale fingerprint`, failing: say`Failing`, unreadable: say`Unreadable`, unsupported_format: say`Unsupported format`, tampered: say`Tampered`,
  plan_not_covered: say`Plan not covered`, plan_changed: say`Plan changed`,
  stale: say`Stale`, host_unreachable: say`Host unreachable`, corrupt: say`Corrupt`, no_execution_control_record: say`No execution control record`,
  execution_control_unreadable: say`Execution control unreadable`, execution_control_integrity_failure: say`Execution control integrity failure`,
  current_session_not_authorized: say`Current session not authorized`, generation_ledger_missing: say`Generation ledger missing`, generation_ledger_unreadable: say`Generation ledger unreadable`,
  host_bridge_capability_missing: say`Host bridge capability missing`, host_bridge_capability_invalid: say`Host bridge capability invalid`,
  activated: say`Activated`, issue_update: say`Issue update`, implementation: say`Implementation`, verification: say`Verification`, pr: say`Pull request`,
  needs_attention: say`Needs attention`, degraded: say`Degraded`, inactive: say`Inactive`,
};
function plain(value) {
  const name = String(value || "").replaceAll("_", " ").trim();
  return RECORDED[value] ?? name.charAt(0).toUpperCase() + name.slice(1);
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
function ownWords(value) {
  const lines = String(value ?? "").split("\n").map(text).filter(Boolean);
  if (!lines.every(line => line.startsWith("- "))) return FILLED_IN.test(text(value)) ? "" : text(value);
  return lines.map(line => line.slice(2)).filter(line => !FILLED_IN.test(line)).at(-1) ?? "";
}
function progressOf(sessionId, works) {
  const { row } = workOf(sessionId, works);
  return [[say`Now`, ownWords(row?.progress_summary)], [say`Next##work`, ownWords(row?.next_action)]].filter(([, value]) => value);
}
// What it said it waits for. An agent that works again waits for nothing.
const BUSY = new Set(["starting", "running"]);
function agentStuck(sessions, works) {
  for (const { id } of sessions) {
    const { row, child } = workOf(id, works);
    const own = [child, row].flatMap(work => work?.agents || []).find(agent => agent.session_id === id && agent.stuck);
    if (own) return stuckView({ ...own.stuck, byAgent: true });
  }
  return null;
}
// What can be done about it, in the order gwt offers it. An operation without
// words here says nothing to a person.
const RECOVERIES = {
  "gwt-execute": say`The agent goes on with the task`, "execution.continue": say`The agent goes on with the task`, "execution.reopen": say`The agent goes on with the task`,
  "execution.adopt": say`The agent that works here now takes the task over`,
  "execution.repair": say`gwt repairs the record of this work`, "execution.rebind": say`gwt repairs the record of this work`,
  "verify.plan": say`The agent runs the checks again`, "verify.run": say`The agent runs the checks again`, relaunch: say`Start the task again`,
};
// The model that runs in place of the one gwt asked for. The tool changed it by
// itself and leaves no reason (task-conversation-screen FR-083).
const standInOf = measured => measured?.substituted_for ? { asked: measured.substituted_for, runs: measured.model || say`its own default` } : null;
// gwt's own watch over an agent does not work: it goes on unseen.
function unwatchedOf(sessionId, works) {
  const hooks = workOf(sessionId, works).row?.managed_hook_health;
  return hooks?.status === "degraded" ? { issues: (hooks.issues || []).map(text).filter(Boolean) } : null;
}
function openOf(sessionId, works, automatic, check) {
  const { row, child } = workOf(sessionId, works);
  const diagnosis = child?.execution_diagnosis || {}, hooks = row?.managed_hook_health;
  const broken = ["stale", "host_unreachable", "corrupt"].includes(diagnosis.binding_state);
  return [[say`Blocked by`, said(diagnosis.blocked_reason)], [say`Missing check`, said(diagnosis.missing_verification)], [say`Checks`, check],
    [say`Verification state`, !QUIET_CHECKS.has(String(diagnosis.verification_state || "")) && plain(diagnosis.verification_state)],
    [say`Work record`, broken && [plain(diagnosis.binding_state), plain(diagnosis.binding_cause)].filter(Boolean).join(": ")],
    [say`Merge waits for`, automatic?.gate], [say`Review`, automatic?.review],
    [say`Repair`, diagnosis.repair?.outcome && plain(diagnosis.repair.outcome)],
    [say`Still open`, commas((diagnosis.open_obligations || []).map(plain))],
    [say`Hooks`, !QUIET_HOOKS.has(String(hooks?.status || "")) && [plain(hooks.status), ...(hooks.issues || []).map(said)].filter(Boolean).join(": ")],
    [say`What fixes it`, diagnosis.blocked_reason || diagnosis.missing_verification || broken
      ? [...new Set((diagnosis.available_recoveries || []).map(name => RECOVERIES[name]).filter(Boolean))].reduce((before, step) => before ? say`${before}. ${step}` : step, "") : ""],
    [say`Tries`, automatic?.attempts > 1 && say`${automatic.attempts} automatic tries`]].filter(([, value]) => value);
}

// How far a stop of this task is, or who stopped it, when and why
// (issue-monitor-autonomous-mode FR-175, FR-176).
export function stopOf(status, number) {
  const stop = (status?.task_stops || []).find(item => item?.issue_number === number);
  if (!stop) return null;
  const at = clockTime(stop.at), reason = text(stop.reason), detail = said(text(stop.detail));
  if (stop.state === "saving") return { state: "saving", line: say`It saves its work first, then it stops.`, detail };
  if (stop.state === "not_saved") return { state: "not_saved", line: say`It did not save its work, so it still runs.`, detail };
  const by = stop.by === "person" ? at ? say`You stopped this task at ${at}.` : say`You stopped this task.`
    : stop.by === "project_manager" ? at ? say`The Project Manager stopped this task at ${at}.` : say`The Project Manager stopped this task.`
      : at ? say`This task was stopped at ${at}.` : say`This task was stopped.`;
  return { state: "stopped", at: Date.parse(stop.at), line: reason ? say`${by} “${reason}”` : by,
    detail: [stop.saved_commit && say`Its work is saved in ${stop.saved_commit.slice(0, 10)}.`, say`It does not start again by itself.`].filter(Boolean).join(" ") };
}

const listed = words => words.length < 2 ? words.join("") : say`${commas(words.slice(0, -1))} and ${words.at(-1)}`;

// What an ended try leaves, and which other tasks it holds up (FR-014). Each is
// said only when the page holds a record of it.
function aroundOf(number, sessions, works, inbox, status) {
  const row = sessions.map(({ id }) => workOf(id, works).row).find(Boolean)
    ?? works.find(work => number !== null && work.linked_issue_numbers?.includes(number));
  const branch = text(row?.branch), folder = text(row?.worktree_path);
  // Each as it begins the sentence, and as it stands further on in it.
  const kept = [branch && [say`The branch ${branch}`, say`the branch ${branch}`], folder && [say`Its folder`, say`its folder`],
    row?.pr_number && [`PR #${row.pr_number}`, `PR #${row.pr_number}`], sessions.length > 0 && [say`The conversation`, say`the conversation`]].filter(Boolean)
    .map(([first, later], index) => index ? later : first);
  const inLine = blocked => listed(blocked.slice(0, 3).map(issue => `#${issue}`).concat(blocked.length > 3 ? say`${blocked.length - 3} more` : []));
  const waiting = number === null ? [] : Object.entries(inbox || {}).filter(([, item]) => item?.issue?.state !== "closed"
    && item?.dependency?.blocked_by?.some(blocker => blocker.number === number)).map(([key]) => Number(key)).sort((a, b) => a - b);
  const others = status?.agent_blackout ? say`No agent can start now, so they wait too.`
    : waiting.length ? waiting.length === 1 ? say`${inLine(waiting)} waits until this one is finished.` : say`${inLine(waiting)} wait until this one is finished.`
      : inbox?.[number] ? say`None waits for this one.` : "";
  return { ...(kept.length ? { kept: say`${listed(kept)}.` } : {}), ...(others ? { others } : {}) };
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
  const purpose = text(row?.work_summary), words = purpose && purpose !== text(item?.issue?.title) ? purpose : ownWords(row?.progress_summary);
  return words || pr ? { text: words, pr: pr ? { number: pr, url } : null } : null;
}

// What its agents decided without asking (FR-086). A pull request that does not
// say it is not one without such decisions.
const NOT_LISTED_HERE = {
  listed: say`It decided some things without asking you. They are in its pull request.`,
  unsaid: say`It did not say whether it decided anything without asking you.`,
};
export function decidedOf(own) {
  const items = (own?.items || []).map((item, index) => ({ id: `${item.entry_id}:${index}`, text: item.text }));
  const note = items.length ? "" : NOT_LISTED_HERE[own?.pull_request] ?? "";
  return items.length || note ? { items, note } : null;
}

// A reason stays in English, for a report about gwt carries it too: the screen
// puts it into words.
const NO_REASON = "gwt recorded no reason.";

// A task gwt does not start again by itself: why, after how many tries, and
// whether putting it back is what it needs (scheduler FR-014, FR-068).
function heldOf(status, number, item, begun) {
  const { tries, reason } = givenUp(item.error_message), canRetry = !waitsForAnswer(status, number);
  return { held: true, stopped: begun, reason: reason || NO_REASON,
    detail: [tries === 1 ? say`gwt tried it once and does not try again by itself.` : tries > 0 && say`gwt tried it ${tries} times and does not try again by itself.`,
      canRetry ? say`Putting it back starts the count of tries again.` : say`It goes on once its question is answered.`].filter(Boolean).join(" "),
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
    return { number: item.number, at: clockTime(item.failed_at), name: who?.name ?? "", reason: text(item.reason) || NO_REASON };
  }) };
}
// Where a queued task stands: its turn, and the tasks next to it. The queue
// keeps numbers alone, so a name comes from the task's own row.
function placeOf(position, inbox, queue) {
  const from = Math.max(0, Math.min(position - 2, queue.length - 3));
  return { title: position === 1 ? say`Next to start` : say`${position} in line to start`, position, length: queue.length,
    near: queue.length < 2 ? [] : queue.slice(from, from + 3).map(({ number }, index) =>
      ({ number, title: text(inbox?.[number]?.issue?.title), position: from + index + 1, current: from + index + 1 === position })) };
}
const NEXT = [{ text: say`It starts as soon as a place is free.`, help: null }];
const IN_LINE = [{ text: say`It starts once the tasks before it have started and a place is free.`, help: null }];
const DRAINS = { text: say`The project is stopping. Agents finish their work, and nothing new starts.`, help: null };
// The person took it out here a moment ago, and can put it back.
export const OUT_OF_QUEUE = { place: { title: say`Not in the queue`, position: 0, length: 0, near: [] },
  waits: [{ text: say`The PM decides when it joins the queue. If it is urgent, add it here.`, help: null }] };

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
      id: sessionId, windowId: window.id, ...toolOf(window.agent_id, review, toolName), running, state: running && launch ? "starting" : status, stateLabel: running && launch ? say`Starting` : AGENT_STATES[status] ?? say`Unknown`,
      reason: (!running && notResumed(left.get(sessionId))) || (status === "waiting" ? inWords(waiting)
        // One that ended does not go on when its limit resets.
        : waitInWords(halted) ? "" : said(text(halted))),
      // gwt says until when, so the tool's own words for it add nothing.
      limitTold: limited && /usage limit reached \u2014 resumes after /.test(waiting),
      unheard: running ? unheardView(catalog.startDetails?.[window.id]) : null,
      standsIn: running && !launch ? standInOf(telemetry?.by_window?.[window.id]) : null,
      unwatched: running && !launch ? unwatchedOf(sessionId, works) : null,
      launch: launch && { stage: launch.stage, failure: launch.failure ?? null },
      review, commits: telemetry?.by_window?.[window.id]?.ahead_of_base ?? null,
      facts: factsOf({ measured: telemetry?.by_window?.[window.id], record, member, branch: window.branch, sessionId, check: check.fact }),
      open: openOf(sessionId, works, review ? null : automatic, check.open), progress: [...WAITS_FOR_CHECK.has(agent?.verification?.state) ? [[say`Checks`, check.open]] : [], ...(running && !limited ? progressOf(sessionId, works) : [])],
    } }];
  });
  let sessions = open.map(item => item.session).filter(Boolean);
  if (sessions.some(session => session.running)) sessions = sessions.filter(session => session.running);
  // Everyone who worked on it before, the last one first.
  let earlier = members.flatMap(member => (member.history || []).filter(record => !loneWindow && record.issue_number === number).map(record => ({ member, record })))
    .sort((left, right) => (Date.parse(right.record.started_at) || 0) - (Date.parse(left.record.started_at) || 0))
    .map(({ member, record }) => ({ id: record.session_id, windowId: null, ...toolOf(record.provider, record.role === "review", toolName), running: false, state: "stopped", stateLabel: say`Stopped`,
      reason: "", launch: null, facts: factsOf({ record, member, sessionId: record.session_id, startedAt: record.started_at }) }))
    .filter(({ id }, index, all) => all.findIndex(session => session.id === id) === index);
  // With nobody at work, the last one who was: its conversation can go on.
  if (!sessions.length) sessions = earlier.slice(0, 1);
  earlier = earlier.filter(({ id }) => !sessions.some(session => session.id === id));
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
    reason: text(item?.error_message) || text(refused?.launch.failure) || NO_REASON,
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
  if (loneWindow) return { key: `${projectKey}:${loneWindow}`, number: null, title: text(title) || say`One-off task`, sessions, earlier, failure, stuck: busy || failure ? null : agentStuck(sessions, works), together: [], theme: null, question: null, notes: [] };
  // A stop, a failure and a task that was given up say so themselves.
  const stuck = standing.group !== "stopped" || standing.halted || standing.paused || failure || held || stop ? null : stuckView(standing);
  return { key: `${projectKey}:${number}`, number, title: text(title) || text(item?.issue?.title) || say`Issue #${number}`, sessions, earlier, failure: failure ?? held, waits, stuck, together: unclosed ? sharedAgentOf(number, inbox) : [],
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
const UNSENT = { held: say`Goes to GitHub once it is settled`, queued: say`Not on GitHub yet`, unconfirmed: say`Not on GitHub yet`, failed: say`GitHub did not take it` };

// What an agent concluded, and whether another one looked and agrees
// (multi-agent-discussion-mode FR-061).
const CONCLUDED = { agreed: "agreed", alone: "one_agent", disputed: "disputed", replaced: "replaced" };
const confirmation = ({ state, agreed, differed, open_points: open }) => [
  agreed.length ? say`Checked by ${commas(agreed)}` : state === "alone" ? say`No other agent has confirmed it` : "",
  differed.length ? say`${commas(differed)} found otherwise` : "", ...(open.length ? [say`Still open: ${open.join("; ")}`] : []),
].filter(Boolean);

export function notesOf(number, entries, { disagreements = [], conclusions = [], unsent = [] } = {}) {
  const waiting = new Map(unsent.map(post => [post.entry_id, post.error === "other_repository" ? say`Kept here: written for another repository` : UNSENT[post.state]]));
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
  const postOf = entry => ({ author: text(entry.origin_agent_name) || text(entry.author) || "gwt", at: entry.created_at, text: entry.body ?? "", text_tree: entry.body_tree, ...(waiting.get(entry.id) && { unsent: waiting.get(entry.id) }) });
  return [...threads].map(([id, posts]) => {
    const root = byId.get(id), end = closed.get(id);
    const replies = posts.filter(entry => entry.id !== id);
    if (end && !replies.includes(end)) replies.push(end);
    replies.sort((left, right) => Date.parse(left.created_at) - Date.parse(right.created_at));
    // A disagreement that nobody ended is said first.
    const unsettled = opened.get(id) !== "settled" ? opened.get(id) : null, conclusion = concluded.get(id);
    return { id, kind: unsettled ?? (conclusion && CONCLUDED[conclusion.state]) ?? opened.get(id) ?? (end ? end.discussion.ending : NOTED[root.kind]), title: text(root.title), ...postOf(root), checks: conclusion ? confirmation(conclusion) : [], replies: replies.map(postOf) };
  });
}
