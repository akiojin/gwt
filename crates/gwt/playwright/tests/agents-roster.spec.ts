/* Issue #4777 T-19: the reusable Agents roster.
 * Uses the surface-rail fixture's real assets + EventTarget WebSocket boundary.
 * No process liveness is inferred from this transport fixture; live provider
 * exit and owned GUI restart are covered by the separate live acceptance suite.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { startWorksManagedSource } from "./_helpers/works-managed-source";
import { agentTerminal, openAgent } from "./_helpers/agent-entry";
import { chooseInNavigation } from "./_helpers/navigation";
import { openPmSettings } from "./_helpers/pm-settings";

const appUrl = process.env.GWT_PLAYWRIGHT_BASE_URL
  ? new URL(new URL(APP_URL).pathname, process.env.GWT_PLAYWRIGHT_BASE_URL).href
  : APP_URL;
const capturedErrors = new WeakMap<Page, string[]>();
const main = (page: Page) => page.getByRole("region", { name: "Main pane", exact: true });
const roster = (page: Page) => main(page).locator(".agents-surface");
const openRail = (page: Page, surface: string) => chooseInNavigation(page, `.project-screens [data-surface="${surface}"]`);
const sent = (page: Page) => page.evaluate(() => [...(window as any).__agentsFixture.sent]);

async function expectNoHorizontalOverflow(page: Page, selector: string) {
  await expect.poll(() => page.locator(selector).evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
}

test.describe("Agents approved baseline", () => {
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

  test("Issue #6362 shared census preserves member, runtime and reservation counts", async ({ page }, info) => {
    // SPEC #5016 AC-HS1: the strip renders the server aggregate (recorded-window
    // included); census changes below never recount it.
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-waiting")).toHaveText("1");
    await page.evaluate(() => (window as any).__agentsFixture.output("agent-one", "Waiting for background terminal\r\n"));
    await openRail(page, "agents");
    const state = (id: string) => roster(page).locator(`.roster-row[data-member-id="${id}"] .roster-state`);
    await expect(state("m-one")).toHaveText("Working on #4777");
    await expect(state("m-two")).toHaveText("Working on #4001");
    await page.screenshot({ path: info.outputPath("issue-6362-background-busy.png") });
    await page.evaluate(() => (window as any).__agentsFixture.census(null));
    await expect(state("m-one")).toHaveText("Activity unavailable");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await page.evaluate(() => (window as any).__agentsFixture.census(["pm-window", "agent-one"]));
    await expect(state("m-one")).toHaveText("Working on #4777");
    await expect(state("m-two")).toHaveText("Not working");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-waiting")).toHaveText("1");
    await page.screenshot({ path: info.outputPath("issue-6362-shared-census.png") });

    // The PM is live and RUNNING, outside the implementation member pool.
    await page.evaluate(() => (window as any).__agentsFixture.census(["pm-window"]));
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await openRail(page, "agents");
    await expect(state("m-one")).toHaveText("Not working");

    // An assigned idle child is still Busy while its runtime is counted as IDLE.
    await page.evaluate(() => {
      (window as any).__agentsFixture.activityFor("s-one", 1);
      (window as any).__agentsFixture.status("agent-one", "idle");
    });
    await expect(state("m-one")).toHaveText("Working on #4777");
    await expect(state("m-two")).toHaveText("Not working");
    await expect(page.locator("#op-strip-running")).toHaveText("2");
    await expect(page.locator("#op-strip-idle")).toHaveText("1");
    await page.evaluate(() => (window as any).__agentsFixture.workspaceStatus("waiting"));
    await expect(page.locator("#op-strip-waiting")).toHaveText("2");
    await page.evaluate(() => (window as any).__agentsFixture.status("agent-one", "running"));
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await openRail(page, "agents");
    await expect(state("m-one")).toHaveText("Working on #4777");
    await expect(state("m-two")).toHaveText("Not working");

    // A Issues reservation retains its slot without inventing a live member.
    await page.evaluate(() => {
      (window as any).__agentsFixture.census([]);
      (window as any).__agentsFixture.monitorActive(1);
    });
    await expect(state("m-one")).toHaveText("Not working");
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Running · 0 queued · 1 of 3 active");
  });

  test("Issue #7035 Agents lists the review windows that hold a slot", async ({ page }, info) => {
    await openRail(page, "agents");
    const reviews = roster(page).getByRole("list", { name: "Review windows" });
    await expect(reviews).toBeHidden();
    await page.evaluate(() => (window as any).__agentsFixture.reviewWindow(4000));
    await expect(reviews).toBeVisible();
    const row = reviews.locator('.roster-row[data-review-session-id="s-review"]');
    await expect(row.locator("h3")).toHaveText("Uta");
    await expect(row.locator(".roster-purpose")).toHaveText("Review · Issue #4000");
    await expect(row.locator(".roster-state")).toHaveText("Reviewing #4000");
    const button = await row.locator("button").elementHandle();
    await button.focus();
    await page.evaluate(() => (window as any).__agentsFixture.updateReview(4001, 1));
    await expect(row.locator(".roster-state")).toHaveText("Reviewing #4001");
    expect(await button.evaluate(node => document.activeElement === node)).toBe(true);
    await page.evaluate(() => (window as any).__agentsFixture.updateReview(4000, 2));
    await expect(row).toHaveAttribute("data-runtime-incarnation", "2");
    expect(await button.evaluate(node => node.isConnected)).toBe(false);
    await expect(row.locator("button")).not.toBeFocused();
    await page.evaluate(() => (window as any).__agentsFixture.echoTyping());
    for (const width of [1440, 400]) {
      await page.setViewportSize({ width, height: 1000 });
      await expect(row.locator(".roster-implementers")).toHaveText("Implemented by Aster");
      const open = row.getByRole("button", { name: "Open Uta review terminal" });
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
      await page.screenshot({ path: info.outputPath(`review-navigation-${width}.png`) });
    }
    await expectNoHorizontalOverflow(page, ".agents-surface");
    await page.screenshot({ path: info.outputPath("issue-7035-review-windows.png") });
    await page.evaluate(() => (window as any).__agentsFixture.bindReviewer());
    await expect(reviews).toBeHidden();
    const reviewer = roster(page).locator('.roster-row[data-member-id="m-idle"] .roster-purpose');
    await expect(reviewer).toContainText("Review · Issue #4000");
    // It works on a task now, so it opens on that task's screen.
    await reviewer.click();
    await expect(page.locator(".task-talk").getByRole("heading", { level: 1 })).toContainText("#4000");
    await page.locator('.task-talk [data-view="terminal"]').click();
    await expect(agentTerminal(page, "review-window")).toBeVisible();
    await openRail(page, "agents");
    await page.evaluate(() => (window as any).__agentsFixture.census(["pm-window", "agent-one"]));
    await expect(reviews).toBeHidden();
  });

  test("a member's row and its current work open the same live terminal, also when its text changes under a held key", async ({ page }) => {
    const terminal = await openAgent(page, "agent-one");
    await terminal.locator(".xterm").evaluate(node => { (window as any).__agentNativeTerminal = node; });
    const input = terminal.locator(".xterm-helper-textarea"); await input.focus();
    await input.press("Escape"); await input.press("q");
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "terminal_input").map(message => message.data)).toEqual(["\u001b", "q"]);
    const row = roster(page).locator('.roster-row[data-member-id="m-one"]'), now = roster(page).locator(".roster-now button");
    const openRoster = async () => {
      await openRail(page, "agents");
      await row.locator("h3").click();
      await openRail(page, "agents");
    };
    for (const [action, title] of [[row.locator(".roster-purpose"), "Updated purpose"], [now, "Updated current work"]] as const) {
      await openRoster();
      await action.focus();
      await action.evaluate(node => { (window as any).__focusedRosterAction = node; });
      await page.keyboard.down("Space");
      await page.evaluate(title => (window as any).__agentsFixture.workspaceTitle(title), title);
      await expect(action).toContainText(title);
      expect(await action.evaluate(node => node === (window as any).__focusedRosterAction)).toBe(true);
      await expect(action).toBeFocused();
      await page.keyboard.up("Space");
      await openAgent(page, "agent-one");
      expect(await terminal.locator(".xterm").evaluate(node => node === (window as any).__agentNativeTerminal)).toBe(true);
    }
    await openRoster();
    const memberOrder = () => roster(page).locator(".roster-row").evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.memberId));
    for (const order of [["m-two", "m-one", "m-idle"], ["m-one", "m-two", "m-idle"]]) {
      await page.evaluate(order => (window as any).__agentsFixture.reorderMembers(order), order);
      await expect.poll(memberOrder).toEqual(order);
    }
  });

  test("A current-work control rejects the successor of the session it was drawn for", async ({ page }) => {
    const result = await page.evaluate(async () => {
      const load = (path: string) => import(path);
      const { createAgentsSurface } = await load("/agents-surface.js");
      const { createUiStateStore } = await load("/ui-state-store.js");
      const frames = new Set<() => void>();
      const options = { scheduleFrame(fn: () => void) { frames.add(fn); return () => frames.delete(fn); } };
      const local = { project_key: "here", project_name: "Alpha", session_id: "s1" };
      const member = { member_id: "one", name: "One", assignment: { session_id: "s1" } };
      const roster = (active_assignments: typeof local[]) => ({ project_key: "here", revision: 1, members: [{ ...member, active_assignments }] });
      const rosterModel = createUiStateStore(roster([local]), options);
      const activityModel = createUiStateStore({ agents: [{ window_id: "w", session_id: "s1", runtime_incarnation: 4 }], count: 1 }, options);
      const windowCatalogModel = createUiStateStore({ catalog: { appState: { tabs: [{ workspace: {
        windows: [{ id: "w", session_id: "s1", agent_member_id: "one" }],
      } }] } } }, options);
      const actions: string[] = [];
      const surface = createAgentsSurface({ document, rosterModel, activityModel, windowCatalogModel,
        onOpenWork: ({ session_id }: { session_id: string }) => actions.push(session_id) });
      document.body.append(surface.element);
      const button = () => surface.element.querySelector('[data-assignment-project="here"]');
      const original = button();
      original.focus();
      rosterModel.update(() => ({ ...roster([{ ...local, project_name: "Renamed" }]), revision: 2 }));
      for (const frame of [...frames]) { frames.delete(frame); frame(); }
      const kept = original === button() && document.activeElement === original;
      button().click();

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
      return { kept, actions, replaced, released, left, pending: frames.size };
    });
    expect(result).toEqual({ kept: true, actions: ["s1", "s1"], replaced: true, released: true, left: 0, pending: 0 });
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
      const row = () => surface.element.querySelector(".roster-history li");
      const original = row();
      rosterModel.update(() => ({ revision: 2, members: [{ ...member, name: "Two", history: [{ ...member.history[0], title: "Updated" }] }] }));
      surface.sync();
      const retained = original === row() && row().textContent.includes("Updated");
      const notice = () => surface.element.querySelector(".roster-detail p.roster-description");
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
      const cleared = row() === null && notice() === null;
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
      const member = { member_id: "one", name: "One", last_issue_number: 4777 };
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
      return { missing, measured, retained, children: surface.element.childElementCount, pending: frames.size,
        stats: surface.element.querySelectorAll(".roster-stats").length };
    });
    expect(result).toEqual({ missing: Array(4).fill("Not measured"), measured: ["3", "0", "2h", "5K"],
      retained: true, children: 0, pending: 0, stats: 0 });
  });

  test("Team/Past, revision readback, idle-safe links and 400px layouts retain the approved roster", async ({ page }, info) => {
    await openRail(page, "agents");
    await expect(roster(page).getByRole("tab", { name: "Team", exact: true })).toHaveAttribute("aria-selected", "true");
    await expect(roster(page).locator(".roster-row")).toHaveCount(3);
    await expect(roster(page).locator(".roster-detail .roster-stat")).toHaveCount(4);
    await expect(roster(page)).not.toContainText("saved-manual-model");
    await expect(roster(page).locator("input, .roster-row [data-action]"), "agents are not edited here").toHaveCount(0);
    await expect(roster(page).locator(".roster-current-start")).toHaveText("Started: 2026-10-23 00:00");
    await expect(roster(page).locator(".roster-current-config")).toHaveText("Recorded name: Launch author · Tool: codex · Recorded model: launch-model");
    expect(await roster(page).locator(".roster-history li").allTextContents()).toEqual([
      expect.stringMatching(/Now.*#4777.*Current issue/), expect.stringContaining("Later slice"), expect.stringContaining("Earlier slice"),
    ]);
    await page.screenshot({ path: info.outputPath("agents-approved-team.png") });
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').focus(); await page.keyboard.press("Enter");
    await expect(roster(page).locator('.roster-row[data-member-id="m-idle"]')).toHaveAttribute("aria-selected", "true");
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
    // This is the fixture WebSocket roster, not a native backend Session.
    await page.evaluate(() => {
      const fixture = (window as any).__agentsFixture;
      // Legacy roster data must never hide a recorded agent.
      const member = { agent_member_id: "m-added", agent_id: "codex", name: "Dahlia", enabled: false, assignment: null,
        created_at: "2026-10-25T00:00:00Z", history: [] } as any;
      fixture.members.push(member);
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
      const fixture = (window as any).__agentsFixture;
      return structuredClone(fixture.members.find(member => member.agent_member_id === "m-added"));
    });
    expect(registeredRecord.saved_implementation_core.model).toBe("retained-model");
    expect(registeredRecord.history).toHaveLength(2);
    await roster(page).locator('.roster-row[data-member-id="m-added"]').click();
    expect(await roster(page).locator(".roster-history li").allTextContents()).toEqual([
      expect.stringContaining("Later retained"), expect.stringContaining("Earlier retained"),
    ]);
    const added = roster(page).locator('.roster-row[data-member-id="m-added"]');
    await expect(added.locator(".roster-state")).toHaveText("Not working");
    await expect(added.locator(".roster-purpose")).toHaveText("No task now");
    const changes = async () => (await sent(page)).filter(message => message.kind === "agent_roster" && message.action.kind !== "read");
    expect(await changes()).toEqual([]);
    await page.evaluate(() => (window as any).__agentsFixture.census(null));
    await expect(added).toBeVisible();
    await page.evaluate(() => (window as any).__agentsFixture.census(["agent-one", "agent-two", "pm-window"]));

    await roster(page).locator('.roster-row[data-member-id="m-one"]').click();
    await roster(page).locator(".roster-now button").evaluate(button => {
      (window as any).__agentsFixture.retire("agent-one", true);
      (button as HTMLButtonElement).click();
    });
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await expect(roster(page).locator(".roster-now, .roster-row[data-member-id='m-one'] .roster-current")).toHaveCount(0);
    await page.evaluate(() => (window as any).__agentsFixture.error("Roster readback unavailable"));
    await expect(roster(page).locator(":scope > .roster-error")).toHaveText("Roster readback unavailable");
    await expect(roster(page).locator(".roster-row")).toHaveCount(4);

    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden])");
    await page.screenshot({ path: info.outputPath("agents-approved-400.png") });
    await roster(page).getByRole("tab", { name: "Past", exact: true }).click();
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden])");
    await roster(page).getByRole("tab", { name: "Team", exact: true }).click();
    await added.click();
    await expect(added).toHaveAttribute("aria-selected", "true");
    await page.reload();
    await openRail(page, "agents");
    await expect(added).toBeVisible();
    await expect(added.locator(".roster-state")).toHaveText("Not working");
    expect(await page.evaluate(() => (window as any).__agentsFixture.members.find(member => member.agent_member_id === "m-added"))).toEqual(registeredRecord);
    await expect(added).toHaveAttribute("aria-selected", "true");
    await expect(added.locator("h3")).toHaveText("Dahlia");
    const readyBeforeReconnect = (await sent(page)).filter(message => message.kind === "frontend_ready").length;
    await page.evaluate(() => (window as any).__agentsFixture.reconnectCatalogs());
    await expect.poll(() => page.evaluate(() => (window as any).__agentsFixture.sent.filter(message => message.kind === "frontend_ready").length)).toBeGreaterThan(readyBeforeReconnect);
    await expect(added).toHaveAttribute("aria-selected", "true");
    expect(await page.evaluate(() => (window as any).__agentsFixture.members.find(member => member.agent_member_id === "m-added"))).toEqual(registeredRecord);
    expect(await changes()).toEqual([]);
    expect(await roster(page).locator(".roster-history li").allTextContents()).toEqual([
      expect.stringContaining("Later retained"), expect.stringContaining("Earlier retained"),
    ]);
    await expect(roster(page).locator(".roster-row")).toHaveCount(4);
    expect(await roster(page).locator(".roster-row").evaluateAll(rows => rows.map(row => (row as HTMLElement).dataset.memberId)))
      .toEqual(["m-one", "m-two", "m-idle", "m-added"]);
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden])");
    await added.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("agents-registered-reload-400.png") });
    const busy = roster(page).locator('.roster-row[data-member-id="m-one"]');
    // Select by the name: the row center can be its current-work link (Issue #8512 removed the row stats).
    await busy.locator("h3").click();
    await expect(busy.locator(".roster-state")).toHaveText("Working on #4777");
    await roster(page).locator(".roster-now button").click();
    await expect(main(page).locator(".task-talk")).toBeVisible();
    await page.evaluate(() => (window as any).__agentsFixture.census(["agent-two", "pm-window"]));
    await openRail(page, "agents");
    await expect(busy).toHaveAttribute("aria-selected", "true");
    await expect(busy.locator(".roster-state")).toHaveText("Not working");
    await expect(roster(page).locator(".roster-row")).toHaveCount(4);
    await expect(roster(page).locator(".roster-history")).toContainText("Later slice");
    await expect(roster(page).locator(".roster-now, .roster-detail .roster-open")).toHaveCount(0);
    expect(await changes()).toEqual([]);
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden])");
    await page.screenshot({ path: info.outputPath("agents-registered-after-work-400.png") });
  });

  // SPEC #6476 T-005g (AC-1): on a phone the Agents controls kept their
  // desktop size (Team/Past 28px), below a 44px tap target. Below 601px every control on Team and
  // Past is at least 44px; wider layouts keep their sizes.
  test("Agents controls are 44px tap targets on a phone and keep their desktop size", async ({ page }, info) => {
    await openRail(page, "agents");
    await expect(roster(page).locator(".roster-row")).toHaveCount(3);
    const controls = ".agents-surface :is(button, input, select, textarea):visible";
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
      for (const tab of ["Past", "Team"]) {
        await roster(page).getByRole("tab", { name: tab, exact: true }).click();
        const measured = await sizes();
        if (tab === "Past") expect(measured.map(control => control.name)).toEqual(["Team", "Past"]);
        else expect(measured.length, `${tab} has controls at ${width}px`).toBeGreaterThan(2);
        for (const control of measured) {
          expect(control.height, `${tab} ${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
          expect(control.width, `${tab} ${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
        }
        await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden])");
        await page.screenshot({ path: info.outputPath(`agents-${tab.toLowerCase()}-${width}.png`) });
      }
    }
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
    const currentIdentity = await page.evaluate(() => (window as any).__agentsFixture.currentIdentity());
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
    await page.evaluate(() => (window as any).__agentsFixture.deferSchedule());
    const reassign = plan(5002).getByRole("button", { name: "Reassign issue #5002" });
    await expect(reassign).toHaveAccessibleDescription("Choose a member to reassign this issue.");
    await expect(plan(5002).getByText("Choose a member to reassign this issue.")).toBeVisible();
    await target.selectOption("m-idle");
    await expect(reassign).toHaveAccessibleDescription("");
    await target.focus();
    await target.evaluate(node => { (window as any).__t20aSelectedTarget = node; });
    const previousCatalogVersion = await roster(page).getAttribute("data-catalog-version");
    await page.evaluate(() => (window as any).__agentsFixture.status("agent-two", "running"));
    await page.waitForFunction(previous => document.querySelector(".agents-surface")?.getAttribute("data-catalog-version") !== previous, previousCatalogVersion);
    await expect(target).toHaveValue("m-idle");
    await expect(target).toBeFocused();
    expect(await target.evaluate(node => node === (window as any).__t20aSelectedTarget)).toBe(true);
    const updatedCatalogVersion = await roster(page).getAttribute("data-catalog-version");
    await page.evaluate(() => (window as any).__agentsFixture.status("agent-two", "waiting"));
    await page.waitForFunction(previous => document.querySelector(".agents-surface")?.getAttribute("data-catalog-version") !== previous, updatedCatalogVersion);
    await plan(5002).getByRole("button", { name: "Reassign issue #5002", exact: true }).click();
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign").length).toBe(1);
    const first = (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign")[0];
    expect(first.action).toEqual({ kind: "reassign", issue_number: 5002, source_member_id: "m-one", target_member_id: "m-idle", expected_roster_revision: 3, expected_queue_revision: "queue-v1:fixture-1", expected_schedule_revision: 7 });
    await expect(plan(5002)).toBeVisible();
    await expect(plan(5002).locator(".roster-plan-reason")).toHaveText("Same SPEC continuation");
    await expect(plans.getByRole("button", { name: "Refresh plans", exact: true })).toBeEnabled();
    await page.evaluate(() => { (window as any).__agentsFixture.changeQueueRevision(); (window as any).__agentsFixture.releaseSchedule(); });
    await expect(plans).toContainText("Queue changed; refresh plans before retrying");
    await expect(plan(5002)).toBeVisible();
    await expect(plan(5002).getByRole("button", { name: "Reassign issue #5002", exact: true })).toBeDisabled();
    await plans.getByRole("button", { name: "Refresh plans", exact: true }).click();
    await expect(plans).not.toContainText("Queue changed; refresh plans before retrying");

    await plan(5002).getByRole("combobox", { name: "Assign issue #5002 to member", exact: true }).selectOption("m-idle");
    await plan(5002).getByRole("button", { name: "Reassign issue #5002", exact: true }).click();
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign").length).toBe(2);
    await expect(plan(5002)).toBeVisible();
    await page.evaluate(() => (window as any).__agentsFixture.releaseSchedule());
    await expect(plan(5002)).toHaveCount(0);
    await expect(plan(5003)).toBeVisible();
    await roster(page).locator('.roster-row[data-member-id="m-idle"]').click();
    await expect(plan(5002).locator(".roster-plan-reason")).toHaveText("Assigned by you");
    await expect(roster(page).locator(".roster-now, .roster-detail .roster-open")).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("agents-plans-reassigned.png") });
    await roster(page).locator('.roster-row[data-member-id="m-two"]').click();
    await expect(plan(5004).locator(".roster-plan-reason")).toHaveText("Queue order");
    await expect(roster(page).locator(".roster-now")).toContainText("Second issue");
    expect(await page.evaluate(() => (window as any).__agentsFixture.currentIdentity())).toEqual(currentIdentity);
    const mutations = (await sent(page)).filter(message => message.kind === "agent_schedule" && message.action.kind === "reassign");
    expect(mutations[1].action).toEqual({ ...first.action, expected_queue_revision: "queue-v1:fixture-2" });
    expect(await page.evaluate(() => (window as any).__agentsFixture.rejectedScheduleRevisions)).toHaveLength(1);
    await page.setViewportSize({ width: 400, height: 1000 });
    await expectNoHorizontalOverflow(page, ".agents-surface:not([hidden])");
    await plans.scrollIntoViewIfNeeded();
    await expect(plan(5004).getByRole("combobox", { name: "Assign issue #5004 to member", exact: true })).toBeInViewport();
    await expect(plan(5004).getByRole("button", { name: "Reassign issue #5004", exact: true })).toBeInViewport();
    await page.screenshot({ path: info.outputPath("agents-plans-400.png") });
  });
  // Issue #7646 AC-7: a page can be opened on the project's agents.
  test("Issue #7646 a project page opened with ?view=agents shows the agent history", async ({ page }) => {
    const url = new URL(page.url()); url.searchParams.set("view", "agents");
    await page.goto(url.href);
    await expect(main(page)).toHaveAttribute("data-surface", "agents");
    await expect(roster(page).locator('.roster-list[aria-label="Team members"] .roster-row').first()).toBeVisible();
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
    await expect(patrol).toHaveText("Patrol active");
    await expect(strip).toHaveAttribute("title", /Patrol active/);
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
    await expect(patrol).toHaveText("Patrol stopped with the project");
    await expect(strip).toHaveAttribute("title", /Patrol stopped with the project/);
  });

  test("Issue #8530 shows the PM restart refusal next to the repair action", async ({ page }, info) => {
    const panel = await openPmSettings(page);
    await page.evaluate(() => (window as any).__agentsFixture.pmRestoreFailure());
    await panel.locator('[data-role="pm-restart"]').click({ timeout: 6000 });
    await page.locator('[role="alertdialog"] [data-confirm="yes"]').click();
    await expect.poll(async () => (await sent(page)).some(event => event.kind === "restart_pm_agent")).toBe(true);
    await page.evaluate(() => (window as any).__agentsFixture.restartRejected());
    await expect(panel.getByRole("alert")).toContainText("repo_hash");
    await expect(panel.getByRole("button", { name: "Repair PM registration" })).toBeEnabled();
    await panel.screenshot({ path: info.outputPath("pm-restart-rejected.png") });
  });

  test("Issue #8553 repairs only the selected PM Session and confirms an overdue force stop", async ({ page }, info) => {
    const panel = await openPmSettings(page);
    await page.evaluate(() => (window as any).__agentsFixture.pmRecovery());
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
    const savedRoster = JSON.parse(sessionStorage.getItem("fixture:works-roster") || "null");
    const members: any[] = savedRoster?.members ?? [
      { agent_member_id: "m-one", agent_id: "codex", name: "Aster", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4777, last_spec_number: null, assignment: assignment("s-one", 4777), provider: "Codex", model: "Fixture model", saved_manual_profile: { agent_id: "codex", agent_member_id: "m-one", model: "saved-manual-model", reasoning: "high", runtime_target: "Host", skip_permissions: false }, issue_count: 3, landed_count: 2, active_seconds: 7200, tokens: 5000, history: [
        { session_id: "s-one", name: "Launch author", provider: "codex", model: "launch-model", issue_number: 4777, title: "Current issue", result: "Running", started_at: "2026-10-23T00:00:00Z", ended_at: null },
        { session_id: "s-earlier", role: "implementation", name: "Recorded author", provider: "claude", model: "recorded-model", issue_number: 4000, title: "Earlier slice", result: "landed", started_at: "2026-10-20T00:00:00Z", ended_at: "2026-10-20T02:00:00Z" },
        { session_id: "s-later", issue_number: 4600, title: "Later slice", result: null, started_at: "2026-10-22T00:00:00Z", ended_at: "2026-10-22T02:00:00Z" },
      ] },
      { agent_member_id: "m-two", agent_id: "claude", name: "Birch", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4001, last_spec_number: null, assignment: assignment("s-two", 4001), provider: "Claude", model: "Fixture model", issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
      { agent_member_id: "m-idle", agent_id: "codex", name: "Cedar", created_at: "2026-10-20T00:00:00Z", last_issue_number: 4100, last_spec_number: null, assignment: null, provider: null, model: null, issue_count: null, landed_count: null, active_seconds: null, tokens: null, history: [] },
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
    const rosterSnapshot = () => ({ kind: "agent_roster", roster: { project_key: projectKey, tuning_choices: tuningChoices, revision, revision_decimal: String(revision), members, capacity: members.length, recommended_capacity: 6, past_complete: true, past_contributors: [{ session_id: "s-earlier", name: "Earlier author", kind: "implementation", issue_numbers: [4000], first_posted_at: "2026-10-20T00:00:00Z", last_posted_at: "2026-10-20T02:00:00Z", post_count: 4 }], by_session: Object.fromEntries(agents.map(agent => [agent.session_id, { branch: `work/${agent.window_id}`, ahead_of_base: 0, base_branch: "develop", model: "Fixture model", provider: agent.is_pm || agent.session_id === "s-two" ? "Claude" : "Codex", last_action: "Fixture observation", elapsed_seconds: 120, warning_count: 0 }])), error: null } });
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
    (window as any).__agentsFixture = {
      sent: sentMessages, members, rejectedRevisions, rejectedScheduleRevisions,
      setRunningPmName(name: string) {
        windows.find(data => data.id === "pm-window").agent_name = name;
        socket.emit(workspace());
      },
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
          required_operation: "Use Restart Project Manager in Settings, under PM, to retry. If the saved conversation cannot be resumed, choose Restart with New Conversation there.",
        } });
      },
      restartRejected() {
        socket.emit({ kind: "pm_restart_rejected", project_key: pmStatus().project_key,
          message: "Restart request declined. PM Session repo_hash mismatch. Use Repair PM registration in Settings, under PM." });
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
      activityFor(session_id: string, runtime_incarnation: number) {
        agents = [{ window_id: "agent-one", session_id, runtime_incarnation, issue_number: 4777,
          is_pm: false, current_task: `Live ${session_id}` }];
        socket.emit(activity());
      },
      workspaceTitle(title: string) { windows.find(data => data.id === "agent-one").dynamic_title = title; socket.emit(workspace()); },
      workspaceStatus(status: string) { windows.find(data => data.id === "agent-one").status = status; socket.emit(workspace()); socket.emit(aggregate()); },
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
      usage(quality = "measured", inputTokens = 0, fleetTail = [0, 0], immediate = false) {
        const measured = quality === "measured", value = measured ? 0 : null;
        const send = (event: unknown) => immediate ? window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: event })) : socket.emit(event);
        send({ kind: "provider_usage", accounts: [], consumption: [], sessions: agents.map(agent => ({
          session_id: agent.session_id, provider_session_id: `provider-${agent.session_id}`,
          provider: agent.is_pm || agent.session_id === "s-two" ? "claude_code" : "codex", project_path: "/fixture",
          model: "Fixture model", active: true, input_tokens: 0, cache_read_tokens: 0, cache_creation_tokens: 0,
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
