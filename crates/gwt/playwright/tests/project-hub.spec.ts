/* Issue #4538 AC-1 / AC-3 — Hub picker and route not-found in a real
 * browser with a deterministic WebSocket backend (no live gwt required).
 * Issue #7639: the picker is the Projects view of the page at `/`; Home, its
 * other view, is covered by home-conversation.spec.ts.
 */
import { expect, test, type Page } from "@playwright/test";
import { HUB_PROJECTS_URL, HUB_URL, ORIGIN_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { gotoLiveGwt, liveGwtProjectsUrl, withLiveGwtBackendLock } from "./_helpers/live-gwt";

const projectA = { id: "tab-a", project_key: "0123456789abcdef", title: "Alpha", kind: "git" };
const projectB = { id: "tab-b", project_key: "fedcba9876543210", title: "Beta", kind: "git" };

test("live Hub recovers an unanswered repository search after reconnect", async ({ page }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, 'Requires the isolated backend');
  const errors = collectBrowserErrors(page);
  await page.addInitScript(() => {
    (window as any).__searchReads = [];
    const send = WebSocket.prototype.send;
    WebSocket.prototype.send = function (data) {
      const message = typeof data === 'string' ? JSON.parse(data) : null;
      if (message?.kind === 'github_repository_search') {
        (window as any).__searchReads.push(message);
        return; // never send test searches to GitHub
      }
      return send.call(this, data);
    };
  });
  await gotoLiveGwt(page, new URL('/', base!).href, { hub: true, enableTestBridge: true });
  await page.locator('[data-hub-action="clone"]').click();
  const dialog = page.getByRole('dialog', { name: 'Clone Project' });
  await dialog.locator('[data-clone-mode="search"]').click();
  await dialog.locator('#clone-project-search-input').fill(' fixture ');
  await dialog.locator('.clone-project-search-row button').click();
  await page.evaluate(() => (window as any).__gwtPlaywrightSockets.find((socket: WebSocket) => socket.readyState === WebSocket.OPEN).close());
  await expect.poll(() => page.evaluate(() => (window as any).__searchReads.length)).toBe(2);
  await page.evaluate(() => {
    const socket = (window as any).__gwtPlaywrightSockets.find((candidate: WebSocket) => candidate.readyState === WebSocket.OPEN);
    socket.dispatchEvent(new MessageEvent('message', { data: JSON.stringify({ kind: 'github_repository_search_results', query: 'fixture', repositories: [] }) }));
  });
  await expect(dialog.locator('.clone-project-search-row button')).toBeEnabled();
  await expect(dialog.locator('#clone-project-search-input')).toHaveValue(' fixture ');
  await expect(page.locator('html')).toHaveAttribute('data-theme', testInfo.project.name.includes('light') ? 'light' : 'dark');
  await page.screenshot({ path: testInfo.outputPath('hub-search-recovered.png') });
  expect(errors).toEqual([]);
});

test("live Clone opens the committed Project tab and offers an existing Project on duplicate", async ({ page, context }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  const sources = process.env.GWT_PLAYWRIGHT_CLONE_SOURCES;
  const destinations = process.env.GWT_PLAYWRIGHT_CLONE_DESTINATIONS;
  test.skip(!base || !sources || !destinations, "Requires the isolated local Clone fixture");
  await withLiveGwtBackendLock(base!, testInfo, async () => {
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    const errors = collectBrowserErrors(page);
    const otherHub = await context.newPage();
    const otherErrors = collectBrowserErrors(otherHub);
    let foreignCloneEvents = 0;
    otherHub.on("websocket", (socket) => socket.on("framereceived", ({ payload }) => {
      try { if (JSON.parse(String(payload)).kind.startsWith("clone_project_")) foreignCloneEvents += 1; }
      catch { /* Non-JSON frames are not Clone replies. */ }
    }));
    let project: Page | undefined;
    let duplicate: Page | undefined;
    try {
      await otherHub.goto(new URL("/?action=clone", base!).href);
      await expect(otherHub.getByRole("dialog", { name: "Clone Project" })).toBeVisible();
      await page.goto(new URL("/?action=clone", base!).href);
      const dialog = page.getByRole("dialog", { name: "Clone Project" });
      await expect(dialog).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await page.locator("#clone-project-url-input").fill(`${sources}/clone-${theme}`);
      await page.locator("#clone-project-parent-input").fill(`${destinations}/${theme}`);
      [project] = await Promise.all([page.waitForEvent("popup"), page.locator("#clone-project-start").click()]);
      const projectErrors = collectBrowserErrors(project);
      await expect(project).toHaveURL(/\/p\/[a-f0-9]{16}$/, { timeout: 60_000 });
      await expect(project.locator("#close-project-button")).toBeVisible();
      await expect(project.locator("#app")).toBeVisible();
      await expect(project).toHaveTitle(new RegExp(`clone-${theme}`));
      await expect(project.locator("html")).toHaveAttribute("data-theme", theme);
      await expect(dialog).toBeHidden();
      await expect(page.locator("[data-hub]")).toBeVisible();
      await expect(page.locator(".gwt-hub__notice a")).toHaveAttribute("href", new URL(project.url()).pathname);
      await expect(otherHub.getByRole("dialog", { name: "Clone Project" })).toBeVisible();
      await expect(otherHub.locator(".gwt-hub__notice")).toBeHidden();
      expect(foreignCloneEvents).toBe(0);
      await project.screenshot({ path: testInfo.outputPath("cloned-project.png") });

      await page.locator('[data-hub-action="clone"]').click();
      [duplicate] = await Promise.all([page.waitForEvent("popup"), page.locator("#clone-project-start").click()]);
      await expect.poll(() => duplicate!.isClosed()).toBe(true);
      await expect(dialog).toContainText(/already registered/i);
      await expect(dialog.getByRole("link", { name: "Open existing project" })).toHaveAttribute("href", new URL(project.url()).pathname);
      await page.screenshot({ path: testInfo.outputPath("clone-duplicate.png") });
      expect([...errors, ...otherErrors, ...projectErrors]).toEqual([]);
      expect(foreignCloneEvents).toBe(0);
    } finally {
      if (duplicate && !duplicate.isClosed()) await duplicate.close();
      if (project && !project.isClosed()) await project.close();
      await otherHub.close();
    }
  });
});

