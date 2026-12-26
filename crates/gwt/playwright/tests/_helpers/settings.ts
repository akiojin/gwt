import type { Locator, Page } from "@playwright/test";

// The settings of this computer and those of the project are two screens of
// one window (settings-and-profiles FR-038). This opens a tab of either, from
// whichever screen is showing, the way a person gets there.
export async function openSettingsTab(settings: Page | Locator, section: string): Promise<void> {
  const tab = settings.locator(`[data-settings-tab="${section}"]`);
  await tab.waitFor({ state: "attached" });
  if (!await tab.isVisible()) await settings.locator("[data-settings-switch]").click();
  await tab.click();
}

// The entry of the settings of this computer, for chooseInNavigation.
export const MACHINE_SETTINGS = '#app-side-machine [data-destination="settings"]';
