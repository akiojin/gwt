import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { parseHTML } from 'linkedom';
// React detects input-event support once at import time. Supply a browser
// document so focus events do not select the legacy IE attachEvent path.
const previousWindow = globalThis.window;
const previousDocument = globalThis.document;
const browser = parseHTML("<html><body></body></html>");
browser.document.oninput = null;
globalThis.window = browser.window;
globalThis.document = browser.document;
test.after(() => {
  globalThis.window = previousWindow;
  globalThis.document = previousDocument;
});
const { createPmChat, createPmWindowModel } = await import('../pm-chat.js');

const report = (id = 'one') => ({ id, kind: 'progress', created_at: '2026-10-11T00:00:00Z',
  body: '# Update\n\n**Ready** and `code`\n\n- checked\n\n```sh\ncargo test\n```' });

function fixture({ tasksDefault = false, onOpenTerminal } = {}) {
  const { document } = parseHTML('<html><body><div id="host"></div></body></html>');
  const root = document.getElementById('host');
  const visibility = [], sent = [], waiting = [], reviews = [];
  let model;
  const view = createPmChat({ document, root, sessionId: 'session', onOpenTerminal,
    onTaskCancel: reason => { const request = model.requestPmTaskCancel('pm', reason); if (request) sent.push(request); },
    onTaskReopen: reason => { const request = model.requestPmTaskReopen('pm', reason); if (request) sent.push(request); },
    onDecisionsWaiting: decisions => waiting.push(decisions),
    onReviewAttention: items => reviews.push(items),
    onTaskDetail: key => { const request = model.requestPmTaskDetail('pm', key); if (request) sent.push(request); },
    onLogVisibility: visible => visibility.push(visible),
    onAnswerDecision: (id, answer) => { const request = model.requestPmDecisionAnswer('pm', id, answer); if (request) sent.push(request); return Boolean(request); },
    onDeferDecision: id => { const request = model.requestPmDecisionDefer('pm', id); if (request) sent.push(request); return Boolean(request); },
    onSend: text => { const request = model.requestPmChatSend('pm', text); if (request) sent.push(request); } });
  if (!tasksDefault) view.showReports();
  model = createPmWindowModel();
  model.bindPmWindowState('pm', 'session');
  model.subscribePmWindowState(state => state.windows.pm, state => view.update(state));
  let revision = 0;
  // `decisions` is the gwtd decision queue snapshot; omitted, the event
  // carries none and the last applied queue stays.
  const update = (error = null, current = null, current_error = undefined, decisions = undefined) => {
    const request = model.requestPmReports('pm');
    const event = { kind: 'pm_reports', id: 'pm', request_id: request.request_id,
      version: { epoch: 'fixture', revision: ++revision }, snapshot: request.version === null,
      session_id: model.readPmWindowState().windows.pm.sessionId, error, current,
      ...(current_error === undefined ? {} : { current_error }),
      ...(decisions === undefined ? {} : { decisions }) };
    model.applyPmWindowReceiveEvent(event);
    return event;
  };
  const queue = (items, current = null, waiting_count = items.length) =>
    update(null, current, undefined, { waiting_count, items });
  // Settle the last decision request the way gwtd answers it.
  const settle = (ok, items, error = null) => {
    const request = sent.filter(entry => ['answer_decision', 'defer_decision'].includes(entry.kind)).at(-1);
    model.applyPmWindowReceiveEvent({ kind: 'decision_result', id: 'pm', request_id: request.request_id,
      decision_id: request.decision_id, action: request.kind === 'answer_decision' ? 'answer' : 'defer', ok, error,
      decisions: items ? { waiting_count: items.length, items } : null });
  };
  return { root, model, view, visibility, sent, waiting, reviews, update, queue, settle };
}

test('Chat opens its bound PM terminal in Works without losing the draft', () => {
  const opened = [];
  let available = false;
  const { root, model, view } = fixture({ onOpenTerminal: session => { opened.push(session); return available; } });
  view.showChat();
  const draft = root.querySelector('.pm-chat__draft');
  draft.value = 'Keep this unfinished request';
  const button = [...root.querySelectorAll('.pm-chat__chat button')]
    .find(node => node.textContent === 'Open terminal in Monitor');
  assert.ok(button, 'Chat offers a direct Works terminal action');
  button.click();
  assert.deepEqual(opened, ['session']);
  assert.match(root.querySelector('.pm-chat__terminal-status').textContent, /unavailable.*current PM session/i);
  assert.equal(draft.value, 'Keep this unfinished request');
  assert.equal(view.isChatVisible(), true);
  available = true;
  button.click();
  assert.equal(root.querySelector('.pm-chat__terminal-status').hidden, true);
  assert.equal(draft.value, 'Keep this unfinished request');
  model.bindPmWindowState('pm', 'replacement');
  view.showChat();
  button.click();
  assert.deepEqual(opened, ['session', 'session', 'replacement']);
  view.dispose();
  button.click();
  assert.equal(opened.length, 3);
});

const taskOverview = (tasks = [], pending_intake = 2) => ({ state: 'ready', revision: 4, total: tasks.length,
  pending_intake, tasks });
const trackedTask = (key, extra = {}) => ({ key, parent_key: null, title: `Task ${key}`,
  status: 'pending', assignee: 'PM', wait_reason: null, next_action: 'Check the original outcome',
  review_required: false, ...extra });

const bounded = text => ({ text, total_chars: [...text].length });
const selectedDetail = () => ({ status: 'pending', original: bounded('Exact <original>\nrequest'), purpose: bounded('Original purpose'),
  completion_conditions: [bounded('Verify <criterion>')], completion_condition_total: 2,
  evidence: [bounded('proof:<literal>')], evidence_total: 2, history_total: 2,
  history: [{ revision: 4, action: 'complete', actor_kind: 'pm', actor_id: bounded('PM reviewer'),
    at: '2026-11-13T00:00:00Z', reason: bounded('Verified <outcome>') }] });
const detailReply = (request, extra = {}) => ({ kind: 'pm_request_task', id: 'pm', request_id: request.request_id,
  result: { state: 'detail', key: request.task_key, revision: 4, detail: selectedDetail(), ...extra } });

test('Task Reopen requires fresh completed details and matches its own action receipt', () => {
  const { model, update } = fixture();
  assert.equal(typeof model.requestPmTaskReopen, 'function');
  update(null, { request_tasks: taskOverview([trackedTask('one', { status: 'completed' })]) });
  const read = model.requestPmTaskDetail('pm', 'one');
  assert.equal(model.requestPmTaskReopen('pm', 'Review again'), null);
  model.applyPmWindowReceiveEvent(detailReply(read));
  assert.equal(model.requestPmTaskReopen('pm', 'Review again'), null, 'saved pending detail wins over completed overview');
  const completed = { ...selectedDetail(), status: 'completed' };
  model.applyPmWindowReceiveEvent(detailReply(model.requestPmTaskDetail('pm', 'one'), { detail: completed }));
  assert.equal(model.requestPmTaskReopen('pm', '  '), null);
  const request = model.requestPmTaskReopen('pm', 'Review the original outcome again');
  assert.equal(request.kind, 'reopen_pm_request_task');
  assert.equal(request.task_key, 'one');
  assert.deepEqual(request.request, { operation_id: request.request.operation_id, expected_revision: 4,
    task_id: '', reason: 'Review the original outcome again' });
  assert.equal(model.requestPmTaskCancel('pm', 'Cancel instead'), null, 'one shared pending mutation');
  assert.equal(model.requestPmTaskReopen('pm', 'Duplicate'), null);
  const reply = { kind: 'pm_request_task', id: 'pm', request_id: request.request_id,
    result: { state: 'ready', receipt: { action: 'reopen', operation_id: request.request.operation_id, revision: 5 } } };
  model.applyPmWindowReceiveEvent({ ...reply, result: { ...reply.result, receipt: { ...reply.result.receipt, action: 'cancel' } } });
  assert.equal(model.readPmWindowState().windows.pm.taskMutation.status, 'pending');
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.data.status, 'completed', 'never optimistic');
  model.applyPmWindowReceiveEvent(reply);
  assert.equal(model.readPmWindowState().windows.pm.taskMutation.status, 'recorded');
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.stale, true);
  assert.equal(model.requestPmTaskReopen('pm', 'Old detail'), null);
  model.applyPmWindowReceiveEvent(detailReply(model.requestPmTaskDetail('pm', 'one'), { revision: 4, detail: completed }));
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.stale, true, 'a read behind the receipt stays stale');
  assert.equal(model.requestPmTaskReopen('pm', 'Retry from old snapshot'), null);
  model.applyPmWindowReceiveEvent(detailReply(model.requestPmTaskDetail('pm', 'one'), { revision: 5, detail: completed }));
  const retry = model.requestPmTaskReopen('pm', 'Reread before retrying');
  model.markPmTaskMutationUnavailable('pm', retry.request_id);
  model.applyPmWindowReceiveEvent({ ...reply, request_id: retry.request_id,
    result: { ...reply.result, receipt: { ...reply.result.receipt, operation_id: retry.request.operation_id, revision: 6 } } });
  assert.equal(model.readPmWindowState().windows.pm.taskMutation.status, 'error', 'late receipt cannot confirm a timed-out action');
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(model.readPmWindowState().windows.pm.taskMutation, null);
});

test('completed Task Reopen exposes a labelled reason and retains drafts on conflict', () => {
  const { model, update, root, sent } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one', { status: 'completed' })]) });
  const read = model.requestPmTaskDetail('pm', 'one');
  model.applyPmWindowReceiveEvent(detailReply(read, { detail: { ...selectedDetail(), status: 'completed' } }));
  const reopen = [...root.querySelectorAll('button')].find(node => node.textContent === 'Reopen theme');
  assert.ok(reopen);
  assert.equal(reopen.hidden, false);
  reopen.click();
  assert.equal(sent.length, 0);
  const reason = root.querySelector('[aria-label="Reason for this theme change"]');
  reason.value = 'The original outcome is not met';
  reason.dispatchEvent(new root.ownerDocument.defaultView.Event('input', { bubbles: true }));
  root.querySelector('.pm-chat__draft').value = 'Keep my conversation draft';
  reopen.click();
  reopen.click();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, 'reopen_pm_request_task');
  model.applyPmWindowReceiveEvent({ kind: 'pm_request_task', id: 'pm', request_id: sent[0].request_id,
    result: { state: 'error', code: 'conflict', message: 'The task changed. Reload details.' } });
  assert.equal(reason.value, 'The original outcome is not met');
  assert.equal(root.querySelector('.pm-chat__draft').value, 'Keep my conversation draft');
  assert.equal(reopen.getAttribute('aria-disabled'), 'true');
  assert.match(root.querySelector('.pm-chat__task-cancel-status').textContent, /theme changed/);
});

test('Task cancellation requires a fresh selected read and correlates only its own receipt', () => {
  const { model, update } = fixture();
  assert.equal(typeof model.requestPmTaskCancel, 'function');
  update(null, { request_tasks: taskOverview([trackedTask('one')]) });
  const read = model.requestPmTaskDetail('pm', 'one');
  assert.equal(model.requestPmTaskCancel('pm', 'Withdraw'), null);
  model.applyPmWindowReceiveEvent(detailReply(read));
  assert.equal(model.requestPmTaskCancel('pm', '  '), null);
  const request = model.requestPmTaskCancel('pm', 'Withdraw <literally>');
  assert.equal(request.kind, 'cancel_pm_request_task');
  assert.equal(request.task_key, 'one');
  assert.equal(request.request.task_id, '');
  assert.equal(request.request.expected_revision, 4);
  assert.equal(request.request.reason, 'Withdraw <literally>');
  assert.match(request.request.operation_id, /^task-cancel-/);
  assert.equal(model.requestPmTaskCancel('pm', 'Duplicate'), null);
  const reply = { kind: 'pm_request_task', id: 'pm', request_id: request.request_id,
    result: { state: 'ready', revision: 5, task: { status: 'cancelled' },
      receipt: { action: 'cancel', operation_id: request.request.operation_id, revision: 5 } } };
  model.applyPmWindowReceiveEvent({ ...reply, request_id: request.request_id + 1 });
  assert.equal(model.readPmWindowState().windows.pm.taskMutation.status, 'pending');
  model.applyPmWindowReceiveEvent({ ...reply, result: { ...reply.result, receipt: { ...reply.result.receipt, operation_id: 'other' } } });
  assert.equal(model.readPmWindowState().windows.pm.taskMutation.status, 'pending');
  model.markPmTaskMutationUnavailable('pm', request.request_id);
  model.applyPmWindowReceiveEvent(reply);
  assert.equal(model.readPmWindowState().windows.pm.taskMutation.status, 'error');
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.stale, true);
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.data.status, 'pending', 'never optimistic');
  assert.equal(model.requestPmTaskCancel('pm', 'Retry'), null);
  update(null, { request_tasks: { state: 'error', message: 'The list read failed' } });
  const reload = model.requestPmTaskDetail('pm', 'one');
  model.applyPmWindowReceiveEvent(detailReply(reload, { revision: 5 }));
  const retry = model.requestPmTaskCancel('pm', 'Withdraw after rereading');
  assert.ok(retry, 'a fresh selected read recovers cancellation without pretending the list recovered');
  assert.equal(model.readPmWindowState().windows.pm.requestTasksError, 'The list read failed');
  model.applyPmWindowReceiveEvent({ ...reply, request_id: retry.request_id,
    result: { ...reply.result, revision: 6, receipt: { ...reply.result.receipt, operation_id: retry.request.operation_id, revision: 6 } } });
  assert.equal(model.readPmWindowState().windows.pm.taskMutation.status, 'recorded');
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.stale, true);
  model.bindPmWindowState('pm', 'replacement');
  model.applyPmWindowReceiveEvent(reply);
  assert.equal(model.readPmWindowState().windows.pm.taskMutation, null);
});

