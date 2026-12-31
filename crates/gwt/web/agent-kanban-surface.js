import { mountIsland } from "./react/islands.js";
import { say } from "./say.js";

const AGENT_WINDOW_PRESETS = new Set(["agent", "claude", "codex"]);
const AGENT_KANBAN_DRAG_TYPE = "application/x-gwt-agent-window-id";

export const AGENT_KANBAN_LANES = Object.freeze([
  Object.freeze({ id: "plan", title: say`Plan` }),
  Object.freeze({ id: "active", title: say`Active` }),
  Object.freeze({ id: "blocked", title: say`Blocked` }),
  Object.freeze({ id: "done", title: say`Done` }),
]);

export function isAgentKanbanPlacement(windowData) {
  return windowData?.placement?.kind === "agent_kanban";
}

// A contained terminal is mounted by its Issue preview or Kanban card host.
// This describes terminal ownership, independent of window coordinates.
export function isContainedPlacement(windowData) {
  const kind = windowData?.placement?.kind;
  return kind === "agent_kanban" || kind === "issue_preview";
}

function isAgentWindow(windowData) {
  return AGENT_WINDOW_PRESETS.has(windowData?.preset);
}

export function isAgentKanbanEligible(windowData) {
  return Boolean(
    windowData?.id &&
      isAgentWindow(windowData) &&
      !isContainedPlacement(windowData),
  );
}

export function windowsForAgentKanbanLane(windows, boardId, laneId) {
  return (windows || [])
    .filter((windowData) => {
      const placement = windowData?.placement || {};
      return (
        isAgentWindow(windowData) &&
        placement.kind === "agent_kanban" &&
        placement.board_id === boardId &&
        placement.lane_id === laneId
      );
    })
    .sort((left, right) => {
      const leftOrder = Number(left?.placement?.order ?? 0);
      const rightOrder = Number(right?.placement?.order ?? 0);
      if (leftOrder !== rightOrder) return leftOrder - rightOrder;
      return String(left?.id || "").localeCompare(String(right?.id || ""));
    });
}

export function placeAgentWindowMessage(id, boardId, laneId, order) {
  return {
    kind: "place_agent_window_in_kanban",
    id,
    board_id: boardId,
    lane_id: laneId,
    order,
  };
}

export function moveAgentKanbanCardMessage(id, boardId, laneId, order) {
  return {
    kind: "move_agent_kanban_card",
    id,
    board_id: boardId,
    lane_id: laneId,
    order,
  };
}

export function undockAgentWindowMessage(id) {
  return {
    kind: "undock_agent_window",
    id,
  };
}

export function setAgentKanbanCardCollapsedMessage(id, collapsed) {
  return {
    kind: "set_agent_kanban_card_collapsed",
    id,
    collapsed,
  };
}

export function updateTerminalGridMessage(id, cols, rows) {
  return {
    kind: "update_terminal_grid",
    id,
    cols,
    rows,
  };
}

export function findAgentKanbanDropTargetAtPoint(root, clientX, clientY) {
  if (!root || !Number.isFinite(clientX) || !Number.isFinite(clientY)) {
    return null;
  }
  const lanes = Array.from(
    root.querySelectorAll(".agent-kanban-lane[data-board-id][data-lane-id]"),
  );
  for (const lane of lanes) {
    const rect = lane.getBoundingClientRect();
    if (
      clientX < rect.left ||
      clientX > rect.right ||
      clientY < rect.top ||
      clientY > rect.bottom
    ) {
      continue;
    }
    const cards = Array.from(lane.querySelectorAll(".agent-kanban-card[data-window-id]"));
    let order = cards.length;
    for (let index = 0; index < cards.length; index += 1) {
      const cardRect = cards[index].getBoundingClientRect();
      const midpoint = cardRect.top + (cardRect.bottom - cardRect.top) / 2;
      if (clientY < midpoint) {
        order = index;
        break;
      }
    }
    return {
      boardId: lane.dataset.boardId,
      laneId: lane.dataset.laneId,
      order,
    };
  }
  return null;
}

export function createAgentKanbanPendingPlacementController({
  now = () => Date.now(),
  ttlMs = 10 * 60 * 1000,
} = {}) {
  let pending = null;

  function clear() {
    pending = null;
  }

  return {
    begin({ boardId, laneId, knownAgentWindowIds = new Set() }) {
      pending = {
        boardId,
        laneId,
        knownAgentWindowIds: new Set(knownAgentWindowIds),
        startedAt: now(),
      };
    },
    clear,
    consumePlacementMessage(windows) {
      if (!pending) return null;
      if (now() - pending.startedAt > ttlMs) {
        clear();
        return null;
      }
      const candidate = (windows || []).find(
        (windowData) =>
          isAgentKanbanEligible(windowData) &&
          !pending.knownAgentWindowIds.has(windowData.id),
      );
      if (!candidate) return null;
      const order = windowsForAgentKanbanLane(
        windows,
        pending.boardId,
        pending.laneId,
      ).length;
      const message = placeAgentWindowMessage(
        candidate.id,
        pending.boardId,
        pending.laneId,
        order,
      );
      clear();
      return message;
    },
  };
}

