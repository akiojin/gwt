import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import { parseHTML } from "linkedom";
import { projectUrlPath, routeWebSocketUrl } from "../frontend-route.js";
import { createProjectionSpliceReceiver } from "../socket-receive-dispatcher.js";
import { createPmWindowModel } from "../pm-chat.js";
import { createUiStateStore } from "../ui-state-store.js";
import { createAgentSwitchModel } from "../agent-activity-model.js";
import { createReleaseNotesWindow } from "../release-notes-window.js";
import { whileDisconnected } from "../connection-overlay.js";
import { createLogsSurface } from "../logs-surface.js";
import { loadProfileWindowSurface } from "./profile-window-fixture.mjs";

const source = readFileSync(new URL("../app.js", import.meta.url), "utf8");
const { createProfileWindowSurface } = await loadProfileWindowSurface();
const indexSource = readFileSync(new URL("../project-index-search-surface.js", import.meta.url), "utf8")
  .replace(/from "\/([^"]+)"/g, (_, path) => `from "${new URL(`../${path}`, import.meta.url).href}"`);
const { createProjectIndexSearchSurface } = await import(`data:text/javascript;base64,${Buffer.from(indexSource).toString("base64")}`);
const knowledgeSource = readFileSync(new URL("../knowledge-kanban-surface.js", import.meta.url), "utf8")
  .replace(/from "([/.][^"]+)"/g, (_, path) => `from "${new URL(path.replace(/^\//, ""), new URL("../", import.meta.url)).href}"`);
const { createKnowledgeKanbanSurface } = await import(`data:text/javascript;base64,${Buffer.from(knowledgeSource).toString("base64")}`);
function functionSource(name) {
  const start = source.indexOf(`      function ${name}(`);
  assert.notEqual(start, -1);
  const end = source.indexOf("\n      }", start) + 8;
  return source.slice(start, end);
}
function fixture({ routeProjectKey = null } = {}) {
  const sockets = [];
  const opened = [];
  const scheduler = createUiStateStore({ standings: null, standingsGap: false });
  class Socket {
    static OPEN = 1;
    constructor(url) { this.url = url; this.readyState = 0; this.handlers = {}; this.sent = []; sockets.push(this); }
    addEventListener(kind, handler) { this.handlers[kind] = handler; }
    send(raw) { this.sent.push(JSON.parse(raw)); }
    close() { this.readyState = 3; this.handlers.close?.(); }
    open() { this.readyState = 1; this.handlers.open(); }
  }
  const context = vm.createContext({
    URL, WebSocket: Socket, socket: null, socketProjectKey: null, hubSocket: null, projectChat: null, pmLookLost: 0, pmLookSettings: { connectionLost() { context.pmLookLost += 1; } }, hubReconnectTimer: null, pendingHubMessages: [],
    pendingMessages: [], reconnectTimer: null, socketReceiveDispatcherGeneration: 0, socketInputHandoff: null,
    startupAutoResumeReadySent: false, startupFrames: [], startupTimers: [], earlyReadySocket: null,
    performance: { now: () => 0 },
    requestAnimationFrame(callback) { context.startupFrames.push(callback); return context.startupFrames.length; },
    cancelAnimationFrame() {},
    setTimeout(callback) { context.startupTimers.push(callback); return context.startupTimers.length; },
    reconnectCallbacks: [], reconnectDelays: [], connectionStates: [],
    projectRetryDelay: 0, projectReadyAt: null,
    // The store checks Object.prototype in its own realm, outside the VM.
    schedulerModel: { read: scheduler.read, update: change => scheduler.update(model => structuredClone(change(model))) },
    socketReceiveDispatcher: null,
    closeResetCount: 0, attentionReportCount: 0,
    agentCompletionNotifier: { reset() {} },
    closeProjectController: { connectionLost() { context.closeResetCount += 1; }, reconnect() {} },
    askedTwice: { sends() {}, lost() {} },
    projectViewReadiness: { connectionLost() {} }, projectExecutionPolicy: { connectionLost() {}, applyStatus() {} }, projectAgents: { connectionLost() {} }, githubApps: { connectionLost() {}, reconnected() {} }, githubSignIn: { connectionLost() {} },
    projectPageMetadata: { resetConnection() {}, reportAttention() { context.attentionReportCount += 1; } },
    requestVisiblePmReports() {}, requestSupportedAgentRefresh() {}, pmChatViews: new Map(), rosterShown: false,
    activeWorkspace: () => ({ windows: [{ id: "pane-a" }] }),
    resyncCalls: [],
    resyncLogs: (ids) => context.resyncCalls.push(["logs", ...ids]),
    REPOSITORY_SCREEN_ID: "repository-screen",
    updateRepositoryConnection() {},
    // Without ids it re-syncs every running cleanup, on each connection.
    syncRunningBranchCleanups: (ids) => { if (ids) context.resyncCalls.push(["branches", ...ids]); },
    resyncKnowledge: (ids) => context.resyncCalls.push(["knowledge", ...ids]),
    resyncProfile: (ids) => context.resyncCalls.push(["profile", ...ids]),
    resyncProjectIndexSearch: (ids) => context.resyncCalls.push(["index", ...ids]),
    resyncSettings: () => {
      context.resyncCalls.push(["settings"]);
      context.send({ kind: "get_system_settings" });
    },
    executionEnvironments: { reconnected() {} },
    projectHooks: { connected() {} },
    projectMemory: { connected() {} },
    messageStorageConnected() {},
    applyPmWindowReceiveEvent: createPmWindowModel().applyPmWindowReceiveEvent,
    appState: { tabs: [], active_tab_id: null }, hubCatalog: null,
    signal: { aborted: false }, sinceOpened: () => 1,
    routeProjectKey, routeProjectMissing: false, routeWebSocketUrl, projectUrlPath,
    createUiStateStore,
    opened, renderRouteNotFound() {
      assert.equal(context.routeProjectMissing, true);
      assert.ok(sockets.every(socket => socket.readyState === 3));
      assert.equal(context.socketInputHandoff, null);
      assert.equal(context.overlayDisposed, true);
      context.notFoundRendered = (context.notFoundRendered || 0) + 1;
    },
    appChrome: { setDevice() {} },
    renderAppState(state) { context.appState = context.mergeProjectCatalog(state); context.connectSocket(); },
    window: {
      location: { href: "http://localhost:1234/?token=discard#fragment" },
      setTimeout: (callback, delay) => { context.reconnectDelays.push(delay); context.reconnectCallbacks.push(callback); return context.reconnectCallbacks.length; },
      open: (...args) => { opened.push(args); return null; },
    },
    document: { getElementById: () => null },
    droppedInputs: 0, chatNotices: { setConnected() {} }, statusStrip: { setConnected() {} }, connectionOverlay: {
      setConnected(connected) { context.connectionStates.push(connected); },
      reportInputDropped() { context.droppedInputs += 1; },
      dispose() { context.overlayDisposed = true; },
    },
    clearTimeout() {}, hubConnectionLost() {}, updateCtaController: { connectionLost() {}, gwtAnswered() {} }, gwtAnswered() {}, pageReplaced() {},
    advisoryResyncs: [], phoneGrids: { reconnect() {} }, resyncWorkAdvisory: ids => context.advisoryResyncs.push([...ids]),
    setConnectionState(connected) { context.showConnectionStatus(connected); },
    dispatcherOptions: [],
    disposedDispatchers: 0,
    URL, ArrayBuffer, createProjectionSpliceReceiver,
    createSocketReceiveDispatcher: (options) => {
      context.dispatcherOptions.push(options);
      return {
        handle(event) { options.receive(JSON.parse(event.data)); },
        dispose() { context.disposedDispatchers++; },
      };
    },
    received: [], receive(event) { context.received.push(event); },
    uiTraceWiring: { isTracing: () => false }, traceUi() {},
  });
  context.bugReportReconnects = 0;
  context.bugReport = { reconnect() { context.bugReportReconnects++; } };
  let releaseRequestSequence = 0;
  context.releaseNotesWindow = createReleaseNotesWindow({
    document: parseHTML("<html><body></body></html>").document,
    send: message => context.send(message),
    generateId: () => `release-${++releaseRequestSequence}`,
    show: () => context.releaseNotesWindow.setVisible(true),
    scheduleFrame: callback => { callback(); return () => {}; },
  });
  for (const name of ["showConnectionStatus", "activeProjectTab", "websocketUrl", "projectionSpliceWebSocketUrl", "send", "handleSocketOpen", "handleSocketMessage", "isProjectConnectionStable", "handleSocketClose", "installSocketEventHandlers", "connectSocket", "connectHubSocket", "isHubNavigationMessage", "isHubNavigationResult", "sendStartupAutoResumeReady", "takeEarlyProjectSocket", "takeEarlyHubSocket"]) {
    vm.runInContext(functionSource(name), context);
  }
  for (const name of ["mergeProjectCatalog", "receiveHubState", "showProjectRouteNotFound"]) {
    if (source.includes(`function ${name}(`)) vm.runInContext(functionSource(name), context);
  }
  vm.runInContext(source.slice(source.indexOf('      const projectRouteNotFoundModel ='),
    source.indexOf('      function showProjectRouteNotFound(')), context);
  // Allow the pre-change implementation to reach behavioral assertions.
  if (source.includes("function activeProjectKey(")) vm.runInContext(functionSource("activeProjectKey"), context);
  if (source.includes("function requestSocketSnapshots(")) vm.runInContext(functionSource("requestSocketSnapshots"), context);
  if (source.includes("function resyncSocketSurfaces(")) vm.runInContext(functionSource("resyncSocketSurfaces"), context);
  if (source.includes("function closeSocketInputHandoff(")) vm.runInContext(functionSource("closeSocketInputHandoff"), context);
  context.notSent = 0;
  context.reportNotSent = () => { context.notSent += 1; };
  context.whileDisconnected = whileDisconnected;
  if (source.includes("function sendOnSocket(")) vm.runInContext(functionSource("sendOnSocket"), context);
  const select = (key) => { context.appState = { active_tab_id: key, tabs: [{ id: key, project_key: key }] }; context.connectSocket(); };
  return { context, sockets, select, opened };
}

test("Hub bootstrap retains its catalog socket while selecting a project", () => {
  const { context, sockets, select } = fixture();
  context.connectSocket();
  assert.equal(new URL(sockets[0].url).search, "");
  sockets[0].open();
  select("0123456789abcdef");
  assert.equal(sockets.length, 2);
  assert.equal(sockets[0].readyState, 1, "Hub catalog must remain connected");
  assert.equal(new URL(sockets[1].url).search, "?repo_hash=0123456789abcdef&projection_splice=2");
  select("0123456789abcdef");
  assert.equal(sockets.length, 2, "same scope must not reconnect in a loop");
  sockets[0].handlers.close();
  assert.equal(context.reconnectTimer, null, "stale close must not reset the new connection");
});

test("project reconnect refreshes the open Agents registration catalogs without replaying registration", () => {
  const { context, sockets } = fixture({ routeProjectKey: '0123456789abcdef' });
  context.connectSocket(); const first = sockets.at(-1); first.open();
  context.rosterShown = true;
  context.send({ kind: 'list_supported_agents' });
  context.send({ kind: 'list_custom_agents' });
  context.send({ kind: 'agent_roster', action: { kind: 'add', agent_id: 'codex', name: 'Maple' }, expected_revision: 3 });
  first.close();
  context.reconnectCallbacks.shift()(); const second = sockets.at(-1); second.open();
  const catalogs = socket => socket.sent.filter(message => ['list_supported_agents', 'list_custom_agents'].includes(message.kind)).map(message => message.kind);
  assert.deepEqual(catalogs(second), ['list_supported_agents', 'list_custom_agents']);
  assert.equal(second.sent.some(message => message.kind === 'agent_roster' && message.action.kind !== 'read'), false);
  context.connectSocket(true); const third = sockets.at(-1); third.open();
  assert.deepEqual(catalogs(third), ['list_supported_agents', 'list_custom_agents']);
  context.rosterShown = false;
  third.close(); context.reconnectCallbacks.shift()(); const fourth = sockets.at(-1); fourth.open();
  assert.deepEqual(catalogs(fourth), [], 'a closed Agents surface adds no catalog reads');
});

test("project reconnect gives the advisory owner only IDs actually flushed on that connection", () => {
  const { context, sockets, select } = fixture();
  context.connectSocket(); sockets[0].open();
  select("0123456789abcdef");
  context.send({ kind: "request_work_advisory", request_id: 1, query: "first" });
  context.send({ kind: "request_work_advisory", request_id: 2, query: "current" });
  context.pendingMessages.push({ projectKey: "fedcba9876543210", message: { kind: "request_work_advisory", request_id: 3 } });
  sockets[1].open();
  assert.deepEqual(context.advisoryResyncs.at(-1), [1, 2]);
  context.advisoryResyncs.length = 0;
  context.connectSocket(true); sockets[2].open();
  assert.deepEqual(context.advisoryResyncs, [[]], "forced recovery also retries a lost read once");
  assert.equal(context.pendingMessages.length, 1, "foreign project work remains queued");
});

test("offline input is discarded while queued control messages retain project scope", () => {
  const { context, sockets, select } = fixture();
  context.connectSocket();
  sockets[0].open();
  select("0123456789abcdef");
  context.send({ kind: "terminal_input", id: "pane-a", data: "a" });
  context.send({ kind: "pane_send_input", session_id: "pane-a", text: "a" });
  context.send({ kind: "update_terminal_grid", id: "pane-a", cols: 80, rows: 24 });
  select("fedcba9876543210");
  context.send({ kind: "terminal_input", id: "pane-b", data: "b" });
  context.send({ kind: "update_terminal_grid", id: "pane-b", cols: 100, rows: 28 });
  assert.equal(context.droppedInputs, 3, "every discarded input is surfaced immediately");
  assert.equal(sockets.length, 3);
  sockets[2].open();
  assert.deepEqual(sockets[2].sent.filter((m) => m.kind !== "frontend_ready"), [{ kind: "update_terminal_grid", id: "pane-b", cols: 100, rows: 28 }, { kind: "get_system_settings" }]);
  select("0123456789abcdef");
  sockets[3].open();
  assert.deepEqual(sockets[3].sent.filter((m) => m.kind !== "frontend_ready"), [{ kind: "update_terminal_grid", id: "pane-a", cols: 80, rows: 24 }, { kind: "get_system_settings" }]);
});

test("Hub socket refuses pane input before project scope is known", () => {
  const { context, sockets } = fixture();
  context.connectSocket();
  sockets[0].open();
  assert.equal(context.send({ kind: "terminal_input", id: "pane", data: "x" }), "unavailable");
  assert.equal(context.send({ kind: "pane_send_input", session_id: "pane", text: "x" }), "unavailable");
  assert.equal(sockets[0].sent.filter((m) => m.kind !== "frontend_ready").length, 0);
});

const projectA = { id: "tab-a", project_key: "0123456789abcdef", title: "A", kind: "git" };
const projectB = { id: "tab-b", project_key: "fedcba9876543210", title: "B", kind: "git" };




test("retained Hub processes catalog and navigation without duplicating global events", () => {
  const { context, sockets, select } = fixture();
  context.connectSocket(); sockets[0].open();
  select(projectA.project_key); sockets[1].open();
  const catalog = { kind: "hub_state", state: { projects: [projectA, projectB] } };
  sockets[0].handlers.message({ data: JSON.stringify(catalog) });
  sockets[0].handlers.message({ data: JSON.stringify({ kind: "update_state" }) });
  sockets[1].handlers.message({ data: JSON.stringify({ kind: "update_state" }) });
  assert.deepEqual(context.received.map((event) => event.kind), ["hub_state", "update_state"]);
  context.send({ kind: "reopen_recent_project", path: "/project-b" });
  assert.equal(sockets[0].sent.at(-1).path, "/project-b");
  assert.equal(sockets[1].sent.length, 2);
  select(projectB.project_key);
  assert.equal(sockets[0].readyState, 1);
  assert.equal(sockets[1].readyState, 3);
  sockets[0].close();
  assert.equal(context.send({ kind: "reopen_recent_project", path: "/new" }), "queued");
  context.connectSocket(); sockets.at(-1).open();
  assert.equal(sockets.at(-1).sent.at(-1).path, "/new");
  assert.equal(new URL(sockets.at(-1).url).search, "");
  const before = context.received.length;
  sockets[0].handlers.message({ data: JSON.stringify(catalog) });
  assert.equal(context.received.length, before, "replaced Hub cannot deliver stale events");
  const count = sockets.length;
  select(null);
  assert.equal(sockets.length, count, "returning to Hub reuses its open connection");
  assert.equal(sockets[2].readyState, 3, "returning to Hub closes the project connection");
  sockets.at(-1).handlers.message({ data: JSON.stringify({ kind: "update_state" }) });
  assert.equal(context.received.length, before + 1, "Hub handles global events when it is the active channel");
});

// Issue #4538 AC-2: a `/p/<repo-hash>` tab derives its Project scope from
// the URL, keeps it across catalog changes and reconnects, and opens other
// Projects in their own browser tabs.
test("route-bound Project tab connects its scope from the URL before any catalog", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectB.project_key });
  context.connectSocket();
  assert.equal(sockets.length, 2, "Hub catalog plus the route's Project socket");
  assert.equal(new URL(sockets[0].url).search, "");
  assert.equal(new URL(sockets[1].url).searchParams.get("repo_hash"), projectB.project_key);
  sockets[1].open();
  assert.deepEqual(sockets[1].sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }], "full sync is requested on the scoped socket");
  context.receiveHubState({ app_version: "1", projects: [projectA, projectB], recent_projects: [] });
  assert.equal(context.activeProjectTab().id, projectB.id, "the catalog entry for the route becomes active");
  assert.equal(sockets.length, 2, "catalog updates never rebind the scope");
});

