import { clockOf, dateAndClock, formatClockTime } from "./time-format.js";
import { say, said } from "./say.js";
const text = value => typeof value === "string" ? value.trim() : "";

// "14:30", or with the date when it is another day; "" when it is not a time.
export function clockTime(value) {
  if (!value) return "";
  return new Date(value).toDateString() === new Date().toDateString() ? clockOf(value) : dateAndClock(value);
}

// An agent whose tool runs but never said that it started (session-start
// FR-010): what gwt saw, in words, and what can be done about it.
const UNHEARD = "SessionStart readiness pending:";
export function unheardView(detail) {
  const seen = text(detail);
  if (!seen.startsWith(UNHEARD)) return null;
  if (seen.includes("may not have discovered its SessionStart hook")) return { cause: "settings",
    reason: say`The settings with which it reports to gwt are missing from its folder. Stop it and start it again: gwt writes them anew.` };
  if (seen.includes("contention observed: yes")) return { cause: "busy",
    reason: say`gwt is still busy with this project's records, so the report may only be late. It goes on by itself once it arrives.` };
  return { cause: "unknown",
    reason: say`It may wait for you in its terminal, for example to sign in or to trust the folder. If nothing is asked there, stop it and start it again.` };
}

// Every gate that keeps a queued issue from starting, one sentence each and in
// the order they arrive, with when a gate lifts by itself (scheduler FR-072).
//
// A list of tools that cannot be read stops every task, and its cause and the
// way out stand only in the detail (`unavailable_tools_reason`).
const UNREAD_TOOLS = /gwt cannot read its list of tools and accounts, .*? with an empty list/s;
const unreadTools = wait => (wait?.code === "member_unavailable" ? text(wait.detail).match(UNREAD_TOOLS)?.[0] : null);
export function startWaitLabel(wait) {
  if (!wait?.message) return "";
  const unread = unreadTools(wait);
  if (unread) return said(`${unread}.`);
  const { text: at, title: known } = formatClockTime(wait.until);
  return known ? say`${said(wait.message)} Next try: ${at}.` : said(wait.message);
}
export const startWaitsOf = item => (Array.isArray(item?.start_waits) ? item.start_waits : []).filter(wait => wait?.message);

// What a person can do about a reason, as an operation or a screen that exists
// (task-conversation-screen FR-069, issue-window-sole-work-surface FR-078).
// Nothing for one that lifts by itself. `here` is what the task's Issue does in
// its own place instead of going to another screen.
const ask = (label, request = "") => ({ kind: "ask", label, request });
const go = (to, label) => ({ kind: "go", to, label });
const START_WAIT_HELP = {
  criteria_missing: ask(say`Ask the PM to write it`, say`Please write what counts as done for this task.`),
  not_ready: ask(say`Ask the PM about this`), groups_issues: ask(say`Ask the PM about this`), unassigned: ask(say`Ask the PM about this`),
  first_order: go("needs", say`Open Needs you`), source_review: go("needs", say`Open Needs you`),
  auto_start_stopped: { ...go("tasks", say`Turn it on in Tasks`), here: { run: true } }, queued_under_other_name: go("tasks", say`Open Tasks`),
  settings_missing: go("accounts", say`Open Tools and accounts`), tool_sign_in: go("accounts", say`Open Tools and accounts`),
  usage_limit: go("accounts", say`Open Tools and accounts`), member_unavailable: go("accounts", say`Open Tools and accounts`),
  github_sign_in: go("github", say`Sign in to GitHub`), slots_full: go("limit", say`Change Tasks at once`),
};
export function startWaitHelp({ code, link, detail, blocked_by: numbers = [] }) {
  // No screen here can repair the file.
  if (unreadTools({ code, detail })) return null;
  if (code === "branch_protection") return link ? { kind: "link", label: say`Open the branch settings on GitHub`, href: link } : null;
  if (code === "pull_request_open") return link ? { kind: "link", label: say`Open the pull request`, href: link } : null;
  if (["dependency", "bundled_with"].includes(code)) return numbers.length === 1 ? { kind: "task", label: say`Open #${numbers[0]}`, number: numbers[0] } : null;
  // The gate names the computer whose queue holds the task.
  if (code === "queued_under_other_name" && text(detail)) return { ...START_WAIT_HELP[code],
    here: { label: say`Move that queue to this computer`, message: { kind: "issue_monitor_queue_adopt", terminal: detail } } };
  return Object.hasOwn(START_WAIT_HELP, code ?? "") ? START_WAIT_HELP[code] : null;
}

// What a stuck task waits for (work-item-model-unification FR-015): the kind in
// words, and the reason beside it. A kind this page does not know, and a post
// from before agents named one, keep the reason alone.
const STUCK_KINDS = { dependency: say`Waits for another task`, decision: say`Waits for a decision`, information: say`Waits for information`,
  environment: say`Waits for a tool, access or a release`, conflict: say`Waits for other work`, external: say`Waits for someone outside the project` };
