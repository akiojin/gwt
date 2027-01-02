import { test } from "node:test";
import assert from "node:assert/strict";
import { notesOf, taskOf, withTokens } from "../task-sessions.js";
import { standingView } from "../task-standing.js";

const window = (id, extra = {}) => ({ id, session_id: `s-${id}`, agent_id: "claude", agent_name: "Mika", preset: "agent", status: "running", linked_issue_number: 7, ...extra });
function sources({ windows = [], launches = [], agents, members = [], inbox = {}, status, runtimeStates = {}, haltDetails = {}, telemetry = {}, not_resumed = [] } = {}) {
  return { projectKey: "p", catalog: { appState: { tabs: [{ project_key: "p", workspace: { windows, launches, not_resumed } }, { project_key: "other", workspace: { windows: [window("x")] } }] }, runtimeStates, haltDetails, waitingDetails: {} },
    activity: { agents: agents ?? windows.map(item => ({ window_id: item.id, session_id: item.session_id, issue_number: 7 })), snapshot: { project_key: "p" } }, roster: { members }, inbox, telemetry, status };
}
const history = (id, started_at, extra = {}) => ({ session_id: id, issue_number: 7, provider: "codex", role: "implementation", started_at, ...extra });

test("the agents working on a task are its agents, whoever else has a window", () => {
  const task = taskOf(7, sources({ windows: [window("a"), window("b", { agent_id: "codex" }), window("pm", { is_pm: true }), window("sh", { preset: "shell" }), window("c", { linked_issue_number: 8 })],
    agents: [{ window_id: "a", session_id: "s-a", issue_number: 7 }, { window_id: "b", session_id: "s-b", issue_number: 7, review_dispatch: true }, { window_id: "c", session_id: "s-c", issue_number: 8 }],
    inbox: { 7: { state: "launched", issue: { title: "Tidy the panel" } } } }));
  assert.deepEqual(task.sessions.map(({ id, name, tool, running }) => [id, name, tool, running]), [["s-a", "Claude Code", "Claude Code", true], ["s-b", "Codex · Review", "Codex", true]],
    "an agent goes by its tool, and a reviewer says so");
  assert.equal(task.title, "Tidy the panel");
  assert.equal(task.failure, null);
});

test("a tool goes by its name, and one that never reported its start says what may be wrong", () => {
  const given = sources({ windows: [window("a", { agent_id: "grok" })] });
  const said = detail => { given.catalog.startDetails = { a: detail }; return taskOf(7, { ...given, toolName: id => ({ grok: "Grok Build" })[id] }).sessions[0]; };
  assert.deepEqual([said(undefined).name, said(undefined).unheard], ["Grok Build", null]);
  const start = "SessionStart readiness pending: still waiting for an authenticated SessionStart after 330s: …";
  assert.equal(said(`${start} SessionStart hook config: /w/.claude/settings.local.json missing. the agent may not have discovered its SessionStart hook works.lock contention observed: no; …`).unheard.cause, "settings");
  assert.equal(said(`${start} works.lock contention observed: yes; SessionStart may be waiting for Work intake`).unheard.cause, "busy");
  assert.equal(said(`${start} works.lock contention observed: no; other SessionStart delays remain undetermined`).unheard.cause, "unknown");
  assert.equal(said("Working on the tests").unheard, null);
});

test("an ended agent makes room for the one at work, and stays when nobody is", () => {
  const windows = [window("a", { status: "stopped" }), window("b")];
  assert.deepEqual(taskOf(7, sources({ windows })).sessions.map(session => session.id), ["s-b"]);
  const atLimit = { windows: [windows[0]], haltDetails: { a: "claude usage limit reached — resumes after 2026-12-27T08:17:00Z" } };
  assert.equal(taskOf(7, sources(atLimit)).sessions[0].reason, "", "an agent that ended does not go on when its limit resets");
  const ended = taskOf(7, sources({ windows: [windows[0]], haltDetails: { a: "The tool ended with code 1." } })).sessions[0];
  assert.deepEqual([ended.id, ended.running, ended.stateLabel, ended.reason], ["s-a", false, "Stopped", "The tool ended with code 1."]);
});

