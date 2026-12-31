import { expect, type Locator, type Page } from "@playwright/test";
import { chooseInNavigation } from "./navigation";
import { MACHINE_SETTINGS, openSettingsTab } from "./settings";

// Settings > PM: what the Project Manager does now, its terminal and how to
// start it again (settings-and-profiles FR-037).
export async function openPmSettings(page: Page): Promise<Locator> {
  await chooseInNavigation(page, MACHINE_SETTINGS);
  await openSettingsTab(page, "pm");
  const panel = page.locator('[data-settings-panel="pm"]');
  await expect(panel).toBeVisible();
  return panel;
}

export async function openPmTerminal(page: Page): Promise<void> {
  const panel = await openPmSettings(page);
  await panel.getByRole("button", { name: "Open PM terminal", exact: true }).click();
}
