import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland, setNavigationHidden } from "./react/islands.js";
import { createSideList } from "./side-list.js";
import { keepLastPlace } from "./frontend-route.js";
import { needYou } from "./project-page-metadata.js";
import { lang, say } from "./say.js";

// Issue #7740 (SPEC #7007 slice F-1): the frame every page shares: the header,
// the navigation on the left, the footer, and the tabs of a phone.
// Rendered by the React surfaces in `AppChrome.jsx` (crates/gwt/web-react);
// this host owns the one definition of the destinations.
//
// A screen joins the frame by adding one row to DESTINATIONS and passing a
// handler with the same id from the page that owns the screen. Nothing else
// changes: `place` says which part draws it and the order is the definition's.
//
// A destination with no handler is never hidden. It stays in place, disabled,
// and says why (design item 80).

// Every string the shared chrome shows.
const COPY = {
  brand: "gwt",
  navLabel: say`App`,
  sideLabel: "gwt",
  machineLabel: say`This computer`,
  showNavigation: { label: say`Show navigation`, title: say`Show the navigation (⌘B)` },
  tabsLabel: say`Project screens`,
  pm: {
    title: say`Project Manager`,
    none: say`nothing needs you`,
    unknown: say`decision count unavailable`,
    // What the PM of all projects is doing, as the shape and the word beside it.
    states: {
      running: ["active", say`Running`], starting: ["launching", say`Starting`],
      limit: ["quota_hold", say`Waits for its limit`], stopped: ["error", say`Not running`],
    },
  },
  update: { label: say`Update`, title: version => say`gwt updates: version ${version} is available` },
  // The PM of the project a page shows (gui-full-refresh FR-017).
  ownPm: {
    title: say`The Project Manager of this project`,
    running: ["active", say`PM running`], starting: ["launching", say`PM starting`],
    waiting: ["auth_required", say`PM needs you`], limit: ["quota_hold", say`PM at its limit`],
    blocked: ["error", say`PM could not start`], error: ["error", say`PM stopped with an error`], stopped: ["error", say`PM not running`],
  },
  switchProject: say`Switch project`,
  notifications: {
    // Issue #8516: these are error notifications, unlike the strip's agent errors.
    unread: (count, decisions, hasError) => say`Notifications (${[
      say`${count} unread`, decisions && (decisions === 1 ? say`1 decision` : say`${decisions} decisions`), hasError && say`includes error notifications`,
    ].filter(Boolean).reduce((all, part) => say`${all}, ${part}`)})`,
  },
  destinations: {
    home: { label: say`Home`, title: say`Home: talk with the Project Manager` },
    projects: { label: say`Projects`, title: say`Projects on this computer` },
    open: { label: say`Open a project`, title: say`Open or clone a project` },
    tasks: { label: say`Tasks`, title: say`Tasks at work in every project` },
    environments: { label: say`Tools and accounts`, title: say`Tools and accounts: usage and limits` },
    settings: { label: say`gwt settings`, title: say`Settings: tasks at once, speed, and theme` },
    updates: { label: say`gwt updates`, title: say`gwt updates: the version in use, its updates and what changed` },
    pm: { label: "PM", title: say`Project Manager` },
    bug: { label: say`Report a gwt bug`, title: say`Report a bug in gwt: you see everything before it is sent` },
    notifications: { label: say`Notifications`, title: say`Notifications: what the PM and the agents reported` },
    more: { label: say`More`, title: say`All screens` },
    chat: { label: "PM", title: say`Talk with this project's Project Manager` },
    needs: { label: say`Needs you`, title: say`What needs you in this project` },
    issues: { label: say`Tasks`, title: say`Tasks: every open task by theme, and what runs now (⌘3)` },
    history: { label: say`Agent history`, title: say`Agent history: assignments and plans for this project` },
    specs: { label: say`Specs`, title: say`Specs: what this project is meant to do, read from its spec files` },
    index: { label: say`Search`, title: say`Search: find tasks, specs, conversations and files in this project` },
    branches: { label: say`Branches`, title: say`Branches: this project's local branches, worktrees and files on this computer` },
    logs: { label: say`Logs`, title: say`Logs: application events and process activity (⌘L)` },
    "project-settings": { label: say`Settings`, title: say`Settings of this project` },
  },
  // The screens of a page without a project, as its header names them.
  pages: {
    home: { title: say`Home`, about: say`Your talk with the Project Manager` },
    projects: { title: say`Projects`, about: say`The projects on this computer` },
    open: { title: say`Open a project`, about: say`From GitHub, a folder on this computer or a URL` },
    environments: { title: say`Tools and accounts`, about: say`What the agents run on, and how much of it is left` },
    notifications: { title: say`Notifications`, about: say`What the PM and the agents reported in every open project` },
    settings: { title: say`gwt settings`, about: say`These apply to every project on this computer` },
    updates: { title: say`gwt updates`, about: say`The version of gwt on this computer, its updates and what changed` },
    logs: { title: say`gwt logs`, about: say`What gwt itself did, with its updates` },
  },
  unavailable: {
    needsProject: say`Open a project to use this.`,
    prefix: say`Unavailable`,
  },
  footer: { connection: {
    unavailable: say`Not connected`, connecting: say`Connecting`, connected: say`Connected`, disconnected: say`Disconnected`,
  } },
};

