/* SPEC #3206 — real-browser E2E for the shared toast-host primitive and the
 * v2 notification center.
 *
 * v1 routed the bottom-right `alerts` region (completion / attention /
 * board-mention) through `createToastStack`; the first describe below keeps
 * that regression coverage. v2 retired the top-right autonomous `log` region
 * in favour of the header bell + unread badge + history screen, so the second
 * describe boots the full frontend against a fixture WebSocket and asserts
 * what only a real browser proves: the retired region is absent, the
 * bell/badge/screen wiring works end to end (click, Esc, ×, clear-all), the
 * history scrolls inside its screen, and FR-017 Issue-window errors are read
 * only in the notification center — never rendered in the Issue window.
 */
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { gotoLiveGwt } from "./_helpers/live-gwt";
import { tellNotices } from "./_helpers/notices";
import { chooseInNavigation } from "./_helpers/navigation";

test("Issue #5333: Issues naming across Issues, Settings and notifications (isolated checkout)", async ({ page }, info) => {
  test.setTimeout(120_000);
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base || !process.env.GWT_PLAYWRIGHT_CHECK_HOME, "requires browser-check checkout and fresh HOME");
  await page.setViewportSize({ width: 1440, height: 1000 });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await page.addInitScript(({ theme, origin }) => {
    if (location.origin === origin) localStorage.setItem("gwt:ui:theme", theme);
  }, { theme, origin: new URL(base!).origin });
  await gotoLiveGwt(page, base!, { enableTestBridge: true });
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const capture = async (surface: string) => {
    const path = info.outputPath(`issues-naming-${surface}-${theme}.png`);
    await page.screenshot({ path, fullPage: true });
    await info.attach(`${surface}-${theme}`, { path, contentType: "image/png" });
  };

  await chooseInNavigation(page, '.project-screens [data-surface="issues"]');
  await expect(page.locator('.workspace-window[data-preset="issue"]')).toBeVisible({ timeout: 30_000 });
  await expect(page.locator("#op-strip-issue-monitor")).toHaveAttribute("title", /^Open Tasks \| Run automatically:/);
  await capture("issues");

  await chooseInNavigation(page, '.project-screens [data-surface="settings"]');
  const settings = page.locator('.workspace-window[data-preset="settings"]');
  await expect(settings).toBeVisible();
  await settings.getByRole("tab", { name: "This project", exact: true }).click();
  await expect(settings.locator('[data-settings-panel="issues"]')).toBeVisible();
  await capture("settings");

  await tellNotices(page, { id: "stall", level: "error", issue_number: 5333, details: "Issues scan stalled; last scan at 2026-11-10T00:00:00Z",
    message: "gwt has not checked the tasks for a while. The task list may be out of date." });
  await page.locator("#op-notifications-button").click();
  await expect(page.locator("#notification-center")).toBeVisible();
  await expect(page.locator("#notification-center")).toContainText("gwt has not checked the tasks for a while.");
  await expect(page.locator("#notification-center")).toContainText("#5333");
  await capture("notifications");
  const retiredName = new RegExp(["issue", "monitor"].join("\\s+"), "i");
  expect(await page.locator("body").innerText()).not.toMatch(retiredName);
  expect(errors, "zero console and page errors across the renamed surfaces").toEqual([]);
});