// Issue #8106: the entrypoint opens the Project connection and asks for the
// snapshot before app.js loads. The app adopts it for its first connection.
function earlyProjectSocket(context, { projectKey = projectA.project_key, open = true } = {}) {
  const socket = new context.WebSocket(routeWebSocketUrl("http://localhost:1234/", projectKey));
  const early = { projectKey, socket, events: [] };
  const ready = () => socket.sent.push({ kind: "frontend_ready" });
  if (open) { socket.readyState = 1; ready(); }
  context.window.__gwtEarlyProjectSocket = early;
  return { early, socket, ready };
}

test("Project tab adopts the connection its page opened early and replays what it buffered", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  const { early, socket } = earlyProjectSocket(context);
  early.events.push({ data: JSON.stringify({ kind: "workspace_state", workspace: {} }) },
    { data: JSON.stringify({ kind: "terminal_status", id: "pane-a" }) });
  context.connectSocket();
  assert.equal(context.socket, socket);
  assert.equal(sockets.filter(entry => new URL(entry.url).search).length, 1, "no second Project connection");
  assert.deepEqual(socket.sent.filter(message => message.kind === "frontend_ready"), [{ kind: "frontend_ready" }],
    "the snapshot is requested once");
  assert.deepEqual(context.received.map(event => event.kind), ["workspace_state", "terminal_status"]);
  assert.deepEqual(context.connectionStates, [false, true]);
  socket.handlers.message({ data: JSON.stringify({ kind: "window_state" }) });
  assert.equal(context.received.at(-1).kind, "window_state", "later frames arrive through the installed handlers");
  assert.equal(context.window.__gwtEarlyProjectSocket, null);
  assert.equal(early.events, null, "the page stops buffering once the app owns the connection");

  socket.close();
  context.reconnectCallbacks.shift()();
  const next = sockets.at(-1);
  assert.notEqual(next, socket);
  next.open();
  assert.equal(next.sent[0].kind, "frontend_ready", "a reconnect asks for its own snapshot");
});

