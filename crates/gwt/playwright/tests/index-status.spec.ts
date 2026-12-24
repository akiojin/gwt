/* SPEC-1939 Phase 13+15 — project-bar Index badge withdrawn. The remaining
 * coverage exercises the dedicated Index window health and search panels
 * using the SPEC-2017 Kanban fixture pattern:
 * the embedded frontend is served via `installEmbeddedRoutes`
 * (`_helpers/embedded-frontend.ts`) and the WebSocket is stubbed with a
 * deterministic backend that emits canned `workspace_state` +
 * `project_index_status` events. The live reconnect case uses a real backend;
 * fixture cases can also fetch binary-served assets when a base URL is set.
 */
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { acquireLiveGwtBackendLock, gotoLiveGwt, sendLiveGwtEvent } from "./_helpers/live-gwt";

test("live backend replays fresh index health after reconnect and completes offline index search", async ({ page }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires browser-check isolated backend");
  await page.setViewportSize({ width: 1440, height: 900 });
  const release = await acquireLiveGwtBackendLock(base!, testInfo);
  const errors: string[] = [];
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  page.on("pageerror", (error) => errors.push(String(error)));
  let controlledHealth = false;
  await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
    const server = socket.connectToServer();
    server.onMessage(message => {
      const event = typeof message === "string" ? JSON.parse(message) : null;
      if (!(controlledHealth && event?.kind === "project_index_status")) socket.send(message);
    });
    socket.onMessage(message => server.send(message));
  });
  try {
    await gotoLiveGwt(page, base!, { enableTestBridge: true });
    const { table } = await openIndexHealthPanel(page, true, true);
    await expect(table.locator("tr[data-scope='issues']")).toBeVisible();
    const status = await page.waitForFunction(() => {
      const messages = (window as any).__gwtPlaywrightMessages ?? [];
      return messages.map((entry: any) => entry.payload)
        .findLast((payload: any) => payload.kind === "project_index_status" && payload.status?.scopes?.issues);
    }).then((handle) => handle.jsonValue());
    // A fresh HOME can legitimately have an index awaiting repair. Verify the
    // backend's actual health rather than requiring the user's populated index.
    const cellClass = status.status.scopes.issues.healthy ? 'ready' : 'unhealthy';
    await expect(table.locator(`tr[data-scope='issues'] .settings-index-cell.${cellClass}`)).toBeVisible();
    await sendLiveGwtEvent(page, { kind: "refresh_index_status", project_root: status.project_root });
    await expect(table.locator(`tr[data-scope='issues'] .settings-index-cell.${cellClass}`)).toBeVisible();

    await gotoLiveGwt(page, page.url(), { enableTestBridge: true });
    const reconnected = await openIndexHealthPanel(page, false, true);
    await expect(reconnected.table.locator(`tr[data-scope='issues'] .settings-index-cell.${cellClass}`)).toBeVisible();
    // Keep the real request/reply and receiver path offline: only the wire
    // query is empty, which returns before index runtime/model provisioning.
    // Nonempty result bodies and errors are controlled in the fixture below.
    await page.evaluate(() => {
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (data) {
        if (typeof data === "string") {
          const payload = JSON.parse(data);
          if (payload.kind === "search_project_index") {
            (window as any).__gwtLiveIndexSearchRequest = payload;
            return send.call(this, JSON.stringify({ ...payload, query: "" }));
          }
        }
        return send.call(this, data);
      };
    });
    await reconnected.root.locator("[data-index-tab='search']").click();
    await reconnected.root.locator(".index-search-input").fill("offline receiver acceptance");
    const reply = await page.waitForFunction(() => {
      const request = (window as any).__gwtLiveIndexSearchRequest;
      const messages = (window as any).__gwtPlaywrightMessages ?? [];
      return request && messages.map((entry: any) => entry.payload).findLast((payload: any) =>
        payload.kind === "project_index_search_results" && payload.id === request.id
        && payload.request_id === request.request_id);
    }, undefined, { timeout: 10_000 }).then(handle => handle.jsonValue());
    expect(reply).toMatchObject({ query: "", results: [] });
    // The wire contract omits suggestions when the vector is empty.
    expect(reply.suggestions ?? []).toEqual([]);
    await expect(reconnected.root.locator(".index-search-input")).toHaveValue("offline receiver acceptance");
    await expect(reconnected.root.locator(".index-search-status")).toHaveText("No indexed results");
    await expect(reconnected.root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "false");
    await expect(reconnected.root.locator(".index-run-button")).toBeEnabled();
    // Only search response bodies are controlled; the page and transport above
    // still come from the isolated checkout and exercise a real reconnect.
    controlledHealth = true;
    await page.evaluate(() => {
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function(data) {
        if (typeof data === "string") {
          const request = JSON.parse(data);
          if ((window as any).__captureIndexActivation && request.kind === "create_window") {
            (window as any).__capturedIndexActivation = request;
            return;
          }
          if (request.kind === "search_project_index") {
            const root = document.querySelector(`[data-id="${CSS.escape(request.id)}"] .index-search-root`)!;
            (window as any).__indexFrameRequest = { ...request,
              disabledBeforeSend: (root.querySelector(".index-run-button") as HTMLButtonElement).disabled,
              busyBeforeSend: root.querySelector(".index-search-layout")?.getAttribute("aria-busy") };
            return;
          }
        }
        return send.call(this, data);
      };
    });
    await reconnected.root.locator(".index-search-input").hover();
    await reconnected.root.locator(".index-search-input").focus();
    const searchFrame = async (fallback: boolean) => reconnected.root.evaluate(async (root, fallback) => {
      const input = root.querySelector(".index-search-input") as HTMLInputElement;
      const list = root.querySelector(".index-result-list")!;
      const status = root.querySelector(".index-search-status")!;
      const focused = document.activeElement;
      const originalRaf = window.requestAnimationFrame;
      let renders = 0;
      let observer: MutationObserver | undefined;
      let deadline: ReturnType<typeof setTimeout> | undefined;
      if (fallback) window.requestAnimationFrame = () => 0;
      try {
        input.value = fallback ? "frame error" : "frame result";
        input.dispatchEvent(new Event("input", { bubbles: true }));
        (root.querySelector("form") as HTMLFormElement).requestSubmit();
        const request = (window as any).__indexFrameRequest;
        const previousNode = list.firstChild;
        const expected = fallback ? "Controlled search unavailable" : "Frame result";
        const started = performance.now();
        const rendered = new Promise<void>((resolve, reject) => {
          deadline = setTimeout(() => reject(new Error("search response render exceeded one second")), 1000);
          observer = new MutationObserver(records => {
            renders += records.filter(record => record.target === list)
              .flatMap(record => Array.from(record.addedNodes)).length;
            if (fallback ? status.textContent === expected : list.textContent?.includes(expected)) resolve();
          });
          observer.observe(root, { childList: true, subtree: true, characterData: true });
        });
        const event = fallback
          ? { kind: "project_index_search_error", id: request.id, request_id: request.request_id, message: expected }
          : { kind: "project_index_search_results", id: request.id, request_id: request.request_id,
            results: [{ scope: "issues", title: expected, preview: "Committed frame response", target: { kind: "memory" } }], suggestions: [] };
        window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: event }));
        // Duplicate responses are stale after the first accepted response.
        for (let count = 0; count < 49; count++) window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: event }));
        const unchanged = list.firstChild === previousNode;
        await rendered;
        return { unchanged, renders, elapsedMs: performance.now() - started,
          disabledBeforeSend: request.disabledBeforeSend, busyBeforeSend: request.busyBeforeSend,
          busyAfter: root.querySelector(".index-search-layout")?.getAttribute("aria-busy"),
          focusPreserved: document.activeElement === focused, hoverPreserved: root.matches(":hover") };
      } finally {
        clearTimeout(deadline);
        observer?.disconnect();
        window.requestAnimationFrame = originalRaf;
      }
    }, fallback);
    for (const fallback of [false, true]) {
      const measured = await searchFrame(fallback);
      expect(measured).toMatchObject({ unchanged: true, renders: 1, disabledBeforeSend: true,
        busyBeforeSend: "true", busyAfter: "false", focusPreserved: true, hoverPreserved: true });
      expect(measured.elapsedMs).toBeLessThan(1000);
      await testInfo.attach(`index-search-frame-${fallback ? "fallback" : "normal"}`, {
        body: JSON.stringify(measured), contentType: "application/json" });
      await testInfo.attach(`Index search ${fallback ? "error" : "results"}`, {
        body: await reconnected.root.screenshot(), contentType: "image/png" });
      if (!fallback) {
        const activation = await reconnected.root.evaluate(root => {
          const input = root.querySelector(".index-search-input") as HTMLInputElement;
          input.value = "pending activation";
          input.dispatchEvent(new Event("input", { bubbles: true }));
          (root.querySelector("form") as HTMLFormElement).requestSubmit();
          const request = (window as any).__indexFrameRequest;
          window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
            kind: "project_index_search_results", id: request.id, request_id: request.request_id,
            results: [{ title: "Unseen Board", target: { kind: "board" } }], suggestions: [],
          } }));
          const shown = root.querySelector(".index-detail-title")?.textContent;
          (window as any).__captureIndexActivation = true;
          (window as any).__capturedIndexActivation = null;
          try {
            (root.querySelector("[data-action='open-index-result']") as HTMLButtonElement).click();
            return { shown, attemptedCreate: (window as any).__capturedIndexActivation };
          } finally { (window as any).__captureIndexActivation = false; }
        });
        expect(activation).toEqual({ shown: "Frame result", attemptedCreate: null });
        await expect(reconnected.root.locator(".index-detail-title")).toHaveText("Unseen Board");
      }
    }
    await reconnected.root.locator(".index-search-health-summary").hover();
    await reconnected.root.locator(".index-search-input").focus();
    controlledHealth = true;
    const burst = await reconnected.root.evaluate(async (root, projectRoot) => {
      const summary = root.querySelector(".index-search-health-summary")!;
      const health = root.querySelector(".index-health-table")!;
      const before = summary.innerHTML;
      const focused = document.activeElement;
      const renders = { summary: 0, table: 0 };
      const summaryObserver = new MutationObserver(records => {
        renders.summary += records.reduce((count, record) => count + record.addedNodes.length, 0);
      });
      const tableObserver = new MutationObserver(records => {
        renders.table += records.flatMap(record => Array.from(record.addedNodes))
          .filter(node => node instanceof Element && node.matches("[data-role='index-settings-table']")).length;
      });
      summaryObserver.observe(summary, { childList: true });
      tableObserver.observe(health, { childList: true });
      try {
        for (let count = 1; count <= 50; count++) {
          window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
            kind: "project_index_status", project_root: projectRoot, status: {
              state: "ready", scopes: {
                issues: { healthy: true, document_count: count },
                specs: { healthy: true, document_count: 6 },
              },
            },
          } }));
        }
        // A trailing inactive project must not erase this frame's active data.
        window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
          kind: "project_index_status", project_root: `${projectRoot}/inactive`,
          status: { state: "error", scopes: {} },
        } }));
        const unchanged = summary.innerHTML === before;
        await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
        return { unchanged, renders, summary: summary.textContent,
          table: health.querySelector("tr[data-scope='issues']")?.textContent,
          focusPreserved: document.activeElement === focused };
      } finally {
        summaryObserver.disconnect();
        tableObserver.disconnect();
      }
    }, status.project_root);
    expect(burst.unchanged).toBe(true);
    expect(burst.renders).toEqual({ summary: 1, table: 1 });
    expect(burst.summary).toContain("Ready 2/9");
    expect(burst.table).toContain("50 docs");
    expect(burst.focusPreserved).toBe(true);
    await testInfo.attach("index-health-frame-burst", { body: JSON.stringify(burst), contentType: "application/json" });
    const fallbackStarted = Date.now();
    await page.evaluate(projectRoot => {
      (window as any).__indexRestoreRaf = window.requestAnimationFrame;
      window.requestAnimationFrame = () => 0;
      window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
        kind: "project_index_status", project_root: projectRoot,
        status: { state: "ready", scopes: { issues: { healthy: true, document_count: 51 } } },
      } }));
    }, status.project_root);
    try {
      await expect(reconnected.table.locator("tr[data-scope='issues']")).toContainText("51 docs", { timeout: 1000 });
      expect(Date.now() - fallbackStarted).toBeLessThan(1000);
      await expect(reconnected.root.locator(".index-search-health-summary")).toContainText("Ready 1/9");
      await expect(reconnected.root.locator(".index-search-input")).toBeFocused();
    } finally {
      await page.evaluate(() => { window.requestAnimationFrame = (window as any).__indexRestoreRaf; });
    }
    await reconnected.root.locator("[data-index-tab='health']").click();
    await expect(reconnected.table.locator("tr[data-scope='issues'] .ready")).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("data-theme",
      testInfo.project.name.includes("light") ? "light" : "dark");
    const screenshot = testInfo.outputPath("index-search-live-reconnect.png");
    await page.screenshot({ path: screenshot });
    await testInfo.attach("Index health frame", { path: screenshot, contentType: "image/png" });
    expect(errors).toEqual([]);
  } finally {
    await release();
  }
});

