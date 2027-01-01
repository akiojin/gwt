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
import { REPOSITORY } from "./_helpers/repository-backend";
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
    await showIndexSearch(reconnected.root);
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
    await expect(reconnected.root.locator(".index-result-list")).toHaveAttribute("aria-busy", "false");
    await expect(reconnected.root.locator(".index-search-status")).toHaveText("");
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
              busyBeforeSend: root.querySelector(".index-result-list")?.getAttribute("aria-busy") };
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
        input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
        const request = (window as any).__indexFrameRequest;
        const previousNode = list.firstChild;
        const expected = fallback ? "Controlled search unavailable" : "Frame result";
        const started = performance.now();
        const rendered = new Promise<void>((resolve, reject) => {
          deadline = setTimeout(() => reject(new Error("search response render exceeded one second")), 1000);
          observer = new MutationObserver(records => {
            if (records.some(record => record.target === list && record.addedNodes.length)) renders += 1;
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
          busyBeforeSend: request.busyBeforeSend,
          busyAfter: root.querySelector(".index-result-list")?.getAttribute("aria-busy"),
          focusPreserved: document.activeElement === focused, hoverPreserved: root.matches(":hover") };
      } finally {
        clearTimeout(deadline);
        observer?.disconnect();
        window.requestAnimationFrame = originalRaf;
      }
    }, fallback);
    for (const fallback of [false, true]) {
      const measured = await searchFrame(fallback);
      expect(measured).toMatchObject({ unchanged: true, renders: 1,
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
          input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
          const request = (window as any).__indexFrameRequest;
          window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
            kind: "project_index_search_results", id: request.id, request_id: request.request_id,
            results: [{ title: "Unseen Board", target: { kind: "board", entry_id: "unseen" } }], suggestions: [],
          } }));
          const shown = root.querySelector(".index-detail-title")?.textContent;
          (window as any).__captureIndexActivation = true;
          (window as any).__capturedIndexActivation = null;
          try {
            (root.querySelector(".index-result-row") as HTMLButtonElement).click();
            return { shown, attemptedCreate: (window as any).__capturedIndexActivation };
          } finally { (window as any).__captureIndexActivation = false; }
        });
        // The click opens the memory that is shown, not the Board post that came after it.
        expect(activation).toEqual({ shown: "Frame result",
          attemptedCreate: expect.objectContaining({ kind: "create_window", preset: "settings" }) });
        await expect(reconnected.root.locator(".index-detail-title")).toHaveText("Unseen Board");
      }
    }
    await reconnected.root.locator("[data-action='clear-search']").click();
    await reconnected.root.locator(".index-search-health-summary").hover();
    await reconnected.root.locator(".index-search-input").focus();
    controlledHealth = true;
    const burst = await reconnected.root.evaluate(async (root, projectRoot) => {
      const summary = root.querySelector(".index-search-health-summary")!;
      const before = summary.innerHTML;
      const focused = document.activeElement;
      let renders = 0;
      const observer = new MutationObserver(() => { renders += 1; });
      observer.observe(summary, { childList: true, subtree: true, characterData: true });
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
          issues: summary.querySelector("[data-scope='issues'] .index-panel-count")?.textContent,
          focusPreserved: document.activeElement === focused };
      } finally {
        observer.disconnect();
      }
    }, status.project_root);
    expect(burst.unchanged).toBe(true);
    expect(burst.renders).toBe(1);
    expect(burst.summary).toContain("2/9 ready");
    expect(burst.issues).toBe("50");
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
      const summary = reconnected.root.locator(".index-search-health-summary");
      await expect(summary.locator("[data-scope='issues'] .index-panel-count")).toHaveText("51", { timeout: 1000 });
      expect(Date.now() - fallbackStarted).toBeLessThan(1000);
      await expect(summary).toContainText("1/9 ready");
      await expect(reconnected.root.locator(".index-search-input")).toBeFocused();
    } finally {
      await page.evaluate(() => { window.requestAnimationFrame = (window as any).__indexRestoreRaf; });
    }
    await showIndexHealth(reconnected.root);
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

    // The same committed status feeds the Search summary and the table.
    await showIndexSearch(root);
    await page.evaluate(() => window.__gwtFixtureWebSocket.setIndexStatus({
      state: "ready", scopes: {
        issues: { healthy: true, repair_required: false, document_count: 27 },
        specs: { healthy: true, repair_required: false, document_count: 6 },
      }, worktrees: {},
    }));
    await expect(root.locator(".index-search-health-summary")).toContainText("2/9 ready");
    await showIndexHealth(root);
    await expect(table.locator("tr[data-scope='specs'] .settings-index-cell.ready")).toHaveCount(1);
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
    await expect(summary).toContainText("1/9 ready");
    await expect(summary.locator(".index-panel-row[data-scope]")).toHaveCount(9);
    await expect(summary.locator("[data-scope='issues'] .index-panel-count")).toHaveText("12");
    // Issue #7729 AC-3 (SPEC #7007 item 15): the search offers the nine scopes
    // the health summary counts, files and docs outside the default selection.
    const chips = panel.locator(".index-scope-button");
    await expect(chips).toHaveText(["Issues", /^Specs/, "Messages", "Discussions", "Work", "Reports", "Memory", /^Files/, "Docs"]);
    await expect(chips.locator("input:checked")).toHaveCount(7);
    await expect(panel.locator('.index-scope-button[data-scope="files"] input')).not.toBeChecked();
    await expect(panel.locator('.index-scope-button[data-scope="files-docs"] input')).not.toBeChecked();
    // A scope that was read without an index says so where it is chosen, and
    // offers the one thing to do about it.
    await expect(panel.locator('.index-scope-button[data-scope="specs"]')).toContainText("not ready");
    await expect(panel.locator("[data-role='index-not-ready']")).toContainText("Specs can't be searched until its index is built.");
    await summary.locator("[data-action='build-index'][data-scope='specs']").click();
    await expect(summary.locator(".index-panel-row[data-scope='specs']")).toContainText("Building");
    const rebuild = await page.evaluate(() => window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
      .findLast(message => message.kind === "rebuild_index_cell"));
    expect(rebuild).toEqual({ kind: "rebuild_index_cell", project_root: "/fixture", scope: "specs" });
    // The events of a rebuild carry no table: the counts read before stay, and
    // a failure names its reason next to the scope.
    await page.evaluate(() => window.__gwtFixtureWebSocket.setIndexStatus({ state: "error",
      detail: "Python 3.10 or newer was not found", rebuild: { scope: "specs", state: "failed" } }));
    await expect(summary.locator("[data-scope='specs'] .index-panel-failure")).toHaveText("Python 3.10 or newer was not found");
    await expect(summary).toContainText("1/9 ready");

    await root.locator(".index-search-input").fill("workspace lifecycle");
    await expect(panel.locator(".index-scope-button[data-scope='specs'] input")).toBeEnabled();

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
    await expect(summary).toContainText("Checking");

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
    await expect(summary).toContainText("1/9 ready", { timeout: 10_000 });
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

  test("Index window Health shows Work and Reports status and Search opens the message in Logs", async ({ page }, testInfo) => {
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
    }, { includeLogs: true });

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
    await showIndexSearch(root);
    await expect(root.locator("[data-role='index-search-health-summary']")).toContainText("2/9 ready");
    await expect(root.locator(".index-scope-button[data-scope='reports'] input")).toBeChecked();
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
        target: { kind: "report", report_id: "report-fixture", board_entry_id: "entry-fixture", report_type: "qa", source_kind: "qa",
          created_at: "2026-10-15T08:00:00Z", question: "Can we release?", body: "Required checks pass.", issue_numbers: [5429] } }],
    });
    const result = root.locator(".index-result-row");
    await expect(result).toContainText("qa · 2026-10-15T08:00:00Z · Issue #5429");
    await expect(root.locator(".index-detail-preview")).toContainText("Can we release?");
    await expect(root.locator(".index-detail-preview")).toContainText("Required checks pass.");
    await root.locator("[data-action='open-index-result']").click();
    const logs = page.locator(".workspace-window[data-id='logs-fixture']");
    await expect(logs).toBeVisible();
    await expect(page.getByRole("region", { name: "Main pane", exact: true })).toHaveAttribute("data-surface", "settings");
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
    await expect(root.locator(".index-search-status")).toHaveAttribute("role", "status");
    await expect(root.locator(".index-search-status")).toHaveText("Searching…");
    await expect(root.locator(".index-result-list")).toHaveAttribute("aria-busy", "true");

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
    const order = root.locator("[data-role='index-match-mode']");
    await expect(order).toHaveValue("all_terms");
    await order.selectOption("semantic");
    await order.selectOption("all_terms");
    await root.locator(".index-scope-button[data-scope='board']").click();
    await expect(root.locator(".index-scope-button[data-scope='board'] input")).not.toBeChecked();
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
    await expect(root.locator(".index-result-list")).toHaveAttribute("aria-busy", "true");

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

    await expect(root.locator(".index-search-status")).toHaveText("1 result");
    await expect(root.locator(".index-result-group-label")).toHaveText("Similar");
    const rows = root.locator(".index-result-row");
    await expect(rows.nth(0)).toContainText("Workspace volatility decision");
    await expect(rows.nth(0).locator("mark").first()).toHaveText("Workspace");
    await expect(rows.nth(1)).toContainText("Workspace naming discussion");
    await expect(rows.nth(1)).toContainText("Has: Workspace · Without: volatile");
    await rows.nth(1).click();
    await expect(root.locator(".index-detail-title")).toHaveText("Workspace naming discussion");
    await expect(root.locator(".index-result-detail .index-result-evidence")).toContainText("Without: volatile");
    await expect(root.locator(".index-result-list")).toHaveAttribute("aria-busy", "false");
    await rows.nth(1).press("ArrowUp");
    await expect(root.locator(".index-detail-title")).toHaveText("Workspace volatility decision");
    await expect(rows.nth(0)).toBeFocused();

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
    await expect(root.locator(".index-result-list")).toHaveAttribute("aria-busy", "false");
    await expect(root.locator("[data-action='retry-search']")).toBeEnabled();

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
    await expect(root.locator(".index-search-status")).toHaveText("1 result");
    await expect(root.locator(".index-result-row")).toHaveCount(1);
    await expect(root.locator(".index-detail-title")).toHaveText("Workspace restored result");
    await expect(root.locator(".index-detail-preview")).toHaveText("Fresh committed response");
    await expect(root.locator(".index-result-list")).toHaveAttribute("aria-busy", "false");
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
    await expect(root.locator(".index-result-detail")).toHaveCount(0);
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

  // specs/gui/search-window.md FR-012 / AC-012 and SPEC #6476 T-005ix (AC-1):
  // one column with 44px tap targets below 720px, and nothing scrolls sideways.
  test.describe("Search window widths", () => {
    test.use({ hasTouch: true });
    test("the search, its results and the index status fit every width", async ({ page }, info) => {
      const errors: string[] = [];
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      page.on("pageerror", error => errors.push(String(error)));
      const theme = info.project.name.includes("light") ? "light" : "dark";
      await page.addInitScript(value => {
        localStorage.setItem("gwt:ui:theme", value);
        localStorage.setItem("gwt:recent-searches:/fixture", JSON.stringify(["terminal limit", "settings file"]));
      }, theme);
      await installEmbeddedRoutes(page);
      const ready = (document_count: number) => ({ healthy: true, repair_required: false, document_count });
      await installIndexStatusBackend(page, {
        state: "repair_required",
        scopes: {
          issues: ready(214), specs: ready(168), board: ready(1471), discussions: ready(91), works: ready(320), reports: ready(58),
          memory: { healthy: false, repair_required: true, document_count: 0, reason: "manifest_missing" },
          files: { wtAhash: ready(2400) }, "files-docs": { wtAhash: ready(310) },
        },
        worktrees: { wtAhash: { branch: "develop", path: "/fixture" } },
      });
      await page.goto(APP_URL);
      const { root } = await openIndexSearchPanel(page);
      const fits = async (width: number) => {
        expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth),
          `the page does not scroll sideways at ${width}px`).toBeLessThanOrEqual(0);
        expect(await root.evaluate(node => node.scrollWidth - node.clientWidth),
          `the search does not scroll sideways at ${width}px`).toBeLessThanOrEqual(0);
      };
      const targets = async (width: number) => {
        const small = await root.locator(":is(button, select, input[type='text'], label.index-scope-button):visible").evaluateAll(nodes => nodes
          .filter(node => node.getBoundingClientRect().height < 44)
          .map(node => node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 24)));
        expect(small, `controls under 44px at ${width}px`).toEqual([]);
      };
      const shot = async (name: string) => {
        const path = info.outputPath(`${name}.png`);
        await page.screenshot({ path });
        await info.attach(name, { path, contentType: "image/png" });
      };
      for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
        await page.setViewportSize({ width, height });
        const phone = width < 720;
        await expect(root.locator(".index-search-recent")).toContainText("terminal limit");
        await expect(root.locator(".index-search-health-summary")).toContainText("8/9 ready");
        await fits(width);
        if (phone) {
          await targets(width);
          await expect(page.locator('.app-tabs [aria-current="page"]')).toHaveAttribute("data-destination", "tab-projects");
        }
        await shot(`search-empty-${width}`);
        // A person who has not searched yet gets examples to press.
        if (width === 1440 || width === 390) {
          await page.evaluate(() => localStorage.removeItem("gwt:recent-searches:/fixture"));
          await root.locator('[data-action="select-all-scopes"]').click();
          await root.locator('[data-action="first-scopes"]').click();
          await expect(root.locator('[data-action="search-example"]').first()).toBeVisible();
          if (phone) await targets(width);
          await shot(`search-examples-${width}`);
          await page.evaluate(() => localStorage.setItem("gwt:recent-searches:/fixture", JSON.stringify(["terminal limit", "settings file"])));
        }

        const query = `terminal ${width}`;
        await root.locator(".index-search-input").fill(query);
        const request = await page.waitForFunction(query => window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
          .findLast(message => message.kind === "search_project_index" && message.query === query), query).then(handle => handle.jsonValue());
        await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), {
          kind: "project_index_search_results", id: request.id, request_id: request.request_id, query, unavailable_scopes: ["memory"],
          results: [
            { scope: "issues", title: "Terminals stop opening after a long day with a title that is long enough to wrap", subtitle: "Issue #101",
              preview: "The terminal limit", excerpt: "New terminal windows stop opening once the limit is reached.", distance: 0.1,
              matched_terms: ["terminal"], target: { kind: "issue", number: 101 } },
            { scope: "discussions", title: "Pool size", subtitle: "Open", excerpt: `Keep one terminal per agent. ${"unbroken".repeat(30)}`,
              distance: 0.2, matched_terms: ["terminal"], target: { kind: "discussion" } },
          ],
          suggestions: [{ scope: "board", title: "Pty pool ran out", subtitle: "Status", excerpt: "Raised the pool size.", distance: 0.3,
            matched_terms: [], missing_terms: ["terminal"], target: { kind: "board", entry_id: "entry-1" } }],
        });
        await expect(root.locator(".index-result-row")).toHaveCount(3);
        await expect(root.locator("[data-role='index-not-ready']")).toContainText("Memory can't be searched");
        await expect(root.locator(".index-result-detail")).toBeVisible({ visible: !phone });
        await expect(root.locator(".index-search-health-summary")).toBeHidden();
        await fits(width);
        await root.locator(".index-result-row").nth(1).click();
        await expect(root.locator(".index-result-inline")).toHaveCount(phone ? 1 : 0);
        await fits(width);
        if (phone) await targets(width);
        await shot(`search-results-${width}`);

        await root.locator("[data-action='clear-search']").click();
        await showIndexHealth(root);
        await expect(root.locator("[data-role='index-settings-table']")).toBeVisible();
        await fits(width);
        if (phone) await targets(width);
        await shot(`search-index-${width}`);
        await showIndexSearch(root);
      }
      expect(errors, "zero console/page errors").toEqual([]);
    });

    // FR-011: a specification opens on the Specs screen.
    for (const [width, height] of [[1440, 1000], [390, 844]]) {
      test(`a specification opens on its screen at ${width}px`, async ({ page }, info) => {
        const errors: string[] = [];
        page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
        page.on("pageerror", error => errors.push(String(error)));
        await page.setViewportSize({ width, height });
        await installEmbeddedRoutes(page);
        await installIndexStatusBackend(page, {
          state: "ready", scopes: { specs: { healthy: true, repair_required: false, document_count: 168 } }, worktrees: {},
        });
        await page.goto(APP_URL);
        const { root } = await openIndexSearchPanel(page);
        await page.evaluate(() => {
          const socket = window.__gwtFixtureWebSocket;
          const send = socket.send.bind(socket);
          const source = { branch: "develop", commit: "0123456789abcdef0123456789abcdef01234567", committed_at: "2026-12-24T10:00:00Z" };
          const spec = { id: "terminal-pool", area: "terminal", title: "Terminal pool and its limits", version: 2, revision: 1,
            status: "current", issues: [], depends_on: [], purpose: "Keeps a tenth free.", requirements: 1, acceptance: 0 };
          const entry = { id: "FR-001", progress: null,
            nodes: [{ type: "paragraph", children: [{ type: "text", text: "The pool leaves a tenth of the limit free." }] }] };
          socket.send = raw => {
            send(raw);
            const message = JSON.parse(raw);
            if (message.kind !== "load_specs") return;
            socket.emit(message.spec
              ? { kind: "spec_detail", request_id: message.request_id, view: { source, spec, url: null,
                sections: [{ kind: "requirements", heading: "Requirements", entries: [entry] }] } }
              : { kind: "specs", request_id: message.request_id, view: { source, specs: [spec], unreadable: [] } });
          };
        });
        await root.locator(".index-search-input").fill("pool limit");
        const request = await page.waitForFunction(() => window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
          .findLast(message => message.kind === "search_project_index" && message.query === "pool limit")).then(handle => handle.jsonValue());
        await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), {
          kind: "project_index_search_results", id: request.id, request_id: request.request_id, query: "pool limit",
          results: [{ scope: "specs", title: "Terminal pool and its limits", subtitle: "specs/terminal/terminal-pool.md", preview: "The pool",
            matched_terms: ["pool", "limit"], target: { kind: "spec_file", id: "terminal-pool", path: "specs/terminal/terminal-pool.md" } }],
        });
        if (width < 720) await root.locator(".index-result-row").click();
        else await root.locator("[data-action='open-index-result']").click();

        const detail = page.locator("[data-specs-detail]");
        await expect(detail.getByRole("heading", { level: 2, name: "Terminal pool and its limits" })).toBeVisible();
        await expect(detail.locator('[data-spec-item="FR-001"]')).toContainText("a tenth of the limit free");
        const asked = await page.evaluate(() => window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
          .filter(message => message.kind === "load_specs").map(message => message.spec ?? "list").sort());
        expect(asked, "the spec and the list are read once").toEqual(["list", "terminal-pool"]);
        const path = info.outputPath(`search-open-spec-${width}.png`);
        await page.screenshot({ path });
        await info.attach(`search-open-spec-${width}`, { path, contentType: "image/png" });
        expect(errors, "zero console/page errors").toEqual([]);
      });
    }

    // FR-011, and repository-browser-window.md FR-094 / AC-048.
    for (const [width, height] of [[1440, 1000], [390, 844]]) {
      test(`a file opens in the worktree it was found in at ${width}px`, async ({ page }, info) => {
        const errors: string[] = [];
        page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
        page.on("pageerror", error => errors.push(String(error)));
        await page.setViewportSize({ width, height });
        await installEmbeddedRoutes(page);
        const ready = { healthy: true, repair_required: false, document_count: 12 };
        await installIndexStatusBackend(page, {
          state: "ready", scopes: { files: { wt: ready }, "files-docs": { wt: ready } },
          worktrees: { wt: { branch: "work/issue-138-csv-import-of-long-customer-names", path: "/real/issue-138" } },
        });
        await page.goto(APP_URL);
        const { root } = await openIndexSearchPanel(page);
        await page.evaluate(({ view, files, contents }) => {
          const socket = window.__gwtFixtureWebSocket;
          const send = socket.send.bind(socket);
          socket.send = raw => {
            send(raw);
            const message = JSON.parse(raw);
            if (message.kind !== "repository") return;
            const reply = message.action === "load" ? { reply: "view", view }
              : message.action === "list_files" ? { reply: "files", entries: files[message.directory] ?? [], truncated: false }
                : { reply: "file", content: contents[message.path] };
            socket.emit({ kind: "repository", request_id: message.request_id, ...reply });
          };
        }, REPOSITORY);
        await root.locator(".index-scope-button[data-scope='files'] input").check();
        await root.locator(".index-search-input").fill("port");
        const request = await page.waitForFunction(() => window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
          .findLast(message => message.kind === "search_project_index" && message.query === "port")).then(handle => handle.jsonValue());
        await page.evaluate(payload => window.__gwtFixtureWebSocket.emit(payload), {
          kind: "project_index_search_results", id: request.id, request_id: request.request_id, query: "port",
          results: [{ scope: "files", title: "src/main.ts", subtitle: "TypeScript", preview: "Starts the application", distance: 0.1,
            matched_terms: ["port"], target: { kind: "file", path: "src/main.ts" } }],
        });
        const row = root.locator(".index-result-row");
        if (width < 720) await row.click();
        else await root.locator("[data-action='open-index-result']").click();

        const screen = page.locator(".repo-screen");
        await expect(screen.locator(".repo-screen__file-head")).toContainText("src/main.ts");
        await expect(screen.locator(".repo-screen__file-head")).toBeInViewport();
        await expect(screen.locator(".repo-screen__text")).toContainText("createServer({ port: 3000 })");
        await expect(screen.locator('[data-repo-file="src/main.ts"]')).toHaveAttribute("aria-current", "true");
        const asked = await page.evaluate(() => window.__gwtFixtureWebSocket.recordedSends.map(raw => JSON.parse(raw))
          .filter(message => message.kind === "repository").map(message => [message.action, message.worktree]));
        expect(asked).toEqual([["load", undefined], ...["list_files", "list_files", "read_file"].map(action => [action, "/fixture/work/issue-138"])]);
        const path = info.outputPath(`search-open-file-${width}.png`);
        await page.screenshot({ path });
        await info.attach(`search-open-file-${width}`, { path, contentType: "image/png" });
        expect(errors, "zero console/page errors").toEqual([]);
      });
    }
  });

});

