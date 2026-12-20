import { mountIsland } from "./react/islands.js";

const panels = new WeakMap();

export function hookRepairUnavailableReason(state = {}) {
  if (state.pending || state.error || !state.report) return "Read a successful hook audit before regenerating managed hooks.";
  if (state.report.configuration_audit?.configs?.some(config => config.state === "invalid_json" || config.state === "unreadable")) {
    return "Fix the listed invalid or unreadable configuration, then refresh before regenerating.";
  }
  return null;
}

export function renderHookCenterPanel(panel, options = {}) {
  const { projectRoot, state = {}, available = Boolean(projectRoot) } = options;
  let view = panels.get(panel);
  if (!view) {
    view = {};
    panels.set(panel, view);
  }
  if (!view.draft || view.projectRoot !== projectRoot) {
    view.projectRoot = projectRoot;
    view.draft = { timing: "session_start", script: "", submitted: false, revision: 0 };
  }
  const { draft } = view;
  if (available && !state.pending && !state.error && state.report && draft.submitted) {
    if (!state.report.user_hooks?.change_error) { draft.script = ""; draft.revision++; }
    draft.submitted = false;
  }
  const props = { ...options, key: projectRoot, available, state, draft, panel,
    repairReason: hookRepairUnavailableReason(state) };
  if (view.root) view.root.update(props);
  else view.root = mountIsland("hook-center", panel, props);
}
