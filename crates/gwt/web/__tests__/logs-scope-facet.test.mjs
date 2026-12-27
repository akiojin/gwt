// SPEC #1924 T-614 — Project / Global Logs scope facet contract.
//
// Keep scope selection orthogonal to the existing severity, query, and
// process facets. The live-event isolation regression is covered separately
// in logs-process-facet.test.mjs; this file owns the selector, request, and
// Project-vs-Global semantics.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

const here = dirname(fileURLToPath(import.meta.url));
const logsSurfaceSource = readFileSync(
  resolve(here, "../logs-surface.js"),
  "utf8",
);
const appCssSource = readFileSync(
  resolve(here, "../styles/app.css"),
  "utf8",
);

const importLogsSurface = () => import("../logs-surface.js");

function createNode(document, tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function createFixture(createLogsSurface, options = {}) {
  const { document, window } = parseHTML(`
    <html>
      <body>
        <div class="workspace-window">
          <div class="window-body"></div>
        </div>
      </body>
    </html>
  `);
  // linkedom exposes HTMLSelectElement.value as getter-only, while the real
  // browser API is writable and renderLogs synchronizes select state through
  // assignments. Restore that browser contract for this behavioral fixture.
  const selectPrototype = Object.getPrototypeOf(document.createElement("select"));
  const selectValue = Object.getOwnPropertyDescriptor(selectPrototype, "value");
  Object.defineProperty(selectPrototype, "value", {
    configurable: true,
    get() {
      return this.__testValue ?? selectValue?.get?.call(this) ?? "";
    },
    set(value) {
      this.__testValue = String(value);
    },
  });
  const windowElement = document.querySelector(".workspace-window");
  const body = windowElement.querySelector(".window-body");
  const sent = [];
  let activeProjectScope = "project-alpha";
  let windowProjectScope = "project-alpha";
  const surface = createLogsSurface({
    send(message) {
      sent.push(message);
      return options.delivery?.();
    },
    windowMap: new Map([["logs-1", windowElement]]),
    focusWindowLocally() {},
    sendWindowFocus() {},
    focusOrSpawnPreset() {},
    projectWindowContextById: () => ({ tab: { project_scope: windowProjectScope } }),
    ...options,
  });
  return {
    body,
    sent,
    surface,
    window,
    setActiveProjectScope(value) {
      activeProjectScope = value;
    },
    setWindowProjectScope(value) {
      windowProjectScope = value;
    },
  };
}

function chooseScope(body, window, scope) {
  body.querySelector(`[data-log-scope="${scope}"]`).dispatchEvent(new window.Event("click", { bubbles: true }));
}

test("Logs process selector reflects the model and changes the visible entries", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { surface, body, window } = createFixture(createLogsSurface);
  const state = surface.ensureLogState("logs-1");
  state.processKind = "git";
  state.entries = ["git", "gh"].map(kind => ({
    id: kind, project_scope: "project-alpha", message: kind, severity: "info", fields: { kind },
  }));
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  const selector = body.querySelector(".logs-process-kind-select");
  assert.deepEqual(Array.from(selector.options, option => [option.value, option.textContent]), [
    ["", "All processes"], ["messages", "Messages between agents"], ["gh", "GitHub"], ["git", "Git"], ["docker", "Docker"], ["agent", "Tasks and PM"], ["runner", "Search index"],
  ]);
  assert.equal(selector.value, "git");
  assert.equal(body.querySelector(".logs-entry-message").textContent, "git");
  selector.value = "gh";
  selector.dispatchEvent(new window.Event("change", { bubbles: true }));
  assert.equal(state.processKind, "gh");
  assert.equal(body.querySelector(".logs-entry-message").textContent, "gh");
});

test("Logs scope selector exposes Project and Global and sends its state in load requests", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, sent, surface, window } = createFixture(createLogsSurface);

  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);

  assert.deepEqual(
    Array.from(body.querySelectorAll("[data-log-scope]"), (button) => [
      button.dataset.logScope, button.textContent, button.getAttribute("aria-pressed"),
    ]),
    [
      ["project", "Project logs", "true"],
      ["global", "gwt logs", "false"],
      ["commands", "Commands", "false"],
    ],
  );

  const state = surface.ensureLogState("logs-1");
  assert.equal(state.scope, "project", "Project is the safe default scope");
  assert.equal(sent[0]?.kind, "load_logs");
  assert.equal(sent[0]?.id, "logs-1");
  assert.equal(sent[0]?.scope, "project");

  surface.applyLogsReceiveEvent({
    kind: "log_entries",
    id: "logs-1",
    entries: [],
  });
  chooseScope(body, window, "global");

  assert.equal(state.scope, "global");
  assert.equal(sent.at(-1)?.kind, "load_logs");
  assert.equal(sent.at(-1)?.id, "logs-1");
  assert.equal(sent.at(-1)?.scope, "global");
});

// logs-window FR-010, AC-007.
test("what asks for gwt's own log gets it, in a new window and in an open one", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const shown = [];
  const { body, sent, surface } = createFixture(createLogsSurface, { focusOrSpawnPreset: preset => shown.push(preset) });
  surface.openMachineLog();
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  assert.deepEqual(shown, ["logs"]);
  assert.equal(sent.find(message => message.kind === "load_logs").scope, "global");
  assert.equal(surface.ensureLogState("logs-2").scope, "project", "only that window");
  surface.openMachineLog();
  assert.equal(surface.ensureLogState("logs-2").scope, "global");
});

test("Project and Global modes accept mutually exclusive live log scopes", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { surface } = createFixture(createLogsSurface);
  const projectState = surface.ensureLogState("logs-project");
  const globalState = surface.ensureLogState("logs-global");
  projectState.scope = "project";
  globalState.scope = "global";

  const projectEntry = {
    id: "project-entry",
    project_scope: "project-alpha",
    severity: "info",
    source: "gwt",
    message: "project event",
    fields: { nested: { value: "original" } },
  };
  const otherProjectEntry = {
    ...projectEntry,
    id: "other-project-entry",
    project_scope: "project-beta",
  };
  const globalEntry = {
    id: "global-entry",
    severity: "info",
    source: "gwtd",
    message: "machine event",
  };

  for (const entry of [projectEntry, otherProjectEntry, globalEntry]) {
    surface.applyLogsReceiveEvent({ kind: "log_entry_appended", entry });
  }

  assert.deepEqual(
    projectState.entries,
    [projectEntry],
    "Project mode accepts only its matching project_scope",
  );
  assert.deepEqual(
    globalState.entries,
    [globalEntry],
    "Global mode accepts only entries without project_scope",
  );
  projectEntry.fields.nested.value = "mutated";
  assert.equal(projectState.entries[0].fields.nested.value, "original",
    "live receipts must detach nested payload data");
  surface.applyLogsReceiveEvent({ kind: "log_entry_appended", entry: globalEntry });
  assert.equal(globalState.entries.length, 2, "equal-valued live receipts still append");

  surface.requestLogs("logs-project");
  const pendingScope = projectState.pendingScope;
  projectState.error = "retained error";
  projectState.selectedEntryId = projectEntry.id;
  surface.applyLogsReceiveEvent({ kind: "log_entry_appended", entry: projectEntry });
  assert.equal(projectState.loading, true, "live receipts do not settle snapshot requests");
  assert.equal(projectState.pendingScope, pendingScope);
  assert.equal(projectState.error, "retained error");
  assert.equal(projectState.selectedEntryId, projectEntry.id);
});

