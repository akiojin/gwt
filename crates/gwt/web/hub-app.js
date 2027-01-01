import { createCloseProjectController } from "./close-project-confirm-modal.js";
import { createChatNotices, noticeMark } from "./chat-notices.js";
import { NOT_SENT, whileDisconnected } from "./connection-overlay.js";
import { projectAutonomyOperation } from "./project-autonomy.js";
import { createDetachedIslandContainer, createPageMain, focusTerminal, focusWhenShown, keepKeyboardOnScreen, markPageView, mountIsland, placeIslandContainer, projectAutonomyState, replacePage, writeTerminal } from "./react/islands.js";
// The page served at `/` (Issue #4538 AC-3, Issue #7639). It has three views
// and is never a workspace, dashboard, or tab strip:
// - Home: the conversation with the Project Manager. It shows no project
//   contents (design items 5 and 46).
// - Projects: the list of Projects — each one a name that opens it in its own
//   browser tab — with the way to add one below it
//   (Issue #8079). Every Project entry is a real, path-free link.
// - Setup: the first-run setup (Issue #7731). It opens by itself while this
//   machine still needs it, and from Settings at any time.
// - Open: choosing a project and what gwt found in it, before it starts.
// - Environments: the execution environments and accounts of this machine
//   (Issue #7648 AC-7), the same screen a project page opens from its header.
import { createFolderPickerController } from "./folder-picker.js";
import { createScreenHistory } from "./screen-history.js";
import { HUB_DECISIONS_URL_PATH, HUB_LAST_VIEW, HUB_TALK_URL_PATH, HUB_URL_PATH, projectSessionUrlPath, projectUrlPath, readLastPlace, readLastProject, routeWebSocketUrl } from "./frontend-route.js";
import { formatClockTime } from "./time-format.js";
import { createAllNotices } from "./all-notices.js";
import { projectDisplayName } from "./project-page-metadata.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createAppChrome } from "./app-chrome.js";
import { createBrowserEnv, createThemeManager } from "./theme-manager.js";
import { createThemeToggleModel } from "./theme-toggle.js";
import { installShortcuts } from "./shortcuts.js";
import { createHomeConversation } from "./home-conversation.js";
import { createHubMachineScreens } from "./hub-machine-screens.js";
import { createNoticeCards } from "./notice-list.js";
import { createNoticeStack } from "./toast-host.js";
import { createFirstRunSetup, firstRunSetupUrlPath } from "./first-run-setup.js";
import { createInitialSetup } from "./initial-setup.js";
import { createGithubApps } from "./github-apps.js";
import { createGithubSignIn } from "./github-sign-in.js";
import { NO_SUPPORTED_AGENTS, createSupportedAgents, supportedAgentMaintained, agentVersionsListed, supportedAgentsListed } from "./supported-agents.js";
import { createRegistrationNotice } from "./registration-notice.js";
import { createProjectsFolder } from "./projects-folder.js";
import { createOpenProject, isOpenProjectRequest } from "./open-project.js";
import { createProjectListNow } from "./project-list-now.js";
import { createAgentTools } from "./agent-tools.js";
import { createConfirmSheet } from "./confirm-sheet.js";
import { createExecutionEnvironments } from "./execution-environments.js";
import { createProviderUsageSurface } from "./provider-usage-surface.js";

// The view a `/?view=…` link opens; anything else is Home.
const HUB_VIEWS = Object.freeze(["home", "projects", "setup", "environments", "open", "notifications", "settings", "updates", "logs"]);
// Issue #8079: the Projects search appears once the list is this long.
const SEARCH_MIN_PROJECTS = 8;
// What was asked for with no project open: a project's page shows it.
const NEEDS_PROJECT = "Open a project first. This screen belongs to a project.";

const HEALTH_LABELS = Object.freeze({ healthy: "Ready", wedged: "Wedged", degraded: "Unavailable" });
// A project as the page names it. Its path never goes there.
const entry = project => ({ key: project.project_key || null, name: projectDisplayName(project),
  href: project.project_key ? projectUrlPath(project.project_key) : null });

// The account sign-in terminal. xterm loads on first use: the Hub does not
// draw terminals otherwise.
const XTERM_MODULE = "/assets/xterm/xterm.mjs";
function decodeBase64(base64) {
  return Uint8Array.from(atob(base64), value => value.charCodeAt(0));
}
function openLoginTerminal(doc, element, onData) {
  let terminal = null;
  let input = null;
  let disposed = false;
  const pending = [];
  import(XTERM_MODULE).then(({ Terminal }) => {
    if (disposed) return;
    const fontFamily = doc.defaultView.getComputedStyle(doc.documentElement).getPropertyValue("--font-mono").trim();
    terminal = new Terminal({ cols: 80, rows: 24, fontSize: 13, scrollback: 0, ...(fontFamily ? { fontFamily } : {}) });
    terminal.open(element);
    focusTerminal(terminal);
    input = terminal.onData(onData);
    for (const data of pending.splice(0)) writeTerminal(terminal, decodeBase64(data));
  }).catch(error => doc.defaultView.console?.warn?.("[gwt hub] login terminal failed to load", error));
  return {
    appendOutput: data => (terminal ? writeTerminal(terminal, decodeBase64(data)) : pending.push(data)),
    dispose: () => {
      disposed = true;
      input?.dispose();
      terminal?.dispose();
    },
  };
}

