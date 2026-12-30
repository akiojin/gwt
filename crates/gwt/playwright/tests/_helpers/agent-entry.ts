import { expect, type Locator, type Page } from "@playwright/test";
import type { NativePage } from "./native-chromium";

// An agent's live terminal, wherever it is shown: on its task's screen, or in
// its own window when it works on no task.
const terminalOf = (id: string) =>
  `.task-talk__terminal .terminal-root[data-window-id="${id}"], .split-pane__body > .workspace-window[data-id="${id}"] .terminal-root`;
export const agentTerminal = (page: Page, id: string): Locator => page.locator(terminalOf(id));

async function surfaceApi(page: Page | NativePage): Promise<void> {
  // Interval polling: native hidden pages do not run animation frames.
  await expect.poll(() => page.evaluate(() => Boolean((window as any).__gwtSurfaceTestApi)), {
    timeout: 30_000,
  }).toBe(true);
}

// Opens the agent as a press on its task, its notice or its link does. A task
// begins with the conversation; the terminal is one press further.
export async function openAgent(page: Page, id: string): Promise<Locator> {
  await surfaceApi(page);
  await expect(page.locator(`.workspace-window[data-id="${id}"]`)).toBeAttached({ timeout: 30_000 });
  await page.evaluate(id => (window as any).__gwtSurfaceTestApi.openWindow(id), id);
  const terminal = agentTerminal(page, id), tab = page.locator('.task-talk [data-view="terminal"]');
  await expect(page.locator(`.task-talk [data-view="terminal"], ${terminalOf(id)}`).first()).toBeVisible();
  if (await tab.isVisible()) await tab.click();
  await expect(terminal).toBeVisible();
  return terminal;
}

// The Tasks list: every terminal is out of sight, and its window stays live.
export async function openTasks(page: Page | NativePage): Promise<void> {
  await surfaceApi(page);
  await page.evaluate(() => (window as any).__gwtSurfaceTestApi.open("issues"));
}
