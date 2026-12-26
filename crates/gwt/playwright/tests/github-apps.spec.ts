/* SPEC github-identity-separation FR-028 to FR-052: gwt's GitHub App in the
 * settings at every width, with the embedded frontend and a stub backend.
 * Nothing here reaches GitHub. */
import { expect, test } from "@playwright/test";
import { APP_PROJECT_KEY, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";
import { openSettingsTab } from "./_helpers/settings";

type Message = Record<string, any>;

// The setup starts only on the computer gwt runs on. Nothing listens here:
// every request is answered by the fixture.
const THIS_COMPUTER = "http://127.0.0.1:18080/";

const WIDTHS = [[1440, 1000], [1024, 900], [390, 844], [360, 800]] as const;
const MADE = { record_id: "r0", name: "gwt-octo", bot_login: "gwt-octo[bot]", settings_url: "https://github.com/settings/apps/gwt-octo/" };
const app = (status: string, extra: Message = {}) => ({
  record_id: null, account: "octo", repository: "octo/tool", status, missing_permissions: [], used_by: [], ...extra });
// The project's App and the person's own are the same one. `own` is how the
// person's stands without a repository.
const view = (status: string, extra: Message = {}, more: Message = {}, own = MADE_HERE.includes(status) ? "created" : status) => ({
  repository: "octo/tool", identity: { kind: "login" }, app: app(status, extra), others: [], leftovers: [],
  mine: app(own, { ...extra, repository: "octo" }), ...more });
const MADE_HERE = ["ready", "not_installed", "write_stopped"];
const READY = view("ready", { ...MADE, used_by: ["octo/tool"], installed_on: ["octo/tool"],
  key_fingerprint: "SHA256:+sin9SgRJfTh3r3E6535oEb8Q11WkZQ9w93wQJxVtPY=" }, { identity: { kind: "app" } });
const left = (extra: Message) => ({ record_id: "r1", name: "gwt-octo", stage: "delete_registration", unconfirmed: false,
  installation_may_remain: false, can_keep: true, delete_url: "https://github.com/settings/apps/gwt-octo/advanced", ...extra });

async function openSettings(page: any, info: any, first = view("not_created")) {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const errors: string[] = [];
  page.on("console", (message: any) => { if (message.type() === "error") errors.push(message.text()); });
  page.on("pageerror", (error: Error) => errors.push(error.message));
  await installEmbeddedRoutes(page, THIS_COMPUTER);
  await page.addInitScript((value: string) => {
    localStorage.setItem("gwt:ui:theme", value);
    // The tab a press reserves for GitHub.
    const opened: any[] = [];
    (window as any).__tabs = opened;
    window.open = (() => {
      const tab = { closed: false, opener: null, location: { href: "about:blank" }, close() { this.closed = true; } };
      opened.push(tab);
      return tab;
    }) as any;
  }, theme);
  const actions: Message[] = [];
  const host = { view: first as Message, open: undefined as string | undefined };
  await page.routeWebSocket(/\/ws(?:\?|$)/, (socket: any) => {
    const send = (event: Message) => socket.send(JSON.stringify(event));
    if (!new URL(socket.url()).searchParams.has("repo_hash")) {
      // The Hub connection: the project's chat reads its conversation there.
      socket.onMessage((raw: unknown) => {
        const message = typeof raw === "string" ? JSON.parse(raw) : {};
        if (message.kind === "load_home_conversation") {
          send({ kind: "home_conversation", request_id: message.request_id, pm: null, projects: [{ project_key: APP_PROJECT_KEY, title: "App Fixture",
            pm_available: true, waiting_count: 0, decisions: [], conversation: { availability: "available", messages: [
              { id: "m1", role: "assistant", text: "The change is in a pull request. Look it over when you have time." }] } }] });
        }
      });
      return;
    }
    socket.onMessage((raw: unknown) => {
      if (typeof raw !== "string") return;
      const message = JSON.parse(raw);
      if (message.kind === "get_system_settings") {
        send({ kind: "system_settings", language: "auto", board_provider: "local",
          agent_resource: { enabled: true, preset: "automatic", priority: "below-normal" } });
      }
      if (message.kind !== "github_apps") return;
      if (message.action.kind !== "read") actions.push(message.action);
      send({ kind: "github_apps", view: host.view, ...(host.open && message.action.kind !== "read" && { open: host.open }) });
    });
    send({ kind: "workspace_state", workspace: {
      app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
      tabs: [{ id: "tab-1", title: "App Fixture", project_key: APP_PROJECT_KEY, project_root: "/fixture", kind: "git", workspace: {
        viewport: { x: 0, y: 0, zoom: 1 },
        windows: [{ id: "settings-fixture", title: "Settings", preset: "settings", status: "running", persist: true,
          z_index: 1, geometry: { x: 40, y: 40, width: 900, height: 760 } }],
      } }],
    } });
  });
  await page.goto(`${THIS_COMPUTER}p/${APP_PROJECT_KEY}`);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const tab = (name: string) => openSettingsTab(page, name);
  await tab("general");
  const row = page.locator('[data-github-app="mine"]');
  await expect(row).toBeVisible();
  /** The next answer, read as when the person comes back to the window. */
  const answer = async (next: Message) => {
    host.view = next;
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  };
  const shoot = async (name: string, target: any) => {
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await target.scrollIntoViewIfNeeded();
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
        `${name} keeps the page still at ${width}px`).toBe(true);
      expect(await target.evaluate((node: HTMLElement) => node.scrollWidth <= node.clientWidth),
        `${name} does not scroll sideways at ${width}px`).toBe(true);
      // Low windows: the words scroll away under neither the title nor the buttons.
      expect(await target.evaluate((node: HTMLElement) => {
        const [head, body, foot] = [".modal-header", ".modal-body", ".modal-footer"].map(part => node.querySelector(part)?.getBoundingClientRect());
        if (!head || !body || !foot) return true;
        const words = node.querySelector(".modal-body")!;
        const scrolls = getComputedStyle(words).overflowY === "auto";
        // A long fingerprint wraps instead of being cut.
        return scrolls && words.scrollWidth <= words.clientWidth && head.bottom <= body.top + 1 && body.bottom <= foot.top + 1 && foot.bottom <= window.innerHeight;
      }), `${name} keeps its parts apart at ${width}px`).toBe(true);
      const path = info.outputPath(`github-app-${name}-${width}.png`);
      await page.screenshot({ path });
      await info.attach(`github-app-${name}-${width}`, { path, contentType: "image/png" });
    }
    await page.setViewportSize({ width: 1440, height: 1000 });
  };
  return { actions, answer, errors, host, row, shoot, tab, sheet: page.locator('.gwt-ghapp [role="dialog"]') };
}

