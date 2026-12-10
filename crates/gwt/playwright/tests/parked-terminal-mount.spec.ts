/* Issue #8121 — a terminal window that no pane shows must not open its xterm.
 * Each `terminal.open()` injects stylesheets and measures a cell, so opening
 * one per restored window blocked the page in proportion to the square of the
 * window count; a workspace holding thousands of stopped Shell rows never
 * became interactive.
 */
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

const PARKED_WINDOWS = 40;

test("parked terminal windows mount no xterm until a pane shows them", async ({ page }) => {
  const pageErrors: string[] = [];
  page.on("pageerror", (error) => pageErrors.push(String(error)));
  await installEmbeddedRoutes(page);
  await page.addInitScript((windowCount: number) => {
    try {
      window.sessionStorage.setItem("gwt:ui:briefing", "1");
    } catch {
      /* no-op */
    }
    const windows = Array.from({ length: windowCount }, (_, index) => ({
      id: `project-pane-${index.toString(16).padStart(64, "0")}`,
      title: "Shell",
      preset: "shell",
      z_index: 1,
      status: "stopped",
      persist: true,
      lane_kind: "unknown",
      is_pm: false,
    }));
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [
          {
            id: "tab-1",
            title: "Fixture Project",
            project_key: location.pathname.split("/").filter(Boolean).at(-1),
            project_root: "/fixture",
            kind: "git",
            workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows },
          },
        ],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      url: string;
      readyState = FixtureWebSocket.CONNECTING;

      constructor(url: string) {
        super();
        this.url = url;
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }

      send(raw: string) {
        let message: any = null;
        try {
          message = JSON.parse(raw);
        } catch {
          return;
        }
        if (message?.kind !== "frontend_ready") return;
        setTimeout(() => {
          this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(workspaceState) }));
        }, 0);
      }

      close() {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, PARKED_WINDOWS);

  await page.goto(APP_URL);
  await expect(page.locator(".workspace-window .terminal-root")).toHaveCount(PARKED_WINDOWS);
  const shown = page.locator(".split-pane .workspace-window");
  await expect(shown).toHaveCount(1);
  // The window a pane shows keeps its live terminal.
  await expect(shown.locator(".xterm")).toHaveCount(1);
  await expect(page.locator(".surface-cache .workspace-window")).toHaveCount(PARKED_WINDOWS - 1);
  await expect(page.locator(".surface-cache .xterm")).toHaveCount(0);
  expect(pageErrors).toEqual([]);
});