export function stuckView(stuck) {
  const kind = Object.hasOwn(STUCK_KINDS, stuck?.kind ?? "") ? stuck.kind : null, reason = said(text(stuck?.reason));
  return kind || reason ? { kind, label: kind ? STUCK_KINDS[kind] : "", reason } : null;
}

// How the review of a task stands, as the scheduler writes it, in words for a
// person. Any other text stays as it is.
export function reviewInWords(message) {
  const written = text(message), own = /^independent review for PR #(\d+) (?:at \S+ )?(.*)$/s.exec(written);
  if (!own) return said(written);
  const pr = own[1], at = value => clockTime(value) || value;
  const later = /^is backing off until (\S+) \(attempt (\d+)\/(\d+) failed: (.*)\)$/s.exec(own[2]);
  if (later) return say`The review of pull request #${pr} is tried again at ${at(later[1])}. Try ${later[2]} of ${later[3]} failed: ${said(later[4])}`;
  const held = /^waits to start, next try at (\S+): (.*)$/s.exec(own[2]);
  if (held) return say`The review of pull request #${pr} waits to start and is tried again at ${at(held[1])}: ${said(held[2])}`;
  if (/^returned a FAIL verdict /.test(own[2])) return say`The review of pull request #${pr} asked for changes. It is reviewed again once the pull request changes.`;
  const over = /^failed (\d+)\/\d+ times \(last error: (.*)\); dispatch stops /s.exec(own[2]);
  return over ? say`The review of pull request #${pr} failed ${over[1]} times, the last one with: ${said(over[2])}. The Project Manager looks at it.` : said(written);
}

// Why gwt gave a task up, without the scheduler's own wording around the cause,
// and after how many tries when it ran out of them. A cause that gwt sent stays
// as it came: a report about gwt carries it too, and a screen puts it into words.
export function givenUp(message) {
  const written = text(message);
  const spent = /^(?:autonomous (?:launch )?|window creation )?attempts exhausted \((\d+)\/\d+\)(?: with an unchanging failure)?:\s*(.*)$/is.exec(written);
  if (spent) return { tries: Number(spent[1]), reason: spent[2].replace(/\.? After checking host load, retry with issue\.monitor\.requeue\.$/, ".").trim() };
  const closed = /^closed without completing \((\d+)\/\d+ attempts used\)$/i.exec(written);
  if (closed) return { tries: Number(closed[1]), reason: "Its window closed before the work was finished." };
  return { tries: 0, reason: written.replace(/^stopped: /, "") };
}

// A task that waits for an answer goes on with the answer, not by being put
// back: the question, or the change it asks to approve, would stay open.
export function waitsForAnswer(status, number) {
  const record = (status?.autonomous_issues || []).find(item => item?.issue_number === number);
  return Boolean(record?.pending_question) || record?.needs_human_kind === "destructive_change_approval";
}

// What a finished PR still waits for, in words where the scheduler's own do not
// say who has to act (pr-management FR-006).
const HOLDS = {
  "review: changes requested on GitHub": say`a reviewer, who asked for changes on GitHub`,
  "checking: GitHub has not said whether the PR can merge": say`GitHub, which is still checking whether it can be merged`,
  "approval: required on GitHub": say`an approval on GitHub; it merges by itself after that`,
};
const holdText = reason => text(reason).split("; ").map(part => HOLDS[part] ?? said(part)).join("; ");

// What automatic work recorded about one issue: how often it was tried, and
// what keeps its finished work from being merged.
// Every other task that shares one agent with this one, whichever of them
// holds the agent (task-conversation-screen FR-082).
export function sharedAgentOf(number, inbox) {
  const lead = inbox?.[number]?.dependency?.bundled_with ?? number;
  const members = Object.entries(inbox || {}).filter(([, item]) => item?.dependency?.bundled_with === lead).map(([member]) => Number(member));
  return members.length ? [lead, ...members].filter(other => other !== number) : [];
}

export function issueRecord(status, number) {
  const record = (status?.autonomous_issues || []).find(item => item?.issue_number === number);
  if (!record) return null;
  const hold = record.gate_hold, since = clockTime(hold?.since);
  return { attempts: Number.isInteger(record.attempts) ? record.attempts : 0, ...(record.tries?.length ? { tries: record.tries } : {}),
    gate: text(hold?.reason) && (since ? say`${holdText(hold.reason)} (since ${since})` : holdText(hold.reason)),
    review: (record.review_failure?.findings || []).map(text).filter(Boolean).join("; ")
      || (record.review_failure?.criteria?.length ? say`${record.review_failure.criteria.length} criteria not met` : "") || said(text(record.review_dispatch_hold?.reason)) };
}