// The table by worktree opens from the index status, which shows while there
// are no results beside it.
async function showIndexHealth(root) {
  const clear = root.locator("[data-action='clear-search']");
  if (await clear.isVisible()) await clear.click();
  await root.locator("[data-action='open-index-health']").click();
}

async function showIndexSearch(root) {
  const back = root.locator("[data-action='close-index-health']");
  if (await back.isVisible()) await back.click();
}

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
    ? ".split-pane .workspace-window.surface-index .index-search-root"
    : ".index-search-root").first();
  await expect(root).toBeVisible({ timeout: 10_000 });
  await showIndexHealth(root);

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
  await showIndexSearch(root);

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
        windows: optionsPayload.includeLogs ? [{
          id: "logs-fixture", title: "Logs", preset: "logs",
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
    await showIndexSearch(root);
    await root.evaluate(root => {
      for (const input of root.querySelectorAll<HTMLInputElement>(".index-scope-button input")) {
        const { scope } = (input.closest(".index-scope-button") as HTMLElement).dataset;
        if (input.checked !== (scope === "memory")) input.click();
      }
      const input = root.querySelector<HTMLInputElement>(".index-search-input")!;
      input.value = "pending reconnect search";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      (window as any).__indexReconnectInput = input;
    });
    await expect.poll(() => lostReply).toBe(true);
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({ query: "pending reconnect search", scopes: ["memory"], match_mode: "all_terms" });
    await expect(root.locator(".index-result-list")).toHaveAttribute("aria-busy", "true");
    await page.evaluate(() => {
      const socket = (window as any).__gwtPlaywrightSockets.findLast((socket: WebSocket) =>
        socket.readyState === WebSocket.OPEN && new URL(socket.url).searchParams.has("repo_hash"));
      if (!socket) throw new Error("missing owning project socket");
      socket.close();
    });
    await expect.poll(() => requests.length).toBe(2);
    expect(requests[1].request_id).toBeGreaterThan(requests[0].request_id);
    expect({ ...requests[1], request_id: requests[0].request_id }).toEqual(requests[0]);
    await expect(root.locator(".index-result-list")).toHaveAttribute("aria-busy", "false");
    await expect(root.locator(".index-search-status")).toHaveText("");
    await expect(root.locator(".index-search-input")).toHaveValue("pending reconnect search");
    await expect(root.locator("[data-role='index-match-mode']")).toHaveValue("all_terms");
    await expect(root.locator(".index-scope-button:has(input:checked)")).toHaveText([/^Memory/]);
    expect(await root.evaluate(root => root.querySelector(".index-search-input") === (window as any).__indexReconnectInput)).toBe(true);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await info.attach("Index ordinary reconnect", { body: await root.screenshot(), contentType: "image/png" });
    await info.attach("Index reconnect requests", { body: JSON.stringify(requests), contentType: "application/json" });
    expect(requests).toHaveLength(2);
    expect(errors).toEqual([]);
  } finally {
    await release();
  }
});