// The entries, in display order. `place` is the part of the frame that draws
// it, and `surface` marks the entry while that surface is showing. `opens`
// names the handler when a second entry leads to the same screen, so that each
// data-destination stays one element.
const DESTINATIONS = Object.freeze([
  { id: "notifications", kind: "notifications", surface: "notifications", place: "head" },
  { id: "home", surface: "home", place: "main", opens: "pm" },
  { id: "projects", surface: "projects", place: "projects" },
  { id: "open", place: "open" },
  { id: "environments", surface: "environments", place: "machine" },
  { id: "settings", surface: "settings", place: "machine" },
  { id: "updates", surface: "updates", place: "machine" },
  { id: "pm", kind: "pm", place: "pm" },
  { id: "bug", place: "bug" },
  // A phone's own tabs.
  { id: "tab-home", copy: "home", surface: "home", place: "tabs", opens: "pm" },
  { id: "tab-projects", copy: "projects", kind: "decisions", surface: "projects", place: "tabs", opens: "projects" },
  { id: "tab-tasks", copy: "tasks", kind: "sheet", sheet: "tasks", place: "tabs", opens: "tasks" },
  { id: "tab-notifications", copy: "notifications", kind: "notifications", surface: "notifications", place: "tabs", opens: "notifications" },
  { id: "tab-more", copy: "more", kind: "sheet", sheet: "more", place: "tabs", opens: "more" },
  // The tabs of a project: three it needs most, and the rest behind More.
  { id: "chat", surface: "chat", place: "project" },
  { id: "needs", kind: "needs", surface: "needs", place: "project" },
  { id: "issues", surface: "issues", place: "project" },
  { id: "history", surface: "project-agents", rail: "agents", place: "project-more" },
  { id: "specs", surface: "specs", place: "project-more" },
  { id: "index", surface: "index", place: "project-more" },
  { id: "branches", surface: "branches", place: "project-more" },
  { id: "logs", surface: "logs", place: "project-more" },
  { id: "project-settings", surface: "project-settings", rail: "settings", place: "project-more" },
]);

// The screens that belong to the project a page shows.
const PROJECT_SURFACES = new Set(DESTINATIONS.filter(({ place }) => place.startsWith("project-") || place === "project").map(({ surface }) => surface));
const TAB_SURFACES = new Set(DESTINATIONS.filter(({ place, surface }) => place === "tabs" && surface).map(({ surface }) => surface));

const BADGE_MAX = 99;

