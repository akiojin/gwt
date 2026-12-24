import { surfaceForWindow } from "./surface-rail.js";

const SURFACES = { themes: "Themes", issues: "Issues", works: "Monitor", agents: "Agent history", board: "Board", specs: "Specs", settings: "Settings", environments: "Environments", updates: "gwt updates", notifications: "Notifications", branches: "Branches" };
const PROJECT_SURFACES = ["themes", "issues", "works", "agents", "board", "specs"];
const PRESETS = { issues: "issue", board: "board", settings: "settings" };
// Surfaces the app hosts itself instead of a backend window.
const HOSTED = ["agents", "works", "environments", "themes", "specs", "updates", "notifications", "branches"];

// A client-local layout: move live views, never clone terminals or persist
// geometry. One or two panes share the same host; inactive live views stay
// connected in an inert cache so view lifecycle checks keep their state alive.
export function createSplitSurfaces({
  document, windowCatalogModel, getWindows, getElement, openSurface, onChange, onLayout,
  isAgentLedger = () => false, selectProjectAgents = () => {},
  onAgentsHost = () => {}, onWorksHost = () => {}, onEnvironmentsHost = () => {}, onThemesHost = () => {}, onSpecsHost = () => {}, onUpdatesHost = () => {},
  onNotificationsHost = () => {}, onBranchesHost = () => {},
}) {
  const host = document.getElementById("split-surfaces");
  const button = document.getElementById("split-view-button");
  const area = host.parentElement;
  let opened = false;
  let split = false;
  let active = 0;
  let selections = ["issues", "board"];
  let selectedWindowIds = [null, null];
  let renderedCatalog = null;
  const parking = document.createElement("section");
  parking.className = "surface-cache";
  parking.hidden = true;
  parking.setAttribute("inert", "");
  parking.setAttribute("aria-hidden", "true");
  host.appendChild(parking);
  const requested = new Map();
  const mounted = new Map();
  const panes = ["Left", "Right"].map((label, index) => {
    const pane = document.createElement("section");
    pane.className = "split-pane";
    pane.hidden = index !== active;
    pane.dataset.active = String(index === active);
    pane.setAttribute("aria-label", index === active ? "Main pane" : `${label} pane`);
    pane.innerHTML = `
      <div class="split-pane__header">
        <label>${label}<select aria-label="${label} pane surface"><option value="" disabled hidden>Choose project screen</option></select></label>
        <span class="split-pane__focus" aria-hidden="true">Active pane</span>
      </div>
      <div class="split-pane__body"></div>
      <p class="split-pane__empty" hidden></p>`;
    const select = pane.querySelector("select");
    for (const value of PROJECT_SURFACES) {
      const option = document.createElement("option");
      option.value = value;
      option.disabled = false;
      option.textContent = SURFACES[value];
      select.appendChild(option);
    }
    select.addEventListener("change", () => {
      if (select.value === "agents") selectProjectAgents();
      choose(select.value, index);
    });
    pane.addEventListener("pointerdown", () => focusPane(index));
    pane.addEventListener("focusin", () => focusPane(index));
    host.appendChild(pane);
    return pane;
  });
  host.hidden = false;
  host.dataset.split = "false";
  area.classList.add("has-surface-layout");

  function park(element) {
    parking.appendChild(element);
  }

  function focusPane(index) {
    if (!split && index !== active) return;
    const changed = active !== index;
    active = index;
    for (const [i, pane] of panes.entries()) pane.dataset.active = String(i === active);
    if (changed && selections.every(surface => HOSTED.includes(surface))) sync();
    onChange(selections[active]);
  }

  function settleRequested(windows) {
    for (const [surface, existingIds] of requested) {
      if (windows.some(data => matchesSurface(data, surface) && !existingIds.has(data.id))) {
        requested.delete(surface);
      }
    }
  }

  function sync() {
    const catalog = windowCatalogModel.read().catalog;
    renderedCatalog = catalog;
    const windows = getWindows(catalog);
    host.dataset.catalogVersion = String(catalog.version);
    settleRequested(windows);
    if (!opened) return;
    for (const [index, id] of selectedWindowIds.entries()) {
      if (!id) continue;
      const data = windows.find(data => data.id === id);
      if (!data) selectedWindowIds[index] = null;
      else if (surfaceForWindow(data)) selections[index] = surfaceForWindow(data);
    }
    const pm = selections[active] === "pm";
    if (pm) split = false;
    if (pm && !selectedWindowIds[active]) {
      selectedWindowIds[active] = windows.find(data => data.is_pm)?.id || null;
    }
    const visiblePanes = panes.map((pane, index) => ({ pane, index }))
      .filter(({ index }) => split || index === active);
    host.hidden = false;
    host.dataset.split = String(split);
    area.classList.add("has-surface-layout");
    area.classList.toggle("is-split", split);
    button.setAttribute("aria-pressed", String(split));
    button.disabled = pm;
    button.textContent = split ? "Close split" : "Split view";
    button.title = pm ? "PM is shown in a single pane" : split ? "Keep the active surface in a single pane" : "Show two surfaces side by side";
    for (const [index, pane] of panes.entries()) {
      pane.hidden = !split && index !== active;
      pane.setAttribute("aria-label", split ? `${index === 0 ? "Left" : "Right"} pane` : "Main pane");
    }
    const desired = new Map();
    const assigned = new Map();
    // Reserve each existing pane's live view before allocating a second view.
    for (const { index, pane } of visiblePanes) {
      const data = windows.find(data => matchesSurface(data, selections[index], index) &&
        getElement(data.id)?.parentElement === pane.querySelector(".split-pane__body"));
      if (data) { assigned.set(index, data); desired.set(data.id, { element: getElement(data.id), index }); }
    }
    for (const { index, pane } of visiblePanes) {
      const surface = selections[index];
      pane.dataset.surface = surface;
      // A shared screen opened elsewhere has no project selection.
      const picker = pane.querySelector(".split-pane__header select");
      const local = PROJECT_SURFACES.includes(surface) && !(surface === "agents" && isAgentLedger()) ? surface : "";
      for (const option of picker.options) option.selected = option.value === local;
      if (HOSTED.includes(surface)) {
        pane.querySelector(".split-pane__empty").hidden = true;
        continue;
      }
      const data = assigned.get(index) || windows.find(data => matchesSurface(data, surface, index) && !desired.has(data.id));
      const empty = pane.querySelector(".split-pane__empty");
      empty.hidden = Boolean(data);
      empty.textContent = surface === "pm" ? "PM is not running. Open PM from App tools." : `Opening ${SURFACES[surface]}…`;
      if (!data && surface !== "pm" && !requested.has(surface)) {
        requested.set(surface, new Set(windows.filter(data => matchesSurface(data, surface)).map(data => data.id)));
        openSurface(surface);
      }
      if (data) {
        const element = getElement(data.id);
        if (element) {
          desired.set(data.id, { element, index });
          selectedWindowIds[index] = data.id;
        }
      }
    }
    for (const [surface, onHost] of [["agents", onAgentsHost], ["works", onWorksHost], ["environments", onEnvironmentsHost], ["themes", onThemesHost], ["specs", onSpecsHost], ["updates", onUpdatesHost], ["notifications", onNotificationsHost], ["branches", onBranchesHost]]) {
      const surfacePanes = visiblePanes.filter(({ index }) => selections[index] === surface).map(({ pane }) => pane);
      const livePane = selections[active] === surface ? panes[active] : surfacePanes[0];
      const previewPane = surfacePanes.find(pane => pane !== livePane);
      onHost(livePane?.querySelector(".split-pane__body") || null,
        previewPane?.querySelector(".split-pane__body") || null);
    }
    const changed = [];
    for (const [id, element] of mounted) {
      if (desired.has(id)) continue;
      // A backend removal may already have detached this view.
      if (element.parentElement) park(element);
      mounted.delete(id);
      changed.push(id);
    }
    for (const [id, { element, index }] of desired) {
      const body = panes[index].querySelector(".split-pane__body");
      if (element.parentElement !== body) {
        body.appendChild(element);
        changed.push(id);
      }
      element.hidden = false;
      mounted.set(id, element);
    }
    focusPane(active);
    if (changed.length) onLayout(changed);
  }

  function matchesSurface(data, surface, index) {
    const selectedId = selectedWindowIds[index];
    if (selectedId) return data.id === selectedId && surfaceForWindow(data) === surface;
    if (surface === "pm") return false;
    return data.preset === PRESETS[surface] && surfaceForWindow(data) !== "pm";
  }

  function choose(surface, index = active) {
    if (!opened || !SURFACES[surface] || (!split && index !== active)) return false;
    selectedWindowIds[index] = null;
    selections[index] = surface;
    active = index;
    sync();
    return true;
  }

  function open(surface = "issues") {
    if (opened && selections[active] === "pm") return;
    if (opened && split) return;
    if (!opened) {
      selections = [SURFACES[surface] ? surface : "issues", surface === "board" ? "issues" : "board"];
      active = 0;
    } else if (!panes[1 - active].dataset.surface) {
      selections[1 - active] = selections[active] === "board" ? "issues" : "board";
    }
    opened = true;
    split = true;
    sync();
  }

  function show(surface) {
    if (!SURFACES[surface]) return false;
    if (opened) return choose(surface);
    selections = [surface, surface === "board" ? "issues" : "board"];
    active = 0;
    opened = true;
    split = false;
    sync();
    return true;
  }

  function showWindow(id) {
    const windows = getWindows(windowCatalogModel.read().catalog);
    const data = windows.find(data => data.id === id);
    const surface = surfaceForWindow(data);
    if (!surface) return false;
    const existingPane = mounted.get(id)?.closest(".split-pane");
    if (existingPane) active = panes.indexOf(existingPane);
    selectedWindowIds[active] = HOSTED.includes(surface) ? null : id;
    selections[active] = surface;
    opened = true;
    if (surface === "pm") split = false;
    sync();
    return true;
  }

  function collapse() {
    if (!opened || !split) return;
    split = false;
    sync();
    onLayout([...mounted.keys()]);
  }

  function close() {
    const ids = [...mounted.keys()];
    for (const [id, element] of mounted) {
      if (element.parentElement) park(element);
    }
    mounted.clear();
    opened = false;
    split = false;
    selectedWindowIds = [null, null];
    selections = ["issues", "board"];
    active = 0;
    requested.clear();
    onAgentsHost(null, null);
    onWorksHost(null, null);
    onEnvironmentsHost(null, null);
    onThemesHost(null, null);
    onSpecsHost(null, null);
    onUpdatesHost(null, null);
    onNotificationsHost(null, null);
    onBranchesHost(null, null);
    host.hidden = false;
    host.dataset.split = "false";
    area.classList.remove("is-split");
    for (const [index, pane] of panes.entries()) {
      pane.hidden = index !== active;
      pane.dataset.active = String(index === active);
      delete pane.dataset.surface;
      pane.setAttribute("aria-label", index === active ? "Main pane" : "Right pane");
      pane.querySelector(".split-pane__empty").hidden = true;
    }
    button.setAttribute("aria-pressed", "false");
    button.disabled = false;
    button.textContent = "Split view";
    button.title = "Show two surfaces side by side";
    onLayout(ids);
    onChange(null);
  }

  // Launch completion must consume intermediate catalogs even when their DOM
  // presentation is superseded before the next frame.
  const unsubscribeRequests = windowCatalogModel.subscribe(state => state.catalog,
    catalog => settleRequested(getWindows(catalog)));
  const unsubscribe = windowCatalogModel.subscribeFrame(state => state.catalog, () => {
    if (windowCatalogModel.read().catalog !== renderedCatalog) sync();
  });
  return {
    dispose() { unsubscribeRequests(); unsubscribe(); },
    open, show, showWindow, close, collapse, sync, park, select: choose,
    isOpen: () => opened && split,
    get hasLayout() { return true; },
    activeSurface: () => opened ? selections[active] : null,
    activeWindowId: () => opened ? selectedWindowIds[active] : null,
    containsWindow: (id) => mounted.has(id),
    focusSurface(surface) {
      const index = selections[active] === surface ? active : split ? selections.indexOf(surface) : -1;
      if (opened && index >= 0) focusPane(index);
    },
    focusWindow(id) {
      const pane = mounted.get(id)?.closest(".split-pane");
      if (!pane) return false;
      focusPane(panes.indexOf(pane));
      return true;
    },
  };
}
