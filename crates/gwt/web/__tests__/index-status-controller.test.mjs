// SPEC-1939 Phase 15 — project-bar Index badge withdrawn. The remaining
// coverage keeps the dedicated Index window and project-tab separation
// contract stable.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

// React reads the browser at import. Declare that inputs report `input`, so
// key events do not take its legacy attachEvent path.
const browser = parseHTML("<html><body></body></html>");
browser.document.oninput = null;
globalThis.window = browser.window;
globalThis.document = browser.document;
await import("../react/islands.js");

const here = dirname(fileURLToPath(import.meta.url));
const indexHtml = readFileSync(resolve(here, "../index.html"), "utf8");
const componentsCss = readFileSync(resolve(here, "../styles/components.css"), "utf8");
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");
// SPEC-3064 Phase 3 (E3): the Index window search/health surface moved out
// of app.js into a dedicated module; assertions about the moved code read
// the module source while receive()/Settings wiring stays in app.js.
const indexSurfaceSource = readFileSync(
  resolve(here, "../project-index-search-surface.js"),
  "utf8",
);

const surfaceWindow = readFileSync(resolve(here, "../../web-react/src/surfaces/SearchWindow.jsx"), "utf8");

async function indexHealthFixture(t, scheduleFrame, saved = {}) {
  const source = indexSurfaceSource.replace(/from "\/(.*?)"/g,
    (_, name) => `from "${new URL(`../${name}`, import.meta.url).href}"`);
  const { createProjectIndexSearchSurface } = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
  const { document } = parseHTML('<html><body><div data-id="index-1"><div id="body"></div></div></body></html>');
  const previous = { document: globalThis.document, window: globalThis.window };
  globalThis.document = document;
  globalThis.window = document.defaultView;
  let activeRoot = '/repo';
  const sent = [];
  const opened = [];
  const notices = [];
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const controller = createProjectIndexSearchSurface({
    focusOrSpawnPreset: preset => { opened.push(preset); return 'issue-1'; },
    focusLogMessage: id => opened.push(`board:${id}`),
    openSpec: id => opened.push(`spec-screen:${id}`),
    openMemory: words => opened.push(`memory:${words}`),
    showFile: ({ worktree, branch, path }) => opened.push(`${worktree}|${branch}|${path}`),
    knowledgeKindForPreset: preset => preset === 'spec' ? 'issue' : preset,
    requestKnowledgeDetail: (_, kind, number) => opened.push(`${kind}:${number}`),
    send: message => sent.push(message), sendWindowFocus: () => {}, focusWindowLocally: () => {},
    activeProjectTab: () => ({ project_root: activeRoot }),
    notify: notice => notices.push(notice.message),
    storage: () => ({ getItem: key => saved[key] ?? null, setItem: (key, value) => { saved[key] = value; } }),
    scheduleFrame: scheduleFrame || (callback => { frames.add(callback); return () => frames.delete(callback); }),
  });
  const body = document.getElementById('body');
  controller.mountProjectIndexSurface(body, { id: 'index-1' });
  t.after(() => {
    for (const id of [...controller.indexSearchStateMap.keys()]) controller.disposeIndexSearchWindow(id);
    Object.assign(globalThis, previous);
  });
  const fire = (node, type, init = {}) => node.dispatchEvent(
    Object.assign(new document.defaultView.Event(type, { bubbles: true, cancelable: true }), init));
  const click = selector => fire(typeof selector === 'string' ? body.querySelector(selector) : selector, 'click');
  const type = (value, root = body, init) => {
    const input = root.querySelector('.index-search-input');
    input.value = value;
    fire(input, 'input', init);
  };
  const press = (key, root = body, target = '.index-search-input') => fire(root.querySelector(target), 'keydown', { key });
  // Typing waits for a pause; Enter searches now.
  const submit = (value, root = body) => {
    type(value, root);
    press('Enter', root);
    return sent.findLast(message => message.kind === 'search_project_index');
  };
  const text = (selector, root = body) => root.querySelector(selector)?.textContent ?? null;
  const answer = (request, results, more = {}) => {
    controller.handleProjectIndexSearchResults({ id: request.id, request_id: request.request_id, results, suggestions: [], ...more });
  };
  return { controller, document, body, sent, opened, notices, saved, flush, click, type, press, submit, text, answer, fire,
    activateProject: root => {
      activeRoot = root;
      controller.mountProjectIndexSurface(body, { id: 'index-1' });
    } };
}

