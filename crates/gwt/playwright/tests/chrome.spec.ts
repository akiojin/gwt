/* SPEC-3038 Operator chrome smoke — Command Rail era.
 *
 * Loads the embedded gwt frontend and asserts the Operator chrome scaffold
 * renders in both Dark and Light themes. The gwt binary must be running on the
 * URL provided via GWT_PLAYWRIGHT_BASE_URL (the visual-regression CI workflow
 * boots it before invoking Playwright).
 *
 * SPEC-3038 US-1: the 56px Command Rail is grid-docked and always visible.
 * The SPEC-2356 hover-reveal machinery (peek 帯 + data-op-sidebar) is retired.
 */
import { test, expect, type Locator, type Page } from "@playwright/test";
import { gotoLiveGwt } from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "http://127.0.0.1:0/";
const pageErrors = new WeakMap<Page, string[]>();

test.beforeEach(async ({ page }) => {
  const errors: string[] = [];
  pageErrors.set(page, errors);
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await gotoLiveGwt(page, BASE, { suppressProjectSurfaces: true, enableTestBridge: true });
});

test.describe("mobile project chrome", () => {
  test.skip(!process.env.GWT_PLAYWRIGHT_BASE_URL, "requires browser-check isolated checkout server");
  test.use({ hasTouch: true });

  test("top actions fit narrow screens with touch targets and retain desktop layout", async ({ page }, testInfo) => {
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect(page.locator("#app-version")).toBeVisible();
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      // The header is one row, the tabs stay at the bottom and More opens the
      // rest of the navigation as a sheet between them.
      const reachable = async (controls: Locator, count: number) => {
        await expect(controls).toHaveCount(count);
        for (const control of await controls.all()) {
          await control.scrollIntoViewIfNeeded();
          await expect(control).toBeInViewport({ ratio: 0.95 });
          const bounds = await control.boundingBox();
          expect(bounds!.width).toBeGreaterThanOrEqual(44);
          expect(bounds!.height).toBeGreaterThanOrEqual(44);
          expect(await control.evaluate(element => {
            const box = element.getBoundingClientRect();
            return element.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
          })).toBe(true);
        }
      };
      await reachable(page.locator(".project-actions > button:visible, .project-screens__tab, .app-tabs .app-head__item"), 10);
      // The bar at the foot is one line of numbers; the version is under More.
      expect((await page.locator(".app-foot").boundingBox())!.height).toBe(30);
      await expect(page.locator(".app-foot__info, [data-server-url]:visible")).toBeHidden();
      const bar = (await page.locator(".project-bar").boundingBox())!;
      const surface = (await page.locator(".surface-area").boundingBox())!;
      const tabs = (await page.locator(".app-tabs").boundingBox())!;
      expect(bar.height).toBe(52);
      expect(bar.x + bar.width).toBeLessThanOrEqual(width);
      const screens = (await page.locator(".project-screens").boundingBox())!;
      expect(screens.y, "the project's tabs start right below the header").toBe(bar.y + bar.height);
      expect(surface.y, "the page starts right below them").toBe(screens.y + screens.height);
      expect(surface.height).toBeGreaterThan(0);
      expect(tabs.y + tabs.height, "the tabs rest on the bottom edge").toBe(844);
      await expect(page.locator(".workspace-tools")).toBeHidden();
      await page.screenshot({ path: testInfo.outputPath(`mobile-page-${width}-${theme}.png`) });
      const more = page.locator('[data-destination="tab-more"]');
      await more.tap();
      await expect(page.locator(".workspace-tools")).toBeVisible();
      await reachable(page.locator(".workspace-tools :is(.app-head__item, .op-theme-toggle__option)"), 11);
      const other = theme === "dark" ? "light" : "dark";
      await page.locator(`[data-theme-value="${other}"]`).tap();
      await expect(page.locator("html")).toHaveAttribute("data-theme", other);
      await page.locator(`[data-theme-value="${theme}"]`).tap();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await page.screenshot({ path: testInfo.outputPath(`mobile-chrome-${width}-${theme}.png`) });
      await more.tap();
      await expect(page.locator(".workspace-tools")).toBeHidden();
    }
    await page.setViewportSize({ width: 320, height: 568 });
    // SPEC #6476: a persistence diagnostic must not let the footer consume
    // the workspace on a short phone screen.
    const diagnostic = {
      kind: "load_error",
      path: "/Users/example/nested-project-state-directory/nested-project-state-directory/.gwt/projects/99a8660247f5bc49/workspace/current.json",
      message: "This legacy HOME layout is no longer imported (upgrade floor: v9.72.1). Install v9.106.0 and open each project to migrate its state before upgrading again.",
    };
    await page.evaluate(notice => window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "workspace_state_notice", notice },
    })), diagnostic);
    const notice = page.locator(".workspace-state-notice");
    await expect(notice).toBeVisible();
    const noticeBounds = (await notice.boundingBox())!;
    for (const control of await page.locator(".project-actions > button").all()) {
      const bounds = await control.boundingBox();
      expect(bounds!.y + bounds!.height).toBeLessThanOrEqual(noticeBounds.y);
    }
    // The notice has a row of its own between the header and the project's tabs.
    const screens = (await page.locator(".project-screens").boundingBox())!;
    const surface = (await page.locator(".surface-area").boundingBox())!;
    expect(screens.y).toBeCloseTo(noticeBounds.y + noticeBounds.height, 0);
    expect(surface.y).toBeCloseTo(screens.y + screens.height, 0);
    expect(surface.height).toBeGreaterThan(0);
    // The words scroll in the notice, and the button beside them stays.
    await notice.locator("summary").click();
    await expect(notice.locator("details p")).toHaveText(diagnostic.message);
    await expect(notice.locator("details code")).toHaveText(diagnostic.path);
    const retry = notice.getByRole("button", { name: "Try again" });
    await expect(retry).toBeInViewport({ ratio: 1 });
    const retryBounds = await retry.boundingBox();
    const scrolled = await notice.locator(":scope > div").evaluate(element => {
      element.scrollTop = element.scrollHeight;
      const text = element.querySelector("details code")!.firstChild!;
      const range = document.createRange();
      range.setStart(text, text.textContent!.length - 1);
      range.setEnd(text, text.textContent!.length);
      const end = range.getBoundingClientRect();
      const viewport = element.getBoundingClientRect();
      return { top: element.scrollTop, endVisible: end.top >= viewport.top && end.bottom <= viewport.bottom + 1 };
    });
    expect(scrolled.top).toBeGreaterThan(0);
    expect(scrolled.endVisible).toBe(true);
    expect(await retry.boundingBox()).toEqual(retryBounds);
    await page.evaluate(() => window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "workspace_state_notice", notice: null },
    })));
    await expect(notice).toHaveCount(0);
    await page.setViewportSize({ width: 1360, height: 900 });
    await expect(page.locator(".project-bar")).toHaveCSS("height", "52px");
    await expect(page.locator(".op-theme-toggle")).toHaveCSS("height", "22px");
    // The three themes fit the narrower navigation as well.
    await page.setViewportSize({ width: 900, height: 900 });
    const side = (await page.locator(".workspace-tools").boundingBox())!, light = (await page.locator('[data-theme-value="light"]').boundingBox())!;
    expect(light.x + light.width).toBeLessThanOrEqual(side.x + side.width - 8);
    expect(pageErrors.get(page)).toEqual([]);
  });
});

