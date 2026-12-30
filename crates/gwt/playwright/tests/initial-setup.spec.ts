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
    // Linux: gwt has nowhere to keep the key of its GitHub App.
    const noStore = location.search.includes("nostore=1");
    const missing = (id: string, reason: string, more = {}) => ({ id, state: "missing", reason, ...more });
    const found = !bare ? checks : [
      missing("claude", "not_installed", { tool: tool("Claude Code", { install: { command: "npm install -g @anthropic-ai/claude-code", source: "npm" } }) }),
      missing("codex", "not_signed_in", { tool: tool("Codex", { api_key: { service: "OpenAI" } }) }),
      checks[2], missing("github", "not_signed_in"), missing("git", "identity_needed"),
      missing("python", "not_installed", { versions: "Python 3.10 to 3.14", install_command: "brew install python@3.13",
        found: ["/usr/bin/python3 is Python 3.9.6"] }),
    ];
    const view = (crew: any, needs_setup: boolean) => ({ kind: "first_run_setup", view: {
      tools: [{ name: "Claude Code", tool: "claude", installed: true }], members: [], pm: null, needs_setup, name_max_chars: 40, crew,
    } });
    const environment = (id: string, account_id: string, via_tool: string, via_tool_name: string, name: string, kind = "set") => ({
      id, name, kind, account_id, account_name: name, via_tool, via_tool_name, runtime: {}, tool_installed: true, projects: [] });
    const account = (id: string, tool: string, tool_name: string, service_name: string, more = {}) => ({
      id, tool, name: id, tool_name, service_name, sign_in: "signed_in", ...more });
    // Keys of other companies, for the pages that ask for them.
    const withCompanies = location.search.includes("companies=1");
    // The one Google account of Antigravity CLI, signed in from gwt or outside.
    const foundGoogle = location.search.includes("google=found");
    const withGoogle = foundGoogle || location.search.includes("google=1");
    const companyKey = (id: string, name: string, product: string, more = {}) => ({
      id: `key:${id}`, name: `${name} key`, address: "", company: { id, name, product, tools: [] },
      tools: [{ tool: "claude", name: "Claude Code", installed: true }, { tool: "codex", name: "Codex", installed: true }], ...more });
    const environments = {
      model_choices: {}, active_sessions: withGoogle ? [{ id: "s1", title: "Sort the shelves by color", execution_account: { account_id: "agy" }, account_switches: [] }] : [], agent_priorities: {}, windows_shell_supported: false, tools_without_hooks: ["gh"],
      accounts: [account("claude", "claude", "Claude Code", "Claude", { email: "dev@example.com" }),
        account("claude-2", "claude", "Claude Code", "Claude", { email: "team@example.com", sign_in: "signed_out" }),
        account("codex", "codex", "Codex", "ChatGPT", { email: "dev@example.com", given_name: "Night work" }),
        account("claude-3", "claude", "Claude Code", "Claude", { key_end: "4f2a" }),
        ...(withGoogle ? [account("agy", "agy", "Antigravity CLI", "Google", { email: "dev@example.com",
          delete_blocked_reason: "This is the tool's own sign-in. Sign out in the tool itself to remove it." })] : [])],
      account_order: ["claude", "codex", "claude-2", "claude-3", "local:1", ...(withGoogle ? ["agy"] : []), ...(withCompanies ? ["key:zai", "key:deepseek"] : [])],
      accounts_found: foundGoogle ? ["agy"] : [],
      accounts_off: ["claude-3", ...(foundGoogle ? ["agy"] : []), ...(withCompanies ? ["key:deepseek"] : [])],
      model_servers: [{ id: "local:1", name: "192.168.0.20:1234", address: "http://192.168.0.20:1234", key_end: "9c1d", model: "qwen3-coder",
        models: ["qwen3-coder", "gpt-oss"], tools: [{ tool: "claude", name: "Claude Code", installed: true }, { tool: "qwen", name: "Qwen Code", installed: false }] },
        ...(withCompanies ? [companyKey("zai", "Z.ai", "GLM", { key_end: "77aa", model: "glm-5.4", models: ["glm-5.4", "glm-5.3"], starts_with: ["glm-5.4"] }),
          companyKey("deepseek", "DeepSeek", "DeepSeek", { key_end: "0b2e", model: "deepseek-v4.1-flash", models: ["deepseek-v4.1-flash"], starts_with: ["deepseek-v4.1-flash"] })] : [])],
      environments: [environment("claude", "claude", "claude", "Claude Code", "Claude Code"), environment("codex", "codex", "codex", "Codex", "Codex"),
        ...(withGoogle ? [environment("agy", "agy", "agy", "Antigravity CLI", "Antigravity CLI 1")] : []),
        environment("codex:hermes", "codex", "hermes", "Hermes Agent", "ChatGPT (Hermes Agent)", "via")],
      pm: { saved: true, entries: ["claude", "codex", "codex:hermes"].map(environment_id => ({ environment_id })), available: [] },
      other_companies: [["zai", "Z.ai", "GLM"], ["deepseek", "DeepSeek", "DeepSeek"], ["moonshot", "Moonshot AI", "Kimi"]].map(([id, name, product]) => ({ id, name, product,
        tools: [{ tool: "claude", name: "Claude Code", installed: true }, { tool: "codex", name: "Codex", installed: true }] })),
      pool_providers: [{ tool: "claude", tool_name: "Claude Code", service_name: "Claude", api_key: { service: "Anthropic" } },
        { tool: "codex", tool_name: "Codex", service_name: "ChatGPT", api_key: { service: "OpenAI" } },
        { tool: "gh", tool_name: "GitHub Copilot", service_name: "GitHub Copilot" },
        { tool: "agy", tool_name: "Antigravity CLI", service_name: "Google", ...(withGoogle
          ? { one_account_here: true, blocked_reason: "Antigravity CLI keeps one account at a time. Open Google in the list to sign in with another." }
          : { blocked_reason: "This tool is not installed. Install it first." }) }],
      via_options: [{ account_id: "claude", via_tool: "hermes", via_tool_name: "Hermes Agent", blocked_reason: "A Claude plan works only in Claude Code." }],
      project_accounts: [
        { project_key: "0123456789abcdef", title: "library-desk", same: true, takes_later: true, accounts: ["claude", "codex", "claude-2", "claude-3"] },
        { project_key: "123456789abcdef0", title: "client-work", same: false, takes_later: false, accounts: ["codex"] },
        { project_key: "23456789abcdef01", title: "garden-notes", same: false, takes_later: false, accounts: ["claude", "codex"] }],
    };
    const plan = (command: string, source: string) => ({ command, source, may_edit_shell_startup: source !== "npm" });
    const supported = (id: string, name: string, more = {}) => ({ id, name, installed: false, update_available: false, up_to_date: false, ...more });
    const tools = { kind: "supported_agent_list", auto_update: false, maintenance_pending: false, agents: [
      supported("claude", "Claude Code", { installed: true, installed_version: "2.1.3", available_version: "2.1.3", up_to_date: true }),
      supported("codex", "Codex", { installed: true, installed_version: "0.164.0", available_version: "0.165.0", update_available: true }),
      supported("grok", "Grok Build", { install: plan("npm install -g @xai-official/grok", "npm") }),
      supported("agy", "Antigravity CLI", { install: plan("curl -fsSL https://antigravity.google/cli/install.sh | bash", "antigravity.google") }),
      supported("gh", "GitHub Copilot", { installed: true, installed_version: "1.0.4", update_check_error: "The npm registry did not answer." }),
      supported("muse", "Muse Code", { install: plan("curl -fsSL https://dev.meta.ai/install.sh | bash", "dev.meta.ai") }),
      supported("qwen", "Qwen Code", { install: plan("npm install -g @qwen-code/qwen-code", "npm"), needs_node: true }),
      supported("zcode", "ZCode", { install_page: "https://zcode.z.ai/en/docs/install" }),
    ] };
    const quota = (kind: string, used_percent: number) => ({ kind, used_percent, resets_at: "2030-01-02T03:00:00Z" });
    const usage = { kind: "provider_usage", sessions: [], providers: [
      { provider: "claude_code", display_name: "Claude Code", short_label: "CC", default_account_id: "claude" },
      { provider: "codex", display_name: "Codex", short_label: "CX", default_account_id: "codex" },
      ...(withGoogle ? [{ provider: "antigravity", display_name: "Antigravity CLI", short_label: "AG", default_account_id: "agy" }] : []),
      ...(withCompanies ? [{ provider: "zai", display_name: "Z.ai GLM", short_label: "ZA", default_account_id: "key:zai" }] : []),
    ], accounts: [
      { provider: "claude_code", pool_account_id: "claude", state: { kind: "ok" }, windows: [quota("five_hour", 12), quota("weekly", 58)] },
      { provider: "codex", pool_account_id: "codex", state: { kind: "ok" }, windows: [quota("weekly", 34)] },
      ...(withGoogle ? [{ provider: "antigravity", pool_account_id: "agy", account_label: "dev@example.com", state: { kind: "ok" }, windows: [quota("weekly", 27)] }] : []),
      ...(withCompanies ? [{ provider: "zai", pool_account_id: "key:zai", account_label: "API key ••••77aa", plan: "pro", state: { kind: "ok" }, windows: [quota("five_hour", 100), quota("weekly", 41)], limit_reached: true }] : []),
    ] };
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
        if (message.kind === "get_execution_environments") {
          this.reply(usage);
          this.reply({ kind: "execution_environments", view: environments });
        }
        if (message.kind === "list_supported_agents") this.reply(tools);
        if (message.kind === "maintain_supported_agent") {
          this.reply({ kind: "supported_agent_maintenance", agent_id: message.agent_id, pending: true, message: "Agent maintenance is in progress." });
          setTimeout(() => this.reply({ kind: "supported_agent_maintenance", agent_id: message.agent_id, pending: false, success: false,
            message: "npm could not write to its folder. Check its permissions, then try again." }), 50);
        }
        if (message.kind === "sign_in_pool_account") {
          this.reply({ kind: "pool_account_login_started", login_id: "l1", account_id: message.account_id });
          this.reply({ kind: "pool_account_login_output", login_id: "l1", data_base64: btoa("Open this link to sign in:\r\n\r\nEnter the authorization code: ") });
        }
        if (message.kind === "set_account_order") {
          environments.account_order = message.account_ids;
          this.reply({ kind: "execution_environments", view: { ...environments } });
        }
        if (message.kind === "model_server" && message.action.kind === "look") {
          const { address = "", company } = message.action;
          this.reply({ kind: "model_server_look", address, company, look: { sends_in_clear: false,
            ...(company ? { models: ["glm-5.4", "glm-5.3"], starts_with: ["glm-5.4"], tools: environments.other_companies[0].tools }
              : { models: ["qwen3-coder", "gpt-oss"], tools: environments.model_servers[0].tools }) } });
        }
        if (message.kind === "get_setup_checks") this.reply({ kind: "setup_checks", checks: found, can_continue: !bare });
        if (message.kind === "github_apps") this.reply({ kind: "github_apps", view: {
          repository: "", identity: { kind: "login" }, others: [], leftovers: [],
          ...(noStore && { unavailable: "This computer has no credential store that gwt can use, so gwt's GitHub App cannot be used here." }),
          mine: { repository: "", missing_permissions: [], installed_on: [], used_by: [], ...(bare || noStore ? { account: "", status: "not_created" }
            : { account: "example-dev", status: "created", record_id: "a1", name: "gwt-example-dev", bot_login: "gwt-example-dev[bot]" }) },
        } });
        if (message.kind === "find_project_folders") this.reply({ kind: "project_folders", folders: [
          { name: "recipe-box", path: "/home/dev/Workspace/recipe-box", updated_at: new Date(Date.now() - 2 * 864e5).toISOString() },
          { name: "a-folder-with-a-very-long-name-that-has-to-wrap-on-a-phone", path: "/home/dev/Workspace/a-folder-with-a-very-long-name-that-has-to-wrap-on-a-phone" },
          { name: "garden-log", path: "/home/dev/Workspace/garden-log", project_key: "fedcba9876543210" },
        ] });
        if (message.kind === "get_machine_settings") this.reply({ kind: "machine_settings", projects_folder: "/home/dev/Workspace" });
        if (message.kind === "start_first_run_setup") this.reply(view({ ...message.crew, created: true }, false));
        if (message.kind === "inspect_project" && message.path?.endsWith("haiku-note")) {
          this.reply({ kind: "project_inspected", request_id: message.request_id, inspection: { instructions: [], folder: { shape: "no_git", first_record: {
            files: 14, more_left_out: 0, left_out: [{ path: ".env", why: "secret" }, { path: "photos/scan-of-the-first-notebook.tiff", why: "large" }, { path: "node_modules/", why: "made_again" }],
          } } } });
        } else if (message.kind === "put_under_git") {
          this.reply({ kind: "project_inspected", request_id: message.request_id, inspection: { instructions: [], base_branch: "main",
            ...(message.github_name && { repository: `example/${message.github_name}`, can_write: true, required_checks: 0, issues: { open: 0, more: false, outside: 0, unconfirmed: 0 } }),
            folder: { shape: "checkout", uncommitted: 0, space: { needed_bytes: 4e8, free_bytes: 182e9 } } } });
        } else if (message.path?.endsWith("recipe-box")) {
          // Stays at the second step, for its picture.
          this.reply({ kind: "project_inspection_step", request_id: message.request_id, step: "branches" });
        } else if (message.kind === "inspect_project") {
          this.reply({ kind: "project_inspected", request_id: message.request_id, clone_parent: "/home/dev/Workspace", inspection: {
            repository: "example/library-desk", can_write: true, base_branch: message.base_branch ?? "main", branches: ["main", "release/next"], required_checks: 2, force_push_refused: true,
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

  test("AC-033: a computer that cannot use the App starts without it", async ({ page }, info) => {
    await openHub(page, info, "?nostore=1");
    const setup = page.locator("[data-initial-setup]");
    const app = setup.locator('[data-setup-check="github-app"]');
    await expect(app).toHaveAttribute("data-state", "skipped");
    await expect(app).toContainText("gwt writes with your own login.");
    await expect(app.getByRole("button")).toHaveCount(0);
    await expect(setup.getByRole("button", { name: "Start" })).toBeEnabled();
    await picture(page, info, "setup-without-app");
  });

  test("AC-027: what is still needed stands on top, in order", async ({ page }, info) => {
    await openHub(page, info, "?bare=1");
    const setup = page.locator("[data-initial-setup]");
    await expect(setup.getByText("4 left: Git, GitHub, gwt's GitHub App and a tool with an account.")).toBeVisible();
    await expect(setup.getByRole("button", { name: "Sign in: GitHub" })).toBeDisabled();
    await expect(setup.getByRole("button", { name: "Create: gwt's GitHub App" })).toBeDisabled();
    // setup-prerequisites-discoverability FR-007: only searching needs Python.
    const python = setup.locator('[data-setup-part="optional"]');
    await expect(python).toContainText("You can start without it");
    await expect(python).toContainText("Needs Python 3.10 to 3.14.");
    await expect(python.getByText("brew install python@3.13")).toBeVisible();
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
    // bug-report-sheet FR-014.
    await expect(open.locator('[data-open-row="auto"]')).toContainText("Anyone can read them on GitHub.");
    await picture(page, info, "open-confirm");
    await expect(open.getByRole("button", { name: "Start" })).toBeEnabled();

    // workspace-initialization FR-070: another branch is looked at before Start.
    const base = open.getByRole("combobox", { name: "Starts from" });
    await base.selectOption("release/next");
    await expect(base).toHaveValue("release/next");
    await expect(open.getByRole("button", { name: "Start" })).toBeEnabled();

    // tools-and-accounts FR-032: which accounts it uses, before it opens.
    const accounts = open.locator('[data-open-row="accounts"]');
    await expect(accounts).toContainText("Same as this computer · 2 accounts");
    await accounts.getByRole("button", { name: "Change: Accounts" }).click();
    await accounts.getByRole("radio", { name: /^Choose for this project/ }).check();
    await accounts.getByRole("checkbox", { name: /Night work/ }).uncheck();
    await expect(accounts.getByRole("checkbox", { name: /Anthropic Claude dev@example\.com/ })).toBeChecked();
    await picture(page, info, "open-accounts");
    // The reason beside a name never breaks the name inside a word.
    const size = page.viewportSize()!;
    await page.setViewportSize({ width: 360, height: 800 });
    for (const product of await accounts.locator("[data-account] b").all()) {
      expect(await product.evaluate(node => node.getClientRects().length), "the name stays on one line").toBe(1);
    }
    await page.setViewportSize(size);
    await open.getByRole("button", { name: "Start" }).click();
    // FR-050.
    await expect(open.locator('[data-open-steps] [aria-current="step"]')).toContainText("Copy the repository to this computer");
    await picture(page, info, "open-starting");
    const started = await page.evaluate(() => (window as any).__sent.findLast((message: any) => message.kind === "clone_project_start"));
    expect(started.accounts).toEqual(["claude", "claude-2"]);
    expect(started.base_branch).toBe("release/next");
  });

  test("FR-049 and FR-050: a folder is picked from a list, and the step it is at shows", async ({ page }, info) => {
    await openHub(page, info, "?view=open&from=folder", false);
    const open = page.locator("[data-open-project]");
    await expect(open.getByRole("button", { name: /garden-log.*On this computer/ })).toBeVisible();
    await picture(page, info, "open-folders");
    await open.getByRole("button", { name: /recipe-box/ }).click();
    await expect(open.locator('[data-open-steps] [aria-current="step"]')).toContainText("Read the branches");
    await picture(page, info, "open-looking");
    await open.getByRole("button", { name: "Cancel" }).click();
    await expect(open.locator("[data-open-results] li")).toHaveCount(3);
  });

  // workspace-initialization FR-058 and AC-058.
  test("FR-031: a folder without Git is kept where the person chooses", async ({ page }, info) => {
    await openHub(page, info, "?view=open&from=folder", false);
    const open = page.locator("[data-open-project]");
    await open.getByRole("textbox").fill("/home/dev/haiku-note");
    await open.getByRole("textbox").press("Enter");
    await expect(open.getByRole("heading", { name: "haiku-note is not under Git yet" })).toBeVisible();
    await expect(open.getByText("It may hold a password or a key")).toBeVisible();
    await picture(page, info, "open-no-git");
    await open.getByRole("radio", { name: /^Only on this computer/ }).check();
    await expect(open.getByRole("textbox")).toHaveCount(0);
    await open.getByRole("radio", { name: /^Also on GitHub/ }).check();
    await expect(open.getByRole("textbox", { name: "Name on GitHub" })).toHaveValue("haiku-note");
    await open.getByRole("button", { name: "Create and continue" }).click();
    await expect(open.getByRole("heading", { name: "haiku-note is ready to start" })).toBeVisible();
    const sent = await page.evaluate(() => (window as any).__sent.filter((message: any) => message.kind === "put_under_git"));
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ path: "/home/dev/haiku-note", github_name: "haiku-note" });
  });
});

