import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { gotoLiveGwt, sendLiveGwtEvent, withLiveGwtBackendLock } from "./_helpers/live-gwt";

// The sets are drawn by the same view here and in their tab of the gwt settings.
const PROFILE_URL = `${APP_URL}?window=profile-1`;

test.describe("Environment variable sets", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  let browserErrors: string[] = [];
  test.beforeEach(({ page }) => {
    const errors = browserErrors = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  });
  test.afterEach(() => expect(browserErrors).toEqual([]));

  test("hides every value, and saves what a set changes about this computer's variables", async ({ page }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page);
    await page.goto(PROFILE_URL);
    const profile = page.locator(".surface-profile");
    await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible({ timeout: 10_000 });
    const saved = () => page.evaluate(() => (window as any).__profileFixtureSends
      .filter((message) => message.kind === "save_profile").at(-1));
    const editor = profile.locator(".profile-editor-pane");
    await expect(profile.locator(".profile-computer summary")).toHaveText("From this computer · 37 variables");
    expect(await editor.innerHTML(), "a closed group holds no value").not.toContain("/usr/bin");

    const row = (key: string) => profile.locator(`.profile-env-row[data-env-key="${key}"]`);
    await profile.locator(".profile-computer summary").click();
    await expect(row("PATH").locator(".profile-env-os-value")).toHaveText("••••••••");
    await row("PATH").getByRole("button", { name: "Show the value of PATH" }).click();
    await expect(row("PATH").locator(".profile-env-os-value")).toHaveText("/usr/bin");
    await expect(row("FIXTURE_ENV_00").locator(".profile-env-os-value")).toHaveText("••••••••");

    // Choosing a variable saves nothing until something is typed.
    const path = await setComputerValue(profile, "PATH");
    await expect(path).toBeFocused();
    await path.blur();
    expect(await saved()).toBeUndefined();
    await path.fill("/custom/bin");
    await expect.poll(async () => (await saved())?.env_vars).toEqual([{ key: "PATH", value: "/custom/bin" }]);
    expect(await editor.innerHTML(), "a field keeps its value out of the markup").not.toContain("/custom/bin");

    // The fixture's set already leaves GITHUB_TOKEN out.
    await expect(row("GITHUB_TOKEN")).toHaveClass(/is-disabled/);
    await expect(row("GITHUB_TOKEN")).not.toContainText("fixture-token");
    await row("GITHUB_TOKEN").getByRole("button", { name: "Pass GITHUB_TOKEN again" }).click();
    await expect.poll(async () => (await saved())?.disabled_env).toEqual([]);
    await profile.getByLabel("Name of a variable not to pass").fill("HTTP_PROXY");
    await profile.getByRole("button", { name: "Add to the variables not passed" }).click();
    await expect.poll(async () => (await saved())?.disabled_env).toEqual(["HTTP_PROXY"]);

    await profile.getByRole("button", { name: "+ Add variable" }).click();
    await profile.locator('input[aria-label^="Environment variable key"]').last().fill("CUSTOM_FLAG");
    const flag = row("CUSTOM_FLAG").locator('input[aria-label^="Set value"]');
    await flag.fill("1");
    await flag.blur();
    await expect.poll(async () => (await saved())?.env_vars)
      .toEqual([{ key: "CUSTOM_FLAG", value: "1" }, { key: "PATH", value: "/custom/bin" }]);
    await waitForProfileIdle(profile);
    await profile.getByRole("button", { name: "Refresh environment variable sets" }).click();
    await waitForProfileIdle(profile);
    await row("PATH").getByRole("button", { name: "Use this computer's value for PATH again" }).click();
    await expect.poll(async () => (await saved())?.env_vars).toEqual([{ key: "CUSTOM_FLAG", value: "1" }]);
  });

  test("a project whose window of an older version was in view opens on the tab of the gwt settings", async ({ page }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page);
    await page.goto(APP_URL);
    await expect.poll(() => page.evaluate(() => (window as any).__profileFixtureSends
      .filter((message: any) => message.kind === "create_window").map((message: any) => message.preset))).toEqual(["settings"]);
    await expect(page.locator('.project-screens [data-surface="profile"]')).toHaveCount(0);
  });

  test("keeps focus while autosaving a newly added custom variable", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page);

    await page.goto(PROFILE_URL);

    const profile = page.locator(".surface-profile");
    await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible({
      timeout: 10_000,
    });

    await profile.getByRole("button", { name: "+ Add variable" }).click();
    const keyInput = profile
      .locator('input[aria-label^="Environment variable key"]')
      .last();
    await keyInput.fill("CUSTOM_FOCUS");
    await page.waitForFunction(() =>
      window.__profileFixtureSends.some(
        (message) =>
          message.kind === "save_profile" &&
          message.env_vars.some((entry) => entry.key === "CUSTOM_FOCUS"),
      ),
    );

    await expect(keyInput).toBeFocused();
    await page.keyboard.type("_NEXT");
    await expect(keyInput).toHaveValue("CUSTOM_FOCUS_NEXT");
  });

  test("the whole screen scrolls as one and never sideways", async ({ page }) => {
    // Lower than the content, whatever the number of variables.
    await page.setViewportSize({ width: 1440, height: 480 });
    await installEmbeddedRoutes(page);
    await installProfileBackend(page);
    await page.goto(PROFILE_URL);
    const profile = page.locator(".surface-profile");
    await waitForProfileIdle(profile);
    await profile.locator(".profile-computer summary").click();
    await expect(profile.locator('.profile-env-row[data-env-key="PATH"]')).toBeVisible();
    const root = profile.locator(".profile-root");
    const metrics = await root.evaluate((node) => ({ overflowY: getComputedStyle(node).overflowY,
      taller: node.scrollHeight > node.clientHeight, sideways: node.scrollWidth - node.clientWidth }));
    expect(metrics).toEqual({ overflowY: "auto", taller: true, sideways: 0 });
    const last = profile.getByText("Changes apply to the next session that starts.", { exact: true });
    await last.scrollIntoViewIfNeeded();
    await expect(last).toBeInViewport();
  });

  test("keeps a newer unfocused draft when an older save ACK arrives", async ({ page }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page, { holdSaves: true });
    await page.goto(PROFILE_URL);
    const profile = page.locator(".surface-profile");
    await waitForProfileIdle(profile);
    const value = await setComputerValue(profile, "PATH");
    await value.fill("/older/bin");
    await value.blur();
    await page.waitForFunction(() => window.__profileFixturePendingSaves.length === 1);
    await value.fill("/newer/bin");
    await value.blur();
    await page.waitForFunction(() => window.__profileFixturePendingSaves.length === 2);
    await expect(value).not.toBeFocused();

    await page.evaluate(() => window.__profileFixtureReplyNext());
    await expect(value).toHaveValue("/newer/bin");
    await page.evaluate(() => window.__profileFixtureReplyNext());
    await waitForProfileIdle(profile);
    await profile.getByRole("button", { name: "Refresh environment variable sets" }).click();
    await waitForProfileIdle(profile);
    await expect(value).toHaveValue("/newer/bin");
  });

  // Issue #8991: each reply reaches the view on its own, after the next save left.
  // Text is inserted at once, so no autosave leaves halfway through it.
  test("keeps the focused field while overlapping saves are answered", async ({ page }) => {
    const { profile, value } = await openWithOverlappingSaves(page);
    await replyToSave(page);
    await replyToSave(page);
    await page.keyboard.insertText("XYZ");
    await expect(value).toBeFocused();
    await expect(value).toHaveValue("/abXYZ");
    await waitForPendingSaves(page, 1);
    await replyToSave(page);
    await expectSnapshotUpdatesScreen(page, profile);
    await expect(value).toHaveValue("/abXYZ");
  });

  test("keeps a value typed after its new key while overlapping saves are answered", async ({ page }) => {
    const profile = await openHeldProfile(page);
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    const key = profile.locator('input[aria-label^="Environment variable key"]').last();
    await key.click();
    await page.keyboard.insertText("CUSTOM_");
    await waitForPendingSaves(page, 1);
    await page.keyboard.insertText("FLAG");
    await waitForPendingSaves(page, 2);
    const value = profile.locator(".profile-env-row.is-override").last().locator('input[aria-label^="Set value"]');
    // Leaving the key field sends its save at once.
    await value.click();
    await waitForPendingSaves(page, 3);
    for (let reply = 0; reply < 3; reply += 1) await replyToSave(page);
    await page.keyboard.insertText("1");
    await expect(value).toBeFocused();
    await expect(value).toHaveValue("1");
    await waitForPendingSaves(page, 1);
    expect(await page.evaluate(() => (window as any).__profileFixtureSends.at(-1).env_vars))
      .toEqual([{ key: "CUSTOM_FLAG", value: "1" }]);
  });

  test("keeps a row added while the previous value is being saved", async ({ page }) => {
    const profile = await openHeldProfile(page);
    await page.evaluate(() => (window as any).__profileFixtureDeactivate());
    const useAsDefault = profile.getByRole("button", { name: "Use default for this computer's own work" });
    await expect(useAsDefault).toBeEnabled();
    await setComputerValue(profile, "PATH");
    await page.keyboard.insertText("/a");
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    const key = profile.locator('input[aria-label^="Environment variable key"]');
    await key.click();
    // The autosave timer may have fired before the click left the field.
    const pending = await page.evaluate(() => (window as any).__profileFixturePendingSaves.length);
    expect(pending).toBeGreaterThan(0);
    // A save on its way takes no click away from the other buttons.
    await expect(useAsDefault).toBeEnabled();
    for (let reply = 0; reply < pending; reply += 1) await replyToSave(page);
    await expect(useAsDefault).toBeEnabled();
    await expect(key).toBeFocused();
    await page.keyboard.insertText("ADDED");
    await expect(key).toHaveValue("ADDED");
    await waitForPendingSaves(page, 1);
    expect(await page.evaluate(() => (window as any).__profileFixtureSends.at(-1).env_vars))
      .toEqual([{ key: "ADDED", value: "" }, { key: "PATH", value: "/a" }]);
    await replyToSave(page);
    // Leaving a field saves it, and that must not swallow the click that left it.
    await page.keyboard.insertText("_NEXT");
    await useAsDefault.click();
    await expect.poll(() => page.evaluate(() => (window as any).__profileFixtureSends
      .filter((message) => message.kind === "set_active_profile").length)).toBe(1);
  });

  // Issue #8998: the replies arrive before the new row's key field is chosen.
  for (const { name, texts, errors } of [
    { name: "a save is answered", texts: ["/a"], errors: [""] },
    { name: "two saves are answered", texts: ["/a", "b"], errors: ["", ""] },
    { name: "a save fails", texts: ["/a"], errors: ["fixture save failed"] },
  ]) {
    test(`keeps an added row nobody has focused yet when ${name}`, async ({ page }) => {
      const profile = await openHeldProfile(page);
      const rows = profile.locator(".profile-env-row.is-override");
      await typeWithSavesHeld(page, profile, texts);
      await profile.getByRole("button", { name: "+ Add variable" }).click();
      await expect(rows).toHaveCount(2);
      // Leaving the value field may have sent one more save.
      const pending = await page.evaluate(() => (window as any).__profileFixturePendingSaves.length);
      expect(pending).toBeGreaterThanOrEqual(texts.length);
      for (let reply = 0; reply < pending; reply += 1) await replyToSave(page, errors[reply] ?? errors.at(-1));
      await expect(rows).toHaveCount(2);

      await profile.locator('input[aria-label^="Environment variable key"]').click();
      await page.keyboard.insertText("ADDED");
      const value = rows.last().locator('input[aria-label^="Set value"]');
      await value.click();
      await page.keyboard.insertText("1");
      await expect.poll(() => page.evaluate(() => (window as any).__profileFixtureSends
        .filter((message) => message.kind === "save_profile").at(-1).env_vars))
        .toEqual([{ key: "ADDED", value: "1" }, { key: "PATH", value: texts.join("") }]);
    });
  }

  test("neither saves an added empty row nor carries it to another set", async ({ page }) => {
    const profile = await openHeldProfile(page);
    await page.evaluate(() => (window as any).__profileFixtureAddSet("other"));
    const sets = profile.locator(".profile-row");
    await expect(sets).toHaveCount(2);
    const emptyKeys = profile.locator('input[aria-label^="Environment variable key"]');
    await typeWithSavesHeld(page, profile, ["/a"]);
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    await expect(emptyKeys).toHaveCount(1);

    await sets.filter({ hasText: "other" }).locator(".profile-row-select").click();
    // The other set opens once what was typed in this one is saved.
    await expect(profile.locator(".profile-row.selected")).toContainText("default");
    while (await page.evaluate(() => (window as any).__profileFixturePendingSaves.length)) await replyToSave(page);
    await expect(profile.locator(".profile-row.selected")).toContainText("other");
    await expect(emptyKeys).toHaveCount(0);

    const saves = await page.evaluate(() => (window as any).__profileFixtureSends
      .filter((message) => message.kind === "save_profile"));
    expect(saves.length).toBeGreaterThan(0);
    for (const save of saves) {
      expect(save.env_vars).toEqual([{ key: "PATH", value: "/a" }]);
      expect(save.disabled_env).toEqual(["GITHUB_TOKEN"]);
    }
  });

  // Issue #9005: the reply to a rename selects the same set under another name.
  test("keeps a row added while a rename is being saved", async ({ page }) => {
    const { profile, keys } = await openWithRenameHeld(page);
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    await keys.click();
    await replyToSave(page);
    await expect(profile.locator(".profile-row.selected .profile-row-title")).toHaveText("renamed");
    await expect(keys).toBeFocused();
    await page.keyboard.insertText("ADDED");
    await profile.locator(".profile-env-row.is-override").last().locator('input[aria-label^="Set value"]').click();
    await page.keyboard.insertText("1");
    await expectSavedSet(page, "renamed", [{ key: "ADDED", value: "1" }]);
    await expect(keys).toHaveValue("ADDED");
  });

  test("saves a key and value typed while a rename is being saved", async ({ page }) => {
    const { profile, keys } = await openWithRenameHeld(page);
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    await keys.click();
    await page.keyboard.insertText("ADDED");
    const value = profile.locator(".profile-env-row.is-override").last().locator('input[aria-label^="Set value"]');
    await value.click();
    await page.keyboard.insertText("1");
    await expectSavedSet(page, "renamed", [{ key: "ADDED", value: "1" }]);
    await expect(value).toBeFocused();
    await expect(value).toHaveValue("1");
    await expect(profile.locator(".profile-status.error")).toHaveCount(0);
  });

  test("keeps the name being typed when replies to its earlier saves arrive", async ({ page }) => {
    const { profile, name } = await openWithRenameHeld(page);
    await name.click();
    await page.keyboard.press("End");
    await page.keyboard.insertText("-again");
    await waitForPendingSaves(page, 2);
    await expectSavedSet(page, "renamed-again", []);
    await expect(name).toBeFocused();
    await expect(name).toHaveValue("renamed-again");
    await expect(profile.locator(".profile-row.selected .profile-row-title")).toHaveText("renamed-again");
    await expect(profile.locator(".profile-status.error")).toHaveCount(0);
  });

  test("keeps the added row and the new name when a rename fails", async ({ page }) => {
    const { profile, name, keys } = await openWithRenameHeld(page);
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    await replyToSave(page, "fixture rename failed");
    await expect(profile.locator(".profile-status.error")).toHaveText("fixture rename failed");
    await expect(keys).toHaveCount(1);
    await expect(name).toHaveValue("renamed");
  });

  test("does not carry the draft of a renamed set to another set", async ({ page }) => {
    const { profile, name, keys } = await openWithRenameHeld(page);
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    // The replies to the rename and to the click arrive as one update.
    await page.evaluate(() => (window as any).__profileFixtureReplyRenameWithSwitch("default"));
    await nextFrames(page);
    await expect(profile.locator(".profile-row.selected .profile-row-title")).toHaveText("default");
    await expect(name).toHaveValue("default");
    await expect(keys).toHaveCount(0);
  });

  for (const failed of [0, 1]) {
    test(`keeps typing and saving when overlapping save ${failed + 1} fails`, async ({ page }) => {
      const { profile, value } = await openWithOverlappingSaves(page);
      await replyToSave(page, failed === 0 ? "fixture save failed" : "");
      await replyToSave(page, failed === 1 ? "fixture save failed" : "");
      await expect(profile.locator(".profile-status.error")).toHaveCount(failed);
      await page.keyboard.insertText("XYZ");
      await expect(value).toBeFocused();
      await expect(value).toHaveValue("/abXYZ");
      await waitForPendingSaves(page, 1);
      await replyToSave(page);
      await waitForProfileIdle(profile);
      await expectSnapshotUpdatesScreen(page, profile);
      await expect(value).toHaveValue("/abXYZ");
    });
  }

  test("keeps typing and saving after a reconnect lost overlapping save replies", async ({ page }) => {
    const { profile, value } = await openWithOverlappingSaves(page);
    const loads = () => page.evaluate(() =>
      (window as any).__profileFixtureSends.filter((message) => message.kind === "load_profile").length);
    const before = await loads();
    await page.evaluate(() => (window as any).__profileFixtureDropConnection());
    await expect.poll(loads, { timeout: 15_000 }).toBeGreaterThan(before);
    await nextFrames(page);
    await value.focus();
    await page.keyboard.press("End");
    await page.keyboard.insertText("XYZ");
    await expect(value).toHaveValue("/abXYZ");
    await waitForPendingSaves(page, 1);
    await replyToSave(page);
    await waitForProfileIdle(profile);
    await expect(value).toBeFocused();
    await expectSnapshotUpdatesScreen(page, profile);
    await expect(value).toHaveValue("/abXYZ");
  });

  test("retains the draft and existing snapshot on a save error, then recovers", async ({ page }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page, { holdSaves: true });
    await page.goto(PROFILE_URL);
    const profile = page.locator(".surface-profile");
    await waitForProfileIdle(profile);
    const name = profile.locator(".profile-field input").first();
    await name.fill("unsaved-name");
    await name.blur();
    await page.waitForFunction(() => window.__profileFixturePendingSaves.length === 1);
    await expect(profile.locator(".profile-status")).toHaveText("Saving environment variable set…");
    await page.evaluate(() => window.__profileFixtureReplyNext("fixture save failed"));
    await expect(profile.locator(".profile-status.error")).toHaveText("fixture save failed");
    await expect(name).toHaveValue("unsaved-name");
    await expect(profile.locator(".profile-row.selected .profile-row-title")).toHaveText("default");
    await expect(profile.locator(".profile-computer summary")).toHaveText("From this computer · 37 variables");
    await name.fill("default");
    await name.blur();
    await profile.getByRole("button", { name: "Refresh environment variable sets" }).click();
    await waitForProfileIdle(profile);
    await expect(name).toHaveValue("default");
    await expect(profile.locator(".profile-status.error")).toHaveCount(0);
  });

  test("ordinary reconnect recovers Profile reads and preserves the unsaved draft", async ({ page }, info) => {
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    test.skip(!base || !process.env.GWT_PLAYWRIGHT_CHECK_HOME, "requires an isolated checkout server");
    const theme = info.project.name.includes("light") ? "light" : "dark";
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
    await gotoLiveGwt(page, base!, { enableTestBridge: true });
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await sendLiveGwtEvent(page, { kind: "create_window", preset: "profile",
      bounds: { x: 30, y: 30, width: 1200, height: 800 } });
    const profile = page.locator('.workspace-window[data-preset="profile"]').last();
    await waitForProfileIdle(profile);
    const id = (await profile.getAttribute("data-id"))!;
    await page.evaluate(id => {
      const root = document.querySelector(`.workspace-window[data-id="${id}"]`)!;
      const old = (window as any).__gwtPlaywrightSockets.findLast((socket: WebSocket) =>
        socket.readyState === WebSocket.OPEN && new URL(socket.url).searchParams.has("repo_hash"));
      if (!old) throw new Error("missing owning project socket");
      const send = WebSocket.prototype.send;
      const state = { old, root, input: null as HTMLTextAreaElement | null, held: [] as string[], recovered: [] as string[],
        sequence: (window as any).__gwtPlaywrightMessageSequence,
        restore() { WebSocket.prototype.send = send; } };
      WebSocket.prototype.send = function (data) {
        const request = typeof data === "string" ? JSON.parse(data) : null;
        if (request?.id === id && ["load_profile", "save_profile"].includes(request.kind)) {
          if (this === old) { state.held.push(request.kind); return; }
          state.recovered.push(request.kind);
        }
        return send.call(this, data);
      };
      (window as any).__profileReconnect = state;
      (root.querySelector('[data-action="refresh-profile"]') as HTMLButtonElement).click();
      const input = state.input = root.querySelector(".profile-textarea") as HTMLTextAreaElement;
      if (!input?.isConnected) throw new Error("missing mounted Profile editor after refresh");
      input.focus();
      input.value = "Unsent reconnect draft";
      input.dispatchEvent(new Event("input"));
      input.setSelectionRange(2, 7);
    }, id);
    try {
      await expect.poll(() => page.evaluate(() => (window as any).__profileReconnect.held))
        .toEqual(["load_profile", "save_profile"]);
      await expect(profile.locator(".profile-status")).toContainText("Saving environment variable set");
      await page.evaluate(() => (window as any).__profileReconnect.old.close());
      await expect.poll(() => page.evaluate(() => (window as any).__profileReconnect.recovered))
        .toEqual(["load_profile"]);
      await waitForLiveProfileReply(page, id, await page.evaluate(() => (window as any).__profileReconnect.sequence));
      await waitForProfileIdle(profile);
      expect(await page.evaluate(id => {
        const state = (window as any).__profileReconnect;
        const input = state.root.querySelector(".profile-textarea") as HTMLTextAreaElement;
        return { sameRoot: state.root === document.querySelector(`.workspace-window[data-id="${id}"]`),
          sameInput: state.input === input,
          draft: input.value, selection: [input.selectionStart, input.selectionEnd],
          recovered: state.recovered };
      }, id)).toEqual({ sameRoot: true, sameInput: true, draft: "Unsent reconnect draft",
        selection: [2, 7], recovered: ["load_profile"] });
      await info.attach(`profile-reconnect-${theme}`, { body: await profile.screenshot({
        mask: [profile.locator(".profile-env-list input, .profile-env-os-value")],
      }), contentType: "image/png" });
    } finally {
      await page.evaluate(() => (window as any).__profileReconnect?.restore());
    }
  });

  test("ordinary reconnect preserves edits after a lost rename reply", async ({ page }, info) => {
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    test.skip(!base || !process.env.GWT_PLAYWRIGHT_CHECK_HOME, "requires an isolated checkout server");
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const beforeName = `rename-before-${theme}`;
    const afterName = `rename-after-${theme}`;
    const finalName = `rename-final-${theme}`;
    await page.addInitScript(theme => {
      localStorage.setItem("gwt:ui:theme", theme);
      const add = WebSocket.prototype.addEventListener;
      WebSocket.prototype.addEventListener = function (kind, listener: any, options) {
        if (kind !== "message") return add.call(this, kind, listener, options);
        return add.call(this, kind, (event: MessageEvent) => {
          const state = (window as any).__profileRename;
          const payload = JSON.parse(String(event.data));
          if (state && this === state.old && payload.kind === "profile_snapshot"
              && payload.id === state.id && payload.snapshot.selected_profile === state.dropName) {
            state.lost = true; return;
          }
          if (state && this !== state.old && payload.kind === "workspace_state") state.reconnected = true;
          if (typeof listener === "function") listener.call(this, event);
          else listener?.handleEvent(event);
        }, options);
      };
    }, theme);
    await gotoLiveGwt(page, base!, { enableTestBridge: true });
    await sendLiveGwtEvent(page, { kind: "create_window", preset: "profile",
      bounds: { x: 30, y: 30, width: 1200, height: 800 } });
    const profile = page.locator('.workspace-window[data-preset="profile"]').last();
    await waitForProfileIdle(profile);
    const id = (await profile.getAttribute("data-id"))!;
    await sendLiveGwtEvent(page, { kind: "create_profile", id, name: beforeName });
    const name = profile.locator(".profile-field input").first();
    await expect(name).toHaveValue(beforeName);
    await page.evaluate(({ id, afterName }) => {
      const old = (window as any).__gwtPlaywrightSockets.findLast((socket: WebSocket) =>
        socket.readyState === WebSocket.OPEN && new URL(socket.url).searchParams.has("repo_hash"));
      if (!old) throw new Error("missing owning project socket");
      const send = WebSocket.prototype.send;
      const state = { old, id, dropName: afterName, lost: false, reconnected: false, recovered: [] as string[],
        restore() { WebSocket.prototype.send = send; } };
      WebSocket.prototype.send = function (data) {
        const request = typeof data === "string" ? JSON.parse(data) : null;
        if (this !== state.old && request?.id === id && ["load_profile", "save_profile"].includes(request.kind))
          state.recovered.push(request.kind);
        return send.call(this, data);
      };
      (window as any).__profileRename = state;
    }, { id, afterName });
    try {
      await name.fill(afterName);
      await name.blur();
      await expect.poll(() => page.evaluate(() => (window as any).__profileRename.lost)).toBe(true);
      await expect(profile.locator(".profile-row.selected .profile-row-title")).toHaveText(beforeName);
      await page.evaluate(() => (window as any).__profileRename.old.close());
      await expect.poll(() => page.evaluate(() => (window as any).__profileRename.reconnected)).toBe(true);
      await expect(profile.locator(".profile-status")).toHaveText("Saving environment variable set…");
      expect(await page.evaluate(() => (window as any).__profileRename.recovered)).toEqual([]);
      await profile.getByRole("button", { name: "Refresh environment variable sets" }).click();
      await waitForProfileIdle(profile);
      await expect(name).toHaveValue(afterName);
      expect(await page.evaluate(() => (window as any).__profileRename.recovered)).toEqual(["load_profile"]);
      await page.evaluate(finalName => {
        const state = (window as any).__profileRename;
        state.old = (window as any).__gwtPlaywrightSockets.findLast((socket: WebSocket) =>
          socket.readyState === WebSocket.OPEN && new URL(socket.url).searchParams.has("repo_hash"));
        state.dropName = finalName; state.lost = false; state.reconnected = false; state.recovered = [];
      }, finalName);
      await name.fill(finalName);
      await name.blur();
      await expect.poll(() => page.evaluate(() => (window as any).__profileRename.lost)).toBe(true);
      await name.fill(afterName);
      await profile.locator(".profile-textarea").fill("Newer rename draft");
      await profile.locator(".profile-textarea").blur();
      await expect(profile.locator(".profile-status.error")).toContainText(/not found/i);
      const before = await profile.locator(".profile-status.error").textContent();
      await page.evaluate(id => {
        const state = (window as any).__profileRename;
        state.root = document.querySelector(`.workspace-window[data-id="${id}"]`);
        state.input = state.root.querySelector(".profile-textarea");
        if (!state.input.isConnected) throw new Error("missing mounted error draft");
        state.old.close();
      }, id);
      await expect.poll(() => page.evaluate(() => (window as any).__profileRename.reconnected)).toBe(true);
      await expect(profile.locator(".profile-status.error")).toHaveText(before!);
      await expect(profile.locator(".profile-textarea")).toHaveValue("Newer rename draft");
      await expect(name).toHaveValue(afterName);
      expect(await page.evaluate(() => {
        const state = (window as any).__profileRename;
        return { sameInput: state.input === state.root.querySelector(".profile-textarea"), recovered: state.recovered };
      })).toEqual({ sameInput: true, recovered: [] });
      await info.attach(`profile-rename-reconnect-${theme}`, { body: await profile.screenshot({
        mask: [profile.locator(".profile-env-list input, .profile-env-os-value")],
      }), contentType: "image/png" });
    } finally {
      await page.evaluate(() => (window as any).__profileRename?.restore());
    }
  });

  test("live migrated environment sets remain project-scoped and suppress inherited variables", async ({ page }, info) => {
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    test.skip(!base || process.env.GWT_PLAYWRIGHT_LEGACY_ENVIRONMENT_FIXTURE !== "1",
      "requires an isolated backend seeded with a legacy environment set");
    await withLiveGwtBackendLock(base!, info, async () => {
      const theme = info.project.name.includes("light") ? "light" : "dark";
      await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
      await gotoLiveGwt(page, base!);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await page.evaluate(() => document.dispatchEvent(new CustomEvent("op:command", { detail: { id: "open-profile" } })));
      const profile = page.locator('.workspace-window[data-preset="settings"] .profile-root');
      await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible();
      await expect(profile.locator(".profile-row-meta").first()).toContainText(/Assigned to (?!no )\S/);
      const token = profile.locator('.profile-env-row[data-env-key="GITHUB_TOKEN"]');
      await expect(token).toHaveClass(/is-disabled/);
      await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", {
        detail: { section: "issues" },
      })));
      const settings = page.locator('.workspace-window[data-preset="settings"]');
      const assigned = settings.getByRole("combobox", { name: "Environment variable set" });
      await expect(assigned).toHaveValue("default");
      await assigned.selectOption("");
      await expect(assigned).toBeEnabled();
      await expect(assigned).toHaveValue("");
      await assigned.selectOption("default");
      await expect(assigned).toBeEnabled();
      await expect(assigned).toHaveValue("default");
    });
  });

  test("live Profile saves a marker across reload and recovers from a rename error", async ({ page }, info) => {
    const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
    test.skip(!base || !process.env.GWT_PLAYWRIGHT_CHECK_HOME, "requires an isolated live gwt backend");
    test.setTimeout(90_000);
    await withLiveGwtBackendLock(base!, info, async () => {
      const theme = info.project.name.includes("light") ? "light" : "dark";
      await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
      await gotoLiveGwt(page, base!, { enableTestBridge: true });
      await sendLiveGwtEvent(page, { kind: "create_window", preset: "profile",
        bounds: { x: 30, y: 30, width: 1200, height: 800 } });
      const pane = page.locator('.workspace-window[data-preset="profile"]').last();
      const profile = pane;
      await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      const id = await pane.getAttribute("data-id");
      expect(id).toBeTruthy();
      await waitForProfileIdle(profile);
      const cursor = () => page.evaluate(() => Number((window as any).__gwtPlaywrightMessageSequence) || 0);
      const refresh = async () => {
        const after = await cursor();
        await profile.getByRole("button", { name: "Refresh environment variable sets" }).click();
        await waitForLiveProfileReply(page, id!, after);
        await waitForProfileIdle(profile);
      };
      await refresh();

      const key = `GWT_PROFILE_LIVE_FIXTURE_${theme.toUpperCase()}`;
      const marker = `profile-grid-${theme}`;
      await expect(profile.locator(`.profile-env-row[data-env-key="${key}"]`)).toHaveCount(0);
      await profile.getByRole("button", { name: "+ Add variable" }).click();
      const keyInput = profile.locator('input[aria-label^="Environment variable key"]').last();
      const keyCursor = await cursor();
      await keyInput.fill(key);
      await keyInput.blur();
      await waitForLiveProfileReply(page, id!, keyCursor, key);
      const value = profile.locator(`.profile-env-row[data-env-key="${key}"] input[aria-label^="Set value"]`);
      const saveCursor = await cursor();
      await value.fill(marker);
      await value.blur();
      await waitForLiveProfileReply(page, id!, saveCursor, key, marker);
      await waitForProfileIdle(profile);
      await refresh();
      await expect(value).toHaveValue(marker);
      await page.reload();
      await waitForLiveProfileReply(page, id!, 0, key, marker);
      await expect(value).toHaveValue(marker);
      await waitForProfileIdle(profile);

      const name = profile.locator(".profile-field input").first();
      const errorCursor = await cursor();
      await name.fill("default-fixture-invalid");
      await name.blur();
      await waitForLiveProfileReply(page, id!, errorCursor, undefined, undefined, "profile_error");
      await expect(profile.locator(".profile-status.error")).toContainText("default profile cannot be renamed");
      await expect(name).toHaveValue("default-fixture-invalid");
      await expect(value).toHaveValue(marker);
      await name.fill("default");
      await name.blur();
      await refresh();
      await expect(name).toHaveValue("default");
      await expect(value).toHaveValue(marker);
      await expect(profile.locator(".profile-status.error")).toHaveCount(0);
      await profile.locator(`.profile-env-row[data-env-key="${key}"]`).scrollIntoViewIfNeeded();
      const screenshot = info.outputPath("profile-live.png");
      await pane.screenshot({
        path: screenshot,
        mask: [
          profile.locator(".profile-env-os-value"),
          profile.locator(`.profile-env-row:not([data-env-key="${key}"])`).locator("input"),
          profile.locator(".profile-field input, .profile-field textarea"),
        ],
      });
      await info.attach("Profiles live", { path: screenshot, contentType: "image/png" });
    });
  });

  // SPEC #6476 T-005pf (AC-1), profile-window AC-012.
  test.describe("Profile touch targets", () => {
    test.use({ hasTouch: true });
    test("Profile controls are 44px tap targets and the editor fits a phone", async ({ page }, info) => {
      await installEmbeddedRoutes(page);
      await installProfileBackend(page);
      await page.goto(PROFILE_URL);
      const profile = page.locator(".surface-profile");
      await waitForProfileIdle(profile);
      const measure = () => page.locator(".surface-profile .profile-root :is(button, input, textarea, summary):visible")
        .evaluateAll(nodes => nodes.map(node => {
          const box = node.getBoundingClientRect();
          return { name: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 40) || node.className,
            left: box.left, right: box.right, width: box.width, height: box.height, minHeight: getComputedStyle(node).minHeight };
        }));
      // Take the desktop baseline only after the snapshot's rows exist.
      await profile.locator(".profile-computer summary").click();
      await expect(profile.locator('.profile-env-row[data-env-key="PATH"]')).toBeVisible();
      const desktop = (await measure()).map(control => control.minHeight);
      expect(desktop).not.toContain("44px");
      await page.setViewportSize({ width: 601, height: 900 });
      await expect.poll(async () => (await measure()).map(control => control.minHeight),
        { message: "601px keeps the desktop control sizes" }).toEqual(desktop);
      // A new variable carries a key input instead of a name.
      await profile.getByRole("button", { name: "+ Add variable" }).click();
      await expect(profile.locator('input[aria-label^="Environment variable key"]')).toHaveCount(1);
      for (const [width, height] of [[320, 568], [390, 844]]) {
        await page.setViewportSize({ width, height });
        await expect(async () => {
          const viewport = await page.evaluate(() => document.documentElement.clientWidth);
          const measured = await measure();
          expect(measured.map(control => control.name)).toEqual(expect.arrayContaining(
            ["New environment variable set", "Refresh environment variable sets", "+ Add variable"]));
          for (const control of measured) {
            expect(control.height, `${control.name} height at ${width}px`).toBeGreaterThanOrEqual(44);
            expect(control.width, `${control.name} width at ${width}px`).toBeGreaterThanOrEqual(44);
            expect(control.left, `${control.name} is on screen at ${width}px`).toBeGreaterThanOrEqual(0);
            expect(control.right, `${control.name} is on screen at ${width}px`).toBeLessThanOrEqual(viewport);
          }
          expect(await profile.locator(".profile-root").evaluate(node => node.scrollWidth - node.clientWidth),
            `no sideways scroll at ${width}px`).toBeLessThanOrEqual(0);
        }).toPass({ timeout: 5_000 });
        await page.screenshot({ path: info.outputPath(`profile-${width}.png`) });
      }
    });
  });
});

