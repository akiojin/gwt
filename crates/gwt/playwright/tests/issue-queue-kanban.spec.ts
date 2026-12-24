import { expect, test, type Page, type Locator } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { join } from "node:path";
import { readFileSync } from "node:fs";
import { chooseInNavigation } from "./_helpers/navigation";

// #4499: real Chromium and checkout assets, deterministic protocol projections.
// This suite proves the queue UI contract, not a real agent launch.
const configuredUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;
// A browser-check URL may point at the Hub; these fixtures exercise Project assets.
const liveUrl = configuredUrl
  ? new URL(new URL(configuredUrl).pathname === "/" ? new URL(APP_URL).pathname : new URL(configuredUrl).pathname, configuredUrl).toString()
  : undefined;
const errors = new WeakMap<Page, string[]>();
test.use({ viewport: { width: 1600, height: 1100 } });
test.beforeEach(async ({ page }, info) => {
  const captured: string[] = [];
  errors.set(page, captured);
  page.on("pageerror", error => captured.push(error.message));
  page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme),
    info.project.name.includes("light") ? "light" : "dark");
  if ((info.title.includes("Issue catalog bursts") || info.title.includes("Issues list bursts"))) {
    await page.addInitScript(() => { (window as any).__gwtPlaywrightTestBridge = true; });
  }
  const narrowSettings = info.title.startsWith("T24 ");
  if (narrowSettings) await page.setViewportSize({ width: 1280, height: 1000 });
  if (!liveUrl) await installEmbeddedRoutes(page);
  await installBackend(page, {
    narrowSettings,
    inboxFirst: info.title.startsWith("Issue #5287"),
    includeAgent: info.title.startsWith("AC-M1/M2:") || info.title.startsWith("T-F2:") || info.title.startsWith("T-7a:") || info.title.startsWith("T-7b.2b.2:") || info.title.startsWith("Issue #4862") || info.title.startsWith("Issue #6141"),
    observeSkipped: info.title.startsWith("the list headings preserve"),
    includeTheme: info.title.startsWith("Issue #7645"),
    holdMonitorStatus: info.title.startsWith("Issue #7988"),
  });
  await page.goto(liveUrl || APP_URL);
  await expect(page.locator(".issue-queue-board")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-theme", info.project.name.includes("light") ? "light" : "dark");
});
test.afterEach(async ({ page }, info) => {
  const screenshotPath = info.outputPath(`queue-board-${info.project.name}.png`);
  await page.screenshot({path:screenshotPath});
  await info.attach(`queue-board-${info.project.name}`, {path:screenshotPath, contentType:"image/png"});
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});
const column = (page: Page, phase: string) => page.locator(`[data-queue-column="${phase}"]`);
const row = (page: Page, number: number) => page.locator(`.knowledge-row[data-issue-number="${number}"]`);
const messages = (page: Page) => page.evaluate(() => (window as any).__queueMessages.filter((message: any) =>
  ["issue_monitor_queue_push", "issue_monitor_queue_remove", "issue_monitor_queue_move", "set_issue_monitor_auto_refill"].includes(message.kind)));

