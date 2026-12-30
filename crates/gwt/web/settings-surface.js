// The Settings window: what it knows, what it asks the backend and which
// section is open. The window itself is React (web-react SettingsWindow.jsx).
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - focusWindowLocally(windowId): local z-order focus bookkeeping.
// - activeProjectTab(): active project tab accessor.
// - focusOrSpawnPreset(preset): focus or open a preset window.
// - mountEnvironmentSets(windowData, host): the environment variable sets of
//   the Profile surface, mounted when their section opens for the first time.
// - mountNotificationSettings(host): this computer's notifications, mounted
//   when their section opens for the first time. Returns the mounted island.
// - mountMessageStorage(host): where the open project keeps the messages
//   between its agents, mounted the same way.
// - mountPmSettings(host): the Project Manager's state and rules. Returns what ends it.
// - pmOverview, pmReview, standingInstructions: how every PM is, how it did,
//   and what they always follow (pm-overview.js). Read while their section is open.
// - projectContainers: the containers of the project (project-containers.js).
// - projectHooks: the person's scripts for this project (project-hooks.js).
// - projectMemory: what its agents learned (project-memory.js).
// - mountProjectsFolder(host): where new projects go. Returns the mounted island.
// - getThemeManager(): the page's one theme preference, or nothing before it starts.
import { cleanMark } from "./side-list.js";
import { drawPicture } from "./project-picture.js";
import { createIslandContainer, mountIsland, placeIslandContainer, removeIslandContainer } from "./react/islands.js";
import { NO_SUPPORTED_AGENTS, createSupportedAgents, supportedAgentMaintained, supportedAgentsListed } from "./supported-agents.js";
import { createUiStateStore } from "./ui-state-store.js";
import { AUTOMATIC_REPORTS_NOTE } from "./control-explanations.js";
import { firstRunSetupUrlPath } from "./first-run-setup.js";

const SETUP_URL = firstRunSetupUrlPath("welcome");
// Links of earlier versions to a section that is part of another one now.
const MOVED_SECTIONS = { agents: "issues", hooks: "issues" };

// FR-038: the settings of this computer and those of the open project are two
// screens of one window. What each shows first:
const FIRST_SECTIONS = { machine: "general", project: "issues" };
const PROJECT_SECTIONS = ["issues", "team"];
// A phone has the project's own settings, and of those what it may see
// (mobile-remote-access FR-055).
const PHONE_SECTION = "issues";
export const settingsScreen = section => (PROJECT_SECTIONS.includes(section) ? "project" : "machine");

// Empty input = automatic (null). A non-integer or value below 1 is
// invalid (undefined) and is rejected before anything is sent.
function parseOptionalPositiveInteger(raw) {
  const text = String(raw ?? "").trim();
  if (text === "") return null;
  const value = Number(text);
  return Number.isInteger(value) && value >= 1 ? value : undefined;
}

// SPEC #1921 Phase 86 (#3813): the backend echoes the complete agent resource
// policy on every system_settings / system_settings_updated event; it is
// authoritative over any optimistic local edit.
function normalizeAgentResource(snapshot, previous) {
  if (!snapshot || typeof snapshot !== "object") return previous;
  return {
    enabled: snapshot.enabled !== false,
    preset: typeof snapshot.preset === "string" && snapshot.preset ? snapshot.preset : "automatic",
    priority: typeof snapshot.priority === "string" && snapshot.priority ? snapshot.priority : "below-normal",
    cpuLimitPercent: Number.isInteger(snapshot.cpu_limit_percent) ? snapshot.cpu_limit_percent : null,
    buildJobs: Number.isInteger(snapshot.build_jobs) ? snapshot.build_jobs : null,
  };
}

const agentResourceWire = resource => ({
  enabled: resource.enabled !== false,
  preset: resource.preset || "automatic",
  priority: resource.priority || "below-normal",
  cpu_limit_percent: Number.isInteger(resource.cpuLimitPercent) ? resource.cpuLimitPercent : null,
  build_jobs: Number.isInteger(resource.buildJobs) ? resource.buildJobs : null,
});

const SAVED_SYSTEM_SETTINGS = ["language", "codexTrustManagedHooks", "boardProvider", "agentResource"];

