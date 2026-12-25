import { createCloseProjectController } from "./close-project-confirm-modal.js";
import { CONNECTION_OVERLAY_GRACE_MS } from "./connection-overlay.js";
import { createProjectAutonomyControl } from "./project-autonomy.js";
// The page served at `/` (Issue #4538 AC-3, Issue #7639). It has three views
// and is never a workspace, dashboard, or tab strip:
// - Home: the conversation with the Project Manager. It shows no project
//   contents (design items 5 and 46).
// - Projects: the list of Projects — each one a name that opens it in its own
//   browser tab — with adding a Project (Open Folder, Clone) as one group
//   below it (Issue #8079). Every Project entry is a real, path-free link.
// - Setup: the first-run setup (Issue #7731). It opens by itself while this
//   machine still needs it, and from Settings at any time.
// - Open: choosing a project and what gwt found in it, before it starts.
// - Environments: the execution environments and accounts of this machine
//   (Issue #7648 AC-7), the same screen a project page opens from its header.
import { renderProjectCloneModal, createFolderPickerController, createOpenProjectPathForm } from "./project-clone-modal.js";
import { HUB_URL_PATH, projectUrlPath, readLastProject, routeWebSocketUrl } from "./frontend-route.js";
import { formatClockTime } from "./time-format.js";
import { projectDisplayName } from "./project-page-metadata.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createAppChrome } from "./app-chrome.js";
import { createBrowserEnv, createThemeManager } from "./theme-manager.js";
import { createThemeToggleModel } from "./theme-toggle.js";
import { createHomeConversation } from "./home-conversation.js";
import { createHomeTasks } from "./home-tasks.js";
import { createFirstRunSetup, firstRunSetupUrlPath } from "./first-run-setup.js";
import { createCrewSettings } from "./crew-settings.js";
import { createInitialSetup } from "./initial-setup.js";
import { createGithubApps } from "./github-apps.js";
import { NO_SUPPORTED_AGENTS, createSupportedAgents, supportedAgentMaintained, supportedAgentsListed } from "./supported-agents.js";
import { createProjectsFolder } from "./projects-folder.js";
import { createOpenProject, isOpenProjectRequest } from "./open-project.js";
import { createExecutionEnvironments } from "./execution-environments.js";
import { createProviderUsageSurface } from "./provider-usage-surface.js";

// The view a `/?view=…` link opens; anything else is Home.
const HUB_VIEWS = Object.freeze(["home", "tasks", "projects", "setup", "environments", "open", "agents"]);
// Issue #8079: the Projects search appears once the list is this long.
const SEARCH_MIN_PROJECTS = 8;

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
    terminal.focus();
    input = terminal.onData(onData);
    for (const data of pending.splice(0)) terminal.write(decodeBase64(data));
  }).catch(error => doc.defaultView.console?.warn?.("[gwt hub] login terminal failed to load", error));
  return {
    appendOutput: data => (terminal ? terminal.write(decodeBase64(data)) : pending.push(data)),
    dispose: () => {
      disposed = true;
      input?.dispose();
      terminal?.dispose();
    },
  };
}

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
  "github_repository_search_results",
  "github_repository_search_error",
  "clone_project_progress",
  "clone_project_done",
  "clone_project_error",
  "project_opened",
  "project_open_error",
]);

const HUB_RESULT_KINDS = new Set([
  "hub_state",
  "orphan_daemon_result",
  "issue_monitor_toast",
  "project_open_error",
  "project_opened",
  "clone_project_parent_selected",
  "github_repository_search_results",
  "github_repository_search_error",
  "clone_project_progress",
  "clone_project_done",
  "clone_project_error",
]);

function initialCloneState() {
  return {
    open: false,
    mode: "url",
    url: "",
    parentPath: "",
    query: "",
    repositories: [],
    selectedRepositoryUrl: "",
    searching: false,
    cloning: false,
    progress: "",
    error: "",
    existingProjectUrl: "",
  };
}

