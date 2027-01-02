import { createUiStateStore } from "./ui-state-store.js";
import { formatClockTime } from "./time-format.js";
import { isPast } from "./recent.js";

// A route key can also arrive as the title when project metadata is incomplete.
export function projectDisplayName(project, fallback = "Untitled project") {
  const title = project?.title?.trim();
  return title && title !== project.project_key && !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(title) ? title : fallback;
}

const count = (value) => (Number.isInteger(value) && value >= 0 ? value : 0);

// SPEC 5016 AC-HS1: the agent counts of the derived operator summary, a
// projection of the server aggregate. No surface recounts agents itself.
export function projectAgentSummary(aggregate = {}) {
  return Object.freeze({
    running: count(aggregate?.running_count),
    block: count(aggregate?.block_count),
    // The parts of `block` a reader acts on differently; errors have their own count.
    waiting: count(aggregate?.waiting_count),
    stopped: count(count(aggregate?.block_count) - count(aggregate?.waiting_count) - count(aggregate?.error_count)),
    idle: count(aggregate?.idle_count),
    error: count(aggregate?.error_count),
  });
}

function normalizedSchedulerQuotaHold(status) {
  const quotaHold = status?.quota_hold;
  if (!quotaHold || typeof quotaHold !== "object" || Array.isArray(quotaHold)) {
    return null;
  }
  const provider =
    typeof quotaHold.provider === "string" ? quotaHold.provider.trim() : "";
  const resetAt =
    typeof quotaHold.reset_at === "string" ? quotaHold.reset_at.trim() : "";
  return provider && resetAt ? { provider, reset_at: resetAt } : null;
}

export function monitorPresentation(status = {}) {
  const enabled = Boolean(status.enabled);
  const quotaHold = normalizedSchedulerQuotaHold(status);
  const rawState = String(status.state || (enabled ? "idle" : "disabled"));
  let state = enabled ? rawState : "disabled";
  const quotaHoldEligible = [
    "quota_hold",
    "active",
    "launching",
    "settings_required",
    "idle",
  ].includes(rawState);
  if (enabled && quotaHold && quotaHoldEligible) {
    state = "quota_hold";
  } else if (state === "quota_hold") {
    state = "idle";
  }
  let label = "Idle";
  if (state === "error") label = "Error";
  else if (state === "auth_required") label = "Sign-in needed";
  else if (state === "launching" || state === "active") label = "Running";
  else if (state === "quota_hold") label = "On hold";
  else if (state === "disabled") label = "Off";
  return { state, label, quotaHold: quotaHold && Object.freeze(quotaHold) };
}

// gui-full-refresh FR-009 / AC-028: the navigation snapshot supplies people,
// and the monitor supplies the reason the next person cannot start.
export function projectHeaderStatus(project, monitor, operation, connected) {
  const unavailable = { state: "unknown", label: "Status unavailable" };
  const running = project?.runningAgents;
  if (!connected || project?.disconnected || !Number.isSafeInteger(running) || running < 0) return unavailable;
  if (running > 0) return { state: "active", label: `${running} ${running === 1 ? "agent" : "agents"} running` };

  const { status, counts } = monitor;
  if (operation?.state === "project_stopping" || status.drain) return { state: "project_stopping", label: "Project stopping" };
  if (operation?.state === "project_stopped") return { state: "project_stopped", label: "Project stopped" };
  if (!monitor.statusObserved) return unavailable;
  const { state, quotaHold } = monitorPresentation(status);
  if (state === "error") return { state, label: "Queue check failed", detail: status.last_error };
  if (state === "auth_required") return { state, label: "Sign-in needed", opens: "environments" };
  if (state === "disabled") return { state, label: "Auto-start off" };
  if (Object.values(status.github_budget ?? {}).some(resource => resource?.throttled === true)) {
    return { state: "quota_hold", label: "GitHub limit reached", detail: "Queued tasks can start after the limit resets." };
  }
  if (quotaHold && state === "quota_hold") {
    return { state, label: "Usage limit reached", detail: `Resets ${formatClockTime(quotaHold.reset_at).text}.` };
  }
  if (state === "update_drain" || status.update_drain) return { state: "update_drain", label: "Preparing to update" };
  if (state === "settings_required") {
    return { state, label: "Account setup needed", detail: "Add an account, then restart auto-start.", opens: "environments" };
  }
  if (project.limit) return { state: "quota_hold", label: "Usage limit reached", detail: project.limit };
  if (counts.queue > 0 && counts.maxActive > 0 && counts.active >= counts.maxActive) {
    return { state: "quota_hold", label: "No free slots" };
  }
  if (status.decision_waits?.count > 0) return { state: "waiting", label: "Waiting for PM" };
  if (operation?.state === "selection_pending") return { state: "waiting", label: "Selection pending" };
  if (operation?.state === "waiting") return { state: "waiting", label: "Project waiting" };
  if (state === "launching") return { state, label: "Starting tasks" };
  if (["active", "idle"].includes(state)) {
    return { state: "idle", label: counts.queue ? "Tasks queued" : "No tasks to start" };
  }
  return unavailable;
}

