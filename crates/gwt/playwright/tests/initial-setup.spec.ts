/* first-run-setup FR-024 to FR-043 — the first setup on one screen
 * and opening a project, in a real browser with a deterministic backend.
 * Each screen is pictured at the four widths the mock was agreed at. */
import { expect, test, type Page, type TestInfo } from "@playwright/test";
import { HUB_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

const WIDTHS = [1440, 1024, 390, 360];

async function openHub(page: Page, info: TestInfo, search = "", needsSetup = true) {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(({ theme, needsSetup }) => {
    localStorage.setItem("gwt:ui:theme", theme);
    const sent: any[] = [];
    (window as any).__sent = sent;
    const tool = (name: string, more = {}) => ({ name, sign_in: "terminal", runs_work: true, ...more });
    const checks = [
      { id: "claude", state: "ready", account: "dev@example.com",
        tool: tool("Claude Code", { accounts: ["dev@example.com", "team@example.com"], add_account: "new" }) },
      { id: "codex", state: "missing", reason: "not_signed_in", tool: tool("Codex", { api_key: { service: "OpenAI" } }) },
      { id: "hermes", state: "missing", reason: "not_installed", tool: tool("Hermes Agent", { install: {
        command: "curl -fsSL https://hermesagent.com/install.sh | bash -s -- --non-interactive",
        source: "hermesagent.com", also_installs: "Python and Node.js", may_edit_shell_startup: true } }) },
      { id: "github", state: "ready", account: "example-dev" },
      { id: "git", state: "ready", account: "Example", email: "dev@example.com" },
    ];
    // A computer with nothing yet, for the pages that ask for it.
    const bare = location.search.includes("bare=1");
    const missing = (id: string, reason: string, more = {}) => ({ id, state: "missing", reason, ...more });
    const found = !bare ? checks : [
      missing("claude", "not_installed", { tool: tool("Claude Code", { install: { command: "npm install -g @anthropic-ai/claude-code", source: "npm" } }) }),
      missing("codex", "not_signed_in", { tool: tool("Codex", { api_key: { service: "OpenAI" } }) }),
      checks[2], missing("github", "not_signed_in"), missing("git", "identity_needed"),
    ];
    const view = (crew: any, needs_setup: boolean) => ({ kind: "first_run_setup", view: {
      tools: [{ name: "Claude Code", tool: "claude", installed: true }], members: [], pm: null, needs_setup, name_max_chars: 40, crew,
    } });
    const environment = (id: string, account_id: string, via_tool: string, via_tool_name: string, name: string, kind = "set") => ({
      id, name, kind, account_id, account_name: name, via_tool, via_tool_name, runtime: {}, tool_installed: true, projects: [] });
    const account = (id: string, tool: string, name: string, tool_name: string, service_name: string) => ({ id, tool, name, tool_name, service_name, sign_in: "signed_in" });
    const environments = {
      model_choices: {}, active_sessions: [], agent_priorities: {}, windows_shell_supported: false, tools_without_hooks: ["gh"],
      accounts: [account("claude", "claude", "Claude Code 1", "Claude Code", "Claude"), account("claude-2", "claude", "Claude Code 2", "Claude Code", "Claude"),
        account("codex", "codex", "Codex 1", "Codex", "ChatGPT")],
      environments: [environment("claude", "claude", "claude", "Claude Code", "Claude Code"), environment("codex", "codex", "codex", "Codex", "Codex"),
        environment("codex:hermes", "codex", "hermes", "Hermes Agent", "ChatGPT (Hermes Agent)", "via")],
      pm: { saved: true, entries: ["claude", "codex", "codex:hermes"].map(environment_id => ({ environment_id })), available: [] },
      pool_providers: [{ tool: "claude", tool_name: "Claude Code", service_name: "Claude" }, { tool: "codex", tool_name: "Codex", service_name: "ChatGPT" },
        { tool: "gh", tool_name: "GitHub Copilot", service_name: "GitHub Copilot" }],
      via_options: [{ account_id: "claude", via_tool: "hermes", via_tool_name: "Hermes Agent", blocked_reason: "A Claude plan works only in Claude Code." }],
    };
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      constructor() {
        super();
        setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }, 0);
      }
      reply(event: unknown) {
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) })), 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        sent.push(message);
        if (message.kind === "frontend_ready") this.reply({ kind: "hub_state", hub: { app_version: "9.9.9", projects: [], recent_projects: [] } });
        if (message.kind === "get_first_run_setup") this.reply(view({ created: !needsSetup, pm: { member_id: "p", name: "Mio" },
          agents: [{ member_id: "a", name: "Ren", issues: [7] }, { member_id: "b", name: "Sora", speed: "fast" }] }, needsSetup));
        if (message.kind === "get_execution_environments") this.reply({ kind: "execution_environments", view: environments });
        if (message.kind === "get_setup_checks") this.reply({ kind: "setup_checks", checks: found, can_continue: !bare });
        if (message.kind === "github_apps") this.reply({ kind: "github_apps", view: {
          repository: "", identity: { kind: "login" }, others: [], leftovers: [],
          mine: { repository: "", missing_permissions: [], installed_on: [], used_by: [], ...(bare ? { account: "", status: "not_created" }
            : { account: "example-dev", status: "created", record_id: "a1", name: "gwt-example-dev", bot_login: "gwt-example-dev[bot]" }) },
        } });
        if (message.kind === "get_machine_settings") this.reply({ kind: "machine_settings", projects_folder: "/home/dev/Workspace" });
        if (message.kind === "start_first_run_setup") this.reply(view({ ...message.crew, created: true }, false));
        if (message.kind === "inspect_project") {
          this.reply({ kind: "project_inspected", request_id: message.request_id, clone_parent: "/home/dev/Workspace", inspection: {
            repository: "example/library-desk", can_write: true, base_branch: "main", required_checks: 2,
            issues: { open: 9, more: false, outside: 0, unconfirmed: 0 }, instructions: ["AGENTS.md"],
          } });
        }
      }
      close() { this.readyState = 3; }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, { theme, needsSetup });
  await installEmbeddedRoutes(page);
  await page.goto(`${HUB_URL}${search}`);
}

