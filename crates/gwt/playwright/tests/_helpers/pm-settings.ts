import { expect, type Locator, type Page } from "@playwright/test";
import { chooseInNavigation } from "./navigation";

// Settings > PM: what the Project Manager does now, its terminal and how to
// start it again (settings-and-profiles FR-037).
export async function openPmSettings(page: Page): Promise<Locator> {
  await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
  await page.locator('[data-settings-tab="pm"]').click();
  const panel = page.locator('[data-settings-panel="pm"]');
  await expect(panel).toBeVisible();
  return panel;
}

export async function openPmTerminal(page: Page): Promise<void> {
  const panel = await openPmSettings(page);
  await panel.getByRole("button", { name: "Open PM terminal", exact: true }).click();
}
