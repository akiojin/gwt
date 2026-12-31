import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { gotoLiveGwt, sendLiveGwtEvent, withLiveGwtBackendLock } from "./_helpers/live-gwt";
import { useManagedBrowserSource } from "./_helpers/managed-browser-source";

// Apply the deadline before Playwright creates the headed browser/page fixtures.
test.describe.configure({ timeout: 180_000 });
useManagedBrowserSource(test);

test("Issue #6933 Codex cache is the list gwt picks the model of new work from", async ({ page }, info) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  const home = process.env.GWT_PLAYWRIGHT_CHECK_HOME;
  test.skip(!base || !home, "requires browser-check isolated checkout and HOME");
  await withLiveGwtBackendLock(base!, info, async () => {
    const cache = JSON.parse(await readFile(join(home!, ".codex/models_cache.json"), "utf8"));
    const expected = cache.models.filter((row: any) => row.visibility === "list")
      .sort((a: any, b: any) => a.priority - b.priority)
      .map((row: any) => ({ value: row.slug, label: row.display_name }));
    expect(expected.length).toBeGreaterThan(0);
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    await gotoLiveGwt(page, base!, { enableTestBridge: true });
    await page.waitForFunction(() => ((window as any).__gwtPlaywrightMessages ?? [])
      .some(({ payload }: any) => payload.kind === "workspace_state"));
    const theme = info.project.name.endsWith("light") ? "light" : "dark";
    await page.locator(`#op-theme-toggle [data-theme-value="${theme}"]`).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const projectHash = process.env.GWT_PLAYWRIGHT_PROJECT_HASH ?? process.env.GWT_REPO_HASH;
    expect(projectHash).toBeTruthy();
    const reportsPath = join(home!, ".gwt/projects", projectHash!, "project-state/pm-reports.jsonl");
    await expect.poll(async () => {
      const text = await readFile(reportsPath, "utf8").catch(error => {
        if (error.code === "ENOENT") return "";
        throw error;
      });
      return text.split("\n").filter(Boolean).map(line => JSON.parse(line))
        .filter(report => report.body.startsWith("# Codex model list changed")).length;
    }, { timeout: 60_000, message: "weekly comparison runs even with Issues disabled" }).toBe(1);

    const wizardEvent = async (event: unknown) => {
      const after = await page.evaluate(() => (window as any).__gwtPlaywrightMessageSequence);
      await sendLiveGwtEvent(page, event);
      return page.waitForFunction(after => ((window as any).__gwtPlaywrightMessages ?? [])
        .findLast(({ sequence, payload }: any) => sequence > after && payload.kind === "launch_wizard_state"
          && payload.wizard && !payload.wizard.is_hydrating)?.payload.wizard, after).then(handle => handle.jsonValue());
    };
    await wizardEvent({ kind: "open_active_work_launch_wizard", branch_name: process.env.GWT_PLAYWRIGHT_BRANCH_NAME });
    const action = (action: unknown) => wizardEvent({ kind: "launch_wizard_action", action });
    await action({ kind: "use_start_method", method: "configure_and_start" });
    const wizard = await action({ kind: "set_agent", agent_id: "codex" });
    expect(wizard.model_options.map(({ value, label }: any) => ({ value, label }))).toEqual(expected);
    // gwt picks the model of new work from that list; nobody chooses one here.
    expect(wizard.model_is_chosen).toBe(true);
    const wizardModal = page.locator("#wizard-modal");
    await expect(wizardModal).toContainText("gwt picks the model and reasoning for new work.");
    await expect(wizardModal.getByLabel("Model", { exact: true })).toHaveCount(0);
    await page.locator("#wizard-cancel-button").click();
    expect(errors).toEqual([]);
  });
});