test("live isolated Hub opens a manual path and acknowledges an already-open Project", async ({ page }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  const projectRoot = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT;
  test.skip(!base || !projectRoot, "Requires an isolated checkout server and project path");
  await withLiveGwtBackendLock(base!, testInfo, async () => {
    const errors = collectBrowserErrors(page);
    let openedEvents = 0;
    page.on("websocket", (socket) => socket.on("framereceived", ({ payload }) => {
      try {
        if (JSON.parse(String(payload)).kind === "project_opened") openedEvents += 1;
      } catch { /* Ignore non-JSON frames. */ }
    }));
    await page.goto(liveGwtProjectsUrl(base!));
    await expect(page.locator("[data-hub]")).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    await page.getByText("Enter folder path…", { exact: true }).click();
    await page.locator("[data-open-project-path]").fill(projectRoot!);
    const notice = page.locator(".gwt-hub__notice");
    const previousOpened = openedEvents;
    await page.locator("[data-open-project-submit]").click();
    await expect.poll(() => openedEvents).toBe(previousOpened + 1);
    await expect(notice).toContainText("Opened ");
    await expect(notice.getByRole("link", { name: "Go to the project" })).toHaveAttribute("href", /^\/p\/[a-f0-9]+$/);
    const projectUrl = await notice.locator("a").getAttribute("href");
    const projects = page.locator('[data-hub-list="open"] a.gwt-hub__project');
    await expect(page.locator(`[data-hub-list="open"] a.gwt-hub__project[href="${projectUrl}"]`)).toHaveCount(1);
    const openCount = await projects.count();
    await page.locator("[data-open-project-submit]").click();
    await expect.poll(() => openedEvents).toBe(previousOpened + 2);
    await expect(notice).toContainText("Opened ");
    await expect(notice.locator("a")).toHaveAttribute("href", projectUrl!);
    await expect(projects).toHaveCount(openCount);
    await expect(page.locator(".gwt-hub__error")).toBeHidden();
    await page.screenshot({ path: testInfo.outputPath("live-hub-reopened.png") });
    await page.goto(new URL(projectUrl!, base!).href);
    await expect(page.locator("#close-project-button")).toBeVisible();
    await expect(page.locator("#project-home-link")).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Open the gwt Hub in a new tab" })).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("live-project-header.png") });
    await page.goto(new URL("/?action=clone", base!).href);
    const cloneDialog = page.getByRole("dialog", { name: "Clone Project" });
    await expect(cloneDialog).toBeVisible();
    await expect(cloneDialog).toHaveAttribute("aria-modal", "true");
    await page.screenshot({ path: testInfo.outputPath("live-tray-clone.png") });
    await cloneDialog.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(cloneDialog).toBeHidden();
    expect(errors).toEqual([]);
  });
});

function collectBrowserErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  return errors;
}

async function installRouteBackend(page: Page) {
  await page.addInitScript(({ projects }) => {
    (window as any).__gwtSent = [];
    (window as any).__gwtRouteSockets = [];
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      url: string;
      readyState = 0;
      projectKey: string | null;
      constructor(url: string) {
        super();
        this.url = url;
        this.projectKey = new URL(url).searchParams.get("repo_hash");
        (window as any).__gwtRouteSockets.push(this);
        if (!this.projectKey) (window as any).__gwtHubReply = (event: unknown) =>
          this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) }));
        setTimeout(() => {
          this.readyState = 1;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        (window as any).__gwtSent.push({ scope: this.projectKey, message });
        if (message.kind !== "frontend_ready") return;
        const known = projects.find((project: any) => project.project_key === this.projectKey);
        const reply = this.projectKey
          ? known
            ? { kind: "workspace_state", workspace: { app_version: "e2e", tabs: [{ ...known, project_root: "/fixture", workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] } }], active_tab_id: known.id, recent_projects: [] } }
            : { kind: "project_not_found", project_key: this.projectKey }
          : {
              kind: "hub_state",
              hub: {
                app_version: "9.9.9",
                projects,
                recent_projects: [{ path: "/Users/e2e/secret/beta", title: "Beta", kind: "git", project_key: projects[1].project_key }],
              },
            };
        if (reply.kind === 'workspace_state') (window as any).__gwtRouteWorkspace = reply.workspace;
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(reply) })), 0);
      }
      close() {
        this.readyState = 2;
        setTimeout(() => {
          this.readyState = 3;
          this.dispatchEvent(new CloseEvent("close"));
        }, 0);
      }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, { projects: [projectA, projectB] });
}

