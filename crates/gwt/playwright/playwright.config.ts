import { chromium, defineConfig, devices, firefox, webkit } from "@playwright/test";
import { headlessOnly, refuseWindow } from "./browser-guard.cjs";
import { desktop } from "./launch-options.cjs";

// Issue #9937: no route opens a browser window, in CI or on a workstation. The
// command line and the environment are refused here, before a worker starts;
// each worker then makes every browser start headless.
refuseWindow(process.argv, process.env);
for (const browserType of [chromium, firefox, webkit]) headlessOnly(browserType);
// A failed run must not open its HTML report in the person's browser either.
process.env.PLAYWRIGHT_HTML_OPEN = "never";

const chromiumChannel = process.env.GWT_PLAYWRIGHT_CHROMIUM_CHANNEL;
const ciHeadedEvidence = process.env.GWT_CI_HEADED_EVIDENCE === "1";
const desktopChrome = chromiumChannel
  ? { ...devices["Desktop Chrome"], channel: chromiumChannel }
  : devices["Desktop Chrome"];

// WebView behavior coverage runs against both Operator themes.
export default defineConfig({
  testDir: "./tests",
  outputDir: "./test-results",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 2 : 0,
  workers: process.env.CI ? 1 : undefined,
  reporter: process.env.CI ? "github" : "list",
  use: {
    // Live suites inherit this too. Nothing can turn it off: see above.
    headless: true,
    baseURL: process.env.GWT_PLAYWRIGHT_BASE_URL ?? "http://127.0.0.1:0/",
    // Retain failures for the full suite; native terminal tests also retain
    // passing traces for the agent's review.
    trace: ciHeadedEvidence
      ? { mode: "retain-on-failure", screenshots: false, snapshots: false, sources: false }
      : "on-first-retry",
    screenshot: ciHeadedEvidence ? "on" : "off",
    colorScheme: "dark",
    launchOptions: desktop,
  },
  projects: [
    {
      name: "chromium-dark",
      use: { ...desktopChrome, colorScheme: "dark" },
    },
    {
      name: "chromium-light",
      use: { ...desktopChrome, colorScheme: "light" },
    },
  ],
});
