/**
 * SPEC-2014 2026-05-29 amendment (SC-065) — Launch Agent setting controls
 * live E2E. Runs against a real gwt browser-server backend and exercises the
 * operation-appropriate controls introduced by the UI/UX overhaul:
 *
 *   - Target renders as a segmented radiogroup and switching to Shell hides
 *     the agent-specific settings (deterministic: Target is always Agent/Shell).
 *   - Reasoning renders as a snapped slider with the Claude "Auto" lifted into
 *     a separate toggle; moving the slider updates the launch summary and
 *     enabling Auto suspends the slider and reports "auto".
 *
 * Like the Fast mode live spec, the whole suite is gated on
 * GWT_PLAYWRIGHT_BASE_URL and stops before any real launch.
 */
import { expect, test, type Locator, type Page } from "@playwright/test";
import {
  acquireLiveGwtBackendLock,
  clearLiveLaunchWizard,
  gotoLiveGwt,
  openLiveGwtProject,
  sendLiveGwtEvent,
} from "./_helpers/live-gwt";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";

test.describe.serial("Launch Wizard setting controls (live backend)", () => {
  test.skip(!BASE, "GWT_PLAYWRIGHT_BASE_URL is not set; live E2E skipped");
  test.setTimeout(120_000);

  let releaseBackendLock: (() => Promise<void>) | undefined;
  let browserErrors: string[] = [];

  test.beforeEach(async ({ page }, testInfo) => {
    browserErrors = [];
    page.on("pageerror", error => browserErrors.push(error.message));
    page.on("console", message => { if (message.type() === "error") browserErrors.push(message.text()); });
    releaseBackendLock = await acquireLiveGwtBackendLock(BASE, testInfo);
    await gotoLiveGwt(page, BASE, { enableTestBridge: true });
    await keepLaunchWizardModalVisible(page);
    await openLiveGwtProject(page);
    await clearLiveLaunchWizard(page);
  });

  test.afterEach(async ({ page }) => {
    if (!releaseBackendLock) return;
    try {
      await clearLiveLaunchWizard(page);
    } finally {
      await releaseBackendLock();
      releaseBackendLock = undefined;
    }
    expect(browserErrors, "console and page errors").toEqual([]);
  });

  test("Target is a segmented radiogroup that toggles agent settings", async ({
    page,
  }) => {
    await openLaunchWizardForBranch(page);
    const wizard = page.locator("#wizard-modal");
    await expect(wizard).toBeVisible();
    await enterLaunchSettings(page);

    const target = wizard.getByRole("radiogroup", { name: "Target" });
    await expect(target).toBeVisible();
    const shell = target.locator('.launch-segmented__option[data-value="shell"]');
    const agent = target.locator('.launch-segmented__option[data-value="agent"]');
    await expect(agent).toHaveAttribute("aria-checked", "true");

    await selectLaunchTarget(page, shell, "Shell");
    // Agent-only controls disappear when Shell is the launch target.
    await expect(wizard.getByRole("radiogroup", { name: "Agent" })).toHaveCount(0, {
      timeout: 15_000,
    });

    await selectLaunchTarget(page, agent, "Agent");
  });

  test("Grok Build exposes free-text Model and common Effort controls", async ({
    page,
  }) => {
    const pageErrors: string[] = [];
    const consoleErrors: string[] = [];
    page.on("pageerror", (error) => pageErrors.push(String(error)));
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });

    await openLaunchWizardForBranch(page);
    const wizard = page.locator("#wizard-modal");
    await enterLaunchSettings(page);

    const agentField = wizard.getByLabel("Agent", { exact: true });
    const tag = await agentField.evaluate((node) => node.tagName.toLowerCase());
    // The real backend lists detected agents only (SPEC-1921) and retires
    // Gemini (Issue #4660), regardless of the count-adaptive control layout.
    const agentOptions = agentField.locator(
      tag === "select" ? "option" : ".launch-segmented__option",
    );
    const agentIds = await agentOptions.evaluateAll((options) =>
      options.map((option) =>
        option.getAttribute("value") ?? option.getAttribute("data-value"),
      ),
    );
    expect(agentIds).not.toContain("gemini");
    expect(agentIds).toEqual(expect.arrayContaining(["claude", "codex", "grok"]));
    if (tag === "select") {
      await expect(agentField.locator('option[value="grok"]')).toHaveText(
        "Grok Build",
      );
    } else {
      await expect(
        wizard.locator('.launch-segmented__option[data-value="grok"]'),
      ).toContainText("Grok Build");
    }

    await selectWizardAgent(page, "grok");
    await expect(agentSummaryValue(page)).toHaveText("Grok Build");

    // gwt picks the model and reasoning of new work, so the form offers
    // neither (Issue #9052).
    await expect(wizard.getByLabel("Model", { exact: true })).toHaveCount(0);
    await expect(wizard.locator(".launch-range__input, [data-reasoning-auto]")).toHaveCount(0);
    await expect(summaryValue(page, "Model")).toHaveText("grok-4.7");
    await expect(summaryValue(page, "Effort")).toHaveText("medium");
    await page.evaluate(() => new Promise(requestAnimationFrame));
    expect(pageErrors).toEqual([]);
    expect(consoleErrors).toEqual([]);
  });

  test("Claude starts on the model of the work and offers no model or effort", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(String(error)));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    await openLaunchWizardForBranch(page);
    const wizard = page.locator("#wizard-modal");
    await enterLaunchSettings(page);
    await selectWizardAgent(page, "claude");
    await expect(agentSummaryValue(page)).toHaveText("Claude Code");
    await expect(summaryValue(page, "Model")).toHaveText("opus");
    await expect(effortSummaryValue(page)).toHaveText("medium");
    await expect(wizard).toContainText("gwt picks the model and reasoning for new work.");
    await expect(wizard.getByLabel("Model", { exact: true })).toHaveCount(0);
    await expect(wizard.locator(".launch-range__input, [data-reasoning-auto]")).toHaveCount(0);
    expect(errors).toEqual([]);
  });
});