// What an open sign-in to GitHub looks at first.
const GITHUB_SIGN_IN_EVENT_KINDS = new Set([
  "pool_account_login_started",
  "pool_account_login_output",
  "pool_account_login_finished",
  "setup_checks",
  "first_run_setup_error",
]);

// What the setup in two steps waits for.
const SETUP_EVENT_KINDS = new Set([
  "setup_checks",
  "first_run_setup_error",
  "supported_agent_maintenance",
  "execution_environments",
  "execution_environment_error",
  "pool_account_login_started",
  "pool_account_login_output",
  "pool_account_login_finished",
]);

// What opening a project waits for.
const OPEN_EVENT_KINDS = new Set([
  "project_inspected",
  "project_inspection_step",
  "project_folders",
  "github_repository_search_results",
  "github_repository_search_error",
  "clone_project_progress",
  "clone_project_done",
  "clone_project_error",
  "project_opened",
  "project_open_error",
]);

// What the list of projects says about all of them.
const NOW_EVENT_KINDS = new Set(["today", "side_list", "provider_usage", "machine_settings"]);

const HUB_RESULT_KINDS = new Set([
  "hub_state",
  "orphan_daemon_result",
  "project_start_refused",
  "issue_monitor_toast",
  "project_open_error",
  "project_opened",
]);