test('Task detail cancellation keeps its reason and chat draft while stale and exposes labelled controls', async () => {
  const { model, update, root, sent } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one')]) });
  const read = model.requestPmTaskDetail('pm', 'one');
  model.applyPmWindowReceiveEvent(detailReply(read));
  const reason = root.querySelector('[aria-label="Reason for this theme change"]');
  assert.ok(reason, 'the selected detail exposes a labelled reason field');
  const cancel = [...root.querySelectorAll('button')].find(node => node.textContent === 'Cancel theme');
  cancel.click();
  assert.equal(sent.length, 0, 'empty reason cannot submit');
  reason.value = 'Withdraw this request';
  reason.dispatchEvent(new root.ownerDocument.defaultView.Event('input', { bubbles: true }));
  root.querySelector('.pm-chat__draft').value = 'Keep my chat draft';
  cancel.click();
  cancel.click();
  assert.equal(sent.length, 1);
  assert.equal(cancel.getAttribute('aria-disabled'), 'true');
  model.applyPmWindowReceiveEvent({ kind: 'pm_request_task', id: 'pm', request_id: sent[0].request_id,
    result: { state: 'error', code: 'conflict', message: 'The task changed. Reload details.' } });
  assert.equal(reason.value, 'Withdraw this request');
  assert.match(root.querySelector('.pm-chat__task-cancel-status').textContent, /theme changed/);
  assert.equal(root.querySelector('.pm-chat__draft').value, 'Keep my chat draft');
  update(null, { request_tasks: { state: 'error', message: 'The list read failed' } });
  const reload = model.requestPmTaskDetail('pm', 'one');
  model.applyPmWindowReceiveEvent(detailReply(reload, { revision: 5 }));
  assert.equal(cancel.getAttribute('aria-disabled'), 'false', 'fresh details are actionable while the list warning remains');
  update(null, { request_tasks: { state: 'error', message: 'A new read failed' } });
  assert.equal(cancel.getAttribute('aria-disabled'), 'true', 'a new error still fences stale details');
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(root.querySelector('.pm-chat__task-cancel-reason').value, '');
  const css = await readFile(new URL('../styles/components.css', import.meta.url), 'utf8');
  assert.match(css, /\.pm-chat__task-cancel\s*\{[^}]*var\(--space-/);
});

test('selected Task reads correlate key, request and Session and retain confirmed stale data', () => {
  const { model, update } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one'), trackedTask('two')]) });
  assert.equal(typeof model.requestPmTaskDetail, 'function');
  const first = model.requestPmTaskDetail('pm', 'one');
  assert.deepEqual(first, { kind: 'load_pm_request_task', id: 'pm', request_id: first.request_id, task_key: 'one' });
  const second = model.requestPmTaskDetail('pm', 'two');
  model.applyPmWindowReceiveEvent(detailReply(first));
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.status, 'loading');
  model.applyPmWindowReceiveEvent(detailReply(second, { key: 'one' }));
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.status, 'loading');
  model.applyPmWindowReceiveEvent(detailReply(second));
  const confirmed = model.readPmWindowState().windows.pm.taskDetail.data;
  assert.equal(confirmed.original.text, 'Exact <original>\nrequest');
  update(null, { request_tasks: { ...taskOverview([]), revision: 5 } });
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.stale, true);
  const latest = model.readPmWindowState().windows.pm;
  for (const revision of [4, undefined]) {
    update(null, { request_tasks: { ...taskOverview([trackedTask('two')]), revision } });
    const retained = model.readPmWindowState().windows.pm;
    assert.equal(retained.requestTasks, latest.requestTasks);
    assert.equal(retained.tasksUpdatedAt, latest.tasksUpdatedAt);
    assert.match(retained.requestTasksError, /Reload themes/);
  }
  const reload = model.requestPmTaskDetail('pm', 'two');
  model.applyPmWindowReceiveEvent(detailReply(reload));
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.status, 'error', 'older revision cannot refresh detail');
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.data, confirmed);
  const retry = model.requestPmTaskDetail('pm', 'two');
  model.applyPmWindowReceiveEvent({ ...detailReply(retry), result: { state: 'error', message: 'Restore saved data.' } });
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.data, confirmed);
  const pending = model.requestPmTaskDetail('pm', 'two');
  model.bindPmWindowState('pm', 'replacement');
  model.applyPmWindowReceiveEvent(detailReply(pending));
  assert.equal(model.readPmWindowState().windows.pm.taskDetail, null);
});

test('Tasks and Chat expose literal bounded selected detail with reload, Close and retained draft', () => {
  const { root, view, model, sent, update } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one')]) });
  view.showChat();
  const draft = root.querySelector('.pm-chat__draft');
  draft.value = 'Keep my draft';
  const button = [...root.querySelectorAll('.pm-chat__task button')].find(node => node.textContent === 'View theme details');
  assert.ok(button, 'selected details are reachable from the shared row');
  button.click();
  const request = sent.at(-1);
  model.applyPmWindowReceiveEvent(detailReply(request));
  const detail = root.querySelector('.pm-chat__task-detail');
  assert.equal(detail.getAttribute('aria-label'), 'Selected theme details');
  assert.match(detail.textContent, /Exact <original>\nrequest/);
  assert.match(detail.textContent, /Showing 1 of 2 completion criteria/);
  assert.match(detail.textContent, /Showing 1 of 2 evidence references/);
  assert.match(detail.textContent, /Showing 1 of 2 recorded changes/);
  assert.match(detail.textContent, /Verified <outcome>/);
  assert.equal(detail.querySelectorAll('original,criterion,literal,outcome').length, 0);
  assert.equal(draft.value, 'Keep my draft');
  const tasks = [...root.querySelectorAll('.pm-chat__toolbar button')].find(node => node.textContent === 'Themes');
  tasks.click();
  assert.equal(detail.hidden, false);
  const reload = [...detail.querySelectorAll('button')].find(node => node.textContent === 'Reload details');
  reload.click();
  model.markPmTaskDetailUnavailable('pm');
  assert.match(detail.textContent, /last confirmed|stale/i);
  assert.match(detail.textContent, /Exact <original>/);
  [...detail.querySelectorAll('button')].find(node => node.textContent === 'Close details').click();
  assert.equal(detail.hidden, true);
  assert.equal(draft.value, 'Keep my draft');
});

test('selected detail reload cannot roll back a confirmed revision ahead of the overview', () => {
  const { model, update } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one')]) });
  const first = model.requestPmTaskDetail('pm', 'one');
  model.applyPmWindowReceiveEvent(detailReply(first, { revision: 6 }));
  const confirmed = model.readPmWindowState().windows.pm.taskDetail.data;
  const reload = model.requestPmTaskDetail('pm', 'one');
  model.applyPmWindowReceiveEvent(detailReply(reload, { revision: 5 }));
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.status, 'error');
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.revision, 6);
  assert.equal(model.readPmWindowState().windows.pm.taskDetail.data, confirmed);
});

test('selected Task detail styles use Operator tokens and preserve literal whitespace', async () => {
  const css = await readFile(new URL('../styles/components.css', import.meta.url), 'utf8');
  assert.match(css, /\.pm-chat__task-detail\s*\{[^}]*var\(--color-border\)/);
  assert.match(css, /\.pm-chat__task-detail-text\s*\{[^}]*white-space:\s*pre-wrap/);
});

test('Home opens Chat in one action and rebinds without showing the previous conversation (AC-3431-CHAT-1)', () => {
  const { root, model, view } = fixture({ tasksDefault: true });
  assert.equal(view.isChatVisible(), false, 'Home remains the default PM view');
  const home = root.querySelector('.task-home');
  assert.ok(home && !home.hidden, 'Home is visible on entry');
  const chatButton = [...root.querySelectorAll('.pm-chat__toolbar button')]
    .find(button => button.textContent === 'Chat');
  chatButton.click();
  assert.equal(view.isChatVisible(), true, 'one toolbar action opens Chat');
  model.applyPmWindowReceiveEvent(conversation([{ id: 'old', role: 'assistant', text: 'Previous session' }]));
  assert.match(root.querySelector('.pm-chat__chat').textContent, /Previous session/);
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(view.isChatVisible(), false, 'a new session returns to Home');
  assert.equal(home.hidden, false, 'Home is visible after rebinding');
  chatButton.click();
  assert.equal(view.isChatVisible(), true, 'the rebound session keeps one-action Chat access');
  assert.equal(root.querySelectorAll('.pm-chat__bubble').length, 0, 'previous-session bubbles are cleared');
  model.applyPmWindowReceiveEvent(conversation([{ id: 'stale', role: 'assistant', text: 'Stale reply' }]));
  assert.equal(root.querySelectorAll('.pm-chat__bubble').length, 0, 'a delayed old-session reply stays hidden');
  model.applyPmWindowReceiveEvent({ ...conversation([{ id: 'new', role: 'assistant', text: 'New session' }]),
    session_id: 'replacement' });
  assert.deepEqual([...root.querySelectorAll('.pm-chat__bubble')].map(node => node.textContent), ['New session']);
});

test('Home is the default PM view; Tasks preserves the unfinished filter and stable rows', () => {
  const { root, update, view, model } = fixture({ tasksDefault: true });
  update(null, { request_tasks: taskOverview([
    trackedTask('parent'), trackedTask('child', { parent_key: 'parent', status: 'waiting',
      wait_reason: 'Waiting for CI', review_required: true }),
    trackedTask('done', { status: 'completed' }), trackedTask('cancelled', { status: 'cancelled' }),
  ]) });
  assert.ok(root.querySelector('.task-home'), 'a Home surface exists');
  assert.equal(root.querySelector('.pm-chat__tasks').hidden, true, 'Home is the entry view');
  view.showTasks();
  const tasks = root.querySelector('.pm-chat__tasks');
  assert.ok(tasks, 'a separate Tasks surface exists');
  assert.equal(tasks.hidden, false);
  assert.equal(root.querySelector('.pm-chat__body').hidden, true);
  assert.equal(root.querySelectorAll('.pm-chat__task').length, 2);
  assert.match(tasks.textContent, /Waiting for CI/);
  assert.match(tasks.textContent, /PM reassessment required/);
  assert.match(tasks.textContent, /Part of: Task parent/);
  assert.match(tasks.textContent, /2 requests await classification/);
  const row = root.querySelector('.pm-chat__task');
  update(null, { request_tasks: taskOverview([
    trackedTask('parent'), trackedTask('child', { parent_key: 'parent', status: 'waiting',
      wait_reason: 'Waiting for CI', review_required: true }),
    trackedTask('done', { status: 'completed' }), trackedTask('cancelled', { status: 'cancelled' }),
  ], 0) });
  assert.match(tasks.textContent, /0 requests await classification/);
  assert.equal(root.querySelector('.pm-chat__task'), row, 'report polls do not replace Task rows');
  const noticeNode = tasks.querySelector('[role="status"]').firstChild;
  update(null, model.readPmWindowState().windows.pm.current);
  assert.ok(tasks.querySelector('[role="status"]').firstChild === noticeNode,
    'unchanged polls do not replace the live status text');
  const filter = [...tasks.querySelectorAll('button')].find(node => node.textContent === 'Include completed');
  filter.click();
  assert.equal(root.querySelectorAll('.pm-chat__task').length, 4);
  view.showReports();
  assert.equal(tasks.hidden, true);
  assert.equal(root.querySelector('.pm-chat__body').hidden, false);
  view.showTasks();
  assert.equal(filter.getAttribute('aria-pressed'), 'true');
  assert.equal(root.querySelectorAll('.pm-chat__task').length, 4);
});

test('Tasks and Chat show direct-child progress from the full projection independently of filters', () => {
  const { root, update, view } = fixture();
  const parent = trackedTask('parent', { child_progress: { total: 55, completed: 2, cancelled: 1 } });
  const publish = task => update(null, { request_tasks: taskOverview([
    task, trackedTask('child', { parent_key: 'parent' }), trackedTask('legacy'),
  ]) });
  publish(parent);
  view.showTasks();
  const row = root.querySelector('[data-task-key="parent"]');
  const label = 'Direct subtasks: 2 completed · 1 cancelled · 52 unfinished (55 total)';
  assert.match(row.textContent, /Pending/);
  assert.ok(row.textContent.includes(label), 'counts include children outside the preview');
  assert.equal(root.querySelector('[data-task-key="legacy"]').textContent.includes('Direct subtasks'), false);
  [...root.querySelectorAll('button')].find(node => node.textContent === 'Include completed').click();
  assert.ok(row.textContent.includes(label), 'filtering does not recalculate from visible rows');
  view.showChat();
  assert.ok(row.textContent.includes(label), 'Chat uses the same progress projection');
  publish(parent);
  assert.equal(root.querySelector('[data-task-key="parent"]'), row, 'unchanged polls retain the row');
  publish({ ...parent, child_progress: { total: 55, completed: 55, cancelled: 0 } });
  assert.ok(row.textContent.includes('Direct subtasks: 55 completed · 0 cancelled · 0 unfinished (55 total)'));
  assert.match(row.textContent, /Pending/, 'finishing children does not complete their parent');
});

test('Task criteria disclose bounded literal previews and retain the same Task disclosure', () => {
  const { root, model, update, view } = fixture();
  const criteria = { purpose: 'Keep <img src=x> as literal purpose',
    completion_conditions: ['Verify <script>literal</script>', 'Confirm the original outcome'], completion_condition_total: 7 };
  let task = trackedTask('known', { source_key: 'source', criteria_preview: criteria });
  const publish = () => update(null, { request_tasks: taskOverview([task, trackedTask('legacy')]) });
  publish();
  view.showChat();
  const draft = root.querySelector('.pm-chat__draft');
  draft.value = 'Keep my unfinished request';
  const disclosure = () => root.querySelector('[data-task-key="known"] details.pm-chat__task-criteria');
  const initial = disclosure();
  assert.ok(initial, 'saved criteria use a native disclosure');
  assert.equal(initial.querySelector('summary').textContent, 'Purpose and completion criteria');
  assert.equal(initial.hasAttribute('open'), false);
  assert.ok(initial.textContent.includes(criteria.purpose));
  assert.deepEqual([...initial.querySelectorAll('ol li')].map(node => node.textContent), criteria.completion_conditions);
  assert.match(initial.textContent, /Showing 2 of 7 completion criteria\. Text is limited to 240 characters per item\./);
  assert.equal(initial.querySelector('img, script'), null, 'preview content stays literal');
  const legacy = root.querySelector('[data-task-key="legacy"]');
  assert.equal(legacy.querySelector('.pm-chat__task-criteria'), null);
  assert.ok(legacy.querySelector('button'), 'an older summary remains usable');
  initial.setAttribute('open', '');
  publish();
  assert.equal(disclosure(), initial, 'report-only polls retain the disclosure node');
  task = { ...task, title: 'Updated title', criteria_preview: { ...criteria, purpose: 'Updated purpose' } };
  publish();
  assert.equal(disclosure().hasAttribute('open'), true, 'same-key Task updates retain the disclosure');
  assert.ok(disclosure().textContent.includes('Updated purpose'));
  model.applyPmWindowReceiveEvent(conversation([{ id: 'original', role: 'user', text: 'Original request', source_key: 'source' }]));
  assert.equal(disclosure().hasAttribute('open'), true, 'source-link arrival retains the disclosure');
  update(null, { request_tasks: { state: 'error', message: "Request tasks could not be read. Restore this project's saved task store and try again." } });
  assert.equal(disclosure().hasAttribute('open'), true, 'a stale confirmed preview stays expanded');
  assert.match(root.querySelector('.pm-chat__tasks').textContent, /last confirmed list/);
  assert.equal(draft.value, 'Keep my unfinished request');
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(root.querySelectorAll('.pm-chat__task-criteria').length, 0, 'a new PM Session clears old criteria');
});

