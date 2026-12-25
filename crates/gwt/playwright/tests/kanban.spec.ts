/* Knowledge Bridge Work Item compatibility coverage.
 *
 * The fixture serves the embedded frontend assets directly through Playwright
 * routes and replaces WebSocket with a deterministic cache-backed backend.
 * That keeps browser coverage active in CI without depending on a live gwt GUI
 * process, GitHub cache state, or the user's local workspace.
 */
import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { withNativeHiddenPage } from "./_helpers/native-chromium";

test("Issue #6211: repository label choices preserve selections and bound colored cards", async ({ page }, info) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => {
    if (message.type() === "error" || message.text().includes("[ws-dispatcher] receive threw")) errors.push(message.text());
  });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  if (!base) await installEmbeddedRoutes(page);
  await installIssueBridgeBackend(page, { theme, repositoryLabels: true });
  await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const surface = page.locator(".surface-knowledge");
  const row = surface.locator('.knowledge-row[data-issue-number="3096"]');
  const chips = row.locator(".issue-card-label");
  await expect(chips).toHaveCount(3);
  await expect(chips.first()).toHaveText("bug");
  await expect(chips.first()).toHaveCSS("border-color", "rgb(215, 58, 74)");
  await expect(row.locator(".issue-card-label-overflow")).toHaveText("+2");
  await expect(chips.nth(1)).toHaveAttribute("title", "a very long repository label that must not widen a card");
  expect(await row.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await surface.getByRole("button", { name: "Issues settings", exact: true }).click();
  const settings = page.locator('.workspace-window[data-preset="settings"]');
  const issues = settings.locator('[data-settings-panel="issues"]');
  const choices = issues.getByRole("group", { name: "Allowed labels", exact: true });
  await expect(choices).toBeVisible();
  await expect(choices.locator('input[type="text"]')).toHaveCount(0);
  await expect(choices.getByRole("checkbox", { name: "removed", exact: true })).toBeChecked();
  await expect(choices).toContainText("Unavailable on GitHub");
  const bug = choices.getByRole("checkbox", { name: "bug", exact: true });
  const enhancement = choices.getByRole("checkbox", { name: "enhancement", exact: true });
  await page.evaluate(() => { window.__holdRepositoryLabelWrites = true; });
  await bug.click();
  await expect.poll(() => page.evaluate(() => window.__knowledgeLoadMessages
    .filter(message => message.kind === "set_issue_monitor_allowed_labels").at(-1)?.allowed_labels))
    .toEqual(["removed", "bug"]);
  await expect(bug).toBeDisabled();
  await expect(bug).not.toBeChecked();
  // A stale status is not this write's acknowledgement. Drain two rendering
  // frames after fixture dispatch, without wall-clock sleeps, before asserting.
  await page.evaluate(async () => {
    window.__replyRepositoryLabelSave("stale");
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  await expect(bug).toBeDisabled();
  await expect(enhancement).toBeDisabled();
  await page.evaluate(() => window.__replyRepositoryLabelSave("ack"));
  await expect(bug).toBeEnabled();
  await expect(bug).toBeChecked();
  await expect(bug).toBeFocused();

  await enhancement.click();
  await expect(enhancement).toBeDisabled();
  await page.evaluate(() => window.__replyRepositoryLabelSave("reject"));
  await expect(enhancement).toBeEnabled();
  await expect(enhancement).not.toBeChecked();
  await expect(bug).toBeChecked();
  await expect(enhancement).toBeFocused();
  await page.evaluate(() => { window.__holdRepositoryLabelWrites = false; });
  await enhancement.click();
  await expect.poll(() => page.evaluate(() => window.__knowledgeLoadMessages
    .filter(message => message.kind === "set_issue_monitor_allowed_labels").at(-1)?.allowed_labels))
    .toEqual(["removed", "bug", "enhancement"]);
  await expect(enhancement).toBeEnabled();
  await expect(enhancement).toBeChecked();
  const refresh = issues.getByRole("button", { name: "Refresh repository labels", exact: true });
  await choices.getByRole("checkbox", { name: "removed", exact: true }).click();
  await expect(choices.getByRole("checkbox", { name: "removed", exact: true })).toHaveCount(0);
  await expect(refresh).toBeFocused();
  await refresh.click();
  await expect(issues.getByRole("alert")).toHaveText("Label refresh unavailable");
  await expect(refresh).toBeFocused();
  await expect(bug).toBeChecked();
  await expect(enhancement).toBeChecked();
  expect(await page.evaluate(() => window.__knowledgeLoadMessages
    .filter(message => message.kind === "get_repository_labels" && message.refresh === true))).toHaveLength(1);
  await page.mouse.move(5, 5);
  await page.evaluate(() => (document.activeElement as HTMLElement)?.blur());
  await page.screenshot({ path: info.outputPath(`repository-labels-${theme}.png`) });
  await page.evaluate(() => window.__issueBridgeFixtureSocket.emit({
    kind: "repository_labels", project_root: "/fixture", loaded: true, error: null,
    labels: Array.from({ length: 240 }, (_, index) => ({ name: `Label ${index}`, color: "0075ca" })),
  }));
  await expect(choices.getByRole("checkbox", { name: "Label 239", exact: true })).toHaveCount(1);
  const firstLabel = choices.getByRole("checkbox", { name: "Label 0", exact: true });
  await firstLabel.focus();
  expect(await choices.evaluate(element => element.scrollHeight > element.clientHeight)).toBe(true);
  await choices.evaluate(element => { element.scrollTop = 150; });
  expect(await choices.evaluate(element => element.scrollTop)).toBe(150);
  await page.evaluate(async () => {
    window.__issueBridgeFixtureSocket.send(JSON.stringify({ kind: "list_issue_monitor" }));
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  await expect(firstLabel).toBeFocused();
  expect(await choices.evaluate(element => element.scrollTop), "status updates preserve the catalog scroll position").toBe(150);
  expect(errors, "zero console/page errors").toEqual([]);
});

test("Issue #3165: Open Issues is pointer and keyboard navigation only", async ({ page }, info) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  if (!base) await installEmbeddedRoutes(page);
  await installIssueBridgeBackend(page, { theme });
  await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const settings = page.locator('.workspace-window[data-preset="settings"]');
  await expect(settings).toHaveCount(1);
  const issues = page.locator('.workspace-window[data-preset="issue"]');
  await expect(issues).toHaveCount(1);
  const monitor = page.locator("#op-strip-issue-monitor");
  await expect(monitor).toHaveAccessibleName("Open Issues: Off");
  await expect(monitor).toHaveAttribute("title", "Open Issues | Auto-run: Off | Auto-run starts agents on queued Issues automatically.");
  const messageCursor = await page.evaluate(() => window.__knowledgeLoadMessages.length);
  for (const activation of ["click", "Enter", "Space"]) {
    await page.locator('.op-rail__surface[data-surface="settings"]').click();
    await settings.getByRole("tab", { name: "System", exact: true }).click();
    await expect(settings).toBeVisible();
    const auditCursor = await page.evaluate(() => window.__knowledgeLoadMessages.length);
    if (activation === "click") await monitor.click();
    else await monitor.press(activation);
    await expect(issues).toBeVisible();
    await expect(settings).toBeHidden();
    await expect(settings).toHaveCount(1);
    await expect(page.locator(".surface-knowledge")).toBeVisible();
    await expect(monitor).toHaveAccessibleName("Open Issues: Off");
    const audit = await page.evaluate(cursor => window.__knowledgeLoadMessages.slice(cursor)
      .filter(message => message.kind === "open_issue_monitor"), auditCursor);
    expect(audit, `${activation} records exactly one navigation audit`).toEqual([
      { kind: "open_issue_monitor" },
    ]);
  }
  const controls = await page.evaluate(cursor => window.__knowledgeLoadMessages.slice(cursor)
    .filter(message => /^(set_issue_monitor_|issue_monitor_|reorder_issue_monitor_)/.test(message.kind)), messageCursor);
  expect(controls, "opening Issues must not enable, configure, reorder or launch").toEqual([]);
  await page.evaluate(() => window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status: {
    enabled: true, state: "error", queue_len: 3, active_count: 0, max_active_agents: 2,
    last_error: "Issues navigation fixture error",
  } }));
  await expect(monitor).toHaveAccessibleName("Open Issues: Error · 3 queued · 0 of 2 active");
  await expect(monitor).toHaveAttribute("title", /Open Issues.*Issues navigation fixture error/);
  await expect(monitor).toHaveClass(/op-status-strip__cell--alert/);
  await page.screenshot({ path: info.outputPath(`monitor-navigation-${theme}.png`) });
  expect(errors, "zero console/page errors").toEqual([]);
});

test("Issue #3165: missing settings are explained and Issues follows the project start", async ({ page }, info) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  if (!base) await installEmbeddedRoutes(page);
  await installIssueBridgeBackend(page, { theme });
  await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const surface = page.locator(".surface-knowledge");
  const guidance = surface.locator('[data-role="monitor-setup-guidance"]');
  const start = surface.getByRole("button", { name: "Start", exact: true });
  // Observe the bootstrap status before injecting scenario status, so a late
  // initial saved-profile reply cannot overwrite the missing-settings state.
  await expect(surface.locator('[data-metric="capacity"]')).toHaveText("1 of 2");
  await expect(guidance).toBeHidden();
  const status = { enabled: false, state: "disabled", active_count: 0, queue_len: 3, max_active_agents: 2 };
  for (const source of ["default", "last_settings"]) {
    await page.evaluate(status => window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status }),
      { ...status, launch_profile_source: source });
    await expect(guidance).toBeVisible();
    await expect(guidance).toHaveAttribute("role", "status");
    await expect(guidance).toHaveText(
      "Agent not started: no saved Agent settings. Save Agent settings, then select Start.");
  }
  // Issue #7728 AC-2: Issues has no own Start; the project stop/start in
  // Settings and the project list starts it. This surface only reports state.
  await expect(start).toHaveCount(0);
  const assignment = surface.locator('[data-role="monitor-state"]');
  await expect(assignment).toHaveText("Not assigning");
  await info.attach(`monitor-setup-${theme}`, { body: await surface.screenshot(), contentType: "image/png" });
  await page.evaluate(status => window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status }),
    { ...status, launch_profile_source: "saved" });
  await expect(guidance).toBeHidden();
  await expect(surface.locator(".knowledge-monitor-pill")).toHaveText("Stopped");
  await page.evaluate(status => window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status }),
    { ...status, launch_profile_source: "saved", enabled: true, state: "idle" });
  await expect(assignment).toHaveText("Assigning");
  await expect(surface.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
  await expect(guidance).toBeHidden();
  await expect(surface.locator(".knowledge-monitor-pill")).toHaveAttribute("data-state", "idle");
  await expect(surface.locator(".knowledge-monitor-pill")).toHaveText("Running");
  await info.attach(`monitor-saved-start-${theme}`, { body: await surface.screenshot(), contentType: "image/png" });
  expect(errors, "zero console/page errors").toEqual([]);
});

test.describe("Legacy SPEC preset Work Item compatibility", () => {
  test.use({
    deviceScaleFactor: 1,
    viewport: { width: 3840, height: 1100 },
  });

  test("renders SPEC entries through the unified Work Item list", async ({
    page,
  }, testInfo) => {
    await installEmbeddedRoutes(page);
    await installSpecPresetBackend(page, {
      theme: testInfo.project.name.includes("light") ? "light" : "dark",
    });

    await page.goto(APP_URL);

    await expect(page.locator(".surface-knowledge .knowledge-list")).toBeVisible();
    await expect(page.locator(".surface-knowledge .knowledge-heading")).toHaveText(
      "Cached work items",
    );
    await expect(page.locator(".surface-knowledge .knowledge-search")).toHaveAttribute(
      "placeholder",
      "Search by number, title or meaning",
    );
    await expect(page.locator(".surface-knowledge .kanban-board")).toHaveCount(0);
    // SPEC #4499 AC-1 / AC-18: no open/closed filter; a closed item waits behind the Done filter.
    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(5);
    await expect(page.getByText("SPEC Issue Kanban View")).toBeVisible();
    await page.locator('.surface-knowledge [data-issue-list-filter="done"]').click();
    await expect(
      page.locator(".surface-knowledge [data-queue-column='done'] .knowledge-row[data-issue-number='2470']"),
    ).toBeVisible();
  });
});

