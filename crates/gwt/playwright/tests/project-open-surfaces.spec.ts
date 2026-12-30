import { seedFixturePm } from "./_helpers/pm-state.cjs";
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { gotoLiveGwt } from "./_helpers/live-gwt";
import { useManagedBrowserSource } from "./_helpers/managed-browser-source";

useManagedBrowserSource(test);

type FixtureTab = {
  id: string;
  title: string;
  project_root: string;
  kind: "git" | "non_repo";
  workspace: {
    viewport: { x: number; y: number; zoom: number };
    windows: unknown[];
  };
};

type BrowserErrors = {
  pageErrors: string[];
  consoleErrors: string[];
};

const browserErrorsByPage = new WeakMap<Page, BrowserErrors>();

test.describe("Project open entry surfaces", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test.beforeEach(({ page }) => {
    const errors: BrowserErrors = { pageErrors: [], consoleErrors: [] };
    browserErrorsByPage.set(page, errors);
    page.on("pageerror", (error) => errors.pageErrors.push(String(error)));
    page.on("console", (message) => {
      if (message.type() === "error") errors.consoleErrors.push(message.text());
    });
  });

  test.afterEach(({ page }) => {
    const errors = browserErrorsByPage.get(page);
    expect(errors?.pageErrors ?? [], "page errors").toEqual([]);
    expect(errors?.consoleErrors ?? [], "console errors").toEqual([]);
  });

  test("the live harness leaves the project picker rendered by default", async ({
    page,
  }) => {
    await bootProjectOpenFixture(page, []);

    const picker = page.locator("#project-picker");
    await expect(picker).toHaveClass(/visible/);
    await expect(picker).toBeVisible();
    await expect(picker).toHaveCSS("display", "flex");
    await expect(picker).not.toHaveCSS("pointer-events", "none");
    expect(await picker.evaluate((element) => element.hidden)).toBe(false);
  });

  test("a page without a project leads to the screen that opens one, and says why one did not open", async ({ page }, testInfo) => {
    await bootProjectOpenFixture(page, []);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const error = page.locator("#project-picker-error"), message = "<b>Folder does not exist</b>";
    await expect(error).toBeHidden();
    // project-per-browser-tab AC-078: no answer yet, so it is not called closed.
    const title = page.locator(".project-picker-title");
    await expect(title).toHaveText("Opening this project…");
    await expect(page.locator("#picker-open-project")).toHaveCount(0);
    // What the open screen of another page asked for says nothing about this one.
    await page.evaluate(() => (window as any).__gwtProjectOpenFixture.reply({
      kind: "project_open_error", request_id: "open-view-1", message: "another folder" }));
    await page.waitForTimeout(100);
    await expect(error).toBeHidden();
    await expect(title).toHaveText("Opening this project…");
    await page.screenshot({ animations: "disabled", path: testInfo.outputPath(`project-opening-${theme}.png`) });
    await page.evaluate(message => (window as any).__gwtProjectOpenFixture.reply({ kind: "project_open_error", message }), message);
    await expect(error).toHaveText(message);
    await expect(error.locator("*")).toHaveCount(0);
    await expect(title).toHaveText("This project is not open");
    await page.screenshot({ animations: "disabled", path: testInfo.outputPath(`project-picker-error-${theme}.png`) });
    expect(await centerHitBelongsTo(page, "#picker-open-project", "#picker-open-project")).toBe(true);
    await page.locator("#picker-open-project").click();
    await expect(page).toHaveURL(/\/\?view=open$/);
    await expect(page.locator("[data-open-project]")).toBeVisible();
  });

  test("active Project Ctrl+O goes to the screen that adds a project", async ({ page }) => {
    await bootProjectOpenFixture(page, [fixtureTab("git")]);
    await page.locator('.project-screens [data-surface="issues"]').focus();
    await page.keyboard.press("Control+o");
    await expect(page).toHaveURL(/\/\?view=open$/);
    await expect(page.locator("[data-open-project]")).toBeVisible();
  });

  // workspace-initialization AC-047.
  test("a folder that needs another layout offers the change or a way out", async ({ page }, testInfo) => {
    await bootProjectOpenFixture(page, [fixtureTab("git")]);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const detect = (locked: string[]) => page.evaluate(locked_worktrees => (window as any).__gwtProjectOpenFixture.reply({
      kind: "migration_detected", tab_id: "tab-git", project_root: "/fixture/library-desk", branch: "main", has_dirty: true, locked_worktrees,
    }), locked);
    const dialog = page.locator("#migration-modal .modal-shell");
    const change = dialog.getByRole("button", { name: "Change the layout", exact: true });
    await detect([]);
    await expect(dialog.getByRole("heading", { name: "Change how this folder is laid out" })).toBeVisible();
    await expect(dialog.getByRole("button")).toHaveText(["Not now", "Change the layout"]);
    await expect(change).toBeEnabled();
    await page.screenshot({ animations: "disabled", path: testInfo.outputPath(`layout-change-${theme}.png`) });
    await page.setViewportSize({ width: 390, height: 844 });
    await detect(["/fixture/library-desk-hotfix"]);
    await expect(change).toBeDisabled();
    await expect(dialog.getByRole("button", { name: "Not now", exact: true })).toBeInViewport();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    await page.screenshot({ animations: "disabled", path: testInfo.outputPath(`layout-change-locked-phone-${theme}.png`) });
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();
    expect(await sentMessageKinds(page)).not.toContain("start_migration");
    // AC-048: a change that stopped half way offers its ways out, and asks once more before it is left.
    await page.evaluate(() => (window as any).__gwtProjectOpenFixture.reply({
      kind: "migration_error", tab_id: "tab-git", phase: "backup", recovery: "interrupted", message: "stopped",
    }));
    await expect(dialog.getByRole("button")).toHaveText(["Not now", "Leave as it is…", "Continue", "Put everything back"]);
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();
    expect(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ animations: "disabled", path: testInfo.outputPath(`layout-stopped-phone-${theme}.png`) });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.screenshot({ animations: "disabled", path: testInfo.outputPath(`layout-stopped-${theme}.png`) });
    await dialog.getByRole("button", { name: "Leave as it is…", exact: true }).click();
    await expect(dialog).toContainText("The copy is not deleted");
    await dialog.getByRole("button", { name: "Back", exact: true }).click();
    expect(await sentMessageKinds(page)).not.toContain("start_migration");
    await dialog.getByRole("button", { name: "Not now", exact: true }).click();
    await expect(page).toHaveURL(/\/\?view=projects$/);
    await expect(page.locator("[data-hub-projects]")).toBeVisible();
  });

  test("a non_repo project renders the onboarding card", async ({ page }) => {
    await bootProjectOpenFixture(page, [fixtureTab("non_repo")]);

    const onboarding = page.locator("#project-onboarding");
    await expect(onboarding).toHaveClass(/visible/);
    await expect(onboarding).toBeVisible();
    await expect(page.locator("#project-onboarding-title")).toHaveText(
      "Project setup required",
    );
    await expect(page.locator("#project-onboarding-copy")).toContainText(
      "is not a Git workspace yet",
    );
    await expect(page.locator("#project-picker")).not.toHaveClass(/visible/);

  });
});