test("a Project reload refreshes the window scope after project migration", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, sent, surface, setWindowProjectScope } = createFixture(
    createLogsSurface,
  );
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  const state = surface.ensureLogState("logs-1");
  assert.equal(state.projectScope, "project-alpha");

  setWindowProjectScope("project-migrated");
  surface.requestLogs("logs-1");

  assert.equal(state.projectScope, "project-migrated");
  assert.equal(sent.at(-1)?.scope, "project");
});

for (const responseKind of ["log_entries", "log_error"]) {
  test(`scope changes during an in-flight request discard stale ${responseKind} and reload`, async () => {
    const { createLogsSurface } = await importLogsSurface();
    const { body, sent, surface, window } = createFixture(createLogsSurface);
    surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
    chooseScope(body, window, "global");
    assert.equal(sent.length, 1, "keep one request in flight");

    surface.applyLogsReceiveEvent({
      kind: responseKind, id: "logs-1", message: "stale project error",
      entries: [{ id: 1, project_scope: "project-alpha", severity: "info", message: "stale project snapshot" }],
    });
    assert.equal(sent.length, 2, "the latest selection must be requested after the old response");
    assert.equal(sent.at(-1).scope, "global");
    const state = surface.ensureLogState("logs-1");
    assert.deepEqual(state.entries, []);
    assert.equal(state.error, "");
    assert.equal(state.loading, true);

    surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
    assert.equal(state.loading, false);
    if (responseKind === "log_error") {
      const message = '<img src=x onerror="window.unexpected = true">';
      const search = body.querySelector(".logs-search-input");
      state.query = "retained query";
      state.entries = [{ id: 8, severity: "info", message: "retained query", fields: {} }];
      state.selectedEntryId = 8;
      const entries = state.entries;
      for (let receipt = 0; receipt < 2; receipt++) {
        surface.requestLogs("logs-1");
        surface.applyLogsReceiveEvent({ kind: "log_error", id: "logs-1", message });
        assert.equal(state.loading, false);
        assert.equal(state.error, message, "same-valued errors still settle each request");
        assert.equal(body.querySelector(".logs-status").textContent, message);
        assert.equal(body.querySelector(".logs-status img"), null, "error text is never HTML");
        assert.equal(state.entries, entries);
        assert.equal(state.selectedEntryId, 8);
        assert.equal(state.scope, "global");
        assert.equal(body.querySelector(".logs-search-input"), search);
        assert.equal(search.value, "retained query");
      }
      surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries });
      assert.equal(state.error, "");
      assert.equal(body.querySelector(".logs-status").textContent, "1 visible / 1 total");
    }
  });
}

test("pending Project reload uses its owning window scope after another tab becomes active", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, sent, surface, window, setActiveProjectScope } = createFixture(createLogsSurface);
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
  for (const scope of ["global", "project"]) {
    chooseScope(body, window, scope);
  }
  setActiveProjectScope("project-beta");
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
  assert.equal(sent.at(-1).scope, "project");
  assert.equal(surface.ensureLogState("logs-1").projectScope, "project-alpha");
});

test("scope composes with severity, query, and process filters", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, surface } = createFixture(createLogsSurface);
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  const state = surface.ensureLogState("logs-1");
  state.scope = "project";
  state.severity = "warn";
  state.query = "needle";
  state.processKind = "git";

  const entry = (id, overrides = {}) => ({
    id,
    project_scope: "project-alpha",
    severity: "warn",
    source: "gwt",
    message: "needle",
    fields: { kind: "git" },
    ...overrides,
  });
  surface.applyLogsReceiveEvent({
    kind: "log_entries",
    id: "logs-1",
    entries: [
      entry("matching-all-facets"),
      entry("wrong-scope", { project_scope: "project-beta" }),
      entry("below-severity", { severity: "info" }),
      entry("wrong-query", { message: "haystack" }),
      entry("wrong-process", { fields: { kind: "docker" } }),
      entry("unscoped-machine", { project_scope: undefined }),
    ],
  });

  const visibleRows = Array.from(body.querySelectorAll(".logs-entry"));
  assert.equal(visibleRows.length, 1);
  assert.match(visibleRows[0].textContent, /needle/);
});

test("Logs chrome is backed by Operator tokens", () => {
  const rule = appCssSource.match(/\n\.logs-search-input\s*\{([^}]*)\}/)?.[1];
  assert.ok(rule, "the Logs input chrome must remain defined");
  assert.match(rule, /border-radius:\s*var\(--radius-sm\)/);
  assert.match(rule, /border:\s*1px solid var\(--color-border-strong\)/);
  assert.match(rule, /background:\s*var\(--color-field\)/);
  assert.match(rule, /color:\s*var\(--color-text\)/);
});

test("Logs snapshots and live appends retain the latest 1000 entries without extending the payload", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { surface } = createFixture(createLogsSurface);
  const entries = Array.from({ length: 1002 }, (_, id) => ({
    id, project_scope: "project-alpha", severity: "info", message: `log-${id}`,
  }));
  entries.at(-1).fields = { context: { label: "original" } };
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries });
  const state = surface.ensureLogState("logs-1");
  assert.equal(state.entries.length, 1000);
  assert.deepEqual(state.entries.map(entry => entry.id), entries.slice(2).map(entry => entry.id));
  entries.at(-1).message = "changed by caller";
  entries.at(-1).fields.context.label = "changed by caller";
  assert.equal(state.entries.at(-1).message, "log-1001");
  assert.equal(state.entries.at(-1).fields.context.label, "original");

  surface.applyLogsReceiveEvent({
    kind: "log_entry_appended",
    entry: { ...entries[0], id: 1002, message: "latest" },
  });
  assert.equal(state.entries.length, 1000);
  assert.equal(state.entries[0].id, 3);
  assert.equal(state.entries.at(-1).id, 1002);
  assert.equal(entries.length, 1002, "receiving live output must not extend the snapshot payload");
  assert.equal(entries.at(-1).id, 1001);
});

