import { expect, type Locator, type Page } from "@playwright/test";

/** Choose an item of "Other views", the menu of the Tasks screen. */
export async function chooseInViewsMenu(screen: Locator, item: string): Promise<void> {
  await showTaskList(screen.page().locator(".surface-knowledge"));
  const button = screen.locator('[data-action="task-views"]');
  if (await button.getAttribute("aria-expanded") !== "true") await button.click();
  await screen.locator(`.task-menu ${item}`).click();
}

/** Show the tasks in one state. The queue and the tasks outside it can be selected there. */
export async function showTasks(screen: Locator, filter: "open" | "active" | "waiting" | "unqueued"): Promise<void> {
  await showTaskList(screen.page().locator(".surface-knowledge"));
  const chip = screen.locator(`[data-issue-list-filter="${filter}"]`);
  await chip.click();
  await expect(chip).toHaveAttribute("aria-pressed", "true");
}

/** Turn "Run automatically" on or off, and answer the question it asks. */
export async function setRunAutomatically(page: Page, on: boolean): Promise<void> {
  const run = page.locator(".task-run").getByRole("switch", { name: "Run automatically", exact: true });
  await expect(run).toHaveAttribute("aria-checked", String(!on));
  await run.click();
  const answer = page.getByRole("dialog").getByRole("button", { name: on ? "Start" : "Stop project", exact: true });
  // The first start of a project explains automatic work once.
  if (!on) await answer.click();
  await expect.poll(async () => {
    if (await answer.isVisible()) await answer.click();
    return run.getAttribute("aria-checked");
  }, { timeout: 30_000 }).toBe(String(on));
}

/** Leave the Issue of a task, which stands in the place of the list. */
export async function showTaskList(surface: Locator): Promise<void> {
  const back = surface.locator('.knowledge-detail-pane [data-action="close-issue-preview"]');
  if (await back.isVisible()) await back.click();
}

/** Show the Issue of a task. A press on the row of a task that has begun opens
 *  its conversation, and "Open issue" there goes on to its Issue. */
export async function openTaskIssue(surface: Locator, number: number): Promise<void> {
  const pane = surface.locator(".knowledge-detail-pane");
  const chosen = surface.locator(`.knowledge-row[data-issue-number="${number}"] .knowledge-row-select[aria-current="true"]`);
  const onward = surface.page().locator('.task-talk [data-action="open-issue"]');
  await showTaskList(surface);
  await surface.locator(`.knowledge-row[data-issue-number="${number}"] .knowledge-row-select`).click();
  await expect.poll(async () => {
    if (await onward.isVisible()) await onward.click();
    return await pane.isVisible() ? chosen.count() : 0;
  }).toBe(1);
}

/** Open a task and choose one of its actions, in sight or in the menu of its page. */
export async function chooseTaskAction(surface: Locator, number: number, action: string): Promise<void> {
  const detail = surface.locator(".knowledge-detail-pane");
  await openTaskIssue(surface, number);
  const button = detail.locator(`[data-action="${action}"]:visible`).first();
  if (!await button.count()) await detail.locator(".knowledge-row-menu summary").first().click();
  await button.click();
}
