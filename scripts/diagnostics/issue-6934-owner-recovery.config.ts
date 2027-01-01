import { chromium, defineConfig, devices } from "@playwright/test";
import { headlessOnly, refuseWindow } from "../../crates/gwt/playwright/browser-guard.cjs";

// Issue #9937: this check opens no browser window either.
refuseWindow(process.argv, process.env);
headlessOnly(chromium);

export default defineConfig({
  testDir: ".",
  testMatch: "issue-6934-owner-recovery.spec.ts",
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: "list",
  use: { ...devices["Desktop Chrome"], headless: true, actionTimeout: 30_000, navigationTimeout: 60_000 },
  projects: [
    { name: "chromium-dark", use: { colorScheme: "dark" } },
    { name: "chromium-light", use: { colorScheme: "light" } },
  ],
});