test("Project tab adopts a still connecting early connection without asking twice", () => {
  const { context } = fixture({ routeProjectKey: projectA.project_key });
  const { socket, ready } = earlyProjectSocket(context, { open: false });
  context.connectSocket();
  assert.equal(context.socket, socket);
  ready(); // the page's own open listener runs first
  socket.open();
  assert.equal(socket.sent.filter(message => message.kind === "frontend_ready").length, 1);
  assert.deepEqual(context.connectionStates, [false, true]);
});

test("Project tab adopts the Hub connection its page opened first without asking twice", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  const hub = new context.WebSocket(routeWebSocketUrl("http://localhost:1234/", null));
  hub.readyState = 1;
  hub.sent.push({ kind: "frontend_ready" }); // the page's own open listener
  context.window.__gwtEarlyHubSocket = { socket: hub, events: [] };
  earlyProjectSocket(context);
  context.connectSocket();
  assert.equal(context.hubSocket, hub);
  assert.deepEqual(sockets.map(entry => new URL(entry.url).search !== ""), [false, true],
    "the Hub connection is still created before the Project connection, and neither twice");
  assert.equal(hub.sent.filter(message => message.kind === "frontend_ready").length, 1);
  assert.equal(context.window.__gwtEarlyHubSocket, null);

  hub.close();
  context.reconnectCallbacks.shift()();
  const next = sockets.at(-1);
  next.open();
  assert.equal(next.sent[0].kind, "frontend_ready", "a reconnected Hub asks for its own state");
});

test("Project tab discards an early connection that closed or belongs to another Project", () => {
  for (const prepare of [({ socket }) => { socket.readyState = 3; }, ({ early }) => { early.projectKey = projectB.project_key; }]) {
    const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
    const page = earlyProjectSocket(context);
    prepare(page);
    context.connectSocket();
    assert.notEqual(context.socket, page.socket);
    assert.equal(page.socket.readyState, 3);
    assert.equal(new URL(context.socket.url).searchParams.get("repo_hash"), projectA.project_key);
    context.socket.open();
    assert.equal(context.socket.sent[0].kind, "frontend_ready");
    assert.equal(sockets.at(-1), context.socket);
  }
});

test("route-bound Project tab reconnects to the same Project only", t => {
  const { document } = parseHTML('<html><body><div data-id="index"><div id="index-body"></div></div></body></html>');
  const previous = { document: globalThis.document };
  globalThis.document = document;
  t.after(() => { Object.assign(globalThis, previous); });
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.activeWorkspace = () => ({ windows: [{ id: "logs" }, { id: "profile" }, { id: "index" }] });
  const surface = createLogsSurface({
    send: event => context.send(event), windowMap: new Map(),
    projectWindowContextById: () => null,
  });
  context.resyncLogs = ids => {
    context.resyncCalls.push(["logs", ...ids]);
    surface.resyncLogs(ids);
  };
  const profile = createProfileWindowSurface({ send: event => context.send(event) });
  context.resyncProfile = ids => {
    context.resyncCalls.push(["profile", ...ids]);
    profile.resyncProfile(ids);
  };
  const frames = new Set();
  const index = createProjectIndexSearchSurface({
    send: event => context.send(event), activeProjectTab: () => ({ project_root: "/repo" }),
    requestFullIndexStatusRefresh() {},
    scheduleFrame: callback => { frames.add(callback); return () => frames.delete(callback); },
  });
  context.resyncProjectIndexSearch = ids => {
    context.resyncCalls.push(["index", ...ids]);
    index.resyncProjectIndexSearch(ids);
  };
  t.after(() => index.disposeIndexSearchWindow("index"));
  context.connectSocket();
  sockets[1].open();
  index.mountProjectIndexSurface(document.getElementById("index-body"), { id: "index" });
  const searchState = index.indexSearchStateMap.get("index");
  searchState.matchMode = "all_terms";
  searchState.selectedScopes = new Set(["memory"]);
  const query = document.querySelector(".index-search-input");
  query.value = "retained query";
  query.dispatchEvent(new document.defaultView.Event("input", { bubbles: true }));
  index.resyncProjectIndexSearch(["index"]);
  const oldSearch = sockets[1].sent.findLast(message => message.kind === "search_project_index");
  assert.equal(oldSearch.match_mode, "all_terms");
  assert.deepEqual(oldSearch.scopes, ["memory"]);
  const logs = surface.ensureLogState("logs");
  logs.scope = "global";
  logs.query = "retained filter";
  const foreign = surface.ensureLogState("foreign-project");
  foreign.loading = true;
  surface.requestLogs("logs");
  profile.requestProfile("profile");
  profile.requestProfile("foreign-profile");
  context.releaseNotesWindow.openAbout("9.38.0");
  context.schedulerModel.update(() => ({ standings: { revision: 8, tasks: {} }, standingsGap: true }));
  sockets[1].close();
  assert.equal(context.closeResetCount, 1, "disconnected Project discards its close preview authority");
  context.reconnectCallbacks.at(-1)();
  assert.equal(context.attentionReportCount, 1, "fresh attention is reported for each opened Project connection");
  assert.equal(new URL(sockets.at(-1).url).searchParams.get("repo_hash"), projectA.project_key);
  sockets.at(-1).open();
  assert.equal(context.schedulerModel.read().standings, null, "a new connection starts with a fresh snapshot");
  assert.equal(context.schedulerModel.read().standingsGap, false);
  const replacementSearches = sockets.at(-1).sent.filter(message => message.kind === "search_project_index");
  assert.equal(replacementSearches.length, 1, "ordinary reconnect reissues the interrupted Index search exactly once");
  const replacementSearch = replacementSearches[0];
  assert.ok(replacementSearch.request_id > oldSearch.request_id);
  assert.deepEqual({ ...replacementSearch, request_id: oldSearch.request_id }, oldSearch);
  index.handleProjectIndexSearchResults({ id: "index", request_id: oldSearch.request_id, results: [{ title: "Stale" }] });
  assert.equal(index.indexSearchStateMap.get("index").inFlightRequestId, replacementSearch.request_id);
  index.handleProjectIndexSearchResults({ id: "index", request_id: replacementSearch.request_id, results: [{ title: "Recovered" }] });
  for (const callback of [...frames]) { frames.delete(callback); callback(); }
  assert.equal(document.querySelector(".index-search-input"), query);
  assert.equal(query.value, "retained query");
  assert.match(document.querySelector(".index-result-list").textContent, /Recovered/);
  assert.equal(document.querySelector(".index-result-list").getAttribute("aria-busy"), "false");
  assert.deepEqual(sockets.at(-1).sent.filter(message => message.kind !== "search_project_index"), [
    { kind: "frontend_ready" }, { kind: "get_system_settings" },
    { kind: "load_logs", id: "logs", scope: "global" },
    { kind: "load_profile", id: "profile" },
    { kind: "open_release_notes", id: "release-2", focus_version: "9.38.0" },
  ], "ordinary reconnect recovers interrupted reads");
  context.releaseNotesWindow.handlePayload({ id: "release-2", focus_version: "9.38.0",
    entries: [{ version: "9.38.0", sections: [] }] });
  assert.equal(context.releaseNotesWindow.element.querySelector(".gwt-updates__release-version")?.textContent, "9.38.0");
  assert.deepEqual(context.resyncCalls, [
    ["settings"],
    ["logs", "logs", "profile", "index"], ["profile", "logs", "profile", "index"], ["index", "logs", "profile", "index"],
    ["settings"],
    ["logs", "logs", "profile", "index"], ["profile", "logs", "profile", "index"], ["index", "logs", "profile", "index"],
  ],
    "ordinary reconnect must recover Settings reads as well as window snapshots");
  const count = sockets.at(-1).sent.length;
  profile.requestProfile("profile");
  profile.requestProfile("foreign-profile");
  assert.equal(sockets.at(-1).sent.length, count, "pending own read is deduplicated and foreign read stays fenced");
  profile.applyProfileReceiveEvent({ kind: "profile_snapshot", id: "profile", snapshot: {} });
  profile.requestProfile("profile");
  assert.equal(sockets.at(-1).sent.length, count + 1, "snapshot clears the lost Profile loading state");
  assert.deepEqual(sockets.at(-1).sent.at(-1), { kind: "load_profile", id: "profile" });
  assert.equal(logs.query, "retained filter");
  assert.equal(foreign.loading, true, "another project's interrupted read stays fenced");
  surface.applyLogsReceiveEvent({ kind: "log_entries", id: "logs", entries: [], scope: "global" });
  assert.equal(logs.loading, false);
  assert.equal(context.attentionReportCount, 2);
});

