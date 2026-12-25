// SPEC #3206 v2 Phase 7 — every notification kind is recorded into the
// notification center (FR-011) while the transient alerts keep their firing
// conditions and lifetimes (Sc 3) and the controllers stay untouched (FR-016).
//
// app.js is not importable in node, so the seams are pinned as source
// contracts (the repo convention for app.js wiring); the sink behaviour
// (no id / no timeout forwarded, jump-to kept) is covered by
// notification-center.test.mjs.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseHTML } from "linkedom";

const previousWindow = globalThis.window;
test.afterEach(() => { globalThis.window = previousWindow; });

import { DEFAULT_COALESCE_KINDS } from "../socket-receive-dispatcher.js";
import { createUiStateStore } from "../ui-state-store.js";
import { windowCommandErrorPresentation } from "../window-command-error.js";
import { notificationForTransition, monitorDiagnostic, monitorNoticeIdentity, projectNoticeName } from "../agent-completion-notifications.js";
import { createNotificationCenter } from "../notification-center.js";

const here = dirname(fileURLToPath(import.meta.url));
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");
const boardLogsSource = readFileSync(resolve(here, "../board-logs-surface.js"), "utf8");
const kanbanSource = readFileSync(resolve(here, "../knowledge-kanban-surface.js"), "utf8");
const completionSource = readFileSync(
  resolve(here, "../agent-completion-notifications.js"),
  "utf8",
);

