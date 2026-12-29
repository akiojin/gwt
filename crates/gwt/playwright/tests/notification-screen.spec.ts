// The Notifications screen against the shared mock (notification-toast-center
// FR-010, FR-024 to FR-032): images at each width, no sideways scrolling, the
// one offer of this computer's notifications, and rows that survive a reload.
import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { tellNotices } from "./_helpers/notices";

const SETTINGS = { decision: true, report: true, info: true, sound: true, quiet_hours: { enabled: true, start: "22:00", end: "07:00" } };

async function open(page: Page, theme: string) {
  await page.addInitScript(({ theme, projectKey, settings }) => {
    localStorage.setItem("gwt:ui:theme", theme);
    const state = window as any;
    state.__sent = [];
    state.__requests = 0;
    class Probe {
      static permission = "default";
      static requestPermission() { state.__requests += 1; Probe.permission = "granted"; return Promise.resolve("granted"); }
      close() {}
    }
    Object.defineProperty(window, "Notification", { configurable: true, value: Probe });
    class FixtureSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      windows: unknown[] = [];
      constructor(readonly url: string) {
        super();
        setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }, 0);
      }
      emit(payload: unknown) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })); }
      send(raw: string) {
        const message = JSON.parse(raw);
        state.__sent.push(message);
        if (message.kind === "get_notification_settings") this.emit({ kind: "notification_settings", settings, error: null });
        if (message.kind === "update_notification_settings") this.emit({ kind: "notification_settings", settings: message.settings, error: null });
        if (message.kind === "native_notification_permission") this.emit({ kind: "native_notification_permission", state: "unavailable" });
        if (message.kind === "create_window") this.windows.push({ id: `p::${message.preset}`, title: message.preset, preset: message.preset,
          geometry: { x: 0, y: 0, width: 900, height: 700 }, z_index: this.windows.length + 1, status: "running", persist: true, minimized: false, maximized: false });
        else if (message.kind !== "frontend_ready") return;
        this.emit({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "p", recent_projects: [],
          tabs: [{ id: "p", project_key: projectKey, title: "gwt", project_root: "/fixture", kind: "git",
            workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [...this.windows] } }] } });
      }
      close() { this.readyState = 3; }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureSocket });
  }, { theme, projectKey: APP_PROJECT_KEY, settings: SETTINGS });
  await installEmbeddedRoutes(page);
  await page.goto(APP_URL);
  await expect(page).toHaveTitle(/gwt/);
  await expect(page.locator("#op-notifications-button")).toBeVisible();
}

const SCAN_FAILED = { level: "error", message: "gwt could not check the tasks. The task list may be out of date. gwt tries again by itself.",
  details: "Issues scan failed at candidate-load stage: GitHub connection failed" };

const fill = (page: Page) => tellNotices(page,
  { id: "launch", issue_number: 8240, message: "Issues launch requested" },
  { id: "host", project_key: null, message: "Host update ready" },
  { id: "scan", issue_number: 8240, count: 2, ...SCAN_FAILED },
  { id: "done", issue_number: 8262, level: "done", category: "report", message: "Issue #8262 completed: delete logs after 30 days" },
  { id: "decide", issue_number: 8210, level: "warn", category: "decision", title: "This task is stuck",
    message: "Issue #8210 needs human attention: how to handle a settings file with a-very-long-name-that-has-no-place-to-break.toml" });

let errors: string[] = [];
test.beforeEach(async ({ page }, info) => {
  errors = [];
  page.on("pageerror", error => errors.push(String(error)));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await open(page, info.project.name.includes("light") ? "light" : "dark");
});
test.afterEach(() => expect(errors, "console and page errors").toEqual([]));

