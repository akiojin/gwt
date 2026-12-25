import { spawn } from "node:child_process";
import { readFile, realpath } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import { gotoLiveGwt, sendLiveGwtEvent } from "./_helpers/live-gwt";

test("Issue #5287 real backend journals the cause of a failed Issue load in errors.list", async ({ page }, info) => {
  test.setTimeout(120_000);
  test.skip(!process.env.GWT_PLAYWRIGHT_BASE_URL, "requires an isolated checkout gwt instance");
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";
  const home = process.env.GWT_PLAYWRIGHT_CHECK_HOME ?? "";
  expect(base, "requires the isolated checkout harness").not.toBe("");
  expect(await realpath(home)).not.toBe(await realpath(homedir()));
  const marker = JSON.parse(await readFile(join(home, "issue-5287-isolated.json"), "utf8"));
  expect(new URL(base).origin).toBe(new URL(marker.url).origin);
  const state = join(home, ".gwt/projects", marker.repo_hash, "project-state");
  expect(JSON.parse(await readFile(join(home, ".gwt/machine-state/pm-settings.json"), "utf8")).settings.auto_start).toBe(false);
  expect(JSON.parse(await readFile(join(state, "issue-monitor.json"), "utf8")).enabled).toBe(false);
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  await page.addInitScript(theme => {
    const send = WebSocket.prototype.send;
    WebSocket.prototype.send = function (data) {
      if (typeof data === "string") {
        const event = JSON.parse(data);
        // Fault this RPC before a completion can race the injected failure.
        // Diagnostic events still reach the real backend and persistent ledger.
        if (event.kind === "load_knowledge_bridge" && event.knowledge_kind === "issue") {
          queueMicrotask(() => window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
            ...event, kind: "knowledge_error", message: `Issue #5287 ${theme} load acceptance cause`,
          } })));
          return;
        }
        if (event.kind === "report_knowledge_error") ((window as any).__availabilityReports ??= []).push(event);
      }
      return send.call(this, data);
    };
  }, theme);
  await gotoLiveGwt(page, base, { enableTestBridge: true });
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  await sendLiveGwtEvent(page, { kind: "create_window", preset: "issue", bounds: { x: 40, y: 40, width: 1200, height: 900 } });
  const window = page.locator('.workspace-window[data-preset="issue"]').last();
  await expect(window).toBeVisible();
  const id = await window.getAttribute("data-id");
  await sendLiveGwtEvent(page, { kind: "focus_window", id });
  await expect(window).toHaveClass(/focused/);
  const loadBadge = window.locator('[data-action="load-failure"]');
  await loadBadge.focus();
  await loadBadge.press("Enter");
  const loadNotice = page.locator(`[data-error-key="issue-window:${id}:load"]`);
  await expect(loadNotice).toBeFocused();
  await expect(loadNotice).toContainText(`Issue #5287 ${theme} load acceptance cause`);
  await page.locator("#op-notifications-button").click();
  const ledger = () => new Promise<any[]>((resolve, reject) => {
    const child = spawn(join(marker.project, "target/debug", process.platform === "win32" ? "gwtd.exe" : "gwtd"), [], {
      cwd: marker.project, windowsHide: true,
      env: { ...process.env, HOME: home, USERPROFILE: home, GWT_SESSION_ID: "", GWT_BIN_PATH: "" },
    });
    let output = "", stderr = "";
    child.stdout.on("data", chunk => { output += chunk; });
    child.stderr.on("data", chunk => { stderr += chunk; });
    child.once("error", reject);
    child.once("close", code => {
      if (code) return reject(new Error(stderr));
      try { resolve(JSON.parse(JSON.parse(output).output).errors); } catch (error) { reject(error); }
    });
    child.stdin.end(JSON.stringify({ schema_version: 1, operation: "errors.list", params: {} }));
  });
  await expect.poll(async () => (await ledger()).filter(row => row.target.window_id === id &&
    row.message.includes(`Issue #5287 ${theme}`)).map(row => row.message).sort(), { timeout: 20_000 }).toEqual([
      `Issue window load failed: Issue #5287 ${theme} load acceptance cause`,
    ].sort());
  await sendLiveGwtEvent(page, { kind: "close_window", id });
  expect(errors, "zero console/page errors").toEqual([]);
});
