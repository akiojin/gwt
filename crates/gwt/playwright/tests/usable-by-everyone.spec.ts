// operator-design-system FR-081 to FR-087: every screen of a project is gone
// through by keys, at the widths of a phone, at 200% zoom and in letters twice
// as large. The same rules without a browser: usable-by-everyone.test.mjs.
import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";
import { problemsOf } from "./_helpers/usable";

// A browser window of 1280 x 860 has this much room left at 200% zoom.
const ZOOMED = { width: 640, height: 430 };
const SIZES = [{ width: 1280, height: 860 }, { width: 390, height: 844 }, { width: 320, height: 700 }, ZOOMED];
const SCREENS = { chat: '[data-destination="chat"]', needs: '[data-destination="needs"]', issues: '[data-destination="issues"]',
  history: '[data-destination="history"]', specs: '[data-destination="specs"]', branches: '[data-destination="branches"]',
  settings: '[data-destination="project-settings"]' };
const errors = new WeakMap<Page, string[]>();

const focused = (page: Page) => page.evaluate(() => {
  const node = document.activeElement as HTMLElement;
  const { top, bottom, left, right, width, height } = node.getBoundingClientRect();
  return { tag: node.localName, words: (node.getAttribute("aria-label") ?? node.textContent ?? "").replace(/\s+/g, " ").trim(),
    seen: width > 1 && height > 1 && bottom > 0 && right > 0 && top < innerHeight && left < innerWidth
      && node.checkVisibility({ opacityProperty: true, visibilityProperty: true }) };
});

test.beforeEach(async ({ page }, info) => {
  const captured: string[] = [];
  errors.set(page, captured);
  page.on("pageerror", error => captured.push(error.message));
  page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), info.project.name.includes("light") ? "light" : "dark");
  await installEmbeddedRoutes(page);
  await page.addInitScript(projectKey => {
    const windows = [["issues-fixture", "Issues", "issue"], ["settings-fixture", "Settings", "settings"]].map(([id, title, preset], index) => (
      { id, title, preset, status: "running", persist: true, z_index: index + 1, geometry: { x: 40, y: 40, width: 900, height: 760 } }));
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      constructor() {
        super();
        setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }, 0);
      }
      send(raw: string) {
        if (JSON.parse(raw).kind !== "frontend_ready") return;
        const state = { kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
          tabs: [{ id: "tab-1", title: "Everyone", project_root: "/fixture", project_key: projectKey, kind: "git",
            workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows } }] } };
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(state) })), 0);
      }
      close() { this.readyState = 3; }
    }
    (window as any).WebSocket = FixtureWebSocket;
  }, APP_PROJECT_KEY);
  await page.setViewportSize(SIZES[0]);
  await page.goto(APP_URL);
  await expect(page.locator("[data-project-more]")).toBeVisible();
});

test.afterEach(async ({ page }) => {
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});

for (const [screen, entry] of Object.entries(SCREENS)) {
  test(`${screen}: every control has a name and nothing is cut, covered or faint`, async ({ page }) => {
    await chooseInNavigation(page, entry);
    await expect(page.locator(".split-pane")).toHaveAttribute("data-surface", screen === "history" ? "agents" : screen);
    for (const size of SIZES) {
      await page.setViewportSize(size);
      expect(await problemsOf(page), `${size.width}x${size.height}`).toEqual([]);
    }
    await page.setViewportSize(SIZES[0]);
    await page.evaluate(() => { document.documentElement.style.fontSize = "200%"; });
    expect(await problemsOf(page), "letters twice as large").toEqual([]);
  });
}

test("the window that adds a task keeps its buttons off its fields in little room", async ({ page }) => {
  await page.locator(SCREENS.issues).click();
  const add = page.locator('[data-action="issue-new"]');
  await add.click();
  const dialog = page.getByRole("dialog", { name: "Add a task" });
  for (const size of SIZES) {
    await page.setViewportSize(size);
    const overlap = await dialog.evaluate(node => {
      const footer = node.querySelector(".modal-footer")!.getBoundingClientRect();
      return [...node.querySelectorAll(".modal-body label")].filter(field => field.getBoundingClientRect().bottom > footer.top + 1).length;
    });
    expect(overlap, `${size.width}x${size.height}`).toBe(0);
  }
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(add).toBeFocused();
});

test("a notice never lies on the box one writes in", async ({ page }) => {
  await chooseInNavigation(page, SCREENS.chat);
  await page.evaluate(() => {
    const card = document.createElement("div");
    card.className = "toast-alerts__item";
    card.textContent = "A task waits for your answer.";
    document.getElementById("operator-notice-stack")!.append(card);
  });
  for (const size of SIZES) {
    await page.setViewportSize(size);
    const gap = await page.evaluate(() => (CSS.supports("anchor-name: --a")
      ? document.querySelector("form.gwt-home__composer")!.getBoundingClientRect().top - document.querySelector(".toast-alerts__item")!.getBoundingClientRect().bottom : 1));
    expect(gap, `${size.width}x${size.height}`).toBeGreaterThan(0);
  }
});

test("Tab goes past the navigation, and never to something out of sight", async ({ page }) => {
  await page.keyboard.press("Tab");
  expect(await focused(page)).toEqual({ tag: "button", words: "Skip to the page", seen: true });
  await page.keyboard.press("Enter");
  await expect(page.locator("main")).toBeFocused();
  await page.locator(SCREENS.issues).focus();
  await page.keyboard.press("Enter");
  const reached: string[] = [];
  for (let presses = 0; presses < 60; presses += 1) {
    await page.keyboard.press("Tab");
    const now = await focused(page);
    if (now.tag === "body" || reached.includes(`${now.tag} ${now.words}`)) break;
    expect(now.seen, `${now.tag} "${now.words}"`).toBe(true);
    reached.push(`${now.tag} ${now.words}`);
  }
  expect(reached.length).toBeGreaterThan(5);
});

test("a menu has the keys of a menu and stays inside a narrow page", async ({ page }) => {
  await page.locator(SCREENS.issues).click();
  const views = page.locator('[data-action="task-views"]');
  await views.focus();
  await page.keyboard.press("Enter");
  const items = page.getByRole("menu", { name: "Other views" }).getByRole("menuitem");
  await expect(items.first()).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(items.nth(1)).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(views).toBeFocused();
  await expect(items).toHaveCount(0);
  for (const size of SIZES) {
    await page.setViewportSize(size);
    await views.click();
    await expect(items.last()).toBeVisible();
    const fits = await items.evaluateAll(nodes => nodes.every(node => {
      const { left, right } = node.getBoundingClientRect();
      return left >= 0 && right <= innerWidth && node.scrollWidth <= node.clientWidth;
    }));
    expect(fits, `${size.width}x${size.height}`).toBe(true);
    await page.keyboard.press("Escape");
  }
});

test("a screen that opens takes the keyboard from what has gone", async ({ page }) => {
  await page.locator(SCREENS.issues).click();
  const limit = page.locator('[data-action="monitor-settings"]');
  await limit.focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".split-pane")).toHaveAttribute("data-surface", "settings");
  await expect.poll(() => page.evaluate(() => Boolean(document.activeElement?.closest("main")))).toBe(true);
  await expect(page.locator("main")).toHaveAttribute("aria-label", "Settings");
});
