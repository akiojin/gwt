import { expect, test, type Page, type Locator } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { join } from "node:path";
import { readFileSync } from "node:fs";
import { chooseInNavigation } from "./_helpers/navigation";
import { tellNotices } from "./_helpers/notices";
import { chooseInViewsMenu, openTaskIssue, showTaskList } from "./_helpers/tasks-screen";
import { openSettingsTab } from "./_helpers/settings";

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
    includeAgent: info.title.startsWith("AC-M1/M2:") || info.title.startsWith("T-F2:") || info.title.startsWith("T-7a:") || info.title.startsWith("T-7b.2b.2:") || info.title.startsWith("Issue #4862") || info.title.startsWith("Issue #6141") || info.title.startsWith("stopping a task"),
    holdEntries: info.title.startsWith("while the tasks are read"),
    observeSkipped: info.title.startsWith("a task the scheduler skipped"),
    includeTheme: info.title.startsWith("Issue #7645"),
    manyThemes: info.title.startsWith("the Tasks screen shows"),
    holdMonitorStatus: info.title.startsWith("Issue #7988"),
  });
  await page.goto(liveUrl || APP_URL);
  await expect(page.locator(".tasks-screen .task-run")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-theme", info.project.name.includes("light") ? "light" : "dark");
});
test.afterEach(async ({ page }, info) => {
  const screenshotPath = info.outputPath(`tasks-${info.project.name}.png`);
  await page.screenshot({path:screenshotPath});
  await info.attach(`tasks-${info.project.name}`, {path:screenshotPath, contentType:"image/png"});
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});
// The tasks in one state: needs, error, active, stopped, done, queued or backlog.
const group = (page: Page, state: string) => page.locator(`.knowledge-row[data-group="${state}"]`);
const inGroup = (page: Page, state: string, number: number) => page.locator(`.knowledge-row[data-group="${state}"][data-issue-number="${number}"]`);
const stateOf = (page: Page, number: number) => row(page, number).locator(".task-row__state");
const reasonOf = (page: Page, number: number) => row(page, number).locator('[data-key="reason"]');
const filterBy = async (page: Page, key: "open" | "active" | "waiting" | "unqueued" | "finished") => {
  await showTaskList(page.locator(".surface-knowledge"));
  await page.locator(`[data-issue-list-filter="${key}"]`).click();
};
// What the Project Manager reports: the switch on top reads it with the queue's own state.
const pmStatus = (page: Page, paused: boolean) => ({ kind: "pm_status", project_key: new URL(page.url()).pathname.split("/").filter(Boolean).at(-1),
  available: true, paused, auto_start: true, configured_agent_id: "claude", loop_interval_secs: 60, is_running: true });
const reportPm = (page: Page, paused: boolean) => page.evaluate(event => (window as any).__queueEvent(event), pmStatus(page, paused));
const row = (page: Page, number: number) => page.locator(`.knowledge-row[data-issue-number="${number}"]`);
const messages = (page: Page) => page.evaluate(() => (window as any).__queueMessages.filter((message: any) =>
  ["issue_monitor_queue_push", "issue_monitor_queue_remove", "issue_monitor_queue_move", "issue_monitor_queue_adopt"].includes(message.kind)));

async function openTask(page: Page, number: number) {
  const detail = page.locator(".knowledge-detail-pane");
  await openTaskIssue(page.locator(".surface-knowledge"), number);
  await expect(detail).toContainText(`Description for #${number}`);
  return detail;
}
// The operations on a task are on its own page: some in sight, the rest in its menu.
async function act(page: Page, number: number, action: string) {
  const detail = await openTask(page, number);
  const button = detail.locator(`[data-action="${action}"]:visible`).first();
  if (!await button.count()) await detail.locator(".knowledge-row-menu summary").first().click();
  await button.click();
}
async function openView(page: Page, item: string) {
  await showTaskList(page.locator(".surface-knowledge"));
  await page.locator('[data-action="task-views"]').click();
  await page.locator(`.task-menu ${item}`).click();
}

test.describe("Tasks touch navigation", () => {
  test.use({ hasTouch: true });
  // SPEC #6476 T-005q / T-005ic: every control of the list is a 44px target on a phone.
  test("the controls and the rows of Tasks are 44px tap targets on a phone", async ({ page }, info) => {
    const screen = page.locator(".tasks-screen");
    const root = page.locator(".issue-bridge-root");
    const detail = root.locator(".knowledge-detail-pane");
    const small = (selector: string) => screen.locator(selector).evaluateAll(nodes => nodes.filter(node => node.getClientRects().length).map(node => {
      const { width, height } = node.getBoundingClientRect();
      return { name: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 40), width, height };
    }).filter(size => size.width < 44 || size.height < 44));
    const controls = ":is(button, label.task-pick, input[type=search])";
    const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      expect(await small(controls), `the list by theme at ${width}px`).toEqual([]);
      await page.screenshot({ path: info.outputPath(`tasks-${width}.png`) });
      await page.locator('[data-action="task-views"]').tap();
      expect(await small(".task-menu button"), `the menu at ${width}px`).toEqual([]);
      await page.locator('[data-issue-view="split"]').tap();
      await expect(root).toHaveAttribute("data-view-mode", "split");
      await page.locator('[data-issue-view="list"]').tap();
      await expect(root).toHaveAttribute("data-view-mode", "list");

      await page.locator('[data-issue-list-filter="waiting"]').tap();
      expect(await small(controls), `the queue at ${width}px`).toEqual([]);
      const pick = row(page, 3).locator(".task-pick");
      const box = (await pick.boundingBox())!;
      // Tap the label's enlarged lower-right area, away from the box itself.
      await pick.tap({ position: { x: box.width - 4, y: box.height - 4 } });
      await expect(pick.locator("input")).toBeChecked();
      expect(await small(".issue-bulk-bar button"), `the selection at ${width}px`).toEqual([]);
      expect(await fits(), "the page does not scroll sideways").toBe(true);
      await page.locator('[data-action="bulk-clear"]').tap();
      await page.locator('[data-issue-list-filter="open"]').tap();

      await row(page, 1).locator(".knowledge-row-select").tap();
      await expect(detail).toContainText("Description for #1");
      expect(await fits(), "the page does not scroll sideways").toBe(true);
      await detail.locator('[data-action="close-issue-preview"]').tap();
      await expect(detail).toBeHidden();
    }
  });
});

test("Issue #9167 shows the current wait even with an earlier failure in the inbox", async ({ page }) => {
  const reason = "Usage limit reached. Work resumes at 08:17 UTC.";
  await page.evaluate(reason => {
    const fixture = window as any;
    fixture.__queueActivity([]);
    fixture.__queueSetEntries([{ number: 9167, title: "Retry the task", state: "open", labels: [], related_work_refs: [] }]);
    fixture.__queueInbox([{ issue: { number: 9167 }, state: "agent_failed", error_message: "Old failure" }]);
    fixture.__queueEvent({ kind: "task_standings", revision: 100, full: true, removed: [], tasks: {
      9167: { state: "stuck", pause: "waits", reason, next: "gwt" },
    } });
  }, reason);
  await expect(stateOf(page, 9167)).toHaveText("Stuck");
  await expect(reasonOf(page, 9167)).toHaveText(reason);
  await expect(row(page, 9167)).not.toContainText(/Old failure|return the issue to the queue/);
  await page.evaluate(async () => {
    await Promise.all(document.getAnimations().filter(animation =>
      animation.effect?.getTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => {})));
  });
});

test("Issue #6994 merged work awaits measurement as Stuck with an explicit requeue action", async ({ page }) => {
  const reason = "Waiting for one day of production observations: AC-4";
  await page.evaluate(reason => {
    const fixture = window as any;
    fixture.__queueActivity([]);
    fixture.__queueSetEntries([{ number: 6994, title: "Merged work awaiting production observations",
      state: "open", labels: [], related_work_refs: [] }]);
    fixture.__queueConfirm([6994]);
    fixture.__queueInbox([{ issue: { number: 6994 }, state: "awaiting_measurement", exclusion_reason: reason, stuck: { kind: "information", reason } }]);
  }, reason);
  const waiting = inGroup(page, "stopped", 6994);
  await expect(waiting).toBeVisible();
  await expect(stateOf(page, 6994)).toHaveText("Stuck");
  await expect(waiting).toContainText(reason);
  await expect(waiting).not.toContainText(/Needs (?:human|your attention)|Agent failed/);
  await expect(inGroup(page, "queued", 6994)).toHaveCount(0);
  await act(page, 6994, "requeue-issue");
  await expect(page.locator(".issue-detail-status .knowledge-row-badge")).toHaveText("Awaiting measurement");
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
    fixture.__queueInbox([{ issue: { number: 7536 }, state: "awaiting_verification", exclusion_reason: reason, stuck: { kind: "environment", reason } }]);
  }, reason);
  const waiting = inGroup(page, "stopped", 7536);
  await expect(waiting).toBeVisible();
  await expect(stateOf(page, 7536)).toHaveText("Stuck");
  await expect(waiting).toContainText(reason);
  await expect(waiting).not.toContainText(/Needs (?:human|your attention)|Agent failed|Old dispatch hold|Old steering request/);
  await expect(page.locator("#op-strip-issue-monitor")).toHaveAttribute("title", /Awaiting attention 0/);
  await expect(group(page, "active")).toHaveCount(0);
  await expect(inGroup(page, "queued", 7536)).toHaveCount(0);
  await act(page, 7536, "requeue-issue");
  await expect(page.locator(".issue-detail-status .knowledge-row-badge")).toHaveText("Awaiting verification");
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
    if (index < 2) {
      expect(reason).toBeTruthy();
      await expect(card).toContainText(reason);
      reasons.push(reason);
    } else {
      await expect(inGroup(page, "queued", 42)).toBeVisible();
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
  const parent = inGroup(page, "queued", 42);
  await expect(parent).toBeVisible();
  await expect(parent).not.toContainText(/Agent failed|Agent error|Needs (?:human|your attention)/);
  await expect(inGroup(page, "done", 42)).toHaveCount(0);
  await parent.locator(".knowledge-row-select").click();
  await expect(page.locator(".knowledge-detail-pane .issue-place")).toContainText(/start/);
  await expect(inGroup(page, "error", 43)).toBeVisible();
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
  await expect(group(page, "active")).toHaveCount(3);
  await expect(row(page,4)).toContainText("Recorded work");
  await expect(row(page,5)).toContainText("Claimed elsewhere");
  await page.screenshot({ path: test.info().outputPath("local-live-five-agents.png") });
  await page.evaluate(() => {
    const fixture=window as any;
    fixture.__queueActivity([{window_id:"tab-queue::pm",session_id:"pm",runtime_incarnation:1,is_pm:true}],
      "2026-10-24T15:00:01Z");
  });
  await expect(group(page, "active")).toHaveCount(0);
  await page.evaluate(() => {
    const fixture=window as any;
    fixture.__queueActivity([{window_id:"tab-queue::stale",session_id:"stale",runtime_incarnation:1,is_pm:false,issue_number:1}],
      "2026-10-24T15:00:00Z");
  });
  // An older census cannot bring an agent back. Frames pass before the check.
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(group(page, "active")).toHaveCount(0);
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
  await expect(group(page, "active")).toHaveCount(1);
  await expect(inGroup(page, "active", 4777)).toHaveCount(1);
  for (const number of [4499, 5016]) {
    await expect(row(page, number).locator('[data-key="who"]')).toHaveCount(0);
    await expect(inGroup(page, "active", number)).toHaveCount(0);
    await openTaskIssue(page.locator(".surface-knowledge"), number);
    await expect(page.locator(".knowledge-detail-pane")).not.toContainText("Shown in its own window");
    await expect(page.locator('.knowledge-detail-pane [data-action="open-window"]')).toHaveCount(0);
  }
  await expect(row(page, 4777).locator('[data-key="who"]')).toHaveCount(1);
  await page.evaluate(() => (window as any).__queueActivity([
    { window_id: "tab-queue::pm", session_id: "pm", runtime_incarnation: 1, is_pm: true },
  ]));
  await expect(group(page, "active")).toHaveCount(0);
  await expect(row(page, 4777).locator('[data-key="who"]')).toHaveCount(0);
});

