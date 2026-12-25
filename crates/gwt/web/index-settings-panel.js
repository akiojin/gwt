import { mountIsland } from "./react/islands.js";

// Settings and the Index window each own their panel.
const islands = new WeakMap();

// Issue #7729 AC-3 (SPEC #7007 item 15): the nine search scopes, in the order
// the search offers them. Health is counted over this list, so the search and
// its health summary always name the same number.
const REPO_SHARED_SCOPES = ["issues", "specs", "board", "discussions", "works", "reports", "memory"];
const PER_WORKTREE_SCOPES = ["files", "files-docs"];
export const INDEX_SCOPE_IDS = Object.freeze([...REPO_SHARED_SCOPES, ...PER_WORKTREE_SCOPES]);

function scopeLabel(scope, worktreeHash, worktrees) {
  if (!worktreeHash) return scope;
  const meta = worktrees?.[worktreeHash] || {};
  return `${scope} · ${meta.branch || meta.path || worktreeHash}`;
}

function healthViewReady(view) {
  return Boolean(view && view.healthy === true && !view.repair_required);
}

function healthViewDegraded(view) {
  return Boolean(view && !healthViewReady(view));
}

export function buildIndexHealthSummary(status) {
  // A scope is ready when every cell of it is. One that reports nothing is not
  // ready, and is named apart from a degraded one.
  const summary = {
    available: Boolean(status),
    state: String(status?.state || "unknown"),
    detail: String(status?.detail || "").trim(),
    scopeTotal: INDEX_SCOPE_IDS.length,
    scopeReadyCount: 0,
    attentionScopes: [],
  };
  if (!status) return summary;

  const scopes = status.scopes || {};
  const worktrees = status.worktrees || {};
  for (const scope of INDEX_SCOPE_IDS) {
    const perWorktree = PER_WORKTREE_SCOPES.includes(scope);
    const reported = scopes[scope] || null;
    const cells = !reported ? []
      : perWorktree ? Object.keys(reported).sort().filter(hash => reported[hash]).map(hash => [hash, reported[hash]])
        : [["", reported]];
    if (cells.length === 0) {
      summary.attentionScopes.push({ scope, label: `${scope} (status unavailable)` });
      continue;
    }
    const degraded = cells.filter(([, view]) => healthViewDegraded(view));
    if (degraded.length === 0) summary.scopeReadyCount += 1;
    for (const [worktreeHash] of degraded) {
      summary.attentionScopes.push({ scope, label: scopeLabel(scope, worktreeHash, worktrees) });
    }
  }
  return summary;
}

// The health table is drawn by Settings (its own island) and inside the search
// window.
export function indexSettingsProps({ status, projectRoot, send }) {
  return {
    key: projectRoot, projectRoot, status, summary: buildIndexHealthSummary(status),
    shared: REPO_SHARED_SCOPES, perWorktree: PER_WORKTREE_SCOPES,
    refresh: () => send?.({ kind: "refresh_index_status", project_root: projectRoot }),
    rebuild(scope, hash) {
      const message = { kind: "rebuild_index_cell", project_root: projectRoot, scope };
      if (hash) message.worktree_hash = hash;
      send(message);
    },
  };
}

export function renderIndexSettingsPanel({ panel, status, projectRoot, send }) {
  if (!panel) return;
  const props = indexSettingsProps({ status, projectRoot, send });
  const island = islands.get(panel);
  if (island) island.update(props);
  else islands.set(panel, mountIsland("index-settings", panel, props));
}
