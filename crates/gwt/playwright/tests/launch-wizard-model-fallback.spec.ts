/* Issue #4677 AC-4 — a saved launch profile pinned to a model that left the
 * agent's catalog (`gpt-5.4-mini` / `gpt-5.3-codex-spark` in the 2026-09-23 snapshot) falls
 * back to the current default model, and the wizard says so beside the Model
 * field instead of swapping the selection silently.
 *
 * Boots the embedded frontend with a deterministic WebSocket stub (no live gwt
 * process) and injects a `launch_wizard_state` through the `__gwt_test_inject`
 * seam, then drives the real DOM in Chromium for both colour schemes
 * (chromium-dark / chromium-light projects).
 */
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import {
  acquireLiveGwtBackendLock, clearLiveLaunchWizard, gotoLiveGwt,
  openLiveLaunchWizardForBranch, openLiveGwtProject, sendLiveGwtEvent,
} from "./_helpers/live-gwt";


const CODEX_MODEL_OPTIONS = [
  { value: "gpt-6.1-sol", label: "gpt-6.1-sol", description: "Latest workhorse model for coding and everyday work." },
  { value: "gpt-6-astra", label: "gpt-6-astra", description: "Frontier intelligence for the most demanding work." },
  { value: "gpt-6-sol", label: "gpt-6-sol", description: "Previous generation workhorse model." },
  { value: "gpt-6-luna", label: "gpt-6-luna", description: "Fast and affordable model for easier tasks." },
  { value: "gpt-5.6-sol", label: "gpt-5.6-sol", description: "Older generation workhorse model." },
  { value: "gpt-5.6-terra", label: "gpt-5.6-terra", description: "Older balanced model for straightforward work." },
  { value: "gpt-5.6-luna", label: "gpt-5.6-luna", description: "Older fast and efficient model." },
  { value: "gpt-5.5", label: "gpt-5.5", description: "Legacy coding model." },
];

const FALLBACK_NOTICE = "Codex no longer offers gpt-5.4-mini; using gpt-6.1-sol instead.";

const CODEX_WIZARD = {
  title: "Launch Agent",
  branch_name: "work/codex",
  selected_branch_name: "work/codex",
  branch_mode: "use_selected",
  show_back_button: false,
  show_branch_controls: false,
  show_manual_setup: true,
  show_runtime_confirmation: false,
  show_confirm: false,
  show_start_methods: false,
  show_agent_settings: true,
  runtime_context_resolved: true,
  primary_action_label: "Launch",
  primary_action_enabled: true,
  launch_summary: [],
  progress_steps: [],
  launch_target_options: [
    { value: "agent", label: "Agent", description: "Launch a coding agent terminal" },
    { value: "shell", label: "Shell", description: "Open a plain shell terminal" },
  ],
  selected_launch_target: "agent",
  agent_options: [{ value: "codex", label: "Codex", description: "Detected · 0.153.4" }],
  selected_agent_id: "codex",
  model_options: CODEX_MODEL_OPTIONS,
  selected_model: "gpt-6.1-sol",
  model_fallback_notice: FALLBACK_NOTICE,
};

