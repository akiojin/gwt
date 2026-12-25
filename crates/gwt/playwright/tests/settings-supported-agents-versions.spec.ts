/** Issue #7496 / SPEC #1921: what is left to do after gwt installed a tool. */
import { expect, test } from "@playwright/test";
import {
  gotoLiveGwt,
  openLiveGwtProject,
  withLiveGwtBackendLock,
} from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";
const PROJECT = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? process.cwd();
const codex = {
  id: "codex", name: "Codex", install_supported: true, update_check_error: null,
  install: { command: "npm install -g @openai/codex", source: "npm", replaces: false },
};
const snapshot = { kind: "supported_agent_list", auto_update: false, maintenance_pending: false };

test.describe("Installing a tool (isolated live backend)", () => {
  test.skip(!BASE, "requires browser-check checkout and fresh HOME");
  test.use({ viewport: { width: 1440, height: 1000 } });
  test.setTimeout(120_000);

  test("shows shell PATH setup after a successful catalog installation", async ({ page }, info) => {
    test.skip(!process.env.GWT_7496_PATH_FIXTURE, "requires the isolated npm install fixture");
    expect(process.env.GWT_PLAYWRIGHT_CHECK_HOME, "the fixture must identify its isolated installation home").toBeTruthy();
    await withLiveGwtBackendLock(BASE, info, async () => {
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      const theme = info.project.name.endsWith("light") ? "light" : "dark";
      await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
      // Only the catalog is deterministic; the install action and completion
      // message pass through the checkout's actual maintenance backend.
      await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
        const server = socket.connectToServer();
        let installed = false;
        const catalog = () => JSON.stringify({ ...snapshot, agents: [{
          ...codex, installed, installed_version: installed ? "codex-cli 1.2.3" : null,
          available_version: "1.2.3", update_available: false, up_to_date: installed,
        }] });
        socket.onMessage(message => {
          const payload = typeof message === "string" ? JSON.parse(message) : null;
          if (payload?.kind === "list_supported_agents") socket.send(catalog());
          else server.send(message);
        });
        server.onMessage(message => {
          const payload = typeof message === "string" ? JSON.parse(message) : null;
          if (payload?.kind === "supported_agent_maintenance" && payload.success) installed = true;
          socket.send(payload?.kind === "supported_agent_list" ? catalog() : message);
        });
      });
      await gotoLiveGwt(page, BASE, { enableTestBridge: true });
      await openLiveGwtProject(page, PROJECT);
      // The link of earlier versions leads to the new screen.
      await page.evaluate(() => document.dispatchEvent(
        new CustomEvent("settings:open", { detail: { target: "supported-agents" } }),
      ));
      const tools = page.locator(".exec-env");
      const row = tools.locator('[data-setup-check="codex"]');
      await row.getByRole("button", { name: "Install: Codex", exact: true }).click();
      await row.getByRole("button", { name: "Install now: Codex", exact: true }).click();
      const status = row.locator(".gwt-initial__more > p");
      await expect(status).toContainText("Installed Codex", { timeout: 30_000 });
      await expect(status).toContainText("terminal's PATH");
      await expect(status).toContainText("command not found");
      await expect(status).toContainText(`export PATH='${process.env.GWT_PLAYWRIGHT_CHECK_HOME}/.local/bin':"$PATH"`);
      await expect(status).not.toContainText('"$HOME"');
      await expect(status).toContainText("~/.zshrc");
      await expect(status).toContainText("~/.bashrc");
      await expect(status).toContainText("fish_add_path");
      await expect(status).toContainText("codex --version");
      await expect(status).not.toContainText("redacted");
      await expect(row).toHaveAttribute("data-state", "ready");
      expect(await status.evaluate(element => ({
        wraps: getComputedStyle(element).whiteSpace !== "nowrap",
        fits: element.scrollWidth <= element.clientWidth,
      }))).toEqual({ wraps: true, fits: true });
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      const screenshotPath = info.outputPath(`install-shell-path-${theme}.png`);
      await tools.screenshot({ path: screenshotPath });
      await info.attach(`install-shell-path-${theme}`, {
        path: screenshotPath, contentType: "image/png",
      });
      expect(errors, "zero console and page errors").toEqual([]);
    });
  });
});
