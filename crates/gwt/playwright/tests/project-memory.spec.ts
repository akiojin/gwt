/* SPEC lessons-semantic-search FR-036 to FR-042 — what the agents of a project
 * learned, in the settings of the project.
 *
 * AC-030: typed and free entries stand in one list, newest first.
 * AC-031, AC-032: an entry is corrected, forgotten and put back.
 * AC-034: a long memory is searched and continued by the server.
 * AC-035: four widths, both themes, no sideways scrolling, by keyboard alone.
 *
 * Runs against the embedded frontend with a stub backend, with zero console /
 * page errors.
 */
import { expect, test, type Page } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

type Entry = { id: string; date: string; title: string; task: number | null; parts: Array<{ name: string; text: string }> };

const ENTRIES: Entry[] = [
  { id: "m1", date: "2026-12-26", title: "The test API sends dates as numbers", task: 19, parts: [
    { name: "Context", text: "The import of the test data failed on every row." },
    { name: "Learning", text: "In the test version of the API a date is a number. The production version sends text." },
    { name: "Future Action", text: "Convert dates in the mapping table, and never in the screen." },
  ] },
  { id: "m2", date: "2026-11-28", title: "Count PTYs with lsof -n /dev/ptmx", task: 8241, parts: [
    { name: "Context", text: "New terminals did not start." },
    { name: "Learning", text: "A launch that fails is not always a missing permission: the limit of PTYs was reached." },
    { name: "Future Action", text: "Count them before changing a permission." },
  ] },
  { id: "m3", date: "", title: "Keep the old file when a settings file changes", task: null, parts: [
    { name: "", text: "### Cause\n\nThe converted file replaced the only copy.\n\n- Write the old one beside it as .bak first." },
  ] },
];
const many = Array.from({ length: 24 }, (_, at): Entry => ({
  id: `n${at}`, date: `2026-10-${String(30 - at).padStart(2, "0")}`, title: `Lesson ${at + 1}`, task: null,
  parts: [{ name: "Learning", text: at === 22 ? "Windows paths need a prefix." : "Text." }],
}));

async function installMemoryBackend(page: Page, entries: Entry[]) {
  await page.addInitScript(({ entries, appOrigin, theme }) => {
    // Init scripts can also run in the opaque document before app navigation.
    if (location.origin === appOrigin) localStorage.setItem("gwt:ui:theme", theme);
    (window as any).__gwtPlaywrightTestBridge = true;
    let current = entries as any[];
    const forgotten: Record<string, { entry: any; at: number }> = {};
    const sent: unknown[] = [];
    (window as any).__memorySent = sent;
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "playwright",
        tabs: [{
          id: "tab-1", title: "Memory Fixture", project_root: "/fixture",
          project_key: location.pathname.split("/")[2], kind: "git",
          workspace: {
            viewport: { x: 0, y: 0, zoom: 1 },
            windows: [{
              id: "settings-fixture", title: "Settings", preset: "settings", status: "running",
              persist: true, z_index: 1, geometry: { x: 40, y: 40, width: 900, height: 760 },
            }],
          },
        }],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };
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
        if (message.kind === "frontend_ready") this.emit(workspaceState);
        if (message.kind !== "project_memory") return;
        sent.push(message);
        const { change } = message;
        const at = current.findIndex(entry => entry.id === change?.id);
        let record = null, changeError = null;
        if (change?.action === "restore") {
          const back = forgotten[change.text];
          current = [...current.slice(0, back.at), back.entry, ...current.slice(back.at)];
        } else if (change && at < 0) {
          changeError = "This memory was changed or taken out meanwhile. Look at the list again, then repeat the change.";
        } else if (change?.action === "forget") {
          record = { text: `## ${current[at].title}\n`, before: null };
          forgotten[record.text] = { entry: current[at], at };
          current = current.filter(entry => entry !== current[at]);
        } else if (change?.action === "edit") {
          if (change.parts.some((part: string) => /^## /m.test(part))) {
            changeError = "A line that starts with \"## \" begins another memory. Start that line with \"### \" instead.";
          } else {
            current = current.map((entry, i) => i !== at ? entry : { ...entry, id: `${entry.id}-edited`, title: change.title,
              parts: entry.parts.map((part: any, n: number) => ({ ...part, text: change.parts[n] })) });
          }
        }
        const words = message.query.toLowerCase().split(/\s+/).filter(Boolean);
        const matched = current.filter(entry => {
          const text = [entry.title, ...entry.parts.map((part: any) => part.text)].join(" ").toLowerCase();
          return words.every((word: string) => text.includes(word));
        });
        this.emit({
          kind: "project_memory", request_id: message.request_id, forgotten: record, change_error: changeError, error: null,
          view: { total: current.length, matched: matched.length, entries: matched.slice(0, message.limit) },
        });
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
    entries, appOrigin: new URL(APP_URL).origin,
    theme: test.info().project.name.includes("light") ? "light" : "dark",
  });
}

