import { say } from "./say.js";

const WORKTREE_FORM_VIEWS = {
  ephemeral: {
    form: "ephemeral",
    label: say`Ephemeral`,
    shortLabel: say`Ephemeral`,
    symbol: "Ø",
    ariaLabel: say`Ephemeral branchless worktree`,
    title: say`Ephemeral branchless worktree`,
  },
  "branch-backed": {
    form: "branch-backed",
    label: say`Branch-backed`,
    shortLabel: say`Branch-backed`,
    symbol: "B",
    ariaLabel: say`Branch-backed worktree`,
    title: say`Branch-backed worktree`,
  },
  unknown: {
    form: "unknown",
    label: say`Unknown worktree form`,
    shortLabel: "?",
    symbol: "?",
    ariaLabel: say`Unknown worktree form`,
    title: say`Unknown worktree form`,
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
  const name = [windowData?.agent_name, windowData?.dynamic_title, windowData?.purpose_title,
    windowData?.title, windowData?.branch, windowData?.agent_id]
    .map(value => String(value || "").trim()).find(Boolean) || say`Agent`;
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