test("a task without a window shows the last agent the roster recorded for it", () => {
  const members = [{ name: "Mika", history: [history("old", "2026-12-01T00:00:00Z")] }, { name: "Ren", history: [history("new", "2026-12-20T00:00:00Z", { model: "Level 2" }), history("else", "2026-12-24T00:00:00Z", { issue_number: 9 })] }];
  const { sessions: [session, ...more], earlier } = taskOf(7, sources({ members }));
  assert.equal(more.length, 0);
  assert.deepEqual(earlier.map(({ id }) => id), ["old"], "who worked on it before follows, the last one first");
  assert.deepEqual(taskOf(7, sources({ members, windows: [window("a")] })).earlier.map(({ id }) => id), ["new", "old"]);
  assert.deepEqual([session.id, session.name, session.tool, session.windowId, session.running], ["new", "Codex", "Codex", null, false]);
  assert.deepEqual(session.facts.find(([label]) => label === "Model"), ["Model", "Level 2"]);
  assert.deepEqual(taskOf(7, sources()).sessions, []);
});

test("everyone who is not at work is the past of a task, with when and on what, and nothing is made up (FR-091)", () => {
  const members = [{ name: "Ren", history: [
    history("s-a", "2026-12-03T10:00:00", { title: "Write the tests", ended_at: "2026-12-03T11:20:00" }),
    history("night", "2026-12-02T23:00:00", { provider: "claude", role: "review", ended_at: "2026-12-03T01:00:00" }),
    history("began", "2026-12-01T10:00:00", { title: " " }), history("bare", ""),
    history("elsewhere", "2026-12-04T10:00:00", { other_repository: true })] }];
  const windows = [window("a", { status: "stopped" }), window("b"), window("c", { status: "error" })];
  const works = [{ agents: [{ session_id: "began", title_summary: "Find the cause" }] }];
  const told = task => task.past.map(({ id, name, state, worked }) => [id, name, state, worked.when.replaceAll(", 2026", ""), worked.about]);
  const ended = [["s-a", "Claude Code", "stopped", "Dec 3, 10:00 – 11:20", "Write the tests"],
    ["night", "Claude Code · Review", "stopped", "Dec 2, 23:00 – Dec 3, 01:00", ""],
    ["began", "Codex", "stopped", "Started Dec 1, 10:00", "Find the cause"], ["s-c", "Claude Code", "error", "", ""], ["bare", "Codex", "stopped", "", ""]];
  const mixed = taskOf(7, { ...sources({ windows, members }), works });
  assert.deepEqual([mixed.sessions.map(({ id }) => id), told(mixed)], [["s-b"], ended]);
  assert.deepEqual(mixed.earlier.map(({ id }) => id), ended.map(([id]) => id), "the conversation goes on into all of them");
  // With nobody at work, those who can go on are in the list as well.
  const over = taskOf(7, { ...sources({ windows: [windows[0], windows[2]], members }), works });
  assert.deepEqual([over.sessions.map(({ id }) => id), told(over)], [["s-a", "s-c"], ended]);
  // The state at the top is that of the last one, in whatever order the windows stand.
  const late = history("s-c", "2026-12-05T10:00:00"), last = (...records) => taskOf(7, sources({ windows: [windows[0], windows[2]], agents: [], members: [{ name: "Ren", history: [...members[0].history, ...records] }] })).sessions.map(({ id, state }) => [id, state]);
  assert.deepEqual(last(late), [["s-c", "error"], ["s-a", "stopped"]]);
  assert.deepEqual(last({ ...late, role: "review" }), [["s-a", "stopped"], ["s-c", "error"]], "who only checked the work does not stand for it");
  assert.deepEqual(last(late, history("closed", "2026-12-06T10:00:00", { role: "review" })), [["s-c", "error"], ["s-a", "stopped"]], "nor does one whose window is closed take the text");
  assert.deepEqual(taskOf(7, sources({ windows: [window("b")] })).past, []);
  assert.deepEqual(taskOf(null, { ...sources({ windows, members }), loneWindow: "a" }).past, []);
});

test("an agent that was started by hand is a task by itself", () => {
  const windows = [window("a", { linked_issue_number: null }), window("b", { linked_issue_number: null }), window("c")];
  const members = [{ name: "Mika", history: [{ ...history("old", "2026-12-01T00:00:00Z"), issue_number: null }] }];
  const task = taskOf(null, { ...sources({ windows, members, agents: [] }), title: "Try the new parser", loneWindow: "a" });
  assert.deepEqual([task.key, task.number, task.title, task.earlier.length, task.theme], ["p:a", null, "Try the new parser", 0, null]);
  assert.deepEqual(task.sessions.map(session => session.windowId), ["a"]);
});