test.describe("Project Index status surface", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("project-bar Index badge has been withdrawn (Phase 13)", async ({ page }) => {
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, { state: "repair_required" });

    await page.goto(APP_URL);

    // The Project shell mounts without the retired Index badge.
    await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });
    await expect(page.locator("#index-status")).toHaveCount(0);
  });

  test("Index window Health renders the scope health table from project_index_status (T-IDX-106)", async ({
    page,
  }, testInfo) => {
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(String(error)));
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "repair_required",
      scopes: {
        specs: {
          healthy: false,
          repair_required: true,
          document_count: 5,
          reason: "count_mismatch",
        },
        files: {
          wtAhash: {
            healthy: false,
            repair_required: true,
            document_count: 0,
            reason: "manifest_missing",
          },
        },
      },
      worktrees: {
        wtAhash: { branch: "develop", path: "/abs/wtA" },
      },
    });

    await page.goto(APP_URL);
    const { root, table } = await openIndexHealthPanel(page);
    await expect(page.locator("html")).toHaveAttribute("data-theme",
      testInfo.project.name.includes("light") ? "light" : "dark");
    await expect(table).toBeVisible();

    const specsRow = table.locator("tr[data-scope='specs']");
    await expect(specsRow.locator(".settings-index-cell.unhealthy"))
      .toContainText("count_mismatch");

    const filesRow = table.locator("tr[data-scope='files']");
    await expect(filesRow.locator(".settings-index-cell[data-worktree-hash='wtAhash']"))
      .toContainText("manifest_missing");

    // Worktree column header should reflect the supplied branch label.
    await expect(table.locator("thead th[data-worktree-hash='wtAhash']"))
      .toContainText("develop");

    // The same committed status updates the visible Search summary and the
    // hidden Health table; opening Health must not be the update trigger.
    await root.locator("[data-index-tab='search']").click();
    await page.evaluate(() => window.__gwtFixtureWebSocket.setIndexStatus({
      state: "ready", scopes: {
        issues: { healthy: true, repair_required: false, document_count: 27 },
        specs: { healthy: true, repair_required: false, document_count: 6 },
      }, worktrees: {},
    }));
    await expect(root.locator(".index-search-health-summary")).toContainText("Ready 2/9");
    await expect(table.locator("tr[data-scope='specs'] .settings-index-cell.ready")).toHaveCount(1);
    await root.locator("[data-index-tab='health']").click();
    await expect(table.locator("tr[data-scope='issues'] .settings-index-cell.ready")).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath("index-health-shared-state.png") });
    expect(errors).toEqual([]);
  });

  test("Index window Health tab and refresh button request full status refresh", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "ready",
      scopes: {
        issues: {
          healthy: true,
          repair_required: false,
          document_count: 12,
          reason: "ready",
        },
      },
    });

    await page.goto(APP_URL);
    const { root } = await openIndexHealthPanel(page);
    const afterTabOpen = await readRefreshIndexStatusSends(page);
    expect(afterTabOpen.length).toBeGreaterThanOrEqual(1);
    expect(afterTabOpen.at(-1)).toMatchObject({
      kind: "refresh_index_status",
      project_root: "/fixture",
    });

    await root.locator("[data-action='refresh-index-status']").click();
    const afterManualRefresh = await readRefreshIndexStatusSends(page);
    expect(afterManualRefresh.length).toBeGreaterThan(afterTabOpen.length);
    expect(afterManualRefresh.at(-1)).toMatchObject({
      kind: "refresh_index_status",
      project_root: "/fixture",
    });
  });

  test("Index window Search summarizes degraded health and keeps search controls usable", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "repair_required",
      scopes: {
        issues: {
          healthy: true,
          repair_required: false,
          document_count: 12,
          reason: "ready",
        },
        specs: {
          healthy: false,
          repair_required: true,
          document_count: 5,
          reason: "count_mismatch",
        },
        files: {
          wtAhash: {
            healthy: false,
            repair_required: true,
            document_count: 0,
            reason: "manifest_missing",
          },
        },
      },
      worktrees: {
        wtAhash: { branch: "develop", path: "/abs/wtA" },
      },
    });

    await page.goto(APP_URL);
    const { root, panel } = await openIndexSearchPanel(page);

    const summary = panel.locator("[data-role='index-search-health-summary']");
    await expect(summary).toBeVisible({ timeout: 10_000 });
    await expect(summary).toContainText("Ready 1/9");
    await expect(summary).toContainText("8 need attention");
    // Issue #7729 AC-3 (SPEC #7007 item 15): the search offers the nine scopes
    // the health summary counts, files and docs outside the default selection.
    const chips = panel.locator(".index-scope-button");
    await expect(chips).toHaveText(["Issues", "SPECs", "Board", "Discussions", "Work", "Reports", "Memory", "Files", "Docs"]);
    await expect(panel.locator('.index-scope-button[aria-pressed="true"]')).toHaveCount(7);
    await expect(panel.locator('.index-scope-button[data-scope="files"]')).toHaveAttribute("aria-pressed", "false");
    await expect(panel.locator('.index-scope-button[data-scope="files-docs"]')).toHaveAttribute("aria-pressed", "false");
    await expect(summary).toContainText("board (status unavailable)");
    await expect(summary).toContainText("specs");
    await expect(summary).toContainText("files · develop");
    await expect(panel.locator(".settings-index-rebuild")).toHaveCount(0);

    await root.locator(".index-search-input").fill("workspace lifecycle");
    await expect(root.locator(".index-run-button")).toBeEnabled();
    await expect(panel.locator(".index-scope-button[data-scope='specs']")).toBeEnabled();

    await summary.locator("[data-action='open-index-health']").click();
    await expect(root.locator("[data-index-panel='health']")).toBeVisible();

    const refreshes = await readRefreshIndexStatusSends(page);
    expect(refreshes.at(-1)).toMatchObject({
      kind: "refresh_index_status",
      project_root: "/fixture",
    });
  });

  test("Index window Search refreshes missing health before showing unavailable status", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "ready",
      scopes: {
        issues: {
          healthy: true,
          repair_required: false,
          document_count: 12,
          reason: "ready",
        },
      },
      worktrees: {},
    }, { emitInitialStatus: false, deferRefreshStatus: true });

    await page.goto(APP_URL);
    const { panel } = await openIndexSearchPanel(page);

    const summary = panel.locator("[data-role='index-search-health-summary']");
    await expect(summary).toBeVisible({ timeout: 10_000 });
    await expect(summary).toContainText("Refreshing status");

    await expect.poll(async () => {
      const refreshes = await readRefreshIndexStatusSends(page);
      return refreshes.length;
    }).toBeGreaterThan(0);

    const refreshes = await readRefreshIndexStatusSends(page);
    expect(refreshes.at(-1)).toMatchObject({
      kind: "refresh_index_status",
      project_root: "/fixture",
    });
    await page.evaluate(() => {
      window.__gwtFixtureWebSocket.flushRefreshStatus();
    });
    await expect(summary).toContainText("Ready 1/9", { timeout: 10_000 });
  });

  test("Index window Health scope-row Rebuild all dispatches without worktree_hash", async ({ page }, info) => {
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(error.message));
    const theme = info.project.name.endsWith("light") ? "light" : "dark";
    await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "repair_required",
      scopes: {
        issues: {
          healthy: false,
          repair_required: true,
          document_count: 0,
          reason: "manifest_missing",
        },
      },
    });

    await page.goto(APP_URL);
    const { table } = await openIndexHealthPanel(page);
    const issuesRow = table.locator("tr[data-scope='issues']").first();
    await expect(issuesRow).toBeVisible({ timeout: 10_000 });

    // The scope-row Rebuild button lives in the row header (`th`),
    // distinct from the per-cell Rebuild button inside `td`.
    const rebuildAll = issuesRow.locator(".settings-index-rebuild-all[data-scope='issues']");
    await rebuildAll.focus();
    await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), {
      kind: "project_index_status", project_root: "/fixture",
      status: { state: "ready", scopes: { issues: { healthy: true, document_count: 23 } }, worktrees: {} },
    });
    await expect(issuesRow).toContainText("23 docs");
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect(rebuildAll).toBeFocused();
    await page.screenshot({ path: info.outputPath("index-rebuild-focus.png") });
    await rebuildAll.click();

    const lastRebuild = await page.evaluate(() => {
      const sends = (window.__gwtFixtureWebSocket && window.__gwtFixtureWebSocket.recordedSends) || [];
      return sends
        .map((raw) => {
          try {
            return JSON.parse(raw);
          } catch (e) {
            return null;
          }
        })
        .filter((m) => m && m.kind === "rebuild_index_cell")
        .pop();
    });

    expect(lastRebuild).toMatchObject({
      kind: "rebuild_index_cell",
      project_root: "/fixture",
      scope: "issues",
    });
    // Repo-shared scopes (`issues`, `specs`) must NOT carry a worktree_hash
    // since they are not per-worktree.
    expect(lastRebuild).not.toHaveProperty("worktree_hash");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("Index window Health renders the memory scope row and dispatches rebuild_index_cell (SPEC-2805)", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "repair_required",
      scopes: {
        memory: {
          healthy: false,
          repair_required: true,
          document_count: 0,
          reason: "manifest_missing",
        },
      },
    });

    await page.goto(APP_URL);
    const { table } = await openIndexHealthPanel(page);
    const memoryRow = table.locator("tr[data-scope='memory']").first();
    await expect(memoryRow).toBeVisible({ timeout: 10_000 });
    await expect(memoryRow.locator(".settings-index-cell.unhealthy")).toContainText(
      "manifest_missing",
    );

    const rebuildAll = memoryRow.locator(".settings-index-rebuild-all[data-scope='memory']");
    await rebuildAll.click();

    const lastRebuild = await page.evaluate(() => {
      const sends = (window.__gwtFixtureWebSocket && window.__gwtFixtureWebSocket.recordedSends) || [];
      return sends
        .map((raw) => {
          try {
            return JSON.parse(raw);
          } catch (e) {
            return null;
          }
        })
        .filter((m) => m && m.kind === "rebuild_index_cell")
        .pop();
    });

    expect(lastRebuild).toMatchObject({
      kind: "rebuild_index_cell",
      project_root: "/fixture",
      scope: "memory",
    });
    // Memory is repo-scoped just like issues/specs, so worktree_hash must
    // not be included in the dispatched IPC payload.
    expect(lastRebuild).not.toHaveProperty("worktree_hash");
  });

  test("Index window Health shows Work and Reports status and Search opens Board", async ({ page }, testInfo) => {
    const configuredUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;
    const errors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") errors.push(message.text());
    });
    page.on("pageerror", (error) => errors.push(String(error)));
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript((value) => localStorage.setItem("gwt:ui:theme", value), theme);
    if (!configuredUrl) await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "ready",
      scopes: {
        works: { healthy: true, repair_required: false, document_count: 7, reason: "ready" },
        reports: { healthy: true, repair_required: false, document_count: 3, reason: "ready" },
      },
    }, { includeBoard: true });

    const url = configuredUrl
      ? new URL(new URL(APP_URL).pathname, configuredUrl).toString()
      : APP_URL;
    await page.goto(url);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const { root, table } = await openIndexHealthPanel(page);
    const worksRow = table.locator("tr[data-scope='works']");
    await expect(worksRow.locator(".settings-index-cell.ready")).toContainText("7 docs");
    await worksRow.locator(".settings-index-rebuild-all[data-scope='works']").click();
    const lastRebuild = await page.evaluate(() =>
      window.__gwtFixtureWebSocket.recordedSends.map((raw) => JSON.parse(raw))
        .filter((message) => message.kind === "rebuild_index_cell").pop(),
    );
    expect(lastRebuild).toEqual({ kind: "rebuild_index_cell", project_root: "/fixture", scope: "works" });
    const reportsRow = table.locator("tr[data-scope='reports']");
    await expect(reportsRow.locator(".settings-index-cell.ready")).toContainText("3 docs");
    await reportsRow.locator(".settings-index-rebuild-all").click();
    const reportRebuild = await page.evaluate(() =>
      window.__gwtFixtureWebSocket.recordedSends.map((raw) => JSON.parse(raw))
        .filter((message) => message.kind === "rebuild_index_cell").pop(),
    );
    expect(reportRebuild).toEqual({ kind: "rebuild_index_cell", project_root: "/fixture", scope: "reports" });
    await root.locator("[data-index-tab='search']").click();
    await expect(root.locator("[data-role='index-search-health-summary']")).toContainText("Ready 2/9");
    await expect(root.locator(".index-scope-button[data-scope='reports']")).toHaveAttribute("aria-pressed", "true");
    await root.locator(".index-search-input").fill("release decision");
    const request = await page.waitForFunction(() =>
      window.__gwtFixtureWebSocket.recordedSends.map((raw) => JSON.parse(raw))
        .filter((message) => message.kind === "search_project_index").pop(),
    ).then((handle) => handle.jsonValue());
    expect(request.scopes).toContain("reports");
    await page.evaluate((payload) => window.__gwtFixtureWebSocket.emit(payload), {
      kind: "project_index_search_results", project_root: "/fixture", id: request.id,
      request_id: request.request_id, query: request.query, scope: "reports", suggestions: [],
      results: [{ scope: "reports", title: "Release decision", subtitle: "qa · 2026-10-15T08:00:00Z · Issue #5429",
        preview: "Q: Can we release?\n\nA: Required checks pass.", distance: 0.08,
        target: { kind: "report", report_id: "report-fixture", report_type: "qa", source_kind: "qa",
          created_at: "2026-10-15T08:00:00Z", question: "Can we release?", body: "Required checks pass.", issue_numbers: [5429] } }],
    });
    const result = root.locator(".index-result-row");
    await expect(result).toContainText("qa · 2026-10-15T08:00:00Z · Issue #5429");
    await expect(root.locator(".index-detail-preview")).toContainText("Can we release?");
    await expect(root.locator(".index-detail-preview")).toContainText("Required checks pass.");
    await root.locator("[data-action='open-index-result']").click();
    const board = page.locator(".workspace-window[data-id='board-fixture']");
    await expect(board).toBeVisible();
    await expect(page.getByRole("region", { name: "Main pane", exact: true })).toHaveAttribute("data-surface", "board");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("Index window Search shows animated loading feedback in the results pane", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "ready",
      scopes: {
        issues: { healthy: true, repair_required: false, document_count: 214 },
        specs: { healthy: true, repair_required: false, document_count: 774 },
        memory: { healthy: true, repair_required: false, document_count: 260 },
        board: { healthy: true, repair_required: false, document_count: 1471 },
      },
      worktrees: {},
    });

    await page.goto(APP_URL);
    const { root } = await openIndexSearchPanel(page);
    await root.locator(".index-search-input").fill("memory search loading");

    const loading = root.locator(".index-search-loading");
    await expect(loading).toBeVisible({ timeout: 5_000 });
    await expect(loading).toHaveAttribute("role", "status");
    await expect(loading).toContainText("Searching semantic index");
    await expect(root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "true");

    const animatedDot = loading.locator(".index-search-loading-dot").first();
    await expect(animatedDot).toBeVisible();
    await expect(animatedDot).toHaveCSS("animation-name", /index-search-loading/);
  });

  test("Index window Search all-terms mode separates strict results and suggestions", async ({
    page,
  }, testInfo) => {
    const configuredUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(String(error)));
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
    // Responses remain deterministic; a configured URL serves the actual
    // checkout binary's embedded HTML/modules rather than filesystem routes.
    if (!configuredUrl) await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "ready",
      scopes: {
        specs: { healthy: true, repair_required: false, document_count: 774 },
        discussions: { healthy: true, repair_required: false, document_count: 91 },
      },
      worktrees: {},
    });

    await page.goto(configuredUrl ? new URL(new URL(APP_URL).pathname, configuredUrl).toString() : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const { root } = await openIndexSearchPanel(page);
    await expect(root.locator(".index-search-input")).toHaveAttribute(
      "placeholder",
      "Search by meaning, e.g. work lifecycle",
    );
    await root.locator("[data-match-mode='all_terms']").click();
    await expect(root.locator(".index-search-input")).toHaveAttribute(
      "placeholder",
      "All terms required, e.g. Work discussion",
    );
    await root.locator(".index-scope-button[data-scope='board']").click();
    await expect(root.locator(".index-scope-button[data-scope='board']")).toHaveAttribute("aria-pressed", "false");
    await root.locator(".index-search-input").fill("Workspace volatile");

    const request = await page.waitForFunction(() => {
      const sends = (window.__gwtFixtureWebSocket && window.__gwtFixtureWebSocket.recordedSends) || [];
      return sends
        .map((raw) => {
          try {
            return JSON.parse(raw);
          } catch (e) {
            return null;
          }
        })
        .filter((m) => m && m.kind === "search_project_index")
        .pop();
    });
    const requestPayload = await request.jsonValue();
    expect(requestPayload).toMatchObject({
      kind: "search_project_index",
      match_mode: "all_terms",
      query: "Workspace volatile",
    });
    expect(requestPayload.scopes).not.toContain("board");
    await expect(root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "true");

    await page.evaluate((payload) => {
      window.__gwtFixtureWebSocket.emit(payload);
    }, {
      kind: "project_index_search_results",
      project_root: "/fixture",
      id: requestPayload.id,
      request_id: requestPayload.request_id,
      query: requestPayload.query,
      scope: "all",
      results: [
        {
          scope: "specs",
          title: "Workspace volatility decision",
          subtitle: "SPEC #1939",
          preview: "Workspace is current state; Work is durable.",
          distance: 0.08,
          match_mode: "all_terms",
          matched_terms: ["Workspace", "volatile"],
          missing_terms: [],
        },
      ],
      suggestions: [
        {
          scope: "discussions",
          title: "Workspace naming discussion",
          subtitle: "discussion",
          preview: "Workspace was confusing and Work may be a better durable unit.",
          distance: 0.18,
          match_mode: "all_terms",
          matched_terms: ["Workspace"],
          missing_terms: ["volatile"],
        },
      ],
    });

    await expect(root.locator(".index-search-status")).toContainText(
      "1 strict results · 1 semantic suggestions",
    );
    await expect(root.locator(".index-result-group-label").first()).toContainText("Strict results");
    await expect(root.locator(".index-result-row").first()).toContainText(
      "Workspace volatility decision",
    );
    await expect(root.locator(".index-result-row.is-suggestion")).toContainText(
      "Workspace naming discussion",
    );
    await expect(root.locator(".index-result-row.is-suggestion")).toContainText(
      "Matched: Workspace",
    );
    await root.locator(".index-result-row.is-suggestion").click();
    await expect(root.locator(".index-detail-meta", { hasText: "Missing: volatile" })).toBeVisible();
    await expect(root.locator(".index-detail-title")).toHaveText("Workspace naming discussion");
    await expect(root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "false");
    await root.locator(".index-result-row.is-suggestion").press("ArrowUp");
    await expect(root.locator(".index-detail-title")).toHaveText("Workspace volatility decision");

    await root.locator(".index-search-input").fill("Workspace recovery");
    const failedRequest = await page.waitForFunction(() =>
      window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
        .findLast(message => message.kind === "search_project_index" && message.query === "Workspace recovery"),
    ).then(handle => handle.jsonValue());
    await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), {
      kind: "project_index_search_error", id: failedRequest.id,
      request_id: failedRequest.request_id, query: failedRequest.query, message: "Index search fixture unavailable",
    });
    await expect(root.locator(".index-search-status")).toHaveText("Index search fixture unavailable");
    await expect(root.locator(".index-result-list")).toHaveText("Index search fixture unavailable");
    await expect(root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "false");
    await expect(root.locator(".index-run-button")).toBeEnabled();

    await root.locator(".index-search-input").fill("Workspace restored");
    const recoveredRequest = await page.waitForFunction(() =>
      window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
        .findLast(message => message.kind === "search_project_index" && message.query === "Workspace restored"),
    ).then(handle => handle.jsonValue());
    await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), {
      kind: "project_index_search_results", id: recoveredRequest.id,
      request_id: recoveredRequest.request_id, query: recoveredRequest.query, suggestions: [],
      results: [{ scope: "specs", title: "Workspace restored result", preview: "Fresh committed response", distance: 0.1 }],
    });
    await expect(root.locator(".index-search-status")).toContainText("1 strict results · 0 semantic suggestions");
    await expect(root.locator(".index-result-row")).toHaveCount(1);
    await expect(root.locator(".index-detail-title")).toHaveText("Workspace restored result");
    await expect(root.locator(".index-detail-preview")).toHaveText("Fresh committed response");
    await expect(root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "false");
    await page.screenshot({ path: testInfo.outputPath("index-search-shared-state.png") });

    const workspace = await page.evaluate(() => window.__gwtFixtureWebSocket.workspaceSnapshot());
    const closed = structuredClone(workspace);
    closed.workspace.tabs[0].workspace.windows = [];
    await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), closed);
    await expect(root).toHaveCount(0);
    await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), workspace);
    await expect(root).toHaveCount(1);
    // Restored windows stay parked until the normal entrypoint selects them.
    await openIndexSearchPanel(page);
    await expect(root.locator(".index-search-input")).toHaveValue("");
    await expect(root.locator(".index-result-row")).toHaveCount(0);
    await expect(root.locator(".index-result-detail")).toHaveText("Select a result");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("Index window Health per-cell Rebuild dispatches rebuild_index_cell IPC (T-IDX-102/T-IDX-110)", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIndexStatusBackend(page, {
      state: "error",
      scopes: {
        files: {
          wtAhash: {
            healthy: false,
            repair_required: true,
            document_count: 0,
            reason: "rebuild_failed",
          },
        },
      },
      worktrees: {
        wtAhash: { branch: "develop", path: "/abs/wtA" },
      },
    });

    await page.goto(APP_URL);
    const { table } = await openIndexHealthPanel(page);

    // Wait for Index Health to render the row, then click the per-cell
    // Rebuild button.
    const filesCell = table
      .locator("tr[data-scope='files'] .settings-index-cell[data-worktree-hash='wtAhash']")
      .first();
    await expect(filesCell).toBeVisible({ timeout: 10_000 });

    await filesCell.locator(".settings-index-rebuild").click();

    // The fixture WebSocket has captured every send() call; the click
    // must enqueue a `rebuild_index_cell` payload with the right scope +
    // worktree hash.
    const lastRebuild = await page.evaluate(() => {
      const sends = (window.__gwtFixtureWebSocket && window.__gwtFixtureWebSocket.recordedSends) || [];
      return sends
        .map((raw) => {
          try {
            return JSON.parse(raw);
          } catch (e) {
            return null;
          }
        })
        .filter((m) => m && m.kind === "rebuild_index_cell")
        .pop();
    });

    expect(lastRebuild).toMatchObject({
      kind: "rebuild_index_cell",
      project_root: "/fixture",
      scope: "files",
      worktree_hash: "wtAhash",
    });
  });

  // SPEC #6476 T-005ix (AC-1): on a phone the Index tabs were 30px, the search
  // controls 24-32px, and the two result columns needed 580px.
  test.describe("Index touch targets", () => {
    test.use({ hasTouch: true });
    test("Index controls are 44px tap targets and the results stack on a phone", async ({ page }, info) => {
      const errors: string[] = [];
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      page.on("pageerror", error => errors.push(String(error)));
      await installEmbeddedRoutes(page);
      await installIndexStatusBackend(page, {
        state: "repair_required",
        scopes: {
          issues: { healthy: true, repair_required: false, document_count: 27 },
          specs: { healthy: false, repair_required: true, document_count: 5, reason: "count_mismatch" },
          files: { wtAhash: { healthy: false, repair_required: true, document_count: 0, reason: "manifest_missing" } },
        },
        worktrees: { wtAhash: { branch: "develop", path: "/abs/wtA" } },
      });
      await page.goto(APP_URL);
      const { root } = await openIndexSearchPanel(page);
      await root.locator(".index-scope-button[data-scope='files']").click();
      await root.locator(".index-search-input").fill("phone layout");
      const request = await page.waitForFunction(() =>
        window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
          .findLast(message => message.kind === "search_project_index" && message.query === "phone layout"),
      ).then(handle => handle.jsonValue());
      await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), {
        kind: "project_index_search_results", id: request.id, request_id: request.request_id,
        query: request.query, suggestions: [],
        results: [
          { scope: "issues", title: "Phone layout issue", subtitle: "Issue #6476", preview: "Stack the panes.", distance: 0.1 },
          { scope: "specs", title: "Touch target spec", subtitle: "SPEC #6476", preview: "44px controls.", distance: 0.2 },
          // Enough rows to overflow the stacked list pane.
          ...Array.from({ length: 13 }, (_, index) =>
            ({ scope: "issues", title: `Filler result ${index + 1}`, preview: "Filler.", distance: 0.3 + index / 100 })),
        ],
      });
      await expect(root.locator(".index-result-row")).toHaveCount(15);
      const measure = (selector: string) => page.locator(selector).evaluateAll(nodes => nodes.map(node => {
        const box = node.getBoundingClientRect();
        return { name: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 24) || node.className,
          left: box.left, right: box.right, width: box.width, height: box.height, minHeight: getComputedStyle(node).minHeight };
      }));
      const tabs = ".index-search-root .index-window-tabs .settings-tab:visible";
      const search = `${tabs}, .index-search-root [data-index-panel='search'] :is(input, select, button):visible`;
      const health = `${tabs}, .index-search-root [data-index-panel='health'] button:visible`;
      const desktop = (await measure(search)).map(control => control.minHeight);
      expect(desktop).not.toContain("44px");
      await page.setViewportSize({ width: 601, height: 900 });
      await expect.poll(async () => (await measure(search)).map(control => control.minHeight),
        { message: "601px keeps the desktop control sizes" }).toEqual(desktop);
      expect(await root.locator(".index-search-layout").evaluate(node => getComputedStyle(node).gridTemplateColumns.split(" ").length),
        "601px keeps the result list and detail side by side").toBe(2);
      // Opening a panel re-renders it (Health refreshes its table), so a node
      // measured mid-render can be detached; retry until the DOM settles.
      const assertTargets = (selector: string, width: number, required: string[]) =>
        expect(() => assertTargetsOnce(selector, width, required)).toPass({ timeout: 5_000 });
      const assertTargetsOnce = async (selector: string, width: number, required: string[]) => {
        const viewport = await page.evaluate(() => document.documentElement.clientWidth);
        const measured = await measure(selector);
        expect(measured.map(control => control.name)).toEqual(expect.arrayContaining(required));
        for (const control of measured) {
          expect(control.height, `${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
          expect(control.width, `${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
          expect(control.left, `${control.name} is on screen at ${width}px`).toBeGreaterThanOrEqual(0);
          expect(control.right, `${control.name} is on screen at ${width}px`).toBeLessThanOrEqual(viewport);
        }
        expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth),
          "the page itself must not scroll sideways").toBeLessThanOrEqual(0);
        expect(await root.evaluate(node => node.scrollWidth - node.clientWidth),
          "the Index surface must not scroll sideways").toBeLessThanOrEqual(0);
      };
      for (const [width, height] of [[320, 568], [390, 844]]) {
        await page.setViewportSize({ width, height });
        await root.locator("[data-index-tab='search']").tap();
        await assertTargets(search, width, ["Search", "Health", "Search indexed content", "Semantic", "All terms",
          "Files", "Files and Docs worktree", "Open"]);
        const list = (await root.locator(".index-result-list").boundingBox())!;
        const detail = (await root.locator(".index-result-detail").boundingBox())!;
        expect(list.width, `the result list uses the window width at ${width}px`).toBeGreaterThanOrEqual(width / 2);
        expect(detail.width, `the detail uses the window width at ${width}px`).toBeGreaterThanOrEqual(width / 2);
        expect(detail.y, `the detail sits below the results at ${width}px`).toBeGreaterThanOrEqual(list.y + list.height - 1);
        for (const pane of [list, detail]) expect(pane.height, `neither pane collapses at ${width}x${height}`).toBeGreaterThanOrEqual(120);
        expect(await root.locator(".index-result-list").evaluate(node => node.scrollHeight > node.clientHeight),
          `the result list scrolls inside its pane at ${width}px`).toBe(true);
        await root.locator(".index-result-row", { hasText: "Touch target spec" }).tap();
        await expect(root.locator(".index-detail-title")).toHaveText("Touch target spec");
        await page.screenshot({ path: info.outputPath(`index-search-${width}.png`) });
        await root.locator("[data-index-tab='health']").tap();
        await expect(root.locator("[data-role='index-settings-table']")).toBeVisible();
        await assertTargets(health, width, ["Refresh index status"]);
        await page.screenshot({ path: info.outputPath(`index-health-${width}.png`) });
      }
      expect(errors, "zero console/page errors").toEqual([]);
    });
  });

});