test.describe("Launch Wizard — retired model fallback notice", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  for (const retired of ["gpt-5.4-mini", "gpt-5.3-codex-spark"]) {
    test(`names ${retired} and the replacement without blocking the launch`, async ({
      page,
    }, testInfo) => {
      const browserErrors = collectBrowserErrors(page);
      await installEmbeddedRoutes(page);
      await installWorkspaceFixture(page);
      await page.goto(APP_URL);
      await keepLaunchWizardModalVisible(page);
      await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });

      const notice = `Codex no longer offers ${retired}; using gpt-6.1-sol instead.`;
      await injectWizard(page, { ...CODEX_WIZARD, model_fallback_notice: notice });
      const modal = page.locator("#wizard-modal");
      await expect(modal).toHaveClass(/open/);

      // The Model select already shows the fallback row.
      const model = modal.getByRole("combobox", { name: "Model", exact: true });
      await expect(model).toHaveValue("gpt-6.1-sol");

      // AC-4: the swap is visible, and it is a hint — not the error banner, which
      // would read as a failed launch.
      await expect(modal.getByText(notice)).toBeVisible();
      await expect(page.locator("#wizard-error")).toBeHidden();
      await expect(modal.locator(".launch-note", { hasText: notice })).toHaveCount(1);

      // The launch stays available with the fallback model.
      await expect(modal.getByRole("button", { name: "Launch" })).toBeEnabled();

      // Choosing a model still dispatches normally; the backend clears the hint.
      await model.selectOption("gpt-6-sol");
      await expect
        .poll(() => page.evaluate(() => sentWizardActions()))
        .toContainEqual({ kind: "set_model", model: "gpt-6-sol" });

      await testInfo.attach(`model-fallback-${testInfo.project.name}`, {
        body: await modal.screenshot(),
        contentType: "image/png",
      });
      expect(browserErrors).toEqual([]);
    });

  }

  test("tools-and-accounts FR-035: an account that gwt never picks is chosen here", async ({ page }, testInfo) => {
    const browserErrors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installWorkspaceFixture(page);
    await page.goto(APP_URL);
    await keepLaunchWizardModalVisible(page);
    await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });
    const modal = page.locator("#wizard-modal");
    const wizard = { ...CODEX_WIZARD, model_fallback_notice: null, model_is_chosen: true, selected_reasoning: "medium",
      account_options: [{ value: "", label: "gwt picks the account" }, { value: "model-server-1", label: "Z.ai …9c1d" }] };
    await injectWizard(page, wizard);
    const account = modal.getByRole("combobox", { name: "Account", exact: true });
    await expect(account).toHaveValue("");
    await expect(modal.getByText("gwt picks the model and reasoning for new work.")).toBeVisible();
    await account.selectOption("model-server-1");
    await expect.poll(() => page.evaluate(() => sentWizardActions())).toContainEqual({ kind: "set_account", account_id: "model-server-1" });
    await injectWizard(page, { ...wizard, selected_account: "model-server-1", account_model: "glm-5.4" });
    await expect(account).toHaveValue("model-server-1");
    await expect(modal.getByText("The model you chose for this account.")).toBeVisible();
    await account.scrollIntoViewIfNeeded();
    await testInfo.attach(`account-choice-${testInfo.project.name}`, { body: await modal.screenshot(), contentType: "image/png" });
    expect(browserErrors).toEqual([]);
  });

  test("Issue #4777 offers Ultrafast only when Codex reports it for the model", async ({ page }, testInfo) => {
    const browserErrors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installWorkspaceFixture(page);
    await page.goto(APP_URL);
    await keepLaunchWizardModalVisible(page);
    await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });
    const modal = page.locator("#wizard-modal");
    const speed = modal.getByRole("radiogroup", { name: "Speed", exact: true });
    const reason = "Codex does not offer Ultrafast for gpt-6.1-sol on this account.";
    const wizard = { ...CODEX_WIZARD, model_fallback_notice: null, show_codex_speed: true, codex_speed: "off" };

    await injectWizard(page, { ...wizard, codex_ultrafast_unavailable_reason: reason });
    await expect(speed.getByRole("radio")).toHaveText(["Off", "Fast"]);
    await expect(modal.getByText(reason)).toBeVisible();
    await modal.getByText(reason).scrollIntoViewIfNeeded();
    await testInfo.attach(`ultrafast-unavailable-${testInfo.project.name}`, {
      body: await modal.screenshot(), contentType: "image/png",
    });

    await injectWizard(page, { ...wizard, codex_speed: "ultrafast", codex_ultrafast_unavailable_reason: reason });
    await expect(speed.getByRole("radio")).toHaveText(["Off", "Fast", "Ultrafast"]);
    await expect(speed.locator('[data-value="ultrafast"]')).toHaveAttribute("aria-checked", "true");
    await expect(speed.locator('[data-value="ultrafast"]')).toHaveAttribute("aria-disabled", "true");
    await speed.locator('[data-value="ultrafast"]').click({ force: true });
    expect(await page.evaluate(() => sentWizardActions())).toEqual([]);
    // A focused control holds back re-rendering.
    await page.evaluate(() => (document.activeElement as HTMLElement).blur());

    await injectWizard(page, { ...wizard, codex_ultrafast_unavailable_reason: null });
    await expect(modal.getByText(reason)).toHaveCount(0);
    await speed.locator('[data-value="ultrafast"]').click();
    await expect.poll(() => page.evaluate(() => sentWizardActions()))
      .toContainEqual({ kind: "set_codex_speed", speed: "ultrafast" });
    expect(browserErrors).toEqual([]);
  });

  test("names a saved model that is no longer offered instead of showing the first one", async ({ page }, testInfo) => {
    const browserErrors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installWorkspaceFixture(page);
    await page.goto(APP_URL);
    await keepLaunchWizardModalVisible(page);
    await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });

    await injectWizard(page, { ...CODEX_WIZARD, model_fallback_notice: null, selected_model: "gpt-5.4-mini" });
    const modal = page.locator("#wizard-modal");
    const model = modal.getByRole("combobox", { name: "Model", exact: true });
    await expect(model).toHaveValue("gpt-5.4-mini");
    await expect(model.locator("option:checked")).toHaveText("gpt-5.4-mini · unavailable");
    await testInfo.attach(`model-not-available-${testInfo.project.name}`, {
      body: await modal.screenshot(), contentType: "image/png",
    });
    await model.selectOption("gpt-6-sol");
    await expect.poll(() => page.evaluate(() => sentWizardActions()))
      .toContainEqual({ kind: "set_model", model: "gpt-6-sol" });
    expect(browserErrors).toEqual([]);
  });

  test("renders nothing extra when no model was dropped", async ({ page }) => {
    const browserErrors = collectBrowserErrors(page);
    await installEmbeddedRoutes(page);
    await installWorkspaceFixture(page);
    await page.goto(APP_URL);
    await keepLaunchWizardModalVisible(page);
    await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });

    await injectWizard(page, { ...CODEX_WIZARD, model_fallback_notice: null });
    const modal = page.locator("#wizard-modal");
    await expect(modal).toHaveClass(/open/);

    await expect(modal.getByRole("combobox", { name: "Model", exact: true })).toHaveValue(
      "gpt-6.1-sol",
    );
    await expect(modal.getByText("no longer offers")).toHaveCount(0);
    expect(browserErrors).toEqual([]);
  });
});