test.describe("toast-host alerts region (real browser, SPEC #3206 P1)", () => {
  test.use({ viewport: { width: 1280, height: 900 } });

  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => {
      class NoopSocket {
        constructor() {}
        send() {}
        close() {}
        addEventListener() {}
        removeEventListener() {}
      }
      // @ts-ignore
      window.WebSocket = NoopSocket;
    });
    await installEmbeddedRoutes(page);
    // The notices alone, in gwt's page and styles. The Project app itself would
    // lay "Reconnecting" over them once it has waited for this dead socket.
    await page.route("**/app.js", route => route.fulfill({ contentType: "text/javascript", body: "" }));
    await page.goto(APP_URL);
    await page.evaluate(async () => {
      const mod = await import("/toast-host.js");
      document.body.replaceChildren();
      const host = document.createElement("div");
      host.id = "operator-notice-stack";
      host.className = "operator-notice-stack";
      document.body.appendChild(host);
      (window as any).__activated = [];
      const stack = (mod as any).createToastStack({
        document,
        className: "toast-alerts",
        ariaRole: "status",
        ariaLive: "polite",
        animateDismiss: true,
        levels: ["neutral", "info", "warn", "error", "done"],
        defaultLevel: "neutral",
      });
      stack.mount(host);
      (window as any).__alerts = stack;
    });
  });

  test("the three former systems share ONE bottom-right stack (no overlap)", async ({ page }) => {
    await page.evaluate(() => {
      const s = (window as any).__alerts;
      s.push({ id: "agent-completion", level: "neutral", title: "Done", message: "ok", dismissible: false });
      s.push({ id: "attention-w1", level: "warn", title: "Needs input", message: "y", dismissible: true });
      s.push({ id: "board-mention", level: "info", title: "Board reply", dismissible: false });
    });

    // All three live in the SAME single container (no per-system fixed offsets).
    expect(await page.locator(".toast-alerts").count()).toBe(1);
    const items = page.locator(".toast-alerts__list .toast-alerts__item");
    await expect(items).toHaveCount(3);
    await expect(items.first()).toContainText("Board reply"); // newest on top

    const layout = await page.evaluate(() => {
      const host = getComputedStyle(
        document.querySelector(".operator-notice-stack") as HTMLElement,
      );
      const alerts = getComputedStyle(
        document.querySelector(".toast-alerts") as HTMLElement,
      );
      return { hostPosition: host.position, alertsPosition: alerts.position };
    });
    expect(layout.hostPosition).toBe("fixed");
    expect(layout.alertsPosition).not.toBe("fixed");
  });

  // SPEC #6476 T-005c (AC-1): the dismiss control was a 20x19px target on a
  // phone. Below 601px it is a 44px tap target; wider layouts keep 24px.
  test.describe("on a phone", () => {
    test.use({ hasTouch: true });
    test("the dismiss control is a 44px tap target that dismisses only its toast", async ({ page }) => {
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(String(error)));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      const push = (id: string) => page.evaluate(toastId => (window as any).__alerts.push({
        id: toastId, level: "error", title: `Alert ${toastId}`, message: "detail", timeoutMs: 0, dismissible: true,
      }), id);
      const dismiss = (id: string) => page.locator(`.toast-alerts__item[data-toast-id="${id}"] .toast-alerts__dismiss`);
      await page.setViewportSize({ width: 601, height: 900 });
      await push("desktop");
      expect((await dismiss("desktop").boundingBox())!.width, "601px keeps the desktop width").toBe(24);
      const layout = (id: string) => page.locator(`.toast-alerts__item[data-toast-id="${id}"]`).evaluate(item => {
        const box = (selector: string) => item.querySelector(selector)!.getBoundingClientRect();
        const outer = item.getBoundingClientRect();
        const close = box(".toast-alerts__dismiss");
        return { gap: box(".toast-alerts__message").top - box(".toast-alerts__title").bottom,
          inside: close.top >= outer.top && close.bottom <= outer.bottom && close.right <= outer.right };
      });
      const desktopGap = (await layout("desktop")).gap;
      for (const width of [320, 390]) {
        await page.setViewportSize({ width, height: 844 });
        await push(`keep-${width}`);
        await push(`phone-${width}`);
        const box = (await dismiss(`phone-${width}`).boundingBox())!;
        expect(box.width, `dismiss width at ${width}px`).toBeGreaterThanOrEqual(44);
        expect(box.height, `dismiss height at ${width}px`).toBeGreaterThanOrEqual(44);
        await expect(dismiss(`phone-${width}`)).toBeInViewport({ ratio: 1 });
        const phone = await layout(`phone-${width}`);
        expect(phone.inside, "the whole 44px target stays inside its toast").toBe(true);
        expect(phone.gap, "the message stays as close to the title as on desktop").toBeLessThanOrEqual(desktopGap + 1);
        await dismiss(`phone-${width}`).tap();
        await expect(page.locator(`.toast-alerts__item[data-toast-id="phone-${width}"]`)).toHaveCount(0);
        await expect(page.locator(`.toast-alerts__item[data-toast-id="keep-${width}"]`)).toHaveCount(1);
      }
      expect(errors, "zero console/page errors").toEqual([]);
    });
  });

  test("sticky alerts and the update CTA remain visible and operable without overlap", async ({
    page,
  }) => {
    await page.evaluate(async () => {
      const mod = await import("/update-cta.js");
      (window as any).__updateSent = [];
      const controller = (mod as any).createUpdateCtaController({
        document,
        send: (message: unknown) => (window as any).__updateSent.push(message),
        setVersionState: () => {},
      });
      controller.showAvailable("9.99.0");
      (window as any).__updateController = controller;
      (window as any).__alerts.push({
        id: "sticky-error",
        level: "error",
        title: "Background task failed",
        message: "Open the affected work item for details.",
        timeoutMs: 0,
        dismissible: true,
        onActivate: () => (window as any).__activated.push("sticky-error"),
      });
    });

    const host = page.locator("#operator-notice-stack");
    const alerts = page.locator(".toast-alerts");
    const shell = page.locator("#update-cta-shell");
    await expect(host).toBeVisible();
    await expect(alerts).toHaveAttribute("role", "status");
    await expect(shell).toBeVisible();

    const ownership = await page.evaluate(() => {
      const hostNode = document.getElementById("operator-notice-stack")!;
      const alertsNode = document.querySelector(".toast-alerts")!;
      const shellNode = document.getElementById("update-cta-shell")!;
      return {
        children: Array.from(hostNode.children).map((node) => node.className),
        alertsParentIsHost: alertsNode.parentElement === hostNode,
        shellParentIsHost: shellNode.parentElement === hostNode,
        ctaInsideAlertsLiveRegion: alertsNode.contains(shellNode),
        hostRole: hostNode.getAttribute("role"),
        hostAriaLive: hostNode.getAttribute("aria-live"),
      };
    });
    expect(ownership.alertsParentIsHost).toBe(true);
    expect(ownership.shellParentIsHost).toBe(true);
    expect(ownership.children).toEqual(["toast-alerts", "update-cta-shell"]);
    expect(ownership.ctaInsideAlertsLiveRegion).toBe(false);
    expect(ownership.hostRole).toBeNull();
    expect(ownership.hostAriaLive).toBeNull();

    await page.evaluate(() => {
      const alerts = (window as any).__alerts;
      alerts.push({
        id: "queued-warning",
        level: "warn",
        title: "Needs input",
        timeoutMs: 0,
        dismissible: true,
      });
      alerts.push({
        id: "queued-info",
        level: "info",
        title: "Board reply",
        timeoutMs: 0,
        dismissible: true,
      });
      alerts.push({
        id: "queued-warning",
        level: "warn",
        title: "Needs input (updated)",
        timeoutMs: 0,
        dismissible: true,
      });
    });
    const alertItems = page.locator(".toast-alerts__item");
    await expect(alertItems).toHaveCount(3);
    await expect(page.locator('#update-cta')).toBeVisible();

    for (const viewport of [
      { width: 1280, height: 900 },
      { width: 390, height: 844 },
    ]) {
      await page.setViewportSize(viewport);
      const geometry = await page.evaluate(() => {
        const alertBoxes = Array.from(document.querySelectorAll(".toast-alerts__item"))
          .map((node) => node.getBoundingClientRect());
        const ctaBox = document
          .getElementById("update-cta-shell")!
          .getBoundingClientRect();
        const overlapAreas = alertBoxes.map((alertBox) => {
          const overlapWidth = Math.max(
            0,
            Math.min(alertBox.right, ctaBox.right) - Math.max(alertBox.left, ctaBox.left),
          );
          const overlapHeight = Math.max(
            0,
            Math.min(alertBox.bottom, ctaBox.bottom) - Math.max(alertBox.top, ctaBox.top),
          );
          return overlapWidth * overlapHeight;
        });
        return {
          maxOverlapArea: Math.max(...overlapAreas),
          scrollWidth: document.documentElement.scrollWidth,
          viewportWidth: window.innerWidth,
          maxAlertBottom: Math.max(...alertBoxes.map((box) => box.bottom)),
          ctaTop: ctaBox.top,
        };
      });
      expect(geometry.maxOverlapArea).toBe(0);
      expect(geometry.maxAlertBottom).toBeLessThanOrEqual(geometry.ctaTop);
      expect(geometry.scrollWidth).toBeLessThanOrEqual(geometry.viewportWidth);
    }

    // A phone shows the newest two cards; the rest wait in Notifications.
    await expect(page.locator(".toast-alerts__item:visible")).toHaveCount(2);
    await page.setViewportSize({ width: 1280, height: 900 });
    const stickyAlert = page.locator(
      '.toast-alerts__item[data-toast-id="sticky-error"]',
    );
    await stickyAlert.focus();
    await expect(stickyAlert).toBeFocused();
    expect(await stickyAlert.evaluate((node) => node.matches(":focus-visible"))).toBe(true);
    await page.locator("#update-cta").focus();
    await expect(page.locator("#update-cta")).toBeFocused();
    expect(
      await page.locator("#update-cta").evaluate((node) => node.matches(":focus-visible")),
    ).toBe(true);

    await page.evaluate(() => (window as any).__alerts.dismiss("queued-info"));
    await expect(alertItems).toHaveCount(2);
    await expect(page.locator("#update-cta")).toBeVisible();

    await stickyAlert.click();
    expect(await page.evaluate(() => (window as any).__activated)).toContain("sticky-error");
    await expect(page.locator('.toast-alerts__item[data-toast-id="sticky-error"]')).toHaveCount(0);

    await page.evaluate(() =>
      (window as any).__alerts.push({
        id: "dismiss-error",
        level: "error",
        title: "Dismiss me",
        timeoutMs: 0,
        dismissible: true,
      }),
    );
    await page.locator('.toast-alerts__item[data-toast-id="dismiss-error"] .toast-alerts__dismiss').click();
    await expect(page.locator('.toast-alerts__item[data-toast-id="dismiss-error"]')).toHaveCount(0);

    await page.locator("[data-update-cta-dismiss]").click();
    await expect(shell).toHaveCount(0);
    await page.evaluate(() => (window as any).__updateController.showAvailable("9.99.0"));
    await page.locator("#update-cta").click();
    expect(await page.evaluate(() => (window as any).__updateSent)).toContainEqual({
      kind: "apply_update_start",
    });
    await expect(page.locator('#update-modal[data-state="downloading"]')).toBeVisible();
  });

  test("dedup by id replaces; onActivate jumps then dismisses", async ({ page }) => {
    await page.evaluate(() => {
      const s = (window as any).__alerts;
      s.push({ id: "attention-w1", level: "warn", title: "first" });
      s.push({ id: "attention-w1", level: "error", title: "second", dismissible: true });
    });
    const attention = page.locator('.toast-alerts__item[data-toast-id="attention-w1"]');
    await expect(attention).toHaveCount(1, { timeout: 1000 });
    await expect(attention).toContainText("second");
    await expect(attention).toHaveAttribute("data-level", "error");

    await page.evaluate(() =>
      (window as any).__alerts.push({
        id: "agent-completion",
        title: "Done",
        dismissible: false,
        onActivate: () => (window as any).__activated.push("completion"),
      }),
    );
    await page.locator('.toast-alerts__item[data-toast-id="agent-completion"]').click();
    expect(await page.evaluate(() => (window as any).__activated)).toContain("completion");
  });
});

