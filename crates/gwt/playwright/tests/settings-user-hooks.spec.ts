/* Issue #7730 (SPEC #7007 item 210) — the person's own scripts, in the settings
 * of the project.
 *
 * AC-1: the scripts added for the project are listed, with what is wrong.
 * AC-2: a script is added from when it runs and where it is.
 * tools-and-accounts FR-030: what gwt could not repair is on the tool's row,
 * and what it leaves alone is on the tool's own page.
 *
 * Runs against the embedded frontend with a stub backend, in both themes,
 * with zero console / page errors.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";

type Hook = { timing: string; script: string; state: string };

async function installHookBackend(page: Page, hooks: Hook[]) {
  await page.addInitScript(({ hooks, appOrigin, theme }) => {
    // Init scripts can also run in the opaque document before app navigation.
    if (location.origin === appOrigin) localStorage.setItem("gwt:ui:theme", theme);
    (window as any).__gwtPlaywrightTestBridge = true;
    let current = hooks as any[];
    const sent: unknown[] = [];
    (window as any).__hooksSent = sent;
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [{
          id: "tab-1", title: "Hooks Fixture", project_root: "/fixture",
          project_key: location.pathname.split("/")[2], kind: "git",
          workspace: {
            viewport: { x: 0, y: 0, zoom: 1 },
            windows: [{
              id: "settings-fixture", title: "Settings", preset: "settings", status: "running",
              persist: true, z_index: 1, geometry: { x: 40, y: 40, width: 900, height: 760 },
            }],
          },
        }],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      constructor(url: string) {
        super();
        (this as any).url = url;
        (this as any).readyState = FixtureWebSocket.CONNECTING;
        setTimeout(() => {
          (this as any).readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        sent.push(message);
        if (message.kind === "frontend_ready") this.emit(workspaceState);
        if (message.kind === "list_supported_agents") this.emit({ kind: "supported_agent_list", auto_update: false, agents: [
          { id: "claude", name: "Claude Code", installed: true, installed_version: "2.1.3", update_available: false },
          { id: "codex", name: "Codex", installed: true, installed_version: "0.164.0", update_available: false },
        ] });
        if (message.kind !== "get_hook_doctor" && message.kind !== "update_user_hooks") return;
        let changeError: string | null = null;
        const change = message.change;
        if (change?.action === "register") {
          const script = `/fixture/${change.script}`;
          if (change.script === "missing.sh") changeError = `No file exists at ${script}.`;
          else current = current.concat([{ timing: change.timing, script, state: "ready" }]);
        }
        if (change?.action === "remove") {
          current = current.filter(hook => !(hook.timing === change.timing && hook.script === change.script));
        }
        this.emit({
          kind: "hook_doctor", project_root: "/fixture", request_id: message.request_id, error: null,
          report: {
            configuration_audit: { configs: [
              { provider: "claude", path: "/fixture/.claude/settings.local.json", state: "invalid_json", error: "expected value at line 1 column 1" },
              { provider: "codex", path: "/fixture/.codex/hooks.json", state: "present",
                unverified_hooks: [{ event: "Stop", group: 1, handler: 0, reason: "" }] },
            ] },
            codex_hook_audit: { trust: { disabled_gwt_hooks: ["/fixture/.codex/hooks.json:pre_tool_use:0:0"] } },
            user_hooks: { hooks: current, error: null, change_error: changeError },
          },
        });
      }
      close() {
        (this as any).readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }
      emit(payload: unknown) {
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })), 0);
      }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, {
    hooks, appOrigin: new URL(APP_URL).origin,
    theme: test.info().project.name.includes("light") ? "light" : "dark",
  });
}

test.describe("The scripts of a project, and the tools gwt cannot follow", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  async function openPage(page: Page, theme: string, hooks: Hook[]) {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(String(error)));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    await installEmbeddedRoutes(page);
    await installHookBackend(page, hooks);
    await page.goto(APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect(page.locator('.workspace-window[data-preset="settings"]')).toBeVisible();
    return errors;
  }
  const themeOf = (name: string) => name.includes("light") ? "light" : "dark";

  test("scripts are listed, added, refused with a reason and removed (AC-1, AC-2)", async ({ page }, info) => {
    const theme = themeOf(info.project.name);
    const errors = await openPage(page, theme, [{ timing: "session_start", script: "/gone/setup.sh", state: "missing" }]);
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } })));
    const panel = page.getByRole("region", { name: "Your scripts" });
    const rows = panel.locator('[data-role="user-hook"]');
    await expect(rows).toHaveCount(1);
    await expect(rows.nth(0)).toContainText("setup.sh");
    await expect(rows.nth(0)).toContainText("The file is not there. gwt does not start it.");

    const when = panel.getByLabel("When", { exact: true });
    const script = panel.getByLabel("Script", { exact: true });
    const add = panel.getByRole("button", { name: "Add script", exact: true });
    await expect(add).toBeDisabled();
    await when.selectOption("stop");
    await script.fill(".gwt/hooks/notify.sh");
    await add.click();
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(1)).toContainText("When an agent has answered");
    await expect(script).toHaveValue("");
    await script.fill("missing.sh");
    await add.click();
    await expect(panel.getByRole("alert")).toHaveText("No file exists at /fixture/missing.sh.");
    await expect(script).toHaveValue("missing.sh");
    await expect(when).toHaveValue("stop");
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await panel.scrollIntoViewIfNeeded();
      const path = info.outputPath(`project-scripts-${width}-${theme}.png`);
      await page.screenshot({ path });
      await info.attach(`project-scripts-${width}`, { path, contentType: "image/png" });
    }
    await page.setViewportSize({ width: 1440, height: 900 });

    const remove = rows.nth(0).getByRole("button", { name: "Remove /gone/setup.sh: When a session starts", exact: true });
    await remove.click();
    const asked = page.getByRole("alertdialog", { name: "Remove this script" });
    await expect(asked).toContainText("The file stays.");
    await expect(asked.getByRole("button", { name: "Cancel" })).toBeFocused();
    await page.screenshot({ path: info.outputPath("confirm-sheet.png") });
    await page.keyboard.press("Escape");
    await expect(asked).toHaveCount(0);
    await expect(rows).toHaveCount(2);
    await remove.click();
    await asked.getByRole("button", { name: "Remove" }).click();
    await expect(rows).toHaveCount(1);
    expect(errors, "zero console and page errors").toEqual([]);
  });

  test("a project without scripts says so, and there is no hooks tab", async ({ page }, info) => {
    const errors = await openPage(page, themeOf(info.project.name), []);
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } })));
    await expect(page.getByRole("region", { name: "Your scripts" })).toContainText("None yet.");
    await expect(page.locator('[data-settings-tab="hooks"], [data-tool-section="hooks"]')).toHaveCount(0);
    expect(errors, "zero console and page errors").toEqual([]);
  });

  test("a tool gwt cannot follow says why on its own row", async ({ page }, info) => {
    const theme = themeOf(info.project.name);
    const errors = await openPage(page, theme, []);
    await chooseInNavigation(page, '[data-destination="environments"]');
    await page.getByRole("navigation", { name: "Tool sections" }).getByText("Tools", { exact: true }).click();
    const problem = page.locator('[data-setup-check="claude"]').getByRole("alert");
    await expect(problem).toContainText("gwt cannot follow this tool in this project. /fixture/.claude/settings.local.json is not valid JSON");
    await expect(page.locator('[data-setup-check="codex"]').getByRole("alert")).toHaveCount(0);
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      const path = info.outputPath(`tool-problem-${width}-${theme}.png`);
      await page.screenshot({ path });
      await info.attach(`tool-problem-${width}`, { path, contentType: "image/png" });
    }
    expect(errors, "zero console and page errors").toEqual([]);
  });

  test("hooks gwt leaves alone are on the page of their tool, not on its row", async ({ page }, info) => {
    const theme = themeOf(info.project.name);
    const errors = await openPage(page, theme, []);
    await chooseInNavigation(page, '[data-destination="environments"]');
    await page.getByRole("navigation", { name: "Tool sections" }).getByText("Tools", { exact: true }).click();
    const row = page.locator('[data-setup-check="codex"]');
    await expect(row).not.toContainText("hook");
    await row.getByRole("button", { name: "Details for Codex", exact: true }).click();
    const left = page.getByRole("region", { name: "Hooks gwt leaves alone" });
    await expect(left).toContainText("Stop · entry 2, hook 1 · /fixture/.codex/hooks.json");
    await expect(left).toContainText("You turned these gwt hooks off in Codex.");
    await expect(left).toContainText("PreToolUse · entry 1, hook 1 · /fixture/.codex/hooks.json");
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await left.scrollIntoViewIfNeeded();
      expect(await left.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
      const path = info.outputPath(`tool-hooks-left-${width}-${theme}.png`);
      await page.screenshot({ path });
      await info.attach(`tool-hooks-left-${width}`, { path, contentType: "image/png" });
    }
    expect(errors, "zero console and page errors").toEqual([]);
  });
});
