// SPEC #3206 — what a page itself records in the notification center
// (FR-017, FR-038). app.js is not importable in node, so the seams are pinned
// as source contracts (the repo convention for app.js wiring); the center is
// covered by notification-center.test.mjs, gwt's list by notice-list.test.mjs.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { DEFAULT_COALESCE_KINDS } from "../socket-receive-dispatcher.js";
import { createUiStateStore } from "../ui-state-store.js";
import { windowCommandErrorPresentation } from "../window-command-error.js";

const here = dirname(fileURLToPath(import.meta.url));
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");
const kanbanSource = readFileSync(resolve(here, "../knowledge-kanban-surface.js"), "utf8");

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
  // Issue #9048: keys typed while a window starts show one passing card.
  for (let key = 0; key < 3; key += 1) {
    receive({ kind: "window_command_error", id: "agent-2", operation: "input_while_starting", message: "the window is still starting" });
  }
  assert.equal(records.length, 1, "no failure is recorded");
  const starting = alerts.slice(1);
  assert.deepEqual([...new Set(starting.map(({ id }) => id))], ["window-command:agent-2:input_while_starting"]);
  assert.deepEqual([...new Set(starting.map(({ level, timeoutMs }) => `${level} ${timeoutMs}`))], ["info 10000"]);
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

// Issue #8522: the center never infers a category, so a source that names none
// would silently turn a decision into information.
test("every notice app.js records names its category", () => {
  const calls = ["record", "recordSurfaceNotice", "recordError"].flatMap(method => recordCalls(appSource, method));
  assert.ok(calls.length >= 5, `expected every record path (got ${calls.length})`);
  for (const call of calls) assert.match(call, /\bcategory\b/, `no category: ${call}`);
});

// --- T-017: completion / attention / board-mention seams (FR-011, Sc 3, Sc 7) ---

test("desktop intents have no duplicate in-app history or toast fan-out", () => {
  const block = caseBlock(appSource, "project_notification");
  assert.match(block, /projectNotificationModel\.update\(\(\) => \(\{ \.\.\.event\.notification, silent: event\.silent \}\)\)/);
  assert.match(appSource, /projectNotificationModel\.subscribe\([\s\S]*?agentCompletionNotifier\.handleIntent\(notice\)/);
  assert.match(block, /event\.notification\?\.project_key === routeProjectKey/);
  assert.doesNotMatch(block, /notificationCenter\.record|alertsToasts\.push|showAgentCompletionToast/);
});

test("authoritative snapshots prune runtime states before rendering, independently of mounted windows (Issue #6659)", () => {
  const body = functionBody(appSource, "renderAppState");
  const prune = body.match(/for \(const windowId of windowRuntimeStateMap\.keys\(\)\) \{([\s\S]*?)\n {12}\}/)?.[1];
  assert.ok(prune, "all observed runtime windows must participate in snapshot cleanup");
  assert.match(body, /const currentWindowIds = allProjectWindowIdSet\(\)/);
  assert.match(prune, /if \(currentWindowIds\.has\(windowId\)\) continue/);
  assert.match(prune, /windowRuntimeStateMap\.delete\(windowId\)/);
  assert.doesNotMatch(prune, /windowMap|notificationCenter/);
  assert.ok(body.indexOf(prune) < body.indexOf("if (incomingRuntimeStatus)"), "Hub catalog removal also prunes them");
  assert.ok(body.indexOf(prune) < body.indexOf("applyStatus(window.id"));
});

// --- T-019: non-regression note (FR-011) ---

test("issue_monitor_toast is never coalesced by the receive dispatcher (a registration hears every answer)", () => {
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


