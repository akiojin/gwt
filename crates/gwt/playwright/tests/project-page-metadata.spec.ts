/* Issue #4540 AC-2 — project metadata and server-owned unread in both themes. */
import { expect, test, type Page } from "@playwright/test";
import { gotoLiveGwt, openLiveGwtProject } from "./_helpers/live-gwt";
import { APP_URL, HUB_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

async function installMetadataBackend(page: Page) {
  await page.addInitScript(() => {
    const state = window as any;
    state.__metadataSent = [];
    // Playwright forces each page focused even with another tab foregrounded.
    // Control attention inputs in the backend fixture; rendering is real Chromium.
    state.__metadataAttention = { focused: true, visible: true };
    document.hasFocus = () => state.__metadataAttention.focused;
    Object.defineProperty(document, "visibilityState", { get: () => state.__metadataAttention.visible ? "visible" : "hidden" });
    state.__metadataPermissionRequests = 0;
    Object.defineProperty(window, "Notification", { configurable: true, value: class {
      static permission = "denied";
      static requestPermission() { state.__metadataPermissionRequests++; }
    } });
    const project = { id: "tab-a", project_key: "0123456789abcdef", title: "Alpha", kind: "git" };
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
      readyState = 0;
      url: string;
      projectKey: string | null;
      aggregate = { running_count: 0, block_count: 0, error_count: 0, unread: false, revision: 1 };
      constructor(url: string) {
        super();
        this.url = url;
        this.projectKey = new URL(url).searchParams.get("repo_hash");
        if (this.projectKey) state.__metadataBackend = this;
        else state.__metadataHub = this;
        setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }, 0);
      }
      emit(event: any) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) })); }
      update(aggregate: any) { this.aggregate = aggregate; this.emit({ kind: "project_agent_aggregate", aggregate }); }
      send(raw: string) {
        const message = JSON.parse(raw);
        state.__metadataSent.push(message);
        if (message.kind === "frontend_ready") {
          setTimeout(() => {
            if (!this.projectKey) {
              this.emit({ kind: "hub_state", hub: { app_version: "e2e", projects: [project], recent_projects: [] } });
              return;
            }
            this.emit({ kind: "workspace_state", workspace: { app_version: "e2e", tabs: [{ ...project, project_root: "/fixture", workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] } }], active_tab_id: project.id, recent_projects: [] } });
            this.update(this.aggregate);
          }, 0);
        }
        if (message.kind === "project_aggregate_ack" && message.visible && message.focused && message.revision === this.aggregate.revision && this.aggregate.unread) {
          setTimeout(() => this.update({ ...this.aggregate, unread: false, revision: this.aggregate.revision + 1 }), 0);
        }
      }
      close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  });
}

function collectErrors(page: Page) {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
  return errors;
}

