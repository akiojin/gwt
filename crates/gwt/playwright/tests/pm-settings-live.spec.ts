/* SPEC-3431 FR-132 — live Project Manager Settings verification. */
import { expect, test } from "@playwright/test";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { realpathSync } from "node:fs";
import {
  sendLiveGwtEvent,
  gotoLiveGwt,
  openLiveGwtProject,
  withLiveGwtBackendLock,
} from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "http://127.0.0.1:0/";

test.describe("Project Manager Settings", () => {
  test.skip(!process.env.GWT_PLAYWRIGHT_BASE_URL, "no GWT_PLAYWRIGHT_BASE_URL set");
  test.use({ viewport: { width: 1440, height: 900 } });
  test.setTimeout(60_000);

  test("PM registration repair clears stale choices and confirms the current revision", async ({ page }, info) => {
    await withLiveGwtBackendLock(BASE, info, async () => {
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      const theme = info.project.name.endsWith("light") ? "light" : "dark";
      await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
      await gotoLiveGwt(page, BASE);
      // Exercise the embedded controller without altering a real PM registration.
      await page.evaluate(async () => {
        const path = "/pm-settings-panel.js";
        const { createPmSettingsPanel } = await import(path);
        const host = document.createElement("dialog");
        document.body.append(host);
        host.showModal();
        const sent: unknown[] = [];
        const panel = createPmSettingsPanel({
          document, projectKey: "fixture", send: (message: unknown) => sent.push(message),
        });
        panel.mount(host);
        panel.applyStatus({ project_key: "fixture", available: false });
        const receive = (revision: string) => panel.applyRepair({
          project_key: "fixture", revision, reason: "Invalid registration",
          candidates: [{ session_id: "local", agent_id: "codex", created_at: "2026-12-14" }],
        });
        Object.assign(window, { repairFixture: { receive, sent } });
      });
      const panel = page.locator("dialog[open]").filter({ has: page.locator('[data-role="pm-repair"]') });
      await panel.locator('[data-role="pm-repair"]').click();
      const receive = (revision: string) =>
        page.evaluate(value => (window as any).repairFixture.receive(value), revision);
      await receive("first");
      const select = panel.locator('[data-role="pm-repair-session"]');
      const register = panel.locator('[data-role="pm-repair-register"]');
      await select.selectOption("local");
      await expect(register).toBeEnabled();
      await receive("current");
      await expect(select).toHaveValue("");
      await expect(register).toBeDisabled();
      await select.selectOption("local");
      page.once("dialog", dialog => dialog.accept());
      await register.click();
      await expect(panel.getByText("Saving registration…")).toBeVisible();
      expect(await page.evaluate(() => (window as any).repairFixture.sent)).toEqual([
        { kind: "get_pm_repair", project_key: "fixture" },
        { kind: "repair_pm_registration", project_key: "fixture", revision: "current", session_id: "local" },
      ]);
      expect(errors).toEqual([]);
    });
  });

  test("rail routing, pause/resume, validation, persistence, and theme remain live", async ({
    page,
  }, testInfo) => {
    await withLiveGwtBackendLock(BASE, testInfo, async () => {
      const consoleErrors: string[] = [];
      const pageErrors: string[] = [];
      const failedResources: string[] = [];
      page.on("console", (message) => {
        if (message.type() === "error") consoleErrors.push(message.text());
      });
      page.on("pageerror", (error) => pageErrors.push(error.message));
      page.on("response", (response) => {
        if (response.status() >= 400) {
          failedResources.push(`${response.status()} ${response.url()}`);
        }
      });

      await gotoLiveGwt(page, BASE, { enableTestBridge: true });
      await openLiveGwtProject(page, PROJECT_ROOT);
      await expectActiveProject(page);
      await openProjectManagerSettings(page);
      const sharedMount = await mountSharedPmSettings(page);

      const agents = page.locator(
        '.agents-surface:not(.agents-surface--preview)',
      );
      const panel = agents.locator(
        '[data-role="pm-project-operations"]',
      );
      const interval = panel.locator('[data-role="pm-loop-interval"]');
      const intervalError = panel.locator(
        '[data-role="pm-loop-interval-error"]',
      );
      // Issue #7728 AC-2: the patrol has no Pause/Resume of its own.
      const autonomyStatus = panel.locator('[data-role="pm-autonomy-status"]');
      const sharedStatus = page.locator(
        '#pm-settings-shared-test-mount [data-role="pm-autonomy-status"]',
      );
      const launcher = page.locator("#op-pm-entry");

      await expect(agents).toBeVisible();
      await expect(
        agents.locator('[data-tab="team"]'),
      ).toHaveAttribute("aria-selected", "true");
      await expect(panel).toBeVisible();
      await expect(interval).toHaveValue("60");
      await expect(sharedMount).toHaveValue("60");
      const originalInterval = await interval.inputValue();
      await expect(panel.locator('[data-role="pm-pause-toggle"]')).toHaveCount(0);
      const originalPmState = await launcher.getAttribute("data-pm-state");
      const originalPmCount = await page.locator('.workspace-window[data-pm="true"]').count();
      const originalMonitorEnabled = await monitorEnabled(page);
      const originalPatrol = originalMonitorEnabled ? "Autonomous loop active" : "Issues monitoring stopped";
      async function expectPatrol(expected: string, shared = false) {
        const statuses = shared ? [autonomyStatus, sharedStatus] : [autonomyStatus];
        for (const status of statuses) {
          if (originalPmState === "running") await expect(status).toHaveText(expected);
          else {
            await expect(status).toBeHidden();
            await expect(status).toHaveText("");
          }
        }
      }
      await expectPatrol(originalPatrol, true);

      try {
        await interval.focus();
        const burst = await page.evaluate(async () => {
          const panels = [
            document.querySelector('.agents-surface:not(.agents-surface--preview) [data-role="pm-project-operations"]')!,
            document.getElementById("pm-settings-shared-test-mount")!,
          ];
          const lines = panels.map(root => root.querySelector('[data-role="pm-running-as"]')!);
          const before = lines.map(line => line.textContent);
          const active = document.activeElement;
          const status = (window as any).__gwtPlaywrightMessages.findLast((entry: any) =>
            entry.payload?.kind === "pm_status").payload;
          const renders = [0, 0];
          const observers = lines.map((line, index) => {
            const observer = new MutationObserver(records => { renders[index] += records.length; });
            // React updates the existing text node, while replacing textContent
            // replaces a child. Count both paths against the same one-write limit.
            observer.observe(line, { childList: true, characterData: true, subtree: true });
            return observer;
          });
          try {
            // The bridge calls receive synchronously, after transport batching.
            // Measure the Agents panel and its shared controller mount.
            for (let index = 1; index <= 50; index++) {
              window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
                detail: { ...status, is_running: true, running_agent_id: "codex",
                  running_model: `frame-${index}`, running_reasoning: null,
                  agent_options: [{ id: "codex", name: "Codex" }], loop_interval_secs: 60 + index,
                  loop_interval_secs_decimal: String(60 + index) },
              }));
            }
            const immediate = lines.map(line => line.textContent);
            await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
            return { unchanged: immediate.every((text, index) => text === before[index]),
              renders, latest: lines.map(line => line.textContent),
              values: panels.map(root => (root.querySelector('[data-role="pm-loop-interval"]') as HTMLInputElement).value),
              focusRetained: document.activeElement === active };
          } finally {
            observers.forEach(observer => observer.disconnect());
            window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: status }));
          }
        });
        expect(burst).toEqual({ unchanged: true, renders: [1, 1],
          latest: ["Running as: Codex · Model: frame-50", "Running as: Codex · Model: frame-50"],
          values: ["110", "110"], focusRetained: true });
        await testInfo.attach("pm-settings-frame-burst", { body: JSON.stringify(burst), contentType: "application/json" });
        await expect(interval).toHaveValue(originalInterval);

        await injectPmStatus(page, { available: false });
        await expect(interval).toHaveValue("60");
        await expect(interval).toBeDisabled();
        await expect(sharedMount).toHaveValue("60");
        await expect(sharedMount).toBeDisabled();
        // Issue #8511: an unavailable PM is not patrolling; the state line says why.
        await expect(autonomyStatus).toBeHidden();
        await expect(sharedStatus).toBeHidden();
        await expect(panel.locator('[data-role="pm-running-as"]')).toHaveText("Project Manager unavailable for this project.");

        const refreshCursor = await messageCursor(page);
        // Issue #4538: a Project tab re-hydrates through its own scope
        // (re-selecting the bound tab is a no-op in a per-project URL).
        await sendLiveGwtEvent(page, { kind: "frontend_ready" });
        await waitForPmInterval(page, refreshCursor, originalInterval);
        await expect(interval).toHaveValue(originalInterval);
        await expect(interval).toBeEnabled();
        await expect(sharedMount).toHaveValue(originalInterval);
        await expect(sharedMount).toBeEnabled();
        await expectPatrol(originalPatrol, true);

        await interval.fill("9");
        await interval.press("Tab");
        await expect(intervalError).toContainText("at least 10 seconds");
        await expect(interval).toHaveAttribute("aria-invalid", "true");

        const tenCursor = await messageCursor(page);
        await interval.fill("10");
        await interval.press("Tab");
        await waitForPmInterval(page, tenCursor, "10");
        await expect(sharedMount).toHaveValue("10");
        await expect(intervalError).toBeHidden();
        await expect(interval).toHaveAttribute("aria-invalid", "false");

        // Issue #7728: the one project stop pauses the patrol together with
        // Issues assignment, and keeps the PM resident.
        const pauseCursor = await messageCursor(page);
        await sendLiveGwtEvent(page, { kind: "set_project_autonomy", running: false });
        await waitForPmPaused(page, pauseCursor, true);
        await expectPatrol("Autonomous loop stopped with the project", true);
        await expect(launcher).toHaveAttribute("data-pm-paused", "true");
        await expect(launcher).toHaveAttribute("data-pm-state", originalPmState!);
        await expect(page.locator('.workspace-window[data-pm="true"]')).toHaveCount(originalPmCount);
        expect(await monitorEnabled(page)).toBe(false);

        await page.reload();
        await suppressStartupOverlays(page);
        await expectActiveProject(page);
        await openProjectManagerSettings(page);
        const reloadedInterval = pmInterval(page);
        await expect(reloadedInterval).toHaveValue("10");
        await expectPatrol("Autonomous loop stopped with the project");
        await expect(launcher).toHaveAttribute("data-pm-paused", "true");

        const expectedTheme = testInfo.project.name.endsWith("light")
          ? "light"
          : "dark";
        await expect(page.locator("html")).toHaveAttribute(
          "data-theme",
          expectedTheme,
        );

        await testInfo.attach(`pm-settings-${expectedTheme}`, {
          body: await agents.screenshot(),
          contentType: "image/png",
        });
        const screenshotDir = process.env.GWT_PM_SETTINGS_SCREENSHOT_DIR;
        if (screenshotDir) {
          await agents.screenshot({
            path: join(screenshotDir, `pm-settings-${expectedTheme}.png`),
          });
        }

        // Restore the original state through the same operation.
        const resumeCursor = await messageCursor(page);
        await sendLiveGwtEvent(page, { kind: "set_project_autonomy", running: originalMonitorEnabled });
        if (originalMonitorEnabled) await waitForPmPaused(page, resumeCursor, false);
        else {
          // A project that never assigned work restores only its PM patrol.
          await sendLiveGwtEvent(page, { kind: "set_pm_paused", paused: false });
          await waitForPmPaused(page, resumeCursor, false);
        }
        await expectPatrol(originalPatrol);
        await expect(launcher).toHaveAttribute("data-pm-paused", "false");
        await expect(launcher).toHaveAttribute("data-pm-state", originalPmState!);
        await expect(page.locator('.workspace-window[data-pm="true"]')).toHaveCount(originalPmCount);
        expect(await monitorEnabled(page)).toBe(originalMonitorEnabled);

        await reloadedInterval.scrollIntoViewIfNeeded();
        await expect(reloadedInterval).toBeVisible();
        await testInfo.attach(`pm-settings-${expectedTheme}-interval`, {
          body: await agents.screenshot(),
          contentType: "image/png",
        });
        if (screenshotDir) {
          await agents.screenshot({
            path: join(
              screenshotDir,
              `pm-settings-${expectedTheme}-interval.png`,
            ),
          });
        }

        expect(failedResources).toEqual([]);
        expect(consoleErrors).toEqual([]);
        expect(pageErrors).toEqual([]);
      } finally {
        try {
          const restoreCursor = await messageCursor(page);
          await sendLiveGwtEvent(page, { kind: "set_pm_paused", paused: false });
          await waitForPmPaused(page, restoreCursor, false);
        } finally {
          await restoreInterval(page, originalInterval);
        }
      }
    });
  });
});

