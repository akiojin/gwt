import { mountIsland } from "./react/islands.js";
import { FLEET_RATE_POINTS, FLEET_RATE_WINDOW_MINUTES } from "./agent-activity-model.js";
import { agentAvatar } from "./agent-avatar.js";
import { clockTime } from "./monitor-issues.js";

const finite = value => typeof value === "number" && Number.isFinite(value);
const number = value => finite(value) ? new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 }).format(value) : "—";
const seconds = value => finite(value) ? `${Math.floor(value / 3600)}h ${Math.floor(value % 3600 / 60)}m` : "—";
const stateFor = status => ({ running: "running", starting: "running", waiting: "waiting", idle: "idle", ready: "idle", stopped: "stopped", exited: "stopped", error: "error", interrupted: "interrupted" })[status] || "unknown";
const labelFor = state => state.charAt(0).toUpperCase() + state.slice(1);

const KINDS = { implementation: "Implementation", bug_fix: "Bug fix", design: "Design", verification: "Verification" };
const LEVELS = { level_1: "Level 1", level_2: "Level 2", level_3: "Level 3" };
const capitalized = value => value ? value.charAt(0).toUpperCase() + value.slice(1) : "";
const plain = value => capitalized(String(value || "").replaceAll("_", " ").trim());
// Verification and hook states that need nobody's attention.
const QUIET_CHECKS = new Set(["", "fresh", "fresh_with_quarantine", "missing_record", "running", "not_evaluated"]);
const QUIET_HOOKS = new Set(["", "ready", "self_healed", "waiting_for_first_hook_event"]);
// Minutes since the agent last used tokens, from the same buckets as its graph.
function quietFor(buckets) {
  if (!Array.isArray(buckets) || !buckets.some(finite)) return "";
  const last = buckets.findLastIndex(value => value > 0);
  if (last < 0) return `No activity in the last ${buckets.length} minutes`;
  const ago = buckets.length - 1 - last;
  return ago <= 1 ? "Active now" : `Active ${ago} minutes ago`;
}
const SPLIT_LIMIT = 4;
const HISTORY_LIMIT = 8;

// Live activity owns active membership. Explicitly stopped catalog windows
// remain readable without granting the former runtime input authority.
function currentWorks(catalog, activity, roster, projectKey, entries) {
  const app = catalog.appState, members = roster.members || [];
  const windows = (app.tabs || []).filter(tab => !(projectKey ?? activity.snapshot?.project_key)
    || tab.project_key === (projectKey ?? activity.snapshot.project_key)).flatMap(tab => tab.workspace?.windows || []);
  const order = work => {
    if (work.member) return members.indexOf(work.member);
    const index = windows.findIndex(data => data.id === work.data.id);
    return members.length + (index < 0 ? windows.length : index);
  };
  const live = activity.agents || [];
  const works = live.map(assignment => {
    const matched = windows.find(data => data.id === assignment.window_id
      && data.session_id === assignment.session_id && data.preset !== "shell");
    const data = matched || { id: assignment.window_id };
    const member = assignment.is_pm ? null : members.find(member => member.assignment?.session_id === assignment.session_id);
    return { data, assignment, member, projectKey: projectKey ?? activity.snapshot?.project_key, hostId: activity.snapshot?.host_id, ready: !!matched,
      state: matched ? stateFor(catalog.runtimeStates[data.id] ?? data.status) : "unknown" };
  });
  for (const data of windows) {
    if (live.some(assignment => assignment.window_id === data.id)
      || !data.session_id || data.persist !== false
      || !(data.agent_id || ["agent", "claude", "codex"].includes(data.preset))
      || data.preset === "shell"
      || stateFor(catalog.runtimeStates[data.id] ?? data.status) !== "stopped") continue;
    const previous = entries?.get(data.id)?.work;
    const hostId = activity.snapshot?.host_id ?? previous?.hostId;
    const assignment = previous?.assignment.session_id === data.session_id
      && previous.hostId === hostId && finite(data.runtime_started_at_ms)
      && previous.data.runtime_started_at_ms === data.runtime_started_at_ms
      ? previous.assignment
      : { window_id: data.id, session_id: data.session_id,
        issue_number: data.linked_issue_number, is_pm: !!data.is_pm };
    const member = assignment.is_pm ? null : members.find(member => member.assignment?.session_id === assignment.session_id);
    works.push({ data, assignment, member, projectKey: projectKey ?? activity.snapshot?.project_key,
      hostId, ready: true, state: "stopped", retained: true });
  }
  works.sort((a, b) => Number(!!b.assignment.is_pm) - Number(!!a.assignment.is_pm) || order(a) - order(b));
  // Agents on one issue stand together, where the first of them is.
  const first = new Map();
  works.forEach((work, index) => { const key = issueOf(work); if (key && !first.has(key)) first.set(key, index); });
  const place = new Map(works.map((work, index) => [work, first.get(issueOf(work)) ?? index]));
  return works.sort((a, b) => place.get(a) - place.get(b));
}
const issueOf = work => work.assignment.is_pm ? null : work.assignment.issue_number || null;

function sparkData(previous, input, maximum, minutes = 30, label = "Tokens per minute") {
  const values = Array.from({ length: minutes }, (_, index) => finite(input?.[index]) ? Math.max(0, input[index]) : null);
  const known = values.filter(finite);
  const max = Math.max(1, maximum || 0, ...known);
  if (previous?.max === max && previous.values.every((value, index) => value === values[index])) return previous;
  const marks = [];
  let points = [];
  const finishLine = () => {
    if (!points.length) return;
    marks.push({ points: points.join(" "), end: marks.at(-1).index });
    points = [];
  };
  values.forEach((value, index) => {
    if (value === null) { finishLine(); return; }
    const x = (index * 300 / (minutes - 1)).toFixed(1), y = (53 - value * 49 / max).toFixed(1);
    points.push(`${x},${y}`);
    marks.push({ index, x, y });
  });
  finishLine();
  return { values, max, marks, knownCount: known.length,
    label: `${label}, last ${minutes} minutes: ${known.length} measured minutes, ${minutes - known.length} unavailable` };
}

