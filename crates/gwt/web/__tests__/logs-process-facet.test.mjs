// SPEC-2019 Amendment 2026-05-20 — Process kind facet behavior tests.
//
// Selector options and two-way binding are exercised in logs-scope-facet.test.mjs.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
// SPEC-3064 Phase 3 (E6c): the Logs renderers moved from app.js into
// board-logs-surface.js; source-pattern asserts scan both files so the
// dispatcher case arms (app.js) and the moved renderers stay covered.
const boardLogsSurfaceSource = readFileSync(
  resolve(here, "../board-logs-surface.js"),
  "utf8",
);
const appSource = [
  readFileSync(resolve(here, "../app.js"), "utf8"),
  boardLogsSurfaceSource,
].join("\n");
const indexSource = readFileSync(resolve(here, "../index.html"), "utf8");


async function importBoardLogsSurface() {
  const source = boardLogsSurfaceSource.replace(
    'from "/board-surface.js"',
    `from "${pathToFileURL(resolve(here, "../board-surface.js")).href}"`,
  ).replace('from "/ui-state-store.js"',
    `from "${pathToFileURL(resolve(here, "../ui-state-store.js")).href}"`).replace('from "/react/islands.js"',
    `from "${pathToFileURL(resolve(here, "../react/islands.js")).href}"`);
  return import(
    `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`
  );
}

function createLogsSurface(createBoardLogsSurface) {
  let activeProjectScope = "scope-alpha";
  const surface = createBoardLogsSurface({
    send() {},
    createNode() {},
    createKnowledgeMarkdownBody() {},
    windowMap: new Map(),
    focusWindowLocally() {},
    pushAlertToast() {},
    sendWindowFocus() {},
    focusOrSpawnPreset() {},
    activeWorkspace: () => ({ windows: [] }),
    activeProjectTab: () => ({ project_scope: activeProjectScope }),
    projectWindowContextById: () => ({ tab: { project_scope: activeProjectScope } }),
    getActiveWorkProjection: () => null,
  });
  return {
    surface,
    selectProject(projectScope) {
      activeProjectScope = projectScope;
    },
  };
}

test("Logs window state seeds processKind alongside severity/query", () => {
  // `ensureLogState` must initialize the new facet so existing call sites
  // that read `state.processKind` never see `undefined`.
  assert.match(
    appSource,
    /ensureLogState[\s\S]+processKind:\s*""/,
    "ensureLogState should initialize processKind to ''",
  );
});

test("filteredLogEntries AND-combines processKind with severity + query", () => {
  // The filter must consult logMatchesProcessKind in addition to the
  // existing severity rank + keyword query — otherwise the chip cannot
  // narrow the visible entries.
  assert.match(appSource, /function filteredLogEntries\(state\)/);
  assert.match(
    appSource,
    /logMatchesProcessKind\(entry,\s*processKind\)/,
    "filteredLogEntries must call logMatchesProcessKind",
  );
  assert.match(
    appSource,
    /function logMatchesProcessKind\(entry,\s*processKind\)/,
    "helper logMatchesProcessKind must exist",
  );
  assert.match(
    appSource,
    /String\(fields\.kind\s*\|\|\s*""\)\s*===\s*processKind/,
    "helper compares entry.fields.kind to the selected processKind",
  );
});

test("index.html does not duplicate the Logs window scaffold", () => {
  assert.doesNotMatch(
    indexSource,
    /logs-process-kind-select/,
    "logs filter bar must not be defined in index.html",
  );
});

test("broadcast live logs append only to the Logs state with matching project scope", async () => {
  const { createBoardLogsSurface } = await importBoardLogsSurface();
  const { surface, selectProject } = createLogsSurface(createBoardLogsSurface);

  selectProject("scope-alpha");
  const alphaState = surface.ensureLogState("logs-alpha");
  selectProject("scope-beta");
  const betaState = surface.ensureLogState("logs-beta");
  const betaEntry = {
    id: "beta-event",
    project_scope: "scope-beta",
    severity: "info",
    source: "gwt",
    message: "beta-only",
  };

  surface.applyBoardLogsReceiveEvent({
    kind: "log_entry_appended",
    entry: betaEntry,
  });

  assert.deepEqual(
    alphaState.entries,
    [],
    "a project-scoped broadcast must not contaminate another project's Logs state",
  );
  assert.deepEqual(betaState.entries, [betaEntry]);
});

test("unscoped machine live logs do not append to project Logs states", async () => {
  const { createBoardLogsSurface } = await importBoardLogsSurface();
  const { surface, selectProject } = createLogsSurface(createBoardLogsSurface);

  selectProject("scope-alpha");
  const alphaState = surface.ensureLogState("logs-alpha");
  selectProject("scope-beta");
  const betaState = surface.ensureLogState("logs-beta");

  surface.applyBoardLogsReceiveEvent({
    kind: "log_entry_appended",
    entry: {
      id: "machine-event",
      severity: "warn",
      source: "gwtd",
      message: "machine-scoped only",
    },
  });

  assert.deepEqual(alphaState.entries, []);
  assert.deepEqual(betaState.entries, []);
});
