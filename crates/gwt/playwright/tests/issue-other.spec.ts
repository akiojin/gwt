import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { expectTraceNotice } from "./_helpers/notices";
import { chooseInViewsMenu, openTaskIssue } from "./_helpers/tasks-screen";

// SPEC #3885 Phase 3: deterministic protocol data, real Chromium and checkout assets.
// A browser-check Project URL uses the isolated binary's assets; without one the
// shared embedded frontend fixture serves this checkout for local development.
const errors = new WeakMap<Page, string[]>();
const configuredUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;
// A browser-check URL may point at the Hub; these fixtures exercise Project assets.
const liveUrl = configuredUrl
  ? new URL(new URL(configuredUrl).pathname === "/" ? new URL(APP_URL).pathname : new URL(configuredUrl).pathname, configuredUrl).toString()
  : undefined;

test.use({ viewport: { width: 1600, height: 1100 } });
test.beforeEach(async ({ page }, info) => {
  const captured: string[] = [];
  errors.set(page, captured);
  page.on("pageerror", (error) => captured.push(String(error)));
  page.on("console", (message) => {
    if (message.type() === "error") captured.push(message.text());
  });
  await page.addInitScript((theme) => {
    localStorage.setItem("gwt:ui:theme", theme);
  }, info.project.name.includes("light") ? "light" : "dark");
  if (!liveUrl) await installEmbeddedRoutes(page);
});
test.afterEach(async ({ page }) => {
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});

async function boot(page: Page, preset = "issue") {
  await installBackend(page, preset);
  await page.goto(liveUrl || APP_URL);
  await expect(page.locator(".issue-bridge-root")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-theme",
    test.info().project.name.includes("light") ? "light" : "dark");
  await expect(page.locator(".issue-other-summary")).toHaveText("Work without a task (2)");
}

const row = (page: Page, id: string) => page.locator(
  `.issue-other-group .workspace-overview-row[data-workspace-id="${id}"]`,
);
async function messages(page: Page, kind: string) {
  return page.evaluate((kind) => (window as any).__otherMessages.filter(
    (message: any) => message.kind === kind,
  ), kind);
}

test("Work detail preserves all six managed hook states and pending metadata", async ({ page }) => {
  await boot(page);
  await page.locator(".issue-other-summary").click();
  await row(page, "other-paused").click();
  await page.locator('.workspace-overview-detail-pane details[data-section="records"] > summary').click();
  const section = page.locator('.workspace-overview-detail-pane [data-section="managed-hooks"]');
  await expect(section).toHaveCount(0);
  for (const [status, label] of [
    ["ready", "Ready"], ["needs_attention", "Needs attention"],
    ["self_healed", "Self healed"], ["degraded", "Degraded"],
    ["inactive", "Inactive"], ["waiting_for_first_hook_event", "Waiting for first hook event"],
  ]) {
    await page.evaluate(status => {
      const fixture = window as any;
      const work = fixture.__otherProjection.active_works.find((work: any) => work.id === "other-paused");
      work.managed_hook_health = { status, last_event: "PreToolUse", last_event_at: "2026-11-03T00:00:00Z" };
      fixture.__otherEmit({ kind: "active_work_projection", projection: fixture.__otherProjection });
    }, status);
    await expect(section).toHaveAttribute("data-status", status);
    await expect(section.locator("dd")).toHaveText([label, "PreToolUse", "2026-11-03T00:00:00Z"]);
    await expect(section.locator("dt")).toHaveText(["Status", "Last event", "Last event at"]);
    await expect(row(page, "other-paused").locator(".workspace-overview-hook-health"))
      .toHaveCount(status === "degraded" ? 1 : 0);
  }
  await page.evaluate(() => {
    const fixture = window as any;
    const work = fixture.__otherProjection.active_works.find((work: any) => work.id === "other-paused");
    work.managed_hook_health = {
      status: "ready", pending_discussion: { proposal_label: "Proposal A", next_question: "Choose a repair path" },
      pending_goal: { condition: "Verify managed hooks" },
    };
    fixture.__otherEmit({ kind: "active_work_projection", projection: fixture.__otherProjection });
  });
  await expect(section.locator("dt")).toHaveText(["Status", "Discussion", "Goal"]);
  await expect(section.locator("dd")).toHaveText(["Ready", "Proposal A", "Verify managed hooks"]);
  await expect(section.locator("p")).toHaveText("Choose a repair path");
  await page.screenshot({ path: test.info().outputPath("managed-hook-health.png") });
});

