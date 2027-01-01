/* Issue #4777 T-1 — the rail separates Works from the Agents roster.
 *
 * The project rail and application tools share a dock
 * with an icon and a visible label. The pressed entry is the surface of the focused window, a
 * click opens (or focuses) that surface, and at 860px and below the rail is a
 * strip across the top of the surfaces. Runs against the embedded frontend with
 * a stub backend, in both themes, with zero console / page errors.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { agentTerminal, openAgent, openTasks } from "./_helpers/agent-entry";
import { chooseInNavigation } from "./_helpers/navigation";
import { tellNotices } from "./_helpers/notices";
import { MACHINE_SETTINGS, openSettingsTab } from "./_helpers/settings";
import { openPmSettings, openPmTerminal } from "./_helpers/pm-settings";

// browser-check supplies an isolated checkout server; fixture mode remains
// useful for fast development while both modes exercise the same UI code.
const surfaceAppUrl = process.env.GWT_PLAYWRIGHT_BASE_URL
  ? new URL(new URL(APP_URL).pathname, process.env.GWT_PLAYWRIGHT_BASE_URL).href
  : APP_URL;
async function installSurfaceAssets(page: Page) {
  if (!process.env.GWT_PLAYWRIGHT_BASE_URL) await installEmbeddedRoutes(page);
}

type SentMessage = {
  kind?: string;
  id?: string;
  preset?: string;
  surface_owner?: string;
  origin_session_id?: string;
  bounds?: { width: number; height: number };
};

test.describe("Surface rail", () => {
  test.setTimeout(60_000);
  test.use({
    deviceScaleFactor: 1,
    viewport: { width: 1440, height: 900 },
  });

  test("Issue #8708 keeps project navigation local after visiting a shared screen", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await expect(windowById(page, "logs-window")).toBeVisible();
    const rail = page.locator(".project-screens");
    await expect(rail.locator("[data-surface]")).toHaveText(["PM", /^Needs you/, "Tasks", "Agent history", "Specs", "Search", "Branches", "Logs", "Settings"]);
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    await expect(page.locator('.agents-surface')).toBeVisible();
    await expect(rail.locator('[data-surface="agents"]')).toHaveAttribute("aria-current", "page");
    await chooseInNavigation(page, '[data-destination="environments"]');
    await expect(rail.locator('[aria-current="page"]')).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  // gui-full-refresh FR-010, AC-012
  test("the browser's Back and Forward go between the screens of the project", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await expect(windowById(page, "logs-window")).toBeVisible();
    const address = page.url();
    const open = (surface: string) => expect(page.locator(`.project-screens [data-surface="${surface}"]`)).toHaveAttribute("aria-current", "page");
    for (const surface of ["agents", "specs", "logs"]) {
      await chooseInNavigation(page, `.project-screens [data-surface="${surface}"]`);
      await open(surface);
    }
    await page.goBack();
    await open("specs");
    await page.goBack();
    await open("agents");
    await page.goForward();
    await open("specs");
    await page.goForward();
    await open("logs");
    expect(page.url()).toBe(address);
    expect(errors).toEqual([]);
  });

  test.afterEach(async ({ page }) => {
    await expect(page.locator(".render-degradation-banner")).toHaveCount(0);
  });

  for (const [surface, focusedId] of [["settings", "settings-grouped"], ["logs", "logs-window"], ["issues", "legacy-issues-window"]] as const) {
    test(`restoring ${surface} ignores legacy canvas geometry and grouping`, async ({ page }, testInfo) => {
      const errors = captureBrowserErrors(page);
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page, true, false, focusedId);
      await page.goto(surfaceAppUrl);
      const main = page.getByRole("region", { name: "Main pane", exact: true });
      // Restored Settings stays configuration-only, independent of Issues.
      // The Logs window shares the Settings pane, and keeps its own entry.
      const visibleSurface = surface === "logs" ? "settings" : surface;
      await expect(main).toHaveAttribute("data-surface", visibleSurface);
      await expect(main.locator(`.workspace-window[data-id='${focusedId}']`)).toBeVisible();
      if (surface === "settings") {
        await expect(main.getByRole("tab", { name: "General", exact: true })).toHaveAttribute("aria-selected", "true");
        await expect(main.locator(".issue-bridge-root")).toHaveCount(0);
      }
      await expectSurfaceOnly(page);
      await page.reload();
      await expect(main).toHaveAttribute("data-surface", visibleSurface);
      await expectSurfaceOnly(page);
      // A project change closes the previous layout before restoring the
      // next catalog. Returning must restore the saved surface as well.
      await page.evaluate(() => (window as any).__switchSurfaceProject("tab-2"));
      await expect(main).toHaveAttribute("data-surface", "settings");
      await expect(main.locator('[data-id="second-logs"]')).toBeVisible();
      await expectSurfaceOnly(page);
      await page.evaluate(() => (window as any).__switchSurfaceProject("tab-1"));
      await expect(main).toHaveAttribute("data-surface", visibleSurface);
      await expect(main.locator(`.workspace-window[data-id='${focusedId}']`)).toBeVisible();
      await expectSurfaceOnly(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
      await page.screenshot({ path: testInfo.outputPath(`restored-${surface}.png`) });
      expect(errors).toEqual([]);
    });
  }

  test("rail choice survives delayed initial windows", async ({ page }, testInfo) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, false, false, "logs-window", true);
    await page.goto(surfaceAppUrl);
    await expect(page).toHaveTitle(/Surface Rail Fixture/);
    await expect(page.locator('.workspace-window[data-id="logs-window"]')).toHaveCount(0);
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main).toHaveAttribute("data-surface", "agents");
    await page.evaluate(() => (window as any).__releaseSurfaceWindows());
    await expect(page.locator('.workspace-window[data-id="logs-window"]')).toBeAttached();
    await expect(main).toHaveAttribute("data-surface", "agents");
    await expect(page.locator('.project-screens [data-surface="agents"]')).toHaveAttribute("aria-current", "page");
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    expect(errors).toEqual([]);
  });

  // Issue #8516: the status strip stays on one line without overflowing at
  // 1278px and narrower; a long "Run automatically" value keeps its full text in title.
  test("status strip does not overflow at 1278px and narrower widths", async ({ page }, testInfo) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await expect(windowById(page, "logs-window")).toBeVisible({ timeout: 10_000 });
    const strip = page.locator("#op-status-strip");
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "issue_monitor_status", status: {
      enabled: true, state: "idle", active_count: 0, max_active_agents: 16, terminal_queue: [], queue_len: 0,
      decision_waits: { count: 128, since: new Date(Date.now() - 125 * 60_000).toISOString() },
    } }));
    await expect(page.locator("#op-strip-decision-waits")).toHaveText("128 wait for the PM · 2 h");
    await expect(page.locator("#op-strip-issue-monitor")).toHaveAttribute("title", /128 tasks wait for the Project Manager's decision/);
    await page.locator("#op-strip-issue-monitor-value").evaluate(node => { node.textContent = "Idle · 128 queued · 12 of 16 active"; });
    await page.locator("#op-strip-needs-human").evaluate(node => {
      node.removeAttribute("hidden");
      node.textContent = "Needs attention: 2";
    });
    await page.locator("#op-strip-runtime-health-value").evaluate(node => {
      node.innerHTML = '<span>High</span><span class="op-status-strip__usage"> · CPU 100% · Memory 5.0 GiB</span>';
    });
    const counts = strip.locator("#op-strip-running, #op-strip-waiting, #op-strip-error");
    await counts.evaluateAll(nodes => nodes.forEach(node => { node.textContent = "12"; }));
    for (const width of [1278, 1024, 900, 899, 800, 720, 640, 480, 375, 320]) {
      await page.setViewportSize({ width, height: 900 });
      const box = await strip.evaluate(node => ({ scroll: node.scrollWidth, client: node.clientWidth, height: node.getBoundingClientRect().height,
        line: parseFloat(getComputedStyle(node).fontSize) * 3 }));
      const overflowing = await strip.locator(".op-status-strip__cell:visible").evaluateAll(cells =>
        cells.filter(cell => cell.scrollWidth > cell.clientWidth).map(cell => cell.className));
      expect(overflowing, `card contents fit at ${width}px`).toEqual([]);
      const shown = strip.locator("#op-strip-running:visible, #op-strip-waiting:visible, #op-strip-error:visible");
      await expect(shown, `counts at ${width}px`).toHaveCount(3);
      expect(await shown.evaluateAll(nodes => nodes.every(node =>
        node.scrollWidth <= node.clientWidth)), `counts fit at ${width}px`).toBe(true);
      expect(box.scroll, `strip fits at ${width}px`).toBeLessThanOrEqual(box.client);
      expect(box.height, `strip stays on one line at ${width}px`).toBeLessThan(box.line * 2);
      await expect(page.locator("#op-strip-idle")).toBeHidden();
    }
    await expect(page.locator("#op-strip-issue-monitor")).toHaveAttribute("title", /tasks start in the PM's order as places open/);
    await expect(page.locator(".op-status-strip__cell--error .op-status-strip__label")).toHaveText("Error");
    await page.setViewportSize({ width: 1278, height: 900 });
    // What needs a person is read whole, and no wait is cut to a letter.
    const needs = page.locator("#op-strip-needs-human"), cell = page.locator("#op-strip-issue-monitor");
    for (const width of [1920, 1600, 1440, 1278]) {
      await page.setViewportSize({ width, height: 900 });
      const [bar, box] = [(await cell.boundingBox())!, (await needs.boundingBox())!];
      expect(await needs.evaluate(node => node.scrollWidth <= node.clientWidth), `"Needs attention" at ${width}px`).toBe(true);
      expect(box.y, `"Needs attention" stands in the bar at ${width}px`).toBeLessThan(bar.y + bar.height / 2);
      expect(await page.locator("#op-strip-decision-waits").evaluate(node => node.scrollWidth <= node.clientWidth), `waits at ${width}px`).toBe(true);
    }
    const load = page.locator("#op-strip-runtime-health-value");
    // The same beside a version that waits to be installed (gui-full-refresh FR-020).
    await page.locator("#app-version").evaluate(node => { node.removeAttribute("hidden"); node.textContent = "v9.108.0 -> v9.109.0"; });
    for (const width of [1500, 1440, 1366, 1280]) {
      await page.setViewportSize({ width, height: 900 });
      const [bar, box] = [(await cell.boundingBox())!, (await needs.boundingBox())!];
      expect(await needs.evaluate(node => node.scrollWidth <= node.clientWidth), `"Needs attention" beside an update at ${width}px`).toBe(true);
      expect(box.y, `"Needs attention" stands in the bar beside an update at ${width}px`).toBeLessThan(bar.y + bar.height / 2);
      expect(await load.evaluate(node => node.scrollWidth <= node.clientWidth), `the load beside an update at ${width}px`).toBe(true);
    }
    await page.setViewportSize({ width: 1278, height: 900 });
    expect(await load.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    // Dismiss transient notices before capturing the Load and "Run automatically" cards.
    await page.locator(".toast-alerts__dismiss").evaluateAll(buttons => buttons.forEach(button => (button as HTMLElement).click()));
    await expect(page.locator(".toast-alerts__item")).toHaveCount(0);
    await strip.screenshot({ path: testInfo.outputPath("status-strip-1278.png") });
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    expect(errors).toEqual([]);
  });

  test("Tasks' Open terminal returns to the shell that is running", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, true, false, "shell-window");
    await page.goto(surfaceAppUrl);
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main.locator('[data-id="shell-window"]')).toBeVisible();
    await openTasks(page);
    await expect(windowById(page, "shell-window")).toBeHidden();
    await clearMessages(page);
    await main.locator('[data-action="task-views"]').click();
    await main.locator('[data-action="open-shell"]').click();
    await expect(main.locator('[data-id="shell-window"]')).toBeVisible();
    expect((await sentMessages(page)).filter(message => message.kind === "create_window")).toEqual([]);

    // An agent started by hand and a terminal belong to no task, so the list ends with them.
    await openTasks(page);
    await page.screenshot({ path: test.info().outputPath("tasks-one-off.png") });
    const terminals = main.getByRole("list", { name: "Open terminals", exact: true });
    await terminals.getByRole("button", { name: /^Open / }).click();
    await expect(main.locator('[data-id="shell-window"]')).toBeVisible();
    await openTasks(page);
    await main.getByRole("list", { name: "One-off tasks", exact: true }).locator('[data-window-id="agent-one"] button').click();
    // It opens as every task does, without an Issue.
    const task = page.locator(".split-pane .task-talk");
    await expect(task.getByRole("group", { name: "View" })).toHaveText("ConversationTerminal");
    await task.locator('[data-view="terminal"]').click();
    await expect(task.locator('.terminal-root[data-window-id="agent-one"]')).toBeVisible();
    await page.screenshot({ path: test.info().outputPath("one-off-task.png") });
    await task.locator('[data-action="back"]').click();
    await terminals.getByRole("button", { name: /^Close / }).click();
    await expect.poll(async () => (await sentMessages(page)).filter(message => message.kind === "close_window")).toEqual([{ kind: "close_window", id: "shell-window" }]);
    expect(errors).toEqual([]);
  });

  // gui-full-refresh FR-009, AC-021.
  test("work without an Issue leaves the navigation when it stops, and stands there while its record is open", async ({ page }, testInfo) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, true, false, "shell-window", false, "stopped");
    const send = (full: boolean, rows: object[]) => page.evaluate(({ full, rows }) => {
      const key = location.pathname.split("/").filter(Boolean).at(-1);
      (window as any).__surfaceRailSocket().emit({ kind: "side_list", full, removed: [], projects: full ? [{ project_key: key, title: "gwt", project_root: "/fixture", running: 0 }] : [],
        tasks: rows.map(row => ({ project_key: key, issue_number: null, recent: true, started_at_ms: 1, ...row })) });
    }, { full, rows });
    const row = (id: string, state: string, more = {}) => ({ id, title: id, state, window_id: `window-${id}`, ...more });
    const codex = (state: string) => row("Codex", state, { window_id: "agent-one" });
    const side = page.locator("[data-side-task]");
    const names = () => side.evaluateAll(nodes => nodes.map(node => node.getAttribute("data-side-task")).sort());
    // The list comes whole with each load of the page.
    const load = async (open: () => Promise<unknown>) => {
      await open();
      await expect(windowById(page, "shell-window")).toBeVisible();
      await send(true, [row("issue", "stopped", { issue_number: 8428 }), row("stuck", "paused"), codex("stopped"), row("Claude Code", "stopped"), row("Start Work", "stopped")]);
      await expect.poll(names).toEqual(["issue", "stuck"]);
      await expect(page.locator("[data-side-more]")).toHaveCount(0);
    };
    await load(() => page.goto(surfaceAppUrl));
    await load(() => page.reload());
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    await page.screenshot({ path: testInfo.outputPath("side-lone-away.png") });

    await openTasks(page);
    await clearMessages(page);
    // What stopped waits behind one line of the Tasks screen (issue-window-sole-work-surface FR-067).
    const records = page.getByRole("list", { name: "One-off tasks", exact: true }), record = records.locator('[data-window-id="agent-one"]');
    await records.locator('[data-action="show-stopped-agents"]').click();
    await expect(record).toContainText("Stopped");
    await record.getByRole("button").click();
    await expect.poll(names).toEqual(["Codex", "issue", "stuck"]);
    await expect(side.and(page.locator('[aria-current="page"]'))).toHaveAttribute("data-side-task", "Codex");
    // The row moves in; the picture is of the row at rest.
    await side.and(page.locator('[aria-current="page"]')).click({ trial: true });
    await expect(page.locator(".split-pane .task-talk")).not.toContainText("Running");
    await page.screenshot({ path: testInfo.outputPath("side-lone-open.png") });
    await page.locator('.split-pane .task-talk [data-action="back"]').click();
    await expect.poll(names).toEqual(["issue", "stuck"]);
    await expect(record).toContainText("Stopped");
    await page.screenshot({ path: testInfo.outputPath("side-lone-left.png") });

    await send(false, [codex("running")]);
    await expect.poll(names).toEqual(["Codex", "issue", "stuck"]);
    await send(false, [codex("stopped")]);
    await expect.poll(names).toEqual(["issue", "stuck"]);
    const changes = (await sentMessages(page)).map(message => message.kind ?? "").filter(kind => /close|stop|delete|remove|dequeue/.test(kind));
    expect(changes, "only the view changes").toEqual([]);
    expect(errors).toEqual([]);
  });

  // #9910: an Issue with an earlier failure and an agent that waits, beside stopped work without one.
  test("a failure and a wait stay in the navigation while stopped lone work is put away", async ({ page }, testInfo) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, true, false, "shell-window", false, "stopped");
    const row = (id: string, state: string, more = {}) => ({ id, title: id, state, issue_number: null, recent: true, started_at_ms: 1, window_id: `window-${id}`, ...more });
    const lone = ["Codex", "Claude Code", "Start Work"].map(id => row(id, "stopped"));
    const issue = (state: string) => row("issue", state, { title: "Sample task", issue_number: 42 });
    const send = (full: boolean, tasks: object[]) => page.evaluate(({ full, tasks }) => {
      const key = location.pathname.split("/").filter(Boolean).at(-1);
      (window as any).__surfaceRailSocket().emit({ kind: "side_list", full, removed: [], projects: full ? [{ project_key: key, title: "gwt", project_root: "/fixture", running: 0 }] : [],
        tasks: tasks.map(task => ({ project_key: key, ...task })) });
    }, { full, tasks });
    const rows = () => page.locator("[data-side-task]").evaluateAll(nodes => nodes.map(node => [node.getAttribute("data-side-task"), node.querySelector(".task-mark")?.textContent?.trim()]));
    const load = async (open: () => Promise<unknown>, state: string, label: string) => {
      await open();
      await expect(windowById(page, "shell-window")).toBeVisible();
      await send(true, [...lone, issue(state)]);
      await expect.poll(rows).toEqual([["issue", label]]);
      await expect(page.locator("[data-side-more]")).toHaveCount(0);
    };
    await load(() => page.goto(surfaceAppUrl), "error", "Error");
    await page.screenshot({ path: testInfo.outputPath("side-error-kept.png") });
    for (const [state, label] of [["waiting", "Needs you"], ["paused", "Stuck"], ["running", "Running"], ["error", "Error"], ["paused", "Stuck"]]) {
      await send(false, [issue(state)]);
      await expect.poll(rows).toEqual([["issue", label]]);
    }
    await load(() => page.reload(), "paused", "Stuck");
    await page.screenshot({ path: testInfo.outputPath("side-wait-kept.png") });
    await send(false, [row("Codex", "error")]);
    await expect.poll(rows).toEqual([["Codex", "Error"], ["issue", "Stuck"]]);
    await send(false, [row("Codex", "stopped")]);
    await expect.poll(rows).toEqual([["issue", "Stuck"]]);
    expect(errors).toEqual([]);
  });

  // issue-window-sole-work-surface FR-067.
  for (const theme of ["dark", "light"]) {
    test(`in ${theme}, what stopped without a task is one line, and an earlier PM is none`, async ({ page }, info) => {
      const errors = captureBrowserErrors(page);
      await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page, true, false, "stopped-agents");
      await page.goto(surfaceAppUrl);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await openTasks(page);
      const list = page.getByRole("list", { name: "One-off tasks", exact: true }), line = list.locator('[data-action="show-stopped-agents"]');
      await expect(line).toHaveText("Stopped, 12");
      await expect(list).not.toContainText("pm/resident");
      const rows = list.locator('[data-window-id^="stopped-"]');
      for (const width of [1440, 390]) {
        await page.setViewportSize({ width, height: 900 });
        await expect(rows).toHaveCount(0);
        await line.scrollIntoViewIfNeeded();
        await page.screenshot({ path: info.outputPath(`tasks-stopped-${width}-${theme}.png`) });
        await line.click();
        await expect(rows).toHaveCount(12);
        await expect(rows.first()).toContainText(/Started Dec 30, (2026, )?14:01/);
        await rows.nth(3).scrollIntoViewIfNeeded();
        expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), `nothing scrolls sideways at ${width}px`).toBeLessThanOrEqual(0);
        await page.screenshot({ path: info.outputPath(`tasks-stopped-open-${width}-${theme}.png`) });
        await line.click();
      }
      expect(errors).toEqual([]);
    });
  }

  for (const id of ["pm-window", "shell-window"]) {
    test(`fixed ${id} has no destructive canvas chrome after restoration`, async ({ page }, testInfo) => {
      const errors = captureBrowserErrors(page);
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page, true, false, id);
      await page.goto(surfaceAppUrl);
      const surface = page.getByRole("region", { name: "Main pane", exact: true });
      if (id === "pm-window") {
        // A project opens on the talk with its PM; the terminal is one step away.
        await expect(surface).toHaveAttribute("data-surface", "chat");
        await openPmTerminal(page);
      }
      const content = surface.locator(`[data-id="${id}"]`);
      const assertFixed = async () => {
        await expect(content).toBeVisible();
        await expect(surface.locator('[data-action="close"], [data-action="minimize-to-issue"], .resize-handle, .window-tabs')).toHaveCount(0);
        await expect(page.locator("#window-close-confirm-modal")).toHaveCount(0);
        await expect(content.locator(".issue-window-header")).toHaveCount(0);
      };
      await assertFixed();
      if (id === "pm-window") {
        const header = content.locator(".titlebar");
        await expect(header.locator(':scope > [data-action="pm-home"]:first-child')).toBeVisible();
        const before = await content.boundingBox();
        await header.click();
        const box = await header.boundingBox();
        await page.mouse.move(box!.x + 30, box!.y + 10);
        await page.mouse.down();
        await page.mouse.move(box!.x + 150, box!.y + 80, { steps: 3 });
        await page.mouse.up();
        expect(await content.boundingBox()).toEqual(before);
        await page.evaluate(() => (window as any).__updateSurfaceAgent("pm-window", { status: "exited" }));
        await expect(content.locator('[data-action="restart"]')).toBeHidden();
      }
      await content.locator(".xterm-helper-textarea").press("Escape");
      await content.locator(".xterm-helper-textarea").press("Delete");
      await assertFixed();
      await page.reload();
      await assertFixed();
      // A fresh document receives the persisted workspace just as a restarted
      // GUI or an applied update does; no old DOM or renderer state survives.
      const restored = await page.context().newPage();
      const restoredErrors = captureBrowserErrors(restored);
      try {
        await installSurfaceAssets(restored);
        await installSurfaceRailBackend(restored, true, false, id);
        await restored.goto(surfaceAppUrl);
        await expect(restored.getByRole("region", { name: "Main pane", exact: true })).toHaveAttribute("data-surface", id === "pm-window" ? "pm" : "settings");
        await expect(restored.locator('[data-action="close"], [data-action="minimize-to-issue"], #window-close-confirm-modal')).toHaveCount(0);
        expect(restoredErrors).toEqual([]);
      } finally { await restored.close(); }
      expect((await sentMessages(page)).filter(message => ["close_window", "stop_agent", "stop_window", "restart_window", "move_window", "resize_window"].includes(message.kind || ""))).toEqual([]);
      await page.screenshot({ path: testInfo.outputPath(`fixed-${id}.png`) });
      expect(errors).toEqual([]);
    });
  }

  test("Settings events and notification framing retain the fixed surface layout", async ({ page }, testInfo) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, true);
    await page.goto(surfaceAppUrl);
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main).toHaveAttribute("data-surface", "settings");
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "system" } })));
    await expect(main).toHaveAttribute("data-surface", "settings");
    await expect(main.getByRole("tab", { name: "Phone & system", exact: true })).toHaveAttribute("aria-selected", "true");
    await expectSurfaceOnly(page);
    // Runtime attention uses the real frameWindow entry point.
    await page.evaluate(() => (window as any).__updateSurfaceAgent("agent-one", { purpose_title: "Split the report" }, true));
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "terminal_status", id: "agent-one", status: "waiting" }));
    await tellNotices(page, { id: "wait", category: "decision", level: "warn", title: "Waiting for input",
      message: "Split the report is waiting for your input.", window_id: "agent-one" });
    const notice = page.locator(".toast-alerts__item").filter({ hasText: "Split the report is waiting for your input." });
    await expect(notice).toBeVisible();
    await expect(notice).not.toContainText("agent-one");
    await notice.click();
    await expect(main).toHaveAttribute("data-surface", "agent");
    await expect(main.locator('.workspace-window[data-id="agent-one"] .xterm')).toBeVisible();
    await expectSurfaceOnly(page);
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } })));
    await expect(main).toHaveAttribute("data-surface", "settings");
    await expect(main.locator(".issue-bridge-root")).toHaveCount(0);
    await expectSurfaceOnly(page);
    await page.screenshot({ path: testInfo.outputPath("fixed-layout-entry-points.png") });
    expect(errors).toEqual([]);
  });

  // SPEC pm-conversation-home FR-032 to FR-034 (AC-030 to AC-032).
  for (const width of [1440, 390]) {
    test(`Needs you keeps the questions, what the PM changed and what is settled on one page at ${width}px`, async ({ page }, testInfo) => {
      const errors: string[] = [];
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      page.on("pageerror", error => errors.push(String(error)));
      await page.setViewportSize({ width, height: 900 });
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page);
      const at = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
      const card = (id: string, extra: object) => ({ id, issue: 42, kind: "product", target: id, question: `Question ${id}?`, materials: `What led to ${id}.`,
        options: ["Keep it", "Change it"], option_effects: [], recommendation: "Keep it", reason: "Nothing else has to change.",
        impact: "Only the list changes.", status: "open", created_at: at(12), deferred_seq: null, ...extra });
      const queue = {
        decisions: [
          card("list", { question: "Where should the task list stand?", option_effects: ["The list stays on the left.", "The list moves into its own tab."],
            against: "Two of the five people asked look for it in its own tab first.", unknowns: "How it reads with more than 200 tasks. Nobody has tried it." }),
          card("undo", { issue: null, kind: "pm_decision", target: "pm-operation:update.settings.set", question: "The PM changed whether gwt updates itself. Keep or undo it?",
            materials: '- t0: {"auto_apply_updates":false} (attempt old)\n- t1: {"auto_apply_updates":true} (attempt run-1)\n- t2: {"auto_apply_updates":false} (attempt run-2)',
            changed: { place: "gwt on this computer", older: 1, changes: [
              { at: at(20), attempt_id: "run-2", rows: [{ label: "Update gwt by itself", before: "On", after: "Off" }] },
              { at: at(300), attempt_id: "run-1", reason: "The next version fixes the import.", rows: [{ label: "Update gwt by itself", before: "Off", after: "On" }] }] }, options: ["Keep — ratify what the PM did", "Undo — the PM rolls the change back"], recommendation: "Keep — ratify what the PM did" }),
          card("allow", { issue: null, kind: "pm_decision", target: "pm-confirm:settings.machine.set:1", confirms: { operation: "settings.machine.set", params_sha256: "0" },
            question: "Allow the PM to change the settings of this computer, just this once?", materials: 'Requested values:\n- projects_folder: "/work/projects"',
            options: ["Approve — run it once", "Decline — do not run it"], recommendation: null, reason: "gwt runs this only after you approve it, and only once with these values.", impact: null,
            changed: { place: "gwt on this computer", effect: "Changes the shell of new terminals, where new projects are put, what gwt shows when it is opened, or whether gwt measures itself and how long it keeps the results.",
              changes: [{ at: at(12), reason: "The old folder is on a disk that is almost full.", rows: [{ label: "Folder for new projects", before: '"/old/projects"', after: '"/work/projects"' }] }] } }),
        ],
        answered: [{ id: "old", issue: 7, question: "Which storage should the queue use?", can_take_back: true, answer: { text: "1. Keep JSON", by: "user", answered_at: at(90) } }],
        withdrawn: [card("gone", { question: "Merge the first screen as it is?", withdrawal: { gone: "pr_merged", subject: "PR #9", reason: "It was merged before you answered.", withdrawn_at: at(240) } })],
      };
      await page.addInitScript(queue => { (window as any).__needsYouQueue = queue; }, queue);
      await page.goto(surfaceAppUrl);
      await chooseInNavigation(page, '[data-destination="needs"]');
      const needs = page.locator(".needs-you");
      await expect(needs.locator(".need-card")).toHaveCount(3);
      // SPEC decision-queue FR-033: in words, the newest first, with no raw record.
      const changed = needs.locator('[data-needs="changed"]');
      await expect(changed.locator("[data-need-change]")).toHaveText([/Update gwt by itselfOn → Off/, /Update gwt by itselfOff → On.*The next version fixes the import\./s]);
      await expect(changed).not.toContainText(/auto_apply_updates|run-1/);
      await expect(needs.locator('[data-home-topic$=":allow"]')).toContainText('Folder for new projects"/old/projects" → "/work/projects"');
      // SPEC decision-queue FR-031: both stand on the card, the details closed.
      await expect(needs.locator('[data-home-topic$=":list"] .need-facts')).toHaveText(/Speaks against it.*its own tab first\..*Still unknown.*Nobody has tried it\./s);
      await expect(needs.locator('[data-needs="answered"]')).toContainText("Answer: Keep JSON");
      await needs.getByRole("button", { name: "Show these questions" }).click();
      const back = needs.locator('[data-need-taken-back="gone"]');
      await back.getByRole("button").first().click();
      await expect(back).toContainText("PR #9 was merged");
      expect(await needs.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`needs-you-${width}.png`) });
      await changed.scrollIntoViewIfNeeded();
      await page.screenshot({ path: testInfo.outputPath(`needs-you-changed-${width}.png`) });
      await needs.locator('[data-home-topic$=":allow"]').scrollIntoViewIfNeeded();
      await page.screenshot({ path: testInfo.outputPath(`needs-you-allow-${width}.png`) });
      await back.scrollIntoViewIfNeeded();
      await page.screenshot({ path: testInfo.outputPath(`needs-you-end-${width}.png`) });
      // decision-queue FR-028 and FR-029: both ended questions can be put back.
      await expect(back.getByRole("button", { name: "Decide this myself" })).toBeVisible();
      await expect(needs.locator('[data-need-answered="old"] [data-need-reopen]')).toHaveText("Take back the answer");
      await needs.getByRole("button", { name: "Undo", exact: true }).click();
      await expect.poll(async () => (await sentMessages(page)).filter(message => message.kind === "home_answer_decision").map(message => message.answer))
        .toEqual(["2. Undo — the PM rolls the change back"]);
      await needs.locator('[data-home-topic$=":list"] [data-need-ask]').click();
      await expect(page.locator(".gwt-home__draft")).toHaveValue("About “Where should the task list stand?” (#42): ");
      expect(errors).toEqual([]);
    });
  }

  // SPEC decision-queue FR-032 (AC-021), pm-conversation-home FR-051 (AC-051).
  for (const width of [1440, 390, 320]) {
    test(`earlier answers say where they are written and can be found at ${width}px`, async ({ page }, testInfo) => {
      const errors: string[] = [];
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      page.on("pageerror", error => errors.push(String(error)));
      await page.setViewportSize({ width, height: 900 });
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page);
      const at = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
      const row = (id: string, minutes: number, question: string, text: string, extra: object) => ({ id, issue: 42, question, can_take_back: true,
        answer: { text, by: "user", answered_at: at(minutes) }, ...extra });
      const queue = { decisions: [], answered_count: 26, unrecorded_count: 1, answered: [
        row("list", 4, "Where should the task list stand?", "1. Keep it", { waits_for_record: true }),
        row("store", 90, "Which storage should the queue use?", "1. Keep JSON", { record: { place: "#42 and the decision-queue spec", recorded_at: at(60) } }),
        row("name", 300, "What should the tab be called?", "Call it Tasks", { record: { unneeded: "The spec says so already", recorded_at: at(280) } }),
      ] };
      await page.addInitScript(queue => { (window as any).__needsYouQueue = queue; }, queue);
      await page.goto(surfaceAppUrl);
      await chooseInNavigation(page, '[data-destination="needs"]');
      const answers = page.locator('[data-needs="answered"]');
      await expect(answers.locator("h2")).toContainText("1 not written down yet");
      await expect(answers.locator('[data-need-answered="list"] [data-need-record]')).toHaveText("Not written down yet");
      await expect(answers.locator('[data-need-answered="store"] [data-need-record]')).toHaveText("Written in #42 and the decision-queue spec");
      expect(await answers.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`needs-answers-${width}.png`) });
      await answers.getByRole("button", { name: "Show older answers" }).click();
      await answers.getByRole("searchbox", { name: "Find an earlier answer" }).fill("storage");
      const asked = async () => (await sentMessages(page)).filter(message => message.kind === "load_home_conversation").map(message => message.answers).filter(Boolean);
      await expect.poll(asked).toContainEqual({ words: "", limit: 40 });
      await expect.poll(asked).toContainEqual({ words: "storage", limit: 20 });
      expect(errors).toEqual([]);
    });
  }

  // SPEC team-work-on-github FR-035 (AC-024).
  for (const width of [1440, 390]) {
    test(`a mark says that the project is shared and opens Team at ${width}px`, async ({ page }, testInfo) => {
      const errors: string[] = [];
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      page.on("pageerror", error => errors.push(String(error)));
      await page.setViewportSize({ width, height: 900 });
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page);
      await page.addInitScript(() => { (window as any).__projectShared = true; });
      await page.goto(surfaceAppUrl);
      const mark = page.locator("[data-project-sharing]");
      await expect(mark).toHaveAttribute("data-project-sharing", "on");
      await expect(mark).toHaveAccessibleName(/Shared through GitHub/);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`project-shared-${width}.png`) });
      await mark.click();
      await expect(page.getByRole("switch", { name: "Stop the questions" })).toBeVisible();
      expect(errors).toEqual([]);
    });
  }

  // SPEC pm-conversation-home FR-042 (AC-041).
  for (const width of [1440, 390]) {
    test(`the PM tab says why the PM does not answer and puts it right at ${width}px`, async ({ page }, testInfo) => {
      const errors: string[] = [];
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      page.on("pageerror", error => errors.push(String(error)));
      await page.setViewportSize({ width, height: 900 });
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page);
      const hold = { decisions: [], pm_hold: { why: "stopped", block: { kind: "launch_failed", restart_clears_it: true,
        reason: "Claude Code was not found on this computer.", required_operation: "Retry it." } } };
      await page.addInitScript(queue => { (window as any).__needsYouQueue = queue; }, hold);
      await page.goto(surfaceAppUrl);
      await chooseInNavigation(page, '.project-screens [data-surface="chat"]');
      const chat = page.locator("[data-home]");
      const notice = chat.locator('[data-chat-notice="pm"]');
      await expect(notice).toContainText("Claude Code was not found on this computer.");
      await expect(chat.locator(".gwt-home__composer-status")).toContainText("nothing can be sent");
      await expect(chat.locator("[data-home-terminal]")).toBeDisabled();
      expect(await chat.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`pm-stopped-${width}.png`) });
      await notice.getByRole("button", { name: "Try again" }).click();
      await expect.poll(async () => (await sentMessages(page)).filter(message => message.kind === "restart_pm_agent").length).toBe(1);
      await expect(notice.getByRole("button", { name: "Starting…" })).toBeDisabled();
      await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "pm_restart_rejected",
        project_key: location.pathname.split("/").filter(Boolean).at(-1), message: "Restart request declined. The project is stopped." }));
      await expect(notice).toContainText("The project is stopped.");
      await page.screenshot({ path: testInfo.outputPath(`pm-start-refused-${width}.png`) });
      await notice.getByRole("button", { name: "Open PM settings" }).click();
      const main = page.getByRole("region", { name: "Main pane", exact: true });
      await expect(main).toHaveAttribute("data-surface", "settings");
      // AC-048: a PM that runs opens on its terminal from its conversation.
      await page.evaluate(() => { (window as any).__needsYouQueue = { decisions: [], pm_window_id: "pm-window" }; });
      await chooseInNavigation(page, '.project-screens [data-surface="chat"]');
      const terminal = chat.getByRole("button", { name: "Terminal", exact: true });
      await expect(terminal).toBeEnabled();
      await page.screenshot({ path: testInfo.outputPath(`pm-chat-terminal-${width}.png`) });
      await terminal.click();
      await expect(main).toHaveAttribute("data-surface", "pm");
      expect(errors).toEqual([]);
    });
  }

  // SPEC pm-conversation-home FR-050 (AC-050).
  for (const width of [1440, 390, 320]) {
    test(`the PM tab says what the PM is on and how old that is at ${width}px`, async ({ page }, testInfo) => {
      const errors: string[] = [];
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      page.on("pageerror", error => errors.push(String(error)));
      await page.setViewportSize({ width, height: 900 });
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page);
      const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
      const present = {
        items: [{ kind: "working", text: "Splitting the export work into three tasks, so that two agents can start today", started_at: ago(52) },
          { kind: "waiting", text: "The checks of #42", started_at: ago(47) }],
        next_trigger: "The checks of #42 end", user_action: "Look at the two pictures in #42", updated_at: ago(41), stale_minutes: 41,
      };
      await page.addInitScript(queue => { (window as any).__needsYouQueue = queue; }, { decisions: [], pm_present: present });
      await page.goto(surfaceAppUrl);
      await chooseInNavigation(page, '.project-screens [data-surface="chat"]');
      const chat = page.locator("[data-home]");
      const line = chat.locator("[data-pm-present]");
      await expect(line).toContainText("Splitting the export work");
      await expect(line.locator("[data-pm-present-stale]")).toHaveText("No update for 41 min");
      await expect(line.locator("[data-pm-present-ask]")).toContainText("Look at the two pictures in #42");
      await expect(line.locator("dl")).toBeHidden();
      await page.screenshot({ path: testInfo.outputPath(`pm-present-${width}.png`) });
      await line.locator("summary").click();
      await expect(line.locator("dl")).toContainText("Waiting for");
      expect(await chat.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`pm-present-open-${width}.png`) });
      expect(errors).toEqual([]);
    });
  }

  test("PM owns only its terminal, and Settings opens it across reload with nearby agents and Start Work", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(String(error)));
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, false, true);
    await page.goto(surfaceAppUrl);
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    const openPm = async () => {
      await openPmTerminal(page);
    };
    const expectPm = async () => {
      await expect(main).toHaveAttribute("data-surface", "pm");
      await expect(main.locator('[data-id="pm-window"]')).toBeVisible();
      await expect(main.locator('.workspace-window')).toHaveCount(1);
      for (const id of ["agent-one", "agent-two", "naming-window", "start-work-shell"]) await expect(windowById(page, id)).toBeHidden();
      await expectSurfaceOnly(page);
    };
    await openPm();
    await expectPm();
    await page.evaluate(() => (window as any).__updateSurfaceAgent("pm-window", {}));
    await expectPm();
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "hub_state", hub: {
      app_version: "playwright", projects: [{ id: "tab-1", title: "Surface Rail Fixture", project_key: location.pathname.split("/").filter(Boolean).at(-1), project_root: "/fixture", kind: "git" }], recent_projects: [],
    } }));
    await expectPm();
    await main.locator('[data-id="pm-window"] .xterm').evaluate(node => { (window as any).__ownedPmTerminal = node; });
    const operations = main.locator('[data-settings-panel="pm"]');
    const expectPmOperations = async () => {
      await expect(main).toHaveAttribute("data-surface", "settings");
      await expect(operations).toBeVisible();
      await expect(windowById(page, "pm-window")).toBeHidden();
      await expect(operations.locator('[data-action="close"]')).toHaveCount(0);
      expect((await sentMessages(page)).filter(message => message.kind === "create_window" && message.surface_owner === "pm")).toEqual([]);
      await expectSurfaceOnly(page);
    };
    await expect(page.locator(".project-screens [data-surface=pm], #op-pm-settings-button")).toHaveCount(0);
    await openPm();
    await openPmSettings(page);
    await expectPmOperations();
    await operations.evaluate(node => { (window as any).__ownedPmOperations = node; });
    await openPm();
    expect(await main.locator('[data-id="pm-window"] .xterm').evaluate(node => node === (window as any).__ownedPmTerminal)).toBe(true);
    await openTasks(page);
    await openPm();
    await openPmSettings(page);
    await expectPmOperations();
    expect(await operations.evaluate(node => node === (window as any).__ownedPmOperations)).toBe(true);
    await page.reload();
    await openPm();
    await expectPm();
    await main.locator('[data-id="pm-window"] .xterm').evaluate(node => { (window as any).__ownedPmTerminal = node; });
    await openPmSettings(page);
    await expectPmOperations();
    await openPm();
    await expectPm();
    expect(await main.locator('[data-id="pm-window"] .xterm').evaluate(node => node === (window as any).__ownedPmTerminal)).toBe(true);
    await openPmSettings(page);
    await expectPmOperations();
    await openPm();
    await expectPm();
    await openTasks(page);
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "launch_wizard_open_error", title: "Start Work", message: "Fixture opening state" }));
    await expect(page.locator("#wizard-modal")).toBeVisible();
    await expect(main).toHaveAttribute("data-surface", "issues");
    await page.locator("#wizard-cancel-button").click();
    await openPm();
    await expectPm();
    await page.screenshot({ path: testInfo.outputPath("pm-surface-ownership.png") });
    expect((await sentMessages(page)).filter(message => message.kind === "open_pm_agent")).toEqual([]);
    expect(errors).toEqual([]);
  });

  test("rail surfaces fill one fixed pane and keep their live views", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", (error) => errors.push(String(error)));
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await expect(windowById(page, "logs-window")).toBeVisible();
    const geometry = () => page.locator(".workspace-window").evaluateAll((elements) =>
      Object.fromEntries(elements.map((element) => {
        const node = element as HTMLElement;
        return [node.dataset.id, [node.style.left, node.style.top, node.style.width, node.style.height]];
      })),
    );
    const original = await geometry();
    await chooseInNavigation(page, '.project-screens [data-surface="logs"]');
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main.locator('[data-id="logs-window"]')).toBeVisible();
    await expectSurfaceOnly(page);
    const areaBox = await page.locator(".surface-area").boundingBox();
    const mainBox = await main.boundingBox();
    expect(mainBox!.width).toBeCloseTo(areaBox!.width, 0);
    await main.locator('[data-id="logs-window"]').evaluate(node => { (window as any).__singleLogsView = node; });
    await expect(page.getByRole("button", { name: "Split view", exact: true })).toHaveCount(0);
    await openAgent(page, "agent-one");
    await expect(main.locator("[data-id='agent-two']")).toHaveCount(0);
    await expect(main.locator("[data-id='pm-window']")).toHaveCount(0);
    // The answer to opening the agent waits for its frame, but the burst below
    // is applied at once: read after it, that answer would put the old name
    // back. Once a later state is on screen, no earlier one is waiting.
    await page.evaluate(() => (window as any).__updateSurfaceAgent("agent-one", { dynamic_title: "Before the burst" }));
    await expect(main.locator("[data-id='agent-one'] .title-text")).toContainText("Before the burst");
    const frameResults = [];
    for (const suspended of [false, true]) {
      const result = await page.evaluate(async suspended => {
        const host = document.querySelector<HTMLElement>(".split-pane")!;
        const before = host.dataset.catalogVersion;
        const originalFrame = window.requestAnimationFrame;
        let renders = 0;
        let completed: () => void;
        const changed = new Promise<void>(resolve => { completed = resolve; });
        const observer = new MutationObserver(records => { renders += records.length; completed(); });
        observer.observe(host, { attributes: true, attributeFilter: ["data-catalog-version"] });
        if (suspended) window.requestAnimationFrame = () => 0;
        const started = performance.now();
        let deadline: ReturnType<typeof setTimeout> | undefined;
        try {
          for (let index = 0; index < 50; index++) {
            (window as any).__updateSurfaceAgent("agent-one", { dynamic_title: `Burst ${index}` }, true);
          }
          const beforeFlush = host.dataset.catalogVersion;
          await Promise.race([changed, new Promise<never>((_, reject) => {
            deadline = setTimeout(() => reject(new Error("Surface frame did not render within one second")), 1000);
          })]);
          return { before, beforeFlush, after: host.dataset.catalogVersion, renders, elapsed: performance.now() - started };
        } finally {
          clearTimeout(deadline);
          observer.disconnect();
          window.requestAnimationFrame = originalFrame;
        }
      }, suspended);
      expect(result.beforeFlush, "receipt leaves the presentation unchanged until the frame").toBe(result.before);
      expect(result.after).not.toBe(result.before);
      expect(result.renders, "the host reconciles a catalog burst once").toBe(1);
      expect(result.elapsed).toBeLessThan(1000);
      await expect(main.locator("[data-id='agent-one'] .title-text")).toContainText("Burst 49");
      frameResults.push({ suspended, ...result });
    }
    await testInfo.attach("Surface frame results", { body: JSON.stringify(frameResults, null, 2), contentType: "application/json" });
    await clearMessages(page);
    await chooseInNavigation(page, '.project-screens [data-surface="logs"]');
    expect(await main.locator('[data-id="logs-window"]').evaluate(node => node === (window as any).__singleLogsView)).toBe(true);
    await chooseInNavigation(page, ".project-screens [data-surface='settings']");
    await expect(main).toHaveAttribute("data-surface", "settings");
    await expect(main.locator(".workspace-window[data-preset='settings']")).toBeVisible();
    await page.setViewportSize({ width: 1000, height: 800 });
    await expect(main).toHaveAttribute("data-surface", "settings");
    const narrowGeometry = await geometry();
    for (const [id, value] of Object.entries(original)) expect(narrowGeometry[id]).toEqual(value);
    expect(await page.locator(".workspace-tools").evaluate(rail => {
      const edge = rail.getBoundingClientRect();
      return [...rail.querySelectorAll(".side-heading, .app-head__label")].filter(label => {
        const range = document.createRange();
        range.selectNodeContents(label);
        const text = range.getBoundingClientRect();
        return text.left < edge.left || text.right > edge.right;
      }).map(label => label.textContent);
    }), "the narrow navigation shows every name whole").toEqual([]);
    await expectSurfaceOnly(page);
    await page.screenshot({ path: testInfo.outputPath("single-surface.png") });
    expect((await sentMessages(page)).filter((message) => message.kind === "close_window")).toEqual([]);
    expect(errors).toEqual([]);
  });

  test("Settings launch controls and PM controls share hover and keyboard explanations without changing settings", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(String(error)));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await page.evaluate(() => {
      (window as any).__surfaceRailSocket().emit({ kind: "issue_monitor_status", status: {
        enabled: true, state: "active", active_count: 1, max_active_agents: 2, max_active_agents_override: 2,
        max_active_agents_mode: "manual", 
        terminal_queue: [], queue_len: 0,
      } });
      (window as any).__surfaceRailSocket().emit({ kind: "pm_status", project_key: location.pathname.split("/").filter(Boolean).at(-1), available: true, paused: false,
        auto_start: true, configured_agent_id: "claude", configured_model: "next-model", loop_interval_secs: 60,
        running_agent_id: "claude", running_model: "current-model", is_running: true,
        agent_options: [{ id: "claude", name: "Claude Code" }, { id: "codex", name: "Codex" }],
      });
    });
    await chooseInNavigation(page, MACHINE_SETTINGS);
    const settings = page.locator('.workspace-window[data-preset="settings"]');
    const firstTab = settings.getByRole("tab", { name: "General", exact: true });
    await settings.getByRole("tab", { name: "PM", exact: true }).click();
    await expect(firstTab).toHaveAttribute("aria-selected", "false");
    await firstTab.click();
    await expect(firstTab).toHaveAttribute("aria-selected", "true");
    await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
    const issueView = page.locator('.workspace-window[data-preset="issue"]');
    await issueView.locator('[data-action="monitor-settings"]').click();
    const issues = settings.locator('[data-settings-panel="issues"]');
    await expect(issues.getByRole("spinbutton", { name: "Max active", exact: true })).toHaveCount(0);
    await clearMessages(page);
    const explain = async (control: ReturnType<Page["locator"]>, pattern: RegExp) => {
      await control.hover();
      await expect(control).toHaveAttribute("aria-describedby", /\S/);
      let ids = (await control.getAttribute("aria-describedby"))!.split(/\s+/);
      const popup = page.locator(`#${ids.at(-1)}`);
      await expect(popup).toBeVisible();
      await expect(popup).toContainText(pattern);
      await page.mouse.move(0, 0);
      await control.focus();
      await expect(control).toBeFocused();
      await expect(popup).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(popup).toBeHidden();
    };
    for (const [name, pattern] of [
      ["Work without asking", /your approval/i],
    ] as const) await explain(issues.locator("[data-settings-issues-controls]").getByLabel(name, { exact: true }), pattern);
    const pm = await openPmSettings(page);
    for (const [role, pattern] of [
      ["pm-autonomy-status", /follows the project stop\/start/i],
      ["pm-running-as", /tool, model and effort of the conversation that runs now/],
      ["pm-pending-chip", /keeps the tool, model and effort it started with/],
      ["pm-loop-interval", /Minimum: 10 seconds/], ["pm-auto-start", /automatically/],
      ["pm-restart", /resume the previous conversation/i],
      ["pm-restart-new", /history is not carried over/i],
    ] as const) await explain(pm.locator(`[data-role="${role}"]`), pattern);
    await page.screenshot({ path: testInfo.outputPath("settings-control-explanations.png") });
    await pm.locator('[data-role="pm-autonomy-status"]').focus();
    const popupId = (await pm.locator('[data-role="pm-autonomy-status"]').getAttribute("aria-describedby"))!.split(/\s+/).at(-1);
    await expect(page.locator(`#${popupId}`)).toBeVisible();
    await chooseInNavigation(page, '.project-screens [data-surface="logs"]');
    await expect(pm).toBeHidden();
    await expect(page.locator(`#${popupId}`)).toBeHidden();
    expect((await sentMessages(page)).filter(message => message.kind === "create_window" && message.surface_owner === "pm")).toEqual([]);
    expect((await sentMessages(page)).filter(message => /^(set_issue_monitor|set_pm|restart_pm|update_viewport)/.test(message.kind || ""))).toEqual([]);
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    expect(errors).toEqual([]);
  });

  test("legacy Columns storage cannot restore a terminal grid", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await page.addInitScript(() => localStorage.setItem("gwt:ui:agent-columns", "3"));
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    await openTasks(page);
    await expect(page.locator('.agents-grid, .agents-tabs')).toHaveCount(0);
    await expect(page.getByRole("spinbutton", { name: "Agent columns" })).toHaveCount(0);
    await page.reload();
    const agents = '.project-screens [data-surface="agents"]';
    await chooseInNavigation(page, agents);
    await expect(page.getByRole("tab", { name: "Team", exact: true })).toBeVisible();
    await expect(page.getByRole("tab", { name: "Past", exact: true })).toBeVisible();
    await page.setViewportSize({ width: 400, height: 700 });
    await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
    await chooseInNavigation(page, agents);
    await expect(page.getByRole("tab", { name: "Team", exact: true })).toBeVisible();
    expect(errors).toEqual([]);
  });

  test("Leaving an agent keeps its terminal live and reopening preserves its identity", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    const terminal = await openAgent(page, "agent-one");
    await terminal.locator(".xterm").evaluate(node => { (window as any).__returnedAgentTerminal = node; });
    await clearMessages(page); await openTasks(page);
    await expect(terminal).toBeHidden();
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "terminal_output", id: "agent-one", data_base64: btoa("LIVE AFTER BACK\r\n") }));
    await openAgent(page, "agent-one");
    await expect(terminal.locator(".xterm-rows")).toContainText("LIVE AFTER BACK");
    expect(await terminal.locator(".xterm").evaluate(node => node === (window as any).__returnedAgentTerminal)).toBe(true);
    await terminal.locator(".xterm-helper-textarea").press("c");
    await expect.poll(async () => (await sentMessages(page)).filter(message => message.kind === "terminal_input")).toContainEqual({ kind: "terminal_input", id: "agent-one", data: "c" });
    expect((await sentMessages(page)).filter(message => ["close_window", "stop_agent"].includes(message.kind || ""))).toEqual([]); expect(errors).toEqual([]);
  });

  test("opening an inactive grouped surface shows it without changing the active tab", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, true);
    await page.goto(surfaceAppUrl);
    await expect(windowById(page, "logs-window")).toBeVisible();
    await clearMessages(page);
    await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
    await expect(page.locator(".split-pane[data-surface='settings'] [data-id='settings-grouped']")).toBeVisible();
    await expect(windowById(page, "logs-window")).toBeHidden();
    await chooseInNavigation(page, '.project-screens [data-surface="logs"]');
    await expect(windowById(page, "settings-grouped")).toBeHidden();
    await expect(windowById(page, "logs-window")).toBeVisible();
    expect((await sentMessages(page)).filter((message) => message.kind === "activate_window_tab")).toEqual([]);
    expect(errors).toEqual([]);
  });

  test("opens every screen of a project from its tabs, and folds the navigation when narrow", async ({
    page,
  }, testInfo) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);

    const rail = page.locator("#workspace-tools");
    const screens = page.locator(".project-screens");
    const more = page.locator("[data-project-more]");
    const entry = (surface: string) => screens.locator(`[data-surface='${surface}']`);
    const open = (surface: string) => chooseInNavigation(page, `.project-screens [data-surface='${surface}']`);

    await expect(windowById(page, "logs-window")).toBeVisible({ timeout: 10_000 });
    await expect(entry("pm")).toHaveCount(0);

    // The topmost window is the Logs, so the Logs screen is current from the start.
    await expect(windowById(page, "logs-window")).toHaveClass(/focused/);
    await expect(pressedSurfaces(page)).resolves.toEqual(["logs"]);
    const railWidth = await rail.evaluate((element) => element.getBoundingClientRect().width);
    expect(railWidth).toBe(256);
    await expect(page.locator("[data-destination=pm]")).toBeVisible();
    // More names the screen it leads to, and its edge marks it as a tab would.
    await expect(more).toHaveText("Logs");
    const edge = (tab: ReturnType<Page["locator"]>) => tab.evaluate(element => getComputedStyle(element, "::after").borderBottomWidth);
    expect(await edge(more)).toBe("2px");
    expect(await edge(entry("issues"))).toBe("0px");

    // Tasks opens without creating or focusing a window.
    await clearMessages(page);
    await openTasks(page);
    await expect.poll(() => pressedSurfaces(page)).toEqual(["issues"]);
    await expectSurfaceOnly(page);
    expect(
      (await sentMessages(page)).filter(
        (message) => message.kind === "create_window" || message.kind === "focus_window",
      ),
    ).toEqual([]);
    await expect(windowById(page, "pm-window")).toBeHidden();

    // Settings opens the Project Manager's terminal.
    await clearMessages(page);
    await openPmTerminal(page);
    await expect(page.getByRole("region", { name: "Main pane", exact: true }).locator('[data-id="pm-window"]')).toBeVisible();
    await windowById(page, "pm-window").locator(".titlebar").click();
    await expect.poll(() => pressedSurfaces(page)).toEqual([]);
    await expect(entry("pm")).toHaveCount(0);

    // Issues selects its own live host without Settings chrome.
    await clearMessages(page);
    await open("issues");
    await expect(page.getByRole("region", { name: "Main pane", exact: true }).locator('[data-id="issue-window"]')).toBeVisible();
    await expect.poll(() => pressedSurfaces(page)).toEqual(["issues"]);
    await expect(windowById(page, "issue-window").locator(".settings-root, .settings-tabs")).toHaveCount(0);
    await expect(windowById(page, "issue-window").locator(".issue-bridge-root")).toBeVisible();
    expect(await createdPresets(page)).toEqual([]);

    // Settings selects its independent configuration host.
    await clearMessages(page);
    await open("settings");
    await expect(page.getByRole("region", { name: "Main pane", exact: true }).locator('[data-id="settings-window"]')).toBeVisible();
    await expect(windowById(page, "settings-window").locator(".issue-bridge-root")).toHaveCount(0);
    expect(await createdPresets(page)).toEqual([]);

    // Every entry explains itself on hover.
    for (const surface of ["issues", "agents", "logs", "settings"]) {
      await expect(entry(surface)).toHaveAttribute("title", /\S/);
    }
    await expect(page.locator("#op-notifications-button")).toHaveAttribute("title", /\S/);
    await expect(entry("issues")).toHaveAttribute("title", /⌘3/);

    // The retired picker/list/kill-switch do not leave hidden controls behind.
    await expect(page.locator('#window-list-button, #window-list-panel, #op-rail, #add-button, #preset-modal, [data-cmd="stop-all-windows"]')).toHaveCount(0);
    for (const preset of ["index"]) {
      await clearMessages(page);
      await open(preset);
      const opened = page.locator(`.workspace-window[data-preset="${preset}"]`);
      await expect(opened).toBeVisible();
      expect(await createdPresets(page)).toEqual([preset]);
      await open(preset);
      expect(await createdPresets(page)).toEqual([preset]);
    }
    await page.screenshot({ path: testInfo.outputPath("sidebar-direct-surfaces.png") });
    await page.setViewportSize({ width: 1440, height: 400 });
    expect(await rail.evaluate(node => node.scrollHeight > node.clientHeight)).toBe(true);
    // #7879: the retired command palette leaves no entry; the last entry of
    // the navigation stays reachable by scrolling a short window.
    await expect(rail.locator("#op-palette-button")).toHaveCount(0);
    const lastEntry = page.locator('[data-destination="bug"]');
    await lastEntry.scrollIntoViewIfNeeded();
    await expect(lastEntry).toBeInViewport({ ratio: 1 });
    await open("issues");
    await page.screenshot({ path: testInfo.outputPath("sidebar-short-scroll.png") });

    // At 860px and below the navigation is a sheet that the More tab opens.
    await page.setViewportSize({ width: 800, height: 900 });
    await expect(rail).toBeHidden();
    const headerBox = await page.locator(".project-bar").boundingBox();
    const screensBox = await screens.boundingBox();
    const surfaceBox = await page.locator(".surface-area").boundingBox();
    expect(headerBox && screensBox && surfaceBox).toBeTruthy();
    expect(screensBox!.y).toBe(headerBox!.y + headerBox!.height);
    expect(surfaceBox!.y).toBe(screensBox!.y + screensBox!.height);
    expect(surfaceBox!.width).toBe(800);

    await page.setViewportSize({ width: 400, height: 900 });
    await more.click();
    for (const surface of ["logs", "index"]) {
      await entry(surface).scrollIntoViewIfNeeded();
      await expect(entry(surface)).toBeInViewport({ ratio: 1 });
    }
    await page.screenshot({ path: testInfo.outputPath("project-more-400.png") });
    await page.keyboard.press("Escape");
    await page.locator('[data-destination="tab-more"]').click();
    await expect(page.locator('[data-destination="projects"]')).toBeVisible();

    await expect(page.locator(".toast-alerts__item:visible"), "no card covers the list").toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("sidebar-400.png") });
    expect(pageErrors).toEqual([]);
    expect(consoleErrors).toEqual([]);
  });

  // SPEC #6476 T-005s5: keep Settings navigation tappable without resizing
  // other tab controls or the desktop sidebar.
  test.describe("Settings touch navigation", () => {
    test.use({ hasTouch: true });
    const settingsPanelIds = [
      "general", "pm", "work", "environment", "board", "metrics", "system", "issues", "team",
    ];
    // Issue #6476: a turned-on phone connection, so its buttons are measured too.
    // Registered after the embedded routes, which otherwise answer 404 first.
    const installPhoneConnection = (page: Page) => page.route("**/internal/mobile/panel", route => route.fulfill({ json: {
      available: true, enabled: true, page: "https://phone.example", pairing: { stage: "none" },
      devices: [{ device_id: "d1", name: "Phone", project: "p", expires_at: 1893456000, revoked: false }],
      link: { repository: "owner/gwt-mobile-link", github_problem: null, revocations_left: 0, last_failure: null },
    } }));
    test("Settings navigation tabs are 44px tap targets on a phone", async ({ page }, info) => {
      const errors = captureBrowserErrors(page);
      await installSurfaceAssets(page);
      await installPhoneConnection(page);
      await installSurfaceRailBackend(page);
      await page.goto(surfaceAppUrl);
      const settings = page.locator(".settings-root:visible");
      const tabs = settings.locator(".settings-tab-group:not([hidden]) [role='tab']");
      const ids = () => tabs.evaluateAll(nodes => nodes.map(node => node.getAttribute("data-settings-tab")));
      await chooseInNavigation(page, ".project-screens [data-surface='settings']");
      await expect(tabs).toHaveCount(2);
      expect(await ids()).toEqual(settingsPanelIds.slice(7));
      await chooseInNavigation(page, MACHINE_SETTINGS);
      await expect(tabs).toHaveCount(7);
      expect(await ids()).toEqual(settingsPanelIds.slice(0, 7));
      const heights = () => tabs.evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().height));
      const desktopHeights = settingsPanelIds.slice(0, 7).map(() => 40);
      expect(await heights()).toEqual(desktopHeights);
      await page.setViewportSize({ width: 601, height: 900 });
      expect(await heights(), "601px retains desktop tab heights").toEqual(desktopHeights);
      for (const width of [320, 390]) {
        await page.setViewportSize({ width, height: 844 });
        const sizes = await tabs.evaluateAll(nodes => nodes.map(node => {
          const rect = node.getBoundingClientRect();
          return { label: node.textContent, width: rect.width, height: rect.height };
        }));
        for (const size of sizes) {
          expect(size.width, `${size.label} width at ${width}px`).toBeGreaterThanOrEqual(44);
          expect(size.height, `${size.label} height at ${width}px`).toBeGreaterThanOrEqual(44);
        }
        expect(await settings.locator(".settings-tabs").evaluate(node => node.scrollWidth <= node.clientWidth),
          "tab labels fit the navigation width").toBe(true);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
          "the page does not scroll sideways").toBe(true);
        await tabs.filter({ hasText: "Measurement" }).tap();
        await expect(settings.locator('[data-settings-panel="metrics"]')).toBeVisible();
        await expect(tabs.filter({ hasText: "Measurement" })).toHaveAttribute("aria-selected", "true");
        await settings.getByRole("tab", { name: "Phone & system", exact: true }).tap();
        await expect(settings.locator('[data-settings-panel="system"]')).toBeVisible();
        await expect(settings.locator('[data-settings-panel="metrics"]')).toBeHidden();
        await page.screenshot({ path: info.outputPath(`settings-tabs-${width}.png`) });
      }
      expect(errors, "zero console/page errors").toEqual([]);
    });

    // SPEC #6476 T-005sf: inside the panels, checkboxes were 13-16px, selects
    // and inputs 32px and buttons 36px on a phone. A checkbox's tap target is
    // its label when it has one, otherwise the box itself. A switch is its own.
    test("Settings panel form controls are 44px tap targets on a phone", async ({ page }, info) => {
      const errors = captureBrowserErrors(page);
      await installSurfaceAssets(page);
      await installPhoneConnection(page);
      await installSurfaceRailBackend(page);
      await page.goto(surfaceAppUrl);
      await chooseInNavigation(page, ".project-screens [data-surface='settings']");
      const settings = page.locator(".settings-root:visible");
      const tabs = settings.locator(".settings-tabs [role='tab']");
      await expect(tabs).toHaveCount(settingsPanelIds.length);
      expect(await tabs.evaluateAll(nodes => nodes.map(node => node.getAttribute("data-settings-tab"))))
        .toEqual(settingsPanelIds);
      await openSettingsTab(settings, "system");
      await expect(settings.getByRole("button", { name: "Show QR code" })).toBeVisible();
      const targets = () => settings.evaluate(root => [...root.querySelectorAll(":is(button, input, select, textarea)")]
        .filter(node => !node.closest(".settings-tabs") && (node as HTMLElement).offsetParent !== null)
        .map(node => {
          const input = node as HTMLInputElement;
          const label = input.type === "checkbox" && input.getAttribute("role") !== "switch"
            ? input.closest("label") || (input.id ? root.querySelector(`label[for="${input.id}"]`) : null)
            : null;
          const target = (label || node) as HTMLElement;
          const box = target.getBoundingClientRect();
          return { name: input.getAttribute("aria-label") || target.textContent!.trim().slice(0, 30) || input.name || input.type || node.tagName,
            width: box.width, height: box.height, minHeight: getComputedStyle(target).minHeight };
        }));
      // Two panels draw their controls once gwt has answered.
      const answered = async (index: number) => {
        if (settingsPanelIds[index] === "system") await expect(settings.getByRole("button", { name: "Connect my computers", exact: true })).toBeVisible();
        if (settingsPanelIds[index] === "team") await expect(settings.getByRole("switch", { name: "Stop the questions" })).toBeVisible();
      };
      const desktop: string[] = [];
      for (let index = 0; index < settingsPanelIds.length; index++) {
        await openSettingsTab(settings, settingsPanelIds[index]);
        await answered(index);
        desktop.push(...(await targets()).map(target => `${index}:${target.name}:${target.minHeight}`));
      }
      expect(desktop.join("\n")).not.toContain(":44px");
      await page.setViewportSize({ width: 601, height: 900 });
      const at601: string[] = [];
      for (let index = 0; index < settingsPanelIds.length; index++) {
        await openSettingsTab(settings, settingsPanelIds[index]);
        await answered(index);
        at601.push(...(await targets()).map(target => `${index}:${target.name}:${target.minHeight}`));
      }
      expect(at601, "601px keeps each panel control's desktop size").toEqual(desktop);
      for (const width of [320, 390]) {
        await page.setViewportSize({ width, height: 844 });
        for (let index = 0; index < settingsPanelIds.length; index++) {
          await openSettingsTab(settings, settingsPanelIds[index]);
          await answered(index);
          const panel = (await tabs.nth(index).textContent())!.trim();
          for (const target of await targets()) {
            expect(target.width, `${panel} ${target.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
            expect(target.height, `${panel} ${target.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
          }
          expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
            `${panel} does not scroll sideways at ${width}px`).toBe(true);
          const captions = await settings.evaluate(root => [...root.querySelectorAll("label")]
            .filter(label => (label as HTMLElement).offsetParent !== null && !label.querySelector("input[type=checkbox]"))
            .map(label => getComputedStyle(label).minHeight));
          expect(captions, `${panel} caption labels keep their own height`).not.toContain("44px");
        }
        await openSettingsTab(settings, "system");
        // A long project name gives way, so the button beside it is not cut off.
        const row = (await page.locator(".app-head__row").boundingBox())!, close = (await page.locator("#close-project-button").boundingBox())!;
        expect(close.x + close.width, `Close Project is whole at ${width}px`).toBeLessThanOrEqual(row.x + row.width + 0.5);
        await page.screenshot({ path: info.outputPath(`settings-form-${width}.png`) });
      }
      const trust = settings.locator('input[type="checkbox"][id$="settings-system-codex-hooks"]');
      await settings.getByRole("tab", { name: "Tasks", exact: true }).tap();
      await expect(trust).toBeEnabled();
      const before = await trust.isChecked();
      const box = (await trust.boundingBox())!;
      await trust.tap({ position: { x: box.width - 4, y: box.height - 4 } });
      await expect(trust).toBeChecked({ checked: !before });
      expect(errors, "zero console/page errors").toEqual([]);
    });
  });

  // tools-and-accounts FR-054.
  test("Custom Agents and Agent Backends are under the tools, with 44px tap targets on a phone", async ({ page }, info) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await chooseInNavigation(page, '[data-destination="environments"]');
    const screen = page.locator(".exec-env:visible");
    const open = async (title: string) => {
      await screen.locator('[data-tool-section="tools"]').click();
      await screen.getByRole("button", { name: `Open ${title}`, exact: true }).click();
      await expect(screen.getByRole("heading", { level: 1, name: title, exact: true })).toBeVisible();
    };
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      for (const title of ["Agent Backends", "Custom Agents"]) {
        await open(title);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
          `${title} does not scroll sideways at ${width}px`).toBe(true);
      }
      await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "custom_agent_list", agents: [{
        id: "fixture-cli", display_name: "Fixture CLI", command: "fixture-command", default_args: [],
        mode_args: { normal: [], continue: [], resume: [] }, skip_permissions_args: [], env: { FIXTURE: "value" } }] }));
      const edit = screen.getByLabel("Edit agent environment", { exact: true });
      await edit.click();
      await expect(screen.getByLabel("Environment value", { exact: true })).toBeVisible();
      if (width < 600) for (const box of await screen.locator(".agent-tools :is(button, input)").evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().toJSON()))) {
        expect(Math.min(box.width, box.height), `tap target at ${width}px`).toBeGreaterThanOrEqual(44);
      }
      await page.screenshot({ path: info.outputPath(`custom-agents-${width}.png`) });
      await edit.click();
    }
    // A link of an earlier version still leads there.
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "agent-backends" } })));
    await expect(screen.getByRole("heading", { level: 1, name: "Agent Backends", exact: true })).toBeVisible();
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // Issue #5016 AC-14: the transport drops live Logs appends under queue
  // pressure and then sends one log_stream_gap. The open Logs surface re-reads
  // its slice and converges on the recovered snapshot.
  test("Logs re-reads its slice after a transport gap notice", async ({ page }, info) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    await chooseInNavigation(page, ".project-screens [data-surface='logs']");
    const logs = page.locator(".logs-root:visible");
    await expect(logs.locator(".logs-search-input")).toBeVisible({ timeout: 10_000 });
    const windowId = await page.locator(".workspace-window[data-preset='logs']").getAttribute("data-id");
    const loadLogs = async () => (await sentMessages(page))
      .filter(message => message.kind === "load_logs" && (message as { id?: string }).id === windowId).length;
    const emit = (event: unknown) => page.evaluate(event => (window as any).__surfaceRailSocket().emit(event), event);
    await emit({ kind: "log_entries", id: windowId, entries: [] });
    await logs.locator('[data-log-scope="global"]').click();
    await emit({ kind: "log_entries", id: windowId, entries: [] });
    await emit({ kind: "log_entry_appended", entry:
      { id: "lgap-live", severity: "info", source: "gwt::test", message: "Live before the gap", timestamp: "2026-12-20T00:00:00Z", fields: {} } });
    await expect(logs.locator(".logs-entry")).toHaveCount(1);
    const before = await loadLogs();

    await emit({ kind: "log_stream_gap" });
    await expect.poll(loadLogs, { message: "the gap re-requests this Logs slice" }).toBe(before + 1);
    await emit({ kind: "log_entries", id: windowId, entries: [
      { id: "lgap-1", severity: "warn", source: "gwt::test", message: "Dropped in transit", timestamp: "2026-12-20T00:00:01Z", fields: {} },
      { id: "lgap-2", severity: "info", source: "gwt::test", message: "Recovered tail", timestamp: "2026-12-20T00:00:02Z", fields: { kind: "git" } },
    ] });
    await expect(logs.locator(".logs-entry")).toHaveCount(2);
    await expect(logs).toContainText("Dropped in transit");
    await expect(logs).not.toContainText("Live before the gap");
    await expect(logs.locator(".logs-status")).toHaveText("2 visible / 2 total");
    await expect(logs.locator('[data-log-scope="global"]')).toHaveAttribute("aria-pressed", "true");
    await page.screenshot({ path: info.outputPath("logs-stream-gap.png") });
    const processFilter = logs.locator(".logs-process-kind-select");
    await processFilter.selectOption("git");
    await expect(logs.locator(".logs-entry")).toHaveText(/Recovered tail/);
    const search = logs.locator(".logs-search-input");
    await search.fill("dropped");
    await expect(logs.locator(".logs-status")).toHaveText("0 visible / 2 total");
    await expect(search).toBeFocused();
    await processFilter.selectOption("");
    await expect(logs.locator(".logs-entry")).toHaveText(/Dropped in transit/);
    await logs.getByRole("button", { name: "Refresh logs" }).click();
    await expect.poll(loadLogs).toBe(before + 2);
    await expect(logs.locator(".logs-status")).toHaveText("Loading logs...");
    await expect(search).toHaveValue("dropped");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // SPEC #6476 T-005lg (AC-1): on a phone the Logs refresh was 24px and the
  // filters 32px tall, and the two-column timeline squeezed the detail pane.
  test.describe("Logs touch targets", () => {
    test.use({ hasTouch: true });
    test("Logs controls and entries are 44px tap targets on a phone", async ({ page }, info) => {
      const errors = captureBrowserErrors(page);
      await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
      await chooseInNavigation(page, ".project-screens [data-surface='logs']");
      const logs = page.locator(".logs-root:visible");
      await expect(logs.locator(".logs-search-input")).toBeVisible({ timeout: 10_000 });
      const windowId = await page.locator(".workspace-window[data-preset='logs']").getAttribute("data-id");
      // Answer the initial project request, then load global entries: they carry
      // no project scope, so the fixture needs no project tab.
      const emitLogs = (entries: unknown[]) => page.evaluate(({ id, entries }) =>
        (window as any).__surfaceRailSocket().emit({ kind: "log_entries", id, entries }), { id: windowId, entries });
      await emitLogs([]);
      await expect(logs.locator(".logs-status")).toHaveText("0 visible / 0 total");
      await logs.locator('[data-log-scope="global"]').click();
      await emitLogs([
        { id: "t005lg-1", severity: "error", source: "gwt::launch", message: "Launch timed out", timestamp: "2026-11-14T00:00:00Z", detail: "after 30s", fields: {} },
        { id: "t005lg-2", severity: "info", source: "gwt::scan", message: "Scan finished", timestamp: "2026-11-14T00:01:00Z", fields: { count: 3 } },
      ]);
      await expect(logs.locator(".logs-entry")).toHaveCount(2);
      // A live warning shows the unread-alerts button, which must be tappable too.
      await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "log_entry_appended", entry:
        { id: "t005lg-3", severity: "warn", source: "gwt::pm", message: "Slot released", timestamp: "2026-11-14T00:02:00Z", fields: {} } }));
      await expect(logs.locator(".logs-unread-button")).toHaveText(/^Next unread: 1 (error|warning)$/);
      const controls = ".logs-root:visible :is(.logs-filter-bar :is(button, select, input), .logs-entry-main, .logs-copy-button):visible";
      const sizes = () => page.locator(controls).evaluateAll(nodes => nodes.map(node => {
        const box = node.getBoundingClientRect();
        return { name: node.getAttribute("aria-label") || node.className, left: box.left, right: box.right, width: box.width, height: box.height };
      }));
      const minHeights = () => page.locator(controls).evaluateAll(nodes => nodes.map(node => getComputedStyle(node).minHeight));
      expect((await sizes()).some(control => control.height < 44), "the fixture has desktop-sized controls").toBe(true);
      const desktop = await minHeights();
      expect(desktop).not.toContain("44px");
      await page.setViewportSize({ width: 601, height: 900 });
      await expect.poll(minHeights, { message: "601px keeps the desktop control sizes" }).toEqual(desktop);
      for (const [width, height] of [[320, 568], [390, 844]]) {
        await page.setViewportSize({ width, height });
        // logs-window FR-027: a phone opens the controls that are used less with one tap.
        if (await logs.locator(".logs-more-toggle").getAttribute("aria-expanded") === "false") await logs.locator(".logs-more-toggle").tap();
        const viewport = await page.evaluate(() => document.documentElement.clientWidth);
        const measured = await sizes();
        expect(measured.map(control => control.name)).toEqual(expect.arrayContaining(["Refresh logs", "text-button logs-unread-button", "Process", "Filter by text", "logs-entry-main"]));
        for (const control of measured) {
          expect(control.height, `${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
          expect(control.width, `${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
          // The level buttons scroll sideways in their own row.
          if (control.name === "") continue;
          expect(control.left, `${control.name} is on screen at ${width}px`).toBeGreaterThanOrEqual(0);
          expect(control.right, `${control.name} is on screen at ${width}px`).toBeLessThanOrEqual(viewport);
        }
        expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth),
          "the page itself must not scroll sideways").toBeLessThanOrEqual(0);
        expect(await logs.locator(".logs-process-kind-select").evaluate(node => node.scrollWidth - node.clientWidth),
          `the process name is whole at ${width}px`).toBeLessThanOrEqual(0);
        expect((await logs.locator(".logs-search-input").boundingBox())!.width,
          `the search has its own row at ${width}px`).toBeGreaterThanOrEqual(width - 48);
        const scan = logs.locator(".logs-entry", { hasText: "Scan finished" });
        await scan.locator(".logs-entry-main").tap();
        await expect(scan.locator(".logs-entry-more")).toContainText('"count": 3');
        const detail = (await scan.locator(".logs-entry-more").boundingBox())!;
        expect(detail.width, `the detail uses the window width at ${width}px`).toBeGreaterThanOrEqual(width / 2);
        await scan.locator(".logs-entry-main").tap();
        await expect(scan.locator(".logs-entry-more")).toHaveCount(0);
        await logs.locator('[data-log-level="error"]').tap();
        await expect(logs.locator(".logs-entry")).toHaveCount(1);
        await expect(logs.locator(".logs-unread-button")).toBeVisible();
        await logs.locator('[data-log-level="debug"]').tap();
        await expect(logs.getByText("Records are deleted after 30 days.")).toBeInViewport();
        await page.screenshot({ path: info.outputPath(`logs-controls-${width}.png`) });
      }
      await logs.locator(".logs-unread-button").tap();
      expect(errors, "jump to the unread alert").toEqual([]);
      await expect(logs.locator(".logs-entry.selected")).toContainText("Slot released");
      await expect(logs.locator(".logs-unread-button")).toBeHidden();
      expect(errors, "zero console/page errors").toEqual([]);
    });
  });
});

