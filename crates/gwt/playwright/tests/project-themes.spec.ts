/* Issue #7643 (SPEC #7007 T-025) — the themes of a project.
 *
 * AC-1: the Tasks screen lists the themes → theme detail → the issues under
 *       it, and an issue opens on the Tasks screen.
 * AC-2: "Finished today" is the number the backend counted.
 * AC-3: a project with no themes shows its tasks without theme headings.
 * A-23: deleting a theme asks first and says what happens: its GitHub Issue
 *       is closed, the issues under it stay, and it can be reopened.
 * Issue #7644: a theme the PM recorded from the conversation on Home is listed
 *       before any issue sits under it, says where it came from, and opens
 *       Home on that message.
 *
 * Runs against the embedded frontend with a stub backend, in both themes,
 * with zero console / page errors.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";

type BackendOptions = { refuseDelete?: string; ended?: unknown[]; requests?: unknown[]; requestDetail?: unknown; specs?: unknown[] };
type Sent = { kind?: string; preset?: string; number?: number; request_id?: number };

const issue = (number: number, title: string, state: string, extra: Record<string, unknown> = {}) => ({
  number, title, state, url: `https://github.com/example/repo/issues/${number}`, in_repository: true, ...extra,
});
const THEMES = [
  {
    number: 7007, title: "Full screen refresh", summary: "Rebuild every screen around the conversation with the Project Manager.",
    url: "https://github.com/example/repo/issues/7007", issues_total: 4, issues_completed: 1,
    issues: [
      issue(7015, "Shared status bar", "open"),
      issue(7016, "End-to-end regression check", "open"),
      issue(7021, "Home and decisions", "closed"),
      issue(12, "Design tokens", "open", { in_repository: false, url: "https://github.com/example/design/issues/12" }),
    ],
  },
  {
    number: 7541, title: "Daemon shutdown fix", summary: "",
    url: "https://github.com/example/repo/issues/7541", issues_total: 3, issues_completed: 3,
    issues: [issue(7542, "Stop on signal", "closed"), issue(7543, "Drain queue", "closed"), issue(7544, "Regression test", "closed")],
  },
];

function captureErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(String(error)));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  return errors;
}

async function installThemesBackend(page: Page, themes: unknown[], options: BackendOptions = {}) {
  await page.addInitScript(({ themes, endedThemes, refuseDelete, appOrigin, theme, requests, requestDetail, specs }) => {
    // Init scripts can also run in the opaque document before app navigation.
    if (location.origin === appOrigin) localStorage.setItem("gwt:ui:theme", theme);
    (window as any).__gwtPlaywrightTestBridge = true;
    let current = themes as any[];
    let ended = endedThemes as any[];
    const sent: unknown[] = [];
    (window as any).__themesSent = sent;
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [{
          id: "tab-1", title: "Themes Fixture", project_root: "/fixture",
          project_key: location.pathname.split("/")[2], kind: "git",
          workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [{
            id: "tab-1::issue", title: "Tasks", preset: "issue", status: "running", persist: true,
            geometry: { x: 0, y: 0, width: 1200, height: 800 }, z_index: 1, tab_group_id: null, tab_group_active: false,
          }, ...(requests ? [{
            id: "tab-1::pm", title: "PM", preset: "agent", status: "running", persist: true, is_pm: true, session_id: "pm-session", agent_id: "claude",
            geometry: { x: 0, y: 0, width: 800, height: 600 }, z_index: 2, tab_group_id: null, tab_group_active: false,
          }] : [])] },
        }],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      constructor(url: string) {
        super();
        (this as any).url = url;
        (this as any).readyState = FixtureWebSocket.CONNECTING;
        setTimeout(() => {
          (this as any).readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        sent.push(message);
        const view = () => ({ themes: current, ended, completed_today: 5, truncated: false });
        if (message.kind === "frontend_ready") {
          if (location.pathname === "/") {
            const projectKey = location.pathname.split("/").at(-1);
            this.emit({ kind: "hub_state", hub: { app_version: "playwright", recent_projects: [], projects: [{
              id: "tab-1", title: "Themes Fixture", project_key: projectKey, kind: "git",
            }] } });
          } else this.emit(workspaceState);
        }
        if (message.kind === "load_home_conversation") {
          const projectKey = location.pathname.split("/").at(-1);
          const messages = current.filter(theme => theme.recorded_from).map(theme => ({
            id: theme.recorded_from.message_id, role: "user", text: theme.summary,
          }));
          this.emit({ kind: "home_conversation", request_id: message.request_id, projects: [{
            project_key: projectKey, title: "Themes Fixture", decisions: [], waiting_count: 0,
            conversation: { messages },
          }] });
        }
        if (message.kind === "load_knowledge_bridge") this.emit({
          kind: "knowledge_entries", id: message.id, knowledge_kind: message.knowledge_kind, request_id: message.request_id,
          entries: [
            { number: 7015, title: "Shared status bar", state: "open", labels: [], is_spec: false },
            { number: 7016, title: "End-to-end regression check", state: "open", labels: [], is_spec: false },
            { number: 7900, title: "Task of its own", state: "open", labels: [], is_spec: false },
          ], selected_number: null, refresh_enabled: true,
        });
        if (message.kind === "select_knowledge_bridge_entry" && specs) this.emit({
          kind: "knowledge_detail", id: message.id, knowledge_kind: message.knowledge_kind, request_id: message.request_id,
          detail: { number: message.number, title: "Shared status bar", state: "open", labels: [], related_works: [],
            sections: [{ title: "Acceptance criteria", body: "- [ ] AC-1: The bar says how many agents work." }] },
        });
        if (message.kind === "load_specs" && specs && message.issue) this.emit({ kind: "task_specs", request_id: message.request_id, specs: [{ id: "status-bar", title: "The status bar", status: "current",
          rules: Array.from({ length: 6 }, (_, index) => ({ id: `FR-00${index + 1}`, nodes: [{ type: "paragraph", children: [{ type: "text", text: `Rule ${index + 1} of the bar. ${"It says what runs. ".repeat(30)}` }] }] })) }] });
        else if (message.kind === "load_specs" && specs) {
          const source = { branch: "develop", commit: "0123456789abcdef0123456789abcdef01234567", committed_at: "2026-12-24T10:00:00Z" };
          const item = (id: string, number: number) => ({ id, nodes: [{ type: "paragraph", children: [{ type: "text", text: `The text of ${id}.` }] }],
            progress: { state: "open", issues: [{ number, title: `Task ${number}`, open: true }], evidence: null } });
          this.emit(message.spec ? { kind: "spec_detail", request_id: message.request_id, view: {
            source, spec: (specs as any[])[0], url: null, sections: [{ kind: "requirements", heading: "Requirements", entries: [item("FR-001", 7015), item("FR-002", 7016)] }],
          } } : { kind: "specs", request_id: message.request_id, view: { source, specs, unreadable: [] } });
        }
        if (message.kind === "load_pm_reports" && requests) this.emit({
          kind: "pm_reports", id: message.id, session_id: "pm-session", request_id: message.request_id, version: { epoch: "e", revision: 1 },
          snapshot: message.version === null, current: { request_tasks: { state: "ready", revision: 1, total: requests.length, pending_intake: 1, tasks: requests } },
        });
        if (message.kind === "load_pm_request_task") this.emit({
          kind: "pm_request_task", id: message.id, request_id: message.request_id, result: { state: "detail", key: message.task_key, revision: 1, detail: requestDetail },
        });
        if (message.kind === "load_themes") this.emit({ kind: "themes", request_id: message.request_id, view: view() });
        if (message.kind === "change_theme") {
          const at = "2026-12-26T05:00:00Z";
          const theme = [...current, ...ended].find(item => item.number === message.number);
          const others = (list: any[]) => list.filter(item => item !== theme);
          if (message.change === "describe") current = current.map(item => item === theme ? { ...item, ...message.words, summary: message.words.purpose } : item);
          if (message.change === "stop") {
            current = others(current);
            ended = [{ ...theme, state: { kind: "stopped", at, queued: [7015] } }, ...ended];
          }
          if (message.change === "restart") {
            ended = others(ended);
            current = [...current, { ...theme, state: null }];
          }
          if (message.change === "unfinished") {
            ended = others(ended);
            current = [...current, { ...theme, state: { kind: "reopened", at, why: message.why } }];
          }
          this.emit({ kind: "themes", request_id: message.request_id, view: view() });
        }
        // The Project Manager took what the page told it.
        if (message.kind === "home_pm_send") this.emit({ kind: "pane_send_result", ok: true, window_id: "tab-1::pm", error: null, request_id: message.request_id });
        if (message.kind === "delete_theme") {
          if (refuseDelete) {
            this.emit({ kind: "theme_error", request_id: message.request_id, message: refuseDelete });
            return;
          }
          current = current.filter(theme => theme.number !== message.number);
          this.emit({ kind: "themes", request_id: message.request_id, view: view() });
        }
      }
      close() {
        (this as any).readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }
      emit(payload: unknown) {
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })), 0);
      }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, {
    themes, endedThemes: options.ended ?? [], refuseDelete: options.refuseDelete ?? null, appOrigin: new URL(APP_URL).origin,
    requests: options.requests ?? null, requestDetail: options.requestDetail ?? null, specs: options.specs ?? null,
    theme: test.info().project.name.includes("light") ? "light" : "dark",
  });
}

const sentOf = (page: Page, kind: string): Promise<Sent[]> =>
  page.evaluate(kind => (window as any).__themesSent.filter((message: Sent) => message.kind === kind), kind);

test.describe("Themes", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  async function open(page: Page, themes: unknown[], options: BackendOptions = {}) {
    await installEmbeddedRoutes(page);
    await installThemesBackend(page, themes, options);
    await page.goto(APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", test.info().project.name.includes("light") ? "light" : "dark");
    await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
    await expect(page.locator(".knowledge-row").first()).toBeVisible();
    return { tasks: page.locator(".tasks-screen"), screen: page.locator(".project-themes[data-themes-view]") };
  }
  const section = (page: Page, number: number | string) => page.locator(`[data-task-section="${number}"]`);

  test("a theme opens from the Tasks screen and an issue under it opens there (AC-1, AC-2)", async ({ page }, info) => {
    const errors = captureErrors(page);
    const { tasks, screen } = await open(page, THEMES);

    await expect(tasks.locator(".task-section h2")).toHaveText(["Full screen refresh", "Daemon shutdown fix", "Tasks without a theme"]);
    await expect(section(page, 7007).locator(".knowledge-row-title")).toHaveText(["End-to-end regression check", "Shared status bar"]);
    await expect(section(page, 7007).locator(".task-tally")).toHaveText("1 of 4 tasks finished");
    await expect(section(page, 7007).locator(".task-section__name")).toContainText("ThemeFull screen refreshRebuild every screen around the conversation");
    await expect(section(page, "none").locator(".theme-kind")).toHaveCount(0);
    await expect(section(page, 7541)).toContainText("Almost done");
    await expect(section(page, "none").locator(".knowledge-row-title")).toHaveText(["Task of its own"]);
    // AC-2: the number the backend counted.
    await expect(tasks.locator('[data-count="done-today"]')).toHaveText("5");
    // The ring is drawn: a quarter of the way round for one of four issues.
    const ring = section(page, 7007).locator(".task-tally .progress-ring__fill");
    await expect.poll(() => ring.evaluate(node => {
      const { strokeDasharray, strokeDashoffset } = getComputedStyle(node);
      return Math.round((1 - parseFloat(strokeDashoffset) / parseFloat(strokeDasharray)) * 100);
    })).toBe(25);
    await page.screenshot({ path: info.outputPath("themes-list.png"), fullPage: true });

    await section(page, 7007).getByRole("button", { name: "Open theme" }).click();
    await expect(page.locator('.project-screens [data-surface="issues"]')).toHaveAttribute("aria-current", "page");
    await expect(screen).toHaveAttribute("data-themes-view", "theme");
    await expect(screen.getByRole("heading", { level: 1, name: "Full screen refresh", exact: true })).toBeFocused();
    await expect(screen.locator("header .theme-kind")).toHaveText("Theme");
    await expect(screen.locator("[data-theme-progress]")).toContainText("1 of 4 tasks finished · 3 left");
    await expect(screen.getByRole("link", { name: "On GitHub: Issue #7007" })).toHaveAttribute("href", "https://github.com/example/repo/issues/7007");
    await expect(screen).toContainText("Rebuild every screen around the conversation");
    const issues = screen.locator("[data-theme-issues] [data-theme-issue]");
    await expect(issues).toHaveCount(4);
    await expect(issues.nth(2)).toContainText("Finished");
    // An open task says what its row on the Tasks screen says; one of another repository only that it is open.
    await expect(issues.nth(0).locator(".task-row__state")).toHaveText("Not queued");
    await expect(issues.nth(0).locator(".task-mark")).toHaveAttribute("data-state", "idle");
    await expect(issues.nth(3).locator(".project-themes__badge")).toHaveText("Open");
    await expect(issues.nth(3)).toHaveAttribute("href", "https://github.com/example/design/issues/12");
    await page.screenshot({ path: info.outputPath("theme-detail.png"), fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    await issues.nth(0).scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("theme-tasks-390.png") });
    await page.screenshot({ path: info.outputPath("theme-detail-390.png"), fullPage: true });
    await page.setViewportSize({ width: 1280, height: 720 });

    // A completed issue opens the same way as an open one.
    await issues.nth(2).click();
    await expect(screen).toBeHidden();
    await expect.poll(async () => (await sentOf(page, "select_knowledge_bridge_entry")).at(-1)?.number).toBe(7021);

    expect(errors, "zero console/page errors").toEqual([]);
  });

  // issue-window-sole-work-surface FR-083 to FR-085.
  test("what was asked of the PM stands under the tasks, and one request opens on its page", async ({ page }, info) => {
    const errors = captureErrors(page);
    const { tasks } = await open(page, THEMES, {
      requests: [
        { key: "report", source_key: "f".repeat(64), parent_key: null, title: "Send the sales report every Monday", status: "in_progress", assignee: null, wait_reason: null,
          next_action: "Check the numbers of last week", review_required: false, child_progress: { total: 2, completed: 1, cancelled: 0 } },
        { key: "data", parent_key: "report", title: "Collect the sales data", status: "completed", assignee: null, wait_reason: null, next_action: null, review_required: false },
      ],
      requestDetail: {
        status: "in_progress", condition_revision: 1, review_generation: 1, review_required: false,
        original: { text: "Can you send me the sales report every Monday morning?" }, purpose: { text: "Know last week's sales before the Monday meeting." },
        editable_draft: { id: "", title: "Send the sales report every Monday", purpose: "Know last week's sales before the Monday meeting.",
          completion_conditions: ["The report arrives before 9 AM"], issue_numbers: [7015], goal_ids: [], assignee: null },
        issue_numbers: [7015], unverified: false,
        completion_conditions: [{ text: "The report arrives before 9 AM" }], completion_condition_total: 1, evidence: [], evidence_total: 0,
        history: [{ revision: 1, action: "decompose", actor_kind: "pm", actor_id: { text: "pm" }, at: "2026-12-26T01:00:00Z", reason: { text: "Asked on Home" } }], history_total: 1,
      },
    });
    const asked = section(page, "asked");
    await expect(asked.locator(".task-tally")).toHaveText("1 open · 1 ended");
    await expect(asked.locator("[data-request]")).toHaveCount(0);
    await asked.getByRole("button", { name: "What you asked the PM" }).click();
    await expect(asked.locator("[data-request]")).toHaveCount(2);
    await expect(asked).toContainText("1 message is not sorted into requests yet.");
    const words = asked.locator('[data-request="report"] .task-row__title');
    expect(await words.evaluate(node => node.getClientRects()[0].width), "the title takes the row, not the place of a mark").toBeGreaterThan(300);
    await asked.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("requests-list.png") });

    await asked.locator('[data-request="report"] button').click();
    const request = page.locator("[data-request-page]");
    await expect(request.getByRole("heading", { level: 1, name: "Send the sales report every Monday" })).toBeFocused();
    await expect(page.locator('.project-screens [data-surface="issues"]')).toHaveAttribute("aria-current", "page");
    await expect(request.locator("[data-request-original]")).toContainText("Can you send me the sales report");
    await expect(request.locator("[data-request-message]")).toBeVisible();
    await expect(request.locator('[data-request-task="7015"]')).toBeVisible();
    await page.screenshot({ path: info.outputPath("request-page.png"), fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    expect(await request.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath("request-page-390.png"), fullPage: true });
    await request.locator("[data-request-correct]").click();
    await expect(request.getByLabel("Title")).toBeFocused();
    await page.screenshot({ path: info.outputPath("request-correct-390.png"), fullPage: true });
    await request.getByRole("button", { name: "Cancel", exact: true }).click();
    await page.setViewportSize({ width: 1440, height: 900 });
    await request.locator('[data-request-change="cancel"]').click();
    const dialog = page.locator("[data-request-dialog]");
    await expect(dialog.getByRole("button", { name: "Cancel request", exact: true })).toBeDisabled();
    await page.screenshot({ path: info.outputPath("request-cancel.png") });
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await request.locator("[data-request-back]").click();
    await expect(tasks).toBeVisible();
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // issue-window-sole-work-surface AC-086, specs-screen AC-007.
  test("a task names its theme and its spec, and the spec is read inside Tasks", async ({ page }, info) => {
    const errors = captureErrors(page);
    const { tasks, screen } = await open(page, THEMES, { specs: [{ id: "status-bar", area: "gui", title: "The status bar", version: 2, revision: 1, status: "current",
      issues: [7015], depends_on: [], purpose: "Says what runs.", requirements: 2, acceptance: 0 }] });
    const detail = page.locator(".knowledge-detail-pane"), specs = page.locator(".project-specs"), list = specs.locator("[data-specs-list]");
    const marked = page.locator('.project-screens [data-surface][aria-current="page"]');
    await tasks.locator('.knowledge-row[data-issue-number="7015"] .knowledge-row-select').click();
    await expect(detail.locator(".task-theme")).toHaveText("ThemeFull screen refresh›");
    await expect(detail.locator(".task-spec")).toContainText("Spec: The status bar");
    const rules = detail.locator(".task-spec__rules > li:visible");
    await expect(rules).toHaveCount(4);
    expect(await rules.first().evaluate(node => node.getBoundingClientRect().height), "a long rule is cut after three lines").toBeLessThan(90);
    await detail.locator(".task-spec summary").click();
    await expect(rules).toHaveCount(6);
    await expect(detail.getByRole("button", { name: "Close task", exact: true })).toBeVisible();
    await expect(detail.getByRole("button", { name: /\bIssue\b/ })).toHaveCount(0);
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await page.screenshot({ path: info.outputPath(`task-details-${width}.png`) });
      await detail.locator('[data-open-spec="status-bar"]').click();
      await expect(specs.getByRole("heading", { level: 2, name: "The status bar" })).toBeVisible();
      await expect(list).toBeHidden();
      await expect(marked).toHaveAttribute("data-surface", "issues");
      await expect(specs.locator('[data-spec-item="FR-001"]')).toContainText("This task");
      await expect(specs.locator('[data-spec-item="FR-002"]')).toContainText("#7016");
      expect(await specs.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: info.outputPath(`task-spec-${width}.png`) });
      await specs.getByRole("button", { name: "Shared status bar" }).click();
      await expect(detail.locator(".task-spec")).toBeVisible();
      await expect(specs).toBeHidden();
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await chooseInNavigation(page, '.project-screens [data-surface="specs"]');
    await expect(marked).toHaveAttribute("data-surface", "specs");
    await expect(list).toBeVisible();
    await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
    await tasks.locator('.knowledge-row[data-issue-number="7015"] .knowledge-row-select').click();
    await detail.locator(".task-theme").click();
    await expect(screen.getByRole("heading", { level: 1, name: "Full screen refresh", exact: true })).toBeFocused();
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("a project without themes shows its tasks without theme headings (AC-3)", async ({ page }, info) => {
    const errors = captureErrors(page);
    const { tasks } = await open(page, []);

    await expect(tasks.locator(".task-section h2")).toHaveText(["Tasks"]);
    await expect(tasks.locator(".knowledge-row")).toHaveCount(3);
    await expect(tasks.locator("[data-open-theme]")).toHaveCount(0);
    await expect(tasks.locator('[data-count="done-today"]')).toHaveText("5");
    await page.screenshot({ path: info.outputPath("themes-empty.png"), fullPage: true });
    expect(await sentOf(page, "load_themes"), "the screen reads the themes once").toHaveLength(1);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("deleting a theme asks first and names what happens to its issues (A-23)", async ({ page }, info) => {
    const errors = captureErrors(page);
    const { tasks, screen } = await open(page, THEMES);
    await tasks.locator('[data-open-theme="7007"]').click();

    const trigger = screen.getByRole("button", { name: "Delete theme" });
    await trigger.click();
    const dialog = page.getByRole("dialog", { name: "Delete this theme?" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await expect(dialog).toContainText('"Full screen refresh" leaves the Tasks screen: GitHub Issue #7007 is closed on GitHub as not planned.');
    await expect(dialog).toContainText("The 4 tasks under it stay as they are.");
    await expect(dialog).toContainText("Nothing is erased. Reopen the Issue on GitHub to bring the theme back.");
    await page.screenshot({ path: info.outputPath("theme-delete-dialog.png") });

    // Escape cancels and hands focus back; nothing was deleted.
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(trigger).toBeFocused();
    expect(await sentOf(page, "delete_theme")).toEqual([]);

    await trigger.click();
    await dialog.getByRole("button", { name: "Delete theme" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(screen).toBeHidden();
    await expect(page.getByText("Theme #7007 was deleted", { exact: true })).toBeVisible();
    // Its tasks stay, under no theme.
    await expect(section(page, 7007)).toHaveCount(0);
    await expect(section(page, "none").locator(".knowledge-row")).toHaveCount(3);
    const deletes = await sentOf(page, "delete_theme");
    expect(deletes.map(message => message.number)).toEqual([7007]);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("a theme recorded from the conversation leads back to it (Issue #7644)", async ({ page }, info) => {
    const errors = captureErrors(page);
    const recorded = {
      number: 7800, title: "Search in the log screen", summary: "Add search to the log screen.",
      url: "https://github.com/example/repo/issues/7800", issues_total: 0, issues_completed: 0, issues: [],
      recorded_from: { session_id: "pm-session", message_id: "native-turn", recorded_at: "2026-11-23T10:00:00Z" },
    };
    const { tasks, screen } = await open(page, [recorded, ...THEMES]);
    // A theme made on GitHub has no conversation to open.
    await tasks.locator('[data-open-theme="7007"]').click();
    await expect(screen.locator("[data-theme-issues]")).toBeVisible();
    await expect(screen.locator("[data-theme-origin]")).toHaveCount(0);
    await screen.locator("[data-themes-back]").click();

    await expect(section(page, 7800)).toContainText("No tasks yet");
    await expect(section(page, 7800)).toContainText("The PM is planning this theme. Its tasks appear here.");
    await tasks.locator('[data-open-theme="7800"]').click();
    const origin = screen.locator("[data-theme-origin]");
    await expect(origin).toContainText("The PM made this theme from your conversation on");
    await expect(screen.locator("[data-theme-no-issues]")).toContainText("No tasks sit under this theme yet.");
    await page.screenshot({ path: info.outputPath("theme-recorded.png"), fullPage: true });

    await origin.getByRole("button", { name: "Show it" }).click();
    await expect(page.locator('.project-screens__tab[aria-current="page"]')).toHaveText("PM");
    await expect(page.locator(".gwt-home__msg.is-highlighted")).toContainText(recorded.summary);
    await expect(page.locator(".gwt-home__msg.is-highlighted")).toBeFocused();
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // theme-management FR-019, FR-021, FR-022.
  test("a theme gets its conditions, is stopped, and is started again", async ({ page }, info) => {
    const errors = captureErrors(page);
    const { tasks, screen } = await open(page, THEMES);
    await tasks.locator('[data-open-theme="7007"]').click();
    await expect(screen.locator("[data-theme-conditions]")).toContainText("Every task under it is finished.");
    await screen.getByRole("button", { name: "Edit", exact: true }).click();
    await expect(screen.getByLabel("What this theme is for")).toBeFocused();
    await screen.getByLabel(/^Done when/).fill("Every screen is rebuilt\nThe old screens are gone");
    await page.screenshot({ path: info.outputPath("theme-edit.png"), fullPage: true });
    await screen.getByRole("button", { name: "Save" }).click();
    await expect(screen.locator("[data-theme-conditions] li")).toHaveText(["Every screen is rebuilt", "The old screens are gone"]);
    await page.screenshot({ path: info.outputPath("theme-conditions.png"), fullPage: true });

    const stop = screen.getByRole("button", { name: "Stop theme…" });
    await stop.click();
    const dialog = page.getByRole("dialog", { name: "Stop this theme?" });
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await page.screenshot({ path: info.outputPath("theme-stop-dialog.png") });
    await page.keyboard.press("Escape");
    await expect(stop).toBeFocused();
    await stop.click();
    await dialog.getByRole("button", { name: "Stop theme" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(screen.locator('[data-theme-state="stopped"]')).toContainText("Its waiting tasks left the queue.");
    await page.screenshot({ path: info.outputPath("theme-stopped.png"), fullPage: true });

    // On the Tasks screen it is folded, after what goes on.
    await screen.locator("[data-themes-back]").click();
    await expect(section(page, 7007)).toContainText("Stopped");
    await expect(section(page, 7007).locator(".knowledge-row")).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("themes-list-stopped.png"), fullPage: true });
    await tasks.locator('[data-open-theme="7007"]').click();
    await screen.getByRole("button", { name: "Start again" }).click();
    await expect(screen.locator("[data-theme-state]")).toHaveCount(0);
    await expect(screen.getByRole("button", { name: "Stop theme…" })).toBeVisible();
    expect((await sentOf(page, "change_theme")).map(message => (message as { change?: string }).change)).toEqual(["describe", "stop", "restart"]);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // theme-management FR-023, FR-024. The narrow page is the phone.
  test("a finished theme shows its evidence and can be put back", async ({ page }, info) => {
    const errors = captureErrors(page);
    await page.setViewportSize({ width: 390, height: 844 });
    const finished = { ...THEMES[1], purpose: "The daemon stops cleanly.", done_when: ["It stops on a signal", "No work is lost"], state: {
      kind: "done", at: "2026-12-26T05:00:00Z", met: [
        { condition: "It stops on a signal", evidence: "Issue #7542, checked on macOS and Linux" },
        { condition: "No work is lost", evidence: "Issue #7543 and the regression test of Issue #7544" }],
    } };
    const { tasks, screen } = await open(page, THEMES.slice(0, 1), { ended: [finished] });
    await tasks.locator('[data-open-theme="7541"]').click();
    await expect(screen.locator("[data-theme-conditions]")).toContainText("Shown by: Issue #7542, checked on macOS and Linux");
    await page.screenshot({ path: info.outputPath("theme-finished-390.png"), fullPage: true });
    await screen.getByRole("button", { name: "Not finished yet" }).click();
    const dialog = page.getByRole("dialog", { name: "What is still missing?" });
    await expect(dialog.getByLabel("What is missing")).toBeFocused();
    await expect(dialog.getByRole("button", { name: "Put it back" })).toBeDisabled();
    await dialog.getByLabel("What is missing").fill("It still hangs when a seat is open.");
    await page.screenshot({ path: info.outputPath("theme-unfinished-dialog-390.png") });
    await dialog.getByRole("button", { name: "Put it back" }).click();
    await expect(screen.locator('[data-theme-state="reopened"]')).toContainText("It still hangs when a seat is open.");
    await page.screenshot({ path: info.outputPath("theme-reopened-390.png"), fullPage: true });
    expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("a refused delete stays in the dialog with the reason", async ({ page }) => {
    const errors = captureErrors(page);
    const { tasks, screen } = await open(page, THEMES, { refuseDelete: "GitHub did not close Issue #7007. Closing an Issue needs write access to the repository." });
    await tasks.locator('[data-open-theme="7007"]').click();
    await screen.getByRole("button", { name: "Delete theme" }).click();
    const dialog = page.getByRole("dialog", { name: "Delete this theme?" });
    await dialog.getByRole("button", { name: "Delete theme" }).click();
    await expect(dialog.getByRole("alert")).toContainText("GitHub did not close Issue #7007.");
    await expect(dialog.getByRole("button", { name: "Delete theme" })).toBeEnabled();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(screen.getByRole("heading", { level: 1, name: "Full screen refresh", exact: true })).toBeVisible();
    expect(errors, "zero console/page errors").toEqual([]);
  });
});