// Wizard actions travel as `{ kind: "launch_wizard_action", action }` envelopes.
declare function sentWizardActions(): unknown[];

function collectBrowserErrors(page: any): string[] {
  const errors: string[] = [];
  page.on("pageerror", (error: Error) => errors.push(error.message));
  page.on("console", (message: any) => {
    if (message.type() === "error") errors.push(message.text());
  });
  return errors;
}

async function injectWizard(page: any, wizard: Record<string, unknown>): Promise<void> {
  await page.evaluate((payload: Record<string, unknown>) => {
    window.dispatchEvent(
      new CustomEvent("__gwt_test_inject", {
        detail: { kind: "launch_wizard_state", wizard: payload },
      }),
    );
  }, wizard);
}

async function keepLaunchWizardModalVisible(page: any): Promise<void> {
  await page.addStyleTag({
    content: `
      #wizard-modal[aria-hidden="false"],
      #wizard-modal.open {
        display: flex !important;
        pointer-events: auto !important;
      }
      #wizard-modal[aria-hidden="true"] {
        display: none !important;
        pointer-events: none !important;
      }
    `,
  });
}

async function installWorkspaceFixture(page: any): Promise<void> {
  await page.addInitScript(() => {
    (window as any).__sent = [];
    (window as any).sentWizardActions = () =>
      (window as any).__sent
        .filter((message: any) => message && message.kind === "launch_wizard_action")
        .map((message: any) => message.action);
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
            workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] },
          },
        ],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };

    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      url: string;
      readyState: number;

      constructor(url: string) {
        super();
        this.url = url;
        this.readyState = FixtureWebSocket.CONNECTING;
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
          this.emit(workspaceState);
        }, 0);
      }

      send(raw: string): void {
        let message: any;
        try {
          message = JSON.parse(raw);
        } catch {
          return;
        }
        (window as any).__sent.push(message);
        if (message.kind === "frontend_ready") {
          this.emit(workspaceState);
        }
      }

      close(): void {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload: any): void {
        setTimeout(() => {
          this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) }));
        }, 0);
      }
    }

    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  });
}