function createHubApp({ document: doc, window: win, signal, open, gwtAnswered = () => {}, touched, setVersion, setConnection, setPm = () => {}, setActiveSurface = () => {}, setNotice = () => {}, setDevice = () => {}, setWaiting = () => {}, setNotifications = () => {}, receiveSideList = () => {}, side, setUpdate = () => {}, themeManager = null }) {
  let projectNotes = new Map();
  // The closed project a person took off the list last.
  let takenOff = null;
  let catalog = { app_version: "", projects: [], recent_projects: [] };
  let socket = null;
  let reconnectTimer = null;
  let queued = [];
  // The navigation takes each change whole; its own store draws the rows.
  const sideListEvents = createUiStateStore(null);
  sideListEvents.subscribe(event => event, event => { if (event) receiveSideList(event); });
  const now = createProjectListNow({ send });
  const nowEvents = createUiStateStore(null), updates = createUiStateStore(null);
  nowEvents.subscribe(event => event, event => { if (event) now.receive(event); });
  // Another gwt is out, or this one is the newest. A failed check says neither.
  updates.subscribe(event => event, event => { if (event) setUpdate(event.state === "available" ? event.latest : null); });
  side.subscribe(state => state.projects, () => now.setProjects(side.read()));
  const catalogResults = createUiStateStore(null);
  const openResults = createUiStateStore(null);
  const machineResults = createUiStateStore(null);
  const bypassQuestions = createUiStateStore(null);

  // `data-hub` marks the page; the picker is the Projects view inside it.
  const root = createPageMain(doc, "gwt-hub-page");
  // While the connection is down this page can still be read. The chat says so
  // and the navigation marks it; the first setup has neither, so it says it itself.
  const said = createUiStateStore({ offline: "", opened: null, error: "", needs: "" });
  const page = createUiStateStore({ shown: false, search: null,
    open: { rows: [], total: 0 }, closed: { rows: [], total: 0 }, orphans: [] });
  const notices = createChatNotices({ setTimeoutFn: (run, delay) => win.setTimeout(run, delay), clearTimeoutFn: timer => win.clearTimeout(timer) });
  const drawOffline = () => {
    const lost = notices.store.read().live.find(({ id }) => id === "connection");
    said.update(state => ({ ...state, offline: lost && view === "setup" ? `${lost.title}. ${lost.text}` : "" }));
  };
  notices.store.subscribe(state => state.live, live => { drawOffline(); setNotice(noticeMark(live)); });

  // Which screen the folder being chosen is for.
  let folderFor = null;
  const beginFolder = asker => {
    const begun = picker.begin("clone_parent");
    if (begun) folderFor = asker;
    return begun;
  };
  const picker = createFolderPickerController({
    send,
    onChange: (pending, message) => {
      if (!pending) {
        openProject.folderChosen(null);
        projectsFolder.folderChosen(null, message);
      }
      showError(message);
    },
    onSelected: event => (folderFor === "setup" ? projectsFolder : openProject).folderChosen(event.path),
  });

  const home = createHomeConversation({
    document: doc, window: win, send, notices, side,
    onPmChange: setPm,
    onProjectsChange: notes => { projectNotes = new Map(notes.map(note => [note.key, note])); render(); setWaiting(Object.fromEntries(notes.map(note => [note.key, note.waiting]))); },
    onAddProject: openFrom,
    onOpenProjects: () => showView("projects"),
    onNoticeAction: id => {
      if (id === "pm-accounts") showView("environments");
      else if (id === "open-projects") showView("projects");
      else if (id === "github-sign-in" || id === "github-permission") githubSignIn.start(id === "github-permission");
    },
  });
  const selectPmLook = state => state.pmLook;
  side.subscribe(selectPmLook, home.setPmLook);
  const githubSignIn = createGithubSignIn({
    document: doc, send, onProblem: problem => notices.setGithubSignIn(problem),
    openLoginTerminal: (element, onData) => openLoginTerminal(doc, element, onData),
  });
  // What belongs to this sign-in alone stops here; the rest goes on to the
  // setup and the accounts.
  const githubSignInEvents = createUiStateStore(null);
  githubSignInEvents.subscribe(event => event, event => {
    if (!event || githubSignIn.receive(event) || setup.receive(event)) return;
    receiveEnvironments(event);
  });
  const homeView = home.element;
  let view = "home", placed = null;
  // `/?view=decisions` is Home narrowed to what waits for the user.
  const decisionsRoute = new URL(win.location.href).searchParams.get("view") === "decisions";
  // Read before this page counts as the last place itself.
  let lastPlace = new URL(win.location.href).searchParams.get("view") === HUB_LAST_VIEW ? readLastPlace(win) : null;
  const setup = createFirstRunSetup({
    document: doc, send,
    onAddProject: openFrom,
    onHome: () => showView("home"),
    // A machine that cannot start work yet lands on its setup.
    onRequired: needed => { if (needed) showView("setup"); },
  });
  // The same setup in two steps, for a machine that uses the overall Project
  // Manager. Which one shows follows the machine, never a choice on the page.
  const setupEvents = createUiStateStore(null);
  const changeNotice = createDetachedIslandContainer(doc);
  const registrationNotice = createRegistrationNotice({ container: changeNotice, send });
  machineResults.subscribe(event => event, event => { if (event) registrationNotice.receive(event); });
  bypassQuestions.subscribe(event => event, event => { if (event) registrationNotice.receive(event); });
  // It came while this page is open: gwt may have something to say about it.
  const overallPm = createUiStateStore(null);
  let overallPmWas = null;
  overallPm.subscribe(on => on, on => {
    if (on && overallPmWas !== true) send({ kind: "get_machine_settings" });
    overallPmWas = on;
  });
  const projectsFolder = createProjectsFolder({ send, chooseFolder: () => beginFolder("setup") });
  const githubApps = createGithubApps({ document: doc, window: win, send, signal });
  const githubAppsReplies = createUiStateStore(null);
  githubAppsReplies.subscribe(reply => reply, reply => { if (reply) githubApps.received(reply); });
  const initialSetup = createInitialSetup({
    document: doc, send, events: setupEvents,
    onHome: () => showView("home"),
    openLoginTerminal: (element, onData) => openLoginTerminal(doc, element, onData),
    projectsFolder, githubApps,
  });
  const { element: earlierSetupView } = setup;
  const { element: initialSetupView } = initialSetup;
  const setupView = createDetachedIslandContainer(doc);
  const drawSetup = twoSteps => {
    placeIslandContainer(earlierSetupView, twoSteps ? null : setupView, setupView);
    placeIslandContainer(initialSetupView, twoSteps ? setupView : null, setupView);
  };
  drawSetup(false);
  // A new machine sees nothing but its setup.
  let setupOnly = false;
  const setupSnapshots = createUiStateStore(null);
  setupSnapshots.subscribe(snapshot => snapshot, snapshot => {
    if (!snapshot) return;
    const twoSteps = initialSetup.applyView(snapshot);
    drawSetup(twoSteps);
    setupOnly = twoSteps && Boolean(snapshot.needs_setup);
    markView();
  });
  // Issue #7648 AC-7: the execution environments screen. Its definitions,
  // the usage snapshot and the tool catalog reach this page as they reach a
  // project page; nothing here is project-scoped, so it has no priority list.
  const { applyProviderUsageUi, getAccountUsage, usageModel } = createProviderUsageSurface({ renderWorkspaceWindows: () => {} });
  const supportedAgentsModel = createUiStateStore(NO_SUPPORTED_AGENTS);
  const supportedAgents = createSupportedAgents({ send, model: supportedAgentsModel });
  const environmentDefinitions = createUiStateStore({ view: null, refusal: null, look: null });
  const poolLoginEvents = createUiStateStore(null);
  const { applyAgentBackendsReceiveEvent, applyCustomAgentsReceiveEvent, ...agentTools } = createAgentTools({ send, confirm: createConfirmSheet({ document: doc }).ask });
  const environments = createExecutionEnvironments({
    agentTools,
    document: doc, projectUrl: projectUrlPath, taskUrl: (key, issue) => projectSessionUrlPath(key, { issue }), usageModel, supportedAgents, getAccountUsage, send,
    definitionsModel: environmentDefinitions,
    loginEventModel: poolLoginEvents,
    openLoginTerminal: (element, onData) => openLoginTerminal(doc, element, onData),
    onSetUsageCollection: (provider, enabled) => {
      if (provider === "claude_code") send({ kind: "set_claude_account_usage_enabled", enabled });
    },
  });
  const environmentsView = environments.element;
  // gwt's settings, its updates and a report about it need no project.
  const machineEvents = createUiStateStore(null);
  const machine = createHubMachineScreens({
    document: doc, window: win, signal, send, events: machineEvents, side, themeManager, projectsFolder, githubApps,
    openEnvironments: part => { showView("environments"); environments.open(part); },
    openHome: () => openHome(),
    showSettings: () => showView("settings"),
    showUpdates: () => showView("updates"),
    showLogs: () => showView("logs"),
    onVersion: latest => setUpdate(latest),
    sideChanges: listener => sideListEvents.subscribe(event => event, listener),
  });
  // Answers to the screen's requests and the broadcasts it is drawn from.
  function receiveEnvironments(event) {
    switch (event?.kind) {
      case "execution_environments":
        environmentDefinitions.update(state => ({ ...state, view: event.view }));
        return true;
      case "model_server_look":
        environmentDefinitions.update(state => ({ ...state, look: event }));
        return true;
      case "execution_environment_error":
        environmentDefinitions.update(state => ({ ...state, refusal: { message: event.message } }));
        return true;
      case "pool_account_login_started":
      case "pool_account_login_output":
      case "pool_account_login_finished":
        // A sign-in opened by the setup is not the environments screen's.
        if (view !== "setup") poolLoginEvents.update(() => event);
        return true;
      case "provider_usage":
        applyProviderUsageUi({
          accounts: event.accounts || [],
          sessions: (event.sessions || []).filter(session => session.active !== false),
          consumption: event.consumption || [],
          providers: event.providers || [],
        });
        return true;
      case "supported_agent_list":
        supportedAgentsModel.update(state => supportedAgentsListed(state, event));
        return true;
      case "supported_agent_maintenance":
        supportedAgentsModel.update(state => supportedAgentMaintained(state, event));
        return true;
      case "agent_versions":
        supportedAgentsModel.update(state => agentVersionsListed(state, event));
        return true;
      case "custom_agent_list":
      case "custom_agent_saved":
      case "custom_agent_deleted":
      case "custom_agent_error":
      case "backend_connection_result":
        applyCustomAgentsReceiveEvent(event);
        return true;
      case "agent_backend_list":
      case "agent_backend_saved":
      case "agent_backend_deleted":
      case "agent_backend_error":
        applyAgentBackendsReceiveEvent(event);
        return true;
      default:
        return false;
    }
  }
  const openEvents = createUiStateStore(null);
  const openProject = createOpenProject({
    document: doc, send, events: openEvents, definitions: environmentDefinitions,
    chooseFolder: () => beginFolder("open"),
    projectUrl: projectUrlPath,
    onKnown: key => open(`${projectUrlPath(key)}?view=chat`),
    // On to the project's own page and the chat with its PM, or a notice for
    // someone who is on another screen by now. Before its folder changes, that
    // page asks first.
    onOpened(project, { changesLayout }) {
      if (view === "open") open(`${projectUrlPath(project.project_key)}${changesLayout ? "" : "?view=chat"}`);
      else showNotice(project);
    },
  });
  const { element: openView } = openProject;
  // The bell and the notices of every project.
  let bell = { count: 0, decisions: 0, hasError: false }, beforeNotices = "home";
  const showBell = () => setNotifications({ ...bell, open: view === "notifications" });
  const allNotices = createAllNotices({
    document: doc, send,
    projectName: key => projectDisplayName(catalog.projects.find(project => project.project_key === key) ?? {}, ""),
    open: notice => {
      if (!notice.project_key) { openInProject("updates"); return; }
      const target = { issue: notice.issue_number, window: notice.window_id };
      open(target.issue || target.window ? projectSessionUrlPath(notice.project_key, target)
        : `${projectUrlPath(notice.project_key)}?view=issues`);
    },
    openSettings: () => openSettings(),
    onCount: next => { bell = next; showBell(); },
  });
  // A question, finished work and a failed agent show in the corner here too
  // (notification-toast-center FR-040). None covers the list that has them.
  const cards = createNoticeStack(doc, doc.getElementById("operator-notice-stack") || doc.body);
  createNoticeCards({
    list: allNotices.list, includes: () => true, dismiss: cards.dismiss,
    show: (card, [notice, ...more]) => {
      if ([notice, ...more].some(({ category }) => category === "decision")) machine.decisionArrived();
      if (view === "notifications" || setupOnly) return;
      if (more.length) { cards.push({ ...card, source: "", onActivate: () => { if (view !== "notifications") toggleNotices(); } }); return; }
      const project = notice.project_key && catalog.projects.find(entry => entry.project_key === notice.project_key);
      cards.push({ ...card, source: [project && projectDisplayName(project), notice.issue_number && `#${notice.issue_number}`].filter(Boolean).join(" "),
        onActivate: () => allNotices.activate(notice.id) });
    },
  });
  const noticeChanges = createUiStateStore(null);
  noticeChanges.subscribe(event => event, event => { if (event) allNotices.receive(event); });
  doc.addEventListener("keydown", event => {
    if (event.key === "Escape" && !event.defaultPrevented && view === "notifications") toggleNotices();
  }, { signal });
  // Beside the conversation a file goes nowhere; the browser would leave gwt to open it.
  for (const kind of ["dragover", "drop"]) {
    doc.addEventListener(kind, event => {
      if (event.defaultPrevented || !Array.from(event.dataTransfer?.types ?? []).includes("Files")) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = "none";
    }, { signal });
  }
  const projectsView = createDetachedIslandContainer(doc), noticesView = createDetachedIslandContainer(doc);
  placeIslandContainer(noticesView, root);
  placeIslandContainer(changeNotice, root);
  machine.mountNotificationOffer(doc.getElementById("operator-notice-stack") || doc.body);
  const VIEWS = Object.entries({ home: homeView, projects: projectsView, setup: setupView,
    environments: environmentsView, open: openView, notifications: allNotices.element,
    settings: machine.settings, updates: machine.updates, logs: machine.logs });

  function showTools() {
    showView("environments");
    environments.open("tools");
  }

  // Home fills the screen and scrolls its own timeline.
  function markView() { markPageView(root, view, { chat: view === "home", setup: setupOnly }); }

  const places = createScreenHistory({ window: win, ...(touched && { touched }), show: place => showView(place.screen) });

  function showView(next) {
    const before = placed, keepKeyboard = keepKeyboardOnScreen(doc);
    // "Opened …" was read once another screen is chosen.
    said.update(state => state.needs || state.opened && next !== view ? { ...state, needs: "", opened: null } : state);
    if (next !== view) takenOff = null;
    placed = view = HUB_VIEWS.includes(next) ? next : "home";
    markView();
    drawOffline();
    for (const [name, element] of VIEWS) placeIslandContainer(element, name === view ? root : null, root);
    page.update(state => ({ ...state, shown: view === "projects" }));
    now.show(view === "projects");
    allNotices.setShown(view === "notifications");
    machine.setShown(view);
    openProject.setShown(view === "open");
    if (view === "notifications" && before !== view) beforeNotices = before ?? "home";
    showBell();
    if (view === "open" && before !== view) send({ kind: "get_execution_environments" });
    if (before && before !== view) keepKeyboard();
    if (view !== "setup") initialSetup.leave();
    // An account can have a question by now, most of all one that was just
    // signed in.
    if (before && before !== view && (view === "home" || ["setup", "environments"].includes(before))) send({ kind: "get_machine_settings" });
    if (view === "environments" && before !== view) {
      environments.open("environments");
      send({ kind: "list_supported_agents" });
      environments.reload();
    } else if (before === "environments" && before !== view) {
      environments.closeLogin(false);
    }
    // "Needs you" on an address of its own names itself.
    setActiveSurface(view === "open" ? "projects" : view, decisionsRoute && view === "home" ? null : view);
    // The first setup is left by finishing it.
    if (view !== "setup") places.seen({ screen: view });
  }

  const closeController = createCloseProjectController({
    document: doc, send, signal, onError: showError,
    onClosed: (projectKey) => {
      send({ kind: "frontend_ready" });
    },
  });

  // What a row says under the name: the last thing said with its PM, who waits
  // and how much runs. Home's own read brings it, so the list asks for nothing.
  function factsOf(project) {
    const note = projectNotes.get(project.project_key), working = project.autonomy?.active_agents, queued = project.autonomy?.queued_tasks;
    return [
      note?.said ? ["said", note.said] : null,
      note?.said && Number.isFinite(Date.parse(note.at)) ? ["at", `Last message ${formatClockTime(note.at).text}`] : null,
      note ? note.waiting === null ? ["unknown", "Decisions unavailable"]
        : note.waiting > 0 ? ["waiting", `${note.waiting} ${note.waiting === 1 ? "needs" : "need"} you`] : null : null,
      Number.isSafeInteger(working) ? ["working", `${working} working`] : null,
      queued > 0 ? ["queued", `${queued} queued`] : null,
    ].filter(Boolean);
  }

  // Issue #8079 AC-2: an open Project is listed once, under Open.
  function closedProjects() {
    const openKeys = new Set(catalog.projects.map(project => project.project_key));
    return catalog.recent_projects.filter(project => !project.project_key || !openKeys.has(project.project_key));
  }

  function render() {
    const closed = closedProjects(), lines = [...closed];
    // Its line stands where it was once it is gone from the list.
    if (takenOff && ![...catalog.projects, ...closed].some(project => project.project_key === takenOff.project_key)) lines.splice(takenOff.place, 0, takenOff);
    const searchable = catalog.projects.length + closed.length >= SEARCH_MIN_PROJECTS;
    page.update(state => {
      const search = searchable ? state.search ?? "" : null, needle = (search ?? "").trim().toLowerCase();
      // A closed project is found by its path too, which the page never shows.
      const found = all => needle
        ? all.filter(item => [projectDisplayName(item), item.path || ""].some(text => text.toLowerCase().includes(needle))) : all;
      return { ...state, search,
        open: { total: catalog.projects.length, rows: found(catalog.projects).map(project => ({ ...entry(project), facts: factsOf(project), autonomy: project.autonomy ?? null,
          health: project.owner_health ? { state: project.owner_health.state, label: project.owner_health.record_repair ? "Needs you" : HEALTH_LABELS[project.owner_health.state] || "Connecting",
            detail: project.owner_health.detail || "" } : null })) },
        closed: { total: lines.length, rows: found(lines).map(project => ({ ...entry(project), off: Boolean(project.off), gone: Boolean(project.folder_gone),
          opened: Number.isFinite(Date.parse(project.opened_at)) ? `Last opened ${formatClockTime(project.opened_at).text}` : "" })) },
        // One the search leaves out keeps its place here: it was tried or not.
        orphans: (catalog.orphan_daemons || []).map((project, _, all) => ({ ...entry(project), shown: found(all).includes(project), detail: project.detail, token: project.observation_token || null,
          retried: state.orphans.some(before => before.retried && before.token === project.observation_token) })) };
    });
  }

  // project-list-screen FR-018: the list alone changes, so the line of the
  // project says so in its place and offers to undo it.
  function setListed(key, listed) {
    const closed = closedProjects(), place = closed.findIndex(project => project.project_key === key);
    if (send({ kind: "set_closed_project_listed", project_key: key, listed }) !== "sent") return;
    // What was pressed goes away; its answer to the press takes the keyboard.
    focusWhenShown(doc, listed ? `[data-project-row="${key}"] a` : `[data-off-list="${key}"] button`);
    takenOff = listed ? null : { ...closed[place], place, off: true };
    render();
  }

  // Issue #7728: the Hub list and Settings show the same stop/start surface.
  const setRunning = (key, ...how) => projectAutonomyOperation({ onForceStopResult: showError,
    send: (running, force_stop, automatic, now) => send({ kind: "set_project_autonomy", project_key: key, running, ...(force_stop && { force_stop }), ...(automatic && { automatic }), ...(now && { now }) }),
  })(...how);
  mountIsland("hub-notices", noticesView, { store: said, onDismissError: () => showError(""), onOpen: () => said.update(state => ({ ...state, opened: null })) });
  mountIsland("hub-projects", projectsView, { store: page, side, now: now.store, actions: {
    setRunning,
    // How many tasks run at once is one of gwt's settings.
    changeAtOnce: () => openInProject("task-settings"),
    search(text) { page.update(state => ({ ...state, search: text })); render(); },
    openFolder: () => openFrom("folder"),
    close: key => closeController.request(key, { projectWide: true }),
    setListed,
    // One try for each look at a project that did not finish.
    retry(token) {
      page.update(state => ({ ...state, orphans: state.orphans.map(project => project.token === token ? { ...project, retried: true } : project) }));
      send({ kind: "reap_orphan_daemon", observation_token: token });
    },
    checkOrphans: () => send({ kind: "refresh_orphan_daemons" }),
    openProject: () => openFrom(),
  } });

  function showNotice(project) {
    said.update(state => ({ ...state, opened: entry(project) }));
  }

  function showError(message) {
    said.update(state => ({ ...state, error: message || "" }));
  }

  function receiveCatalog(hub) {
    catalog = {
      app_version: hub?.app_version || "",
      projects: Array.isArray(hub?.projects) ? hub.projects : [],
      recent_projects: Array.isArray(hub?.recent_projects) ? hub.recent_projects : [],
      orphan_daemons: Array.isArray(hub?.orphan_daemons) ? hub.orphan_daemons : [],
    };
    setVersion(catalog.app_version ? `v${catalog.app_version}` : "");
    machine.setCurrentVersion(catalog.app_version);
    gwtAnswered(catalog.app_version);
    if (catalog.projects.some(project => project?.project_key)) said.update(state => state.needs ? { ...state, needs: "" } : state);
    render();
    allNotices.refresh();
    notices.setAutomaticOff(catalog.projects.filter(project => !["running", "unknown"].includes(projectAutonomyState(project.autonomy).state)).map(project => projectDisplayName(project)), catalog.projects.length);
    home.receiveCatalog({ open: catalog.projects.length, recent: catalog.recent_projects.length });
  }

  catalogResults.subscribe(state => state, hub => {
    if (!hub) return;
    setDevice(hub.device_name);
    initialSetup.setComputer(hub.device_name);
    notices.setGithubLimit(hub.github_limit);
    notices.setGithubSignIn(hub.github_sign_in);
    receiveCatalog(hub);
    returnToLastPlace(hub.projects);
  });

  // A project that was closed since then is not opened again: Home stays.
  function returnToLastPlace(projects) {
    const place = lastPlace;
    lastPlace = null;
    if (place?.url && !setupOnly && projects?.some(project => project.project_key === place.projectKey)) open(place.url, { replace: true });
  }

  openResults.subscribe(state => state, result => {
    if (!result) return;
    // An error of the open screen is said there.
    if (result.kind === "project_open_error" && isOpenProjectRequest(result.request_id)) return;
    if (result.kind === "project_opened") showNotice(result);
    else if (result.kind === "orphan_daemon_result" || result.kind === "project_start_refused") showError(result.message);
    else if (result.kind === "issue_monitor_toast") {
      showError("Something gwt did for the tasks failed. Open the project to see its tasks.");
    } else if (/not a git repository/i.test(result.message)) {
      showError("Home could not open this folder. It is not a Git repository. Choose a folder containing a Git repository.");
    } else {
      showError("Home could not open the project. Its folder is not available here. Check the folder and your access, then try again.");
    }
  });

  function receive(event) {
    // Other parts of this page read some of the same answers.
    machineEvents.update(() => ({ ...event }));
    if (NOW_EVENT_KINDS.has(event?.kind)) nowEvents.update(() => ({ ...event }));
    if (event?.kind === "update_state" && event.state !== "failed") updates.update(() => ({ ...event }));
    if (event?.kind === "side_list") { sideListEvents.update(() => ({ ...event })); return; }
    if (event?.kind === "notice_list") { noticeChanges.update(() => ({ ...event })); return; }
    // A refused answer says nothing of the overall Project Manager.
    if (event?.kind === "home_conversation" && event.pm !== undefined) overallPm.update(() => Boolean(event.all));
    if (event && picker.receive(event)) return;
    if (event && home.receive(event)) return;
    if (event?.kind === "github_apps") { githubAppsReplies.update(() => ({ ...event })); return; }
    if (event?.kind === "first_run_setup") setupSnapshots.update(() => ({ ...event.view }));
    if (OPEN_EVENT_KINDS.has(event?.kind)) openEvents.update(() => ({ ...event }));
    if (event?.kind === "projects_folder_look") { projectsFolder.looked(event); return true; }
    if (event?.kind === "bypass_notice") { bypassQuestions.update(() => event); return; }
    if (event?.kind === "machine_settings" && !event.only_tasks_at_once) {
      projectsFolder.receive(event);
      machineResults.update(() => event);
    }
    if (SETUP_EVENT_KINDS.has(event?.kind)) setupEvents.update(() => ({ ...event }));
    if (GITHUB_SIGN_IN_EVENT_KINDS.has(event?.kind)) { githubSignInEvents.update(() => ({ ...event })); return; }
    if (event && setup.receive(event)) return;
    if (event && closeController.receive(event)) return;
    if (receiveEnvironments(event)) return;
    if (!event || !HUB_RESULT_KINDS.has(event.kind)) return;
    if (event.kind === "issue_monitor_toast" && event.level === "error") {
      openResults.update(() => ({ ...event }));
    } else if (event.kind === "orphan_daemon_result" || event.kind === "project_start_refused") {
      openResults.update(() => ({ ...event }));
    } else if (event.kind === "hub_state") {
      catalogResults.update(() => ({ ...event.hub }));
    } else if (event.kind === "project_opened") {
      openResults.update(() => ({ ...event }));
    } else if (event.kind === "project_open_error") {
      openResults.update(() => ({ ...event }));
    }
  }

  function send(message) {
    if (signal.aborted) return "unavailable";
    const offline = whileDisconnected(message);
    if (offline !== "wait") {
      if (socket?.readyState === win.WebSocket.OPEN) {
        try { socket.send(JSON.stringify(message)); return "sent"; } catch { /* the connection just closed */ }
      }
      if (offline === "refuse-aloud") showError(NOT_SENT);
      return "unavailable";
    }
    if (socket && socket.readyState === win.WebSocket.OPEN) {
      socket.send(JSON.stringify(message));
      return "sent";
    }
    if (["confirm_close_project", "cancel_close_project", "preview_close_project", "load_home_conversation", "home_pm_send", "home_answer_decision", "home_defer_decision", "home_reopen_decision",
      "load_today", "home_message_move", "home_message_cancel", "start_overall_pm",
      // What a person pressed is not repeated later without them.
      "bug_report", "load_pm_overview", "pm_review", "standing_instructions", "update_notification_settings", "developer_mode",
      "get_first_run_setup", "save_first_run_setup", "get_setup_checks", "start_first_run_setup", "start_github_sign_in", "github_apps"].includes(message.kind)) return "unavailable";
    queued.push(message);
    return "queued";
  }

  function connect() {
    if (reconnectTimer) win.clearTimeout(reconnectTimer);
    reconnectTimer = null;
    setConnection("connecting");
    const connection = new win.WebSocket(routeWebSocketUrl(win.location.href, null));
    socket = connection;
    connection.addEventListener("open", () => {
      if (socket !== connection) return;
      setConnection("connected");
      notices.setConnected(true);
      connection.send(JSON.stringify({ kind: "frontend_ready" }));
      closeController.reconnect();
      home.connected();
      setup.connected();
      initialSetup.connected();
      githubApps.reconnected();
      projectsFolder.connected();
      connection.send(JSON.stringify({ kind: "get_machine_settings" }));
      openProject.connected();
      now.connected();
      machine.connected();
      environments.reconnected();
      for (const message of queued.splice(0)) connection.send(JSON.stringify(message));
    });
    connection.addEventListener("message", (message) => {
      if (socket !== connection) return;
      try {
        receive(JSON.parse(String(message.data)));
      } catch (receiveError) {
        win.console?.warn?.("[gwt hub] receive failed", receiveError);
      }
    });
    connection.addEventListener("close", () => {
      if (socket !== connection) return;
      setConnection("disconnected");
      notices.setConnected(false);
      closeController.connectionLost();
      home.connectionLost();
      setup.connectionLost();
      initialSetup.connectionLost();
      githubApps.connectionLost();
      githubSignIn.connectionLost();
      projectsFolder.connectionLost();
      openProject.connectionLost();
      now.connectionLost();
      machine.connectionLost();
      environments.connectionLost();
      picker.connectionLost();
      queued = queued.filter(({ kind }) =>
        !["select_clone_project_parent", "clone_project_start", "load_home_conversation", "home_pm_send", "home_answer_decision", "home_defer_decision", "home_reopen_decision", "load_today", "home_message_move", "home_message_cancel", "start_overall_pm"].includes(kind));
      reconnectTimer = win.setTimeout(connect, 1000);
    });
  }

  // Every way to add a project leads to the one screen that looks inside first.
  // `source` is where to choose from; without one it stays as it was left.
  function openFrom(source) {
    said.update(state => ({ ...state, opened: null, error: "", needs: "" }));
    showView("open");
    if (source) openProject.show(source);
  }

  function installTestBridge() {
    if (win.__gwtPlaywrightTestBridge !== true || win.__gwtPlaywrightTestBridgeInstalled === true) {
      return;
    }
    win.__gwtPlaywrightTestBridgeInstalled = true;
    win.addEventListener("__gwt_test_send", (event) => {
      if (typeof event?.detail?.kind === "string") send(event.detail);
    }, { signal });
    signal.addEventListener("abort", () => { win.__gwtPlaywrightTestBridgeInstalled = false; });
  }

  function openInitialAction() {
    const params = new URL(win.location.href).searchParams;
    const action = params.get("action");
    if (lastPlace) {
      win.history?.replaceState?.(win.history.state, "", HUB_URL_PATH);
      if (!lastPlace.projectKey) showView(lastPlace.screen);
      return;
    }
    showView(params.get("view"));
    if (params.get("focus") === "message") {
      win.history?.replaceState?.(win.history.state, "", HUB_URL_PATH);
      focusMessage();
    }
    if (params.get("from")) openProject.show(params.get("from"));
    // A Settings link opens the setup on the step it names.
    if (params.get("step")) {
      setup.showStep(params.get("step"));
    }
    // The menu bar's two entries.
    if (action === "open-folder") { openFrom("folder"); openProject.chooseFolder(); }
    else if (action === "clone") openFrom("github");
  }

  render();
  showView("home");
  // Some screens are served by a project page. With none open, the
  // Projects view is where one is opened; nothing is opened on the user's behalf.
  // With several open, a project's screen opens on the one last looked at.
  function openInProject(target) {
    const listed = catalog.projects.filter(entry => entry?.project_key);
    const last = readLastProject(win);
    const project = listed.find(entry => entry.project_key === last) || listed[0];
    if (!project && target === "bug") { machine.openBugReport(); return; }
    if (!project && ["settings", "updates"].includes(target)) { showView(target); return; }
    if (!project) {
      showView("projects");
      if (catalogResults.read()) said.update(state => ({ ...state, needs: NEEDS_PROJECT }));
      return;
    }
    open(`${projectUrlPath(project.project_key)}?view=${target}`);
  }
  // The bell brings the notices up, and a second press goes back.
  function toggleNotices() { showView(view === "notifications" ? beforeNotices : "notifications"); }
  // Settings open on the project looked at last, and here with none open.
  function openSettings() { openInProject("settings"); }
  // Home and the decisions list are one screen on two addresses.
  function openHome() {
    if (decisionsRoute) open(HUB_URL_PATH);
    else showView("home");
  }
  function focusMessage() { focusWhenShown(doc, ".gwt-home__draft"); }
  // The shared shortcuts (shortcuts.js). A project's screens open on its page.
  function runCommand(command) {
    if (setupOnly) return;
    const screen = { "open-tasks": "issues", "open-terminals": "terminals", "open-search": "index", "open-logs": "logs" }[command];
    if (screen) openInProject(screen);
    else if (command === "open-home") openHome();
    else if (command === "open-needs" && !decisionsRoute) open(HUB_DECISIONS_URL_PATH);
    else if (command === "open-settings") openSettings();
    else if (command === "open-project") openFrom();
    else if (command === "talk-to-pm") {
      if (decisionsRoute) open(HUB_TALK_URL_PATH);
      else { openHome(); focusMessage(); }
    }
  }
  // A project takes over the page. `signal` has ended by now: nothing is sent.
  function leave() {
    places.dispose();
    if (reconnectTimer) win.clearTimeout(reconnectTimer);
    const connection = socket;
    socket = null;
    queued = [];
    connection?.close();
    initialSetup.leave();
    githubSignIn.connectionLost();
    machine.setShown("home");
    environments.dispose();
    home.dispose();
    cards.dispose?.();
  }
  return { root, runCommand, leave, openInProject, openSettings, openHome, toggleNotices, closeModal: closeController.modal, dialogs: [githubApps.element, githubSignIn.element], connect, receive, send, installTestBridge, openInitialAction, showView, home, setup, homeUrl: HUB_URL_PATH };
}