// The PM process can stay resident when the project stops. Keep
// process state, patrol explanation and the short strip label together.
export function projectOperationStatus(pm, paused, monitor, execution) {
  const auto = monitorPresentation(monitor ?? {});
  const effective = execution?.effective_state;
  let { state, label } = auto;
  let patrol = "Run automatically is on";
  if (paused || effective === "stopped" || effective === "stopping") {
    state = effective === "stopping" ? "project_stopping" : "project_stopped";
    label = effective === "stopping" ? "Project stopping" : "Project stopped";
    patrol = "Stopped with the project";
  } else if (monitor?.enabled === false || monitor?.state === "disabled") {
    patrol = "Run automatically is off";
  } else if (pm.kind === "starting") {
    state = "pm_starting";
    label = "PM starting";
  } else if (pm.kind === "stopped" || pm.kind === "blocked") {
    state = `pm_${pm.kind}`;
    label = pm.kind === "blocked" ? "PM blocked" : "PM stopped";
  } else if (pm.kind === "unavailable") {
    state = "pm_unavailable";
    label = "PM unavailable";
  } else if (pm.kind === "running") {
    if (execution?.degraded || !["running", "waiting", "selection_pending"].includes(effective)) {
      state = "unknown";
      label = "Unknown";
      patrol = "Project status unavailable";
    } else if (effective === "waiting" || effective === "selection_pending") {
      state = effective;
      label = effective === "waiting" ? "Waiting" : "Selection pending";
      patrol = effective === "waiting" ? "Project waiting" : "Project selection pending";
    } else if (monitor?.enabled !== true) {
      state = "unknown";
      label = "Unknown";
      patrol = "Run automatically: unknown";
    } else if (auto.state === "error" || auto.state === "auth_required" || auto.state === "quota_hold") {
      patrol = `Run automatically: ${auto.label}`;
    }
  }
  if (pm.kind !== "running") patrol = "";
  const detail = pm.kind === "loading" ? "" : [`PM: ${pm.text}`, patrol].filter(Boolean).join(" · ");
  return Object.freeze({ ...pm, paused, state, label, patrol, detail, monitorState: auto.state, quotaHold: auto.quotaHold });
}

// The tasks that wait for the PM's decision (launch-resolver FR-006). gwt never
// decides for the PM, so while the PM is not running they stay where they are.
// While the project starts nothing by itself, days-old ones are not told.
export function decisionWaitsView(waits, pmKind, options) {
  if (!waits?.count || (options?.enabled === false && isPast(waits.newest || waits.since))) return null;
  const stopped = ["stopped", "blocked", "unavailable"].includes(pmKind);
  const one = waits.count === 1, at = formatClockTime(waits.since, options);
  const since = at.title ? one ? ` since ${at.text}` : `, the first one since ${at.text}` : "";
  return { count: waits.count, since: waits.since, stopped,
    text: `${one ? "1 task waits" : `${waits.count} tasks wait`} for the Project Manager's decision${since}.${
      stopped ? ` The Project Manager is not running, so ${one ? "it does" : "they do"} not start.` : ""}` };
}

const DEFAULT_MONITOR_COUNTS = Object.freeze({ queue: 0, active: 0, maxActive: 1 });
const text = (value) => (typeof value === "string" ? value : "");

// What the navigation counts as the tasks of this project is what the bar, the
// title and the icon of the tab say as well (gui-full-refresh FR-009).
// `null` until the list has arrived.
function taskCounts(tasks) {
  return tasks ? { running: count(tasks.running), block: count(tasks.waiting), waiting: count(tasks.waiting), stopped: count(tasks.stopped),
    idle: count(tasks.idle), error: count(tasks.error), trouble: Boolean(tasks.trouble) } : null;
}