test.describe("Project Hub and routes", () => {
  test("Hub root catalog pulls consecutive snapshots and keeps action focus", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(new URL("/?view=projects", base || ORIGIN_URL).href);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const control = page.locator('[data-hub-action="open-folder"]');
    await expect(control).toBeVisible();
    await control.focus();
    await control.evaluate(element => { (window as any).__hubRootControl = element; });
    const literal = '<img src=x onerror="window.__hubRootExecuted=true"> Updated catalog';
    for (const [index, title] of ["First catalog", literal].entries()) {
      await page.evaluate(({ title, index, project }) => {
        (window as any).__gwtHubReply({ kind: "hub_state", hub: {
          app_version: `9.9.${20 + index}`,
          projects: [{ ...project, title }],
          recent_projects: [{ title, project_key: null, path: "/private/catalog-path" }],
        } });
      }, { title, index, project: projectA });
      await expect(page.locator(".app-foot__version")).toHaveText(`v9.9.${20 + index}`);
      const link = page.locator('[data-hub-list="open"] a.gwt-hub__project');
      await expect(link).toHaveCount(1);
      await expect(link).toHaveText(title);
      await expect(link).toHaveAttribute("href", `/p/${projectA.project_key}`);
      expect(await link.getAttribute("target")).toBeNull();
      await expect(page.locator('[data-hub-list="recent"] .is-pending')).toHaveText(title);
      await expect(control).toBeFocused();
      expect(await control.evaluate(element => element === (window as any).__hubRootControl)).toBe(true);
    }
    await expect(page.locator(".gwt-hub img")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__hubRootExecuted)).toBeUndefined();
    expect(await page.locator(".gwt-hub").textContent()).not.toContain("/private/catalog-path");
    const notice = page.locator(".gwt-hub__notice");
    const error = page.locator(".gwt-hub__error");
    for (const project of [projectA, { ...projectB, title: literal }]) {
      await page.evaluate(project => (window as any).__gwtHubReply({ ...project, kind: "project_opened" }), project);
      await expect(notice).toHaveText(`Opened ${project.title}. Go to the project`);
      await expect(notice).toBeVisible();
      await expect(notice.locator("a")).toHaveAttribute("href", `/p/${project.project_key}`);
      expect(await notice.locator("a").getAttribute("target")).toBeNull();
      await expect(control).toBeFocused();
    }
    // A new local open clears the prior result; the same server failure must
    // render again after that reset rather than being treated as unchanged.
    await page.getByText("Enter folder path…", { exact: true }).click();
    for (const message of [literal, literal, ""]) {
      await page.locator("[data-open-project-path]").fill("/private/open-path");
      await page.locator("[data-open-project-submit]").click();
      await expect(notice).toBeHidden();
      await expect(error).toBeHidden();
      await control.focus();
      await page.evaluate(message => (window as any).__gwtHubReply({ kind: "project_open_error", message }), message);
      await expect(error).toHaveText("Home could not open the project. Its workspace is unavailable here. Check the folder and your access, then try again.");
      await expect(error).toBeVisible();
      await expect(control).toBeFocused();
      expect(await control.evaluate(element => element === (window as any).__hubRootControl)).toBe(true);
    }
    await expect(page.locator(".gwt-hub img")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__hubRootExecuted)).toBeUndefined();
    await page.screenshot({ path: testInfo.outputPath("hub-root-catalog.png"), fullPage: true });
    expect(errors).toEqual([]);
  });

  test("Issue #8123 keeps project actions distinct and the footer outside the scrolling list", async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1024, height: 600 });
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(HUB_PROJECTS_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const projects = Array.from({ length: 16 }, (_, index) => {
      const project_key = index.toString(16).padStart(16, "a");
      return { ...projectA, id: `tab-${index}`, project_key, title: `Project ${index}`,
        owner_health: { project_key, state: "healthy", detail: null },
        autonomy: { monitor_enabled: true, pm_paused: true, active_agents: 0 } };
    });
    await page.evaluate(projects => (window as any).__gwtHubReply({ kind: "hub_state", hub: {
      app_version: "9.9.9", projects, recent_projects: [], orphan_daemons: [],
    } }), projects);
    const rows = page.locator('[data-hub-list="open"] [data-project-row]');
    await expect(rows).toHaveCount(projects.length);
    const first = rows.first();
    await expect(first.locator("[data-project-autonomy-state]")).toHaveText("Running without the PM");
    const buttons = first.getByRole("button");
    await expect(buttons).toHaveText(["Start", "Stop…", "Close Project"]);
    expect.soft(await buttons.evaluateAll(nodes => nodes.map(node => getComputedStyle(node).borderTopStyle)))
      .toEqual(["solid", "solid", "solid"]);
    const main = page.locator("[data-hub]");
    const footer = page.locator("footer.app-foot");
    for (const end of [false, true]) {
      await main.evaluate((node, end) => { node.scrollTop = end ? node.scrollHeight : 0; }, end);
      const box = await footer.boundingBox();
      expect.soft(box!.y + box!.height).toBeCloseTo(600, 0);
      const content = await main.boundingBox();
      expect(content!.y + content!.height).toBeLessThanOrEqual(box!.y);
      await expect(end ? main.locator('[data-hub-action="open-folder"]') : first).toBeInViewport({ ratio: 1 });
      await page.screenshot({ path: testInfo.outputPath(end ? "bottom.png" : "top.png") });
    }
  });

  // Issue #8079: the Projects list matches mock v3 — a name-and-open list,
  // one add group below it, spaced states, no internal strings, v3 tokens.
  test("Issue #8079 Projects is a mock v3 list with spaced states and no internal strings", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(HUB_PROJECTS_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const execution = { project_key: projectA.project_key, generation: 2, revision: 4, choice: "continue",
      effective_state: "waiting", start_reason: "user_continue", observed_at: "2026-11-03T10:00:00Z", degraded: false };
    await page.evaluate(({ projectA, projectB, execution }) => (window as any).__gwtHubReply({ kind: "hub_state", hub: {
      app_version: "9.9.9",
      projects: [{ ...projectA, execution, owner_health: { project_key: projectA.project_key, state: "healthy", detail: null },
        autonomy: { monitor_enabled: true, pm_paused: false, active_agents: 0 } }],
      recent_projects: [{ ...projectA, path: "/fixture/alpha", execution }, { ...projectB, path: "/fixture/beta" }],
      orphan_daemons: [],
    } }), { projectA, projectB, execution });
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: "home_conversation", request_id: 1, pm: { name: "Hikari" }, projects: [] }));
    const view = page.locator("[data-hub-projects]");
    const row = view.locator(`[data-hub-list="open"] [data-project-row="${projectA.project_key}"]`);
    await expect(row.locator("a.gwt-hub__project")).toHaveText("Alpha");
    await expect(row.getByRole("link", { name: "Issues of Alpha" })).toHaveAttribute("href", `/p/${projectA.project_key}?view=issues`);
    await expect(row.getByRole("link", { name: "Settings of Alpha" })).toHaveAttribute("href", `/p/${projectA.project_key}?view=project-settings`);
    await expect(view.locator(`a[data-project-key="${projectA.project_key}"]`)).toHaveCount(1);
    await expect(view.locator('[data-hub-list="recent"] a')).toHaveText(["Beta"]);
    await expect(view.locator("[data-hub-search]")).toBeHidden();
    await expect(view.locator('[data-hub-list="orphans"]')).toBeHidden();
    await expect(view).not.toContainText(/Saved choice|window open|awaiting shutdown|2026-11-03/i);
    const add = view.locator("[data-hub-add]");
    await expect(add.locator('[data-hub-action="open-folder"]')).toBeVisible();
    await expect(add.locator('[data-hub-action="clone"]')).toBeVisible();
    await expect(page.locator(".app-foot")).not.toContainText("Hikari");
    // "Ready" and "Running" are two items with space between them.
    const ready = row.locator("[data-project-health]");
    const running = row.locator("[data-project-autonomy-state]");
    await expect(ready).toHaveText("Ready");
    await expect(running).toHaveText("Running");
    const [a, b] = [await ready.boundingBox(), await running.boundingBox()];
    expect(b!.x - (a!.x + a!.width), "the states do not touch").toBeGreaterThanOrEqual(4);
    // The v3 taste: no grid texture and no uppercase headings.
    const look = await page.evaluate(() => {
      const style = (selector: string) => getComputedStyle(document.querySelector(selector)!);
      return {
        backgrounds: [style("body").backgroundImage, style(".gwt-hub-page").backgroundImage, style(".gwt-hub").backgroundImage],
        transforms: [...document.querySelectorAll(".gwt-hub h1, .gwt-hub h2")].map(element => getComputedStyle(element).textTransform),
      };
    });
    expect(look.backgrounds).toEqual(["none", "none", "none"]);
    expect(new Set(look.transforms)).toEqual(new Set(["none"]));
    await page.screenshot({ path: testInfo.outputPath(`issue-8079-projects-${theme}.png`), fullPage: true });
    expect(errors).toEqual([]);
  });

  test("the list says what today brought and what starts next, and a phone switches the project", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    const say = (event: unknown) => page.evaluate(event => (window as any).__gwtHubReply(event), event);
    const row = (project: typeof projectA, more = {}) => ({ project_key: project.project_key, title: project.title,
      running: 0, error: false, pm_error: false, disconnected: false, next: [], ...more });
    const side = { kind: "side_list", full: true, tasks: [], removed: [], pm: "running", projects: [
      row(projectA, { running: 2, next: [{ issue_number: 40, title: "Say why a task has not started", position: 1 }, { issue_number: 41, title: "Keep the draft when the page reloads", position: 2 }] }),
      row(projectB, { pm_error: true, next: [{ issue_number: 7, title: "Resize the photos before they are sent", position: 1 }] })] };
    await page.goto(new URL("/?view=projects", base || ORIGIN_URL).href);
    await expect.poll(() => page.evaluate(() => (window as any).__gwtSent.filter(({ message }: any) => message.kind === "load_today").length)).toBe(1);
    const view = page.locator("[data-hub-projects]");
    await expect(view.locator("[data-hub-now]")).toHaveCount(0);
    await say(side);
    await say({ kind: "machine_settings", worker_count: 5, speed: "normal", projects_folder: "" });
    await say({ kind: "today", request_id: 1, finished: { count: 5, unread_projects: 0 }, landed: { count: 4, unread_projects: 1 } });
    await say({ kind: "update_state", state: "available", current: "9.9.9", latest: "9.9.10" });
    await expect(view.locator("[data-today]")).toHaveText(["5 tasks finished", "4+ pull requests landed"]);
    await expect(view.locator("[data-at-once]")).toContainText("3 more can start");
    const next = view.locator('[data-hub-list="next"] a');
    await expect(next).toHaveCount(3);
    await expect(next.first()).toHaveAttribute("href", `/p/${projectA.project_key}?issue=40`);
    await expect(page.locator('[data-destination="updates"] .app-head__pill')).toHaveText("Update");
    await expect(page.locator('[data-destination="pm"] .app-head__state')).toHaveText("Running");
    await expect(page.locator(`[data-side-project="${projectB.project_key}"] .task-mark`)).toHaveAttribute("title", "The PM stopped with an error");
    await page.screenshot({ path: testInfo.outputPath(`projects-today-${theme}.png`), fullPage: true });
    const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
    await page.setViewportSize({ width: 390, height: 844 });
    expect(await fits()).toBe(true);
    await next.last().scrollIntoViewIfNeeded();
    await page.screenshot({ path: testInfo.outputPath(`projects-today-phone-${theme}.png`) });

    await page.goto(new URL(`/p/${projectA.project_key}?view=needs`, base || ORIGIN_URL).href);
    const name = page.locator("[data-project-switch]");
    await expect(name).toHaveText("Alpha");
    await say(side);
    await name.click();
    const menu = page.getByRole("navigation", { name: "Switch project" });
    await expect(menu.locator("[data-switch-project]")).toHaveCount(2);
    await expect(menu.locator(`[data-switch-project="${projectA.project_key}"]`)).toHaveAttribute("aria-current", "page");
    // Nothing of the page lies over the menu.
    expect(await menu.locator("[data-switch-project]").first().evaluate(element => {
      const box = element.getBoundingClientRect();
      return element.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
    })).toBe(true);
    expect(await fits()).toBe(true);
    await page.screenshot({ path: testInfo.outputPath(`project-switch-phone-${theme}.png`) });
    await page.keyboard.press("Escape");
    await expect(menu).toBeHidden();
    await expect(name).toBeFocused();
    await name.click();
    await menu.locator(`[data-switch-project="${projectB.project_key}"]`).click();
    await expect(page).toHaveURL(new RegExp(`/p/${projectB.project_key}\\?view=chat$`));
    await page.setViewportSize({ width: 1280, height: 900 });
    await expect(name).toBeHidden();
    await expect(page.locator(".app-head__project .app-head__project-name")).toHaveText("Beta");
    expect(errors).toEqual([]);
  });

  test("Project hub catalog pulls consecutive snapshots without replacing active controls", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(new URL(`/p/${projectA.project_key}`, base || ORIGIN_URL).href);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect(page.locator("#close-project-button")).toBeVisible();
    // The initial workspace also writes the version. Wait for it to render
    // before delivering the two catalog updates under test.
    await expect(page).toHaveTitle(/Alpha/);
    const control = page.locator('.project-screens [data-surface="issues"]');
    await control.focus();
    await control.evaluate(element => { (window as any).__hubCatalogControl = element; });
    const emit = (hub: Record<string, unknown>) => page.evaluate(hub => {
      (window as any).__gwtHubReply({ kind: "hub_state", hub });
    }, hub);
    for (const version of ["9.9.10", "9.9.11"]) {
      await emit({ app_version: version, projects: [projectA, projectB], recent_projects: [] });
      await expect(page.locator("#app-version")).toHaveText(`v${version}`);
      await expect(page.locator("#close-project-button")).toBeVisible();
      await expect(page.locator("#project-picker")).not.toHaveClass(/visible/);
      await expect(control).toBeFocused();
      expect(await control.evaluate(element => element === (window as any).__hubCatalogControl)).toBe(true);
    }
    expect(await page.evaluate(() => (window as any).__gwtRouteSockets.filter((socket: any) =>
      socket.projectKey === "0123456789abcdef").length)).toBe(1);
    // The recent list belongs to the picker, so expose it by removing the
    // current Project from the catalog before updating its entries.
    const literal = '<img src=x onerror="window.__hubCatalogExecuted=true"> Recent catalog';
    for (const [index, title] of ["First recent catalog", literal].entries()) {
      await emit({ app_version: `9.9.${12 + index}`, projects: [projectB],
        recent_projects: [{ path: "/fixture/recent", title, kind: "git" }] });
      await expect(page.locator("#app-version")).toHaveText(`v9.9.${12 + index}`);
      await expect(page.locator("#project-picker")).toBeVisible();
      await expect(page.locator(".recent-project-row")).toHaveCount(1);
      await expect(page.locator(".recent-project-title")).toHaveText(title);
    }
    await expect(page.locator(".recent-project-row img")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__hubCatalogExecuted)).toBeUndefined();
    await page.locator(".recent-project-row").click();
    await expect.poll(() => page.evaluate(() => (window as any).__gwtSent.some((entry: any) =>
      entry.scope === null && entry.message.kind === "reopen_recent_project"
      && entry.message.path === "/fixture/recent"))).toBe(true);
    await page.screenshot({ path: testInfo.outputPath("hub-catalog.png"), fullPage: true });
    expect(errors).toEqual([]);
  });

  test("Project not-found state fences other projects and closes route connections", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme),
      testInfo.project.name.includes("light") ? "light" : "dark");
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(new URL(`/p/${projectA.project_key}`, base || ORIGIN_URL).href);
    await expect(page.locator("#close-project-button")).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    await page.clock.install();
    const emit = (key: string) => page.evaluate(({ key, projectKey }) => {
      const sockets = (window as any).__gwtRouteSockets.filter((socket: any) =>
        socket.projectKey === projectKey && socket.readyState === 1);
      if (!sockets.length) throw new Error("Project socket is not open");
      if (key === projectKey) sockets[0].dispatchEvent(new MessageEvent('message', {
        data: JSON.stringify({ kind: 'workspace_state', workspace: (window as any).__gwtRouteWorkspace }),
      }));
      sockets[0].dispatchEvent(new MessageEvent("message", {
        data: JSON.stringify({ kind: "project_not_found", project_key: key }),
      }));
    }, { key, projectKey: projectA.project_key });
    await emit(projectB.project_key);
    await page.clock.runFor(100);
    await expect(page.locator("[data-route-not-found]")).toHaveCount(0);
    await expect(page.locator("#close-project-button")).toBeVisible();
    await emit(projectA.project_key);
    await page.clock.runFor(100);
    const view = page.locator("[data-route-not-found]");
    await expect(view).toBeVisible();
    await expect(page).toHaveTitle("gwt — Project not found");
    await expect(view.locator("a")).toHaveAttribute("href", "/");
    await expect(page.locator("#app")).toHaveCount(0);
    expect(await view.textContent()).not.toMatch(/\/fixture|secret|[A-Z]:\\/);
    const sockets = await page.evaluate(() => (window as any).__gwtRouteSockets.map((socket: any) => socket.readyState));
    expect(sockets.length).toBeGreaterThanOrEqual(2);
    expect(sockets.every((state: number) => state === 3)).toBe(true);
    await page.clock.fastForward(30_000);
    expect(await page.evaluate(() => (window as any).__gwtRouteSockets.length)).toBe(sockets.length);
    await expect(page.locator('.connection-overlay')).toHaveCount(0);
    await expect(page.locator('.render-degradation-banner')).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("project-not-found-state.png") });
    await view.getByRole('link', { name: 'Go to Hub' }).click();
    await expect(page.locator('[data-hub]')).toBeVisible();
    await expect(page).toHaveTitle('gwt — Home');
    expect(errors).toEqual([]);
  });

  test("tray Open Project URL opens the folder picker without another click", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(`${HUB_URL}?action=open-folder`);
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    await expect(page.locator('[data-hub-action="open-folder"]')).toHaveText("Choosing folder…");
    await expect.poll(() => page.evaluate(() => (window as any).__gwtSent
      .filter((entry: any) => entry.message.kind === "open_project_dialog").length)).toBe(1);
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: "picker_started", purpose: "open", request_id: 1 }));
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: "picker_cancelled", purpose: "open", request_id: 1 }));
    await expect(page.locator('[data-hub-action="open-folder"]')).toHaveText("Open Folder…");
    await page.screenshot({ path: testInfo.outputPath("tray-open-project.png") });
    expect(errors).toEqual([]);
  });

  test("tray Clone URL opens the shared clone dialog without another click", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(`${HUB_URL}?action=clone`);
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    const dialog = page.getByRole("dialog", { name: "Clone Project" });
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveClass(/modal-shell/);
    await expect(dialog).toHaveAttribute("aria-modal", "true");
    await expect(dialog).toBeFocused();
    await page.screenshot({ path: testInfo.outputPath("tray-clone.png") });
    await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(dialog).toBeHidden();
    expect(errors).toEqual([]);
  });

  test("folder picker is pending once, cancels neutrally, and supports manual paths", async ({ page }) => {
    const errors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(HUB_PROJECTS_URL);
    const open = page.locator('[data-hub-action="open-folder"]');
    await open.click();
    await expect(open).toHaveText("Choosing folder…");
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: 'picker_started', purpose: 'open', request_id: 1 }));
    await open.click();
    expect(await page.evaluate(() => (window as any).__gwtSent.filter((entry: any) => entry.message.kind === 'open_project_dialog').length)).toBe(1);
    await expect(page.locator('.gwt-hub__error')).toContainText('already open');
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: 'picker_cancelled', purpose: 'open', request_id: 1 }));
    await expect(open).toHaveText('Open Folder…');
    await expect(page.locator('.gwt-hub__error')).toBeHidden();
    await page.getByText('Enter folder path…', { exact: true }).click();
    await page.locator('[data-open-project-path]').fill('E:\\repos\\alpha');
    await page.locator('[data-open-project-submit]').click();
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: 'project_opened', project_key: '0123456789abcdef', title: 'Alpha' }));
    await expect(page.locator('.gwt-hub__notice')).toContainText('Opened Alpha');
    await expect(page.locator('.gwt-hub__notice a')).toHaveAttribute('href', '/p/0123456789abcdef');
    await page.locator('[data-hub-action="clone"]').click();
    await page.locator('#clone-project-parent-input').fill('E:\\repos');
    await page.locator('#clone-project-url-input').fill('https://github.com/o/r.git');
    await expect(page.locator('#clone-project-start')).toBeEnabled();
    await page.locator('#clone-project-parent-button').click();
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: 'picker_started', purpose: 'clone_parent', request_id: 2 }));
    await expect(page.locator('#clone-project-parent-button')).toHaveText('Choosing folder…');
    await page.evaluate(() => (window as any).__gwtHubReply({ kind: 'picker_cancelled', purpose: 'clone_parent', request_id: 2 }));
    await expect(page.locator('#clone-project-parent-button')).toHaveText('Choose Folder...');
    await expect(page.locator('#clone-project-parent-input')).toHaveValue('E:\\repos');
    expect(errors).toEqual([]);
  });

  test("root is a picker with path-free Project links that open in this tab", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(HUB_PROJECTS_URL);
    await expect(page).toHaveTitle("gwt — Home");
    await expect(page.locator("[data-hub]")).toBeVisible();
    for (const selector of ["#app", "#project-tabs", ".workspace-window", "#project-switcher-button"]) {
      await expect(page.locator(selector)).toHaveCount(0);
    }
    await expect(page.locator('[data-hub-action="open-folder"]')).toBeVisible();
    await expect(page.locator('[data-hub-action="clone"]')).toBeVisible();
    const open = page.locator('[data-hub-list="open"] a.gwt-hub__project');
    await expect(open).toHaveCount(2);
    await expect(open.nth(0)).toHaveAttribute("href", "/p/0123456789abcdef");
    await expect(open.nth(1)).toHaveAttribute("href", "/p/fedcba9876543210");
    // Issue #8079 AC-2: Beta is open, so it is not repeated among the closed projects.
    await expect(page.locator('[data-hub-list="recent"] a')).toHaveCount(0);
    const links = page.locator("[data-hub] a");
    for (const link of await links.all()) {
      expect(await link.getAttribute("target")).toBeNull();
    }
    expect(await page.content()).not.toContain("/Users/e2e/secret");
    await page.locator('[data-hub-action="open-folder"]').click();
    await expect.poll(() => page.evaluate(() => (window as any).__gwtSent.map((entry: any) => entry.message.kind)))
      .toContain("open_project_dialog");
    await page.screenshot({ path: testInfo.outputPath("hub.png") });
    expect(errors).toEqual([]);
  });

  test("a Project route binds its own scope without a header Hub link", async ({ page }) => {
    const errors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(`${ORIGIN_URL}p/${projectA.project_key}`);
    await expect(page.locator("#close-project-button")).toBeVisible();
    await expect(page.locator("#project-tabs")).toHaveCount(0);
    const scopes = await page.evaluate(() => (window as any).__gwtSent
      .filter((entry: any) => entry.message.kind === "frontend_ready").map((entry: any) => entry.scope));
    expect(scopes).toContain(projectA.project_key);
    expect(scopes.filter((scope: string | null) => scope && scope !== projectA.project_key)).toEqual([]);
    await expect(page.locator("#project-home-link")).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Open the gwt Hub in a new tab" })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test("a Project whose folder is away says why and what to do next", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    const view = page.locator("[data-route-not-found]");
    const open = async (state: string, detail?: string) => {
      await page.goto(`${ORIGIN_URL}p/${projectA.project_key}`);
      await expect(page.locator("#close-project-button")).toBeAttached();
      await page.evaluate(({ key, folder }) => {
        const socket = (window as any).__gwtRouteSockets.find((socket: any) => socket.projectKey === key && socket.readyState === 1);
        socket.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ kind: "project_not_found", project_key: key, folder }) }));
      }, { key: projectA.project_key, folder: { title: "shop", path: "/Volumes/Work/projects/a-shop-with-a-rather-long-folder-name", state, detail } });
      await expect(view).toBeVisible();
      await expect(page).toHaveTitle("gwt — shop did not open");
      await expect(view.locator(".route-not-found__path")).toHaveCount(state === "superseded" ? 0 : 1);
    };

    for (const [state, reason] of [["gone", "moved, renamed or deleted"], ["unreachable", "does not seem to be connected"],
      ["no_access", "does not let gwt read"], ["failed", "What went wrong: the workspace is broken"], ["superseded", "asked to open another project"]]) {
      await open(state, state === "failed" ? "the workspace is broken" : undefined);
      await expect(view).toContainText(reason);
      for (const width of [1440, 390]) {
        await page.setViewportSize({ width, height: 900 });
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
        await page.screenshot({ path: testInfo.outputPath(`project-folder-${state}-${width}-${theme}.png`) });
      }
    }

    await open("gone");
    await expect(view.getByRole("link", { name: "Open its folder…" })).toHaveAttribute("href", "/?action=open-folder");
    await view.getByRole("button", { name: "Look again" }).focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#close-project-button")).toBeAttached();
    await expect(view).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test("an unknown Project hash shows the path-free not-found view", async ({ page }) => {
    const errors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(`${ORIGIN_URL}p/cccccccccccccccc`);
    const view = page.locator("[data-route-not-found]");
    await expect(view).toBeVisible();
    await expect(page).toHaveTitle("gwt — Project not found");
    await expect(view.locator("a")).toHaveAttribute("href", "/");
    await expect(page.locator("#app")).toHaveCount(0);
    expect(errors).toEqual([]);
  });
});