// Issue #8121: a startup burst of live log events rebuilt the whole 1,000-row
// timeline once per event and blocked the page for seconds.
test("a burst of live log entries renders the timeline once per frame", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const frames = [];
  const { body, surface } = createFixture(createLogsSurface, {
    scheduleFrame: callback => { frames.push(callback); return () => {}; },
  });
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
  for (let id = 1; id <= 50; id += 1) {
    surface.applyLogsReceiveEvent({ kind: "log_entry_appended", entry: {
      id, project_scope: "project-alpha", severity: "info", source: "gwt", message: `event ${id}`,
    } });
  }
  assert.equal(surface.ensureLogState("logs-1").entries.length, 50, "state is current before the frame");
  assert.equal(frames.length, 1, "one frame covers the whole burst");
  assert.equal(body.querySelectorAll(".logs-entry").length, 0);
  frames.shift()();
  assert.equal(body.querySelectorAll(".logs-entry").length, 50);
  const previousFirst = body.querySelector(".logs-entry");
  surface.applyLogsReceiveEvent({ kind: "log_entry_appended", entry: {
    id: 51, project_scope: "project-alpha", severity: "info", source: "gwt", message: "event 51",
  } });
  assert.equal(frames.length, 1, "a later entry schedules the next frame");
  frames.shift()();
  assert.ok(body.querySelectorAll(".logs-entry")[1] === previousFirst,
    "prepending a log preserves the existing row for the same entry");
});

// Issue #5016 AC-14: the transport drops live Logs appends under queue
// pressure and then sends one `log_stream_gap`. The surface must re-read the
// Logs slice for every open Logs window. A window whose load is still in flight re-reads once it settles.
test("log_stream_gap re-reads every open Logs slice", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, sent, surface } = createFixture(createLogsSurface);

  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
  const inFlight = surface.ensureLogState("logs-2");
  inFlight.scope = "global";
  surface.requestLogs("logs-2");
  sent.length = 0;

  const requests = () => sent.map((message) => [message.kind, message.id, message.scope]);
  for (let gap = 0; gap < 5; gap += 1) {
    surface.applyLogsReceiveEvent({ kind: "log_stream_gap" });
  }
  assert.deepEqual(requests(), [["load_logs", "logs-1", "project"]],
    "repeated gaps never stack a second read on one that is in flight");
  assert.equal(surface.ensureLogState("logs-1").loading, true);

  const recovered = [{ id: "recovered", severity: "info", source: "gwt", message: "recovered" }];
  for (const id of ["logs-1", "logs-2"]) {
    surface.applyLogsReceiveEvent({ kind: "log_entries", id, entries: recovered });
    assert.deepEqual(surface.ensureLogState(id).entries.map((entry) => entry.id), ["recovered"]);
  }
  assert.deepEqual(requests().slice(1), [
    ["load_logs", "logs-1", "project"],
    ["load_logs", "logs-2", "global"],
  ], "gaps during a read cost one more read after it settles");
  for (const id of ["logs-1", "logs-2"]) {
    surface.applyLogsReceiveEvent({ kind: "log_entries", id, entries: recovered });
    assert.equal(surface.ensureLogState(id).loading, false);
  }
  assert.equal(sent.length, 3, "recovery settles instead of looping");
});

test("log_stream_gap keeps unread alerts and counts the ones it recovers", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, surface } = createFixture(createLogsSurface);
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  const state = surface.ensureLogState("logs-1");
  const receive = (event) => surface.applyLogsReceiveEvent(event);
  const entry = (id, severity, second) => ({
    id, severity, source: "gwt", message: `event ${second}`, project_scope: "project-alpha",
    timestamp: `2026-12-23T00:00:${String(second).padStart(2, "0")}Z`,
  });
  const skippedLines = { ...entry(900, "warn", 50), source: "gwt_core::logging::reader", message: "Skipped 1 malformed line" };
  receive({ kind: "log_entries", id: "logs-1", entries: [entry(1, "error", 1), entry(2, "info", 2)] });
  assert.equal(state.unreadAlerts, 0, "opening the window reads the existing alerts");
  receive({ kind: "log_entry_appended", entry: entry(7, "error", 3) });
  receive({ kind: "log_entry_appended", entry: skippedLines });
  assert.equal(state.unreadAlerts, 2);

  // The snapshot holds the alert at 3s under its on-disk id, and the dropped one at 4s.
  const snapshot = [entry(1, "error", 1), entry(2, "info", 2), entry(3, "error", 3), entry(4, "warn", 4)];
  for (let round = 0; round < 3; round += 1) {
    receive({ kind: "log_stream_gap" });
    receive({ kind: "log_entries", id: "logs-1", entries: snapshot });
    receive({ kind: "log_entry_appended", entry: skippedLines });
    assert.equal(state.unreadAlerts, 3, "one recovered alert joins the two unread ones, once");
  }

  receive({ kind: "log_stream_gap" });
  receive({ kind: "log_entries", id: "logs-1", entries: [entry(9, "info", 40)] });
  assert.ok(state.unreadAlerts >= 1, "a gap alone never marks alerts as read");

  surface.requestLogs("logs-1");
  receive({ kind: "log_entries", id: "logs-1", entries: snapshot });
  assert.equal(state.unreadAlerts, 0, "a requested reload still reads the alerts");
});

test("log_stream_gap during a scope change still discards the old scope reply", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, sent, surface, window } = createFixture(createLogsSurface);
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  chooseScope(body, window, "global");
  surface.applyLogsReceiveEvent({ kind: "log_stream_gap" });

  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1",
    entries: [{ id: 1, project_scope: "project-alpha", severity: "info", message: "old scope" }] });
  const state = surface.ensureLogState("logs-1");
  assert.deepEqual(state.entries, []);
  assert.equal(state.loading, true);
  assert.equal(sent.at(-1).scope, "global");
  const requested = sent.length;
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
  assert.equal(sent.length, requested, "the new scope read already covers the gap");
  assert.equal(state.loading, false);
});

// Issue #5016 T-LGRD: only a settled baseline can tell recovered alerts from
// old ones, and a read the user asked for wins over the automatic one.
async function logsGapFixture() {
  const { createLogsSurface } = await importLogsSurface();
  const fixture = createFixture(createLogsSurface);
  fixture.surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, fixture.body);
  const receive = (kind, fields = {}) =>
    fixture.surface.applyLogsReceiveEvent({ kind, id: "logs-1", ...fields });
  const alert = (id) => ({
    id, severity: "error", source: "gwt", message: `alert ${id}`, project_scope: "project-alpha",
    timestamp: `2026-12-23T00:00:0${id}Z`,
  });
  return { ...fixture, receive, alert, state: fixture.surface.ensureLogState("logs-1") };
}

