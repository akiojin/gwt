import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { agentAvatar } from "./agent-avatar.js";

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
  sideLabel: "Screens",
  machineLabel: "This machine",
  pm: {
    title: "Project Manager",
    waiting: count => `${count} decision${count === 1 ? "" : "s"} waiting`,
    none: "no decisions waiting",
  },
  // Mock v4: people have one entry for everything that waits for them.
  decisions: {
    title: "Decisions waiting for you",
    unknown: "Decision count unavailable",
    partial: count => `At least ${count} decision${count === 1 ? "" : "s"} waiting; some projects could not be checked`,
  },
  notifications: {
    // Issue #8516: these are error notifications, unlike the strip's agent errors.
    unread: (count, decisions, hasError) => `Notifications (${count} unread${decisions ? `, ${decisions} decision${decisions === 1 ? "" : "s"}` : ""}${hasError ? ", includes error notifications" : ""})`,
  },
  destinations: {
    decisions: { label: "Needs you", title: "Decisions waiting for you" },
    pm: { label: "PM", title: "Project Manager" },
    notifications: { label: "Notifications", title: "Notifications" },
    projects: { label: "Projects", title: "Projects" },
    agents: { label: "Agent roster", title: "Agent roster: members, their order and Project Manager on this device" },
    environments: { label: "Environments", title: "Execution environments: accounts, usage and limits" },
    updates: { label: "gwt updates", title: "gwt updates: the version in use, its updates and what changed" },
    bug: { label: "Report a gwt bug", title: "Report a bug in gwt: you see everything before it is sent" },
    settings: { label: "Settings", title: "Settings: agents, concurrency limit, and theme" },
    home: { label: "Home", title: "Home: talk with the Project Manager" },
    themes: { label: "Themes", title: "Themes: groups of issues and how far each has come" },
    issues: { label: "Issues", title: "Issues: what is waiting, running and done" },
    works: { label: "Monitor", title: "Monitor: the agents at work now, their output, and why one is waiting" },
    board: { label: "Board", title: "Board: reports, requests, and blockers posted between agents" },
    specs: { label: "Specs", title: "Specs: what this project is meant to do, read from its spec files" },
    index: { label: "Search", title: "Search: find issues, specs, conversations and files in this project" },
    more: { label: "More", title: "All screens" },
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
// data-destination stays one element. `needsProject` entries are drawn only on
// pages without a project's own rail.
const DESTINATIONS = Object.freeze([
  { id: "decisions", kind: "decisions", surface: "decisions", place: "head" },
  { id: "notifications", kind: "notifications", surface: "notifications", place: "head" },
  { id: "home", surface: "home", place: "main", opens: "pm" },
  { id: "side-decisions", copy: "decisions", kind: "decisions", surface: "decisions", place: "main", opens: "decisions" },
  { id: "themes", surface: "themes", place: "project" },
  { id: "issues", surface: "issues", place: "project" },
  { id: "works", surface: "works", place: "project" },
  { id: "board", surface: "board", place: "project" },
  { id: "specs", surface: "specs", place: "project" },
  { id: "side-notifications", copy: "notifications", surface: "notifications", place: "project", opens: "notifications" },
  { id: "index", surface: "index", place: "project" },
  { id: "projects", surface: "projects", place: "machine" },
  { id: "environments", surface: "environments", place: "machine" },
  { id: "agents", surface: "agents", place: "machine" },
  { id: "updates", surface: "updates", place: "machine" },
  { id: "bug", place: "machine" },
  { id: "settings", surface: "settings", place: "page-machine" },
  { id: "pm", kind: "pm", surface: "home", place: "pm" },
  { id: "tab-home", copy: "home", surface: "home", place: "tabs", opens: "pm" },
  { id: "tab-decisions", copy: "decisions", kind: "decisions", surface: "decisions", place: "tabs", opens: "decisions" },
  { id: "tab-issues", copy: "issues", surface: "issues", place: "tabs", opens: "issues" },
  { id: "tab-works", copy: "works", surface: "works", place: "tabs", opens: "works" },
  { id: "tab-more", copy: "more", kind: "more", place: "tabs", opens: "more" },
]);

// On a phone every screen without a tab of its own is reached through More.
const TAB_SURFACES = DESTINATIONS.filter(({ place, surface }) => place === "tabs" && surface).map(({ surface }) => surface);

const BADGE_MAX = 99;

function countOf(value) {
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
}

// The model the React surfaces render: every label, title and reason is
// decided here, from the definition, the page's handlers and the live state.
function chromeView(state, handlers) {
  const entry = destination => {
    const copy = COPY.destinations[destination.copy || destination.id];
    const reason = destination.kind === "more" || typeof handlers[destination.opens || destination.id] === "function"
      ? "" : COPY.unavailable.needsProject;
    return {
      id: destination.id,
      place: destination.place,
      icon: destination.copy || destination.id,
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
    } else if (destination.kind === "decisions") {
      // Unknown is never drawn as zero (gui-full-refresh, edge cases): an
      // unreadable project leaves a dash, or the readable part as a minimum.
      const unknown = state.decisions == null;
      const atLeast = unknown ? countOf(state.decisionsAtLeast) : countOf(state.decisions);
      view.count = unknown ? (atLeast ? `${atLeast}+` : "—") : atLeast;
      view.unknown = unknown || undefined;
      if (!view.reason) {
        view.title = unknown ? (atLeast ? COPY.decisions.partial(atLeast) : COPY.decisions.unknown)
          : atLeast ? COPY.pm.waiting(atLeast) : "No decisions waiting";
        view.ariaLabel = `${view.label}: ${view.title}`;
      }
    } else if (destination.kind === "notifications") {
      const unread = countOf(state.unread);
      const decisions = countOf(state.unreadDecisions);
      // The notification screen and its tests address the entry by this id.
      view.elementId = "op-notifications-button";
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
    } else if (destination.kind === "more") {
      view.expanded = Boolean(state.navigationOpen);
      view.current = Boolean(state.surface) && ![...TAB_SURFACES, "pm"].includes(state.surface);
    }
    return view;
  });
  return {
    brand: COPY.brand,
    device: state.device,
    project: state.project,
    navLabel: COPY.navLabel,
    sideLabel: COPY.sideLabel,
    machineLabel: COPY.machineLabel,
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
export function createAppChrome({ document, handlers = {} }) {
  let state = {
    connection: "unavailable",
    pmName: "", pmAvatar: null, decisions: null, decisionsAtLeast: 0, device: "", project: null, unread: 0, unreadDecisions: 0, unreadHasError: false, notificationsOpen: false, navigationOpen: false, surface: null, version: "",
  };
  const model = createUiStateStore(chromeView(state, handlers));
  const set = patch => {
    state = { ...state, ...patch };
    model.update(() => chromeView(state, handlers));
  };
  // On a phone the navigation is a sheet over the page. components.css shows
  // it while the More tab says it is expanded.
  const setNavigationOpen = open => {
    if (open !== state.navigationOpen) set({ navigationOpen: open });
  };
  const choose = opens => {
    setNavigationOpen(opens === "more" && !state.navigationOpen);
    if (opens !== "more") handlers[opens]?.();
  };
  const closeOnEscape = () => document.addEventListener("keydown", event => {
    if (event.key === "Escape") setNavigationOpen(false);
  });
  // The skeleton's own rail buttons close the sheet like the shared entries.
  const adoptSide = side => {
    side.addEventListener("click", event => {
      if (event.target.closest?.(".op-rail__surface")) setNavigationOpen(false);
    });
    closeOnEscape();
  };
  const mount = (name, container, props = {}) => {
    mountIsland(name, container, { ...props, store: model, onChoose: choose });
    return container;
  };
  return {
    // A page that ships the frame's skeleton in its HTML mounts only the
    // parts that change. It draws its project's screens itself.
    mountNav: container => {
      adoptSide(document.getElementById("workspace-tools"));
      return mount("app-header-nav", container, { hosts: Object.fromEntries(["head", "main", "machine", "pm", "tabs"]
        .map(place => [place, document.getElementById(`app-side-${place}`)])) });
    },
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
    setVersion: version => set({ version: version || "" }),
  };
}