test.describe("Issue Bridge load recovery", () => {
  test.use({
    deviceScaleFactor: 1,
    viewport: { width: 1440, height: 900 },
  });

  test("Issue #5016 error completions render shared state and recover with focus retained", async ({ page }, info) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await page.route("**/ui-state-store.js", async route => {
      const response = base ? await route.fetch() : undefined;
      const source = response ? await response.text()
        : readFileSync("crates/gwt/web/ui-state-store.js", "utf8");
      const anchor = "export function createUiStateStore(";
      expect(source).toContain(anchor);
      const body = source.replace(anchor, "function originalCreateUiStateStore(") + `
        export function createUiStateStore(...args) {
          const store = originalCreateUiStateStore(...args);
          const update = store.update;
          store.update = reduce => {
            update(reduce);
            const receipt = store.read()?.errorReceipt;
            if (receipt) window.__knowledgeErrorReceipt = receipt;
          };
          return store;
        }`;
      await route.fulfill({ response, contentType: "text/javascript", body });
    });
    await installIssueBridgeBackend(page, { theme });
    await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const surface = page.locator(".surface-knowledge");
    const row = surface.locator('[data-issue-number="3096"]');
    await row.click();
    const pane = surface.locator(".knowledge-detail-pane");
    await expect(pane).toContainText("Issue Bridge detail body");
    const search = surface.locator(".knowledge-search");
    await search.focus();
    await row.evaluate(element => { element.setAttribute("data-error-retained", "true"); });
    await page.evaluate(() => {
      const request = window.__knowledgeLoadMessages.filter(message => message.kind === "select_knowledge_bridge_entry").at(-1);
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_error", message: "Detail refresh failed" });
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_detail", detail: {
        number: 3096, title: "Recovered detail", state: "open", labels: ["bug"],
        sections: [{ title: "Description", body: "Recovered body", body_html: "<p>Recovered body</p>" }],
      } });
    });
    // The positive completion follows the error on the same FIFO dispatch.
    await expect(pane.locator(".knowledge-detail-title")).toHaveText("Recovered detail");
    await expect(row).toHaveAttribute("data-error-retained", "true");
    await expect(search).toBeFocused();
    await search.fill("Issue");
    await expect.poll(() => page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "search_knowledge_bridge").length)).toBe(1);
    await page.evaluate(() => {
      const request = window.__knowledgeLoadMessages.find(message => message.kind === "search_knowledge_bridge");
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_error",
        error_domain: "non_semantic", message: "Cache search failed" });
    });
    await expect(page.getByRole("button", { name: /^Issue load failed/ })).toBeVisible();
    expect(await page.evaluate(() => {
      const receipt = (window as any).__knowledgeErrorReceipt;
      return receipt && { frozen: Object.isFrozen(receipt), kind: receipt.kind,
        message: receipt.message, query: receipt.query, errorDomain: receipt.error_domain };
    })).toEqual({ frozen: true, kind: "knowledge_error", message: "Cache search failed",
      query: "Issue", errorDomain: "non_semantic" });
    await expect(search).toBeFocused();
    await page.evaluate(() => {
      const request = window.__knowledgeLoadMessages.find(message => message.kind === "load_knowledge_bridge");
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_entries", entries: [
        { number: 3096, title: "Issue recovered after error", state: "open", labels: ["bug"],
          is_spec: false, monitor_state: "needs_human" },
      ], selected_number: 3273, refresh_enabled: true });
      window.__issueBridgeFixtureSocket.emit({ kind: "knowledge_error", id: request.id,
        knowledge_kind: "issue", request_id: -1, message: "Stale error must be rejected" });
      const selected = window.__knowledgeLoadMessages.filter(message => message.kind === "select_knowledge_bridge_entry").at(-1);
      window.__issueBridgeFixtureSocket.emit({ ...selected, kind: "knowledge_detail", detail: {
        number: 3096, title: "Recovered after stale error", state: "open", labels: ["bug"],
        sections: [{ title: "Description", body: "Issue Bridge detail body", body_html: "<p>Issue Bridge detail body</p>" }],
      } });
    });
    await expect(pane.locator(".knowledge-detail-title")).toHaveText("Recovered after stale error");
    await expect(page.getByRole("button", { name: /^Issue load failed/ })).toHaveCount(0);
    await expect(row.locator(".knowledge-row-select")).toHaveAttribute("aria-current", "true");
    await expect(search).toBeFocused();
    expect(errors, "zero console/page errors").toEqual([]);
    await page.screenshot({ path: info.outputPath("knowledge-error-completion.png") });
  });

  test("Issue #5016 detail completions render shared state and retain focus", async ({ page }, info) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await page.route("**/ui-state-store.js", async route => {
      const response = base ? await route.fetch() : undefined;
      const source = response ? await response.text()
        : readFileSync("crates/gwt/web/ui-state-store.js", "utf8");
      const anchor = "export function createUiStateStore(";
      expect(source).toContain(anchor);
      const body = source.replace(anchor, "function originalCreateUiStateStore(") + `
        export function createUiStateStore(...args) {
          const store = originalCreateUiStateStore(...args);
          const update = store.update;
          store.update = reduce => {
            update(reduce);
            const receipt = store.read()?.detailReceipt;
            if (receipt) window.__knowledgeDetailReceipt = receipt;
          };
          return store;
        }`;
      await route.fulfill({ response, contentType: "text/javascript", body });
    });
    await installIssueBridgeBackend(page, { theme });
    await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const surface = page.locator(".surface-knowledge");
    const row = surface.locator('[data-issue-number="3096"]');
    await row.click();
    const pane = surface.locator(".knowledge-detail-pane");
    await expect(pane).toContainText("Issue Bridge detail body");
    const search = surface.locator(".knowledge-search");
    await search.focus();
    await page.evaluate(() => {
      const request = window.__knowledgeLoadMessages.filter(message => message.kind === "select_knowledge_bridge_entry").at(-1);
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_detail", detail: {
        number: 3096, title: "Completed shared detail", subtitle: "#3096", state: "open", labels: ["bug"],
        // SPEC #5016 AC-019: the host sends a typed Markdown tree, not HTML.
        sections: [{ title: "Description", body: "Completed shared **Markdown** <b>raw</b>", body_tree: [{ type: "paragraph", children: [
          { type: "text", text: "Completed shared " },
          { type: "strong", children: [{ type: "text", text: "Markdown" }] },
          { type: "text", text: " <b>raw</b>" },
        ] }] }],
        related_works: [],
        launch_issue_number: 3096,
      } });
    });
    await expect(pane.locator(".knowledge-detail-title")).toHaveText("Completed shared detail");
    await expect(pane.locator("strong")).toHaveText("Markdown");
    await expect(pane.locator(".knowledge-section-body b")).toHaveCount(0);
    await expect(pane.locator(".knowledge-section-body")).toContainText("<b>raw</b>");
    expect(await page.evaluate(() => {
      const receipt = (window as any).__knowledgeDetailReceipt;
      return receipt && [Object.isFrozen(receipt), Object.isFrozen(receipt.detail),
        Object.isFrozen(receipt.detail.labels), Object.isFrozen(receipt.detail.sections),
        Object.isFrozen(receipt.detail.sections[0]), Object.isFrozen(receipt.detail.related_works)];
    })).toEqual([true, true, true, true, true, true]);
    await expect(row.locator(".knowledge-row-select")).toHaveAttribute("aria-current", "true");
    await expect(search).toBeFocused();
    await page.evaluate(() => {
      window.__issueBridgeFixtureSocket.emit({ kind: "knowledge_detail", id: "issue-kanban", knowledge_kind: "issue", request_id: -1,
        detail: { number: 3273, title: "Stale detail must be rejected", sections: [] } });
      // This positive FIFO marker runs after the stale response. A prior DOM
      // assertion alone could pass before either response was dispatched.
      const request = window.__knowledgeLoadMessages.find(message => message.kind === "load_knowledge_bridge");
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_entries", entries: [
        { number: 3096, title: "Detail FIFO marker", state: "open", labels: ["bug"],
          is_spec: false, monitor_state: "needs_human" },
      ], selected_number: 3096, refresh_enabled: true });
    });
    await expect(row.locator(".knowledge-row-title")).toHaveText("Detail FIFO marker");
    await expect(pane.locator(".knowledge-detail-title")).toHaveText("Completed shared detail");
    await expect(pane.locator("strong")).toHaveText("Markdown");
    await expect(row.locator(".knowledge-row-select")).toHaveAttribute("aria-current", "true");
    await expect(search).toBeFocused();
    expect(errors, "zero console/page errors").toEqual([]);
    await page.screenshot({ path: info.outputPath("knowledge-detail-completion.png") });
  });

  test("Issue #5016 search completions render shared state and reject stale replies", async ({ page }, info) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await page.route("**/ui-state-store.js", async route => {
      const response = base ? await route.fetch() : undefined;
      const source = response ? await response.text()
        : readFileSync("crates/gwt/web/ui-state-store.js", "utf8");
      const anchor = "export function createUiStateStore(";
      expect(source).toContain(anchor);
      const body = source.replace(anchor, "function originalCreateUiStateStore(") + `
        export function createUiStateStore(...args) {
          const store = originalCreateUiStateStore(...args);
          const update = store.update;
          store.update = reduce => {
            update(reduce);
            const receipt = store.read()?.searchReceipt;
            if (receipt) window.__knowledgeSearchReceipt = receipt;
          };
          return store;
        }`;
      await route.fulfill({ response, contentType: "text/javascript", body });
    });
    await installIssueBridgeBackend(page, { theme });
    await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const surface = page.locator(".surface-knowledge");
    const row = surface.locator('[data-issue-number="3096"]');
    await row.click();
    await expect(surface.locator(".knowledge-detail-pane")).toContainText("Issue Bridge detail body");
    const search = surface.locator(".knowledge-search");
    await search.fill("Issue");
    await expect.poll(() => page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "search_knowledge_bridge").length)).toBe(1);
    await page.evaluate(() => {
      const request = window.__knowledgeLoadMessages.find(message => message.kind === "search_knowledge_bridge");
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_search_results",
        entries: [{ number: 3096, title: "Authoritative semantic result", state: "open", labels: ["bug"],
          is_spec: false, monitor_state: "needs_human" }], selected_number: 3273, refresh_enabled: true });
    });
    await expect(surface.locator(".knowledge-row")).toHaveCount(1);
    await expect(row.locator(".knowledge-row-title")).toHaveText("Authoritative semantic result");
    expect(await page.evaluate(() => {
      const receipt = (window as any).__knowledgeSearchReceipt;
      return receipt && [Object.isFrozen(receipt), Object.isFrozen(receipt.entries),
        Object.isFrozen(receipt.entries[0]), Object.isFrozen(receipt.entries[0].labels),
        receipt.entries[0].title];
    })).toEqual([true, true, true, true, "Authoritative semantic result"]);
    await expect(row.locator(".knowledge-row-select")).toHaveAttribute("aria-current", "true");
    await expect(surface.locator(".knowledge-detail-pane")).toContainText("Issue Bridge detail body");
    await expect(search).toBeFocused();
    await page.evaluate(() => {
      const request = window.__knowledgeLoadMessages.find(message => message.kind === "search_knowledge_bridge");
      window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_search_results",
        entries: [], selected_number: null, empty_message: "Stale result" });
      const selected = window.__knowledgeLoadMessages.filter(message => message.kind === "select_knowledge_bridge_entry").at(-1);
      window.__issueBridgeFixtureSocket.emit({ ...selected, kind: "knowledge_detail", detail: {
        number: 3096, title: "Search FIFO marker", state: "open", labels: ["bug"],
        sections: [{ title: "Description", body: "Issue Bridge detail body", body_html: "<p>Issue Bridge detail body</p>" }],
      } });
    });
    await expect(surface.locator(".knowledge-detail-title")).toHaveText("Search FIFO marker");
    await expect(row.locator(".knowledge-row-title")).toHaveText("Authoritative semantic result");
    await expect(row.locator(".knowledge-row-select")).toHaveAttribute("aria-current", "true");
    await expect(surface.locator(".knowledge-detail-pane")).toContainText("Issue Bridge detail body");
    await expect(search).toBeFocused();
    expect(errors, "zero console/page errors").toEqual([]);
    await page.screenshot({ path: info.outputPath("knowledge-search-completion.png") });
  });

  test("AC-052: a search without its rows by meaning says so instead of an empty result", async ({ page }, info) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, { theme });
    await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
    const surface = page.locator(".surface-knowledge");
    await expect(surface.locator('[data-issue-number="3096"]')).toBeVisible();
    const search = surface.locator(".knowledge-search");
    const answer = async (query: string, extra: object) => {
      await search.fill(query);
      await expect.poll(() => page.evaluate(text => window.__knowledgeLoadMessages
        .some(message => message.kind === "search_knowledge_bridge" && message.query === text), query)).toBe(true);
      await page.evaluate(({ text, fields }) => {
        const request = window.__knowledgeLoadMessages
          .filter(message => message.kind === "search_knowledge_bridge" && message.query === text).at(-1);
        window.__issueBridgeFixtureSocket.emit({ ...request, kind: "knowledge_search_results",
          entries: [], selected_number: null, refresh_enabled: true, ...fields });
      }, { text: query, fields: extra });
    };
    const empty = surface.locator(".issue-list-empty");
    const gap = surface.locator(".issue-search-gap");

    await answer("slow start", { semantic_unavailable: true });
    await expect(empty).toContainText("Searching by meaning is not working");
    await expect(gap).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("issue-search-unavailable-empty.png") });

    await answer("Exact title", { semantic_unavailable: true, entries: [{ number: 3096, title: "Exact title",
      state: "open", labels: ["bug"], is_spec: false, monitor_state: "needs_human" }] });
    await expect(gap).toContainText("only an exact number, title or label is found");
    await expect(empty).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("issue-search-unavailable-rows.png") });

    await answer("nothing at all", {});
    await expect(empty).toContainText("No issues match “nothing at all” here.");
    await expect(gap).toHaveCount(0);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("Issue #5395: projection snapshots update Related Work and hidden event bursts reload once on reveal", async ({ page, playwright }, testInfo) => {
    test.setTimeout(60_000);
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    const liveBase = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!liveBase) await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, { includeRelatedWork: true, theme });
    // With browser-check, every asset is served by the fresh checkout process.
    await page.goto(liveBase ? new URL("/p/0123456789abcdef", liveBase).href : APP_URL);
    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const loads = () => page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "load_knowledge_bridge").length);
    const work = { id: "related-work-1", title: "Before snapshot", status_category: "idle",
      branch: "work/issue-related-resume", worktree_path: "/fixture/work/issue-related-resume",
      linked_issue_numbers: [3096], active_agents: 0, blocked_agents: 0,
      agents: [], works: [], lifecycle_state: "active", board_refs: [] };
    const beforeAssociation = await loads();
    await page.evaluate(work => window.__issueBridgeFixtureSocket.emit({
      kind: "active_work_projection", projection: { active_works: [work] },
    }), work);
    await expect.poll(loads).toBe(beforeAssociation + 1);
    await page.locator(".knowledge-row[data-issue-number='3096']").click();
    await expect(page.locator(".knowledge-related-work-title")).toBeVisible();
    const beforeStatus = await loads();
    await page.evaluate(work => window.__issueBridgeFixtureSocket.emit({
      kind: "active_work_projection", projection: { active_works: [{ ...work, title: "After snapshot", status_category: "active" }] },
    }), work);
    await expect(page.locator(".knowledge-related-work-title")).toHaveText("After snapshot");
    expect(await loads()).toBe(beforeStatus);
    {
      await page.locator('.op-rail__surface[data-surface="settings"]').click();
      await expect(page.locator(".surface-knowledge")).toBeHidden();
      const observe = async ({ work, nativeHidden }) => {
        const surface = document.querySelector(".surface-knowledge");
        const active = document.activeElement;
        const documentHiddenBefore = document.hidden;
        const documentFocusedBefore = document.hasFocus();
        const title = nativeHidden ? "Native hidden snapshot" : "Hidden snapshot";
        const raf = window.requestAnimationFrame;
        let focusEvents = 0;
        let windowFocusEvents = 0;
        let visibilityChanges = 0;
        const onFocus = () => { focusEvents++; };
        const onWindowFocus = () => { windowFocusEvents++; };
        const onVisibility = () => { visibilityChanges++; };
        document.addEventListener("focusin", onFocus);
        window.addEventListener("focus", onWindowFocus);
        document.addEventListener("visibilitychange", onVisibility);
        window.requestAnimationFrame = () => 0;
        const started = performance.now();
        const socket = window.__issueBridgeFixtureSocket;
        let receivedAt: number | null = null;
        let onMessage: ((event: MessageEvent) => void) | undefined;
        try {
          return await new Promise<any>(resolve => {
            const current = () => ({
              title: surface.querySelector(".knowledge-related-work-title")?.textContent,
              status: surface.querySelector(".knowledge-related-status")?.textContent,
            });
            const finish = () => {
              clearTimeout(timer);
              observer.disconnect();
              const renderedAt = performance.now();
              const emitToDomMs = renderedAt - started;
              resolve({ ...current(), elapsedMs: emitToDomMs, emitToDomMs,
                emittedAt: started, receivedAt, renderedAt,
                receiptToDomMs: receivedAt === null ? null : renderedAt - receivedAt, focusEvents,
                windowFocusEvents, visibilityChanges,
                retainedFocus: document.activeElement === active, targetUnfocused: !surface.contains(active),
                documentHiddenBefore, documentFocusedBefore,
                documentHiddenAfter: document.hidden, documentFocused: document.hasFocus(),
                hidden: surface.getClientRects().length === 0 });
            };
            const check = () => { if (current().title === title && current().status === "idle") finish(); };
            const observer = new MutationObserver(check);
            let timer = setTimeout(finish, 5000);
            onMessage = event => {
              const payload = JSON.parse(event.data);
              if (receivedAt !== null || payload.kind !== "active_work_projection"
                || !payload.projection?.active_works?.some(item => item.id === work.id && item.title === title)) return;
              // The fixture creates this event inside its asynchronous emit
              // callback. Its timestamp includes all app handlers, but not the
              // fixture's pre-receipt timer wait in a background tab.
              receivedAt = event.timeStamp;
              clearTimeout(timer);
              timer = setTimeout(finish, 1000);
              check();
            };
            socket.addEventListener("message", onMessage);
            observer.observe(surface, { childList: true, subtree: true, characterData: true });
            socket.emit({ kind: "active_work_projection",
              projection: { active_works: [{ ...work, title, status_category: "idle" }] } });
            check();
          });
        } finally {
          window.requestAnimationFrame = raf;
          document.removeEventListener("focusin", onFocus);
          window.removeEventListener("focus", onWindowFocus);
          document.removeEventListener("visibilitychange", onVisibility);
          if (onMessage) socket.removeEventListener("message", onMessage);
        }
      };
      // Headed runs also measure native page attention. Headless runs still
      // cover the CSS-hidden surface using the same backend fixture.
      for (const nativeHidden of testInfo.project.use.headless === false ? [false, true] : [false]) {
        const local = nativeHidden
          ? await withNativeHiddenPage(playwright.chromium, testInfo, async nativePage => {
            await installIssueBridgeBackend(nativePage, { includeRelatedWork: true, theme });
            await nativePage.goto(liveBase ? new URL("/p/0123456789abcdef", liveBase).href : APP_URL);
            await expect.poll(() => nativePage.evaluate(() => document.documentElement.dataset.theme)).toBe(theme);
            await expect.poll(() => nativePage.evaluate(() =>
              document.querySelectorAll(".surface-knowledge .knowledge-row").length)).toBe(4);
            const beforeNativeAssociation = await nativePage.evaluate(() => window.__knowledgeLoadMessages
              .filter(message => message.kind === "load_knowledge_bridge").length);
            await nativePage.evaluate(work => window.__issueBridgeFixtureSocket.emit({
              kind: "active_work_projection", projection: { active_works: [work] },
            }), work);
            await expect.poll(() => nativePage.evaluate(() => window.__knowledgeLoadMessages
              .filter(message => message.kind === "load_knowledge_bridge").length)).toBe(beforeNativeAssociation + 1);
            await nativePage.evaluate(() => document.querySelector(".knowledge-row[data-issue-number='3096']").click());
            await expect.poll(() => nativePage.evaluate(() =>
              document.querySelector(".knowledge-related-work-title")?.getClientRects().length > 0)).toBe(true);
            await nativePage.evaluate(() => document.querySelector('.op-rail__surface[data-surface="settings"]').click());
            await expect.poll(() => nativePage.evaluate(() =>
              document.querySelector(".surface-knowledge").getClientRects().length)).toBe(0);
          }, observe, { work, nativeHidden })
          : await page.evaluate(observe, { work, nativeHidden });
        await testInfo.attach(nativeHidden ? "native-hidden-related-work.json" : "inactive-related-work.json", {
          body: JSON.stringify(local, null, 2), contentType: "application/json",
        });
        expect(local.title).toBe(nativeHidden ? "Native hidden snapshot" : "Hidden snapshot");
        expect(local.status).toBe("idle");
        expect(Number.isFinite(local.receivedAt)).toBe(true);
        expect(local.receivedAt).toBeGreaterThanOrEqual(local.emittedAt);
        expect(local.receiptToDomMs).toBeGreaterThanOrEqual(0);
        expect(local.receiptToDomMs).toBeLessThanOrEqual(1000);
        if (!nativeHidden) expect(local.elapsedMs).toBeLessThanOrEqual(1000);
        expect(local.hidden).toBe(true);
        expect(local.targetUnfocused).toBe(true);
        expect(local.focusEvents).toBe(0);
        expect(local.retainedFocus).toBe(true);
        if (nativeHidden) {
          expect(local.documentHiddenBefore).toBe(true);
          expect(local.documentFocusedBefore).toBe(false);
          expect(local.documentHiddenAfter).toBe(true);
          expect(local.documentFocused).toBe(false);
          expect(local.windowFocusEvents).toBe(0);
          expect(local.visibilityChanges).toBe(0);
        }
      }
      const beforeHidden = await loads();
      await page.evaluate(() => {
        for (let agent = 0; agent < 8; agent++) {
          window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_launch_failed" });
          window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_inbox", items: [] });
        }
      });
      await page.waitForTimeout(2200); // observe the complete real two-second debounce
      expect(await loads()).toBe(beforeHidden);
      await page.locator('.op-rail__surface[data-surface="issues"]').click();
      await expect.poll(loads).toBe(beforeHidden + 1);
    }
    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    expect(errors).toEqual([]);
    await page.screenshot({ path: testInfo.outputPath("knowledge-event-refresh.png") });
  });

  test("Issue #3165: dependency warnings update without changing queue order", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    const liveBase = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!liveBase) await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, { theme });
    await page.goto(liveBase ? new URL("p/0123456789abcdef", liveBase).href : APP_URL);
    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.evaluate(() => {
      window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status: {
        terminal_queue: [{ number: 3273 }, { number: 3095 }],
      } });
      window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_inbox", items: [{
        issue: { number: 3273 }, state: "blocked_by_dependency", exclusion_reason: "Blocked by #44",
        dependency: { blocked_by: [{ number: 44 }], cycle: false, bundle_with: [] },
      }] });
    });
    const row = page.locator('.surface-knowledge [data-queue-column="queued"] [data-issue-number="3273"]');
    const assertQueueOrder = () => expect.poll(() => page.locator('.surface-knowledge [data-queue-column="queued"] .knowledge-row')
      .evaluateAll(rows => rows.map(row => row.getAttribute("data-issue-number")))).toEqual(["3273", "3095"]);
    await expect(row.locator(".knowledge-row-badge")).toHaveText("Blocked by dependency");
    await expect(row.locator(".knowledge-row-badge")).toHaveAttribute("data-tone", "needs-input");
    await expect(row).toContainText("Blocked by #44");
    await expect(row).not.toContainText("(hold)");
    await assertQueueOrder();
    const warning = "Dependency cycle detected; cyclic dependencies ignored";
    await page.evaluate(warning => window.__issueBridgeFixtureSocket.emit({
      kind: "issue_monitor_inbox", items: [{ issue: { number: 3273 }, state: "blocked_by_dependency",
        exclusion_reason: `Blocked by #44; ${warning}`,
        dependency: { blocked_by: [{ number: 44 }], cycle: true, bundle_with: [] },
      }],
    }), warning);
    await expect(row.locator(".knowledge-row-badge")).toHaveText("Blocked by dependency");
    await expect(row).toContainText(`Blocked by #44; ${warning}`);
    await assertQueueOrder();
    await page.screenshot({ path: testInfo.outputPath("dependency-cycle-blocked.png") });
    await page.evaluate(warning => window.__issueBridgeFixtureSocket.emit({
      kind: "issue_monitor_inbox", items: [{ issue: { number: 3273 }, state: "queued",
        exclusion_reason: warning, dependency: { blocked_by: [], cycle: true, bundle_with: [] },
      }],
    }), warning);
    await expect(row.locator(".knowledge-row-badge")).toHaveText("Queued");
    await expect(row).toContainText(warning);
    await expect(row).not.toContainText("Blocked by #44");
    await assertQueueOrder();
    await page.evaluate(() => window.__issueBridgeFixtureSocket.emit({
      kind: "issue_monitor_inbox", items: [{ issue: { number: 3273 }, state: "queued",
        exclusion_reason: null, dependency: { blocked_by: [], cycle: false, bundle_with: [] },
      }],
    }));
    await expect(row).not.toContainText(warning);
    await expect(row).not.toContainText("Blocked by #44");
    await assertQueueOrder();
    expect(errors, "zero console/page errors").toEqual([]);
    await page.screenshot({ path: testInfo.outputPath("dependency-resolved.png") });
  });

  test("renders cached issues as an Issue list instead of lifecycle Kanban", async ({
    page,
  }, info) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await page.route("**/ui-state-store.js", async route => {
      const response = base ? await route.fetch() : undefined;
      const source = response ? await response.text()
        : readFileSync("crates/gwt/web/ui-state-store.js", "utf8");
      const anchor = "export function createUiStateStore(";
      expect(source).toContain(anchor);
      const body = source.replace(anchor, "function originalCreateUiStateStore(") + `
        export function createUiStateStore(...args) {
          const store = originalCreateUiStateStore(...args);
          const update = store.update;
          store.update = reduce => {
            update(reduce);
            const receipt = store.read()?.entriesReceipt;
            if (receipt) window.__knowledgeEntriesReceipt = receipt;
          };
          return store;
        }`;
      await route.fulfill({ response, contentType: "text/javascript", body });
    });
    await installIssueBridgeBackend(page, { theme });
    await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

    await expect(page.locator(".surface-knowledge .knowledge-list")).toBeVisible();
    await expect(page.locator(".surface-knowledge .knowledge-list")).toHaveAttribute(
      "aria-label",
      "Cached work items",
    );
    await expect(page.locator(".surface-knowledge .kanban-board")).toHaveCount(0);
    await expect(page.locator(".surface-knowledge .kanban-column")).toHaveCount(0);
    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    await expect(page.locator(".surface-knowledge .knowledge-heading")).toHaveText(
      "Cached work items",
    );
    await expect(page.locator(".surface-knowledge .knowledge-search")).toHaveAttribute(
      "placeholder",
      "Search by number, title or meaning",
    );
    await page.locator('.surface-knowledge [data-issue-list-filter="done"]').click();
    await expect(
      page.locator(".surface-knowledge [data-queue-column='done'] .knowledge-row[data-issue-number='3094']"),
    ).toBeVisible();
    await page.locator('.surface-knowledge [data-issue-list-filter="open"]').click();
    await expect(page.getByText("Design-required work item shares Issue list")).toBeVisible();
    await expect(page.getByText("(plain)")).toHaveCount(0);
    expect(await page.evaluate(() => {
      const receipt = (window as any).__knowledgeEntriesReceipt;
      return receipt && [Object.isFrozen(receipt), Object.isFrozen(receipt.entries),
        Object.isFrozen(receipt.entries[0]), Object.isFrozen(receipt.entries[0].labels)];
    })).toEqual([true, true, true, true]);
    const surface = page.locator(".surface-knowledge");
    const row = surface.locator('[data-issue-number="3096"]');
    await row.click();
    const pane = surface.locator(".knowledge-detail-pane");
    await expect(pane).toContainText("Issue Bridge detail body");
    const search = surface.locator(".knowledge-search");
    await search.focus();
    await row.evaluate(element => element.setAttribute("data-list-retained", "true"));
    await page.evaluate(() => {
      const receipt = (window as any).__knowledgeEntriesReceipt;
      window.__issueBridgeFixtureSocket.emit({ ...receipt, selected_number: 3273 });
    });
    await expect(row).toHaveAttribute("data-list-retained", "true");
    await expect(row).toHaveClass(/selected/);
    await expect(pane).toContainText("Issue Bridge detail body");
    await expect(search).toBeFocused();
    await page.evaluate(() => {
      const receipt = (window as any).__knowledgeEntriesReceipt;
      window.__issueBridgeFixtureSocket.emit({ ...receipt, request_id: -1, entries: [
        { number: 3096, title: "Stale list must be rejected", state: "open", labels: ["bug"] },
      ] });
      // A current list refresh after the stale reply exercises the same local slots.
      window.__issueBridgeFixtureSocket.emit({ ...receipt, revision: "updated", entries: receipt.entries.map((entry: {number: number}) =>
        entry.number === 3096 ? { ...entry, title: "List survived stale response" } : entry) });
    });
    await expect(row.locator(".knowledge-row-title")).toHaveText("List survived stale response");
    await expect(surface.locator(".knowledge-row")).toHaveCount(4);
    await expect(row).toHaveClass(/selected/);
    await expect(search).toBeFocused();
    expect(errors, "zero console/page errors").toEqual([]);
    await page.screenshot({ path: info.outputPath("knowledge-list-receipt.png") });
  });

  // SPEC issue-window-sole-work-surface FR-047: the list opens on the open
  // issues; the closed ones that are already cached show under Done.
  test("closed issues wait behind the Done filter", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page);

    await page.goto(APP_URL);

    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    await expect(page.locator(".surface-knowledge [data-issue-filter]")).toHaveCount(0);
    const done = page.locator(".surface-knowledge [data-queue-column='done']");
    await expect(done).toBeHidden();
    await page.locator('.surface-knowledge [data-issue-list-filter="done"]').click();
    await expect(done.locator(".knowledge-row")).toHaveCount(1);
    await expect(done).toContainText("Closed issue hidden by default");
  });

  test("selecting an Issue row renders cached detail in the right pane", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page);

    await page.goto(APP_URL);

    await page.locator(".surface-knowledge .knowledge-row[data-issue-number='3096']").click();

    await expect(
      page.locator(".surface-knowledge .knowledge-detail-pane"),
    ).toContainText("Issue Bridge detail body");
    await expect(
      page.locator(".surface-knowledge .knowledge-detail-pane"),
    ).toContainText("Launch agent");
  });

  test("Issue auto refresh reads only changed visible cache revisions (#5394)", async ({
    page,
  }, info) => {
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(error.message));
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!base) await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, {
      errorOnForcedRefresh: true,
      triggerAutoRefreshOnce: true,
      theme: info.project.name.includes("light") ? "light" : "dark",
    });

    await page.goto(base ? new URL(new URL(APP_URL).pathname, base).toString() : APP_URL);

    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    await page.locator(".surface-knowledge .knowledge-row[data-issue-number='3095']").click();
    await expect(
      page.locator(".surface-knowledge .knowledge-detail-pane"),
    ).toContainText("Issue #3095");
    await page.waitForFunction(
      () => typeof window.__triggerKnowledgeAutoRefresh === "function",
    );
    const counts = () => page.evaluate(() => ({
      loads: window.__knowledgeLoadMessages.filter(message => message.kind === "load_knowledge_bridge").length,
      probes: window.__knowledgeLoadMessages.filter(message => message.kind === "check_knowledge_revision").length,
    }));
    const initial = await counts();
    const settle = () => page.evaluate(() => new Promise(resolve =>
      requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const row = await page.locator(".knowledge-row").first().elementHandle();
    for (let tick = 0; tick < 3; tick++) {
      await page.evaluate(() => window.__triggerKnowledgeAutoRefresh());
      await expect.poll(async () => (await counts()).probes).toBe(initial.probes + tick + 1);
      await settle();
    }
    expect((await counts()).loads).toBe(initial.loads);
    expect(await row!.evaluate(node => node.isConnected)).toBe(true);

    // Repeated hidden ticks perform neither probes nor list loads. A changed
    // revision is consumed once on restoration through the real receive path.
    for (const mode of ["hidden", "rail", "document"]) {
      if (mode === "rail") await page.locator('.op-rail__surface[data-surface="settings"]').click();
      else await page.evaluate(mode => window.__setKnowledgeVisibility(mode, false), mode);
      await settle();
      const before = await counts();
      await page.evaluate(() => {
        window.__issueCacheRevision += "-changed";
        for (let tick = 0; tick < 3; tick++) window.__triggerKnowledgeAutoRefresh();
      });
      expect(await counts()).toEqual(before);
      if (mode === "rail") await page.locator('.op-rail__surface[data-surface="issues"]').click();
      else await page.evaluate(mode => window.__setKnowledgeVisibility(mode, true), mode);
      await expect.poll(async () => (await counts()).loads).toBe(before.loads + 1);
      await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      expect((await counts()).loads).toBe(before.loads + 1);
    }

    // SPEC #3885 T-032: the Issue window has no status row; nothing turns red.
    await expect(page.locator(".surface-knowledge .knowledge-status")).toHaveCount(0);
    await expect(
      page.locator(".surface-knowledge [data-action='refresh-knowledge']"),
    ).not.toHaveAttribute("title", /error|failed/i);
    const refreshFlags = await page.evaluate(() =>
      window.__knowledgeLoadMessages
        .filter((message) => message.kind === "load_knowledge_bridge")
        .map((message) => message.refresh),
    );
    expect(refreshFlags).not.toContain(true);
    await expect(page.locator("html")).toHaveAttribute("data-theme", info.project.name.includes("light") ? "light" : "dark");
    expect(errors, "zero console/page errors").toEqual([]);
    await page.screenshot({ path: info.outputPath("knowledge-auto-refresh.png") });
  });

  test("requests cached issues when a stale detail exists but the list is empty", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, { staleDetailBeforeWorkspace: true });

    await page.goto(APP_URL);

    await expect(page.locator(".surface-knowledge .knowledge-list")).toBeVisible();
    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
  });

  test("manual refresh recovers after an empty cache load deadline", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, {
      ignoreFirstLoad: true,
      theme: testInfo.project.name.includes("light") ? "light" : "dark",
    });
    await page.clock.install();

    await page.goto(APP_URL);

    const refresh = page.locator(
      ".surface-knowledge [data-action='refresh-knowledge']",
    );
    await expect(refresh).toBeEnabled();
    // Issue #5413: a pending read owns the load until the bounded deadline.
    // Manual retry is available after that deadline, without overlapping reads.
    await page.clock.runFor(5100);
    await page.clock.fastForward(55_000);
    await expect(page.getByRole("button", { name: /^Issue load failed/ })).toBeVisible();
    await refresh.click();

    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    await expect(page.getByRole("button", { name: /^Issue load failed/ })).toHaveCount(0);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // Issue #4366 AC-6 / AC-6b: a provider hold never rewrites the saved Agent
  // settings line; the launch target and its reason render on their own line
  // and disappear when the hold clears.
  test("keeps the saved agent settings and shows the held fallback on its own line", async ({
    page,
  }, testInfo) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, { theme });
    await page.goto(APP_URL);

    const issueSurface = page.locator(".surface-knowledge");
    await expect(issueSurface).toBeVisible();
    // SPEC #3885 T-032: the settings and held-fallback lines are the two lines
    // of the ⚙ tooltip.
    const gear = issueSurface.locator('.knowledge-monitor-bar [data-action="monitor-settings"]');
    const saved = {
      enabled: true,
      state: "active",
      queue_len: 2,
      active_count: 1,
      max_active_agents: 1,
      total_candidates: 2,
      launch_profile_source: "saved",
      launch_profile_summary: "codex / gpt-5 / high",
    };

    await page.evaluate((status) => {
      window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status });
    }, {
      ...saved,
      effective_launch_profile: {
        index: 1,
        agent_id: "claude",
        summary: "claude / opus / high",
        reason:
          "codex refused: usage limit reached; held until 2026-09-21T08:41:00Z",
      },
    });
    await expect(gear).toHaveAttribute(
      "title",
      [
        "Agent settings Saved: codex / gpt-5 / high",
        "Launching with claude / opus / high (codex refused: usage limit reached; held until 2026-09-21T08:41:00Z)",
      ].join("\n"),
    );

    // #4908: unknown resets expose no candidate, without a probe timer.
    await page.evaluate((status) => {
      window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status });
    }, {
      ...saved,
      effective_launch_profile: {
        reason: "codex refused: usage limit reached; reset unknown",
      },
      needs_human_fleet: {
        kind: "launch_candidates_exhausted",
        reason: "Every launch candidate provider refused; every reset is unknown",
      },
    });
    await expect(gear).toHaveAttribute("title", /No launch candidate.*reset unknown/);
    await expect(gear).not.toHaveAttribute("title", /9999|re-verification/);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await testInfo.attach(`quota-${theme}`, {
      body: await issueSurface.screenshot(), contentType: "image/png",
    });

    await page.evaluate((status) => {
      window.__issueBridgeFixtureSocket.emit({ kind: "issue_monitor_status", status });
    }, saved);
    await expect(gear).toHaveAttribute("title", "Agent settings Saved: codex / gpt-5 / high");

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("projects monitor state and controls through the canonical Issue surface", async ({
    page,
  }, testInfo) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    const liveBase = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!liveBase) await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, { theme });

    await page.goto(liveBase ? new URL("p/0123456789abcdef", liveBase).href : APP_URL);

    const issueSurface = page.locator(".surface-knowledge");
    await expect(issueSurface).toBeVisible();
    await expect(page.locator(".surface-issue-monitor")).toHaveCount(0);
    await expect(
      issueSurface.locator('[data-issue-number="3273"] .knowledge-row-badge'),
    ).toHaveText("Queued");
    await expect(issueSurface.locator('[data-issue-number="3273"]')).toContainText(
      "Queue 1",
    );
    await expect(
      issueSurface.locator('[data-issue-number="3096"] .knowledge-row-badge'),
    ).toHaveText("Needs your attention");
    await expect(
      issueSurface.locator('[data-issue-number="3097"] .knowledge-row-badge'),
    ).toHaveText("Needs triage");
    await expect(issueSurface.locator('[data-issue-number="3097"]')).toContainText(
      "untrusted external Issue; PM triage required; use a separate curated execution owner",
    );
    await expect(issueSurface.locator("button button")).toHaveCount(0);
    await expect(issueSurface.locator('.knowledge-monitor-bar [data-metric="queue"]')).toHaveText(
      "Queue 3",
    );
    await expect(issueSurface.locator('.knowledge-monitor-bar [data-metric="active"]')).toHaveText(
      "Active —",
    );
    await expect(issueSurface.locator('[data-queue-column="active"] .knowledge-row')).toHaveCount(0);
    await expect(issueSurface.locator('[data-metric="active"]')).toHaveAttribute(
      "aria-description", /Issues agent capacity: 1\/2/,
    );

    const launchNow = issueSurface.locator('[data-issue-number="3273"] [data-action="launch-now"]');
    await expect(launchNow).toHaveAccessibleName("Launch now Issue #3273");
    const monitorStatus = issueSurface.locator(".knowledge-monitor-pill");
    const capacity = issueSurface.locator('[data-metric="capacity"]');
    await expect(monitorStatus).toHaveText("Stopped");
    await expect(capacity).toHaveText("1 of 2");
    const launchCursor = await page.evaluate(() => window.__knowledgeLoadMessages.length);
    await launchNow.click();
    const launchControls = await page.evaluate(cursor => window.__knowledgeLoadMessages.slice(cursor)
      .filter(message => /^(open_issue_monitor|set_issue_monitor_|issue_monitor_|reorder_issue_monitor_)/.test(message.kind)), launchCursor);
    expect(launchControls, "Launch now targets one issue without opening or starting Issues").toEqual([
      { kind: "issue_monitor_launch_now", issue_number: 3273, linked_issue_kind: "spec" },
    ]);
    await expect(monitorStatus).toHaveText("Stopped");
    await expect(capacity).toHaveText("1 of 2");
    // SPEC #3885 AC-5: queue reordering lives in the row's overflow menu.
    const menu3095 = issueSurface.locator('[data-issue-number="3095"] .knowledge-row-menu');
    await menu3095.locator("summary").click();
    await menu3095.locator('[data-action="move-up"]').click();
    await expect(
      issueSurface.locator('[data-issue-number="3095"] .knowledge-row-menu'),
    ).not.toHaveAttribute("open", "");
    for (const selector of [
      ".knowledge-monitor-max-active", ".knowledge-monitor-labels", ".knowledge-monitor-pool",
      '[data-action="monitor-auto-apply"]',
      '[data-action="monitor-capacity-auto"]',
    ]) await expect(issueSurface.locator(selector)).toHaveCount(0);
    await expect(issueSurface.getByRole("switch", { name: "Autonomous mode", exact: true })).toBeVisible();
    // Issue #7728 AC-2: Issues has no own Start/Stop; it follows the project stop/start.
    await expect(issueSurface.locator('[data-action="monitor-toggle"]')).toHaveCount(0);
    // Issue #3561: the Autonomous control is a WAI-ARIA switch that shows the
    // server state only. A click sends the request and nothing moves until an
    // issue_monitor_status confirms it; the fixture stays silent on purpose.
    const autonomous = issueSurface.locator('[data-action="monitor-autonomous"]');
    const autonomousState = autonomous.locator(".knowledge-monitor-switch__state");
    const autonomousTrack = autonomous.locator(".knowledge-monitor-switch__track");
    await expect(autonomous).toHaveAttribute("role", "switch");
    await expect(autonomous).toHaveAttribute("aria-label", "Autonomous mode");
    await expect(autonomous).toHaveAttribute("aria-checked", "false");
    await expect(autonomousState).toHaveText("Off");
    const offTrackColor = await autonomousTrack.evaluate(
      (element) => getComputedStyle(element).backgroundColor,
    );
    await autonomous.click();
    await expect(autonomous).toHaveAttribute("aria-checked", "false");
    await expect(autonomousState).toHaveText("Off");
    await page.evaluate(() => {
      window.__issueBridgeFixtureSocket.emit({
        kind: "issue_monitor_status",
        status: {
          enabled: false,
          state: "disabled",
          queue_len: 3,
          active_count: 1,
          max_active_agents: 4,
          total_candidates: 5,
          autonomous_mode: true,
          launch_profile_source: "saved",
          launch_profile_summary: "codex / host",
        },
      });
    });
    await expect(autonomous).toHaveAttribute("aria-checked", "true");
    await expect(issueSurface.locator('[data-metric="active"]')).toHaveText("Active —");
    await expect(issueSurface.locator('[data-metric="active"]')).toHaveAttribute(
      "aria-description", /Issues agent capacity: 1\/4/,
    );
    await expect(autonomousState).toHaveText("On");
    // The track color animates (motion-fast transition), so poll until the
    // computed value has left the Off color instead of sampling once.
    await expect(autonomousTrack).not.toHaveCSS("background-color", offTrackColor);
    const gear = issueSurface.getByRole("button", { name: "Issues settings", exact: true });
    await expect(gear).toHaveText("⚙ Issues settings");
    await gear.click();
    const executionSettings = page.locator('.workspace-window[data-preset="settings"] [data-settings-panel="issues"]');
    await expect(executionSettings).toBeVisible();
    await expect(executionSettings.locator(".issue-bridge-root")).toHaveCount(0);
    await page.locator('.op-rail__surface[data-surface="issues"]').click();
    // SPEC #3885 T-033: quick register lives in the "+ New" popover.
    await issueSurface.locator('[data-action="issue-new"]').click();
    const popover = page.locator(".modal-backdrop.issue-new-popover.open .modal-shell");
    await expect(popover).toBeVisible();
    await popover.locator('[data-role="issue-new-title"]').fill(
      "Investigate flaky release gate",
    );
    await popover.locator('[data-action="issue-new-register-launch"]').click();
    await expect(popover).toHaveCount(0);

    const messages = await page.evaluate(() => window.__knowledgeLoadMessages);
    expect(messages).toContainEqual({
      kind: "issue_monitor_launch_now",
      issue_number: 3273,
      linked_issue_kind: "spec",
    });
    // SPEC #4499 T-303: queue order moves through issue.monitor.queue.move.
    expect(messages).toContainEqual({
      kind: "issue_monitor_queue_move",
      issue_number: 3095,
      position: 0,
    });
    expect(messages.some(message => message.kind === "set_issue_monitor_enabled")).toBe(false);
    expect(messages).toContainEqual({
      kind: "set_issue_monitor_autonomous_mode",
      enabled: true,
    });
    // AC44–45: the gear reaches the independent configuration-only Settings host.
    await expect(page.locator('.workspace-window[data-preset="settings"]')).toHaveCount(1);
    await expect(page.locator('.workspace-window[data-preset="settings"] [data-settings-tab="issues"]')).toHaveAttribute("aria-selected", "true");
    expect(messages.filter(message => message.kind === "create_window")).toEqual([]);
    expect(messages).toContainEqual({
      kind: "quick_register_issue",
      title: "Investigate flaky release gate",
      launch: true,
    });
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  // Issue #3628 (AC-3/AC-5): the 2026-08-17 outage. A row whose launch died had
  // no GUI recovery — only Launch Now, which opens the wizard — and the fleet
  // running nothing at all showed up nowhere, because `last_error` was already
  // occupied by one of the per-issue failures.
  test("offers a requeue on a failed row and shows a fleet outage", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, { blackedOutFleet: true });

    await page.goto(APP_URL);

    const issueSurface = page.locator(".surface-knowledge");
    await expect(
      issueSurface.locator('[data-issue-number="3098"] .knowledge-row-badge'),
    ).toHaveText("Agent failed");

    // Issue #5284: the outage pill links to the center item and outranks
    // whichever per-issue launch first occupied `last_error`.
    await expect(issueSurface.locator(".knowledge-monitor-blackout")).toHaveCount(0);
    const pill = issueSurface.locator(".knowledge-monitor-pill");
    await expect(pill).toHaveText("⚠ Error");
    await expect(pill).toHaveAttribute("title", "Details in notifications");
    await expect(pill).toHaveAttribute("data-notification-key", "issue-monitor:agent_blackout");
    await issueSurface.locator('[data-action="monitor-diagnostics"]').click();
    const outage = page.locator('.notification-center__item[data-error-key="issue-monitor:agent_blackout"]');
    await expect(outage).toBeFocused();
    await expect(outage).toContainText("the fleet has been down since");
    await page.locator("#op-notifications-button").click();
    await expect(issueSurface.locator(".knowledge-monitor-error")).toHaveCount(
      0,
    );

    // A queued row has no failure hold to release, so it must not offer the
    // recovery — a button that cannot change anything is worse than none.
    await expect(
      issueSurface.locator(
        '[data-issue-number="3273"] [data-action="requeue-issue"]',
      ),
    ).toHaveCount(0);

    await issueSurface
      .locator('[data-issue-number="3098"] [data-action="requeue-issue"]')
      .click();

    const messages = await page.evaluate(() => window.__knowledgeLoadMessages);
    expect(messages).toContainEqual({
      kind: "issue_monitor_requeue",
      issue_number: 3098,
    });
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  // SPEC #3885 Phase 5 (Issue #4559, T-032..T-035 / AC-23..AC-25): two
  // toolbar bands, the "+ New" popover on the shared modal primitive, the ⚠
  // monitor pill, and the detail pane order with its state action band.
  test("lays the Issue window out as status/actions/filters, a + New popover and an AC-first detail pane", async ({
    page,
  }, testInfo) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page);
    await page.goto(APP_URL);

    const issueSurface = page.locator(".surface-knowledge");
    const root = issueSurface.locator(".issue-bridge-root");
    await expect(issueSurface.locator(".knowledge-row")).toHaveCount(4);

    // AC-23: exactly two bands; the removed rows are not in the DOM.
    await expect(root.locator(":scope > .workspace-toolbar")).toHaveCount(1);
    await expect(root.locator(":scope > .knowledge-monitor-bar")).toHaveCount(1);
    for (const gone of [
      ".knowledge-monitor-panel",
      ".knowledge-monitor-summary",
      ".knowledge-monitor-quick",
      ".knowledge-monitor-blackout",
      ".knowledge-status",
    ]) {
      await expect(issueSurface.locator(gone)).toHaveCount(0);
    }
    await expect(
      issueSurface.locator("[data-action='refresh-knowledge']"),
    ).toHaveAttribute("title", /\d+ cached · Refreshed \d{2}:\d{2}/);
    const bar = issueSurface.locator(".knowledge-monitor-bar");
    await page.evaluate(() => {
      window.__issueBridgeFixtureSocket.emit({
        kind: "issue_monitor_status",
        status: {
          enabled: true,
          state: "active",
          queue_len: 3,
          active_count: 1,
          max_active_agents: 2,
          launch_profile_source: "saved",
          launch_profile_summary: "codex / host",
        },
      });
    });
    await expect(bar.locator(".knowledge-monitor-pill")).toHaveText("Running");
    await expect(bar.locator('[data-action="monitor-settings"]')).toHaveAttribute(
      "title",
      "Agent settings Saved: codex / host",
    );
    await expect(bar.locator('[data-action="monitor-setup"]')).toBeHidden();
    const barBox = await bar.boundingBox();
    const toolbarBox = await root.locator(":scope > .workspace-toolbar").boundingBox();
    expect(barBox!.y + barBox!.height).toBeLessThanOrEqual(toolbarBox!.y);

    // AC-25: the detail pane order and the queue action band.
    await issueSurface.locator('.knowledge-row[data-issue-number="3095"]').click();
    const pane = issueSurface.locator(".knowledge-detail-pane");
    await expect(pane.locator(".issue-detail-id")).toContainText("#3095");
    await expect(pane.locator(".issue-detail-status .knowledge-row-badge")).toHaveText(
      await issueSurface
        .locator('.knowledge-row[data-issue-number="3095"] .knowledge-row-badge')
        .textContent() ?? "",
    );
    const band = pane.locator(".issue-detail-actions");
    await expect(band).toHaveAttribute("data-phase", "queue");
    await expect(band.locator(":scope > [data-action]")).toHaveText(["Launch now", "Move to top"]);
    const sections = pane.locator(".issue-detail-body details.knowledge-section");
    await expect(sections.first()).toHaveAttribute("open", "");
    await expect(sections.nth(1)).not.toHaveAttribute("open", "");
    await band.locator('[data-action="move-to-top"]').click();

    // Issue #8630: local queue priority and sessions remain, with no label toggle.
    const operations = pane.locator(".issue-detail-operations");
    await expect(operations).toHaveAttribute("aria-label", "Issue #3095 operations");
    const priority = operations.locator('[data-operation="priority"]');
    await expect(priority).toContainText(/Position \d+ of \d+ in the launch queue/);
    await expect(priority.locator("[data-action]")).toHaveText(["Move to top", "↑ Move up", "↓ Move down"]);
    await expect(operations.locator('[data-operation="autonomous"]')).toHaveCount(0);
    const sessionsRow = operations.locator('[data-operation="sessions"]');
    await expect(sessionsRow).toContainText("No current session · No past sessions");
    const operationBox = await priority.boundingBox();
    const paneBox = await pane.boundingBox();
    expect(operationBox!.x + operationBox!.width).toBeLessThanOrEqual(paneBox!.x + paneBox!.width + 1);

    await issueSurface.locator('.knowledge-row[data-issue-number="3273"]').click();
    const gauge = pane.locator('.issue-detail-ac [role="progressbar"]');
    await expect(gauge).toHaveAttribute("aria-valuenow", "1");
    await expect(gauge).toHaveAttribute("aria-valuemax", "3");
    await expect(pane.locator(".issue-detail-ac-count")).toHaveText("1 / 3");
    const checklist = pane.locator(".issue-detail-ac-list").first();
    expect(await checklist.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    const rows = checklist.locator(".issue-detail-ac-text");
    await expect(rows.nth(0)).toHaveText("example");
    await expect(rows.nth(1).locator("strong")).toHaveText("actual");
    await expect(checklist.locator("code")).toHaveText("WINDOWS_PROCESS_TREE_FIXTURE_BUDGET".repeat(4));
    await expect(checklist).not.toContainText("**");
    await expect(checklist).not.toContainText("`");
    await checklist.screenshot({ path: test.info().outputPath("ac-markdown.png") });
    const order = await pane.evaluate((node) =>
      [
        ".issue-detail-id",
        ".knowledge-detail-title",
        ".issue-detail-status",
        ".issue-detail-actions",
        ".issue-detail-ac",
        ".issue-detail-body",
      ].map((selector) => {
        const all = [...node.querySelectorAll("*")];
        return all.indexOf(node.querySelector(selector));
      }),
    );
    expect(order.every((position) => position >= 0)).toBe(true);
    expect(order).toEqual([...order].sort((left, right) => left - right));

    // AC-24: "+ New" is a .modal-* dialog; Register sends the title and closes.
    await issueSurface.locator('[data-action="issue-new"]').click();
    const dialog = page.locator(".modal-backdrop.issue-new-popover.open .modal-shell");
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAttribute("role", "dialog");
    await expect(dialog).toHaveAttribute("aria-modal", "true");
    await expect(dialog.locator('[data-role="issue-new-title"]')).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await issueSurface.locator('[data-action="issue-new"]').click();
    await dialog.locator('[data-role="issue-new-title"]').fill("Ship the popover");
    // Issue #7729 AC-1: auto-merge is the PR-side mark, not a registration option.
    await expect(dialog.locator('input[type="checkbox"]')).toHaveCount(0);
    await expect(dialog).not.toContainText(/auto-merge/i);
    await dialog.locator('[data-action="issue-new-register"]').click();
    await expect(dialog).toHaveCount(0);

    // AC-24: an error turns the pill ⚠ and adds no row to the toolbar.
    const rootChildren = await root.evaluate((node) => node.childElementCount);
    await page.evaluate(() => {
      window.__issueBridgeFixtureSocket.emit({
        kind: "issue_monitor_status",
        status: {
          enabled: true,
          state: "error",
          queue_len: 3,
          active_count: 1,
          max_active_agents: 2,
          last_error: "issue #3785: scan failed\nsecond line",
          launch_profile_source: "saved",
          launch_profile_summary: "codex / host",
        },
      });
    });
    await expect(bar.locator(".knowledge-monitor-pill")).toHaveText("⚠ Error");
    await expect(bar.locator(".knowledge-monitor-pill")).toHaveAttribute(
      "title",
      "Details in notifications",
    );
    await bar.locator('[data-action="monitor-diagnostics"]').click();
    const errorNotice = page.locator('.notification-center__item[data-error-key^="issue-monitor:"]').filter({ hasText: "issue #3785: scan failed" });
    await expect(errorNotice).toBeFocused();
    await expect(errorNotice).toContainText("issue #3785: scan failed");
    await page.locator("#op-notifications-button").click();
    expect(await root.evaluate((node) => node.childElementCount)).toBe(rootChildren);

    const messages = await page.evaluate(() => window.__knowledgeLoadMessages);
    // SPEC #4499 T-303: queue order moves through issue.monitor.queue.move.
    expect(messages).toContainEqual({
      kind: "issue_monitor_queue_move",
      issue_number: 3095,
      position: 0,
    });
    expect(messages).toContainEqual({
      kind: "quick_register_issue",
      title: "Ship the popover",
      launch: false,
    });
    // A registration that failed gives the title back.
    await page.evaluate(() => window.__issueBridgeFixtureSocket.emit({
      kind: "issue_monitor_toast", level: "error", message: "The Issue could not be registered.", issue_number: null,
    }));
    await issueSurface.locator('[data-action="issue-new"]').press("Enter");
    await expect(dialog.locator('[data-role="issue-new-title"]')).toHaveValue("Ship the popover");
    await page.screenshot({ path: testInfo.outputPath("issue-title-returned.png") });
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("renders a backend-normalized restored Issues in Issues", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    await installEmbeddedRoutes(page);
    // Persistence normalization is covered by the Rust backend tests. The
    // browser receives the canonical Issue preset with the durable old id.
    const restoredWindowId = "tab-issue::issue-monitor-legacy";
    await installIssueBridgeBackend(page, { windowId: restoredWindowId });

    await page.goto(APP_URL);

    const issues = page.locator(`.workspace-window[data-id="${restoredWindowId}"]`);
    await expect(issues).toHaveAttribute("data-preset", "issue");
    await expect(page.locator('.workspace-window[data-preset="settings"]')).toHaveCount(1);
    await expect(page.locator('.workspace-window[data-preset="issue"]')).toHaveCount(1);
    await expect(page.locator('.workspace-window[data-preset="issue_monitor"]')).toHaveCount(0);
    await expect(page.locator(".surface-knowledge")).toBeVisible();
    await expect(page.locator(".surface-issue-monitor")).toHaveCount(0);
    await expect(page.locator(".surface-knowledge .knowledge-heading")).toHaveText(
      "Cached work items",
    );
    await expect(page.locator(".surface-knowledge .knowledge-row")).toHaveCount(4);
    await issues.locator('.knowledge-row[data-issue-number="3095"] .knowledge-row-select').click();
    await expect(issues.locator(".knowledge-detail-pane")).toContainText("Issue Bridge detail body");
    expect(await page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "select_knowledge_bridge_entry").at(-1)))
      .toMatchObject({ id: restoredWindowId, knowledge_kind: "issue", number: 3095 });
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});

