/** SPEC #1921 / Issue #5017: real detection, fixture installers and live PTY safety. */
import { expect, test, type Locator, type Page, type TestInfo } from "@playwright/test";
import { readdir, readFile, unlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import {
  acquireLiveGwtBackendLock,
  clearLiveLaunchWizard,
  gotoLiveGwt,
  openLiveGwtProject,
  sendLiveGwtEvent,
} from "./_helpers/live-gwt";

type Backend = { url: string; home: string; project: string; pid: number };
const BACKENDS: Record<string, Backend> = JSON.parse(process.env.GWT_L3_BACKENDS ?? "{}");
const MISSING_AGENT = process.env.GWT_L3_MISSING_AGENT ?? "agy";
const themeFor = (info: TestInfo) => info.project.name.endsWith("light") ? "light" : "dark";
const backendFor = (info: TestInfo): Backend => BACKENDS[themeFor(info)] ?? {
  url: process.env.GWT_PLAYWRIGHT_BASE_URL ?? "",
  home: process.env.GWT_PLAYWRIGHT_CHECK_HOME ?? "",
  project: process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? process.cwd(),
  pid: Number(process.env.GWT_PLAYWRIGHT_CHECK_PID),
};
const lines = async <T,>(path: string): Promise<T[]> => (await readFile(path, "utf8").catch(() => ""))
  .split("\n").filter(Boolean).map(line => JSON.parse(line));
// The screen Tools: a row is a name and its buttons; versions are one press away.
const rowOf = (tools: Locator, id: string) => tools.locator(`[data-setup-check="${id}"]`);
async function versions(tools: Locator, name: string) {
  await tools.getByRole("button", { name: `Details for ${name}`, exact: true }).click();
  const facts = tools.getByRole("region", { name: "Version" });
  await expect(facts).toBeVisible();
  const [version, updates] = await facts.locator("dd").allTextContents();
  await tools.getByRole("button", { name: "← Tools", exact: true }).click();
  await expect(tools.getByRole("heading", { level: 1, name: "Tools", exact: true })).toBeVisible();
  return { version, updates };
}
const alive = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };

async function cursor(page: Page): Promise<number> {
  return page.evaluate(() => (window as any).__gwtPlaywrightMessageSequence || 0);
}

async function maintenance(page: Page, after: number, id: string, success: boolean) {
  return (await page.waitForFunction(({ after, id, success }) => {
    return (window as any).__gwtPlaywrightMessages?.findLast((entry: any) =>
      entry.sequence > after && entry.payload.kind === "supported_agent_maintenance"
      && entry.payload.agent_id === id && !entry.payload.pending && entry.payload.success === success)?.payload;
  }, { after, id, success }, { timeout: 30_000 })).jsonValue();
}

async function catalog(page: Page, after = 0) {
  return (await page.waitForFunction(after => (window as any).__gwtPlaywrightMessages?.findLast((entry: any) =>
    entry.sequence > after && entry.payload.kind === "supported_agent_list")?.payload,
  after, { timeout: 30_000 })).jsonValue();
}

async function screenshot(settings: Locator, info: TestInfo, name: string) {
  const theme = themeFor(info);
  await test.step("records the real rendered Operator theme", async () => {
    await expect(settings.page().locator("html")).toHaveAttribute("data-theme", theme);
    await info.attach(`${name}-${theme}`, { body: await settings.screenshot(), contentType: "image/png" });
    if (process.env.GWT_L3_SCREENSHOT_DIR) await settings.screenshot({
      path: join(process.env.GWT_L3_SCREENSHOT_DIR, `${name}-${theme}.png`),
    });
  });
}