async function confirm(page: Page, numbers: number[], extra = {}) {
  await page.evaluate(({numbers, extra}) => (window as any).__queueConfirm(numbers, extra), {numbers, extra});
}
async function moveSelected(page: Page, action: "Add to queue" | "Move to front" | "Remove from queue", ...numbers: number[]) {
  await filterBy(page, action === "Add to queue" ? "unqueued" : "waiting");
  for (const number of numbers) await row(page, number).getByRole("checkbox").check();
  await page.getByRole("toolbar", { name: "Selected tasks" }).getByRole("button", { name: action, exact: true }).click();
  await filterBy(page, "open");
}
async function titleMetrics(title: Locator) {
  let metrics: { height: number; lineHeight: number; fits: boolean } | null = null;
  // A detail reply may replace the title after Playwright resolves the locator.
  // Re-resolve it instead of accepting zero geometry from the detached node.
  await expect.poll(async () => {
    metrics = await title.evaluate(element => {
      // The title is inline text, which has no client size of its own.
      const { width, height } = element.getBoundingClientRect();
      if (!element.isConnected || width === 0
        || getComputedStyle(element).visibility !== "visible") return null;
      const oneLine = element.cloneNode(false) as HTMLElement;
      oneLine.textContent = "M";
      Object.assign(oneLine.style, { position: "absolute", visibility: "hidden", width: `${width}px`, height: "auto" });
      element.parentElement!.appendChild(oneLine);
      const lineHeight = oneLine.getBoundingClientRect().height;
      oneLine.remove();
      return { height, lineHeight, fits: element.scrollHeight <= element.clientHeight && element.scrollWidth <= element.clientWidth };
    });
    return metrics !== null && metrics.height > 0 && metrics.lineHeight > 0;
  }, { message: "the current visible title has measurable geometry" }).toBe(true);
  return metrics!;
}

test("Issue #5400 unchanged entry revisions retain the list and current detail", async ({ page }) => {
  await page.evaluate(() => (window as any).__queueEntries("entries-v1"));
  await openTaskIssue(page.locator(".surface-knowledge"), 2);
  await expect(page.locator(".knowledge-detail-title")).toHaveText("Second backlog issue");
  await expect(page.locator(".knowledge-detail-pane")).toContainText("Description for #2");
  await row(page, 1).evaluate(element => { (window as any).__revisionRow = element; });

  await page.evaluate(() => (window as any).__queueEntries("entries-v1"));
  expect(await row(page, 1).evaluate(element => element === (window as any).__revisionRow),
    "same revision preserves the exact list node").toBe(true);
  await expect(row(page, 2)).toHaveAttribute("data-selected", "true");
  await expect(page.locator(".knowledge-detail-title")).toHaveText("Second backlog issue");

  await page.evaluate(() => (window as any).__queueEntries("entries-v2", { number: 1, title: "Changed first issue" }));
  await expect(row(page, 1)).toContainText("Changed first issue");
  await showTaskList(page.locator(".surface-knowledge"));
  const search = page.locator(".knowledge-search");
  await search.fill("Second backlog");
  await expect(row(page, 1)).toHaveCount(0);
  await expect(row(page, 2)).toBeVisible();
  await row(page, 2).evaluate(element => { (window as any).__searchRevisionRow = element; });
  await page.evaluate(() => (window as any).__queueEntries("entries-v2"));
  expect(await row(page, 2).evaluate(element => element === (window as any).__searchRevisionRow),
    "same revision preserves the current search result node").toBe(true);
  await expect(row(page, 1)).toHaveCount(0);
  await search.fill("");
  await expect(row(page, 1)).toContainText("Changed first issue");
  await expect(page.locator('[data-action="load-failure"]')).toHaveCount(0);
});

test("Issue #5401 replays and changed titles retain focus and every row", async ({ page }) => {
  // The initial census moves Issue 5 independently of the entries response.
  // Finish that move before counting mutations caused by entry replays.
  await expect(inGroup(page, "active", 5)).toBeVisible();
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
    observer.observe(document.querySelector(".tasks-screen")!, { childList: true, subtree: true });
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
  expect(await page.evaluate(() => (window as any).__rowAdds), "a new title changes the row it has").toBe(0);
  await row(page, 1).locator(".knowledge-row-select").focus();
  await page.evaluate(() => (window as any).__queueTitle(1, "Updated focused key"));
  await expect(row(page, 1)).toContainText("Updated focused key");
  await expect(row(page, 1).locator(".knowledge-row-select")).toBeFocused();
});

test("Issue #5401 a long list is drawn a page at a time and keeps its place", async ({ page }) => {
  await page.evaluate(() => (window as any).__queueSetEntries(Array.from({ length: 1545 }, (_, index) => ({
    number: index + 1000, title: `Waiting task ${index + 1000}`, state: "open", labels: [], is_spec: false,
  }))));
  await expect(page.locator('[data-issue-list-filter="unqueued"]')).toHaveText("Not queued 1545");
  const rows = page.locator(".knowledge-row");
  await expect(rows).toHaveCount(4);
  await page.locator('[data-action="show-waiting"]').click();
  await expect(rows).toHaveCount(54);
  await filterBy(page, "unqueued");
  await expect(rows).toHaveCount(50);
  const pane = page.locator(".knowledge-list-pane");
  await pane.evaluate(node => { node.scrollTop = 1000; });
  const position = await pane.evaluate(node => node.scrollTop);
  expect(position).toBeGreaterThan(0);
  await page.evaluate(() => (window as any).__queueEntries(undefined));
  expect(await pane.evaluate(node => node.scrollTop)).toBe(position);
  const select = rows.nth(30).locator(".knowledge-row-select");
  await select.focus();
  await select.press("Enter");
  const detail = page.locator(".knowledge-detail-pane");
  await expect(detail).toBeFocused();
  await detail.press("Escape");
  await expect(select).toBeFocused();
  await page.getByRole("button", { name: "Show more (1495 left)" }).click();
  await expect(rows).toHaveCount(100);
});

test("Issue #5401 preserves focused controls across state changes and identical detail replays", async ({ page }) => {
  const select = row(page, 1).locator(".knowledge-row-select");
  await select.focus();
  await confirm(page, [1, 3, 4]);
  await expect(inGroup(page, "queued", 1)).toBeVisible();
  await expect(select).toBeFocused();
  const detail = await openTask(page, 2);
  const detailTab = detail.locator('[data-action="close-issue-preview"]');
  await detailTab.focus();
  await page.evaluate(() => (window as any).__queueEntries(undefined));
  await expect(detailTab).toBeFocused();
  await filterBy(page, "waiting");
  const selection = row(page, 1).getByRole("checkbox");
  await selection.focus();
  await confirm(page, [3, 4, 1]);
  await expect(stateOf(page, 1)).toHaveText("Queued · 3");
  await expect(selection).toBeFocused();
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
    const controlsBox = (await root.locator(".task-run").boundingBox())!;
    const filterBox = (await root.locator(".task-bar").boundingBox())!;
    expect(controlsBox.y + controlsBox.height, "the switch precedes the filters").toBeLessThanOrEqual(filterBox.y);
    expect(filterBox.y + filterBox.height - controlsBox.y, "the rows above the list retain more space than the old 293px header").toBeLessThan(240);
    const title = "First backlog issue with a long descriptive title that preserves every word in the preview while each row stays compact and readable across both viewport sizes";
    await page.evaluate(title => (window as any).__queueTitle(1, title), title);
    const cardTitle = row(page, 1).locator(".knowledge-row-title");
    await expect(cardTitle).toHaveText(title);
    // The line with the number, the title and the marks, as it is seen.
    const cardMetrics = await titleMetrics(row(page, 1).locator(".task-row__title"));
    expect(cardMetrics.height, "a long title is cut on its second line").toBeLessThanOrEqual(cardMetrics.lineHeight * 2 + 1);
    await openTaskIssue(page.locator(".surface-knowledge"), 1);
    await expect(root).toHaveAttribute("data-preview-hidden", "false");
    await expect(detail).toBeVisible();
    const previewTitle = detail.locator(".knowledge-detail-title");
    await expect(previewTitle).toHaveText(title);
    await expect(previewTitle).toBeVisible();
    const previewMetrics = await titleMetrics(previewTitle);
    expect(previewMetrics.fits, "preview shows the complete title without clipping").toBe(true);
    expect(previewMetrics.height, "preview title wraps naturally").toBeGreaterThan(previewMetrics.lineHeight * 1.5);
    expect(Math.abs((await detail.boundingBox())!.width - paneBox.width), "the Issue takes the place of the list").toBeLessThan(2);
    await capture(`${width}-preview`);
    await detail.locator('[data-action="close-issue-preview"]').click();
    await expect(root).toHaveAttribute("data-preview-hidden", "true");
    expect(Math.abs((await pane.boundingBox())!.width - shellBox.width), "closing preview restores full width").toBeLessThan(2);
    await page.evaluate(() => (window as any).__queueTitle(1, "First backlog issue"));
  }
  if (before) return;
  // C-107: the state and the numbers are read in the bottom strip; Tasks keeps the way to a failure.
  const strip = page.locator("#op-strip-issue-monitor-value");
  const failure = root.locator('[data-action="monitor-diagnostics"]');
  for (const [extra, text, failed] of [
    [{ enabled: false, state: "disabled", active_count: 0 }, "Off", false],
    [{ enabled: true, state: "idle", active_count: 0, max_active_agents: 2, queue_len: 0 }, "Idle · 2 queued · 0 of 2 active", false], // the tasks in line on this computer count too
    [{ enabled: true, state: "active", active_count: 1, max_active_agents: 2, queue_len: 2 }, "Running · 2 queued · 1 of 2 active", false],
    [{ enabled: true, state: "active", active_count: 2, max_active_agents: 2, queue_len: 2 }, "Running · 2 queued · 2 of 2 active", false],
    [{ enabled: true, state: "error", active_count: 0, last_error: "Fixture current failure" }, "Error · 2 queued · 0 of 2 active", true],
  ] as const) {
    await page.evaluate(extra => (window as any).__queueStatus({ last_error: null, quota_hold: null, ...extra }), extra);
    await expect(strip).toHaveText(text);
    await expect(failure).toBeVisible({ visible: failed });
  }
  await root.locator('[data-action="monitor-diagnostics"]').click();
  await expect(page.locator('.notification-center__item[data-error-key^="issue-monitor:"]').filter({ hasText: "Fixture current failure" })).toContainText("Fixture current failure");
  await page.locator("#op-notifications-button").click();
  await page.evaluate(() => (window as any).__queueStatus({ state: "idle", last_error: null, active_count: 0, queue_len: 0 }));
  await expect(strip).toHaveText("Idle · 2 queued · 0 of 2 active");
  await expect(failure).toBeHidden();
  await page.setViewportSize({ width: 900, height: 1000 });
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueWorkspace.tabs[0].workspace.windows.push({ id: "tab-queue::agent-5", session_id: "agent-5-session", title: "Issue 5 agent", preset: "agent", agent_id: "codex",
      geometry: { x: 80, y: 80, width: 900, height: 600 }, z_index: 2, status: "running", persist: true, minimized: false, maximized: false,
      placement: { kind: "issue_preview", issue_window_id: "tab-queue::issue-1", issue_number: 5 } });
    fixture.__queueEvent({ kind: "workspace_state", workspace: fixture.__queueWorkspace });
  });
  await openView(page, '[data-issue-view="split"]');
  await expect(root).toHaveAttribute("data-view-mode", "split");
  await expect(detail, "the terminals have the whole width until an Issue is opened").toBeHidden();
  await root.locator(".issue-split-header").first().click();
  await expect(detail).toBeVisible();
  const splitList = (await pane.boundingBox())!;
  const splitDetail = (await detail.boundingBox())!;
  expect(splitList.x + splitList.width, "narrow Split keeps its interactive list beside the detail pane").toBeLessThanOrEqual(splitDetail.x + 1);
});

