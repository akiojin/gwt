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

// `preset` is the window that is showing: Search, Logs and Env vars have an
// entry of their own, which is marked instead of the surface that hosts them.
export function applySurfaceSelection(document, surface, preset = null) {
  const own = [...document.querySelectorAll(".workspace-tools [data-window-preset]")];
  const marked = own.find(item => item.dataset.windowPreset === preset);
  for (const item of own) item.setAttribute("aria-pressed", String(item === marked));
  for (const item of document.querySelectorAll(".workspace-tools [data-surface]")) {
    item.setAttribute("aria-pressed", String(!marked && item.dataset.surface === surface));
  }
}

// PM and command buttons keep their own handlers.
export function installSurfaceRail(document, { openSurface }) {
  for (const item of document.querySelectorAll(".op-rail__surface[data-surface]")) {
    item.addEventListener("click", () => openSurface(item.dataset.surface));
  }
}
