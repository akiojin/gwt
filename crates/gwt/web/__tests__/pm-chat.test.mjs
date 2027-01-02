import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { parseHTML } from 'linkedom';
import { createPmWindowModel, decisionMessageLines } from '../pm-chat.js';

const report = (id = 'one') => ({ id, kind: 'progress', created_at: '2026-10-11T00:00:00Z',
  body: '# Update\n\n**Ready** and `code`\n\n- checked\n\n```sh\ncargo test\n```' });

function fixture() {
  const model = createPmWindowModel();
  model.bindPmWindowState('pm', 'session');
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
  const queue = items => update(null, null, undefined, { waiting_count: items.length, items });
  // Settle a decision request the way gwtd answers it.
  const settle = (request, ok, items, error = null) => model.applyPmWindowReceiveEvent({
    kind: 'decision_result', id: 'pm', request_id: request.request_id, ok, error,
    decisions: items ? { waiting_count: items.length, items } : null });
  return { model, update, queue, settle, pm: () => model.readPmWindowState().windows.pm };
}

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
    assert.match(retained.requestTasksError, /read again by itself/);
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

test('A current-card failure keeps the last explanation but never hides new decisions (#6950)', () => {
  const { model, update } = fixture();
  const confirmed = { status: { items: [{ kind: 'waiting', text: 'Watching CI', started_at: '2026-10-13T09:00:00Z' }], next_trigger: 'CI result' }, request_tasks: taskOverview() };
  update(null, confirmed);
  const before = model.readPmWindowState().windows.pm.current;
  update(null, { request_tasks: taskOverview() }, 'PM current status could not be loaded', { waiting_count: 2, items: [] });
  const state = model.readPmWindowState().windows.pm;
  assert.equal(state.decisions.waiting_count, 2, 'the decision queue still applies');
  assert.equal(state.current, before, 'the last confirmed explanation is kept');
  assert.equal(state.error, 'PM current status could not be loaded');
});

test('Task read errors preserve confirmed data in the shared immutable model and recover explicitly', () => {
  const { model, update, pm } = fixture();
  update();
  assert.match(pm().requestTasksError, /unavailable/i);
  update(null, { request_tasks: { ...taskOverview([trackedTask('known')], 7), total: 83 } });
  const before = model.readPmWindowState().windows.pm.requestTasks;
  assert.equal(before?.state, 'ready');
  assert.ok(Object.isFrozen(before));
  update();
  assert.equal(model.readPmWindowState().windows.pm.requestTasks, before);
  assert.match(pm().requestTasksError, /unavailable/i);
  update(null, { request_tasks: { state: 'error', message: "Request tasks could not be read. Restore this project's saved task store and try again." } });
  assert.equal(model.readPmWindowState().windows.pm.requestTasks, before);
  assert.match(pm().requestTasksError, /Requests could not be read.*saved request store/s);
  update('Unreadable reports', { request_tasks: taskOverview([trackedTask('fresh')]) });
  assert.equal(model.readPmWindowState().windows.pm.requestTasks.tasks[0].key, 'fresh',
    'Reports failure cannot hide independently confirmed Task data');
  update(null, { request_tasks: { state: 'absent' } });
  assert.equal(pm().requestTasks.state, 'absent');
  assert.equal(pm().requestTasksError, null);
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
  const { model, update } = fixture();
  update(null, { status: null, facts: {} });
  const previous = model.readPmWindowState().windows.pm;
  model.applyPmWindowReceiveEvent({ kind: 'pm_reports', id: 'pm', session_id: 'stale' });
  model.applyPmWindowReceiveEvent({ kind: 'pm_reports', id: 'pm', session_id: 'session' });
  assert.ok(model.readPmWindowState().windows.pm === previous);
  model.applyPmWindowReceiveEvent({ kind: 'pm_conversation', id: 'pm', session_id: 'session',
    snapshot: { availability: 'ready', messages: [{ id: 'm', role: 'assistant', text: 'Native transcript' }] } });
  assert.equal(model.readPmWindowState().windows.pm.current, previous.current);
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(model.readPmWindowState().windows.pm.current, null);
  model.removePmWindowState('pm');
  assert.equal(model.readPmWindowState().windows.pm, undefined);
});