test("Issue #5603 GitHub API read limit says why the queue waits, then clears", async ({ page }) => {
  const rule = page.locator('[data-role="run-note"]');
  const failure = page.locator('.issue-bridge-root [data-action="monitor-diagnostics"]');
  await reportPm(page, false);
  const budget = (github_budget: object) => page.evaluate(
    value => (window as any).__queueStatus({ enabled: true, state: "idle", active_count: 0,
      last_error: null, github_budget: value }), github_budget);
  const capture = async (name: string) => {
    const output = test.info().outputPath(`${name}.png`);
    await page.locator(".tasks-screen .task-run").screenshot({ path: output });
    await test.info().attach(name, { path: output, contentType: "image/png" });
  };
  const reset = "2027-10-16T01:59:53Z";
  const blocked = { throttled: true, backoff_until: reset };
  const available = { throttled: false };
  for (const [name, other] of [["graphql", "core"], ["core", "graphql"]]) {
    await budget({ [name]: blocked, [other]: available });
    await expect(rule).toContainText(name === "graphql" ? "GraphQL" : "REST");
    await expect(rule).not.toHaveAttribute("data-held", "true");
    await expect(rule).toContainText("Eligible tasks can still start");
  }
  await capture("rest-limited");
  await budget({ graphql: blocked, core: { throttled: true, backoff_until: "2027-10-16T03:59:53Z" } });
  await expect(rule).toContainText("GitHub's request limit is reached. The queue goes on");
  await expect(rule).toHaveAttribute("data-held", "true");
  await expect(failure, "a limit is no failure").toBeHidden();
  await capture("both-limited");
  const later = { ...blocked, shared_limit: true, backoff_until: "2027-10-16T03:59:53Z" };
  await budget({ graphql: available, core: later });
  await expect(rule).toContainText("Reset time unknown");
  await expect(rule).toHaveAttribute("data-held", "true");
  await budget({ graphql: { throttled: true }, core: { throttled: true } });
  await expect(rule).toContainText("Reset time unknown");
  await budget({ graphql: available, core: blocked });
  await expect(rule).toContainText("REST");
  await expect(rule).not.toContainText("Reset time unknown");
  await expect(rule).not.toHaveAttribute("data-held", "true");

  await page.evaluate(() => (window as any).__queueStatus({ state: "error", last_error: "unrelated scan fault" }));
  await expect(failure).toBeVisible();
  await expect(rule).toHaveText("The last check of the queue failed. gwt tries again by itself.");

  await page.evaluate(() => (window as any).__queueStatus({
    state: "idle", last_error: null, github_budget: { core: { throttled: false } },
  }));
  await expect(rule).toHaveText("Tasks start in the PM's order as places open.");
  await expect(failure).toBeHidden();
});

// issue-monitor-autonomous-mode FR-098 (3): a stop is taken back where the
// screen says who still finishes, and by the switch itself.
test("a stop of the queue is taken back while agents finish", async ({ page }, info) => {
  const run = page.locator(".task-run");
  const keep = run.getByRole("button", { name: "Keep running" });
  const toggle = run.getByRole("switch", { name: "Run automatically" });
  const sent = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "set_project_autonomy"));
  await reportPm(page, true);
  await page.evaluate(() => (window as any).__queueStatus({ enabled: false, state: "idle", active_count: 2 }));
  await expect(run.locator('[data-role="run-note"]')).toHaveText("Stopping. 2 agents finish their work first.");
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 900 });
    await expect(keep).toBeVisible();
    const [bar, button] = [(await run.boundingBox())!, (await keep.boundingBox())!];
    expect(button.x + button.width).toBeLessThanOrEqual(bar.x + bar.width);
    if (width === 390) expect(button.height).toBeGreaterThanOrEqual(44);
    const path = info.outputPath(`queue-stopping-${width}-${info.project.name}.png`);
    await page.screenshot({ path });
    await info.attach(`queue-stopping-${width}-${info.project.name}`, { path, contentType: "image/png" });
  }
  await keep.click();
  expect(await sent()).toEqual([{ kind: "set_project_autonomy", running: true }]);
  // Both are one operation, so both wait for the answer (issue-monitor-autonomous-mode FR-064).
  await expect(toggle).toBeDisabled();
  await page.evaluate(() => (window as any).__queueStatus({ enabled: false, state: "idle", active_count: 2 }));
  await toggle.click();
  expect(await sent()).toHaveLength(2);
  await reportPm(page, false);
  await page.evaluate(() => (window as any).__queueStatus({ enabled: true, active_count: 2 }));
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  await expect(keep).toHaveCount(0);
});

test("Issue #5396 lazy preview retains DOM across unchanged list and detail replies", async ({ page }, info) => {
  const detail = page.locator(".knowledge-detail-pane");
  expect(await page.evaluate(() => (window as any).__queueMessages.filter((message: any) =>
    message.kind === "select_knowledge_bridge_entry").length)).toBe(0);
  await openTaskIssue(page.locator(".surface-knowledge"), 1);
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
  const pm = (paused: boolean) => pmStatus(page, paused);
  const sent = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "set_project_autonomy"));
  await page.locator('.issue-bridge-root [data-action="monitor-settings"]').click();
  await expect(settings).toBeVisible();
  const controls = settings.locator("[data-settings-issues-controls]");
  const project = controls.locator('[data-settings-launch-action="project-autonomy"]');
  const state = project.locator("[data-project-autonomy-state]"), run = project.getByRole("switch", { name: "Run automatically", exact: true });
  await expect(controls.getByLabel("Monitoring", { exact: true })).toHaveCount(0);
  await page.evaluate(event => { (window as any).__queueStatus({ enabled: true, active_count: 1 }); (window as any).__queueEvent(event); }, pm(false));
  await expect(state).toHaveText("Running");

  const dialog = page.getByRole("dialog", { name: "Stop this project?" });
  await run.click();
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("New assignments and the Project Manager patrol stop now");
  await expect(dialog).toContainText("Until then, Keep running takes the stop back");
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  const path = info.outputPath(`project-stop-settings-${info.project.name}.png`);
  await page.screenshot({ path });
  await info.attach(`project-stop-settings-${info.project.name}`, { path, contentType: "image/png" });
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(await sent()).toEqual([]);
  await run.click();
  await dialog.getByRole("button", { name: "Stop project" }).click();
  await expect(dialog).toHaveCount(0);
  expect(await sent()).toEqual([{ kind: "set_project_autonomy", running: false }]);

  // Stop pending can be taken back; without that the project settles as Stopped
  // once agents finish.
  await page.evaluate(event => { (window as any).__queueStatus({ enabled: false, active_count: 1 }); (window as any).__queueEvent(event); }, pm(true));
  await expect(state).toHaveText("Stop pending · 1 agent finishing");
  await project.getByRole("button", { name: "Keep running" }).click();
  expect((await sent()).at(-1)).toEqual({ kind: "set_project_autonomy", running: true });
  await page.evaluate(() => (window as any).__queueStatus({ enabled: false, active_count: 0 }));
  await expect(state).toHaveText("Stopped");
  await run.click();
  await expect(dialog).toHaveCount(0);
  expect((await sent()).at(-1)).toEqual({ kind: "set_project_autonomy", running: true });
});

test("T24 Issues and Settings keep independent hosts, inputs and preview at 1280px and 400px", async ({ page }, info) => {
  const issues = page.locator('.workspace-window[data-preset="issue"]');
  const root = issues.locator(".issue-bridge-root");
  const issuesRail = page.locator('.project-screens [data-surface="issues"]');
  const settingsTool = page.locator('.project-screens [data-surface="settings"]');
  const settings = page.locator('.workspace-window[data-preset="settings"]');
  const controls = settings.locator("[data-settings-issues-controls]");
  const environments = settings.locator("[data-settings-environments]");
  const capture = async (name: string) => {
    const path = info.outputPath(`independent-issues-settings-${name}.png`);
    await page.screenshot({ path });
    await info.attach(`independent-issues-settings-${name}`, { path, contentType: "image/png" });
  };
  await expect(issues).toBeInViewport({ ratio: 1 });
  await expect(issuesRail).toHaveAttribute("aria-current", "page");
  await expect(issues.locator(".settings-root, .settings-tabs, .settings-heading")).toHaveCount(0);
  await expect(issues.locator(".title-text")).toHaveText("Issues");
  await expect(root.locator(".knowledge-search")).toBeVisible();
  await expect(root.locator('[data-action="issue-new"]')).toBeVisible();
  await expect(root.locator(".task-run")).toBeVisible();
  await expect(root.locator(".knowledge-detail-pane")).toBeHidden();
  await capture("issues");
  await root.locator(".knowledge-search").fill("First");
  await openTaskIssue(page.locator(".surface-knowledge"), 1);
  await expect(root.locator(".knowledge-detail-title")).toHaveText("First backlog issue");
  const search = root.locator(".knowledge-search");
  await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
  await expect(settings).toBeVisible();
  await openSettingsTab(settings, "issues");
  await expect(settingsTool).toHaveAttribute("aria-current", "page");
  await expect(settings.locator(".issue-bridge-root, .tasks-screen, .knowledge-detail-pane")).toHaveCount(0);
  await expect(settings.locator('[data-settings-tab="issues"]')).toHaveAttribute("aria-selected", "true");
  await expect(settings.locator('[data-settings-tab="issues"]')).toContainText("This project");
  await expect(controls).toBeVisible();
  await expect(environments).toContainText("Accounts this project uses");
  // Issue #4777 AC-CAND1: Agents decides who starts, so this screen does not.
  const executionSettings = settings.locator('[data-settings-panel="issues"]');
  await expect(executionSettings).not.toContainText(/candidate|Prefer for/i);
  await expect(executionSettings.locator("[data-profile-field]")).toHaveCount(0);
  await environments.scrollIntoViewIfNeeded();
  await capture("execution-settings");
  await expect(page.locator(".issue-bridge-root")).toHaveCount(1);
  await expect(settings.getByRole("tablist", { name: "Settings sections" })).toBeVisible();
  await expect(settings.locator(".settings-toolbar")).toContainText("Project settings");
  for (const name of ["Max active", "Max active mode", "Apply Max active"]) {
    await expect(controls.getByLabel(name, { exact: true })).toHaveCount(0);
  }
  await expect(controls.getByLabel("Work without asking", { exact: true })).toBeVisible();
  await expect(controls.getByLabel("Monitoring", { exact: true })).toHaveCount(0);
  await expect(controls.locator('[data-settings-launch-action="project-autonomy"]')).toBeVisible();
  await expect(settings.locator('[data-settings-panel="general"]').getByLabel("Update automatically", { exact: true })).toHaveCount(1);
  await expect(settings.locator('[data-settings-panel="issues"]').getByLabel("Update automatically", { exact: true })).toHaveCount(0);
  await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } })));
  await expect(executionSettings).toBeFocused();
  await expect(page.locator(".issue-bridge-root")).toHaveCount(1);
  await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
  await expect(root.locator(".knowledge-detail-pane"), "the Tasks tab starts with its list").toBeHidden();
  await expect(search).toHaveValue("First");
  await expect(settings).toBeHidden();
  await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
  await openSettingsTab(settings, "issues");
  await expect(controls).not.toContainText(/labels/i);
  const autonomous = controls.getByRole("switch", { name: "Work without asking", exact: true });
  await autonomous.focus();
  await confirm(page, [3, 4]);
  await expect(autonomous).toBeFocused();
  await page.setViewportSize({ width: 400, height: 900 });
  await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
  await expect(issues).toBeVisible();
  await expect(search).toHaveValue("First");
  await expect(issues.locator(".settings-tabs")).toHaveCount(0);
  await capture("issues-400");
  await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
  await expect(settings).toBeVisible();
  await expect(settings.locator(".issue-bridge-root")).toHaveCount(0);
  await openSettingsTab(settings, "issues");
  await autonomous.scrollIntoViewIfNeeded();
  await expect(autonomous).toBeInViewport({ ratio: 1 });
  const settingsWidth = await settings.locator(".settings-body").evaluate(element => ({
    visible: element.clientWidth, content: element.scrollWidth,
  }));
  expect(settingsWidth.content, "400px settings controls fit without horizontal scrolling").toBeLessThanOrEqual(settingsWidth.visible + 1);
  await capture("settings-400");
  await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
  await openTaskIssue(page.locator(".surface-knowledge"), 1);
  await root.locator('[data-action="close-issue-preview"]').click();
  await expect(root).toHaveAttribute("data-preview-hidden", "true");
  await expect(root.locator(".knowledge-detail-pane")).toBeHidden();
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
  await expect(row(page,5)).toContainText("It has not told gwt yet that it started.");
  await expect(row(page,5)).not.toContainText("hooks.json");
  await expect(inGroup(page, "active", 5)).toBeVisible();
  const pendingScreenshot = test.info().outputPath("readiness-pending.png");
  await page.screenshot({path:pendingScreenshot});
  await test.info().attach("readiness-pending", {path:pendingScreenshot,contentType:"image/png"});
  await page.evaluate(() => (window as any).__queueInbox([{issue:{number:5},state:"launched"}]));
  await expect(row(page,5)).not.toContainText("has not told gwt");
  await expect(inGroup(page, "active", 5)).toBeVisible();
});

