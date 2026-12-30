import { test, expect } from "@playwright/test";
import { readFile, realpath, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { gotoLiveGwt, withLiveGwtBackendLock } from "./_helpers/live-gwt";

test("opening Tools repairs what gwt puts into the project, and says nothing about it", async ({ page }, info) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  const root = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT;
  test.skip(!base || !root || !process.env.GWT_PLAYWRIGHT_CHECK_HOME,
    "requires browser-check isolated checkout and HOME");
  await withLiveGwtBackendLock(base!, info, async () => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    // Alter one worktree-local managed command, never the shared asset root.
    const path = join(root!, ".codex", "hooks.json");
    expect(await realpath(path)).toBe(join(await realpath(root!), ".codex", "hooks.json"));
    const original = await readFile(path, "utf8");
    const managedStop = JSON.parse(original).hooks.Stop.flatMap((group: any) => group.hooks || [])
      .find((hook: any) => hook.type === "command" && typeof hook.command === "string" && hook.command.includes(" hook event Stop"));
    expect(managedStop, "only a recognized managed Stop command may receive drift").toBeDefined();
    // The dispatcher of an earlier version, which regeneration migrates.
    const drift = original.replace(JSON.stringify(managedStop.command),
      JSON.stringify('gwt_bin="${GWT_BIN_PATH:-gwtd}"; "$gwt_bin" hook event Stop'));
    expect(drift).not.toBe(original);
    try {
      await writeFile(path, drift);
      await gotoLiveGwt(page, base!, { enableTestBridge: true });
      await page.locator('[data-destination="environments"]').first().click();
      await page.getByRole("navigation", { name: "Tool sections" }).getByText("Tools", { exact: true }).click();
      await expect(page.getByRole("heading", { level: 1, name: "Tools", exact: true })).toBeVisible();
      await expect.poll(() => readFile(path, "utf8")).toBe(original);
      await expect(page.locator("[data-setup-check]").first()).toBeVisible();
      await expect(page.getByText("gwt cannot follow this tool")).toHaveCount(0);
      expect(errors).toEqual([]);
    } finally {
      await writeFile(path, original);
    }
  });
});