test.describe("Issues touch navigation", () => {
  test.use({ hasTouch: true });
  test("Issues mode and preview tabs are 44px tap targets on a phone", async ({ page }, info) => {
    const root = page.locator(".issue-bridge-root");
    const detail = root.locator(".knowledge-detail-pane");
    // The async detail reply can replace the preview tabs. Select and measure
    // in a single browser task so the measurements refer to the current DOM.
    const controlSizes = () => page.evaluate(() =>
      Array.from(document.querySelectorAll(".issue-bridge-root .knowledge-state-filter button"))
        .filter(node => node.checkVisibility())
        .map(node => {
          const { width, height, left, right } = node.getBoundingClientRect();
          return { label: node.textContent, width, height, left, right };
        }));
    const controls = root.locator(".knowledge-state-filter button:visible");
    const heights = async () => (await controlSizes()).map(size => size.height);
    await row(page, 1).locator(".knowledge-row-select").click();
    await expect(detail).toContainText("Description for #1");
    await expect(controls).toHaveCount(10);
    const desktopHeights = await heights();
    await page.setViewportSize({ width: 601, height: 900 });
    expect(await heights(), "601px retains desktop control heights").toEqual(desktopHeights);
    await detail.locator('[data-action="close-issue-preview"]').tap();
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await root.locator('[data-issue-view="split"]').tap();
      await expect(root).toHaveAttribute("data-view-mode", "split");
      await expect(root.locator('[data-issue-view="split"]')).toHaveAttribute("aria-pressed", "true");
      await root.locator('[data-issue-view="list"]').tap();
      await expect(root).toHaveAttribute("data-view-mode", "list");
      await row(page, 1).locator(".knowledge-row-select").tap();
      await expect(detail).toContainText("Description for #1");
      await expect(controls).toHaveCount(10);
      const main = (await root.locator(".workspace-toolbar-main").boundingBox())!;
      const actions = (await root.locator(".workspace-toolbar-actions").boundingBox())!;
      expect(actions.y, "toolbar actions do not cover the mode tabs").toBeGreaterThanOrEqual(main.y + main.height);
      expect(await root.locator(".issue-list-filters").evaluate(node => node.scrollWidth <= node.clientWidth),
        "the filters fit their row").toBe(true);
      const sizes = await controlSizes();
      expect(sizes).toHaveLength(10);
      for (const size of sizes) {
        expect(size.width, `${size.label} width at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(size.height, `${size.label} height at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(size.left, `${size.label} left edge at ${width}px`).toBeGreaterThanOrEqual(0);
        expect(size.right, `${size.label} right edge at ${width}px`).toBeLessThanOrEqual(width);
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
        "the page does not scroll sideways").toBe(true);
      await detail.locator('[data-issue-detail-view="output"]').tap();
      await expect(detail.locator('[data-issue-detail-view="output"]')).toHaveAttribute("aria-pressed", "true");
      await expect(detail).toContainText("No agent is running for this issue.");
      await detail.locator('[data-issue-detail-view="issue"]').tap();
      await expect(detail.locator('[data-issue-detail-view="issue"]')).toHaveAttribute("aria-pressed", "true");
      await expect(detail).toContainText("Description for #1");
      await page.screenshot({ path: info.outputPath(`issues-tabs-${width}.png`) });
      await detail.locator('[data-action="close-issue-preview"]').tap();
      await expect(detail).toBeHidden();
    }
  });

  // SPEC #6476 T-005q: the monitor row, search and New/Refresh measured
  // 30-42px tall on a phone. Below 601px they are 44px tap targets.
  test("Issues monitor controls, search and actions are 44px tap targets on a phone", async ({ page }, info) => {
    const root = page.locator(".issue-bridge-root");
    const controls = root.locator(".knowledge-monitor-controls :is(button, input):visible, .knowledge-search:visible, .workspace-toolbar-actions button:visible");
    const sizes = () => controls.evaluateAll(nodes => nodes.map(node => {
      const rect = node.getBoundingClientRect();
      return { label: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 30) || node.className, width: rect.width, height: rect.height };
    }));
    const minHeights = () => controls.evaluateAll(nodes => nodes.map(node => getComputedStyle(node).minHeight));
    expect((await sizes()).some(control => control.height < 44), "the fixture starts with desktop-sized controls").toBe(true);
    const desktop = await minHeights();
    expect(desktop).not.toContain("44px");
    await page.setViewportSize({ width: 601, height: 900 });
    expect(await minHeights(), "601px retains desktop control sizes").toEqual(desktop);
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      const measured = await sizes();
      expect(measured.map(control => control.label)).toEqual(expect.arrayContaining(["Auto-refill", "Autonomous mode", "Issues settings", "Refresh cached work items"]));
      // Issue #7728: the Start/Stop button left with the project stop/start.
      expect(measured).toHaveLength(6);
      for (const control of measured) {
        expect(control.width, `${control.label} width at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(control.height, `${control.label} height at ${width}px`).toBeGreaterThanOrEqual(44);
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
        "the page does not scroll sideways").toBe(true);
      await page.screenshot({ path: info.outputPath(`issues-controls-${width}.png`) });
    }
    const toggle = root.getByRole("switch", { name: "Auto-refill", exact: true });
    await toggle.scrollIntoViewIfNeeded();
    await toggle.tap();
    await expect.poll(() => messages(page)).toEqual([expect.objectContaining({ kind: "set_issue_monitor_auto_refill", enabled: true })]);
  });

  // SPEC #6476 T-005ic: card controls measured 13-36px on a phone (selection
  // 19px with a 13px box, card 35px, actions 36px, menu 28px, items 31px).
  test("Issues card selection, actions and menu are 44px tap targets on a phone", async ({ page }, info) => {
    const board = page.locator(".issue-queue-board");
    const cardControls = ".issue-queue-select:visible, .knowledge-row-select:visible, .knowledge-row-actions button:visible, .knowledge-row-menu-trigger:visible, .knowledge-row-menu-item:visible";
    const sizes = () => board.locator(cardControls).evaluateAll(nodes => nodes.map(node => {
      const rect = node.getBoundingClientRect();
      return { name: `${node.className.split(" ").at(-1)} ${node.getAttribute("data-action") ?? ""}`.trim(), width: rect.width, height: rect.height };
    }));
    const minHeights = () => board.locator(cardControls).evaluateAll(nodes => nodes.map(node =>
      `${node.className.split(" ").at(-1)} ${node.getAttribute("data-action") ?? ""} ${getComputedStyle(node).minHeight}`));
    const menu = row(page, 3).locator(".knowledge-row-menu");
    await menu.locator("summary").click();
    await expect(menu).toHaveAttribute("open", "");
    const desktop = await minHeights();
    expect(desktop.length, "desktop card controls, including open menu items, are present").toBeGreaterThan(5);
    expect(desktop.join("\n")).not.toContain("44px");
    await page.setViewportSize({ width: 601, height: 900 });
    expect(await minHeights(), "601px retains each desktop card control size").toEqual(desktop);
    await menu.locator("summary").click();
    await expect(menu).not.toHaveAttribute("open", "");
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      const card = row(page, 3);
      await card.scrollIntoViewIfNeeded();
      await card.locator(".knowledge-row-menu-trigger").tap();
      await expect(card.locator(".knowledge-row-menu")).toHaveAttribute("open", "");
      const measured = await sizes();
      expect(measured.map(control => control.name)).toEqual(expect.arrayContaining(
        ["issue-queue-select", "knowledge-row-select", "knowledge-row-action queue-push", "knowledge-row-menu-trigger", "knowledge-row-menu-item move-down"]));
      for (const control of measured) {
        expect(control.width, `${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(control.height, `${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
        "the page does not scroll sideways").toBe(true);
      await page.screenshot({ path: info.outputPath(`issues-cards-${width}.png`) });
      await card.locator(".knowledge-row-menu-trigger").tap();
      await expect(card.locator(".knowledge-row-menu")).not.toHaveAttribute("open", "");
      const select = card.locator(".issue-queue-select");
      const box = (await select.boundingBox())!;
      // Tap the label's enlarged lower-right area, away from the 13px box itself.
      await select.tap({ position: { x: box.width - 4, y: box.height - 4 } });
      await expect(select.locator("input")).toBeChecked();
      await select.locator("input").uncheck();
    }
  });
});

test("Issue #6994 merged work awaits measurement under Stopped with an explicit requeue action", async ({ page }) => {
  const reason = "Waiting for one day of production observations: AC-4";
  await page.evaluate(reason => {
    const fixture = window as any;
    fixture.__queueActivity([]);
    fixture.__queueSetEntries([{ number: 6994, title: "Merged work awaiting production observations",
      state: "open", labels: [], related_work_refs: [] }]);
    fixture.__queueConfirm([6994]);
    fixture.__queueInbox([{ issue: { number: 6994 }, state: "awaiting_measurement", exclusion_reason: reason }]);
  }, reason);
  const waiting = column(page, "stopped").locator('[data-issue-number="6994"]');
  await expect(waiting).toBeVisible();
  const badge = waiting.locator(".knowledge-row-badge");
  await expect(badge).toHaveText("Awaiting measurement");
  await expect(badge).toHaveAttribute("data-issue-explanation", /Only measurement evidence remains/);
  await expect(waiting).toContainText(reason);
  await expect(waiting).not.toContainText(/Needs (?:human|your attention)|Agent failed/);
  await expect(column(page, "queued").locator('[data-issue-number="6994"]')).toHaveCount(0);
  await waiting.locator('[data-action="requeue-issue"]').click();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "issue_monitor_requeue"))).toEqual([
    { kind: "issue_monitor_requeue", issue_number: 6994 },
  ]);
});

test("Issue #7536 merged work awaits external verification without taking attention or an active slot", async ({ page }) => {
  const reason = "Only release, main or another host verification remains: AC-4";
  await page.evaluate(reason => {
    const fixture = window as any;
    fixture.__queueActivity([]);
    fixture.__queueSetEntries([{ number: 7536, title: "Merged work awaiting release verification",
      state: "open", labels: [], related_work_refs: [] }]);
    fixture.__queueConfirm([7536], { state: "idle", active_count: 0, max_active_agents: 2,
      autonomous_issues: [{ issue_number: 7536, phase: "implementing", needs_human: false,
        review_dispatch_hold: { reason: "Old dispatch hold" }, steering: { reason: "Old steering request" } }] });
    fixture.__queueInbox([{ issue: { number: 7536 }, state: "awaiting_verification", exclusion_reason: reason }]);
  }, reason);
  const waiting = column(page, "stopped").locator('[data-issue-number="7536"]');
  await expect(waiting).toBeVisible();
  const badge = waiting.locator(".knowledge-row-badge");
  await expect(badge).toHaveText("Awaiting verification");
  await expect(badge).toHaveAttribute("data-issue-explanation", /Only release, main or another host verification remains/);
  await expect(waiting).toContainText(reason);
  await expect(waiting).not.toContainText(/Needs (?:human|your attention)|Agent failed|Old dispatch hold|Old steering request/);
  await expect(page.locator(".knowledge-monitor-pill")).toHaveAttribute("title", /Awaiting attention 0/);
  await expect(column(page, "active").locator("h3")).toHaveText("Running · 0");
  await expect(column(page, "queued").locator('[data-issue-number="7536"]')).toHaveCount(0);
  await waiting.locator('[data-action="requeue-issue"]').click();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "issue_monitor_requeue"))).toEqual([
    { kind: "issue_monitor_requeue", issue_number: 7536 },
  ]);
});

test("Issue #6880 artifact diagnostics recover to queued without a requeue request", async ({ page }, info) => {
  const projectionPath = process.env.GWT_PLAYWRIGHT_ISSUE_6880_PROJECTION;
  test.skip(!projectionPath, "Requires the projections emitted by the Issue #6880 Rust regression test");
  const body = readFileSync(projectionPath!, "utf8");
  const snapshots = JSON.parse(body);
  await info.attach("artifact-readiness-projections", { body, contentType: "application/json" });
  expect(snapshots).toHaveLength(3);
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueActivity([]);
    fixture.__queueSetEntries([{ number: 42, state: "open", labels: ["design"], related_work_refs: [],
      title: "Reposted multipart SPEC artifacts" }]);
  });
  const reasons: string[] = [];
  for (const [index, snapshot] of snapshots.entries()) {
    const item = snapshot.inbox[0];
    expect(item.issue.number).toBe(42);
    expect(item.state).toBe(index < 2 ? "not_ready" : "queued");
    const reason = item.exclusion_reason;
    await page.evaluate(snapshot => {
      const fixture = window as any;
      fixture.__queueConfirm(snapshot.status.queue, snapshot.status.gui_status || {});
      fixture.__queueInbox(snapshot.inbox);
    }, snapshot);
    const card = row(page, 42);
    await expect(card).toBeVisible();
    await expect(card.locator(".knowledge-row-badge")).toHaveText(index < 2 ? "Not ready" : "Queued");
    if (index < 2) {
      expect(reason).toBeTruthy();
      await expect(card).toContainText(reason);
      reasons.push(reason);
    } else {
      await expect(column(page, "queued").locator('[data-issue-number="42"]')).toBeVisible();
      for (const previous of reasons) await expect(card).not.toContainText(previous);
    }
  }
  expect(await messages(page)).toEqual([]);
  expect(await page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "issue_monitor_requeue"))).toEqual([]);
});

test("Issue #6690 delivered open parent waits without an Agent failed badge", async ({ page }, info) => {
  const projectionPath = process.env.GWT_PLAYWRIGHT_ISSUE_6690_PROJECTION;
  test.skip(!projectionPath, "Requires the normalized projection emitted by the Issue #6690 Rust regression test");
  const body = readFileSync(projectionPath!, "utf8");
  const projection = JSON.parse(body);
  await info.attach("normalized-rust-monitor-projection", { body, contentType: "application/json" });
  // The Rust regression proves normalization. This browser check consumes its
  // actual output and proves only the existing UI's rendering of that output.
  const delivered = projection.inbox.find((item: any) => item.issue_number === 42);
  const failed = projection.inbox.find((item: any) => item.issue_number === 43);
  expect(delivered).toMatchObject({ state: "queued", recoverable_merged: true });
  expect(delivered.completion_reason).toMatch(/^delivered_by_pr_/);
  expect(delivered.error_message ?? null).toBeNull();
  expect(failed).toMatchObject({ state: "agent_failed", recoverable_merged: false });
  expect(projection.queue).toContain(42);
  await page.evaluate(projection => {
    const fixture = window as any;
    fixture.__queueActivity([]);
    fixture.__queueSetEntries(projection.inbox.map((item: any) => ({
      number: item.issue_number, state: "open", labels: [], related_work_refs: [],
      title: item.issue_number === 42 ? "Open parent with a delivered slice" : "Undelivered failure",
    })));
    fixture.__queueConfirm(projection.queue, projection.gui_status || {});
    fixture.__queueInbox(projection.inbox.map((item: any) => ({ ...item, issue: { number: item.issue_number } })));
  }, projection);
  const parent = column(page, "queued").locator('[data-issue-number="42"]');
  await expect(parent).toBeVisible();
  await expect(parent.locator(".knowledge-row-badge")).toHaveText("Queued");
  await expect(parent).not.toContainText(/Agent failed|Agent error|Needs (?:human|your attention)/);
  await expect(column(page, "done").locator('[data-issue-number="42"]')).toHaveCount(0);
  await parent.locator(".knowledge-row-select").click();
  await page.locator('.knowledge-detail-pane [data-issue-detail-view="output"]').click();
  await expect(page.locator(".knowledge-detail-pane .issue-preview-empty")).toHaveText("Waiting in queue. No agent has started.");
  await expect(column(page, "error").locator('[data-issue-number="43"] .knowledge-row-badge')).toHaveText("Agent failed");
});

test("AC34 local agent census separates five live agents from eighteen recorded Works", async ({ page }) => {
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([1, 2, 3, 4, 5].map(number => ({ number, title: `Issue ${number}`, state: "open",
      labels: [], related_work_refs: [{id:`work-${number}`}] })));
    fixture.__queueInbox([{issue:{number:4},state:"launched"},
      {issue:{number:5},state:"blocked_by_claim",blocked_by_owner:"another-terminal"}]);
    fixture.__queueEvent({kind:"active_work_projection",projection:{id:"queue-fixture",active_works:[
      {id:"work-4",active_agents:18,agents:[],works:[]},
    ]}});
    fixture.__queueActivity([
      {window_id:"tab-queue::pm",session_id:"pm",runtime_incarnation:1,is_pm:true},
      ...[1,1,2,3].map((issue_number,index)=>({window_id:`tab-queue::live-${index}`,
        session_id:`session-${index}`,runtime_incarnation:1,is_pm:false,issue_number})),
    ]);
  });
  const metric = page.locator('[data-metric="active"]');
  await expect(metric).toHaveText("Active 5 · 3 issues · PM 1");
  await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(3);
  await expect(row(page,4)).toContainText("Recorded work");
  await expect(row(page,5)).toContainText("Claimed elsewhere");
  await page.screenshot({ path: test.info().outputPath("local-live-five-agents.png") });
  await page.evaluate(() => {
    const fixture=window as any;
    fixture.__queueActivity([{window_id:"tab-queue::pm",session_id:"pm",runtime_incarnation:1,is_pm:true}],
      "2026-10-24T15:00:01Z");
  });
  await expect(metric).toHaveText("Active 1 · 0 issues · PM 1");
  await page.evaluate(() => {
    const fixture=window as any;
    fixture.__queueActivity([{window_id:"tab-queue::stale",session_id:"stale",runtime_incarnation:1,is_pm:false,issue_number:1}],
      "2026-10-24T15:00:00Z");
  });
  await expect(metric).toHaveText("Active 1 · 0 issues · PM 1");
  await expect(column(page,"active").locator(".knowledge-row")).toHaveCount(0);
});
test("AC34 launch-failed and queued stale windows never advertise a live pane", async ({ page }) => {
  await page.evaluate(() => {
    const fixture = window as any;
    const numbers = [4499, 5016, 4777];
    fixture.__queueSetEntries(numbers.map(number => ({ number, title: `Issue ${number}`, state: "open",
      labels: [], related_work_refs: [{ id: `work-${number}` }] })));
    fixture.__queueStatus({ active_count: 19, max_active_agents: 4,
      terminal_queue: [{ number: 5016, queued_by: "operator" }], queue_len: 1 });
    fixture.__queueInbox([
      { issue: { number: 4499 }, state: "launch_failed", error_message: "Machine agent Manual admission cannot start" },
      { issue: { number: 5016 }, state: "queued", queue_position: 1 },
      { issue: { number: 4777 }, state: "launched" },
    ]);
    const workspace = fixture.__queueWorkspace;
    workspace.tabs[0].workspace.windows.push(...numbers.map(number => ({
      id: `tab-queue::agent-${number}`, session_id: `session-${number}`, title: `Issue ${number} agent`,
      preset: "agent", agent_id: "codex", status: "idle", persist: true, minimized: false, maximized: false,
      geometry: { x: 80, y: 80, width: 900, height: 600 }, z_index: 2,
      placement: { kind: "surface" },
    })));
    fixture.__queueEvent({ kind: "workspace_state", workspace });
    fixture.__queueEvent({ kind: "active_work_projection", projection: { id: "queue-fixture", active_works:
      [...numbers, ...Array.from({ length: 16 }, (_, index) => 6000 + index)].map(number => ({
        id: `work-${number}`, linked_issue_numbers: [number], active_agents: 1,
        lifecycle_state: "active", status_category: "active", works: [], agents: [{
          window_id: `tab-queue::agent-${number}`, session_id: `session-${number}`, agent_id: "codex",
        }] })) } });
    fixture.__queueActivity([
      { window_id: "tab-queue::pm", session_id: "pm", runtime_incarnation: 1, is_pm: true },
      { window_id: "tab-queue::agent-4777", session_id: "session-4777", runtime_incarnation: 1, issue_number: 4777, is_pm: false },
    ]);
  });
  await expect(page.locator('[data-metric="active"]')).toHaveText("Active 2 · 1 issue · PM 1");
  await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(1);
  await expect(column(page, "active").locator('[data-issue-number="4777"]')).toHaveCount(1);
  for (const number of [4499, 5016]) {
    await expect(row(page, number)).not.toContainText("Shown in Monitor");
    await expect(row(page, number).locator('[data-action="focus-surface-window"]')).toHaveCount(0);
    await expect(column(page, "active").locator(`[data-issue-number="${number}"]`)).toHaveCount(0);
    await row(page, number).locator(".knowledge-row-select").click();
    await expect(page.locator(".knowledge-detail-pane")).not.toContainText("Shown in Monitor");
    await expect(page.locator('.knowledge-detail-pane [data-action="open-window"]')).toHaveCount(0);
  }
  await expect(row(page, 4777)).toContainText("Shown in Monitor");
  await expect(row(page, 4777).locator('[data-action="focus-surface-window"]')).toHaveCount(1);
  await page.evaluate(() => (window as any).__queueActivity([
    { window_id: "tab-queue::pm", session_id: "pm", runtime_incarnation: 1, is_pm: true },
  ]));
  await expect(page.locator('[data-metric="active"]')).toHaveText("Active 1 · 0 issues · PM 1");
  await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(0);
  await expect(row(page, 4777)).not.toContainText("Shown in Monitor");
  await expect(row(page, 4777).locator('[data-action="focus-surface-window"]')).toHaveCount(0);
});

async function confirm(page: Page, numbers: number[], extra = {}) {
  await page.evaluate(({numbers, extra}) => (window as any).__queueConfirm(numbers, extra), {numbers, extra});
}
async function drag(page: Page, number: number, target: Locator) {
  await row(page, number).dragTo(target);
}
async function titleMetrics(title: Locator) {
  let metrics: { height: number; lineHeight: number; fits: boolean } | null = null;
  // A detail reply may replace the title after Playwright resolves the locator.
  // Re-resolve it instead of accepting zero geometry from the detached node.
  await expect.poll(async () => {
    metrics = await title.evaluate(element => {
      if (!element.isConnected || element.clientWidth === 0
        || getComputedStyle(element).visibility !== "visible") return null;
      const oneLine = element.cloneNode(false) as HTMLElement;
      oneLine.textContent = "M";
      Object.assign(oneLine.style, { position: "absolute", visibility: "hidden", width: `${element.clientWidth}px`, height: "auto" });
      element.parentElement!.appendChild(oneLine);
      const lineHeight = oneLine.getBoundingClientRect().height;
      oneLine.remove();
      return { height: element.getBoundingClientRect().height, lineHeight,
        fits: element.scrollHeight <= element.clientHeight && element.scrollWidth <= element.clientWidth };
    });
    return metrics !== null && metrics.height > 0 && metrics.lineHeight > 0;
  }, { message: "the current visible title has measurable geometry" }).toBe(true);
  return metrics!;
}

test("Issue #5400 unchanged entry revisions retain the list and current detail", async ({ page }) => {
  await page.evaluate(() => (window as any).__queueEntries("entries-v1"));
  await row(page, 2).locator(".knowledge-row-select").click();
  await expect(page.locator(".knowledge-detail-title")).toHaveText("Second backlog issue");
  await expect(page.locator(".knowledge-detail-pane")).toContainText("Description for #2");
  await row(page, 1).evaluate(element => { (window as any).__revisionRow = element; });

  await page.evaluate(() => (window as any).__queueEntries("entries-v1"));
  expect(await row(page, 1).evaluate(element => element === (window as any).__revisionRow),
    "same revision preserves the exact list node").toBe(true);
  await expect(row(page, 2)).toHaveClass(/selected/);
  await expect(page.locator(".knowledge-detail-title")).toHaveText("Second backlog issue");
  await expect(page.locator("[data-action='refresh-knowledge']")).toBeEnabled();

  await page.evaluate(() => (window as any).__queueEntries("entries-v2", { number: 1, title: "Changed first issue" }));
  await expect(row(page, 1)).toContainText("Changed first issue");
  expect(await row(page, 1).evaluate(element => element === (window as any).__revisionRow),
    "changed revision updates the list").toBe(false);
  const search = page.locator(".knowledge-search");
  await search.fill("Second backlog");
  await expect(row(page, 1)).toHaveCount(0);
  await expect(row(page, 2)).toBeVisible();
  await row(page, 2).evaluate(element => { (window as any).__searchRevisionRow = element; });
  await page.evaluate(() => (window as any).__queueEntries("entries-v2"));
  expect(await row(page, 2).evaluate(element => element === (window as any).__searchRevisionRow),
    "same revision preserves the current search result node").toBe(true);
  await expect(row(page, 1)).toHaveCount(0);
  await expect(page.locator(".knowledge-detail-title")).toHaveText("Second backlog issue");
  await search.fill("");
  await expect(row(page, 1)).toContainText("Changed first issue");
  await expect(page.getByText("Issue load failed", { exact: true })).toHaveCount(0);
});

test("Issue #5401 replays retain focus and only changed Issue keys replace rows", async ({ page }, info) => {
  // The initial census moves Issue 5 independently of the entries response.
  // Finish that move before counting mutations caused by entry replays.
  await expect(column(page, "active").locator('[data-issue-number="5"]')).toBeVisible();
  const select = row(page, 2).locator(".knowledge-row-select");
  await select.focus();
  await page.evaluate(() => {
    (window as any).__keptRow = document.querySelector('[data-issue-number="2"].knowledge-row');
    (window as any).__rowAdds = 0;
    const observer = new MutationObserver(records => {
      for (const record of records) for (const node of record.addedNodes) {
        if (node instanceof Element) (window as any).__rowAdds += Number(node.matches(".knowledge-row")) + node.querySelectorAll(".knowledge-row").length;
      }
    });
    observer.observe(document.querySelector(".knowledge-list")!, { childList: true, subtree: true });
    (window as any).__queueEntries(undefined);
  });
  await expect(select).toBeFocused();
  expect(await page.evaluate(() => (window as any).__rowAdds)).toBe(0);
  await page.evaluate(() => (window as any).__queueEntries("new-revision-same-content"));
  await expect(select).toBeFocused();
  expect(await page.evaluate(() => (window as any).__rowAdds)).toBe(0);
  await page.evaluate(() => (window as any).__queueTitle(1, "Updated key one"));
  await expect(row(page, 1)).toContainText("Updated key one");
  expect(await row(page, 2).evaluate(node => node === (window as any).__keptRow)).toBe(true);
  await expect(select).toBeFocused();
  expect(await page.evaluate(() => (window as any).__rowAdds)).toBe(1);
  await info.attach("keyed-row-counts", { body: JSON.stringify({ identical_replay_created: 0, one_changed_key_created: 1 }), contentType: "application/json" });
  await row(page, 1).locator(".knowledge-row-select").focus();
  await page.evaluate(() => (window as any).__queueTitle(1, "Updated focused key"));
  await expect(row(page, 1)).toContainText("Updated focused key");
  await expect(row(page, 1).locator(".knowledge-row-select")).toBeFocused();
});

test("Issue #5401 large collections retain scroll, selection and native keyboard across virtual rows", async ({ page }, info) => {
  await page.evaluate(() => (window as any).__queueSetEntries(Array.from({ length: 1545 }, (_, index) => ({
    number: index + 1000, title: `Virtual issue ${index + 1000}`, state: "open", labels: [], is_spec: false,
  }))));
  const pane = page.locator(".knowledge-list-pane");
  const mounted = () => page.locator(".knowledge-row").count();
  await expect(column(page, "backlog").locator("h3")).toHaveText("Not in the queue · 1545");
  await column(page, "backlog").getByRole("button", {name:"1540 more · Show all",exact:true}).click();
  expect(await mounted()).toBeLessThan(200);
  await pane.evaluate(node => { node.scrollTop = 10000; });
  await expect.poll(() => row(page, 1000).count()).toBe(0);
  const position = await pane.evaluate(node => node.scrollTop);
  const visible = column(page, "backlog").locator(".knowledge-row:visible").first();
  const number = Number(await visible.getAttribute("data-issue-number"));
  await page.evaluate(() => (window as any).__queueEntries(undefined));
  expect(await pane.evaluate(node => node.scrollTop)).toBe(position);
  expect(await mounted()).toBeLessThan(200);
  const select = row(page, number).locator(".knowledge-row-select");
  await expect(select).toHaveAttribute("aria-description", /open on GitHub/);
  await page.mouse.move(1590, 1090);
  await select.focus();
  await select.press("Enter");
  const detail = page.locator(".knowledge-detail-pane");
  await expect(detail).toBeFocused();
  await detail.press("Escape");
  await expect(row(page, number).locator(".knowledge-row-select")).toBeFocused();
  await pane.evaluate(node => { node.scrollTop = node.scrollHeight; });
  await expect(row(page, 2544)).toBeAttached();
  await pane.evaluate(node => { node.scrollTop = 0; });
  await expect(row(page, 1000)).toBeAttached();
  const boundary = column(page, "backlog").locator(".knowledge-row").last();
  const boundaryNumber = Number(await boundary.getAttribute("data-issue-number"));
  const lastControl = row(page, boundaryNumber).locator("button:visible, input:visible, summary:visible").last();
  await lastControl.focus();
  await lastControl.press("Tab");
  await expect(row(page, boundaryNumber + 1).locator('[data-action="queue-select"]')).toBeFocused();
  await info.attach("virtual-row-counts", { body: JSON.stringify({ total: 1545, mounted: await mounted(), limit: 200 }), contentType: "application/json" });
});

test("Issue #5401 preserves focused controls across column moves and identical detail replays", async ({ page }) => {
  const selection = row(page, 1).locator('[data-action="queue-select"]');
  await selection.focus();
  await confirm(page, [1, 3, 4]);
  await expect(column(page, "queued").locator('[data-issue-number="1"]')).toBeVisible();
  await expect(selection).toBeFocused();
  await row(page, 2).locator(".knowledge-row-select").click();
  const detail = page.locator(".knowledge-detail-pane");
  await expect(detail).toContainText("Description for #2");
  const detailTab = detail.getByRole("button", { name: "Issue", exact: true });
  await detailTab.focus();
  await page.evaluate(() => (window as any).__queueEntries(undefined));
  await expect(detailTab).toBeFocused();
  await page.evaluate(() => (window as any).__queueSetEntries([
    ...Array.from({length:7},(_,index)=>({number:100+index,title:`Backlog ${index}`,state:"open",labels:[]})),
    {number:1,title:"Moving queued issue",state:"open",labels:[]},
  ]));
  await row(page,1).locator('[data-action="queue-select"]').focus();
  await confirm(page,[3,4]);
  await expect(column(page,"backlog").locator('[data-issue-number="1"]')).toBeAttached();
  await expect(row(page,1).locator('[data-action="queue-select"]')).toBeFocused();
});

test("Issue #5321 responsive summary and on-demand preview", async ({ page }, info) => {
  const before = process.env.GWT_ISSUE_5321_PHASE === "before";
  const phase = before ? "before" : "after";
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const root = page.locator(".issue-bridge-root");
  const pane = root.locator(".knowledge-list-pane");
  const detail = root.locator(".knowledge-detail-pane");
  const capture = async (name: string) => {
    const path = process.env.GWT_ISSUE_5321_EVIDENCE
      ? join(process.env.GWT_ISSUE_5321_EVIDENCE, `${phase}-${theme}-${name}.png`)
      : info.outputPath(`${phase}-${theme}-${name}.png`);
    await page.screenshot({ path });
    await info.attach(`${phase}-${theme}-${name}`, { path, contentType: "image/png" });
  };
  for (const width of [900, 1440]) {
    await page.setViewportSize({ width, height: 1000 });
    await capture(`${width}-default`);
    if (before) continue;
    await expect(root).toHaveAttribute("data-preview-hidden", "true");
    await expect(detail).not.toBeVisible();
    const paneBox = (await pane.boundingBox())!;
    const shellBox = (await root.locator(".issue-list-shell").boundingBox())!;
    expect(Math.abs(paneBox.width - shellBox.width), "default Kanban uses the full list width").toBeLessThan(2);
    const statusBox = (await root.getByRole("group", { name: "Issues status", exact: true }).boundingBox())!;
    const controlsBox = (await root.getByRole("group", { name: "Issues controls", exact: true }).boundingBox())!;
    expect(statusBox.y + statusBox.height, "status precedes actions").toBeLessThanOrEqual(controlsBox.y);
    const filterBox = (await root.locator(".workspace-toolbar").boundingBox())!;
    expect(controlsBox.y + controlsBox.height, "actions precede filters").toBeLessThanOrEqual(filterBox.y);
    expect(filterBox.y + filterBox.height - statusBox.y, "three rows retain more space than the old 293px header").toBeLessThan(240);
    const title = "First backlog issue with a long descriptive title that preserves every word in the preview while each Kanban card stays compact and readable across both viewport sizes";
    await page.evaluate(title => (window as any).__queueTitle(1, title), title);
    const cardTitle = row(page, 1).locator(".knowledge-row-title");
    await expect(cardTitle).toHaveText(title);
    const cardMetrics = await titleMetrics(cardTitle);
    expect(cardMetrics.height, "long card title is at most two lines").toBeLessThanOrEqual(cardMetrics.lineHeight * 2 + 1);
    await row(page, 1).locator(".knowledge-row-select").click();
    await expect(root).toHaveAttribute("data-preview-hidden", "false");
    await expect(detail).toBeVisible();
    const previewTitle = detail.locator(".knowledge-detail-title");
    await expect(previewTitle).toHaveText(title);
    await expect(previewTitle).toBeVisible();
    const previewMetrics = await titleMetrics(previewTitle);
    expect(previewMetrics.fits, "preview shows the complete title without clipping").toBe(true);
    expect(previewMetrics.height, "preview title wraps naturally").toBeGreaterThan(previewMetrics.lineHeight * 2);
    if (width === 900) {
      const openPaneBox = (await pane.boundingBox())!;
      expect(Math.abs(openPaneBox.width - paneBox.width), "narrow preview overlays the full width board").toBeLessThan(2);
    } else {
      expect((await pane.boundingBox())!.width, "wide preview shares the list shell").toBeLessThan(paneBox.width - 100);
    }
    await capture(`${width}-preview`);
    await detail.locator('[data-action="close-issue-preview"]').click();
    await expect(root).toHaveAttribute("data-preview-hidden", "true");
    expect(Math.abs((await pane.boundingBox())!.width - shellBox.width), "closing preview restores full width").toBeLessThan(2);
    await page.evaluate(() => (window as any).__queueTitle(1, "First backlog issue"));
  }
  if (before) return;
  const statusPill = root.locator(".knowledge-monitor-pill");
  for (const [extra, label, tone] of [
    [{ enabled: false, state: "disabled", active_count: 0 }, "Stopped", "idle"],
    [{ enabled: true, state: "idle", active_count: 0, queue_len: 0 }, "Waiting · Empty", "idle"],
    [{ enabled: true, state: "active", active_count: 1, max_active_agents: 2, queue_len: 2 }, "Running", "active"],
    [{ enabled: true, state: "active", active_count: 2, max_active_agents: 2, queue_len: 2 }, "Waiting · Full", "idle"],
    [{ enabled: true, state: "error", active_count: 0, last_error: "Fixture current failure" }, "⚠ Error", "blocked"],
  ] as const) {
    await page.evaluate(extra => (window as any).__queueStatus({ last_error: null, quota_hold: null, ...extra }), extra);
    await expect(statusPill).toHaveText(label);
    await expect(statusPill).toHaveAttribute("data-tone", tone);
  }
  await root.locator('[data-action="monitor-diagnostics"]').click();
  await expect(page.locator('.notification-center__item[data-error-key^="issue-monitor:"]').filter({ hasText: "Fixture current failure" })).toContainText("Fixture current failure");
  await page.getByRole("button", { name: "Close notifications", exact: true }).click();
  await page.evaluate(() => (window as any).__queueStatus({ state: "idle", last_error: null, active_count: 0, queue_len: 0 }));
  await expect(statusPill).toHaveText("Waiting · Empty");
  await expect(statusPill).toHaveAttribute("data-tone", "idle");
  await page.setViewportSize({ width: 900, height: 1000 });
  await root.getByRole("button", { name: "Split", exact: true }).click();
  await expect(root).toHaveAttribute("data-view-mode", "split");
  const splitList = (await pane.boundingBox())!;
  const splitDetail = (await detail.boundingBox())!;
  expect(splitList.x + splitList.width, "narrow Split keeps its interactive list beside the detail pane").toBeLessThanOrEqual(splitDetail.x + 1);
});

test("Issue #5603 GitHub API read limit shows its reason and retry time, then clears", async ({ page }) => {
  const pill = page.locator(".knowledge-monitor-pill");
  await page.evaluate(() => (window as any).__queueStatus({
    enabled: true, state: "idle", active_count: 0, last_error: null,
    github_budget: { core: { throttled: true,
      reason: "budget_reserve: resource=core remaining=0 reserve=1000",
      backoff_until: "2026-10-16T01:59:53Z" } },
  }));
  await expect(pill).toHaveText("Limited · GitHub");
  await expect(pill).toHaveAttribute("data-tone", "idle");
  await expect(pill).toHaveAttribute("title", /GitHub API reads limited.*core.*budget_reserve.*Retry 2026-10-16T01:59:53Z/);
  await pill.focus();
  await expect(page.locator('.issue-control-explanation[role="tooltip"]:visible')).toContainText("Retry 2026-10-16T01:59:53Z");

  await page.evaluate(() => (window as any).__queueStatus({ state: "error", last_error: "unrelated scan fault" }));
  await expect(pill).toHaveText("⚠ Error");
  await expect(pill).toHaveAttribute("title", /Details in notifications.*GitHub API reads limited.*Retry 2026-10-16T01:59:53Z/);

  await page.evaluate(() => (window as any).__queueStatus({
    state: "idle", last_error: null, github_budget: { core: { throttled: false } },
  }));
  await expect(pill).toHaveText("Running");
  await expect(pill).toHaveAttribute("title", "");
});

test("Issue #5396 lazy preview retains DOM across unchanged list and detail replies", async ({ page }, info) => {
  const detail = page.locator(".knowledge-detail-pane");
  expect(await page.evaluate(() => (window as any).__queueMessages.filter((message: any) =>
    message.kind === "select_knowledge_bridge_entry").length)).toBe(0);
  await row(page, 1).locator(".knowledge-row-select").click();
  await expect(detail.getByText("Description for #1", { exact: true })).toBeVisible();
  const metrics = await page.evaluate(async () => {
    const fixture = window as any;
    const pane = document.querySelector(".knowledge-detail-pane")!;
    const title = pane.querySelector(".knowledge-detail-title")!;
    const disclosure = pane.querySelector("details")!;
    disclosure.open = false;
    let replacements = 0;
    const observer = new MutationObserver(() => { if (!title.isConnected) replacements++; });
    observer.observe(pane, { childList: true, subtree: true });
    const before = fixture.__queueMessages.length;
    const started = performance.now();
    for (let index = 0; index < 20; index++) {
      fixture.__queueTitle(1, title.textContent);
      fixture.__queueReplayDetail();
    }
    await new Promise(resolve => setTimeout(resolve, 500));
    observer.disconnect();
    return { replies: 40, replacements, retained: title.isConnected,
      disclosureOpen: disclosure.open, elapsedMs: performance.now() - started,
      extraSelections: fixture.__queueMessages.slice(before).filter((message: any) =>
        message.kind === "select_knowledge_bridge_entry").length };
  });
  await info.attach("preview-refresh-metrics", { body: JSON.stringify(metrics), contentType: "application/json" });
  expect(metrics.retained).toBe(true);
  expect(metrics.replacements).toBe(0);
  expect(metrics.disclosureOpen).toBe(false);
  expect(metrics.extraSelections).toBe(0);
  await page.evaluate(() => (window as any).__queueRefreshDetail());
  await expect(detail.locator(".knowledge-detail-title")).toHaveText("Refreshed issue");
});

// Issue #7728 AC-1/AC-2: Settings stops and starts the project through the
// same confirmation and the same operation as the Hub project list.
test("Issue #7728 Settings stops and starts the project through the shared confirmation", async ({ page }, info) => {
  const settings = page.locator('.workspace-window[data-preset="settings"]');
  const pm = (paused: boolean) => ({ kind: "pm_status", project_key: new URL(page.url()).pathname.split("/").filter(Boolean).at(-1),
    available: true, paused, auto_start: true, configured_agent_id: "claude", loop_interval_secs: 60, is_running: true });
  const sent = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "set_project_autonomy"));
  await page.locator('.issue-bridge-root [data-action="monitor-settings"]').click();
  await expect(settings).toBeVisible();
  const controls = settings.locator("[data-settings-issues-controls]");
  const project = controls.locator('[data-settings-launch-action="project-autonomy"]');
  const state = project.locator("[data-project-autonomy-state]");
  await expect(controls.getByLabel("Monitoring", { exact: true })).toHaveCount(0);
  await page.evaluate(event => { (window as any).__queueStatus({ enabled: true, active_count: 1 }); (window as any).__queueEvent(event); }, pm(false));
  await expect(state).toHaveText("Running");

  const dialog = page.getByRole("dialog", { name: "Stop this project?" });
  await project.getByRole("button", { name: "Stop…" }).click();
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("New assignments and the Project Manager patrol stop now");
  await expect(dialog).toContainText("A stop cannot be cancelled");
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  const path = info.outputPath(`project-stop-settings-${info.project.name}.png`);
  await page.screenshot({ path });
  await info.attach(`project-stop-settings-${info.project.name}`, { path, contentType: "image/png" });
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(await sent()).toEqual([]);
  await project.getByRole("button", { name: "Stop…" }).click();
  await dialog.getByRole("button", { name: "Stop project" }).click();
  await expect(dialog).toHaveCount(0);
  expect(await sent()).toEqual([{ kind: "set_project_autonomy", running: false }]);

  // Stop pending is one-way; the project settles as Stopped once agents finish.
  await page.evaluate(event => { (window as any).__queueStatus({ enabled: false, active_count: 1 }); (window as any).__queueEvent(event); }, pm(true));
  await expect(state).toHaveText("Stop pending · 1 agent finishing");
  await expect(project.getByRole("button")).toHaveCount(0);
  await page.evaluate(() => (window as any).__queueStatus({ enabled: false, active_count: 0 }));
  await expect(state).toHaveText("Stopped");
  await project.getByRole("button", { name: "Start" }).click();
  await expect(dialog).toHaveCount(0);
  expect((await sent()).at(-1)).toEqual({ kind: "set_project_autonomy", running: true });
});

test("T24 Issues and Settings keep independent hosts, inputs and preview at 1280px and 400px", async ({ page }, info) => {
  const issues = page.locator('.workspace-window[data-preset="issue"]');
  const root = issues.locator(".issue-bridge-root");
  const issuesRail = page.locator('.op-rail [data-surface="issues"]');
  const settingsTool = page.locator('#app-tools [data-surface="settings"]');
  const settings = page.locator('.workspace-window[data-preset="settings"]');
  const controls = settings.locator("[data-settings-issues-controls]");
  const candidates = settings.locator("[data-settings-candidates]");
  const capture = async (name: string) => {
    const path = info.outputPath(`independent-issues-settings-${name}.png`);
    await page.screenshot({ path });
    await info.attach(`independent-issues-settings-${name}`, { path, contentType: "image/png" });
  };
  await expect(issues).toBeInViewport({ ratio: 1 });
  await expect(issuesRail).toHaveAttribute("aria-pressed", "true");
  await expect(issues.locator(".settings-root, .settings-tabs, .settings-heading")).toHaveCount(0);
  await expect(issues.locator(".title-text")).toHaveText("Issues");
  await expect(root.locator(".knowledge-search")).toBeVisible();
  await expect(root.locator('[data-action="issue-new"]')).toBeVisible();
  await expect(root.locator('[data-action="refresh-knowledge"]')).toBeVisible();
  await expect(root.locator("[data-queue-column]")).toHaveCount(7);
  await expect(root.locator(".knowledge-detail-pane")).toBeHidden();
  await capture("issues");
  await root.locator(".knowledge-search").fill("First");
  await row(page, 1).locator(".knowledge-row-select").click();
  await expect(root.locator(".knowledge-detail-title")).toHaveText("First backlog issue");
  const search = root.locator(".knowledge-search");
  await root.locator('[data-action="monitor-settings"]').click();
  await expect(settings).toBeVisible();
  await expect(settingsTool).toHaveAttribute("aria-pressed", "true");
  await expect(settings.locator(".issue-bridge-root, .issue-queue-board, .knowledge-detail-pane")).toHaveCount(0);
  await expect(settings.locator('[data-settings-tab="issues"]')).toHaveAttribute("aria-selected", "true");
  await expect(settings.locator('[data-settings-tab="issues"]')).toContainText("Issues execution settings");
  await expect(controls).toBeVisible();
  await expect(candidates).toBeVisible();
  await expect(page.locator(".issue-bridge-root")).toHaveCount(1);
  await expect(settings.getByRole("tablist", { name: "Settings sections" })).toHaveAttribute("aria-orientation", "vertical");
  await expect(settings.locator(".settings-tabs")).toContainText("Application settings");
  await expect(settings.locator(".settings-tabs")).toContainText("Project settings");
  for (const name of ["Max active", "Max active mode", "Apply Max active"]) {
    await expect(controls.getByLabel(name, { exact: true })).toHaveCount(0);
  }
  await expect(controls.getByLabel("Autonomous", { exact: true })).toBeVisible();
  await expect(controls.getByLabel("Monitoring", { exact: true })).toHaveCount(0);
  await expect(controls.locator('[data-settings-launch-action="project-autonomy"]')).toBeVisible();
  await expect(settings.locator('[data-settings-panel="system"]').getByLabel("Auto-apply updates", { exact: true })).toHaveCount(1);
  await expect(settings.locator('[data-settings-panel="issues"]').getByLabel("Auto-apply updates", { exact: true })).toHaveCount(0);
  await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "agents" } })));
  await expect(candidates).toBeFocused();
  await expect(page.locator(".issue-bridge-root")).toHaveCount(1);
  await chooseInNavigation(page, '.op-rail [data-surface="issues"]');
  await expect(root.locator(".knowledge-detail-title")).toHaveText("First backlog issue");
  await expect(search).toHaveValue("First");
  await expect(settings).toBeHidden();
  await page.getByRole("button", { name: "Split view", exact: true }).click();
  const left = page.getByRole("region", { name: "Left pane", exact: true });
  const right = page.getByRole("region", { name: "Right pane", exact: true });
  await right.getByRole("combobox", { name: "Right pane surface" }).focus();
  await chooseInNavigation(page, '#app-tools [data-surface="settings"]');
  await settings.locator('[data-settings-tab="issues"]').click();
  await expect(left).toHaveAttribute("data-surface", "issues");
  await expect(right).toHaveAttribute("data-surface", "settings");
  const labels = controls.getByRole("group", { name: "Allowed labels", exact: true });
  const bug = labels.getByRole("checkbox", { name: "bug", exact: true });
  const draft = labels.getByRole("checkbox", { name: "draft", exact: true });
  await bug.click();
  await expect(bug).toBeEnabled();
  await expect(bug).toBeChecked();
  await draft.click();
  await expect(draft).toBeEnabled();
  await confirm(page, [3, 4]);
  await expect(bug).toBeChecked();
  await expect(draft).toBeChecked();
  await expect(draft).toBeFocused();
  await expect(search).toHaveValue("First");
  await expect(root.locator(".knowledge-detail-title")).toHaveText("First backlog issue");
  await settings.locator('[data-settings-tab="system"]').click();
  await expect(left).toHaveAttribute("data-surface", "issues");
  await expect(root.locator(".issue-queue-board")).toBeVisible();
  await expect(settings.locator('[data-settings-tab="system"]')).toHaveAttribute("aria-selected", "true");
  await capture("split");
  await page.getByRole("button", { name: "Close split", exact: true }).click();
  await page.setViewportSize({ width: 400, height: 900 });
  await chooseInNavigation(page, '.op-rail [data-surface="issues"]');
  await expect(issues).toBeVisible();
  await expect(search).toHaveValue("First");
  await expect(issues.locator(".settings-tabs")).toHaveCount(0);
  await capture("issues-400");
  await chooseInNavigation(page, '#app-tools [data-surface="settings"]');
  await expect(settings).toBeVisible();
  await expect(settings.locator(".issue-bridge-root")).toHaveCount(0);
  await settings.locator('[data-settings-tab="issues"]').click();
  await expect(bug).toBeChecked();
  await expect(draft).toBeChecked();
  const autonomous = controls.getByRole("checkbox", { name: "Autonomous", exact: true });
  await autonomous.scrollIntoViewIfNeeded();
  await expect(autonomous).toBeInViewport({ ratio: 1 });
  const settingsWidth = await settings.locator(".settings-body").evaluate(element => ({
    visible: element.clientWidth, content: element.scrollWidth,
  }));
  expect(settingsWidth.content, "400px settings controls fit without horizontal scrolling").toBeLessThanOrEqual(settingsWidth.visible + 1);
  await capture("settings-400");
  await chooseInNavigation(page, '.op-rail [data-surface="issues"]');
  await root.locator('[data-action="close-issue-preview"]').click();
  await expect(root).toHaveAttribute("data-preview-hidden", "true");
  await expect(root.locator(".knowledge-detail-pane")).toBeHidden();
});
test("Issue #4777 a candidate saves Fast mode as the speed its own tool launches with", async ({ page }, info) => {
  test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
  await page.locator('.issue-bridge-root [data-action="monitor-settings"]').click();
  const candidates = page.locator('.workspace-window[data-preset="settings"] [data-settings-candidates]');
  // The fixture answers the opening reads first; replace them only afterwards.
  await expect(candidates.getByLabel("Agent Aster", { exact: true })).toBeVisible();
  const reply = (profile: object, request_id?: number) => page.evaluate(({ profile, request_id }) => {
    const agent = (id: string, name: string) => ({ id, name, is_custom: false, default_model: "", models: [],
      session_modes: ["Normal"], supports_fast_mode: true, supports_skip_permissions: true });
    (window as any).__queueEvent({ kind: "issue_monitor_profiles", request_id, project_root: "/fixture", profiles: [profile],
      choices: { agents: [agent("codex", "Codex"), agent("claude", "Claude Code")], docker_services: [], default_docker_service: null } });
  }, { profile, request_id });
  const saves = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "issue_monitor_profiles_set"));
  await page.evaluate(() => {
    const member = (agent_member_id: string, name: string, agent_id: string) =>
      ({ agent_member_id, name, agent_id, provider: agent_id, assignment: null });
    (window as any).__queueEvent({ kind: "agent_roster", roster: { project_key: (window as any).__queueWorkspace.tabs[0].project_key,
      revision: 2, capacity: 2, past_contributors: [], by_session: {},
      members: [member("queue-member", "Aster", "codex"), member("claude-member", "Cedar", "claude")] } });
  });
  const codex = { agent_member_id: "queue-member", agent_id: "codex", model: "gpt-6-sol", prefer_for: [], fast_mode: false, codex_speed: "off" };
  await reply(codex);
  const fast = candidates.locator('[data-profile-field="fast_mode"]');
  await expect(fast).toBeEnabled();
  await expect(fast).not.toBeChecked();
  await fast.click();
  await expect.poll(async () => (await saves()).length).toBe(1);
  const first = (await saves())[0];
  expect(first.profiles[0]).toMatchObject({ agent_id: "codex", codex_speed: "fast", fast_mode: false });
  await fast.blur();
  await reply({ ...codex, codex_speed: "fast" }, first.request_id);
  await expect(candidates).toHaveAttribute("data-saving", "false");
  await expect(fast).toBeChecked();
  await fast.scrollIntoViewIfNeeded();
  await info.attach("candidate-fast-mode", { body: await page.screenshot({ path: info.outputPath("candidate-fast-mode.png") }), contentType: "image/png" });

  await candidates.locator('[data-profile-field="agent_member_id"]').selectOption("claude-member");
  await expect.poll(async () => (await saves()).length).toBe(2);
  const second = (await saves())[1].profiles[0];
  expect(second).toMatchObject({ agent_member_id: "claude-member", agent_id: "claude" });
  expect(Object.keys(second)).not.toEqual(expect.arrayContaining(["codex_speed"]));
  expect(Object.keys(second)).not.toEqual(expect.arrayContaining(["fast_mode"]));
});

test("Issue #5321 preview keyboard focus opens and returns with Escape", async ({ page }) => {
  const select = row(page, 1).locator(".knowledge-row-select");
  const detail = page.locator(".knowledge-detail-pane");
  // Keep native hover from opening a tooltip that consumes the first Escape.
  await page.mouse.move(1590, 1090);
  await select.focus();
  await select.press("Enter");
  await expect(detail).toBeFocused();
  await detail.press("Escape");
  await expect(detail).not.toBeVisible();
  await expect(select).toBeFocused();
});

test("pending SessionStart diagnosis clears when late readiness arrives", async ({page}) => {
  const diagnosis = "SessionStart readiness pending: hooks.json missing; check hook discovery and works.lock contention";
  await page.evaluate(diagnosis => (window as any).__queueInbox([
    {issue:{number:5},state:"launching",error_message:diagnosis}]), diagnosis);
  await expect(row(page,5)).toContainText(diagnosis);
  await expect(column(page,"active").locator('[data-issue-number="5"]')).toBeVisible();
  const pendingScreenshot = test.info().outputPath("readiness-pending.png");
  await page.screenshot({path:pendingScreenshot});
  await test.info().attach("readiness-pending", {path:pendingScreenshot,contentType:"image/png"});
  await page.evaluate(() => (window as any).__queueInbox([{issue:{number:5},state:"launched"}]));
  await expect(row(page,5)).not.toContainText("SessionStart readiness pending:");
  await expect(column(page,"active").locator('[data-issue-number="5"]')).toBeVisible();
});

test("Issue #5415 failed initial startup requeues once and releases its Active slot", async ({ page }) => {
  // Runtime/Rust tests prove the timeout and exact authority cleanup. This
  // protocol projection proves the resulting Issues recovery is visible.
  const diagnosis = "Issues startup timed out after 180s: initial prompt was not submitted; last output: Could not read Windows sandbox configuration and requirements from the app server.; gwt retries this launch automatically without spending an attempt";
  await confirm(page, [3, 4], { enabled: true, state: "active", active_count: 1 });
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 5 }, state: "launched" }]));
  await expect(column(page, "active").locator('[data-issue-number="5"]')).toBeVisible();
  await expect(page.locator('[data-metric="active"]')).toHaveText("Active 1 · 1 issue · PM 0");
  await page.evaluate(() => (window as any).__queueActivity([]));
  await confirm(page, [5, 3, 4], { state: "active", active_count: 0, last_error: null });
  await page.evaluate(diagnosis => (window as any).__queueInbox([
    { issue: { number: 5 }, state: "queued", error_message: diagnosis },
  ]), diagnosis);
  await expect(page.locator('[data-metric="active"]')).toHaveText("Active 0 · 0 issues · PM 0");
  await expect(column(page, "queued").locator('[data-issue-number="5"]')).toBeVisible();
  await expect(column(page, "active").locator('[data-issue-number="5"]')).toHaveCount(0);
  await expect(row(page, 5)).toHaveCount(1);
  await page.evaluate(message => (window as any).__queueEvent({
    kind: "issue_monitor_toast", level: "error", issue_number: 5, message,
  }), diagnosis);
  await page.locator("#op-notifications-button").click();
  await expect(page.locator("#notification-center")).toContainText(diagnosis);
});

test("Issue #5287 inbox-first restart, GUI error, load failure and renderer recovery", async ({ page }) => {
  const assertInbox = async () => {
    await expect(column(page, "backlog").locator(".knowledge-row")).toHaveCount(2);
    await expect(column(page, "queued").locator(".knowledge-row")).toHaveCount(2);
    await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(1);
    await expect(row(page, 5)).toContainText("Running issue");
  };
  await assertInbox();
  await page.reload();
  await assertInbox();
  await page.evaluate(() => (window as any).__queueLoadError());
  const loadBadge = page.getByRole("button", { name: "Issue load failed · Details", exact: true }).first();
  const loadNotice = page.locator('[data-error-key="issue-window:tab-queue::issue-1:load"]');
  await expect(loadBadge).toBeVisible();
  await expect(page.locator(".knowledge-list")).not.toContainText("Issue cache read failed");
  // A headed browser retains its physical pointer across reload. Keep this
  // notification journey clear of an unrelated card-hover explanation.
  await page.mouse.move(1590, 1090);
  await expect(page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]')).not.toBeVisible();
  await loadBadge.click();
  await expect(loadNotice).toBeFocused();
  await expect(loadNotice).toContainText("Issue cache read failed");
  await page.getByRole("button", { name: "Close notifications", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "report_knowledge_error").map((message: any) => message.stage))).toContain("load");
  await page.evaluate(() => (window as any).__queueKnowledgeComplete());
  await expect(loadBadge).toHaveCount(0);
  await expect(loadNotice).toHaveAttribute("data-resolved", "true");
  await expect(row(page, 3)).toContainText("Enriched queued issue");
  // The done issue is not in the open list.
  await expect(page.locator(".knowledge-row")).toHaveCount(5);
  await assertInbox();
  // Settle the projection/Issues refresh after the initial load completes.
  // Its background render must not repair the deliberate one-shot fault while
  // the failure notice is being inspected.
  const priorLoads = await page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "load_knowledge_bridge").length);
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueInbox(fixture.__queueLatestInbox);
  });
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "load_knowledge_bridge").length)).toBeGreaterThan(priorLoads);
  await page.evaluate(() => (window as any).__queueKnowledgeComplete());
  await assertInbox();
  await page.evaluate(() => {
    const original = Element.prototype.insertBefore;
    Element.prototype.insertBefore = function <T extends Node>(child: T, before: Node | null): T {
      if (child instanceof Element && child.classList.contains("knowledge-row")) {
        Element.prototype.insertBefore = original;
        throw new Error("Issue card render failed");
      }
      return original.call(this, child, before) as T;
    };
    (window as any).__queueTitle(1, "Changed entry exercises keyed insertion");
  });
  const renderBadge = page.getByRole("button", { name: "Issue rendering failed · Details", exact: true });
  const renderNotice = page.locator('[data-error-key="issue-window:tab-queue::issue-1:render"]');
  await expect(renderBadge).toBeVisible();
  await expect(page.locator(".knowledge-list")).not.toContainText("Issue card render failed");
  await page.mouse.move(1590, 1090);
  await expect(page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]')).not.toBeVisible();
  await renderBadge.click();
  await expect(renderNotice).toBeFocused();
  await expect(renderNotice).toContainText("Issue card render failed");
  await page.getByRole("button", { name: "Close notifications", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "report_knowledge_error").map((message: any) => message.stage))).toContain("render");
  await confirm(page, [3, 4]);
  await expect(renderBadge).toHaveCount(0);
  await expect(renderNotice).toHaveAttribute("data-resolved", "true");
  await assertInbox();
});

test("Issue #4862 a live delivered slice stays Active while its window binding is recovered", async ({ page }) => {
  await page.evaluate(() => (window as any).__queueInbox([{
    issue: {number: 5, title: "Running issue"}, state: "launched",
    completion_reason: "delivered_by_pr_5019", launched_window_id: null,
  }]));
  await expect(column(page, "active").locator('[data-issue-number="5"]')).toBeVisible();
  await expect(column(page, "backlog").locator('[data-issue-number="5"]')).toHaveCount(0);
  await expect(column(page, "queued").locator('[data-issue-number="5"]')).toHaveCount(0);
});

test("Issue #5491 judgment holds stay outside Active and counts follow live launches", async ({ page }) => {
  const reason = "Choose the publication scope before work can continue";
  await page.evaluate(reason => {
    const fixture = window as any;
    fixture.__queueActivity([]);
    fixture.__queueSetEntries([42, 43].map(number => ({ number, title: `Decision issue ${number}`, state: "open",
      labels: [], related_work_refs: [{ id: `work-${number}` }] })));
    fixture.__queueEvent({ kind: "active_work_projection", projection: { id: "stale-work", agents: [], works: [],
      unassigned_agents: [], journal_entries: [], active_works: [42, 43].map(number => ({
        id: `work-${number}`, active_agents: 1, agents: [], works: [],
      })) } });
    fixture.__queueConfirm([42], { enabled: true, state: "idle", active_count: 0, max_active_agents: 2 });
    fixture.__queueInbox([
      { issue: { number: 42 }, state: "needs_human", error_message: reason },
      { issue: { number: 43 }, state: "blocked_by_claim" },
    ]);
  }, reason);
  await expect(column(page, "active").locator("h3")).toHaveText("Running · 0");
  await expect(column(page, "needs").locator("h3")).toHaveText("Needs you · 1");
  await expect(column(page, "stopped").locator("h3")).toHaveText("Stuck · 1");
  await expect(page.locator('[data-metric="active"]')).toHaveText("Active 0 · 0 issues · PM 0");
  await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Idle · 1 queued · 0 of 2 active");
  await expect(row(page, 42).locator(".knowledge-row-badge")).toHaveText("Needs your attention");
  await expect(row(page, 42).locator('[data-key="reason"]')).toHaveText(reason);
  await row(page, 42).locator(".knowledge-row-select").click();
  await expect(page.locator(".knowledge-detail-title")).toHaveText("Decision issue 42");

  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([42, 43, 44].map(number => ({ number, title: `Decision issue ${number}`, state: "open",
      labels: [], related_work_refs: number === 44 ? [] : [{ id: `work-${number}` }] })));
    fixture.__queueActivity([{window_id:"tab-queue::agent-44",session_id:"session-44",runtime_incarnation:1,issue_number:44,is_pm:false}]);
    fixture.__queueStatus({ state: "active", active_count: 1 });
    fixture.__queueInbox([
      { issue: { number: 42 }, state: "needs_human", error_message: "Choose the publication scope before work can continue" },
      { issue: { number: 43 }, state: "blocked_by_claim" },
      { issue: { number: 44 }, state: "launching" },
    ]);
  });
  await expect(column(page, "active").locator("h3")).toHaveText("Running · 1");
  await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(1);
  await expect(column(page, "active").locator('[data-issue-number="44"]')).toBeVisible();
  await expect(column(page, "needs").locator("h3")).toHaveText("Needs you · 1");
  await expect(column(page, "stopped").locator("h3")).toHaveText("Stuck · 1");
  await expect(page.locator('[data-metric="active"]')).toHaveText("Active 1 · 1 issue · PM 0");
  await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Running · 1 queued · 1 of 2 active");
});

test("Issue #6141 closed issues follow live sessions and explain cleanup, counts and errors", async ({ page }) => {
  const activeMetric = page.locator('[data-metric="active"]');
  const popup = page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]');
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([{ number: 5, title: "Closed issue awaiting session cleanup", state: "closed", labels: [] }]);
    fixture.__queueConfirm([], { enabled: true, state: "active", active_count: 7, max_active_agents: 8 });
    fixture.__queueInbox([{ issue: { number: 5, state: "closed" }, state: "launched" }]);
  });
  for (const [status, label] of [["running", "Running"], ["idle", "Idle"], ["waiting", "Needs input"], ["starting", "Starting"]]) {
    await page.evaluate(status => {
      const fixture = window as any;
      fixture.__queueAgentState(status);
    }, status);
    await expect(column(page, "active").locator('[data-issue-number="5"]')).toBeVisible();
    await expect(column(page, "active").locator("h3")).toHaveText("Running · 1");
    await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(1);
    await expect(column(page, "done").locator('[data-issue-number="5"]')).toHaveCount(0);
    await expect(row(page, 5).locator(".knowledge-row-badge")).toHaveText(label);
    await expect(row(page, 5).locator('[data-key="closed"]')).toHaveText("Closed");
    await expect(row(page, 5)).toContainText("Session cleanup pending");
    await expect(activeMetric).toHaveText("Active 1 · 1 issue · PM 0");
  }
  await activeMetric.hover();
  await expect(popup).toBeVisible();
  await expect(popup).toContainText(/capacity.*7\/8/i);
  await page.keyboard.press("Escape");

  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueAgentState("stopped");
    fixture.__queueInbox([{ issue: { number: 5, state: "closed" }, state: "released" }]);
  });
  await page.locator('[data-issue-list-filter="done"]').click();
  await expect(column(page, "done").locator('[data-issue-number="5"]')).toBeVisible();
  await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(0);
  await expect(column(page, "active").locator("h3")).toHaveText("Running · 0");
  await expect(activeMetric).toHaveText("Active 0 · 0 issues · PM 0");
  await expect(row(page, 5)).not.toContainText("Session cleanup pending");

  const cause = "Agent process exited with code 17 during session cleanup";
  await page.evaluate(cause => {
    const fixture = window as any;
    fixture.__queueAgentState("error");
    fixture.__queueInbox([{ issue: { number: 5, state: "closed" }, state: "agent_failed", error_message: cause }]);
  }, cause);
  await expect(column(page, "done").locator('[data-issue-number="5"]')).toBeVisible();
  const badge = row(page, 5).locator(".knowledge-row-badge");
  await expect(badge).toHaveText("Agent failed");
  await badge.hover();
  await expect(popup).toBeVisible();
  await expect(popup).toContainText(cause);
  await page.mouse.move(1590, 1090);
  await page.keyboard.press("Tab");
  await row(page, 5).locator(".knowledge-row-select").focus();
  await expect(popup).toContainText(cause);
  await page.keyboard.press("Escape");
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 5, state: "closed" }, state: "agent_failed" }]));
  await badge.hover();
  await expect(popup).toBeVisible();
  await expect(popup).not.toContainText(cause);
  await expect(popup).toContainText(/no.*(?:cause|detail|reason)|not.*reported/i);

  // Issue #7507: a delivered slice can release its execution while the parent
  // SPEC remains open. The operator stop must not ask for a human decision.
  await page.keyboard.press("Escape");
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueAgentState("stopped");
    fixture.__queueSetEntries([{ number: 5, title: "Open SPEC with a delivered slice", state: "open", labels: [] }]);
    fixture.__queueInbox([{ issue: { number: 5, state: "open" }, state: "released" }]);
  });
  await expect(column(page, "done").locator('[data-issue-number="5"]')).toBeVisible();
  await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(0);
  await expect(activeMetric).toHaveText("Active 0 · 0 issues · PM 0");
  await expect(row(page, 5).locator(".knowledge-row-badge")).toHaveText("Released");
  await expect(row(page, 5).locator('[data-key="closed"]')).toHaveCount(0);
  await expect(row(page, 5)).not.toContainText(/Needs (?:human|your attention)|Session cleanup pending/);
  await row(page, 5).locator(".knowledge-row-badge").hover();
  await expect(popup).toContainText("confirmed delivery");
  await expect(popup).toContainText("GitHub issue may remain open");
});

test("Issue #4862 failed launches with no window show their reason outside Active", async ({ page }) => {
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([42, 43].map(number => ({ number, title: `Failed issue ${number}`, state: "open",
      labels: [], related_work_refs: [{ id: `work-${number}` }] })));
    fixture.__queueEvent({ kind: "active_work_projection", projection: { id: "stale-projection",
      agents: [], works: [], unassigned_agents: [], journal_entries: [], active_works: [42, 43].map(number => ({
        id: `work-${number}`, title: `Stale active Work ${number}`, active_agents: 1, agents: [], works: [],
      })) } });
  });
  await expect(column(page, "active").locator(".knowledge-row")).toHaveCount(0);
  await page.evaluate(() => (window as any).__queueInbox([42, 43].map((number, index) => ({ issue: { number },
    state: index ? "agent_failed" : "launch_failed", launched_window_id: null,
    error_message: `Issue ${number}: successor has invalid lineage` }))));
  for (const [number, badge] of [[42, "Launch failed"], [43, "Agent failed"]] as const) {
    const failed = column(page, "error").locator(`[data-issue-number="${number}"]`);
    await expect(failed).toBeVisible();
    await expect(failed.locator(".knowledge-row-badge")).toHaveText(badge);
    await expect(failed.locator('[data-key="reason"]')).toHaveText(`Issue ${number}: successor has invalid lineage`);
    await expect(failed.locator('[data-key="recovery"]')).toHaveText("The branch belongs to older work. Close that work under Related Work, then return the issue to the queue.");
    await expect(failed.locator('[data-action="requeue-issue"]')).toBeVisible();
    await expect(column(page, "active").locator(`[data-issue-number="${number}"]`)).toHaveCount(0);
  }
  await page.evaluate(() => (window as any).__queueInbox([
    { issue: { number: 42 }, state: "agent_failed", error_message: "cannot launch successor of Work work-42: owner or execution container mismatch" },
    { issue: { number: 43 }, state: "needs_human", error_message: "autonomous launch attempts exhausted (3/3) with an unchanging failure: Launch timed out: no window was created within 120s" },
  ]));
  await expect(row(page, 42).locator('[data-key="recovery"]')).toHaveText("Another piece of work owns this branch. Check Related Work before starting again.");
  await expect(row(page, 43).locator('[data-key="recovery"]')).toHaveText("No agent window opened in time. Return the issue to the queue to try again.");
  await expect(row(page, 43).locator('[data-key="reason"]')).toContainText("autonomous launch attempts exhausted (3/3)");
  await expect(column(page, "needs").locator('[data-issue-number="43"]')).toBeVisible();
  await expect(column(page, "active").locator('[data-issue-number="43"]')).toHaveCount(0);
  // Issue #6689: a recovered timeout is queued even while its backoff reason
  // remains observable; the previous Agent failed badge must disappear.
  await confirm(page, [43]);
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 43 }, state: "queued",
    error_message: "Launch timed out: no window was created within 120s" }]));
  await expect(column(page, "queued").locator('[data-issue-number="43"]')).toBeVisible();
  await expect(row(page, 43).locator(".knowledge-row-badge")).toHaveText("Queued");
  await expect(row(page, 43)).not.toContainText("Agent failed");
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 43 }, state: "needs_human",
    error_message: "autonomous launch attempts exhausted (3/3) with an unchanging failure: successor work-43-next is duplicated; use workspace.close" }]));
  await expect(column(page, "needs").locator('[data-issue-number="43"]')).toBeVisible();
  await expect(row(page, 43).locator('[data-key="recovery"]')).toHaveText("Fix the cause, then return the issue to the queue.");
  await expect(page.locator('[data-queue-column]')).toHaveCount(7);
});

test("Issue #4862 PM stop stays Held outside the queue while a stale pane lingers", async ({ page }) => {
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([{ number: 5, title: "PM stopped issue", state: "open", labels: [],
      monitor_state: "launched", related_work_refs: [{ id: "work-5" }] }]);
    fixture.__queueEvent({ kind: "active_work_projection", projection: { id: "stale-projection", agents: [], works: [],
      unassigned_agents: [], journal_entries: [], active_works: [{ id: "work-5", active_agents: 1, agents: [], works: [] }] } });
  });
  await confirm(page, []);
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 5 }, state: "launch_failed", error_message: "old failed attempt" }]));
  await expect(column(page, "active").locator('[data-issue-number="5"]')).toBeVisible();
  await expect(row(page, 5).locator(".knowledge-row-badge")).toHaveText("Running");
  await page.evaluate(() => {
    (window as any).__queueActivity([]);
    (window as any).__queueInbox([{ issue: { number: 5 }, state: "needs_human", error_message: "stopped: PM paused for investigation" }]);
  });
  const held = column(page, "stopped").locator('[data-issue-number="5"]');
  await expect(held).toBeVisible();
  await expect(held.locator(".knowledge-row-badge")).toHaveText("Held");
  await expect(held.locator(".knowledge-row-badge")).toHaveAttribute("data-tone", "idle");
  await expect(held.locator('[data-key="reason"]')).toHaveText("PM paused for investigation");
  await expect(held.locator('[data-key="recovery"]')).toHaveCount(0);
  await expect(column(page, "active").locator('[data-issue-number="5"]')).toHaveCount(0);
  await expect(column(page, "queued").locator('[data-issue-number="5"]')).toHaveCount(0);
});

test("AC-M1/M2: approved status, action, filter rows and card anatomy", async ({ page }, info) => {
  await page.evaluate(() => {
    (window as any).__queueStatus({active_count:1,max_active_agents:3,max_active_agents_override:3,
      unqueued_open_count:7,last_scan_at:"2026-10-25T00:00:00Z"});
    (window as any).__queueSetEntries([
      ...Array.from({length:7},(_,index)=>({number:index+100,title:`Backlog issue ${index+1}`,state:"open",labels:["bug"]})),
      {number:3,title:"Operator queued issue",state:"open",labels:["design"]},
      {number:4,title:"Auto-refilled issue",state:"open",labels:["bug"]},
      {number:5,title:"Running issue",state:"open",labels:[]},
      {number:6,title:"Completed issue",state:"closed",labels:[]},
    ]);
  });
  const root=page.locator(".issue-bridge-root");
  const status=root.getByRole("group",{name:"Issues status",exact:true});
  const controls=root.getByRole("group",{name:"Issues controls",exact:true});
  const filter=root.locator(".workspace-toolbar");
  await expect(status.locator("button,input,select")).toHaveCount(0);
  await expect(status.locator(".issue-monitor-stat-label")).toHaveText([
    "Issues","Agent slots","Queued","Not in the queue","Verification slots","Last scan"]);
  await expect(status.locator('[data-metric="capacity"]')).toHaveText("1 of 3");
  await expect(status.locator('[data-metric="backlog"]')).toHaveText("7");
  await expect(status.locator('[data-metric="last-scan"]')).toHaveText("00:00:00 UTC");
  await expect(status.locator('[data-metric="verification"]')).toHaveText("Unavailable");
  const boxes=await Promise.all([status,controls,filter].map(node=>node.boundingBox()));
  expect(boxes[0]!.y+boxes[0]!.height).toBeLessThanOrEqual(boxes[1]!.y);
  expect(boxes[1]!.y+boxes[1]!.height).toBeLessThanOrEqual(boxes[2]!.y);
  expect(await root.evaluate(node=>[...node.children].slice(0,2).map(child=>child.className)))
    .toEqual(["knowledge-monitor-bar","workspace-toolbar kanban-toolbar is-stacked"]);
  await expect(controls.getByRole("spinbutton",{name:"Agent limit"})).toHaveCount(0);
  await expect(controls.locator('[data-role="agent-consumption"]')).toContainText("This project");
  await expect(column(page,"backlog").locator(".knowledge-row")).toHaveCount(5);
  await expect(column(page,"backlog").locator(".issue-queue-rule")).toHaveText("Will not launch until added to the queue");
  await expect(column(page,"queued").locator(".issue-queue-rule")).toHaveText("The project is stopped. Start it, and the queue goes on from the top.");
  for(const [number,source,label] of [[3,"manual","You"],[4,"auto","Auto"]] as const) {
    await expect(row(page,number)).toHaveAttribute("data-queue-source",source);
    await expect(row(page,number).locator(".issue-card-provenance")).toHaveText(label);
    expect(await row(page,number).locator(".knowledge-row-number").evaluate(node=>node.nextElementSibling?.className)).toBe("knowledge-row-title");
  }
  await expect(row(page,3).locator(".issue-card-label")).toHaveText("design");
  await expect(row(page,5).locator(".issue-card-updated + .issue-agent-status")).toHaveCount(1);
  const theme=info.project.name.includes("light")?"light":"dark";
  await page.setViewportSize({width:1600,height:1400});
  await page.locator('.knowledge-search').focus();
  await page.keyboard.press("Escape");
  await expect(page.locator('.issue-control-explanation:visible')).toHaveCount(0);
  const screenshot=process.env.GWT_ISSUE_4499_SCREENSHOTS
    ?join(process.env.GWT_ISSUE_4499_SCREENSHOTS,`issue-4499-mock-alignment-${theme}.png`)
    :info.outputPath(`mock-alignment-${theme}.png`);
  await page.mouse.move(1590,1090);
  await page.screenshot({path:screenshot});
  await info.attach("approved structure: status → controls → filters",{path:screenshot,contentType:"image/png"});
  await column(page,"backlog").getByRole("button",{name:"2 more · Show all",exact:true}).click();
  await expect(column(page,"backlog").locator(".knowledge-row")).toHaveCount(7);
  await expect(row(page,106)).toBeAttached();
  await expect(row(page,105).locator('.knowledge-row-select')).toBeFocused();
});

test("the list headings preserve labelled controls, provenance, empty guidance and narrow scrolling", async ({ page }) => {
  await expect(page.locator("[data-queue-column]")).toHaveCount(7);
  await expect(column(page,"backlog")).toContainText("First backlog issue");
  await expect(row(page,1)).toContainText("Skipped");
  await expect(row(page,1)).toContainText("not selected in this terminal queue");
  await expect(row(page,1)).toBeVisible();
  await page.screenshot({path:test.info().outputPath("queue-observations.png")});
  await expect(column(page,"queued")).toContainText("operator");
  await expect(column(page,"queued")).toContainText("auto-refill");
  await expect(column(page,"active")).toContainText("Running issue");
  await page.locator('[data-issue-list-filter="done"]').click();
  await expect(column(page,"done")).toContainText("Completed issue");
  await page.locator('[data-issue-list-filter="open"]').click();
  await expect(page.locator('[data-issue-filter], [data-issue-lane-filter]')).toHaveCount(0);
  await expect(page.getByRole("button", {name:"List",exact:true})).toBeVisible();
  await expect(page.getByRole("button", {name:"Split",exact:true})).toBeVisible();
  const searchBox=await page.locator(".knowledge-search").boundingBox();
  const modeBox=await page.locator(".knowledge-view-mode").boundingBox();
  expect(Math.abs(searchBox!.y-modeBox!.y), "search and view mode share one filter row").toBeLessThan(2);
  await expect(page.locator('[data-action="monitor-settings"]')).toHaveAttribute("aria-label", "Issues settings");
  const controls = page.getByRole("group", {name:"Issues controls",exact:true});
  await expect(controls.locator('[data-action="monitor-settings"]')).toHaveText("⚙ Issues settings");
  await expect(controls.getByRole("switch", {name:"Auto-refill",exact:true})).toBeVisible();
  const refillBox = await controls.locator('[data-action="monitor-auto-refill"]').boundingBox();
  const autonomousBox = await controls.locator('[data-action="monitor-autonomous"]').boundingBox();
  expect(Math.abs(refillBox!.y-autonomousBox!.y), "refill and autonomous share the same controls row").toBeLessThan(2);
  for (const button of await controls.getByRole("button").all()) {
    expect(await button.innerText(), "every Issues action has visible words").toMatch(/[A-Za-z]/);
  }
  await expect(page.locator('[data-action="refresh-knowledge"]')).toHaveText("↻ Refresh");
  await expect(page.getByRole("group",{name:"Issues status",exact:true})).toBeVisible();
  await expect(page.getByRole("group",{name:"Issues controls",exact:true})).toBeVisible();
  const pane=page.locator(".issue-bridge-root .knowledge-list-pane");
  await expect(page.locator(".issue-bridge-root")).toHaveAttribute("data-preview-hidden","true");
  const fullWidth=(await pane.boundingBox())!.width;
  await row(page,3).locator(".knowledge-row-select").click();
  const visibleWidth=(await pane.boundingBox())!.width;
  expect(fullWidth).toBeGreaterThan(visibleWidth+100);
  await page.locator('.knowledge-detail-pane [data-action="close-issue-preview"]').click();
  await expect(page.locator(".issue-bridge-root")).toHaveAttribute("data-preview-hidden","true");
  const hiddenWidth=(await pane.boundingBox())!.width;
  expect(hiddenWidth).toBeGreaterThan(visibleWidth+100);
  expect(Math.abs(hiddenWidth-(await page.locator(".issue-list-shell").boundingBox())!.width), "hidden preview gives the board full width").toBeLessThan(2);
  await expect(page.locator(".knowledge-detail-pane")).not.toBeVisible();
  await page.setViewportSize({ width: 900, height: 1000 });
  expect(await pane.evaluate(element=>element.scrollWidth<=element.clientWidth), "the list never scrolls sideways").toBe(true);
  await confirm(page,[]);
  await expect(column(page,"queued").locator(".knowledge-row")).toHaveCount(0);
  await column(page,"queued").scrollIntoViewIfNeeded();
  await expect(column(page,"queued")).toContainText("Nothing will launch until an issue is queued.");
});

test("T-7a: current labels explain themselves with keyboard focus and hover", async ({ page }) => {
  const popup = page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]');
  const controlMessages = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) =>
    message.kind.startsWith("set_issue_monitor_") || message.kind.startsWith("issue_monitor_queue_")
      || message.kind === "update_viewport"));
  const before = await controlMessages();
  const queueMetric = page.locator('[data-metric="queue"]');
  await queueMetric.focus();
  await page.keyboard.press("Tab");
  const verification = page.locator('[data-metric="verification"]');
  await expect(verification).toBeFocused();
  await expect(popup).toBeVisible();
  await expect(popup).toHaveText("Host verification capacity is unavailable.");
  await expect(verification).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await page.keyboard.press("Tab");
  const refill = page.getByRole("switch", { name: "Auto-refill", exact: true });
  await expect(refill).toBeFocused();
  await expect(popup).toBeVisible();
  await expect(popup).toContainText("Automatically add eligible issues to the queue");
  await expect(refill).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await page.keyboard.press("Tab");
  const autonomous = page.getByRole("switch", { name: "Autonomous mode" });
  await expect(autonomous).toBeFocused();
  await expect(popup).toBeVisible();
  await expect(popup).toHaveText("Allow eligible issues to run without waiting for human approval.");
  await expect(autonomous).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await autonomous.hover();
  // Capture can refresh native hover, so finish the keyboard checks first.
  await page.screenshot({ path: test.info().outputPath("issue-control-explanation.png") });
  await page.keyboard.press("Escape");
  await expect(popup).not.toBeVisible();
  await page.mouse.move(1590, 1090);
  await expect(popup).not.toBeVisible();
  await expect(autonomous).toBeFocused();

  for (const phase of ["backlog", "queued", "active"]) {
    const heading = column(page, phase).locator(".issue-queue-heading");
    await heading.focus();
    await expect(heading).toBeFocused();
    await expect(popup).toBeVisible();
    await expect(popup).toHaveText(await heading.getAttribute("aria-description") as string);
  }
  const queued = column(page, "queued").locator(".issue-queue-heading");
  await queued.focus();
  const backlog = column(page, "backlog").locator(".issue-queue-heading");
  await backlog.hover();
  await expect(popup).toHaveText(await backlog.getAttribute("aria-description") as string);
  const hoverPopup = await popup.boundingBox();
  await page.mouse.move(hoverPopup!.x + 20, hoverPopup!.y + 10);
  await expect(popup).toHaveText(await backlog.getAttribute("aria-description") as string);
  await confirm(page, [3, 4, 1]);
  await expect(column(page, "queued").locator(".issue-queue-heading")).toHaveText("Waiting to start · 3");
  await expect(column(page, "queued").locator(".issue-queue-heading")).toBeFocused();
  await expect(popup).toHaveText(await backlog.getAttribute("aria-description") as string);
  await page.mouse.move(1590, 1090);
  await expect(popup).toBeVisible();
  await page.keyboard.press("Escape");
  await confirm(page, [3, 4, 1, 2]);
  await expect(column(page, "queued").locator(".issue-queue-heading")).toHaveText("Waiting to start · 4");
  await expect(column(page, "queued").locator(".issue-queue-heading")).toBeFocused();
  await expect(popup).not.toBeVisible();
  await expect(popup).toContainText("launch order");
  await page.locator(".knowledge-search").focus();
  await page.mouse.move(1590, 1090);
  await queued.hover();
  await expect(popup).toBeVisible();
  await expect(popup).toContainText("launch order");
  const box = await popup.boundingBox();
  expect(box).not.toBeNull();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.y).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(1600);
  expect(box!.y + box!.height).toBeLessThanOrEqual(1100);
  await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
  await expect(popup).toBeVisible();
  await confirm(page, [3, 4]);
  await expect(queued).toHaveText("Waiting to start · 2");
  await expect(popup).toBeVisible();
  await expect(queued).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await page.mouse.move(1590, 1090);
  await expect(popup).not.toBeVisible();
  await page.locator("#op-notifications-button").focus();
  await queued.hover();
  await expect(popup).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(popup).not.toBeVisible();
  // Leave the hover target before checking keyboard-only focus explanations.
  await page.mouse.move(1590, 1090);
  for (const selector of [
    '.knowledge-monitor-pill', '[data-metric="active"]', '[data-metric="queue"]',
    '[data-action="monitor-settings"]',
    '[data-action="monitor-autonomous"]',
  ]) {
    const target = page.locator(selector);
    await target.focus();
    await expect(target).toBeFocused();
    await expect(popup).toBeVisible();
    await expect(popup).toHaveText(await target.getAttribute("aria-description") as string);
  }
  const select = row(page, 4).locator(".knowledge-row-select");
  await expect(page.locator('.knowledge-monitor-pill')).toHaveCSS("cursor", "default");
  await select.focus();
  await expect(popup).toContainText("Auto-refill added this issue");
  expect(await controlMessages()).toEqual(before);
  await page.keyboard.press("Enter");
  // Wait for the fixture's authoritative detail, not the immediate local
  // selection preview, before testing dismissal across a later refresh.
  await expect(page.locator(".knowledge-detail-pane").getByText("Description for #4", {exact:true})).toBeVisible();
  const source = page.locator(".issue-detail-provenance");
  await source.focus();
  await expect(source).toBeFocused();
  await expect(popup).toBeVisible();
  await expect(source).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await expect(popup).toContainText("Auto-refill added this issue");
  await page.keyboard.press("Escape");
  await expect(popup).not.toBeVisible();
  await page.evaluate(() => (window as any).__queueRefreshDetail());
  await expect(page.locator(".issue-detail-title")).toHaveText("Refreshed issue");
  await expect(page.locator(".issue-detail-title")).toBeVisible();
  await expect(source).toBeFocused();
  await expect(popup).not.toBeVisible();
  await expect(popup).toContainText("Auto-refill added this issue");
  await page.locator(".knowledge-search").focus();
  await row(page, 4).locator(".knowledge-row-badge").hover();
  await expect(popup).toBeVisible();
  const cardBox = await row(page, 4).boundingBox();
  const cardPopup = await popup.boundingBox();
  await page.mouse.move(cardBox!.x + 20, cardBox!.y + cardBox!.height - 1);
  await expect(popup).toBeVisible();
  await page.mouse.move(cardPopup!.x + 20, cardPopup!.y + 10);
  await expect(popup).toBeVisible();
  // Whatever lies under the popup would explain itself once the popup moves.
  await page.mouse.move(1590, 1090);
  await source.focus();
  await expect(popup).toContainText("Auto-refill added this issue");
  await expect(popup).toBeVisible();
  await row(page, 5).locator(".knowledge-row-select").focus();
  await expect(popup).toHaveText("The agent is working on this issue.");
  await row(page, 5).locator(".knowledge-row-select").click();
  await page.getByRole("button", { name: "Output", exact: true }).click();
  for (const selector of [".issue-preview .knowledge-monitor-chip", ".issue-split-pair .knowledge-row-badge"]) {
    if (selector.startsWith(".issue-split")) await page.getByRole("button", { name: "Split", exact: true }).click();
    const badge = page.locator(selector);
    await badge.focus();
    await expect(badge).toBeFocused();
    await expect(popup).toHaveText("The agent is working on this issue.");
    await badge.hover();
    await expect(popup).toBeVisible();
    await page.keyboard.press("Escape");
    await page.mouse.move(1590, 1090);
    await expect(popup).not.toBeVisible();
  }
});


test("T-7b.2a: tier minimums and failures explain reported facts and clear on omission", async ({page}) => {
  await confirm(page, [3, 4], { tier_facts: [
    { issue_number: 3, recorded_launch_tier: 0, history_floor: 1, minimum_tier_override: 0,
      agent_failures: 2, next_minimum_tier: 1 },
    { issue_number: 4, history_floor: 0, minimum_tier_override: 2, agent_failures: 3, next_minimum_tier: 2 },
  ] });
  const chips = row(page, 3).locator('[data-kind="tier"]');
  await expect(chips).toHaveText(["Min tier 0", "2 agent failures"]);
  await expect(row(page, 4).locator('[data-kind="tier"]')).toHaveCount(0);
  const select = row(page, 3).locator(".knowledge-row-select");
  const popup = page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]');
  await page.mouse.move(1590, 1090);
  await select.focus();
  await expect(popup).toContainText("zero-based");
  await expect(popup).toContainText("not a profile lock");
  await expect(popup).toContainText("availability can select a higher tier");
  await expect(select).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await expect(select.locator('[tabindex="0"]')).toHaveCount(0);
  await chips.last().hover();
  await expect(popup).toContainText("2 classified agent failures");
  await expect(popup).toContainText("Failures do not increase reasoning effort");
  await expect(popup).toContainText("Infrastructure and unknown failures are excluded");
  await page.screenshot({path: test.info().outputPath("issue-tier-chips.png")});
  const before = await page.evaluate(() => (window as any).__queueMessages.length);
  await page.keyboard.press("Escape");
  await expect(popup).not.toBeVisible();
  await page.evaluate(() => (window as any).__queueOmitTierFacts());
  await expect(row(page, 3).locator('[data-kind="tier"]')).toHaveCount(0);
  // Refresh restores row focus; move away so returning actually opens its new explanation.
  await page.locator(".knowledge-search").focus();
  await select.focus();
  await expect(popup).toBeVisible();
  await expect(popup).not.toContainText("zero-based");
  const controls = await page.evaluate(before => (window as any).__queueMessages.slice(before).filter((message: any) =>
    /^(set_|issue_monitor_queue_|update_viewport|input$)/.test(message.kind)), before);
  expect(controls, "reading and dismissing facts sends no controls").toEqual([]);
});

test("Issues list bursts render once while controls remain synchronous", async ({ page }) => {
  // The board can mount before its independently delivered live census.
  // Freeze rendering only after that initial authoritative snapshot is applied.
  await expect(page.locator('.issue-bridge-root [data-metric="active"]')).toHaveText("Active 1 · 1 issue · PM 0");
  const result = await page.evaluate(() => {
    const board = document.querySelector(".issue-queue-board")!;
    const originalRaf = window.requestAnimationFrame;
    const originalCancel = window.cancelAnimationFrame;
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0;
    window.requestAnimationFrame = run => { frames.set(++next, run); return next; };
    window.cancelAnimationFrame = id => { frames.delete(id); };
    let rowAddCount = 0;
    const recordRowAdds = (records: MutationRecord[]) => {
      for (const record of records) for (const node of record.addedNodes) {
        if (node instanceof Element && node.matches('.knowledge-row[data-issue-number="3"]')) rowAddCount++;
      }
    };
    const observer = new MutationObserver(recordRowAdds);
    observer.observe(board, { childList: true, subtree: true });
    const rowAdds = () => { recordRowAdds(observer.takeRecords()); return rowAddCount; };
    const dispose = () => {
      observer.disconnect();
      window.requestAnimationFrame = originalRaf;
      window.cancelAnimationFrame = originalCancel;
    };
    const inject = (detail: unknown) => window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail }));
    try {
      const initialRow = board.querySelector('[data-issue-number="3"]');
      for (let index = 0; index < 50; index++) {
        inject({ kind: "issue_monitor_status", status: { queue_len: index, autonomous_mode: true,
          tier_facts: [{ issue_number: 3, recorded_launch_tier: 0, minimum_tier_override: index }],
        } });
        inject({ kind: "issue_monitor_inbox", items: [{ issue: { number: 3 }, state: index % 2 ? "launched" : "queued" }] });
      }
      const before = { rows: rowAdds(), same: initialRow === board.querySelector('[data-issue-number="3"]'),
        queue: document.querySelector('[data-metric="queue"]')!.textContent,
        active: document.querySelector('[data-metric="active"]')!.textContent };
      (document.querySelector('[data-action="monitor-autonomous"]') as HTMLElement).click();
      const request = (window as any).__queueMessages.filter((message: any) => message.kind === "set_issue_monitor_autonomous_mode").at(-1);
      (window as any).__monitorBurst = {
        read: () => {
          for (const [id, run] of [...frames]) { frames.delete(id); run(performance.now()); }
          return { rows: rowAdds(), active: !!board.querySelector('[data-queue-column="active"] [data-issue-number="3"]'),
            latest: board.querySelector('[data-issue-number="3"] [data-key="tier-minimum"]')?.textContent };
        },
        dispose,
      };
      return { before, request };
    } catch (error) {
      dispose();
      throw error;
    }
  });
  try {
    expect(result).toEqual({ before: { rows: 0, same: true, queue: "Queue 49", active: "Active 1 · 1 issue · PM 0" },
      request: { kind: "set_issue_monitor_autonomous_mode", enabled: false } });
    // A model frame may already be queued on the original rAF. Wait for the
    // final facts within Playwright's deadline, counting all intervening adds.
    await expect.poll(() => page.evaluate(() => (window as any).__monitorBurst.read()), {
      message: "the burst renders the latest facts exactly once",
    }).toEqual({ rows: 1, active: false, latest: "Min tier 49" });
  } finally {
    await page.evaluate(() => {
      (window as any).__monitorBurst.dispose();
      delete (window as any).__monitorBurst;
    });
  }
  const select = row(page, 3).locator(".knowledge-row-select");
  await select.focus();
  await page.evaluate(() => {
    (window as any).__imframeRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "issue_monitor_inbox", items: [{ issue: { number: 3 }, state: "queued" }],
    } }));
  });
  try {
    await expect(column(page, "queued").locator('[data-issue-number="3"]')).toBeVisible({ timeout: 1000 });
    await expect(select).toBeFocused();
    await select.click();
    await expect(page.locator(".knowledge-detail-pane")).toContainText("Description for #3");
  } finally {
    await page.evaluate(() => {
      window.requestAnimationFrame = (window as any).__imframeRaf;
      delete (window as any).__imframeRaf;
      delete (document as any).visibilityState;
    });
  }
});

test("T-7b.2b.2: Issue catalog bursts render once without delaying local selection", async ({ page }) => {
  await confirm(page, [3, 4], { tier_facts: [{ issue_number: 5,
    confirmed_launch: { tier: 0, window_id: "tab-queue::agent-5", delivery_id: "delivery-5" },
  }] });
  const chip = row(page, 5).locator('[data-key="tier-running"]');
  await expect(chip).toHaveText("Running tier 0");
  const result = await page.evaluate(async () => {
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    const board = document.querySelector(".issue-queue-board")!;
    const originalRaf = window.requestAnimationFrame;
    const originalCancel = window.cancelAnimationFrame;
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0;
    window.requestAnimationFrame = run => { frames.set(++next, run); return next; };
    window.cancelAnimationFrame = id => { frames.delete(id); };
    const observer = new MutationObserver(() => {});
    observer.observe(board, { childList: true, subtree: true });
    const rowAdds = () => observer.takeRecords().reduce((count, record) => count +
      [...record.addedNodes].filter(node => node instanceof Element && node.matches(".knowledge-row")).length, 0);
    const inject = (status: string) => window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "terminal_status", id: "tab-queue::agent-5", status },
    }));
    try {
      const initialRow = board.querySelector('[data-issue-number="5"]');
      for (let index = 0; index < 50; index++) inject(index % 2 ? "idle" : "running");
      const before = { rows: rowAdds(), same: initialRow === board.querySelector('[data-issue-number="5"]') };
      for (const run of [...frames.values()]) run(performance.now());
      return { before, rows: rowAdds(), running: !!board.querySelector('[data-key="tier-running"]') };
    } finally {
      observer.disconnect();
      window.requestAnimationFrame = originalRaf;
      window.cancelAnimationFrame = originalCancel;
    }
  });
  expect(result).toEqual({ before: { rows: 0, same: true }, rows: 1, running: false });
  await page.evaluate(() => {
    (window as any).__icframeRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "terminal_status", id: "tab-queue::agent-5", status: "running" },
    }));
  });
  try {
    await expect(chip).toHaveText("Running tier 0", { timeout: 1000 });
    await row(page, 5).locator(".knowledge-row-select").click();
    await expect(page.locator(".knowledge-detail-pane")).toContainText("Description for #5");
  } finally {
    await page.evaluate(() => {
      window.requestAnimationFrame = (window as any).__icframeRaf;
      delete (window as any).__icframeRaf;
      delete (document as any).visibilityState;
    });
  }
  await chip.hover();
  await expect(page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]')).toContainText("Acknowledged launch tier");
});

test("T-7b.2b.2: Running tier uses exact live window and clears stale explanations", async ({page}) => {
  const facts = [{ issue_number: 5, recorded_launch_tier: 2,
    confirmed_launch: { tier: 0, window_id: "tab-queue::agent-5", delivery_id: "delivery-5" } }];
  await confirm(page, [3, 4], { tier_facts: facts });
  const chip = row(page, 5).locator('[data-key="tier-running"]');
  const select = row(page, 5).locator(".knowledge-row-select");
  const popup = page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]');
  await expect(chip).toHaveText("Running tier 0");
  await expect(select.locator('[tabindex="0"]')).toHaveCount(0);
  // Settle the existing preview's initial agent uptime projection before pressing a row.
  await page.evaluate(() => (window as any).__queueFocusResponse());
  await select.hover();
  const pressedRow = await select.elementHandle();
  await page.mouse.down();
  await page.evaluate(() => (window as any).__queueFocusResponse());
  expect(await pressedRow!.evaluate(node => node.isConnected), "focus response preserves the pressed row").toBe(true);
  await page.mouse.up();
  const detail = page.locator(".knowledge-detail-pane");
  await expect(detail.getByText("Description for #5", {exact:true})).toBeVisible();
  await detail.locator('[data-action="close-issue-preview"]').click();
  await page.mouse.move(1590, 1090);
  await select.focus();
  await expect(popup).toContainText("Acknowledged launch tier 0 (zero-based tiers)");
  await expect(select).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await page.screenshot({path: test.info().outputPath("running-tier-reported.png")});
  // Establish the tier anchor after capture: native pointer hit-testing during
  // a screenshot can enter another card before the runtime invalidation.
  await chip.hover();
  await expect(popup).toHaveText("Acknowledged launch tier 0 (zero-based tiers); the matching agent window currently reports running.");
  const before = await page.evaluate(() => (window as any).__queueMessages.length);
  // The persisted window remains running: only the actual runtime event changes.
  await page.evaluate(() => (window as any).__queueAgentState("stopped"));
  await expect(chip).toHaveCount(0);
  // The next chip may move under the resting pointer and explain itself.
  await expect(popup.and(page.locator(":visible")).filter({ hasText: "Acknowledged" })).toHaveCount(0);
  await expect(select).not.toHaveAttribute("aria-description", /Acknowledged/);
  await page.locator(".knowledge-search").focus();
  await select.focus();
  await expect(popup).toBeVisible();
  await expect(popup).not.toContainText("Acknowledged launch tier");
  await page.screenshot({path: test.info().outputPath("running-tier-cleared.png")});
  await page.evaluate(() => (window as any).__queueAgentState("running"));
  await expect(chip, "a status event alone cannot revive an exited Session").toHaveCount(0);
  await page.evaluate(() => (window as any).__queueActivity([{window_id:"tab-queue::agent-5",
    session_id:"agent-5-session",runtime_incarnation:1,issue_number:5,is_pm:false}]));
  await expect(chip).toHaveText("Running tier 0");
  await page.evaluate(() => (window as any).__queueAgentWindow({id:"other-agent"}));
  await expect(chip).toHaveCount(0);
  await page.evaluate(() => (window as any).__queueAgentWindow({id:"tab-queue::agent-5",placement:{kind:"canvas"},linked_issue_number:5}));
  await expect(chip).toHaveText("Running tier 0");
  await page.evaluate(() => (window as any).__queueOmitTierFacts());
  await expect(chip).toHaveCount(0);
  await confirm(page, [3, 4], { tier_facts: facts });
  await expect(chip).toHaveText("Running tier 0");
  await page.evaluate(() => (window as any).__queueStatus({tier_facts:[{issue_number:5,recorded_launch_tier:2}]}));
  await expect(chip).toHaveCount(0);
  await confirm(page, [3, 4], { tier_facts: facts });
  await expect(chip).toHaveText("Running tier 0");
  await page.evaluate(() => (window as any).__queueAgentWindow(null));
  await expect(chip).toHaveCount(0);
  const controls = await page.evaluate(before => (window as any).__queueMessages.slice(before).filter((message: any) =>
    /^(set_|issue_monitor_queue_|input$|stop_window$|close_window$)/.test(message.kind)), before);
  expect(controls, "observing launch facts sends no controls").toEqual([]);
});

// SPEC issue-window-sole-work-surface FR-046..FR-049.
test("the list groups issues by what they wait for and fits every width", async ({ page }, info) => {
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([
      { number: 11, title: "Choose the export format", state: "open", labels: ["design"] },
      { number: 12, title: "Import fails for large files with a title that is long enough to be cut on one line", state: "open", labels: ["bug"] },
      { number: 5, title: "Running issue", state: "open", labels: [] },
      { number: 13, title: "Waits for another terminal", state: "open", labels: [] },
      { number: 3, title: "Queued first", state: "open", labels: [] },
      { number: 4, title: "Queued second", state: "open", labels: [] },
      { number: 1, title: "Not queued yet", state: "open", labels: [] },
      { number: 6, title: "Completed issue", state: "closed", labels: [] },
    ]);
    fixture.__queueInbox([
      { issue: { number: 11, state: "open" }, state: "needs_human", error_message: "Which format should the export use?" },
      { issue: { number: 12, state: "open" }, state: "launch_failed", error_message: "Launch timed out: no window was created within 120s" },
      { issue: { number: 13, state: "open" }, state: "blocked_by_claim" },
    ]);
  });
  await expect(page.locator(".issue-queue-heading:visible")).toHaveText(["Needs you · 1", "Error · 1", "Stuck · 1",
    "Running · 1", "Waiting to start · 2", "Not in the queue · 1"]);
  await expect(page.locator('[data-issue-list-filter="open"]')).toHaveText("Open 7");
  await expect(page.locator('[data-issue-list-filter="done"]')).toHaveText("Done 1");
  await page.mouse.move(1590, 1090);
  for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    await expect(row(page, 11)).toBeVisible();
    expect(await page.locator(".issue-bridge-root .knowledge-list-pane").evaluate(node => node.scrollWidth <= node.clientWidth),
      `the list does not scroll sideways at ${width}px`).toBe(true);
    const listShot = info.outputPath(`issues-list-${width}.png`);
    await page.screenshot({ path: listShot });
    await info.attach(`issues-list-${width}`, { path: listShot, contentType: "image/png" });
    await row(page, 12).locator(".knowledge-row-select").click();
    const failure = page.locator(".issue-detail-failure");
    await expect(failure).toContainText("What happened");
    await expect(failure).toContainText("Return the issue to the queue to try again.");
    const detailShot = info.outputPath(`issues-detail-${width}.png`);
    await page.screenshot({ path: detailShot });
    await info.attach(`issues-detail-${width}`, { path: detailShot, contentType: "image/png" });
    await page.locator('.knowledge-detail-pane [data-action="close-issue-preview"]').click();
  }
});

// SPEC issue-window-sole-work-surface FR-051 / FR-052.
test("an issue is renamed, commented on and closed from its detail at every width", async ({ page }, info) => {
  const now = Date.now();
  await page.evaluate(now => {
    (window as any).__queueComments = [
      ["mona", new Date(now - 26 * 3_600_000).toISOString(), "The accounting team opens these files in a spreadsheet."],
      ["builder[bot]", new Date(now - 2 * 3_600_000).toISOString(), "Checked the current export. ".repeat(40)],
    ];
  }, now);
  await page.mouse.move(1590, 1090);
  const detail = page.locator(".knowledge-detail-pane");
  await row(page, 3).locator(".knowledge-row-select").click();
  await detail.getByRole("button", { name: "Rename Issue #3" }).click();
  await detail.getByLabel("Title of Issue #3").fill("Export the report as CSV");
  await detail.getByRole("button", { name: "Save", exact: true }).click();
  await expect(detail.locator(".issue-detail-title")).toHaveText("Export the report as CSV");
  await expect(row(page, 3)).toContainText("Export the report as CSV");

  const comments = detail.locator(".issue-comment");
  await expect(comments).toHaveCount(2);
  await expect(comments.nth(0)).toContainText("mona");
  await expect(comments.nth(1)).not.toHaveAttribute("open", "");
  await detail.getByLabel("Comment on Issue #3").fill("CSV is fine.");
  await detail.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(comments).toHaveCount(3);
  await expect(detail.getByLabel("Comment on Issue #3")).toHaveValue("");

  await detail.getByRole("button", { name: "Close issue", exact: true }).click();
  await expect(detail.getByRole("button", { name: "Cancel", exact: true })).toBeFocused();
  await detail.getByRole("button", { name: "Close as done" }).click();
  await expect(detail.getByRole("alert")).toContainText("acceptance criteria are not all confirmed");
  for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    for (const [name, target] of [["close", ".issue-close-confirm"], ["comments", ".issue-comment-form"]]) {
      await detail.locator(target).scrollIntoViewIfNeeded();
      expect(await detail.evaluate(node => node.scrollWidth <= node.clientWidth), `${name} fits ${width}px`).toBe(true);
      const shot = info.outputPath(`issue-${name}-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`issue-${name}-${width}`, { path: shot, contentType: "image/png" });
    }
  }
  await detail.getByRole("button", { name: "Close as not needed" }).click();
  await expect(detail.locator(".issue-close-confirm")).toHaveCount(0);
  await expect(detail.getByRole("button", { name: "Close issue", exact: true })).toHaveCount(0);
});

test("selected issues are moved from the bar without dragging", async ({ page }) => {
  await row(page, 1).getByRole("checkbox").check();
  await row(page, 2).getByRole("checkbox").check();
  const bar = page.getByRole("toolbar", { name: "Selected issues" });
  await expect(bar).toContainText("2 selected");
  await bar.getByRole("button", { name: "Add to queue" }).click();
  await expect.poll(() => messages(page)).toEqual([{ kind: "issue_monitor_queue_push", issue_numbers: [1, 2] }]);
  await expect(column(page, "backlog").locator(".knowledge-row")).toHaveCount(2);
  await confirm(page, [3, 4, 1, 2]);
  await expect(column(page, "queued").locator(".knowledge-row")).toHaveCount(4);
  await row(page, 2).getByRole("checkbox").check();
  await bar.getByRole("button", { name: "Clear" }).click();
  await expect(bar).toHaveCount(0);
  await expect(row(page, 2).getByRole("checkbox")).not.toBeChecked();
});

test("card selection keeps issue body, acceptance and provenance beside switchable output", async ({page}) => {
  const detail=page.locator(".knowledge-detail-pane");
  for (const [number,source] of [[3,"Operator"],[4,"Auto-refill"]] as const) {
    await row(page,number).locator(".knowledge-row-select").click();
    await expect(page.getByRole("button",{name:"Issue",exact:true})).toHaveAttribute("aria-pressed","true");
    await expect(detail.getByText(`Description for #${number}`, {exact:true})).toBeVisible();
    await detail.locator(".knowledge-section").filter({hasText:"Acceptance criteria"}).locator("summary").click();
    await expect(detail.getByText(`AC-${number}: expected behavior`, {exact:true})).toBeVisible();
    await expect(detail.locator(".issue-detail-provenance")).toHaveText(`Queued by: ${source}`);
  }
  await page.getByRole("button",{name:"Output",exact:true}).click();
  await expect(detail.locator(".issue-preview-empty")).toHaveText("Waiting in queue. No agent has started.");
  await page.locator('[data-issue-list-filter="done"]').click();
  await row(page,6).locator(".knowledge-row-select").click();
  await expect(page.getByRole("button",{name:"Output",exact:true})).toHaveAttribute("aria-pressed","true");
  await expect(detail.locator(".issue-preview-empty")).toHaveText("This issue is completed. No agent is running.");
  await page.getByRole("button",{name:"Issue",exact:true}).click();
  await expect(detail).toContainText("Description for #6");
  await expect(page.locator(".issue-queue-board")).toBeVisible();
});

test("Issue #7645 shows delayed theme progress and edits issue subtasks", async ({ page }) => {
  const detail = page.locator(".knowledge-detail-pane");
  await row(page, 3).locator(".knowledge-row-select").click();
  const parent = detail.getByRole("link", { name: "#70 on GitHub" });
  await expect(parent).toHaveCount(0);
  const title = detail.getByLabel("Subtask title");
  await title.fill("Verify the change");
  await expect.poll(() => page.evaluate(() => typeof (window as any).__queueShowTheme)).toBe("function");
  await page.evaluate(() => (window as any).__queueShowTheme());
  await expect(row(page, 3)).toContainText("In theme Project theme");
  await expect(parent).toHaveAttribute("href", "https://github.com/example/repo/issues/70");
  const theme = detail.getByRole("progressbar", { name: "Theme progress done" });
  await expect(theme).toHaveAttribute("aria-valuenow", "1");
  await expect(theme).toHaveAttribute("aria-valuemax", "4");
  await expect(title).toHaveValue("Verify the change");
  await expect(title).toBeFocused();
  await detail.getByRole("button", { name: "Add subtask" }).click();
  await expect(detail.getByText("Verify the change", { exact: true })).toBeVisible();
  const progress = detail.getByRole("progressbar", { name: "Subtasks done" });
  await expect(progress).toHaveAttribute("aria-valuemax", "2");
  await expect(progress).toHaveAttribute("aria-valuenow", "1");
  await expect(title).toHaveValue("");
  await detail.getByRole("button", { name: "Remove subtask Verify the change" }).click();
  await expect(detail.getByText("Verify the change", { exact: true })).toHaveCount(0);
  await expect(progress).toHaveAttribute("aria-valuemax", "1");
});

test("T-F2: tier raise is per-Issue, server-confirmed and retained beside body and Output", async ({page}) => {
  const facts = { issue_number: 3, tier_count: 3, next_minimum_tier: 0,
    next_launch: { tier: 1, agent_id: "claude", model: "sonnet", reasoning: "medium" } };
  await confirm(page, [3, 4], { tier_config_token: "observed-config", tier_facts: [facts] });
  await expect(row(page, 3).locator('[data-key="tier-next"]')).toHaveText("Next tier 1");
  await expect(row(page, 4).locator('[data-key="tier-next"]')).toHaveCount(0);
  await row(page, 3).locator(".knowledge-row-select").click();
  const detail = page.locator(".knowledge-detail-pane");
  const tiers = detail.locator(".issue-detail-tier");
  await expect(tiers).toContainText("claude / sonnet / medium");
  await expect(tiers).toContainText("launch-time checks");
  await expect(detail).toContainText("Description for #3");
  await expect(detail.locator(".issue-detail-provenance")).toHaveText("Queued by: Operator");
  await detail.locator(".issue-detail-body .knowledge-section").filter({hasText:"Acceptance criteria"}).locator("summary").click();
  await expect(detail).toContainText("AC-3: expected behavior");
  await tiers.getByRole("button", {name:"Raise one tier for Issue #3", exact:true}).click();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages.filter((m:any) => m.kind === "set_issue_monitor_tier"))).toEqual([
    { kind: "set_issue_monitor_tier", issue_number: 3, tier: 2, expected_config_token: "observed-config" },
  ]);
  await expect(tiers).toContainText("Next tier 1");
  await confirm(page, [3, 4], { tier_config_token: "updated-config", tier_facts: [{...facts,
    minimum_tier_override: 2, next_launch: {...facts.next_launch, tier:2} }] });
  await expect(tiers).toContainText("Next tier 2");
  await expect(detail.locator(".issue-detail-body .knowledge-section").filter({hasText:"Acceptance criteria"})).toHaveJSProperty("open", true);
  await expect(tiers.getByRole("button", {name:/Raise one tier/})).toBeDisabled();
  await expect(tiers).toContainText("Highest configured tier");
  await page.getByRole("button", {name:"Output",exact:true}).click();
  await expect(tiers).toContainText("Next tier 2");
  await expect(detail).toContainText("Waiting in queue");
  await confirm(page, [3, 4], { tier_facts: [{...facts, next_launch:undefined,
    next_launch_unavailable_reason:"Every provider is held"}] });
  await expect(tiers).toContainText("Every provider is held");
  await expect(tiers.getByRole("button", {name:/Raise one tier/})).toBeDisabled();
});