// Whether this browser tab hides the navigation. A page and Home are two
// documents of one tab, and a tab without storage starts with it shown.
const NAVIGATION_HIDDEN_KEY = "gwt.navigationHidden";
function readNavigationHidden(view) {
  try { return view.sessionStorage.getItem(NAVIGATION_HIDDEN_KEY) === "true"; } catch { return false; }
}
function keepNavigationHidden(view, hidden) {
  try { view.sessionStorage.setItem(NAVIGATION_HIDDEN_KEY, String(hidden)); } catch { /* see readNavigationHidden */ }
}

function countOf(value) {
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
}

// The model the React surfaces render: every label, title and reason is
// decided here, from the definition, the page's handlers and the live state.
function chromeView(shown, handlers) {
  // One theme, one request, one task and the spec read from it are pages of the Tasks tab.
  const state = ["themes", "request", "task", "task-spec", "agent"].includes(shown.surface) ? { ...shown, surface: "issues" } : shown;
  const entry = destination => {
    const copy = COPY.destinations[destination.copy || destination.id];
    const reason = destination.kind === "sheet" || typeof handlers[destination.opens || destination.id] === "function"
      ? "" : COPY.unavailable.needsProject;
    return {
      id: destination.id,
      place: destination.place,
      icon: destination.copy || destination.id,
      surface: destination.place.startsWith("project") && destination.place !== "projects" ? destination.rail || destination.surface : undefined,
      opens: destination.opens || destination.id,
      kind: destination.kind || "screen",
      label: copy.label,
      title: reason || copy.title,
      ariaLabel: reason ? say`${copy.label}. ${say`${COPY.unavailable.prefix}: ${reason}`}` : undefined,
      reason,
      current: Boolean(destination.surface) && destination.surface === state.surface,
    };
  };
  const entries = DESTINATIONS.map(destination => {
    const view = entry(destination);
    if (destination.kind === "pm") {
      const waiting = countOf(state.decisions);
      if (!view.reason) {
        view.title = say`${COPY.pm.title}: ${state.decisions == null ? COPY.pm.unknown : waiting ? needYou(waiting) : COPY.pm.none}`;
        const now = COPY.pm.states[state.pmState];
        if (now) {
          view.state = { tone: now[0], label: now[1] };
          view.title = say`${view.title}. ${now[1]}`;
        }
        view.ariaLabel = view.title;
      }
    } else if (destination.id === "updates") {
      if (state.update) {
        view.pill = COPY.update.label;
        if (!view.reason) {
          view.title = COPY.update.title(state.update);
          view.ariaLabel = view.title;
        }
      }
    } else if (destination.kind === "decisions" || destination.kind === "needs") {
      // Unknown is never drawn as zero (gui-full-refresh, edge cases): the
      // readable part is a minimum, and without one there is no number.
      const own = destination.kind === "needs";
      const waiting = own ? state.needs : state.decisions;
      const atLeast = waiting == null && !own ? countOf(state.decisionsAtLeast) : countOf(waiting);
      view.count = waiting == null && atLeast ? `${atLeast}+` : atLeast;
      if (!view.reason && atLeast) {
        view.title = say`${view.label}: ${needYou(atLeast)}`;
        view.ariaLabel = view.title;
      }
    } else if (destination.kind === "notifications") {
      const unread = countOf(state.unread);
      const decisions = countOf(state.unreadDecisions);
      // The notification screen and its tests address the entry by this id; a
      // phone shows the same marks on its own tab.
      if (destination.id === "notifications") view.elementId = "op-notifications-button";
      view.controls = "notification-center";
      view.expanded = Boolean(state.notificationsOpen);
      view.unread = String(unread);
      view.hasError = Boolean(state.unreadHasError);
      // Issue #8522 (item 211): the number is the decisions; errors have their own mark.
      view.count = decisions > BADGE_MAX ? `${BADGE_MAX}+` : decisions;
      if (!view.reason && unread) {
        view.title = COPY.notifications.unread(unread, decisions, view.hasError);
        view.ariaLabel = view.title;
      }
    } else if (destination.kind === "sheet") {
      view.expanded = state.navigationOpen === destination.sheet;
      // On a phone a project's screens belong to Projects, and every screen
      // without a tab of its own is reached through More.
      view.current = destination.sheet === "more" && Boolean(state.surface)
        && !TAB_SURFACES.has(state.surface) && state.surface !== "pm" && !(state.project && PROJECT_SURFACES.has(state.surface));
    }
    // What is wrong with gwt as a whole is told in the chat; Home carries its mark.
    if (view.icon === "home" && state.notice) {
      view.mark = state.notice.tone === "error" ? "error" : "queued";
      view.title = say`${view.label}: ${state.notice.label}`;
      view.ariaLabel = view.title;
    }
    if (destination.id === "tab-projects" && state.project && PROJECT_SURFACES.has(state.surface)) view.current = true;
    return view;
  });
  // On a phone a sheet lies over the page, so its tab alone is marked.
  if (state.navigationOpen) for (const view of entries) {
    if (view.place === "tabs" && !(view.kind === "sheet" && view.expanded)) Object.assign(view, { current: false, expanded: view.kind === "sheet" ? false : undefined });
  }
  const updates = entries.find(({ id }) => id === "updates");
  return {
    brand: COPY.brand,
    device: state.device,
    project: state.project,
    page: state.project ? null : COPY.pages[state.page] ?? null,
    ownPm: COPY.ownPm[state.ownPm] ? { tone: COPY.ownPm[state.ownPm][0], label: COPY.ownPm[state.ownPm][1], title: COPY.ownPm.title } : null,
    sharing: state.sharing,
    navLabel: COPY.navLabel,
    sideLabel: COPY.sideLabel,
    switchLabel: COPY.switchProject,
    machineLabel: COPY.machineLabel,
    tabsLabel: COPY.tabsLabel,
    navigationOpen: state.navigationOpen,
    showNavigation: state.navigationHidden ? COPY.showNavigation : null,
    entries,
    footer: {
      connection: COPY.footer.connection[state.connection], connected: state.connection === "connected", version: state.version, url: state.url,
      // The numbers and the version lead somewhere only where that screen opens.
      opensTasks: typeof handlers.tasksAtWork === "function",
      versionTitle: updates.reason ? "" : updates.title,
    },
  };
}

