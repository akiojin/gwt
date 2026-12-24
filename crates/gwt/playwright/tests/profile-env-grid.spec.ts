import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { gotoLiveGwt, sendLiveGwtEvent, withLiveGwtBackendLock } from "./_helpers/live-gwt";
import { chooseInNavigation } from "./_helpers/navigation";

test.describe("Profile environment variable grid", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  let browserErrors: string[] = [];
  test.beforeEach(({ page }) => {
    const errors = browserErrors = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  });
  test.afterEach(() => expect(browserErrors).toEqual([]));

  test("renders OS rows, auto-switches overrides, and saves added variables", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page);

    await page.goto(APP_URL);

    const profile = page.locator(".surface-profile");
    await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible({
      timeout: 10_000,
    });
    await expect(profile.getByText("Save now")).toHaveCount(0);
    await expect(profile.getByText("Merged preview")).toHaveCount(0);

    const pathRow = profile.locator(".profile-env-row", { hasText: "PATH" });
    const gridMetrics = await profile.locator(".profile-env-grid").evaluate((node) => ({
      clientWidth: node.clientWidth,
      scrollWidth: node.scrollWidth,
    }));
    expect(gridMetrics.scrollWidth).toBeLessThanOrEqual(gridMetrics.clientWidth + 1);
    await expect(pathRow).toHaveCSS("grid-template-columns", /px/);
    const renderedColumns = await pathRow.evaluate((node) =>
      getComputedStyle(node).gridTemplateColumns.split(/\s+/).filter(Boolean).length,
    );
    expect(renderedColumns).toBe(5);
    await expect(pathRow.locator("select")).toHaveValue("use_os");
    await expect(pathRow.locator("select option")).toHaveText([
      "Use OS",
      "Override",
      "Disabled",
    ]);
    await expect(pathRow.locator(".profile-env-result")).toHaveText("/usr/bin");

    await pathRow.locator('input[aria-label^="Set value"]').fill("/custom/bin");
    await expect(pathRow.locator("select")).toHaveValue("override");
    await expect(pathRow.locator(".profile-env-result")).toHaveText("/custom/bin");
    await page.waitForFunction(() =>
      window.__profileFixtureSends.some(
        (message) =>
          message.kind === "save_profile" &&
          message.env_vars.some(
            (entry) => entry.key === "PATH" && entry.value === "/custom/bin",
          ),
      ),
    );

    const tokenRow = profile.locator(".profile-env-row", { hasText: "GITHUB_TOKEN" });
    await expect(tokenRow.locator(".profile-env-os-value")).toHaveText("fixture-token");
    await expect(tokenRow.locator("select")).toHaveValue("disabled");
    await expect(tokenRow.locator(".profile-env-result")).toHaveText("Disabled");

    await profile.getByRole("button", { name: "+ Add variable" }).click();
    const pendingRow = profile.locator(".profile-env-row").last();
    await expect(pendingRow.locator("select")).toHaveValue("override");
    await expect(pendingRow.locator("select option")).toHaveText(["Enabled", "Disabled"]);
    await profile
      .locator('input[aria-label^="Environment variable key"]')
      .last()
      .fill("CUSTOM_FLAG");
    await page.waitForFunction(() =>
      window.__profileFixtureSends.some(
        (message) =>
          message.kind === "save_profile" &&
          message.env_vars.some((entry) => entry.key === "CUSTOM_FLAG"),
      ),
    );
    const addedRow = profile.locator('.profile-env-row[data-env-key="CUSTOM_FLAG"]');
    await expect(addedRow).toHaveCount(1);

    const addedValueInput = addedRow.locator('input[aria-label^="Set value"]');
    await addedValueInput.fill("1");
    await expect(addedValueInput).toHaveValue("1");
    await addedValueInput.blur();
    await page.waitForFunction(() =>
      window.__profileFixtureSends.some(
        (message) =>
          message.kind === "save_profile" &&
          message.env_vars.some(
            (entry) => entry.key === "CUSTOM_FLAG" && entry.value === "1",
          ),
      ),
    );
    await waitForProfileIdle(profile);

    await addedRow.locator("select").selectOption("disabled");
    await expect(addedRow.locator("select")).toHaveValue("disabled");
    await expect(addedRow.locator(".profile-env-result")).toHaveText("Disabled");
    await page.waitForFunction(() =>
      window.__profileFixtureSends.some(
        (message) =>
          message.kind === "save_profile" &&
          message.disabled_env.includes("CUSTOM_FLAG"),
      ),
    );
  });

  test("keeps focus while autosaving a newly added custom variable", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page);

    await page.goto(APP_URL);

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

  test("keeps metadata fixed while only the environment grid scrolls", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page);

    await page.goto(APP_URL);

    const profile = page.locator(".surface-profile");
    await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible({
      timeout: 10_000,
    });

    const editor = profile.locator(".profile-editor-pane");
    const metadata = profile.locator(".profile-editor-pane > .profile-section").first();
    const envSection = profile.locator(".profile-env-section");
    const envGrid = profile.locator(".profile-env-grid");
    const metadataName = profile.locator(".profile-field input").first();
    const metadataBox = await metadata.boundingBox();
    const envSectionBox = await envSection.boundingBox();
    const nameBoxBefore = await metadataName.boundingBox();

    expect(metadataBox?.height).toBeGreaterThan(160);
    expect(envSectionBox?.y || 0).toBeGreaterThan(
      (metadataBox?.y || 0) + (metadataBox?.height || 0),
    );

    const editorMetrics = await editor.evaluate((node) => ({
      clientHeight: node.clientHeight,
      overflowY: getComputedStyle(node).overflowY,
      scrollHeight: node.scrollHeight,
      scrollTop: node.scrollTop,
    }));
    expect(editorMetrics.overflowY).toBe("hidden");
    expect(editorMetrics.scrollTop).toBe(0);
    expect(editorMetrics.scrollHeight).toBeLessThanOrEqual(
      editorMetrics.clientHeight + 1,
    );

    const gridMetrics = await envGrid.evaluate((node) => ({
      clientHeight: node.clientHeight,
      overflowY: getComputedStyle(node).overflowY,
      scrollHeight: node.scrollHeight,
    }));
    expect(gridMetrics.overflowY).toBe("auto");
    expect(gridMetrics.scrollHeight).toBeGreaterThan(gridMetrics.clientHeight);

    await envGrid.evaluate((node) => {
      node.scrollTop = node.scrollHeight;
    });
    const nameBoxAfter = await metadataName.boundingBox();
    expect(nameBoxAfter?.y).toBeCloseTo(nameBoxBefore?.y || 0, 1);
    await expect(editor).toHaveJSProperty("scrollTop", 0);
  });

  test("keeps a newer unfocused draft when an older save ACK arrives", async ({ page }) => {
    await installEmbeddedRoutes(page);
    await installProfileBackend(page, { holdSaves: true });
    await page.goto(APP_URL);
    const profile = page.locator(".surface-profile");
    await waitForProfileIdle(profile);
    const value = profile.locator('.profile-env-row[data-env-key="PATH"] input');
    await value.fill("/older/bin");
    await value.blur();
    await page.waitForFunction(() => window.__profileFixturePendingSaves.length === 1);
    await value.fill("/newer/bin");
    await value.blur();
    await page.waitForFunction(() => window.__profileFixturePendingSaves.length === 2);
    await expect(value).not.toBeFocused();

    await page.evaluate(() => window.__profileFixtureReplyNext());
    await expect(value).toHaveValue("/newer/bin");
    await expect(profile.locator('.profile-env-row[data-env-key="PATH"] .profile-env-result')).toHaveText("/newer/bin");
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
    const value = profile.locator('.profile-env-row').last().locator('input[aria-label^="Set value"]');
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
    const useAsDefault = profile.getByRole("button", { name: "Use as device default" });
    await expect(useAsDefault).toBeEnabled();
    await profile.locator('.profile-env-row[data-env-key="PATH"] input').click();
    await page.keyboard.insertText("/a");
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    const key = profile.locator('input[aria-label^="Environment variable key"]');
    await key.click();
    await expect(useAsDefault).toBeDisabled();
    // The autosave timer may have fired before the click left the field.
    const pending = await page.evaluate(() => (window as any).__profileFixturePendingSaves.length);
    expect(pending).toBeGreaterThan(0);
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
      const rows = profile.locator(".profile-env-row");
      const before = await rows.count();
      await typeWithSavesHeld(page, profile, texts);
      await profile.getByRole("button", { name: "+ Add variable" }).click();
      await expect(rows).toHaveCount(before + 1);
      // Leaving the value field may have sent one more save.
      const pending = await page.evaluate(() => (window as any).__profileFixturePendingSaves.length);
      expect(pending).toBeGreaterThanOrEqual(texts.length);
      for (let reply = 0; reply < pending; reply += 1) await replyToSave(page, errors[reply] ?? errors.at(-1));
      await expect(rows).toHaveCount(before + 1);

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

    await sets.filter({ hasText: "other" }).click();
    await expect(profile.locator(".profile-row.selected")).toContainText("other");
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
    await profile.locator(".profile-env-row").last().locator('input[aria-label^="Set value"]').click();
    await page.keyboard.insertText("1");
    await expectSavedSet(page, "renamed", [{ key: "ADDED", value: "1" }]);
    await expect(keys).toHaveValue("ADDED");
  });

  test("saves a key and value typed while a rename is being saved", async ({ page }) => {
    const { profile, keys } = await openWithRenameHeld(page);
    await profile.getByRole("button", { name: "+ Add variable" }).click();
    await keys.click();
    await page.keyboard.insertText("ADDED");
    const value = profile.locator(".profile-env-row").last().locator('input[aria-label^="Set value"]');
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
    await page.goto(APP_URL);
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
    await expect(profile.locator('.profile-env-row[data-env-key="PATH"] .profile-env-os-value')).toHaveText("/usr/bin");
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
        mask: [profile.locator(".profile-env-grid")],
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
        mask: [profile.locator(".profile-env-grid")],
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
      await chooseInNavigation(page, '.op-rail__item[data-cmd="open-profile"]');
      const profile = page.locator('.workspace-window[data-preset="profile"]').first();
      await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible();
      await expect(profile.getByText("Assigned to 1 project", { exact: true })).toBeVisible();
      const token = profile.locator('.profile-env-row[data-env-key="GITHUB_TOKEN"]');
      await expect(token.locator("select")).toHaveValue("disabled");
      await expect(token.locator(".profile-env-result")).toHaveText("Disabled");
      await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", {
        detail: { section: "issues" },
      })));
      const settings = page.locator('.workspace-window[data-preset="settings"]');
      const assigned = settings.getByRole("combobox", { name: "Environment variable set" });
      await expect(assigned).toHaveValue("default");
      await expect(settings.locator(".profile-env-grid")).toHaveCount(0);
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
          profile.locator(`.profile-env-row:not([data-env-key="${key}"])`).locator("input, .profile-env-result"),
          profile.locator(".profile-field input, .profile-field textarea"),
        ],
      });
      await info.attach("Profiles live", { path: screenshot, contentType: "image/png" });
    });
  });

  // SPEC #6476 T-005pf (AC-1): on a phone the Profile controls kept their
  // desktop sizes and the five-column environment grid needed ~440px.
  test.describe("Profile touch targets", () => {
    test.use({ hasTouch: true });
    test("Profile controls are 44px tap targets and the editor fits a phone", async ({ page }, info) => {
      await installEmbeddedRoutes(page);
      await installProfileBackend(page);
      await page.goto(APP_URL);
      const profile = page.locator(".surface-profile");
      await expect(profile.getByRole("heading", { name: "Environment variables", exact: true })).toBeVisible({ timeout: 10_000 });
      const controls = ".surface-profile .profile-root :is(button, input, select, textarea):visible";
      const measure = () => page.locator(controls).evaluateAll(nodes => nodes.map(node => {
        const box = node.getBoundingClientRect();
        return { name: node.getAttribute("aria-label") || node.textContent!.trim().slice(0, 40) || node.className,
          left: box.left, right: box.right, width: box.width, height: box.height, minHeight: getComputedStyle(node).minHeight };
      }));
      // The window heading renders before the profile snapshot reply. Take the
      // desktop baseline only after the editor rows exist, otherwise it holds
      // just the list-pane buttons and the 601px comparison sees new controls.
      const pathRow = profile.locator(".profile-env-row", { hasText: "PATH" });
      await expect(pathRow).toBeVisible();
      await expect(profile.getByRole("button", { name: "+ Add variable" })).toBeVisible();
      const desktop = (await measure()).map(control => control.minHeight);
      expect(desktop).not.toContain("44px");
      await page.setViewportSize({ width: 601, height: 900 });
      await expect.poll(async () => (await measure()).map(control => control.minHeight),
        { message: "601px keeps the desktop control sizes" }).toEqual(desktop);
      expect(await pathRow.evaluate(node => getComputedStyle(node).gridTemplateColumns.split(" ").length),
        "601px keeps the five-column environment grid").toBe(5);
      const assertOnce = async (width: number) => {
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
        for (const selector of [".profile-root", ".profile-env-grid"]) {
          expect(await profile.locator(selector).evaluate(node => node.scrollWidth - node.clientWidth),
            `${selector} must not scroll sideways at ${width}px`).toBeLessThanOrEqual(0);
        }
      };
      // A pending custom row carries a key input instead of key text.
      await profile.getByRole("button", { name: "+ Add variable" }).click();
      await expect(profile.locator('input[aria-label^="Environment variable key"]')).toHaveCount(1);
      for (const [width, height] of [[320, 568], [390, 844]]) {
        await page.setViewportSize({ width, height });
        await expect(() => assertOnce(width)).toPass({ timeout: 5_000 });
        expect((await profile.locator(".profile-list-pane").boundingBox())!.height,
          `the profile list leaves room for the editor at ${width}x${height}`).toBeLessThanOrEqual(height * 0.3 + 1);
        await page.screenshot({ path: info.outputPath(`profile-${width}.png`) });
        expect(await profile.locator(".profile-env-grid").evaluate(node => node.scrollHeight > node.clientHeight),
          `the variable grid keeps its own scroll at ${width}px`).toBe(true);
        const value = pathRow.locator('input[aria-label^="Set value"]');
        await value.scrollIntoViewIfNeeded();
        const mode = (await pathRow.locator("select").boundingBox())!;
        const input = (await value.boundingBox())!;
        expect(Math.abs(mode.y - input.y), `mode and value share a row at ${width}px`).toBeLessThan(2);
        await value.tap();
        await value.fill(`/phone/${width}`);
        await expect(pathRow.locator("select")).toHaveValue("override");
        await expect(pathRow.locator(".profile-env-result")).toHaveText(`/phone/${width}`);
        await page.screenshot({ path: info.outputPath(`profile-env-${width}.png`) });
      }
    });
  });
});