test("T-F2: exact running profile stays distinct from the next override in both preview tabs", async ({page}) => {
  await confirm(page, [3, 4], { tier_config_token: "observed-config", tier_facts: [{ issue_number:5, tier_count:3,
    next_launch:{tier:1,agent_id:"claude",model:"sonnet",reasoning:"medium"},
    confirmed_launch:{tier:0,window_id:"tab-queue::agent-5",delivery_id:"delivery-5",
      profile:{agent_id:"codex",model:"gpt-6-luna",reasoning:"low"}},
  }] });
  await expect(row(page, 5).locator('[data-key="tier-running"]')).toHaveText("Running tier 0");
  await row(page, 5).locator(".knowledge-row-select").click();
  const tiers = page.locator(".issue-detail-tier");
  for (const name of ["Issue", "Output"]) {
    await page.getByRole("button", {name,exact:true}).click();
    await expect(tiers).toContainText("Running tier 0 · codex / gpt-6-luna / low");
    await expect(tiers).toContainText("Next tier 1 · claude / sonnet / medium");
    await expect(tiers).toContainText("A running agent keeps its current profile");
  }
  await page.getByRole("button", {name:"Issue",exact:true}).click();
  await page.screenshot({path:test.info().outputPath(`issue-4499-tier-actual-${test.info().project.name.includes("light") ? "light" : "dark"}.png`)});
  await page.evaluate(() => (window as any).__queueActivity([]));
  await expect(row(page, 5).locator('[data-key="tier-running"]')).toHaveCount(0);
  await expect(tiers).not.toContainText("Running tier");
  await expect(tiers).not.toContainText("gpt-6-luna");
  await page.evaluate(() => (window as any).__queueActivity([{ window_id:"tab-queue::agent-5",
    session_id:"agent-5-session", runtime_incarnation:1, issue_number:5, is_pm:false }]));
  await expect(tiers).toContainText("Running tier 0");
  await page.evaluate(() => (window as any).__queueAgentState("stopped"));
  await expect(tiers).not.toContainText("Running tier");
  await expect(tiers).not.toContainText("gpt-6-luna");
});