async function selectLaunchTarget(
  page: Page,
  option: Locator,
  expectedSummary: string,
): Promise<void> {
  await expect(async () => {
    await option.click();
    await expect(option).toHaveAttribute("aria-checked", "true", {
      timeout: 2_000,
    });
    await blurActiveElement(page);
    await expect(targetSummaryValue(page)).toHaveText(expectedSummary, {
      timeout: 5_000,
    });
  }).toPass({ timeout: 30_000 });
}

async function selectWizardAgent(page: Page, agentId: string): Promise<void> {
  const wizard = page.locator("#wizard-modal");
  const agentField = wizard.getByLabel("Agent", { exact: true });
  await expect(agentField).toBeVisible();
  const tag = await agentField.evaluate((node) => node.tagName.toLowerCase());
  if (tag === "select") {
    await agentField.selectOption(agentId);
    await expect(agentField).toHaveValue(agentId);
    await agentField.blur();
    return;
  }
  const option = wizard.locator(`.launch-segmented__option[data-value="${agentId}"]`);
  await option.click();
  await expect(option).toHaveAttribute("aria-checked", "true");
  await blurActiveElement(page);
}

async function openLaunchWizardForBranch(page: Page): Promise<void> {
  await sendLiveGwtEvent(page, {
    kind: "open_active_work_launch_wizard",
    branch_name: process.env.GWT_PLAYWRIGHT_BRANCH_NAME ?? "develop",
  });
}

async function enterLaunchSettings(page: Page): Promise<void> {
  const wizard = page.locator("#wizard-modal");
  const target = wizard.getByRole("radiogroup", { name: "Target" });
  if (await target.isVisible().catch(() => false)) {
    return;
  }
  await wizard.getByRole("button", { name: /^Configure and start/ }).click();
  await expect(target).toBeVisible({ timeout: 10_000 });
}

async function blurActiveElement(page: Page): Promise<void> {
  await page.evaluate(() => {
    const active = document.activeElement;
    if (active instanceof HTMLElement) active.blur();
  });
}

function targetSummaryValue(page: Page) {
  return page
    .locator(".wizard-summary-item", { hasText: "Target" })
    .locator(".wizard-summary-value");
}

function agentSummaryValue(page: Page) {
  return page
    .locator(".wizard-summary-item")
    .filter({
      has: page.locator(".wizard-summary-label", { hasText: /^Agent$/ }),
    })
    .locator(".wizard-summary-value");
}

function effortSummaryValue(page: Page) {
  return summaryValue(page, "Effort");
}

function summaryValue(page: Page, label: string) {
  return page
    .locator(".wizard-summary-item")
    .filter({
      has: page.locator(".wizard-summary-label", {
        hasText: new RegExp(`^${label}$`),
      }),
    })
    .locator(".wizard-summary-value");
}

async function keepLaunchWizardModalVisible(page: Page): Promise<void> {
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