test("aggregate updates hidden project title/favicon, focus acknowledges unread, Hub stays fixed", async ({ page, context }, testInfo) => {
  const errors = collectErrors(page);
  await installEmbeddedRoutes(page);
  await installMetadataBackend(page);
  await page.goto(APP_URL);
  await expect(page).toHaveTitle("Alpha — 0 running · 0 need you — gwt");
  const theme = testInfo.project.name.includes("light") ? "light" : "dark";
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const hub = await context.newPage();
  const hubErrors = collectErrors(hub);
  await installEmbeddedRoutes(hub);
  await installMetadataBackend(hub);
  await hub.goto(HUB_URL);
  await hub.bringToFront();
  await page.evaluate(() => {
    // Hold every newly scheduled animation frame, as background tabs do.
    // The existing websocket dispatcher also resolves rAF at dispatch time.
    (window as any).__metadataRestoreRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    (window as any).__metadataAttention = { focused: false, visible: false };
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await page.evaluate(() => (window as any).__metadataBackend.update({ running_count: 2, block_count: 1, error_count: 1, unread: true, revision: 5 }));
  await expect(page).toHaveTitle("● Alpha — 2 running · 1 needs you — gwt");
  const icon = page.locator('link[rel="icon"]');
  await expect(icon).toHaveAttribute("data-state", "error");
  await expect(icon).toHaveAttribute("data-unread", "true");
  expect(await page.evaluate(() => {
    const svg = decodeURIComponent(document.querySelector<HTMLLinkElement>('link[rel="icon"]')!.href);
    return svg.includes(getComputedStyle(document.documentElement).getPropertyValue("--color-state-blocked").trim());
  })).toBe(true);
  await expect(hub).toHaveTitle("gwt — Home");
  await expect(hub.locator('link[rel="icon"]')).toHaveAttribute("href", "data:,");
  expect(await page.evaluate(() => (window as any).__metadataSent.filter((event: any) => event.kind === "project_aggregate_ack"))).toEqual([]);
  await page.bringToFront();
  await page.evaluate(() => {
    (window as any).__metadataAttention = { focused: true, visible: true };
    window.dispatchEvent(new Event("focus"));
  });
  await expect(page).toHaveTitle("Alpha — 2 running · 1 needs you — gwt");
  await expect(icon).toHaveAttribute("data-unread", "false");
  await page.evaluate(() => (window as any).__metadataBackend.update({ running_count: 1, block_count: 0, error_count: 0, unread: false, revision: 7 }));
  await expect(icon).toHaveAttribute("data-state", "running");
  await expect(page).toHaveTitle("Alpha — 1 running · 0 need you — gwt");
  expect(await page.evaluate(() => (window as any).__metadataPermissionRequests)).toBe(0);
  await page.evaluate(() => { window.requestAnimationFrame = (window as any).__metadataRestoreRaf; });
  await page.screenshot({ path: testInfo.outputPath(`metadata-${theme}.png`) });
  expect([...errors, ...hubErrors]).toEqual([]);
  await hub.close();
});


test("live server projects the seeded agent aggregate and keeps Hub metadata fixed", async ({ page }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires browser-check isolated checkout server");
  const errors = collectErrors(page);
  const aggregates: any[] = [];
  page.on("websocket", (socket) => socket.on("framereceived", ({ payload }) => {
    try {
      const event = JSON.parse(String(payload));
      if (event.kind === "project_agent_aggregate") aggregates.push(event.aggregate);
    } catch { /* unrelated websocket payload */ }
  }));
  await gotoLiveGwt(page, base!, { projectKey: process.env.GWT_PLAYWRIGHT_PROJECT_KEY || "99a8660247f5bc49" });
  await expect.poll(() => aggregates.length).toBeGreaterThan(0);
  expect(aggregates.at(-1)).toMatchObject({ running_count: 0, block_count: 1 });
  // The stopped PM of the aggregate is no task, so the navigation counts nothing.
  await expect(page).toHaveTitle("Issue 4540 Check — 0 running · 0 need you — gwt");
  await expect(page.locator('link[rel="icon"]')).toHaveAttribute("data-state", "idle");
  await page.screenshot({ path: testInfo.outputPath("live-project-metadata.png") });
  await gotoLiveGwt(page, base!, { hub: true });
  await expect(page).toHaveTitle("gwt — Home");
  await expect(page.locator('link[rel="icon"]')).toHaveAttribute("href", "data:,");
  expect(errors).toEqual([]);
});

test("live shared metadata renders one accepted revision in title, favicon, and acknowledgement", async ({ page }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires browser-check isolated checkout server");
  const errors = collectErrors(page);
  const acknowledgements: any[] = [];
  let transport: import("@playwright/test").WebSocketRoute;
  await page.addInitScript(() => {
    (window as any).__metadataFocused = false;
    document.hasFocus = () => (window as any).__metadataFocused;
  });
  await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
    transport = socket;
    const server = socket.connectToServer();
    server.onMessage(message => {
      const event = typeof message === "string" ? JSON.parse(message) : null;
      // The numbers here are the aggregate's: those of the navigation would replace them.
      if (!["project_agent_aggregate", "side_list"].includes(event?.kind)) socket.send(message);
    });
    socket.onMessage(message => {
      const event = typeof message === "string" ? JSON.parse(message) : null;
      if (event?.kind === "project_aggregate_ack") acknowledgements.push(event);
      else server.send(message);
    });
  });
  await gotoLiveGwt(page, base!, { suppressProjectSurfaces: true });
  await openLiveGwtProject(page, process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? process.cwd());
  const theme = testInfo.project.name.endsWith("light") ? "light" : "dark";
  await page.locator(`#op-theme-toggle [data-theme-value="${theme}"]`).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const burst = await page.evaluate(async () => {
    const title = document.querySelector("title")!;
    const icon = document.querySelector<HTMLLinkElement>('link[rel="icon"]')!;
    const before = document.title;
    const renders = { title: 0, icon: 0 };
    const titleObserver = new MutationObserver(records => { renders.title += records.length; });
    const iconObserver = new MutationObserver(records => { renders.icon += records.length; });
    titleObserver.observe(title, { childList: true });
    iconObserver.observe(icon, { attributes: true, attributeFilter: ["href"] });
    try {
      // Exercise the app receiver after transport dispatch, in one browser turn.
      for (let revision = 1; revision <= 50; revision++) {
        window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
          kind: "project_agent_aggregate", aggregate: {
            running_count: revision, block_count: 1, error_count: 1, unread: true, revision,
          },
        } }));
      }
      const unchanged = document.title === before;
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
      return { unchanged, renders, title: document.title, state: icon.dataset.state, unread: icon.dataset.unread };
    } finally {
      titleObserver.disconnect();
      iconObserver.disconnect();
    }
  });
  expect(burst.unchanged).toBe(true);
  expect(burst.renders).toEqual({ title: 1, icon: 1 });
  expect(burst.title).toMatch(/^● .* — 50 running · 1 needs you — gwt$/);
  expect(burst.state).toBe("error");
  expect(burst.unread).toBe("true");
  await testInfo.attach("metadata-frame-burst", { body: JSON.stringify(burst), contentType: "application/json" });
  await page.evaluate(() => {
    (window as any).__metadataFocused = true;
    const mutations = { title: 0, icon: 0 };
    const title = new MutationObserver(records => { mutations.title += records.length; });
    const icon = new MutationObserver(records => { mutations.icon += records.length; });
    title.observe(document.querySelector("title")!, { childList: true });
    icon.observe(document.querySelector('link[rel="icon"]')!, { attributes: true, attributeFilter: ["href"] });
    (window as any).__metadataMutations = mutations;
    (window as any).__metadataObservers = [title, icon];
  });
  const update = (aggregate: object) => transport!.send(JSON.stringify({ kind: "project_agent_aggregate", aggregate }));
  update({ running_count: 50, block_count: 1, idle_count: 7, error_count: 3, unread: true, revision: 51 });
  await expect.poll(() => acknowledgements.at(-1)?.revision).toBe(51);
  await expect(page.locator("#op-strip-idle")).toHaveText("7");
  const unchangedMetadata = await page.evaluate(async () => {
    // Other views may render the new idle/error counts; metadata stays still.
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    (window as any).__metadataObservers.forEach((observer: MutationObserver) => observer.disconnect());
    (window as any).__metadataFocused = false;
    return (window as any).__metadataMutations;
  });
  expect(unchangedMetadata).toEqual({ title: 0, icon: 0 });
  await testInfo.attach("metadata-unchanged-presentation", { body: JSON.stringify(unchangedMetadata), contentType: "application/json" });
  acknowledgements.splice(0);
  await page.evaluate(() => {
    (window as any).__metadataRestoreRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
  });
  const fallbackStarted = Date.now();
  update({ running_count: 2, block_count: 1, error_count: 1, unread: true, revision: 52 });
  await expect(page).toHaveTitle(/^● .* — 2 running · 1 needs you — gwt$/, { timeout: 1000 });
  expect(Date.now() - fallbackStarted).toBeLessThan(1000);
  const icon = page.locator('link[rel="icon"]');
  await expect(icon).toHaveAttribute("data-state", "error");
  await expect(icon).toHaveAttribute("data-unread", "true");
  expect(acknowledgements).toEqual([]);
  update({ running_count: 99, block_count: 99, error_count: 0, unread: false, revision: 49 });
  await page.evaluate(() => {
    (window as any).__metadataFocused = true;
    window.dispatchEvent(new Event("focus"));
  });
  await expect.poll(() => acknowledgements.at(-1)?.revision).toBe(52);
  await expect(page).toHaveTitle(/^● .* — 2 running · 1 needs you — gwt$/);
  await expect(icon).toHaveAttribute("data-state", "error");
  update({ running_count: 1, block_count: 0, error_count: 0, unread: false, revision: 53 });
  await expect(page).toHaveTitle(/ — 1 running · 0 need you — gwt$/);
  await expect(page).not.toHaveTitle(/^●/);
  await expect(icon).toHaveAttribute("data-state", "running");
  await expect(icon).toHaveAttribute("data-unread", "false");
  await page.evaluate(() => { window.requestAnimationFrame = (window as any).__metadataRestoreRaf; });
  await page.screenshot({ path: testInfo.outputPath(`shared-metadata-${theme}.png`) });
  expect(errors).toEqual([]);
});