test("Work projection snapshots and patches update Other while retaining session history", async ({ page }, info) => {
  await boot(page);
  const blockCell = page.locator(".op-status-strip__cell--waiting");
  await page.evaluate(() => (window as any).__otherEmit({ kind: "project_agent_aggregate", aggregate: {
    revision: 100, running_count: 3, block_count: 7, idle_count: 0, error_count: 0, unread: false,
  } }));
  await expect(page.locator("#op-strip-waiting")).toHaveText("7");
  const other = page.locator("details.issue-other-group");
  await other.locator(".issue-other-summary").click();
  await row(page, "other-paused").click();
  await page.evaluate(() => {
    const fixture = window as any;
    for (const id of ["other-paused", "linked-visible"]) {
      const work = fixture.__otherProjection.active_works.find((work: any) => work.id === id);
      work.blocked_agents = 1;
      work.next_action = "Await token";
    }
    fixture.__otherEmit({ kind: "active_work_projection", projection: fixture.__otherProjection });
  });
  await expect(row(page, "other-paused")).toHaveAttribute("data-attention", "needs_attention");
  await expect(row(page, "other-paused").locator(".workspace-attention-reason")).toHaveText("Await token");
  const linkedReason = page.locator('.knowledge-row[data-issue-number="4556"] [data-key="reason"]');
  await expect(linkedReason).toHaveText("Await token");
  const attention = "Work needing attention 2\nLinked issue: Await token\nIndependent work: Await token";
  await expect(blockCell).toHaveAttribute("title", attention);
  // The agent aggregate is unchanged: a new reason must still reach the strip.
  await page.evaluate(() => {
    const fixture = window as any;
    for (const id of ["other-paused", "linked-visible"]) {
      fixture.__otherProjection.active_works.find((work: any) => work.id === id).next_action = "Await review";
    }
    fixture.__otherEmit({ kind: "active_work_projection_patch", projection: fixture.__otherProjection });
  });
  await expect(blockCell).toHaveAttribute("title", attention.replaceAll("Await token", "Await review"));
  await expect(page.locator("#op-strip-waiting")).toHaveText("7");
  await page.screenshot({ path: info.outputPath("workspace-attention-shared-state.png"), fullPage: true });
  await page.locator('.project-screens [data-surface="issues"]').click();
  await page.evaluate(() => {
    const fixture = window as any;
    const projection = structuredClone(fixture.__otherProjection);
    for (const id of ["other-paused", "linked-visible"]) {
      const work = projection.active_works.find((work: any) => work.id === id);
      work.blocked_agents = 0;
      work.next_action = "";
    }
    fixture.__otherProjection = projection;
    fixture.__otherEmit({ kind: "active_work_projection_patch", projection });
  });
  await expect(row(page, "other-paused")).toHaveAttribute("data-attention", "paused");
  await expect(row(page, "other-paused").locator(".workspace-attention-reason")).toHaveCount(0);
  await expect(linkedReason).toHaveCount(0);
  await expect(blockCell).toHaveAttribute("title", "Work needing attention 0");
  await expect(other.locator('[data-action="resume-session"]')).toBeVisible();
  await page.evaluate(() => {
    const fixture = window as any;
    const projection = structuredClone(fixture.__otherProjection);
    projection.active_works.find((work: any) => work.id === "other-paused").title = "Snapshot work";
    fixture.__otherEmit({ kind: "active_work_projection", projection });
  });
  await expect(row(page, "other-paused")).toContainText("Snapshot work");
  await page.evaluate(() => {
    const fixture = window as any;
    const projection = structuredClone(fixture.__otherProjection);
    const work = projection.active_works.find((work: any) => work.id === "other-paused");
    work.title = "Patched work";
    delete work.works[0].agents[0].sessions;
    fixture.__otherEmit({ kind: "active_work_projection_patch", projection });
  });
  await expect(row(page, "other-paused")).toContainText("Patched work");
  await expect(other).toHaveAttribute("open");
  await other.locator('[data-action="resume-session"]').click();
  await expect.poll(() => messages(page, "resume_workspace_agent")).toEqual([
    expect.objectContaining({ session_id: "ledger-other", agent_session_id: "conversation-other" }),
  ]);
  await page.screenshot({ path: info.outputPath("work-projection-patch.png") });
  await page.evaluate(() => (window as any).__otherEmit({ kind: "active_work_projection_patch",
    projection: { id: "projection-other" } }));
  await expect(blockCell).not.toHaveAttribute("title", /./);
  await page.evaluate(() => (window as any).__otherEmit({ kind: "active_work_projection", projection: null }));
  await expect(row(page, "other-paused")).toHaveCount(0);
  await expect(other.locator('[data-action="resume-session"]')).toHaveCount(0);
});

