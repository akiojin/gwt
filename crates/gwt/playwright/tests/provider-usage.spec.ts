/* Issue #7648 (SPEC #7007 T-030) — deterministic browser contract for the
 * Accounts screen: the top bar opens it, every account's state is visible,
 * and usage, reset times and limit state are shown once per account there and nowhere else (the SPEC #2970 status-strip summary
 * and its hover popover are gone; Settings keeps only a link).
 * Playwright runs this spec in both Chromium dark and light projects.
 */
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { gotoLiveGwt } from "./_helpers/live-gwt";
import { chooseInNavigation } from "./_helpers/navigation";
import { openSettingsTab } from "./_helpers/settings";

const liveUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;

async function installUsageTheme(page: any, theme: string) {
  await page.addInitScript(({ theme, appOrigin }) => {
    // Init scripts can also run in the opaque document before app navigation.
    if (location.origin === appOrigin) localStorage.setItem("gwt:ui:theme", theme);
  }, { theme, appOrigin: new URL(liveUrl || APP_URL).origin });
}

test.describe("Accounts", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  test.beforeEach(async ({ page }, info) => {
    await installUsageTheme(page,
      info.project.name.includes("light") ? "light" : "dark");
  });

  async function open(page: any, withSettings = false, withPools = false) {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installProviderUsageBackend(page, withSettings, false, withPools);
    if (liveUrl) await gotoLiveGwt(page, liveUrl);
    else await page.goto(APP_URL);
  }
  const surface = (page: any) => page.locator(".exec-env");

  test("Issue #8713 shares the tool sections across the account and tool screens", async ({ page }, info) => {
    const errors = captureUsageErrors(page);
    await open(page, true);
    await chooseInNavigation(page, '[data-destination="environments"]');
    const nav = page.getByRole("navigation", { name: "Tool sections" });
    const current = async (label: string) => {
      await expect(nav).toHaveCount(1);
      await expect(nav.locator("button")).toHaveText(["Accounts", "Tools"]);
      await expect(nav.locator('[aria-current="page"]')).toHaveText(label);
    };
    await current("Accounts");
    await nav.getByText("Tools", { exact: true }).click();
    await current("Tools");
    await expect(surface(page).getByRole("heading", { level: 1, name: "Tools", exact: true })).toBeVisible();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(nav.getByText("Tools", { exact: true })).toBeInViewport({ ratio: 1 });
    await page.screenshot({ path: info.outputPath("tool-sections-390.png") });
    await nav.getByText("Accounts").click();
    await current("Accounts");
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    await expect(page.locator('.agents-surface')).toBeVisible();
    await expect(nav).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test("the navigation opens the screen and every account's state is visible (AC-1)", async ({ page }, info) => {
    const errors = captureUsageErrors(page);
    await open(page);
    await expect(page.locator("html")).toHaveAttribute("data-theme", info.project.name.includes("light") ? "light" : "dark");
    const entry = page.locator('[data-destination="environments"]');
    await expect(entry).not.toHaveAttribute("aria-current", "page");
    await entry.click();
    await expect(surface(page).getByRole("heading", { level: 1, name: "Accounts" })).toBeVisible();
    await expect(entry).toHaveAttribute("aria-current", "page");

    const cards = surface(page).locator("[data-account]");
    await expect(cards).toHaveCount(2);
    const codex = surface(page).locator('[data-account="codex"]');
    await expect(codex).toContainText(/OpenAI ChatGPT.*Codex/);
    await expect(codex.locator(".op-usage-win").nth(0)).toContainText(/5-hour\s*96%/);
    await expect(codex.locator(".op-usage-bar__fill").first()).toHaveAttribute("data-severity", "danger");
    const claude = surface(page).locator('[data-account="claude"]');
    await expect(claude).toContainText(/Weekly\s*80%/);
    await expect(claude.locator(".op-usage-bar__fill")).toHaveAttribute("data-severity", "warning");

    // A limit reported by the backend reaches the row as it is.
    await emitProviderUsage(page, [{ provider: "codex", plan: "pro", limit_reached: true,
      windows: [{ kind: "weekly", used_percent: 100, resets_at: "2030-01-06T03:04:05Z" }], state: { kind: "ok" } }]);
    // An account stays when its usage is no longer reported.
    await expect(cards).toHaveCount(2);
    await expect(claude).toHaveAttribute("data-state", "unknown");
    await expect(codex).toHaveAttribute("data-state", "limit");
    await expect(codex.locator(".gwt-env__state")).toHaveText("Limit reached");
    await expect(codex).toContainText(/Weekly\s*100%/);

    const overflow = await page.evaluate(() =>
      document.documentElement.scrollWidth > document.documentElement.clientWidth + 1);
    expect(overflow, "no horizontal page overflow").toBe(false);
    await page.screenshot({ path: info.outputPath("accounts.png"), fullPage: true });
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("every account opens its detail with usage, reset and limit state (AC-2)", async ({ page }, info) => {
    const errors = captureUsageErrors(page);
    await open(page);
    await chooseInNavigation(page, '[data-destination="environments"]');
    await surface(page).getByRole("button", { name: "Details for Codex 1" }).click();
    await expect(surface(page).getByRole("heading", { level: 1, name: "OpenAI ChatGPT" })).toBeFocused();
    await expect(surface(page).getByRole("region", { name: "Tool and connection" })).toContainText("Signed in · pro");
    const card = surface(page).locator('.op-usage-card[data-provider="codex"]');
    await expect(card).toHaveCount(1);
    const windows = card.locator(".op-usage-win");
    await expect(windows.nth(0)).toContainText(/5-hour\s*96%/);
    await expect(windows.nth(0).locator(".op-usage-win__reset")).not.toBeEmpty();
    await expect(windows.nth(0).locator(".op-usage-bar__fill")).toHaveAttribute("data-severity", "danger");
    await expect(windows.nth(1)).toContainText(/Weekly\s*29%/);
    await expect(surface(page).getByRole("region", { name: "Usage and limits" }).getByRole("checkbox")).toHaveCount(0);

    // The open detail follows the next snapshot: limit state and sessions.
    await emitProviderUsage(page, [{ provider: "codex", plan: "pro", limit_reached: true,
      windows: [{ kind: "weekly", used_percent: 100, resets_at: "2030-01-06T03:04:05Z" }], state: { kind: "ok" } }],
    [{ session_id: "sess-codex-context", provider: "codex", model: "gpt-6-astra", input_tokens: 100000,
      output_tokens: 1000, total_tokens: 101000, context_used_tokens: 100000, context_limit_tokens: 400000,
      context_left_pct: 75, eligible: true, state: { kind: "ok" } }]);
    await expect(card.locator(".op-usage-card__limit")).toHaveText("Limit reached");
    await expect(card.locator(".op-usage-win")).toContainText(/Weekly\s*100%/);
    const session = card.locator(".op-usage-sess__row");
    await expect(session).toHaveCount(1);
    await expect(session.locator(".op-usage-sess__model")).toHaveText("gpt-6-astra");
    await expect(session.locator(".op-usage-sess__ctx")).toHaveText("75% left");
    await page.screenshot({ path: info.outputPath("environment-detail.png"), fullPage: true });

    await surface(page).getByRole("button", { name: "← Accounts" }).click();
    await expect(surface(page).getByRole("heading", { level: 1, name: "Accounts" })).toBeFocused();
    await expect(surface(page).locator('[data-account="codex"] .gwt-env__state')).toHaveText("Limit reached");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // Issue #7841 AC-1/AC-2/AC-3: one row per sign-in, each
  // with its own usage, sign-in and limit state; a tool without an official
  // usage source says so and keeps the last limit gwt saw.
  test("two sign-ins of a tool are two rows with their own usage, sign-in and limits (Issue #7841)", async ({ page }, info) => {
    const errors = captureUsageErrors(page);
    await open(page, false, true);
    await chooseInNavigation(page, '[data-destination="environments"]');
    await emitProviderUsage(page, [
      { provider: "codex", pool_account_id: "codex", plan: "pro",
        windows: [{ kind: "weekly", used_percent: 29, resets_at: "2030-01-06T03:04:05Z", forecast: { kind: "lasts" } }], state: { kind: "ok" } },
      { provider: "claude_code", pool_account_id: "claude", plan: "max",
        windows: [{ kind: "weekly", used_percent: 80, resets_at: "2030-01-07T03:04:05Z", forecast: { kind: "limit", at: new Date(Date.now() + 2 * 3600_000).toISOString() } }], state: { kind: "ok" } },
      { provider: "claude_code", pool_account_id: "claude-2", account_label: "second@example.test", plan: "pro", limit_reached: true,
        windows: [{ kind: "five_hour", used_percent: 100, resets_at: "2030-01-02T05:00:00Z" }], state: { kind: "ok" } },
      { provider: "grok_build", pool_account_id: "grok", windows: [], limit_reached: false,
        state: { kind: "unknown", reason: "no official usage source" },
        last_limit: { detected_at: "2026-11-24T02:00:00Z", resets_at: "2099-11-24T06:00:00Z" } },
    ], [], [{ provider: "grok_build", today: { input: 182_000, output: 41_300, cached: 2_950_000 },
      this_week: { input: 1_240_000, output: 268_000, cached: 19_600_000 },
      days: [310, 0, 420, 980, 150, 760, 317].map((tokens, index) => ({ date: `2026-11-${18 + index}`, breakdown: { input: tokens * 1_000, output: 0, cached: 0 } })) }]);
    const rows = surface(page).locator("[data-account]");
    await expect.poll(() => rows.evaluateAll(items => items.map(item => (item as HTMLElement).dataset.account)))
      .toEqual(["claude", "codex", "claude-2", "grok"]);
    const second = surface(page).locator('[data-account="claude-2"]');
    await expect(second.locator(".gwt-env__state")).toHaveText("Sign-in needed");
    await expect(second).toContainText(/5-hour\s*100%/);
    const grok = surface(page).locator('[data-account="grok"]');
    await expect(grok.locator(".gwt-env__state")).toHaveText("Limit reached");
    // provider-usage-and-rate-limits AC-055: beside each reset, where the limit
    // is going at the present pace. A limit that is reached has none.
    await expect(surface(page).locator('[data-account="codex"] .op-usage-win__forecast')).toHaveText("Lasts until the reset at this pace");
    await expect(surface(page).locator('[data-account="claude"] .op-usage-win__forecast')).toHaveText(/^Limit around .+ at this pace$/);
    await expect(second.locator(".op-usage-win__forecast")).toHaveCount(0);
    const overflow = await page.evaluate(() =>
      document.documentElement.scrollWidth > document.documentElement.clientWidth + 1);
    expect(overflow, "no horizontal page overflow").toBe(false);
    await page.screenshot({ path: info.outputPath("environment-sign-ins.png"), fullPage: true });

    // SPEC #7347 AC-1 / AC-2 / AC-7: every built-in provider is listed with
    // its label; unreadable usage is n/a with the reason as its tooltip.
    const providers = surface(page).locator("details.exec-env__providers");
    await providers.getByText("Usage of every tool").click();
    const listed = providers.locator("[data-provider]");
    await expect(listed).toHaveCount(11);
    await expect(listed.locator(".exec-env__provider-name")).toHaveText([
      "Claude Code", "Codex", "Grok Build", "Antigravity CLI", "OpenCode", "OpenClaw", "Hermes Agent", "GitHub Copilot",
      "Muse Code", "Qwen Code", "ZCode",
    ]);
    await expect(surface(page).locator('.exec-env__provider[data-provider="codex"]')).toContainText("CX");
    await expect(surface(page).locator('.exec-env__provider[data-provider="codex"]')).toContainText("29% used");
    const opencode = surface(page).locator('.exec-env__provider[data-provider="opencode"]');
    await expect(opencode).toContainText("n/a");
    await expect(opencode).toHaveAttribute("title", /no way to read OpenCode usage; its limits are unknown/);
    for (const item of await listed.all()) {
      const box = await item.boundingBox();
      const area = await surface(page).boundingBox();
      expect(box && area && box.x + box.width <= area.x + area.width + 1, "provider rows stay inside the screen").toBe(true);
    }
    await providers
      .screenshot({ path: info.outputPath("usage-by-provider.png") });

    await surface(page).getByRole("button", { name: "Details for Claude second@example.test" }).click();
    await expect(surface(page).getByRole("heading", { level: 1, name: "Anthropic Claude" })).toBeFocused();
    await expect(surface(page).locator('.op-usage-card[data-provider="claude_code"] .op-usage-win')).toContainText(/5-hour\s*100%/);
    await surface(page).getByRole("button", { name: "← Accounts" }).click();
    await surface(page).getByRole("button", { name: "Details for Grok Build 1" }).click();
    await expect(surface(page).locator('[data-last-limit] time').first()).toHaveAttribute("datetime", "2026-11-24T02:00:00Z");
    await expect(surface(page).locator(".op-usage-card")).toHaveCount(0);
    await expect(surface(page)).toContainText("Grok Build does not say how much is left. gwt notices a limit only when a session reaches it.");
    await expect(surface(page)).toContainText("Last limit hit");
    // multi-account-pool-proxy AC-008: what Grok used, from its own logs.
    const used = surface(page).locator("[data-tokens-used]");
    await expect(used.locator(".op-usage-cgrid__num")).toHaveText(["182k", "41k", "3.0M", "1.2M", "268k", "19.6M"]);
    for (const [width, height] of [[1440, 900], [390, 844], [320, 700]]) {
      await page.setViewportSize({ width, height });
      await used.scrollIntoViewIfNeeded();
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1), `fits at ${width}px`).toBe(true);
      await page.screenshot({ path: info.outputPath(`account-tokens-used-${width}.png`) });
    }
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // runtime-environment-model FR-033.
  test("deleting an API key says that the key leaves this computer", async ({ page }, info) => {
    await open(page, false, true);
    await page.evaluate(() => (window as any).__setAccountKey("claude-2", "4f2a"));
    await chooseInNavigation(page, '[data-destination="environments"]');
    await surface(page).getByRole("button", { name: /^Details for .*4f2a$/ }).click();
    await surface(page).getByRole("button", { name: "Delete", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: /^Delete .*4f2a/ });
    await expect(dialog).toContainText("gwt deletes this key from this computer once no task uses it. It stays valid at Anthropic until you delete it there.");
    for (const [width, height] of [[1440, 900], [390, 844]]) {
      await page.setViewportSize({ width, height });
      await page.screenshot({ path: info.outputPath(`account-delete-key-${width}.png`) });
    }
  });

  test("Claude usage collection lives in the account detail and follows snapshots", async ({ page }) => {
    const errors = captureUsageErrors(page);
    await open(page);
    await chooseInNavigation(page, '[data-destination="environments"]');
    await surface(page).getByRole("button", { name: "Details for Claude Code 1" }).click();
    const checkbox = surface(page).getByRole("checkbox", { name: "Read how much of the Claude plan is left" });
    await expect(checkbox).toBeChecked();
    await checkbox.focus();
    await emitProviderUsage(page, [{ provider: "claude_code", windows: [], state: { kind: "disabled" } }]);
    await expect(checkbox).not.toBeChecked();
    await expect(checkbox).toBeFocused();
    await expect(surface(page).locator(".op-usage-card__reason")).toHaveText("Usage collection is off");
    await emitProviderUsage(page, [{ provider: "claude_code", windows: [], state: { kind: "ok" } }]);
    await expect(checkbox).toBeChecked();
    await expect(checkbox).toBeFocused();
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("usage is shown nowhere else: no status-strip summary, and Settings leads to the accounts (AC-3)", async ({ page }) => {
    const errors = captureUsageErrors(page);
    await open(page, true);
    await expect(page.locator(".op-status-strip")).toBeVisible();
    await expect(page.locator("#op-strip-usage")).toHaveCount(0);
    await expect(page.locator(".op-status-strip")).not.toContainText(/USAGE|% used|\d+%\s*$/);
    await expect(page.locator("#provider-usage-popover")).toHaveCount(0);

    // A link of an earlier version to the section leads to the accounts.
    await expect(page.getByRole("tab", { name: "Usage & Limits" })).toHaveCount(0);
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "usage" } })));
    await expect(surface(page).getByRole("heading", { level: 1, name: "Accounts" })).toBeVisible();
    await expect(surface(page).locator("[data-account]")).toHaveCount(2);

    // The tools are the section beside the accounts (tools-and-accounts FR-028).
    await surface(page).getByRole("button", { name: "Tools section" }).click();
    await expect(page.locator(".exec-env").getByRole("heading", { level: 1, name: "Tools" })).toBeVisible();
    expect(errors, "zero console/page errors").toEqual([]);
  });
});

/* Issue #7741 (SPEC #7007 items 77-82) — the environments are definitions
 * that can be registered through a tool, edited and deleted, and a project
 * chooses the ones it uses in priority order. Runs in Chromium dark and light.
 */
test.describe("Execution environment definitions", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  test.beforeEach(async ({ page }, info) => {
    await installUsageTheme(page, info.project.name.includes("light") ? "light" : "dark");
  });
  const surface = (page: any) => page.locator(".exec-env");
  const sent = (page: any, kind: string) =>
    page.evaluate((kind: string) => (window as any).__sentMessages.filter((message: any) => message.kind === kind), kind);
  async function open(page: any, withSettings = false, withPools = false) {
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installProviderUsageBackend(page, withSettings, false, withPools);
    if (liveUrl) await gotoLiveGwt(page, liveUrl);
    else await page.goto(APP_URL);
  }

  test("an environment is registered through a tool, shown read-only, and deleted with its projects named (AC-1, AC-3, AC-4)", async ({ page }, info) => {
    test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
    const errors = captureUsageErrors(page);
    await open(page);
    await chooseInNavigation(page, '[data-destination="environments"]');
    const cards = surface(page).locator("[data-account]");
    await expect(cards).toHaveCount(2);

    // A tool's own sign-in stays: Delete is there, disabled, with the reason.
    await surface(page).getByRole("button", { name: "Details for Claude Code 1" }).click();
    await expect(surface(page).getByRole("button", { name: "Delete", exact: true })).toBeDisabled();
    await expect(surface(page)).toContainText("This is the tool's own sign-in.");
    await expect(surface(page).locator("[data-project]").first()).toContainText("Usage Fixture");
    await surface(page).getByRole("button", { name: "← Accounts" }).click();

    // Whose account it is comes first; one that cannot be added says why.
    await surface(page).getByRole("button", { name: "Add account" }).click();
    await expect(surface(page).getByRole("heading", { level: 1, name: "Add account" })).toBeFocused();
    await expect(surface(page).locator('[data-maker="agy"]')).toBeDisabled();
    await expect(surface(page).locator('[data-maker="agy"]')).toContainText("This tool is not installed.");
    await page.screenshot({ path: info.outputPath("account-add.png"), fullPage: true });
    await surface(page).getByRole("button", { name: "← Accounts" }).click();

    // Another tool takes the plan from the account's own details.
    const shared = surface(page).getByRole("region", { name: "Other tools on this plan" });
    await surface(page).getByRole("button", { name: "Details for Claude Code 1" }).click();
    await expect(shared).toContainText("Anthropic allows a Claude plan only in its own apps.");
    await expect(shared.getByRole("button")).toHaveCount(0);
    await surface(page).getByRole("button", { name: "← Accounts" }).click();
    await surface(page).getByRole("button", { name: "Details for Codex 1" }).click();
    await shared.getByRole("button", { name: "Use this plan in Hermes Agent" }).click();
    await expect(shared.getByRole("button", { name: "Details for Hermes Agent" })).toBeVisible();
    await page.screenshot({ path: info.outputPath("account-shared.png"), fullPage: true });
    await surface(page).getByRole("button", { name: "← Accounts" }).click();
    await expect(cards).toHaveCount(2);
    await expect(surface(page).locator('[data-account="codex"] .gwt-account__tools-used')).toHaveText("CodexHermes Agent");
    expect(await sent(page, "add_execution_environment")).toEqual([
      { kind: "add_execution_environment", account_id: "codex", via_tool: "hermes", name: "ChatGPT (Hermes Agent)" },
    ]);
    const openShared = async () => {
      await surface(page).getByRole("button", { name: "Details for Codex 1" }).click();
      await shared.getByRole("button", { name: "Details for Hermes Agent" }).click();
      await expect(surface(page).getByRole("heading", { level: 1, name: "ChatGPT (Hermes Agent)" })).toBeFocused();
    };

    // Its runtime options are the tool's own: shown, never editable.
    await openShared();
    await expect(surface(page).getByRole("region", { name: "Runtime options" })).toHaveCount(0);
    const settings = surface(page).getByRole("region", { name: "Current settings" });
    await expect(settings).toContainText("zai");
    await expect(settings).toContainText("glm-4.6");
    await expect(settings).toContainText("reads these from its own settings file");
    // Issue #4777: where it runs is gwt's own option, whatever the tool.
    await surface(page).getByText("Advanced", { exact: true }).click();
    await expect(surface(page).getByLabel("Windows shell")).toBeVisible();
    await page.screenshot({ path: info.outputPath("environment-read-only.png"), fullPage: true });

    // Once a project lists it, the confirmation names that project.
    await surface(page).getByRole("button", { name: "← Accounts" }).click();
    await page.evaluate(() => (window as any).__setProjectEnvironments(["codex", "codex:hermes"]));
    await openShared();
    await surface(page).getByRole("button", { name: "Delete", exact: true }).click();
    const confirm = page.getByRole("dialog", { name: "Delete ChatGPT (Hermes Agent)?" });
    await expect(confirm).toContainText("The sign-in inside Hermes Agent stays.");
    await expect(confirm).toContainText("Taken off the list of Usage Fixture.");
    await page.screenshot({ path: info.outputPath("environment-delete.png"), fullPage: true });
    await confirm.getByRole("button", { name: "Delete", exact: true }).click();
    await expect(cards).toHaveCount(2);
    await expect(surface(page).locator('[data-account="codex"] .gwt-account__tools-used')).toHaveText("Codex");
    const overflow = await page.evaluate(() =>
      document.documentElement.scrollWidth > document.documentElement.clientWidth + 1);
    expect(overflow, "no horizontal page overflow").toBe(false);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("where tasks run is not chosen on an account (AC-3)", async ({ page }, info) => {
    test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
    const errors = captureUsageErrors(page);
    await open(page);
    await chooseInNavigation(page, '[data-destination="environments"]');
    await surface(page).getByRole("button", { name: "Details for Claude Code 1" }).click();
    await expect(surface(page).getByRole("heading", { level: 1, name: "Anthropic Claude" })).toBeFocused();
    await surface(page).getByText("Advanced", { exact: true }).click();
    // Issue #4777: no model is chosen here, and nothing was saved here earlier.
    await expect(surface(page).getByLabel("Model")).toHaveCount(0);
    await expect(surface(page).getByRole("button", { name: "Clear saved options" })).toHaveCount(0);
    await expect(surface(page).getByRole("button", { name: "Delete", exact: true })).toBeDisabled();
    // runtime-environment-model FR-042: each project says where its tasks run.
    await expect(surface(page).getByLabel("Windows shell")).toBeDisabled();
    await expect(surface(page).getByLabel("Runs on")).toHaveCount(0);
    await expect(surface(page)).toContainText("is chosen for each project, in its settings");
    await surface(page).getByLabel("Windows shell").scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("environment-edit.png"), fullPage: true });

    // The saved values are what the screen shows when it is opened again.
    await surface(page).getByRole("button", { name: "← Accounts" }).click();
    await surface(page).getByRole("button", { name: "Details for Claude Code 1" }).click();
    await surface(page).getByText("Advanced", { exact: true }).click();
    await expect(surface(page).getByRole("button", { name: "Clear saved place" })).toHaveCount(0);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("#4777 agent settings saved on an environment earlier are named and can be cleared", async ({ page }, info) => {
    test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
    const errors = captureUsageErrors(page);
    await open(page);
    await page.evaluate(() => (window as any).__setEnvironmentRuntime("claude", { model: "opus", skip_permissions: true, fast_mode: true }));
    await chooseInNavigation(page, '[data-destination="environments"]');
    await surface(page).getByRole("button", { name: "Details for Claude Code 1" }).click();
    await surface(page).getByText("Advanced", { exact: true }).click();
    await expect(surface(page)).toContainText("gwt chooses the model and the speed now. These were saved here earlier and still apply to the tasks that start here.");
    await expect(surface(page)).toContainText("Saved here earlier: Model opus, Skip permissions, Fast mode. The saved model is used instead of the one gwt would choose. Skip permissions counts only when gwt starts the task by itself.");
    await page.screenshot({ path: info.outputPath("environment-saved-earlier.png"), fullPage: true });
    await surface(page).getByRole("button", { name: "Clear saved options" }).click();
    await expect(surface(page).getByRole("status")).toHaveText("Saved");
    await expect(surface(page)).not.toContainText("Saved here earlier");
    expect(await sent(page, "update_execution_environment")).toEqual([
      { kind: "update_execution_environment", environment_id: "claude", runtime: { model: null, skip_permissions: false, fast_mode: false } },
    ]);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // SPEC settings-and-profiles FR-034: a project chooses among this computer's accounts.
  test("a project chooses the accounts it uses (AC-2)", async ({ page }, info) => {
    test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
    const errors = captureUsageErrors(page);
    await open(page, true);
    await openSettingsTab(page, "issues");
    const list = page.locator("[data-project-accounts]");
    await expect(list).toContainText("Same as this computer · 2 accounts");
    await page.screenshot({ path: info.outputPath("project-accounts.png"), fullPage: true });
    await list.getByRole("radio", { name: /^Choose for this project/ }).click();
    const claude = list.getByRole("checkbox", { name: /Claude/ });
    const codex = list.getByRole("checkbox", { name: /ChatGPT|Codex/ });
    await codex.click();
    // The row follows the saved answer, not the click. The last one stays.
    await expect(codex).not.toBeChecked();
    await expect(claude).toBeDisabled();
    await expect(list).toContainText("At least one stays checked.");
    await codex.click();
    await expect(claude).toBeEnabled();
    await expect(codex).toBeChecked();
    expect((await sent(page, "set_project_accounts")).map((message: any) => message.account_ids)).toEqual([
      ["claude", "codex"], ["claude"], ["claude", "codex"]]);

    await list.getByRole("button", { name: "Tools and accounts" }).click();
    await expect(page.locator(".exec-env").getByRole("heading", { level: 1, name: "Accounts" })).toBeVisible();
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // Issue #4777 AC-DK1.
  test("a project sets the Docker service and lifecycle of an environment (Issue #4777)", async ({ page }, info) => {
    test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
    const errors = captureUsageErrors(page);
    await open(page, true);
    await openSettingsTab(page, "issues");
    const settings = page.locator("[data-settings-environments]");
    // FR-042: the services show while the project runs in Docker.
    const place = settings.getByLabel("Runs on");
    await place.selectOption("Host");
    await expect(settings.getByLabel("Docker service for Codex 1")).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("project-runs-on-host.png"), fullPage: true });
    await place.selectOption("Docker");
    const service = settings.getByLabel("Docker service for Codex 1");
    const lifecycle = settings.getByLabel("Docker lifecycle for Codex 1");
    await expect(lifecycle).toBeDisabled();
    await service.selectOption("db");
    await expect(lifecycle).toBeEnabled();
    await lifecycle.selectOption("Recreate");
    await expect(lifecycle).toHaveValue("Recreate");
    await expect(service).toHaveValue("db");
    await service.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("project-docker-settings.png"), fullPage: true });

    await service.selectOption("");
    await expect(lifecycle).toBeDisabled();
    await settings.getByLabel("Docker service for Claude Code 1").selectOption("app");
    await expect(settings.getByLabel("Docker lifecycle for Claude Code 1")).toBeEnabled();
    expect(await sent(page, "set_project_environment_docker")).toEqual([
      { kind: "set_project_environment_docker", environment_id: "codex", docker_service: "db" },
      { kind: "set_project_environment_docker", environment_id: "codex", docker_lifecycle_intent: "Recreate" },
      { kind: "set_project_environment_docker", environment_id: "codex", docker_service: null },
      { kind: "set_project_environment_docker", environment_id: "claude", docker_service: "app" },
    ]);
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // SPEC tools-and-accounts FR-032
  test("an account says which projects use it", async ({ page }, info) => {
    test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
    const errors = captureUsageErrors(page);
    await open(page);
    await chooseInNavigation(page, '[data-destination="environments"]');
    await surface(page).getByRole("button", { name: "Details for Claude Code 1" }).click();
    const projects = surface(page).locator('[aria-label="Projects"]');
    await expect(projects.locator('[data-project="0123456789abcdef"]')).toContainText("Same as this computer, so it is used");
    await expect(projects.locator('[data-project="123456789abcdef0"]')).toContainText("Not chosen, so it is not used");
    await projects.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("account-projects.png"), fullPage: true });
    expect(errors, "zero console/page errors").toEqual([]);
  });

  // SPEC tools-and-accounts FR-033
  test("the project's chat says when every account chosen for it is at its limit", async ({ page }, info) => {
    test.skip(Boolean(liveUrl), "uses the deterministic fixture backend");
    const errors = captureUsageErrors(page);
    await open(page, true);
    await chooseInNavigation(page, '.project-screens [data-surface="chat"]');
    const notice = page.locator('[data-chat-notice="accounts"]');
    const reset = new Date(Date.now() + 2 * 3_600_000).toISOString();
    const claude = (used_percent: number) => [{ provider: "claude_code", limit_reached: used_percent === 100,
      windows: [{ kind: "five_hour", used_percent, resets_at: reset }], state: { kind: "ok" } }];
    await emitProviderUsage(page, claude(100));
    await expect(notice).toHaveCount(0);
    const choose = (ids: string[] | null) => page.evaluate(ids => (window as any).__chooseProjectAccounts(ids), ids);
    await choose(["claude"]);
    await expect(notice).toContainText("Every chosen account is at its limit");
    await page.screenshot({ path: info.outputPath("chosen-accounts-limit.png") });
    await emitProviderUsage(page, claude(20));
    await expect(notice).toHaveCount(0);
    await choose([]);
    await expect(notice).toContainText("The chosen accounts cannot be used now");
    await page.screenshot({ path: info.outputPath("chosen-accounts-gone.png") });
    await notice.getByRole("button", { name: "Choose again" }).click();
    await expect(page.locator("[data-project-accounts]")).toContainText("The chosen accounts are gone.");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("the Project Manager's settings lead to the accounts, which say what it uses", async ({ page }) => {
    const errors = captureUsageErrors(page);
    await open(page, true);
    await openSettingsTab(page, "pm");
    await page.locator('[data-settings-panel="pm"]').getByRole("button", { name: "Open accounts", exact: true }).click();
    await expect(surface(page).getByRole("heading", { level: 1, name: "Accounts", exact: true })).toBeVisible();
    expect(errors).toEqual([]);
  });
});

function captureUsageErrors(page: any): string[] {
  const errors: string[] = [];
  page.on("pageerror", (error: Error) => errors.push(error.message));
  page.on("console", (message: any) => { if (message.type() === "error") errors.push(message.text()); });
  return errors;
}

async function emitProviderUsage(page: any, accounts: unknown[], sessions: unknown[] = [], consumption: unknown[] = []): Promise<void> {
  await page.evaluate(({ accounts, sessions, consumption }) => {
    (window as any).__emitProviderUsage(accounts, sessions, consumption);
  }, { accounts, sessions, consumption });
}

async function installProviderUsageBackend(page: any, withSettings = false, withAgents = false, withPools = false): Promise<void> {
  await page.addInitScript(({ withSettings, withAgents, withPools }) => {
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [
          {
            id: "tab-1",
            title: "Usage Fixture",
            project_root: "/fixture",
            project_key: location.pathname.split("/")[2],
            kind: "git",
            workspace: {
              viewport: { x: 0, y: 0, zoom: 1 },
              windows: withSettings ? [{ id: "tab-1::settings", title: "Settings", preset: "settings",
                geometry: { x: 40, y: 40, width: 1100, height: 750 }, z_index: 1,
                status: "running", persist: true, minimized: false, maximized: false }] :
                withAgents ? ["fable", "opus", "codex"].map((model, index) => ({
                  id: `usage-${model}`, title: model, preset: "agent", agent_name: model,
                  agent_id: model === "codex" ? "codex" : "claude", session_id: `usage-${model}-session`,
                  geometry: { x: 100, y: 100, width: 720, height: 400 }, geometry_revision: 0,
                  z_index: index + 1, status: "idle", persist: true, minimized: false, maximized: false,
                })) : [],
            },
          },
        ],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };
    // SPEC #7347: the backend lists every built-in provider with each
    // usage snapshot; names, labels and default accounts come from here.
    const providers = [
      ["claude_code", "Claude Code", "CC", "api", "claude"],
      ["codex", "Codex", "CX", "cli_output", "codex"],
      ["grok_build", "Grok Build", "GB", "none", "grok"],
      ["antigravity", "Antigravity CLI", "AG", "none", "agy"],
      ["opencode", "OpenCode", "OC", "none", "opencode"],
      ["openclaw", "OpenClaw", "OW", "none", "openclaw"],
      ["hermes", "Hermes Agent", "HA", "none", "hermes"],
      ["copilot", "GitHub Copilot", "GH", "none", "gh"],
      ["muse_code", "Muse Code", "MC", "none", "muse"],
      ["qwen_code", "Qwen Code", "QC", "none", "qwen"],
      ["zcode", "ZCode", "ZC", "none", "zcode"],
    ].map(([provider, display_name, short_label, acquisition, default_account_id]) =>
      ({ provider, display_name, short_label, acquisition, default_account_id }));
    const usageSnapshot = {
      kind: "provider_usage",
      providers,
      accounts: [
        {
          provider: "codex",
          plan: "pro",
          windows: [
            {
              kind: "five_hour",
              used_percent: 96,
              resets_at: "2030-01-02T03:04:05Z",
            },
            {
              kind: "weekly",
              used_percent: 29,
              resets_at: "2030-01-06T03:04:05Z",
            },
          ],
          state: { kind: "ok" },
        },
        {
          provider: "claude_code",
          plan: "max",
          windows: [
            {
              kind: "weekly",
              used_percent: 80,
              resets_at: "2030-01-07T03:04:05Z",
            },
          ],
          state: { kind: "ok" },
        },
      ],
      // Issue #3862 — per-session tokens / context ride the same snapshot and
      // must be readable from the same popover as the account windows.
      sessions: [
        {
          session_id: "sess-claude-fable",
          provider: "claude_code",
          model: "claude-fable-5-1",
          input_tokens: 1000000,
          output_tokens: 234567,
          total_tokens: 1234567,
          context_used_tokens: 420000,
          context_limit_tokens: 1000000,
          context_left_pct: 58,
          limit_reached: false,
          eligible: true,
          state: { kind: "ok" },
        },
        {
          session_id: "sess-claude-sonnet",
          provider: "claude_code",
          model: "claude-sonnet-5",
          input_tokens: 20000,
          output_tokens: 4000,
          total_tokens: 24000,
          context_used_tokens: 176000,
          context_limit_tokens: 200000,
          context_left_pct: 12,
          limit_reached: false,
          eligible: true,
          state: { kind: "ok" },
        },
      ],
      consumption: [],
    };

    // Issue #7741: the execution environment definitions and this project's
    // priority list, kept the way the backend keeps them.
    const TOOL_NAMES: Record<string, string> = {
      claude: "Claude Code", codex: "Codex", hermes: "Hermes Agent", openclaw: "OpenClaw", opencode: "OpenCode", grok: "Grok Build", agy: "Antigravity CLI",
    };
    const SERVICE_NAMES: Record<string, string> = { claude: "Claude", codex: "ChatGPT", grok: "xAI", agy: "Google" };
    const environmentState = {
      accounts: [
        { id: "claude", tool: "claude", tool_name: "Claude Code", name: "Claude Code 1", sign_in: "signed_in" },
        { id: "codex", tool: "codex", tool_name: "Codex", name: "Codex 1", sign_in: "signed_in" },
        // Issue #7841: a second account in the Claude pool and a tool without
        // an official usage source.
        ...(withPools ? [
          { id: "claude-2", tool: "claude", tool_name: "Claude Code", name: "Claude Code 2", sign_in: "signed_out" },
          { id: "grok", tool: "grok", tool_name: "Grok Build", name: "Grok Build 1", sign_in: "signed_in" },
        ] : []),
      ],
      environments: [
        { id: "claude", name: "Claude Code 1", account_id: "claude", via_tool: "claude", runtime: {} as any },
        { id: "codex", name: "Codex 1", account_id: "codex", via_tool: "codex", runtime: {} as any },
        ...(withPools ? [{ id: "grok", name: "Grok Build 1", account_id: "grok", via_tool: "grok", runtime: {} as any }] : []),
      ],
      saved: false,
      chosen: null as string[] | null,
      list: ["codex", "claude"],
      docker: {} as Record<string, any>,
      pmSaved: false,
      pmList: ["claude", "codex"],
    };
    const environmentsView = () => {
      const environments = environmentState.environments.map(environment => {
        const own = environment.account_id === environment.via_tool;
        const priority = environmentState.list.indexOf(environment.id);
        return {
          ...environment,
          kind: own ? "set" : "via",
          account_name: environmentState.accounts.find(account => account.id === environment.account_id)!.name,
          via_tool_name: TOOL_NAMES[environment.via_tool],
          tool_installed: true,
          delete_blocked_reason: own ? "This is the tool's own sign-in. Sign out in the tool itself to remove it." : undefined,
          runtime_read_only_reason: own ? undefined
            : `${TOOL_NAMES[environment.via_tool]} reads these from its own settings file. Change them there.`,
          tool_settings: own ? undefined : { path: "/home/fixture/.hermes/config.yaml",
            values: [{ label: "Provider", value: "zai" }, { label: "Model", value: "glm-4.6" }] },
          projects: priority < 0 ? [] : [{ project_root: "/fixture", title: "Usage Fixture", priority: priority + 1 }],
        };
      });
      return {
        kind: "execution_environments",
        view: {
          accounts: environmentState.accounts.map(account => ({ ...account, service_name: SERVICE_NAMES[account.tool],
            delete_blocked_reason: account.id === account.tool ? "This is the tool's own sign-in. Sign out in the tool itself to remove it." : undefined })),
          active_sessions: [],
          project_accounts: [
            { project_key: "0123456789abcdef", title: "Usage Fixture", same: !environmentState.chosen, takes_later: !environmentState.chosen,
              accounts: environmentState.chosen || environmentState.accounts.map(account => account.id) },
            { project_key: "123456789abcdef0", title: "Client work", same: false, takes_later: false, accounts: ["codex"] },
          ],
          pool_providers: ["claude", "codex", "agy"].map(tool => ({ tool, tool_name: TOOL_NAMES[tool], service_name: SERVICE_NAMES[tool],
            blocked_reason: tool === "agy" ? "This tool is not installed. Install it first." : undefined })),
          environments,
          via_options: environmentState.accounts.flatMap(account => ["hermes", "openclaw", "opencode"].map(tool => {
            const taken = environmentState.environments.find(environment => environment.via_tool === tool);
            return {
              account_id: account.id, via_tool: tool, via_tool_name: TOOL_NAMES[tool],
              blocked_reason: account.tool === "claude" ? "Anthropic allows a Claude plan only in its own apps." : taken ? `${TOOL_NAMES[tool]} is already registered as "${taken.name}". It uses the provider set in its own settings.`
                : tool === "opencode" ? "OpenCode is not installed. Install it in Tool management." : undefined,
            };
          })),
          pm: {
            saved: environmentState.pmSaved,
            entries: environmentState.pmList.map(id => {
              const environment = environmentState.environments.find(item => item.id === id)!;
              return { environment_id: id, tool: environment.via_tool, tool_name: TOOL_NAMES[environment.via_tool], name: environment.name };
            }),
          },
          project: {
            project_root: "/fixture", saved: environmentState.saved, docker_services: ["app", "db"], takes_later: !environmentState.chosen,
            runs_on: (environmentState as any).runsOn ?? "Docker",
            same: !environmentState.chosen, accounts: environmentState.chosen || environmentState.accounts.map(account => account.id),
            entries: environmentState.list.map(id => {
              const environment = environmentState.environments.find(item => item.id === id)!;
              return { environment_id: id, tool: environment.via_tool, tool_name: TOOL_NAMES[environment.via_tool], name: environment.name,
                ...environmentState.docker[id] };
            }),
          },
        },
      };
    };
    const sentMessages: any[] = [];
    (window as any).__sentMessages = sentMessages;
    // Answer one execution environment request; `null` when it is not one.
    const answerEnvironmentRequest = (message: any): unknown => {
      switch (message?.kind) {
        case "get_execution_environments":
          break;
        case "add_execution_environment":
          environmentState.environments.push({
            id: `${message.account_id}:${message.via_tool}`, name: message.name,
            account_id: message.account_id, via_tool: message.via_tool, runtime: {},
          });
          break;
        case "update_execution_environment": {
          const environment = environmentState.environments.find(item => item.id === message.environment_id);
          if (!environment) return { kind: "execution_environment_error", message: "This tool and account no longer exist here." };
          if (message.name) environment.name = message.name;
          if (message.runtime) environment.runtime = message.runtime;
          break;
        }
        case "delete_execution_environment":
          environmentState.environments = environmentState.environments.filter(item => item.id !== message.environment_id);
          environmentState.list = environmentState.list.filter(id => id !== message.environment_id);
          environmentState.pmList = environmentState.pmList.filter(id => id !== message.environment_id);
          break;
        case "set_pm_execution_environments":
          // The saving side refuses an empty list, whatever the screen allowed.
          if (message.environment_ids.length === 0) {
            return { kind: "execution_environment_error", project_root: "/fixture",
              message: "Keep at least one tool. The Project Manager cannot start a session without one." };
          }
          environmentState.pmList = message.environment_ids;
          environmentState.pmSaved = true;
          break;
        case "set_project_accounts":
          environmentState.chosen = message.account_ids;
          environmentState.saved = true;
          break;
        case "set_project_runs_on":
          (environmentState as any).runsOn = message.target;
          break;
        case "set_project_environment_docker":
          environmentState.docker[message.environment_id] = {
            ...environmentState.docker[message.environment_id],
            ...("docker_service" in message ? { docker_service: message.docker_service ?? undefined } : {}),
            ...("docker_lifecycle_intent" in message ? { docker_lifecycle_intent: message.docker_lifecycle_intent ?? undefined } : {}),
            ...(message.docker_service === null ? { docker_lifecycle_intent: undefined } : {}),
          };
          environmentState.saved = true;
          break;
        default:
          return null;
      }
      return environmentsView();
    };

    let socketRef: FixtureWebSocket | null = null;

    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      constructor(url: string) {
        super();
        (this as any).url = url;
        (this as any).readyState = FixtureWebSocket.CONNECTING;
        socketRef = this;
        setTimeout(() => {
          (this as any).readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }

      send(raw: string) {
        let message: any = null;
        try {
          message = JSON.parse(raw);
        } catch {
          return;
        }
        sentMessages.push(message);
        const answer = answerEnvironmentRequest(message);
        if (answer) this.emit(answer);
        if (message?.kind === "frontend_ready") {
          this.emit(workspaceState);
          this.emit(usageSnapshot);
          if (withAgents) this.emit({ kind: "active_work_projection", projection: {
            id: "usage-fixture", active_works: [], local_agent_activity: {
              project_key: location.pathname.split("/")[2], host_id: "usage-fixture",
              observed_at: new Date().toISOString(), agents: ["fable", "opus", "codex"].map(model => ({
                window_id: `usage-${model}`, session_id: `usage-${model}-session`,
                runtime_incarnation: 1, is_pm: false, issue_number: null,
              })),
            },
          } });
        }
      }

      close() {
        (this as any).readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload: unknown) {
        setTimeout(() => {
          this.dispatchEvent(
            new MessageEvent("message", { data: JSON.stringify(payload) }),
          );
        }, 0);
      }
    }

    (window as any).__emitProviderUsage = (accounts: unknown[], sessions: unknown[] = [], consumption: unknown[] = []) => {
      socketRef?.emit({
        kind: "provider_usage",
        providers,
        accounts,
        sessions,
        consumption,
      });
    };
    (window as any).__setProjectEnvironments = (ids: string[]) => {
      environmentState.list = ids;
      environmentState.saved = true;
      socketRef?.emit(environmentsView());
    };
    (window as any).__chooseProjectAccounts = (ids: string[] | null) => {
      environmentState.chosen = ids;
      socketRef?.emit(environmentsView());
    };
    (window as any).__setAccountKey = (id: string, key_end: string) => {
      Object.assign(environmentState.accounts.find(account => account.id === id)!, { key_end });
      socketRef?.emit(environmentsView());
    };
    (window as any).__setEnvironmentRuntime = (id: string, runtime: unknown) => {
      environmentState.environments.find(item => item.id === id)!.runtime = runtime;
    };
    (window as any).__emitWorkspaceStateNotice = (notice: unknown) => {
      socketRef?.emit({ kind: "workspace_state_notice", notice });
    };

    Object.defineProperty(window, "WebSocket", {
      configurable: true,
      value: FixtureWebSocket,
    });
  }, { withSettings, withAgents, withPools });
}