async function picture(page: Page, info: TestInfo, name: string) {
  for (const width of WIDTHS) {
    await page.setViewportSize({ width, height: 900 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
    const path = info.outputPath(`${name}-${width}.png`);
    await page.screenshot({ path, fullPage: true });
    await info.attach(`${name}-${width}`, { path, contentType: "image/png" });
  }
}

test.describe("The first setup", () => {
  test("AC-022: a ready machine reaches Home from one screen", async ({ page }, info) => {
    await openHub(page, info);
    const setup = page.locator("[data-initial-setup]");
    await expect(setup.getByRole("heading", { level: 3 })).toContainText(["Required", "Where projects go", "Tools"]);
    await expect(page.locator(".app-head")).toBeHidden();
    await expect(setup.getByText(/change files and run commands without asking/)).toBeVisible();
    // github-identity-separation FR-051: the App stands third.
    await expect(setup.locator("[data-github-app-setup=ready]")).toContainText("gwt-example-dev[bot]");
    await picture(page, info, "setup");
    // tools-and-accounts FR-009: a tool is its name and its accounts; the names come with a press.
    await setup.getByRole("button", { name: "2 accounts: Claude Code" }).click();
    await expect(setup.getByText("team@example.com")).toBeVisible();
    // tools-and-accounts FR-023: what an API key costs stands where it is chosen.
    await setup.getByRole("button", { name: "Add account: Codex" }).click();
    await expect(setup.getByText(/OpenAI bills you for what gwt uses with it/)).toBeVisible();
    // tools-and-accounts FR-012: what installing does comes before it starts.
    await setup.getByRole("button", { name: "Install: Hermes Agent" }).click();
    await expect(setup.getByText(/It also installs Python and Node\.js/)).toBeVisible();
    await expect(setup.getByRole("button", { name: "Install now: Hermes Agent" })).toBeVisible();
    await picture(page, info, "setup-tools");
    await setup.getByRole("group", { name: "How do you use Codex?" }).getByRole("button", { name: /API key/ }).click();
    await expect(setup.getByLabel("OpenAI API key")).toHaveAttribute("type", "password");
    await picture(page, info, "setup-api-key");
    // FR-042: a value is in force already; the form shows what is made inside.
    await expect(setup.locator("[data-projects-folder-path]")).toHaveText("/home/dev/Workspace");
    await setup.getByRole("button", { name: "Change: Where projects go" }).click();
    await expect(setup.getByLabel("Folder", { exact: true })).toHaveValue("/home/dev/Workspace");
    await picture(page, info, "setup-folder");
    const installs = await page.evaluate(() => (window as any).__sent.filter((message: any) => message.kind === "maintain_supported_agent"));
    expect(installs).toEqual([]);

    await setup.getByRole("button", { name: "Start" }).click();
    await expect(page.locator("[data-home]")).toBeVisible();
    await expect(page.locator(".app-head")).toBeVisible();
    const started = await page.evaluate(() => (window as any).__sent.filter((message: any) => message.kind === "start_first_run_setup"));
    expect(started).toEqual([{ kind: "start_first_run_setup", crew: { pm: { name: "Mio" }, agents: [{ name: "Ren" }, { name: "Sora", speed: "fast" }] } }]);
  });

  test("AC-027: what is still needed stands on top, in order", async ({ page }, info) => {
    await openHub(page, info, "?bare=1");
    const setup = page.locator("[data-initial-setup]");
    await expect(setup.getByText("4 left: Git, GitHub, gwt's GitHub App and a tool with an account.")).toBeVisible();
    await expect(setup.getByRole("button", { name: "Sign in: GitHub" })).toBeDisabled();
    await expect(setup.getByRole("button", { name: "Create: gwt's GitHub App" })).toBeDisabled();
    await expect(setup.getByRole("button", { name: "Start" })).toBeDisabled();
    await picture(page, info, "setup-bare");
  });
});

test.describe("Opening a project", () => {
  test("FR-024: a repository is looked into before anything starts", async ({ page }, info) => {
    await openHub(page, info, "?view=open&from=url", false);
    const open = page.locator("[data-open-project]");
    await picture(page, info, "open-pick");
    await open.getByRole("textbox").fill("https://github.com/example/library-desk");
    await open.getByRole("button", { name: "Look inside" }).click();
    await expect(open.getByRole("heading", { level: 2, name: "library-desk is ready to start" })).toBeVisible();
    await open.getByText("What gwt found").click();
    await picture(page, info, "open-confirm");
    await expect(open.getByRole("button", { name: "Start" })).toBeEnabled();
  });
});

test.describe("Agents and execution environments of this computer", () => {
  test("agents-and-environments FR-008: agents are changed outside a project", async ({ page }, info) => {
    await openHub(page, info, "?view=agents", false);
    await expect(page.locator("[data-crew-member]")).toHaveCount(3);
    await picture(page, info, "agents-list");
    await page.locator("[data-crew-member]").nth(1).getByRole("button").first().click();
    await expect(page.locator("[data-agent-editor]")).toBeVisible();
    await picture(page, info, "agents-edit");
  });

  test("agents-and-environments FR-001: one row for a tool and what it connects to", async ({ page }, info) => {
    await openHub(page, info, "?view=environments", false);
    await expect(page.getByRole("heading", { level: 1, name: "Execution environments" })).toBeVisible();
    await expect(page.getByText("Claude Code 2", { exact: true }).first()).toBeVisible();
    await picture(page, info, "environments-list");
    await page.getByRole("button", { name: "Add an execution environment" }).click();
    await expect(page.getByRole("radio", { name: /GitHub Copilot/ })).toBeVisible();
    await expect(page.getByText("gwt cannot stop a forbidden command in this tool.")).toBeVisible();
    await picture(page, info, "environments-add");
  });
});