test("a scope round trip during a gap re-read keeps old alerts read", async () => {
  const { body, receive, alert, state, window } = await logsGapFixture();
  const entries = [alert(1), alert(2), alert(3)];
  receive("log_entries", { entries });
  receive("log_stream_gap");
  for (const scope of ["global", "project"]) {
    chooseScope(body, window, scope);
  }
  receive("log_entries", { entries });
  assert.equal(state.entries.length, 3);
  assert.equal(state.unreadAlerts, 0);
});

test("a refresh during a gap re-read reads the alerts, and a failed refresh does not", async () => {
  const { receive, alert, state, surface } = await logsGapFixture();
  receive("log_entries", { entries: [] });
  receive("log_entry_appended", { entry: alert(1) });
  surface.requestLogs("logs-1");
  receive("log_error", { message: "unreadable" });
  receive("log_stream_gap");
  receive("log_entries", { entries: [alert(1)] });
  assert.equal(state.unreadAlerts, 1, "a refresh that failed read nothing");

  receive("log_stream_gap");
  surface.requestLogs("logs-1");
  receive("log_entries", { entries: [alert(1)] });
  assert.equal(state.unreadAlerts, 0);
});

test("a gap after a failed first load reads old alerts and keeps live ones unread", async () => {
  const failed = await logsGapFixture();
  failed.receive("log_error", { message: "unreadable" });
  failed.receive("log_stream_gap");
  failed.receive("log_entries", { entries: [failed.alert(1), failed.alert(2)] });
  assert.equal(failed.state.unreadAlerts, 0);

  const live = await logsGapFixture();
  live.receive("log_error", { message: "unreadable" });
  live.receive("log_entry_appended", { entry: live.alert(3) });
  live.receive("log_stream_gap");
  live.receive("log_entries", { entries: [1, 2, 3, 4].map(live.alert) });
  assert.equal(live.state.unreadAlerts, 2, "the live alert and the recovered one");

  const empty = await logsGapFixture();
  empty.receive("log_entries", { entries: [] });
  empty.receive("log_stream_gap");
  empty.receive("log_entries", { entries: [empty.alert(1)] });
  assert.equal(empty.state.unreadAlerts, 1, "an empty slice is still a baseline");
});

// The file copy of an alert and its live copy have unrelated ids and share the
// timestamp. Alerts repeat the same message, as they do in a real burst.
test("each alert counts once however its file and live copies interleave", async () => {
  let unread;
  const cases = {
    "a dropped alert is news although a live entry came first": [1, ({ file, live, gap }) => {
      file();
      gap();
      live(3);
      file(1, 3);
    }],
    "a live copy that arrives after its file copy is the same alert": [0, ({ file, live, gap, read }) => {
      file();
      gap();
      file(1);
      read();
      live(1);
    }],
    "a late live copy does not hide the next dropped alert": [1, ({ file, live, gap, read }) => {
      file();
      gap();
      file(1);
      live(1);
      read();
      gap();
      file(1, 2);
    }],
    "a read alert missing from one snapshot stays read in the next": [0, ({ file, live, gap, read }) => {
      file();
      gap();
      live(1);
      read();
      file();
      gap();
      file(1);
    }],
    "the notice of a broken line repeats after a requested read only": [1, ({ gap, read, file, notice, refresh }) => {
      file();
      notice(1);
      read();
      gap();
      file();
      notice(2);
      assert.equal(unread(), 0, "a gap re-read repeats a notice that was read");
      refresh();
      file();
      notice(4);
    }],
    "a repeated alert is a separate alert": [2, ({ file, live, gap }) => {
      file();
      gap();
      file(1);
      live(2);
    }],
    "a repeated alert that was read stays read": [0, ({ file, live, gap, read }) => {
      file();
      gap();
      file(1);
      live(2);
      read();
      gap();
      file(1, 2);
    }],
  };
  for (const [name, [expected, run]] of Object.entries(cases)) {
    const { receive, state, surface } = await logsGapFixture();
    unread = () => state.unreadAlerts;
    // Second 3 is an info entry, every other one an alert.
    const entry = (id, second) => ({
      id, severity: second === 3 ? "info" : "error", source: "gwt", message: "same", project_scope: "project-alpha",
      timestamp: `2026-12-23T00:00:00.00000${second}Z`,
    });
    let liveId = 100;
    run({
      file: (...seconds) => receive("log_entries", {
        entries: seconds.map((second, line) => entry(line + 1, second)),
      }),
      live: (second) => receive("log_entry_appended", { entry: entry((liveId += 1), second) }),
      gap: () => receive("log_stream_gap"),
      read: () => { while (state.unreadAlerts) surface.jumpToUnreadLogs("logs-1"); },
      refresh: () => surface.requestLogs("logs-1"),
      notice: (second) => receive("log_entry_appended", { entry: {
        ...entry((liveId += 1), second),
        source: "gwt_core::logging::reader", message: "Skipped 1 malformed line while reading log",
      } }),
    });
    assert.equal(state.unreadAlerts, expected, name);
  }
});

test("a gap re-read after a project migration reads the alerts of the new project", async () => {
  const { receive, alert, state, setWindowProjectScope } = await logsGapFixture();
  receive("log_entries", { entries: [alert(1)] });
  setWindowProjectScope("project-beta");
  receive("log_stream_gap");
  receive("log_error", { message: "unreadable" });
  receive("log_stream_gap");
  receive("log_entries", { entries: [{ ...alert(2), project_scope: "project-beta" }] });
  assert.equal(state.entries.length, 1);
  assert.equal(state.unreadAlerts, 0);
});

test("a gap while the window context is missing keeps the alerts unread", async () => {
  const { receive, alert, state, setWindowProjectScope } = await logsGapFixture();
  receive("log_entries", { entries: [] });
  receive("log_entry_appended", { entry: alert(1) });
  setWindowProjectScope("");
  receive("log_stream_gap");
  receive("log_entries", { entries: [alert(1)] });
  setWindowProjectScope("project-alpha");
  receive("log_stream_gap");
  receive("log_entries", { entries: [alert(1)] });
  assert.equal(state.unreadAlerts, 1);
});

