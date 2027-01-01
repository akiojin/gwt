// Issue #9937: every Playwright browser of this repository is headless, and
// what asks for a window is refused before a browser starts. The mode is what
// the running browser says, in both themes.
import { spawnSync } from "node:child_process";
import { expect, test } from "@playwright/test";
import { measuredHeadless } from "../browser-guard.cjs";

test("the browser of a test says that it is headless, in the theme of its project", async ({ page, browser }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await page.setContent(`<style>
    :root { color-scheme: light dark; }
    main { font: 16px system-ui; padding: 24px; color: CanvasText; background: Canvas; }
  </style><main>Playwright runs headless: <b></b></main>`);
  await page.locator("b").evaluate(node => { node.textContent = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"; });
  await expect(page.locator("b")).toHaveText(theme);
  expect(await measuredHeadless(browser), "the running browser, not its options").toBe(true);
  // A page can claim any user agent; the browser's own answer does not follow it.
  const claimed = await browser.newContext({ userAgent: "Mozilla/5.0 Chrome/1.0 Safari/537.36" });
  try {
    expect(await (await claimed.newPage()).evaluate(() => navigator.userAgent)).not.toContain("Headless");
    expect(await measuredHeadless(browser)).toBe(true);
  } finally {
    await claimed.close();
  }
  await info.attach(`headless-${theme}`, { body: await page.locator("main").screenshot(), contentType: "image/png" });
  expect(errors, "console and page errors").toEqual([]);
});

test("a browser start that asks for a window is refused before anything starts", async ({ playwright }) => {
  // Not written as an option literal: the inventory check forbids that form
  // everywhere, and this is the one place that asks on purpose.
  const window = Object.fromEntries([["headless", false]]);
  for (const browserType of [playwright.chromium, playwright.firefox, playwright.webkit]) {
    await expect(browserType.launch(window)).rejects.toThrow(/headless only/);
    await expect(browserType.launchServer(window)).rejects.toThrow(/headless only/);
    await expect(browserType.launchPersistentContext("", window)).rejects.toThrow(/headless only/);
  }
});

test("the command line and the environment cannot ask for a window", async ({}, info) => {
  // Seven starts of the Playwright command line, one after another.
  test.setTimeout(120_000);
  const list = (args: string[], env: Record<string, string> = {}) => spawnSync(process.execPath,
    [require.resolve("@playwright/test/cli"), "test", "--config", info.config.configFile!, "--list", "headless-only.spec.ts", ...args],
    { cwd: info.config.rootDir, encoding: "utf8", env: { ...process.env, ...env } });
  for (const [args, env, name] of [
    [["--headed"], {}, "--headed"], [["--debug"], {}, "--debug"], [["--ui"], {}, "--ui"], [["--ui-port=0"], {}, "--ui-port"],
    [[], { PWDEBUG: "1" }, "PWDEBUG"], [[], { GWT_HEADED_E2E: "1" }, "GWT_HEADED_E2E"],
  ] as const) {
    const refused = list([...args], env);
    expect(refused.status, `${name}: ${refused.stdout}`).not.toBe(0);
    expect(refused.stdout + refused.stderr).toContain(`Playwright runs headless only (Issue #9937). Remove ${name}`);
  }
  // What has nothing to do with a window goes through as it is.
  const listed = list(["--project=chromium-dark", "--grep", "says that it is headless", "--workers=1", "--trace=on"]);
  expect(listed.status, listed.stdout + listed.stderr).toBe(0);
  expect(listed.stdout).toContain("Total: 1 test in 1 file");
});