/* Issue #7740 (SPEC #7007 slice F-1) — the header and footer every page
 * shares, in a real browser against the deterministic route backend.
 */
test.describe("shared header and footer", () => {
  // The header's own entries, and those every page's navigation shares.
  const destinations = ["notifications"];
  const shared = ["home", "projects", "open", "environments", "settings", "updates", "pm", "bug"];

  async function openRoute(page: Page, testInfo: { project: { name: string } }, path: string) {
    const errors = collectBrowserErrors(page);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await installRouteBackend(page);
    await page.goto(new URL(path, base || ORIGIN_URL).href);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    return errors;
  }
  const entry = (page: Page, id: string) => page.locator(`[data-destination="${id}"]`);
  const sentKinds = (page: Page) => page.evaluate(() =>
    (window as any).__gwtSent.map((sent: any) => `${sent.message.kind}:${sent.message.preset ?? ""}`));

  test("Issue #8706 keeps the same navigation and one status footer on every route", async ({ page }, testInfo) => {
    const errors = await openRoute(page, testInfo, "/");
    const dimensions = new Map<number, number[]>();
    for (const path of ["/", "/?view=projects", "/?view=decisions", "/p/aaaaaaaaaaaaaaaa", `/p/${projectA.project_key}`]) {
      if (path !== "/") await page.goto(new URL(path, process.env.GWT_PLAYWRIGHT_BASE_URL || ORIGIN_URL).href);
      const footer = page.locator("footer.app-foot");
      await expect(page.locator("footer.app-foot, .project-shell > footer")).toHaveCount(1);
      await expect(footer.locator(".op-status-strip")).toBeVisible();
      for (const width of [1280, 390]) {
        await page.setViewportSize({ width, height: 844 });
        const heights = await page.locator("header.app-head, footer.app-foot").evaluateAll(nodes =>
          nodes.map(node => node.getBoundingClientRect().height));
        if (!dimensions.has(width)) dimensions.set(width, heights);
        expect(heights, `shared header and footer heights at ${width}px on ${path}`).toEqual(dimensions.get(width));
        const cells = footer.locator(".op-status-strip__cell:visible");
        if (path === `/p/${projectA.project_key}` && width === 390) {
          await expect(cells.first()).toBeVisible();
          expect(await cells.evaluateAll(nodes => nodes.every(cell => cell.scrollWidth <= cell.clientWidth))).toBe(true);
          await cells.last().scrollIntoViewIfNeeded();
          await expect(cells.last()).toBeInViewport({ ratio: 1 });
        }
        // Beside the page: the PM rests at the bottom. On a phone: the tabs do.
        await expect(entry(page, width === 390 ? "tab-home" : "notifications")).toBeInViewport({ ratio: 1 });
        await expect(page.locator(".workspace-tools")).toBeVisible({ visible: width === 1280 });
        await expect(page.locator(".app-tabs")).toBeVisible({ visible: width === 390 });
        const footerBox = (await footer.boundingBox())!;
        if (width === 1280) {
          const pm = (await entry(page, "pm").boundingBox())!;
          const projects = (await entry(page, "projects").boundingBox())!;
          expect(pm.x).toBe(projects.x);
          expect(pm.y).toBeGreaterThan(projects.y);
          // The navigation reaches the bottom of the page beside the footer.
          expect(pm.y + pm.height).toBeLessThanOrEqual(footerBox.y + footerBox.height);
          expect(pm.x + pm.width).toBeLessThanOrEqual(footerBox.x);
        } else {
          const tabs = (await page.locator(".app-tabs").boundingBox())!;
          expect(tabs.y).toBe(footerBox.y + footerBox.height);
          expect(tabs.y + tabs.height).toBe(844);
        }
      }
    }
    expect(errors).toEqual([]);
  });

  test("the project frame opens every screen and replaces the old top-bar entries (AC-1, AC-2, AC-4)", async ({ page }, testInfo) => {
    const errors = await openRoute(page, testInfo, `/p/${projectA.project_key}`);
    await expect(page.locator(".app-side__head .app-head__brand")).toHaveText("gwt");
    await expect(page.locator(".app-head__nav > [data-destination]")).toHaveCount(destinations.length);
    expect(await page.locator(".app-head__nav > [data-destination]").evaluateAll(nodes =>
      nodes.map(node => (node as HTMLElement).dataset.destination))).toEqual(destinations);

    // AC-4: one entry per destination; the old top-bar buttons and the rail bell are gone.
    await expect(page.locator("#open-agents-button, #open-environments-button")).toHaveCount(0);
    await expect(page.locator('[data-cmd="toggle-notifications"]')).toHaveCount(0);
    await expect(page.locator('.app-head [aria-controls="notification-center"]')).toHaveCount(1);
    await expect(page.locator(".project-bar #app-version")).toHaveCount(0);

    // Project metrics and update controls share a single footer.
    await expect(page.locator(".app-foot__info > *:visible")).toHaveCount(3);
    await expect(page.locator(".app-foot #app-version")).toHaveText("ve2e");
    await expect(page.locator(".app-foot .app-foot__pm")).toHaveText("PM: Not running");

    // AC-1: environments open their screen and mark the entry.
    await entry(page, "environments").click();
    await expect(page.locator(".exec-env")).toBeVisible();
    await expect(entry(page, "environments")).toHaveAttribute("aria-current", "page");

    // AC-1: Settings is an entry of the navigation.
    await entry(page, "settings").click();
    expect(await sentKinds(page)).toContain("create_window:settings");

    // AC-1: the bell opens the notification screen and goes back.
    await entry(page, "notifications").click();
    await expect(page.locator("#notification-center")).toBeVisible();
    await expect(entry(page, "notifications")).toHaveAttribute("aria-expanded", "true");
    await page.locator("#op-notifications-button").click();
    await expect(page.locator("#notification-center")).toBeHidden();

    // Every destination has a screen on a project page (Issue #7639 gave
    // Projects its own); the disabled entry and its reason are covered on the
    // page at `/` below.
    for (const id of [...destinations, ...shared]) await expect(entry(page, id)).not.toHaveAttribute("aria-disabled", "true");
    await page.screenshot({ path: testInfo.outputPath("shared-header-project.png") });
    // Needs you shows this project's decisions without leaving its page.
    await entry(page, "needs").click();
    await expect(entry(page, "needs")).toHaveAttribute("aria-current", "page");
    await expect(page).toHaveURL(new RegExp(`/p/${projectA.project_key}`));
    // The PM's entry is Home.
    await entry(page, "pm").click();
    await expect(page).toHaveURL(new URL("/", page.url()).href);
    expect(errors).toEqual([]);
  });

  test("the header stays one row on a phone and More opens the rest (AC-3)", async ({ page }, testInfo) => {
    const errors = await openRoute(page, testInfo, `/p/${projectA.project_key}`);
    const more = entry(page, "tab-more");
    for (const width of [360, 390, 430]) {
      await page.setViewportSize({ width, height: 844 });
      await expect(page.locator(".app-head")).toHaveCSS("height", "52px");
      expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth),
        "the page itself must not scroll sideways").toBeLessThanOrEqual(0);
      await expect(entry(page, "notifications")).toBeHidden();
      for (const selector of ['[data-destination="tab-notifications"]', '[data-project-more]', "#close-project-button"]) {
        await page.locator(selector).scrollIntoViewIfNeeded();
        await expect(page.locator(selector)).toBeInViewport({ ratio: 0.95 });
      }
      await page.screenshot({ path: testInfo.outputPath(`shared-frame-${width}.png`) });
      await more.click();
      await expect(more).toHaveAttribute("aria-expanded", "true");
      for (const id of ["home", "projects", "environments", "pm"]) {
        await entry(page, id).scrollIntoViewIfNeeded();
        await expect(entry(page, id)).toBeInViewport({ ratio: 1 });
      }
      await page.screenshot({ path: testInfo.outputPath(`shared-frame-more-${width}.png`) });
      await page.keyboard.press("Escape");
      await expect(page.locator(".workspace-tools")).toBeHidden();
    }
    // Issue #7639: Projects opens the project list, the Projects view of `/`.
    await more.click();
    await entry(page, "projects").click();
    await expect(page).toHaveURL(/\/\?view=projects$/);
    await expect(page.locator("[data-hub-projects]")).toBeVisible();
    await expect(page.locator(".workspace-tools")).toBeHidden();
    await expect(entry(page, "projects")).toHaveAttribute("aria-current", "page");
    expect(errors).toEqual([]);
  });

  // Issue #7648 AC-7: the start page reaches the accounts
  // screen from its header, without a project.
  test("the Hub opens the accounts from its header", async ({ page }, testInfo) => {
    const errors = await openRoute(page, testInfo, "/");
    await page.evaluate(() => {
      const socket = (window as any).__gwtRouteSockets.find((candidate: any) => !candidate.projectKey);
      const send = socket.send.bind(socket);
      socket.send = (raw: string) => {
        send(raw);
        const message = JSON.parse(raw);
        if (message.kind !== "get_execution_environments") return;
        (window as any).__gwtHubReply({ kind: "execution_environments", view: {
          accounts: [{ id: "codex", tool: "codex", tool_name: "Codex", service_name: "ChatGPT", name: "Codex 1", sign_in: "signed_in" }],
          environments: [{ id: "codex", name: "Codex 1", kind: "set", account_id: "codex", account_name: "Codex 1",
            via_tool: "codex", via_tool_name: "Codex", runtime: {}, tool_installed: true, projects: [] }],
          pm: { saved: false, entries: [{ environment_id: "codex" }] },
          via_options: [],
        } });
        // SPEC #7347: the backend lists each provider with its default account.
        (window as any).__gwtHubReply({ kind: "provider_usage",
          providers: [{ provider: "codex", display_name: "Codex", short_label: "CX", acquisition: "cli_output", default_account_id: "codex" }],
          accounts: [{ provider: "codex", plan: "pro",
          windows: [{ kind: "weekly", used_percent: 42, resets_at: "2030-01-06T03:04:05Z" }], state: { kind: "ok" } }],
          sessions: [], consumption: [] });
      };
    });
    await expect(entry(page, "environments")).not.toHaveAttribute("aria-disabled", "true");
    await entry(page, "environments").click();
    const screen = page.locator('[data-hub] .exec-env[aria-label="Accounts"]');
    await expect(screen.getByRole("heading", { level: 1, name: "Accounts" })).toBeVisible();
    await expect(entry(page, "environments")).toHaveAttribute("aria-current", "page");
    const sections = screen.getByRole("navigation", { name: "Tool sections" });
    await expect(sections.locator("button")).toHaveText(["Accounts", "Tools"]);
    const card = screen.locator('[data-account="codex"]');
    await expect(card).toContainText(/OpenAI ChatGPT.*Codex/);
    await expect(card).toContainText(/Weekly\s*42%/);
    // Without a project there is no project priority list to edit here.
    await expect(screen.locator('[data-environment-list="project"]')).toHaveCount(0);
    await screen.getByRole("button", { name: "Details for Codex 1" }).click();
    await expect(screen.getByRole("region", { name: "Tool and connection" })).toContainText("Signed in");
    await page.screenshot({ path: testInfo.outputPath("hub-environments.png"), fullPage: true });
    await entry(page, "pm").click();
    await expect(screen).toBeHidden();
    expect(errors).toEqual([]);
  });

  // core/work-slots AC-015: a computer that knew registered agents is told once.
  test("the first page after the update says once that agents are no longer registered", async ({ page }, testInfo) => {
    const errors = await openRoute(page, testInfo, "/");
    const settings = { kind: "machine_settings", settings_directory: "~/.gwt", terminal_shells: [], measurement_enabled: true,
      measurement_retention_days: 30, worker_count: 4, lower_when_busy: true, earlier_personalities: [{ name: "Ren", text: "Tests first." }] };
    const say = (registration_notice: boolean) => page.evaluate(event => (window as any).__gwtHubReply(event), { ...settings, registration_notice });
    await say(true);
    const notice = page.getByRole("region", { name: "You no longer register agents" });
    await expect(notice).toContainText("Up to 4 tasks run at once on this computer.");
    await expect(notice).toContainText("The names your agents had stay in the history");
    for (const [width, height] of [[1024, 768], [360, 800]]) {
      await page.setViewportSize({ width, height });
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
      const path = testInfo.outputPath(`registration-notice-${width}.png`);
      await page.screenshot({ path });
      await testInfo.attach(`registration-notice-${width}`, { path, contentType: "image/png" });
    }
    await notice.getByRole("button", { name: "Got it", exact: true }).click();
    await expect.poll(() => page.evaluate(() => (window as any).__gwtSent.filter((sent: any) =>
      sent.message.kind === "update_machine_settings").map((sent: any) => sent.message.registration_notice_read))).toEqual([true]);
    await say(false);
    await expect(notice).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test("the Hub and the not-found page carry the same header and footer (AC-1, AC-2)", async ({ page }, testInfo) => {
    const errors = await openRoute(page, testInfo, "/");
    for (const path of ["/", "/p/aaaaaaaaaaaaaaaa"]) {
      if (path !== "/") await page.goto(new URL(path, process.env.GWT_PLAYWRIGHT_BASE_URL || ORIGIN_URL).href);
      await expect(page.locator(".app-side__head .app-head__brand")).toHaveText("gwt");
      expect(await page.locator(".app-head__nav > [data-destination]").evaluateAll(nodes =>
        nodes.map(node => (node as HTMLElement).dataset.destination))).toEqual(destinations);
      // No project is open here: the entries that need one stay, disabled,
      // with the reason. Home and Projects need none (Issue #7639); the Hub
      // opens Environments itself (Issue #7648 AC-7) and leads to the agent
      // ledger (Issue #7646 AC-7), to Settings and to a project's notifications.
      const hubScreens = path === "/" ? ["pm", "projects", "environments", "settings", "notifications"] : ["pm", "projects"];
      for (const id of ["notifications", "environments", "settings"].filter(id => !hubScreens.includes(id))) {
        await expect(entry(page, id)).toHaveAttribute("aria-disabled", "true");
      }
      for (const id of hubScreens) await expect(entry(page, id)).not.toHaveAttribute("aria-disabled", "true");
      if (path !== "/") {
        await entry(page, "notifications").click({ force: true });
        await expect(page.locator('.app-head-popover[role="status"]')).toHaveText("Open a project to use this.");
        await expect(entry(page, "settings")).toHaveAttribute("title", "Open a project to use this.");
      }
      await page.setViewportSize({ width: 390, height: 844 });
      if (path !== "/") {
        // A disabled entry still explains itself on a phone, inside the viewport.
        await entry(page, "tab-notifications").scrollIntoViewIfNeeded();
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
        await entry(page, "tab-notifications").click({ force: true });
        await expect(page.locator('.app-head-popover[role="status"]')).toBeInViewport({ ratio: 1 });
        await entry(page, "tab-notifications").click({ force: true });
      }
      await page.locator(".app-head__row").evaluate(row => { row.scrollLeft = 0; });
      await expect(page.locator(".app-head")).toHaveCSS("height", "52px");
      expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
      await page.screenshot({ path: testInfo.outputPath(`shared-header-${path === "/" ? "hub" : "not-found"}.png`) });
      await page.setViewportSize({ width: 1280, height: 720 });
    }
    await page.goto(new URL("/", process.env.GWT_PLAYWRIGHT_BASE_URL || ORIGIN_URL).href);
    await expect(page.locator("footer.app-foot .app-foot__version")).toHaveText("v9.9.9");
    expect(errors).toEqual([]);
  });
});