test("window command failures notify without publishing a lifecycle transition", () => {
  const initialization = appSource.match(/const windowCommandErrorModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  assert.ok(initialization, "operation errors need their own UI model");
  const records = [], alerts = [];
  const receive = new Function("createUiStateStore", "notificationCenter", "showNoticeCard", "windowCommandErrorPresentation", `
    ${initialization}
    return event => { ${caseBlock(appSource, "window_command_error").replace('case "window_command_error":', '')} };
  `)(createUiStateStore, { recordError: event => records.push(event) }, event => alerts.push(event), windowCommandErrorPresentation);
  receive({ kind: "window_command_error", id: "agent-1", operation: "resize", message: "Refresh the project connection and try again." });
  assert.equal(records.length, 1);
  assert.equal(alerts.length, 1);
  assert.equal(alerts[0].title, "Resize failed");
  assert.equal(alerts[0].message, records[0].message);
  assert.equal(alerts[0].timeoutMs, 0, "FR-030: a failure stays until it is read or dismissed");
  assert.deepEqual(records[0].target, { type: "window", id: "agent-1" });
  // SPEC #7007 T-014: the headline is the typed presentation, and the raw
  // backend wording travels as history details instead of the message.
  assert.match(records[0].message, /terminal size may be out of date/i);
  assert.equal(records[0].details, "Refresh the project connection and try again.");
  assert.doesNotMatch(initialization, /applyStatus|terminalStatusModel|Agent error|hit an error/);
  assert.equal(DEFAULT_COALESCE_KINDS.has("window_command_error"), false);
});

// Extract the balanced `{ ... }` body of a `function name(` declaration.
function functionBody(source, name) {
  const start = source.indexOf(`function ${name}(`);
  assert.ok(start >= 0, `app.js must define function ${name}`);
  const open = source.indexOf("{", start);
  let depth = 0;
  for (let i = open; i < source.length; i += 1) {
    if (source[i] === "{") depth += 1;
    else if (source[i] === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(open, i + 1);
    }
  }
  throw new Error(`unbalanced function ${name}`);
}

// Extract the balanced `case "<kind>": ... break;` block from receive().
function caseBlock(source, kind) {
  const start = source.indexOf(`case "${kind}":`);
  assert.ok(start >= 0, `app.js must handle ${kind}`);
  const end = source.indexOf("break;", start);
  return source.slice(start, end);
}

// Every notificationCenter.record({...}) call in a snippet, as raw text.
function recordCalls(snippet, method = "record") {
  const calls = [];
  let from = 0;
  while (true) {
    const at = snippet.indexOf(`notificationCenter.${method}(`, from);
    if (at < 0) break;
    let depth = 0;
    for (let i = at; i < snippet.length; i += 1) {
      if (snippet[i] === "(") depth += 1;
      else if (snippet[i] === ")") {
        depth -= 1;
        if (depth === 0) {
          calls.push(snippet.slice(at, i + 1));
          from = i + 1;
          break;
        }
      }
    }
  }
  return calls;
}

const ISSUES = { type: "surface", surface: "issues" };
const announce = () => {};

// AC-032: which Issues notices also show in the corner, and for how long.
test("a waiting question and finished work show a card; a failed scan does not", () => {
  const initialization = appSource.match(/const issueMonitorNotificationModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  const cards = [], activated = [];
  let decisions = 0, open = false;
  const center = { recordError: () => 1, record: () => 2, recordSurfaceNotice: () => 3, isOpen: () => open, activate: id => activated.push(id) };
  const receive = new Function("createUiStateStore", "notificationForTransition", "notificationCenter", "monitorDiagnostic", "monitorNoticeIdentity",
    "projectNoticeName", "ISSUES_SCREEN", "activeProjectTab", "alertsToasts", "notificationSettings", `
    ${["showNoticeCard", "noticeSource", "announceMonitorNotice"].map(name => appSource.match(new RegExp(`function ${name}\\([\\s\\S]*?\\n {6}\\}`))[0]).join("\n")}
    ${initialization}
    return event => { ${caseBlock(appSource, "issue_monitor_toast").replace('case "issue_monitor_toast":', '')} };
  `)(createUiStateStore, notificationForTransition, center, monitorDiagnostic, monitorNoticeIdentity, projectNoticeName, ISSUES,
    () => ({ title: "gwt", project_root: "/repos/gwt" }), { push: card => cards.push(card) }, { decisionArrived: () => { decisions += 1; } });
  const toast = (level, notice_category, extra = {}) => receive({ kind: "issue_monitor_toast", level, notice_category, issue_number: 9, message: "text", ...extra });
  toast("info", "info");
  toast("error", "info", { message: "Issues scan failed at x stage: offline" });
  assert.equal(cards.length, 0);
  toast("done", "report");
  toast("warn", "decision", { notification_transition: "needs_human" });
  toast("error", "decision", { notification_transition: "needs_human", message: "decide" });
  assert.deepEqual(cards.map(card => [card.id, card.title, card.source, card.timeoutMs]), [
    ["notice-2", "text", "gwt #9", 8_000], ["notice-2", "Needs your attention", "gwt #9", 14_000],
    ["notice-1", "Needs your attention", "gwt #9", 0]]);
  assert.equal(decisions, 2, "a waiting question may bring the permission offer");
  cards[0].onActivate();
  assert.deepEqual(activated, [2], "the card opens what its row opens");
  open = true;
  toast("done", "report");
  assert.equal(cards.length, 3, "no card covers the open list");
});

// Issue #8522: the center never infers a category, so a source that names none
// would silently turn a decision into information.
test("every notice app.js records names its category", () => {
  const calls = ["record", "recordSurfaceNotice", "recordError"].flatMap(method => recordCalls(appSource, method));
  assert.ok(calls.length >= 11, `expected every record path (got ${calls.length})`);
  for (const call of calls) assert.match(call, /\bcategory\b/, `no category: ${call}`);
});

// --- T-015: issue_monitor_toast fan-out (FR-011 / FR-012, Sc 2) ---

test("issue_monitor_toast records into the notification center with Issues title and issue suffix", () => {
  const receiver = caseBlock(appSource, "issue_monitor_toast");
  assert.match(receiver, /issueMonitorNotificationModel\.update\(\(\) => \(\{ \.\.\.event \}\)\)/);
  assert.doesNotMatch(receiver, /notificationCenter\.record/);
  const block = appSource.match(/const issueMonitorNotificationModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  assert.ok(block, "Issues notifications must be recorded by a model subscriber");
  assert.equal(recordCalls(block).length, 1, "ordinary Issues events keep one history record path");
  const call = block.slice(block.indexOf("const notice = {\n"));
  assert.match(call, /kind:\s*"issue-monitor"/);
  assert.match(call, /level:\s*event\?\.level/);
  assert.match(call, /category:\s*event\?\.notice_category/, "Issue #8522: the backend's category is used as is");
  assert.match(call, /title:\s*monitorNotice\?\.title \|\| "Issues"/, "typed Issues transitions use state wording");
  assert.match(block, /notification_transition/);
  assert.match(block, /source: "monitor"/);
  assert.match(call, /message:\s*event\?\.message/);
  assert.match(call, /issueNumber:\s*event\?\.issue_number/);
  assert.doesNotMatch(call, /event\?\.title/, "do not copy the dead `event?.title` read");
  // FR-011: ordinary Issues events reach history independently of display.
  const recordAt = block.indexOf("notificationCenter.record(");
  const firstIf = block.indexOf("if (");
  assert.match(block, /if \(!event\) return;/, "initial null state creates no history entry");
  assert.ok(firstIf < recordAt, "the initial null state is ignored before recording");
});

test("Issues model snapshots are immutable and repeated events each reach history once", () => {
  const initialization = appSource.match(/const issueMonitorNotificationModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  assert.ok(initialization, "Issues notification model must exist");
  const records = [];
  const { model, receive } = new Function("createUiStateStore", "notificationForTransition", "notificationCenter", "monitorDiagnostic", "monitorNoticeIdentity", "projectNoticeName", "ISSUES_SCREEN", "announceMonitorNotice", "activeProjectTab", `
    ${initialization}
    return { model: issueMonitorNotificationModel, receive(event) {
      ${caseBlock(appSource, "issue_monitor_toast").replace('case "issue_monitor_toast":', '')}
    }};
  `)(createUiStateStore, notificationForTransition, { recordError: notice => records.push(notice) }, monitorDiagnostic, monitorNoticeIdentity, projectNoticeName, ISSUES, announce, () => null);
  assert.equal(records.length, 0);
  const event = { kind: "issue_monitor_toast", level: "error", message: "retry", issue_number: 5016 };
  receive(event);
  const first = model.read();
  event.message = "changed by caller";
  assert.equal(first.message, "retry");
  assert.ok(Object.isFrozen(first));
  receive(first);
  // Issue #7520: this pins the model seam, not the history. The model hands
  // every event to the sink exactly once; rows are aggregated by the
  // notification center alone, so this stays unchanged.
  assert.equal(records.length, 2, "identical notifications must not be coalesced");
  assert.deepEqual(records.map(record => record.details), ["retry", "retry"]);
});

test("launch requested repeats share one Issue row until dismissed or cleared", () => {
  const initialization = appSource.match(/const issueMonitorNotificationModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  assert.ok(initialization);
  const { document } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.window = document.defaultView;
  const center = createNotificationCenter();
  center.mount(document.body);
  const receive = new Function("createUiStateStore", "notificationForTransition", "notificationCenter", "monitorDiagnostic", "monitorNoticeIdentity", "projectNoticeName", "ISSUES_SCREEN", "announceMonitorNotice", "activeProjectTab", `
    ${initialization}
    return event => {
      ${caseBlock(appSource, "issue_monitor_toast").replace('case "issue_monitor_toast":', '')}
    };
  `)(createUiStateStore, notificationForTransition, center, monitorDiagnostic, monitorNoticeIdentity, projectNoticeName, ISSUES, announce, () => null);
  const launch = { kind: "issue_monitor_toast", level: "info", message: "Issues launch requested", issue_number: 3852 };
  for (let i = 0; i < 4; i += 1) receive(launch);
  assert.equal(center.count(), 1, "repeated launch attempts share one visible row");
  assert.equal(center.unreadCount(), 1);
  receive({ ...launch, issue_number: 3853 });
  assert.equal(center.count(), 2, "each Issue keeps its own launch notice");
  receive({ ...launch, level: "error" });
  receive({ ...launch, notification_transition: "needs_human" });
  assert.equal(center.count(), 4, "errors and typed transitions remain independent events");
  assert.match(document.body.textContent, /Needs your attention/);
  const launchRow = document.querySelector('[data-error-key="issue-monitor:launch-requested:3852"]');
  assert.ok(launchRow);
  assert.match(launchRow.textContent, /Issues launch requested.*#3852/);
  assert.equal(launchRow.querySelector(".notification-center__count").textContent, "×4");
  launchRow.querySelector(".notification-center__dismiss")
    .dispatchEvent(new document.defaultView.Event("click", { bubbles: true }));
  assert.equal(center.count(), 3);
  receive(launch);
  assert.equal(center.count(), 4, "a later launch is visible after dismissal");
  assert.equal(document.querySelector('[data-error-key="issue-monitor:launch-requested:3852"] .notification-center__count'), null);
  center.clearAll();
  receive(launch);
  assert.equal(center.count(), 1, "clear all also releases the keyed row");
});

test("Issue #7520: a renewed steering request updates one counted row per Issue and reason", () => {
  const initialization = appSource.match(/const issueMonitorNotificationModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  const { document } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.window = document.defaultView;
  const center = createNotificationCenter();
  center.mount(document.body);
  const receive = new Function("createUiStateStore", "notificationForTransition", "notificationCenter", "monitorDiagnostic", "monitorNoticeIdentity", "projectNoticeName", "ISSUES_SCREEN", "announceMonitorNotice", "activeProjectTab", `
    ${initialization}
    return event => { ${caseBlock(appSource, "issue_monitor_toast").replace('case "issue_monitor_toast":', '')} };
  `)(createUiStateStore, notificationForTransition, center, monitorDiagnostic, monitorNoticeIdentity, projectNoticeName, ISSUES, announce, () => null);
  const steering = (issue, count, reason) => ({ kind: "issue_monitor_toast", level: "warn", issue_number: issue,
    message: `Issue #${issue} steering requested (${count}): ${reason}` });
  for (let count = 1; count <= 3; count += 1) receive(steering(4499, count, "launch stuck for 900s"));
  assert.equal(center.count(), 1, "the same Issue and reason share one row across renewals");
  const row = document.querySelector(".notification-center__item");
  assert.equal(row.querySelector(".notification-center__count").textContent, "×3");
  assert.match(row.textContent, /steering requested \(3\): launch stuck for 900s/, "the row shows the latest request");
  receive(steering(4499, 4, "launch stuck for 1800s"));
  assert.equal(center.count(), 1, "an elapsed duration is not a different reason");
  receive(steering(4499, 5, "resolve the review before closing"));
  receive(steering(4500, 1, "launch stuck for 900s"));
  assert.equal(center.count(), 3, "another reason and another Issue keep their own rows");
  receive({ ...steering(4499, 6, "launch stuck for 900s"), level: "info" });
  assert.equal(center.count(), 4, "levels never share a row");
  const monitorSource = readFileSync(resolve(here, "../../src/issue_monitor.rs"), "utf8");
  assert.ok(monitorSource.includes('format!("Issue #{issue_number} steering requested ({count}): {reason}")'),
    "the identity follows the wording the monitor emits");
});

test("Issue #6932 groups repeated Issues failures and suppresses continued/stable stalled attention", () => {
  const initialization = appSource.match(/const issueMonitorNotificationModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  const { document } = parseHTML("<!doctype html><html><body></body></html>");
  let clock = new Date("2026-11-09T00:00:00Z");
  globalThis.window = document.defaultView;
  const center = createNotificationCenter({ now: () => clock });
  center.mount(document.body);
  const receive = new Function("createUiStateStore", "notificationForTransition", "notificationCenter", "monitorDiagnostic", "monitorNoticeIdentity", "projectNoticeName", "ISSUES_SCREEN", "announceMonitorNotice", "activeProjectTab", `
    ${initialization}
    return event => { ${caseBlock(appSource, "issue_monitor_toast").replace('case "issue_monitor_toast":', '')} };
  `)(createUiStateStore, notificationForTransition, center, monitorDiagnostic, monitorNoticeIdentity, projectNoticeName, ISSUES, announce, () => null);
  const failure = { kind: "issue_monitor_toast", level: "error", message: "Issues scan failed at open-pr-readback stage: GitHub connection failed after 30s" };
  for (let i = 0; i < 5; i++) { clock = new Date(clock.getTime() + 60_000); receive({ ...failure, message: failure.message.replace("30s", `${30 + i}s`) }); }
  assert.equal(center.count(), 1);
  const row = document.querySelector(".notification-center__item");
  assert.equal(row.querySelector(".notification-center__count").textContent, "×5");
  assert.equal(row.querySelector("time").getAttribute("dateTime"), clock.toISOString());
  const headline = row.querySelector(".notification-center__message").textContent;
  assert.match(headline, /scan failed.*out of date.*Check/);
  assert.doesNotMatch(headline, /open-pr-readback|34s/);
  assert.match(center.read().rows[0].details, /GitHub connection failed after 34s/, "grouping preserves the latest diagnostic text");
  for (const disposition of ["stale_readback", "previous_candidates"]) {
    receive({ ...failure, message: `scan continued: candidate-load failed (continued_with_${disposition}): offline` });
  }
  assert.equal(center.count(), 1, "continued diagnostics must not add red errors");
  receive({ ...failure, message: "Issues scan failed at candidate-load stage: GitHub connection failed" });
  assert.equal(center.count(), 2, "different stages remain distinct");
  receive({ ...failure, message: "Issues scan stalled; last scan at 2026-11-09T00:00:00Z; previous failure: issue #42: needs_human: decision needed" });
  const stalled = "Issues scan stalled; last scan at 2026-11-09T00:00:00Z; previous failure: issue #42: needs_human: decision needed";
  assert.match(monitorDiagnostic({ kind: "needs_human", message: "needs_human: item_id" }).message,
    /decision.*waiting.*Open/);
  assert.match(monitorDiagnostic({ message: stalled }).message, /scan stalled.*out of date.*Check/);
  assert.match(monitorDiagnostic({ message: "TypeError: raw_id" }).message, /Issues.*failed.*out of date.*Check/);
  assert.equal(monitorDiagnostic({ message: stalled, kind: "failed_issues", stage: "candidate-load" }).key,
    monitorDiagnostic({ message: stalled }).key, "toast and status share one stalled diagnosis");
  const recovery = "Issues authority recovery is blocked: unreadable authority";
  assert.equal(monitorDiagnostic({ message: recovery }).key, monitorDiagnostic({ message: recovery, kind: "monitor" }).key);
  center.markAllRead();
  receive({ ...failure, message: "Issues scan stalled; last scan at 2026-11-09T00:01:00Z; previous failure: issue #42: needs_human: decision needed" });
  assert.equal(center.count(), 3);
  assert.equal(center.unreadCount(), 0, "stable stalled cause must not rearm unread");
  const stallRow = document.querySelector('[data-error-key*="scan_stall"]');
  assert.equal(stallRow.querySelector(".notification-center__count").textContent, "×2");
  receive({ ...failure, message: "Issues scan stalled; last scan at 2026-11-09T00:02:00Z; previous failure: issue #43: needs_human: decision needed" });
  assert.equal(center.count(), 4, "changed human decision remains actionable");
});

test("Issue #3922: every Issues notice names its project, so two project pages stay distinguishable", () => {
  const initialization = appSource.match(/const issueMonitorNotificationModel = createUiStateStore\(null\);[\s\S]*?\n {6}\}\);/)?.[0];
  const page = (projectTab) => {
    const { document } = parseHTML("<!doctype html><html><body></body></html>");
    globalThis.window = document.defaultView;
    const center = createNotificationCenter();
    center.mount(document.body);
    const receive = new Function("createUiStateStore", "notificationForTransition", "notificationCenter", "monitorDiagnostic", "monitorNoticeIdentity", "projectNoticeName", "ISSUES_SCREEN", "announceMonitorNotice", "activeProjectTab", `
      ${initialization}
      return event => { ${caseBlock(appSource, "issue_monitor_toast").replace('case "issue_monitor_toast":', '')} };
    `)(createUiStateStore, notificationForTransition, center, monitorDiagnostic, monitorNoticeIdentity, projectNoticeName, ISSUES, announce, () => projectTab);
    const sources = () => [...document.querySelectorAll(".notification-center__item")].map(row => row.querySelector(".notification-center__source")?.textContent);
    return { receive, sources };
  };
  const alpha = page({ title: "alpha", project_root: "/repos/alpha" });
  const beta = page({ title: "beta", project_root: "/repos/beta" });
  // Launch request, process exit (ordinary), needs_human (typed), and an error diagnostic.
  for (const target of [alpha, beta]) {
    target.receive({ kind: "issue_monitor_toast", level: "info", message: "Issues launch requested", issue_number: 3752 });
    target.receive({ kind: "issue_monitor_toast", level: "warn", message: "Process exited", issue_number: 3752 });
    target.receive({ kind: "issue_monitor_toast", level: "warn", message: "decide", issue_number: 3752, notification_transition: "needs_human" });
    target.receive({ kind: "issue_monitor_toast", level: "error", message: "Issues scan failed at candidate-load stage: offline", issue_number: 3752 });
  }
  for (const [target, name] of [[alpha, "alpha"], [beta, "beta"]]) {
    assert.deepEqual(target.sources(), Array(4).fill(`${name} #3752`), "every notice names its project beside its issue");
  }
  // AC-3: a missing project name leaves the issue alone; a host-wide notice names this machine.
  const unnamed = page(null);
  unnamed.receive({ kind: "issue_monitor_toast", level: "info", message: "Issues launch requested", issue_number: 7 });
  assert.deepEqual(unnamed.sources(), ["#7"]);
  alpha.receive({ kind: "issue_monitor_toast", level: "info", message: "Update ready", host_notice: true });
  assert.equal(alpha.sources()[0], "This machine", "host notices are not attributed to a project");
});

// --- T-017: completion / attention / board-mention seams (FR-011, Sc 3, Sc 7) ---

test("desktop intents have no duplicate in-app history or toast fan-out", () => {
  const block = caseBlock(appSource, "project_notification");
  assert.match(block, /projectNotificationModel\.update\(\(\) => \(\{ \.\.\.event\.notification, silent: event\.silent \}\)\)/);
  assert.match(appSource, /projectNotificationModel\.subscribe\([\s\S]*?agentCompletionNotifier\.handleIntent\(notice\)/);
  assert.match(block, /event\.notification\?\.project_key === routeProjectKey/);
  assert.doesNotMatch(block, /notificationCenter\.record|alertsToasts\.push|showAgentCompletionToast/);
});

test("attention keeps lifetimes and uses the controller key for Issue error grouping and recovery", () => {
  const body = functionBody(appSource, "showAttentionToast");
  assert.match(
    body,
    /flavor === "error" \? 0 : flavor === "done" \? 8_000 : 14_000/,
    "attention lifetimes preserved",
  );
  assert.match(body, /id:\s*notice\.id/, "controller owns Issue/window identity");
  assert.match(body, /notificationCenter\.recordSurfaceNotice\(\{ key: notice\.id/);
  assert.match(appSource, /applyStatus\(state\.id, state\.status, state\.detail, state\.kind, state\.retryable\)/);
  assert.match(appSource, /projectKey: windowContext\?\.tab\.project_key/);
  assert.match(appSource, /notificationCenter\.removeNotice\(id\)/);
  assert.match(body, /showNoticeCard\(/);
  const calls = recordCalls(body);
  assert.equal(calls.length, 1);
  assert.match(calls[0], /kind:\s*"attention"/);
  assert.match(body, /onActivate:\s*\(\)\s*=>\s*frameWindow\(notice\.windowId\)/, "jump-to window preserved");
});

test("authoritative snapshots prune attention before rendering, independently of mounted windows (Issue #6659)", () => {
  const body = functionBody(appSource, "renderAppState");
  const prune = body.match(/for \(const windowId of windowRuntimeStateMap\.keys\(\)\) \{([\s\S]*?)\n {12}\}/)?.[1];
  assert.ok(prune, "all observed runtime windows must participate in snapshot cleanup");
  assert.match(body, /const currentWindowIds = allProjectWindowIdSet\(\)/);
  assert.match(prune, /if \(currentWindowIds\.has\(windowId\)\) continue/);
  assert.match(prune, /agentAttentionToaster\.forgetWindow\(windowId\)/);
  assert.match(prune, /alertsToasts\.dismiss\(`attention-\$\{windowId\}`\)/);
  assert.match(prune, /windowRuntimeStateMap\.delete\(windowId\)/);
  assert.doesNotMatch(prune, /windowMap|notificationCenter/);
  assert.ok(body.indexOf(prune) < body.indexOf("if (incomingRuntimeStatus)"), "Hub catalog removal also prunes attention");
  assert.ok(body.indexOf(prune) < body.indexOf("applyStatus(window.id"));
});

test("board mention keeps its 8s alert and records history at the pushAlertToast seam", () => {
  // Controller side (board-logs-surface.js) is untouched: still fires the
  // same singleton 8s notice through the injected pushAlertToast seam.
  assert.match(boardLogsSource, /id:\s*"board-mention",\s*\n\s*level:\s*"info"/);
  assert.match(boardLogsSource, /timeoutMs:\s*8000/);
  // Display side (app.js) fans the same notice out to alerts + history.
  const seam = appSource.match(/pushAlertToast:\s*\(notice\)\s*=>\s*\{[\s\S]*?\n\s*\},/)?.[0];
  assert.ok(seam, "pushAlertToast seam is a block that fans out");
  assert.match(seam, /showNoticeCard\(\{ \.\.\.notice, onActivate: \(\) => notificationCenter\.activate\(id\) \}\)/);
  const calls = recordCalls(seam);
  assert.equal(calls.length, 1);
  assert.match(calls[0], /kind:\s*"board-mention"/);
});

test("history records are additive: every record() passes a kind and the controllers stay untouched (FR-016)", () => {
  for (const call of recordCalls(appSource)) {
    assert.match(call, /kind:\s*"[a-z-]+"/, `record() without a kind: ${call}`);
  }
  // The controllers never learn about the center.
  assert.doesNotMatch(completionSource, /notificationCenter|notification-center/);
  assert.doesNotMatch(boardLogsSource, /notificationCenter|notification-center/);
  assert.doesNotMatch(completionSource, /runningStartedAt|minRunningMs/);
});

// --- T-019: non-regression note (FR-011) ---

test("issue_monitor_toast is never coalesced by the receive dispatcher (history must see every event)", () => {
  assert.equal(DEFAULT_COALESCE_KINDS.has("issue_monitor_toast"), false);
  assert.equal(DEFAULT_COALESCE_KINDS.has("issue_monitor_status"), true, "status stays latest-wins");
});

// --- FR-017: surface error seams into the Issue surface ---

test("app.js reports Issue-surface errors to the center and renders nothing in the surface (FR-017)", () => {
  const call = appSource.match(/createKnowledgeKanbanSurface\(\{[\s\S]*?\n {6}\}\);/)?.[0];
  assert.ok(call, "createKnowledgeKanbanSurface call found");
  assert.match(call, /reportSurfaceError:\s*\(error\)\s*=>\s*notificationCenter\.recordError\(\{ category: "info", condition: true, target: ISSUES_SCREEN, \.\.\.error, projectRoot: activeProjectTab\(\)\?\.project_root \}\)/);
  assert.match(call, /resolveSurfaceError:\s*\(key\)\s*=>\s*notificationCenter\.resolveError\(key, activeProjectTab\(\)\?\.project_root\)/);
  // User ruling 2026-09-04: errors are read in ONE place. The Issue surface
  // gets no indicator and therefore no jump-to-center seam.
  assert.doesNotMatch(call, /openNotificationCenter/);
  assert.doesNotMatch(kanbanSource, /surface-error-indicator/);
});

// --- 選別（どの窓が通知を生むか）: user ruling 2026-09-04 ---

test("runtime frames retain the agent-only in-app toaster, without OS authority", () => {
  const body = functionBody(appSource, "applyStatus");
  assert.match(body, /presetSupportsWaitingStatus\(windowData\.preset\)/);
  assert.match(body, /agentAttentionToaster\.handleRuntimeState\(/);
  assert.doesNotMatch(body, /agentCompletionNotifier/);
  assert.doesNotMatch(appSource, /agentCompletionNotifier\.(reset|forgetWindow|handleRuntimeState)\(/);
});
