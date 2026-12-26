import { expect, test, type Page } from "@playwright/test";
import { readFile } from "node:fs/promises";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { agentTerminal, openAgent } from "./_helpers/agent-entry";
import { tellNotices } from "./_helpers/notices";

const interruptedBase = process.env.GWT_PLAYWRIGHT_BASE_URL;
const interruptedAppUrl = interruptedBase ? new URL(new URL(APP_URL).pathname, interruptedBase).href : APP_URL;

// SPEC #3340 T-014/T-015/T-018: `interrupted` is a first-class runtime state.
// It must render as Interrupted (not fall back to Running), never project as
// done, and leave no stale chip class once the window recovers.
const browserErrors = new WeakMap<Page, string[]>();

test.beforeEach(async ({ page }, testInfo) => {
  const errors: string[] = [];
  browserErrors.set(page, errors);
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  const theme = testInfo.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript((theme) => {
    localStorage.setItem("gwt:ui:theme", theme);
  }, theme);
  await page.addInitScript(() => {
    class FixtureSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      constructor(public readonly url: string) {
        super();
        setTimeout(() => {
          this.readyState = FixtureSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }
      send(raw: string) {
        if (JSON.parse(raw).kind !== "frontend_ready") return;
        this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({
          kind: "workspace_state",
          workspace: {
            app_version: "playwright",
            tabs: [{
              id: "tab-1", title: "Interrupted fixture",
              project_key: location.pathname.split("/").filter(Boolean).at(-1),
              project_root: "/fixture", kind: "git",
              workspace: {
                viewport: { x: 0, y: 0, zoom: 1 },
                windows: [{
                  id: "agent-1", title: "Codex", preset: "agent",
                  geometry: { x: 40, y: 80, width: 520, height: 300 },
                  geometry_revision: 0, z_index: 1, status: "interrupted", session_id: "fixture-session",
                  minimized: false, maximized: false, pre_maximize_geometry: null,
                  persist: true, purpose_title: null, dynamic_title: null,
                  dynamic_title_detail: null, agent_id: "codex", agent_color: "cyan",
                  lane_kind: "execution", tab_group_id: null, tab_group_active: false,
                }],
              },
            }],
            active_tab_id: "tab-1", recent_projects: [],
          },
        }) }));
        this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ kind: "active_work_projection", projection: { id: "fixture-local-live", active_works: [], local_agent_activity: { project_key: location.pathname.split("/").filter(Boolean).at(-1), host_id: "interrupted-fixture", observed_at: new Date().toISOString(), agents: [
          { window_id: 'agent-1', session_id: 'fixture-session', runtime_incarnation: 1, is_pm: false, issue_number: null }
        ] } } }) }));
      }
      close() { this.readyState = FixtureSocket.CLOSED; }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureSocket });
  });
  if (!interruptedBase) await installEmbeddedRoutes(page);
  await page.goto(interruptedAppUrl);
  await openAgent(page, "agent-1");
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
});

test.afterEach(({ page }) => {
  expect(browserErrors.get(page), "console and page errors").toEqual([]);
});

test("Issue #7523: recovery failure explains impact and next action without Debug state", async ({ page }, testInfo) => {
  const proof = process.env.GWT_PLAYWRIGHT_ISSUE_7523_EVENTS;
  test.skip(!proof, "requires the Rust recovery regression's actual backend events");
  const events = JSON.parse(await readFile(proof!, "utf8"));
  const operation = events.find((event: any) => event.kind === "window_command_error" && event.operation === "resize");
  expect(operation).toBeTruthy();
  expect(operation.message).toContain("not delivered to the window");
  expect(operation.message).toContain("background process connection is interrupted");
  expect(operation.message).toContain("Reopen the window and check its state");
  expect(operation.message).not.toMatch(/Some\(|Degraded|None/);
  await page.evaluate(detail => {
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail }));
  }, { ...operation, id: "agent-1" });
  await expect(page.locator(".toast-alerts__item").filter({ hasText: "Resize failed" })).toContainText("Reopen the window");
  await page.getByRole("button", { name: /Notifications/ }).click();
  const details = page.locator(".notification-center__details").filter({ hasText: "background process connection is interrupted" });
  await page.locator(".notification-center__item").filter({ has: details }).getByRole("button", { name: "Show details" }).click();
  await expect(details).toBeVisible();
  await expect(details).toContainText(operation.message);
  await expect(details).not.toContainText("Some(");
  await testInfo.attach("recovery-failure", { body: await page.screenshot(), contentType: "image/png" });
});