function windowById(page: Page, id: string) {
  return page.locator(`.workspace-window[data-id='${id}']`);
}

function captureBrowserErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(String(error)));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  return errors;
}

async function expectSurfaceOnly(page: Page): Promise<void> {
  await expect(page.locator("#canvas, #canvas-world-grid, #canvas-stage, #fleet-minimap, .resize-handle, [data-action='ungroup']")).toHaveCount(0);
  await expect(page.locator("#split-surfaces")).toBeVisible();
}

async function pressedSurfaces(page: Page): Promise<string[]> {
  return page.evaluate(() =>
    Array.from(document.querySelectorAll(".project-screens [data-surface][aria-current='page']")).map(
      (element) => (element as HTMLElement).dataset.surface ?? "",
    ),
  );
}

async function sentMessages(page: Page): Promise<SentMessage[]> {
  return page.evaluate(() => [...(((window as any).__surfaceRailSent ?? []) as SentMessage[])]);
}

async function createdPresets(page: Page): Promise<string[]> {
  return (await sentMessages(page))
    .filter((message) => message.kind === "create_window")
    .map((message) => message.preset ?? "");
}

async function clearMessages(page: Page): Promise<void> {
  await page.evaluate(async () => {
    await new Promise<void>((resolve) =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
    );
    (window as any).__surfaceRailSent.length = 0;
  });
}