// SPEC 5016 AC-HS1: the one derived state for operator attention. The counts
// are those of the navigation, and of the server aggregate until it has
// arrived; the waiting queue, the combined
// judgment-waiting value and the "Run automatically" status come from the Issues model;
// stuck work and its reasons come from the Work projection. The status strip,
// the tab title and the Works heading read only this value.
function deriveOperatorSummary({ aggregate = {}, tasks = null, monitor = null, projectStatus, stuck = "" } = {}) {
  const counts = monitor?.counts ?? DEFAULT_MONITOR_COUNTS;
  const status = monitor?.status ?? {};
  const decision = monitor?.decisionAttention;
  return Object.freeze({
    ...projectAgentSummary(aggregate),
    ...taskCounts(tasks),
    ...(projectStatus && { projectStatus }),
    queued: count(counts.queue),
    active: count(counts.active),
    maxActive: count(counts.maxActive),
    autoRun: Object.freeze({
      enabled: Boolean(status.enabled),
      state: status.state ?? null,
      quota_hold: status.quota_hold ?? null,
      last_error: status.last_error ?? null,
      needs_human_count: status.needs_human_count ?? null,
      ...(status.decision_waits && { decision_waits: Object.freeze({ ...status.decision_waits }) }),
    }),
    awaitingDecision: Object.freeze({
      count: Number.isInteger(decision?.count) && decision.count >= 0 ? decision.count : null,
      summary: text(decision?.summary),
    }),
    stuck: text(stuck),
  });
}

// A source change that leaves every derived value equal keeps the snapshot.
function nextOperatorSummary(previous, inputs) {
  const next = deriveOperatorSummary(inputs);
  return JSON.stringify(previous) === JSON.stringify(next) ? previous : next;
}

