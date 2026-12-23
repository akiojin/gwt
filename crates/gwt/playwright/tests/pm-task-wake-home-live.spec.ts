import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { expect, test } from '@playwright/test';
import { seedFixturePm } from './_helpers/pm-state.cjs';

test('T-434618d Home hides automatic task wakes but preserves human text', async ({ page }, info) => {
  test.setTimeout(90000);
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  const checkHome = process.env.GWT_PLAYWRIGHT_CHECK_HOME;
  const project = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT;
  const projectHash = process.env.GWT_PLAYWRIGHT_PROJECT_HASH;
  test.skip(!base || !checkHome || !project || !projectHash, 'requires an isolated browser-check checkout instance');
  expect(basename(realpathSync(checkHome!))).toMatch(/^gwt-fresh-home\./);
  expect(existsSync(join(checkHome!, '.gwt', 'browser-check-owned'))).toBe(true);
  expect(projectHash).toMatch(/^[a-f0-9]{16}$/);
  expect(realpathSync(project!)).toBe(realpathSync(process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT!));
  expect(['127.0.0.1', 'localhost', '[::1]']).toContain(new URL(base!).hostname);
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  const theme = info.project.name.includes('light') ? 'light' : 'dark';
  const session = randomUUID(), native = randomUUID();
  const timestamp = '2026-12-23T00:00:00Z';
  const periodic = '[gwt] Scheduled supervision tick: reconcile now: read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close).';
  const steering = 'Steer stalled/off-scope/waiting launches via `board.post` or `pm.message.send` (never past Issues); act/escalate on CI-RED/AUTO-MERGE-STALLED PRs, gone owners, and pending gwt-feedback before judging no change.';
  const execution = "Keep the turn responsive: run gwtd reads directly only within the contract's 5-second outer deadline; start `daemon.subscribe` with `params.timeout_seconds:5` as a background task and do not wait for it.";
  const reporting = 'Full supervision continues; submit material changes through `pm.report.post` `submission` (max 6 summary lines, full details); unchanged report state stays silent while PR/triage work advances.';
  const suffix = [steering, execution, reporting].join(' ');
  const oldWake = `${periodic} ${suffix}`;
  const newWake = `${periodic} Read ` + '`pm.request_tasks.read`' + `; absent or unreadable is unresolved. ${suffix}`;
  const mixed = `Human asks about this wake:\n${newWake}`;
  const records = [
    { type: 'session_meta', payload: { id: native, cwd: project } },
    { type: 'response_item', payload: { type: 'message', role: 'user', id: 'old-wake', content: [{ type: 'input_text', text: oldWake }] } },
    { type: 'response_item', payload: { type: 'message', role: 'user', id: 'new-wake', content: [{ type: 'input_text', text: newWake }] } },
    { type: 'response_item', payload: { type: 'message', role: 'user', id: 'human', content: [{ type: 'input_text', text: 'Human request stays visible' }] } },
    { type: 'response_item', payload: { type: 'message', role: 'user', id: 'mixed', content: [{ type: 'input_text', text: mixed }] } },
    { type: 'response_item', payload: { type: 'message', role: 'assistant', id: 'answer', content: [{ type: 'output_text', text: 'PM answer stays visible' }] } },
  ];
  const nativeDir = join(checkHome!, '.codex', 'sessions', '2026', '12', '23');
  mkdirSync(nativeDir, { recursive: true });
  writeFileSync(join(nativeDir, `rollout-2026-12-23T00-00-00-${native}.jsonl`), records.map(record => JSON.stringify(record)).join('\n') + '\n');
  const sessionsDir = join(checkHome!, '.gwt', 'sessions');
  mkdirSync(sessionsDir, { recursive: true });
  writeFileSync(join(sessionsDir, `${session}.toml`), `id = ${JSON.stringify(session)}\nworktree_path = ${JSON.stringify(project)}\nbranch = "main"\nagent_id = { type = "Codex" }\nagent_session_id = ${JSON.stringify(native)}\nstatus = "Stopped"\ncreated_at = ${JSON.stringify(timestamp)}\nupdated_at = ${JSON.stringify(timestamp)}\nlast_activity_at = ${JSON.stringify(timestamp)}\ndisplay_name = "PM"\n`);
  const preferences = join(checkHome!, '.gwt', 'projects', projectHash!, 'project-state');
  seedFixturePm(preferences, { registration: { session_id: session, agent_id: 'codex', worktree_path: project, created_at: timestamp } });
  await page.addInitScript(value => localStorage.setItem('gwt:ui:theme', value), theme);
  await page.goto(base!);
  await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
  const log = page.locator('[data-home]').getByRole('log');
  await expect(log.getByText('Human request stays visible', { exact: true })).toBeVisible({ timeout: 30000 });
  await expect(log.getByText('PM answer stays visible', { exact: true })).toBeVisible();
  await expect(log.locator('.gwt-home__msg--me')).toHaveCount(2);
  await expect(log.locator('.gwt-home__msg--me').filter({ hasText: 'Human asks about this wake:' })).toBeVisible();
  expect(errors).toEqual([]);
  const screenshot = info.outputPath(`task-wake-home-${theme}.png`);
  await page.screenshot({ path: screenshot, fullPage: true });
  await info.attach('Task wake conversation filtering', { path: screenshot, contentType: 'image/png' });
});