test("ordinary socket reconnect recovers only Knowledge reads sent before disconnect", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  const windows = [{ id: "knowledge", preset: "issue" }, { id: "offline", preset: "issue" }, { id: "closing", preset: "issue" }];
  context.activeWorkspace = () => ({ windows });
  const knowledge = createKnowledgeKanbanSurface({
    send: event => context.send(event), windowMap: new Map(),
    workspaceWindowById: id => windows.find(window => window.id === id),
    getWorkspaceWindows: () => windows, scheduleFrame: run => { run(); return () => {}; },
  });
  t.after(() => { for (const id of ["knowledge", "offline", "closing", "foreign"]) knowledge.clearKnowledgeBridgeState(id); });
  const themeConnections = [];
  const executionEnvironmentsModel = createUiStateStore({});
  Object.assign(context, {
    handleKnowledgeTransportChange: knowledge.handleKnowledgeTransportChange,
    updateThemeConnection: connected => themeConnections.push(connected),
    knowledgeBridgeStateMap: knowledge.knowledgeBridgeStateMap,
    resyncKnowledge: knowledge.resyncKnowledge,
    landedMetric: { clear() {}, request() {} }, worksHost: null,
    clearAgentActivity() {}, clearAgentSchedule() {}, clearAgentSwitch() {},
    handleLaunchWizardTransportChange() {}, startByHand: { connected() {} }, markRunningBranchCleanupsInterrupted() {},
    executionEnvironments: { connectionLost() {}, refreshVisibleAccounts() {}, reconnected() {} },
    finishedWork: { disconnected() {} },
    requestDecisionCounts() {}, taskScreen: { connected() {} },
    projectsFolder: { connected() {}, connectionLost() {} },
    executionEnvironmentsModel: {
      read: executionEnvironmentsModel.read,
      // The actual handlers run in the VM, but the store belongs to this realm.
      update: change => executionEnvironmentsModel.update(state => structuredClone(change(state))),
    },
    rosterShown: true,
  });
  context.connectionOverlay.setConnected = () => {};
  context.document.getElementById = () => null;
  vm.runInContext(functionSource("setConnectionState"), context);
  context.connectSocket();
  sockets[1].open();
  knowledge.requestKnowledgeBridge("knowledge", "issue");
  const oldRead = sockets[1].sent.find(message => message.kind === "load_knowledge_bridge");
  const foreign = knowledge.ensureKnowledgeBridgeState("foreign", "issue");
  foreign.loading = true;
  foreign.loadQueued = true;
  sockets[1].readyState = 2; // CLOSING, before the close callback reports offline
  knowledge.requestKnowledgeBridge("closing", "issue");
  const closingRead = context.pendingMessages.find(entry => entry.message.id === "closing").message;
  sockets[1].close();
  knowledge.requestKnowledgeBridge("offline", "issue");
  const queuedRead = context.pendingMessages.find(entry => entry.message.id === "offline").message;
  t.mock.timers.tick(5000);
  t.mock.timers.tick(56000);
  assert.equal(knowledge.knowledgeBridgeStateMap.get("offline").loading, true,
    "an offline unsent read retains its owner beyond the response timeout");
  assert.equal(knowledge.knowledgeBridgeStateMap.get("closing").loading, true,
    "a CLOSING unsent read also retains its owner until replay");
  knowledge.requestKnowledgeBridge("offline", "issue", true);
  knowledge.requestKnowledgeBridge("closing", "issue", true);
  assert.equal(context.pendingMessages.length, 2, "Refresh is coalesced into each existing unsent owner");
  context.reconnectCallbacks.at(-1)(); // reports offline for a second time
  sockets.at(-1).open();
  assert.deepEqual(themeConnections.slice(-3), [false, false, true]);
  assert.equal(sockets.at(-1).sent.filter(message => message.kind === "get_execution_environments").length, 1);
  assert.equal(sockets.at(-1).sent.some(message => message.kind === "set_agent_execution_environments"), false);
  const reads = sockets.at(-1).sent.filter(message => message.kind === "load_knowledge_bridge");
  assert.equal(reads.filter(message => message.id === "knowledge").length, 1,
    "normal close/timer/open replaces the interrupted read");
  assert.ok(reads.find(message => message.id === "knowledge").request_id > oldRead.request_id);
  assert.deepEqual(reads.filter(message => message.id === "offline"), [queuedRead],
    "offline first read is flushed once, without a replacement");
  assert.deepEqual(reads.filter(message => message.id === "closing"), [closingRead],
    "a CLOSING socket queues the initial read before its close callback, without a replacement");
  assert.equal(reads.some(message => message.id === "foreign"), false);
  assert.equal(foreign.loading, true);
  assert.equal(foreign.loadQueued, true, "another project's queue has not been flushed");
  for (const read of reads.filter(message => message.id !== "closing")) knowledge.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: read.id,
    request_id: read.request_id, knowledge_kind: "issue", entries: [], refresh_enabled: true });
  const refresh = sockets.at(-1).sent.filter(message => message.kind === "load_knowledge_bridge" && message.id === "offline" && message.refresh);
  assert.equal(refresh.length, 1, "coalesced Refresh starts once after the queued read completes");
  knowledge.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "offline", request_id: refresh[0].request_id,
    knowledge_kind: "issue", entries: [], refresh_enabled: true });
  assert.equal(knowledge.knowledgeBridgeStateMap.get("knowledge").loading, false);
  assert.equal(knowledge.knowledgeBridgeStateMap.get("offline").loading, false);
  sockets.at(-1).close();
  context.reconnectCallbacks.at(-1)();
  sockets.at(-1).open();
  const recovered = sockets.at(-1).sent.filter(message => message.kind === "load_knowledge_bridge" && message.id === "closing");
  assert.equal(recovered.length, 1, "the flushed queued read now needs one replacement if its reply is lost");
  assert.ok(recovered[0].request_id > closingRead.request_id);
  knowledge.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "closing",
    request_id: recovered[0].request_id, knowledge_kind: "issue", entries: [], refresh_enabled: true });
  assert.equal(knowledge.knowledgeBridgeStateMap.get("closing").loading, false);
  knowledge.requestKnowledgeBridge("knowledge", "issue");
  context.connectSocket(true);
  sockets.at(-1).open();
  assert.equal(sockets.at(-1).sent.filter(message => message.kind === "load_knowledge_bridge" && message.id === "knowledge").length, 1,
    "forced recovery leaves replacement ownership with the existing full resync");
  for (const read of sockets.at(-1).sent.filter(message => message.kind === "load_knowledge_bridge")) {
    knowledge.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: read.id, request_id: read.request_id,
      knowledge_kind: "issue", entries: [], refresh_enabled: true });
  }
  sockets.at(-1).close();
  knowledge.requestKnowledgeBridge("offline", "issue");
  const forcedQueued = context.pendingMessages.find(entry => entry.message.id === "offline").message;
  const offline = knowledge.knowledgeBridgeStateMap.get("offline");
  offline.selectedNumber = 50160001;
  offline.selectionGeneration += 1;
  knowledge.requestKnowledgeBridge("offline", "issue", true);
  const write = { kind: "create_issue", id: "offline", request_id: 999, title: "New issue" };
  context.send(write);
  context.send({ kind: "load_knowledge_bridge", id: "foreign", request_id: 998, knowledge_kind: "issue", refresh: false });
  context.connectSocket(true);
  sockets.at(-1).open();
  const forcedReads = sockets.at(-1).sent.filter(message => message.kind === "load_knowledge_bridge" && message.id === "offline");
  assert.equal(forcedReads.length, 1, "forced recovery replaces an unsent read instead of replaying it as well");
  assert.ok(forcedReads[0].request_id > forcedQueued.request_id);
  assert.equal(forcedReads[0].selected_number, 50160001, "the replacement uses the latest selection");
  assert.equal(forcedReads[0].refresh, true, "the unsent owner's coalesced Refresh intent survives replacement");
  const writeIndex = sockets.at(-1).sent.findIndex(message => message.kind === write.kind && message.request_id === write.request_id);
  assert.notEqual(writeIndex, -1, "the queued write is retained");
  assert.ok(writeIndex < sockets.at(-1).sent.indexOf(forcedReads[0]),
    "full recovery still reads after queued writes");
  assert.equal(sockets.at(-1).sent.filter(message => message.id === "foreign").length, 1,
    "a read outside the current workspace is not silently discarded");
  knowledge.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "offline", request_id: forcedQueued.request_id,
    knowledge_kind: "issue", entries: [], refresh_enabled: true });
  assert.equal(offline.loading, true, "the superseded request cannot settle the replacement");
  knowledge.applyKnowledgeReceiveEvent({ kind: "knowledge_entries", id: "offline", request_id: forcedReads[0].request_id,
    knowledge_kind: "issue", entries: [], refresh_enabled: true });
  assert.equal(offline.loading, false);
});

