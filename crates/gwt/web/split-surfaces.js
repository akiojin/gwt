import { keepKeyboardOnScreen, mountIsland, nameMain, parkLiveView, showLiveView } from "./react/islands.js";
import { surfaceForWindow } from "./surface-rail.js";

const SURFACES = { chat: "PM", needs: "Needs you", themes: "Themes", request: "What you asked the PM", task: "Task", issues: "Tasks", agent: "Agent", agents: "Agent history", specs: "Specs", settings: "Settings", environments: "Environments", branches: "Branches", clearable: "What can be cleared", updates: "gwt updates", notifications: "Notifications" };
const PRESETS = { issues: "issue", settings: "settings" };
// Surfaces the app hosts itself instead of a backend window.
const HOSTED = ["chat", "needs", "task", "agents", "environments", "themes", "request", "specs", "branches", "clearable", "updates", "notifications"];

// A client-local layout: one pane shows one surface (#7007 dropped the second
// pane). It moves live views, never clones terminals or persists geometry;
// inactive live views stay connected in an inert cache so view lifecycle
// checks keep their state alive.
export function createSplitSurfaces({
  document, windowCatalogModel, getWindows, getElement, isRead = () => true, mayShow = () => true, openSurface, onChange, onLayout, sendKey = () => {},
  onAgentsHost = () => {}, onEnvironmentsHost = () => {}, onThemesHost = () => {}, onRequestHost = () => {}, onSpecsHost = () => {}, onUpdatesHost = () => {},
  onBranchesHost = () => {}, onClearableHost = () => {}, onNotificationsHost = () => {}, onChatHost = () => {}, onTaskHost = () => {},
}) {
  const hosts = { chat: host => onChatHost("chat", host), needs: host => onChatHost("needs", host), task: onTaskHost, agents: onAgentsHost, environments: onEnvironmentsHost, themes: onThemesHost, request: onRequestHost, specs: onSpecsHost, branches: onBranchesHost, clearable: onClearableHost, updates: onUpdatesHost, notifications: onNotificationsHost };
  let active = null;
  let activeWindowId = null;
  let renderedCatalog = null;
  const requested = new Map();
  let mounted = null;
  let places = null;
  const changed = () => { if (active) onChange(active); };
  let view = {
    surface: null, message: "", catalogVersion: undefined,
    onPlaces: found => { places = found; }, onTouched: changed,
    onKey: data => { if (mounted) sendKey(mounted.id, data); },
  };
  const island = mountIsland("split-surfaces", document.getElementById("split-surfaces"), view);
  function draw(change) {
    view = { ...view, ...change };
    island.update(view);
  }

  function park(element) {
    parkLiveView(element, places.parking);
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
    settleRequested(windows);
    if (!active) return draw({ catalogVersion: catalog.version });
    if (activeWindowId) {
      const data = windows.find(data => data.id === activeWindowId);
      if (!data) activeWindowId = null;
      else if (surfaceForWindow(data)) active = surfaceForWindow(data);
    }
    if (active === "pm" && !activeWindowId) activeWindowId = windows.find(data => data.is_pm)?.id || null;
    const data = selectedWindow(windows);
    const missing = !HOSTED.includes(active) && !data;
    // The agent on screen has gone, and none can be opened in its place.
    if (missing && active === "agent" && isRead(catalog)) return void show("issues");
    nameMain(document, SURFACES[active]);
    draw({
      surface: active, catalogVersion: catalog.version,
      message: !missing ? "" : active === "pm" ? "PM is not running. Open PM from App tools." : `Opening ${SURFACES[active]}…`,
    });
    // Before the project is read, a window that is there looks missing too.
    if (missing && active !== "pm" && !requested.has(active) && isRead(catalog)) {
      requested.set(active, new Set(windows.filter(data => matchesSurface(data, active)).map(data => data.id)));
      openSurface(active);
    }
    // The surface that leaves gives its place back before the next one takes it.
    for (const [surface, onHost] of Object.entries(hosts)) if (surface !== active) onHost(null);
    hosts[active]?.(places.body);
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
      if (showLiveView(element, places.body)) moved.push(data.id);
      mounted = { id: data.id, element };
    }
    changed();
    if (moved.length) onLayout(moved);
  }

  function show(surface) {
    if (!SURFACES[surface] || !mayShow(surface)) return false;
    const before = active, keepKeyboard = keepKeyboardOnScreen(document);
    active = surface;
    activeWindowId = null;
    sync();
    if (before && before !== surface) keepKeyboard();
    return true;
  }

  function showWindow(id) {
    const data = getWindows(windowCatalogModel.read().catalog).find(data => data.id === id);
    const surface = surfaceForWindow(data);
    if (!surface || !mayShow(surface)) return false;
    const before = active, keepKeyboard = keepKeyboardOnScreen(document);
    active = surface;
    activeWindowId = HOSTED.includes(surface) ? null : id;
    sync();
    if (before && before !== surface) keepKeyboard();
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
    draw({ surface: null, message: "" });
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
    dispose() { unsubscribeRequests(); unsubscribe(); island.unmount(); },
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
