import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parseHTML } from 'linkedom';

test('Project readiness works on HTTP origins without randomUUID', () => {
  const crypto = globalThis.crypto;
  const descriptor = Object.getOwnPropertyDescriptor(crypto, 'randomUUID');
  try {
    Object.defineProperty(crypto, 'randomUUID', { value: undefined, configurable: true });
    const sent = [];
    const readiness = createProjectViewReadiness({ document: { visibilityState: 'visible' }, projectKey: 'http-project',
      send: event => sent.push(event), scheduleFrame: callback => callback() });
    readiness.challenge({ project_key: 'http-project', generation: 1, nonce: 'host-nonce' });
    readiness.rendered();
    assert.match(sent[0].view_id, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  } finally {
    if (descriptor) Object.defineProperty(crypto, 'randomUUID', descriptor); else delete crypto.randomUUID;
  }
});
import { createProjectExecutionPolicyModel, createProjectViewReadiness, projectExecutionStatus } from '../project-execution-policy-model.js';
import { createProjectAutonomyControl } from '../project-autonomy.js';
const key = '0123456789abcdef';
const mountStatus = (host, model, options) => host.appendChild(createProjectAutonomyControl({
  document: host.ownerDocument, send() {}, execution: projectExecutionStatus(model, options) }).element);
const status = (overrides = {}) => ({ project_key: key, generation: 2, revision: 4, choice: 'continue',
  effective_state: 'running', start_reason: 'user_continue', observed_at: '2026-11-03T10:00:00Z', view_set_revision: 6, degraded: false, ...overrides });
test('policy snapshots reject foreign projects and stale generation or revision', () => {
  const policy = createProjectExecutionPolicyModel(key);
  policy.applyStatus(status());
  policy.applyStatus(status({ project_key: 'foreign', revision: 8 }));
  policy.applyStatus(status({ generation: 1, revision: 9 }));
  policy.applyStatus(status({ revision: 3 }));
  assert.equal(policy.model.read().snapshot.revision, 4);
  policy.applyStatus(status({ view_set_revision: 5, effective_state: 'selection_pending' }));
  assert.equal(policy.model.read().snapshot.view_set_revision, 6, 'a delayed view-set observation cannot undo a later actual view');
  policy.bindGeneration(2); policy.applyStatus(status({ revision: 3 }));
  assert.equal(policy.model.read().snapshot.revision, 4, 'a repeated challenge never permits an older policy revision');
  policy.connectionLost();
  assert.equal(policy.model.read().snapshot.effective_state, 'running');
  assert.equal(policy.model.read().disconnected, true);
});
test('shared projection shows missing observations as unknown and preserves saved choice', () => {
  const { document } = parseHTML('<html><body><div id="hub"></div><div id="pm"></div></body></html>');
  const policy = createProjectExecutionPolicyModel(key);
  const hub = document.getElementById('hub'), pm = document.getElementById('pm');
  mountStatus(hub, policy.model, { projectTitle: 'Alpha' });
  mountStatus(pm, policy.model, { projectTitle: 'Alpha' });
  assert.match(hub.textContent, /unknown/i);
  policy.applyStatus(status());
  assert.equal(hub.textContent, pm.textContent);
  // Issue #8515: a readable reason and time, never the internal value or ISO text.
  assert.match(hub.textContent, /Alpha: Running · Continued by you · Checked .*ago \(/i);
  assert.doesNotMatch(hub.textContent, /user_continue|user continue|2026-11-03T/);
  assert.equal(hub.querySelector('[data-project-execution-status]').title, '2026-11-03T10:00:00Z');
  policy.connectionLost();
  const line = hub.querySelector('[data-project-execution-status]');
  assert.match(line.textContent, /Unknown.*Last known: Running.*ago .*\d{2}:\d{2}/);
  assert.doesNotMatch(line.textContent, /2026-11-03T/);
  assert.equal(line.title, status().observed_at);
  assert.equal(line.textContent.match(/ago \(/g)?.length, 1);
  assert.match(hub.textContent, /continue/i);
  policy.applyStatus(status({ effective_state: 'unknown', degraded: true, start_reason: 'observation_unavailable',
    observed_at: '2026-11-03T10:05:00Z', view_set_revision: 0 }));
  assert.match(line.textContent, /Unknown.*Last known: Running.*ago .*Checked .*ago /);
  assert.doesNotMatch(line.textContent, /2026-11-03T|observation_unavailable/);
  assert.equal(line.title, 'Last known: 2026-11-03T10:00:00Z\nObserved: 2026-11-03T10:05:00Z');
  assert.match(hub.textContent, /continue/i);
});
test('actual view readiness waits for visible render and binds the received challenge once', () => {
  const sent = [], document = { visibilityState: 'hidden' };
  const readiness = createProjectViewReadiness({ document, projectKey: key, viewId: 'view-a', send: event => sent.push(event) });
  readiness.challenge({ project_key: key, generation: 2, nonce: 'server-nonce' });
  readiness.rendered(); assert.equal(sent.length, 0);
  document.visibilityState = 'visible'; readiness.visible();
  assert.deepEqual(sent, [{ kind: 'project_view_ready', generation: 2, nonce: 'server-nonce', view_id: 'view-a' }]);
  readiness.visible(); readiness.rendered(); assert.equal(sent.length, 1);
  readiness.connectionLost(); readiness.challenge({ project_key: key, generation: 3, nonce: 'next' });
  readiness.visible(); assert.equal(sent.length, 1);
  readiness.rendered(); assert.equal(sent.at(-1).nonce, 'next');
});
test('issue 7665: a view that stayed open re-registers after a host restart even while its tab is hidden', () => {
  const sent = [], frames = [], document = { visibilityState: 'visible' };
  const readiness = createProjectViewReadiness({ document, projectKey: key, viewId: 'view-a',
    send: event => sent.push(event), scheduleFrame: callback => frames.push(callback) });
  readiness.challenge({ project_key: key, generation: 2, nonce: 'first' }); readiness.rendered();
  frames.shift()(); assert.equal(sent.length, 1);
  // The updated host restarts while this tab is in the background: no frame is delivered there.
  document.visibilityState = 'hidden'; readiness.connectionLost();
  readiness.challenge({ project_key: key, generation: 9, nonce: 'restarted' }); readiness.rendered();
  assert.equal(frames.length, 0);
  assert.deepEqual(sent.at(-1), { kind: 'project_view_ready', generation: 9, nonce: 'restarted', view_id: 'view-a' });
  // An explicit Close ends that open; a hidden page cannot reopen the Project by reconnecting.
  readiness.closed(); readiness.connectionLost();
  readiness.challenge({ project_key: key, generation: 10, nonce: 'after-close' }); readiness.rendered();
  assert.equal(sent.length, 2);
});
test('a fresh connection accepts a restarted backend incarnation without losing the last-known display', () => {
  const policy = createProjectExecutionPolicyModel(key); policy.applyStatus(status({ generation: 8 }));
  policy.connectionLost(); policy.applyStatus(status({ generation: 1, revision: 5, effective_state: 'waiting' }));
  assert.equal(policy.model.read().snapshot.generation, 8, 'a disconnect alone cannot accept a new generation');
  policy.bindGeneration(1);
  policy.applyStatus(status({ generation: 1, revision: 5, effective_state: 'waiting' }));
  policy.applyStatus(status({ generation: 8, revision: 9 }));
  assert.equal(policy.model.read().snapshot.generation, 1);
  assert.equal(policy.model.read().disconnected, false);
});

test('project status explains stale observations until a healthy snapshot arrives', () => {
  const { document } = parseHTML('<html><body></body></html>');
  const policy = createProjectExecutionPolicyModel(key);
  mountStatus(document.body, policy.model);
  policy.applyStatus(status());
  policy.connectionLost();
  assert.match(document.body.textContent, /Connection lost.*out of date.*Reload/);
  policy.applyStatus(status({ effective_state: 'unknown', degraded: true, start_reason: 'runtime_status_unavailable' }));
  assert.match(document.body.textContent, /could not be verified.*out of date.*Reload/);
  policy.applyStatus(status({ revision: 5 }));
  assert.doesNotMatch(document.body.textContent, /Reload/);
});
