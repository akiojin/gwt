/* Issues #4158 / #6211 — selected labels and next-scan admission through the real
 * checkout backend, in both Operator themes. Requires a browser-check fresh
 * HOME with PM/Issues disabled and a PATH gh fixture serving matching,
 * nonmatching and unlabelled open Issues, plus a repository label catalog
 * containing allowed_label and agent-ready. GWT_PLAYWRIGHT_BASE_URL / CHECK_HOME /
 * PROJECT_ROOT identify the fresh launch. CHECK_HOME/url contains its URL;
 * CHECK_HOME/issue-4158-isolated.json records LabelsFixture below.
 */
import { spawnSync } from "node:child_process";
import { readFile, realpath } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { gotoLiveGwt, sendLiveGwtEvent, withLiveGwtBackendLock } from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";
const CHECK_HOME = process.env.GWT_PLAYWRIGHT_CHECK_HOME ?? "";
const PROJECT = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? "";

type LabelsFixture = {
  project: string;
  repo_hash: string;
  allowed_label: string;
  expected_excluded_issues: number[];
  expected_admitted_issues: number[];
};

async function isolatedFixture() {
  expect(CHECK_HOME, "requires a browser-check fresh HOME").not.toBe("");
  expect(PROJECT, "requires the launch checkout").not.toBe("");
  const home = await realpath(CHECK_HOME);
  const project = await realpath(PROJECT);
  expect(home).not.toBe(await realpath(homedir()));
  const fixture: LabelsFixture = JSON.parse(await readFile(join(home, "issue-4158-isolated.json"), "utf8"));
  expect(await realpath(fixture.project)).toBe(project);
  expect(fixture.repo_hash).toMatch(/^[a-zA-Z0-9_-]+$/);
  expect(fixture.allowed_label.trim()).not.toBe("");
  expect(fixture.expected_excluded_issues.length, "seed nonmatching/unlabelled open Issues").toBeGreaterThan(0);
  expect(fixture.expected_admitted_issues.length, "seed an Issue matching the allowed label").toBeGreaterThan(0);
  const preferences = join(home, ".gwt/projects", fixture.repo_hash, "project-state");
  const pm = JSON.parse(await readFile(join(home, ".gwt/machine-state/pm-settings.json"), "utf8"));
  expect(pm.settings.auto_start).toBe(false);
  const servedUrl = (await readFile(join(home, "url"), "utf8")).trim();
  expect(new URL(BASE).origin).toBe(new URL(servedUrl).origin);
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("GWT_")));
  env.HOME = home;
  env.USERPROFILE = home;
  const cli = (operation: string, params: Record<string, unknown> = {}) => {
    const result = spawnSync(join(project, "target/debug/gwtd"), [], {
      cwd: project, env, encoding: "utf8", timeout: 30_000,
      input: JSON.stringify({ schema_version: 1, operation, params: { ...params, project_root: project } }),
    });
    expect(result.status, `${operation}: ${result.stderr}`).toBe(0);
    const envelope = JSON.parse(result.stdout);
    expect(envelope.ok, `${operation}: ${envelope.error ?? "refused"}`).toBe(true);
    return JSON.parse(envelope.output);
  };
  return { fixture, preferences, cli };
}

