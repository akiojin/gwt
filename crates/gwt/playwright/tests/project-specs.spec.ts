/* SPEC specs-screen — the Specs screen of a project.
 *
 * AC-005: a spec is found by title, ID or purpose, and an empty result can be
 *         cleared.
 * AC-007: a spec opened from an Issue leads back to that Issue.
 * AC-008: no specs, a failed read and nothing chosen each say so.
 * AC-009: nothing runs off the side at 1440, 1024, 390 and 360 px, and in a
 *         narrow pane the list and the spec replace each other.
 * AC-010: leaving the screen open asks the backend nothing more.
 * AC-011: a criterion shows its Issue and its evidence.
 *
 * Runs against the embedded frontend with a stub backend, in both themes,
 * with zero console / page errors.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";

type Sent = { kind?: string; spec?: string; preset?: string };

const SOURCE = { branch: "develop", commit: "0123456789abcdef0123456789abcdef01234567", committed_at: "2026-12-24T10:00:00Z" };
const spec = (id: string, area: string, title: string, extra: Record<string, unknown> = {}) => ({
  id, area, title, version: 2, revision: 1, status: "current", issues: [], depends_on: [], purpose: "",
  requirements: 4, acceptance: 1, ...extra,
});
const SPECS = [
  spec("scheduler", "core", "Task scheduler: running what the PM queued", { issues: [8526], purpose: "Starts work in the order the PM decided." }),
  spec("board-window", "gui", "Board window with a title that is long enough to be cut on one line in the list", { status: "retired" }),
  spec("specs-screen", "gui", "Specs screen", { issues: [7007, 8149], depends_on: ["scheduler"], purpose: "Reads the spec files of the project." }),
];
const text = (value: string) => [{ type: "paragraph", children: [{ type: "text", text: value }] }];
const criterion = (id: string, value: string, progress: unknown) => ({ id, nodes: text(value), progress });
const issue = (number: number, open = true) => ({ number, title: `Issue ${number}`, open });
const detailOf = (row: any) => ({
  source: SOURCE, spec: row, url: `https://github.com/example/repo/blob/develop/specs/${row.area}/${row.id}.md`,
  sections: [
    { kind: "purpose", heading: "Purpose", entries: [{ id: null, nodes: text("Puts a screen in the project that reads its specs."), progress: null }] },
    { kind: "requirements", heading: "Requirements", entries: [
      { id: null, nodes: text("Reading"), progress: null },
      criterion("FR-001", "Specs are read from the fetched branch.", { state: "met", issues: [issue(9101, false)], evidence: { text: "The unit test passes.", certified_at: "2026-12-24T09:00:00Z" } }),
      criterion("FR-002", "The screen names the commit it read.", { state: "open", issues: [issue(9102)], evidence: null }),
      criterion("FR-HUXN-12", `A path such as ${"specs/gui/".repeat(20)} stays inside the pane.`, { state: "conflict", issues: [issue(9102), issue(9103)], evidence: null }),
      criterion("FR-004", "Files that are not specs are named.", { state: "unassigned", issues: [], evidence: null }),
    ] },
    { kind: "other", heading: "Change history", entries: [{ id: null, nodes: text("First version."), progress: null }] },
  ],
});

function captureErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(String(error)));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  return errors;
}

async function installSpecsBackend(page: Page, options: { specs?: unknown[]; refuse?: string } = {}) {
  const specs = options.specs ?? SPECS;
  await page.addInitScript(({ list, details, refuse, appOrigin, theme }) => {
    // Init scripts can also run in the opaque document before app navigation.
    if (location.origin === appOrigin) localStorage.setItem("gwt:ui:theme", theme);
    try { window.sessionStorage.setItem("gwt:ui:briefing", "1"); } catch { /* no-op */ }
    (window as any).__gwtPlaywrightTestBridge = true;
    const sent: unknown[] = [];
    (window as any).__specsSent = sent;
    (window as any).__specsRefuse = refuse;
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      constructor(url: string) {
        super();
        (this as any).url = url;
        (this as any).readyState = FixtureWebSocket.CONNECTING;
        setTimeout(() => {
          (this as any).readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        sent.push(message);
        const projectKey = location.pathname.split("/")[2] ?? new URLSearchParams(location.search).get("project");
        if (message.kind === "frontend_ready" && location.pathname === "/") {
          this.emit({ kind: "hub_state", hub: { app_version: "playwright", recent_projects: [], projects: [{
            id: "tab-1", title: "Specs Fixture", project_key: projectKey, kind: "git",
          }] } });
        } else if (message.kind === "frontend_ready") {
          this.emit({ kind: "workspace_state", workspace: {
            app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
            tabs: [{
              id: "tab-1", title: "Specs Fixture", project_root: "/fixture", project_key: projectKey, kind: "git",
              workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] },
            }],
          } });
        }
        if (message.kind === "load_home_conversation") {
          this.emit({ kind: "home_conversation", request_id: message.request_id, projects: [{
            project_key: projectKey, title: "Specs Fixture", decisions: [], waiting_count: 0, conversation: { messages: [] },
          }] });
        }
        if (message.kind !== "load_specs") return;
        const refusal = (window as any).__specsRefuse;
        if (refusal) this.emit({ kind: "specs_error", request_id: message.request_id, message: refusal, missing: false });
        else if (message.spec) this.emit({ kind: "spec_detail", request_id: message.request_id, view: details[message.spec] });
        else this.emit({ kind: "specs", request_id: message.request_id, view: list });
      }
      close() {
        (this as any).readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }
      emit(payload: unknown) {
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })), 0);
      }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, {
    list: { source: SOURCE, specs, unreadable: specs.length ? [{ path: "specs/core/draft.md", reason: "The file does not start with a spec header." }] : [] },
    details: Object.fromEntries((specs as any[]).map(row => [row.id, detailOf(row)])),
    refuse: options.refuse ?? null, appOrigin: new URL(APP_URL).origin,
    theme: test.info().project.name.includes("light") ? "light" : "dark",
  });
}

