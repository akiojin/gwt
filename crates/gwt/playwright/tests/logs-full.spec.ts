import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { installBoardLogsBackend, logEntries } from "./_helpers/board-logs-backend";

// SPEC logs-window FR-014..FR-022.
const errors = new WeakMap<Page, string[]>();
const logs = (page: Page) => page.locator(".logs-root:visible");
const row = (page: Page, id: number) => logs(page).locator(`[data-log-id="${id}"]`);
const append = (page: Page, id: number, severity: string, message: string) => page.evaluate(entry =>
  (window as any).__emit({ kind: "log_entry_appended", entry }), { id, severity, source: "gwt::test", message, fields: {},
  project_scope: APP_PROJECT_KEY, timestamp: "2026-12-25T06:00:00Z" });

test.beforeEach(async ({ page }, info) => {
  const captured: string[] = [];
  errors.set(page, captured);
  page.on("pageerror", error => captured.push(error.message));
  page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), info.project.name.includes("light") ? "light" : "dark");
  await installEmbeddedRoutes(page);
  await installBoardLogsBackend(page, { surface: "logs", entries: [], logs: logEntries });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(APP_URL);
  await expect(logs(page).locator(".logs-entry")).toHaveCount(7);
});

test.afterEach(async ({ page }) => {
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});

test("records, their details and the filters fit every width", async ({ page }, info) => {
  await expect(row(page, 6)).toContainText("docker compose up --detach · 15 s");
  await expect(row(page, 6)).toContainText("Exit code 125");
  for (const [width, height] of [[1440, 900], [1024, 768], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    const fits = async () => expect(await page.evaluate(() => [document.documentElement, document.querySelector(".logs-root")!, document.querySelector(".logs-timeline")!]
      .map(node => node.scrollWidth <= node.clientWidth)), `nothing scrolls sideways at ${width}px`).toEqual([true, true, true]);
    await fits();
    const list = info.outputPath(`logs-list-${width}.png`);
    await page.screenshot({ path: list });
    await info.attach(`logs-list-${width}`, { path: list, contentType: "image/png" });
    await row(page, 6).locator(".logs-entry-main").click();
    await expect(row(page, 6).locator(".logs-entry-more")).toContainText('"exit_code": 125');
    await expect(row(page, 6).getByRole("button", { name: "Copy diagnostics" })).toBeVisible();
    await fits();
    const open = info.outputPath(`logs-open-${width}.png`);
    await page.screenshot({ path: open });
    await info.attach(`logs-open-${width}`, { path: open, contentType: "image/png" });
    await row(page, 6).locator(".logs-entry-main").click();
    await logs(page).locator('[data-log-level="error"]').click();
    await expect(logs(page).locator(".logs-entry")).toHaveCount(1);
    await logs(page).locator('[data-log-level="debug"]').click();
  }
});

test("an open record keeps its place while newer ones arrive", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await row(page, 4).locator(".logs-entry-main").click();
  const timeline = logs(page).locator(".logs-timeline");
  await timeline.evaluate(node => { node.scrollTop = 120; });
  const top = async () => (await row(page, 4).boundingBox())!.y;
  const before = await top();
  for (let index = 0; index < 12; index += 1) await append(page, 100 + index, "info", `Live ${index}`);
  await expect(logs(page).locator(".logs-entry")).toHaveCount(19);
  expect(Math.abs(await top() - before)).toBeLessThanOrEqual(1);
});

test("the unread button opens an alert that the filters hide", async ({ page }) => {
  await logs(page).locator('[data-log-level="error"]').click();
  await append(page, 200, "warn", "Slot released");
  await logs(page).getByRole("button", { name: "1 unread alert" }).click();
  await expect(row(page, 200)).toBeInViewport();
  await expect(row(page, 200).locator(".logs-entry-main")).toBeFocused();
  await expect(row(page, 200).locator(".logs-entry-more")).toBeVisible();
  await expect(logs(page).locator('[data-log-level="debug"]')).toHaveAttribute("aria-pressed", "true");
  await expect(logs(page).locator(".logs-unread-button")).toBeHidden();
});

test("gwt logs show only gwt's own records, and no match can be cleared", async ({ page }) => {
  await logs(page).locator('[data-log-scope="global"]').click();
  await expect(logs(page).locator(".logs-entry-message")).toHaveText(["gwt is up to date"]);
  await logs(page).getByRole("searchbox", { name: "Filter by text" }).fill("nothing like this");
  await expect(logs(page).getByRole("heading", { name: "No matching records" })).toBeVisible();
  await logs(page).getByRole("button", { name: "Clear filters" }).click();
  await expect(logs(page).locator(".logs-entry")).toHaveCount(1);
});