test("the urgent mark and PM demotion preserve assignment provenance", async ({page}) => {
  await confirm(page, [3, 4, 1], { terminal_queue: [
    {number: 3, queued_by: "operator", priority: "urgent", priority_reason: "urgent", assigned_by: "alice", assigned_at: "2026-10-03T01:00:00Z"},
    {number: 4, queued_by: "auto-refill", priority: "normal", priority_reason: "normal"},
    {number: 1, queued_by: "operator", priority: "normal", priority_reason: "pm_demoted", assigned_by: "pm-session", assigned_at: "2026-10-03T02:00:00Z"},
  ]});
  await expect.poll(() => column(page, "queued").locator(".knowledge-row").evaluateAll(rows => rows.map(row => row.getAttribute("data-issue-number")))).toEqual(["3", "4", "1"]);
  await expect(row(page, 4).locator('[data-key="queue-priority"]')).toHaveCount(0);
  for (const [number, label, actor, time] of [
    [3, "Urgent", "alice", "2026-10-03T01:00:00Z"],
    [1, "Normal · PM demoted", "pm-session", "2026-10-03T02:00:00Z"],
  ] as const) {
    const card = row(page, number);
    const priority = card.locator('[data-key="queue-priority"]');
    await expect(priority).toHaveText(label);
    const cardBounds = (await card.boundingBox())!;
    const priorityBounds = (await priority.boundingBox())!;
    expect(priorityBounds.x + priorityBounds.width, "priority chip fits within queued card").toBeLessThanOrEqual(cardBounds.x + cardBounds.width);
    expect(await priority.evaluate(element => element.scrollWidth <= element.clientWidth), "priority text fits without overflowing").toBe(true);
    await row(page, number).locator(".knowledge-row-select").click();
    await expect(page.locator(".issue-detail-priority")).toHaveText(`Priority: ${label}`);
    await expect(page.locator(".issue-detail-priority-assignment")).toHaveText(`Priority assigned by: ${actor} · Assigned at: ${time}`);
  }
});