export function createSettingsSurface({
  document = globalThis.document,
  signal,
  confirm,
  onOpenTools = () => {},
  // gwt's own log, which also holds what updates recorded.
  onOpenLogs = () => {},
  // What a button does that the page has no command for (`op:command`).
  commands = {},
  // A page without a project shows the settings of this computer alone.
  machineOnly = false,
  // What is left of each plan stands on the accounts.
  onOpenAccounts = () => {},
  onCloseProject = null,
  // Where the PM of the open project is talked to.
  onOpenProjectChat = () => {},
  // What the PM of the open project does: { kind, text }.
  pmStatusModel = createUiStateStore({ kind: "loading", text: "" }),
  projectCleanup = null,
  send,
  focusWindowLocally,
  activeProjectTab,
  focusOrSpawnPreset,
  mountPmSettings = null,
  mountProjectsFolder,
  projectHooks = null,
  projectMemory = null,
  renderProjectEnvironments = null,
  mountEnvironmentSets = null,
  mountNotificationSettings,
  mountMessageStorage = null,
  // The open projects with their marks (side-list.js).
  sideStore = createUiStateStore({ projects: [] }),
  // Draws a chosen image as the mark of a project.
  draw = drawPicture,
  getThemeManager = null,
  projectEnvironmentSetsModel = createUiStateStore({}),
  // Issue #7728: the PM half of the project stop/start state.
  projectAutonomyPmModel = createUiStateStore({ paused: null }),
  createProjectAutonomyControl = null,
  phoneConnection = null,
  signInToGithub,
  mountGithubApps,
  mountGithubIdentity = null,
  // SPEC developer-mode: the detailed records, under Measurement.
  developerMode = null,
  teamSettings = null,
  pmOverview = null,
  pmReview = null,
  standingInstructions = null,
  projectContainers = null,
  ownComputers = null,
  copyText = async text => { await document.defaultView.navigator.clipboard.writeText(text); return true; },
  scheduleFrame,
}) {
  const phone = document.defaultView?.gwtPhone;
  // Secrets in the environment of an agent are taken out by the backend before
  // they reach this page (see redact_secrets_in_agent).
  const customAgentsModel = createUiStateStore({
    catalog: { agents: [], loading: false, loaded: false },
    statusMessage: "",
    statusKind: "",
  }, { scheduleFrame });
  const customAgentEditorModel = createUiStateStore({ id: null });
  // SPEC-1921 FR-099: the saved backends of each built-in agent. What came of
  // a change is said in the status of Custom Agents.
  const agentBackendsModel = createUiStateStore({ backends: { claudeCode: [], codex: [] }, loadingAgent: null }, { scheduleFrame });
  // SPEC-1933 US-4. `language` is the raw stored value (auto/en/ja).
  const systemSettingsModel = createUiStateStore({
    language: "auto",
    codexTrustManagedHooks: true,
    // SPEC #1921 Phase 86 (#3813). A number that is null is automatic (derived
    // from max active agents / cores).
    agentResource: { enabled: true, preset: "automatic", priority: "below-normal", cpuLimitPercent: null, buildJobs: null },
    // Where the Board is saved to be kept: "local", or a retired "slack" / "teams".
    boardProvider: "local",
    loaded: false,
    statusMessage: "",
    statusKind: "",
    autostartEnabled: false,
    autostartPreviousEnabled: false,
    autostartMechanism: "",
    autostartInstallPath: "",
    autostartLoaded: false,
    autostartPending: false,
    autostartChecking: false,
    autostartStatusMessage: "",
    autostartStatusKind: "",
  }, { scheduleFrame });
  // SPEC settings-and-profiles FR-027, FR-028 and FR-030. `draft` is what was
  // chosen and not answered yet.
  const machineSettingsModel = createUiStateStore({
    loaded: false,
    settingsDirectory: "",
    openScreen: "home",
    terminalShell: null,
    terminalShells: [],
    measurementEnabled: true,
    measurementRetentionDays: 30,
    workerCount: null,
    dailyTokens: null,
    lowerWhenBusy: true,
    speed: "",
    paidSpeedAllowed: false,
    worktreeCleanup: "off",
    earlierPersonalities: [],
    draft: {},
  }, { scheduleFrame });
  // FR-032: the state of what gwt uses. Checking runs commands and asks
  // GitHub, so it happens when General is first shown and on request.
  const setupChecksModel = createUiStateStore({ checks: null, pending: false, error: "" });
  const issueSettingsModel = createUiStateStore({}, { scheduleFrame });
  // What the last change of this project's mark came to.
  const projectMarkModel = createUiStateStore({ pending: false, error: "", saved: 0 });
  // The icons of this project's repository; null until they are asked for.
  const projectPicturesModel = createUiStateStore({ pictures: null, error: "" });
  // The branch this project's work starts from, as the backend last said.
  const projectBaseModel = createUiStateStore({ root: "", pending: false, error: "" });
  const globalUpdateModel = createUiStateStore({ auto_apply_updates: null, auto_apply_updates_effective: false, draft: null, loaded: false, drains: {} }, { scheduleFrame });
  const updateCheckModel = createUiStateStore({ label: "" });
  const supportedAgentsModel = createUiStateStore(NO_SUPPORTED_AGENTS, { scheduleFrame });
  const supportedAgents = createSupportedAgents({ send, model: supportedAgentsModel });
  const stores = {
    system: systemSettingsModel, machine: machineSettingsModel, setup: setupChecksModel, issues: issueSettingsModel,
    update: globalUpdateModel, updateCheck: updateCheckModel, customAgents: customAgentsModel, customAgentEditor: customAgentEditorModel,
    agentBackends: agentBackendsModel, environmentSets: projectEnvironmentSetsModel, projectManager: projectAutonomyPmModel, pmStatus: pmStatusModel,
    projectMark: projectMarkModel, projectPictures: projectPicturesModel, projectBase: projectBaseModel, side: sideStore,
  };
  // The open windows, by the element that holds them.
  const windows = new Map();
  // What `settings:open` asked for before its window was there.
  const pendingSections = new Map();

  const inOpenProject = root => Boolean(root) && activeProjectTab()?.project_root === root;
  // Project WebSockets own mutation authority. A window's edit is never sent
  // through the connection of another project.
  const projectSend = root => message => (inOpenProject(root) ? send(message) : "unavailable");

  function openWindows() {
    for (const body of [...windows.keys()]) if (!body.isConnected) disposeSettingsBody(body);
    return windows;
  }

  // --- the settings of this computer ---

  const patchSystem = patch => systemSettingsModel.update(state => ({ ...state, ...patch }));
  const setSystemStatus = (statusMessage, statusKind) => patchSystem({ statusMessage, statusKind });
  function saveSystem(patch, message) {
    patchSystem({ ...patch, statusMessage: "Saving…", statusKind: "info" });
    // Only what was changed goes out: another window may have saved the rest since.
    send({ kind: "update_system_settings", ...message });
  }
  function setAgentResource(patch) {
    const agentResource = { ...systemSettingsModel.read().agentResource, ...patch };
    saveSystem({ agentResource }, { agent_resource: agentResourceWire(agentResource) });
  }
  function setAgentNumber(name, text, most, problem) {
    const value = parseOptionalPositiveInteger(text);
    if (value === undefined || value > most) setSystemStatus(problem, "error");
    else setAgentResource({ [name]: value });
  }

  // What the backend last said is saved. A refused save goes back to it, so
  // the screen never keeps showing a choice that is not in effect.
  let savedSystemSettings = {};
  function applySystemSettingsEvent(event) {
    systemSettingsModel.update(state => {
      if (event.kind === "system_settings_error") {
        return { ...state, ...savedSystemSettings,
          statusMessage: event.message || "Failed to update system settings.", statusKind: "error" };
      }
      const updated = event.kind === "system_settings_updated";
      const clearStatus = !state.statusMessage || state.statusKind === "info";
      return {
        ...state,
        language: event.language || (updated ? state.language : "auto"),
        codexTrustManagedHooks: event.codex_trust_managed_hooks !== false,
        boardProvider: event.board_provider || state.boardProvider || "local",
        agentResource: normalizeAgentResource(event.agent_resource, state.agentResource),
        loaded: state.loaded || !updated,
        statusMessage: updated ? "Saved system settings." : clearStatus ? "" : state.statusMessage,
        statusKind: updated ? "success" : clearStatus ? "" : state.statusKind,
      };
    });
    if (event.kind !== "system_settings_error") {
      const saved = systemSettingsModel.read();
      savedSystemSettings = Object.fromEntries(SAVED_SYSTEM_SETTINGS.map(name => [name, saved[name]]));
    }
  }

  function applyAutostartStatus(event, statusMessage = systemSettingsModel.read().autostartPending
    ? "Saved login launch setting." : "") {
    systemSettingsModel.update(state => ({
      ...state,
      autostartEnabled: event.enabled === true,
      autostartPreviousEnabled: event.enabled === true,
      autostartMechanism: event.mechanism || "",
      autostartInstallPath: event.install_path || "",
      autostartLoaded: true,
      autostartPending: false,
      autostartChecking: false,
      autostartStatusMessage: statusMessage,
      autostartStatusKind: statusMessage ? "success" : "",
    }));
  }

  function applyAutostartError(event) {
    systemSettingsModel.update(state => ({
      ...state,
      autostartEnabled: state.autostartPending
        ? state.autostartPreviousEnabled === true : state.autostartEnabled,
      autostartPending: false,
      autostartChecking: false,
      autostartStatusMessage: event.message || (state.autostartLoaded
        ? "Failed to update login launch setting."
        : "Failed to check login launch status."),
      autostartStatusKind: "error",
    }));
  }

  function checkAutostart() {
    patchSystem({ autostartChecking: true, autostartStatusMessage: "", autostartStatusKind: "" });
    send({ kind: "get_autostart_status" });
  }

  function setAutostart(enabled) {
    systemSettingsModel.update(state => ({ ...state,
      autostartPreviousEnabled: state.autostartEnabled === true,
      autostartEnabled: enabled, autostartPending: true,
      autostartStatusMessage: "Saving…", autostartStatusKind: "info",
    }));
    send({ kind: "update_autostart", enabled });
  }

  // Set by a save, so the answer to a plain read claims nothing was saved.
  let machineSettingsSaving = false;
  function saveMachine(change) {
    machineSettingsSaving = true;
    machineSettingsModel.update(state => ({ ...state, draft: { ...state.draft, ...change } }));
    setSystemStatus("Saving…", "info");
    send({ kind: "update_machine_settings", ...change });
  }
  function applyMachineSettings(event) {
    const saving = machineSettingsSaving;
    machineSettingsSaving = false;
    machineSettingsModel.update(() => ({
      loaded: true,
      settingsDirectory: event.settings_directory || "",
      openScreen: event.open_screen || "home",
      terminalShell: event.terminal_shell || null,
      terminalShells: event.terminal_shells || [],
      measurementEnabled: event.measurement_enabled !== false,
      measurementRetentionDays: Number.isInteger(event.measurement_retention_days) ? event.measurement_retention_days : 30,
      workerCount: Number.isInteger(event.worker_count) ? event.worker_count : null,
      dailyTokens: Number.isInteger(event.daily_tokens_millions) ? event.daily_tokens_millions : null,
      lowerWhenBusy: event.lower_when_busy !== false,
      speed: event.speed || "normal",
      paidSpeedAllowed: event.paid_speed_allowed === true,
      worktreeCleanup: event.worktree_cleanup || "off",
      earlierPersonalities: event.earlier_personalities || [],
      draft: {},
    }));
    if (event.error) setSystemStatus(`Settings were not saved: ${event.error}`, "error");
    else if (saving) setSystemStatus("Saved.", "success");
  }

  // Letters, a picture, or neither for the mark that comes from the name.
  let markQueued = false;
  function setProjectMark(root, { mark = null, picture = null } = {}) {
    projectMarkModel.update(state => ({ ...state, pending: true, error: "" }));
    const went = projectSend(root)({ kind: "set_project_mark", mark, picture: picture && picture.split(",")[1] });
    markQueued = went === "queued";
    if (went === "unavailable") applyProjectMark({ error: "gwt is not connected." });
  }
  function applyProjectMark({ error }) {
    projectMarkModel.update(state => ({ pending: false, error: error || "", saved: state.saved + (error ? 0 : 1) }));
  }

  // The branch a project's work starts from; `change` holds the one to use, or
  // null for the one gwt takes by itself.
  function requestBaseBranch(root, change) {
    projectBaseModel.update(state => ({ ...(state.root === root ? state : {}), root, pending: true, error: "" }));
    const message = change === undefined ? { kind: "get_project_base_branch" } : { kind: "set_project_base_branch", branch: change };
    if (projectSend(root)(message) === "unavailable") applyProjectBaseBranch({ ...projectBaseModel.read(), error: "gwt is not connected." });
  }
  function applyProjectBaseBranch({ branch = "", automatic = "", branches = [], error = "" }) {
    projectBaseModel.update(({ root }) => ({ root, branch, automatic, branches, error, pending: false }));
  }

  function listProjectPictures(root) {
    projectPicturesModel.update(() => ({ pictures: null, error: "" }));
    if (projectSend(root)({ kind: "list_project_pictures" }) === "unavailable") applyProjectPictures({ error: "gwt is not connected." });
  }
  function applyProjectPictures({ pictures = [], error }) {
    projectPicturesModel.update(() => ({ pictures, error: error || "" }));
  }

  function requestSetupChecks(identity = null) {
    if (setupChecksModel.read().pending) return;
    setupChecksModel.update(state => ({ ...state, pending: true, error: "" }));
    send(identity ? { kind: "save_git_identity", ...identity } : { kind: "get_setup_checks" });
  }
  function applySetupChecks(event) {
    const state = setupChecksModel.read();
    // A check that another part of the page asked for is as good.
    if (event.kind !== "setup_checks" && !state.pending) return;
    setupChecksModel.update(() => event.kind === "setup_checks"
      ? { checks: event.checks || [], pending: false, error: "" }
      : { ...state, pending: false, error: event.message || "Could not check." });
  }

  function setAutoApplyUpdates(enabled) {
    globalUpdateModel.update(state => ({ ...state, draft: enabled }));
    send({ kind: "set_auto_apply_updates", enabled });
  }
  function setUpdateHours(hours) {
    globalUpdateModel.update(state => ({ ...state, hoursDraft: hours }));
    send({ kind: "set_update_hours", hours });
  }
  // An answer without a status is a refusal: what is saved shows again.
  function applyGlobalUpdateSettings({ status, project_root: root }) {
    globalUpdateModel.update(state => ({ ...state, draft: null, hoursDraft: null, ...(status && { ...status, loaded: true,
      drains: { ...state.drains, [root || ""]: status.update_drain } }) }));
  }
  function applyUpdateApplyFailure(failure) {
    if (failure) globalUpdateModel.update(state => ({ ...state, last_apply_error: { ...failure, at: new Date().toISOString() } }));
  }

  function applyUpdateCheckLabel(label) {
    updateCheckModel.update(() => ({ label }));
  }

  // --- the settings of a project ---

  const patchIssues = (root, patch) => issueSettingsModel.update(state => ({ ...state, [root]: { ...state[root], ...patch } }));
  function applyIssueSettingsStatus(status, projectRoot) {
    if (!projectRoot) return;
    globalUpdateModel.update(state => ({ ...state, drains: { ...state.drains, [projectRoot]: status.update_drain } }));
    patchIssues(projectRoot, { status });
  }
  // Issue #7741: `execution_environments` carries the list of the project
  // the reply was scoped to.
  function applyExecutionEnvironments(view) {
    const root = view?.project?.project_root;
    if (root) patchIssues(root, { environments: view, environmentsPending: false, environmentsError: null });
  }
  // Only a save this window sent is answered here; other refusals belong
  // to the Execution environments screen.
  function applyExecutionEnvironmentError({ project_root: root, message }) {
    if (issueSettingsModel.read()[root]?.environmentsPending) patchIssues(root, { environmentsPending: false, environmentsError: message });
  }
  function chooseEnvironmentSet(root, name) {
    if (!inOpenProject(root)) return;
    projectEnvironmentSetsModel.update(state => ({ ...state, [root]: { ...state[root], assigned: name, saving: true } }));
    send({ kind: "set_project_environment_set", name });
  }

  // --- the agents and their tools ---

  const setSettingsStatus = (statusMessage, statusKind) => customAgentsModel.update(state => ({ ...state, statusMessage, statusKind }));
  const editCustomAgent = id => customAgentEditorModel.update(() => ({ id }));
  function saveCustomAgent(draft) {
    const current = customAgentsModel.read().catalog.agents.find(agent => agent.id === draft.id);
    editCustomAgent(null);
    if (!current) {
      setSettingsStatus("Custom agent is no longer available.", "error");
      return;
    }
    setSettingsStatus("Saving custom agent…", "info");
    send({ kind: "update_custom_agent", agent: { ...current, env: draft.env } });
  }
  function applySupportedAgentList(event) {
    supportedAgentsModel.update(state => supportedAgentsListed(state, event));
  }

  function applySupportedAgentMaintenance(event) {
    supportedAgentsModel.update(state => supportedAgentMaintained(state, event));
  }

  function applyAgentBackendsReceiveEvent(event) {
    const key = event.agent;
    if (event.kind === "agent_backend_list" && key) {
      agentBackendsModel.update(state => ({ ...state,
        backends: { ...state.backends, [key]: event.backends || [] }, loadingAgent: null,
      }));
    } else if (event.kind === "agent_backend_saved" && key && event.profile) {
      agentBackendsModel.update(state => {
        const profiles = [...(state.backends[key] || [])];
        const index = profiles.findIndex(profile => profile.id === event.profile.id);
        if (index >= 0) profiles[index] = event.profile;
        else profiles.push(event.profile);
        return { ...state, backends: { ...state.backends, [key]: profiles } };
      });
      setSettingsStatus(`Saved backend "${event.profile.id}" for ${key}.`, "success");
    } else if (event.kind === "agent_backend_deleted" && key && event.id) {
      agentBackendsModel.update(state => ({ ...state, backends: { ...state.backends,
        [key]: (state.backends[key] || []).filter(profile => profile.id !== event.id),
      } }));
      setSettingsStatus(`Deleted backend "${event.id}" for ${key}.`, "success");
    } else if (event.kind === "agent_backend_error") {
      setSettingsStatus(event.message || "Agent backend error.", "error");
    }
  }

  function applyCustomAgentsReceiveEvent(event) {
    if (event.kind === "custom_agent_deleted" && customAgentEditorModel.read().id === event.agent_id) editCustomAgent(null);
    customAgentsModel.update(state => {
      switch (event.kind) {
        case "custom_agent_list":
          return { ...state, catalog: { agents: event.agents || [], loading: false, loaded: true } };
        case "custom_agent_saved": {
          const agents = [...state.catalog.agents];
          if (event.agent) {
            const index = agents.findIndex(agent => agent.id === event.agent.id);
            if (index >= 0) agents[index] = event.agent;
            else agents.push(event.agent);
          }
          return { ...state, catalog: { ...state.catalog, agents, loading: false },
            statusMessage: `Saved custom agent "${event.agent ? event.agent.id : "?"}".`, statusKind: "success" };
        }
        case "custom_agent_deleted":
          return { ...state, catalog: { ...state.catalog,
              agents: state.catalog.agents.filter(agent => agent.id !== event.agent_id) },
            statusMessage: `Deleted custom agent "${event.agent_id}".`, statusKind: "success" };
        case "custom_agent_error":
          return { ...state, catalog: { ...state.catalog, loading: false, loaded: true },
            statusMessage: `Error [${event.code}]: ${event.message}`, statusKind: "error" };
        case "backend_connection_result":
          return { ...state, statusMessage: `/v1/models returned ${event.models.length} model(s).`, statusKind: "success" };
        default: return state;
      }
    });
  }

  // --- the window ---

  function requestSupportedAgentRefresh() {
    if (openWindows().size) send({ kind: "list_supported_agents" });
  }

  function requestSettingsSnapshots(recovering = false) {
    if (phone) return void send({ kind: "list_issue_monitor" });
    if (activeProjectTab()?.project_root) {
      send({ kind: "get_project_environment_set" });
      send({ kind: "list_issue_monitor" });
      send({ kind: "get_execution_environments" });
    } else {
      send({ kind: "get_execution_environments" });
    }
    send({ kind: "list_supported_agents" });
    send({ kind: "get_system_settings" });
    send({ kind: "get_machine_settings" });
    send({ kind: "get_update_settings" });
    const autostart = systemSettingsModel.read();
    const shouldRequestAutostartStatus = recovering || (!autostart.autostartPending
      && !autostart.autostartChecking);
    if (shouldRequestAutostartStatus) {
      checkAutostart();
    }
    const customAgents = customAgentsModel.read().catalog;
    if (recovering || (!customAgents.loading && customAgents.agents.length === 0)) {
      // Keep a known catalog and any unsaved environment editor while reads recover.
      customAgentsModel.update(state => state.catalog.loading || state.catalog.agents.length > 0 ? state : ({ ...state,
        catalog: { ...state.catalog, loading: true },
      }));
      send({ kind: "list_custom_agents" });
    }
    for (const agent of ["claudeCode", "codex"]) {
      send({ kind: "list_agent_backends", agent });
    }
  }

  function resyncSettings() {
    teamSettings?.askSharing();
    if (openWindows().size) {
      requestSettingsSnapshots(true);
      // The answer to a check sent before the connection dropped is lost.
      if (setupChecksModel.read().pending) {
        setupChecksModel.update(state => ({ ...state, pending: false }));
        requestSetupChecks();
      }
      const base = projectBaseModel.read();
      if (base.pending) requestBaseBranch(base.root);
    }
    // One that waited for the connection goes out now; one that was on its way
    // is never answered.
    if (projectMarkModel.read().pending && !markQueued) applyProjectMark({ error: "The connection was lost, so this change may not have been made. Look before you repeat it." });
    markQueued = false;
    for (const section of [teamSettings, ownComputers, pmOverview, pmReview, standingInstructions, projectContainers, developerMode]) section?.connected();
  }

  const released = island => island && (() => island.unmount());
  const command = id => (commands[id] ? commands[id]() : document.dispatchEvent(new document.defaultView.CustomEvent("op:command", { detail: { id } })));

  // What other surfaces put into this window.
  function createMounts(body, windowData, project) {
    const dispatch = projectSend(project.root);
    return {
      projectsFolder: host => released(mountProjectsFolder(host)),
      githubApps: host => released(mountGithubApps(host)),
      projectManager: mountPmSettings && (host => mountPmSettings(host)),
      environmentSets: mountEnvironmentSets && (host => mountEnvironmentSets(windowData, host)),
      notifications: host => released(mountNotificationSettings(host)),
      messageStorage: mountMessageStorage && (host => released(mountMessageStorage(host))),
      developerMode: developerMode && (host => developerMode.mount(host)),
      phone: phoneConnection && (host => phoneConnection.mount(host)),
      ownComputers: ownComputers && (host => ownComputers.mount(host)),
      // Issue #7728: one control for each window.
      autonomy: createProjectAutonomyControl && (host => {
        const control = createProjectAutonomyControl({
          projectTitle: () => project.name,
          switchLabel: "Run automatically",
          send: (running, force_stop, automatic, now) => dispatch({ kind: "set_project_autonomy", running, ...(force_stop && { force_stop }), ...(automatic && { automatic }), ...(now && { now }) }),
        });
        placeIslandContainer(control.element, host);
        return {
          update: ({ status, pmPaused }) => control.update(status ? {
            monitor_enabled: status.enabled === true, pm_paused: pmPaused, active_agents: status.active_count ?? 0, drain: status.drain,
            start_notice: status.automatic_start_notice === true, snapshot: status,
          } : null),
          unmount: () => control.unmount(),
        };
      }),
      githubIdentity: host => released(mountGithubIdentity(host)),
      // Issue #7741: the project's available execution environments.
      environments: host => ({ update: view => renderProjectEnvironments(host, { ...view, send: message => {
        if (!inOpenProject(project.root)) return;
        patchIssues(project.root, { environmentsPending: true, environmentsError: null });
        send(message);
      } }) }),
      scripts: projectHooks && (host => released(projectHooks.mount(host))),
      cleanup: projectCleanup && (host => projectCleanup.mount(host)),
      containers: projectContainers && (host => projectContainers.mount(host)),
      memory: projectMemory && (host => released(projectMemory.mount(host))),
      team: teamSettings && (host => teamSettings.mount(host, { openSharing: () => openSection(body, "board", true) })),
      pmOverview: pmOverview && (host => pmOverview.mount(host)),
      pmReview: pmReview && (host => pmReview.mount(host)),
      standingEverywhere: standingInstructions && (host => standingInstructions.mount(host)),
      standingHere: standingInstructions && (host => standingInstructions.mount(host, { project: true, phone: Boolean(phone),
        openOther: () => openSection(body, "pm", true) })),
    };
  }

  function createActions(body, windowData, project) {
    return {
      openSection: (section, focus) => openSection(body, section, focus),
      openScreen: screen => openSection(body, windows.get(body)?.last[screen], true),
      pressed: () => {
        focusWindowLocally(windowData.id);
        send({ kind: "focus_window", id: windowData.id });
      },
      openShortcuts: () => command("open-help"),
      openGuide: () => command("open-guide"),
      reportBug: () => command("report-bug"),
      openTerminal: machineOnly ? null : () => command("spawn-shell"),
      openChat: onOpenProjectChat,
      closeProject: onCloseProject,
      retryAutostart: checkAutostart,
      openLogs: onOpenLogs,
      manageTools: onOpenTools,
      copyText,
      checkForUpdates: () => send({ kind: "check_for_updates" }),
      setAutoApplyUpdates, setUpdateHours, checkSetup: requestSetupChecks, signInToGithub, saveMachine, setAutostart, setAgentResource,
      setLanguage: language => saveSystem({ language }, { language }),
      setCodexTrust: trust => saveSystem({ codexTrustManagedHooks: trust }, { codex_trust_managed_hooks: trust }),
      setCpuLimit: text => setAgentNumber("cpuLimitPercent", text, 100, "CPU limit must be a whole number between 1 and 100, or empty for automatic."),
      setBuildJobs: text => setAgentNumber("buildJobs", text, Infinity, "Build parallelism must be a whole number of at least 1, or empty for automatic."),
      keepBoardHere: () => saveSystem({ boardProvider: "local" }, { board_provider: "local" }),
      openAgentBackends: () => {
        openSection(body, "agent-backends");
        setSettingsStatus("Backend Override moved to Agent Backends. Add your Claude Code / Codex backend there.", "success");
      },
      editCustomAgent, saveCustomAgent,
      deleteCustomAgent: async id => {
        if (await confirm(`Delete "${id}"?\nThe tool itself stays on this computer.`, { title: "Delete this agent", action: "Delete" })) send({ kind: "delete_custom_agent", agent_id: id });
      },
      setAutonomous: enabled => projectSend(project.root)({ kind: "set_issue_monitor_autonomous_mode", enabled }),
      setDeliveryLimits: change => projectSend(project.root)({ kind: "set_issue_monitor_delivery_limits", ...change }),
      openWork: () => openSettings({ section: "work" }),
      chooseEnvironmentSet: name => chooseEnvironmentSet(project.root, name),
      chooseBaseBranch: branch => requestBaseBranch(project.root, branch),
      cleanMark,
      setProjectMark: chosen => setProjectMark(project.root, chosen),
      listPictures: () => listProjectPictures(project.root),
      drawPicture: source => draw(body.ownerDocument.defaultView, source),
    };
  }

  // What a section reads when it opens.
  function sectionOpened(body, { id, project }, section) {
    // "Saved" belongs to the section it was saved on.
    if (systemSettingsModel.read().statusKind === "success") setSystemStatus("", "");
    if (section === "general" && !setupChecksModel.read().checks) requestSetupChecks();
    if (section === "issues" && project.root) {
      if (!phone) {
        send({ kind: "get_project_environment_set" });
        projectHooks?.check();
      }
      requestBaseBranch(project.root);
      projectMemory?.check();
    }
    body.dispatchEvent(new body.ownerDocument.defaultView.CustomEvent("settings:section-changed", { bubbles: true, detail: { windowId: id, section } }));
  }

  function openSection(body, name, focus = false) {
    const opened = windows.get(body), target = phone ? PHONE_SECTION : MOVED_SECTIONS[name] || name;
    if (!opened) return;
    opened.last[settingsScreen(target)] = target;
    opened.section.update(state => ({ target, screen: settingsScreen(target), focus: state.focus + (focus ? 1 : 0) }));
    sectionOpened(body, opened, target);
  }

  function renderSettingsWindow(body, windowData) {
    openWindows();
    disposeSettingsBody(body);
    const open = activeProjectTab(), root = open?.project_root || "";
    const project = { root, name: open?.name || open?.title || root.split(/[\\/]/).pop() || "No project" };
    const surfaceOwner = windowData.surface_owner || null, asked = pendingSections.get(surfaceOwner);
    pendingSections.delete(surfaceOwner);
    const target = phone ? PHONE_SECTION : MOVED_SECTIONS[asked?.target] || asked?.target || "general";
    const section = createUiStateStore({ target, screen: settingsScreen(target), focus: asked?.focus ? 1 : 0 });
    const container = createIslandContainer(body);
    const opened = { id: windowData.id, project, surfaceOwner, section, container,
      last: { ...FIRST_SECTIONS, [settingsScreen(target)]: target } };
    windows.set(body, opened);
    requestSettingsSnapshots();
    opened.island = mountIsland("settings-window", container, {
      windowId: windowData.id, project, machineOnly, phone: Boolean(phone), surfaceOwner, section, stores,
      theme: getThemeManager?.(), setupUrl: SETUP_URL, reportsNote: AUTOMATIC_REPORTS_NOTE,
      actions: createActions(body, windowData, project), mounts: createMounts(body, windowData, project),
    });
    sectionOpened(body, opened, target);
  }

  function disposeSettingsBody(body) {
    const opened = windows.get(body);
    if (!opened) return;
    windows.delete(body);
    opened.island.unmount();
    removeIslandContainer(opened.container);
  }

  const settingsWindow = (root, surfaceOwner) =>
    [...openWindows()].find(([, opened]) => opened.project.root === root && opened.surfaceOwner === surfaceOwner)?.[0];

  // The navigation opens one of the two screens where it was left.
  function chooseSettingsScreen(screen) {
    const existing = settingsWindow(activeProjectTab()?.project_root || "", null);
    if (existing) openSection(existing, windows.get(existing).last[screen]);
    else pendingSections.set(null, { target: FIRST_SECTIONS[screen] });
  }

  function openSettings({ section, target = section || "general", project_root: asked, surface_owner: owner } = {}) {
    if (phone && (MOVED_SECTIONS[target] || target) !== PHONE_SECTION) return void phone.mayShow(target);
    if (target === "supported-agents") {
      onOpenTools();
      return;
    }
    if (target === "usage") {
      onOpenAccounts();
      return;
    }
    if (target === "index") {
      focusOrSpawnPreset("index");
      return;
    }
    const root = asked || activeProjectTab()?.project_root || "", surfaceOwner = owner === "pm" ? "pm" : null;
    const existing = settingsWindow(root, surfaceOwner);
    if (!existing) pendingSections.set(surfaceOwner, { target, focus: true });
    focusOrSpawnPreset("settings", { surfaceOwner });
    if (!existing) return;
    openSection(existing, target, true);
    if (target === "general") send({ kind: "get_update_settings" });
  }
  document.addEventListener("settings:open", event => openSettings(event.detail || {}), { signal });

  return {
    applyGlobalUpdateSettings,
    applyUpdateApplyFailure,
    applyUpdateCheckLabel,
    applyIssueSettingsStatus,
    applyExecutionEnvironments,
    applyExecutionEnvironmentError,
    customAgentsModel,
    supportedAgentsModel,
    supportedAgents,
    applyAgentBackendsReceiveEvent,
    applySystemSettingsEvent,
    applyMachineSettings,
    applyProjectMark,
    applyProjectPictures,
    applyProjectBaseBranch,
    applySetupChecks,
    applyAutostartStatus,
    applyAutostartError,
    applyCustomAgentsReceiveEvent,
    applySupportedAgentList,
    applySupportedAgentMaintenance,
    requestSupportedAgentRefresh,
    resyncSettings,
    renderSettingsWindow,
    chooseSettingsScreen,
    disposeSettingsBody,
  };
}