// Exercise the real token/XHR path: the uploader override bypasses both.
let clipboardFixtureId = 0;
async function clipboardFixture(windowId, run) {
  let source = await readFile(new URL('../terminal-attachments.js', import.meta.url), 'utf8');
  source = source.replace('"./attachment-upload.js"', JSON.stringify(new URL(`../attachment-upload.js?fixture=${++clipboardFixtureId}`, import.meta.url).href));
  for (const name of ['terminal-copy-shortcut', 'terminal-context-menu', 'ui-state-store', 'react/islands', 'say']) {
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
    await run({ paste, sent, pane, tokenRequests: () => tokenRequests });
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
  await clipboardFixture('pm', async ({ paste, sent, pane }) => {
    await paste();
    assert.match(pane.querySelector('.attachment-progress').textContent, /Could not upload pasted image.*token connection interrupted/);
    assert.equal(sent[0].kind, 'attachment_upload_failed');
    assert.equal(sent[0].id, 'pm');
    assert.match(sent[0].message, /token connection interrupted/);
    assert.match(sent[0].operation_id, /^attachment-/);
  });
});

test('a terminal on its task\'s screen owns browser and native file drops and their progress', async () => {
  let source = await readFile(new URL('../terminal-attachments.js', import.meta.url), 'utf8');
  source = source.replace('"./attachment-upload.js"', JSON.stringify(new URL('../attachment-upload.js', import.meta.url).href));
  for (const name of ['terminal-copy-shortcut', 'terminal-context-menu', 'ui-state-store', 'react/islands', 'say']) {
    source = source.replace(`"/${name}.js"`, JSON.stringify(new URL(`../${name}.js`, import.meta.url).href));
  }
  const { createTerminalAttachments } = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
  const { document, window } = parseHTML('<html><body><section hidden><div class="workspace-window" data-id="agent"></div></section><div class="task-talk__terminal"><header>Agent</header><div class="terminal-root" data-window-id="agent"></div></div></body></html>');
  const previous = { window: globalThis.window, document: globalThis.document };
  globalThis.window = window;
  globalThis.document = document;
  const sent = [], alerts = [];
  window.alert = message => alerts.push(message);
  window.__gwtAttachmentUploader = async () => ({ upload_id: 'tile-upload' });
  try {
    const cached = document.querySelector('.workspace-window');
    const tile = document.querySelector('.task-talk__terminal');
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

// pm-conversation-home FR-054 (AC-055).
test('a conversation keeps what is dropped on it, and a terminal shown in one stays the terminal\'s', async () => {
  await attachmentLifecycleFixture(async ({ flush, sent, uploads, notices }) => {
    const { document, window } = globalThis;
    const chat = document.createElement('section');
    chat.setAttribute('data-takes-files', '');
    chat.innerHTML = '<p>Said before</p><div class="task-talk__terminal"><div class="terminal-root" data-window-id="agent"></div><footer></footer></div>';
    // The page keeps both in the window that draws the project's tasks.
    const page = document.createElement('div');
    page.className = 'workspace-window';
    page.dataset.id = 'issues';
    page.appendChild(chat);
    document.body.appendChild(page);
    const drop = (node, kind) => {
      const event = new window.Event(kind, { bubbles: true, cancelable: true });
      event.dataTransfer = { types: ['Files'], files: [{ name: 'input.txt', size: 4 }], dropEffect: 'copy' };
      node.dispatchEvent(event);
      return event;
    };
    let reached = 0;
    chat.addEventListener('drop', () => { reached += 1; });
    assert.equal(drop(chat.querySelector('p'), 'dragover').dataTransfer.dropEffect, 'copy');
    assert.equal(drop(chat.querySelector('p'), 'drop').defaultPrevented, false, 'the conversation takes it itself');
    assert.deepEqual([reached, uploads, sent, notices], [1, [], [], []]);
    drop(chat.querySelector('footer'), 'drop');
    await flush();
    assert.deepEqual(uploads, ['input.txt'], 'the terminal beside the words takes its own');
    drop(document.body, 'drop');
    assert.match(notices.at(-1).message, /on a conversation, or on the terminal/);
  });
});

async function attachmentLifecycleFixture(run) {
  let source = await readFile(new URL('../terminal-attachments.js', import.meta.url), 'utf8');
  source = source.replace('"./attachment-upload.js"', JSON.stringify(new URL('../attachment-upload.js', import.meta.url).href));
  for (const name of ['terminal-copy-shortcut', 'terminal-context-menu', 'ui-state-store', 'react/islands', 'say']) {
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
    root.dispatchEvent(new window.Event('contextmenu', { bubbles: true, cancelable: true }));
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

test("the button above a terminal pastes what its own menu would, and only while the terminal is there", async () => {
  await attachmentLifecycleFixture(async ({ bridge, root }) => {
    const pasted = [], terminal = { hasSelection: () => false, focus() {}, paste: text => pasted.push(text) };
    let text = 'cargo test';
    Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { clipboard: { read: async () => [], readText: async () => text } } });
    assert.equal(await bridge.pasteIntoTerminal('agent'), false);
    const cleanup = bridge.installTerminalContextMenuHandlers('agent', root, terminal);
    assert.equal(await bridge.pasteIntoTerminal('agent'), true);
    text = '';
    assert.equal(await bridge.pasteIntoTerminal('agent'), false, 'an empty clipboard says so');
    cleanup();
    text = 'late';
    assert.equal(await bridge.pasteIntoTerminal('agent'), false);
    assert.deepEqual(pasted, ['cargo test']);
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

test('PM conversation keeps typed text, and only its own session replaces it', () => {
  const { model, pm } = fixture();
  assert.deepEqual(model.requestPmConversation('pm'), { kind: 'load_pm_conversation', id: 'pm' });
  assert.equal(model.requestPmConversation('missing'), null);
  model.applyPmWindowReceiveEvent(conversation([], { availability: 'waiting', detail: 'Waiting for the PM session.' }));
  assert.equal(pm().conversation.detail, 'Waiting for the PM session.');
  const text_tree = [{ type: 'paragraph', children: [{ type: 'code', text: 'test' }] }];
  const messages = [
    { id: 'u', role: 'user', text: '`test`', text_tree, source_key: 'source' },
    // SPEC #5016 AC-019: HTML from an older host is not committed.
    { id: 'a', role: 'assistant', text: '# Plan', text_html: '<h1>Plan</h1>', source_key: 'source' },
    { id: 'p', role: 'assistant', text: '`test`', text_tree },
  ];
  model.applyPmWindowReceiveEvent(conversation(messages));
  assert.deepEqual(pm().conversation.messages, [
    { id: 'u', role: 'user', sourceKey: 'source', content: { type: 'text', body: '`test`' } },
    { id: 'a', role: 'assistant', sourceKey: null, content: { type: 'markdown', body: '# Plan' } },
    { id: 'p', role: 'assistant', sourceKey: null, content: { type: 'markdown_tree', nodes: text_tree, body: '`test`' } },
  ]);
  const before = pm();
  model.applyPmWindowReceiveEvent({ ...conversation([]), session_id: 'stale' });
  model.applyPmWindowReceiveEvent({ ...conversation([]), id: 'other' });
  assert.equal(pm(), before);
  assert.equal(model.readPmWindowState().windows.other, undefined);
  model.applyPmWindowReceiveEvent(conversation(messages));
  assert.equal(pm(), before, 'an identical snapshot publishes nothing');
  model.bindPmWindowState('pm', 'replacement');
  assert.equal(pm().conversation, null);
});

test('a PM pane send settles only by its own request, window and Session', () => {
  const { model, pm } = fixture();
  const reply = (request_id, extra = {}) => model.applyPmWindowReceiveEvent({
    kind: 'pane_send_result', request_id, window_id: 'pm', ok: true, error: null, ...extra });
  assert.equal(model.requestPmChatSend('pm', '   '), null, 'whitespace is not a message');
  const first = model.requestPmChatSend('pm', 'Ship #3431?\nThen report.');
  assert.deepEqual(first, { kind: 'pane_send_input', session_id: 'session',
    text: 'Ship #3431?\nThen report.\r', request_id: first.request_id });
  assert.equal(model.requestPmChatSend('pm', 'Twice'), null, 'one send is in flight');
  reply(undefined);
  reply(first.request_id + 1);
  reply(first.request_id, { window_id: 'other' });
  assert.equal(pm().chatSend.status, 'pending', 'unrelated results settle nothing');
  reply(first.request_id, { ok: false, error: 'no live runtime for remote pane' });
  assert.equal(pm().chatSend.status, 'failed');
  assert.equal(pm().chatSend.error, 'no live runtime for remote pane');
  const expired = model.requestPmChatSend('pm', 'Again');
  model.expirePmChatSend('pm');
  assert.match(pm().chatSend.error, /not confirmed/i);
  model.markPmChatSendUnavailable('pm');
  assert.match(pm().chatSend.error, /not confirmed/i, 'only a pending send can fail');
  const retry = model.requestPmChatSend('pm', 'Again');
  reply(expired.request_id);
  assert.equal(pm().chatSend.status, 'pending', 'an expired attempt cannot settle its retry');
  reply(retry.request_id);
  assert.equal(pm().chatSend.status, 'sent');
  const old = model.requestPmChatSend('pm', 'Old session');
  model.bindPmWindowState('pm', 'replacement');
  const rebound = model.requestPmChatSend('pm', 'New session');
  assert.equal(rebound.session_id, 'replacement');
  reply(old.request_id);
  assert.equal(pm().chatSend.status, 'pending', 'a former Session result cannot settle a new send');
  reply(rebound.request_id, { window_id: null, ok: false, error: 'no pane bound to this project session' });
  assert.equal(pm().chatSend.status, 'failed', 'a session refusal reaches its own send');
});

// Issue #7742: an answer or a deferral is a request to the gwtd decision
// queue, and the queue its result carries is the one that applies.
test('a decision request goes to the queue once and settles with the queue it returns', () => {
  const { model, queue, settle, pm } = fixture();
  const first = { id: 'decision-1', question: 'Which message?' }, second = { id: 'decision-2', question: 'Which colour?' };
  queue([first, second]);
  assert.equal(model.requestPmDecisionAnswer('pm', 'decision-1', '  '), null);
  const answer = model.requestPmDecisionAnswer('pm', 'decision-1', ' 2. Keep it ');
  assert.deepEqual(answer, { kind: 'answer_decision', id: 'pm', request_id: answer.request_id,
    decision_id: 'decision-1', answer: '2. Keep it' });
  assert.equal(model.requestPmDecisionDefer('pm', 'decision-2'), null, 'one request is in flight');
  settle({ request_id: answer.request_id + 1 }, true, []);
  assert.equal(pm().decisionRequest.status, 'pending');
  settle(answer, false, [second], 'decision decision-1 is no longer open (answered)');
  assert.equal(pm().decisionRequest.status, 'failed');
  assert.deepEqual(pm().decisions, { waiting_count: 1, items: [second] }, 'a refusal carries the current queue too');
  const defer = model.requestPmDecisionDefer('pm', 'decision-2');
  assert.deepEqual(defer, { kind: 'defer_decision', id: 'pm', request_id: defer.request_id, decision_id: 'decision-2' });
  model.expirePmDecision('pm');
  assert.equal(pm().decisionRequest.unconfirmed, true);
  settle(defer, true, []);
  assert.equal(pm().decisions.waiting_count, 1, 'a late result cannot confirm an expired request');
  const retry = model.requestPmDecisionDefer('pm', 'decision-2');
  settle(retry, true, [{ ...second, deferred_seq: 1 }]);
  assert.equal(pm().decisionRequest.status, 'ok');
  assert.equal(pm().decisions.items[0].deferred_seq, 1);
});

test('#8715 a failed read keeps the time of the last successful one', () => {
  const { update, queue, pm } = fixture();
  update();
  assert.equal(pm().decisions, null, 'an unread queue is unknown, not empty');
  update(null, { request_tasks: { state: 'absent' } }, undefined, { waiting_count: 0, items: [] });
  const confirmed = pm();
  assert.ok(confirmed.tasksUpdatedAt && confirmed.decisionsUpdatedAt);
  update('Offline');
  assert.equal(pm().tasksUpdatedAt, confirmed.tasksUpdatedAt);
  assert.equal(pm().decisionsUpdatedAt, confirmed.decisionsUpdatedAt);
  assert.equal(pm().decisionsStale, true);
  queue([]);
  assert.equal(pm().decisionsStale, false);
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


test('a rule that would change is told with the one it takes the place of', () => {
  const card = rule => ({ question: 'Change this rule? Go ahead: Merge fixes', rule: { rule }, changed: { changes: [{ rows: [
    { label: 'Rule', before: 'Ask first: Merge anything', after: 'Go ahead: Merge fixes' },
    { label: 'Holds for', after: 'This project' }, { label: 'You said', after: 'x' }] }] } });
  assert.deepEqual(decisionMessageLines(card({ kind: 'go_ahead' })),
    ['Change this rule? Go ahead: Merge fixes', 'In place of: Ask first: Merge anything', 'Holds for: This project']);
  assert.equal(decisionMessageLines(card(null)).length, 2, 'the question names the one that ends');
});
