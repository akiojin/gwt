import { createUiStateStore } from './ui-state-store.js';
import { mountIsland, createPmChatHost } from './react/islands.js';

function reportDetailsMarkdown(structured) {
  return [structured.details, (structured.refs || []).map(ref => `- ${ref}`).join('\n')]
    .filter(Boolean).join('\n\n');
}

// Stored summary text participates in journal replay validation. Format the
// choices for display without rewriting that durable body or its receipt.
function reportDisplayText(report) {
  const summary = report.structured?.summary;
  const decision = report.kind === 'decision' && summary?.decision;
  if (!decision) return report.body || '';
  const lines = [summary.result];
  for (const [label, key] of [['Impact', 'impact'], ['Owner', 'owner'], ['Next', 'next_action']]) {
    if (summary[key]) lines.push(`${label}: ${summary[key]}`);
  }
  lines.push(`Decision: ${decision.question}`, `Recommended: ${decision.recommendation} (${decision.reason})`,
    ...decision.options.map((option, index) => `${index + 1}. ${option}`),
    'Reply with the option number, or Other: your own answer.');
  return lines.join('\n');
}

// Only adapt diagnostics from the request-task protocol. Titles, history,
// user input and transport keys are passed through unchanged.
function themeError(message) {
  if (typeof message !== 'string') return message;
  return message.replace(/\bRequest task details\b/g, 'Theme details')
    .replace(/\bRequest tasks\b/g, 'Themes')
    .replace(/\brequest task\b/g, 'theme')
    .replace(/\btask(?= (?:store|snapshot|changed)\b)/g, 'theme');
}

// One decision of the gwtd decision queue (Issue #7742), in the one shape
// every surface that draws it reads: the Decide queue, this conversation and
// the Home conversation. Options become numbered choices; a decision without
// options keeps the free-form reply and carries its text.
export function decisionItemFromQueue(item) {
  return {
    id: String(item.id),
    question: item.question || 'Decision needed',
    result: item.materials || null,
    impact: item.impact ?? null,
    owner: item.owner || (item.issue != null ? `Issue #${item.issue}` : null),
    recommendation: item.recommendation ?? null,
    reason: item.reason ?? null,
    options: item.options?.length ? [...item.options] : null,
    detailText: item.detail_text ?? null,
    createdAt: item.created_at ?? null,
    deferred: item.deferred_seq != null,
  };
}

// A decision reads as a PM message: what happened, the question, the
// recommendation with its reason, and the impact, as prose (design item 226).
export function decisionMessageLines(item) {
  if (item.detailText) return [item.detailText];
  return [
    item.result && item.result !== item.question ? item.result : null,
    item.question,
    item.recommendation ? `I recommend: ${item.recommendation}.${item.reason ? ` ${item.reason}` : ''}` : null,
    item.impact,
  ].filter(Boolean);
}