const HEALTHY = { healthy: true, document_count: 12 };
const readyScopes = () => ({
  ...Object.fromEntries(['issues', 'specs', 'board', 'discussions', 'works', 'reports', 'memory'].map(id => [id, HEALTHY])),
  files: { wt: HEALTHY }, 'files-docs': { wt: HEALTHY },
});
const status = (change = {}) => ({ state: 'ready', scopes: { ...readyScopes(), ...change }, worktrees: { wt: { branch: 'develop', path: '/repo' } } });
const row = scope => `.index-panel-row[data-scope="${scope}"]`;

test("Index health commits an immutable project snapshot and ignores unrelated project updates", async t => {
  const frames = [];
  const { controller, text, body, activateProject, click } = await indexHealthFixture(t, callback => { frames.push(callback); return () => {}; });
  assert.match(text('.index-search-health-summary'), /Checking/);
  const payload = { state: 'ready', scopes: { issues: { healthy: true, document_count: 12 } } };
  controller.setIndexStatus('/repo', payload);
  const committed = controller.getIndexStatus('/repo');
  assert.ok(Object.isFrozen(committed.scopes.issues));
  payload.scopes.issues.document_count = 99;
  assert.equal(committed.scopes.issues.document_count, 12);
  assert.match(text('.index-search-health-summary'), /Checking/, 'model commits must not render before the frame');
  for (let count = 13; count <= 50; count += 1) {
    controller.setIndexStatus('/repo', { state: 'ready', scopes: { issues: { healthy: true, document_count: count } } });
  }
  const latest = controller.getIndexStatus('/repo');
  controller.setIndexStatus('/other', { state: 'error' });
  assert.equal(frames.length, 1, 'one pending frame despite unrelated trailing status');
  frames.shift()();
  assert.match(text('.index-search-health-summary'), /1\/9 ready/);
  assert.equal(text(`${row('issues')} .index-panel-count`), '50');
  click('[data-action="open-index-health"]');
  assert.match(text("tr[data-scope='issues']"), /50 docs/);
  click('[data-action="close-index-health"]');
  controller.setIndexStatus('/other', { state: 'error' });
  assert.ok(controller.getIndexStatus('/repo') === latest);
  activateProject('/other');
  const other = body.innerHTML;
  controller.setIndexStatus('/repo', { state: 'repair_required' });
  while (frames.length) frames.shift()();
  assert.equal(body.innerHTML, other, 'switching projects must not turn an unrelated update into a redraw');
  activateProject('/repo');
  const back = body.innerHTML;
  controller.setIndexStatus('/other', { state: 'ready' });
  while (frames.length) frames.shift()();
  assert.equal(body.innerHTML, back, 'returning to a project must not revive its old render eligibility');
});

test("Index search renders committed responses, recovers lost reads and clears closed-window subscriptions", async t => {
  const { controller, document, body, sent, flush, submit, text, answer } = await indexHealthFixture(t);
  const request = submit('first');
  const results = [{ scope: 'issues', title: 'Committed', preview: 'Original preview', target: { kind: 'issue', number: 5016 } }];
  answer(request, results);
  results[0].title = 'Mutated';
  results[0].preview = 'Mutated preview';
  controller.mountProjectIndexSurface(body, { id: 'index-1' });
  assert.match(text('.index-result-list'), /Committed/);
  assert.equal(text('.index-detail-preview'), 'Original preview');
  assert.equal(text('.index-search-status'), '1 result');
  const pending = submit('second');
  // Issue #5531: recover a real pending read through the canonical response model.
  controller.resyncProjectIndexSearch(['index-1', 'other']);
  const replacement = sent.at(-1);
  assert.equal(replacement.query, 'second');
  assert.deepEqual(replacement.scopes, pending.scopes);
  assert.equal(replacement.match_mode, pending.match_mode);
  assert.ok(replacement.request_id > pending.request_id);
  answer(pending, []);
  assert.match(text('.index-search-status'), /Updating results/);
  assert.match(text('.index-result-list'), /Committed/);
  answer(replacement, [{ title: 'Fresh snapshot' }]);
  flush();
  assert.equal(text('.index-search-status'), '1 result');
  assert.match(text('.index-result-list'), /Fresh snapshot/);
  submit('');
  controller.handleProjectIndexSearchError({ id: 'index-1', request_id: pending.request_id, message: 'stale' });
  assert.equal(text('.index-search-status'), '');
  const closed = submit('closing');
  controller.disposeIndexSearchWindow('index-1');
  const oldContent = document.getElementById('body').innerHTML;
  answer(closed, results);
  assert.equal(document.getElementById('body').innerHTML, oldContent);
  controller.mountProjectIndexSurface(body, { id: 'index-1' });
  assert.match(text('.index-search-recent'), /Recent searches/);
  const recovered = submit('recovered');
  controller.handleProjectIndexSearchError({ id: 'index-1', request_id: recovered.request_id, message: 'Search is not available' });
  flush();
  assert.equal(text('.index-search-status'), 'Search is not available');
  answer(closed, results);
  assert.equal(text('.index-search-status'), 'Search is not available');
  const before = sent.length;
  body.querySelector('[data-action="retry-search"]').click();
  assert.equal(sent.length, before + 1);
  assert.equal(sent.at(-1).query, 'recovered');
});