test("an agent on its way in names its stage", () => {
  const [session] = taskOf(7, sources({ windows: [window("a", { status: "starting" })], launches: [{ window_id: "a", stage: "worktree" }] })).sessions;
  assert.deepEqual([session.stateLabel, session.launch.stage], ["Starting", "worktree"]);
});

test("a task is finished once its issue is closed or its change is in", () => {
  const finished = (item, extra) => taskOf(7, { ...sources({ inbox: { 7: item } }), ...extra }).finished;
  assert.deepEqual([finished({ state: "merged" }), finished({ state: "launched", issue: { state: "closed" } }), finished({ state: "launched", issue: { state: "open" } })], [true, true, false]);
  assert.equal(finished(undefined, { finishedOf: number => number === 7 }), true, "the lists know it when the queue does not");
  const known = closed => taskOf(7, { ...sources({ inbox: {} }), finishedOf: () => closed, standingOf: (number, closed) => standingView(undefined, { closed }) }).standing.group;
  assert.deepEqual([known(true), known(false)], ["done", "backlog"]);
});

test("agents that disagree are named as such, and as stuck once they repeat themselves", () => {
  const post = (id, minute, extra = {}) => ({ id, kind: "status", author: "Codex", body: id, related_owners: ["7"], created_at: `2026-12-25T01:0${minute}:00Z`, ...extra });
  const open = { discussion: { type: "open_disagreement", finding_ids: ["l", "r"] } };
  const kinds = disagreements => notesOf(7, [post("a", 1, open), post("a1", 2, { parent_id: "a" }), post("b", 3, open), post("plain", 4)], { disagreements }).map(({ id, kind }) => [id, kind]);
  assert.deepEqual(kinds([{ entry_id: "a", stalled: true }, { entry_id: "b", stalled: false }, { entry_id: "gone", stalled: true }]), [["a", "stalled"], ["b", "disagreement"]]);
  assert.deepEqual(kinds([]), [["a", "settled"], ["b", "settled"]]);
});

// multi-agent-discussion-mode FR-061 (AC-033).
test("a conclusion says whether another agent confirmed it, or only one says so", () => {
  const post = (id, minute, extra = {}) => ({ id, kind: "status", author: "Codex", body: id, related_owners: ["7"], created_at: `2026-12-25T01:0${minute}:00Z`, ...extra });
  const entries = [post("a", 1), post("yes", 2, { parent_id: "a" }), post("b", 3), post("c", 4), post("d", 5), post("plain", 6)];
  const said = (entry_id, state, more = {}) => ({ entry_id, state, agreed: [], differed: [], open_points: [], ...more });
  const conclusions = [said("a", "agreed", { agreed: ["Claude Code"], open_points: ["Windows"] }), said("b", "alone"), said("c", "disputed", { differed: ["Claude Code"] }), said("d", "replaced"), said("gone", "alone")];
  const read = more => notesOf(7, entries, { conclusions, ...more }).map(({ kind, checks }) => [kind, ...checks]);
  assert.deepEqual(read(), [["agreed", "Checked by Claude Code", "Still open: Windows"], ["one_agent", "No other agent has confirmed it"],
    ["disputed", "Claude Code found otherwise"], ["replaced"]]);
  assert.equal(read({ disagreements: [{ entry_id: "yes", stalled: true }] })[0][0], "stalled", "an open disagreement is said first");
});

