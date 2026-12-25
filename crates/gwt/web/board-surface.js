function boardMentionKind(mention) {
  return String(mention?.target_kind || mention?.targetKind || "").toLowerCase();
}

function boardMentionLabel(mention) {
  const label = String(mention?.label || "").trim();
  if (label) return label;
  const target = String(mention?.target || "").trim();
  return target || "Unknown";
}

function boardMentionTypedKey(mention) {
  const kind = boardMentionKind(mention);
  const target = String(mention?.target || "").trim();
  return kind && target ? `${kind}:${target}` : "";
}

export function boardEntryMentionsSelf(entry, selfKeys = []) {
  const mentions = entry?.mentions || [];
  const keySet = new Set((selfKeys || []).map((key) => String(key).trim()).filter(Boolean));
  if (keySet.size === 0) {
    return mentions.some((mention) => boardMentionKind(mention) === "user");
  }
  return mentions.some((mention) => keySet.has(boardMentionTypedKey(mention)));
}

export function boardEntryAudienceLabels(entry, selfKeys = []) {
  const workspaceAudience = normalizedBoardWorkspaceAudience(entry);
  if (workspaceAudience.length > 0) {
    return workspaceAudience.map((workspaceId) => `Workspace: ${workspaceId}`);
  }
  const mentions = entry?.mentions || [];
  const keySet = new Set((selfKeys || []).map((key) => String(key).trim()).filter(Boolean));
  if (mentions.length > 0) {
    return mentions.map((mention) => {
      const kind = boardMentionKind(mention);
      const label = boardMentionLabel(mention);
      const typedKey = boardMentionTypedKey(mention);
      if ((keySet.size > 0 && keySet.has(typedKey)) || (keySet.size === 0 && kind === "user")) {
        return "For you";
      }
      if (kind === "agent") return `To: ${label}`;
      if (kind === "session") return `Session: ${label}`;
      if (kind === "branch") return `Branch: ${label}`;
      if (kind === "workspace") return `Workspace: ${label}`;
      return `To: ${label}`;
    });
  }
  const targets = entry?.target_owners || [];
  if (targets.length > 0) {
    return targets.map((target) => `To: ${target}`);
  }
  return ["Broadcast"];
}

function normalizedBoardWorkspaceAudience(entry) {
  const audience = Array.isArray(entry?.audience) ? entry.audience : [];
  const normalized = [];
  for (const value of audience) {
    const workspaceId = String(value || "").trim();
    if (!workspaceId || normalized.includes(workspaceId)) continue;
    normalized.push(workspaceId);
  }
  return normalized;
}

export function boardEntryOriginSessionId(entry) {
  const authorKind = String(entry?.author_kind || "").toLowerCase();
  const sessionId = String(entry?.origin_session_id || "").trim();
  return authorKind === "agent" ? sessionId : "";
}

export function boardEntryAuthorLabel(entry) {
  const author = String(entry?.author || "Unknown").trim();
  const name = String(entry?.origin_agent_name || "").trim();
  return String(entry?.author_kind || "").toLowerCase() === "agent" && name
    ? `${name} (${author})` : author;
}

export function boardEntryOriginLabel(entry) {
  const sessionId = boardEntryOriginSessionId(entry);
  if (!sessionId) return "";
  const agent = entry?.origin_agent_name
    ? boardEntryAuthorLabel(entry)
    : String(entry?.origin_agent_id || entry?.author || "").trim();
  const branch = String(entry?.origin_branch || "").trim();
  const shortSession = sessionId.slice(0, 8);
  const parts = [agent, branch, shortSession].filter(Boolean);
  return parts.length > 0 ? `From ${parts.join(" · ")}` : "";
}

export function boardEntryOriginActionLabel(entry, activeAgents = []) {
  const sessionId = boardEntryOriginSessionId(entry);
  if (!sessionId) return "";
  const live = (activeAgents || []).some(
    (agent) => String(agent?.session_id || "").trim() === sessionId && agent?.window_id,
  );
  return live ? "Open work" : "Resume agent";
}