const PROJECT_ROOT = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? "";
async function expectActiveProject(page: any): Promise<void> {
  expect(PROJECT_ROOT).not.toBe("");
  const projectKey = new URL(page.url()).pathname.match(/^\/p\/([0-9a-f]{16})$/)?.[1];
  expect(projectKey, "PM Settings must stay bound to a Project route").toBeTruthy();
  await expect(page.locator("#close-project-button")).toBeVisible();
  const projectRoot = await page.waitForFunction((key: string) => {
    const state = (window as any).__gwtPlaywrightMessages?.findLast((entry: any) =>
      entry.payload?.kind === "workspace_state"
      && entry.payload.workspace.tabs.length === 1
      && entry.payload.workspace.tabs[0].project_key === key);
    return state?.payload.workspace.tabs[0].project_root;
  }, projectKey).then((handle: any) => handle.jsonValue());
  // Recent reopen canonicalizes a worktree to its repository root. Accept
  // those two identities, never the helper's unrelated Recent fallback.
  const commonDirectory = execFileSync("git", ["-C", PROJECT_ROOT, "rev-parse",
    "--path-format=absolute", "--git-common-dir"], { encoding: "utf8" }).trim();
  expect([realpathSync(PROJECT_ROOT), dirname(realpathSync(commonDirectory))])
    .toContain(realpathSync(projectRoot));
}