test("a task that could not start, or stopped part-way, says why and can be put back", () => {
  const failed = state => taskOf(7, sources({ inbox: { 7: { state, error_message: "The disk is full.", issue: { state: "open" } } } })).failure;
  assert.deepEqual(failed("launch_failed"), { stopped: false, reason: "The disk is full.", automatic: false, canRetry: true, others: "None waits for this one." });
  assert.equal(failed("agent_failed").stopped, true);
  assert.equal(failed("queued"), null);
  const refused = taskOf(7, sources({ windows: [window("a", { status: "error" })], launches: [{ window_id: "a", stage: "docker_image", failure: "No such image." }] }));
  assert.deepEqual([refused.failure.reason, refused.failure.canRetry], ["No such image.", false], "a start outside the queue has nothing to put back");
  assert.equal(refused.failure.inDocker, true, "it failed in its container");
  const later = taskOf(7, sources({ windows: [window("a", { status: "error" })], launches: [{ window_id: "a", stage: "worktree", failure: "The disk is full." }] }));
  assert.equal(later.failure.inDocker, undefined);
  // Of two tries that failed, the last one says where it stands.
  const tries = (...stages) => taskOf(7, sources({ windows: stages.map((_, index) => window(`w${index}`, { status: "error" })),
    launches: stages.map((stage, index) => ({ window_id: `w${index}`, stage, failure: `It failed at ${stage}.` })) })).failure;
  assert.deepEqual([tries("docker_image", "worktree").inDocker, tries("worktree", "docker_image").inDocker], [undefined, true]);
  // docker-devcontainer-ui FR-034: once its pane is closed, only the reason is left.
  const closed = (state, error_message) => taskOf(7, sources({ inbox: { 7: { state, error_message, issue: { state: "open" } } } })).failure.inDocker;
  assert.deepEqual([closed("launch_failed", "Docker is not running."), closed("launch_failed", "The branch work/docker-cleanup is in use."), closed("agent_failed", "Docker is not running.")], [true, undefined, undefined]);
});

test("a task that stopped part-way says what is left of it and which tasks wait for it", () => {
  const blocked = (...numbers) => Object.fromEntries(numbers.map(number => [number, { state: "queued", issue: { state: "open" }, dependency: { blocked_by: [{ number: 7 }] } }]));
  const failure = ({ works = [], status, others = {} } = {}) => taskOf(7, { ...sources({ windows: [window("a", { status: "stopped" })],
    inbox: { 7: { state: "agent_failed", error_message: "It ended.", issue: { state: "open" } }, ...others } }), works, status }).failure;
  const work = { branch: "work/issue-7", worktree_path: "/w/issue-7", pr_number: 12, agents: [{ session_id: "s-a" }] };
  assert.equal(failure({ works: [work] }).kept, "The branch work/issue-7, its folder, PR #12 and the conversation.");
  assert.equal(failure({ works: [{ branch: "work/issue-7", linked_issue_numbers: [7], agents: [] }] }).kept, "The branch work/issue-7 and the conversation.");
  assert.equal(failure().kept, "The conversation.", "what nobody recorded is left out");
  assert.equal(failure({ others: blocked(8) }).others, "#8 waits until this one is finished.");
  assert.equal(failure({ others: blocked(12, 9, 8, 10, 11) }).others, "#8, #9, #10 and 2 more wait until this one is finished.");
  assert.equal(failure({ others: { 8: { ...blocked(8)[8], issue: { state: "closed" } } } }).others, "None waits for this one.");
  assert.match(failure({ status: { agent_blackout: "Every start fails." } }).others, /No agent can start now/);
});

test("a task gwt gave up says why and goes back into the queue, unless it waits for an answer", () => {
  const held = (error_message, status, extra = {}) => taskOf(7, { ...sources({ inbox: { 7: { state: "needs_human", error_message, issue: { state: "open" } } }, ...extra }), status }).failure;
  assert.deepEqual(held("autonomous attempts exhausted (3/3): The disk is full."), { held: true, stopped: false, reason: "The disk is full.",
    detail: "gwt tried it 3 times and does not try again by itself. Putting it back starts the count of tries again.", automatic: false, canRetry: true, others: "None waits for this one." });
  assert.equal(held("Window creation attempts exhausted (3/3): No window. After checking host load, retry with issue.monitor.requeue.").reason, "No window.");
  assert.equal(held("closed without completing (1/1 attempts used)", null, { windows: [window("a", { status: "stopped" })] }).stopped, true);
  assert.equal(held("").reason, "gwt recorded no reason.");
  const waiting = record => held("Which format?", { autonomous_issues: [{ issue_number: 7, ...record }] }).canRetry;
  assert.deepEqual([waiting({ needs_human_kind: "user_choice_required" }), waiting({ pending_question: { question: "Which?" } }), waiting({ needs_human_kind: "destructive_change_approval" })],
    [true, false, false], "an answer or an approval is not replaced by one more try");
  assert.equal(held("stopped: later", { task_stops: [{ issue_number: 7, state: "stopped", by: "person" }] }), null, "a stop says so itself and has its own way back");
  assert.equal(taskOf(7, sources({ inbox: { 7: { state: "needs_human", error_message: "x", issue: { state: "closed" } } } })).failure, null);
});