// What index.html says before any module runs: its English words, and here the
// same in the language of the page.
const PAGE = [
  ["#close-project-button", "textContent", say`Close Project`],
  ["#app-side-main", "ariaLabel", say`Projects and tasks`],
  [".app-tools", "ariaLabel", say`This computer`],
  [".app-tools > .side-heading", "textContent", say`This computer`],
  ["#app-side-tabs", "ariaLabel", say`App`],
  ["#branch-cleanup-modal > [role=dialog]", "ariaLabel", say`Branch cleanup`],
  ["#migration-modal > [role=dialog]", "ariaLabel", say`Layout of the folder`],
  ["#update-check-detail", "ariaLabel", say`Update check details`],
];

function sayPage(document) {
  if (lang === "en") return;
  document.documentElement.lang = lang;
  for (const [selector, name, text] of PAGE) {
    const node = document.querySelector(selector);
    if (node) name === "ariaLabel" ? node.setAttribute("aria-label", text) : node.textContent = text;
  }
}

// `handlers` maps a destination id to the function that opens its screen.
// A page without a project passes none, which disables every such entry.
// `currentKey` is the project the page shows, if any. A page that goes from one
// project to the next lends the same frame to each (`show`).
export function createAppChrome({ document, handlers: ownHandlers = {}, currentKey: ownKey = null }) {
  sayPage(document);
  let handlers = ownHandlers, currentKey = ownKey;
  const sideList = createSideList({ currentKey });
  let state = {
    connection: "unavailable", notice: null,
    decisions: null, decisionsAtLeast: 0, needs: null, device: "", project: null, sharing: null, unread: 0, unreadDecisions: 0, unreadHasError: false, notificationsOpen: false, navigationOpen: false, surface: null, page: null, version: "", pmState: null, ownPm: null,
    url: document.defaultView?.location?.origin ?? "",
    navigationHidden: readNavigationHidden(document.defaultView),
  };
  let waiting = {};
  setNavigationHidden(document, state.navigationHidden);
  const model = createUiStateStore(chromeView(state, handlers));
  const set = patch => {
    state = { ...state, ...patch };
    model.update(() => chromeView(state, handlers));
  };
  // On a phone the navigation is a sheet over the page: all of it ("more") or
  // the tasks alone ("tasks"). components.css shows what the open tab names.
  const setNavigationOpen = open => {
    if (open !== state.navigationOpen) set({ navigationOpen: open });
  };
  // On a wide window the navigation can leave its place to the page.
  const toggleNavigation = () => {
    const hidden = !state.navigationHidden;
    setNavigationHidden(document, hidden);
    keepNavigationHidden(document.defaultView, hidden);
    set({ navigationHidden: hidden });
  };
  const choose = opens => {
    const part = opens === "more" || opens === "tasks" ? opens : false;
    setNavigationOpen(part !== state.navigationOpen && part);
    if (!part) handlers[opens]?.();
  };
  // A project or a task is a link. What this page already shows opens in place;
  // anything else is the browser's own navigation.
  const follow = (row, event) => {
    if (event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    setNavigationOpen(false);
    const inPlace = "issue" in row ? row.projectKey === currentKey && handlers.openTask : row.current && handlers.chat;
    if (!inPlace) return;
    event.preventDefault();
    inPlace(row);
  };
  // Of several browser tabs, the one looked at last counts.
  const keepPlace = surface => { if (surface) keepLastPlace(document.defaultView, currentKey, surface); };
  document.defaultView.addEventListener?.("focus", () => keepPlace(state.surface));
  // The frame is drawn anew for a page of another kind; the key stays one.
  let closesOnEscape = false;
  const closeOnEscape = () => {
    if (closesOnEscape) return;
    closesOnEscape = true;
    document.addEventListener("keydown", event => {
      if (event.key === "Escape") setNavigationOpen(false);
    });
  };
  const mount = (name, container, props = {}) => {
    mountIsland(name, container, { ...props, store: model, side: sideList.store, onChoose: choose, onFollow: follow, onToggleNavigation: toggleNavigation });
    return container;
  };
  const chrome = {
    // A page that ships the frame's skeleton in its HTML mounts only the
    // parts that change. It draws its project's screens itself.
    mountNav: container => {
      closeOnEscape();
      return mount("app-header-nav", container, { hosts: Object.fromEntries(["head", "main", "machine", "pm", "bug", "tabs"]
        .map(place => [place, document.getElementById(`app-side-${place}`)])) });
    },
    mountProjectScreens: container => mount("project-screens", container),
    mountContext: container => mount("app-header-context", container),
    // Any other page gets the whole frame to place around its content.
    // `theme` (a store and a setter) adds the theme switch beside the PM.
    mountPage: ({ theme } = {}) => {
      closeOnEscape();
      const part = (name, props) => mount(name, createDetachedIslandContainer(document), props);
      return { header: part("app-header"), side: part("app-side", { theme }), footer: part("app-footer"), tabs: part("app-tabs") };
    },
    toggleNavigation,
    // The projects as the navigation draws them, with their marks.
    side: sideList.store,
    // The task in view, marked in the navigation; null on every other screen.
    setOpenTask: task => sideList.setOpenTask(task),
    // What a task of this project does now, and when that changes.
    taskAsked: {
      of: number => sideList.stateOf(currentKey, number),
      past: number => sideList.isPast(currentKey, number),
      pastAgent: sideList.isPastAgent,
      subscribe: change => sideList.store.subscribeFrame(({ loaded, tasks, more, old }) => JSON.stringify([loaded, ...[...tasks, ...more, ...old]
        .filter(task => task.projectKey === currentKey).map(task => [task.issue, task.windowId, task.stateLabel, task.old])]), change),
    },
    // The task that a window works on, in any open project, or null.
    taskInWindow: windowId => sideList.taskInWindow(windowId),
    setPm: ({ decisions = null, decisionsAtLeast = 0 } = {}) => set({ decisions, decisionsAtLeast }),
    // The waiting decisions by project key, and those of this page's project.
    setWaiting: counts => {
      waiting = counts;
      sideList.setWaiting(counts);
      const needs = counts[currentKey] ?? null;
      if (currentKey && needs !== state.needs) set({ needs });
    },
    receive: event => {
      const taken = sideList.receive(event), { pm } = sideList.store.read();
      if (pm !== state.pmState) set({ pmState: pm });
      const own = sideList.store.read().projects.find(project => project.current)?.pm ?? null;
      if (own !== state.ownPm) set({ ownPm: own });
      return taken;
    },
    // The version of gwt that waits to be installed, if any.
    setUpdate: version => { if ((version || null) !== state.update) set({ update: version || null }); },
    // The machine this page is served from; several can be open in one browser.
    setDevice: device => { if ((device || "") !== state.device) set({ device: device || "" }); },
    // The project this page shows and its one-word state, or null on `/`.
    setProject: project => {
      if (JSON.stringify(project) !== JSON.stringify(state.project)) set({ project });
    },
    // How the work of this project is shared, or null when it is not.
    setSharing: sharing => {
      if (JSON.stringify(sharing) !== JSON.stringify(state.sharing)) set({ sharing });
    },
    // The Hub page knows whether a project is open to serve these screens.
    setNotifications: ({ count = 0, decisions = 0, hasError = false, open = false } = {}) =>
      set({ unread: count, unreadDecisions: decisions, unreadHasError: hasError, notificationsOpen: open }),
    // `page` is the screen itself where another entry is marked for it.
    setActiveSurface: (surface, page = surface) => {
      if (surface !== state.surface) keepPlace(surface);
      set({ surface, page });
    },
    setConnection: connection => set({ connection }),
    setNotice: notice => { if (JSON.stringify(notice) !== JSON.stringify(state.notice)) set({ notice }); },
    setVersion: version => set({ version: version || "" }),
  };
  // Lends the frame to a project until `signal` ends. What the frame says of
  // gwt and of every project stays; what it said of the project before goes.
  // Whatever that one still sends changes nothing any more.
  chrome.show = ({ signal, handlers: next, currentKey: nextKey }) => {
    handlers = next;
    currentKey = nextKey;
    sideList.setCurrent(nextKey);
    const row = sideList.store.read().projects.find(project => project.current);
    set({
      project: row ? { name: row.name } : null, ownPm: row?.pm ?? null, needs: waiting[nextKey] ?? null,
      sharing: null, unread: 0, unreadDecisions: 0, unreadHasError: false, notificationsOpen: false, navigationOpen: false, surface: null, page: null,
    });
    const until = work => (...given) => (signal.aborted ? undefined : work(...given));
    const watch = subscribe => until((select, changed) => {
      const stop = subscribe(select, changed);
      signal.addEventListener("abort", stop);
      return stop;
    });
    return {
      ...Object.fromEntries(Object.entries(chrome).filter(([name, part]) => name !== "show" && typeof part === "function").map(([name, part]) => [name, until(part)])),
      side: { ...sideList.store, subscribe: watch(sideList.store.subscribe), subscribeFrame: watch(sideList.store.subscribeFrame) },
      taskAsked: {
        of: number => sideList.stateOf(nextKey, number),
        past: number => sideList.isPast(nextKey, number),
        pastAgent: sideList.isPastAgent,
        subscribe: until(change => {
          const stop = chrome.taskAsked.subscribe(change);
          signal.addEventListener("abort", stop);
          return stop;
        }),
      },
    };
  };
  return chrome;
}