test("the App is made on GitHub, and is ready once GitHub says so", async ({ page }, info) => {
  const { actions, answer, errors, host, row, shoot, sheet } = await openSettings(page, info);
  await shoot("row-new", page.locator("[data-github-apps]"));
  await row.getByRole("button").click();
  await expect(sheet).toHaveAttribute("data-github-app-sheet", "not_created");
  await expect(sheet.locator("[data-github-app-go]")).toBeEnabled();
  expect(actions.splice(0), "gwt looks for the App by itself").toEqual([{ kind: "find" }, { kind: "find" }]);
  await shoot("create", sheet);

  host.view = view("waiting");
  host.open = "/github-app/new?ticket=t";
  await sheet.locator("[data-github-app-go]").click();
  await expect(sheet).toHaveAttribute("data-github-app-sheet", "waiting");
  expect(actions.splice(0)).toEqual([{ kind: "set_up" }]);
  expect(await page.evaluate(() => (window as any).__tabs[0].location.href)).toContain("/github-app/new?ticket=t");
  host.open = undefined;
  await shoot("waiting", sheet);

  await answer(view("not_installed", MADE));
  await expect(sheet).toHaveAttribute("data-github-app-sheet", "created");
  await expect(sheet).toContainText("No repository yet");
  await answer(READY);
  await expect(sheet).toContainText("octo/tool");
  await expect(sheet).toContainText("SHA256:");
  await shoot("ready", sheet);
  expect(errors).toEqual([]);
});