// Explicit PM reports and raw terminal packets share one immutable window version.
// The terminal runtime retains responsibility for buffering and snapshot ordering.
export function createPmWindowModel() {
  const model = createUiStateStore({ windows: {}, changedWindowId: null, resyncRequest: null });
  let requestSequence = 0;
  let paneResultSequence = 0;
  const requests = new Map();
  const validDecisions = decisions => Boolean(decisions) && Array.isArray(decisions.items)
    && Number.isSafeInteger(decisions.waiting_count) && decisions.waiting_count >= 0;
  // Only accepted replies advance the display time, independently for each source.
  function decisionSnapshot(previous, decisions) {
    return validDecisions(decisions)
      ? { decisions, decisionsUpdatedAt: Date.now(), decisionsStale: false }
      : { decisionsStale: Boolean(previous.decisions) };
  }
  const validVersion = version => version && typeof version.epoch === 'string' && version.epoch.length > 0
    && Number.isSafeInteger(version.revision) && version.revision > 0;
  function requestPmReports(windowId, resync = false) {
    const state = model.read().windows[windowId];
    if (!state?.sessionId) return null;
    let request = requests.get(windowId);
    if (!request) {
      request = { applied: 0, issued: 0, force: null, needsSnapshot: true };
      requests.set(windowId, request);
    }
    if (resync) { request.needsSnapshot = true; request.force = null; }
    if (request.needsSnapshot && request.force !== null) {
      return { kind: 'load_pm_reports', id: windowId, request_id: request.force, version: null };
    }
    const requestId = ++requestSequence;
    request.issued = requestId;
    if (request.needsSnapshot) request.force = requestId;
    return { kind: 'load_pm_reports', id: windowId, request_id: requestId,
      version: request.needsSnapshot ? null : state.reportsVersion };
  }
  function emptyWindow(windowId, sessionId = null) {
    return { windowId, sessionId, revision: 0, terminal: null,
      reportsVersion: null, reports: [], current: null, error: null, loaded: false,
      requestTasks: null, requestTasksError: null, taskDetail: null, taskMutation: null, conversation: null, chatSend: null, paneResult: null,
      decisions: null, decisionRequest: null };
  }
  function bindPmWindowState(windowId, sessionId) {
    model.update(state => {
      const previous = state.windows[windowId];
      if (previous && previous.sessionId === sessionId) return state;
      requests.delete(windowId);
      const next = previous?.sessionId == null ? { ...emptyWindow(windowId, sessionId), terminal: previous?.terminal || null }
        : emptyWindow(windowId, sessionId);
      return { ...state, windows: { ...state.windows, [windowId]: { ...next, revision: (previous?.revision || 0) + 1 } }, changedWindowId: windowId };
    });
  }
  function applyPmWindowReceiveEvent(event) {
    let needsResync = false;
    model.update(state => {
      const previous = state.windows[event.id];
      let next = previous || emptyWindow(event.id);
      if (event.kind === 'pm_reports') {
        if (!previous || event.session_id !== previous.sessionId) return state;
        const request = requests.get(event.id);
        if (!request || !Number.isSafeInteger(event.request_id) || event.request_id <= request.applied
          || event.request_id > request.issued || !validVersion(event.version)) return state;
        const version = previous.reportsVersion;
        // Issue #8121: a delta leaves `reports` out while the list this window
        // holds is current, so only a snapshot must carry it.
        const reportsSent = Array.isArray(event.reports);
        if (request.force !== null) {
          if (event.request_id !== request.force || event.snapshot !== true) return state;
          if (!reportsSent && !event.error) return state;
          if (version?.epoch === event.version.epoch && event.version.revision < version.revision) return state;
        } else {
          if (event.snapshot !== false) return state;
          if (version?.epoch === event.version.epoch && event.version.revision <= version.revision) return state;
          if (!version || version.epoch !== event.version.epoch || event.version.revision !== version.revision + 1) {
            request.needsSnapshot = true;
            needsResync = true;
            return { ...state, resyncRequest: { windowId: event.id,
              expected: version, received: event.version } };
          }
        }
        request.applied = event.request_id;
        request.force = null;
        request.needsSnapshot = false;
        if (version?.epoch === event.version.epoch && version.revision === event.version.revision) return state;
        const taskOverview = event.current?.request_tasks;
        // A newer reports envelope can carry an older TaskStore snapshot.
        let taskError = null;
        if (!taskOverview) taskError = event.error || 'Themes are unavailable. Reload this page to try again.';
        else if (taskOverview.state === 'error') taskError = themeError(taskOverview.message);
        else if (taskOverview.state === 'ready' && (!Number.isSafeInteger(taskOverview.revision)
          || taskOverview.revision < (previous.requestTasks?.revision ?? 0))) {
          taskError = 'The theme list is older than expected or has an invalid revision. Reload themes to try again.';
        }
        // A Current-card failure fences only that card; saved reports still apply (#6950).
        const currentFailed = Boolean(event.error || event.current_error);
        next = { ...next, reportsVersion: event.version, error: event.error || event.current_error || null, loaded: true,
          requestTasks: taskError ? previous.requestTasks : (taskOverview || null),
          requestTasksError: taskError,
          tasksUpdatedAt: taskError ? previous.tasksUpdatedAt : Date.now(),
          currentUpdatedAt: currentFailed ? previous.currentUpdatedAt : event.current ? Date.now() : null,
          current: currentFailed ? previous.current : (event.current || null),
          // The gwtd decision queue (Issue #7742). An unreadable queue sends
          // none: the last applied queue stays.
          ...decisionSnapshot(previous, event.decisions),
          reports: event.error || !reportsSent ? previous.reports : event.reports.map(report => ({ ...report,
            content: report.structured ? { type: 'text', body: reportDisplayText(report) }
              : { type: 'markdown', body: report.body || '' },
            // SPEC #5016 AC-019: only durable Markdown is kept; host HTML is not.
            detailsContent: report.structured ? { type: 'markdown', body: reportDetailsMarkdown(report.structured) } : null })) };
        if (next.taskDetail?.data && (taskError || (taskOverview?.revision > next.taskDetail.revision))) {
          next.taskDetail = { ...next.taskDetail, stale: true };
        }
      } else if (event.kind === 'decision_result') {
        // The result carries the queue as it is after the operation, so the
        // removal or the new order shows without waiting for the next poll.
        const request = previous?.decisionRequest;
        if (request?.status !== 'pending' || event.request_id !== request.requestId) return state;
        // A refusal carries the current queue too (a decision answered
        // elsewhere first is no longer in it), so it applies either way.
        next = { ...next,
          ...decisionSnapshot(previous, event.decisions),
          decisionRequest: { ...request, status: event.ok ? 'ok' : 'failed',
            error: event.ok ? null : event.error || 'The decision queue refused the request.' } };
      } else if (event.kind === 'pm_request_task') {
        const mutation = previous?.taskMutation;
        const selected = previous?.taskDetail;
        if (mutation?.status === 'pending' && event.request_id === mutation.requestId) {
          const result = event.result;
          const recorded = result?.state === 'ready' && result.receipt?.action === mutation.action
            && result.receipt.operation_id === mutation.operationId
            && Number.isSafeInteger(result.receipt.revision) && result.receipt.revision > mutation.revision;
          if (!recorded && result?.state !== 'error') return state;
          next = { ...next, taskMutation: { ...mutation, status: recorded ? 'recorded' : 'error',
            receiptRevision: recorded ? result.receipt.revision : null,
            error: recorded ? null : themeError(result.message) || 'The theme change was not confirmed. Reload details before trying again.' },
            taskDetail: selected?.key === mutation.key ? { ...selected, stale: true } : selected };
          return { ...state, windows: { ...state.windows, [event.id]: { ...next, revision: next.revision + 1 } }, changedWindowId: event.id };
        }
        if (!selected || selected.status !== 'loading' || event.request_id !== selected.requestId) return state;
        const result = event.result;
        if (result?.state === 'detail') {
          if (result.key !== selected.key) return state;
          // The acknowledgement can arrive before the refreshed overview.
          const receiptRevision = mutation?.key === selected.key ? mutation.receiptRevision : null;
          if (!Number.isSafeInteger(result.revision)
            || result.revision < Math.max(previous.requestTasks?.revision || 0, selected.revision || 0, receiptRevision || 0)) {
            next = { ...next, taskDetail: { ...selected, status: 'error', stale: true,
              error: 'The theme changed during this read. Reload details to get the current snapshot.' } };
          } else {
            next = { ...next, taskDetail: { ...selected, status: 'ready', stale: false,
              updatedAt: Date.now(), revision: result.revision, data: result.detail, error: null } };
          }
        } else if (result?.state === 'error') {
          next = { ...next, taskDetail: { ...selected, status: 'error', stale: Boolean(selected.data),
            error: themeError(result.message) || 'Theme details could not be read. Reload details to try again.' } };
        } else return state;
      } else if (event.kind === 'pm_conversation') {
        // The host already resolved the session's native record and drops reads
        // of a replaced PM; this guard only keeps a late reply off a rebound window.
        if (!previous || event.session_id !== previous.sessionId || !event.snapshot) return state;
        const snapshot = event.snapshot;
        const conversation = { availability: snapshot.availability || 'unavailable', detail: snapshot.detail || null,
          messages: (snapshot.messages || []).map(message => ({ id: message.id, role: message.role,
            sourceKey: message.role === 'user' && typeof message.source_key === 'string' ? message.source_key : null,
            content: message.role === 'assistant'
              ? message.text_tree?.length
                ? { type: 'markdown_tree', nodes: message.text_tree, body: message.text || '' }
                : { type: 'markdown', body: message.text || '' }
              : { type: 'text', body: message.text || '' } })) };
        if (JSON.stringify(conversation) === JSON.stringify(previous.conversation)) return state;
        next = { ...next, conversation };
      } else if (event.kind === 'pane_send_result') {
        // Every result is receipted on its window: results do not always
        // carry a correlation ID (palette / CLI sends), and the Decide
        // surface settles the answer it sent from the window receipt. Only a
        // result carrying the exact request ID may settle a Chat send, so
        // palette replies and expired attempts cannot clear the composer.
        // Session refusals omit the window, but still carry the request ID.
        const correlatedId = Number.isSafeInteger(event.request_id)
          ? Object.keys(state.windows).find(id => state.windows[id].chatSend?.status === 'pending'
            && state.windows[id].chatSend.sequence === event.request_id
            && (event.window_id == null || event.window_id === id))
          : undefined;
        const pendingIds = Object.keys(state.windows)
          .filter(id => state.windows[id].chatSend?.status === 'pending');
        const receiptId = correlatedId ?? event.window_id
          ?? (pendingIds.length === 1 ? pendingIds[0] : undefined);
        let next = state;
        const receiptWindow = receiptId != null ? state.windows[receiptId] : undefined;
        if (receiptWindow) {
          next = { ...state, windows: { ...state.windows, [receiptId]: { ...receiptWindow,
            paneResult: { receipt: ++paneResultSequence, ok: Boolean(event.ok),
              error: event.ok ? null : event.error || 'The PM pane refused the message.' },
            revision: receiptWindow.revision + 1 } }, changedWindowId: receiptId };
        }
        const pending = correlatedId != null ? next.windows[correlatedId] : undefined;
        if (pending?.chatSend?.status !== 'pending') return next;
        const chatSend = { sequence: pending.chatSend.sequence, status: event.ok ? 'sent' : 'failed',
          error: event.ok ? null : event.error || 'The PM pane refused the message.' };
        return { ...next, windows: { ...next.windows, [correlatedId]: { ...pending, chatSend,
          revision: pending.revision + 1 } }, changedWindowId: correlatedId };
      } else if (event.kind === 'terminal_output' || event.kind === 'terminal_snapshot') {
        next = { ...next, terminal: { kind: event.kind, dataBase64: event.data_base64 } };
      } else return state;
      return { ...state, windows: { ...state.windows, [event.id]: { ...next, revision: next.revision + 1 } }, changedWindowId: event.id };
    });
    return needsResync;
  }
  let chatSendSequence = 0;
  function setChatSend(windowId, accept, chatSend) {
    let changed = false;
    model.update(state => {
      const previous = state.windows[windowId];
      if (!previous?.sessionId || !accept(previous.chatSend)) return state;
      changed = true;
      return { ...state, windows: { ...state.windows, [windowId]: { ...previous, chatSend,
        revision: previous.revision + 1 } }, changedWindowId: windowId };
    });
    return changed;
  }
  // The existing pane input path pastes the body and submits it on its own.
  function requestPmChatSend(windowId, text) {
    const sessionId = model.read().windows[windowId]?.sessionId;
    if (!sessionId || !String(text ?? '').trim()) return null;
    const sequence = ++chatSendSequence;
    if (!setChatSend(windowId, current => current?.status !== 'pending', { sequence, status: 'pending', error: null })) return null;
    return { kind: 'pane_send_input', session_id: sessionId, text: `${text}\r`, request_id: sequence };
  }
  function failPendingChatSend(windowId, error, sequence = null) {
    const current = model.read().windows[windowId]?.chatSend;
    return setChatSend(windowId, send => send?.status === 'pending' && (sequence === null || send.sequence === sequence),
      { sequence: current?.sequence, status: 'failed', error });
  }
  const markPmChatSendUnavailable = windowId => failPendingChatSend(windowId,
    'The PM connection is not connected. Reconnect, then send again.');
  const expirePmChatSend = (windowId, sequence = null) => failPendingChatSend(windowId,
    'Delivery was not confirmed. Check the execution log before sending again.', sequence);
  // Answers and deferrals go to the gwtd decision queue, never through the
  // PM pane. One decision request is in flight per window.
  function requestPmDecision(windowId, decisionId, action, answer) {
    const previous = model.read().windows[windowId];
    if (!previous?.sessionId || !decisionId || previous.decisionRequest?.status === 'pending') return null;
    if (action === 'answer' && !String(answer ?? '').trim()) return null;
    const requestId = ++requestSequence;
    model.update(state => ({ ...state, windows: { ...state.windows, [windowId]: { ...previous,
      decisionRequest: { requestId, decisionId, action, status: 'pending', error: null },
      revision: previous.revision + 1 } }, changedWindowId: windowId }));
    return action === 'answer'
      ? { kind: 'answer_decision', id: windowId, request_id: requestId, decision_id: decisionId, answer: String(answer).trim() }
      : { kind: 'defer_decision', id: windowId, request_id: requestId, decision_id: decisionId };
  }
  const requestPmDecisionAnswer = (windowId, decisionId, answer) => requestPmDecision(windowId, decisionId, 'answer', answer);
  const requestPmDecisionDefer = (windowId, decisionId) => requestPmDecision(windowId, decisionId, 'defer');
  function failPendingDecisionRequest(windowId, error, requestId = null) {
    const previous = model.read().windows[windowId], request = previous?.decisionRequest;
    if (request?.status !== 'pending' || (requestId !== null && requestId !== request.requestId)) return false;
    model.update(state => ({ ...state, windows: { ...state.windows, [windowId]: { ...previous,
      decisionRequest: { ...request, status: 'failed', error, unconfirmed: true },
      revision: previous.revision + 1 } }, changedWindowId: windowId }));
    return true;
  }
  const markPmDecisionUnavailable = windowId => failPendingDecisionRequest(windowId,
    'The connection is not available. Reconnect, then try again.');
  const expirePmDecision = (windowId, requestId = null) => failPendingDecisionRequest(windowId,
    'The decision queue did not confirm the request. Reload, then check the decision before trying again.', requestId);
  function requestPmConversation(windowId) {
    return model.read().windows[windowId]?.sessionId ? { kind: 'load_pm_conversation', id: windowId } : null;
  }
  function requestPmTaskDetail(windowId, key) {
    const previous = model.read().windows[windowId];
    if (!previous?.sessionId) return null;
    const task = previous.requestTasks?.tasks?.find(task => task.key === key);
    if (key !== null && !task && previous.taskDetail?.key !== key) return null;
    const requestId = ++requestSequence;
    const retained = previous.taskDetail?.key === key ? previous.taskDetail : null;
    model.update(state => ({ ...state, windows: { ...state.windows, [windowId]: { ...previous,
      taskDetail: key === null ? null : { key, title: task?.title || retained?.title, requestId, status: 'loading', data: retained?.data || null,
        updatedAt: retained?.updatedAt, revision: retained?.revision ?? null, stale: Boolean(retained?.stale), error: null },
      revision: previous.revision + 1 } }, changedWindowId: windowId }));
    return key === null ? null : { kind: 'load_pm_request_task', id: windowId, request_id: requestId, task_key: key };
  }
  function markPmTaskDetailUnavailable(windowId, requestId = null) {
    const previous = model.read().windows[windowId], selected = previous?.taskDetail;
    if (selected?.status !== 'loading' || (requestId !== null && requestId !== selected.requestId)) return;
    model.update(state => ({ ...state, windows: { ...state.windows, [windowId]: { ...previous,
      taskDetail: { ...selected, status: 'error', stale: Boolean(selected.data),
        error: 'The read was not confirmed. Reconnect, then reload details.' },
      revision: previous.revision + 1 } }, changedWindowId: windowId }));
  }
  function requestPmTaskMutation(windowId, reason, action, evidence = null) {
    const previous = model.read().windows[windowId], selected = previous?.taskDetail;
    const statuses = action === 'reopen' ? ['completed'] : ['pending', 'in_progress', 'waiting', 'completed'];
    if (!previous?.sessionId || previous.taskMutation?.status === 'pending' || selected?.status !== 'ready'
      || selected.stale || !statuses.includes(selected.data?.status)
      || selected.revision < (previous.requestTasks?.revision || 0) || !String(reason ?? '').trim()) return null;
    if (action === 'complete' && (!['pending', 'in_progress', 'waiting'].includes(selected.data?.status)
      || selected.data.review_required !== false || !Number.isSafeInteger(selected.data.condition_revision)
      || selected.data.condition_revision < 1 || !Number.isSafeInteger(selected.data.review_generation)
      || selected.data.review_generation < 1 || !String(evidence ?? '').trim())) return null;
    if (action === 'update' && (!selected.data?.editable_draft || !evidence
      || !String(evidence.title ?? '').trim() || !String(evidence.purpose ?? '').trim()
      || !Array.isArray(evidence.completion_conditions) || !evidence.completion_conditions.length
      || evidence.completion_conditions.some(value => !String(value ?? '').trim()))) return null;
    const requestId = ++requestSequence, operationId = `task-${action}-${globalThis.crypto.randomUUID()}`;
    model.update(state => ({ ...state, windows: { ...state.windows, [windowId]: { ...previous,
      taskMutation: { action, key: selected.key, requestId, operationId, revision: selected.revision, status: 'pending', error: null },
      revision: previous.revision + 1 } }, changedWindowId: windowId }));
    return { kind: `${action}_pm_request_task`, id: windowId, request_id: requestId, task_key: selected.key,
      request: { operation_id: operationId, expected_revision: selected.revision, reason,
        ...(action === 'update' ? { task: { ...selected.data.editable_draft, id: '',
          title: evidence.title, purpose: evidence.purpose, completion_conditions: evidence.completion_conditions } }
          : { task_id: '', ...(action === 'complete' ? { condition_revision: selected.data.condition_revision,
            review_generation: selected.data.review_generation, evidence: [evidence] } : {}) }) } };
  }
  function requestPmTaskCancel(windowId, reason) { return requestPmTaskMutation(windowId, reason, 'cancel'); }
  function requestPmTaskReopen(windowId, reason) { return requestPmTaskMutation(windowId, reason, 'reopen'); }
  function requestPmTaskComplete(windowId, reason, evidence) { return requestPmTaskMutation(windowId, reason, 'complete', evidence); }
  function requestPmTaskUpdate(windowId, reason, draft) { return requestPmTaskMutation(windowId, reason, 'update', draft); }
  function markPmTaskMutationUnavailable(windowId, requestId) {
    const previous = model.read().windows[windowId], mutation = previous?.taskMutation;
    if (mutation?.status !== 'pending' || mutation.requestId !== requestId) return;
    model.update(state => ({ ...state, windows: { ...state.windows, [windowId]: { ...previous,
      taskMutation: { ...mutation, status: 'error', error: 'The theme change was not confirmed. Reconnect, then reload details before trying again.' },
      taskDetail: previous.taskDetail?.key === mutation.key ? { ...previous.taskDetail, stale: true } : previous.taskDetail,
      revision: previous.revision + 1 } }, changedWindowId: windowId }));
  }
  function removePmWindowState(windowId) {
    requests.delete(windowId);
    model.update(state => {
      const { [windowId]: removed, ...windows } = state.windows;
      return removed ? { ...state, windows, changedWindowId: windowId } : state;
    });
  }
  function readPmWindowState() { return model.read(); }
  function subscribePmWindowState(select, render) { return model.subscribe(select, render); }
  return { requestPmReports, requestPmConversation, requestPmTaskDetail, markPmTaskDetailUnavailable, requestPmTaskCancel, requestPmTaskReopen, requestPmTaskComplete, requestPmTaskUpdate, markPmTaskMutationUnavailable, requestPmChatSend, markPmChatSendUnavailable, expirePmChatSend, requestPmDecisionAnswer, requestPmDecisionDefer, markPmDecisionUnavailable, expirePmDecision, bindPmWindowState, applyPmWindowReceiveEvent, removePmWindowState, readPmWindowState, subscribePmWindowState };
}

