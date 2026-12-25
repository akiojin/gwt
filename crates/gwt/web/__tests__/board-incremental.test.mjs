import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { parseHTML } from "linkedom";

const source = readFileSync(new URL("../board-logs-surface.js", import.meta.url), "utf8")
  .replace('from "/board-surface.js"', `from "${new URL("../board-surface.js", import.meta.url).href}"`)
  .replace('from "/ui-state-store.js"', `from "${new URL("../ui-state-store.js", import.meta.url).href}"`).replace('from "/react/islands.js"', `from "${new URL("../react/islands.js", import.meta.url).href}"`);
const { createBoardLogsSurface } = await import(
  `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`,
);

function fixture(onNotification) {
  const sent = [], notifications = [];
  const surface = createBoardLogsSurface({
    send: event => sent.push(event),
    windowMap: new Map(),
    pushAlertToast: notice => {
      notifications.push(notice);
      onNotification?.(surface.ensureBoardState("board"));
    },
    activeWorkspace: () => ({ windows: [{ id: "board", preset: "board" }] }),
    focusOrSpawnPreset: () => {},
    activeProjectTab: () => null,
    projectWindowContextById: () => null,
    getActiveWorkProjection: () => null,
  });
  const state = surface.ensureBoardState("board");
  const receive = (entries, hasMoreBefore = false) => surface.applyBoardLogsReceiveEvent({
    kind: "board_entries", id: "board", entries, has_more_before: hasMoreBefore,
  });
  return { surface, state, receive, sent, notifications };
}

function entry(id, body = id) {
  return { id, body, created_at: `2026-10-15T00:00:0${id}Z` };
}

test("Board destination batches settings and names a retired place that can come back to this computer", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { document } = parseHTML('<div id="board"><div class="window-body"></div></div><div id="second"><div class="window-body"></div></div>');
  const previousDocument = globalThis.document;
  const previousWindow = globalThis.window;
  globalThis.window = document.defaultView;
  t.after(() => { globalThis.window = previousWindow; });
  globalThis.document = document;
  t.after(() => { globalThis.document = previousDocument; });
  const frames = new Map();
  const previousRequestFrame = globalThis.requestAnimationFrame;
  const previousCancelFrame = globalThis.cancelAnimationFrame;
  globalThis.requestAnimationFrame = callback => { frames.set(callback, callback); return callback; };
  globalThis.cancelAnimationFrame = callback => frames.delete(callback);
  t.after(() => {
    globalThis.requestAnimationFrame = previousRequestFrame;
    globalThis.cancelAnimationFrame = previousCancelFrame;
  });
  const flush = () => { for (const callback of [...frames.values()]) callback(); };
  const sent = [];
  const windows = [];
  let projectRoot = "/project-a";
  const surface = createBoardLogsSurface({
    send: event => sent.push(event),
    createNode: (tag, className, text) => {
      const node = document.createElement(tag);
      node.className = className;
      if (text != null) node.textContent = text;
      return node;
    },
    windowMap: new Map([["board", document.getElementById("board")], ["second", document.getElementById("second")]]),
    activeWorkspace: () => ({ windows }),
    activeProjectTab: () => ({ project_root: projectRoot }),
    getActiveWorkProjection: () => null,
  });
  for (const [root, channel, signed_in] of [["/project-a", "#alpha", true], ["/project-b", "#beta", false]]) {
    surface.applyProjectBoardConfigEventToBoard({ project_root: root, provider: "slack", signed_in,
      channel, resolved_provider: "slack", resolved_channel: channel });
  }
  const body = document.querySelector(".window-body");
  // Only a destination without a sign-in carries the mark.
  for (const [root, channel] of [["/project-a", "#alpha"], ["/project-b", "#beta ⚠"]]) {
    projectRoot = root;
    surface.mountBoardWindow({ id: "board", preset: "board" }, body);
    assert.equal(body.querySelector(".board-destination-text").textContent, `Slack ${channel}`);
  }
  flush();
  assert.ok(!sent.some(event => event.kind === "get_project_board_config"));
  projectRoot = "/project-a";
  surface.mountBoardWindow({ id: "second", preset: "board" }, document.querySelector("#second .window-body"));
  windows.push({ id: "board", preset: "board" }, { id: "second", preset: "board" });
  const before = [...document.querySelectorAll(".board-destination-text")];
  const updates = windows.map(({ id }) =>
    t.mock.method(surface.ensureBoardState(id).toolbarIsland, "update"));
  const destinationRenders = () => updates.map(update => update.mock.callCount());
  for (let index = 0; index < 50; index++) {
    surface.applyProjectBoardConfigEventToBoard({ project_root: projectRoot, provider: "slack", signed_in: true,
      channel: `#burst-${index}`, resolved_provider: "slack", resolved_channel: `#burst-${index}` });
  }
  assert.deepEqual(destinationRenders(), [0, 0], "receipt must not render before the frame");
  assert.deepEqual([...document.querySelectorAll(".board-destination-text")], before);
  assert.equal(frames.size, 1, "all updates share one scheduled frame");
  flush();
  assert.deepEqual(destinationRenders(), [1, 1], "each Board renders once from the latest configuration");
  assert.equal(frames.size, 0);
  for (const chip of document.querySelectorAll(".board-destination-text")) {
    assert.equal(chip.textContent, "Slack #burst-49");
  }
  surface.applyProjectBoardConfigEventToBoard({ project_root: "", resolved_channel: "#invalid" });
  assert.equal(frames.size, 0);

  sent.length = 0;
  document.querySelector("[data-action='board-keep-here']").click();
  assert.deepEqual(sent, [{ kind: "update_project_board_config", project_root: "/project-a", provider: "local" }],
    "the saved channel is left out, so it stays");
  sent.length = 0;
  surface.resyncBoardLogs(["board", "second"]);
  assert.deepEqual(sent.filter(event => event.kind === "get_project_board_config"),
    [{ kind: "get_project_board_config", project_root: "/project-a" }],
    "reconnect refreshes the shared destination once even when already cached");
  surface.applyProjectBoardConfigEventToBoard({ project_root: projectRoot,
    resolved_provider: "local" });
  flush();
  for (const chip of document.querySelectorAll(".board-destination-text")) {
    assert.equal(chip.textContent, "Local");
  }
  assert.equal(document.querySelector("[data-action='board-keep-here']"), null);
  assert.ok(!sent.some(event => event.kind === "update_project_board_config"));
  sent.length = 0;
  surface.resyncBoardLogs(["logs"]);
  projectRoot = "";
  surface.resyncBoardLogs(["board"]);
  assert.ok(!sent.some(event => event.kind === "get_project_board_config"));
});

