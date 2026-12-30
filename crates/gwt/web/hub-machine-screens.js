// gwt's own screens on the page at `/` (project-list-screen FR-011): its
// settings, its updates and the report about it. None needs a project, so they
// open with none open too. The screens are those of a project's page; this
// host gives them what they need where there is no project, and leaves out what
// only a project can answer, such as its terminals. The logs here are gwt's own.

import { createBugReport } from "./bug-report.js";
import { createDeveloperMode } from "./developer-mode.js";
import { createGuide } from "./guide.js";
import { createLogsSurface } from "./logs-surface.js";
import { createNotificationSettings } from "./notification-settings.js";
import { createPhoneConnection } from "./phone-connection.js";
import { createPmOverview, createPmReview, createStandingInstructions } from "./pm-overview.js";
import { copyText, createDetachedIslandContainer } from "./react/islands.js";
import { createReleaseNotesWindow } from "./release-notes-window.js";
import { createSettingsSurface } from "./settings-surface.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createUpdateCtaController, updateCheckLabel } from "./update-cta.js";

const WINDOW = Object.freeze({ id: "hub-settings", title: "Settings" });
// What gwt calls this page's list in its answers (`MACHINE_LOGS_ID`).
const LOGS_ID = "machine-logs";

export function createHubMachineScreens({
  // `events` holds what gwt said last, whatever it is about.
  document, window, signal, send, events, side, themeManager, projectsFolder, githubApps, openEnvironments, openHome, showSettings, showUpdates, showLogs,
  onVersion = () => {}, sideChanges = () => () => {},
}) {
  const version = { current: null, latest: null };
  const setVersionState = (current, latest = null) => {
    if (current) version.current = current;
    version.latest = latest && latest !== version.current ? latest : null;
    onVersion(version.latest);
  };

  const { applyBugReportEvent, ...bug } = createBugReport({ document, send });
  const guide = createGuide({ document });
  const developerReplies = createUiStateStore(null), pmReplies = createUiStateStore(null), pmReviews = createUiStateStore(null), pmStarts = createUiStateStore(null), standingReplies = createUiStateStore(null);
  const notifications = createNotificationSettings({ window, send });
  const { handleUpdateState, handleUpdateAutoApply, handleUpdateProgress, handleUpdateApplyError, handleUpdateReady, handleUpdateDownloadStatus,
    handleUpdateApplyPendingPersisted, handleUpdateSettings, handleUpdateCheckResult, handleUpdateRestartImpact, ...updateController } = createUpdateCtaController({
    document, signal, send, setVersionState,
    // Home says it on the navigation; the screen itself has the buttons.
    showNotice: false,
    showLog: () => openLogs(),
    openReleaseNotes: focus => notes.open(focus || null),
    onStagedChange: () => notes.refreshStaged(),
  });
  const { handlePayload, handleError, ...notes } = createReleaseNotesWindow({
    document, send, show: showUpdates,
    overviewModel: updateController.overviewModel, overviewActions: updateController.overviewActions,
    getVersions: () => version,
    beginUpdateDownloading: updateController.beginDownloadingFor,
  });

  const pmOverview = createPmOverview({ send, replies: pmReplies, starts: pmStarts, projectKey: null, changes: sideChanges, open: { home: openHome } });
  const settingsBody = createDetachedIslandContainer(document);
  const settings = createSettingsSurface({
    document, signal, machineOnly: true, send, focusWindowLocally: () => {}, activeProjectTab: () => null,
    focusOrSpawnPreset: () => showSettings(),
    onOpenTools: () => openEnvironments("tools"),
    onOpenAccounts: () => openEnvironments("environments"),
    onOpenLogs: () => openLogs(),
    commands: { "open-guide": guide.open, "report-bug": () => bug.open() },
    mountProjectsFolder: host => projectsFolder.mount(host, "settings"),
    mountGithubApps: host => githubApps.mountApps(host),
    mountNotificationSettings: host => notifications.mount(host),
    getThemeManager: () => themeManager,
    sideStore: side,
    developerMode: createDeveloperMode({ send, replies: developerReplies }),
    pmOverview,
    pmReview: createPmReview({ send, replies: pmReviews }),
    standingInstructions: createStandingInstructions({ send, replies: standingReplies }),
    phoneConnection: createPhoneConnection({ window, project: () => null }),
  });

  const logsBody = createDetachedIslandContainer(document);
  const logs = createLogsSurface({
    send, machineOnly: true, windowMap: new Map([[LOGS_ID, logsBody]]),
    focusWindowLocally: () => {}, sendWindowFocus: () => {}, focusOrSpawnPreset: () => openLogs(), projectWindowContextById: () => null,
    reportBug: () => bug.open(),
    copyText: text => copyText(document, text),
  });

  // Newer records are not sent to this page, so opening the list reads them.
  function readLogs() {
    logs.mountLogsWindow({ id: LOGS_ID }, logsBody);
    logs.requestLogs(LOGS_ID);
    logs.renderLogs(LOGS_ID);
  }
  function openLogs() {
    if (shown === "logs") readLogs();
    else showLogs();
  }

  // Each answer goes to the screen that asked for it.
  const HANDLERS = {
    bug_report: applyBugReportEvent,
    release_notes_payload: handlePayload,
    release_notes_error: event => handleError(event.message, event.id),
    update_state: event => { if (event.state === "available" || event.state === "up_to_date") handleUpdateState(event); },
    update_check_result: event => { handleUpdateCheckResult(event); settings.applyUpdateCheckLabel(updateCheckLabel(event)); },
    update_progress: handleUpdateProgress,
    update_ready: handleUpdateReady,
    update_download_status: handleUpdateDownloadStatus,
    update_apply_error: ({ stage, reason, message, log_path }) => {
      const failure = { stage, reason: reason || message, log_path };
      settings.applyUpdateApplyFailure(failure);
      handleUpdateApplyError(failure);
    },
    update_apply_pending_persisted: handleUpdateApplyPendingPersisted,
    update_restart_impact: handleUpdateRestartImpact,
    update_auto_apply: handleUpdateAutoApply,
    update_settings: event => { settings.applyGlobalUpdateSettings(event); handleUpdateSettings(event.status); },
    system_settings: settings.applySystemSettingsEvent,
    system_settings_updated: settings.applySystemSettingsEvent,
    system_settings_error: event => { settings.applyGlobalUpdateSettings(event); settings.applySystemSettingsEvent(event); },
    machine_settings: settings.applyMachineSettings,
    autostart_status: settings.applyAutostartStatus,
    autostart_error: settings.applyAutostartError,
    setup_checks: settings.applySetupChecks,
    first_run_setup_error: settings.applySetupChecks,
    ...Object.fromEntries(["custom_agent_list", "custom_agent_saved", "custom_agent_deleted", "custom_agent_error", "backend_connection_result"]
      .map(kind => [kind, settings.applyCustomAgentsReceiveEvent])),
    ...Object.fromEntries(["agent_backend_list", "agent_backend_saved", "agent_backend_deleted", "agent_backend_error"]
      .map(kind => [kind, settings.applyAgentBackendsReceiveEvent])),
    supported_agent_list: settings.applySupportedAgentList,
    supported_agent_maintenance: settings.applySupportedAgentMaintenance,
    notification_settings: notifications.applySettings,
    native_notification_permission: ({ state }) => notifications.applyNativePermission(state),
    developer_mode: event => developerReplies.update(() => event),
    pm_overview: event => pmReplies.update(() => event),
    pm_review: event => pmReviews.update(() => event),
    overall_pm_start: event => pmStarts.update(() => event),
    standing_instructions: event => standingReplies.update(() => event),
    ...Object.fromEntries(["log_entries", "log_entry_appended", "log_error", "logs_export"].map(kind => [kind, logs.applyLogsReceiveEvent])),
  };
  events.subscribe(event => event, event => { if (Object.hasOwn(HANDLERS, event?.kind)) HANDLERS[event.kind](event); });

  let shown = null;
  return Object.freeze({
    settings: settingsBody,
    updates: notes.element,
    logs: logsBody,
    openBugReport: () => bug.open(),
    openGuide: () => guide.open(),
    // Whether this browser may notify is asked once, when a decision waits.
    mountNotificationOffer: container => notifications.mountOffer(container),
    decisionArrived: notifications.decisionArrived,
    setCurrentVersion: current => { version.current = current || version.current; updateController.gwtAnswered(current); },
    // `view` is the view of the page that shows now.
    setShown(view) {
      const before = shown;
      shown = view;
      if (view === "settings" && before !== view) settings.renderSettingsWindow(settingsBody, WINDOW);
      if (before === "settings" && before !== view) settings.disposeSettingsBody(settingsBody);
      notes.setVisible(view === "updates");
      if (view === "logs" && before !== view) readLogs();
    },
    connectionLost: updateController.connectionLost,
    connected() {
      bug.reconnect();
      notes.reconnect();
      if (shown === "logs") logs.resyncLogs([LOGS_ID]);
      if (shown === "settings") settings.resyncSettings();
    },
  });
}