test("bulk drag and reorder wait for confirmation, forbidden and rejected changes retain cards", async ({ page }) => {
  await row(page,1).getByRole("checkbox").check();
  await row(page,2).getByRole("checkbox").check();
  await drag(page,1,column(page,"queued").locator("h3"));
  await expect.poll(()=>messages(page)).toEqual([{kind:"issue_monitor_queue_push",issue_numbers:[1,2]}]);
  await expect(column(page,"backlog").locator('[data-issue-number="1"]')).toHaveCount(1);
  await page.evaluate(() => (window as any).__queueEvent({kind:"issue_monitor_queue_result",
    operation:"push",issue_numbers:[1,2],error:null}));
  await expect(page.locator(".issue-queue-feedback")).toHaveText("Issue #1, Issue #2: added to the queue.");
  await confirm(page,[3,4,1,2]);
  await expect(column(page,"queued").locator(".knowledge-row")).toHaveCount(4);
  await row(page,1).getByRole("checkbox").uncheck();
  await row(page,2).getByRole("checkbox").uncheck();
  await drag(page,2,row(page,3));
  await expect.poll(async()=>(await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_move",issue_number:2,position:0});
  await expect(column(page,"queued").locator(".knowledge-row").first()).toHaveAttribute("data-issue-number","3");
  await confirm(page,[2,3,4,1]);
  await expect(column(page,"queued").locator(".knowledge-row").first()).toHaveAttribute("data-issue-number","2");
  await drag(page,2,column(page,"backlog").locator("h3"));
  await expect.poll(async()=>(await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_remove",issue_numbers:[2]});
  await page.evaluate(() => (window as any).__queueEvent({kind:"issue_monitor_queue_result",
    operation:"remove",issue_numbers:[2],error:null}));
  await confirm(page,[3,4,1]);
  await expect(page.locator(".issue-queue-feedback")).toHaveText("Issue #2: removed from the queue.");
  await expect(column(page,"backlog").locator('[data-issue-number="2"]')).toHaveCount(1);
  const before=(await messages(page)).length;
  await drag(page,2,column(page,"active").locator("h3"));
  await expect(column(page,"active").locator(".issue-queue-column-notice")).toContainText("The system controls issues");
  expect((await messages(page)).length).toBe(before);
  await drag(page,2,column(page,"queued").locator("h3"));
  await page.evaluate(() => (window as any).__queueEvent({kind:"issue_monitor_queue_result",
    operation:"push",issue_numbers:[2],error:"Queue change rejected: queue is unavailable"}));
  await expect(column(page,"backlog").locator('[data-issue-number="2"]')).toHaveCount(1);
  await expect(page.locator(".issue-queue-feedback")).toHaveText("Issue #2: Queue change rejected: queue is unavailable");
  await confirm(page,[3,4,1]);
  await expect(page.locator(".issue-queue-feedback")).toContainText("queue is unavailable");
});

test("Issue #4499 drag response: accepting columns light up, Active/Done refuse with a column-top reason that clears", async ({ page }, info) => {
  const card = row(page, 1);
  await card.scrollIntoViewIfNeeded();
  const start = await card.boundingBox();
  await page.mouse.move(start!.x + 20, start!.y + 10);
  await page.mouse.down();
  for (const phase of ["queued", "active"]) {
    const heading = await column(page, phase).locator("h3").boundingBox();
    await page.mouse.move(heading!.x + 20, heading!.y + 5, { steps: 8 });
    await expect(column(page, phase)).toHaveAttribute("data-drop-state", phase === "queued" ? "accept" : "reject");
  }
  await expect(column(page, "queued")).not.toHaveAttribute("data-drop-state", /.+/);
  const refusing = await column(page, "active").evaluate(element => getComputedStyle(element).borderTopColor);
  const idle = await column(page, "backlog").evaluate(element => getComputedStyle(element).borderTopColor);
  expect(refusing, "the refusing column is drawn in a distinct color").not.toBe(idle);
  await page.mouse.up();
  const notice = column(page, "active").locator(".issue-queue-column-notice");
  await expect(notice).toHaveText("The system controls issues while an implementation agent runs. To stop one, use Stop agent on its row.");
  const refusalShot = info.outputPath(`drag-refusal-${info.project.name}.png`);
  await page.screenshot({ path: refusalShot });
  await info.attach(`drag-refusal-${info.project.name}`, { path: refusalShot, contentType: "image/png" });
  await expect(column(page, "active")).not.toHaveAttribute("data-drop-state", /.+/);
  await expect(notice).toHaveCount(0, { timeout: 7000 });
  expect(await messages(page)).toEqual([]);
});

test("Issue #4499 hold labels preserve queue controls while source exclusions explain triage", async ({ page }) => {
  const reason = "untrusted feedback; PM triage required; use a separate curated execution owner";
  await page.evaluate(reason => (window as any).__queueSetEntries([
    { number: 1, title: "Hold-labeled backlog issue", state: "open", labels: ["hold"] },
    { number: 3, title: "Hold-labeled queued issue", state: "open", labels: ["hold"], monitor_state: "queued" },
    { number: 7, title: "Raw feedback awaiting triage", state: "open", labels: ["gwt-feedback"],
      monitor_state: "source_excluded", exclusion_reason: reason },
  ]), reason);
  await confirm(page, [3]);
  await expect(row(page, 7).locator(".knowledge-row-badge")).toHaveText("Needs triage");
  await expect(row(page, 7).locator(".knowledge-row-badge")).toHaveAttribute("data-tone", "needs-input");
  await expect(row(page, 7)).toContainText(reason);
  await expect(row(page, 7).locator(".knowledge-row-badge")).toHaveAttribute("data-issue-explanation", /source.*trust.*triage/i);
  await page.evaluate(() => (window as any).__queueInbox([
    { issue: { number: 7 }, state: "hold_excluded", exclusion_reason: "hold label: hold" },
  ]));
  await expect(row(page, 7).locator(".knowledge-row-badge")).toHaveText("Needs triage");
  const staleReason = "This exclusion was reported by an older monitor. Refresh to confirm queue membership.";
  await expect(row(page, 7)).toContainText(staleReason);
  await expect(row(page, 7).locator(".knowledge-row-badge")).toHaveAttribute("data-issue-explanation", staleReason);
  await expect(row(page, 7)).not.toContainText("hold label: hold");
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 7 }, state: "hold_excluded" }]));
  await expect(row(page, 7).locator(".knowledge-row-badge")).toHaveText("Needs triage");
  await expect(row(page, 7)).toContainText("Source trust review is required before automatic launches.");
  await expect(row(page, 7)).not.toContainText(/On hold|Unknown/);

  await expect(row(page, 1).locator(".knowledge-row-badge")).toHaveText("Open");
  await expect(row(page, 3).locator(".knowledge-row-badge")).toHaveText("Queued");
  await drag(page, 1, column(page, "queued").locator("h3"));
  await expect.poll(async () => (await messages(page)).at(-1)).toEqual({ kind: "issue_monitor_queue_push", issue_numbers: [1] });
  await confirm(page, [3, 1]);
  await expect(column(page, "queued").locator('[data-issue-number="1"]')).toBeVisible();
  await expect(row(page, 1).locator(".knowledge-row-badge")).toHaveText("Queued");
  await drag(page, 3, column(page, "backlog").locator("h3"));
  await expect.poll(async () => (await messages(page)).at(-1)).toEqual({ kind: "issue_monitor_queue_remove", issue_numbers: [3] });
  await confirm(page, [1]);
  await expect(column(page, "backlog").locator('[data-issue-number="3"]')).toBeVisible();
  await expect(row(page, 3).locator(".knowledge-row-badge")).toHaveText("Open");
});

