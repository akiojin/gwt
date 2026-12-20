import { FLEET_RATE_POINTS, FLEET_RATE_WINDOW_MINUTES } from "./agent-activity-model.js";

const finite = value => typeof value === "number" && Number.isFinite(value);
const number = value => finite(value) ? new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 }).format(value) : "—";
const seconds = value => finite(value) ? `${Math.floor(value / 3600)}h ${Math.floor(value % 3600 / 60)}m` : "—";
const stateFor = status => ({ running: "running", starting: "running", waiting: "waiting", idle: "idle", ready: "idle", stopped: "stopped", exited: "stopped", error: "error", interrupted: "interrupted" })[status] || "unknown";
const labelFor = state => state.charAt(0).toUpperCase() + state.slice(1);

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
  return works.sort((a, b) => Number(!!b.assignment.is_pm) - Number(!!a.assignment.is_pm) || order(a) - order(b));
}

const sparkStates = new WeakMap();
function drawSpark(document, svg, input, maximum, minutes = 30, label = "Tokens per minute") {
  const values = Array.from({ length: minutes }, (_, index) => finite(input?.[index]) ? Math.max(0, input[index]) : null);
  const known = values.filter(finite);
  const max = Math.max(1, maximum || 0, ...known);
  const previous = sparkStates.get(svg);
  if (previous?.maximum === max && previous.values.every((value, index) => value === values[index])) return;
  svg.replaceChildren();
  svg.setAttribute("viewBox", "0 0 300 56");
  svg.setAttribute("preserveAspectRatio", "none");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", `${label}, last ${minutes} minutes: ${known.length} measured minutes, ${minutes - known.length} unavailable`);
  svg.dataset.knownCount = String(known.length);
  let points = [];
  const append = () => {
    if (!points.length) return;
    const line = document.createElementNS("http://www.w3.org/2000/svg", "polyline");
    line.setAttribute("points", points.join(" "));
    line.setAttribute("class", "works-spark-line");
    svg.append(line); points = [];
  };
  values.forEach((value, index) => {
    if (value === null) { append(); return; }
    const x = (index * 300 / (minutes - 1)).toFixed(1), y = (53 - value * 49 / max).toFixed(1);
    points.push(`${x},${y}`);
    const dot = document.createElementNS("http://www.w3.org/2000/svg", "circle");
    dot.setAttribute("cx", x);
    dot.setAttribute("cy", y); dot.setAttribute("r", "1.5");
    svg.append(dot);
  });
  append();
  sparkStates.set(svg, { values, maximum: max });
}

const summaryCells = [["running", "Running"], ["block", "Blocked"], ["idle", "Idle"], ["error", "Agent errors"]];