test("Index search isolates window selectors and cancels pending searches on close", async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { controller, document, body: first, sent, type, submit, text, answer, flush } = await indexHealthFixture(t);
  const second = document.createElement('div');
  document.body.appendChild(second);
  controller.mountProjectIndexSurface(second, { id: 'index-2' });
  const untouched = first.innerHTML;
  const request = submit('pending', second);
  answer(request, [{ title: 'Second' }]);
  flush();
  assert.match(text('.index-result-list', second), /Second/);
  assert.equal(first.innerHTML, untouched);
  type('close before debounce', second);
  controller.disposeIndexSearchWindow('index-2');
  const sendCount = sent.length;
  t.mock.timers.tick(1000);
  assert.equal(sent.length, sendCount);
  assert.equal(controller.indexSearchStateMap.has('index-2'), false);
  controller.mountProjectIndexSurface(second, { id: 'index-2' });
  const fresh = submit('fresh', second);
  assert.notEqual(fresh.request_id, request.request_id);
  answer(request, [{ title: 'Stale' }]);
  flush();
  assert.doesNotMatch(text('.index-result-list', second), /Stale/);
});

test("Index responses share one frame, and the results on screen are the ones a person acts on", async t => {
  const frames = new Set();
  const { controller, document, body: first, sent, opened, submit, text, answer, click, press } = await indexHealthFixture(t,
    callback => { frames.add(callback); return () => frames.delete(callback); });
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const second = document.createElement('div');
  document.body.appendChild(second);
  controller.mountProjectIndexSurface(second, { id: 'index-2' });
  const push = sent.push;
  sent.push = function(message) {
    if (message.kind === 'search_project_index') {
      const body = message.id === 'index-1' ? first : second;
      assert.equal(body.querySelector('.index-result-list').getAttribute('aria-busy'), 'true', 'busy before send');
    }
    return push.call(this, message);
  };
  const request = submit('first');
  const other = submit('second', second);
  flush();
  const waiting = [first, second].map(body => body.innerHTML);
  answer(request, [{ title: 'Committed', target: { kind: 'board', entry_id: 'old' } }, { title: 'Note', target: { kind: 'memory' } }]);
  controller.handleProjectIndexSearchError({ id: 'index-2', request_id: other.request_id, message: 'Retry later' });
  assert.deepEqual([first, second].map(body => body.innerHTML), waiting, 'receipt waits for a frame');
  assert.equal(frames.size, 1, 'both window selectors share one reservation');
  flush();
  assert.match(text('.index-result-list'), /Committed/);
  assert.equal(text('.index-search-status', second), 'Retry later');
  const untouched = second.innerHTML;
  const next = submit('next');
  answer(next, [{ title: 'Newer', target: { kind: 'board', entry_id: 'new' } }]);
  click('[data-action="open-index-result"]');
  assert.deepEqual(opened, ['board:old'], 'a press opens the result on screen while a new response waits');
  flush();
  press('Enter', first, '[data-result-index="0"]');
  assert.equal(opened.at(-1), 'board:new');
  controller.mountProjectIndexSurface(first, { id: 'index-1' });
  assert.match(text('.index-result-list'), /Newer/, 'a remount reads the committed response');
  assert.equal(second.innerHTML, untouched, 'the other window stays unchanged');
  controller.handleProjectIndexSearchError({ id: 'index-1', request_id: request.request_id, message: 'stale' });
  assert.equal(frames.size, 0, 'stale replies do not schedule views');
  answer(submit('closing'), [{ title: 'Closed' }]);
  controller.disposeIndexSearchWindow('index-1');
  controller.disposeIndexSearchWindow('index-2');
  assert.equal(frames.size, 0, 'closing the last window cancels the reserved frame');
  assert.equal(controller.indexSearchStateMap.size, 0);
});