test.describe("Issues allowed labels (live backend)", () => {
  test.skip(!BASE, "requires an isolated checkout gwt instance");
  test.setTimeout(180_000);
  test.use({ viewport: { width: 1440, height: 1000 } });

  test("saves any-of labels, displays scan exclusions and restores all-label admission", async ({ page }, testInfo) => {
    await withLiveGwtBackendLock(BASE, testInfo, async () => {
      const { fixture, preferences, cli } = await isolatedFixture();
      const before = cli("issue.monitor.status");
      expect(before.enabled).toBe(false);
      expect(before.autonomous_mode).toBe(false);
      expect(before.active_launches).toEqual([]);
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      await gotoLiveGwt(page, BASE, { enableTestBridge: true });
      await page.waitForFunction(() => ((window as any).__gwtPlaywrightMessages ?? [])
        .some(({ payload }: any) => payload.kind === "workspace_state"));
      await expect(page.locator("#close-project-button")).toBeVisible();
      const windows = page.locator('.workspace-window[data-preset="issue"]');
      const created = !(await windows.count());
      if (created) await sendLiveGwtEvent(page, {
        kind: "create_window", preset: "issue", bounds: { x: 60, y: 50, width: 1120, height: 820 },
      });
      await expect(windows.first()).toBeVisible();
      const windowId = await windows.first().getAttribute("data-id");
      const surface = page.locator(`.workspace-window[data-id="${windowId}"]`);
      const settings = page.locator('.workspace-window[data-preset="settings"]');
      const createdSettings = !(await settings.count());
      const issues = settings.locator('[data-settings-panel="issues"]');
      const labels = issues.getByRole("group", { name: "Allowed labels", exact: true });
      const allowed = labels.getByRole("checkbox", { name: fixture.allowed_label, exact: true });
      const ready = labels.getByRole("checkbox", { name: "agent-ready", exact: true });
      const openIssues = async () => {
        await page.locator('[data-surface="issues"]').click();
        await surface.getByRole("button", { name: "Issues settings", exact: true }).click();
        await expect(settings.locator('[data-settings-tab="issues"]')).toHaveAttribute("aria-selected", "true");
        await expect(issues).toBeVisible();
        await expect(settings.locator(".issue-bridge-root")).toHaveCount(0);
      };
      try {
        await sendLiveGwtEvent(page, { kind: "set_issue_monitor_allowed_labels", allowed_labels: [] });
        await expectSavedLabels(page, []);
        await openIssues();
        await expect(labels).toBeVisible();
        await expect(labels.locator('input[type="text"]')).toHaveCount(0);
        await expect(allowed).not.toBeChecked();
        // A rejected Settings write must leave the next edit usable.
        await page.evaluate(() => {
          const originalSend = WebSocket.prototype.send;
          WebSocket.prototype.send = function (data) {
            const request = typeof data === "string" ? JSON.parse(data) : null;
            if (request?.kind !== "set_issue_monitor_allowed_labels") return originalSend.call(this, data);
            WebSocket.prototype.send = originalSend;
            queueMicrotask(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({
              kind: "issue_monitor_toast", level: "error", message: "Issues Busy: allowed labels were not saved.",
            }) })));
          };
        });
        await allowed.click();
        await page.waitForFunction(() => ((window as any).__gwtPlaywrightMessages ?? []).some((entry: any) =>
          entry.payload.kind === "issue_monitor_toast" && entry.payload.message === "Issues Busy: allowed labels were not saved."));
        expect(cli("issue.monitor.status").allowed_labels).toEqual([]);
        await sendLiveGwtEvent(page, { kind: "list_issue_monitor" });
        await expect(allowed).not.toBeChecked();
        await allowed.click();
        await expectSavedLabels(page, [fixture.allowed_label]);
        await ready.click();
        await expectSavedLabels(page, [fixture.allowed_label, "agent-ready"]);
        const persisted = JSON.parse(await readFile(join(preferences, "issue-monitor.json"), "utf8"));
        expect(persisted.allowed_labels).toEqual([fixture.allowed_label, "agent-ready"]);

        // Save requests the next scan. Read its actual admission projection;
        // a changed input or an old status frame is insufficient evidence.
        await expect.poll(() => latestStatus(page).then(status => [...(status?.label_excluded_issues ?? [])].sort((a, b) => a - b)),
          { timeout: 75_000, intervals: [1_000, 2_000, 5_000] }).toEqual([...fixture.expected_excluded_issues].sort((a, b) => a - b));
        const scanned = await latestStatus(page);
        expect(scanned.label_excluded_count).toBe(fixture.expected_excluded_issues.length);
        const admission = cli("issue.monitor.status");
        expect(admission.allowed_labels).toEqual([fixture.allowed_label, "agent-ready"]);
        expect(admission.label_excluded_issues.slice().sort((a: number, b: number) => a - b))
          .toEqual(fixture.expected_excluded_issues.slice().sort((a, b) => a - b));
        const admitted = admission.inbox.map((issue: any) => issue.issue_number);
        for (const number of fixture.expected_admitted_issues) expect(admitted).toContain(number);
        for (const number of fixture.expected_excluded_issues) expect(admitted).not.toContain(number);

        await gotoLiveGwt(page, BASE, { enableTestBridge: true });
      await page.waitForFunction(() => ((window as any).__gwtPlaywrightMessages ?? [])
        .some(({ payload }: any) => payload.kind === "workspace_state"));
        await expectSavedLabels(page, [fixture.allowed_label, "agent-ready"]);
        await openIssues();
        await expect(allowed).toBeChecked();
        await expect(ready).toBeChecked();
        await allowed.focus();
        const cursor = await page.evaluate(() => (window as any).__gwtPlaywrightMessageSequence);
        await sendLiveGwtEvent(page, { kind: "list_issue_monitor" });
        await page.waitForFunction(before => ((window as any).__gwtPlaywrightMessages ?? [])
          .some((entry: any) => entry.sequence > before && entry.payload.kind === "issue_monitor_status"), cursor);
        await expect(allowed).toBeFocused();
        await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.endsWith("light") ? "light" : "dark");
        await testInfo.attach(`allowed-labels-${testInfo.project.name}`, { body: await issues.screenshot(), contentType: "image/png" });
        await allowed.click();
        await expectSavedLabels(page, ["agent-ready"]);
        await ready.click();
        await expectSavedLabels(page, []);
        await expect(allowed).not.toBeChecked();
        await expect(ready).not.toBeChecked();
        await expect.poll(() => cli("issue.monitor.status").label_excluded_issues,
          { timeout: 75_000, intervals: [1_000, 2_000, 5_000] }).toEqual([]);
        const after = cli("issue.monitor.status");
        expect(after.enabled).toBe(false);
        expect(after.autonomous_mode).toBe(false);
        expect(after.active_launches).toEqual([]);
        expect(after.label_excluded_issues).toEqual([]);
        expect(errors).toEqual([]);
      } finally {
        await sendLiveGwtEvent(page, { kind: "set_issue_monitor_allowed_labels", allowed_labels: before.allowed_labels ?? [] });
        await expectSavedLabels(page, before.allowed_labels ?? []);
        if (!page.isClosed() && (createdSettings || created)) {
          await page.locator('button[data-surface="agents"]').click();
          if (createdSettings) {
            for (const id of await settings.evaluateAll(windows => windows.map(window => window.getAttribute("data-id")))) {
              await sendLiveGwtEvent(page, { kind: "close_window", id });
            }
          }
        }
        if (created && !page.isClosed()) await sendLiveGwtEvent(page, { kind: "close_window", id: windowId });
      }
    });
  });
});

async function latestStatus(page: Page): Promise<any> {
  return page.evaluate(() => {
    const messages = ((window as any).__gwtPlaywrightMessages ?? [])
      .filter(({ payload }: any) => payload.kind === "issue_monitor_status");
    return messages.at(-1)?.payload.status;
  });
}

async function expectSavedLabels(page: Page, expected: string[]) {
  await expect.poll(async () => {
    await sendLiveGwtEvent(page, { kind: "list_issue_monitor" });
    return (await latestStatus(page))?.allowed_labels;
  }, { timeout: 30_000, intervals: [1_000, 2_000, 5_000] }).toEqual(expected);
}
