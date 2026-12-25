import { createLaunchOperationId } from "/launch-pending-controller.js";
import { createProjectExecutionPolicyModel, createProjectViewReadiness, mountProjectExecutionStatus } from "/project-execution-policy-model.js";
import { createCloseProjectController } from "/close-project-confirm-modal.js";
import { createUiStateStore } from "/ui-state-store.js";
import { createAgentActivityModel, createAgentRosterModel, createMemberTuningModel, createAgentScheduleModel, createAgentSwitchModel, createLandedMetricModel, retainWorksTelemetry, selectWorksTelemetry } from "/agent-activity-model.js";
      import { Terminal } from "/assets/xterm/xterm.mjs";
      import { FitAddon } from "/assets/xterm/addon-fit.mjs";
      // SPEC-3064 Phase 3 (E7): the migration-modal / project-clone-modal /
      // moved to /project-shell-surface.js with the project shell chrome.
      import {
        initOperatorShell,
        applyTelemetryCounts,
        subscribeIssueMonitorStatus,
        subscribeWorkAttentionSummary,
        subscribeRuntimeHealth,
        subscribeProjectOwnerHealth,
      } from "/operator-shell.js";
      import { createFocusTrap } from "/focus-trap.js";
      import {
        HUB_PROJECTS_URL_PATH,
        HUB_DECISIONS_URL_PATH,
        HUB_URL_PATH,
        PROJECT_SCREENS,
        keepLastProject,
        parseFrontendRoute,
        projectSessionUrlPath,
        projectUrlPath,
        renderRouteNotFound,
        routeWebSocketUrl,
      } from "/frontend-route.js";
      import { agentAvatar } from "/agent-avatar.js";
      import { keepHomeQuote } from "/home-quote.js";
      import { createStartupMetrics } from "/startup-metrics.js";

      import {
        attentionForWorkspace,
        createActiveWorkProjectionModel,
        createIssueOtherSurface,
        formatLifecycleStateLabel,
      } from "/issue-other-surface.js";
      import {
        createAgentKanbanPendingPlacementController,
        createAgentKanbanSurface,
        isAgentKanbanEligible,
        isAgentKanbanPlacement,
        isContainedPlacement,
        undockAgentWindowMessage,
        updateTerminalGridMessage,
      } from "/agent-kanban-surface.js";
      import { createProviderUsageSurface } from "/provider-usage-surface.js";
      import { createExecutionEnvironments, createToolNavigation } from "/execution-environments.js";
      import { createProjectSpecs } from "/project-specs.js";
      import { createProjectThemes } from "/project-themes.js";
      import { createRepositoryScreen, REPOSITORY_SCREEN_ID } from "/repository-screen.js";
      import { createAppChrome, projectPm } from "/app-chrome.js";
      import { renderPmExecutionEnvironments, renderProjectExecutionEnvironments } from "/project-execution-environments.js";
      import { createTerminalAttachments } from "/terminal-attachments.js";
      import { createProjectIndexSearchSurface } from "/project-index-search-surface.js";
      import { createWorkspaceResumePickerController } from "/workspace-resume-picker-modal.js";
      import {
        continueWorkOutcomeNotice,
        createContinueWorkDispatcher,
        createLaunchPendingController,
        isStrongContinueWorkSuccess,
        launchTimeoutNotice,
      } from "/launch-pending-controller.js";
      import { createConnectionOverlay } from "/connection-overlay.js";
      // Issue #3365 — render-key exception safety + degradation visibility.
      import { formatObservedTime, formatClockTime } from "/time-format.js";
      import { createWorkspaceRenderSync } from "/issue-render-sync.js";
      import { createRenderDegradationBanner } from "/render-degradation-banner.js";
      import { createWorkspaceStateNotice } from "/workspace-state-notice.js";
      import { createUpdateCtaController, updateApplyFailureNotice, updateApplyResultNotice, updateCheckLabel } from "/update-cta.js";
      // SPEC-2356 Anshin Addendum (FR-040): the in-app attention toaster ships
      // alongside the server-intent desktop notifier in the same module.
      import {
        createAgentCompletionNotifier,
        createAgentAttentionToaster,
        notificationForTransition,
        monitorDiagnostic,
        monitorNoticeIdentity,
        projectNoticeName,
      } from "/agent-completion-notifications.js";
      import { createBugReport } from "/bug-report.js";
      import { createReleaseNotesWindow } from "/release-notes-window.js";

      import { createTerminalWheelScrollController } from "/terminal-wheel-scroll.js";
      // SPEC-3038 US-3: Close Guard confirm modal renderer.
      // SPEC-3064 Phase 3 (E4): the Settings windows surface (and its
      // index-settings-panel / custom-agent-env-editor imports) moved to
      // /settings-surface.js.
      import { createSettingsSurface } from "/settings-surface.js";
      // SPEC-3064 Phase 3 (E5): the Launch Wizard surface (and its
      // launch-controls / interaction-guard imports) moved to
      // /launch-wizard-surface.js.
      import { createLaunchWizardSurface } from "/launch-wizard-surface.js";
      // SPEC-3431 FR-026 / FR-132: one shared PM settings controller feeds
      // every Settings window and owns both navigation entry points.
      import { createPmSettingsPanel } from "/pm-settings-panel.js";
      import { createProjectAutonomyControl } from "/project-autonomy.js";
      import { createPhoneConnection } from "/phone-connection.js";
      import { createToastStack } from "/toast-host.js";
      import { createProjectPageMetadata, projectAgentSummary } from "/project-page-metadata.js";
      import { createNotificationCenter } from "/notification-center.js";
      import { createNotificationStorage } from "/notification-storage.js";
      import { createNotificationSettings } from "/notification-settings.js";
      import { createProjectAgents } from "/project-agents.js";
      // SPEC-3064 Phase 3 (E6b): the Branches window & cleanup surface moved
      // to /branches-cleanup-surface.js.
      import { createBranchesCleanupSurface } from "/branches-cleanup-surface.js";
      // SPEC-3064 Phase 3 (E6c): the Board & Logs window surface (and its
      // board-surface.js helper imports) moved to /board-logs-surface.js.
      import { createBoardLogsSurface } from "/board-logs-surface.js";
      // SPEC-3064 Phase 3 (E6d): the Knowledge Bridge (Kanban) window surface
      // moved to /knowledge-kanban-surface.js.
      import {
        createKnowledgeKanbanSurface,
        // SPEC #3885 FR-011: the Agents view of a Windowized agent is an Issue
        // header above the interactive terminal, built from the Issue surface's
        // own badge/action vocabulary so both faces read identically.
        issueWaitingReason,
        issueWindowHeaderModel,
        renderIssueWindowHeader,
      } from "/knowledge-kanban-surface.js";
      // SPEC-3064 Phase 3 (E6e): the Profile window surface moved to
      // /profile-window-surface.js.
      import { createProfileWindowSurface } from "/profile-window-surface.js";
      // SPEC-3064 Phase 3 (E7): the project & workspace shell chrome
      // (project tabs + close-tab confirm modal + tab cues, recent projects,
      // open-project menu, picker/onboarding renderers, action availability,
      // window list dropdown, open/clone
      // project modal glue, migration modal glue) moved to
      // /project-shell-surface.js.
      import { createProjectShellSurface } from "/project-shell-surface.js";
      import {
        applyVisibilityTransition,
        attachContainerResizeReflow,
        attachHostResizeReflow,
        classifyProjectWindowVisibility,
        createTerminalFitScheduler,
        createTerminalSnapshotWriteCoordinator,
        createTerminalViewportRefreshScheduler,
        decodeTerminalSnapshotBoundary,
        elementHasLayoutBox,
        gateTerminalInputForReadiness,
        mergeTerminalActivationIntent,
        observeTerminalFontMetricsReady,
        rearmRefreshOnVisible,
        resolveTerminalViewportRefreshSettlement,
        runTerminalActivationSequence,
        runTerminalFitRequest,
        runTerminalRevealActivation,
        scheduleTerminalInitialFit,
        takeTerminalActivationIntent,
        viewportEligibleForRefresh,
      } from "/terminal-viewport-reflow.js";
      // Issue #7702: drop the compositionend echo of an IME commit xterm
      // already sent from keydown. Registered below, after terminal.open().
      import { createTerminalInputCommitGate } from "/terminal-input-commit.js";

      import {
        createProjectionSpliceReceiver,
        createSocketReceiveDispatcher,
      } from "/socket-receive-dispatcher.js";
      import { createTerminalOutputBatcher } from "/terminal-output-buffer.js";
      // SPEC-3064 Phase 3 (E6b): markBranchDetailInterrupted and
      // branchLoadStatusSummary moved with the branches cleanup surface.
      import {
        branchWindowNeedsResync,
        applyBranchEntriesEvent,
      } from "/branch-list-state.js";


      // The project rail and App tools share window selection state.
      import {
        applySurfaceSelection,
        installSurfaceRail,
        surfaceForWindow,
      } from "/surface-rail.js";
      import { createSplitSurfaces } from "/split-surfaces.js";
      import { createAgentsSurface } from "/agents-surface.js";
      import { createBrowserEnv } from "/theme-manager.js";
      import { createWorksSurface } from "/works-surface.js";
      import { issueRecord, issueStartReason, monitorIssuePanels } from "/monitor-issues.js";
      import { createTerminalLinkProvider, opensLink } from "/terminal-links.js";
      import { installServerWidths } from "/terminal-widths.js";
      import { createTerminalTextPreview } from "/terminal-text-preview.js";
      import { createPmWindowModel } from "/pm-chat.js";
      import { windowCommandErrorPresentation } from "/window-command-error.js";
      import { shouldSkipTerminalFocusActivation } from "/clone-modal-focus-guard.js";
      import { createUiTraceProfiler } from "/ui-trace-profiler.js";
      import { bindControlExplanations, setControlExplanation } from "/control-explanations.js";
      import { UI_TRACE_EVENT, createUiTraceWiring } from "/ui-trace-wiring.js";
      // SPEC-3015 — window runtime state normalization extracted from app.js;
      // backed by the generated protocol enum contract (/protocol-enums.js).
      import {
        mapAgentTelemetryState,
        normalizeWindowRuntimeState,
        presetSupportsWaitingStatus,
        selectNextAgentFocusWindowId,
        windowRuntimeLabel,
        windowRuntimeDescription,
      } from "/window-runtime-state.js";
      import {
        applyWindowWorktreeData,
        renderWindowWorktreeBadge,
        shouldShowWindowWorktreeBadge,
        windowWorktreeBadgeView,
        windowWorktreeForm,
      } from "/window-worktree-form.js";

      // SPEC-2356 Operator Design System — boot the chrome shell as soon as the
      // module loads so the theme toggle, hotkey overlay,
      // status strip clock, and Mission Briefing intro are wired before the
      // rest of app.js continues bootstrapping the legacy surfaces.
      let __op;
      try {
        __op = initOperatorShell();
      } catch (error) {
        console.error("operator shell failed during startup", error);
        dismissOperatorBriefing();
        __op = {
          themeManager: null,
          hotkey: null,
        };
      }
      const projectOwnerHealthModel = createUiStateStore(null);
      subscribeProjectOwnerHealth(document, projectOwnerHealthModel, { send, createFocusTrap });
      const runtimeHealthModel = createUiStateStore(null);
      subscribeRuntimeHealth(document, runtimeHealthModel, {
        focusWindow: (windowId) => requestWindowFrame(windowId),
      });
      window.__operatorShell = {
        themeManager: __op.themeManager,
        hotkey: __op.hotkey,
        applyTelemetryCounts: (counts) => applyTelemetryCounts(document, counts),
        applyIssueMonitorStatus: (status) => applyKnowledgeIssueMonitorStatus(status),
        applyRuntimeHealth: (snapshot) => runtimeHealthModel.update(() => snapshot || {}),
      };

      const uiTraceProfiler = createUiTraceProfiler();
      const rail = document.getElementById("workspace-tools");
      for (const control of rail.querySelectorAll("button[title]")) {
        setControlExplanation(control, control.title);
      }
      const railExplanations = bindControlExplanations({ document, root: rail, id: "rail-control-explanation", placement: "right", passThrough: true });

      // SPEC-3064 Phase 3 (E5): the other wizard chrome element refs
      // (dialog/title/meta/summary/body/error/back/cancel/submit) moved to
      // /launch-wizard-surface.js; app.js keeps wizardModal for the modal
      // open-state checks shared with focus shortcuts and terminal focus.
      const wizardModal = document.getElementById("wizard-modal");
      const cloneProjectModal = document.getElementById("clone-project-modal");
      const cloneProjectDialog = cloneProjectModal
        ? cloneProjectModal.querySelector(".modal-shell")
        : null;
      const branchCleanupModal = document.getElementById("branch-cleanup-modal");
      const branchCleanupDialog = branchCleanupModal.querySelector(".modal-shell");
      const migrationModal = document.getElementById("migration-modal");
      const migrationDialog = migrationModal
        ? migrationModal.querySelector(".modal-shell")
        : null;
      const appVersionLabel = document.getElementById("app-version");
      // Issue #7740: the shared header's destinations. A later slice adds a
      // screen by adding its row to /app-chrome.js and its handler here.
      const appChrome = createAppChrome({
        document,
        handlers: {
          decisions: () => openHomeDecisions(),
          pm: () => window.location.assign(HUB_URL_PATH),
          notifications: () => notificationCenter.toggle(),
          // Issue #7639: the project list is the Projects view of the page at `/`.
          projects: () => window.location.assign(HUB_PROJECTS_URL_PATH),
          agents: () => openAgents("ledger"),
          environments: () => openExecutionEnvironments(),
          updates: () => openSurface("updates"),
          bug: () => bugReport.open(),
          settings: () => openSurface("settings"),
          // The rail draws the project's screens; a phone's tabs reach two of them.
          issues: () => openSurface("issues"),
          works: () => openSurface("works"),
        },
      });
      appChrome.mountContext(document.getElementById("app-head-context"));
      appChrome.mountNav(document.getElementById("app-head-nav"));
      appChrome.mountFooterPm(document.getElementById("app-foot-pm"));

      const decoderMap = new Map();
      const pendingSnapshotMap = new Map();
      const detailMap = new Map();
      const windowRuntimeStateMap = new Map();
      // Issue #3884: when each window's runtime state was last observed to change
      // (ms epoch). Feeds the Issue row status row's elapsed-time label.
      const windowRuntimeStateSinceMap = new Map();
      const terminalMap = new Map();
      // Issue #8121: terminal windows whose own-body xterm waits for a first
      // consumer, with the session each was mounted for. Opening one xterm per
      // restored window blocked the page for the square of the window count.
      const deferredTerminalSessions = new Map();
      let terminalFitScheduler = null;
      let terminalViewportRefreshScheduler = null;
      let staleSnapshotRequested = false;
      const terminalOutputBatcher = createTerminalOutputBatcher({
        // The queue retains encoded strings; limits count their decoded RAW
        // bytes, including writes awaiting xterm's completion callback.
        measureBytes: (chunk) => chunk.length / 4 * 3
          - (chunk.endsWith("==") ? 2 : chunk.endsWith("=") ? 1 : 0),
        projectForWindow: (id) => projectWindowContextById(id)?.tab.project_key ?? socketProjectKey,
        mergeChunks: (chunks, windowId) => {
          const decoder = decoderMap.get(windowId);
          if (!decoder) {
            return "";
          }
          return chunks
            .map((chunk) => decoder.decode(decodeBase64(chunk), { stream: true }))
            .join("");
        },
        write: (windowId, text, onWritten) => {
          const runtime = terminalMap.get(windowId);
          if (!runtime) {
            onWritten();
            return;
          }
          runtime.hasOutput = true;
          runtime.outputWrites++;
          try {
            runtime.terminal.write(text, () => {
              runtime.outputWrites--;
              onWritten();
            });
          } catch (error) {
            runtime.outputWrites--;
            throw error;
          }
        },
        onError: (error, windowId, projectKey) => {
          if (!socketProjectKey || projectKey !== socketProjectKey
            || socket?.readyState !== WebSocket.OPEN) return;
          // The batch runs after receive() returns, so recover here rather than
          // letting the dispatcher continue an already torn terminal stream.
          connectSocket(true);
          renderDegradationBanner.report({ source: "terminal:output", error });
        },
        // A terminal nobody looks at gives up its backlog instead of the whole
        // project's connection. The same socket sends its screen once shown.
        isShown: (windowId) => terminalMap.get(windowId)?.isReady === true
          && (workspaceWindowById(windowId)?.is_pm || worksSurface?.contains(windowId) || canRefreshTerminalViewport(windowId)),
        onStale: (windowId) => pendingSnapshotMap.delete(windowId),
        onNeedsSnapshot: () => {
          if (staleSnapshotRequested) return;
          staleSnapshotRequested = true;
          queueMicrotask(() => {
            staleSnapshotRequested = false;
            requestSocketSnapshots();
          });
        },
        // Reports hides the PM renderer, but its VT buffer must keep consuming
        // output at the current grid. Replaying it only after reveal can apply
        // old-width wraps and relative erases to an already resized terminal.
        // Hidden Agents likewise feed the buffer used by Issue previews.
        canWrite: (windowId) => {
          const runtime = terminalMap.get(windowId);
          return runtime?.isReady === true
            && runtime.snapshotWriteCoordinator?.shouldDeferOutput() !== true
            && (workspaceWindowById(windowId)?.is_pm || worksSurface?.contains(windowId) || canRefreshTerminalViewport(windowId));
        },
        onFlush: (windowId) => {
          const runtime = terminalMap.get(windowId);
          if (runtime?.snapshotWriteCoordinator?.shouldDeferOutput() === true) {
            return;
          }
          scheduleTerminalViewportRefresh(windowId);
        },
      });
      const windowMap = new Map();
      let splitSurfaces = null;
      let loadIssueThemes = () => {};
      let updateThemeConnection = () => {};
      let updateRepositoryConnection = () => {};
      let projectSpecs = null;
      let worksSurface = null;
      let agentsSurface = null;
      let rosterHost = null;
      let worksHost = null;
      const textPreviews = new Map();
      const worksPreviousHosts = new Map();
      const renderedWindowElementKeys = new Map();
      const renderedRuntimeStatusKeys = new Map();
      const renderedAgentKanbanBodyKeys = new Map();
      const renderedIssuePreviewBodyKeys = new Map();
      const settingsNavigationModel = createUiStateStore({});
      const renderedIssueWindowHeaderKeys = new Map();
      // SPEC-3064 Phase 3 (E6d): knowledgeBridgeStateMap and the knowledge
      // request-id state moved to /knowledge-kanban-surface.js.
      let startupAutoResumeReadySent = false;
      const pendingMessages = [];
      // Phase 1B extraction map: each entry names the surface that owns the
      // backing state today. New helpers should mutate state through the owning
      // surface instead of adding cross-surface writes here.
      const frontendStateOwners = Object.freeze({
        terminalMap: Object.freeze({
          owner: "terminal-host",
          mutatedBy: Object.freeze([
            "createTerminalRuntime",
            "fitTerminal",
            "writeOutput",
            "replaceTerminalSnapshot",
            "applyStatus",
          ]),
        }),
        windowMap: Object.freeze({
          owner: "workspace-window-manager",
          mutatedBy: Object.freeze([
            "ensureWindow",
            "mountWindowBody",
            "renderWorkspace",
          ]),
        }),
        branchListStateMap: Object.freeze({
          owner: "branches-surface",
          mutatedBy: Object.freeze([
            "ensureBranchListState",
            "renderBranches",
          ]),
        }),
        profileStateMap: Object.freeze({
          owner: "profile-surface",
          mutatedBy: Object.freeze([
            "ensureProfileState",
            "requestProfile",
            "renderProfile",
            "createProfile",
            "flushProfileSave",
            "deleteProfile",
          ]),
        }),
        boardStateMap: Object.freeze({
          owner: "board-surface",
          mutatedBy: Object.freeze([
            "ensureBoardState",
            "renderBoard",
            "requestBoard",
            "requestOlderBoardEntries",
            "submitBoardEntry",
            "focusBoardEntry",
          ]),
        }),
        logStateMap: Object.freeze({
          owner: "logs-surface",
          mutatedBy: Object.freeze([
            "ensureLogState",
            "requestLogs",
            "renderLogs",
            "appendLiveLogEntry",
            "jumpToUnreadLogs",
          ]),
        }),
        knowledgeBridgeStateMap: Object.freeze({
          owner: "knowledge-bridge-surface",
          mutatedBy: Object.freeze([
            "ensureKnowledgeBridgeState",
            "renderKnowledgeBridge",
          ]),
        }),
        wizardState: Object.freeze({
          owner: "launch-wizard-surface",
          state: Object.freeze([
            "launchWizard",
            "launchWizardOpenError",
            "wizardWasOpen",
            "wizardBranchDraft",
            "wizardBranchBackendValue",
          ]),
          mutatedBy: Object.freeze([
            "openIssueLaunchWizard",
            "closeLaunchWizardLocal",
            "sendWizardAction",
            "renderLaunchWizard",
            "flushWizardBranchDraft",
            "syncWizardDraftState",
          ]),
        }),
        projectState: Object.freeze({
          owner: "project-workspace-shell",
          state: Object.freeze([
            "appState",
            "versionState",
            "projectError",
            "viewport",
          ]),
          mutatedBy: Object.freeze([
            "renderAppState",
            "renderWorkspace",
            "renderProjectPicker",
            "renderProjectOnboarding",
          ]),
        }),
      });

      function dismissOperatorBriefing() {
        const briefing = document.getElementById("op-briefing");
        if (!briefing) return;
        briefing.dataset.state = "exiting";
        briefing.hidden = true;
        briefing.setAttribute("aria-hidden", "true");
      }

      // Diagnostic counter for intermittent key-input drops (bugfix/input-key).
      // Incremented on every `terminal.onData` firing so layer-by-layer counts
      // can be diffed against backend `gwt_input_trace` logs.
      let inputTraceSeq = 0;

      let socket = null;
      let socketInputHandoff = null;
      let hubSocket = null;
      let hubReconnectTimer = null;
      const pendingHubMessages = [];
      let socketProjectKey = null;
      // Issue #4538 AC-2: this browser tab is bound to exactly one Project by
      // its `/p/<repo-hash>` URL. The Project WebSocket scope comes from the
      // route, never from in-page selection, so reconnects rebind the same
      // Project and workspace actions never change the URL.
      const routeProjectKey = parseFrontendRoute(window.location.pathname).projectKey;
      if (routeProjectKey) keepLastProject(window, routeProjectKey);
      // Issue #7654: the last decision-count read sent, and the counts of the
      // newest reply: every open project's total, and this project's own.
      let decisionCountsRequested = 0;
      const decisionCountsModel = createUiStateStore({ applied: 0, total: null, atLeast: 0, own: null });
      // Decisions registered by other processes appear within this period, as on Home.
      const DECISION_COUNTS_REFRESH_MS = 5_000;
      const projectExecutionPolicy = createProjectExecutionPolicyModel(routeProjectKey);
      const projectViewReadiness = createProjectViewReadiness({ document, projectKey: routeProjectKey, send });
      const { model: agentActivityModel, applyAgentActivitySnapshot, clearAgentActivity } = createAgentActivityModel(routeProjectKey);
      const { model: rosterModel, applyAgentRosterSnapshot, applyAgentRosterError, applyAgentRosterUsage,
        editAgentMemberName, retryAgentMemberName, clearAgentRosterRename, beginAgentRosterRequest } = createAgentRosterModel(routeProjectKey, {
        onRename: request => {
          if (send(request) !== "sent") applyAgentRosterError({ project_key: routeProjectKey,
            request_id: request.request_id, message: "Name could not be sent. Retry when connected." });
        },
      });
      const projectAgents = createProjectAgents({ projectKey: routeProjectKey, rosterModel, send,
        createCanvas: () => document.createElement("canvas"), onOpenAgents: () => openAgents("ledger") });
      const projectCrewReplyModel = createUiStateStore(null);
      projectCrewReplyModel.subscribe(reply => reply, reply => projectAgents.answered(reply));
      const tuningController = createMemberTuningModel(routeProjectKey, { onSave: request => {
        if (send(request) !== "sent") throw new Error("Profile could not be sent");
      } });
      const { model: scheduleModel, applyAgentScheduleSnapshot, applyAgentScheduleError,
        beginAgentScheduleRequest, clearAgentSchedule } = createAgentScheduleModel(routeProjectKey);
      const { model: switchModel, beginAgentSwitchRequest, applyAgentSwitchSnapshot, applyAgentSwitchError, clearAgentSwitch } = createAgentSwitchModel(routeProjectKey);
      const worksTelemetryModel = createUiStateStore({ sessions: [] });
      const sessionUsageModel = createUiStateStore([]);
      const landedReplyModel = createUiStateStore(null);
      const landedMetric = createLandedMetricModel({ projectKey: () => activeProjectKey(), send });
      // Issue #7741: the execution environment definitions and the last refusal.
      const executionEnvironmentsModel = createUiStateStore({ view: null, refusal: null });
      const poolLoginEventModel = createUiStateStore(null);
      // Issue #7643: the last answer to a Themes screen request.
      const themeRepliesModel = createUiStateStore({ reply: null });
      const repositoryRepliesModel = createUiStateStore({ reply: null });
      // SPEC specs-screen: the last answer to a Specs screen request.
      const specRepliesModel = createUiStateStore({ reply: null });
      let routeProjectMissing = false;
      // Issue #2694 Phase C — per-connection dispatcher so queued messages
      // from a closed socket cannot flush into the next reconnect session
      // (replaying stale terminal_output / workspace_state). `generation`
      // identifies the active WebSocket cycle and is incremented on every
      // open/close transition; the dispatcher's receive() callback gates on
      // it so any inbound work scheduled before the swap is silently
      // dropped after the swap completes.
      let socketReceiveDispatcher = null;
      let socketProjectionSplices = null;
      let socketReceiveDispatcherGeneration = 0;
      let reconnectTimer = null;
      let projectRetryDelay = 0;
      let projectReadyAt = null;
      let focusedId = null;


      // SPEC-3064 Phase 3 (E5): the wizard state (launchWizard /
      // launchWizardOpenError / launchWizardOpening / branch draft /
      // pending action) and wizardInteractionGuard moved to
      // /launch-wizard-surface.js.
      let activeWorkProjection = null;
      const { model: activeWorkProjectionModel, applyActiveWorkProjectionReceiveEvent } = createActiveWorkProjectionModel();
      const agentKanbanPendingPlacement =
        createAgentKanbanPendingPlacementController();
      // SPEC-3064 Phase 3 (E6b): branchCleanupWindowId and the synthetic
      // workspace-cleanup window id moved to /branches-cleanup-surface.js.
      let appState = {
        app_version: "",
        tabs: [],
        active_tab_id: null,
        recent_projects: [],
      };
      const windowCatalogModel = createUiStateStore({
        catalog: { appState, runtimeStates: {}, focusedId: null, version: 0 },
      });
      let reconcilingWindowCatalog = false;

      function catalogActiveWindows(catalog) {
        const state = catalog.appState;
        return state.tabs.find(tab => tab.id === state.active_tab_id)?.workspace?.windows || [];
      }

      // States an agent does not leave by itself; their detail says why.
      const HALTED_RUNTIME_STATES = new Set(["stopped", "exited", "error", "interrupted"]);

      function publishWindowCatalog() {
        if (reconcilingWindowCatalog) return;
        // Camera echoes and other chrome updates do not invalidate the window
        // catalog. Keep its reference stable unless a catalog consumer changed.
        const catalogAppState = {
          active_tab_id: appState.active_tab_id,
          tabs: (appState.tabs || []).map(tab => ({ ...tab,
            // The project list names a tab before its windows arrive.
            workspace: { loaded: Boolean(tab.workspace), windows: tab.workspace?.windows || [] },
          })),
        };
        const runtimeStates = Object.fromEntries(windowRuntimeStateMap);
        const waitingDetails = Object.fromEntries([...detailMap].filter(([id]) => runtimeStates[id] === "waiting"));
        const haltDetails = Object.fromEntries([...detailMap].filter(([id]) => HALTED_RUNTIME_STATES.has(runtimeStates[id])));
        windowCatalogModel.update(state => {
          if (state.catalog.focusedId === focusedId
              && JSON.stringify(state.catalog.waitingDetails || {}) === JSON.stringify(waitingDetails)
              && JSON.stringify(state.catalog.haltDetails || {}) === JSON.stringify(haltDetails)
              && JSON.stringify(state.catalog.appState) === JSON.stringify(catalogAppState)
              && JSON.stringify(state.catalog.runtimeStates) === JSON.stringify(runtimeStates)) return state;
          return { ...state, catalog: {
            appState: catalogAppState, runtimeStates, waitingDetails, haltDetails, focusedId,
            version: state.catalog.version + 1,
          } };
        });
      }

      function publishWindowCatalogRuntime(windowId, status, waitingDetail, haltDetail) {
        if (reconcilingWindowCatalog) return;
        windowCatalogModel.update(state => state.catalog.runtimeStates[windowId] === status
            && state.catalog.waitingDetails?.[windowId] === waitingDetail
            && state.catalog.haltDetails?.[windowId] === haltDetail ? state : ({
          ...state, catalog: { ...state.catalog,
            waitingDetails: { ...state.catalog.waitingDetails, [windowId]: waitingDetail },
            haltDetails: { ...state.catalog.haltDetails, [windowId]: haltDetail },
            runtimeStates: { ...state.catalog.runtimeStates, [windowId]: status },
            version: state.catalog.version + 1,
          },
        }));
      }

      function publishWindowCatalogFocus() {
        if (reconcilingWindowCatalog) return;
        windowCatalogModel.update(state => state.catalog.focusedId === focusedId ? state : ({
          ...state, catalog: { ...state.catalog, focusedId, version: state.catalog.version + 1 },
        }));
      }
      let hubCatalog = null;
      // Issue #3365: renderedWorkspaceWindowsKey moved into
      // workspaceRenderSync (see /issue-render-sync.js) so a failed sync
      // never leaves a committed key behind.
      let renderedAppVersionLabel = null;
      let renderedOperatorTelemetryKey = "";
      // SPEC-3064 Phase 3 (E7): the rendered-key slots for the moved chrome
      // renderers (recent projects, window list, picker, onboarding, action
      // availability) moved to
      // /project-shell-surface.js.

      // SPEC-3064 Phase 3 (E7): recentProjectsRenderKey moved to
      // /project-shell-surface.js with the recent-projects renderers.
      function appendRenderKeyPart(parts, value) {
        const text = String(value ?? "");
        parts.push(String(text.length), ":", text, "\u001f");
      }

      function appendWindowPlacementRenderKey(parts, windowData) {
        const placement = windowData?.placement || {};
        appendRenderKeyPart(parts, "placement_kind");
        appendRenderKeyPart(parts, placement.kind || "surface");
        appendRenderKeyPart(parts, "placement_board");
        appendRenderKeyPart(parts, placement.board_id || "");
        appendRenderKeyPart(parts, "placement_lane");
        appendRenderKeyPart(parts, placement.lane_id || "");
        appendRenderKeyPart(parts, "placement_order");
        appendRenderKeyPart(parts, placement.order ?? "");
        appendRenderKeyPart(parts, "placement_collapsed");
        appendRenderKeyPart(parts, Boolean(placement.collapsed));
      }

      function workspaceWindowsRenderKey(workspace) {
        const windows = workspace?.windows || [];
        const parts = [];
        appendRenderKeyPart(parts, "agents_hosted");
        appendRenderKeyPart(parts, Boolean(worksHost));
        appendRenderKeyPart(parts, "active_tab_id");
        appendRenderKeyPart(parts, appState?.active_tab_id || null);
        appendRenderKeyPart(parts, "active_window_ids");
        appendRenderKeyPart(parts, windows.length);
        for (const windowData of windows) {
          appendRenderKeyPart(parts, windowData?.id || "");
        }
        appendRenderKeyPart(parts, "all_project_window_ids");
        for (const windowId of allProjectWindowIds()) {
          appendRenderKeyPart(parts, windowId);
        }
        appendRenderKeyPart(parts, "windows");
        appendRenderKeyPart(parts, windows.length);
        for (const windowData of windows) {
          appendRenderKeyPart(parts, "id");
          appendRenderKeyPart(parts, windowData?.id || "");
          appendRenderKeyPart(parts, "preset");
          appendRenderKeyPart(parts, windowData?.preset || "");
          appendRenderKeyPart(parts, "title");
          appendRenderKeyPart(parts, windowData?.title || "");
          appendRenderKeyPart(parts, "dynamic_title");
          appendRenderKeyPart(parts, windowData?.dynamic_title || "");
          appendRenderKeyPart(parts, "dynamic_title_detail");
          appendRenderKeyPart(parts, windowData?.dynamic_title_detail || "");
          appendRenderKeyPart(parts, "purpose_title");
          appendRenderKeyPart(parts, windowData?.purpose_title || "");
          appendRenderKeyPart(parts, "agent_id");
          appendRenderKeyPart(parts, windowData?.agent_id || "");
          appendRenderKeyPart(parts, "agent_name");
          appendRenderKeyPart(parts, windowData?.agent_name || "");
          appendRenderKeyPart(parts, "display_title");
          appendRenderKeyPart(parts, windowDisplayTitle(windowData));
          appendRenderKeyPart(parts, "session_id");
          appendRenderKeyPart(parts, windowData?.session_id || "");
          appendRenderKeyPart(parts, "is_pm");
          appendRenderKeyPart(parts, Boolean(windowData?.is_pm));
          appendRenderKeyPart(parts, "surface_owner");
          appendRenderKeyPart(parts, windowData?.surface_owner || "");
          appendRenderKeyPart(parts, "agent_color");
          appendRenderKeyPart(parts, windowData?.agent_color || "");
          appendRenderKeyPart(parts, "worktree_form");
          appendRenderKeyPart(parts, windowWorktreeForm(windowData));
          appendRenderKeyPart(parts, "status");
          appendRenderKeyPart(parts, windowData?.status || "");
          // SPEC #3885 T-020: a start-time-only broadcast must reach the elapsed label.
          appendRenderKeyPart(parts, "runtime_started_at_ms");
          appendRenderKeyPart(parts, windowData?.runtime_started_at_ms ?? "");
          appendWindowPlacementRenderKey(parts, windowData);
        }
        return parts.join("");
      }

      function windowRuntimeStatusRenderKey(windowId, runtimeState, effectiveDetail, windowData) {
        const parts = [];
        appendRenderKeyPart(parts, "id");
        appendRenderKeyPart(parts, windowId || "");
        appendRenderKeyPart(parts, "mounted");
        appendRenderKeyPart(parts, windowMap.has(windowId));
        appendRenderKeyPart(parts, "runtime_state");
        appendRenderKeyPart(parts, runtimeState || "");
        appendRenderKeyPart(parts, "detail");
        appendRenderKeyPart(parts, effectiveDetail || "");
        appendRenderKeyPart(parts, "preset");
        appendRenderKeyPart(parts, windowData?.preset || "");
        appendRenderKeyPart(parts, "runtime_visible");
        appendRenderKeyPart(parts, shouldShowRuntimeStatus(windowData));
        appendRenderKeyPart(parts, "agent_state");
        appendRenderKeyPart(parts, mapAgentTelemetryState(runtimeState));
        return parts.join("");
      }

      function windowElementRenderKey(windowData) {
        const parts = [];
        appendRenderKeyPart(parts, "id");
        appendRenderKeyPart(parts, windowData.id || "");
        appendRenderKeyPart(parts, "preset");
        appendRenderKeyPart(parts, windowData.preset || "");
        appendRenderKeyPart(parts, "title");
        appendRenderKeyPart(parts, windowData.title || "");
        appendRenderKeyPart(parts, "dynamic_title");
        appendRenderKeyPart(parts, windowData.dynamic_title || "");
        appendRenderKeyPart(parts, "dynamic_title_detail");
        appendRenderKeyPart(parts, windowData.dynamic_title_detail || "");
        appendRenderKeyPart(parts, "purpose_title");
        appendRenderKeyPart(parts, windowData.purpose_title || "");
        appendRenderKeyPart(parts, "agent_id");
        appendRenderKeyPart(parts, windowData.agent_id || "");
        appendRenderKeyPart(parts, "agent_name");
        appendRenderKeyPart(parts, windowData.agent_name || "");
        appendRenderKeyPart(parts, "agent_color");
        appendRenderKeyPart(parts, windowData.agent_color || "");
        appendRenderKeyPart(parts, "worktree_form");
        appendRenderKeyPart(parts, windowWorktreeForm(windowData));
        appendRenderKeyPart(parts, "status");
        appendRenderKeyPart(parts, windowData.status || "");
        appendRenderKeyPart(parts, "runtime_state");
        appendRenderKeyPart(parts, runtimeStateForWindow(windowData));
        appendRenderKeyPart(parts, "detail");
        appendRenderKeyPart(parts, detailMap.get(windowData.id) || "");
        appendRenderKeyPart(parts, "display_title");
        appendRenderKeyPart(parts, windowDisplayTitle(windowData));
        appendRenderKeyPart(parts, "title_tooltip");
        appendRenderKeyPart(parts, windowTitleTooltip(windowData));
        appendRenderKeyPart(parts, "role_badge");
        appendRenderKeyPart(parts, windowRoleBadgeLabel(windowData));
        appendWindowPlacementRenderKey(parts, windowData);
        return parts.join("");
      }

      // SPEC-3671 FR-007 / FR-011: the Issue preview pane is driven by workspace
      // state (which agents exist, what they are doing), not by knowledge events, so
      // it needs its own render key to stay live.
      function issuePreviewBodyRenderKey(issueWindow) {
        const parts = [];
        appendRenderKeyPart(parts, "issue_window_id");
        appendRenderKeyPart(parts, issueWindow?.id || "");
        for (const windowData of activeWorkspace().windows || []) {
          if (windowData?.placement?.kind !== "issue_preview") {
            continue;
          }
          appendRenderKeyPart(parts, "id");
          appendRenderKeyPart(parts, windowData.id || "");
          appendRenderKeyPart(parts, "issue_number");
          appendRenderKeyPart(parts, windowData.placement.issue_number ?? "");
          appendRenderKeyPart(parts, "host");
          appendRenderKeyPart(parts, windowData.placement.issue_window_id || "");
          appendRenderKeyPart(parts, "title");
          appendRenderKeyPart(parts, windowDisplayTitle(windowData));
          appendRenderKeyPart(parts, "role");
          appendRenderKeyPart(parts, windowRoleBadgeLabel(windowData));
          appendRenderKeyPart(parts, "status");
          appendRenderKeyPart(parts, runtimeStateForWindow(windowData));
          // Issue #3884: the status row shows the activity line and elapsed time.
          appendRenderKeyPart(parts, "activity");
          appendRenderKeyPart(parts, windowActivityDetail(windowData));
          // SPEC #3885 T-020: the backend start time drives the elapsed label.
          appendRenderKeyPart(parts, "started_at");
          appendRenderKeyPart(parts, windowData.runtime_started_at_ms ?? "");
          appendRenderKeyPart(parts, "since_minute");
          const since = windowRuntimeStateSinceMap.get(windowData.id);
          appendRenderKeyPart(
            parts,
            Number.isFinite(since) ? Math.floor((Date.now() - since) / 60000) : "",
          );
        }
        return parts.join("");
      }

      function agentKanbanBodyRenderKey(boardWindow) {
        const parts = [];
        const windows = activeWorkspace().windows || [];
        const linkedIssues = new Set();
        appendRenderKeyPart(parts, "board_id");
        appendRenderKeyPart(parts, boardWindow?.id || "");
        for (const windowData of windows) {
          if (!isAgentKanbanPlacement(windowData)) {
            continue;
          }
          const placement = windowData.placement || {};
          if (placement.board_id !== boardWindow?.id) {
            continue;
          }
          appendRenderKeyPart(parts, "id");
          appendRenderKeyPart(parts, windowData.id || "");
          appendRenderKeyPart(parts, "preset");
          appendRenderKeyPart(parts, windowData.preset || "");
          appendRenderKeyPart(parts, "session_id");
          appendRenderKeyPart(parts, windowData.session_id);
          appendRenderKeyPart(parts, "linked_issue");
          appendRenderKeyPart(parts, windowData.linked_issue_number ?? "");
          const issueNumber = Number(windowData.linked_issue_number);
          if (Number.isInteger(issueNumber) && issueNumber > 0) linkedIssues.add(issueNumber);
          appendRenderKeyPart(parts, "title");
          appendRenderKeyPart(parts, windowDisplayTitle(windowData));
          appendRenderKeyPart(parts, "role");
          appendRenderKeyPart(parts, windowRoleBadgeLabel(windowData));
          appendRenderKeyPart(parts, "status");
          appendRenderKeyPart(parts, runtimeStateForWindow(windowData));
          appendWindowPlacementRenderKey(parts, windowData);
        }
        for (const windowData of windows) {
          const issueNumber = Number(windowData.linked_issue_number);
          if (!isAgentWindowPreset(windowData.preset) || isContainedPlacement(windowData)
              || !linkedIssues.has(issueNumber)) continue;
          appendRenderKeyPart(parts, "existing_issue_window");
          appendRenderKeyPart(parts, windowData.id || "");
          appendRenderKeyPart(parts, issueNumber);
        }
        return parts.join("");
      }

      // SPEC-3064 Phase 3 (E7): projectPickerRenderKey /
      // projectOnboardingRenderKey and the
      // migration / clone-project modal state moved to
      // /project-shell-surface.js with their renderers.
      let versionState = { current: "", latest: "" };
      let pendingAboutHashOpen = false;
      let projectError = "";
      const TERMINAL_SELECTION_DRAG_THRESHOLD = 4;

      // SPEC-3064 Phase 3 (E3): the Project Index window surface (per-project
      // index status map, Index search state, render/search/open helpers, and
      // the Index window mount) moved to /project-index-search-surface.js.
      // app.js keeps the receive(), Settings, knowledge-mount, and
      // window-cleanup call sites and wires them through this factory.
      const {
        setIndexStatus,
        handleProjectIndexSearchResults,
        handleProjectIndexSearchError,
        resyncProjectIndexSearch,
        mountProjectIndexSurface,
        disposeIndexSearchWindow,
        pendingIndexOpenTargetsByPreset,
        getIndexStatus,
      } = createProjectIndexSearchSurface({
        send,
        sendWindowFocus: (id) => socketTransport.send({ kind: "focus_window", id }),
        focusWindowLocally,
        activeProjectTab,
        focusOrSpawnPreset,
        knowledgeKindForPreset,
        // These live in surfaces whose factories run after this one, so close
        // over the bindings instead of passing consts that are not set yet.
        focusBoardEntry: (entryId) => focusBoardEntry(entryId),
        openSpec: (id) => {
          projectSpecs.openSpec(id);
          openSurface("specs");
        },
        showFile: (target) => {
          repositoryScreen.showFile(target);
          openSurface("branches");
        },
        requestKnowledgeDetail: (...args) => requestKnowledgeDetail(...args),
        notify: (notice) => alertsToasts.push(notice),
        storage: () => window.localStorage,
        // SPEC-3064 Phase 3 (E4): these two live in the settings surface,
        // whose factory runs after this one — close over the bindings
        // instead of passing the (not yet initialized) consts directly.
        renderIndexPanelInAllSettingsWindows: () =>
          renderIndexPanelInAllSettingsWindows(),
        requestFullIndexStatusRefresh: () => requestFullIndexStatusRefresh(),
      });

      function formatVersionLabel() {
        const current = versionState.current;
        const latest = versionState.latest;
        if (!current) {
          return "";
        }
        if (latest && latest !== current) {
          return `v${current} -> v${latest}`;
        }
        return `v${current}`;
      }

      function renderAppVersion() {
        const label = formatVersionLabel();
        if (renderedAppVersionLabel === label) {
          return;
        }
        renderedAppVersionLabel = label;
        appVersionLabel.hidden = !label;
        appVersionLabel.textContent = label;
        appVersionLabel.title = label;
      }

      function setVersionState(current, latest = null) {
        if (current) {
          versionState.current = current;
        }
        if (!latest || latest === versionState.current) {
          versionState.latest = "";
        } else {
          versionState.latest = latest;
        }
        renderAppVersion();
        if (pendingAboutHashOpen && versionState.current) {
          pendingAboutHashOpen = false;
          releaseNotesWindow.openAbout(versionState.current || null);
        }
      }

      function presetSurface(preset) {
        if (
          preset === "shell" ||
          preset === "claude" ||
          preset === "codex" ||
          preset === "agent"
        ) {
          return "terminal";
        }
        if (preset === "agent_kanban") {
          return "agent-kanban";
        }
        if (preset === "branches") {
          return "knowledge";
        }
        if (preset === "profile") {
          return "profile";
        }
        if (preset === "board") {
          return "board";
        }
        if (preset === "logs") {
          return "logs";
        }
        if (
          preset === "issue" ||
          preset === "issue_monitor" ||
          preset === "spec"
        ) {
          return "knowledge";
        }
        if (preset === "index") {
          return "index";
        }
        if (preset === "work" || preset === "workspace") {
          return "knowledge";
        }
        if (preset === "settings") return "settings";
        return "mock";
      }

      function knowledgeKindForPreset(preset) {
        if (["issue", "issue_monitor", "spec", "work", "workspace", "branches"].includes(preset)) {
          return "issue";
        }
        return null;
      }

      function send(message) {
        const liveInputHandoff = (message.kind === "terminal_input" || message.kind === "pane_send_input")
          && socket?.readyState !== WebSocket.OPEN
          && socketInputHandoff?.projectKey === activeProjectKey()
          && socketProjectKey === activeProjectKey()
          && socketInputHandoff.socket.readyState === WebSocket.OPEN;
        return sendOnSocket(message, liveInputHandoff ? socketInputHandoff.socket : socket);
      }

      function sendOnSocket(message, socket) {
        if (message.kind === "attach_files" || message.kind === "paste_image_uploaded") {
          // Attachments belong to the captured target and this connection only.
          if (!activeProjectKey() || message.expected_target?.project_key !== activeProjectKey()
              || !socket || socket.readyState !== WebSocket.OPEN || socketProjectKey !== activeProjectKey()) return "unavailable";
          try { socket.send(JSON.stringify(message)); return "sent"; }
          catch { return "outcome_unknown"; }
        }
        if (isHubNavigationMessage(message.kind)) {
          if (hubSocket?.readyState === WebSocket.OPEN) {
            hubSocket.send(JSON.stringify(message));
            return "sent";
          }
          pendingHubMessages.push(message);
          return "queued";
        }
        if ((message.kind === "terminal_input" || message.kind === "pane_send_input")
          && !activeProjectKey()) {
          connectionOverlay.reportInputDropped();
          return "unavailable";
        }
        // These explicit writes belong to this live connection.
        // Never replay an unacknowledged write after reconnect.
        if (["add_pool_account", "sign_in_pool_account", "save_copilot_account", "move_pool_account", "use_pool_account", "delete_pool_account",
              "resume_next_pool_account", "pool_account_login_input", "close_pool_account_login"].includes(message.kind) ||
            ["confirm_close_project", "cancel_close_project", "preview_close_project", "project_view_ready", "restart_wedged_owner", "cancel_pm_request_task", "reopen_pm_request_task", "answer_decision", "defer_decision", "delete_theme", "edit_issue_subtask", "change_project_crew"].includes(message.kind) ||
            message.kind === "repair_pm_registration" || message.kind === "bug_report" || (message.kind === "set_project_autonomy" && message.force_stop) ||
            (message.kind === "agent_switch" && message.action.kind !== "read") ||
            (message.kind === "agent_roster" && message.action.kind !== "read") || message.kind === "set_pm_launch_profile" || message.kind === "set_agent_execution_environments" ||
            (message.kind === "get_hook_doctor" && message.repair === true) || message.kind === "update_user_hooks") {
          if (!socket || socket.readyState !== WebSocket.OPEN || socketProjectKey !== activeProjectKey()) return "unavailable";
          try { socket.send(JSON.stringify(message)); return "sent"; } catch (_err) { return "unavailable"; }
        }
        if (socket && socket.readyState === WebSocket.OPEN
          && socketProjectKey === activeProjectKey()) {
          socket.send(JSON.stringify(message));
          return "sent";
        }
        // Keystrokes depend on the program's current prompt. Never replay
        // them after reconnecting into a potentially different prompt (#4941).
        if (message.kind === "terminal_input" || message.kind === "pane_send_input") {
          connectionOverlay.reportInputDropped();
          return "unavailable";
        }
        // Attention and acknowledgements describe this connection; never replay
        // stale focus, permission, or revisions after reconnect.
        if (message.kind === "project_aggregate_ack" || message.kind === "project_client_attention" || message.kind === "native_notification_permission" || message.kind === "load_landed_metric") return "unavailable";
        // Retain the origin across reconnects: switching projects must never
        // replay input or actions through another project's connection.
        pendingMessages.push({ projectKey: activeProjectKey(), message });
        return "queued";
      }

      function sendKnowledgeSemanticSearchNow(message) {
        // Semantic search owns its retry lifecycle and must never enter the
        // generic reconnect queue. Keep the OPEN check and direct send in one
        // synchronous operation; a close race is reported as false.
        const activeSocket = socket;
        if (!activeSocket || activeSocket.readyState !== WebSocket.OPEN
          || socketProjectKey !== activeProjectKey()) {
          return false;
        }
        try {
          activeSocket.send(JSON.stringify(message));
          return true;
        } catch (_err) {
          return false;
        }
      }

      const { receive: applyUiTraceReceiveEvent, ...uiTraceWiring } = createUiTraceWiring({
        profiler: uiTraceProfiler,
        send,
        alert: (message) => window.alert(message),
        log: (message) => console.info(message),
      });
      const traceUi = uiTraceWiring.traceUi;
      const traceMeasure = uiTraceWiring.traceMeasure;

      // #7879: the command palette is abolished (SPEC #7007 item 36). UI trace
      // stays a developer diagnostic reachable from the devtools console.
      window.__operatorShell.uiTrace = {
        start: uiTraceWiring.start,
        stop: uiTraceWiring.stop,
      };

      const {
        handleUpdateState: applyUpdateState,
        handleUpdateAutoApply: applyUpdateAutoApply,
        handleUpdateProgress: applyUpdateProgress,
        handleUpdateApplyError: applyUpdateApplyError,
        handleUpdateReady: applyUpdateReady,
        handleUpdateDownloadStatus: applyUpdateDownloadStatus,
        handleUpdateApplyPendingPersisted: applyUpdateApplyPendingPersisted,
        handleUpdateSettings: applyUpdateSettings,
        ...updateCtaController
      } = createUpdateCtaController({
        document,
        send,
        setVersionState,
        confirmUpdate: (version) =>
          window.confirm(`Apply update to v${version} now?\n\ngwt will restart automatically.`),
        openReleaseNotes: (version) => releaseNotesWindow.open(version || null),
        onStagedChange: () => releaseNotesWindow.refreshStaged(),
      });

      const { handlePayload: applyReleaseNotesPayload, handleError: applyReleaseNotesError, ...releaseNotesWindow } = createReleaseNotesWindow({
        document,
        send,
        show: () => openSurface("updates"),
        overviewModel: updateCtaController.overviewModel,
        overviewActions: updateCtaController.overviewActions,
        getVersions: () => versionState,
        beginUpdateDownloading: (version) =>
          updateCtaController.beginDownloadingFor(version),
      });

      const { applyBugReportEvent, ...bugReport } = createBugReport({ document, send });

      function consumeAboutHash() {
        if (window.location.hash === "#about") {
          if (window.history && typeof window.history.replaceState === "function") {
            window.history.replaceState(
              null,
              "",
              `${window.location.pathname}${window.location.search}`,
            );
          }
          if (versionState.current) {
            releaseNotesWindow.openAbout(versionState.current || null);
          } else {
            pendingAboutHashOpen = true;
          }
        }
      }
      window.addEventListener("hashchange", consumeAboutHash);
      consumeAboutHash();

      if (appVersionLabel && !appVersionLabel.dataset.releaseNotesBound) {
        appVersionLabel.dataset.releaseNotesBound = "true";
        const openReleaseNotesFromLabel = () => {
          releaseNotesWindow.open(versionState.latest || versionState.current || null);
        };
        appVersionLabel.addEventListener("click", openReleaseNotesFromLabel);
        appVersionLabel.addEventListener("keydown", (event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            openReleaseNotesFromLabel();
          }
        });
      }

      const updateRestartImpactModel = createUiStateStore(null);
      updateRestartImpactModel.subscribe(impact => impact, impact => {
        if (impact) updateCtaController.handleUpdateRestartImpact(impact);
      });
      const updateCheckResultModel = createUiStateStore(null);
      updateCheckResultModel.subscribe(event => event, event => {
        if (event) updateCtaController.handleUpdateCheckResult(event);
        // Issue #7248: a failed settled apply stays in the history.
        if (event) updateApplyResultModel.update(() => event.previous_failure ?? null);
      });

      // SPEC-2359 W-17 (FR-399): explicit full-screen overlay while the
      // WebSocket bridge is down — a tiny status-strip label alone reads as
      // a frozen app when every click needs the socket.
      const connectionOverlay = createConnectionOverlay({
        document,
        onInputDropped: (reconnected) => alertsToasts.push({
          id: "terminal-input-dropped",
          level: "warn",
          title: reconnected ? "Connection restored" : "Input not sent",
          message: reconnected
            ? "Input typed while disconnected was discarded and was not resent. Retype it when ready."
            : "Input typed while disconnected was discarded. Retype it after reconnecting.",
        }),
      });

      // Issue #3365 — persistent notice for render/receive failures that the
      // resilient paths below swallow (dispatcher warn-and-continue, per-window
      // sync isolation). Console-only reporting left the user with a silently
      // stale minimap / window list until reload.
      const renderDegradationBanner = createRenderDegradationBanner({ document });
      const { receive: applyWorkspaceStateNoticeReceiveEvent } = createWorkspaceStateNotice({ document, send });

      // Issue #3365 — owns renderedWorkspaceWindowsKey's lifecycle: the key is
      // committed only after a fully clean per-window sync, so a degraded
      // render retries on the next workspace_state instead of being
      // diff-skipped into a frozen minimap / window list / telemetry.
      const workspaceRenderSync = createWorkspaceRenderSync({
        onDegraded: (failures) => {
          for (const failure of failures) {
            console.warn(
              "[render-workspace] %s failed — continuing degraded",
              failure.label,
              failure.item,
              failure.error,
            );
          }
          renderDegradationBanner.report({ source: "render_workspace" });
        },
      });

      function showConnectionStatus(connected) {
        // The transport can resume reads immediately, but a new handshake
        // alone is not evidence of recovery after repeated short connections.
        if (connected && projectRetryDelay > 1000 && projectReadyAt === null) return;
        connectionOverlay.setConnected(connected);
        // SPEC-3038 US-4: the Status Strip (plus the SPEC-2359 W-17 full-
        // screen overlay above) is the home for connection state. The class
        // is set on the strip element and consumed via CSS.
        const strip = document.getElementById("op-status-strip");
        const connectionStatusLabel = strip?.querySelector(
          "[data-role='connection-label']",
        );
        if (connectionStatusLabel) {
          connectionStatusLabel.textContent = connected ? "Connected" : "Disconnected";
        }
        if (strip) {
          strip.classList.toggle("op-status-strip--offline", !connected);
        }
      }

      function setConnectionState(connected, recoverSnapshots = false) {
        if (!connected) { landedMetric.clear(); clearAgentActivity(); clearAgentSchedule(); clearAgentSwitch(); clearAgentRosterRename(); tuningController.disconnectTuning(); }
        else if (worksHost) landedMetric.request();
        showConnectionStatus(connected);
        updateThemeConnection(connected);
        updateRepositoryConnection(connected);
        handleLaunchWizardTransportChange(connected);
        if (!connected) {
          failAgentEnvironmentPriority("Connection lost before the priority change was confirmed.");
          executionEnvironments.connectionLost();
        } else if (rosterHost) {
          send({ kind: "get_execution_environments" });
        }
        if (connected) executionEnvironments.refreshVisibleAccounts();
        if (connected) requestDecisionCounts();
        // SPEC #3170 AS-17.2: disconnect invalidates every silent semantic
        // retry owner; reconnect restarts degraded open windows at 5s.
        if (typeof handleKnowledgeTransportChange === "function") {
          handleKnowledgeTransportChange(connected, recoverSnapshots);
        }
        if (!connected) {
          for (const [windowId, state] of branchListStateMap.entries()) {
            let shouldRenderBranches = false;
            // Issue #4433: the cleanup keeps running on the backend, so a
            // dropped socket must not be painted as a cleanup failure. Mark
            // the status feed interrupted and re-sync on reconnect instead.
            // The surface repaints the cleanup owner itself, because a
            // Workspace-hosted cleanup is not a Branches list render.
            markRunningBranchCleanupConnectionInterrupted(windowId);
            if (failLoadingBranchesOnConnectionLoss(windowId, state)) {
              shouldRenderBranches = true;
            }
            if (shouldRenderBranches) {
              renderBranches(windowId);
            }
          }
        } else {
          // FR-064: reconnect self-heal. Re-hydrate any open Branches window
          // whose detail check was interrupted by an evict/reconnect so the
          // interrupted notice clears automatically — without a manual Refresh.
          for (const [windowId, state] of branchListStateMap.entries()) {
            if (branchWindowNeedsResync(state)) {
              requestBranches(windowId);
            }
          }
        }
      }

      function activeProjectKey() {
        if (routeProjectKey) return routeProjectKey;
        const key = activeProjectTab()?.project_key;
        return typeof key === "string" && /^[0-9a-f]{16}$/.test(key) ? key : null;
      }

      function websocketUrl(projectKey = activeProjectKey()) {
        return routeWebSocketUrl(window.location.href, projectKey);
      }

      // Issue #8121: opt this page's project socket into spliced projection
      // and roster frames. A server without the capability ignores the query.
      function projectionSpliceWebSocketUrl(projectKey) {
        const url = new URL(websocketUrl(projectKey));
        url.searchParams.set("projection_splice", "2");
        return url.toString();
      }

      // Issue #4538 AC-1: the route's hash resolved to no open or Recent
      // Project. Show the path-free not-found view and stop reconnecting.
      const projectRouteNotFoundModel = createUiStateStore(false);
      projectRouteNotFoundModel.subscribe(missing => missing, missing => {
        if (missing) showProjectRouteNotFound();
      });
      function showProjectRouteNotFound() {
        routeProjectMissing = true;
        connectionOverlay.dispose();
        if (reconnectTimer) clearTimeout(reconnectTimer);
        reconnectTimer = null;
        if (hubReconnectTimer) clearTimeout(hubReconnectTimer);
        hubReconnectTimer = null;
        for (const connection of [socket, hubSocket, socketInputHandoff?.socket]) {
          try { connection?.close(); } catch { /* already closed */ }
        }
        socketInputHandoff = null;
        renderRouteNotFound(document);
      }

      function resyncSocketSurfaces() {
        if (!socketProjectKey) return;
        const ids = (activeWorkspace()?.windows || []).map((entry) => entry.id);
        resyncBoardLogs(ids);
        resyncBranches([...ids, REPOSITORY_SCREEN_ID]);
        resyncKnowledge(ids);
        resyncProfile(ids);
        resyncProjectIndexSearch(ids);
        resyncSettings();
      }

      function requestSocketSnapshots() {
        if (socket?.readyState !== WebSocket.OPEN) return;
        send({ kind: "frontend_ready" });
        releaseNotesWindow.reconnect();
        resyncSocketSurfaces();
        if (socketProjectKey) requestVisiblePmReports(true);
      }

      function closeSocketInputHandoff() {
        const handoff = socketInputHandoff;
        socketInputHandoff = null;
        handoff?.socket.close();
      }

      function handleSocketOpen(recoverSnapshots = false) {
        closeSocketInputHandoff();
        socketReceiveDispatcher?.dispose?.();
        socketReceiveDispatcherGeneration += 1;
        const ownGeneration = socketReceiveDispatcherGeneration;
        socketReceiveDispatcher = createSocketReceiveDispatcher({
          receive: (event) => {
            if (ownGeneration !== socketReceiveDispatcherGeneration) {
              return;
            }
            receive(event);
            // #8126: receive can itself replace this socket. Only the active
            // generation can confirm that the Project snapshot was applied.
            if (event.kind === "workspace_state" && event.workspace && socketProjectKey
              && ownGeneration === socketReceiveDispatcherGeneration && projectReadyAt === null) {
              projectReadyAt = performance.now();
              if (projectRetryDelay > 1000) showConnectionStatus(true);
            }
          },
          onTrace: (kind, fields) => {
            traceUi(kind, fields);
          },
          shouldTrace: uiTraceWiring.isTracing,
          onResync: (reason) => {
            if (ownGeneration !== socketReceiveDispatcherGeneration) return;
            // A native receive backlog precedes snapshots on the old socket.
            // Replace the transport so a torn stream cannot precede recovery.
            if ((reason === "visible" || reason === "overflow" || reason === "receive-error") && socketProjectKey) connectSocket(true);
            else requestSocketSnapshots();
          },
          // Issue #3365 — a receive() failure keeps the event stream alive but
          // must not stay console-only: surface it as a degradation notice.
          onReceiveError: (error, eventKind) => {
            renderDegradationBanner.report({
              source: `receive:${eventKind || "unknown"}`,
              error,
            });
          },
        });
        projectPageMetadata.resetConnection();
        projectViewReadiness.connectionLost();
        // A restarted backend has its own restore gate, even when this page survives.
        startupAutoResumeReadySent = false;
        setConnectionState(true, recoverSnapshots);
        if (socket !== earlyReadySocket) send({ kind: "frontend_ready" });
        earlyReadySocket = null;
        closeProjectController.reconnect();
        if (socketProjectKey) projectPageMetadata.reportAttention();
        let replayedReleaseNotesId = null;
        const replayedWorkAdvisoryIds = [];
        for (let index = 0; index < pendingMessages.length;) {
          const pending = pendingMessages[index];
          if (pending.projectKey !== socketProjectKey) {
            index += 1;
            continue;
          }
          pendingMessages.splice(index, 1);
          if (recoverSnapshots === true && pending.message.kind === "load_knowledge_bridge") {
            const state = knowledgeBridgeStateMap.get(pending.message.id);
            if (state?.loadQueued && state.loadRequestId === pending.message.request_id
              && (activeWorkspace()?.windows || []).some(entry => entry.id === pending.message.id)) continue;
          }
          socket.send(JSON.stringify(pending.message));
          if (pending.message.kind === "open_release_notes") replayedReleaseNotesId = pending.message.id;
          if (pending.message.kind === "request_work_advisory") replayedWorkAdvisoryIds.push(pending.message.request_id);
        }
        resyncWorkAdvisory(replayedWorkAdvisoryIds);
        // Issue #4433 AC-2: this client has a new client_id, so it missed
        // every cleanup event emitted while it was away. Re-subscribe to the
        // operations it still shows as running.
        if (recoverSnapshots === true) resyncSocketSurfaces();
        else if (socketProjectKey) {
          resyncSettings();
          // frontend_ready omits these snapshots; release reads lost with the old client.
          const ids = (activeWorkspace()?.windows || []).map(entry => entry.id);
          resyncBoardLogs(ids);
          resyncProfile(ids);
          resyncProjectIndexSearch(ids);
        }
        releaseNotesWindow.reconnect(replayedReleaseNotesId);
        bugReport.reconnect();
        syncRunningBranchCleanups();
        requestVisiblePmReports(true);
        if (socketProjectKey && rosterHost) {
          // Registration needs both catalogs even when Settings is not mounted.
          send({ kind: "list_supported_agents" });
          send({ kind: "list_custom_agents" });
        } else {
          requestSupportedAgentRefresh();
        }
      }

      function handleSocketMessage(event) {
        // Issue #8121: rebuild spliced projection frames in arrival order,
        // before any frame is dropped or coalesced, so the per-kind sequence
        // stays aligned with the server.
        if (typeof event.data === "string") socketProjectionSplices?.text(event.data);
        else if (event.data instanceof ArrayBuffer) {
          try {
            event = { data: socketProjectionSplices.binary(event.data) };
            // The live test bridge records text frames off the socket; hand
            // it the rebuilt frame it cannot read from the binary one.
            if (window.__gwtPlaywrightTestBridge === true) window.__gwtPlaywrightRecordFrame?.(event.data);
          } catch (error) {
            // A frame that does not continue the stream cannot be repaired in
            // place: a fresh connection restarts every kind from full text.
            console.warn("[ws] projection splice rejected; reconnecting", error);
            connectSocket(true);
            return;
          }
        }
        if (!socketReceiveDispatcher) {
          return;
        }
        // Browser chrome must update while background tabs suspend rAF.
        // installSocketEventHandlers already fences the active connection;
        // keep attention metadata and desktop intents synchronous while render traffic is deferred.
        if (typeof event.data === "string" && /"kind"\s*:\s*"(?:project_agent_aggregate|project_notification)"/.test(event.data)) {
          let payload;
          try { payload = JSON.parse(event.data); } catch { /* dispatcher reports malformed frames */ }
          if (payload?.kind === "project_agent_aggregate" || payload?.kind === "project_notification") {
            try { receive(payload); } catch (error) {
              renderDegradationBanner.report({ source: `receive:${payload.kind}`, error });
            }
            return;
          }
        }
        socketReceiveDispatcher.handle(event);
      }

      // SPEC-2041 Phase 19 (Issue #2832 follow-up): synthetic event injection
      // hook used by Playwright spec `update-modal.spec.ts` to drive the
      // post-click update modal flow without a real GitHub release.
      // Listeners forward `window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: <payload> }))`
      // straight into `receive(...)`, which is the same entrypoint that
      // processed WebSocket frames use. The event name is double-underscored
      // by convention (internal hook) and the payload must be the same
      // discriminated union the backend emits (e.g. `{ kind: "update_state", ... }`).
      // No-op without `event.detail.kind` so accidental dispatches do not
      // misbehave.
      //
      // When the test injects an `update_*` event, set the test-mode flag so
      // subsequent live backend `update_*` messages are dropped — the live
      // gwt server emits its own real update_state / update_apply_error from
      // the periodic update checker, which used to race against the
      // synthetic flow and clobber the modal's reason / detach buttons
      // mid-click. The flag is page-scoped (no global state outlives the
      // Playwright page) so it never leaks into the production runtime.
      const __testInjectDropPrefixes = new Set();
      window.addEventListener("__gwt_test_inject", (event) => {
        const payload = event && event.detail;
        if (!payload || typeof payload.kind !== "string") {
          return;
        }
        if (payload.kind.startsWith("update_")) {
          __testInjectDropPrefixes.add("update_");
        }
        if (payload.kind.startsWith("issue_monitor_")) {
          __testInjectDropPrefixes.add("issue_monitor_");
        }
        payload.__injected = true;
        try {
          receive(payload);
        } catch (err) {
          console.warn("[gwt_test_inject] receive failed", err);
        }
      });
      function shouldDropLiveEventForTestMode(event) {
        if (typeof __testInjectDropPrefixes === "undefined" || __testInjectDropPrefixes.size === 0) {
          return false;
        }
        if (!event || typeof event.kind !== "string") return false;
        if (event.__injected) return false;
        for (const prefix of __testInjectDropPrefixes) {
          if (event.kind.startsWith(prefix)) return true;
        }
        return false;
      }

      // Measured from the first applied snapshot, not from the handshake.
      function isProjectConnectionStable() {
        return projectReadyAt !== null && performance.now() - projectReadyAt >= 5000;
      }

      function handleSocketClose(recoverSnapshots = false) {
        if (typeof handleAttachmentTransportChange === "function") handleAttachmentTransportChange(false);
        closeProjectController.connectionLost();
        projectViewReadiness.connectionLost();
        projectExecutionPolicy.connectionLost();
        projectAgents.connectionLost();
        socketReceiveDispatcherGeneration += 1;
        socketReceiveDispatcher?.dispose?.();
        socketReceiveDispatcher = null;
        if (reconnectTimer) {
          clearTimeout(reconnectTimer);
        }
        reconnectTimer = null;
        if (routeProjectMissing) return;
        setConnectionState(false);
        // An OPEN followed by another close must not restart a full sync
        // every second.
        if (socketProjectKey) {
          projectRetryDelay = isProjectConnectionStable() || !projectRetryDelay ? 1000 : Math.min(8000, projectRetryDelay * 2);
          // Waiting to retry must not count as stable connection time.
          projectReadyAt = null;
        }
        const timer = window.setTimeout(() => {
          if (reconnectTimer !== timer) return;
          reconnectTimer = null;
          connectSocket(recoverSnapshots === true);
        }, projectRetryDelay || 1000);
        reconnectTimer = timer;
      }

      function installSocketEventHandlers(activeSocket, recoverSnapshots = false) {
        for (const [kind, handler] of [
          ["open", () => handleSocketOpen(recoverSnapshots)],
          ["message", handleSocketMessage],
          ["close", () => handleSocketClose(recoverSnapshots)],
        ]) {
          activeSocket.addEventListener(kind, (event) => {
            if (socket === activeSocket) handler(event);
          });
        }
      }

      function isHubNavigationMessage(kind) {
        return ["open_project_dialog", "reopen_recent_project",
          "select_clone_project_parent", "github_repository_search", "clone_project_start"].includes(kind);
      }

      function isHubNavigationResult(kind) {
        return ["hub_state", "project_open_error", "project_opened",
          "picker_started", "picker_selected", "picker_cancelled", "picker_error", "picker_busy",
          "clone_project_parent_selected", "github_repository_search_results",
          "github_repository_search_error", "clone_project_progress", "clone_project_done",
          "clone_project_error"].includes(kind);
      }

      function connectHubSocket() {
        if (routeProjectMissing) return;
        if (hubSocket && hubSocket.readyState <= WebSocket.OPEN) return;
        if (hubReconnectTimer) clearTimeout(hubReconnectTimer);
        hubReconnectTimer = null;
        const earlyHub = takeEarlyHubSocket();
        const connection = earlyHub ? earlyHub.socket : new WebSocket(websocketUrl(null));
        hubSocket = connection;
        const dispatcher = createSocketReceiveDispatcher({
          receive: (event) => {
            if (hubSocket === connection
              && (socket === connection || isHubNavigationResult(event.kind))) receive(event);
          },
          onTrace: traceUi,
          shouldTrace: uiTraceWiring.isTracing,
          // SPEC #5016 AC-14: an overflowed or failed Hub backlog is replaced,
          // not dropped; the reconnect re-reads every Hub slice.
          onResync: () => {
            if (hubSocket === connection) connection.close();
          },
          onReceiveError: (error, eventKind) => renderDegradationBanner.report({
            source: `receive:${eventKind || "unknown"}`, error,
          }),
        });
        const handleHubOpen = () => {
          if (hubSocket !== connection) return;
          if (socket === connection) handleSocketOpen();
          // The page already asked on a connection it opened (Issue #8106).
          else if (!earlyHub) connection.send(JSON.stringify({ kind: "frontend_ready" }));
          const replayedCloneSearchQueries = [];
          for (const message of pendingHubMessages.splice(0)) {
            connection.send(JSON.stringify(message));
            if (message.kind === "github_repository_search") replayedCloneSearchQueries.push(message.query);
          }
          resyncCloneProjectSearch(replayedCloneSearchQueries);
        };
        connection.addEventListener("open", handleHubOpen);
        connection.addEventListener("message", (event) => {
          if (hubSocket === connection) dispatcher.handle(event);
        });
        if (earlyHub && connection.readyState === WebSocket.OPEN) {
          handleHubOpen();
          for (const event of earlyHub.events) {
            if (hubSocket === connection) dispatcher.handle(event);
          }
        }
        connection.addEventListener("close", () => {
          if (hubSocket !== connection) return;
          clearPickerPending();
          if (socket === connection) handleSocketClose();
          if (hubReconnectTimer) clearTimeout(hubReconnectTimer);
          hubReconnectTimer = null;
          if (!routeProjectMissing) hubReconnectTimer = window.setTimeout(connectSocket, 1000);
        });
      }

      function connectSocket(force = false) {
        if (routeProjectMissing) return;
        const projectKey = activeProjectKey();
        connectHubSocket();
        // Hub retries and catalog renders also enter here. They do not own
        // a pending Project backoff. A new scope or forced repair still can.
        if (force !== true && projectKey && projectKey === socketProjectKey
          && projectRetryDelay > 1000 && reconnectTimer !== null) return;
        if (force !== true && socket && socket.readyState <= WebSocket.OPEN
          && socketProjectKey === projectKey) {
          return;
        }
        const previousSocket = socket;
        if (typeof handleAttachmentTransportChange === "function") handleAttachmentTransportChange(false);
        if (force === true && socketProjectKey === projectKey) {
          if (previousSocket?.readyState === WebSocket.OPEN && previousSocket !== hubSocket) {
            closeSocketInputHandoff();
            socketInputHandoff = { socket: previousSocket, projectKey };
          }
        } else closeSocketInputHandoff();
        if (force === true) closeProjectController.connectionLost();
        socket = null;
        socketReceiveDispatcherGeneration += 1;
        socketReceiveDispatcher?.dispose?.();
        socketReceiveDispatcher = null;
        if (reconnectTimer) clearTimeout(reconnectTimer);
        reconnectTimer = null;
        if (previousSocket && previousSocket !== hubSocket && socketProjectKey
          && previousSocket !== socketInputHandoff?.socket) previousSocket.close();
        if (socketProjectKey !== projectKey || isProjectConnectionStable()) projectRetryDelay = 0;
        projectReadyAt = null;
        socketProjectKey = projectKey;
        const early = projectKey ? takeEarlyProjectSocket(projectKey) : null;
        if (early) socket = early.socket;
        else socket = projectKey ? new WebSocket(projectionSpliceWebSocketUrl(projectKey)) : hubSocket;
        socketProjectionSplices = projectKey ? createProjectionSpliceReceiver() : null;
        if (projectKey) socket.binaryType = "arraybuffer";
        setConnectionState(false);
        if (projectKey) installSocketEventHandlers(socket, force === true);
        else if (socket.readyState === WebSocket.OPEN) handleSocketOpen();
        if (early) {
          earlyReadySocket = socket;
          if (socket.readyState === WebSocket.OPEN) {
            // It opened before this module ran: deliver what it buffered, in order.
            handleSocketOpen(force === true);
            for (const event of early.events) {
              if (socket === early.socket) handleSocketMessage(event);
            }
          }
        }
      }

      // Issue #8106: index.html opens the Project connection before this module
      // loads and asks for its snapshot. It serves the first connection of the
      // page load, whose open handler therefore does not ask again.
      let earlyReadySocket = null;
      function takeEarlyProjectSocket(projectKey) {
        const early = window.__gwtEarlyProjectSocket;
        if (!early) return null;
        window.__gwtEarlyProjectSocket = null;
        const events = early.events;
        early.events = null;
        if (early.projectKey !== projectKey || early.socket.readyState > WebSocket.OPEN) {
          try { early.socket.close(); } catch { /* already closed */ }
          return null;
        }
        return { socket: early.socket, events };
      }

      // The page opens the Hub connection first so both are created in the
      // order this module creates them. It is adopted once, while still usable.
      function takeEarlyHubSocket() {
        const early = window.__gwtEarlyHubSocket;
        if (!early) return null;
        window.__gwtEarlyHubSocket = null;
        const events = early.events;
        early.events = null;
        if (early.socket.readyState > WebSocket.OPEN) return null;
        return { socket: early.socket, events };
      }

      function emptyWorkspace() {
        return {
          windows: [],
        };
      }

      function activeProjectTab() {
        if (!appState?.tabs?.length) {
          return null;
        }
        return (
          appState.tabs.find((tab) => tab.id === appState.active_tab_id) ||
          null
        );
      }

      function activeWorkspace() {
        return activeProjectTab()?.workspace || emptyWorkspace();
      }

      function projectWindowContextById(windowId) {
        for (const tab of appState?.tabs || []) {
          for (const windowData of tab.workspace?.windows || []) {
            if (windowData.id === windowId) {
              return { tab, windowData };
            }
          }
        }
        return null;
      }

      function allProjectWindowIds() {
        const ids = [];
        for (const tab of appState?.tabs || []) {
          for (const windowData of tab.workspace?.windows || []) {
            ids.push(windowData.id);
          }
        }
        return ids;
      }

      function allProjectWindowIdSet() {
        const ids = new Set();
        for (const tab of appState?.tabs || []) {
          for (const windowData of tab.workspace?.windows || []) {
            ids.add(windowData.id);
          }
        }
        return ids;
      }

      function workspaceWindowIdSet(workspace) {
        const ids = new Set();
        for (const windowData of workspace?.windows || []) {
          ids.add(windowData.id);
        }
        return ids;
      }

      function workspaceWindowById(windowId) {
        return activeWorkspace().windows.find((windowData) => windowData.id === windowId) || null;
      }

      function workspaceWindowElement(windowId) {
        return windowMap.get(windowId) || null;
      }

      // SPEC-3064 Phase 3 (E7): sendOpenProjectDialog, the clone-project
      // modal glue (open/close/render + state) moved to /project-shell-surface.js.

      function presetLabel(preset) {
        if (preset === "profile") return "Environment variables";
        return preset
          .split("_")
          .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
          .join(" ");
      }

      function presetRoleLabel(preset) {
        const labels = {
          shell: "Shell",
          claude: "Claude",
          codex: "Codex",
          agent: "Agent",
          branches: "Branches",
          settings: "Settings",
          profile: "Environment variables",
          logs: "Logs",
          agent_kanban: "Agent Kanban",
          // SPEC-3671 FR-014: these three presets share the Knowledge surface but
          // are different faces. Collapsing them to one "Issue" label made an open
          // window's title unable to say which face it was.
          issue: "Issue",
          issue_monitor: "Issues",
          spec: "SPEC",
          // SPEC-3671 FR-015: the wire preset is `work` (`workspace` is only a
          // legacy deserialization alias), and the surface lists Works.
          work: "Issue",
          workspace: "Issue",
          board: "Board",
        };
        return labels[preset] || presetLabel(preset);
      }

      const AGENT_ROLE_LABELS = Object.freeze({
        claude: "Claude Code",
        "claude-code": "Claude Code",
        claudecode: "Claude Code",
        "claude code": "Claude Code",
        claude_code: "Claude Code",
        codex: "Codex",
        grok: "Grok Build",
        "grok-build": "Grok Build",
        "grok build": "Grok Build",
        grok_build: "Grok Build",
        agy: "Antigravity CLI",
        antigravity: "Antigravity CLI",
        "antigravity-cli": "Antigravity CLI",
        "antigravity cli": "Antigravity CLI",
        antigravity_cli: "Antigravity CLI",
        opencode: "OpenCode",
        "open-code": "OpenCode",
        open_code: "OpenCode",
        openclaw: "OpenClaw",
        "open-claw": "OpenClaw",
        open_claw: "OpenClaw",
        hermes: "Hermes Agent",
        "hermes-agent": "Hermes Agent",
        "hermes agent": "Hermes Agent",
        hermes_agent: "Hermes Agent",
        gh: "GitHub Copilot",
        copilot: "GitHub Copilot",
        "github-copilot": "GitHub Copilot",
        "github copilot": "GitHub Copilot",
        github_copilot: "GitHub Copilot",
        muse: "Muse Code",
        musecode: "Muse Code",
        "muse-code": "Muse Code",
        "muse code": "Muse Code",
        muse_code: "Muse Code",
        qwen: "Qwen Code",
        qwencode: "Qwen Code",
        "qwen-code": "Qwen Code",
        "qwen code": "Qwen Code",
        qwen_code: "Qwen Code",
        zcode: "ZCode",
        "z-code": "ZCode",
        "z code": "ZCode",
      });

      const GENERIC_AGENT_ROLE_LABELS = new Set(["agent", "window"]);

      function normalizedAgentRoleKey(value) {
        return String(value || "").trim().toLowerCase();
      }

      function isGenericAgentRoleLabel(value) {
        return GENERIC_AGENT_ROLE_LABELS.has(normalizedAgentRoleKey(value));
      }

      function isAgentWindowPreset(preset) {
        return preset === "agent" || preset === "claude" || preset === "codex";
      }

      function agentRoleLabel(windowData) {
        const agentIdLabel =
          AGENT_ROLE_LABELS[normalizedAgentRoleKey(windowData?.agent_id)] || "";
        if (agentIdLabel) return agentIdLabel;
        const presetLabel =
          AGENT_ROLE_LABELS[normalizedAgentRoleKey(windowData?.preset)] || "";
        if (presetLabel) return presetLabel;
        const launchTitle = String(windowData?.title || "").trim();
        if (launchTitle && !isGenericAgentRoleLabel(launchTitle)) return launchTitle;
        return "";
      }

      function windowRoleBadgeLabel(windowData) {
        // FR-020: the PM's badge names its role, not its provider.
        if (windowData?.is_pm) return PM_ROLE_BADGE;
        const displayTitle = windowDisplayTitle(windowData);
        const isAgentWindow = isAgentWindowPreset(windowData?.preset);
        const label = isAgentWindow
          ? agentRoleLabel(windowData)
          : presetRoleLabel(windowData?.preset || "");
        if (!label) return "";
        if (!isAgentWindow && label === displayTitle) return "";
        return label;
      }

      function setWindowRoleBadge(badgeElement, windowData) {
        if (!badgeElement) return;
        const label = windowRoleBadgeLabel(windowData);
        badgeElement.textContent = label;
        badgeElement.hidden = !label;
      }

      function shouldShowRuntimeStatus(windowData) {
        return presetSurface(windowData?.preset) === "terminal";
      }

      // SPEC-3431 FR-020. The PM runs Claude like any other agent pane, so
      // without an explicit identity its chrome reads "Claude Code / Execution
      // / Claude Code" — indistinguishable from a worker (observed in review,
      // 2026-08-05). The role name leads; the PM's own focus follows it.
      const PM_WINDOW_TITLE = "Project Manager";
      const PM_ROLE_BADGE = "PM";

      function windowDisplayTitle(windowData) {
        if (windowData?.preset === "profile") return presetRoleLabel("profile");
        const candidates = [
          windowData?.dynamic_title,
          windowData?.purpose_title,
          windowData?.title,
          windowData?.branch,
          windowData?.agent_id,
        ];
        if (windowData?.is_pm) {
          // Issue #3823: only the registered PM's typed operation activity
          // can change its title. Worker purpose, reports and chat stay out.
          // Issue #8012: the PM's name is the ledger's, as in the header.
          const name = projectPm(rosterModel.read(), windowData).name;
          const activity = {
            __proto__: null,
            starting: "Starting",
            reconciling: "Reconciling",
            driving_pr: "Driving PRs",
            registering_issue: "Registering issues",
            deciding: "Making a decision",
            waiting: "Waiting for work",
            stalled: "Not receiving wakes",
          }[windowData.pm_activity] || "Starting";
          const identity = name ? `${PM_WINDOW_TITLE} · ${name}` : PM_WINDOW_TITLE;
          return `${identity} — ${activity}`;
        }
        if (isAgentWindowPreset(windowData?.preset)) {
          const member = windowData?.session_id && rosterModel.read().members.find(member => !member.is_pm
            && member.assignment?.session_id === windowData.session_id);
          const name = String(member?.name || windowData?.agent_name || "").trim();
          const purpose = String(windowData?.dynamic_title || windowData?.purpose_title || "").trim();
          if (name) return purpose ? `${name} — ${purpose}` : name;
        }
        for (const value of candidates) {
          const title = String(value || "").trim();
          if (title) return title;
        }
        return "Window";
      }

      function windowTitleTooltip(windowData) {
        if (windowData?.is_pm) return windowDisplayTitle(windowData);
        const detail = String(windowData?.dynamic_title_detail || "").trim();
        if (detail) return detail;
        return windowDisplayTitle(windowData);
      }

      // FR-045 (anshin): a glanceable "what is this agent doing now" label.
      // Pairs the display title with the live activity detail
      // (dynamic_title_detail) so glanceable surfaces (Fleet Minimap cells,
      // switcher rows) read like "title · detail". Collapses to just the
      // title when there is no distinct detail.
      // Issue #3884: the one-line "what is it doing now" for an agent window — the
      // runtime status detail when the backend reported one (error / stopped),
      // otherwise the live dynamic title detail.
      function windowActivityDetail(windowData) {
        const statusDetail = String(detailMap.get(windowData?.id) || "").trim();
        if (statusDetail) return statusDetail;
        return String(windowData?.dynamic_title_detail || "").trim();
      }


      function runtimeStateForWindow(windowData) {
        const sourceState = windowRuntimeStateMap.has(windowData.id)
          ? windowRuntimeStateMap.get(windowData.id)
          : windowData.status;
        return normalizeWindowRuntimeState(sourceState, windowData.preset);
      }

      function runtimeStateForAgentFocus(windowData) {
        return windowRuntimeStateMap.has(windowData.id)
          ? windowRuntimeStateMap.get(windowData.id)
          : windowData.status;
      }

      // SPEC-3064 Phase 3 (E7): renderProjectTabs, the close-project-tab
      // confirm modal (state + render + requestCloseProjectTab), the project
      // tab cues, the Recent Projects renderers, the Open Project
      // split-button menu, renderProjectPicker, and renderProjectOnboarding
      // moved to /project-shell-surface.js; renderAppState below calls the
      // imported renderers.

      function mergeProjectCatalog(state) {
        if (!hubCatalog) return state;
        const tabs = hubCatalog.projects.map((project) => ({
          ...project,
          ...state.tabs?.find((tab) => tab.id === project.id),
        }));
        const routeTabId = tabs.find((tab) => tab.project_key === routeProjectKey)?.id ?? null;
        return {
          ...state,
          tabs,
          active_tab_id: tabs.some((tab) => tab.id === state.active_tab_id)
            ? state.active_tab_id : routeTabId,
          recent_projects: hubCatalog.recent_projects || [],
        };
      }

      function receiveHubState(hub) {
        const execution = hub.projects?.find(project => project.project_key === routeProjectKey)?.execution;
        if (execution) projectExecutionPolicy.applyStatus(execution);
        hubCatalog = hub;
        appChrome.setDevice(hub.device_name);
        renderAppState({ ...appState, app_version: hub.app_version });
      }

      function renderAppState(nextState, incomingRuntimeStatus = false) {
        dismissOperatorBriefing();
        return traceMeasure(
          UI_TRACE_EVENT.renderAppState,
          { tabs: Array.isArray(nextState?.tabs) ? nextState.tabs.length : 0 },
          () => {
            const nextAppState = mergeProjectCatalog(nextState || {
              app_version: "",
              tabs: [],
              active_tab_id: null,
              recent_projects: [],
            });
            if (appState.active_tab_id !== null && nextAppState.active_tab_id !== appState.active_tab_id) splitSurfaces?.close();
            worksSurface?.prepareWorkspaceReconciliation(nextAppState);
            appState = nextAppState;
            // Runtime snapshots observe unmounted windows too. Reconcile
            // attention against the full catalog, never DOM membership.
            const currentWindowIds = allProjectWindowIdSet();
            for (const windowId of windowRuntimeStateMap.keys()) {
              if (currentWindowIds.has(windowId)) continue;
              agentAttentionToaster.forgetWindow(windowId);
              alertsToasts.dismiss(`attention-${windowId}`);
              windowRuntimeStateMap.delete(windowId);
              windowRuntimeStateSinceMap.delete(windowId);
              detailMap.delete(windowId);
              renderedRuntimeStatusKeys.delete(windowId);
            }
            // Rebind before rendering can emit requests for the new project.
            // A streamed prefix may precede an old catalog in the dispatcher.
            // Reclaim unmounted orphans, then recover uncertain bytes through
            // hydration rather than continuing across a silently dropped gap.
            const discardedRaw = terminalOutputBatcher.prune(new Set([...currentWindowIds, ...windowMap.keys()]));
            for (const id of discardedRaw) {
              pendingSnapshotMap.delete(id);
              renderedTerminalPackets.delete(id);
              removePmWindowState(id);
            }
            connectSocket(discardedRaw.length > 0 && socket?.readyState === WebSocket.OPEN && socketProjectKey === activeProjectKey());
            if (incomingRuntimeStatus) {
              const wasReconciling = reconcilingWindowCatalog;
              reconcilingWindowCatalog = true;
              try {
                for (const tab of nextState?.tabs || []) for (const window of tab.workspace?.windows || []) {
                  applyStatus(window.id, window.status, detailMap.get(window.id));
                }
              } finally {
                reconcilingWindowCatalog = wasReconciling;
              }
            }
            setVersionState(appState.app_version, versionState.latest);
            const tab = activeProjectTab();
            document.getElementById("split-view-button").disabled = !tab;
            renderProjectPicker(tab);
            renderProjectOnboarding(tab);
            renderWorkspace(tab?.workspace || emptyWorkspace());
            syncCurrentProjectWorkspaceIds(
              deriveCurrentProjectWorkspaceIds(tab?.workspace || {}),
            );
            publishWindowCatalog();
          },
        );
      }

      let initialSurfaceTabId = null;
      let initialSurfaceSelected = false;
      let requestedSession = null;
      // Issue #4777: fixed surfaces share the rail and optional split host.
      function openSurface(surface) {
        windowCatalogModel.update(state => state.pendingSurface ? { ...state, pendingSurface: null } : state);
        if (splitSurfaces?.show(surface)) {
          // Late initial windows must not override an explicit surface choice.
          initialSurfaceSelected = true;
          // A rail choice supersedes navigation still awaiting a window.
          pendingFrameWindowId = null;
        }
      }

      // Every window entry point selects the rail host. Saved geometry is ignored.
      // `wait` opens an agent's session once its live activity arrives.
      function frameWindow(windowId, { notifyFocus = true, wait = false } = {}) {
        const data = workspaceWindowById(windowId);
        if (!data) return;
        windowCatalogModel.update(state => ({ ...state, pendingSurface: null, navigation: {
          windowId, notifyFocus, serial: (state.navigation?.serial || 0) + 1, ...(wait ? { wait } : {}),
        } }));
      }

      // A window the user asked to frame that is not mounted yet (it is being
      // launched, or lives in a tab that has not rendered). Resolved on the
      // next workspace render.
      let pendingFrameWindowId = null;

      function openTerminalAddress(address) {
        window.open(address, "_blank", "noopener,noreferrer");
      }

      // Preserve navigation requests while their window is being created.
      function requestWindowFrame(windowId) {
        if (!windowId) {
          return;
        }
        if (workspaceWindowById(windowId) && windowMap.has(windowId)) {
          pendingFrameWindowId = null;
          frameWindow(windowId, { animate: false });
          return;
        }
        // Not mounted yet — frame it as soon as it lands.
        pendingFrameWindowId = windowId;
        focusWindowRemotely(windowId);
      }

      // Called after each workspace render, once `windowMap` reflects the new
      // state, so a frame requested before the window existed still happens.
      function resolvePendingWindowFrames() {
        if (pendingFrameWindowId) {
          const windowId = pendingFrameWindowId;
          const windowData = workspaceWindowById(windowId);
          if (
            windowData &&
            windowMap.has(windowId)
          ) {
            pendingFrameWindowId = null;
            frameWindow(windowId, { animate: false });
          }
        }

      }

      const referringPage = document.referrer ? new URL(document.referrer) : null;
      const referringRoute = referringPage?.origin === window.location.origin
        ? parseFrontendRoute(referringPage.pathname)
        : null;
      const startupMetrics = createStartupMetrics({
        send,
        projectSwitch: performance.getEntriesByType("navigation")[0]?.type === "navigate"
          && referringRoute !== null && referringRoute.kind !== "not_found"
          && referringRoute.projectKey !== routeProjectKey,
      });

      function sendStartupAutoResumeReady() {
        if (startupAutoResumeReadySent) {
          return;
        }
        startupAutoResumeReadySent = true;
        const generation = socketReceiveDispatcherGeneration;
        let delivered = false;
        const notify = () => {
          if (delivered) return;
          delivered = true;
          clearTimeout(timer);
          cancelAnimationFrame(frame);
          if (routeProjectMissing || generation !== socketReceiveDispatcherGeneration) return;
          send({
            kind: "startup_auto_resume_ready",
            // Issue #8105: lets the backend leave out the time before this page was opened.
            navigation_ms: performance.now(),
          });
        };
        // Background tabs may suspend frames; readiness must still reach the backend.
        const timer = setTimeout(notify, 100);
        const frame = requestAnimationFrame(notify);
      }

      function cycleFocus(direction) {
        // SPEC #4777: cycle current native Works in runtime-priority order
        // while preserving each surface selection.
        const windows = (activeWorkspace().windows || []).filter(data => agentActivityModel.read().agents
          .some(agent => agent.window_id === data.id && agent.session_id === data.session_id));
        const nextWindowId = selectNextAgentFocusWindowId(
          windows,
          focusedId,
          direction,
          runtimeStateForAgentFocus,
        );
        if (!nextWindowId) {
          return;
        }
        splitSurfaces?.focusSurface("works");
        openSurface("works");
        if (!worksSurface.openWork(nextWindowId)) return;
        pendingFrameWindowId = null;
        focusWindowRemotely(nextWindowId);
        terminalMap.get(nextWindowId)?.terminal.focus();
      }

      const closeProjectController = createCloseProjectController({
        document, send, projectKey: routeProjectKey,
        onClosed: (projectKey) => {
          if (projectKey !== routeProjectKey) return;
          routeProjectMissing = true;
          projectViewReadiness.closed();
          closeSocketInputHandoff();
          if (reconnectTimer) clearTimeout(reconnectTimer);
          if (hubReconnectTimer) clearTimeout(hubReconnectTimer);
          const oldSocket = socket;
          const oldHubSocket = hubSocket;
          socket = null;
          hubSocket = null;
          pendingMessages.length = 0;
          pendingHubMessages.length = 0;
          oldSocket?.close();
          oldHubSocket?.close();
          window.location.assign("/");
        },
        onError: (message) => window.alert(message),
      });
      document.body.append(closeProjectController.modal);
      document.getElementById("close-project-button")?.addEventListener("click", () => closeProjectController.request(routeProjectKey));

      function shouldHandleFocusShortcut(event) {
        if (event.repeat) {
          return false;
        }
        if (!(event.metaKey || event.ctrlKey) || !event.shiftKey || event.altKey) {
          return false;
        }
        if (event.key !== "ArrowRight" && event.key !== "ArrowLeft") {
          return false;
        }
        if (
          wizardModal.classList.contains("open") ||
          cloneProjectModal?.classList.contains("open") ||
          document.querySelector(".modal-backdrop.open")
        ) {
          return false;
        }
        return true;
      }

      // SPEC-2008 Phase 24 / T-188: a hidden tab (display:none) skips fit /
      // refresh just like a minimized window. The shared predicate lives in
      // `terminal-viewport-reflow.js` so the host resize controller and
      // unit tests can reuse it.
      function canRefreshTerminalViewport(windowId) {
        if (worksHost && worksSurface?.contains(windowId)) return worksSurface.isVisible(windowId);
        if (worksHost === document.querySelector(".surface-area")) return false;
        const terminalHost = terminalMap.get(windowId)?.terminal?.element?.parentElement;
        if (terminalHost) return elementHasLayoutBox(terminalHost);
        return viewportEligibleForRefresh({ element: windowMap.get(windowId) });
      }

      // SPEC-2008 Phase 26.A regression fix (Issue #2832): completeInitialFitHandshake
      // must verify the container has a real layout box before flipping
      // `isReady` true, otherwise fit resolves against a 0-sized parent
      // and queued output reaches xterm's default 80×24 grid.
      // Bound retries even when only the 100ms readiness fallback advances.
      // A later reveal can retry a window whose layout was unavailable.
      const HANDSHAKE_RETRY_LIMIT = 60;

      function terminalContainerHasLayoutBox(windowId) {
        const runtime = terminalMap.get(windowId);
        const terminalHost = runtime?.terminal?.element?.parentElement;
        if (terminalHost) {
          return elementHasLayoutBox(terminalHost);
        }
        const element = windowMap.get(windowId);
        // Fall through to true when the element is not registered yet — the
        // initial-fit handshake is gated by canRefreshTerminalViewport which
        // already short-circuits the no-element case.
        return elementHasLayoutBox(element);
      }

      function retryInitialFitHandshake(windowId, runtime, reason) {
        runtime.handshakeAttempts = (runtime.handshakeAttempts || 0) + 1;
        if (runtime.handshakeAttempts <= HANDSHAKE_RETRY_LIMIT) {
          scheduleInitialFitHandshake(windowId);
          return;
        }
        console.warn(
          `[gwt] terminal ${windowId} initial-fit handshake gave up after ${HANDSHAKE_RETRY_LIMIT} attempts; ${reason}.`,
        );
      }

      function scheduleInitialFitHandshake(windowId) {
        const runtime = terminalMap.get(windowId);
        if (!runtime || runtime.isReady || runtime.initialFitCancel) return;
        runtime.initialFitCancel = scheduleTerminalInitialFit(() => {
          runtime.initialFitCancel = null;
          if (terminalMap.get(windowId) === runtime) completeInitialFitHandshake(windowId);
        });
      }

      function fitTerminal(windowId, persist = false) {
        return traceMeasure(
          UI_TRACE_EVENT.fitTerminal,
          { window_id: windowId, persist },
          () => {
            const runtime = terminalMap.get(windowId);
            const element = windowMap.get(windowId);
            if (!runtime || !element) {
              return;
            }
            // A reveal can precede its layout box. When ResizeObserver later
            // requests a fit, finish readiness as well as sizing so buffered
            // snapshots/output do not wait for another view activation.
            if (runtime.isReady !== true) {
              completeInitialFitHandshake(windowId);
              return;
            }
            return runTerminalFitRequest({
              persist,
              canFit: () => canRefreshTerminalViewport(windowId),
              markPending: () => markTerminalViewportRefreshPending(windowId),
              clearPending: () => {
                runtime.viewportRefreshPending = false;
              },
              activate: () =>
                runTerminalActivationSequence({
                  runtime,
                  windowId,
                  shouldFocus: false,
                  shouldPersistGeometry: persist,
                  syncGeometryOnGridChange: true,
                  allowFastPath: true,
                  pendingOutputCount: terminalOutputBatcher.pendingCount(windowId),
                  hasPendingRefresh: runtime.viewportRefreshPending === true
                    || terminalViewportRefreshScheduler?.hasPending?.(windowId) === true,
                  sendGeometry,
                }),
            });
          }
        );
      }

      function scheduleTerminalFit(windowId, persist = false) {
        if (!terminalFitScheduler) {
          requestAnimationFrame(() => fitTerminal(windowId, persist));
          return false;
        }
        return terminalFitScheduler.enqueue(windowId, { persist });
      }

      terminalFitScheduler = createTerminalFitScheduler({ fitTerminal });

      // SPEC-2014 Phase C4: coalesce pointermove-driven `style.width/height`
      // writes via requestAnimationFrame. Without this, fast trackpads /
      // 120Hz pointers can cause Windows WebView2 to spend more time in
      // layout than in paint, manifesting as the resize freeze.

      // SPEC-2014 Phase C1: maximum wall time (in ms) a single resize gesture
      // may stay active before we assume the pointer-end event was lost and
      // force a teardown. Long enough to cover slow Windows ConPTY resizes
      // (anecdotally a couple of seconds in the worst case) yet short enough
      // that the user does not have to restart the app when WebView2 drops
      // the pointerup.
      const RESIZE_STALENESS_TIMEOUT_MS = 30_000;


      function scheduleTerminalViewportRefresh(windowId) {
        const runtime = terminalMap.get(windowId);
        if (!runtime) {
          return false;
        }
        if (!canRefreshTerminalViewport(windowId)) {
          markTerminalViewportRefreshPending(windowId);
          return false;
        }
        if (!terminalViewportRefreshScheduler) {
          requestAnimationFrame(() => {
            if (!canRefreshTerminalViewport(windowId)) {
              markTerminalViewportRefreshPending(windowId);
              return;
            }
            const activeRuntime = terminalMap.get(windowId);
            if (!activeRuntime) {
              return;
            }
            refreshTerminalViewport(windowId);
          });
          return false;
        }
        return terminalViewportRefreshScheduler.enqueue(windowId);
      }

      function refreshTerminalViewport(windowId) {
        const runtime = terminalMap.get(windowId);
        if (!runtime || !canRefreshTerminalViewport(windowId)) {
          return;
        }
        runtime.terminal.refresh(0, runtime.terminal.rows - 1);
      }

      function markTerminalViewportRefreshPending(windowId) {
        const runtime = terminalMap.get(windowId);
        if (runtime) {
          runtime.viewportRefreshPending = true;
        }
      }

      terminalViewportRefreshScheduler = createTerminalViewportRefreshScheduler({
        canRefresh: canRefreshTerminalViewport,
        refresh: (windowId) => {
          const runtime = terminalMap.get(windowId);
          if (!runtime) {
            return;
          }
          refreshTerminalViewport(windowId);
        },
        markPending: markTerminalViewportRefreshPending,
      });

      function forceTerminalViewportRefresh(windowId, { shouldPersistGeometry = true } = {}) {
        const runtime = terminalMap.get(windowId);
        if (!runtime) {
          return false;
        }
        if (!canRefreshTerminalViewport(windowId)) {
          runtime.viewportRefreshPending = true;
          return false;
        }
        const activation = runTerminalActivationSequence({
          runtime,
          windowId,
          shouldFocus: false,
          shouldPersistGeometry,
          syncGeometryOnGridChange: true,
          sendGeometry,
        });
        if (!activation.ran) {
          runtime.viewportRefreshPending = true;
          scheduleTerminalFocusActivation(windowId, {
            shouldPersistGeometry,
            reason: "force_refresh_retry",
            restartRetryBudget: true,
          });
          return false;
        }
        runtime.viewportRefreshPending = false;
        refreshTerminalViewport(windowId);
        return true;
      }

      function consumePendingTerminalViewportRefresh(windowId) {
        const runtime = terminalMap.get(windowId);
        if (!runtime) {
          return false;
        }
        return rearmRefreshOnVisible({
          hasPendingRefresh: () => runtime.viewportRefreshPending === true,
          canRefresh: () => canRefreshTerminalViewport(windowId),
          clearPendingRefresh: () => {
            runtime.viewportRefreshPending = false;
          },
        });
      }

      function activateTerminalOnReveal(windowId) {
        requestVisiblePmReports(true, windowId);
        const activation = runTerminalRevealActivation({
          schedulePendingOutput: () => terminalOutputBatcher.schedulePending(windowId),
          consumePendingRefresh: () =>
            consumePendingTerminalViewportRefresh(windowId),
          scheduleActivation: ({ shouldPersistGeometry }) =>
            scheduleTerminalFocusActivation(windowId, {
              shouldPersistGeometry,
              reason: "visibility_reveal",
              restartRetryBudget: true,
            }),
        });
        traceUi(UI_TRACE_EVENT.terminalVisibilityReveal, {
          window_id: windowId,
          pending_output_scheduled: activation.pendingOutputScheduled,
          pending_refresh_consumed: activation.pendingRefreshConsumed,
        });
      }

      function traceTerminalActivation(windowId, activation, fields = {}) {
        traceUi(UI_TRACE_EVENT.terminalActivation, {
          window_id: windowId,
          ran: activation?.ran === true,
          fast_path: activation?.fastPath === true,
          grid_changed: activation?.gridChanged === true,
          geometry_sent: activation?.geometrySent === true,
          cols: activation?.cols ?? 0,
          rows: activation?.rows ?? 0,
          reason: activation?.reason || "unknown",
          ...fields,
        });
      }

      function rearmVisibleTerminalViewportRefreshes() {
        for (const windowId of terminalMap.keys()) {
          if (!canRefreshTerminalViewport(windowId)) {
            continue;
          }
          if (consumePendingTerminalViewportRefresh(windowId)) {
            scheduleTerminalFocusActivation(windowId, {
              shouldPersistGeometry: true,
              reason: "visibility_restore",
              restartRetryBudget: true,
            });
            continue;
          }
          scheduleTerminalViewportRefresh(windowId);
        }
      }

      function scheduleTerminalFocusActivation(
        windowId,
        {
          shouldPersistGeometry = true,
          reason = "focus_activation",
          restartRetryBudget = false,
        } = {},
      ) {
        const runtime = terminalMap.get(windowId);
        if (!runtime) {
          return;
        }
        scheduleInitialFitHandshake(windowId);
        runtime.pendingActivationIntent = mergeTerminalActivationIntent(
          runtime.pendingActivationIntent,
          { shouldPersistGeometry, reason },
        );
        if (restartRetryBudget) {
          runtime.activationAttempts = 0;
        }
        if (runtime.activationFrame !== null) {
          return;
        }
        runtime.activationFrame = requestAnimationFrame(() => {
          runtime.activationFrame = null;
          const activeRuntime = terminalMap.get(windowId);
          if (!activeRuntime || !canRefreshTerminalViewport(windowId)) {
            return;
          }
          const { intent, pendingIntent } = takeTerminalActivationIntent(
            activeRuntime.pendingActivationIntent,
          );
          activeRuntime.pendingActivationIntent = pendingIntent;
          if (!intent) {
            return;
          }
          const { shouldPersistGeometry, reason } = intent;
          // Issue #2704 — suppress only the trailing `terminal.focus()`
          // step when a modal is open or a text input owns focus, so the
          // Clone Project URL/Search field (and other modal inputs) keep
          // keyboard focus while the background terminal keeps streaming
          // `workspace_state` events. Geometry persistence is controlled
          // by the caller so routine workspace renders do not echo
          // backend resize broadcasts back into another workspace render.
          const shouldFocus = !shouldSkipTerminalFocusActivation({
            doc: document,
            modalElements: [
              wizardModal,
              cloneProjectModal,
              document.getElementById("open-project-path-modal"),
              branchCleanupModal,
              migrationModal,
            ],
          });
          // SPEC-2008 Phase 26.B / FR-056: render BEFORE fit so xterm's
          // cell metrics are populated by the time proposeDimensions
          // runs. The previous order (fit-then-refresh) silently no-op'd
          // whenever the terminal had been display:none — proposeDimensions
          // returns undefined when cell.width === 0, leaving the viewport
          // stuck on the pre-hidden cols/rows until the next OS resize.
          // Issue #2937: capture the activation result. When the focus
          // reflow can't resolve a real grid yet — e.g. a tab-group member
          // revealed before its flex/grid layout settles, so the container
          // still has a 0-size layout box — runTerminalActivationSequence
          // returns { ran: false } and leaves the PTY at its stale grid.
          // Mirror completeInitialFitHandshake's bounded rAF retry instead
          // of giving up after one frame, so the focus path is not a
          // one-shot silent no-op (#2832 parity for the focus trigger).
          const pendingOutputCount = terminalOutputBatcher.pendingCount(windowId);
          const hasAuthoritativePendingRefresh =
            activeRuntime.viewportRefreshPending === true;
          const hasPendingRefresh =
            hasAuthoritativePendingRefresh ||
            terminalViewportRefreshScheduler?.hasPending?.(windowId) === true;
          const activation = runTerminalActivationSequence({
            runtime: activeRuntime,
            windowId,
            shouldFocus,
            shouldPersistGeometry,
            syncGeometryOnGridChange: true,
            allowFastPath: true,
            pendingOutputCount,
            hasPendingRefresh,
            sendGeometry,
          });
          traceTerminalActivation(windowId, activation, {
            activation_reason: reason,
            pending_output_count: pendingOutputCount,
            pending_refresh: hasPendingRefresh,
            should_focus: shouldFocus,
            should_persist_geometry: shouldPersistGeometry,
          });
          const refreshSettlement = resolveTerminalViewportRefreshSettlement({
            activationRan: activation.ran,
            shouldPersistGeometry,
            hasAuthoritativePendingRefresh,
          });
          if (refreshSettlement.shouldUpdate) {
            activeRuntime.viewportRefreshPending = refreshSettlement.pending;
          }
          if (!activation.ran) {
            activeRuntime.activationAttempts =
              (activeRuntime.activationAttempts || 0) + 1;
            if (activeRuntime.activationAttempts <= HANDSHAKE_RETRY_LIMIT) {
              scheduleTerminalFocusActivation(windowId, {
                shouldPersistGeometry,
                reason,
              });
            }
            return;
          }
          activeRuntime.activationAttempts = 0;
          if (activation.fastPath) {
            return;
          }
          // SPEC-2008 Phase 26.A / FR-057: if the runtime was created in
          // a hidden state, its initial fit handshake never completed
          // (completeInitialFitHandshake bails when canRefreshTerminalViewport
          // is false). The hidden → visible transition is the first chance
          // to drain the pending buffers; complete the handshake here so
          // the bounded output queue can start draining.
          if (activeRuntime.isReady === false) {
            completeInitialFitHandshake(windowId);
          }
          // Schedule one more viewport refresh on the next frame so the
          // post-fit cols/rows are reflected in the rendered buffer even
          // when xterm coalesces internal redraws. This keeps the prior
          // refresh re-arm behavior active for repeated activations while
          // routing routine refresh work through the shared scheduler.
          scheduleTerminalViewportRefresh(windowId);
        });
      }

      function sendGeometry(windowId, cols, rows) {
        send(updateTerminalGridMessage(windowId, cols, rows));
      }

      // SPEC-2356 — Living Telemetry counters in the Operator Status Strip.
      // Live state uses the host census enriched by the window catalog.
      function operatorTelemetryRenderKey(counts) {
        const parts = [];
        appendRenderKeyPart(parts, "running");
        appendRenderKeyPart(parts, counts?.running ?? null);
        // Issue #3884 AC-3: the inline-terminal breakdown of RUNNING.
        appendRenderKeyPart(parts, "running_inline");
        appendRenderKeyPart(parts, counts?.running_inline ?? null);
        appendRenderKeyPart(parts, "idle");
        appendRenderKeyPart(parts, counts?.idle ?? null);
        // FR-039 (anshin): the WAITING cell refreshes when the waiting count
        // changes; include it in the render key so the strip is not skipped.
        appendRenderKeyPart(parts, "waiting");
        appendRenderKeyPart(parts, counts?.waiting ?? null);
        appendRenderKeyPart(parts, "error");
        appendRenderKeyPart(parts, counts?.error ?? null);
        appendRenderKeyPart(parts, "branches");
        appendRenderKeyPart(parts, counts?.branches ?? null);
        appendRenderKeyPart(parts, "git");
        appendRenderKeyPart(parts, counts?.git ?? null);
        appendRenderKeyPart(parts, "hooks");
        appendRenderKeyPart(parts, counts?.hooks ?? null);
        appendRenderKeyPart(parts, "layers");
        appendRenderKeyPart(parts, counts?.layers ?? null);
        return parts.join("");
      }

      function applyOperatorTelemetryCounts(counts) {
        if (!window.__operatorShell?.applyTelemetryCounts) return;
        const nextOperatorTelemetryKey = operatorTelemetryRenderKey(counts);
        if (renderedOperatorTelemetryKey === nextOperatorTelemetryKey) {
          return;
        }
        try {
          window.__operatorShell.applyTelemetryCounts(counts);
          renderedOperatorTelemetryKey = nextOperatorTelemetryKey;
        } catch (e) {
          console.warn("operator telemetry update failed", e);
        }
      }

      let pmWindowId = null;
      const pmLauncherModel = createUiStateStore({ workspace: null, paused: false, projectStatus: null });
      // Issue #7728: unknown until the first pm_status, so Settings never
      // offers a stop/start action from a guessed PM state.
      const projectAutonomyPmModel = createUiStateStore({ paused: null });

      function updatePmLauncher(workspace) {
        pmLauncherModel.update(state => ({ ...state, workspace }));
      }

      pmLauncherModel.subscribe(state => state, ({ workspace, paused, projectStatus }) => {
        const windows = Array.isArray(workspace?.windows) ? workspace.windows : [];
        const pmWindow = windows.find((windowData) => windowData?.is_pm) || null;
        const previousPmId = pmWindowId;
        pmWindowId = pmWindow?.id ?? null;
        if (previousPmId !== pmWindowId) {
          if (previousPmId) applyPmReviewAttention(previousPmId, null);
          if (pmWindowId) {
            const current = readPmWindowState().windows[pmWindowId];
            applyPmReviewAttention(pmWindowId, current?.current?.facts?.review_attention);
          }
        }

        const footer = document.getElementById("app-foot-pm");
        if (footer) {
          const pmState = projectStatus?.kind === "loading" ? null : projectStatus;
          const running = pmState ? pmState.kind === "running"
            : pmWindow && pmWindow.status !== "stopped" && pmWindow.status !== "error";
          const state = pmState?.kind === "starting" ? "starting"
            : running ? "running" : pmWindow ? "stopped" : "absent";
          footer.dataset.pmState = state;
          footer.dataset.pmPaused = String(paused);
          footer.title = [pmState?.text || `Project Manager (${state})`, pmState?.patrol,
            paused && "Autonomous loop paused"].filter(Boolean).join(" · ");
        }
      });

      function openHomeDecisions() {
        window.location.assign(HUB_DECISIONS_URL_PATH);
      }

      function openPmMessage(messageId) {
        const query = new URLSearchParams({ project: activeProjectKey(), message: messageId });
        window.location.assign(`${HUB_URL_PATH}?${query}`);
      }

      // SPEC #5016 AC-HS1: assigned once the project metadata owns the summary.
      let projectAgentSummaryModel = null;

      function recomputeOperatorTelemetry() {
        if (!window.__operatorShell?.applyTelemetryCounts) return;
        // RUNNING / BLOCK / IDLE / ERROR come only from the server aggregate
        // summary, also used by the tab title, Works and Agents.
        const summary = projectAgentSummaryModel?.read() ?? projectAgentSummary();
        const counts = {
          running: summary.running,
          // Issue #3884 AC-3: running agents whose `issue_preview` placement keeps
          // them inside their owning surface — they live inside the Issue window.
          running_inline: 0,
          idle: summary.idle,
          waiting: summary.block,
          error: summary.error,
        };
        // The host census only explains where running agents are placed.
        const activity = agentActivityModel.read();
        const catalog = windowCatalogModel.read().catalog;
        const windows = (catalog.appState.tabs || []).filter(tab => !activity.snapshot?.project_key
          || tab.project_key === activity.snapshot.project_key).flatMap(tab => tab.workspace?.windows || []);
        for (const agent of activity.agents) {
          const data = windows.find(data => data.id === agent.window_id && data.session_id === agent.session_id);
          if (!data || !presetSupportsWaitingStatus(data.preset)) continue;
          const status = catalog.runtimeStates[data.id] ?? data.status;
          if ((status === "running" || status === "starting") && data.placement?.kind === "issue_preview") counts.running_inline += 1;
        }
        counts.running_inline = Math.min(counts.running_inline, counts.running);
        const activeWorks = activeWorkItemsFromProjection();
        if (activeWorks.length > 0) counts.branches = activeWorks.length;
        applyOperatorTelemetryCounts(counts);
      }

      // ---- Provider usage & rate limits (SPEC-2970) ----
      // SPEC-3064 Phase 3 (E1): the usage snapshot state, formatters, account
      // usage card, and Settings usage link live in
      // /provider-usage-surface.js. app.js keeps the receive() and Settings
      // call sites and wires them through this factory.
      const { applyProviderUsageUi, getAccountUsage, renderUsagePanel, usageModel } = createProviderUsageSurface({
        renderWorkspaceWindows: () => workspaceOverviewSurface.renderWindows(),
        // Issue #3862 — name popover session rows by their window title.
        sessionLabel: (sessionId) => {
          for (const tab of appState?.tabs || []) {
            for (const windowData of tab.workspace?.windows || []) {
              if (windowData?.session_id === sessionId) return windowDisplayTitle(windowData);
            }
          }
          return null;
        },
      });

      function activeWorkFocusableAgents(work) {
        const agents = Array.isArray(work?.agents) ? work.agents : [];
        return agents.filter((agent) => {
          if (!agent?.window_id) return false;
          const windowData = workspaceWindowById(agent.window_id);
          if (!windowData || !presetSupportsWaitingStatus(windowData.preset)) return false;
          const status = runtimeStateForWindow(windowData);
          return status !== "stopped" && status !== "exited" && status !== "error";
        });
      }

      function activeWorkItemsFromProjection() {
        if (!activeWorkProjection) return [];
        const source = Array.isArray(activeWorkProjection.active_works)
          ? activeWorkProjection.active_works
          : [];
        if (source.length > 0) {
          return source
            .map((work) => ({ ...work, agents: activeWorkFocusableAgents(work) }))
            .filter((work) => work.agents.length > 0);
        }
        const agents = activeWorkFocusableAgents(activeWorkProjection);
        if (agents.length === 0) return [];
        return [{ ...activeWorkProjection, agents }];
      }

      function agentStatusLabel(state) {
        switch (String(state || "").toLowerCase()) {
          case "active":
            return "Running";
          case "blocked":
            return "Blocked";
          case "idle":
            return "Idle";
          case "done":
            return "Done";
          default:
            return "";
        }
      }


      function appendMeta(container, value) {
        if (!value) return;
        container.appendChild(createNode("span", "", value));
      }

      function createWorkspacePrMeta(projection) {
        if (!projection?.pr_number) return null;
        const item = createNode("span", "workspace-pr-meta");
        const label = `PR #${projection.pr_number}`;
        if (projection.pr_url) {
          const link = createNode("a", "workspace-pr-link", label);
          link.href = projection.pr_url;
          link.target = "_blank";
          link.rel = "noopener noreferrer";
          item.appendChild(link);
        } else {
          item.appendChild(createNode("span", "", label));
        }
        appendMeta(item, projection.pr_state);
        return item;
      }

      function applyStatus(windowId, status, detail, source = "snapshot", retryable = false) {
        return traceMeasure(
          UI_TRACE_EVENT.applyStatus,
          { window_id: windowId, status },
          () => {
            const windowContext = projectWindowContextById(windowId);
            const windowData =
              windowContext?.windowData || workspaceWindowById(windowId);
            const runtimeState = normalizeWindowRuntimeState(status, windowData?.preset);
            // Issue #3551: the map keeps the raw source state so Agent focus
            // ordering can fail closed on unknown states. Compare the
            // normalized display state so the since-timestamp still tracks
            // display transitions, not legacy-alias spellings of the same one.
            const previousRuntimeState = windowRuntimeStateMap.has(windowId)
              ? normalizeWindowRuntimeState(
                  windowRuntimeStateMap.get(windowId),
                  windowData?.preset,
                )
              : undefined;
            if (previousRuntimeState !== runtimeState) {
              windowRuntimeStateSinceMap.set(windowId, Date.now());
            }
            windowRuntimeStateMap.set(windowId, status);
            if (detail) {
              detailMap.set(windowId, detail);
            } else if (
              (source === "terminal_status" && runtimeState === "error") ||
              runtimeState === "running" ||
              runtimeState === "starting" ||
              runtimeState === "idle" ||
              runtimeState === "waiting"
            ) {
              detailMap.delete(windowId);
            }
            const effectiveDetail = detailMap.get(windowId) || "";
            publishWindowCatalogRuntime(windowId, status, runtimeState === "waiting" && effectiveDetail || undefined,
              HALTED_RUNTIME_STATES.has(runtimeState) && effectiveDetail || undefined);
            // SPEC-2356 Anshin Addendum (FR-040): only agent panes (the presets
            // that carry a waiting state) raise in-app attention toasts.
            if (windowData && presetSupportsWaitingStatus(windowData.preset)) {
              agentAttentionToaster.handleRuntimeState({
                windowId,
                runtimeState,
                windowData,
                statusDetail: effectiveDetail,
                projectKey: windowContext?.tab.project_key || windowContext?.tab.id,
                source,
                retryable,
              });
            }
            const nextRuntimeStatusKey = windowRuntimeStatusRenderKey(
              windowId,
              runtimeState,
              effectiveDetail,
              windowData,
            );
            if (renderedRuntimeStatusKeys.get(windowId) === nextRuntimeStatusKey) {
              return;
            }
            renderedRuntimeStatusKeys.set(windowId, nextRuntimeStatusKey);
            const element = windowMap.get(windowId);
            if (!element) {
              return;
            }
            const chip = element.querySelector(".status-chip");
            const label = element.querySelector(".status-label");
            const overlay = element.querySelector(".terminal-overlay");
            const runtimeChip = chip;
            runtimeChip.hidden = !shouldShowRuntimeStatus(windowData);
            chip.classList.remove(
              "starting",
              "running",
              "not_started",
              "ready",
              "idle",
              "waiting",
              "stopped",
              "exited",
              "error",
              "interrupted",
            );
            chip.classList.add(runtimeState);
            // SPEC-2356 — Living Telemetry: project the runtime state onto a stable
            // `data-agent-state` attribute the components.css layer animates.
            element.dataset.agentState = mapAgentTelemetryState(runtimeState);
            // SPEC-2356 Anshin Addendum (FR-041/FR-044): toggle the kill-switch
            // chrome. STOP shows for a live agent runtime; RESTART replaces it
            // once the runtime is stopped or errored. Non-agent windows never
            // expose either control.
            updateWindowKillSwitchControls(element, windowData, runtimeState);
            recomputeOperatorTelemetry();
            label.textContent = windowRuntimeLabel(runtimeState);
            const runtimeDescription = windowRuntimeDescription(runtimeState, windowData?.preset);
            const statusTitle = effectiveDetail
              ? `${runtimeDescription}: ${effectiveDetail}`
              : runtimeDescription;
            chip.title = statusTitle;
            chip.setAttribute("aria-label", statusTitle === windowRuntimeLabel(runtimeState)
              ? statusTitle
              : `${windowRuntimeLabel(runtimeState)}: ${statusTitle}`);
            label.title = statusTitle;
            if (overlay) {
              const messageEl = overlay.querySelector(".overlay-message");
              if (messageEl) {
                messageEl.textContent = effectiveDetail || "";
              } else {
                overlay.textContent = effectiveDetail || "";
              }
              updateTerminalOverlayCopyState(overlay);
              const shouldShowOverlay = false;
              const shouldSpin = false;
              const spinner = overlay.querySelector(".overlay-spinner");
              if (spinner) {
                spinner.hidden = !shouldSpin;
              }
              overlay.classList.toggle("visible", shouldShowOverlay);
              if (shouldSpin) {
                startSpinnerAnimation(overlay);
              } else {
                stopSpinnerAnimation(overlay);
              }
            }

          },
        );
      }

      // SPEC-2356 Anshin Addendum (FR-041/FR-044): a stopped/errored agent runtime
      // shows RESTART; a live one shows STOP. Non-agent windows hide both.
      const STOPPED_RUNTIME_STATES = new Set(["stopped", "exited", "error"]);

      function updateWindowKillSwitchControls(element, windowData, runtimeState) {
        const restartButton = element.querySelector("[data-action='restart']");
        const openIssueButton = element.querySelector("[data-action='open-issue']");
        if (!restartButton || !openIssueButton) {
          return;
        }
        // SPEC #3885 FR-015: the Issue controls exist exactly when the window is
        // the Agents view of an Issue — the same condition that gives it an
        // Issue header. FR-013's bare terminal shows neither.
        const isIssueWindow = Boolean(issueWindowHeaderModelFor(windowData));
        openIssueButton.hidden = !isIssueWindow;
        const isAgentWindow = shouldShowRuntimeStatus(windowData);
        if (!isAgentWindow || windowData.is_pm || windowData.preset === "shell") {
          restartButton.hidden = true;
          return;
        }
        restartButton.hidden = !STOPPED_RUNTIME_STATES.has(runtimeState);
      }

      function stopSpinnerAnimation(overlay) {
        if (overlay.__spinnerIntervalId) {
          clearInterval(overlay.__spinnerIntervalId);
          overlay.__spinnerIntervalId = null;
        }
        if (overlay.__spinnerObserver) {
          overlay.__spinnerObserver.disconnect();
          overlay.__spinnerObserver = null;
        }
      }

      function startSpinnerAnimation(overlay) {
        const spinner = overlay.querySelector(".overlay-spinner");
        if (!spinner) return;
        if (overlay.__spinnerIntervalId) return;
        const chars = ["⣾", "⣽", "⣻", "⢿", "⡿", "⣟", "⣯", "⣷"];
        let index = 0;
        spinner.textContent = chars[0];
        overlay.__spinnerIntervalId = setInterval(() => {
          spinner.textContent = chars[index % chars.length];
          index++;
        }, 100);
        const observer = new MutationObserver(() => {
          if (!overlay.classList.contains("visible")) {
            stopSpinnerAnimation(overlay);
          }
        });
        observer.observe(overlay, { attributes: true });
        overlay.__spinnerObserver = observer;
      }

      function focusWindowLocally(windowId) {
        if (worksHost && worksSurface?.contains(windowId)) {
          splitSurfaces?.focusSurface("works");
          if (!worksSurface.isVisible(windowId)) worksSurface.reveal(windowId);
        }
        splitSurfaces?.focusWindow(windowId);
        openDeferredTerminal(windowId);
        const targetElement = windowMap.get(windowId);
        if (focusedId === windowId && targetElement?.classList.contains("focused")) {
          return;
        }
        const previousFocusedId = focusedId;
        focusedId = windowId;
        publishWindowCatalogFocus();
        if (previousFocusedId && previousFocusedId !== windowId) {
          const previousElement = windowMap.get(previousFocusedId);
          previousElement?.classList.remove("focused");
        }
        if (targetElement) {
          targetElement.classList.add("focused");
        }
        syncSurfaceRail();
      }

      function windowWithSettingsSection(data) {
        return data?.preset === "settings"
          ? { ...data, settingsSection: settingsNavigationModel.read()[data.id] } : data;
      }

      // Rail selection follows the active layout pane.
      function selectSurface(surface, preset) {
        // Issue #7649: the header's Agents is the ledger and the rail's Agents
        // is the project's agents screen; only the one showing is marked.
        const ledger = surface === "agents" && agentsSurface?.view === "ledger";
        applySurfaceSelection(document, ledger ? null : surface, preset);
        // Search, Logs and Env vars are screens of their own, not the surface that hosts them.
        appChrome.setActiveSurface(["index", "logs", "profile"].includes(preset) ? preset
          : surface === "agents" && !ledger ? "project-agents" : surface);
      }

      // Issue #7649: `view` is "ledger" (members, order, Project Manager) or
      // "project" (the ledger's members with this project's history and plans).
      function openAgents(view) {
        agentsSurface?.setView(view);
        openSurface("agents");
        syncSurfaceRail();
      }

      function syncSurfaceRail() {
        if (splitSurfaces?.hasLayout) {
          selectSurface(splitSurfaces.activeSurface(), workspaceWindowById(splitSurfaces.activeWindowId())?.preset);
          return;
        }
        if (worksHost) {
          selectSurface("works");
          return;
        }
        const focusedWindow = focusedId
          ? (activeWorkspace().windows || []).find((windowData) => windowData.id === focusedId)
          : null;
        const focused = windowWithSettingsSection(focusedWindow);
        selectSurface(surfaceForWindow(focused), focused?.preset);
      }

      document.addEventListener("settings:section-changed", event => {
        const { windowId, section } = event.detail || {};
        if (windowId) settingsNavigationModel.update(state => ({ ...state, [windowId]: section }));
        splitSurfaces?.sync();
        syncSurfaceRail();
      });

      // Focus is independent of persisted geometry.
      function focusWindowRemotely(windowId) {
        focusWindowLocally(windowId);
        send({ kind: "focus_window", id: windowId });
      }


      // SPEC-3038 US-3: Close Guard — every window close (titlebar x and
      // tab x) confirms through one modal regardless of agent state
      // (user-confirmed decision, 2026-06-10).
      let lastTitlebarClick = null;
      const TITLEBAR_DOUBLE_CLICK_MS = 300;

      function decodeBase64(base64) {
        return Uint8Array.from(atob(base64), (value) => value.charCodeAt(0));
      }

      function isBlinkBrowser() {
        const ua = navigator.userAgent || "";
        return /Chrome\//.test(ua);
      }

      // SPEC-3064 Phase 3 (E2): terminal attachment, clipboard, and file-drop
      // handling moved to /terminal-attachments.js. createTerminalRuntime,
      // applyStatus, mountWindowBody, receive(), and the boot-time bridge
      // installs keep their existing call sites wired through this factory.
      function captureAttachmentTarget(windowId) {
        const activity = agentActivityModel.read();
        const snapshot = activity.snapshot;
        const data = currentNativeWindow(windowId);
        const agent = activity.agents.find(row => row.window_id === windowId && row.session_id === data?.session_id);
        if (!snapshot || activity.count === null || snapshot.project_key !== routeProjectKey
            || activeProjectKey() !== routeProjectKey || !snapshot.host_id || !data
            || !isAgentWindowPreset(data.preset) || !agent || !agent.session_id
            || !Number.isSafeInteger(agent.runtime_incarnation) || agent.runtime_incarnation < 1) return null;
        return { expected_target: { project_key: routeProjectKey, session_id: agent.session_id,
          host_id: snapshot.host_id, runtime_incarnation: agent.runtime_incarnation },
          connection_epoch: socketReceiveDispatcherGeneration };
      }

      const {
        writeClipboardText,
        updateTerminalOverlayCopyState,
        copyTerminalOutput,
        copyTerminalOverlayMessage,
        installTerminalCopyHandlers,
        installTerminalImagePasteHandlers,
        installTerminalFileDropHandlers,
        installTerminalContextMenuHandlers,
        installTerminalViewportRefreshHandlers,
        handleAttachmentProgress,
        reconcileAttachmentProgress,
        handleAttachmentTransportChange,
        disposeAttachmentProgress,
        sendDroppedFileAttachments,
        installBrowserFileDropBridge,
        installNativeFileDropBridge,
      } = createTerminalAttachments({
        send,
        captureAttachmentTarget,
        reportAttachmentNotice: ({ windowId, operationId, message }) => alertsToasts.push({
          id: `attachment-${windowId}-${operationId}`, level: "warn", title: "Attachment status",
          message, dismissible: true, timeoutMs: 0,
        }),
        dismissAttachmentNotice: (windowId, operationId) => {
          if (operationId) alertsToasts.dismiss(`attachment-${windowId}-${operationId}`);
        },
        terminalMap,
        windowMap,
        workspaceWindowById,
        isAgentWindowPreset,
        workspaceWindowElement,
        scheduleTerminalViewportRefresh,
        TERMINAL_SELECTION_DRAG_THRESHOLD,
      });

      agentActivityModel.subscribe(state => state, reconcileAttachmentProgress);
      windowCatalogModel.subscribe(state => state.catalog, reconcileAttachmentProgress);

      // ANSI colors represent terminal output. Use the shared terminal surface
      // tokens for the surrounding chrome and xterm's default colors.
      const XTERM_ANSI_PALETTE = {
        cursor: "#f8fafc",
        selectionBackground: "#1e293b",
        black: "#0f172a",
        red: "#ef4444",
        green: "#22c55e",
        yellow: "#f59e0b",
        blue: "#3b82f6",
        magenta: "#a855f7",
        cyan: "#06b6d4",
        white: "#cbd5e1",
        brightBlack: "#334155",
        brightRed: "#f87171",
        brightGreen: "#4ade80",
        brightYellow: "#fbbf24",
        brightBlue: "#60a5fa",
        brightMagenta: "#c084fc",
        brightCyan: "#22d3ee",
        brightWhite: "#f8fafc",
      };

      function resolveTerminalTheme() {
        const tokens = getComputedStyle(document.documentElement);
        return {
          ...XTERM_ANSI_PALETTE,
          background: tokens.getPropertyValue("--color-canvas-dark").trim(),
          foreground: tokens.getPropertyValue("--color-terminal-text").trim(),
        };
      }

      // xterm 6.0.0 measures the character cell via an OffscreenCanvas strategy
      // (`ctx.font = `${fontSize}px ${fontFamily}``). Canvas 2D `ctx.font` does
      // NOT resolve CSS custom properties, so a `var(--font-mono)` family token
      // is dropped and the SHORTER system fallback (SF Mono / Menlo) is measured,
      // while the rendered rows resolve var() to the TALLER JetBrains Mono — a
      // permanent measure-vs-render mismatch that clips glyphs vertically. Resolve
      // --font-mono here (keeping typography.css as the single source of truth) so
      // the measured font equals the rendered font.
      function resolveTerminalFontFamily() {
        const resolved = getComputedStyle(document.documentElement)
          .getPropertyValue("--font-mono")
          .trim();
        return (
          resolved ||
          '"JetBrains Mono Variable", "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace'
        );
      }

      // SPEC-3671 FR-008: an Issue-preview mirror is read-only. Every binding that
      // can reach the PTY — paste, file drop, context menu, wheel-driven input — is
      // left unattached; only selection/copy and the resize reflow remain, and
      // neither writes to the agent.
      const noopCleanup = () => {};

      function attachTerminalContainerBindings(
        windowId,
        terminalContainer,
        terminal,
        options = {},
      ) {
        const readOnly = options.readOnly === true;
        terminalContainer.title =
          "Scroll to review history. Hold Shift+drag to select text (Option+drag on macOS).";
        const copyCleanup = installTerminalCopyHandlers(windowId, terminalContainer, terminal);
        const imagePasteCleanup = readOnly
          ? noopCleanup
          : installTerminalImagePasteHandlers(windowId, terminalContainer, terminal);
        const fileDropCleanup = readOnly
          ? noopCleanup
          : installTerminalFileDropHandlers(windowId, terminalContainer, terminal);
        const contextMenuCleanup = readOnly
          ? noopCleanup
          : installTerminalContextMenuHandlers(windowId, terminalContainer, terminal);
        const wheelScrollCleanup = createTerminalWheelScrollController({
          terminalRoot: terminalContainer,
          terminal,
          window,
          onUserScroll: () => terminalMap.get(windowId)?.snapshotWriteCoordinator?.recordUserScroll(),
          isApplicationScrollFallbackEnabled: () =>
            isAgentWindowPreset(workspaceWindowById(windowId)?.preset),
          isRuntimeStopped: () => {
            const windowData = workspaceWindowById(windowId);
            return isAgentWindowPreset(windowData?.preset)
              && ["stopped", "interrupted"].includes(runtimeStateForWindow(windowData));
          },
          sendTerminalInput: (data, { focus = true } = {}) => {
            if (readOnly || terminalMap.get(windowId)?.isReady !== true) {
              return;
            }
            if (focus) {
              terminal.focus();
            }
            send({ kind: "terminal_input", id: windowId, data });
          },
        });
        const containerResizeCleanup = attachContainerResizeReflow({
          element: terminalContainer,
          windowId,
          fitTerminal,
          shouldSkip: () => false,
        });
        return () => {
          copyCleanup();
          imagePasteCleanup();
          fileDropCleanup();
          contextMenuCleanup();
          wheelScrollCleanup.dispose();
          containerResizeCleanup();
        };
      }

      // SPEC-3671 FR-008: the single place that flips a runtime between the
      // interactive Agents terminal and the read-only Issue preview mirror.
      function applyTerminalReadOnly(runtime, readOnly) {
        if (!runtime) return;
        runtime.readOnly = readOnly === true;
        if (runtime.terminal?.options) {
          runtime.terminal.options.disableStdin = runtime.readOnly;
        }
      }

      function reparentTerminalRuntime(windowId, runtime, terminalContainer, options = {}) {
        const readOnly = options.readOnly === true;
        if (!runtime) {
          return runtime;
        }
        if (runtime.terminalContainer === terminalContainer && runtime.readOnly === readOnly) {
          return runtime;
        }
        applyTerminalReadOnly(runtime, readOnly);
        const terminalElement = runtime.terminal?.element;
        if (terminalElement && terminalElement.parentElement !== terminalContainer) {
          terminalContainer.appendChild(terminalElement);
        }
        runtime.containerBindingsCleanup?.();
        runtime.terminalContainer = terminalContainer;
        runtime.containerBindingsCleanup = attachTerminalContainerBindings(
          windowId,
          terminalContainer,
          runtime.terminal,
          { readOnly },
        );
        if (typeof reconcileAttachmentProgress === "function") reconcileAttachmentProgress();
        // Reparenting is a reveal even when Agents never selects this window.
        scheduleInitialFitHandshake(windowId);
        requestAnimationFrame(() => {
          scheduleTerminalFit(windowId, true);
        });
        return runtime;
      }

      function cleanupTextPreviews(all = false) {
        for (const [container, cleanup] of textPreviews) {
          if (all || !container.isConnected) { cleanup(); textPreviews.delete(container); }
        }
      }

      function currentNativeWindow(windowId, state = appState) {
        return (state.tabs || []).filter(tab => tab.project_key === routeProjectKey)
          .flatMap(tab => tab.workspace?.windows || []).find(data => data.id === windowId);
      }

      function nativeSessionIdentity(windowId, identity = null) {
        const data = currentNativeWindow(windowId);
        return { projectKey: routeProjectKey, window_id: windowId, session_id: identity?.session_id ?? data?.session_id,
          hostId: identity?.hostId };
      }

      function sameNativeSession(left, right) {
        return left?.projectKey === right?.projectKey && left?.window_id === right?.window_id
          && left?.session_id === right?.session_id
          && (!left?.hostId || !right?.hostId || left.hostId === right.hostId);
      }

      function disposeTerminalRuntime(windowId, expectedRuntime, expectedRoot) {
        if (terminalMap.get(windowId) !== expectedRuntime || expectedRuntime?.terminalContainer !== expectedRoot) return false;
        if (expectedRuntime.activationFrame !== null) cancelAnimationFrame(expectedRuntime.activationFrame);
        terminalViewportRefreshScheduler?.clear(windowId);
        expectedRuntime.cleanup?.();
        expectedRuntime.terminal.dispose();
        terminalMap.delete(windowId);
        if (typeof reconcileAttachmentProgress === "function") reconcileAttachmentProgress();
        decoderMap.delete(windowId);
        pendingSnapshotMap.delete(windowId);
        terminalOutputBatcher.clear(windowId);
        renderedTerminalPackets.delete(windowId);
        removePmWindowState(windowId);
        const previous = worksPreviousHosts.get(windowId);
        if (previous?.runtime === expectedRuntime) worksPreviousHosts.delete(windowId);
        return true;
      }

      function recordWorksPreviousHost(windowId, runtime, root, container, readOnly, identity) {
        const previous = worksPreviousHosts.get(windowId);
        if (previous && previous.runtime !== runtime) return;
        worksPreviousHosts.set(windowId, { runtime, root, container, readOnly, identity });
      }

      function capturedWorksOwner(windowId, root, identity) {
        const runtime = terminalMap.get(windowId), previous = worksPreviousHosts.get(windowId);
        const entryIdentity = worksSurface?.nativeIdentity(windowId, root);
        if (!runtime || !previous || previous.runtime !== runtime || previous.root !== root
            || !sameNativeSession(runtime.nativeIdentity, identity) || !sameNativeSession(previous.identity, identity)
            || !sameNativeSession(entryIdentity, identity)
            || previous.identity?.hostId !== identity?.hostId || entryIdentity?.hostId !== identity?.hostId
            || previous.identity?.runtime_incarnation !== identity?.runtime_incarnation
            || entryIdentity?.runtime_incarnation !== identity?.runtime_incarnation) return null;
        const currentRoot = runtime.terminalContainer;
        const placement = currentNativeWindow(windowId)?.placement;
        const container = previous.container;
        const validHost = container?.isConnected && (placement?.kind === "agent_kanban"
          ? !placement.collapsed && windowMap.get(placement.board_id)?.contains(container)
            && container.closest(".agent-kanban-card")?.dataset.windowId === windowId
          : windowMap.get(windowId)?.contains(container));
        const returned = currentRoot === container && validHost;
        return currentRoot === root || returned ? { runtime, previous, currentRoot, validHost } : null;
      }

      function revokeWorksTerminal(windowId, root, identity) {
        const owner = capturedWorksOwner(windowId, root, identity);
        if (!owner) return;
        // A terminal that returned to its window stays there while the catalog
        // still lists that session: a transport replacement clears activity,
        // and nothing moves the terminal back while Works is closed.
        if (owner.currentRoot !== root && currentNativeWindow(windowId)
            && sameNativeSession(identity, nativeSessionIdentity(windowId))) return;
        reparentTerminalRuntime(windowId, owner.runtime, root, { readOnly: true });
      }

      function settleWorksTerminal(windowId, root, identity, cause) {
        const owner = capturedWorksOwner(windowId, root, identity);
        if (!owner) return;
        const { runtime, previous, currentRoot } = owner;
        const data = currentNativeWindow(windowId);
        const activity = agentActivityModel.read();
        const hostMatches = !activity.snapshot?.host_id || !identity.hostId || activity.snapshot.host_id === identity.hostId;
        const projectMatches = !activity.snapshot?.project_key || activity.snapshot.project_key === routeProjectKey;
        const sessionMatches = data && sameNativeSession(identity, nativeSessionIdentity(windowId));
        const live = hostMatches && projectMatches && activity.count !== null && sessionMatches
          && activity.agents.some(agent => agent.window_id === windowId && agent.session_id === identity.session_id
            && agent.runtime_incarnation === identity.runtime_incarnation);
        const validHost = owner.validHost && sessionMatches;
        if (cause === "departure" && hostMatches && projectMatches && sessionMatches && !live) {
          reparentTerminalRuntime(windowId, runtime, root, { readOnly: true });
          return;
        }
        if (cause !== "unload" && hostMatches && projectMatches && validHost) {
          reparentTerminalRuntime(windowId, runtime, previous.container,
            { readOnly: cause === "departure" && live && runtime.isReady === true ? previous.readOnly : true });
          if (cause !== "departure" && worksPreviousHosts.get(windowId) === previous) worksPreviousHosts.delete(windowId);
          return;
        }
        if (cause === "departure" && hostMatches && projectMatches && (!data || (sessionMatches && !validHost))) {
          reparentTerminalRuntime(windowId, runtime, root, { readOnly: true });
          return;
        }
        if (disposeTerminalRuntime(windowId, runtime, currentRoot) && cause !== "unload" && data
            && (!sessionMatches || !hostMatches)) requestSocketSnapshots();
      }

      function createTerminalRuntime(windowId, terminalContainer, options = {}) {
        let replacedSession = false;
        if (deferredTerminalSessions.delete(windowId)) {
          // Other hosts borrow the terminal from its window body and return it.
          const ownRoot = windowMap.get(windowId)?.querySelector(".window-body .terminal-root");
          if (ownRoot && ownRoot !== terminalContainer) createTerminalRuntime(windowId, ownRoot);
        }
        const nativeIdentity = nativeSessionIdentity(windowId, options.identity);
        const existing = terminalMap.get(windowId);
        if (existing && !sameNativeSession(existing.nativeIdentity, nativeIdentity)) {
          replacedSession = disposeTerminalRuntime(windowId, existing, existing.terminalContainer);
        }
        const nativeRoot = terminalMap.get(windowId)?.terminalContainer;
        if (options.readOnly && !options.nativeHost
            && (worksHost || worksSurface?.nativeIdentity(windowId, nativeRoot))
            && surfaceForWindow(workspaceWindowById(windowId)) === "works") {
          const runtime = terminalMap.get(windowId) || createTerminalRuntime(windowId, terminalContainer);
          if (runtime) {
            queueMicrotask(cleanupTextPreviews);
            textPreviews.get(terminalContainer)?.();
            textPreviews.set(terminalContainer, createTerminalTextPreview({
              document, terminal: runtime.terminal, container: terminalContainer,
            }));
            return runtime;
          }
        }
        if (terminalMap.has(windowId)) {
          const runtime = terminalMap.get(windowId);
          const owned = worksSurface?.nativeIdentity(windowId, runtime.terminalContainer);
          if (owned && !options.nativeHost && runtime.terminalContainer !== terminalContainer) {
            recordWorksPreviousHost(windowId, runtime, runtime.terminalContainer, terminalContainer, options.readOnly === true, owned);
            return runtime;
          }
          if (options.identity?.hostId) runtime.nativeIdentity = nativeIdentity;
          return reparentTerminalRuntime(windowId, runtime, terminalContainer, options);
        }
        const terminal = new Terminal({
          cursorBlink: true,
          theme: resolveTerminalTheme(),
          fontFamily: resolveTerminalFontFamily(),
          fontSize: 14,
          lineHeight: isBlinkBrowser() ? 1.35 : 1.3,
          scrollback: 5000,
          macOptionClickForcesSelection: true,
          // The context menu copies the existing range on every platform.
          rightClickSelectsWord: false,
          // SPEC-3671 FR-008.
          disableStdin: options.readOnly === true,
          linkHandler: { activate: (event, address) => { if (opensLink(event)) openTerminalAddress(address); } },
          // `terminal.unicode` is only there with this.
          allowProposedApi: true,
        });
        installServerWidths(terminal);
        const fitAddon = new FitAddon();
        terminal.loadAddon(fitAddon);
        terminal.registerLinkProvider?.(createTerminalLinkProvider(terminal, openTerminalAddress));
        terminal.open(terminalContainer);
        const commitGate = createTerminalInputCommitGate();
        const detachCommitGate = terminal.textarea
          ? commitGate.attach(terminal.textarea)
          : () => {};
        const viewportRefreshCleanup = installTerminalViewportRefreshHandlers(windowId, terminal);
        const containerBindingsCleanup = attachTerminalContainerBindings(
          windowId,
          terminalContainer,
          terminal,
          { readOnly: options.readOnly === true },
        );
        const cleanup = () => {
          detachCommitGate();
          runtime.initialFitCancel?.();
          terminalMap.get(windowId)?.containerBindingsCleanup?.();
          viewportRefreshCleanup();
        };
        terminal.onData((data) => {
          inputTraceSeq += 1;
          const wsState = socket ? socket.readyState : -1;
          // SPEC-3671 FR-008: a read-only mirror never forwards data to the PTY,
          // whatever produced it.
          if (terminalMap.get(windowId)?.readOnly === true) {
            return;
          }
          // Issue #2924: drop pre-ready onData firings — see
          // gateTerminalInputForReadiness in terminal-viewport-reflow.js
          // for the contract. The runtime is fetched fresh each firing so
          // a late teardown/dispose race resolves cleanly.
          const gate = gateTerminalInputForReadiness({
            runtime: terminalMap.get(windowId),
            data,
          });
          if (!gate.forward) {
            console.debug("[gwt_input_trace:onData:dropped]", {
              seq: inputTraceSeq,
              windowId,
              reason: gate.reason,
              wsState,
            });
            return;
          }
          const settled = commitGate.accept(data);
          if (!settled.forward) {
            console.debug("[gwt_input_trace:onData:dropped]", {
              seq: inputTraceSeq,
              windowId,
              reason: "ime-echo",
              wsState,
            });
            return;
          }
          console.debug("[gwt_input_trace:onData]", {
            seq: inputTraceSeq,
            windowId,
            wsState,
          });
          send({ kind: "terminal_input", id: windowId, data: settled.data });
        });
        const runtime = {
          nativeIdentity,
          terminal,
          fitAddon,
          cleanup,
          viewportRefreshPending: false,
          activationFrame: null,
          initialFitCancel: null,
          pendingActivationIntent: null,
          // SPEC-2008 Phase 26.A / FR-057: initial fit handshake state.
          // `isReady` flips to `true` AFTER the first
          // runTerminalActivationSequence has resolved real dimensions,
          // i.e. after xterm has reached its real cols/rows. Until then,
          // live output stays in the bounded batcher and snapshots in
          // pendingSnapshotMap so the bytes are not
          // written against xterm's default 80x24 grid. Without this,
          // the early Claude Code TUI bytes (which were generated for
          // the backend's spawn cols/rows) land at the wrong grid size
          // and stay layout-locked until the next manual resize,
          // producing the post-launch corruption symptom.
          isReady: false,
          snapshotWriteCoordinator: null,
          hasOutput: false,
          outputWrites: 0,
          fitBarrierPending: false,
          prepareFit: () => {
            // Initial fit establishes the grid before any output can drain.
            if (runtime.isReady !== true) return true;
            if (runtime.fitBarrierPending) return false;
            if (terminalOutputBatcher.pendingCount(windowId) === 0
              && runtime.outputWrites === 0
              && runtime.snapshotWriteCoordinator?.shouldDeferOutput() !== true) return true;
            runtime.fitBarrierPending = true;
            terminalOutputBatcher.flushNow(windowId);
            terminal.write("", () => {
              runtime.fitBarrierPending = false;
              if (terminalMap.get(windowId) !== runtime) return;
              scheduleTerminalFocusActivation(windowId, {
                shouldPersistGeometry: true,
                reason: "output_drained",
              });
            });
            return false;
          },
          // Issue #2937: bounds the focus-path reflow retry in
          // scheduleTerminalFocusActivation when the revealed container's
          // layout box has not settled yet (mirrors handshakeAttempts).
          activationAttempts: 0,
          // Issue #2832: see completeInitialFitHandshake.
          handshakeAttempts: 0,
          terminalContainer,
          containerBindingsCleanup,
          // SPEC-3671 FR-008.
          readOnly: options.readOnly === true,
        };
        terminalMap.set(windowId, runtime);
        if (typeof reconcileAttachmentProgress === "function") reconcileAttachmentProgress();
        decoderMap.set(windowId, new TextDecoder());
        runtime.snapshotWriteCoordinator = createTerminalSnapshotWriteCoordinator({
          terminal,
          hasPendingSnapshot: () => pendingSnapshotMap.has(windowId),
          takePendingSnapshot: () => {
            if (!pendingSnapshotMap.has(windowId)) {
              return { present: false };
            }
            const snapshot = pendingSnapshotMap.get(windowId);
            pendingSnapshotMap.delete(windowId);
            return { present: true, snapshot };
          },
          discardPendingSnapshot: () => pendingSnapshotMap.delete(windowId),
          decodeSnapshot: (snapshot) =>
            decodeTerminalSnapshotBoundary(decodeBase64(snapshot)),
          isRuntimeCurrent: () => terminalMap.get(windowId) === runtime,
          installLiveDecoder: (decoder) => decoderMap.set(windowId, decoder),
          onSnapshotFailureSettled: () => {
            decoderMap.set(windowId, new TextDecoder());
          },
          onLatestSnapshotWritten: () => {
            try {
              terminalOutputBatcher.finishSnapshot(windowId);
              forceTerminalViewportRefresh(windowId, { shouldPersistGeometry: true });
            } finally {
              terminalOutputBatcher.schedulePending(windowId);
            }
            if (window.__gwtPlaywrightTestBridge === true) {
              runtime.playwrightSnapshotApplied = runtime.playwrightSnapshotAccepted ?? 0;
            }
          },
          onError: (error, stage) => {
            console.warn(`terminal snapshot ${stage} failed for ${windowId}`, error);
            if (["take", "decode", "reset", "barrier-write", "snapshot-write"].includes(stage)) {
              terminalOutputBatcher.invalidate(windowId, error);
            }
          },
        });
        // SPEC-2008 Phase 26.A / FR-057: schedule the initial fit
        // handshake. The handshake only completes once the runtime's
        // element is actually visible — see completeInitialFitHandshake.
        // If the window was created in a hidden state (e.g. inactive
        // tab group member), the attempt runs but is a no-op; the
        // handshake then completes on the next hidden → visible
        // transition via scheduleTerminalFocusActivation.
        scheduleInitialFitHandshake(windowId);
        if (replacedSession) requestSocketSnapshots();

        return runtime;
      }

      // Issue #8106: opening a terminal costs about a millisecond of main
      // thread time. The first workspace render of a page opens only the
      // frontmost window's terminal; the others open once that frame has been
      // presented. Their output and snapshots wait in the queues that already
      // cover a window without a runtime, so nothing is lost. Later renders
      // and windows created afterwards open their terminal at once.
      const deferredTerminalMounts = new Map();
      let initialTerminalMounts = "pending";
      function mountWindowTerminal(windowData, terminalRoot) {
        const id = windowData.id;
        if (initialTerminalMounts !== "pending" || id === focusedId || id === frontmostTerminalWindowId()) {
          deferredTerminalMounts.delete(id);
          return frontendUnits.terminalHost.createRuntime(id, terminalRoot);
        }
        if (deferredTerminalMounts.size === 0) {
          // After the frame that presents the workspace (and its report).
          requestAnimationFrame(() => requestAnimationFrame(() => window.setTimeout(drainDeferredTerminalMounts, 0)));
        }
        deferredTerminalMounts.set(id, terminalRoot);
        return null;
      }
      function frontmostTerminalWindowId() {
        let front = null;
        for (const data of activeWorkspace().windows || []) {
          if (surfaceForWindow(data) !== "terminal" || isContainedPlacement(data)) continue;
          if (!front || (data.z_index ?? 0) >= (front.z_index ?? 0)) front = data;
        }
        return front?.id ?? null;
      }
      function openDeferredTerminal(id) {
        const terminalRoot = deferredTerminalMounts.get(id);
        if (!terminalRoot) return;
        deferredTerminalMounts.delete(id);
        const data = workspaceWindowById(id);
        // A window that left this body in the meantime is mounted by its new host.
        if (!data || !terminalRoot.isConnected || isContainedPlacement(data) || worksHost
            || terminalMap.get(id)?.terminalContainer === terminalRoot) return;
        frontendUnits.terminalHost.createRuntime(id, terminalRoot);
      }
      function drainDeferredTerminalMounts() {
        initialTerminalMounts = "draining";
        const started = performance.now();
        for (const id of [...deferredTerminalMounts.keys()]) {
          openDeferredTerminal(id);
          if (performance.now() - started > 8) break;
        }
        if (deferredTerminalMounts.size) requestAnimationFrame(drainDeferredTerminalMounts);
        else initialTerminalMounts = "done";
      }

      // SPEC-2008 Phase 26.A / FR-057: run the initial fit + replay
      // pending buffered content. Hidden windows wait for reveal; inert Works
      // caches keep their layout box and can fit before selection. Every path
      // still waits for real dimensions before releasing deferred writes.
      function completeInitialFitHandshake(windowId) {
        const runtime = terminalMap.get(windowId);
        if (!runtime || runtime.isReady) {
          return;
        }
        // Inert Works caches retain a real layout box while hidden, so their
        // first fit can feed a visible Issue mirror without selecting the tab.
        // Ordinary hidden windows still wait for reveal; the box guard below
        // keeps every first write behind a fit to actual dimensions.
        if (!(worksHost && worksSurface?.contains(windowId)) && !canRefreshTerminalViewport(windowId)) {
          // Still hidden; wait for the next reveal. The hidden →
          // visible transition handler (scheduleTerminalFocusActivation)
          // will call back into this helper.
          return;
        }
        // SPEC-2008 Phase 26.A / FR-057 (regression fix, Issue #2832): the
        // The visibility predicate above checks the current mounted layout.
        // It does not catch the case where the element is structurally
        // visible but the parent has not yet been laid out (e.g. a freshly
        // appended workspace window whose CSS width/height has not
        // propagated by the time `requestAnimationFrame` fires). In that
        // state `fitAddon.fit()` resolves cell-grid dimensions against a
        // 0-sized container and silently leaves the terminal at the xterm
        // default 80×24 grid. The previous code then flipped
        // `isReady = true` and flushed pending output into that broken
        // grid, producing the post-launch corruption that resize/move
        // recovered from. Re-schedule via rAF until the container has a
        // non-zero box, with an attempt ceiling so a perma-hidden window
        // can not pin the loop.
        if (!terminalContainerHasLayoutBox(windowId)) {
          retryInitialFitHandshake(windowId, runtime, "terminal host stayed 0-size");
          return;
        }

        const activation = runTerminalActivationSequence({
          runtime,
          windowId,
          shouldFocus: false,
          shouldPersistGeometry: true,
          sendGeometry,
        });
        if (!activation.ran) {
          retryInitialFitHandshake(windowId, runtime, "xterm fit dimensions stayed unavailable");
          return;
        }
        runtime.handshakeAttempts = 0;
        runtime.isReady = true;
        runtime.initialFitCancel?.();
        runtime.initialFitCancel = null;
        startupMetrics.onTerminalReady(windowId, runtime);

        if (pendingSnapshotMap.has(windowId)) {
          runtime.snapshotWriteCoordinator.start();
        }

        terminalOutputBatcher.schedulePending(windowId);
      }

      function writeOutput(windowId, base64) {
        return traceMeasure(
          UI_TRACE_EVENT.writeOutput,
          { window_id: windowId, bytes_base64: base64 ? base64.length : 0 },
          () => {
            const runtime = terminalMap.get(windowId);
            if (base64 && runtime) {
              runtime.hasOutput = true;
            }
            // One bounded queue covers absent/unfit/hidden runtimes and
            // snapshot barriers. canWrite keeps bytes behind the real grid.
            terminalOutputBatcher.enqueue(windowId, base64);
            if (!canRefreshTerminalViewport(windowId)) {
              markTerminalViewportRefreshPending(windowId);
            }
          },
        );
      }

      function replaceTerminalSnapshot(windowId, base64) {
        const runtime = terminalMap.get(windowId);
        if (runtime && window.__gwtPlaywrightTestBridge === true) {
          runtime.playwrightSnapshotAccepted = (runtime.playwrightSnapshotAccepted ?? 0) + 1;
        }
        terminalOutputBatcher.beginSnapshot(windowId);
        pendingSnapshotMap.set(windowId, base64);
        if (base64 && runtime) {
          runtime.hasOutput = true;
        }
        // SPEC-2008 Phase 26.A / FR-057: snapshots that arrive before
        // the initial fit are held in pendingSnapshotMap and replayed
        // by the createTerminalRuntime rAF after activation completes.
        // This prevents a snapshot reset+write from rendering at xterm's
        // default 80×24 grid.
        if (!runtime || runtime.isReady === false) {
          return;
        }
        runtime.snapshotWriteCoordinator.start();
      }

      function mockContentForPreset(preset) {
        switch (preset) {
          case "settings":
            return {
              heading: "Environment",
              rows: [
                ["Theme", "Operator"],
                ["Agents", "Claude / Codex"],
                ["Transport", "Local server"],
              ],
            };
          case "logs":
            return {
              heading: "Recent Events",
              rows: [
                ["Work", "synced"],
                ["Transport", "connected"],
                ["Surfaces", "ready"],
              ],
            };
          case "issue":
          case "spec":
            return {
              heading: "Issue Bridge",
              rows: [
                ["Cache", "repo-scoped"],
                ["Refresh", "gwt-managed"],
                ["Launch", "issue context"],
              ],
            };
          case "board":
            return {
              heading: "Coordination",
              rows: [
                ["Backlog", "4 cards"],
                ["Doing", "2 cards"],
                ["Blocked", "0 cards"],
              ],
            };
          default:
            return {
              heading: "Work",
              rows: [
                ["Surfaces", "ready"],
                ["Windows", "tabbed"],
                ["Transport", "shared"],
              ],
            };
        }
      }

      function makeEl(tag, options = {}, children = []) {
        const el = document.createElement(tag);
        if (options.className) el.className = options.className;
        if (options.text != null) el.textContent = String(options.text);
        if (options.attrs) {
          for (const [k, v] of Object.entries(options.attrs)) {
            if (v == null) continue;
            el.setAttribute(k, String(v));
          }
        }
        if (options.dataset) {
          for (const [k, v] of Object.entries(options.dataset)) {
            if (v == null) continue;
            el.dataset[k] = String(v);
          }
        }
        for (const child of children) {
          if (child == null) continue;
          if (typeof child === "string") {
            el.appendChild(document.createTextNode(child));
          } else {
            el.appendChild(child);
          }
        }
        return el;
      }

      function clearChildren(el) {
        while (el.firstChild) el.removeChild(el.firstChild);
      }

      // SPEC-3064 Phase 3 (E6e): the Profile window surface (profile state
      // map, draft editing + debounced save, Profile window mount, and the
      // profile_* receive bodies) moved to /profile-window-surface.js.
      // app.js keeps the receive() case arms, the frontendUnits registry
      // entries, and the window-cleanup call sites, wired through this
      // factory.
      const {
        ensureProfileState,
        requestProfile,
        resyncProfile,
        renderProfile,
        createProfile,
        setActiveProfile,
        flushProfileSave,
        deleteProfile,
        updateProfileStatus,
        profileHasEditableFocus,
        syncProfileDraftFromSelection,
        disposeProfileWindow,
        mountProfileWindow,
        applyProfileReceiveEvent,
      } = createProfileWindowSurface({
        send,
        createNode,
        windowMap,
        focusWindowLocally,
        sendWindowFocus: (id) => socketTransport.send({ kind: "focus_window", id }),
      });

      // SPEC-2359 W-17 (FR-398): shared pending state for Resume/Launch
      // requests. Settled by the dispatcher on workspace_resume_agent_started
      // / *_error; the timeout re-enables the UI when no reply ever arrives.
      const launchPending = createLaunchPendingController({
        onChange: () => {
          agentsSurface?.sync();
          try {
            workspaceOverviewSurface.renderWindows(true);
          } catch {
            // Surface may not be mounted yet during bootstrap.
          }
          try {
            workspaceResumePicker.render();
          } catch {
            // Picker may not be mounted yet during bootstrap.
          }
          try {
            renderAllKnowledgeBridgeWindows();
          } catch {
            // Knowledge surfaces may not be mounted yet during bootstrap.
          }
          const notice = launchPending.consumeTimeoutNotice();
          if (notice) {
            console.warn("[launch-pending]", notice);
            const timeout = launchTimeoutNotice(notice);
            if (timeout) {
              alertsToasts.push({
                id: `launch-timeout-${Date.now()}`,
                ...timeout,
                dismissible: true,
                timeoutMs: 0,
              });
            }
          }
        },
      });
      const continueWorkDispatcher = createContinueWorkDispatcher({
        launchPending,
        send,
      });

      // SPEC-3064 Phase 3 (E6d): the Knowledge Bridge (Kanban) window
      // surface (knowledge bridge state map, semantic search coalescing,
      // Kanban rendering, Kanban Drawer, Knowledge window mount, and the
      // knowledge_* receive bodies) moved to /knowledge-kanban-surface.js.
      // app.js keeps the receive() case arms, the frontendUnits registry
      // entries, the drawer chrome wiring, and the window-cleanup call
      // sites, wired through this factory.
      const {
        issueContextForNumber,
        issueMonitorModel,
        ensureKnowledgeBridgeState,
        clearKnowledgeBridgeState,
        knowledgeBridgeStateMap,
        requestKnowledgeBridge,
        resyncKnowledge,
        scheduleKnowledgeRelatedWorkRefresh,
        resumeKnowledgeEventRefresh,
        scheduleKnowledgeSearch,
        requestKnowledgeDetail,
        knowledgeDetailRequestMatches,
        renderKnowledgeBridge,
        renderAllKnowledgeBridgeWindows,
        writeKanbanHideDonePreference,
        closeKanbanDrawer,
        mountKnowledgeWindow,
        applyKnowledgeReceiveEvent,
        applyIssueMonitorQueueResult,
        applyKnowledgeCacheRevision,
        applyIssueMonitorStatus: applyKnowledgeIssueMonitorStatus,
        applyRepositoryLabels,
        applyIssueMonitorInbox: applyKnowledgeIssueMonitorInbox,
        applyPmDecisions,
        applyPmReviewAttention,
        scheduleIssueMonitorProjectionRefresh,
        handleKnowledgeTransportChange,
        refreshVisibleKnowledgeWindows,
      } = createKnowledgeKanbanSurface({
        send,
        parentThemeForIssue: number => projectThemes.parentTheme(number),
        loadIssueThemes: () => loadIssueThemes(),
        currentProjectRoot: () => activeProjectTab()?.project_root,
        sendKnowledgeSemanticSearchNow,
        createNode,
        windowMap,
        workspaceWindowById,
        isKnowledgeWindowVisible: (id) => !document.hidden &&
          elementHasLayoutBox(windowMap.get(id)?.querySelector(".surface-knowledge") || windowMap.get(id)),
        getWorkspaceWindows: () =>
          allProjectWindowIds()
            .map((windowId) => workspaceWindowById(windowId))
            .filter(Boolean),
        windowCatalogModel,
        pendingIndexOpenTargetsByPreset,
        knowledgeKindForPreset,
        focusWindowLocally,
        sendWindowFocus: requestWindowFrame,
        focusOrSpawnPreset,
        openIssueLaunchWizard,
        launchPending,
        // SPEC-3671 FR-007 / FR-008: the Issue preview mounts the shared terminal
        // runtime read-only, so the live output streams but no input path exists.
        createTerminalRuntime: (id, terminalRoot, options) =>
          createTerminalRuntime(id, terminalRoot, { ...options, readOnly: Boolean(worksHost) || options?.readOnly }),
        isAgentsSurfaceMounted: () => Boolean(worksHost),
        windowDisplayTitle,
        windowRoleBadgeLabel,
        // Windowize keeps the existing placement transport and opens the live Agents view.
        windowizeIssuePreviewWindow: (id) => {
          const windowData = workspaceWindowById(id);
          send(undockAgentWindowMessage(id));
          requestWindowFrame(id);
        },
        // Issue #3884: the Issue row status row (agent name / state / last
        // activity line / elapsed time) reads the same live-activity sources the
        // minimap tooltip and the runtime-state cache already use.
        windowActivityDetail,
        windowRuntimeStateSince: (id) => windowRuntimeStateSinceMap.get(id) ?? null,
        // SPEC-3671 FR-012 / FR-013: the Issue row reads the active Work
        // projection that is already broadcast, and reuses the Work surface's own
        // derivations and action paths rather than re-deriving them.
        getActiveWorkProjection: () => activeWorkProjection,
        agentActivityModel,
        workAttentionFor: attentionForWorkspace,
        renderOtherWork: (parent, windowId, options) =>
          workspaceOverviewSurface.renderInto(parent, windowId, options),
        formatWorkLifecycleLabel: formatLifecycleStateLabel,
        continueWork: (workId) => continueWorkDispatcher.dispatch(workId),
        // Lazy: the Branches & cleanup surface is constructed after this factory.
        openWorkspaceCleanup: (candidate, sourceWindowId) =>
          openWorkspaceCleanup(candidate, sourceWindowId),
        // SPEC #3206 FR-017: surface errors become notification-center error
        // rows (dedup by key, occurrence count, auto-read on resolve). Lazy:
        // the center is constructed after this factory.
        reportSurfaceError: (error) => notificationCenter.recordError({ category: "info", condition: true, target: ISSUES_SCREEN, ...error, projectRoot: activeProjectTab()?.project_root }),
        resolveSurfaceError: (key) => notificationCenter.resolveError(key, activeProjectTab()?.project_root),
        reportSurfaceNotice: (notice) => notificationCenter.recordSurfaceNotice({ category: "info", condition: true, target: ISSUES_SCREEN, ...notice, projectRoot: activeProjectTab()?.project_root }),
        openSurfaceNotice: (key) => notificationCenter.open(key, activeProjectTab()?.project_root),
        openHome: () => window.location.assign(HUB_URL_PATH),
        openDecisions: openHomeDecisions,
        askProjectManager: issue => {
          keepHomeQuote(window, { project: activeProjectKey(), ...issue });
          window.location.assign(`${HUB_URL_PATH}?${new URLSearchParams({ project: activeProjectKey() })}`);
        },
        openTheme: number => {
          projectThemes.openTheme(number);
          openSurface("themes");
        },
        specsForIssue: number => {
          // The first Issue detail of this page asks for the list, once.
          projectSpecs?.loadOnce();
          return projectSpecs?.specsForIssue(number) || [];
        },
        openSpec: (id, number) => {
          projectSpecs.openSpec(id, { fromIssue: number });
          openSurface("specs");
        },
        formatTime: formatObservedTime,
        formatResume: formatClockTime,
        agentForWindow: windowData => {
          const member = windowData?.session_id && rosterModel.read().members.find(member =>
            !member.is_pm && member.assignment?.session_id === windowData.session_id);
          return member ? { name: member.name, avatar: agentAvatar(member) } : null;
        },
      });
      issueMonitorModel.subscribe(model => model.status, status =>
        updateCtaController.handleIssueMonitorStatus(status));
      windowCatalogModel.subscribe(model => model.catalog, () =>
        requestAnimationFrame(refreshVisibleKnowledgeWindows));

      // SPEC-3064 Phase 3 (E6c): the Board & Logs window surface (board/log
      // state maps, Work-id tracking for the Board Work filter, board chat
      // + logs rendering, both window mounts, and the board_* / log_*
      // receive bodies) moved to /board-logs-surface.js. app.js keeps the
      // receive() case arms, the frontendUnits registry entries, the
      // renderAppState / active_work_projection sync call sites, and the
      // window-cleanup call sites, wired through this factory.
      const {
        boardStateMap,
        logStateMap,
        ensureBoardState,
        ensureLogState,
        requestBoard,
        resyncBoardLogs,
        requestOlderBoardEntries,
        requestLogs,
        renderBoard,
        renderLogs,
        submitBoardEntry,
        focusBoardEntry,
        focusBoardWork,
        handleBoardHookEvent,
        appendLiveLogEntry,
        jumpToUnreadLogs,
        cacheActiveWorkProjectionWorkspaceIds,
        deriveCurrentProjectWorkspaceIds,
        syncCurrentProjectWorkspaceIds,
        refreshBoardCurrentWorkspaceId,
        refreshBoardWorks,
        mountBoardWindow,
        mountLogsWindow,
        applyBoardLogsReceiveEvent,
        applyProjectBoardConfigEventToBoard,
      } = createBoardLogsSurface({
        send,
        onOpenOriginAgent: (sessionId) => {
          const target = (activeWorkspace().windows || []).find(data => data.session_id === sessionId);
          if (target) frameWindow(target.id);
          else {
            openSurface("works");
            worksSurface.showList();
          }
        },
        createNode,
        windowMap,
        focusWindowLocally,
        // SPEC #3206 — board-mention notices render through the shared alerts
        // stack and are recorded into the notification center history
        // (FR-011). Both bindings are created below; the arrow defers to them.
        pushAlertToast: (notice) => {
          const id = notificationCenter.record({ kind: "board-mention", category: "info", target: { type: "surface", surface: "board" }, ...notice });
          showNoticeCard({ ...notice, onActivate: () => notificationCenter.activate(id) });
        },
        sendWindowFocus: (id) => socketTransport.send({ kind: "focus_window", id }),
        focusOrSpawnPreset,
        activeWorkspace,
        activeProjectTab,
        getActiveWorkProjection: () => activeWorkProjection,
        projectWindowContextById,
        boardAvatars: () => {
          const members = rosterModel.read().members;
          return {
            version: members.map(({ name, avatar }) => `${name}:${avatar?.preset_id || avatar?.image?.length || ""}`).join("|"),
            find: entry => {
              const name = String(entry.origin_agent_name || "").trim();
              const member = members.find(item => item.assignment?.session_id && item.assignment.session_id === entry.origin_session_id)
                || (name && members.find(item => item.name === name));
              return member ? agentAvatar(member) : null;
            },
          };
        },
        askProjectManager: text => {
          keepHomeQuote(window, { project: activeProjectKey(), text });
          window.location.assign(`${HUB_URL_PATH}?${new URLSearchParams({ project: activeProjectKey() })}`);
        },
        openIssue: number => runIssueWindowHeaderAction("open-issue", { linked_issue_number: number }),
        copyText: text => writeClipboardText(text),
      });

      function openIssueLaunchWizard(windowId, issueNumber) {
        send({
          kind: "open_issue_launch_wizard",
          id: windowId,
          issue_number: issueNumber,
        });
      }

      function sendWizardAction(action, { queueIfDisconnected = true } = {}) {
        const message = {
          kind: "launch_wizard_action",
          action,
        };
        if (queueIfDisconnected) {
          return send(message);
        }
        const activeSocket = socket;
        if (!activeSocket || activeSocket.readyState !== WebSocket.OPEN
          || socketProjectKey !== activeProjectKey()) {
          return "unavailable";
        }
        try {
          activeSocket.send(JSON.stringify(message));
          return "sent";
        } catch {
          return "unavailable";
        }
      }

      // SPEC-2359 US-80: debounced Start Work duplicate-work advisory query.
      function requestWorkAdvisory({ id, query, request_id }) {
        send({
          kind: "request_work_advisory",
          id,
          query,
          request_id,
        });
      }

      function createNode(tagName, className, textContent) {
        const node = document.createElement(tagName);
        if (className) {
          node.className = className;
        }
        if (textContent !== undefined) {
          node.textContent = textContent;
        }
        return node;
      }

      // SPEC-2356 Anshin Addendum (FR-040), now on the shared alerts stack
      // (SPEC #3206): in-app attention toast that surfaces even while the
      // operator is present. Activation selects the window in its surface.
      // ERROR is sticky so a failure is never missed; quieter
      // flavors auto-hide. Deduped per window so a window never doubles up.
      function showAttentionToast(notice) {
        const flavor = notice.flavor || "needs_input";
        const level = flavor === "error" ? "error" : flavor === "done" ? "done" : "warn";
        const timeoutMs = flavor === "error" ? 0 : flavor === "done" ? 8_000 : 14_000;
        const category = flavor === "needs_input" ? "decision" : flavor === "done" ? "report" : "info";
        const windowData = workspaceWindowById(notice.windowId);
        const issueNumber = windowData?.linked_issue_number;
        const alert = {
          id: notice.id,
          level,
          title: notice.title || "Agent attention",
          message: notice.body || "",
          dismissible: true,
          timeoutMs,
          onActivate: () => frameWindow(notice.windowId),
          condition: true,
          issueNumber,
          target: { type: "window", id: notice.windowId, issueNumber },
        };
        // FR-011: recorded regardless of the toast; the history row keeps the
        // jump-to (Sc 7) and survives the window's toast being dismissed.
        const id = flavor === "error"
          ? notificationCenter.recordSurfaceNotice({ key: notice.id, category, ...alert })
          : notificationCenter.record({ kind: "attention", category, ...alert });
        const member = windowData?.session_id && rosterModel.read().members.find(member => member.assignment?.session_id === windowData.session_id);
        showNoticeCard({ ...alert, source: noticeSource(issueNumber), onActivate: () => notificationCenter.activate(id),
          agent: member ? { name: member.name, ...agentAvatar(member) } : null });
        if (category === "decision") notificationSettings.decisionArrived();
      }

      // The corner card of a notice the history has. The Notifications screen
      // already shows it, so no card covers the list there.
      function showNoticeCard(card) {
        if (!notificationCenter.isOpen()) alertsToasts.push(card);
      }

      function noticeSource(issueNumber) {
        return [projectNoticeName(activeProjectTab()), issueNumber && `#${issueNumber}`].filter(Boolean).join(" ");
      }

      // notification-toast-center FR-027: an Issues notice that waits for an
      // answer or reports finished work also shows in the corner. A failure
      // that waits for an answer stays until it is handled.
      function announceMonitorNotice(id, { level, category, title, genericTitle, message, issueNumber }) {
        if (category === "decision") notificationSettings.decisionArrived();
        if (id == null || !["decision", "report"].includes(category)) return;
        showNoticeCard({
          id: `notice-${id}`, level, title: genericTitle ? message : title, message: genericTitle ? null : message,
          source: noticeSource(issueNumber), dismissible: true,
          timeoutMs: category === "report" ? 8_000 : level === "error" ? 0 : 14_000,
          onActivate: () => notificationCenter.activate(id),
        });
      }

      // notification-toast-center FR-026: what a notification row opens. A
      // window that is gone falls back to its issue.
      function openNotificationTarget(target) {
        if (target.type === "window" && workspaceWindowById(target.id)) frameWindow(target.id);
        else if (target.type === "surface") openSurface(target.surface);
        else if (target.number || target.issueNumber) {
          runIssueWindowHeaderAction("open-issue", { linked_issue_number: target.number || target.issueNumber });
        }
      }

      const continueWorkOutcomeModel = createUiStateStore(null);
      continueWorkOutcomeModel.subscribe(outcome => outcome, outcome => {
        if (outcome) handleContinueWorkOutcome(outcome);
      });

      function handleContinueWorkOutcome(event) {
        const exact = continueWorkDispatcher.handleOutcome(event);
        if (!exact) {
          return;
        }
        const notice = continueWorkOutcomeNotice(exact);
        if (notice) {
          alertsToasts.push({
            id: `continue-work-${exact.operation_id}`,
            ...notice,
            dismissible: true,
            timeoutMs: notice.level === "error" ? 0 : 10_000,
          });
        }
        if (isStrongContinueWorkSuccess(exact)) {
          scheduleKnowledgeRelatedWorkRefresh(true);
        }
      }

      // SPEC-2359 US-42 — Workspace Resume Picker controller. The
      // Workspace Overview Resume button asks the backend to list
      // resumable agents; the response opens this modal so the user can
      // pick which previously-assigned agent to restart in-place
      // (without going through the Launch Wizard).
      const workspaceResumePicker = createWorkspaceResumePickerController({
        modalEl: document.getElementById("workspace-resume-picker-modal"),
        dialogEl: document.querySelector("#workspace-resume-picker-modal .modal-shell"),
        send,
        launchPending,
      });

      const workspaceResumeModel = createUiStateStore(null);
      workspaceResumeModel.subscribe(event => event, event => {
        if (!event) return;
        if (event.kind === "workspace_resumable_agents") workspaceResumePicker.handleAgentsList(event);
        else handleWorkspaceResumeAgentOutcome(event);
      });

      function handleWorkspaceResumeAgentOutcome(event) {
        switch (event.kind) {
          case "workspace_resume_agent_error":
            workspaceResumePicker.handleError(event);
            {
              const settled = launchPending.settleAck(event);
              if (settled) {
                alertsToasts.push({
                  id: `workspace-resume-error-${event.operation_id || Date.now()}`,
                  level: "error",
                  title: "Resume failed",
                  message: event?.message || "Failed to resume the selected session.",
                  dismissible: true,
                  timeoutMs: 0,
                });
                scheduleKnowledgeRelatedWorkRefresh(true);
              }
            }
            break;
          // Backend accepted the request: settle pending UI and dismiss the picker.
          case "workspace_resume_agent_started":
            workspaceResumePicker.handleStarted(event);
            launchPending.settleAck(event);
            scheduleKnowledgeRelatedWorkRefresh(true);
            break;
        }
      }

      // SPEC-3064 Phase 3 (E6b): the Branches window & cleanup surface
      // (branch list state map, branch rows/list rendering, cleanup modal
      // flow, Workspace Overview cleanup entry, Branches window mount, and
      // the branch_cleanup_* / branch_error receive bodies) moved to
      // /branches-cleanup-surface.js. app.js keeps the receive() case arms,
      // the frontendUnits registry entries, the connection-loss sweep, and
      // the window-cleanup call sites, wired through this factory.
      const {
        branchListStateMap,
        ensureBranchListState,
        requestBranches,
        resyncBranches,
        renderBranches,
        syncBranchSelectionState,
        openBranchCleanupModal,
        closeBranchCleanupModal,
        renderBranchCleanupModal,
        updateBranchCleanupProgress,
        failRunningBranchCleanup,
        markRunningBranchCleanupConnectionInterrupted,
        syncRunningBranchCleanups,
        failLoadingBranchesOnConnectionLoss,
        openWorkspaceCleanup,
        openCheckedCleanup,
        mountBranchesWindow,
        clearBranchCleanupForWindow,
        applyBranchCleanupReceiveEvent,
      } = createBranchesCleanupSurface({
        send,
        windowMap,
        focusWindowLocally,
        sendWindowFocus: (id) => socketTransport.send({ kind: "focus_window", id }),
        branchCleanupModal,
        branchCleanupDialog,
        launchPending,
        getActiveWorkProjection: () => activeWorkProjection,
        renderWorkspaceWindows: () => workspaceOverviewSurface.renderWindows(),
      });

      const workspaceOverviewSurface = createIssueOtherSurface({
        onChanged: (windowId) => renderKnowledgeBridge(windowId),
        activeWorkspace,
        agentStatusLabel,
        appendMeta,
        createWorkspacePrMeta,
        createNode,
        getActiveWorkProjection: () => activeWorkProjection,
        openWorkspaceCleanup,
        send,
        windowMap,
        workspaceWindowById,
        focusBoardEntry,
        launchPending,
        continueWork: (workId) =>
          continueWorkDispatcher.dispatch(workId),
        branchesFileTreeSurface: {
          ensureBranchListState: (...a) => ensureBranchListState(...a),
          requestBranches: (...a) => requestBranches(...a),
          renderBranches: (...a) => renderBranches(...a),
          openBranchCleanupModal: (...a) => openBranchCleanupModal(...a),
        },
      });
      // SPEC-3064 Phase 3 (E5): the Launch Wizard surface (wizard state,
      // interaction guard, field builders, state transitions,
      // renderLaunchWizard, chrome listeners, Esc-close path) moved to
      // /launch-wizard-surface.js. app.js keeps openIssueLaunchWizard /
      // sendWizardAction (transport helpers), the receive() case arms, and
      // the frontendUnits registry entries, wired through this factory.
      const {
        visibilityModel: launchWizardVisibilityModel,
        syncWizardDraftState,
        flushWizardBranchDraft,
        renderLaunchWizard,
        openLaunchAgentPendingWizard,
        applyLaunchWizardStateEvent,
        applyLaunchWizardOpenErrorEvent,
        applyWorkAdvisoryResultEvent,
        resyncWorkAdvisory,
        handleLaunchWizardTransportChange,
        handleWizardEscapeKeydown,
        installWizardChrome,
      } = createLaunchWizardSurface({
        createNode,
        sendWizardAction,
        requestWorkAdvisory,
      });

      const launchWizardStateModel = createUiStateStore(null);
      launchWizardStateModel.subscribe(state => state, state => {
        if (state) applyLaunchWizardStateEvent(state);
      });

      const launchWizardOpenErrorModel = createUiStateStore(null);
      launchWizardOpenErrorModel.subscribe(error => error, error => {
        if (error) applyLaunchWizardOpenErrorEvent(error);
      });

      function projectAutonomyControl(options) {
        return createProjectAutonomyControl({ ...options, document,
          onForceStopResult: message => {
            const id = "force-stop-not-sent";
            if (message) alertsToasts.push({ id, level: "error", title: "Force stop", message, dismissible: true, timeoutMs: 0 });
            else alertsToasts.dismiss(id);
          },
        });
      }

      // The controller is created before Settings so pm_status may hydrate its
      // shared snapshot before the first Settings window is mounted.
      const { applyStatus: applyPmSettingsReceiveEvent, ...pmSettingsPanel } = createPmSettingsPanel({
        document, send, projectKey: routeProjectKey,
        createProjectAutonomyControl: projectAutonomyControl,
        projectName: () => {
          const project = (appState?.tabs || []).find(tab => tab.project_key === routeProjectKey);
          return project?.name || project?.title || project?.project_root?.split(/[\\/]/).pop() || "";
        },
        onOpenAgents: memberId => { openAgents("ledger"); agentsSurface?.openPmSettings(memberId); },
        onRender: () => agentsSurface?.syncPreview(),
        onOpenMember: memberId => { openSurface("agents"); agentsSurface.selectMember(memberId); },
        onNavigateProject: projectKey => window.location.assign(projectUrlPath(projectKey)),
        confirm: (message) => window.confirm(message),
      });
      pmSettingsPanel.bindEntryPoints({ document });

      const pmRestartRejection = createUiStateStore(null);
      pmRestartRejection.subscribe(event => event, event => pmSettingsPanel.applyRestartRejected(event));
      const pmRepairModel = createUiStateStore(null);
      pmRepairModel.subscribe(event => event, event => pmSettingsPanel.applyRepair(event));

      // SPEC #3206 — notification center: bell (shared header) + unread badge
      // + the Notifications screen, one more hosted surface (v4). It is a pure
      // sink; firing/dedup/gating stay in the controllers.
      const ISSUES_SCREEN = Object.freeze({ type: "surface", surface: "issues" });
      const SETTINGS_SCREEN = Object.freeze({ type: "surface", surface: "settings" });
      const notificationSurfaceArea = document.querySelector(".surface-area");
      let surfaceBeforeNotifications = null;
      let focusBeforeNotifications = null;
      const notificationCenter = createNotificationCenter({
        storage: routeProjectKey ? createNotificationStorage({ window, projectKey: routeProjectKey }) : null,
        projectName: () => projectNoticeName(activeProjectTab()),
        openTarget: openNotificationTarget,
        onSettled: (id, toastId) => { alertsToasts.dismiss(`notice-${id}`); alertsToasts.dismiss(toastId); },
        show: () => {
          surfaceBeforeNotifications = splitSurfaces?.activeSurface() ?? null;
          focusBeforeNotifications = document.activeElement;
          openSurface("notifications");
        },
        hide: () => {
          splitSurfaces.focusSurface("notifications");
          const pm = surfaceBeforeNotifications === "pm" && (activeWorkspace().windows || []).find(data => data.is_pm);
          if (pm) frameWindow(pm.id);
          else openSurface(surfaceBeforeNotifications && surfaceBeforeNotifications !== "pm" ? surfaceBeforeNotifications : "issues");
          focusBeforeNotifications?.focus({ preventScroll: true });
        },
      });
      notificationCenter.mount(notificationSurfaceArea);
      const notificationSettings = createNotificationSettings({ window, send, onPermissionChange: () => projectPageMetadata.reportAttention() });
      notificationSettings.mount(notificationCenter.footer(), { compact: true });
      notificationSettings.mountOffer(notificationSurfaceArea, notificationSurfaceArea.firstChild);
      notificationCenter.onOpenChange(open => {
        if (!open) return;
        notificationSettings.refresh();
        for (const row of notificationCenter.read().rows) {
          alertsToasts.dismiss(`notice-${row.id}`);
          alertsToasts.dismiss(row.toastId);
        }
      });
      const nativeNotificationPermissionModel = createUiStateStore(null);
      nativeNotificationPermissionModel.subscribe(state => state, state => {
        if (state) notificationSettings.applyNativePermission(state);
      });
      const notificationSettingsReplyModel = createUiStateStore(null);
      notificationSettingsReplyModel.subscribe(reply => reply, reply => {
        if (reply) notificationSettings.applySettings(reply);
      });
      // Issue #7248: a settled apply result arrives again with every Settings
      // refresh and header check; record each recorded failure once.
      const recordedUpdateResultKeys = new Set();
      function recordUpdateFailureNotice(notice) {
        if (!notice || recordedUpdateResultKeys.has(notice.key)) return;
        recordedUpdateResultKeys.add(notice.key);
        notificationCenter.recordError({ category: "info", condition: true, target: SETTINGS_SCREEN, ...notice });
      }
      const updateApplyResultModel = createUiStateStore(null);
      updateApplyResultModel.subscribe(result => result, result => {
        recordUpdateFailureNotice(updateApplyResultNotice(result));
      });
      // Issue #7248 AC-1: the CTA modal opens only for the flow it is
      // showing; every failure, in any CTA status, is recorded in the
      // notification center and Settings status.
      const updateApplyFailureModel = createUiStateStore(null);
      updateApplyFailureModel.subscribe(failure => failure, failure => {
        if (!failure) return;
        notificationCenter.recordError({ category: "info", target: SETTINGS_SCREEN, ...updateApplyFailureNotice(failure) });
        applyUpdateApplyFailure(failure);
      });
      // Issue #7740: the bell is the shared header's Notifications entry.
      const syncNotificationBell = () => appChrome.setNotifications({
        count: notificationCenter.unreadCount(),
        decisions: notificationCenter.unreadDecisions(),
        hasError: notificationCenter.unreadHasError(),
        open: notificationCenter.isOpen(),
      });
      notificationCenter.onUnreadChange(syncNotificationBell);
      notificationCenter.onOpenChange(syncNotificationBell);
      // The kept history is there from the start.
      syncNotificationBell();

      // SPEC #3206 — one shared bottom-right `alerts` stack for the transient
      // notifications that used to be three hand-offset systems (agent
      // completion / attention / board mention). The pure controllers still
      // own firing/dedup/gating; these only render. CSS lives in app.css
      // (.toast-alerts*), so no styleText is injected here.
      const alertsToasts = createToastStack({
        document,
        className: "toast-alerts",
        ariaRole: "status",
        ariaLive: "polite",
        ariaLabel: "Agent notifications",
        newestOnTop: true,
        animateDismiss: true,
        // The oldest card leaves first; the history keeps every notice.
        maxRetained: 5,
        levels: ["neutral", "info", "warn", "error", "done"],
        defaultLevel: "neutral",
      });
      const operatorNoticeStack = document.getElementById("operator-notice-stack");
      alertsToasts.mount(operatorNoticeStack || document.body);

      const agentKanbanSurface = createAgentKanbanSurface({
        activeWorkspace,
        onUndockAgent: requestWindowFrame,
        createTerminalRuntime: (id, terminalRoot) =>
          createTerminalRuntime(id, terminalRoot),
        send,
        windowDisplayTitle,
        windowRoleBadgeLabel,
        onLaunchAgent: ({ boardId, laneId }) => {
          const knownAgentWindowIds = new Set(
            (activeWorkspace().windows || [])
              .filter((windowData) => isAgentWindowPreset(windowData.preset))
              .map((windowData) => windowData.id),
          );
          agentKanbanPendingPlacement.begin({
            boardId,
            laneId,
            knownAgentWindowIds,
          });
          openLaunchAgentPendingWizard();
          send({
            kind: "open_agent_kanban_launch_wizard",
            board_id: boardId,
            lane_id: laneId,
          });
        },
      });

      // SPEC-3064 Phase 3 (E7): the project & workspace shell chrome surface
      // (project tabs + close-tab confirm modal + tab cues, Recent Projects,
      // Open Project split-button menu, picker/onboarding renderers, action
      // open/clone project and migration modal glue,
      // clone_* / migration_* receive bodies, and the
      // project-shell chrome listeners) moved to /project-shell-surface.js.
      // app.js keeps renderAppState (the central render orchestrator), the
      // receive() case arms, the frontendUnits registry entries, and the
      // global Esc handler ordering, wired through this factory.
      const {
        sendOpenProjectDialog,
        closeCloneProjectModal,
        resyncCloneProjectSearch,
        renderRecentProjects,
        renderProjectPicker,
        renderProjectOnboarding,
        applyCloneProjectReceiveEvent,
        applyPickerReceiveEvent,
        applyProjectOpenReceiveEvent,
        clearPickerPending,
        applyMigrationReceiveEvent,
        handleMigrationModalEscape,
        installProjectShellChrome,
        dispose: disposeProjectShellSurface,
      } = createProjectShellSurface({
        send,
        createNode,
        // appState / projectError are reassigned in app.js, so the surface
        // reads them through accessors.
        getAppState: () => appState,
        getProjectError: () => projectError,
        activeProjectTab,
        appendRenderKeyPart,

        cloneProjectModal,
        cloneProjectDialog,
        migrationModal,
        migrationDialog,
        isModalOpen: () =>
          wizardModal.classList.contains("open") ||
          branchCleanupModal?.classList.contains("open"),
      });

      // SPEC #3885 FR-011 / AC-11: a Windowized agent is an Issue window — Issue
      // header above an interactive terminal — not a bare terminal. FR-013 keeps a
      // session with no Issue behind it exactly as it was.
      function issueWindowHeaderModelFor(windowData) {
        if (presetSurface(windowData?.preset) !== "terminal") return null;
        const issueNumber = Number(windowData?.linked_issue_number);
        if (!Number.isFinite(issueNumber)) return null;
        const context = issueContextForNumber(issueNumber) || {};
        return issueWindowHeaderModel({ windowData, ...context });
      }

      function runIssueWindowHeaderAction(action, windowData) {
        const issueNumber = Number(windowData?.linked_issue_number);
        if (action === "open-issue" && Number.isFinite(issueNumber)) {
          const preset = "issue";
          const windowId = focusOrSpawnPreset(preset);
          const knowledgeKind = knowledgeKindForPreset(preset);
          if (windowId) {
            requestKnowledgeDetail(windowId, knowledgeKind, issueNumber);
            return;
          }
          pendingIndexOpenTargetsByPreset.set("issue", { knowledgeKind, number: issueNumber });
        }
      }

      function syncIssueWindowHeader(windowData, element) {
        const body = element.querySelector(".window-body");
        if (!body) return;
        const model = issueWindowHeaderModelFor(windowData);
        // SPEC #3885 FR-015: the titlebar's Issue controls appear on exactly the
        // windows that carry the header, so they follow placement changes
        // (Windowize / return to list) and not just runtime status events.
        const openIssueButton = element.querySelector("[data-action='open-issue']");
        if (openIssueButton) openIssueButton.hidden = !model;
        const existing = body.querySelector(".issue-window-header");
        // The terminal fills the body absolutely; the class tells the stylesheet to
        // leave the header's band free rather than letting the two overlap.
        element.classList.toggle("has-issue-header", Boolean(model));
        if (!model) {
          existing?.remove();
          return;
        }
        const header = renderIssueWindowHeader(document, model, (action) =>
          runIssueWindowHeaderAction(action, windowData),
        );
        if (existing) {
          existing.replaceWith(header);
        } else {
          body.insertBefore(header, body.firstChild);
        }
      }

      function issueWindowHeaderRenderKey(windowData) {
        const model = issueWindowHeaderModelFor(windowData);
        if (!model) return "";
        const parts = [];
        appendRenderKeyPart(parts, "issue");
        appendRenderKeyPart(parts, model.issueNumber);
        appendRenderKeyPart(parts, "title");
        appendRenderKeyPart(parts, model.title);
        appendRenderKeyPart(parts, "badge");
        appendRenderKeyPart(parts, model.primary.key);
        appendRenderKeyPart(parts, model.primary.label);
        for (const item of model.secondary) {
          appendRenderKeyPart(parts, "secondary");
          appendRenderKeyPart(parts, `${item.key}:${item.label}`);
        }
        return parts.join("");
      }

      const { requestPmReports, readPmWindowState, bindPmWindowState, applyPmWindowReceiveEvent, removePmWindowState, subscribePmWindowState } = createPmWindowModel();
      subscribePmWindowState(state => state.resyncRequest, recovery => {
        if (!recovery) return;
        const request = requestPmReports(recovery.windowId);
        if (request) send(request);
      });
      const renderedTerminalPackets = new Map();
      subscribePmWindowState(state => state.windows[state.changedWindowId], state => {
        if (!state) return;
        const packet = state.terminal;
        if (packet && renderedTerminalPackets.get(state.windowId) !== packet) {
          if (packet.kind === "terminal_snapshot") frontendUnits.terminalHost.replaceTerminalSnapshot(state.windowId, packet.dataBase64);
          else frontendUnits.terminalHost.writeOutput(state.windowId, packet.dataBase64);
          renderedTerminalPackets.set(state.windowId, packet);
        }
      });
      subscribePmWindowState(state => state.windows[pmWindowId]?.current?.facts?.review_attention, items => {
        if (pmWindowId) applyPmReviewAttention(pmWindowId, items);
      });

      function requestVisiblePmReports(resync = false, onlyWindowId = null) {
        if (document.hidden || !socket || socket.readyState !== WebSocket.OPEN || socketProjectKey !== activeProjectKey()) return;
        for (const windowData of activeWorkspace()?.windows || []) {
          if (!windowData.is_pm || (onlyWindowId !== null && windowData.id !== onlyWindowId)) continue;
          const request = requestPmReports(windowData.id, resync);
          if (request) send(request);
        }
      }
      window.setInterval(requestVisiblePmReports, 5000);

      function mountWindowBody(windowData, element) {
        const body = element.querySelector(".window-body");
        const surface = presetSurface(windowData.preset);
        if (surface !== "agent-kanban") {
          agentKanbanSurface.dispose(body);
          body.innerHTML = "";
        }
        deferredTerminalSessions.delete(windowData.id);
        element.classList.remove(
          "surface-terminal",
          "surface-agent-kanban",
          "surface-branches",
          "surface-board",
          "surface-logs",
          "surface-knowledge",
          "surface-settings",
          "surface-index",
          "surface-work",
          "surface-profile",
          "surface-mock",
        );
        element.classList.add(`surface-${surface}`);

        if (surface === "agent-kanban") {
          agentKanbanSurface.mount(body, windowData);
          return;
        }

        if (surface === "terminal") {
          body.innerHTML = `
            <div class="terminal-root"></div>
            <div class="terminal-overlay"></div>
          `;
          const terminalRoot = body.querySelector(".terminal-root");
          const overlay = body.querySelector(".terminal-overlay");
          const spinner = document.createElement("div");
          spinner.className = "overlay-spinner";
          spinner.textContent = "⣾";
          const message = document.createElement("div");
          message.className = "overlay-message";
          message.textContent = "Launching...";
          const copyButton = document.createElement("button");
          copyButton.type = "button";
          copyButton.className = "overlay-copy-button";
          copyButton.textContent = "Copy";
          copyButton.addEventListener("click", (event) => {
            event.preventDefault();
            event.stopPropagation();
            void copyTerminalOverlayMessage(windowData.id);
          });
          // Overlay interaction focuses the same live terminal.
          overlay.addEventListener("mousedown", () => {
            focusWindowRemotely(windowData.id);
          });
          overlay.appendChild(spinner);
          overlay.appendChild(message);
          overlay.appendChild(copyButton);
          updateTerminalOverlayCopyState(overlay);
          terminalRoot.addEventListener("mousedown", () => {
            focusWindowRemotely(windowData.id);
          });
          terminalRoot.addEventListener("click", () => {
            const runtime = terminalMap.get(windowData.id);
            runtime?.terminal.focus();
          });
          // SPEC-3671 FR-004: a contained window's terminal belongs to the
          // surface that hosts it (Agent Kanban card / Issue preview pane), not to
          // this inactive surface body. Mounting it here would steal the live terminal
          // away from the visible host.
          if (!isContainedPlacement(windowData)) {
            if (splitSurfaces?.containsWindow(windowData.id)) {
              mountWindowTerminal(windowData, terminalRoot);
            } else {
              deferredTerminalSessions.set(windowData.id, windowData.session_id);
            }
          }
          // SPEC #3885 FR-011: an Issue-bound agent gets its Issue header above the
          // terminal it already owns; the terminal itself stays interactive.
          syncIssueWindowHeader(windowData, element);
          return;
        }

        if (surface === "branches") {
          // SPEC-3064 Phase 3 (E6b): the Branches window mount moved to
          // the branches cleanup surface.
          mountBranchesWindow(windowData, body);
          return;
        }

        if (surface === "profile") {
          // SPEC-3064 Phase 3 (E6e): the Profile window mount moved to the
          // profile window surface.
          mountProfileWindow(windowData, body);
          return;
        }

        if (surface === "board") {
          // SPEC-3064 Phase 3 (E6c): the Board window mount moved to the
          // board & logs surface.
          mountBoardWindow(windowData, body);
          return;
        }

        if (surface === "logs") {
          // SPEC-3064 Phase 3 (E6c): the Logs window mount moved to the
          // board & logs surface.
          mountLogsWindow(windowData, body);
          return;
        }

        if (surface === "index") {
          mountProjectIndexSurface(body, windowData);
          return;
        }

        if (surface === "knowledge") {
          // SPEC-3064 Phase 3 (E6d): the Knowledge window mount moved to
          // the knowledge kanban surface.
          mountKnowledgeWindow(windowData, body);
          if (knowledgeKindForPreset(windowData.preset) === "issue") {
            send({ kind: "request_remote_start_work_branches", id: windowData.id });
          }
          return;
        }

        if (windowData.preset === "settings") {
          frontendUnits.knowledgeSettingsSurface.renderSettingsWindow(
            body,
            windowData,
          );
          return;
        }

        const mock = mockContentForPreset(windowData.preset);
        body.innerHTML = `
          <div class="mock-root">
            <div class="mock-toolbar">
              <div class="mock-heading">${mock.heading}</div>
              <span class="mock-chip">${windowData.title}</span>
            </div>
            <div class="mock-scroll"></div>
          </div>
        `;
        const scroll = body.querySelector(".mock-scroll");
        // Body interaction focuses the existing live terminal.
        body.addEventListener("mousedown", () => {
          focusWindowRemotely(windowData.id);
        });
        for (const [label, value] of mock.rows) {
          const section = document.createElement("div");
          section.className = "mock-section";
          section.innerHTML = `
            <div class="mock-label">${label}</div>
            <div class="mock-row">
              <span>${value}</span>
              <span class="mock-chip">ready</span>
            </div>
          `;
          scroll.appendChild(section);
        }
      }

      // SPEC-3064 Phase 3 (E4): the Settings windows surface (tabbed
      // Settings body, customAgentsModel / agentBackendsModel /
      // systemSettingsModel, Teams channel converters, add-from-preset
      // flow, autostart appliers, and the system-settings interaction
      // guard) moved to /settings-surface.js. app.js keeps the receive()
      // case arms, the frontendUnits registry entries, and the delegated
      // document-level <select> guard listeners, wired through this
      // factory.
      const projectEnvironmentSetsModel = createUiStateStore({});
      // The project tools reuse the same ledger, Settings and environment
      // routes as the header and the existing management links.
      const openToolSettings = target => document.dispatchEvent(
        new CustomEvent("settings:open", { detail: { target } }));
      const toolActions = {
        agents: () => openAgents("ledger"),
        tools: () => openToolSettings("supported-agents"),
        envs: () => openExecutionEnvironments(),
        hooks: () => openToolSettings("hooks"),
      };
      const mountToolNavigation = parent => createToolNavigation(parent, toolActions);

      const {
        applyHookDoctorEvent,
        applyGlobalUpdateSettings,
        applyUpdateApplyFailure,
        applyUpdateCheckLabel,
        applyMachineSettings,
        applySetupChecks,
        applyIssueSettingsStatus,
        applySettingsRepositoryLabels,
        applySettingsLabelsFailure,
        applyExecutionEnvironments,
        applyExecutionEnvironmentError,
        applyAgentBackendsReceiveEvent,
        systemSettingsInteractionGuard,
        applySystemSettingsEvent,
        applyAutostartStatus,
        applyAutostartError,
        applyCustomAgentsReceiveEvent,
        applySupportedAgentList,
        applySupportedAgentMaintenance,
        requestSupportedAgentRefresh,
        resyncHookDoctor,
        resyncSettings,
        renderSettingsWindow,
        disposeSettingsBody,
        renderSettingsAgentList,
        renderAgentBackendsPanel,
        renderAgentBackendsPanelInAllSettingsWindows,
        renderIndexPanelInAllSettingsWindows,
        requestFullIndexStatusRefresh,
        setSettingsStatus,
        supportedAgentsModel,
        customAgentsModel,
        systemSettingsModel,
      } = createSettingsSurface({
        mountToolNavigation,
        send,
        createNode,
        focusWindowLocally,
        activeProjectTab,
        focusOrSpawnPreset,
        renderUsagePanel,
        getIndexStatus,
        onOpenAgents: () => pmSettingsPanel.openAgents(),
        renderProjectEnvironments: renderProjectExecutionEnvironments,
        renderPmEnvironments: renderPmExecutionEnvironments,
        mountEnvironmentSets: mountProfileWindow,
        mountNotificationSettings: host => notificationSettings.mount(host),
        mountProjectAgents: host => {
          requestAgentRoster();
          return projectAgents.mount(host);
        },
        getThemeManager: () => window.__operatorShell?.themeManager,
        projectEnvironmentSetsModel,
        projectAutonomyPmModel,
        phoneConnection: createPhoneConnection({ window, project: () => activeProjectTab()?.project_key ?? null }),
        // Issue #8511: the project execution state lives with the project
        // stop/start control, not on Agents.
        createProjectAutonomyControl: options => {
          const control = projectAutonomyControl(options);
          const releaseExecution = mountProjectExecutionStatus(control.element, projectExecutionPolicy.model, { projectTitle: options.projectTitle });
          return { ...control, unmount() { releaseExecution(); control.unmount(); } };
        },
      });

      function ensureWindow(windowData) {
        let element = windowMap.get(windowData.id);
        if (!element) {
          element = document.createElement("div");
          element.className = "workspace-window";
          element.dataset.id = windowData.id;
          element.innerHTML = `
            <div class="titlebar">
              <button class="icon-button" data-action="pm-home" aria-label="Back to Home" title="Back to Home" hidden>⌂</button>
              <button class="icon-button" data-action="pm-agents" aria-label="Back to Agent roster" title="Back to Agent roster" hidden>←</button>
              <div class="title">
                <span class="title-text"></span>
                <span class="window-worktree-badge"></span>
                <span class="window-role-badge"></span>
                <span class="status-chip running">
                  <span class="status-dot"></span>
                  <span class="status-label">Running</span>
                </span>
              </div>
              <div class="window-actions">
                <button class="icon-button" data-action="restart" aria-label="Restart agent" title="Restart agent" hidden>↻</button>
                <button class="icon-button" data-action="open-issue" aria-label="Open Issue" title="Open Issue" hidden>⧉</button>
              </div>
            </div>
            <div class="window-body"></div>
          `;
          splitSurfaces.park(element);
          windowMap.set(windowData.id, element);

          const titlebar = element.querySelector(".titlebar");

          element.querySelector("[data-action='pm-home']").addEventListener("click", () => window.location.assign(HUB_URL_PATH));
          element.querySelector("[data-action='pm-agents']").addEventListener("click", () => openAgents("ledger"));
          const restartButton = element.querySelector("[data-action='restart']");
          const openIssueButton = element.querySelector("[data-action='open-issue']");

          // SPEC-2356 Anshin Addendum (FR-044): RESTART relaunches the same
          // preset in place. The agent-stop button that used to sit beside it
          // was removed by SPEC #3885 FR-015 (user ruling 2026-09-03): stopping
          // an agent is offered only from the Issue row's ⋯ menu, so the window
          // chrome cannot halt a run with one stray click. Visibility is driven
          // per render from the runtime state by the status-apply path.
          restartButton.addEventListener("click", (event) => {
            event.stopPropagation();
            const current = workspaceWindowById(windowData.id);
            if (current && !current.is_pm && current.preset !== "shell") {
              send({ kind: "restart_window", id: windowData.id });
            }
          });

          openIssueButton.addEventListener("click", (event) => {
            event.stopPropagation();
            runIssueWindowHeaderAction(
              "open-issue",
              workspaceWindowById(windowData.id) || windowData,
            );
          });

          titlebar.addEventListener("pointerdown", (event) => {
            if (!event.target.closest("button")) focusWindowRemotely(windowData.id);
          });
        }

        const surface = presetSurface(windowData.preset);
        if (!element.dataset.preset || element.dataset.preset !== windowData.preset) {
          element.dataset.preset = windowData.preset;
          mountWindowBody(windowData, element);
          if (surface === "agent-kanban") {
            renderedAgentKanbanBodyKeys.set(
              windowData.id,
              agentKanbanBodyRenderKey(windowData),
            );
          }
        } else if (surface === "agent-kanban") {
          const nextAgentKanbanBodyKey = agentKanbanBodyRenderKey(windowData);
          if (renderedAgentKanbanBodyKeys.get(windowData.id) !== nextAgentKanbanBodyKey) {
            mountWindowBody(windowData, element);
            renderedAgentKanbanBodyKeys.set(windowData.id, nextAgentKanbanBodyKey);
          }
        }
        if (windowData.is_pm && surface === "terminal") {
          bindPmWindowState(windowData.id, windowData.session_id);
          requestVisiblePmReports(false, windowData.id);
        }
        // SPEC-3671 FR-010: Windowize (and Agent Kanban undock) moves a window back
        // into Agents without changing its preset, so `mountWindowBody` does not
        // run again. Reclaim the live terminal into this window's own body.
        if (surface === "terminal" && !isContainedPlacement(windowData) && !worksHost
            && (!deferredTerminalSessions.has(windowData.id) || splitSurfaces?.containsWindow(windowData.id))) {
          const terminalRoot = element.querySelector(".window-body .terminal-root");
          if (
            terminalRoot &&
            terminalMap.get(windowData.id)?.terminalContainer !== terminalRoot &&
            deferredTerminalMounts.get(windowData.id) !== terminalRoot
          ) {
            mountWindowTerminal(windowData, terminalRoot);
          }
        }
        // SPEC #3885 FR-011: the Issue header follows the same live state the row's
        // badge does (agent status, Issue title, Work/PR context), so it is keyed
        // rather than remounted with the body.
        if (surface === "terminal") {
          const nextIssueWindowHeaderKey = issueWindowHeaderRenderKey(windowData);
          if (renderedIssueWindowHeaderKeys.get(windowData.id) !== nextIssueWindowHeaderKey) {
            renderedIssueWindowHeaderKeys.set(windowData.id, nextIssueWindowHeaderKey);
            syncIssueWindowHeader(windowData, element);
          }
        }
        // SPEC-3671 FR-007: keep the Issue preview pane in step with workspace
        // state. Re-render the bridge (not the whole body) so list state, scroll,
        // and the mounted terminal survive.
        if (surface === "knowledge") {
          const nextIssuePreviewBodyKey = issuePreviewBodyRenderKey(windowData);
          if (renderedIssuePreviewBodyKeys.get(windowData.id) !== nextIssuePreviewBodyKey) {
            renderedIssuePreviewBodyKeys.set(windowData.id, nextIssuePreviewBodyKey);
            renderKnowledgeBridge(windowData.id);
          }
        }

        element.querySelector("[data-action='pm-home']").hidden = !windowData.is_pm;
        element.querySelector("[data-action='pm-agents']").hidden = !windowData.is_pm;
        const nextWindowElementKey = windowElementRenderKey(windowData);
        if (renderedWindowElementKeys.get(windowData.id) === nextWindowElementKey) {
          return;
        }

        element.querySelector(".title-text").textContent = windowDisplayTitle(windowData);
        const titleText = element.querySelector(".title-text");
        titleText.title = windowTitleTooltip(windowData);
        applyWindowWorktreeData(element, windowData);
        renderWindowWorktreeBadge(
          element.querySelector(".window-worktree-badge"),
          windowData,
        );
        setWindowRoleBadge(element.querySelector(".window-role-badge"), windowData);
        // SPEC-3431 FR-020: the resident PM gets its own chrome (left accent
        // bar + filled role badge) so it never reads as just another agent.
        if (windowData.is_pm) {
          element.dataset.pm = "true";
        } else {
          delete element.dataset.pm;
        }
        if (windowData.agent_color) {
          element.dataset.agentColor = windowData.agent_color;
        } else {
          delete element.dataset.agentColor;
        }
        const status = windowRuntimeStateMap.has(windowData.id)
          ? windowRuntimeStateMap.get(windowData.id) : windowData.status;
        applyStatus(windowData.id, status, detailMap.get(windowData.id));
        renderedWindowElementKeys.set(windowData.id, nextWindowElementKey);
        if (presetSurface(windowData.preset) === "terminal") {
          scheduleTerminalFit(windowData.id, true);
        }
      }

      // Issue #8121: the first pane to show a deferred terminal window opens
      // its xterm. Output and snapshots received before that wait in the bounded
      // batcher and pendingSnapshotMap, as they do for a runtime not yet fitted.
      function mountShownTerminalRuntime(windowId) {
        if (!deferredTerminalSessions.has(windowId) || !splitSurfaces?.containsWindow(windowId)) return;
        const terminalRoot = windowMap.get(windowId)?.querySelector(".window-body .terminal-root");
        if (terminalRoot) frontendUnits.terminalHost.createRuntime(windowId, terminalRoot);
      }

      function renderWorkspace(workspace) {
        worksSurface?.prepareWorkspaceReconciliation(appState);
        let replacedSession = false;
        for (const [id, runtime] of terminalMap) {
          const incoming = currentNativeWindow(id);
          if (incoming && runtime.nativeIdentity?.session_id !== incoming.session_id) {
            replacedSession = disposeTerminalRuntime(id, runtime, runtime.terminalContainer) || replacedSession;
          }
        }
        // A deferred terminal holds the stream its unopened xterm would have.
        for (const incoming of deferredTerminalSessions.size ? workspace?.windows || [] : []) {
          const id = incoming.id;
          if (!deferredTerminalSessions.has(id)
              || deferredTerminalSessions.get(id) === incoming.session_id) continue;
          deferredTerminalSessions.set(id, incoming.session_id);
          pendingSnapshotMap.delete(id);
          terminalOutputBatcher.clear(id);
          renderedTerminalPackets.delete(id);
          removePmWindowState(id);
          replacedSession = true;
        }
        if (replacedSession) requestSocketSnapshots();
        const wasReconciling = reconcilingWindowCatalog;
        reconcilingWindowCatalog = true;
        let result;
        try {
          result = traceMeasure(
            UI_TRACE_EVENT.renderWorkspace,
            { windows: Array.isArray(workspace?.windows) ? workspace.windows.length : 0 },
            () => {
              const pendingAgentKanbanPlacement =
                agentKanbanPendingPlacement.consumePlacementMessage(
                  workspace?.windows || [],
                );
              if (pendingAgentKanbanPlacement) {
                send(pendingAgentKanbanPlacement);
              }

              // The key diff and commit live in workspaceRenderSync so an exception
              // mid-sync leaves the key uncommitted (the next workspace_state
              // retries instead of freezing), one poisoned window cannot block
              // the others, and the telemetry recompute always runs.
              let activeWindowIdSet = null;
              workspaceRenderSync.render({
                key: workspaceWindowsRenderKey(workspace),
                sync: (isolate) => {
                  activeWindowIdSet = workspaceWindowIdSet(workspace);
                  const visibility = classifyProjectWindowVisibility({
                    activeWindowIdSet,
                    allProjectWindowIdSet: allProjectWindowIdSet(),
                    mountedWindowIds: windowMap.keys(),
                  });
                  isolate("hide_window", visibility.hidden, (windowId) => {
                    const element = windowMap.get(windowId);
                    applyVisibilityTransition({
                      element,
                      shouldHide: true,
                      hasTerminal: terminalMap.has(windowId),
                      onReveal: () => activateTerminalOnReveal(windowId),
                    });
                  });
                  isolate("remove_window", visibility.removed, (windowId) => {
                    const element = windowMap.get(windowId);
                    if (!element) return;
                    const runtime = terminalMap.get(windowId);
                    const retainNative = runtime && worksSurface?.retainsNativeRoot(windowId, runtime.terminalContainer, appState);
                    if (runtime && !retainNative) disposeTerminalRuntime(windowId, runtime, runtime.terminalContainer);
                    if (!runtime) {
                      removePmWindowState(windowId);
                      renderedTerminalPackets.delete(windowId);
                      decoderMap.delete(windowId);
                      pendingSnapshotMap.delete(windowId);
                      terminalOutputBatcher.clear(windowId);
                    }
                    detailMap.delete(windowId);
                    deferredTerminalSessions.delete(windowId);
                    windowRuntimeStateMap.delete(windowId);
                    windowRuntimeStateSinceMap.delete(windowId);
                    renderedWindowElementKeys.delete(windowId);
                    renderedRuntimeStatusKeys.delete(windowId);
                    renderedAgentKanbanBodyKeys.delete(windowId);
                    renderedIssuePreviewBodyKeys.delete(windowId);
                    settingsNavigationModel.update(state => {
                      const next = { ...state };
                      delete next[windowId];
                      return next;
                    });
                    renderedIssueWindowHeaderKeys.delete(windowId);
                    disposeProfileWindow(windowId);
                    branchListStateMap.delete(windowId);
                    boardStateMap.get(windowId)?.toolbarIsland?.unmount();
                    boardStateMap.get(windowId)?.worksIsland?.unmount();
                    boardStateMap.get(windowId)?.timelineIsland?.unmount();
                    boardStateMap.get(windowId)?.composerIsland?.unmount();
                    boardStateMap.delete(windowId);
                    logStateMap.get(windowId)?.logsIsland?.unmount();
                    logStateMap.delete(windowId);
                    disposeIndexSearchWindow(windowId);
                    clearKnowledgeBridgeState(windowId);
                    workspaceOverviewSurface.deleteState(windowId);
                    clearBranchCleanupForWindow(windowId);

                    agentKanbanSurface.dispose(element.querySelector(".window-body"));
                    disposeSettingsBody(element.querySelector(".window-body"));
                    element.remove();
                    windowMap.delete(windowId);
                  });

                  // Detect project-window reveal transitions so the visible terminal
                  // gets fit + viewport refresh + focus on the same animation frame
                  // cycle. Without this, scrollback wheel input requires a manual
                  // OS-level resize before xterm picks up the new measurement. The
                  // transition logic lives in `terminal-viewport-reflow.js` so a
                  // behavior test (linkedom + element stub) can exercise the
                  // hidden-to-visible activation path directly.
                  isolate("ensure_window", workspace.windows, (windowData) => {
                    ensureWindow(windowData);
                    const element = windowMap.get(windowData.id);
                    if (!element) return;
                    applyVisibilityTransition({
                      element,
                      shouldHide: false,
                      hasTerminal: terminalMap.has(windowData.id),
                      onReveal: () => activateTerminalOnReveal(windowData.id),
                    });
                  });
                },
                // Refresh the rail window count when views are added or removed.
                recompute: recomputeOperatorTelemetry,
              });
              cleanupTextPreviews();
            },
          );
        } finally {
          reconcilingWindowCatalog = wasReconciling;
        }
        // Subscribers may mount runtimes: publish only after removal, creation
        // and focus have settled, never with the previous membership.
        publishWindowCatalog();
        resumeKnowledgeEventRefresh();
        return result;
      }

      const socketTransport = Object.freeze({
        send,
        setConnectionState,
        websocketUrl,
        handleOpen: handleSocketOpen,
        handleMessage: handleSocketMessage,
        handleClose: handleSocketClose,
        installEventHandlers: installSocketEventHandlers,
        connect: connectSocket,
      });

      const projectWorkspaceShell = Object.freeze({
        emptyWorkspace,
        activeProjectTab,
        activeWorkspace,
        workspaceWindowById,
        sendOpenProjectDialog,
        windowDisplayTitle,
        renderRecentProjects,
        renderProjectPicker,
        renderProjectOnboarding,
        renderAppState,
      });

      const { update: applyProjectAggregate, ...projectPageMetadata } = createProjectPageMetadata({ document, window, send });
      projectAgentSummaryModel = projectPageMetadata.summary;
      // SPEC #5016 AC-HS1: the Issues model and the Work projection feed
      // the one derived operator summary; the strip, the tab title and the Works
      // heading read only that summary.
      issueMonitorModel.subscribe(model => model.statusObserved ? model.status : null,
        status => pmSettingsPanel.applyMonitorStatus(status));
      pmSettingsPanel.subscribeProjectStatus(projectStatus => {
        projectPageMetadata.applyMonitor(issueMonitorModel.read(), projectStatus);
        pmLauncherModel.update(state => ({ ...state, paused: projectStatus.paused, projectStatus }));
        syncAppChromeProject();
      });
      // Count and attention updates can leave the operation status unchanged.
      issueMonitorModel.subscribe(model => model, model => projectPageMetadata.applyMonitor(model));
      activeWorkProjectionModel.subscribe(state => state?.projection?.attentionSummary?.summary ?? "",
        summary => projectPageMetadata.applyStuck(summary));
      subscribeIssueMonitorStatus(document, projectAgentSummaryModel);
      subscribeWorkAttentionSummary(document, projectAgentSummaryModel);
      projectAgentSummaryModel.subscribe(summary => summary, () => recomputeOperatorTelemetry());

      const agentCompletionNotifier = createAgentCompletionNotifier({
        window,
        onActivate: (notice) => {
          if (notice.window_id && workspaceWindowById(notice.window_id)) requestWindowFrame(notice.window_id);
        },
      });

      const projectOpenErrorModel = createUiStateStore(null);
      projectOpenErrorModel.subscribe(error => error, error => {
        if (!error) return;
        applyProjectOpenReceiveEvent(error);
        projectError = error.message;
        frontendUnits.projectWorkspaceShell.renderProjectPicker();
        frontendUnits.projectWorkspaceShell.renderProjectOnboarding(
          frontendUnits.projectWorkspaceShell.activeProjectTab(),
        );
      });

      const workAdvisoryResultModel = createUiStateStore(null);
      workAdvisoryResultModel.subscribe(event => event, event => {
        if (event) applyWorkAdvisoryResultEvent(event);
      });

      const projectNotificationModel = createUiStateStore(null);
      projectNotificationModel.subscribe(notice => notice, notice => {
        if (notice) agentCompletionNotifier.handleIntent(notice);
      });

      const terminalStatusModel = createUiStateStore(null);
      terminalStatusModel.subscribe(state => state, state => {
        if (!state) return;
        applyStatus(state.id, state.status, state.detail, state.kind, state.retryable);
        if (state.kind === "terminal_status") {
          startupMetrics.onTerminalStatus(state.id, state.status, terminalMap.get(state.id));
        }
      });

      const windowCommandErrorModel = createUiStateStore(null);
      windowCommandErrorModel.subscribe(event => event, event => {
        if (!event) return;
        // SPEC #7007 T-014: the backend message is internal wording. The
        // typed presentation (impact + next action) is the headline; the
        // original travels as history details.
        const presentation = windowCommandErrorPresentation(event);
        notificationCenter.recordError({ key: presentation.key, category: "info", title: presentation.title, message: presentation.message, details: presentation.details, id: presentation.key,
          target: { type: "window", id: event.id } });
        // A failure stays until it is read or dismissed (notification-toast-center FR-030).
        showNoticeCard({ id: presentation.key, level: "error", title: presentation.title, message: presentation.message, timeoutMs: 0 });
      });

      const launchProgressModel = createUiStateStore(null);
      launchProgressModel.subscribe(progress => progress, progress => {
        if (!progress) return;
        const element = windowMap.get(progress.id);
        const messageEl = element?.querySelector(".terminal-overlay .overlay-message");
        if (messageEl) {
          messageEl.textContent = progress.message;
          updateTerminalOverlayCopyState(messageEl.closest(".terminal-overlay"));
        }
      });

      const runtimeHookModel = createUiStateStore(null);
      runtimeHookModel.subscribe(state => state, state => {
        if (state) frontendUnits.boardSurface.handleRuntimeHookEvent(state);
      });

      const issueMonitorNotificationModel = createUiStateStore(null);
      issueMonitorNotificationModel.subscribe(event => event, event => {
        if (event?.level === "error" && event.message?.toLowerCase().includes("allowed labels")) {
          applySettingsLabelsFailure({ ...event, project_root: activeProjectTab()?.project_root });
        }
        if (!event) return;
        // Issue #3922: project pages only receive their own Issues notices; host notices stay unattributed.
        const project = event.host_notice ? null : activeProjectTab();
        const projectRoot = project?.project_root;
        const projectName = project ? projectNoticeName(project) : event.host_notice ? null : "";
        if (event.level === "error") {
          const diagnostic = monitorDiagnostic({ ...event, kind: event.notification_transition });
          if (diagnostic) {
            const transition = notificationForTransition({ source: "monitor", state: event.notification_transition, issueNumber: event.issue_number });
            const notice = { ...diagnostic, projectRoot, project: projectName, title: transition?.title || "Issues", issueNumber: event.issue_number,
              target: event.issue_number ? undefined : ISSUES_SCREEN, level: "error", transition: event.notification_transition };
            const id = diagnostic.stalled ? notificationCenter.recordSurfaceNotice({
              ...notice, category: event.notice_category, occurrence: true, originalMessage: event.message,
            }) : notificationCenter.recordError({ ...notice, category: event.notice_category });
            if (event.notice_category === "decision") announceMonitorNotice(id, { ...notice, category: event.notice_category });
          }
          return;
        }
        // Repeated launch attempts update one Issue notice until it is dismissed.
        if (event.level === "info" && !event.notification_transition
          && event.message === "Issues launch requested"
          && Number.isInteger(event.issue_number) && event.issue_number > 0) {
          notificationCenter.recordSurfaceNotice({
            projectRoot, project: projectName, issueNumber: event.issue_number, occurrence: true,
            key: `issue-monitor:launch-requested:${event.issue_number}`,
            level: event.level,
            category: event.notice_category,
            title: "Issues",
            genericTitle: true,
            message: event.message,
          });
          return;
        }
        const monitorNotice = notificationForTransition({
          source: "monitor",
          state: event?.notification_transition,
          issueNumber: event?.issue_number,
        });
        // SPEC #3206 v2 FR-011 / FR-012: every autonomous event is recorded
        // into the notification center history FIRST and independently of
        // any display path, so events that fire while no Issue window is
        // open (or while the operator is away) are never lost.
        // The optional typed transition changes wording on this one surface;
        // inbox snapshots never generate a second notification.
        const notice = {
          projectRoot,
          project: projectName,
          transition: event?.notification_transition,
          level: event?.level,
          category: event?.notice_category,
          title: monitorNotice?.title || "Issues",
          genericTitle: !monitorNotice,
          message: event?.message,
          issueNumber: event?.issue_number,
        };
        const id = notificationCenter.record({ kind: "issue-monitor", category: event?.notice_category, ...notice, identity: monitorNoticeIdentity(event?.message) });
        announceMonitorNotice(id, notice);
      });

      // SPEC-2356 Anshin Addendum (FR-040): the always-on, in-app counterpart.
      const agentAttentionToaster = createAgentAttentionToaster({
        showToast: showAttentionToast,
        dismissToast: (id) => {
          alertsToasts.dismiss(id);
          notificationCenter.removeNotice(id);
        },
      });

      const workspaceWindowManager = Object.freeze({
        focusWindowLocally,
        focusWindowRemotely,
        mountWindowBody,
        ensureWindow,
        renderWorkspace,
      });

      const terminalHost = Object.freeze({
        fit: fitTerminal,
        applyStatus,
        createRuntime: createTerminalRuntime,
        writeOutput,
        replaceTerminalSnapshot,
      });

      const launchWizardSurface = Object.freeze({
        openIssueLaunchWizard,
        sendAction: sendWizardAction,
        syncDraftState: syncWizardDraftState,
        flushBranchDraft: flushWizardBranchDraft,
        render: renderLaunchWizard,
      });

      const branchesFileTreeSurface = Object.freeze({
        ensureBranchListState,
        requestBranches,
        renderBranches,
        openBranchCleanupModal,
        closeBranchCleanupModal,
        renderBranchCleanupModal,
        updateBranchCleanupProgress,
      });

      const profileSurface = Object.freeze({
        ensureProfileState,
        requestProfile,
        renderProfile,
        createProfile,
        setActiveProfile,
        flushProfileSave,
        deleteProfile,
        updateProfileStatus,
        hasEditableFocus: profileHasEditableFocus,
        syncDraftFromSelection: syncProfileDraftFromSelection,
      });

      const boardSurface = Object.freeze({
        ensureBoardState,
        requestBoard,
        requestOlderBoardEntries,
        renderBoard,
        submitBoardEntry,
        focusBoardEntry,
        handleRuntimeHookEvent: handleBoardHookEvent,
      });

      const logsSurface = Object.freeze({
        ensureLogState,
        requestLogs,
        renderLogs,
        appendLiveEntry: appendLiveLogEntry,
        jumpToUnread: jumpToUnreadLogs,
      });

      const knowledgeSettingsSurface = Object.freeze({
        ensureKnowledgeBridgeState,
        requestKnowledgeBridge,
        scheduleKnowledgeSearch,
        requestKnowledgeDetail,
        knowledgeDetailRequestMatches,
        renderKnowledgeBridge,
        renderSettingsWindow,
        renderSettingsAgentList,
        renderAgentBackendsPanel,
        renderAgentBackendsPanelInAllSettingsWindows,
        setSettingsStatus,
        persistKanbanHideDone: writeKanbanHideDonePreference,
      });

      const frontendUnits = Object.freeze({
        socketTransport,
        projectWorkspaceShell,
        workspaceWindowManager,
        terminalHost,
        launchWizardSurface,
        branchesFileTreeSurface,
        profileSurface,
        boardSurface,
        logsSurface,
        agentKanbanSurface,
        pmSettingsPanel,
        knowledgeSettingsSurface,
      });

      function renderActiveWorkProjection(snapshot) {
        if (!snapshot) return;
        activeWorkProjection = snapshot.projection;
        cacheActiveWorkProjectionWorkspaceIds(activeWorkProjection);
        syncCurrentProjectWorkspaceIds(
          deriveCurrentProjectWorkspaceIds(activeWorkspace() || {}),
        );
        refreshBoardCurrentWorkspaceId();
        refreshBoardWorks();
        workspaceOverviewSurface.renderWindows();
        scheduleKnowledgeRelatedWorkRefresh();
        recomputeOperatorTelemetry();
      }
      activeWorkProjectionModel.subscribe(state => state, renderActiveWorkProjection);

      const remoteStartWorkBranchesModel = createUiStateStore(null);
      remoteStartWorkBranchesModel.subscribe(state => state, snapshot => {
        if (snapshot) workspaceOverviewSurface.applyRemoteStartWorkBranches(snapshot);
      });

      const branchEntriesViewModel = createUiStateStore(null);
      function renderBranchEntries(event) {
        if (!event) return;
        const windowId = event.id;
        const state = frontendUnits.branchesFileTreeSurface.ensureBranchListState(windowId);
        // Ingest only the store-owned snapshot. Stale loads must not redraw
        // branches or advance the Status Strip count.
        // FR-065/FR-067: inventory phases keep the last verified cleanup
        // badges instead of flashing "Safety unknown".
        const { applied } = applyBranchEntriesEvent(state, event);
        if (!applied) return;
        syncBranchSelectionState(state);
        frontendUnits.branchesFileTreeSurface.renderBranches(windowId);
        // Read the post-ingest state and retain the guarded Status Strip path.
        const branchesCount = Array.isArray(state.entries) ? state.entries.length : 0;
        applyOperatorTelemetryCounts({
          branches: branchesCount,
        });
      }
      branchEntriesViewModel.subscribe(state => state, renderBranchEntries);

      const hubCatalogModel = createUiStateStore(null);
      hubCatalogModel.subscribe(state => state, catalog => {
        if (!catalog) return;
        receiveHubState(catalog);
        updatePmLauncher(activeWorkspace());
      });

      const projectViewChallengeModel = createUiStateStore(null);
      projectViewChallengeModel.subscribe(value => value, challenge => {
        if (challenge?.project_key !== routeProjectKey) return;
        projectExecutionPolicy.bindGeneration(challenge.generation);
        projectViewReadiness.challenge(challenge);
      });

      const workspaceStateModel = createUiStateStore(null);
      workspaceStateModel.subscribe(state => state, snapshot => {
        if (!snapshot) return;
        projectError = "";
        frontendUnits.projectWorkspaceShell.renderAppState(snapshot.workspace, true);
        projectPageMetadata.setProjectName(activeProjectTab()?.title);
        syncAppChromeProject();
        // Keep launcher, pending navigation and startup ACKs in render order.
        updatePmLauncher(activeWorkspace());
        resolvePendingWindowFrames();
        projectViewReadiness.rendered();
        sendStartupAutoResumeReady();
        startupMetrics.onWorkspaceRendered();
        // Only the first workspace render of the page defers terminals.
        if (initialTerminalMounts === "pending" && deferredTerminalMounts.size === 0) initialTerminalMounts = "done";
      });

      function receive(event) {
        if (routeProjectMissing) return;
        if (closeProjectController.receive(event)) return;
        if (shouldDropLiveEventForTestMode(event)) {
          return;
        }
        switch (event.kind) {
          case "project_view_challenge":
            projectViewChallengeModel.update(() => event);
            break;
          case "project_execution_status":
            projectExecutionPolicy.applyStatus(event.status);
            break;
          case "hub_state": {
            hubCatalogModel.update(() => event.hub);
            break;
          }
          case "project_not_found": {
            if (event.project_key === routeProjectKey) projectRouteNotFoundModel.update(() => true);
            break;
          }
          case "project_owner_health": {
            if (event.health?.project_key === routeProjectKey) projectOwnerHealthModel.update(() => event.health);
            break;
          }
          case "project_agent_aggregate": {
            applyProjectAggregate(event.aggregate);
            break;
          }
          case "project_notification": {
            if (event.notification?.project_key === routeProjectKey) {
              projectNotificationModel.update(() => ({ ...event.notification, silent: event.silent }));
            }
            break;
          }
          case "native_notification_permission":
            nativeNotificationPermissionModel.update(() => event.state);
            break;
          case "notification_settings":
            notificationSettingsReplyModel.update(() => event);
            break;
          case "workspace_state_notice":
            applyWorkspaceStateNoticeReceiveEvent(event.notice);
            break;
          case "workspace_state": {
            workspaceStateModel.update(() => ({ workspace: event.workspace }));
            break;
          }
          case "ui_trace_saved":
          case "ui_trace_error":
            applyUiTraceReceiveEvent(event);
            break;
          case "release_notes_payload":
            applyReleaseNotesPayload(event);
            break;
          case "release_notes_error":
            applyReleaseNotesError(event.message, event.id);
            break;
          case "active_work_projection":
          case "active_work_projection_patch":
            applyAgentActivitySnapshot(event.projection?.local_agent_activity);
            applyActiveWorkProjectionReceiveEvent(event);
            break;
          case "local_agent_activity":
            applyAgentActivitySnapshot(event.activity);
            break;
          // The backend snapshot gates only the List; both views read the catalog.
          case "agent_roster_error":
            tuningController.applyRosterTuningError(event);
            applyAgentRosterError(event);
            projectCrewReplyModel.update(() => event);
            break;
          case "agent_roster": {
            const accepted = applyAgentRosterSnapshot(event.roster, event.request_id);
            projectCrewReplyModel.update(() => event);
            tuningController.applyRosterTuningSnapshot(event.roster, event.request_id, { accepted });
            break;
          }
          case "agent_switch":
            applyAgentSwitchSnapshot(event.snapshot);
            break;
          case "agent_switch_error":
            applyAgentSwitchError(event);
            break;
          case "agent_schedule":
            applyAgentScheduleSnapshot(event.schedule);
            break;
          case "agent_schedule_error":
            applyAgentScheduleError(event);
            break;
          case "provider_usage":
            sessionUsageModel.update(() => event.sessions || []);
            applyProviderUsageUi({
              accounts: event.accounts || [],
              sessions: (event.sessions || []).filter(session => session.active !== false),
              consumption: event.consumption || [],
              providers: event.providers || [],
            });
            break;
          case "landed_metric":
            landedReplyModel.update(() => event);
            break;
          case "runtime_health":
            runtimeHealthModel.update(() => event.snapshot || {});
            break;
          case "pm_reports":
          case "pm_conversation":
          case "pm_request_task":
          case "pane_send_result":
          case "decision_result": {
            applyPmWindowReceiveEvent(event);
            break;
          }
          case "decision_counts":
            decisionCountsModel.update(current => decisionCountsFrom(current, event));
            break;
          case "pm_launch_profile_result":
            tuningController.applyPmTuningResult(event);
            break;
          case "pm_restart_rejected":
            pmRestartRejection.update(() => event);
            break;
          case "pm_repair":
            pmRepairModel.update(() => event);
            break;
          case "pm_status":
            tuningController.applyPmTuningStatus(event);
            // SPEC-3431 FR-026: the whole panel state arrives in one snapshot.
            applyPmSettingsReceiveEvent(event);
            projectAutonomyPmModel.update(state => ({ ...state, paused: Boolean(event.paused) }));
            break;
          case "issue_monitor_status":
            applyKnowledgeIssueMonitorStatus(event.status || {});
            applyIssueSettingsStatus(event.status || {}, activeProjectTab()?.project_root);
            // Issue #3906 AC-12: the update CTA shows the drain progress.
            break;
          case "repository_labels":
            applySettingsRepositoryLabels(event);
            applyRepositoryLabels(event);
            break;
          case "execution_environments":
            applyExecutionEnvironments(event.view);
            executionEnvironmentsModel.update(state => ({ ...state, view: event.view, agentPriorityPending: null, agentPriorityError: null }));
            break;
          case "pool_account_login_started":
          case "pool_account_login_output":
          case "pool_account_login_finished":
            poolLoginEventModel.update(() => event);
            break;
          case "project_environment_set":
            projectEnvironmentSetsModel.update(state => ({ ...state, [event.project_root]: event }));
            break;
          case "themes":
          case "theme_error":
            themeRepliesModel.update(() => ({ reply: event }));
            break;
          case "specs":
          case "spec_detail":
          case "specs_error":
            specRepliesModel.update(() => ({ reply: event }));
            break;
          case "execution_environment_error":
            applyExecutionEnvironmentError(event);
            failAgentEnvironmentPriority(event.message);
            executionEnvironmentsModel.update(state => ({ ...state, refusal: { message: event.message } }));
            break;
          case "issue_monitor_allowed_labels_write_failed":
            applySettingsLabelsFailure(event);
            applyKnowledgeReceiveEvent(event);
            break;
          case "issue_monitor_queue_result":
            applyIssueMonitorQueueResult(event);
            break;
          case "issue_monitor_inbox":
            applyKnowledgeIssueMonitorInbox(event.items);
            scheduleIssueMonitorProjectionRefresh();
            break;
          case "issue_monitor_launch_failed":
            scheduleIssueMonitorProjectionRefresh();
            break;
          case "issue_monitor_toast":
            issueMonitorNotificationModel.update(() => ({ ...event }));
            break;
          case "terminal_output":
            applyPmWindowReceiveEvent(event);
            break;
          case "terminal_snapshot":
            applyPmWindowReceiveEvent(event);
            break;
          case "terminal_status":
            terminalStatusModel.update(() => ({
              kind: event.kind, id: event.id, status: event.status, detail: event.detail,
              retryable: event.retryable,
            }));
            break;
          case "window_command_error":
            windowCommandErrorModel.update(() => ({ ...event }));
            break;
          case "attachment_progress":
            handleAttachmentProgress(event);
            break;
          case "window_state":
            terminalStatusModel.update(() => ({
              kind: event.kind, id: event.window_id, status: event.state,
            }));
            break;
          case "launch_progress": {
            launchProgressModel.update(() => ({ id: event.id, message: event.message }));
            break;
          }
          case "project_index_status":
            setIndexStatus(event.project_root, event.status);
            break;
          case "project_index_search_results":
            handleProjectIndexSearchResults(event);
            break;
          case "project_index_search_error":
            handleProjectIndexSearchError(event);
            break;
          case "branch_entries": {
            branchEntriesViewModel.update(() => ({ ...event }));
            break;
          }
          // SPEC-3064 Phase 3 (E6b): branch cleanup progress/result state
          // lives in the branches cleanup surface. Without these top-level
          // receive arms, completed backend cleanup leaves the modal in its
          // optimistic queued state.
          case "branch_cleanup_result":
          case "branch_cleanup_progress":
          case "branch_error":
            applyBranchCleanupReceiveEvent(event);
            repositoryRepliesModel.update(() => ({ reply: event }));
            break;
          case "repository":
            repositoryRepliesModel.update(() => ({ reply: event }));
            break;
          // SPEC-3064 Phase 3 (E6e): profile state and rendering live in
          // the profile window surface.
          case "profile_snapshot":
            applyProfileReceiveEvent(event);
            break;
          // SPEC-3064 Phase 3 (E6c): board/log snapshot, history paging,
          // and live append state live in the board & logs surface.
          case "board_entries":
          case "board_history_page":
          case "log_entries":
          case "log_entry_appended":
          case "log_stream_gap":
            applyBoardLogsReceiveEvent(event);
            break;
          case "project_board_config":
            // SPEC-2963 FR-030: per-project Board routing → Board window chip.
            applyProjectBoardConfigEventToBoard(event);
            break;
          // SPEC-3064 Phase 3 (E6d): knowledge bridge state and rendering
          // live in the knowledge kanban surface.
          case "knowledge_revision":
            applyKnowledgeCacheRevision(event);
            break;
          case "knowledge_entries":
          case "knowledge_search_results":
          case "knowledge_detail":
          case "terminal_preview":
            applyKnowledgeReceiveEvent(event);
            break;
          // SPEC-3064 Phase 3 (E6e): profile state and rendering live in
          // the profile window surface.
          case "profile_error":
            applyProfileReceiveEvent(event);
            break;
          // SPEC-3064 Phase 3 (E6c): board/log error state and rendering
          // live in the board & logs surface.
          case "board_error":
          case "log_error":
            applyBoardLogsReceiveEvent(event);
            break;
          // SPEC-3064 Phase 3 (E6d): knowledge bridge state and rendering
          // live in the knowledge kanban surface.
          case "knowledge_error":
            applyKnowledgeReceiveEvent(event);
            break;
          case "project_open_error":
            projectOpenErrorModel.update(() => ({
              kind: event.kind, request_id: event.request_id, message: event.message,
            }));
            break;
          case "project_opened":
            applyProjectOpenReceiveEvent(event);
            break;
          case "picker_started":
          case "picker_selected":
          case "picker_cancelled":
          case "picker_error":
          case "picker_busy":
            applyPickerReceiveEvent(event);
            break;
          // SPEC-3064 Phase 3 (E7): clone-project modal state and rendering
          // live in the project shell surface.
          case "clone_project_parent_selected":
          case "github_repository_search_results":
          case "github_repository_search_error":
          case "clone_project_progress":
          case "clone_project_done":
          case "clone_project_error":
            applyCloneProjectReceiveEvent(event);
            break;
          case "launch_wizard_open_error":
            // SPEC-3064 Phase 3 (E5): guard defer + wizard state mutation
            // live in the launch wizard surface.
            agentKanbanPendingPlacement.clear();
            launchWizardOpenErrorModel.update(() => ({ title: event.title, message: event.message }));
            break;
          // SPEC-2359 US-42 — Resume Picker dispatcher slots.
          case "workspace_resumable_agents":
            workspaceResumeModel.update(() => ({ ...event }));
            break;
          // SPEC-2359 US-83 — eligible remote branches render as "Start work on
          // a branch" rows in the Workspace list.
          case "remote_start_work_branches":
            remoteStartWorkBranchesModel.update(() => ({ ...event }));
            break;
          case "continue_work_outcome":
            continueWorkOutcomeModel.update(() => ({ ...event }));
            break;
          case "workspace_resume_agent_error":
          case "workspace_resume_agent_started":
            workspaceResumeModel.update(() => ({ ...event }));
            break;
          case "launch_wizard_state":
            // SPEC-3064 Phase 3 (E5): guard defer + wizard state mutation
            // live in the launch wizard surface.
            agentKanbanPendingPlacement.clear();
            launchWizardStateModel.update(() => ({ wizard: event.wizard }));
            break;
          case "work_advisory_result":
            // SPEC-2359 US-80: duplicate-work advisory results for the Plan
            // Agent work-registration prompt.
            workAdvisoryResultModel.update(() => ({ ...event }));
            break;
          case "runtime_hook_event":
            runtimeHookModel.update(() => ({
              event: event.event ? { kind: event.event.kind, project_root: event.event.project_root } : null,
            }));
            break;
          case "update_state":
            if (event.state === "available" || event.state === "up_to_date") {
              applyUpdateState(event);
            }
            break;
          case "update_check_result":
            updateCheckResultModel.update(() => event);
            applyUpdateCheckLabel(updateCheckLabel(event));
            break;
          case "update_progress":
            applyUpdateProgress({
              downloaded: event.downloaded,
              total: event.total,
              asset: event.asset,
              version: event.version,
            });
            break;
          case "update_ready":
            applyUpdateReady({
              version: event.version,
              asset_path: event.asset_path,
            });
            break;
          case "update_download_status":
            applyUpdateDownloadStatus({
              version: event.version,
              cancelled: event.cancelled,
            });
            break;
          case "update_apply_error": {
            const failure = {
              stage: event.stage,
              reason: event.reason || event.message,
              log_path: event.log_path,
            };
            updateApplyFailureModel.update(() => failure);
            applyUpdateApplyError(failure);
            break;
          }
          case "update_apply_pending_persisted":
            applyUpdateApplyPendingPersisted({
              version: event.version,
            });
            break;
          case "update_restart_impact":
            updateRestartImpactModel.update(() => event);
            break;
          case "update_auto_apply":
            // Issue #3906 AC-7: the cancel grace and its outcome drive the CTA.
            applyUpdateAutoApply({
              version: event.version,
              phase: event.phase,
              grace_secs: event.grace_secs,
            });
            break;
          case "custom_agent_list":
          case "custom_agent_saved":
          case "custom_agent_deleted":
          case "custom_agent_error":
          case "backend_connection_result":
            applyCustomAgentsReceiveEvent(event);
            break;
          case "supported_agent_list":
            applySupportedAgentList(event);
            break;
          case "supported_agent_maintenance":
            applySupportedAgentMaintenance(event);
            break;
          // SPEC-1921 2026-05-18 amendment / FR-099: Agent Backends WebSocket
          // events. `agent_backend_list` is a snapshot reply per
          // BuiltinAgentId; `agent_backend_saved` / `agent_backend_deleted`
          // are ephemeral mutations; `agent_backend_error` carries a stable
          // CustomAgentErrorCode tag.
          case "agent_backend_list":
          case "agent_backend_saved":
          case "agent_backend_deleted":
          case "agent_backend_error":
            applyAgentBackendsReceiveEvent(event);
            break;
          case "update_settings":
            applyGlobalUpdateSettings(event);
            applyUpdateSettings(event.status);
            updateApplyResultModel.update(() => event.status?.last_apply_result ?? null);
            break;
          case "bug_report":
            applyBugReportEvent(event);
            break;
          case "hook_doctor":
            applyHookDoctorEvent(event);
            break;
          case "system_settings":
          case "system_settings_updated":
            applySystemSettingsEvent(event);
            break;
          case "system_settings_error":
            applyGlobalUpdateSettings(event);
            applySystemSettingsEvent(event);
            break;
          case "machine_settings":
            applyMachineSettings(event);
            break;
          case "setup_checks":
          case "first_run_setup_error":
            applySetupChecks(event);
            break;
          case "autostart_status":
            applyAutostartStatus(event);
            break;
          case "autostart_error":
            applyAutostartError(event);
            break;
          case "custom_agent_preset_list":
            // Reserved for a future "Add from preset" picker — the current
            // UI hardcodes the one preset.
            break;
          // SPEC-3064 Phase 3 (E7): migration modal state and rendering live
          // in the project shell surface.
          case "migration_detected":
          case "migration_progress":
          case "migration_done":
          case "migration_error":
            applyMigrationReceiveEvent(event);
            break;
        }
      }

      installBrowserFileDropBridge();
      installNativeFileDropBridge();

      // Chromium no longer allows unload handlers (Permissions Policy), and
      // registering one logs a console error. pagehide also fires when the
      // page enters the back/forward cache; it may be restored from there, so
      // only a page that is really going away is disposed.
      window.addEventListener("pagehide", (event) => {
        if (event.persisted) return;
        disposeAttachmentProgress();
        disposeProjectShellSurface();

        worksSurface?.dispose();
        agentsSurface?.dispose();
        agentKanbanSurface.disposeAll();
        railExplanations.dispose();
        splitSurfaces?.dispose();
        windowCatalogModel.dispose();
        agentActivityModel.dispose();
        switchModel.dispose();
        launchWizardVisibilityModel.dispose();
      });

      window.addEventListener(
        "keydown",
        (event) => {
          if (!shouldHandleFocusShortcut(event)) {
            return;
          }
          event.preventDefault();
          // Issue #4069: this listener runs in the capture phase, but xterm.js
          // still receives the chord on its textarea and translates
          // Ctrl+Shift+Arrow into CSI input for the focused terminal
          // (Meta+Arrow is dropped by xterm, which is why macOS never showed
          // it). Focus cycling is navigation-only, so stop the event here.
          event.stopPropagation();
          cycleFocus(event.key === "ArrowRight" ? "forward" : "backward");
        },
        true,
      );

      // SPEC-3064 Phase 3 (E7): the project-shell chrome listeners (Open
      // Project button + picker/onboarding entry points, the Open Project
      // split-button menu wiring) moved into the project shell surface.
      // Installed here so the menu Esc listener keeps registering before the
      // global Esc handler below.
      installProjectShellChrome();
      // SPEC-3064 Phase 3 (E5): the wizard chrome listeners (footer
      // Cancel/Back/Submit + the wizardBody/wizardModal interaction-guard
      // wiring) moved into the launch wizard surface.
      installWizardChrome();
      // Issue #2698 PR 4 — apply the same interaction-guard pattern
      // to the System Settings Output Language `<select>`. Settings
      // windows can stack and reflow, so we delegate from the
      // document root and filter by the unique `settings-select`
      // class. Listeners use the bubble phase to stay consistent
      // with the wizard wiring above.
      document.addEventListener("pointerdown", (event) => {
        const target = event.target;
        if (
          target
          && target.tagName === "SELECT"
          && target.classList.contains("settings-select")
        ) {
          systemSettingsInteractionGuard.activate();
        }
      });
      // SPEC #1921 Phase 86 (#3813): numeric / text `.settings-input`
      // fields get the same protection — a backend echo arriving while the
      // user is typing a CPU limit would otherwise rebuild the panel and
      // discard the half-typed value.
      const isSettingsInput = (target) =>
        Boolean(target)
        && target.tagName === "INPUT"
        && target.classList.contains("settings-input");
      document.addEventListener("focusin", (event) => {
        if (isSettingsInput(event.target)) {
          systemSettingsInteractionGuard.activate();
        }
      });
      document.addEventListener("change", (event) => {
        const target = event.target;
        if (
          target
          && target.tagName === "SELECT"
          && target.classList.contains("settings-select")
        ) {
          systemSettingsInteractionGuard.release();
        }
      });
      document.addEventListener("focusout", (event) => {
        const target = event.target;
        if (
          (target
            && target.tagName === "SELECT"
            && target.classList.contains("settings-select"))
          || isSettingsInput(target)
        ) {
          systemSettingsInteractionGuard.release();
        }
      });
      document.addEventListener("keydown", (event) => {
        if (
          event.key === "Escape"
          && systemSettingsInteractionGuard.isActive()
        ) {
          systemSettingsInteractionGuard.release();
        }
      });
      cloneProjectModal.addEventListener("click", (event) => {
        if (event.target === cloneProjectModal) {
          closeCloneProjectModal();
        }
      });
      branchCleanupModal.addEventListener("click", (event) => {
        if (event.target === branchCleanupModal) {
          frontendUnits.branchesFileTreeSurface.closeBranchCleanupModal();
        }
      });
      // SPEC-2017 US-9 — wire the Kanban Drawer close affordances:
      // the explicit × button and the backdrop click both close the
      // modal. The Esc handler is registered globally a few blocks
      // below.
      const kanbanDrawerCloseButton = document.getElementById(
        "kanban-drawer-close",
      );
      if (kanbanDrawerCloseButton) {
        kanbanDrawerCloseButton.addEventListener("click", closeKanbanDrawer);
      }
      const kanbanDrawerBackdrop = document.getElementById(
        "kanban-drawer-backdrop",
      );
      if (kanbanDrawerBackdrop) {
        kanbanDrawerBackdrop.addEventListener("click", closeKanbanDrawer);
      }
      function setWorksHost(host, previewHost = null) {
        if (worksHost === host) { worksSurface.setPreviewHost(previewHost); return; }
        worksHost = host;
        const area = document.querySelector(".surface-area");
        area.classList.toggle("is-works", host === area);
        worksSurface.element.hidden = !host;
        (host || area).appendChild(worksSurface.element);
        if (host) { worksSurface.sync(); requestAgentRoster(); landedMetric.request(); }
        else {
          landedMetric.clear();
          for (const [id, previous] of worksPreviousHosts) {
            if (worksPreviousHosts.get(id) === previous) {
              settleWorksTerminal(id, previous.root, previous.identity, "departure");
            }
          }
          cleanupTextPreviews(true);
        }
        worksSurface.setPreviewHost(previewHost);
        renderedIssuePreviewBodyKeys.clear();
        requestAnimationFrame(() => renderWorkspace(activeWorkspace()));
      }
      const worksAutonomy = projectAutonomyControl({
        projectTitle: () => activeProjectTab()?.title || "",
        send: (running, force_stop, automatic) => send({ kind: "set_project_autonomy", running, ...(force_stop && { force_stop }), ...(automatic && { automatic }) }),
      });
      function syncWorksAutonomy() {
        const { status, statusObserved } = issueMonitorModel.read();
        worksAutonomy.update(statusObserved ? {
          monitor_enabled: status.enabled === true, pm_paused: projectAutonomyPmModel.read().paused,
          active_agents: status.active_count ?? 0, drain: status.drain,
          start_notice: status.automatic_start_notice === true,
        } : null);
      }
      issueMonitorModel.subscribe(model => model.statusObserved ? model.status : null, syncWorksAutonomy);
      projectAutonomyPmModel.subscribe(state => state.paused, syncWorksAutonomy);
      syncWorksAutonomy();
      const monitorIssueReason = number => {
        const { inboxByIssue, humanAttention } = issueMonitorModel.read();
        return issueStartReason(inboxByIssue?.[number], humanAttention?.byIssue?.[number], issueWaitingReason);
      };
      worksSurface = createWorksSurface({
        autonomyControl: worksAutonomy.element,
        issueReason: monitorIssueReason,
        issueRecord: number => issueRecord(issueMonitorModel.read().status, number),
        issueQuestion: number => issueMonitorModel.read().humanAttention?.byIssue?.[number]?.reason || "",
        issueTitle: number => issueMonitorModel.read().inboxByIssue?.[number]?.issue?.title || "",
        getIssuePanels: () => monitorIssuePanels(issueMonitorModel.read(), issueWaitingReason),
        scheduleModel,
        onOpenIssue: number => runIssueWindowHeaderAction("open-issue", { linked_issue_number: number }),
        onAnswer: openHomeDecisions,
        onTalkToPm: () => window.location.assign(`${HUB_URL_PATH}?${new URLSearchParams({ project: activeProjectKey() })}`),
        onOpenHistory: () => { requestAgentRoster(); requestAgentSchedule(); },
        onOpenAgents: () => openAgents("project"),
        onOpenShell: () => focusOrSpawnPreset("shell"),
        onCopyOutput: async id => {
          const copied = await copyTerminalOutput(id);
          alertsToasts.push({ id: "works-copy", level: copied ? "info" : "warn", title: copied ? "Copied" : "Nothing was copied",
            message: copied ? "" : "The clipboard did not take the text.", timeoutMs: 2000 });
        },
        onAttachFiles: id => {
          const input = document.createElement("input");
          input.type = "file"; input.multiple = true;
          input.addEventListener("change", () => {
            const files = Array.from(input.files || []);
            if (files.length) void sendDroppedFileAttachments(id, files);
          }, { once: true });
          input.click();
        },
        onTerminalKey: (id, data) => {
          const runtime = terminalMap.get(id);
          if (!runtime || runtime.readOnly || runtime.isReady !== true) return;
          runtime.terminal.focus();
          send({ kind: "terminal_input", id, data });
        },
        onStop: (id, { holdIssue = null } = {}) => {
          // Out of the queue first, so the stop cannot bring the issue back.
          if (holdIssue) send({ kind: "issue_monitor_queue_remove", issue_numbers: [holdIssue] });
          send({ kind: "stop_window", id });
        },
        onResume: id => send({ kind: "restart_window", id }),
        onOpenIssues: () => openSurface("issues"),
        projectKey: routeProjectKey,
        systemSettingsModel,
        summaryModel: projectAgentSummaryModel,
        workProjectionModel: activeWorkProjectionModel,
        onOpenBoard: boardWork => {
          const id = focusOrSpawnPreset("board", { boardWork });
          if (id) focusBoardWork(id, boardWork);
        },
        document,
        windowCatalogModel,
        activityModel: agentActivityModel,
        rosterModel,
        windowDisplayTitle,
        getWindows: catalog => catalogActiveWindows(catalog).map(data => ({
          ...data, status: catalog.runtimeStates[data.id] ?? data.status,
        })),
        isMounted: () => Boolean(worksHost),
        onRevokeTerminal: revokeWorksTerminal,
        onReleaseTerminal: settleWorksTerminal,
        mountTerminal: (id, root, options = {}) => {
          const runtime = terminalMap.get(id);
          if (runtime && runtime.terminalContainer !== root && worksPreviousHosts.get(id)?.container !== runtime.terminalContainer) {
            recordWorksPreviousHost(id, runtime, root, runtime.terminalContainer, runtime.readOnly, options.identity);
          }
          const mounted = createTerminalRuntime(id, root, { ...options, nativeHost: true });
          if (mounted && !worksPreviousHosts.has(id)) recordWorksPreviousHost(id, mounted, root, null, true, options.identity);
          return mounted;
        },
        mountPreview: (id, root, options = {}) => {
          const terminal = terminalMap.get(id)?.terminal;
          return terminal ? createTerminalTextPreview({ document, terminal, container: root, ...options }) : () => {};
        },
        onSelectMember: (memberId) => {
          openAgents("project");
          agentsSurface.selectMember(memberId);
        },
        onSelectPm: (target) => {
          openAgents("ledger");
          agentsSurface.selectPm(target);
        },
        onSelectReview: (target) => {
          openAgents("project");
          agentsSurface.selectReview(target);
        },
        getTelemetry: () => ({ ...worksTelemetryModel.read(), landed: landedMetric.model.read().count }),
        onFocus: focusWindowLocally,
        onPreviewFocus: (id) => {
          focusWindowLocally(id);
          terminalMap.get(id)?.terminal.focus();
        },
        onLayout: () => {
          if (worksHost) {
            for (const id of terminalMap.keys()) {
              if (worksSurface.isVisible(id)) scheduleInitialFitHandshake(id);
            }
          }
          scheduleTerminalInitialFit(() => {
            if (!worksHost) return;
            for (const id of terminalMap.keys()) {
              if (worksSurface.isVisible(id)) {
                terminalOutputBatcher.schedulePending(id);
                completeInitialFitHandshake(id);
                scheduleTerminalFit(id, terminalMap.get(id)?.viewportRefreshPending === true);
              }
            }
          });
        },
      });
      worksSurface.element.hidden = true;
      document.querySelector(".surface-area").appendChild(worksSurface.element);
      // Correlate each reply before frame batching can coalesce it with a stale one.
      landedReplyModel.subscribe(reply => reply, reply => {
        if (reply) landedMetric.apply(reply);
      });
      landedMetric.model.subscribeFrame(state => state.count, () => worksSurface.sync(false));
      // Only a changed reason of an issue someone works on, or a changed panel,
      // redraws the list.
      issueMonitorModel.subscribeFrame(model => !worksHost ? "" : JSON.stringify([monitorIssuePanels(model, issueWaitingReason),
        (agentActivityModel.read().agents || []).map(agent => agent.issue_number && monitorIssueReason(agent.issue_number))]),
        () => { if (worksHost) worksSurface.sync(false); });
      let latestSessionUsage = [];
      function updateWorksTelemetry(sessions = latestSessionUsage) {
        latestSessionUsage = sessions;
        const projection = activeWorkProjectionModel.read()?.projection;
        worksTelemetryModel.update(previous => retainWorksTelemetry(previous, selectWorksTelemetry({ sessions,
          projectRoot: activeProjectTab()?.project_root,
          agents: agentActivityModel.read().agents, works: projection?.active_works || [],
          bySession: rosterModel.read().by_session || {},
        })));
      }
      sessionUsageModel.subscribe(state => state, sessions => {
        if (worksHost) landedMetric.request();
        applyAgentRosterUsage(sessions, activeProjectTab()?.project_root);
        updateWorksTelemetry(sessions);
      });
      rosterModel.subscribe(state => state, () => updateWorksTelemetry());
      // Issue #7740: the header's PM entry and the footer name the PM (the
      // running window, else the ledger's designated PM) and count the
      // decisions waiting for the user.
      // Issue #7646 AC-6: the project settings' PM row follows the same PM.
      function syncAppChromePm() {
        const pmWindow = (pmLauncherModel.read().workspace?.windows || []).find(windowData => windowData?.is_pm);
        const roster = rosterModel.read();
        const { name, avatar } = projectPm(roster, pmWindow);
        const { total, atLeast } = decisionCountsModel.read();
        appChrome.setPm({ name, avatar, decisions: total, decisionsAtLeast: atLeast });
        // Issue #8639 AC-2: projectPm answers "" until the roster arrives.
        const known = roster?.revision != null;
        pmSettingsPanel.setPmMember({ name, avatar, known });
      }

      // Mock v4: the header names the project of this page and its state. The
      // state is the one the settings and the footer already derive.
      function syncAppChromeProject() {
        const name = activeProjectTab()?.title;
        if (!name) return;
        const status = pmLauncherModel.read().projectStatus;
        appChrome.setProject(status && status.kind !== "loading"
          ? { name, state: status.state, label: status.label } : { name });
      }

      // A reply older than the newest one applied changes nothing.
      function decisionCountsFrom(current, event) {
        if (!Number.isSafeInteger(event.request_id) || event.request_id <= current.applied) return current;
        const projects = event.projects || [];
        const known = projects.filter(project => Number.isSafeInteger(project.waiting_count) && project.waiting_count >= 0);
        const own = known.find(project => project.project_key === routeProjectKey);
        const atLeast = known.reduce((sum, project) => sum + project.waiting_count, 0);
        return {
          applied: event.request_id,
          total: known.length && known.length === projects.length ? atLeast : null,
          atLeast,
          own: own ? own.waiting_count : null,
        };
      }

      // Issue #7654: the header and the status bar count the decisions of the
      // project queues themselves, as Home does, whether or not a PM window is
      // open. The header's PM is the device's, so it counts every open
      // project; the status bar counts this project's queue.
      function requestDecisionCounts() {
        if (document.visibilityState === "hidden") return;
        send({ kind: "load_decision_counts", request_id: ++decisionCountsRequested });
      }
      decisionCountsModel.subscribe(state => `${state.total}|${state.atLeast}`, syncAppChromePm);
      decisionCountsModel.subscribe(state => state.own, own => {
        applyPmDecisions("decision-queue", own == null ? null : { waiting: own });
      });
      // A hidden page skips the read; the next tick after it shows again catches up.
      window.setInterval(requestDecisionCounts, DECISION_COUNTS_REFRESH_MS);
      pmLauncherModel.subscribe(state => state.workspace, syncAppChromePm);
      rosterModel.subscribe(state => state.revision, syncAppChromePm);
      issueMonitorModel.subscribe(model => model.pmDecisionAttention.count, syncAppChromePm);
      let renderedRosterNames = null;
      rosterModel.subscribeFrame(state => JSON.stringify([state.revision === null, ...state.members.map(member =>
        [member.member_id, member.name, member.assignment?.session_id, member.pm_project_key])]), names => {
        if (renderedRosterNames !== null) renderWorkspace(activeWorkspace());
        renderedRosterNames = names;
        renderAllKnowledgeBridgeWindows();
      });
      rosterModel.subscribe(state => state.revision, () => {
        if (rosterHost && !scheduleModel.read().pending) requestAgentSchedule();
      });
      agentActivityModel.subscribe(state => `${state.count}|${state.agents.map(agent => `${agent.session_id}:${agent.runtime_incarnation}`).join("|")}`, () => {
        recomputeOperatorTelemetry(); updateWorksTelemetry(); requestAgentRoster();
      });
      windowCatalogModel.subscribe(state => state.catalog, () => recomputeOperatorTelemetry());
      activeWorkProjectionModel.subscribe(state => state, () => updateWorksTelemetry());
      function requestAgentRoster(action = { kind: "read" }) {
        const request = { kind: "agent_roster", project_key: routeProjectKey, request_id: createLaunchOperationId("roster"), action, expected_revision: action.kind === "read" ? null : rosterModel.read().revision };
        if (!beginAgentRosterRequest(request)) return;
        if (send(request) !== "sent" && action.kind !== "read") applyAgentRosterError({ project_key: routeProjectKey,
          request_id: request.request_id, message: "Member change could not be sent. Reload members and retry when connected." });
      }
      function failAgentEnvironmentPriority(message) {
        executionEnvironmentsModel.update(state => state.agentPriorityPending
          ? { ...state, agentPriorityPending: null, agentPriorityError: { memberId: state.agentPriorityPending, message } }
          : state);
      }
      function setAgentEnvironmentPriority(memberId, environmentIds, downgradeIds) {
        if (executionEnvironmentsModel.read().agentPriorityPending) return;
        executionEnvironmentsModel.update(state => ({ ...state, agentPriorityPending: memberId, agentPriorityError: null }));
        if (send({ kind: "set_agent_execution_environments", member_id: memberId, environment_ids: environmentIds, downgrade_environment_ids: downgradeIds }) !== "sent") {
          failAgentEnvironmentPriority("Reconnect before changing the execution environment priority.");
        }
      }
      function requestAgentSchedule(action = { kind: "read" }) {
        if (action.kind !== "read" && action.expected_roster_revision !== rosterModel.read().revision) {
          applyAgentScheduleError({ project_key: routeProjectKey, message: "Members changed. Refresh plans before reassigning." });
          return;
        }
        if (beginAgentScheduleRequest(action)) send({ kind: "agent_schedule", action });
      }
      function requestAgentSwitch(action = { kind: "read" }) {
        if (beginAgentSwitchRequest(action) && send({ kind: "agent_switch", action }) !== "sent" && action.kind !== "read") clearAgentSwitch();
      }
      function setRosterHost(host, previewHost = null) {
        const changed = rosterHost !== host;
        rosterHost = host;
        agentsSurface.element.hidden = !host;
        const targetHost = host || document.querySelector(".surface-area");
        if (agentsSurface.element.parentElement !== targetHost) targetHost.appendChild(agentsSurface.element);
        agentsSurface.setPreviewHost(previewHost);
        if (host && changed) { agentsSurface.sync(); requestAgentRoster(); requestAgentSchedule(); requestAgentSwitch();
          send({ kind: "list_supported_agents" }); send({ kind: "list_custom_agents" }); send({ kind: "get_execution_environments" }); }
      }
      function openAssignedWork(assignment) {
        const live = agentActivityModel.read().agents.find(agent => agent.window_id === assignment?.window_id
          && agent.session_id === assignment?.session_id && agent.runtime_incarnation === assignment?.runtime_incarnation);
        if (!live) return false;
        openSurface("works");
        return worksSurface.openWork(live);
      }
      projectExecutionPolicy.model.subscribe(state => state, state => {
        const execution = state.disconnected ? { effective_state: "unknown" } : state.snapshot;
        pmSettingsPanel.applyExecutionStatus(execution);
      });

      agentsSurface = createAgentsSurface({ document, mountToolNavigation, storage: createBrowserEnv(document, window).storage, executionEnvironmentsModel, rosterModel, tuningController, pmSettingsPanel, scheduleModel, switchModel, activityModel: agentActivityModel, windowCatalogModel, supportedAgentsModel, customAgentsModel,
        onReloadProfile: () => requestAgentRoster(),
        onOpenIssue: number => runIssueWindowHeaderAction("open-issue", { linked_issue_number: number }),
        onNavigateProject: (projectKey, work) => window.location.assign(projectSessionUrlPath(projectKey, work)),
        onRenameMember: editAgentMemberName,
        onRetryName: retryAgentMemberName,
        onAddMember: name => {
          applyAgentRosterError({ project_key: routeProjectKey, message: null });
          requestAgentRoster({ kind: "add", name });
        },
        onMoveMember: (memberId, direction) => requestAgentRoster({ kind: "move", member_id: memberId, direction }),
        onRemoveMember: memberId => requestAgentRoster({ kind: "remove", member_id: memberId }),
        onSetTraits: (memberId, traits) => requestAgentRoster({ kind: "set_traits", member_id: memberId, traits }),
        onSetEnvironmentPriority: setAgentEnvironmentPriority,
        onSetAvatar: (memberId, avatar) => requestAgentRoster({ kind: "set_avatar", member_id: memberId, avatar }),
        onSwitch: requestAgentSwitch,
        onOpenSavedWork: () => openSurface("works"),
        onContinueSavedWork: (workId) => continueWorkDispatcher.dispatch(workId),
        isContinuePending: (workId) => launchPending.isPending(`continue:${workId}`),
        onReassign: requestAgentSchedule,
        onRefreshSchedule: () => { requestAgentRoster(); requestAgentSchedule(); requestAgentSwitch(); },
        onOpenWork: openAssignedWork,
        onOpenPmTerminal: (windowId, sessionId) => {
          const pm = workspaceWindowById(windowId);
          if (pm?.is_pm && pm.session_id === sessionId) requestWindowFrame(windowId);
        },
      });
      agentsSurface.element.hidden = true;
      document.querySelector(".surface-area").appendChild(agentsSurface.element);
      // Issue #7646: the header and Application settings both lead to the ledger.
      document.addEventListener("agents:open", () => openAgents("ledger"));
      // Issue #7648: Execution environments is the one screen that shows
      // provider usage, reset times and limit state, opened from the top bar.
      const executionEnvironments = createExecutionEnvironments({
        toolActions,
        document, projectUrl: projectUrlPath, usageModel, supportedAgentsModel, getAccountUsage, send,
        definitionsModel: executionEnvironmentsModel,
        loginEventModel: poolLoginEventModel,
        openLoginTerminal: (element, onData) => {
          const terminal = new Terminal({
            cols: 80, rows: 24, theme: resolveTerminalTheme(),
            fontFamily: resolveTerminalFontFamily(), fontSize: 13, scrollback: 0,
          });
          terminal.open(element);
          terminal.focus();
          const input = terminal.onData(onData);
          return {
            appendOutput: data => terminal.write(decodeBase64(data)),
            dispose: () => { input.dispose(); terminal.dispose(); },
          };
        },
        onOpenToolManagement: toolActions.tools,
        onSetUsageCollection: (provider, enabled) => {
          if (provider === "claude_code") send({ kind: "set_claude_account_usage_enabled", enabled });
        },
      });
      executionEnvironments.element.hidden = true;
      document.querySelector(".surface-area").appendChild(executionEnvironments.element);
      function setEnvironmentsHost(host) {
        const changed = executionEnvironments.element.hidden === Boolean(host);
        executionEnvironments.element.hidden = !host;
        if (!host && changed) executionEnvironments.closeLogin(false);
        const targetHost = host || document.querySelector(".surface-area");
        if (executionEnvironments.element.parentElement !== targetHost) targetHost.appendChild(executionEnvironments.element);
        if (host && changed) {
          send({ kind: "list_supported_agents" });
          executionEnvironments.reload();
        }
      }
      function openExecutionEnvironments(view = "environments") {
        executionEnvironments.open(view);
        openSurface("environments");
      }
      windowCatalogModel.subscribe(state => JSON.stringify(
        catalogActiveWindows(state.catalog).map(window => [window.id, window.session_id])
      ), () => executionEnvironments.refreshVisibleAccounts());
      document.addEventListener("environments:open", event => openExecutionEnvironments(event.detail?.view));
      // Issue #7643: Themes groups the project's Issues; opened from the rail.
      const projectThemes = createProjectThemes({
        document, send, repliesModel: themeRepliesModel, // An issue under a theme opens in the Issues screen, like an Issue link
        // in a window header.
        onOpenIssue: number => runIssueWindowHeaderAction("open-issue", { linked_issue_number: number }),
        onOpenConversation: ({ messageId }) => openPmMessage(messageId),
        getProjectKey: activeProjectKey,
        onHierarchyChange: renderAllKnowledgeBridgeWindows,
      });
      loadIssueThemes = projectThemes.loadHierarchy;
      updateThemeConnection = connected => {
        projectThemes.updateConnection(connected);
        projectSpecs.updateConnection(connected);
      };
      const themesElement = projectThemes.element;
      themesElement.hidden = true;
      document.querySelector(".surface-area").appendChild(themesElement);
      function setThemesHost(host) {
        const changed = themesElement.hidden === Boolean(host);
        themesElement.hidden = !host;
        const targetHost = host || document.querySelector(".surface-area");
        if (themesElement.parentElement !== targetHost) targetHost.appendChild(themesElement);
        // Progress is GitHub's, read each time the screen opens.
        if (host && changed) projectThemes.reload();
      }
      // SPEC release-notes-window FR-026: the "gwt updates" screen.
      const updatesElement = releaseNotesWindow.element;
      updatesElement.hidden = true;
      document.querySelector(".surface-area").appendChild(updatesElement);
      function setUpdatesHost(host) {
        updatesElement.hidden = !host;
        const targetHost = host || document.querySelector(".surface-area");
        if (updatesElement.parentElement !== targetHost) targetHost.appendChild(updatesElement);
        releaseNotesWindow.setVisible(Boolean(host));
      }
      // SPEC #7007: the Branches screen reads the repository each time it opens
      // and after a cleanup, never on a timer.
      const repositoryScreen = createRepositoryScreen({
        document, send, repliesModel: repositoryRepliesModel,
        onOpenIssue: number => runIssueWindowHeaderAction("open-issue", { linked_issue_number: number }),
        onOpenWindow: requestWindowFrame,
        onStart: branch => send({ kind: "open_launch_wizard", id: REPOSITORY_SCREEN_ID, branch_name: branch }),
        onCleanUp: checked => openCheckedCleanup(REPOSITORY_SCREEN_ID, checked),
        copyText: text => navigator.clipboard.writeText(text),
      });
      updateRepositoryConnection = repositoryScreen.updateConnection;
      repositoryScreen.element.hidden = true;
      document.querySelector(".surface-area").appendChild(repositoryScreen.element);
      function setBranchesHost(host) {
        const { element } = repositoryScreen;
        const changed = element.hidden === Boolean(host);
        element.hidden = !host;
        const targetHost = host || document.querySelector(".surface-area");
        if (element.parentElement !== targetHost) targetHost.appendChild(element);
        if (host && changed) repositoryScreen.reload();
      }
      // SPEC specs-screen: the project's spec files, read-only.
      projectSpecs = createProjectSpecs({
        document, send, repliesModel: specRepliesModel,
        onOpenIssue: number => runIssueWindowHeaderAction("open-issue", { linked_issue_number: number }),
        onAskProjectManager: ({ id, title }) => {
          keepHomeQuote(window, { project: activeProjectKey(), spec: id, title });
          window.location.assign(`${HUB_URL_PATH}?${new URLSearchParams({ project: activeProjectKey() })}`);
        },
        onSpecsChange: renderAllKnowledgeBridgeWindows,
      });
      const specsElement = projectSpecs.element;
      specsElement.hidden = true;
      document.querySelector(".surface-area").appendChild(specsElement);
      function setSpecsHost(host) {
        const changed = specsElement.hidden === Boolean(host);
        specsElement.hidden = !host;
        const targetHost = host || document.querySelector(".surface-area");
        if (specsElement.parentElement !== targetHost) targetHost.appendChild(specsElement);
        if (host && changed) projectSpecs.reload();
      }
      // Telemetry updates keep the current native terminal host.
      worksTelemetryModel.subscribeFrame(state => state, () => worksSurface.sync(false));
      splitSurfaces = createSplitSurfaces({
        document,

        windowCatalogModel,
        getWindows: catalog => catalogActiveWindows(catalog).map(windowWithSettingsSection),
        getElement: (id) => windowMap.get(id),
        onWorksHost: setWorksHost,
        onAgentsHost: setRosterHost,
        isAgentLedger: () => agentsSurface?.view === "ledger",
        selectProjectAgents: () => agentsSurface.setView("project"),
        onEnvironmentsHost: setEnvironmentsHost,
        onThemesHost: setThemesHost,
        onUpdatesHost: setUpdatesHost,
        onBranchesHost: setBranchesHost,
        onSpecsHost: setSpecsHost,
        onNotificationsHost: host => notificationCenter.setHost(host),

        openSurface: (surface) => {
          const preset = surface === "issues" ? "issue" : surface;
          send({ kind: "create_window", preset });
        },
        onChange: () => {
          syncSurfaceRail();
          resumeKnowledgeEventRefresh();
          refreshVisibleKnowledgeWindows();
        },
        onLayout: (ids) => {
          for (const id of ids) {
            mountShownTerminalRuntime(id);
            activateTerminalOnReveal(id);
            windowMap.get(id)?.querySelector(".window-body")?.settingsExplanations?.refresh();
          }
        },
      });
      document.getElementById("split-view-button").addEventListener("click", () => {
        if (splitSurfaces.isOpen()) splitSurfaces.collapse();
        else splitSurfaces.open(worksHost ? "works" : surfaceForWindow(windowWithSettingsSection(workspaceWindowById(focusedId))));
      });
      window.addEventListener("resize", () => {
        if (!splitSurfaces.hasLayout && !worksHost) return;
        for (const id of windowMap.keys()) {
          if (splitSurfaces.containsWindow(id) || (worksHost && worksSurface.isVisible(id))) scheduleTerminalFit(id, true);
        }
      });
      installSurfaceRail(document, { openSurface: surface => {
        if (surface === "specs") projectSpecs.forgetIssue();
        return surface === "agents" ? openAgents("project")
          : surface === "notifications" && !notificationCenter.isOpen() ? notificationCenter.open() : openSurface(surface);
      } });
      launchWizardVisibilityModel.subscribe(model => model.open, open => {
        if (open) openSurface("works");
      });
      windowCatalogModel.subscribe(model => model.navigation, navigation => {
        if (!navigation) return;
        const { windowId, notifyFocus, wait } = navigation;
        const data = workspaceWindowById(windowId);
        if (surfaceForWindow(data) !== "works") splitSurfaces.showWindow(windowId);
        else {
          openSurface("works");
          worksSurface.openWork(windowId, { wait });
        }
        if (notifyFocus) focusWindowRemotely(windowId);
        else focusWindowLocally(windowId);
      });
      pmLauncherModel.subscribe(state => state, () => {
        if (splitSurfaces.activeSurface() === "pm") document.getElementById("split-view-button").disabled = true;
      });
      // Issue #7646 AC-7: the Hub's header opens this page on the ledger. It
      // runs once the surfaces exist, before the initial window is restored,
      // which it supersedes.
      {
        const url = new URL(window.location.href);
        const target = url.searchParams.get("view");
        if (target === "agents" || target === "settings" || PROJECT_SCREENS.includes(target)) {
          url.searchParams.delete("view");
          window.history?.replaceState?.(null, "", `${url.pathname}${url.search}${url.hash}`);
          if (target === "agents") openAgents("ledger");
          else if (target === "index") focusOrSpawnPreset("index");
          else if (target === "notifications") notificationCenter.open();
          else if (target !== "settings") openSurface(target);
          else openSurface("settings");
        }
      }
      // A session opened from Home or from another project's Agents names its
      // window or its Session, and its Issue: the window when it is here, else
      // the Issue. All leave the address once used.
      {
        const url = new URL(window.location.href);
        const windowId = url.searchParams.get("window");
        const sessionId = url.searchParams.get("session");
        const issue = Number(url.searchParams.get("issue"));
        if (windowId || sessionId || issue > 0) {
          requestedSession = { windowId, sessionId, issue };
          url.searchParams.delete("window");
          url.searchParams.delete("session");
          url.searchParams.delete("issue");
          window.history?.replaceState?.(null, "", `${url.pathname}${url.search}${url.hash}`);
        }
      }
      windowCatalogModel.subscribe(model => model.catalog, catalog => {
        const tabId = catalog.appState.active_tab_id;
        if (tabId !== initialSurfaceTabId) {
          // Preserve a rail choice made before the first project is hydrated.
          if (initialSurfaceTabId !== null) initialSurfaceSelected = false;
          initialSurfaceTabId = tabId;
        }
        const pending = windowCatalogModel.read().pendingSurface;
        if (pending && pending.tabId === catalog.appState.active_tab_id) {
          const target = catalogActiveWindows(catalog).find(data => data.preset === pending.preset
            && (data.surface_owner || null) === pending.surfaceOwner);
          if (target && windowMap.has(target.id)) {
            initialSurfaceSelected = true;
            windowCatalogModel.update(state => ({ ...state, pendingSurface: null }));
            requestWindowFrame(target.id);
            if (pending.boardWork) focusBoardWork(target.id, pending.boardWork);
            return;
          }
        }
        if (!tabId || initialSurfaceSelected) return;
        const windows = catalogActiveWindows(catalog);
        if (requestedSession) {
          if (!catalog.appState.tabs.find(tab => tab.id === tabId)?.workspace.loaded) return;
          const { windowId, sessionId, issue } = requestedSession;
          const target = windows.find(data => data.id === windowId || (sessionId && data.session_id === sessionId));
          if (target && !windowMap.has(target.id)) return;
          requestedSession = null;
          if (target || issue > 0) {
            initialSurfaceSelected = true;
            if (target) frameWindow(target.id, { notifyFocus: false, wait: true });
            else runIssueWindowHeaderAction("open-issue", { linked_issue_number: issue });
            return;
          }
        }
        const latest = windows.reduce((latest, data) => !latest || data.z_index > latest.z_index ? data : latest, null);
        // Inline content restores its owning surface; explicit navigation still wins.
        const ownerId = latest?.placement?.issue_window_id || latest?.placement?.board_id;
        const initial = windows.find(data => data.id === catalog.focusedId)
          || windows.find(data => data.id === ownerId) || latest;
        if (initial && windowMap.has(initial.id)) {
          initialSurfaceSelected = true;
          frameWindow(initial.id, { notifyFocus: false });
        }
      });
      // SPEC-2356 — keyboard equivalent for clicking the modal backdrop.
      // Without this, Esc only worked for the Hotkey overlay; users were trapped in branch-cleanup / migration / wizard
      // with pointer escape only. The window list dropdown also gets Esc
      // close so the operator chrome offers consistent keyboard escape.
      document.addEventListener("keydown", (event) => {
        if (event.key !== "Escape") return;
        if (branchCleanupModal.classList.contains("open")) {
          // Reuse the same close path as backdrop click and explicit
          // Cancel button so all three pathways behave identically.
          frontendUnits.branchesFileTreeSurface.closeBranchCleanupModal();
          event.preventDefault();
          return;
        }
        // SPEC-3064 Phase 3 (E5): the wizard Esc-close path (guard release,
        // error-only local close, cancel dispatch) lives in the launch
        // wizard surface; it preventDefaults and returns true when the
        // wizard modal consumed the event.
        if (handleWizardEscapeKeydown(event)) {
          return;
        }
        if (cloneProjectModal && cloneProjectModal.classList.contains("open")) {
          closeCloneProjectModal();
          event.preventDefault();
          return;
        }
        // SPEC-3064 Phase 3 (E7): the migration-modal Esc path (Accept-only
        // swallow at the confirm stage, error-stage dismissal without
        // flipping migration_pending) lives in the project shell surface; it
        // preventDefaults and returns true when the modal consumed the
        // event.
        if (handleMigrationModalEscape(event)) {
          return;
        }
        // SPEC #3206 — Esc leaves the Notifications screen. In a split view
        // the key belongs to the pane in use.
        if (notificationCenter.isOpen() && splitSurfaces.activeSurface() === "notifications") {
          notificationCenter.close();
          event.preventDefault();
          return;
        }
        // SPEC-2017 US-9 — Esc dismisses the Kanban Drawer. Checked
        // through the shared modal Escape path.
        const kanbanDrawer = document.getElementById("kanban-drawer");
        if (kanbanDrawer && kanbanDrawer.dataset.open === "true") {
          closeKanbanDrawer();
          event.preventDefault();
          return;
        }
      });
      // SPEC-2008 Phase 24 / T-187: host resize must fan out `fitTerminal
      // (persist=true)` to every visible terminal so xterm cols/rows stay
      // aligned with the viewport and `UpdateTerminalGrid` reaches the
      // backend PTY. The fan-out lives in `terminal-viewport-reflow.js`
      // so the behavior is exercised by linkedom unit tests rather than
      // only source-string contract.
      attachHostResizeReflow({
        window,
        terminalIds: () => terminalMap.keys(),
        canRefreshViewport: canRefreshTerminalViewport,
        fitTerminal: scheduleTerminalFit,
      });
      observeTerminalFontMetricsReady({
        fontsReady: document.fonts?.ready,
        terminalIds: () => terminalMap.keys(),
        canRefresh: canRefreshTerminalViewport,
        scheduleFit: scheduleTerminalFit,
        markPending: markTerminalViewportRefreshPending,
      });
      document.addEventListener("visibilitychange", (event) => {
        if (document.hidden) {
          return;
        }
        // Pane visibility notifications also use this event. Only a native
        // foreground event should discard the receive backlog; a hidden
        // event need not have reached this document before the restore.
        if (event.isTrusted) {
          if (socketReceiveDispatcher) socketReceiveDispatcher.resume();
          else if (socketProjectKey) connectSocket(true);
        }
        projectViewReadiness.visible();
        requestVisiblePmReports(true);
        rearmVisibleTerminalViewportRefreshes();
        resumeKnowledgeEventRefresh();
        refreshVisibleKnowledgeWindows();
      });
      document.addEventListener("visibilitychange", () => {
        landedMetric.clear();
        if (!document.hidden && worksHost) landedMetric.request();
      });
      window.addEventListener("pageshow", () => requestVisiblePmReports(true));
      // SPEC-2356 — bridge rail + hotkey commands into existing
      // surface dispatch. Each command either focuses an existing window or
      // creates a new one through the existing socket transport.

      function isSingletonSurfacePreset(preset) {
        const sessionPresets = new Set(["agent", "shell", "claude", "codex"]);
        return !sessionPresets.has(preset);
      }

      function normalizeSurfacePreset(preset) {
        if (preset === "branches" || preset === "workspace" || preset === "work") {
          return "issue";
        }
        if (preset === "spec") {
          return "issue";
        }
        if (preset === "issue_monitor") {
          return "issue";
        }
        return preset;
      }

      function openExistingSurfaceWindow(windowData) {
        focusWindowLocally(windowData.id);
        // Reuse the live view in the fixed layout.
        frameWindow(windowData.id, { animate: false });
      }

      function focusOrSpawnPreset(preset, { surfaceOwner = null, boardWork = null } = {}) {
        preset = normalizeSurfacePreset(preset);
        const allWindows = activeWorkspace().windows || [];
        const existing = isSingletonSurfacePreset(preset)
          ? allWindows.find((w) => normalizeSurfacePreset(w.preset) === preset
            && (w.surface_owner || null) === surfaceOwner)
          : null;
        if (existing) {
          openExistingSurfaceWindow(existing);
          return existing.id;
        }
        const message = {
          kind: "create_window",
          preset,
        };
        if (surfaceOwner) message.surface_owner = surfaceOwner;
        windowCatalogModel.update(state => ({ ...state, pendingSurface: {
          preset, surfaceOwner, boardWork, tabId: state.catalog.appState.active_tab_id,
        } }));
        frontendUnits.socketTransport.send(message);
        return null;
      }

      document.addEventListener("op:command", (event) => {
        const id = event.detail?.id;
        if (!id) return;
        switch (id) {
          case "pm-settings":
            // The shared PM settings controller owns this route. Keeping an
            // explicit arm prevents an "unknown" diagnostic without stopping
            // other command-bus observers.
            return;
          case "open-board":
            focusOrSpawnPreset("board");
            return;
          case "open-git":
            focusOrSpawnPreset("work");
            return;
          case "open-logs":
            focusOrSpawnPreset("logs");
            return;
          case "open-branches":
            openSurface("branches");
            return;
          case "open-profile":
            focusOrSpawnPreset("profile");
            return;
          case "open-index":
            focusOrSpawnPreset("index");
            return;
          case "open-issue-monitor":
            focusOrSpawnPreset("issue");
            send({ kind: "open_issue_monitor" });
            return;
          case "spawn-shell":
            focusOrSpawnPreset("shell");
            return;
          case "toggle-notifications":
            notificationCenter.toggle();
            return;
          case "theme-cycle": {
            const tm = window.__operatorShell?.themeManager;
            if (!tm) return;
            const cycle = { auto: "dark", dark: "light", light: "auto" };
            tm.setTheme(cycle[tm.getPreference()] ?? "auto");
            return;
          }
          case "open-help": {
            const overlay = document.getElementById("op-hotkey-overlay");
            if (overlay) {
              overlay.dataset.open = overlay.dataset.open === "true" ? "" : "true";
              overlay.setAttribute(
                "aria-hidden",
                overlay.dataset.open === "true" ? "false" : "true",
              );
            }
            return;
          }
          default:
            console.debug("op:command unknown id", id);
        }
      });

      function installPlaywrightTestBridge() {
        if (window.__gwtPlaywrightTestBridge !== true) {
          return;
        }
        if (window.__gwtPlaywrightTestBridgeInstalled === true) {
          return;
        }
        window.__gwtPlaywrightTestBridgeInstalled = true;
        window.addEventListener("__gwt_test_inject", (event) => {
          const detail = event && event.detail;
          if (!detail || typeof detail.kind !== "string") {
            return;
          }
          receive(detail);
        });
        window.addEventListener("__gwt_test_send", (event) => {
          const detail = event && event.detail;
          if (!detail || typeof detail.kind !== "string") {
            return;
          }
          send(detail);
        });
        window.__gwtPmSettingsTestApi = Object.freeze({
          mount(container) {
            pmSettingsPanel.mount(container);
          },
        });
        window.__gwtTerminalTestApi = Object.freeze({
          metrics(windowId) {
            const runtime = terminalMap.get(windowId);
            const terminal = runtime?.terminal;
            const buffer = terminal?.buffer?.active;
            const viewport = terminal?.element
              ?.parentElement
              ?.querySelector?.(".xterm-viewport");
            return {
              hasRuntime: Boolean(runtime),
              isReady: runtime?.isReady ?? null,
              readOnly: runtime?.readOnly ?? null,
              viewportRefreshPending: runtime?.viewportRefreshPending === true,
              snapshotAccepted: runtime?.playwrightSnapshotAccepted ?? 0,
              snapshotApplied: runtime?.playwrightSnapshotApplied ?? 0,
              snapshotPending: runtime?.snapshotWriteCoordinator?.shouldDeferOutput() ?? false,
              outputPending: (socketReceiveDispatcher?.pendingCount() ?? 0) > 0
                || terminalOutputBatcher.pendingCount(windowId) > 0
                || (runtime?.outputWrites ?? 0) > 0,
              cols: terminal?.cols ?? 0,
              rows: terminal?.rows ?? 0,
              baseY: buffer?.baseY ?? 0,
              viewportY: buffer?.viewportY ?? 0,
              bufferLength: buffer?.length ?? 0,
              domScrollTop: viewport?.scrollTop ?? 0,
              domScrollHeight: viewport?.scrollHeight ?? 0,
              domClientHeight: viewport?.clientHeight ?? 0,
            };
          },
          scrollToBottom(windowId) {
            const terminal = terminalMap.get(windowId)?.terminal;
            if (terminal && typeof terminal.scrollToBottom === "function") {
              terminal.scrollToBottom();
            }
          },
          // SPEC #1921 Phase 86 (#3813) T519: plain-text tail of a pane's
          // xterm buffer so live specs can assert on agent output without
          // scraping renderer DOM.
          bufferText(windowId, maxLines = 400) {
            const buffer = terminalMap.get(windowId)?.terminal?.buffer?.active;
            if (!buffer) {
              return "";
            }
            const lines = [];
            const start = Math.max(0, buffer.length - maxLines);
            for (let index = start; index < buffer.length; index += 1) {
              const line = buffer.getLine(index);
              if (line) {
                lines.push(line.translateToString(true));
              }
            }
            return lines.join("\n");
          },
          logicalBufferLines(windowId) {
            const buffer = terminalMap.get(windowId)?.terminal?.buffer?.active;
            if (!buffer) return { lines: [], scrollbackLineCount: 0 };
            const lines = [];
            const ends = [];
            for (let index = 0; index < buffer.length; index += 1) {
              const line = buffer.getLine(index);
              if (!line) continue;
              const text = line.translateToString(true);
              if (line.isWrapped && lines.length) {
                lines[lines.length - 1] += text;
              } else {
                lines.push(text);
              }
              ends[lines.length - 1] = index;
            }
            return {
              lines,
              scrollbackLineCount: ends.filter((end) => end < buffer.baseY).length,
            };
          },
        });
      }

      // Issue #7880 (design item 137): Works has no rail entry; a person opens
      // the terminal host from the Issue detail or the Agents screen. Specs of
      // the host itself, including native and managed browsers that cannot
      // install the test bridge before load, open it through the same
      // openSurface the split view selector reaches.
      window.__gwtSurfaceTestApi = Object.freeze({ open: surface => openSurface(surface) });
      frontendUnits.projectWorkspaceShell.renderAppState(appState);
      installPlaywrightTestBridge();
      frontendUnits.socketTransport.connect();