async function openIndexHealthPanel(page, createWindow = true, live = false) {
  await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });

  // SPEC-1939 Phase 15: settings target=index is now the compatibility
  // entrypoint for the dedicated Index window, not a Settings tab.
  if (createWindow) await page.evaluate(() => {
    document.dispatchEvent(
      new CustomEvent("settings:open", { detail: { target: "index" }, bubbles: true }),
    );
  });

  const root = page.locator(live
    ? ".workspace-window.surface-index.focused .index-search-root"
    : ".index-search-root").first();
  await expect(root).toBeVisible({ timeout: 10_000 });
  await root.locator("[data-index-tab='health']").click();

  const panel = root.locator("[data-index-panel='health']");
  await expect(panel).toBeVisible({ timeout: 10_000 });
  const table = panel.locator("[data-role='index-settings-table']");
  return { root, panel, table };
}

async function openIndexSearchPanel(page) {
  await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });

  await page.evaluate(() => {
    document.dispatchEvent(
      new CustomEvent("settings:open", { detail: { target: "index" }, bubbles: true }),
    );
  });

  const root = page.locator(".index-search-root").first();
  await expect(root).toBeVisible({ timeout: 10_000 });
  await root.locator("[data-index-tab='search']").click();

  const panel = root.locator("[data-index-panel='search']");
  await expect(panel).toBeVisible({ timeout: 10_000 });
  return { root, panel };
}

