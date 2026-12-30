// The Logs window: gwt's own records, and what the agents wrote to each other,
// in one list by time.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - windowMap: workspace window element map owned by app.js.
// - focusWindowLocally(windowId) / sendWindowFocus(windowId): focus paths.
// - focusOrSpawnPreset(preset): show the Logs window, opening it when needed.
// - projectWindowContextById(windowId): owning project for per-window Logs.
// - openIssue(number, projectKey): show one issue's detail; with a key, on the
//   page of that other project.
// - projects: a store of the open projects, `{ projects: [{ key, name, current }] }`.
// - reportBug(): open the report about gwt itself.
// - copyText(text): put text on the clipboard; resolves to whether it did.
// - machineOnly: the page has no project. It shows gwt's own log and nothing
//   else, and reads it again on request, since new records are not sent to it.
import { createCommandOutput } from "./command-output.js";
import { createUiStateStore, defaultScheduleFrame } from "./ui-state-store.js";
import { focusWithoutScroll, mountIsland, restoreScrollAnchor, scrollIntoCenter } from "./react/islands.js";
import { say, said } from "./say.js";

// What an agent said to another: the kinds a message is stored with read as three.
function messageType(message) {
  const kind = String(message?.kind || "").toLowerCase();
  if (kind === "question" || kind === "request") return say`Question`;
  if (kind === "impact" || kind === "decision") return say`Finding`;
  return say`Report`;
}

