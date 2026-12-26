import { expect, test } from "@playwright/test";
import { installEmbeddedRoutes, ORIGIN_URL } from "./_helpers/embedded-frontend";

test("close project React dialog traps focus and reconciles the saved choice", async ({ page }, info) => {
  const theme = info.project.name.endsWith("light") ? "light" : "dark";
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  await installEmbeddedRoutes(page);
  await page.route(`${ORIGIN_URL}modal-fixture`, route => route.fulfill({ contentType: "text/html", body: `<!doctype html>
    <html data-theme="${theme}"><head><link rel="stylesheet" href="/styles/tokens.css"><link rel="stylesheet" href="/styles/components.css"></head>
    <body><button id="origin">Close Project</button><script type="module">
      import { createCloseProjectController } from '/close-project-confirm-modal.js';
      const sent = []; window.sent = sent;
      const controller = createCloseProjectController({ document, send: event => { sent.push(event); return 'sent'; } });
      document.body.append(controller.modal); window.controller = controller;
      document.querySelector('#origin').onclick = () => { controller.request('project'); controller.receive({ kind: 'close_project_preview', token: { project_key: 'project', generation: 1, nonce: 'nonce' }, title: 'Alpha', running_agents: [], choice_required: true }); };
    </script></body></html>` }));
  await page.goto(`${ORIGIN_URL}modal-fixture`);
  const origin = page.locator("#origin");
  await origin.click();
  const dialog = page.getByRole("dialog", { name: "Close Project?" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  // The × and the chosen answer come first; going back from there wraps to the last button.
  const keepWorking = dialog.getByRole("radio", { name: /Let the agents keep working/ });
  await page.keyboard.press("Shift+Tab");
  await expect(keepWorking).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  const dismiss = dialog.getByRole("button", { name: "Close", exact: true });
  await expect(dismiss).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(dialog.getByRole("button", { name: "Close project" })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(dismiss).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(keepWorking).toBeFocused();
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  await page.screenshot({ path: info.outputPath("focus-trap.png") });
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(origin).toBeFocused();
  await origin.click();
  await expect(keepWorking).toBeChecked();
  await dialog.getByRole("radio", { name: /Stop the work too/ }).check();
  await expect(dialog.getByRole("button", { name: "Stop and close" })).toBeVisible();
  await keepWorking.check();
  await dialog.getByRole("button", { name: "Close project" }).click();
  await page.evaluate(() => {
    const intent = (window as any).sent.find((event: any) => event.kind === "confirm_close_project");
    (window as any).controller.receive({ kind: "close_project_error", project_key: "project", operation_id: intent.operation_id, retry_same_intent: true, message: "Not saved" });
  });
  const reconcile = page.getByRole("dialog", { name: "Check Project Choice" });
  await expect(reconcile).toBeVisible();
  await expect(reconcile.getByRole("button", { name: "Check status" })).toBeFocused();
  await reconcile.getByRole("button", { name: "Check status" }).click();
  const retry = reconcile.getByRole("button", { name: "Retry same choice" });
  await retry.focus();
  await page.evaluate(() => (window as any).controller.receive({ kind: "project_execution_status", status: { project_key: "project", generation: 1, operation_outcome: null } }));
  await expect(retry).toHaveCount(0);
  await expect(reconcile.getByRole("button", { name: "Check status" })).toBeFocused();
  const sent = await page.evaluate(() => (window as any).sent);
  expect(sent.filter((event: any) => event.kind === "confirm_close_project")).toHaveLength(1);
  expect(sent.at(-1).kind).toBe("get_project_execution_status");
  expect(errors).toEqual([]);
});