test("Issue #5415 failed initial startup requeues once and releases its Active slot", async ({ page }) => {
  // Runtime/Rust tests prove the timeout and exact authority cleanup. This
  // protocol projection proves the resulting Issues recovery is visible.
  const diagnosis = "Issues startup timed out after 180s: initial prompt was not submitted; last output: Could not read Windows sandbox configuration and requirements from the app server.; gwt retries this launch automatically without spending an attempt";
  await confirm(page, [3, 4], { enabled: true, state: "active", active_count: 1 });
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 5 }, state: "launched" }]));
  await expect(inGroup(page, "active", 5)).toBeVisible();
  await page.evaluate(() => (window as any).__queueActivity([]));
  await confirm(page, [5, 3, 4], { state: "active", active_count: 0, last_error: null });
  await page.evaluate(diagnosis => (window as any).__queueInbox([
    { issue: { number: 5 }, state: "queued", error_message: diagnosis },
  ]), diagnosis);
  await expect(inGroup(page, "queued", 5)).toBeVisible();
  await expect(inGroup(page, "active", 5)).toHaveCount(0);
  await expect(row(page, 5)).toHaveCount(1);
  await tellNotices(page, { id: "timeout", level: "error", issue_number: 5, message: "Something gwt did for the tasks failed. Open the details to see what went wrong.", details: diagnosis });
  await page.locator("#op-notifications-button").click();
  await expect(page.locator("#notification-center")).toContainText(diagnosis);
});

test("Issue #5287 inbox-first restart, GUI error and load failure recovery", async ({ page }) => {
  const assertInbox = async () => {
    await expect(group(page, "backlog")).toHaveCount(2);
    await expect(group(page, "queued")).toHaveCount(2);
    await expect(group(page, "active")).toHaveCount(1);
    await expect(row(page, 5)).toContainText("Running issue");
  };
  await assertInbox();
  await page.reload();
  await assertInbox();
  await page.evaluate(() => (window as any).__queueLoadError());
  const loadBadge = page.locator('[data-action="load-failure"]');
  const loadNotice = page.locator('[data-error-key="issue-window:tab-queue::issue-1:load"]');
  await expect(loadBadge).toBeVisible();
  await expect(page.locator(".tasks-screen")).not.toContainText("Issue cache read failed");
  // A headed browser retains its physical pointer across reload. Keep this
  // notification journey clear of an unrelated card-hover explanation.
  await page.mouse.move(1590, 1090);
  await expect(page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]')).not.toBeVisible();
  await loadBadge.click();
  await expect(loadNotice).toBeFocused();
  await expect(loadNotice).toContainText("Issue cache read failed");
  await page.locator("#op-notifications-button").click();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages
    .filter((message: any) => message.kind === "report_knowledge_error").map((message: any) => message.stage))).toContain("load");
  await page.evaluate(() => (window as any).__queueKnowledgeComplete());
  await expect(loadBadge).toHaveCount(0);
  await expect(loadNotice).toHaveAttribute("data-resolved", "true");
  await expect(row(page, 3)).toContainText("Enriched queued issue");
  // The done issue is not in the open list.
  await expect(page.locator(".knowledge-row")).toHaveCount(5);
  await assertInbox();
});

test("Issue #4862 a live delivered slice stays Active while its window binding is recovered", async ({ page }) => {
  await page.evaluate(() => (window as any).__queueInbox([{
    issue: {number: 5, title: "Running issue"}, state: "launched",
    completion_reason: "delivered_by_pr_5019", launched_window_id: null,
  }]));
  await expect(inGroup(page, "active", 5)).toBeVisible();
  await expect(inGroup(page, "backlog", 5)).toHaveCount(0);
  await expect(inGroup(page, "queued", 5)).toHaveCount(0);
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
  await expect(group(page, "active")).toHaveCount(0);
  await expect(group(page, "needs")).toHaveCount(0);
  await expect(group(page, "stopped")).toHaveCount(2);
  await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Idle · 1 queued · 0 of 2 active");
  await expect(stateOf(page, 42)).toHaveText("Stuck");
  await expect(row(page, 42).locator('[data-key="reason"]')).toHaveText(reason);
  await openTaskIssue(page.locator(".surface-knowledge"), 42);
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
  await expect(page.locator('.task-run [data-count="running"]')).toHaveText("1");
  await expect(group(page, "active")).toHaveCount(1);
  await expect(inGroup(page, "active", 44)).toHaveCount(1);
  await expect(group(page, "needs")).toHaveCount(0);
  await expect(group(page, "stopped")).toHaveCount(2);
  await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Running · 1 queued · 1 of 2 active");
});

test("Issue #6141 closed issues follow live sessions and explain cleanup, counts and errors", async ({ page }) => {
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([{ number: 5, title: "Closed issue awaiting session cleanup", state: "closed", labels: [] }]);
    fixture.__queueConfirm([], { enabled: true, state: "active", active_count: 7, max_active_agents: 8 });
    fixture.__queueInbox([{ issue: { number: 5, state: "closed" }, state: "launched" }]);
  });
  for (const [status, label] of [["running", "Running"], ["idle", "Idle"], ["starting", "Running"]]) {
    await page.evaluate(status => (window as any).__queueAgentState(status), status);
    await expect(inGroup(page, "active", 5)).toBeVisible();
    await expect(page.locator(".knowledge-row")).toHaveCount(1);
    await expect(stateOf(page, 5)).toHaveText(label);
    await expect(row(page, 5).locator('[data-key="closed"]')).toHaveText("Closed");
    await expect(row(page, 5)).toContainText("Session cleanup pending");
  }

  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueAgentState("stopped");
    fixture.__queueInbox([{ issue: { number: 5, state: "closed" }, state: "released" }]);
  });
  // FR-035: a closed issue leaves the list with its last agent.
  await expect(page.locator(".issue-list-empty")).toContainText("No open tasks");
  await expect(row(page, 5)).toHaveCount(0);
  await expect(page.locator('.task-run [data-count="running"]')).toHaveText("0");

  const cause = "Agent process exited with code 17 during session cleanup";
  await page.evaluate(cause => {
    const fixture = window as any;
    fixture.__queueAgentState("error");
    fixture.__queueSetEntries([{ number: 5, title: "Reopened issue whose agent failed", state: "open", labels: [] }]);
    fixture.__queueInbox([{ issue: { number: 5, state: "open" }, state: "agent_failed", error_message: cause }]);
  }, cause);
  await expect(inGroup(page, "error", 5)).toBeVisible();
  await expect(reasonOf(page, 5)).toHaveText(cause);

  // Issue #7507: a delivered slice can release its execution while the parent
  // SPEC remains open. The operator stop must not ask for a human decision.
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueAgentState("stopped");
    fixture.__queueSetEntries([{ number: 5, title: "Open SPEC with a delivered slice", state: "open", labels: [] }]);
    fixture.__queueInbox([{ issue: { number: 5, state: "open" }, state: "released" }]);
  });
  await expect(inGroup(page, "done", 5)).toBeVisible();
  await expect(stateOf(page, 5)).toHaveText("Finished");
  await expect(row(page, 5)).not.toContainText(/Needs (?:human|your attention)|Session cleanup pending|Closed/);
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
  await expect(group(page, "active")).toHaveCount(0);
  await page.evaluate(() => (window as any).__queueInbox([42, 43].map((number, index) => ({ issue: { number },
    state: index ? "agent_failed" : "launch_failed", launched_window_id: null,
    error_message: `Issue ${number}: successor has invalid lineage` }))));
  for (const number of [42, 43]) {
    const failed = inGroup(page, "error", number);
    await expect(failed).toBeVisible();
    await expect(failed.locator('[data-key="reason"]')).toHaveText(`Issue ${number}: successor has invalid lineage`);
    await expect(failed.locator('[data-key="recovery"]')).toHaveText("The branch belongs to older work. Close that work under Related Work, then return the issue to the queue.");
    await expect(inGroup(page, "active", number)).toHaveCount(0);
  }
  await page.evaluate(() => (window as any).__queueInbox([
    { issue: { number: 42 }, state: "agent_failed", error_message: "cannot launch successor of Work work-42: owner or execution container mismatch" },
    { issue: { number: 43 }, state: "needs_human", error_message: "autonomous launch attempts exhausted (3/3) with an unchanging failure: Launch timed out: no window was created within 120s" },
  ]));
  await expect(row(page, 42).locator('[data-key="recovery"]')).toHaveText("Another piece of work owns this branch. Check Related Work before starting again.");
  await expect(row(page, 43).locator('[data-key="recovery"]')).toHaveText("No agent window opened in time. Return the issue to the queue to try again.");
  await expect(row(page, 43).locator('[data-key="reason"]')).toContainText("autonomous launch attempts exhausted (3/3)");
  await expect(inGroup(page, "stopped", 43)).toBeVisible();
  await expect(inGroup(page, "active", 43)).toHaveCount(0);
  // Issue #6689: a recovered timeout is queued even while its backoff reason
  // remains observable; the previous Agent failed badge must disappear.
  await confirm(page, [43]);
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 43 }, state: "queued",
    error_message: "Launch timed out: no window was created within 120s" }]));
  await expect(inGroup(page, "queued", 43)).toBeVisible();
  await expect(stateOf(page, 43)).toHaveText("Queued · 1");
  await expect(row(page, 43)).not.toContainText("Agent failed");
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 43 }, state: "needs_human",
    error_message: "autonomous launch attempts exhausted (3/3) with an unchanging failure: successor work-43-next is duplicated; use workspace.close" }]));
  await expect(inGroup(page, "stopped", 43)).toBeVisible();
  await expect(row(page, 43).locator('[data-key="recovery"]')).toHaveText("Fix the cause, then return the issue to the queue.");
});

test("Issue #4862 PM stop stays Stopped outside the queue while a stale pane lingers", async ({ page }) => {
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([{ number: 5, title: "PM stopped issue", state: "open", labels: [],
      monitor_state: "launched", related_work_refs: [{ id: "work-5" }] }]);
    fixture.__queueEvent({ kind: "active_work_projection", projection: { id: "stale-projection", agents: [], works: [],
      unassigned_agents: [], journal_entries: [], active_works: [{ id: "work-5", active_agents: 1, agents: [], works: [] }] } });
  });
  await confirm(page, []);
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 5 }, state: "launch_failed", error_message: "old failed attempt" }]));
  await expect(inGroup(page, "active", 5)).toBeVisible();
  await expect(stateOf(page, 5)).toHaveText("Running");
  await page.evaluate(() => {
    (window as any).__queueActivity([]);
    (window as any).__queueInbox([{ issue: { number: 5 }, state: "needs_human", error_message: "stopped: PM paused for investigation" }]);
  });
  const held = inGroup(page, "stopped", 5);
  await expect(held).toBeVisible();
  await expect(stateOf(page, 5)).toHaveText("Stopped");
  await expect(held.locator('[data-key="reason"]')).toHaveText("This task was stopped. “PM paused for investigation”");
  await expect(held.locator('[data-key="recovery"]')).toHaveCount(0);
  await expect(inGroup(page, "active", 5)).toHaveCount(0);
  await expect(inGroup(page, "queued", 5)).toHaveCount(0);
});


test("a task the scheduler skipped says why, and its Issue takes the place of the list", async ({ page }) => {
  await expect(reasonOf(page, 1)).toContainText("not selected in this terminal queue");
  await expect(row(page, 6), "a closed issue is not in the list").toHaveCount(0);
  const pane = page.locator(".issue-bridge-root .knowledge-list-pane");
  const listBox = (await pane.boundingBox())!;
  const detail = await openTask(page, 3);
  await expect(pane).toBeHidden();
  const detailBox = (await detail.boundingBox())!;
  expect([detailBox.x, detailBox.width].map(Math.round)).toEqual([listBox.x, listBox.width].map(Math.round));
  await detail.locator('[data-action="close-issue-preview"]').click();
  await expect(page.locator(".issue-bridge-root")).toHaveAttribute("data-preview-hidden", "true");
  await expect(pane).toBeVisible();
  await confirm(page, []);
  await expect(group(page, "queued")).toHaveCount(0);
  await expect(page.locator('.task-run [data-count="queued"]')).toHaveText("0");
  await filterBy(page, "waiting");
  await expect(page.locator(".issue-list-empty")).toContainText("No tasks are in this state.");
  await page.locator('[data-action="issue-list-filter"]').click();
  await expect(row(page, 3)).toBeVisible();
});