test("Issue #4499 a card missing at drop time explains why it cannot move", async ({ page }) => {
  const transfer = await page.evaluateHandle(() => new DataTransfer());
  await row(page,1).dispatchEvent("dragstart",{dataTransfer:transfer});
  await page.evaluate(() => (window as any).__queueSetEntries([{number:2,title:"Remaining issue",state:"open",labels:[]}]));
  await expect(row(page,1)).toHaveCount(0);
  const before = (await messages(page)).length;
  await column(page,"queued").dispatchEvent("drop",{dataTransfer:transfer});
  await expect(page.locator(".issue-queue-feedback")).toHaveText("Issue #1 is no longer in this list. Refresh and try again.");
  expect((await messages(page)).length).toBe(before);
  await transfer.dispose();
});

test("auto-refill starts off and toggle and limit use server-confirmed values", async ({ page }) => {
  const controls = page.getByRole("group", {name:"Issues controls",exact:true});
  const toggle=controls.getByRole("switch",{name:"Auto-refill",exact:true});
  await confirm(page,[3,4],{terminal_queue_auto_refill:false,terminal_queue_auto_refill_limit:3});
  await expect(toggle).toHaveAttribute("aria-disabled","false");
  await expect(toggle).toHaveAttribute("aria-checked","false");
  await expect(toggle).toContainText("Off");
  await toggle.click();
  await expect.poll(()=>messages(page)).toEqual([{kind:"set_issue_monitor_auto_refill",enabled:true,limit:3}]);
  await expect(toggle).toHaveAttribute("aria-checked","false");
  await confirm(page,[3,4],{terminal_queue_auto_refill:true});
  await expect(toggle).toHaveAttribute("aria-checked","true");
  await expect(toggle).toContainText("On");
  await page.getByRole("button", {name:"Issues settings",exact:true}).click();
  const issues = page.locator('[data-settings-panel="issues"]');
  await expect(issues).toBeVisible();
  await expect(issues.locator(".issue-bridge-root")).toHaveCount(0);
  await expect(issues.getByRole("checkbox",{name:"Auto-refill",exact:true})).toBeChecked();
  await issues.getByLabel("Refill limit",{exact:true}).fill("5");
  await issues.getByLabel("Refill limit",{exact:true}).press("Tab");
  await expect.poll(async()=>(await messages(page)).at(-1)).toEqual({kind:"set_issue_monitor_auto_refill",enabled:true,limit:5});
  await confirm(page,[3,4],{terminal_queue_auto_refill_limit:5});
  await expect(issues.getByLabel("Refill limit",{exact:true})).toHaveValue("5");
});

