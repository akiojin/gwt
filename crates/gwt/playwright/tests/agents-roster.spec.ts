/* Issue #4777 T-19: the project's Agent history, and the Project Manager's settings and strip.
 * Uses the surface-rail fixture's real assets + EventTarget WebSocket boundary.
 * No process liveness is inferred from this transport fixture; live provider
 * exit and owned GUI restart are covered by the separate live acceptance suite.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { startWorksManagedSource } from "./_helpers/works-managed-source";
import { openAgent } from "./_helpers/agent-entry";
import { historyRow } from "./_helpers/agent-history";
import { chooseInNavigation } from "./_helpers/navigation";
import { openPmSettings } from "./_helpers/pm-settings";

const appUrl = process.env.GWT_PLAYWRIGHT_BASE_URL
  ? new URL(new URL(APP_URL).pathname, process.env.GWT_PLAYWRIGHT_BASE_URL).href
  : APP_URL;
const capturedErrors = new WeakMap<Page, string[]>();
const main = (page: Page) => page.getByRole("region", { name: "Main pane", exact: true });
const roster = (page: Page) => main(page).locator(".agents-surface");
const row = (page: Page, session: string) => historyRow(roster(page), session);
const openRail = (page: Page, surface: string) => chooseInNavigation(page, `.project-screens [data-surface="${surface}"]`);
const sent = (page: Page) => page.evaluate(() => [...(window as any).__agentsFixture.sent]);

async function expectNoHorizontalOverflow(page: Page, selector: string) {
  await expect.poll(() => page.locator(selector).evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
}

test.describe("Agent history and Project Manager", () => {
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
    await installAgentsBackend(page);
    await page.goto(managedSource
      ? new URL(new URL(APP_URL).pathname, managedSource.url).href
      : appUrl);
    await expect(page.locator('.workspace-window[data-id="agent-one"]')).toBeAttached();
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
    if (failures.length > 1) throw new AggregateError(failures, "Assertions and source post proof failed");
  });

  test("Issue #6362 the shared census says which sessions run now, and the strip keeps the server's counts", async ({ page }, info) => {
    // SPEC #5016 AC-HS1: the strip renders the server aggregate (recorded-window
    // included); census changes below never recount it.
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-waiting")).toHaveText("1");
    await page.evaluate(() => (window as any).__agentsFixture.output("agent-one", "Waiting for background terminal\r\n"));
    await openRail(page, "agents");
    const result = (id: string) => row(page, id).locator(".agent-history__result");
    await expect(result("s-one")).toHaveText("Working");
    await expect(row(page, "s-two").locator(".agent-history__task")).toContainText("#4001");
    await expect(row(page, "s-pm").locator(".agent-history__tool")).toContainText("Project Manager");
    await page.screenshot({ path: info.outputPath("issue-6362-background-busy.png") });
    // What is not known now is told as it was recorded.
    await page.evaluate(() => (window as any).__agentsFixture.census(null));
    await expect(result("s-one")).toHaveText("Running");
    await expect(row(page, "s-one").locator('[data-action="open-session"]')).toHaveCount(0);
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await page.evaluate(() => (window as any).__agentsFixture.census(["pm-window", "agent-one"]));
    await expect(result("s-one")).toHaveText("Working");
    await expect(row(page, "s-two")).toHaveCount(0);
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-waiting")).toHaveText("1");
    await page.evaluate(() => (window as any).__agentsFixture.census(["pm-window"]));
    await expect(result("s-one")).toHaveText("Not running now");
    await expect(page.locator("#op-strip-running")).toHaveText("3");

    // An idle child still works on its task while its runtime is counted as IDLE.
    await page.evaluate(() => {
      (window as any).__agentsFixture.activityFor("s-one", 1);
      (window as any).__agentsFixture.status("agent-one", "idle");
    });
    await expect(result("s-one")).toHaveText("Working");
    await expect(page.locator("#op-strip-running")).toHaveText("2");
    await expect(page.locator("#op-strip-idle")).toHaveText("1");
    await page.evaluate(() => (window as any).__agentsFixture.workspaceStatus("waiting"));
    await expect(page.locator("#op-strip-waiting")).toHaveText("2");
    await page.evaluate(() => (window as any).__agentsFixture.status("agent-one", "running"));
    await expect(page.locator("#op-strip-running")).toHaveText("3");

    // A reservation of the queue retains its slot without inventing a session.
    await page.evaluate(() => {
      (window as any).__agentsFixture.census([]);
      (window as any).__agentsFixture.monitorActive(1);
    });
    await expect(result("s-one")).toHaveText("Not running now");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Running · 0 queued · 1 of 3 active");
  });

  test("Issue #7035 a review that runs now is a row of its own and opens its terminal", async ({ page }, info) => {
    await openRail(page, "agents");
    await expect(row(page, "s-review")).toHaveCount(0);
    await page.evaluate(() => (window as any).__agentsFixture.reviewWindow(4000));
    const review = row(page, "s-review");
    await expect(review.locator(".agent-history__task")).toContainText("#4000");
    await expect(review.locator(".agent-history__tool")).toContainText("Review");
    await expect(roster(page)).not.toContainText("Uta");
    const open = review.locator('[data-action="open-session"]');
    const button = await open.elementHandle();
    await open.focus();
    await page.evaluate(() => (window as any).__agentsFixture.updateReview(4001, 1));
    await expect(review.locator(".agent-history__task")).toContainText("#4001");
    expect(await button!.evaluate(node => document.activeElement === node)).toBe(true);
    // The next run is another row, so no button changes its target.
    await page.evaluate(() => (window as any).__agentsFixture.updateReview(4000, 2));
    await expect(review).toHaveAttribute("data-session-id", "s-review:2");
    expect(await button!.evaluate(node => node.isConnected)).toBe(false);
    await page.evaluate(() => (window as any).__agentsFixture.echoTyping());
    for (const width of [1440, 400]) {
      await page.setViewportSize({ width, height: 1000 });
      await open.focus(); await open.press("Enter");
      const terminal = await openAgent(page, "review-window");
      const native = terminal.locator(".xterm");
      if (width === 1440) await native.evaluate(node => { (window as any).__reviewNative = node; });
      expect(await native.evaluate(node => node === (window as any).__reviewNative)).toBe(true);
      await page.evaluate(() => (window as any).__agentsFixture.output("review-window", "Review output\r\n"));
      await expect.poll(() => page.evaluate(() => window.__gwtTerminalTestApi!.bufferText("review-window"))).toContain("Review output");
      await terminal.locator(".xterm-helper-textarea").press("r");
      expect((await sent(page)).some(message => message.kind === "terminal_input" && message.id === "review-window" && message.data === "r")).toBe(true);
      await openRail(page, "agents");
      await expectNoHorizontalOverflow(page, ".agents-surface");
      await page.screenshot({ path: info.outputPath(`review-row-${width}.png`) });
    }
  });

  test("a running row opens its live terminal, also when its text changes under a held key", async ({ page }) => {
    const terminal = await openAgent(page, "agent-one");
    await terminal.locator(".xterm").evaluate(node => { (window as any).__agentNativeTerminal = node; });
    const input = terminal.locator(".xterm-helper-textarea"); await input.focus();
    await input.press("Escape"); await input.press("q");
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "terminal_input").map(message => message.data)).toEqual(["\u001b", "q"]);
    await openRail(page, "agents");
    const open = row(page, "s-one").locator('[data-action="open-session"]');
    await open.focus();
    await open.evaluate(node => { (window as any).__focusedHistoryAction = node; });
    await page.keyboard.down("Space");
    await page.evaluate(() => (window as any).__agentsFixture.historyTitle("s-one", "Updated title"));
    await expect(row(page, "s-one").locator(".agent-history__task")).toHaveText("#4777 Updated title");
    expect(await open.evaluate(node => node === (window as any).__focusedHistoryAction)).toBe(true);
    await expect(open).toBeFocused();
    await page.keyboard.up("Space");
    await expect(main(page).locator(".task-talk")).toBeVisible();
    await openAgent(page, "agent-one");
    expect(await terminal.locator(".xterm").evaluate(node => node === (window as any).__agentNativeTerminal)).toBe(true);
  });

  test("the history is one list by task, keeps through errors, reload and reconnect, and names nobody", async ({ page }, info) => {
    await openRail(page, "agents");
    await expect(roster(page).getByRole("tab")).toHaveCount(0);
    await expect(roster(page).locator("img, input, select"), "nobody is listed or edited here").toHaveCount(0);
    await expect(roster(page)).not.toContainText("saved-manual-model");
    await expect(roster(page)).not.toContainText(/Aster|Birch|Cedar|Yuu/);
    const ids = () => roster(page).locator(".agent-history__row").evaluateAll(rows => rows.map(item => (item as HTMLElement).dataset.sessionId!.split(":")[0]));
    // Those that run now come first, then the recorded ones from the newest.
    await expect.poll(async () => (await ids()).slice(3)).toEqual(["s-later", "s-earlier"]);
    expect((await ids()).slice(0, 3).sort()).toEqual(["s-one", "s-pm", "s-two"]);
    const recorded = row(page, "s-earlier");
    await expect(recorded.locator(".agent-history__task")).toHaveText("#4000 Earlier slice");
    await expect(recorded.locator(".agent-history__tool")).toHaveText("Implementation · Claude Code · recorded-model");
    await expect(recorded.locator(".agent-history__period")).toHaveText("2026-10-20 00:00 – 2026-10-20 02:00");
    const details = recorded.locator('[data-action="details"]');
    await expect(recorded.locator(".agent-history__details")).toBeHidden();
    await details.click();
    await expect(details).toHaveAttribute("aria-expanded", "true");
    await expect(recorded.locator(".agent-history__details")).toContainText("Name in the old recordRecorded author");
    await page.screenshot({ path: info.outputPath("agent-history.png") });

    const open = row(page, "s-one").locator('[data-action="open-session"]');
    await open.evaluate(button => {
      (window as any).__agentsFixture.retire("agent-one", true);
      (button as HTMLButtonElement).click();
    });
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await expect(open).toHaveCount(0);
    await expect(row(page, "s-one").locator(".agent-history__result")).toHaveText("Not running now");
    await page.evaluate(() => (window as any).__agentsFixture.error("Roster readback unavailable"));
    await expect(roster(page).locator(".agent-history__error")).toHaveText("Roster readback unavailable");
    await expect(row(page, "s-earlier")).toBeVisible();

    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface");
    await page.screenshot({ path: info.outputPath("agent-history-400.png") });
    await page.reload();
    await openRail(page, "agents");
    await expect(row(page, "s-earlier")).toBeVisible();
    await expect(roster(page).locator(".agent-history__error")).toBeHidden();
    const readyBefore = (await sent(page)).filter(message => message.kind === "frontend_ready").length;
    await page.evaluate(() => (window as any).__agentsFixture.reconnect());
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "frontend_ready").length).toBeGreaterThan(readyBefore);
    await expect(row(page, "s-earlier")).toBeVisible();
    expect((await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read")).toEqual([]);
  });

  // SPEC #6476 T-005g (AC-1): on a phone every control is a 44px tap target;
  // wider layouts keep their sizes.
  test("Agent history controls are 44px tap targets on a phone and keep their desktop size", async ({ page }, info) => {
    await openRail(page, "agents");
    await expect(row(page, "s-one")).toBeVisible();
    await row(page, "s-one").locator('[data-action="details"]').click();
    const controls = ".agents-surface button:visible";
    const sizes = () => page.locator(controls).evaluateAll(nodes => nodes.filter(node => node.isConnected).map(node => {
      const box = node.getBoundingClientRect();
      return { name: node.textContent!.trim().slice(0, 40), width: box.width, height: box.height };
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
      const measured = await sizes();
      expect(measured.length, `controls at ${width}px`).toBeGreaterThan(2);
      for (const control of measured) {
        expect(control.height, `${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(control.width, `${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
      }
      await expectNoHorizontalOverflow(page, ".agents-surface");
      await page.screenshot({ path: info.outputPath(`agent-history-controls-${width}.png`) });
    }
  });

  test("#8920 explains why switching is disabled", async ({ page }) => {
    await openRail(page, "agents");
    await row(page, "s-one").locator('[data-action="details"]').click();
    const plan = row(page, "s-one").locator('.agent-history__next li[data-issue-number="5002"]');
    const next = plan.locator('[data-action="switch-next"]');
    await expect(next).toBeEnabled();
    await page.evaluate(project_key => window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "agent_switch_error", project_key, message: "Switch status unavailable" },
    })), APP_PROJECT_KEY);
    const reason = "The last switch could not be checked. Open this screen again.";
    await expect(next).toBeDisabled();
    await expect(next).toHaveAccessibleDescription(reason);
    await expect(plan.getByText(reason)).toBeVisible();
  });

  test("a running row holds its next tasks, and switching asks once for the first", async ({ page }, info) => {
    await openRail(page, "agents");
    const currentIdentity = await page.evaluate(() => (window as any).__agentsFixture.currentIdentity());
    await row(page, "s-one").locator('[data-action="details"]').click();
    const plans = row(page, "s-one").locator(".agent-history__next li");
    await expect(plans.locator("strong")).toHaveText(["#5002", "#5003"]);
    await expect(plans.locator("span")).toHaveText(["Same SPEC continuation", "Queue order"]);
    await expect(row(page, "s-one").locator('[data-action="switch-next"]')).toHaveCount(1);
    await expect(row(page, "s-earlier").locator(".agent-history__next")).toHaveCount(0);
    await row(page, "s-one").locator('[data-action="switch-next"]').click();
    await expect(roster(page).getByRole("list", { name: "Task switches" })).toHaveText("#4777 → #5002 · Waiting for an answer…");
    await expect(row(page, "s-one").locator('[data-action="switch-next"]')).toBeDisabled();
    const requests = (await sent(page)).filter(message => message.kind === "agent_switch" && message.action.kind === "request");
    expect(requests).toHaveLength(1);
    expect(requests[0].action).toMatchObject({ member_id: "m-one", expected_roster_revision: 3, target_issue_number: 5002 });
    expect(await page.evaluate(() => (window as any).__agentsFixture.currentIdentity())).toEqual(currentIdentity);
    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface");
    await page.screenshot({ path: info.outputPath("agent-history-next-400.png") });
  });

  // Issue #7646 AC-7: a page can be opened on the project's agents.
  test("Issue #7646 a project page opened with ?view=agents shows the agent history", async ({ page }) => {
    const url = new URL(page.url()); url.searchParams.set("view", "agents");
    await page.goto(url.href);
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await expect(roster(page).locator('.agent-history__rows .agent-history__row').first()).toBeVisible();
    expect(new URL(page.url()).searchParams.has("view")).toBe(false);
  });

  test("Issue #8623 offers a new PM conversation after a restore failure", async ({ page }, info) => {
    const panel = await openPmSettings(page);
    await page.evaluate(() => (window as any).__agentsFixture.pmRestoreFailure());
    const status = panel.locator('[data-role="pm-running-as"]');
    await expect(status).toContainText("The saved Session is no longer marked for restore");
    await expect(status).toContainText("choose Restart with New Conversation there");
    const restart = panel.getByRole("button", { name: "Restart with New Conversation" });
    await expect(restart).toBeEnabled();
    await page.screenshot({ path: info.outputPath("pm-restore-failure.png") });
    await restart.click();
    await page.locator('[role="alertdialog"] [data-confirm="yes"]').click();
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "restart_pm_agent"))
      .toEqual([{ kind: "restart_pm_agent", new_conversation: true }]);
  });

  test("#8521 strip and Settings follow PM and project changes without another Monitor event", async ({ page }, info) => {
    await page.setViewportSize({ width: 1278, height: 800 });
    const panel = await openPmSettings(page);
    const strip = page.locator("#op-strip-issue-monitor");
    const value = page.locator("#op-strip-issue-monitor-value");
    const patrol = panel.locator('[data-role="pm-autonomy-status"]');
    await page.evaluate(() => {
      const f = (window as any).__agentsFixture;
      f.setDedicatedPm("m-idle");
      f.execution("running");
      f.monitorActive(1, 2);
    });
    await expect(patrol).toBeVisible();
    await expect(patrol).toHaveText("Run automatically is on");
    await expect(strip).toHaveAttribute("title", /Run automatically is on/);
    await page.evaluate(() => (window as any).__agentsFixture.pmStarting());
    const line = panel.locator('[data-role="pm-running-as"]');
    await expect(line).not.toContainText("Running as:");
    await page.screenshot({ path: info.outputPath("pm-starting-1278.png") });
    await expect(line).toHaveText("Starting");
    await expect(panel.locator('[data-role="pm-autonomy-status"]')).toBeHidden();
    await expect(panel.locator('[data-role="pm-restart"]')).toBeInViewport();
    await expect(value).toHaveText("PM starting · 0 queued · 1 of 3 active");
    await expect(page.locator("#app-foot-pm")).toHaveAttribute("data-pm-state", "starting");
    await page.evaluate(() => (window as any).__agentsFixture.pmRestoreFailure());
    await expect(patrol).toBeHidden();
    await expect(value).toHaveText("PM stopped · 0 queued · 1 of 3 active");
    await expect(strip).toHaveAttribute("data-state", "pm_stopped");
    await expect(strip).toHaveAttribute("title", /no longer marked for restore/);
    await page.evaluate(() => (window as any).__agentsFixture.execution("stopped"));
    await expect(value).toHaveText("Project stopped · 0 queued · 1 of 3 active");
    await expect(strip).toHaveAttribute("data-state", "project_stopped");
    await expect(page.locator("#op-strip-needs-human")).toContainText("2");
    await page.evaluate(() => (window as any).__agentsFixture.setDedicatedPm("m-idle"));
    await expect(patrol).toHaveText("Stopped with the project");
    await expect(strip).toHaveAttribute("title", /Stopped with the project/);
  });

  test("Issue #8530 shows the PM restart refusal next to the repair action", async ({ page }, info) => {
    const panel = await openPmSettings(page);
    await page.evaluate(() => (window as any).__agentsFixture.pmRestoreFailure());
    await panel.locator('[data-role="pm-restart"]').click({ timeout: 6000 });
    await page.locator('[role="alertdialog"] [data-confirm="yes"]').click();
    await expect.poll(async () => (await sent(page)).some(event => event.kind === "restart_pm_agent")).toBe(true);
    await page.evaluate(() => (window as any).__agentsFixture.restartRejected());
    await expect(panel.getByRole("alert")).toContainText("repo_hash");
    await expect(panel.getByRole("button", { name: "Choose again" })).toBeEnabled();
    await panel.screenshot({ path: info.outputPath("pm-restart-rejected.png") });
  });

  test("Issue #8553 repairs only the selected PM Session and confirms an overdue force stop", async ({ page }, info) => {
    const panel = await openPmSettings(page);
    await page.evaluate(() => (window as any).__agentsFixture.pmRecovery());
    await panel.getByRole("button", { name: "Choose again" }).click();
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
    await expectNoHorizontalOverflow(page, '[data-settings-panel="pm"]');
    await register.click();
    await page.locator('[role="alertdialog"] [data-confirm="yes"]').click();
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
    await page.evaluate(() => (window as any).__agentsFixture.loseProof("clear"));
    await dialog.getByRole("button", { name: "Force stop", exact: true }).click();
    await expect(page.getByText("Force stop was not sent.", { exact: false })).toBeVisible();
    await page.clock.runFor(1100);
    await page.evaluate(() => {
      (window as any).__agentsFixture.restoreProof("clear");
      (window as any).__agentsFixture.pmRecovery();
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

});

async function installAgentsBackend(page: Page) {
  await page.addInitScript(({ projectKey }) => {
    (window as any).__gwtPlaywrightTestBridge = true;
    const baseWindow = (id: string, overrides: Record<string, unknown>) => ({
      id, title: id, preset: "agent", geometry: { x: 2400, y: 1400, width: 560, height: 340 }, geometry_revision: 0,
      z_index: 1, status: "running", persist: true, minimized: false, maximized: false,
      purpose_title: null, dynamic_title: null, dynamic_title_detail: null, agent_id: null, session_id: null,
      tab_group_id: "legacy-agent-group", tab_group_active: false, placement: { kind: "canvas" }, ...overrides,
    });
    const windows: any[] = [
      baseWindow("agent-one", { preset: "codex", agent_id: "codex", session_id: "s-one", agent_name: "Aster", dynamic_title: "Current issue", linked_issue_number: 4777 }),
      baseWindow("agent-two", { preset: "claude", agent_id: "claude", session_id: "s-two", agent_name: "Birch", dynamic_title: "Second issue", linked_issue_number: 4001, status: "waiting" }),
      baseWindow("pm-window", { preset: "claude", agent_id: "claude", session_id: "s-pm", is_pm: true, agent_name: "Yuu", title: "Project Manager", dynamic_title: "Project supervision" }),
      baseWindow("recorded-window", { preset: "codex", session_id: "s-recorded", agent_name: "Recorded only", status: "running" }),
    ];
    const assignment = (session_id: string, issue_number: number) => ({ reservation_id: `r-${session_id}`, session_id, issue_number, spec_number: null, delivery_id: null, host_id: "fixture-host", host_pid: 12345, host_started_at: 1 });
    const members: any[] = [
      { agent_member_id: "m-one", agent_id: "codex", name: "Aster", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4777, last_spec_number: null, assignment: assignment("s-one", 4777), provider: "Codex", model: "Fixture model", saved_manual_profile: { agent_id: "codex", agent_member_id: "m-one", model: "saved-manual-model", reasoning: "high", runtime_target: "Host", skip_permissions: false }, issue_count: 3, landed_count: 2, active_seconds: 7200, tokens: 5000, history: [
        { session_id: "s-one", name: "Launch author", provider: "codex", model: "launch-model", issue_number: 4777, title: "Current issue", result: "Running", started_at: "2026-10-23T00:00:00Z", ended_at: null },
        { session_id: "s-earlier", role: "implementation", name: "Recorded author", provider: "claude", model: "recorded-model", issue_number: 4000, title: "Earlier slice", result: "landed", started_at: "2026-10-20T00:00:00Z", ended_at: "2026-10-20T02:00:00Z" },
        { session_id: "s-later", issue_number: 4600, title: "Later slice", result: null, started_at: "2026-10-22T00:00:00Z", ended_at: "2026-10-22T02:00:00Z" },
      ] },
      { agent_member_id: "m-two", agent_id: "claude", name: "Birch", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4001, last_spec_number: null, assignment: assignment("s-two", 4001), provider: "Claude", model: "Fixture model", issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
      { agent_member_id: "m-idle", agent_id: "codex", name: "Cedar", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4100, last_spec_number: null, assignment: null, provider: null, model: null, issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
    ];
    const environments = [{ id: "codex", name: "Codex pool" }, { id: "claude", name: "Claude pool" }];
    const executionEnvironments = () => ({ kind: "execution_environments", view: { environments, agent_priorities: {} } });
    let pmMemberId: string | null = null, pmProfileRevision = 1;
    let pmProfile = { agent_id: "claude", model: null as string | null, reasoning: null as string | null, codex_speed: undefined as string | undefined };
    const pmStatus = () => ({ kind: "pm_status", project_key: projectKey, configured_member_id: pmMemberId,
      configured_member_name: members.find(member => member.agent_member_id === pmMemberId)?.name,
      profile_revision: `pm-${pmProfileRevision}`, configured_agent_id: pmProfile.agent_id, configured_model: pmProfile.model,
      configured_reasoning: pmProfile.reasoning, configured_codex_speed: pmProfile.codex_speed, running_agent_id: "claude", running_model: "running-model", running_reasoning: "high", is_running: true, available: true, paused: false, auto_start: true, loop_interval_secs: 60,
      agent_options: [{ id: "claude", name: "Claude Code" }, { id: "codex", name: "Codex" }] });
    let revision = 3, activityRevision = 0;
    let agents: any[] = [
      { window_id: "agent-two", session_id: "s-two", runtime_incarnation: 2, issue_number: 4001, is_pm: false },
      { window_id: "agent-one", session_id: "s-one", runtime_incarnation: 1, issue_number: 4777, is_pm: false },
      { window_id: "pm-window", session_id: "s-pm", runtime_incarnation: 3, issue_number: null, is_pm: true, next_trigger: "Scan queue", user_action: "Confirm scope" },
    ];
    const sentMessages: any[] = [];
    const planned = [
      { agent_member_id: "m-one", issues: [{ issue_number: 5002, reason: "same_spec_continuation" }, { issue_number: 5003, reason: "queue_order" }] },
      { agent_member_id: "m-two", issues: [{ issue_number: 5004, reason: "queue_order" }] },
      { agent_member_id: "m-idle", issues: [] },
    ];
    let socket: FixtureWebSocket, online = true, echoInput = false, resyncText: string | null = null;
    const sockets: FixtureWebSocket[] = [];
    const workspace = () => ({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-works", recent_projects: [], tabs: [{ id: "tab-works", title: "Works Agents Fixture", project_root: "/fixture", project_key: projectKey, kind: "git", workspace: { windows, viewport: { x: 0, y: 0, zoom: 1 } } }] } });
    const rosterSnapshot = () => ({ kind: "agent_roster", roster: { project_key: projectKey, revision, revision_decimal: String(revision), members, capacity: members.length, recommended_capacity: 6, past_complete: true, past_contributors: [{ session_id: "s-earlier", name: "Earlier author", kind: "implementation", issue_numbers: [4000], first_posted_at: "2026-10-20T00:00:00Z", last_posted_at: "2026-10-20T02:00:00Z", post_count: 4 }], by_session: Object.fromEntries(agents.map(agent => [agent.session_id, { branch: `work/${agent.window_id}`, ahead_of_base: 0, base_branch: "develop", model: "Fixture model", provider: agent.is_pm || agent.session_id === "s-two" ? "Claude" : "Codex", last_action: "Fixture observation", elapsed_seconds: 120, warning_count: 0 }])), error: null } });
    const scheduleSnapshot = () => ({ kind: "agent_schedule", schedule: { project_key: projectKey, roster_revision: revision, queue_revision: "queue-v1:fixture-1", schedule_revision: 7, members: members.map(member => ({ agent_member_id: member.agent_member_id, issues: planned.find(plan => plan.agent_member_id === member.agent_member_id)?.issues || [], empty_reason: planned.find(plan => plan.agent_member_id === member.agent_member_id)?.issues.length ? null : "No queued issue" })) } });
    // SPEC #5016 AC-HS1: like the backend, publish the RUN / BLOCK / IDLE / ERROR
    // aggregate of the project's agent windows; the strip renders it.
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
    ], local_agent_activity: { project_key: projectKey, host_id: "fixture-host", observed_at: new Date(1792886400000 + activityRevision++).toISOString(), agents } } });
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
        if (message.kind === "load_landed_metric") this.emit({ kind: "landed_metric", project_key: projectKey,
          request_id: message.request_id, count: 0, valid_for_ms: 120000 });
        if (message.kind === "get_system_settings") this.emit({ kind: "system_settings", language: "auto" });
        if (message.kind === "update_system_settings") this.emit({ kind: "system_settings_updated", language: message.language });
        if (message.kind === "list_supported_agents") this.emit({ kind: "supported_agent_list", agents: [
          { id: "codex", name: "Codex", installed: true }, { id: "claude", name: "Claude Code", installed: true },
        ] });
        if (message.kind === "list_custom_agents") this.emit({ kind: "custom_agent_list", agents: [] });
        if (message.kind === "get_execution_environments") this.emit(executionEnvironments());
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
          this.emit({ ...rosterSnapshot(), request_id: message.request_id });
          if (message.action.kind === "read" && pmMemberId) this.emit(pmStatus());
        }
        if (message.kind === "agent_switch" && message.action.kind === "read") {
          this.emit({ kind: "agent_switch", snapshot: {
            project_key: projectKey, request_id: message.action.request_id, intents: [],
          } });
        }
        if (message.kind === "agent_schedule") {
          this.emit(scheduleSnapshot());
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
    (window as any).__agentsFixture = {
      sent: sentMessages,
      echoTyping() { echoInput = true; },
      loseProof(phase: string) {
        if (phase === "clear") { online = false; sockets.filter(item => item.readyState === FixtureWebSocket.OPEN).forEach(item => item.close()); return; }
        const event: any = phase === "unknown"
          ? { kind: "local_agent_activity", activity: { ...activity().projection.local_agent_activity, agents: null } }
          : workspace();
        if (phase === "catalog") event.workspace.tabs[0].workspace.windows = windows.filter(data => data.id !== "agent-one");
        window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: event }));
      },
      restoreProof(phase: string) {
        if (phase === "clear") {
          online = true;
          const connecting = sockets.filter(item => item.readyState === FixtureWebSocket.CONNECTING);
          if (!connecting.length) throw new Error("transport has not created its reconnect socket");
          connecting.forEach(item => item.open());
        } else socket.emit(phase === "catalog" ? workspace() : activity());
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
          required_operation: "Use Restart Project Manager in Settings, under PM, to retry. If the saved conversation cannot be resumed, choose Restart with New Conversation there.",
        } });
      },
      restartRejected() {
        socket.emit({ kind: "pm_restart_rejected", project_key: pmStatus().project_key,
          message: "Restart request declined. PM Session repo_hash mismatch. Choose the conversation again in Settings, under PM." });
      },
      pmRecovery() {
        socket.emit({ ...pmStatus(), is_running: false, paused: true, start_block: {
          kind: "registration_review", reason: "Session belongs to another project", restart_clears_it: false,
          required_operation: "Check the registration.",
        } });
        socket.emit({ kind: "issue_monitor_status", status: { enabled: false, active_count: 1,
          drain: { deadline_ms: 1, targets: [{ issue_number: 4777, window_id: "agent-one" }] } } });
      },
      activityFor(session_id: string, runtime_incarnation: number) {
        agents = [{ window_id: "agent-one", session_id, runtime_incarnation, issue_number: 4777,
          is_pm: false, current_task: `Live ${session_id}` }];
        socket.emit(activity());
      },
      historyTitle(session_id: string, title: string) {
        members.flatMap(member => member.history).find(item => item.session_id === session_id).title = title;
        socket.emit(rosterSnapshot());
      },
      reconnect() { socket.close(); },
      workspaceStatus(status: string) { windows.find(data => data.id === "agent-one").status = status; socket.emit(workspace()); socket.emit(aggregate()); },
      currentIdentity() { return { windows: windows.filter(data => data.session_id).map(({ id, session_id, status }) => ({ id, session_id, status })), agents, assignments: members.map(member => ({ member_id: member.agent_member_id, assignment: member.assignment })) }; },
      output(id: string, text: string) { socket.emit({ kind: "terminal_output", id, data_base64: btoa(text) }); },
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
    };
  }, { projectKey: APP_PROJECT_KEY });
}