const sentOf = (page: Page): Promise<Sent[]> =>
  page.evaluate(() => (window as any).__specsSent.filter((message: Sent) => message.kind === "load_specs"));

test.describe("Specs", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  async function open(page: Page, options: { specs?: unknown[]; refuse?: string } = {}) {
    await installEmbeddedRoutes(page);
    await installSpecsBackend(page, options);
    await page.goto(APP_URL);
    await chooseInNavigation(page, '.op-rail__surface[data-surface="specs"]');
    await expect(page.locator('.op-rail__surface[data-surface="specs"]')).toHaveAttribute("aria-pressed", "true");
    return page.locator(".project-specs");
  }

  test("a spec is found and read at every width (AC-005, AC-009, AC-011)", async ({ page }, info) => {
    const errors = captureErrors(page);
    const screen = await open(page);
    const list = screen.locator("[data-specs-list]");
    const detail = screen.locator("[data-specs-detail]");
    await expect(list.getByRole("heading", { level: 2 })).toHaveText(["Core", "GUI"]);
    await expect(list.locator("[data-spec-area]")).toHaveText(["All3", "Core1", "GUI2"]);
    await expect(list.locator("[data-specs-unreadable]")).toContainText("1 file could not be read as a spec");
    await expect(detail).toContainText("Choose a spec");

    const search = list.getByRole("searchbox", { name: "Find a spec" });
    await search.fill("reads the SPEC files");
    await expect(list.locator("[data-spec-id]")).toHaveCount(1);
    await search.fill("nothing like this");
    await expect(list.locator("[data-specs-none]")).toContainText("No spec contains “nothing like this”.");
    await list.getByRole("button", { name: "Clear the search and filter" }).click();
    await expect(list.locator("[data-spec-id]")).toHaveCount(3);

    for (const [width, height] of [[1440, 900], [1024, 768], [390, 844], [360, 800]]) {
      await page.setViewportSize({ width, height });
      // The screen measures itself: the navigation stands beside it.
      const narrow = await screen.evaluate(node => node.clientWidth <= 720);
      // The spec that was open beside the list takes the narrow screen over.
      const back = detail.getByRole("button", { name: "Back to specs" });
      if (await back.isVisible()) await back.click();
      await expect(list).toBeVisible();
      const fits = (pane: typeof list) => pane.evaluate(node => node.scrollWidth <= node.clientWidth);
      expect(await fits(list), `the list does not scroll sideways at ${width}px`).toBe(true);
      await page.screenshot({ path: info.outputPath(`specs-list-${width}.png`) });

      await list.locator('[data-spec-id="specs-screen"]').click();
      const heading = detail.getByRole("heading", { level: 2, name: "Specs screen" });
      await expect(heading).toBeVisible();
      if (narrow) {
        await expect(list).toBeHidden();
        await expect(heading).toBeFocused();
      } else {
        await expect(list).toBeVisible();
      }
      await expect(detail.locator("[data-spec-progress]")).toContainText("Met 1");
      const met = detail.locator('[data-spec-item="FR-001"]');
      await expect(met).toContainText("Met");
      await expect(met.getByRole("button", { name: "Open Issue #9101" })).toBeVisible();
      await expect(detail.locator('[data-spec-item="FR-HUXN-12"]')).toContainText("More than one Issue");
      await expect(detail.getByRole("link", { name: "Open on GitHub" })).toHaveAttribute("href", "https://github.com/example/repo/blob/develop/specs/gui/specs-screen.md");
      expect(await fits(detail), `the spec does not scroll sideways at ${width}px`).toBe(true);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
      await page.screenshot({ path: info.outputPath(`specs-detail-${width}.png`) });
      if (narrow) {
        await detail.getByRole("button", { name: "Back to specs" }).click();
        await expect(list.locator('[data-spec-id="specs-screen"]')).toBeFocused();
      }
    }
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("a spec leads to its dependency, its Issue and the PM on Home", async ({ page }) => {
    const errors = captureErrors(page);
    const screen = await open(page);
    await screen.locator('[data-spec-id="specs-screen"]').click();
    const detail = screen.locator("[data-specs-detail]");
    await detail.locator('[data-spec-dependency="scheduler"]').click();
    await expect(detail.getByRole("heading", { level: 2 })).toHaveText("Task scheduler: running what the PM queued");
    // AC-010: the list once and each opened spec once, and nothing after.
    const asked = (await sentOf(page)).map(message => message.spec ?? "list");
    expect(asked).toEqual(["list", "specs-screen", "scheduler"]);
    await page.waitForTimeout(1500);
    expect(await sentOf(page)).toHaveLength(3);

    await detail.getByRole("button", { name: "Tell the PM what to change" }).click();
    await expect(page).toHaveURL(/\/\?project=/);
    await expect(page.getByRole("textbox").last()).toHaveValue("About the spec scheduler “Task scheduler: running what the PM queued”:\n");
    expect(errors, "zero console/page errors").toEqual([]);
  });

  test("a project without specs and a failed read each say what to do (AC-008)", async ({ page }) => {
    const errors = captureErrors(page);
    const screen = await open(page, { refuse: "Specs are read from Git, and this project is not a Git repository." });
    await expect(screen.getByRole("alert")).toContainText("not a Git repository");
    await page.evaluate(() => { (window as any).__specsRefuse = null; });
    await screen.getByRole("button", { name: "Try again" }).click();
    await expect(screen.locator("[data-spec-id]")).toHaveCount(3);

    const other = await page.context().newPage();
    const empty = await open(other, { specs: [] });
    await expect(empty.locator("[data-specs-empty]")).toContainText("talk to the PM on Home");
    await expect(empty.getByRole("searchbox")).toHaveCount(0);
    expect(errors, "zero console/page errors").toEqual([]);
  });
});
