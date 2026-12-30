/* Boots the embedded frontend with a deterministic WebSocket stub (no live
 * gwt process), injects a `launch_wizard_state` via the `__gwt_test_inject`
 * seam, and drives the real DOM in Chromium for both colour schemes
 * (chromium-dark / chromium-light projects).
 */
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

const WIZARD = {
  title: "Launch Agent",
  branch_name: "work/muse",
  selected_branch_name: "work/muse",
  branch_mode: "use_selected",
  show_back_button: false,
  show_branch_controls: false,
  show_manual_setup: true,
  show_runtime_confirmation: false,
  show_confirm: false,
  show_start_methods: false,
  show_agent_settings: false,
  runtime_context_resolved: true,
  primary_action_label: "Launch",
  primary_action_enabled: true,
  launch_summary: [],
  progress_steps: [],
  agent_options: [],
  selected_agent_id: "muse",
  selected_model: "",
};

// Issue #9054 AC-4 — gwt's safety hooks do not run in Muse Code, so the wizard
// says so beside its free-text model and effort fields.
test("Muse Code shows its fields and the missing safety hooks", async ({ page }, testInfo) => {
  const browserErrors = collectBrowserErrors(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await installEmbeddedRoutes(page);
  await installWorkspaceFixture(page);
  await page.goto(APP_URL);
  await keepLaunchWizardModalVisible(page);
  await expect(page.locator("#close-project-button")).toBeVisible({ timeout: 10_000 });

  const wizard = {
    ...WIZARD,
    show_agent_settings: true,
    show_reasoning: true,
    launch_target_options: [{ value: "agent", label: "Agent", description: "" }],
    selected_launch_target: "agent",
    agent_options: [{ value: "muse", label: "Muse Code", description: "Detected · 1.5.5" }],
    selected_agent_id: "muse",
    reasoning_options: [
      { value: "auto", label: "Auto", description: "Use the configured default" },
      { value: "high", label: "High", description: "Use deeper reasoning" },
    ],
    selected_reasoning: "auto",
    safety_hooks_notice: "gwt's safety hooks do not run in Muse Code.",
  };
  await injectWizard(page, wizard);
  const modal = page.locator("#wizard-modal");
  await expect(modal).toHaveClass(/open/);
  const note = modal.locator(".launch-safety-hooks");
  await expect(note).toBeVisible();
  await expect(note).toContainText("No gwt safety hooks");
  await expect(note).toContainText("do not run in Muse Code");
  await expect(modal.getByPlaceholder(/^Muse model id/)).toBeVisible();
  await testInfo.attach(`muse-code-${testInfo.project.name}`, {
    body: await modal.screenshot(),
    contentType: "image/png",
  });

  await injectWizard(page, { ...wizard, selected_agent_id: "codex", safety_hooks_notice: undefined });
  await expect(note).toHaveCount(0);
  expect(browserErrors).toEqual([]);
});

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