test("the default is exact words first over seven scopes, and typing waits for a pause", async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { body, sent, type, text, answer, flush, click, fire } = await indexHealthFixture(t);
  const searches = () => sent.filter(message => message.kind === 'search_project_index');
  type('t');
  type('terminal');
  assert.equal(searches().length, 0);
  assert.match(text('.index-search-loading'), /Searching/, 'the wait shows at once');
  t.mock.timers.tick(300);
  assert.equal(searches().length, 1);
  assert.equal(searches()[0].query, 'terminal');
  assert.equal(searches()[0].match_mode, 'all_terms');
  assert.deepEqual(searches()[0].scopes, ['issues', 'specs', 'board', 'discussions', 'works', 'reports', 'memory']);
  answer(searches()[0], [{ scope: 'issues', title: 'Hit' }]);
  flush();
  assert.equal(text('[data-scope="issues"] .index-scope-count'), '1');
  assert.equal(text('[data-scope="board"] .index-scope-count'), '0');
  const mode = body.querySelector('.index-select');
  mode.querySelector('[value="semantic"]').selected = true;
  Object.defineProperty(mode, 'value', { configurable: true, writable: true, value: 'semantic' });
  fire(mode, 'change');
  t.mock.timers.tick(300);
  assert.equal(searches().at(-1).match_mode, 'semantic');
  answer(searches().at(-1), []);
  click('[data-action="clear-scopes"]');
  assert.match(text('.index-search-empty'), /No scope is selected/);
  t.mock.timers.tick(300);
  assert.equal(searches().length, 2, 'nothing is searched without a scope');
  click('[data-action="select-all-scopes"]');
  t.mock.timers.tick(300);
  assert.equal(searches().at(-1).scopes.length, 9);
});

test("half-converted input is neither searched for nor submitted", async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { body, sent, type, fire } = await indexHealthFixture(t);
  const searches = () => sent.filter(message => message.kind === 'search_project_index');
  type('たんま', body, { isComposing: true });
  t.mock.timers.tick(1000);
  fire(body.querySelector('.index-search-input'), 'keydown', { key: 'Enter', isComposing: true });
  assert.equal(searches().length, 0);
  type('端末');
  t.mock.timers.tick(300);
  assert.deepEqual(searches().map(message => message.query), ['端末']);
});

test("exact results come before similar ones, with the matched text and what is missing", async t => {
  const { body, submit, text, answer, flush, click } = await indexHealthFixture(t);
  answer(submit('PTY limit'), [], { suggestions: [{
    scope: 'discussions', title: 'Terminals', subtitle: 'Open', preview: 'short', distance: 0.2,
    excerpt: `${'x'.repeat(300)} The pty pool <b>ran out</b>.`, matched_terms: ['PTY'], missing_terms: ['limit'],
    target: { kind: 'discussion' },
  }] });
  flush();
  assert.match(text('.index-result-none'), /Nothing has every word of "PTY limit"/);
  assert.equal(text('.index-result-group-label'), 'Similar');
  assert.equal(text('.index-result-excerpt mark'), 'pty');
  assert.match(text('.index-result-excerpt'), /^….*<b>ran out<\/b>/, 'text from a source is never markup');
  assert.equal(text('.index-result-evidence'), 'Has: PTY · Without: limit');
  assert.match(text('.index-result-detail .index-panel-head'), /Discussion80% match/);
  assert.equal(body.querySelector('[data-action="open-index-result"]'), null, 'a result without a screen offers no Open');
  click('[data-action="clear-search"]');
  assert.equal(body.querySelector('.index-result-row'), null);
});

test("Up and Down choose, Enter opens, and each kind of result opens its own screen", async t => {
  const { body, submit, answer, flush, press, click, opened } = await indexHealthFixture(t);
  const selected = () => body.querySelector('.index-result-row[aria-selected="true"]')?.dataset.resultIndex;
  answer(submit('screens'), [
    { scope: 'issues', title: 'Issue', target: { kind: 'issue', number: 1 } },
    { scope: 'specs', title: 'Spec', target: { kind: 'spec', spec_id: 2 } },
    { scope: 'specs', title: 'Spec file', target: { kind: 'spec_file', id: 'logs', path: 'specs/gui/logs.md', issue_numbers: [4, 5] } },
    { scope: 'specs', title: 'New spec file', target: { kind: 'spec_file', id: 'new', path: 'specs/gui/new.md' } },
    { scope: 'works', title: 'Work', target: { kind: 'work', issue_number: 3 } },
    { scope: 'reports', title: 'Report', target: { kind: 'report', board_entry_id: 'post' } },
    { scope: 'works', title: 'Unlinked work', target: { kind: 'work' } },
    { scope: 'files', title: 'src/main.rs', target: { kind: 'file', path: 'src/main.rs' } },
    { scope: 'memory', title: 'Count PTYs', target: { kind: 'memory', heading: '## Count PTYs', date: '' } },
    { scope: 'memory', title: 'Always ask', target: { kind: 'memory', heading: 'Always ask', date: '', user_instruction: { id: 'x' } } },
  ]);
  flush();
  press('ArrowUp');
  assert.equal(selected(), '0');
  press('Enter');
  for (let index = 1; index < 10; index += 1) {
    press('ArrowDown');
    assert.equal(selected(), String(index));
    press('Enter');
    if (index === 6 || index === 9) assert.equal(body.querySelector('[data-action="open-index-result"]'), null);
  }
  press('ArrowDown');
  assert.equal(selected(), '9');
  assert.deepEqual(opened, ['issue', 'issue:1', 'spec', 'issue:2',
    'spec-screen:logs', 'spec-screen:new', 'issue', 'issue:3', 'board:post',
    // Without an index status only the project's own folder is known.
    '/repo||src/main.rs', 'memory:Count PTYs']);
  click('[data-result-index="0"]');
  assert.equal(opened.length, 11, 'the first press chooses');
  click('[data-result-index="0"]');
  assert.equal(opened.at(-1), 'issue:1', 'a press on the chosen one opens it');
});