export function createAgentKanbanSurface({
  activeWorkspace,
  createTerminalRuntime,
  send,
  onLaunchAgent,
  onUndockAgent,
  windowDisplayTitle,
  windowRoleBadgeLabel,
}) {
  const boards = new Map();

  function mount(body, boardWindow) {
    const boardId = boardWindow.id;
    const windows = activeWorkspace?.()?.windows || [];
    const props = {
      boardId,
      count: containedWindowCount(windows, boardId),
      lanes: AGENT_KANBAN_LANES.map(lane => ({
        ...lane,
        cards: windowsForAgentKanbanLane(windows, boardId, lane.id).map(cardProps),
      })),
      onLaunchAgent,
      createTerminalRuntime,
      dragType: AGENT_KANBAN_DRAG_TYPE,
      onDrop,
    };
    const island = boards.get(body);
    if (island) island.update(props);
    else boards.set(body, mountIsland("agent-kanban", body, props));
  }

  function dispose(body) {
    boards.get(body)?.unmount();
    boards.delete(body);
  }

  function cardProps(windowData) {
    const { id } = windowData;
    const collapsed = Boolean(windowData.placement?.collapsed);
    const title = windowData.is_pm
      ? windowDisplayTitle?.(windowData) || say`Project Manager`
      : String(windowData.agent_name || "").trim() || windowDisplayTitle?.(windowData)
        || windowData.title || windowData.branch || windowData.agent_id || say`Agent`;
    const provider = windowRoleBadgeLabel?.(windowData) || windowData.agent_id || say`Agent`;
    const purpose = windowData.dynamic_title || windowData.purpose_title || windowData.title || "";
    const issueNumber = Number(windowData.linked_issue_number);
    const existingIssueWindow = () => Number.isInteger(issueNumber) && issueNumber > 0
      ? (activeWorkspace?.()?.windows || []).find(candidate => candidate.id !== windowData.id
        && isAgentWindow(candidate) && !isContainedPlacement(candidate)
        && Number(candidate.linked_issue_number) === issueNumber)
      : null;
    return {
      id, title, collapsed, sessionId: windowData.session_id,
      meta: purpose ? `${provider} — ${purpose}` : provider,
      focusesExisting: Boolean(existingIssueWindow()),
      onToggle: () => send?.(setAgentKanbanCardCollapsedMessage(id, !collapsed)),
      onUndock() {
        const existing = existingIssueWindow();
        if (!existing) send?.(undockAgentWindowMessage(id));
        onUndockAgent?.(existing?.id ?? id);
      },
    };
  }

  function onDrop(event, boardId, laneId) {
    const id = dragWindowId(event);
    if (!id) return;
    event.preventDefault();
    event.stopPropagation();
    const element = event.currentTarget;
    const target = findAgentKanbanDropTargetAtPoint(element.ownerDocument, event.clientX, event.clientY)
      || { boardId, laneId, order: laneCardCount(element) };
    const windowData = (activeWorkspace?.().windows || []).find(
      (candidate) => candidate.id === id,
    );
    if (isAgentKanbanPlacement(windowData)) {
      send?.(moveAgentKanbanCardMessage(id, target.boardId, target.laneId, target.order));
    } else if (isAgentKanbanEligible(windowData)) {
      send?.(placeAgentWindowMessage(id, target.boardId, target.laneId, target.order));
    }
  }

  function disposeAll() {
    for (const body of boards.keys()) dispose(body);
  }

  return { mount, dispose, disposeAll };
}

function containedWindowCount(windows, boardId) {
  return (windows || []).filter(
    (windowData) =>
      isAgentWindow(windowData) &&
      windowData?.placement?.kind === "agent_kanban" &&
      windowData?.placement?.board_id === boardId,
  ).length;
}

function dragWindowId(event) {
  return (
    event.dataTransfer?.getData(AGENT_KANBAN_DRAG_TYPE) ||
    event.dataTransfer?.getData("text/plain") ||
    ""
  );
}

function laneCardCount(element) {
  return element.querySelectorAll(".agent-kanban-card[data-window-id]").length;
}