test("Status bridge shares canonical Issue state with the bottom strip", async ({ page }, info) => {
  await boot(page);
  const other = page.locator("details.issue-other-group");
  await other.locator(".issue-other-summary").click();
  const search = page.locator(".knowledge-search");
  await search.focus();
  const otherNode = await other.elementHandle();
  for (const enabled of [true, false]) {
    await page.evaluate(enabled => (window as any).__operatorShell.applySchedulerStatus({
      enabled, autonomous_mode: enabled, state: "idle", queue_len: 0, active_count: 0, max_active_agents: 2,
    }), enabled);
    await expect(page.locator('.task-run [data-action="monitor-settings"]')).toHaveText("Tasks at once: 2");
    await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText(enabled ? "Idle · 0 queued · 0 of 2 active" : "Off");
    await expect(search).toBeFocused();
    await expect(other).toHaveAttribute("open");
    expect(await other.evaluate((node, original) => node === original, otherNode)).toBe(true);
  }
  await page.evaluate(() => (window as any).__otherEmit({ kind: "issue_monitor_status", status: {
    enabled: true, autonomous_mode: true, state: "active", queue_len: 3, active_count: 1, max_active_agents: 2,
  } }));
  await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText("Running · 3 queued · 1 of 2 active");
  for (const [status, queue] of [
    [{ queue_len: 0, active_count: 0, max_active_agents: 0 }, 0],
    [{ queue_len: 4 }, 4],
  ] as const) {
    await page.evaluate(status => (window as any).__otherEmit({ kind: "issue_monitor_status", status }), status);
    await expect(page.locator("#op-strip-issue-monitor-value")).toHaveText(`Running · ${queue} queued · 0 of 0 active`);
    await expect(search).toBeFocused();
    await expect(other).toHaveAttribute("open");
    expect(await other.evaluate((node, original) => node === original, otherNode)).toBe(true);
  }
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.__stripMutations = 0;
    fixture.__stripObserver = new MutationObserver(records => { fixture.__stripMutations += records.length; });
    fixture.__stripObserver.observe(document.getElementById("op-strip-issue-monitor"), {
      subtree: true, attributes: true, childList: true, characterData: true,
    });
    fixture.__otherEmit({ kind: "issue_monitor_status", status: { total_candidates: 73,
      launch_profile_source: "saved", launch_profile_summary: "codex / host" } });
  });
  await expect(page.locator('.task-run [data-action="monitor-settings"]')).toHaveAttribute("title", "Agent settings Saved: codex / host");
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  expect(await page.evaluate(() => {
    const fixture = window as any;
    fixture.__stripObserver.disconnect();
    return fixture.__stripMutations;
  }), "an unrelated status update reaches Issues without redrawing the strip").toBe(0);
  expect(await messages(page, "set_issue_monitor_enabled")).toEqual([]);
  expect(await messages(page, "set_issue_monitor_max_active_agents")).toEqual([]);
  await page.screenshot({ path: info.outputPath("issue-status-bridge.png"), fullPage: true });
  if (process.env.GWT_PLAYWRIGHT_CHECK_HOME) {
    await page.screenshot({ path: `${process.env.GWT_PLAYWRIGHT_CHECK_HOME}/issue-status-bridge-${info.project.name}.png`, fullPage: true });
  }
});

test("needs_human snapshot shares counts and reasons across Issue views", async ({ page }, info) => {
  await boot(page);
  await openTaskIssue(page.locator(".surface-knowledge"), 4556);
  const emit = (state: string, reason?: string) => page.evaluate(({ state, reason }) => {
    const item = (number: number, state: string, error_message?: string, issueState = "open") => ({
      issue: { number, title: `Issue ${number}`, state: issueState }, state, error_message,
    });
    (window as any).__otherEmit({ kind: "issue_monitor_inbox", items: [
      item(4556, "needs_human", "Stale reason"), item(4556, state, reason),
      item(4557, "needs_human", "stopped: PM paused"),
      item(4558, "needs_human", "Completed", "closed"),
    ] });
  }, { state, reason });
  const strip = page.locator("#op-strip-issue-monitor");
  const rowReason = page.locator('.knowledge-row[data-issue-number="4556"] [data-key="reason"]');
  const detailReason = page.locator('.issue-detail-status [data-key="reason"]');
  await emit("needs_human", "Choose credentials");
  await expect(strip).toHaveAttribute("title", /Needs human 1/);
  // SPEC #5016 AC-HS1/HS2: the strip reads the one combined attention value.
  await expect(strip).toHaveAttribute("title", /Awaiting attention 1 \| Needs human 1/);
  await expect(rowReason).toHaveText("Choose credentials");
  await expect(detailReason).toHaveText("Choose credentials");
  await emit("needs_human");
  await expect(rowReason).toHaveText("gwt recorded no reason.");
  await expect(detailReason).toHaveText("gwt recorded no reason.");
  await page.screenshot({ path: info.outputPath("needs-human-shared-state.png"), fullPage: true });
  await emit("queued");
  await expect(strip).toHaveAttribute("title", /Awaiting attention 0 \| Needs human 0/);
  await expect(rowReason).toHaveCount(0);
  await expect(detailReason).toHaveCount(0);
});

test("review holds share counts and reasons across Issue views", async ({ page }, info) => {
  await boot(page);
  await openTaskIssue(page.locator(".surface-knowledge"), 4556);
  const emit = (held: boolean, closed = false) => page.evaluate(({ held, closed }) => {
    const fixture = window as any;
    fixture.__otherEmit({ kind: "issue_monitor_inbox", items: [{
      issue: { number: 4556, title: "Issue 4556", state: closed ? "closed" : "open" },
      state: "launched",
    }] });
    fixture.__otherEmit({ kind: "issue_monitor_status", status: {
      enabled: true, state: "active", autonomous_issues: held ? [{
        issue_number: 4556, phase: "implementing", needs_human: false,
        review_dispatch_hold: { reason: "max_active reached (2/2)", since: "2026-11-12T15:00:00Z" },
      }] : [],
    } });
  }, { held, closed });
  const strip = page.locator("#op-strip-issue-monitor");
  const rowReason = page.locator('.knowledge-row[data-issue-number="4556"] [data-key="reason"]');
  const detailReason = page.locator('.issue-detail-status [data-key="reason"]');
  await emit(true);
  await expect(strip).toHaveAttribute("title", /Review holds 1/);
  await expect(rowReason).toHaveText("max_active reached (2/2)");
  await expect(detailReason).toHaveText("max_active reached (2/2)");
  await page.screenshot({ path: info.outputPath("review-holds-shared-state.png"), fullPage: true });
  await emit(false);
  await expect(strip).toHaveAttribute("title", /Review holds 0/);
  await expect(page.locator('.knowledge-row[data-issue-number="4556"]')).not.toContainText("max_active reached");
  await expect(detailReason).toHaveCount(0);
  await emit(true, true);
  await expect(strip).toHaveAttribute("title", /Review holds 0/);
  await expect(rowReason).toHaveCount(0);
  await expect(detailReason).toHaveCount(0);
});

