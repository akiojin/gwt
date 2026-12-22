import { expect, test } from "@playwright/test";
import { APP_URL, APP_PROJECT_KEY, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { liveGwtProjectUrl } from "./_helpers/live-gwt";
import { openWorks } from "./_helpers/works-entry";

const liveBase = process.env.GWT_PLAYWRIGHT_BASE_URL;
const appUrl = liveBase
  ? new URL(liveBase).pathname === "/" ? liveGwtProjectUrl(liveBase, APP_PROJECT_KEY) : liveBase
  : APP_URL;

test("disconnected terminal typing is discarded with a persistent retype notice", async ({ page }, info) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
  if (!liveBase) await installEmbeddedRoutes(page);
  await page.addInitScript(() => {
    const workspace = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [{
          id: "tab-1", title: "Disconnected input", project_key: location.pathname.split("/").filter(Boolean).at(-1), project_root: "/fixture", kind: "git",
          workspace: {
            viewport: { x: 0, y: 0, zoom: 1 },
            windows: [{
              id: "agent-1", title: "Codex", preset: "agent", agent_id: "codex",
              agent_name: "Codex", session_id: "agent-1-session",
              agent_color: "cyan", status: "idle", z_index: 1,
              geometry: { x: 180, y: 120, width: 720, height: 360 }, geometry_revision: 0,
              minimized: false, maximized: false, pre_maximize_geometry: null, persist: true,
              purpose_title: null, dynamic_title: null, dynamic_title_detail: null,
              tab_group_id: null, tab_group_active: false,
            }],
          },
        }],
        active_tab_id: "tab-1", recent_projects: [],
      },
    };
    const sent = [];
    let online = true;
    let disconnectedSockets = [];
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      static instances = [];
      constructor(url) {
        super();
        this.url = url;
        this.readyState = FixtureWebSocket.CONNECTING;
        FixtureWebSocket.instances.push(this);
        setTimeout(() => { if (online) this.open(); }, 0);
      }
      open() {
        this.readyState = FixtureWebSocket.OPEN;
        this.dispatchEvent(new Event("open"));
        this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(workspace) }));
        this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ kind: "active_work_projection", projection: { id: "fixture-local-live", active_works: [], local_agent_activity: { project_key: location.pathname.split("/").filter(Boolean).at(-1), host_id: "disconnect-fixture", observed_at: new Date().toISOString(), agents: [
          { window_id: 'agent-1', session_id: 'agent-1-session', runtime_incarnation: 1, is_pm: false, issue_number: null }
        ] } } }) }));
      }
      send(raw) {
        if (this.readyState !== FixtureWebSocket.OPEN) throw new Error("send on a closed socket");
        sent.push(JSON.parse(raw));
      }
      close() {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
    window.__disconnectFixture = {
      sent,
      disconnect() {
        online = false;
        disconnectedSockets = FixtureWebSocket.instances.filter(socket => socket.readyState === FixtureWebSocket.OPEN);
        // The transport can stop accepting input before its close event arrives.
        disconnectedSockets.forEach(socket => { socket.readyState = FixtureWebSocket.CLOSING; });
      },
      notifyDisconnect() {
        const sockets = disconnectedSockets;
        disconnectedSockets = [];
        sockets.forEach(socket => socket.close());
      },
      reconnect() {
        online = true;
        FixtureWebSocket.instances.filter(socket => socket.readyState === FixtureWebSocket.CONNECTING)
          .forEach(socket => socket.open());
      },
    };
  });
  await page.goto(appUrl);
  await openWorks(page);
  await page.locator('.work-row[data-window-id="agent-1"] .work-open').click();
  const tile = page.locator(".works-surface:not(.works-surface--preview) .works-terminal[data-window-id='agent-1']");
  await expect(tile).toBeVisible();
  const terminal = tile.locator(".xterm-helper-textarea");
  await expect(terminal).toBeAttached();
  await terminal.focus();
  await page.keyboard.type("before");
  const received = () => page.evaluate(() => window.__disconnectFixture.sent
    .filter(message => message.kind === "terminal_input" && message.id === "agent-1")
    .map(message => message.data).join(""));
  await expect.poll(received).toBe("before");

  // Freeze timers so keyboard input and the notice are checked before the
  // overlay's grace period, without racing a loaded headed browser.
  await page.clock.install();
  await page.clock.pauseAt(new Date(Date.now() + 1000));
  await page.evaluate(() => window.__disconnectFixture.disconnect());
  await expect(terminal).toBeFocused();
  await page.keyboard.type("discard-me");
  const notice = page.locator("[data-toast-id='terminal-input-dropped']");
  await expect(notice).toBeVisible();
  await expect(notice).toContainText("Input not sent");
  await expect(notice).toContainText("Input typed while disconnected was discarded. Retype it after reconnecting.");
  await expect(page.locator(".connection-overlay")).toHaveCount(0);
  expect(await received()).toBe("before");

  // Now deliver close for exactly the captured sockets, revoking Works input.
  await page.evaluate(() => window.__disconnectFixture.notifyDisconnect());
  const terminalStatus = page.locator(".works-surface:not(.works-surface--preview) .works-full-meta");
  await page.clock.runFor(1600);
  await expect(terminalStatus).toContainText("Input unavailable");
  const overlay = page.locator(".react-island .connection-overlay");
  await expect(overlay).toBeVisible();
  await expect(overlay).toHaveRole("alert");
  await expect(overlay).toContainText("Reconnecting...");
  await page.evaluate(() => window.__disconnectFixture.reconnect());
  await page.clock.runFor(100);
  await expect(page.locator(".connection-overlay")).toHaveCount(0);
  await expect(notice).toBeVisible();
  await expect(notice).toContainText("Connection restored");
  await expect(notice).toContainText("Input typed while disconnected was discarded and was not resent. Retype it when ready.");
  expect(await received()).toBe("before");
  // The fresh same-session census restores input in the retained Works terminal.
  await expect(tile).toBeVisible();
  await expect(terminalStatus).toContainText("Interactive");
  await terminal.focus();
  await page.keyboard.type("after");
  await expect.poll(received).toBe("beforeafter");
  await page.clock.runFor(10000);
  await expect(notice).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const screenshot = info.outputPath("reconnected-input-notice.png");
  await page.screenshot({ path: screenshot });
  await info.attach("reconnected-input-notice", { path: screenshot, contentType: "image/png" });
  await notice.getByRole("button", { name: "Dismiss notification", exact: true }).click();
  await page.clock.runFor(500);
  await expect(notice).toHaveCount(0);
  expect(errors, "zero console/page errors").toEqual([]);
});

