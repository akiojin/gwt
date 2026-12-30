// The search window of a project (specs/gui/search-window.md): the index
// status of every project, what each open window is searching for, and the
// view that the React surface SearchWindow draws. The wire protocol is
// search_project_index / project_index_search_results /
// project_index_search_error / rebuild_index_cell / refresh_index_status.
import { buildIndexHealthSummary, indexSettingsProps } from "/index-settings-panel.js";
import { mountIsland } from "/react/islands.js";
import { createUiStateStore } from "/ui-state-store.js";
import { say, said } from "./say.js";

// Issue #7729 AC-3 (SPEC #7007 item 15): the nine scopes, in the order
// of INDEX_SCOPE_IDS, which the health summary counts over.
const INDEX_SEARCH_SCOPES = Object.freeze([
  { id: "issues", label: say`Issues` },
  { id: "specs", label: say`Specs` },
  { id: "board", label: say`Messages` },
  { id: "discussions", label: say`Discussions` },
  // SPEC-2359 US-80: past Work (incl. completed/discarded) is searchable
  // so similar prior work can be found before starting duplicate work.
  { id: "works", label: say`Work` },
  { id: "reports", label: say`Reports` },
  { id: "memory", label: say`Memory` },
  { id: "files", label: say`Files` },
  { id: "files-docs", label: say`Docs` },
]);
const INDEX_SEARCH_DEFAULT_SCOPES = Object.freeze([
  "issues",
  "specs",
  "board",
  "discussions",
  "works",
  "reports",
  "memory",
]);
const FILE_SCOPES = Object.freeze(["files", "files-docs"]);
const RECENT_LIMIT = 6;
const EMPTY_RESPONSE = Object.freeze({
  searching: false, answered: "", worktree: "", results: [], suggestions: [], unavailable: [], error: "",
});

const rebuildKey = (scope, hash) => hash ? `${scope}:${hash}` : scope;
const isFileScope = scope => FILE_SCOPES.includes(scope);

// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - sendWindowFocus(id) / focusWindowLocally(id): window focus, owned by app.js.
// - activeProjectTab(): active project tab lookup owned by app.js.
// - focusOrSpawnPreset / knowledgeKindForPreset / requestKnowledgeDetail:
//   opening an Issue, owned by app.js.
// - focusLogMessage(id): open the Logs at one message between agents.
// - openSpec(id): open the Specs screen at one specification.
// - openMemory(words): show the project memory that holds these words.
// - showFile({ worktree, branch, path }): show a file of one worktree.
// - notify({ id, level, title, message }): one short notice.
// - storage(): where recent searches stay between visits.
export function createProjectIndexSearchSurface({
  send,
  sendWindowFocus,
  focusWindowLocally,
  activeProjectTab,
  focusOrSpawnPreset,
  focusLogMessage,
  openSpec,
  openMemory,
  showFile,
  knowledgeKindForPreset,
  requestKnowledgeDetail,
  notify = () => {},
  storage = () => null,
  scheduleFrame,
}) {
  const indexSearchStateMap = new Map();
  const indexSearchModel = createUiStateStore({}, { scheduleFrame });
  let indexSearchRequestId = 0;
  const pendingIndexOpenTargetsByPreset = new Map();
  // Rebuilds this client asked for: only those end with a notice.
  const requestedRebuilds = new Set();
  const indexStatusModel = createUiStateStore({
    byProjectRoot: {}, lastChangedProjectRoot: null, renderProjectRoot: null, finished: [],
  }, { scheduleFrame });

  function getIndexStatus(projectRoot) {
    const statuses = indexStatusModel.read().byProjectRoot;
    return Object.hasOwn(statuses, projectRoot) ? statuses[projectRoot] : null;
  }
  // Classify receipts synchronously; only presentation waits for a frame.
  indexStatusModel.subscribe(snapshot => snapshot.byProjectRoot, () => {
    const snapshot = indexStatusModel.read();
    const activeRoot = activeProjectTab()?.project_root;
    const renderProjectRoot = snapshot.lastChangedProjectRoot === activeRoot
      ? activeRoot : snapshot.renderProjectRoot === activeRoot ? activeRoot : null;
    if (renderProjectRoot !== snapshot.renderProjectRoot) {
      indexStatusModel.update(current => ({ ...current, renderProjectRoot }));
    }
  });
  // Independent subscriptions keep both surfaces on the committed snapshot,
  // even if one renderer fails. Initial null avoids late-bound Settings calls.
  const selectActiveIndexStatus = snapshot => snapshot.renderProjectRoot === activeProjectTab()?.project_root
    ? snapshot.byProjectRoot[snapshot.renderProjectRoot] : null;
  indexStatusModel.subscribeFrame(selectActiveIndexStatus, status => {
    if (status) renderProjectIndexWindows();
  });
  indexStatusModel.subscribeFrame(snapshot => snapshot.finished, finished => {
    if (!finished.length) return;
    indexStatusModel.update(snapshot => ({ ...snapshot, finished: [] }));
    for (const { projectRoot, key } of finished) {
      if (!requestedRebuilds.delete(`${projectRoot}\n${key}`)) continue;
      const scope = key.split(":")[0];
      const label = INDEX_SEARCH_SCOPES.find(entry => entry.id === scope)?.label || scope;
      notify({ id: `index-ready-${key}`, level: "info", title: say`Index ready`, message: say`${label} can be searched now.` });
      if (projectRoot === activeProjectTab()?.project_root) searchAgainAfterRebuild(scope);
    }
  });

  // SPEC-1939 Phase 13: the project bar shows no index state; this payload
  // feeds the search window and Settings.
  //
  // The events of a rebuild, and a failed repair, carry no table. The table
  // read before stays, and only the rebuilt cell changes (FR-013).
  function setIndexStatus(projectRoot, status, missingTools = null) {
    if (!projectRoot) {
      return;
    }
    indexStatusModel.update(snapshot => {
      const previous = Object.hasOwn(snapshot.byProjectRoot, projectRoot) ? snapshot.byProjectRoot[projectRoot] : null;
      const scopes = status?.scopes || {};
      const bare = Object.keys(scopes).length === 0 && ["repairing", "error"].includes(status?.state);
      const next = {
        state: status?.state || "",
        missing_tools: missingTools || null,
        detail: status?.detail || "",
        repair_started_at: status?.repair_started_at || null,
        progress: status?.progress || null,
        scopes: bare && previous ? previous.scopes : scopes,
        worktrees: bare && previous ? previous.worktrees : status?.worktrees || {},
        rebuilds: { ...previous?.rebuilds },
        rebuildErrors: { ...previous?.rebuildErrors },
      };
      const cell = status?.rebuild;
      if (cell) {
        const key = rebuildKey(cell.scope, cell.worktree_hash);
        if (cell.state === "done") delete next.rebuilds[key];
        else next.rebuilds[key] = cell.state;
        delete next.rebuildErrors[key];
        if (cell.state === "failed") next.rebuildErrors[key] = next.detail;
      }
      // A repair that was already running answers a rebuild with the table.
      if (!bare) for (const key of Object.keys(next.rebuilds)) {
        if (cell || !indexCellReady(next, ...key.split(":"))) continue;
        delete next.rebuilds[key];
        delete next.rebuildErrors[key];
      }
      const finished = Object.keys(previous?.rebuilds || {})
        .filter(key => previous.rebuilds[key] === "running" && !next.rebuilds[key])
        .map(key => ({ projectRoot, key }));
      return {
        ...snapshot,
        lastChangedProjectRoot: projectRoot,
        byProjectRoot: { ...snapshot.byProjectRoot, [projectRoot]: next },
        finished: finished.length ? [...snapshot.finished, ...finished] : snapshot.finished,
      };
    });
  }

  function indexCellView(status, scope, hash) {
    const reported = status?.scopes?.[scope];
    return (isFileScope(scope) ? reported?.[hash] : reported) || null;
  }

  function indexCellReady(status, scope, hash) {
    const view = indexCellView(status, scope, hash);
    return Boolean(view && view.healthy === true && !view.repair_required);
  }

  function ensureIndexSearchState(windowId) {
    if (!indexSearchStateMap.has(windowId)) {
      indexSearchStateMap.set(windowId, {
        windowId,
        activeTab: "search",
        query: "",
        matchMode: "all_terms",
        selectedScopes: new Set(INDEX_SEARCH_DEFAULT_SCOPES),
        selectedWorktreeHash: "",
        searchTimer: 0,
        requestId: 0,
        inFlightRequestId: 0,
        inFlightSignature: "",
        // The search gwt still works on, shown or not, and whether another one
        // waits for its end (FR-401).
        runningRequestId: 0,
        nextWaits: false,
        answeredSignature: "",
        selectedResultIndex: -1,
        expandedResultIndex: -1,
        move: null,
        statusRefreshProjectRoot: "",
        shown: [],
        shownWorktree: "",
        body: null,
        island: null,
      });
      indexSearchModel.update(snapshot => ({ ...snapshot, [windowId]: EMPTY_RESPONSE }));
      indexSearchStateMap.get(windowId).unsubscribe = indexSearchModel.subscribeFrame(
        snapshot => snapshot[windowId],
        response => {
          if (response && !sendWaitingSearch(indexSearchStateMap.get(windowId))) renderProjectIndexSearch(windowId);
        },
      );
    }
    return indexSearchStateMap.get(windowId);
  }

  function invalidateProjectIndexSearchRequest(state) {
    state.requestId = ++indexSearchRequestId;
    state.inFlightRequestId = 0;
    state.inFlightSignature = "";
  }

  function updateIndexSearchResponse(state, patch) {
    indexSearchModel.update(snapshot => ({ ...snapshot,
      [state.windowId]: { ...snapshot[state.windowId], ...patch },
    }));
  }

  function disposeIndexSearchWindow(windowId) {
    const state = indexSearchStateMap.get(windowId);
    if (!state) return;
    if (state.searchTimer) clearTimeout(state.searchTimer);
    state.unsubscribe();
    state.island?.unmount();
    indexSearchStateMap.delete(windowId);
    indexSearchModel.update(snapshot => {
      const next = { ...snapshot };
      delete next[windowId];
      return next;
    });
  }

  function clearProjectIndexSearchState(state) {
    cancelScheduledSearch(state);
    invalidateProjectIndexSearchRequest(state);
    state.nextWaits = false;
    state.answeredSignature = "";
    state.selectedResultIndex = -1;
    state.expandedResultIndex = -1;
    updateIndexSearchResponse(state, EMPTY_RESPONSE);
  }

  function cancelScheduledSearch(state) {
    if (state.searchTimer) clearTimeout(state.searchTimer);
    state.searchTimer = 0;
  }

  function activeIndexStatus() {
    return getIndexStatus(activeProjectTab()?.project_root || "");
  }

  function ensureIndexStatusRefresh(state, status) {
    const activeProjectRoot = activeProjectTab()?.project_root || "";
    if (!activeProjectRoot) {
      state.statusRefreshProjectRoot = "";
      return false;
    }
    if (status) {
      if (state.statusRefreshProjectRoot === activeProjectRoot) {
        state.statusRefreshProjectRoot = "";
      }
      return false;
    }
    if (state.statusRefreshProjectRoot !== activeProjectRoot) {
      state.statusRefreshProjectRoot = activeProjectRoot;
      requestFullIndexStatusRefresh();
    }
    return true;
  }

  // Read the status of every worktree.
  function requestFullIndexStatusRefresh() {
    const projectRoot = activeProjectTab()?.project_root || "";
    if (projectRoot) send({ kind: "refresh_index_status", project_root: projectRoot });
  }

  function indexWorktreeEntries(status) {
    const worktrees = status?.worktrees || {};
    return Object.entries(worktrees)
      .map(([hash, meta]) => ({
        hash,
        path: meta?.path || "",
        branch: meta?.branch || "",
        label: meta?.branch || meta?.path || hash,
      }))
      .sort((left, right) => left.label.localeCompare(right.label));
  }

  function selectedIndexWorktreeHash(state, status) {
    const entries = indexWorktreeEntries(status);
    if (entries.some(entry => entry.hash === state.selectedWorktreeHash)) {
      return state.selectedWorktreeHash;
    }
    const activeProjectRoot = activeProjectTab()?.project_root || "";
    return entries.find(entry => entry.path === activeProjectRoot)?.hash || entries[0]?.hash || "";
  }

  function indexFileScopesSelected(state) {
    return FILE_SCOPES.some(scope => state.selectedScopes.has(scope));
  }

  function visibleResults(windowId) {
    const response = indexSearchModel.read()[windowId];
    return response ? [...response.results, ...response.suggestions] : [];
  }

  // --- Recent searches: the words a person searched for or opened from.

  const recentKey = () => `gwt:recent-searches:${activeProjectTab()?.project_root || ""}`;

  function recentSearches() {
    try {
      const saved = JSON.parse(storage()?.getItem(recentKey()) || "[]");
      return Array.isArray(saved) ? saved.filter(words => typeof words === "string").slice(0, RECENT_LIMIT) : [];
    } catch { return []; }
  }

  function rememberSearch(query) {
    const words = query.trim();
    if (!words) return;
    try {
      storage()?.setItem(recentKey(),
        JSON.stringify([words, ...recentSearches().filter(other => other !== words)].slice(0, RECENT_LIMIT)));
    } catch { /* Storage can be full or unavailable; the search itself goes on. */ }
  }

  // --- Searching

  function searchRequest(state) {
    const scopes = INDEX_SEARCH_SCOPES.map(scope => scope.id).filter(scope => state.selectedScopes.has(scope));
    const query = state.query.trim();
    const matchMode = state.matchMode;
    const worktreeHash = indexFileScopesSelected(state) ? selectedIndexWorktreeHash(state, activeIndexStatus()) : "";
    return { query, scopes, worktreeHash, matchMode,
      signature: JSON.stringify({ query, scopes, worktreeHash, matchMode }) };
  }

  function scheduleProjectIndexSearch(windowId) {
    const state = ensureIndexSearchState(windowId);
    cancelScheduledSearch(state);
    state.searchTimer = setTimeout(() => {
      state.searchTimer = 0;
      sendProjectIndexSearch(windowId);
    }, 250);
  }

  function sendProjectIndexSearch(windowId) {
    const state = ensureIndexSearchState(windowId);
    cancelScheduledSearch(state);
    const { query, scopes, worktreeHash, matchMode, signature } = searchRequest(state);
    if (!query || scopes.length === 0) {
      clearProjectIndexSearchState(state);
      renderProjectIndexSearch(windowId);
      return;
    }
    if (indexSearchModel.read()[windowId].searching && state.inFlightSignature === signature) {
      renderProjectIndexSearch(windowId);
      return;
    }
    // One search at a time: the words of the moment it ends are sent next, and
    // what was typed in between never starts.
    if (state.runningRequestId) {
      invalidateProjectIndexSearchRequest(state);
      state.nextWaits = true;
      updateIndexSearchResponse(state, { searching: true, error: "" });
      renderProjectIndexSearch(windowId);
      return;
    }
    const requestId = ++indexSearchRequestId;
    state.requestId = requestId;
    state.runningRequestId = requestId;
    state.inFlightRequestId = requestId;
    state.inFlightSignature = signature;
    updateIndexSearchResponse(state, { searching: true, error: "" });
    renderProjectIndexSearch(windowId);
    send({
      kind: "search_project_index",
      id: windowId,
      query,
      request_id: requestId,
      scopes,
      match_mode: matchMode,
      worktree_hash: worktreeHash || null,
    });
  }

  // Whether an answer is the one to show.
  function searchEnded(state, requestId) {
    if (requestId === state.runningRequestId) {
      state.runningRequestId = 0;
      // The redraw sends what waited for this end.
      if (state.nextWaits) updateIndexSearchResponse(state, { searching: true });
    }
    return requestId === state.inFlightRequestId;
  }

  function sendWaitingSearch(state) {
    // Typing that still goes on sends its own search.
    if (!state.nextWaits || state.runningRequestId || state.searchTimer) return false;
    state.nextWaits = false;
    sendProjectIndexSearch(state.windowId);
    return true;
  }

  function resyncProjectIndexSearch(windowIds) {
    for (const windowId of windowIds) {
      const state = indexSearchStateMap.get(windowId);
      if (!state) continue;
      // The answer went with the lost connection.
      state.runningRequestId = 0;
      state.nextWaits = false;
      invalidateProjectIndexSearchRequest(state);
      sendProjectIndexSearch(windowId);
    }
  }

  function searchAgainAfterRebuild(scope) {
    for (const [windowId, state] of indexSearchStateMap) {
      if (state.query.trim() && state.selectedScopes.has(scope)) sendProjectIndexSearch(windowId);
    }
  }

  function handleProjectIndexSearchResults(event) {
    const state = indexSearchStateMap.get(event.id);
    if (!state || !searchEnded(state, event.request_id)) return;
    const { query: answered, worktreeHash: worktree } = JSON.parse(state.inFlightSignature);
    state.inFlightRequestId = 0;
    state.answeredSignature = state.inFlightSignature;
    state.inFlightSignature = "";
    const results = Array.isArray(event.results) ? event.results : [];
    const suggestions = Array.isArray(event.suggestions) ? event.suggestions : [];
    state.selectedResultIndex = results.length + suggestions.length > 0 ? 0 : -1;
    state.expandedResultIndex = -1;
    updateIndexSearchResponse(state, {
      searching: false, answered, worktree, error: "", results, suggestions,
      unavailable: event.unavailable_scopes || [],
    });
  }

  function handleProjectIndexSearchError(event) {
    const state = indexSearchStateMap.get(event.id);
    if (!state || !searchEnded(state, event.request_id)) return;
    state.inFlightRequestId = 0;
    state.inFlightSignature = "";
    state.selectedResultIndex = -1;
    const unavailable = event.unavailable_scopes || [];
    updateIndexSearchResponse(state, {
      searching: false, answered: "", results: [], suggestions: [], unavailable,
      // Scopes without an index are named by the window itself.
      error: unavailable.length ? "" : said(event.message) || say`The search failed.`,
    });
  }

  // --- View

  function resultView(result, query, matchMode) {
    const matched = result.matched_terms || [];
    const score = Number.isFinite(result.distance)
      ? say`${Math.round(Math.max(0, Math.min(1, 1 - result.distance)) * 100)}% match` : "";
    return {
      scope: result.scope || "",
      title: result.title || say`Untitled`,
      subtitle: result.subtitle || "",
      match: score,
      text: result.excerpt || result.preview || "",
      words: matchMode === "all_terms" ? matched : query.split(/\s+/),
      matched,
      missing: result.missing_terms || [],
      openable: resultOpens(result.target),
    };
  }

  function scopeView(scope, state, status, response) {
    const hash = isFileScope(scope.id) ? selectedIndexWorktreeHash(state, status) : "";
    const cell = indexCellView(status, scope.id, hash);
    const key = [rebuildKey(scope.id, hash), scope.id].find(entry => status?.rebuilds?.[entry]);
    const rebuild = status?.rebuilds?.[key];
    const healthy = cell?.healthy === true;
    return {
      ...scope,
      selected: state.selectedScopes.has(scope.id),
      hash,
      count: cell?.document_count ?? 0,
      // Without a status, the search itself answers which scopes it could read.
      searchable: healthy || !cell,
      // While the tools are installed, a build would only wait for them.
      buildable: (!status?.missing_tools || Boolean(status.missing_tools.failure)) && (!isFileScope(scope.id) || Boolean(hash)),
      failure: rebuild === "failed" ? said(status.rebuildErrors?.[key] || "") : "",
      hits: response.answered && !response.searching && state.selectedScopes.has(scope.id)
        && !response.unavailable.includes(scope.id)
        ? response.results.filter(result => result.scope === scope.id).length : null,
      state: rebuild === "running" ? "building"
        : rebuild === "failed" ? "failed"
          : indexCellReady(status, scope.id, hash) ? "ready"
            : healthy ? "stale"
              // A repair works through every scope that has no usable index.
              : cell && status.state === "repairing" ? "building" : "missing",
    };
  }

  function searchWindowView(state) {
    const response = indexSearchModel.read()[state.windowId];
    const status = activeIndexStatus();
    const summary = buildIndexHealthSummary(status);
    const checking = ensureIndexStatusRefresh(state, status);
    const scopes = INDEX_SEARCH_SCOPES.map(scope => scopeView(scope, state, status, response));
    const answered = view => view.map(result => resultView(result, response.answered, state.matchMode));
    const searched = Boolean(state.query.trim());
    return {
      tab: state.activeTab,
      query: state.query,
      matchMode: state.matchMode,
      scopes,
      selectedCount: state.selectedScopes.size,
      firstScopes: state.selectedScopes.size === INDEX_SEARCH_DEFAULT_SCOPES.length && INDEX_SEARCH_DEFAULT_SCOPES.every(id => state.selectedScopes.has(id)),
      worktrees: indexFileScopesSelected(state) && indexWorktreeEntries(status).length
        ? { options: indexWorktreeEntries(status), selected: selectedIndexWorktreeHash(state, status) } : null,
      ...response,
      results: answered(response.results),
      suggestions: answered(response.suggestions),
      unavailable: scopes.filter(scope => scope.selected
        && (!scope.searchable || (searched && response.unavailable.includes(scope.id)))),
      selected: state.selectedResultIndex,
      expanded: state.expandedResultIndex,
      move: state.move,
      recent: searched ? [] : recentSearches(),
      missingTools: status?.missing_tools || null,
      index: {
        known: summary.available, checking, ready: summary.scopeReadyCount, total: summary.scopeTotal,
        progress: status?.state === "repairing" && status.progress?.scopes_total > 1
          ? { done: status.progress.scopes_done, total: status.progress.scopes_total } : null,
      },
    };
  }

  function renderProjectIndexSearch(windowId) {
    const state = indexSearchStateMap.get(windowId);
    if (!state?.body) return;
    // A person acts on the results on screen, so a response that still waits
    // for its frame never swaps the target under a press.
    state.shown = visibleResults(windowId);
    state.shownWorktree = indexSearchModel.read()[windowId].worktree;
    const props = {
      view: searchWindowView(state),
      actions: state.actions,
      health: indexSettingsProps({
        status: activeIndexStatus(), projectRoot: activeProjectTab()?.project_root || "", send,
      }),
    };
    if (state.island) state.island.update(props);
    else state.island = mountIsland("search-window", state.body, props);
  }

  function renderProjectIndexWindows() {
    for (const windowId of indexSearchStateMap.keys()) {
      renderProjectIndexSearch(windowId);
    }
  }

  // --- Opening a result

  function resultOpens(target) {
    switch (target?.kind) {
      case "issue":
      case "spec":
        return indexResultTargetNumber(target) !== null;
      case "spec_file":
        return Boolean(target.id);
      case "file":
        return Boolean(target.path);
      case "memory":
        // An instruction a person gave is kept apart from the project memory.
        return !target.user_instruction;
      case "work":
        return Number(target.issue_number) > 0;
      case "board":
        return Boolean(target.entry_id);
      case "report":
        return Boolean(target.board_entry_id);
      default:
        return false;
    }
  }

  // A file opens in the worktree it was searched in.
  function showFileOfWorktree(path, hash) {
    const projectRoot = activeProjectTab()?.project_root || "";
    const found = indexWorktreeEntries(activeIndexStatus())
      .find(entry => hash ? entry.hash === hash : entry.path === projectRoot);
    // A searched worktree that is gone is reported there, not replaced.
    showFile({ worktree: found?.path || (hash ? "" : projectRoot), branch: found?.branch || "", path });
  }

  function openIndexResultTarget(result, worktreeHash) {
    const target = result?.target || {};
    if (!resultOpens(target)) return false;
    switch (target.kind) {
      case "issue":
        openKnowledgeIndexResultTarget("issue", target);
        break;
      case "spec":
        openKnowledgeIndexResultTarget("spec", target);
        break;
      case "spec_file":
        openSpec(target.id);
        break;
      case "memory":
        openMemory(result.title);
        break;
      case "file":
        showFileOfWorktree(target.path, worktreeHash);
        break;
      case "work":
        openKnowledgeIndexResultTarget("issue", { number: target.issue_number });
        break;
      default:
        focusLogMessage(target.kind === "board" ? target.entry_id : target.board_entry_id);
    }
    return true;
  }

  function indexResultTargetNumber(target) {
    const rawNumber = target?.number ?? target?.spec_id ?? target?.id;
    const number = Number(rawNumber);
    if (!Number.isInteger(number) || number <= 0) {
      return null;
    }
    return number;
  }

  function openKnowledgeIndexResultTarget(preset, target) {
    const knowledgeKind = knowledgeKindForPreset(preset);
    const number = indexResultTargetNumber(target);
    const windowId = focusOrSpawnPreset(preset);
    if (!knowledgeKind || number === null) {
      return;
    }
    if (windowId) {
      requestKnowledgeDetail(windowId, knowledgeKind, number);
      return;
    }
    pendingIndexOpenTargetsByPreset.set(knowledgeKind === "issue" ? "issue" : preset, { knowledgeKind, number });
  }

  // --- What a person does in one window

  function windowActions(windowId) {
    const state = indexSearchStateMap.get(windowId);
    const render = () => renderProjectIndexSearch(windowId);
    function changeSearch(change) {
      change();
      if (state.query.trim() && state.selectedScopes.size) {
        invalidateProjectIndexSearchRequest(state);
        updateIndexSearchResponse(state, { searching: true, error: "" });
        render();
        scheduleProjectIndexSearch(windowId);
      } else {
        clearProjectIndexSearchState(state);
        render();
      }
    }
    function open(index) {
      if (!openIndexResultTarget(state.shown[index], state.shownWorktree)) return false;
      rememberSearch(state.query);
      return true;
    }
    // One press chooses a result; a press on the chosen one opens it. In one
    // column nothing shows beside the list, so one press opens, or unfolds
    // the text of a result that has no screen.
    function pick(index, narrow, openNow = false) {
      const chosen = state.selectedResultIndex === index;
      state.selectedResultIndex = index;
      const opened = (openNow || narrow || chosen) && open(index);
      if (narrow && !opened) state.expandedResultIndex = state.expandedResultIndex === index ? -1 : index;
      render();
    }
    return {
      type(value, composing) {
        if (value === state.query && !composing && state.composing !== true) return;
        state.composing = composing;
        // Half-converted input is shown but not searched for.
        if (composing) { state.query = value; cancelScheduledSearch(state); render(); return; }
        changeSearch(() => { state.query = value; });
      },
      scope: id => changeSearch(() => {
        if (!state.selectedScopes.delete(id)) state.selectedScopes.add(id);
      }),
      allScopes: selected => changeSearch(() => {
        state.selectedScopes = new Set(selected ? INDEX_SEARCH_SCOPES.map(scope => scope.id) : []);
      }),
      firstScopes: () => changeSearch(() => { state.selectedScopes = new Set(INDEX_SEARCH_DEFAULT_SCOPES); }),
      matchMode: mode => changeSearch(() => { state.matchMode = mode; }),
      worktree: hash => changeSearch(() => { state.selectedWorktreeHash = hash; }),
      searchAgain(words) {
        state.query = words;
        rememberSearch(words);
        sendProjectIndexSearch(windowId);
      },
      retry: () => sendProjectIndexSearch(windowId),
      submit(narrow) {
        if (!state.query.trim()) return;
        const { signature } = searchRequest(state);
        if (state.answeredSignature === signature && !indexSearchModel.read()[windowId].searching) {
          pick(state.selectedResultIndex, narrow, true);
          return;
        }
        rememberSearch(state.query);
        sendProjectIndexSearch(windowId);
      },
      pick,
      move(delta, focus) {
        const last = state.shown.length - 1;
        if (last < 0) return;
        state.selectedResultIndex = Math.max(0, Math.min(last, Math.max(0, state.selectedResultIndex) + delta));
        state.move = { focus };
        render();
      },
      open,
      build(scope) {
        const projectRoot = activeProjectTab()?.project_root || "";
        const hash = isFileScope(scope) ? selectedIndexWorktreeHash(state, activeIndexStatus()) : "";
        if (!projectRoot || (isFileScope(scope) && !hash)) return;
        const key = rebuildKey(scope, hash);
        requestedRebuilds.add(`${projectRoot}\n${key}`);
        // A rebuild that already runs answers nothing, so show it at once.
        const status = getIndexStatus(projectRoot);
        if (status) indexStatusModel.update(snapshot => ({
          ...snapshot,
          byProjectRoot: { ...snapshot.byProjectRoot,
            [projectRoot]: { ...status, rebuilds: { ...status.rebuilds, [key]: "running" } } },
        }));
        render();
        const message = { kind: "rebuild_index_cell", project_root: projectRoot, scope };
        if (hash) message.worktree_hash = hash;
        send(message);
      },
      openHealth() {
        state.activeTab = "health";
        requestFullIndexStatusRefresh();
        render();
      },
      closeHealth() {
        state.activeTab = "search";
        render();
      },
      refresh: requestFullIndexStatusRefresh,
      rebuildAll() {
        const projectRoot = activeProjectTab()?.project_root || "";
        if (!projectRoot) return;
        const worktrees = indexWorktreeEntries(activeIndexStatus());
        for (const { id: scope } of INDEX_SEARCH_SCOPES) {
          if (!isFileScope(scope)) send({ kind: "rebuild_index_cell", project_root: projectRoot, scope });
          else for (const { hash } of worktrees) {
            send({ kind: "rebuild_index_cell", project_root: projectRoot, scope, worktree_hash: hash });
          }
        }
      },
      focusWindow() {
        focusWindowLocally(windowId);
        sendWindowFocus(windowId);
      },
    };
  }

  function mountProjectIndexSurface(body, windowData) {
    const state = ensureIndexSearchState(windowData.id);
    state.island?.unmount();
    state.island = null;
    state.body = body;
    state.actions = windowActions(windowData.id);
    renderProjectIndexSearch(windowData.id);
  }

  return {
    setIndexStatus,
    handleProjectIndexSearchResults,
    handleProjectIndexSearchError,
    resyncProjectIndexSearch,
    mountProjectIndexSurface,
    disposeIndexSearchWindow,
    indexSearchStateMap,
    pendingIndexOpenTargetsByPreset,
    getIndexStatus,
    openIndexResultTarget,
    indexResultOpens: resultOpens,
  };
}