test.describe("The memory of a project", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  async function openMemory(page: Page, entries: Entry[]) {
    const errors: string[] = [];
    page.on("pageerror", error => errors.push(String(error)));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    await installEmbeddedRoutes(page);
    await installMemoryBackend(page, entries);
    await page.goto(APP_URL);
    await expect(page.locator('.workspace-window[data-preset="settings"]')).toBeVisible();
    await page.evaluate(() => document.dispatchEvent(new CustomEvent("settings:open", { detail: { section: "issues" } })));
    const panel = page.getByRole("region", { name: /^Project memory/ });
    await expect(panel).toBeVisible();
    return { errors, panel, rows: panel.locator('[data-role="memory"]') };
  }
  const changes = (page: Page) => page.evaluate(() => (window as any).__memorySent.map((message: any) => message.change).filter(Boolean));

  test("entries are read, corrected, refused with a reason, forgotten and put back by keyboard (AC-030 to AC-032)", async ({ page }) => {
    const { errors, panel, rows } = await openMemory(page, ENTRIES);
    await expect(rows).toHaveCount(3);
    await expect(panel.getByRole("heading", { name: /Project memory/ })).toContainText("3 entries");
    await expect(rows.nth(0)).toContainText("In the test version of the API a date is a number.");
    await expect(rows.nth(0)).toContainText("Task #19");
    await expect(rows.nth(0)).toContainText("Dec 26, 2026");
    await expect(rows.nth(2)).toContainText("Write the old one beside it as .bak first.");

    await rows.nth(1).getByRole("button", { name: /^Edit: Count PTYs/ }).focus();
    await page.keyboard.press("Enter");
    const learned = panel.getByLabel("What was learned", { exact: true });
    await expect(panel.getByLabel("Title", { exact: true })).toBeFocused();
    await learned.fill("The limit was reached.\n## Second");
    await panel.getByRole("button", { name: "Save", exact: true }).click();
    await expect(panel.getByRole("alert")).toContainText('Start that line with "### " instead.');
    await expect(learned).toHaveValue("The limit was reached.\n## Second");
    await learned.fill("The limit was reached.");
    await panel.getByRole("button", { name: "Save", exact: true }).focus();
    await page.keyboard.press("Enter");
    await expect(rows.nth(1)).toContainText("The limit was reached.");
    await expect(rows.nth(1).getByRole("button", { name: /^Edit:/ })).toBeFocused();

    await page.keyboard.press("Tab");
    await page.keyboard.press("Enter");
    await expect(rows).toHaveCount(2);
    const undo = panel.getByRole("button", { name: /^Undo: Count PTYs/ });
    await expect(undo).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(rows).toHaveCount(3);
    await expect(rows.nth(1)).toContainText("Count PTYs");
    expect((await changes(page)).map((change: any) => change.action)).toEqual(["edit", "edit", "forget", "restore"]);
    expect(errors, "zero console and page errors").toEqual([]);
  });

  test("a long memory is searched and continued, and an empty one says so (AC-034)", async ({ page }) => {
    const { errors, panel, rows } = await openMemory(page, many);
    await expect(rows).toHaveCount(20);
    await expect(panel).toContainText("20 of 24 entries");
    const find = panel.getByRole("searchbox", { name: "Find in project memory" });
    await find.fill("windows prefix");
    await expect(rows).toHaveCount(1);
    await expect(rows.nth(0)).toContainText("Lesson 23");
    await find.fill("nothing like this");
    await expect(panel).toContainText('Nothing has every word of "nothing like this".');
    await find.fill("");
    await expect(rows).toHaveCount(20);
    await panel.getByRole("button", { name: "Show more", exact: true }).click();
    await expect(rows).toHaveCount(24);
    expect(errors, "zero console and page errors").toEqual([]);
  });

  test("the list, a correction and a forgotten entry fit four widths (AC-035)", async ({ page }, info) => {
    const theme = info.project.name.includes("light") ? "light" : "dark";
    const { errors, panel, rows } = await openMemory(page, ENTRIES);
    await expect(rows).toHaveCount(3);
    await rows.nth(0).getByText("More", { exact: true }).click();
    const picture = async (name: string) => {
      for (const width of [1440, 1024, 390, 360]) {
        await page.setViewportSize({ width, height: 900 });
        await panel.evaluate(node => node.scrollIntoView({ block: "start" }));
        expect(await panel.evaluate(node => node.scrollWidth - node.clientWidth), `${name} at ${width}`).toBeLessThanOrEqual(0);
        const path = info.outputPath(`project-memory-${name}-${width}-${theme}.png`);
        await page.screenshot({ path });
        await info.attach(`project-memory-${name}-${width}`, { path, contentType: "image/png" });
      }
      await page.setViewportSize({ width: 1440, height: 900 });
    };
    await picture("list");
    await rows.nth(2).getByRole("button", { name: /^Forget:/ }).click();
    await rows.nth(0).getByRole("button", { name: /^Edit:/ }).click();
    await expect(panel.getByLabel("Next time", { exact: true })).toBeVisible();
    await picture("edit");
    expect(errors, "zero console and page errors").toEqual([]);
  });
});
