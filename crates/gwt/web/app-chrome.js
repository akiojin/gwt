import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { agentAvatar } from "./agent-avatar.js";
import { createSideList } from "./side-list.js";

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
  navLabel: "App",
  sideLabel: "gwt",
  machineLabel: "This computer",
  tabsLabel: "Project screens",
  pm: {
    title: "Project Manager",
    waiting: count => `${count} decision${count === 1 ? "" : "s"} waiting`,
    none: "no decisions waiting",
  },
  notifications: {
    // Issue #8516: these are error notifications, unlike the strip's agent errors.
    unread: (count, decisions, hasError) => `Notifications (${count} unread${decisions ? `, ${decisions} decision${decisions === 1 ? "" : "s"}` : ""}${hasError ? ", includes error notifications" : ""})`,
  },
  destinations: {
    home: { label: "Home", title: "Home: talk with the Project Manager" },
    projects: { label: "Projects", title: "Projects on this computer" },
    open: { label: "Open a project", title: "Open or clone a project" },
    tasks: { label: "Tasks", title: "Tasks at work in every project" },
    environments: { label: "Tools and accounts", title: "Tools and accounts: usage and limits" },
    agents: { label: "Agent roster", title: "Agent roster: members, their order and Project Manager on this device" },
    settings: { label: "gwt settings", title: "Settings: agents, concurrency limit, and theme" },
    updates: { label: "gwt updates", title: "gwt updates: the version in use, its updates and what changed" },
    pm: { label: "PM", title: "Project Manager" },
    bug: { label: "Report a gwt bug", title: "Report a bug in gwt: you see everything before it is sent" },
    notifications: { label: "Notifications", title: "Notifications: what the PM and the agents reported" },
    more: { label: "More", title: "All screens" },
    chat: { label: "PM", title: "Talk with this project's Project Manager" },
    needs: { label: "Needs you", title: "Decisions waiting in this project" },
    issues: { label: "Tasks", title: "Tasks: every open task by theme, and what runs now (⌘G)" },
    works: { label: "Monitor", title: "Monitor: the agents at work now, their output, and why one is waiting" },
    history: { label: "Agent history", title: "Agent history: assignments and plans for this project" },
    board: { label: "Board", title: "Board: reports, requests, and blockers posted between agents (⌘B)" },
    specs: { label: "Specs", title: "Specs: what this project is meant to do, read from its spec files" },
    index: { label: "Search", title: "Search: find tasks, specs, conversations and files in this project" },
    branches: { label: "Branches", title: "Branches: this project's local branches, worktrees and files on this computer" },
    logs: { label: "Logs", title: "Logs: application events and process activity (⌘L)" },
    profile: { label: "Env vars", title: "Manage environment variable sets" },
    "project-settings": { label: "Settings", title: "Settings of this project" },
  },
  unavailable: {
    needsProject: "Open a project to use this.",
    prefix: "Unavailable",
  },
  footer: { pm: "PM", pmUnknown: "—", connection: {
    unavailable: "Not connected", connecting: "Connecting", connected: "Connected", disconnected: "Disconnected",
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
  { id: "agents", surface: "agents", place: "machine" },
  { id: "settings", surface: "settings", place: "machine" },
  { id: "updates", surface: "updates", place: "machine" },
  { id: "pm", kind: "pm", surface: "home", place: "pm" },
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
  { id: "works", surface: "works", place: "project-more" },
  { id: "history", surface: "project-agents", rail: "agents", place: "project-more" },
  { id: "board", surface: "board", place: "project-more" },
  { id: "specs", surface: "specs", place: "project-more" },
  { id: "index", surface: "index", place: "project-more" },
  { id: "branches", surface: "branches", place: "project-more" },
  { id: "logs", surface: "logs", place: "project-more" },
  { id: "profile", surface: "profile", place: "project-more" },
  { id: "project-settings", surface: "settings", rail: "settings", place: "project-more", opens: "settings" },
]);

// The screens that belong to the project a page shows.
const PROJECT_SURFACES = new Set(DESTINATIONS.filter(({ place }) => place.startsWith("project-") || place === "project").map(({ surface }) => surface));
const TAB_SURFACES = new Set(DESTINATIONS.filter(({ place, surface }) => place === "tabs" && surface).map(({ surface }) => surface));

const BADGE_MAX = 99;

function countOf(value) {
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
}