test.describe("Operator chrome smoke", () => {
  test.skip(!process.env.GWT_PLAYWRIGHT_BASE_URL, "no GWT_PLAYWRIGHT_BASE_URL set");

  test("project bar, status strip, command rail, and theme toggle render", async ({ page }) => {
    await expect(page.locator(".project-bar")).toBeVisible();
    await expect(page.locator(".op-status-strip")).toBeVisible();
    await expect(page.locator("#op-theme-toggle")).toBeVisible();
    await expect(page.locator("[data-server-url]")).toHaveText(await page.evaluate(() => location.origin));
    // The navigation is always visible — no reveal state, no peek 帯.
    await expect(page.locator(".workspace-tools")).toBeVisible();
    await expect(page.locator(".op-sidebar-peek")).toHaveCount(0);
    await expect(page.locator(".op-window-controls-peek")).toHaveCount(0);
    await expect(page.locator("html")).not.toHaveAttribute("data-op-sidebar", /.+/);
    await expect(page.locator("html")).not.toHaveAttribute("data-op-window-controls", /.+/);
  });

  test("a project's screens are reachable from its tabs", async ({ page }) => {
    for (const surface of ["chat", "needs", "issues"]) {
      await expect(page.locator(`.project-screens [data-surface="${surface}"]`)).toBeVisible();
    }
    await page.locator("[data-project-more]").click();
    for (const surface of ["agents", "index", "logs", "settings"]) {
      await expect(page.locator(`#project-more [data-surface="${surface}"]`)).toBeVisible();
    }
  });

  test("the retired command palette has no rail entry or DOM, and ⌘K / ⌘P open no dialog (#7879)", async ({ page }) => {
    await expect(page.locator("#op-palette-button")).toHaveCount(0);
    await expect(page.locator(".op-palette-backdrop, .op-palette")).toHaveCount(0);
    await expect(page.locator(".workspace-tools")).not.toContainText("⌘K");
    const dialogs = page.locator('[role="dialog"][aria-modal="true"]:visible');
    const before = await dialogs.count();
    // Headed Chromium reserves the physical Meta+K chord for browser chrome
    // before the page sees it. Dispatch the same trusted-shape DOM event so
    // this browser E2E exercises gwt's global hotkey registry deterministically.
    for (const key of ["k", "p"]) {
      await page.locator("body").dispatchEvent("keydown", {
        key,
        code: `Key${key.toUpperCase()}`,
        metaKey: true,
        bubbles: true,
      });
    }
    await expect(dialogs).toHaveCount(before);
    await expect(page.locator(".op-palette-backdrop, .op-palette")).toHaveCount(0);
  });
});

test.describe("Operator chrome reduced-motion", () => {
  test.skip(!process.env.GWT_PLAYWRIGHT_BASE_URL, "no GWT_PLAYWRIGHT_BASE_URL set");
  test.use({ reducedMotion: "reduce" });

  test("the frame renders identically under prefers-reduced-motion", async ({ page }) => {
    await expect(page.locator(".workspace-tools")).toBeVisible();
    await expect(page.locator('.project-screens [data-surface="issues"]')).toBeVisible();
    await expect(page.locator("[data-project-more]")).toBeVisible();
  });
});