test("a file opens in the worktree it was searched in, a specification on its own screen", async t => {
  const { controller, body, submit, answer, flush, click, fire, opened, sent } = await indexHealthFixture(t);
  const files = { wt: HEALTHY, other: HEALTHY };
  controller.setIndexStatus('/repo', {
    ...status({ files, 'files-docs': files }),
    worktrees: { wt: { branch: 'develop', path: '/repo' }, other: { branch: 'work/issue-7', path: '/work/7' } },
  });
  flush();
  click('[data-scope="files"] input');
  flush();
  const select = body.querySelector('.index-worktree-select');
  for (const option of select.querySelectorAll('option')) option.selected = option.getAttribute('value') === 'other';
  Object.defineProperty(select, 'value', { configurable: true, value: 'other' });
  fire(select, 'change');
  const request = submit('port');
  assert.equal(request.worktree_hash, 'other');
  answer(request, [
    { scope: 'files', title: 'src/main.rs', target: { kind: 'file', path: 'src/main.rs' } },
    { scope: 'specs', title: 'Ports', target: { kind: 'spec_file', id: 'ports', path: 'specs/ports.md' } },
  ]);
  flush();
  const before = sent.length;
  click('[data-action="open-index-result"]');
  click('[data-result-index="1"]');
  click('[data-action="open-index-result"]');
  assert.deepEqual(opened, ['/work/7|work/issue-7|src/main.rs', 'spec-screen:ports']);
  assert.equal(sent.length, before, 'the search window itself reads no file');
});

test("in one column one press opens a result, or unfolds one that has no screen", async t => {
  const { body, submit, answer, flush, click, opened, text } = await indexHealthFixture(t);
  Object.defineProperty(body.querySelector('.index-search-root'), 'clientWidth', { value: 390 });
  answer(submit('phone'), [
    { scope: 'board', title: 'Post', target: { kind: 'board', entry_id: 'post' } },
    { scope: 'memory', title: 'Lesson', excerpt: 'Whole lesson', target: { kind: 'memory', user_instruction: { id: 'x' } } },
  ]);
  flush();
  click('[data-result-index="0"]');
  assert.deepEqual(opened, ['board:post']);
  click('[data-result-index="1"]');
  assert.equal(text('.index-result-inline'), 'Whole lesson');
  click('[data-result-index="1"]');
  assert.equal(body.querySelector('.index-result-inline'), null);
});

test("the last six searches are kept per project and can be run again", async t => {
  const { body, submit, saved, sent, click, activateProject, answer } = await indexHealthFixture(t);
  for (const words of ['one', 'two', 'three', 'four', 'five', 'six', 'two', 'seven']) answer(submit(words), []);
  assert.deepEqual(JSON.parse(saved['gwt:recent-searches:/repo']), ['seven', 'two', 'six', 'five', 'four', 'three']);
  submit('');
  assert.deepEqual([...body.querySelectorAll('[data-action="search-again"]')].map(chip => chip.textContent),
    ['seven', 'two', 'six', 'five', 'four', 'three']);
  click('[data-action="search-again"]');
  assert.equal(sent.at(-1).query, 'seven');
  submit('');
  activateProject('/other');
  assert.equal(body.querySelector('[data-action="search-again"]'), null);
  saved['gwt:recent-searches:/other'] = '{broken';
  activateProject('/other');
  assert.match(body.querySelector('.index-search-recent').textContent, /Type a word/);
});