test("a task that is not ready says what a person can do (scheduler FR-100)", async ({ page }, info) => {
  const link = "https://github.com/example/project/settings/branches";
  for (const [code, message, action] of [
    ["criteria_missing", "Nobody has written yet what counts as done, so this task does not start. Ask the PM to write it.", "ask-for-help"],
    ["branch_protection", "GitHub does not protect this project's base branch yet, so gwt starts no task by itself. Turn on at least one required check there, and leave force pushes off.", "open-branch-settings"],
    // scheduler FR-072: no screen can repair the file, so the words alone say what to do.
    ["member_unavailable", "gwt cannot read its list of tools and accounts, /home/dev/.gwt/machine-state/execution-environments.json: key must be a string at line 1 column 2. Repair the file, or move it away to start with an empty list", ""],
  ]) {
    await confirm(page, [3]);
    await page.evaluate(([code, message, link]) => (window as any).__queueInbox([{ issue: { number: 3 }, state: "not_ready",
      exclusion_reason: "the gate's own words", start_waits: [code === "member_unavailable" ? { code, message: "No agent can start this issue right now.", detail: `no tool can start this Issue now: ${message} (including pending claims)` }
        : { code, message, ...(code === "branch_protection" ? { link } : {}) }] }]), [code, message, link]);
    const detail = await openTask(page, 3);
    const place = detail.locator(".issue-place");
    await expect(place).toContainText(message);
    await expect(place).not.toContainText("the gate's own words");
    const told = action ? place.locator(`[data-action="${action}"]`) : place.getByText(message);
    await expect(told).toBeVisible();
    if (code === "branch_protection") await expect(place.locator("a")).toHaveAttribute("href", link);
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(told).toBeInViewport();
      expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
      const path = info.outputPath(`task-not-ready-${code}-${width}.png`);
      await page.screenshot({ path });
      await info.attach(`task-not-ready-${code}-${width}`, { path, contentType: "image/png" });
    }
    await page.setViewportSize({ width: 1600, height: 1100 });
    await detail.locator('[data-action="close-issue-preview"]').click();
  }
});

// One picture at each width, with nothing past the edge of the page.
async function pictures(page: Page, name: string, shown: Locator) {
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 900 });
    await shown.scrollIntoViewIfNeeded();
    await expect(shown).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
    const path = test.info().outputPath(`${name}-${width}.png`);
    await page.screenshot({ path });
    await test.info().attach(`${name}-${width}`, { path, contentType: "image/png" });
  }
}

// issue-window-sole-work-surface FR-074.
test("stopping a task from its Issue asks how, as its conversation does", async ({ page }) => {
  await openTaskIssue(page.locator(".surface-knowledge"), 5);
  const detail = page.locator(".knowledge-detail-pane");
  await detail.locator(".knowledge-row-menu summary").click();
  await detail.locator('[data-action="stop-agent"]').click();
  const form = detail.getByRole("form", { name: "Stop task #5?" });
  await expect(form.getByRole("radio")).toHaveCount(4);
  const stops = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => ["stop_task", "stop_window"].includes(message.kind)));
  expect(await stops()).toEqual([]);
  await pictures(page, "task-issue-stop", form);
  await form.getByRole("button", { name: "Stop task", exact: true }).click();
  await expect.poll(stops).toEqual([{ kind: "stop_task", request_id: expect.any(Number), issue_number: 5, how: "after_save", next: "hold" }]);
});

// issue-window-sole-work-surface FR-076.
test("a task nobody worked on yet shows its question and what is on record", async ({ page }) => {
  await confirm(page, [3]);
  const detail = await openTask(page, 3);
  const asked = () => page.evaluate(() => (window as any).__queueMessages.findLast((message: any) => message.kind === "load_task_notes")?.request_id);
  await expect.poll(asked).toBeTruthy();
  const post = (id: string, kind: string, title: string, body: string, extra = {}) => ({ id, kind, title, body, author: "Codex", author_kind: "agent", origin_agent_name: "Codex",
    related_owners: ["#3"], created_at: "2026-12-25T01:03:00Z", updated_at: "2026-12-25T01:03:00Z", ...extra });
  await page.evaluate(event => (window as any).__queueEvent(event), { kind: "task_notes", request_id: await asked(), issue_number: 3,
    entries: [post("n1", "decision", "One tab for each command", "A second run reuses its tab."), post("n2", "handoff", "The styles are ready", "What is left: the keyboard."),
      post("n3", "question", "Is the shortcut taken?", "Another screen may use it."), post("n4", "status", "", "Not needed any more.", { parent_id: "n3", discussion: { question_id: "n3", ending: "withdrawn" } })],
    question: { id: "d1", issue: 3, question: "Should a finished command keep its tab?", options: ["Keep it until it is closed", "Close it after ten minutes"], recommendation: "Keep it until it is closed" } });
  const record = detail.locator(".issue-record");
  await expect(record.locator("[data-question]")).toContainText("Should a finished command keep its tab?");
  await expect(record.locator("[data-note]")).toHaveCount(3);
  await expect(record).toContainText("Withdrawn");
  await expect(detail.locator('[data-action="answer-on-home"]')).toHaveCount(0);
  await pictures(page, "task-issue-on-record", record);
  await record.getByRole("button", { name: /Keep it until it is closed/ }).click();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "answer_decision").map((message: any) => message.decision_id))).toEqual(["d1"]);
});

// issue-window-sole-work-surface FR-075, FR-078.
test("a task says what came of a queue change and leads to what removes each reason", async ({ page }) => {
  await confirm(page, [3]);
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 3 }, state: "queued", start_waits: [
    { code: "auto_start_stopped", message: "Tasks do not start by themselves, because Run automatically is off." },
    { code: "tool_sign_in", message: "Sign in to the tool again. Its sign-in or key is missing or expired." },
    { code: "slots_full", message: "All 2 places are in use." }] }]));
  const detail = await openTask(page, 3);
  const help = detail.locator(".issue-place__help");
  await expect(help.getByRole("switch", { name: "Run automatically" })).toBeVisible();
  await expect(help.getByRole("button", { name: "Open Tools and accounts" })).toBeVisible();
  await expect(help.getByRole("button", { name: "Change Tasks at once" })).toBeVisible();
  await page.evaluate(() => (window as any).__queueEvent({ kind: "issue_monitor_queue_result", operation: "push", issue_numbers: [3], error: "not added.",
    held: [{ issue_number: 3, machine: "studio", until: "2026-12-26T15:00:00Z", working: false }] }));
  await expect(detail.locator(".issue-queue-feedback")).toHaveText("Not added. Issue #3 is in the queue of studio.");
  await expect(detail.getByRole("button", { name: "Add here anyway", exact: true })).toBeVisible();
  await pictures(page, "task-issue-ways-out", help);
});

// issue-window-sole-work-surface FR-077.
test("the tasks that did not go on after gwt was opened again stand first", async ({ page }) => {
  await page.evaluate(() => {
    const fixture = window as any, tab = fixture.__queueWorkspace.tabs[0].workspace;
    fixture.__queueActivity([]);
    const stopped = (number: number) => ({ id: `tab-queue::left-${number}`, session_id: `left-${number}`, title: `Agent ${number}`, preset: "agent", agent_id: "codex", linked_issue_number: number,
      geometry: { x: 80, y: 80, width: 900, height: 600 }, z_index: 2, status: "stopped", persist: true, minimized: false, maximized: false, placement: { kind: "canvas" } });
    tab.windows.push(stopped(1), stopped(2));
    tab.not_resumed = [{ session_id: "left-1", reason: "too_old", message: "This agent had not worked for a long time.", at: "2026-12-26T01:00:00Z" },
      { session_id: "left-2", reason: "place_missing", message: "The folder this agent worked in no longer exists.", at: "2026-12-26T01:00:00Z" }];
    fixture.__queueEvent({ kind: "workspace_state", workspace: fixture.__queueWorkspace });
  });
  const left = page.locator('[data-task-section="not-resumed"]');
  await expect(left.locator("h2")).toHaveText("2 tasks did not go on when gwt was opened again");
  await expect(left.locator('[data-not-resumed="1"]').getByRole("button")).toHaveText(["Resume", "Put it back in the queue", "Open"]);
  await expect(left.locator('[data-not-resumed="2"]').getByRole("button")).toHaveText(["Put it back in the queue", "Open"]);
  await pictures(page, "tasks-not-resumed", left);
});

// issue-window-sole-work-surface FR-080.
test("while the tasks are read their shape stands there, and a failed read can be tried again", async ({ page }) => {
  const status = page.locator('.tasks-screen > .task-note[role="status"]');
  await expect(status).toHaveText("Reading the tasks…");
  await expect(page.locator('[data-issue-list-filter="open"]')).toHaveText("All —");
  await pictures(page, "tasks-reading", page.locator(".task-unread"));
  await page.evaluate(() => (window as any).__queueLoadError());
  const again = page.locator('[data-action="load-again"]');
  await expect(again).toBeVisible();
  await pictures(page, "tasks-not-read", again);
  await again.click();
  await expect(status).toBeVisible();
});

test("T-7a: the states of a task explain themselves with keyboard focus and hover", async ({ page }) => {
  const popup = page.locator('.issue-control-explanation[id^="issue-control-explanation-"][role="tooltip"]');
  const controlMessages = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) =>
    message.kind.startsWith("set_issue_monitor_") || message.kind.startsWith("issue_monitor_queue_")
      || message.kind === "update_viewport"));
  const before = await controlMessages();
  const detail = await openTask(page, 4);
  await page.mouse.move(1590, 1090);
  const badge = detail.locator(".issue-detail-status .knowledge-row-badge");
  await badge.focus();
  await expect(popup).toBeVisible();
  await expect(popup).toHaveText(await badge.getAttribute("aria-description") as string);
  await expect(badge).toHaveAttribute("aria-describedby", await popup.getAttribute("id") as string);
  await page.screenshot({ path: test.info().outputPath("task-state-explanation.png") });
  await page.locator("#op-notifications-button").focus();
  await expect(popup).not.toBeVisible();
  await badge.hover();
  await expect(popup).toBeVisible();
  const box = (await popup.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.y).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(1600);
  expect(box.y + box.height).toBeLessThanOrEqual(1100);
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await expect(popup, "the explanation stays while it is read").toBeVisible();
  await page.mouse.move(1590, 1090);
  await expect(popup).not.toBeVisible();

  const source = detail.locator(".issue-detail-provenance");
  await source.focus();
  await expect(popup).toContainText("An earlier version of gwt added this issue");
  await page.evaluate(() => (window as any).__queueRefreshDetail());
  await expect(page.locator(".issue-detail-title")).toHaveText("Refreshed issue");
  await expect(source).toBeFocused();
  expect(await controlMessages()).toEqual(before);

  await openTask(page, 5);
  for (const selector of [".issue-detail-status .knowledge-row-badge", ".issue-split-pair .knowledge-row-badge"]) {
    if (selector.startsWith(".issue-split")) await openView(page, '[data-issue-view="split"]');
    const state = page.locator(selector);
    await state.focus();
    await expect(state).toBeFocused();
    await expect(popup).toHaveText("The agent is working on this issue.");
    await page.locator("#op-notifications-button").focus();
    await page.mouse.move(1590, 1090);
    await expect(popup).not.toBeVisible();
  }
});


