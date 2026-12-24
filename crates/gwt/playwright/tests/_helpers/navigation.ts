import type { Page } from "@playwright/test";

// The navigation is always beside the page, except on a phone, where the More
// tab opens it as a sheet. Clicks `selector` in it, whichever way it is shown.
export async function chooseInNavigation(page: Page, selector: string): Promise<void> {
  const more = page.locator('[data-destination="tab-more"]');
  await page.locator('[data-destination="decisions"]').waitFor({ state: "attached" });
  const phone = await more.isVisible();
  if (phone && await more.getAttribute("aria-expanded") !== "true") await more.click();
  await page.locator(selector).click();
  if (phone && await more.getAttribute("aria-expanded") === "true") await more.click();
}