test("a queued task names everything it waits for, until an agent is at work", () => {
  const start_waits = [{ code: "dependency", message: "Waiting for #5." }, { code: "retry_later", message: "It is tried again later.", until: "2026-12-25T03:00:00Z" }, { code: "slots_full" }];
  const waits = windows => taskOf(7, sources({ windows, inbox: { 7: { state: "queued", start_waits, issue: { state: "open" } } } })).waits;
  assert.equal(waits([]).length, 2);
  assert.deepEqual(waits([])[0], { text: "Waiting for #5.", help: null });
  assert.match(waits([])[1].text, /^It is tried again later\. Next try: /);
  assert.deepEqual(waits([window("a")]), []);
});

test("a stuck task says what it waits for, unless something else already says it", () => {
  const item = { state: "blocked_by_dependency", issue: { state: "open" } }, waits = { state: "stuck", kind: "dependency", reason: "Waits until #5 is done.", next: "gwt" };
  const stuck = ({ standing = waits, inbox = { 7: item }, status } = {}) => taskOf(7, { ...sources({ inbox, status }), standingOf: () => standingView(standing) }).stuck;
  assert.deepEqual(stuck(), { kind: "dependency", label: "Waits for another task", reason: "Waits until #5 is done." });
  for (const standing of [{ state: "running" }, { state: "queued" }, { state: "finished" }, { ...waits, pause: "waits" }]) assert.equal(stuck({ standing }), null);
  assert.equal(stuck({ status: { task_stops: [{ issue_number: 7, state: "stopped", by: "person" }] } }), null, "the stop says so itself");
  assert.equal(stuck({ inbox: { 7: { ...item, state: "needs_human", error_message: "x" } } }), null, "a task that was given up has its own way back");
});

test("a task that was started again after a stop says nothing more of the stop", () => {
  const at = "2026-12-25T01:00:00Z", status = { task_stops: [{ issue_number: 7, state: "stopped", by: "person", at }] };
  const stop = (state, minutes) => taskOf(7, { ...sources({ windows: [window("a", { status: state, runtime_started_at_ms: Date.parse(at) + minutes * 60_000 })] }), status }).stop;
  assert.match(stop("stopped", -5).line, /^You stopped this task/);
  assert.match(stop("running", -5).line, /^You stopped this task/, "the terminal is still closing");
  assert.equal(stop("running", 1), null);
});

test("a session says what it used and what keeps its work open", () => {
  const given = { ...sources({ windows: [window("a")], telemetry: { by_window: { a: { kind: "bug_fix", branch: "work/7", ahead_of_base: 2, base_branch: "main", input_tokens: 12_300, output_tokens: 40,
    tokens_per_minute: [0, 5, 0, 0], last_action: "status · 2020-01-02T03:04:00.123456789+00:00" } } } }),
    works: [{ managed_hook_health: { status: "ready" }, progress_summary: "The parser reads both forms.", next_action: "Run the import tests", works: [{ agents: [{ session_id: "s-a" }],
      execution_diagnosis: { blocked_reason: "Waits for #5", verification_state: "failed", open_obligations: ["user_answer", "pr"],
        available_recoveries: ["verify.plan", "verify.run", "execution.reopen", "workspace.update"] } }] }],
    status: { autonomous_issues: [{ issue_number: 7, attempts: 2, gate_hold: { reason: "Checks are running" } }] } };
  const [session] = taskOf(7, given).sessions, facts = Object.fromEntries(session.facts);
  assert.deepEqual([facts.Kind, facts.Branch, facts.Tokens, facts.Activity, facts["Last action"]],
    ["Bug fix", "work/7 · 2 ahead of main", "12.3K in · 40 out", "Active 2 minutes ago", facts["Last action"]]);
  assert.match(facts["Last action"], /^Status at Jan \d, 2020, \d\d:\d4$/);
  assert.deepEqual(session.open, [["Blocked by", "Waits for #5"], ["Verification state", "Failed"], ["Merge waits for", "Checks are running"],
    ["Still open", "User answer, Pull request"], ["What fixes it", "The agent runs the checks again. The agent goes on with the task"], ["Tries", "2 automatic tries"]]);
  assert.deepEqual(session.progress, [["Now", "The parser reads both forms."], ["Next", "Run the import tests"]]);
  const filled = { ...given, works: [{ ...given.works[0], progress_summary: "- Claude Code is running", next_action: "Check Board for latest updates" }] };
  assert.deepEqual(taskOf(7, filled).sessions[0].progress, [], "what gwt fills in is not what the agent said");
  filled.works[0].progress_summary = "- Claude Code is running\n- Claude Code started work on Issue #7 Import (work/issue-7)\n- Claude Code is ready for the next instruction on Issue #7 Import (work/issue-7)";
  assert.deepEqual(taskOf(7, filled).sessions[0].progress, []);
  filled.works[0].progress_summary = "- ... 2 earlier updates omitted\n- Claude Code started work on Issue #7 Import (work/issue-7)\n- The parser reads one form.\n- The parser reads both forms.\n- Claude Code is ready for the next instruction on Issue #7 Import (work/issue-7)";
  assert.deepEqual(taskOf(7, filled).sessions[0].progress, [["Now", "The parser reads both forms."]]);
  const held = taskOf(7, { ...given, catalog: { ...given.catalog, runtimeStates: { a: "waiting" }, waitingDetails: { a: "claude usage limit reached" } } }).sessions[0];
  assert.deepEqual([held.progress, held.limitTold], [[], false], "at its limit it does nothing now, and gwt does not know until when");
  const until = taskOf(7, { ...given, catalog: { ...given.catalog, runtimeStates: { a: "waiting" }, waitingDetails: { a: "claude usage limit reached \u2014 resumes after 2026-12-27T08:17:00Z" } } }).sessions[0];
  assert.equal(until.limitTold, true);
  given.works[0].works[0].execution_diagnosis.blocked_reason = null;
  assert.equal(taskOf(7, given).sessions[0].open.some(([label]) => label === "What fixes it"), false, "nothing is broken, so nothing is to be fixed");
  assert.deepEqual(taskOf(7, sources({ windows: [window("a")] })).sessions[0].open, []);
  const standIn = by => Object.fromEntries(taskOf(7, sources({ windows: [window("a")], telemetry: { by_window: { a: by } } })).sessions[0].facts).Model;
  assert.equal(standIn({ model: "sol", substituted_for: "astra" }), "sol (instead of astra)");
  assert.equal(standIn({ substituted_for: "astra" }), "Tool default (instead of astra)");
});

