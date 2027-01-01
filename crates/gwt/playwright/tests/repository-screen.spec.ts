/* SPEC #7007, SPEC repository-browser-window FR-077 to FR-109 — the
 * Branches screen of a project.
 *
 * AC-039: one screen holds branches, worktrees and files.
 * AC-041, AC-042: a cleanup is checked first; the dialog names what goes and
 *         what stays, and the branch on GitHub stays unless it is ticked.
 * AC-045, AC-046: an open screen does not poll, and every part fits at 1440,
 *         1024, 390 and 360 pixels.
 *
 * AC-050, AC-051: branches that are only on GitHub are listed; a check adds the
 *         new ones, and a start opens the launch screen for that branch.
 *
 * AC-056, AC-058, AC-059: what can be cleared opens from here, checks each
 *         thing first and changes nothing.
 *
 * Runs against the embedded frontend with a stub backend, in both themes,
 * with zero console / page errors. Nothing real is deleted.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { installRepositoryBackend, REPOSITORY } from "./_helpers/repository-backend";
import { chooseInNavigation } from "./_helpers/navigation";

type Sent = { kind?: string; action?: string; branches?: string[]; delete_remote?: boolean; branch_name?: string };

const theme = () => (test.info().project.name.includes("light") ? "light" : "dark");
const sentOf = (page: Page, kind: string): Promise<Sent[]> =>
  page.evaluate(kind => (window as any).__repositorySent.filter((message: Sent) => message.kind === kind), kind);

async function open(page: Page) {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(String(error)));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await installEmbeddedRoutes(page);
  await page.addInitScript(installRepositoryBackend, { fixture: REPOSITORY, appOrigin: new URL(APP_URL).origin, theme: theme() });
  await page.goto(APP_URL);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme());
  await chooseInNavigation(page, '.project-screens [data-surface="branches"]');
  await expect(page.locator('.project-screens [data-surface="branches"]')).toHaveAttribute("aria-current", "page");
  const screen = page.locator('.repo-screen[aria-label="Branches"]');
  await expect(screen.getByRole("heading", { level: 1, name: "Branches" })).toBeVisible();
  await expect(screen.locator("[data-repo-branch]")).toHaveCount(6);
  return { screen, errors };
}

test.describe("Branches", () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test("a cleanup says what goes and what stays before anything is deleted (AC-041, AC-042)", async ({ page }) => {
    const { screen, errors } = await open(page);
    await screen.getByRole("button", { name: "Select 1 merged" }).click();
    await screen.locator('[data-repo-pick="work/issue-127-table-widths"]').check();
    // The button is in sight from the row that was ticked (FR-098).
    const cleanUp = screen.getByRole("button", { name: "Clean up 2…" });
    for (const [width, height] of [[390, 844], [1440, 1000]]) {
      await page.setViewportSize({ width, height });
      await screen.locator('[data-repo-pick="work/issue-127-table-widths"]').scrollIntoViewIfNeeded();
      await expect(cleanUp).toBeInViewport({ ratio: 1 });
      await page.screenshot({ path: test.info().outputPath(`branches-picked-${width}.png`) });
    }
    await cleanUp.click();

    const dialog = page.locator("#branch-cleanup-modal .modal-shell");
    await expect(dialog.getByRole("heading", { name: "Clean up branches" })).toBeVisible();
    await expect(dialog.locator("[data-cleanup-kept]")).toContainText("Its last commit is not in origin/develop");
    await expect(dialog).not.toContainText(/discard/i);
    expect(await sentOf(page, "run_branch_cleanup"), "nothing is deleted by checking").toEqual([]);

    await dialog.getByRole("button", { name: "Run cleanup" }).click();
    await expect(dialog.getByRole("heading", { name: "Cleanup result" })).toBeVisible();
    const [run] = await sentOf(page, "run_branch_cleanup");
    expect([run.branches, run.delete_remote]).toEqual([["work/issue-131-login-timeout"], false]);
    await dialog.getByRole("button", { name: "Close" }).click();
    await expect(screen.locator('[data-repo-worktree="work/issue-131-login-timeout"]')).toHaveCount(0);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("a branch that is only on GitHub can be started here (AC-050, AC-051)", async ({ page }) => {
    const { screen, errors } = await open(page);
    const github = screen.getByRole("region", { name: "On GitHub only" });
    await expect(github.locator("[data-repo-github]")).toHaveCount(3);
    expect((await sentOf(page, "repository")).map(({ action }) => action), "opening asks GitHub nothing").not.toContain("check_github");
    await github.getByRole("button", { name: "Check GitHub" }).click();
    await expect(github.locator("[data-repo-github]")).toHaveCount(4);
    await github.locator('[data-repo-github="feature/dark-theme"]').getByRole("button", { name: "Start here" }).click();
    const sheet = page.getByRole("dialog", { name: "Start by hand" });
    await expect(sheet.getByLabel("Branch")).toHaveValue("feature/dark-theme");
    await sheet.getByLabel("What to do").fill("Finish the dark theme");
    await sheet.getByRole("button", { name: "Start", exact: true }).click();
    await expect.poll(async () => (await sentOf(page, "start_by_hand")).map(({ target, branch, request }) => ({ target, branch, request })))
      .toEqual([{ target: "one_off", branch: "feature/dark-theme", request: "Finish the dark theme" }]);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("what can be cleared is checked first and only shown (AC-056, AC-058, AC-059, AC-062)", async ({ page }, info) => {
    const { screen, errors } = await open(page);
    await screen.getByRole("button", { name: "What can be cleared" }).click();
    const clearable = page.getByRole("region", { name: "What can be cleared" });
    await expect(clearable.locator("[data-clearable-summary]")).toHaveText(
      "1 folder, 2 build caches, 1 saved change and the records of 2 projects can be cleared. They take 16.2 GB.");
    await expect(page.locator('.project-screens [data-surface="branches"]')).toHaveAttribute("aria-current", "page");
    await expect(clearable.locator('[data-clearable="/fixture/work/issue-131"]')).toContainText("Can be cleared");
    await clearable.getByText("4 folders stay").click();
    await clearable.locator('[data-clearable-section="folders"]').getByRole("button", { name: "Measure them too" }).click();
    await expect(clearable.locator('[data-clearable="/fixture/work/issue-142"]')).toContainText("96.3 GB");
    await clearable.getByText("2 build caches stay").click();
    await expect(clearable.locator('[data-clearable="build:/fixture/work/issue-142"]')).toContainText("91.2 GB");
    await clearable.getByText("1 saved change stays").click();
    for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
      await page.setViewportSize({ width, height });
      for (const part of ["folders", "builds", "saved", "projects"]) {
        await clearable.locator(`[data-clearable-section="${part}"]`).scrollIntoViewIfNeeded();
        const shot = info.outputPath(`clearable-${part}-${width}.png`);
        await page.screenshot({ path: shot });
        await info.attach(`clearable-${part}-${width}`, { path: shot, contentType: "image/png" });
      }
      const wide = await clearable.evaluate(root => [document.documentElement, root, ...root.querySelectorAll("*")]
        .filter(node => node.scrollWidth > node.clientWidth + 1 && node.clientWidth > 1
          && !["hidden", "clip"].includes(getComputedStyle(node).overflowX) && getComputedStyle(node).display !== "inline")
        .map(node => node.className || node.tagName));
      expect(wide, `nothing is wider than its place at ${width}`).toEqual([]);
    }
    const asked = (await sentOf(page, "repository")).map(({ action }) => action);
    expect(new Set(asked)).toEqual(new Set(["load", "list_files", "saved_work", "unused_projects", "clearing", "check_cleanup", "measure_folder", "build_caches", "check_build_cache", "check_saved_work"]));
    expect(await sentOf(page, "run_branch_cleanup"), "looking deletes nothing").toEqual([]);
    await clearable.getByRole("button", { name: "← Branches" }).click();
    await expect(screen.getByRole("heading", { level: 1, name: "Branches" })).toBeVisible();
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("once a person allows it, what they pick is cleared after a question (AC-060, AC-061, AC-064, AC-059)", async ({ page }, info) => {
    const { screen, errors } = await open(page);
    await screen.getByRole("button", { name: "What can be cleared" }).click();
    const clearable = page.getByRole("region", { name: "What can be cleared", exact: true });
    await expect(clearable.locator("[data-clearable-summary]")).toContainText("can be cleared");
    await expect(clearable.locator(".repo-screen__check")).toHaveCount(0);
    const sheet = page.getByRole("alertdialog");
    const allow = clearable.getByRole("switch", { name: "Let this screen clear things" });
    await allow.click();
    await sheet.getByRole("button", { name: "Allow" }).click();
    await expect(allow).toBeChecked();
    await expect(clearable.locator(".repo-screen__check")).toHaveCount(6);

    const saved = clearable.locator('[data-clearable-section="saved"]');
    await saved.getByRole("checkbox").check();
    const projects = clearable.locator('[data-clearable-section="projects"]');
    await projects.getByRole("button", { name: "Select all 2" }).click();
    const builds = clearable.locator('[data-clearable-section="builds"]');
    await builds.getByRole("checkbox", { name: "Select work/issue-138" }).check();
    await expect(builds.locator("[data-clearable-frees]")).toHaveText("Frees about 11.4 GB.");
    for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
      await page.setViewportSize({ width, height });
      for (const part of ["folders", "builds", "saved", "projects"]) {
        await clearable.locator(`[data-clearable-section="${part}"]`).scrollIntoViewIfNeeded();
        const shot = info.outputPath(`clearing-${part}-${width}.png`);
        await page.screenshot({ path: shot });
        await info.attach(`clearing-${part}-${width}`, { path: shot, contentType: "image/png" });
      }
      const wide = await clearable.evaluate(root => [document.documentElement, root, ...root.querySelectorAll("*")]
        .filter(node => node.scrollWidth > node.clientWidth + 1 && node.clientWidth > 1
          && !["hidden", "clip"].includes(getComputedStyle(node).overflowX) && getComputedStyle(node).display !== "inline")
        .map(node => node.className || node.tagName));
      expect(wide, `nothing is wider than its place at ${width}`).toEqual([]);
    }
    await page.setViewportSize({ width: 1440, height: 1000 });

    await saved.getByRole("button", { name: "Delete 1 saved change…" }).click();
    await sheet.getByRole("button", { name: "Delete" }).click();
    await expect(saved.locator("[data-clearable-done]")).toHaveText("1 saved change deleted.");
    await builds.getByRole("button", { name: "Delete 1 build cache…" }).click();
    await expect(sheet).toContainText("Your work stays, also what is not committed.");
    await sheet.getByRole("button", { name: "Delete" }).click();
    await expect(builds.locator("[data-clearable-done]")).toHaveText("1 build cache deleted, about 11.4 GB.");
    await projects.getByRole("button", { name: "Move the records of 2 projects aside…" }).click();
    await sheet.getByRole("button", { name: "Move aside" }).click();
    await expect(projects.locator("[data-clearable-done]")).toContainText("Nothing was deleted.");
    await expect(projects).toContainText("gwt keeps no records of unused projects.");
    const folders = clearable.locator('[data-clearable-section="folders"]');
    await folders.getByRole("checkbox").check();
    await folders.getByRole("button", { name: "Clean up 1 folder…" }).click();
    const cleanup = page.locator("#branch-cleanup-modal .modal-shell");
    await cleanup.getByRole("button", { name: "Run cleanup" }).click();
    await cleanup.getByRole("button", { name: "Close" }).click();
    await expect(folders).toContainText("No folder of a finished task is left over.");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("branches, worktrees, saved changes and files fit at every width (AC-039, AC-045, AC-046, AC-053)", async ({ page }, info) => {
    const { screen, errors } = await open(page);
    await screen.locator('[data-repo-file="src"]').click();
    await screen.locator('[data-repo-file="src/main.ts"]').click();
    await expect(screen.locator(".repo-screen__text")).toContainText("createServer({ port: 3000 })");
    const saved = screen.locator("[data-repo-saved]");
    await expect(saved.locator("[data-repo-saved-copy]")).toHaveCount(2);
    await saved.getByText("3 files changed").click();
    await expect(saved.getByText("src/export/customers.ts")).toBeVisible();
    for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
      await page.setViewportSize({ width, height });
      for (const [part, target] of [["branches", ".repo-screen__header"], ["github", ".repo-screen__github"], ["worktrees", '[aria-label="Worktrees"]'], ["saved", "[data-repo-saved]"], ["files", ".repo-screen__files"]]) {
        await screen.locator(target).evaluate(node => {
          const root = node.closest(".repo-screen")!;
          root.scrollTop += node.getBoundingClientRect().top - root.getBoundingClientRect().top;
          // The picture is of the drawn page, not of the moment after the jump.
          return new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
        });
        const shot = info.outputPath(`branches-${part}-${width}.png`);
        await page.screenshot({ path: shot });
        await info.attach(`branches-${part}-${width}`, { path: shot, contentType: "image/png" });
      }
      const wide = await page.evaluate(() => {
        const root = document.querySelector('.repo-screen[aria-label="Branches"]')!;
        // Long lines of a file scroll in their own box.
        return [document.documentElement, root, ...root.querySelectorAll("*")]
          .filter(node => !node.closest(".repo-screen__code") && node.scrollWidth > node.clientWidth + 1
            && node.clientWidth > 1 && !["hidden", "clip"].includes(getComputedStyle(node).overflowX)
            && getComputedStyle(node).display !== "inline")
          .map(node => `${node.tagName}.${node.className}`);
      });
      expect(wide, `nothing runs past its box at ${width}px`).toEqual([]);
    }
    const loads = (await sentOf(page, "repository")).filter(({ action }) => action === "load");
    expect(loads, "an open screen reads once").toHaveLength(1);
    expect(errors, "zero console/page errors").toEqual([]);
  });
});