test("Issues list bursts render once and a hidden page still updates", async ({ page }) => {
  // The list can mount before its independently delivered live census.
  // Freeze rendering only after that initial authoritative snapshot is applied.
  await expect(inGroup(page, "active", 5)).toHaveCount(1);
  const result = await page.evaluate(async () => {
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    const originalRaf = window.requestAnimationFrame;
    const originalCancel = window.cancelAnimationFrame;
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0;
    window.requestAnimationFrame = run => { frames.set(++next, run); return next; };
    window.cancelAnimationFrame = id => { frames.delete(id); };
    const inject = (detail: unknown) => window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail }));
    const row = document.querySelector('.knowledge-row[data-issue-number="3"]')!;
    const observer = new MutationObserver(() => {});
    observer.observe(row, { childList: true, subtree: true });
    const reasons = () => observer.takeRecords().flatMap(record => [...record.addedNodes])
      .filter(node => node instanceof Element && (node.matches('[data-key="reason"]') || node.querySelector('[data-key="reason"]'))).length;
    try {
      for (let index = 0; index < 50; index++) {
        inject({ kind: "issue_monitor_status", status: { queue_len: index } });
        inject({ kind: "issue_monitor_inbox", items: [{ issue: { number: 3 }, state: "queued", exclusion_reason: `Attempt ${index}` }] });
      }
      const before = reasons();
      for (const run of [...frames.values()]) run(performance.now());
      return { before, after: reasons(), text: row.querySelector('[data-key="reason"]')?.textContent };
    } finally {
      observer.disconnect();
      window.requestAnimationFrame = originalRaf;
      window.cancelAnimationFrame = originalCancel;
    }
  });
  expect(result, "the burst renders the latest facts exactly once").toEqual({ before: 0, after: 1, text: "Attempt 49" });
  const select = row(page, 3).locator(".knowledge-row-select");
  await select.focus();
  await page.evaluate(() => {
    (window as any).__imframeRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "issue_monitor_inbox", items: [{ issue: { number: 3 }, state: "queued", exclusion_reason: "Read while hidden" }],
    } }));
  });
  try {
    await expect(reasonOf(page, 3)).toHaveText("Read while hidden", { timeout: 1000 });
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
  await expect(stateOf(page, 5)).toHaveText("Running");
  const result = await page.evaluate(async () => {
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    const originalRaf = window.requestAnimationFrame;
    const originalCancel = window.cancelAnimationFrame;
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0;
    window.requestAnimationFrame = run => { frames.set(++next, run); return next; };
    window.cancelAnimationFrame = id => { frames.delete(id); };
    const state = document.querySelector('.knowledge-row[data-issue-number="5"] .task-row__state')!;
    const observer = new MutationObserver(() => {});
    observer.observe(state, { childList: true, characterData: true, subtree: true });
    try {
      for (let index = 0; index < 50; index++) window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
        detail: { kind: "terminal_status", id: "tab-queue::agent-5", status: index % 2 ? "idle" : "running" },
      }));
      const before = observer.takeRecords().length;
      for (const run of [...frames.values()]) run(performance.now());
      // The words alone: the mark beside them comes and goes in the same drawing.
      const after = observer.takeRecords().filter(record => record.type === "characterData").length;
      return { before, after, text: state.textContent };
    } finally {
      observer.disconnect();
      window.requestAnimationFrame = originalRaf;
      window.cancelAnimationFrame = originalCancel;
    }
  });
  expect(result).toEqual({ before: 0, after: 1, text: "Idle" });
  await page.evaluate(() => {
    (window as any).__icframeRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "terminal_status", id: "tab-queue::agent-5", status: "running" },
    }));
  });
  try {
    await expect(stateOf(page, 5)).toHaveText("Running", { timeout: 1000 });
    await openTask(page, 5);
  } finally {
    await page.evaluate(() => {
      window.requestAnimationFrame = (window as any).__icframeRaf;
      delete (window as any).__icframeRaf;
      delete (document as any).visibilityState;
    });
  }
});

test("a workspace reply during a press keeps the pressed row, and closing the detail returns to it", async ({page}) => {
  const select = row(page, 3).locator(".knowledge-row-select");
  await page.evaluate(() => (window as any).__queueFocusResponse());
  await select.hover();
  const pressedRow = await select.elementHandle();
  await page.mouse.down();
  await page.evaluate(() => (window as any).__queueFocusResponse());
  expect(await pressedRow!.evaluate(node => node.isConnected), "focus response preserves the pressed row").toBe(true);
  await page.mouse.up();
  const detail = page.locator(".knowledge-detail-pane");
  await expect(detail.getByText("Description for #3", {exact:true})).toBeVisible();
  await detail.locator('[data-action="close-issue-preview"]').click();
  await expect(select).toBeFocused();
});

// SPEC issue-window-sole-work-surface FR-059..FR-063.
// SPEC issue-window-sole-work-surface FR-065, FR-066 (AC-060, AC-061).
test("finished tasks and results are read when they are chosen and fit every width", async ({ page }, info) => {
  await reportPm(page, false);
  const screen = page.locator(".tasks-screen");
  await expect(page.locator('[data-issue-list-filter="open"]')).toHaveAttribute("aria-pressed", "true");
  for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    await page.mouse.move(0, 0);
    const shot = async (name: string) => {
      const path = info.outputPath(`tasks-${name}-${width}.png`);
      await page.screenshot({ path });
      await info.attach(`tasks-${name}-${width}`, { path, contentType: "image/png" });
      expect(await page.locator(".issue-bridge-root .knowledge-list-pane").evaluate(node => node.scrollWidth <= node.clientWidth),
        `${name} does not scroll sideways at ${width}px`).toBe(true);
    };
    await filterBy(page, "finished");
    const days = screen.locator("[data-finished-day]");
    await expect(days.locator("h2").first()).toHaveText("Today");
    await expect(days.first().locator(".knowledge-row-number")).toHaveText(["#41", "#40"]);
    await expect(days.first().locator(".knowledge-row small").first()).toContainText("Claude Code · opus-5.2");
    await expect(days.nth(1).locator(".knowledge-row-title")).toHaveText("Issue #38");
    await shot("finished");
    await chooseInViewsMenu(screen, '[data-issue-view="results"]');
    const table = screen.locator(".work-results table");
    await expect(table.locator("td > b")).toHaveText(["Design", "Implementation", "Implementation", "Bug fix"]);
    await expect(table.locator("tbody tr").nth(1)).toContainText("Level 2");
    await shot("results");
    await screen.getByRole("button", { name: "← Tasks", exact: true }).click();
    await expect(days.first()).toBeVisible();
  }
  await screen.getByRole("searchbox", { name: "Find a task" }).fill("receipt");
  await expect(screen.locator("[data-finished-number]")).toHaveCount(1);
  await filterBy(page, "open");
  await expect(screen.locator("[data-finished-number]")).toHaveCount(0);
});

test("the Tasks screen shows every open task under its theme and fits every width", async ({ page }, info) => {
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__queueSetEntries([
      { number: 70, title: "Monthly report", state: "open", labels: ["gwt-theme"] },
      { number: 71, title: "Faster start", state: "open", labels: ["gwt-theme"] },
      { number: 72, title: "First release", state: "open", labels: ["gwt-theme"] },
      { number: 11, title: "Choose the export format", state: "open", labels: ["design"] },
      { number: 12, title: "Import fails for large files with a title that is long enough to be cut on one line, whatever the width of the page is", state: "open", labels: ["bug"] },
      { number: 5, title: "Running issue", state: "open", labels: [] },
      { number: 13, title: "Waits for another terminal", state: "open", labels: [] },
      { number: 3, title: "Queued first", state: "open", labels: [], is_spec: true },
      { number: 4, title: "Queued second", state: "open", labels: [] },
      ...Array.from({ length: 6 }, (_, index) => ({ number: 20 + index, title: `Not queued yet ${index + 1}`, state: "open", labels: [] })),
      { number: 6, title: "Completed issue", state: "closed", labels: [] },
    ]);
    fixture.__queueStatus({ enabled: true, state: "active", active_count: 1, max_active_agents: 3 });
    fixture.__queueInbox([
      { issue: { number: 11, state: "open" }, state: "needs_human", error_message: "Which format should the export use?" },
      { issue: { number: 12, state: "open" }, state: "launch_failed", error_message: "Launch timed out: no window was created within 120s" },
      { issue: { number: 13, state: "open" }, state: "blocked_by_claim" },
    ]);
  });
  await reportPm(page, false);
  const sections = page.locator(".task-section");
  await expect(sections.locator("h2")).toHaveText(["Monthly report", "Faster start", "First release", "Tasks without a theme"]);
  await expect(sections.nth(0).locator(".knowledge-row")).toHaveCount(4);
  await expect(sections.nth(0).locator(".task-tally")).toContainText("1 of 5 tasks finished");
  await expect(sections.nth(2), "a finished theme is folded").toContainText("Almost done");
  await expect(sections.nth(2).locator(".task-section__fold")).toHaveAttribute("aria-expanded", "false");
  await expect(row(page, 70), "a theme is no task").toHaveCount(0);
  await expect(page.locator("[data-issue-list-filter]")).toHaveText(["All 12", "Active 4", "Queued 2", "Not queued 6", "Finished"]);
  await expect(page.locator('.task-run [data-count="done-today"]')).toHaveText("2");
  await expect(page.locator('[data-role="run-note"]')).toHaveText("Tasks start in the PM's order as places open.");
  await expect(stateOf(page, 11)).toHaveText("Stuck");
  await expect(reasonOf(page, 11)).toHaveText("Which format should the export use?");
  await page.mouse.move(1590, 1090);
  for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    await page.mouse.move(0, 0);
    const shot = async (name: string) => {
      const path = info.outputPath(`tasks-${name}-${width}.png`);
      await page.screenshot({ path });
      await info.attach(`tasks-${name}-${width}`, { path, contentType: "image/png" });
      expect(await page.locator(".issue-bridge-root .knowledge-list-pane").evaluate(node => node.scrollWidth <= node.clientWidth),
        `${name} does not scroll sideways at ${width}px`).toBe(true);
    };
    await expect(row(page, 11)).toBeVisible();
    await shot("themes");
    expect(await page.locator(".knowledge-row:visible").evaluateAll(rows => rows.filter(node => {
      const text = node.querySelector(".task-row__text")!.getBoundingClientRect(), state = node.querySelector(".task-row__state")!.getBoundingClientRect();
      return text.right > state.left + 0.5 && text.bottom > state.top + 0.5 && text.top < state.bottom - 0.5;
    }).map(node => (node as HTMLElement).dataset.issueNumber)), `the state covers no row's text at ${width}px`).toEqual([]);
    await filterBy(page, "waiting");
    await row(page, 4).getByRole("checkbox").check();
    await expect(row(page, 3)).toContainText("Monthly report");
    await shot("queue");
    await page.locator('[data-action="bulk-clear"]').click();
    await filterBy(page, "open");
    await openTaskIssue(page.locator(".surface-knowledge"), 12);
    const failure = page.locator(".issue-detail-failure");
    await expect(failure).toContainText("What happened");
    await expect(failure).toContainText("Return the issue to the queue to try again.");
    await shot("detail");
    await page.locator('.knowledge-detail-pane [data-action="close-issue-preview"]').click();
  }
});

test("Run automatically stops and starts the project from the Tasks screen", async ({ page }) => {
  const run = page.locator(".task-run").getByRole("switch", { name: "Run automatically" });
  const pm = (paused: boolean) => pmStatus(page, paused);
  const sent = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "set_project_autonomy"));
  const report = (enabled: boolean) => page.evaluate(([enabled, event]) => {
    (window as any).__queueStatus({ enabled, active_count: 0 }); (window as any).__queueEvent(event);
  }, [enabled, pm(!enabled)] as const);
  await report(true);
  await expect(run).toHaveAttribute("aria-checked", "true");
  await run.click();
  const dialog = page.getByRole("dialog", { name: "Stop this project?" });
  await dialog.getByRole("button", { name: "Stop project" }).click();
  expect(await sent()).toEqual([{ kind: "set_project_autonomy", running: false }]);
  await expect(run, "the switch waits for the server").toHaveAttribute("aria-checked", "true");
  await report(false);
  await expect(run).toHaveAttribute("aria-checked", "false");
  await expect(page.locator('[data-role="run-note"]')).toHaveText("Stopped. Turn it on, and the queue goes on from the top.");
  await run.click();
  await expect.poll(async () => (await sent()).at(-1)).toEqual({ kind: "set_project_autonomy", running: true });
});