/* SPEC #3206 v2 — notification center. Boots the full frontend against a
 * fixture WebSocket (one Issue window, monitor status) and drives backend
 * events through the app's `__gwt_test_inject` hook, which feeds receive()
 * exactly like a WebSocket frame. */
async function installNotificationCenterBackend(page, theme: "dark" | "light") {
  await page.addInitScript((selectedTheme: string) => {
    localStorage.setItem("gwt:ui:theme", selectedTheme);
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "9.98.0",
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
                  id: "issue-kanban",
                  title: "Issue",
                  preset: "issue",
                  geometry: { x: 40, y: 60, width: 1100, height: 700 },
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
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      url: string;
      constructor(url: string) {
        super();
        this.url = url;
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }
      emit(payload: unknown) {
        this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) }));
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        if (message.kind === "frontend_ready") {
          this.emit(workspaceState);
          return;
        }
        if (message.kind === "list_issue_monitor") {
          this.emit({
            kind: "issue_monitor_status",
            status: {
              enabled: false,
              state: "disabled",
              queue_len: 0,
              active_count: 0,
              max_active_agents: 1,
              total_candidates: 1,
              autonomous_mode: false,
              launch_profile_source: "saved",
              launch_profile_summary: "codex / host",
            },
          });
          return;
        }
        if (message.kind === "load_knowledge_bridge") {
          this.emit({
            kind: "knowledge_entries",
            id: message.id,
            knowledge_kind: message.knowledge_kind,
            request_id: message.request_id,
            entries: [
              {
                number: 3206,
                title: "Notification center",
                state: "open",
                meta: "fixture",
                labels: ["design"],
                linked_branch_count: 0,
                match_score: 100,
                is_spec: true,
                monitor_state: "queued",
                queue_position: 1,
                exclusion_reason: null,
              },
            ],
            selected_number: null,
            empty_message: "",
            refresh_enabled: true,
          });
        }
      }
      close() {
        this.readyState = FixtureWebSocket.CLOSED;
      }
    }
    // @ts-ignore
    window.WebSocket = FixtureWebSocket;
  }, theme);
}