test.describe.serial("Tools (isolated live backend)", () => {
  test.skip((!process.env.GWT_PLAYWRIGHT_BASE_URL && !process.env.GWT_L3_BACKENDS)
    || !process.env.GWT_L3_AGENT_FIXTURES, "requires checkout/fresh HOME with version and installer fixtures");
  test.use({ viewport: { width: 1440, height: 1000 } });
  test.setTimeout(120_000);
  let errors: string[];
  let release: (() => Promise<void>) | undefined;
  let tools: Locator;

  test.beforeEach(async ({ page }, info) => {
    const backend = backendFor(info);
    errors = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    release = await acquireLiveGwtBackendLock(backend.url, info);
    await gotoLiveGwt(page, backend.url, { enableTestBridge: true });
    await openLiveGwtProject(page, backend.project);
    const migration = page.locator("#migration-modal.open");
    if (await migration.count()) {
      await migration.getByRole("button", { name: "Migrate", exact: true }).click();
      await expect(migration).toHaveCount(0, { timeout: 60_000 });
      backend.project = String(await (await page.waitForFunction(() =>
        (window as any).__gwtPlaywrightMessages?.findLast((entry: any) =>
          entry.payload.kind === "migration_done")?.payload.branch_worktree_path,
      )).jsonValue());
      await openLiveGwtProject(page, backend.project);
    }
    await page.evaluate(() => document.dispatchEvent(
      new CustomEvent("settings:open", { detail: { target: "supported-agents" } }),
    ));
    tools = page.locator(".exec-env");
    await expect(tools.getByRole("heading", { level: 1, name: "Tools", exact: true })).toBeVisible();
    const catalogAfter = await cursor(page);
    await sendLiveGwtEvent(page, { kind: "list_supported_agents" });
    const found = await catalog(page, catalogAfter);
    await expect(tools.locator("[data-setup-check]")).toHaveCount(found.agents.length);
    await expect(tools).toContainText("A tool that is running then is left alone. gwt never installs one by itself.");
  });

  test.afterEach(async ({ page }, info) => {
    try {
      await info.attach("supported-agents-live-evidence", { body: JSON.stringify({
        theme: themeFor(info), backend: backendFor(info), errors,
        messages: await page.evaluate(() => (window as any).__gwtPlaywrightMessages ?? []),
        npm: await lines(join(backendFor(info).home, "npm-argv.jsonl")),
        gh: await lines(join(backendFor(info).home, "gh-argv.jsonl")),
        curl: await lines(join(backendFor(info).home, "curl-argv.jsonl")),
        native_updates: await lines(join(backendFor(info).home, "native-update-argv.jsonl")),
        rejected: await lines(join(backendFor(info).home, "rejected-operations.jsonl")),
        metadata: await lines(join(backendFor(info).home, "metadata-events.jsonl")),
        providers: await lines(join(backendFor(info).home, "provider-argv.jsonl")),
      }, null, 2), contentType: "application/json" });
      expect(errors, "console and page errors across the complete live flow").toEqual([]);
    } finally { await release?.(); release = undefined; }
  });

  test("shows the full catalog and distinguishes unknown from uninstalled versions", async ({ page }, info) => {
    await expect(rowOf(tools, "claude").getByRole("button", { name: /^Update/ })).toHaveCount(0);
    expect(await versions(tools, "Claude Code")).toEqual({ version: "2.1.0",
      updates: expect.stringMatching(/native release channel cannot be verified/i) });
    await expect(rowOf(tools, "hermes").getByRole("button", { name: /^Update/ })).toHaveCount(0);
    expect((await versions(tools, "Hermes Agent")).updates).toMatch(/update channel and commit cannot be matched/i);
    const copilot = await versions(tools, "GitHub Copilot");
    expect(copilot.version).toBe("1.0.0");
    expect(copilot.updates).toMatch(/distribution cannot be verified.*built-in CLI or an extension/i);
    const unknown = await versions(tools, "Codex");
    expect(unknown.version).toBe("Not known");
    if (process.env.GWT_L3_BACKENDS) expect(unknown.updates).toMatch(/Fixture Codex metadata unavailable/);
    await expect(rowOf(tools, MISSING_AGENT)).toHaveAttribute("data-state", "missing");
    await expect(rowOf(tools, MISSING_AGENT).getByRole("button", { name: /^Details for/ })).toHaveCount(0);
    const state = await catalog(page);
    expect(state.agents.map((agent: any) => agent.id)).toEqual(expect.arrayContaining([
      "claude", "codex", "grok", "agy", "opencode", "openclaw", "hermes", "gh",
    ]));
    if (process.env.GWT_L3_BACKENDS) {
      const metadata = await lines<{ id: string; stage: string }>(join(backendFor(info).home, "metadata-events.jsonl"));
      const codexStarted = metadata.findIndex(event => event.id === "codex" && event.stage === "started");
      const openclawFinished = metadata.findIndex(event => event.id === "openclaw" && event.stage === "finished");
      expect(codexStarted, "Codex metadata begins in the concurrent catalog batch").toBeGreaterThanOrEqual(0);
      expect(openclawFinished, "OpenClaw completes after observing Codex start").toBeGreaterThan(codexStarted);
      expect(state.agents.find((agent: any) => agent.id === "claude").available_version).toBeNull();
      expect(state.agents.find((agent: any) => agent.id === "codex").update_check_error)
        .toContain("Fixture Codex metadata unavailable");
      expect(state.agents.find((agent: any) => agent.id === "grok").available_version).toBe("2.0.0");
      expect(state.agents.find((agent: any) => agent.id === "agy").available_version).toBe("1.3.5");
      expect(state.agents.find((agent: any) => agent.id === "gh").available_version).toBeNull();
    }
    await screenshot(tools, info, "supported-agents");
  });

  test("refreshes Antigravity metadata, hides failed checks and updates its detected installation", async ({ page }, info) => {
    test.skip(!process.env.GWT_L3_BACKENDS, "requires the bounded official-distribution fixtures");
    const backend = backendFor(info), row = rowOf(tools, "agy");
    const unavailable = join(backend.home, "non-npm-metadata-unavailable");
    const refresh = async () => {
      const after = await cursor(page);
      await sendLiveGwtEvent(page, { kind: "list_supported_agents" });
      return catalog(page, after);
    };
    await expect(row.getByRole("button", { name: "Update: Antigravity CLI", exact: true })).toBeVisible();
    await writeFile(unavailable, "unavailable");
    try {
      const failed = (await refresh()).agents.find((agent: any) => agent.id === "agy");
      expect(failed.installed_version).toContain("1.0.0");
      expect(failed.available_version).toBeNull();
      expect(failed.update_available).toBe(false);
      expect(failed.update_check_error).toContain("Fixture Antigravity metadata unavailable");
      await expect(row.getByRole("button", { name: /^Update/ })).toHaveCount(0);
      expect((await versions(tools, "Antigravity CLI")).updates).toMatch(/Fixture Antigravity metadata unavailable/);
      expect((await versions(tools, "Grok Build")).updates).toBe("New version 2.0.0");
      await screenshot(tools, info, "supported-agents-metadata-failed");
    } finally { await unlink(unavailable); }
    const recovered = (await refresh()).agents.find((agent: any) => agent.id === "agy");
    expect(recovered.available_version).toBe("1.3.5");
    expect(recovered.update_available).toBe(true);
    const after = await cursor(page);
    await row.getByRole("button", { name: "Update: Antigravity CLI", exact: true }).click();
    const result = await maintenance(page, after, "agy", true);
    expect(result.before_version).toContain("1.0.0");
    expect(result.after_version).toContain("1.3.5");
    const updated = (await refresh()).agents.find((agent: any) => agent.id === "agy");
    expect(updated.installed_version).toContain("1.3.5");
    expect(updated.available_version).toBe("1.3.5");
    expect(updated.update_available).toBe(false);
    await expect(row.getByRole("button", { name: /^Update/ })).toHaveCount(0);
    expect((await versions(tools, "Antigravity CLI")).updates).toBe("Up to date");
    // The app also reads the project's GitHub state through gh; only the
    // Copilot distribution surface is this maintenance flow's concern.
    const distribution = (args: string[]) => ["copilot", "extension"].includes(args[0]);
    expect((await lines<string[]>(join(backend.home, "gh-argv.jsonl"))).filter(distribution)
      .filter(args => args.join(" ") !== "copilot --version"),
    "GitHub Copilot detection cannot invoke metadata or an unverified updater").toEqual([]);
    expect(await lines(join(backend.home, "native-update-argv.jsonl")))
      .toEqual([{ command: "agy", args: ["update"] }]);
    expect((await lines<{ command: string; args: string[] }>(join(backend.home, "rejected-operations.jsonl")))
      .filter(operation => operation.command !== "gh" || distribution(operation.args)),
    "no installer, updater or metadata route outside the verified ones").toEqual([]);
    await screenshot(tools, info, "supported-agents-native-updated");
  });

  test("reports an actionable install failure, retries and immediately detects the installed CLI", async ({ page }, info) => {
    test.skip(!process.env.GWT_L3_BACKENDS, "requires the bounded Issue #5017 installer fixture");
    const backend = backendFor(info), row = rowOf(tools, "opencode");
    const installs = async () => (await lines<string[]>(join(backend.home, "npm-argv.jsonl")))
      .filter(args => args[0] === "install" && args[2].startsWith("opencode-ai"));
    expect(await installs()).toHaveLength(0);
    let after = await cursor(page);
    await row.getByRole("button", { name: "Install: OpenCode", exact: true }).click();
    await row.getByRole("button", { name: "Install now: OpenCode", exact: true }).click();
    const failure = await maintenance(page, after, "opencode", false);
    expect(failure.message).toMatch(/permission denied/i);
    await expect(row.getByRole("alert")).toContainText(/permissions.*retry/i);
    await expect(row).toHaveAttribute("data-state", "missing");
    expect(await installs()).toHaveLength(1);
    after = await cursor(page);
    const installNow = row.getByRole("button", { name: "Install now: OpenCode", exact: true });
    if (!await installNow.isVisible()) await row.getByRole("button", { name: "Try again: OpenCode", exact: true }).click();
    await installNow.click();
    const success = await maintenance(page, after, "opencode", true);
    expect(success.before_version).toBeNull();
    expect(success.after_version).toContain("1.0.0");
    await expect(row).toHaveAttribute("data-state", "ready");
    expect((await versions(tools, "OpenCode")).version).toBe("1.0.0");
    expect(await installs()).toHaveLength(2);
    await screenshot(tools, info, "supported-agents-installed");
    // AC-8: maintenance invalidates detection for the existing launch path;
    // no app restart and no fallback to offering still-missing built-ins.
    // Issues windows no longer open the wizard; the window-less route does.
    await sendLiveGwtEvent(page, { kind: "open_active_work_launch_wizard",
      branch_name: "fixture-main", linked_issue_number: null });
    try {
      const wizard = page.locator("#wizard-modal");
      const configure = wizard.getByRole("button", { name: /^Configure and start/ });
      const agents = wizard.getByLabel("Agent", { exact: true });
      if (!await agents.isVisible()) {
        await expect(configure).toBeVisible({ timeout: 60_000 });
        await configure.click();
      }
      await expect(agents).toBeVisible();
      await expect(agents.locator('option[value="openclaw"], .launch-segmented__option[data-value="openclaw"]')).toHaveCount(0);
      if (await agents.evaluate(node => node.tagName.toLowerCase()) === "select") {
        await agents.selectOption("opencode");
        await expect(agents).toHaveValue("opencode");
      } else {
        const option = agents.locator('.launch-segmented__option[data-value="opencode"]');
        await option.click();
        await expect(option).toHaveAttribute("aria-checked", "true");
      }
      await expect(wizard.getByLabel("Version", { exact: true })).toHaveCount(0);
      const summary = page.locator("#wizard-summary .wizard-summary-item");
      await expect(summary.filter({ has: page.locator(".wizard-summary-label", { hasText: /^Agent$/ }) })
        .locator(".wizard-summary-value")).toHaveText("OpenCode");
      await expect(summary.filter({ has: page.locator(".wizard-summary-label", { hasText: /^Version$/ }) })
        .locator(".wizard-summary-value")).toContainText("1.0.0");
    } finally { await clearLiveLaunchWizard(page); }
  });

  // Issue #7744: a live agent holds back maintenance of its own tool only.
  test("protects a live agent's own tool, updates an unused tool beside it and persists automatic updates", async ({ page }, info) => {
    test.skip(!process.env.GWT_L3_BACKENDS, "requires the bounded Issue #5017 provider and installer fixtures");
    const backend = backendFor(info), row = rowOf(tools, "grok");
    const installerCount = async () => (await lines<string[]>(join(backend.home, "npm-argv.jsonl")))
      .filter(args => args[0] === "install").length;
    const launches = () => lines<{ pid: number; ppid: number }>(join(backend.home, "provider-argv.jsonl"));
    expect((await versions(tools, "Grok Build")).version).toBe("1.0.0");
    // The project's own Project Manager is the live agent: it runs Claude Code.
    await expect.poll(async () => (await launches()).length, { timeout: 30_000 }).toBe(1);
    const provider = (await launches())[0];
    const pane = await (await page.waitForFunction(() => {
      const workspace = (window as any).__gwtPlaywrightMessages?.findLast((entry: any) =>
        entry.payload.kind === "workspace_state")?.payload.workspace;
      return workspace?.tabs.flatMap((tab: any) => tab.workspace.windows)
        .find((candidate: any) => candidate.agent_id === "claude" && candidate.session_id);
    }, undefined, { timeout: 30_000 })).jsonValue();
    // The record is published under the process that owns the PTY.
    const runtimeRoot = join(backend.home, ".gwt/sessions/runtime");
    const runtime = async () => {
      for (const owner of await readdir(runtimeRoot).catch(() => [])) {
        const record = await readFile(join(runtimeRoot, owner, `${pane.session_id}.json`), "utf8").catch(() => "");
        if (record) return JSON.parse(record);
      }
      return {};
    };
    // Windows Host launches keep the selected interactive shell as the PTY
    // child; the Node fixture is its child. POSIX launches exec the fixture.
    await expect.poll(async () => (await runtime()).child_pid)
      .toBe(process.platform === "win32" ? provider.ppid : provider.pid);
    const before = await runtime(), installsBefore = await installerCount();
    expect(alive(provider.pid), "the test fixture is an actual live PTY child").toBe(true);
    const after = await cursor(page);
    // The tool in use has no action button; safety also covers direct requests.
    await sendLiveGwtEvent(page, { kind: "maintain_supported_agent", agent_id: "claude", action: "update" });
    const refusal = await maintenance(page, after, "claude", false);
    expect(refusal.message).toMatch(/^Claude Code is in use by .+\. Close those agent panes before maintenance\.$/);
    expect(refusal.message, "the refusal names the agent using the tool").toContain(pane.agent_name);
    await expect(rowOf(tools, "claude").getByRole("alert")).toContainText(refusal.message);
    expect(await installerCount(), "refusal cannot invoke any installer").toBe(installsBefore);
    await screenshot(tools, info, "supported-agents-tool-in-use");
    // Grok has no agent running it, so it updates while Claude stays live.
    const unused = await cursor(page);
    await row.getByRole("button", { name: "Update: Grok Build", exact: true }).click();
    const result = await maintenance(page, unused, "grok", true);
    expect(result.before_version).toContain("1.0.0");
    expect(result.after_version).toContain("2.0.0");
    expect(await installerCount(), "only the unused tool is updated").toBe(installsBefore + 1);
    const unchanged = await runtime();
    expect({ child_pid: unchanged.child_pid, child_started_at: unchanged.child_started_at })
      .toEqual({ child_pid: before.child_pid, child_started_at: before.child_started_at });
    expect(alive(provider.pid), "the live agent survives the other tool's update").toBe(true);
    await info.attach("live-agent-safety", { body: JSON.stringify({ provider, session_id: pane.session_id,
      before, after: unchanged, refusal, unused_tool_update: result, installer_count: installsBefore }, null, 2), contentType: "application/json" });
    const next = await cursor(page);
    await sendLiveGwtEvent(page, { kind: "list_supported_agents" });
    const updated = (await catalog(page, next)).agents.find((agent: any) => agent.id === "grok");
    expect(updated.installed_version).toContain("2.0.0");
    expect(updated.available_version).toBe("2.0.0");
    expect(updated.update_available).toBe(false);
    expect(await versions(tools, "Grok Build")).toEqual({ version: "2.0.0", updates: "Up to date" });
    const automatic = tools.getByRole("checkbox", { name: "Update the installed tools when gwt starts", exact: true });
    await expect(automatic).not.toBeChecked();
    await automatic.check();
    await expect.poll(async () => readFile(join(backend.home, ".gwt/config.toml"), "utf8"))
      .toMatch(/auto_update\s*=\s*true/);
    await page.reload();
    await page.waitForFunction(() => (window as any).__gwtPlaywrightMessages?.some((entry: any) =>
      entry.payload.kind === "workspace_state"));
    await page.evaluate(() => document.dispatchEvent(
      new CustomEvent("settings:open", { detail: { target: "supported-agents" } }),
    ));
    const persistedAfter = await cursor(page);
    await sendLiveGwtEvent(page, { kind: "list_supported_agents" });
    const persisted = await catalog(page, persistedAfter);
    await expect(automatic).toBeChecked();
    expect(persisted.auto_update).toBe(true);
    // FR-039: one tool is chosen apart from the others, and given back.
    await tools.getByRole("button", { name: "Details for Grok Build", exact: true }).click();
    const own = tools.getByRole("radiogroup", { name: "Automatic updates", exact: true });
    const config = () => readFile(join(backend.home, ".gwt/config.toml"), "utf8");
    await expect(own.getByRole("radio", { name: /^Same as all tools/ })).toBeChecked();
    await own.getByRole("radio", { name: /^Do not update by itself/ }).check();
    await expect.poll(config).toMatch(/auto_update_tools\]\s*grok\s*=\s*false/);
    await screenshot(tools, info, "supported-agents-own-automatic-update");
    await own.getByRole("radio", { name: /^Same as all tools/ }).check();
    await expect.poll(config).not.toContain("auto_update_tools");
    await tools.getByRole("button", { name: "← Tools", exact: true }).click();
    await screenshot(tools, info, "supported-agents-updated");
  });
});
