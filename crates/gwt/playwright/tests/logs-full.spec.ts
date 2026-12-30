import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { commandOutput, installBoardLogsBackend, logEntries } from "./_helpers/board-logs-backend";

// SPEC logs-window FR-014..FR-022.
const errors = new WeakMap<Page, string[]>();
const logs = (page: Page) => page.locator(".logs-root:visible");
const row = (page: Page, id: number) => logs(page).locator(`[data-log-id="${id}"]`);
const append = (page: Page, id: number, severity: string, message: string) => page.evaluate(entry =>
  (window as any).__emit({ kind: "log_entry_appended", entry }), { id, severity, source: "gwt::test", message, fields: {},
  project_scope: APP_PROJECT_KEY, timestamp: "2026-12-25T06:00:00Z" });

test.beforeEach(async ({ page }, info) => {
  const captured: string[] = [];
  errors.set(page, captured);
  page.on("pageerror", error => captured.push(error.message));
  page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
  await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), info.project.name.includes("light") ? "light" : "dark");
  await installEmbeddedRoutes(page);
  await installBoardLogsBackend(page, { surface: "logs", entries: [], logs: logEntries, output: commandOutput, otherLogs: [{ ...logEntries[0], id: 90, message: "The other project opened" }] });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(APP_URL);
  await expect(logs(page).locator(".logs-entry")).toHaveCount(7);
});

test.afterEach(async ({ page }) => {
  expect(errors.get(page), "zero console/page errors").toEqual([]);
});

test("records, their details and the filters fit every width", async ({ page }, info) => {
  await expect(row(page, 6)).toContainText("docker compose up --detach · 15 s");
  await expect(row(page, 6)).toContainText("Exit code 125");
  for (const [width, height] of [[1440, 900], [1024, 768], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    const fits = async () => expect(await page.evaluate(() => [document.documentElement, document.querySelector(".logs-root")!, document.querySelector(".logs-timeline")!]
      .map(node => node.scrollWidth <= node.clientWidth)), `nothing scrolls sideways at ${width}px`).toEqual([true, true, true]);
    await fits();
    const list = info.outputPath(`logs-list-${width}.png`);
    await page.screenshot({ path: list });
    await info.attach(`logs-list-${width}`, { path: list, contentType: "image/png" });
    await row(page, 6).locator(".logs-entry-main").click();
    await expect(row(page, 6).locator(".logs-entry-more")).toContainText('"exit_code": 125');
    await expect(row(page, 6).getByRole("button", { name: "Copy diagnostics" })).toBeVisible();
    await fits();
    const open = info.outputPath(`logs-open-${width}.png`);
    await page.screenshot({ path: open });
    await info.attach(`logs-open-${width}`, { path: open, contentType: "image/png" });
    await row(page, 6).locator(".logs-entry-main").click();
    await logs(page).locator('[data-log-level="error"]').click();
    await expect(logs(page).locator(".logs-entry")).toHaveCount(1);
    await logs(page).locator('[data-log-level="debug"]').click();
  }
});

// FR-027: on a phone the records come first, and a filter in use is never folded away.
test("a phone folds the controls that are used less", async ({ page }, info) => {
  const more = logs(page).locator(".logs-more-toggle");
  const search = logs(page).getByLabel("Filter by text");
  await expect(more).toBeHidden();
  await expect(search).toBeVisible();
  await page.setViewportSize({ width: 360, height: 800 });
  await expect(search).toBeHidden();
  const bar = (await logs(page).locator(".logs-filter-bar").boundingBox())!;
  expect(bar.height, "source and level only").toBeLessThan(125);
  await more.click();
  await expect(more).toHaveAttribute("aria-expanded", "true");
  await expect(logs(page).getByRole("button", { name: "Report a gwt bug" })).toBeVisible();
  const open = info.outputPath("logs-more-360.png");
  await page.screenshot({ path: open });
  await info.attach("logs-more-360", { path: open, contentType: "image/png" });
  await search.fill("docker");
  await expect(more).toBeDisabled();
  await search.fill("");
  await more.click();
  await expect(search).toBeHidden();
});

// bug-report-sheet FR-001: the same sheet as in the navigation.
test("a gwt bug is reported from the logs", async ({ page }) => {
  await logs(page).getByRole("button", { name: "Report a gwt bug" }).click();
  await expect(page.getByRole("dialog", { name: "Report a gwt bug" })).toBeVisible();
});

// FR-025.
test("messages between agents are read among the project's records", async ({ page }, info) => {
  await page.evaluate(() => (window as any).__emit({ kind: "log_messages", id: (window as any).__sent.find((message: any) => message.kind === "load_logs").id, messages: [
    { id: "ask", created_at: "2026-12-25T06:10:00Z", author: "Aster (Codex)", kind: "question", title: "Who owns the task list", issue: 42,
      body: "I need to change the order of the list for my task.\n\nIs somebody else editing the same file right now? If so I will wait for that change and build on top of it." },
    { id: "all", created_at: "2026-12-25T06:20:00Z", author: "Basil (Claude Code)", kind: "status", body: "The build on develop is green again." },
  ] }));
  const message = (id: string) => logs(page).locator(`[data-log-id="message-${id}"]`);
  await expect(logs(page).locator(".logs-entry")).toHaveCount(9);
  await expect(message("ask")).toContainText("Question: Who owns the task list. I need to change the order");
  await expect(message("all")).toContainText("Report: The build on develop is green again.");
  await expect(message("all").getByRole("button", { name: /Open task/ })).toHaveCount(0);
  await logs(page).locator(".logs-process-kind-select").selectOption("messages");
  await expect(logs(page).locator(".logs-entry")).toHaveCount(2);
  await message("ask").locator(".logs-entry-main").click();
  await expect(message("ask").locator(".logs-entry-more")).toContainText("Is somebody else editing the same file right now?");
  for (const [width, height] of [[1440, 900], [390, 844]]) {
    await page.setViewportSize({ width, height });
    expect(await logs(page).evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`logs-messages-${width}.png`) });
  }
  await message("ask").getByRole("button", { name: "Open task #42", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).__sent.filter((message: any) => message.kind === "create_window").map((message: any) => message.preset)))
    .toContain("issue");
});

