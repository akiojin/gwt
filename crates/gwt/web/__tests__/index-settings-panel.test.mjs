// SPEC-1939 Phase 15 — Index window health panel renderer.

import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { INDEX_SCOPE_IDS, buildIndexHealthSummary, indexSettingsProps } from "../index-settings-panel.js";
import { mountIsland } from "../react/islands.js";

// The health table of the search window, as its host shows it.
const islands = new WeakMap();
function showIndexHealth({ panel, status, projectRoot, send }) {
  const props = { view: { tab: "health", query: "" }, actions: {}, health: indexSettingsProps({ status, projectRoot, send }) };
  if (islands.has(panel)) islands.get(panel).update(props);
  else islands.set(panel, mountIsland("search-window", panel, props));
}

const previousWindow = globalThis.window;
test.afterEach(() => { globalThis.window = previousWindow; });

function fixture() {
  const { document } = parseHTML(
    `<!doctype html><body><section id="panel"></section></body>`,
  );
  globalThis.window = document.defaultView;
  const sent = [];
  return {
    document,
    panel: document.getElementById("panel"),
    send: (message) => {
      sent.push(message);
    },
    sent,
  };
}

test("the index health shows empty hint when no project root is selected", () => {
  const ctx = fixture();
  showIndexHealth({
    panel: ctx.panel,
    status: null,
    projectRoot: "",
    send: ctx.send,
  });

  const empty = ctx.panel.querySelector("[data-role='index-settings-empty']");
  assert.ok(empty, "expected the empty state placeholder");
  assert.equal(
    ctx.panel.querySelector(".index-health-table [data-action='refresh-index-status']"),
    null,
    "without a project root the empty state must not send refresh requests",
  );
  assert.doesNotMatch(empty.textContent, /Open Project/i);
  assert.equal(ctx.panel.querySelector("table"), null);
});

test("the index health shows refresh action when status is unavailable for a project", () => {
  const ctx = fixture();
  showIndexHealth({
    panel: ctx.panel,
    status: null,
    projectRoot: "/abs/repo",
    send: ctx.send,
  });

  const empty = ctx.panel.querySelector("[data-role='index-settings-empty']");
  assert.ok(empty, "expected the empty state placeholder");
  assert.match(empty.textContent, /Status unavailable/);
  assert.match(empty.textContent, /Refresh status/);
  assert.doesNotMatch(empty.textContent, /Open Project/i);
  assert.equal(ctx.panel.querySelector("table"), null);

  const refresh = ctx.panel.querySelector(".index-health-table [data-action='refresh-index-status']");
  assert.ok(refresh, "expected a project-scoped refresh action");
  refresh.click();
  assert.deepEqual(ctx.sent, [
    {
      kind: "refresh_index_status",
      project_root: "/abs/repo",
    },
  ]);
});

test("the index health distinguishes an empty status payload from unavailable status", () => {
  const ctx = fixture();
  showIndexHealth({
    panel: ctx.panel,
    status: {
      state: "skipped",
      detail: "Project index bootstrap has not produced a full status yet.",
      scopes: {},
      worktrees: {},
    },
    projectRoot: "/abs/repo",
    send: ctx.send,
  });

  assert.equal(
    ctx.panel.querySelector("[data-role='index-settings-empty']"),
    null,
    "a real status payload should not be rendered as unavailable bootstrap state",
  );
  const status = ctx.panel.querySelector("[data-role='index-settings-status']");
  assert.ok(status, "expected a status-specific fallback message");
  assert.match(status.textContent, /skipped/i);
  assert.match(status.textContent, /Project index bootstrap/);
});

