/* PM surfaces outside the retired PM tab (SPEC #5016 T-PMLV): component contracts on the
 * embedded frontend, and Home Themes against an isolated backend. */
import { seedFixturePm } from './_helpers/pm-state.cjs';
import { expect, test, type Page } from '@playwright/test';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { HUB_URL, installEmbeddedRoutes } from './_helpers/embedded-frontend';
import { startExactRelaunchFixture } from './_helpers/exact-relaunch';
import { gotoLiveGwt } from './_helpers/live-gwt';

const SESSION = 'pm-reports-fixture';

// Component contracts import the real modules and mount them on the page. They need the
// embedded assets and Operator styles, but no gwt process, so CI runs them on every PR.
async function gotoEmbeddedModules(page: Page) {
  await installEmbeddedRoutes(page);
  await page.addInitScript(() => {
    class SilentWebSocket extends EventTarget {
      static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
      readyState = 0;
      send() {}
      close() { this.readyState = 3; }
    }
    Object.defineProperty(window, 'WebSocket', { configurable: true, value: SilentWebSocket });
  });
  await page.goto(HUB_URL);
}

test('typed model content selects the renderer across surfaces', async ({ page }, info) => {
  test.setTimeout(60_000);
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  const theme = info.project.name.includes('light') ? 'light' : 'dark';
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.addInitScript(value => localStorage.setItem('gwt:ui:theme', value), theme);
  await gotoEmbeddedModules(page);
  const style = await page.addStyleTag({ content: `
    body { display: block !important; height: auto !important; overflow: auto !important; }
    body > :not(#typed-content-host):not(script) { display: none !important; }
    #typed-content-host { display: grid; gap: var(--space-3); padding: var(--space-3); background: var(--color-canvas); color: var(--color-text); }
    #typed-content-host > section { height: 820px; min-height: 0; border: 1px solid var(--color-border); background: var(--color-surface); overflow: auto; }
    #typed-content-host > section > h2 { margin: var(--space-2); }
    #typed-content-host [data-factory-root] { position: relative; contain: layout paint; height: 760px; }
    #typed-content-host .window-body { position: relative; inset: auto; height: 100%; }
    #typed-content-host .release-notes-window { position: relative; inset: auto; transform: none; width: 100%; height: 760px; max-width: none; max-height: none; }
  ` });
  try {
    // Controlled factory acceptance against the checkout's hosted modules.
    // No renderer is injected, and no natural backend traffic or load is claimed.
    const evidence = await page.evaluate(async () => {
      const load = (path: string) => import(new URL(path, location.href).href);
      const [boardModule, knowledgeModule, releaseModule] = await Promise.all([
        load('/board-logs-surface.js'), load('/knowledge-kanban-surface.js'), load('/release-notes-window.js'),
      ]);
      const host = document.createElement('main');
      host.id = 'typed-content-host';
      document.body.append(host);
      const cleanup: Array<() => void> = [() => host.remove()];
      (window as any).__typedContentCleanup = () => cleanup.reverse().forEach(dispose => dispose());
      const createNode = (tag: string, className = '', text?: string) => {
        const node = document.createElement(tag);
        node.className = className;
        if (text != null) node.textContent = String(text);
        return node;
      };
      const mount = (surface: string, title: string) => {
        const section = createNode('section');
        section.dataset.surface = surface;
        const root = createNode('div');
        root.dataset.factoryRoot = '';
        section.append(createNode('h2', '', title), root);
        host.append(section);
        return root;
      };
      const literal = '<script>window.__typedContentExecuted = true</script>';
      const markdown = { body: '**Shared Markdown**', body_html: '<p>Host HTML is never rendered</p>',
        body_tree: [{ type: 'paragraph', children: [{ type: 'strong', children: [{ type: 'text', text: 'Shared Markdown' }] }] }] };
      const fallback = { body: literal };
      const noop = () => {};

      const boardRoot = mount('board', 'Board');
      const boardBody = createNode('div', 'window-body');
      boardRoot.append(boardBody);
      const boardWindow = { id: 'typed-board', preset: 'board' };
      const board = boardModule.createBoardLogsSurface({ send: noop, createNode,
        windowMap: new Map([[boardWindow.id, boardRoot]]), focusWindowLocally: noop, sendWindowFocus: noop,
        pushAlertToast: noop, focusOrSpawnPreset: noop, activeWorkspace: () => ({ windows: [boardWindow] }),
        activeProjectTab: () => null, projectWindowContextById: () => null,
        visibleBounds: () => ({ x: 0, y: 0, width: 1400, height: 420 }), getActiveWorkProjection: () => null });
      cleanup.push(() => { board.boardStateMap.clear(); board.logStateMap.clear(); });
      board.mountBoardWindow(boardWindow, boardBody);
      for (const [kind, prefix, date] of [['board_entries', 'current', '21'], ['board_history_page', 'history', '20']]) {
        board.applyBoardLogsReceiveEvent({ kind, id: boardWindow.id, has_more_before: false,
          entries: [markdown, fallback].map((body, index) => ({ ...body, id: `${prefix}-${index}`,
            author_kind: 'user', author: 'Fixture', created_at: `2026-10-${date}T00:00:00Z` })) });
      }

      const knowledgeRoot = mount('knowledge', 'Knowledge');
      const knowledgeWindow = { id: 'typed-knowledge', preset: 'issue' };
      const sent: any[] = [];
      const knowledge = knowledgeModule.createKnowledgeKanbanSurface({ send: (message: any) => sent.push(message), createNode,
        windowMap: new Map([[knowledgeWindow.id, knowledgeRoot]]),
        workspaceWindowById: (id: string) => id === knowledgeWindow.id ? knowledgeWindow : null,
        getWorkspaceWindows: () => [knowledgeWindow], pendingIndexOpenTargetsByPreset: new Map(),
        knowledgeKindForPreset: () => 'issue', focusWindowLocally: noop, sendWindowFocus: noop,
        focusOrSpawnPreset: noop, openIssueLaunchWizard: noop, launchPending: {},
        visibleBounds: () => ({ x: 0, y: 0, width: 1400, height: 420 }), getActiveWorkProjection: () => null });
      cleanup.push(() => knowledge.clearKnowledgeBridgeState(knowledgeWindow.id));
      knowledge.mountKnowledgeWindow(knowledgeWindow, knowledgeRoot);
      const loadRequest = sent.find(message => message.kind === 'load_knowledge_bridge');
      knowledge.applyKnowledgeReceiveEvent({ kind: 'knowledge_entries', id: knowledgeWindow.id,
        knowledge_kind: 'issue', request_id: loadRequest.request_id, selected_number: null, refresh_enabled: true,
        entries: [{ number: 5016, title: 'Typed model content', state: 'open', labels: [], related_work_refs: [] }] });
      knowledge.requestKnowledgeDetail(knowledgeWindow.id, 'issue', 5016);
      const detailRequest = sent.findLast(message => message.kind === 'select_knowledge_bridge_entry');
      if (!detailRequest) throw new Error('Knowledge did not request the selected detail');
      knowledge.applyKnowledgeReceiveEvent({ kind: 'knowledge_detail', id: knowledgeWindow.id,
        knowledge_kind: 'issue', request_id: detailRequest.request_id,
        detail: { number: 5016, title: 'Typed model content', state: 'open', labels: [], related_works: [],
          sections: [markdown, fallback].map((body, index) => ({ ...body, title: `Content ${index + 1}` })) } });

      const releaseRoot = mount('release', 'Release Notes');
      const release = releaseModule.createReleaseNotesWindow({ document, send: noop });
      cleanup.push(() => release.close());
      release.handlePayload({ entries: [{ version: '9.0.0', date: '2026-10-21', sections: [
        { ...markdown, heading: 'Markdown' }, { heading: 'Legacy items', items: [literal] },
      ] }] });
      releaseRoot.append(release._state.root);
      return { literal,
        types: [board.boardStateMap.get(boardWindow.id).entries.map((row: any) => row.content.type),
          knowledge.knowledgeBridgeStateMap.get(knowledgeWindow.id).detail.sections.map((section: any) => section.content.type)] };
    });
    expect(evidence.types).toEqual([Array(4).fill('markdown_tree'), Array(2).fill('markdown_tree')]);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    const host = page.locator('#typed-content-host');
    await host.locator('[data-surface="knowledge"] details.knowledge-section').last().locator('summary').click();
    for (const surface of ['board', 'knowledge', 'release']) {
      const panel = host.locator(`:scope > [data-surface="${surface}"]`);
      await expect(panel.locator('.knowledge-markdown-body strong')).toHaveCount(surface === 'board' ? 2 : 1);
      await expect(panel.locator('.knowledge-markdown-body strong').first()).toBeVisible();
      const plaintext = surface === 'release' ? panel.locator('.release-notes-section li') : panel.locator('.knowledge-markdown-body.is-plaintext');
      await expect(plaintext).toHaveCount(surface === 'board' ? 2 : 1);
      for (const body of await plaintext.all()) await expect(body).toHaveText(evidence.literal);
      await expect(plaintext.first()).toBeVisible();
      await expect(panel.locator('script')).toHaveCount(0);
      await expect(panel).not.toContainText('Host HTML is never rendered');
    }
    expect(await page.evaluate(() => (window as any).__typedContentExecuted)).toBeUndefined();
    const screenshot = info.outputPath(`typed-content-surfaces-${theme}.png`);
    await page.screenshot({ path: screenshot, fullPage: true, animations: 'disabled' });
    await info.attach('Typed content controlled factory acceptance', { path: screenshot, contentType: 'image/png' });
    expect(errors).toEqual([]);
  } finally {
    await page.evaluate(() => { (window as any).__typedContentCleanup?.(); delete (window as any).__typedContentCleanup; });
    await style.evaluate(node => node.remove());
  }
});