test("PM steering shares counts and reasons across Issue views", async ({ page }, info) => {
  await boot(page);
  await openTaskIssue(page.locator(".surface-knowledge"), 4556);
  const emit = (steering: boolean, closed = false, failure = "") => page.evaluate(({ steering, closed, failure }) => {
    const fixture = window as any;
    fixture.__otherEmit({ kind: "issue_monitor_status", status: {
      enabled: true, state: "active", autonomous_issues: [{
        issue_number: 4556, phase: "idle", needs_human: false,
        ...(steering ? { steering: { reason: "Retry budget needs PM steering",
          requested_at: "2026-11-13T00:00:00Z", count: 9 } } : {}),
      }],
    } });
    fixture.__otherEmit({ kind: "issue_monitor_inbox", items: [{
      issue: { number: 4556, title: "Issue 4556", state: closed ? "closed" : "open" },
      state: failure ? "launch_failed" : "queued", error_message: failure || null,
    }] });
  }, { steering, closed, failure });
  const strip = page.locator("#op-strip-issue-monitor");
  const rowReason = page.locator('.knowledge-row[data-issue-number="4556"] [data-key="reason"]');
  const detailReason = page.locator('.issue-detail-status [data-key="reason"]');
  await emit(true);
  await expect(strip).toHaveAttribute("title", /PM steering 1/);
  await expect(rowReason).toHaveText("Retry budget needs PM steering");
  await expect(detailReason).toHaveText("Retry budget needs PM steering");
  await page.screenshot({ path: info.outputPath("pm-steering-shared-state.png"), fullPage: true });
  await emit(true, false, "Latest launch failure");
  await expect(strip).toHaveAttribute("title", /PM steering 1/);
  await expect(rowReason).toHaveText("Latest launch failure");
  await expect(detailReason).toHaveText("Latest launch failure");
  await emit(false);
  await expect(strip).toHaveAttribute("title", /PM steering 0/);
  await expect(rowReason).toHaveCount(0);
  await expect(detailReason).toHaveCount(0);
  await emit(true, true);
  await expect(strip).toHaveAttribute("title", /PM steering 0/);
  await expect(rowReason).toHaveCount(0);
  await expect(detailReason).toHaveCount(0);
});

test("Issue list snapshots refresh a queued query through shared views", async ({ page }, info) => {
  await boot(page);
  await page.locator(".issue-other-summary").click();
  const other = page.locator("details.issue-other-group");
  await other.evaluate(node => { (window as any).__klistOther = node; });
  await page.evaluate(() => { (window as any).__otherHoldSearch = true; });
  const search = page.locator(".knowledge-search");
  await search.fill("Integrate");
  await expect.poll(() => messages(page, "search_knowledge_bridge")).not.toHaveLength(0);
  const entry = page.locator(".knowledge-row[data-issue-number='4556']");
  const emitList = async (title: string, overrides = {}) => page.evaluate(({ title, overrides }) => {
    const fixture = window as any;
    fixture.__otherEmit({ kind: "knowledge_entries", id: "tab-other::issue-1", knowledge_kind: "issue",
      request_id: fixture.__otherLoadRequest.request_id, refresh_enabled: true, selected_number: null,
      entries: [{ number: 4556, title, state: "open", labels: [], is_spec: false,
        linked_branch_count: 1, match_score: 100,
        related_work_refs: [{ id: "linked-visible", branch: "feature/linked", updated_at: "" }] }],
      ...overrides });
  }, { title, overrides });
  const latest = '<img src=x> Integrate latest';
  for (const title of ["Integrate first snapshot", latest]) {
    await emitList(title);
    await expect(entry.locator(".knowledge-row-title")).toHaveText(title);
    await expect(search).toBeFocused();
    await expect(other).toHaveAttribute("open");
    expect(await other.evaluate(node => node === (window as any).__klistOther)).toBe(true);
  }
  await entry.evaluate(node => { (window as any).__klistRow = node; });
  await emitList(latest);
  await emitList("Integrate stale request", { request_id: -1 });
  await emitList("Integrate other window", { id: "closed-issue-window" });
  await emitList("Integrate wrong kind", { knowledge_kind: "board" });
  // A later message on the same FIFO proves all rejected replies were consumed.
  await page.evaluate(() => (window as any).__otherEmit({
    kind: "ui_trace_error", message: "Issue list snapshots processed",
  }));
  await expectTraceNotice(page, "Issue list snapshots processed");
  await expect(entry.locator(".knowledge-row-title")).toHaveText(latest);
  expect(await entry.evaluate(node => node === (window as any).__klistRow)).toBe(true);
  await expect(entry.locator("img, script")).toHaveCount(0);
  await search.fill("");
  await expect(entry.locator(".knowledge-row-title")).toHaveText(latest);
  await expect(search).toBeFocused();
  await expect(other).toHaveAttribute("open");
  await expect(row(page, "other-paused")).toBeVisible();
  await page.screenshot({ path: info.outputPath("issue-list-shared-snapshot.png") });
});