async function mountSharedPmSettings(page: any): Promise<any> {
  await page.evaluate(() => {
    const mount = document.createElement("section");
    mount.id = "pm-settings-shared-test-mount";
    mount.hidden = true;
    document.body.appendChild(mount);
    (window as any).__gwtPmSettingsTestApi.mount(mount);
  });
  return page.locator(
    '#pm-settings-shared-test-mount [data-role="pm-loop-interval"]',
  );
}

async function injectPmStatus(page: any, detail: unknown): Promise<void> {
  await page.evaluate((status) => {
    window.dispatchEvent(
      new CustomEvent("__gwt_test_inject", {
        detail: { kind: "pm_status", ...(status as object) },
      }),
    );
  }, detail);
}

async function openProjectManagerSettings(page: any): Promise<void> {
  const launcher = page.locator(".pm-launcher-shell");
  await expect(launcher).toBeVisible({ timeout: 10_000 });
  await launcher.hover();
  await page.locator("#op-pm-settings-button").click();
  await expect(
    page.locator('.agents-surface:not(.agents-surface--preview)'),
  ).toBeVisible({ timeout: 10_000 });
}

function pmInterval(page: any): any {
  return page.locator(
    '.agents-surface:not(.agents-surface--preview) '
      + '[data-role="pm-project-operations"] '
      + '[data-role="pm-loop-interval"]',
  );
}