test("another computer's App asks only for a key", async ({ page }, info) => {
  const { actions, answer, errors, host, row, shoot, sheet } = await openSettings(page, info);
  await answer(view("key_missing", MADE));
  await expect(row).toHaveAttribute("data-status", "key_missing");
  await row.getByRole("button").click();
  await expect(sheet).toHaveAttribute("data-github-app-sheet", "key_missing");
  await expect(sheet).toContainText("gwt-octo[bot]");
  await expect(sheet.locator("[data-github-app-go]"), "no second App").toHaveCount(0);
  await shoot("add-key", sheet);

  // The key goes to its own address and nowhere else.
  const pem = "-----BEGIN RSA PRIVATE KEY-----\nTEST\n-----END RSA PRIVATE KEY-----\n";
  const posted: string[] = [];
  let refuse: string | null = "GitHub does not accept this key for this App ID.";
  await page.route("**/github-app/key", route => {
    posted.push(route.request().postData() || "");
    return route.fulfill({ json: { error: refuse } });
  });
  await sheet.locator("[data-github-app-make-key]").evaluate((link: HTMLElement) => {
    link.addEventListener("click", event => event.preventDefault());
    link.click();
  });
  await expect(sheet.locator("[data-github-app-steps]")).toHaveAttribute("data-github-app-steps", "2");
  actions.length = 0;
  host.open = "/github-app/key?ticket=t";
  const choose = () => sheet.locator("[data-github-app-file]").setInputFiles({ name: "gwt.pem", mimeType: "application/x-pem-file", buffer: Buffer.from(pem) });
  await choose();
  await expect(sheet.getByRole("alert")).toContainText("does not accept this key");
  await shoot("add-key-refused", sheet);
  refuse = null;
  host.view = READY;
  await choose();
  await expect(sheet).toHaveAttribute("data-github-app-sheet", "created");
  await expect(sheet).toContainText("Delete the file you downloaded");
  await shoot("add-key-done", sheet);
  expect(posted).toHaveLength(2);
  expect(posted[0]).toContain("TEST");
  expect(JSON.stringify(actions)).toBe(JSON.stringify([{ kind: "add_key" }, { kind: "add_key" }]));
  expect(errors).toEqual([]);
});

test("removing starts on keeping the App, and lists what is left on GitHub", async ({ page }, info) => {
  const { actions, answer, errors, host, row, shoot, sheet } = await openSettings(page, info);
  await answer(READY);
  await expect(row).toHaveAttribute("data-status", "created");
  actions.length = 0;
  await row.getByRole("button").click();
  await sheet.locator("[data-github-app-remove]").click();
  await expect(sheet.locator("[data-github-app-keep]")).toBeFocused();
  await expect(sheet).toContainText("Other computers that use this App can no longer write with it.");
  await shoot("remove", sheet);
  await page.keyboard.press("Enter");
  await expect(sheet).toHaveAttribute("data-github-app-sheet", "created");
  expect(actions).toEqual([]);

  host.view = view("not_created", {}, { leftovers: [
    left({}), left({ record_id: "r2", name: "gwt-octo-7c1e", stage: "uninstall", can_keep: false, error: "GitHub answered 500." }),
    left({ record_id: "r3", name: "gwt-octo-b02f", installation_may_remain: true, can_keep: false }),
  ] });
  await sheet.locator("[data-github-app-remove]").click();
  await sheet.locator("[data-github-app-remove-confirm]").click();
  await expect(sheet).toHaveCount(0);
  expect(actions).toEqual([{ kind: "remove", record_id: "r0" }]);
  const leftovers = page.locator("[data-github-app-leftovers]");
  await expect(leftovers.locator("[data-github-app-left]")).toHaveCount(3);
  await shoot("left", leftovers);
  expect(errors).toEqual([]);
});