export function createWorksSurface({ projectKey, document, windowCatalogModel, activityModel, rosterModel, windowDisplayTitle, systemSettingsModel,
  summaryModel, workProjectionModel, onOpenBoard, mountTerminal, mountPreview, onRevokeTerminal = () => {}, onReleaseTerminal = () => {}, onLayout = () => {}, onFocus = () => {}, onSelectMember = () => {}, onSelectReview = () => {}, onSelectPm = () => {}, getTelemetry = () => null }) {
  const element = document.createElement("section");
  element.className = "works-surface"; element.setAttribute("aria-label", "Works");
  element.innerHTML = `<div class="works-overview"><header class="works-heading"><h2>Works</h2><div class="works-counts" role="group" aria-label="Agent status">
    ${summaryCells.map(([key, label]) => `<span class="work-count-card"><span class="work-count-label">${label}</span> <b data-count="${key}">—</b></span>`).join("")}</div></header>
    <div class="works-today">Today · Tokens <b data-metric="today-total">—</b> · Input <b data-metric="today-input">—</b> · Cache <b data-metric="today-cache">—</b> · Output <b data-metric="today-output">—</b> · Landed PRs <b data-metric="today-landed">—</b>
      <small class="works-availability" data-availability="today"></small></div>
    <div class="works-fleet"><div>Fleet tokens/min <b data-metric="fleet-now">—</b><small>${FLEET_RATE_WINDOW_MINUTES}-minute average · Last ${FLEET_RATE_POINTS} completed minutes</small></div><svg></svg><small class="works-availability" data-availability="fleet"></small></div>
    <div class="works-list" role="list" aria-label="Current agent works"></div><p class="works-empty">No local agents are active.</p></div>
    <section class="works-full" aria-label="Work terminal" hidden><header class="works-full-header"><button type="button" data-action="back">← Back to Works</button>
      <span class="works-full-name"></span><span class="works-full-meta"></span><span class="works-full-usage"></span>
      <button type="button" data-action="previous" aria-label="Previous work">↑</button><button type="button" data-action="next" aria-label="Next work">↓</button></header><div class="works-terminal-host"></div></section>`;
  const overview = element.querySelector(".works-overview"), list = element.querySelector(".works-list"), full = element.querySelector(".works-full");
  const entries = new Map();
  let selected = null, previewElement = null, previewEntries = [], disposed = false;
  let renderedCatalog, renderedActivity, renderedRoster;
  const previewLines = () => systemSettingsModel?.read().worksPreviewLines ?? 3;
  const isPresented = () => element.isConnected && !element.hidden;
  const nameFor = work => work.member?.name || work.data.agent_name || (work.assignment.is_pm ? "Project Manager" : "Agent");
  const purposeFor = work => work.assignment.current_task || work.data.dynamic_title || work.data.purpose_title || (work.assignment.is_pm ? "Project Manager" : work.data.title) || "—";
  const providerFor = work => work.member?.provider || work.data.agent_id || work.data.preset || "—";
  const telemetryFor = work => getTelemetry()?.by_window?.[work.data.id] || {};
  function setName(host, work) {
    const memberId = work.member?.member_id || "";
    const pm = !work.retained && work.ready && work.data.is_pm && work.assignment.is_pm;
    const review = !memberId && !work.retained && !work.assignment.is_pm && work.assignment.review_dispatch;
    const linked = memberId || review || pm;
    const identity = pm || review ? JSON.stringify([pm ? "pm" : "review", work.projectKey, work.hostId,
      work.assignment.window_id, work.assignment.session_id, work.assignment.runtime_incarnation]) : "";
    let name = host.firstElementChild;
    if (!name || name.dataset.memberId !== memberId || name.dataset.identity !== identity) {
      host.replaceChildren();
      name = document.createElement(linked ? "button" : "span");
      name.dataset.memberId = memberId;
      name.dataset.identity = identity;
      name.className = memberId || review ? "work-member work-name" : "work-name";
      if (linked) {
        name.type = "button";
        const target = targetFor(work);
        name.addEventListener("click", event => {
          event.stopPropagation();
          if (memberId) return onSelectMember(memberId);
          const current = exactWork(target);
          if (!finite(activityModel.read().count) || !current || current.retained || current.projectKey !== target.projectKey) return;
          if (pm && current.assignment.is_pm && current.data.is_pm) onSelectPm(target);
          if (review && current.assignment.review_dispatch && !current.assignment.is_pm) onSelectReview(target);
        });
      }
      host.append(name);
    }
    name.textContent = nameFor(work);
    if (linked) name.setAttribute("aria-label", `View ${nameFor(work)} in Agents`);
    let badge = host.querySelector(".window-role-badge");
    if (work.assignment.is_pm && !badge) {
      badge = document.createElement("span"); badge.className = "window-role-badge"; badge.textContent = "PM";
      host.append(badge);
    } else if (!work.assignment.is_pm) badge?.remove();
  }
  const targetFor = work => ({ ...work.assignment, projectKey: work.projectKey, hostId: work.hostId });
  function park(entry, rehost = false) {
    const moved = entry.terminal.parentElement !== entry.cache;
    if (moved) entry.cache.append(entry.terminal);
    if (exactWork(targetFor(entry.work)) && isPresented() && (moved || rehost)) mountTerminal(entry.work.data.id, entry.terminal, { readOnly: true, identity: targetFor(entry.work) });
  }
  function back(restore = true) {
    const previous = selected; selected = null; full.hidden = true; overview.hidden = false;
    for (const entry of entries.values()) park(entry);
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
    const entry = entries.get(work.data.id);
    for (const other of entries.values()) if (other !== entry) park(other);
    const host = full.querySelector(".works-terminal-host");
    if (entry.terminal.parentElement !== host) host.append(entry.terminal);
    setName(full.querySelector(".works-full-name"), work);
    const t = telemetryFor(work);
    const available = work.ready && work.data.session_id && ["running", "waiting", "idle"].includes(work.state);
    full.querySelector(".works-full-meta").textContent = `${work.assignment.is_pm ? "PM" : work.assignment.issue_number ? `#${work.assignment.issue_number}` : "—"} · ${purposeFor(work)} · ${labelFor(work.state)} · ${seconds(t.elapsed_seconds)} · ${providerFor(work)} / ${work.member?.model || t.model || "—"} · ${available ? "Interactive" : "Input unavailable"}`;
    full.querySelector(".works-full-usage").textContent = `${number(t.input_tokens)} input / ${number(t.cache_tokens)} cache / ${number(t.output_tokens)} output · Context ${finite(t.context_remaining_percent) ? `${t.context_remaining_percent}%` : "—"}`;
    // Attachment progress may remain after another surface moves the native xterm.
    if ((rehost || !entry.terminal.querySelector(".xterm")) && work.ready && isPresented()) { mountTerminal(work.data.id, entry.terminal, { readOnly: work.retained === true, identity: targetFor(work) }); entry.revoked = false; }
  }
  function openWork(target) {
    if (disposed) return false;
    render(false);
    const work = exactWork(target);
    if (!work) return false;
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
  function createEntry(work) {
    const row = document.createElement("article"); row.className = "work-row"; row.setAttribute("role", "listitem"); row.tabIndex = 0;
    row.dataset.windowId = work.data.id;
    row.innerHTML = `<div class="work-stripe" aria-hidden="true"></div><div class="work-body"><div class="work-who"><div class="work-name-host"></div><span class="work-purpose"></span><span class="work-identity"></span><button type="button" class="work-open">Open terminal</button><button type="button" class="work-board" hidden>Board</button></div>
      <div class="work-tail"></div><div class="work-side"><svg class="work-spark"></svg><small>Tokens/min · Last 30 minutes</small><span class="work-state"></span><span class="work-elapsed"></span><span class="work-model"></span><span class="work-warnings"></span></div>
      <div class="work-stats"><span>Input <b data-stat="input"></b> · Cache <b data-stat="cache"></b> · Output <b data-stat="output"></b></span><span>Context remaining <b data-stat="context"></b></span><span>Branch <b data-stat="branch"></b> · Ahead of develop <b data-stat="ahead"></b></span><span>Verification <b data-stat="verification"></b></span><span>Last action <b data-stat="last"></b></span></div></div>`;
    const cache = document.createElement("div"); cache.className = "work-runtime-cache"; cache.setAttribute("inert", ""); cache.setAttribute("aria-hidden", "true");
    const terminal = document.createElement("div"); terminal.className = "works-terminal terminal-root";
    cache.dataset.windowId = work.data.id;
    cache.append(terminal); element.append(cache);
    terminal.dataset.windowId = work.data.id;
    terminal.addEventListener("focusin", () => onFocus(work.data.id));
    terminal.addEventListener("pointerdown", () => onFocus(work.data.id));
    row.addEventListener("click", event => { if (!event.target.closest("button, a, .work-tail")) openWork(targetFor(entries.get(work.data.id).work)); });
    row.addEventListener("keydown", event => {
      if (event.target !== row || !["Enter", " "].includes(event.key)) return;
      event.preventDefault(); openWork(targetFor(entries.get(work.data.id).work));
    });
    row.querySelector(".work-board").addEventListener("click", () => {
      openBoard(exactWork(targetFor(work)));
    });
    row.querySelector(".work-open").addEventListener("click", () => openWork(targetFor(entries.get(work.data.id).work)));
    list.append(row);
    return { row, terminal, cache, work, cleanup: null, previewMounted: false };
  }
  function updateEntry(entry, work, max) {
    entry.work = work;
    const row = entry.row, t = telemetryFor(work);
    row.setAttribute("aria-disabled", String(!work.ready));
    row.querySelector(".work-open").disabled = !work.ready;
    row.querySelector(".work-open").textContent = work.ready ? "Open terminal" : "Syncing terminal…";
    row.querySelector(".work-board").hidden = !boardWork(work);
    row.dataset.state = work.state;
    row.setAttribute("aria-label", `${nameFor(work)} · ${purposeFor(work)} · ${labelFor(work.state)}. Open terminal`);
    setName(row.querySelector(".work-name-host"), work);
    row.querySelector(".work-purpose").textContent = purposeFor(work);
    row.querySelector(".work-purpose").title = windowDisplayTitle(work.data);
    row.querySelector(".work-identity").textContent = `${work.assignment.is_pm ? "PM" : work.assignment.issue_number ? `#${work.assignment.issue_number}` : "—"} · ${providerFor(work)}`;
    const report = work.ready && !work.retained && !work.catalogConflict && work.assignment.next_trigger
      ? work.assignment : null;
    for (const [key, label, value] of [["next", "Next", report?.next_trigger], ["action", "User action", report && (report.user_action ?? "None")]]) {
      let field = row.querySelector(`[data-stat="${key}"]`);
      if (!work.assignment.is_pm) {
        field?.parentElement.remove();
        continue;
      }
      if (!field) {
        const item = document.createElement("span");
        field = document.createElement("b");
        field.dataset.stat = key;
        item.append(label + " ", field);
        row.querySelector(".work-stats").append(item);
      }
      field.textContent = value ?? "—";
    }
    row.querySelector(".work-state").textContent = labelFor(work.state);
    row.querySelector(".work-elapsed").textContent = seconds(t.elapsed_seconds);
    row.querySelector(".work-model").textContent = work.member?.model || t.model || "—";
    row.querySelector(".work-warnings").textContent = `Warnings ${number(t.warning_count)}`;
    for (const [key, value] of Object.entries({ input: number(t.input_tokens), cache: number(t.cache_tokens), output: number(t.output_tokens), context: finite(t.context_remaining_percent) ? `${t.context_remaining_percent}%` : "—", branch: t.branch || "—", ahead: number(t.ahead_of_develop), verification: t.verification || "—", last: t.last_action || "—" })) row.querySelector(`[data-stat="${key}"]`).textContent = value;
    drawSpark(document, row.querySelector("svg"), t.tokens_per_minute, max);
  }
  function syncPreview() {
    if (!previewElement) return;
    previewElement.style.setProperty("--works-preview-lines", String(previewLines()));
    const previous = previewEntries; previewEntries = [];
    const contents = document.createDocumentFragment();
    const retainOutput = (work, container, options) => {
      const key = JSON.stringify([work.projectKey ?? "", work.hostId ?? "", work.assignment.window_id,
        work.assignment.session_id, work.assignment.runtime_incarnation, selected ? "full" : "list", options?.tailLines ?? null]);
      // An unavailable terminal returns a no-op mount; retry it when its
      // actual output container becomes available, even for the same identity.
      const entry = previous.find(entry => entry.key === key && entry.container.firstElementChild)
        || (exactWork(targetFor(work)) ? { key, container, cleanup: mountPreview(work.assignment.window_id, container, options) } : { key, container });
      previewEntries.push(entry);
      return entry.container;
    };
    const note = document.createElement("p"); note.className = "surface-readonly-note"; note.textContent = "Read-only preview · Select this pane to interact"; contents.append(note);
    if (selected) {
      const work = displayedWork(selected);
      if (work) {
        const heading = full.querySelector(".works-full-header").cloneNode(true);
        for (const button of heading.querySelectorAll("button")) { button.disabled = true; button.tabIndex = -1; }
        const output = document.createElement("div"); output.className = "works-preview-output";
        contents.append(heading, retainOutput(work, output));
      }
    } else {
      const clone = overview.cloneNode(true);
      for (const cache of clone.querySelectorAll(".work-runtime-cache")) cache.remove();
      for (const button of clone.querySelectorAll("button")) { button.disabled = true; button.tabIndex = -1; }
      for (const row of clone.querySelectorAll(".work-row")) {
        row.tabIndex = -1; const tail = row.querySelector(".work-tail"); tail.replaceChildren();
        const previousWork = entries.get(row.dataset.windowId)?.work;
        const work = previousWork && displayedWork(targetFor(previousWork));
        if (!work) continue;
        tail.replaceWith(retainOutput(work, tail, { tailLines: previewLines() }));
      }
      contents.append(clone);
    }
    previewElement.replaceChildren(contents);
    for (const entry of previous) if (!previewEntries.includes(entry)) entry.cleanup?.();
    previewElement.dataset.catalogVersion = element.dataset.catalogVersion;
  }
  function setPreviewHost(host) {
    if (previewElement?.parentElement === host) return;
    for (const entry of previewEntries) entry.cleanup?.(); previewEntries = [];
    previewElement?.remove(); previewElement = null;
    if (!host || disposed) return;
    previewElement = document.createElement("section"); previewElement.className = "works-surface works-surface--preview";
    previewElement.setAttribute("aria-label", "Works read-only preview"); host.append(previewElement); syncPreview();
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
  // SPEC #5016 AC-HS1: the heading renders the server aggregate summary that
  // the tab title and status strip read; the listed rows never recount it.
  function renderSummary() {
    const summary = summaryModel?.read();
    for (const [key] of summaryCells) element.querySelector(`[data-count="${key}"]`).textContent = summary ? String(summary[key]) : "—";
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
    let changed = false;
    for (const [id, entry] of entries) if (!ids.has(id) || !works.some(work => work.data.id === id && sameIdentity(work, entry.work))) {
      releaseEntry(entry, "identity-ended");
      entry.cleanup?.(); entry.row.remove(); entry.cache.remove(); entry.terminal.remove(); entries.delete(id); changed = true;
    }
    const telemetry = getTelemetry() || {}, today = telemetry.today || {};
    const maximum = Math.max(1, ...works.flatMap(work => telemetryFor(work).tokens_per_minute || []).filter(finite));
    works.forEach((work, index) => {
      if (!entries.has(work.data.id)) { entries.set(work.data.id, createEntry(work)); changed = true; }
      const entry = entries.get(work.data.id);
      updateEntry(entry, work, maximum);
      if (list.children[index] !== entry.row) list.insertBefore(entry.row, list.children[index] || null);
    });
    renderSummary();
    for (const [key, value] of Object.entries({ total: finite(today.input_tokens) && finite(today.output_tokens) ? number(today.input_tokens + today.output_tokens) : "—", input: number(today.input_tokens), cache: number(today.cache_tokens), output: number(today.output_tokens) })) element.querySelector(`[data-metric="today-${key}"]`).textContent = value;
    element.querySelector('[data-metric="today-landed"]').textContent = number(telemetry.landed);
    for (const key of ["today", "fleet"]) {
      const note = element.querySelector(`[data-availability="${key}"]`);
      const status = telemetry.availability?.[key];
      note.dataset.state = status?.state || "no_data";
      note.textContent = status?.detail || "No data: session measurements are not available yet.";
    }
    element.querySelector('[data-metric="fleet-now"]').textContent = number(telemetry.fleet_tokens_per_minute?.at(-1));
    drawSpark(document, element.querySelector(".works-fleet svg"), telemetry.fleet_tokens_per_minute, undefined,
      FLEET_RATE_POINTS, `Fleet tokens per minute, ${FLEET_RATE_WINDOW_MINUTES}-minute average`);
    element.querySelector(".works-empty").textContent = activity.count === null ? "Local agent activity is unavailable." : "No local agents are active.";
    element.querySelector(".works-empty").hidden = works.length > 0;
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
      if (!selected || entry.work.data.id !== selected.window_id) park(entry, rehost || !entry.previewMounted);
      if (!entry.previewMounted) {
        entry.cleanup = mountPreview(entry.work.data.id, entry.row.querySelector(".work-tail"), { tailLines: previewLines() });
        entry.previewMounted = true;
      }
    }
    renderedCatalog = catalog; renderedActivity = activity; renderedRoster = roster; syncPreview();
    // A model update can wrap the header while hidden ResizeObservers pause.
    if (changed || rehost || (header && header.textContent !== previousHeader)) onLayout();
  }
  element.querySelector('[data-action="back"]').addEventListener("click", () => back());
  for (const [action, delta] of [["previous", -1], ["next", 1]]) element.querySelector(`[data-action="${action}"]`).addEventListener("click", () => {
    if (!exactWork(selected)) return;
    const works = currentWorks(windowCatalogModel.read().catalog, activityModel.read(), rosterModel.read(), projectKey, entries).filter(work => work.ready);
    const index = works.findIndex(work => work.assignment.window_id === selected?.window_id && work.assignment.session_id === selected?.session_id && work.assignment.runtime_incarnation === selected?.runtime_incarnation);
    if (index < 0 || !works.length) return;
    openWork(works[(index + delta + works.length) % works.length].assignment);
  });
  render(false);
  const unsubscribers = [
    windowCatalogModel.subscribe(state => state.catalog, reconcileNativeAuthority),
    activityModel.subscribe(state => state, reconcileNativeAuthority),
    windowCatalogModel.subscribeFrame(state => state.catalog, value => { if (value !== renderedCatalog) render(false); }),
    activityModel.subscribeFrame(state => state, value => { if (value !== renderedActivity) render(false); }),
    rosterModel.subscribeFrame(state => state, value => { if (value !== renderedRoster) render(false); }),
    systemSettingsModel?.subscribeFrame(state => state.worksPreviewLines, () => render(false)),
    summaryModel?.subscribeFrame(state => state, () => { if (!disposed) renderSummary(); }),
    workProjectionModel?.subscribeFrame(state => state?.projection?.active_works, () => {
      for (const { row, work } of entries.values()) row.querySelector(".work-board").hidden = !boardWork(work);
    }),
    // SPEC #5016 AC-HS1: the BLOCK reasons are the derived summary's stuck value.
    summaryModel?.subscribeFrame(state => state?.stuck ?? "", summary => {
      element.querySelector('[data-count="block"]').parentElement.title = summary;
    }),
  ];
  return { element, prepareWorkspaceReconciliation,
    nativeIdentity: (id, root) => { const entry = entries.get(id); return entry?.terminal === root ? targetFor(entry.work) : null; },
    retainsNativeRoot: (id, root, state) => { const entry = entries.get(id); return !!entry && entry.terminal === root && retainedEntry(entry, incomingCatalog(state)); },
    sync: (rehost = true) => render(rehost), openWork, reveal: openWork, showList: () => back(false), setPreviewHost,
    contains: id => !!exactWork(id), isVisible: id => !element.hidden && !!exactWork(id),
    dispose() { if (disposed) return; for (const unsubscribe of unsubscribers) unsubscribe?.(); setPreviewHost(null); for (const entry of entries.values()) { releaseEntry(entry, "unload"); entry.cleanup?.(); } entries.clear(); disposed = true; },
  };
}
