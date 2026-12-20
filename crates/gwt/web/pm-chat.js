import { createUiStateStore } from './ui-state-store.js';
import { renderUiContent } from './ui-content.js';
import { createTaskHome } from './task-home.js';
import { createTaskDecisions } from './task-decisions.js';
import { createTaskProgress } from './task-progress.js';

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
              // SPEC #5016 AC-019: only durable text is kept; host HTML is not.
              ? { type: 'markdown', body: message.text || '' }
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

// Read-only report view. The caller owns polling and the unchanged terminal.
export function createPmChat({ document, root, sessionId, onLogVisibility, onChatVisible = () => {}, onTaskDetail = () => {}, onTaskCancel = () => {}, onTaskReopen = () => {}, onSend = () => {}, onAnswerDecision = () => {}, onDeferDecision = () => {}, onOpenTerminal = () => false,
  onDecisionsWaiting = () => {}, onReviewAttention = () => {},
  copyText = text => document.defaultView.navigator.clipboard.writeText(text) }) {
  let session = sessionId;
  let disposed = false;
  let logs = false;
  let activeView = 'home';
  let includeCompleted = false;
  let tasksDigest = '';
  let chatDigest;
  let chatSend = null;
  let draftSend = null;
  let publishedWaiting;
  let publishedReviews;
  // SPEC #5016 HSF: the shared needs_human value the status strip reads.
  let humanAttention = null;
  const taskRows = new Map();
  let digest = '';
  let currentDigest;
  let latestState;
  let scrollTop = 0;
  let followTail = true;
  const expandedReports = new Set();
  const expandedChatGroups = new Set();
  const element = (tag, className, text) => {
    const node = document.createElement(tag);
    node.className = className;
    if (text) node.textContent = text;
    return node;
  };
  root.classList.add('pm-chat');
  const toolbar = element('div', 'pm-chat__toolbar');
  toolbar.setAttribute('role', 'group');
  toolbar.setAttribute('aria-label', 'PM view');
  const homeButton = element('button', '', 'Home');
  const decideButton = element('button', '', 'Decide');
  const progressButton = element('button', '', 'Progress');
  const chatButton = element('button', '', 'Chat');
  const tasksButton = element('button', '', 'Themes');
  const reportsButton = element('button', '', 'Reports');
  const logButton = element('button', '', 'Execution log');
  homeButton.type = decideButton.type = progressButton.type = chatButton.type = tasksButton.type
    = reportsButton.type = logButton.type = 'button';
  toolbar.append(homeButton, decideButton, progressButton, chatButton, tasksButton, reportsButton, logButton);
  // SPEC #7007: the task-centered Home island is the entry view. Its actions
  // reuse the existing surfaces: creating a task goes through the PM chat
  // composer (the request-task intake path), reviewing decisions opens the
  // Decide surface, and progress opens the Progress surface.
  const taskHome = createTaskHome({ document,
    onCreateTask: () => { showView('chat'); draft.focus(); },
    onReviewDecisions: () => showView('decide'),
    onViewProgress: () => showView('progress'),
  });
  // SPEC #7007 T-010 / T-023, Issue #7742: waiting decisions are read from
  // the gwtd decision queue and drawn in exactly two places — the Decide
  // island (the queue) and the PM conversation, where each one reads as a PM
  // message. Answers and deferrals are queue operations: gwtd delivers an
  // answer straight to the waiting session, and the queue it returns is the
  // only thing that retires or reorders a decision here.
  const taskDecisions = createTaskDecisions({ document,
    onAnswerDecision: (item, optionIndex) => answerDecision(item, optionIndex),
    onReplyInChat: item => replyToDecision(item),
    onDeferDecision: item => deferDecision(item),
  });
  // SPEC #7007 T-012: the Progress island reads the same window snapshot
  // as Home and Decide. Its detail action reuses the existing task detail
  // read, which renders in the Tasks view, so the view switches with it.
  const taskProgress = createTaskProgress({ document,
    onCreateTask: () => { showView('chat'); draft.focus(); },
    onReviewDecision: () => showView('decide'),
    onViewTaskDetails: key => { onTaskDetail(key); showView('tasks'); },
    onViewAllTasks: () => showView('tasks'),
  });
  const chatBody = element('section', 'pm-chat__chat');
  chatBody.setAttribute('aria-label', 'PM conversation');
  const chatActions = element('div', 'pm-chat__toolbar');
  const terminalButton = element('button', '', 'Open terminal in Works');
  terminalButton.type = 'button';
  chatActions.append(terminalButton);
  const terminalStatus = element('p', 'pm-chat__notice pm-chat__terminal-status');
  terminalStatus.setAttribute('role', 'status');
  terminalStatus.hidden = true;
  const chatNotice = element('p', 'pm-chat__notice');
  chatNotice.setAttribute('role', 'status');
  const chatLog = element('div', 'pm-chat__conversation');
  chatLog.setAttribute('role', 'log');
  chatLog.setAttribute('aria-label', 'PM conversation messages');
  const composer = element('form', 'pm-chat__composer');
  composer.setAttribute('aria-label', 'Message PM');
  const draft = element('textarea', 'pm-chat__draft');
  draft.setAttribute('aria-label', 'Message to PM');
  draft.rows = 2;
  draft.placeholder = 'Message PM (Enter to send, Shift+Enter for a new line)';
  const sendButton = element('button', '', 'Send');
  sendButton.type = 'submit';
  const composerStatus = element('p', 'pm-chat__composer-status');
  composerStatus.setAttribute('aria-live', 'polite');
  // A free-form answer to one decision: while a reply target is set, the
  // composer's next message is recorded as the answer to that decision.
  const replyChip = element('div', 'pm-chat__reply-target');
  replyChip.hidden = true;
  const replyLabel = element('span', 'pm-chat__reply-target-label');
  const cancelReply = element('button', '', 'Cancel reply');
  cancelReply.type = 'button';
  replyChip.append(replyLabel, cancelReply);
  composer.append(replyChip, draft, sendButton, composerStatus);
  // Issue #7644: says when the message a theme came from is not shown here.
  const targetNotice = element('p', 'pm-chat__notice');
  targetNotice.setAttribute('role', 'status');
  targetNotice.dataset.pmMessageTargetNotice = '';
  targetNotice.hidden = true;
  chatBody.append(chatActions, chatNotice, targetNotice, chatLog, composer);
  const tasksBody = element('section', 'pm-chat__tasks');
  tasksBody.setAttribute('aria-label', 'Themes');
  const tasksHeader = element('div', 'pm-chat__history-header');
  const completedButton = element('button', '', 'Include completed');
  completedButton.type = 'button';
  completedButton.setAttribute('aria-pressed', 'false');
  tasksHeader.append(element('h2', '', 'Themes'), completedButton);
  const tasksNotice = element('p', 'pm-chat__notice');
  tasksNotice.setAttribute('role', 'status');
  const taskList = element('div', 'pm-chat__task-list');
  const taskDetail = element('section', 'pm-chat__task-detail');
  taskDetail.setAttribute('aria-label', 'Selected theme details');
  taskDetail.hidden = true;
  const detailHeading = element('h3', '', 'Selected theme details');
  detailHeading.tabIndex = -1;
  const detailActions = element('div', 'pm-chat__toolbar');
  const reloadDetail = element('button', '', 'Reload details');
  const closeDetail = element('button', '', 'Close details');
  reloadDetail.type = closeDetail.type = 'button';
  detailActions.append(reloadDetail, closeDetail);
  const detailNotice = element('p', 'pm-chat__notice');
  detailNotice.setAttribute('aria-live', 'polite');
  const detailContent = element('div', '');
  const mutationControls = element('div', 'pm-chat__task-cancel');
  const mutationLabel = element('label', '', 'Reason for this theme change');
  const mutationReason = element('textarea', 'pm-chat__task-cancel-reason');
  mutationReason.setAttribute('aria-label', 'Reason for this theme change');
  mutationReason.maxLength = 1000;
  mutationReason.rows = 2;
  mutationLabel.append(mutationReason);
  const cancelTask = element('button', '', 'Cancel theme');
  const reopenTask = element('button', '', 'Reopen theme');
  cancelTask.type = reopenTask.type = 'button';
  const mutationStatus = element('p', 'pm-chat__task-cancel-status');
  mutationStatus.setAttribute('aria-live', 'polite');
  mutationControls.append(element('p', 'pm-chat__task-meta', 'Changes tracking only. Reopen requests a fresh PM review. These actions do not stop agents or change Issues or pull requests.'), mutationLabel, cancelTask, reopenTask);
  taskDetail.append(detailHeading, detailActions, detailNotice, mutationStatus, mutationControls, detailContent);
  mutationReason.addEventListener('input', () => renderTaskMutation(latestState));
  cancelTask.addEventListener('click', () => {
    if (!disposed && cancelTask.getAttribute('aria-disabled') === 'false') onTaskCancel(mutationReason.value);
  });
  reopenTask.addEventListener('click', () => {
    if (!disposed && !reopenTask.hidden && reopenTask.getAttribute('aria-disabled') === 'false') onTaskReopen(mutationReason.value);
  });
  reloadDetail.addEventListener('click', () => {
    if (!disposed && latestState?.taskDetail && latestState.taskDetail.status !== 'loading') onTaskDetail(latestState.taskDetail.key);
  });
  closeDetail.addEventListener('click', () => {
    if (disposed) return;
    const key = latestState?.taskDetail?.key;
    onTaskDetail(null);
    const trigger = taskRows.get(key)?.querySelector('.pm-chat__task-detail-button');
    (trigger && root.contains(trigger) ? trigger : completedButton).focus();
  });
  tasksBody.append(tasksHeader, tasksNotice, taskDetail, taskList);
  let selectedDetailKey = null;
  let detailData = null;
  const body = element('div', 'pm-chat__body');
  const currentCard = element('section', 'pm-chat__current');
  currentCard.setAttribute('aria-label', 'PM status');
  const currentDetails = element('details', '');
  const currentSummary = element('summary', 'pm-chat__current-summary');
  const currentContent = element('div', 'pm-chat__current-content');
  currentDetails.append(currentSummary, currentContent);
  currentCard.append(currentDetails);
  const historyHeader = element('div', 'pm-chat__history-header');
  const filter = element('label', 'pm-chat__filter', 'Report kind');
  const kindSelect = element('select', '');
  kindSelect.setAttribute('aria-label', 'Report kind');
  const kindLabels = { all: 'All reports', qa: 'Q&A', progress: 'Progress', blocker: 'Blocker' };
  for (const [kind, label] of Object.entries(kindLabels)) {
    const option = element('option', '', label);
    option.value = kind;
    option.selected = kind === 'all';
    kindSelect.append(option);
  }
  filter.append(kindSelect);
  const notice = element('p', 'pm-chat__notice');
  notice.setAttribute('role', 'status');
  const transcript = element('div', 'pm-chat__transcript');
  transcript.setAttribute('role', 'log');
  transcript.setAttribute('aria-label', 'PM reports');
  historyHeader.append(element('h2', '', 'Reports'), filter);
  body.append(currentCard, historyHeader, notice, transcript);
  const taskWorkspace = element('div', 'pm-chat__workspace');
  taskWorkspace.append(chatBody, tasksBody);
  root.append(toolbar, terminalStatus, taskHome.element, taskDecisions.element, taskProgress.element, body, taskWorkspace);

  function rememberScroll() {
    // Hidden tabs/windows have no layout; their zero offsets are not user intent.
    if (!body.clientHeight) return;
    scrollTop = body.scrollTop;
    followTail = body.scrollHeight - body.clientHeight - scrollTop <= 32;
  }
  function restoreScroll() {
    if (disposed || !body.clientHeight) return;
    body.scrollTop = followTail ? body.scrollHeight : scrollTop;
  }
  body.addEventListener('scroll', rememberScroll);
  const resizeObserver = typeof document.defaultView.ResizeObserver === 'function'
    ? new document.defaultView.ResizeObserver(restoreScroll) : null;
  resizeObserver?.observe(body);

  function showView(value) {
    if (activeView === 'reports') rememberScroll();
    activeView = value;
    logs = value === 'log';
    body.hidden = value !== 'reports';
    taskWorkspace.hidden = value !== 'tasks' && value !== 'chat';
    tasksBody.hidden = value !== 'tasks' && value !== 'chat';
    chatBody.hidden = value !== 'chat';
    taskHome.element.hidden = value !== 'home';
    taskDecisions.element.hidden = value !== 'decide';
    taskProgress.element.hidden = value !== 'progress';
    root.classList.toggle('pm-chat--logs', logs);
    root.classList.toggle('pm-chat--chat', value === 'chat');
    homeButton.setAttribute('aria-pressed', String(value === 'home'));
    decideButton.setAttribute('aria-pressed', String(value === 'decide'));
    progressButton.setAttribute('aria-pressed', String(value === 'progress'));
    chatButton.setAttribute('aria-pressed', String(value === 'chat'));
    tasksButton.setAttribute('aria-pressed', String(value === 'tasks'));
    reportsButton.setAttribute('aria-pressed', String(value === 'reports'));
    logButton.setAttribute('aria-pressed', String(logs));
    onLogVisibility(logs);
    if (value === 'reports') restoreScroll();
    if (value === 'chat') {
      chatLog.scrollTop = chatLog.scrollHeight;
      onChatVisible();
    }
  }
  const showHome = () => showView('home');
  const showDecisions = () => showView('decide');
  const showProgress = () => showView('progress');
  const showChat = () => showView('chat');
  const showTasks = () => showView('tasks');
  const showReports = () => showView('reports');
  // Issue #7644: open the human message a recorded theme came from. A
  // conversation that has not arrived yet is answered once it does.
  let messageTarget = null;
  function revealMessageTarget() {
    if (messageTarget == null || latestState?.conversation?.availability !== 'ready') return;
    const id = messageTarget;
    messageTarget = null;
    const bubble = [...chatLog.querySelectorAll('.pm-chat__bubble--user')]
      .find(node => node.dataset.messageId === id);
    targetNotice.textContent = bubble ? ''
      : 'The message this theme came from is no longer in the conversation shown here. The theme\'s GitHub Issue keeps what was recorded.';
    targetNotice.hidden = !targetNotice.textContent;
    bubble?.scrollIntoView({ block: 'center' });
    bubble?.focus({ preventScroll: true });
  }
  const showMessage = messageId => {
    if (disposed) return;
    messageTarget = String(messageId);
    showChat();
    revealMessageTarget();
  };
  const showLog = () => showView('log');
  const openTerminal = () => {
    terminalStatus.hidden = onOpenTerminal(session) !== false;
    terminalStatus.textContent = terminalStatus.hidden ? ''
      : 'Terminal unavailable in Works. Wait for the current PM session to connect.';
  };
  const filterReports = () => update(latestState);
  const filterTasks = () => {
    includeCompleted = !includeCompleted;
    completedButton.setAttribute('aria-pressed', String(includeCompleted));
    renderTasks(latestState);
  };
  // Derive the Home island state from the same window snapshot the other
  // views read, so every surface reports the same numbers (SPEC #7007 AC-6).
  // Unknown stays unknown: decisions are counted only once reports have
  // loaded. What was completed today is shown on the Themes screen, never
  // on this entry screen (Issue 7643).
  function renderHome(state, decisions) {
    const overview = state?.requestTasks ?? null;
    taskHome.receive({ overview, decisionsWaiting: decisions.waiting,
      loaded: Boolean(state?.loaded), tasksUpdatedAt: state?.tasksUpdatedAt,
      staleDecisionsAt: state?.decisionsStale ? state.decisionsUpdatedAt : null,
      stale: Boolean(state?.requestTasksError) && overview !== null });
  }
  // Progress reads the same snapshot: the request-task overview plus the
  // live-facts active windows. The windows stay a separate frame because
  // no frontend join key links a window to a request task.
  function renderProgress(state) {
    const facts = state?.current?.facts ?? null;
    taskProgress.receive({
      loaded: Boolean(state?.loaded),
      overview: state?.requestTasks ?? null,
      error: state?.requestTasksError ?? null,
      tasksUpdatedAt: state?.tasksUpdatedAt,
      activeWindows: facts ? (facts.active_windows || []).map(item => ({
        issueNumber: item.issue_number ?? null,
        title: item.title || null,
        lastActivityAt: item.last_activity_at ?? null,
      })) : null,
    });
  }
  function receiveHumanAttention(count) {
    if (disposed) return;
    humanAttention = Number.isFinite(count) ? count : null;
    renderCurrent(latestState);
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
  const chatDecisionRows = new Map();
  const decisionControls = new WeakMap();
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
    if (fromDraft) draft.value = '';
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
    renderChatDecisions(decisions);
    renderReplyTarget(decisions);
    publishWaitingDecisions(decisions);
    if (decisions.effect === 'focus-next') {
      chatDecisionRows.get(decisions.items[0]?.id)?.querySelector('button:not([disabled])')?.focus();
    }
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
    taskDecisions.receive({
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
    });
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
    syncComposer();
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
    renderReplyTarget(latestDecisions);
    showChat();
    draft.focus();
  }
  function clearReplyTarget() {
    if (disposed) return;
    replyTarget = null;
    renderReplyTarget(latestDecisions);
    draft.focus();
  }
  function renderReplyTarget({ items }) {
    const target = items.find(item => item.id === replyTarget);
    const text = target ? `Replying to: ${target.question}` : '';
    if (replyLabel.textContent !== text) replyLabel.textContent = text;
    replyChip.hidden = !target;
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
  }
  function renderDecisionControls(controls, item, answered) {
    const busy = pendingDecision != null;
    const error = decisionSendError?.id === item.id ? decisionSendError.message : null;
    // Deferral only reorders the queue; it must not rebuild a focused choice.
    const itemDigest = JSON.stringify({ ...item, deferred: null });
    let view = decisionControls.get(controls);
    if (!view || view.itemDigest !== itemDigest) {
      const status = element('p', '');
      status.setAttribute('role', 'status');
      status.setAttribute('tabindex', '-1');
      const alert = element('p', 'pm-chat__decision-error');
      alert.setAttribute('role', 'alert');
      const retry = element('p', '', 'Choose an option to try again.');
      const options = element('div', 'pm-chat__decision-options');
      for (const [index, option] of (item.options || []).entries()) {
        const button = element('button', 'pm-chat__decision-option', `${index + 1}. ${option}`);
        button.type = 'button';
        button.addEventListener('click', () => answerDecision(item, index));
        options.append(button);
      }
      const reply = element('button', '', 'Other: write a reply');
      reply.type = 'button';
      reply.addEventListener('click', () => replyToDecision(item));
      const later = element('button', '', 'Decide later');
      later.type = 'button';
      later.addEventListener('click', () => deferDecision(item, true));
      options.append(reply, later);
      controls.replaceChildren(status, alert, retry, options);
      view = { itemDigest, status, alert, retry, options, busy: false, focusedControl: null };
      decisionControls.set(controls, view);
    }
    const active = document.activeElement;
    const ownsFocus = view.options.contains(active);
    if (busy && !view.busy) view.focusedControl = ownsFocus ? active : null;
    // Native disabled buttons may blur. Restore only the interaction that
    // started here, while leaving a deliberate move to another control alone.
    const focusStayed = ownsFocus || (view.focusedControl && (!active || active === document.body));
    const statusText = answered ? `Answer sent: ${answered}`
      : pendingDecision?.id === item.id && pendingDecision.action === 'answer' ? 'Sending answer…'
        : deferNotice?.id === item.id ? deferNotice.message : '';
    if (view.status.textContent !== statusText) view.status.textContent = statusText;
    if (view.alert.textContent !== (error || '')) view.alert.textContent = error || '';
    view.alert.hidden = view.retry.hidden = !error;
    if (answered) {
      if (view.options.parentNode === controls) {
        view.options.remove();
        if (focusStayed) view.status.focus({ preventScroll: true });
      }
      view.focusedControl = null;
    } else {
      if (view.options.parentNode !== controls) controls.append(view.options);
      for (const button of view.options.children) if (button.disabled !== busy) button.disabled = busy;
      if (!busy && view.busy) {
        if (focusStayed) view.focusedControl?.focus({ preventScroll: true });
        view.focusedControl = null;
      }
    }
    view.busy = busy;
  }
  // The conversation shows each decision as a PM message: what happened,
  // the question, the recommendation with its reason and the impact read as
  // prose, and the choices are quick replies inside that message.
  // Home shows the same decisions of every open project as one conversation
  // (SPEC #7007 T-021, Issue #7639); Decide stays the queue side.
  function decisionMessage(item) {
    const row = element('article', 'pm-chat__bubble pm-chat__bubble--assistant pm-chat__decision');
    row.dataset.decisionId = item.id;
    row.setAttribute('aria-label', 'PM decision');
    row.append(element('p', 'pm-chat__decision-meta'), element('div', 'pm-chat__decision-text'),
      element('div', 'pm-chat__decision-controls'));
    return row;
  }
  function renderChatDecisions({ items, answered }) {
    const nodes = items.map(item => {
      let row = chatDecisionRows.get(item.id);
      if (!row) {
        row = decisionMessage(item);
        chatDecisionRows.set(item.id, row);
      }
      row.toggleAttribute('data-decision-waiting', !answered[item.id]);
      const meta = answered[item.id] ? 'Decision answered' : item.deferred ? 'Decision waiting · Deferred' : 'Decision waiting';
      if (row.firstChild.textContent !== meta) row.firstChild.textContent = meta;
      const lines = decisionMessageLines(item);
      const text = row.children[1];
      if (text.dataset.digest !== JSON.stringify(lines)) {
        text.dataset.digest = JSON.stringify(lines);
        text.replaceChildren(...lines.map(line => element('p', '', line)));
      }
      renderDecisionControls(row.lastChild, item, answered[item.id]);
      return row;
    });
    for (const [id, row] of chatDecisionRows) {
      if (nodes.includes(row)) continue;
      row.remove();
      chatDecisionRows.delete(id);
    }
    // Move only the rows that are out of place, so a focused choice stays put.
    let cursor = [...chatLog.children].find(node => node.classList.contains('pm-chat__decision')) || null;
    for (const node of nodes) {
      if (node === cursor) cursor = cursor.nextSibling;
      else chatLog.insertBefore(node, cursor);
    }
  }
  function renderTasks(state) {
    renderTaskDetail(state?.taskDetail);
    renderTaskMutation(state);
    const overview = state?.requestTasks;
    const error = state?.requestTasksError;
    const rows = overview?.state === 'ready' ? overview.tasks : [];
    const visible = rows.filter(task => includeCompleted || !['completed', 'cancelled'].includes(task.status));
    const sources = state?.conversation?.availability === 'ready'
      ? state.conversation.messages.filter(message => message.role === 'user' && message.sourceKey)
      : [];
    const nextDigest = JSON.stringify([includeCompleted, rows, sources.map(message => [message.sourceKey, message.id])]);
    if (nextDigest !== tasksDigest) {
      const focusedTaskControl = document.activeElement?.matches('.pm-chat__task-detail-button')
        ? '.pm-chat__task-detail-button' : '.pm-chat__task-criteria > summary';
      const focusedTaskKey = taskList.contains(document.activeElement)
        && document.activeElement?.matches(focusedTaskControl)
        ? document.activeElement.closest('.pm-chat__task')?.dataset.taskKey : null;
      tasksDigest = nextDigest;
      const parents = new Map(rows.map(task => [task.key, task.title]));
      const labels = { pending: 'Pending', in_progress: 'In progress', waiting: 'Waiting', completed: 'Completed', cancelled: 'Cancelled' };
      const nodes = visible.map(task => {
        let row = taskRows.get(task.key);
        if (!row) {
          row = element('article', 'pm-chat__task');
          row.dataset.taskKey = task.key;
          taskRows.set(task.key, row);
        }
        const source = sources.find(message => message.sourceKey === task.source_key);
        const digest = JSON.stringify([task, parents.get(task.parent_key), source?.id]);
        if (row.dataset.digest !== digest) {
          const previousCriteria = row.querySelector('.pm-chat__task-criteria');
          const criteriaOpen = previousCriteria?.hasAttribute('open');
          row.dataset.digest = digest;
          row.classList.toggle('pm-chat__task--child', !!task.parent_key);
          const title = element('h3', '', task.title);
          const meta = element('p', 'pm-chat__task-meta', [labels[task.status], task.assignee || 'Unassigned'].filter(Boolean).join(' · '));
          const fields = [title, meta];
          const detail = element('button', 'pm-chat__task-detail-button', 'View theme details');
          detail.type = 'button';
          detail.addEventListener('click', () => { if (!disposed) onTaskDetail(task.key); });
          fields.push(detail);
          if (task.child_progress) {
            const { total, completed, cancelled } = task.child_progress;
            fields.push(element('p', 'pm-chat__task-meta',
              `Direct subtasks: ${completed} completed · ${cancelled} cancelled · ${total - completed - cancelled} unfinished (${total} total)`));
          }
          if (task.parent_key) fields.push(element('p', 'pm-chat__task-meta', `Part of: ${parents.get(task.parent_key) || 'Parent outside this preview'}`));
          if (task.review_required) fields.push(element('p', 'pm-chat__task-review', 'PM reassessment required'));
          if (task.wait_reason) fields.push(element('p', '', `Waiting: ${task.wait_reason}`));
          if (task.next_action) fields.push(element('p', '', `Next: ${task.next_action}`));
          if (task.criteria_preview) {
            const preview = task.criteria_preview;
            const criteria = element('details', 'pm-chat__task-criteria');
            if (criteriaOpen) criteria.setAttribute('open', '');
            const conditions = element('ol', '');
            for (const condition of preview.completion_conditions) conditions.append(element('li', '', condition));
            criteria.append(element('summary', '', 'Purpose and completion criteria'),
              element('p', '', `Purpose: ${preview.purpose}`),
              element('p', 'pm-chat__task-meta', `Preview. Showing ${preview.completion_conditions.length} of ${preview.completion_condition_total} completion criteria. Text is limited to 240 characters per item.`),
              conditions);
            fields.push(criteria);
          }
          const link = element('button', '', 'Show in conversation');
          link.type = 'button';
          link.disabled = !source;
          link.addEventListener('click', () => {
            if (disposed || latestState?.conversation?.availability !== 'ready') return;
            const message = latestState.conversation.messages.find(message => message.role === 'user'
              && message.sourceKey && message.sourceKey === task.source_key);
            if (!message) return;
            showChat();
            const bubble = [...chatLog.querySelectorAll('.pm-chat__bubble--user')]
              .find(node => node.dataset.messageId === message.id);
            bubble?.scrollIntoView({ block: 'center' });
            bubble?.focus({ preventScroll: true });
          });
          fields.push(link);
          if (!source) fields.push(element('p', 'pm-chat__task-meta', 'The original message is not in the current conversation preview.'));
          row.replaceChildren(...fields);
        }
        return row;
      });
      // Keep stable rows attached: report-only polls cannot disturb reading
      // position or selection inside an unchanged Task summary.
      if (nodes.length !== taskList.children.length || nodes.some((node, index) => taskList.children[index] !== node)) {
        taskList.replaceChildren(...nodes);
      }
      if (focusedTaskKey) nodes.find(node => node.dataset.taskKey === focusedTaskKey)
        ?.querySelector(focusedTaskControl)?.focus();
      const keys = new Set(rows.map(task => task.key));
      for (const key of taskRows.keys()) if (!keys.has(key)) taskRows.delete(key);
    }
    const pending = overview?.pending_intake || 0;
    const summary = overview?.state === 'ready'
      ? `${visible.length} of ${overview.total} recorded themes shown${overview.total > rows.length ? ' (preview limited to 50; unfinished first)' : ''}. ${pending} request${pending === 1 ? '' : 's'} await classification.${!visible.length ? ' No unfinished themes in this preview.' : ''}`
      : overview?.state === 'absent' ? 'No themes have been recorded yet.' : 'Loading themes…';
    const noticeText = error
      ? `Theme data could not be refreshed.${overview ? ` Showing the last confirmed list. Last updated: ${new Date(state.tasksUpdatedAt).toLocaleString()}. Last confirmed summary (stale): ${summary}` : ''} ${error} Reopen Themes after the store is recovered.`
      : summary;
    if (tasksNotice.textContent !== noticeText) tasksNotice.textContent = noticeText;
  }
  function renderTaskDetail(selected) {
    taskDetail.hidden = !selected;
    if (!selected) { selectedDetailKey = null; detailData = null; mutationReason.value = ''; detailContent.replaceChildren(); return; }
    const changedKey = selected.key !== selectedDetailKey;
    if (changedKey) mutationReason.value = '';
    selectedDetailKey = selected.key;
    detailHeading.textContent = selected.title || 'Selected theme details';
    // Retain keyboard focus while the read is pending.
    reloadDetail.setAttribute('aria-disabled', String(selected.status === 'loading'));
    detailNotice.textContent = [selected.status === 'loading' ? 'Loading theme details…' : '',
      selected.stale ? `Showing the last confirmed detail (stale). Last updated: ${new Date(selected.updatedAt).toLocaleString()}. Reload details after recovering the theme store.` : '',
      selected.error || '', selected.data ? `Selected snapshot revision ${selected.revision}. Text below is a bounded preview.` : ''].filter(Boolean).join(' ');
    if (detailData !== selected.data) {
      detailData = selected.data;
      const nodes = [];
      const text = value => value ? value.text + ([...value.text].length < value.total_chars
        ? `\n[Showing ${[...value.text].length} of ${value.total_chars} characters]` : '') : '';
      const paragraph = value => element('p', 'pm-chat__task-detail-text', text(value));
      const data = selected.data;
      if (data) {
        nodes.push(element('h4', '', 'Original request'), data.original ? paragraph(data.original)
          : element('p', '', 'The original request is missing from saved theme data.'),
        element('h4', '', 'Purpose'), paragraph(data.purpose));
        const list = (title, values, total, label) => {
          const items = element('ol', '');
          for (const value of values) { const item = element('li', ''); item.append(paragraph(value)); items.append(item); }
          nodes.push(element('h4', '', title), element('p', 'pm-chat__task-meta', `Showing ${values.length} of ${total} ${label}.`), items);
        };
        list('Completion criteria', data.completion_conditions, data.completion_condition_total, 'completion criteria');
        list('Completion evidence', data.evidence, data.evidence_total, 'evidence references');
        nodes.push(element('h4', '', 'Recent recorded changes'),
          element('p', 'pm-chat__task-meta', `Showing ${data.history.length} of ${data.history_total} recorded changes, newest first. Only changes with a saved theme delta are included.`));
        for (const change of data.history) {
          nodes.push(element('p', 'pm-chat__task-meta', `Revision ${change.revision} · ${change.action} · ${change.actor_kind} · ${text(change.actor_id)} · ${change.at}`), paragraph(change.reason));
        }
      }
      detailContent.replaceChildren(...nodes);
    }
    if (changedKey) { taskDetail.scrollTop = 0; detailHeading.focus(); }
  }
  function renderTaskMutation(state) {
    const selected = state?.taskDetail, mutation = state?.taskMutation;
    const current = mutation?.key === selected?.key ? mutation : null;
    const actionable = ['pending', 'in_progress', 'waiting', 'completed'].includes(selected?.data?.status);
    const reopenable = selected?.data?.status === 'completed';
    if ((!actionable && mutationControls.contains(document.activeElement))
      || (!reopenable && document.activeElement === reopenTask)) reloadDetail.focus();
    mutationControls.hidden = !actionable;
    reopenTask.hidden = !reopenable;
    const disabled = selected?.status !== 'ready' || selected.stale || mutation?.status === 'pending' || !mutationReason.value.trim();
    cancelTask.setAttribute('aria-disabled', String(!actionable || disabled));
    reopenTask.setAttribute('aria-disabled', String(!reopenable || disabled));
    mutationReason.readOnly = mutation?.status === 'pending';
    mutationStatus.textContent = mutation?.status === 'pending'
      ? (current ? (mutation.action === 'reopen' ? 'Reopening theme…' : 'Saving cancellation…')
        : 'Another theme change is awaiting confirmation. Reconnect and reload its details if confirmation does not arrive.')
      : current?.status === 'recorded' ? (current.action === 'reopen' ? 'Reopen recorded. This action requests a fresh PM review.'
        : `Cancellation recorded.${selected?.data?.status === 'cancelled' && !selected.stale ? ' This theme is cancelled.' : ' Reload details to see the current state.'}`)
      : current?.error || (selected?.data?.status === 'cancelled' ? 'This theme is cancelled.' : '');
  }
  function renderChat(conversation) {
    const nextDigest = JSON.stringify(conversation);
    if (chatDigest === nextDigest) return;
    chatDigest = nextDigest;
    const following = chatLog.scrollHeight - chatLog.clientHeight - chatLog.scrollTop <= 32;
    const messages = conversation?.availability === 'ready' ? conversation.messages : [];
    const bubbleFor = message => {
      const user = message.role === 'user';
      const bubble = element('article', `pm-chat__bubble pm-chat__bubble--${user ? 'user' : 'assistant'}`);
      bubble.dataset.messageId = message.id;
      bubble.dataset.role = user ? 'user' : 'assistant';
      bubble.setAttribute('aria-label', user ? 'You' : 'PM');
      if (user) bubble.setAttribute('tabindex', '-1');
      bubble.append(renderUiContent(document, message.content, 'pm-chat__text'));
      return bubble;
    };
    // Within one PM turn only the latest PM message stays open; the earlier ones fold
    // behind a disclosure keyed by the turn's first message. The open state is read from
    // the DOM at render time because the toggle event fires asynchronously.
    for (const group of chatLog.querySelectorAll('details.pm-chat__collapsed')) {
      if (group.open) expandedChatGroups.add(group.dataset.groupKey); else expandedChatGroups.delete(group.dataset.groupKey);
    }
    const nodes = [];
    for (let start = 0; start < messages.length;) {
      let end = start + 1;
      if (messages[start].role !== 'user') while (end < messages.length && messages[end].role !== 'user') end += 1;
      const earlier = messages.slice(start, end - 1);
      if (earlier.length) {
        const key = earlier[0].id;
        const group = element('details', 'pm-chat__collapsed');
        group.dataset.groupKey = key;
        group.open = expandedChatGroups.has(key);
        group.append(element('summary', 'pm-chat__collapsed-summary',
          `${earlier.length} earlier message${earlier.length === 1 ? '' : 's'}`), ...earlier.map(bubbleFor));
        nodes.push(group);
      }
      nodes.push(bubbleFor(messages[end - 1]));
      start = end;
    }
    // Keep the decision messages attached while replacing native messages;
    // native order stays intact and a focused choice keeps its focus.
    const decisionRows = new Set(chatDecisionRows.values());
    for (const node of [...chatLog.children]) if (!decisionRows.has(node)) node.remove();
    const firstDecision = chatLog.firstChild;
    for (const node of nodes) chatLog.insertBefore(node, firstDecision);
    chatNotice.textContent = !conversation ? 'Loading PM conversation…'
      : conversation.availability !== 'ready' ? conversation.detail || 'The PM conversation is unavailable.'
        : messages.length ? '' : 'No conversation yet. Send a message to PM below.';
    chatNotice.hidden = !chatNotice.textContent;
    if (following) chatLog.scrollTop = chatLog.scrollHeight;
    revealMessageTarget();
  }
  function syncComposer() {
    // A free-form decision answer freezes the draft the same way a chat send does.
    const pending = chatSend?.status === 'pending' || (pendingDecision != null && draftAnswer === pendingDecision.id);
    // The sent text stays visible but frozen, so a confirmation clears only what was sent.
    draft.readOnly = pending;
    sendButton.disabled = pending || !draft.value.trim();
    const replyError = decisionSendError && decisionSendError.id === replyTarget ? decisionSendError.message : null;
    const text = pending ? 'Sending…'
      : replyError ? `Not sent: ${String(replyError).replace(/[.\s]+$/, '')}. Your message is kept.`
      : chatSend?.status === 'failed' ? `Not sent: ${String(chatSend.error).replace(/[.\s]+$/, '')}. Your message is kept.` : '';
    if (composerStatus.textContent !== text) composerStatus.textContent = text;
  }
  function renderComposer(next) {
    if (next?.status === 'pending' && draftSend?.sequence === null) draftSend.sequence = next.sequence;
    // A confirmed delivery clears only the draft that was sent.
    if (next?.status === 'sent' && chatSend?.status === 'pending' && draftSend?.sequence === next.sequence) {
      draft.value = '';
    }
    if (next?.status !== 'pending') draftSend = null;
    chatSend = next || null;
    syncComposer();
  }
  function submitDraft(event) {
    event?.preventDefault();
    if (disposed || chatSend?.status === 'pending' || !draft.value.trim()) return;
    // Issue #8510: a send moves the conversation to the bottom; renderChat then
    // keeps following because the reader is at the tail.
    chatLog.scrollTop = chatLog.scrollHeight;
    const target = latestDecisions.items.find(item => item.id === replyTarget);
    if (target) {
      if (!pendingDecision) sendDecisionAnswer(target, draft.value.trim(), true);
      return;
    }
    draftSend = { sequence: null };
    onSend(draft.value);
    if (draftSend?.sequence === null) draftSend = null;
  }
  function draftKeydown(event) {
    if (event.key !== 'Enter' || event.shiftKey || event.isComposing || event.keyCode === 229) return;
    submitDraft(event);
  }
  function renderCurrent(state) {
    const current = state?.current;
    const staleAt = state?.error && state.currentUpdatedAt;
    const nextDigest = JSON.stringify(current ? [current.status, current.facts, current.stale_minutes, staleAt, humanAttention] : null);
    if (currentDigest === nextDigest) return;
    currentDigest = nextDigest;
    const authored = element('section', 'pm-chat__current-authored');
    authored.setAttribute('aria-label', 'PM notes');
    authored.append(element('h3', '', 'PM notes'));
    const appendTime = (parent, label, value) => {
      if (!value || !Number.isFinite(Date.parse(value))) return;
      const node = element('time', '', new Date(value).toLocaleString());
      node.title = node.textContent;
      node.setAttribute('datetime', value);
      parent.append(label, node);
    };
    const status = current?.status;
    const working = status?.items.filter(item => item.kind !== 'waiting').length || 0;
    const waiting = status?.items.filter(item => item.kind === 'waiting').length || 0;
    const heading = element('span', 'pm-chat__current-heading');
    heading.append(element('strong', '', 'PM status'), element('span', '', status ? `${working} working · ${waiting} waiting` : 'Status unavailable'));
    const next = element('span', 'pm-chat__current-next');
    const trigger = element('span', '', status ? `Next: ${status.next_trigger}` : 'No current status reported yet.');
    trigger.title = trigger.textContent;
    next.append(trigger);
    if (status) next.append(element('span', '', ` · User action: ${status.user_action ? 'Requested' : 'None'}`));
    const meta = element('span', 'pm-chat__current-meta');
    appendTime(meta, 'Updated: ', status?.updated_at);
    if (current?.stale_minutes != null) {
      meta.append(element('span', 'pm-chat__current-stale', `${meta.textContent ? ' · ' : ''}PM has not updated for ${current.stale_minutes} minutes`));
    }
    if (staleAt) meta.append(element('span', 'pm-chat__current-stale', ` · Refresh failed. Last updated: ${new Date(staleAt).toLocaleString()}`));
    currentSummary.replaceChildren(heading, next);
    if (meta.textContent) currentSummary.append(meta);
    if (status) {
      const items = element('ul', '');
      for (const item of status.items) {
        const row = element('li', '', `${item.kind === 'waiting' ? 'Waiting' : 'Working'}: ${item.text}`);
        appendTime(row, ' — Started ', item.started_at);
        items.append(row);
      }
      authored.append(items, element('p', '', `Next: ${status.next_trigger}`),
        element('p', '', `User action: ${status.user_action || 'None'}`));
      const updated = element('p', 'pm-chat__current-meta');
      appendTime(updated, 'Updated: ', status.updated_at);
      if (updated.textContent) authored.append(updated);
      if (current.stale_minutes != null) {
        const stale = element('p', 'pm-chat__current-stale', `PM has not updated for ${current.stale_minutes} minutes`);
        stale.setAttribute('role', 'status');
        authored.append(stale);
      }
    } else authored.append(element('p', '', 'No current status reported yet.'));
    const automatic = element('section', 'pm-chat__current-facts');
    automatic.setAttribute('aria-label', 'Live facts');
    automatic.append(element('h3', '', 'Live facts'));
    const facts = current?.facts;
    if (!facts) automatic.append(element('p', '', 'Loading Issues facts…'));
    else {
      const issueLabel = issue => [issue.issue_number ? `#${issue.issue_number}` : '', issue.title].filter(Boolean).join(' ');
      const fact = text => automatic.append(element('p', '', text));
      if (facts.source === 'daemon' || facts.source === 'degraded_cache') {
        automatic.append(element('p', 'pm-chat__current-meta', facts.source === 'daemon'
          ? 'Issues: Connected' : 'Issues: Cached (Issues disconnected)'));
      }
      if (facts.error) automatic.append(element('p', 'pm-chat__current-stale', facts.error));
      const windows = facts.active_windows;
      if (Array.isArray(windows) && (windows.length || (facts.source === 'daemon' && !facts.inventory_incomplete))) {
        fact(`Active windows: ${windows.length}${facts.inventory_incomplete ? ' (partial list)' : ''}`);
        const list = element('ul', '');
        for (const item of windows) {
          const row = element('li', '', issueLabel(item) || 'Agent window');
          appendTime(row, ' — Last activity ', item.last_activity_at);
          list.append(row);
        }
        if (windows.length) automatic.append(list);
      }
      if (facts.queue_head) fact(`Queue head: ${issueLabel(facts.queue_head) || 'Untitled issue'}`);
      else if (facts.source === 'daemon' || facts.source === 'degraded_cache') fact('Queue head: None');
      if (humanAttention != null) fact(`Needs your attention: ${humanAttention}`);
      if (facts.release) fact(`Release: #${facts.release.number} ${facts.release.title}`);
      else if (facts.release_observed_at) fact('Release: No active PR');
      if (facts.pending_update) fact(`Pending update: v${facts.pending_update}`);
      else if (facts.update_known) fact('Pending update: None');
      if (facts.release_observed_at) {
        const observed = element('p', 'pm-chat__current-meta');
        appendTime(observed, 'Release PR observed: ', facts.release_observed_at);
        if (observed.textContent) automatic.append(observed);
      }
    }
    currentContent.replaceChildren(authored, automatic);
  }
  function update(state) {
    if (disposed || !state) return;
    setSession(state.sessionId);
    latestState = state;
    root.dataset.stateVersion = String(state.revision);
    renderDecisionSurfaces(state);
    renderTasks(state);
    renderProgress(state);
    renderChat(state.conversation);
    renderComposer(state.chatSend);
    if (transcript.childElementCount) rememberScroll();
    renderCurrent(state);
    publishReviewAttention(state.current?.facts);
    // Decisions are drawn only by Decide and the conversation (T-023); the
    // gwtd decision queue is their source, not these reports (Issue #7742).
    const reports = state.reports.filter(report => report.kind !== 'decision');
    const visibleReports = kindSelect.value === 'all' ? reports : reports.filter(report => report.kind === kindSelect.value);
    const nextDigest = JSON.stringify([kindSelect.value, visibleReports]);
    if (digest !== nextDigest) {
      for (const row of transcript.children) {
        const details = row.querySelector('details');
        if (details?.hasAttribute('open')) expandedReports.add(row.dataset.reportId);
        else expandedReports.delete(row.dataset.reportId);
      }
      const nodes = visibleReports.map(report => {
        const row = element('article', 'pm-chat__message');
        row.dataset.reportId = report.id;
        const qa = report.kind === 'qa';
        const header = element('div', 'pm-chat__author');
        const time = element('time', '', new Date(report.created_at).toLocaleString());
        time.setAttribute('datetime', report.created_at);
        const copy = element('button', '', 'Copy');
        copy.type = 'button';
        copy.setAttribute('aria-label', 'Copy report');
        copy.addEventListener('click', async () => {
          try {
            await copyText(qa ? `Q: ${report.question || ''}\n\nA:\n${report.body}`
              : [report.content.body, report.structured ? reportDetailsMarkdown(report.structured) : ''].filter(Boolean).join('\n\n'));
            if (!disposed) copy.textContent = 'Copied';
          } catch {
            if (!disposed) {
              notice.textContent = 'Could not copy. Select the report text and copy.';
              notice.hidden = false;
            }
          }
        });
        header.append(element('span', '', kindLabels[report.kind] || 'Report'), time, copy);
        row.append(header);
        const content = renderUiContent(document, report.content, 'pm-chat__text');
        if (qa) {
          const question = element('section', '');
          question.setAttribute('aria-label', 'Question');
          question.append(element('h2', 'pm-chat__section-label', 'Q'), element('p', 'pm-chat__question', report.question || ''));
          const answer = element('section', 'pm-chat__answer');
          answer.setAttribute('aria-label', 'Answer');
          answer.append(element('h2', 'pm-chat__section-label', 'A'), content);
          row.append(question, answer);
        } else {
          row.append(content);
          if (report.structured && (report.structured.details.trim() || report.structured.refs.length)) {
            const details = element('details', '');
            if (expandedReports.has(report.id)) details.setAttribute('open', '');
            details.append(element('summary', '', 'Details'),
              renderUiContent(document, report.detailsContent, 'pm-chat__text'));
            row.append(details);
          }
        }
        return row;
      });
      transcript.replaceChildren(...nodes);
      digest = nextDigest;
    }
    notice.textContent = state.error || (!state.loaded ? 'Loading PM reports…'
      : !reports.length ? 'No PM reports yet. Use the execution log to interact with PM.'
        : visibleReports.length ? '' : `No ${kindLabels[kindSelect.value]} reports yet.`);
    notice.hidden = !notice.textContent;
    restoreScroll();
  }
  function setSession(nextSession) {
    if (disposed || session === nextSession) return;
    session = nextSession;
    terminalStatus.hidden = true;
    terminalStatus.textContent = '';
    expandedReports.clear();
    pendingDecision = null;
    decisionSendError = null;
    draftAnswer = null;
    deferNotice = null;
    replyTarget = null;
    replyChip.hidden = true;
    latestDecisions = { items: [], answered: {}, waiting: null };
    chatDecisionRows.clear();
    taskRows.clear();
    taskList.replaceChildren();
    tasksDigest = '';
    chatDigest = undefined;
    expandedChatGroups.clear();
    chatLog.replaceChildren();
    draft.value = '';
    draftSend = null;
    renderComposer(null);
    includeCompleted = false;
    completedButton.setAttribute('aria-pressed', 'false');
    transcript.replaceChildren();
    body.scrollTop = 0;
    scrollTop = 0;
    followTail = true;
    digest = '';
    currentDigest = undefined;
    showHome();
  }
  function dispose() {
    disposed = true;
    expandedReports.clear();
    body.removeEventListener('scroll', rememberScroll);
    resizeObserver?.disconnect();
    taskHome.dispose();
    taskDecisions.dispose();
    taskProgress.dispose();
    homeButton.removeEventListener('click', showHome);
    decideButton.removeEventListener('click', showDecisions);
    progressButton.removeEventListener('click', showProgress);
    chatButton.removeEventListener('click', showChat);
    composer.removeEventListener('submit', submitDraft);
    draft.removeEventListener('keydown', draftKeydown);
    draft.removeEventListener('input', syncComposer);
    tasksButton.removeEventListener('click', showTasks);
    completedButton.removeEventListener('click', filterTasks);
    reportsButton.removeEventListener('click', showReports);
    logButton.removeEventListener('click', showLog);
    terminalButton.removeEventListener('click', openTerminal);
    cancelReply.removeEventListener('click', clearReplyTarget);
    kindSelect.removeEventListener('change', filterReports);
    root.replaceChildren();
    root.classList.remove('pm-chat', 'pm-chat--logs', 'pm-chat--chat');
  }
  homeButton.addEventListener('click', showHome);
  decideButton.addEventListener('click', showDecisions);
  progressButton.addEventListener('click', showProgress);
  chatButton.addEventListener('click', showChat);
  composer.addEventListener('submit', submitDraft);
  draft.addEventListener('keydown', draftKeydown);
  draft.addEventListener('input', syncComposer);
  reportsButton.addEventListener('click', showReports);
  tasksButton.addEventListener('click', showTasks);
  completedButton.addEventListener('click', filterTasks);
  logButton.addEventListener('click', showLog);
  terminalButton.addEventListener('click', openTerminal);
  cancelReply.addEventListener('click', clearReplyTarget);
  kindSelect.addEventListener('change', filterReports);
  update({ sessionId, revision: 0, reports: [], loaded: false });
  showHome();
  return { update, setSession, showHome, showDecisions, showProgress, showChat, showMessage, showTasks, showReports, receiveHumanAttention, dispose,
    isChatVisible: () => !disposed && activeView === 'chat' };
}