async function bootProjectOpenFixture(
  page: Page,
  tabs: FixtureTab[],
): Promise<void> {
  await installEmbeddedRoutes(page);
  await installProjectOpenBackend(page, tabs);
  await gotoLiveGwt(page, APP_URL);

  if (tabs.length === 0) {
    await expect(page.locator("#project-picker")).toHaveClass(/visible/);
  } else {
    await expect(page.locator("#close-project-button")).toBeVisible();
    await expect(page.locator("#project-tabs")).toHaveCount(0);
  }
}

async function installProjectOpenBackend(
  page: Page,
  tabs: FixtureTab[],
): Promise<void> {
  await page.addInitScript((fixtureTabs: FixtureTab[]) => {
    const recordedSends: string[] = [];
    let hubSocket: ProjectOpenFixtureWebSocket | undefined;
    let projectSocket: ProjectOpenFixtureWebSocket | undefined;
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: fixtureTabs,
        active_tab_id: fixtureTabs[0]?.id ?? null,
        recent_projects: [],
      },
    };

    class ProjectOpenFixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      readyState = ProjectOpenFixtureWebSocket.CONNECTING;

      constructor(public readonly url: string) {
        super();
        if (new URL(url).searchParams.get('repo_hash')) projectSocket = this;
        else hubSocket = this;
        setTimeout(() => {
          this.readyState = ProjectOpenFixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }

      send(raw: string): void {
        recordedSends.push(raw);
        try {
          if (JSON.parse(raw)?.kind === "frontend_ready") {
            this.emit(workspaceState);
          }
        } catch {
          // The production socket ignores malformed JSON frames as well.
        }
      }

      close(): void {
        this.readyState = ProjectOpenFixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload: unknown): void {
        setTimeout(() => {
          this.dispatchEvent(
            new MessageEvent("message", { data: JSON.stringify(payload) }),
          );
        }, 0);
      }
    }

    Object.defineProperty(window, "WebSocket", {
      configurable: true,
      value: ProjectOpenFixtureWebSocket,
    });
    Object.defineProperty(window, "__gwtProjectOpenFixture", {
      configurable: true,
      value: {
        recordedSends,
        reply: (event: { kind: string }) => {
          // Project snapshots must pass the Project connection's guard.
          const socket = event.kind === 'workspace_state' || event.kind.startsWith('migration_') ? projectSocket : hubSocket;
          socket?.emit(event);
        },
      },
    });
  }, tabs);
}

