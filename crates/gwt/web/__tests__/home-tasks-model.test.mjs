import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHomeTasksModel } from '../home-tasks-model.js';

function openTaskProject() {
  const connections = [];
  class Socket {
    static OPEN = 1;
    constructor(url) { this.url = url; this.readyState = 0; this.handlers = {}; this.sent = []; connections.push(this); }
    addEventListener(kind, callback) { this.handlers[kind] = callback; }
    send(value) { this.sent.push(JSON.parse(value)); }
    close() { this.readyState = 3; }
    open() { this.readyState = 1; this.handlers.open(); }
    receive(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const tasks = createHomeTasksModel({ window: { WebSocket: Socket, location: { href: 'http://localhost/' } } });
  tasks.open('0123456789abcdef');
  const socket = connections[0];
  assert.match(socket.url, /repo_hash=0123456789abcdef/);
  socket.open();
  socket.receive({ kind: 'workspace_state', workspace: { tabs: [{ project_key: '0123456789abcdef', workspace: { windows: [{ id: 'pm', session_id: 'session', is_pm: true }] } }] } });
  const request = socket.sent.find(message => message.kind === 'load_pm_reports');
  assert.equal(request.id, 'pm');
  socket.receive({ kind: 'pm_reports', id: 'pm', session_id: 'session', request_id: request.request_id,
    version: { epoch: 'one', revision: 1 }, snapshot: true, reports: [],
    current: { request_tasks: { state: 'ready', revision: 1, total: 1, tasks: [{ key: 'one', title: 'Task' }] } } });
  return { tasks, socket };
}

test('project connection binds the PM before requesting a task snapshot', () => {
  const { tasks } = openTaskProject();
  assert.equal(tasks.read().window.requestTasks.tasks[0].title, 'Task');
  tasks.dispose();
});

test('a duplicate mutation receipt cannot supersede the pending task snapshot', () => {
  const { tasks, socket } = openTaskProject();
  assert.ok(tasks.detail('one'));
  socket.receive({ kind: 'pm_request_task', id: 'pm', request_id: socket.sent.at(-1).request_id,
    result: { state: 'detail', key: 'one', revision: 1, detail: { status: 'pending' } } });
  assert.ok(tasks.cancel('Withdraw request'));
  const mutation = socket.sent.at(-1);
  const reply = { kind: 'pm_request_task', id: 'pm', request_id: mutation.request_id,
    result: { state: 'ready', receipt: { action: 'cancel', operation_id: mutation.request.operation_id, revision: 2 } } };
  socket.receive(reply);
  const refresh = socket.sent.at(-1);
  assert.equal(refresh.kind, 'load_pm_reports');
  socket.receive(reply);
  socket.receive({ kind: 'pm_reports', id: 'pm', session_id: 'session', request_id: refresh.request_id,
    version: { epoch: 'one', revision: 2 }, snapshot: true, reports: [],
    current: { request_tasks: { state: 'ready', revision: 2, total: 0, tasks: [] } } });
  assert.equal(tasks.read().window.requestTasks.revision, 2);
  assert.equal(socket.sent.filter(message => message.kind === 'load_pm_reports').length, 2);
  tasks.dispose();
});

test('connection loss keeps the task read fail-closed and never queues a mutation', () => {
  let socket;
  class Socket {
    static OPEN = 1;
    constructor() { socket = this; this.readyState = 0; this.handlers = {}; this.sent = []; }
    addEventListener(kind, callback) { this.handlers[kind] = callback; }
    send(value) { this.sent.push(JSON.parse(value)); }
    close() { this.readyState = 3; }
    open() { this.readyState = 1; this.handlers.open(); }
    receive(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const tasks = createHomeTasksModel({ window: { WebSocket: Socket, location: { href: 'http://localhost/' } } });
  tasks.open('0123456789abcdef'); socket.open();
  socket.receive({ kind: 'workspace_state', workspace: { tabs: [{ project_key: '0123456789abcdef', workspace: { windows: [{ id: 'pm', session_id: 'session', is_pm: true }] } }] } });
  const read = socket.sent.find(message => message.kind === 'load_pm_reports');
  socket.receive({ kind: 'pm_reports', id: 'pm', session_id: 'session', request_id: read.request_id,
    version: { epoch: 'one', revision: 1 }, snapshot: true, reports: [],
    current: { request_tasks: { state: 'ready', revision: 1, total: 1, tasks: [{ key: 'one', title: 'Task' }] } } });
  socket.readyState = 3;
  assert.equal(tasks.detail('one'), false);
  assert.equal(tasks.read().window.taskDetail.status, 'error');
  assert.equal(tasks.complete('reason', 'proof'), false);
  assert.equal(socket.sent.some(message => message.kind === 'complete_pm_request_task'), false);
});

test('a replaced project cannot apply a late reply from the previous connection', () => {
  const sockets = [];
  class Socket {
    static OPEN = 1;
    constructor() { this.readyState = 0; this.handlers = {}; this.sent = []; sockets.push(this); }
    addEventListener(kind, callback) { this.handlers[kind] = callback; }
    send(value) { this.sent.push(JSON.parse(value)); }
    close() { this.readyState = 3; }
    open() { this.readyState = 1; this.handlers.open(); }
    receive(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const tasks = createHomeTasksModel({ window: { WebSocket: Socket, location: { href: 'http://localhost/' } } });
  tasks.open('0123456789abcdef'); const old = sockets[0]; old.open();
  old.receive({ kind: 'workspace_state', workspace: { tabs: [{ project_key: '0123456789abcdef', workspace: { windows: [{ id: 'pm', session_id: 'old', is_pm: true }] } }] } });
  const request = old.sent.find(message => message.kind === 'load_pm_reports');
  tasks.open('fedcba9876543210');
  old.receive({ kind: 'pm_reports', id: 'pm', session_id: 'old', request_id: request.request_id,
    version: { epoch: 'old', revision: 1 }, snapshot: true, reports: [],
    current: { request_tasks: { state: 'ready', revision: 1, total: 1, tasks: [{ key: 'old', title: 'Wrong project' }] } } });
  assert.equal(tasks.read().projectKey, 'fedcba9876543210');
  assert.equal(tasks.read().window, null);
});

test('Tasks surface respects hidden state and project design tokens', async () => {
  const { readFile } = await import('node:fs/promises');
  const css = await readFile(new URL('../styles/components.css', import.meta.url), 'utf8');
  assert.match(css, /\.task-progress\[hidden\]\s*\{\s*display:\s*none/);
});

test('an unconfirmed detail read expires without replaying a request', () => {
  let socket, deadline;
  class Socket {
    static OPEN = 1;
    constructor() { socket = this; this.readyState = 0; this.handlers = {}; this.sent = []; }
    addEventListener(kind, callback) { this.handlers[kind] = callback; }
    send(value) { this.sent.push(JSON.parse(value)); }
    close() { this.readyState = 3; }
    open() { this.readyState = 1; this.handlers.open(); }
    receive(event) { this.handlers.message({ data: JSON.stringify(event) }); }
  }
  const tasks = createHomeTasksModel({ window: { WebSocket: Socket, location: { href: 'http://localhost/' },
    setTimeout(callback) { deadline = callback; return 1; }, clearTimeout() {} } });
  tasks.open('0123456789abcdef'); socket.open();
  socket.receive({ kind: 'workspace_state', workspace: { tabs: [{ project_key: '0123456789abcdef', workspace: { windows: [{ id: 'pm', session_id: 'session', is_pm: true }] } }] } });
  const read = socket.sent.find(message => message.kind === 'load_pm_reports');
  socket.receive({ kind: 'pm_reports', id: 'pm', session_id: 'session', request_id: read.request_id,
    version: { epoch: 'one', revision: 1 }, snapshot: true, reports: [],
    current: { request_tasks: { state: 'ready', revision: 1, total: 1, tasks: [{ key: 'one', title: 'Task' }] } } });
  assert.equal(tasks.detail('one'), true);
  assert.equal(typeof deadline, 'function');
  deadline();
  assert.equal(tasks.read().window.taskDetail.status, 'error');
  assert.equal(socket.sent.filter(message => message.kind === 'load_pm_request_task').length, 1);
});