// SPEC issue-window-sole-work-surface FR-070 / FR-071 (AC-068).
for (const width of [1440, 390]) {
  test(`a task outside the queue has one way in, and says task at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 900 });
    await page.evaluate(() => {
      const fixture = window as any;
      fixture.__queueSetEntries([1, 2, 3].map(number => ({ number, title: `Report ${number}`, state: "open", labels: [], related_work_refs: [] })));
      fixture.__queueConfirm([1, 2], {});
    });
    const detail = page.locator(".knowledge-detail-pane");
    // The task leaves the queue on the list first: a press before that is on a row that moves.
    await expect(inGroup(page, "backlog", 3)).toContainText("Report 3");
    await openTaskIssue(page.locator(".surface-knowledge"), 3);
    await expect(detail.locator('[data-action="queue-push"]')).toHaveCount(1);
    await expect(detail.getByRole("button", { name: "Add to queue task #3", exact: true })).toBeVisible();
    await expect(detail.locator('[data-operation="priority"]')).toContainText("Not in the launch queue");
    await expect(detail.locator('[data-operation="priority"] button')).toHaveCount(0);
    await page.screenshot({ path: info.outputPath(`task-one-add-to-queue-${width}.png`) });
    await detail.getByRole("button", { name: "‹ Tasks" }).click();
    await openTaskIssue(page.locator(".surface-knowledge"), 2);
    await expect(detail.locator('[data-action="move-to-top"]')).toHaveCount(1);
    await page.screenshot({ path: info.outputPath(`task-one-move-to-top-${width}.png`) });
  });
}

// SPEC issue-window-sole-work-surface FR-072 (AC-069).
for (const width of [1440, 390]) {
  test(`a task that has not started takes a note for its agent at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 900 });
    const detail = page.locator(".knowledge-detail-pane");
    await openTaskIssue(page.locator(".surface-knowledge"), 3);
    const asked = (kind: string) => page.evaluate(kind => (window as any).__queueMessages.filter((message: any) => message.kind === kind).at(-1), kind);
    const answer = (request: any, note?: object) => page.evaluate(event => (window as any).__queueEvent(event),
      { kind: "start_note", request_id: request.request_id, issue_number: 3, ...(note ? { note } : {}) });
    await expect.poll(() => asked("load_start_note")).toMatchObject({ issue_number: 3 });
    await answer(await asked("load_start_note"));
    await detail.getByText("Leave a note for the agent").click();
    const field = detail.getByLabel("Note for the agent that starts on task #3");
    await field.fill("Keep the old keyboard shortcut. The sales team uses it every day.");
    await page.screenshot({ path: info.outputPath(`task-start-note-draft-${width}.png`) });
    await detail.getByRole("button", { name: "Save note" }).click();
    const save = await asked("save_start_note");
    expect(save).toMatchObject({ issue_number: 3, text: "Keep the old keyboard shortcut. The sales team uses it every day." });
    await answer(save, { text: save.text, written_at: "2026-12-26T05:00:00Z" });
    await expect(detail.getByRole("button", { name: "Saved" })).toBeDisabled();
    await expect(field).toHaveValue(save.text);
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    await page.screenshot({ path: info.outputPath(`task-start-note-saved-${width}.png`) });
  });
}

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
  await openTaskIssue(page.locator(".surface-knowledge"), 3);
  await detail.getByRole("button", { name: "Rename task #3" }).click();
  await detail.getByLabel("Title of task #3").fill("Export the report as CSV");
  await detail.getByRole("button", { name: "Save", exact: true }).click();
  await expect(detail.locator(".issue-detail-title")).toHaveText("Export the report as CSV");
  await expect(row(page, 3)).toContainText("Export the report as CSV");

  const comments = detail.locator(".issue-comment");
  await expect(comments).toHaveCount(2);
  await expect(comments.nth(0)).toContainText("mona");
  await expect(comments.nth(1)).not.toHaveAttribute("open", "");
  await detail.getByLabel("Comment on task #3").fill("CSV is fine.");
  await detail.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(comments).toHaveCount(3);
  await expect(detail.getByLabel("Comment on task #3")).toHaveValue("");

  await detail.getByRole("button", { name: "Close task", exact: true }).click();
  await expect(detail.getByRole("button", { name: "Cancel", exact: true })).toBeFocused();
  await detail.getByRole("button", { name: "Close as finished" }).click();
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
  await expect(detail.getByRole("button", { name: "Close task", exact: true })).toHaveCount(0);
});

test("selected tasks are moved from the bar", async ({ page }) => {
  await filterBy(page, "unqueued");
  for (const number of [1, 2]) await row(page, number).getByRole("checkbox").check();
  const bar = page.getByRole("toolbar", { name: "Selected tasks" });
  await expect(bar).toContainText("2 selected");
  await bar.getByRole("button", { name: "Add to queue" }).click();
  await expect.poll(() => messages(page)).toEqual([{ kind: "issue_monitor_queue_push", issue_numbers: [1, 2] }]);
  await expect(group(page, "backlog")).toHaveCount(2);
  await confirm(page, [3, 4, 1, 2]);
  await filterBy(page, "waiting");
  await expect(group(page, "queued")).toHaveCount(4);
  await row(page, 2).getByRole("checkbox").check();
  await bar.getByRole("button", { name: "Clear" }).click();
  await expect(bar).toHaveCount(0);
  await expect(row(page, 2).getByRole("checkbox")).not.toBeChecked();
});

test("one sheet starts by hand, from the list and from a task (launch-wizard AC-127)", async ({ page }, info) => {
  const sheet = page.getByRole("dialog", { name: "Start by hand" });
  const started = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "start_by_hand"));
  const answer = () => page.evaluate(() => (window as any).__queueEvent({ kind: "start_by_hand_choices",
    request_id: (window as any).__queueMessages.findLast((message: any) => message.kind === "load_start_by_hand").request_id,
    tools: [{ tool: null, name: "gwt picks" }, { tool: "claude", name: "Claude Code" }], local_branches: ["feature/kept"], remote_branches: [], docker: false }));
  await page.locator('[data-action="start-by-hand"]').click();
  await answer();
  await expect(sheet.getByRole("combobox", { name: "Task", exact: true })).toHaveValue("3");
  await expect(sheet.getByLabel("Branch")).toContainText("feature/kept");
  // The one place of this project is taken.
  await expect(sheet).toContainText("One task already runs");
  await expect(sheet.getByRole("button", { name: "Start", exact: true })).toBeDisabled();
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 844 });
    expect(await sheet.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`start-by-hand-${width}.png`) });
  }
  await page.setViewportSize({ width: 1600, height: 1100 });
  await sheet.getByRole("button", { name: "Terminal only" }).click();
  await sheet.getByRole("button", { name: "Start", exact: true }).click();
  await expect.poll(started).toEqual([expect.objectContaining({ target: "terminal", issue_number: null, branch: null })]);
  const report = (wizard: unknown) => page.evaluate(state => (window as any).__queueEvent({ kind: "launch_wizard_state", wizard: state }), wizard);
  await report({ one_go: true, runtime_resolution_pending: true, runtime_resolution_message: "Looking at the branch" });
  await expect(sheet).toContainText("Looking at the branch");
  await report(null);
  await expect(sheet).toHaveCount(0);
  await expect(page.locator("#wizard-modal")).not.toHaveClass(/\bopen\b/);

  await act(page, 2, "launch-agent");
  await expect(sheet.getByRole("combobox", { name: "Task", exact: true })).toHaveValue("2");
  await page.keyboard.press("Escape");
  await expect(sheet).toHaveCount(0);
});

test("opening a task keeps issue body, acceptance and provenance in the place of the list", async ({page}) => {
  const detail=page.locator(".knowledge-detail-pane");
  for (const [number,source] of [[3,"Operator"],[4,"Earlier version"]] as const) {
    await openTaskIssue(page.locator(".surface-knowledge"), number);
    await expect(detail.getByText(`Description for #${number}`, {exact:true})).toBeVisible();
    await detail.locator(".knowledge-section").filter({hasText:"Acceptance criteria"}).locator("summary").click();
    await expect(detail.getByText(`AC-${number}: expected behavior`, {exact:true})).toBeVisible();
    await expect(detail.locator(".issue-detail-provenance")).toHaveText(`Queued by: ${source}`);
  }
  await expect(page.locator(".tasks-screen"), "the list waits behind it").toBeHidden();
});

