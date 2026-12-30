import { expect, test, type Page } from "@playwright/test";
import { readFile, rename, writeFile } from "node:fs/promises";
import { delimiter, join } from "node:path";
import { startExactRelaunchFixture, writeFixtureNodeCommand } from "./_helpers/exact-relaunch";
import { gotoLiveGwt, sendLiveGwtEvent } from "./_helpers/live-gwt";

test.skip(process.env.GWT_PLAYWRIGHT_ACCOUNTS_POOL !== "1", "requires the checkout gwt and gwtd binaries");
test.skip(process.platform === "win32", "isolates the provider executable with a POSIX wrapper");
test.use({ viewport: { width: 1440, height: 900 } });
test.setTimeout(120_000);

const authFixture = (identity: string) => JSON.stringify({
  auth_mode: "chatgpt",
  tokens: { access_token: `fixture-access-${identity}`, refresh_token: `fixture-refresh-${identity}`, account_id: identity },
});

async function loginOutput(page: Page) {
  return page.evaluate(() => {
    const messages = (window as typeof window & {
      __gwtPlaywrightMessages?: { payload: { kind: string; login_id?: string; data_base64?: string } }[];
    }).__gwtPlaywrightMessages || [];
    const login = messages.findLast(({ payload }) => payload.kind === "pool_account_login_started")?.payload.login_id;
    return messages.filter(({ payload }) => payload.kind === "pool_account_login_output" && payload.login_id === login)
      .map(({ payload }) => atob(payload.data_base64 || "")).join("");
  });
}

