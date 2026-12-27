// operator-design-system FR-074..FR-077 and settings-and-profiles FR-038: the
// keys every page shares, their list, the hidden navigation and the guide.
import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

const WIDTHS = [[1440, 900], [1024, 768], [390, 844], [360, 800]] as const;
const errors = new WeakMap<Page, string[]>();

// A headed browser keeps some of these chords for itself when a tool presses
// them, so the page receives the same event the keyboard sends.
const press = (page: Page, key: string, extra: KeyboardEventInit = {}) => page.evaluate(([key, extra]) => {
  const command = /Mac/.test(navigator.platform) ? { metaKey: true } : { ctrlKey: true };
  (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key, ...command, ...extra, bubbles: true, cancelable: true }));
}, [key, extra] as const);

const fits = async (page: Page, selector: string, width: number) => expect(await page.evaluate(selector => {
  const node = document.querySelector(selector)!;
  const bounds = node.getBoundingClientRect();
  return node.scrollWidth <= node.clientWidth && bounds.left >= 0 && bounds.right <= window.innerWidth
    && document.documentElement.scrollWidth <= window.innerWidth;
}, selector), `nothing leaves the page at ${width}px`).toBe(true);

test.beforeEach(async ({ page }, info) => {
  const captured: string[] = [];
  errors.set(page, captured);
  page.on("pageerror", error => captured.push(error.message));
  page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), info.project.name.includes("light") ? "light" : "dark");
  await installEmbeddedRoutes(page);
  await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
    if (!new URL(socket.url()).searchParams.has("repo_hash")) return;
    socket.send(JSON.stringify({ kind: "workspace_state", workspace: {
      app_version: "9.61.0", active_tab_id: "tab-1", recent_projects: [],
      tabs: [{ id: "tab-1", title: "Shortcut Fixture", project_key: APP_PROJECT_KEY, project_root: "/fixture", kind: "git",
        workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [
          { id: "settings-fixture", title: "Settings", preset: "settings", status: "running", persist: true,
            z_index: 1, geometry: { x: 40, y: 40, width: 900, height: 760 } }] } }],
    } }));
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(APP_URL);
  await expect(page.locator("[data-project-more]")).toBeVisible();
});

test.afterEach(async ({ page }) => {
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});

test("the list shows every key at every width, and a key leads where it says", async ({ page }, info) => {
  const list = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await press(page, "/");
  await expect(list).toBeVisible();
  for (const label of ["Home", "Needs you", "Tasks", "Terminals side by side", "Search", "Settings", "Logs",
    "Hide or show the navigation", "Open Home and talk to the PM", "Open a project", "Next running agent", "This list"]) {
    await expect(list.getByText(label, { exact: true })).toBeVisible();
  }
  for (const [width, height] of WIDTHS) {
    await page.setViewportSize({ width, height });
    await fits(page, ".op-hotkey-card", width);
    await expect(list.getByRole("button", { name: "Close" })).toBeInViewport({ ratio: 1 });
    const path = info.outputPath(`shortcuts-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`shortcuts-${width}`, { path, contentType: "image/png" });
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  await list.getByRole("button", { name: "Close" }).click();
  await expect(list).toBeHidden();
  await press(page, "/");
  await press(page, "2");
  await expect(list).toBeHidden();
  await expect(page.locator('.project-screens [data-surface="needs"]')).toHaveAttribute("aria-current", "page");
  await press(page, "3");
  await expect(page.locator('.project-screens [data-surface="issues"]')).toHaveAttribute("aria-current", "page");
});

test("the navigation hides, stays hidden after a reload and comes back", async ({ page }, info) => {
  const navigation = page.locator(".workspace-tools");
  const area = page.locator(".surface-area");
  const before = (await area.boundingBox())!.width;
  await press(page, "b");
  await expect(navigation).toBeHidden();
  expect((await area.boundingBox())!.width).toBeGreaterThan(before);
  for (const width of [1440, 1024]) {
    await page.setViewportSize({ width, height: 900 });
    await fits(page, ".surface-area", width);
    const path = info.outputPath(`navigation-hidden-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`navigation-hidden-${width}`, { path, contentType: "image/png" });
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.reload();
  const show = page.getByRole("button", { name: "Show navigation" });
  await expect(show).toBeVisible();
  await expect(navigation).toBeHidden();
  await show.click();
  await expect(navigation).toBeVisible();
  await expect(show).toHaveCount(0);
});

test("the guide in the settings answers in place", async ({ page }, info) => {
  await press(page, ",");
  await page.getByRole("button", { name: "Read" }).click();
  const guide = page.getByRole("dialog", { name: "How to use gwt" });
  await guide.getByText("Clean up worktrees").click();
  await expect(guide).toContainText("gwt keeps every worktree it cannot prove safe to delete.");
  for (const [width, height] of WIDTHS) {
    await page.setViewportSize({ width, height });
    await fits(page, ".gwt-guide", width);
    const path = info.outputPath(`guide-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`guide-${width}`, { path, contentType: "image/png" });
  }
  await page.keyboard.press("Escape");
  await expect(guide).toHaveCount(0);
});