test("operation failure preserves runtime state while a true PTY error still renders", async ({ page }, testInfo) => {
  const agentWindow = page.locator(".workspace-window[data-id='agent-1']");
  const inject = async (detail: object) => page.evaluate(detail => {
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail }));
  }, detail);
  await inject({ kind: "terminal_status", id: "agent-1", status: "running", detail: null });
  const proof = process.env.GWT_PLAYWRIGHT_ISSUE_3340_EVENTS;
  const events = proof ? JSON.parse(await readFile(proof, "utf8")) : [
    { kind: "window_command_error", operation: "resize", message: "Refresh the project connection and try again." },
    { kind: "terminal_status", status: "error", detail: "actual PTY read failure" },
  ];
  const operation = events.find((event: any) => event.kind === "window_command_error" && event.operation === "resize");
  expect(operation).toBeTruthy();
  await inject({ ...operation, id: "agent-1" });
  await expect(page.locator(".toast-alerts__item").filter({ hasText: "Resize failed" })).toBeVisible();
  // SPEC #7007 T-014: the toast body is the typed presentation (impact +
  // next action) for the operation. The raw backend message travels as
  // notification-history details and must not headline the toast.
  await expect(page.locator(".toast-alerts__item").filter({ hasText: "The terminal size may be out of date. Reopen the window to refresh it." })).toBeVisible();
  await expect(page.locator(".toast-alerts__item").filter({ hasText: operation.message })).toHaveCount(0);
  await expect(agentWindow.locator(".status-label")).toHaveText("Running");
  await expect(agentWindow.locator(".status-chip")).not.toHaveClass(/\berror\b/);
  await expect(page.locator(".toast-alerts__item").filter({ hasText: "Agent error" })).toHaveCount(0);
  await testInfo.attach("operation-failure", { body: await page.screenshot({ path: testInfo.outputPath("operation-failure.png") }), contentType: "image/png" });
  await inject({ kind: "terminal_status", id: "agent-1", status: "stopped", detail: null });
  await expect(agentWindow.locator(".status-label")).toHaveText("Stopped");
  await expect(page.locator(".toast-alerts__item").filter({ hasText: "Agent error" })).toHaveCount(0);
  await testInfo.attach("stopped", { body: await page.screenshot({ path: testInfo.outputPath("stopped.png") }), contentType: "image/png" });
  await inject({ kind: "terminal_status", id: "agent-1", status: "running", detail: null });
  const error = events.find((event: any) => event.kind === "terminal_status" && event.status === "error");
  expect(error).toBeTruthy();
  await inject({ ...error, id: "agent-1" });
  await tellNotices(page, { id: "failed", level: "error", title: "Agent error", message: "Codex hit an error.", details: error.detail, window_id: "agent-1" });
  await expect(agentWindow.locator(".status-label")).toHaveText("Error");
  await expect(agentWindow.locator(".status-chip")).toHaveAttribute("title", /actual PTY read failure/);
  // A toast leaves and a tooltip needs a mouse: the window itself says why.
  await expect(agentWindow.locator(".window-reason")).toHaveText("actual PTY read failure");
  const [reason, body] = await Promise.all([".window-reason", ".window-body"].map(part => agentWindow.locator(part).boundingBox()));
  expect(reason!.y + reason!.height, "the reason covers nothing the window shows").toBeLessThanOrEqual(body!.y + 0.5);
  await expect(page.locator(".toast-alerts__item").filter({ hasText: "Agent error" })).toBeVisible();
  await testInfo.attach("pty-error", { body: await page.screenshot({ path: testInfo.outputPath("pty-error.png") }), contentType: "image/png" });
});