// FR-005: broken hooks are told where the task is, not only among its facts.
test("an agent that gwt cannot follow says so while it runs", () => {
  const works = [{ managed_hook_health: { status: "degraded", issues: ["The hook file is missing."] }, works: [{ agents: [{ session_id: "s-a" }] }] }];
  assert.deepEqual(taskOf(7, { ...sources({ windows: [window("a")] }), works }).sessions[0].unwatched, { issues: ["The hook file is missing."] });
  works[0].managed_hook_health.status = "needs_attention";
  assert.equal(taskOf(7, { ...sources({ windows: [window("a")] }), works }).sessions[0].unwatched, null);
});

test("an agent says why its check waits, since when, and how the last one ended", () => {
  const said = verification => {
    const [session] = taskOf(7, sources({ windows: [window("a")], agents: [{ window_id: "a", session_id: "s-a", issue_number: 7, verification }] })).sessions;
    return [Object.fromEntries(session.facts).Verification, Object.fromEntries(session.open).Checks];
  };
  const waiting_since = "2020-01-02T03:04:00Z", at = /Jan \d, 2020, \d\d:\d4/, [fact, open] = said({ state: "waiting", waiting_since, wait_reason: "host_admission", limit_seconds: 300 });
  assert.match(fact, new RegExp(`^Waiting for its turn since ${at.source}$`));
  assert.match(open, new RegExp(`^Waits for its turn since ${at.source}: every check slot of this computer is taken\\. It waits up to 5 minutes\\.$`));
  assert.match(said({ state: "waiting", waiting_since, wait_reason: "disk_space" })[1], /: this computer has too little free disk space for it\.$/);
  const [asked] = taskOf(7, sources({ windows: [window("a")], agents: [{ window_id: "a", session_id: "s-a", issue_number: 7, verification: { state: "waiting" } }] })).sessions;
  assert.deepEqual(asked.progress, [["Checks", "Waits for its turn."]], "the task itself says that it waits");
  assert.deepEqual(said({ state: "waiting" }), ["Waiting for its turn", "Waits for its turn."], "a wait that just began has no reason yet");
  assert.match(said({ state: "deferred", waiting_since, wait_reason: "worktree_claim", limit_seconds: 60 })[1],
    /^Its turn did not come within 1 minute, waiting since .*: another check runs in the same folder\. It has to run again\.$/);
  assert.deepEqual(said({ state: "running", since: waiting_since }), ["Running", undefined]);
  assert.match(said({ state: "passed", since: waiting_since })[0], new RegExp(`^Passed at ${at.source}$`));
  assert.equal(said({ state: "passed" })[1], undefined, "a passed check keeps nothing open");
  assert.equal(said({ state: "failed" })[1], "Failed.");
  assert.equal(said({ state: "outdated" })[1], "The code changed while it ran, so it has to run again.");
  assert.deepEqual(said({ state: "something_new" }), [undefined, undefined]);
  assert.deepEqual(said(undefined), [undefined, undefined], "it never ran one");
});

