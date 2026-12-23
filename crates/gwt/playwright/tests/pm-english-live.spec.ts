/* Issue #5349 AC-EN4: fixed UI text against an isolated backend. */
import { expect, test } from '@playwright/test';
import { startExactRelaunchFixture } from './_helpers/exact-relaunch';
import { gotoLiveGwt } from './_helpers/live-gwt';

const CJK = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;

test.describe('English application UI', () => {
  test.skip(process.env.GWT_PLAYWRIGHT_EXACT_RELAUNCH !== '1', 'requires checkout gwt/gwtd binaries');
  test.use({ viewport: { width: 1440, height: 1000 } });
  test.setTimeout(90_000);

  test('Home, Issues, Settings and notifications keep fixed labels in English', async ({ page }, info) => {
    const target = await startExactRelaunchFixture(info, { page });
    try {
      const errors: string[] = [];
      page.on('pageerror', error => errors.push(error.message));
      page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
      const theme = info.project.name.includes('light') ? 'light' : 'dark';
      await page.addInitScript(value => localStorage.setItem('gwt:ui:theme', value), theme);
      // Authored messages, project titles and the PM's name may use any language.
      // Inspect only the fixed text around them.
      await page.goto(target.url);
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      const home = page.locator('[data-home]');
      await expect(home.getByRole('button', { name: 'Themes', exact: true })).toBeVisible({ timeout: 30_000 });
      await expect(home.getByRole('textbox', { name: 'Message to the Project Manager', exact: true })).toBeVisible();
      const fixedHome = await home.locator('[data-home-greeting] > :not(.gwt-home__meta), [data-home-tasks], .gwt-home__composer button')
        .allTextContents();
      expect(fixedHome.join('').trim()).not.toBe('');
      expect(fixedHome.join('\n')).not.toMatch(CJK);
      const homeScreenshot = info.outputPath(`english-home-${theme}.png`);
      await home.screenshot({ path: homeScreenshot });
      await info.attach(`english-home-${theme}`, { path: homeScreenshot, contentType: 'image/png' });

      await gotoLiveGwt(page, target.url, { enableTestBridge: true });
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await page.locator('[data-surface="issues"]').click();
      const settings = page.locator('.workspace-window[data-preset="settings"]');
      const issues = page.locator('.workspace-window[data-preset="issue"]');
      await expect(issues.locator('.settings-root')).toHaveCount(0);
      await expect(issues).toHaveCount(1);
      await expect(issues.locator('.issue-bridge-root')).toBeVisible();
      await expect(issues.getByRole('group', { name: 'Issue view mode', exact: true })).toBeVisible();
      await expect(issues.getByRole('button', { name: 'Refresh cached work items', exact: true })).toBeVisible();
      await expect(issues.getByRole('switch', { name: 'Autonomous mode', exact: true })).toBeVisible();
      const fixedIssues = await issues.locator('.workspace-toolbar, .knowledge-monitor-bar').allTextContents();
      expect(fixedIssues.join('\n')).not.toMatch(CJK);
      expect(await issues.locator('.knowledge-search').getAttribute('placeholder')).not.toMatch(CJK);
      const issuesScreenshot = info.outputPath(`english-issues-${theme}.png`);
      await issues.screenshot({ path: issuesScreenshot });
      await info.attach(`english-issues-${theme}`, { path: issuesScreenshot, contentType: 'image/png' });

      await issues.getByRole('button', { name: 'Issues settings', exact: true }).click();
      const issuesSettings = settings.locator('[data-settings-panel="issues"]');
      await expect(settings.locator('[data-settings-tab="issues"]')).toHaveAttribute('aria-selected', 'true');
      await expect(issuesSettings).toBeVisible();
      await expect(issuesSettings.getByLabel('Max active', { exact: true })).toHaveCount(0);
      await expect(issuesSettings.getByLabel('Autonomous', { exact: true })).toBeVisible();
      await expect(issuesSettings.getByLabel('Allowed labels', { exact: true })).toBeVisible();
      // Generated member names may use any language: "<n>. <name>" legends and
      // "<name> (<agent>)" choices. Remove those names, not the text around them.
      const memberNames = await issuesSettings.evaluate(panel => [
        ...[...panel.querySelectorAll<HTMLElement>('fieldset[data-profile-label]')].map(row => row.dataset.profileLabel!),
        ...[...panel.querySelectorAll('select[data-profile-field="agent_member_id"] option, select[data-profile-field="new"] option')]
          .map(option => option.textContent!.match(/^(.+) \([^()]+\)$/)?.[1] ?? ''),
      ].filter(Boolean));
      expect(memberNames.reduce((text, name) => text.replaceAll(name, ''), await issuesSettings.innerText())).not.toMatch(CJK);
      await settings.locator('[data-settings-tab="system"]').click();
      const system = settings.locator('[data-settings-panel="system"]');
      await expect(system).toBeVisible();
      await expect(system.getByLabel('Output Language', { exact: true })).toBeVisible();
      await expect(system.locator('option[value="ja"]')).toHaveText('日本語');
      expect((await system.innerText()).replace('日本語', '')).not.toMatch(CJK);
      expect((await settings.locator('[data-settings-tab]').allTextContents()).join('\n')).not.toMatch(CJK);
      const settingsScreenshot = info.outputPath(`english-settings-${theme}.png`);
      await settings.screenshot({ path: settingsScreenshot });
      await info.attach(`english-settings-${theme}`, { path: settingsScreenshot, contentType: 'image/png' });

      await page.locator('#op-notifications-button').click();
      const notifications = page.getByRole('dialog', { name: 'Notifications', exact: true });
      await expect(notifications).toBeVisible();
      await notifications.getByRole('button', { name: 'Clear all', exact: true }).click();
      await expect(notifications.getByText('No notifications yet', { exact: true })).toBeVisible();
      await expect(notifications.getByRole('button', { name: 'Close notifications', exact: true })).toBeVisible();
      expect(await notifications.innerText()).not.toMatch(CJK);
      const notificationsScreenshot = info.outputPath(`english-notifications-${theme}.png`);
      await notifications.screenshot({ path: notificationsScreenshot });
      await info.attach(`english-notifications-${theme}`, { path: notificationsScreenshot, contentType: 'image/png' });
      expect(errors).toEqual([]);
    } finally { await target.stop(); }
  });
});
