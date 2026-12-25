// SPEC-2959: Work-lane grouping for the Board timeline.
// Verifies groupBoardLanes() assigns entries to lanes by audience /
// origin_branch / General, orders lanes by activity with Done/Archived last,
// and resolves lane labels with the title_summary → title → branch → id chain.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { BOARD_POST_TYPES, boardConsultText, boardPostType, boardWorkName, boardWorks, groupBoardLanes,
  groupBoardThreads, GENERAL_LANE_KEY, visibleBoardThreads } from "../board-surface.js";
import { keepHomeQuote, takeHomeQuote } from "../home-quote.js";

// SPEC-3064 Phase 3 (E6c): the Board renderers moved from app.js into
// board-logs-surface.js; source-pattern asserts scan both files so the
// dispatcher case arms (app.js) and the moved renderers stay covered.
const appSource = [
  readFileSync(new URL("../../web-react/src/surfaces/BoardComposer.jsx", import.meta.url), "utf8"),
  readFileSync(new URL("../../web-react/src/surfaces/BoardTimeline.jsx", import.meta.url), "utf8"),
  readFileSync(
    resolve(dirname(fileURLToPath(import.meta.url)), "../app.js"),
    "utf8",
  ),
  readFileSync(
    resolve(dirname(fileURLToPath(import.meta.url)), "../board-logs-surface.js"),
    "utf8",
  ),
].join("\n");

const workspaces = [
  {
    id: "ws-strip",
    titleSummary: "status-strip",
    branch: "work/0825",
    lifecycle: "active",
  },
  { id: "ws-thread", title: "Board threading", branch: "work/1023", lifecycle: "active" },
  { id: "ws-old", branch: "work/old", lifecycle: "archived" },
];

function entry(overrides) {
  return {
    id: overrides.id,
    author_kind: overrides.author_kind || "agent",
    body: overrides.body || "x",
    created_at: overrides.created_at,
    updated_at: overrides.updated_at || overrides.created_at,
    audience: overrides.audience || [],
    origin_branch: overrides.origin_branch || null,
  };
}

test("audience workspace id maps an entry to its Work lane", () => {
  const lanes = groupBoardLanes(
    [entry({ id: "a", audience: ["ws-strip"], created_at: "2026-06-01T10:00:00Z" })],
    { workspaces },
  );
  assert.equal(lanes.length, 1);
  assert.equal(lanes[0].key, "ws-strip");
  assert.equal(lanes[0].label, "status-strip");
});

test("origin_branch falls back to its Work lane when audience is empty", () => {
  const lanes = groupBoardLanes(
    [entry({ id: "a", origin_branch: "work/1023", created_at: "2026-06-01T10:00:00Z" })],
    { workspaces },
  );
  assert.equal(lanes[0].key, "ws-thread");
  assert.equal(lanes[0].label, "Board threading");
});

test("broadcast / unattributed entries land in the General lane", () => {
  const lanes = groupBoardLanes(
    [entry({ id: "a", created_at: "2026-06-01T09:50:00Z" })],
    { workspaces },
  );
  assert.equal(lanes[0].key, GENERAL_LANE_KEY);
  assert.equal(lanes[0].label, "General");
  assert.equal(lanes[0].isGeneral, true);
});

test("lanes order by latest activity with Done/Archived pushed to the end", () => {
  const lanes = groupBoardLanes(
    [
      entry({ id: "old", audience: ["ws-old"], created_at: "2026-06-01T11:00:00Z" }),
      entry({ id: "strip", audience: ["ws-strip"], created_at: "2026-06-01T10:00:00Z" }),
      entry({ id: "thread", audience: ["ws-thread"], created_at: "2026-06-01T10:30:00Z" }),
    ],
    { workspaces },
  );
  // ws-old is archived → last, despite the newest timestamp. Active lanes
  // order by latest activity desc (ws-thread 10:30 before ws-strip 10:00).
  assert.deepEqual(
    lanes.map((lane) => lane.key),
    ["ws-thread", "ws-strip", "ws-old"],
  );
  assert.equal(lanes[2].isDone, true);
});

test("entries within a lane stay in chronological order", () => {
  const lanes = groupBoardLanes(
    [
      entry({ id: "second", audience: ["ws-strip"], created_at: "2026-06-01T10:05:00Z" }),
      entry({ id: "first", audience: ["ws-strip"], created_at: "2026-06-01T10:00:00Z" }),
    ],
    { workspaces },
  );
  assert.deepEqual(
    lanes[0].entries.map((e) => e.id),
    ["first", "second"],
  );
});

test("unknown audience workspace id falls back to using the id as the label", () => {
  const lanes = groupBoardLanes(
    [entry({ id: "a", audience: ["ws-ghost"], created_at: "2026-06-01T10:00:00Z" })],
    { workspaces },
  );
  assert.equal(lanes[0].key, "ws-ghost");
  assert.equal(lanes[0].label, "ws-ghost");
});

