/* Issue #4777 T-19: approved Works list and reusable Agents roster.
 * Uses the surface-rail fixture's real assets + EventTarget WebSocket boundary.
 * No process liveness is inferred from this transport fixture; live provider
 * exit and owned GUI restart are covered by the separate live acceptance suite.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { startWorksManagedSource } from "./_helpers/works-managed-source";
import { openWorks } from "./_helpers/works-entry";
import { chooseInNavigation } from "./_helpers/navigation";

const appUrl = process.env.GWT_PLAYWRIGHT_BASE_URL
  ? new URL(new URL(APP_URL).pathname, process.env.GWT_PLAYWRIGHT_BASE_URL).href
  : APP_URL;
const capturedErrors = new WeakMap<Page, string[]>();
const main = (page: Page) => page.getByRole("region", { name: "Main pane", exact: true });
const works = (page: Page) => main(page).locator(".works-surface:not(.works-surface--preview)");
const roster = (page: Page) => main(page).locator(".agents-surface:not(.agents-surface--preview)");
const workRow = (page: Page, id: string) => works(page).locator(`.work-row[data-window-id="${id}"]`);
const full = (page: Page) => works(page).locator(".works-full");
// Issue #7880 (design item 137): Works has no rail entry.
const openRail = (page: Page, surface: string) => surface === "works" ? openWorks(page)
  : chooseInNavigation(page, `.op-rail__surface[data-surface="${surface}"]`);
const sent = (page: Page) => page.evaluate(() => [...(window as any).__worksAgentsFixture.sent]);

async function expectNoHorizontalOverflow(page: Page, selector: string) {
  await expect.poll(() => page.locator(selector).evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
}

test.describe("Works and Agents approved baseline", () => {
  // Times follow the reader's own clock, so the reader's timezone is fixed here.
  test.use({ timezoneId: "UTC" });

  test.setTimeout(60_000);
  test.use({ deviceScaleFactor: 1, viewport: { width: 1440, height: 1000 } });
  let managedSource: Awaited<ReturnType<typeof startWorksManagedSource>> | undefined;

  test.beforeAll(async ({ browser }, info) => {
    test.setTimeout(60_000);
    if (process.env.GWT_PLAYWRIGHT_WORKS_SOURCE === "1") {
      managedSource = await startWorksManagedSource(browser, info);
    }
  });

  test.afterAll(async () => {
    await managedSource?.stop();
    managedSource = undefined;
  });

  test.beforeEach(async ({ page }, info) => {
    await managedSource?.audit("before");
    const errors: string[] = []; capturedErrors.set(page, errors);
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    await page.addInitScript(theme => {
      localStorage.setItem("gwt:ui:theme", theme);
      localStorage.setItem("gwt:ui:agent-columns", "3");
    }, info.project.name.includes("light") ? "light" : "dark");
    if (!managedSource && !process.env.GWT_PLAYWRIGHT_BASE_URL) await installEmbeddedRoutes(page);
    await installWorksAgentsBackend(page);
    await page.goto(managedSource
      ? new URL(new URL(APP_URL).pathname, managedSource.url).href
      : appUrl);
    await openRail(page, "works");
    await expect(main(page)).toHaveAttribute("data-surface", "works");
    await expect(workRow(page, "agent-one")).toBeVisible();
  });

  test.afterEach(async ({ page }, info) => {
    const failures: unknown[] = [];
    try {
      await expect(page.locator(".render-degradation-banner")).toHaveCount(0);
      await expect(page.locator("html")).toHaveAttribute("data-theme", info.project.name.includes("light") ? "light" : "dark");
      expect(capturedErrors.get(page), "zero console/page errors, including readback and navigation").toEqual([]);
      expect((await sent(page)).filter(message => ["close_window", "stop_agent", "stop_window", "restart_window"].includes(message.kind))).toEqual([]);
    } catch (error) {
      failures.push(error);
    }
    try {
      await managedSource?.audit("post");
    } catch (error) {
      failures.push(error);
    }
    if (failures.length === 1) throw failures[0];
    if (failures.length > 1) throw new AggregateError(failures, "Works assertions and source post proof failed");
  });

  test("Work Board follows the selected session through paged predecessor history", async ({ page }, info) => {
    await page.setViewportSize({ width: 400, height: 900 });
    const button = workRow(page, "agent-one").getByRole("button", { name: "Board", exact: true });
    await expect(button).toBeVisible({ timeout: 4000 });
    await expect(workRow(page, "agent-two").locator(".work-board")).toBeHidden();
    await button.click();
    const board = page.locator('.workspace-window[data-id="board-window"]');
    await expect(board.getByText("Current update", { exact: true })).toBeVisible();
    await expect(board.getByText("General update", { exact: true })).toBeVisible();
    await expect(board.getByText("Other update", { exact: true })).toHaveCount(0);
    await board.locator(".board-load-older").click();
    await expect(board.getByText("Before handoff", { exact: true })).toBeVisible();
    expect(await sent(page)).toContainEqual(expect.objectContaining({ kind: "load_board_history", all: true }));
    await expect(board.locator(".board-status")).toBeEmpty({ timeout: 3000 });
    await expect(board.locator(".board-composer-to-select")).toHaveValue("current");
    await board.locator('[data-board-entry-id="old"] .board-reply-button').click();
    await expect(board.locator('[data-board-entry-id="old"] .board-reply-textarea')).toBeFocused();
    await page.screenshot({ path: info.outputPath("work-board-history.png") });
    await board.getByRole("button", { name: "Cancel reply" }).click();
    await board.locator(".board-all-filter").click();
    await expect(board.getByText("Other update", { exact: true })).toBeVisible();
  });

  test("Landed PRs show measured zero and clear on disconnect at narrow width", async ({ page }, info) => {
    await page.setViewportSize({ width: 400, height: 900 });
    const landed = works(page).locator('[data-metric="today-landed"]');
    await expect(landed).toHaveText("0");
    await expectNoHorizontalOverflow(page, ".works-surface:not(.works-surface--preview)");
    await page.screenshot({ path: info.outputPath("landed-prs.png") });
    await page.evaluate(() => (window as any).__worksAgentsFixture.loseWorksProof("clear"));
    await expect(landed).toHaveText("—");
  });

  test("a workspace snapshot cannot roll back a later runtime status in the same burst", async ({ page }) => {
    await page.evaluate(() => {
      const fixture = (window as any).__worksAgentsFixture;
      fixture.workspaceStatus("starting");
      fixture.status("agent-one", "idle");
    });
    await expect(workRow(page, "agent-one")).toHaveAttribute("data-state", "idle");
    await expect(workRow(page, "agent-one").locator(".work-state")).toHaveText("Idle");
  });

  test("Issue #7519 shows one running count, a five-minute fleet rate and decisions due", async ({ page }, info) => {
    await page.evaluate(() => {
      const fixture = (window as any).__worksAgentsFixture;
      fixture.status("agent-one", "idle");
      fixture.monitorActive(3, 2);
      fixture.usage("measured", 0, [50, 999]);
    });
    await expect(page).toHaveTitle(/ 2 running /);
    await expect(page.locator("#op-strip-running")).toHaveText("2");
    await expect(works(page).locator('[data-count="running"]')).toHaveText("2");
    await expect(works(page).locator(".work-row")).toHaveCount(3);
    await expect(works(page).locator('[data-metric="fleet-now"]')).toHaveText("30");
    const cards = works(page).locator(".works-counts .work-count-card");
    await expect(cards.locator(".work-count-label")).toHaveText(["Running", "Blocked", "Idle", "Agent errors"]);
    await expect(cards.first()).not.toHaveCSS("border-radius", "0px");
    const needsHuman = page.locator("#op-strip-needs-human");
    await expect(needsHuman).toBeVisible();
    await expect(needsHuman).toHaveText("Needs attention: 2");
    await expect(needsHuman).toHaveCSS("white-space", "nowrap");
    await info.attach("works-status", { body: await page.screenshot(), contentType: "image/png" });
    await page.evaluate(() => {
      const fixture = (window as any).__worksAgentsFixture;
      fixture.usage("unavailable");
      fixture.monitorActive(3, 0);
    });
    await expect(works(page).locator('[data-metric="fleet-now"]')).toHaveText("—");
    await expect(needsHuman).toHaveText("Needs attention: 0");
    await openRail(page, "agents");
    // Issue #8512: the running count is not repeated on Agents.
    await expect(roster(page).locator(".roster-active")).toHaveCount(0);
    await page.evaluate(() => (window as any).__worksAgentsFixture.status("agent-one", "starting"));
    await expect(page).toHaveTitle(/ 3 running /);
    await expect(page.locator("#op-strip-running")).toHaveText("3");
  });

  test("live Works never disappear while activity and catalogs converge", async ({ page }, info) => {
    await page.evaluate(() => {
      const surface = document.querySelector(".works-surface:not(.works-surface--preview)")!;
      (window as any).__worksUnderTest = surface;
      const list = surface.querySelector(".works-list")!;
      (window as any).__emptyWorks = [];
      (window as any).__worksObserver = new MutationObserver(() => {
        if (!list.querySelector(".work-row")) (window as any).__emptyWorks.push("empty live list");
      });
      (window as any).__worksObserver.observe(list, { childList: true });
    });
    const row = workRow(page, "agent-one");
    const activity = async (session: string, incarnation: number) => {
      await page.evaluate(({ session, incarnation }) => (window as any).__worksAgentsFixture.activityForWorks(session, incarnation), { session, incarnation });
      await expect(row.locator(".work-purpose")).toHaveText(`Live ${session}`);
      await expect(works(page).locator(".work-row")).toHaveCount(1);
    };
    const catalog = async (session: string, placement = "active") => {
      const version = () => page.evaluate(() => Number((window as any).__worksUnderTest.dataset.catalogVersion));
      const previous = await version();
      await page.evaluate(({ session, placement }) => (window as any).__worksAgentsFixture.catalogForWorks(session, placement), { session, placement });
      await expect.poll(version).toBeGreaterThan(previous);
      expect(await page.evaluate(() => (window as any).__worksUnderTest.querySelectorAll(".work-row").length)).toBe(1);
      // Tab activation resets rail selection; an empty catalog shows the
      // project picker. Inspect the retained Works view during that gap.
      if (placement !== "empty") {
        await openRail(page, "works");
        if (await full(page).isVisible()) await full(page).getByRole("button", { name: "Back to Monitor" }).click();
        await expect(works(page).locator(".work-row")).toHaveCount(1);
      }
    };
    const rendered = () => page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));

    // Each half is rendered separately; coalescing two same-frame updates
    // would hide the inconsistent membership this regression exercises.
    await activity("s-one", 1);
    await row.getByRole("button", { name: "Open terminal" }).click();
    await expect(full(page)).toBeVisible();
    const before = (await sent(page)).filter(message => message.kind === "terminal_input").length;
    await activity("activity-first", 4);
    await expect(full(page)).toBeHidden();
    await expect(row.locator(".work-open")).toBeDisabled();
    await rendered();
    await page.keyboard.press("x");
    expect((await sent(page)).filter(message => message.kind === "terminal_input")).toHaveLength(before);
    await catalog("activity-first");
    await expect(row.getByRole("button", { name: "Open terminal" })).toBeEnabled();
    await rendered();

    await catalog("catalog-first");
    await expect(row.locator(".work-open")).toBeDisabled();
    await rendered();
    await activity("catalog-first", 5);
    await expect(row.getByRole("button", { name: "Open terminal" })).toBeEnabled();
    await catalog("catalog-first", "background");
    await expect(row.getByRole("button", { name: "Open terminal" })).toBeEnabled();
    await rendered();
    await catalog("catalog-first", "empty");
    expect(await page.evaluate(() => (window as any).__worksUnderTest.querySelector(".work-open").disabled)).toBe(true);
    await rendered();
    await catalog("catalog-first");
    await expect(row.getByRole("button", { name: "Open terminal" })).toBeEnabled();
    await rendered();
    await expect(works(page).locator(".works-empty")).toBeHidden();
    expect(await page.evaluate(() => (window as any).__emptyWorks)).toEqual([]);
    await page.screenshot({ path: info.outputPath("works-converged.png") });
    await page.evaluate(() => {
      (window as any).__worksObserver.disconnect();
      (window as any).__worksAgentsFixture.retire("agent-one", false);
    });
    await expect(works(page).locator(".work-row")).toHaveCount(0);
    await expect(works(page).locator(".works-empty")).toContainText("No local agents are active.");
  });

  test("same-identity Works keeps real xterm scrollback and input across unavailable activity, clear and catalog gaps at 400px", async ({ page }, info) => {
    await page.setViewportSize({ width: 400, height: 900 });
    await workRow(page, "agent-one").getByRole("button", { name: "Open terminal" }).click();
    await expect(full(page)).toBeVisible();
    const root = full(page).locator('.works-terminal[data-window-id="agent-one"]');
    const input = root.locator(".xterm-helper-textarea");
    await root.evaluate(node => {
      (window as any).__retainedWorks = { root: node, native: node.querySelector(".xterm"), input: node.querySelector("textarea") };
    });
    const metrics = () => page.evaluate(() => window.__gwtTerminalTestApi!.metrics("agent-one"));
    const received = () => page.evaluate(() => (window as any).__worksAgentsFixture.sent
      .filter((message: any) => message.kind === "terminal_input" && message.id === "agent-one").map((message: any) => message.data));
    const buffer = () => page.evaluate(() => window.__gwtTerminalTestApi!.bufferText("agent-one"));
    await page.evaluate(() => {
      (window as any).__worksAgentsFixture.echoInputForWorks();
      (window as any).__worksAgentsFixture.output("agent-one", Array.from({ length: 220 }, (_, index) => `retained ${String(index + 1).padStart(3, "0")}\r\n`).join(""));
    });
    await expect.poll(buffer).toContain("retained 220");
    await expect.poll(metrics).toMatchObject({ hasRuntime: true, isReady: true, readOnly: false, viewportRefreshPending: false });
    await input.focus(); await page.keyboard.type("draft-T790");
    await expect.poll(buffer).toContain("draft-T790");
    for (const phase of ["unknown", "clear", "catalog"] as const) {
      // Reuse the real-buffer/real-wheel method from agent-window-scroll.spec.ts;
      // these are xterm buffer coordinates, never synthetic DOM scroll markers.
      await page.evaluate(() => window.__gwtTerminalTestApi!.scrollToBottom("agent-one"));
      await expect.poll(async () => { const value = await metrics(); return value.viewportY === value.baseY; }).toBe(true);
      const bottom = await metrics(); expect(bottom.baseY).toBeGreaterThan(0);
      const box = await root.boundingBox(); expect(box).not.toBeNull();
      await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
      await page.mouse.wheel(0, -900);
      await expect.poll(async () => (await metrics()).viewportY).toBeLessThan(bottom.viewportY);
      const before = await metrics(), text = await buffer(), inputs = await received();
      if (phase === "catalog") await openRail(page, "agents");
      // As in terminal-input-disconnect.spec.ts, freeze the overlay grace timer
      // while checking real keyboard input during a disconnected transport.
      if (phase === "clear") { await page.clock.install(); await page.clock.pauseAt(new Date(Date.now() + 1000)); }
      await page.evaluate(phase => (window as any).__worksAgentsFixture.loseWorksProof(phase), phase);
      if (phase === "clear") await page.clock.runFor(100);
      await expect.poll(metrics).toMatchObject({ hasRuntime: true, readOnly: true });
      if (phase === "catalog") await openRail(page, "works");
      await expect(full(page)).toBeVisible();
      await expect(full(page).locator(".works-full-meta")).toContainText("Input unavailable");
      expect(await root.evaluate(node => {
        const saved = (window as any).__retainedWorks;
        return node === saved.root && node.querySelector(".xterm") === saved.native && node.querySelector("textarea") === saved.input;
      })).toBe(true);
      expect((await metrics()).viewportY, `${phase} preserves the actual scrolled xterm viewport`).toBe(before.viewportY);
      expect(await buffer()).toBe(text);
      await input.focus(); await page.keyboard.type("blocked");
      expect(await received(), `${phase} cannot forward stale keyboard input`).toEqual(inputs);
      if (phase === "clear") await page.clock.runFor(1000);
      await page.evaluate(phase => (window as any).__worksAgentsFixture.restoreWorksProof(phase), phase);
      if (phase === "clear") { await page.clock.runFor(100); await page.clock.resume(); }
      await expect.poll(metrics).toMatchObject({ hasRuntime: true, isReady: true, readOnly: false, viewportRefreshPending: false });
      await expect(full(page)).toBeVisible();
      expect(await root.evaluate(node => node.querySelector(".xterm") === (window as any).__retainedWorks.native)).toBe(true);
      expect((await metrics()).viewportY).toBe(before.viewportY);
      expect(await buffer()).toBe(text);
      await input.focus(); await page.keyboard.type(`fresh-${phase}`);
      await expect.poll(async () => (await received()).join("")).toContain(`fresh-${phase}`);
      await expect.poll(buffer).toContain(`fresh-${phase}`);
      await page.keyboard.press("Enter");
      await expectNoHorizontalOverflow(page, ".works-full");
      await info.attach(`works-retained-${phase}`, { body: JSON.stringify({ before, recovered: await metrics(), inputCount: (await received()).length }), contentType: "application/json" });
    }
    // Enable actual xterm alternate-buffer + SGR mouse tracking with terminal
    // output. Real wheel input must report mouse events, with no PageUp fallback.
    await page.evaluate(() => (window as any).__worksAgentsFixture.output("agent-one", "\u001b[?1049h\u001b[?1000h\u001b[?1006h"));
    await expect(root.locator(".xterm")).toHaveClass(/enable-mouse-events/);
    await expect.poll(async () => (await metrics()).baseY).toBe(0);
    const mouseStart = (await received()).length;
    const box = await root.boundingBox();
    await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
    await page.mouse.wheel(0, -300);
    await expect.poll(async () => (await received()).slice(mouseStart).some((data: string) => /\u001b\[<64;\d+;\d+M/.test(data))).toBe(true);
    expect((await received()).slice(mouseStart).some((data: string) => data.includes("\u001b[5~") || data.includes("\u001b[6~"))).toBe(false);
    await page.evaluate(() => (window as any).__worksAgentsFixture.output("agent-one", "\u001b[?1000l\u001b[?1006l\u001b[?1049l"));
    await expect(root.locator(".xterm")).not.toHaveClass(/enable-mouse-events/);
    await expect.poll(buffer).toContain("draft-T790");
    await page.screenshot({ path: info.outputPath("works-retained-real-xterm-400px.png") });
    const previousInputs = (await received()).length;
    await page.evaluate(() => (window as any).__worksAgentsFixture.rebindForWorks());
    await expect(full(page)).toBeHidden();
    await expect(workRow(page, "agent-one").locator(".work-open")).toBeEnabled();
    await workRow(page, "agent-one").locator(".work-open").click();
    await expect(full(page)).toBeVisible();
    expect(await full(page).locator(".xterm").evaluate(node => node !== (window as any).__retainedWorks.native)).toBe(true);
    await expect.poll(buffer).toContain("fresh rebound snapshot");
    expect(await buffer()).not.toContain("draft-T790");
    await expect.poll(metrics).toMatchObject({ readOnly: false, isReady: true });
    await full(page).locator(".xterm-helper-textarea").focus();
    await page.keyboard.type("new-session-input");
    await expect.poll(async () => (await received()).slice(previousInputs).join("")).toContain("new-session-input");
    await info.attach("works-rebound-native", { body: JSON.stringify(await metrics()), contentType: "application/json" });

  });

  test("workspace snapshots refresh Works and Agents while preserving native controls", async ({ page }, info) => {
    const terminal = works(page).locator('.work-runtime-cache[data-window-id="agent-one"] .xterm');
    await terminal.evaluate(node => { (window as any).__workspaceTerminal = node; });
    const rail = page.locator('.op-rail__surface[data-surface="issues"]');
    await rail.focus();
    for (const title of ['First workspace snapshot', '<img src=x> latest workspace']) {
      await page.evaluate(title => (window as any).__worksAgentsFixture.workspaceTitle(title), title);
      await expect(workRow(page, "agent-one").locator(".work-purpose")).toHaveText(title);
      await expect(rail).toBeFocused();
      expect(await terminal.evaluate(node => node === (window as any).__workspaceTerminal)).toBe(true);
    }
    await page.screenshot({ path: info.outputPath("workspace-state-works.png") });
    await openRail(page, "agents");
    const current = roster(page).locator('.roster-row[data-member-id="m-one"] .roster-purpose');
    await expect(current).toHaveText('<img src=x> latest workspace');
    await expect(current.locator("img")).toHaveCount(0);
    for (const title of ['Shared workspace title', 'Shared workspace title']) {
      await page.evaluate(title => (window as any).__worksAgentsFixture.workspaceTitle(title), title);
      await expect(current).toHaveText(title);
    }
    await page.screenshot({ path: info.outputPath("workspace-state-agents.png") });
    await current.click();
    await expect(full(page)).toBeVisible();
    expect(await full(page).locator(".xterm").evaluate(node => node === (window as any).__workspaceTerminal)).toBe(true);
    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await expect(workRow(page, "agent-one").locator(".work-purpose")).toHaveText("Shared workspace title");
  });

  test("Issue #6362 shared census preserves member, runtime and reservation counts", async ({ page }, info) => {
    // SPEC #5016 AC-HS1: the strip renders the server aggregate (recorded-window
    // included); census changes below never recount it.
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-waiting")).toHaveText("1");
    await page.evaluate(() => (window as any).__worksAgentsFixture.output("agent-one", "Waiting for background terminal\r\n"));
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 2 / Team 3");
    await expect(roster(page).locator('.roster-row[data-member-id="m-one"] .roster-state')).toContainText("Working");
    await page.screenshot({ path: info.outputPath("issue-6362-background-busy.png") });
    await page.evaluate(() => (window as any).__worksAgentsFixture.census(null));
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy — / Team 3");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await page.evaluate(() => (window as any).__worksAgentsFixture.census(["pm-window", "agent-one"]));
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 1 / Team 3");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-waiting")).toHaveText("1");
    await openRail(page, "works");
    await expect(works(page).locator(".work-row")).toHaveCount(2);
    await expect(works(page).locator('[data-count="running"]')).toHaveText("3");
    await expect(workRow(page, "agent-one")).toBeVisible();
    await page.screenshot({ path: info.outputPath("issue-6362-shared-census.png") });

    // PM is live in Works and RUNNING, outside the implementation member pool.
    await page.evaluate(() => (window as any).__worksAgentsFixture.census(["pm-window"]));
    await expect(works(page).locator(".work-row")).toHaveCount(1);
    await expect(workRow(page, "pm-window").locator(".window-role-badge")).toHaveText("PM");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 0 / Team 3");

    // An assigned idle child is still Busy while its runtime is counted as IDLE.
    await page.evaluate(() => {
      (window as any).__worksAgentsFixture.activityForWorks("s-one", 1);
      (window as any).__worksAgentsFixture.status("agent-one", "idle");
    });
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 1 / Team 3");
    await expect(page.locator("#op-strip-running")).toHaveText("2");
    await expect(page.locator("#op-strip-idle")).toHaveText("1");
    await openRail(page, "works");
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
    await expect(works(page).locator(".work-row")).toHaveCount(1);
    await expect(workRow(page, "agent-one").locator(".work-state")).toHaveText("Idle");
    await page.evaluate(() => (window as any).__worksAgentsFixture.workspaceStatus("waiting"));
    await expect(workRow(page, "agent-one").locator(".work-state")).toHaveText("Waiting");
    await expect(page.locator("#op-strip-waiting")).toHaveText("2");
    await expect(works(page).locator('[data-count="block"]')).toHaveText("2");
    await page.evaluate(() => (window as any).__worksAgentsFixture.status("agent-one", "running"));
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(works(page).locator('[data-count="running"]')).toHaveText("3");
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 1 / Team 3");

    // A Issues reservation retains its slot without inventing a live member.
    await page.evaluate(() => {
      (window as any).__worksAgentsFixture.census([]);
      (window as any).__worksAgentsFixture.monitorActive(1);
    });
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 0 / Team 3");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Running · 0 queued · 1 of 3 active");
    await openRail(page, "works");
    await expect(works(page).locator(".work-row")).toHaveCount(0);
    await expect(works(page).locator(".works-empty")).toBeVisible();
    await expect(works(page).locator(".works-empty")).toContainText("No local agents are active.");
  });

  test("Issue #7035 Agents lists slot-occupying review windows and counts them as busy", async ({ page }, info) => {
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 2 / Team 3");
    const reviews = roster(page).getByRole("list", { name: "Review windows" });
    await expect(reviews).toBeHidden();
    await page.evaluate(() => (window as any).__worksAgentsFixture.reviewWindow(4000));
    await expect(reviews).toBeVisible();
    const row = reviews.locator('.roster-row[data-review-session-id="s-review"]');
    await expect(row.locator("h3")).toHaveText("Uta");
    await expect(row.locator(".roster-purpose")).toHaveText("Review · Issue #4000");
    await expect(row.locator(".roster-state")).toHaveText("Reviewing #4000");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 3 / Team 3");
    const button = await row.locator("button").elementHandle();
    await button.focus();
    await page.evaluate(() => (window as any).__worksAgentsFixture.updateReview(4001, 1));
    await expect(row.locator(".roster-state")).toHaveText("Reviewing #4001");
    expect(await button.evaluate(node => document.activeElement === node)).toBe(true);
    await page.evaluate(() => (window as any).__worksAgentsFixture.updateReview(4000, 2));
    await expect(row).toHaveAttribute("data-runtime-incarnation", "2");
    expect(await button.evaluate(node => node.isConnected)).toBe(false);
    await expect(row.locator("button")).not.toBeFocused();
    await page.evaluate(() => (window as any).__worksAgentsFixture.echoInputForWorks());
    for (const width of [1440, 400]) {
      await page.setViewportSize({ width, height: 1000 });
      await expect(row.locator(".roster-implementers")).toHaveText("Implemented by Aster");
      const open = row.getByRole("button", { name: "Open Uta review terminal" });
      await open.focus(); await open.press("Enter");
      await expect(main(page)).toHaveAttribute("data-surface", "works");
      await expect(full(page).locator(".works-full-name")).toHaveText("Uta");
      const native = full(page).locator(".xterm");
      await expect(native).toHaveCount(1);
      if (width === 1440) await native.evaluate(node => { (window as any).__reviewNative = node; });
      expect(await native.evaluate(node => node === (window as any).__reviewNative)).toBe(true);
      await page.evaluate(() => (window as any).__worksAgentsFixture.output("review-window", "Review output\r\n"));
      await expect.poll(() => page.evaluate(() => window.__gwtTerminalTestApi!.bufferText("review-window"))).toContain("Review output");
      await full(page).locator(".xterm-helper-textarea").press("r");
      expect((await sent(page)).some(message => message.kind === "terminal_input" && message.id === "review-window" && message.data === "r")).toBe(true);
      const name = full(page).getByRole("button", { name: "View Uta in Agents" });
      await name.focus(); await name.press("Space");
      await expect(main(page)).toHaveAttribute("data-surface", "agents");
      await expect(roster(page).getByRole("tab", { name: "Team", exact: true })).toHaveAttribute("aria-selected", "true");
      await expect(open).toBeFocused();
      await expectNoHorizontalOverflow(page, ".agents-surface:not(.agents-surface--preview)");
      await page.screenshot({ path: info.outputPath(`review-navigation-${width}.png`) });
    }
    await expectNoHorizontalOverflow(page, ".agents-surface:not(.agents-surface--preview)");
    await page.screenshot({ path: info.outputPath("issue-7035-review-windows.png") });
    await page.evaluate(() => (window as any).__worksAgentsFixture.bindReviewer());
    await expect(reviews).toBeHidden();
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 3 / Team 3");
    const reviewer = roster(page).locator('.roster-row[data-member-id="m-idle"] .roster-purpose');
    await expect(reviewer).toContainText("Review · Issue #4000");
    await reviewer.click();
    await expect(full(page).locator(".xterm")).toHaveCount(1);
    await full(page).getByRole("button", { name: "View Cedar in Agents" }).click();
    await expect(roster(page).locator(".roster-detail h3")).toHaveText("Cedar");
    await page.evaluate(() => (window as any).__worksAgentsFixture.census(["pm-window", "agent-one"]));
    await expect(reviews).toBeHidden();
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 1 / Team 3");
  });

  test("Works PM status shows the next trigger and requested action", async ({ page }, info) => {
    const row = workRow(page, "pm-window");
    for (const width of [1440, 400]) {
      await page.setViewportSize({ width, height: 1000 });
      const next = row.getByText("Next Scan queue", { exact: true });
      const action = row.getByText("User action Confirm scope", { exact: true });
      await action.scrollIntoViewIfNeeded();
      await expect(next).toBeInViewport({ ratio: 1 });
      await expect(action).toBeInViewport({ ratio: 1 });
      await expectNoHorizontalOverflow(page, ".works-surface:not(.works-surface--preview)");
      await page.screenshot({ path: info.outputPath(`works-pm-status-${width}.png`) });
    }
  });

  test("Issue #4777 links the PM in Works to its own Agents row and back", async ({ page }, info) => {
    for (const width of [1440, 400]) {
      await page.setViewportSize({ width, height: 1000 });
      const source = width === 1440 ? workRow(page, "pm-window") : full(page);
      await source.getByRole("button", { name: "View Yuu in Agents" }).press("Enter");
      const pm = roster(page).getByRole("group", { name: "Project Manager", exact: true });
      await expect(pm.locator(".roster-pm-name")).toHaveText("Yuu");
      const open = pm.getByRole("button", { name: "View Yuu in Monitor" });
      await expect(open).toBeFocused();
      await expectNoHorizontalOverflow(page, ".agents-surface:not(.agents-surface--preview)");
      await page.screenshot({ path: info.outputPath(`pm-navigation-${width}.png`) });
      await open.press("Space");
      await expect(main(page)).toHaveAttribute("data-surface", "works");
      await expect(full(page).locator(".work-name")).toHaveText("Yuu");
      await expect(full(page).locator('.works-terminal[data-window-id="pm-window"] .xterm')).toHaveCount(1);
    }
    await full(page).getByRole("button", { name: "View Yuu in Agents" }).click();
    await roster(page).getByRole("button", { name: "Open PM terminal" }).click();
    await expect(main(page)).toHaveAttribute("data-surface", "pm");
  });

  test("PM-first list opens the same native terminal, passes Esc and links exact current members", async ({ page }, info) => {
    await expect(works(page).locator(".work-row")).toHaveCount(3);
    expect(await works(page).locator(".work-row").evaluateAll(rows => rows.map(row => (row as HTMLElement).dataset.windowId))).toEqual(["pm-window", "agent-one", "agent-two"]);
    await expect(workRow(page, "pm-window").locator(".work-name")).toHaveText("Yuu");
    await expect(workRow(page, "pm-window").locator(".window-role-badge")).toHaveText("PM");
    await expect(workRow(page, "pm-window").locator(".work-member")).toHaveCount(0);
    for (const [state, count] of [["running", "3"], ["block", "1"], ["idle", "0"], ["error", "0"]]) await expect(works(page).locator(`[data-count="${state}"]`)).toHaveText(count);
    await expect(page.locator(".agents-grid, .agent-tile, .agents-tabs")).toHaveCount(0);
    await expect(page.getByRole("spinbutton", { name: "Agent columns" })).toHaveCount(0);
    await expect(works(page).locator('[data-metric="today-input"]')).toHaveText("—");
    await expect(works(page).locator('[data-metric="today-cache"]')).toHaveText("—");
    await expect(works(page).locator('[data-metric="today-output"]')).toHaveText("—");
    await expect(works(page).locator('[data-metric="today-cost"]')).toHaveCount(0);
    await expect(works(page).locator('[data-metric="today-landed"]')).toHaveText("0");
    await expect(works(page).locator('[data-availability="today"]')).toContainText("No data");
    await expect(works(page).locator('[data-availability="fleet"]')).toContainText("No data");
    await expect(works(page).locator(".works-source-note")).toHaveCount(0);
    await expect(works(page).locator(".works-fleet svg")).toHaveAttribute("aria-label", /5-minute average, last 25 minutes/);
    await expect(works(page).locator(".works-fleet svg")).toHaveAttribute("data-known-count", "0");
    await expect(workRow(page, "agent-one").locator(".work-stats")).toContainText("Context remaining");
    await expect(workRow(page, "agent-one").locator(".work-stats")).toContainText("Verification");
    await expect(workRow(page, "agent-one").locator(".work-stats")).toContainText("Last action");
    await expect(works(page).locator('.work-runtime-cache[data-window-id="agent-one"]')).toHaveAttribute("inert", "");
    await expect(works(page).locator('.work-runtime-cache[data-window-id="agent-one"]')).toHaveAttribute("aria-hidden", "true");
    await expect(works(page).locator('.work-runtime-cache[data-window-id="agent-one"] .xterm')).toHaveCount(1);
    await works(page).locator('.work-runtime-cache[data-window-id="agent-one"] .xterm').evaluate(node => { (window as any).__worksNativeTerminal = node; });
    await page.evaluate(() => (window as any).__worksAgentsFixture.output("agent-one", "discarded line\r\n<span>literal</span>\r\n\u001b[32mgreen line\u001b[0m\r\nfinal line\r\n"));
    const tail = workRow(page, "agent-one").locator(".work-tail .terminal-text-preview");
    await expect(tail).toHaveText("<span>literal</span>\ngreen line\nfinal line", { useInnerText: false });
    await expect(tail.locator("span")).toHaveCount(0);
    await page.evaluate(() => {
      (window as any).__worksAgentsFixture.output("pm-window", "Project supervision\r\nReviewing current work\r\nWaiting for agent updates\r\n");
      (window as any).__worksAgentsFixture.output("agent-two", "Reading the assigned issue\r\nChanges saved\r\nWaiting for input\r\n");
    });
    await expect(workRow(page, "pm-window").locator(".work-tail .terminal-text-preview")).toHaveText("Project supervision\nReviewing current work\nWaiting for agent updates");
    await expect(workRow(page, "agent-two").locator(".work-tail .terminal-text-preview")).toHaveText("Reading the assigned issue\nChanges saved\nWaiting for input");
    await page.evaluate(() => {
      const target = document.querySelector('.works-surface:not(.works-surface--preview)')!;
      const row = target.querySelector('[data-window-id="agent-one"].work-row')!;
      const probe = { active: true, frames: 0, empty: [] as string[], row,
        output: row.querySelector(".terminal-text-preview"),
        terminal: target.querySelector('.work-runtime-cache[data-window-id="agent-one"] .xterm') };
      (window as any).__worksReactivationProbe = probe;
      const sample = () => {
        if (!probe.active) return;
        if ((target as HTMLElement).getClientRects().length && !(target as HTMLElement).hidden) {
          probe.frames++;
          const current = target.querySelector('[data-window-id="agent-one"].work-row');
          if (!current?.textContent?.includes("Aster")
            || !current.querySelector(".terminal-text-preview")?.textContent?.includes("final line")) probe.empty.push("missing live output");
        }
        requestAnimationFrame(sample);
      };
      requestAnimationFrame(sample);
    });
    for (let turn = 0; turn < 3; turn++) {
      await openRail(page, "agents");
      await openRail(page, "works");
      await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    }
    const continuity = await page.evaluate(() => {
      const probe = (window as any).__worksReactivationProbe; probe.active = false;
      const target = document.querySelector('.works-surface:not(.works-surface--preview)')!;
      return { frames: probe.frames, empty: probe.empty,
        sameRow: target.querySelector('[data-window-id="agent-one"].work-row') === probe.row,
        sameOutput: target.querySelector('[data-window-id="agent-one"] .terminal-text-preview') === probe.output,
        sameTerminal: target.querySelector('.work-runtime-cache[data-window-id="agent-one"] .xterm') === probe.terminal };
    });
    expect(continuity.frames).toBeGreaterThan(0);
    expect(continuity.empty).toEqual([]);
    expect(continuity.sameRow && continuity.sameOutput && continuity.sameTerminal).toBe(true);
    await info.attach("works-reactivation-frames", { body: JSON.stringify(continuity), contentType: "application/json" });
    await page.screenshot({ path: info.outputPath("works-approved-list.png") });

    await workRow(page, "agent-one").focus(); await page.keyboard.press("Enter");
    await expect(full(page)).toBeVisible();
    expect(await full(page).locator(".xterm").evaluate(node => node === (window as any).__worksNativeTerminal)).toBe(true);
    const input = full(page).locator(".xterm-helper-textarea"); await input.focus();
    await input.press("Escape"); await input.press("q");
    await expect.poll(async () => (await sent(page)).some(message => message.kind === "terminal_input" && message.id === "agent-one" && message.data === "\u001b")).toBe(true);
    await expect.poll(async () => (await sent(page)).some(message => message.kind === "terminal_input" && message.id === "agent-one" && message.data === "q")).toBe(true);
    await expect(full(page)).toBeVisible();
    await expect(full(page).locator("input, form, [data-action='close']")).toHaveCount(0);
    await expect(full(page).getByRole("button", { name: "Stop agent…" })).toBeEnabled();
    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await expect(workRow(page, "agent-one")).toBeFocused();
    expect(await works(page).locator('.work-runtime-cache[data-window-id="agent-one"] .xterm').evaluate(node => node === (window as any).__worksNativeTerminal)).toBe(true);
    await page.keyboard.press("Space"); await expect(full(page)).toBeVisible();
    await full(page).getByRole("button", { name: "Previous work" }).click();
    await expect(full(page).locator(".works-full-name .work-name")).toHaveText("Yuu");
    await expect(full(page).locator(".works-full-name .window-role-badge")).toHaveText("PM");
    await full(page).getByRole("button", { name: "Next work" }).click();
    await expect(full(page).locator(".works-full-name")).toHaveText("Aster");
    await page.screenshot({ path: info.outputPath("works-native-terminal.png") });
    await full(page).getByRole("button", { name: "View Aster in Agents" }).press("Enter");
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await expect(roster(page).locator('.roster-row[data-member-id="m-one"]')).toHaveAttribute("aria-selected", "true");
    await roster(page).locator('.roster-row[data-member-id="m-one"] .roster-current').press("Enter");
    await expect(main(page)).toHaveAttribute("data-surface", "works");
    expect(await full(page).locator(".xterm").evaluate(node => node === (window as any).__worksNativeTerminal)).toBe(true);
    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await workRow(page, "agent-one").getByRole("button", { name: "View Aster in Agents" }).press("Enter");
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    const purpose = roster(page).locator('.roster-row[data-member-id="m-one"] .roster-purpose');
    await purpose.focus();
    await purpose.evaluate(node => { (window as any).__focusedRosterPurpose = node; });
    await page.evaluate(() => (window as any).__worksAgentsFixture.workspaceTitle("Updated purpose before Enter"));
    await expect(purpose).toHaveText("Updated purpose before Enter");
    expect(await purpose.evaluate(node => node === (window as any).__focusedRosterPurpose)).toBe(true);
    await expect(purpose).toBeFocused();
    await purpose.press("Enter");
    await expect(main(page)).toHaveAttribute("data-surface", "works");
    await expect(full(page).locator(".works-full-name")).toHaveText("Aster");

    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await workRow(page, "agent-one").getByRole("button", { name: "View Aster in Agents" }).press("Enter");
    const now = roster(page).locator(".roster-now button");
    await now.focus();
    await now.evaluate(node => { (window as any).__focusedRosterNow = node; });
    await page.keyboard.down("Space");
    await page.evaluate(() => (window as any).__worksAgentsFixture.workspaceTitle("Updated current work while Space held"));
    await expect(now).toContainText("Updated current work while Space held");
    expect(await now.evaluate(node => node === (window as any).__focusedRosterNow)).toBe(true);
    await expect(now).toBeFocused();
    await page.keyboard.up("Space");
    await expect(main(page)).toHaveAttribute("data-surface", "works");
    expect(await full(page).locator(".xterm").evaluate(node => node === (window as any).__worksNativeTerminal)).toBe(true);

    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await workRow(page, "agent-one").getByRole("button", { name: "View Aster in Agents" }).press("Enter");
    const terminalAction = roster(page).getByRole("button", { name: "Open terminal in Monitor", exact: true });
    await terminalAction.focus();
    await page.keyboard.down("Space");
    await page.evaluate(() => (window as any).__worksAgentsFixture.workspaceTitle("Updated before opening terminal"));
    await expect(now).toContainText("Updated before opening terminal");
    await expect(terminalAction).toBeFocused();
    await page.keyboard.up("Space");
    await expect(main(page)).toHaveAttribute("data-surface", "works");
    expect(await full(page).locator(".xterm").evaluate(node => node === (window as any).__worksNativeTerminal)).toBe(true);

    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await workRow(page, "agent-one").getByRole("button", { name: "View Aster in Agents" }).press("Enter");
    const memberOrder = () => roster(page).locator(".roster-row").evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.memberId));
    await page.evaluate(() => (window as any).__worksAgentsFixture.reorderMembers(["m-two", "m-one", "m-idle"]));
    await expect.poll(memberOrder).toEqual(["m-two", "m-one", "m-idle"]);
    await purpose.focus();
    await page.keyboard.down("Space");
    await page.evaluate(() => (window as any).__worksAgentsFixture.reorderMembers(["m-one", "m-two", "m-idle"]));
    await expect.poll(memberOrder).toEqual(["m-one", "m-two", "m-idle"]);
    expect(await purpose.evaluate(node => node === (window as any).__focusedRosterPurpose)).toBe(true);
    await expect(purpose).toBeFocused();
    await page.keyboard.up("Space");
    await expect(main(page)).toHaveAttribute("data-surface", "works");
    await expect(full(page).locator(".works-full-name")).toHaveText("Aster");
    expect(await full(page).locator(".xterm").evaluate(node => node === (window as any).__worksNativeTerminal)).toBe(true);
    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    for (const [state, label] of [["idle", "Idle"], ["error", "Error"], ["waiting", "Waiting"]]) {
      await page.evaluate(status => (window as any).__worksAgentsFixture.status("agent-two", status), state);
      await expect(workRow(page, "agent-two").locator(".work-state")).toHaveText(label);
      expect(await workRow(page, "agent-two").locator(".work-spark").evaluate(node => getComputedStyle(node).color))
        .toBe(await workRow(page, "agent-two").locator(".work-state").evaluate(node => getComputedStyle(node).color));
      await expect(works(page).locator(`[data-count="${state === "waiting" ? "block" : state}"]`)).toHaveText("1");
    }
    for (const state of ["unavailable", "partial"]) {
      await page.evaluate(state => (window as any).__worksAgentsFixture.usage(state), state);
      await expect(works(page).locator('[data-availability="today"]')).toHaveAttribute("data-state", state);
      await expect(works(page).locator('[data-availability="fleet"]')).toHaveAttribute("data-state", state);
      await expect(works(page).locator('[data-availability="today"]')).toContainText(state === "unavailable"
        ? "Fixture transcript cannot be read" : "incomplete");
      await expect(works(page).locator('[data-metric="today-total"]')).toHaveText("—");
      await expect(works(page).locator('[data-metric="fleet-now"]')).toHaveText("—");
    }
    await page.evaluate(() => (window as any).__worksAgentsFixture.usage());
    await expect(works(page).locator('[data-availability="today"]')).toHaveAttribute("data-state", "measured");
    await expect(works(page).locator('[data-availability="fleet"]')).toHaveAttribute("data-state", "measured");
    await expect(works(page).locator('[data-metric="today-input"]')).toHaveText("0");
    await expect(works(page).locator('[data-metric="fleet-now"]')).toHaveText("0");
    await expect(works(page).locator(".works-fleet svg")).toHaveAttribute("data-known-count", "25");
    await expect(workRow(page, "agent-one").locator('[data-stat="context"]')).toHaveText("0%");
    await page.screenshot({ path: info.outputPath("works-measured-zero.png") });
  });

  test("SPEC 5016 AC-16 an equal usage push leaves Works and Agents untouched", async ({ page }, info) => {
    const metric = works(page).locator('[data-metric="today-input"]');
    await page.evaluate(() => (window as any).__worksAgentsFixture.usage("measured", 3, [0, 0], true));
    await expect(metric).toHaveText("9");
    await openRail(page, "agents");
    await expect(roster(page)).toBeVisible();
    // Opening Agents requests its own readbacks; start counting after two quiet frames.
    await expect.poll(() => page.evaluate(() => new Promise<number>(resolve => {
      let mutations = 0;
      const observer = new MutationObserver(records => { mutations += records.length; });
      observer.observe(document.querySelector('[aria-label="Main pane"]')!, { childList: true, subtree: true, characterData: true, attributes: true });
      requestAnimationFrame(() => requestAnimationFrame(() => { observer.disconnect(); resolve(mutations); }));
    }))).toBe(0);
    await page.evaluate(() => {
      const state = { mutations: 0, observer: null as MutationObserver | null };
      state.observer = new MutationObserver(records => { state.mutations += records.length; });
      state.observer.observe(document.querySelector('[aria-label="Main pane"]')!, { childList: true, subtree: true, characterData: true, attributes: true });
      (window as any).__equalUsageObservation = state;
    });
    // The injected push is received synchronously; two frames cover its batched render.
    await page.evaluate(() => (window as any).__worksAgentsFixture.usage("measured", 3, [0, 0], true));
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const equal = await page.evaluate(() => { const state = (window as any).__equalUsageObservation; state.observer.disconnect(); return state.mutations; });
    expect(equal, "an equal usage push must not re-render the Agents roster").toBe(0);
    await openRail(page, "works");
    await page.evaluate(() => (window as any).__worksAgentsFixture.usage("measured", 4, [0, 0], true));
    await expect(metric).toHaveText("12");
    await page.screenshot({ path: info.outputPath("works-equal-usage.png") });
  });

  test("telemetry updates retain native host focus and unchanged SVG children", async ({ page }, info) => {
    await page.evaluate(() => (window as any).__worksAgentsFixture.usage());
    const metric = works(page).locator('[data-metric="today-input"]');
    await expect(metric).toHaveText("0");
    await expect(works(page).locator(".works-fleet svg")).toHaveAttribute("data-known-count", "25");
    await workRow(page, "agent-one").focus(); await page.keyboard.press("Enter");
    const input = full(page).locator(".xterm-helper-textarea"); await input.focus();
    await full(page).locator(".works-terminal-host").evaluate(host => {
      const root = host.firstElementChild, terminal = host.querySelector(".xterm");
      const input = host.querySelector(".xterm-helper-textarea");
      const surface = host.closest(".works-surface")!;
      const svgs = [...surface.querySelectorAll(".works-fleet svg, .work-spark")];
      const observation = { host, root, terminal, input, svgs, removedHosts: 0, svgMutations: 0,
        observers: [] as MutationObserver[] };
      const native = new MutationObserver(records => {
        for (const record of records) if ([...record.removedNodes].includes(root!)) observation.removedHosts++;
      });
      native.observe(host, { childList: true }); observation.observers.push(native);
      for (const svg of svgs) {
        const observer = new MutationObserver(records => {
          for (const record of records) observation.svgMutations += record.addedNodes.length + record.removedNodes.length;
        });
        observer.observe(svg, { childList: true, subtree: true }); observation.observers.push(observer);
      }
      (window as any).__telemetryObservation = observation;
    });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Performance.enable");
    const before = await cdp.send("Performance.getMetrics");
    for (let tick = 1; tick <= 20; tick++) {
      const previous = await metric.textContent();
      await page.evaluate(tick => (window as any).__worksAgentsFixture.usage("measured", tick), tick);
      await expect(metric).not.toHaveText(previous!);
    }
    const observation = await full(page).locator(".works-terminal-host").evaluate(host => {
      const state = (window as any).__telemetryObservation;
      state.observers.forEach((observer: MutationObserver) => observer.disconnect());
      return { sameHost: host === state.host, sameRoot: host.firstElementChild === state.root,
        sameTerminal: host.querySelector(".xterm") === state.terminal,
        sameSvgs: state.svgs.every((svg: Element) => svg.isConnected),
        focused: document.activeElement === state.input, removedHosts: state.removedHosts, svgMutations: state.svgMutations };
    });
    expect(observation).toEqual({ sameHost: true, sameRoot: true, sameTerminal: true, sameSvgs: true,
      focused: true, removedHosts: 0, svgMutations: 0 });
    await info.attach("renderer-telemetry-observation", { contentType: "application/json",
      body: JSON.stringify({ scope: "Chromium renderer metrics only; excludes native GUI CPU/RSS", updates: 20,
        observation, before, after: await cdp.send("Performance.getMetrics") }) });
    await cdp.detach();
    await full(page).locator(".works-full-header").evaluate(target => {
      (window as any).__gwtAttachmentUploader = async ({ file }: { file: File }) => ({
        upload_id: "telemetry-upload", filename: file.name, mime_type: file.type, size: file.size,
      });
      const transfer = new DataTransfer();
      transfer.items.add(new File(["fixture contents"], "fixture.txt", { type: "text/plain" }));
      target.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: transfer }));
      target.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: transfer }));
    });
    await expect.poll(async () => (await sent(page)).filter(message =>
      message.kind === "attach_files" && message.id === "agent-one")).toHaveLength(1);
    await page.evaluate(() => (window as any).__worksAgentsFixture.attachmentProgress());
    await expect(full(page).locator(".attachment-progress")).toContainText("Staging");
    await page.evaluate(() => (window as any).__worksAgentsFixture.remountInKanban());
    await expect(page.locator('.agent-kanban-root[data-board-id="telemetry-kanban"]')).toBeAttached();
    await page.evaluate(() => (window as any).__worksAgentsFixture.usage("measured", 21));
    await expect.poll(() => full(page).locator(".works-terminal-host").evaluate(host => {
      const state = (window as any).__telemetryObservation;
      return host.firstElementChild === state.root && host.querySelector(".xterm") === state.terminal
        && !!host.querySelector(".attachment-progress");
    })).toBe(true);
    await full(page).locator(".xterm-helper-textarea").press("k");
    await expect.poll(async () => (await sent(page)).some(message =>
      message.kind === "terminal_input" && message.id === "agent-one" && message.data === "k")).toBe(true);
    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await page.screenshot({ path: info.outputPath("works-telemetry-preserved.png") });
  });

  test("saved Works output lines preserve raw text, readonly mirrors and native controls", async ({ page }, info) => {
    // Keep each source line short enough for the narrow split terminal grid;
    // the preview intentionally preserves parsed visual wraps, not source rows.
    const lines = ["body01", "body02", "body03", "body04", "body05", "body06", "body07", "body08", "<x>raw", "footer", "> input", "last"];
    const output = async () => page.evaluate(text => (window as any).__worksAgentsFixture.output("agent-one", `\u001b[2J\u001b[H${text}\r\n`), lines.join("\r\n"));
    const tail = () => page.locator('.works-surface:not(.works-surface--preview) .work-row[data-window-id="agent-one"] .terminal-text-preview');
    const expectLines = async (count: number, mirror = false) => {
      const surfaces = page.locator(mirror ? ".works-surface" : ".works-surface:not(.works-surface--preview)");
      await expect(surfaces).toHaveCount(mirror ? 2 : 1);
      for (const surface of await surfaces.all()) {
        await expect(surface).toHaveCSS("--works-preview-lines", String(count));
        await expect(surface.locator('.work-row[data-window-id="agent-one"] .terminal-text-preview'))
          .toHaveText(lines.slice(-count).join("\n"), { useInnerText: false });
        await expect(surface.locator('.work-row[data-window-id="agent-one"] .terminal-text-preview x')).toHaveCount(0);
        await expect(surface.locator(".work-row")).toHaveCount(3);
        await expect(surface.locator(".works-counts [data-count]")).toHaveCount(4);
        await expect(surface.locator(".works-today [data-metric]")).toHaveCount(5);
        await expect(surface.locator(".works-fleet svg")).toHaveAttribute("data-known-count", "0");
        await expect(surface.locator('.work-row[data-window-id="agent-one"] .work-stats [data-stat]')).toHaveCount(8);
      }
    };
    await output(); await expectLines(3);
    await works(page).locator('.work-runtime-cache[data-window-id="agent-one"] .xterm').evaluate(node => {
      (window as any).__worksLineTerminal = node;
    });
    await openRail(page, "settings");
    await page.locator('[data-settings-tab="work"]').click();
    const input = page.getByRole("spinbutton", { name: "Monitor output lines", exact: true });
    await expect(input).toHaveValue("3");
    for (const count of [5, 10]) {
      await input.fill(String(count)); await input.press("Tab");
      await expect(page.locator('[data-role="system-settings-status"]')).toContainText("Saved system settings");
      await openRail(page, "works"); await expectLines(count);
      expect(await works(page).locator('.work-runtime-cache[data-window-id="agent-one"] .xterm')
        .evaluate(node => node === (window as any).__worksLineTerminal)).toBe(true);
      await openRail(page, "settings");
    }
    await page.screenshot({ path: info.outputPath("settings-works-output-lines.png") });
    const saves = (await sent(page)).filter(message => message.kind === "update_system_settings").length;
    await input.fill("2"); await input.press("Tab");
    await expect(page.locator('[data-role="system-settings-status"]')).toContainText("whole number from 3 to 10");
    expect((await sent(page)).filter(message => message.kind === "update_system_settings")).toHaveLength(saves);
    await openRail(page, "works"); await expectLines(10);
    await tail().click();
    await tail().evaluate(node => {
      const range = document.createRange(); range.selectNodeContents(node);
      const selection = window.getSelection()!; selection.removeAllRanges(); selection.addRange(range);
    });
    await tail().hover(); await page.mouse.wheel(200, 0);
    await expect(full(page)).toBeHidden();
    await page.getByRole("button", { name: "Split view", exact: true }).click();
    await page.getByRole("combobox", { name: "Right pane surface" }).selectOption("works");
    await expectLines(10, true);
    await page.setViewportSize({ width: 400, height: 1000 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
    await expectLines(10, true);
    const graphLabels = await page.locator(".works-surface .work-side small").evaluateAll(nodes => nodes.map(node => {
      const style = getComputedStyle(node);
      return { height: node.getBoundingClientRect().height, line: parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.5 };
    }));
    for (const label of graphLabels) expect(label.height, "graph explanation remains readable in each narrow split pane").toBeLessThanOrEqual(label.line * 4);
    for (const surface of await page.locator(".works-surface").all()) {
      await surface.locator('.work-row[data-window-id="agent-one"]').scrollIntoViewIfNeeded();
    }
    await page.screenshot({ path: info.outputPath("works-output-lines-split-400.png") });
    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.reload(); await openRail(page, "works"); await output(); await expectLines(10);
    await workRow(page, "agent-one").getByRole("button", { name: "Open terminal" }).click();
    await expect(full(page)).toBeVisible();
    const nativeInput = full(page).locator(".xterm-helper-textarea");
    await nativeInput.press("Escape"); await nativeInput.press("q");
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "terminal_input" && message.id === "agent-one").map(message => message.data))
      .toEqual(expect.arrayContaining(["\u001b", "q"]));
    await full(page).getByRole("button", { name: "Previous work" }).click();
    await expect(full(page).locator(".works-full-name .window-role-badge")).toHaveText("PM");
    await full(page).getByRole("button", { name: "Next work" }).click();
    await expect(full(page).locator(".works-full-name")).toHaveText("Aster");
    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await expectLines(10);
    await page.screenshot({ path: info.outputPath("works-output-lines-10.png") });
  });

  test("Project assignments retain focused buttons across additions and removals and release them on disposal", async ({ page }) => {
    const result = await page.evaluate(async () => {
      const load = (path: string) => import(path);
      const { createAgentsSurface } = await load("/agents-surface.js");
      const { createUiStateStore } = await load("/ui-state-store.js");
      const frames = new Set<() => void>();
      const options = { scheduleFrame(fn: () => void) { frames.add(fn); return () => frames.delete(fn); } };
      const foreign = { project_key: "other", project_name: "Beta", session_id: "remote" };
      const local = { project_key: "here", project_name: "Alpha", session_id: "s1" };
      const member = { member_id: "one", name: "One", assignment: { session_id: "s1" } };
      const roster = (active_assignments: typeof local[]) => ({ project_key: "here", revision: 1, members: [{ ...member, active_assignments }] });
      const rosterModel = createUiStateStore(roster([foreign]), options);
      const activityModel = createUiStateStore({ agents: [{ window_id: "w", session_id: "s1", runtime_incarnation: 4 }], count: 1 }, options);
      const windowCatalogModel = createUiStateStore({ catalog: { appState: { tabs: [{ workspace: {
        windows: [{ id: "w", session_id: "s1", agent_member_id: "one" }],
      } }] } } }, options);
      const actions: string[] = [];
      const surface = createAgentsSurface({ document, rosterModel, activityModel, windowCatalogModel,
        onOpenWork: ({ session_id }: { session_id: string }) => actions.push(session_id),
        onNavigateProject: (project: string) => actions.push(project) });
      document.body.append(surface.element);
      surface.setView("ledger");
      const button = (key: string) => surface.element.querySelector(`[data-assignment-project="${key}"]`);
      const original = button("other");
      original.focus();
      const update = (items: typeof local[]) => {
        rosterModel.update(() => roster(items));
        for (const frame of [...frames]) { frames.delete(frame); frame(); }
        return original === button("other") && document.activeElement === original;
      };
      const added = update([local, foreign]);
      button("here").click();
      const removed = update([foreign]);
      button("other").click();

      const terminal = surface.element.querySelector(".roster-open");
      activityModel.update(() => ({ agents: [{ window_id: "w", session_id: "s1", runtime_incarnation: 5 }], count: 1 }));
      terminal.click(); // The old button must reject the successor even before the frame runs.
      for (const frame of [...frames]) { frames.delete(frame); frame(); }
      const successor = surface.element.querySelector(".roster-open");
      const replaced = !terminal.isConnected && successor.isConnected;
      successor.click();
      surface.dispose();
      const released = !successor.isConnected && !surface.element.querySelector(".roster-actions");
      rosterModel.update(() => roster([]));
      activityModel.update(() => ({ agents: [], count: 0 }));
      windowCatalogModel.update(() => ({ catalog: { appState: {} } }));
      const left = surface.element.querySelectorAll("[data-assignment-project]").length;
      surface.element.remove();
      return { added, removed, actions, replaced, released, left, pending: frames.size };
    });
    expect(result).toEqual({ added: true, removed: true, actions: ["s1", "other", "s1"], replaced: true, released: true, left: 0, pending: 0 });
  });

  test("Assignment history retains updated sessions and clears activity notices on disposal", async ({ page }) => {
    const result = await page.evaluate(async () => {
      const load = (path: string) => import(path);
      const { createAgentsSurface } = await load("/agents-surface.js");
      const { createUiStateStore } = await load("/ui-state-store.js");
      const member = { member_id: "one", name: "One", traits: { dedicated_pm: true }, assignment: { session_id: "s1" }, history: [{ session_id: "past", title: "Earlier" }] };
      const rosterModel = createUiStateStore({ revision: 1, members: [member] });
      const activityModel = createUiStateStore({ agents: [], count: 0 });
      const windowCatalogModel = createUiStateStore({ catalog: { appState: {} } });
      const surface = createAgentsSurface({ document, rosterModel, activityModel, windowCatalogModel });
      document.body.append(surface.element);
      surface.setView("ledger");
      const row = () => surface.element.querySelector(".roster-history li");
      const original = row();
      const heading = surface.element.querySelector(".roster-detail-heading h3");
      const id = surface.element.querySelector(".roster-member-id");
      const reasoning = surface.element.querySelector("[data-effective-reasoning]");
      const defaultShown = reasoning.getBoundingClientRect().height > 0 && reasoning.textContent === "Reasoning at launch: tool default.";
      const visible = heading.textContent === "One" && id.title === "one" && id.getBoundingClientRect().height > 0;
      rosterModel.update(() => ({ revision: 2, members: [{ ...member, name: "Two", traits: { dedicated_pm: true, reasoning_level: "high" }, history: [{ ...member.history[0], title: "Updated" }] }] }));
      surface.sync();
      const retained = original === row() && row().textContent.includes("Updated")
        && defaultShown && reasoning.isConnected && reasoning.textContent === "Reasoning at launch: High, from Traits."
        && visible && heading.isConnected && heading.textContent === "Two";
      const notice = () => surface.element.querySelector(".roster-detail p.roster-description");
      surface.setView("project");
      const activity = (count: number | null) => {
        activityModel.update(() => ({ agents: [], count }));
        surface.sync();
        return notice();
      };
      const first = activity(null);
      const ordered = first.getBoundingClientRect().height > 0 && first.textContent === "Activity unavailable"
        && first.parentElement.previousElementSibling.matches(".roster-plans")
        && first.parentElement.nextElementSibling.matches(".roster-history");
      surface.sync();
      const stable = first === notice();
      const recovered = activity(0) === null;
      const restored = activity(null)?.textContent;
      surface.dispose();
      const cleared = row() === null && notice() === null && !heading.isConnected && !id.isConnected && !reasoning.isConnected;
      surface.element.remove();
      return { retained, ordered, stable, recovered, restored, cleared };
    });
    expect(result).toEqual({ retained: true, ordered: true, stable: true, recovered: true, restored: "Activity unavailable", cleared: true });
  });

  test("Team metrics and Past retain cells and release contents and subscriptions on disposal", async ({ page }) => {
    const result = await page.evaluate(async () => {
      const load = (path: string) => import(path);
      const { createAgentsSurface } = await load("/agents-surface.js");
      const { createUiStateStore } = await load("/ui-state-store.js");
      const frames = new Set<() => void>();
      const options = { scheduleFrame(fn: () => void) { frames.add(fn); return () => frames.delete(fn); } };
      const author = { session_id: "previous", name: "Author", post_count: 1 };
      const member = { member_id: "one", name: "One" };
      const rosterModel = createUiStateStore({ revision: 1, members: [member], past_contributors: [author] }, options);
      const activityModel = createUiStateStore({ agents: [], count: 0 }, options);
      const windowCatalogModel = createUiStateStore({ catalog: { appState: {} } }, options);
      const surface = createAgentsSurface({ document, rosterModel, activityModel, windowCatalogModel });
      const panel = surface.element.querySelector(".roster-past");
      const row = panel.querySelector("tbody tr");
      const cells = () => [...surface.element.querySelectorAll(".roster-detail .roster-stat b")];
      const original = cells();
      const missing = original.map(cell => cell.textContent);
      rosterModel.update((state: object) => ({ ...state, revision: 2,
        members: [{ ...member, issue_count: 3, landed_count: 0, active_seconds: 7200, tokens: 5000 }],
        past_contributors: [{ ...author, post_count: 2 }] }));
      for (const frame of [...frames]) { frames.delete(frame); frame(); }
      const measured = cells().map(cell => cell.textContent);
      const retained = original.every((cell, index) => cell === cells()[index]) && row === panel.querySelector("tbody tr") && row.lastElementChild.textContent === "2";
      surface.dispose();
      rosterModel.update(() => ({ members: [] }));
      activityModel.update(() => ({ agents: [], count: null }));
      windowCatalogModel.update(() => ({ catalog: { appState: {} } }));
      return { missing, measured, retained, children: panel.childElementCount, pending: frames.size,
        stats: surface.element.querySelectorAll(".roster-stats").length };
    });
    expect(result).toEqual({ missing: Array(4).fill("Not measured"), measured: ["3", "0", "2h", "5K"],
      retained: true, children: 0, pending: 0, stats: 0 });
  });

  test("Team/Past, revision readback, idle-safe links and 400px layouts retain the approved roster", async ({ page }, info) => {
    await openRail(page, "agents");
    await expect(roster(page).getByRole("tab", { name: "Team", exact: true })).toHaveAttribute("aria-selected", "true");
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(roster(page).locator(".roster-count")).toHaveText("3");
    await expect(roster(page).locator(".roster-capacity-value")).toHaveText("3");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Recommended capacity 6");
    await expect(roster(page).locator(".roster-detail .roster-stat")).toHaveCount(4);
    // Issue #7647 AC-3: a member has no tool, model or reasoning of its own.
    await expect(roster(page).locator(".roster-detail-heading")).toContainText("Member since 2026-10-20");
    await expect(roster(page).locator(".roster-detail-heading")).not.toContainText("Registered tool");
    for (const label of ["Tool for new member", "Model for new member", "Reasoning for new member"])
      await expect(roster(page).getByLabel(label, { exact: true })).toHaveCount(0);
    for (const key of ["agent_id", "model", "reasoning"])
      await expect(roster(page).locator(`.roster-detail [data-member-tuning-field="${key}"]`)).toBeHidden();
    await expect(roster(page).locator(".roster-description[data-ledger-only]").first()).toContainText("available execution environments");
    await expect(roster(page).locator(".roster-detail-heading")).not.toContainText("Fixture model");
    await expect(roster(page).locator(".roster-saved-settings")).toHaveCount(0);
    await expect(roster(page).locator(".roster-detail")).not.toContainText("saved-manual-model");
    await openRail(page, "agents");
    await expect(roster(page).locator(".roster-current-start")).toHaveText("Started: 2026-10-23 00:00");
    await expect(roster(page).locator(".roster-current-config")).toHaveText("Recorded name: Launch author · Tool: codex · Recorded model: launch-model");
    expect(await roster(page).locator(".roster-history li").allTextContents()).toEqual([
      expect.stringMatching(/Now.*#4777.*Current issue/), expect.stringContaining("Later slice"), expect.stringContaining("Earlier slice"),
    ]);
    await page.screenshot({ path: info.outputPath("agents-approved-team.png") });
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').focus(); await page.keyboard.press("Enter");
    await expect(roster(page).locator(".roster-detail h3")).toHaveText("Cedar");
    await expect(roster(page).locator('.roster-row[data-member-id="m-idle"]')).toBeFocused();
    await expect(roster(page).locator('.roster-row[data-member-id="m-idle"] .roster-purpose')).not.toHaveAttribute("role", "button");
    expect(await roster(page).locator('.roster-row[data-member-id="m-idle"] .roster-purpose').evaluate(node => node.tagName)).toBe("SPAN");
    await expect(roster(page).locator(".roster-detail .roster-open, .roster-detail .roster-now, .roster-row[data-member-id='m-idle'] .roster-current")).toHaveCount(0);
    // Issue #8513: an unmeasured statistic reads "Not measured", not a dash.
    await expect(roster(page).locator(".roster-detail .roster-stat b")).toHaveText(["Not measured", "Not measured", "Not measured", "Not measured"]);
    await roster(page).getByRole("tab", { name: "Past", exact: true }).click();
    await expect(roster(page).locator(".roster-past .roster-stat")).toHaveCount(4);
    await expect(roster(page).locator(".roster-past tbody tr")).toHaveCount(1);
    await expect(roster(page).locator(".roster-past tbody tr")).toContainText("Earlier author");
    await expect(roster(page).locator(".roster-past tbody tr")).toContainText("Implementation");
    await expect(roster(page).locator(".roster-past tbody tr")).toContainText("#4000");
    await expect(roster(page).locator(".roster-past tbody tr")).toContainText("2026-10-20");
    await page.screenshot({ path: info.outputPath("agents-approved-past.png") });
    await roster(page).getByRole("tab", { name: "Team", exact: true }).click();
    await chooseInNavigation(page, "[data-destination=agents]");
    await roster(page).getByLabel("Name for new member", { exact: true }).fill("Dahlia");
    await roster(page).locator('.roster-capacity [data-action="add"]').click();
    await expect(roster(page).locator(".roster-count")).toHaveText("4");
    await expect(roster(page).locator(".roster-capacity-value")).toHaveText("4");
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.members.find(member => member.agent_member_id === "m-added").agent_id)).toBe("codex");
    // This is the fixture WebSocket roster, not a native backend Session.
    await page.evaluate(() => {
      const fixture = (window as any).__worksAgentsFixture;
      const member = fixture.members.find((value: any) => value.agent_member_id === "m-added");
      member.enabled = false; // Legacy roster data must never hide a registered member.
      member.saved_manual_profile = { agent_id: "codex", agent_member_id: "m-added", model: "retained-model", reasoning: "high", runtime_target: "Host", skip_permissions: false };
      member.saved_implementation_core = { agent_id: "codex", model: "retained-model", reasoning: "high", version: null, fast_mode: false };
      member.saved_implementation_core_revision = "core-added-1";
      member.history = [
        { session_id: "s-added-old", issue_number: 4100, title: "Earlier retained", result: "landed", started_at: "2026-10-20T00:00:00Z", ended_at: "2026-10-20T02:00:00Z" },
        { session_id: "s-added-new", issue_number: 4200, title: "Later retained", result: "landed", started_at: "2026-10-22T00:00:00Z", ended_at: "2026-10-22T02:00:00Z" },
      ];
      fixture.reorderMembers(["m-one", "m-two", "m-idle", "m-added"]);
    });
    const registeredRecord = await page.evaluate(() => {
      const fixture = (window as any).__worksAgentsFixture;
      return structuredClone(fixture.members.find(member => member.agent_member_id === "m-added"));
    });
    expect(registeredRecord.saved_implementation_core.model).toBe("retained-model");
    expect(registeredRecord.history).toHaveLength(2);
    await roster(page).locator('.roster-row[data-member-id="m-added"]').click();
    expect(await roster(page).locator(".roster-history li").allTextContents()).toEqual([
      expect.stringContaining("Later retained"), expect.stringContaining("Earlier retained"),
    ]);
    const added = roster(page).locator('.roster-row[data-member-id="m-added"]');
    await expect(added.locator(".roster-state")).toHaveText("Waiting");
    await expect(added.locator(".roster-purpose")).toHaveText("Waiting for the next issue");
    await expect(roster(page).getByRole("button", { name: /Rest member|Reactivate/ })).toHaveCount(0);
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Registered 4");
    const mutations = (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read");
    expect(mutations.map(message => [message.action, message.expected_revision])).toEqual([[{ kind: "add", name: "Dahlia" }, 3]]);
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.rejectedRevisions)).toEqual([]);
    await page.evaluate(() => (window as any).__worksAgentsFixture.census(null));
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy —");
    await expect(added).toBeVisible();
    await page.evaluate(() => (window as any).__worksAgentsFixture.census(["agent-one", "agent-two", "pm-window"]));
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Busy 2");

    await roster(page).locator('.roster-row[data-member-id="m-one"]').click();
    await roster(page).locator(".roster-now button").evaluate(button => {
      (window as any).__worksAgentsFixture.retire("agent-one", true);
      (button as HTMLButtonElement).click();
    });
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await expect(roster(page).locator(".roster-now, .roster-row[data-member-id='m-one'] .roster-current")).toHaveCount(0);
    await page.evaluate(() => (window as any).__worksAgentsFixture.error("Roster readback unavailable"));
    await expect(roster(page).locator(":scope > .roster-error")).toHaveText("Roster readback unavailable");
    await expect(roster(page).locator(".roster-count")).toHaveText("4");

    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await page.screenshot({ path: info.outputPath("agents-approved-400.png") });
    await page.getByRole("button", { name: "Split view", exact: true }).click();
    await page.getByRole("combobox", { name: "Right pane surface" }).selectOption("agents");
    const previewName = page.locator('.agents-surface--preview [aria-label="Name for new member"]');
    await expect(previewName).toBeDisabled();
    await expect(previewName).toHaveAttribute("tabindex", "-1");
    await page.getByRole("button", { name: "Close split", exact: true }).click();
    await roster(page).getByRole("tab", { name: "Past", exact: true }).click();
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await openRail(page, "works");
    await expect(works(page).locator(".work-row")).toHaveCount(2);
    await expectNoHorizontalOverflow(page, ".works-surface:not([hidden]):not(.works-surface--preview)");
    await page.screenshot({ path: info.outputPath("works-approved-400.png") });
    await expect(works(page).locator('[data-availability="today"]')).toBeVisible();
    await expect(works(page).locator('[data-availability="fleet"]')).toBeVisible();
    await expect(works(page).locator(".works-source-note")).toHaveCount(0);
    await openRail(page, "agents");
    await roster(page).getByRole("tab", { name: "Team", exact: true }).click();
    await added.click();
    await expect(added).toHaveAttribute("aria-selected", "true");
    await page.reload();
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(added).toBeVisible();
    await expect(added.locator(".roster-state")).toHaveText("Waiting");
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.members.find(member => member.agent_member_id === "m-added"))).toEqual(registeredRecord);
    await expect(added).toHaveAttribute("aria-selected", "true");
    await expect(roster(page).locator(".roster-detail h3")).toHaveText("Dahlia");
    const beforeReconnect = (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read");
    const readyBeforeReconnect = (await sent(page)).filter(message => message.kind === "frontend_ready").length;
    await page.evaluate(() => (window as any).__worksAgentsFixture.reconnectCatalogs());
    await expect.poll(() => page.evaluate(() => (window as any).__worksAgentsFixture.sent.filter(message => message.kind === "frontend_ready").length)).toBeGreaterThan(readyBeforeReconnect);
    await expect(added).toHaveAttribute("aria-selected", "true");
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.members.find(member => member.agent_member_id === "m-added"))).toEqual(registeredRecord);
    expect((await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read")).toEqual(beforeReconnect);
    expect(await roster(page).locator(".roster-history li").allTextContents()).toEqual([
      expect.stringContaining("Later retained"), expect.stringContaining("Earlier retained"),
    ]);
    await expect(roster(page).locator(".roster-count")).toHaveText("4");
    await expect(roster(page).locator(".roster-capacity-value")).toHaveText("4");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Registered 4");
    expect(await roster(page).locator(".roster-row").evaluateAll(rows => rows.map(row => (row as HTMLElement).dataset.memberId)))
      .toEqual(["m-one", "m-two", "m-idle", "m-added"]);
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await added.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("agents-registered-reload-400.png") });
    // The collision route reveals the registered identity without a write.
    const beforeCollision = (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read");
    await roster(page).getByLabel("Name for new member", { exact: true }).fill(" DAHLIA ");
    const conflict = roster(page).locator("#roster-registration-error");
    await expect(conflict).toContainText("Dahlia is already registered");
    await expect(roster(page).locator('.roster-capacity [data-action="add"]')).toBeDisabled();
    await conflict.getByRole("button", { name: "Show member", exact: true }).click();
    await expect(added).toBeFocused();
    expect((await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read")).toEqual(beforeCollision);
    const busy = roster(page).locator('.roster-row[data-member-id="m-one"]');
    // Select by the name: the row center can be its current-work link (Issue #8512 removed the row stats).
    await busy.locator("h3").click();
    const beforeWorkEnded = await sent(page);
    await expect(busy.locator(".roster-state")).toHaveText("Working on #4777");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Registered 4 · Busy 2 / Team 4");
    await openRail(page, "agents");
    await roster(page).locator(".roster-now button").click();
    await expect(full(page).locator(".works-full-name")).toHaveText("Aster");
    await full(page).getByRole("button", { name: "Back to Monitor" }).click();
    await expect(workRow(page, "agent-one")).toBeVisible();
    await page.evaluate(() => (window as any).__worksAgentsFixture.census(["agent-two", "pm-window"]));
    await expect(workRow(page, "agent-one")).toHaveCount(0);
    await openRail(page, "agents");
    await expect(busy).toHaveAttribute("aria-selected", "true");
    await expect(busy.locator(".roster-state")).toHaveText("Waiting");
    await expect(roster(page).locator(".roster-count")).toHaveText("4");
    await expect(roster(page).locator(".roster-capacity-value")).toHaveText("4");
    await expect(roster(page).locator(".roster-capacity-note")).toContainText("Registered 4 · Busy 1 / Team 4");
    await expect(roster(page).locator(".roster-history")).toContainText("Later slice");
    await expect(roster(page).locator(".roster-now, .roster-detail .roster-open")).toHaveCount(0);
    expect((await sent(page)).slice(beforeWorkEnded.length).filter(message => message.kind === "agent_roster" && message.action.kind !== "read")).toEqual([]);
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await page.screenshot({ path: info.outputPath("agents-registered-after-work-400.png") });

  });

  // SPEC #6476 T-005g (AC-1): on a phone the Agents controls kept their
  // desktop size (Team/Past 28px, settings, register, name and tool
  // 31-32px), below a 44px tap target. Below 601px every control on Team and
  // Past is at least 44px; wider layouts keep their sizes.
  test("Agents controls are 44px tap targets on a phone and keep their desktop size", async ({ page }, info) => {
    await chooseInNavigation(page, "[data-destination=agents]");
    await expect(roster(page).locator(".roster-count")).toHaveText("3");
    const controls = ".agents-surface:not(.agents-surface--preview) :is(button, input, select, textarea):visible";
    const sizes = () => page.locator(controls).evaluateAll(nodes => nodes.filter(node => node.isConnected).map(node => {
      const box = node.getBoundingClientRect();
      return { name: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 40) || node.tagName, width: box.width, height: box.height };
    }));
    const minHeights = () => page.locator(controls).evaluateAll(nodes => [...new Set(nodes.filter(node => node.isConnected).map(node => getComputedStyle(node).minHeight))].sort());
    expect((await sizes()).some(control => control.height < 44), "the fixture has desktop-sized controls").toBe(true);
    const desktop = await minHeights();
    await page.setViewportSize({ width: 601, height: 1000 });
    await expect.poll(minHeights, { message: "601px keeps the desktop control sizes" }).toEqual(desktop);
    expect(desktop).not.toContain("44px");
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await openRail(page, "agents");
      for (const tab of ["Past", "Team", "Roster"]) {
        if (tab === "Roster") await chooseInNavigation(page, "[data-destination=agents]");
        else await roster(page).getByRole("tab", { name: tab, exact: true }).click();
        const measured = await sizes();
        if (tab === "Past") expect(measured.map(control => control.name)).toEqual(["Team", "Past"]);
        else expect(measured.length, `${tab} has controls at ${width}px`).toBeGreaterThan(2);
        for (const control of measured) {
          expect(control.height, `${tab} ${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
          expect(control.width, `${tab} ${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
        }
        await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
        await page.screenshot({ path: info.outputPath(`agents-${tab.toLowerCase()}-${width}.png`) });
      }
    }
  });

  // SPEC #6476 T-005wo (AC-1): each Works row's Open terminal (97x28px) and
  // member name link (about 40x24px) kept their desktop size on a phone. Below
  // 601px both are 44px tap targets that still open the full terminal view or
  // the member in Agents; wider layouts keep their size.
  test("Works row controls are 44px tap targets on a phone and keep their desktop size", async ({ page }, info) => {
    const open = works(page).locator(".work-row :is(.work-open, button.work-name):visible");
    await expect(open).toHaveCount(6);
    const minHeights = () => open.evaluateAll(nodes => nodes.map(node => `${getComputedStyle(node).minWidth}x${getComputedStyle(node).minHeight}`));
    const desktop = await minHeights();
    expect(desktop.join(" ")).not.toContain("44px");
    await page.setViewportSize({ width: 601, height: 1000 });
    expect(await minHeights(), "601px keeps the desktop size").toEqual(desktop);
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      const sizes = await works(page).locator(":is(button, input, select, textarea):visible").evaluateAll(nodes => nodes.map(node => {
        const box = node.getBoundingClientRect();
        return { name: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 40), width: box.width, height: box.height };
      }));
      expect(sizes.filter(control => control.name === "Open terminal")).toHaveLength(3);
      expect(sizes.filter(control => /^View .* in Agents$/.test(control.name))).toHaveLength(3);
      for (const control of sizes) {
        expect(control.height, `${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(control.width, `${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
      }
      await expectNoHorizontalOverflow(page, ".works-surface:not(.works-surface--preview)");
      await page.screenshot({ path: info.outputPath(`works-open-${width}.png`) });
    }
    await workRow(page, "agent-one").locator(".work-member").click();
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await openRail(page, "works");
    await workRow(page, "agent-one").locator(".work-open").click();
    await expect(full(page)).toBeVisible();
  });

  test("Agents registration needs no tool catalog and keeps the name draft across a reconnect", async ({ page }, info) => {
    await page.evaluate(() => (window as any).__worksAgentsFixture.holdCatalogs());
    await chooseInNavigation(page, "[data-destination=agents]");
    const name = roster(page).getByLabel("Name for new member", { exact: true });
    const register = roster(page).locator('.roster-capacity [data-action="add"]');
    await name.fill("Maple");
    await expect(register).toBeEnabled();
    await name.evaluate(node => { (window as any).__catalogDraftInput = node; });
    await page.evaluate(() => (window as any).__worksAgentsFixture.reconnectCatalogs());
    await expect(register).toBeEnabled();
    await expect(name).toHaveValue("Maple");
    expect(await name.evaluate(node => node === (window as any).__catalogDraftInput)).toBe(true);
    expect((await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read")).toEqual([]);
    await page.screenshot({ path: info.outputPath("agents-reconnected-catalogs.png") });
  });

  test("inline member names preserve drafts, IME, current work and history through conflict retry", async ({ page }, info) => {
    await chooseInNavigation(page, "[data-destination=agents]");
    const name = roster(page).getByRole("textbox", { name: "Display name", exact: true });
    const status = roster(page).locator(".roster-name-status");
    const writes = async () => (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind === "rename");
    const identity = await page.evaluate(() => (window as any).__worksAgentsFixture.currentIdentity());
    await page.evaluate(() => (window as any).__worksAgentsFixture.deferRename());
    await name.fill("Maple current");
    await expect(status).toContainText("Saving");
    await name.fill("Oak current");
    expect(await writes()).toHaveLength(1);
    await name.focus();
    await page.evaluate(() => (window as any).__worksAgentsFixture.workspaceStatus("idle"));
    await expect(name).toBeFocused();
    await expect(name).toHaveValue("Oak current");
    // A rejected CAS can read back the requested name already saved by another
    // writer. Confirm that result and continue the newer draft without Retry.
    await page.evaluate(() => {
      (window as any).__worksAgentsFixture.renameElsewhere("Maple current");
      (window as any).__worksAgentsFixture.releaseRename();
    });
    await expect.poll(async () => (await writes()).length).toBe(2);
    await page.evaluate(() => (window as any).__worksAgentsFixture.releaseRename());
    await expect(status).toHaveText("Saved");
    await page.evaluate(() => (window as any).__worksAgentsFixture.replayRename());
    await expect(name).toHaveValue("Oak current");
    await expect(status).toHaveText("Saved");
    await expect(roster(page).getByRole("button", { name: "Retry name", exact: true })).toHaveCount(0);
    await expect(roster(page).locator(":scope > .roster-error")).toBeHidden();
    await expect(roster(page).locator(".roster-detail h3")).toHaveText("Oak current");
    await name.fill("  ");
    await expect(name).toHaveAttribute("aria-invalid", "true");
    await name.fill(" BIRCH ");
    await expect(name).toHaveAttribute("aria-invalid", "true");
    expect(await writes()).toHaveLength(2);
    await name.dispatchEvent("compositionstart");
    await name.fill("楓");
    expect(await writes()).toHaveLength(2);
    await name.dispatchEvent("compositionend");
    await expect.poll(async () => (await writes()).length).toBe(3);
    await page.evaluate(() => (window as any).__worksAgentsFixture.releaseRename());
    await expect(status).toHaveText("Saved");
    await name.fill("Draft after conflict");
    await expect.poll(async () => (await writes()).length).toBe(4);
    await page.evaluate(() => { (window as any).__worksAgentsFixture.renameElsewhere("Remote name"); (window as any).__worksAgentsFixture.releaseRename(); });
    await expect(status).toContainText("changed");
    await expect(name).toHaveValue("Draft after conflict");
    await expect(roster(page).locator(".roster-detail h3")).toHaveText("Remote name");
    await roster(page).getByRole("button", { name: "Retry name", exact: true }).click();
    await expect.poll(async () => (await writes()).length).toBe(5);
    await page.evaluate(() => (window as any).__worksAgentsFixture.releaseRename());
    await expect(status).toHaveText("Saved");
    const renamedIdentity = await page.evaluate(() => (window as any).__worksAgentsFixture.currentIdentity());
    // The fixture's explicit status refresh is unrelated to the rename.
    expect(renamedIdentity.agents).toEqual(identity.agents);
    expect(renamedIdentity.assignments).toEqual(identity.assignments);
    await openRail(page, "agents");
    await expect(roster(page).locator(".roster-history-config")).toHaveText([
      "Recorded name: — · Tool: — · Recorded model: —",
      "Recorded name: Recorded author · Tool: claude · Recorded model: recorded-model",
    ]);
    await roster(page).getByRole("tab", { name: "Past", exact: true }).click();
    await expect(roster(page).locator(".roster-past tbody")).toContainText("Earlier author");
    await roster(page).getByRole("tab", { name: "Team", exact: true }).click();
    await openRail(page, "works");
    await expect(workRow(page, "agent-one").locator(".work-name")).toHaveText("Draft after conflict");
    await workRow(page, "agent-one").getByRole("button", { name: "Open terminal", exact: true }).click();
    await expect(full(page).locator(".works-full-name")).toContainText("Draft after conflict");
    await chooseInNavigation(page, "[data-destination=agents]");
    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await name.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("inline-name-400.png") });
    await page.getByRole("button", { name: "Split view", exact: true }).click();
    await page.getByRole("combobox", { name: "Right pane surface" }).selectOption("agents");
    await expect(page.locator('.agents-surface--preview [aria-label="Display name"]')).toBeDisabled();
    await expect(page.locator(".agents-surface--preview .roster-history-config")).toHaveText([
      "Recorded name: — · Tool: — · Recorded model: —",
      "Recorded name: Recorded author · Tool: claude · Recorded model: recorded-model",
    ]);
    await expect(page.locator(".agents-surface--preview .roster-saved-settings")).toHaveCount(0);
    await expect(page.locator(".agents-surface--preview .roster-current-config")).toHaveText("Recorded name: Launch author · Tool: codex · Recorded model: launch-model");
  });

  test("#8920 explains why switching is disabled without requiring a reassignment", async ({ page }) => {
    await openRail(page, "agents");
    const plan = roster(page).locator('.roster-plan[data-issue-number="5002"]');
    const next = plan.locator('[data-action="switch-next"]');
    await expect(next).toBeEnabled();
    await page.evaluate(project_key => window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "agent_switch_error", project_key, message: "Switch status unavailable" },
    })), APP_PROJECT_KEY);
    const reason = "Refresh plans to check the switch before trying again.";
    await expect(next).toBeDisabled();
    await expect(next).toHaveAccessibleDescription(reason);
    await expect(plan.getByText(reason)).toBeVisible();
  });

  test("ordered member plans keep current work through pending readback, stale rejection and reassignment", async ({ page }, info) => {
    await openRail(page, "agents");
    const plans = roster(page).locator(".roster-plans");
    const plan = (number: number) => plans.locator(`.roster-plan[data-issue-number="${number}"]`);
    const currentIdentity = await page.evaluate(() => (window as any).__worksAgentsFixture.currentIdentity());
    await expect(plans).toBeVisible();
    await expect(roster(page).locator(".roster-current-work")).toBeVisible();
    await expect(roster(page).locator(".roster-current-work + .roster-plans")).toBeVisible();
    await expect(roster(page).locator(".roster-row")).toHaveCount(3);
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').click();
    await expect(plans).toContainText("No queued issue");
    await expect(plans.locator(".roster-plan")).toHaveCount(0);
    await roster(page).locator('.roster-row[data-member-id="m-one"]').click();
    expect(await plans.locator(".roster-plan").evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.issueNumber))).toEqual(["5002", "5003"]);
    await expect(plan(5002).locator(".roster-plan-reason")).toHaveText("Same SPEC continuation");
    await expect(plan(5003).locator(".roster-plan-reason")).toHaveText("Queue order");
    const target = plan(5002).getByRole("combobox", { name: "Assign issue #5002 to member", exact: true });
    expect(await target.evaluate(node => node.tagName)).toBe("SELECT");
    expect(await target.locator("option").evaluateAll(nodes => nodes.map(node => (node as HTMLOptionElement).value))).not.toContain("m-one");
    await page.evaluate(() => (window as any).__worksAgentsFixture.deferSchedule());
    const reassign = plan(5002).getByRole("button", { name: "Reassign issue #5002" });
    await expect(reassign).toHaveAccessibleDescription("Choose a member to reassign this issue.");
    await expect(plan(5002).getByText("Choose a member to reassign this issue.")).toBeVisible();
    await target.selectOption("m-idle");
    await expect(reassign).toHaveAccessibleDescription("");
    await target.focus();
    await target.evaluate(node => { (window as any).__t20aSelectedTarget = node; });
    const previousCatalogVersion = await roster(page).getAttribute("data-catalog-version");
    await page.evaluate(() => (window as any).__worksAgentsFixture.status("agent-two", "running"));
    await page.waitForFunction(previous => document.querySelector(".agents-surface:not(.agents-surface--preview)")?.getAttribute("data-catalog-version") !== previous, previousCatalogVersion);
    await expect(target).toHaveValue("m-idle");
    await expect(target).toBeFocused();
    expect(await target.evaluate(node => node === (window as any).__t20aSelectedTarget)).toBe(true);
    const updatedCatalogVersion = await roster(page).getAttribute("data-catalog-version");
    await page.evaluate(() => (window as any).__worksAgentsFixture.status("agent-two", "waiting"));
    await page.waitForFunction(previous => document.querySelector(".agents-surface:not(.agents-surface--preview)")?.getAttribute("data-catalog-version") !== previous, updatedCatalogVersion);
    await plan(5002).getByRole("button", { name: "Reassign issue #5002", exact: true }).click();
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign").length).toBe(1);
    const first = (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign")[0];
    expect(first.action).toEqual({ kind: "reassign", issue_number: 5002, source_member_id: "m-one", target_member_id: "m-idle", expected_roster_revision: 3, expected_queue_revision: "queue-v1:fixture-1", expected_schedule_revision: 7 });
    await expect(plan(5002)).toBeVisible();
    await expect(plan(5002).locator(".roster-plan-reason")).toHaveText("Same SPEC continuation");
    await expect(plans.getByRole("button", { name: "Refresh plans", exact: true })).toBeEnabled();
    await page.evaluate(() => { (window as any).__worksAgentsFixture.changeQueueRevision(); (window as any).__worksAgentsFixture.releaseSchedule(); });
    await expect(plans).toContainText("Queue changed; refresh plans before retrying");
    await expect(plan(5002)).toBeVisible();
    await expect(plan(5002).getByRole("button", { name: "Reassign issue #5002", exact: true })).toBeDisabled();
    await plans.getByRole("button", { name: "Refresh plans", exact: true }).click();
    await expect(plans).not.toContainText("Queue changed; refresh plans before retrying");

    await plan(5002).getByRole("combobox", { name: "Assign issue #5002 to member", exact: true }).selectOption("m-idle");
    await plan(5002).getByRole("button", { name: "Reassign issue #5002", exact: true }).click();
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign").length).toBe(2);
    await expect(plan(5002)).toBeVisible();
    await page.evaluate(() => (window as any).__worksAgentsFixture.releaseSchedule());
    await expect(plan(5002)).toHaveCount(0);
    await expect(plan(5003)).toBeVisible();
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').click();
    await expect(plan(5002).locator(".roster-plan-reason")).toHaveText("Assigned by you");
    await expect(roster(page).locator(".roster-now, .roster-detail .roster-open")).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("agents-plans-reassigned.png") });
    await roster(page).locator('.roster-row[data-member-id="m-two"]').click();
    await expect(plan(5004).locator(".roster-plan-reason")).toHaveText("Queue order");
    await expect(roster(page).locator(".roster-now")).toContainText("Second issue");
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.currentIdentity())).toEqual(currentIdentity);
    const mutations = (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign");
    expect(mutations[1].action).toEqual({ ...first.action, expected_queue_revision: "queue-v1:fixture-2" });
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.rejectedScheduleRevisions)).toHaveLength(1);
    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await plans.scrollIntoViewIfNeeded();
    await expect(plan(5004).getByRole("combobox", { name: "Assign issue #5004 to member", exact: true })).toBeInViewport();
    await expect(plan(5004).getByRole("button", { name: "Reassign issue #5004", exact: true })).toBeInViewport();
    await page.screenshot({ path: info.outputPath("agents-plans-400.png") });
  });
  // Issue #7646 AC-7: the Hub's header opens a project page on the ledger.
  test("Issue #7646 a project page opened with ?view=agents shows the agent ledger", async ({ page }) => {
    const url = new URL(page.url()); url.searchParams.set("view", "agents");
    await page.goto(url.href);
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await expect(roster(page).locator('.roster-list[aria-label="Team members"] .roster-row').first()).toBeVisible();
    expect(new URL(page.url()).searchParams.has("view")).toBe(false);
  });
  // Issue #7646: the header opens the ledger, its order is the assignee
  // priority, and deletion follows the live Project Manager assignment.
  test("Issue #7646 header opens the agent ledger with reorder and guarded deletion", async ({ page }, info) => {
    await chooseInNavigation(page, '[data-destination="agents"]');
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    const order = () => roster(page).locator('.roster-list[aria-label="Team members"] .roster-row').evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.memberId));
    const mutations = async () => (await sent(page)).filter(message => message.kind === "agent_roster" && !["read", "set_pm_eligibility", "select_pm", "add"].includes(message.action.kind)).map(message => message.action);
    expect(await order()).toEqual(["m-one", "m-two", "m-idle"]);
    await expect(roster(page).getByRole("button", { name: "Move Aster up", exact: true })).toBeDisabled();
    await expect(roster(page).getByRole("button", { name: "Move Cedar down", exact: true })).toBeDisabled();
    await roster(page).getByRole("button", { name: "Move Cedar up", exact: true }).click();
    await expect.poll(order).toEqual(["m-one", "m-idle", "m-two"]);
    await expect(roster(page).locator('.roster-row[data-member-id="m-idle"] .roster-order-position')).toHaveText("2");
    expect(await mutations()).toEqual([{ kind: "move", member_id: "m-idle", direction: "up" }]);

    const dialog = page.locator("#roster-delete-modal .modal-shell");
    // Issue #8514: a member that cannot be deleted says why before any dialog.
    const deleteAster = roster(page).getByRole("button", { name: "Delete Aster", exact: true });
    await expect(deleteAster).toBeDisabled();
    await expect(deleteAster).toHaveAttribute("aria-description", /Aster is assigned to work/);

    const detail = roster(page).locator(".roster-detail");
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').click();
    await expect(detail.locator('[data-action="pm-eligible"], [data-action="select-pm"]')).toHaveCount(0);
    await page.evaluate(() => (window as any).__worksAgentsFixture.setDedicatedPm("m-idle"));
    await expect(detail.locator("[data-pm-badge]")).toHaveText("Configured Project Manager");
    await expect(detail.locator('[data-action="select-pm"]')).toBeHidden();
    // Issue #7646 AC-6 (A-26): the footer and the project settings' PM row
    // follow the designation.
    await expect(page.locator(".app-foot__pm")).toHaveText("PM: Cedar");
    await expect(page.locator('[data-role="pm-watching"]').first()).toContainText("Cedar is this device's Project Manager.");
    await expect(roster(page).locator(".roster-fixed-pm .roster-row")).toHaveAttribute("data-member-id", "m-idle");
    await expect(roster(page).locator(".roster-fixed-pm .roster-order")).toBeHidden();
    await page.screenshot({ path: info.outputPath("agent-ledger-pm-guard.png") });

    // Reassigning the Project Manager lifts the guard from the live state.
    await roster(page).getByLabel("Name for new member", { exact: true }).fill("Dahlia");
    await roster(page).locator('.roster-capacity [data-action="add"]').click();
    await roster(page).locator('.roster-row[data-member-id="m-added"]').click();
    await expect(detail.locator('[data-action="select-pm"]')).toHaveCount(0);
    await page.evaluate(() => (window as any).__worksAgentsFixture.setDedicatedPm("m-added"));
    await expect(detail.locator("[data-pm-badge]")).toHaveText("Configured Project Manager");
    await expect(page.locator(".app-foot__pm")).toHaveText("PM: Dahlia");
    await expect(page.locator('[data-role="pm-watching"]').first()).toContainText("Dahlia is this device's Project Manager.");
    await roster(page).getByRole("button", { name: "Delete Cedar", exact: true }).click();
    await expect(dialog.getByRole("heading")).toHaveText("Delete Cedar?");
    await expect(dialog).toContainText("for every project");
    await page.screenshot({ path: info.outputPath("agent-ledger-delete-confirm.png") });
    await dialog.getByRole("button", { name: "Delete", exact: true }).click();
    await expect(dialog).toBeHidden();
    await expect.poll(order).toEqual(["m-one", "m-two"]);
    expect(await mutations()).toEqual([{ kind: "move", member_id: "m-idle", direction: "up" }, { kind: "remove", member_id: "m-idle" }]);
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.rejectedRevisions)).toEqual([]);

    // Application settings keep only a link to the ledger.
    await openRail(page, "settings");
    await page.locator('[data-settings-tab="pm"]').click();
    const link = page.locator('[data-settings-panel="pm"] [data-action="open-agent-ledger"]');
    await expect(link).toHaveText("Open agent ledger");
    await expect(page.locator('[data-settings-panel]:not([data-settings-panel="issues"]) :is([data-action="move-up"], [data-action="remove"], [aria-label="Name for new member"])')).toHaveCount(0);
    await link.click();
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await page.setViewportSize({ width: 400, height: 900 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not(.agents-surface--preview)");
  });

  test("Issue #8623 offers a new PM conversation after a restore failure", async ({ page }, info) => {
    await chooseInNavigation(page, '[data-destination="agents"]');
    await page.evaluate(() => (window as any).__worksAgentsFixture.pmRestoreFailure());
    const panel = roster(page).locator('[data-role="pm-project-operations"]');
    const status = panel.locator('[data-role="pm-running-as"]');
    await expect(status).toContainText("The saved Session is no longer marked for restore");
    await expect(status).toContainText("Restart with New Conversation in Agents");
    const restart = panel.getByRole("button", { name: "Restart with New Conversation" });
    await expect(restart).toBeEnabled();
    await page.screenshot({ path: info.outputPath("pm-restore-failure.png") });
    page.once("dialog", dialog => dialog.accept());
    await restart.click();
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "restart_pm_agent"))
      .toEqual([{ kind: "restart_pm_agent", new_conversation: true }]);
  });

  test("#8521 strip and Agent roster follow PM and project changes without another Monitor event", async ({ page }, info) => {
    await page.setViewportSize({ width: 1278, height: 800 });
    await chooseInNavigation(page, "[data-destination=agents]");
    const strip = page.locator("#op-strip-issue-monitor");
    const value = page.locator("#op-strip-issue-monitor-value");
    const patrol = roster(page).locator('[data-role="pm-autonomy-status"]');
    await page.evaluate(() => {
      const f = (window as any).__worksAgentsFixture;
      f.setDedicatedPm("m-idle");
      f.execution("running");
      f.monitorActive(1, 2);
    });
    await expect(patrol).toBeVisible();
    await expect(patrol).toHaveText("Autonomous loop active");
    await expect(strip).toHaveAttribute("title", /Autonomous loop active/);
    const panel = roster(page).locator('[data-role="pm-project-operations"]');
    await page.evaluate(() => (window as any).__worksAgentsFixture.pmStarting());
    const line = panel.locator('[data-role="pm-running-as"]');
    await expect(line).not.toContainText("Running as:");
    await page.screenshot({ path: info.outputPath("pm-starting-1278.png") });
    await expect(line).toHaveText("Starting");
    await expect(panel.locator('[data-role="pm-autonomy-status"]')).toBeHidden();
    await expect(panel.locator('[data-role="pm-restart"]')).toBeInViewport();
    await expect(value).toHaveText("PM starting · 0 queued · 1 of 3 active");
    await expect(page.locator("#app-foot-pm")).toHaveAttribute("data-pm-state", "starting");
    await page.evaluate(() => (window as any).__worksAgentsFixture.pmRestoreFailure());
    await expect(patrol).toBeHidden();
    await expect(value).toHaveText("PM stopped · 0 queued · 1 of 3 active");
    await expect(strip).toHaveAttribute("data-state", "pm_stopped");
    await expect(strip).toHaveAttribute("title", /no longer marked for restore/);
    await page.evaluate(() => (window as any).__worksAgentsFixture.execution("stopped"));
    await expect(value).toHaveText("Project stopped · 0 queued · 1 of 3 active");
    await expect(strip).toHaveAttribute("data-state", "project_stopped");
    await expect(page.locator("#op-strip-needs-human")).toContainText("2");
    await page.evaluate(() => (window as any).__worksAgentsFixture.setDedicatedPm("m-idle"));
    await expect(patrol).toHaveText("Autonomous loop stopped with the project");
    await expect(strip).toHaveAttribute("title", /Autonomous loop stopped with the project/);
  });

  test("Issue #8506 keeps PM status in the operations panel across launch failure and reassignment", async ({ page }) => {
    await page.setViewportSize({ width: 1278, height: 800 });
    await openRail(page, "agents");
    await expect(page.locator('[data-destination="agents"]')).toHaveText("Agent roster");
    const agents = roster(page);
    const row = agents.locator('.roster-row[data-member-id="m-idle"]');
    const panel = agents.locator('[data-role="pm-project-operations"]');
    await expect(row.locator(".roster-state")).toHaveText("Waiting");
    await page.evaluate(() => (window as any).__worksAgentsFixture.setDedicatedPm("m-idle"));
    await expect(panel.locator('[data-role="pm-running-as"]')).toContainText("Running as:");
    await expect(row.locator(".roster-purpose")).toHaveText("Project Manager");
    await expect(row.locator(".roster-state")).toBeHidden();
    await page.evaluate(() => (window as any).__worksAgentsFixture.pmRestoreFailure());
    await expect(panel.locator('[data-role="pm-running-as"]')).toContainText("no longer marked for restore");
    await expect(panel.locator('[data-role="pm-autonomy-status"]')).toBeHidden();
    await expect(row.locator(".roster-state")).toBeHidden();
    await page.evaluate(() => (window as any).__worksAgentsFixture.setDedicatedPm("m-one"));
    await expect(row.locator(".roster-state")).toHaveText("Waiting");
    await expect(row.locator(".roster-state")).toBeVisible();
  });

  test("Issue #8530 shows the PM restart refusal next to the repair action", async ({ page }, info) => {
    await chooseInNavigation(page, '[data-destination="agents"]');
    await page.evaluate(() => (window as any).__worksAgentsFixture.pmRestoreFailure());
    const panel = roster(page).locator('[data-role="pm-project-operations"]');
    page.once("dialog", dialog => dialog.accept());
    await panel.locator('[data-role="pm-restart"]').click({ timeout: 6000 });
    await expect.poll(async () => (await sent(page)).some(event => event.kind === "restart_pm_agent")).toBe(true);
    await page.evaluate(() => (window as any).__worksAgentsFixture.restartRejected());
    await expect(panel.getByRole("alert")).toContainText("repo_hash");
    await expect(panel.getByRole("button", { name: "Repair PM registration" })).toBeEnabled();
    await panel.screenshot({ path: info.outputPath("pm-restart-rejected.png") });
  });

  test("Issue #8553 repairs only the selected PM Session and confirms an overdue force stop", async ({ page }, info) => {
    await chooseInNavigation(page, '[data-destination="agents"]');
    await page.evaluate(() => (window as any).__worksAgentsFixture.pmRecovery());
    const panel = roster(page).locator('[data-role="pm-project-operations"]');
    await panel.getByRole("button", { name: "Repair PM registration" }).click();
    const register = panel.getByRole("button", { name: "Register selected Session" });
    await expect(register).toBeDisabled();
    await expect(panel.getByRole("button", { name: "Unlink invalid registration" })).toBeVisible();
    const reason = "Choose a Session to register it as Project Manager.";
    await expect(register).toHaveAccessibleDescription(reason);
    await expect(panel.getByText(reason)).toBeVisible();
    const sessionId = "12345678-1234-5678-9012-123456789012";
    await panel.getByLabel("Verified Sessions for this project").selectOption(sessionId);
    await expect(register).toHaveAccessibleDescription("");
    await expect(panel.getByText(reason)).toHaveCount(0);
    const fullId = panel.locator("details code");
    await expect(fullId).toBeHidden();
    await panel.getByText("Full Session ID", { exact: true }).click();
    await expect(fullId).toBeVisible();
    await expect(fullId).toHaveText(sessionId);
    await expect(register).toBeEnabled();
    const choices = panel.getByLabel("Verified Sessions for this project");
    await expect.poll(() => choices.evaluate(node => node.clientWidth)).toBeGreaterThan(200);
    await page.screenshot({ path: info.outputPath("pm-registration-repair.png") });
    await page.setViewportSize({width: 400, height: 1000});
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    page.once("dialog", dialog => dialog.accept());
    await register.click();
    await expect(register).toHaveCount(0);
    expect((await sent(page)).filter(message => message.kind === "repair_pm_registration")).toEqual([
      { kind: "repair_pm_registration", project_key: APP_PROJECT_KEY, revision: "receipt-1", session_id: sessionId },
    ]);
    await panel.getByRole("button", { name: "Force stop #4777…" }).click();
    const dialog = page.getByRole("dialog", { name: "Force stop this agent?" });
    await expect(dialog).toContainText("#4777 · agent-one");
    // Disconnect inside the confirmation, before the delayed overlay appears.
    await page.clock.install();
    await page.clock.pauseAt(new Date(Date.now() + 1000));
    await page.evaluate(() => (window as any).__worksAgentsFixture.loseWorksProof("clear"));
    await dialog.getByRole("button", { name: "Force stop", exact: true }).click();
    await expect(page.getByText("Force stop was not sent.", { exact: false })).toBeVisible();
    await page.clock.runFor(1100);
    await page.evaluate(() => {
      (window as any).__worksAgentsFixture.restoreWorksProof("clear");
      (window as any).__worksAgentsFixture.pmRecovery();
    });
    await page.clock.resume();
    await panel.getByRole("button", { name: "Force stop #4777…" }).click();
    expect((await sent(page)).filter(message => message.kind === "set_project_autonomy")).toEqual([]);
    await dialog.getByRole("button", { name: "Force stop", exact: true }).click();
    await expect(page.getByText("Force stop was not sent.", { exact: false })).toBeHidden();
    expect((await sent(page)).filter(message => message.kind === "set_project_autonomy")).toEqual([
      { kind: "set_project_autonomy", running: false, force_stop: { deadline_ms: 1, target: { issue_number: 4777, window_id: "agent-one" } } },
    ]);
  });

  test("Issue #7647 the ledger shows and saves an agent's fixed traits", async ({ page }, info) => {
    await chooseInNavigation(page, '[data-destination="agents"]');
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    const row = roster(page).locator('.roster-row[data-member-id="m-idle"]');
    await row.click();
    const traits = roster(page).locator(".roster-detail [data-member-traits]");
    const save = traits.getByRole("button", { name: "Save traits", exact: true });
    const saved = async () => (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind === "set_traits").map(message => message.action);
    await expect(traits.getByRole("heading", { name: "Traits", exact: true })).toBeVisible();
    await expect(traits.getByLabel("Reasoning level", { exact: true })).toHaveValue("");
    await expect(traits.getByLabel("Reasoning level", { exact: true }).locator("option")).toHaveText(["Tool default", "Low", "Standard", "High", "Max"]);
    await expect(traits.getByLabel("Speed", { exact: true }).locator("option")).toHaveText(["Tool default", "Normal", "Fast", "Fastest"]);
    await expect(traits).toContainText("saved for every tool");
    await expect(save).toBeDisabled();
    await expect(row.locator(".roster-row-traits")).toBeHidden();

    await traits.getByLabel("Reasoning level", { exact: true }).selectOption("max");
    await traits.getByLabel("Speed", { exact: true }).selectOption("fast");
    await traits.getByLabel("Personality", { exact: true }).fill("Measure first, then change.\nReport blockers early.");
    expect(await saved()).toEqual([]);
    await expect(save).toBeEnabled();
    await page.screenshot({ path: info.outputPath("agent-ledger-traits-draft.png") });
    await save.click();
    await expect(save).toBeDisabled();
    expect(await saved()).toEqual([{ kind: "set_traits", member_id: "m-idle",
      traits: { reasoning_level: "max", speed: "fast", personality: "Measure first, then change.\nReport blockers early." } }]);
    await expect(row.locator(".roster-row-traits")).toHaveText("Reasoning Max · Speed Fast · Measure first, then change.");
    await expect(traits.getByLabel("Personality", { exact: true })).toHaveValue("Measure first, then change.\nReport blockers early.");

    // Each agent keeps its own traits, and the saved ones return with the agent.
    await roster(page).locator('.roster-row[data-member-id="m-two"]').click();
    await expect(traits.getByLabel("Reasoning level", { exact: true })).toHaveValue("");
    await expect(traits.getByLabel("Personality", { exact: true })).toHaveValue("");
    await row.click();
    await expect(traits.getByLabel("Reasoning level", { exact: true })).toHaveValue("max");
    await expect(traits.getByLabel("Speed", { exact: true })).toHaveValue("fast");

    // Clearing a trait returns it to the tool's own setting.
    await traits.getByLabel("Speed", { exact: true }).selectOption("");
    await save.click();
    await expect(row.locator(".roster-row-traits")).toHaveText("Reasoning Max · Measure first, then change.");
    expect((await saved())[1].traits).toEqual({ reasoning_level: "max", personality: "Measure first, then change.\nReport blockers early." });
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.rejectedRevisions)).toEqual([]);
    await page.screenshot({ path: info.outputPath("agent-ledger-traits-saved.png") });

    await page.setViewportSize({ width: 400, height: 900 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not(.agents-surface--preview)");
    const box = await traits.getByLabel("Personality", { exact: true }).boundingBox();
    expect(box!.height).toBeGreaterThanOrEqual(44);
  });

  test("Issue #7846 an agent can order environments and sees when deletion restores the project order", async ({ page }) => {
    await chooseInNavigation(page, '[data-destination="agents"]');
    const row = roster(page).locator('.roster-row[data-member-id="m-idle"]');
    await row.click();
    const panel = roster(page).getByRole("group", { name: "Execution environment priority" });
    const priority = panel.getByRole("list", { name: "Execution environments in priority order" });
    const picker = panel.getByLabel("Add an execution environment");
    const add = panel.getByRole("button", { name: "Add to the end" });

    await expect(panel).toContainText("Using the project's order");
    await picker.selectOption("codex");
    await add.click();
    await expect(priority.getByRole("listitem")).toHaveCount(1);
    const allow = priority.getByRole("checkbox", { name: "Allow downgrade for Codex pool" });
    await expect(allow).not.toBeChecked();
    await allow.check();
    await picker.selectOption("claude");
    await add.click();
    await panel.getByRole("button", { name: "Move up Claude pool" }).click();
    await expect(priority.locator(".project-environments__name")).toHaveText(["Claude pool", "Codex pool"]);
    await expect(allow).toBeChecked();
    await panel.getByRole("button", { name: "Remove Codex pool" }).click();
    await expect(priority.locator(".project-environments__name")).toHaveText(["Claude pool"]);
    expect((await sent(page)).filter(message => message.kind === "set_agent_execution_environments")).toEqual(
      [["codex"], ["codex"], ["codex", "claude"], ["claude", "codex"], ["claude"]].map((environment_ids, index) => ({
        kind: "set_agent_execution_environments", member_id: "m-idle", environment_ids,
        downgrade_environment_ids: index > 0 && environment_ids.includes("codex") ? ["codex"] : [],
      })),
    );

    await page.evaluate(() => (window as any).__worksAgentsFixture.deleteEnvironment("claude"));
    await expect(priority.getByRole("listitem")).toHaveCount(0);
    await expect(row).toContainText("Returned to the project's order");
    await expect(panel).toContainText("Returned to the project's order");
    await expect(picker.locator("option")).toHaveText(["Codex pool"]);
  });

  test("Issue #7635 the ledger draws each agent's avatar and saves a chosen preset", async ({ page }, info) => {
    await chooseInNavigation(page, '[data-destination="agents"]');
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    const row = roster(page).locator('.roster-row[data-member-id="m-idle"]');
    const saved = async () => (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind === "set_avatar").map(message => message.action);
    // A member with no avatar shows its initial, in every row.
    await expect(row.locator(".roster-avatar")).toHaveText("C");
    await expect(roster(page).locator('.roster-row[data-member-id="m-two"] .roster-avatar')).toHaveText("B");
    await row.click();
    const picker = roster(page).locator(".roster-detail [data-member-avatar]");
    const heading = roster(page).locator(".roster-detail .roster-detail-heading > .roster-avatar");
    await expect(picker.getByRole("radiogroup", { name: "Avatar" })).toBeVisible();
    await expect(picker.getByRole("radio")).toHaveCount(8);
    await expect(picker.getByRole("radio", { name: "Initial" })).toHaveAttribute("aria-checked", "true");

    await picker.getByRole("radio", { name: "Fox" }).click();
    await expect(row.locator(".roster-avatar")).toHaveText("🦊");
    await expect(heading).toHaveText("🦊");
    await expect(picker.getByRole("radio", { name: "Fox" })).toHaveAttribute("aria-checked", "true");
    expect(await saved()).toEqual([{ kind: "set_avatar", member_id: "m-idle", avatar: { kind: "preset", preset_id: "fox" } }]);
    await expect(roster(page).locator('.roster-row[data-member-id="m-two"] .roster-avatar')).toHaveText("B");
    await page.screenshot({ path: info.outputPath("agent-ledger-avatar-preset.png") });

    await picker.getByRole("radio", { name: "Initial" }).click();
    await expect(row.locator(".roster-avatar")).toHaveText("C");
    expect((await saved())[1]).toEqual({ kind: "set_avatar", member_id: "m-idle", avatar: { kind: "default" } });
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.rejectedRevisions)).toEqual([]);

    await page.setViewportSize({ width: 400, height: 900 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not(.agents-surface--preview)");
  });

  test("Issue #7636 the ledger uploads an avatar image, refuses a bad file and returns to a preset", async ({ page }, info) => {
    await page.evaluate(() => (window as any).__worksAgentsFixture.setRunningPmName("Cedar"));
    await chooseInNavigation(page, '[data-destination="agents"]');
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    const row = roster(page).locator('.roster-row[data-member-id="m-idle"]');
    const headerAvatar = page.locator('[data-destination="pm"] .app-head__avatar');
    const saved = async () => (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind === "set_avatar").map(message => message.action);
    await row.click();
    const picker = roster(page).locator(".roster-detail [data-member-avatar]");
    const heading = roster(page).locator(".roster-detail .roster-detail-heading > .roster-avatar");
    const file = picker.locator("input[type=file][data-avatar-file]");
    const error = picker.locator(".roster-avatar-error");

    // A file that is not an image is refused in place and saves nothing.
    await file.setInputFiles({ name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from("not an image") });
    await expect(error).toBeVisible();
    await expect(error).toContainText("PNG, JPEG, WebP or GIF");
    expect(await saved()).toEqual([]);
    await expect(row.locator(".roster-avatar")).toHaveText("C");
    await expect(headerAvatar).toHaveText("C");

    // A wide image is cropped to a small square PNG and drawn everywhere.
    const wide = await page.evaluate(() => {
      const canvas = document.createElement("canvas"); canvas.width = 300; canvas.height = 200;
      const context = canvas.getContext("2d")!; context.fillStyle = "#c0392b"; context.fillRect(0, 0, 300, 200);
      context.fillStyle = "#2980b9"; context.fillRect(100, 50, 100, 100);
      return canvas.toDataURL("image/png").split(",")[1];
    });
    await file.setInputFiles({ name: "me.png", mimeType: "image/png", buffer: Buffer.from(wide, "base64") });
    await expect.poll(async () => (await saved()).length).toBe(1);
    const upload = (await saved())[0];
    expect(upload.member_id).toBe("m-idle");
    expect(upload.avatar.kind).toBe("upload");
    expect(upload.avatar.image).toMatch(/^data:image\/png;base64,/);
    const size = await page.evaluate(src => new Promise<number[]>(resolve => { const img = new Image(); img.onload = () => resolve([img.naturalWidth, img.naturalHeight]); img.src = src; }), upload.avatar.image);
    expect(size).toEqual([128, 128]);
    await expect(error).toBeHidden();
    for (const node of [row.locator(".roster-avatar img"), heading.locator("img"), picker.getByRole("radio", { name: "Upload image" }).locator("img"), headerAvatar.locator("img")]) {
      await expect(node).toHaveAttribute("src", upload.avatar.image);
      await expect(node).toBeVisible();
      await expect(node).toHaveJSProperty("naturalWidth", 128);
    }
    await expect(picker.getByRole("radio", { name: "Upload image" })).toHaveAttribute("aria-checked", "true");
    await expect(row.locator(".roster-avatar img")).toHaveJSProperty("complete", true);
    await page.screenshot({ path: info.outputPath("agent-ledger-avatar-upload.png") });

    await openRail(page, "agents");
    await expect(roster(page)).toHaveAttribute("data-view", "project");
    await expect(row.locator(".roster-avatar img")).toBeVisible();
    await expect(row.locator(".roster-avatar img")).toHaveAttribute("src", upload.avatar.image);
    await chooseInNavigation(page, '[data-destination="agents"]');
    await expect(roster(page)).toHaveAttribute("data-view", "ledger");
    if (!(await picker.isVisible())) await row.click();

    // A preset can be chosen again at any time.
    await picker.getByRole("radio", { name: "Owl" }).click();
    await expect(row.locator(".roster-avatar")).toHaveText("🦉");
    await expect(row.locator(".roster-avatar img")).toHaveCount(0);
    await expect(headerAvatar).toHaveText("🦉");
    expect((await saved())[1]).toEqual({ kind: "set_avatar", member_id: "m-idle", avatar: { kind: "preset", preset_id: "owl" } });
    expect(await page.evaluate(() => (window as any).__worksAgentsFixture.rejectedRevisions)).toEqual([]);

    await page.setViewportSize({ width: 400, height: 900 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not(.agents-surface--preview)");
    await openRail(page, "agents");
    await expect(roster(page)).toHaveAttribute("data-view", "project");
    await expect(row.locator(".roster-avatar")).toHaveText("🦉");
    await expect(row.locator(".roster-avatar")).toBeVisible();
  });

  test("shared member and PM tuning retain identity, history and narrow layout", async ({ page }, info) => {
    await chooseInNavigation(page, "[data-destination=agents]");
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').click();
    const detail = roster(page).locator('.roster-detail');
    // Issue #7647 AC-3: an implementation member's ledger entry offers where
    // it runs, but no tool, model or reasoning.
    await expect(detail.locator('[data-member-tuning-field="model"]')).toBeHidden();
    // #4777: permissions are not an agent's setting; the line below only says
    // whether the tool can skip prompts.
    await expect(detail.locator('[data-member-tuning-field="skip_permissions"]')).toHaveCount(0);
    const permissionScope = detail.locator("[data-permissions-support]");
    await expect(permissionScope).toContainText("unknown until the tool catalog loads");
    await permissionScope.scrollIntoViewIfNeeded();
    await expect(permissionScope).toBeVisible();
    await page.screenshot({ path: info.outputPath("agent-permissions-scope.png") });
    await detail.locator('[data-member-tuning-field="runtime_target"]').selectOption("Docker");
    await expect(detail.locator('[data-member-tuning-status]')).toHaveText("Saved");
    let writes = (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind === "set_tuning");
    expect(writes).toHaveLength(1); expect(writes[0].action.member_id).toBe("m-idle");
    expect(writes[0].action).not.toHaveProperty("agent_id"); expect(writes[0]).not.toHaveProperty("expected_revision");
    await expect(detail.locator('[data-action="select-pm"]')).toHaveCount(0);
    await page.evaluate(() => (window as any).__worksAgentsFixture.setDedicatedPm("m-idle"));
    await expect(detail.locator("[data-pm-badge]")).toHaveText("Configured Project Manager");
    await expect(roster(page).locator('.roster-row[data-member-id="m-idle"]')).toContainText("Project Manager");
    await detail.locator('[aria-label="Display name"]').fill("Cedar PM");
    await expect(detail.locator('.roster-name-status')).toHaveText("Saved");
    await detail.locator('[data-member-tuning-field="model"]').fill("opusplan");
    await expect(detail.locator('[data-member-tuning-status]')).toHaveText("Saved");
    const pmWrites = (await sent(page)).filter(message => message.kind === "set_pm_launch_profile");
    expect(pmWrites).toHaveLength(1); expect(pmWrites[0]).toMatchObject({ project_key: APP_PROJECT_KEY, member_id: "m-idle", model: "opusplan" });
    expect(pmWrites[0].expected_profile_revision).toBeTruthy(); expect(pmWrites[0].request_id).toBeTruthy();
    await page.evaluate(() => (window as any).__worksAgentsFixture.pmUnknown());
    await expect(detail.locator('[data-member-tuning-field="model"]')).toBeDisabled();
    await expect(detail.locator('[data-member-tuning-field="model"]')).toHaveValue("opusplan");
    await detail.locator('[data-action="reload-tuning"]').click();
    await expect(detail.locator('[data-member-tuning-field="model"]')).toBeEnabled();
    await openRail(page, "agents");
    await expect(detail.locator('.roster-history').filter({ hasText: "Assignment history" })).toBeVisible();
    await chooseInNavigation(page, "[data-destination=agents]");
    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await detail.locator('[data-trait="reasoning_level"]').scrollIntoViewIfNeeded();
    await expect(detail.locator('[data-trait="reasoning_level"]')).toBeInViewport();
    await page.screenshot({ path: info.outputPath("agents-shared-pm-tuning-400.png") });
  });

  test("Issue #4777 the PM editor offers Ultrafast only when Codex reports it", async ({ page }, info) => {
    await page.setViewportSize({ width: 400, height: 1000 });
    await page.evaluate(() => (window as any).__worksAgentsFixture.setDedicatedPm("m-idle"));
    await openRail(page, "agents");
    await chooseInNavigation(page, "[data-destination=agents]");
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').click();
    const detail = roster(page).locator('.roster-detail');
    const speed = detail.locator('[data-member-tuning-field="speed"]');
    const support = detail.locator("[data-ultrafast-support]");
    const reason = "Codex does not offer Ultrafast for tiered on this account.";
    await page.evaluate(reason => (window as any).__worksAgentsFixture.setCodexPm(reason), reason);
    await expect(speed.locator("option")).toHaveText(["Agent Settings default", "Off", "Fast"]);
    await expect(support).toHaveText(reason);
    await support.scrollIntoViewIfNeeded();
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await page.screenshot({ path: info.outputPath("agents-ultrafast-unavailable-400.png") });
    await page.evaluate(() => (window as any).__worksAgentsFixture.setCodexPm(null, null));
    await expect(support).toHaveText("Choose a model to see whether Codex offers Ultrafast for it.");
    await expect(speed.locator("option")).toHaveText(["Agent Settings default", "Off", "Fast"]);
    await page.evaluate(() => (window as any).__worksAgentsFixture.setCodexPm(null));
    await expect(support).toBeHidden();
    await speed.selectOption("ultrafast");
    await expect(detail.locator('[data-member-tuning-status]')).toHaveText("Saved");
    expect((await sent(page)).filter(message => message.kind === "set_pm_launch_profile").at(-1)).toMatchObject({ agent_id: "codex", codex_speed: "ultrafast" });
    await page.evaluate(reason => (window as any).__worksAgentsFixture.setCodexTiers(reason), reason);
    await expect(speed).toHaveValue("ultrafast");
    await expect(speed.locator('option[value="ultrafast"]')).toHaveText("Ultrafast (unavailable)");
  });

  test("Issue #9052 Traits name the model each tool starts for the chosen proficiency", async ({ page }, info) => {
    await page.evaluate(() => (window as any).__worksAgentsFixture.setCodexPm(null));
    await openRail(page, "agents");
    await chooseInNavigation(page, "[data-destination=agents]");
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').click();
    await page.setViewportSize({ width: 400, height: 1000 });
    const detail = roster(page).locator('.roster-detail');
    const proficiency = detail.locator('[data-trait="proficiency"]'), models = detail.locator("[data-level-models]");
    await expect(models).toBeHidden();
    await proficiency.selectOption("level_2");
    await expect(models).toHaveText("Model for Level 2. Claude Code: opus. Codex: gpt-8-sol. Other tools use the model set in the tool. A higher level uses up the plan's limits faster; choose a lower level for this agent to save them.");
    await proficiency.selectOption("level_3");
    await expect(models).toContainText("Claude Code: fable. Codex: no model listed now.");
    await models.scrollIntoViewIfNeeded();
    await expect(models).toBeInViewport();
    const [level, note] = [await proficiency.boundingBox(), await models.boundingBox()];
    expect(note!.y - (level!.y + level!.height)).toBeLessThan(24);
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden]):not(.agents-surface--preview)");
    await page.screenshot({ path: info.outputPath("agents-proficiency-models-400.png") });
  });

  for (const width of [1440, 400]) {
    test(`Issue #9052 a work names the model that stands in and the requested one at ${width}px`, async ({ page }, info) => {
      await openRail(page, "works");
      const models = works(page).locator(".work-row .work-model");
      await expect(models.filter({ hasText: "instead of" })).toHaveCount(0);
      await page.evaluate(() => (window as any).__worksAgentsFixture.standIn("claude-opus-5-6", "fable"));
      const shown = models.filter({ hasText: "claude-opus-5-6 (instead of fable)" }).first();
      await expect(shown).toBeAttached();
      await page.setViewportSize({ width, height: 1000 });
      await shown.scrollIntoViewIfNeeded();
      await expect(shown).toBeVisible();
      await expectNoHorizontalOverflow(page, ".works-surface:not([hidden]):not(.works-surface--preview)");
      await page.screenshot({ path: info.outputPath(`works-stand-in-model-${width}.png`) });
    });
  }

});

async function installWorksAgentsBackend(page: Page) {
  await page.addInitScript(({ projectKey }) => {
    (window as any).__gwtPlaywrightTestBridge = true;
    let standIn: { model: string; requested: string } | null = null;
    const baseWindow = (id: string, overrides: Record<string, unknown>) => ({
      id, title: id, preset: "agent", geometry: { x: 2400, y: 1400, width: 560, height: 340 }, geometry_revision: 0,
      z_index: 1, status: "running", persist: true, minimized: false, maximized: false,
      purpose_title: null, dynamic_title: null, dynamic_title_detail: null, agent_id: null, session_id: null,
      tab_group_id: "legacy-agent-group", tab_group_active: false, placement: { kind: "canvas" }, ...overrides,
    });
    const windows: any[] = [
      baseWindow("board-window", { title: "Board", preset: "board", z_index: 100 }),
      baseWindow("agent-one", { preset: "codex", agent_id: "codex", session_id: "s-one", agent_name: "Aster", dynamic_title: "Current issue", linked_issue_number: 4777 }),
      baseWindow("agent-two", { preset: "claude", agent_id: "claude", session_id: "s-two", agent_name: "Birch", dynamic_title: "Second issue", linked_issue_number: 4001, status: "waiting" }),
      baseWindow("pm-window", { preset: "claude", agent_id: "claude", session_id: "s-pm", is_pm: true, agent_name: "Yuu", title: "Project Manager", dynamic_title: "Project supervision" }),
      baseWindow("recorded-window", { preset: "codex", session_id: "s-recorded", agent_name: "Recorded only", status: "running" }),
    ];
    const assignment = (session_id: string, issue_number: number) => ({ reservation_id: `r-${session_id}`, session_id, issue_number, spec_number: null, delivery_id: null, host_id: "fixture-host", host_pid: 12345, host_started_at: 1 });
    const savedRoster = JSON.parse(sessionStorage.getItem("fixture:works-roster") || "null");
    const members: any[] = savedRoster?.members ?? [
      { agent_member_id: "m-one", agent_id: "codex", name: "Aster", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4777, last_spec_number: null, assignment: assignment("s-one", 4777), provider: "Codex", model: "Fixture model", saved_manual_profile: { agent_id: "codex", agent_member_id: "m-one", model: "saved-manual-model", reasoning: "high", runtime_target: "Host", skip_permissions: false }, issue_count: 3, landed_count: 2, active_seconds: 7200, tokens: 5000, history: [
        { session_id: "s-one", name: "Launch author", provider: "codex", model: "launch-model", issue_number: 4777, title: "Current issue", result: "Running", started_at: "2026-10-23T00:00:00Z", ended_at: null },
        { session_id: "s-earlier", role: "implementation", name: "Recorded author", provider: "claude", model: "recorded-model", issue_number: 4000, title: "Earlier slice", result: "landed", started_at: "2026-10-20T00:00:00Z", ended_at: "2026-10-20T02:00:00Z" },
        { session_id: "s-later", issue_number: 4600, title: "Later slice", result: null, started_at: "2026-10-22T00:00:00Z", ended_at: "2026-10-22T02:00:00Z" },
      ] },
      { agent_member_id: "m-two", agent_id: "claude", name: "Birch", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4001, last_spec_number: null, assignment: assignment("s-two", 4001), provider: "Claude", model: "Fixture model", issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
      { agent_member_id: "m-idle", agent_id: "codex", name: "Cedar", created_at: "2026-10-20T00:00:00Z", last_issue_number: null, last_spec_number: null, assignment: null, provider: null, model: null, issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
    ];
    for (const member of members) {
      member.saved_implementation_core ||= { agent_id: member.agent_id, model: member.saved_manual_profile?.model || null, reasoning: null, version: null, fast_mode: false };
      member.saved_implementation_core_revision ||= `core-${member.agent_member_id}-1`;
    }
    let environments = [{ id: "codex", name: "Codex pool" }, { id: "claude", name: "Claude pool" }];
    const agentPriorities: Record<string, { environment_ids: string[]; downgrade_environment_ids?: string[]; reverted_to_project: boolean }> = {};
    const executionEnvironments = () => ({ kind: "execution_environments", view: { environments, agent_priorities: agentPriorities } });
    let pmMemberId: string | null = null, pmProfileRevision = 1;
    let pmProfile = { agent_id: "claude", model: null as string | null, reasoning: null as string | null, codex_speed: undefined as string | undefined };
    let tuningChoices: any[] | undefined;
    const pmStatus = () => ({ kind: "pm_status", project_key: projectKey, configured_member_id: pmMemberId,
      configured_member_name: members.find(member => member.agent_member_id === pmMemberId)?.name,
      profile_revision: `pm-${pmProfileRevision}`, configured_agent_id: pmProfile.agent_id, configured_model: pmProfile.model,
      configured_reasoning: pmProfile.reasoning, configured_codex_speed: pmProfile.codex_speed, running_agent_id: "claude", running_model: "running-model", running_reasoning: "high", is_running: true, available: true, paused: false, auto_start: true, loop_interval_secs: 60,
      agent_options: [{ id: "claude", name: "Claude Code" }, { id: "codex", name: "Codex" }] });
    // Fixture-only backing storage models backend persistence across page reload.
    let worksPreviewLines = Number(sessionStorage.getItem("fixture:works-preview-lines") || 3);
    let revision = savedRoster?.revision ?? 3, activityRevision = 0;
    let agents: any[] = [
      { window_id: "agent-two", session_id: "s-two", runtime_incarnation: 2, issue_number: 4001, is_pm: false },
      { window_id: "agent-one", session_id: "s-one", runtime_incarnation: 1, issue_number: 4777, is_pm: false },
      { window_id: "pm-window", session_id: "s-pm", runtime_incarnation: 3, issue_number: null, is_pm: true, next_trigger: "Scan queue", user_action: "Confirm scope" },
    ];
    const sentMessages: any[] = [], rejectedRevisions: any[] = [];
    const rejectedScheduleRevisions: any[] = [];
    let queueRevision = "queue-v1:fixture-1", scheduleRevision = 7, deferredSchedule = false;
    let pendingSchedule: any = null, pendingRename: any = null, deferredRename = false, firstRenameReceipt: any = null;
    let holdCatalogs = false;
    const planned = [
      { agent_member_id: "m-one", issues: [{ issue_number: 5002, reason: "same_spec_continuation" }, { issue_number: 5003, reason: "queue_order" }] },
      { agent_member_id: "m-two", issues: [{ issue_number: 5004, reason: "queue_order" }] },
      { agent_member_id: "m-idle", issues: [] },
    ];
    let socket: FixtureWebSocket, online = true, echoInput = false, resyncText: string | null = null;
    const sockets: FixtureWebSocket[] = [];
    const workspace = () => ({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-works", recent_projects: [], tabs: [{ id: "tab-works", title: "Works Agents Fixture", project_root: "/fixture", project_key: projectKey, kind: "git", workspace: { windows, viewport: { x: 0, y: 0, zoom: 1 } } }] } });
    const rosterSnapshot = () => ({ kind: "agent_roster", roster: { project_key: projectKey, tuning_choices: tuningChoices, revision, revision_decimal: String(revision), members, capacity: members.length, recommended_capacity: 6, past_complete: true, past_contributors: [{ session_id: "s-earlier", name: "Earlier author", kind: "implementation", issue_numbers: [4000], first_posted_at: "2026-10-20T00:00:00Z", last_posted_at: "2026-10-20T02:00:00Z", post_count: 4 }], by_session: Object.fromEntries(agents.map(agent => [agent.session_id, { branch: `work/${agent.window_id}`, ahead_of_develop: 0, model: "Fixture model", provider: agent.is_pm || agent.session_id === "s-two" ? "Claude" : "Codex", last_action: "Fixture observation", elapsed_seconds: 120, warning_count: 0 }])), error: null } });
    const applyRename = (message: any) => {
      const member = members.find(member => member.agent_member_id === message.action.member_id);
      const name = message.action.name.trim();
      let error: string | null = null;
      if (message.expected_revision !== revision) error = "Agent roster changed; reload before retrying";
      else if (!member || !name || members.some(other => other !== member && other.name.trim().toLowerCase() === name.toLowerCase())) error = "Invalid display name";
      else if (member.name !== name) { member.name = name; revision++; }
      const receipt = { ...rosterSnapshot(), request_id: message.request_id };
      receipt.roster.error = error as any;
      if (!firstRenameReceipt) firstRenameReceipt = JSON.parse(JSON.stringify(receipt));
      socket.emit(receipt);
    };
    const scheduleSnapshot = () => ({ kind: "agent_schedule", schedule: { project_key: projectKey, roster_revision: revision, queue_revision: queueRevision, schedule_revision: scheduleRevision, members: members.map(member => ({ agent_member_id: member.agent_member_id, issues: planned.find(plan => plan.agent_member_id === member.agent_member_id)?.issues || [], empty_reason: planned.find(plan => plan.agent_member_id === member.agent_member_id)?.issues.length ? null : "No queued issue" })) } });
    const applySchedule = (action: any) => {
      if (action.expected_roster_revision !== revision || action.expected_queue_revision !== queueRevision || action.expected_schedule_revision !== scheduleRevision) {
        rejectedScheduleRevisions.push(action);
        socket.emit({ kind: "agent_schedule_error", project_key: projectKey, message: "Queue changed; refresh plans before retrying" });
        return;
      }
      const source = planned.find(plan => plan.agent_member_id === action.source_member_id);
      const target = planned.find(plan => plan.agent_member_id === action.target_member_id);
      const issue = source?.issues.find(issue => issue.issue_number === action.issue_number);
      if (!source || !target || !issue) throw new Error("fixture received an invalid schedule move");
      source.issues = source.issues.filter(issue => issue.issue_number !== action.issue_number);
      target.issues.push({ ...issue, reason: "assigned_by_you" }); scheduleRevision++;
      socket.emit(scheduleSnapshot());
    };
    // SPEC #5016 AC-HS1: like the backend, publish the RUN / BLOCK / IDLE / ERROR
    // aggregate of the project's agent windows; the strip and Works heading render it.
    let aggregateRevision = 0;
    const aggregate = () => {
      const statuses = windows.filter(data => ["agent", "codex", "claude"].includes(data.preset)).map(data => data.status);
      const count = (...states: string[]) => statuses.filter(status => states.includes(status)).length;
      return { kind: "project_agent_aggregate", aggregate: { running_count: count("running", "starting"),
        block_count: count("waiting", "stopped", "interrupted", "error"), idle_count: count("idle"), error_count: count("error"),
        unread: false, revision: ++aggregateRevision } };
    };
    const activity = () => ({ kind: "active_work_projection", projection: { id: "works-agents-fixture", active_works: [
      { id: "container", title: "Workspace", agents: [], works: [
        { id: "current", title: "Current issue", agents: [{ window_id: "agent-one", session_id: "s-one" }] },
      ] },
    ], board_predecessors: { current: "previous", previous: "original" }, local_agent_activity: { project_key: projectKey, host_id: "fixture-host", observed_at: new Date(1792886400000 + activityRevision++).toISOString(), agents } } });
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
      readyState = FixtureWebSocket.CONNECTING;
      inbound: string[] = [];
      constructor(public readonly url: string) {
        super(); socket = this; sockets.push(this);
        setTimeout(() => { if (online) this.open(); }, 0);
      }
      open() { this.readyState = FixtureWebSocket.OPEN; this.dispatchEvent(new Event("open")); this.emit(workspace()); this.emit(aggregate()); this.emit(rosterSnapshot()); this.emit(activity()); }
      send(raw: string) {
        const message = JSON.parse(raw); sentMessages.push(message);
        if (message.kind === "frontend_ready" && resyncText !== null) {
          this.emit(workspace()); this.emit(activity());
          this.emit({ kind: "terminal_snapshot", id: "agent-one", data_base64: btoa(resyncText) });
        }
        if (echoInput && message.kind === "terminal_input" && !message.data.startsWith("\u001b")) this.emit({ kind: "terminal_output", id: message.id, data_base64: btoa(message.data === "\r" ? "\r\n" : message.data) });
        if (message.kind === "create_window" && message.preset === "settings" && !windows.some(data => data.preset === "settings")) {
          windows.push(baseWindow("settings-window", { title: "Settings", preset: "settings", z_index: 101, surface_owner: message.surface_owner }));
          this.emit(workspace());
        }
        if (message.kind === "load_board" || message.kind === "load_board_history") {
          const entry = (id: string, body: string, audience: string[], minute: number) => ({
            id, audience, body, author: "Aster", author_kind: "agent", kind: "status", mentions: [],
            created_at: new Date(Date.UTC(2026, 9, 25, 10, minute)).toISOString(),
          });
          const older = message.kind === "load_board_history";
          this.emit({ kind: older ? "board_history_page" : "board_entries", id: message.id,
            entries: older ? (message.all ? [entry("old", "Before handoff", ["original"], 0)] : [])
              : [entry("now", "Current update", ["current"], 1), entry("general", "General update", [], 2),
                entry("other", "Other update", ["unrelated"], 3)], has_more_before: !older });
        }
        if (message.kind === "load_landed_metric") this.emit({ kind: "landed_metric", project_key: projectKey,
          request_id: message.request_id, count: 0, valid_for_ms: 120000 });
        if (message.kind === "get_system_settings") this.emit({ kind: "system_settings", language: "auto", works_preview_lines: worksPreviewLines });
        if (message.kind === "update_system_settings") {
          if (Number.isInteger(message.works_preview_lines) && message.works_preview_lines >= 3 && message.works_preview_lines <= 10) {
            worksPreviewLines = message.works_preview_lines;
            sessionStorage.setItem("fixture:works-preview-lines", String(worksPreviewLines));
            this.emit({ kind: "system_settings_updated", language: message.language, works_preview_lines: worksPreviewLines });
          } else this.emit({ kind: "system_settings_error", message: "Invalid fixture Monitor output lines" });
        }
        if (message.kind === "list_supported_agents" && !holdCatalogs) this.emit({ kind: "supported_agent_list", agents: [
          { id: "codex", name: "Codex", installed: true }, { id: "claude", name: "Claude Code", installed: true },
        ] });
        if (message.kind === "list_custom_agents" && !holdCatalogs) this.emit({ kind: "custom_agent_list", agents: [] });
        if (message.kind === "get_execution_environments") this.emit(executionEnvironments());
        if (message.kind === "set_agent_execution_environments") {
          agentPriorities[message.member_id] = { environment_ids: message.environment_ids, downgrade_environment_ids: message.downgrade_environment_ids, reverted_to_project: false };
          this.emit(executionEnvironments());
        }
        if (message.kind === "get_pm_repair") {
          this.emit({ kind: "pm_repair", project_key: projectKey, revision: "receipt-1",
            reason: "Session belongs to another project", candidates: [{ session_id: "12345678-1234-5678-9012-123456789012", agent_id: "codex", created_at: "2026-12-14T05:06:07Z" }] });
        }
        if (message.kind === "repair_pm_registration") this.emit({ kind: "pm_repair", project_key: projectKey, saved: true });
        if (message.kind === "set_pm_launch_profile") {
          const success = message.project_key === projectKey && message.member_id === pmMemberId && message.expected_profile_revision === `pm-${pmProfileRevision}`;
          if (success) { pmProfile = { agent_id: message.agent_id, model: message.model, reasoning: message.reasoning, codex_speed: message.codex_speed }; pmProfileRevision++; }
          this.emit({ kind: "pm_launch_profile_result", project_key: projectKey, member_id: message.member_id, request_id: message.request_id, success, retryable: true,
            profile_revision: `pm-${pmProfileRevision}`, profile: pmProfile, message: success ? null : "Profile changed" }); this.emit(pmStatus());
        }
        if (message.kind === "agent_roster") {
          if (message.action.kind === "set_tuning") {
            const member = members.find(member => member.agent_member_id === message.action.member_id);
            if (!member || member.saved_implementation_core_revision !== message.action.expected_core_revision) {
              this.emit({ kind: "agent_roster_error", project_key: projectKey, request_id: message.request_id, message: "Core changed" }); return;
            }
            member.saved_implementation_core = { ...member.saved_implementation_core, model: message.action.model, reasoning: message.action.reasoning,
              ...Object.fromEntries(["runtime_target"].filter(field => Object.hasOwn(message.action, field)).map(field => [field, message.action[field]])) };
            revision++; member.saved_implementation_core_revision = `core-${member.agent_member_id}-${revision}`;
            this.emit({ ...rosterSnapshot(), request_id: message.request_id }); return;
          }
          if (message.action.kind === "rename") {
            if (deferredRename) pendingRename = message;
            else applyRename(message);
            return;
          }
          if (message.action.kind !== "read" && message.expected_revision !== revision) { rejectedRevisions.push(message); this.emit(rosterSnapshot()); return; }
          if (message.action.kind === "add") { members.push({ agent_member_id: "m-added", agent_id: message.action.agent_id || "codex", name: message.action.name, pm_eligible: message.action.pm_eligible === true, created_at: "2026-10-25T00:00:00Z", last_issue_number: null, last_spec_number: null, assignment: null, provider: null, model: null, history: [], issue_count: 0, landed_count: 0, active_seconds: 0, tokens: 0 }); revision++; }
          if (message.action.kind === "move") { const index = members.findIndex(member => member.agent_member_id === message.action.member_id), target = index + (message.action.direction === "up" ? -1 : 1); if (index >= 0 && target >= 0 && target < members.length) { [members[index], members[target]] = [members[target], members[index]]; revision++; } }
          if (message.action.kind === "set_traits") { const member = members.find(member => member.agent_member_id === message.action.member_id); if (member) { member.traits = message.action.traits; revision++; } }
          if (message.action.kind === "set_avatar") { const member = members.find(member => member.agent_member_id === message.action.member_id); if (member) { member.avatar = message.action.avatar; revision++; } }
          if (message.action.kind === "remove") { const index = members.findIndex(member => member.agent_member_id === message.action.member_id); if (index >= 0 && members[index].agent_member_id !== pmMemberId && !members[index].assignment) { members.splice(index, 1); revision++; } }
          if (message.action.kind !== "read") sessionStorage.setItem("fixture:works-roster", JSON.stringify({ members, revision }));
          this.emit({ ...rosterSnapshot(), request_id: message.request_id });
          if (message.action.kind === "read" && pmMemberId) this.emit(pmStatus());
        }
        if (message.kind === "agent_switch" && message.action.kind === "read") {
          this.emit({ kind: "agent_switch", snapshot: {
            project_key: projectKey, request_id: message.action.request_id, intents: [],
          } });
        }
        if (message.kind === "agent_schedule") {
          if (message.action.kind === "read") this.emit(scheduleSnapshot());
          else if (deferredSchedule) pendingSchedule = message.action;
          else applySchedule(message.action);
        }
      }
      emit(payload: unknown) {
        // Keep one ordered WebSocket stream across Playwright clock ticks.
        this.inbound.push(JSON.stringify(payload));
        if (this.inbound.length !== 1) return;
        const deliver = () => {
          this.dispatchEvent(new MessageEvent("message", { data: this.inbound[0] }));
          // Reentrant emit must see this packet until dispatch finishes.
          this.inbound.shift();
          if (this.inbound.length) setTimeout(deliver, 0);
        };
        setTimeout(deliver, 0);
      }
      close() { this.readyState = FixtureWebSocket.CLOSED; this.dispatchEvent(new CloseEvent("close")); }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
    (window as any).__worksAgentsFixture = {
      sent: sentMessages, members, rejectedRevisions, rejectedScheduleRevisions,
      setRunningPmName(name: string) {
        windows.find(data => data.id === "pm-window").agent_name = name;
        socket.emit(workspace());
      },
      echoInputForWorks() { echoInput = true; },
      rebindForWorks() {
        windows.find(data => data.id === "agent-one").session_id = "rebound-session";
        agents = [{ window_id: "agent-one", session_id: "rebound-session", runtime_incarnation: 9, issue_number: 4777, is_pm: false }];
        resyncText = "fresh rebound snapshot\r\n";
        socket.emit(workspace()); socket.emit(activity());
      },
      loseWorksProof(phase: string) {
        if (phase === "clear") { online = false; sockets.filter(item => item.readyState === FixtureWebSocket.OPEN).forEach(item => item.close()); return; }
        const event: any = phase === "unknown"
          ? { kind: "local_agent_activity", activity: { ...activity().projection.local_agent_activity, agents: null } }
          : workspace();
        if (phase === "catalog") event.workspace.tabs[0].workspace.windows = windows.filter(data => data.id !== "agent-one");
        window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: event }));
      },
      restoreWorksProof(phase: string) {
        if (phase === "clear") {
          online = true;
          const connecting = sockets.filter(item => item.readyState === FixtureWebSocket.CONNECTING);
          if (!connecting.length) throw new Error("transport has not created its reconnect socket");
          connecting.forEach(item => item.open());
        } else socket.emit(phase === "catalog" ? workspace() : activity());
      },
      setCodexTiers(reason: string | null) {
        tuningChoices = [{ id: "claude", name: "Claude Code", models: [], level_models: { level_1: "sonnet", level_2: "opus", level_3: "fable" } }, { id: "codex", name: "Codex", default_model: "tiered", level_models: { level_1: "gpt-7-terra", level_2: "gpt-8-sol", level_3: null },
          models: [{ value: "tiered", label: "Tiered", reasoning_options: [], ultrafast_unavailable_reason: reason }] }];
        socket.emit(rosterSnapshot());
      },
      setCodexPm(reason: string | null, model: string | null = "tiered") {
        pmProfile = { agent_id: "codex", model, reasoning: null, codex_speed: undefined }; pmProfileRevision++;
        this.setCodexTiers(reason); socket.emit(pmStatus());
      },
      setDedicatedPm(id: string) {
        pmMemberId = id;
        for (const member of members) {
          member.is_pm = member.agent_member_id === id;
          member.pm_project_key = member.is_pm ? projectKey : null;
          member.traits = { ...member.traits, dedicated_pm: member.is_pm };
        }
        revision++;
        socket.emit(rosterSnapshot());
        socket.emit(pmStatus());
      },
      pmStarting() {
        socket.emit({ ...pmStatus(), is_running: false, is_starting: true,
          running_agent_id: null, running_model: null, running_reasoning: null });
      },
      pmRestoreFailure() {
        socket.emit({ ...pmStatus(), is_running: false, start_block: {
          kind: "launch_failed", reason: "The saved Session is no longer marked for restore",
          restart_clears_it: true,
          required_operation: "Use Restart Project Manager in Agents to retry. If the saved conversation cannot be resumed, choose Restart with New Conversation in Agents.",
        } });
      },
      restartRejected() {
        socket.emit({ kind: "pm_restart_rejected", project_key: pmStatus().project_key,
          message: "Restart request declined. PM Session repo_hash mismatch. Use Repair PM registration in Agents." });
      },
      pmRecovery() {
        socket.emit({ ...pmStatus(), is_running: false, paused: true, start_block: {
          kind: "registration_review", reason: "Session belongs to another project", restart_clears_it: false,
          required_operation: "Check the registration.",
        } });
        socket.emit({ kind: "issue_monitor_status", status: { enabled: false, active_count: 1,
          drain: { deadline_ms: 1, targets: [{ issue_number: 4777, window_id: "agent-one" }] } } });
      },
      pmUnknown() { socket.emit({ ...pmStatus(), profile_revision: null, configured_agent_id: null }); },
      holdCatalogs() { holdCatalogs = true; },
      reconnectCatalogs() { holdCatalogs = false; socket.close(); },
      deferRename() { deferredRename = true; },
      releaseRename() { const message = pendingRename; pendingRename = null; if (message) applyRename(message); },
      replayRename() { if (firstRenameReceipt) socket.emit(firstRenameReceipt); },
      renameElsewhere(name: string) { members[0].name = name; revision++; socket.emit(rosterSnapshot()); },
      deleteEnvironment(id: string) {
        environments = environments.filter(environment => environment.id !== id);
        for (const priority of Object.values(agentPriorities)) {
          if (!priority.environment_ids.includes(id)) continue;
          priority.environment_ids = priority.environment_ids.filter(environmentId => environmentId !== id);
          priority.reverted_to_project = priority.environment_ids.length === 0;
        }
        socket.emit(executionEnvironments());
      },
      activityForWorks(session_id: string, runtime_incarnation: number) {
        agents = [{ window_id: "agent-one", session_id, runtime_incarnation, issue_number: 4777,
          is_pm: false, current_task: `Live ${session_id}` }];
        socket.emit(activity());
      },
      catalogForWorks(session_id: string, placement: string) {
        const event = workspace();
        const tab = event.workspace.tabs[0];
        tab.workspace.windows = windows.map(data => data.id === "agent-one" ? { ...data, session_id } : data);
        if (placement === "background") {
          event.workspace.tabs.unshift({ ...tab, id: "empty-tab", workspace: { ...tab.workspace, windows: [] } });
          event.workspace.active_tab_id = "empty-tab";
        } else if (placement === "empty") {
          event.workspace.tabs = [];
          event.workspace.active_tab_id = "";
        }
        socket.emit(event);
      },
      workspaceTitle(title: string) { windows.find(data => data.id === "agent-one").dynamic_title = title; socket.emit(workspace()); },
      workspaceStatus(status: string) { windows.find(data => data.id === "agent-one").status = status; socket.emit(workspace()); socket.emit(aggregate()); },
      attachmentProgress() {
        const requests = sentMessages.filter(message => message.kind === "attach_files" && message.id === "agent-one");
        if (requests.length !== 1) throw new Error("Expected one telemetry attachment request");
        const [request] = requests;
        if (!request.operation_id || !request.expected_target) throw new Error("Telemetry attachment request has no captured identity");
        socket.emit({ kind: "attachment_progress", id: request.id,
          operation_id: request.operation_id, expected_target: request.expected_target,
          phase: "staging", file_index: 0, file_count: 1, filename: "fixture.txt", bytes_done: 8, bytes_total: 16, message: null });
      },
      remountInKanban() {
        windows.push(baseWindow("telemetry-kanban", { preset: "agent_kanban", title: "Telemetry Kanban" }));
        windows.find(data => data.id === "agent-one").placement = {
          kind: "agent_kanban", board_id: "telemetry-kanban", lane_id: "active", order: 0, collapsed: false,
        };
        socket.emit(workspace());
      },
      reorderMembers(ids: string[]) {
        members.splice(0, members.length, ...ids.map(id => members.find(member => member.agent_member_id === id)));
        revision++;
        sessionStorage.setItem("fixture:works-roster", JSON.stringify({ members, revision }));
        socket.emit(rosterSnapshot());
      },
      currentIdentity() { return { windows: windows.filter(data => data.session_id).map(({ id, session_id, status }) => ({ id, session_id, status })), agents, assignments: members.map(member => ({ member_id: member.agent_member_id, assignment: member.assignment })) }; },
      deferSchedule() { deferredSchedule = true; },
      changeQueueRevision() { queueRevision = "queue-v1:fixture-2"; },
      releaseSchedule() { if (!pendingSchedule) throw new Error("no schedule mutation is pending"); const action = pendingSchedule; pendingSchedule = null; applySchedule(action); },
      output(id: string, text: string) { socket.emit({ kind: "terminal_output", id, data_base64: btoa(text) }); },
      bindReviewer() {
        const reviewer = members.find(member => member.agent_member_id === "m-idle");
        reviewer.assignment = { ...assignment("s-review", 4000), role: "review" };
        agents.find(agent => agent.session_id === "s-review").agent_name = reviewer.name;
        Object.assign(windows.find(data => data.id === "review-window")!, { agent_name: reviewer.name, agent_member_id: reviewer.agent_member_id });
        revision++;
        socket.emit(rosterSnapshot());
        socket.emit(workspace());
        socket.emit(activity());
      },
      updateReview(issue_number: number, runtime_incarnation: number) {
        agents = agents.map(agent => agent.window_id === "review-window" ? { ...agent, issue_number, runtime_incarnation } : agent);
        socket.emit(activity());
      },
      reviewWindow(issue_number: number) {
        windows.push(baseWindow("review-window", { preset: "codex", agent_id: "codex", session_id: "s-review", agent_name: "Uta", dynamic_title: `Review · Issue #${issue_number}`, linked_issue_number: issue_number }));
        agents = [...agents, { window_id: "review-window", session_id: "s-review", runtime_incarnation: 1, issue_number,
          is_pm: false, review_dispatch: true, agent_name: "Uta" }];
        socket.emit(workspace());
        socket.emit(activity());
      },
      census(ids: string[] | null) {
        if (ids !== null) agents = agents.filter(agent => ids.includes(agent.window_id));
        const snapshot = activity().projection.local_agent_activity;
        socket.emit({ kind: "local_agent_activity", activity: { ...snapshot, agents: ids === null ? null : agents } });
      },
      execution(effective_state: string) {
        socket.emit({ kind: "project_execution_status", status: {
          project_key: projectKey, generation: 1, revision: 1, effective_state,
        } });
      },
      monitorActive(active_count: number, needs_human_count?: number | null) {
        socket.emit({ kind: "issue_monitor_status", status: {
          enabled: true, state: "active", queue_len: 0, active_count, max_active_agents: 3, needs_human_count,
        } });
      },
      status(id: string, status: string) { const data = windows.find(data => data.id === id); if (data) data.status = status; socket.emit({ kind: "terminal_status", id, status }); socket.emit(aggregate()); },
      retire(id: string, immediate: boolean) { agents = agents.filter(agent => agent.window_id !== id); const event = activity(); if (immediate) window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: event })); else socket.emit(event); },
      error(message: string) { socket.emit({ kind: "agent_roster_error", project_key: projectKey, message }); },
      standIn(model: string, requested: string) { standIn = { model, requested }; this.usage(); },
      usage(quality = "measured", inputTokens = 0, fleetTail = [0, 0], immediate = false) {
        const measured = quality === "measured", value = measured ? 0 : null;
        const send = (event: unknown) => immediate ? window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: event })) : socket.emit(event);
        send({ kind: "provider_usage", accounts: [], consumption: [], sessions: agents.map(agent => ({
          session_id: agent.session_id, provider_session_id: `provider-${agent.session_id}`,
          provider: agent.is_pm || agent.session_id === "s-two" ? "claude_code" : "codex", project_path: "/fixture",
          model: standIn?.model ?? "Fixture model", ...(standIn ? { substituted_for: standIn.requested } : {}), active: true, input_tokens: 0, cache_read_tokens: 0, cache_creation_tokens: 0,
          output_tokens: 0, total_tokens: 0, reported_context_left_pct: 0, context_used_tokens: null,
          context_limit_tokens: null, context_left_pct: null, limit_reached: false, eligible: true,
          state: quality === "unavailable" ? { kind: "unavailable", reason: "Fixture transcript cannot be read" } : { kind: "ok" },
          telemetry: quality === "unavailable" ? null : { source: "fixture-reported", quality,
            observed_at: "2026-10-24T23:59:30Z", today_tokens: measured ? inputTokens : null, today_input_tokens: measured ? inputTokens : null,
            today_cache_read_tokens: value, today_cache_creation_tokens: value, today_output_tokens: value,
            minute_buckets: Array.from({ length: 30 }, (_, index) => ({
              started_at: new Date(1792884600000 + index * 60000).toISOString(), tokens: measured && index >= 28 ? fleetTail[index - 28] : value,
            })),
          },
        })) });
      },
    };
  }, { projectKey: APP_PROJECT_KEY });
}
