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
import { openWorks } from "./_helpers/works-entry";
import { chooseInNavigation } from "./_helpers/navigation";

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

  test("Issue #8708 keeps project navigation local after visiting the shared ledger", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await expect(windowById(page, "board-window")).toBeVisible();
    const rail = page.locator(".project-screens");
    await expect(rail.locator("[data-surface]")).toHaveText(["PM", /^Needs you/, "Tasks", "Monitor", "Agent history", "Board", "Specs", "Search", "Branches", "Logs", "Env vars", "Settings"]);
    await chooseInNavigation(page, '[data-destination="agents"]');
    await expect(page.locator('.agents-surface[data-view="ledger"]')).toBeVisible();
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    await expect(page.locator('.agents-surface[data-view="project"]')).toBeVisible();
    await expect(rail.locator('[data-surface="agents"]')).toHaveAttribute("aria-current", "page");
    await chooseInNavigation(page, '[data-destination="environments"]');
    await expect(rail.locator('[aria-current="page"]')).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test.afterEach(async ({ page }) => {
    await expect(page.locator(".render-degradation-banner")).toHaveCount(0);
  });

  for (const [surface, focusedId] of [["settings", "settings-grouped"], ["board", "board-window"], ["issues", "legacy-issues-window"]] as const) {
    test(`restoring ${surface} ignores legacy canvas geometry and grouping`, async ({ page }, testInfo) => {
      const errors = captureBrowserErrors(page);
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page, true, false, focusedId);
      await page.goto(surfaceAppUrl);
      const main = page.getByRole("region", { name: "Main pane", exact: true });
      // Restored Settings stays configuration-only, independent of Issues.
      const visibleSurface = surface;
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
      await expect(main).toHaveAttribute("data-surface", "board");
      await expect(main.locator('[data-id="second-board"]')).toBeVisible();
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
    await installSurfaceRailBackend(page, false, false, "board-window", true);
    await page.goto(surfaceAppUrl);
    await expect(page).toHaveTitle(/Surface Rail Fixture/);
    await expect(page.locator('.workspace-window[data-id="board-window"]')).toHaveCount(0);
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main).toHaveAttribute("data-surface", "agents");
    await page.evaluate(() => (window as any).__releaseSurfaceWindows());
    await expect(page.locator('.workspace-window[data-id="board-window"]')).toBeAttached();
    await expect(main).toHaveAttribute("data-surface", "agents");
    await expect(page.locator('.project-screens [data-surface="agents"]')).toHaveAttribute("aria-current", "page");
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    expect(errors).toEqual([]);
  });

  // Issue #8516: the status strip stays on one line without overflowing at
  // 1278px and narrower; a long Auto-run value keeps its full text in title.
  test("status strip does not overflow at 1278px and narrower widths", async ({ page }, testInfo) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    await expect(windowById(page, "board-window")).toBeVisible({ timeout: 10_000 });
    const strip = page.locator("#op-status-strip");
    await page.locator("#op-strip-issue-monitor-value").evaluate(node => { node.textContent = "Idle · 128 queued · 12 of 16 active"; });
    await page.locator("#op-strip-needs-human").evaluate(node => {
      node.removeAttribute("hidden");
      node.textContent = "Needs attention: 2";
    });
    await page.locator("#op-strip-runtime-health-value").evaluate(node => {
      node.textContent = "High · CPU 100% · Memory 5.0 GiB";
    });
    await expect(strip.locator(".op-status-strip__cell--running")).not.toHaveCSS("border-radius", "0px");
    const counts = strip.locator("#op-strip-running, #op-strip-waiting, #op-strip-error");
    await counts.evaluateAll(nodes => nodes.forEach(node => { node.textContent = "12"; }));
    for (const width of [1278, 1024, 900, 899, 800, 720, 640, 480, 375, 320]) {
      await page.setViewportSize({ width, height: 900 });
      const box = await strip.evaluate(node => ({ scroll: node.scrollWidth, client: node.clientWidth, height: node.getBoundingClientRect().height,
        line: parseFloat(getComputedStyle(node).fontSize) * 3 }));
      const overflowing = await strip.locator(".op-status-strip__cell:visible").evaluateAll(cells =>
        cells.filter(cell => cell.scrollWidth > cell.clientWidth).map(cell => cell.className));
      expect(overflowing, `card contents fit at ${width}px`).toEqual([]);
      expect(await counts.evaluateAll(nodes => nodes.every(node =>
        node.clientWidth > 0 && node.scrollWidth <= node.clientWidth)), `counts fit at ${width}px`).toBe(true);
      expect(box.scroll, `strip fits at ${width}px`).toBeLessThanOrEqual(box.client);
      expect(box.height, `strip stays on one line at ${width}px`).toBeLessThan(box.line * 2);
      await expect(page.locator("#op-strip-idle")).toBeHidden();
    }
    await expect(page.locator("#op-strip-issue-monitor")).toHaveAttribute("title", /starts agents on queued Issues automatically/);
    await expect(page.locator(".op-status-strip__cell--error .op-status-strip__label")).toHaveText("Agent errors");
    await page.setViewportSize({ width: 1278, height: 900 });
    const load = page.locator("#op-strip-runtime-health-value");
    expect(await load.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    // Dismiss transient notices before capturing the Load and Auto-run cards.
    await page.locator(".toast-alerts__dismiss").evaluateAll(buttons => buttons.forEach(button => (button as HTMLElement).click()));
    await expect(page.locator(".toast-alerts__item")).toHaveCount(0);
    await strip.screenshot({ path: testInfo.outputPath("status-strip-1278.png") });
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    expect(errors).toEqual([]);
  });

  test("Monitor's shell button returns to the shell that is running", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, true, false, "shell-window");
    await page.goto(surfaceAppUrl);
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main.locator('[data-id="shell-window"]')).toBeVisible();
    await openWorks(page);
    await expect(windowById(page, "shell-window")).toBeHidden();
    await clearMessages(page);
    await main.getByRole("button", { name: "Open a shell", exact: true }).click();
    await expect(main.locator('[data-id="shell-window"]')).toBeVisible();
    expect((await sentMessages(page)).filter(message => message.kind === "create_window")).toEqual([]);
    expect(errors).toEqual([]);
  });

  for (const id of ["pm-window", "shell-window"]) {
    test(`fixed ${id} has no destructive canvas chrome after restoration`, async ({ page }, testInfo) => {
      const errors = captureBrowserErrors(page);
      await installSurfaceAssets(page);
      await installSurfaceRailBackend(page, true, false, id);
      await page.goto(surfaceAppUrl);
      const surface = page.getByRole("region", { name: "Main pane", exact: true });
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
        await expect(header.locator(':scope > [data-action="pm-agents"]:nth-child(2)')).toBeVisible();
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
    await expect(main).toHaveAttribute("data-surface", "board");
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "system" } })));
    await expect(main).toHaveAttribute("data-surface", "settings");
    await expect(main.getByRole("tab", { name: "System", exact: true })).toHaveAttribute("aria-selected", "true");
    await expectSurfaceOnly(page);
    // Runtime attention uses the real frameWindow entry point.
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "terminal_status", id: "agent-one", status: "waiting" }));
    const notice = page.locator(".toast-alerts__item").filter({ hasText: "Aster is waiting for your input." });
    await expect(notice).toBeVisible();
    await expect(notice).not.toContainText("agent-one");
    await notice.click();
    await expect(main).toHaveAttribute("data-surface", "works");
    await expect(main.locator('.works-full .works-terminal[data-window-id="agent-one"] .xterm')).toBeVisible();
    await expectSurfaceOnly(page);
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } })));
    await expect(main).toHaveAttribute("data-surface", "settings");
    await expect(main.locator(".issue-bridge-root")).toHaveCount(0);
    await expectSurfaceOnly(page);
    await page.screenshot({ path: testInfo.outputPath("fixed-layout-entry-points.png") });
    expect(errors).toEqual([]);
  });

  test("Board origin Agent links reveal live and resumed agents in the rail layout", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page);
    await page.goto(surfaceAppUrl);
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main).toHaveAttribute("data-surface", "board");
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({
      kind: "board_entries", id: "board-window", has_more_before: false,
      entries: ["session-one", "session-resumed"].map((session, index) => ({
        id: session, author_kind: "agent", author: "Codex", body: `Agent update ${index}`,
        // SPEC #5016 AC-019: the host sends the body as a typed Markdown tree.
        body_tree: [{ type: "paragraph", children: [
          { type: "text", text: "Agent " },
          { type: "strong", children: [{ type: "text", text: "update" }] },
          { type: "text", text: " <b>raw</b> " },
          { type: "code", text: `${index}` },
        ] }],
        origin_agent_id: "codex", origin_session_id: session,
        created_at: `2026-10-16T00:00:0${index}Z`,
      })),
    }));
    const firstBody = main.locator('[data-board-entry-id="session-one"] .board-message-body');
    await expect(firstBody.locator("strong")).toHaveText("update");
    await expect(firstBody.locator("code")).toHaveText("0");
    await expect(firstBody.locator("b")).toHaveCount(0);
    await expect(firstBody).toContainText("<b>raw</b>");
    await main.locator('[data-board-entry-id="session-one"] .board-origin-button').click();
    await expect(main).toHaveAttribute("data-surface", "works");
    await expect(main.locator('.works-full .works-terminal[data-window-id="agent-one"] .xterm')).toBeVisible();
    await expect(main.locator(".works-full-name")).toHaveText("Aster");
    await chooseInNavigation(page, '.project-screens [data-surface="board"]');
    await main.locator('[data-board-entry-id="session-resumed"] .board-origin-button').click();
    await expect(main).toHaveAttribute("data-surface", "works");
    const resumed = main.locator('.work-row[data-window-id="agent-resumed"]');
    await expect(resumed.locator(".terminal-text-preview")).toBeVisible();
    await resumed.locator(".work-open").click();
    await expect(main.locator(".works-full")).toBeVisible();
    await expect(main.locator('.works-full .works-terminal[data-window-id="agent-resumed"] .xterm')).toBeVisible();
    expect((await sentMessages(page)).filter(message => message.kind === "open_board_origin_agent")
      .map(message => message.origin_session_id)).toEqual(["session-one", "session-resumed"]);
    await expectSurfaceOnly(page);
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
          card("list", { question: "Where should the task list stand?", option_effects: ["The list stays on the left.", "The list moves into its own tab."] }),
          card("undo", { issue: null, kind: "pm_decision", target: "pm-operation:scheduler.config", question: "Keep or undo the PM's `scheduler.config` changes?",
            materials: "Most tasks at once: 6 → 5", options: ["Keep — ratify what the PM did", "Undo — the PM rolls the change back"], recommendation: "Keep — ratify what the PM did" }),
        ],
        answered: [{ id: "old", issue: 7, question: "Which storage should the queue use?", answer: { text: "1. Keep JSON", by: "user", answered_at: at(90) } }],
        withdrawn: [card("gone", { question: "Merge the first screen as it is?", withdrawal: { gone: "pr_merged", subject: "PR #9", reason: "It was merged before you answered.", withdrawn_at: at(240) } })],
      };
      await page.addInitScript(queue => { (window as any).__needsYouQueue = queue; }, queue);
      await page.goto(surfaceAppUrl);
      await chooseInNavigation(page, '[data-destination="needs"]');
      const needs = page.locator(".needs-you");
      await expect(needs.locator(".need-card")).toHaveCount(2);
      await expect(needs.locator('[data-needs="changed"]')).toContainText("Most tasks at once: 6 → 5");
      await expect(needs.locator('[data-needs="answered"]')).toContainText("Answer: Keep JSON");
      const back = needs.locator('[data-need-taken-back="gone"]');
      await back.getByRole("button").first().click();
      await expect(back).toContainText("PR #9 was merged");
      expect(await needs.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`needs-you-${width}.png`) });
      await back.scrollIntoViewIfNeeded();
      await page.screenshot({ path: testInfo.outputPath(`needs-you-end-${width}.png`) });
      await needs.getByRole("button", { name: "Undo", exact: true }).click();
      await expect.poll(async () => (await sentMessages(page)).filter(message => message.kind === "home_answer_decision").map(message => message.answer))
        .toEqual(["2. Undo — the PM rolls the change back"]);
      await needs.locator('[data-home-topic$=":list"] [data-need-ask]').click();
      await expect(page.locator(".gwt-home__draft")).toHaveValue("About “Where should the task list stand?” (#42): ");
      expect(errors).toEqual([]);
    });
  }

  test("PM owns only its terminal and opens the Agent roster across reload with nearby agents and Start Work", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(String(error)));
    await installSurfaceAssets(page);
    await installSurfaceRailBackend(page, false, true);
    await page.goto(surfaceAppUrl);
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    const openPm = async () => {
      await chooseInNavigation(page, "[data-destination=agents]");
      await expect(main.locator(".agents-surface")).toHaveAttribute("data-view", "ledger");
      await page.getByRole("button", { name: "Open PM terminal" }).click();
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
    const operations = main.locator('.agents-surface [data-role="pm-project-operations"]');
    const expectPmOperations = async () => {
      await expect(main).toHaveAttribute("data-surface", "agents");
      await expect(operations).toBeVisible();
      await expect(windowById(page, "pm-window")).toBeHidden();
      await expect(operations.locator('[data-action="close"]')).toHaveCount(0);
      expect((await sentMessages(page)).filter(message => message.kind === "create_window" && message.surface_owner === "pm")).toEqual([]);
      await expectSurfaceOnly(page);
    };
    await expect(page.locator(".project-screens [data-surface=pm], #op-pm-settings-button")).toHaveCount(0);
    const back = main.locator('[data-action="pm-agents"]');
    await expect.soft(back).toHaveAccessibleName("Back to Agent roster");
    await expect.soft(back).toHaveAttribute("title", "Back to Agent roster");
    await back.click();
    await expect(main.locator(".agents-surface")).toHaveAttribute("data-view", "ledger");
    await expectPmOperations();
    await openPm();
    await chooseInNavigation(page, "[data-destination=agents]");
    await expectPmOperations();
    await operations.evaluate(node => { (window as any).__ownedPmOperations = node; });
    await openPm();
    expect(await main.locator('[data-id="pm-window"] .xterm').evaluate(node => node === (window as any).__ownedPmTerminal)).toBe(true);
    await openWorks(page);
    await expect(main.locator(".work-row")).toHaveCount(4);
    await openPm();
    await chooseInNavigation(page, "[data-destination=agents]");
    await expectPmOperations();
    expect(await operations.evaluate(node => node === (window as any).__ownedPmOperations)).toBe(true);
    await page.reload();
    await openPm();
    await expectPm();
    await main.locator('[data-id="pm-window"] .xterm').evaluate(node => { (window as any).__ownedPmTerminal = node; });
    await chooseInNavigation(page, "[data-destination=agents]");
    await expectPmOperations();
    // The Agents editor does not depend on a Settings window remaining open.
    await page.evaluate(() => (window as any).__removeSurfaceAgent("settings-window"));
    await expect(windowById(page, "settings-window")).toHaveCount(0);
    await expectPmOperations();
    await openPm();
    await expectPm();
    expect(await main.locator('[data-id="pm-window"] .xterm').evaluate(node => node === (window as any).__ownedPmTerminal)).toBe(true);
    await chooseInNavigation(page, "[data-destination=agents]");
    await expectPmOperations();
    await expect(windowById(page, "settings-window")).toHaveCount(0);
    await openPm();
    await expectPm();
    await openWorks(page);
    await expect(main.locator(".work-row")).toHaveCount(4);
    await expect(main.locator('.work-row[data-window-id="start-work-shell"]')).toHaveCount(0);
    await expect(main.locator('.work-row[data-window-id="pm-window"]')).toHaveCount(1);
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "launch_wizard_open_error", title: "Start Work", message: "Fixture opening state" }));
    await expect(page.locator("#wizard-modal")).toBeVisible();
    await expect(main).toHaveAttribute("data-surface", "works");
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
    await expect(windowById(page, "board-window")).toBeVisible();
    const geometry = () => page.locator(".workspace-window").evaluateAll((elements) =>
      Object.fromEntries(elements.map((element) => {
        const node = element as HTMLElement;
        return [node.dataset.id, [node.style.left, node.style.top, node.style.width, node.style.height]];
      })),
    );
    const original = await geometry();
    await chooseInNavigation(page, '.project-screens [data-surface="board"]');
    const main = page.getByRole("region", { name: "Main pane", exact: true });
    await expect(main.locator('[data-id="board-window"]')).toBeVisible();
    await expectSurfaceOnly(page);
    const areaBox = await page.locator(".surface-area").boundingBox();
    const mainBox = await main.boundingBox();
    expect(mainBox!.width).toBeCloseTo(areaBox!.width, 0);
    await main.locator('[data-id="board-window"]').evaluate(node => { (window as any).__singleBoardView = node; });
    await expect(page.getByRole("button", { name: "Split view", exact: true })).toHaveCount(0);
    await openWorks(page);
    await expect(main.locator(".work-row")).toHaveCount(3);
    await expect(main.locator(".work-row[data-window-id='agent-one']")).toBeVisible();
    await expect(main.locator(".work-row[data-window-id='agent-two']")).toBeVisible();
    await expect(main.locator("[data-id='pm-window']")).toHaveCount(0);
    const frameResults = [];
    for (const suspended of [false, true]) {
      const result = await page.evaluate(async suspended => {
        const host = document.getElementById("split-surfaces")!;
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
      await expect(main.locator("[data-window-id='agent-one'] .work-purpose")).toContainText("Burst 49");
      frameResults.push({ suspended, ...result });
    }
    await testInfo.attach("Surface frame results", { body: JSON.stringify(frameResults, null, 2), contentType: "application/json" });
    await clearMessages(page);
    await chooseInNavigation(page, '.project-screens [data-surface="board"]');
    expect(await main.locator('[data-id="board-window"]').evaluate(node => node === (window as any).__singleBoardView)).toBe(true);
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

  test("long work headlines preserve the fixed name, a wrapped purpose and the accessible full title", async ({ page }, info) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    await openWorks(page);
    const row = page.locator('.work-row[data-window-id="agent-one"]');
    const name = row.locator('.work-name'), purposeNode = row.locator('.work-purpose');
    const purpose = "Investigate terminal output, preserve agent identity, and deliver the smallest verified change across the existing application surfaces. ".repeat(3).trim();
    await page.evaluate(purpose => (window as any).__updateSurfaceAgent("agent-one", { dynamic_title: purpose }), purpose);
    await expect(name).toHaveText("Aster"); await expect(purposeNode).toHaveText(purpose);
    await expect(purposeNode).toHaveAttribute("title", `Aster — ${purpose}`);
    await expect(row).toHaveAttribute("aria-label", new RegExp(`Aster.*${purpose.slice(0, 24)}`));
    expect(await name.evaluate(node => getComputedStyle(node).whiteSpace)).toBe("nowrap");
    const before = await name.boundingBox();
    // Three lines at most, with no scroll bar inside the row.
    const shown = await purposeNode.evaluate(node => ({ lines: Math.round(node.clientHeight / parseFloat(getComputedStyle(node).lineHeight)),
      wide: node.scrollWidth > node.clientWidth, cut: node.scrollHeight > node.clientHeight, overflow: getComputedStyle(node).overflowX }));
    expect(shown).toEqual({ lines: 3, wide: false, cut: true, overflow: "hidden" });
    expect((await name.boundingBox())!.x).toBe(before!.x);
    await row.focus(); await expect(row).toBeFocused();
    await page.evaluate(() => (window as any).__updateSurfaceAgent("agent-one", { agent_name: "Vireo" }));
    await expect(name).toHaveText("Vireo");
    await expect(purposeNode).toHaveAttribute("title", `Vireo — ${purpose}`);
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({
      kind: "project_agent_aggregate",
      aggregate: { revision: 100, running_count: 5, block_count: 2, idle_count: 1, error_count: 0, unread: false },
    }));
    await expect(page.locator('.works-surface .works-heading [data-count="running"]')).toHaveText("5");
    await page.screenshot({ path: info.outputPath("agent-title-long.png") }); expect(errors).toEqual([]);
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
    await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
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
      ["Autonomous", /human approval/i],
    ] as const) await explain(issues.locator("[data-settings-issues-controls]").getByLabel(name, { exact: true }), pattern);
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(page.getByRole("region", { name: "Main pane", exact: true })).toHaveAttribute("data-surface", "agents");
    const pm = page.locator('.agents-surface [data-role="pm-project-operations"]');
    await expect(pm).toBeVisible();
    for (const [role, pattern] of [
      ["pm-autonomy-status", /follows the project stop\/start/i],
      ["pm-running-as", /agent, model and effort.*after restart/],
      ["pm-pending-chip", /Agent, model, and effort.*after restart/],
      ["pm-loop-interval", /Minimum: 10 seconds/], ["pm-auto-start", /automatically/],
      ["pm-restart", /resume the previous conversation/i],
      ["pm-restart-new", /history is not carried over/i],
    ] as const) await explain(pm.locator(`[data-role="${role}"]`), pattern);
    await page.screenshot({ path: testInfo.outputPath("settings-control-explanations.png") });
    await pm.locator('[data-role="pm-autonomy-status"]').focus();
    const popupId = (await pm.locator('[data-role="pm-autonomy-status"]').getAttribute("aria-describedby"))!.split(/\s+/).at(-1);
    await expect(page.locator(`#${popupId}`)).toBeVisible();
    await page.evaluate(() => (window as any).__removeSurfaceAgent("settings-window"));
    await expect(windowById(page, "settings-window")).toHaveCount(0);
    await expect(pm).toBeVisible();
    await expect(page.locator(`#${popupId}`)).toBeVisible();
    await chooseInNavigation(page, '.project-screens [data-surface="board"]');
    await expect(pm).toBeHidden();
    await expect(page.locator(`#${popupId}`)).toBeHidden();
    expect((await sentMessages(page)).filter(message => message.kind === "create_window" && message.surface_owner === "pm")).toEqual([]);
    expect((await sentMessages(page)).filter(message => /^(set_issue_monitor|set_pm|restart_pm|update_viewport)/.test(message.kind || ""))).toEqual([]);
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    expect(errors).toEqual([]);
  });

  // Retired Columns/grid/terminal-tab mechanics are covered by the approved
  // baseline in works-agents.spec.ts. Keep their native runtime invariants here.
  test("legacy Columns storage cannot restore a terminal grid", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await page.addInitScript(() => localStorage.setItem("gwt:ui:agent-columns", "3"));
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    await openWorks(page);
    await expect(page.locator('.work-row')).toHaveCount(3);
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

  test("Work previous and next retain direct input without terminal tabs", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    await openWorks(page);
    await page.locator('.work-row[data-window-id="agent-one"] .work-open').click();
    await page.locator('.works-full [data-action="next"]').click();
    await expect(page.locator('.works-full-name')).toHaveText("Birch");
    await page.locator('.works-full .xterm-helper-textarea').press("b");
    await expect.poll(async () => (await sentMessages(page)).filter(message => message.kind === "terminal_input")).toContainEqual({ kind: "terminal_input", id: "agent-two", data: "b" });
    await page.locator('.works-full [data-action="previous"]').click();
    await expect(page.locator('.works-full-name')).toHaveText("Aster"); expect(errors).toEqual([]);
  });

  test("Back keeps the native terminal live and reopening preserves its identity", async ({ page }) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    await openWorks(page);
    const row = page.locator('.work-row[data-window-id="agent-one"]'); await row.locator('.work-open').click();
    await page.locator('.works-full .xterm').evaluate(node => { (window as any).__returnedWorkTerminal = node; });
    await clearMessages(page); await page.locator('.works-full [data-action="back"]').click();
    await expect(row).toBeFocused();
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "terminal_output", id: "agent-one", data_base64: btoa("LIVE AFTER BACK\r\n") }));
    await expect(row.locator('.work-tail .terminal-text-preview')).toContainText("LIVE AFTER BACK");
    await row.press("Enter");
    expect(await page.locator('.works-full .xterm').evaluate(node => node === (window as any).__returnedWorkTerminal)).toBe(true);
    await page.locator('.works-full .xterm-helper-textarea').press("c");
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
    await expect(windowById(page, "board-window")).toBeVisible();
    await clearMessages(page);
    await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
    await expect(page.locator(".split-pane[data-surface='settings'] [data-id='settings-grouped']")).toBeVisible();
    await expect(windowById(page, "board-window")).toBeHidden();
    await chooseInNavigation(page, '.project-screens [data-surface="board"]');
    await expect(windowById(page, "settings-grouped")).toBeHidden();
    await expect(windowById(page, "board-window")).toBeVisible();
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

    await expect(windowById(page, "board-window")).toBeVisible({ timeout: 10_000 });
    await expect(entry("pm")).toHaveCount(0);

    // The topmost window is the Board, so the Board screen is current from the start.
    await expect(windowById(page, "board-window")).toHaveClass(/focused/);
    await expect(pressedSurfaces(page)).resolves.toEqual(["board"]);
    const railWidth = await rail.evaluate((element) => element.getBoundingClientRect().width);
    expect(railWidth).toBe(256);
    await expect(page.locator("[data-destination=pm]")).toBeVisible();
    // More names the screen it leads to, and its edge marks it as a tab would.
    await expect(more).toHaveText("Board");
    await expect(more).toHaveCSS("border-bottom-width", "2px");
    const edge = (tab: ReturnType<Page["locator"]>) => tab.evaluate(element => getComputedStyle(element).borderBottomColor);
    expect(await edge(more)).not.toBe(await edge(entry("issues")));

    // Works lists canonical local agents and the PM without canvas controls.
    await clearMessages(page);
    await openWorks(page);
    await expect.poll(() => pressedSurfaces(page)).toEqual(["works"]);
    await expectSurfaceOnly(page);
    expect(
      (await sentMessages(page)).filter(
        (message) => message.kind === "create_window" || message.kind === "focus_window",
      ),
    ).toEqual([]);
    await expect(page.locator(".work-row[data-window-id=agent-one]")).toBeVisible();
    await expect(page.locator(".work-row[data-window-id=agent-two]")).toBeVisible();
    await expect(windowById(page, "pm-window")).toBeHidden();
    await expect(page.locator(".work-row[data-window-id=pm-window]")).toHaveCount(1);

    // The header opens Agent roster. The registered PM's identity selects its terminal.
    await clearMessages(page);
    await chooseInNavigation(page, "[data-destination=agents]");
    await page.getByRole("button", { name: "Open PM terminal" }).click();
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
    for (const surface of ["issues", "agents", "board", "settings"]) {
      await expect(entry(surface)).toHaveAttribute("title", /\S/);
    }
    await expect(page.locator("#op-notifications-button")).toHaveAttribute("title", /\S/);
    await expect(entry("issues")).toHaveAttribute("title", /⌘G/);

    // The retired picker/list/kill-switch do not leave hidden controls behind.
    await expect(page.locator('#window-list-button, #window-list-panel, #op-rail, #add-button, #preset-modal, [data-cmd="stop-all-windows"]')).toHaveCount(0);
    for (const preset of ["logs", "index", "profile"]) {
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
    for (const surface of ["logs", "index", "profile"]) {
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
      "general", "pm", "work", "environment", "board", "metrics", "system",
      "supported-agents", "custom-agents", "agent-backends", "usage", "issues", "team", "hooks",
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
      await chooseInNavigation(page, ".project-screens [data-surface='settings']");
      const settings = page.locator(".settings-root:visible");
      const tabs = settings.locator(".settings-tabs [role='tab']");
      await expect(tabs).toHaveCount(settingsPanelIds.length);
      expect(await tabs.evaluateAll(nodes => nodes.map(node => node.getAttribute("data-settings-tab"))))
        .toEqual(settingsPanelIds);
      const heights = () => tabs.evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().height));
      const desktopHeights = settingsPanelIds.map((_, index) => index < 7 ? 40 : 34);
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
        await tabs.filter({ hasText: "Custom Agents" }).tap();
        await expect(settings.locator('[data-settings-panel="custom-agents"]')).toBeVisible();
        await expect(tabs.filter({ hasText: "Custom Agents" })).toHaveAttribute("aria-selected", "true");
        await settings.getByRole("tab", { name: "System", exact: true }).tap();
        await expect(settings.locator('[data-settings-panel="system"]')).toBeVisible();
        await expect(settings.locator('[data-settings-panel="custom-agents"]')).toBeHidden();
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
      // Render a custom agent row so its 24px icon buttons are measured too.
      await page.evaluate(() => (window as any).__surfaceRailSocket().emit({ kind: "custom_agent_list", agents: [{
        id: "fixture-cli", display_name: "Fixture CLI", command: "fixture-command", default_args: [],
        mode_args: { normal: [], continue: [], resume: [] }, skip_permissions_args: [], env: {} }] }));
      await tabs.filter({ hasText: "Custom Agents" }).click();
      await expect(settings.locator(".icon-button:visible")).not.toHaveCount(0);
      await tabs.filter({ hasText: "System" }).click();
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
        if (settingsPanelIds[index] === "system") await expect(settings.getByLabel("Repository address")).toBeVisible();
        if (settingsPanelIds[index] === "team") await expect(settings.getByRole("switch", { name: "Stop the questions" })).toBeVisible();
      };
      const desktop: string[] = [];
      for (let index = 0; index < settingsPanelIds.length; index++) {
        await tabs.nth(index).click();
        await answered(index);
        desktop.push(...(await targets()).map(target => `${index}:${target.name}:${target.minHeight}`));
      }
      expect(desktop.join("\n")).not.toContain(":44px");
      await page.setViewportSize({ width: 601, height: 900 });
      const at601: string[] = [];
      for (let index = 0; index < settingsPanelIds.length; index++) {
        await tabs.nth(index).click();
        await answered(index);
        at601.push(...(await targets()).map(target => `${index}:${target.name}:${target.minHeight}`));
      }
      expect(at601, "601px keeps each panel control's desktop size").toEqual(desktop);
      for (const width of [320, 390]) {
        await page.setViewportSize({ width, height: 844 });
        for (let index = 0; index < settingsPanelIds.length; index++) {
          await tabs.nth(index).tap();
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
        await settings.getByRole("tab", { name: "System", exact: true }).tap();
        await page.screenshot({ path: info.outputPath(`settings-form-${width}.png`) });
      }
      const trust = settings.locator('input[type="checkbox"][id$="settings-system-codex-hooks"]');
      await settings.getByRole("tab", { name: "Work", exact: true }).tap();
      await expect(trust).toBeEnabled();
      const before = await trust.isChecked();
      const box = (await trust.boundingBox())!;
      await trust.tap({ position: { x: box.width - 4, y: box.height - 4 } });
      await expect(trust).toBeChecked({ checked: !before });
      expect(errors, "zero console/page errors").toEqual([]);
    });
  });

  // SPEC #6476 T-005b2 (AC-1): on a phone the Board header filters were 19px
  // tall, Refresh 24px, the destination chip 27px and the composer recipient
  // 32px and Post 36px. Below 601px the header and composer controls are
  // 44px tap targets; wider layouts keep their sizes.
  test("Board header and composer controls are 44px tap targets on a phone", async ({ page }, info) => {
    const errors = captureBrowserErrors(page);
    await installSurfaceAssets(page); await installSurfaceRailBackend(page); await page.goto(surfaceAppUrl);
    await chooseInNavigation(page, ".project-screens [data-surface='board']");
    const board = page.locator(".board-root:visible");
    await expect(board.locator(".board-composer-to-select")).toBeVisible({ timeout: 10_000 });
    const status = board.locator(".board-status");
    const draft = board.locator(".board-textarea");
    const receive = () => page.evaluate(() => (window as any).__surfaceRailSocket().emit({
      kind: "board_entries", id: "board-window", entries: [], has_more_before: false,
    }));
    await receive();
    await expect(status).toBeEmpty();
    await expect(board.locator(".board-all-filter")).toHaveAttribute("aria-pressed", "true");
    await draft.fill("Unsent draft");
    const active = board.locator(".board-workspace-filter");
    await active.click();
    await expect(active).toHaveAttribute("aria-pressed", "true");
    await expect(status).toHaveText("Loading posts...");
    await page.evaluate(() => (window as any).__surfaceRailSocket().emit({
      kind: "board_error", id: "board-window", message: "Read failed",
    }));
    await expect(board.locator(".board-status.error")).toHaveText("Read failed");
    await board.getByRole("button", { name: "Refresh board" }).click();
    await expect(status).toHaveText("Loading posts...");
    await receive();
    await expect(status).toBeEmpty();
    const forYou = board.locator(".board-for-you-filter");
    await forYou.click();
    await expect(forYou).toHaveAttribute("aria-pressed", "true");
    await board.locator(".board-all-filter").click();
    await expect(board.locator(".board-all-filter")).toHaveAttribute("aria-pressed", "true");
    await expect(draft).toHaveValue("Unsent draft");
    const controls = ".board-root:visible :is(.board-toolbar button, .board-composer-bar :is(button, input, select, textarea)):visible";
    const sizes = () => page.locator(controls).evaluateAll(nodes => nodes.filter(node => node.isConnected).map(node => {
      const box = node.getBoundingClientRect();
      return { name: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 30) || node.className, width: box.width, height: box.height };
    }));
    const minHeights = () => page.locator(controls).evaluateAll(nodes => [...new Set(nodes.filter(node => node.isConnected).map(node => getComputedStyle(node).minHeight))].sort());
    expect((await sizes()).some(control => control.height < 44), "the fixture has desktop-sized controls").toBe(true);
    const desktop = await minHeights();
    expect(desktop).not.toContain("44px");
    await page.setViewportSize({ width: 601, height: 900 });
    // The narrow Board shows its title field only while a post is written.
    await expect.poll(minHeights, { message: "601px keeps the desktop control sizes" })
      .toEqual(desktop.filter(size => size !== "0px"));
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      const measured = await sizes();
      expect(measured.map(control => control.name)).toEqual(expect.arrayContaining(["For you", "Questions", "Refresh board", "Send to", "Post"]));
      for (const control of measured) {
        expect(control.height, `${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(control.width, `${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth),
        "the page itself must not scroll sideways").toBeLessThanOrEqual(0);
      const toolbar = (await board.locator(".board-toolbar").boundingBox())!;
      const works = (await board.locator(".board-works").boundingBox())!;
      expect(works.y, "the Works select sits below the filters, not over them").toBeGreaterThanOrEqual(toolbar.y + toolbar.height - 1);
      expect(await board.evaluate(element => element.scrollWidth - element.clientWidth),
        "the Board itself must not scroll sideways").toBeLessThanOrEqual(0);
      await page.evaluate(issue => (window as any).__surfaceRailSocket().emit({
        kind: "issue_monitor_toast", level: "warn", issue_number: issue,
        notification_transition: "needs_human", notice_category: "decision", message: `Issue #${issue} needs an answer.`,
      }), width);
      await expect(page.locator(".toast-alerts__item", { hasText: `#${width}` })).toBeVisible();
      // Older cards leave while this runs, so every measure reads the page once.
      await expect.poll(() => page.evaluate(() => {
        const cards = [...document.querySelectorAll(".toast-alerts__item")].map(card => card.getBoundingClientRect().bottom);
        return Math.max(...cards) - document.querySelector(".split-pane:not([hidden]) .board-composer-bar")!.getBoundingClientRect().top;
      }), { message: `the notice cards leave the composer free at ${width}px` }).toBeLessThanOrEqual(0);
      await page.screenshot({ path: info.outputPath(`board-controls-${width}.png`) });
    }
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
    const boardLoads = async () => (await sentMessages(page)).filter(message => message.kind === "load_board").length;
    const boardBefore = await boardLoads();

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
    expect(await boardLoads(), "the gap leaves the Board slice alone").toBe(boardBefore);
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
      await expect(logs.locator(".logs-unread-button")).toHaveText("1 unread alert");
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

async function installSurfaceRailBackend(page: Page, groupedSettings = false, ownership = false, focusedId = "board-window", deferWindows = false): Promise<void> {
  await page.addInitScript(({ groupedSettings, ownership, focusedId, deferWindows }) => {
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
      surfaceWindow("board-window", {
        title: "Board",
        preset: "board",
        geometry: { x: 760, y: 80, width: 520, height: 420 },
        z_index: 20,
      }),
      surfaceWindow("agent-one", {
        status: "running",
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
      Object.assign(windows.find((data) => data.id === "board-window")!, { tab_group_id: "group", tab_group_active: true });
      Object.assign(windows.find((data) => data.id === "settings-window")!, { id: "settings-grouped", tab_group_id: "group", tab_group_active: false });
    }
    if (focusedId === "shell-window") {
      windows.push(surfaceWindow(focusedId, { preset: "shell", status: "running", minimized: true,
        tab_group_id: "retired-group", tab_group_active: false }));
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
              windows: [surfaceWindow("second-board", {
                preset: "board", geometry: { x: -5000, y: 3000, width: 520, height: 420 },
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
            this.emit(workspaceState());
          }
        }
        if (message.kind === "open_board_origin_agent") {
          let target = windows.find(data => data.session_id === message.origin_session_id);
          if (!target) {
            target = surfaceWindow("agent-resumed", { session_id: message.origin_session_id, status: "running" });
            windows.push(target);
            liveAgents.push({ window_id: "agent-resumed", session_id: message.origin_session_id!, runtime_incarnation: 1, is_pm: false, issue_number: null });
            this.emit(activity());
          }
          target.z_index = ++zCounter;
          this.emit(workspaceState());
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
          board_shared: true, share_progress: false, questions_stopped: false, reply_limit: 6, questions: [] });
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
          this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) }));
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
  }, { groupedSettings, ownership, focusedId, deferWindows });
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
  await expect(pm).toHaveAttribute("aria-label", /1 decision waiting$/);
  await counts(2, null);
  await expect(pm).toHaveAttribute("aria-label", /decision count unavailable$/);
  await counts(3, 0);
  await expect(pm).toHaveAttribute("aria-label", /no decisions waiting$/);
});