// Given a `chrome`, the page lends its frame and may take it back (`signal`).
export function mountHubApp({ window: win, document: doc, chrome: frame = createAppChrome({ document: doc }),
  signal = new AbortController().signal, open = (url, { replace = false } = {}) => (replace ? win.location.replace(url) : win.location.assign(url)), gwtAnswered, place = null, touched }) {
  doc.title = "gwt — Home";
  // Issue #7740: this page shares the header and footer; the version lives in
  // the footer. Issue #7639: the header's PM entry is Home and its Projects
  // entry is the picker.
  let app = null;
  const chrome = frame.show({ signal, currentKey: null, handlers: {
    pm: () => app?.openHome(),
    projects: () => app?.showView("projects"),
    open: () => app?.showView("open"),
    environments: () => app?.showView("environments"),
    settings: () => app?.openSettings(),
    notifications: () => app?.toggleNotices(),
    // The numbers in the bar at the foot.
    tasksAtWork: () => {
      const { counts } = chrome.side.read();
      if (counts?.url) open(counts.url);
      else app?.openInProject("issues");
    },
    // These are served by a project's page.
    ...Object.fromEntries(["updates", "bug"].map(screen => [screen, () => app?.openInProject(screen)])),
  } });
  // Mock v4: the theme is chosen from the header on every page.
  const themeManager = createThemeManager(createBrowserEnv(doc, win), { signal });
  const page = chrome.mountPage({ theme: createThemeToggleModel(themeManager) });
  // The dialogs of this page put themselves into the emptied body, and stay
  // there beside the corner the cards show in.
  replacePage(doc, "route-body", [doc.getElementById("operator-notice-stack")].filter(Boolean));
  app = createHubApp({ window: win, document: doc, signal, open, gwtAnswered, touched, setVersion: chrome.setVersion, setConnection: chrome.setConnection,
    setPm: chrome.setPm, setActiveSurface: chrome.setActiveSurface, setNotice: chrome.setNotice, setDevice: chrome.setDevice,
    setWaiting: chrome.setWaiting, setNotifications: chrome.setNotifications, receiveSideList: chrome.receive, side: chrome.side, setUpdate: chrome.setUpdate, themeManager });
  const shortcuts = createDetachedIslandContainer(doc);
  const dialogs = [...new Set([...app.dialogs, ...doc.body.children])];
  replacePage(doc, "route-body", [page.header, page.side, app.root, app.closeModal, page.footer, page.tabs, shortcuts, ...dialogs]);
  installShortcuts({ document: doc, signal, container: shortcuts, hub: true,
    run: command => (command === "toggle-navigation" ? chrome.toggleNavigation() : app.runCommand(command)) });
  // Run once after mounting, before connecting: picker requests queue behind
  // frontend_ready, while reconnect only re-establishes the Hub connection.
  // Back or Forward came to one of its screens (gui-full-refresh FR-010).
  if (place?.screen) app.showView(place.screen);
  else app.openInitialAction();
  app.installTestBridge();
  app.connect();
  return app;
}
