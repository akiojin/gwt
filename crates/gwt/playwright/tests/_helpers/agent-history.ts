import { expect, type Locator, type Page } from "@playwright/test";
import { chooseInNavigation } from "./navigation";

// The project's Agent history. A run is part of its row's id, so that a new
// run is another row.
export const historyRow = (surface: Page | Locator, session: string) =>
  surface.locator(`.agent-history__row:is([data-session-id="${session}"], [data-session-id^="${session}:"])`);

export async function openHistory(page: Page, session?: string): Promise<Locator> {
  await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
  const surface = page.getByRole("region", { name: "Main pane", exact: true }).locator(".agents-surface");
  await expect(surface).toBeVisible();
  // What comes next for work that runs stands in its row's details.
  if (session) {
    await expect(historyRow(surface, session)).toHaveAttribute("data-live", "", { timeout: 60_000 });
    await historyRow(surface, session).locator('[data-action="details"][aria-expanded="false"]').click();
  }
  return surface;
}