test("receive recovery requests pane and open surface snapshots only on the owning socket", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  context.releaseNotesWindow.open("9.38.0");
  sockets[1].open();
  assert.equal(sockets[1].sent.filter(message => message.kind === "open_release_notes").length, 1,
    "an offline-first Release Notes request uses the existing queue once");
  context.resyncCalls.length = 0;
  const old = context.dispatcherOptions.at(-1);
  assert.equal(typeof old.onResync, "function", "overflow must have a snapshot recovery callback");
  old.onResync("overflow");
  assert.equal(sockets.length, 3, "overflow also fences the native receive backlog");
  assert.deepEqual(sockets[1].sent, [{ kind: "frontend_ready" },
    { kind: "open_release_notes", id: "release-1", focus_version: "9.38.0" },
    { kind: "get_system_settings" }]);
  sockets.at(-1).open();
  assert.equal(sockets[1].readyState, 3, "the input handoff ends when recovery opens");
  assert.deepEqual(sockets.at(-1).sent, [{ kind: "frontend_ready" },
    { kind: "get_system_settings" },
    { kind: "open_release_notes", id: "release-2", focus_version: "9.38.0" }]);
  context.releaseNotesWindow.handlePayload({ id: "release-2", entries: [] });
  assert.deepEqual(context.resyncCalls, [
    ["logs", "pane-a"], ["branches", "pane-a", "repository-screen"], ["knowledge", "pane-a"],
    ["profile", "pane-a"],
    ["index", "pane-a"], ["settings"],
  ]);
  context.dispatcherOptions.at(-1).onResync("visible");
  context.pendingMessages.push({ projectKey: projectB.project_key,
    message: { kind: "get_system_settings" } });
  sockets.at(-1).open();
  assert.equal(context.pendingMessages.length, 1, "foreign queued reads stay fenced");
  sockets.at(-1).close();
  context.connectSocket();
  sockets.at(-1).open();
  old.onResync("visible");
  assert.equal(sockets.at(-1).sent.length, 2, "a stale dispatcher cannot resync a replacement socket");
});

test("a terminal receive failure replaces the owning connection and fences its old dispatcher", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  sockets[1].open();
  const old = context.dispatcherOptions.at(-1);
  old.onResync("receive-error");
  assert.equal(sockets.length, 3, "the native backlog cannot follow the failed terminal packet");
  sockets[2].open();
  assert.equal(sockets[1].readyState, 3);
  assert.deepEqual(sockets[2].sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }]);
  const count = context.received.length;
  old.receive({ kind: "terminal_output", data_base64: "stale" });
  old.onResync("receive-error");
  assert.equal(context.received.length, count);
  assert.equal(sockets.length, 3);
});

test("native foreground recovery does not require an observed hidden event", () => {
  const document = { hidden: false };
  let resumes = 0;
  let refreshes = 0;
  const reconnects = [];
  const reports = [];
  const refresh = () => { refreshes++; };
  const handlerSource = source.split('document.addEventListener("visibilitychange", ')[1].split("\n      }, { signal });")[0] + "\n}";
  const context = {
    document,
    projectViewReadiness: { visible() {} },
    socketReceiveDispatcher: { resume() { resumes++; } },
    socketProjectKey: projectA.project_key,
    connectSocket: force => reconnects.push(force),
    requestVisiblePmReports: force => reports.push(force),
    rearmVisibleTerminalViewportRefreshes: refresh,
    resumeKnowledgeEventRefresh: refresh, refreshVisibleKnowledgeWindows: refresh,
  };
  const handler = vm.runInNewContext(`(${handlerSource})`, context);
  handler({ isTrusted: true });
  assert.equal(resumes, 1, "native restore can arrive without a preceding hidden event");
  handler({ isTrusted: false });
  assert.equal(resumes, 1, "pane visibility notifications must not reset socket recovery");
  assert.equal(refreshes, 6, "both visible notifications retain the existing display refreshes");
  context.socketReceiveDispatcher = null;
  handler({ isTrusted: true });
  assert.deepEqual(reconnects, [true], "native restore also fences a replacement that has not opened yet");
  handler({ isTrusted: false });
  assert.deepEqual(reconnects, [true], "synthetic visibility cannot replace the pending connection");
  document.hidden = true;
  handler({ isTrusted: true });
  assert.equal(resumes, 1, "backgrounding never requests snapshots");
  assert.equal(refreshes, 12);
  assert.deepEqual(reports, [true, true, true, true], "visible restores force Reports; hidden notification does not");
  assert.deepEqual(reconnects, [true], "backgrounding never replaces the pending connection");
});

test("window reveal forces only its visible Reports snapshot and preserves terminal activation", () => {
  const requests = [], sent = [], activated = [];
  const pm = { id: "pm", is_pm: true };
  const context = vm.createContext({
    document: { hidden: false }, socket: { readyState: 1 }, WebSocket: { OPEN: 1 },
    socketProjectKey: "project", activeProjectKey: () => "project",
    activeWorkspace: () => ({ windows: [pm, { id: "other", is_pm: true }] }),
    visibleWindowData: () => true,
    requestPmReports: (id, force) => { requests.push([id, force]); return { kind: "load_pm_reports", id }; },
    send: request => sent.push(request.id),
    runTerminalRevealActivation: () => { activated.push("terminal"); return {}; },
    traceUi() {}, UI_TRACE_EVENT: {},
  });
  vm.runInContext(functionSource("requestVisiblePmReports") + "\n" + functionSource("activateTerminalOnReveal"), context);
  context.activateTerminalOnReveal("pm");
  assert.deepEqual(requests, [["pm", true]]);
  assert.deepEqual(sent, ["pm"]);
  assert.deepEqual(activated, ["terminal"]);
  context.activateTerminalOnReveal("pm");
  assert.deepEqual(sent, ["pm", "pm"], "PM attention stays fresh with the terminal visible");
});