test("the index health renders one row per scope and one column per worktree", () => {
  const ctx = fixture();
  showIndexHealth({
    panel: ctx.panel,
    status: {
      scopes: {
        issues: { healthy: true, document_count: 1500, repair_required: false, reason: "ready" },
        specs: {
          healthy: false,
          repair_required: true,
          document_count: 5,
          reason: "count_mismatch",
        },
        discussions: {
          healthy: true,
          document_count: 8,
          repair_required: false,
          reason: "ready",
        },
        board: { healthy: true, document_count: 21, repair_required: false, reason: "ready" },
        reports: { healthy: true, document_count: 6, repair_required: false, reason: "ready" },
        files: {
          wtAhash: { healthy: true, document_count: 310, repair_required: false, reason: "ready" },
          wtBhash: {
            healthy: false,
            repair_required: true,
            document_count: 0,
            reason: "manifest_missing",
          },
        },
        "files-docs": {
          wtAhash: { healthy: true, document_count: 16, repair_required: false, reason: "ready" },
        },
      },
      worktrees: {
        wtAhash: { branch: "develop", path: "/abs/wtA" },
        wtBhash: { branch: "feature/x", path: "/abs/wtB" },
      },
    },
    projectRoot: "/abs/repo",
    send: ctx.send,
  });

  const table = ctx.panel.querySelector("[data-role='index-settings-table']");
  assert.ok(table, "expected a health table");

  const summary = ctx.panel.querySelector("[data-role='index-health-summary']");
  assert.ok(summary, "expected summary cards before the health table");
  assert.equal(
    ctx.panel.querySelector(".index-health-table").firstElementChild,
    summary,
    "summary cards should appear before the detailed table",
  );
  // Issue #7729 AC-3: health is counted over the nine search scopes.
  assert.match(summary.textContent, /Ready 5\/9/);
  assert.match(summary.textContent, /4 need attention/);
  assert.match(summary.textContent, /specs/);
  assert.match(summary.textContent, /files · feature\/x/);
  assert.match(summary.textContent, /works \(status unavailable\)/);
  assert.match(summary.textContent, /memory \(status unavailable\)/);

  const headerCols = table.querySelectorAll("thead th[scope='col']");
  // 1 scope column + 2 worktree columns
  assert.equal(headerCols.length, 3);
  const headerLabels = Array.from(headerCols).map((th) => th.textContent.trim());
  assert.deepEqual(headerLabels.slice(1).sort(), ["develop", "feature/x"]);

  const scopeRows = Array.from(table.querySelectorAll("tbody tr"));
  const scopes = scopeRows.map((tr) => tr.dataset.scope);
  assert.deepEqual(scopes, [
    "issues",
    "specs",
    "board",
    "discussions",
    "works",
    "reports",
    "memory",
    "files",
    "files-docs",
  ]);

  // Repo-shared issues row spans all worktree columns and reports ready.
  const issuesCell = scopeRows[0].querySelector(".settings-index-cell");
  assert.equal(issuesCell.getAttribute("colSpan"), "2");
  assert.match(issuesCell.textContent, /ready/);

  // The unhealthy specs cell carries the failure reason.
  const specsCell = scopeRows[1].querySelector(".settings-index-cell");
  assert.match(specsCell.textContent, /count_mismatch/);
  assert.ok(specsCell.classList.contains("unhealthy"));

  // memory row is repo-shared and renders a single column-spanning cell.
  const memoryCell = scopeRows[6].querySelector(".settings-index-cell");
  assert.equal(memoryCell.getAttribute("colSpan"), "2");

  // discussions row is repo-shared and reports the Discussion semantic index.
  const discussionsCell = scopeRows[3].querySelector(".settings-index-cell");
  assert.equal(discussionsCell.getAttribute("colSpan"), "2");
  assert.match(discussionsCell.textContent, /8 docs/);

  // board row is repo-shared and reports the Board semantic index.
  const boardCell = scopeRows[2].querySelector(".settings-index-cell");
  assert.equal(boardCell.getAttribute("colSpan"), "2");
  assert.match(boardCell.textContent, /21 docs/);

  // files row has one cell per worktree, in worktree-hash sort order.
  const reportsCell = scopeRows[5].querySelector(".settings-index-cell");
  assert.equal(reportsCell.getAttribute("colSpan"), "2");
  assert.match(reportsCell.textContent, /6 docs/);

  const filesCells = scopeRows[7].querySelectorAll(".settings-index-cell");
  assert.equal(filesCells.length, 2);
  assert.equal(filesCells[0].dataset.worktreeHash, "wtAhash");
  assert.equal(filesCells[1].dataset.worktreeHash, "wtBhash");
  assert.ok(filesCells[1].classList.contains("unhealthy"));

  // files-docs only seeded wtAhash — wtB renders an empty placeholder.
  const docsCells = scopeRows[8].querySelectorAll(".settings-index-cell");
  assert.equal(docsCells.length, 2);
  assert.ok(docsCells[1].classList.contains("settings-index-cell-empty"));
});