test('Issue #3431 Home Tasks completes a saved request with evidence', async ({ page }, info) => {
  test.skip(process.env.GWT_PLAYWRIGHT_EXACT_RELAUNCH !== '1', 'requires checkout gwt/gwtd binaries');
  test.setTimeout(90000);
  const taskId = 'home-task-fixture';
  const sourceId = 'home-source-fixture';
  const original = 'Prepare the fixture report';
  let statePath = '';
  const target = await startExactRelaunchFixture(info, { page, async beforeStart({ home, project, preferences }) {
    const projectKey = basename(join(preferences, '..'));
    const at = '2026-11-06T00:00:00Z';
    const draft = { id: taskId, title: 'Prepare the fixture report', purpose: original,
      completion_conditions: ['Report is delivered'], issue_numbers: [], goal_ids: [], assignee: null };
    const task = { draft, source_id: sourceId, parent_id: null, status: 'pending', condition_revision: 1,
      review_generation: 1, review_required: false, next_action: null, wait_reason: null, completion: null };
    const childDraft = { ...draft, id: 'home-child-fixture', title: 'Deliver source data', purpose: 'Prepare data' };
    const pendingChild = { ...task, draft: childDraft, parent_id: taskId };
    const child = { ...pendingChild, status: 'completed', completion: { condition_revision: 1, review_generation: 1, evidence: ['Fixture data delivered'] } };
    const source = { id: sourceId, project_key: projectKey, original,
      authority: { session_id: 'fixture-intake', turn_id: 'fixture-turn', prompt_sha256: createHash('sha256').update(original).digest('hex') } };
    const directory = join(preferences, 'request-tasks'); mkdirSync(directory, { recursive: true, mode: 0o700 });
    statePath = join(directory, 'state.json');
    writeFileSync(join(directory, 'state.initialized'), projectKey, { mode: 0o600 });
    const receipt = (actor: { kind: string; id: string }, operation_id: string, expected_revision: number,
      action: Record<string, unknown>, tasks: unknown[]) => {
      const request = { operation_id, expected_revision, reason: 'Fixture seed', action };
      return { operation_id, action: action.kind, request_digest: createHash('sha256').update(JSON.stringify([actor, request])).digest('hex'),
        revision: expected_revision + 1, actor, at, reason: request.reason, source_id: sourceId, tasks };
    };
    // The store records changed tasks in ID order and rejects any other order.
    writeFileSync(statePath, JSON.stringify({ schema_version: 1, project_key: projectKey, revision: 3,
      sources: { [sourceId]: source }, pending: [], tasks: { [taskId]: task, [childDraft.id]: child }, receipts: [
        receipt({ kind: 'intake', id: 'fixture-intake' }, 'fixture-capture', 0, { kind: 'capture', source }, []),
        receipt({ kind: 'pm', id: 'fixture-pm' }, 'fixture-decompose', 1, { kind: 'decompose', source_id: sourceId, root: draft, children: [childDraft] }, [pendingChild, task]),
        receipt({ kind: 'pm', id: 'fixture-pm' }, 'fixture-child-complete', 2, { kind: 'complete', task_id: childDraft.id, condition_revision: 1, review_generation: 1, evidence: ['Fixture data delivered'] }, [child]),
      ] }), { mode: 0o600 });
    writeFileSync(join(preferences, 'user-instructions.json'), JSON.stringify([{ id: 'fixture-policy', created_at: at, original: 'private fixture policy',
      summary: 'Keep the user informed', answer: 'Fixture answer', actions: [], issue_numbers: [], kind: 'standing', superseded_by: null }]));
    seedFixturePm(preferences, { registration: { session_id: SESSION, agent_id: 'codex', worktree_path: project, created_at: at } });
    writeFileSync(join(preferences, '../workspace.json'), JSON.stringify({ viewport: { x: 0, y: 0, zoom: 1 },
      windows: [{ id: 'pm-home-task', title: 'PM', preset: 'agent', geometry: { x: 30, y: 30, width: 1050, height: 720 },
        z_index: 1, status: 'stopped', session_id: SESSION, agent_id: 'codex', persist: true }], next_z_index: 2 }));
    mkdirSync(join(home, '.gwt/sessions'), { recursive: true });
    writeFileSync(join(home, '.gwt/sessions', `${SESSION}.toml`), `id = "${SESSION}"\nworktree_path = ${JSON.stringify(project)}\nbranch = "main"\nagent_id = { type = "Codex" }\nstatus = "Stopped"\ncreated_at = "${at}"\nupdated_at = "${at}"\nlast_activity_at = "${at}"\ndisplay_name = "PM"\n`);
  } });
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  try {
    const theme = info.project.name.includes('light') ? 'light' : 'dark';
    await page.addInitScript(value => localStorage.setItem('gwt:ui:theme', value), theme);
    await gotoLiveGwt(page, target.url);
    await page.evaluate(() => document.dispatchEvent(new CustomEvent('settings:open', { detail: { section: 'issues' } })));
    const startProject = page.locator('[data-settings-launch-action="project-autonomy"] [data-project-autonomy-action="start"]');
    await expect(startProject).toBeVisible();
    await startProject.click();
    await expect(page.locator('#app-foot-pm')).toHaveAttribute('data-pm-state', 'stopped', { timeout: 30000 });
    await page.goto(target.url);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    const composer = page.getByRole('textbox', { name: 'Message to the Project Manager' });
    await composer.fill('Keep this draft');
    await page.locator('[data-home-tasks]').click();
    const tasks = page.getByRole('region', { name: 'Themes' });
    await expect(tasks.getByText('Prepare the fixture report').first()).toBeVisible();
    const policies = tasks.getByRole('region', { name: 'Standing instructions' });
    await expect(policies.getByText('Keep the user informed')).toBeVisible();
    await expect(policies.getByRole('checkbox')).toHaveCount(0);
    await expect(tasks.getByText('Deliver source data')).toBeVisible();
    await expect(tasks.getByText('Subtasks: 1 of 1 completed')).toBeVisible();
    await tasks.locator('article').filter({ has: page.getByRole('heading', { name: 'Prepare the fixture report', exact: true }) }).getByRole('button', { name: 'View theme details' }).click();
    await expect(tasks.getByRole('heading', { name: 'Purpose' })).toBeVisible();
    await tasks.getByLabel('Reason').fill('Verified delivery');
    await tasks.getByLabel('Evidence').fill('Fixture report delivered');
    await tasks.getByRole('button', { name: 'Mark complete' }).click();
    await expect.poll(() => JSON.parse(readFileSync(statePath, 'utf8')).tasks[taskId].status).toBe('completed');
    await expect(tasks.getByText(/Theme change recorded/)).toBeVisible();
    await expect(tasks.getByLabel('Completed: Prepare the fixture report')).toBeChecked();
    await tasks.getByRole('button', { name: 'Reload details' }).click();
    await expect(tasks.getByLabel('Theme title')).toHaveValue('Prepare the fixture report');
    await tasks.getByLabel('Theme title').fill('Corrected fixture report');
    await tasks.getByLabel('Reason').fill('Correct the task title');
    await tasks.getByRole('button', { name: 'Save correction' }).click();
    await expect.poll(() => JSON.parse(readFileSync(statePath, 'utf8')).tasks[taskId].draft.title).toBe('Corrected fixture report');
    await expect(tasks.getByLabel('Completed: Corrected fixture report')).toBeChecked();
    await page.setViewportSize({ width: 400, height: 800 });
    await expect(tasks.getByRole('button', { name: 'Back to Home' })).toBeVisible();
    await tasks.getByRole('button', { name: 'Back to Home' }).click();
    await expect(composer).toHaveValue('Keep this draft');
    await page.locator('[data-home-tasks]').focus();
    await page.keyboard.press('Enter');
    await expect(tasks.getByLabel('Completed: Corrected fixture report')).toBeChecked();
    await page.setViewportSize({ width: 1280, height: 720 });
    expect(errors).toEqual([]);
    await tasks.evaluate(element => { element.scrollTop = 0; });
    const screenshot = info.outputPath(`home-tasks-${theme}.png`);
    await page.screenshot({ path: screenshot, fullPage: true, animations: 'disabled' });
    await info.attach('Home Tasks', { path: screenshot, contentType: 'image/png' });

    await tasks.getByRole('button', { name: 'View theme details: Corrected fixture report' }).click();
    await tasks.getByLabel('Reason').fill('Report needs another review');
    const reopen = tasks.getByRole('button', { name: 'Reopen theme' });
    await expect(reopen).toBeEnabled();
    await reopen.focus();
    await expect(reopen).toBeFocused();
    await page.keyboard.press('Enter');
    await expect.poll(() => JSON.parse(readFileSync(statePath, 'utf8')).tasks[taskId]).toMatchObject({
      status: 'pending', review_required: true, completion: null,
    });
    await expect(tasks.getByLabel('Completed: Corrected fixture report')).not.toBeChecked();
    await expect(tasks.getByText('PM reassessment required', { exact: true })).toBeVisible();
    await tasks.getByRole('button', { name: 'Reload details' }).click();
    await expect(tasks.getByText('PM reassessment is required before completion.')).toBeVisible();
    await tasks.getByLabel('Reason').fill('Verified delivery');
    await tasks.getByLabel('Evidence').fill('Fixture report delivered');
    await expect(tasks.getByRole('button', { name: 'Mark complete' })).toBeDisabled();
    await expect(tasks.getByRole('button', { name: 'Cancel theme' })).toBeEnabled();
    expect(errors).toEqual([]);
  } finally { await target.stop(); }
});