test("an open record keeps its place while newer ones arrive", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await row(page, 4).locator(".logs-entry-main").click();
  const timeline = logs(page).locator(".logs-timeline");
  await timeline.evaluate(node => { node.scrollTop = 120; });
  const top = async () => (await row(page, 4).boundingBox())!.y;
  const before = await top();
  for (let index = 0; index < 12; index += 1) await append(page, 100 + index, "info", `Live ${index}`);
  await expect(logs(page).locator(".logs-entry")).toHaveCount(19);
  expect(Math.abs(await top() - before)).toBeLessThanOrEqual(1);
  // One by one, so that a fraction of a pixel left over each time would add up.
  for (let index = 0; index < 40; index += 1) {
    await append(page, 200 + index, "info", `Later ${index}`);
    await expect(logs(page).locator(".logs-entry")).toHaveCount(20 + index);
  }
  expect(Math.abs(await top() - before), "after 40 more, one by one").toBeLessThanOrEqual(1);
});

test("the unread button opens an alert that the filters hide", async ({ page }) => {
  await logs(page).locator('[data-log-level="error"]').click();
  await append(page, 200, "warn", "Slot released");
  await logs(page).getByRole("button", { name: "Next unread: 1 warning" }).click();
  await expect(row(page, 200)).toBeInViewport();
  await expect(row(page, 200).locator(".logs-entry-main")).toBeFocused();
  await expect(row(page, 200).locator(".logs-entry-more")).toBeVisible();
  await expect(logs(page).locator('[data-log-level="debug"]')).toHaveAttribute("aria-pressed", "true");
  await expect(logs(page).locator(".logs-unread-button")).toBeHidden();
});