test("composer To: selector offers everyone and resolves a default target (SPEC-2959)", () => {
  assert.match(appSource, /"board-composer-to-select/);
  assert.match(appSource, /<option value=\{generalKey\}>To everyone</);
  assert.match(appSource, /function boardComposerTarget\(state\)/);
});

// SPEC board-window FR-038..FR-044.
const at = (second) => new Date(Date.UTC(2026, 11, 25) + second * 1000).toISOString();
const post = (id, second, extra = {}) => ({ ...entry({ id, created_at: at(second) }), kind: "status", ...extra });

test("replies sit under the post that opened the thread, also a reply to a reply (AC-021)", () => {
  const entries = [post("a", 0), post("b", 1), post("a1", 2, { parent_id: "a" }),
    post("a2", 3, { parent_id: "a1" }), post("lost", 4, { parent_id: "not-loaded" })];
  const threads = groupBoardThreads(entries);
  assert.deepEqual(threads.map(({ id, replies }) => [id, replies.map((reply) => reply.id)]),
    [["a", ["a1", "a2"]], ["b", []], ["lost", []]]);
  const next = groupBoardThreads([...entries, post("b1", 5, { parent_id: "b" })], threads);
  assert.equal(next[0], threads[0], "a thread that did not change is not drawn again");
  assert.notEqual(next[1], threads[1]);
});

test("a reply that carries an earlier clock keeps its thread in the opening post's place", () => {
  const threads = groupBoardThreads([post("b1", 0, { parent_id: "b" }), post("a", 1), post("b", 2)]);
  assert.deepEqual(threads.map(({ id }) => id), ["a", "b"]);
  const loop = groupBoardThreads([post("x", 0, { parent_id: "y" }), post("y", 1, { parent_id: "x" })]);
  assert.equal(loop.flatMap(({ root, replies }) => [root, ...replies]).length, 2, "a parent loop loses no post");
});

test("every stored kind reads as one of three types, and each type is written as one kind (AC-022)", () => {
  const read = Object.groupBy(["request", "status", "next", "claim", "impact", "question", "blocked", "handoff", "decision"],
    (kind) => boardPostType({ kind }));
  assert.deepEqual({ ...read }, { question: ["request", "question"], finding: ["impact", "decision"],
    report: ["status", "next", "claim", "blocked", "handoff"] });
  for (const type of BOARD_POST_TYPES) assert.equal(boardPostType({ kind: type.kind }), type.id);
});

test("the Work list counts whole threads, puts unread Works first and finished ones last (AC-023)", () => {
  const named = workspaces.map((work) => work.id === "ws-thread" ? { ...work, issueNumbers: [42] } : work);
  const threads = groupBoardThreads([
    post("old", 9, { audience: ["ws-old"] }), post("t", 1, { audience: ["ws-thread"] }),
    post("t1", 2, { parent_id: "t" }), post("s", 3, { audience: ["ws-strip"] }), post("all", 4),
  ]);
  const works = boardWorks(threads, { workspaces: named, unread: new Map([["t1", true], ["s", false]]) });
  assert.deepEqual(works.map((work) => [boardWorkName(work), work.count, work.unread]),
    [["#42", 2, 1], ["Everyone", 1, 0], ["status-strip", 1, 0], ["work/old", 1, 0]]);
  const view = (state) => visibleBoardThreads(threads, state, { works }).map(({ id }) => id);
  assert.deepEqual(view({ audienceFilter: "all", laneKey: "ws-thread" }), ["t"]);
  assert.deepEqual(view({ audienceFilter: "all", typeFilter: "question" }), []);
  assert.deepEqual(view({ audienceFilter: "workspace", currentWorkspaceId: ["ws-strip"] }), ["s", "all"]);
});

test("a thread is for you when any of its posts is", () => {
  const threads = groupBoardThreads([post("a", 0), post("b", 1),
    post("a1", 2, { parent_id: "a", mentions: [{ target_kind: "user", target: "you" }] })]);
  assert.deepEqual(visibleBoardThreads(threads, { audienceFilter: "for_you" }).map(({ id }) => id), ["a"]);
});

test("a question to the PM quotes the post, its author and its title (AC-026)", () => {
  const question = { kind: "question", author: "Codex", author_kind: "agent", origin_agent_name: "Aster", body: "Keep the old name?" };
  assert.equal(boardConsultText(question), "About the Board question from Aster (Codex) \u201cKeep the old name?\u201d:\n");
  assert.match(boardConsultText({ ...question, kind: "decision", title: "Names" }), /^About the Board finding .*\u201cNames\u201d/);
  const storage = new Map();
  const win = { sessionStorage: { setItem: (key, value) => storage.set(key, value),
    getItem: (key) => storage.get(key) ?? null, removeItem: (key) => storage.delete(key) } };
  keepHomeQuote(win, { project: "p", text: boardConsultText(question) });
  assert.deepEqual(takeHomeQuote(win), { project: "p", text: boardConsultText(question) });
});
