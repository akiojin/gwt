/** The status strip and the notices it raises, on a live gwt. */
import { expect, test } from "@playwright/test";
import { gotoLiveGwt } from "./_helpers/live-gwt";
import { tellNotices } from "./_helpers/notices";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";

test("Issues strip coalesces receiver bursts and updates without animation frames", async ({ page }, info) => {
  test.skip(!BASE, "requires an isolated checkout server");
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  await gotoLiveGwt(page, BASE);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const value = page.locator("#op-strip-issue-monitor-value");
  const batch = await page.evaluate(() => {
    const cell = document.getElementById("op-strip-issue-monitor")!;
    const value = document.getElementById("op-strip-issue-monitor-value")!;
    const originalRaf = window.requestAnimationFrame;
    const originalCancel = window.cancelAnimationFrame;
    const originalSet = cell.setAttribute;
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0, renders = 0;
    const initial = value.textContent;
    window.requestAnimationFrame = callback => { frames.set(++next, callback); return next; };
    window.cancelAnimationFrame = frame => { frames.delete(frame); };
    cell.setAttribute = function (name, text) {
      if (name === "aria-label") renders++;
      originalSet.call(this, name, text);
    };
    try {
      for (let index = 0; index < 50; index++) window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
        detail: { kind: "issue_monitor_status", status: { enabled: true, state: "active", queue_len: index, active_count: 1, max_active_agents: 2 } },
      }));
      const before = { renders, unchanged: value.textContent === initial };
      for (const callback of [...frames.values()]) callback(performance.now());
      return { before, renders, text: value.textContent };
    } finally {
      window.requestAnimationFrame = originalRaf;
      window.cancelAnimationFrame = originalCancel;
      cell.setAttribute = originalSet;
    }
  });
  expect(batch).toEqual({ before: { renders: 0, unchanged: true }, renders: 1, text: "Running · 49 queued · 1 of 2 active" });
  await page.evaluate(() => {
    (window as any).__monitorStripRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "issue_monitor_status", status: { enabled: true, state: "error", queue_len: 0, active_count: 0, last_error: "Controlled scan error" },
    } }));
  });
  try {
    await expect(value).toHaveText("Error · 0 queued · 0 of 2 active", { timeout: 1000 });
    await expect(page.locator("#op-strip-issue-monitor")).toHaveClass(/op-status-strip__cell--alert/);
    await page.evaluate(() => window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "issue_monitor_status", status: { enabled: true, state: "idle", last_error: "" },
    } })));
    await expect(value).toHaveText("Idle · 0 queued · 0 of 2 active", { timeout: 1000 });
    await expect(page.locator("#op-strip-issue-monitor")).not.toHaveClass(/op-status-strip__cell--alert/);
  } finally {
    await page.evaluate(() => {
      window.requestAnimationFrame = (window as any).__monitorStripRaf;
      delete (window as any).__monitorStripRaf;
      delete (document as any).visibilityState;
    });
  }
  await page.locator("#op-strip-issue-monitor").click();
  await expect(page.locator('.workspace-window[data-preset="issue"] .issue-bridge-root')).toBeVisible();
  await info.attach("monitor-strip", { body: await page.screenshot({ fullPage: true }), contentType: "image/png" });
  if (process.env.GWT_PLAYWRIGHT_CHECK_HOME) {
    await page.screenshot({ path: `${process.env.GWT_PLAYWRIGHT_CHECK_HOME}/monitor-strip-${info.project.name}.png`, fullPage: true });
  }
  expect(errors, "zero console/page errors").toEqual([]);
});

test("Issue #7620 shows how to correct an invalid fixed-tool candidate", async ({ page }, info) => {
  test.skip(!BASE, "requires an isolated checkout server");
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.endsWith("light") ? "light" : "dark";
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  await gotoLiveGwt(page, BASE);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

  const guidance = "Agent Sato uses codex, but this project's saved launch settings start it with claude. Ask the Project Manager to save the launch settings for Sato with codex.";
  // Feed the monitor's configuration diagnostic through the live receiver.
  await page.evaluate(lastError => window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
    detail: {
      kind: "issue_monitor_status",
      status: { enabled: true, state: "error", last_error_source: "monitor", last_error: lastError },
    },
  })), guidance);

  await expect(page.locator("#op-strip-issue-monitor")).toHaveAttribute("data-state", "error");
  await tellNotices(page, { id: "settings", level: "error", state: "issues_failure", details: guidance,
    message: "An Issues request failed. Issue information may be out of date. Check Issues before starting more work." });
  await page.getByRole("button", { name: /^Notifications(?: \(|$)/ }).click();
  const notice = page.locator(".notification-center__item").filter({ hasText: guidance });
  await notice.getByRole("button", { name: "Show details" }).click();
  await expect(notice.getByText(guidance, { exact: true })).toBeVisible();
  await page.locator("#op-notifications-button").click();

  expect(errors, "zero console/page errors").toEqual([]);
});
