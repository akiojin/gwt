import type { Locator, Page } from "@playwright/test";

// The settings of this computer and those of the project are two screens of
// one window (settings-and-profiles FR-038). This opens a tab of either, from
// whichever screen is showing, the way a person gets there.
export async function openSettingsTab(settings: Page | Locator, section: string): Promise<void> {
  const tab = settings.locator(`[data-settings-tab="${section}"]`);
  await tab.waitFor({ state: "attached" });
  // Not isVisible(): the tabs are attached a moment before their window shows,
  // and switching then would leave the screen that already has this tab.
  const onOtherScreen = await tab.evaluate(node => (node.closest(".settings-tab-group") as HTMLElement).hidden);
  if (onOtherScreen) await settings.locator("[data-settings-switch]").click();
  await tab.click();
}

// The entry of the settings of this computer, for chooseInNavigation.
export const MACHINE_SETTINGS = '#app-side-machine [data-destination="settings"]';