// Metadata is a projection of the server aggregate, including off-screen windows.
export function createProjectPageMetadata({
  document: documentRef = globalThis.document,
  window: windowRef = globalThis.window,
  project = true,
  // Ends when another project takes over the page.
  signal,
  send = () => {},
  // Puts an icon on the browser tab. The page passes it in: the React bundle
  // is built from this module, so this module cannot import the bundle.
  showIcon = () => {},
  // The image at an address as a `data:` address, or null. Passed in as well:
  // the bundle loads nothing over the network.
  readImage = async () => null,
  scheduleFrame,
} = {}) {
  let name = "Project";
  const model = createUiStateStore({ running_count: 0, block_count: 0, idle_count: 0, error_count: 0, unread: false }, { scheduleFrame });
  // SPEC 5016 AC-HS1: the latest input of each source and their one derived summary.
  let inputs = { aggregate: model.read(), monitor: null, stuck: "" };
  const summary = createUiStateStore(deriveOperatorSummary(inputs), { scheduleFrame });
  function publishSummary(change) {
    inputs = { ...inputs, ...change };
    summary.update(previous => nextOperatorSummary(previous, inputs));
  }
  function applyMonitor(value, projectStatus = inputs.projectStatus) {
    const monitor = value ?? null;
    if (inputs.monitor !== monitor || inputs.projectStatus !== projectStatus) publishSummary({ monitor, projectStatus });
  }
  function applyTasks(tasks) {
    const before = shown();
    publishSummary({ tasks });
    if (shown() !== before) render(drawnUnread);
  }
  function applyStuck(value) { publishSummary({ stuck: value }); }
  // The image a person chose for the project, as a `data:` address.
  let picture = null, pictureAsked = null;
  let latestRevision = -1;
  let attentionSyncPending = false;
  // The unread mark of the last frame. New task counts are drawn with it, so
  // they never show a mark that the next frame takes for unchanged.
  let drawnUnread = false;
  function shown() {
    const { running, block, error, trouble } = summary.read();
    return JSON.stringify([Boolean(model.read().unread), running, block, error > 0 || Boolean(trouble)]);
  }
  function render(unread = Boolean(model.read().unread)) {
    // An image that arrives late never draws over the project that came after.
    if (signal?.aborted) return;
    if (!project) {
      documentRef.title = "gwt — Home";
      try { showIcon("data:,"); } catch { /* optional favicon */ }
      return;
    }
    const { running, block: blocked, error: errors, trouble } = summary.read();
    documentRef.title = `${unread ? "● " : ""}${name} — ${running} running · ${blocked} ${blocked === 1 ? "needs" : "need"} you — gwt`;
    try {
      // A PM that stopped with an error is no task, and marks the project all the same.
      const state = errors > 0 || trouble ? "error" : blocked > 0 ? "blocked" : running > 0 ? "running" : "idle";
      const token = { error: "--color-state-blocked", blocked: "--color-state-needs-input", running: "--color-state-active", idle: "--color-state-idle" }[state];
      const style = windowRef.getComputedStyle(documentRef.documentElement);
      const color = style.getPropertyValue(token).trim() || "currentColor";
      const foreground = style.getPropertyValue("--color-text-strong").trim() || "currentColor";
      const escape = (value) => value.replaceAll("&", "&amp;").replaceAll('"', "&quot;").replaceAll("<", "&lt;");
      const ground = style.getPropertyValue("--color-canvas").trim() || "none";
      // The state is the whole icon, or a dot on the chosen image.
      const mark = picture
        ? `<image width="32" height="32" href="${escape(picture)}"/><circle cx="25" cy="25" r="6" fill="${escape(color)}" stroke="${escape(ground)}" stroke-width="2"/>`
        : `<rect x="2" y="2" width="28" height="28" rx="7" fill="${escape(color)}"/>`;
      const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">${mark}${unread ? `<circle cx="25" cy="7" r="6" fill="${escape(foreground)}"/>` : ""}</svg>`;
      showIcon(`data:image/svg+xml,${encodeURIComponent(svg)}`, { state, unread: String(unread) });
    } catch { /* Favicon support is optional; title and acknowledgement continue. */ }
  }
  // An icon loads nothing by itself, so the image goes into it.
  async function setPicture(address) {
    pictureAsked = address;
    // The state alone does without an image that cannot be read.
    const image = address ? await readImage(address).catch(() => null) : null;
    if (pictureAsked !== address || image === picture) return;
    picture = image;
    render();
  }
  function setProjectName(value) { name = String(value || "Project"); render(); }
  function reportAttention() {
    if (!project) return;
    send({
      kind: "project_client_attention",
      visible: documentRef.visibilityState === "visible",
      focused: documentRef.hasFocus?.() === true,
      notification_permission: windowRef.Notification?.permission || "unsupported",
    });
  }
  function acknowledge() {
    const aggregate = model.read();
    const visible = documentRef.visibilityState === "visible";
    const focused = documentRef.hasFocus?.() === true;
    if (project && latestRevision >= 0 && aggregate.unread && visible && focused) {
      send({ kind: "project_aggregate_ack", revision: aggregate.revision, visible, focused });
    }
  }
  function update(value) {
    if (!value || value.revision < latestRevision) return;
    latestRevision = value.revision;
    // The derived summary first: the title's frame selector reads it.
    publishSummary({ aggregate: value });
    model.update(() => value);
  }
  function resetConnection() {
    latestRevision = -1;
    // Retain the server-owned display snapshot; latestRevision fences old ACKs.
    // A Recent Project may materialize after the initial socket-open report.
    attentionSyncPending = true;
  }
  function attentionChanged() {
    reportAttention();
    acknowledge();
  }
  documentRef.addEventListener("visibilitychange", attentionChanged, { signal });
  windowRef.addEventListener("focus", attentionChanged, { signal });
  windowRef.addEventListener("blur", reportAttention, { signal });
  try {
    if (project && windowRef.navigator?.permissions?.query) {
      windowRef.navigator.permissions.query({ name: "notifications" })
        .then((status) => status.addEventListener("change", reportAttention, { signal }))
        .catch(() => {});
    }
  } catch { /* Permission observation is optional and must never prompt. */ }
  if (windowRef.MutationObserver) {
    const theme = new windowRef.MutationObserver(() => render());
    theme.observe(documentRef.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    signal?.addEventListener("abort", () => theme.disconnect());
  }
  // The title reads the derived summary; only `unread` comes from the aggregate.
  model.subscribeFrame(shown, () => { drawnUnread = Boolean(model.read().unread); render(); });
  model.subscribe(aggregate => aggregate, () => {
    if (attentionSyncPending) {
      attentionSyncPending = false;
      reportAttention();
    }
    acknowledge();
  });
  return { setProjectName, setPicture, update, resetConnection, reportAttention, summary, applyMonitor, applyTasks, applyStuck };
}