test("Issue #5531: resync reissues lost Board and Logs reads without clearing the composer", () => {
  const { surface, state, sent } = fixture();
  state.loading = true;
  state.loadingOlder = true;
  state.composerBody = "Unsent draft";
  state.pendingSubmit = { body: "Submitted draft" };
  const log = surface.ensureLogState("logs");
  log.loading = true;
  log.scope = "global";
  log.query = "retained filter";
  surface.ensureBoardState("other-project").loading = true;

  surface.resyncBoardLogs(["board", "logs"]);

  assert.deepEqual(sent, [
    { kind: "load_board", id: "board", all: true },
    { kind: "load_logs", id: "logs", scope: "global" },
  ]);
  assert.equal(state.loadingOlder, false);
  assert.equal(state.resetToLatest, true, "a lost history page must not create a gap with the latest window");
  assert.equal(state.composerBody, "Unsent draft");
  assert.equal(state.pendingSubmit.body, "Submitted draft");
  assert.equal(log.query, "retained filter");
});

test("Board incremental entries preserve history, update IDs, and ignore repeated mention notifications", () => {
  const { surface, state, receive, notifications } = fixture(state => {
    assert.ok(Object.isFrozen(state.entries), "notify only after the shared snapshot is committed");
    assert.ok(Object.isFrozen(state.entries.at(-1).mentions));
    assert.equal(state.entries.at(-1).content.body, "3");
  });
  receive([entry("2")], true);
  surface.applyBoardLogsReceiveEvent({
    kind: "board_history_page", id: "board", entries: [entry("1")], has_more_before: true,
  });
  const addressed = { ...entry("3"), mentions: [{ target_kind: "user", target: "you" }] };
  receive([addressed]);
  receive([addressed]);
  receive([{ ...entry("2", "edited"), updated_at: "2026-10-15T00:01:00Z" }]);

  assert.deepEqual(state.entries.map(row => [row.id, row.body]), [
    ["1", "1"], ["2", "edited"], ["3", "3"],
  ]);
  assert.deepEqual(state.entries.map(row => row.content), [
    // SPEC #5016 AC-019: Board bodies carry the host's typed Markdown tree.
    { type: "markdown_tree", nodes: [], body: "1" },
    { type: "markdown_tree", nodes: [], body: "edited" },
    { type: "markdown_tree", nodes: [], body: "3" },
  ], "both history and current entries commit their content type before rendering");
  assert.ok(state.entries.every(row => Object.isFrozen(row.content)));
  assert.equal(state.oldestEntryId, "1");
  assert.equal(state.hasMoreBefore, true);
  assert.equal(state.forYouUnread, 1);
  assert.equal(notifications.length, 1);
});