test("an agent that did not go on when gwt was opened again says why, until it runs", () => {
  const not_resumed = [{ session_id: "s-a", reason: "place_missing", message: "The folder this agent worked in no longer exists.", at: "2026-12-26T00:00:00Z" }];
  const reason = status => taskOf(7, sources({ windows: [window("a", { status })], not_resumed, haltDetails: { a: "Stopped." } })).sessions[0].reason;
  assert.equal(reason("stopped"), "It did not go on when gwt was opened again. The folder this agent worked in no longer exists.");
  assert.equal(reason("running"), "Stopped.", "an agent at work has gone on");
});

test("another project's agents and activity are left out", () => {
  const given = sources({ windows: [window("a")] });
  given.activity.snapshot.project_key = "other";
  assert.deepEqual(taskOf(7, given).sessions.map(session => session.name), ["Claude Code"]);
});

test("what was put on record about a task is one line each, with its replies and how a question ended", () => {
  const post = (id, kind, minute, extra = {}) => ({ id, kind, author: "agent", origin_agent_name: "Mika", body: `about ${id}`, related_owners: ["#7"], created_at: `2026-12-25T01:0${minute}:00Z`, ...extra });
  const notes = notesOf(7, [post("progress", "status", 0), post("other", "decision", 0, { related_owners: ["8"] }), post("choice", "decision", 1, { title: "Keep the tabs" }),
    post("ask", "question", 2, { discussion: { type: "ask_question" } }), post("reply", "status", 3, { parent_id: "ask", related_owners: [] }),
    post("end", "decision", 4, { parent_id: "ask", discussion: { type: "close_question", question_id: "ask", ending: "withdrawn" } }), post("pass", "handoff", 5, { related_owners: ["7"] })]);
  assert.deepEqual(notes.map(note => [note.id, note.kind, note.replies.map(reply => reply.text)]),
    [["choice", "decision", []], ["ask", "withdrawn", ["about reply", "about end"]], ["pass", "handover", []]]);
  assert.deepEqual([notes[0].title, notes[0].author], ["Keep the tabs", "Mika"]);
  // board-remote-discussion-sync FR-013: what GitHub does not hold yet says so.
  const [note] = notesOf(7, [post("ask", "question", 1), post("one", "status", 2, { parent_id: "ask" }), post("two", "status", 3, { parent_id: "ask" }), post("three", "status", 4, { parent_id: "ask" })],
    { unsent: [{ entry_id: "ask", state: "held" }, { entry_id: "one", state: "queued" }, { entry_id: "two", state: "failed", error: "too_long" }] });
  assert.deepEqual([note, ...note.replies].map(part => part.unsent),
    ["Goes to GitHub once it is settled", "Not on GitHub yet", "GitHub did not take it", undefined]);
});

test("every try that failed is told with its time, its agent and its reason", () => {
  const members = [{ name: "Mika", history: [history("one", "2026-12-20T00:00:00Z"), history("two", "2026-12-20T02:00:00Z", { provider: "claude" }), history("check", "2026-12-20T02:30:00Z", { role: "review" })] }];
  const inbox = { 7: { state: "needs_human", error_message: "autonomous attempts exhausted (3/3): tests failed", issue: { state: "open" } } };
  const tries = [{ number: 1, failed_at: "2026-12-20T01:00:00Z", reason: "build failed" }, { number: 2, failed_at: "2026-12-20T03:00:00Z", reason: "tests failed" },
    { number: 3, failed_at: "2026-12-20T03:01:00Z", reason: "" }];
  const failure = kept => taskOf(7, { ...sources({ members, inbox }), status: { autonomous_issues: [{ issue_number: 7, attempts: 3, tries: kept }] } }).failure;
  assert.deepEqual(failure(tries).tries.map(item => [item.number, item.name, item.reason]),
    [[1, "Codex", "build failed"], [2, "Claude Code", "tests failed"], [3, "", "gwt recorded no reason."]], "no agent started for the third");
  assert.equal(failure(tries.slice(0, 1)).tries, undefined, "one try is the reason that already stands there");
});