function fixtureTab(kind: FixtureTab["kind"]): FixtureTab {
  return {
    id: `tab-${kind}`,
    title: kind === "git" ? "Git Project" : "Plain Folder",
    project_root: kind === "git" ? "/fixture/git" : "/fixture/plain-folder",
    kind,
    workspace: {
      viewport: { x: 0, y: 0, zoom: 1 },
      windows: [],
    },
  };
}

async function sentMessageKinds(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const fixture = (window as any).__gwtProjectOpenFixture;
    return (fixture?.recordedSends ?? []).flatMap((raw: string) => {
      try {
        const kind = JSON.parse(raw)?.kind;
        return typeof kind === "string" ? [kind] : [];
      } catch {
        return [];
      }
    });
  });
}

async function centerHitBelongsTo(
  page: Page,
  targetSelector: string,
  ownerSelector: string,
): Promise<boolean> {
  return page.evaluate(({ targetSelector, ownerSelector }) => {
    const target = document.querySelector(targetSelector);
    const owner = document.querySelector(ownerSelector);
    if (!(target instanceof HTMLElement) || !(owner instanceof HTMLElement)) {
      return false;
    }
    const bounds = target.getBoundingClientRect();
    const hit = document.elementFromPoint(
      bounds.left + bounds.width / 2,
      bounds.top + bounds.height / 2,
    );
    return Boolean(hit && owner.contains(hit));
  }, { targetSelector, ownerSelector });
}

