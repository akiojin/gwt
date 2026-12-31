/**
 * SPEC #2780 — "gwt updates" screen live E2E.
 *
 * Unlike the other release-notes related tests (the gwt-core parser unit
 * tests and the linkedom DOM tests in `crates/gwt/web/__tests__/`), this
 * spec runs against a **live** gwt backend over a real WebSocket. It does
 * NOT use `installEmbeddedRoutes`, because the whole point is to exercise
 * the `open_release_notes` -> `release_notes_payload` round-trip that the
 * embedded-route tests skip.
 *
 * Required environment:
 *   GWT_PLAYWRIGHT_BASE_URL=http://127.0.0.1:<port>   # a running gwt server
 *
 * The spec auto-skips when the env var is missing so CI runs without
 * a live backend stay green; the live coverage runs explicitly via
 * the gwt-verify --mode pre-pr flow once a real server is wired up.
 */
import { test, expect, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { gotoLiveGwt, suppressInitialFrontendReady } from "./_helpers/live-gwt";
import { chooseInNavigation } from "./_helpers/navigation";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";
const RELEASE_NOTES_VISIBLE_TIMEOUT_MS = 15_000;
const PROJECT_ROOT = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? process.cwd();
const CURRENT_VERSION = currentGwtVersion();
const errorsByPage = new WeakMap<Page, string[]>();

// `serial` because every test in this file talks to the same live backend.
// In parallel mode the chromium-dark and chromium-light projects race against
// each other for the modal-backdrop state and the WebSocket session, which
// flaps the click interception logic. Sequential execution keeps the spec
// stable while leaving the rest of `pnpm test:visual` parallel.
test.describe.serial("gwt updates screen (live backend)", () => {
  test.skip(!BASE, "GWT_PLAYWRIGHT_BASE_URL is not set; live E2E skipped");

  test.beforeEach(async ({ page }, info) => {
    const errors: string[] = [];
    errorsByPage.set(page, errors);
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    const theme = info.project.name.includes('light') ? 'light' : 'dark';
    await page.addInitScript(value => localStorage.setItem('gwt:ui:theme', value), theme);
    await suppressInitialFrontendReady(page);
    await gotoLiveGwt(page, BASE, { enableTestBridge: true });
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await injectReleaseNotesWorkspace(page, CURRENT_VERSION);
    await expect(page.locator("#project-picker")).toBeHidden();
  });

  test.afterEach(async ({ page }) => {
    expect(errorsByPage.get(page)).toEqual([]);
  });

  test("clicking #app-version opens the gwt updates screen with the label target open", async ({
    page,
  }, info) => {
    const reads: Array<{ id: string; focus_version: string }> = [];
    let connections = 0;
    let droppedReplyId: string | null = null;
    await page.routeWebSocket(/\/ws\?.*repo_hash=/, socket => {
      connections++;
      const server = socket.connectToServer();
      socket.onMessage(message => {
        const request = typeof message === "string" ? JSON.parse(message) : null;
        if (request?.kind === "open_release_notes") reads.push(request);
        server.send(message);
      });
      server.onMessage(message => {
        const reply = typeof message === "string" ? JSON.parse(message) : null;
        if (reply?.kind === "release_notes_payload" && droppedReplyId === null) {
          droppedReplyId = reply.id;
          return;
        }
        socket.send(message);
      });
    });
    const closeProjectSocket = () => page.evaluate(() => {
      const socket = (window as any).__gwtPlaywrightSockets.findLast((socket: WebSocket) =>
        socket.readyState === WebSocket.OPEN && new URL(socket.url).searchParams.has("repo_hash"));
      if (!socket) throw new Error("owning project socket is missing");
      socket.close();
    });
    // Install interception before this document creates its owning socket.
    await page.reload();
    await injectReleaseNotesWorkspace(page, CURRENT_VERSION);
    await expect.poll(() => connections).toBe(1);
    const label = page.locator("#app-version");
    await expect(label).toBeVisible();
    const labelText = (await label.textContent())?.trim() ?? "";
    const [currentVersion, latestVersion = ""] = labelText
      .replace(/^v/, "")
      .split(" -> ");
    const expectedVersion = latestVersion || currentVersion;
    expect(currentVersion).toMatch(/^\d+\.\d+\.\d+$/);
    expect(expectedVersion).toMatch(/^\d+\.\d+\.\d+$/);

    await label.click();
    await expect.poll(() => droppedReplyId).not.toBeNull();
    expect(reads).toHaveLength(1);
    await expect(page.locator("#release-notes-window")).toBeVisible();
    await expect(page.locator(".gwt-updates__changes")).toContainText("Loading release notes…");
    await closeProjectSocket();
    await expect.poll(() => reads.length, { timeout: 20_000 }).toBe(2);
    expect(reads[1].id).not.toBe(reads[0].id);
    expect(reads[1].focus_version).toBe(expectedVersion);

    const window = page.locator("#release-notes-window");
    await expect(window).toBeVisible({
      timeout: RELEASE_NOTES_VISIBLE_TIMEOUT_MS,
    });
    await expect(page.getByRole("region", { name: "Main pane", exact: true })).toHaveAttribute("data-surface", "updates");

    await expect(releaseHead(page, expectedVersion)).toHaveAttribute("aria-expanded", "true");
    await expect(releaseHead(page, currentVersion)).toContainText("In use");
    await expect(window.locator("[data-updates-version]")).toHaveText(currentVersion);
    expect(reads).toHaveLength(2);
    await info.attach("Release Notes lost-reply recovery", {
      body: JSON.stringify({ reads, droppedReplyId, connections }), contentType: "application/json",
    });
    await page.screenshot({ path: info.outputPath("release-notes.png") });
  });

  test("opening another version keeps the first one open", async ({ page }) => {
    await page.locator("#app-version").click();
    const window = page.locator("#release-notes-window");
    await expect(window).toBeVisible({ timeout: RELEASE_NOTES_VISIBLE_TIMEOUT_MS });
    await expect(releaseHead(page, CURRENT_VERSION)).toHaveAttribute("aria-expanded", "true");

    const row = window.locator(".gwt-updates__release").nth(1);
    const head = row.locator(".gwt-updates__release-head");
    await head.click();
    await expect(head).toHaveAttribute("aria-expanded", "true");
    await expect(row.locator(".gwt-updates__detail")).toBeVisible();
    await expect(head).toBeFocused();
    await expect(releaseHead(page, CURRENT_VERSION)).toHaveAttribute("aria-expanded", "true");
    await head.click();
    await expect(row.locator(".gwt-updates__detail")).toHaveCount(0);
  });

  test("rendered notes survive an error without merge or develop-sync noise", async ({ page }) => {
    await page.locator("#app-version").click();
    const window = page.locator("#release-notes-window");
    await expect(releaseHead(page, CURRENT_VERSION)).toBeVisible();
    const changes = window.locator(".gwt-updates__changes");
    await expect(changes).not.toContainText(
      /Merge .*develop|develop sync|sync develop|develop.*(sync|同期)|Developを同期/i,
    );
    await page.evaluate(() => {
      globalThis.dispatchEvent(new CustomEvent("__gwt_test_inject", {
        detail: { kind: "release_notes_error", message: "Release notes fixture unavailable" },
      }));
    });
    await expect(changes.getByRole("alert")).toContainText("Release notes fixture unavailable");
    await expect(changes.getByRole("link", { name: "Open the full changelog" })).toBeVisible();
    await expect(releaseHead(page, CURRENT_VERSION)).toBeVisible();
    await page.locator("#app-version").click();
    await expect(changes.getByRole("alert")).toHaveCount(0);
    await expect(releaseHead(page, CURRENT_VERSION)).toHaveAttribute("aria-expanded", "true");
  });

  test("the screen is left through the rail and opens again from the keyboard", async ({ page }) => {
    const window = page.locator("#release-notes-window");
    await page.locator("#app-version").click();
    await expect(window).toBeVisible({ timeout: RELEASE_NOTES_VISIBLE_TIMEOUT_MS });
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    await expect(window).toBeHidden();
    // Use locator.press so Playwright handles focus + key dispatch atomically;
    // separate focus()+keyboard.press() races against any element that competes
    // for focus during workspace boot.
    await page.locator("#app-version").press("Enter");
    await expect(window).toBeVisible();
    await expect(releaseHead(page, CURRENT_VERSION)).toHaveAttribute("aria-expanded", "true");
  });

  test("payload bursts share one render and a hidden screen is not redrawn", async ({ page }, info) => {
    await page.locator("#app-version").click();
    const notes = page.locator("#release-notes-window");
    await expect(releaseHead(page, CURRENT_VERSION)).toBeVisible();
    const burst = await page.evaluate(async () => {
      const changes = document.querySelector(".gwt-updates__changes")!;
      const list = changes.querySelector(".gwt-updates__releases");
      const previous = list!.firstChild;
      const focused = document.activeElement;
      let renders = 0;
      const observer = new MutationObserver(records => {
        renders += records.flatMap(record => [...record.addedNodes])
          .filter(node => node instanceof Element && node.matches(".gwt-updates__release")).length;
      });
      observer.observe(changes, { childList: true, subtree: true });
      const versions = () => [...document.querySelectorAll(".gwt-updates__release")].map(node => node.getAttribute("data-version"));
      try {
        for (let index = 1; index <= 50; index++) {
          window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
            kind: "release_notes_payload", current_version: "9.0.50",
            entries: [{ version: `9.0.${index}`, sections: [] }],
          } }));
        }
        const deferred = document.querySelector(".gwt-updates__releases")?.firstChild === previous;
        await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
        const row = document.querySelector(".gwt-updates__release");
        window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
          kind: "runtime_health", snapshot: {},
        } }));
        await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
        return { deferred, renders, versions: versions(),
          unrelatedPreserved: document.querySelector(".gwt-updates__release") === row,
          focusPreserved: document.activeElement === focused };
      } finally { observer.disconnect(); }
    });
    expect(burst).toEqual({ deferred: true, renders: 1, versions: ["9.0.50"], unrelatedPreserved: true, focusPreserved: true });
    await info.attach("release-notes-frame-burst", { body: JSON.stringify(burst), contentType: "application/json" });
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    await expect(notes).toBeHidden();
    await page.evaluate(async () => {
      window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
        kind: "release_notes_error", message: "Pending error",
      } }));
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    });
    await expect(notes).toBeHidden();
    await expect(notes).not.toContainText("Pending error");
    await page.locator("#app-version").click();
    await expect(releaseHead(page, CURRENT_VERSION)).toHaveAttribute("aria-expanded", "true");
    await page.evaluate(() => {
      (window as any).__releaseNotesRaf = window.requestAnimationFrame;
      window.requestAnimationFrame = () => 0;
      (window as any).__releaseNotesFallbackStart = performance.now();
      window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
        kind: "release_notes_error", message: "Fallback release notes error",
      } }));
    });
    try {
      await expect(notes.locator(".gwt-updates__error")).toContainText("Fallback release notes error", { timeout: 1000 });
      const elapsed = await page.evaluate(() => performance.now() - (window as any).__releaseNotesFallbackStart);
      expect(elapsed).toBeLessThan(1000);
      await info.attach("release-notes-frame-fallback", { body: JSON.stringify({ elapsed }), contentType: "application/json" });
      await page.screenshot({ path: info.outputPath("release-notes-frame.png") });
    } finally {
      await page.evaluate(() => { window.requestAnimationFrame = (window as any).__releaseNotesRaf; });
    }
  });
});