function createHubApp({ document: doc, window: win, setVersion, setConnection, setPm = () => {}, setActiveSurface = () => {}, setDevice = () => {}, setWaiting = () => {}, receiveSideList = () => {} }) {
  const node = (tag, className, text) => {
    const element = doc.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = text;
    return element;
  };

  let releaseRowControls = [];
  let projectNotes = new Map();
  let catalog = { app_version: "", projects: [], recent_projects: [] };
  let cloneState = initialCloneState();
  let socket = null;
  let reconnectTimer = null;
  let queued = [];
  let cloneTab = null;
  const cloneResults = createUiStateStore(null);
  // The navigation takes each change whole; its own store draws the rows.
  const sideListEvents = createUiStateStore(null);
  sideListEvents.subscribe(event => event, event => { if (event) receiveSideList(event); });
  const catalogResults = createUiStateStore(null);
  const openResults = createUiStateStore(null);

  // `data-hub` marks the page; the picker is the Projects view inside it.
  const root = node("main", "gwt-hub-page");
  root.dataset.hub = "";
  const projectsView = node("section", "gwt-hub");
  projectsView.dataset.hubProjects = "";
  projectsView.setAttribute("aria-labelledby", "gwt-hub-title");
  const header = node("header", "gwt-hub__header");
  const title = node("h1", "gwt-hub__title", "Projects");
  title.id = "gwt-hub-title";
  header.append(title, node("p", "gwt-hub__lead", "The projects on this computer."));
  // Projects are found by name; a path never reaches this page's markup.
  const search = node("input", "gwt-hub__search");
  search.hidden = true;
  search.type = "search";
  search.placeholder = "Search projects…";
  search.setAttribute("aria-label", "Search projects");
  search.dataset.hubSearch = "";
  search.addEventListener("input", () => render());

  // Issue #8079 AC-1: adding a Project is one group, below the lists.
  const addSection = node("section", "gwt-hub__section gwt-hub__add");
  addSection.dataset.hubAdd = "";
  addSection.setAttribute("aria-labelledby", "gwt-hub-add-title");
  const addTitle = node("h2", "gwt-hub__section-title", "Add a project");
  addTitle.id = "gwt-hub-add-title";
  const actions = node("div", "gwt-hub__actions");
  const openFolder = node("button", "wizard-button", "Open Folder…");
  openFolder.type = "button";
  openFolder.dataset.hubAction = "open-folder";
  const openProjectButton = node("button", "wizard-button primary", "Open a project…");
  openProjectButton.type = "button";
  openProjectButton.dataset.hubAction = "open-project";
  openProjectButton.addEventListener("click", () => showView("open"));
  const cloneButton = node("button", "wizard-button", "Clone from GitHub…");
  cloneButton.type = "button";
  cloneButton.dataset.hubAction = "clone";
  actions.append(openProjectButton, openFolder, cloneButton);
  addSection.append(addTitle, actions, createOpenProjectPathForm(doc, (path) => {
    beginOpenRequest();
    send({ kind: "reopen_recent_project", path });
  }));

  const notice = node("p", "gwt-hub__notice");
  notice.setAttribute("role", "status");
  notice.hidden = true;
  // While the connection is down this page can still be read, so it says
  // what does not work instead of covering it. A quick reconnect shows nothing.
  const offline = node("div", "gwt-hub__offline");
  offline.setAttribute("role", "status");
  offline.hidden = true;
  const reconnect = node("button", "text-button", "Reconnect now");
  reconnect.type = "button";
  reconnect.addEventListener("click", () => connect());
  offline.append(node("span", "", "Connection to gwt was lost. Reconnecting automatically. What you send or press now does not reach gwt."), reconnect);
  let offlineTimer = null;
  function setOffline(lost) {
    if (!lost) {
      if (offlineTimer) win.clearTimeout(offlineTimer);
      offlineTimer = null;
      offline.hidden = true;
    } else if (offline.hidden && !offlineTimer) {
      offlineTimer = win.setTimeout(() => { offlineTimer = null; offline.hidden = false; }, CONNECTION_OVERLAY_GRACE_MS);
    }
  }
  const error = node("p", "gwt-hub__error");
  error.setAttribute("role", "alert");
  error.hidden = true;

  const section = (id, label) => {
    const element = node("section", "gwt-hub__section");
    element.setAttribute("aria-labelledby", id);
    const heading = node("h2", "gwt-hub__section-title", label);
    heading.id = id;
    const list = node("ul", "gwt-hub__list");
    element.append(heading, list);
    return { element, list };
  };
  const openSection = section("gwt-hub-open-title", "Open");
  openSection.list.dataset.hubList = "open";
  // Issue #8079 AC-2: a closed Project whose shutdown did not finish. The
  // section exists only while there is one; the page checks again on load.
  const orphanSection = section("gwt-hub-orphans-title", "Still shutting down");
  orphanSection.list.dataset.hubList = "orphans";
  orphanSection.element.hidden = true;
  orphanSection.list.before(node("p", "gwt-hub__section-copy", "These projects were closed but did not finish shutting down. Retry to finish it."));
  const refreshOrphans = node("button", "text-button", "Check again");
  refreshOrphans.type = "button";
  refreshOrphans.dataset.hubAction = "refresh-orphans";
  refreshOrphans.addEventListener("click", () => send({ kind: "refresh_orphan_daemons" }));
  orphanSection.element.append(refreshOrphans);
  // Projects known to this machine that are not open now.
  const recentSection = section("gwt-hub-recent-title", "Closed projects");
  recentSection.list.dataset.hubList = "recent";

  const cloneModal = node("div", "modal-backdrop");
  cloneModal.id = "clone-project-modal";
  cloneModal.setAttribute("aria-hidden", "true");
  const cloneDialog = node("div", "modal-shell");
  cloneDialog.setAttribute("role", "dialog");
  cloneDialog.setAttribute("aria-modal", "true");
  cloneDialog.setAttribute("aria-labelledby", "clone-project-modal-title");
  cloneDialog.tabIndex = -1;
  cloneModal.append(cloneDialog);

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
      openFolder.textContent = pending ? "Choosing folder…" : "Open Folder…";
      openFolder.setAttribute("aria-busy", String(Boolean(pending)));
      cloneState = { ...cloneState, pickerPending: Boolean(pending), pickerMessage: message };
      showError(message);
      renderClone();
    },
    onSelected: (event) => {
      if (event.purpose === "clone_parent") {
        if (folderFor === "open") { openProject.folderChosen(event.path); return; }
        if (folderFor === "setup") { projectsFolder.folderChosen(event.path); return; }
        cloneState = { ...cloneState, parentPath: event.path, error: "" };
        renderClone();
      }
    },
  });

  const home = createHomeConversation({
    document: doc, window: win, send,
    onPmChange: setPm,
    onProjectsChange: notes => { projectNotes = new Map(notes.map(note => [note.key, note])); drawProjectFacts(); setWaiting(Object.fromEntries(notes.map(note => [note.key, note.waiting]))); },
    onOpenFolder: () => openFolderDialog(),
    onClone: mode => openCloneDialog(mode),
    onOpenProjects: () => showView("projects"),
    onOpenTasks: () => showView("tasks"),
  });
  const homeView = home.element;
  const tasks = createHomeTasks({ document: doc, window: win, projects: () => catalog.projects, onBack: () => showView("home") });
  const tasksView = tasks.element;
  tasksView.hidden = true;
  let view = "home";
  // `/?view=decisions` is Home narrowed to what waits for the user.
  const decisionsRoute = new URL(win.location.href).searchParams.get("view") === "decisions";
  const tasksRefresh = createUiStateStore(null);
  let lastTasksHomeRequest = 0;
  tasksRefresh.subscribe(value => value, requestId => {
    if (view === 'tasks' && Number.isSafeInteger(requestId) && requestId > lastTasksHomeRequest) {
      lastTasksHomeRequest = requestId;
      tasks.refresh();
    }
  });
  const setup = createFirstRunSetup({
    document: doc, send,
    onOpenFolder: () => openFolderDialog(),
    onClone: () => openCloneDialog(),
    onHome: () => showView("home"),
    // A machine that cannot start work yet lands on its setup.
    onRequired: needed => { if (needed) showView("setup"); },
  });
  // The same setup in two steps, for a machine that uses the overall Project
  // Manager. Which one shows follows the machine, never a choice on the page.
  const setupEvents = createUiStateStore(null);
  const projectsFolder = createProjectsFolder({ send, chooseFolder: () => beginFolder("setup") });
  const githubApps = createGithubApps({ document: doc, window: win, send });
  doc.body.append(githubApps.element);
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
  initialSetupView.hidden = true;
  const setupView = node("div", "gwt-hub__setup");
  setupView.append(earlierSetupView, initialSetupView);
  const setupSnapshots = createUiStateStore(null);
  setupSnapshots.subscribe(snapshot => snapshot, snapshot => {
    if (!snapshot) return;
    const twoSteps = initialSetup.applyView(snapshot);
    initialSetupView.hidden = !twoSteps;
    earlierSetupView.hidden = twoSteps;
    // A new machine sees nothing but its setup.
    doc.body.classList.toggle("route-body--setup", twoSteps && Boolean(snapshot.needs_setup));
  });
  // The Project Manager and the agents, on such a machine. An earlier one has
  // its ledger on a project's page.
  const crewSettings = createCrewSettings({
    document: doc, send, events: setupEvents, createCanvas: () => doc.createElement("canvas"),
    toolActions: { tools: () => showTools(), envs: () => showView("environments") },
  });
  const { element: agentsView } = crewSettings;
  agentsView.classList.add("gwt-hub__environments");
  agentsView.hidden = true;
  let hasCrew = false;
  setupSnapshots.subscribe(snapshot => snapshot, snapshot => {
    if (!snapshot) return;
    hasCrew = crewSettings.applyView(snapshot);
    if (view === "agents" && !hasCrew) openLedger();
  });
  // Issue #7648 AC-7: the execution environments screen. Its definitions,
  // the usage snapshot and the tool catalog reach this page as they reach a
  // project page; nothing here is project-scoped, so it has no priority list.
  const { applyProviderUsageUi, getAccountUsage, usageModel } = createProviderUsageSurface({ renderWorkspaceWindows: () => {} });
  const supportedAgentsModel = createUiStateStore(NO_SUPPORTED_AGENTS);
  const supportedAgents = createSupportedAgents({ send, model: supportedAgentsModel });
  const environmentDefinitions = createUiStateStore({ view: null, refusal: null, look: null });
  const poolLoginEvents = createUiStateStore(null);
  const environments = createExecutionEnvironments({
    document: doc, projectUrl: projectUrlPath, usageModel, supportedAgents, getAccountUsage, send,
    definitionsModel: environmentDefinitions,
    loginEventModel: poolLoginEvents,
    openLoginTerminal: (element, onData) => openLoginTerminal(doc, element, onData),
    toolActions: { agents: openLedger },
    onSetUsageCollection: (provider, enabled) => {
      if (provider === "claude_code") send({ kind: "set_claude_account_usage_enabled", enabled });
    },
  });
  const environmentsView = environments.element;
  environmentsView.classList.add("gwt-hub__environments");
  environmentsView.hidden = true;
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
      default:
        return false;
    }
  }
  const openEvents = createUiStateStore(null);
  const openProject = createOpenProject({
    document: doc, send, events: openEvents, definitions: environmentDefinitions,
    chooseFolder: () => beginFolder("open"),
    projectUrl: projectUrlPath,
    onOpened: (project, { changesLayout }) => {
      // The project's own page asks before its folder changes.
      if (changesLayout) { win.location.assign(projectUrlPath(project.project_key)); return; }
      home.actions.openChannel(project.project_key);
      showView("home");
      showNotice(project);
    },
  });
  const { element: openView } = openProject;
  projectsView.append(header, search, orphanSection.element, openSection.element, recentSection.element, addSection);
  root.append(offline, notice, error, homeView, tasksView, projectsView, setupView, environmentsView, openView, agentsView);

  function showTools() {
    showView("environments");
    environments.open("tools");
  }

  function showView(next) {
    view = HUB_VIEWS.includes(next) ? next : "home";
    root.dataset.hubView = view;
    homeView.hidden = view !== "home";
    tasksView.hidden = view !== "tasks";
    if (view === "tasks") tasks.open();
    else tasks.dispose();
    projectsView.hidden = view !== "projects";
    setupView.hidden = view !== "setup";
    if (openView.hidden && view === "open") send({ kind: "get_execution_environments" });
    openView.hidden = view !== "open";
    if (agentsView.hidden && view === "agents") crewSettings.reload();
    agentsView.hidden = view !== "agents";
    if (view !== "setup") initialSetup.leave();
    const showEnvironments = view === "environments";
    if (environmentsView.hidden === showEnvironments) {
      environmentsView.hidden = !showEnvironments;
      if (showEnvironments) {
        environments.open("environments");
        send({ kind: "list_supported_agents" });
        environments.reload();
      } else {
        environments.closeLogin(false);
      }
    }
    // Home fills the screen and scrolls its own timeline.
    doc.body.classList.toggle("route-body--chat", view === "home");
    setActiveSurface(view === "open" ? "projects" : view);
  }

  function projectLink(project, className = "gwt-hub__project") {
    const link = node("a", className, projectDisplayName(project));
    link.href = projectUrlPath(project.project_key);
    link.dataset.projectKey = project.project_key;
    return link;
  }

  function renderList(list, all, emptyText, renderEntry) {
    list.replaceChildren();
    const needle = search.hidden ? "" : search.value.trim().toLowerCase();
    // A closed project is found by its path too, which the page never shows.
    const entries = needle
      ? all.filter(entry => [projectDisplayName(entry), entry.path || ""].some(text => text.toLowerCase().includes(needle)))
      : all;
    if (entries.length === 0) {
      list.append(node("li", "gwt-hub__empty", all.length ? "No project matches." : emptyText));
      return;
    }
    for (const entry of entries) {
      const item = node("li", "gwt-hub__item");
      item.append(renderEntry(entry));
      list.append(item);
    }
  }

  const closeController = createCloseProjectController({
    document: doc, send, onError: showError,
    onClosed: (projectKey) => {
      send({ kind: "frontend_ready" });
    },
  });

  // Issue #7728: the Hub list and Settings mount the same stop/start surface.
  function autonomyControl(project) {
    const control = createProjectAutonomyControl({
      document: doc, projectTitle: projectDisplayName(project), onForceStopResult: showError,
      send: (running, force_stop, automatic) => send({ kind: "set_project_autonomy", project_key: project.project_key, running, ...(force_stop && { force_stop }), ...(automatic && { automatic }) }),
    });
    control.element.dataset.projectAutonomy = project.project_key;
    control.update(project.autonomy);
    releaseRowControls.push(() => control.unmount());
    return control.element;
  }

  // What a row says under the name: the last thing said with its PM, who waits
  // and how much runs. Home's own read brings it, so the list asks for nothing.
  function drawProjectFacts() {
    for (const project of catalog.projects) {
      const facts = openSection.list.querySelector(`[data-project-facts="${project.project_key}"]`);
      if (!facts) continue;
      const note = projectNotes.get(project.project_key);
      const working = project.autonomy?.active_agents;
      const parts = [
        note?.said ? ["said", note.said] : null,
        note?.said && Number.isFinite(Date.parse(note.at)) ? ["at", `Last message ${formatClockTime(note.at).text}`] : null,
        note ? note.waiting === null ? ["unknown", "Decisions unavailable"]
          : note.waiting > 0 ? ["waiting", `${note.waiting} waiting for you`] : null : null,
        Number.isSafeInteger(working) ? ["working", `${working} working`] : null,
      ].filter(Boolean);
      facts.replaceChildren(...parts.map(([kind, text]) => {
        const part = node("span", "gwt-hub__fact", text);
        part.dataset.fact = kind;
        return part;
      }));
    }
  }

  const HEALTH_LABELS = Object.freeze({ healthy: "Ready", wedged: "Wedged", degraded: "Unavailable" });
  // One Project row: its name opens it; its states sit apart from the name
  // and from each other (Issue #8079 AC-3).
  function projectRow(project, ...trailing) {
    const row = node("div", "gwt-hub__row");
    row.dataset.projectRow = project.project_key;
    row.append(projectLink(project), ...trailing);
    return row;
  }

  // A link to one of the project's screens, beside the name that opens it.
  function screenLink(project, screen, label) {
    const link = node("a", "text-button", label);
    link.href = `${projectUrlPath(project.project_key)}?view=${screen}`;
    link.setAttribute("aria-label", `${label} of ${projectDisplayName(project)}`);
    return link;
  }

  function render() {
    for (const release of releaseRowControls) release();
    releaseRowControls = [];
    setVersion(catalog.app_version ? `v${catalog.app_version}` : "");
    // Issue #8079 AC-2: an open Project is listed once, under Open.
    const openKeys = new Set(catalog.projects.map(project => project.project_key));
    const closed = catalog.recent_projects.filter(project => !project.project_key || !openKeys.has(project.project_key));
    const searchable = catalog.projects.length + closed.length >= SEARCH_MIN_PROJECTS;
    search.hidden = !searchable;
    if (!searchable) search.value = "";
    renderList(openSection.list, catalog.projects, "No open projects", (project) => {
      const status = node("span", "gwt-hub__project-status");
      status.dataset.projectStatus = "";
      if (project.owner_health) {
        const health = project.owner_health;
        const badge = node("span", "project-owner-health", HEALTH_LABELS[health.state] || "Connecting");
        badge.dataset.projectHealth = project.project_key;
        badge.dataset.state = health.state;
        badge.title = health.detail || "";
        badge.setAttribute("role", "status");
        status.append(badge);
      }
      status.append(autonomyControl(project));
      const close = node("button", "text-button", "Close Project");
      close.type = "button";
      close.dataset.closeProject = project.project_key;
      close.addEventListener("click", () => closeController.request(project.project_key, { projectWide: true }));
      const facts = node("p", "gwt-hub__facts");
      facts.dataset.projectFacts = project.project_key;
      const screens = node("span", "gwt-hub__screens");
      screens.append(screenLink(project, "issues", "Issues"), screenLink(project, "settings", "Settings"), close);
      return projectRow(project, status, screens, facts);
    });
    drawProjectFacts();
    const orphans = catalog.orphan_daemons || [];
    orphanSection.element.hidden = orphans.length === 0;
    renderList(orphanSection.list, orphans, "", (project) => {
      const row = node("div", "gwt-hub__orphan");
      row.append(node("span", "gwt-hub__project", projectDisplayName(project)));
      row.append(node("span", "gwt-hub__orphan-detail", project.detail));
      const retry = node("button", "text-button", "Retry shutdown");
      retry.type = "button";
      retry.dataset.orphanRetry = "";
      retry.disabled = !project.observation_token;
      retry.addEventListener("click", () => {
        if (retry.disabled) return;
        retry.disabled = true;
        send({ kind: "reap_orphan_daemon", observation_token: project.observation_token });
      });
      row.append(retry);
      return row;
    });
    renderList(recentSection.list, closed, "No closed projects", (project) => {
      if (project.project_key) return projectRow(project);
      // The runtime resolves the key off-thread; until then the entry is
      // shown but not linkable (a link must never carry a path).
      const pending = node("span", "gwt-hub__project is-pending", projectDisplayName(project));
      pending.setAttribute("aria-disabled", "true");
      return pending;
    });
  }

  function showNotice(project) {
    const link = projectLink(project, "gwt-hub__notice-link");
    link.textContent = "Go to the project";
    notice.replaceChildren(node("span", "", `Opened ${projectDisplayName(project)}. `), link);
    notice.hidden = false;
  }

  function showError(message) {
    error.textContent = message || "";
    error.hidden = !message;
  }

  function receiveCatalog(hub) {
    catalog = {
      app_version: hub?.app_version || "",
      projects: Array.isArray(hub?.projects) ? hub.projects : [],
      recent_projects: Array.isArray(hub?.recent_projects) ? hub.recent_projects : [],
      orphan_daemons: Array.isArray(hub?.orphan_daemons) ? hub.orphan_daemons : [],
    };
    render();
    home.receiveCatalog({ open: catalog.projects.length, recent: catalog.recent_projects.length });
  }

  catalogResults.subscribe(state => state, hub => {
    if (!hub) return;
    setDevice(hub.device_name);
    receiveCatalog(hub);
  });

  function beginOpenRequest() {
    notice.hidden = true;
    showError("");
  }

  function closeCloneTab() {
    if (cloneTab && !cloneTab.closed) cloneTab.close();
    cloneTab = null;
  }

  function renderClone() {
    renderProjectCloneModal({
      modalEl: cloneModal,
      dialogEl: cloneDialog,
      state: cloneState,
      onClose: () => {
        if (cloneState.cloning) return;
        cloneState = { ...cloneState, open: false, searching: false, error: "", progress: "", existingProjectUrl: "" };
        renderClone();
      },
      onModeChange: (mode) => {
        cloneState = { ...cloneState, mode, error: "", progress: "", existingProjectUrl: "" };
        renderClone();
      },
      onUrlChange: (url) => {
        cloneState = { ...cloneState, url };
        renderClone();
      },
      onParentSelect: () => beginFolder("clone"),
      onParentChange: (parentPath) => {
        cloneState = { ...cloneState, parentPath };
        renderClone();
      },
      onSearchQueryChange: (query) => {
        cloneState = { ...cloneState, query };
        renderClone();
      },
      onSearch: () => {
        const query = cloneState.query.trim();
        if (!query) return;
        cloneState = { ...cloneState, searching: true, error: "" };
        renderClone();
        send({ kind: "github_repository_search", query });
      },
      onRepositorySelect: (url) => {
        cloneState = { ...cloneState, selectedRepositoryUrl: url, url, error: "", existingProjectUrl: "" };
        renderClone();
      },
      onClone: () => {
        if (cloneState.cloning) return;
        const url = (cloneState.mode === "search" ? cloneState.selectedRepositoryUrl : cloneState.url).trim();
        const parentPath = cloneState.parentPath.trim();
        if (!url || !parentPath) {
          cloneState = {
            ...cloneState,
            error: !url ? "Select or enter a repository URL." : "Choose a destination parent folder.",
          };
          renderClone();
          return;
        }
        beginOpenRequest();
        // Reserve during the click's user activation; asynchronous completion
        // can then navigate this tab without a second popup permission.
        try {
          cloneTab = win.open("about:blank", "_blank");
          if (cloneTab) cloneTab.opener = null;
        } catch {
          closeCloneTab();
        }
        cloneState = { ...cloneState, cloning: true, progress: "Cloning repository...", error: "", existingProjectUrl: "" };
        renderClone();
        send({ kind: "clone_project_start", url, parent_path: parentPath });
      },
    });
  }

  function receiveClone(event) {
    cloneResults.update(() => event);
  }

  function renderCloneResult(event) {
    switch (event.kind) {
      // Where this computer puts new projects is where a clone starts from.
      case "machine_settings":
        if (!cloneState.open || cloneState.cloning || cloneState.parentPath) return;
        cloneState = { ...cloneState, parentPath: event.projects_folder || "" };
        break;
      case "clone_project_parent_selected":
        cloneState = { ...cloneState, parentPath: event.path || "", error: "" };
        break;
      case "github_repository_search_results":
        if (event.query !== cloneState.query.trim()) return;
        cloneState = {
          ...cloneState,
          repositories: event.repositories || [],
          selectedRepositoryUrl: "",
          searching: false,
          error: "",
        };
        break;
      case "github_repository_search_error":
        if (event.query !== cloneState.query.trim()) return;
        cloneState = { ...cloneState, searching: false, error: event.message || "Repository search failed." };
        break;
      case "clone_project_progress":
        if (!cloneState.cloning) return;
        cloneState = { ...cloneState, cloning: true, progress: event.message || "Cloning repository...", error: "" };
        break;
      case "clone_project_done":
        if (!cloneState.cloning) return;
        if (event.project_key) {
          const url = projectUrlPath(event.project_key);
          if (cloneTab && !cloneTab.closed) cloneTab.location.href = new URL(url, win.location.href).href;
          cloneTab = null;
          showNotice(event);
        } else {
          closeCloneTab();
        }
        cloneState = { ...cloneState, open: false, cloning: false, searching: false, progress: "", error: "" };
        break;
      case "clone_project_error":
        if (!cloneState.cloning) return;
        closeCloneTab();
        cloneState = {
          ...cloneState, cloning: false, progress: "", error: event.message || "Clone failed.",
          existingProjectUrl: event.existing_project_key ? projectUrlPath(event.existing_project_key) : "",
        };
        break;
      default:
        return;
    }
    renderClone();
  }

  cloneResults.subscribe((state) => state, (event) => {
    if (event) renderCloneResult(event);
  });

  openResults.subscribe(state => state, result => {
    if (!result) return;
    // An error of the open screen is said there.
    if (result.kind === "project_open_error" && isOpenProjectRequest(result.request_id)) return;
    if (result.kind === "project_opened") showNotice(result);
    else if (result.kind === "orphan_daemon_result") showError(result.message);
    else if (result.kind === "issue_monitor_toast") {
      showError("An Issues request failed. Issue information may be out of date. Open the project and check Issues.");
    } else if (/not a git repository/i.test(result.message)) {
      showError("Home could not open this folder. It is not a Git repository. Choose a folder containing a Git repository.");
    } else {
      showError("Home could not open the project. Its workspace is unavailable here. Check the folder and your access, then try again.");
    }
  });

  function receive(event) {
    if (event?.kind === "side_list") { sideListEvents.update(() => ({ ...event })); return; }
    if (event && picker.receive(event)) return;
    if (event?.kind === 'home_conversation') tasksRefresh.update(() => event.request_id);
    if (event && home.receive(event)) return;
    if (event?.kind === "github_apps") { githubAppsReplies.update(() => ({ ...event })); return; }
    if (event?.kind === "first_run_setup") setupSnapshots.update(() => ({ ...event.view }));
    if (OPEN_EVENT_KINDS.has(event?.kind)) openEvents.update(() => ({ ...event }));
    if (event?.kind === "machine_settings") {
      projectsFolder.receive(event);
      receiveClone(event);
    }
    if (SETUP_EVENT_KINDS.has(event?.kind)) setupEvents.update(() => ({ ...event }));
    if (event && setup.receive(event)) return;
    if (event && closeController.receive(event)) return;
    if (receiveEnvironments(event)) return;
    if (!event || !HUB_RESULT_KINDS.has(event.kind)) return;
    if (event.kind === "issue_monitor_toast" && event.level === "error") {
      openResults.update(() => ({ ...event }));
    } else if (event.kind === "orphan_daemon_result") {
      openResults.update(() => ({ ...event }));
    } else if (event.kind === "hub_state") {
      catalogResults.update(() => ({ ...event.hub }));
    } else if (event.kind === "project_opened") {
      openResults.update(() => ({ ...event }));
    } else if (event.kind === "project_open_error") {
      openResults.update(() => ({ ...event }));
    } else {
      receiveClone(event);
    }
  }

  function send(message) {
    if (message.kind === "set_project_autonomy" && message.force_stop) {
      if (socket?.readyState !== win.WebSocket.OPEN) return "unavailable";
      try { socket.send(JSON.stringify(message)); return "sent"; } catch { return "unavailable"; }
    }
    if (socket && socket.readyState === win.WebSocket.OPEN) {
      socket.send(JSON.stringify(message));
      return "sent";
    }
    if (["confirm_close_project", "cancel_close_project", "preview_close_project", "load_home_conversation", "home_pm_send", "home_answer_decision", "home_defer_decision",
      "load_home_sessions", "home_message_move", "home_message_cancel",
      "get_first_run_setup", "save_first_run_setup", "get_setup_checks", "start_first_run_setup", "github_apps"].includes(message.kind)) return "unavailable";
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
      setOffline(false);
      connection.send(JSON.stringify({ kind: "frontend_ready" }));
      closeController.reconnect();
      home.connected();
      setup.connected();
      initialSetup.connected();
      githubApps.reconnected();
      projectsFolder.connected();
      crewSettings.connected();
      openProject.connected();
      const replayedCloneSearchQueries = [];
      for (const message of queued.splice(0)) {
        connection.send(JSON.stringify(message));
        if (message.kind === "github_repository_search") replayedCloneSearchQueries.push(message.query);
      }
      const query = cloneState.query.trim();
      if (cloneState.open && cloneState.searching && !cloneState.cloning) {
        if (!query) {
          cloneState = { ...cloneState, searching: false };
          renderClone();
        } else if (!replayedCloneSearchQueries.includes(query)) {
          send({ kind: "github_repository_search", query });
        }
      }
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
      setOffline(true);
      closeController.connectionLost();
      home.connectionLost();
      setup.connectionLost();
      initialSetup.connectionLost();
      githubApps.connectionLost();
      projectsFolder.connectionLost();
      crewSettings.connectionLost();
      openProject.connectionLost();
      environments.connectionLost();
      closeCloneTab();
      if (cloneState.cloning) {
        cloneState = { ...cloneState, cloning: false, progress: "", error: "Connection lost while cloning. Check the project list before retrying." };
      }
      picker.connectionLost();
      queued = queued.filter(({ kind }) =>
        !["open_project_dialog", "select_clone_project_parent", "clone_project_start", "load_home_conversation", "home_pm_send", "home_answer_decision", "home_defer_decision", "load_home_sessions", "home_message_move", "home_message_cancel"].includes(kind));
      reconnectTimer = win.setTimeout(connect, 1000);
    });
  }

  function openFolderDialog() {
    beginOpenRequest();
    picker.begin("open");
  }
  function openCloneDialog(mode = cloneState.mode) {
    cloneState = { ...cloneState, open: true, mode, error: "", progress: "", existingProjectUrl: "" };
    renderClone();
    if (!cloneState.parentPath) send({ kind: "get_machine_settings" });
  }
  openFolder.addEventListener("click", () => openFolderDialog());
  cloneButton.addEventListener("click", () => openCloneDialog());

  function installTestBridge() {
    if (win.__gwtPlaywrightTestBridge !== true || win.__gwtPlaywrightTestBridgeInstalled === true) {
      return;
    }
    win.__gwtPlaywrightTestBridgeInstalled = true;
    win.addEventListener("__gwt_test_send", (event) => {
      if (typeof event?.detail?.kind === "string") send(event.detail);
    });
  }

  function openInitialAction() {
    const params = new URL(win.location.href).searchParams;
    const action = params.get("action");
    // An action link opens the picker's own flow, so it lands on Projects.
    showView(action === "open-folder" || action === "clone" ? "projects" : params.get("view"));
    if (params.get("from")) openProject.show(params.get("from"));
    // A Settings link opens the setup on the step it names.
    if (params.get("step")) {
      setup.showStep(params.get("step"));
    }
    if (action === "open-folder") openFolderDialog();
    else if (action === "clone") openCloneDialog();
  }

  render();
  showView("home");
  // Issue #7646 AC-7: the agent ledger is served by a project page, so the
  // header's Agents opens it on the first open project. With none open, the
  // Projects view is where one is opened; nothing is opened on the user's behalf.
  // With several open, a project's screen opens on the one last looked at.
  function openInProject(target) {
    const open = catalog.projects.filter(entry => entry?.project_key);
    const last = readLastProject(win);
    const project = open.find(entry => entry.project_key === last) || open[0];
    if (!project) { showView("projects"); return; }
    win.location.assign(`${projectUrlPath(project.project_key)}?view=${target}`);
  }
  function openLedger() {
    if (hasCrew) showView("agents");
    else openInProject("agents");
  }
  // Settings are served by a project page too.
  function openSettings() { openInProject("settings"); }
  // Home and the decisions list are one screen on two addresses.
  function openHome() {
    if (decisionsRoute) win.location.assign(HUB_URL_PATH);
    else showView("home");
  }
  return { root, cloneModal, openInProject, openLedger, openSettings, openHome, closeModal: closeController.modal, connect, receive, send, installTestBridge, openInitialAction, showView, home, setup, homeUrl: HUB_URL_PATH };
}