async function waitForProfileIdle(profile) {
  await expect(profile.locator(".profile-status")).toContainText(/^Device default:/);
}

async function openHeldProfile(page) {
  await installEmbeddedRoutes(page);
  await installProfileBackend(page, { holdSaves: true });
  await page.goto(APP_URL);
  const profile = page.locator(".surface-profile");
  await waitForProfileIdle(profile);
  return profile;
}

/** `/a` and `/ab` are both sent, unanswered, from one focused field. */
async function openWithOverlappingSaves(page) {
  const profile = await openHeldProfile(page);
  const value = profile.locator('.profile-env-row[data-env-key="PATH"] input');
  await value.click();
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
  await profile.locator(".profile-row", { hasText: "work" }).click();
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
  await profile.locator('.profile-env-row[data-env-key="PATH"] input').click();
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

/** A snapshot that answers no save still refreshes the grid, also in focus. */
async function expectSnapshotUpdatesScreen(page, profile) {
  await page.evaluate(() => (window as any).__profileFixtureChangeOsPath("/changed/bin"));
  await expect(profile.locator('.profile-env-row[data-env-key="PATH"] .profile-env-os-value')).toHaveText("/changed/bin");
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
    window.__profileFixtureChangeOsPath = (value) => {
      snapshot.os_env[1].value = value;
      liveSocket.emit({ kind: "profile_snapshot", id: profileWindow.id, snapshot });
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