// The model the React surfaces render: every label, title and reason is
// decided here, from the definition, the page's handlers and the live state.
function chromeView(shown, handlers) {
  // One theme and one task are pages of the Tasks tab.
  const state = ["themes", "task"].includes(shown.surface) ? { ...shown, surface: "issues" } : shown;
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
      ariaLabel: reason ? `${copy.label}. ${COPY.unavailable.prefix}: ${reason}` : undefined,
      reason,
      current: Boolean(destination.surface) && destination.surface === state.surface,
    };
  };
  const pmName = String(state.pmName || "").trim();
  const entries = DESTINATIONS.map(destination => {
    const view = entry(destination);
    if (destination.kind === "pm") {
      const waiting = countOf(state.decisions);
      view.label = pmName || view.label;
      const avatar = agentAvatar({ name: view.label, avatar: state.pmAvatar });
      view.avatar = avatar.glyph;
      if (avatar.imageUrl) view.avatarImage = avatar.imageUrl;
      if (!view.reason) {
        view.title = `${COPY.pm.title}${pmName ? ` ${pmName}` : ""}: ${state.decisions == null ? "decision count unavailable" : waiting ? COPY.pm.waiting(waiting) : COPY.pm.none}`;
        view.ariaLabel = view.title;
      }
    } else if (destination.kind === "decisions" || destination.kind === "needs") {
      // Unknown is never drawn as zero (gui-full-refresh, edge cases): the
      // readable part is a minimum, and without one there is no number.
      const own = destination.kind === "needs";
      const waiting = own ? state.needs : state.decisions;
      const atLeast = waiting == null && !own ? countOf(state.decisionsAtLeast) : countOf(waiting);
      view.count = waiting == null && atLeast ? `${atLeast}+` : atLeast;
      if (!view.reason && atLeast) {
        view.title = `${view.label}: ${COPY.pm.waiting(atLeast)}`;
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
      view.title = `${view.label}: ${state.notice.label}`;
      view.ariaLabel = view.title;
    }
    if (destination.id === "tab-projects" && state.project && PROJECT_SURFACES.has(state.surface)) view.current = true;
    return view;
  });
  return {
    brand: COPY.brand,
    device: state.device,
    project: state.project,
    navLabel: COPY.navLabel,
    sideLabel: COPY.sideLabel,
    machineLabel: COPY.machineLabel,
    tabsLabel: COPY.tabsLabel,
    navigationOpen: state.navigationOpen,
    entries,
    footer: { connection: COPY.footer.connection[state.connection], version: state.version, pm: `${COPY.footer.pm}: ${pmName || COPY.footer.pmUnknown}` },
  };
}

// Issue #7646 AC-6 (A-26, items 44 and 100): the PM a project page names in
// its footer and its settings. The ledger's designation for this project
// decides it, so a reassignment shows at once. Issue #8012: the running PM
// window's name can be a catalog name the ledger does not use, so the PM
// stays unnamed until the ledger has loaded; a loaded ledger without a
// designation falls back to the running window.
export function projectPm(roster, pmWindow) {
  if (roster?.revision == null) return { name: "", avatar: null };
  const designated = roster.members?.find(member => member.traits?.dedicated_pm)
    || roster.members?.find(member => member.pm_project_key && member.pm_project_key === roster.project_key);
  if (designated) return { name: String(designated.name || "").trim(), avatar: designated.avatar };
  const name = String(pmWindow?.agent_name || "").trim();
  // Issue #7635: names are unique in the ledger, so the PM's avatar is its member's.
  return { name, avatar: (name && (roster?.members || []).find(member => member.name === name)?.avatar) || null };
}

// `handlers` maps a destination id to the function that opens its screen.
// A page without a project passes none, which disables every such entry.
// `currentKey` is the project the page shows, if any.
export function createAppChrome({ document, handlers = {}, currentKey = null }) {
  const sideList = createSideList({ currentKey });
  let state = {
    connection: "unavailable", notice: null,
    pmName: "", pmAvatar: null, decisions: null, decisionsAtLeast: 0, needs: null, device: "", project: null, unread: 0, unreadDecisions: 0, unreadHasError: false, notificationsOpen: false, navigationOpen: false, surface: null, version: "",
  };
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
  const closeOnEscape = () => document.addEventListener("keydown", event => {
    if (event.key === "Escape") setNavigationOpen(false);
  });
  const mount = (name, container, props = {}) => {
    mountIsland(name, container, { ...props, store: model, side: sideList.store, onChoose: choose, onFollow: follow });
    return container;
  };
  return {
    // A page that ships the frame's skeleton in its HTML mounts only the
    // parts that change. It draws its project's screens itself.
    mountNav: container => {
      closeOnEscape();
      return mount("app-header-nav", container, { hosts: Object.fromEntries(["head", "main", "machine", "pm", "bug", "tabs"]
        .map(place => [place, document.getElementById(`app-side-${place}`)])) });
    },
    mountProjectScreens: container => mount("project-screens", container),
    mountContext: container => mount("app-header-context", container),
    mountFooterPm: container => mount("app-footer-pm", container),
    // Any other page gets the whole frame to place around its content.
    // `theme` (a store and a setter) adds the theme switch beside the PM.
    mountPage: ({ theme } = {}) => {
      closeOnEscape();
      const part = (name, props) => mount(name, createDetachedIslandContainer(document), props);
      return { header: part("app-header"), side: part("app-side", { theme }), footer: part("app-footer"), tabs: part("app-tabs") };
    },
    setPm: ({ name = "", decisions = null, decisionsAtLeast = 0, avatar = null } = {}) =>
      set({ pmName: name, decisions, decisionsAtLeast, pmAvatar: avatar }),
    // The waiting decisions by project key, and those of this page's project.
    setWaiting: counts => {
      sideList.setWaiting(counts);
      const needs = counts[currentKey] ?? null;
      if (currentKey && needs !== state.needs) set({ needs });
    },
    receive: event => sideList.receive(event),
    // The machine this page is served from; several can be open in one browser.
    setDevice: device => { if ((device || "") !== state.device) set({ device: device || "" }); },
    // The project this page shows and its one-word state, or null on `/`.
    setProject: project => {
      if (JSON.stringify(project) !== JSON.stringify(state.project)) set({ project });
    },
    setNotifications: ({ count = 0, decisions = 0, hasError = false, open = false } = {}) =>
      set({ unread: count, unreadDecisions: decisions, unreadHasError: hasError, notificationsOpen: open }),
    setActiveSurface: surface => set({ surface }),
    setConnection: connection => set({ connection }),
    setNotice: notice => { if (JSON.stringify(notice) !== JSON.stringify(state.notice)) set({ notice }); },
    setVersion: version => set({ version: version || "" }),
  };
}