test('Task criteria disclosure uses Operator tokens and a visible keyboard focus ring', async () => {
  const css = await readFile(new URL('../styles/components.css', import.meta.url), 'utf8');
  for (const selector of ['\\.pm-chat__task-criteria', '\\.pm-chat__task-criteria > summary']) {
    const rule = css.match(new RegExp(`${selector}\\s*\\{([^}]+)\\}`));
    assert.ok(rule, `${selector} has an Operator style rule`);
    assert.match(rule[1], /var\(--/);
    assert.doesNotMatch(rule[1], /#[0-9a-f]|rgba?\(/i);
  }
  assert.match(css, /\.pm-chat__task-criteria > summary:focus-visible\s*\{[^}]*outline:[^}]*var\(--color-focus-ring\)/);
});

test('A current-card failure keeps the last explanation but never hides new decisions (#6950)', () => {
  const { root, model, update } = fixture();
  const confirmed = { status: { items: [{ kind: 'waiting', text: 'Watching CI', started_at: '2026-10-13T09:00:00Z' }], next_trigger: 'CI result' }, request_tasks: taskOverview() };
  update(null, confirmed);
  const before = model.readPmWindowState().windows.pm.current;
  update(null, { request_tasks: taskOverview() }, 'PM current status could not be loaded', { waiting_count: 2, items: [] });
  const state = model.readPmWindowState().windows.pm;
  assert.equal(state.decisions.waiting_count, 2, 'the decision queue still applies');
  assert.equal(state.current, before, 'the last confirmed explanation is kept');
  assert.match(root.querySelector('.pm-chat__current-stale').textContent, /Last updated/);
  assert.match(root.querySelector('.pm-chat__body').textContent, /PM current status could not be loaded/);
});

test('Task read errors preserve confirmed data in the shared immutable model and recover explicitly', () => {
  const { root, model, update } = fixture({ tasksDefault: true });
  update();
  assert.match(root.querySelector('.pm-chat__tasks').textContent, /unavailable/i);
  update(null, { request_tasks: { ...taskOverview([trackedTask('known')], 7), total: 83 } });
  const before = model.readPmWindowState().windows.pm.requestTasks;
  assert.equal(before?.state, 'ready');
  assert.ok(Object.isFrozen(before));
  update();
  assert.equal(model.readPmWindowState().windows.pm.requestTasks, before);
  assert.match(root.querySelector('.pm-chat__tasks').textContent, /last confirmed list.*unavailable/is);
  assert.match(root.querySelector('.pm-chat__tasks').textContent,
    /Last confirmed summary \(stale\): 1 of 83 recorded themes shown \(preview limited to 50; unfinished first\)\. 7 requests await classification\./);
  update(null, { request_tasks: { state: 'error', message: "Request tasks could not be read. Restore this project's saved task store and try again." } });
  assert.equal(model.readPmWindowState().windows.pm.requestTasks, before);
  assert.equal(root.querySelectorAll('.pm-chat__task').length, 1);
  assert.match(root.querySelector('.pm-chat__tasks').textContent, /last confirmed list.*Themes could not be read.*saved theme store/s);
  update('Unreadable reports', { request_tasks: taskOverview([trackedTask('fresh')]) });
  assert.equal(model.readPmWindowState().windows.pm.requestTasks.tasks[0].key, 'fresh',
    'Reports failure cannot hide independently confirmed Task data');
  update(null, { request_tasks: { state: 'absent' } });
  assert.equal(root.querySelectorAll('.pm-chat__task').length, 0);
  assert.match(root.querySelector('.pm-chat__tasks').textContent, /No themes have been recorded/);
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(model.readPmWindowState().windows.pm.requestTasks, null, 'a new session clears the old projection');
});

test('Reports revisions recover gaps and fence stale requests without starving slow replies', () => {
  const model = createPmWindowModel();
  model.bindPmWindowState('pm', 'session');
  const request = model.requestPmReports('pm');
  assert.equal(request.version, null);
  const event = (request, revision, extra = {}) => ({ kind: 'pm_reports', id: 'pm', session_id: 'session',
    request_id: request.request_id, version: { epoch: 'server', revision }, snapshot: request.version === null,
    ...extra });
  model.applyPmWindowReceiveEvent(event(request, 1));
  const accepted = model.readPmWindowState().windows.pm;
  const slow = model.requestPmReports('pm');
  model.requestPmReports('pm'); // A later poll must not starve a slow valid reply.
  model.applyPmWindowReceiveEvent(event(slow, 2));
  assert.equal(model.readPmWindowState().windows.pm.reportsVersion.revision, 2);
  model.applyPmWindowReceiveEvent(event(request, 1));
  assert.equal(model.readPmWindowState().windows.pm.reportsVersion.revision, 2);
  const ordinary = model.requestPmReports('pm');
  assert.equal(model.applyPmWindowReceiveEvent(event(ordinary, 4)), true, 'gap requests a full reload');
  assert.equal(model.readPmWindowState().windows.pm.reportsVersion.revision, 2);
  const reset = model.requestPmReports('pm');
  assert.equal(reset.version, null);
  assert.deepEqual(model.requestPmReports('pm'), reset, 'retry the same force token after a lost reply');
  model.applyPmWindowReceiveEvent(event(reset, 4));
  assert.equal(model.readPmWindowState().windows.pm.reportsVersion.revision, 4);
  assert.notEqual(model.readPmWindowState().windows.pm, accepted);
  const oldEpoch = model.requestPmReports('pm', true);
  const newEpoch = model.requestPmReports('pm', true);
  model.applyPmWindowReceiveEvent(event(newEpoch, 1, { version: { epoch: 'restart', revision: 1 } }));
  model.applyPmWindowReceiveEvent(event(oldEpoch, 99));
  assert.equal(model.readPmWindowState().windows.pm.reportsVersion.revision, 1);
  assert.equal(model.readPmWindowState().windows.pm.reportsVersion.epoch, 'restart');
  const current = model.readPmWindowState().windows.pm;
  const duplicate = model.requestPmReports('pm');
  model.applyPmWindowReceiveEvent(event(duplicate, 1, { version: current.reportsVersion }));
  assert.equal(model.readPmWindowState().windows.pm, current);
  const resetAgain = model.requestPmReports('pm', true);
  model.applyPmWindowReceiveEvent(event(resetAgain, 0, { version: { epoch: 'restart', revision: 0 } }));
  assert.equal(model.readPmWindowState().windows.pm, current, 'force cannot roll back within an epoch');
  model.bindPmWindowState('pm', 'replacement');
  model.applyPmWindowReceiveEvent(event(resetAgain, 2));
  assert.equal(model.readPmWindowState().windows.pm.loaded, false);
});

// SPEC #5016 AC-016: the report ledger never expires, and no mounted surface
// lists it, so a window must not hold it even when an older host still sends it.
test('PM window state holds no report ledger, whatever the event carries', () => {
  const model = createPmWindowModel();
  model.bindPmWindowState('pm', 'session');
  const reply = (request, revision, extra = {}) => ({ kind: 'pm_reports', id: 'pm', session_id: 'session',
    request_id: request.request_id, version: { epoch: 'server', revision }, snapshot: request.version === null, ...extra });
  const attention = [{ pr_number: 7, issue_numbers: [1], reason: 'Review unresolved' }];
  model.applyPmWindowReceiveEvent(reply(model.requestPmReports('pm'), 1, { current: { facts: { review_attention: attention } } }));
  const first = model.readPmWindowState().windows.pm;
  assert.equal(first.loaded, true, 'a snapshot needs no report list');
  assert.deepEqual(first.current.facts.review_attention, attention);
  const ledger = Array.from({ length: 2000 }, (_, index) => ({ ...report(`row-${index}`), body: 'x'.repeat(1000) }));
  model.applyPmWindowReceiveEvent(reply(model.requestPmReports('pm'), 2, { reports: ledger,
    decisions: { waiting_count: 1, items: [{ id: 'd-1', question: 'Ship?' }] } }));
  const next = model.readPmWindowState().windows.pm;
  assert.equal(next.reportsVersion.revision, 2);
  assert.equal(next.decisions.waiting_count, 1, 'the decision queue still applies');
  assert.equal('reports' in next, false);
  assert.ok(JSON.stringify(next).length < 2000, 'window state does not grow with the ledger');
});

test('current summary defaults to collapsed and keeps disclosure across polling per window', () => {
  const { root, update } = fixture();
  const current = { status: { items: [
    { kind: 'working', text: '確認しています', started_at: '2026-10-14T00:00:00Z' },
    { kind: 'waiting', text: 'Waiting for CI', started_at: '2026-10-14T00:00:00Z' },
  ], next_trigger: 'CI passes', user_action: null, updated_at: '2026-10-14T00:00:00Z' }, stale_minutes: 15 };
  update(null, current);
  const details = root.querySelector('details');
  assert.ok(details, 'current card uses native disclosure');
  assert.equal(details.hasAttribute('open'), false);
  assert.match(details.querySelector('summary').textContent, /1 working.*1 waiting.*Next: CI passes.*User action: None/s);
  assert.match(details.querySelector('summary').textContent, /Updated:.*PM has not updated for 15 minutes/s);
  details.setAttribute('open', '');
  update(null, { ...current, stale_minutes: 16 });
  assert.equal(root.querySelector('details'), details, 'polling keeps the disclosure node');
  assert.equal(details.hasAttribute('open'), true);
  assert.match(root.textContent, /確認しています/, 'authored content keeps its language');
  assert.equal(fixture().root.querySelector('details').hasAttribute('open'), false, 'another window starts collapsed');
});

test('current card distinguishes PM explanation from automatic facts', () => {
  const { root, model, view, update } = fixture();
  const card = root.querySelector('[aria-label="PM status"]');
  assert.ok(card, 'current card exists before any PM post');
  assert.match(card.textContent, /No current status reported yet/);
  const current = {
    observed_at: '2026-10-13T09:20:00.100Z', stale_minutes: 15,
    status: { items: [{ kind: 'waiting', text: 'v9.117.2 の公開を待っています', started_at: '2026-10-13T09:00:00Z' }],
      next_trigger: 'v9.117.2 の公開', user_action: null, updated_at: '2026-10-13T09:05:00Z' },
    facts: { source: 'daemon', active_windows: [{ issue_number: 5349, title: 'PM current state', last_activity_at: '2026-10-13T09:19:00Z' }],
      queue_head: { issue_number: 5342, title: 'Instruction memory' }, needs_human_count: 2,
      release: { number: 5352, title: 'Release v9.117.2', url: 'https://github.com/akiojin/gwt/pull/5352' },
      release_observed_at: '2026-10-13T09:18:00Z', pending_update: '9.117.2', error: null },
  };
  const older = update(null, current);
  view.receiveHumanAttention(2);
  assert.equal(root.querySelector('.pm-chat__body').firstElementChild, card);
  assert.match(card.querySelector('[aria-label="PM notes"]').textContent, /Waiting.*v9.117.2/s);
  assert.equal(card.querySelector('[aria-label="PM notes"] time').getAttribute('dateTime'), current.status.items[0].started_at);
  assert.match(card.textContent, /User action: None/);
  assert.match(card.textContent, /PM has not updated for 15 minutes/);
  const facts = card.querySelector('[aria-label="Live facts"]');
  assert.match(facts.textContent, /#5349.*PM current state/s);
  assert.match(facts.textContent, /#5342.*Instruction memory/s);
  assert.match(facts.textContent, /Needs your attention: 2/);
  assert.match(facts.textContent, /Release v9.117.2/);
  assert.match(facts.textContent, /Pending update: v9.117.2/);
  update(null, { ...current, observed_at: '2026-10-13T09:20:00.100001Z', stale_minutes: null, status: { ...current.status,
    items: [{ ...current.status.items[0], text: '公開結果を確認しています', kind: 'working' }], user_action: '配信設定を確認' } });
  assert.doesNotMatch(card.textContent, /公開を待っています|has not updated for 15 minutes/);
  assert.match(card.textContent, /公開結果を確認しています|配信設定を確認/);
  model.applyPmWindowReceiveEvent(older);
  assert.match(card.textContent, /公開結果を確認しています/, 'an older concurrent snapshot cannot restore the earlier status');
  assert.doesNotMatch(card.textContent, /公開を待っています/);
  update('Reports could not be loaded');
  assert.match(card.textContent, /公開結果を確認しています/, 'failed reads retain latest measured state');
});

test('current card marks unknown automatic data instead of claiming an empty fleet', () => {
  const { root, update } = fixture();
  update(null, { status: null, facts: { source: 'unavailable', active_windows: [], queue_head: null,
    needs_human_count: null, release: null, release_observed_at: null, pending_update: null, error: 'Issues unavailable' } });
  const facts = root.querySelector('[aria-label="Live facts"]');
  assert.match(facts.textContent, /Issues unavailable/);
  assert.doesNotMatch(facts.textContent, /Unknown|needs_human|Release:|Queue head:|Pending update:|Active windows:/);
  assert.doesNotMatch(root.querySelector('.pm-chat__current-summary').textContent, /Updated:|0 working|0 waiting/);
});

// SPEC #5016 HSF (AC-HS1/HS2): Live facts shows the shared needs_human
// value the status strip reads, never its own count of the raw facts list.
test('Live facts needs_human reads the shared attention count, not the facts field', () => {
  const { root, view, update } = fixture();
  update(null, { status: null, facts: { source: 'daemon', active_windows: [], queue_head: null,
    needs_human_count: 5, release: null, release_observed_at: null, pending_update: null, error: null } });
  const facts = () => root.querySelector('[aria-label="Live facts"]').textContent;
  assert.doesNotMatch(facts(), /needs_human|Needs your attention/, 'the raw facts count is not a second definition');
  view.receiveHumanAttention(0);
  assert.match(facts(), /Needs your attention: 0/);
  assert.match(facts(), /Active windows: 0/);
  assert.match(facts(), /Queue head: None/);
  view.receiveHumanAttention(1);
  assert.match(facts(), /Needs your attention: 1/);
  view.receiveHumanAttention(null);
  assert.doesNotMatch(facts(), /needs_human|Needs your attention/);
});

test('Reports and raw terminal share one immutable version without replaying terminal packets', () => {
  const { model, update } = fixture();
  const versions = [], packets = [];
  let previousPacket;
  model.subscribePmWindowState(state => state.windows.pm, state => {
    versions.push(state.revision);
    if (state.terminal && state.terminal !== previousPacket) packets.push(state.terminal.dataBase64);
    previousPacket = state.terminal;
  });
  model.applyPmWindowReceiveEvent({ kind: 'terminal_snapshot', id: 'pm', data_base64: 'snapshot' });
  update();
  model.applyPmWindowReceiveEvent({ kind: 'terminal_output', id: 'pm', data_base64: 'output' });
  assert.deepEqual(versions, [1, 2, 3, 4]);
  assert.deepEqual(packets, ['snapshot', 'output']);
  assert.ok(Object.isFrozen(model.readPmWindowState().windows.pm));
});

test('Stale sessions and native transcript cannot replace the PM status', () => {
  const { root, model, view, update, visibility } = fixture();
  update(null, { status: null, facts: {} });
  const buttons = root.querySelectorAll('.pm-chat__toolbar button');
  [...buttons].find(button => button.textContent === 'Execution log').click();
  assert.equal(visibility.at(-1), true);
  view.showReports();
  assert.equal(visibility.at(-1), false);
  const previous = model.readPmWindowState().windows.pm;
  model.applyPmWindowReceiveEvent({ kind: 'pm_reports', id: 'pm', session_id: 'stale' });
  model.applyPmWindowReceiveEvent({ kind: 'pm_reports', id: 'pm', session_id: 'session' });
  assert.ok(model.readPmWindowState().windows.pm === previous);
  model.applyPmWindowReceiveEvent({ kind: 'pm_conversation', id: 'pm', session_id: 'session',
    snapshot: { availability: 'ready', messages: [{ id: 'm', role: 'assistant', text: 'Native transcript' }] } });
  assert.equal(model.readPmWindowState().windows.pm.current, previous.current);
  assert.doesNotMatch(root.querySelector('.pm-chat__body').textContent, /Native transcript/);
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(model.readPmWindowState().windows.pm.current, null);
  model.removePmWindowState('pm');
  assert.equal(model.readPmWindowState().windows.pm, undefined);
});


test('Reports rejects file-drop input while Execution log keeps the attachment bridge', async () => {
  let source = await readFile(new URL('../terminal-attachments.js', import.meta.url), 'utf8');
  source = source.replace('"./attachment-upload.js"', JSON.stringify(new URL('../attachment-upload.js', import.meta.url).href));
  for (const name of ['terminal-copy-shortcut', 'terminal-context-menu', 'ui-state-store']) {
    source = source.replace(`"/${name}.js"`, JSON.stringify(new URL(`../${name}.js`, import.meta.url).href));
  }
  const { createTerminalAttachments } = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
  const { document, window } = parseHTML('<html><body><div class="workspace-window" data-id="pm"><div class="pm-chat">Report</div></div></body></html>');
  const previous = { window: globalThis.window, document: globalThis.document };
  const sent = [], uploaded = [];
  globalThis.window = window;
  globalThis.document = document;
  try {
    const pane = document.querySelector('.workspace-window');
    window.__gwtAttachmentUploader = async ({ file }) => { uploaded.push(file.name); return { upload_id: 'fixture' }; };
    const bridge = createTerminalAttachments({ send: event => { sent.push(event); return "sent"; },
      captureAttachmentTarget: () => ({ expected_target: { project_key: "project", session_id: "session", host_id: "host", runtime_incarnation: 1 }, connection_epoch: 1 }),
      terminalMap: new Map([['pm', { terminal: { focus() {} } }]]), windowMap: new Map([['pm', pane]]),
      workspaceWindowById: () => ({ preset: 'agent' }), isAgentWindowPreset: preset => preset === 'agent',
      workspaceWindowElement: () => pane });
    bridge.installBrowserFileDropBridge();
    const drop = async () => {
      const event = new window.Event('drop', { bubbles: true, cancelable: true });
      event.dataTransfer = { types: ['Files'], files: [{ name: 'input.txt', size: 4 }] };
      document.querySelector('.pm-chat').dispatchEvent(event);
      await new Promise(resolve => setImmediate(resolve));
    };
    await drop();
    assert.deepEqual(uploaded, []);
    assert.deepEqual(sent, []);
    document.querySelector('.pm-chat').classList.add('pm-chat--logs');
    await drop();
    assert.deepEqual(uploaded, ['input.txt']);
    assert.equal(sent[0]?.kind, 'attach_files');
  } finally {
    globalThis.window = previous.window;
    globalThis.document = previous.document;
  }
});

// Exercise the real token/XHR path: the uploader override bypasses both.
let clipboardFixtureId = 0;
async function clipboardFixture(windowId, run) {
  let source = await readFile(new URL('../terminal-attachments.js', import.meta.url), 'utf8');
  source = source.replace('"./attachment-upload.js"', JSON.stringify(new URL(`../attachment-upload.js?fixture=${++clipboardFixtureId}`, import.meta.url).href));
  for (const name of ['terminal-copy-shortcut', 'terminal-context-menu', 'ui-state-store']) {
    source = source.replace(`"/${name}.js"`, JSON.stringify(new URL(`../${name}.js`, import.meta.url).href));
  }
  const { createTerminalAttachments } = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
  const { document, window } = parseHTML('<html><body><div class="workspace-window"><div class="terminal-root"></div></div></body></html>');
  const previous = Object.fromEntries(['window', 'document', 'fetch', 'XMLHttpRequest', '__gwtAttachmentUploader'].map(key => [key, globalThis[key]]));
  const sent = [], alerts = [];
  let tokenRequests = 0;
  globalThis.window = window;
  globalThis.document = document;
  window.__gwtAttachmentUploader = undefined;
  window.alert = message => alerts.push(message);
  globalThis.fetch = async () => {
    tokenRequests += 1;
    if (tokenRequests === 1) throw new Error('token connection interrupted');
    return { ok: true, json: async () => ({ token: 'fresh-token' }) };
  };
  globalThis.XMLHttpRequest = class {
    upload = {};
    status = 200;
    response = { upload_id: 'image-upload', mime_type: 'image/png', filename: 'clipboard-image.png', size: 3 };
    open() {}
    setRequestHeader() {}
    send() { this.onload(); }
  };
  try {
    const pane = document.querySelector('.workspace-window');
    pane.dataset.id = windowId;
    const bridge = createTerminalAttachments({ send: event => { sent.push(event); return "sent"; },
      captureAttachmentTarget: () => ({ expected_target: { project_key: "project", session_id: "session", host_id: "host", runtime_incarnation: 1 }, connection_epoch: 1 }),
      terminalMap: new Map(), windowMap: new Map(), workspaceWindowById: () => ({ preset: 'agent' }),
      isAgentWindowPreset: preset => preset === 'agent', workspaceWindowElement: () => pane });
    const terminalRoot = pane.querySelector('.terminal-root');
    bridge.installTerminalImagePasteHandlers(windowId, terminalRoot, { focus() {} });
    const paste = async () => {
      const event = new window.Event('paste', { bubbles: true, cancelable: true });
      const file = new File(['png'], 'clipboard-image.png', { type: 'image/png' });
      event.clipboardData = { items: [{ kind: 'file', type: file.type, getAsFile: () => file }] };
      terminalRoot.dispatchEvent(event);
      await new Promise(resolve => setImmediate(resolve));
    };
    await run({ paste, sent, alerts, pane, tokenRequests: () => tokenRequests });
  } finally {
    Object.assign(globalThis, previous);
  }
}

test('PM and Agent clipboard paste retry a failed token request without reloading', async () => {
  for (const windowId of ['pm', 'agent']) {
    await clipboardFixture(windowId, async ({ paste, sent, tokenRequests }) => {
      await paste();
      assert.equal(sent.filter(event => event.kind === 'paste_image_uploaded').length, 0);
      await paste();
      assert.equal(tokenRequests(), 2, `${windowId}: failed token must be fetched again`);
      assert.equal(sent.filter(event => event.kind === 'paste_image_uploaded').length, 1);
      assert.equal(sent.at(-1).id, windowId);
    });
  }
});

test('clipboard failure shows and reports the concrete upload cause', async () => {
  await clipboardFixture('pm', async ({ paste, sent, alerts, pane }) => {
    await paste();
    assert.match(alerts[0], /Could not upload pasted image.*token connection interrupted/);
    assert.match(pane.querySelector('.attachment-progress').textContent, /token connection interrupted/);
    assert.equal(sent[0].kind, 'attachment_upload_failed');
    assert.equal(sent[0].id, 'pm');
    assert.equal(sent[0].message, alerts[0]);
    assert.match(sent[0].operation_id, /^attachment-/);
  });
});


test('Works full terminals own browser and native file drops and their progress', async () => {
  let source = await readFile(new URL('../terminal-attachments.js', import.meta.url), 'utf8');
  source = source.replace('"./attachment-upload.js"', JSON.stringify(new URL('../attachment-upload.js', import.meta.url).href));
  for (const name of ['terminal-copy-shortcut', 'terminal-context-menu', 'ui-state-store']) {
    source = source.replace(`"/${name}.js"`, JSON.stringify(new URL(`../${name}.js`, import.meta.url).href));
  }
  const { createTerminalAttachments } = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
  const { document, window } = parseHTML('<html><body><section hidden><div class="workspace-window" data-id="agent"></div></section><section class="works-surface"><section class="works-full"><header class="works-full-header">Agent</header><div class="works-terminal-host"><div class="works-terminal terminal-root" data-window-id="agent"></div></div></section></section></body></html>');
  const previous = { window: globalThis.window, document: globalThis.document };
  globalThis.window = window;
  globalThis.document = document;
  const sent = [], alerts = [];
  window.alert = message => alerts.push(message);
  window.__gwtAttachmentUploader = async () => ({ upload_id: 'tile-upload' });
  try {
    const cached = document.querySelector('.workspace-window');
    const tile = document.querySelector('.works-full');
    const terminalRoot = tile.querySelector('.terminal-root');
    document.elementFromPoint = () => terminalRoot;
    const bridge = createTerminalAttachments({ send: message => { sent.push(message); return "sent"; },
      captureAttachmentTarget: () => ({ expected_target: { project_key: "project", session_id: "session", host_id: "host", runtime_incarnation: 1 }, connection_epoch: 1 }),
      terminalMap: new Map([['agent', { terminalContainer: terminalRoot, terminal: { focus() {} } }]]),
      windowMap: new Map([['agent', cached]]), workspaceWindowById: () => ({ preset: 'agent' }),
      isAgentWindowPreset: preset => preset === 'agent', workspaceWindowElement: () => cached });
    bridge.installBrowserFileDropBridge();
    bridge.installNativeFileDropBridge();
    const drop = new window.Event('drop', { bubbles: true, cancelable: true });
    drop.dataTransfer = { types: ['Files'], files: [{ name: 'input.txt', size: 4 }] };
    tile.querySelector('header').dispatchEvent(drop);
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(sent.map(message => message.kind), ['attach_files']);
    assert.equal(sent[0].id, 'agent');
    assert.equal(tile.querySelector('.attachment-progress').hidden, false);
    assert.equal(cached.querySelector('.attachment-progress'), null);
    window.dispatchEvent(new window.CustomEvent('gwt:native-file-drop', {
      detail: { paths: ['C:/input.txt'], x: 10, y: 20 },
    }));
    assert.equal(sent[1].id, 'agent');
    assert.equal(sent[1].files[0].source, 'native_path');
    assert.deepEqual(alerts, []);
  } finally {
    globalThis.window = previous.window;
    globalThis.document = previous.document;
  }
});

async function attachmentLifecycleFixture(run) {
  let source = await readFile(new URL('../terminal-attachments.js', import.meta.url), 'utf8');
  source = source.replace('"./attachment-upload.js"', JSON.stringify(new URL('../attachment-upload.js', import.meta.url).href));
  for (const name of ['terminal-copy-shortcut', 'terminal-context-menu', 'ui-state-store']) {
    source = source.replace(`"/${name}.js"`, JSON.stringify(new URL(`../${name}.js`, import.meta.url).href));
  }
  const { createTerminalAttachments } = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
  const { document, window } = parseHTML('<html><body><div class="workspace-window" data-id="agent"><div class="terminal-root" data-window-id="agent"></div></div></body></html>');
  const previous = { window: globalThis.window, document: globalThis.document, setTimeout: globalThis.setTimeout };
  const navigatorDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const clipboardCleanups = [];
  Object.assign(globalThis, { window, document });
  const pane = document.querySelector('.workspace-window'), root = pane.firstElementChild;
  const sent = [], notices = [], timers = [], uploads = [], dismissed = [];
  let context = { expected_target: { project_key: 'project', session_id: 'session', host_id: 'host', runtime_incarnation: 1 }, connection_epoch: 1 };
  let sendResult = 'sent', finishUpload = null;
  globalThis.setTimeout = (callback, delay, ...args) => {
    if (delay !== 700) return previous.setTimeout(callback, delay, ...args);
    timers.push(callback); return timers.length;
  };
  window.alert = () => {};
  window.__gwtAttachmentUploader = ({ file }) => {
    uploads.push(file.name);
    return new Promise(resolve => { finishUpload = () => resolve({ upload_id: 'upload', filename: file.name, size: file.size }); });
  };
  const terminalMap = new Map([['agent', { terminalContainer: root, terminal: { focus() {} } }]]);
  const bridge = createTerminalAttachments({ send: message => { sent.push(message); return sendResult; }, terminalMap,
    windowMap: new Map([['agent', pane]]), workspaceWindowById: () => ({ preset: 'agent' }),
    isAgentWindowPreset: preset => preset === 'agent', workspaceWindowElement: () => pane,
    captureAttachmentTarget: () => context, reportAttachmentNotice: notice => notices.push(notice), dismissAttachmentNotice: (...args) => dismissed.push(args) });
  bridge.installBrowserFileDropBridge();
  bridge.installTerminalFileDropHandlers('agent', root, { focus() {} });
  bridge.installTerminalImagePasteHandlers('agent', root, { focus() {} });
  const flush = () => new Promise(resolve => setImmediate(resolve));
  const drop = async () => {
    const event = new window.Event('drop', { bubbles: true, cancelable: true });
    event.dataTransfer = { types: ['Files'], files: [{ name: 'input.txt', size: 4 }] };
    root.dispatchEvent(event);
    await flush();
  };
  const paste = async () => {
    const event = new window.Event('paste', { bubbles: true, cancelable: true });
    const file = new File(['png'], 'clipboard-image.png', { type: 'image/png' });
    event.clipboardData = { items: [{ kind: 'file', type: file.type, getAsFile: () => file }] };
    root.dispatchEvent(event);
    await flush();
  };
  const beginContextPaste = async (stage = 'read') => {
    let release;
    const gate = new Promise(resolve => { release = resolve; });
    const image = new Blob(['png'], { type: 'image/png' });
    const item = { types: ['image/png'], getType: () => stage === 'getType' ? gate : Promise.resolve(image) };
    Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { clipboard: {
      read: () => stage === 'read' ? gate : Promise.resolve([item]), readText: async () => '',
    } } });
    const cleanup = bridge.installTerminalContextMenuHandlers('agent', root, { hasSelection: () => false, focus() {}, paste() {} });
    clipboardCleanups.push(cleanup);
    [...document.querySelectorAll('.terminal-context-menu button')].find(button => button.textContent === 'Paste')
      .dispatchEvent(new window.Event('click', { bubbles: true, cancelable: true }));
    await flush();
    return { cleanup, release: async () => { release(stage === 'read' ? [item] : image); await flush(); await flush(); } };
  };
  const finish = async () => { finishUpload(); await flush(); };
  const receipt = (phase, extra = {}) => bridge.handleAttachmentProgress({ id: 'agent', operation_id: sent.at(-1)?.operation_id,
    expected_target: sent.at(-1)?.expected_target, phase, ...extra });
  try { await run({ bridge, root, pane, terminalMap, sent, notices, timers, uploads, dismissed, flush, drop, paste, beginContextPaste, finish, receipt,
    target: () => context, replace: value => { context = value; }, sendResult: value => { sendResult = value; } }); }
  finally {
    for (const cleanup of clipboardCleanups) cleanup();
    if (navigatorDescriptor) Object.defineProperty(globalThis, 'navigator', navigatorDescriptor); else delete globalThis.navigator;
    Object.assign(globalThis, previous);
  }
}

test('attachment captures target before upload and refuses a replacement without rebinding', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop();
    f.replace({ ...f.target(), expected_target: { ...f.target().expected_target, session_id: 'replacement' } });
    const replacement = document.createElement('div'); replacement.dataset.windowId = 'agent'; document.body.appendChild(replacement);
    f.terminalMap.get('agent').terminalContainer = replacement;
    await f.finish();
    assert.equal(replacement.querySelector('.attachment-progress') === null, true, 'retirement must not write into the replacement host');
    assert.equal(f.sent.length, 0);
    assert.match(f.notices.at(-1).message, /target.*changed/i);
    assert.equal(f.root.querySelector(".attachment-progress").hidden, true);
    assert.equal(f.uploads.length, 1);
  });
});

