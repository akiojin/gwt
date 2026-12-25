// Window ownership also covers restored windows and application tools.
const SURFACE_BY_PRESET = Object.freeze({
  issue: "issues",
  issue_monitor: "issues",
  agent_kanban: "issues",
  spec: "issues",
  index: "issues",
  work: "issues",
  workspace: "issues",
  branches: "issues",
  pr: "issues",
  agent: "works",
  claude: "works",
  codex: "works",
  shell: "settings",
  board: "board",
  memo: "board",
  settings: "settings",
  profile: "settings",
  logs: "settings",
  console: "settings",
  file_tree: "settings",
});

export function surfaceForPreset(preset) {
  if (typeof preset !== "string") {
    return null;
  }
  return SURFACE_BY_PRESET[preset] || null;
}

// The PM is the user's own window, not one of the agents the app runs. The
// backend marks it from the pane role (`is_pm`), so the rail never guesses
// from a title or a worktree path.
export function surfaceForWindow(windowData) {
  if (windowData?.is_pm) {
    return "pm";
  }
  if (["agent", "claude", "codex"].includes(windowData?.preset)) return "works";
  if (windowData?.preset === "settings" && windowData.surface_owner === "pm") return "pm";
  if (windowData?.preset === "shell") return "settings";
  return surfaceForPreset(windowData?.preset);
}