// SPEC logs-window FR-014..FR-021.
async function recordsFixture(options) {
  const { createLogsSurface } = await importLogsSurface();
  const fixture = createFixture(createLogsSurface, { scheduleFrame: (callback) => callback(), ...options });
  fixture.surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, fixture.body);
  const receive = (kind, fields = {}) => fixture.surface.applyLogsReceiveEvent({ kind, id: "logs-1", ...fields });
  const record = (id, severity, fields = {}, extra = {}) => ({ id, severity, source: "gwt", message: `record ${id}`,
    project_scope: "project-alpha", timestamp: `2026-12-23T00:00:0${id}Z`, fields, ...extra });
  const click = (selector) => fixture.body.querySelector(selector)
    .dispatchEvent(new fixture.window.Event("click", { bubbles: true }));
  const rows = () => Array.from(fixture.body.querySelectorAll(".logs-entry"), (row) => row.dataset.logId);
  return { ...fixture, receive, record, click, rows, state: fixture.surface.ensureLogState("logs-1") };
}

test("a record opens under its own row, stays open while others arrive, and closes again", async () => {
  const { body, receive, record, click, rows } = await recordsFixture();
  receive("log_entries", { entries: [record(1, "info", { branch: "main" }, { detail: "more" }), record(2, "info")] });
  assert.deepEqual(rows(), ["2", "1"], "newest first");
  assert.ok(!body.querySelector(".logs-entry-more"), "nothing is open at first");
  click('[data-log-id="1"] .logs-entry-main');
  receive("log_entry_appended", { entry: record(3, "info") });
  const open = body.querySelectorAll(".logs-entry-more");
  assert.equal(open.length, 1);
  assert.match(open[0].closest('[data-log-id="1"]').textContent, /more[\s\S]*"branch": "main"/);
  assert.equal(body.querySelector('[data-log-id="1"] .logs-entry-main').getAttribute("aria-expanded"), "true");
  receive("log_stream_gap");
  receive("log_entries", { entries: [{ ...record(1, "info"), id: 71 }, { ...record(2, "info"), id: 72 }] });
  assert.equal(body.querySelector(".logs-entry.selected").dataset.logId, "71", "a new read gives the same record another id");
  click('[data-log-id="71"] .logs-entry-main');
  assert.ok(!body.querySelector(".logs-entry-more"));
});

// FR-015: scrolling goes by whole pixels, and a row is 55.4 pixels high.
test("an open record does not creep away over many arriving records", async t => {
  const { body, receive, record, click, window } = await recordsFixture();
  receive("log_entries", { entries: [record(1, "info"), record(2, "info")] });
  const timeline = body.querySelector(".logs-timeline");
  let scrolled = 0;
  Object.defineProperty(timeline, "scrollTop", { get: () => scrolled, set: value => { scrolled = Math.floor(value); } });
  const topOf = row => [...timeline.querySelectorAll(".logs-entry")].indexOf(row) * 55.4 - scrolled;
  const { prototype } = window.HTMLElement, own = Object.getOwnPropertyDescriptor(prototype, "getBoundingClientRect");
  Object.defineProperty(prototype, "getBoundingClientRect", { configurable: true, writable: true, value() { return { top: topOf(this) }; } });
  t.after(() => (own ? Object.defineProperty(prototype, "getBoundingClientRect", own) : delete prototype.getBoundingClientRect));
  click('[data-log-id="1"] .logs-entry-main');
  const top = () => topOf(body.querySelector('[data-log-id="1"]')), before = top();
  for (let id = 10; id < 110; id += 1) {
    receive("log_entry_appended", { entry: record(id, "info") });
    assert.ok(Math.abs(top() - before) <= 1, `after ${id - 9}: ${top() - before}`);
  }
  // A person who scrolls puts it somewhere else, and there it stays.
  scrolled -= 40;
  const moved = top();
  for (let id = 110; id < 130; id += 1) receive("log_entry_appended", { entry: record(id, "info") });
  assert.ok(Math.abs(top() - moved) <= 1);
});

test("each level button counts what it would show under the other filters", async () => {
  const { body, receive, record, click, rows, surface, state } = await recordsFixture();
  receive("log_entries", { entries: [record(1, "debug"), record(2, "info", { kind: "git" }),
    record(3, "warn", { kind: "git" }), record(4, "error"), record(5, "error", { kind: "git" })] });
  const counts = () => Array.from(body.querySelectorAll("[data-log-level]"), (button) => button.textContent);
  assert.deepEqual(counts(), ["All 5", "Info and up 4", "Warnings and up 3", "Errors only 2"]);
  state.processKind = "git";
  surface.renderLogs("logs-1");
  assert.deepEqual(counts(), ["All 3", "Info and up 3", "Warnings and up 2", "Errors only 1"]);
  click('[data-log-level="warn"]');
  assert.deepEqual(rows(), ["5", "3"]);
});

test("a failed command shows its exit code, and the copy holds the whole record", async () => {
  const copied = [];
  const { body, receive, record, click } = await recordsFixture({ copyText: async (text) => { copied.push(text); return true; } });
  receive("log_entries", { entries: [
    record(1, "info", { kind: "git", label: "git fetch", exit_code: 0, duration_ms: 1240 }),
    record(2, "info", { kind: "docker", label: "docker compose up", exit_code: 125, duration_ms: 15400 }),
    record(3, "error", { exit_code: 1 }, { detail: "no terminal" }),
  ] });
  const text = (id) => body.querySelector(`[data-log-id="${id}"]`).textContent;
  assert.match(text(1), /git fetch · 1\.2 s/);
  assert.doesNotMatch(text(1), /Exit code/);
  assert.match(text(2), /docker compose up · 15 sExit code 125/);
  assert.ok(!body.querySelector('[data-log-id="2"] .logs-copy-button'));
  click('[data-log-id="3"] .logs-copy-button');
  assert.deepEqual(copied, ['2026-12-23T00:00:03Z ERROR gwt\nrecord 3\nno terminal\n{\n  "exit_code": 1\n}']);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(body.querySelector('[data-log-id="3"] .logs-copy-button').textContent, "Copied");
});

test("the jump to an unread alert opens it even when the filters hide it", async () => {
  const { receive, record, click, body, state } = await recordsFixture();
  receive("log_entries", { entries: [record(1, "info")] });
  state.severity = "error";
  state.query = "nothing like this";
  receive("log_entry_appended", { entry: record(2, "warn") });
  assert.equal(body.querySelector(".logs-unread-button").textContent, "Next unread: 1 warning");
  click(".logs-unread-button");
  assert.equal(body.querySelector(".logs-entry.selected").dataset.logId, "2");
  assert.deepEqual([state.severity, state.query, state.unreadAlerts], ["debug", "", 0]);
});