test("Rebuild button dispatches rebuild_index_cell with scope + worktree hash", () => {
  const ctx = fixture();
  showIndexHealth({
    panel: ctx.panel,
    status: {
      scopes: {
        files: {
          wtAhash: {
            healthy: false,
            repair_required: true,
            document_count: 0,
            reason: "manifest_missing",
          },
        },
      },
      worktrees: {
        wtAhash: { branch: "develop", path: "/abs/wtA" },
      },
    },
    projectRoot: "/abs/repo",
    send: ctx.send,
  });

  const cellRebuild = ctx.panel.querySelector(
    ".settings-index-cell[data-scope='files'] .settings-index-rebuild",
  );
  assert.ok(cellRebuild, "expected per-cell Rebuild button");
  // Inserting a preceding column must not move keyboard focus to another worktree.
  showIndexHealth({
    panel: ctx.panel,
    status: {
      scopes: { files: { wtAhash: { healthy: true, document_count: 23 } } },
      worktrees: { other: { branch: "other" }, wtAhash: { branch: "develop" } },
    },
    projectRoot: "/abs/repo", send: ctx.send,
  });
  assert.equal(cellRebuild.isConnected, true, "retain the worktree action on a health update");
  assert.match(cellRebuild.closest("td").textContent, /23 docs/);
  cellRebuild.click();
  assert.deepEqual(ctx.sent, [
    {
      kind: "rebuild_index_cell",
      project_root: "/abs/repo",
      scope: "files",
      worktree_hash: "wtAhash",
    },
  ]);
});

test("Rebuild all button dispatches rebuild_index_cell without worktree hash", () => {
  const ctx = fixture();
  showIndexHealth({
    panel: ctx.panel,
    status: {
      scopes: {
        issues: { healthy: false, repair_required: true, document_count: 0, reason: "missing" },
      },
      worktrees: {},
    },
    projectRoot: "/abs/repo",
    send: ctx.send,
  });

  const scopeRebuild = ctx.panel.querySelector(".settings-index-rebuild-all[data-scope='issues']");
  assert.ok(scopeRebuild, "expected scope-level Rebuild all button");
  scopeRebuild.click();
  assert.deepEqual(ctx.sent, [
    {
      kind: "rebuild_index_cell",
      project_root: "/abs/repo",
      scope: "issues",
    },
  ]);
});

test("Issue #7729 AC-3: the health summary counts the nine search scopes", () => {
  assert.deepEqual(INDEX_SCOPE_IDS, [
    "issues", "specs", "board", "discussions", "works", "reports", "memory", "files", "files-docs",
  ]);
  const ready = { healthy: true, repair_required: false };
  const all = Object.fromEntries(INDEX_SCOPE_IDS.map(scope => [scope,
    scope.startsWith("files") ? { wtA: ready, wtB: ready } : ready]));
  const whole = buildIndexHealthSummary({ state: "ready", scopes: all, worktrees: {} });
  assert.equal(whole.scopeTotal, 9);
  assert.equal(whole.scopeReadyCount, 9, "two worktrees of one scope are one scope");
  assert.deepEqual(whole.attentionScopes, []);

  const partial = buildIndexHealthSummary({ state: "ready", worktrees: { wtB: { branch: "work/issue-5561" } }, scopes: {
    ...all, board: undefined, files: { wtA: ready, wtB: { healthy: false, repair_required: true, reason: "manifest_missing" } },
  } });
  assert.equal(partial.scopeReadyCount, 7);
  assert.deepEqual(partial.attentionScopes, [
    { scope: "board", label: "board (status unavailable)" },
    { scope: "files", label: "files · work/issue-5561" },
  ]);
  assert.equal(buildIndexHealthSummary(null).scopeReadyCount, 0);
});