test("adds and signs in an account while the running account stays in its original pane", async ({ page }, info) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const fixture = await startExactRelaunchFixture(info, {
    freshNativeIds: true,
    async prepare({ home, bin, env }) {
      // Select the default account from the pool rather than an explicit override.
      delete env.CODEX_HOME;
      env.PATH = [bin, "/usr/bin", "/bin"].join(delimiter);
      const recorder = join(bin, "codex-recorder");
      await rename(join(bin, "codex"), recorder);
      await writeFixtureNodeCommand(bin, "codex-fixture-login", `#!${process.execPath}
const fs = require("node:fs");
const path = require("node:path");
const readline = require("node:readline");
const home = process.env.CODEX_HOME;
if (!home || home === path.join(process.env.HOME, ".codex")) process.exit(2);
console.log("GWT_FIXTURE_LOGIN_READY");
readline.createInterface({input: process.stdin}).once("line", line => {
  if (line === "fixture-confirm") fs.writeFileSync(path.join(home, "auth.json"), ${JSON.stringify(authFixture("added"))});
  if (line === "fixture-same") fs.writeFileSync(path.join(home, "auth.json"), ${JSON.stringify(authFixture("default"))});
  process.exit(0);
});
`);
      await writeFixtureNodeCommand(bin, "codex", `#!/bin/sh
# Deleting an account signs it out: that is no session of the provider.
if [ "$1" = logout ]; then exit 0; fi
if [ "$1" = login ]; then
  if [ "$2" = status ]; then exit 1; fi
  exec "$(dirname "$0")/codex-fixture-login"
fi
exec "$(dirname "$0")/codex-recorder" "$@"
`);
      await writeFixtureNodeCommand(bin, "gh", `#!/bin/sh
if [ "$1" = copilot ] && [ "$2" = --version ]; then
  echo 'GitHub Copilot CLI 1.0.113'
  exit 0
fi
exit 1
`);
      await writeFile(join(home, ".codex", "auth.json"), authFixture("default"));
    },
  });
  try {
    await page.addInitScript(({ theme, origin }) => {
      if (location.origin === origin) localStorage.setItem("gwt:ui:theme", theme);
    }, { theme, origin: new URL(fixture.url).origin });
    await gotoLiveGwt(page, fixture.url, { enableTestBridge: true });
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect.poll(() => page.evaluate(() => {
      const messages = (window as typeof window & {
        __gwtPlaywrightMessages?: { payload: { kind: string; status?: { view_state: string } } }[];
      }).__gwtPlaywrightMessages || [];
      return messages.findLast(({ payload }) => payload.kind === "project_execution_status")?.payload.status?.view_state;
    }), { message: "the host accepted the actual Project view", timeout: 30_000 }).toBe("open");
    await sendLiveGwtEvent(page, { kind: "create_window", preset: "codex" });
    await expect.poll(async () => {
      const errors = await page.evaluate(() => {
        const messages = (window as typeof window & {
          __gwtPlaywrightMessages?: { payload: { kind: string; status?: string; detail?: string; message?: string } }[];
        }).__gwtPlaywrightMessages || [];
        return messages.filter(({ payload }) => payload.kind === "window_command_error"
          || (payload.kind === "terminal_status" && payload.status === "error"))
          .map(({ payload }) => payload.detail || payload.message || payload.kind);
      });
      if (errors.length) throw new Error(`Fixture launch failed. ${errors.join(" ")}`);
      return fixture.launches();
    }, { timeout: 45_000 }).toHaveLength(1);
    const running = (await fixture.launches())[0];

    await page.locator('[data-destination="environments"]').click();
    const surface = page.locator(".exec-env");
    const rows = surface.locator('[data-account^="codex"]');
    const defaultRow = surface.locator('[data-account="codex"]');
    const addedRow = surface.locator('[data-account="codex-2"]');
    const order = () => rows.evaluateAll(items => items.map(item => item.getAttribute("data-account")));
    await expect(defaultRow).toContainText(/OpenAI ChatGPT.*Codex/);

    await surface.getByRole("button", { name: "Add account" }).click();
    const maker = (tool: string) => surface.locator(`[data-maker="${tool}"]`);
    await expect(maker("agy")).toBeDisabled();
    if (process.platform === "darwin") {
      await maker("gh").click();
      await expect(surface.getByLabel("GitHub login")).toBeVisible();
      await expect(surface.getByLabel("Fine-grained personal access token")).toHaveAttribute("type", "password");
      await expect(surface.getByRole("button", { name: "Add", exact: true })).toBeVisible();
      await surface.getByRole("button", { name: "← Choose another" }).click();
    }
    await maker("codex").click();
    await expect(surface.getByLabel("Fine-grained personal access token")).toHaveCount(0);
    await surface.getByRole("button", { name: "Start sign-in" }).click();
    const terminal = page.getByRole("dialog", { name: /^Sign in to / });
    const input = terminal.locator(".xterm-helper-textarea");
    await expect(input).toBeFocused();
    await expect.poll(() => loginOutput(page)).toContain("GWT_FIXTURE_LOGIN_READY");
    await expect(addedRow).toContainText("Sign-in needed");
    await info.attach("sign-in terminal", { body: await terminal.screenshot(), contentType: "image/png" });
    await input.press("Enter");
    await terminal.getByRole("button", { name: "Done" }).click();
    await expect(addedRow).toContainText("Sign-in needed");

    await addedRow.getByRole("button", { name: "Sign in to Codex 2" }).click();
    await expect(input).toBeFocused();
    await expect.poll(() => loginOutput(page)).toContain("GWT_FIXTURE_LOGIN_READY");
    await page.keyboard.type("fixture-confirm");
    await input.press("Enter");
    await expect(terminal.getByRole("status")).toHaveText("Signed in");
    await terminal.getByRole("button", { name: "Done" }).click();
    await expect(addedRow).not.toContainText("Sign-in needed");

    // The same account once more shares the limits of the one that is there.
    await surface.getByRole("button", { name: "Add account" }).click();
    await maker("codex").click();
    await surface.getByRole("button", { name: "Start sign-in" }).click();
    await expect(input).toBeFocused();
    await expect.poll(() => loginOutput(page)).toContain("GWT_FIXTURE_LOGIN_READY");
    await page.keyboard.type("fixture-same");
    await input.press("Enter");
    const signIn = page.getByRole("dialog", { name: /^Sign in/ });
    await expect(signIn.getByRole("status")).toHaveText(/^You already have this account: .*Codex.*\. Nothing was added\.$/);
    await info.attach("the same account again", { body: await signIn.screenshot(), contentType: "image/png" });
    await signIn.getByRole("button", { name: "Done" }).click();
    await expect.poll(order).toEqual(["codex", "codex-2"]);

    await addedRow.getByRole("button", { name: "Use Codex 2 earlier" }).click();
    await expect.poll(order).toEqual(["codex-2", "codex"]);
    await addedRow.getByRole("button", { name: "Use Codex 2 later" }).click();
    await expect.poll(order).toEqual(["codex", "codex-2"]);
    const details = surface.getByRole("button", { name: "Details for Codex 2" });
    await addedRow.getByRole("button", { name: "Use Codex 2 earlier" }).click();
    await expect.poll(order).toEqual(["codex-2", "codex"]);
    const active = surface.locator("[data-account-session]").filter({ hasText: "Using Codex 1" });
    await expect(active).toHaveCount(1);
    await expect(active.getByRole("button", { name: "Go on with Codex 2" })).toBeEnabled();
    expect(await fixture.launches()).toEqual([running]);
    expect(() => process.kill(running.pid, 0), "the original native provider remains alive").not.toThrow();
    await info.attach("account priorities", { body: await surface.screenshot(), contentType: "image/png" });

    await active.getByRole("button", { name: "Go on with Codex 2" }).click();
    await expect.poll(fixture.launches, { timeout: 45_000 }).toHaveLength(2);
    const [, affected] = await fixture.launches();
    expect(affected.resume_session_id, JSON.stringify(await fixture.launches())).toBe(running.provider_session_id);
    const addedSession = surface.locator("[data-account-session]").filter({ hasText: "Using Codex 2" });
    await expect(addedSession).toHaveCount(1);
    const sessionTitle = await addedSession.getByRole("heading").innerText();
    const windowId = await addedSession.getAttribute("data-account-session");
    await details.click();
    await surface.getByRole("button", { name: "Delete", exact: true }).click();
    const deletion = page.getByRole("dialog", { name: "Delete Codex 2?" });
    await expect(deletion.getByText(sessionTitle, { exact: true })).toBeVisible();
    await deletion.getByRole("button", { name: "Delete", exact: true }).click();
    await expect(addedRow).toHaveCount(0);
    await expect.poll(fixture.launches, { timeout: 45_000 }).toHaveLength(3);
    const [unchanged, , resumed] = await fixture.launches();
    expect(unchanged).toEqual(running);
    expect(resumed.resume_session_id, JSON.stringify(await fixture.launches())).toBe(affected.provider_session_id);
    const restoredSession = await readFile(join(fixture.home, ".gwt", "sessions", `${resumed.gwt_session_id}.toml`), "utf8");
    expect(restoredSession).toContain(`restore_source_session_id = "${affected.gwt_session_id}"`);
    await expect(surface.locator(`[data-account-session="${windowId}"]`)).toContainText("Using Codex 1");
    expect(await readFile(join(fixture.home, ".codex", "auth.json"), "utf8")).toBe(authFixture("default"));
    expect(errors, "zero console and page errors").toEqual([]);
  } finally {
    await fixture.stop();
  }
});