// FR-019: one press, one alert.
test("the unread alerts are counted by kind and opened one by one, the oldest first", async () => {
  const { receive, record, click, body, state } = await recordsFixture();
  receive("log_entries", { entries: [record(1, "error")] });
  for (const [id, severity] of [[2, "warn"], [3, "info"], [4, "error"], [5, "error"]]) receive("log_entry_appended", { entry: record(id, severity) });
  const button = body.querySelector(".logs-unread-button");
  const opened = () => body.querySelector(".logs-entry.selected").dataset.logId;
  assert.equal(button.textContent, "Next unread: 2 errors, 1 warning");
  click(".logs-unread-button");
  assert.equal(opened(), "2");
  assert.equal(button.textContent, "Next unread: 2 errors");
  click(".logs-unread-button");
  assert.equal(opened(), "4");
  click(".logs-unread-button");
  assert.equal(opened(), "5");
  assert.equal(button.hidden, true);
  assert.equal(state.unreadAlerts, 0);
});

test("no records, no match and a failed read say different things", async () => {
  const { receive, record, click, body, rows, state, surface } = await recordsFixture();
  receive("log_entries", { entries: [] });
  assert.match(body.querySelector(".logs-empty").textContent, /No records yet/);
  assert.ok(!body.querySelector(".logs-empty button"));
  receive("log_entry_appended", { entry: record(1, "info") });
  state.query = "nothing like this";
  surface.renderLogs("logs-1");
  assert.match(body.querySelector(".logs-empty").textContent, /No matching records/);
  click(".logs-empty button");
  assert.deepEqual(rows(), ["1"]);
  state.entries = [];
  surface.requestLogs("logs-1");
  receive("log_error", { message: "The file cannot be read" });
  assert.ok(!body.querySelector(".logs-empty"));
  assert.equal(body.querySelector('.logs-status[role="alert"]').textContent, "The file cannot be read");
});

test("messages between agents stand among the project's records, never unread and never in gwt logs", async () => {
  const opened = [];
  const { receive, record, click, body, rows, state, surface } = await recordsFixture({ openIssue: (number) => opened.push(number) });
  receive("log_entries", { entries: [record(1, "info"), record(3, "info")] });
  const message = (id, second, extra) => ({ id, created_at: `2026-12-23T00:00:0${second}Z`, author: "Aster (Codex)", kind: "question", body: "Which file\n\nowns the list?", ...extra });
  receive("log_messages", { messages: [message("a", 2, { title: "Ownership", issue: 42 }), message("b", 4, { kind: "status", body: "The build is green." })] });
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.deepEqual(rows(), ["message-b", "3", "message-a", "1"], "in their place in time");
  const row = body.querySelector('[data-log-id="message-a"]');
  assert.match(row.textContent, /Aster \(Codex\).*Question: Ownership\. Which file owns the list\?/);
  assert.equal(state.unreadAlerts, 0);
  assert.ok(!body.querySelector('[data-log-id="message-b"] .logs-open-task'), "it is about no task");
  click('[data-log-id="message-a"] .logs-open-task');
  assert.deepEqual(opened, [42]);
  click('[data-log-id="message-a"] .logs-entry-main');
  assert.equal(body.querySelector('[data-log-id="message-a"] pre').textContent, "Which file\n\nowns the list?");
  // A repeated message changes its row instead of adding one.
  receive("log_messages", { messages: [message("b", 4, { kind: "status", body: "The build is red." })] });
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(rows().length, 4);
  assert.match(body.querySelector('[data-log-id="message-b"]').textContent, /Report: The build is red\./);
  state.processKind = "messages";
  surface.renderLogs("logs-1");
  assert.deepEqual(rows(), ["message-b", "message-a"]);
  state.processKind = "git";
  surface.renderLogs("logs-1");
  assert.deepEqual(rows(), []);
  state.processKind = "";
  receive("log_messages", { messages: [], error: "locked" });
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.match(body.querySelector('.logs-status[role="alert"]').textContent, /messages between agents could not be read: locked/);
  assert.equal(rows().length, 4, "what was read stays");
  click('[data-log-scope="global"]');
  receive("log_entries", { entries: [] });
  assert.deepEqual(rows(), []);
  assert.ok(!body.querySelector('.logs-process-kind-select option[value="messages"]'));
});

test("a link to one message opens it in the Logs, whatever the list showed", async () => {
  const shown = [];
  const { receive, record, body, state, surface } = await recordsFixture({ focusOrSpawnPreset: (preset) => shown.push(preset) });
  const settled = () => new Promise((resolve) => setTimeout(resolve, 40));
  const messages = ["a", "b"].map((id, index) => ({ id, created_at: `2026-12-23T00:00:0${index}Z`, author: "Aster", kind: "status", body: `Message ${id}` }));
  receive("log_entries", { entries: [record(1, "info")] });
  // The Logs were just opened by the link: the message arrives after it.
  surface.focusLogMessage("a");
  assert.deepEqual(shown, ["logs"]);
  receive("log_messages", { messages });
  await settled();
  assert.equal(body.querySelector(".logs-entry.selected").dataset.logId, "message-a");
  state.severity = "error";
  surface.focusLogMessage("b");
  await settled();
  assert.equal(state.severity, "debug");
  assert.equal(body.querySelector(".logs-entry.selected").dataset.logId, "message-b");
  // gwt's own logs hold no messages, so the project's are read again first.
  surface.renderLogs("logs-1");
  body.querySelector('[data-log-scope="global"]').click();
  receive("log_entries", { entries: [] });
  surface.focusLogMessage("a");
  assert.equal(state.scope, "project");
  receive("log_entries", { entries: [] });
  receive("log_messages", { messages });
  await settled();
  assert.equal(body.querySelector(".logs-entry.selected").dataset.logId, "message-a");
  // One that is no longer kept here opens the list as it is.
  surface.focusLogMessage("gone");
  await settled();
  assert.equal(body.querySelector(".logs-entry.selected").dataset.logId, "message-a");
});

test("bug-report-sheet FR-001: the Logs lead to the report about gwt", async () => {
  let opened = 0;
  const { body } = await recordsFixture({ reportBug: () => { opened += 1; } });
  body.querySelector('[data-action="report-bug"]').click();
  assert.equal(opened, 1);
});

