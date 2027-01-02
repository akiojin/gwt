import { readFile } from "node:fs/promises";
import path from "node:path";
import { expect, test } from "@playwright/test";

// The talk with the PM on a phone, drawn from what the computer really sends:
// `phone_chat_test.rs` writes the file and fails when gwt sends something else.
const ORIGIN = "https://phone.test";
const CRATE = path.join(process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT ?? path.resolve(__dirname, "../../../.."), "crates/gwt");
const TYPES: Record<string, string> = { ".mjs": "text/javascript", ".css": "text/css", ".js": "text/javascript", ".html": "text/html" };
// Where `web-mobile/build.mjs` takes the files that are not the page's own.
const ELSEWHERE = ["web", "web/styles", "web/vendor/xterm", "web-react/src/hosts"];

test("the talk fits a phone: words on their way, a link, a list, a table and code", async ({ page }, info) => {
  await page.route(`${ORIGIN}/**`, async route => {
    const name = new URL(route.request().url()).pathname.slice(1) || "index.html";
    const places = [`web-mobile/${name}`, ...ELSEWHERE.map(folder => `${folder}/${path.basename(name)}`)];
    for (const place of places) {
      const body = await readFile(path.join(CRATE, place), "utf8").catch(() => null);
      if (body === null) continue;
      return route.fulfill({ contentType: TYPES[path.extname(name)] ?? "text/plain", body: name === "index.html" ? body.replace(/<script type="module".*<\/script>/, "") : body });
    }
    return route.fulfill({ status: 404 });
  });
  const sends = JSON.parse(await readFile(path.join(CRATE, "web-mobile/__tests__/from-the-computer.json"), "utf8"));
  await page.setViewportSize({ width: 390, height: 780 });
  await page.goto(`${ORIGIN}/`);
  await page.evaluate(async view => {
    document.documentElement.dataset.theme = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
    const module = "/project.js";
    const { ProjectScreen, keptWords } = await import(module);
    const element = (name: string, props = {}, ...children: Node[]) => {
      const node = Object.assign(document.createElement(name), props);
      node.append(...children);
      return node;
    };
    const screen = new ProjectScreen(element, { ask: () => new Promise(() => {}), upload: () => new Promise(() => {}), kept: keptWords(), now: () => new Date("2026-12-26T09:20:00Z") });
    document.getElementById("page")!.replaceChildren(screen.node);
    screen.follows(true);
    screen.receive(view);
    Object.assign(window, { screen_: screen });
  }, sends["on the way"]);
  const fits = async (name: string) => {
    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: 780 });
      // Code and tables that are wider than a phone scroll in a frame of their
      // own. The conversation itself never scrolls sideways.
      const wide = await page.locator("body").evaluate(body => [...body.querySelectorAll("*")].filter(node => {
        for (let up = node.parentElement; up; up = up.parentElement) if (up.matches(".drawn :is(pre, table)")) return false;
        return node.getBoundingClientRect().right > innerWidth + 1;
      }).map(node => node.className || node.tagName));
      expect(wide, `${name} stays inside ${width}px`).toEqual([]);
      const shot = info.outputPath(`phone-chat-${name}-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`phone-chat-${name}-${width}`, { path: shot, contentType: "image/png" });
    }
  };
  await expect(page.getByText("The PM is not running.")).toBeVisible();
  await fits("on-the-way");

  await page.evaluate(view => (window as unknown as { screen_: { receive(view: object): void } }).screen_.receive(view), sends.answered);
  await expect(page.getByText("The PM is not running.")).toHaveCount(0);
  await expect(page.getByRole("link", { name: "the page" })).toHaveAttribute("href", "https://example.com/settings");
  await expect(page.locator(".words table tr")).toHaveCount(3);
  await expect(page.locator(".words ul li")).toHaveCount(2);
  await fits("answered");
});