test("SPEC #5016 AC-HS2: live title and status strip render one count", async ({ page }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires browser-check isolated checkout server");
  const errors = collectErrors(page);
  await gotoLiveGwt(page, base!, { suppressProjectSurfaces: true });
  await openLiveGwtProject(page, process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? process.cwd());
  const theme = testInfo.project.name.endsWith("light") ? "light" : "dark";
  await page.locator(`#op-theme-toggle [data-theme-value="${theme}"]`).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  // The seeded stopped PM pane is the only agent, and it is no task (gui-full-refresh FR-009).
  await expect(page).toHaveTitle(/— 0 running · 0 need you — gwt$/);
  for (const [strip, value] of [["running", "0"], ["waiting", "0"], ["idle", "0"], ["error", "0"]]) {
    await expect(page.locator(`#op-strip-${strip}`)).toHaveText(value);
  }
  await expect(page.locator(".op-status-strip__cell--waiting .op-status-strip__label")).toHaveText("Needs you");
  await page.screenshot({ path: testInfo.outputPath(`live-hs2-${theme}.png`) });
  expect(errors).toEqual([]);
});

// gui-full-refresh AC-028: the shared header stays live at both widths.
for (const [screen, width] of [["PC", 1440], ["phone", 390]] as const) {
  test(`project header shows live agent count and the reason for waiting (${screen})`, async ({ page }, testInfo) => {
    const errors = collectErrors(page);
    await page.setViewportSize({ width, height: 850 });
    await installEmbeddedRoutes(page);
    await installMetadataBackend(page);
    await page.goto(APP_URL);
    const header = page.locator("header.app-head");
    const shown = (label: string) => expect(header.getByText(label, { exact: true })).toBeVisible();
    const publish = (state?: string, count?: number) =>
      page.evaluate(({ state, count }) => {
        const hub = (window as any).__metadataHub;
        const full = !hub.headerInitialized;
        hub.headerInitialized = true;
        const projects = [{ project_key: "0123456789abcdef", title: "Alpha", pm: "running", running: 0, activity: state && { state, count } }];
        if (full) projects.push({ project_key: "abcdef0123456789", title: "Another project", pm: "running", running: 4, activity: { state: "running", count: 4 } });
        hub.emit({ kind: "side_list", full, projects });
      }, { state, count });

    await expect(page).toHaveTitle("Alpha — 0 running · 0 need you — gwt");
    await publish();
    await shown("Status unavailable");
    await publish("no_tasks");
    await shown("No tasks to start");
    await shown("PM running");
    await publish("running", 1);
    await shown("1 agent running");
    await publish("running", 2);
    await shown("2 agents running");
    await shown("PM running");
    await page.screenshot({ path: testInfo.outputPath("running-agents.png") });
    await publish("update_drain");
    await shown("Preparing to update");
    await page.screenshot({ path: testInfo.outputPath("update-preparation.png") });
    await publish("settings_required");
    await shown("Account setup needed");
    await publish("quota_hold");
    await shown("Usage limit reached");
    await publish("slots_full");
    await shown("No free slots");
    await publish("queue_error");
    await expect(header.getByRole("button", { name: /Queue check failed.*Open Tasks/ })).toBeVisible();
    await publish("auto_start_off");
    await shown("Auto-start off");
    await publish("project_stopped");
    await shown("Project stopped");
    await publish("task_error");
    await shown("A task failed");
    await publish("unavailable");
    await shown("Status unavailable");
    await shown("PM running");
    await publish("no_tasks");
    await shown("No tasks to start");
    const previousHub = await page.evaluateHandle(() => (window as any).__metadataHub);
    await previousHub.evaluate((hub: any) => hub.close());
    await shown("Status unavailable");
    await expect.poll(() => previousHub.evaluate((hub: any) => hub === (window as any).__metadataHub)).toBe(false);
    await page.evaluate(async () => {
      (window as any).__metadataBackend.emit({ kind: "issue_monitor_status", status: { enabled: true, state: "idle" } });
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    });
    await shown("Status unavailable");
    await publish("running", 1);
    await shown("1 agent running");
    expect(errors).toEqual([]);
  });
}