async function suppressStartupOverlays(page: any): Promise<void> {
  await page.addStyleTag({
    content: `
      #op-briefing,
      #project-picker,
      #project-onboarding {
        display: none !important;
        pointer-events: none !important;
      }
    `,
  });
}

async function restoreInterval(page: any, original: string): Promise<void> {
  if (!/^\d+$/.test(original)) return;
  await suppressStartupOverlays(page);
  await expectActiveProject(page);
  await openProjectManagerSettings(page);
  const interval = pmInterval(page);
  await expect(interval).toHaveCount(1);
  const current = await interval.inputValue();
  if (current === original) return;
  const cursor = await messageCursor(page);
  await interval.fill(original);
  await interval.press("Tab");
  await waitForPmInterval(page, cursor, original);
}

async function messageCursor(page: any): Promise<number> {
  return page.evaluate(() =>
    Number((window as any).__gwtPlaywrightMessageSequence) || 0
  );
}

async function waitForPmInterval(
  page: any,
  cursor: number,
  expected: string,
): Promise<void> {
  await page.waitForFunction(
    ({ cursor, expected }) => {
      const messages = (window as any).__gwtPlaywrightMessages;
      return Array.isArray(messages) && messages.some((entry: any) =>
        entry?.sequence > cursor
        && entry?.payload?.kind === "pm_status"
        && entry.payload.loop_interval_secs_decimal === expected
      );
    },
    { cursor, expected },
    { timeout: 10_000 },
  );
}

async function waitForPmPaused(
  page: any,
  cursor: number,
  paused: boolean,
): Promise<void> {
  await page.waitForFunction(({ cursor, paused }) =>
    (window as any).__gwtPlaywrightMessages?.some((entry: any) =>
      entry.sequence > cursor
      && entry.payload?.kind === "pm_status"
      && entry.payload.paused === paused),
  { cursor, paused }, { timeout: 10_000 });
}

async function monitorEnabled(page: any): Promise<boolean> {
  const cursor = await messageCursor(page);
  await sendLiveGwtEvent(page, { kind: "list_issue_monitor" });
  const status = await page.waitForFunction((cursor: number) =>
    (window as any).__gwtPlaywrightMessages?.findLast((entry: any) =>
      entry.sequence > cursor && entry.payload?.kind === "issue_monitor_status")
      ?.payload.status,
  cursor, { timeout: 10_000 }).then((handle: any) => handle.jsonValue());
  expect(typeof status.enabled).toBe("boolean");
  return status.enabled;
}
