import { surfaceForWindow } from "./surface-rail.js";

const SURFACES = { chat: "PM", needs: "Needs you", themes: "Themes", task: "Task", issues: "Issues", agent: "Agent", agents: "Agent history", specs: "Specs", settings: "Settings", environments: "Environments", branches: "Branches", updates: "gwt updates", notifications: "Notifications" };
const PRESETS = { issues: "issue", settings: "settings" };
// Surfaces the app hosts itself instead of a backend window.
const HOSTED = ["chat", "needs", "task", "agents", "environments", "themes", "specs", "branches", "updates", "notifications"];

// A client-local layout: one pane shows one surface (#7007 dropped the second
// pane). It moves live views, never clones terminals or persists geometry;
// inactive live views stay connected in an inert cache so view lifecycle
// checks keep their state alive.
export function createSplitSurfaces({
  document, windowCatalogModel, getWindows, getElement, openSurface, onChange, onLayout, sendKey = () => {},
  onAgentsHost = () => {}, onEnvironmentsHost = () => {}, onThemesHost = () => {}, onSpecsHost = () => {}, onUpdatesHost = () => {},
  onBranchesHost = () => {}, onNotificationsHost = () => {}, onChatHost = () => {}, onTaskHost = () => {}, onKeysHost = () => {},
}) {
  const host = document.getElementById("split-surfaces");
  const hosts = { chat: host => onChatHost("chat", host), needs: host => onChatHost("needs", host), task: onTaskHost, agents: onAgentsHost, environments: onEnvironmentsHost, themes: onThemesHost, specs: onSpecsHost, branches: onBranchesHost, updates: onUpdatesHost, notifications: onNotificationsHost };
  let active = null;
  let activeWindowId = null;
  let renderedCatalog = null;
  const parking = document.createElement("section");
  parking.className = "surface-cache";
  parking.hidden = true;
  parking.setAttribute("inert", "");
  parking.setAttribute("aria-hidden", "true");
  const requested = new Map();
  let mounted = null;
  const pane = document.createElement("section");
  pane.className = "split-pane";
  pane.setAttribute("aria-label", "Main pane");
  pane.innerHTML = `
    <div class="split-pane__body"></div>
    <div class="split-pane__keys" role="group" aria-label="Keys"></div>
    <p class="split-pane__empty" hidden></p>`;
  const body = pane.querySelector(".split-pane__body");
  const empty = pane.querySelector(".split-pane__empty");
  const changed = () => { if (active) onChange(active); };
  pane.addEventListener("pointerdown", changed);
  pane.addEventListener("focusin", changed);
  // Shown under a window's terminal while it is typed into by touch.
  onKeysHost(pane.querySelector(".split-pane__keys"), data => { if (mounted) sendKey(mounted.id, data); });
  host.append(parking, pane);
  host.hidden = false;
  host.parentElement.classList.add("has-surface-layout");

  function park(element) {
    parking.appendChild(element);
  }

  function settleRequested(windows) {
    for (const [surface, existingIds] of requested) {
      if (windows.some(data => matchesSurface(data, surface) && !existingIds.has(data.id))) {
        requested.delete(surface);
      }
    }
  }

  function matchesSurface(data, surface) {
    if (surface === "pm") return false;
    return data.preset === PRESETS[surface] && surfaceForWindow(data) !== "pm";
  }

  function selectedWindow(windows) {
    if (HOSTED.includes(active)) return null;
    if (activeWindowId) return windows.find(data => data.id === activeWindowId && surfaceForWindow(data) === active);
    // The view on screen stays while another of its kind arrives.
    const matching = windows.filter(data => matchesSurface(data, active));
    return matching.find(data => data.id === mounted?.id) || matching[0];
  }

  function sync() {
    const catalog = windowCatalogModel.read().catalog;
    renderedCatalog = catalog;
    const windows = getWindows(catalog);
    host.dataset.catalogVersion = String(catalog.version);
    settleRequested(windows);
    if (!active) return;
    if (activeWindowId) {
      const data = windows.find(data => data.id === activeWindowId);
      if (!data) activeWindowId = null;
      else if (surfaceForWindow(data)) active = surfaceForWindow(data);
    }
    if (active === "pm" && !activeWindowId) activeWindowId = windows.find(data => data.is_pm)?.id || null;
    pane.dataset.surface = active;
    const data = selectedWindow(windows);
    empty.hidden = HOSTED.includes(active) || Boolean(data);
    empty.textContent = active === "pm" ? "PM is not running. Open PM from App tools." : `Opening ${SURFACES[active]}…`;
    if (!empty.hidden && active !== "pm" && !requested.has(active)) {
      requested.set(active, new Set(windows.filter(data => matchesSurface(data, active)).map(data => data.id)));
      openSurface(active);
    }
    // The surface that leaves gives its place back before the next one takes it.
    for (const [surface, onHost] of Object.entries(hosts)) if (surface !== active) onHost(null);
    hosts[active]?.(body);
    const element = data && getElement(data.id);
    if (element) activeWindowId = data.id;
    const moved = [];
    if (mounted && mounted.element !== element) {
      // A backend removal may already have detached this view.
      if (mounted.element.parentElement) park(mounted.element);
      moved.push(mounted.id);
      mounted = null;
    }
    if (element) {
      if (element.parentElement !== body) {
        body.appendChild(element);
        moved.push(data.id);
      }
      element.hidden = false;
      mounted = { id: data.id, element };
    }
    changed();
    if (moved.length) onLayout(moved);
  }

  function show(surface) {
    if (!SURFACES[surface]) return false;
    active = surface;
    activeWindowId = null;
    sync();
    return true;
  }

  function showWindow(id) {
    const data = getWindows(windowCatalogModel.read().catalog).find(data => data.id === id);
    const surface = surfaceForWindow(data);
    if (!surface) return false;
    active = surface;
    activeWindowId = HOSTED.includes(surface) ? null : id;
    sync();
    return true;
  }

  function close() {
    const ids = mounted ? [mounted.id] : [];
    if (mounted?.element.parentElement) park(mounted.element);
    mounted = null;
    active = null;
    activeWindowId = null;
    requested.clear();
    for (const onHost of Object.values(hosts)) onHost(null);
    delete pane.dataset.surface;
    empty.hidden = true;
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
    show, showWindow, close, sync, park,
    activeSurface: () => active,
    activeWindowId: () => activeWindowId,
    containsWindow: (id) => mounted?.id === id,
    focusWindow(id) {
      if (mounted?.id !== id) return false;
      changed();
      return true;
    },
  };
}