test("foreground recovery replaces the native backlog without replaying mutations", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  const oldSocket = sockets[1];
  oldSocket.open();
  context.resyncCalls.length = 0;
  const oldDispatcher = context.dispatcherOptions.at(-1);
  context.send({ kind: "post_board_entry", id: "pane-a", body: "draft" });
  const sentBeforeResume = oldSocket.sent.length;
  oldDispatcher.onResync("visible");
  assert.equal(sockets.length, 3, "fresh snapshots need a transport without native buffered frames");
  assert.equal(oldSocket.readyState, 1, "keep the live input path until replacement OPEN");
  assert.equal(oldSocket.sent.length, sentBeforeResume, "do not append snapshots behind the native backlog");
  assert.equal(context.disposedDispatchers, 1);
  assert.equal(context.closeResetCount, 1, "the lost connection invalidates close preview authority");
  assert.equal(sockets[0].readyState, 0, "the retained catalog connection is untouched");
  const failedReplacement = sockets.at(-1);
  assert.equal(new URL(failedReplacement.url).searchParams.get("repo_hash"), projectA.project_key);
  const input = { kind: "terminal_input", id: "pane-a", data: "x" };
  const paneInput = { kind: "pane_send_input", session_id: "pane-a", text: "y" };
  assert.equal(context.send(input), "sent");
  assert.equal(context.send(paneInput), "sent");
  assert.deepEqual(oldSocket.sent.slice(-2), [input, paneInput], "input is delivered live, never queued for another prompt");
  assert.equal(context.pendingMessages.length, 0);
  oldSocket.handlers.message({ data: JSON.stringify({ kind: "terminal_output", id: "pane-a" }) });
  oldSocket.handlers.close();
  assert.deepEqual(context.received, [], "native messages from the old socket stay fenced");
  assert.equal(context.reconnectTimer, null, "an old close cannot delay the replacement");
  failedReplacement.close();
  context.reconnectCallbacks.at(-1)();
  const replacement = sockets.at(-1);
  assert.notEqual(replacement, failedReplacement, "retry replaces a connection that failed before OPEN");
  assert.equal(context.send(input), "sent", "a failed replacement keeps the same live input channel during retry");
  replacement.open();
  assert.equal(oldSocket.readyState, 3, "release the old transport after the replacement opens");
  assert.equal(context.droppedInputs, 0);
  assert.deepEqual(replacement.sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }], "one full sync and no mutation replay");
  assert.deepEqual(context.resyncCalls, [
    ["logs", "pane-a"], ["branches", "pane-a", "repository-screen"], ["knowledge", "pane-a"],
    ["profile", "pane-a"], ["index", "pane-a"], ["settings"],
  ]);
  oldDispatcher.onResync("visible");
  assert.equal(sockets.length, 4, "a stale dispatcher cannot replace the new socket");
});

test("recovery input handoff closes on a project switch and never crosses scopes", () => {
  const { context, sockets, select } = fixture();
  select(projectA.project_key);
  const old = sockets.at(-1);
  old.open();
  context.dispatcherOptions.at(-1).onResync("visible");
  const pending = sockets.at(-1);
  select("fedcba9876543210");
  assert.equal(old.readyState, 3);
  assert.equal(pending.readyState, 3);
  const before = old.sent.length;
  assert.equal(context.send({ kind: "terminal_input", id: "pane-b", data: "x" }), "unavailable");
  assert.equal(old.sent.length, before, "the former project must never receive the new project's input");
  sockets.at(-1).open();
  assert.deepEqual(sockets.at(-1).sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }]);
});


test("Reports history survives disconnect while the Project reconnects", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  const reportsView = { sessionId: "pm-session", controller: { update() {} } };
  context.pmChatViews.set("pm-window", reportsView);
  context.connectSocket();
  sockets[1].open();
  sockets[1].close();
  assert.equal(context.closeResetCount, 1, "disconnect must reach the Project lifecycle");
  assert.equal(context.reconnectTimer, 1, "disconnect must schedule reconnect");
  assert.equal(context.pmChatViews.get("pm-window"), reportsView, "durable Reports view is retained");
  context.connectSocket();
  assert.equal(new URL(sockets.at(-1).url).searchParams.get("repo_hash"), projectA.project_key);
  sockets.at(-1).open();
  assert.deepEqual(sockets.at(-1).sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }]);
});

test("project not found stops every reconnect for the route", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  sockets[1].open();
  context.dispatcherOptions.at(-1).onResync("visible");
  assert.equal(sockets[1].readyState, 1, "exercise not-found cleanup during the live input handoff");
  const reconnectCount = context.reconnectCallbacks.length;
  const connectionStates = [...context.connectionStates];
  assert.equal(context.notFoundRendered, undefined, "the initial false state must not close the route");
  vm.runInContext('projectRouteNotFoundModel.update(() => true)', context);
  assert.equal(context.notFoundRendered, 1);
  assert.ok(sockets.every((socket) => socket.readyState === 3));
  assert.equal(context.reconnectCallbacks.length, reconnectCount, "terminal close must not reserve reconnects");
  assert.deepEqual(context.connectionStates, connectionStates, "terminal close must not start an outage overlay");
  assert.equal(context.reconnectTimer, null);
  assert.equal(context.hubReconnectTimer, null);
  vm.runInContext('projectRouteNotFoundModel.update(() => true)', context);
  assert.equal(context.notFoundRendered, 1, "the same missing state must not rebuild the view");
  const count = sockets.length;
  context.connectSocket();
  assert.equal(sockets.length, count);
});

test("a project that opened under another address takes its page there", () => {
  const { context } = fixture({ routeProjectKey: projectA.project_key });
  const visited = [];
  context.projectUrlPath = key => `/p/${key}`;
  context.window.location.replace = url => visited.push(url);
  context.answer = { folder: undefined, movedTo: projectB.project_key };
  vm.runInContext("projectRouteNotFoundModel.update(() => answer)", context);
  assert.equal(visited.length, 1);
  assert.ok(visited[0].startsWith(`/p/${projectB.project_key}`));
  assert.equal(context.notFoundRendered, undefined);
});

test("a queued startup notification ignores a route that became missing", () => {
  for (const missing of [false, true]) {
    const queued = [], sent = [];
    const context = vm.createContext({
      startupAutoResumeReadySent: false, routeProjectMissing: false, socketReceiveDispatcherGeneration: 1,
      setTimeout() {}, clearTimeout() {}, cancelAnimationFrame() {},
      requestAnimationFrame(callback) { queued.push(callback); },
      send(message) { sent.push(message); },
      sinceOpened: () => 887.5,
    });
    vm.runInContext(functionSource('sendStartupAutoResumeReady'), context);
    context.sendStartupAutoResumeReady();
    context.routeProjectMissing = missing;
    queued[0]();
    assert.equal(sent.length, missing ? 0 : 1);
    // Issue #8105: the page reports the time since its project was asked for with readiness.
    if (!missing) assert.deepEqual({ ...sent[0] }, { kind: 'startup_auto_resume_ready', navigation_ms: 887.5 });
  }
});

test("canvas readiness is sent once on each connection after backend restarts", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket(); sockets[0].open(); sockets[1].open();
  for (let restart = 0; restart <= 3; restart++) {
    const connection = sockets.at(-1);
    const framesBefore = context.startupFrames.length;
    context.sendStartupAutoResumeReady();
    context.sendStartupAutoResumeReady();
    assert.equal(context.startupFrames.length, framesBefore + 1, "each connection needs a fresh readiness callback");
    context.startupFrames.at(-1)();
    assert.equal(connection.sent.filter(message => message.kind === "startup_auto_resume_ready").length, 1,
      `connection ${restart} must release its backend's startup gate exactly once`);
    if (restart < 3) {
      connection.close(); context.reconnectCallbacks.shift()(); sockets.at(-1).open();
    }
  }
});

test("canvas readiness survives suspended frames and discards old connection callbacks", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket(); sockets[0].open(); sockets[1].open();
  context.sendStartupAutoResumeReady();
  assert.equal(context.startupTimers.length, 1, "a background tab needs a timer fallback");
  const oldFrame = context.startupFrames.at(-1), oldTimer = context.startupTimers.at(-1);
  sockets[1].close(); context.connectSocket(); sockets.at(-1).open();
  context.sendStartupAutoResumeReady();
  const connection = sockets.at(-1);
  oldTimer(); oldFrame();
  assert.deepEqual(connection.sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }], "old callbacks cannot release a new backend");
  context.startupTimers.at(-1)(); // No animation frame runs in the background.
  context.startupFrames.at(-1)(); // Foregrounding later must not send twice.
  assert.equal(connection.sent.filter(message => message.kind === "startup_auto_resume_ready").length, 1);
});

test("a missing route ignores late receive work", () => {
  const context = vm.createContext({
    routeProjectMissing: true,
    closeProjectController: { receive() { assert.fail('a missing route must ignore received work'); } },
  });
  vm.runInContext(functionSource('receive'), context);
  context.receive({ kind: 'workspace_state', workspace: {} });
});