test("before the first search, examples can be pressed and the first scopes come back at once", async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { body, sent, click, flush, answer } = await indexHealthFixture(t);
  const examples = () => [...body.querySelectorAll('[data-action="search-example"]')], first = () => body.querySelector('[data-action="first-scopes"]');
  const chosen = () => sent.at(-1).scopes.length;
  assert.ok(examples().length >= 3);
  assert.equal(first().disabled, true, 'nothing to bring back yet');
  const words = examples()[0].textContent;
  click('[data-action="search-example"]');
  assert.equal(sent.at(-1).kind, 'search_project_index');
  assert.equal(sent.at(-1).query, words);
  assert.equal(chosen(), 7);
  const firstRequest = sent.at(-1);
  answer(firstRequest, []);
  click('[data-action="select-all-scopes"]');
  t.mock.timers.tick(250);
  flush();
  assert.ok(chosen() > 7, 'every scope is searched');
  answer(sent.at(-1), []);
  assert.equal(first().disabled, false);
  click('[data-action="first-scopes"]');
  flush();
  assert.equal(first().disabled, true);
  t.mock.timers.tick(250);
  assert.notEqual(sent.at(-1).request_id, firstRequest.request_id);
  assert.deepEqual([sent.at(-1).query, sent.at(-1).scopes], [words, firstRequest.scopes], 'the first scopes are searched again');
});