test("Issue #5531: a lost post reply settles from the recovered Board without losing the draft", () => {
  for (const delivered of [false, true]) {
    const { surface, state, receive } = fixture();
    state.composerBody = "Submitted draft";
    state.submitting = true;
    state.pendingSubmit = { body: state.composerBody, parentId: null, existingEntryIds: new Set() };
    surface.resyncBoardLogs(["board"]);
    receive(delivered ? [{ ...entry("posted", state.composerBody), author_kind: "user" }] : []);
    assert.equal(state.submitting, false, "a dropped failure cannot lock Post forever");
    assert.equal(state.pendingSubmit, null);
    assert.equal(state.composerBody, delivered ? "" : "Submitted draft");
    assert.equal(Boolean(state.error), !delivered, "an unconfirmed write must be explicit");
  }
});

test("Board scope changes request a fresh projection through the existing all flag", () => {
  const { surface, state, receive, sent } = fixture();
  state.audienceFilter = "workspace";
  surface.requestBoard("board");
  receive([entry("1")]);
  state.audienceFilter = "all";
  surface.requestBoard("board");
  receive([entry("1"), entry("2")]);
  state.audienceFilter = "workspace";
  surface.requestBoard("board");
  assert.deepEqual(sent, [
    { kind: "load_board", id: "board", all: false },
    { kind: "load_board", id: "board", all: true },
    { kind: "load_board", id: "board", all: false },
  ]);
});

function longRunEntry(index) {
  return { id: `post-${index}`, body: `Update ${index}`,
    created_at: new Date(Date.UTC(2026, 9, 15) + index * 1000).toISOString() };
}

test("Board bounds 10,000 pushes and retrieves evicted entries through the history cursor", () => {
  const { surface, state, receive, sent } = fixture();
  for (let index = 0; index < 10_000; index++) {
    receive([longRunEntry(index)]);
    assert.ok(state.entries.length <= 1000, `retention exceeded at push ${index}`);
  }
  assert.equal(state.entries.length, 1000);
  assert.equal(state.entries[0].id, "post-9000");
  assert.equal(state.entries.at(-1).id, "post-9999");
  assert.equal(state.hasMoreBefore, true);
  surface.requestOlderBoardEntries("board");
  assert.equal(sent.at(-1).before_entry_id, "post-9000");
  surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "board",
    entries: Array.from({ length: 50 }, (_, i) => longRunEntry(8950 + i)), has_more_before: true });
  assert.equal(state.entries.length, 1000);
  assert.equal(state.entries[0].id, "post-8950");
  assert.equal(state.hasNewerEntries, true);
  // Live pushes cannot punch a gap into the bounded history window.
  receive([longRunEntry(10_000)]);
  assert.equal(state.entries.at(-1).id, "post-9949");
  surface.requestOlderBoardEntries("board");
  assert.equal(sent.at(-1).before_entry_id, "post-8950");
});

test("Board focus reloads the latest window when the target was evicted by history paging", () => {
  const { surface, state, receive, sent } = fixture();
  receive(Array.from({ length: 1050 }, (_, i) => longRunEntry(i)));
  surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "board",
    entries: Array.from({ length: 50 }, (_, i) => longRunEntry(i)), has_more_before: false });
  surface.requestBoard("board");
  surface.focusBoardEntry("post-1049");
  assert.equal(sent.length, 1, "focus waits for the in-flight refresh");
  receive([longRunEntry(999)]);
  assert.equal(sent.length, 2, "refresh completion starts the latest reload");
  assert.equal(sent.at(-1).kind, "load_board");
  receive(Array.from({ length: 50 }, (_, i) => longRunEntry(1000 + i)));
  assert.equal(state.entries.at(-1).id, "post-1049");
  assert.equal(state.hasNewerEntries, false);
});

test("Board latest reload waits for pending history instead of merging disjoint windows", () => {
  const { surface, state, receive, sent } = fixture();
  receive(Array.from({ length: 1050 }, (_, i) => longRunEntry(1000 + i)), true);
  surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "board",
    entries: Array.from({ length: 50 }, (_, i) => longRunEntry(1000 + i)), has_more_before: true });
  surface.requestOlderBoardEntries("board");
  surface.requestBoard("board", true);
  assert.equal(sent.at(-1).kind, "load_board_history");
  surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "board",
    entries: Array.from({ length: 50 }, (_, i) => longRunEntry(950 + i)), has_more_before: true });
  assert.equal(sent.at(-1).kind, "load_board");
  receive(Array.from({ length: 50 }, (_, i) => longRunEntry(2000 + i)), true);
  assert.equal(state.entries.length, 50);
  assert.equal(state.entries[0].id, "post-2000");
  assert.equal(state.hasNewerEntries, false);
});