// Stops the wizard can offer, in the order it draws them.
const REASONING_LADDER = ["low", "medium", "high", "xhigh", "max", "ultra"];

// AC-1/2: verify the checkout backend's actual catalog, in addition to the
// deterministic retired-profile notice fixtures above. Since Issue #6933 the
// picker lists what Codex itself lists: the `visibility: "list"` rows of
// `$CODEX_HOME/models_cache.json` by priority. The expectation is read from the
// same file, so a Codex release that adds or retires a model cannot stale it.
test("live Codex picker exposes the current visible snapshot", async ({ page }, testInfo) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";
  const home = process.env.GWT_PLAYWRIGHT_CHECK_HOME ?? "";
  test.skip(!base || !home, "requires browser-check isolated checkout and HOME");
  test.setTimeout(120_000);
  const cacheBody = await readFile(join(home, ".codex/models_cache.json"), "utf8").catch(() => "");
  // Without the cache the wizard falls back to its bundled list, which this
  // spec has no way to read.
  test.skip(!cacheBody, "Codex has not written models_cache.json in the isolated HOME");
  const rows: any[] = JSON.parse(cacheBody).models.filter((row: any) => row.visibility === "list")
    .sort((a: any, b: any) => a.priority - b.priority);
  expect(rows.length, "Codex lists at least two models").toBeGreaterThan(1);
  const [first, second] = rows;
  const stops = REASONING_LADDER.filter(effort =>
    first.supported_reasoning_levels.some((level: any) => level.effort === effort));
  const errors = collectBrowserErrors(page);
  const release = await acquireLiveGwtBackendLock(base, testInfo);
  try {
    await gotoLiveGwt(page, base, { enableTestBridge: true });
    await keepLaunchWizardModalVisible(page);
    await openLiveGwtProject(page);
    await clearLiveLaunchWizard(page);
    await openLiveLaunchWizardForBranch(page);
    // Opening and hydration are asynchronous. Hydration resets the selected
    // launch path, so wait for its final state before applying picker choices.
    await page.waitForFunction(() => {
      const states = (window as any).__gwtPlaywrightMessages
        .filter((entry: any) => entry.payload?.kind === "launch_wizard_state");
      return states.at(-1)?.payload.wizard?.is_hydrating === false;
    }, undefined, { timeout: 30_000 });
    await sendLiveGwtEvent(page, {
      kind: "launch_wizard_action",
      action: { kind: "set_launch_path", path: "manual_setup" }, bounds: null,
    });
    await sendLiveGwtEvent(page, {
      kind: "launch_wizard_action",
      action: { kind: "set_agent", agent_id: "codex" }, bounds: null,
    });
    const model = page.locator("#wizard-modal").getByRole("combobox", { name: "Model", exact: true });
    await expect(model.locator("option")).toHaveText(rows.map(row => row.display_name));
    // A fresh HOME has no saved profile, so the first listed model is selected.
    await expect(model).toHaveValue(first.slug);
    const wizard = page.locator("#wizard-modal");
    const effort = wizard.locator(".launch-range__input");
    const effortSummary = wizard.locator(".wizard-summary-item")
      .filter({ has: page.locator(".wizard-summary-label", { hasText: /^Reasoning$/ }) })
      .locator(".wizard-summary-value");
    // Issue #4795 AC-2: the stops and the default are the selected model's own.
    await expect(effort).toHaveAttribute("max", String(stops.length - 1));
    await expect(effort).toHaveValue(String(stops.indexOf(first.default_reasoning_level)));
    await expect(effortSummary).toHaveText(first.default_reasoning_level);
    await effort.press("End");
    await effort.blur();
    await expect(effort).toHaveValue(String(stops.length - 1));
    await expect(effortSummary).toHaveText(stops.at(-1)!);
    await testInfo.attach(`codex-snapshot-${testInfo.project.name}`, {
      body: await wizard.screenshot(), contentType: "image/png",
    });
    await model.selectOption(second.slug);
    await model.blur();
    await expect(model).toHaveValue(second.slug);
    expect(errors).toEqual([]);
  } finally {
    try { await clearLiveLaunchWizard(page); }
    finally { await release(); }
  }
});