test('attachment send outcomes distinguish unavailable, ambiguous, and submitted disconnect without retry', async () => {
  for (const [result, label] of [['unavailable', /not sent/i], ['outcome_unknown', /Outcome unknown/], ['sent', /Queued/]]) {
    await attachmentLifecycleFixture(async f => {
      f.sendResult(result); await f.drop(); await f.finish();
      assert.match(f.root.textContent, label);
      assert.deepEqual(f.sent[0].expected_target, f.target().expected_target);
      if (result === 'sent') {
        f.bridge.handleAttachmentTransportChange(false);
        assert.match(f.root.textContent, /Outcome unknown/);
        f.bridge.handleAttachmentTransportChange(true);
        f.receipt('attached');
        assert.match(f.root.textContent, /Outcome unknown/);
      }
      assert.equal(f.sent.length, 1);
    });
  }
});

test('attachment accepts only known exact receipts and keeps terminal outcomes monotonic', async () => {
  await attachmentLifecycleFixture(async f => {
    f.bridge.handleAttachmentProgress({ id: 'missing', operation_id: 'foreign', phase: 'attached' });
    assert.equal(f.pane.querySelector('.attachment-progress') === null, true);
    assert.equal(document.body.querySelector('.attachment-progress') === null, true);
    await f.drop(); await f.finish();
    f.receipt('attached', { expected_target: { ...f.target().expected_target, runtime_incarnation: 2 } });
    assert.match(f.root.textContent, /Queued/);
    f.receipt('attached'); assert.match(f.root.textContent, /Attached/);
    f.receipt('queued'); assert.match(f.root.textContent, /Attached/);
    f.timers.at(-1)();
    assert.equal(f.root.querySelector('.attachment-progress').hidden, true);
    f.receipt('queued');
    assert.equal(f.root.querySelector('.attachment-progress').hidden, true);
    assert.equal(f.sent.length, 1);
  });
});

