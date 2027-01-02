/* Issue #4538 AC-6 — Project-per-Browser-Tab against a live isolated gwt.
 *
 * One browser tab is one Project URL (`/p/<repo-hash>`):
 * - A/B: a mutation in Project A never reaches a tab bound to Project B.
 * - A/A: two tabs on Project A mirror the same state.
 * - reconnect: a dropped Project socket rebinds from the URL and only that
 *   client receives the full sync.
 * - URL stability: workspace actions and cross-project navigation never
 *   change a Project tab's URL; a Project link opens in the tab it is in.
 * - routing: `/` is the picker, an unknown hash answers not found, and a
 *   known Recent Project auto-opens on direct access.
 *
 * Requires the browser-check isolated checkout server seeded with at least
 * two Projects (GWT_PLAYWRIGHT_BASE_URL). Runs in both Operator themes.
 */
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { useManagedBrowserSource } from "./_helpers/managed-browser-source";
import {
  focusLiveWindow,
  gotoLiveGwt,
  liveGwtProjectUrl,
  readLiveHubCatalog,
  sendLiveGwtEvent,
  withLiveGwtBackendLock,
} from "./_helpers/live-gwt";
import { openTasks } from "./_helpers/agent-entry";
import { seedFixturePm } from "./_helpers/pm-state.cjs";

useManagedBrowserSource(test);

type Frame = { kind: string; scope: string | null; payload: any };

function collectBrowserErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  return errors;
}

function recordFrames(page: Page): Frame[] {
  const frames: Frame[] = [];
  page.on("websocket", (socket) => {
    const scope = new URL(socket.url()).searchParams.get("repo_hash");
    socket.on("framereceived", ({ payload }) => {
      try {
        const event = JSON.parse(String(payload));
        frames.push({ kind: event.kind, scope, payload: event });
      } catch {
        /* non-JSON frames are irrelevant */
      }
    });
  });
  return frames;
}

async function createLiveShell(page: Page): Promise<string> {
  const shells = page.locator('.workspace-window[data-preset="shell"]');
  const ids = async () => shells.evaluateAll((nodes) =>
    nodes.map((node) => (node as HTMLElement).dataset.id!));
  const before = new Set(await ids());
  await sendLiveGwtEvent(page, {
    kind: "create_window",
    preset: "shell",
    bounds: { x: 80, y: 80, width: 640, height: 380 },
  });
  const created = async () => (await ids()).filter((id) => !before.has(id));
  await expect.poll(created, { timeout: 30_000 }).toHaveLength(1);
  const id = (await created())[0];
  await showShell(page, id);
  return id;
}

// Opens one more project. A linked worktree, as a plain clone is first asked
// about its layout. Neither its PM nor work of its own starts.
async function openAnotherProject(page: Page, base: string, home: string) {
  const fixture = await mkdtemp(join(home, "in-place-"));
  const source = join(fixture, "source"), root = join(fixture, "another-project");
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GWT_")));
  Object.assign(env, { HOME: home, USERPROFILE: home, GIT_CONFIG_NOSYSTEM: "1" });
  execFileSync("git", ["init", "-q", source], { env });
  execFileSync("git", ["-C", source, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
    "commit", "--allow-empty", "-qm", "Another project"], { env });
  execFileSync("git", ["-C", source, "worktree", "add", "--detach", "-q", root], { env });
  const gwtd = join(process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT!, "target/debug", process.platform === "win32" ? "gwtd.exe" : "gwtd");
  const status = JSON.parse(execFileSync(gwtd, { cwd: root, env, encoding: "utf8",
    input: JSON.stringify({ schema_version: 1, operation: "issue.monitor.status", params: {} }) + "\n" }));
  const key: string = status.project_store?.hash;
  expect(key).toMatch(/^[a-f0-9]{16}$/);
  const state = join(home, ".gwt/projects", key, "project-state");
  await mkdir(state, { recursive: true });
  seedFixturePm(state);
  await writeFile(join(state, "issue-monitor.json"), '{"enabled":false,"max_active_agents":1,"priority_order":[]}');
  const catalog = await readLiveHubCatalog(page, base, {
    send: { kind: "reopen_recent_project", path: root },
    until: (catalog, expected) => catalog.projects.some((entry) => entry.project_key === expected), arg: key,
  });
  return catalog.projects.find((entry) => entry.project_key === key)!;
}