test("interrupted window renders Interrupted, never done, and recovers without a stale class", async ({ page }, testInfo) => {
  const agentWindow = page.locator(".workspace-window[data-id='agent-1']");
  const tile = agentTerminal(page, "agent-1");
  await expect(tile).toBeVisible({ timeout: 10_000 });
  const chip = agentWindow.locator(".status-chip");
  await expect(agentWindow.locator(".status-label")).toHaveText("Interrupted");
  await expect(chip).toHaveClass(/\binterrupted\b/);
  await expect(agentWindow).not.toHaveAttribute("data-agent-state", "done");
  await tile.screenshot({ path: testInfo.outputPath("interrupted-window.png") });

  await page.evaluate(() => {
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
      detail: { kind: "window_state", window_id: "agent-1", state: "running" },
    }));
  });
  await expect(agentWindow.locator(".status-label")).toHaveText("Running");
  await expect(chip).toHaveClass(/\brunning\b/);
  await expect(chip).not.toHaveClass(/\binterrupted\b/);
});

test("capacity-ended turn renders Waiting with its reason and recovers", async ({ page }, testInfo) => {
  const agentWindow = page.locator(".workspace-window[data-id='agent-1']");
  const tile = agentTerminal(page, "agent-1");
  await expect(tile).toBeVisible();
  await page.evaluate(() => {
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "terminal_status", id: "agent-1", status: "waiting",
      detail: "Provider API error (codex): Selected model is at capacity — the turn ended and the pane is waiting for input; it resumes when told to continue.",
    } }));
  });
  await expect(agentWindow.locator(".status-label")).toHaveText("Waiting");
  await expect(agentWindow.locator(".status-chip")).toHaveClass(/\bwaiting\b/);
  await expect(agentWindow.locator(".status-chip")).toHaveAttribute("title", /Selected model is at capacity/);
  await expect(agentWindow).not.toHaveAttribute("data-agent-state", "done");
  await tile.screenshot({ path: testInfo.outputPath("capacity-waiting.png") });
  await page.evaluate(() => {
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "terminal_status", id: "agent-1", status: "running", detail: null,
    } }));
  });
  await expect(agentWindow.locator(".status-label")).toHaveText("Running");
  await expect(agentWindow.locator(".status-chip")).not.toHaveAttribute("title", /Selected model is at capacity/);
});

test("Issue #7542: a failed PM launch is shown as not running with a working Restart", async ({ page }, testInfo) => {
  await page.addInitScript(() => { (window as any).__gwtPlaywrightTestBridge = true; });
  await page.reload();
  await expect.poll(() => page.evaluate(() => Boolean((window as any).__gwtPmSettingsTestApi))).toBe(true);
  await page.evaluate(() => {
    const mount = document.createElement("section");
    mount.id = "pm-start-block-mount";
    mount.className = "settings-panel";
    document.body.appendChild(mount);
    (window as any).__gwtPmSettingsTestApi.mount(mount);
  });
  await page.evaluate(detail => {
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail }));
  }, {
    kind: "pm_status", project_key: new URL(page.url()).pathname.split("/").filter(Boolean).at(-1),
    available: true, auto_start: true, paused: false, is_running: false,
    loop_interval_secs: 60, loop_interval_secs_decimal: "60",
    configured_agent_id: "claude", agent_options: [{ id: "claude", name: "Claude Code" }],
    start_block: {
      kind: "launch_failed", permanent: false, restart_clears_it: true,
      reason: "Configured PM still holds its reservation",
      required_operation: "Close any Project Manager window that is still open, then press Restart Project Manager in Settings.",
      observed_at: "2026-11-17T10:00:00Z",
    },
  });
  const panel = page.locator("#pm-start-block-mount");
  // Issue #8511: the start block is the one PM state line.
  const line = panel.locator('[data-role="pm-running-as"]');
  await expect(line).toBeVisible();
  await expect(line).toHaveText(
    "The Project Manager is not running: Configured PM still holds its reservation. "
      + "Close any Project Manager window that is still open, then press Restart Project Manager in Settings.",
  );
  await expect(panel.locator('[data-role="pm-restart"]')).toBeEnabled();
  await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
  await testInfo.attach("pm-launch-failed", { body: await page.screenshot(), contentType: "image/png" });
});