test("a task's details say how it runs, and the PM is the one who changes it", async ({ page }) => {
  await openTaskIssue(page.locator(".surface-knowledge"), 3);
  const detail = page.locator(".knowledge-detail-pane"), run = detail.locator("[data-how-it-runs]");
  await expect(run.locator(".issue-detail-operation-value")).toHaveText(["Bug fix", "Level 3", "High"]);
  await expect(run.locator('[data-run-fact="account"]')).toContainText("The PM picked Codex");
  await expect(run.locator('[data-run-fact="level"]')).toContainText("The PM decided it");
  await expect(detail.getByRole("button", { name: /Settings/ })).toHaveCount(0);
  expect(await run.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await page.screenshot({ path: test.info().outputPath("task-how-it-runs.png") });
  await run.getByRole("button", { name: "See the results so far" }).click();
  await expect(page.locator(".work-results")).toBeVisible();
});

test("Issue #7645 shows a theme that arrives late and edits issue subtasks", async ({ page }) => {
  const detail = page.locator(".knowledge-detail-pane");
  await openTaskIssue(page.locator(".surface-knowledge"), 3);
  const parent = detail.locator(".task-theme");
  await expect(parent).toHaveCount(0);
  const title = detail.getByLabel("Subtask title");
  await title.fill("Verify the change");
  await expect.poll(() => page.evaluate(() => typeof (window as any).__queueShowTheme)).toBe("function");
  await page.evaluate(() => (window as any).__queueShowTheme());
  await expect(page.locator('[data-task-section="70"]').locator('.knowledge-row[data-issue-number="3"]')).toHaveCount(1);
  await expect(parent).toHaveText(/^Theme.+›$/);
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

test("the urgent mark and PM demotion preserve assignment provenance", async ({page}) => {
  await confirm(page, [3, 4, 1], { terminal_queue: [
    {number: 3, queued_by: "operator", priority: "urgent", priority_reason: "urgent", assigned_by: "alice", assigned_at: "2026-10-03T01:00:00Z"},
    {number: 4, queued_by: "auto-refill", priority: "normal", priority_reason: "normal"},
    {number: 1, queued_by: "operator", priority: "normal", priority_reason: "pm_demoted", assigned_by: "pm-session", assigned_at: "2026-10-03T02:00:00Z"},
  ]});
  await expect.poll(() => group(page, "queued").evaluateAll(rows => rows.map(row => row.getAttribute("data-issue-number")))).toEqual(["3", "4", "1"]);
  await expect(row(page, 4).locator('[data-key="queue-priority"]')).toHaveCount(0);
  for (const [number, label, actor] of [
    [3, "Urgent", "alice"],
    [1, "Normal · PM demoted", "pm-session"],
  ] as const) {
    const card = row(page, number);
    const priority = card.locator('[data-key="queue-priority"]');
    await expect(priority).toHaveText(label);
    await openTaskIssue(page.locator(".surface-knowledge"), number);
    await expect(page.locator(".issue-detail-priority")).toHaveText(`Priority: ${label}`);
    await expect(page.locator(".issue-detail-priority-assignment")).toContainText(`Set by ${actor} · `);
  }
});

test("bulk moves and reorder wait for confirmation, rejected changes retain cards", async ({ page }) => {
  await moveSelected(page,"Add to queue",1,2);
  await expect.poll(()=>messages(page)).toEqual([{kind:"issue_monitor_queue_push",issue_numbers:[1,2]}]);
  await expect(inGroup(page, "backlog", 1)).toHaveCount(1);
  await page.evaluate(() => (window as any).__queueEvent({kind:"issue_monitor_queue_result",
    operation:"push",issue_numbers:[1,2],error:null}));
  await expect(page.locator(".issue-queue-feedback")).toHaveText("Task #1, Task #2: added to the queue.");
  await confirm(page,[3,4,1,2]);
  await expect(group(page, "queued")).toHaveCount(4);
  await expect(row(page,2)).not.toHaveAttribute("draggable");
  await act(page, 2, "move-up");
  await expect.poll(async()=>(await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_move",issue_number:2,position:2});
  await expect(group(page, "queued").first()).toHaveAttribute("data-issue-number","3");
  await confirm(page,[2,3,4,1]);
  await expect(group(page, "queued").first()).toHaveAttribute("data-issue-number","2");
  await moveSelected(page,"Remove from queue",2);
  await expect.poll(async()=>(await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_remove",issue_numbers:[2]});
  await page.evaluate(() => (window as any).__queueEvent({kind:"issue_monitor_queue_result",
    operation:"remove",issue_numbers:[2],error:null}));
  await confirm(page,[3,4,1]);
  await expect(page.locator(".issue-queue-feedback")).toHaveText("Task #2: removed from the queue.");
  await expect(inGroup(page, "backlog", 2)).toHaveCount(1);
  await moveSelected(page,"Add to queue",2);
  await page.evaluate(() => (window as any).__queueEvent({kind:"issue_monitor_queue_result",
    operation:"push",issue_numbers:[2],error:"Queue change rejected: queue is unavailable"}));
  await expect(inGroup(page, "backlog", 2)).toHaveCount(1);
  await expect(page.locator(".issue-queue-feedback")).toHaveText("Task #2: Queue change rejected: queue is unavailable");
  await confirm(page,[3,4,1]);
  await expect(page.locator(".issue-queue-feedback")).toContainText("queue is unavailable");
});

// issue-auto-improve-monitor FR-256.
test("a task in the queue of another computer is added here only when asked again", async ({ page }) => {
  await moveSelected(page,"Add to queue",1,2);
  await page.evaluate(() => (window as any).__queueEvent({kind:"issue_monitor_queue_result",operation:"push",issue_numbers:[1,2],
    error:"not added.",held:[{issue_number:1,machine:"studio-with-a-long-name.local",until:"2026-12-26T15:00:00Z",working:false},
      {issue_number:2,machine:"laptop",until:"2026-12-26T10:00:00Z",working:true}]}));
  await expect(page.locator(".issue-queue-feedback"))
    .toHaveText("Not added. Issue #1 is in the queue of studio-with-a-long-name.local. laptop is working on Issue #2.");
  const anyway = page.getByRole("button",{name:"Add here anyway",exact:true});
  for (const [width,height] of [[1440,900],[390,844]] as const) {
    await page.setViewportSize({width,height});
    await expect(anyway).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
    const path = test.info().outputPath(`queue-held-elsewhere-${width}.png`);
    await page.screenshot({path});
    await test.info().attach(`queue-held-elsewhere-${width}`,{path,contentType:"image/png"});
  }
  await anyway.click();
  await expect.poll(async()=>(await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_push",issue_numbers:[1],force:true});
  await expect(anyway).toHaveCount(0);
});

// issue-auto-improve-monitor FR-167.
test("tasks queued under an earlier computer name are moved here on request", async ({ page }) => {
  await page.evaluate(() => (window as any).__queueStatus({ terminal_queue: [], queue_len: 0,
    queued_under_other_names: [{ name: "old-mac-with-a-long-name", issue_numbers: [1, 2, 3] }] }));
  const note = page.locator('[data-other-name="old-mac-with-a-long-name"]');
  await expect(note).toContainText("3 tasks are queued under another computer name");
  for (const [width,height] of [[1440,900],[390,844]] as const) {
    await page.setViewportSize({width,height});
    await expect(note).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
    const path = test.info().outputPath(`queue-other-name-${width}.png`);
    await page.screenshot({path});
    await test.info().attach(`queue-other-name-${width}`,{path,contentType:"image/png"});
  }
  await note.getByRole("button",{name:"Move them to this computer",exact:true}).click();
  await expect.poll(async()=>(await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_adopt",terminal:"old-mac-with-a-long-name"});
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
  await expect(row(page, 7)).toContainText(reason);
  await page.evaluate(() => (window as any).__queueInbox([
    { issue: { number: 7 }, state: "hold_excluded", exclusion_reason: "hold label: hold" },
  ]));
  const staleReason = "This exclusion was reported by an older monitor. Refresh to confirm queue membership.";
  await expect(row(page, 7)).toContainText(staleReason);
  await expect(row(page, 7)).not.toContainText("hold label: hold");
  await page.evaluate(() => (window as any).__queueInbox([{ issue: { number: 7 }, state: "hold_excluded" }]));
  await expect(row(page, 7)).toContainText("Source trust review is required before automatic launches.");
  await expect(row(page, 7)).not.toContainText(/On hold|Unknown/);

  await expect(stateOf(page, 1)).toHaveText("Not queued");
  await expect(stateOf(page, 3)).toHaveText("Queued · 1");
  await moveSelected(page, "Add to queue", 1);
  await expect.poll(async () => (await messages(page)).at(-1)).toEqual({ kind: "issue_monitor_queue_push", issue_numbers: [1] });
  await confirm(page, [3, 1]);
  await expect(inGroup(page, "queued", 1)).toBeVisible();
  await expect(stateOf(page, 1)).toHaveText("Queued · 2");
  await moveSelected(page, "Remove from queue", 3);
  await expect.poll(async () => (await messages(page)).at(-1)).toEqual({ kind: "issue_monitor_queue_remove", issue_numbers: [3] });
  await confirm(page, [1]);
  await expect(inGroup(page, "backlog", 3)).toBeVisible();
  await expect(stateOf(page, 3)).toHaveText("Not queued");
});

test("Issue #7988: the switch sends nothing until the first status confirms its value", async ({ page }) => {
  const run = page.locator(".task-run").getByRole("switch", { name: "Run automatically" });
  const sent = () => page.evaluate(() => (window as any).__queueMessages.filter((message: any) => message.kind === "set_project_autonomy"));
  await expect(page.locator('[data-role="run-note"]')).toHaveText("Waiting for the state of this project.");
  await expect(run).toBeDisabled();
  expect(await sent()).toEqual([]);
  await reportPm(page, true);
  await expect(run).toBeDisabled();
  await page.evaluate(() => (window as any).__queueStatus({ active_count: 0 }));
  await expect(run).toBeEnabled();
});

test("live launched state survives stale cache and retains full queue positions", async ({ page }) => {
  await confirm(page, [99, 3, 4]);
  await page.evaluate(() => (window as any).__queueActivity([{window_id:"tab-queue::agent-3",session_id:"session-3",
    runtime_incarnation:1,issue_number:3,is_pm:false}]));
  await page.evaluate(() => (window as any).__queueInbox([{issue:{number:3},state:"launched"}]));
  await expect(inGroup(page, "queued", 3)).toHaveCount(0);
  await expect(inGroup(page, "active", 3)).toBeVisible();
  await expect.poll(() => page.evaluate(() => (window as any).__queueMessages.filter((message:any) =>
    message.kind === "load_knowledge_bridge").length)).toBeGreaterThan(1);
  await expect(inGroup(page, "active", 3)).toBeVisible();
  await act(page, 4, "move-up");
  await expect.poll(async () => (await messages(page)).at(-1)).toEqual({kind:"issue_monitor_queue_move",issue_number:4,position:1});
});

test("an unfocused Issue window reflects a launch while animation frames are suspended", async ({ page }, info) => {
  // The reader is on a control of the header, not in the Issue window.
  await page.locator("#close-project-button").focus();
  await expect(page.locator("#close-project-button")).toBeFocused();
  const elapsed = await page.evaluate(async () => {
    const scheduleFrame = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    const start = performance.now();
    const rendered = new Promise<number>(resolve => {
      const observer = new MutationObserver(() => {
        if (!document.querySelector('[data-group="active"][data-issue-number="3"]')) return;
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
  await expect(page.locator("#close-project-button")).toBeFocused();
  await expect(inGroup(page, "queued", 3)).toHaveCount(0);
});

async function installBackend(page: Page, { includeAgent = false, observeSkipped = false, inboxFirst = false, narrowSettings = false, includeTheme = false, manyThemes = false, holdMonitorStatus = false, holdEntries = false } = {}) {
  const projectKey=new URL(liveUrl||APP_URL).pathname.split("/")[2];
  await page.addInitScript(({projectKey, includeAgent, observeSkipped, inboxFirst, narrowSettings, includeTheme, manyThemes, holdMonitorStatus, holdEntries})=>{
    const fixture=window as any;
    fixture.__queueMessages=[];
    const status:any={enabled:false,state:"disabled",active_count:1,max_active_agents:1,
      max_active_agents_mode:"auto",max_active_agents_override:null,
      launch_profile_source:"saved",launch_profile_summary:"Fixture agent",
      terminal_queue:[{number:3,queued_by:"operator"},{number:4,queued_by:"auto-refill"}],queue_len:2};
    let activityRevision = 0;
    let liveAgents = [{ window_id: "tab-queue::agent-5", session_id: "agent-5-session",
      runtime_incarnation: 1, issue_number: 5, is_pm: false }];
    const activity = () => ({ project_key: projectKey, host_id: "fixture-host",
      observed_at: new Date(1792840000000 + activityRevision++).toISOString(), agents: liveAgents });
    const entries=[
      {number:1,title:"First backlog issue",...(observeSkipped ? {labels:["gwt-queued"],monitor_state:"skipped",
        exclusion_reason:"not selected in this terminal queue"} : {})},{number:2,title:"Second backlog issue"},
      {number:3,title:"Operator queued issue",monitor_state:"queued",queue_position:1,queued_by:"operator"},
      {number:4,title:"Issue queued by an earlier version",monitor_state:"queued",queue_position:2,queued_by:"auto-refill"},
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
        else if(message.kind==="agent_roster") {
          this.emit({kind:"agent_roster",roster:{project_key:projectKey,revision:1,capacity:1,members:[
            {agent_member_id:"queue-member",name:"Aster",agent_id:"codex",provider:"codex",enabled:true,assignment:null}
          ],past_contributors:[],by_session:{}}});
        }
        else if(message.kind==="list_issue_monitor") {
          if (!holdMonitorStatus) this.emit({kind:"issue_monitor_status",status});
          if (inboxFirst) this.emit({kind:"issue_monitor_inbox",items:entries.map(issue=>({issue,
            state:issue.number===5?"launched":issue.number===6?"released":"queued"}))});
        }
        else if(["load_knowledge_bridge","search_knowledge_bridge"].includes(message.kind)) {
          fixture.__queueLoad={id:message.id,knowledge_kind:"issue",request_id:message.request_id};
          if (message.kind==="load_knowledge_bridge") fixture.__queueBaseLoad=fixture.__queueLoad;
          if (!inboxFirst && !holdEntries) this.emit({kind:"knowledge_entries",...fixture.__queueLoad,entries,selected_number:null,refresh_enabled:true});
        }
        else if(message.kind==="load_finished_work") {
          const at = (days:number, hour:number) => { const day = new Date(); day.setDate(day.getDate() - days); day.setHours(hour, 5, 0, 0); return day.toISOString(); };
          const work = (kind:string, level:string, model:string, tool:string, done:number, first_try:number, sent_back:number, median_minutes:number) =>
            ({kind,level,model,tool,started:done+1,done,first_try,sent_back,raised:sent_back,gave_up:0,median_minutes});
          this.emit({kind:"finished_work",request_id:message.request_id,finished:[
            {issue_number:41,title:"Read the invoice files in the new format with a title that is long enough to be cut on one line, whatever the width of the page is",tool:"claude",model:"opus-5.2",landed_at:at(0,1),minutes:95},
            {issue_number:40,title:"Send the receipt again when the first try fails",tool:"codex",model:"gpt-6.1-sol",landed_at:at(0,0),minutes:18},
            {issue_number:38,title:null,tool:"codex",model:null,landed_at:at(1,20),minutes:null},
            {issue_number:31,title:"Choose the page size",tool:"claude",model:"haiku-5.1",landed_at:at(6,9),minutes:7}],
            rows:[work("implementation","level_1","haiku-5.1","claude",14,11,2,12), work("implementation","level_2","gpt-6.1-sol","codex",9,7,1,34),
              work("bug_fix","level_1","haiku-5.1","claude",6,3,3,21), work("design","level_3","opus-5.2","claude",3,3,0,95)]});
        } else if(message.kind==="load_themes") {
          const theme = (number:number, title:string, issues_total:number, issues_completed:number, issues:number[]) => ({number,title,
            url:`https://github.com/example/repo/issues/${number}`,issues_total,issues_completed,issues:issues.map(number=>({number,in_repository:true}))});
          if (manyThemes) { this.emit({kind:"themes",request_id:message.request_id,view:{completed_today:2,themes:[
            theme(70,"Monthly report",5,1,[11,12,5,3]), theme(71,"Faster start",2,0,[13,4]), theme(72,"First release",3,3,[])]}}); return; }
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
          fixture.__queueLastDetail={kind:"knowledge_detail",id:message.id,knowledge_kind:"issue",request_id:message.request_id,detail:{number:message.number,title:entries.find(e=>e.number===message.number)?.title,state:message.number===6?"closed":"open",labels:[],sections:[{title:"Description",body:`Description for #${message.number}`,body_html:`<p>Description for #${message.number}</p>`},{title:"Acceptance criteria",body:`AC-${message.number}: expected behavior`,body_html:`<p>AC-${message.number}: expected behavior</p>`}],related_works:[],work:{kind:"bug_fix",level:"level_3",reasoning:"high",tool:"codex",level_decided:true,reasoning_decided:false,decided_by:"pm",decided_at:"2026-12-26T01:00:00Z"}}};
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
  },{projectKey, includeAgent, observeSkipped, inboxFirst, narrowSettings, includeTheme, manyThemes, holdMonitorStatus, holdEntries});
}