test('old attachment timers and receipts cannot overwrite a new operation or its moved host', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.finish();
    const old = f.sent[0]; f.receipt('attached'); const timer = f.timers.at(-1);
    await f.drop(); await f.finish();
    f.receipt('attached');
    const secondTimer = f.timers.at(-1);
    timer(); assert.equal(f.root.querySelector('.attachment-progress').hidden, false);
    const moved = document.createElement('div'); moved.dataset.windowId = 'agent'; document.body.appendChild(moved);
    f.terminalMap.get('agent').terminalContainer = moved;
    f.bridge.reconcileAttachmentProgress();
    assert.match(moved.textContent, /Attached/);
    f.bridge.handleAttachmentProgress({ ...old, phase: 'failed', message: 'old failure' });
    assert.doesNotMatch(moved.textContent, /old failure/);
    const movedTimer = f.timers.at(-1);
    secondTimer(); assert.equal(moved.querySelector('.attachment-progress').hidden, false, 'old host timer cannot hide moved host');
    movedTimer(); assert.equal(moved.querySelector('.attachment-progress').hidden, true);
  });
});

test('a second attachment waits for the first upload and both files are sent', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.paste();
    assert.deepEqual(f.uploads, ['input.txt'], 'the second upload has not started');
    await f.finish(); await f.flush();
    assert.deepEqual(f.uploads, ['input.txt', 'clipboard-image.png']);
    await f.finish();
    assert.deepEqual(f.sent.map(message => message.kind), ['attach_files', 'paste_image_uploaded']);
    assert.equal(f.notices.length, 0);
    f.receipt('attached');
    assert.match(f.root.textContent, /Attached/);
  });
});

test('an attachment that fails after a newer one took its place is reported', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.drop();
    await f.finish(); await f.flush(); await f.finish();
    const [first, second] = f.sent;
    f.receipt('failed', { operation_id: first.operation_id, message: 'The file is too large.' });
    assert.match(f.notices.at(-1).message, /input\.txt.*too large/);
    assert.equal(f.notices.length, 1);
    f.receipt('attached', { operation_id: second.operation_id });
    assert.match(f.root.textContent, /Attached/);
    assert.equal(f.notices.length, 1);
  });
});

test('a lost connection names the attachment behind the newer one too', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.paste();
    await f.finish(); await f.flush();
    assert.deepEqual(f.uploads, ['input.txt', 'clipboard-image.png']);
    f.bridge.handleAttachmentTransportChange(false);
    assert.equal(f.notices.length, 1);
    assert.match(f.notices[0].message, /Outcome unknown.*input\.txt/);
    assert.match(f.root.textContent, /not sent/i);
    await f.finish();
  });
});

test('an attachment that waited is not sent to a session that replaced its target', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.drop();
    f.replace({ ...f.target(), expected_target: { ...f.target().expected_target, session_id: 'replacement' } });
    await f.finish(); await f.flush();
    assert.equal(f.uploads.length, 1);
    assert.equal(f.sent.length, 0);
    assert.equal(f.notices.length, 2, 'each file that was not sent is named');
    for (const notice of f.notices) assert.match(notice.message, /not sent/i);
  });
});

test('missing old-backend metadata and target loss show persistent honest Unknown', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.finish();
    f.receipt('attached', { expected_target: undefined });
    assert.match(f.root.textContent, /Outcome unknown/);
    f.receipt('queued'); assert.match(f.root.textContent, /Outcome unknown/);
    f.replace(null); f.bridge.reconcileAttachmentProgress();
    assert.equal(f.root.querySelector('.attachment-progress')?.hidden ?? true, true);
    assert.match(f.notices.at(-1).message, /Outcome unknown/);
    assert.equal(f.sent.length, 1);
  });
});

test('app attachment socket adapter never queues or replays a refused or ambiguous send', async () => {
  const source = await readFile(new URL('../app.js', import.meta.url), 'utf8');
  const definition = source.slice(source.indexOf('      function sendOnSocket('), source.indexOf('      function sendKnowledgeSemanticSearchNow('));
  const pending = [], hubPending = [], writes = [];
  const socket = { readyState: 1, send: raw => writes.push(JSON.parse(raw)) };
  const send = new Function('activeProjectKey', 'socketProjectKey', 'WebSocket', 'isHubNavigationMessage',
    'hubSocket', 'pendingHubMessages', 'pendingMessages', 'connectionOverlay', `${definition}; return sendOnSocket;`)(
    () => 'project', 'project', { OPEN: 1 }, () => false, null, hubPending, pending, { reportInputDropped() {} });
  for (const kind of ['attach_files', 'paste_image_uploaded']) {
    const message = { kind, id: 'agent', operation_id: 'operation', expected_target: { project_key: 'project' } };
    assert.equal(send(message, null), 'unavailable');
    assert.equal(send({ ...message, expected_target: { project_key: 'foreign' } }, socket), 'unavailable');
    assert.equal(send(message, socket), 'sent');
    assert.equal(send(message, { readyState: 1, send() { throw new Error('close during send'); } }), 'outcome_unknown');
  }
  assert.equal(writes.length, 2);
  assert.deepEqual(pending, []);
  assert.deepEqual(hubPending, []);
});

test('unknown census prevents upload and an old epoch cannot settle a submitted attachment', async () => {
  await attachmentLifecycleFixture(async f => {
    f.replace(null); await f.drop();
    assert.equal(f.uploads.length, 0);
    assert.equal(f.sent.length, 0);
    assert.match(f.root.textContent, /not sent/i);
  });
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.finish();
    f.replace({ ...f.target(), connection_epoch: 2 });
    f.receipt('attached');
    assert.equal(f.root.querySelector('.attachment-progress').hidden, true);
    assert.match(f.notices.at(-1).message, /Outcome unknown/);
    assert.equal(f.sent.length, 1);
  });
});

test('same-target temporary unmount retains terminal reason and Failed never auto-hides', async () => {
  await attachmentLifecycleFixture(async f => {
    await f.drop(); await f.finish();
    f.receipt('failed', { message: 'No input was attempted.' });
    f.receipt('injecting'); assert.match(f.root.textContent, /No input was attempted/);
    assert.equal(f.timers.length, 0);
    f.root.remove(); f.bridge.reconcileAttachmentProgress();
    assert.equal(f.pane.querySelector('.attachment-progress') === null, true, 'detached native host must not fall back to cached chrome');
    f.pane.appendChild(f.root); f.bridge.reconcileAttachmentProgress();
    f.pane.remove(); f.bridge.reconcileAttachmentProgress();
    document.body.appendChild(f.pane); f.bridge.reconcileAttachmentProgress();
    assert.match(f.root.textContent, /No input was attempted/);
    assert.equal(f.root.querySelector('.attachment-progress').hidden, false);
    assert.equal(f.notices.length, 0);
  });
});

test('app captures attachment authority from known census and matching catalog Session only', async () => {
  const source = await readFile(new URL('../app.js', import.meta.url), 'utf8');
  const start = source.indexOf('      function captureAttachmentTarget(');
  const definition = source.slice(start, source.indexOf('      const {', start));
  const row = { window_id: 'agent', session_id: 'session', runtime_incarnation: 3 };
  let activity = { count: 1, snapshot: { project_key: 'project', host_id: 'host' }, agents: [row] };
  let data = { preset: 'agent', session_id: 'session' };
  const capture = new Function('agentActivityModel', 'currentNativeWindow', 'activeProjectKey', 'routeProjectKey',
    'isAgentWindowPreset', 'socketReceiveDispatcherGeneration', `${definition}; return captureAttachmentTarget;`)(
    { read: () => activity }, () => data, () => 'project', 'project', preset => preset === 'agent', 7);
  assert.deepEqual(capture('agent'), { expected_target: { project_key: 'project', session_id: 'session', host_id: 'host', runtime_incarnation: 3 }, connection_epoch: 7 });
  activity = { ...activity, count: null }; assert.equal(capture('agent'), null);
  activity = { ...activity, count: 1 }; data = { ...data, session_id: 'replacement' }; assert.equal(capture('agent'), null);
  data = { ...data, session_id: 'session' }; activity = { ...activity, snapshot: { ...activity.snapshot, host_id: '' } };
  assert.equal(capture('agent'), null);
});


test('explicit paste with unavailable target and removed host shows one Failed notice without upload or send', async () => {
  await attachmentLifecycleFixture(async f => {
    f.replace(null);
    f.pane.remove();
    await f.paste();
    assert.equal(f.notices.length, 1);
    assert.match(f.notices[0].message, /target unavailable.*not sent/i);
    assert.equal(f.uploads.length, 0);
    assert.equal(f.sent.length, 0);
    assert.equal(document.body.querySelector('.attachment-progress') === null, true);
    f.bridge.reconcileAttachmentProgress();
    f.bridge.handleAttachmentProgress({ id: 'agent', operation_id: 'unknown', phase: 'attached' });
    assert.equal(f.notices.length, 1);
    assert.equal(document.body.querySelector('.attachment-progress') === null, true);
  });
});


test('clipboard intent cannot adopt a replacement or retire its existing operation after an await', async () => {
  for (const initialMissing of [false, true]) {
    await attachmentLifecycleFixture(async f => {
      const original = f.target();
      if (initialMissing) f.replace(null);
      const paste = await f.beginContextPaste();
      f.replace({ ...original, expected_target: { ...original.expected_target, session_id: 'replacement' } });
      await f.drop(); await f.finish();
      const replacement = f.sent[0], dismissed = f.dismissed.length;
      assert.match(f.root.textContent, /Queued/);
      await paste.release();
      assert.equal(f.uploads.length, 1, 'old intent must not upload against replacement');
      assert.equal(f.sent.length, 1);
      assert.equal(f.dismissed.length, dismissed, 'old intent must not dismiss replacement notice');
      assert.equal(f.notices.length, 1);
      assert.match(f.notices[0].message, /not sent/i);
      assert.match(f.root.textContent, /Queued/);
      f.receipt('attached', { operation_id: replacement.operation_id });
      assert.match(f.root.textContent, /Attached/, 'replacement controller must still accept its own receipt');
    });
  }
});

test('clipboard getType intent rejects changed incarnation or connection epoch before upload', async () => {
  for (const change of ['incarnation', 'epoch']) {
    await attachmentLifecycleFixture(async f => {
      const original = f.target(), paste = await f.beginContextPaste('getType');
      f.replace(change === 'epoch' ? { ...original, connection_epoch: 2 }
        : { ...original, expected_target: { ...original.expected_target, runtime_incarnation: 2 } });
      await paste.release();
      assert.equal(f.uploads.length, 0);
      assert.equal(f.sent.length, 0);
      assert.equal(f.notices.length, 1);
      assert.match(f.notices[0].message, /not sent/i);
      assert.equal(f.root.querySelector('.attachment-progress') === null, true);
    });
  }
});

test('unchanged clipboard intent survives valid host move and old binding disposal', async () => {
  await attachmentLifecycleFixture(async f => {
    const original = structuredClone(f.target()), paste = await f.beginContextPaste();
    paste.cleanup();
    const moved = document.createElement('div'); moved.dataset.windowId = 'agent'; f.pane.appendChild(moved);
    f.terminalMap.get('agent').terminalContainer = moved;
    await paste.release(); await f.finish();
    assert.equal(f.uploads.length, 1);
    assert.equal(f.sent.length, 1);
    assert.deepEqual(f.sent[0].expected_target, original.expected_target);
    assert.equal(f.notices.length, 0);
    assert.match(moved.textContent, /Queued/);
  });
});

test('context-menu optional beforePaste runs once before clipboard awaits and preserves no-hook callback arity', async () => {
  const { createTerminalContextMenuController } = await import('../terminal-context-menu.js');
  for (const withHook of [false, true]) {
    const { document, window } = parseHTML('<html><body><div id="terminal"></div></body></html>');
    const sequence = [], context = { captured: null };
    let args;
    const controller = createTerminalContextMenuController({ document, window, terminalRoot: document.getElementById('terminal'),
      ...(withHook ? { beforePaste: () => { sequence.push('capture'); return context; } } : {}),
      readClipboardItems: async () => { sequence.push('read'); return [{ types: ['image/png'], getType: async () => { sequence.push('getType'); return new Blob(['png']); } }]; },
      pasteImage: (...values) => { sequence.push('paste'); args = values; } });
    try {
      await controller.pasteFromClipboard();
      assert.deepEqual(sequence, withHook ? ['capture', 'read', 'getType', 'paste'] : ['read', 'getType', 'paste']);
      assert.equal(args.length, withHook ? 2 : 1);
      if (withHook) assert.equal(args[1], context);
    } finally { controller.dispose(); }
  }
});

const conversation = (messages, extra = {}) => ({ kind: 'pm_conversation', id: 'pm', session_id: 'session',
  snapshot: { conversation_id: 'c', availability: 'ready', detail: null, messages, ...extra } });

test('Chat shares parent/child Tasks and returns only to their exact human source', () => {
  const { root, model, view, update } = fixture();
  const tasks = [trackedTask('parent', { source_key: 'source' }),
    trackedTask('child', { parent_key: 'parent', source_key: 'source' })];
  update(null, { request_tasks: taskOverview(tasks, 0) });
  view.showChat();
  const preview = root.querySelector('.pm-chat__tasks');
  const links = () => [...preview.querySelectorAll('button')].filter(node => node.textContent === 'Show in conversation');
  assert.equal(preview.hidden, false);
  assert.equal(links().length, 2);
  assert.ok(links().every(button => button.disabled), 'a missing conversation never supplies a guessed target');
  assert.match(preview.textContent, /original message.*not.*current conversation preview/i);
  const draft = root.querySelector('.pm-chat__draft');
  draft.value = 'Keep this unfinished request';
  model.applyPmWindowReceiveEvent(conversation([
    { id: 'same-text', role: 'user', text: 'Same request', source_key: 'foreign' },
    { id: 'original', role: 'user', text: 'Same request', source_key: 'source' },
    { id: 'answer', role: 'assistant', text: 'Same request', source_key: 'source' },
  ]));
  assert.ok(links().every(button => !button.disabled), 'late conversation arrival updates both parent and child');
  const original = root.querySelector('[data-message-id="original"]');
  const navigation = [];
  original.scrollIntoView = () => navigation.push('scroll');
  original.focus = () => navigation.push('focus');
  view.showTasks();
  links()[1].click();
  assert.equal(view.isChatVisible(), true);
  assert.deepEqual(navigation, ['scroll', 'focus']);
  assert.equal(original.getAttribute('tabindex'), '-1');
  assert.equal(draft.value, 'Keep this unfinished request');
  assert.equal(preview.querySelectorAll('.pm-chat__task').length, 2);
  model.applyPmWindowReceiveEvent(conversation([
    { id: 'answer', role: 'assistant', text: 'Same request', source_key: 'source' },
  ], { conversation_id: 'replacement' }));
  assert.ok(links().every(button => button.disabled), 'a rotated conversation and assistant source cannot match');
  links()[0].click();
  assert.deepEqual(navigation, ['scroll', 'focus'], 'a stale button cannot navigate to the old bubble');
  model.bindPmWindowState('pm', 'replacement-session');
  assert.equal(preview.querySelectorAll('.pm-chat__task').length, 0);
});