export function boardEntryPreview(entry) {
  const body = String(entry?.body || "").replace(/\s+/g, " ").trim();
  if (!body) return "Empty entry";
  return body.length > 96 ? `${body.slice(0, 96)}...` : body;
}

export function findBoardEntry(state, entryId) {
  return (state?.entries || []).find((entry) => entry.id === entryId) || null;
}

export function mentionForReplyParent(parentEntry) {
  if (!parentEntry) return null;
  const authorKind = String(parentEntry.author_kind || "").toLowerCase();
  if (authorKind === "user") {
    return { target_kind: "user", target: "you", label: parentEntry.author || "You" };
  }
  if (authorKind === "agent") {
    const target = parentEntry.origin_agent_id || parentEntry.author;
    if (target) {
      return { target_kind: "agent", target, label: parentEntry.author || target };
    }
  }
  return null;
}

export function mentionsForBoardSubmit(state) {
  const parent = findBoardEntry(state, state?.replyParentId);
  const mention = mentionForReplyParent(parent);
  return mention ? [mention] : [];
}

// SPEC-2359 FR-093/098/103: mirror Rust `entry_visible_for_workspace`.
// Broadcast entries are visible everywhere; scoped entries require the
// current Workspace id, so unassigned agents see broadcast only.
export function entryVisibleForWorkspace(entry, currentWorkspaceId) {
  const audience = normalizedBoardWorkspaceAudience(entry);
  if (audience.length === 0) return true;
  const workspaceIds = Array.isArray(currentWorkspaceId)
    ? currentWorkspaceId
    : [currentWorkspaceId];
  return workspaceIds
    .map((workspaceId) => String(workspaceId || "").trim())
    .filter(Boolean)
    .some((workspaceId) => audience.includes(workspaceId));
}


export function visibleBoardEntries(state, selfKeys = []) {
  const entries = state?.entries || [];
  if (state?.audienceFilter === "all") {
    return entries;
  }
  if (state?.audienceFilter === "selected_work") {
    return entries.filter(entry => entryVisibleForWorkspace(entry, state.boardWork.ids));
  }
  if (state?.audienceFilter === "workspace") {
    return entries.filter((entry) => entryVisibleForWorkspace(entry, state?.currentWorkspaceId));
  }
  return entries.filter((entry) => boardEntryMentionsSelf(entry, selfKeys));
}

export function applyBoardMentionNotificationFocus(state, entryId) {
  state.audienceFilter = "all";
  state.typeFilter = "";
  state.laneKey = null;
  state.forYouUnread = 0;
  state.focusEntryId = entryId || null;
  state.pendingFocusScroll = Boolean(entryId);
}

// --- SPEC-2959: Work-lane grouping ------------------------------------------

const GENERAL_LANE_KEY = "__general__";

function nonEmptyString(value) {
  const trimmed = String(value || "").trim();
  return trimmed.length > 0 ? trimmed : null;
}

// SPEC-2959 FR-015: lane label resolves title_summary → workspace title →
// branch → workspace id.
function laneLabelFor(workspace, key) {
  if (!workspace) return key;
  return (
    nonEmptyString(workspace.titleSummary)
    || nonEmptyString(workspace.title)
    || nonEmptyString(workspace.branch)
    || key
  );
}

// SPEC-2959 FR-010: lane key is the first audience workspace id; otherwise the
// entry's origin_branch resolved to a known workspace; otherwise General.
function laneKeyForEntry(entry, byId, byBranch) {
  const audience = normalizedBoardWorkspaceAudience(entry);
  if (audience.length > 0) {
    const known = audience.find((id) => byId.has(id));
    return known || audience[0];
  }
  const branch = nonEmptyString(entry?.origin_branch);
  if (branch && byBranch.has(branch)) {
    return byBranch.get(branch).id;
  }
  return GENERAL_LANE_KEY;
}