// The shell mounts only a terminal for PM windows. Exercise the exported
// surface against the real embedded module and its window model (#6943).
test('T-051 PM chat keeps a failed draft across themes and reports', async ({ page }, info) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  const theme = info.project.name.includes('light') ? 'light' : 'dark';
  await page.addInitScript(value => localStorage.setItem('gwt:ui:theme', value), theme);
  await gotoEmbeddedModules(page);
  await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
  const heldFields = await page.evaluate(async () => {
    const { createPmChat, createPmWindowModel } = await import(new URL('/pm-chat.js', location.href).href);
    const root = document.createElement('main');
    root.id = 'pm-chat-fixture';
    root.style.cssText = 'position:fixed;inset:0;z-index:10000';
    document.body.append(root);
    const model = createPmWindowModel();
    model.bindPmWindowState('pm', 'session');
    const view = createPmChat({ document, root, sessionId: 'session', onLogVisibility() {},
      onSend(text: string) {
        const request = model.requestPmChatSend('pm', text);
        root.dataset.sent = request.text;
        model.markPmChatSendUnavailable('pm');
      } });
    const unsubscribe = model.subscribePmWindowState((s: any) => s.windows.pm, view.update);
    const request = model.requestPmReports('pm');
    model.applyPmWindowReceiveEvent({ kind: 'pm_reports', id: 'pm', session_id: 'session',
      request_id: request.request_id, version: { epoch: 'fixture', revision: 1 }, snapshot: true,
      // An older host still sends the ledger; the window neither keeps nor shows it.
      reports: [{ id: 'one', kind: 'progress', created_at: '2026-12-21T00:00:00Z', body: 'Ledger entry' }],
      current: { request_tasks: { state: 'ready', revision: 1, total: 1, tasks: [
        { key: 'review', title: 'Review changes', status: 'pending', source_key: 'source' },
      ] } } });
    model.applyPmWindowReceiveEvent({ kind: 'pm_conversation', id: 'pm', session_id: 'session',
      snapshot: { conversation_id: 'chat', availability: 'ready', messages: [
        { id: 'request', role: 'user', text: 'Review <b>changes</b>', source_key: 'source' },
        { id: 'start', role: 'assistant', text: 'Checking changes' },
        { id: 'finish', role: 'assistant', text: 'Review scheduled' },
      ] } });
    root.addEventListener('cleanup', () => { unsubscribe(); view.dispose(); root.remove(); }, { once: true });
    return Object.keys(model.readPmWindowState().windows.pm);
  });
  const root = page.locator('#pm-chat-fixture');
  const click = (name: string) => root.getByRole('button', { name, exact: true }).click();
  try {
    expect(heldFields).toContain('current');
    expect(heldFields).not.toContain('reports');
    await click('Themes');
    await click('Show in conversation');
    const original = root.locator('[data-message-id="request"]');
    await expect(original).toBeFocused();
    await expect(original).toHaveText('Review <b>changes</b>');
    await root.getByText('1 earlier message').click();
    await expect(root.getByText('Checking changes')).toBeVisible();
    const draft = root.getByRole('textbox', { name: 'Message to PM' });
    await draft.fill('Review');
    await draft.press('Shift+Enter');
    await draft.pressSequentially('again');
    await draft.press('Enter');
    await expect(root).toHaveAttribute('data-sent', 'Review\nagain\r');
    await expect(root.locator('.pm-chat__composer-status')).toContainText('Your message is kept.');
    await click('Reports');
    await expect(root.locator('.pm-chat__body:visible .pm-chat__current')).toBeVisible();
    await expect(root.getByRole('log', { name: 'PM reports' })).toHaveCount(0);
    await expect(root).not.toContainText('Ledger entry');
    await click('Chat');
    await expect(draft).toHaveValue('Review\nagain');
    await expect(root.getByText('Checking changes')).toBeVisible();
    await expect(root.getByRole('button', { name: 'Send', exact: true })).toBeEnabled();
    const path = info.outputPath(`pm-chat-${theme}.png`);
    await root.screenshot({ path });
    await info.attach('PM chat', { path, contentType: 'image/png' });
  } finally {
    await root.dispatchEvent('cleanup');
  }
  expect(errors).toEqual([]);
});
