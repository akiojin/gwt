import { expect, test, type Page, type TestInfo } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

// Issue #9181: gwt answers every choice of the launch wizard with the whole
// wizard, and sends it again whenever something it shows changed. What a person
// is choosing or writing stays through that, and through a lost connection.

const WIZARD = {
  title: "Launch Agent", branch_name: "work/tabs", selected_branch_name: "work/tabs", branch_mode: "create_new", show_back_button: true,
  show_branch_controls: true, show_manual_setup: true, show_runtime_confirmation: false, show_confirm: false, show_start_methods: false,
  show_agent_settings: true, answered_actions: 0, runtime_context_resolved: true, primary_action_enabled: true, launch_summary: [], progress_steps: [],
  launch_target_options: [{ value: "agent", label: "Agent" }, { value: "shell", label: "Shell" }], selected_launch_target: "agent",
  agent_options: [{ value: "claude", label: "Claude Code" }, { value: "codex", label: "Codex" }], selected_agent_id: "codex",
  model_options: ["gpt-6-astra", "gpt-6-sol", "gpt-6-luna"].map(value => ({ value, label: value })), selected_model: "gpt-6-astra",
  show_reasoning: true, selected_reasoning: "low",
  reasoning_options: ["low", "medium", "high", "xhigh"].map(value => ({ value, label: value })),
};

const actions = (page: Page): Promise<any[]> => page.evaluate(() =>
  (window as any).__wizardSent.filter((message: any) => message.kind === "launch_wizard_action").map((message: any) => message.action));
const update = (page: Page, change: object = {}) => page.evaluate(wizard => (window as any).__wizardSocket.emit({ kind: "launch_wizard_state", wizard }), { ...WIZARD, ...change });

async function openWizard(page: Page) {
  await page.addInitScript(({ key }) => {
    (window as any).__wizardSent = [];
    (window as any).__wizardOffline = false;
    class Socket extends EventTarget {
      static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
      readyState = 0;
      constructor(readonly url: string) {
        super();
        (window as any).__wizardSocket = this;
        setTimeout(() => {
          if ((window as any).__wizardOffline) return this.close();
          this.readyState = 1;
          this.dispatchEvent(new Event("open"));
          this.emit({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
            tabs: [{ id: "tab-1", title: "Output tabs", project_key: key, project_root: "/fixture", kind: "git", workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] } }] } });
        });
      }
      send(raw: string) { (window as any).__wizardSent.push(JSON.parse(raw)); }
      close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
      emit(event: unknown) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) })); }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: Socket });
  }, { key: APP_PROJECT_KEY });
  await installEmbeddedRoutes(page);
  await page.goto(APP_URL);
  await expect(page.locator("#close-project-button")).toBeAttached();
  await update(page);
  const wizard = page.getByRole("dialog", { name: "Launch Agent" });
  await expect(wizard).toBeVisible();
  return wizard;
}

async function photo(page: Page, info: TestInfo, name: string) {
  const path = info.outputPath(`${name}-${page.viewportSize()!.width}.png`);
  await page.screenshot({ path });
  await info.attach(name, { path, contentType: "image/png" });
}

test("updates that arrive while choosing turn nothing back and leave the fields in place", async ({ page }, info) => {
  const wizard = await openWizard(page);
  const model = wizard.getByRole("combobox", { name: "Model", exact: true });
  const level = wizard.getByLabel("Reasoning", { exact: true });
  await photo(page, info, "launch-wizard");
  // The same element through every update: a list that is open is not closed.
  const [list, slider] = [await model.elementHandle(), await level.elementHandle()];
  await model.focus();
  await update(page, { launch_summary: [{ label: "Place", value: "Another machine" }] });
  await expect(wizard).toContainText("Another machine");
  await expect(model).toBeFocused();

  // A wizard that gwt sent before it read the choices does not turn them back.
  await model.selectOption("gpt-6-sol");
  await level.focus();
  await level.press("ArrowRight");
  await level.press("ArrowRight");
  await update(page);
  await update(page, { launch_summary: [{ label: "Place", value: "This machine" }] });
  await expect(wizard).toContainText("This machine");
  await expect(model).toHaveValue("gpt-6-sol");
  await expect(level).toHaveValue("2");
  await update(page, { selected_model: "gpt-6-sol", answered_actions: 1 });
  await update(page, { selected_model: "gpt-6-sol", selected_reasoning: "medium", answered_actions: 2 });
  await update(page, { selected_model: "gpt-6-sol", selected_reasoning: "high", answered_actions: 3 });
  await expect(model).toHaveValue("gpt-6-sol");
  await expect(level).toHaveValue("2");
  await expect(level).toBeFocused();
  expect(await actions(page)).toEqual([{ kind: "set_model", model: "gpt-6-sol" }, { kind: "set_reasoning", reasoning: "medium" }, { kind: "set_reasoning", reasoning: "high" }]);
  expect(await list!.evaluate(node => node.isConnected)).toBe(true);
  expect(await slider!.evaluate(node => node.isConnected)).toBe(true);

  // What gwt decided stands once every choice is answered.
  await update(page, { selected_model: "gpt-6-luna", selected_reasoning: "low", answered_actions: 3 });
  await expect(model).toHaveValue("gpt-6-luna");
  await expect(level).toHaveValue("0");
});

test("a name that is being written stays through an update and a lost connection", async ({ page }) => {
  const wizard = await openWizard(page);
  const name = wizard.getByRole("textbox", { name: "Branch name" });
  await name.fill("work/tabs-count");
  await update(page);
  await expect(name).toHaveValue("work/tabs-count");
  await expect(name).toBeFocused();

  await page.evaluate(() => { (window as any).__wizardOffline = true; (window as any).__wizardSocket.close(); });
  await expect(name).toHaveValue("work/tabs-count");
  await page.evaluate(() => { (window as any).__wizardOffline = false; });
  await expect.poll(() => page.evaluate(() => (window as any).__wizardSocket.readyState), { timeout: 20_000 }).toBe(1);
  await update(page);
  await expect(name).toHaveValue("work/tabs-count");
  await wizard.getByRole("button", { name: "Create and launch" }).click();
  expect((await actions(page)).slice(-2)).toEqual([{ kind: "set_branch_name", value: "work/tabs-count" }, { kind: "submit" }]);
});