function makeLane(key, byId) {
  if (key === GENERAL_LANE_KEY) {
    return {
      key,
      isGeneral: true,
      label: "General",
      lifecycle: "",
      isDone: false,
      latestAt: "",
      issueNumbers: [],
      branch: "",
      entries: [],
    };
  }
  const workspace = byId.get(key);
  const lifecycle = String(workspace?.lifecycle || "").toLowerCase();
  return {
    key,
    isGeneral: false,
    label: laneLabelFor(workspace, key),
    lifecycle,
    isDone: ["done", "archived", "discarded"].includes(lifecycle),
    issueNumbers: workspace?.issueNumbers || [],
    branch: nonEmptyString(workspace?.branch) || "",
    latestAt: "",
    entries: [],
  };
}

/**
 * Group Board entries into Work lanes (SPEC-2959).
 *
 * `options.workspaces` is an array of `{ id, titleSummary?, title?, branch?,
 * lifecycle? }`. Returns lanes ordered by most-recent activity, with
 * Done/Archived lanes pushed to the end. Each lane's `entries` stay in
 * chronological (created_at ascending) order. `entriesSorted` skips the sort
 * when the caller already maintains chronological order.
 */
export function groupBoardLanes(entries, options = {}) {
  const workspaces = Array.isArray(options.workspaces) ? options.workspaces : [];
  const byId = new Map();
  const byBranch = new Map();
  for (const workspace of workspaces) {
    const id = nonEmptyString(workspace?.id);
    if (id) byId.set(id, { ...workspace, id });
    const branch = nonEmptyString(workspace?.branch);
    if (branch && id) byBranch.set(branch, { ...workspace, id });
  }

  const lanes = new Map();
  for (const entry of entries || []) {
    const key = laneKeyForEntry(entry, byId, byBranch);
    let lane = lanes.get(key);
    if (!lane) {
      lane = makeLane(key, byId);
      lanes.set(key, lane);
    }
    lane.entries.push(entry);
    const at = String(entry?.updated_at || entry?.created_at || "");
    if (at > lane.latestAt) lane.latestAt = at;
  }

  const ordered = [...lanes.values()];
  for (const lane of options.entriesSorted ? [] : ordered) {
    lane.entries.sort((a, b) =>
      String(a?.created_at || "").localeCompare(String(b?.created_at || "")),
    );
  }
  // SPEC-2959 FR-012/FR-013: activity-desc, with Done/Archived lanes last.
  ordered.sort((a, b) => {
    if (a.isDone !== b.isDone) return a.isDone ? 1 : -1;
    return String(b.latestAt).localeCompare(String(a.latestAt));
  });
  return ordered;
}

export { GENERAL_LANE_KEY };

// --- SPEC board-window FR-038..FR-044: one timeline of threads ---------------

// FR-039: the nine stored kinds read as three post types. A post written here
// is stored as the kind on the right.
export const BOARD_POST_TYPES = Object.freeze([
  { id: "question", label: "Question", plural: "Questions", kind: "question" },
  { id: "finding", label: "Finding", plural: "Findings", kind: "impact" },
  { id: "report", label: "Report", plural: "Reports", kind: "status" },
].map(Object.freeze));

export function boardPostType(entry) {
  const kind = String(entry?.kind || "").toLowerCase();
  if (kind === "question" || kind === "request") return "question";
  if (kind === "impact" || kind === "decision") return "finding";
  return "report";
}