async function installSurfaceRailBackend(page: Page, groupedSettings = false, ownership = false, focusedId = "logs-window", deferWindows = false, agentOne = "running"): Promise<void> {
  await page.addInitScript(({ groupedSettings, ownership, focusedId, deferWindows, agentOne }) => {
    (window as any).__gwtPlaywrightTestBridge = true;
    const surfaceWindow = (id: string, overrides: Record<string, unknown>) => ({
      id,
      title: id,
      preset: "agent",
      geometry: { x: 120, y: 100, width: 560, height: 340 },
      geometry_revision: 0,
      z_index: 1,
      status: "idle",
      minimized: false,
      maximized: false,
      pre_maximize_geometry: null,
      persist: true,
      purpose_title: null,
      dynamic_title: null,
      dynamic_title_detail: null,
      agent_id: null,
      session_id: null as string | null,
      agent_color: null,
      tab_group_id: null,
      tab_group_active: false,
      placement: { kind: "canvas" },
      ...overrides,
    });

    // Persisted canvas locations deliberately sit outside the viewport. The
    // fixed surface layout must ignore them, including inactive legacy groups.
    const windows = [
      surfaceWindow("pm-window", {
        title: "Project Manager",
        preset: "claude",
        is_pm: true,
        linked_issue_number: 4777,
        minimized: true,
        tab_group_id: "retired-pm-group",
        tab_group_active: false,
        status: "running",
        agent_id: "pm-window",
        session_id: "session-pm",
        agent_color: "yellow",
        geometry: { x: -3200, y: 80, width: 560, height: 340 },
        z_index: 2,
      }),
      surfaceWindow("issue-window", {
        title: "Issues",
        preset: "issue",
        geometry: { x: 80, y: 80, width: 640, height: 420 },
        z_index: 10,
      }),
      surfaceWindow("settings-window", {
        title: "Settings",
        preset: "settings",
        geometry: { x: 80, y: 80, width: 640, height: 420 },
        z_index: 9,
      }),
      surfaceWindow("logs-window", {
        title: "Logs",
        preset: "logs",
        geometry: { x: 760, y: 80, width: 520, height: 420 },
        z_index: 20,
      }),
      surfaceWindow("agent-one", {
        status: agentOne,
        agent_id: "agent-one",
        agent_name: "Aster",
        session_id: "session-one",
        agent_color: "cyan",
        geometry: { x: 2400, y: 1400, width: 560, height: 340 },
        z_index: 5,
      }),
      surfaceWindow("agent-two", {
        status: "waiting",
        agent_id: "agent-two",
        agent_name: "Birch",
        session_id: "session-two",
        agent_color: "green",
        geometry: { x: 3000, y: 1400, width: 560, height: 340 },
        z_index: 6,
      }),
    ];
    if (groupedSettings) {
      Object.assign(windows.find((data) => data.id === "logs-window")!, { tab_group_id: "group", tab_group_active: true });
      Object.assign(windows.find((data) => data.id === "settings-window")!, { id: "settings-grouped", tab_group_id: "group", tab_group_active: false });
    }
    if (focusedId === "shell-window") {
      windows.push(surfaceWindow(focusedId, { preset: "shell", status: "running", minimized: true,
        tab_group_id: "retired-group", tab_group_active: false }));
    }
    if (focusedId === "stopped-agents") {
      // What stopped without a task, and the windows of two earlier PMs.
      for (let n = 1; n <= 12; n += 1) {
        windows.push(surfaceWindow(`stopped-${n}`, { title: "", preset: "claude", agent_id: "claude", session_id: `session-stopped-${n}`,
          status: "stopped", runtime_started_at_ms: new Date(2026, 11, 30, 14, n).getTime() }));
      }
      for (const n of [1, 2]) windows.push(surfaceWindow(`old-pm-${n}`, { title: "pm/resident", preset: "claude", agent_id: "claude", status: "stopped" }));
    }
    if (focusedId === "legacy-issues-window") {
      windows.push(surfaceWindow(focusedId, { preset: "issue", title: "Issues" }));
    }
    const focused = windows.find(data => data.id === focusedId);
    if (focused) focused.z_index = 100;
    if (focusedId === "issue-window") {
      // An inline agent can have a newer persisted z-index without becoming
      // the project landing surface. Restore its owning Issues view.
      for (const data of windows.filter(data => ["agent-one", "agent-two"].includes(data.id))) {
        Object.assign(data, { z_index: 200, placement: { kind: "issue_preview", issue_window_id: "issue-window", issue_number: 5595 } });
      }
    }

    if (ownership) {
      windows.push(surfaceWindow("naming-window", { title: "Naming…", status: "running", session_id: "session-naming" }));
      windows.push(surfaceWindow("start-work-shell", { preset: "shell", status: "running", surface_owner: "agents", persist: false }));
      for (const data of windows) data.geometry = { x: 80, y: 80, width: 560, height: 340 };
      const saved = sessionStorage.getItem("surface-ownership-windows");
      if (saved) windows.splice(0, windows.length, ...JSON.parse(saved));
    }
    let liveAgents = [
      { window_id: "pm-window", session_id: "session-pm", runtime_incarnation: 1, is_pm: true, issue_number: null },
      { window_id: "agent-one", session_id: "session-one", runtime_incarnation: 1, is_pm: false, issue_number: null },
      { window_id: "agent-two", session_id: "session-two", runtime_incarnation: 1, is_pm: false, issue_number: null },
      ...(ownership ? [{ window_id: "naming-window", session_id: "session-naming", runtime_incarnation: 1, is_pm: false, issue_number: null }] : []),
    ];
    const activity = () => ({ kind: "active_work_projection", projection: { id: "surface-fixture-local-live", active_works: [], local_agent_activity: {
      project_key: location.pathname.split("/").filter(Boolean).at(-1), host_id: "surface-fixture", observed_at: new Date().toISOString(), agents: liveAgents,
    } } });
    let zCounter = 100;
    let socket: FixtureWebSocket | null = null;
    let activeTabId = "tab-1";

    const workspaceState = () => ({
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [
          {
            id: "tab-1",
            title: "Surface Rail Fixture",
            project_key: location.pathname.split("/").filter(Boolean).at(-1),
            project_root: "/fixture",
            kind: "git",
            workspace: {
              viewport: { x: 0, y: 0, zoom: 1 },
              windows: deferWindows ? [] : windows.map((windowData) => ({ ...windowData })),
            },
          },
          {
            id: "tab-2",
            title: "Second project",
            project_key: "fedcba9876543210",
            project_root: "/second-fixture",
            kind: "git",
            workspace: {
              viewport: { x: -5000, y: 3000, zoom: 0.4 },
              windows: [surfaceWindow("second-logs", {
                preset: "logs", geometry: { x: -5000, y: 3000, width: 520, height: 420 },
              })],
            },
          },
        ],
        active_tab_id: activeTabId,
        recent_projects: [],
      },
    });

    (window as any).__surfaceRailSent = [];

    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      url: string;
      readyState = FixtureWebSocket.CONNECTING;

      constructor(url: string) {
        super();
        this.url = url;
        socket = this;
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
          this.emit(workspaceState());
          this.emit(activity());
        }, 0);
      }

      send(raw: string): void {
        let message: SentMessage;
        try {
          message = JSON.parse(raw) as SentMessage;
        } catch {
          return;
        }
        (window as any).__surfaceRailSent.push(message);
        // The project's decision queue, once a test has put one there.
        const queue = (window as any).__needsYouQueue;
        if (message.kind === "load_home_conversation" && queue) {
          this.emit({ kind: "home_conversation", request_id: message.request_id, pm: null, projects: [{
            project_key: message.project_key, title: "Surface Rail Fixture", pm_available: true, waiting_count: queue.decisions.length, ...queue }] });
        }
        if (message.kind === "focus_window") {
          const target = windows.find((windowData) => windowData.id === message.id);
          if (target) {
            zCounter += 1;
            target.z_index = zCounter;
            // Read when it is delivered: a test may change a window before that.
            this.emit(workspaceState);
          }
        }
        if (message.kind === "create_window" && message.preset) {
          zCounter += 1;
          const id = `${message.preset}-new`;
          windows.push(surfaceWindow(windows.some(data => data.id === id) ? `${id}-${zCounter}` : id, { preset: message.preset, surface_owner: message.surface_owner, z_index: zCounter }));
          this.emit(workspaceState());
        }
        // Their controls are drawn from gwt's answer.
        const asked = message as any;
        if (asked.kind === "team") this.emit({ kind: "team", request_id: asked.request_id, repository: "octo/app", visibility: "PRIVATE",
          // The mark beside the project's name has a test of its own.
          board_shared: asked.action !== "sharing" || Boolean((window as any).__projectShared), share_progress: false, questions_stopped: false, reply_limit: 6, questions: [] });
        if (asked.kind === "own_machines") this.emit({ kind: "own_machines", request_id: asked.request_id, address: null,
          this_computer: "desk", computers: [], unreadable: [], waiting: 0, last_success: null, last_error: null });
        if (message.kind === "close_window") {
          const index = windows.findIndex(data => data.id === message.id);
          if (index >= 0) windows.splice(index, 1);
          this.emit(workspaceState());
        }
        if (ownership) sessionStorage.setItem("surface-ownership-windows", JSON.stringify(windows.filter(windowData => windowData.persist !== false)));

      }

      close(): void {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload: unknown): void {
        setTimeout(() => {
          this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(typeof payload === "function" ? payload() : payload) }));
        }, 0);
      }
    }

    Object.defineProperty(window, "WebSocket", {
      configurable: true,
      value: FixtureWebSocket,
    });
    (window as any).__surfaceRailSocket = () => socket;
    (window as any).__releaseSurfaceWindows = () => {
      deferWindows = false;
      socket?.emit(workspaceState());
    };
    (window as any).__switchSurfaceProject = (id: string) => {
      activeTabId = id;
      socket?.emit(workspaceState());
    };
    (window as any).__removeSurfaceAgent = (id: string, update?: Record<string, unknown>) => {
      const index = windows.findIndex(data => data.id === id);
      if (index >= 0) windows.splice(index, 1);
      liveAgents = liveAgents.filter(agent => agent.window_id !== id);
      socket?.emit(activity());
      const changed = update && windows.find(data => data.id === update.id);
      if (changed) Object.assign(changed, update);
      socket?.emit(workspaceState());
    };
    (window as any).__updateSurfaceAgent = (id: string, updates: Record<string, unknown>, immediate = false) => {
      const data = windows.find(data => data.id === id);
      if (data) Object.assign(data, updates);
      if (immediate) window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: workspaceState() }));
      else socket?.emit(workspaceState());
    };
  }, { groupedSettings, ownership, focusedId, deferWindows, agentOne });
}