export function createLogsSurface({
  send,
  windowMap,
  focusWindowLocally,
  sendWindowFocus,
  focusOrSpawnPreset,
  projectWindowContextById,
  openIssue,
  reportBug,
  copyText,
  projects,
  machineOnly = false,
  scheduleFrame = defaultScheduleFrame,
  later = (run, ms) => setTimeout(run, ms),
}) {
      const logStateMap = new Map();
      const maxLogEntries = 1000;
      const maxLogMessages = 200;
      // Retain only the latest plain-data receipt. Request settlement stays
      // synchronous, including stale-scope reloads and equal-valued errors.
      const logResponseModel = createUiStateStore(null);
      logResponseModel.subscribe(response => response, response => {
        if (!response) return;
        if (response.kind === "log_messages") {
          applyLogMessages(response);
          return;
        }
        if (response.kind === "command_output") {
          applyCommandOutput(response);
          return;
        }
        if (response.kind === "logs_export") {
          applyLogExport(response);
          return;
        }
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
        if (response.kind === "log_error" && !state.loading && state.scope === "commands" && state.outputAskedAt) {
          state.outputAskedAt = 0;
          state.error = response.message;
          renderLogs(response.windowId);
          return;
        }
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
          state.selectedEntryId = (open && (entries.find((entry) => entry.id === open.id)
            || entries.find((entry) => entry.timestamp === open.timestamp && entry.message === open.message)))?.id ?? null;
        }
        if (state.gapPending) recoverLogGap(response.windowId);
        renderLogs(response.windowId);
      });
      function ensureLogState(windowId) {
        if (!logStateMap.has(windowId)) {
          logStateMap.set(windowId, {
            entries: [],
            // What the agents wrote to each other (FR-025), by message.
            messages: new Map(),
            messagesError: "",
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
            scope: opensMachineLog || machineOnly ? "global" : "project",
            projectScope: projectWindowContextById(windowId)?.tab.project_scope || "",
            // Another open project whose log is shown; "" for the page's own.
            otherProject: "",
            // What gwt's own commands printed, asked for while it is shown.
            output: createCommandOutput(),
            outputAskedAt: 0,
            outputTimer: false,
            // The file with the shown records: being made, ready, or failed.
            exported: null,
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
          });
          opensMachineLog = false;
        }
        return logStateMap.get(windowId);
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

      function resyncLogs(windowIds) {
        for (const windowId of windowIds) {
          const logs = logStateMap.get(windowId);
          if (!logs) continue;
          logs.loading = false;
          logs.pendingScope = null;
          logs.outputAskedAt = 0;
          // One that waited for the connection goes out now; one that was on
          // its way is never answered.
          if (logs.exported?.queued) logs.exported = { busy: true, requestId: logs.exported.requestId };
          else if (logs.exported?.busy) {
            logs.exported = { error: say`The connection was lost. Try again.` };
            renderLogs(windowId);
          }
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
        state.messages.clear();
        state.messagesError = "";
        state.loaded = false;
        state.seenAlerts.clear();
        state.selectedEntryId = null;
        state.unreadAlerts = 0;
        state.exported = null;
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

      // A window that is in no tab right now has not moved to another project.
      function currentLogProjectScope(windowId, state) {
        // The records of a project carry its key as their scope.
        return state.otherProject || projectWindowContextById(windowId)?.tab.project_scope || state.projectScope;
      }

      function requestLogs(windowId, recoversGap = false) {
        const state = ensureLogState(windowId);
        if (state.scope === "commands") {
          requestCommandOutput(windowId);
          return;
        }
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
          ...shownList(state),
        });
      }

      // FR-029: one question at a time, and only while the list is on screen.
      // An answer that got lost is asked for again.
      const outputEvery = 1000, outputLostAfter = 10_000;
      function requestCommandOutput(windowId) {
        const state = logStateMap.get(windowId);
        if (state?.scope !== "commands") return;
        const waits = state.outputAskedAt && Date.now() - state.outputAskedAt < outputLostAfter;
        const element = windowMap.get(windowId);
        if (!waits && element?.isConnected && !element.closest("[hidden]") && !element.ownerDocument.hidden) {
          const sent = send({ kind: "load_command_output", id: windowId, after: state.output.last() });
          state.outputAskedAt = sent === "unavailable" ? 0 : Date.now();
        }
        if (state.outputTimer) return;
        state.outputTimer = true;
        later(() => {
          state.outputTimer = false;
          requestCommandOutput(windowId);
        }, outputEvery);
      }

      function applyCommandOutput(news) {
        const state = logStateMap.get(news.windowId);
        if (!state) return;
        // An answer from 0 empties the list first.
        const changes = !state.outputRead || state.error || news.after === 0 || news.lines.length || news.cut.length;
        state.outputAskedAt = 0;
        // The error may be of the list that was chosen since.
        if (state.scope === "commands") state.error = "";
        state.outputRead = true;
        state.output.apply(news);
        if (state.scope === "commands" && changes) scheduleLiveLogRender(news.windowId);
      }

      const shownList = (state) => ({
        scope: state.scope,
        ...(state.scope === "project" && state.otherProject && { project_key: state.otherProject }),
      });

      function showProject(windowId, key) {
        const state = ensureLogState(windowId);
        state.scope = "project";
        state.otherProject = key;
        state.projectScope = currentLogProjectScope(windowId, state);
        resetLogSlice(state);
        requestLogs(windowId);
        renderLogs(windowId);
      }

      // FR-023: the file is made from what gwt has on disk, not from the rows
      // here, and comes back with keys and personal values taken out.
      let exportRequests = 0;
      function exportLogs(windowId) {
        const state = ensureLogState(windowId);
        if (state.exported?.busy) return;
        const requestId = ++exportRequests;
        const sent = send({ kind: "export_logs", id: windowId, request_id: requestId, ...shownList(state) });
        state.exported = sent === "unavailable"
          ? { error: say`gwt is not connected. Reconnect, then try again.` } : { busy: true, requestId, queued: sent === "queued" };
        renderLogs(windowId);
      }

      function applyLogExport({ windowId, requestId, fileName, text, records, error }) {
        const state = logStateMap.get(windowId);
        if (!state?.exported?.busy || state.exported.requestId !== requestId) return;
        state.exported = error ? { error: said(error) } : { fileName, text, records };
        renderLogs(windowId);
      }

      // FR-025: a message between agents as a record of the list.
      function messageRecord(message, projectScope) {
        const title = String(message.title || "").trim();
        const body = String(message.body || "").trim();
        const line = [title && (/[.!?。]$/.test(title) ? title : `${title}.`), body].filter(Boolean).join(" ").replace(/\s+/g, " ");
        return {
          id: `message-${message.id}`, severity: "info", source: message.author, timestamp: message.created_at,
          message: `${messageType(message)}: ${line}`, detail: body.includes("\n") || body.length > 120 ? body : "",
          project_scope: projectScope, fields: { kind: "messages" }, issue: message.issue ?? null,
        };
      }

      function applyLogMessages({ windowId, projectKey, messages, error }) {
        const state = logStateMap.get(windowId);
        // New messages of the page's own project keep coming while the list
        // shows another one.
        if (!state || projectKey !== state.otherProject) return;
        state.messagesError = error;
        for (const message of messages) {
          state.messages.set(message.id, messageRecord(message, state.projectScope));
        }
        if (messages.length > 0) showWantedMessage(windowId);
        while (state.messages.size > maxLogMessages) state.messages.delete(state.messages.keys().next().value);
        scheduleLiveLogRender(windowId);
      }

      // A search result or an old link points at one message. The window holds
      // the newest of them: an older one opens the list without a selection.
      let wantedMessageId = null;
      function focusLogMessage(messageId) {
        wantedMessageId = messageId || null;
        for (const windowId of logStateMap.keys()) showWantedMessage(windowId);
        focusOrSpawnPreset("logs");
      }

      // gwt's own log, where updates are recorded (FR-010). A window that is
      // made for it starts there.
      let opensMachineLog = false;
      function openMachineLog() {
        opensMachineLog = logStateMap.size === 0;
        for (const windowId of logStateMap.keys()) showScope(windowId, "global");
        focusOrSpawnPreset("logs");
      }

      function showScope(windowId, scope) {
        const state = logStateMap.get(windowId);
        if (state.scope !== scope) {
          state.scope = scope;
          resetLogSlice(state);
          state.error = "";
          requestLogs(windowId);
        }
        renderLogs(windowId);
      }

      function showWantedMessage(windowId) {
        const state = logStateMap.get(windowId);
        if (!wantedMessageId) return;
        // The other list has no messages: this one is read again and comes back here.
        if (state.scope !== "project" || state.otherProject) {
          if (state.controls) showProject(windowId, "");
          return;
        }
        if (!state.messages.size) return;
        const message = state.messages.get(wantedMessageId);
        wantedMessageId = null;
        if (!message) return;
        clearLogFilters(state);
        state.selectedEntryId = message.id;
        state.revealSelected = true;
        scheduleLiveLogRender(windowId);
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

      // The records with the messages in their place in time. A message is no
      // log record: it is never unread and is not part of gwt's own logs.
      function listedLogEntries(state) {
        if (state.scope === "commands") return state.output.records();
        if (state.scope === "global" || !state.messages.size) return state.entries || [];
        const time = (entry) => Date.parse(entry.timestamp) || 0;
        return [...state.entries, ...state.messages.values()].sort((left, right) => time(left) - time(right));
      }

      // Everything but the level, which also counts what each level would show.
      function matchingLogEntries(state) {
        const query = String(state.query || "").trim().toLowerCase();
        const processKind = String(state.processKind || "");
        return listedLogEntries(state)
          .filter(
            (entry) =>
              (state.scope === "commands" || logMatchesScope(entry, state)) &&
              logMatchesQuery(entry, query) &&
              logMatchesProcessKind(entry, processKind),
          )
          .slice()
          .reverse();
      }

      function logMatchesScope(entry, state) {
        if (state.scope === "commands") return false;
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

      // The errors and warnings nobody opened yet are the newest ones.
      const unreadEntries = state => (state.unreadAlerts ? state.entries.filter(isLogAlert).slice(-state.unreadAlerts) : []);

      function unreadCounts(state) {
        const unread = unreadEntries(state);
        const errors = unread.filter(entry => logSeverityRank(entry.severity) >= logSeverityRank("error")).length;
        return { errors, warnings: unread.length - errors };
      }

      function jumpToUnreadLogs(windowId) {
        const state = ensureLogState(windowId);
        // The oldest first; each press reads one, so none is passed over.
        const [unread] = unreadEntries(state);
        state.unreadAlerts = Math.max(0, unreadEntries(state).length - 1);
        if (unread) {
          state.selectedEntryId = unread.id;
          state.revealSelected = true;
          if (!matchingLogEntries(state).includes(unread)
            || logSeverityRank(unread.severity) < logSeverityRank(state.severity)) clearLogFilters(state);
        }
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
        let openTop = state.logsIsland && openRow()?.getBoundingClientRect().top;
        // The browser scrolls by whole pixels and rows are not that tall. Measured
        // anew each time, what is left over adds up and the row creeps away.
        if (openTop != null && state.openTop?.id === state.selectedEntryId && Math.abs(state.openTop.top - openTop) <= 1) openTop = state.openTop.top;

        const props = {
          ...state.controls,
          total: listedLogEntries(state).length,
          error: said(state.error),
          messagesError: state.scope === "project" ? said(state.messagesError) : "",
          unread: unreadCounts(state),
          scope: state.scope,
          severity: state.severity,
          levelCounts: Object.fromEntries(["debug", "info", "warn", "error"].map((level) => [level,
            matchingEntries.filter((entry) => logSeverityRank(entry.severity) >= logSeverityRank(level)).length])),
          processKind: state.processKind,
          query: state.query,
          entries,
          selectedEntryId: state.selectedEntryId,
          copyResult: state.copyResult,
          loading: state.scope === "commands" ? !state.outputRead && !state.error : state.loading,
          projects: projects?.read().projects ?? [],
          otherProject: state.scope === "project" ? state.otherProject : "",
          exported: state.exported,
          machineOnly,
          normalizeSeverity: normalizeLogSeverity,
        };
        if (state.logsIsland) state.logsIsland.update(props);
        else state.logsIsland = mountIsland("logs-window", mountBody, props);
        const row = openRow();
        if (row && state.revealSelected) {
          scrollIntoCenter(row);
          focusWithoutScroll(row.querySelector(".logs-entry-main"));
        } else if (row && openTop != null) {
          restoreScrollAnchor(row.closest(".logs-timeline"), row, openTop);
        }
        state.openTop = row && openTop != null && !state.revealSelected ? { id: state.selectedEntryId, top: openTop } : null;
        state.revealSelected = false;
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
            showScope(id, scope);
          },
          onProject(key) {
            showProject(id, key);
          },
          onExport() {
            exportLogs(id);
          },
          onCloseExport() {
            state.exported = null;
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
          onOpenIssue: openIssue && ((number) => openIssue(number, state.otherProject)),
          onReportBug: reportBug,
          onSelect(entry) {
            state.selectedEntryId = state.selectedEntryId === entry.id ? null : entry.id;
            if (logSeverityRank(entry.severity) >= logSeverityRank("warn")) {
              state.unreadAlerts = 0;
            }
            renderLogs(id);
          },
        };
        if (state.scope === "commands" || (state.entries.length === 0 && !state.loading && !state.error)) {
          requestLogs(id);
        }
        renderLogs(id, body);
      }

      function applyLogsReceiveEvent(event) {
        switch (event.kind) {
          case "log_messages": {
            logResponseModel.update(() => ({ kind: event.kind, windowId: event.id,
              projectKey: event.project_key || "", messages: event.messages || [], error: event.error || "" }));
            break;
          }
          case "command_output":
            logResponseModel.update(() => ({ kind: event.kind, windowId: event.id, after: event.after, last: event.last,
              lines: event.lines || [], cut: event.cut || [] }));
            break;
          case "log_entries": {
            logResponseModel.update(() => ({ kind: event.kind, windowId: event.id,
              entries: (event.entries || []).slice(-maxLogEntries) }));
            break;
          }
          case "logs_export":
            logResponseModel.update(() => ({ kind: event.kind, windowId: event.id, requestId: event.request_id,
              fileName: event.file_name, text: event.text || "", records: event.records || 0, error: event.error || "" }));
            break;
          case "log_entry_appended":
            logResponseModel.update(() => ({ kind: event.kind, entry: event.entry }));
            break;
          case "log_stream_gap":
            logResponseModel.update(() => ({ kind: event.kind }));
            break;
          case "log_error": {
            logResponseModel.update(() => ({ kind: event.kind, windowId: event.id, message: event.message }));
            break;
          }
          default:
            break;
        }
      }

      // A project that was closed cannot be shown any more: back to the page's own.
      projects?.subscribe(state => JSON.stringify(state.projects.map(project => [project.key, project.name])), () => {
        const open = new Set(projects.read().projects.map(project => project.key));
        for (const [windowId, state] of logStateMap) {
          if (state.otherProject && !open.has(state.otherProject)) {
            state.otherProject = "";
            if (state.scope === "project") showProject(windowId, "");
          } else {
            scheduleLiveLogRender(windowId);
          }
        }
      });

      return {
        logStateMap,
        ensureLogState,
        requestLogs,
        renderLogs,
        resyncLogs,
        focusLogMessage,
        openMachineLog,
        appendLiveLogEntry,
        jumpToUnreadLogs,
        mountLogsWindow,
        applyLogsReceiveEvent,
      };
}