test.describe("Agents and accounts of this computer", () => {
  test("tools-and-accounts FR-020: every account in the order of use, one row each", async ({ page }, info) => {
    await openHub(page, info, "?view=environments", false);
    await expect(page.getByRole("heading", { level: 1, name: "Accounts", exact: true })).toBeVisible();
    const rows = page.locator("[data-account]");
    const order = () => rows.evaluateAll(items => items.map(item => (item as HTMLElement).dataset.account));
    await expect.poll(order).toEqual(["claude", "codex", "claude-2", "claude-3", "local:1"]);
    await picture(page, info, "accounts-list");
    expect(await rows.evaluateAll(items => items.flatMap(item => [...item.querySelectorAll(".op-usage-win")])
      .filter(item => item.scrollWidth > item.clientWidth).length), "the usage stays inside its row on a phone").toBe(0);

    // The row itself moves, with its buttons or by its handle.
    await rows.nth(2).getByRole("button", { name: "Use Claude team@example.com earlier" }).click();
    await expect.poll(order).toEqual(["claude", "claude-2", "codex", "claude-3", "local:1"]);
    await expect.poll(() => rows.evaluateAll(items => items.some(item => item.getAnimations().length > 0))).toBe(false);
    // The press on the third row can have scrolled the first one away.
    await rows.nth(0).evaluate(row => row.scrollIntoView({ block: "center" }));
    const handle = await rows.nth(0).locator(".gwt-account__grip").boundingBox();
    const below = await rows.nth(1).boundingBox();
    await page.mouse.move(handle!.x + handle!.width / 2, handle!.y + handle!.height / 2);
    await page.mouse.down();
    await page.mouse.move(handle!.x + handle!.width / 2, below!.y + below!.height * 0.9, { steps: 6 });
    await page.mouse.up();
    await expect.poll(order).toEqual(["claude-2", "claude", "codex", "claude-3", "local:1"]);
  });

  test("tools-and-accounts FR-005: an account is added as a plan, an API key or a local model", async ({ page }, info) => {
    await openHub(page, info, "?view=environments", false);
    await page.getByRole("button", { name: "Add account", exact: true }).click();
    await expect(page.locator('[data-maker="agy"]')).toBeDisabled();
    await picture(page, info, "accounts-add");
    await page.locator('[data-maker="gh"]').click();
    await expect(page.getByText("gwt cannot stop a forbidden command in this tool.")).toBeVisible();
    await page.getByRole("button", { name: "← Choose another" }).click();
    await page.locator('[data-maker="claude"]').click();
    await page.getByRole("button", { name: "API key", exact: true }).click();
    await expect(page.getByText("gwt uses this account by itself, also when your other accounts reach their limits.")).toBeVisible();
    await picture(page, info, "accounts-add-api-key");
    await page.getByRole("button", { name: "← Choose another" }).click();
    await page.locator('[data-maker="local"]').click();
    await page.getByLabel("Address", { exact: true }).fill("http://localhost:11434");
    await page.getByRole("button", { name: "Check the connection" }).click();
    await page.getByLabel("Model").selectOption("gpt-oss");
    await picture(page, info, "accounts-add-local-model");
    // FR-034: gwt knows the address of another company.
    await page.getByRole("button", { name: "← Choose another" }).click();
    await page.locator('[data-maker="company:zai"]').click();
    await expect(page.getByRole("heading", { level: 1, name: "Add a Z.ai GLM account" })).toBeVisible();
    await page.getByLabel("Z.ai API key").fill("fixture-key");
    await page.getByRole("button", { name: "Check the key" }).click();
    await page.getByLabel("Model when you start an agent yourself").selectOption("glm-5.4");
    await expect(page.getByText("Z.ai accepts this key")).toBeVisible();
    // FR-043 and FR-046: that gwt uses it, with which model, and where the work goes.
    await expect(page.getByText(/gwt uses this account by itself, also when/)).toBeVisible();
    await expect(page.getByText(/by itself uses glm-5\.4, .*goes to Z\.ai\./)).toBeVisible();
    await picture(page, info, "accounts-add-other-company");
    await page.getByRole("button", { name: "Add", exact: true }).click();
    await expect.poll(() => page.evaluate(() => (window as any).__sent.findLast((message: any) => message.kind === "model_server").action))
      .toEqual({ kind: "add", company: "zai", model: "glm-5.4", key: "fixture-key" });
  });

  test("tools-and-accounts FR-048: another Google account takes the place of the first", async ({ page }, info) => {
    await openHub(page, info, "?view=environments&google=1", false);
    await page.locator('[data-account="agy"] .gwt-env__open').click();
    await picture(page, info, "account-google");
    await page.getByRole("button", { name: "Sign in with another account" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toContainText("gwt signs out dev@example.com first");
    await expect(dialog).toContainText("Sort the shelves by color");
    await picture(page, info, "account-google-replace");
    await dialog.getByRole("button", { name: "Sign out and sign in" }).click();
    await expect(page.getByRole("dialog")).toContainText("choose your plan by its number");
  });

  test("tools-and-accounts FR-051: a Google account from outside gwt starts off", async ({ page }, info) => {
    await openHub(page, info, "?view=environments&google=found", false);
    const row = page.locator('[data-account="agy"]');
    await expect(row).toContainText("Signed in outside gwt, so gwt uses it only after you turn it on");
    await expect(row.getByRole("switch")).not.toBeChecked();
    await picture(page, info, "account-google-found");
  });

  test("tools-and-accounts FR-042: the keys of other companies stand in the order of use", async ({ page }, info) => {
    await openHub(page, info, "?view=environments&companies=1", false);
    const row = (id: string) => page.locator(`[data-account="key:${id}"]`);
    await expect(row("zai")).toContainText("Limit reached");
    await expect(row("zai").getByRole("switch")).toBeChecked();
    await expect(row("deepseek")).toContainText("API key ••••0b2e");
    await expect(row("deepseek").getByRole("switch")).not.toBeChecked();
    await picture(page, info, "accounts-companies");
    await row("zai").locator(".gwt-env__open").click();
    await expect(page.getByRole("region", { name: "Usage and limits" })).toBeVisible();
    await picture(page, info, "accounts-company-detail");
  });

  test("tools-and-accounts FR-018: an account and a local model have their own details", async ({ page }, info) => {
    await openHub(page, info, "?view=environments", false);
    await page.locator('[data-account="codex"] .gwt-env__open').click();
    await expect(page.getByRole("heading", { level: 1, name: "OpenAI ChatGPT" })).toBeVisible();
    await picture(page, info, "accounts-detail");
    await page.getByRole("button", { name: "← Accounts" }).click();
    await page.locator('[data-account="local:1"] .gwt-env__open').click();
    await expect(page.getByRole("button", { name: "Read the list again" })).toBeVisible();
    await picture(page, info, "accounts-local-model");
  });

  test("tools-and-accounts FR-028: a tool is a row with its name and its buttons", async ({ page }, info) => {
    await openHub(page, info, "?view=environments", false);
    await page.getByRole("button", { name: "Tools section" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Tools", exact: true })).toBeVisible();
    const list = page.getByRole("list", { name: "Tools", exact: true });
    const row = (id: string) => list.locator(`[data-setup-check="${id}"]`);
    await expect(list.locator("[data-setup-check]")).toHaveCount(8);
    await list.getByRole("button", { name: "4 accounts: Claude Code" }).click();
    await expect(row("claude").getByRole("button", { name: "dev@example.com" })).toBeVisible();
    await picture(page, info, "tools-list");

    // What installing does comes first; a failure stays on its own row.
    const started = () => page.evaluate(() => (window as any).__sent.filter((message: any) => message.kind === "maintain_supported_agent"));
    await list.getByRole("button", { name: "Install: Qwen Code" }).click();
    await expect(row("qwen")).toContainText("It needs Node.js");
    await list.getByRole("button", { name: "Install: Grok Build" }).click();
    await expect(row("grok")).toContainText("npm install -g @xai-official/grok");
    expect(await started()).toEqual([]);
    await picture(page, info, "tools-install");
    await list.getByRole("button", { name: "Install now: Grok Build" }).click();
    await expect(row("grok").getByRole("alert")).toContainText("npm could not write to its folder.");
    await expect(list.getByRole("alert")).toHaveCount(1);
    expect(await started()).toEqual([{ kind: "maintain_supported_agent", agent_id: "grok", action: "install" }]);
    await picture(page, info, "tools-install-failed");

    await page.getByRole("button", { name: "Details for GitHub Copilot" }).click();
    await expect(page.getByText("The npm registry did not answer.")).toBeVisible();
    await expect(page.getByText("Up to date")).toHaveCount(0);
    await page.getByRole("button", { name: "← Tools" }).click();
    await page.getByRole("button", { name: "Details for Codex" }).click();
    await expect(page.getByRole("region", { name: "Accounts it uses" })).toContainText("Night work");
    await picture(page, info, "tools-detail");
    await page.getByRole("button", { name: "Add account", exact: true }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Add an OpenAI ChatGPT account" })).toBeVisible();
  });
});