export function createPmChat({ document, root, sessionId, onLogVisibility, onChatVisible = () => {}, onTaskDetail = () => {}, onTaskCancel = () => {}, onTaskReopen = () => {}, onSend = () => {}, onAnswerDecision = () => {}, onDeferDecision = () => {}, onOpenTerminal = () => false,
  onDecisionsWaiting = () => {}, onReviewAttention = () => {},
  copyText = text => document.defaultView.navigator.clipboard.writeText(text) }) {
  let session = sessionId;
  let disposed = false;
  let includeCompleted = false;
  let activeView = 'home';
  let chatSend = null;
  let draftSend = null;
  let publishedWaiting;
  let publishedReviews;
  // SPEC #5016 HSF: the shared needs_human value the status strip reads.
  let humanAttention = null;

  const home = createUiStateStore(null);
  const progress = createUiStateStore(null);
  const decide = createUiStateStore(null);
  const store = createUiStateStore(null);
  const host = createPmChatHost(root);
  let latestState;
  let terminalUnavailable = false;
  let messageTarget = null;
  let missingMessage = false;

  function publish() {
    if (disposed) return;
    store.update(() => ({ state: latestState, activeView, includeCompleted, humanAttention, terminalUnavailable,
      missingMessage, items: latestDecisions.items, pendingDecision, decisionSendError, deferNotice,
      reply: latestDecisions.items.find(item => item.id === replyTarget),
      pending: chatSend?.status === 'pending' || (pendingDecision != null && draftAnswer === pendingDecision.id),
      hasDraft: Boolean(host.draft()?.trim()) }));
  }
  function showView(value) {
    if (disposed) return;
    if (activeView === 'reports') host.remember();
    activeView = value;
    publish();
    onLogVisibility(value === 'log');
    if (value === 'reports') host.restore();
    if (value === 'chat') {
      host.end();
      onChatVisible();
    }
  }
  const showHome = () => showView('home');
  const showDecisions = () => showView('decide');
  const showProgress = () => showView('progress');
  const showChat = () => showView('chat');
  const showTasks = () => showView('tasks');
  const showReports = () => showView('reports');

  function revealMessageTarget() {
    if (messageTarget == null || latestState?.conversation?.availability !== 'ready') return;
    missingMessage = !host.reveal(messageTarget);
    messageTarget = null;
    publish();
  }
  function showMessage(id) {
    if (disposed) return;
    messageTarget = String(id);
    showChat();
    revealMessageTarget();
  }
  function openTerminal() {
    terminalUnavailable = onOpenTerminal(session) === false;
    publish();
  }
  // Derive the Home island state from the same window snapshot the other
  // views read, so every surface reports the same numbers (SPEC #7007 AC-6).
  // Unknown stays unknown: decisions are counted only once reports have
  // loaded. What was completed today is shown on the Themes screen, never
  // on this entry screen (Issue 7643).
  function renderHome(state, decisions) {
    const overview = state?.requestTasks ?? null;
    home.update(() => ({ overview, decisionsWaiting: decisions.waiting,
      loaded: Boolean(state?.loaded), tasksUpdatedAt: state?.tasksUpdatedAt,
      staleDecisionsAt: state?.decisionsStale ? state.decisionsUpdatedAt : null,
      stale: Boolean(state?.requestTasksError) && overview !== null }));
  }
  // Progress reads the same snapshot: the request-task overview plus the
  // live-facts active windows. The windows stay a separate frame because
  // no frontend join key links a window to a request task.
  function renderProgress(state) {
    const facts = state?.current?.facts ?? null;
    progress.update(() => ({
      loaded: Boolean(state?.loaded),
      overview: state?.requestTasks ?? null,
      error: state?.requestTasksError ?? null,
      tasksUpdatedAt: state?.tasksUpdatedAt,
      activeWindows: facts ? (facts.active_windows || []).map(item => ({
        issueNumber: item.issue_number ?? null,
        title: item.title || null,
        lastActivityAt: item.last_activity_at ?? null,
      })) : null,
    }));
  }
  function receiveHumanAttention(count) {
    if (disposed) return;
    humanAttention = Number.isFinite(count) ? count : null;
    publish();
  }
  // Decide lists the gwtd decision queue in the order the backend returns
  // it (newest first, deferred decisions at the tail). Typed options become
  // numbered choices; a decision without options keeps the free-form reply.
  let pendingDecision = null;
  let decisionSendError = null;
  let settledDecisionRequest = 0;
  // The composer draft that is travelling as a free-form answer.
  let draftAnswer = null;
  let deferFromChat = false;
  let deferNotice = null;
  let deferCount = 0;
  let replyTarget = null;
  let latestDecisions = { items: [], answered: {}, waiting: null };
  function decisionItems(state) {
    return (state?.decisions?.items || []).map(decisionItemFromQueue);
  }
  // The queue's own result settles an answer or a deferral exactly once.
  function observeDecisionRequest(request, items) {
    pendingDecision = request?.status === 'pending' ? { id: request.decisionId, action: request.action } : null;
    if (!request || request.status === 'pending' || request.requestId === settledDecisionRequest) return null;
    settledDecisionRequest = request.requestId;
    const fromDraft = draftAnswer === request.decisionId;
    draftAnswer = null;
    // SPEC #7007 T-014 / T-016: the queue's error is internal wording that
    // can name the decision's identifier; the surfaces say what happened and
    // the next step instead.
    if (request.status !== 'ok') {
      const stillListed = items.some(item => item.id === request.decisionId);
      if (request.unconfirmed) {
        const message = 'Delivery was not confirmed. The decision may have changed. Reload the project before trying again.';
        if (stillListed) decisionSendError = { id: request.decisionId, message };
        else deferNotice = { id: null, message };
        return null;
      }
      if (!stillListed) {
        decisionSendError = null;
        deferNotice = { id: null, message: request.action === 'defer'
          ? 'This decision was already settled elsewhere. Nothing was deferred. No further action is needed.'
          : 'This decision was already settled elsewhere. Your answer was not recorded. No further action is needed.' };
        return null;
      }
      decisionSendError = { id: request.decisionId, message: request.action === 'defer'
        ? 'The decision was not deferred. Reload this window, then try again.'
        : 'The answer was not recorded. Reload this window, then try again.' };
      return null;
    }
    decisionSendError = null;
    if (request.action === 'defer') {
      const others = items.some(item => item.id !== request.decisionId);
      deferCount += 1;
      deferNotice = { id: request.decisionId, message: others
        ? 'Kept waiting and moved to the end of the queue.'
        : 'Kept waiting. No other decision is waiting.' };
      return others && deferFromChat ? 'focus-next' : null;
    }
    deferNotice = { id: null, message: 'Answer sent. The waiting session continues with it.' };
    if (fromDraft) host.clearDraft();
    if (replyTarget === request.decisionId) replyTarget = null;
    return null;
  }
  // Issue #7742 AC-4: the waiting count is the queue's own `waiting_count`,
  // taken as-is. Home, Decide and the shared attention model all read this
  // one value; nothing here recounts the items.
  function deriveDecisions(state) {
    const items = decisionItems(state);
    const effect = observeDecisionRequest(state?.decisionRequest ?? null, items);
    const waiting = state?.loaded && state.decisions ? state.decisions.waiting_count : null;
    if (!items.some(item => item.id === replyTarget)) replyTarget = null;
    latestDecisions = { items, answered: {}, waiting, effect };
    return latestDecisions;
  }
  function renderDecisionSurfaces(state) {
    const decisions = deriveDecisions(state);
    renderHome(state, decisions);
    renderDecisions(state, decisions);
    publishWaitingDecisions(decisions);
    return decisions;
  }
  // SPEC #5016 HSK: the shared attention model gets the same waiting count
  // that Home shows; `null` while the queue is not loaded.
  function publishWaitingDecisions({ items, waiting }) {
    const ids = waiting == null ? null : items.map(item => item.id);
    const key = JSON.stringify([waiting, ids]);
    if (key === publishedWaiting) return;
    publishedWaiting = key;
    onDecisionsWaiting(ids && { waiting, ids });
  }
  // SPEC #5016 HSV: unresolved reviews from the PM current facts join the
  // shared attention model; `null` when this window has not observed them.
  function publishReviewAttention(facts) {
    const items = Array.isArray(facts?.review_attention) ? facts.review_attention : null;
    const key = JSON.stringify(items);
    if (key === publishedReviews) return;
    publishedReviews = key;
    onReviewAttention(items);
  }
  function renderDecisions(state, { items, answered, waiting }) {
    decide.update(() => ({
      loaded: Boolean(state?.loaded),
      error: state?.error ? (items.length
        ? 'Decisions could not be refreshed. Reload the project before answering.'
        : 'The current list is unavailable. Reload the project to check for decisions.') : null,
      decisions: items,
      staleDecisionsAt: state?.decisionsStale ? state.decisionsUpdatedAt : null,
      waiting,
      sending: pendingDecision != null,
      pendingId: pendingDecision?.action === 'answer' ? pendingDecision.id : null,
      sendError: decisionSendError,
      answered,
      deferNotice: deferNotice?.message ?? null,
      deferCount,
    }));
  }
  // Every answer — a numbered option or a free-form reply — is one queue
  // operation, so both surfaces settle the same decision the same way.
  function sendDecisionAnswer(item, answerText, fromDraft = false) {
    decisionSendError = null;
    deferNotice = null;
    draftAnswer = fromDraft ? item.id : null;
    if (onAnswerDecision(item.id, answerText) === false) {
      // The request was not issued (no session, or another one in flight):
      // keep the decision actionable and say why on its card.
      draftAnswer = null;
      decisionSendError = { id: item.id,
        message: 'The answer could not be sent. The decision may still be waiting. Check the connection and try again.' };
    }
    renderDecisionSurfaces(latestState);
    publish();
  }
  function answerDecision(item, optionIndex) {
    if (disposed || pendingDecision) return;
    const optionText = item.options?.[optionIndex];
    if (optionText == null) return;
    sendDecisionAnswer(item, `${optionIndex + 1}. ${optionText}`);
  }
  function replyToDecision(item) {
    if (disposed || latestState?.chatSend?.status === 'pending' || pendingDecision) return;
    replyTarget = item.id;
    showChat();
    host.focusDraft();
  }
  function clearReplyTarget() {
    if (disposed) return;
    replyTarget = null;
    publish();
    host.focusDraft();
  }
  // Deferring is not an answer: the queue keeps the decision waiting and
  // moves it to its tail, so the next one comes first on both surfaces.
  function deferDecision(item, fromChat = false) {
    if (disposed || pendingDecision) return;
    decisionSendError = null;
    deferNotice = null;
    deferFromChat = fromChat;
    if (onDeferDecision(item.id) === false) {
      decisionSendError = { id: item.id,
        message: 'The request could not be sent. The decision was not deferred. Check the connection and try again.' };
    }
    renderDecisionSurfaces(latestState);
    publish();
  }
  function renderComposer(next) {
    if (next?.status === 'pending' && draftSend?.sequence === null) draftSend.sequence = next.sequence;
    // A confirmed delivery clears only the draft that was sent.
    if (next?.status === 'sent' && chatSend?.status === 'pending' && draftSend?.sequence === next.sequence) {
      host.clearDraft();
    }
    if (next?.status !== 'pending') draftSend = null;
    chatSend = next || null;
  }
  function submitDraft(event) {
    event?.preventDefault();
    if (disposed || chatSend?.status === 'pending' || !host.draft().trim()) return;
    // Issue #8510: a send moves the conversation to the bottom; the next update then
    // keeps following because the reader is at the tail.
    host.end();
    const target = latestDecisions.items.find(item => item.id === replyTarget);
    if (target) {
      if (!pendingDecision) sendDecisionAnswer(target, host.draft().trim(), true);
      return;
    }
    draftSend = { sequence: null };
    onSend(host.draft());
    if (draftSend?.sequence === null) draftSend = null;
  }
  function draftKeydown(event) {
    if (event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing || event.keyCode === 229) return;
    submitDraft(event);
  }

  function update(state) {
    if (disposed || !state) return;
    setSession(state.sessionId);
    const changed = latestState?.conversation !== state.conversation;
    const following = changed && host.following();
    host.beforeUpdate();
    latestState = state;
    const decisions = renderDecisionSurfaces(state);
    renderProgress(state);
    renderComposer(state.chatSend);
    publish();
    if (following) host.end();
    if (decisions.effect === 'focus-next') host.focusNext();
    host.afterUpdate();
    revealMessageTarget();
    publishReviewAttention(state.current?.facts);
  }
  function setSession(nextSession) {
    if (disposed || session === nextSession) return;
    session = nextSession;
    includeCompleted = false;
    terminalUnavailable = missingMessage = false;
    messageTarget = pendingDecision = decisionSendError = draftAnswer = deferNotice = replyTarget = null;
    latestDecisions = { items: [], answered: {}, waiting: null };
    host.reset();
    draftSend = chatSend = null;
    latestState = { sessionId: session, revision: 0, reports: [], loaded: false };
    showHome();
  }
  function dispose() {
    if (disposed) return;
    disposed = true;
    island.unmount();
    host.dispose();
  }
  const actions = {
    toggleCompleted() { includeCompleted = !includeCompleted; publish(); },
    showView, showMessage, openTerminal, onTaskDetail, onTaskCancel, onTaskReopen,
    answerDecision, replyToDecision, deferDecision, clearReplyTarget, submitDraft, draftKeydown,
    decisionMessageLines, copyText,
    draftChanged() {
      if (Boolean(host.draft()?.trim()) !== store.read().hasDraft) publish();
    },
    createTask: () => { showChat(); host.focusDraft(); } };
  const island = mountIsland('pm-chat', root, { store, home, progress, decide, actions, host });
  update({ sessionId, revision: 0, reports: [], loaded: false });
  showHome();
  return { update, setSession, showHome, showDecisions, showProgress, showChat, showMessage, showTasks, showReports, receiveHumanAttention, dispose,
    isChatVisible: () => !disposed && activeView === 'chat' };
}