test("aggregate control events bypass held rendering frames and stale sockets stay fenced", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  const held = [];
  context.createSocketReceiveDispatcher = ({ receive }) => ({ handle(event) { held.push(() => receive(JSON.parse(event.data))); } });
  context.connectSocket();
  sockets[1].open();
  const old = sockets[1];
  const aggregate = { kind: "project_agent_aggregate", aggregate: { running_count: 2, unread: true, revision: 3 } };
  old.handlers.message({ data: JSON.stringify(aggregate) });
  assert.equal(context.received.at(-1)?.kind, "project_agent_aggregate");
  assert.equal(held.length, 0, "aggregate must never wait for animation frames");
  old.handlers.message({ data: JSON.stringify({ kind: "project_notification", notification: { transition_id: "one" } }) });
  assert.equal(context.received.at(-1)?.kind, "project_notification");
  assert.equal(held.length, 0, "desktop intent must not wait for animation frames in a hidden tab");
  old.handlers.message({ data: JSON.stringify({ kind: "workspace_state" }) });
  assert.equal(held.length, 1, "normal render scheduling must remain unchanged");
  old.close();
  context.connectSocket();
  sockets.at(-1).open();
  const before = context.received.length;
  old.handlers.message({ data: JSON.stringify(aggregate) });
  held[0]();
  assert.equal(context.received.length, before, "old control and queued render events remain fenced");
});

test("offline acknowledgement is ephemeral and never replays against a fresh connection", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  sockets[1].open();
  sockets[1].close();
  assert.equal(context.send({ kind: "project_aggregate_ack", revision: 99, visible: true, focused: true }), "unavailable");
  assert.equal(context.send({ kind: "project_client_attention", visible: true, focused: true, notification_permission: "granted" }), "unavailable");
  assert.equal(context.pendingMessages.length, 0, "stale attention must never replay after reconnect");
  context.connectSocket();
  sockets.at(-1).open();
  assert.deepEqual(sockets.at(-1).sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }]);
});


test("switch mutations never queue or replay, and a closed-socket race retains an unknown operation", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  const switching = createAgentSwitchModel(projectA.project_key);
  Object.assign(context, switching);
  vm.runInContext(functionSource("requestAgentSwitch"), context);
  context.connectSocket(); sockets[1].open(); sockets[1].close();
  const action = { kind: "request", operation_id: "operation-one", member_id: "member", expected_roster_revision: 3, target_issue_number: 42 };
  context.requestAgentSwitch(action);
  assert.equal(context.pendingMessages.length, 0, "an offline switch must not execute on the next Host");
  assert.deepEqual(switching.model.read().pending, action);
  assert.equal(switching.model.read().disconnected, true);
  assert.equal(context.send({ kind: "agent_switch", action: { kind: "cancel", operation_id: action.operation_id } }), "unavailable");
  assert.equal(context.pendingMessages.length, 0);
  context.connectSocket(); sockets.at(-1).open();
  assert.deepEqual(sockets.at(-1).sent, [{ kind: "frontend_ready" }, { kind: "get_system_settings" }]);
  sockets.at(-1).send = () => { throw new Error("connection closed during send"); };
  assert.doesNotThrow(() => assert.equal(context.send({ kind: "agent_switch", action }), "unavailable"));
  assert.equal(context.pendingMessages.length, 0);
});


// SPEC bug-report-sheet FR-009: a press while disconnected must not publish later.
test("a bug report uses only the current live socket and never queues a replay", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  sockets[1].open();
  const report = { kind: "bug_report", request_id: 1, action: "send", draft: { text: "It stopped" }, digest: "d" };
  assert.equal(context.send(report), "sent");
  sockets[1].close();
  assert.equal(context.send(report), "unavailable");
  assert.equal(context.pendingMessages.length, 0);
  const reconnects = context.bugReportReconnects;
  context.connectSocket();
  sockets.at(-1).open();
  assert.ok(sockets.at(-1).sent.every(message => message.kind !== "bug_report"));
  assert.equal(context.bugReportReconnects, reconnects + 1);
});

test("Hook Doctor repair uses only the current live socket and never queues a replay", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  sockets[1].open();
  const repair = { kind: "get_hook_doctor", request_id: 1, repair: true };
  assert.equal(context.send(repair), "sent");
  assert.deepEqual(sockets[1].sent.at(-1), repair, "a live explicit repair is allowed");
  sockets[1].close();
  assert.equal(context.send(repair), "unavailable");
  assert.equal(context.pendingMessages.length, 0);
  context.connectSocket();
  sockets.at(-1).open();
  assert.ok(sockets.at(-1).sent.every(message => message.kind !== "get_hook_doctor" || message.repair !== true));
  context.socketProjectKey = projectB.project_key;
  assert.equal(context.send(repair), "unavailable", "repair cannot use another project's socket");
  context.socketProjectKey = projectA.project_key;
  sockets.at(-1).send = () => { throw new Error("connection closed during repair send"); };
  assert.doesNotThrow(() => assert.equal(context.send(repair), "unavailable"));
  assert.equal(context.pendingMessages.length, 0, "a failed send is never retried after reconnect");
});

test("first project connection reads saved Works settings without a Settings host", () => {
  const { sockets, select } = fixture();
  select("0123456789abcdef"); sockets.at(-1).open();
  assert.equal(sockets.at(-1).sent.filter(message => message.kind === "get_system_settings").length, 1);
});


test("close choices, Task mutations and view receipts belong to their exact live connection and never queue", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key }); context.connectSocket();
  for (const kind of ['preview_close_project', 'confirm_close_project', 'cancel_close_project', 'project_view_ready', 'restart_wedged_owner', 'cancel_pm_request_task', 'reopen_pm_request_task', 'edit_issue']) {
    assert.equal(context.send({ kind }), 'unavailable');
  }
  assert.deepEqual(context.pendingMessages, []);
  sockets.at(-1).open();
  assert.equal(sockets.at(-1).sent.some(event => /close_project|project_view_ready|cancel_pm_request_task|reopen_pm_request_task/.test(event.kind)), false);
  for (const kind of ['cancel_pm_request_task', 'reopen_pm_request_task']) assert.equal(context.send({ kind }), 'sent');
  context.socketProjectKey = 'foreign';
  for (const kind of ['cancel_pm_request_task', 'reopen_pm_request_task']) assert.equal(context.send({ kind }), 'unavailable');
  assert.deepEqual(context.pendingMessages, []);
  context.socketProjectKey = projectA.project_key;
  sockets.at(-1).send = () => { throw new Error('connection closed during Task send'); };
  for (const kind of ['cancel_pm_request_task', 'reopen_pm_request_task']) {
    assert.doesNotThrow(() => assert.equal(context.send({ kind }), 'unavailable'));
  }
  assert.deepEqual(context.pendingMessages, []);
});

test("account login input belongs to its current connection and is never replayed", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  const input = { kind: "pool_account_login_input", login_id: "fixture-login", data: "fixture" };
  const copilot = { kind: "save_copilot_account", login: "fixture-user", token: "github_pat_FIXTURE_ONLY" };
  assert.equal(context.send(input), "unavailable");
  assert.equal(context.send(copilot), "unavailable");
  assert.deepEqual(context.pendingMessages, []);
  sockets.at(-1).open();
  assert.equal(sockets.at(-1).sent.some(event => [input.kind, copilot.kind].includes(event.kind)), false);
  assert.equal(context.send(input), "sent");
  assert.deepEqual(sockets.at(-1).sent.at(-1), input);
});

// SPEC #5016 AC-14: a Hub receive backlog that overflows (or fails) must not
// silently drop the catalog. It replaces the transport, which re-sends
// frontend_ready and so re-reads every Hub slice.
test("Hub dispatcher overflow reconnects the Hub socket instead of dropping state", () => {
  const { context, sockets } = fixture();
  context.connectHubSocket();
  const hub = sockets[0];
  hub.open();
  const options = context.dispatcherOptions.at(-1);
  assert.equal(typeof options.onResync, "function", "the Hub dispatcher has a resync owner");
  options.onResync("overflow");
  assert.equal(hub.readyState, 3, "the overflowed Hub transport is replaced");
  assert.equal(context.reconnectCallbacks.length, 1, "a reconnect is scheduled");
  context.reconnectCallbacks.shift()();
  const replacement = sockets.at(-1);
  assert.notEqual(replacement, hub);
  replacement.open();
  assert.ok(replacement.sent.some(message => message.kind === "frontend_ready"), "the new Hub socket re-reads its slices");
  // A stale dispatcher cannot close the replacement.
  options.onResync("overflow");
  assert.equal(replacement.readyState, 1);
});

test("#8126 short Project connections back off until the replacement has actually synced", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  let now = 0;
  context.performance.now = () => now;
  context.connectSocket();
  sockets[0].open();
  sockets[1].open();
  const snapshot = { kind: "workspace_state", workspace: {} };
  const stale = context.dispatcherOptions.at(-1);
  stale.receive(snapshot);
  for (const delay of [1000, 2000, 4000, 8000, 8000]) {
    now += 300;
    context.socket.close();
    assert.equal(context.reconnectDelays.at(-1), delay);
    now += delay;
    context.reconnectCallbacks.shift()();
    context.socket.open();
    assert.equal(context.socket.sent.filter(event => event.kind === "frontend_ready").length, 1);
    if (delay > 1000) {
      stale.receive(snapshot);
      context.dispatcherOptions.at(-1).receive({ kind: "log_entry" });
      assert.equal(context.connectionStates.at(-1), false, "a handshake alone cannot end repeated outages");
    }
  }
  context.dispatcherOptions.at(-1).receive(snapshot);
  assert.equal(context.connectionStates.at(-1), true);
  now += 6000;
  context.socket.close();
  assert.equal(context.reconnectDelays.at(-1), 1000, "a stable recovery resets the delay");
});

