/* SPEC-2356 — theme toggle round-trip (US-3 AS-2/AS-3/AS-6/AS-7). */
import { test, expect } from "@playwright/test";
import { installEmbeddedRoutes, ORIGIN_URL } from "./_helpers/embedded-frontend";
import { gotoLiveGwt } from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "http://127.0.0.1:0/";

test.describe("Theme toggle", () => {
  test("segmented control commits preference and reflects via data-theme + aria-checked", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    if (process.env.GWT_PLAYWRIGHT_BASE_URL) {
      await gotoLiveGwt(page, BASE, { suppressProjectSurfaces: true });
    } else {
      await installEmbeddedRoutes(page);
      await page.route(`${ORIGIN_URL}theme-fixture`, route => route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html><head>
          <link rel="stylesheet" href="/styles/tokens.css">
          <link rel="stylesheet" href="/styles/components.css">
        </head><body><div class="react-island" id="theme-toggle-island"></div>
        <script type="module">
          import { createBrowserEnv, createThemeManager } from "/theme-manager.js";
          import { wireThemeToggle } from "/theme-toggle.js";
          wireThemeToggle({ doc: document, themeManager: createThemeManager(createBrowserEnv(document, window)) });
        </script></body></html>`,
      }));
      await page.goto(`${ORIGIN_URL}theme-fixture`);
    }
    const html = page.locator("html");
    const auto = page.locator('#op-theme-toggle [data-theme-value="auto"]');
    const dark = page.locator('#op-theme-toggle [data-theme-value="dark"]');
    const light = page.locator('#op-theme-toggle [data-theme-value="light"]');

    // FR-024 — radiogroup container with three exclusive options.
    await expect(page.locator("#op-theme-toggle")).toHaveAttribute("role", "radiogroup");
    await expect(auto).toHaveAttribute("role", "radio");

    await dark.click();
    await expect(html).toHaveAttribute("data-theme", "dark");
    await expect(dark).toHaveAttribute("aria-checked", "true");
    await expect(auto).toHaveAttribute("aria-checked", "false");
    await expect(light).toHaveAttribute("aria-checked", "false");

    await light.click();
    await expect(html).toHaveAttribute("data-theme", "light");
    await expect(light).toHaveAttribute("aria-checked", "true");

    // US3-AS7 — AUTO must be reachable directly from any state.
    await auto.click();
    await expect(auto).toHaveAttribute("aria-checked", "true");

    await auto.press("ArrowLeft");
    await expect(light).toBeFocused();
    await expect(auto).toHaveAttribute("aria-checked", "true");
    await light.press("Space");
    await expect(light).toHaveAttribute("tabindex", "0");
    await light.press("ArrowRight");
    await expect(auto).toBeFocused();
    await auto.press("Enter");
    for (const colorScheme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme });
      await expect(html).toHaveAttribute("data-theme", colorScheme);
      await expect(page.locator("#op-theme-toggle")).toHaveAccessibleName(`Theme: auto (currently ${colorScheme})`);
      await expect(auto).toBeFocused();
    }
    expect(errors).toEqual([]);
  });
});
