import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { boardEntries, boardWorks, installBoardLogsBackend, type BoardLogsFixture } from "./_helpers/board-logs-backend";

// SPEC board-window FR-038..FR-047: threads, types, works, replies and marks.
const WIDTHS = [[1440, 900], [1024, 768], [390, 844], [360, 800]] as const;
const config = { resolved_provider: "local", resolved_source: "global", signed_in: true };
const errors = new WeakMap<Page, string[]>();
const board = (page: Page) => page.locator(".board-root:visible");
const card = (page: Page, id: string) => board(page).locator(`[data-board-entry-id="${id}"]`);
const threadIds = (page: Page) => board(page).locator(".board-timeline > [data-board-entry-id]")
  .evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.boardEntryId));
const sentPosts = (page: Page) => page.evaluate(() => (window as any).__sent.filter((message: any) => message.kind === "post_board_entry"));

async function open(page: Page, theme: string, fixture: Partial<BoardLogsFixture> = {}) {
  const captured: string[] = [];
  errors.set(page, captured);
  page.on("pageerror", error => captured.push(error.message));
  page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme.includes("light") ? "light" : "dark");
  await installEmbeddedRoutes(page);
  await installBoardLogsBackend(page, { surface: "board", entries: boardEntries, works: boardWorks, config, ...fixture });
  await page.goto(APP_URL);
  await expect(board(page)).toBeVisible();
}

async function expectFits(page: Page, width: number) {
  expect(await page.evaluate(() => [document.documentElement, document.querySelector(".board-root")!, document.querySelector(".board-timeline-scroll")!]
    .map(node => node.scrollWidth <= node.clientWidth)), `nothing scrolls sideways at ${width}px`).toEqual([true, true, true]);
}

test.afterEach(async ({ page }) => {
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});

test("threads, types and works fit every width", async ({ page }, info) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, info.project.name, { config: { ...config, discussion: { repository: "example/sample-app", problem: "rate_limit", detail: "rate limited" } } });
  await expect(card(page, "question").locator(".board-replies > [data-board-entry-id]")).toHaveCount(2);
  await expect(card(page, "answer-2")).toContainText("Reply to Cedar (Codex)");
  await expect(card(page, "handoff")).toContainText("Handoff");
  await expect(board(page).locator(".board-source")).toContainText("example/sample-app");
  await expect(board(page).locator(".board-source-problem")).toContainText("GitHub's request limit is used up.");
  for (const [width, height] of WIDTHS) {
    await page.setViewportSize({ width, height });
    await board(page).locator(".board-all-filter").click();
    await expect(card(page, "user")).toBeInViewport();
    await expectFits(page, width);
    const all = info.outputPath(`board-all-${width}.png`);
    await page.screenshot({ path: all });
    await info.attach(`board-all-${width}`, { path: all, contentType: "image/png" });

    await board(page).locator(".board-question-filter").click();
    expect(await threadIds(page)).toEqual(["question"]);
    await board(page).locator(".board-all-filter").click();
    if (width > 1000) await board(page).locator('[data-lane-key="work-import"]').click();
    else await board(page).getByRole("combobox", { name: "Posts by work" }).selectOption("work-import");
    expect(await threadIds(page)).toEqual(["finding", "handoff"]);
    await expectFits(page, width);
    const work = info.outputPath(`board-work-${width}.png`);
    await page.screenshot({ path: work });
    await info.attach(`board-work-${width}`, { path: work, contentType: "image/png" });

    await board(page).locator(".board-destination-chip").click();
    const box = (await page.locator(".board-destination-popover").boundingBox())!;
    expect(box.x, `the destination settings stay on the page at ${width}px`).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(width);
    expect(box.y).toBeGreaterThanOrEqual(0);
    expect(box.y + box.height).toBeLessThanOrEqual(height);
    await page.keyboard.press("Escape");
  }
});

test("a reply stays in its thread, keeps its draft and goes to the same work", async ({ page }, info) => {
  await open(page, info.project.name);
  await card(page, "finding").locator(":scope > .board-message-actions .board-reply-button").click();
  const reply = card(page, "finding").getByRole("textbox", { name: "Reply to Cedar (Codex)" });
  await expect(reply).toBeFocused();
  await reply.fill("I will change the reader.");
  await card(page, "answer").locator(".board-reply-button").click();
  await expect(card(page, "question").locator(".board-reply-textarea")).toHaveValue("");
  await card(page, "finding").locator(":scope > .board-message-actions .board-reply-button").click();
  await expect(reply).toHaveValue("I will change the reader.");
  await reply.press("Shift+Enter");
  expect(await sentPosts(page)).toEqual([expect.objectContaining({ entry_kind: "status", body: "I will change the reader.",
    parent_id: "finding", target_workspace: "work-import", broadcast: false })]);
});

test("a new post carries its type and work", async ({ page }, info) => {
  await open(page, info.project.name);
  const post = board(page).getByRole("button", { name: "Post", exact: true });
  await expect(post).toBeDisabled();
  await board(page).locator('[data-board-type="finding"]').click();
  await board(page).getByRole("combobox", { name: "Send to" }).selectOption({ label: "To everyone" });
  await board(page).getByRole("textbox", { name: "Post", exact: true }).fill("The export is faster with one worker.");
  await post.click();
  expect(await sentPosts(page)).toEqual([expect.objectContaining({ entry_kind: "impact", body: "The export is faster with one worker.",
    parent_id: null, target_workspace: null, broadcast: true })]);
});

test("posts that arrive while older ones are read are marked until they are seen", async ({ page }, info) => {
  await open(page, info.project.name);
  const scroller = board(page).locator(".board-timeline-scroll");
  await expect(card(page, "user")).toBeInViewport();
  await expect(board(page).locator(".board-work-unread")).toHaveCount(0);
  await scroller.evaluate(node => { node.scrollTop = 0; });
  await page.evaluate(entry => (window as any).__emit({ kind: "board_entries", id: "board-window", has_more_before: false, entries: [entry] }),
    { ...boardEntries[1], id: "late", title: "", body: "One more format changed", body_tree: null, created_at: "2026-12-25T05:00:00Z", updated_at: "2026-12-25T05:00:00Z" });
  await expect(board(page).locator('[data-lane-key="work-import"] .board-work-unread')).toHaveText("1");
  expect(await scroller.evaluate(node => node.scrollTop), "the reading position stays").toBe(0);
  await board(page).getByRole("button", { name: "New posts" }).click();
  await expect(card(page, "late")).toBeInViewport();
  await expect(board(page).locator(".board-work-unread")).toHaveCount(0);
  await expect(card(page, "late").getByRole("img", { name: "Unread" })).toBeVisible();
});

test("an empty Board says what appears here", async ({ page }, info) => {
  await open(page, info.project.name, { entries: [], works: [] });
  await expect(board(page).getByRole("heading", { name: "No posts yet" })).toBeVisible();
  await expect(board(page).locator(".board-source-copy")).toHaveCount(0);
  await page.evaluate(entry => (window as any).__emit({ kind: "board_entries", id: "board-window", has_more_before: false, entries: [entry] }),
    { ...boardEntries[1], id: "only", kind: "status", parent_id: null });
  await expect(card(page, "only")).toBeVisible();
  await board(page).locator(".board-question-filter").click();
  await expect(board(page).getByRole("heading", { name: "No posts of this type" })).toBeVisible();
  await board(page).getByRole("button", { name: "Show all posts" }).click();
  await expect(card(page, "only")).toBeVisible();
});