test.describe("Issue Related Work Resume", () => {
  test.use({
    deviceScaleFactor: 1,
    viewport: { width: 1440, height: 900 },
  });

  test("Resume list receipt preserves immutable candidates, correlation, and focus", async ({ page }, info) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", message => { if (message.type() === "error") consoleErrors.push(message.text()); });
    page.on("pageerror", error => pageErrors.push(String(error)));
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const liveBase = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!liveBase) await installEmbeddedRoutes(page);
    await page.route("**/workspace-resume-picker-modal.js", async route => {
      // Canonical headed runs instrument the actual checkout-served module.
      const response = liveBase ? await route.fetch() : undefined;
      const source = response ? await response.text()
        : readFileSync("crates/gwt/web/workspace-resume-picker-modal.js", "utf8");
      const anchor = "export function createWorkspaceResumePickerController(";
      expect(source).toContain(anchor);
      const body = source.replace(anchor, "function originalWorkspaceResumePickerController(") + `
        export function createWorkspaceResumePickerController(...args) {
          const controller = originalWorkspaceResumePickerController(...args);
          window.__resumeListController = controller;
          window.__resumeListReceipts = [];
          const receive = controller.handleAgentsList;
          controller.handleAgentsList = event => {
            window.__resumeListReceipts.push(event);
            return receive(event);
          };
          return controller;
        }`;
      await route.fulfill({ response, contentType: "text/javascript", body });
    });
    await installIssueBridgeBackend(page, { includeRelatedWork: true, theme });
    await page.goto(liveBase ? new URL("p/0123456789abcdef", liveBase).href : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect.poll(() => page.evaluate(() => Boolean((window as any).__resumeListController))).toBe(true);
    // The production picker remains dormant; only this fixture opens it.
    const operationId = await page.evaluate(() =>
      (window as any).__resumeListController.open("resume-list-workspace"));
    const list = {
      kind: "workspace_resumable_agents", workspace_id: "resume-list-workspace", operation_id: operationId,
      agents: [{ session_id: "resume-list-session", agent_id: "codex", display_name: "Fixture Resume",
        resume_kind: "conversation", metadata: { source: "original" } }],
    };
    await page.evaluate(payload => {
      (window as any).__resumeListOriginal = payload;
      window.__issueBridgeFixtureSocket.emit(payload);
    }, list);
    const modal = page.locator("#workspace-resume-picker-modal");
    const row = modal.locator('.workspace-resume-picker-row[data-session-id="resume-list-session"]');
    await expect(row.locator(".workspace-resume-picker-row-name")).toHaveText("Fixture Resume");
    await row.focus();
    const originalRow = await row.elementHandle();
    await page.evaluate(() => {
      const payload = (window as any).__resumeListOriginal;
      payload.agents[0].display_name = "Updated Resume";
      window.__issueBridgeFixtureSocket.emit(payload);
    });
    await expect(row.locator(".workspace-resume-picker-row-name")).toHaveText("Updated Resume");
    await expect(row).toBeFocused();
    expect(await row.evaluate((current, original) => current === original, originalRow)).toBe(true);
    expect(await page.evaluate(() => {
      const original = (window as any).__resumeListOriginal;
      const receipts = (window as any).__resumeListReceipts;
      const receipt = receipts.at(-1);
      return [receipt, receipt.agents, receipt.agents[0], receipt.agents[0].metadata].every(Object.isFrozen)
        && receipt !== original && receipt.agents !== original.agents
        && receipt.agents[0] !== original.agents[0]
        && receipt.agents[0].metadata !== original.agents[0].metadata
        && receipts[0] !== receipt && receipts[0].agents[0].display_name === "Fixture Resume";
    })).toBe(true);
    await page.evaluate(() => {
      const original = (window as any).__resumeListOriginal;
      original.agents[0].display_name = "Mutated caller";
      original.agents[0].metadata.source = "mutated";
      (window as any).__resumeListController.render();
    });
    await expect(row.locator(".workspace-resume-picker-row-name")).toHaveText("Updated Resume");
    expect(await page.evaluate(() => (window as any).__resumeListReceipts.at(-1).agents[0].metadata.source)).toBe("original");
    const emitAndFlush = async (events: object[]) => {
      const processed = page.waitForEvent("dialog");
      await page.evaluate(events => {
        for (const event of events) window.__issueBridgeFixtureSocket.emit(event);
        window.__issueBridgeFixtureSocket.emit({ kind: "ui_trace_error", message: "Resume list processed" });
      }, events);
      const dialog = await processed;
      expect(dialog.message()).toBe("UI trace error: Resume list processed");
      await dialog.dismiss();
    };
    await emitAndFlush([{ ...list, workspace_id: "stale-workspace" }, { ...list, operation_id: "stale-operation" }]);
    await expect(row.locator(".workspace-resume-picker-row-name")).toHaveText("Updated Resume");
    const screenshot = info.outputPath("resume-list-receipt.png");
    await page.screenshot({ path: screenshot });
    await info.attach("resume-list-receipt", { path: screenshot, contentType: "image/png" });
    await modal.locator(".workspace-resume-picker-cancel").click();
    await emitAndFlush([list]);
    await expect(modal).toHaveAttribute("aria-hidden", "true");
    await expect(row).toHaveCount(0);
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("correlates one real click, ignores stale error, and visibly recovers from the exact error", async ({
    page,
  }, testInfo) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    const liveBase = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!liveBase) await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, {
      includeRelatedWork: true,
      theme,
    });
    await page.goto(liveBase ? new URL("p/0123456789abcdef", liveBase).href : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

    await page
      .locator(".surface-knowledge .knowledge-row[data-issue-number='3096']")
      .click();
    const resume = page.locator(
      '.surface-knowledge [data-action="resume-related-session"]'
        + '[data-session-id="related-gwt-session"]'
        + '[data-agent-session-id="related-conversation"]',
    );
    await expect(resume).toBeVisible();

    await resume.click();
    await expect(resume).toBeDisabled();
    await expect(resume).toHaveText("Resuming...");
    await expect(resume).toHaveClass(/is-pending/);

    const first = await page.evaluate(() => {
      const messages = window.__knowledgeLoadMessages.filter(
        (message) => message.kind === "resume_workspace_agent",
      );
      return messages[0];
    });
    expect(first).toBeTruthy();
    expect(Object.keys(first).sort()).toEqual([
      "agent_session_id",
      "kind",
      "operation_id",
      "session_id",
    ]);
    expect(first.operation_id).toEqual(expect.stringMatching(/^resume-/));
    expect(first.operation_id).not.toBe("");
    expect(first.session_id).toBe("related-gwt-session");
    expect(first.agent_session_id).toBe("related-conversation");

    // Bypass the native disabled guard once so the shared pending controller
    // must also reject a duplicate event for the same Session.
    await resume.dispatchEvent("click");
    await expect.poll(() => page.evaluate(() =>
      window.__knowledgeLoadMessages.filter(
        (message) => message.kind === "resume_workspace_agent",
      ).length,
    )).toBe(1);

    const emitOutcome = async (kind: string, operationId: string, message = "Duplicate Resume failure must stay invisible") => {
      const processed = page.waitForEvent("dialog");
      await page.evaluate(({ kind, operationId, message }) => {
        window.__issueBridgeFixtureSocket.emit({
          kind, operation_id: operationId, session_id: "related-gwt-session", message,
        });
        // Both kinds retain FIFO order through the socket dispatcher. Seeing
        // this later dialog proves the outcome ran before negative assertions.
        window.__issueBridgeFixtureSocket.emit({
          kind: "ui_trace_error", message: "Resume outcome processed",
        });
      }, { kind, operationId, message });
      const dialog = await processed;
      expect(dialog.message()).toBe("UI trace error: Resume outcome processed");
      await dialog.dismiss();
    };
    await emitOutcome("workspace_resume_agent_error", `${first.operation_id}-stale`,
      "Stale Resume failure must stay invisible");
    await expect(resume).toBeDisabled();
    await expect(resume).toHaveText("Resuming...");
    await expect(
      page.locator('.toast-alerts__item[data-level="error"]').filter({
        hasText: "Stale Resume failure must stay invisible",
      }),
    ).toHaveCount(0);

    const loadCountBeforeError = await page.evaluate(() =>
      window.__knowledgeLoadMessages.filter(
        (message) => message.kind === "load_knowledge_bridge",
      ).length,
    );
    await page.evaluate(() => {
      const request = window.__knowledgeLoadMessages.find(
        (message) => message.kind === "resume_workspace_agent",
      );
      window.__issueBridgeFixtureSocket.emit({
        kind: "workspace_resume_agent_error",
        operation_id: request.operation_id,
        session_id: request.session_id,
        message: '<img src=x onerror="window.__resumeToastXss=true">Fixture backend rejected Related Work Resume',
      });
    });

    await expect(resume).toBeEnabled();
    await expect(resume).toHaveText("Resume");
    await expect(resume).not.toHaveClass(/is-pending/);
    await expect(page.locator("#workspace-resume-picker-modal")).toHaveAttribute(
      "aria-hidden",
      "true",
    );
    const errorToast = page
      .locator('.toast-alerts__item[data-level="error"]')
      .filter({ hasText: "Fixture backend rejected Related Work Resume" });
    await expect(errorToast).toBeVisible();
    await expect(errorToast.locator(".toast-alerts__dismiss")).toBeVisible();
    await expect(errorToast).toContainText(
      '<img src=x onerror="window.__resumeToastXss=true">Fixture backend rejected Related Work Resume',
    );
    await expect(errorToast.locator("img, script")).toHaveCount(0);
    expect(await page.evaluate(() => window.__resumeToastXss === true)).toBe(false);

    await expect.poll(() => page.evaluate(() =>
      window.__knowledgeLoadMessages.filter(
        (message) => message.kind === "load_knowledge_bridge",
      ).length,
    )).toBeGreaterThan(loadCountBeforeError);
    const latestLoad = await page.evaluate(() =>
      window.__knowledgeLoadMessages.filter(
        (message) => message.kind === "load_knowledge_bridge",
      ).at(-1),
    );
    expect(latestLoad.refresh).toBe(false);

    await errorToast.locator(".toast-alerts__dismiss").click();
    await expect(errorToast).toHaveCount(0);
    await resume.click();
    await expect.poll(() => page.evaluate(() =>
      window.__knowledgeLoadMessages.filter(
        (message) => message.kind === "resume_workspace_agent",
      ).length,
    )).toBe(2);
    const operations = await page.evaluate(() =>
      window.__knowledgeLoadMessages
        .filter((message) => message.kind === "resume_workspace_agent")
        .map((message) => message.operation_id),
    );
    expect(operations[1]).toEqual(expect.stringMatching(/^resume-/));
    expect(operations[1]).not.toBe(operations[0]);

    await emitOutcome("workspace_resume_agent_started", operations[0]);
    await expect(resume).toBeDisabled();
    await expect(resume).toHaveText("Resuming...");
    await resume.scrollIntoViewIfNeeded();
    await page.screenshot({ path: testInfo.outputPath("resume-pending.png") });
    await emitOutcome("workspace_resume_agent_started", operations[1]);
    await expect(resume).toBeEnabled();
    await expect(resume).toHaveText("Resume");
    await expect(resume).not.toHaveClass(/is-pending/);
    await emitOutcome("workspace_resume_agent_error", operations[1]);
    await expect(page.locator('.toast-alerts__item[data-level="error"]')).toHaveCount(0);
    await resume.scrollIntoViewIfNeeded();
    await page.screenshot({ path: testInfo.outputPath("resume-settled.png") });
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("re-enables Resume when the captured 20,000ms pending timeout fires", async ({
    page,
  }, testInfo) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await installEmbeddedRoutes(page);
    await installIssueBridgeBackend(page, {
      captureLaunchPendingTimeout: true,
      includeRelatedWork: true,
      theme,
    });
    await page.goto(APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

    await page
      .locator(".surface-knowledge .knowledge-row[data-issue-number='3096']")
      .click();
    const resume = page.locator(
      '.surface-knowledge [data-action="resume-related-session"]'
        + '[data-session-id="related-gwt-session"]'
        + '[data-agent-session-id="related-conversation"]',
    );
    await expect(resume).toBeVisible();
    await resume.click();
    await expect(resume).toBeDisabled();
    await expect(resume).toHaveText("Resuming...");
    await expect.poll(() => page.evaluate(
      () => window.__launchPendingTimeoutDelays,
    )).toEqual([20_000]);

    await page.evaluate(() => window.__fireLaunchPendingTimeouts());

    await expect(resume).toBeEnabled();
    await expect(resume).toHaveText("Resume");
    await expect(resume).not.toHaveClass(/is-pending/);
    const timeoutToast = page
      .locator('.toast-alerts__item[data-level="error"]')
      .filter({ hasText: "Resume request timed out" });
    await expect(timeoutToast).toBeVisible();
    await expect(timeoutToast.locator(".toast-alerts__title")).toHaveText(
      "Launch timed out",
    );
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});

// SPEC #3170 T-955 — both the Issue preset and the SPEC preset normalize to
// the backend `issue` knowledge kind, so every selection scenario runs twice
// against the same surface contract.
const SELECTION_SURFACES = [
  {
    label: "Issue preset",
    preset: "issue",
    tabId: "tab-issue-selection",
    windowId: "issue-selection",
    windowTitle: "Issue",
  },
  {
    label: "SPEC preset",
    preset: "spec",
    tabId: "tab-spec-selection",
    windowId: "spec-selection",
    windowTitle: "SPEC Kanban",
  },
];

const SELECTION_FIRST_NUMBER = 4001;
const SELECTION_ROW_COUNT = 500;
const SELECTION_P95_BUDGET_MS = 50;

test.describe("SPEC #3170 immediate selection under delayed and reversed responses", () => {
  const errors = new WeakMap<object, string[]>();
  test.beforeEach(async ({ page }) => {
    const captured: string[] = [];
    errors.set(page, captured);
    page.on("pageerror", error => captured.push(error.message));
    page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
  });
  test.afterEach(async ({ page }) => {
    expect(errors.get(page), "zero console/page errors").toEqual([]);
  });
  test.use({
    deviceScaleFactor: 1,
    viewport: { width: 1440, height: 900 },
  });

  for (const surface of SELECTION_SURFACES) {
    test(`${surface.label}: click preview settles under the p95 budget while every detail reply lags`, async ({
      page,
    }, testInfo) => {
      const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
      if (!base) await installEmbeddedRoutes(page);
      await installKnowledgeSelectionBackend(page, {
        ...surface,
        theme: testInfo.project.name.includes("light") ? "light" : "dark",
      });

      await page.goto(base ? new URL("/p/0123456789abcdef", base).href : APP_URL);
      await expect(page.locator(`.surface-knowledge .knowledge-row[data-issue-number="${SELECTION_FIRST_NUMBER}"]`)).toBeVisible();
      const firstRow = page.locator(`.surface-knowledge .knowledge-row[data-issue-number="${SELECTION_FIRST_NUMBER}"]`);
      await expect(firstRow.locator(".issue-card-label")).toHaveCount(3);
      await expect(firstRow.locator(".issue-card-label-overflow")).toHaveText("+2");
      // Reach the 500-entry virtual list through the same visible action as an
      // operator before measuring selection, just as rowFor scrolls beforehand.
      await page.locator('.surface-knowledge [data-action="show-backlog"]').click();
      await expect(page.locator('.surface-knowledge .knowledge-virtual-spacer')).not.toHaveCount(0);
      expect(await page.locator(".surface-knowledge .knowledge-row").count()).toBeLessThan(200);

      // Distinct rows, striding across the list so consecutive clicks never
      // reuse the previous row and the stale 300 ms replies keep landing on
      // top of a newer selection.
      const measuredNumbers = [];
      for (let step = 0; step < 30; step += 1) {
        measuredNumbers.push(SELECTION_FIRST_NUMBER + ((step * 7) % SELECTION_ROW_COUNT));
      }
      const warmupNumbers = [0, 1, 2, 3, 4].map(
        (offset) => SELECTION_FIRST_NUMBER + SELECTION_ROW_COUNT - 1 - offset,
      );

      const samples = await measureKnowledgeSelectionLatency(page, {
        warmupNumbers,
        measuredNumbers,
        holdMs: 180,
        warmupHoldMs: 380,
      });

      expect(samples).toHaveLength(measuredNumbers.length);
      for (const sample of samples) {
        expect(sample.settleMs).toBeGreaterThanOrEqual(0);
        // The local preview is a synchronous transition: identity, selection
        // and the "Loading detail" placeholder are all present before the
        // click handler returns, long before the 300 ms detail reply.
        expect(sample.syncIdentity).toBe(sample.number);
        expect(sample.syncSelected).toBe(sample.number);
        expect(sample.syncLoadingPlaceholder).toBe(true);
        expect(sample.mismatchedFrames).toBe(0);
      }

      const settleTimes = samples.map((sample) => sample.settleMs);
      const stats = {
        surface: surface.label,
        project: testInfo.project.name,
        samples: settleTimes,
        min: Math.min(...settleTimes),
        median: percentile(settleTimes, 0.5),
        p95: percentile(settleTimes, 0.95),
        max: Math.max(...settleTimes),
        mismatchedFrames: samples.reduce(
          (total, sample) => total + sample.mismatchedFrames,
          0,
        ),
        observedFrames: samples.reduce((total, sample) => total + sample.frames, 0),
      };
      console.log(`[SPEC-3170] ${surface.label} selection latency`, JSON.stringify(stats));
      await testInfo.attach(
        `spec-3170-selection-latency-${surface.preset}.json`,
        { body: JSON.stringify(stats, null, 2), contentType: "application/json" },
      );

      expect(stats.mismatchedFrames).toBe(0);
      expect(stats.p95).toBeLessThan(SELECTION_P95_BUDGET_MS);
    });

    test(`${surface.label}: reversed detail completion keeps the last clicked row`, async ({
      page,
    }, testInfo) => {
      await installEmbeddedRoutes(page);
      await installKnowledgeSelectionBackend(page, {
        ...surface,
        theme: testInfo.project.name.includes("light") ? "light" : "dark",
        // The first request (row A) is answered last; row B's reply overtakes
        // it by 350 ms.
        detailDelayPlan: [400, 50],
      });

      await page.goto(APP_URL);
      await expect(page.locator(`.surface-knowledge .knowledge-row[data-issue-number="${SELECTION_FIRST_NUMBER}"]`)).toBeVisible();
      // Reach the 500-entry virtual list through the same visible action as an
      // operator before measuring selection, just as rowFor scrolls beforehand.
      await page.locator('.surface-knowledge [data-action="show-backlog"]').click();
      await expect(page.locator('.surface-knowledge .knowledge-virtual-spacer')).not.toHaveCount(0);
      expect(await page.locator(".surface-knowledge .knowledge-row").count()).toBeLessThan(200);

      const first = SELECTION_FIRST_NUMBER + 3;
      const second = SELECTION_FIRST_NUMBER + 21;
      const result = await runReversedKnowledgeSelection(page, {
        first,
        second,
        observeMs: 1100,
      });

      // B is selected before its click handler returns, so neither reply can
      // be what selected it. The time budget is a p95 over 30 selections and
      // is measured in the test above; one selection cannot be held to it.
      expect(result.secondSync).toEqual({
        identity: second,
        selected: second,
        loadingPlaceholder: true,
      });
      expect(result.finalIdentity).toBe(second);
      expect(result.finalSelected).toBe(second);
      expect(result.finalBodyHasSecond).toBe(true);
      expect(result.finalBodyHasFirst).toBe(false);
      expect(result.staleBodyFrames).toBe(0);
      expect(result.mismatchedFrames).toBe(0);
      // Both replies must have been delivered for the assertion above to mean
      // anything: B at ~50 ms and A's stale answer at ~400 ms.
      expect(result.deliveredDetails).toBe(2);
    });

    test(`${surface.label}: silent semantic retry keeps one search in flight and survives row clicks`, async ({
      page,
    }, testInfo) => {
      test.setTimeout(60_000);
      await installEmbeddedRoutes(page);
      await installKnowledgeSelectionBackend(page, {
        ...surface,
        theme: testInfo.project.name.includes("light") ? "light" : "dark",
        semanticRetry: true,
      });

      await page.goto(APP_URL);
      await expect(page.locator(`.surface-knowledge .knowledge-row[data-issue-number="${SELECTION_FIRST_NUMBER}"]`)).toBeVisible();
      expect(await page.locator(".surface-knowledge .knowledge-row").count()).toBeLessThan(200);

      await page
        .locator(".surface-knowledge .knowledge-search")
        .fill("  latency ladder  ");
      await page.waitForFunction(
        () => window.__kbFixture.searchRequests.length >= 1,
        undefined,
        { timeout: 10_000 },
      );

      // FR-099: a transient semantic failure is silent — no error, no
      // "Searching semantic index" spinner text on the Issue/SPEC surface.
      // SPEC #3885 T-032: the Issue window has no status row at all.
      await expect(page.locator(".surface-knowledge .knowledge-status")).toHaveCount(0);
      await expect(
        page.locator(".surface-knowledge [data-action='refresh-knowledge']"),
      ).not.toHaveAttribute("title", /Searching semantic index/);
      await expect(page.locator(".surface-knowledge .knowledge-row").first()).toBeVisible();

      // Row clicks inside the retry window must neither cancel the ladder nor
      // add a search burst, and they still preview synchronously.
      for (const number of [SELECTION_FIRST_NUMBER + 2, SELECTION_FIRST_NUMBER + 5]) {
        const preview = await clickKnowledgeRow(page, number);
        expect(preview.identity).toBe(number);
        expect(preview.selected).toBe(number);
        expect(preview.loadingPlaceholder).toBe(true);
      }
      expect(await page.evaluate(() => window.__kbFixture.searchRequests.length)).toBe(1);

      await page.waitForFunction(
        () => window.__kbFixture.searchRequests.length >= 2,
        undefined,
        { timeout: 15_000 },
      );
      const telemetry = await readSelectionFixtureTelemetry(page);
      expect(telemetry.searchQueries).toEqual(["latency ladder", "latency ladder"]);
      expect(telemetry.maxSearchOverlap).toBe(1);
      await expect(page.locator(".surface-knowledge .knowledge-status.error")).toHaveCount(0);
      await expect(
        page.locator(".surface-knowledge [data-action='refresh-knowledge']"),
      ).not.toHaveAttribute("title", /Searching semantic index/);
    });

    test(`${surface.label}: a retry hop on a non-OPEN socket queues nothing and restarts after reconnect`, async ({
      page,
    }, testInfo) => {
      test.setTimeout(60_000);
      await installEmbeddedRoutes(page);
      await installKnowledgeSelectionBackend(page, {
        ...surface,
        theme: testInfo.project.name.includes("light") ? "light" : "dark",
        semanticRetry: true,
      });

      await page.goto(APP_URL);
      await expect(page.locator(`.surface-knowledge .knowledge-row[data-issue-number="${SELECTION_FIRST_NUMBER}"]`)).toBeVisible();
      expect(await page.locator(".surface-knowledge .knowledge-row").count()).toBeLessThan(200);

      await page
        .locator(".surface-knowledge .knowledge-search")
        .fill("  offline ladder  ");
      await page.waitForFunction(
        () => window.__kbFixture.searchRequests.length >= 1,
        undefined,
        { timeout: 10_000 },
      );
      await page.waitForFunction(
        () => window.__kbFixture.deliveredSearchResults >= 1,
        undefined,
        { timeout: 10_000 },
      );

      // The socket drops without delivering `close` yet — exactly the race
      // sendKnowledgeSemanticSearchNow owns. The 5 s hop fires into it.
      await page.evaluate(() => window.__kbFixture.closeSocketSilently());
      await page.waitForTimeout(5_600);
      const offline = await readSelectionFixtureTelemetry(page);
      expect(offline.sentWhileClosed).toBe(0);
      expect(offline.searchRequests).toBe(1);

      // AS-17.2: the visible close reconnects and restarts the ladder at 5 s.
      await page.evaluate(() => window.__kbFixture.dropSocket());
      // The reconnect flushes app.js's pending-message queue; a semantic
      // search must never be in it, so nothing may arrive with the flush.
      await page.waitForFunction(
        () => window.__kbFixture.socketOpenCount >= 2,
        undefined,
        { timeout: 10_000 },
      );
      expect(await page.evaluate(() => window.__kbFixture.searchRequests.length)).toBe(1);
      await page.waitForFunction(
        () => window.__kbFixture.searchRequests.length >= 2,
        undefined,
        { timeout: 20_000 },
      );
      const restarted = await readSelectionFixtureTelemetry(page);
      expect(restarted.searchRequests).toBe(2);
      expect(restarted.searchQueries).toEqual(["offline ladder", "offline ladder"]);
      expect(restarted.maxSearchOverlap).toBe(1);
      expect(restarted.sentWhileClosed).toBe(0);
      await expect(page.locator(".surface-knowledge .knowledge-status.error")).toHaveCount(0);
    });
  }
});

function percentile(values: number[], fraction: number): number {
  const sorted = [...values].sort((left, right) => left - right);
  const index = Math.min(
    sorted.length - 1,
    Math.max(0, Math.ceil(fraction * sorted.length) - 1),
  );
  return sorted[index];
}

// Frame-accurate in-page measurement: the click is dispatched from the page so
// the timestamp brackets exactly the click handler plus the frames until the
// detail pane paints the clicked identity. Playwright waits would measure
// protocol round-trips instead.
async function measureKnowledgeSelectionLatency(
  page,
  { warmupNumbers, measuredNumbers, holdMs, warmupHoldMs },
) {
  return await page.evaluate(
    async ({
      warmupNumbers: warmup,
      measuredNumbers: measured,
      holdMs: hold,
      warmupHoldMs: warmupHold,
    }) => {
      const probe = window.__knowledgeSelectionProbe();
      const clickAndObserve = async (number, observeMs) => {
        const row = await probe.rowFor(number);
        if (!row) {
          throw new Error(`row ${number} is not rendered`);
        }
        const started = performance.now();
        row.click();
        const syncIdentity = probe.identity();
        const syncSelected = probe.selectedNumber();
        const syncLoadingPlaceholder = probe.loadingPlaceholder();
        let settleMs = -1;
        let mismatchedFrames = 0;
        let frames = 0;
        for (;;) {
          await probe.nextFrame();
          frames += 1;
          const identity = probe.identity();
          if (identity !== null && identity !== number) {
            mismatchedFrames += 1;
          }
          if (settleMs < 0 && identity === number) {
            settleMs = performance.now() - started;
          }
          const elapsed = performance.now() - started;
          if (settleMs >= 0 && elapsed >= observeMs) {
            break;
          }
          if (elapsed > 5000) {
            break;
          }
        }
        return {
          number,
          settleMs,
          frames,
          mismatchedFrames,
          syncIdentity,
          syncSelected,
          syncLoadingPlaceholder,
        };
      };

      for (const number of warmup) {
        await clickAndObserve(number, warmupHold);
      }
      const samples = [];
      for (const number of measured) {
        samples.push(await clickAndObserve(number, hold));
      }
      return samples;
    },
    { warmupNumbers, measuredNumbers, holdMs, warmupHoldMs },
  );
}

async function runReversedKnowledgeSelection(page, { first, second, observeMs }) {
  return await page.evaluate(
    async ({ first: a, second: b, observeMs: window_ }) => {
      const probe = window.__knowledgeSelectionProbe();
      const observer = { expected: null, mismatchedFrames: 0, staleBodyFrames: 0, frames: 0 };
      const rowA = await probe.rowFor(a);
      if (!rowA) {
        throw new Error("reversed-order fixture rows are not rendered");
      }
      const started = performance.now();
      let secondSync = null;
      observer.expected = a;
      rowA.click();
      for (;;) {
        await probe.nextFrame();
        observer.frames += 1;
        const identity = probe.identity();
        if (identity !== null && identity !== observer.expected) {
          observer.mismatchedFrames += 1;
        }
        if (observer.expected === b) {
          if (probe.bodyIncludes(`Detail body for #${a}`)) {
            observer.staleBodyFrames += 1;
          }
        }
        const elapsed = performance.now() - started;
        if (observer.expected === a && elapsed >= 32) {
          const rowB = await probe.rowFor(b);
          if (!rowB) throw new Error(`row ${b} is not rendered`);
          observer.expected = b;
          rowB.click();
          secondSync = {
            identity: probe.identity(),
            selected: probe.selectedNumber(),
            loadingPlaceholder: probe.loadingPlaceholder(),
          };
          continue;
        }
        if (elapsed >= window_) {
          break;
        }
      }
      return {
        secondSync,
        frames: observer.frames,
        mismatchedFrames: observer.mismatchedFrames,
        staleBodyFrames: observer.staleBodyFrames,
        finalIdentity: probe.identity(),
        finalSelected: probe.selectedNumber(),
        finalBodyHasSecond: probe.bodyIncludes(`Detail body for #${b}`),
        finalBodyHasFirst: probe.bodyIncludes(`Detail body for #${a}`),
        deliveredDetails: window.__kbFixture.deliveredDetails,
      };
    },
    { first, second, observeMs },
  );
}

async function clickKnowledgeRow(page, number) {
  return await page.evaluate(async (target) => {
    const probe = window.__knowledgeSelectionProbe();
    const row = await probe.rowFor(target);
    if (!row) {
      throw new Error(`row ${target} is not rendered`);
    }
    row.click();
    return {
      identity: probe.identity(),
      selected: probe.selectedNumber(),
      loadingPlaceholder: probe.loadingPlaceholder(),
    };
  }, number);
}

async function readSelectionFixtureTelemetry(page) {
  return await page.evaluate(() => ({
    searchRequests: window.__kbFixture.searchRequests.length,
    searchQueries: window.__kbFixture.searchRequests.map((entry) => entry.query),
    detailRequests: window.__kbFixture.detailRequests.length,
    deliveredDetails: window.__kbFixture.deliveredDetails,
    deliveredSearchResults: window.__kbFixture.deliveredSearchResults,
    maxSearchOverlap: window.__kbFixture.maxSearchOverlap,
    sentWhileClosed: window.__kbFixture.sentWhileClosed,
    socketOpenCount: window.__kbFixture.socketOpenCount,
  }));
}

// Deterministic cache-backed backend for the SPEC #3170 selection scenarios.
// Detail replies are delayed (globally or per request sequence) so the local
// preview is the only thing that can satisfy the latency contract, and the
// socket exposes a silent-drop hook for the retry-ladder tests.
async function installKnowledgeSelectionBackend(
  page,
  {
    preset = "issue",
    windowId = "issue-selection",
    tabId = "tab-issue-selection",
    windowTitle = "Issue",
    theme = "dark",
    rowCount = SELECTION_ROW_COUNT,
    firstNumber = SELECTION_FIRST_NUMBER,
    detailDelayMs = 300,
    detailDelayPlan = [],
    searchDelayMs = 20,
    searchEntryCount = 16,
    semanticRetry = false,
    label: _label,
  } = {},
) {
  await page.addInitScript(
    ({
      preset: windowPreset,
      windowId: fixtureWindowId,
      tabId: fixtureTabId,
      windowTitle: fixtureWindowTitle,
      theme: selectedTheme,
      rowCount: fixtureRowCount,
      firstNumber: fixtureFirstNumber,
      detailDelayMs: fixtureDetailDelayMs,
      detailDelayPlan: fixtureDetailDelayPlan,
      searchDelayMs: fixtureSearchDelayMs,
      searchEntryCount: fixtureSearchEntryCount,
      semanticRetry: fixtureSemanticRetry,
    }) => {
      localStorage.setItem("gwt:ui:theme", selectedTheme);

      const entries = [];
      for (let index = 0; index < fixtureRowCount; index += 1) {
        const number = fixtureFirstNumber + index;
        entries.push({
          number,
          title: `Cached work item ${number}`,
          state: "open",
          meta: `Fixture row ${index + 1}`,
          labels: [index % 2 === 0 ? "bug" : "design", "long repository label for card width", "enhancement", "documentation", "help wanted"],
          linked_branch_count: index % 3,
          match_score: 100 - (index % 40),
          is_spec: windowPreset === "spec",
        });
      }

      const detailFor = (number) => ({
        number,
        title: `Cached work item ${number}`,
        state: "open",
        // The authoritative detail keeps the preview's identity strings so a
        // frame can only ever be "the clicked row" or "some other row".
        subtitle: `#${number}`,
        labels: ["bug"],
        launch_issue_number: number,
        sections: [
          {
            title: "Description",
            body: `Detail body for #${number}`,
            body_html: `<p>Detail body for #${number}</p>`,
          },
        ],
      });

      const workspaceState = {
        kind: "workspace_state",
        workspace: {
          app_version: "playwright",
          tabs: [
            {
              id: fixtureTabId,
              title: "Fixture Project",
              project_root: "/fixture",
              kind: "git",
              workspace: {
                viewport: { x: 0, y: 0, zoom: 1 },
                windows: [
                  {
                    id: fixtureWindowId,
                    title: fixtureWindowTitle,
                    preset: windowPreset,
                    geometry: { x: 40, y: 60, width: 1320, height: 760 },
                    z_index: 1,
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
                ],
              },
            },
          ],
          active_tab_id: fixtureTabId,
          recent_projects: [],
        },
      };

      const fixture = {
        detailRequests: [],
        searchRequests: [],
        loadRequests: [],
        deliveredDetails: 0,
        deliveredSearchResults: 0,
        searchOverlap: 0,
        maxSearchOverlap: 0,
        sentWhileClosed: 0,
        socketOpenCount: 0,
        workspaceSent: false,
        activeSocket: null,
        closeSocketSilently() {
          // No `close` event: the frontend still believes it is online, so the
          // next retry hop has to detect the dead socket through readyState.
          if (fixture.activeSocket) {
            fixture.activeSocket.readyState = 3;
          }
        },
        dropSocket() {
          const socket = fixture.activeSocket;
          if (!socket) {
            return;
          }
          socket.readyState = 3;
          socket.dispatchEvent(new CloseEvent("close"));
        },
      };
      window.__kbFixture = fixture;

      // Shared page-side probe so every scenario reads the same identity,
      // selection and placeholder contract out of the rendered DOM.
      window.__knowledgeSelectionProbe = () => {
        const root = document.querySelector(".surface-knowledge");
        if (!root) {
          throw new Error("knowledge surface is not mounted");
        }
        const pane = () => root.querySelector(".knowledge-detail-pane");
        return {
          rowFor: async (number) => {
            const findRow = () => root.querySelector(
              `.knowledge-row[data-issue-number="${number}"] .knowledge-row-select`,
            );
            if (findRow()) return findRow();
            // Scroll the 500-entry fixture before measuring the click itself.
            // Virtual rows enter the DOM only near the viewport; measured row
            // heights can shift the initial proportional scroll estimate.
            const list = root.querySelector(".knowledge-list-pane");
            list.scrollTop = (number - fixtureFirstNumber) / fixtureRowCount * list.scrollHeight;
            for (let attempt = 0; attempt < 100; attempt += 1) {
              await new Promise(resolve => requestAnimationFrame(resolve));
              const row = findRow();
              if (row) return row;
              const first = root.querySelector(".knowledge-row");
              if (!first) break;
              list.scrollTop += number < Number(first.dataset.issueNumber)
                ? -list.clientHeight : list.clientHeight;
            }
            return null;
          },
          nextFrame: () =>
            new Promise((resolve) => requestAnimationFrame(() => resolve(null))),
          identity: () => {
            const detailPane = pane();
            if (!detailPane) {
              return null;
            }
            const title =
              detailPane.querySelector(".knowledge-detail-title")?.textContent || "";
            const subtitle =
              detailPane.querySelector(".knowledge-detail-subtitle")?.textContent || "";
            const titleMatch = title.match(/(\d+)/);
            const subtitleMatch = subtitle.match(/#(\d+)/);
            if (!titleMatch || !subtitleMatch) {
              return null;
            }
            const titleNumber = Number(titleMatch[1]);
            const subtitleNumber = Number(subtitleMatch[1]);
            // -1 marks a torn render (title and subtitle disagree) so callers
            // count it as a mismatched frame instead of ignoring it.
            return titleNumber === subtitleNumber ? titleNumber : -1;
          },
          selectedNumber: () => {
            const selected = root.querySelector(
              ".knowledge-row.selected .knowledge-row-select[aria-current='true']",
            );
            return selected
              ? Number(selected.closest(".knowledge-row")?.dataset.issueNumber)
              : null;
          },
          loadingPlaceholder: () =>
            (pane()?.textContent || "").includes("Loading detail"),
          bodyIncludes: (text) => (pane()?.textContent || "").includes(text),
        };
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
          // Issue #4538: a `/p/<key>` page also keeps an unscoped Hub
          // catalog socket; the Project-scoped socket is the one under test.
          this.projectScoped = new URL(url).searchParams.has("repo_hash");
          if (this.projectScoped) fixture.activeSocket = this;
          setTimeout(() => {
            this.readyState = FixtureWebSocket.OPEN;
            if (this.projectScoped) fixture.socketOpenCount += 1;
            this.dispatchEvent(new Event("open"));
          }, 0);
        }

        send(raw) {
          if (this.readyState !== FixtureWebSocket.OPEN) {
            fixture.sentWhileClosed += 1;
            return;
          }
          const message = JSON.parse(raw);
          if (!this.projectScoped) return;
          if (message.kind === "frontend_ready") {
            // Reconnect keeps the same workspace: re-emitting it would remount
            // the window and hide whether the retry ladder itself restarted.
            if (!fixture.workspaceSent) {
              fixture.workspaceSent = true;
              this.emit(workspaceState);
            }
            return;
          }
          if (message.kind === "get_repository_labels") {
            this.emit({ kind: "repository_labels", project_root: "/fixture", loaded: true, error: null,
              labels: [{ name: "bug", color: "d73a4a" }, { name: "design", color: "0075ca" },
                { name: "long repository label for card width", color: "008672" }, { name: "enhancement", color: "a2eeef" }] });
            return;
          }
          if (message.kind === "load_knowledge_bridge") {
            fixture.loadRequests.push({
              requestId: message.request_id,
              refresh: message.refresh === true,
            });
            this.emit({
              kind: "knowledge_entries",
              id: message.id,
              knowledge_kind: message.knowledge_kind,
              request_id: message.request_id,
              entries,
              selected_number: null,
              empty_message: null,
              refresh_enabled: true,
            });
            return;
          }
          if (message.kind === "select_knowledge_bridge_entry") {
            const sequence = fixture.detailRequests.length;
            fixture.detailRequests.push({
              number: message.number,
              requestId: message.request_id,
              at: performance.now(),
            });
            const delay = sequence < fixtureDetailDelayPlan.length
              ? fixtureDetailDelayPlan[sequence]
              : fixtureDetailDelayMs;
            this.emit(
              {
                kind: "knowledge_detail",
                id: message.id,
                knowledge_kind: message.knowledge_kind,
                request_id: message.request_id,
                detail: detailFor(message.number),
              },
              delay,
              () => {
                fixture.deliveredDetails += 1;
              },
            );
            return;
          }
          if (message.kind === "search_knowledge_bridge") {
            fixture.searchRequests.push({
              query: message.query,
              requestId: message.request_id,
              at: performance.now(),
            });
            fixture.searchOverlap += 1;
            fixture.maxSearchOverlap = Math.max(
              fixture.maxSearchOverlap,
              fixture.searchOverlap,
            );
            this.emit(
              {
                kind: "knowledge_search_results",
                id: message.id,
                knowledge_kind: message.knowledge_kind,
                request_id: message.request_id,
                query: message.query,
                entries: entries.slice(0, fixtureSearchEntryCount),
                selected_number: null,
                empty_message: null,
                refresh_enabled: true,
                semantic_retry: fixtureSemanticRetry
                  ? {
                      error_code: "INDEX_NOT_READY",
                      retryable: true,
                      retry_after_ms: 5000,
                    }
                  : null,
              },
              fixtureSearchDelayMs,
              () => {
                fixture.searchOverlap -= 1;
              },
              () => {
                fixture.deliveredSearchResults += 1;
              },
            );
          }
        }

        close() {
          this.readyState = FixtureWebSocket.CLOSED;
          this.dispatchEvent(new CloseEvent("close"));
        }

        emit(payload, delay = 0, beforeDispatch = null, afterDispatch = null) {
          setTimeout(() => {
            if (beforeDispatch) {
              beforeDispatch();
            }
            if (this.readyState !== FixtureWebSocket.OPEN) {
              return;
            }
            this.dispatchEvent(
              new MessageEvent("message", { data: JSON.stringify(payload) }),
            );
            if (afterDispatch) {
              afterDispatch();
            }
          }, delay);
        }
      }

      Object.defineProperty(window, "WebSocket", {
        configurable: true,
        value: FixtureWebSocket,
      });
    },
    {
      preset,
      windowId,
      tabId,
      windowTitle,
      theme,
      rowCount,
      firstNumber,
      detailDelayMs,
      detailDelayPlan,
      searchDelayMs,
      searchEntryCount,
      semanticRetry,
    },
  );
}

async function installSpecPresetBackend(page, { theme }) {
  await page.addInitScript(
    ({ theme: selectedTheme }) => {
      const entries = [
        {
          number: 2017,
          title: "SPEC Issue Kanban View",
          state: "open",
          meta: "Phase 4 visual coverage",
          labels: ["design", "documentation"],
          linked_branch_count: 2,
          match_score: 99,
          is_spec: true,
        },
        {
          number: 1935,
          title: "Coordination hooks and Board reminders",
          state: "open",
          meta: "Planning refinement",
          labels: ["design", "documentation"],
          linked_branch_count: 1,
          match_score: 88,
          is_spec: true,
        },
        {
          number: 2008,
          title: "Window host interaction model",
          state: "open",
          meta: "Review follow-up",
          labels: ["design", "documentation"],
          linked_branch_count: 3,
          match_score: 82,
          is_spec: true,
        },
        {
          number: 2077,
          title: "Runtime daemon event transport",
          state: "open",
          meta: "Draft architecture",
          labels: ["design", "documentation"],
          linked_branch_count: 0,
          match_score: 76,
          is_spec: true,
        },
        {
          number: 2359,
          title: "Work Kanban stabilization",
          state: "open",
          meta: "Unscheduled backlog",
          labels: ["design"],
          linked_branch_count: 0,
          match_score: 71,
          is_spec: true,
        },
        {
          number: 2470,
          title: "Merge Kanban implementation bundle",
          state: "closed",
          meta: "Completed rollout",
          labels: ["design", "documentation"],
          linked_branch_count: 1,
          match_score: 100,
          is_spec: true,
        },
      ];

      const workspaceState = {
        kind: "workspace_state",
        workspace: {
          app_version: "playwright",
          tabs: [
            {
              id: "tab-1",
              title: "Fixture Project",
              project_root: "/fixture",
              kind: "git",
              workspace: {
                viewport: { x: 0, y: 0, zoom: 1 },
                windows: [
                  {
                    id: "spec-kanban",
                    title: "SPEC Kanban",
                    preset: "spec",
                    geometry: { x: 96, y: 76, width: 3600, height: 820 },
                    z_index: 1,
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
                ],
              },
            },
          ],
          active_tab_id: "tab-1",
          recent_projects: [],
        },
      };

      localStorage.setItem("gwt:ui:theme", selectedTheme);

      class FixtureWebSocket extends EventTarget {
        static CONNECTING = 0;
        static OPEN = 1;
        static CLOSING = 2;
        static CLOSED = 3;

        constructor(url) {
          super();
          this.url = url;
          this.readyState = FixtureWebSocket.CONNECTING;
          setTimeout(() => {
            this.readyState = FixtureWebSocket.OPEN;
            this.dispatchEvent(new Event("open"));
          }, 0);
        }

        send(raw) {
          const message = JSON.parse(raw);
          if (message.kind === "frontend_ready") {
            this.emit(workspaceState);
            return;
          }
          if (message.kind === "load_knowledge_bridge") {
            this.emit({
              kind: "knowledge_entries",
              id: message.id,
              knowledge_kind: message.knowledge_kind,
              request_id: message.request_id,
              entries,
              selected_number: 2017,
              empty_message: null,
              refresh_enabled: true,
            });
            return;
          }
          if (message.kind === "select_knowledge_bridge_entry") {
            this.emit({
              kind: "knowledge_detail",
              id: message.id,
              knowledge_kind: message.knowledge_kind,
              request_id: message.request_id,
              detail: {
                number: message.number,
                title: `SPEC #${message.number}`,
                state: "open",
                subtitle: "Deterministic fixture detail",
                labels: ["design"],
                launch_issue_number: message.number,
                sections: [
                  {
                    title: "Acceptance",
                    body: "Kanban columns stay readable in dark and light themes.",
                  },
                ],
              },
            });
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
      }

      Object.defineProperty(window, "WebSocket", {
        configurable: true,
        value: FixtureWebSocket,
      });
    },
    { theme },
  );
}

async function installIssueBridgeBackend(
  page,
  {
    captureLaunchPendingTimeout = false,
    errorOnForcedRefresh = false,
    includeRelatedWork = false,
    ignoreFirstLoad = false,
    windowId = "issue-kanban",
    staleDetailBeforeWorkspace = false,
    theme = null,
    triggerAutoRefreshOnce = false,
    // Issue #3628: the 2026-08-17 shape — a row whose launch died beside a
    // fleet that has been running nothing. Opt-in so the existing row-count
    // assertions keep describing the fixture they were written for.
    blackedOutFleet = false,
    repositoryLabels = false,
  } = {},
) {
  await page.addInitScript(
    ({
      captureLaunchPendingTimeout: shouldCaptureLaunchPendingTimeout,
      errorOnForcedRefresh: shouldErrorOnForcedRefresh,
      includeRelatedWork: shouldIncludeRelatedWork,
      ignoreFirstLoad: shouldIgnoreFirstLoad,
      windowId: fixtureWindowId,
      staleDetailBeforeWorkspace: shouldSeedStaleDetail,
      theme: selectedTheme,
      triggerAutoRefreshOnce: shouldTriggerAutoRefreshOnce,
      blackedOutFleet: shouldBlackOutFleet,
      repositoryLabels: shouldUseRepositoryLabels,
    }) => {
      window.__knowledgeLoadMessages = [];
      window.__issueCacheRevision = "revision-1";
      if (selectedTheme) {
        localStorage.setItem("gwt:ui:theme", selectedTheme);
      }
      if (shouldCaptureLaunchPendingTimeout) {
        const originalSetTimeout = window.setTimeout.bind(window);
        const originalClearTimeout = window.clearTimeout.bind(window);
        const callbacks = new Map();
        let nextCapturedTimerId = -1;
        window.__launchPendingTimeoutDelays = [];
        window.__fireLaunchPendingTimeouts = () => {
          const pendingCallbacks = [...callbacks.values()];
          callbacks.clear();
          for (const callback of pendingCallbacks) callback();
        };
        window.setTimeout = (callback, delay, ...args) => {
          if (delay === 20_000 && typeof callback === "function") {
            const timerId = nextCapturedTimerId;
            nextCapturedTimerId -= 1;
            window.__launchPendingTimeoutDelays.push(delay);
            callbacks.set(timerId, () => callback(...args));
            return timerId;
          }
          return originalSetTimeout(callback, delay, ...args);
        };
        window.clearTimeout = (timerId) => {
          if (callbacks.delete(Number(timerId))) return;
          originalClearTimeout(timerId);
        };
      }
      if (shouldTriggerAutoRefreshOnce) {
        window.__knowledgeAutoRefreshCallbacks = [];
        window.__triggerKnowledgeAutoRefresh = () => {
          const callbacks = window.__knowledgeAutoRefreshCallbacks || [];
          for (const callback of callbacks) {
            callback();
          }
        };
        const originalSetInterval = window.setInterval.bind(window);
        window.setInterval = (callback, delay, ...args) => {
          if (delay === 60000) {
            window.__knowledgeAutoRefreshCallbacks.push(() => callback(...args));
          }
          return originalSetInterval(callback, delay, ...args);
        };
      }
      const entries = [
        {
          number: 3273,
          title: "Design-required work item shares Issue list",
          state: "open",
          meta: "section-managed SPEC work item",
          labels: ["design", "documentation"],
          linked_branch_count: 0,
          match_score: 98,
          is_spec: true,
          monitor_state: "queued",
          queue_position: 1,
          exclusion_reason: null,
        },
        {
          number: 3096,
          title: "Issue Bridge shows empty columns despite cached issues",
          state: "open",
          meta: "Regression fixture",
          labels: ["bug"],
          linked_branch_count: 0,
          match_score: 100,
          is_spec: false,
          monitor_state: "needs_human",
          queue_position: null,
          exclusion_reason: null,
        },
        {
          number: 3094,
          title: "Closed issue hidden by default",
          state: "closed",
          meta: "Cached closed issue",
          labels: ["bug"],
          linked_branch_count: 1,
          match_score: 87,
          is_spec: false,
          monitor_state: "queued",
          queue_position: 3,
          exclusion_reason: null,
        },
        {
          number: 3095,
          title: "Session TOML corruption on new agent session",
          state: "open",
          meta: "Cached plain issue",
          labels: ["bug"],
          linked_branch_count: 0,
          match_score: 96,
          is_spec: false,
          monitor_state: "queued",
          queue_position: 2,
          exclusion_reason: null,
        },
        {
          number: 3097,
          title: "Issue excluded from autonomous launch",
          state: "open",
          meta: "Excluded fixture",
          labels: ["bug"],
          linked_branch_count: 0,
          match_score: 93,
          is_spec: false,
          monitor_state: "source_excluded",
          queue_position: null,
          exclusion_reason: "untrusted external Issue; PM triage required; use a separate curated execution owner",
        },
      ];
      if (shouldBlackOutFleet) {
        entries.push({
          number: 3098,
          title: "Agent failed with no launch left to name",
          state: "open",
          meta: "Blackout fixture",
          labels: ["bug"],
          linked_branch_count: 0,
          match_score: 91,
          is_spec: false,
          monitor_state: "agent_failed",
          queue_position: null,
          exclusion_reason: null,
        });
      }

      const repositoryLabels = [
        { name: "bug", color: "d73a4a" },
        { name: "a very long repository label that must not widen a card", color: "0075ca" },
        { name: "enhancement", color: "a2eeef" },
        { name: "documentation", color: "0075ca" },
        { name: "help wanted", color: "008672" },
      ];
      let allowedLabels = shouldUseRepositoryLabels ? ["removed"] : [];
      if (shouldUseRepositoryLabels) entries.find(entry => entry.number === 3096).labels = repositoryLabels.map(label => label.name);
      const workspaceState = {
        kind: "workspace_state",
        workspace: {
          app_version: "playwright",
          tabs: [
            {
              id: "tab-issue",
              title: "Fixture Project",
              project_root: "/fixture",
              kind: "git",
              workspace: {
                viewport: { x: 0, y: 0, zoom: 1 },
                windows: [
                  {
                    id: fixtureWindowId,
                    title: "Issues",
                    preset: "issue",
                    geometry: { x: 40, y: 60, width: 1320, height: 760 },
                    z_index: 1,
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
                ],
              },
            },
          ],
          active_tab_id: "tab-issue",
          recent_projects: [],
        },
      };

      workspaceState.workspace.tabs[0].workspace.windows.push({
        ...workspaceState.workspace.tabs[0].workspace.windows[0],
        id: "tab-issue::settings", title: "Settings", preset: "settings", z_index: 0,
      });

      window.__setKnowledgeVisibility = (mode, visible) => {
        if (mode === "hidden") document.querySelector(".surface-knowledge").hidden = !visible;
        if (mode === "document") Object.defineProperty(document, "hidden", { configurable: true, value: !visible });
        document.dispatchEvent(new Event("visibilitychange"));
      };

      class FixtureWebSocket extends EventTarget {
        static CONNECTING = 0;
        static OPEN = 1;
        static CLOSING = 2;
        static CLOSED = 3;

        loadCount = 0;

        constructor(url) {
          super();
          this.url = url;
          this.readyState = FixtureWebSocket.CONNECTING;
          window.__issueBridgeFixtureSocket = this;
          window.__issueBridgeWorkspaceState = workspaceState;
          setTimeout(() => {
            this.readyState = FixtureWebSocket.OPEN;
            this.dispatchEvent(new Event("open"));
          }, 0);
        }

        send(raw) {
          const message = JSON.parse(raw);
          window.__knowledgeLoadMessages.push(message);
          if (message.kind === "check_knowledge_revision") {
            this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({
              kind: "knowledge_revision", id: message.id,
              knowledge_kind: message.knowledge_kind, revision: window.__issueCacheRevision,
            }) }));
            return;
          }
          if (message.kind === "frontend_ready") {
            if (shouldSeedStaleDetail) {
              this.emit({
                kind: "knowledge_detail",
                id: fixtureWindowId,
                knowledge_kind: "issue",
                request_id: 0,
                detail: {
                  number: 3095,
                  title: "Stale cached detail",
                  state: "open",
                  subtitle: "Detail survived without entries",
                  labels: ["bug"],
                  launch_issue_number: 3095,
                  sections: [],
                },
              });
            }
            this.emit(workspaceState);
            return;
          }
          if (message.kind === "get_repository_labels" && shouldUseRepositoryLabels) {
            this.emit({ kind: "repository_labels", project_root: "/fixture", labels: repositoryLabels,
              loaded: true, error: message.refresh ? "Label refresh unavailable" : null });
            return;
          }
          if (message.kind === "set_issue_monitor_allowed_labels" && shouldUseRepositoryLabels) {
            const pending = message;
            window.__replyRepositoryLabelSave = outcome => {
              if (outcome === "reject") {
                this.emit({ kind: "issue_monitor_allowed_labels_write_failed", request_id: pending.request_id,
                  outcome_unknown: false });
                return;
              }
              if (outcome === "ack") allowedLabels = pending.allowed_labels;
              this.send(JSON.stringify({ kind: "list_issue_monitor" }));
            };
            if (!window.__holdRepositoryLabelWrites) window.__replyRepositoryLabelSave("ack");
            return;
          }
          if (message.kind === "list_issue_monitor") {
            this.emit({
              kind: "issue_monitor_status",
              status: shouldBlackOutFleet
                ? {
                    enabled: true,
                    state: "error",
                    queue_len: 3,
                    active_count: 0,
                    max_active_agents: 2,
                    total_candidates: 6,
                    autonomous_mode: false,
                    launch_profile_source: "saved",
                    launch_profile_summary: "codex / host",
                    allowed_labels: allowedLabels,
                    last_error:
                      "issue #3098: an execution generation already exists",
                    agent_blackout:
                      "No implementation agent has been running for 1800s while 4 issue(s) were runnable; the fleet has been down since 2026-08-17T00:00:00Z",
                  }
                : {
                    enabled: false,
                    state: "disabled",
                    queue_len: 3,
                    active_count: 1,
                    max_active_agents: 2,
                    total_candidates: 5,
                    autonomous_mode: false,
                    launch_profile_source: "saved",
                    launch_profile_summary: "codex / host",
                    allowed_labels: allowedLabels,
                  },
            });
            return;
          }
          if (message.kind === "load_knowledge_bridge") {
            this.loadCount += 1;
            if (shouldIgnoreFirstLoad && this.loadCount === 1) {
              return;
            }
            if (shouldErrorOnForcedRefresh && message.refresh === true) {
              this.emit({
                kind: "knowledge_error",
                id: message.id,
                knowledge_kind: message.knowledge_kind,
                request_id: message.request_id,
                message: "gh issue list: HTTP 401: Requires authentication",
              });
              return;
            }
            this.emit({
              kind: "knowledge_entries",
              cache_revision: window.__issueCacheRevision,
              id: message.id,
              knowledge_kind: message.knowledge_kind,
              request_id: message.request_id,
              entries,
              selected_number: 3096,
              empty_message: null,
              refresh_enabled: true,
            });
            return;
          }
          if (message.kind === "select_knowledge_bridge_entry") {
            this.emit({
              kind: "knowledge_detail",
              id: message.id,
              knowledge_kind: message.knowledge_kind,
              request_id: message.request_id,
              detail: {
                number: message.number,
                title: `Issue #${message.number}`,
                state: message.number === 3094 ? "closed" : "open",
                subtitle: "Cached Issue detail",
                labels: ["bug"],
                launch_issue_number: message.number,
                related_works: shouldIncludeRelatedWork && message.number === 3096
                  ? [
                      {
                        id: "related-work-1",
                        title: "Issue Related Work Resume fixture",
                        status_category: "idle",
                        branch: "work/issue-related-resume",
                        worktree_path: "/fixture/work/issue-related-resume",
                        agents: [
                          {
                            session_id: "related-gwt-session",
                            agent_id: "codex",
                            display_name: "Codex",
                            sessions: [
                              {
                                agent_session_id: "related-conversation",
                                is_active: false,
                                resumable: true,
                              },
                            ],
                          },
                        ],
                      },
                    ]
                  : [],
                sections: [
                  {
                    title: "Description",
                    // SPEC #3885 T-035: the queued row carries an AC checklist
                    // so the detail pane's progress gauge has something to count.
                    body: message.number === 3273
                      ? [
                          "Issue Bridge detail body", "", "- ```md", "  - [ ] AC-1: example", "  ```", "",
                          "- [ ] AC-1: **actual**",
                          "- [x] AC-2: `" + "WINDOWS_PROCESS_TREE_FIXTURE_BUDGET".repeat(4) + "`",
                        ].join("\n")
                      : "Issue Bridge detail body",
                    body_tree: message.number === 3273 ? [{ type: "list", ordered: false, items: [
                      { children: [{ type: "code_block", language: "md", text: "- [ ] AC-1: example" }] },
                      { checked: false, source_line: 7, children: [{ type: "paragraph", children: [
                        { type: "text", text: "AC-1: " }, { type: "strong", children: [{ type: "text", text: "actual" }] },
                      ] }] },
                      { checked: true, source_line: 8, children: [{ type: "paragraph", children: [
                        { type: "text", text: "AC-2: " }, { type: "code", text: "WINDOWS_PROCESS_TREE_FIXTURE_BUDGET".repeat(4) },
                      ] }] },
                    ] }] : [],
                    body_html: "<p>Issue Bridge detail body</p>",
                  },
                  {
                    title: "Linked branches",
                    body: message.number === 3094 ? "work/closed" : "None",
                    body_html: message.number === 3094 ? "<p>work/closed</p>" : "<p>None</p>",
                  },
                ],
              },
            });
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
      }

      Object.defineProperty(window, "WebSocket", {
        configurable: true,
        value: FixtureWebSocket,
      });
    },
    {
      captureLaunchPendingTimeout,
      errorOnForcedRefresh,
      includeRelatedWork,
      ignoreFirstLoad,
      windowId,
      staleDetailBeforeWorkspace,
      theme,
      triggerAutoRefreshOnce,
      blackedOutFleet,
      repositoryLabels,
    },
  );
}