// Issue #9838, #9839: an open work shows what it waits for; once it is closed
// only its result is left.
test("Work detail drops the plan and the next step when the work closes", async ({ page }, info) => {
  await boot(page);
  await page.locator(".issue-other-summary").click();
  await row(page, "other-paused").click();
  const stands = page.locator(".workspace-overview-detail-pane .workspace-detail-section")
    .filter({ has: page.locator(".workspace-detail-section-title", { hasText: "Where it stands" }) });
  const standsAt = (status: string, summary: string) => page.evaluate(({ status, summary }) => {
    const fixture = window as any;
    const work = fixture.__otherProjection.active_works.find((work: any) => work.id === "other-paused");
    Object.assign(work, { status_category: status, intent: "Wait for the check", next_action: "Ask again tomorrow",
      summary, status_text: summary, progress_summary: "", blocked_reason: "" });
    fixture.__otherEmit({ kind: "active_work_projection", projection: fixture.__otherProjection });
  }, { status, summary });
  await standsAt("idle", "The check waits for its turn");
  await expect(stands).toContainText("Wait for the check");
  await expect(stands).toContainText("Ask again tomorrow");
  await expect(stands).toContainText("The check waits for its turn");
  await standsAt("done", "Delivered in PR 8805");
  await expect(stands).toContainText("Delivered in PR 8805");
  await expect(stands).not.toContainText(/Wait for the check|Ask again tomorrow|waits for its turn/);
  await page.screenshot({ path: info.outputPath("closed-work-detail.png") });
});

test("Other holds only work without a task, and steps aside for a search", async ({ page }) => {
  await boot(page);
  const other = page.locator("details.issue-other-group");
  await expect(other).not.toHaveAttribute("open");
  await expect(row(page, "other-paused")).toBeHidden();
  await expect(page.locator('.project-screens [data-surface="issues"]')).toHaveAccessibleName("Tasks");
  await expect(page.locator(".workspace-window.surface-work")).toHaveCount(0);
  await other.locator(".issue-other-summary").click();
  await expect(row(page, "other-paused")).toBeVisible();
  await expect(row(page, "linked-visible")).toHaveCount(0);
  await expect(row(page, "linked-uncached")).toHaveCount(0);
  await expect(row(page, "unknown-authority")).toHaveCount(0);
  await expect(row(page, "remote-start:feature/remote")).toBeVisible();
  await expect(row(page, "remote-start:feature/linked")).toHaveCount(0);
  await page.screenshot({ path: test.info().outputPath("issue-other.png") });
  // What can be done with the work is on top; gwt's own records stay folded.
  await row(page, "other-paused").click();
  const detail = page.locator(".workspace-overview-detail-pane");
  await expect(detail.locator('[data-action="continue-work"]')).toBeVisible();
  await expect(detail.locator('details[data-section="records"]')).not.toHaveAttribute("open");
  await expect(other).not.toContainText(/Workspace|Launch Agent/);
  for (const [width, height] of [[1440, 900], [390, 844]]) {
    await page.setViewportSize({ width, height });
    await detail.locator('[data-action="continue-work"]').scrollIntoViewIfNeeded();
    await page.screenshot({ path: test.info().outputPath(`work-without-task-${width}.png`) });
  }
  await page.setViewportSize({ width: 1600, height: 1100 });

  // A search looks at the tasks, so work without one steps aside until it is cleared.
  await page.locator(".knowledge-search").fill("no matching issue");
  await expect.poll(() => messages(page, "search_knowledge_bridge")).not.toHaveLength(0);
  await expect(page.locator(".knowledge-row")).toHaveCount(0);
  await expect(page.locator(".issue-list-empty h2")).toHaveText("No tasks match");
  await expect(other).toBeHidden();
  await page.locator('[data-action="issue-list-search"]').click();
  await expect(page.locator(".knowledge-search")).toBeFocused();
  await expect(row(page, "other-paused")).toBeVisible();
  await expect(row(page, "linked-visible")).toHaveCount(0);
  await expect(row(page, "linked-uncached")).toHaveCount(0);
  await expect(row(page, "remote-start:feature/remote")).toBeVisible();
});

test("Other disclosure survives a cache refresh between pointerdown and pointerup", async ({ page }) => {
  await boot(page);
  await page.evaluate(() => { (window as any).__otherHoldEntries = true; });
  await chooseInViewsMenu(page.locator(".surface-knowledge"), '[data-action="refresh-knowledge"]');
  await expect.poll(() => page.evaluate(() => (window as any).__otherPendingRefresh)).toBe(true);
  const other = page.locator("details.issue-other-group");
  const summary = other.locator(".issue-other-summary");
  await summary.scrollIntoViewIfNeeded();
  await other.evaluate(node => { (window as any).__otherBeforeRefresh = node; });
  const bounds = await summary.boundingBox();
  await page.mouse.move(bounds!.x + 30, bounds!.y + bounds!.height / 2);
  await page.mouse.down();
  await page.evaluate(() => (window as any).__otherRefresh());
  await expect.poll(() => other.evaluate(node => node === (window as any).__otherBeforeRefresh)).toBe(true);
  await page.mouse.up();
  await expect(other).toHaveAttribute("open");
  await expect(row(page, "other-paused")).toBeVisible();
});