test("Board live pushes preserve an in-flight history cursor without leaving an entry gap", () => {
  const { surface, state, receive } = fixture();
  receive(Array.from({ length: 1000 }, (_, i) => longRunEntry(1000 + i)), true);
  surface.requestOlderBoardEntries("board");
  receive([longRunEntry(2000)]);
  surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "board",
    entries: Array.from({ length: 50 }, (_, i) => longRunEntry(950 + i)), has_more_before: true });
  assert.deepEqual(state.entries.map((entry) => entry.id),
    Array.from({ length: 1000 }, (_, i) => `post-${950 + i}`));
  assert.equal(state.hasNewerEntries, true);
});

// SPEC board-window FR-043 / AC-023.
test("posts that arrive after the first read are unread; history and your own posts are not", () => {
  const { surface, state, receive } = fixture();
  receive([longRunEntry(10)], true);
  assert.equal(state.unread.size, 0, "opening the Board marks nothing");
  receive([longRunEntry(11), { ...longRunEntry(12), author_kind: "user" }]);
  surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "board", entries: [longRunEntry(5)], has_more_before: false });
  receive([longRunEntry(6)]);
  assert.deepEqual([...state.unread], [["post-11", true]]);
});

// SPEC board-window FR-042 / AC-024.
test("a reply goes to the Work and the author of its post and leaves the new post's draft alone", () => {
  const { surface, state, receive, sent } = fixture();
  receive([{ ...entry("1"), author: "Codex", author_kind: "agent", origin_agent_id: "codex", audience: ["work-a"] }]);
  Object.assign(state, { composerBody: "Unsent post", composerTitle: "Subject", replyParentId: "1" });
  state.replyDrafts.set("1", " Agreed ");
  surface.submitBoardEntry("board", true);
  surface.submitBoardEntry("board", true);
  assert.equal(sent.length, 1, "one reply is sent once");
  assert.deepEqual(sent[0], { kind: "post_board_entry", id: "board", entry_kind: "status", body: "Agreed", title: null,
    parent_id: "1", topics: [], owners: [], mentions: [{ target_kind: "agent", target: "codex", label: "Codex" }],
    target_workspace: "work-a", broadcast: false });
  receive([{ ...entry("2", "Agreed"), author_kind: "user", parent_id: "1" }]);
  assert.equal(state.replyParentId, null);
  assert.equal(state.replyDrafts.size, 0);
  assert.equal(state.focusEntryId, "2");
  assert.deepEqual([state.composerBody, state.composerTitle], ["Unsent post", "Subject"]);
});

test("the post types you choose are stored as their kinds, and a hidden post returns to all posts", () => {
  const { surface, state, receive, sent } = fixture();
  receive([entry("1")]);
  Object.assign(state, { composerBody: "Found it", composerType: "finding", typeFilter: "question" });
  surface.submitBoardEntry("board");
  assert.equal(sent[0].entry_kind, "impact");
  receive([{ ...entry("2", "Found it"), author_kind: "user", kind: "impact" }]);
  assert.equal(state.typeFilter, "");
  assert.equal(state.composerBody, "");
});

test("only a new reply from someone else is announced as a reply for you", () => {
  const forYou = { mentions: [{ target_kind: "user", target: "you" }] };
  const { state, receive, notifications } = fixture();
  receive([{ ...entry("2"), ...forYou }], true);
  assert.equal(notifications.length, 0, "a reply that was already there is not news");
  receive([{ ...entry("3"), ...forYou, author_kind: "user" }]);
  receive([{ ...entry("1"), ...forYou }]);
  assert.equal(notifications.length, 0, "neither your own reply nor an older one is news");
  receive([{ ...entry("4"), ...forYou, author_kind: "agent" }]);
  assert.equal(notifications.length, 1);
  assert.equal(state.forYouUnread, 1);
});

test("a post that arrives while older posts load joins the window when there is room", () => {
  const { surface, state, receive } = fixture();
  receive([longRunEntry(1000)], true);
  surface.requestOlderBoardEntries("board");
  receive([longRunEntry(1001)]);
  surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "board", entries: [longRunEntry(999)], has_more_before: false });
  assert.deepEqual(state.entries.map(({ id }) => id), ["post-999", "post-1000", "post-1001"]);
  assert.equal(state.hasNewerEntries, false);
});