test("AC-034: the screen fits 1440, 1024, 390 and 360 px", async ({ page }, info) => {
  await fill(page);
  await page.locator("#op-notifications-button").click();
  const screen = page.locator("#notification-center");
  await expect(screen.locator(".notification-center__item")).toHaveCount(5);
  await expect(page.locator(".toast-alerts__item"), "no card covers the list").toHaveCount(0);
  await screen.getByRole("button", { name: "Show details" }).first().click();
  await screen.getByRole("button", { name: "Choose what notifies you" }).click();
  await expect(screen.getByRole("switch")).toHaveCount(6);
  // Opening the details read the only failure; a new one marks the bell again.
  await tellNotices(page, { id: "scan-again", issue_number: 8301, ...SCAN_FAILED });
  for (const width of [1440, 1024, 390, 360, 320]) {
    await page.setViewportSize({ width, height: width > 600 ? 900 : 844 });
    await screen.evaluate(node => { node.scrollTop = 0; });
    await page.screenshot({ path: info.outputPath(`notifications-${width}.png`) });
    await screen.evaluate(node => { node.scrollTop = node.scrollHeight; });
    await page.screenshot({ path: info.outputPath(`notifications-settings-${width}.png`) });
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), `page at ${width}px`).toBeLessThanOrEqual(0);
    expect(await screen.evaluate(node => node.scrollWidth - node.clientWidth), `screen at ${width}px`).toBeLessThanOrEqual(0);
    if (width > 600) continue;
    // Both marks are on the phone's tab: a decision and a failure.
    const tab = page.locator('[data-destination="tab-notifications"]');
    await expect(tab.locator(".app-head__count")).toBeVisible();
    await expect(tab.locator(".app-head__error")).toBeVisible();
    const marks = await tab.evaluate(bell => {
      const [icon, count, error] = [".app-head__icon", ".app-head__count", ".app-head__error"].map(selector => bell.querySelector(selector)!.getBoundingClientRect());
      const over = (one: DOMRect, other: DOMRect) => Math.max(0, Math.min(one.right, other.right) - Math.max(one.left, other.left));
      return { apart: over(count, error) === 0, hidden: Math.max(over(icon, count), over(icon, error)) / icon.width };
    });
    expect(marks.apart, `the two marks lie side by side at ${width}px`).toBe(true);
    expect(marks.hidden, `the marks leave the bell in sight at ${width}px`).toBeLessThan(0.25);
    await expect(page.locator("#close-project-button")).toBeInViewport({ ratio: 1 });
    expect(await page.locator(".app-head__row").evaluate(row => row.scrollWidth - row.clientWidth), `header at ${width}px`).toBeLessThanOrEqual(0);
    const short = await screen.locator("button:visible, label.notification-settings__switch, input[type=time]").evaluateAll(nodes => nodes
      .map(node => [node.getAttribute("aria-label") || node.textContent, node.getBoundingClientRect().height] as const)
      .filter(([, height]) => height < 44));
    expect(short, `tap targets at ${width}px`).toEqual([]);
  }
});

test("AC-029 / AC-030: kinds narrow the list, and a row opens its issue and is read alone", async ({ page }) => {
  await fill(page);
  const bell = page.locator("#op-notifications-button");
  await bell.click();
  const screen = page.locator("#notification-center");
  await screen.getByRole("button", { name: /^Needs you/ }).click();
  await expect(screen.locator(".notification-center__item")).toHaveCount(1);
  await expect(bell).toHaveAttribute("data-unread", "5");
  await screen.getByRole("button", { name: /This task is stuck/ }).click();
  await expect(page.locator('.split-pane')).toHaveAttribute("data-surface", "issues");
  await expect(bell).toHaveAttribute("data-unread", "4");
});

test("AC-032 / AC-033: a waiting question shows a card and one offer that asks only when pressed", async ({ page }, info) => {
  await tellNotices(page, { id: "first", issue_number: 1, message: "Issues launch requested" });
  await expect(page.locator(".toast-alerts__item, .notification-offer")).toHaveCount(0);
  const surfaces = () => page.locator(".split-surfaces").boundingBox();
  const before = await surfaces();
  await fill(page);
  await expect(page.locator(".toast-alerts__item")).toHaveCount(2);
  const offer = page.locator(".notification-offer");
  await expect(offer).toBeVisible();
  expect(await surfaces(), "the offer moves nothing that is about to be pressed").toEqual(before);
  await page.screenshot({ path: info.outputPath("notification-cards.png") });
  expect(await page.evaluate(() => (window as any).__requests)).toBe(0);
  await offer.getByRole("button", { name: "Notify me" }).click();
  await expect(offer).toHaveCount(0);
  expect(await page.evaluate(() => (window as any).__requests)).toBe(1);
  await expect.poll(() => page.evaluate(() => (window as any).__sent.filter((message: any) => message.kind === "project_client_attention").at(-1)?.notification_permission))
    .toBe("granted");
});

test("AC-035: what the page itself recorded is there after a reload", async ({ page }) => {
  const refused = { kind: "window_command_error", id: "p::agent-1", operation: "resize", message: "Refresh the project connection and try again." };
  for (let i = 0; i < 2; i += 1) {
    await page.evaluate(detail => { window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail })); }, refused);
  }
  await expect(page.locator("#op-notifications-button")).toHaveAttribute("data-unread", "1");
  await page.reload();
  const bell = page.locator("#op-notifications-button");
  await expect(bell).toHaveAttribute("data-unread", "1");
  await bell.click();
  const row = page.locator("#notification-center .notification-center__item");
  await expect(row).toContainText("Resize failed");
  await expect(row.locator(".notification-center__count")).toHaveText("×2");
});
