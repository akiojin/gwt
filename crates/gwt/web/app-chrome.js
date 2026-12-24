import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { agentAvatar } from "./agent-avatar.js";

// Issue #7740 (SPEC #7007 slice F-1): the header and footer every page shares.
// Rendered by the React surfaces in `AppChrome.jsx` (crates/gwt/web-react);
// this host owns the one definition of the header's destinations.
//
// A later slice puts a screen in the header by adding one row to
// HEADER_DESTINATIONS (or HEADER_MENU) and passing a handler with the same id
// from the page that owns the screen. Nothing else changes: the order is the
// definition's order. The team entries stay visible while the other controls scroll.
//
// A destination with no handler is never hidden. It stays in place, disabled,
// and says why (design item 80).

// Every string the shared chrome shows.
const COPY = {
  brand: "gwt",
  navLabel: "App",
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
    menu: { label: "Menu ▾", title: "Menu" },
    settings: { label: "Settings", title: "Settings: agents, concurrency limit, and theme" },
  },
  unavailable: {
    needsProject: "Open a project to use this.",
    prefix: "Unavailable",
  },
  footer: { pm: "PM", pmUnknown: "—", connection: {
    unavailable: "Not connected", connecting: "Connecting", connected: "Connected", disconnected: "Disconnected",
  } },
};

// The entries, in display order. `surface` marks the entry while that
// surface is showing.
const HEADER_DESTINATIONS = Object.freeze([
  { id: "decisions", kind: "decisions", surface: "decisions" },
  { id: "notifications", kind: "notifications", surface: "notifications" },
  { id: "projects", surface: "projects" },
  { id: "environments", surface: "environments" },
  { id: "menu", kind: "menu" },
  { id: "pm", kind: "pm", surface: "home", pinned: true },
  { id: "agents", surface: "agents", pinned: true },
]);

// Entries of the header menu. Settings lives here, not in the tab row
// (design item 155).
const HEADER_MENU = Object.freeze([
  { id: "settings", surface: "settings" },
]);

const BADGE_MAX = 99;

function countOf(value) {
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
}

// The model the React surfaces render: every label, title and reason is
// decided here, from the definition, the page's handlers and the live state.
function chromeView(state, handlers) {
  const entry = destination => {
    const copy = COPY.destinations[destination.id];
    const reason = destination.kind === "menu" || typeof handlers[destination.id] === "function"
      ? "" : COPY.unavailable.needsProject;
    return {
      id: destination.id,
      pinned: Boolean(destination.pinned),
      kind: destination.kind || "screen",
      label: copy.label,
      title: reason || copy.title,
      ariaLabel: reason ? `${copy.label}. ${COPY.unavailable.prefix}: ${reason}` : undefined,
      reason,
      current: Boolean(destination.surface) && destination.surface === state.surface,
    };
  };
  const pmName = String(state.pmName || "").trim();
  const entries = HEADER_DESTINATIONS.map(destination => {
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
    } else if (destination.kind === "menu") {
      view.items = HEADER_MENU.map(entry);
    }
    return view;
  });
  return {
    brand: COPY.brand,
    device: state.device,
    project: state.project,
    navLabel: COPY.navLabel,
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
    pmName: "", pmAvatar: null, decisions: null, decisionsAtLeast: 0, device: "", project: null, unread: 0, unreadDecisions: 0, unreadHasError: false, notificationsOpen: false, surface: null, version: "",
  };
  const model = createUiStateStore(chromeView(state, handlers));
  const set = patch => {
    state = { ...state, ...patch };
    model.update(() => chromeView(state, handlers));
  };
  const mount = (name, container, props = {}) => {
    mountIsland(name, container, { ...props, store: model, onChoose: id => handlers[id]?.() });
    return container;
  };
  return {
    // A page that ships the header and footer skeleton in its HTML mounts
    // only the parts that change.
    mountNav: container => mount("app-header-nav", container, { teamHost: document.getElementById("app-head-team") }),
    mountContext: container => mount("app-header-context", container),
    mountFooterPm: container => mount("app-footer-pm", container),
    // Any other page gets the whole header and footer to place around its content.
    // `theme` (a store and a setter) adds the theme switch to the header.
    mountPage: ({ theme } = {}) => ({
      header: mount("app-header", createDetachedIslandContainer(document), { theme }),
      footer: mount("app-footer", createDetachedIslandContainer(document)),
    }),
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
