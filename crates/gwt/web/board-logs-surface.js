// SPEC-3064 Phase 3 (E6c) — Board & Logs window surface extracted from
// app.js. Owns the per-window board/log state maps, the Work-id tracking
// that scopes the Board Work filter (currentProjectWorkspaceId /
// activeWorkProjectionWorkspaceIds), the board chat rendering (lanes,
// composer, mention notification, reply flow, history paging), the logs
// rendering (severity/process facets, unread jump), both window mounts,
// and the board_* / log_* receive() bodies. Pure movement from app.js:
// behavior, DOM output, and WS protocol are unchanged; the moved code
// keeps its original app.js indentation. Textual changes are limited to:
// in-module self-references through `*` /
// `*` became direct local calls,
// `activeWorkProjection` reads go through the injected
// getActiveWorkProjection accessor, and the mounts' focus_window sends go
// through sendWindowFocus.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - createNode: shared DOM helper owned by app.js.
// - windowMap: workspace window element map owned by app.js.
// - focusWindowLocally(windowId) / sendWindowFocus(windowId): focus paths.
// - focusOrSpawnPreset(preset): focus-or-spawn for Board origin jumps.
// - activeWorkspace() / activeProjectTab(): workspace accessors.
// - projectWindowContextById(windowId): owning project for per-window Logs.

// - getActiveWorkProjection(): read accessor for the active Work
//   projection (app.js owns the let).
// - boardAvatars(): the face of an agent by session or name, as
//   { version, find(entry) }; `version` changes when a face does.
// - askProjectManager(text): start a Home message with a quote (FR-044).
// - openIssue(number): show one issue's detail.
// - copyText(text): put text on the clipboard; resolves to whether it did.
import {
  applyBoardMentionNotificationFocus,
  BOARD_POST_TYPES,
  boardConsultText,
  boardEntryAuthorLabel,
  boardEntryMentionsSelf,
  boardEntryOriginActionLabel,
  boardEntryOriginLabel,
  boardEntryOriginSessionId,
  boardEntryPreview,
  boardEntryRecipients,
  boardPostType,
  boardWorkName,
  boardWorks,
  findBoardEntry,
  GENERAL_LANE_KEY,
  groupBoardThreads,
  mentionsForBoardSubmit,
  visibleBoardThreads,
} from "/board-surface.js";
import { createUiStateStore, defaultScheduleFrame } from "/ui-state-store.js";
import { mountIsland } from "/react/islands.js";

