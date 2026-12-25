import { expect, test } from "@playwright/test";
import { chooseInNavigation } from "./_helpers/navigation";
import {
  gotoLiveGwt,
  sendLiveGwtEvent,
  withLiveGwtBackendLock,
} from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";

test.afterEach(async ({ page }) => {
  if (!BASE || page.isClosed()) return;
  // Move away from Settings before closing its fixed live view.
  await page.locator('button[data-surface="agents"]').click();
  const settings = page.locator('.workspace-window[data-preset="settings"]');
  const ids = await settings.evaluateAll(windows => windows.map(window => (window as HTMLElement).dataset.id));
  const cursor = await page.evaluate(() => (window as any).__gwtPlaywrightMessageSequence);
  for (const id of ids) await sendLiveGwtEvent(page, { kind: "close_window", id });
  await sendLiveGwtEvent(page, { kind: "list_windows" });
  // Wait for the backend's close/readback sequence before checking its DOM projection.
  await page.waitForFunction(({ cursor, ids }) => ((window as any).__gwtPlaywrightMessages ?? [])
    .some(({ sequence, payload }: any) => sequence > cursor && payload.kind === "window_list"
      && Array.isArray(payload.windows) && !payload.windows.some((window: any) => ids.includes(window.id))), { cursor, ids });
  await expect(settings).toHaveCount(0);
});

// Issue #4777 AC-CAND1, AC-CAND2, AC-CAND4 and AC-CAND6: Settings offers no
// launch candidates, and the Agents list alone decides who starts next.
test.describe("Issues candidate pool", () => {
  test.skip(!BASE, "requires an isolated checkout gwt instance");
  test.setTimeout(180_000);
  test.use({ viewport: { width: 1440, height: 1000 } });

  test("has no settings of its own and follows the Agents list", async ({ page }, info) => {
    await withLiveGwtBackendLock(BASE, info, async () => {
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      const open = async () => {
        await gotoLiveGwt(page, BASE, { enableTestBridge: true });
        await page.waitForFunction(() => ((window as any).__gwtPlaywrightMessages ?? [])
          .some(({ payload }: any) => payload.kind === "workspace_state"));
      };
      const request = async (message: Record<string, unknown>, kinds: string[]): Promise<any> => {
        const cursor = await page.evaluate(() => (window as any).__gwtPlaywrightMessageSequence);
        await sendLiveGwtEvent(page, message);
        return page.waitForFunction(({ cursor, kinds }) => ((window as any).__gwtPlaywrightMessages ?? [])
          .find(({ sequence, payload }: any) => sequence > cursor && kinds.includes(payload.kind))?.payload,
        { cursor, kinds }).then(handle => handle.jsonValue());
      };
      const readRoster = async () => (await request(
        { kind: "agent_roster", action: { kind: "read" }, expected_revision: null }, ["agent_roster"])).roster;
      const readPool = async () => (await request(
        { kind: "get_issue_monitor_profiles" }, ["issue_monitor_profiles"])).profiles;
      const members = async () => (await readRoster()).members.map((member: any) => member.agent_member_id);
      const register = async (name: string) => {
        const { revision } = await readRoster();
        const cursor = await page.evaluate(() => (window as any).__gwtPlaywrightMessageSequence);
        await sendLiveGwtEvent(page, { kind: "agent_roster", expected_revision: revision,
          action: { kind: "add", agent_id: "codex", name } });
        // The screen reads the roster too, so wait for the reply that has the new member.
        const reply = await page.waitForFunction(({ cursor, name }) => ((window as any).__gwtPlaywrightMessages ?? [])
          .find(({ sequence, payload }: any) => sequence > cursor && (payload.kind === "agent_roster_error"
            || (payload.kind === "agent_roster" && payload.roster.members.some((member: any) => member.name === name))))?.payload,
        { cursor, name }).then(handle => handle.jsonValue()) as any;
        expect(reply.kind, reply.message).toBe("agent_roster");
        const added = reply.roster.members.find((member: any) => member.name === name);
        return added.agent_member_id as string;
      };

      await open();
      const theme = info.project.name.endsWith("light") ? "light" : "dark";
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await chooseInNavigation(page, '[data-destination=agents]');
      const released = await register(`Released ${theme}`), next = await register(`Next ${theme}`);
      const seeded = await request({ kind: "issue_monitor_profiles_set", request_id: 477785,
        profiles: [{ agent_member_id: released, agent_id: "codex", docker_service: "kept-service", prefer_for: ["kind:spec"] }] },
      ["issue_monitor_profiles", "issue_monitor_profiles_write_failed"]);
      expect(seeded.kind, seeded.message).toBe("issue_monitor_profiles");
      expect(await readPool()).toMatchObject([{ agent_member_id: released, prefer_for: ["kind:spec"] }]);

      await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } })));
      const issues = page.locator('.workspace-window[data-preset="settings"] [data-settings-panel="issues"]');
      await expect(issues).toBeVisible();
      await expect(issues.locator("[data-settings-environments]")).toContainText("Available execution environments");
      await expect(issues).not.toContainText(/candidate|Prefer for|Use registered profiles/i);
      await expect(issues.locator("[data-profile-field]")).toHaveCount(0);
      await info.attach(`issues-settings-${theme}`, {
        body: await issues.screenshot({ path: info.outputPath(`issues-settings-${theme}.png`) }), contentType: "image/png",
      });

      // The order of the list is the order members are recommended to the PM.
      await chooseInNavigation(page, '[data-destination=agents]');
      const row = (id: string) => page.locator(`.agents-surface:not(.agents-surface--preview) .roster-row[data-member-id="${id}"]`);
      const before = await members();
      expect(before.indexOf(next)).toBe(before.indexOf(released) + 1);
      await row(next).locator('[data-action="move-up"]').click();
      await expect.poll(async () => (await members()).indexOf(next)).toBe(before.indexOf(released));

      // Deleting the only candidate hands its place to a member of the same tool.
      await row(released).locator('[data-action="remove"]').click();
      const dialog = page.locator("#roster-delete-modal");
      await expect(dialog).toHaveClass(/open/);
      await dialog.locator('[data-role="roster-delete-confirm"]').click();
      await expect(row(released)).toHaveCount(0);
      const remaining = await readRoster();
      const pool = await readPool();
      expect(pool).toHaveLength(1);
      expect(pool[0]).toMatchObject({ agent_id: "codex", docker_service: "kept-service" });
      expect(pool[0].prefer_for ?? []).toEqual([]);
      expect(pool[0].agent_member_id).toBe(remaining.members
        .find((member: any) => member.agent_id === "codex" && !member.pm_project_key).agent_member_id);
      await info.attach(`agents-after-delete-${theme}`, {
        body: await page.screenshot({ path: info.outputPath(`agents-after-delete-${theme}.png`) }), contentType: "image/png",
      });

      const order = await members();
      await open();
      expect(await members()).toEqual(order);
      expect(await readPool()).toEqual(pool);
      expect(errors).toEqual([]);
    });
  });
});