test("Remote branch snapshots replace Other rows and preserve branch launch", async ({ page }, info) => {
  await boot(page);
  await page.locator(".issue-other-summary").click();
  const emitBranches = async (id: string, branches: string[]) => {
    await page.evaluate(({ id, branches }) => {
      const fixture = window as any;
      fixture.__otherEmit({ kind: "remote_start_work_branches", id, branches });
      // Observe completion on the same receive FIFO before negative assertions.
      fixture.__otherEmit({ kind: "ui_trace_error", message: "Remote snapshot processed" });
    }, { id, branches });
    await expectTraceNotice(page, "Remote snapshot processed");
  };
  await emitBranches("closed-issue-window", ["origin/feature/ignored"]);
  await expect(row(page, "remote-start:feature/ignored")).toHaveCount(0);
  await expect(row(page, "remote-start:feature/remote")).toBeVisible();

  await emitBranches("tab-other::issue-1", [
    "origin/feature/other", "origin/feature/linked",
    "origin/feature/replacement", "origin/feature/replacement",
  ]);
  await expect(row(page, "remote-start:feature/remote")).toHaveCount(0);
  await expect(row(page, "remote-start:feature/other")).toHaveCount(0);
  await expect(row(page, "remote-start:feature/linked")).toHaveCount(0);
  await expect(page.locator(".issue-other-summary")).toHaveText("Work without a task (2)");
  const replacement = row(page, "remote-start:feature/replacement");
  await expect(replacement).toHaveCount(1);
  await expect(replacement.locator(".workspace-overview-remote")).toHaveText("Remote");
  await replacement.click();
  await expect(replacement).toHaveAttribute("aria-selected", "true");
  await page.screenshot({ path: info.outputPath("remote-branch-snapshot.png") });
  await replacement.locator('[data-action="launch-workspace-row"]').click();
  const sheet = page.getByRole("dialog", { name: "Start by hand" });
  await expect(sheet.getByLabel("Branch")).toHaveValue("feature/replacement");
  await sheet.getByRole("button", { name: "Cancel" }).click();
  await expect(sheet).toHaveCount(0);
  await emitBranches("tab-other::issue-1", []);
  await expect(replacement).toHaveCount(0);
  await expect(row(page, "other-paused")).toBeVisible();
  await expect(page.locator(".issue-other-summary")).toHaveText("Work without a task (1)");
});

test("Other keeps branch launch, conversation resume and backend-approved cleanup reachable", async ({ page }) => {
  await boot(page);
  await page.locator(".issue-other-summary").click();
  await row(page, "other-paused").click();
  const other = page.locator(".issue-other-group");
  await other.locator('[data-action="launch-workspace"]').click();
  const sheet = page.getByRole("dialog", { name: "Start by hand" });
  await expect(sheet.getByLabel("Branch")).toHaveValue("feature/other");
  await sheet.getByRole("button", { name: "Cancel" }).click();
  await expect(sheet).toHaveCount(0);
  await other.locator('[data-action="resume-session"]').click();
  await expect.poll(() => messages(page, "resume_workspace_agent")).toEqual([
    expect.objectContaining({ session_id: "ledger-other", agent_session_id: "conversation-other" }),
  ]);
  await other.locator('[data-action="cleanup-merged-workspace"]').click();
  const modal = page.locator("#branch-cleanup-modal");
  await expect(modal).toBeVisible();
  await expect(modal).toContainText("feature/other");
  await modal.getByRole("button", { name: "Run cleanup" }).click();
  await expect.poll(() => messages(page, "run_branch_cleanup")).toEqual([
    expect.objectContaining({ id: "tab-other::issue-1", branches: ["feature/other"], delete_remote: false }),
  ]);
});

test("terminal Work keeps its physical Workspace cleanup reachable without reopening Work", async ({ page }) => {
  await boot(page);
  await page.evaluate(() => {
    const fixture = window as any;
    const projection = fixture.__otherProjection;
    const item = projection.active_works.find((row: any) => row.id === "other-paused");
    item.lifecycle_state = "done";
    item.status_category = "done";
    item.owner = null;
    item.agents = [];
    item.closed_at = "2026-11-13T00:00:00Z";
    item.works = [{ id: "closed-issue-work", title: "Closed issue work", owner: "Issue #3447",
      lifecycle_state: "done", status_category: "done", manual_close_allowed: false,
      closed_at: item.closed_at, agents: [] }];
    fixture.__otherEmit({ kind: "active_work_projection", projection });
  });
  await page.locator(".issue-other-summary").click();
  await row(page, "other-paused").click();
  const detail = page.locator(".workspace-overview-detail-pane");
  await expect(detail).toContainText("Closed issue work");
  await expect(detail.locator('[data-action="close-work-done"], [data-action="close-work-discard"]')).toHaveCount(0);
  await detail.locator('[data-action="cleanup-merged-workspace"]').click();
  const modal = page.locator("#branch-cleanup-modal");
  await expect(modal).toBeVisible();
  await expect(modal).toContainText("feature/other");
  await page.screenshot({ path: test.info().outputPath("terminal-workspace-cleanup.png") });
  await modal.getByRole("button", { name: "Run cleanup" }).click();
  await expect.poll(() => messages(page, "run_branch_cleanup")).toEqual([
    expect.objectContaining({ branches: ["feature/other"], delete_remote: false }),
  ]);
  await expect.poll(() => messages(page, "close_work")).toEqual([]);
});

