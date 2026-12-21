import { expect, test } from "@playwright/test";
import { installEmbeddedRoutes, ORIGIN_URL } from "./_helpers/embedded-frontend";

test("Board preserves posts across incremental updates and supports replies and lane folding", async ({ page }, info) => {
  const theme = info.project.name.endsWith("light") ? "light" : "dark";
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await page.setViewportSize({ width: 1100, height: 1050 });
  await installEmbeddedRoutes(page);
  await page.route(`${ORIGIN_URL}board-fixture`, route => route.fulfill({ contentType: "text/html", body: `<!doctype html>
    <html data-theme="${theme}"><head><link rel="stylesheet" href="/styles/tokens.css"><link rel="stylesheet" href="/styles/app.css"></head>
    <body><div id="board"><div class="window-body" style="height:90vh"></div></div><script type="module">
      import { createBoardLogsSurface } from '/board-logs-surface.js';
      window.posts = [];
      const surface = createBoardLogsSurface({
        send(message) {
          if (message.kind === "post_board_entry") window.posts.push(message);
          if (message.kind === "load_board_history") {
            queueMicrotask(() => surface.applyBoardLogsReceiveEvent({
              kind: "board_history_page", id: "b", entries: [], has_more_before: false
            }));
          }
        },
        focusOrSpawnPreset() {}, sendWindowFocus() {}, focusWindowLocally() {},
        activeWorkspace: () => ({ windows: [{ id: "b", preset: "board" }] }),
        activeProjectTab: () => null, getActiveWorkProjection: () => null,
        windowMap: new Map([["b", document.querySelector("#board")]]),
        createNode(tag, className, text) {
          const node = document.createElement(tag);
          node.className = className;
          node.textContent = text ?? "";
          return node;
        }
      });
      surface.mountBoardWindow({ id: "b" }, document.querySelector(".window-body"));
      window.postEntry = entry => surface.applyBoardLogsReceiveEvent({
        kind: "board_entries", id: "b", entries: [entry], has_more_before: true
      });
      window.postEntry({ id: "a", author: "Agent", author_kind: "agent", agent_color: "cyan", title: "Build",
        created_at: "2026-12-01T12:00:00Z", body: "Ready", body_tree: [
          { type: "paragraph", children: [{ type: "strong", children: [{ type: "text", text: "Ready" }] }] }
        ] });
    </script></body></html>` }));
  await page.goto(`${ORIGIN_URL}board-fixture`);
  const first = page.locator('[data-board-entry-id="a"]');
  await expect(first).toHaveAttribute("data-agent-color", "cyan");
  await expect(first.locator(".agent-dot")).toBeVisible();
  await expect(first.locator("strong")).toHaveText("Ready");
  await first.locator(".board-reply-button").focus();
  await first.evaluate(card => {
    getSelection()!.selectAllChildren(card.querySelector("strong")!);
    (window as any).postEntry({ id: "b", parent_id: "a", author_kind: "user", author: "User",
      created_at: "2026-12-01T12:01:00Z", body: "<b>Thanks</b>" });
  });
  await expect(page.locator(".board-message.user .is-plaintext")).toHaveText("<b>Thanks</b>");
  await expect(page.locator(".board-message.user .agent-dot")).toHaveCount(0);
  await expect(first.locator(".board-reply-button")).toBeFocused();
  expect(await page.evaluate(() => getSelection()?.toString())).toBe("Ready");
  await page.locator(".board-reply-quote").click();
  await expect(first).toBeFocused();
  await first.locator(".board-reply-button").click();
  await expect(page.locator(".board-textarea")).toBeFocused();
  await expect(page.locator(".board-reply-banner")).toContainText("Agent");
  const body = page.locator(".board-textarea");
  const title = page.locator(".board-title-input");
  await expect(title).toHaveAttribute("maxlength", "150");
  await title.fill(" Subject ");
  await body.fill(" Draft ");
  await page.getByRole("button", { name: "Cancel reply" }).click();
  await expect(page.locator(".board-reply-banner")).toHaveCount(0);
  await first.locator(".board-reply-button").click();
  await expect(body).toHaveValue(" Draft ");
  await expect(title).toHaveValue(" Subject ");
  await page.getByRole("button", { name: "Load earlier entries" }).click();
  await expect(page.locator(".board-load-older")).toHaveCount(0);
  await expect(first).toBeVisible();
  await page.screenshot({ path: info.outputPath("board.png") });
  const lane = page.locator(".board-lane-header");
  await lane.click();
  await expect(lane).toHaveAttribute("aria-expanded", "false");
  await expect(first).toBeHidden();
  await lane.click();
  await expect(first).toBeVisible();
  await body.dispatchEvent("keydown", { key: "Enter", shiftKey: true, isComposing: true });
  expect(await page.evaluate(() => (window as any).posts)).toEqual([]);
  await body.press("Shift+Enter");
  await expect(page.getByRole("button", { name: "Saving..." })).toBeDisabled();
  await body.press("Shift+Enter");
  expect(await page.evaluate(() => (window as any).posts)).toEqual([
    expect.objectContaining({ body: "Draft", title: "Subject", parent_id: "a",
      broadcast: true, target_workspace: null }),
  ]);
  expect(errors).toEqual([]);
});