test("a project chooses its name on GitHub", async ({ page }, info) => {
  const { actions, answer, errors, host, shoot, sheet, tab } = await openSettings(page, info);
  await tab("issues");
  const section = page.locator("[data-github-identity-section]");
  await expect(section).toHaveAttribute("data-github-identity-section", "login");
  await shoot("name-login", section);
  await answer({ ...READY, identity: { kind: "login" } });
  host.view = READY;
  await section.locator("[data-github-identity-on]").click();
  await expect(section).toHaveAttribute("data-github-identity-section", "app");
  await shoot("name-app", section);
  await section.locator("[data-github-identity-back]").click();
  await expect(sheet).toContainText("Use your own login in this project?");
  await shoot("name-question", sheet);
  await sheet.getByRole("button", { name: "Cancel" }).click();
  expect(actions.filter(action => action.kind !== "find")).toEqual([{ kind: "set_identity", identity: { kind: "app" } }]);

  await answer(view("write_stopped", { ...MADE, write_stop: "GitHub gave no token." }, { identity: { kind: "app" } }));
  await expect(section.getByRole("alert")).toContainText("does not use your login instead");
  await shoot("name-stopped", section);
  expect(errors).toEqual([]);
});

test("AC-027: a project's chat offers to install the App, and the App's sheet goes on from there", async ({ page }, info) => {
  const { actions, answer, errors, host, sheet } = await openSettings(page, info, view("not_installed", MADE));
  await chooseInNavigation(page, '.project-screens [data-surface="chat"]');
  const notice = page.locator('[data-chat-notice="github-app-install"]');
  await expect(notice).toContainText("octo/tool");
  expect(actions, "GitHub is not asked").toEqual([]);
  for (const [width, height] of WIDTHS) {
    await page.setViewportSize({ width, height });
    await expect(notice.getByRole("button", { name: "Install the App", exact: true })).toBeInViewport();
    expect(await notice.evaluate((node: HTMLElement) => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`github-app-guide-${width}.png`) });
  }
  await page.setViewportSize({ width: 1440, height: 1000 });
  await notice.getByRole("button", { name: "Install the App", exact: true }).click();
  await expect(sheet).toHaveAttribute("data-github-app-sheet", "not_installed");
  await page.screenshot({ path: info.outputPath("github-app-guide-sheet.png") });
  host.open = "https://github.com/apps/gwt-octo/installations/new";
  await sheet.getByRole("button", { name: "Install on GitHub", exact: true }).click();
  host.open = undefined;
  await answer(READY);
  await expect(notice).toHaveCount(0);
  await expect(page.locator('[data-chat-notice="past"]').filter({ hasText: "gwt writes here as gwt-octo[bot] now" })).toHaveCount(1);
  expect(errors).toEqual([]);
});

test("AC-027: putting the offer away holds for the project", async ({ page }, info) => {
  const { errors } = await openSettings(page, info, view("not_installed", MADE));
  await chooseInNavigation(page, '.project-screens [data-surface="chat"]');
  const notice = page.locator('[data-chat-notice="github-app-install"]');
  await notice.getByRole("button", { name: "Not now", exact: true }).click();
  await expect(notice).toHaveCount(0);
  await page.reload();
  await chooseInNavigation(page, '.project-screens [data-surface="chat"]');
  await expect(page.getByRole("log", { name: "Conversation with the Project Manager" })).toContainText("Look it over");
  await expect(notice).toHaveCount(0);
  expect(errors).toEqual([]);
});