test("a persisted work preset restores the Issue list with collapsed Other", async ({ page }) => {
  await boot(page, "work");
  await expect(page.locator(".workspace-window.surface-knowledge")).toHaveCount(1);
  await expect(page.locator(".workspace-window.surface-work")).toHaveCount(0);
  await expect(page.locator(".knowledge-row[data-issue-number='4556']")).toBeVisible();
  await expect(page.locator("details.issue-other-group")).not.toHaveAttribute("open");
  await page.locator(".issue-other-summary").click();
  await expect(row(page, "other-paused")).toBeVisible();
});

test("restored Issue work stays visible and permits close only for the exact orphan Work", async ({ page }) => {
  await boot(page);
  await openTaskIssue(page.locator(".surface-knowledge"), 4556);
  const cards = page.locator(".knowledge-related-work");
  await expect(cards).toHaveCount(3);
  await expect(cards.nth(0)).toContainText("Recovered Issue work");
  await expect(cards.nth(0).getByRole("button", { name: "Done", exact: true })).toBeEnabled();
  await expect(cards.nth(0).getByRole("button", { name: "Discard", exact: true })).toBeEnabled();
  await expect(cards.nth(1).getByRole("button", { name: "Done unavailable: An agent still works on it. Stop the agent first.", exact: true })).toBeDisabled();
  await expect(cards.nth(1).getByRole("button", { name: "Discard unavailable: An agent still works on it. Stop the agent first.", exact: true })).toBeDisabled();
  await expect(cards.nth(2).locator(".workspace-detail-work-actions")).toHaveCount(0);
  await expect.poll(() => messages(page, "close_work")).toEqual([]);

  await cards.nth(0).getByRole("button", { name: "Done", exact: true }).click();
  await expect.poll(() => messages(page, "close_work")).toEqual([
    { kind: "close_work", work_id: "child-issue-orphan", close_kind: "done" },
  ]);
  await expect(cards.nth(0).locator(".workspace-detail-work-actions")).toHaveCount(0);
  await page.screenshot({ path: test.info().outputPath("issue-orphan-work.png") });
});