export function createBoardLogsSurface({
  send,
  createNode,
  windowMap,
  focusWindowLocally,
  pushAlertToast,
  sendWindowFocus,
  focusOrSpawnPreset,
  onOpenOriginAgent,
  activeWorkspace,
  activeProjectTab,
  projectWindowContextById,
  getActiveWorkProjection,
  boardAvatars = () => null,
  askProjectManager,
  openIssue,
  copyText,
  scheduleFrame = defaultScheduleFrame,
}) {
      const boardStateMap = new Map();
      const maxBoardEntries = 1000;
      const logStateMap = new Map();
      const maxLogEntries = 1000;
      // Retain only the latest plain-data receipt. Request settlement stays
      // synchronous, including stale-scope reloads and equal-valued errors.
      const logResponseModel = createUiStateStore(null);
      logResponseModel.subscribe(response => response, response => {
        if (!response) return;
        if (response.kind === "log_entry_appended") {
          appendLiveLogEntry(response.entry);
          return;
        }
        if (response.kind === "log_stream_gap") {
          // Issue #5016 AC-14: live appends were dropped in transit. Re-read
          // every open Logs slice. An in-flight read may predate the hole, so
          // it is followed by one more read instead of being replaced.
          for (const windowId of logStateMap.keys()) recoverLogGap(windowId);
          return;
        }
        const state = ensureLogState(response.windowId);
        if (!finishLogRequest(response.windowId)) return;
        if (response.kind === "log_error") {
          state.error = response.message;
          state.readsAlerts = false;
        } else {
          // Live appends still own a mutable local array; the receipt stays
          // immutable and detached from the caller's nested entry data.
          const entries = [...response.entries];
          const recovered = recordSnapshotAlerts(state, entries);
          state.unreadAlerts = state.readsAlerts ? 0 : state.unreadAlerts + recovered;
          state.readsAlerts = false;
          state.loaded = true;
          const open = state.entries.find((entry) => entry.id === state.selectedEntryId);
          state.entries = entries;
          state.error = "";
          // Snapshot ids differ from live ids; the jump falls back to the
          // latest alert.
          state.unreadEntryId = null;
          state.selectedEntryId = (open && (entries.find((entry) => entry.id === open.id)
            || entries.find((entry) => entry.timestamp === open.timestamp && entry.message === open.message)))?.id ?? null;
        }
        if (state.gapPending) recoverLogGap(response.windowId);
        renderLogs(response.windowId);
      });
      let pendingBoardEntryFocusId = null;
      const boardModel = createUiStateStore(null);
      boardModel.subscribe((snapshot) => snapshot, (snapshot) => {
        if (snapshot?.receipt) snapshot = applyBoardReceipt(snapshot.receipt);
        if (!snapshot) return;
        const state = ensureBoardState(snapshot.windowId);
        state.entries = snapshot.entries;
        if (snapshot.mentionEntry) {
          showBoardMentionNotification(snapshot.mentionEntry, snapshot.windowId);
        }
        renderBoard(snapshot.windowId);
        if (state.error) return;
        if (state.pendingLatestReload) {
          state.pendingLatestReload = false;
          requestBoard(snapshot.windowId, true);
        } else if (state.pendingFocusScroll && state.focusEntryId
          && !state.entries.some((entry) => entry.id === state.focusEntryId)
          && state.hasMoreBefore && !state.loadingOlder) {
          requestOlderBoardEntries(snapshot.windowId);
        }
      });

      function activeBoardWindowIds() {
        return (activeWorkspace().windows || [])
          .filter((windowData) => windowData.preset === "board")
          .map((windowData) => windowData.id);
      }

      function focusBoardWork(windowId, boardWork) {
        const state = ensureBoardState(windowId);
        pendingBoardEntryFocusId = null;
        state.focusEntryId = null;
        state.pendingFocusScroll = false;
        state.boardWork = boardWork;
        Object.assign(state, { audienceFilter: "selected_work", typeFilter: "", laneKey: null });
        if (!state.composerBody && !state.composerTitle) state.composerTarget = boardWork.ids[0];
        requestBoard(windowId, true);
        renderBoard(windowId);
      }

      function focusBoardEntry(entryId) {
        if (!entryId) {
          focusOrSpawnPreset("board");
          return;
        }
        pendingBoardEntryFocusId = entryId;
        for (const windowId of activeBoardWindowIds()) {
          const state = ensureBoardState(windowId);
          state.focusEntryId = entryId;
          state.pendingFocusScroll = true;
          Object.assign(state, { audienceFilter: "all", typeFilter: "", laneKey: null });
          if (
            !state.entries.some((entry) => entry.id === entryId) &&
            state.hasNewerEntries
          ) {
            requestBoard(windowId, true);
          } else if (
            !state.entries.some((entry) => entry.id === entryId) &&
            state.hasMoreBefore && !state.loadingOlder
          ) {
            requestOlderBoardEntries(windowId);
          }
          renderBoard(windowId);
        }
        focusOrSpawnPreset("board");
      }

      function ensureLogState(windowId) {
        if (!logStateMap.has(windowId)) {
          logStateMap.set(windowId, {
            entries: [],
            loading: false,
            pendingScope: null,
            gapPending: false,
            // A read the user caused marks alerts as read when it settles.
            readsAlerts: false,
            // The entries hold a snapshot of the current scope.
            loaded: false,
            // Every alert this window has received in the current scope.
            seenAlerts: new Set(),
            error: "",
            scope: "project",
            projectScope: projectWindowContextById(windowId)?.tab.project_scope || "",
            severity: "debug",
            query: "",
            // SPEC-2019 Amendment 2026-05-20 (Process facet) — AND-filter
            // by ProcessKind on top of severity + query. "" means "all".
            // Matches LogEvent.fields.kind injected by `spawn_logged`
            // summary events (target = "gwt.process.summary").
            processKind: "",
            selectedEntryId: null,
            copyResult: null,
            unreadAlerts: 0,
            unreadEntryId: null,
          });
        }
        return logStateMap.get(windowId);
      }

      function ensureBoardState(windowId) {
        if (!boardStateMap.has(windowId)) {
          boardStateMap.set(windowId, {
            entries: [],
            loading: false,
            submitting: false,
            error: "",
            replyParentId: null,
            // One unsent reply for each post it answers.
            replyDrafts: new Map(),
            composerType: "question",
            composerTitle: "",
            composerBody: "",
            pendingSubmit: null,
            hasMoreBefore: false,
            hasNewerEntries: false,
            oldestEntryId: null,
            loadingOlder: false,
            pendingSelfPostScroll: false,
            preserveBoardScrollPosition: false,
            shouldFollowBoardBottom: true,
            newEntriesAvailable: false,
            focusEntryId: null,
            pendingFocusScroll: false,
            // FR-040/041: the view is one scope of posts, and within "all"
            // either one post type or one Work (`laneKey`).
            audienceFilter: "all",
            typeFilter: "",
            laneKey: null,
            // FR-043: posts that arrived off screen. true still counts as
            // unread; false was seen and keeps its mark until the view changes.
            unread: new Map(),
            loaded: false,
            forYouUnread: 0,
            lastNotifiedMentionEntryId: null,
            currentWorkspaceId: currentProjectWorkspaceId,
          });
        }
        return boardStateMap.get(windowId);
      }

      // SPEC-2963 FR-030: per-project Board routing (provider/channel/tenant +
      // resolved routing), keyed by project_root. Populated by the
      // `project_board_config` backend event; read by the Board window's
      // destination chip + config popover.
      const boardConfigModel = createUiStateStore({});
      boardConfigModel.subscribeFrame(configs => configs, configs => {
        if (Object.keys(configs).length === 0) return;
        for (const windowId of activeBoardWindowIds()) {
          boardModel.update(() => ({ windowId, entries: ensureBoardState(windowId).entries }));
        }
      });
      let activeDestinationPopover = null;

      function boardDestinationLabel(config) {
        if (!config || !config.resolvedProvider) return "Board: …";
        if (config.resolvedProvider === "local") return "Board: Local";
        const name =
          config.resolvedProvider === "slack"
            ? "Slack"
            : config.resolvedProvider === "teams"
              ? "Teams"
              : config.resolvedProvider;
        const channel = config.resolvedChannel ? ` ${config.resolvedChannel}` : "";
        const warn = config.signedIn ? "" : " ⚠";
        return `Board: ${name}${channel}${warn}`;
      }

      // Short destination text for the chip (no "Board:" prefix; the gear icon
      // already signals this is the Board destination control).
      function boardDestinationText(config) {
        if (!config || !config.resolvedProvider) return "Not set";
        if (config.resolvedProvider === "local") return "Local";
        const name =
          config.resolvedProvider === "slack"
            ? "Slack"
            : config.resolvedProvider === "teams"
              ? "Teams"
              : config.resolvedProvider;
        const channel = config.resolvedChannel ? ` ${config.resolvedChannel}` : "";
        const warn = config.signedIn ? "" : " ⚠";
        return `${name}${channel}${warn}`;
      }

      function boardDestinationTitle(config) {
        const base = "Click to configure this project's Board destination.";
        if (!config || !config.resolvedProvider) return base;
        const source =
          config.resolvedSource === "project"
            ? "from this project's board.toml"
            : "inherited from global settings";
        const signedIn =
          config.resolvedProvider !== "local"
            ? config.signedIn
              ? " · signed in"
              : " · not signed in"
            : "";
        return `${boardDestinationLabel(config)} (${source})${signedIn}\n${base}`;
      }

      function closeBoardDestinationPopover() {
        if (activeDestinationPopover) {
          document.removeEventListener(
            "mousedown",
            activeDestinationPopover._onOutside,
            true,
          );
          document.removeEventListener(
            "keydown",
            activeDestinationPopover._onEsc,
            true,
          );
          activeDestinationPopover.remove();
          activeDestinationPopover = null;
        }
      }

      function openBoardDestinationPopover(anchorButton) {
        closeBoardDestinationPopover();
        const projectRoot = activeProjectTab()?.project_root || "";
        if (!projectRoot) return;
        const config = boardConfigModel.read()[projectRoot] || {};

        const pop = createNode("div", "board-destination-popover");

        const header = createNode("div", "board-destination-popover-header");
        const heads = createNode("div", "board-destination-popover-heads");
        heads.appendChild(
          createNode("div", "board-destination-popover-title", "Board destination"),
        );
        heads.appendChild(
          createNode(
            "div",
            "board-destination-popover-sub",
            "Where this project's Board posts go",
          ),
        );
        header.appendChild(heads);
        const closeBtn = createNode("button", "board-destination-popover-close", "✕");
        closeBtn.type = "button";
        closeBtn.setAttribute("aria-label", "Close");
        closeBtn.addEventListener("click", () => closeBoardDestinationPopover());
        header.appendChild(closeBtn);
        pop.appendChild(header);

        const labelWrap = (text, control, hint) => {
          const field = createNode("div", "board-destination-field");
          field.appendChild(createNode("label", "settings-label", text));
          field.appendChild(control);
          if (hint) field.appendChild(createNode("div", "settings-help", hint));
          pop.appendChild(field);
          return field;
        };

        const provSelect = document.createElement("select");
        provSelect.className = "settings-select";
        for (const [value, text] of [
          ["", "Inherit global"],
          ["local", "Local (offline)"],
          ["slack", "Slack"],
          ["teams", "Teams"],
        ]) {
          const option = document.createElement("option");
          option.value = value;
          option.textContent = text;
          provSelect.appendChild(option);
        }
        provSelect.value = config.provider || "";
        labelWrap(
          "Provider",
          provSelect,
          "Local keeps the Board offline. Slack and Teams share it with your team.",
        );

        const channelInput = document.createElement("input");
        channelInput.className = "settings-input";
        channelInput.type = "text";
        channelInput.value = config.channel || "";
        channelInput.placeholder = "Slack C0123… / Teams team_id/channel_id";
        const channelField = labelWrap("Channel", channelInput);

        const tenantInput = document.createElement("input");
        tenantInput.className = "settings-input";
        tenantInput.type = "text";
        tenantInput.value = config.tenant || "";
        tenantInput.placeholder = "team_id / tenant_id (optional)";
        const tenantField = labelWrap("Tenant", tenantInput);

        // SPEC-2963 FR-030: Channel / Tenant only apply to a remote provider.
        // Switching to Local hides them (and they are cleared on Save), so the
        // form reflects the selected provider.
        const syncProviderFields = () => {
          const remote = provSelect.value !== "local";
          channelField.style.display = remote ? "" : "none";
          tenantField.style.display = remote ? "" : "none";
        };
        provSelect.addEventListener("change", syncProviderFields);
        syncProviderFields();

        if (config.resolvedProvider) {
          const sourceText =
            config.resolvedSource === "project"
              ? "set for this project"
              : "from the global default";
          pop.appendChild(
            createNode(
              "div",
              "board-destination-popover-status",
              `Currently: ${boardDestinationText(config)} (${sourceText})`,
            ),
          );
        }
        if (config.message) {
          pop.appendChild(
            createNode("div", "board-destination-popover-hint", config.message),
          );
        }

        const actions = createNode("div", "board-destination-popover-actions");
        const cancelBtn = createNode("button", "text-button", "Cancel");
        cancelBtn.type = "button";
        cancelBtn.addEventListener("click", () => closeBoardDestinationPopover());
        const saveBtn = createNode("button", "wizard-button primary", "Save");
        saveBtn.type = "button";
        saveBtn.addEventListener("click", () => {
          // Local has no channel/tenant — clear them so they don't persist.
          const isLocal = provSelect.value === "local";
          send({
            kind: "update_project_board_config",
            project_root: projectRoot,
            provider: provSelect.value,
            channel: isLocal ? "" : channelInput.value.trim(),
            tenant: isLocal ? "" : tenantInput.value.trim(),
          });
          closeBoardDestinationPopover();
        });
        actions.appendChild(cancelBtn);
        actions.appendChild(saveBtn);
        pop.appendChild(actions);
        pop.appendChild(
          createNode(
            "div",
            "board-destination-popover-foot",
            "Saved to this repo's .gwt/work/board.toml — shared with your team.",
          ),
        );

        const rect = anchorButton.getBoundingClientRect();
        pop.style.position = "fixed";
        pop.style.top = `${Math.round(rect.bottom + 4)}px`;
        pop.style.left = `${Math.round(rect.left)}px`;
        pop.addEventListener("mousedown", (event) => event.stopPropagation());

        pop._onOutside = (event) => {
          if (!pop.contains(event.target) && event.target !== anchorButton) {
            closeBoardDestinationPopover();
          }
        };
        pop._onEsc = (event) => {
          if (event.key === "Escape") closeBoardDestinationPopover();
        };
        document.body.appendChild(pop);
        // The chip can sit at the right edge or low in the column: keep the popover inside the page.
        pop.style.top = `${Math.max(8, Math.round(Math.min(rect.bottom + 4, window.innerHeight - pop.offsetHeight - 8)))}px`;
        pop.style.left = "0";
        pop.style.left = `${Math.max(8, Math.round(Math.min(rect.left, window.innerWidth - pop.offsetWidth - 8)))}px`;
        activeDestinationPopover = pop;
        setTimeout(() => {
          document.addEventListener("mousedown", pop._onOutside, true);
          document.addEventListener("keydown", pop._onEsc, true);
        }, 0);
      }

      // SPEC-2963 FR-030: apply a `project_board_config` backend event to the
      // Board windows — refreshes the destination chip for the matching project.
      function applyProjectBoardConfigEventToBoard(event) {
        if (!event || !event.project_root) return;
        boardConfigModel.update(configs => ({ ...configs, [event.project_root]: {
          provider: event.provider || "",
          channel: event.channel || "",
          tenant: event.tenant || "",
          resolvedProvider: event.resolved_provider || "",
          resolvedSource: event.resolved_source || "",
          resolvedChannel: event.resolved_channel || "",
          signedIn: event.signed_in === true,
          message: event.message || "",
          discussion: event.discussion || null,
        } }));
      }

      // SPEC-2359 FR-098/101 + US-53: track every live assigned Work id for
      // the Board Work filter. Broadcast entries remain visible everywhere;
      // scoped entries match when their audience includes any active Work id.
      const WORK_ID_KEY_SEPARATOR = "\u001f";
      let currentProjectWorkspaceId = [];
      let currentProjectWorkspaceKey = "";
      let activeWorkProjectionWorkspaceIds = [];
      function uniqueWorkIds(values) {
        const ids = [];
        for (const value of values || []) {
          const id = String(value || "").trim();
          if (id && !ids.includes(id)) ids.push(id);
        }
        return ids;
      }
      function workIdsKey(ids) {
        return (ids || []).join(WORK_ID_KEY_SEPARATOR);
      }
      function cacheActiveWorkProjectionWorkspaceIds(projection) {
        activeWorkProjectionWorkspaceIds = uniqueWorkIds(
          Array.isArray(projection?.active_works)
            ? projection.active_works.map((work) => work?.id)
            : [],
        );
      }
      function deriveCurrentProjectWorkspaceIds(workspaceState) {
        if (activeWorkProjectionWorkspaceIds.length > 0) {
          return activeWorkProjectionWorkspaceIds;
        }
        const agents = workspaceState?.workspace?.agents
          || workspaceState?.agents
          || [];
        return uniqueWorkIds(
          agents
            .filter(
              (agent) =>
                String(agent?.affiliation_status || "").toLowerCase() === "assigned"
                && typeof agent?.workspace_id === "string"
                && agent.workspace_id.length > 0,
            )
            .map((agent) => agent.workspace_id),
        );
      }
      function syncCurrentProjectWorkspaceIds(nextIds) {
        const ids = Array.isArray(nextIds) ? nextIds : [];
        const nextKey = workIdsKey(ids);
        if (nextKey === currentProjectWorkspaceKey) {
          return false;
        }
        currentProjectWorkspaceId = ids;
        currentProjectWorkspaceKey = nextKey;
        refreshBoardCurrentWorkspaceId();
        return true;
      }
      function refreshBoardCurrentWorkspaceId() {
        for (const state of boardStateMap.values()) {
          state.currentWorkspaceId = currentProjectWorkspaceId;
        }
      }

      function normalizeLogSeverity(severity) {
        switch (String(severity || "").toLowerCase()) {
          case "error":
          case "warn":
          case "info":
          case "debug":
            return String(severity).toLowerCase();
          default:
            return "info";
        }
      }

      function logSeverityRank(severity) {
        switch (normalizeLogSeverity(severity)) {
          case "error":
            return 3;
          case "warn":
            return 2;
          case "info":
            return 1;
          default:
            return 0;
        }
      }

      function requestBoard(windowId, latest = false) {
        const state = ensureBoardState(windowId);
        if (latest && (state.loadingOlder || state.loading)) {
          state.pendingLatestReload = true;
          return;
        }
        if (state.loading) {
          return;
        }
        state.loading = true;
        state.resetToLatest = latest;
        state.error = "";
        send({
          kind: "load_board",
          id: windowId,
          all: state.audienceFilter !== "workspace",
        });
      }

      function resyncLogs(windowIds) {
        for (const windowId of windowIds) {
          const logs = logStateMap.get(windowId);
          if (!logs) continue;
          logs.loading = false;
          logs.pendingScope = null;
          requestLogs(windowId);
        }
      }

      function recoverLogGap(windowId) {
        const state = ensureLogState(windowId);
        if (state.loading) {
          state.gapPending = true;
          return;
        }
        requestLogs(windowId, true);
      }

      // An alert can reach the window twice, live and in a snapshot, in either
      // order. The copies have unrelated ids but share the timestamp that the
      // backend gave the event.
      const maxSeenAlerts = 10 * maxLogEntries;
      const logReaderSource = "gwt_core::logging::reader";

      function isLogAlert(entry) {
        return logSeverityRank(entry.severity) >= logSeverityRank("warn");
      }

      // Another scope shares neither rows nor read state with the previous one.
      function resetLogSlice(state) {
        state.entries = [];
        state.loaded = false;
        state.seenAlerts.clear();
        state.selectedEntryId = null;
        state.unreadAlerts = 0;
        state.unreadEntryId = null;
      }

      // Returns whether the alert is new to this window. The reader repeats its
      // notice after every read, with a new timestamp each time.
      function recordAlert(state, entry) {
        const key = entry.source === logReaderSource
          ? `${logReaderSource}|${entry.message}` : entry.timestamp;
        if (state.seenAlerts.has(key)) return false;
        state.seenAlerts.add(key);
        if (state.seenAlerts.size > maxSeenAlerts) {
          state.seenAlerts.delete(state.seenAlerts.values().next().value);
        }
        return true;
      }

      // Returns how many alerts of a snapshot are news. Without an earlier
      // snapshot, alerts older than the live entries are history, not news.
      function recordSnapshotAlerts(state, entries) {
        const time = (entry) => Date.parse(entry.timestamp) || 0;
        const since = state.loaded ? -Infinity
          : state.entries.length ? time(state.entries[0]) : Infinity;
        if (state.readsAlerts) {
          // A read the user asked for makes the reader's notice news again.
          for (const key of state.seenAlerts) {
            if (key?.startsWith(logReaderSource)) state.seenAlerts.delete(key);
          }
        }
        return entries.filter((entry) => isLogAlert(entry) && logMatchesScope(entry, state) &&
          recordAlert(state, entry) && time(entry) >= since).length;
      }

      function resyncBoardLogs(windowIds) {
        for (const windowId of windowIds) {
          const board = boardStateMap.get(windowId);
          if (board) {
            // A lost history reply cannot be merged safely with a later window.
            // Keep the draft until the recovered snapshot confirms the post.
            if (board.pendingSubmit) board.pendingSubmit.recovering = true;
            board.loading = false;
            board.loadingOlder = false;
            board.pendingLatestReload = false;
            requestBoard(windowId, true);
          }
          resyncLogs([windowId]);
        }
        const projectRoot = activeProjectTab()?.project_root;
        if (projectRoot && windowIds.some(windowId => boardStateMap.has(windowId))) {
          send({ kind: "get_project_board_config", project_root: projectRoot });
        }
      }

      function requestOlderBoardEntries(windowId) {
        const state = ensureBoardState(windowId);
        if (state.loading || state.loadingOlder || !state.hasMoreBefore) {
          return;
        }
        const beforeEntryId = state.oldestEntryId || state.entries[0]?.id || null;
        if (!beforeEntryId) {
          return;
        }
        state.loadingOlder = true;
        state.error = "";
        send({
          kind: "load_board_history",
          id: windowId,
          before_entry_id: beforeEntryId,
          limit: 50,
          all: state.audienceFilter !== "workspace",
        });
      }


      // A window that is in no tab right now has not moved to another project.
      function currentLogProjectScope(windowId, state) {
        return projectWindowContextById(windowId)?.tab.project_scope || state.projectScope;
      }

      function requestLogs(windowId, recoversGap = false) {
        const state = ensureLogState(windowId);
        // Also applies to a read already in flight: it answers this request.
        if (!recoversGap) state.readsAlerts = true;
        if (state.scope === "project") {
          const projectScope = currentLogProjectScope(windowId, state);
          if (projectScope !== state.projectScope) resetLogSlice(state);
          state.projectScope = projectScope;
        }
        if (state.loading) {
          return;
        }
        state.loading = true;
        state.gapPending = false;
        state.pendingScope = { scope: state.scope, projectScope: state.projectScope };
        state.error = "";
        send({
          kind: "load_logs",
          id: windowId,
          scope: state.scope,
        });
      }

      function finishLogRequest(windowId) {
        const state = ensureLogState(windowId);
        const pending = state.pendingScope;
        state.loading = false;
        state.pendingScope = null;
        // Scope changes coalesce behind the one in-flight request. Resolve
        // the owner again because another project can now be the active tab.
        const projectScope = currentLogProjectScope(windowId, state);
        if (pending && (pending.scope !== state.scope ||
          (state.scope === "project" && pending.projectScope !== projectScope))) {
          requestLogs(windowId);
          renderLogs(windowId);
          return false;
        }
        return true;
      }


      function boardTimestampLabel(value) {
        if (!value) {
          return "";
        }
        const date = new Date(value);
        if (Number.isNaN(date.getTime())) {
          return value;
        }
        return boardTimestampFormat.format(date);
      }
      // One formatter: toLocaleString builds a new one on every call.
      const boardTimestampFormat = new Intl.DateTimeFormat("en-US", {
        month: "short",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });

      function boardOriginActiveAgents() {
        const assigned = Array.isArray(getActiveWorkProjection()?.agents)
          ? getActiveWorkProjection().agents
          : [];
        const unassigned = Array.isArray(getActiveWorkProjection()?.unassigned_agents)
          ? getActiveWorkProjection().unassigned_agents
          : [];
        return assigned.concat(unassigned);
      }

      function openBoardOriginAgent(windowId, entry) {
        const originSessionId = boardEntryOriginSessionId(entry);
        if (!originSessionId) {
          return;
        }
        send({
          kind: "open_board_origin_agent",
          id: windowId,
          origin_session_id: originSessionId,
        });
        onOpenOriginAgent?.(originSessionId);
      }

      function logMatchesQuery(entry, query) {
        if (!query) {
          return true;
        }
        const haystacks = [
          entry.message,
          entry.source,
          entry.detail,
          JSON.stringify(entry.fields || {}),
        ];
        return haystacks.some((value) =>
          String(value || "").toLowerCase().includes(query),
        );
      }

      // Everything but the level, which also counts what each level would show.
      function matchingLogEntries(state) {
        const query = String(state.query || "").trim().toLowerCase();
        const processKind = String(state.processKind || "");
        return (state.entries || [])
          .filter(
            (entry) =>
              logMatchesScope(entry, state) &&
              logMatchesQuery(entry, query) &&
              logMatchesProcessKind(entry, processKind),
          )
          .slice()
          .reverse();
      }

      function logMatchesScope(entry, state) {
        const entryScope = String(entry?.project_scope || "");
        if (state.scope === "global") {
          return !entryScope;
        }
        return Boolean(state.projectScope) && entryScope === state.projectScope;
      }

      // SPEC-2019 Amendment 2026-05-20 — AND-combine the Process kind chip
      // with severity / keyword filters. When `processKind` is empty the
      // entry passes through; otherwise the entry must carry the matching
      // `kind` field in its `fields` map. `spawn_logged` summary events
      // emit the kind there (target = "gwt.process.summary").
      function logMatchesProcessKind(entry, processKind) {
        if (!processKind) {
          return true;
        }
        const fields = entry.fields || {};
        return String(fields.kind || "") === processKind;
      }

      function appendLiveLogEntry(entry) {
        for (const [windowId, state] of logStateMap.entries()) {
          if (!logMatchesScope(entry, state)) {
            continue;
          }
          state.entries.push(entry);
          if (state.entries.length > maxLogEntries) {
            state.entries = state.entries.slice(-maxLogEntries);
          }
          if (isLogAlert(entry) && recordAlert(state, entry)) {
            state.unreadAlerts += 1;
            state.unreadEntryId = entry.id;
          }
          scheduleLiveLogRender(windowId);
        }
      }

      // Issue #8121: a startup burst of live entries rebuilt the whole timeline
      // once per event and blocked the page for seconds. One frame renders it.
      const pendingLiveLogRenders = new Set();
      function scheduleLiveLogRender(windowId) {
        const scheduled = pendingLiveLogRenders.size > 0;
        pendingLiveLogRenders.add(windowId);
        if (scheduled) return;
        scheduleFrame(() => {
          const windowIds = [...pendingLiveLogRenders];
          pendingLiveLogRenders.clear();
          for (const id of windowIds) renderLogs(id);
        });
      }

      function clearLogFilters(state) {
        Object.assign(state, { severity: "debug", processKind: "", query: "" });
      }

      function jumpToUnreadLogs(windowId) {
        const state = ensureLogState(windowId);
        const unreadEntry =
          (state.unreadEntryId &&
            state.entries.find((entry) => entry.id === state.unreadEntryId)) ||
          [...state.entries]
            .reverse()
            .find((entry) => logSeverityRank(entry.severity) >= logSeverityRank("warn"));
        if (unreadEntry) {
          state.selectedEntryId = unreadEntry.id;
          state.revealSelected = true;
          if (!matchingLogEntries(state).includes(unreadEntry)
            || logSeverityRank(unreadEntry.severity) < logSeverityRank(state.severity)) clearLogFilters(state);
        }
        state.unreadAlerts = 0;
        state.unreadEntryId = null;
        renderLogs(windowId);
      }

      function renderLogs(windowId, mountBody) {
        const state = logStateMap.get(windowId);
        if (!state || (!state.logsIsland && !mountBody)) return;
        const matchingEntries = matchingLogEntries(state);
        const entries = matchingEntries.filter(
          (entry) => logSeverityRank(entry.severity) >= logSeverityRank(state.severity));
        // FR-015: the open record stays where it is while newer ones arrive.
        const openRow = () => windowMap.get(windowId)?.querySelector(".logs-entry.selected");
        const openTop = state.logsIsland && openRow()?.getBoundingClientRect().top;

        const props = {
          ...state.controls,
          total: state.entries.length,
          error: state.error,
          unreadAlerts: state.unreadAlerts,
          scope: state.scope,
          severity: state.severity,
          levelCounts: Object.fromEntries(["debug", "info", "warn", "error"].map((level) => [level,
            matchingEntries.filter((entry) => logSeverityRank(entry.severity) >= logSeverityRank(level)).length])),
          processKind: state.processKind,
          query: state.query,
          entries,
          selectedEntryId: state.selectedEntryId,
          copyResult: state.copyResult,
          loading: state.loading,
          normalizeSeverity: normalizeLogSeverity,
        };
        if (state.logsIsland) state.logsIsland.update(props);
        else state.logsIsland = mountIsland("logs-window", mountBody, props);
        const row = openRow();
        if (row && state.revealSelected) {
          row.scrollIntoView?.({ block: "center" });
          row.querySelector(".logs-entry-main").focus({ preventScroll: true });
        } else if (row && openTop != null) {
          row.closest(".logs-timeline").scrollTop += row.getBoundingClientRect().top - openTop;
        }
        state.revealSelected = false;
      }

      // SPEC-2959: the known Work lanes available to the Board, derived from
      // the active Work projection. Used for lane labels and the composer
      // "To:" selector.
      function boardLaneWorkspaces(state) {
        const works = Array.isArray(getActiveWorkProjection()?.active_works)
          ? getActiveWorkProjection().active_works
          : [];
        const result = [];
        const selected = state.boardWork?.ids[0];
        const child = selected && !works.some(work => work.id === selected)
          && works.flatMap(work => work.works || []).find(work => work.id === selected);
        for (const work of child ? [...works, child] : works) {
          const id = String(work?.id || "").trim();
          if (!id) continue;
          const agents = Array.isArray(work?.agents) ? work.agents : [];
          const titleSummary =
            agents.map((agent) => String(agent?.title_summary || "").trim()).find(Boolean) || "";
          const branch =
            String(work?.branch || "").trim() ||
            agents.map((agent) => String(agent?.branch || "").trim()).find(Boolean) ||
            "";
          result.push({
            id,
            titleSummary,
            title: String(work?.title || "").trim(),
            branch,
            issueNumbers: Array.isArray(work?.linked_issue_numbers) ? work.linked_issue_numbers : [],
            lifecycle: String(work?.lifecycle_stage || work?.lifecycle_state || "").trim(),
          });
        }
        return result;
      }

      // Names, issues and live agents of the Works arrive after the posts and
      // change on their own. Draw the Board again only when one of them did.
      let boardWorksKey = "";
      function refreshBoardWorks() {
        const key = JSON.stringify([boardLaneWorkspaces({}),
          boardOriginActiveAgents().map((agent) => [agent?.session_id, Boolean(agent?.window_id)])]);
        if (key === boardWorksKey) return;
        boardWorksKey = key;
        for (const [windowId, state] of boardStateMap) if (state.toolbarIsland) renderBoard(windowId);
      }

      // SPEC-2959 FR-018: resolve the composer "To:" value. An explicit, still
      // valid selection wins; otherwise default to the active Work, else General.
      function boardComposerTarget(state) {
        const ids = new Set(boardLaneWorkspaces(state).map((work) => work.id));
        const explicit = state?.composerTarget;
        if (explicit === GENERAL_LANE_KEY) return GENERAL_LANE_KEY;
        if (explicit && ids.has(explicit)) return explicit;
        const active = Array.isArray(currentProjectWorkspaceId)
          ? currentProjectWorkspaceId.find((id) => ids.has(id))
          : null;
        return active || GENERAL_LANE_KEY;
      }

      // FR-042: a reply goes to the same Work as the post it answers.
      function submitBoardEntry(windowId, reply = false) {
        const state = ensureBoardState(windowId);
        if (state.submitting) return;
        const parentId = reply ? state.replyParentId : null;
        const parent = reply ? findBoardEntry(state, parentId) : null;
        const body = (reply ? state.replyDrafts.get(parentId) || "" : state.composerBody).trim();
        if (!body || (reply && !parent)) return;
        // SPEC-2963: optional post title/subject.
        const title = reply ? "" : (state.composerTitle || "").trim();
        state.loading = true;
        state.submitting = true;
        state.error = "";
        state.pendingSubmit = {
          body,
          title,
          parentId,
          existingEntryIds: new Set(state.entries.map((entry) => entry.id)),
        };
        // SPEC-2959 FR-018..021: Everyone → broadcast (empty audience); a Work
        // id pins the post to that Work.
        const target = reply ? parent.audience?.[0] || GENERAL_LANE_KEY : boardComposerTarget(state);
        const broadcast = target === GENERAL_LANE_KEY;
        send({
          kind: "post_board_entry",
          id: windowId,
          entry_kind: reply ? "status" : BOARD_POST_TYPES.find((type) => type.id === state.composerType).kind,
          body,
          title: title || null,
          parent_id: parentId,
          topics: [],
          owners: [],
          mentions: reply ? mentionsForBoardSubmit(state) : [],
          target_workspace: broadcast ? null : target,
          broadcast,
        });
        renderBoard(windowId);
      }

      // Keep only what the view needs from the server: the active Works are the
      // one narrower read. The newest post is shown, and seen marks go away.
      function setBoardView(windowId, view) {
        const state = ensureBoardState(windowId);
        const readAll = state.audienceFilter !== "workspace";
        Object.assign(state, { audienceFilter: "all", typeFilter: "", laneKey: null, focusEntryId: null }, view);
        for (const [id, isNew] of state.unread) if (!isNew) state.unread.delete(id);
        state.pendingBottomScroll = true;
        if (readAll !== (state.audienceFilter !== "workspace")) {
          state.error = "";
          requestBoard(windowId);
        }
        renderBoard(windowId);
      }

      // FR-043: posts that are on the screen are read. Returns whether any was.
      function readVisibleBoardPosts(state, timeline, scroller) {
        if (document.visibilityState === "hidden" || ![...state.unread.values()].includes(true)) return false;
        const view = scroller.getBoundingClientRect();
        let read = false;
        for (const card of timeline.querySelectorAll('[data-unread="new"]')) {
          const { top, bottom, height } = card.querySelector(".board-message-meta").getBoundingClientRect();
          if (height > 0 && bottom > view.top && top < view.bottom) {
            state.unread.set(card.dataset.boardEntryId, false);
            read = true;
          }
        }
        return read;
      }

      function forceBoardScrollToBottom(scroller) {
        scroller.scrollTop = scroller.scrollHeight;
      }

      function preserveBoardScrollPosition(scroller, previousScrollTop, previousScrollHeight) {
        const delta = scroller.scrollHeight - previousScrollHeight;
        scroller.scrollTop = previousScrollTop + Math.max(0, delta);
      }

      function mergeBoardEntries(existingEntries, incomingEntries) {
        const merged = (existingEntries || []).slice();
        const byId = new Map(merged.map((entry) => [entry.id, entry]));
        const compare = (left, right) => {
          const leftKey = String(left.created_at || left.updated_at || "");
          const rightKey = String(right.created_at || right.updated_at || "");
          const leftId = String(left.id || ""), rightId = String(right.id || "");
          return (leftKey > rightKey ? 1 : leftKey < rightKey ? -1 : 0)
            || (leftId > rightId ? 1 : leftId < rightId ? -1 : 0);
        };
        for (const entry of incomingEntries || []) {
          if (!entry.id) continue;
          const previous = byId.get(entry.id);
          if (previous) {
            if (JSON.stringify(previous) === JSON.stringify(entry)) continue;
            merged.splice(merged.indexOf(previous), 1);
          }
          // The common live push appends at the end; edits and late arrivals
          // use a binary insertion without sorting the retained history.
          let low = 0, high = merged.length;
          while (low < high) {
            const middle = (low + high) >>> 1;
            if (compare(merged[middle], entry) <= 0) low = middle + 1;
            else high = middle;
          }
          merged.splice(low, 0, entry);
          byId.set(entry.id, entry);
        }
        return merged;
      }

      // SPEC #3206 — board-mention notice rendered through the shared alerts
      // stack (singleton via id, 8s auto-dismiss, whole-card jumps to the entry).
      function showBoardMentionNotification(entry, windowId) {
        if (!entry?.id || typeof pushAlertToast !== "function") return;
        pushAlertToast({
          id: "board-mention",
          level: "info",
          title: `Board reply for you - ${boardEntryPreview(entry)}`,
          dismissible: false,
          timeoutMs: 8000,
          onActivate: () => {
            const state = ensureBoardState(windowId);
            applyBoardMentionNotificationFocus(state, entry.id);
            focusBoardEntry(entry.id);
          },
        });
      }

      function handleBoardHookEvent(event) {
        const hookEvent = event.event;
        if (!hookEvent || hookEvent.kind !== "coordination_event") {
          return;
        }
        const activeTab = activeProjectTab();
        if (!activeTab) {
          return;
        }
        if (hookEvent.project_root && hookEvent.project_root !== activeTab.project_root) {
          return;
        }
        for (const windowData of activeWorkspace().windows || []) {
          if (windowData.preset !== "board") {
            continue;
          }
          const state = ensureBoardState(windowData.id);
          if (!state.loading) {
            requestBoard(windowData.id);
          }
          renderBoard(windowData.id);
        }
      }

      const timelineLabels = {
        author: boardEntryAuthorLabel, recipients: boardEntryRecipients,
        mentionsSelf: boardEntryMentionsSelf, preview: boardEntryPreview,
        origin: boardEntryOriginLabel, time: boardTimestampLabel, type: boardPostType,
        avatar: (entry) => boardAvatars()?.find(entry)
          || { glyph: Array.from(boardEntryAuthorLabel(entry).trim() || "?")[0] },
      };

      function renderBoard(windowId) {
        const element = windowMap.get(windowId);
        if (!element) {
          return;
        }
        const body = element.querySelector(".window-body");
        if (!body) {
          return;
        }
        const state = ensureBoardState(windowId);
        const toolbar = body.querySelector(".board-toolbar");
        const worksPane = body.querySelector(".board-works");
        const timeline = body.querySelector(".board-timeline");
        const composer = body.querySelector(".board-composer-pane");
        if (!toolbar || !worksPane || !timeline || !composer) return;
        if (pendingBoardEntryFocusId && !state.focusEntryId) {
          state.focusEntryId = pendingBoardEntryFocusId;
          state.pendingFocusScroll = true;
        }
        state.currentWorkspaceId = currentProjectWorkspaceId;

        const workspaces = boardLaneWorkspaces(state);
        const known = new Set(state.entries.map((entry) => entry.id));
        for (const id of state.unread.keys()) if (!known.has(id)) state.unread.delete(id);
        state.threads = groupBoardThreads(state.entries, state.threads);
        const works = boardWorks(state.threads, { workspaces, unread: state.unread });
        const threads = visibleBoardThreads(state.threads, state, { works });
        const config = boardConfigModel.read()[activeProjectTab()?.project_root || ""];
        const toolbarProps = {
          status: {
            error: state.error, loading: state.loading, submitting: state.submitting,
            loadingOlder: state.loadingOlder,
          },
          types: BOARD_POST_TYPES,
          filter: state.audienceFilter,
          typeFilter: state.typeFilter,
          narrowed: state.audienceFilter !== "all" || Boolean(state.laneKey),
          count: `${state.entries.length}${state.hasMoreBefore || state.hasNewerEntries ? "+" : ""}`,
          unread: state.forYouUnread,
          onRefresh() {
            state.error = "";
            requestBoard(windowId);
            const projectRoot = activeProjectTab()?.project_root;
            if (projectRoot) send({ kind: "get_project_board_config", project_root: projectRoot });
            renderBoard(windowId);
          },
          onForYou() {
            state.forYouUnread = 0;
            setBoardView(windowId, { audienceFilter: "for_you" });
          },
          onAll: () => setBoardView(windowId, {}),
          onType: (typeFilter) => setBoardView(windowId, { typeFilter }),
        };
        if (state.toolbarIsland) state.toolbarIsland.update(toolbarProps);
        else state.toolbarIsland = mountIsland("board-toolbar", toolbar, toolbarProps);

        const worksProps = {
          works: works.map(({ threads: own, ...work }) => ({ ...work, name: boardWorkName(work) })),
          selected: state.laneKey || (state.audienceFilter === "workspace" ? "active"
            : state.audienceFilter === "selected_work" ? "selected_work" : "all"),
          selectedTitle: state.boardWork?.title || "This work",
          destination: {
            text: boardDestinationText(config),
            title: boardDestinationTitle(config),
            provider: config?.resolvedProvider || "",
            signedIn: config && config.resolvedProvider !== "local" ? String(!!config.signedIn) : "",
            discussion: config?.discussion || null,
          },
          onDestination: openBoardDestinationPopover,
          onSelect(key) {
            if (key === "active") setBoardView(windowId, { audienceFilter: "workspace" });
            else if (key === "selected_work") setBoardView(windowId, { audienceFilter: "selected_work" });
            else {
              const lane = key === "all" || key === state.laneKey ? null : key;
              // A post written while one Work is shown goes to that Work.
              if (lane && !state.composerBody && !state.composerTitle) state.composerTarget = lane;
              setBoardView(windowId, { laneKey: lane });
            }
          },
        };
        if (state.worksIsland) state.worksIsland.update(worksProps);
        else state.worksIsland = mountIsland("board-works", worksPane, worksProps);

        // The actual scroll viewport is `.board-timeline-scroll`, the
        // parent wrapper that has `overflow: auto`. Reading scrollTop /
        // scrollHeight off `.board-timeline` returns 0/wrong values
        // because `.board-timeline` itself is sized to its content.
        const scroller = timeline.parentElement;
        const stickyBottomThreshold = 64;
        const previousScrollTop = scroller ? scroller.scrollTop : 0;
        const previousScrollHeight = scroller ? scroller.scrollHeight : 0;
        const previousScrollMax = scroller
          ? scroller.scrollHeight - scroller.clientHeight
          : 0;
        // While another screen covers the Board it keeps what it followed.
        const shouldFollowBoardBottom = scroller && !scroller.clientHeight
          ? state.shouldFollowBoardBottom
          : !scroller ||
          previousScrollMax <= 0 ||
          previousScrollMax - previousScrollTop <= stickyBottomThreshold;
        state.shouldFollowBoardBottom = shouldFollowBoardBottom;
        const scrollAnchor = !shouldFollowBoardBottom && scroller
          ? Array.from(timeline.querySelectorAll("[data-board-entry-id]")).find(
            (card) => card.getBoundingClientRect().bottom > scroller.getBoundingClientRect().top,
          )
          : null;
        const anchorTop = scrollAnchor?.getBoundingClientRect().top;
        if (scroller && scroller.dataset.boardScrollBound !== "true") {
          scroller.dataset.boardScrollBound = "true";
          scroller.addEventListener("scroll", () => {
            const scrollMax = scroller.scrollHeight - scroller.clientHeight;
            const isNearBottom =
              scrollMax <= 0 || scrollMax - scroller.scrollTop <= stickyBottomThreshold;
            state.shouldFollowBoardBottom = isNearBottom;
            if (isNearBottom) {
              state.newEntriesAvailable = false;
            }
            if (scroller.scrollTop <= 48) {
              requestOlderBoardEntries(windowId);
            }
            if (readVisibleBoardPosts(state, timeline, scroller)) renderBoard(windowId);
          });
          // Coming back to the Board shows, and so reads, what arrived meanwhile.
          if (globalThis.IntersectionObserver) new IntersectionObserver((changes) => {
            if (!changes.at(-1).isIntersecting) return;
            if (state.shouldFollowBoardBottom) forceBoardScrollToBottom(scroller);
            if (readVisibleBoardPosts(state, timeline, scroller)) renderBoard(windowId);
          }).observe(scroller);
        }

        if (state.renderedTimeline !== timeline) {
          state.timelineIsland?.unmount();
          state.timelineIsland = null;
          state.renderedTimeline = timeline;
          state.timelineActions = {
            jumpToPost: focusBoardEntry,
            origin: entry => openBoardOriginAgent(windowId, entry),
            older: () => requestOlderBoardEntries(windowId),
            latest() {
              requestBoard(windowId, true);
              renderBoard(windowId);
            },
            reply(id) {
              state.replyParentId = id;
              renderBoard(windowId);
              body.querySelector(".board-reply-textarea")?.focus();
            },
            replyDraft: (id, text) => state.replyDrafts.set(id, text),
            submitReply: () => submitBoardEntry(windowId, true),
            showAll: () => setBoardView(windowId, {}),
            // FR-043: the first post that arrived while you read older ones.
            showNew() {
              const card = timeline.querySelector('[data-unread="new"]');
              if (card) {
                state.focusEntryId = card.dataset.boardEntryId;
                state.pendingFocusScroll = true;
              } else {
                // Posts that came while older ones were read are not loaded yet.
                if (state.hasNewerEntries) requestBoard(windowId, true);
                state.pendingBottomScroll = true;
              }
              state.newEntriesAvailable = false;
              renderBoard(windowId);
            },
            ...(askProjectManager && { consult: entry => askProjectManager(boardConsultText(entry)) }),
            ...(openIssue && { openIssue }),
          };
        }
        const agents = boardOriginActiveAgents();
        const workOf = new Map(works.flatMap((work) => work.threads.map((thread) => [thread.id, work])));
        const props = {
          threads: threads.map((thread) => ({ thread, work: workOf.get(thread.id) })),
          unread: state.unread,
          originActions: new Map(threads.map(({ root }) => [root.id, boardEntryOriginActionLabel(root, agents)])),
          avatarVersion: boardAvatars()?.version,
          focusId: state.focusEntryId,
          replyTo: state.replyParentId ? findBoardEntry(state, state.replyParentId) : null,
          replyDraft: state.replyDrafts.get(state.replyParentId) || "",
          submitting: state.submitting,
          loading: state.loading, loadingOlder: state.loadingOlder,
          empty: state.entries.length === 0 ? "board"
            : state.audienceFilter === "for_you" ? "for_you" : state.typeFilter ? "type" : "work",
          hasMoreBefore: state.hasMoreBefore, hasNewerEntries: state.hasNewerEntries,
          newEntriesAvailable: state.newEntriesAvailable,
          actions: state.timelineActions, labels: timelineLabels,
        };
        if (state.timelineIsland) state.timelineIsland.update(props);
        else state.timelineIsland = mountIsland("board-timeline", timeline, props);

        const focusTarget = state.pendingFocusScroll && timeline.querySelector(".focus-target");
        if (scroller) {
          if (focusTarget && state.pendingFocusScroll) {
            focusTarget.scrollIntoView({ block: "center" });
            focusTarget.focus({ preventScroll: true });
            state.pendingFocusScroll = false;
            pendingBoardEntryFocusId = null;
          } else if (state.pendingSelfPostScroll || state.pendingBottomScroll) {
            forceBoardScrollToBottom(scroller);
            state.pendingSelfPostScroll = false;
            state.pendingBottomScroll = false;
            state.newEntriesAvailable = false;
          } else if (scrollAnchor?.isConnected) {
            scroller.scrollTop += scrollAnchor.getBoundingClientRect().top - anchorTop;
            state.preserveBoardScrollPosition = false;
          } else if (state.preserveBoardScrollPosition) {
            preserveBoardScrollPosition(scroller, previousScrollTop, previousScrollHeight);
            state.preserveBoardScrollPosition = false;
          } else if (shouldFollowBoardBottom) {
            forceBoardScrollToBottom(scroller);
            state.newEntriesAvailable = false;
          } else {
            scroller.scrollTop = previousScrollTop;
          }
        }

        if (state.renderedComposer !== composer) {
          state.composerIsland?.unmount();
          state.composerIsland = null;
          state.renderedComposer = composer;
        }
        const composerProps = {
          types: BOARD_POST_TYPES,
          works: workspaces.map((work) => ({ id: work.id, label: [
            ...work.issueNumbers.map((number) => `#${number}`),
            work.titleSummary || work.title || work.branch || work.id,
          ].join(" ") })),
          generalKey: GENERAL_LANE_KEY,
          target: boardComposerTarget(state),
          submitting: state.submitting,
          onTarget: value => {
            composerProps.target = value;
            state.composerTarget = value;
            renderComposer();
          },
          onType: value => { state.composerType = value; renderComposer(); },
          onTitle: value => { state.composerTitle = value; renderComposer(); },
          onBody: value => { state.composerBody = value; renderComposer(); },
          onSubmit: () => submitBoardEntry(windowId),
        };
        // Keep controlled input edits local to the composer, without rerendering the timeline.
        function renderComposer() {
          const next = {
            ...composerProps,
            type: state.composerType,
            title: state.composerTitle || "",
            body: state.composerBody,
          };
          if (state.composerIsland) state.composerIsland.update(next);
          else state.composerIsland = mountIsland("board-composer", composer, next);
        }
        renderComposer();
        if (scroller && readVisibleBoardPosts(state, timeline, scroller)) renderBoard(windowId);
      }
      function mountBoardWindow(windowData, body) {
          const state = ensureBoardState(windowData.id);
          for (const island of ["toolbarIsland", "worksIsland"]) {
            state[island]?.unmount();
            state[island] = null;
          }
          body.innerHTML = `
            <div class="board-root">
              <div class="board-layout">
                <div class="board-chat-shell">
                  <div class="board-toolbar"></div>
                  <div class="board-timeline-scroll board-scroll-surface workspace-scroll">
                    <div class="board-timeline"></div>
                  </div>
                  <div class="board-composer-bar">
                    <div class="board-composer-pane"></div>
                  </div>
                </div>
                <aside class="board-works" aria-label="Posts by work"></aside>
              </div>
            </div>
          `;
          body.addEventListener("mousedown", () => {
            focusWindowLocally(windowData.id);
            sendWindowFocus(windowData.id);
          });
          const projectRoot = activeProjectTab()?.project_root || "";
          if (projectRoot && !Object.hasOwn(boardConfigModel.read(), projectRoot)) {
            send({ kind: "get_project_board_config", project_root: projectRoot });
          }
          if (state.entries.length === 0 && !state.loading && !state.error) {
            requestBoard(windowData.id);
          }
          renderBoard(windowData.id);
          return;
      }

      function mountLogsWindow({ id }, body) {
        const state = ensureLogState(id);
        state.logsIsland?.unmount();
        state.logsIsland = null;
        state.controls = {
          onFocusWindow() {
            focusWindowLocally(id);
            sendWindowFocus(id);
          },
          onRefresh(event) {
            event.stopPropagation();
            state.error = "";
            requestLogs(id);
            renderLogs(id);
          },
          onUnread(event) {
            event.stopPropagation();
            jumpToUnreadLogs(id);
          },
          onScope(scope) {
            state.scope = scope;
            resetLogSlice(state);
            state.error = "";
            requestLogs(id);
            renderLogs(id);
          },
          onSeverity(severity) {
            state.severity = severity;
            renderLogs(id);
          },
          onProcessKind(processKind) {
            state.processKind = processKind;
            renderLogs(id);
          },
          onQuery(query) {
            state.query = query;
            renderLogs(id);
          },
          onClearFilters() {
            clearLogFilters(state);
            renderLogs(id);
          },
          onCopy: copyText && (async (entry, text) => {
            state.copyResult = { id: entry.id, done: await copyText(text) };
            renderLogs(id);
          }),
          onSelect(entry) {
            state.selectedEntryId = state.selectedEntryId === entry.id ? null : entry.id;
            if (logSeverityRank(entry.severity) >= logSeverityRank("warn")) {
              state.unreadAlerts = 0;
              state.unreadEntryId = null;
            }
            renderLogs(id);
          },
        };
        if (state.entries.length === 0 && !state.loading && !state.error) {
          requestLogs(id);
        }
        renderLogs(id, body);
      }

      // The shared model owns each response before request settlement, merging
      // and rendering. Typed rows remain store-owned across settings updates;
      // only the merged outer list needs freezing after derivation.
      // Keep settlement synchronous with the receive FIFO.
      function applyBoardReceipt(event) {
        switch (event.kind) {
          case "board_entries": {
            const state = ensureBoardState(event.id);
            const incomingEntries = event.entries;
            const existingEntryIds = new Set(state.entries.map((entry) => entry.id));
            const incomingEntryIds = new Set(incomingEntries.map((entry) => entry.id));
            const retainedHistory = state.entries.some(
              (entry) => Boolean(entry.id) && !incomingEntryIds.has(entry.id),
            );
            const addedEntry = incomingEntries.some(
              (entry) => Boolean(entry.id) && !existingEntryIds.has(entry.id),
            );
            const addressedEntry = incomingEntries.find(
              (entry) =>
                Boolean(entry.id) &&
                !existingEntryIds.has(entry.id) &&
                boardEntryMentionsSelf(entry),
            );
            const newestAt = String(state.entries.at(-1)?.created_at || "");
            const pendingSubmit = state.pendingSubmit;
            const postedEntry = pendingSubmit
              && incomingEntries.find((entry) => {
                const parentId = entry.parent_id || null;
                return Boolean(entry.id)
                  && !pendingSubmit.existingEntryIds.has(entry.id)
                  && parentId === pendingSubmit.parentId
                  && String(entry.author_kind || "").toLowerCase() === "user"
                  && String(entry.body || "").trim() === pendingSubmit.body;
              });
            const completedSubmit = Boolean(postedEntry);
            const unconfirmedSubmit = pendingSubmit?.recovering && !completedSubmit;
            // Preserve the requested cursor until its page arrives. Evicting it
            // for a live push would leave a hole between history and this window.
            if (state.loadingOlder && addedEntry) state.hasNewerEntries = true;
            const acceptedEntries = state.hasNewerEntries && !state.resetToLatest
              ? incomingEntries.filter((entry) => existingEntryIds.has(entry.id))
              : incomingEntries;
            const merged = mergeBoardEntries(state.resetToLatest ? [] : state.entries, acceptedEntries);
            const evicted = merged.length > maxBoardEntries;
            state.entries = Object.freeze(merged.slice(-maxBoardEntries));
            state.hasMoreBefore = evicted || (retainedHistory && !state.resetToLatest
              ? state.hasMoreBefore
              : Boolean(event.has_more_before));
            if (state.resetToLatest) state.hasNewerEntries = false;
            state.resetToLatest = false;
            // FR-043: news is what came after the newest post this window had.
            // A new thread at the bottom that is being followed is on screen.
            const onScreen = globalThis.document?.visibilityState !== "hidden"
              && windowMap.get(event.id)?.querySelector(".board-timeline-scroll")?.clientHeight > 0;
            for (const entry of state.loaded ? incomingEntries : []) {
              if (!entry.id || existingEntryIds.has(entry.id) || !(String(entry.created_at || "") > newestAt)
                || String(entry.author_kind || "").toLowerCase() === "user") continue;
              const followed = onScreen && state.shouldFollowBoardBottom && !entry.parent_id
                && visibleBoardThreads([{ id: entry.id, root: entry, replies: [] }], state).length > 0;
              if (!followed) state.unread.set(entry.id, true);
            }
            state.loaded = true;
            state.oldestEntryId = state.entries[0]?.id || null;
            if (
              state.replyParentId &&
              !state.entries.some((entry) => entry.id === state.replyParentId)
            ) {
              state.replyParentId = null;
            }
            if (completedSubmit) {
              if (pendingSubmit.parentId) {
                if ((state.replyDrafts.get(pendingSubmit.parentId) || "").trim() === pendingSubmit.body) {
                  state.replyDrafts.delete(pendingSubmit.parentId);
                  if (state.replyParentId === pendingSubmit.parentId) state.replyParentId = null;
                }
                state.focusEntryId = postedEntry.id;
                state.pendingFocusScroll = true;
              } else {
                if (state.composerBody.trim() === pendingSubmit.body) {
                  state.composerBody = "";
                }
                if ((state.composerTitle || "").trim() === (pendingSubmit.title || "")) {
                  state.composerTitle = "";
                }
                state.pendingSelfPostScroll = true;
                // The post must not disappear into a view that hides it.
                if (visibleBoardThreads([{ id: postedEntry.id, root: postedEntry, replies: [] }], state).length === 0
                  && !(state.laneKey && postedEntry.audience?.includes(state.laneKey))) {
                  // The active Works were read alone: read the rest too.
                  if (state.audienceFilter === "workspace") state.pendingLatestReload = true;
                  Object.assign(state, { audienceFilter: "all", typeFilter: "", laneKey: null });
                }
              }
              state.pendingSubmit = null;
              state.submitting = false;
            } else if (unconfirmedSubmit) {
              state.pendingSubmit = null;
              state.submitting = false;
            } else if (addedEntry && !state.shouldFollowBoardBottom) {
              state.newEntriesAvailable = true;
            }
            let mentionEntry = null;
            if (
              addressedEntry &&
              addressedEntry.id !== state.lastNotifiedMentionEntryId
            ) {
              state.forYouUnread += 1;
              state.lastNotifiedMentionEntryId = addressedEntry.id;
              mentionEntry = addressedEntry;
            }
            state.loading = false;
            state.error = unconfirmedSubmit
              ? "Post result could not be confirmed. Check Board history before retrying; your draft is preserved."
              : "";
            if (completedSubmit && state.hasNewerEntries) {
              state.pendingLatestReload = true;
            }
            return { windowId: event.id, entries: state.entries, mentionEntry };
          }
          case "board_history_page": {
            const state = ensureBoardState(event.id);
            const existingEntryIds = new Set(state.entries.map((entry) => entry.id));
            const olderEntries = event.entries.filter(
              (entry) => !entry.id || !existingEntryIds.has(entry.id),
            );
            const merged = mergeBoardEntries(state.entries, olderEntries);
            state.hasNewerEntries = state.hasNewerEntries || merged.length > maxBoardEntries;
            state.entries = Object.freeze(merged.slice(0, maxBoardEntries));
            state.hasMoreBefore = Boolean(event.has_more_before);
            state.oldestEntryId = state.entries[0]?.id || null;
            state.loadingOlder = false;
            state.preserveBoardScrollPosition = olderEntries.length > 0;
            state.error = "";
            return { windowId: event.id, entries: state.entries };
          }
          case "board_error": {
            const state = ensureBoardState(event.id);
            state.loading = false;
            state.loadingOlder = false;
            state.submitting = false;
            state.resetToLatest = false;
            state.pendingLatestReload = false;
            state.pendingSubmit = null;
            state.error = event.message;
            return { windowId: event.id, entries: Object.freeze(state.entries) };
          }
          default:
            return null;
        }
      }

      // SPEC-3064 Phase 3 (E6c): app.js delegates Board/Logs receipts here.
      function applyBoardLogsReceiveEvent(event) {
        switch (event.kind) {
          case "board_entries": {
            boardModel.update(() => ({ windowId: event.id, receipt: { ...event,
              entries: (event.entries || []).map(entry => ({ ...entry,
                content: { type: "markdown_tree", nodes: Array.isArray(entry.body_tree) ? entry.body_tree : [], body: entry.body || "" } })),
            } }));
            break;
          }
          case "board_history_page": {
            boardModel.update(() => ({ windowId: event.id, receipt: { ...event,
              entries: (event.entries || []).map(entry => ({ ...entry,
                content: { type: "markdown_tree", nodes: Array.isArray(entry.body_tree) ? entry.body_tree : [], body: entry.body || "" } })),
            } }));
            break;
          }
          case "log_entries": {
            logResponseModel.update(() => ({ kind: event.kind, windowId: event.id,
              entries: (event.entries || []).slice(-maxLogEntries) }));
            break;
          }
          case "log_entry_appended":
            logResponseModel.update(() => ({ kind: event.kind, entry: event.entry }));
            break;
          case "log_stream_gap":
            logResponseModel.update(() => ({ kind: event.kind }));
            break;
          case "board_error": {
            boardModel.update(() => ({ windowId: event.id, receipt: event }));
            break;
          }
          case "log_error": {
            logResponseModel.update(() => ({ kind: event.kind, windowId: event.id, message: event.message }));
            break;
          }
          default:
            break;
        }
      }

      return {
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
      };
}
