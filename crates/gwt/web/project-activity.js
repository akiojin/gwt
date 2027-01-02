// gui-full-refresh FR-009: wording for the same activity on PC and phone.
const labels = {
  unavailable: "Status unavailable",
  no_tasks: "No tasks to start",
  starting: "Starting tasks",
  queued: "Tasks queued",
  project_stopping: "Project stopping",
  project_stopped: "Project stopped",
  auto_start_off: "Auto-start off",
  update_drain: "Preparing to update",
  settings_required: "Account setup needed",
  sign_in_required: "Sign-in needed",
  quota_hold: "Usage limit reached",
  github_budget_hold: "GitHub limit reached",
  slots_full: "No free slots",
  waiting_for_pm: "Waiting for PM",
  selection_pending: "Selection pending",
  project_waiting: "Project waiting",
  queue_error: "Queue check failed",
  task_error: "A task failed",
};

export function projectActivityPresentation(activity) {
  const count = activity?.count;
  if (activity?.state === "running" && Number.isSafeInteger(count) && count > 0) {
    return { state: "active", label: `${count} ${count === 1 ? "agent" : "agents"} running` };
  }
  const state = Object.hasOwn(labels, activity?.state) ? activity.state : "unavailable";
  if (state === "settings_required") {
    return { state, label: labels[state], opens: "environments", detail: "Add an account, then restart auto-start." };
  }
  if (state === "sign_in_required") {
    return { state: "auth_required", label: labels[state], opens: "environments" };
  }
  if (state === "queue_error" || state === "task_error") return { state: "error", label: labels[state] };
  return { state, label: labels[state] };
}
