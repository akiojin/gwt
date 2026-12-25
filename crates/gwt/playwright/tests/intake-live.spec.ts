import { expect, test } from "@playwright/test";
import {
  gotoLiveGwt,
  openLiveGwtProject,
  withLiveGwtBackendLock,
} from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";

test.describe("Deprecated Intake launch surfaces (live backend)", () => {
  test.skip(!BASE, "GWT_PLAYWRIGHT_BASE_URL is not set; live E2E skipped");
  test.setTimeout(120_000);
  test.use({ viewport: { width: 1440, height: 900 } });

  test("Intake launch surfaces are absent while fixed surfaces remain", async ({
    page,
  }, testInfo) => {
    await withLiveGwtBackendLock(BASE, testInfo, async () => {
      await gotoLiveGwt(page, BASE, { enableTestBridge: true });
      await openLiveGwtProject(page);
      await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });
      await expect(page.locator('[data-cmd="intake-session"]')).toHaveCount(0);
      await expect(page.locator("#canvas-empty-intake")).toHaveCount(0);
      await expect(page.locator('.project-screens [data-surface="issues"]')).toBeVisible();
      await expect(page.locator("#split-surfaces")).toBeVisible();
      await expect(page.locator("#canvas, #canvas-empty-open-workspace, #canvas-empty-add-window")).toHaveCount(0);
    });
  });
});