async function installBackend(page: Page, preset: string) {
  const projectKey = new URL(liveUrl || APP_URL).pathname.split("/")[2];
  await page.addInitScript(({ preset, projectKey }) => {
    const fixture = window as any;
    fixture.__otherMessages = [];
    let lastKnowledgeResponse: unknown;
    const issueWindow = {
      id: "tab-other::issue-1", title: "Issues", preset,
      geometry: { x: 50, y: 60, width: 1430, height: 940 },
      z_index: 1, status: "running", persist: true,
      minimized: false, maximized: false,
    };
    const workspace = {
      kind: "workspace_state", workspace: {
        app_version: "playwright",
        tabs: [{ id: "tab-other", title: "Other fixture", project_root: "/fixture",
          project_key: projectKey, kind: "git",
          workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [issueWindow] },
        }], active_tab_id: "tab-other", recent_projects: [],
      },
    };
    const projection = {
      id: "projection-other", title: "Other fixture", agents: [], works: [],
      unassigned_agents: [], journal_entries: [],
      active_works: [
        { id: "linked-visible", title: "Linked issue", linked_issue_numbers: [4556],
          branch: "feature/linked", status_category: "active", lifecycle_state: "active", agents: [],
          works: [
            { id: "child-issue-orphan", title: "Recovered Issue work", lifecycle_state: "paused",
              status_category: "idle", manual_close_allowed: true, agents: [] },
            { id: "child-issue-live", title: "Running Issue work", lifecycle_state: "active",
              status_category: "active", manual_close_allowed: false, close_blocked_reason: "live_agent", agents: [] },
          ] },
        { id: "linked-uncached", title: "Issue outside cached results", linked_issue_numbers: [9999],
          branch: "feature/uncached", status_category: "idle", lifecycle_state: "paused", agents: [], works: [] },
        { id: "unknown-authority", title: "Unknown owner", branch: "feature/unknown", agents: [], works: [] },
        { id: "other-paused", title: "Independent work", linked_issue_numbers: [],
          branch: "feature/other", worktree_path: "/fixture/work/other", status_category: "idle",
          lifecycle_state: "paused", agents: [],
          cleanup_candidate: { branch: "feature/other", reason: "no_changes", remote_delete_available: false },
          works: [{ id: "child-other", title: "Independent task", lifecycle_state: "paused",
            status_category: "idle", manual_close_allowed: true,
            agents: [{ session_id: "ledger-other", display_name: "Codex", agent_id: "codex",
              status_category: "idle", sessions: [{ agent_session_id: "conversation-other",
                started_at: "2026-09-20T00:00:00Z", resumable: true, is_active: false }],
            }],
          }],
        },
      ],
    };
    const entries = [{ number: 4556, title: "Integrate Other", state: "open", labels: [],
      is_spec: false, linked_branch_count: 1, match_score: 100,
      related_work_refs: [{ id: "linked-visible", branch: "feature/linked", updated_at: "" }],
    }];
    class FixtureSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      constructor(public readonly url: string) {
        super();
        setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }, 0);
      }
      emit(payload: any) {
        if (payload.kind === "knowledge_entries") {
          lastKnowledgeResponse = payload;
          fixture.__otherRefresh = () => this.dispatchEvent(new MessageEvent("message", {
            data: JSON.stringify(lastKnowledgeResponse),
          }));
          if (fixture.__otherHoldEntries) {
            fixture.__otherPendingRefresh = true;
            return;
          }
        }
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", {
          data: JSON.stringify(payload),
        })), 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        fixture.__otherMessages.push(message);
        if (message.kind === "frontend_ready") {
          fixture.__otherProjection = projection;
          fixture.__otherEmit = (payload: unknown) => this.emit(payload);
          this.emit(workspace);
          this.emit({ kind: "active_work_projection", projection });
        } else if (message.kind === "request_remote_start_work_branches") {
          this.emit({ kind: "remote_start_work_branches", id: message.id,
            branches: ["origin/feature/linked", "origin/feature/other", "origin/feature/remote"] });
        } else if (["load_knowledge_bridge", "search_knowledge_bridge"].includes(message.kind)) {
          if (message.kind === "load_knowledge_bridge") fixture.__otherLoadRequest = message;
          if (message.kind === "search_knowledge_bridge" && fixture.__otherHoldSearch) return;
          this.emit({ kind: "knowledge_entries", id: message.id, knowledge_kind: message.knowledge_kind,
            request_id: message.request_id, entries: message.query ? [] : entries,
            selected_number: message.query ? null : 4556, refresh_enabled: true, empty_message: null });
        } else if (message.kind === "select_knowledge_bridge_entry") {
          this.emit({ kind: "knowledge_detail", id: message.id, knowledge_kind: message.knowledge_kind,
            request_id: message.request_id, detail: { number: message.number, title: "Integrate Other",
              state: "open", labels: [], sections: [], related_works: [
                { id: "child-issue-orphan", title: "Recovered Issue work", status_category: "idle" },
                { id: "child-issue-live", title: "Running Issue work", status_category: "active" },
                { id: "unmatched-issue-work", title: "Unmatched Issue work", status_category: "idle" },
              ].map(work => ({ ...work, branch: "feature/linked", agents: [] })) } });
        } else if (message.kind === "close_work") {
          const work = projection.active_works.flatMap(workspace => workspace.works)
            .find(work => work.id === message.work_id);
          if (work?.manual_close_allowed) {
            work.lifecycle_state = message.close_kind;
            work.manual_close_allowed = false;
            this.emit({ kind: "active_work_projection", projection });
            this.emit({ kind: "work_close_result", work_id: message.work_id, close_kind: message.close_kind, ok: true, retryable: false, error: null });
          } else {
            this.emit({ kind: "work_close_result", work_id: message.work_id, close_kind: message.close_kind, ok: false, retryable: true,
              error: "Its agent is still running. Stop the agent first." });
          }
        }
      }
      close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureSocket });
  }, { preset, projectKey });
}

test("news of a work keeps the row, the focus, what was opened and the place in the list", async ({ page }) => {
  await boot(page);
  const other = page.locator("details.issue-other-group");
  await other.locator(".issue-other-summary").click();
  await row(page, "other-paused").click();
  await expect(row(page, "other-paused")).toHaveAttribute("aria-selected", "true");
  const search = page.locator(".knowledge-search");
  const resume = other.locator('[data-action="resume-session"]');
  await resume.focus();
  await page.evaluate(() => {
    const list = document.querySelector("details.issue-other-group")!.closest(".knowledge-list")! as HTMLElement;
    list.style.maxHeight = "160px"; list.style.overflowY = "auto";
    list.scrollTop = 40;
    (window as any).__otherBefore = { list, top: list.scrollTop, row: document.querySelector('[data-workspace-id="other-paused"]'), focused: document.activeElement };
  });
  await page.evaluate(() => {
    const fixture = window as any, projection = structuredClone(fixture.__otherProjection);
    projection.active_works.find((work: any) => work.id === "other-paused").title = "Renamed while open";
    fixture.__otherEmit({ kind: "active_work_projection", projection });
  });
  await expect(row(page, "other-paused")).toContainText("Renamed while open");
  expect(await page.evaluate(() => {
    const before = (window as any).__otherBefore;
    return {
      row: before.row === document.querySelector('[data-workspace-id="other-paused"]'),
      focus: before.focused === document.activeElement && before.focused !== document.body,
      top: before.list.scrollTop === before.top,
    };
  })).toEqual({ row: true, focus: true, top: true });
  await expect(row(page, "other-paused")).toHaveAttribute("aria-selected", "true");
  await expect(search).toHaveValue("");
});