test("#8715 the shared header does not present a partial queue total as zero", async ({ page }) => {
  await installSurfaceAssets(page);
  await installSurfaceRailBackend(page);
  await page.goto(surfaceAppUrl);
  const pm = page.locator('[data-destination="pm"]');
  await expect(pm).toBeVisible();
  const counts = (id: number, other: number | null) => page.evaluate(({ id, other }) => {
    (window as any).__surfaceRailSocket().emit({ kind: "decision_counts", request_id: id, projects: [
      { project_key: location.pathname.split("/").filter(Boolean).at(-1), waiting_count: 0 },
      { project_key: "fedcba9876543210", waiting_count: other },
    ] });
  }, { id, other });
  await counts(1, 1);
  await expect(pm).toHaveAttribute("aria-label", /1 needs you$/);
  await counts(2, null);
  await expect(pm).toHaveAttribute("aria-label", /decision count unavailable$/);
  await counts(3, 0);
  await expect(pm).toHaveAttribute("aria-label", /nothing needs you$/);
});

// gui-full-refresh FR-009, AC-026 and AC-027.
test("the bar at the foot and the browser tab count what the navigation counts, and a phone marks one tab", async ({ page }, info) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installSurfaceAssets(page);
  await installSurfaceRailBackend(page);
  await page.goto(surfaceAppUrl);
  await expect(page.locator('[data-destination="pm"]')).toBeVisible();
  const send = (kinds: Array<Record<string, unknown>>) => page.evaluate(events => {
    const key = location.pathname.split("/").filter(Boolean).at(-1);
    for (const event of events) (window as any).__surfaceRailSocket().emit(JSON.parse(JSON.stringify(event).replaceAll("$key", key!)));
  }, kinds);
  const task = (id: string, state: string, issue_number: number) => ({ id, project_key: "$key", title: `Task ${issue_number}`, state, issue_number, started_at_ms: issue_number });
  // One agent works, two wait for their limit, and the person stopped one.
  await send([
    { kind: "project_agent_aggregate", aggregate: { running_count: 1, block_count: 3, waiting_count: 2, idle_count: 0, error_count: 0, unread: false, revision: 90 } },
    { kind: "decision_counts", request_id: 90, projects: [{ project_key: "$key", waiting_count: 0 }] },
    { kind: "side_list", full: true, projects: [{ project_key: "$key", title: "gwt", project_root: "/fixture", running: 1, pm: "limit" }],
      tasks: [task("run", "running", 41), task("limit-a", "paused", 42), task("limit-b", "paused", 43), task("halt", "stopped", 44)] },
  ]);
  const count = (state: string) => page.locator(`#op-strip-${state}`);
  await expect(count("running")).toHaveText("1");
  await expect(count("waiting")).toHaveText("0");
  await expect(page).toHaveTitle(/1 running · 0 need you/);
  await page.screenshot({ path: info.outputPath("foot-limit-1440.png") });
  // A question is asked: every place says one.
  await send([{ kind: "decision_counts", request_id: 91, projects: [{ project_key: "$key", waiting_count: 1 }] }]);
  await expect(count("waiting")).toHaveText("1");
  await expect(page).toHaveTitle(/1 running · 1 needs you/);
  await page.screenshot({ path: info.outputPath("foot-question-1440.png") });

  await page.setViewportSize({ width: 390, height: 844 });
  const marked = page.locator('.app-tabs [aria-current="page"], .app-tabs [aria-expanded="true"]');
  for (const tab of ["tab-tasks", "tab-more"]) {
    await page.locator(`[data-destination="${tab}"]`).click();
    await expect(marked).toHaveCount(1);
    await expect(marked).toHaveAttribute("data-destination", tab);
    await page.screenshot({ path: info.outputPath(`foot-${tab}-390.png`) });
    await page.keyboard.press("Escape");
  }
});