test("#8126 Hub and catalog refresh cannot bypass a Project retry or carry it into another scope", () => {
  const { context, sockets, select } = fixture();
  select(projectA.project_key);
  sockets[0].open();
  sockets[1].open();
  sockets[1].close();
  context.reconnectCallbacks.shift()();
  context.socket.open();
  context.socket.close();
  const retry = context.reconnectCallbacks.shift();
  sockets[0].close();
  context.reconnectCallbacks.shift()();
  select(projectA.project_key);
  assert.equal(sockets.length, 4, "only the Hub reconnects while the Project waits");
  select(projectB.project_key);
  const replacement = context.socket;
  replacement.open();
  retry();
  assert.equal(context.socket, replacement);
  assert.equal(context.connectionStates.at(-1), true);
  replacement.close();
  assert.equal(context.reconnectDelays.at(-1), 1000);
});

// Leaves the Project connected and synced after its retry delay reached 8000ms.
function syncedAfterLongestRetry() {
  const { context } = fixture({ routeProjectKey: projectA.project_key });
  const clock = { now: 0 };
  context.performance.now = () => clock.now;
  context.connectSocket();
  context.socket.open();
  const sync = () => context.dispatcherOptions.at(-1).receive({ kind: "workspace_state", workspace: {} });
  const retry = () => { context.reconnectCallbacks.pop()(); context.socket.open(); };
  for (const delay of [1000, 2000, 4000, 8000]) {
    context.socket.close();
    assert.equal(context.reconnectDelays.at(-1), delay);
    clock.now += delay;
    retry();
  }
  sync();
  return { context, clock, sync, retry };
}

test("#8891 replacing a stable Project connection restarts the retry delay", () => {
  const { context, clock } = syncedAfterLongestRetry();
  clock.now += 5000;
  const stable = context.socket;
  context.dispatcherOptions.at(-1).onResync("visible");
  assert.notEqual(context.socket, stable);
  context.socket.close();
  assert.equal(context.reconnectDelays.at(-1), 1000);
});

test("#8891 replacing an unstable Project connection keeps the extended retry delay", () => {
  const { context, clock, sync, retry } = syncedAfterLongestRetry();
  clock.now += 4999;
  context.dispatcherOptions.at(-1).onResync("visible");
  context.socket.close();
  assert.equal(context.reconnectDelays.at(-1), 8000);
  // Time spent waiting to retry is not connection stability.
  clock.now += 8000;
  retry();
  sync();
  clock.now += 300;
  context.socket.close();
  clock.now += 8000;
  retry();
  context.socket.close();
  assert.equal(context.reconnectDelays.at(-1), 8000);
});

// issue-monitor-autonomous-mode AC-080, AC-122: what starts, stops or orders
// work is refused on a lost connection, and never sent by the next one.
test("a press that changes what runs is refused while disconnected and never replayed", () => {
  const { context, sockets } = fixture({ routeProjectKey: "0123456789abcdef" });
  const presses = [
    { kind: "set_issue_monitor_autonomous_mode", enabled: true },
    { kind: "set_project_autonomy", running: true },
    { kind: "issue_monitor_queue_push", issue_numbers: [7] },
    { kind: "stop_window", id: "pane-a" },
    { kind: "close_window", id: "pane-a" },
  ];
  context.connectSocket();
  const project = sockets.at(-1); project.open();
  for (const press of presses) assert.equal(context.send(press), "sent");
  assert.equal(context.notSent, 0);
  // The connection closes under the press.
  const { send } = project;
  project.send = () => { throw new Error("closing"); };
  assert.equal(context.send(presses[0]), "unavailable");
  project.send = send;
  project.close();
  for (const press of presses) assert.equal(context.send(press), "unavailable");
  assert.equal(context.notSent, 6, "the person is told each time");
  assert.equal(context.send({ kind: "run_branch_cleanup", id: "pane-a", branches: ["work/issue-1"] }), "unavailable");
  assert.equal(context.send({ kind: "set_project_autonomy", running: false, force_stop: {} }), "unavailable");
  const quiet = [
    { kind: "start_overall_pm", request_id: 2 },
    { kind: "change_container", request_id: 1, action: "stop", folder: ".", service: "app" },
  ];
  for (const press of quiet) assert.equal(context.send(press), "unavailable");
  assert.equal(context.notSent, 6, "these say it on their own screens");
  assert.equal(context.send({ kind: "load_logs", id: "pane-a" }), "queued");
  context.connectSocket();
  const next = sockets.at(-1); next.open();
  const kinds = next.sent.map(message => message.kind);
  assert.ok(kinds.includes("load_logs"));
  for (const press of [...presses, ...quiet]) assert.ok(!kinds.includes(press.kind), press.kind);
});

// project-per-browser-tab FR-048: the most dangerous mistake of a page that
// goes from one project to the next is to act on the wrong one.
test("a project that another one took the page from sends nothing, on no connection", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectSocket();
  for (const socket of sockets) socket.open();
  assert.equal(context.send({ kind: "terminal_input", id: "agent-1", data: "y" }), "sent");
  const sent = sockets.map(socket => socket.sent.length);
  context.signal.aborted = true;
  for (const message of [
    { kind: "terminal_input", id: "agent-1", data: "rm" }, { kind: "pane_send_input", id: "agent-1", text: "go" },
    { kind: "close_window", id: "agent-1" }, { kind: "list_settings", id: "settings" },
  ]) assert.equal(context.send(message), "unavailable", message.kind);
  assert.deepEqual(sockets.map(socket => socket.sent.length), sent);
  assert.equal(context.pendingMessages?.length ?? 0, 0, "and keeps nothing for a later connection");
});

// Issue #8631: every open page took the whole project again, its settings
// included, each time an agent started, because its window got a session.
test("a terminal that shows another session asks for its own screen only", async () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  const reports = [];
  Object.assign(context, { queueMicrotask, requestVisiblePmReports: (...asked) => reports.push(asked) });
  vm.runInContext(source.slice(source.indexOf("      const terminalsWithoutScreen ="),
    source.indexOf("      function closeSocketInputHandoff()")), context);
  context.connectSocket();
  const project = sockets.at(-1); project.open();
  project.sent.length = 0; reports.length = 0;
  context.resyncCalls.length = 0;

  context.requestTerminalSnapshots(["agent-1"]);
  context.requestTerminalSnapshots(["agent-1", "pm"]);
  await Promise.resolve();
  const asked = project.sent.map(message => ({ kind: message.kind, ids: [...message.ids] }));
  assert.deepEqual(asked, [{ kind: "load_terminal_snapshots", ids: ["agent-1", "pm"] }]);
  assert.deepEqual(reports, [[true, "agent-1"], [true, "pm"]], "a PM shows its reports again");
  assert.equal(context.resyncCalls.length, 0);

  // The next connection brings every screen.
  context.requestTerminalSnapshots(["agent-1"]);
  project.close();
  await Promise.resolve();
  assert.equal(project.sent.length, 1);
  assert.ok(!(context.pendingMessages ?? []).some(entry => entry.message?.kind === "load_terminal_snapshots"));
});

// settings-and-profiles FR-048: the change goes out on the project's connection.
test("a change of the PM's look is given up when the connection that carried it closes", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectHubSocket();
  context.connectSocket();
  const [hub, project] = [sockets[0], sockets.at(-1)];
  assert.notEqual(hub, project);
  hub.open(); project.open();
  assert.equal(context.send({ kind: "set_pm_look", name: "Test Pilot" }), "sent");
  assert.equal(project.sent.at(-1).kind, "set_pm_look");
  hub.close();
  assert.equal(context.pmLookLost, 0, "the answer can still come");
  project.close();
  assert.equal(context.pmLookLost, 1);
});

test("a change of the PM's look is given up when the page connects anew, as the old answer is not read", () => {
  const { context, sockets } = fixture({ routeProjectKey: projectA.project_key });
  context.connectHubSocket();
  context.connectSocket();
  sockets[0].open(); sockets.at(-1).open();
  context.connectSocket(true);
  assert.equal(context.pmLookLost, 1);
});

test("only a connection asks for everything", () => {
  const callers = source.split("requestSocketSnapshots()").length - 1;
  assert.equal(callers, 2, "its definition and the recovery of a connection");
});