// SPEC logs-window FR-023: the log of another open project.
test("another open project's log is chosen by name, and only its records are shown", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { createUiStateStore } = await import("../ui-state-store.js");
  const named = ["alpha", "beta"].map(name => ({ key: `project-${name}`, name, current: name === "alpha" }));
  const projects = createUiStateStore({ projects: named });
  const opened = [];
  const { body, sent, surface, window } = createFixture(createLogsSurface, { projects, scheduleFrame: run => { run(); return () => {}; },
    openIssue: (number, key) => opened.push([number, key]) });
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  const select = () => body.querySelector(".logs-project-select");
  const shown = () => Array.from(body.querySelectorAll(".logs-entry-message"), row => row.textContent);
  const receive = (kind, extra) => surface.applyLogsReceiveEvent({ kind, id: "logs-1", ...extra });
  const record = (id, project) => ({ id, severity: "warn", source: "gwt", message: `record ${id}`, fields: {}, project_scope: project, timestamp: `2026-12-26T06:0${id}:00Z` });
  receive("log_entries", { entries: [record(1, "project-alpha")] });
  assert.deepEqual(Array.from(select().options, option => [option.value, option.textContent]), [["", "alpha"], ["project-beta", "beta"]]);
  assert.deepEqual(sent.at(-1), { kind: "load_logs", id: "logs-1", scope: "project" });

  select().value = "project-beta";
  select().dispatchEvent(new window.Event("change", { bubbles: true }));
  assert.deepEqual(sent.at(-1), { kind: "load_logs", id: "logs-1", scope: "project", project_key: "project-beta" });
  receive("log_entries", { entries: [record(2, "project-beta")] });
  const talk = (id, extra) => receive("log_messages", { messages: [{ id, created_at: "2026-12-26T06:05:00Z", author: "Aster", kind: "status", body: id, issue: 42 }], ...extra });
  talk("of beta", { project_key: "project-beta" });
  talk("of alpha", {});
  surface.applyLogsReceiveEvent({ kind: "log_entry_appended", entry: record(3, "project-alpha") });
  assert.deepEqual(shown(), ["Report: of beta", "record 2"], "the page's own project adds nothing here");
  assert.equal(body.querySelector(".logs-unread-button").hidden, true);
  assert.match(body.querySelector(".logs-foot").textContent, /newer records of this project/);
  body.querySelector(".logs-open-task").click();
  assert.deepEqual(opened, [[42, "project-beta"]], "a task opens in the project it belongs to");

  chooseScope(body, window, "global");
  assert.equal(select(), null, "gwt's own log belongs to no project");
  assert.deepEqual(sent.at(-1), { kind: "load_logs", id: "logs-1", scope: "global" });
  receive("log_entries", { entries: [] });
  chooseScope(body, window, "project");
  assert.equal(sent.at(-1).project_key, "project-beta");
  receive("log_entries", { entries: [record(2, "project-beta")] });

  projects.update(() => ({ projects: named.slice(0, 1) }));
  assert.deepEqual(sent.at(-1), { kind: "load_logs", id: "logs-1", scope: "project" }, "a closed project gives way to the page's own");
  assert.equal(select(), null, "one project is no choice");
});

// SPEC logs-window FR-023: the diagnostics as a file.
test("the records are exported as the file gwt made, and nothing is saved without a press", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, sent, surface } = createFixture(createLogsSurface);
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  const button = () => body.querySelector('[data-action="export-logs"]');
  const panel = () => body.querySelector(".logs-export");
  const answer = extra => surface.applyLogsReceiveEvent({ kind: "logs_export", id: "logs-1", request_id: sent.at(-1).request_id, ...extra });
  assert.equal(button().disabled, true, "the list is still being read");
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
  button().click();
  assert.deepEqual(sent.at(-1), { kind: "export_logs", id: "logs-1", request_id: 1, scope: "project" });
  assert.match(panel().textContent, /Making the file/);
  assert.equal(button().disabled, true);
  answer({ request_id: 9, file_name: "old.jsonl", text: "old", records: 1 });
  assert.match(panel().textContent, /Making the file/, "an answer to another request is left out");
  answer({ error: "The log could not be read." });
  assert.match(panel().querySelector('[role="alert"]').textContent, /The file was not made: The log could not be read\./);

  button().click();
  answer({ file_name: "gwt-diagnostics-x.jsonl", text: '{"records":2}\n', records: 2 });
  await new Promise(done => setImmediate(done));
  assert.match(panel().textContent, /The file holds 2 records.*Keys, tokens, sign-in values/s);
  assert.equal(panel().querySelector("pre").textContent, '{"records":2}\n');
  const save = panel().querySelector("a[download]");
  assert.equal(save.getAttribute("download"), "gwt-diagnostics-x.jsonl");
  assert.match(save.getAttribute("href"), /^blob:/);
  panel().querySelector("button").click();
  assert.equal(panel(), null);
});

test("an export that the lost connection took says so and can be asked again", async () => {
  const { createLogsSurface } = await importLogsSurface();
  let delivery = "sent";
  const { body, sent, surface } = createFixture(createLogsSurface, { delivery: () => delivery });
  surface.mountLogsWindow({ id: "logs-1" }, body);
  const press = () => {
    surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
    body.querySelector('[data-action="export-logs"]').click();
  };
  const asked = () => sent.filter(message => message.kind === "export_logs").length;
  press();
  surface.resyncLogs(["logs-1"]);
  assert.match(body.querySelector(".logs-export").textContent, /connection was lost/i);
  press();
  assert.equal(asked(), 2);
  surface.applyLogsReceiveEvent({ kind: "logs_export", id: "logs-1", request_id: sent.at(-1).request_id, file_name: "a.txt", text: "x", records: 1 });
  delivery = "queued";
  press();
  surface.resyncLogs(["logs-1"]);
  press();
  assert.equal(asked(), 3, "one that waited for the connection is on its way now");
});

// logs-window FR-029, AC-005: what gwt's own commands printed.
const line = (part, command, text, extra = {}) => ({ kind: "git", command, part, text, at: "2026-12-27T01:00:00Z", ...extra });
const answer = (after, last, lines, cut = []) => ({ kind: "command_output", id: "logs-1", after, last, lines, cut });