async function readRefreshIndexStatusSends(page) {
  return page.evaluate(() => {
    const sends =
      (window.__gwtFixtureWebSocket && window.__gwtFixtureWebSocket.recordedSends) || [];
    return sends
      .map((raw) => {
        try {
          return JSON.parse(raw);
        } catch (e) {
          return null;
        }
      })
      .filter((message) => message && message.kind === "refresh_index_status");
  });
}

async function installIndexStatusBackend(page, indexStatus, options = {}) {
  await page.addInitScript(({ indexStatusPayload, optionsPayload }) => {
    const projectRoot = "/fixture";
    const baseTabState = {
      id: "tab-1",
      title: "Fixture Project",
      project_root: projectRoot,
      kind: "git",
      workspace: {
        viewport: { x: 0, y: 0, zoom: 1 },
        windows: optionsPayload.includeBoard ? [{
          id: "board-fixture", title: "Board", preset: "board",
          status: "running", persist: true, z_index: 1,
          geometry: { x: 20, y: 20, width: 760, height: 620 },
        }, {
          id: "index-fixture", title: "Index", preset: "index", status: "running", persist: true, z_index: 2,
          geometry: { x: 96, y: 76, width: 720, height: 540 },
        }] : [],
      },
    };
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [JSON.parse(JSON.stringify(baseTabState))],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };
    const projectIndexStatus = {
      kind: "project_index_status",
      project_root: projectRoot,
      status: {
        state: indexStatusPayload.state,
        // Empty detail by default so the formatted title strings from
        // index-status-controller.js (`Auto-rebuild not started`,
        // `Auto-rebuild failed`, etc.) drive the title attribute. Tests
        // that need a specific detail can pass one explicitly.
        detail: indexStatusPayload.detail || "",
        progress: indexStatusPayload.progress || null,
        scopes: indexStatusPayload.scopes || {},
        worktrees: indexStatusPayload.worktrees || {},
      },
    };

    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      constructor(url) {
        super();
        this.url = url;
        this.readyState = FixtureWebSocket.CONNECTING;
        // SPEC-1939 T-IDX-102 — record every payload the frontend sends so
        // tests can assert on `rebuild_index_cell` and similar dispatches.
        this.recordedSends = [];
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }

      send(raw) {
        this.recordedSends.push(raw);
        let message;
        try {
          message = JSON.parse(raw);
        } catch (e) {
          return;
        }
        if (message.kind === "frontend_ready") {
          this.emit(workspaceState);
          if (optionsPayload.emitInitialStatus !== false) {
            this.emit(projectIndexStatus);
          }
          return;
        }
        if (message.kind === "refresh_index_status") {
          if (optionsPayload.deferRefreshStatus) {
            this.pendingRefreshStatus = projectIndexStatus;
          } else {
            this.emit(projectIndexStatus);
          }
          return;
        }
        // SPEC-1939 T-IDX-106/Phase 15: simulate the backend create_window
        // behaviour for `preset === "index"` so settings:open target=index →
        // focusOrSpawnPreset("index") can drive a real Index window mount
        // end-to-end. The fixture appends an Index window to the
        // current tab's workspace and re-emits workspace_state.
        if (message.kind === "create_window" && message.preset === "index") {
          const tab = workspaceState.workspace.tabs[0];
          tab.workspace.windows = (tab.workspace.windows || []).concat([
            {
              id: `index-${Date.now()}`,
              title: "Index",
              preset: "index",
              geometry: { x: 96, y: 76, width: 720, height: 540 },
              z_index: tab.workspace.windows.length + 1,
              status: "running",
              minimized: false,
              maximized: false,
              pre_maximize_geometry: null,
              persist: true,
              purpose_title: null,
              dynamic_title: null,
              dynamic_title_detail: null,
              agent_id: null,
              agent_color: null,
              tab_group_id: null,
              tab_group_active: false,
            },
          ]);
          this.emit(workspaceState);
        }
      }

      close() {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload) {
        setTimeout(() => {
          this.dispatchEvent(
            new MessageEvent("message", { data: JSON.stringify(payload) }),
          );
        }, 0);
      }

      flushRefreshStatus() {
        if (!this.pendingRefreshStatus) return;
        const payload = this.pendingRefreshStatus;
        this.pendingRefreshStatus = null;
        this.emit(payload);
      }

      setIndexStatus(status) {
        projectIndexStatus.status = status;
        this.emit(projectIndexStatus);
      }

      workspaceSnapshot() {
        return JSON.parse(JSON.stringify(workspaceState));
      }
    }

    Object.defineProperty(window, "WebSocket", {
      configurable: true,
      value: FixtureWebSocket,
    });

    // Expose the most recently constructed FixtureWebSocket on window so
    // transition tests can drive additional `project_index_status` events
    // without needing a second WebSocket. The wrapper guards against a
    // race where the test calls `.emit` before app.js has constructed the
    // WebSocket — in that case `__gwtFixtureWebSocket` is undefined and
    // the test fails fast.
    const originalConstructor = FixtureWebSocket;
    const FixtureWebSocketWithTracking = function (url) {
      const instance = new originalConstructor(url);
      window.__gwtFixtureWebSocket = instance;
      return instance;
    };
    FixtureWebSocketWithTracking.CONNECTING = 0;
    FixtureWebSocketWithTracking.OPEN = 1;
    FixtureWebSocketWithTracking.CLOSING = 2;
    FixtureWebSocketWithTracking.CLOSED = 3;
    Object.defineProperty(window, "WebSocket", {
      configurable: true,
      value: FixtureWebSocketWithTracking,
    });
  }, { indexStatusPayload: indexStatus, optionsPayload: options });
}