test("gwt logs show only gwt's own records, and no match can be cleared", async ({ page }) => {
  await logs(page).locator('[data-log-scope="global"]').click();
  await expect(logs(page).locator(".logs-entry-message")).toHaveText(["gwt is up to date"]);
  await logs(page).getByRole("searchbox", { name: "Filter by text" }).fill("nothing like this");
  await expect(logs(page).getByRole("heading", { name: "No matching records" })).toBeVisible();
  await logs(page).getByRole("button", { name: "Clear filters" }).click();
  await expect(logs(page).locator(".logs-entry")).toHaveCount(1);
});

// FR-023.
test("the log of another open project, and the diagnostics as a file", async ({ page }, info) => {
  await expect(logs(page).getByRole("combobox", { name: "Project" })).toHaveCount(0);
  const project = (key: string, title: string) => ({ project_key: key, title, running: 0, error: false, disconnected: false });
  await page.evaluate(projects => (window as any).__emit({ kind: "side_list", full: true, projects, tasks: [], removed: [] }),
    [project(APP_PROJECT_KEY, "sample-app"), project("fedcba9876543210", "notes-with-a-rather-long-project-name")]);
  const choice = logs(page).getByRole("combobox", { name: "Project" });
  await choice.selectOption("fedcba9876543210");
  await expect(logs(page).locator(".logs-entry-message")).toHaveText(["The other project opened"]);
  await expect(logs(page).locator(".logs-foot")).toContainText("newer records of this project");
  await logs(page).getByRole("button", { name: "Export diagnostics" }).click();
  await expect(logs(page).locator(".logs-export")).toContainText("The file holds 1 record of this list. Keys, tokens");
  await logs(page).getByText("See what is in the file").click();
  await expect(logs(page).locator(".logs-export pre")).toContainText("Project opened");
  for (const [width, height] of [[1440, 900], [1024, 768], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    expect(await logs(page).evaluate(node => node.scrollWidth <= node.clientWidth), `nothing scrolls sideways at ${width}px`).toBe(true);
    const path = info.outputPath(`logs-export-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`logs-export-${width}`, { path, contentType: "image/png" });
  }
  const download = page.waitForEvent("download");
  await logs(page).getByRole("link", { name: "Save file" }).click();
  expect((await download).suggestedFilename()).toBe("gwt-diagnostics-2026-12-25T02-00-00Z.jsonl");
  await logs(page).locator(".logs-export").getByRole("button", { name: "Close" }).click();
  await expect(logs(page).locator(".logs-export")).toHaveCount(0);
});

// FR-029: what gwt's own commands printed, one row for each command.
test("the output of gwt's own commands, and what is gone from it", async ({ page }, info) => {
  await logs(page).locator('[data-log-scope="commands"]').click();
  const rows = logs(page).locator(".logs-entry");
  await expect(rows).toHaveCount(5);
  await expect(rows.nth(0)).toContainText("docker compose up --detach");
  await expect(rows.nth(0)).toContainText("Running");
  await expect(rows.nth(1)).toContainText("Exit code 1");
  await expect(rows.nth(4)).toContainText("Partial output");
  await expect(logs(page).getByRole("button", { name: "Export diagnostics" })).toHaveCount(0);
  for (const [width, height] of [[1440, 900], [1024, 768], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    for (const [name, index, part] of [["output", 1, "failed to push some refs"], ["partial", 4, "Only part of this output is left"]] as const) {
      await rows.nth(index).locator(".logs-entry-main").click();
      await expect(rows.nth(index).locator(".logs-entry-more")).toContainText(part);
      expect(await page.evaluate(() => [document.documentElement, document.querySelector(".logs-root")!, document.querySelector(".logs-timeline")!]
        .map(node => node.scrollWidth <= node.clientWidth)), `nothing scrolls sideways at ${width}px`).toEqual([true, true, true]);
      const path = info.outputPath(`logs-commands-${name}-${width}.png`);
      await page.screenshot({ path });
      await info.attach(`logs-commands-${name}-${width}`, { path, contentType: "image/png" });
    }
    await rows.nth(4).locator(".logs-entry-main").click();
  }
  await logs(page).locator('[data-log-level="warn"]').click();
  await expect(rows).toHaveCount(1);
});