test("#8126 repeated Project disconnects wait for a fresh workspace before showing recovery", async ({ page }, info) => {
  test.skip(!!liveBase, "Uses the embedded Project endpoint");
  await installEmbeddedRoutes(page);
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
  const sessions: import("@playwright/test").WebSocketRoute[] = [];
  await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
    if (new URL(socket.url()).searchParams.get("repo_hash") !== APP_PROJECT_KEY) return;
    socket.onMessage(message => {
      if (typeof message === "string" && JSON.parse(message).kind === "frontend_ready") sessions.push(socket);
    });
  });
  await page.goto(APP_URL);
  const status = page.locator("#op-status-strip [data-role='connection-label']");
  const overlay = page.locator(".connection-overlay");
  await expect.poll(() => sessions.length).toBe(1);
  await sessions[0].close();
  await expect.poll(() => sessions.length).toBe(2);
  await sessions[1].close();
  await expect(overlay).toBeVisible();
  await expect.poll(() => sessions.length).toBe(3);
  await expect(status).toHaveText("Disconnected");
  await expect(overlay).toBeVisible();
  await page.screenshot({ path: info.outputPath("waiting.png") });
  sessions[2].send(JSON.stringify({
    kind: "workspace_state",
    workspace: {
      app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
      tabs: [{
        id: "tab-1", title: "Recovery", project_key: APP_PROJECT_KEY, project_root: "/fixture", kind: "git",
        workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] },
      }],
    },
  }));
  await expect(status).toHaveText("Connected");
  await expect(overlay).toHaveCount(0);
  await page.screenshot({ path: info.outputPath("recovered.png") });
});

test("#8891 replacing a stable Project connection retries after the first interval", async ({ page }, info) => {
  test.skip(!!liveBase, "Uses the embedded Project endpoint");
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await installEmbeddedRoutes(page);
  await page.clock.install();
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
  const sessions: import("@playwright/test").WebSocketRoute[] = [];
  await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
    if (new URL(socket.url()).searchParams.get("repo_hash") !== APP_PROJECT_KEY) return;
    socket.onMessage(message => {
      if (typeof message === "string" && JSON.parse(message).kind === "frontend_ready" && !sessions.includes(socket)) sessions.push(socket);
    });
  });
  const sync = (socket: import("@playwright/test").WebSocketRoute) => socket.send(JSON.stringify({
    kind: "workspace_state",
    workspace: {
      app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
      tabs: [{
        id: "tab-1", title: "Recovery", project_key: APP_PROJECT_KEY, project_root: "/fixture", kind: "git",
        workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] },
      }],
    },
  }));
  await page.goto(APP_URL);
  const status = page.locator("#op-status-strip [data-role='connection-label']");
  await expect.poll(() => sessions.length).toBe(1);
  await sessions[0].close();
  await expect.poll(() => sessions.length).toBe(2);
  await sessions[1].close();
  await expect.poll(() => sessions.length).toBe(3);
  sync(sessions[2]);
  await expect(status).toHaveText("Connected");
  await page.clock.fastForward(6000);
  // A frame that does not continue the stream makes the page replace its connection.
  sessions[2].send(Buffer.from([0]));
  await expect.poll(() => sessions.length).toBe(4);
  await sessions[3].close();
  await expect(status).toHaveText("Disconnected");
  await page.screenshot({ path: info.outputPath("replacement-lost.png") });
  // The kept delay would be 4000ms. The first interval is 1000ms.
  await expect.poll(() => sessions.length, { timeout: 2500 }).toBe(5);
  sync(sessions[4]);
  await expect(status).toHaveText("Connected");
  await expect(page.locator(".connection-overlay")).toHaveCount(0);
  await page.screenshot({ path: info.outputPath("recovered.png") });
  expect(errors, "zero console/page errors").toEqual([]);
});
