/** SPEC-1924 T-618: real snapshot loading and live Logs scope isolation. */
import { mkdir, realpath } from "node:fs/promises";
import { spawnSync } from "node:child_process";
import { homedir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { expect, test } from "@playwright/test";
import {
  clearLiveLaunchWizard,
  gotoLiveGwt,
  openLiveGwtProject,
  sendLiveGwtEvent,
  withLiveGwtBackendLock,
} from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";
const CHECK_HOME = process.env.GWT_PLAYWRIGHT_CHECK_HOME ?? "";

test("Logs Project and Global isolate snapshots and live events", async ({ page }, testInfo) => {
  test.skip(!BASE, "GWT_PLAYWRIGHT_BASE_URL is not set; live E2E skipped");
  expect(CHECK_HOME, "Set GWT_PLAYWRIGHT_CHECK_HOME to the browser-check isolated HOME").not.toBe("");
  expect(await realpath(CHECK_HOME)).not.toBe(await realpath(homedir()));

  await withLiveGwtBackendLock(BASE, testInfo, async () => {
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.on("console", (message) => {
      if (message.type() === "error") errors.push(message.text());
    });
    await page.addInitScript(() => {
      window.WebSocket = new Proxy(window.WebSocket, {
        construct(Target, args) {
          const socket = new Target(...args as ConstructorParameters<typeof WebSocket>);
          socket.addEventListener("message", event => {
            // During the controlled retention check, ordinary server logs
            // would evict fixture rows from the same bounded Global buffer.
            if (!(window as any).__logsRetentionCheck || !event.isTrusted) return;
            const payload = JSON.parse(String(event.data));
            if (["log_entries", "log_entry_appended", "log_error"].includes(payload.kind)) {
              event.stopImmediatePropagation();
            }
          });
          (window as any).__logsScopeSocket = socket;
          return socket;
        },
      });
    });
    await gotoLiveGwt(page, BASE, { enableTestBridge: true });
    await openLiveGwtProject(page);
    await clearLiveLaunchWizard(page);
    await expect(page.locator("#close-project-button")).toBeVisible();
    const theme = testInfo.project.use.colorScheme === "light" ? "light" : "dark";
    await page.locator(`#op-theme-toggle [data-theme-value="${theme}"]`).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

    const scopeHandle = await page.waitForFunction(() => {
      const messages = (window as any).__gwtPlaywrightMessages ?? [];
      const workspace = [...messages].reverse().find((entry: any) =>
        entry.payload?.kind === "workspace_state"
      )?.payload.workspace;
      return workspace?.tabs?.find((tab: any) => tab.id === workspace.active_tab_id)?.project_scope || "";
    });
    const scope = await scopeHandle.jsonValue() as string;
    expect(scope).toMatch(/^[a-zA-Z0-9_-]+$/);
    const marker = `logs-scope-${randomUUID()}`;
    const otherScope = `other-${randomUUID()}`;
    const projectMessage = `${marker}-project-A`;
    const otherMessage = `${marker}-project-B`;
    const globalMessage = `${marker}-global`;
    const date = new Date().toISOString().slice(0, 10);
    const seed = async (directory: string, message: string, projectScope?: string) => {
      await mkdir(directory, { recursive: true });
      const row = `${JSON.stringify({
        timestamp: new Date().toISOString(),
        level: "INFO",
        target: "gwt.playwright.scope",
        project_scope: projectScope,
        fields: { message },
      })}\n`;
      // Cooperate with the real writer's lock-and-seek transaction. A direct
      // append can otherwise be overwritten between its seek and write.
      const python = process.platform === "win32" ? "python" : "python3";
      const result = spawnSync(python, ["-I", "-c", `
import os, sys
from pathlib import Path
directory = Path(sys.argv[1])
with (directory / ".gwt-log-size.lock").open("a+b") as lock:
    if os.name == "nt":
        import msvcrt
        lock.seek(0)
        msvcrt.locking(lock.fileno(), msvcrt.LK_LOCK, 1)
    else:
        import fcntl
        fcntl.flock(lock, fcntl.LOCK_EX)
    try:
        with (directory / ("gwt.log." + sys.argv[2])).open("ab") as output:
            output.write(sys.stdin.buffer.read())
    finally:
        if os.name == "nt":
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            fcntl.flock(lock, fcntl.LOCK_UN)
`, directory, date], { input: row, encoding: "utf8", timeout: 15_000, windowsHide: true });
      expect(result.error, `${python} on PATH is required for locked log seeding`).toBeUndefined();
      expect(result.status, result.stderr).toBe(0);
    };
    await seed(join(CHECK_HOME, ".gwt", "projects", scope, "logs"), projectMessage, scope);
    await seed(join(CHECK_HOME, ".gwt", "projects", otherScope, "logs"), otherMessage, otherScope);
    await seed(join(CHECK_HOME, ".gwt", "logs"), globalMessage);

    await sendLiveGwtEvent(page, {
      kind: "create_window", preset: "logs",
      bounds: { x: 80, y: 80, width: 1080, height: 660 },
    });
    const root = page.locator('.workspace-window[data-preset="logs"]').filter({ visible: true }).last();
    const selector = root.locator(".logs-scope-select");
    await expect(selector).toBeVisible();
    await expect(selector.locator("option")).toHaveText(["Project", "Global"]);
    // A preceding theme run can reuse the singleton with Global selected.
    await selector.selectOption("project");
    await root.getByRole("button", { name: "Refresh logs", exact: true }).click();
    await root.locator(".logs-search-input").fill(marker);
    const rows = root.locator(".logs-entry");
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText(projectMessage);
    await expect(root).not.toContainText(otherMessage);
    await expect(root).not.toContainText(globalMessage);

    let entryId = 9000000;
    const inject = async (message: string, projectScope?: string) => {
      await page.evaluate(({ message, projectScope, id }) => {
        (window as any).__logsScopeSocket.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({
          kind: "log_entry_appended",
          entry: {
            id, timestamp: new Date().toISOString(), severity: "info",
            source: "gwt.playwright.scope", message, project_scope: projectScope,
            fields: {},
          },
        }) }));
      }, { message, projectScope, id: ++entryId });
    };
    await inject(`${marker}-foreign-live`, otherScope);
    await inject(`${marker}-global-live`);
    await inject(`${marker}-project-live`, scope);
    await expect(rows).toHaveCount(2);
    await expect(rows.first()).toContainText(`${marker}-project-live`);
    await expect(root).not.toContainText(`${marker}-foreign-live`);
    await expect(root).not.toContainText(`${marker}-global-live`);

    await selector.selectOption("global");
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText(globalMessage);
    await expect(root).not.toContainText(projectMessage);
    await expect(root).not.toContainText(otherMessage);
    await inject(`${marker}-foreign-live`, otherScope);
    await inject(`${marker}-project-live`, scope);
    await inject(`${marker}-global-live`);
    await expect(rows).toHaveCount(2);
    await expect(rows.first()).toContainText(`${marker}-global-live`);
    await expect(root).not.toContainText(`${marker}-project-live`);
    await expect(root).not.toContainText(`${marker}-foreign-live`);
    await expect(selector).toHaveValue("global");

    const search = root.locator(".logs-search-input");
    await search.fill(`${marker}-retained-`);
    const windowId = await root.getAttribute("data-id");
    await page.evaluate(({ id, marker }) => {
      (window as any).__logsRetentionCheck = true;
      (window as any).__logsScopeSocket.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({
        kind: "log_entries", id,
        entries: Array.from({ length: 1002 }, (_, index) => ({
          id: 10000000 + index, timestamp: new Date().toISOString(), severity: "info",
          source: "gwt.playwright.scope", message: `${marker}-retained-${index}`, fields: {},
        })),
      }) }));
    }, { id: windowId, marker });
    await expect(rows).toHaveCount(1000);
    await expect(rows.first().locator(".logs-entry-message")).toHaveText(`${marker}-retained-1001`);
    await expect(rows.last().locator(".logs-entry-message")).toHaveText(`${marker}-retained-2`);
    await inject(`${marker}-retained-1002`);
    await expect(rows).toHaveCount(1000);
    await expect(rows.first().locator(".logs-entry-message")).toHaveText(`${marker}-retained-1002`);
    await expect(rows.last().locator(".logs-entry-message")).toHaveText(`${marker}-retained-3`);
    await expect(root.locator(".logs-status")).toHaveText("1000 visible / 1000 total");
    await expect(search).toBeFocused();

    // SPEC #5016 LOGERR: the real receiver commits each error receipt,
    // including an equal-valued retry, without replacing local controls.
    const literalError = '<img src=x onerror="window.__logsErrorExecuted = true">';
    for (let receipt = 0; receipt < 2; receipt++) {
      await root.getByRole("button", { name: "Refresh logs", exact: true }).click();
      await search.focus();
      await page.evaluate(({ id, message }) => {
        (window as any).__logsScopeSocket.dispatchEvent(new MessageEvent("message", {
          data: JSON.stringify({ kind: "log_error", id, message }),
        }));
      }, { id: windowId, message: literalError });
      await expect(root.locator(".logs-status")).toHaveText(literalError);
      await expect(root.locator(".logs-status")).toHaveClass(/error/);
      await expect(root.locator(".logs-status img")).toHaveCount(0);
      await expect(rows).toHaveCount(1000);
      await expect(search).toHaveValue(`${marker}-retained-`);
      await expect(search).toBeFocused();
      await expect(selector).toHaveValue("global");
    }
    expect(await page.evaluate(() => (window as any).__logsErrorExecuted)).toBeUndefined();
    await page.evaluate(({ id, marker }) => {
      (window as any).__logsScopeSocket.dispatchEvent(new MessageEvent("message", {
        data: JSON.stringify({ kind: "log_entries", id, entries: [{
          id: 10001003, timestamp: new Date().toISOString(), severity: "info",
          source: "gwt.playwright.scope", message: `${marker}-retained-recovered`, fields: {},
        }] }),
      }));
    }, { id: windowId, marker });
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText(`${marker}-retained-recovered`);
    await expect(root.locator(".logs-status")).toHaveText("1 visible / 1 total");
    await expect(root.locator(".logs-status")).not.toHaveClass(/error/);
    await expect(search).toBeFocused();
    // SPEC #5016 LOGSNAP: equal-valued snapshots settle each reload and
    // retain the selected entry even when a newer entry becomes available.
    for (let receipt = 0; receipt < 2; receipt++) {
      await root.getByRole("button", { name: "Refresh logs", exact: true }).click();
      await search.focus();
      await page.evaluate(({ id, marker }) => {
        (window as any).__logsScopeSocket.dispatchEvent(new MessageEvent("message", {
          data: JSON.stringify({ kind: "log_entries", id, entries: [10001003, 10001004].map(entryId => ({
            id: entryId, timestamp: "2026-10-24T00:00:00Z", severity: "info",
            source: "gwt.playwright.scope", message: `${marker}-retained-${entryId}`, fields: {},
          })) }),
        }));
      }, { id: windowId, marker });
      await expect(rows).toHaveCount(2);
      await expect(root.locator('.logs-entry[aria-current="true"]')).toContainText(`${marker}-retained-10001003`);
      await expect(root.locator(".logs-status")).toHaveText("2 visible / 2 total");
      await expect(search).toHaveValue(`${marker}-retained-`);
      await expect(search).toBeFocused();
      await expect(selector).toHaveValue("global");
    }
    // Issue #5016 AC-14: a transport gap notice makes the surface re-read the
    // Logs slice from the real backend, replacing rows that only this client
    // had with the persisted Global snapshot.
    await page.evaluate(() => { (window as any).__logsRetentionCheck = false; });
    await search.fill(marker);
    await page.evaluate(() => {
      (window as any).__logsScopeSocket.dispatchEvent(new MessageEvent("message", {
        data: JSON.stringify({ kind: "log_stream_gap" }),
      }));
    });
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText(globalMessage);
    await expect(root).not.toContainText(`${marker}-retained-`);
    await expect(selector).toHaveValue("global");
    await search.hover();
    await page.screenshot({ path: testInfo.outputPath("logs-scope.png") });
    expect(errors, "console and page errors").toEqual([]);
  });
});
