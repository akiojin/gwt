import { createPmWindowModel } from './pm-chat.js';
import { createUiStateStore } from './ui-state-store.js';
import { routeWebSocketUrl } from './frontend-route.js';

// A project-scoped connection retains the PM model's revision and receipt fences.
export function createHomeTasksModel({ window: win, scheduleFrame }) {
  const pm = createPmWindowModel();
  const state = createUiStateStore({ projectKey: null, window: null, error: null }, { scheduleFrame });
  let socket = null, pmId = null;
  const pending = new Map();
  const clearPending = id => {
    const timer = pending.get(id);
    if (timer !== undefined) {
      if (win.clearTimeout) win.clearTimeout(timer); else globalThis.clearTimeout(timer);
    }
    pending.delete(id);
  };
  const clearAll = () => { for (const id of pending.keys()) clearPending(id); };
  const watch = (request, unavailable) => {
    const expire = () => {
      pending.delete(request.request_id);
      unavailable(pmId, request.request_id);
    };
    const timer = win.setTimeout ? win.setTimeout(expire, 15000) : globalThis.setTimeout(expire, 15000);
    pending.set(request.request_id, timer);
  };
  const send = message => {
    if (!message || !socket || socket.readyState !== win.WebSocket.OPEN) return false;
    try { socket.send(JSON.stringify(message)); return true; } catch { return false; }
  };
  pm.subscribePmWindowState(value => value, value => {
    state.update(previous => ({ ...previous, window: pmId ? value.windows[pmId] || null : null }));
  });
  pm.subscribePmWindowState(value => value.resyncRequest, recovery => {
    if (recovery?.windowId === pmId) send(pm.requestPmReports(pmId, true));
  });
  function open(projectKey) {
    clearAll();
    if (socket) socket.close();
    socket = null;
    if (pmId) pm.removePmWindowState(pmId);
    pmId = null;
    state.update(() => ({ projectKey, window: null, error: null }));
    const connection = new win.WebSocket(routeWebSocketUrl(win.location.href, projectKey));
    socket = connection;
    connection.addEventListener('open', () => { if (socket === connection) send({ kind: 'frontend_ready' }); });
    connection.addEventListener('message', message => {
      if (socket !== connection) return;
      let event;
      try { event = JSON.parse(String(message.data)); } catch { return; }
      if (event.kind === 'workspace_state') {
        const project = event.workspace?.tabs?.find(tab => tab.project_key === projectKey);
        const selected = project?.workspace?.windows?.find(window => window.is_pm && window.session_id);
        if (!selected) {
          if (pmId) pm.removePmWindowState(pmId);
          pmId = null;
          state.update(previous => ({ ...previous, window: null, error: 'No Project Manager is available for this project.' }));
        } else if (pmId !== selected.id || pm.readPmWindowState().windows[pmId]?.sessionId !== selected.session_id) {
          if (pmId) pm.removePmWindowState(pmId);
          pmId = selected.id;
          pm.bindPmWindowState(pmId, selected.session_id);
          state.update(previous => ({ ...previous, error: null }));
          send(pm.requestPmReports(pmId));
        }
      } else if (event.id === pmId && ['pm_reports', 'pm_request_task'].includes(event.kind)) {
        const before = pm.readPmWindowState().windows[pmId]?.taskMutation;
        pm.applyPmWindowReceiveEvent(event);
        if (event.kind === 'pm_request_task') {
          const current = pm.readPmWindowState().windows[pmId];
          if ((current?.taskDetail?.requestId === event.request_id && current.taskDetail.status !== 'loading')
            || (current?.taskMutation?.requestId === event.request_id && current.taskMutation.status !== 'pending')) clearPending(event.request_id);
          // A duplicate receipt must not supersede an in-flight snapshot.
          if (before?.status === 'pending' && before.requestId === event.request_id
            && current?.taskMutation?.status === 'recorded') send(pm.requestPmReports(pmId, true));
        }
      }
    });
    connection.addEventListener('close', () => {
      if (socket !== connection) return;
      socket = null;
      clearAll();
      const window = pm.readPmWindowState().windows[pmId];
      if (window?.taskDetail?.status === 'loading') pm.markPmTaskDetailUnavailable(pmId, window.taskDetail.requestId);
      if (window?.taskMutation?.status === 'pending') pm.markPmTaskMutationUnavailable(pmId, window.taskMutation.requestId);
      state.update(previous => ({ ...previous, error: 'Connection lost. Reopen Themes to reload.' }));
    });
  }
  function dispose() { clearAll(); if (socket) socket.close(); socket = null; }
  function clear() {
    dispose();
    if (pmId) pm.removePmWindowState(pmId);
    pmId = null;
    state.update(() => ({ projectKey: null, window: null, error: null }));
  }
  function detail(key) {
    const request = pm.requestPmTaskDetail(pmId, key);
    if (!request) return false;
    if (send(request)) { watch(request, pm.markPmTaskDetailUnavailable); return true; }
    pm.markPmTaskDetailUnavailable(pmId, request.request_id);
    return false;
  }
  function mutate(action, reason, evidence) {
    const request = action === 'complete' ? pm.requestPmTaskComplete(pmId, reason, evidence)
      : action === 'update' ? pm.requestPmTaskUpdate(pmId, reason, evidence)
        : action === 'cancel' ? pm.requestPmTaskCancel(pmId, reason) : pm.requestPmTaskReopen(pmId, reason);
    if (!request) return false;
    if (send(request)) { watch(request, pm.markPmTaskMutationUnavailable); return true; }
    pm.markPmTaskMutationUnavailable(pmId, request.request_id);
    return false;
  }
  return { open, dispose, clear, store: state, read: () => state.read(), subscribe: (...args) => state.subscribe(...args),
    detail, complete: (reason, evidence) => mutate('complete', reason, evidence),
    update: (reason, draft) => mutate('update', reason, draft),
    cancel: reason => mutate('cancel', reason), reopen: reason => mutate('reopen', reason),
    refresh: (force = false) => send(pm.requestPmReports(pmId, force)) };
}
