import type { Page } from "@playwright/test";

// Clicks `selector`, wherever the frame keeps it: a project's screens are tabs
// under the header or in their More menu, and everything else is in the
// navigation beside the page, which a phone opens as a sheet from its More tab.
export async function chooseInNavigation(page: Page, selector: string): Promise<void> {
  const entry = page.locator(selector);
  await entry.waitFor({ state: "attached" });
  const place = await entry.evaluate(node => node.closest("#project-more") ? "menu" : node.closest(".project-screens") ? "tabs" : "side");
  if (place !== "side") {
    const more = page.locator("[data-project-more]");
    if (place === "menu" && await more.getAttribute("aria-expanded") !== "true") await more.click();
    await entry.click();
    return;
  }
  const more = page.locator('[data-destination="tab-more"]');
  const phone = await more.isVisible();
  if (phone && await more.getAttribute("aria-expanded") !== "true") await more.click();
  await entry.click();
  if (phone && await more.getAttribute("aria-expanded") === "true") await more.click();
}