test("a scope without an index says so, and builds, fails and finishes in place", async t => {
  const { controller, body, sent, notices, submit, text, answer, flush, click } = await indexHealthFixture(t);
  controller.setIndexStatus('/repo', status({ memory: { healthy: false, reason: 'missing' } }));
  flush();
  assert.match(text('.index-search-health-summary .index-panel-head'), /8\/9 ready/);
  assert.match(text('[data-role="index-not-ready"]'), /Memory can't be searched until its index is built/);
  const request = submit('lesson');
  answer(request, [], { unavailable_scopes: ['memory'] });
  flush();
  assert.equal(text('.index-scope-button[data-scope="memory"] .index-scope-count'), 'not ready');
  assert.match(text('[data-role="index-no-results"]'), /build the indexes that are not ready/);
  click('[data-role="index-not-ready"] [data-action="build-index"]');
  assert.deepEqual(sent.at(-1), { kind: 'rebuild_index_cell', project_root: '/repo', scope: 'memory' });
  submit('');
  assert.match(text(row('memory')), /Building/);
  const event = (state, detail) => ({ state: state === 'failed' ? 'error' : 'repairing', detail, rebuild: { scope: 'memory', state } });
  controller.setIndexStatus('/repo', event('running'));
  flush();
  assert.match(text('.index-search-health-summary .index-panel-head'), /8\/9 ready/, 'the table read before stays');
  controller.setIndexStatus('/repo', event('failed', 'Python 3.10 or newer was not found'));
  flush();
  assert.equal(body.querySelector(row('memory')).dataset.state, 'failed');
  assert.match(text(`${row('memory')} .index-panel-failure`), /Python 3\.10/);
  click('[data-action="open-index-health"]');
  assert.match(text("tr[data-scope='memory'] .settings-index-cell-failure"), /Python 3\.10/);
  click('[data-action="close-index-health"]');
  click(`${row('memory')} [data-action="build-index"]`);
  answer(submit('lesson'), [], { unavailable_scopes: ['memory'] });
  const before = sent.length;
  controller.setIndexStatus('/repo', { ...status(), rebuild: { scope: 'memory', state: 'done' } });
  flush();
  flush();
  assert.deepEqual(notices, ['Memory can be searched now.']);
  assert.equal(body.querySelector('[data-role="index-not-ready"]'), null);
  assert.deepEqual(sent.slice(before).map(message => [message.kind, message.query]), [['search_project_index', 'lesson']],
    'the words on screen are searched again');
});

test("while the search tools are installed the window says what goes on, and why a try failed", async t => {
  const { controller, body, text, flush } = await indexHealthFixture(t);
  const missing = status({ memory: { healthy: false, reason: 'missing' } });
  controller.setIndexStatus('/repo', missing, {});
  flush();
  assert.match(text('[data-role="search-tools-missing"]'), /installing its search tools.*several GB of disk space/);
  assert.match(text('.index-search-health-summary .index-panel-head'), /Installing/);
  assert.equal(body.querySelector('[data-action="build-index"]'), null, 'a build would only wait for them');

  controller.setIndexStatus('/repo', missing, { failure: 'Free some space.' });
  flush();
  assert.match(text('[data-role="search-tools-missing"]'), /could not be installed.*Free some space\./);
  assert.ok(body.querySelector(`${row('memory')} [data-action="build-index"]`), 'a person can try at once');

  controller.setIndexStatus('/repo', status());
  flush();
  assert.equal(body.querySelector('[data-role="search-tools-missing"]'), null);
  assert.match(text('.index-search-health-summary .index-panel-head'), /All ready/);
});

test("the table by worktree shows documents and the last repair, and rebuilds every index", async t => {
  const { controller, sent, text, flush, click } = await indexHealthFixture(t);
  controller.setIndexStatus('/repo', status({ issues: { ...HEALTHY, last_repair_at: '2026-12-01T00:00:00Z' } }));
  flush();
  click('[data-action="open-index-health"]');
  assert.equal(sent.at(-1).kind, 'refresh_index_status');
  assert.match(text("tr[data-scope='issues']"), /12 docslast 2026-12-01/);
  sent.length = 0;
  click('[data-action="rebuild-every-index"]');
  assert.deepEqual(sent.map(message => [message.scope, message.worktree_hash]), [
    ['issues', undefined], ['specs', undefined], ['board', undefined], ['discussions', undefined], ['works', undefined],
    ['reports', undefined], ['memory', undefined], ['files', 'wt'], ['files-docs', 'wt'],
  ]);
});

test("project-bar Index badge has been withdrawn (SPEC-1939 Phase 13)", () => {
  const { document } = parseHTML(indexHtml);
  assert.equal(
    document.getElementById("index-status"),
    null,
    "#index-status badge must not exist in the embedded HTML",
  );
  assert.ok(
    !indexHtml.includes(".index-status "),
    "embedded inline <style> must not declare .index-status rules",
  );
  assert.ok(
    !componentsCss.includes(".index-status"),
    "components.css must not declare .index-status rules",
  );
  assert.ok(
    !indexHtml.includes("index-status-toast"),
    "embedded HTML must not declare the index-status progress toast",
  );
});

test("project tab state cues no longer wire Project Index health", () => {
  assert.ok(
    !appSource.includes("aggregateProjectTabDotState"),
    "app.js must not import or call the removed project-tab Index health helper",
  );
  assert.ok(
    !appSource.includes("formatIndexStatusLabel"),
    "app.js must not import or call the removed formatIndexStatusLabel helper",
  );
  assert.ok(
    !appSource.includes("showRepairingProgressToast"),
    "app.js must not retain the badge progress toast helper",
  );
  assert.ok(
    !appSource.includes("indexStatusLabel"),
    "app.js must not retain references to the removed badge element",
  );
});

test("Index window exposes semantic search and health refresh contract", () => {
  assert.ok(
    indexSurfaceSource.includes('send({ kind: "refresh_index_status", project_root: projectRoot })'),
    "Index window Health tab must request the expensive all-worktree status on demand",
  );
  assert.ok(
    indexSurfaceSource.includes('kind: "search_project_index"') &&
      appSource.includes('case "project_index_search_results"') &&
    appSource.includes('case "project_index_search_error"'),
    "Index window must wire search request, result, and error events",
  );
});

test("Index result Open uses target numbers for Issue and SPEC hits", () => {
  const openKnowledgeTargetBlock = indexSurfaceSource
    .split("function openKnowledgeIndexResultTarget(preset, target)")[1]
    ?.split("// --- What a person does in one window")[0];
  assert.ok(openKnowledgeTargetBlock, "expected the Knowledge target handoff helper");
  const numberAndOpen = indexSurfaceSource.slice(
    indexSurfaceSource.indexOf("function indexResultTargetNumber(target)"),
    indexSurfaceSource.indexOf("// --- What a person does in one window"),
  );
  const kind = appSource.slice(appSource.indexOf("function knowledgeKindForPreset(preset)"), appSource.indexOf("function send(message)"));
  const header = appSource.slice(appSource.indexOf("function runIssueWindowHeaderAction(action, windowData)"), appSource.indexOf("function issueWindowHeaderRenderKey(windowData)"));
  const pending = new Map(), selected = [], opened = [];
  let host = null;
  const routes = new Function("focusOrSpawnPreset", "requestKnowledgeDetail", "pendingIndexOpenTargetsByPreset",
    `${kind}\n${numberAndOpen}\n${header}\nreturn { openKnowledgeIndexResultTarget, runIssueWindowHeaderAction, knowledgeKindForPreset };`)(
    preset => { opened.push(preset); return host; }, (...args) => selected.push(args), pending,
  );
  for (const open of [
    () => routes.openKnowledgeIndexResultTarget("issue", { number: 4777 }),
    () => routes.openKnowledgeIndexResultTarget("spec", { spec_id: 4777 }),
    () => routes.runIssueWindowHeaderAction("open-issue", { linked_issue_number: 4777 }),
  ]) {
    open();
    assert.deepEqual([...pending], [["issue", { knowledgeKind: "issue", number: 4777 }]],
      "a missing Issues host retains the selection under the preset mounted by the backend");
    pending.clear();
  }
  assert.deepEqual(opened, ["issue", "spec", "issue"]);
  assert.deepEqual(selected, [], "detail waits for the new host to mount");
  host = "issue-existing";
  routes.openKnowledgeIndexResultTarget("issue", { number: 4777 });
  assert.deepEqual(selected, [[host, "issue", 4777]]);
  assert.equal(routes.knowledgeKindForPreset("settings"), null, "Settings does not own Knowledge refresh state");
  assert.ok(
    indexSurfaceSource.includes('openKnowledgeIndexResultTarget("issue", target)') &&
      indexSurfaceSource.includes('openKnowledgeIndexResultTarget("spec", target)'),
    "Issue and SPEC index results must use target-aware navigation",
  );
  assert.doesNotMatch(
    openKnowledgeTargetBlock,
    /requestKnowledgeDetail\(windowId, knowledgeKind, number\);[\s\S]*renderKnowledgeBridge\(windowId\);/,
    "the selection dispatcher already renders by kind; Index handoff must not rebuild the full Knowledge list again",
  );
});

test("Index search tab refreshes missing health once per project root", async t => {
  const { controller, document, sent, flush } = await indexHealthFixture(t);
  controller.mountProjectIndexSurface(document.getElementById('body'), { id: 'index-1' });
  assert.equal(sent.filter(message => message.kind === 'refresh_index_status').length, 1);
  assert.ok(
    indexSurfaceSource.includes("function ensureIndexStatusRefresh(state, status)") &&
      indexSurfaceSource.includes("state.statusRefreshProjectRoot !== activeProjectRoot") &&
      indexSurfaceSource.includes("state.statusRefreshProjectRoot = activeProjectRoot;") &&
      indexSurfaceSource.includes("requestFullIndexStatusRefresh();"),
    "Search mount should request a full status refresh when the active project has no health payload yet",
  );
  assert.ok(
    indexSurfaceSource.includes("state.statusRefreshProjectRoot = \"\";"),
    "Search refresh guard should reset when project context disappears or a status payload arrives",
  );
});

test("the Index window offers no Open Project action", () => {
  for (const source of [indexSurfaceSource, surfaceWindow]) {
    assert.doesNotMatch(source, /open-project|Open Project/);
  }
});

// semantic-search-infrastructure AC-055, AC-347.
test("One search runs at a time, and only the latest words follow it", async t => {
  const { controller, body, sent, flush, submit, answer, type } = await indexHealthFixture(t);
  const searches = () => sent.filter(message => message.kind === 'search_project_index');
  const first = submit('alpha');
  submit('beta');
  submit('gamma');
  assert.deepEqual(searches().map(search => search.query), ['alpha']);

  answer(first, [{ scope: 'issues', issue_number: 1, title: 'Alpha result' }]);
  flush();
  assert.deepEqual(searches().map(search => search.query), ['alpha', 'gamma']);
  const page = () => body.textContent;
  assert.doesNotMatch(page(), /Alpha result/);
  // An answer that comes twice, or late, starts nothing.
  answer(first, [{ scope: 'issues', issue_number: 1, title: 'Alpha result' }]);
  answer(searches()[1], [{ scope: 'issues', issue_number: 3, title: 'Gamma result' }]);
  flush();
  assert.match(page(), /Gamma result/);
  assert.equal(searches().length, 2);

  // Clearing the field does not free the place of a search that still runs,
  // and a search that ends in an error does.
  const third = submit('delta');
  type('');
  submit('epsilon');
  assert.equal(searches().length, 3);
  controller.handleProjectIndexSearchError({ id: 'index-1', request_id: third.request_id, message: 'busy' });
  flush();
  assert.deepEqual(searches().map(search => search.query), ['alpha', 'gamma', 'delta', 'epsilon']);

  // Nothing waits any more once the field is empty.
  submit('zeta');
  type('');
  answer(searches()[3], []);
  flush();
  assert.equal(searches().length, 4);

  // A lost connection takes its answer with it.
  submit('eta');
  controller.resyncProjectIndexSearch(['index-1']);
  assert.equal(searches().at(-1).query, 'eta');
  assert.equal(searches().length, 6);
});