function drawFleet(document, svg, data) {
  svg.replaceChildren();
  svg.setAttribute("viewBox", "0 0 300 56");
  svg.setAttribute("preserveAspectRatio", "none");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", data.label);
  svg.dataset.knownCount = String(data.knownCount);
  for (const mark of data.marks) {
    const node = document.createElementNS("http://www.w3.org/2000/svg", mark.points ? "polyline" : "circle");
    if (mark.points) {
      node.setAttribute("points", mark.points);
      node.setAttribute("class", "works-spark-line");
    } else {
      node.setAttribute("cx", mark.x);
      node.setAttribute("cy", mark.y);
      node.setAttribute("r", "1.5");
    }
    svg.append(node);
  }
}

export function createWorksSurface({ projectKey, document, windowCatalogModel, activityModel, rosterModel, windowDisplayTitle, systemSettingsModel,
  summaryModel, workProjectionModel, onOpenBoard, mountTerminal, mountPreview, onRevokeTerminal = () => {}, onReleaseTerminal = () => {}, onLayout = () => {}, onFocus = () => {}, onSelectMember = () => {}, onSelectReview = () => {}, onSelectPm = () => {}, onStop, onResume, onOpenIssues, autonomyControl = null, issueReason = () => "", issueRecord = () => null, getTelemetry = () => null,
  issueQuestion = () => "", issueTitle = () => "", getIssuePanels = () => null, scheduleModel = null, onOpenIssue, onAnswer, onTalkToPm,
  onOpenHistory = () => {}, onOpenAgents, onOpenShell, onLoadResults = null, onCopyOutput, onAttachFiles, onTerminalKey }) {
  const element = document.createElement("section");
  element.className = "works-surface"; element.setAttribute("aria-label", "Monitor");
  element.innerHTML = `<div class="works-overview"><header class="works-heading"></header>
    <div class="works-now"><div class="works-main"><div class="works-holds"></div>
    <div class="works-summary"><div class="works-today">Today · Tokens <b data-metric="today-total">—</b> · Input <b data-metric="today-input">—</b> · Cache <b data-metric="today-cache">—</b> · Output <b data-metric="today-output">—</b> · Landed PRs <b data-metric="today-landed">—</b>
      <small class="works-availability" data-availability="today"></small></div>
    <div class="works-fleet"><div>Fleet tokens/min <b data-metric="fleet-now">—</b><small>${FLEET_RATE_WINDOW_MINUTES}-minute average · Last ${FLEET_RATE_POINTS} completed minutes</small></div><svg></svg><small class="works-availability" data-availability="fleet"></small></div></div>
    <div class="works-list" role="list" aria-label="Current agent works"></div><div class="works-empty-host"></div><div class="works-panels"></div></div>
    <aside class="works-detail" aria-label="Selected agent"></aside></div><div class="works-view" hidden></div></div>
    <section class="works-full" aria-label="Work terminal" hidden><header class="works-full-header"></header><div class="works-full-question"></div>
    <div class="works-full-body"><div class="works-terminal-host"></div><aside class="works-full-details" aria-label="Session details" hidden></aside></div>
    <div class="works-full-keys" role="group" aria-label="Terminal keys"></div></section>`;
  const overview = element.querySelector(".works-overview"), list = element.querySelector(".works-list"), full = element.querySelector(".works-full");
  // Issue #7728's one stop/start, shown where the agents it stops are listed.
  if (autonomyControl) {
    const controls = document.createElement("div"); controls.className = "works-controls";
    const label = document.createElement("span"); label.textContent = "Issue assignment and Project Manager";
    controls.append(label, autonomyControl);
    overview.querySelector(".works-heading").after(controls);
  }
  const emptyHost = overview.querySelector(".works-empty-host");
  const nowHost = overview.querySelector(".works-now"), viewHost = overview.querySelector(".works-view");
  const holdsHost = overview.querySelector(".works-holds");
  const detailHost = overview.querySelector(".works-detail"), panelsHost = overview.querySelector(".works-panels");
  const fullDetails = full.querySelector(".works-full-details");
  const heading = overview.querySelector(".works-heading");
  let fleetSpark;
  let view = "now", detailId = null, detailsOpen = false;
  let splitIds = null, splitNote = "";
  let results = { rows: null, error: "", loading: false }, resultsRequest = 0;
  const overviewIsland = mountIsland("works-overview", heading, { summaryModel, view, onView: setView, hasResults: Boolean(onLoadResults), onOpenShell });
  const viewIsland = mountIsland("monitor-view", viewHost, { view });
  const navigation = { onBack: () => back(), onStep: stepWork, detailsHost: fullDetails,
    questionHost: full.querySelector(".works-full-question"), keysHost: full.querySelector(".works-full-keys") };
  const fullHeader = mountIsland("work-terminal-header", full.querySelector(".works-full-header"), navigation);
  let headerProps = navigation, previewHeading = null;
  function setPreviewHeading(heading) {
    if (previewHeading === heading) return;
    previewHeading = heading;
    fullHeader.update({ ...headerProps, previewHost: heading });
  }
  const entries = new Map();
  let rows = [], previewContent = { previewHost: null, previewList: null, previewKey: null };
  let selected = null, previewElement = null, previewEntries = [], disposed = false;
  let renderedCatalog, renderedActivity, renderedRoster;
  const previewLines = () => systemSettingsModel?.read().worksPreviewLines ?? 3;
  const isPresented = () => element.isConnected && !element.hidden;
  const nameFor = work => work.member?.name || work.data.agent_name || (work.assignment.is_pm ? "Project Manager" : "Agent");
  const purposeFor = work => work.assignment.current_task || work.data.dynamic_title || work.data.purpose_title || (work.assignment.is_pm ? "Project Manager" : work.data.title) || "—";
  const providerFor = work => work.member?.provider || work.data.agent_id || work.data.preset || "—";
  // Issue #9052: a model that stands in is named with the requested one.
  const modelFor = (work, t) => t.substituted_for ? `${t.model || "Tool default"} (instead of ${t.substituted_for})` : work.member?.model || t.model || "—";
  const telemetryFor = work => getTelemetry()?.by_window?.[work.data.id] || {};
  function nameProps(work) {
    const memberId = work.member?.member_id || "";
    const pm = !work.retained && work.ready && work.data.is_pm && work.assignment.is_pm;
    const review = !memberId && !work.retained && !work.assignment.is_pm && work.assignment.review_dispatch;
    const linked = memberId || review || pm;
    const identity = pm || review ? JSON.stringify([pm ? "pm" : "review", work.projectKey, work.hostId,
      work.assignment.window_id, work.assignment.session_id, work.assignment.runtime_incarnation]) : "";
    const target = targetFor(work);
    return {
      name: nameFor(work), memberId, identity, pm: work.assignment.is_pm,
      memberLink: Boolean(memberId || review),
      onSelect: linked ? () => {
        if (memberId) return onSelectMember(memberId);
        const current = exactWork(target);
        if (!finite(activityModel.read().count) || !current || current.retained || current.projectKey !== target.projectKey) return;
        if (pm && current.assignment.is_pm && current.data.is_pm) onSelectPm(target);
        if (review && current.assignment.review_dispatch && !current.assignment.is_pm) onSelectReview(target);
      } : null,
    };
  }
  // Why an agent is not moving: what its own runtime reported, otherwise what
  // its issue waits for. A working agent needs no reason.
  const reasonFor = work => {
    if (!["waiting", "stopped", "error", "interrupted"].includes(work.state)) return "";
    const { waitingDetails, haltDetails } = windowCatalogModel.read().catalog;
    const detail = (work.state === "waiting" ? waitingDetails : haltDetails)?.[work.data.id];
    return String(detail || (work.assignment.issue_number && issueReason(work.assignment.issue_number)) || "").trim();
  };
  function sessionControl(work) {
    if (!work.ready || !work.data.session_id) return null;
    const target = targetFor(work), name = nameFor(work);
    const key = `${work.data.id}:${work.assignment.session_id}`;
    if (["stopped", "error"].includes(work.state)) {
      if (!onResume || work.assignment.is_pm) return null;
      return { key: `${key}:resume`, kind: "resume", name, onRun: () => { if (exactWork(target)) onResume(work.data.id); } };
    }
    if (!onStop || work.state === "unknown") return null;
    return { key: `${key}:stop`, kind: "stop", name, issue: issueOf(work),
      disabledReason: work.assignment.is_pm ? "The Project Manager runs while the project runs. Restart it from the Agent roster." : "",
      onRun: hold => { if (exactWork(target)) onStop(work.data.id, { holdIssue: hold ? issueOf(work) : null }); } };
  }
  const avatarFor = work => agentAvatar({ name: nameFor(work), avatar: work.member?.avatar });
  const issueLabel = work => work.assignment.is_pm ? "PM" : work.assignment.issue_number ? `#${work.assignment.issue_number}` : "—";
  const questionFor = work => (["waiting", "stopped", "error"].includes(work.state) && issueOf(work) && issueQuestion(issueOf(work))) || "";
  // The one work record this session owns, with the row it is grouped under.
  function recordFor(work) {
    const projection = work.ready && work.assignment.session_id && workProjectionModel?.read()?.projection;
    if (!projection || projection.local_agent_activity?.project_key !== work.projectKey) return null;
    const owner = item => item.agents?.find(agent => agent.session_id === work.assignment.session_id
      && (!agent.window_id || agent.window_id === work.data.id));
    for (const row of projection.active_works || []) {
      const child = (row.works || []).find(owner);
      if (child || owner(row)) return { row, child, agent: owner(child || row) };
    }
    return null;
  }
  // What it is on, and what its record still lacks (execution diagnosis).
  function recordFacts(work) {
    const record = recordFor(work), automatic = issueOf(work) ? issueRecord(issueOf(work)) : null;
    const diagnosis = record?.child?.execution_diagnosis || {}, hooks = record?.row.managed_hook_health;
    const broken = ["stale", "host_unreachable", "corrupt"].includes(diagnosis.binding_state);
    const open = [["Blocked by", diagnosis.blocked_reason], ["Missing check", diagnosis.missing_verification],
      ["Verification state", !QUIET_CHECKS.has(String(diagnosis.verification_state || "")) && plain(diagnosis.verification_state)],
      ["Work record", broken && [plain(diagnosis.binding_state), plain(diagnosis.binding_cause)].filter(Boolean).join(": ")],
      ["Merge waits for", automatic?.gate], ["Review", automatic?.review],
      ["Repair", diagnosis.repair?.outcome && plain(diagnosis.repair.outcome)],
      ["Still open", (diagnosis.open_obligations || []).map(plain).join(", ")],
      ["Hooks", !QUIET_HOOKS.has(String(hooks?.status || "")) && [plain(hooks.status), ...(hooks.issues || [])].filter(Boolean).join(": ")],
    ].filter(([, value]) => value);
    return { facts: [["Working on", record?.agent?.current_focus], ["Progress", record?.row.progress_summary],
      ["Tries", automatic?.attempts > 1 && `${automatic.attempts} automatic tries`]].filter(([, value]) => value), open };
  }
  // What a session runs as, from its own records. Unrecorded facts stay out.
  function factsFor(work, t) {
    const tokens = [["in", t.input_tokens], ["cached", t.cache_tokens], ["out", t.output_tokens]].filter(([, value]) => finite(value));
    const branch = [t.branch, finite(t.ahead_of_develop) && t.ahead_of_develop > 0 && `${t.ahead_of_develop} ahead of develop`].filter(Boolean).join(" · ");
    return [["Kind", KINDS[t.kind]], ["Level", LEVELS[t.level]], ["Reasoning", capitalized(t.reasoning)],
      ["Model", work.member?.model || t.model || "—"], ["Execution environment", t.environment || providerFor(work)],
      ["Context left", finite(t.context_remaining_percent) ? `${t.context_remaining_percent}%` : ""],
      ["Branch", branch], ["Verification", t.verification], ["Activity", quietFor(t.tokens_per_minute)],
      ["Tokens", tokens.map(([label, value]) => `${number(value)} ${label}`).join(" · ")],
      ["Last action", t.last_action], ["Started", clockTime(t.started_at)],
      ["Session", work.assignment.session_id]].filter(([, value]) => value);
  }
  function detailProps(work, t) {
    const target = targetFor(work), issue = issueOf(work), record = recordFacts(work);
    return { name: nameFor(work), avatar: avatarFor(work), status: work.state, state: labelFor(work.state), ready: work.ready,
      issue: issue ? `#${issue} ${purposeFor(work)}` : "", facts: [...record.facts, ...factsFor(work, t)], open: record.open,
      reason: questionFor(work) || reasonFor(work),
      onOpen: () => openWork(target),
      onOpenIssue: issue && onOpenIssue ? () => onOpenIssue(issue) : null,
      onBoard: boardWork(work) ? () => openBoard(exactWork(target)) : null,
      onAnswer: questionFor(work) && onAnswer ? () => onAnswer() : null,
      onTalk: work.assignment.is_pm && onTalkToPm ? () => onTalkToPm() : null };
  }
  // The detail stands beside the list only where there is room for both.
  const detailShown = () => (detailHost.getClientRects?.().length || 0) > 0;
  function selectRow(work) {
    if (!detailShown()) return openWork(targetFor(work));
    detailId = work.data.id;
    for (const row of rows) row.selected = row.id === detailId;
    rows = [...rows];
    updateOverview(renderedActivity);
    return true;
  }
  const targetFor = work => ({ ...work.assignment, projectKey: work.projectKey, hostId: work.hostId });
  function park(entry, rehost = false) {
    const moved = entry.terminal.parentElement !== entry.cache;
    if (moved) entry.cache.append(entry.terminal);
    if (exactWork(targetFor(entry.work)) && isPresented() && (moved || rehost)) mountTerminal(entry.work.data.id, entry.terminal, { readOnly: true, identity: targetFor(entry.work) });
  }
  function back(restore = true) {
    awaited = null;
    const previous = selected; selected = null; full.hidden = true; overview.hidden = false;
    for (const entry of entries.values()) if (!inSplit(entry.work.data.id)) park(entry);
    updateOverview(renderedActivity); updateView(true);
    if (restore) entries.get(previous?.window_id)?.row.focus({ preventScroll: true });
    syncPreview(); onLayout();
  }
  function exactWork(target, catalog = windowCatalogModel.read().catalog) {
    const requested = typeof target === "string" ? { window_id: target } : target;
    if (!requested?.window_id) return null;
    return currentWorks(catalog, activityModel.read(), rosterModel.read(), projectKey, entries).find(work =>
      work.ready && (!projectKey || activityModel.read().snapshot?.project_key === projectKey) &&
      (requested.hostId === undefined || requested.hostId === work.hostId) &&
      work.assignment.window_id === requested.window_id &&
      (!requested.session_id || requested.session_id === work.assignment.session_id) &&
      (requested.runtime_incarnation === undefined || requested.runtime_incarnation === work.assignment.runtime_incarnation));
  }
  function showFull(work, rehost = true) {
    selected = { ...work.assignment, hostId: work.hostId, root: entries.get(work.data.id).terminal }; overview.hidden = true; full.hidden = false;
    fullDetails.hidden = !detailsOpen;
    const entry = entries.get(work.data.id);
    for (const other of entries.values()) if (other !== entry) park(other);
    const host = full.querySelector(".works-terminal-host");
    if (entry.terminal.parentElement !== host) host.append(entry.terminal);
    const t = telemetryFor(work);
    const available = work.ready && work.data.session_id && ["running", "waiting", "idle"].includes(work.state);
    headerProps = {
      ...navigation,
      nameProps: nameProps(work),
      issue: issueLabel(work), avatar: avatarFor(work), status: work.state,
      purpose: purposeFor(work), state: labelFor(work.state), elapsed: seconds(t.elapsed_seconds),
      provider: providerFor(work), model: modelFor(work, t), available,
      input: number(t.input_tokens), cache: number(t.cache_tokens), output: number(t.output_tokens),
      context: finite(t.context_remaining_percent) ? `${t.context_remaining_percent}%` : "—",
    };
    const id = work.data.id, target = targetFor(work);
    const ready = currentWorks(windowCatalogModel.read().catalog, activityModel.read(), rosterModel.read(), projectKey, entries).filter(item => item.ready);
    const at = ready.findIndex(item => item.data.id === id);
    const together = issueOf(work) ? ready.filter(item => issueOf(item) === issueOf(work)) : [];
    headerProps.question = questionFor(work);
    // The reason is said once: beside its answer when the issue asks one.
    headerProps.reason = headerProps.question ? "" : reasonFor(work);
    headerProps.session = sessionControl(work);
    headerProps.facts = [KINDS[t.kind], LEVELS[t.level], t.reasoning && `${capitalized(t.reasoning)} reasoning`,
      t.verification && `Verification ${t.verification.toLowerCase()}`].filter(Boolean);
    headerProps.position = at < 0 ? "" : `${at + 1} / ${ready.length}`;
    headerProps.siblings = together.length < 2 ? [] : together.map(item => ({ id: item.data.id, name: nameFor(item), avatar: avatarFor(item),
      current: item.data.id === id, onOpen: () => openWork(targetFor(item)) }));
    headerProps.detailsOpen = detailsOpen;
    headerProps.details = detailsOpen ? detailProps(work, t) : null;
    headerProps.onDetails = () => {
      detailsOpen = !detailsOpen; fullDetails.hidden = !detailsOpen;
      const current = exactWork(target); if (current) showFull(current, false);
      onLayout();
    };
    headerProps.onCopy = onCopyOutput ? () => onCopyOutput(id) : null;
    headerProps.onAttach = onAttachFiles ? () => { if (exactWork(target)) onAttachFiles(id); } : null;
    headerProps.onAnswer = () => onAnswer?.();
    headerProps.onKey = onTerminalKey ? data => { if (exactWork(target)) onTerminalKey(id, data); } : null;
    fullHeader.update({ ...headerProps, previewHost: previewHeading });
    // Attachment progress may remain after another surface moves the native xterm.
    if ((rehost || !entry.terminal.querySelector(".xterm")) && work.ready && isPresented()) { mountTerminal(work.data.id, entry.terminal, { readOnly: work.retained === true, identity: targetFor(work) }); entry.revoked = false; }
  }
  // A link can name a window before its live activity arrives; with `wait` the
  // work opens as soon as it can, unless the list is asked for first.
  let awaited = null;
  function openWork(target, { wait = false } = {}) {
    if (disposed) return false;
    awaited = null;
    render(false);
    const work = exactWork(target);
    if (!work) { if (wait) awaited = target; return false; }
    showFull(work); syncPreview(); onLayout(); onFocus(work.data.id); return true;
  }
  function boardWork(work) {
    if (!onOpenBoard || !work?.ready || work.retained || !work.assignment.session_id) return null;
    const projection = workProjectionModel?.read()?.projection;
    if (projection?.local_agent_activity?.project_key !== work.projectKey) return null;
    const ownsSession = item => item.id && item.agents?.some(agent =>
      agent.session_id === work.assignment.session_id && (!agent.window_id || agent.window_id === work.data.id));
    const matches = (projection?.active_works || []).flatMap(item => {
      const children = (item.works || []).filter(ownsSession);
      return children.length ? children : ownsSession(item) ? [item] : [];
    });
    return matches.length === 1 ? matches[0] : null;
  }
  function openBoard(work) {
    const current = boardWork(work);
    if (!current) return;
    const ids = new Set();
    const links = workProjectionModel.read().projection.board_predecessors;
    for (let id = current.id; typeof id === "string" && id && !ids.has(id); id = links?.[id]) ids.add(id);
    onOpenBoard({ ids: [...ids], title: current.title || nameFor(work) });
  }
  let nextRowKey = 0;
  function createEntry(work) {
    const cache = document.createElement("div"); cache.className = "work-runtime-cache"; cache.setAttribute("inert", ""); cache.setAttribute("aria-hidden", "true");
    const terminal = document.createElement("div"); terminal.className = "works-terminal terminal-root";
    cache.dataset.windowId = work.data.id;
    cache.append(terminal); element.append(cache);
    terminal.dataset.windowId = work.data.id;
    terminal.addEventListener("focusin", () => onFocus(work.data.id));
    terminal.addEventListener("pointerdown", () => onFocus(work.data.id));
    // A reused window id must not inherit a previous session's output host.
    const entry = { rowKey: nextRowKey++, terminal, cache, work, cleanup: null, previewMounted: false };
    entry.rowRef = node => { entry.row = node; };
    return entry;
  }
  function updateEntry(entry, work, max) {
    entry.work = work;
    const t = telemetryFor(work);
    const reason = reasonFor(work);
    const label = `${nameFor(work)} · ${purposeFor(work)} · ${labelFor(work.state)}${reason ? `: ${reason}` : ""}. Open terminal`;
    const report = work.ready && !work.retained && !work.catalogConflict && work.assignment.next_trigger
      ? work.assignment : null;
    entry.spark = sparkData(entry.spark, t.tokens_per_minute, max);
    return {
      label, spark: entry.spark, status: work.state, previewKey: outputKey(work, previewLines()),
      id: work.data.id, rowKey: entry.rowKey, rowRef: entry.rowRef,
      nameProps: nameProps(work), purpose: purposeFor(work), title: windowDisplayTitle(work.data),
      identity: `${work.assignment.is_pm ? "PM" : work.assignment.issue_number ? `#${work.assignment.issue_number}` : "—"} · ${providerFor(work)}`,
      reason, ready: work.ready, hasBoard: Boolean(boardWork(work)),
      avatar: avatarFor(work), selected: work.data.id === detailId,
      onOpen: () => openWork(targetFor(work)), onSelect: () => selectRow(work),
      onBoard: () => openBoard(exactWork(targetFor(work))),
      state: labelFor(work.state), elapsed: seconds(t.elapsed_seconds),
      model: modelFor(work, t), warnings: number(t.warning_count),
      input: number(t.input_tokens), cache: number(t.cache_tokens), output: number(t.output_tokens),
      context: finite(t.context_remaining_percent) ? `${t.context_remaining_percent}%` : "—",
      branch: t.branch || "—", ahead: number(t.ahead_of_develop),
      verification: t.verification || "—", last: t.last_action || "—",
      pm: work.assignment.is_pm, next: report?.next_trigger ?? "—",
      action: report ? report.user_action ?? "None" : "—",
    };
  }
  function outputKey(work, lines) {
    return JSON.stringify([work.projectKey ?? "", work.hostId ?? "", work.assignment.window_id,
      work.assignment.session_id, work.assignment.runtime_incarnation, lines ?? null]);
  }
  function syncPreview() {
    if (!previewElement) return;
    previewElement.style.setProperty("--works-preview-lines", String(previewLines()));
    const previous = previewEntries; previewEntries = [];
    const retainOutput = (work, container, options) => {
      const key = outputKey(work, options?.tailLines);
      // An unavailable terminal returns a no-op mount; retry it when its
      // actual output container becomes available, even for the same identity.
      const entry = previous.find(entry => entry.key === key && entry.container.firstElementChild)
        || (exactWork(targetFor(work)) ? { key, container, cleanup: mountPreview(work.assignment.window_id, container, options) } : { key, container });
      previewEntries.push(entry);
      return entry.container;
    };
    if (selected) {
      const work = displayedWork(selected);
      setPreviewContent(null, work ? outputKey(work) : null);
      setPreviewHeading(previewElement.querySelector(".works-full-header"));
      if (work) retainOutput(work, previewElement.querySelector(".works-preview-output"));
    } else {
      setPreviewHeading(null);
      if (!previewContent.previewList) {
        const shell = overview.cloneNode(false);
        const title = heading.cloneNode(false);
        shell.append(title);
        setPreviewContent({ overview: shell, heading: title }, null);
        previewElement.append(shell);
      }
      const shell = previewContent.previewList.overview, previewRows = shell.querySelector(".works-list");
      // Keep the legacy metric snapshots before the React-owned list.
      for (const selector of [".works-today", ".works-fleet"]) {
        const snapshot = overview.querySelector(selector).cloneNode(true);
        const previousMetric = shell.querySelector(selector);
        if (previousMetric) previousMetric.replaceWith(snapshot);
        else shell.insertBefore(snapshot, previewRows);
      }
      for (const row of previewRows.children) {
        const previousWork = entries.get(row.dataset.windowId)?.work;
        const work = previousWork && displayedWork(targetFor(previousWork));
        if (work) retainOutput(work, row.querySelector(".work-tail"), { tailLines: previewLines() });
      }
    }
    for (const entry of previous) if (!previewEntries.includes(entry)) entry.cleanup?.();
    previewElement.dataset.catalogVersion = element.dataset.catalogVersion;
  }
  function setPreviewHost(host) {
    if (previewElement?.parentElement === host) return;
    for (const entry of previewEntries) entry.cleanup?.(); previewEntries = [];
    setPreviewHeading(null);
    previewElement?.remove(); previewElement = null;
    setPreviewContent(null, null);
    if (!host || disposed) return;
    previewElement = document.createElement("section"); previewElement.className = "works-surface works-surface--preview";
    previewElement.setAttribute("aria-label", "Monitor read-only preview"); host.append(previewElement); syncPreview();
  }
  function sameIdentity(left, right) {
    return left.assignment.window_id === right.assignment.window_id
      && left.assignment.session_id === right.assignment.session_id
      && left.assignment.runtime_incarnation === right.assignment.runtime_incarnation
      && left.hostId === right.hostId && left.projectKey === right.projectKey
      && left.catalogConflict === right.catalogConflict;
  }
  function displayWorks(catalog, activity, roster) {
    const live = currentWorks(catalog, activity, roster, projectKey, entries);
    const snapshot = activity.snapshot;
    const tabs = catalog.appState.tabs || [];
    const foreign = (projectKey && snapshot && snapshot.project_key !== projectKey)
      || (projectKey && tabs.length && !tabs.some(tab => tab.project_key === projectKey));
    const unknown = activity.count === null;
    const result = [...live];
    for (const entry of entries.values()) {
      const previous = entry.work;
      const current = live.find(work => work.assignment.window_id === previous.assignment.window_id);
      const windows = tabs.filter(tab => !projectKey || tab.project_key === projectKey).flatMap(tab => tab.workspace?.windows || []);
      const conflict = windows.some(data => data.id === previous.data.id
        && (data.session_id !== previous.assignment.session_id || data.preset === "shell"));
      if (foreign || conflict) {
        if (current && (foreign || !current.ready || current.assignment.session_id === previous.assignment.session_id)) {
          result[result.indexOf(current)] = { ...current, catalogConflict: foreign ? "foreign-project" : JSON.stringify(windows.filter(data => data.id === previous.data.id).map(data => [data.session_id, data.preset])) };
        }
        continue;
      }
      if (snapshot?.host_id && snapshot.host_id !== previous.hostId) continue;
      if (current && !sameIdentity(current, previous)) continue;
      if ((!current && unknown) || (current && !current.ready)) {
        const retained = { ...previous, ready: false, state: "unknown" };
        if (current) result[result.indexOf(current)] = retained; else result.push(retained);
      }
    }
    return result;
  }
  function displayedWork(target) {
    if (!target) return null;
    return displayWorks(windowCatalogModel.read().catalog, activityModel.read(), rosterModel.read()).find(work =>
      work.assignment.window_id === target.window_id && work.assignment.session_id === target.session_id
      && work.assignment.runtime_incarnation === target.runtime_incarnation
      && (target.hostId === undefined || target.hostId === work.hostId));
  }
  function incomingCatalog(state) {
    return { ...windowCatalogModel.read().catalog, appState: state };
  }
  function retainedEntry(entry, catalog) {
    return displayWorks(catalog, activityModel.read(), rosterModel.read()).some(work => sameIdentity(work, entry.work));
  }
  function releaseEntry(entry, cause) {
    onReleaseTerminal(entry.work.data.id, entry.terminal, targetFor(entry.work), cause);
  }
  function prepareWorkspaceReconciliation(state) {
    if (disposed) return;
    const catalog = incomingCatalog(state);
    for (const entry of entries.values()) {
      const authorized = exactWork(targetFor(entry.work), catalog);
      if (!authorized || authorized.retained) {
        entry.revoked = true;
        onRevokeTerminal(entry.work.data.id, entry.terminal, targetFor(entry.work));
      }
      if (!retainedEntry(entry, catalog)) releaseEntry(entry, "identity-ended");
    }
  }
  function reconcileNativeAuthority() {
    prepareWorkspaceReconciliation(windowCatalogModel.read().catalog.appState);
  }
  function setPreviewContent(previewList, previewKey) {
    if (previewContent.previewHost === previewElement && previewContent.previewList === previewList
        && previewContent.previewKey === previewKey) return;
    previewContent.previewList?.overview.remove();
    previewContent = { previewHost: previewElement, previewList, previewKey };
    updateOverview(renderedActivity);
  }
  function updateOverview(activity) {
    const now = view === "now" && !selected;
    const picked = now && detailId && entries.get(detailId)?.work;
    overviewIsland.update({ summaryModel, hasResults: Boolean(onLoadResults), onOpenIssues, rows, list, emptyHost, ...previewContent, unavailable: activity.count === null,
      view, onView: setView, onOpenShell, holdsHost, detailHost, detail: picked ? detailProps(picked, telemetryFor(picked)) : null,
      panelsHost, panels: now ? panelProps() : null });
  }
  // Agents whose terminal ended without anyone stopping them: a crash, or a
  // restart of gwt that did not bring them back.
  function endedAgents() {
    if (activityModel.read().count === null) return [];
    const { catalog } = windowCatalogModel.read(), live = new Set((activityModel.read().agents || []).map(agent => agent.window_id));
    const key = projectKey ?? activityModel.read().snapshot?.project_key;
    return (catalog.appState.tabs || []).filter(tab => !key || tab.project_key === key).flatMap(tab => tab.workspace?.windows || [])
      .filter(data => data.session_id && !data.is_pm && data.preset !== "shell" && data.persist !== false && !live.has(data.id)
        && (data.agent_id || ["agent", "claude", "codex"].includes(data.preset)))
      .map(data => ({ data, state: stateFor(catalog.runtimeStates[data.id] ?? data.status) }))
      .filter(({ state }) => ["error", "stopped", "interrupted"].includes(state))
      .map(({ data, state }) => {
        const member = (rosterModel.read().members || []).find(item => item.assignment?.session_id === data.session_id);
        const name = member?.name || data.agent_name || "Agent";
        return { id: data.id, name, avatar: agentAvatar(member || { name }), number: data.linked_issue_number || null,
          title: data.dynamic_title || data.purpose_title || issueTitle(data.linked_issue_number) || data.title || "", state: labelFor(state),
          reason: String(catalog.haltDetails?.[data.id] || "").trim(),
          attempts: data.linked_issue_number ? issueRecord(data.linked_issue_number)?.attempts || 0 : 0,
          onResume: onResume && state !== "interrupted" ? () => onResume(data.id) : null };
      });
  }
  // Built from what this page already holds; nothing is requested for it.
  function panelProps() {
    const busy = new Set((activityModel.read().agents || []).map(agent => agent.session_id));
    const idle = activityModel.read().count === null ? [] : (rosterModel.read().members || []).filter(member =>
      member.enabled !== false && !member.is_pm && !member.assignment && !(member.active_assignments || []).length
      && !busy.has(member.assignment?.session_id)).map(member => ({ id: member.member_id, name: member.name, avatar: agentAvatar(member) }));
    return { failures: [], next: [], ...getIssuePanels(), idle, ended: endedAgents(), onOpenIssue, onOpenIssues, onSelectMember };
  }
  function historyAgents() {
    const works = displayWorks(windowCatalogModel.read().catalog, activityModel.read(), rosterModel.read());
    const plan = scheduleModel?.read(), snapshot = !plan?.error && plan?.snapshot;
    const current = snapshot && snapshot.roster_revision === rosterModel.read().revision;
    return (rosterModel.read().members || []).map(member => {
      const now = works.filter(work => work.member?.member_id === member.member_id || (member.is_pm && work.assignment.is_pm));
      const live = new Set(now.map(work => work.assignment.session_id));
      const past = (member.history || []).filter(item => !live.has(item.session_id))
        .sort((left, right) => (Date.parse(right.started_at) || 0) - (Date.parse(left.started_at) || 0));
      return { id: member.member_id, name: member.name, avatar: agentAvatar(member), pm: Boolean(member.is_pm),
        now: now.map(work => ({ id: work.data.id, issue: issueLabel(work), title: purposeFor(work), state: labelFor(work.state),
          onOpen: () => openWork(targetFor(work)) })),
        past: past.slice(0, HISTORY_LIMIT).map(item => ({ id: item.session_id, number: item.issue_number, title: item.title || (item.issue_number && issueTitle(item.issue_number)) || "",
          result: item.result, at: clockTime(item.ended_at || item.started_at) })),
        more: Math.max(0, past.length - HISTORY_LIMIT),
        next: current ? (snapshot.members.find(item => item.agent_member_id === member.member_id)?.issues || [])
          .map(item => ({ number: item.issue_number, title: issueTitle(item.issue_number) })) : null };
    });
  }
  const splitWorks = () => rows.map(row => entries.get(row.id)?.work).filter(work => work?.ready && !work.assignment.is_pm);
  function chosenSplit() {
    const works = splitWorks(), ids = new Set(works.map(work => work.data.id));
    if (splitIds === null) splitIds = works.slice(0, element.ownerDocument?.defaultView?.matchMedia?.("(max-width: 760px)").matches ? 1 : 2).map(work => work.data.id);
    splitIds = splitIds.filter(id => ids.has(id));
    if (!splitIds.length && works.length) splitIds = [works[0].data.id];
    return splitIds;
  }
  function toggleSplit(id) {
    const chosen = chosenSplit();
    splitNote = "";
    if (chosen.includes(id)) {
      if (chosen.length > 1) splitIds = chosen.filter(item => item !== id);
    } else if (chosen.length >= SPLIT_LIMIT) splitNote = `Up to ${SPLIT_LIMIT} terminals fit side by side. Hide one first.`;
    else splitIds = [...chosen, id];
    updateView(true);
  }
  function splitProps() {
    const chosen = chosenSplit();
    // Chosen order is the order on screen; the chips keep the list's order.
    const works = splitWorks().map(work => ({ work, at: chosen.indexOf(work.data.id) }));
    return { note: splitNote, onToggle: toggleSplit, choices: works.map(({ work, at }) => ({
      id: work.data.id, name: nameFor(work), avatar: avatarFor(work), issue: issueOf(work) ? `#${issueOf(work)}` : "",
      title: `${issueOf(work) ? `#${issueOf(work)} ` : ""}${purposeFor(work)}`, status: work.state, state: labelFor(work.state),
      shown: at >= 0, onOpen: () => openWork(targetFor(work)) })) };
  }
  // Each shown terminal is the agent's own, moved into its pane; it is drawn
  // in one place at a time.
  const inSplit = id => view === "split" && !selected && splitIds?.includes(id);
  function placeSplit(rehost) {
    for (const pane of viewHost.querySelectorAll(".works-split-pane")) {
      const entry = entries.get(pane.dataset.windowId), host = pane.querySelector(".works-split-host");
      if (!entry) continue;
      const moved = entry.terminal.parentElement !== host;
      if (moved) host.append(entry.terminal);
      if ((moved || rehost || entry.revoked) && entry.work.ready && isPresented()) {
        mountTerminal(entry.work.data.id, entry.terminal, { readOnly: entry.work.retained === true, identity: targetFor(entry.work) });
        entry.revoked = false;
      }
    }
  }
  function updateView(rehost = false) {
    nowHost.hidden = view !== "now"; viewHost.hidden = view === "now";
    if (view === "split") {
      const chosen = selected ? [] : chosenSplit();
      let moved = false;
      // Leave a pane before React removes it.
      for (const pane of viewHost.querySelectorAll(".works-split-pane")) {
        const entry = entries.get(pane.dataset.windowId);
        if (entry && !chosen.includes(pane.dataset.windowId) && !(selected && entry.terminal === selected.root)) { park(entry); moved = true; }
      }
      if (selected) return;
      const before = viewHost.querySelectorAll(".works-split-pane").length;
      viewIsland.update({ view, split: splitProps() });
      placeSplit(rehost);
      if (moved || rehost || before !== chosen.length) onLayout();
      return;
    }
    viewIsland.update(view === "history" ? { view, history: historyAgents(), onOpenIssue, onOpenAgents }
      : view === "results" ? { view, results, onReload: loadResults } : { view });
  }
  function setView(next) {
    if (view === next) return;
    if (view === "split") for (const entry of entries.values()) if (splitIds?.includes(entry.work.data.id)) park(entry);
    view = next; splitNote = ""; element.dataset.view = view;
    if (view === "history") onOpenHistory();
    if (view === "results" && !results.loading) loadResults();
    updateOverview(renderedActivity); updateView(true);
    if (view !== "split") onLayout();
  }
  function loadResults() {
    resultsRequest += 1;
    const sent = onLoadResults(resultsRequest);
    results = sent ? { ...results, error: "", loading: true } : { ...results, loading: false, error: "Not connected. Try again when the connection is back." };
    if (view === "results") updateView();
  }
  function applyResults(event) {
    if (event?.request_id !== resultsRequest) return false;
    results = event.error ? { ...results, loading: false, error: event.error } : { rows: event.rows || [], error: "", loading: false };
    if (view === "results") updateView();
    return true;
  }
  function render(rehost) {
    if (disposed) return;
    const header = selected && isPresented() ? full.querySelector(".works-full-header") : null;
    const previousHeader = header?.textContent;
    const lines = previewLines();
    const linesChanged = element.style.getPropertyValue("--works-preview-lines") !== String(lines);
    element.style.setProperty("--works-preview-lines", String(lines));
    const catalog = windowCatalogModel.read().catalog, activity = activityModel.read(), roster = rosterModel.read();
    const works = displayWorks(catalog, activity, roster), ids = new Set(works.map(work => work.data.id));
    if (!ids.has(detailId)) detailId = (works.find(work => work.state === "waiting") ?? works[0])?.data.id ?? null;
    let changed = false;
    for (const [id, entry] of entries) if (!ids.has(id) || !works.some(work => work.data.id === id && sameIdentity(work, entry.work))) {
      releaseEntry(entry, "identity-ended");
      entry.cleanup?.(); entry.cache.remove(); entry.terminal.remove(); entries.delete(id); changed = true;
    }
    const telemetry = getTelemetry() || {}, today = telemetry.today || {};
    const maximum = Math.max(1, ...works.flatMap(work => telemetryFor(work).tokens_per_minute || []).filter(finite));
    rows = works.map(work => {
      if (!entries.has(work.data.id)) { entries.set(work.data.id, createEntry(work)); changed = true; }
      const entry = entries.get(work.data.id);
      return updateEntry(entry, work, maximum);
    });
    works.forEach((work, index) => {
      const issue = issueOf(work), count = issue ? works.filter(item => issueOf(item) === issue).length : 0;
      if (count > 1 && (index === 0 || issueOf(works[index - 1]) !== issue)) rows[index].group = { number: issue, title: issueTitle(issue) || purposeFor(work), count };
    });
    renderedActivity = activity;
    updateOverview(activity);
    if (view !== "now" && view !== "results") updateView(changed || rehost);
    for (const [key, value] of Object.entries({ total: finite(today.input_tokens) && finite(today.output_tokens) ? number(today.input_tokens + today.output_tokens) : "—", input: number(today.input_tokens), cache: number(today.cache_tokens), output: number(today.output_tokens) })) element.querySelector(`[data-metric="today-${key}"]`).textContent = value;
    element.querySelector('[data-metric="today-landed"]').textContent = number(telemetry.landed);
    for (const key of ["today", "fleet"]) {
      const note = element.querySelector(`[data-availability="${key}"]`);
      const status = telemetry.availability?.[key];
      note.dataset.state = status?.state || "no_data";
      note.textContent = status?.detail || "No data: session measurements are not available yet.";
    }
    element.querySelector('[data-metric="fleet-now"]').textContent = number(telemetry.fleet_tokens_per_minute?.at(-1));
    const nextFleet = sparkData(fleetSpark, telemetry.fleet_tokens_per_minute, undefined,
      FLEET_RATE_POINTS, `Fleet tokens per minute, ${FLEET_RATE_WINDOW_MINUTES}-minute average`);
    if (nextFleet !== fleetSpark) {
      drawFleet(document, element.querySelector(".works-fleet svg"), nextFleet);
      fleetSpark = nextFleet;
    }
    element.dataset.catalogVersion = String(catalog.version);
    if (selected) {
      const entry = entries.get(selected.window_id);
      const work = entry && entry.terminal === selected.root && entry.work.assignment.session_id === selected.session_id
        && entry.work.assignment.runtime_incarnation === selected.runtime_incarnation
        && entry.work.hostId === selected.hostId ? entry.work : null;
      if (work) showFull(work, rehost || entry.revoked); else back(false);
    }
    for (const entry of entries.values()) if (linesChanged) {
      entry.cleanup?.(); entry.cleanup = null; entry.previewMounted = false;
    }
    if (isPresented()) for (const entry of entries.values()) {
      if (!entry.work.ready) continue;
      if ((!selected || entry.work.data.id !== selected.window_id) && !inSplit(entry.work.data.id)) park(entry, rehost || !entry.previewMounted);
      if (!entry.previewMounted) {
        entry.cleanup = mountPreview(entry.work.data.id, entry.row.querySelector(".work-tail"), { tailLines: previewLines() });
        entry.previewMounted = true;
      }
    }
    renderedCatalog = catalog; renderedActivity = activity; renderedRoster = roster; syncPreview();
    // A model update can wrap the header while hidden ResizeObservers pause.
    if (changed || rehost || (header && header.textContent !== previousHeader)) onLayout();
    if (awaited && isPresented() && exactWork(awaited)) openWork(awaited);
  }
  function stepWork(delta) {
    if (!exactWork(selected)) return;
    const works = currentWorks(windowCatalogModel.read().catalog, activityModel.read(), rosterModel.read(), projectKey, entries).filter(work => work.ready);
    const index = works.findIndex(work => work.assignment.window_id === selected?.window_id && work.assignment.session_id === selected?.session_id && work.assignment.runtime_incarnation === selected?.runtime_incarnation);
    if (index < 0 || !works.length) return;
    openWork(works[(index + delta + works.length) % works.length].assignment);
  }
  render(false);
  const unsubscribers = [
    windowCatalogModel.subscribe(state => state.catalog, reconcileNativeAuthority),
    activityModel.subscribe(state => state, reconcileNativeAuthority),
    windowCatalogModel.subscribeFrame(state => state.catalog, value => { if (value !== renderedCatalog) render(false); }),
    activityModel.subscribeFrame(state => state, value => { if (value !== renderedActivity) render(false); }),
    rosterModel.subscribeFrame(state => state, value => { if (value !== renderedRoster) render(false); }),
    scheduleModel?.subscribeFrame(state => state, () => { if (view === "history") updateView(); }),
    systemSettingsModel?.subscribeFrame(state => state.worksPreviewLines, () => render(false)),
    workProjectionModel?.subscribeFrame(state => state?.projection?.active_works, () => {
      rows = rows.map(row => ({ ...row, hasBoard: Boolean(boardWork(entries.get(row.id).work)) }));
      updateOverview(renderedActivity);
    }),
  ];
  return { element, prepareWorkspaceReconciliation, applyResults,
    nativeIdentity: (id, root) => { const entry = entries.get(id); return entry?.terminal === root ? targetFor(entry.work) : null; },
    retainsNativeRoot: (id, root, state) => { const entry = entries.get(id); return !!entry && entry.terminal === root && retainedEntry(entry, incomingCatalog(state)); },
    sync: (rehost = true) => render(rehost), openWork, reveal: openWork, showList: () => back(false), setPreviewHost,
    contains: id => !!exactWork(id), isVisible: id => !element.hidden && !!exactWork(id),
    dispose() { if (disposed) return; for (const unsubscribe of unsubscribers) unsubscribe?.(); setPreviewHost(null); overviewIsland.unmount(); viewIsland.unmount(); fullHeader.unmount(); rows = []; for (const entry of entries.values()) { releaseEntry(entry, "unload"); entry.cleanup?.(); } entries.clear(); disposed = true; },
  };
}