test("Issue #7988: Issues switches send nothing until the first status confirms their values", async ({ page }) => {
  const controls = page.getByRole("group", {name:"Issues controls",exact:true});
  const refill = controls.getByRole("switch",{name:"Auto-refill",exact:true});
  const autonomous = controls.getByRole("switch",{name:"Autonomous mode",exact:true});
  const sent = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) =>
    ["set_issue_monitor_auto_refill", "set_issue_monitor_autonomous_mode"].includes(message.kind)));
  await expect(refill).toHaveAttribute("aria-disabled","true");
  await expect(autonomous).toHaveAttribute("aria-disabled","true");
  await refill.dispatchEvent("click");
  await autonomous.dispatchEvent("click");
  expect(await sent()).toEqual([]);
  await page.evaluate(() => (window as any).__queueStatus({terminal_queue_auto_refill:false,terminal_queue_auto_refill_limit:0}));
  await expect(refill).toHaveAttribute("aria-disabled","false");
  await refill.click();
  await expect.poll(sent).toEqual([{kind:"set_issue_monitor_auto_refill",enabled:true,limit:0}]);
});

test("Issue #7813: empty Queued column names the Auto-refill hold", async ({ page }) => {
  const queued = column(page,"queued");
  await confirm(page,[],{enabled:true,terminal_queue_auto_refill:true,terminal_queue_auto_refill_limit:4});
  await expect(queued.locator(".knowledge-row")).toHaveCount(0);
  await expect(queued).toContainText("Auto-refill adds eligible issues on the next Issues scan.");
  await confirm(page,[],{enabled:true,terminal_queue_auto_refill:true,terminal_queue_auto_refill_limit:4,
    terminal_queue_refill_hold:"limit_reached"});
  await expect(queued).toContainText("Auto-refill is at its refill limit (4).");
  await expect(queued).not.toContainText("next Issues scan");
  await confirm(page,[],{enabled:true,terminal_queue_auto_refill:true,terminal_queue_auto_refill_limit:4,
    terminal_queue_refill_hold:"no_candidates"});
  await expect(queued).toContainText("The last Issues scan found no eligible issue to add.");
  await expect(queued).not.toContainText("next Issues scan");
});