test("tasks that share one agent name each other, and an agent on another model says so", () => {
  const inbox = { 7: { state: "launched", issue: { state: "open" }, dependency: { bundle_with: [8, 9, 10] } }, 8: { state: "bundled_with", dependency: { bundled_with: 7 } }, 9: { dependency: { bundled_with: 7 } }, 10: {} };
  const together = number => taskOf(number, sources({ inbox })).together;
  assert.deepEqual([together(7), together(8), together(10)], [[8, 9], [7, 9], []], "one that was not taken in stands alone");
  const standsIn = measured => taskOf(7, sources({ windows: [window("a")], telemetry: { by_window: { a: measured } } })).sessions[0].standsIn;
  assert.deepEqual(standsIn({ model: "sonnet", substituted_for: "opus" }), { asked: "opus", runs: "sonnet" });
  assert.equal(standsIn({ model: "opus" }), null);
});

test("what a whole task used names the conversations nobody can measure (agent-seat-and-conversation AC-010)", () => {
  const task = { sessions: [{ id: "now", facts: [["Tokens", "today"]] }, { id: "ended", facts: [["Model", "m"]] }, { id: "gone", facts: [] }] };
  const read = (tokens, extra = {}) => withTokens(task, { requestId: null, error: "", tokens, ...extra });
  const known = { input: 61_000, cached: 710_000, output: 2600, conversations: 5, unknown: 2, restarts: 2, read_again: 55_000, agents: {
    now: { input: 1, cached: 0, output: 1, unknown: false }, ended: { input: 1000, cached: 2000, output: 30, unknown: true }, gone: { input: 0, cached: 0, output: 0, unknown: true } } };
  const all = read(known);
  assert.deepEqual(all.tokens.facts, [["Tokens", "61K in · 710K cached · 2.6K out"], ["Not all counted", "2 of 5 conversations used more than gwt can read."],
    ["Read again", "55K to begin 2 more conversations"]]);
  assert.deepEqual(all.sessions.map(session => session.facts.at(-1)), [["Tokens", "today"], ["Tokens", "1K in · 2K cached · 30 out, and more that is unknown"], ["Tokens", "Unknown"]]);
  const nothing = { input: 0, cached: 0, output: 0, conversations: 0, unknown: 0, restarts: 0, read_again: 0, agents: {} };
  assert.deepEqual(read({ ...nothing, conversations: 1, unknown: 1 }).tokens.facts, [["Tokens", "Unknown"]], "never a zero");
  assert.deepEqual(read(nothing).tokens.facts, [["Tokens", "None yet"]]);
  assert.deepEqual(read(null, { requestId: 4 }).tokens, { reading: true, error: "", facts: [] });
  assert.equal(withTokens(task, null), task);
});

test("a task that waits again has its turn, and the tasks next to it (FR-068)", () => {
  const issue = (number, extra = {}) => ({ state: "queued", issue: { number, state: "open", title: `Task ${number}` }, ...extra });
  const inbox = { 4: issue(4), 5: issue(5), 6: issue(6), 7: issue(7), 8: issue(8) };
  const at = (numbers, extra = {}) => taskOf(7, sources({ inbox, status: { terminal_queue: numbers.map(number => ({ number })) }, ...extra }));
  const third = at([4, 5, 7, 8]);
  assert.deepEqual([third.place.title, third.place.position, third.place.length], ["3 in line to start", 3, 4]);
  assert.deepEqual(third.place.near.map(({ position, number, title, current }) => [position, number, title, current]), [[2, 5, "Task 5", false], [3, 7, "Task 7", true], [4, 8, "Task 8", false]]);
  assert.match(third.waits[0].text, /once the tasks before it have started/);
  const next = at([7]);
  assert.deepEqual([next.place.title, next.place.near, next.waits[0].text], ["Next to start", [], "It starts as soon as a place is free."]);
  assert.equal(at([4, 5]).place, null);
  assert.equal(at([7], { windows: [window("a")] }).place, null, "an agent at work has no turn to wait for");
  assert.equal(at([7], { inbox: { 7: issue(7, { state: "needs_human", error_message: "stuck" }) } }).place, null);
});