test('Chat shows the PM conversation as user-right and PM-left bubbles (AC-3431-CHAT-1)', () => {
  const { root, model, view, update } = fixture({ tasksDefault: true });
  update();
  assert.equal(root.querySelector('.pm-chat__chat').hidden, true, 'Home remains the default view');
  assert.deepEqual(model.requestPmConversation('pm'), { kind: 'load_pm_conversation', id: 'pm' });
  assert.equal(model.requestPmConversation('missing'), null);
  model.applyPmWindowReceiveEvent(conversation([
    { id: 'u1', role: 'user', text: 'Ship <b>it</b>?' },
    { id: 'a1', role: 'assistant', text: '# Plan', text_html: '<h1>Plan</h1><table><tr><td>1</td></tr></table><pre><code>cargo test</code></pre>' },
    { id: 'u2', role: 'user', text: 'Thanks' },
  ]));
  [...root.querySelectorAll('.pm-chat__toolbar button')].find(button => button.textContent === 'Chat').click();
  const chat = root.querySelector('.pm-chat__chat');
  assert.equal(chat.hidden, false);
  assert.equal(root.querySelector('.pm-chat__tasks').hidden, false, 'Chat shares the existing Tasks preview');
  const bubbles = [...chat.querySelectorAll('.pm-chat__bubble')];
  assert.deepEqual(bubbles.map(bubble => [bubble.dataset.messageId, bubble.dataset.role]),
    [['u1', 'user'], ['a1', 'assistant'], ['u2', 'user']]);
  assert.ok(bubbles[0].classList.contains('pm-chat__bubble--user'));
  assert.ok(bubbles[1].classList.contains('pm-chat__bubble--assistant'));
  assert.equal(bubbles[0].querySelector('b'), null, 'user text is never parsed as HTML');
  assert.match(bubbles[0].textContent, /Ship <b>it<\/b>\?/);
  // SPEC #5016 AC-019: the model keeps the durable text only; HTML from an
  // older host is not committed, so the bubble shows the Markdown as text.
  assert.equal(bubbles[1].querySelector('h1, table, pre'), null);
  assert.match(bubbles[1].textContent, /# Plan/);
  assert.deepEqual(model.readPmWindowState().windows.pm.conversation.messages[1].content,
    { type: 'markdown', body: '# Plan' });
  assert.equal(root.querySelectorAll('.pm-chat__body .pm-chat__bubble').length, 0, 'the status view holds no conversation');
  view.showReports();
  assert.equal(chat.hidden, true);
});

test('Chat collapses earlier PM messages of one turn behind an N messages disclosure (T-CHAT-COLLAPSE)', () => {
  const { root, model, view } = fixture();
  view.showChat();
  const chat = root.querySelector('.pm-chat__chat');
  const turn = [
    { id: 'u1', role: 'user', text: 'Status?' },
    { id: 'a1', role: 'assistant', text: 'Checking the queue.' },
    { id: 'a2', role: 'assistant', text: 'Reading CI.' },
    { id: 'a3', role: 'assistant', text: 'All green.' },
    { id: 'u2', role: 'user', text: 'Thanks' },
    { id: 'a4', role: 'assistant', text: 'You are welcome.' },
  ];
  model.applyPmWindowReceiveEvent(conversation(turn));
  const log = chat.querySelector('.pm-chat__conversation');
  const order = () => [...log.children].map(node => node.tagName === 'DETAILS'
    ? `group:${[...node.querySelectorAll('.pm-chat__bubble')].map(bubble => bubble.dataset.messageId).join(',')}`
    : node.dataset.messageId);
  assert.deepEqual(order(), ['u1', 'group:a1,a2', 'a3', 'u2', 'a4'], 'only the latest PM message of a turn stays open');
  const group = log.querySelector('details.pm-chat__collapsed');
  assert.equal(group.hasAttribute('open'), false);
  assert.equal(group.querySelector('summary').textContent, '2 earlier messages');
  group.setAttribute('open', '');
  model.applyPmWindowReceiveEvent(conversation([...turn.slice(0, 4), { id: 'a5', role: 'assistant', text: 'Merged.' }, ...turn.slice(4)]));
  assert.deepEqual(order(), ['u1', 'group:a1,a2,a3', 'a5', 'u2', 'a4']);
  const regrown = log.querySelector('details.pm-chat__collapsed');
  assert.equal(regrown.hasAttribute('open'), true, 'an expanded group stays expanded across snapshots');
  assert.equal(regrown.querySelector('summary').textContent, '3 earlier messages');
  model.applyPmWindowReceiveEvent(conversation([turn[0], turn[1], turn[4], { id: 'a6', role: 'assistant', text: 'Done.' }, { id: 'a7', role: 'assistant', text: 'Bye.' }]));
  assert.deepEqual(order(), ['u1', 'a1', 'u2', 'group:a6', 'a7']);
  assert.equal(log.querySelector('details.pm-chat__collapsed summary').textContent, '1 earlier message');
});

test('Chat rejects stale sessions and explains unavailable conversations', () => {
  const { root, model, view } = fixture();
  view.showChat();
  const notice = () => root.querySelector('.pm-chat__chat [role="status"]').textContent;
  assert.match(notice(), /Loading PM conversation/);
  model.applyPmWindowReceiveEvent(conversation([], { availability: 'waiting', detail: 'Waiting for the PM session.' }));
  assert.equal(notice(), 'Waiting for the PM session.');
  model.applyPmWindowReceiveEvent(conversation([]));
  assert.match(notice(), /No conversation yet/);
  model.applyPmWindowReceiveEvent(conversation([{ id: 'a1', role: 'assistant', text: 'Hello' }]));
  assert.equal(root.querySelectorAll('.pm-chat__bubble').length, 1);
  const before = model.readPmWindowState().windows.pm;
  model.applyPmWindowReceiveEvent({ ...conversation([{ id: 'x', role: 'user', text: 'old' }]), session_id: 'stale' });
  model.applyPmWindowReceiveEvent({ ...conversation([]), id: 'other' });
  assert.equal(model.readPmWindowState().windows.pm, before);
  assert.equal(model.readPmWindowState().windows.other, undefined);
  model.applyPmWindowReceiveEvent(conversation([{ id: 'a1', role: 'assistant', text: 'Hello' }]));
  assert.equal(model.readPmWindowState().windows.pm, before, 'identical snapshots do not re-render');
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(root.querySelectorAll('.pm-chat__bubble').length, 0);
});

test('Chat composer sends text to the PM pane and keeps it until delivery is confirmed (AC-3431-CHAT-3)', () => {
  const { root, model, view, sent } = fixture();
  view.showChat();
  const chat = root.querySelector('.pm-chat__chat');
  const form = chat.querySelector('form.pm-chat__composer');
  const draft = form.querySelector('textarea');
  const button = form.querySelector('button[type="submit"]');
  const status = form.querySelector('.pm-chat__composer-status');
  assert.equal(draft.getAttribute('aria-label'), 'Message to PM');
  assert.equal(button.disabled, true, 'an empty draft cannot be sent');
  const key = (extra = {}) => {
    const event = new root.ownerDocument.defaultView.Event('keydown', { bubbles: true, cancelable: true });
    Object.assign(event, { key: 'Enter', shiftKey: false, isComposing: false }, extra);
    draft.dispatchEvent(event);
    return event;
  };
  draft.value = '   ';
  draft.dispatchEvent(new root.ownerDocument.defaultView.Event('input', { bubbles: true }));
  assert.equal(button.disabled, true, 'whitespace is not a message');
  draft.value = 'Ship #3431?\nThen report.';
  draft.dispatchEvent(new root.ownerDocument.defaultView.Event('input', { bubbles: true }));
  assert.equal(button.disabled, false);
  assert.equal(key({ shiftKey: true }).defaultPrevented, false, 'Shift+Enter inserts a new line');
  assert.equal(key({ isComposing: true }).defaultPrevented, false, 'Enter during IME composition is not a send');
  assert.equal(sent.length, 0);
  assert.equal(key().defaultPrevented, true);
  assert.deepEqual(sent, [{ kind: 'pane_send_input', session_id: 'session', text: 'Ship #3431?\nThen report.\r', request_id: sent[0].request_id }]);
  assert.equal(draft.value, 'Ship #3431?\nThen report.', 'the draft is kept while delivery is pending');
  assert.equal(button.disabled, true);
  assert.equal(draft.hasAttribute('readOnly'), true, 'the pending draft cannot be edited and then lost on success');
  assert.match(status.textContent, /Sending/);
  key();
  assert.equal(sent.length, 1, 'a pending message is not sent twice');
  model.applyPmWindowReceiveEvent({ kind: 'pane_send_result', ok: true, window_id: 'other', error: null, request_id: sent[0].request_id });
  assert.match(status.textContent, /Sending/, 'another window result is ignored');
  model.applyPmWindowReceiveEvent({ kind: 'pane_send_result', ok: false, window_id: 'pm', error: 'no live runtime for remote pane', request_id: sent[0].request_id });
  assert.equal(draft.value, 'Ship #3431?\nThen report.', 'a refused message stays in the draft');
  assert.equal(status.textContent, 'Not sent: no live runtime for remote pane. Your message is kept.');
  assert.equal(button.disabled, false);
  assert.equal(draft.hasAttribute('readOnly'), false);
  form.dispatchEvent(new root.ownerDocument.defaultView.Event('submit', { bubbles: true, cancelable: true }));
  assert.equal(sent.length, 2);
  model.applyPmWindowReceiveEvent({ kind: 'pane_send_result', ok: true, window_id: 'pm', error: null, request_id: sent[1].request_id });
  assert.equal(draft.value, '', 'a delivered message clears the draft');
  assert.equal(status.textContent, '');
  model.applyPmWindowReceiveEvent({ kind: 'pane_send_result', ok: false, window_id: 'pm', error: 'late' });
  assert.equal(status.textContent, '', 'an unsolicited result does not change the composer');
  draft.value = 'Next';
  draft.dispatchEvent(new root.ownerDocument.defaultView.Event('input', { bubbles: true }));
  key();
  model.expirePmChatSend('pm');
  assert.match(status.textContent, /not confirmed/i);
  assert.equal(draft.value, 'Next');
  model.markPmChatSendUnavailable('pm');
  assert.match(status.textContent, /not confirmed/i, 'only a pending send can fail');
  key();
  model.markPmChatSendUnavailable('pm');
  assert.match(status.textContent, /Not sent.*not connected/i);
  key();
  model.applyPmWindowReceiveEvent({ kind: 'pane_send_result', ok: false, window_id: null, error: 'no pane bound to this project session', request_id: sent.at(-1).request_id });
  assert.match(status.textContent, /Not sent.*no pane bound/, 'a session refusal reaches the only pending send');
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(model.requestPmChatSend('pm', 'x').session_id, 'replacement');
});

test('Chat ignores unrelated and expired send results while preserving the current draft', () => {
  const { root, model, view, sent } = fixture();
  view.showChat();
  const draft = root.querySelector('.pm-chat__draft');
  const submit = () => {
    draft.value = 'Keep this message';
    draft.dispatchEvent(new root.ownerDocument.defaultView.Event('input', { bubbles: true }));
    root.querySelector('.pm-chat__composer').dispatchEvent(new root.ownerDocument.defaultView.Event('submit', { bubbles: true, cancelable: true }));
    return sent.at(-1);
  };
  const first = submit();
  const reply = (request_id, window_id = 'pm') => model.applyPmWindowReceiveEvent({
    kind: 'pane_send_result', request_id, window_id, ok: true, error: null });
  reply(undefined);
  assert.equal(draft.value, 'Keep this message', 'a legacy Command Palette result cannot clear the Chat draft');
  reply(first.request_id + 1);
  assert.equal(model.readPmWindowState().windows.pm.chatSend.status, 'pending');
  model.expirePmChatSend('pm');
  const retry = submit();
  assert.notEqual(retry.request_id, first.request_id);
  reply(first.request_id);
  assert.equal(model.readPmWindowState().windows.pm.chatSend.status, 'pending', 'an expired attempt cannot settle its retry');
  reply(retry.request_id, 'other');
  assert.equal(draft.value, 'Keep this message', 'the correlated reply still must match its window');
  reply(retry.request_id);
  assert.equal(draft.value, '', 'only the matching result clears the draft');
  const oldSession = submit();
  model.bindPmWindowState('pm', 'replacement');
  const rebound = submit();
  reply(oldSession.request_id);
  assert.equal(model.readPmWindowState().windows.pm.chatSend.status, 'pending', 'a former Session result cannot settle a new send');
  model.applyPmWindowReceiveEvent({ kind: 'pane_send_result', request_id: rebound.request_id,
    window_id: null, ok: false, error: 'no pane bound to this project session' });
  assert.equal(model.readPmWindowState().windows.pm.chatSend.status, 'failed');
  assert.equal(draft.value, 'Keep this message', 'a matching early refusal preserves the draft');
});

test('Send moves the conversation to the bottom and follows the reply; other arrivals keep a reader in history (Issue #8510)', () => {
  const { root, model, view } = fixture();
  view.showChat();
  const log = root.querySelector('.pm-chat__conversation');
  const height = () => 500 + 100 * log.querySelectorAll('article').length;
  let top = 0;
  Object.defineProperties(log, {
    clientHeight: { get: () => 100 },
    scrollHeight: { get: () => height() },
    scrollTop: { get: () => top, set: value => { top = Math.max(0, Math.min(value, height() - 100)); } },
  });
  const message = (id, role) => ({ id, role, text: id });
  const history = [message('a', 'user'), message('b', 'assistant')];
  model.applyPmWindowReceiveEvent(conversation(history));
  log.scrollTop = 100;
  model.applyPmWindowReceiveEvent(conversation([...history, message('c', 'assistant')]));
  assert.equal(log.scrollTop, 100, 'an arrival without a send does not move a reader in history');
  const draft = root.querySelector('.pm-chat__draft');
  draft.value = 'Show me the bottom';
  draft.dispatchEvent(new root.ownerDocument.defaultView.Event('input', { bubbles: true }));
  root.querySelector('.pm-chat__composer').dispatchEvent(new root.ownerDocument.defaultView.Event('submit', { bubbles: true, cancelable: true }));
  assert.equal(log.scrollTop, height() - 100, 'Send moves the conversation to the bottom');
  const sent = [...history, message('c', 'assistant'), message('d', 'user')];
  model.applyPmWindowReceiveEvent(conversation(sent));
  assert.equal(log.scrollTop, height() - 100, 'the sent message is visible at the bottom');
  model.applyPmWindowReceiveEvent(conversation([...sent, message('e', 'assistant')]));
  assert.equal(log.scrollTop, height() - 100, 'the PM reply after the send is followed');
});

test('Chat composer is Operator-styled and stays below the scrolling conversation', async () => {
  const css = await readFile(new URL('../styles/components.css', import.meta.url), 'utf8');
  const rule = name => css.match(new RegExp(`\\.${name}\\s*\\{([^}]*)\\}`))?.[1] || '';
  assert.match(rule('pm-chat__chat'), /display:\s*flex/);
  assert.match(rule('pm-chat__conversation'), /overflow-y:\s*auto/);
  assert.match(rule('pm-chat__composer'), /border-top:\s*1px solid var\(--color-border\)/);
  assert.match(rule('pm-chat__workspace'), /display:\s*flex/);
  assert.match(css, /@container\s*\(max-width:\s*760px\)[\s\S]*?\.pm-chat--chat\s+\.pm-chat__workspace\s*\{[^}]*flex-direction:\s*column/);
  for (const name of ['pm-chat__composer', 'pm-chat__draft', 'pm-chat__composer-status', 'pm-chat__collapsed', 'pm-chat__collapsed-summary']) {
    assert.doesNotMatch(rule(name), /#[0-9a-f]{3,8}\b|rgba?\(/i, name);
  }
});

// One item of the gwtd decision queue (Issue #7742), as `pm_reports.decisions`
// and `decision_result.decisions` carry it.
const queueItem = (id = 'decision-1', extra = {}) => ({ id, issue: null, kind: 'pm_decision', target: `pm-report:${id}`,
  question: 'Which recovery message should the agent use?',
  materials: 'The launch error task is waiting for a wording choice.',
  options: ['Use the shorter message', 'Keep the detailed message'], recommendation: 'Use the shorter message',
  reason: 'It names the next step without internal terms.', impact: 'The task stays stopped until you choose.',
  owner: 'Noah', detail_text: null, source_report_id: id, deferred_seq: null, created_at: '2026-10-11T00:00:00Z',
  status: 'open', waiters: [{ role: 'pm' }], ...extra });
const untypedItem = (id = 'untyped') => queueItem(id, { question: 'Approve the release note wording?', materials: '',
  options: [], recommendation: null, reason: null, impact: null, owner: null,
  detail_text: 'Approve the release note wording?' });

const chatDecision = (root, id = 'decision-1') =>
  root.querySelector(`.pm-chat__conversation .pm-chat__decision[data-decision-id="${id}"]`);

test('Decide distinguishes an unconfirmed request from a refusal', () => {
  const { root, view, queue, model } = fixture();
  queue([queueItem()]);
  view.showDecisions();
  root.querySelector('.task-decisions__option').click();
  model.expirePmDecision('pm');
  const message = root.querySelector('.task-decisions__send-error').textContent;
  assert.match(message, /not confirmed.*may have.*Reload/);
  assert.doesNotMatch(message, /not recorded/);
});

test('Decide explains a failed refresh without exposing the report error', () => {
  const { root, view, update } = fixture();
  view.showDecisions();
  update('TypeError: internal_id');
  const text = root.querySelector('.task-decisions').textContent;
  assert.match(text, /refresh decisions.*unavailable.*Reload/i);
  assert.doesNotMatch(text, /TypeError|internal_id/);
});

// SPEC #7007 T-016 (Issue #7634): a decision answered elsewhere first is
// refused by the queue. The result carries the current queue, so the stale
// decision leaves both surfaces at once, and the notice says it was already
// settled instead of showing the queue's internal error and identifier.
test('a decision answered elsewhere first leaves both surfaces with a plain notice', () => {
  const { root, view, queue, settle, sent } = fixture();
  queue([queueItem('decision-1'), queueItem('decision-2', { question: 'Which colour marks a waiting decision?' })]);
  view.showDecisions();
  root.querySelector('.task-decisions__card[data-decision-id="decision-1"] .task-decisions__option').click();
  assert.equal(sent.at(-1).decision_id, 'decision-1');
  settle(false, [queueItem('decision-2', { question: 'Which colour marks a waiting decision?' })],
    'Config error: decision decision-1 is no longer open (answered)');
  assert.equal(root.querySelectorAll('[data-decision-id="decision-1"]').length, 0,
    'the settled decision leaves Decide and the conversation');
  assert.equal(root.querySelectorAll('.task-decisions__card').length, 1);
  assert.equal(root.querySelector('.task-decisions__notice').textContent,
    'This decision was already settled elsewhere. Your answer was not recorded. No further action is needed.');
  assert.equal(root.querySelector('.task-decisions__send-error'), null);
  assert.doesNotMatch(root.textContent, /Config error|no longer open|decision-1/);
});

// SPEC #7007 T-023 AC-1 / AC-2, Issue #7742: a waiting decision is drawn by
// Decide and by the PM conversation only, both read the gwtd queue, and an
// answer is a queue request that both settle on together.
test('Decide and the PM conversation share answer pending, failure, retry and confirmed state', () => {
  const { root, view, queue, settle, sent, waiting } = fixture();
  const item = queueItem('decision-1', { options: ['Use <short> wording', 'Keep the detailed message',
    'Inspect the saved evidence', 'Wait for another report'] });
  queue([item]);
  view.showChat();
  assert.equal(root.querySelector('section[aria-label="Decision reports"]'), null,
    'the separate report section is gone from Chat');
  assert.equal(root.querySelector('.pm-chat__transcript .pm-chat__decision-controls'), null,
    'Reports draws no decision');
  assert.equal(root.querySelectorAll('[data-decision-id="decision-1"]').length, 2,
    'the decision is drawn exactly twice: Decide and the conversation');
  const message = chatDecision(root);
  assert.ok(message.classList.contains('pm-chat__bubble--assistant'), 'the decision reads as a PM message');
  assert.ok(message.hasAttribute('data-decision-waiting'));
  assert.match(message.querySelector('.pm-chat__decision-meta').textContent, /Decision waiting/);
  assert.deepEqual([...message.querySelectorAll('.pm-chat__decision-text p')].map(node => node.textContent), [
    'The launch error task is waiting for a wording choice.',
    'Which recovery message should the agent use?',
    'I recommend: Use the shorter message. It names the next step without internal terms.',
    'The task stays stopped until you choose.',
  ]);
  const chatControls = () => chatDecision(root).querySelector('.pm-chat__decision-controls');
  assert.deepEqual([...chatControls().querySelectorAll('.pm-chat__decision-option')].map(button => button.textContent),
    item.options.map((option, index) => `${index + 1}. ${option}`));
  assert.equal(chatControls().querySelector('short'), null, 'option labels are literal text');
  const draft = root.querySelector('.pm-chat__draft');
  draft.value = 'Keep my unfinished request';
  const option = chatControls().querySelectorAll('.pm-chat__decision-option')[1];
  queue([item]);
  assert.equal(chatControls().querySelectorAll('.pm-chat__decision-option')[1], option,
    'unchanged polling keeps the focused choice node');
  option.click();
  assert.deepEqual(sent, [{ kind: 'answer_decision', id: 'pm', request_id: sent[0].request_id,
    decision_id: 'decision-1', answer: '2. Keep the detailed message' }],
  'the answer goes to the decision queue, not through the PM pane');
  assert.ok([...chatControls().querySelectorAll('button')].every(button => button.disabled));
  assert.match(chatControls().querySelector('[role="status"]').textContent, /Sending/);
  root.querySelector('.task-decisions__option').click();
  assert.equal(sent.length, 1, 'switching surfaces cannot duplicate an in-flight answer');
  // SPEC #7007 T-014 / T-016: the queue's own wording and identifiers stay
  // off the surfaces; the refusal says what happened and the next step.
  settle(false, null, 'Config error: decision decision-1 is unavailable');
  const refusal = 'The answer was not recorded. Reload this window, then try again.';
  assert.equal(chatControls().querySelector('[role="alert"]').textContent, refusal);
  assert.equal(chatControls().querySelector('.pm-chat__decision-option').disabled, false);
  assert.ok(chatControls().querySelectorAll('.pm-chat__decision-option')[1] === option,
    'a failed answer leaves the original option available for keyboard retry');
  assert.equal(root.querySelector('.task-decisions__send-error').textContent, refusal);
  assert.doesNotMatch(root.textContent, /Config error|decision-1 is/);
  chatControls().querySelector('.pm-chat__decision-option').click();
  assert.equal(sent.length, 2, 'an explicit choice retries the failed answer');
  assert.equal(sent[1].answer, '1. Use <short> wording');
  settle(true, []);
  assert.equal(root.querySelectorAll('[data-decision-id="decision-1"]').length, 0,
    'the answered decision leaves both surfaces with the queue the result returned');
  assert.match(root.querySelector('.task-decisions__notice').textContent,
    /Answer sent\. The waiting session continues with it\./);
  assert.deepEqual(waiting.at(-1), { waiting: 0, ids: [] });
  assert.equal(draft.value, 'Keep my unfinished request', 'a choice never clears an unrelated composer draft');
});

// A free-form reply is an answer too: it is recorded against the decision
// it replies to, and the waiting count follows the queue.
test('A free-form reply answers the decision it targets and updates the waiting count', () => {
  const { root, view, queue, settle, sent, waiting } = fixture();
  queue([queueItem(), untypedItem()]);
  assert.equal(waiting.at(-1).waiting, 2);
  const draft = root.querySelector('.pm-chat__draft');
  draft.value = 'My own unfinished answer';
  let focused = false;
  draft.focus = () => { focused = true; };
  const chip = root.querySelector('.pm-chat__reply-target');
  assert.equal(chip.hidden, true, 'the composer starts without a reply target');
  assert.equal(chatDecision(root, 'untyped').querySelectorAll('.pm-chat__decision-option').length, 0,
    'a decision without options never invents them');
  view.showDecisions();
  const card = root.querySelector('.task-decisions__card[data-decision-id="decision-1"]');
  [...card.querySelectorAll('button')].find(button => button.textContent === 'Reply in chat').click();
  assert.equal(view.isChatVisible(), true);
  assert.equal(focused, true, 'the existing composer receives focus');
  assert.equal(draft.value, 'My own unfinished answer', 'opening the reply keeps the draft');
  assert.equal(sent.length, 0, 'the reply path never sends by itself');
  assert.equal(chip.hidden, false);
  assert.match(chip.textContent, /Replying to: Which recovery message should the agent use\?/);
  const submit = () => root.querySelector('.pm-chat__composer')
    .dispatchEvent(new root.ownerDocument.defaultView.Event('submit', { bubbles: true }));
  submit();
  assert.deepEqual(sent[0], { kind: 'answer_decision', id: 'pm', request_id: sent[0].request_id,
    decision_id: 'decision-1', answer: 'My own unfinished answer' });
  assert.equal(draft.value, 'My own unfinished answer', 'the reply stays in the draft until confirmed');
  assert.equal(draft.hasAttribute('readOnly'), true, 'the travelling answer is frozen');
  assert.equal(waiting.at(-1).waiting, 2, 'an unconfirmed reply does not settle the decision');
  settle(true, [untypedItem()]);
  assert.equal(chatDecision(root), null, 'the answered decision left the conversation');
  assert.equal(waiting.at(-1).waiting, 1, 'the free-form answer leaves one decision waiting');
  assert.deepEqual(waiting.at(-1).ids, ['untyped']);
  assert.equal(chip.hidden, true, 'the reply target clears with the answer');
  assert.equal(draft.value, '');
  assert.equal(draft.hasAttribute('readOnly'), false);
  [...chatDecision(root, 'untyped').querySelectorAll('button')]
    .find(button => button.textContent === 'Other: write a reply').click();
  assert.match(chip.textContent, /Replying to: Approve the release note wording\?/);
  chip.querySelector('button').click();
  assert.equal(chip.hidden, true, 'Cancel reply returns the composer to a plain message');
  draft.value = 'A new request';
  submit();
  assert.equal(sent[1].kind, 'pane_send_input', 'a plain message still travels the PM chat send');
  assert.equal(sent[1].text, 'A new request\r');
  assert.equal(waiting.at(-1).waiting, 1, 'a plain message answers nothing');
});

// "Decide later" postpones without settling: the queue keeps the decision
// waiting at its tail on both surfaces and the waiting count is unchanged.
test('Decide later moves a decision to the end of the queue without changing the waiting count', () => {
  const { root, view, queue, settle, sent, waiting } = fixture();
  const first = queueItem('decision-1'), second = queueItem('decision-2');
  queue([second, first]);
  view.showDecisions();
  const decideOrder = () => [...root.querySelectorAll('.task-decisions__card')].map(card => card.dataset.decisionId);
  const chatOrder = () => [...root.querySelectorAll('.pm-chat__conversation .pm-chat__decision')]
    .map(node => node.dataset.decisionId);
  assert.deepEqual(decideOrder(), ['decision-2', 'decision-1']);
  assert.deepEqual(chatOrder(), ['decision-2', 'decision-1']);
  const later = card => [...card.querySelectorAll('button')].find(button => button.textContent === 'Decide later');
  later(root.querySelector('.task-decisions__card')).click();
  assert.deepEqual(sent, [{ kind: 'defer_decision', id: 'pm', request_id: sent[0].request_id, decision_id: 'decision-2' }]);
  assert.deepEqual(decideOrder(), ['decision-2', 'decision-1'], 'the order is the queue\'s, so it waits for the result');
  settle(true, [first, { ...second, deferred_seq: 1 }]);
  assert.deepEqual(decideOrder(), ['decision-1', 'decision-2'], 'the next decision comes first in Decide');
  assert.deepEqual(chatOrder(), ['decision-1', 'decision-2'], 'the conversation follows the same queue');
  assert.equal(waiting.at(-1).waiting, 2, 'a deferred decision is still waiting');
  assert.equal(root.querySelector('.task-decisions__count').textContent, '2 decisions waiting');
  assert.match(root.querySelector('.task-decisions__notice').textContent, /Kept waiting and moved to the end of the queue/);
  assert.match(root.querySelector('.task-decisions__card[data-decision-id="decision-2"] .task-decisions__chip').textContent, /Deferred/);
  assert.match(chatDecision(root, 'decision-2').querySelector('.pm-chat__decision-meta').textContent, /Deferred/);
  later(chatDecision(root, 'decision-1')).click();
  assert.equal(sent[1].decision_id, 'decision-1');
  settle(true, [{ ...second, deferred_seq: 1 }, { ...first, deferred_seq: 2 }]);
  assert.deepEqual(decideOrder(), ['decision-2', 'decision-1'], 'deferring from the conversation reorders Decide too');
  assert.equal(waiting.at(-1).waiting, 2);
  root.querySelector('.task-decisions__card[data-decision-id="decision-1"] .task-decisions__option').click();
  settle(true, [{ ...second, deferred_seq: 1 }]);
  assert.equal(waiting.at(-1).waiting, 1, 'a deferred decision can still be answered');
  assert.deepEqual(waiting.at(-1).ids, ['decision-2']);
  assert.equal(root.querySelector('.task-decisions__count').textContent, '1 decision waiting');
  later(root.querySelector('.task-decisions__card[data-decision-id="decision-2"]')).click();
  settle(true, [{ ...second, deferred_seq: 3 }]);
  assert.match(root.querySelector('.task-decisions__notice').textContent, /No other decision is waiting/);
  assert.equal(waiting.at(-1).waiting, 1);
});

test('Decision messages follow queue updates and a PM rebind while native messages keep their order', () => {
  const { root, model, queue } = fixture();
  queue([queueItem()]);
  const message = chatDecision(root);
  assert.ok(message, 'the decision is part of the conversation');
  model.applyPmWindowReceiveEvent(conversation([{ id: 'a1', role: 'assistant', text: 'Native PM message' },
    { id: 'u1', role: 'user', text: 'Native user message' }]));
  assert.equal(chatDecision(root), message, 'native conversation updates keep the decision message attached');
  assert.deepEqual([...root.querySelectorAll('.pm-chat__conversation > *')]
    .map(node => node.dataset.messageId || node.dataset.decisionId), ['a1', 'u1', 'decision-1']);
  queue([queueItem('decision-1', { options: ['Use the shorter message', 'Keep the detailed message', 'Ask the reviewer'] })]);
  assert.equal(chatDecision(root).querySelectorAll('.pm-chat__decision-option').length, 3);
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(root.querySelector('.pm-chat__conversation [data-decision-id]'), null,
    'a rebind shows nothing until the new session receives the queue');
  queue([queueItem()]);
  assert.equal(chatDecision(root).querySelectorAll('.pm-chat__decision-option').length, 2,
    'the queue does not belong to a PM session: the same decision is waiting for the new one');
  assert.equal(root.querySelectorAll('.pm-chat__bubble[data-message-id]').length, 0);
});

test('Decision message controls use Operator layout tokens and wrap long option buttons', async () => {
  const css = await readFile(new URL('../styles/components.css', import.meta.url), 'utf8');
  const rule = name => css.match(new RegExp(`\\.${name}\\s*\\{([^}]*)\\}`))?.[1] || '';
  assert.match(rule('pm-chat__decision-controls'), /gap:\s*var\(--space-/);
  assert.match(rule('pm-chat__decision-options'), /flex-wrap:\s*wrap/);
  assert.match(rule('pm-chat__decision-option'), /white-space:\s*normal/);
  assert.match(rule('pm-chat__decision-option'), /overflow-wrap:\s*anywhere/);
  for (const name of ['pm-chat__decision-meta', 'pm-chat__reply-target', 'pm-chat__decision-controls', 'pm-chat__decision-options', 'pm-chat__decision-option']) {
    assert.ok(rule(name), `${name} is styled`);
    assert.doesNotMatch(rule(name), /#[0-9a-f]{3,8}\b|rgba?\(|position:\s*(fixed|absolute)/i, name);
  }
});

test('Decide lists the gwtd decision queue and answers through it', () => {
  const { root, view, update, queue, settle, sent, waiting } = fixture({ tasksDefault: true });
  const agent = queueItem('agent-1', { issue: 7742, kind: 'product', owner: null, source_report_id: null });
  update(null, null, undefined,
    { waiting_count: 2, items: [queueItem(), agent] });
  view.showDecisions();
  const decide = root.querySelector('.task-decisions');
  assert.ok(decide, 'a Decide surface exists');
  assert.equal(root.querySelector('.pm-chat__tasks').hidden, true);
  const cards = root.querySelectorAll('.task-decisions__card');
  assert.equal(cards.length, 2, 'only queue items are decisions');
  assert.match(decide.textContent, /2 decisions waiting/);
  assert.match(cards[1].querySelector('.task-decisions__meta').textContent, /Issue #7742/,
    'an agent-registered decision names its issue');
  update();
  assert.equal(root.querySelectorAll('.task-decisions__card').length, 2,
    'a snapshot without a readable queue keeps the last applied one');
  const options = [...cards[0].querySelectorAll('.task-decisions__option')];
  assert.equal(options.length, 2);
  options[1].click();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, 'answer_decision');
  assert.equal(sent[0].answer, '2. Keep the detailed message');
  options[0].click();
  assert.equal(sent.length, 1, 'no second answer is sent while the first is in flight');
  settle(true, [agent]);
  assert.deepEqual([...root.querySelectorAll('.task-decisions__card')].map(card => card.dataset.decisionId), ['agent-1'],
    'a confirmed answer leaves the queue and cannot be answered again');
  // Issue #7742 AC-4: the count is the queue's own value, never a recount.
  queue([agent], null, 5);
  assert.equal(root.querySelector('.task-decisions__count').textContent, '5 decisions waiting');
  assert.equal(waiting.at(-1).waiting, 5);
});

test('Decide keeps a decision actionable and shows the error when the answer is refused', () => {
  const { root, view, queue, settle, sent } = fixture({ tasksDefault: true });
  queue([queueItem()]);
  view.showDecisions();
  root.querySelector('.task-decisions__option').click();
  assert.equal(sent.length, 1);
  settle(false, null, 'The decision queue is unreadable.');
  const card = root.querySelector('.task-decisions__card');
  assert.match(card.textContent, /The answer was not recorded\. Reload this window, then try again\./);
  const options = card.querySelectorAll('.task-decisions__option');
  assert.equal(options.length, 2, 'the decision stays actionable after a refused answer');
  assert.equal(options[0].disabled, false);
});

test('Decide offers the chat reply path for a decision without options', () => {
  const { root, view, queue, sent } = fixture({ tasksDefault: true });
  queue([untypedItem('plain-decision')]);
  view.showDecisions();
  const card = root.querySelector('.task-decisions__card');
  assert.ok(card, 'a decision without options is still listed');
  assert.equal(card.querySelectorAll('.task-decisions__option').length, 0,
    'no options are invented');
  const reply = [...card.querySelectorAll('button')].find(button => button.textContent === 'Reply in chat');
  assert.ok(reply);
  reply.click();
  assert.equal(sent.length, 0, 'the reply path never sends by itself');
  assert.equal(root.querySelector('.pm-chat__chat').hidden, false, 'the chat view opens for the reply');
});

test('Home Review decisions opens the Decide surface', async () => {
  const { root, queue } = fixture({ tasksDefault: true });
  queue([queueItem()], { request_tasks: taskOverview([]) });
  // Home renders through the store's frame batching; wait for the frame to
  // land instead of assuming a synchronous render.
  let review = null;
  for (let attempt = 0; attempt < 80 && !review; attempt++) {
    review = [...root.querySelectorAll('.task-home button')]
      .find(button => /Review 1 decision/.test(button.textContent));
    if (!review) await new Promise(resolve => setTimeout(resolve, 25));
  }
  assert.ok(review, 'Home offers Review decisions while a decision waits');
  review.click();
  assert.equal(root.querySelector('.task-decisions').parentElement.hidden, false);
  assert.equal(root.querySelector('.task-home').parentElement.hidden, true);
});

// SPEC #5016 AC-HS1 / AC-HS2, Issue #7742 AC-4: Home, Decide and the shared
// attention model (header and status bar) read the queue's one waiting count.
test('Home, Decide and the published attention read one waiting-decision count after an answer', async () => {
  const { root, model, view, waiting, queue, settle } = fixture({ tasksDefault: true });
  queue([queueItem('decision-2'), queueItem('decision-1')], { request_tasks: taskOverview([]) });
  assert.deepEqual(waiting.at(-1), { waiting: 2, ids: ['decision-2', 'decision-1'] });
  view.showDecisions();
  root.querySelector('.task-decisions__option').click();
  settle(true, [queueItem('decision-1')]);
  const home = () => root.querySelector('.task-home')?.textContent ?? '';
  for (let attempt = 0; attempt < 80 && !/1 decision needs/.test(home()); attempt++) {
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  assert.match(home(), /1 decision needs your attention/, 'Home does not count the answered decision');
  assert.equal(root.querySelector('.task-decisions__count').textContent, '1 decision waiting');
  assert.deepEqual(waiting.at(-1), { waiting: 1, ids: ['decision-1'] });
  const published = waiting.length;
  view.update(model.readPmWindowState().windows.pm);
  assert.equal(waiting.length, published, 'an unchanged waiting set is not republished');
});

// SPEC #5016 HSV: unresolved reviews observed by the PM current facts are
// published once per change; an absent observation is unknown, not zero.
test('PM current review attention is published from the facts the PM window received', () => {
  const { reviews, update } = fixture({ tasksDefault: true });
  update(null, { facts: { source: 'daemon', active_windows: [] } });
  assert.equal(reviews.at(-1), null, 'facts without the observation publish unknown');
  const items = [{ pr_number: 71, issue_numbers: [5016], reason: 'Changes requested' }];
  update(null, { facts: { source: 'daemon', active_windows: [], review_attention: items } });
  assert.deepEqual(reviews.at(-1), items);
  const published = reviews.length;
  update(null, { facts: { source: 'daemon', active_windows: [], review_attention: items } });
  assert.equal(reviews.length, published, 'an unchanged observation is not republished');
  update(null, { facts: { source: 'daemon', active_windows: [], review_attention: [] } });
  assert.deepEqual(reviews.at(-1), [], 'an observed empty list clears the count');
});

// --- SPEC #7007 T-012/T-013: Progress and Log views in the PM pane ---

async function waitForPm(find, label) {
  for (let attempt = 0; attempt < 80; attempt++) {
    const found = find();
    if (found) return found;
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  assert.fail(`timed out waiting for ${label}`);
}

test('Progress view lists request tasks from the snapshot with snapshot totals', async () => {
  const { root, view, update } = fixture();
  update(null, { request_tasks: { state: 'ready', revision: 4, total: 57, pending_intake: 3,
    tasks: [trackedTask('one', { status: 'in_progress', assignee: 'Maya' })] } });
  view.showProgress();
  const card = await waitForPm(() => root.querySelector('.task-card'), 'a Progress task card');
  assert.match(card.textContent, /Task one/);
  assert.match(card.textContent, /Maya/);
  const progress = root.querySelector('.task-progress');
  assert.equal(progress.parentElement.hidden, false, 'the Progress surface is visible');
  assert.match(progress.textContent, /57 themes/);
  const progressButton = [...root.querySelectorAll('.pm-chat__toolbar button')]
    .find(button => button.textContent === 'Progress');
  assert.ok(progressButton, 'the toolbar carries a Progress view button');
  assert.equal(progressButton.getAttribute('aria-pressed'), 'true');
  view.dispose();
});

test('Home View progress opens the Progress surface', async () => {
  const { root, view, update } = fixture({ tasksDefault: true });
  update(null, { request_tasks: taskOverview([trackedTask('one', { status: 'in_progress' })]) });
  const button = await waitForPm(() => [...root.querySelectorAll('.task-home button')]
    .find(node => node.textContent === 'View progress →'), 'the Home View progress action');
  button.click();
  assert.equal(root.querySelector('.task-progress').parentElement.hidden, false);
  assert.equal(root.querySelector('.task-home').parentElement.hidden, true);
  view.dispose();
});

test('Progress View theme details switches to the Tasks view and requests the detail', async () => {
  const { root, view, update, sent } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one', { status: 'in_progress' })]) });
  view.showProgress();
  const details = await waitForPm(() => [...root.querySelectorAll('.task-card button')]
    .find(node => node.textContent === 'View theme details'), 'the Progress detail action');
  details.click();
  assert.equal(root.querySelector('.task-progress').parentElement.hidden, true);
  assert.equal(sent.filter(request => request.kind === 'load_pm_request_task').length, 1,
    'the detail read travels the existing task detail path');
  view.dispose();
});

// Issue #7650 (SPEC #7007 T-032): the structured Logs window is the only log
// surface. The PM view no longer re-renders the notification history as a
// Log tab; PM execution output stays on the terminal (Execution log).
test('PM view carries no Log tab that re-renders notification history', () => {
  const { document } = parseHTML('<html><body><div id="host"></div></body></html>');
  const root = document.getElementById('host');
  const view = createPmChat({ document, root, sessionId: 'session', onLogVisibility: () => {} });
  const labels = [...root.querySelectorAll('.pm-chat__toolbar button')].map(button => button.textContent);
  assert.equal(labels.includes('Log'), false, 'no Log tab beside Execution log');
  assert.ok(labels.includes('Execution log'), 'PM execution output stays on the terminal view');
  assert.equal(root.querySelector('.task-log'), null);
  assert.equal(typeof view.showTaskLog, 'undefined');
  assert.equal(typeof view.receiveLog, 'undefined');
  view.dispose();
});

// Issue #7644: a theme recorded from the conversation opens the message it
// came from, also when the conversation arrives after the request.
test('Chat opens the message a theme came from, or says it is gone', () => {
  const { root, model, view } = fixture();
  view.showMessage('original');
  assert.equal(view.isChatVisible(), true);
  const navigation = [];
  const bubble = () => root.querySelector('[data-message-id="original"]');
  // linkedom has no scrollIntoView; a browser element does.
  const proto = Object.getPrototypeOf(Object.getPrototypeOf(root));
  const hadScroll = Object.hasOwn(proto, 'scrollIntoView');
  proto.scrollIntoView = function () { navigation.push(`arrived:${this.dataset.messageId}`); };
  try {
    model.applyPmWindowReceiveEvent(conversation([
      { id: 'original', role: 'user', text: 'Add search to the log screen', source_key: 'source' },
    ]));
  } finally {
    if (!hadScroll) delete proto.scrollIntoView;
  }
  assert.ok(bubble(), 'the conversation rendered the target');
  assert.deepEqual(navigation.splice(0), ['arrived:original']);
  view.showReports();
  bubble().scrollIntoView = () => navigation.push('scroll');
  bubble().focus = () => navigation.push('focus');
  view.showMessage('original');
  assert.deepEqual(navigation, ['scroll', 'focus']);
  const notice = root.querySelector('[data-pm-message-target-notice]');
  assert.equal(notice.hidden, true);

  view.showMessage('gone');
  assert.equal(notice.hidden, false);
  assert.match(notice.textContent, /no longer in the conversation/);
  view.dispose();
});


test('Task completion requires fresh evidence and matching revision metadata', () => {
  const { model, update } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one')]) });
  const read = model.requestPmTaskDetail('pm', 'one');
  model.applyPmWindowReceiveEvent(detailReply(read, { detail: { ...selectedDetail(),
    condition_revision: 2, review_generation: 3, review_required: false } }));
  assert.equal(typeof model.requestPmTaskComplete, 'function');
  assert.equal(model.requestPmTaskComplete('pm', 'reason', ''), null);
  const request = model.requestPmTaskComplete('pm', 'reason', 'proof');
  assert.equal(request.kind, 'complete_pm_request_task');
  assert.equal(request.request.condition_revision, 2);
  assert.equal(request.request.review_generation, 3);
  assert.deepEqual(request.request.evidence, ['proof']);
});

test('Task correction sends a complete bounded draft through its selected key', () => {
  const { model, update } = fixture();
  update(null, { request_tasks: taskOverview([trackedTask('one')]) });
  const read = model.requestPmTaskDetail('pm', 'one');
  const editable = { id: '', title: 'Original', purpose: 'Purpose', completion_conditions: ['Outcome'],
    issue_numbers: [3431], goal_ids: [], assignee: null };
  model.applyPmWindowReceiveEvent(detailReply(read, { detail: { ...selectedDetail(), editable_draft: editable } }));
  assert.equal(typeof model.requestPmTaskUpdate, 'function');
  const request = model.requestPmTaskUpdate('pm', 'Correct title', { ...editable, title: 'Corrected', issue_numbers: [1] });
  assert.equal(request.kind, 'update_pm_request_task');
  assert.equal(request.task_key, 'one');
  assert.equal(request.request.task.id, '');
  assert.deepEqual(request.request.task.issue_numbers, [3431]);
  assert.equal(request.request.expected_revision, 4);
});

test('#8715 retained empty queues and absent task lists keep their last successful update', async () => {
  const { root, model, update, queue } = fixture();
  const state = () => model.readPmWindowState().windows.pm;
  update();
  await waitForPm(() => root.querySelector('.task-decisions__empty'), 'unknown queue');
  assert.doesNotMatch(root.querySelector('.task-decisions').textContent, /No decisions waiting/);
  assert.doesNotMatch(root.textContent, /0 working · 0 waiting/);
  queue([]);
  await waitForPm(() => root.querySelector('.task-home')?.textContent.includes('No decisions waiting'), 'queue independent of tasks');
  assert.match(root.querySelector('.task-home').textContent, /Theme counts unavailable/);
  const empty = { request_tasks: { state: 'absent' } };
  queue([], empty);
  const confirmed = state();
  await waitForPm(() => root.querySelector('.task-decisions').textContent.includes('No decisions waiting'), 'empty queue');
  update('Offline');
  for (const selector of ['.task-home', '.task-decisions', '.task-progress', '.pm-chat__tasks']) {
    await waitForPm(() => root.querySelector(selector)?.textContent.includes('Last updated'), selector);
  }
  assert.ok(confirmed.tasksUpdatedAt && confirmed.decisionsUpdatedAt);
  assert.equal(state().tasksUpdatedAt, confirmed.tasksUpdatedAt);
  assert.equal(state().decisionsUpdatedAt, confirmed.decisionsUpdatedAt);
  queue([], empty);
  await waitForPm(() => !root.querySelector('.task-decisions').textContent.includes('Last updated'), 'fresh queue');
});

test('PM status omits unobserved activity', () => {
  const { root, update } = fixture();
  update(null, { status: null, facts: {
    source: 'daemon', active_windows: [{ issue_number: 42 }], update_known: true,
    release_observed_at: '2026-12-01T12:00:00Z' } });
  const facts = root.querySelector('[aria-label="Live facts"]').textContent;
  assert.match(facts, /#42.*Release: No active PR.*Pending update: None/);
  assert.doesNotMatch(facts, /Unknown|Last activity/);
});

test('#8354 Project chat accepts typed Markdown only from the PM', () => {
  const { root, model, view } = fixture();
  view.showChat();
  const text_tree = [{ type: 'paragraph', children: [{ type: 'code', text: 'test' }] }];
  model.applyPmWindowReceiveEvent(conversation([
    { id: 'u', role: 'user', text: '`test`', text_tree },
    { id: 'p', role: 'assistant', text: '`test`', text_tree },
  ]));
  assert.equal(root.querySelector('.pm-chat__bubble--assistant code')?.textContent, 'test');
  assert.equal(root.querySelector('.pm-chat__bubble--user code'), null);
});