/** Gives one of this computer's variables a value of the open set. */
async function setComputerValue(profile, key: string) {
  const computer = profile.locator(".profile-computer");
  if (await computer.getAttribute("open") === null) await computer.locator("summary").click();
  await computer.getByRole("button", { name: `Set a value for ${key}`, exact: true }).click();
  return profile.locator(`.profile-env-row[data-env-key="${key}"] input`);
}

async function waitForProfileIdle(profile) {
  await expect(profile.locator(".profile-status")).toContainText(/^For this computer's own work:/);
}

async function openHeldProfile(page) {
  await installEmbeddedRoutes(page);
  await installProfileBackend(page, { holdSaves: true });
  await page.goto(PROFILE_URL);
  const profile = page.locator(".surface-profile");
  await waitForProfileIdle(profile);
  return profile;
}

/** `/a` and `/ab` are both sent, unanswered, from one focused field. */
async function openWithOverlappingSaves(page) {
  const profile = await openHeldProfile(page);
  const value = await setComputerValue(profile, "PATH");
  await page.keyboard.insertText("/a");
  await waitForPendingSaves(page, 1);
  await page.keyboard.insertText("b");
  await waitForPendingSaves(page, 2);
  return { profile, value };
}

/** The set `work` is selected, and its rename to `renamed` is sent, unanswered. */
async function openWithRenameHeld(page) {
  const profile = await openHeldProfile(page);
  await page.evaluate(() => (window as any).__profileFixtureAddSet("work"));
  await profile.locator('.profile-row[data-profile="work"]').locator(".profile-row-select").click();
  const name = profile.locator(".profile-field input").first();
  await expect(name).toHaveValue("work");
  await name.fill("renamed");
  await name.blur();
  await page.waitForFunction(() => (window as any).__profileFixturePendingSaves.length > 0);
  const keys = profile.locator('input[aria-label^="Environment variable key"]');
  return { profile, name, keys };
}

/** Answers every save until the set is stored with this name and content. */
async function expectSavedSet(page, name: string, envVars: { key: string; value: string }[]) {
  await expect.poll(async () => {
    if (await page.evaluate(() => (window as any).__profileFixturePendingSaves.length)) await replyToSave(page);
    return page.evaluate(() => {
      const { pending, set } = (window as any).__profileFixtureSelectedSet();
      return { pending, name: set?.name, env_vars: set?.env_vars };
    });
  }).toEqual({ pending: 0, name, env_vars: envVars });
}

/** Each text leaves in its own unanswered save, all from the PATH field. */
async function typeWithSavesHeld(page, profile, texts: string[]) {
  await setComputerValue(profile, "PATH");
  for (const [index, text] of texts.entries()) {
    await page.keyboard.insertText(text);
    await waitForPendingSaves(page, index + 1);
  }
}

async function waitForPendingSaves(page, count: number) {
  await page.waitForFunction((count) => (window as any).__profileFixturePendingSaves.length === count, count);
}

/** Received events are merged until the next frame; two frames apply them. */
async function nextFrames(page) {
  await page.evaluate(() => new Promise((done) =>
    requestAnimationFrame(() => requestAnimationFrame(() => done(undefined)))));
}

async function replyToSave(page, error = "") {
  await page.evaluate((error) => (window as any).__profileFixtureReplyNext(error), error);
  await nextFrames(page);
}

/** A snapshot that answers no save still refreshes the screen, also in focus. */
async function expectSnapshotUpdatesScreen(page, profile) {
  const count = await page.evaluate(() => (window as any).__profileFixtureAddComputerVariable());
  // PATH has a value of this set, and GITHUB_TOKEN is not passed.
  await expect(profile.locator(".profile-computer summary")).toHaveText(`From this computer · ${count - 2} variables`);
}

async function waitForLiveProfileReply(page, id: string, after: number, key?: string, value?: string, kind = "profile_snapshot") {
  // Return only a boolean; real OS environment values must not become artifacts.
  await page.waitForFunction(({ id, after, key, value, kind }) =>
    (window as any).__gwtPlaywrightMessages.some((entry: any) =>
      entry.sequence > after && entry.payload.id === id && entry.payload.kind === kind &&
      (!key || entry.payload.snapshot?.profiles.some((profile: any) =>
        profile.env_vars.some((env: any) => env.key === key && (value === undefined || env.value === value))))
    ), { id, after, key, value, kind }, { timeout: 10_000 });
}

async function installProfileBackend(page, { holdSaves = false } = {}) {
  await page.addInitScript(({ holdSaves }) => {
    const recordedSends = [];
    window.__profileFixtureSends = recordedSends;

    const profileWindow = {
      id: "profile-1",
      title: "Environment variables",
      preset: "profile",
      geometry: { x: 96, y: 96, width: 720, height: 680 },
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
    };
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [
          {
            id: "tab-1",
            title: "Fixture Project",
            project_root: "/fixture",
            kind: "git",
            workspace: {
              viewport: { x: 0, y: 0, zoom: 1 },
              loaded: true,
              windows: [profileWindow],
            },
          },
        ],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };
    const snapshot = {
      active_profile: "default",
      selected_profile: "default",
      profiles: [
        {
          name: "default",
          description: "Default profile",
          env_vars: [],
          disabled_env: ["GITHUB_TOKEN"],
          is_default: true,
          is_active: true,
        },
      ],
      os_env: [
        { key: "GITHUB_TOKEN", value: "fixture-token" },
        { key: "PATH", value: "/usr/bin" },
        ...Array.from({ length: 36 }, (_, index) => ({
          key: `FIXTURE_ENV_${String(index).padStart(2, "0")}`,
          value: `/fixture/${index}`,
        })),
      ],
      merged_preview: [],
    };
    const pendingSaves = [];
    window.__profileFixturePendingSaves = pendingSaves;
    window.__profileFixtureReplyNext = (error = "") => {
      const pending = pendingSaves.shift();
      if (!pending) throw new Error("No pending Profile save");
      pending.socket.replyToSave(pending.message, error);
    };

    window.__profileFixtureSelectedSet = () => ({
      pending: pendingSaves.length,
      set: snapshot.profiles.find((profile) => profile.name === snapshot.selected_profile),
    });

    let liveSocket = null;
    window.__profileFixtureDropConnection = () => {
      pendingSaves.length = 0;
      liveSocket.close();
    };
    window.__profileFixtureAddSet = (name) => {
      snapshot.profiles.push({ ...snapshot.profiles[0], name, env_vars: [], disabled_env: [], is_default: false, is_active: false });
      liveSocket.emit({ kind: "profile_snapshot", id: profileWindow.id, snapshot });
    };
    window.__profileFixtureReplyRenameWithSwitch = (selected) => {
      const { message } = pendingSaves.shift();
      snapshot.profiles.find((profile) => profile.name === message.current_name).name = message.name;
      snapshot.selected_profile = selected;
      liveSocket.emit({ kind: "profile_snapshot", id: profileWindow.id, snapshot });
    };
    window.__profileFixtureDeactivate = () => {
      snapshot.profiles[0].is_active = false;
      liveSocket.emit({ kind: "profile_snapshot", id: profileWindow.id, snapshot });
    };
    window.__profileFixtureAddComputerVariable = () => {
      snapshot.os_env.push({ key: `LATER_${snapshot.os_env.length}`, value: "later" });
      liveSocket.emit({ kind: "profile_snapshot", id: profileWindow.id, snapshot });
      return snapshot.os_env.length;
    };

    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      constructor(url) {
        super();
        this.url = url;
        this.readyState = FixtureWebSocket.CONNECTING;
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }

      send(raw) {
        const message = JSON.parse(raw);
        recordedSends.push(message);
        if (message.kind === "frontend_ready") {
          liveSocket = this;
          this.emit(workspaceState);
          return;
        }
        if (message.kind === "load_profile") {
          this.emit({ kind: "profile_snapshot", id: message.id, snapshot });
          return;
        }
        if (message.kind === "select_profile") {
          snapshot.selected_profile = message.profile_name;
          this.emit({ kind: "profile_snapshot", id: message.id, snapshot });
          return;
        }
        if (message.kind === "save_profile") {
          if (holdSaves) pendingSaves.push({ socket: this, message });
          else this.replyToSave(message);
        }
      }

      replyToSave(message, error = "") {
        let payload;
        const saved = snapshot.profiles.find((profile) => profile.name === message.current_name);
        if (!error && !saved) error = `Profile not found: ${message.current_name}`;
        if (error) {
          payload = { kind: "profile_error", id: message.id, message: error };
        } else {
          if (message.name !== saved.name) snapshot.selected_profile = message.name;
          saved.name = message.name;
          saved.env_vars = message.env_vars;
          saved.disabled_env = message.disabled_env;
          payload = { kind: "profile_snapshot", id: message.id, snapshot };
        }
        if (holdSaves) this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) }));
        else this.emit(payload);
      }

      close() {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload) {
        setTimeout(() => {
          this.dispatchEvent(
            new MessageEvent("message", { data: JSON.stringify(payload) }),
          );
        }, 0);
      }
    }

    Object.defineProperty(window, "WebSocket", {
      configurable: true,
      value: FixtureWebSocket,
    });
  }, { holdSaves });
}