function releaseHead(page: Page, version: string) {
  return page.locator(`.gwt-updates__release[data-version="${version}"] .gwt-updates__release-head`);
}

function currentGwtVersion(): string {
  const cargoToml = readFileSync(join(PROJECT_ROOT, "Cargo.toml"), "utf8");
  const match = cargoToml.match(/^version\s*=\s*"([^"]+)"/m);
  if (!match) {
    throw new Error(`Could not read package version from ${PROJECT_ROOT}/Cargo.toml`);
  }
  return match[1];
}

async function injectReleaseNotesWorkspace(
  page: Page,
  currentVersion: string,
): Promise<void> {
  await page.evaluate(
    ({ projectRoot, version }) => {
      window.dispatchEvent(
        new CustomEvent("__gwt_test_inject", {
          detail: {
            kind: "workspace_state",
            workspace: {
              app_version: version,
              tabs: [
                {
                  id: "release-notes-tab",
                  title: "Release Notes Fixture",
                  project_root: projectRoot,
                  kind: "git",
                  workspace: {
                    viewport: { x: 0, y: 0, zoom: 1 },
                    windows: [],
                  },
                },
              ],
              active_tab_id: "release-notes-tab",
              recent_projects: [],
            },
          },
        }),
      );
    },
    { projectRoot: PROJECT_ROOT, version: currentVersion },
  );
}
