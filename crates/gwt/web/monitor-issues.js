const text = value => typeof value === "string" ? value.trim() : "";

// "14:30", or with the date when it is another day; "" when it is not a time.
export function clockTime(value) {
  const at = new Date(Date.parse(value));
  if (!value || Number.isNaN(at.getTime())) return "";
  const pad = part => String(part).padStart(2, "0");
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
  return at.toDateString() === new Date().toDateString() ? time
    : `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${time}`;
}

// An agent whose tool runs but never said that it started (session-start
// FR-010): what gwt saw, in words, and what can be done about it.
const UNHEARD = "SessionStart readiness pending:";
export function unheardView(detail) {
  const said = text(detail);
  if (!said.startsWith(UNHEARD)) return null;
  if (said.includes("may not have discovered its SessionStart hook")) return { cause: "settings",
    reason: "The settings with which it reports to gwt are missing from its folder. Stop it and start it again: gwt writes them anew." };
  if (said.includes("contention observed: yes")) return { cause: "busy",
    reason: "gwt is still busy with this project's records, so the report may only be late. It goes on by itself once it arrives." };
  return { cause: "unknown",
    reason: "It may wait for you in its terminal, for example to sign in or to trust the folder. If nothing is asked there, stop it and start it again." };
}

// Every gate that keeps a queued issue from starting, one sentence each and in
// the order they arrive, with when a gate lifts by itself (scheduler FR-072).
export function startWaitLabel(wait) {
  if (!wait?.message) return "";
  const until = new Date(wait.until || "");
  if (Number.isNaN(until.getTime())) return wait.message;
  const time = until.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  return `${wait.message} Next try: ${time}.`;
}
// What a person can do about a gate that does not lift by itself, and where.
// A gate without a way out here has none that gwt knows of.
const WAY_OUT = {
  criteria_missing: { kind: "ask", label: "Ask the PM to write it" },
  auto_start_stopped: { kind: "run" },
  first_order: { go: "decisions", label: "Answer in Needs you" },
  settings_missing: { go: "accounts", label: "Open Tools and accounts" },
  tool_sign_in: { go: "accounts", label: "Open Tools and accounts" },
  member_unavailable: { go: "accounts", label: "Open Tools and accounts" },
  usage_limit: { go: "accounts", label: "See the accounts" },
  github_sign_in: { go: "github", label: "Check the GitHub sign-in" },
  slots_full: { go: "limits", label: "Change how many work at once" },
};
export function startWaitHelp(wait) {
  if (wait.code === "branch_protection") return wait.link ? { kind: "link", label: "Open the branch settings on GitHub", href: wait.link } : null;
  // The gate names the computer whose queue holds the task.
  if (wait.code === "queued_under_other_name") return text(wait.detail)
    ? { go: "queue", label: "Move that queue to this computer", message: { kind: "issue_monitor_queue_adopt", terminal: wait.detail } } : null;
  return Object.hasOwn(WAY_OUT, wait.code ?? "") ? WAY_OUT[wait.code] : null;
}
export const startWaitsOf = item => (Array.isArray(item?.start_waits) ? item.start_waits : []).filter(wait => wait?.message);

// What a person can do about a reason, as an operation or a screen that exists
// (task-conversation-screen FR-069). Nothing for one that lifts by itself.
const ask = (label, request = "") => ({ kind: "ask", label, request });
const go = (to, label) => ({ kind: "go", to, label });
const START_WAIT_HELP = {
  criteria_missing: ask("Ask the PM to write it", "Please write what counts as done for this task."),
  not_ready: ask("Ask the PM about this"), groups_issues: ask("Ask the PM about this"), unassigned: ask("Ask the PM about this"),
  first_order: go("needs", "Open Needs you"), source_review: go("needs", "Open Needs you"),
  auto_start_stopped: go("tasks", "Turn it on in Tasks"), queued_under_other_name: go("tasks", "Open Tasks"),
  settings_missing: go("accounts", "Open Tools and accounts"), tool_sign_in: go("accounts", "Open Tools and accounts"),
  usage_limit: go("accounts", "Open Tools and accounts"), member_unavailable: go("accounts", "Open Tools and accounts"),
  github_sign_in: go("github", "Sign in to GitHub"), slots_full: go("limit", "Change how many run at once"),
};
export function startWaitHelp({ code, link, blocked_by: numbers = [] }) {
  if (code === "branch_protection") return link ? { kind: "link", label: "Open the branch settings on GitHub", href: link } : null;
  if (["dependency", "bundled_with"].includes(code)) return numbers.length === 1 ? { kind: "task", label: `Open #${numbers[0]}`, number: numbers[0] } : null;
  return Object.hasOwn(START_WAIT_HELP, code ?? "") ? START_WAIT_HELP[code] : null;
}

// What a stuck task waits for (work-item-model-unification FR-015): the kind in
// words, and the reason beside it. A kind this page does not know, and a post
// from before agents named one, keep the reason alone.
const STUCK_KINDS = { dependency: "Waits for another task", decision: "Waits for a decision", information: "Waits for information",
  environment: "Waits for a tool, access or a release", conflict: "Waits for other work", external: "Waits for someone outside the project" };
export function stuckView(stuck) {
  const kind = Object.hasOwn(STUCK_KINDS, stuck?.kind ?? "") ? stuck.kind : null, reason = text(stuck?.reason);
  return kind || reason ? { kind, label: kind ? STUCK_KINDS[kind] : "", reason } : null;
}

// Why gwt gave a task up, without the scheduler's own wording around the cause,
// and after how many tries when it ran out of them.
export function givenUp(message) {
  const said = text(message);
  const spent = /^(?:autonomous (?:launch )?|window creation )?attempts exhausted \((\d+)\/\d+\)(?: with an unchanging failure)?:\s*(.*)$/is.exec(said);
  if (spent) return { tries: Number(spent[1]), reason: spent[2].replace(/\.? After checking host load, retry with issue\.monitor\.requeue\.$/, ".").trim() };
  const closed = /^closed without completing \((\d+)\/\d+ attempts used\)$/i.exec(said);
  if (closed) return { tries: Number(closed[1]), reason: "Its window closed before the work was finished." };
  return { tries: 0, reason: said.replace(/^stopped: /, "") };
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
  "review: changes requested on GitHub": "a reviewer, who asked for changes on GitHub",
  "checking: GitHub has not said whether the PR can merge": "GitHub, which is still checking whether it can be merged",
};
const holdText = reason => text(reason).split("; ").map(part => HOLDS[part] ?? part).join("; ");

// What automatic work recorded about one issue: how often it was tried, and
// what keeps its finished work from being merged.
export function issueRecord(status, number) {
  const record = (status?.autonomous_issues || []).find(item => item?.issue_number === number);
  if (!record) return null;
  const hold = record.gate_hold, since = clockTime(hold?.since);
  return { attempts: Number.isInteger(record.attempts) ? record.attempts : 0,
    gate: text(hold?.reason) && `${holdText(hold.reason)}${since ? ` (since ${since})` : ""}`,
    review: (record.review_failure?.findings || []).map(text).filter(Boolean).join("; ")
      || (record.review_failure?.criteria?.length ? `${record.review_failure.criteria.length} criteria not met` : "") || text(record.review_dispatch_hold?.reason) };
}
