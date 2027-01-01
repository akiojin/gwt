/* SPEC mobile-remote-access FR-073 (AC-085..AC-088): "Tools and accounts" as a
 * phone shows it: the PC's own page at the width of a phone, in both themes,
 * with a sign-in that needs no terminal. */
import { expect, test } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

type Message = Record<string, any>;

const NAMES: Record<string, string> = { claude: "Claude Code", codex: "Codex" };
const PLANS: Record<string, string> = { claude: "Claude", codex: "ChatGPT" };
const ACCOUNTS = [["claude", "claude"], ["codex", "codex"], ["claude-2", "claude"]] as const;
const VIEW = {
  active_sessions: [], model_choices: {}, accounts_off: [], account_order: ACCOUNTS.map(([id]) => id),
  accounts: ACCOUNTS.map(([id, tool]) => ({ id, tool, tool_name: NAMES[tool], service_name: PLANS[tool], name: NAMES[tool],
    email: `${id}@example.test`, sign_in: "signed_in",
    ...(id === "claude-2" && { added_on_phone: { phone: "My phone", at: "2027-01-01T12:00:00Z" } }) })),
  environments: ACCOUNTS.filter(([id, tool]) => id === tool).map(([id, tool]) => ({ id, name: NAMES[tool], kind: "set", account_id: id, account_name: NAMES[tool],
    via_tool: tool, via_tool_name: NAMES[tool], tool_installed: true, runtime: {}, projects: [] })),
  pool_providers: Object.entries(NAMES).map(([tool, tool_name]) => ({ tool, tool_name, service_name: PLANS[tool],
    api_key: { service: tool === "codex" ? "OpenAI" : "Claude" } })),
  pm: { saved: true, entries: ACCOUNTS.map(([environment_id]) => ({ environment_id })) },
};
const base64 = (text: string) => Buffer.from(text).toString("base64");

for (const theme of ["dark", "light"]) {
  test(`on a phone in ${theme}, an account is added with a link, a code and a field`, async ({ page }, info) => {
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(error.message));
    await page.setViewportSize({ width: 390, height: 664 });
    await page.addInitScript(value => {
      localStorage.setItem("gwt:ui:theme", value);
      // What the page of the phone gives the PC's pages.
      (window as any).gwtPhone = Object.freeze({ mayShow: () => true, onOpen: () => {}, openTerminal: () => {} });
      // There is no root element yet.
      new MutationObserver((_changes, observer) => {
        if (!document.documentElement) return;
        document.documentElement.dataset.phone = "";
        observer.disconnect();
      }).observe(document, { childList: true });
    }, theme);
    await installEmbeddedRoutes(page);
    const sent: Message[] = [];
    let send: (event: Message) => void = () => { throw new Error("the project socket is not open"); };
    await page.routeWebSocket(/\/ws(?:\?|$)/, socket => {
      if (!new URL(socket.url()).searchParams.has("repo_hash")) return;
      send = event => socket.send(JSON.stringify(event));
      socket.onMessage(raw => {
        if (typeof raw !== "string") return;
        const message = JSON.parse(raw);
        sent.push(message);
        if (message.kind === "get_execution_environments") send({ kind: "execution_environments", view: VIEW });
      });
      send({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
        tabs: [{ id: "tab-1", title: "Accounts Fixture", project_key: APP_PROJECT_KEY, project_root: "/fixture", kind: "git",
          workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] } }] } });
    });
    await page.goto(APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect(page.locator("html")).toHaveAttribute("data-phone", "");
    await expect.poll(() => sent.some(message => message.kind === "frontend_ready")).toBe(true);

    const shoot = async (name: string) => {
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), `${name}: nothing scrolls sideways`).toBeLessThanOrEqual(0);
      const path = info.outputPath(`phone-accounts-${name}-${theme}.png`);
      await page.screenshot({ path });
      await info.attach(`phone-accounts-${name}-${theme}`, { path, contentType: "image/png" });
    };
    const open = (view: string) => page.evaluate(view => document.dispatchEvent(new CustomEvent("environments:open", { detail: { view } })), view);
    const screen = page.locator(".exec-env");
    await open("environments");
    await expect(screen.getByRole("list", { name: /Accounts in the order/ }).locator("> li")).toHaveCount(3);
    await shoot("list");

    // From which phone it came.
    await screen.getByRole("button", { name: /^Details for / }).last().click();
    await expect(screen.locator("[data-added-on-phone]")).toContainText("Added from the phone \u201cMy phone\u201d");
    await screen.locator("[data-added-on-phone]").scrollIntoViewIfNeeded();
    await shoot("details");

    await open("add");
    await expect(screen.getByRole("heading", { level: 1, name: "Add account" })).toBeVisible();
    await shoot("add");
    await screen.getByRole("button", { name: /ChatGPT/ }).first().click();
    await expect(screen.getByRole("button", { name: "Start sign-in" })).toBeVisible();
    await shoot("add-chatgpt");
    await screen.getByRole("button", { name: "Start sign-in" }).click();
    await expect.poll(() => sent.filter(message => message.kind === "add_pool_account").map(({ tool }) => tool)).toEqual(["codex"]);

    send({ kind: "pool_account_login_started", login_id: "l1", account_id: "codex" });
    send({ kind: "pool_account_login_output", login_id: "l1",
      data_base64: base64("Open this link in your browser and sign in\r\nhttps://auth.openai.com/codex/device\r\n\r\nEnter this one-time code\r\nABCD-12345\r\n") });
    const dialog = page.locator(".exec-env__login-dialog");
    await expect(dialog.locator("[data-sign-in-page]")).toHaveAttribute("href", "https://auth.openai.com/codex/device");
    await expect(dialog.locator("[data-sign-in-code]")).toHaveText("ABCD-12345");
    await expect(dialog.locator("[data-account-login-terminal]"), "no terminal on a phone").toHaveCount(0);
    await expect(dialog.getByText("Open the sign-in page, sign in and enter the code below there.")).toBeInViewport({ ratio: 0.99 });
    await expect(dialog.locator("[data-sign-in-page]")).toBeInViewport({ ratio: 0.99 });
    await expect(dialog.locator("[data-sign-in-code]")).toBeInViewport({ ratio: 0.99 });
    await shoot("sign-in");

    await dialog.getByRole("textbox", { name: /Code or answer/ }).fill("2");
    await dialog.getByRole("button", { name: "Send", exact: true }).click();
    await expect.poll(() => sent.filter(message => message.kind === "pool_account_login_input").map(({ data }) => data)).toEqual(["2", "\r"]);
    send({ kind: "pool_account_login_finished", login_id: "l1" });
    await expect(dialog.getByRole("button", { name: "Done", exact: true })).toBeVisible();
    await expect(dialog.getByRole("textbox")).toHaveCount(0);
    await expect(dialog.getByRole("status")).toHaveText("Signed in");
    await expect(dialog.locator("[data-sign-in-page], [data-sign-in-code]"), "nothing is left to press but Done").toHaveCount(0);
    await shoot("signed-in");
    expect(errors).toEqual([]);
  });
}