function inject(page, payload: Record<string, unknown>) {
  return page.evaluate((detail) => {
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail }));
  }, payload);
}

test.describe("notification center (real browser, SPEC #3206 v2)", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  let pageErrors: string[] = [];

  test.beforeEach(async ({ page }, testInfo) => {
    pageErrors = [];
    page.on("pageerror", (error) => pageErrors.push(String(error)));
    page.on("console", (message) => {
      if (message.type() === "error") pageErrors.push(message.text());
    });
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await installNotificationCenterBackend(page, theme);
    await installEmbeddedRoutes(page);
    await page.goto(APP_URL);
    await expect(page.locator("#op-notifications-button")).toBeVisible();
    await expect(page.locator(".surface-knowledge .issue-bridge-root")).toBeVisible();
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  test("failed update notification identifies the release and where to retry", async ({ page }, info) => {
    const theme = info.project.name.includes("light") ? "light" : "dark";
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.evaluate(() => {
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (data) {
        const request = typeof data === "string" ? JSON.parse(data) : null;
        if (request?.kind === "open_release_notes") {
          queueMicrotask(() => window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
            kind: "release_notes_payload",
            id: request.id,
            current_version: "9.98.0",
            entries: [{ version: "9.99.0", sections: [] }, { version: "9.98.0", sections: [] }],
          } })));
          return;
        }
        send.call(this, data);
      };
    });
    await tellNotices(page, { id: "update", project_key: null, level: "error", message: "Something gwt did for the tasks failed. Open the details to see what went wrong.",
      details: "Update to v9.99.0 failed: still running v9.98.0 (attempt 1). Click the version label to open Release Notes and retry." });
    await page.locator("#op-notifications-button").click();
    const drawer = page.locator("#notification-center");
    await expect(drawer).toContainText("Update to v9.99.0 failed: still running v9.98.0");
    await expect(drawer).toContainText("Click the version label to open Release Notes and retry.");
    await drawer.screenshot({ path: info.outputPath("update-failure-notification.png") });
    await page.locator("#op-notifications-button").click();
    // The release that failed is still the one on offer.
    await inject(page, { kind: "update_state", state: "available", current: "9.98.0", latest: "9.99.0" });
    await page.locator("#app-version").click();
    const releaseNotes = page.locator("#release-notes-window");
    await releaseNotes.locator('.gwt-updates__release[data-version="9.99.0"] .gwt-updates__release-head[aria-expanded="true"]').waitFor();
    await expect(releaseNotes.getByRole("button", { name: "Update to v9.99.0", exact: true })).toBeVisible();
  });

  test("scheduled update shows the remaining grace and cancels from its own button", async ({ page }, testInfo) => {
    const theme = testInfo.project.name.includes("light") ? "light" : "dark";
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.evaluate(() => {
      (window as any).__updateCancels = 0;
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (data) {
        if (typeof data === "string" && JSON.parse(data).kind === "cancel_update_auto_apply") {
          (window as any).__updateCancels++;
        } else {
          send.call(this, data);
        }
      };
    });
    await page.clock.install();
    const update = { kind: "update_auto_apply", version: "9.99.0" };
    await inject(page, { ...update, phase: "scheduled", grace_secs: 60 });

    const notice = page.locator("#update-cta");
    const cancel = page.getByRole("button", { name: "Cancel automatic update" });
    await expect(notice).toHaveText("Update v9.99.0 applies in 60 s");
    await expect(cancel).toBeVisible();
    await page.clock.fastForward(17000);
    await expect(notice).toHaveText(/Update v9\.99\.0 applies in 4[23] s/);
    await page.locator("#update-cta-shell").screenshot({ path: testInfo.outputPath("update-auto-apply-grace.png") });

    const requests = () => page.evaluate(() => (window as any).__updateCancels);
    await notice.click();
    expect(await requests()).toBe(0);
    await cancel.focus();
    await cancel.press("Enter");
    await expect.poll(requests).toBe(1);
    await expect(cancel).toBeDisabled();
    await inject(page, { ...update, phase: "cancelled" });
    await expect(cancel).toHaveCount(0);
    await expect(notice).toHaveText("Update v9.99.0 ready — Restart now");
  });

  test("the top-right log region is gone; autonomous events land in the bell badge and the screen (newest on top, scrollable)", async ({
    page,
  }) => {
    const bell = page.locator("#op-notifications-button");
    const badge = bell.locator(".app-head__count");
    await expect(badge).toBeHidden();

    await tellNotices(page, ...Array.from({ length: 12 }, (_, i) => ({
      id: `event-${i}`, level: i === 11 ? "error" : i % 2 ? "success" : "info", message: `autonomous event ${i}`, issue_number: 3000 + i,
    })));

    // FR-012 / Sc 6: no floating top-right region anywhere in the page.
    await expect(page.locator(".autonomous-notifications")).toHaveCount(0);
    // FR-009 / Sc 5: unread notices with an error mark.
    await expect(bell).toHaveAttribute("data-unread", "12");
    await expect(bell.locator(".app-head__error")).toBeVisible();
    await expect(badge).toBeHidden();
    await expect(bell).toHaveAttribute("aria-label", /12 unread, includes error notifications/);

    await bell.click();
    const drawer = page.locator("#notification-center");
    await expect(drawer).toBeVisible();
    await expect(bell).toHaveAttribute("aria-expanded", "true");
    // FR-014: showing the screen reads nothing; the button reads everything.
    await expect(bell).toHaveAttribute("data-unread", "12");
    await drawer.getByRole("button", { name: "Mark 12 as read", exact: true }).click();
    await expect(bell).toHaveAttribute("data-unread", "0");
    await expect(bell.locator(".app-head__error")).toBeHidden();

    const rows = drawer.locator(".notification-center__item");
    await expect(rows).toHaveCount(12);
    await expect(rows.first().locator(".notification-center__source")).toContainText("#3011");
    await expect(rows.first()).toContainText("autonomous event 11");
    await expect(rows.first()).toHaveAttribute("data-level", "error");
    await expect(rows.last()).toContainText("#3000");

    // Issue #3979 / FR-025 — the row, resolved in the real engine in whichever
    // theme this project runs.
    await expect(rows.first()).toHaveAttribute("data-severity", "critical");
    const marker = rows.first().locator(".notification-center__severity");
    await expect(marker).toHaveAttribute("data-severity", "critical");
    await expect(marker).toHaveAttribute("aria-label", "Error");

    const triage = await page.evaluate(() => {
      const markerFor = (severity: string) =>
        document.querySelector(
          `.notification-center__item[data-severity="${severity}"] .notification-center__severity`,
        ) as HTMLElement;
      const critical = markerFor("critical");
      const row = critical.closest(".notification-center__item") as HTMLElement;
      const title = row.querySelector(".notification-center__title") as HTMLElement;
      const time = row.querySelector(".notification-center__time") as HTMLElement;
      const box = (el: HTMLElement) => el.getBoundingClientRect();
      return {
        severities: [...document.querySelectorAll(".notification-center__item")].map(
          (item) => (item as HTMLElement).dataset.severity,
        ),
        colors: ["critical", "neutral"].map((severity) => getComputedStyle(markerFor(severity)).color),
        shapes: ["critical", "neutral"].map((severity) => markerFor(severity).innerHTML),
        markerLeadsTitle: box(critical).left < box(title).left,
        timeFollowsTitle: box(time).left > box(title).left,
        titleAndTimeShareALine: Math.abs(box(title).top - box(time).top) < box(title).height,
        metaBelowTitle:
          box(row.querySelector(".notification-center__meta") as HTMLElement).top
          >= box(title).bottom,
      };
    });
    expect(new Set(triage.severities)).toEqual(new Set(["critical", "good", "neutral"]));
    expect(new Set(triage.colors).size).toBe(2);
    expect(new Set(triage.shapes).size).toBe(2);
    expect(triage.markerLeadsTitle).toBe(true);
    expect(triage.timeFollowsTitle).toBe(true);
    expect(triage.titleAndTimeShareALine).toBe(true);
    expect(triage.metaBelowTitle).toBe(true);

    // The history scrolls inside its screen instead of growing the page, and
    // covers nothing.
    const scroll = await page.evaluate(() => {
      const screen = document.getElementById("notification-center") as HTMLElement;
      const styles = getComputedStyle(screen);
      return {
        overflowY: styles.overflowY,
        position: styles.position,
        inPane: Boolean(screen.closest('.split-pane[data-surface="notifications"]')),
        pageScrollHeight: document.documentElement.scrollHeight,
        viewportHeight: window.innerHeight,
      };
    });
    expect(scroll.overflowY).toBe("auto");
    expect(scroll.position).toBe("static");
    expect(scroll.inPane).toBe(true);
    expect(scroll.pageScrollHeight).toBeLessThanOrEqual(scroll.viewportHeight);

    // Esc goes back to the screen before and returns aria-expanded.
    await page.keyboard.press("Escape");
    await expect(drawer).toBeHidden();
    await expect(page.locator('.split-pane')).toHaveAttribute("data-surface", "issues");
    await expect(bell).toHaveAttribute("aria-expanded", "false");
  });

  test("per-row dismiss and clear-all work on real clicks; the bell goes back", async ({ page }) => {
    await tellNotices(page, { id: "first", message: "first", issue_number: 1 }, { id: "second", level: "warn", message: "second", issue_number: 2 });
    await page.locator("#op-notifications-button").click();
    const drawer = page.locator("#notification-center");
    const rows = drawer.locator(".notification-center__item");
    await expect(rows).toHaveCount(2);

    await rows.first().locator(".notification-center__dismiss").click();
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText("first");

    await drawer.locator(".notification-center__clear").click();
    await expect(rows).toHaveCount(0);
    await expect(drawer.locator(".notification-center__empty")).toBeVisible();

    await page.locator("#op-notifications-button").click();
    await expect(drawer).toBeHidden();
  });

  test("FR-017: an Issues error is read only in the notification center, never in the Issue window", async ({
    page,
  }) => {
    const issueWindow = page.locator(".surface-knowledge .issue-bridge-root");
    // User ruling 2026-09-04: errors are read in ONE place. The Issue window
    // carries neither the old red banner nor any indicator of its own.
    await expect(issueWindow.locator(".knowledge-monitor-error")).toHaveCount(0);
    await expect(issueWindow.locator(".surface-error-indicator")).toHaveCount(0);

    const status = (lastError: string | null) => ({
      kind: "issue_monitor_status",
      status: {
        enabled: true,
        state: lastError ? "error" : "idle",
        queue_len: 0,
        active_count: 0,
        max_active_agents: 1,
        total_candidates: 1,
        autonomous_mode: false,
        launch_profile_source: "saved",
        launch_profile_summary: "codex / host",
        last_error: lastError,
        last_error_source: lastError ? "scan_failure" : null,
        last_scan_error: lastError ? { message: lastError, phase: "candidate-load", recorded_at: "2026-11-09T00:00:00Z" } : null,
      },
    });

    const cause = "issue #3785: gh issue list: github_rate_limited (retry)";
    const failure = { id: "scan", level: "error", state: "issues_failure" as const, details: cause,
      message: "gwt could not check the tasks. The task list may be out of date. gwt tries again by itself." };
    await inject(page, status(cause));
    await tellNotices(page, failure);
    const bell = page.locator("#op-notifications-button");
    await expect(bell).toHaveAttribute("data-unread", "1");
    await expect(bell.locator(".app-head__error")).toBeVisible();
    // Still nothing rendered inside the Issue window.
    await expect(issueWindow.locator(".surface-error-indicator")).toHaveCount(0);
    await expect(issueWindow.locator(".knowledge-status.error")).toHaveCount(0);

    // Details leads to the row that gwt keeps, and adds none.
    await issueWindow.locator('[data-action="monitor-diagnostics"]').click();
    const drawer = page.locator("#notification-center");
    await expect(drawer).toBeVisible();
    const row = drawer.locator(".notification-center__item").filter({ hasText: cause });
    await expect(row).toBeFocused();
    await expect(drawer.locator(".notification-center__item")).toHaveCount(1);
    await expect(row).toHaveAttribute("data-level", "error");
    const summary = row.locator(".notification-center__title");
    await expect(summary).toBeVisible();
    await expect(summary).toContainText(/could not check the tasks.*out of date/);
    await expect(summary).not.toContainText("github_rate_limited");
    const details = row.locator(".notification-center__details");
    await expect(details).toBeHidden();
    await row.getByRole("button", { name: "Show details" }).click();
    await expect(details.locator(".notification-center__details-content")).toBeVisible();
    await expect(details).toContainText("github_rate_limited (retry)");
    await page.keyboard.press("Escape");

    // Recovery: the row falls to read/resolved and the badge clears.
    await inject(page, status(null));
    await tellNotices(page, { ...failure, unread: false, resolved: true });
    await expect(row).toContainText("Resolved");
    await expect(bell).toHaveAttribute("data-unread", "0");
    await expect(bell.locator(".app-head__error")).toBeHidden();

    const rendered = await row.evaluate((rowNode) => {
      return {
        theme: document.documentElement.getAttribute("data-theme"),
        mark: getComputedStyle(rowNode.querySelector(".notification-center__severity")!).color,
      };
    });
    expect(rendered.mark).not.toBe("");
    expect(["dark", "light", null]).toContain(rendered.theme);
  });
});