test("ordinary reconnect recovers an interrupted Index search", async ({ page }, info) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires browser-check isolated backend");
  const release = await acquireLiveGwtBackendLock(base!, info);
  const errors: string[] = [];
  const requests: any[] = [];
  let lostReply = false;
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  page.on("pageerror", error => errors.push(String(error)));
  await page.setViewportSize({ width: 1440, height: 900 });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
    const server = socket.connectToServer();
    socket.onMessage(message => {
      const request = typeof message === "string" ? JSON.parse(message) : null;
      if (request?.kind === "search_project_index") {
        requests.push(request);
        // Exercise real read/reply transport without provisioning the semantic runtime.
        server.send(JSON.stringify({ ...request, query: "" }));
      } else server.send(message);
    });
    server.onMessage(message => {
      const reply = typeof message === "string" ? JSON.parse(message) : null;
      if (reply?.kind === "project_index_search_results" && reply.request_id === requests[0]?.request_id) {
        lostReply = true;
      } else socket.send(message);
    });
  });
  try {
    await gotoLiveGwt(page, base!, { enableTestBridge: true });
    const { root } = await openIndexHealthPanel(page, true, true);
    await root.locator("[data-index-tab='search']").click();
    await root.evaluate(root => {
      const scopes = Array.from(root.querySelectorAll<HTMLButtonElement>(".index-scope-button"), button => button.dataset.scope);
      for (const scope of scopes) {
        // Each click rebuilds scope controls, so resolve the current button.
        const button = root.querySelector<HTMLButtonElement>(`[data-scope="${scope}"]`)!;
        if ((button.getAttribute("aria-pressed") === "true") !== (scope === "memory")) button.click();
      }
      root.querySelector<HTMLButtonElement>("[data-match-mode='all_terms']")!.click();
      const input = root.querySelector<HTMLInputElement>(".index-search-input")!;
      input.value = "pending reconnect search";
      input.dispatchEvent(new Event("input"));
      root.querySelector<HTMLFormElement>("form")!.requestSubmit();
      (window as any).__indexReconnectInput = input;
    });
    await expect.poll(() => lostReply).toBe(true);
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({ query: "pending reconnect search", scopes: ["memory"], match_mode: "all_terms" });
    await expect(root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "true");
    await page.evaluate(() => {
      const socket = (window as any).__gwtPlaywrightSockets.findLast((socket: WebSocket) =>
        socket.readyState === WebSocket.OPEN && new URL(socket.url).searchParams.has("repo_hash"));
      if (!socket) throw new Error("missing owning project socket");
      socket.close();
    });
    await expect.poll(() => requests.length).toBe(2);
    expect(requests[1].request_id).toBeGreaterThan(requests[0].request_id);
    expect({ ...requests[1], request_id: requests[0].request_id }).toEqual(requests[0]);
    await expect(root.locator(".index-search-layout")).toHaveAttribute("aria-busy", "false");
    await expect(root.locator(".index-search-status")).toHaveText("No indexed results");
    await expect(root.locator(".index-search-input")).toHaveValue("pending reconnect search");
    await expect(root.locator("[data-match-mode='all_terms']")).toHaveAttribute("aria-pressed", "true");
    await expect(root.locator(".index-scope-button[aria-pressed='true']")).toHaveText(["Memory"]);
    expect(await root.evaluate(root => root.querySelector(".index-search-input") === (window as any).__indexReconnectInput)).toBe(true);
    await expect(root.locator(".index-run-button")).toBeEnabled();
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await info.attach("Index ordinary reconnect", { body: await root.screenshot(), contentType: "image/png" });
    await info.attach("Index reconnect requests", { body: JSON.stringify(requests), contentType: "application/json" });
    expect(requests).toHaveLength(2);
    expect(errors).toEqual([]);
  } finally {
    await release();
  }
});