export function mountHubApp({ window: win, document: doc }) {
  doc.title = "gwt — Home";
  // Issue #7740: this page shares the header and footer; the version lives in
  // the footer. Issue #7639: the header's PM entry is Home and its Projects
  // entry is the picker. Issue #7646: its Agents entry is the agent ledger.
  let app = null;
  const chrome = createAppChrome({ document: doc, handlers: {
    pm: () => app?.openHome(),
    projects: () => app?.showView("projects"),
    open: () => app?.showView("open"),
    agents: () => app?.openLedger(),
    environments: () => app?.showView("environments"),
    settings: () => app?.openSettings(),
    // These are served by a project's page.
    ...Object.fromEntries(["notifications", "updates", "bug"].map(screen => [screen, () => app?.openInProject(screen)])),
  } });
  // Mock v4: the theme is chosen from the header on every page.
  const page = chrome.mountPage({ theme: createThemeToggleModel(createThemeManager(createBrowserEnv(doc, win))) });
  app = createHubApp({ window: win, document: doc, setVersion: chrome.setVersion, setConnection: chrome.setConnection,
    setPm: chrome.setPm, setActiveSurface: chrome.setActiveSurface, setDevice: chrome.setDevice,
    setWaiting: chrome.setWaiting, receiveSideList: chrome.receive });
  doc.body.className = "route-body";
  doc.body.replaceChildren(page.header, page.side, app.root, app.cloneModal, app.closeModal, page.footer, page.tabs);
  // Run once after mounting, before connecting: picker requests queue behind
  // frontend_ready, while reconnect only re-establishes the Hub connection.
  app.openInitialAction();
  app.installTestBridge();
  app.connect();
  return app;
}