// A real restored backend context and a socket do not constitute a Project view.
// PM auto-start is disabled by browser-check; this checks the shared real shell
// admission, while the PM-specific auto-start guard has runtime test coverage.
test('live backend-only context refuses a shell until a visible Project receipt', async ({ page, context }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  const checkHome = process.env.GWT_PLAYWRIGHT_CHECK_HOME;
  test.skip(!base || !checkHome, 'requires browser-check isolated checkout HOME');
  const { execFileSync } = await import('node:child_process');
  const { mkdtemp, mkdir, writeFile } = await import('node:fs/promises');
  const { join } = await import('node:path');
  const { focusLiveWindow, readLiveHubCatalog, withLiveGwtBackendLock, sendLiveGwtEvent } = await import('./_helpers/live-gwt');
  await withLiveGwtBackendLock(base!, testInfo, async () => {
    const root = await mkdtemp(join(checkHome!, 'cold-view-'));
    const actual = await context.newPage();
    const errors: string[] = [];
    for (const current of [page, actual]) {
      current.on('pageerror', error => errors.push(error.message));
      current.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    }
    let key = '';
    try {
      execFileSync('git', ['init', '--quiet', '--initial-branch=develop', '--separate-git-dir', `${root}.git`, root]);
      execFileSync('git', ['-C', root, '-c', 'user.name=GWT acceptance', '-c', 'user.email=acceptance@example.invalid', 'commit', '--quiet', '--allow-empty', '-m', 'chore: seed Project receipt acceptance']);
      const envelope = JSON.parse(execFileSync(process.env.GWT_PLAYWRIGHT_GWTD!, { cwd: root, encoding: 'utf8',
        input: JSON.stringify({ schema_version: 1, operation: 'project.execution.status', params: {} }) }));
      expect(envelope.ok).toBe(true);
      key = JSON.parse(envelope.output).project_key;
      expect(key).toMatch(/^[0-9a-f]{16}$/);
      const state = join(checkHome!, '.gwt', 'projects', key, 'project-state'); await mkdir(state, { recursive: true });
      seedFixturePm(state);
      await writeFile(join(state, 'issue-monitor.json'), JSON.stringify({ enabled: false, max_active_agents: 1, priority_order: [] }));
      await readLiveHubCatalog(page, base!, { send: { kind: 'reopen_recent_project', path: root },
        until: (catalog, projectKey) => catalog.projects.some(project => project.project_key === projectKey), arg: key });
      await gotoLiveGwt(page, base!, { hub: true });
      const before = await page.evaluate(({ base, key }) => new Promise<any>((resolve, reject) => {
        const url = new URL('/ws', base); url.protocol = 'ws:'; url.searchParams.set('repo_hash', key);
        const socket = new WebSocket(url); (window as any).__coldObserver = socket;
        const events: any[] = []; (window as any).__coldEvents = events;
        let attempted = false, attemptObserved = false;
        const timer = setTimeout(() => reject(new Error('cold admission observation timed out')), 30_000);
        socket.onopen = () => socket.send(JSON.stringify({ kind: 'frontend_ready' }));
        socket.onmessage = message => {
          const event = JSON.parse(String(message.data)); events.push(event);
          if (event.kind === 'workspace_state') {
            if (!attempted) {
              attempted = true;
              socket.send(JSON.stringify({ kind: 'startup_auto_resume_ready' }));
              socket.send(JSON.stringify({ kind: 'create_window', preset: 'shell' }));
            } else {
              attemptObserved = true;
              socket.send(JSON.stringify({ kind: 'get_project_execution_status' }));
            }
          }
          if (event.kind === 'project_execution_status' && attemptObserved) {
            clearTimeout(timer); resolve({ status: event.status, events });
          }
        };
      }), { base: base!, key });
      expect(before.status.start_reason).toContain('actual_view_required');
      expect(before.status.view_state).not.toBe('open');
      expect(before.events.filter((event: any) => event.kind === 'terminal_status' && ['starting', 'running', 'idle'].includes(event.status))).toEqual([]);
      expect(before.events.some((event: any) => event.kind === 'terminal_status' && event.status === 'error'
        && /selection_pending|actual_view_required/.test(event.detail || ''))).toBe(true);
      expect(before.events.filter((event: any) => event.kind === 'workspace_state').at(-1).workspace.tabs
        .flatMap((tab: any) => tab.workspace.windows).filter((entry: any) => entry.agent_id || entry.is_pm)).toEqual([]);
      await actual.bringToFront();
      await gotoLiveGwt(actual, base!, { projectKey: key, enableTestBridge: true });
      const theme = testInfo.project.name.includes('light') ? 'light' : 'dark';
      await expect(actual.locator('html')).toHaveAttribute('data-theme', theme);
      await expect.poll(() => actual.evaluate(() => (window as any).__gwtPlaywrightMessages?.filter((entry: any) =>
        entry.payload.kind === 'project_execution_status').at(-1)?.payload.status.view_state)).toBe('open');
      const beforeIds = new Set(await actual.locator('.workspace-window[data-preset="shell"]').evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.id)));
      await sendLiveGwtEvent(actual, { kind: 'create_window', preset: 'shell' });
      const created = async () => (await actual.locator('.workspace-window[data-preset="shell"]').evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.id!))).filter(id => !beforeIds.has(id));
      await expect.poll(created).toHaveLength(1); const id = (await created())[0];
      await focusLiveWindow(actual, id);
      await expect.poll(() => actual.evaluate(id => (window as any).__gwtTerminalTestApi.bufferText(id).trim(), id), { timeout: 30_000 }).toMatch(/[^\n]+[>$#%]$/);
      await actual.screenshot({ path: testInfo.outputPath(`actual-view-admitted-${theme}.png`) });
      await sendLiveGwtEvent(actual, { kind: 'close_window', id });
      // Issue #7665: a host restart reconnects this still-open page while its tab is
      // in the background. It must re-register its view without becoming visible.
      await actual.evaluate(() => {
        Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
        const sent: string[] = []; (window as any).__hiddenReconnectSent = sent;
        const originalSend = WebSocket.prototype.send;
        WebSocket.prototype.send = function (data: any) {
          try { sent.push(JSON.parse(String(data)).kind); } catch { /* binary frames are irrelevant */ }
          return originalSend.call(this, data);
        };
        (window as any).__gwtPlaywrightMessages.length = 0;
        for (const socket of (window as any).__gwtPlaywrightSockets as WebSocket[]) {
          if (socket.readyState === WebSocket.OPEN) socket.close();
        }
      });
      await expect.poll(() => actual.evaluate(() => (window as any).__hiddenReconnectSent.includes('project_view_ready')
        && document.visibilityState), { timeout: 30_000 }).toBe('hidden');
      await expect.poll(() => actual.evaluate(() => (window as any).__gwtPlaywrightMessages?.filter((entry: any) =>
        entry.payload.kind === 'project_execution_status').at(-1)?.payload.status.view_state), { timeout: 30_000 }).toBe('open');
      await actual.evaluate(() => { delete (document as any).visibilityState; });
    } catch (error) {
      await actual.screenshot({ path: testInfo.outputPath('cold-failure.png') }).catch(() => {});
      await testInfo.attach('cold-backend-messages', { body: JSON.stringify(await page.evaluate(() => (window as any).__coldEvents).catch(() => [])), contentType: 'application/json' });
      throw error;
    } finally {
      await actual.close();
      await page.evaluate(() => (window as any).__coldObserver?.close()).catch(() => {});
      if (key) await readLiveHubCatalog(page, base!, { send: { kind: 'preview_close_project', project_key: key, project_wide: true } }).catch(() => {});
      // Keep fixture history inside the owned isolated HOME until teardown.
    }
    expect(errors).toEqual([]);
  });
});