test("Command output lists each command with what it printed, while it is open", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const ticks = [];
  const { body, sent, surface, window } = createFixture(createLogsSurface, { later: run => ticks.push(run), scheduleFrame: run => { run(); return () => {}; } });
  const asked = () => sent.filter(message => message.kind === "load_command_output").map(message => message.after);
  const rows = () => Array.from(body.querySelectorAll(".logs-entry"), row => row.querySelector(".logs-entry-text").textContent);
  const open = index => body.querySelectorAll(".logs-entry-main")[index].dispatchEvent(new window.Event("click", { bubbles: true }));
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  assert.deepEqual(asked(), [], "nothing is asked for until the list is chosen");
  chooseScope(body, window, "commands");
  assert.deepEqual(asked(), [0]);
  assert.match(body.querySelector(".logs-foot").textContent, /Loading/);
  // One question at a time.
  ticks.shift()();
  assert.deepEqual(asked(), [0]);

  surface.applyLogsReceiveEvent(answer(0, 4, [
    line("start", 1, "$ git status (cwd=/work/app)"), line("output", 1, " M a.txt"), line("output", 1, " M b.txt"),
    line("end", 1, "", { exit_code: 0, duration_ms: 40 }), line("start", 2, "$ git fetch origin"),
  ]));
  assert.deepEqual(rows(), ["git fetch originRunning", "git status0.0 s"]);
  open(1);
  assert.match(body.querySelector(".logs-entry-more").textContent, /Git in \/work\/app/);
  assert.equal(body.querySelector(".logs-output").textContent, " M a.txt\n M b.txt");

  ticks.shift()();
  assert.deepEqual(asked(), [0, 4], "only what is new is asked for");
  surface.applyLogsReceiveEvent(answer(4, 6, [line("output", 2, "no route to host"), line("end", 2, "", { exit_code: 128, duration_ms: 2500 })]));
  assert.deepEqual(rows(), ["git fetch origin2.5 sExit code 128", "git status0.0 s"]);
  assert.equal(body.querySelector(".logs-output").textContent, " M a.txt\n M b.txt", "the open command stays open");
  body.querySelector('[data-log-level="warn"]').dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.equal(rows().length, 1);
  assert.equal(body.querySelector('[data-action="export-logs"]'), null, "the file holds log records, not these");

  // Nobody looks: nothing is asked for.
  const count = asked().length;
  chooseScope(body, window, "global");
  ticks.splice(0).forEach(run => run());
  assert.equal(asked().length, count);
  assert.equal(ticks.length, 0);
});

test("Command output is not asked for by a pane behind another tab, and a passed error goes", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const ticks = [];
  const { body, sent, surface, window } = createFixture(createLogsSurface, { later: run => ticks.push(run), scheduleFrame: run => { run(); return () => {}; } });
  const asked = () => sent.filter(message => message.kind === "load_command_output").length;
  const pane = body.closest(".workspace-window");
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs-1", entries: [] });
  chooseScope(body, window, "commands");
  surface.applyLogsReceiveEvent(answer(0, 4, [line("start", 1, "$ git log")]));
  pane.hidden = true;
  ticks.shift()();
  assert.equal(asked(), 1);
  pane.hidden = false;
  ticks.shift()();
  assert.equal(asked(), 2, "it goes on when the pane is back");

  surface.applyLogsReceiveEvent({ kind: "log_error", id: "logs-1", message: "gwt is busy" });
  assert.match(body.querySelector(".logs-status.error").textContent, /gwt is busy/);
  surface.applyLogsReceiveEvent(answer(4, 4, []));
  assert.equal(body.querySelector(".logs-status.error"), null);
  ticks.shift()();
  // Lines went, and none came: the running command says so.
  assert.doesNotMatch(body.textContent, /Partial output/);
  surface.applyLogsReceiveEvent(answer(4, 9000, [], ["git"]));
  assert.match(body.textContent, /Partial output/);
});

test("Command output keeps a bounded part of one long command, and of all", async () => {
  const { createCommandOutput } = await import("../command-output.js");
  const output = createCommandOutput();
  let last = 0;
  const news = (...lines) => output.apply(answer(last, ++last, lines));
  const printed = (command, count) => Array.from({ length: count }, (_, index) => line("output", command, `${command}: ${index}`));
  news(line("start", 1, "$ git log"), ...printed(1, 4000));
  assert.equal(output.records()[0].partial, false);
  news(...printed(1, 4000));
  const [long] = output.records();
  assert.equal(long.detail.split("\n").length, 5000);
  assert.equal(long.partial, true);
  assert.equal(long.running, true, "it did not end");
  // Others push it out while it runs. What it prints later is a row again,
  // and nothing is counted for a row that is gone.
  for (const command of [2, 3, 4, 5]) news(line("start", command, "$ git show"), ...printed(command, 5000), line("end", command, "", { exit_code: 0, duration_ms: 5 }));
  assert.deepEqual(output.records().map(record => record.message), Array(4).fill("git show"));
  news(...printed(1, 10));
  assert.deepEqual(output.records().map(record => record.message), ["git show", "git show", "git show", "The start of this command is gone"]);
});

test("A copied command holds its time and its exit code", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const copied = [];
  const copyText = async text => { copied.push(text); return true; };
  const { body, surface, window } = createFixture(createLogsSurface, { copyText, later: () => {}, scheduleFrame: run => { run(); return () => {}; } });
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  chooseScope(body, window, "commands");
  surface.applyLogsReceiveEvent(answer(0, 4, [line("start", 1, "$ git push"), line("output", 1, "rejected"), line("end", 1, "", { exit_code: 1, duration_ms: 1480 })]));
  body.querySelector(".logs-entry-main").dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.equal(body.querySelector(".logs-detail-block:not(.logs-output)"), null, "the row already says both");
  body.querySelector(".logs-copy-button").dispatchEvent(new window.Event("click", { bubbles: true }));
  await new Promise(done => setTimeout(done));
  assert.match(copied[0], /git push\nrejected\n\{[^]*"duration_ms": 1480,[^]*"exit_code": 1/);
});

test("Command output says when only a part is left", async () => {
  const { createLogsSurface } = await importLogsSurface();
  const { body, surface, window } = createFixture(createLogsSurface, { later: () => {}, scheduleFrame: run => { run(); return () => {}; } });
  const rows = () => Array.from(body.querySelectorAll(".logs-entry"), row => row.querySelector(".logs-entry-text").textContent);
  surface.mountLogsWindow({ id: "logs-1", preset: "logs" }, body);
  chooseScope(body, window, "commands");
  // The start went before the page asked, and a running one lost lines later.
  surface.applyLogsReceiveEvent(answer(0, 9000, [line("output", 1, "the end"), line("end", 1, "", { exit_code: 0, duration_ms: 1000 }), line("start", 2, "$ git log")], ["git"]));
  surface.applyLogsReceiveEvent(answer(9000, 15000, [line("output", 2, "last line"), line("end", 2, "", { exit_code: 0, duration_ms: 3000 })], ["git"]));
  assert.deepEqual(rows(), ["git log3.0 sPartial output", "The start of this command is gone1.0 sPartial output"]);
  body.querySelector(".logs-entry-main").dispatchEvent(new window.Event("click", { bubbles: true }));
  assert.match(body.querySelector(".logs-partial").textContent, /Only part of this output is left: gwt keeps at most the last 5,000 lines/);
  // gwt started again: the list of the earlier run goes.
  surface.applyLogsReceiveEvent(answer(0, 1, [line("start", 1, "$ git status")]));
  assert.deepEqual(rows(), ["git statusRunning"]);
});
