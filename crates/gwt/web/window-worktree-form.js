import { knownToolName } from "./agent-avatar.js";

const WORKTREE_FORM_VIEWS = {
  ephemeral: {
    form: "ephemeral",
    label: "Ephemeral",
    shortLabel: "Ephemeral",
    symbol: "Ø",
    ariaLabel: "Ephemeral branchless worktree",
    title: "Ephemeral branchless worktree",
  },
  "branch-backed": {
    form: "branch-backed",
    label: "Branch-backed",
    shortLabel: "Branch-backed",
    symbol: "B",
    ariaLabel: "Branch-backed worktree",
    title: "Branch-backed worktree",
  },
  unknown: {
    form: "unknown",
    label: "Unknown worktree form",
    shortLabel: "?",
    symbol: "?",
    ariaLabel: "Unknown worktree form",
    title: "Unknown worktree form",
  },
};

export function windowWorktreeForm(windowData) {
  const raw = String(windowData?.lane_kind || windowData?.laneKind || "unknown")
    .trim()
    .toLowerCase();
  if (raw === "intake") {
    return "ephemeral";
  }
  if (raw === "execution") {
    return "branch-backed";
  }
  return "unknown";
}

export function shouldShowWindowWorktreeBadge(windowData) {
  // SPEC-3431 FR-020: the resident PM is not a worker whose worktree form
  // needs to compete with its PM identity in the shared window chrome.
  if (windowData?.is_pm) return false;
  const preset = String(windowData?.preset || "").toLowerCase();
  return Boolean(
    windowData?.agent_id ||
      preset === "agent" ||
      preset === "claude" ||
      preset === "codex",
  );
}

export function windowWorktreeBadgeView(windowData) {
  const view = WORKTREE_FORM_VIEWS[windowWorktreeForm(windowData)] ||
    WORKTREE_FORM_VIEWS.unknown;
  // The title beside it says the work; this says what does it (work-slots FR-003).
  const name = knownToolName(windowData?.agent_id) || String(windowData?.agent_id || "").trim() || "Agent";
  return {
    ...view,
    shortLabel: name,
    ariaLabel: `${name} — ${view.ariaLabel}`,
    title: `${name} — ${view.title}`,
    providerColor: windowData?.agent_color || "",
  };
}

// What the window itself carries for its styles.
export function windowWorktreeData(windowData) {
  const { form, label, symbol } = windowWorktreeBadgeView(windowData);
  return { worktreeForm: form, worktreeLabel: label, worktreeSymbol: symbol };
}