// Replies sit under the post that opened the thread, whatever they answered
// (depth 1). A reply whose parent is not loaded opens a thread of its own.
// A thread that did not change keeps its identity, so it is not drawn again.
export function groupBoardThreads(entries, previous = []) {
  const byId = new Map();
  const rootOf = new Map();
  for (const entry of entries || []) byId.set(entry.id, entry);
  const findRoot = (entry) => {
    const path = [];
    let current = entry;
    while (!rootOf.has(current.id)) {
      path.push(current.id);
      const parent = current.parent_id && byId.get(current.parent_id);
      if (!parent || path.includes(parent.id)) break;
      current = parent;
    }
    const root = rootOf.get(current.id) || current;
    for (const id of path) rootOf.set(id, root);
    return root;
  };
  const threads = new Map();
  for (const entry of entries || []) {
    const root = findRoot(entry);
    if (!threads.has(root.id)) threads.set(root.id, { id: root.id, root, replies: [] });
    if (entry !== root) threads.get(root.id).replies.push(entry);
  }
  const before = new Map(previous.map((thread) => [thread.id, thread]));
  // A thread takes its opening post's place, also when a reply carries an
  // earlier clock and was read first.
  const ordered = [...threads.values()];
  if (ordered.some((thread) => thread.replies.length > 0)) {
    const place = new Map((entries || []).map((entry, index) => [entry.id, index]));
    ordered.sort((left, right) => place.get(left.id) - place.get(right.id));
  }
  return ordered.map((thread) => {
    const old = before.get(thread.id);
    return old && old.root === thread.root && old.replies.length === thread.replies.length
      && old.replies.every((entry, index) => entry === thread.replies[index]) ? old : thread;
  });
}

const threadEntries = (thread) => [thread.root, ...thread.replies];

// FR-041: every Work that has threads, for the list beside the timeline. The
// thread belongs to the Work of its opening post.
export function boardWorks(threads, { workspaces = [], unread = new Map() } = {}) {
  const byRoot = new Map(threads.map((thread) => [thread.id, thread]));
  const works = groupBoardLanes(threads.map((thread) => thread.root), { workspaces, entriesSorted: true })
    .map((lane) => {
      const own = lane.entries.map((root) => byRoot.get(root.id));
      const entries = own.flatMap(threadEntries);
      return {
        key: lane.key,
        label: lane.isGeneral ? "Everyone" : lane.label,
        isGeneral: lane.isGeneral,
        isDone: lane.isDone,
        issueNumbers: lane.issueNumbers,
        branch: lane.branch,
        threads: own,
        count: entries.length,
        unread: entries.filter((entry) => unread.get(entry.id)).length,
        latestAt: entries.reduce((latest, entry) => {
          const at = String(entry.updated_at || entry.created_at || "");
          return at > latest ? at : latest;
        }, ""),
      };
    });
  return works.sort((left, right) => Number(left.isDone) - Number(right.isDone)
    || Number(right.unread > 0) - Number(left.unread > 0)
    || (right.latestAt > left.latestAt ? 1 : right.latestAt < left.latestAt ? -1 : 0));
}

// The name a post shows for its Work: the issue when there is exactly one.
export function boardWorkName(work) {
  return work?.issueNumbers?.length === 1 ? `#${work.issueNumbers[0]}` : work?.label || "";
}

// FR-040: a thread shows when one of its posts is addressed to this view; its
// type is the type of the post that opened it.
export function visibleBoardThreads(threads, state, { works = [], selfKeys = [] } = {}) {
  if (state?.laneKey) return works.find((work) => work.key === state.laneKey)?.threads || [];
  // A reply to everyone does not bring another Work's thread into this one.
  const shown = state?.audienceFilter === "all" ? threads : threads.filter((thread) =>
    visibleBoardEntries({ ...state, entries: threadEntries(thread).filter((entry) => entry === thread.root
      || state.audienceFilter === "for_you" || entry.audience?.length > 0) }, selfKeys).length > 0);
  return state?.typeFilter ? shown.filter((thread) => boardPostType(thread.root) === state.typeFilter) : shown;
}

// Whom a post names besides you. Its Work and "everyone" are shown on their own.
export function boardEntryRecipients(entry) {
  return boardEntryAudienceLabels({ ...entry, audience: [] })
    .filter((label) => label !== "For you" && label !== "Broadcast");
}

// FR-044: the quote a question to the PM starts from.
export function boardConsultText(entry) {
  const type = BOARD_POST_TYPES.find((item) => item.id === boardPostType(entry)).label.toLowerCase();
  return `About the Board ${type} from ${boardEntryAuthorLabel(entry)} \u201c${String(entry?.title || "").trim() || boardEntryPreview(entry)}\u201d:\n`;
}