async function expectTheme(page: Page, theme: string) {
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
}

test.describe("Project-per-Browser-Tab (live)", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("A/B isolation, A/A mirror, scoped reconnect, and URL stability", async ({ page, context }, testInfo) => {
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    test.skip(!base, "requires browser-check isolated checkout server with two projects");
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await withLiveGwtBackendLock(base!, testInfo, async () => {
      const catalog = await readLiveHubCatalog(page, base!);
      expect(catalog.projects.length, "isolated session must seed projects A and B").toBeGreaterThanOrEqual(2);
      const [projectA, projectB] = catalog.projects;
      const other = await context.newPage();
      const mirror = await context.newPage();
      const pages = [page, other, mirror];
      const keys = [projectA.project_key, projectB.project_key, projectA.project_key];
      const errors = pages.map(collectBrowserErrors);
      const frames = pages.map(recordFrames);
      const created: Array<{ page: Page; id: string }> = [];
      try {
        for (const [index, current] of pages.entries()) {
          await gotoLiveGwt(current, base!, { enableTestBridge: true, projectKey: keys[index] });
          await expect.poll(() => frames[index].some((frame) =>
            frame.kind === "workspace_state" && frame.scope === keys[index])).toBe(true);
          await expectTheme(current, theme);
          expect(current.url()).toBe(liveGwtProjectUrl(base!, keys[index]));
        }

        // A/B isolation and A/A mirror.
        const aWindow = await createLiveShell(page);
        created.push({ page, id: aWindow });
        await showShell(mirror, aWindow);
        await expect(mirror.locator(`.workspace-window[data-id="${aWindow}"]`)).toBeVisible();
        await expect(other.locator(`.workspace-window[data-id="${aWindow}"]`)).toHaveCount(0);
        const bWindow = await createLiveShell(other);
        created.push({ page: other, id: bWindow });
        await showShell(page, aWindow);
        await showShell(other, bWindow);
        await expect(page.locator(`.workspace-window[data-id="${bWindow}"]`)).toHaveCount(0);
        await expect(mirror.locator(`.workspace-window[data-id="${bWindow}"]`)).toHaveCount(0);

        // T-103: actual PTY output/status must follow the window owner, and
        // both A clients must receive it. Split the marker in the command so
        // echoed input alone cannot satisfy the output assertion.
        const output = (index: number, id: string, kind = "terminal_output") => frames[index]
          .filter((frame) => frame.kind === kind && frame.payload.id === id)
          .map((frame) => Buffer.from(frame.payload.data_base64, "base64").toString()).join("");
        for (const [current, id, suffix] of [[page, aWindow, "A"], [other, bWindow, "B"]] as const) {
          await expect.poll(() => frames[current === page ? 0 : 1].some((frame) =>
            frame.kind === "terminal_status" && frame.payload.id === id)).toBe(true);
          await expect.poll(() => current.evaluate((id) =>
            (window as any).__gwtTerminalTestApi.bufferText(id).trim(), id), { timeout: 30_000 })
            .toMatch(/[^\n]+[>$#%]$/);
          await sendLiveGwtEvent(current, { kind: "terminal_input", id,
            data: `node -p "'GWT_SCOPE_' + '${suffix}'"\r` });
        }
        await expect.poll(() => output(0, aWindow)).toContain("GWT_SCOPE_A");
        await expect.poll(() => output(2, aWindow)).toContain("GWT_SCOPE_A");
        await expect.poll(() => output(1, bWindow)).toContain("GWT_SCOPE_B");
        const terminalKinds = ["terminal_output", "terminal_status", "terminal_snapshot", "terminal_preview"];
        const expectTerminalIsolation = () => {
          for (const [index, foreignId] of [[0, bWindow], [1, aWindow], [2, bWindow]] as const) {
            expect(frames[index].filter((frame) => terminalKinds.includes(frame.kind))
              .map((frame) => frame.payload.id)).not.toContain(foreignId);
          }
        };
        expectTerminalIsolation();
        for (const [index, received] of frames.entries()) {
          const snapshots = received.filter((frame) => frame.kind === "workspace_state");
          expect(snapshots.every((frame) => frame.scope === keys[index]
            && frame.payload.workspace.tabs.length === 1
            && frame.payload.workspace.tabs[0].project_key === keys[index])).toBe(true);
        }
        await page.screenshot({ path: testInfo.outputPath(`project-a-${theme}.png`) });
        await other.screenshot({ path: testInfo.outputPath(`project-b-${theme}.png`) });

        // Reconnect: only the reconnecting client receives its full sync.
        // A Project full sync is a client-only reply that starts with the Hub
        // catalog; Project broadcasts never carry `hub_state`, so a
        // `hub_state` frame on a Project socket marks exactly one full sync.
        const fullSyncs = () => frames.map((received) =>
          received.filter((frame) => frame.kind === "hub_state" && frame.scope).length);
        const before = fullSyncs();
        await page.evaluate(() => {
          for (const socket of (window as any).__gwtPlaywrightSockets ?? []) {
            if (socket.url.includes("repo_hash=") && socket.readyState === WebSocket.OPEN) socket.close();
          }
        });
        await expect.poll(() => fullSyncs()[0], { timeout: 15_000 }).toBe(before[0] + 1);
        await expect.poll(() => frames[0].filter((frame) => frame.kind === "workspace_state").at(-1)?.scope)
          .toBe(projectA.project_key);
        expect(fullSyncs().slice(1)).toEqual(before.slice(1));
        await showShell(page, aWindow);
        await expect(page.locator(`.workspace-window[data-id="${aWindow}"]`)).toBeVisible();
        await expect.poll(() => output(0, aWindow, "terminal_snapshot")).toContain("GWT_SCOPE_A");
        expectTerminalIsolation();

        // URL stability: workspace actions keep the URL; another Project and
        // Hub links open Projects in new browser tabs.
        // Park each A client's auxiliary Shell before removing it; an empty
        // Settings host otherwise requests a replacement Settings window.
        for (const current of [page, mirror]) await openTasks(current);
        await sendLiveGwtEvent(page, { kind: "close_window", id: aWindow });
        created.shift();
        await expect(mirror.locator(`.workspace-window[data-id="${aWindow}"]`)).toHaveCount(0);
        expect(page.url()).toBe(liveGwtProjectUrl(base!, projectA.project_key));
        await expect(page.locator("#project-home-link")).toHaveCount(0);
        const hubTab = await context.newPage();
        await hubTab.goto(liveGwtProjectsUrl(base!));
        await expect(hubTab.locator("[data-hub]")).toBeVisible();
        await hubTab.locator(`[data-hub-list="open"] a.gwt-hub__project[href="/p/${projectB.project_key}"]`).click();
        await expect.poll(() => hubTab.url()).toBe(liveGwtProjectUrl(base!, projectB.project_key));
        await hubTab.close();
        expect(page.url()).toBe(liveGwtProjectUrl(base!, projectA.project_key));
      } finally {
        for (const current of pages) if (!current.isClosed())
          await openTasks(current).catch(() => {});
        for (const window of created) {
          await sendLiveGwtEvent(window.page, { kind: "close_window", id: window.id }).catch(() => {});
        }
        await other.close();
        await mirror.close();
      }
      expect(errors.flat()).toEqual([]);
    });
  });

  test("another project opens in place, and Back returns to the one before it", async ({ page }, testInfo) => {
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    const home = process.env.GWT_PLAYWRIGHT_CHECK_HOME;
    test.skip(!base || !home || !process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT, "requires browser-check isolated checkout server and HOME");
    test.setTimeout(120_000);
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await withLiveGwtBackendLock(base!, testInfo, async () => {
      const { projects: [projectA] } = await readLiveHubCatalog(page, base!);
      const projectB = await openAnotherProject(page, base!, home!);
      const errors = collectBrowserErrors(page);
      const sent: Array<{ scope: string | null; text: string }> = [];
      page.on("websocket", socket => {
        const scope = new URL(socket.url()).searchParams.get("repo_hash");
        socket.on("framesent", ({ payload }) => sent.push({ scope, text: String(payload) }));
      });
      await gotoLiveGwt(page, base!, { enableTestBridge: true, projectKey: projectA.project_key });
      const row = (key: string) => page.locator(`a[data-side-project="${key}"]`);
      const name = page.locator(".app-head__project-name:visible");
      const shell = await createLiveShell(page);
      const nameA = await name.textContent();
      try {
        await row(projectB.project_key).evaluate(node => { (window as any).__kept = node; });
        const leftAt = sent.length;
        await row(projectB.project_key).click();
        await expect(page).toHaveURL(new RegExp(`/p/${projectB.project_key}`));
        await expect(name).not.toHaveText(nameA!);
        await expect(row(projectB.project_key)).toHaveAttribute("aria-current", "page");
        expect(await page.evaluate(key => (window as any).__kept === document.querySelector(`a[data-side-project="${key}"]`),
          projectB.project_key), "the navigation is the same element: nothing was loaded again").toBe(true);
        await expect.poll(() => sent.some(({ scope }) => scope === projectB.project_key)).toBe(true);
        await expect(page.locator(`.workspace-window[data-id="${shell}"]`)).toHaveCount(0);
        const after = sent.slice(leftAt);
        const first = after.findIndex(({ scope }) => scope === projectB.project_key);
        expect(after.slice(first).filter(({ scope, text }) => scope === projectA.project_key || text.includes(shell))).toEqual([]);
        await page.screenshot({ path: testInfo.outputPath(`in-place-${theme}.png`) });

        await page.goBack();
        await expect(page).toHaveURL(new RegExp(`/p/${projectA.project_key}`));
        await expect(name).toHaveText(nameA!);
        // The screen that was left, with nothing loaded again.
        await expect(page.locator(`.split-pane .workspace-window[data-id="${shell}"]`)).toBeVisible();
        expect(await page.evaluate(() => (window as any).__kept?.isConnected)).toBe(true);
        await page.goForward();
        await expect(page).toHaveURL(new RegExp(`/p/${projectB.project_key}`));
        await expect(name).not.toHaveText(nameA!);
        // Home and back, on the same page.
        await page.evaluate(() => { (window as any).__samePage = true; });
        await page.locator('#app-side-main [data-destination="home"]').click();
        await expect(page.locator("[data-hub]")).toBeVisible();
        await expect(page.locator("#app")).toHaveCount(0);
        await expect(row(projectB.project_key)).toBeVisible();
        await page.goBack();
        await expect(page).toHaveURL(new RegExp(`/p/${projectB.project_key}`));
        await expect(name).not.toHaveText(nameA!);
        await expect(page.locator("[data-hub]")).toHaveCount(0);
        expect(await page.evaluate(() => (window as any).__samePage)).toBe(true);
        await page.reload();
        await expect(name).not.toHaveText(nameA!);
        await expect(page).toHaveURL(new RegExp(`/p/${projectB.project_key}`));
      } finally {
        await gotoLiveGwt(page, base!, { enableTestBridge: true, projectKey: projectA.project_key });
        await sendLiveGwtEvent(page, { kind: "close_window", id: shell }).catch(() => {});
        await readLiveHubCatalog(page, base!, {
          send: { kind: "preview_close_project", project_key: projectB.project_key, project_wide: true },
          until: (catalog, key) => catalog.projects.some((entry) => entry.project_key === key && entry.execution?.effective_state === "stopped"), arg: projectB.project_key,
        }).catch(() => {});
      }
      expect(errors).toEqual([]);
    });
  });

  test("Hub picker, not-found routes, and Recent auto-open", async ({ page, context }, testInfo) => {
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    test.skip(!base, "requires browser-check isolated checkout server");
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await withLiveGwtBackendLock(base!, testInfo, async () => {
      const errors = collectBrowserErrors(page);
      const recentRoot = await mkdtemp(join(tmpdir(), "gwt-4538-recent-"));
      let recentProjectKey: string | undefined;
      try {
        // Hub: picker only, path-free links that open in this tab.
        await gotoLiveGwt(page, base!, { hub: true });
        const hub = page.locator("[data-hub]");
        await expect(hub).toBeVisible();
        await expectTheme(page, theme);
        await expect(page).toHaveTitle("gwt — Home");
        for (const selector of ["#app", "#project-tabs", ".workspace-window"]) {
          await expect(page.locator(selector)).toHaveCount(0);
        }
        await expect(page.locator('[data-hub-action="open-project"]')).toBeVisible();
        const links = hub.locator('[data-hub-list="open"] a.gwt-hub__project');
        await expect(links.first()).toBeVisible();
        for (const link of await links.all()) {
          await expect(link).toHaveAttribute("href", /^\/p\/[0-9a-f]{16}$/);
          expect(await link.getAttribute("target")).toBeNull();
        }
        await page.screenshot({ path: testInfo.outputPath(`hub-${theme}.png`) });
        await links.first().click();
        await expect(page.locator("#close-project-button")).toBeVisible();
        expect(new URL(page.url()).pathname).toMatch(/^\/p\/[0-9a-f]{16}$/);

        // Invalid hash: HTTP 404, path-free.
        const invalid = await page.request.get(new URL("/p/zzz", base!).toString());
        expect(invalid.status()).toBe(404);
        expect(await invalid.text()).toContain("Project not found");

        // Valid but unknown hash: deterministic not-found view.
        await page.goto(liveGwtProjectUrl(base!, "cccccccccccccccc"));
        await expect(page.locator("[data-route-not-found]")).toBeVisible();
        await expect(page.locator("[data-route-not-found]").getByRole("link", { name: "Go to Home" })).toHaveAttribute("href", "/");

        // Known Recent, currently closed: direct access auto-opens it.
        const withRecent = await readLiveHubCatalog(page, base!, {
          send: { kind: "reopen_recent_project", path: recentRoot },
          until: (catalog, name) => catalog.recent_projects.some((entry) => entry.path.replaceAll('\\', '/').endsWith(`/${name}`)),
          arg: recentRoot.replaceAll('\\', '/').split('/').at(-1),
        });
        const recentName = recentRoot.replaceAll('\\', '/').split('/').at(-1);
        const recent = withRecent.recent_projects.find((entry) => entry.path.replaceAll('\\', '/').endsWith(`/${recentName}`))!;
        const openEntry = await readLiveHubCatalog(page, base!, {
          until: (catalog, key) => catalog.projects.some((entry) => entry.project_key === key), arg: recent.project_key,
        });
        recentProjectKey = openEntry.projects.find((entry) => entry.project_key === recent.project_key)!.project_key;
        await readLiveHubCatalog(page, base!, {
          send: { kind: "preview_close_project", project_key: recentProjectKey, project_wide: true },
          until: (catalog, key) => catalog.projects.some((entry) => entry.project_key === key && entry.execution?.effective_state === "stopped"), arg: recent.project_key,
        });
        recentProjectKey = undefined;
        await page.goto(liveGwtProjectUrl(base!, recent.project_key!));
        await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 30_000 });
        const reopened = await readLiveHubCatalog(page, base!, {
          until: (catalog, key) => catalog.projects.some((entry) => entry.project_key === key), arg: recent.project_key,
        });
        recentProjectKey = reopened.projects.find((entry) => entry.project_key === recent.project_key)!.project_key;
      } finally {
        if (recentProjectKey) {
          await readLiveHubCatalog(page, base!, {
            send: { kind: "preview_close_project", project_key: recentProjectKey, project_wide: true },
          }).catch(() => {});
        }
        await rm(recentRoot, { recursive: true, force: true });
      }
      expect(errors).toEqual([]);
    });
  });
});

async function showShell(page: Page, id: string) {
  await focusLiveWindow(page, id);
}
