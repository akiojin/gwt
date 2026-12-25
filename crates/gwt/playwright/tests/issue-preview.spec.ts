/* SPEC-3671 — Issue window as the primary surface, amended by Issue #3884.
 *
 * An Issues auto-launch must not change the selected surface. It becomes an
 * `issue_preview` placement that the Issue window mirrors read-only in its right
 * pane, and an explicit Windowize opens its live terminal in Agents. Since Issue
 * #3884 that placement is also visible without selection as a read-only status
 * row on the Issue row and is broken out of
 * the Status Strip RUNNING cell as "N inline".
 *
 * The fixture serves the embedded frontend through Playwright routes and replaces
 * WebSocket with a deterministic backend, matching `tests/kanban.spec.ts`.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";

const configuredUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;
const liveUrl = configuredUrl
  ? new URL(new URL(configuredUrl).pathname === "/" ? new URL(APP_URL).pathname : new URL(configuredUrl).pathname, configuredUrl).toString()
  : undefined;

const errors = new WeakMap<Page, string[]>();

test.describe("Issue preview placement", () => {
  test.setTimeout(60_000);
  test.beforeEach(async ({page}, info) => {
    const captured: string[] = [];
    errors.set(page, captured);
    page.on("pageerror", error => captured.push(error.message));
    page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), info.project.name.includes("light") ? "light" : "dark");
  });

  test.afterEach(async ({page}, info) => {
    await expect(page.locator(".render-degradation-banner")).toHaveCount(0);
    await expect(page.locator("html")).toHaveAttribute("data-theme", info.project.name.includes("light") ? "light" : "dark");
    const screenshot = info.outputPath("issue-preview.png");
    await page.screenshot({path:screenshot});
    await info.attach("issue-preview", {path:screenshot,contentType:"image/png"});
    expect(errors.get(page), "zero console/page errors").toEqual([]);
  });
  test.use({
    deviceScaleFactor: 1,
    viewport: { width: 1600, height: 1000 },
  });

  test("Issue detail names its assigned related agent in both themes", async ({ page }, info) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);
    await page.goto(liveUrl || APP_URL);
    await page.locator(".surface-knowledge [data-issue-number='3671'] .knowledge-row-select").click();
    await page.locator("[data-issue-detail-view='issue']").click();
    await expect(page.locator(".knowledge-related-agent-name")).toHaveText("Aster (Codex)");
    const screenshot = info.outputPath("issue-assigned-agent.png");
    await page.screenshot({ path: screenshot });
    await info.attach("Issue assigned agent", { path: screenshot, contentType: "image/png" });
  });

  test("Running rows show their live tail while pointed at, without selecting their terminals", async ({ page }, info) => {
    // Match the Issue controls fixture's viewport and fixed window height.
    await page.setViewportSize({ width: 1600, height: 1100 });
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page, { issueHeight: 950 });
    await page.goto(liveUrl || APP_URL);
    const outputs = page.locator('[data-queue-column="active"] .issue-card-output');
    await expect(outputs).toHaveCount(3);
    await expect(outputs.locator(".issue-agent-status-title")).toHaveText([
      "Aster — Issue #3671 agent", "Birch — Issue #3672 agent", "Cedar — Issue #3673 agent",
    ]);
    await expect(outputs.locator("pre")).toHaveText(Array(3).fill("Waiting for output"));
    await page.evaluate(() => {
      for (const [index, id] of ["tab-issue::agent-preview", "tab-issue::agent-preview-2", "tab-issue::agent-preview-3"].entries()) {
        window.__fixtureSocket.emit({ kind: "terminal_preview", id,
          text: `agent ${index + 1} first\n  second\n<third>` });
      }
    });
    for (let index = 0; index < 3; index += 1) {
      const output = outputs.nth(index);
      await expect(output.locator("pre"), "the output is not always on the list (FR-034)").toBeHidden();
      await output.hover();
      await expect(output.locator("pre")).toHaveText(`agent ${index + 1} first\n  second\n<third>`);
      await expect(output).toHaveAttribute("aria-label", /Read-only/);
      await expect(output.locator("pre")).toBeInViewport({ ratio: 1 });
      await expect(output.locator("pre")).toHaveCSS("max-height", "56px");
      await expect.poll(() => output.locator("pre").evaluate(element =>
        element.isConnected && element.getBoundingClientRect().height > 0 &&
        element.getBoundingClientRect().height <= 56)).toBe(true);
      await expect.poll(() => output.locator(".issue-card-output-screen").evaluate(element =>
        getComputedStyle(element, "::after").backgroundImage)).toContain("linear-gradient");
      await expect(output.locator(".xterm, input, textarea, third")).toHaveCount(0);
    }
    expect(await page.evaluate(() => window.__gwtTerminalTestApi.metrics("tab-issue::agent-preview-2").hasRuntime)).toBe(false);
    const search = page.locator(".surface-knowledge .knowledge-search");
    await search.focus();
    await outputs.nth(1).evaluate(element => element.setAttribute("data-preview-retained", "true"));
    await page.evaluate(() => window.__fixtureSocket.emit({
      kind: "terminal_preview", id: "tab-issue::agent-preview-2", text: "second\n<third>\nnewest",
    }));
    await expect(outputs.nth(1).locator("pre")).toHaveText("second\n<third>\nnewest");
    await expect(outputs.nth(1)).toHaveAttribute("data-preview-retained", "true");
    await expect(outputs.first().locator("pre")).toHaveText("agent 1 first\n  second\n<third>");
    await expect(outputs.nth(2).locator("pre")).toHaveText("agent 3 first\n  second\n<third>");
    await expect(search).toBeFocused();
    await page.screenshot({ path: info.outputPath("active-live-tails.png") });
    await outputs.first().hover();
    await outputs.first().locator("pre").click();
    await page.keyboard.type("no input");
    expect(await page.evaluate(() => window.__knowledgeLoadMessages.filter(message => message.kind === "terminal_input"))).toEqual([]);
  });

  test("Works shows inline agents while the Issue preview stays read-only", async ({ page }, info) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page); await page.goto(liveUrl || APP_URL); await openIssueOutput(page);
    await page.getByRole("button", { name: "Split view", exact: true }).click();
    const right = page.getByRole("region", { name: "Right pane", exact: true });
    await right.getByRole("combobox", { name: "Right pane surface" }).selectOption("works");
    await expect(right.locator(".work-row")).toHaveCount(3);
    const preview = page.locator(".issue-preview .terminal-text-preview");
    await expect(preview).toBeVisible(); await expect(page.locator(".issue-preview-mode")).toHaveText("Read-only preview");
    await page.evaluate(() => window.__emitAgentOutput("SIMULTANEOUS LIVE OUTPUT"));
    await expect(preview).toContainText("SIMULTANEOUS LIVE OUTPUT");
    await expect(right.locator('.work-row[data-window-id="tab-issue::agent-preview"] .work-tail .terminal-text-preview')).toContainText("SIMULTANEOUS LIVE OUTPUT");
    await right.locator('.work-row[data-window-id="tab-issue::agent-preview-2"] .work-open').click();
    await page.evaluate(() => window.__emitAgentOutput("HIDDEN AGENT LIVE PREVIEW"));
    await expect(preview).toContainText("HIDDEN AGENT LIVE PREVIEW");
    await preview.click(); await page.keyboard.type("preview cannot send");
    expect(await page.evaluate(() => window.__knowledgeLoadMessages.filter(message => message.kind === "terminal_input"))).toEqual([]);
    await right.locator('.works-full [data-action="back"]').click();
    await right.locator('.work-row[data-window-id="tab-issue::agent-preview"] .work-open').click();
    await expect.poll(() => page.evaluate(() => window.__gwtTerminalTestApi.metrics("tab-issue::agent-preview").isReady)).toBe(true);
    await expect.poll(() => page.evaluate(() => window.__gwtTerminalTestApi.metrics("tab-issue::agent-preview").readOnly)).toBe(false);
    await right.locator('.works-full .xterm-helper-textarea').focus(); await page.keyboard.type("x");
    await expect.poll(() => page.evaluate(() => window.__knowledgeLoadMessages.filter(message => message.kind === "terminal_input").length)).toBeGreaterThan(0);
    await page.screenshot({ path: info.outputPath("works-with-preview.png") });
    await page.locator(".surface-knowledge [data-issue-view='split']").click();
    await expect(right.locator('.works-terminal .xterm')).toHaveCount(3);
    await expect(page.locator(".issue-split-pair .terminal-text-preview")).toHaveCount(3);
    await page.locator(".surface-knowledge [data-issue-view='list']").click(); await openIssueOutput(page);
    await page.getByRole("combobox", { name: "Left pane surface" }).focus();
    await page.getByRole("button", { name: "Close split", exact: true }).click();
    await expect(preview).toBeVisible();
    await expect(page.locator(".issue-preview-mode")).toHaveText("Read-only preview");
    const inputCount = await page.evaluate(() => window.__knowledgeLoadMessages.filter(message => message.kind === "terminal_input").length);
    await preview.click(); await page.keyboard.type("preview remains read only");
    expect(await page.evaluate(() => window.__knowledgeLoadMessages.filter(message => message.kind === "terminal_input").length)).toBe(inputCount);
    await page.evaluate(() => window.__emitAgentOutput("RESTORED READ ONLY"));
    await expect(page.locator(".issue-preview")).toContainText("RESTORED READ ONLY");
  });

  test("a new agent outside the selected fullscreen work updates its visible Issue preview", async ({ page }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page); await page.goto(liveUrl || APP_URL); await openIssueOutput(page);
    await page.getByRole("button", { name: "Split view", exact: true }).click();
    const right = page.getByRole("region", { name: "Right pane", exact: true });
    await right.getByRole("combobox", { name: "Right pane surface" }).selectOption("works");
    await right.locator('.work-row[data-window-id="tab-issue::agent-preview-2"] .work-open').click();
    await page.evaluate(() => {
      window.__patchWindow("tab-issue::agent-preview", { id: "tab-issue::new-agent", session_id: "new-session", title: "New preview agent", agent_name: "Dune", purpose_title: "New preview agent" });
      window.__patchLiveAgent("tab-issue::agent-preview", { window_id: "tab-issue::new-agent", session_id: "new-session", runtime_incarnation: 2 });
    });
    await expect(right.locator('.work-row[data-window-id="tab-issue::new-agent"] .work-name')).toHaveText("Dune");
    await page.evaluate(() => window.__emitAgentOutput("NEW AGENT LIVE PREVIEW", "tab-issue::new-agent"));
    await expect(page.locator(".issue-preview .terminal-text-preview")).toContainText("NEW AGENT LIVE PREVIEW");
    await expect(right.locator('.works-full-name')).toHaveText("Birch");
    await expect(right.locator('.works-terminal[data-window-id="tab-issue::new-agent"]')).toBeHidden();
  });

  // 受け入れシナリオ 1 / FR-004.
  test("an auto-launched agent does not add a window to the canvas", async ({ page }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));

    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    await expect(page.locator(".workspace-window[data-preset='issue'].surface-knowledge")).toBeVisible();
    await expect(page.locator(".workspace-window:visible")).toHaveCount(1);
    await expect(page.locator(".workspace-window.surface-terminal:visible")).toHaveCount(0);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  // 受け入れシナリオ 2 / FR-007 / FR-008.
  test("the Issue window mirrors the agent output read-only", async ({ page }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    const preview = page.locator(".surface-knowledge .issue-preview");
    await expect(preview).toHaveCount(1);
    await expect(preview).toHaveAttribute("data-window-id", "tab-issue::agent-preview");
    await expect(preview.locator(".issue-preview-title")).toHaveText("Aster — Issue #3671 agent");

    const terminal = preview.locator(".issue-preview-terminal .terminal-root");
    await expect(terminal).toBeVisible();

    await page.evaluate(() => window.__emitAgentOutput("SPEC-3671 preview line"));
    await expect(terminal).toContainText("SPEC-3671 preview line");

    await terminal.click();
    await page.keyboard.type("rm -rf /");
    const inputMessages = await page.evaluate(() =>
      window.__knowledgeLoadMessages.filter((message) => message.kind === "terminal_input"),
    );
    expect(inputMessages).toEqual([]);
  });

  // 受け入れシナリオ 3 / FR-009.
  test("only the selected Issue's agent is mirrored", async ({ page }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    await expect(page.locator(".surface-knowledge .issue-preview")).toHaveAttribute(
      "data-window-id",
      "tab-issue::agent-preview",
    );

    await page
      .locator(".surface-knowledge .knowledge-row[data-issue-number='3672'] .knowledge-row-select")
      .click();
    await expect(page.getByRole("button", {name:"Output",exact:true})).toHaveAttribute("aria-pressed", "true");

    await expect(page.locator(".surface-knowledge .issue-preview")).toHaveCount(1);
    await expect(page.locator(".surface-knowledge .issue-preview")).toHaveAttribute(
      "data-window-id",
      "tab-issue::agent-preview-2",
    );
  });

  // 受け入れシナリオ 4 / FR-010.
  test("Windowize opens the mirrored agent in Works", async ({ page }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    await expect(page.locator(".workspace-window:visible")).toHaveCount(1);
    await page
      .locator(".surface-knowledge .issue-preview [data-action='windowize-issue-preview']")
      .click();

    const undocked = await page.evaluate(() =>
      window.__knowledgeLoadMessages.filter(
        (message) => message.kind === "undock_agent_window",
      ),
    );
    expect(undocked).toHaveLength(1);
    expect(undocked[0].id).toBe("tab-issue::agent-preview");

    await expect(page.locator(".works-terminal[data-window-id='tab-issue::agent-preview'] .xterm")).toBeVisible();
    await expect(page.locator(".surface-knowledge .issue-preview")).toHaveCount(0);
    await chooseInNavigation(page, '.op-rail__surface[data-surface="issues"]');
    const detail = page.locator(".knowledge-detail-pane");
    await expect(detail.locator(".issue-preview-empty")).toHaveText("Shown in Monitor. Use Focus window to view the agent output.");
    await detail.locator('[data-action="focus-surface-window"]').click();
    await expect(page.locator(".works-terminal[data-window-id='tab-issue::agent-preview'] .xterm")).toBeVisible();
    await expect.poll(() => page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "focus_window").at(-1)?.id))
      .toBe("tab-issue::agent-preview");
  });

  test("Issue #4804: an existing Issue window receives repeated focus until closed", async ({ page }, info) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page, { includeWorkProjection: false });
    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);
    await page.evaluate(() => {
      window.__patchWindow("tab-issue::agent-preview-2", {
        linked_issue_number: 3671, placement: { kind: "canvas" },
      });
      window.__patchLiveAgent("tab-issue::agent-preview-2", { issue_number: 3671 });
    });

    const row = page.locator('.knowledge-row[data-issue-number="3671"]');
    const detail = page.locator(".knowledge-detail-pane");
    await expect(row.locator('[data-action="windowize-issue-preview"]')).toHaveCount(0);
    await expect(detail.locator('[data-action="windowize-issue-preview"]')).toHaveCount(0);
    await expect(detail.locator(".issue-preview-empty")).toContainText("Shown in Monitor");
    await page.screenshot({ path: info.outputPath("issue-4804-existing-window.png") });

    for (let repeat = 0; repeat < 2; repeat += 1) {
      await detail.locator('[data-action="focus-surface-window"]').click();
      await expect(page.locator('.works-terminal[data-window-id="tab-issue::agent-preview-2"] .xterm')).toBeVisible();
      await expect(page.locator(".work-row")).toHaveCount(3);
      await chooseInNavigation(page, '.op-rail__surface[data-surface="issues"]');
    }
    expect(await page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "undock_agent_window"))).toEqual([]);

    await page.locator('[data-issue-view="split"]').click();
    const pair = page.locator('.issue-split-pair[data-issue-number="3671"]');
    await expect(pair).toHaveAttribute("data-window-id", "tab-issue::agent-preview-2");
    await expect(pair.locator('[data-action="windowize-issue-preview"]')).toHaveCount(0);
    await expect(pair.locator('[data-action="focus-surface-window"]')).toBeVisible();

    await page.evaluate(() => {
      window.__patchWindow("tab-issue::issue-1", { preset: "agent_kanban" });
      window.__patchWindow("tab-issue::agent-preview", { placement: {
        kind: "agent_kanban", board_id: "tab-issue::issue-1", lane_id: "active", order: 0,
      } });
    });
    const cardAction = page.locator('.agent-kanban-card[data-window-id="tab-issue::agent-preview"] [data-action="undock"]');
    await expect(cardAction).toHaveAccessibleName("Focus existing Issue window");
    await expect(cardAction).toBeVisible();
    expect(await cardAction.evaluate(button => button.scrollWidth <= button.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath("issue-4804-agent-kanban.png") });
    await cardAction.evaluate(button => { button.click(); button.click(); });
    expect(await page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "undock_agent_window"))).toEqual([]);

    // Model a backend session removal; fixed surfaces no longer close runtimes.
    await page.evaluate(() => {
      window.__removeFixtureWindow("tab-issue::agent-preview-2");
      window.__patchLiveAgent("tab-issue::agent-preview-2", null);
    });
    await expect(cardAction).toHaveAttribute("aria-label", "Undock agent window");
    await cardAction.evaluate(button => { button.click(); button.click(); });
    await expect(page.locator('.works-terminal[data-window-id="tab-issue::agent-preview"] .xterm')).toBeVisible();
    await expect(page.locator('.works-terminal[data-window-id="tab-issue::agent-preview-2"]')).toHaveCount(0);
    await expect(page.locator(".work-row")).toHaveCount(2);
    expect(await page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "undock_agent_window").map(message => message.id)))
      .toEqual(["tab-issue::agent-preview", "tab-issue::agent-preview"]);
    await page.evaluate(() => window.__patchWindow("tab-issue::issue-1", { preset: "issue" }));
    await chooseInNavigation(page, '.op-rail__surface[data-surface="issues"]');
    await expect(pair.locator('[data-action="windowize-issue-preview"]')).toHaveCount(0);
    await expect(pair.locator('[data-action="focus-surface-window"]')).toBeVisible();
  });

  test("Issue #4804: a stopped canvas preserves live inline output until closed", async ({ page }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page, { includeWorkProjection: false });
    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);
    await page.evaluate(() => {
      window.__patchWindow("tab-issue::agent-preview-2", {
        linked_issue_number: 3671, placement: { kind: "canvas" }, status: "stopped",
      });
      window.__patchLiveAgent("tab-issue::agent-preview-2", null);
    });

    const row = page.locator('.knowledge-row[data-issue-number="3671"]');
    const detail = page.locator(".knowledge-detail-pane");
    const preview = detail.locator(".issue-preview");
    await expect(preview).toHaveAttribute("data-window-id", "tab-issue::agent-preview");
    await expect(preview.locator(".issue-preview-mode")).toHaveText("Read-only preview");
    await expect(preview.locator(".knowledge-monitor-chip")).toHaveText("Running");
    await expect(row.locator(".knowledge-row-badge")).toHaveText("Running");
    await expect(row.locator('[data-action="windowize-issue-preview"]')).toBeVisible();
    await expect(preview.locator('[data-action="windowize-issue-preview"]')).toBeVisible();
    await expect(row.locator('[data-action="focus-surface-window"]')).toHaveCount(0);
    await expect(detail.locator('[data-action="focus-surface-window"]')).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => window.__gwtTerminalTestApi
      .metrics("tab-issue::agent-preview").readOnly)).toBe(true);
    await page.evaluate(() => window.__emitAgentOutput("LIVE INLINE WITH RETAINED CANVAS"));
    await expect(preview.locator(".terminal-root")).toContainText("LIVE INLINE WITH RETAINED CANVAS");
    await detail.locator('[data-issue-detail-view="issue"]').click();
    await expect(detail.locator('[data-action="open-window"]')).toBeVisible();
    await expect(detail.locator('[data-action="focus-surface-window"]')).toHaveCount(0);

    await page.locator('[data-issue-view="split"]').click();
    const pair = page.locator('.issue-split-pair[data-issue-number="3671"]');
    await expect(pair).toHaveAttribute("data-window-id", "tab-issue::agent-preview");
    await expect(pair.locator(".knowledge-row-badge")).toHaveText("Running");
    await expect(pair.locator(".issue-split-terminal .terminal-root")).toBeVisible();
    await expect(pair.locator(".issue-split-terminal")).toContainText("LIVE INLINE WITH RETAINED CANVAS");
    await expect(pair.locator('[data-action="windowize-issue-preview"]')).toBeVisible();
    await expect(pair.locator('[data-action="focus-surface-window"]')).toHaveCount(0);
    expect(await page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "undock_agent_window"))).toEqual([]);

    // Model a backend session removal; fixed surfaces no longer close runtimes.
    await page.evaluate(() => window.__removeFixtureWindow("tab-issue::agent-preview-2"));
    await chooseInNavigation(page, '.op-rail__surface[data-surface="issues"]');
    await expect(pair.locator('[data-action="windowize-issue-preview"]')).toBeVisible();
    await page.locator('[data-issue-view="list"]').click();
    await openIssueOutput(page);
    await expect(preview).toHaveAttribute("data-window-id", "tab-issue::agent-preview");
    await expect(row.locator('[data-action="windowize-issue-preview"]')).toBeVisible();
    await expect(preview.locator('[data-action="windowize-issue-preview"]')).toBeVisible();
    await preview.locator('[data-action="windowize-issue-preview"]').click();
    const terminal = page.locator('.works-terminal[data-window-id="tab-issue::agent-preview"] .xterm');
    await expect(terminal).toBeVisible();
    await expect(terminal).toContainText("LIVE INLINE WITH RETAINED CANVAS");
    expect(await page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "undock_agent_window").map(message => message.id)))
      .toEqual(["tab-issue::agent-preview"]);
    expect(await page.evaluate(() => window.__knowledgeLoadMessages
      .filter(message => message.kind === "close_window" || message.kind === "stop_window" ||
        (message.kind === "focus_window" && message.id === "tab-issue::agent-preview-2"))))
      .toEqual([]);
  });

  // 受け入れシナリオ 5 / FR-011.
  test("an errored agent is badged in the Issue row, not opened on the canvas", async ({
    page,
  }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page, { agentStatus: "error" });

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    await expect(
      page.locator(".surface-knowledge .issue-preview .knowledge-monitor-chip"),
    ).toHaveText("Error");
    const badge = page.locator(".surface-knowledge [data-issue-number='3671'] .knowledge-row-badge");
    await expect(badge).toHaveText("Error");
    await expect(badge).toHaveAttribute("data-tone", "blocked");
    await expect(page.locator(".workspace-window:visible")).toHaveCount(1);
    await expect(page.locator(".workspace-window.surface-terminal:visible")).toHaveCount(0);
  });

  // 受け入れシナリオ 8 / FR-012 / FR-013 / T-025: the Work information and the
  // Work actions are reachable without ever opening the Work window.
  test("the Issue row carries Work state and Work actions without a Work window", async ({
    page,
  }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    await expect(page.locator(".workspace-window.surface-work")).toHaveCount(0);

    // SPEC #3885 T-004: the Work state is folded into the row — the attention
    // reason and the PR are the two secondary items under the primary badge, and
    // the Work actions sit in the row's overflow menu while the agent is live.
    // `.issue-preview` in the detail pane also carries data-issue-number, so
    // scope every row assertion to `.knowledge-row`.
    const row = page.locator(".surface-knowledge .knowledge-row[data-issue-number='3671']");
    await expect(row.locator(".knowledge-row-work")).toHaveCount(0);
    await expect(row.locator(".knowledge-row-badge")).toHaveText("Running");
    const secondary = row.locator(".knowledge-row-secondary-item");
    await expect(secondary).toHaveCount(2);
    await expect(secondary.nth(0)).toHaveAttribute("data-kind", "reason");
    await expect(secondary.nth(0)).toHaveText("Waiting on review");
    await expect(secondary.nth(1)).toHaveText("PR #3699 · open");
    await expect(
      row.locator("button[data-action]:not(.knowledge-row-menu-list button)"),
    ).toHaveText(["Windowize"]);
    const menu = row.locator(".knowledge-row-menu");
    await expect(menu).toHaveCount(1);
    await menu.locator("summary").click();
    await expect(menu).toHaveAttribute("open", "");
    // Issue #4886: a background workspace refresh must not close the menu.
    await page.evaluate(() => window.__patchWindow("tab-issue::agent-preview", { dynamic_title: "Background refresh" }));
    await expect(page.locator(".issue-preview-title")).toHaveText("Aster — Background refresh");
    await expect(menu).toHaveAttribute("open", "");
    await expect(menu.locator('[data-action="continue-work"]')).toBeVisible();
    await expect(menu.locator('[data-action="continue-work"]')).toBeEnabled();
    await expect(menu.locator('[data-action="resume-work"]')).toBeEnabled();
    // The backend owns cleanup eligibility; a live agent keeps the action off.
    await expect(menu.locator('[data-action="cleanup-work"]')).toBeDisabled();

    // An Issue with no correlated Work row has no PR chip and no Work actions.
    const other = page.locator(".surface-knowledge .knowledge-row[data-issue-number='3672']");
    await expect(other.locator('.knowledge-row-secondary-item[data-key="pr"]')).toHaveCount(0);
    await expect(other.locator('[data-action="continue-work"]')).toHaveCount(0);

    // SPEC #3885 AC-5: one primary badge, at most two secondary items, at most
    // two visible actions on every row.
    for (const issue of ["3671", "3672", "3673", "3674"]) {
      const each = page.locator(`.surface-knowledge .knowledge-row[data-issue-number='${issue}']`);
      await expect(each.locator(".knowledge-row-badge")).toHaveCount(1);
      expect(await each.locator(".knowledge-row-secondary-item").count()).toBeLessThanOrEqual(2);
      const visibleActions = await each
        .locator("button[data-action]:not(.knowledge-row-menu-list button)")
        .count();
      expect(visibleActions).toBeLessThanOrEqual(2);
      await expect(each.locator(".knowledge-chip")).toHaveCount(0);
      await expect(each.locator(".knowledge-state-chip")).toHaveCount(0);
      await expect(each.locator(".knowledge-monitor-chip")).toHaveCount(0);
    }
  });

  // Issue #3884 AC-1 / AC-3 / AC-5: three auto-launched agents stay inline
  // until opened in Agents, and RUNNING explains where their terminals are.
  test("Issue #3884: auto-launched agents stay inline and RUNNING explains itself", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    await expect(page.locator(".workspace-window:visible")).toHaveCount(1);
    await expect(page.locator("#canvas, #fleet-minimap")).toHaveCount(0);

    await expect(page.locator("#op-strip-running")).toHaveText("3");
    const inline = page.locator("#op-strip-running-inline");
    await expect(inline).toBeVisible();
    await expect(inline).toHaveText("3 in Issues");
    await expect(page.locator(".op-status-strip__cell--running")).toHaveAttribute(
      "title",
      "3 of 3 running agents are inline terminals in the Issue window",
    );

    // Open one in Agents: its terminal remains live and the breakdown drops.
    await page
      .locator(
        ".surface-knowledge [data-issue-number='3671'] .issue-agent-status [data-action='windowize-issue-preview']",
      )
      .click();
    await expect(page.locator(".works-terminal[data-window-id='tab-issue::agent-preview'] .xterm")).toBeVisible();
    await expect(page.locator("#canvas, #fleet-minimap")).toHaveCount(0);
    await expect(page.locator("#op-strip-running")).toHaveText("3");
    await expect(inline).toHaveText("2 in Issues");
    await chooseInNavigation(page, '.op-rail__surface[data-surface="issues"]');

    // SPEC #3885 T-005 / FR-012: the row keeps the Issue ↔ agent link as a
    // "Shown in Works" face with no second input face for the PTY.
    const face = page.locator(
      ".surface-knowledge [data-issue-number='3671'] .issue-agent-status",
    );
    await expect(face).toHaveCount(1);
    await expect(face).toHaveClass(/is-in-agents/);
    await expect(face).toContainText("Shown in Monitor");
    await expect(face.locator(".terminal-root")).toHaveCount(0);
    await expect(face.locator("[data-action='windowize-issue-preview']")).toHaveCount(0);
    await expect(
      page.locator(".surface-knowledge [data-issue-number='3671'] .knowledge-row-badge"),
    ).toHaveText("Running");
    await face.locator("[data-action='focus-surface-window']").click();
    await expect(page.locator(".works-terminal[data-window-id='tab-issue::agent-preview'] .xterm")).toBeVisible();
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__knowledgeLoadMessages
            .filter((message) => message.kind === "focus_window")
            .map((message) => message.id)
            .at(-1),
        ),
      )
      .toBe("tab-issue::agent-preview");

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  // Issue #3884 AC-6 (PM ruling): every launched Issue row carries a read-only
  // status row — name, state, last activity line, elapsed — without selection.
  test("Issue #3884: each launched Issue row shows a read-only agent status row", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    const statusRows = page.locator(".surface-knowledge .issue-agent-status");
    await expect(statusRows).toHaveCount(3);
    for (const [issue, id] of [
      ["3671", "tab-issue::agent-preview"],
      ["3672", "tab-issue::agent-preview-2"],
      ["3673", "tab-issue::agent-preview-3"],
    ]) {
      const row = page.locator(
        `.surface-knowledge [data-issue-number='${issue}'] .issue-agent-status`,
      );
      await expect(row).toHaveAttribute("data-window-id", id);
      // SPEC #3885 AC-5: the agent state is the Issue row's single primary badge.
      await expect(row.locator(".knowledge-monitor-chip")).toHaveCount(0);
      await expect(
        page.locator(`.surface-knowledge [data-issue-number='${issue}'] .knowledge-row-badge`),
      ).toHaveText("Running");
      await expect(row.locator(".terminal-root")).toHaveCount(0);
    }
    await expect(
      page.locator(".surface-knowledge [data-issue-number='3674'] .issue-agent-status"),
    ).toHaveCount(0);
    // Unselected rows carry the status row too (3672 / 3673 are not selected).
    await expect(page.locator(".surface-knowledge .knowledge-row.selected")).toHaveCount(1);

    const first = page.locator(
      ".surface-knowledge [data-issue-number='3671'] .issue-agent-status",
    );
    await expect(first.locator(".issue-agent-status-title")).toHaveText("Aster — Issue #3671 agent");
    await expect(first.locator(".issue-card-output-text")).toHaveText("Waiting for output");
    await expect(first.locator(".issue-agent-status-elapsed")).toHaveText("<1m");
    await expect(page.locator(".surface-knowledge .knowledge-list")).not.toContainText(
      /preview/i,
    );

    // Clicking the status row is not a selection gesture.
    await first.hover();
    await first.locator(".issue-card-output-text").click();
    await expect(page.locator(".surface-knowledge .knowledge-row.selected")).toHaveAttribute(
      "data-issue-number",
      "3671",
    );

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  // SPEC #3885 AC-14 / US-7 (Issue #4082 T-018): list ⇄ split without losing the PTY.
  test("Issue #4082: the Issue window switches between list and split views on the same PTY", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);

    const root = page.locator(".surface-knowledge .issue-bridge-root");
    await expect(root).toHaveAttribute("data-view-mode", "list");
    await expect(page.locator(".surface-knowledge .issue-agent-status")).toHaveCount(3);
    await page.evaluate(() => window.__emitAgentOutput("split-view keeps this line"));
    await expect(page.locator(".surface-knowledge .issue-preview .terminal-root")).toContainText(
      "split-view keeps this line",
    );

    await page.locator(".surface-knowledge [data-issue-view='split']").click();
    await expect(root).toHaveAttribute("data-view-mode", "split");
    const pairs = page.locator(".surface-knowledge .issue-split-pair");
    await expect(pairs).toHaveCount(3);
    await expect(pairs.nth(0)).toHaveAttribute("data-issue-number", "3671");
    await expect(pairs.nth(0)).toHaveAttribute("data-window-id", "tab-issue::agent-preview");
    await expect(pairs.nth(0)).toHaveClass(/selected/);
    await expect(page.locator(".surface-knowledge .issue-agent-status")).toHaveCount(0);
    await expect(page.locator(".surface-knowledge .issue-preview")).toHaveCount(0);
    for (let index = 0; index < 3; index += 1) {
      await expect(pairs.nth(index).locator(".issue-split-terminal .terminal-root")).toBeVisible();
      await expect(pairs.nth(index).locator(".knowledge-row-badge")).toHaveText("Running");
    }
    // The scrollback moved with the runtime.
    const pairTerminal = pairs.nth(0).locator(".issue-split-terminal .terminal-root");
    await expect(pairTerminal).toContainText("split-view keeps this line");
    // Refreshing Issue details must not steal the split view's interactive terminal.
    await expect(page.getByRole("button", {name:"Output",exact:true})).toHaveCount(0);
    await pairs.nth(0).locator(".issue-split-title").click();
    await expect(page.locator(".knowledge-detail-pane")).toContainText("Issue preview fixture body");
    await expect(pairTerminal).toContainText("split-view keeps this line");
    await expect(page.locator(".knowledge-detail-pane .terminal-root")).toHaveCount(0);
    // The pair's terminal is interactive: keystrokes reach the PTY.
    await expect
      .poll(
        () =>
          page.evaluate(
            () => window.__gwtTerminalTestApi.metrics("tab-issue::agent-preview").isReady,
          ),
        { timeout: 15_000 },
      )
      .toBe(true);
    await pairTerminal.click();
    await page.keyboard.type("ls");
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__knowledgeLoadMessages
            .filter((message) => message.kind === "terminal_input")
            .map((message) => message.id),
        ),
      )
      .toContain("tab-issue::agent-preview");

    // Expand / shrink a pair in place (T-005).
    const sizeToggle = pairs.nth(0).locator("[data-action='toggle-pair-size']");
    await sizeToggle.click();
    await expect(pairs.nth(0)).toHaveAttribute("data-size", "expanded");
    await expect(pairs.nth(1)).toHaveAttribute("data-size", "normal");
    await pairs.nth(0).locator("[data-action='toggle-pair-size']").click();
    await expect(pairs.nth(0)).toHaveAttribute("data-size", "normal");

    // Back to the list: status rows, the read-only mirror, the selection.
    await page.locator(".surface-knowledge [data-issue-view='list']").click();
    await expect(root).toHaveAttribute("data-view-mode", "list");
    await expect(page.locator(".surface-knowledge .issue-split-pair")).toHaveCount(0);
    await expect(page.locator(".surface-knowledge .issue-agent-status")).toHaveCount(3);
    await expect(page.locator(".surface-knowledge .knowledge-row.selected")).toHaveAttribute(
      "data-issue-number",
      "3671",
    );
    const mirror = page.locator(".surface-knowledge .issue-preview");
    await expect(mirror).toHaveAttribute("data-window-id", "tab-issue::agent-preview");
    await expect(mirror.locator(".terminal-root")).toContainText("split-view keeps this line");
    const lifecycle = await page.evaluate(() =>
      window.__knowledgeLoadMessages
        .filter((message) => ["close_window", "stop_window", "restart_window"].includes(message.kind))
        .map((message) => message.kind),
    );
    expect(lifecycle).toEqual([]);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  // SPEC #3885 US-4 (Issue #4082 T-005): Windowize from the split view.
  test("Issue #4082: Windowize from the split view opens Works and leaves its linked face", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });
    page.on("pageerror", (error) => pageErrors.push(String(error)));
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);
    await page.locator(".surface-knowledge [data-issue-view='split']").click();
    const pair = page.locator(".surface-knowledge .issue-split-pair[data-issue-number='3671']");
    await expect(pair.locator(".issue-split-terminal .terminal-root")).toBeVisible();

    await pair.locator("[data-action='windowize-issue-preview']").click();
    const agentWindow = page.locator(
      ".workspace-window.surface-terminal[data-id='tab-issue::agent-preview']",
    );
    await expect(agentWindow).toBeAttached();
    await expect(page.locator(".works-terminal[data-window-id='tab-issue::agent-preview'] .xterm")).toBeVisible();
    await chooseInNavigation(page, '.op-rail__surface[data-surface="issues"]');
    await expect(pair).toBeVisible();
    await expect(pair).toHaveClass(/is-in-agents/);
    await expect(pair.locator(".issue-split-placeholder")).toContainText("Shown in Monitor");
    await expect(pair.locator(".terminal-root")).toHaveCount(0);
    await expect(pair.locator("[data-action='focus-surface-window']")).toBeVisible();
    await expect(page.locator(".surface-knowledge .issue-split-pair")).toHaveCount(3);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  // SPEC #3885 T-020 (Issue #4082): the backend's agent start time drives the elapsed label.
  test("Issue #4082: the status row elapsed time follows the backend agent start time", async ({
    page,
  }) => {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installIssuePreviewBackend(page);

    await page.goto(liveUrl || APP_URL);
    await openIssueOutput(page);
    const elapsed = page.locator(
      ".surface-knowledge [data-issue-number='3671'] .issue-agent-status-elapsed",
    );
    await expect(elapsed).toHaveText("<1m");
    // Let every incidental re-render (detail / entries replies) land first, so
    // only the start-time broadcast below can change the label: the render key
    // itself must notice `runtime_started_at_ms`.
    await page.waitForTimeout(1000);

    await page.evaluate(() =>
      window.__patchWindow("tab-issue::agent-preview", {
        runtime_started_at_ms: Date.now() - 125 * 60_000,
      }),
    );
    await expect(elapsed).toHaveText("2h 05m");
    await expect(
      page.locator(".surface-knowledge [data-issue-number='3672'] .issue-agent-status-elapsed"),
    ).toHaveText("<1m");
  });
});

async function openIssueOutput(page: Page) {
  await chooseInNavigation(page, '.op-rail__surface[data-surface="issues"]');
  // #5321: the read-only mirror opens only after an explicit card selection.
  if (!await page.locator(".surface-knowledge .knowledge-detail-pane").isVisible()) {
    await page.locator(".surface-knowledge .knowledge-row[data-issue-number='3671'] .knowledge-row-select").click();
  }
  await page.getByRole("button", { name: "Output", exact: true }).click();
}

async function installIssuePreviewBackend(page, { agentStatus = "running", issueHeight = 860, includeWorkProjection = true } = {}) {
  await page.addInitScript(
    ({ agentStatus: status, projectKey, issueHeight, includeWorkProjection }) => {
      window.__knowledgeLoadMessages = [];

      const issueWindow = {
        id: "tab-issue::issue-1",
        title: "Issues",
        preset: "issue",
        geometry: { x: 40, y: 60, width: 1400, height: issueHeight },
        z_index: 1,
        status: "running",
        persist: true,
        purpose_title: null,
        dynamic_title: null,
        dynamic_title_detail: null,
        agent_id: null,
        agent_color: null,
        tab_group_id: null,
        tab_group_active: false,
      };

      const agentWindow = (id, issueNumber, title) => ({
        id,
        session_id: `${id}-session`,
        agent_name: { 3671: "Aster", 3672: "Birch", 3673: "Cedar" }[issueNumber],
        title,
        preset: "agent",
        geometry: { x: 120, y: 120, width: 1280, height: 800 },
        z_index: 2,
        status,
        persist: true,
        purpose_title: title,
        dynamic_title: null,
        dynamic_title_detail: null,
        agent_id: "codex",
        agent_color: null,
        tab_group_id: null,
        tab_group_active: false,
        // SPEC #3885 FR-011: the Issue a window belongs to is durable and survives
        // Windowize, so the canvas face can carry the Issue header.
        linked_issue_number: issueNumber,
        placement: {
          kind: "issue_preview",
          issue_window_id: "tab-issue::issue-1",
          issue_number: issueNumber,
        },
      });

      let windows = [
        issueWindow,
        {
          ...agentWindow("tab-issue::agent-preview", 3671, "Issue #3671 agent"),
          dynamic_title_detail: "Running cargo test",
        },
        agentWindow("tab-issue::agent-preview-2", 3672, "Issue #3672 agent"),
        agentWindow("tab-issue::agent-preview-3", 3673, "Issue #3673 agent"),
      ];
      // Fixture-controlled child proof is separate from window metadata/status.
      let liveAgents = [
        { window_id: "tab-issue::agent-preview", session_id: "tab-issue::agent-preview-session", runtime_incarnation: 1, is_pm: false, issue_number: 3671 },
        { window_id: "tab-issue::agent-preview-2", session_id: "tab-issue::agent-preview-2-session", runtime_incarnation: 1, is_pm: false, issue_number: 3672 },
        { window_id: "tab-issue::agent-preview-3", session_id: "tab-issue::agent-preview-3-session", runtime_incarnation: 1, is_pm: false, issue_number: 3673 },
      ];
      const localActivityProjection = () => ({ ...(includeWorkProjection ? activeWorkProjection : {
        id: "local-activity", active_works: [], agents: [], works: [], unassigned_agents: [], journal_entries: [],
      }), local_agent_activity: {
        project_key: projectKey, host_id: "preview-fixture-host", observed_at: new Date().toISOString(),
        agents: liveAgents,
      } });

      const workspaceState = () => ({
        kind: "workspace_state",
        workspace: {
          app_version: "playwright",
          tabs: [
            {
              id: "tab-issue",
              title: "Fixture Project",
              project_root: "/fixture",
              project_key: projectKey,
              kind: "git",
              workspace: {
                viewport: { x: 0, y: 0, zoom: 1 },
                windows: windows.map((entry) => ({ ...entry })),
              },
            },
          ],
          active_tab_id: "tab-issue",
          recent_projects: [],
        },
      });

      const entries = [3671, 3672, 3673, 3674].map((number) => ({
        number,
        title: `Issue #${number}`,
        state: "open",
        meta: "Auto-launch fixture",
        labels: ["bug"],
        linked_branch_count: 0,
        match_score: 100,
        is_spec: false,
        monitor_state: "launched",
        queue_position: null,
        exclusion_reason: null,
        // SPEC-3671 FR-012: the backend-computed Issue -> Work correlation.
        related_work_refs: [
          { id: `work-${number}`, branch: `work/issue-${number}`, updated_at: "" },
        ],
      }));

      // SPEC-3671 FR-012: the active Work projection the frontend already
      // receives. The Issue row joins it; it is never re-derived.
      const activeWorkProjection = {
        id: "projection-1",
        title: "Fixture Project",
        status_category: "active",
        status_text: "",
        board_refs: [],
        journal_entries: [],
        works: [],
        agents: [],
        unassigned_agents: [],
        active_works: [
          {
            id: "work-3671",
            title: "Issue window as the primary surface",
            status_category: "blocked",
            status_text: "Implementing P4",
            blocked_reason: "Waiting on review",
            lifecycle_state: "active",
            active_agents: 1,
            blocked_agents: 1,
            branch: "work/issue-3671",
            worktree_path: "/fixture/work/issue-3671",
            pr_number: 3699,
            pr_url: "https://example.invalid/pull/3699",
            pr_state: "open",
            board_refs: [],
            agents: [],
            works: [],
            cleanup_candidate: null,
            cleanup_blocked_reason: "live_agent",
            updated_at: "2026-08-19T00:00:00Z",
          },
        ],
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
          window.__fixtureSocket = this;
          setTimeout(() => {
            this.readyState = FixtureWebSocket.OPEN;
            this.dispatchEvent(new Event("open"));
          }, 0);
        }

        send(raw) {
          const message = JSON.parse(raw);
          window.__knowledgeLoadMessages.push(message);
          if (message.kind === "frontend_ready") {
            this.emit(workspaceState());
            // SPEC #5016 AC-HS1: like the backend, publish the agent aggregate
            // that the status strip renders.
            const agentStatuses = windows.filter((entry) => entry.id.includes("agent")).map((entry) => entry.status);
            const count = (...states) => agentStatuses.filter((status) => states.includes(status)).length;
            this.emit({ kind: "project_agent_aggregate", aggregate: {
              running_count: count("running", "starting"), block_count: count("waiting", "stopped", "interrupted", "error"),
              idle_count: count("idle"), error_count: count("error"), unread: false, revision: 1,
            } });
            this.emit({
              kind: "active_work_projection",
              projection: localActivityProjection(),
            });
            return;
          }
          if (message.kind === "load_knowledge_bridge") {
            this.emit({
              kind: "knowledge_entries",
              id: message.id,
              knowledge_kind: message.knowledge_kind,
              request_id: message.request_id,
              entries,
              selected_number: 3671,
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
                state: "open",
                subtitle: "Cached Issue detail",
                labels: ["bug"],
                launch_issue_number: message.number,
                related_works: [{ id: "related-agent-work", title: "Related implementation",
                  agents: [{ session_id: "related-session", agent_id: "codex", display_name: "Codex",
                    agent_name: "Aster", sessions: [] }] }],
                sections: [
                  {
                    title: "Description",
                    body: "Issue preview fixture body",
                    body_html: "<p>Issue preview fixture body</p>",
                  },
                ],
              },
            });
            return;
          }
          if (message.kind === "undock_agent_window") {
            // The backend answers a Windowize by moving the window to the canvas.
            windows = windows.map((entry) =>
              entry.id === message.id
                ? { ...entry, placement: { kind: "canvas" } }
                : entry,
            );
            this.emit(workspaceState());
            return;
          }
          if (message.kind === "close_window") {
            windows = windows.filter(entry => entry.id !== message.id);
            this.emit(workspaceState());
            return;
          }
          if (message.kind === "dock_agent_window_to_issue") {
            // SPEC #3885 FR-012: the inverse transition. The window already knows
            // its Issue, so the backend resolves the host Issue window itself.
            const groupId = windows.find(entry => entry.id === message.id)?.tab_group_id;
            windows = windows.map((entry) =>
              entry.id === message.id
                ? {
                    ...entry,
                    tab_group_id: null,
                    tab_group_active: false,
                    placement: {
                      kind: "issue_preview",
                      issue_window_id: "tab-issue::issue-1",
                      issue_number: entry.linked_issue_number,
                    },
                  }
                : entry,
            );
            // Model the backend's detach/normalize response; Rust tests exercise
            // the real transition rather than this deterministic WebSocket fixture.
            if (groupId) {
              const remaining = windows.filter(entry => entry.tab_group_id === groupId);
              remaining.forEach((entry, index) => {
                entry.tab_group_id = remaining.length > 1 ? groupId : null;
                entry.tab_group_active = remaining.length > 1 && index === 0;
              });
            }
            this.emit(workspaceState());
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

      window.__emitAgentOutput = (text, id = "tab-issue::agent-preview") => {
        window.__fixtureSocket?.emit({
          kind: "terminal_output",
          id,
          data_base64: btoa(`${text}\r\n`),
        });
      };
      // Issue #4082 (SPEC #3885 T-020): let a spec change one window's wire fields
      // the way a backend broadcast would.
      window.__removeFixtureWindow = (id) => {
        windows = windows.filter(entry => entry.id !== id);
        window.__fixtureSocket?.emit(workspaceState());
      };
      window.__patchWindow = (id, patch) => {
        windows = windows.map((entry) => (entry.id === id ? { ...entry, ...patch } : entry));
        window.__fixtureSocket?.emit(workspaceState());
      };
      window.__patchLiveAgent = (id, patch) => {
        liveAgents = patch === null ? liveAgents.filter(agent => agent.window_id !== id)
          : liveAgents.map(agent => agent.window_id === id ? { ...agent, ...patch } : agent);
        window.__fixtureSocket?.emit({ kind: "active_work_projection_patch", projection: localActivityProjection() });
      };
      // Expose the terminal test bridge (readiness / buffer probes).
      window.__gwtPlaywrightTestBridge = true;

      Object.defineProperty(window, "WebSocket", {
        configurable: true,
        value: FixtureWebSocket,
      });
    },
    { agentStatus, issueHeight, includeWorkProjection, projectKey: new URL(liveUrl || APP_URL).pathname.split("/")[2] },
  );
}
