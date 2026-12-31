// The bell of `/` and the notices of every open project
// (notification-toast-center FR-033 to FR-037), against a fixed backend.
import { expect, test, type Page } from "@playwright/test";
import { HUB_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

const ALPHA = "0123456789abcdef";
const BETA = "fedcba9876543210";
const GAMMA = "00000000000000aa";

async function open(page: Page, theme: string) {
  await page.addInitScript(({ theme, keys: [alpha, beta, gamma] }) => {
    localStorage.setItem("gwt:ui:theme", theme);
    const at = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
    const notice = (id: string, minutes: number, change: object) => ({
      id, project_key: alpha, category: "info", level: "info", title: null, message: "", details: null, had_details: false,
      issue_number: null, window_id: null, latest_at: at(minutes), times: [at(minutes)], count: 1, unread: true, resolved: false, ...change,
    });
    let rows = [
      notice("n1", 2, { project_key: beta, category: "decision", level: "warn", title: "Waiting for input", message: "Choose when to switch to the new API is waiting for your input.", issue_number: 19, window_id: "b::agent" }),
      notice("n2", 5, { category: "report", level: "done", message: "Issue #8262 completed: delete logs after 30 days", issue_number: 8262 }),
      notice("n3", 9, { project_key: gamma, category: "decision", level: "warn", title: "This task is stuck",
        message: "Issue #55 needs human attention: how to handle a settings file with a-very-long-name-that-has-no-place-to-break.toml", issue_number: 55 }),
      notice("n4", 14, { level: "error", message: "gwt could not check the tasks. The task list may be out of date. gwt tries again by itself.",
        details: "scan failed at candidate-load stage: GitHub connection failed", had_details: true, count: 34, times: [26, 23, 20, 17, 14].map(at) }),
      notice("n5", 40, { project_key: gamma, category: "decision", level: "warn", title: "Waiting for input", message: "Start from the tray is waiting for your input.", issue_number: 52, unread: false, resolved: true }),
      notice("n6", 1500, { project_key: null, message: "Host update ready", unread: false }),
      // FR-048: behind its button, and in no count.
      notice("n7", 9000, { project_key: null, message: "An older host update is ready" }),
    ];
    const state = window as any;
    state.__marks = [];
    class FixtureSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      constructor(readonly url: string) {
        super();
        setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }, 0);
      }
      emit(payload: unknown) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })); }
      send(raw: string) {
        const message = JSON.parse(raw);
        if (message.kind === "frontend_ready") {
          this.emit({ kind: "hub_state", hub: { app_version: "playwright", recent_projects: [], projects: [[alpha, "task-desk"], [beta, "notes-sync"], [gamma, "shelf-lending"]]
            .map(([project_key, title]) => ({ id: project_key, project_key, title, kind: "git" })) } });
          this.emit({ kind: "notice_list", full: true, dropped: 0, removed: [], notices: rows });
        }
        if (message.kind !== "mark_notices") return;
        state.__marks.push(message);
        const named = (row: { id: string }) => message.ids.includes(row.id);
        if (message.action === "dismiss") {
          rows = rows.filter(row => !named(row));
          this.emit({ kind: "notice_list", full: false, dropped: 0, removed: message.ids, notices: [] });
        } else {
          rows = rows.map(row => named(row) ? { ...row, unread: false } : row);
          this.emit({ kind: "notice_list", full: false, dropped: 0, removed: [], notices: rows.filter(named) });
        }
      }
      close() { this.readyState = 3; }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureSocket });
  }, { theme, keys: [ALPHA, BETA, GAMMA] });
  await installEmbeddedRoutes(page);
  await page.goto(HUB_URL);
}

let errors: string[] = [];
test.beforeEach(async ({ page }, info) => {
  errors = [];
  page.on("pageerror", error => errors.push(String(error)));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await open(page, info.project.name.includes("light") ? "light" : "dark");
});
test.afterEach(() => expect(errors, "console and page errors").toEqual([]));

test("AC-042: Home's bell counts every project, and its screen fits each width", async ({ page }, info) => {
  const bell = page.locator("#op-notifications-button");
  await expect(bell).toHaveAttribute("aria-label", "Notifications (4 unread, 2 decisions, includes error notifications)");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.screenshot({ path: info.outputPath("all-notices-home-1440.png") });
  await bell.click();
  const screen = page.locator("#notification-center");
  await expect(screen.locator(".notification-center__item")).toHaveCount(6);
  await expect(screen.locator("[data-notices-earlier]")).toHaveText("Show 1 from more than 3 days ago");
  await expect(screen.locator(".notification-center__source")).toHaveText(["notes-sync #19", "task-desk #8262", "shelf-lending #55", "task-desk", "shelf-lending #52", "This computer"]);
  for (const width of [1440, 1024, 390, 360]) {
    await page.setViewportSize({ width, height: width > 600 ? 900 : 844 });
    await screen.evaluate(node => { node.scrollTop = 0; });
    await page.screenshot({ path: info.outputPath(`all-notices-${width}.png`) });
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), `page at ${width}px`).toBeLessThanOrEqual(0);
    expect(await screen.evaluate(node => node.scrollWidth - node.clientWidth), `screen at ${width}px`).toBeLessThanOrEqual(0);
    await screen.evaluate(node => { node.scrollTop = node.scrollHeight; });
    await expect(screen.getByRole("button", { name: "Notification settings" })).toBeInViewport({ ratio: 1 });
    if (width > 600) continue;
    await expect(page.locator('[data-destination="tab-notifications"] .app-head__count')).toHaveText("2");
    const short = await screen.locator("button:visible").evaluateAll(nodes => nodes
      .map(node => [node.getAttribute("aria-label") || node.textContent, node.getBoundingClientRect().height] as const)
      .filter(([, height]) => height < 44));
    expect(short, `tap targets at ${width}px`).toEqual([]);
  }
});

test("AC-043: a row is read by gwt's answer, opens its project, and Escape leaves the screen", async ({ page }) => {
  const bell = page.locator("#op-notifications-button");
  await bell.click();
  const screen = page.locator("#notification-center");
  await screen.getByRole("button", { name: "Show details" }).click();
  await expect(screen.locator(".notification-center__details-content")).toHaveText("scan failed at candidate-load stage: GitHub connection failed");
  await expect(bell).toHaveAttribute("aria-label", "Notifications (3 unread, 2 decisions)");
  await screen.getByRole("button", { name: /^Finished/ }).click();
  await screen.getByRole("button", { name: "Clear \"Finished\"" }).click();
  await expect(screen).toContainText("No notifications of this kind");
  await page.keyboard.press("Escape");
  await expect(screen).toBeHidden();
  await bell.click();
  await screen.getByRole("button", { name: /^All/ }).click();
  await screen.getByRole("button", { name: /Choose when to switch/ }).click();
  await expect(page).toHaveURL(new RegExp(`/p/${BETA}`));
});
