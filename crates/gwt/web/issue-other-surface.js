import { createLaunchOperationId, workClosePendingKey } from "./launch-pending-controller.js";
import { createDetachedIslandContainer, mountIsland, placeIslandContainer, removeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { dateAndClock, dateOf } from "./time-format.js";
import { shownPath } from "./home-path.js";
import { say, said } from "./say.js";

// Work that belongs to no Issue, under the Issue list: which work there is, and
// what is said about it. React draws it (`IssueOther.jsx`).

export function createActiveWorkProjectionModel() {
  const model = createUiStateStore(null);
  function applyActiveWorkProjectionReceiveEvent(event) {
    model.update(state => {
      const projection = event.kind === "active_work_projection_patch"
        ? mergeActiveWorkProjectionPatch(state?.projection, event.projection || null)
        : event.projection || null;
      if (!projection) return { projection: null };
      // Derive after merging: both views read one immutable classification,
      // including fields that their display normalization does not retain.
      const derive = item => ({ ...item,
        attention: deriveWorkspaceAttention({ ...item, ...workspaceAttentionFields(item) }) });
      const derived = { ...derive(projection),
        ...Object.fromEntries(["active_works", "works", "workspaces", "work_items", "journal_entries"]
          .filter(key => Array.isArray(projection[key]))
          // A patch retains owned, frozen history; do not re-derive it.
          .map(key => [key, projection[key] === state?.projection?.[key]
            ? projection[key] : projection[key].map(derive)])),
      };
      // Only current Workspace membership is evidence. Patches retain history
      // and synthesize an empty active_works even when that input was missing.
      const items = Array.isArray(event.projection?.active_works)
        ? Object.values(Object.fromEntries(derived.active_works.filter(item => item.id).map(item => [item.id, item])))
          .filter(item => item.attention.lane === "needs_attention")
          .map(item => ({ id: item.id, label: compactText(item.work_summary || item.title || item.branch, item.id),
            reason: item.attention.reason })) : null;
      return { projection: { ...derived, attentionSummary: { count: items?.length ?? null, items: items || [],
        summary: items ? [say`Work needing attention ${items.length}`,
          ...items.map(item => `${item.label}: ${workWords(item.reason)}`)].join("\n") : "" } } };
    });
  }
  return { model, applyActiveWorkProjectionReceiveEvent };
}

function compactText(value, fallback = "") {
  const text = String(value || "").replace(/\s+/g, " ").trim();
  return text || fallback;
}

// SPEC-2359 Phase W-12 (FR-349/FR-351): human-readable label for the
// agent-session Work lifecycle state (active / paused / done / discarded)
// rendered as a badge on each Work card.
export function formatLifecycleStateLabel(state) {
  switch (String(state || "active").toLowerCase()) {
    case "active":
      return say`Active`;
    case "paused":
      return say`Paused`;
    case "done":
      return say`Done`;
    case "discarded":
      return say`Discarded`;
    default:
      return say`Active`;
  }
}

// gwt fills in what an agent did not say about its work. These few sentences
// are gwt's and read in its language. Anything else is the agent's own words.
const FILLED_IN = /^(?:\d+ (?:active|blocked) agents?|No active work|Check Board for latest updates|Coordinate on Board before implementation|Resolve blocker|Workspace (?:created|selected)|Paused|Done|Discarded)$/;
export function workWords(value, agents = []) {
  const written = compactText(value), boundary = written.match(/^Boundary: (.+)$/), runs = written.match(/^(.+) is running$/);
  if (boundary) return say`Boundary: ${boundary[1]}`;
  if (runs && agents.some(agent => agent.display_name === runs[1])) return say`${runs[1]} is running`;
  return written.match(FILLED_IN) ? said(written) : value;
}

function attentionText(value) {
  return compactText(value).toLowerCase();
}

function explicitAttentionReason(item) {
  const blocked = compactText(item?.blocked_reason);
  if (blocked) return blocked;
  if (String(item?.status_category || "").toLowerCase() === "blocked") {
    return compactText(item?.next_action || item?.status_text, say`Resolve blocker`);
  }
  if (Number(item?.blocked_agents) > 0) {
    return compactText(item?.next_action || item?.status_text, say`Resolve blocker`);
  }
  // The status text is often the title of the work ("Fix login error"), so its
  // words say nothing about whether the work waits for a person.
  return "";
}

export function attentionForWorkspace(item) {
  // Synthetic remote rows and legacy callers have no received snapshot.
  return item?.attention ?? deriveWorkspaceAttention(item);
}

function workspaceAttentionFields(item, fallback = {}) {
  // Keep the existing display defaults for legacy snapshots. Lifecycle state
  // is distinct from lifecycle_stage and defaults to an Active Work badge.
  return {
    summary: compactText(item?.summary || item?.status_text || item?.intent),
    status_text: compactText(item?.status_text || item?.summary),
    lifecycle_state: item?.lifecycle_state || fallback.lifecycle_state || "active",
  };
}

function deriveWorkspaceAttention(item) {
  const lifecycle = attentionText(item?.lifecycle_state || "");
  const status = attentionText(item?.status_category || "");
  if (
    item?.done_equivalent ||
    lifecycle === "done" ||
    lifecycle === "discarded" ||
    status === "done" ||
    status === "discarded" ||
    status === "closed" ||
    status === "completed"
  ) {
    return {
      lane: "closed",
      label: say`Closed`,
      reason: item?.done_equivalent ? say`Merged with no updates` : formatLifecycleStateLabel(lifecycle),
    };
  }
  if (item?.remote_only) {
    return { lane: "remote", label: say`Remote`, reason: "" };
  }
  const reason = explicitAttentionReason(item);
  if (reason) {
    return { lane: "needs_attention", label: say`Needs Attention`, reason };
  }
  if (
    Number(item?.active_agents) > 0 ||
    status === "active" ||
    status === "running" ||
    lifecycle === "active"
  ) {
    return { lane: "running", label: say`Running`, reason: compactText(item?.status_text) };
  }
  return {
    lane: "paused",
    label: say`Paused`,
    reason: compactText(item?.next_action),
  };
}

// Issue #3783: close acknowledgements and Workspace watcher updates carry
// current membership only. Preserve the already-rendered unbounded history in
// the browser while treating every live field and membership list in the
// patch as authoritative. Project identity is an exact fence: history must
// never leak across a tab switch.
export function mergeActiveWorkProjectionPatch(previous, patch) {
  if (!patch || !previous || previous.id !== patch.id) return patch || null;

  const sessionsByAgent = new Map();
  const rememberAgents = (agents) => {
    for (const agent of Array.isArray(agents) ? agents : []) {
      if (
        agent?.session_id
        && Array.isArray(agent.sessions)
        && agent.sessions.length > 0
        && !sessionsByAgent.has(agent.session_id)
      ) {
        sessionsByAgent.set(agent.session_id, agent.sessions);
      }
    }
  };
  const visitProjectionAgents = (projection) => {
    rememberAgents(projection?.agents);
    rememberAgents(projection?.unassigned_agents);
    for (const work of Array.isArray(projection?.active_works)
      ? projection.active_works
      : []) {
      rememberAgents(work?.agents);
      for (const child of Array.isArray(work?.works) ? work.works : []) {
        rememberAgents(child?.agents);
      }
    }
  };
  visitProjectionAgents(previous);

  const restoreAgents = (agents) => (Array.isArray(agents) ? agents : []).map((agent) => {
    if (!agent?.session_id || (Array.isArray(agent.sessions) && agent.sessions.length > 0)) {
      return agent;
    }
    const sessions = sessionsByAgent.get(agent.session_id);
    return sessions ? { ...agent, sessions } : agent;
  });
  const activeWorks = (Array.isArray(patch.active_works) ? patch.active_works : []).map(
    (work) => ({
      ...work,
      agents: restoreAgents(work?.agents),
      works: (Array.isArray(work?.works) ? work.works : []).map((child) => ({
        ...child,
        agents: restoreAgents(child?.agents),
      })),
    }),
  );

  return {
    ...patch,
    journal_entries: Array.isArray(previous.journal_entries)
      ? previous.journal_entries
      : [],
    works: Array.isArray(previous.works) ? previous.works : [],
    agents: restoreAgents(patch.agents),
    unassigned_agents: restoreAgents(patch.unassigned_agents),
    active_works: activeWorks,
  };
}

const ATTENTION_PRIORITY = Object.freeze({ needs_attention: 0, running: 1, remote: 2, paused: 3, closed: 4 });
const EVENTS_SHOWN = 5;

function statusLabel(value) {
  const raw = String(value || "idle").toLowerCase();
  if (raw === "blocked") return say`Blocked`;
  if (raw === "active" || raw === "running") return say`Active`;
  if (raw === "done" || raw === "completed" || raw === "closed") return say`Done`;
  if (raw === "archived") return say`Archived`;
  return say`Idle`;
}

function cleanupCandidateLabel(candidate) {
  return candidate?.reason === "no_changes"
    ? say`No changes — safe to delete`
    : say`Merged — safe to delete`;
}

function cleanupBlockedLabel(workspace) {
  if (workspace?.cleanup_candidate?.reason === "no_changes") {
    return say`No changes — cleanup unavailable`;
  }
  return workspace?.merged_into_base
    ? say`Merged — cleanup unavailable`
    : say`Cleanup unavailable`;
}

// Why a piece of work cannot be closed now, from gwt's code for it.
export function closeBlockedText(reason) {
  return reason === "remote_environment_unknown"
    ? say`gwt cannot tell whether an agent on another computer still works on it.`
    : say`An agent still works on it. Stop the agent first.`;
}

export function cleanupBlockedTitle(reason) {
  return reason === "live_process"
    ? say`Clean Up unavailable while a process is still using this worktree.`
    : say`Clean Up unavailable while an agent is still using this worktree.`;
}

function formatLifecycleStageLabel(stage) {
  const normalized = String(stage || "").toLowerCase();
  switch (normalized) {
    case "planning":
      return say`Planning`;
    case "active":
      return say`Active`;
    case "in_review":
      return say`In Review`;
    case "done":
      return say`Done`;
    case "archived":
      return say`Archived`;
    default:
      return normalized
        ? normalized
            .split("_")
            .map((part) =>
              part.length > 0 ? part[0].toUpperCase() + part.slice(1) : part,
            )
            .join(" ")
        : "";
  }
}

function compactPath(value) {
  const text = shownPath(compactText(value));
  if (!text || text.startsWith("~")) return text;
  const parts = text.split(/[\\/]+/).filter(Boolean);
  if (parts.length <= 3) return text;
  return `${parts[parts.length - 3]}/${parts[parts.length - 2]}/${parts[parts.length - 1]}`;
}

function workspaceTitle(entry, unnamed = say`Work`) {
  // SPEC-3075 FR-001: the row label is the Work *purpose* (identity), sourced
  // from the recorded title and then the owner. `intent` (current focus) and
  // `summary` (the demoted Board-body status snapshot) are *status*, never the
  // label — otherwise the list reads as status reports ("Deployed PR #3007")
  // instead of "what is this Work about".
  return compactText(entry?.title || entry?.owner, unnamed);
}

function isIdentifierLikeTitle(text) {
  // Recorded-title shapes that are identifiers, not a declared purpose:
  // resume events leak the agent's gwt-* skill name, and backfill paths leak
  // the work-item id or a bare UUID. None answer "what is this Work?", so the
  // purpose derivation skips them in favor of the owner / branch heading.
  return (
    /^gwt-[a-z0-9-]+$/.test(text) ||
    /^work-[a-z0-9-]+-[0-9a-f]{6,}$/i.test(text) ||
    /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(text)
  );
}

function workPurpose(entry) {
  // SPEC-3075 FR-001 / US-1 / US-2: the Work *purpose* (what this Work is for /
  // "what work was running"). The backend derives this purpose-first from the
  // agent-declared title-summary (`work_summary`); prefer it when present.
  const summary = compactText(entry?.work_summary);
  if (summary) return summary;
  // Fallback for legacy payloads without `work_summary`: a recorded title that
  // is a real declared purpose wins, but resume events can fill the title with
  // a gwt-* skill name and backfills fill it with the branch or a raw id —
  // none answer "what is this Work?". In those cases fall back to the owner
  // (SPEC / Issue) identity. When nothing distinct from the branch remains,
  // return "" so callers omit a redundant Purpose that only echoes the branch.
  const title = compactText(entry?.title);
  const owner = compactText(entry?.owner);
  const branch = compactText(entry?.branch);
  if (title && title !== branch && !isIdentifierLikeTitle(title)) return title;
  if (owner) return owner;
  return "";
}

function eventTitle(event) {
  const boardEntryId = compactText(event?.board_entry_id);
  for (const candidate of [event?.title, event?.summary, event?.kind]) {
    const title = compactText(candidate);
    if (title && title !== boardEntryId) return title;
  }
  return say`Work event`;
}

function containersFor(entry) {
  if (Array.isArray(entry?.execution_containers)) {
    return entry.execution_containers;
  }
  if (entry?.branch || entry?.worktree_path || entry?.pr_number) {
    return [entry];
  }
  return [];
}

function normalizeExecutionDiagnosis(diagnosis) {
  if (!diagnosis || typeof diagnosis !== "object") return null;
  const stringList = (values) =>
    (Array.isArray(values) ? values : [])
      .map((value) => compactText(value))
      .filter(Boolean);
  return {
    schema_version: Number.isFinite(Number(diagnosis.schema_version))
      ? Number(diagnosis.schema_version)
      : 1,
    ecr_status: compactText(diagnosis.ecr_status),
    owner_kind: compactText(diagnosis.owner_kind),
    owner_number: diagnosis.owner_number ?? null,
    blocked_reason: compactText(diagnosis.blocked_reason),
    missing_verification: compactText(diagnosis.missing_verification),
    generation_id: compactText(diagnosis.generation_id),
    binding_state: compactText(diagnosis.binding_state),
    binding_cause: compactText(diagnosis.binding_cause),
    verification_state: compactText(diagnosis.verification_state),
    trivial_reason: compactText(diagnosis.trivial_reason),
    generated_outputs: stringList(diagnosis.generated_outputs),
    capability_generation: diagnosis.capability_generation ?? null,
    continuation:
      diagnosis.continuation && typeof diagnosis.continuation === "object"
        ? diagnosis.continuation
        : null,
    workspace_update_applicable:
      typeof diagnosis.workspace_update_applicable === "boolean"
        ? diagnosis.workspace_update_applicable
        : null,
    workspace_update_applicability_reason: compactText(
      diagnosis.workspace_update_applicability_reason,
    ),
    obligation_revival:
      diagnosis.obligation_revival && typeof diagnosis.obligation_revival === "object"
        ? diagnosis.obligation_revival
        : null,
    binding_repair:
      diagnosis.binding_repair && typeof diagnosis.binding_repair === "object"
        ? diagnosis.binding_repair
        : null,
    repair:
      diagnosis.repair && typeof diagnosis.repair === "object"
        ? diagnosis.repair
        : null,
    repair_source_kinds: stringList(diagnosis.repair?.source_kinds),
    work_event_receipt_generation_id: compactText(
      diagnosis.work_event_receipt_generation_id,
    ),
    work_event_receipt_matches_current_generation:
      typeof diagnosis.work_event_receipt_matches_current_generation === "boolean"
        ? diagnosis.work_event_receipt_matches_current_generation
        : null,
    settlement: diagnosis.settlement || null,
    settlement_severity: compactText(diagnosis.settlement_severity) || "unknown",
    settlement_obligation_open: Boolean(diagnosis.settlement_obligation_open),
    open_obligations: stringList(diagnosis.open_obligations),
    available_recoveries: stringList(diagnosis.available_recoveries),
    warnings: stringList(diagnosis.warnings),
  };
}

function normalizeWorkspaceItem(item, fallback = {}) {
  const containers = containersFor(item);
  const primaryContainer = containers[0] || {};
  const childDiagnosis = (Array.isArray(item?.works) ? item.works : [])
    .map((work) => work?.execution_diagnosis)
    .find(Boolean);
  const id =
    item?.id ||
    item?.workspace_id ||
    fallback.id ||
    `workspace-${workspaceTitle(item, "work").toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
  return {
    id,
    title: workspaceTitle(item),
    intent: compactText(item?.intent),
    ...workspaceAttentionFields(item, fallback),
    attention: item?.attention,
    progress_summary: compactText(item?.progress_summary),
    // SPEC-3075: backend-derived "what work was running" purpose summary
    // (agent title-summary surfaced). Primary rail label; branch is the sub.
    work_summary: compactText(item?.work_summary),
    owner: compactText(item?.owner || fallback.owner),
    status_category: item?.status_category || fallback.status_category || "idle",
    next_action: compactText(item?.next_action),
    blocked_reason: compactText(item?.blocked_reason),
    lifecycle_stage: item?.lifecycle_stage || fallback.lifecycle_stage || "",
    closed_at: item?.closed_at || fallback.closed_at || null,
    branch: compactText(item?.branch || primaryContainer.branch || fallback.branch),
    worktree_path: compactText(
      item?.worktree_path || primaryContainer.worktree_path || fallback.worktree_path,
    ),
    pr_number: item?.pr_number || primaryContainer.pr_number || fallback.pr_number || null,
    pr_url: item?.pr_url || primaryContainer.pr_url || fallback.pr_url || "",
    pr_state: item?.pr_state || primaryContainer.pr_state || fallback.pr_state || "",
    execution_diagnosis: normalizeExecutionDiagnosis(
      item?.execution_diagnosis
        || primaryContainer.diagnosis
        || childDiagnosis
        || fallback.execution_diagnosis,
    ),
    board_refs: Array.isArray(item?.board_refs)
      ? item.board_refs
      : Array.isArray(fallback.board_refs)
        ? fallback.board_refs
        : [],
    managed_hook_health: item?.managed_hook_health || fallback.managed_hook_health || null,
    agents: Array.isArray(item?.agents)
      ? item.agents
      : Array.isArray(fallback.agents)
        ? fallback.agents
        : [],
    // W-21: launch-scoped Works are explicit children of the canonical
    // branch Workspace. Empty means legacy display compatibility only; it
    // must never create an implicit close target from the parent row.
    works: Array.isArray(item?.works)
      ? item.works.map((work) => ({
          ...work,
          agents: Array.isArray(work?.agents) ? work.agents : [],
          manual_close_allowed: Boolean(work?.manual_close_allowed),
          close_blocked_reason: compactText(work?.close_blocked_reason),
        }))
      : [],
    // SPEC-2359 W16-2 (FR-389): Workspace grouping key (backend merges
    // same-key rows before the wire; carried for tooling/tests).
    workspace_key: item?.workspace_key || null,
    // SPEC-2359 W16-3 (FR-390): branch known only from fetched refs — no
    // local worktree. Display-only; Launch materializes one on demand.
    remote_only: Boolean(item?.remote_only),
    linked_issue_numbers: item?.linked_issue_numbers,
    // SPEC-2359 W16-4 (FR-391): derived Done classification (merged ∧ no
    // update after the merge). Display-only; clears on new activity.
    done_equivalent: Boolean(item?.done_equivalent),
    // SPEC-2359 W-15 (FR-386): merged into a base on origin (or PR merged)
    // — the "safe to delete" signal. Display-only.
    merged_into_base: Boolean(item?.merged_into_base),
    // SPEC-2359 W-16 (FR-402): uncapped agent/session count for the
    // "+N more sessions" label; 0 = not computed (legacy payloads).
    session_agent_total:
      Number(item?.session_agent_total) || Number(fallback.session_agent_total) || 0,
    events: Array.isArray(item?.events) ? item.events : [],
    cleanup_candidate: item?.cleanup_candidate || null,
    cleanup_blocked_reason: compactText(item?.cleanup_blocked_reason),
    updated_at: compactText(item?.updated_at || fallback.updated_at),
  };
}

// Issue #3455: the projection is the *container* of its child Works, never
// their identity. Passing the whole projection as a child's fallback made
// every ownerless Work inherit the current Work's owner, agents, board refs,
// and PR — on real data 648 of 783 rows showed an owner they never had. Only
// container-scoped display state may cross that boundary, so children get an
// explicit allowlist: a field added to the projection later cannot leak
// by default.
function childWorkFallback(projection) {
  return {
    lifecycle_stage: projection.lifecycle_stage,
    managed_hook_health: projection.managed_hook_health,
  };
}

function workspacesFromProjection(projection, projectTitle) {
  if (!projection) return [];
  const childFallback = childWorkFallback(projection);
  const activeWorks = Array.isArray(projection.active_works)
    ? projection.active_works
    : [];
  if (activeWorks.length > 0) {
    return activeWorks.map((item) => normalizeWorkspaceItem(item, childFallback));
  }
  const sourceItems = Array.isArray(projection.works)
    ? projection.works
    : Array.isArray(projection.workspaces)
      ? projection.workspaces
      : Array.isArray(projection.work_items)
        ? projection.work_items
        : [];
  if (sourceItems.length > 0) {
    return sourceItems.map((item) => normalizeWorkspaceItem(item, childFallback));
  }

  const current = normalizeWorkspaceItem(projection, {
    id: projection.id || "__current_work__",
    title: projection.title || projectTitle,
  });
  const journalEntries = Array.isArray(projection.journal_entries)
    ? projection.journal_entries
    : [];
  return [
    current,
    ...journalEntries.map((entry) =>
      normalizeWorkspaceItem(entry, {
        owner: projection.owner,
        status_category: entry.status_category || "idle",
      }),
    ),
  ];
}

function workspaceAttentionRank(item) {
  const key = attentionForWorkspace(item).lane;
  return ATTENTION_PRIORITY[key] ?? Number.MAX_SAFE_INTEGER;
}

function workspaceUpdatedAtMillis(item) {
  const raw = item?.updated_at || item?.closed_at || "";
  if (!raw) return 0;
  const parsed = Date.parse(raw);
  return Number.isFinite(parsed) ? parsed : 0;
}

function workspacesInListOrder(workspaces) {
  return workspaces
    .map((workspace, index) => ({ workspace, index }))
    .sort((left, right) => {
      const leftRank = workspaceAttentionRank(left.workspace);
      const rightRank = workspaceAttentionRank(right.workspace);
      if (leftRank !== rightRank) return leftRank - rightRank;
      const leftUpdated = workspaceUpdatedAtMillis(left.workspace);
      const rightUpdated = workspaceUpdatedAtMillis(right.workspace);
      if (leftUpdated !== rightUpdated) return rightUpdated - leftUpdated;
      return left.index - right.index;
    })
    .map((entry) => entry.workspace);
}

// SPEC-2359 US-83: launch-facing display abstracts remote/local — show plain
// branch names ("feature-foo"). The launch payload keeps the raw ref; the
// backend normalizes origin/ for continue-on-branch.
function displayBranchName(name) {
  return typeof name === "string" ? name.replace(/^origin\//, "") : name;
}

// SPEC-2359 US-83 (UX revision 2026-06-24): existing origin branches the user
// can start work on fold into the SAME Workspace list as ordinary rows that
// carry the shared "Remote" tag — there is no separate local/remote section.
// The user grasps remote vs local from the tag alone. Each eligible branch
// becomes a paused remote-only stub so it flows through the same row renderer,
// lane sort, filter counts, and keyboard navigation as real Works; the row's
// ▶ Launch sends the branch through open_launch_wizard, which the backend
// normalizes (strips origin/) to continue on the branch itself — so sending
// the stripped display name is equivalent to the raw ref. `startable_remote`
// marks these synthetic rows so the detail pane offers only Launch (there is
// no Work yet to mark Done / Discard). Branches already represented by a real
// Workspace (same branch) are de-duped away.
function remoteStartWorkItems(branches, existingWorkspaces) {
  if (branches.length === 0) return [];
  const taken = new Set(existingWorkspaces.map(({ branch }) => branch).filter(Boolean));
  const seen = new Set();
  const items = [];
  for (const raw of branches) {
    const name = displayBranchName(compactText(raw));
    if (!name || taken.has(name) || seen.has(name)) continue;
    seen.add(name);
    const item = normalizeWorkspaceItem({
      id: `remote-start:${name}`,
      title: name,
      branch: name,
      remote_only: true,
      status_category: "idle",
      lifecycle_state: "paused",
    });
    item.startable_remote = true;
    items.push(item);
  }
  return items;
}

function executionDiagnosisLabel(value) {
  const text = compactText(value).replaceAll("_", " ");
  return text ? said(`${text[0].toUpperCase()}${text.slice(1)}`) : "";
}

function boardDiagnosticRefs(workspace) {
  const refs = new Set(Array.isArray(workspace?.board_refs) ? workspace.board_refs : []);
  for (const event of Array.isArray(workspace?.events) ? workspace.events : []) {
    if (event?.board_entry_id) refs.add(event.board_entry_id);
  }
  return Array.from(refs).filter(Boolean);
}

function hookHealthStatus(health) {
  return String(health?.status || "").trim().toLowerCase();
}

function hookHealthStatusLabel(value) {
  switch (hookHealthStatus({ status: value })) {
    case "ready":
      return say`Ready`;
    case "needs_attention":
      return say`Needs attention`;
    case "self_healed":
      return say`Self healed`;
    case "degraded":
      return say`Degraded`;
    case "inactive":
      return say`Inactive`;
    case "waiting_for_first_hook_event":
      return say`Waiting for first hook event`;
    default:
      return value ? compactText(value).replace(/_/g, " ") : say`Unknown`;
  }
}

function formatHookDurationMs(value) {
  const number = Number(value);
  if (!Number.isFinite(number)) {
    return "";
  }
  return `${Math.round(number)}ms`;
}

function displayedWorkAgents(agents) {
  const selected = new Map();
  for (const [index, agent] of agents.entries()) {
    const identity = displayedWorkAgentIdentity(agent, index);
    const previous = selected.get(identity);
    if (!previous || compareDisplayedWorkAgent(agent, previous) < 0) {
      selected.set(identity, agent);
    }
  }
  return Array.from(selected.values());
}

function displayedWorkAgentIdentity(agent, index) {
  if (agent?.agent_name) {
    return agent.session_id ? `session:${agent.session_id}` : `name:${agent.agent_name}`;
  }
  const raw = String(agent?.agent_id || agent?.display_name || "").trim();
  if (!raw) return `session:${agent?.session_id || index}`;

  // Keep this fallback aligned with gwt_agent::resolve_agent_id: only known
  // built-in aliases collapse, while an unknown custom command retains its
  // exact trimmed spelling. In particular, punctuation is identity-significant.
  const builtinByAlias = new Map([
    ["claude", "claude"],
    ["claudecode", "claude"],
    ["claude-code", "claude"],
    ["claude code", "claude"],
    ["codex", "codex"],
    ["grok", "grok"],
    ["grok build", "grok"],
    ["grok-build", "grok"],
    ["agy", "agy"],
    ["antigravity", "agy"],
    ["antigravity cli", "agy"],
    ["antigravity-cli", "agy"],
    ["opencode", "opencode"],
    ["open-code", "opencode"],
    ["openclaw", "openclaw"],
    ["open-claw", "openclaw"],
    ["hermes", "hermes"],
    ["hermes agent", "hermes"],
    ["hermes-agent", "hermes"],
    ["gh", "gh"],
    ["copilot", "gh"],
    ["github copilot", "gh"],
    ["github-copilot", "gh"],
    ["muse", "muse"],
    ["musecode", "muse"],
    ["muse code", "muse"],
    ["muse-code", "muse"],
    ["qwen", "qwen"],
    ["qwencode", "qwen"],
    ["qwen code", "qwen"],
    ["qwen-code", "qwen"],
    ["zcode", "zcode"],
    ["z-code", "zcode"],
    ["z code", "zcode"],
  ]);
  const builtin = builtinByAlias.get(raw.toLowerCase());
  return builtin ? `agent:${builtin}` : `agent:${raw}`;
}

function compareDisplayedWorkAgent(left, right) {
  const leftHasSession = Array.isArray(left?.sessions) && left.sessions.length > 0;
  const rightHasSession = Array.isArray(right?.sessions) && right.sessions.length > 0;
  if (leftHasSession !== rightHasSession) {
    return leftHasSession ? -1 : 1;
  }
  return String(right?.updated_at || "").localeCompare(String(left?.updated_at || ""));
}

function displayedWorkspaceWorks(workspace) {
  if (Array.isArray(workspace?.works) && workspace.works.length > 0) {
    return workspace.works;
  }
  // Legacy payloads carried launch/session summaries directly in `agents`.
  // Preserve Resume/display compatibility without inventing close targets.
  return (Array.isArray(workspace?.agents) ? workspace.agents : []).map((agent) => ({
    title: agent.display_name || say`Work`,
    lifecycle_state: workspace?.lifecycle_state || "active",
    agents: [agent],
    manual_close_allowed: false,
    close_blocked_reason: "",
  }));
}

function shortSessionId(value) {
  // 12 chars keeps distinct conversation UUIDs visually distinguishable
  // (8 chars collapsed near-identical prefixes); the full id is on hover.
  const text = String(value || "");
  return text.length > 12 ? text.slice(0, 12) : text;
}

// SPEC-2359: human-friendly relative time for Session rows. Mirrors
// workspace-resume-picker-modal.js's formatter; kept local to avoid wiring a
// new shared module. TODO: consolidate into one shared time util.
function formatRelativeTime(iso) {
  if (typeof iso !== "string" || !iso) {
    return "";
  }
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) {
    return iso;
  }
  const diff = Date.now() - ms;
  if (diff < 0) {
    // Future timestamp (clock skew): fall back to an absolute rendering.
    return dateAndClock(ms);
  }
  if (diff < 1000) {
    return say`just now`;
  }
  const sec = Math.floor(diff / 1000);
  if (sec < 60) {
    return say`${sec}s ago`;
  }
  const min = Math.floor(sec / 60);
  if (min < 60) {
    return say`${min}m ago`;
  }
  const hr = Math.floor(min / 60);
  if (hr < 24) {
    return say`${hr}h ago`;
  }
  const days = Math.floor(hr / 24);
  if (days < 7) {
    return say`${days}d ago`;
  }
  return dateOf(ms);
}

// ---- What the list and the detail show, as data ----

const shown = (...values) => values.filter(Boolean).map(String);
const rowsOf = rows => rows.filter(([, value]) => value).map(([label, value]) => ({ label, value: String(value) }));
// GitHub's states of a pull request, in the letters in which gwt received them.
const PR_STATES = { OPEN: say`OPEN##pr`, CLOSED: say`CLOSED##pr`, MERGED: say`MERGED##pr`, open: say`open##pr`, closed: say`closed##pr`, merged: say`merged##pr` };
export const prStateText = state => PR_STATES[state] ?? state;
const prOf = item => item.pr_number ? { number: item.pr_number, url: item.pr_url || "", state: prStateText(item.pr_state || "") } : null;
const lifecycleOf = state => ({ state: String(state || "active").toLowerCase(), label: formatLifecycleStateLabel(state) });

function rowView(item, selectedId) {
  const attention = attentionForWorkspace(item), purpose = workPurpose(item), branch = item.branch || item.title;
  const hook = hookHealthStatus(item.managed_hook_health);
  return {
    id: item.id, selected: item.id === selectedId, lane: attention.lane,
    status: { key: String(item.status_category || "idle").toLowerCase(), label: statusLabel(item.status_category) },
    purpose, branch: item.branch || "", place: branch,
    // A branch without any work yet has no state but that it is remote.
    lifecycle: item.remote_only ? null : item.done_equivalent ? { state: "done", label: say`Done`, derived: true } : lifecycleOf(item.lifecycle_state),
    merged: item.merged_into_base, remote: item.remote_only,
    // Only a hook that is broken is worth a mark on the row. The detail tells the rest.
    hookError: hook === "degraded" ? { status: hook, title: say`Managed Hooks: ${hookHealthStatusLabel(hook)}` } : null,
    age: item.updated_at ? { text: formatRelativeTime(item.updated_at), title: item.updated_at } : null,
    meta: purpose ? shown(branch, item.owner !== purpose && item.owner) : shown(item.owner), pr: prOf(item),
    reason: attention.lane === "needs_attention" ? workWords(attention.reason) : "",
    next: item.next_action !== attention.reason && attention.lane !== "paused" ? workWords(item.next_action) : "",
  };
}

function hooksView(health) {
  if (!health || typeof health !== "object") return null;
  const status = hookHealthStatus(health), discussion = health.pending_discussion, goal = health.pending_goal;
  const issues = Array.isArray(health.issues) ? health.issues.filter(Boolean).map(issue => said(compactText(issue))) : [];
  return {
    status: status || "unknown",
    rows: rowsOf([[say`Status`, hookHealthStatusLabel(status)], [say`Last event`, health.last_event], [say`Last event at`, health.last_event_at],
      [say`Discussion`, discussion?.proposal_label || discussion?.proposal_title], [say`Goal`, goal?.condition || goal?.proposal_title]]),
    question: discussion?.next_question || "",
    slow: (Array.isArray(health.slow_handlers) ? health.slow_handlers : []).slice(0, 3).map(handler => ({
      name: compactText(handler?.handler, "handler"), meta: shown(handler?.event, formatHookDurationMs(handler?.duration_ms)) })),
    issues: issues.slice(0, 4), moreIssues: Math.max(0, issues.length - 4),
  };
}

const SEVERITY = { clear: say`Clear##severity`, warning: say`Warning`, blocked: say`Blocked`, unknown: say`Unknown` };

function executionView(diagnosis) {
  if (!diagnosis) return null;
  const severity = ["clear", "warning", "blocked"].includes(diagnosis.settlement_severity) ? diagnosis.settlement_severity : "unknown";
  const label = executionDiagnosisLabel, either = (value, yes, no) => value === null ? "" : value ? yes : no;
  return {
    severity, label: SEVERITY[severity],
    rows: rowsOf([
      ["ECR", label(diagnosis.ecr_status)],
      [say`Binding`, label(diagnosis.binding_state)],
      [say`Binding cause`, label(diagnosis.binding_cause)],
      [say`Verification`, label(diagnosis.verification_state)],
      [say`Trivial reason`, label(diagnosis.trivial_reason)],
      [say`Settlement`, SEVERITY[severity]],
      [say`Generation`, diagnosis.generation_id],
      [say`Capability generation`, diagnosis.capability_generation],
      [say`Continuation`, label(diagnosis.continuation?.outcome || diagnosis.continuation?.status)],
      [say`Work update`, either(diagnosis.workspace_update_applicable, say`Applicable`, say`Not applicable`)],
      [say`Applicability reason`, label(diagnosis.workspace_update_applicability_reason)],
      [say`Obligation revival`, label(diagnosis.obligation_revival?.outcome)],
      [say`Binding repair outcome`, label(diagnosis.binding_repair?.status)],
      [say`Binding repair cause`, label(diagnosis.binding_repair?.failure_cause)],
      [say`Binding repair generation`, diagnosis.binding_repair?.generation_id],
      [say`Repair outcome`, label(diagnosis.repair?.outcome)],
      [say`Repair`, diagnosis.repair?.repair_id],
      [say`Work receipt generation`, diagnosis.work_event_receipt_generation_id],
      [say`Work receipt binding`, either(diagnosis.work_event_receipt_matches_current_generation, say`Current`, say`Stale`)],
    ]),
    blocked: said(diagnosis.blocked_reason),
    warnings: [...diagnosis.missing_verification ? [say`Missing verification: ${said(diagnosis.missing_verification)}`] : [], ...diagnosis.warnings.map(said)],
    lists: [["obligation", say`Open obligations`, diagnosis.open_obligations], ["recovery", say`Recovery actions`, diagnosis.available_recoveries],
      ["generated-output", say`Generated outputs`, diagnosis.generated_outputs], ["repair-source", say`Repaired authority`, diagnosis.repair_source_kinds]]
      .filter(([, , values]) => values.length).map(([kind, title, values]) => ({ kind, title, values })),
  };
}

// A conversation can be opened again unless its work is running or gwt has no
// way to hand it to the tool.
function sessionView(agent, session, isPending) {
  const conversation = session?.agent_session_id ? String(session.agent_session_id) : "", current = Boolean(session?.is_active);
  const running = ["active", "running"].includes(String(agent.status_category || "").toLowerCase());
  const startedAt = session ? session.started_at : agent.updated_at;
  return { conversation, short: shortSessionId(conversation), current, age: formatRelativeTime(startedAt), startedAt: startedAt ? String(startedAt) : "",
    resume: !running && agent.session_id && session?.resumable !== false
      ? { sessionId: agent.session_id, pending: isPending(`session:${agent.session_id}`) } : null };
}

function workView(work, remoteOnly, isPending) {
  const agents = Array.isArray(work.agents) ? work.agents : [], named = displayedWorkAgents(agents), shown = named.length ? named : [work];
  const id = String(work.id || "").trim(), lifecycle = String(work.lifecycle_state || "active").toLowerCase();
  const over = ["done", "discarded"].includes(lifecycle);
  return {
    id, color: shown[0].agent_color || "gray", title: work.work_summary || work.title || shown[0].display_name || say`Work`,
    lifecycle: remoteOnly ? null : lifecycleOf(work.lifecycle_state),
    proceed: id && work.discarded !== true && lifecycle !== "discarded" ? { pending: isPending(`continue:${id}`) } : null,
    close: id && !over && (work.manual_close_allowed || work.close_blocked_reason)
      ? { blocked: work.manual_close_allowed ? "" : closeBlockedText(work.close_blocked_reason), pending: isPending(workClosePendingKey(id)) } : null,
    // Of each agent only the newest conversation.
    agents: shown.map(agent => {
      const sessions = Array.isArray(agent.sessions) ? agent.sessions : [];
      return { name: agent.agent_name ? `${agent.agent_name} (${agent.display_name || say`Agent`})` : "",
        session: sessions.length ? sessionView(agent, sessions.find(session => session?.is_active) || sessions.at(-1), isPending) : null };
    }),
    counted: agents.length,
  };
}

function detailView(item, isPending) {
  const purpose = workPurpose(item), branch = item.branch || item.title, latest = item.summary || item.status_text;
  // What a closed work set out to do, and its next step, are no state of it.
  const closed = ["done", "discarded"].includes(item.status_category);
  const works = displayedWorkspaceWorks(item).map(work => workView(work, item.remote_only, isPending));
  const counted = works.reduce((sum, work) => sum + work.counted, 0), refs = boardDiagnosticRefs(item), pr = prOf(item);
  return {
    id: item.id, purpose, place: branch, branch: item.branch,
    subtitle: shown(purpose && branch, item.cleanup_candidate ? cleanupCandidateLabel(item.cleanup_candidate)
      : item.cleanup_blocked_reason ? cleanupBlockedLabel(item) : item.merged_into_base && say`Merged`,
    statusLabel(item.status_category), item.owner, formatLifecycleStageLabel(item.lifecycle_stage)),
    progress: item.progress_summary, hooks: hooksView(item.managed_hook_health),
    state: { rows: closed ? [] : rowsOf([[say`Now`, item.intent], [say`Next`, workWords(item.next_action)]]),
      latest: [item.intent, item.progress_summary, purpose].includes(latest) ? "" : workWords(latest, [item, ...item.works].flatMap(work => work.agents)), blocked: item.blocked_reason },
    execution: executionView(item.execution_diagnosis),
    worktree: item.worktree_path || item.cleanup_candidate || item.cleanup_blocked_reason ? { path: compactPath(item.worktree_path),
      cleanup: item.cleanup_candidate ? { blocked: "" } : item.cleanup_blocked_reason ? { blocked: cleanupBlockedTitle(item.cleanup_blocked_reason) } : null } : null,
    works, moreSessions: Math.max(0, item.session_agent_total - counted),
    linked: { owner: item.owner, pr, prState: pr ? "" : prStateText(item.pr_state), refs },
    lifecycle: rowsOf([[say`Stage`, formatLifecycleStageLabel(item.lifecycle_stage)], [say`Status`, statusLabel(item.status_category)], [say`Updated`, item.updated_at]]),
    recordsNeedLook: ["blocked", "warning"].includes(item.execution_diagnosis?.settlement_severity) || hookHealthStatus(item.managed_hook_health) === "degraded",
    events: item.events.map(event => ({ title: eventTitle(event), meta: shown(event.kind, event.updated_at),
      summary: event.summary && event.summary !== event.title && event.summary !== event.board_entry_id ? event.summary : "" })),
    eventsShown: EVENTS_SHOWN,
  };
}

function agentView(agent, agentStatusLabel) {
  return { status: String(agent.status_category || "idle").toLowerCase(),
    name: agent.title_summary || agent.current_focus || agent.branch || agent.display_name || say`Agent`,
    meta: shown(agent.display_name, agent.status_category && agentStatusLabel?.(agent.status_category), agent.branch) };
}

// The folders gwt makes for the Project Manager and for agents that only read,
// like a reviewer. Nobody continues, closes or discards what is in them.
const GWTS_OWN_FOLDER = /[\\/](?:\.intake[^\\/]*|pm[\\/]worktree)[\\/]?$/;
const plainPath = path => String(path || "").replace(/[\\/]+$/, "");

export function createIssueOtherSurface({ confirm, activeWorkspace, projectRoot = () => "", agentStatusLabel, getActiveWorkProjection, openWorkspaceCleanup, send, windowMap,
  focusLogMessage, launchPending, continueWork, onChanged, startByHand = null }) {
  // One list for each Issues window: what is selected in it, and its island.
  const windows = new Map();
  const isPending = key => Boolean(launchPending?.isPending(key));

  function ensure(windowId) {
    if (!windows.has(windowId)) windows.set(windowId, { state: createUiStateStore({ selectedId: null, lane: "all", branches: [] }), store: createUiStateStore(null), items: [] });
    return windows.get(windowId);
  }

  function present(entry) {
    const { selectedId, lane, branches } = entry.state.read(), projection = getActiveWorkProjection();
    const known = workspacesFromProjection(projection, activeWorkspace()?.title);
    // The project's own folder is no work of its own before an agent was in it.
    const root = plainPath(projectRoot());
    const isWork = item => item.linked_issue_numbers?.length === 0 && !GWTS_OWN_FOLDER.test(item.worktree_path)
      && !(root && plainPath(item.worktree_path) === root && ![item, ...item.works].some(work => work.agents.length));
    const items = [...known.filter(isWork), ...remoteStartWorkItems(branches, known)];
    const shown = workspacesInListOrder(items).filter(item => lane === "all" || attentionForWorkspace(item).lane === lane);
    const selected = shown.find(item => item.id === selectedId) ?? shown[0] ?? null;
    if (selected && selected.id !== selectedId) entry.state.update(state => ({ ...state, selectedId: selected.id }));
    entry.items = items;
    entry.store.update(() => ({
      total: items.length, ready: items.filter(item => item.cleanup_candidate).length,
      rows: shown.map(item => rowView(item, selected?.id)),
      agents: (Array.isArray(projection?.unassigned_agents) ? projection.unassigned_agents : []).map(agent => agentView(agent, agentStatusLabel)),
      detail: selected && detailView(selected, isPending),
    }));
  }

  function createActions(windowId, entry) {
    const itemOf = id => entry.items.find(item => item.id === id);
    return {
      select(selectedId) {
        entry.state.update(state => ({ ...state, selectedId }));
        present(entry);
      },
      launch(branch) { startByHand?.({ branch }); },
      cleanUp(id) { openWorkspaceCleanup?.(itemOf(id).cleanup_candidate, windowId); },
      cleanUpReady() { openWorkspaceCleanup?.(entry.items.filter(item => item.cleanup_candidate).map(item => item.cleanup_candidate), windowId); },
      focusLogMessage: focusLogMessage ? ref => focusLogMessage(ref) : null,
      proceed(workId) { if (!isPending(`continue:${workId}`) && continueWork?.(workId)) renderWindows(); },
      async close(workId, closeKind) {
        if (isPending(workClosePendingKey(workId))) return;
        // Discarded work cannot be continued, so a stray press must not decide it.
        if (closeKind === "discarded" && !await confirm(say`Discard this work? It cannot be continued afterwards.`, { title: say`Discard this work`, action: say`Discard` })) return;
        // The answer settles it: the work leaves the list, or a notice says why not.
        launchPending?.begin(workClosePendingKey(workId), say`Close work`);
        send({ kind: "close_work", work_id: workId, close_kind: closeKind });
      },
      resume(sessionId, conversation) {
        const operationId = createLaunchOperationId("resume");
        if (launchPending && !launchPending.begin(`session:${sessionId}`, say`Open session`, operationId)) return;
        if (send({ kind: "resume_workspace_agent", operation_id: operationId, session_id: sessionId, agent_session_id: conversation || null }) === "unavailable") {
          launchPending?.release(`session:${sessionId}`);
        }
        renderWindows();
      },
    };
  }

  function renderInto(parent, windowId, { laneFilter = "all" } = {}) {
    const entry = ensure(windowId);
    entry.state.update(state => ({ ...state, lane: laneFilter || "all" }));
    present(entry);
    if (!entry.container) {
      entry.container = createDetachedIslandContainer(parent.ownerDocument);
      entry.island = mountIsland("issue-other", entry.container, { store: entry.store, actions: createActions(windowId, entry) });
    }
    placeIslandContainer(entry.container, parent);
  }

  function renderWindows() {
    for (const windowId of windows.keys()) if (windowMap.has(windowId)) onChanged?.(windowId);
  }

  function deleteState(windowId) {
    const entry = windows.get(windowId);
    entry?.island?.unmount();
    if (entry?.container) removeIslandContainer(entry.container);
    windows.delete(windowId);
  }

  // Branches on origin that work can start on. They can arrive before the first
  // look at the list, so they are kept for any window that is open.
  function applyRemoteStartWorkBranches(event) {
    if (!event?.id || !windowMap.has(event.id)) return;
    ensure(event.id).state.update(state => ({ ...state, branches: Array.isArray(event.branches) ? event.branches : [] }));
    onChanged?.(event.id);
  }

  return { renderInto, renderWindows, deleteState, applyRemoteStartWorkBranches };
}