test("live launched state survives stale cache and retains full queue positions", async ({ page }) => {
  await confirm(page, [99, 3, 4]);
  await page.evaluate(() => (window as any).__queueActivity([{window_id:"tab-queue::agent-3",session_id:"session-3",
    runtime_incarnation:1,issue_number:3,is_pm:false}]));
  await page.evaluate(() => (window as any).__queueInbox([{issue:{number:3},state:"launched"}]));
  await expect(column(page, "queued").locator('[data-issue-number="3"]')).toHaveCount(0);
  await expect(column(page, "active").locator('[data-issue-number="3"]')).toBeVisible();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages.filter((message:any) =>
    message.kind === "load_knowledge_bridge").length)).toBeGreaterThan(1);
  await expect(column(page, "active").locator('[data-issue-number="3"]')).toBeVisible();
  const move = row(page, 4).locator('[data-action="move-up"]');
  if (!await move.isVisible()) await row(page, 4).locator('.knowledge-row-menu summary').click();
  await move.click();
  await expect.poll(async () => (await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_move",issue_number:4,position:1});
});

test("an unfocused Issue window reflects a launch while animation frames are suspended", async ({ page }, info) => {
  await page.getByRole("button", { name: "Split view", exact: true }).click();
  const right = page.getByRole("region", { name: "Right pane", exact: true });
  await right.getByRole("combobox").focus();
  await page.locator('#app-tools [data-surface="settings"]').click();
  await right.locator(".workspace-window .titlebar").click();
  await expect(right.locator(".workspace-window")).toHaveClass(/focused/);
  await expect(page.locator('[data-id="tab-queue::issue-1"]')).not.toHaveClass(/focused/);
  const elapsed = await page.evaluate(async () => {
    const scheduleFrame = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    const start = performance.now();
    const rendered = new Promise<number>(resolve => {
      const observer = new MutationObserver(() => {
        if (!document.querySelector('[data-queue-column="active"] [data-issue-number="3"]')) return;
        observer.disconnect();
        resolve(performance.now() - start);
      });
      observer.observe(document.body, {childList:true,subtree:true});
    });
    (window as any).__queueActivity([{window_id:"tab-queue::agent-3",session_id:"session-3",
      runtime_incarnation:1,issue_number:3,is_pm:false}]);
    (window as any).__queueInbox([{issue:{number:3},state:"launched"}]);
    try { return await rendered; } finally { window.requestAnimationFrame = scheduleFrame; }
  });
  expect(elapsed, 'model-to-view update without a focus or animation frame').toBeLessThanOrEqual(1000);
  await info.attach('unfocused-render-timing', {body:JSON.stringify({elapsed_ms:elapsed,limit_ms:1000}),contentType:'application/json'});
  await expect(page.locator('[data-id="tab-queue::issue-1"]')).not.toHaveClass(/focused/);
  await expect(column(page, "queued").locator('[data-issue-number="3"]')).toHaveCount(0);
});

async function installBackend(page: Page, { includeAgent = false, observeSkipped = false, inboxFirst = false, narrowSettings = false, includeTheme = false, holdMonitorStatus = false } = {}) {
  const projectKey=new URL(liveUrl||APP_URL).pathname.split("/")[2];
  await page.addInitScript(({projectKey, includeAgent, observeSkipped, inboxFirst, narrowSettings, includeTheme, holdMonitorStatus})=>{
    const fixture=window as any;
    fixture.__queueMessages=[];
    const status:any={enabled:false,state:"disabled",active_count:1,max_active_agents:1,
      max_active_agents_mode:"auto",max_active_agents_override:null,
      launch_profile_source:"saved",launch_profile_summary:"Fixture agent",terminal_queue_auto_refill:false,
      terminal_queue_auto_refill_limit:3,terminal_queue:[{number:3,queued_by:"operator"},{number:4,queued_by:"auto-refill"}],queue_len:2};
    let activityRevision = 0;
    let liveAgents = [{ window_id: "tab-queue::agent-5", session_id: "agent-5-session",
      runtime_incarnation: 1, issue_number: 5, is_pm: false }];
    const activity = () => ({ project_key: projectKey, host_id: "fixture-host",
      observed_at: new Date(1792840000000 + activityRevision++).toISOString(), agents: liveAgents });
    const entries=[
      {number:1,title:"First backlog issue",...(observeSkipped ? {labels:["gwt-queued"],monitor_state:"skipped",
        exclusion_reason:"not selected in this terminal queue"} : {})},{number:2,title:"Second backlog issue"},
      {number:3,title:"Operator queued issue",monitor_state:"queued",queue_position:1,queued_by:"operator"},
      {number:4,title:"Auto-refilled issue",monitor_state:"queued",queue_position:2,queued_by:"auto-refill"},
      {number:5,title:"Running issue",monitor_state:"launched"},{number:6,title:"Completed issue",state:"closed"},
    ].map(entry=>({state:"open",labels:[],is_spec:false,linked_branch_count:0,related_work_refs:[],...entry}));
    if (inboxFirst) Object.assign(status, {state:"error",last_error:"stale unbound Issues pane"});
    class FixtureSocket extends EventTarget {
      static CONNECTING=0; static OPEN=1; static CLOSING=2; static CLOSED=3;
      readyState=0;
      constructor(public readonly url:string) { super();
        fixture.__queueEvent=(event:any)=>this.emit(event);
        fixture.__queueActivity=(agents:any[], observed_at?:string)=>{
          liveAgents=agents;
          this.emit({kind:"active_work_projection_patch",projection:{id:"queue-fixture",active_works:[],
            local_agent_activity:{...activity(), ...(observed_at ? {observed_at} : {})}}});
        };
        fixture.__queueEntries=(revision:string, patch?:{number:number,title:string})=>{
          const entry=entries.find(entry=>entry.number===patch?.number);
          if (entry && patch) entry.title=patch.title;
          this.dispatchEvent(new MessageEvent("message",{data:JSON.stringify({kind:"knowledge_entries",
            ...fixture.__queueBaseLoad,revision,entries,selected_number:null,refresh_enabled:true})}));
        };
        fixture.__queueSetEntries=(next:any[])=>{
          entries.splice(0, entries.length, ...next);
          fixture.__queueEntries(undefined);
        };
        fixture.__queueLoadError=()=>this.emit({kind:"knowledge_error",...fixture.__queueLoad,
          message:"Issue cache read failed"});
        fixture.__queueKnowledgeComplete=()=>this.emit({kind:"knowledge_entries",...fixture.__queueLoad,
          entries:[{...entries[2],state:"closed",title:"Enriched queued issue"}],refresh_enabled:true});
        fixture.__queueConfirm=(numbers:number[],extra:any)=>{
        Object.assign(status,{terminal_queue:numbers.map(number=>({number,queued_by:number===4?"auto-refill":"operator"})),queue_len:numbers.length},extra);
        this.emit({kind:"issue_monitor_status",status});
      }; fixture.__queueStatus=(extra:any)=>{
        Object.assign(status,extra);
        this.emit({kind:"issue_monitor_status",status});
      }; fixture.__queueTitle=(number:number,title:string)=>{
        const entry=entries.find(entry=>entry.number===number);
        if(entry) entry.title=title;
        this.emit({kind:"knowledge_entries",...fixture.__queueLoad,entries,selected_number:null,refresh_enabled:true});
      }; fixture.__queueOmitTierFacts=()=>{
        delete status.tier_facts;
        this.emit({kind:"issue_monitor_status",status});
      }; fixture.__queueAgentState=(state:string)=>{
        this.emit({kind:"terminal_status",id:"tab-queue::agent-5",status:state});
        if (["stopped", "error"].includes(state)) fixture.__queueActivity([]);
      }; fixture.__queueFocusResponse=()=>{
        const workspace=fixture.__queueWorkspace;
        const issue=workspace.tabs[0].workspace.windows.find((item:any)=>item.id==="tab-queue::issue-1");
        issue.z_index+=1;
        this.dispatchEvent(new MessageEvent("message",{data:JSON.stringify({kind:"workspace_state",workspace})}));
      }; fixture.__queueAgentWindow=(extra:any)=>{
        const workspace=fixture.__queueWorkspace;
        const windows=workspace.tabs[0].workspace.windows;
        const agent=windows.find((item:any)=>item.preset==="agent");
        if(extra===null) workspace.tabs[0].workspace.windows=windows.filter((item:any)=>item!==agent);
        else Object.assign(agent,extra);
        this.emit({kind:"workspace_state",workspace});
      }; fixture.__queueInbox=(items:unknown[])=>this.dispatchEvent(new MessageEvent("message",{
        data:JSON.stringify({kind:"issue_monitor_inbox",items})
      })); fixture.__queueReplayDetail=()=>this.emit(fixture.__queueLastDetail);
      fixture.__queueRefreshDetail=()=>this.emit({...fixture.__queueLastDetail,
        detail:{...fixture.__queueLastDetail.detail,title:"Refreshed issue"}});
        setTimeout(()=>{this.readyState=1;this.dispatchEvent(new Event("open"));},0); }
      emit(payload:any) {
        if (payload.kind === "issue_monitor_status") fixture.__queueLatestStatus = payload.status;
        if (payload.kind === "issue_monitor_inbox") fixture.__queueLatestInbox = payload.items;
        if (["active_work_projection", "active_work_projection_patch"].includes(payload.kind) &&
            !Object.hasOwn(payload.projection, "local_agent_activity")) {
          payload={...payload, projection:{...payload.projection,local_agent_activity:activity()}};
        }
        const data=JSON.stringify(payload);setTimeout(()=>this.dispatchEvent(new MessageEvent("message",{data})),0);}
      send(raw:string) {
        const message=JSON.parse(raw);fixture.__queueMessages.push(message);
        if(message.kind==="frontend_ready") { fixture.__queueWorkspace={app_version:"playwright",tabs:[{
          id:"tab-queue",title:"Queue fixture",project_root:"/fixture",project_key:projectKey,kind:"git",
          workspace:{viewport:{x:0,y:0,zoom:1},windows:[{id:"tab-queue::issue-1",title:"Issues",preset:"issue",
            geometry:{x:40,y:40,width:narrowSettings ? 1160 : 1470,height:narrowSettings ? 880 : 950},z_index:1,status:"running",persist:true,minimized:false,maximized:false},
            ...(includeAgent ? [{id:"tab-queue::agent-5",session_id:"agent-5-session",title:"Issue 5 agent",preset:"agent",agent_id:"codex",
              geometry:{x:80,y:80,width:900,height:600},z_index:2,status:"running",persist:true,minimized:false,maximized:false,
              placement:{kind:"issue_preview",issue_window_id:"tab-queue::issue-1",issue_number:5}}] : [])]} }],active_tab_id:"tab-queue",recent_projects:[]};
          this.emit({kind:"workspace_state",workspace:fixture.__queueWorkspace});
          this.emit({kind:"active_work_projection",projection:{id:"queue-fixture",active_works:[],local_agent_activity:activity()}}); }
        else if(message.kind==="create_window" && message.preset==="settings") {
          const workspace=fixture.__queueWorkspace;
          workspace.tabs[0].workspace.windows.push({id:"tab-queue::settings",title:"Settings",preset:"settings",
            geometry:{x:100,y:80,width:700,height:800},z_index:3,status:"running",persist:true,minimized:false,maximized:false});
          this.emit({kind:"workspace_state",workspace});
        }
        else if(message.kind==="set_issue_monitor_max_active_agents") {
          Object.assign(status, {max_active_agents:message.max_active_agents ?? 1,
            max_active_agents_override:message.max_active_agents,
            max_active_agents_mode:message.max_active_agents == null ? "auto" : "manual"});
          this.emit({kind:"issue_monitor_status",status});
        }
        else if(message.kind==="get_repository_labels") {
          this.emit({kind:"repository_labels",project_root:"/fixture",loaded:true,error:null,
            labels:[{name:"bug",color:"d73a4a"},{name:"draft",color:"0075ca"}]});
        }
        else if(message.kind==="set_issue_monitor_allowed_labels") {
          status.allowed_labels=message.allowed_labels;
          this.emit({kind:"issue_monitor_status",status});
        }
        else if(message.kind==="agent_roster") {
          this.emit({kind:"agent_roster",roster:{project_key:projectKey,revision:1,capacity:1,members:[
            {agent_member_id:"queue-member",name:"Aster",agent_id:"codex",provider:"codex",enabled:true,assignment:null}
          ],past_contributors:[],by_session:{}}});
        }
        else if(message.kind==="get_issue_monitor_profiles") {
          this.emit({kind:"issue_monitor_profiles",request_id:message.request_id,project_root:"/fixture",
            profiles:[{agent_member_id:"queue-member",agent_id:"codex",model:"gpt-6-sol",prefer_for:[]}],usage_threshold_percent:80});
        }
        else if(message.kind==="list_issue_monitor") {
          if (!holdMonitorStatus) this.emit({kind:"issue_monitor_status",status});
          if (inboxFirst) this.emit({kind:"issue_monitor_inbox",items:entries.map(issue=>({issue,
            state:issue.number===5?"launched":issue.number===6?"released":"queued"}))});
        }
        else if(["load_knowledge_bridge","search_knowledge_bridge"].includes(message.kind)) {
          fixture.__queueLoad={id:message.id,knowledge_kind:"issue",request_id:message.request_id};
          if (message.kind==="load_knowledge_bridge") fixture.__queueBaseLoad=fixture.__queueLoad;
          if (!inboxFirst) this.emit({kind:"knowledge_entries",...fixture.__queueLoad,entries,selected_number:null,refresh_enabled:true});
        }
        else if(message.kind==="load_themes") {
          const reply = {kind:"themes",request_id:message.request_id,view:{themes:includeTheme ? [{
            number:70,title:"Project theme",url:"https://github.com/example/repo/issues/70",
            issues_total:4,issues_completed:1,issues:[{number:3,in_repository:true}],
          }] : []}};
          if (includeTheme) fixture.__queueShowTheme = () => this.emit(reply);
          else this.emit(reply);
        }
        else if(message.kind==="select_knowledge_bridge_entry" || message.kind==="edit_issue_subtask" || message.kind==="edit_issue") {
          const edit=message.kind==="edit_issue" ? message.change : null;
          if (edit?.kind==="close" && edit.reason==="completed") {
            this.emit({kind:"knowledge_error",id:message.id,knowledge_kind:"issue",request_id:message.request_id,
              message:"This issue cannot be closed as done: its acceptance criteria are not all confirmed. Ask the PM to check them, or close it as not needed."});
            return;
          }
          fixture.__queueLastDetail={kind:"knowledge_detail",id:message.id,knowledge_kind:"issue",request_id:message.request_id,detail:{number:message.number,title:entries.find(e=>e.number===message.number)?.title,state:message.number===6?"closed":"open",labels:[],sections:[{title:"Description",body:`Description for #${message.number}`,body_html:`<p>Description for #${message.number}</p>`},{title:"Acceptance criteria",body:`AC-${message.number}: expected behavior`,body_html:`<p>AC-${message.number}: expected behavior</p>`}],related_works:[]}};
          if (includeTheme && message.number === 3) {
            const detail = fixture.__queueLastDetail.detail;
            fixture.__queueSubtasks ??= [{ text: "Confirm the issue", done: true, remove_at: 25 }];
            if (message.change?.kind === "add") {
              fixture.__queueSubtasks.push({ text: message.change.title, done: false, remove_at: 50 });
            } else if (message.change?.kind === "remove") {
              fixture.__queueSubtasks = fixture.__queueSubtasks.filter(item =>
                item.remove_at !== message.change.start || item.text !== message.change.text);
            }
            detail.subtasks = fixture.__queueSubtasks;
          }
          if (fixture.__queueComments) {
            if (edit?.kind==="rename") fixture.__queueEditedTitle=edit.title;
            if (edit?.kind==="comment") fixture.__queueComments.push(["octocat",new Date().toISOString(),edit.body]);
            const detail=fixture.__queueLastDetail.detail;
            if (fixture.__queueEditedTitle) detail.title=fixture.__queueEditedTitle;
            if (edit?.kind==="close") detail.state="closed";
            detail.sections=[{title:"Description",body:"Body",body_tree:[{type:"paragraph",children:[{type:"text",text:"Export the monthly report as a file."}]}]},
              ...fixture.__queueComments.map(([author,created_at,body]: string[],index: number)=>({title:`Comment ${index+1}`,body,
                body_tree:[{type:"paragraph",children:[{type:"text",text:body}]}],comment:{author,created_at}}))];
          }
          this.emit(fixture.__queueLastDetail);
        }
      }
      close(){this.readyState=3;this.dispatchEvent(new CloseEvent("close"));}
    }
    Object.defineProperty(window,"WebSocket",{configurable:true,value:FixtureSocket});
  },{projectKey, includeAgent, observeSkipped, inboxFirst, narrowSettings, includeTheme, holdMonitorStatus});
}
