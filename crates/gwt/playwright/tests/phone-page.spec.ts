import { readFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { createHash } from "node:crypto";
import { gzipSync } from "node:zlib";
import { expect, type Page, test } from "@playwright/test";

const ORIGIN = "https://phone.test";
// The runner copies the tests to a folder that holds none of the phone's page.
const CRATE = path.join(process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT ?? path.resolve(__dirname, "../../../.."), "crates/gwt");
// Where `web-mobile/build.mjs` takes the files that are not the page's own.
const SHARED: Record<string, string> = {
  "vendor/tokens.css": "web/styles/tokens.css",
  "vendor/site.css": "web/styles/site.css",
  "vendor/site-motions.css": "web/styles/site-motions.css",
  "vendor/xterm.css": "web/vendor/xterm/xterm.css",
  "vendor/xterm.mjs": "web/vendor/xterm/xterm.mjs",
  "composer-files.js": "web/composer-files.js",
  "outbox.js": "web/outbox.js",
  "markdown-tree.js": "web-react/src/hosts/markdown-tree.js",
  "terminal-output-buffer.js": "web/terminal-output-buffer.js",
  "terminal-copy-shortcut.js": "web/terminal-copy-shortcut.js",
  "terminal-input-commit.js": "web/terminal-input-commit.js",
  "terminal-wheel-scroll.js": "web/terminal-wheel-scroll.js",
};
const TYPES: Record<string, string> = { ".mjs": "text/javascript", ".css": "text/css", ".js": "text/javascript", ".html": "text/html" };

const VIEW = {
  pm: { state: "limit", until: "2026-12-26T10:30:00Z" },
  problem: null,
  messages: [
    { id: "1", pm: false, text: "Put the settings on one page, and tell me when it is ready to look at.", at: "2026-12-26T07:58:00Z" },
    { id: "2", pm: true, text: "I split it into two tasks: the page itself, and moving the saved values. The first one is running now.\n\nThe second starts once the first is merged.", at: "2026-12-26T07:59:00Z" },
    { id: "3", pm: false, text: "Good. See https://example.com/a-very-long-address-without-any-place-to-break-it/and-more-of-it-after-that", at: "2026-12-26T08:50:00Z" },
    { id: "4", pm: true, text: "One question about the name of the page waits for you.", at: "2026-12-26T08:52:00Z" },
  ],
  questions: [
    {
      id: "name", question: "Which name should the settings page have?", why: "Both names fit. People asked for “Preferences” twice.", issue: 412,
      at: "2026-12-26T08:52:00Z", later: false, on_computer: false,
      options: [
        { label: "Settings", effect: "Nothing else changes", recommended: true },
        { label: "Preferences", effect: "The menu and the guide change too", recommended: false },
      ],
    },
    { id: "empty", question: "What should the empty list say?", why: "", issue: 415, at: "2026-12-26T08:10:00Z", later: true, on_computer: false, options: [] },
    {
      id: "updates", question: "Turn on automatic updates?", why: "The PM asked gwt to change a setting.", issue: null,
      at: "2026-12-25T06:00:00Z", later: false, on_computer: true, options: [{ label: "Yes", effect: "", recommended: false }],
    },
  ],
  tasks: [
    { issue: 412, title: "Put the settings on one page", state: "waiting", window: "w1" },
    { issue: 415, title: "Say what to do when a list is empty", state: "running", window: "w2" },
    { issue: 398, title: "Keep the saved values when the page moves to another place", state: "error", window: "w3" },
    { issue: 377, title: "Write the guide", state: "idle", window: null },
    { issue: null, title: "Codex", state: "stopped", window: "w4" },
  ],
};

/// Two questions that let gwt act: one press for what can be undone, and one
/// more for what cannot.
const DECIDE = [
  { label: "Approve", effect: "run it once", recommended: false },
  { label: "Decline", effect: "do not run it", recommended: false },
];
const ACTS = [
  {
    id: "update", question: "Allow the PM to download the update?", why: "gwt downloads gwt 9.190.0 and does not install it yet.\n\nWhere: gwt on this computer\n\nYou asked for the newest version.", issue: null,
    at: "2026-12-26T08:55:00Z", later: false, exact: true, on_computer: false, options: DECIDE,
    more: [{ label: "Exact request", text: 'update.download {"version":"9.190.0"}' }, { label: "Impact", text: "A download that is not installed can be thrown away." }],
  },
  {
    id: "theme", question: "Allow the PM to delete the theme “A guide for new people”?", why: "gwt deletes theme #12 for good. Its tasks stay.\n\nWhere: this project\n\nNobody has worked on it since spring.", issue: null,
    at: "2026-12-26T08:50:00Z", later: false, exact: true, on_computer: true, sure: "It can delete something, and gwt cannot bring that back.", options: DECIDE,
    more: [{ label: "Exact request", text: 'pm.theme.delete {"number":12}' }],
  },
];

/// The browser of the tests has a mouse, and the page then takes it for a
/// computer. Here it is a phone, unless a test says otherwise.
async function serve(page: Page, script = "", atDesk = false) {
  await page.addInitScript(atDesk => {
    const real = matchMedia.bind(window);
    window.matchMedia = query => (query.includes("pointer: fine")
      ? ({ matches: atDesk, addEventListener() {}, removeEventListener() {} } as unknown as MediaQueryList) : real(query));
  }, atDesk);
  await page.route(`${ORIGIN}/**`, async route => {
    const name = new URL(route.request().url()).pathname.slice(1) || "index.html";
    const file = path.join(CRATE, SHARED[name] ?? `web-mobile/${name}`);
    // Where the style sheet lies on the computer. The build puts it beside it.
    if (name === "site/people.png") return route.fulfill({ contentType: "image/png", body: await readFile(path.join(CRATE, "web/site/people.png")) });
    // The frame has no origin, so its script stands in the page.
    if (name === "screen.html") {
      const { screenPage } = await import(pathToFileURL(path.join(CRATE, "web-mobile/build.mjs")).href);
      return route.fulfill({ contentType: "text/html", body: await screenPage() });
    }
    const body = await readFile(file, "utf8").catch(() => null);
    if (body === null) return route.fulfill({ status: 404 });
    return route.fulfill({
      contentType: TYPES[path.extname(name)] ?? "text/plain",
      body: name === "index.html" ? body.replace(/<script type="module".*<\/script>/, script)
        // The browser of the tests has no edges of its own to keep free.
        : body.replace(/env\(safe-area-inset-(\w+)\)/g, "var(--edge-$1, 0px)"),
    });
  });
}

// iPhone Duo, closed: the clock and the battery stand in a strip on the right.
test("the first screen uses a phone whose clock is on the right", async ({ page }, info) => {
  await serve(page, '<script type="module" src="page.js"></script>');
  await page.addInitScript(() => {
    addEventListener("DOMContentLoaded", () => document.documentElement.style.setProperty("--edge-right", "84px"));
  });
  await page.setViewportSize({ width: 466, height: 678 });
  await page.goto(`${ORIGIN}/`);
  await expect(page.getByRole("heading", { name: "Scan the code on your computer" })).toBeVisible();
  await expect(page.locator(".mark svg")).toBeVisible();
  const box = async (name: string) => (await page.getByRole("button", { name }).boundingBox())!;
  for (const name of ["Scan with the camera", "Paste the code instead"]) {
    const { x, width } = await box(name);
    expect(Math.abs(x - (466 - x - width)), `${name} is in the middle`).toBeLessThanOrEqual(1);
  }
  const text = (await page.locator("main p").boundingBox())!;
  expect(text.x + text.width, "the text stays clear of the clock").toBeLessThanOrEqual(466 - 84);
  const shoot = async (name: string) => {
    const shot = info.outputPath(`phone-${name}.png`);
    await page.screenshot({ path: shot });
    await info.attach(`phone-${name}`, { path: shot, contentType: "image/png" });
  };
  await shoot("first-466");
  await page.getByRole("button", { name: "Paste the code instead" }).click();
  await shoot("paste-466");
  // A usual phone on its side keeps both edges free, and nothing moves.
  await page.setViewportSize({ width: 874, height: 402 });
  await page.evaluate(() => document.documentElement.style.setProperty("--edge-left", "84px"));
  const { x, width } = await box("Connect");
  expect(Math.abs(x - (874 - x - width))).toBeLessThanOrEqual(1);
  await shoot("paste-874");
});

const computer = (hostId: string, project: string, hostName: string, more = {}) =>
  ({ hostId, hostFingerprint: hostId, project, projectName: project, hostName, deviceId: `${hostId} ${project}`, expiresAt: 4e9, lastUsedAt: Date.UTC(2026, 11, 28, 3), mailbox: {}, ...more });

/// Put these computers into the page's storage. `last` is kept the way pages
/// before the list did.
async function keepComputers(page: Page, last: object | null, others: ReturnType<typeof computer>[]) {
  await page.goto(`${ORIGIN}/manifest.webmanifest`);
  await page.evaluate(async ({ last, others }) => {
    const database = await new Promise<IDBDatabase>((resolve, reject) => {
      const request = indexedDB.open("gwt-mobile", 1);
      request.onupgradeneeded = () => request.result.createObjectStore("computers");
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    const transaction = database.transaction("computers", "readwrite");
    const store = transaction.objectStore("computers");
    if (last) store.put(last, "current");
    for (const kept of others) store.put(kept, `computer:${JSON.stringify([kept.hostId, kept.hostFingerprint, kept.project])}`);
    await new Promise(resolve => (transaction.oncomplete = resolve));
    database.close();
  }, { last, others });
}

/// The page with a computer it knows and that lets it in at once.
async function serveKnown(page: Page, atDesk = false) {
  await serve(page, '<script type="module" src="page.js"></script>', atDesk);
  const script = (body: string) => ({ contentType: "text/javascript", body });
  await page.route(`${ORIGIN}/store.js`, route => route.fulfill(script(`
    const nothing = async () => {};
    export const [loadAsked, forgetAsked, saveAsked, addComputer, useComputer, forgetComputer, endComputer, noteComputer] = Array(8).fill(nothing);
    export const placeOf = ({ hostId, project }) => JSON.stringify([hostId, project]);
    export const endedOf = computer => ({ ...computer, ended: true });
    export const loadComputers = async () => [{ hostId: "computer", project: "example", expiresAt: 4e9 }];
  `)));
  await page.route(`${ORIGIN}/link.js`, async route => {
    const real = await readFile(path.join(CRATE, "web-mobile/link.js"), "utf8");
    return route.fulfill(script(`${real.replace("export async function connect(", "async function unused(")}
      export async function connect() {
        const frames = [
          { kind: "workspace_state", workspace: { tabs: [{ title: "example", workspace: { windows: [
            { id: "w1", title: "Shell", preset: "shell", z_index: 1 },
            { id: "w2", title: "Settings", preset: "settings", z_index: 2 },
          ] } }] } },
          { type: "pane_grid", id: "w1", cols: 80, rows: 24 },
          { kind: "terminal_snapshot", id: "w1", data_base64: btoa("ready for you") },
        ];
        const phone = (window.phone ??= { sent: [], connects: 0, without: null });
        phone.connects += 1;
        if (phone.connect === "wait") return new Promise(() => {});
        if (["ended", "computer"].includes(phone.connect)) throw new LinkFailure(phone.connect);
        const channel = { readyState: "open", send: text => phone.sent.push(JSON.parse(text)), close() {} };
        const peer = Object.assign(new EventTarget(), { connectionState: "connected", close() {} });
        phone.peer = peer;
        phone.turn = state => {
          peer.connectionState = state;
          peer.dispatchEvent(new Event("connectionstatechange"));
        };
        const follow = follower => {
          phone.receive = frame => follower.frame(JSON.stringify(frame));
          frames.filter(({ kind }) => kind !== phone.without).forEach(phone.receive);
        };
        return { connection: new Connection(peer, channel, { follow }, async () => {}) };
      }`));
  });
}

test("a phone that is let in shows the terminal", async ({ page }, info) => {
  await serveKnown(page);
  await page.addInitScript(() => {
    addEventListener("DOMContentLoaded", () => document.documentElement.style.setProperty("--edge-right", "84px"));
  });
  await page.setViewportSize({ width: 466, height: 678 });
  await page.goto(`${ORIGIN}/`);
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
  // Settings is no terminal, so there is nothing to choose from.
  await expect(page.getByRole("combobox", { name: "Terminal" })).toBeHidden();
  // A narrow font of the test machine would stay clear even without this room.
  await expect(page.locator(".terminal-view")).toHaveCSS("padding-right", "84px");
  const drawn = (await page.locator(".xterm-screen").boundingBox())!;
  expect(drawn.x + drawn.width, "80 columns stay clear of the clock").toBeLessThanOrEqual(466 - 84);
  const shot = info.outputPath("phone-terminal-466.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-terminal-466", { path: shot, contentType: "image/png" });
});

// mobile-remote-access FR-030, AC-041
test("a terminal used on the phone fits its screen", async ({ page }, info) => {
  await serveKnown(page);
  await page.addInitScript(() => {
    addEventListener("DOMContentLoaded", () => document.documentElement.style.setProperty("--edge-right", "84px"));
  });
  await page.setViewportSize({ width: 466, height: 678 });
  await page.goto(`${ORIGIN}/`);
  const view = page.locator(".terminal-view");
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
  const sizes = () => page.evaluate(() => (window as any).phone.sent.filter((frame: any) => frame.type === "terminal_size"));
  const receive = (frame: object) => page.evaluate(frame => (window as any).phone.receive(frame), frame);
  expect(await sizes(), "a phone that only looks changes nothing").toEqual([]);

  await view.click();
  await expect.poll(async () => (await sizes()).length).toBe(1);
  const [{ window: used, cols, rows }] = await sizes();
  expect(used).toBe("w1");
  await receive({ type: "pane_grid", id: "w1", cols, rows });
  await receive({ kind: "terminal_output", id: "w1", data_base64: btoa(`\r\n${"0123456789".repeat(12)}`) });
  await expect(page.locator(".xterm-rows > div")).toHaveCount(rows);
  const fits = () => view.evaluate(node => ({
    aside: node.scrollWidth - node.clientWidth,
    right: node.querySelector(".xterm-screen")!.getBoundingClientRect().right,
  }));
  expect((await fits()).aside, "nothing is read by moving sideways").toBeLessThanOrEqual(0);
  expect((await fits()).right, "the text stays clear of the clock").toBeLessThanOrEqual(466 - 84);
  const shot = info.outputPath("phone-terminal-fits-466.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-terminal-fits-466", { path: shot, contentType: "image/png" });

  // A line is typed: the screen is lower, and the program is left as it is.
  // The browser of the tests has no keyboard of its own to open.
  const keyboard = (height: number | null) => page.evaluate(height => {
    if (height) Object.defineProperty(visualViewport!, "height", { value: height, configurable: true });
    else delete (visualViewport as any).height;
    visualViewport!.dispatchEvent(new Event("resize"));
  }, height);
  const send = page.getByRole("button", { name: "Send" });
  await page.getByRole("textbox", { name: "Text to send" }).focus();
  await keyboard(380);
  await expect.poll(async () => (await send.boundingBox())!.y, "the line stands above the keyboard").toBeLessThan(380);
  await view.click();
  await page.waitForTimeout(400);
  expect(await sizes()).toHaveLength(1);
  const lowered = info.outputPath("phone-terminal-keyboard-466.png");
  await page.screenshot({ path: lowered });
  await info.attach("phone-terminal-keyboard-466", { path: lowered, contentType: "image/png" });
  // Turned with the keyboard open, it gets the lines it has without.
  await page.getByRole("textbox", { name: "Text to send" }).focus();
  await keyboard(390);
  await page.setViewportSize({ width: 430, height: 700 });
  await expect.poll(async () => (await sizes()).length).toBe(2);
  await keyboard(null);
  await page.waitForTimeout(400);
  expect(await sizes()).toHaveLength(2);
  await receive({ type: "pane_grid", id: "w1", ...(({ cols, rows }) => ({ cols, rows }))((await sizes()).at(-1)!) });
  // On its side the phone has room for other columns.
  await page.setViewportSize({ width: 800, height: 420 });
  await expect.poll(async () => (await sizes()).at(-1)!.cols).toBeGreaterThan(cols);
  expect(await sizes()).toHaveLength(3);

  // The computer took it back, until it is used here again.
  const { cols: wide, rows: low } = (await sizes()).at(-1)!;
  await receive({ type: "pane_grid", id: "w1", cols: wide, rows: low });
  await receive({ type: "pane_grid", id: "w1", cols: 160, rows: 40 });
  await page.setViewportSize({ width: 466, height: 678 });
  await page.waitForTimeout(400);
  expect(await sizes()).toHaveLength(3);
  await page.getByRole("button", { name: "Enter", exact: true }).click();
  await expect.poll(async () => (await sizes()).length).toBe(4);
});

// mobile-remote-access FR-056, AC-057
test("a finger reads the lines before, and the page stays where it is", async ({ page }, info) => {
  await serveKnown(page);
  await page.setViewportSize({ width: 390, height: 780 });
  await page.goto(`${ORIGIN}/`);
  const rows = page.locator(".xterm-rows");
  await expect(rows).toContainText("ready for you");
  const receive = (text: string) => page.evaluate(text => (window as any).phone.receive({ kind: "terminal_output", id: "w1", data_base64: btoa(text) }), text);
  await receive(Array.from({ length: 200 }, (_, line) => `\r\nline ${line + 1}.`).join(""));
  await expect(rows).toContainText("line 200.");
  const latest = page.getByRole("button", { name: "Latest" });
  await expect(latest).toBeHidden();
  const cdp = await page.context().newCDPSession(page);
  const swipe = async (from: number, to: number) => {
    const at = (y: number) => [{ x: 200, y }];
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: at(from) });
    for (let step = 1; step <= 8; step++) {
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: at(from + ((to - from) * step) / 8) });
    }
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  };
  await swipe(150, 450);
  await expect(latest).toBeVisible();
  await expect(rows).not.toContainText("line 200.");
  expect(await page.evaluate(() => [scrollY, document.documentElement.scrollHeight - innerHeight])).toEqual([0, 0]);
  const shot = info.outputPath("phone-terminal-above-390.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-terminal-above-390", { path: shot, contentType: "image/png" });
  // What comes meanwhile does not take the lines away.
  await page.waitForTimeout(1_500);
  const read = await rows.innerText();
  await receive("\r\nline 201.");
  await page.waitForTimeout(200);
  expect(await rows.innerText()).toBe(read);
  await latest.click();
  await expect(rows).toContainText("line 201.");
  await expect(latest).toBeHidden();
});

// mobile-remote-access FR-042, AC-042
test("the last screen stays while a lost connection comes back", async ({ page }, info) => {
  await serveKnown(page);
  await page.setViewportSize({ width: 466, height: 678 });
  await page.goto(`${ORIGIN}/`);
  const rowsText = page.locator(".xterm-rows");
  await expect(rowsText).toContainText("ready for you");
  const turn = (state: string) => page.evaluate(state => (window as any).phone.turn(state), state);
  const typed = () => page.evaluate(() => (window as any).phone.sent.filter((frame: any) => frame.type === "terminal_input"));
  const line = page.getByRole("textbox", { name: "Text to send" });
  const notice = page.getByText("Reconnecting. This may be old.");
  await expect(notice).toBeHidden();

  await turn("disconnected");
  await expect(rowsText).toContainText("ready for you");
  await line.fill("half written");
  await expect(notice, "a short one is not spoken of").toBeHidden();
  await page.getByRole("button", { name: "Send" }).click();
  await expect(notice, "who tries to send hears why it does not go").toBeVisible();
  await page.getByRole("button", { name: "Enter", exact: true }).click();
  expect(await typed(), "nothing is sent to a computer that is away").toEqual([]);
  await expect(line).toHaveValue("half written");
  const shot = info.outputPath("phone-reconnecting-466.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-reconnecting-466", { path: shot, contentType: "image/png" });

  await turn("failed");
  await expect(notice).toBeHidden();
  expect(await page.evaluate(() => (window as any).phone.connects)).toBe(2);
  await page.getByRole("button", { name: "Send" }).click();
  expect((await typed()).map((frame: any) => frame.data)).toEqual(["half written\r"]);
  await page.clock.install();

  // A computer that is there again but sends no screen: nothing old stays.
  await page.evaluate(() => { (window as any).phone.without = "terminal_snapshot"; });
  await turn("failed");
  await page.clock.runFor(2_500);
  await expect(notice).toBeHidden();
  await page.clock.runFor(1_000);
  await expect(notice).toBeVisible();
  await expect(rowsText).toContainText("ready for you");
  await page.clock.runFor(12_000);
  await expect(notice).toBeHidden();
  await expect(rowsText).not.toContainText("ready for you");
  await page.evaluate(() => { (window as any).phone.without = null; });
  await turn("failed");
  // It was lost for the third time in a row, which has a short pause.
  await page.clock.runFor(2_500);
  await expect(rowsText).toContainText("ready for you");

  // Longer than most: how it goes is said instead, and nothing old is left.
  // The time starts again when the phone is looked at again.
  await page.evaluate(() => { (window as any).phone.connect = "wait"; });
  await turn("failed");
  await page.clock.runFor(14_000);
  await expect(notice).toBeVisible();
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await expect(notice, "a person who comes back is not told at once").toBeHidden();
  await page.clock.runFor(14_000);
  await expect(notice).toBeVisible();
  await page.clock.runFor(1_500);
  await expect(page.getByRole("heading", { name: "Connecting to your computer" })).toBeVisible();
  await expect(rowsText).toHaveCount(0);

  await page.reload();
  await expect(rowsText).toContainText("ready for you");
  await page.evaluate(() => { (window as any).phone.connect = "ended"; });
  await turn("failed");
  await expect(page.getByRole("heading", { name: "This phone’s access has ended" })).toBeVisible();
  await expect(rowsText).toHaveCount(0);
});

// mobile-remote-access FR-062, AC-067
test("a connection that died without a word is noticed and made anew by itself", async ({ page }) => {
  await serveKnown(page);
  await page.setViewportSize({ width: 390, height: 780 });
  await page.goto(`${ORIGIN}/`);
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
  const asked = await page.evaluate(() => (window as any).phone.sent.filter(({ type }: any) => /^terminal_watch$|^project_open$/.test(type)));
  expect(asked[0].type, "only what is on the screen is sent, from the start").toBe("terminal_watch");
  expect(asked.filter(({ type }: any) => type === "terminal_watch").at(-1)).toEqual({ type: "terminal_watch", window: "w1" });

  // The browser goes on saying "connected", and not one byte arrives.
  await page.evaluate(() => {
    const still = new Map([["pair", { id: "pair", type: "candidate-pair", bytesReceived: 5 }]]);
    (window as any).phone.peer.getStats = async () => still;
  });
  await expect(page.getByText("Reconnecting. This may be old.")).toBeVisible({ timeout: 12_000 });
  await expect.poll(() => page.evaluate(() => (window as any).phone.connects), { timeout: 12_000 }).toBe(2);
  await expect(page.getByText("Reconnecting. This may be old.")).toBeHidden();
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
});

// mobile-remote-access FR-064, AC-069
test("an update of gwt is no fault, and nobody has to press anything", async ({ page }, info) => {
  await serveKnown(page);
  await page.setViewportSize({ width: 390, height: 780 });
  await page.clock.install();
  await page.goto(`${ORIGIN}/`);
  const rowsText = page.locator(".xterm-rows");
  const connects = () => page.evaluate(() => (window as any).phone.connects);
  await expect(rowsText).toContainText("ready for you");
  await page.evaluate(() => (window as any).phone.receive({ type: "updating", on: true }));
  const updating = page.getByText("gwt is updating on the computer. This page connects again by itself.");
  await expect(updating).toBeVisible();
  const shot = info.outputPath("phone-updating-390.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-updating-390", { path: shot, contentType: "image/png" });
  // Every key under the terminal is seen whole, also on the smallest phone.
  for (const width of [320, 390]) {
    await page.setViewportSize({ width, height: 780 });
    const cut = await page.locator(".keys button").evaluateAll(keys => keys.filter(key => {
      const box = key.getBoundingClientRect(), row = key.parentElement!.getBoundingClientRect();
      return box.left < row.left - 0.5 || box.right > row.right + 0.5 || key.scrollWidth > key.clientWidth;
    }).map(key => key.textContent));
    expect(cut, `at ${width} px`).toEqual([]);
  }

  await page.evaluate(() => {
    (window as any).phone.connect = "computer";
    (window as any).phone.turn("failed");
  });
  await page.clock.runFor(60_000);
  await expect.poll(connects, "it goes on asking").toBeGreaterThan(5);
  await expect(updating).toBeVisible();
  await expect(rowsText, "the last screen can be read meanwhile").toContainText("ready for you");
  await expect(page.getByRole("heading", { name: /Connecting|did not answer/ })).toHaveCount(0);
  await page.evaluate(() => { (window as any).phone.connect = null; });
  await page.clock.runFor(6_000);
  await expect(updating).toBeHidden();
  await expect(rowsText).toContainText("ready for you");

  // One that ends without a word is asked again by itself, too.
  await page.evaluate(() => {
    (window as any).phone.connect = "computer";
    (window as any).phone.turn("failed");
  });
  await page.clock.runFor(30_000);
  await expect(page.getByRole("heading", { name: /did not answer/ })).toBeVisible();
  await page.evaluate(() => { (window as any).phone.connect = null; });
  await page.clock.runFor(61_000);
  await expect(rowsText).toContainText("ready for you");
});

// mobile-remote-access FR-042, AC-042
test("a connection that breaks again and again is made anew less and less often", async ({ page }, info) => {
  await serveKnown(page);
  await page.setViewportSize({ width: 390, height: 780 });
  await page.clock.install();
  await page.goto(`${ORIGIN}/`);
  const rowsText = page.locator(".xterm-rows");
  const connects = () => page.evaluate(() => (window as any).phone.connects);
  const lose = () => page.evaluate(() => (window as any).phone.turn("failed"));
  const isBack = async (after: number, times: number) => {
    await page.clock.runFor(after);
    await expect.poll(connects).toBe(times);
    await page.clock.runFor(500);
    await expect(rowsText).toContainText("ready for you");
  };
  await isBack(500, 1);
  await lose();
  await isBack(100, 2);
  await lose();
  await isBack(100, 3);
  await lose();
  await page.clock.runFor(1_500);
  expect(await connects(), "the third time it waits").toBe(3);
  await isBack(1_000, 4);
  await lose();
  await isBack(5_500, 5);
  await lose();
  await isBack(15_500, 6);

  // A longer pause is said, and the person need not wait for it.
  await lose();
  await page.clock.runFor(16_000);
  await expect(page.getByRole("heading", { name: "Connecting to your computer" })).toBeVisible();
  await expect(page.getByText("The connection keeps breaking.")).toBeVisible();
  expect(await connects()).toBe(6);
  const shot = info.outputPath("phone-pause-390.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-pause-390", { path: shot, contentType: "image/png" });
  await page.getByRole("button", { name: "Try now" }).click();
  await isBack(100, 7);
  // Neither does a person who comes back from another app.
  await lose();
  await page.clock.runFor(1_000);
  expect(await connects()).toBe(7);
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await isBack(100, 8);

  // One that stayed for a minute comes back at once.
  await page.clock.runFor(61_000);
  await lose();
  await isBack(100, 9);
});

test("a page that cannot open does not blame the computer", async ({ page }, info) => {
  await serveKnown(page);
  await page.route(`${ORIGIN}/terminal.js`, route => route.fulfill({ status: 404 }));
  await page.setViewportSize({ width: 390, height: 780 });
  await page.goto(`${ORIGIN}/`);
  await expect(page.getByRole("heading", { name: "gwt could not open on this phone" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Open again" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Scan a code" })).toHaveCount(0);
  const shot = info.outputPath("phone-page-failed-390.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-page-failed-390", { path: shot, contentType: "image/png" });
});

test("the phone moves while it connects, and says what to try when it cannot", async ({ page }, info) => {
  await serveKnown(page);
  const connect = async (body: string) => {
    await page.route(`${ORIGIN}/link.js`, async route => {
      const real = await readFile(path.join(CRATE, "web-mobile/link.js"), "utf8");
      return route.fulfill({
        contentType: "text/javascript",
        body: `${real.replace("export async function connect(", "async function unused(")}\nexport async function connect(_, { onStage }) { ${body} }`,
      });
    });
    await page.goto(`${ORIGIN}/`);
  };
  const shoot = async (name: string) => {
    const shot = info.outputPath(`phone-${name}-466.png`);
    await page.screenshot({ path: shot });
    await info.attach(`phone-${name}-466`, { path: shot, contentType: "image/png" });
  };
  const moving = (selector: string) =>
    page.locator(selector).first().evaluate(node => node.getAnimations().map(animation => (animation as CSSAnimation).animationName));
  await page.setViewportSize({ width: 466, height: 678 });
  await connect('onStage("answered"); return new Promise(() => {});');
  await expect(page.getByText("Connecting to your computer")).toBeVisible();
  expect(await moving(".mark i")).toEqual(["dots"]);
  expect(await moving(".checks .now i")).toEqual(["turn"]);
  await shoot("connecting");
  await page.emulateMedia({ reducedMotion: "reduce" });
  expect(await moving(".checks .now i"), "less motion only fades").toEqual(["glow"]);

  await connect('throw Object.assign(new LinkFailure("ended"), { kind: "computer" });');
  await expect(page.getByText("Check that the date and time")).toBeInViewport({ ratio: 1 });
  await shoot("no-answer");
  await page.clock.install();
  await connect('throw Object.assign(new LinkFailure("direct"), { networks: { phone: "IPv6", computer: "IPv4" } });');
  await page.clock.runFor(20_000);
  await expect(page.getByText("Or switch between Wi-Fi and mobile data")).toBeInViewport({ ratio: 1 });
  await expect(page.getByText("Answered, IPv4")).toBeVisible();
  await shoot("blocked");
  // Each press shows at once that it was taken, and lands on what is seen.
  for (const [name, next] of [["Try again", "Connecting to your computer"], ["Cancel", "Your computers"], [/^Your computer /, "Connecting to your computer"]] as const) {
    await page.getByRole("button", { name, exact: true }).click();
    await expect(page.getByRole("heading", { name: next })).toBeVisible();
  }
});

test("Try again needs no word from the phone's storage", async ({ page }) => {
  await serveKnown(page);
  await page.route(`${ORIGIN}/store.js`, route => route.fulfill({
    contentType: "text/javascript",
    body: `
      const nothing = async () => {};
      export const [forgetAsked, saveAsked, addComputer, useComputer, forgetComputer, endComputer, noteComputer] = Array(7).fill(nothing);
      export const placeOf = ({ hostId, project }) => JSON.stringify([hostId, project]);
    export const endedOf = computer => ({ ...computer, ended: true });
      let asked = 0;
      const once = value => (asked++ < 2 ? Promise.resolve(value) : new Promise(() => {}));
      export const loadAsked = () => once(null);
      export const loadComputers = () => once([{ hostId: "computer", project: "example", expiresAt: 4e9 }]);`,
  }));
  await page.route(`${ORIGIN}/link.js`, async route => {
    const real = await readFile(path.join(CRATE, "web-mobile/link.js"), "utf8");
    return route.fulfill({
      contentType: "text/javascript",
      body: `${real.replace("export async function connect(", "async function unused(")}
        let tries = 0;
        export async function connect() { if (tries++) return new Promise(() => {}); throw new LinkFailure("computer"); }`,
    });
  });
  await page.goto(`${ORIGIN}/`);
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(page.getByRole("heading", { name: "Connecting to your computer" })).toBeVisible();
});

// mobile-remote-access FR-034, AC-032: what a connected phone shows of its
// project. The link to the PC has tests of its own.
test("the phone's project page fits a phone", async ({ page }, info) => {
  // Without its script the page would ask for a computer to connect to.
  await serve(page);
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
    const asked: object[] = [];
    const ask = async (what: object) => void asked.push(what);
    // The computer has the first file, and the other one is still on its way.
    const upload = ({ name, size }: File) => new Promise(resolve => name === "shot.png" && resolve({ upload_id: "u1", filename: name, size }));
    const screen = new ProjectScreen(element, { ask, upload, kept: keptWords(), now: () => new Date("2026-12-26T09:00:00Z") });
    document.getElementById("page")!.replaceChildren(screen.node);
    screen.follows(true);
    screen.receive(view);
    screen.offer([{ id: "specs", name: "Specs" }], true);
    Object.assign(window, { asked, project: screen });
  }, VIEW);

  const tabs = page.getByRole("navigation", { name: "Screens" });
  const shoot = async (name: string) => {
    for (const [width, height] of [[390, 780], [360, 640], [320, 568]]) {
      await page.setViewportSize({ width, height });
      await expect(tabs).toBeInViewport({ ratio: 1 });
      const wide = await page.locator("body").evaluate(body =>
        [...body.querySelectorAll("*")].filter(node => node.getBoundingClientRect().right > innerWidth + 1).map(node => node.className || node.tagName));
      expect(wide, `${name} stays inside ${width}px`).toEqual([]);
      // The list scrolls inside the page; the page itself does not.
      expect(await page.evaluate(() => document.documentElement.scrollHeight - innerHeight), `${name} has one scrollbar at ${width}px`).toBeLessThanOrEqual(0);
      const shot = info.outputPath(`phone-${name}-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`phone-${name}-${width}`, { path: shot, contentType: "image/png" });
    }
  };

  await expect(page.getByText("The PM has reached its usage limit until")).toBeVisible();
  await shoot("pm");
  // pm-conversation-home FR-020, AC-075
  const wrote = { id: "5", pm: false, text: "Pictures cannot be pasted here.", at: "2026-12-26T08:58:00Z", sent: "read" };
  const atWork = { ...VIEW, pm: { state: "ready" }, working: true, messages: [...VIEW.messages, wrote] };
  await page.evaluate(view => (window as any).project.receive(view), atWork);
  const sign = page.getByText("It read your message and is at work.");
  await sign.scrollIntoViewIfNeeded();
  await expect(sign).toBeInViewport({ ratio: 1 });
  await shoot("pm-at-work");
  await page.evaluate(view => (window as any).project.receive(view), VIEW);
  // mobile-remote-access FR-054, AC-059
  await expect(page.getByRole("button", { name: "Attach photos or files" })).toBeInViewport({ ratio: 1 });
  const long = "A recording of the whole screen with a name that is much longer than a phone is wide.mov";
  await page.locator('input[type="file"]').setInputFiles(["shot.png", long].map(name => ({ name, mimeType: "image/png", buffer: Buffer.from("x") })));
  const chosen = page.getByRole("list", { name: "Files to send" });
  await expect(chosen.getByRole("listitem")).toHaveCount(2);
  await expect(chosen.getByText("Adding…")).toHaveCount(1);
  await expect(page.getByRole("button", { name: "Send" })).toBeDisabled();
  await shoot("pm-files");
  await page.getByRole("button", { name: `Remove ${long}` }).click();
  await page.getByRole("button", { name: "Send" }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { asked: object[] }).asked.pop())).toEqual({ ask: "tell", text: "", files: [{ upload_id: "u1", filename: "shot.png", size: 1 }] });
  await expect(chosen).toBeHidden();

  await tabs.getByRole("button", { name: "Needs you" }).click();
  await expect(tabs.getByRole("button", { name: "Needs you" })).toContainText("2");
  await expect(page.getByText("Answer this one on your computer.")).toBeAttached();
  await shoot("questions");
  await page.getByRole("button", { name: "Settings" }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { asked: object[] }).asked)).toEqual([{ ask: "choose", question: "name", option: 0 }]);

  // mobile-remote-access FR-065, AC-070
  await page.evaluate(view => (window as any).project.receive(view), { ...VIEW, questions: ACTS });
  await expect(page.getByText("gwt 9.190.0")).toBeVisible();
  await shoot("acts");
  const risky = page.locator("article", { hasText: "theme #12" });
  await risky.getByText("Details").click();
  await shoot("acts-details");
  // A list that just changed takes no press for a moment, as the finger may
  // have been on its way to what stood there before.
  await page.waitForTimeout(800);
  await risky.getByRole("button", { name: /^Approve/ }).click();
  const twice = page.getByRole("group", { name: "Are you sure?" });
  await expect(twice).toContainText("gwt cannot bring that back");
  await shoot("acts-sure");
  await page.waitForTimeout(800);
  await twice.getByRole("button", { name: "Cancel" }).click();
  await expect(twice).toBeHidden();
  const choices = () => page.evaluate(() => (window as unknown as { asked: object[] }).asked.slice(1));
  expect(await choices()).toEqual([]);
  await page.waitForTimeout(800);
  await risky.getByRole("button", { name: /^Approve/ }).click();
  await page.waitForTimeout(800);
  await twice.getByRole("button", { name: "Approve" }).click();
  await expect.poll(choices).toEqual([{ ask: "choose", question: "theme", option: 0, sure: true }]);

  await tabs.getByRole("button", { name: "Tasks" }).click();
  await expect(page.locator(".pane > .tasks > li > .task")).toHaveCount(2);
  await expect(page.getByText("Problem · #398")).toBeHidden();
  await shoot("tasks");
  await page.getByText("Not running: 3").click();
  await expect(page.getByText("Problem · #398")).toBeVisible();
  await shoot("tasks-all");
});

// mobile-remote-access FR-054, AC-089
test("a picture pasted while the computer is away can be taken out again", async ({ page }) => {
  await serveKnown(page);
  await page.goto(`${ORIGIN}/`);
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
  await page.evaluate(view => {
    const { receive } = (window as any).phone;
    receive({ kind: "computer", name: "Mac", os: "macos", screens: [], pm_files: true, pm_once: true });
    receive({ kind: "mobile_project", ...view, pm: { state: "ready" } });
  }, VIEW);
  await page.getByRole("navigation", { name: "Screens" }).getByRole("button", { name: "PM", exact: true }).click();
  await page.evaluate(() => (window as any).phone.turn("disconnected"));
  await page.getByRole("textbox", { name: "Message to the PM" }).evaluate(field => {
    const clipboardData = new DataTransfer();
    clipboardData.items.add(new File(["away"], "image.png", { type: "image/png" }));
    field.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
  });
  const waiting = page.getByRole("list", { name: "Files to send" });
  await expect(waiting.getByRole("listitem")).toHaveCount(1);
  await waiting.getByRole("button", { name: "Remove image.png" }).click();
  await expect(waiting).toBeHidden();
});

// mobile-remote-access FR-054, AC-089: from the paste to what the computer gets.
// The browser makes the paste here, not a finger on a real phone.
test("a pasted picture reaches the computer once, after Send and over a new connection", async ({ page }, info) => {
  const problems: string[] = [];
  page.on("console", message => message.type() === "error" && problems.push(message.text()));
  page.on("pageerror", error => problems.push(String(error)));
  await serve(page);
  await page.setViewportSize({ width: 390, height: 780 });
  await page.goto(`${ORIGIN}/`);
  await page.evaluate(async view => {
    document.documentElement.dataset.theme = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
    const [project, files] = ["/project.js", "/uploads.js"];
    const { Asks, ProjectScreen, keptWords } = await import(project);
    const { Uploads } = await import(files);
    const element = (name: string, props = {}, ...children: Node[]) => {
      const node = Object.assign(document.createElement(name), props);
      node.append(...children);
      return node;
    };
    const uploads = new Uploads();
    // The computer: what it was asked, and what it keeps of whole files.
    const computer = { told: [] as object[], kept: {} as Record<string, string>, writes: true };
    let asks: any, now: any = null;
    const connect = (takesFiles = true) => {
      let open: any = null;
      const send = (frame: any) => {
        if (now !== send) return;
        if (frame.type === "project_ask") {
          computer.told.push(frame.ask);
          setTimeout(() => asks.receive({ id: frame.id, error: null }));
        } else if (frame.type === "screen_upload") open = { ...frame, data: "" };
        else if (!frame.data_base64) open = null;
        else {
          open.data += atob(frame.data_base64);
          if (!computer.writes) return;
          const { id, name, size, data } = open;
          setTimeout(() => {
            uploads.receive({ id, written: data.length });
            if (data.length < size) return;
            computer.kept[`${name}-${id}`] = data;
            uploads.receive({ id, upload_id: `${name}-${id}` });
          });
        }
      };
      now = send;
      asks = new Asks(send);
      uploads.follows(send);
      screen.follows(true);
      screen.offer([{ id: "specs", name: "Specs" }], takesFiles, true);
      uploads.takes(takesFiles);
      // It says what it got before, as the phone asks for nothing twice.
      const got = computer.told.map(({ name, text }: any) => ({ id: name, name, pm: false, text, at: "2026-12-26T08:55:00Z", sent: "read" }));
      screen.receive({ ...view, messages: [...view.messages, ...got] });
    };
    const lose = () => {
      const lost = now;
      now = null;
      screen.follows(false);
      asks.end();
      uploads.ended(lost);
    };
    const screen = new ProjectScreen(element, { ask: (ask: object) => asks.ask(ask), upload: (file: File, signal: AbortSignal) => uploads.forMessage(file, signal), kept: keptWords() });
    document.getElementById("page")!.replaceChildren(screen.node);
    connect();
    Object.assign(window, { computer, connect, lose });
  }, { ...VIEW, pm: { state: "ready" } });

  const message = page.getByRole("textbox", { name: "Message to the PM" });
  const send = page.getByRole("button", { name: "Send", exact: true });
  const waiting = page.getByRole("list", { name: "Files to send" });
  const paste = (content: string) => message.evaluate((field, content) => {
    const clipboardData = new DataTransfer();
    clipboardData.items.add(new File([content], "image.png", { type: "image/png" }));
    // The same picture is in both lists, as in Safari.
    if (clipboardData.files.length !== 1 || clipboardData.items.length !== 1) throw new Error("not in both lists");
    field.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
  }, content);
  const computer = () => page.evaluate(() => (window as any).computer);

  await message.fill("Look at this");
  await page.evaluate(() => ((window as any).computer.writes = false));
  await paste("first");
  await paste("second");
  await expect(waiting.getByRole("listitem")).toHaveCount(2);
  await expect(send).toBeDisabled();
  await expect(message).toHaveValue("Look at this");
  const shot = info.outputPath("phone-pm-pasted-390.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-pm-pasted-390", { path: shot, contentType: "image/png" });
  await waiting.getByRole("button", { name: "Remove image.png" }).first().click();
  await expect(waiting.getByRole("listitem")).toHaveCount(1);

  await page.evaluate(() => (window as any).lose());
  await expect(send).toBeDisabled();
  await page.evaluate(() => {
    (window as any).computer.writes = true;
    (window as any).connect();
  });
  await expect(send).toBeEnabled();
  expect((await computer()).told).toEqual([]);
  await send.click();
  await expect(waiting).toBeHidden();
  const first = await computer();
  expect(first.told).toMatchObject([{ ask: "tell", text: "Look at this", files: [{ filename: "image.png", size: 6 }] }]);
  expect(Object.values(first.kept)).toEqual(["second"]);
  expect(Object.keys(first.kept)).toEqual([first.told[0].files[0].upload_id]);

  await paste("alone");
  await expect(send).toBeEnabled();
  await send.click();
  await expect.poll(async () => (await computer()).told.length).toBe(2);
  const second = await computer();
  expect(second.told[1]).toMatchObject({ ask: "tell", text: "", files: [{ size: 5 }] });
  expect(second.kept[second.told[1].files[0].upload_id]).toBe("alone");

  await page.evaluate(() => {
    (window as any).lose();
    (window as any).connect(false);
  });
  await message.fill("Words stay");
  await paste("unwanted");
  await expect(waiting).toContainText("need a newer gwt on your computer");
  await expect(send, "the words do not go alone").toBeDisabled();
  const old = info.outputPath("phone-pm-not-pasted-390.png");
  await page.screenshot({ path: old });
  await info.attach("phone-pm-not-pasted-390", { path: old, contentType: "image/png" });
  const reason = waiting.getByText("need a newer gwt");
  expect(await reason.evaluate(node => node.scrollWidth - node.clientWidth), "all of the reason can be read").toBeLessThanOrEqual(0);
  await waiting.getByRole("button", { name: "Remove image.png" }).click();
  await expect(send).toBeEnabled();
  await expect(message).toHaveValue("Words stay");
  expect((await computer()).told).toHaveLength(2);

  // One that the browser names and does not hand over, then chosen with "+".
  await page.evaluate(() => {
    (window as any).lose();
    (window as any).connect();
  });
  await message.evaluate(field => {
    const event = new ClipboardEvent("paste", { bubbles: true, cancelable: true });
    const clipboardData = { files: [], types: ["Files"], items: [{ kind: "file", type: "image/png", getAsFile: () => null }], getData: () => "" };
    Object.defineProperty(event, "clipboardData", { value: clipboardData });
    field.dispatchEvent(event);
  });
  await expect(waiting).toContainText("could not read it. Use + to choose it instead.");
  await expect(send).toBeDisabled();
  await message.press("ControlOrMeta+Enter");
  await expect(message).toHaveValue("Words stay");
  expect((await computer()).told, "the words do not go alone").toHaveLength(2);
  const unread = info.outputPath("phone-pm-unread-390.png");
  await page.screenshot({ path: unread });
  await info.attach("phone-pm-unread-390", { path: unread, contentType: "image/png" });
  await waiting.getByRole("button", { name: "Remove Pasted file" }).click();
  // More than one message takes, with so many there that the list scrolls.
  const pasteMany = (count: number) => message.evaluate((field, count) => {
    const clipboardData = new DataTransfer();
    for (let at = 0; at < count; at += 1) clipboardData.items.add(new File(["many"], `${at}.png`, { type: "image/png" }));
    field.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
  }, count);
  await pasteMany(10);
  await expect(send).toBeEnabled();
  await waiting.evaluate(list => (list.scrollTop = list.scrollHeight));
  await pasteMany(7);
  await expect(waiting.getByText("Add up to 16 files to one message.")).toBeInViewport({ ratio: 1 });
  const row = waiting.getByRole("listitem").first();
  expect(await row.evaluate(node => node.scrollHeight - node.clientHeight), "no word of the reason is cut").toBeLessThanOrEqual(0);
  await expect(send).toBeDisabled();
  const tooMany = info.outputPath("phone-pm-too-many-390.png");
  await page.screenshot({ path: tooMany });
  await info.attach("phone-pm-too-many-390", { path: tooMany, contentType: "image/png" });
  await waiting.getByRole("button", { name: "Remove 7 files" }).click();
  await expect(send).toBeEnabled();
  for (let left = 10; left; left -= 1) await waiting.getByRole("button").first().click();
  await page.locator('input[type="file"]').setInputFiles({ name: "chosen.png", mimeType: "image/png", buffer: Buffer.from("chosen") });
  await expect(send).toBeEnabled();
  await send.click();
  await expect.poll(async () => (await computer()).told.length).toBe(3);
  const third = await computer();
  expect(third.told[2]).toMatchObject({ ask: "tell", text: "Words stay", files: [{ filename: "chosen.png", size: 6 }] });
  expect(third.kept[third.told[2].files[0].upload_id]).toBe("chosen");
  expect(problems).toEqual([]);
});

// mobile-remote-access FR-043, AC-043
test("a phone chooses between several computers, and nothing of one shows in another", async ({ page }, info) => {
  await serve(page, '<script type="module" src="page.js"></script>');
  await page.route(`${ORIGIN}/link.js`, async route => {
    const real = await readFile(path.join(CRATE, "web-mobile/link.js"), "utf8");
    return route.fulfill({
      contentType: "text/javascript",
      body: `${real.replace("export async function connect(", "async function unused(")}
        export async function connect({ hostId, project, deviceId }) {
          (window.asked ??= []).push(deviceId);
          if (hostId === "windows") throw new LinkFailure("computer");
          const peer = Object.assign(new EventTarget(), { connectionState: "connected", close() { (window.ended ??= []).push(deviceId); } });
          const channel = { readyState: "open", send() {}, close() {} };
          const frames = [
            { kind: "workspace_state", workspace: { tabs: [{ title: project, workspace: { windows: [{ id: "w1", title: "Shell", preset: "shell", z_index: 1 }] } }] } },
            { type: "pane_grid", id: "w1", cols: 60, rows: 24 },
            { kind: "terminal_snapshot", id: "w1", data_base64: btoa("screen of " + deviceId) },
          ];
          return { connection: new Connection(peer, channel, { follow: follower => frames.forEach(frame => follower.frame(JSON.stringify(frame))) }, async () => {}) };
        }`,
    });
  });
  // What an earlier page kept, and what this one did.
  await keepComputers(page, computer("6th", "gwt", "6th", { projectName: undefined, lastUsedAt: undefined }), [
    computer("7th", "gwt", "7th"),
    computer("7th", "a-project-with-a-long-name-that-has-no-place-to-break-it", "7th"),
    computer("windows", "gwt", "Windows"),
    computer("long", "開発の記録", "開発用のとても長い名前のコンピューター", { ended: true }),
  ]);
  const shoot = async (name: string, [width, height] = [390, 780]) => {
    await page.setViewportSize({ width, height });
    const wide = await page.locator("body").evaluate(body =>
      [...body.querySelectorAll("*:not(.terminal-view *)")].filter(node => node.getBoundingClientRect().right > innerWidth + 1).map(node => node.className || node.tagName));
    expect(wide, `${name} stays inside ${width}px`).toEqual([]);
    const shot = info.outputPath(`phone-${name}-${width}.png`);
    await page.screenshot({ path: shot });
    await info.attach(`phone-${name}-${width}`, { path: shot, contentType: "image/png" });
  };
  await page.goto(`${ORIGIN}/`);
  const rows = page.locator(".computers li");
  await expect(rows).toHaveCount(5);
  await expect(rows.first()).toContainText("6th");
  for (const size of [[390, 780], [360, 640], [320, 568]]) await shoot("computers", size);

  // The first one, which only the earlier page knew.
  await rows.first().getByRole("button", { name: /^6th/ }).click();
  await expect(page.locator(".xterm-rows")).toContainText("screen of 6th gwt");
  await expect(page.locator(".session-title")).toHaveText("6thgwt");
  await page.getByRole("textbox", { name: "Text to send" }).fill("for 6th only");
  await shoot("connected");
  await page.reload();
  await expect(page.locator(".xterm-rows"), "a reload comes back to it").toContainText("screen of 6th gwt");
  await page.getByRole("textbox", { name: "Text to send" }).fill("for 6th only");
  await page.getByRole("button", { name: "Your computers" }).click();
  await expect(rows).toHaveCount(5);
  expect(await page.evaluate(() => (window as any).ended), "nothing stays connected behind the list").toEqual(["6th gwt"]);

  await page.getByRole("button", { name: /^7th gwt/ }).click();
  await expect(page.locator(".xterm-rows")).toContainText("screen of 7th gwt");
  await expect(page.getByRole("textbox", { name: "Text to send" })).toHaveValue("");
  await page.getByRole("button", { name: "Your computers" }).click();

  await page.getByRole("button", { name: /^Windows/ }).click();
  await expect(page.getByRole("heading", { name: "Windows did not answer" })).toBeVisible({ timeout: 15_000 });
  await page.getByRole("button", { name: "Your computers" }).click();
  await expect(rows.filter({ hasText: "Did not answer" })).toHaveCount(1);
  await expect(rows).toHaveCount(5);
  await shoot("computers-no-answer");

  await page.getByRole("button", { name: /^6th/ }).click();
  await expect(page.getByRole("textbox", { name: "Text to send" }), "what was typed waits where it was typed").toHaveValue("for 6th only");
  await page.getByRole("button", { name: "Your computers" }).click();
  await page.getByRole("button", { name: "Edit 6th (gwt)" }).click();
  await shoot("computer-name");
  await page.getByRole("button", { name: "Remove from this phone" }).click();
  await shoot("computer-remove");
  await page.getByRole("button", { name: "Remove", exact: true }).click();
  await expect(rows).toHaveCount(4);
  await page.reload();
  await expect(rows).toHaveCount(4);
  await expect(page.getByRole("button", { name: /^6th/ })).toHaveCount(0);
});

// mobile-remote-access FR-044, AC-044
test("in a browser on another computer the person types into the terminal", async ({ page }, info) => {
  await page.addInitScript(() => {
    const copied: string[] = [];
    Object.defineProperty(navigator, "userAgentData", { value: { platform: "Windows" } });
    Object.defineProperty(navigator, "clipboard", { value: { writeText: async (text: string) => void copied.push(text) } });
    Object.assign(window, { copied });
  });
  await serveKnown(page, true);
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${ORIGIN}/`);
  const rows = page.locator(".xterm-rows");
  await expect(rows).toContainText("ready for you");
  await expect(page.getByRole("textbox", { name: "Text to send" })).toBeHidden();
  const typed = () => page.evaluate(() =>
    (window as any).phone.sent.filter((frame: any) => frame.type === "terminal_input").map((frame: any) => frame.data).join(""));
  // The text itself takes no press.
  const terminal = page.locator(".xterm-screen");
  await terminal.click();
  await page.keyboard.type("ls");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Control+C");
  await expect.poll(typed).toBe("ls\r\x03");
  // Selected text is copied, and the program goes on.
  await terminal.dblclick({ position: { x: 12, y: 6 } });
  await page.keyboard.press("Control+C");
  await expect.poll(() => page.evaluate(() => (window as any).copied)).toEqual(["ready"]);
  expect(await typed()).toBe("ls\r\x03");
  await page.keyboard.press("Control+C");
  await expect.poll(typed).toBe("ls\r\x03\x03");
  // gwt on the computer answers what a program asks its terminal.
  await page.evaluate(() => (window as any).phone.receive({ kind: "terminal_output", id: "w1", data_base64: btoa("\x1b[c\x1b[6n\x1b]11;?\x07 asked") }));
  await expect(rows).toContainText("asked");
  expect(await typed()).toBe("ls\r\x03\x03");
  const shot = info.outputPath("computer-terminal-1280.png");
  await page.screenshot({ path: shot });
  await info.attach("computer-terminal-1280", { path: shot, contentType: "image/png" });
});

// mobile-remote-access FR-045, AC-045
test("what waits on every computer is answered in the list, each at its own", async ({ page }, info) => {
  await serve(page, '<script type="module" src="page.js"></script>');
  await page.route(`${ORIGIN}/link.js`, async route => {
    const real = await readFile(path.join(CRATE, "web-mobile/link.js"), "utf8");
    return route.fulfill({
      contentType: "text/javascript",
      // Each computer keeps what it was sent, and sends what it was asked for.
      body: `${real.replace("export async function connect(", "async function unused(")}
        const VIEW = ${JSON.stringify(VIEW)};
        window.hosts = {};
        export async function connect({ hostId, deviceId }) {
          if (hostId === "windows" || window.dead === hostId) throw new LinkFailure("computer");
          let follower;
          const host = (window.hosts[hostId] = {
            sent: [], open: true, connects: (window.hosts[hostId]?.connects ?? 0) + 1,
            questions: VIEW.questions.map(question => question.id === "updates" ? { ...question, on_computer: false, options: [] } : question),
            receive: frame => follower.frame(JSON.stringify(frame)),
            show: () => host.receive({ kind: "mobile_project", ...VIEW, questions: host.questions }),
            asks: () => host.sent.filter(({ type }) => type === "project_ask"),
            lose: () => connection.close(),
            get peer() { return peer; },
          });
          const answer = {
            terminals: ({ on }) => on && [
              { kind: "workspace_state", workspace: { tabs: [{ title: "gwt", workspace: { windows: [{ id: "w1", title: "Shell", preset: "shell", z_index: 1 }] } }] } },
              { type: "pane_grid", id: "w1", cols: 60, rows: 24 },
              { kind: "terminal_snapshot", id: "w1", data_base64: btoa("screen of " + deviceId) },
            ].forEach(host.receive),
            project_open: () => {
              host.receive({ kind: "computer", name: hostId, os: "macos", quiet: true });
              host.show();
            },
          };
          const channel = { readyState: "open", close() {}, send(text) {
            const frame = JSON.parse(text);
            host.sent.push(frame);
            answer[frame.type]?.(frame);
          } };
          const peer = Object.assign(new EventTarget(), { connectionState: "connected", close() { host.open = false; } });
          const connection = new Connection(peer, channel, { follow: of => { follower = of; } }, async () => {});
          return { connection };
        }`,
    });
  });
  const quiet = { quiet: true, os: "macos" };
  await keepComputers(page, null, [
    computer("6th", "gwt", "6th", quiet),
    computer("7th", "gwt", "7th", quiet),
    computer("windows", "gwt", "Windows", { quiet: true, os: "windows" }),
    computer("office", "gwt", "Office"),
  ]);
  const at = (host: string, look: string) => page.evaluate(`(host => (${look}))(window.hosts["${host}"])`);
  const shoot = async (name: string, sizes = [[390, 780], [320, 568]]) => {
    for (const [width, height] of sizes) {
      await page.setViewportSize({ width, height });
      const wide = await page.locator("body").evaluate(body =>
        [...body.querySelectorAll("*:not(.terminal-view *)")].filter(node => node.getBoundingClientRect().right > innerWidth + 1).map(node => node.className || node.tagName));
      expect(wide, `${name} stays inside ${width}px`).toEqual([]);
      const shot = info.outputPath(`phone-${name}-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`phone-${name}-${width}`, { path: shot, contentType: "image/png" });
    }
  };
  // A press right after the questions moved is not taken.
  const still = () => page.waitForTimeout(800);

  await page.goto(`${ORIGIN}/`);
  const rows = page.locator(".computers li");
  await expect(rows.filter({ hasText: "Mac · 2 need you" })).toHaveCount(2);
  await expect(rows.filter({ hasText: "Windows" })).toContainText("Did not answer");
  await expect(rows.filter({ hasText: "Office" })).toContainText("Not checked");
  expect(await at("6th", "host.sent"), "no terminal is asked for").toEqual([{ type: "terminals", on: false }, { type: "project_open" }]);
  await expect(page.getByText("What should the empty list say?"), "what was put off does not call").toHaveCount(0);
  await shoot("needs-you");

  const of = (name: string) => page.locator(".waits section").filter({ has: page.locator(".from", { hasText: name }) });
  // What is pressed to choose or add a computer stays where it was, however
  // many questions come, and an answer never takes its place.
  const places = () => page.locator(".computers li, .computers .add").evaluateAll(all => all.map(node => node.getBoundingClientRect().top));
  const placed = await places();
  await at("6th", '(host.before = host.questions, host.questions = [...Array(7)].map((_, index) => ({ ...host.before[0], id: "more" + index })), host.show())');
  await expect(rows.filter({ hasText: "Mac · 7 need you" })).toHaveCount(1);
  await expect(of("6th").locator(".card")).toHaveCount(1);
  expect(await places()).toEqual(placed);
  const lowest = await page.locator(".computers .add").evaluate(node => node.getBoundingClientRect().bottom);
  expect((await page.locator(".waits").boundingBox())!.y).toBeGreaterThan(lowest);
  await at("6th", "(host.questions = host.before, host.show())");
  await still();
  await of("6th").getByRole("button", { name: "Show 1 more" }).click();
  await still();
  await of("7th").getByRole("button", { name: "Show 1 more" }).click();

  await still();
  // The same question waits at both.
  await of("7th").getByRole("button", { name: "Preferences" }).click();
  expect(await at("7th", "host.asks().map(({ ask }) => ask)")).toEqual([{ ask: "choose", question: "name", option: 1 }]);
  expect(await at("6th", "host.asks()")).toEqual([]);

  // The person writes at one while the other one changes.
  const field = of("7th").getByRole("textbox");
  await field.fill("Yes, at night");
  await at("6th", "host.show()");
  await at("7th", '(host.receive({ kind: "mobile_ask_result", id: 1 }), host.questions.shift(), host.show())');
  await expect(field).toBeFocused();
  await expect(field).toHaveValue("Yes, at night");
  await field.evaluate(field => (field as HTMLTextAreaElement).form!.querySelector("button")!.click());
  expect(await at("7th", "host.asks().length"), "the questions had just moved").toBe(1);

  // A line that comes at one moves the buttons of the one below.
  await still();
  const turn = (host: string, state: string) => at(host, `(host.peer.connectionState = "${state}", host.peer.dispatchEvent(new Event("connectionstatechange")))`);
  const later = of("7th").getByRole("button", { name: "Decide later" });
  const [before, asked] = [(await later.boundingBox())!.y, await at("7th", "host.asks().length")];
  await turn("6th", "disconnected");
  await later.evaluate((button, before) => new Promise<void>(done => {
    const look = () => {
      if (button.getBoundingClientRect().y === before) return requestAnimationFrame(look);
      (button as HTMLButtonElement).click();
      done();
    };
    look();
  }), before);
  expect((await later.boundingBox())!.y).not.toBe(before);
  expect(await at("7th", "host.asks().length"), "it had just moved").toBe(asked);
  await turn("6th", "connected");

  // One is lost while an answer is on its way.
  await still();
  await of("6th").getByRole("button", { name: "Settings" }).click();
  await page.evaluate(() => { (window as any).before = (window as any).hosts["6th"]; });
  await at("6th", "host.lose()");
  await expect(of("6th")).toContainText("Reconnecting. This may be old.");
  await expect(of("6th")).toContainText("Check before you send it again.");
  await still();
  await of("6th").getByRole("button", { name: "Preferences" }).click();
  expect(await page.evaluate(() => (window as any).before.asks().length), "nothing more is sent").toBe(1);
  expect(await at("6th", "host.connects"), "one that breaks at once is left alone").toBe(1);
  await shoot("needs-you-lost", [[390, 780]]);

  // The one that is opened keeps its connection, and the other ones end.
  await of("7th").locator(".from").click();
  await expect(page.locator(".project")).toHaveAttribute("data-screen", "questions");
  await expect(page.locator(".project").getByRole("textbox", { name: "Your answer" }).last()).toHaveValue("Yes, at night");
  expect(await at("7th", "[host.connects, host.open, host.sent.at(-1).on]")).toEqual([1, true, true]);
  await page.getByRole("button", { name: "Terminal" }).click();
  await expect(page.locator(".xterm-rows")).toContainText("screen of 7th gwt");
  await page.getByRole("button", { name: "Your computers" }).click();
  await expect(rows.filter({ hasText: "7th" })).toContainText("1 needs you");
  expect(await at("7th", '[host.connects, host.open, host.sent.filter(({ type }) => type === "terminals").at(-1).on]')).toEqual([1, true, false]);
  await expect.poll(() => at("6th", "host.connects")).toBe(2);
});

// operator-design-system FR-097, FR-098, AC-125: the page around the
// computer's screens is of the same building site, on every tab.
test("every tab of the phone stands in the same frame", async ({ page }, info) => {
  const errors: string[] = [];
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  page.on("pageerror", error => errors.push(error.message));
  await serveKnown(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${ORIGIN}/`);
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
  await page.evaluate(view => {
    const { receive } = (window as any).phone;
    receive({ kind: "workspace_state", workspace: { tabs: [{ title: "example", workspace: { windows: [
      { id: "w1", title: "work/issue-412", preset: "agent", status: "running", z_index: 1 },
      { id: "w2", title: "work/issue-415", preset: "agent", status: "running", z_index: 2 },
    ] } }] } });
    receive({ kind: "mobile_project", ...view, pm: { state: "ready" }, working: true, pm_window: "w1" });
  }, VIEW);
  // More is there once the computer has other screens.
  await page.evaluate(() => (window as any).phone.receive({ kind: "computer", name: "example", os: "macos", pm_files: true, screens: [{ id: "specs", name: "Specs" }, { id: "branches", name: "Branches" }] }));
  const tabs = page.getByRole("navigation", { name: "Screens" });

  const look = () => page.evaluate(() => {
    const parse = (color: string) => color.match(/[\d.]+/g)!.map(Number);
    const light = (color: string) => {
      const [r, g, b] = parse(color).map(part => part / 255).map(part => part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4);
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const contrast = (one: string, other: string) => {
      const [high, low] = [light(one), light(other)].sort((a, b) => b - a);
      return (high + 0.05) / (low + 0.05);
    };
    const ground = (node: Element | null): string => {
      for (; node; node = node.parentElement) {
        const { backgroundColor } = getComputedStyle(node);
        if ((parse(backgroundColor)[3] ?? 1) > 0) return backgroundColor;
      }
      return "rgb(255, 255, 255)";
    };
    const seen = (node: Element) => node.getClientRects().length > 0 && getComputedStyle(node).visibility === "visible";
    const words = [...document.querySelectorAll("#page *")].filter(node => seen(node) && !node.closest(".terminal-view, .who, .screens, option")
      && [...node.childNodes].some(child => child.nodeType === 3 && child.textContent!.trim()));
    const chosen = document.querySelector(".tabs [aria-current]")!;
    const flag = getComputedStyle(chosen, "::before");
    const nav = document.querySelector(".tabs")!.getBoundingClientRect();
    const fields = [...document.querySelectorAll("#page textarea, #page .typing button, #page .keys button")].filter(seen);
    return {
      // Text that is hard to read on what it stands on.
      faint: words.filter(node => !node.closest(":disabled") && contrast(getComputedStyle(node).color, ground(node)) < 4.5).map(node => node.textContent),
      // Names of the tabs and of the computer that are cut.
      cut: [...document.querySelectorAll(".tabs button, .keys button, .session-foot button")].filter(node => seen(node) && node.scrollWidth > node.clientWidth).map(node => node.textContent),
      wide: [...document.querySelectorAll("#page *:not(.terminal-view *)")].filter(node => seen(node) && node.getBoundingClientRect().right > innerWidth + 1).map(node => node.className || node.tagName),
      under: fields.filter(node => node.getBoundingClientRect().bottom > nav.top + 0.5 && node.getBoundingClientRect().top < nav.bottom).map(node => node.textContent),
      round: [...document.querySelectorAll("#page *:not(.terminal-view *)")].filter(node => seen(node) && parseFloat(getComputedStyle(node).borderTopLeftRadius) > 0).map(node => node.className || node.tagName),
      native: [...document.querySelectorAll("#page select")].filter(node => seen(node) && getComputedStyle(node).appearance !== "none").length,
      beam: getComputedStyle(document.querySelector(".session-head")!).backgroundImage,
      above: getComputedStyle(document.querySelector(".tabs")!).borderTopWidth,
      head: ground(document.querySelector(".session-head")),
      rail: ground(document.querySelector(".tabs")),
      flag: { content: flag.content, contrast: contrast(flag.backgroundColor, ground(chosen)), height: parseFloat(flag.height) },
      others: [...document.querySelectorAll(".tabs button:not([aria-current])")].map(node => getComputedStyle(node, "::before").content),
      chosen: ground(chosen),
    };
  });
  // iPhone and Android, upright and on their side, and the smallest one.
  const sizes = [[390, 844], [844, 390], [412, 915], [915, 412], [320, 568]];
  for (const name of ["PM", "Needs you", "Tasks", "Terminal", "More", "PM"]) {
    await tabs.getByRole("button", { name }).click();
    for (const [width, height] of sizes) {
      await page.setViewportSize({ width, height });
      await expect(tabs).toBeInViewport({ ratio: 1 });
      const at = `${name} at ${width}x${height}`;
      const seen = await look();
      expect.soft(seen.faint, `${at}: every word can be read`).toEqual([]);
      expect.soft(seen.cut, `${at}: nothing is cut`).toEqual([]);
      expect.soft(seen.wide, `${at}: nothing is wider than the phone`).toEqual([]);
      expect.soft(seen.under, `${at}: no field lies under the tabs`).toEqual([]);
      expect.soft(seen.round, `${at}: no corner is round`).toEqual([]);
      expect.soft(seen.native, `${at}: no list has the look of the browser`).toBe(0);
      expect.soft(seen.beam, `${at}: a beam below the name of the computer`).toContain("linear-gradient");
      expect.soft(seen.above, `${at}: a beam above the tabs`).toBe("4px");
      expect.soft(seen.head, `${at}: the head and the tabs are of one frame`).toBe(seen.rail);
      // The flag says where the person is, and is not lost in the beam.
      expect.soft(seen.flag.content, `${at}: the flag`).toBe('""');
      expect.soft(seen.flag.height).toBeGreaterThan(0);
      expect.soft(seen.flag.contrast, `${at}: the flag is seen`).toBeGreaterThanOrEqual(3);
      expect.soft(seen.chosen, `${at}: the chosen tab has a ground of its own`).not.toBe(seen.rail);
      expect.soft(seen.others.every(content => content === "none"), `${at}: one flag`).toBe(true);
      const shot = info.outputPath(`phone-frame-${name.replace(" ", "-")}-${width}x${height}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`phone-frame-${name}-${width}x${height}`, { path: shot, contentType: "image/png" });
    }
  }
  expect(errors).toEqual([]);
});

// operator-design-system FR-097, AC-125; mobile-remote-access FR-058
test("the names and the list of terminals are whole beside each other", async ({ page }, info) => {
  await serveKnown(page);
  await page.setViewportSize({ width: 320, height: 568 });
  await page.goto(`${ORIGIN}/`);
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
  await page.evaluate(view => {
    const { receive } = (window as any).phone;
    receive({ kind: "workspace_state", workspace: { tabs: [{ title: "frontend-integration", workspace: { windows: [
      { id: "w1", title: "work/issue-412", preset: "agent", status: "running", z_index: 1 },
      { id: "w2", title: "work/issue-415", preset: "agent", status: "running", z_index: 2 },
    ] } }] } });
    receive({ kind: "mobile_project", ...view, pm: { state: "ready" }, working: true });
  }, VIEW);
  await page.getByRole("navigation", { name: "Screens" }).getByRole("button", { name: "Terminal" }).click();
  const list = page.getByRole("combobox", { name: "Terminal" });
  const line = page.getByRole("textbox", { name: "Text to send" });
  const look = () => page.evaluate(() => {
    const title = document.querySelector(".session-title")!;
    const list = document.querySelector<HTMLSelectElement>(".session-head select")!;
    const box = list.getBoundingClientRect();
    const style = getComputedStyle(list);
    const pen = document.createElement("canvas").getContext("2d")!;
    pen.font = style.font;
    const room = list.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const notice = document.querySelector(".notice")!.getBoundingClientRect();
    return {
      cut: [title, ...title.children].filter(node => node.scrollWidth > node.clientWidth).map(node => `${node.tagName} ${node.clientWidth} of ${node.scrollWidth}`),
      listCut: pen.measureText(list.selectedOptions[0].text).width > room + 1,
      height: box.height,
      inside: box.left >= 0 && box.right <= innerWidth,
      reached: [0.1, 0.5, 0.9].every(part => document.elementFromPoint(box.left + box.width * part, box.top + box.height / 2) === list),
      over: notice.height > 0 && notice.top < box.bottom && notice.bottom > box.top,
    };
  });
  // The line of the terminal that came last, and the field below it.
  const lastLine = () => page.evaluate(() => {
    const view = document.querySelector(".terminal-view")!.getBoundingClientRect();
    const last = [...document.querySelectorAll(".xterm-rows > div")].filter(row => row.textContent!.trim()).at(-1);
    // A terminal that is drawn anew has none for a moment.
    if (!last) return null;
    const row = last.getBoundingClientRect();
    const field = document.querySelector('[aria-label="Text to send"]')!;
    const box = field.getBoundingClientRect();
    return {
      text: last.textContent!.trim(),
      inside: row.top >= view.top - 1 && row.bottom <= view.bottom + 1,
      field: box.top >= view.bottom - 1 && box.bottom <= visualViewport!.height && document.elementFromPoint(box.left + 20, box.top + box.height / 2) === field,
    };
  });
  const seenWhole = { text: "the last line", inside: true, field: true };
  const sizes = [[320, 568], [568, 320], [360, 780], [390, 844], [844, 390], [412, 915], [915, 412]];
  const everySize = async (when: string) => {
    for (const [width, height] of sizes) {
      await page.setViewportSize({ width, height });
      const at = `${when} at ${width}x${height}`;
      const seen = await look();
      expect.soft(seen.cut, `${at}: both names are whole`).toEqual([]);
      expect.soft(seen.listCut, `${at}: the chosen terminal is whole`).toBe(false);
      expect.soft(seen.height, `${at}: a finger finds the list`).toBeGreaterThanOrEqual(44);
      expect.soft(seen.inside && seen.reached, `${at}: nothing lies over the list`).toBe(true);
      expect.soft(seen.over, `${at}: the note leaves the list free`).toBe(false);
      await expect.soft.poll(async () => (await lastLine())?.field, `${at}: the field is free`).toBe(true);
      const shot = info.outputPath(`phone-names-${when}-${width}x${height}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`phone-names-${when}-${width}x${height}`, { path: shot, contentType: "image/png" });
    }
    await page.setViewportSize({ width: 320, height: 568 });
  };

  // What is written for one terminal is there again after the other one.
  await list.selectOption("w1");
  await line.fill("half written");
  await list.selectOption("w2");
  await expect(line).not.toHaveValue("half written");
  await list.selectOption("w1");
  await expect(line).toHaveValue("half written");
  await page.evaluate(() => (window as any).phone.receive({ kind: "terminal_output", id: "w1", data_base64: btoa(Array.from({ length: 120 }, (_, line) => `line ${line}.\r\n`).join("") + "the last line") }));
  // With the keyboard of the smallest phone open. The browser of the tests has none.
  await expect.poll(lastLine, "the last line and the field are seen").toEqual(seenWhole);
  await line.focus();
  const keyboard = (height: number | null) => page.evaluate(height => {
    if (height) Object.defineProperty(visualViewport!, "height", { value: height, configurable: true });
    else delete (visualViewport as any).height;
    visualViewport!.dispatchEvent(new Event("resize"));
  }, height);
  await keyboard(315);
  await expect.poll(lastLine, "above the keyboard the last line and the field are seen").toEqual(seenWhole);
  const low = info.outputPath("phone-names-keyboard-320x568.png");
  await page.screenshot({ path: low });
  await info.attach("phone-names-keyboard-320x568", { path: low, contentType: "image/png" });
  await keyboard(null);

  await everySize("connected");
  await expect(line).toHaveValue("half written");

  await page.evaluate(() => (window as any).phone.turn("disconnected"));
  await page.getByRole("button", { name: "Send" }).click();
  await expect(page.getByText("Reconnecting. This may be old.")).toBeVisible();
  await everySize("away");
  await expect(line).toHaveValue("half written");
});

/// The page as it is published: all but the first file lie in a folder of the
/// page's own name. Answers how to publish the next one.
async function publish(page: Page, first: string) {
  let now = first;
  await page.route(url => url.origin === ORIGIN && /^\/([0-9a-f]{12}\/.*)?$/.test(url.pathname), async route => {
    const name = new URL(route.request().url()).pathname.slice(1);
    if (name) return route.fallback({ url: `${ORIGIN}/${name.slice(13)}` });
    const html = await readFile(path.join(CRATE, "web-mobile/index.html"), "utf8");
    return route.fulfill({ contentType: "text/html", body: html.replace('src="page.js"', `src="${now}/page.js"`) });
  });
  return (next: string) => { now = next; };
}

/// Pages of a computer that send as gwt's do: a field is read-only meanwhile,
/// and is empty or gone afterwards. What is written for one task is kept there
/// while another one is shown.
const PC_PAGES = {
  "/": "<!doctype html><html><head></head><body></body></html>",
  "/frontend-bootstrap.js": `
    const make = (name, properties = {}, ...children) => {
      const node = Object.assign(document.createElement(name), properties);
      node.append(...children);
      return node;
    };
    const button = (text, onclick) => make("button", { type: "button", onclick }, text);
    let refuses = false;
    const form = (label, sent) => {
      const field = make("textarea", { ariaLabel: label });
      const files = make("ul");
      const node = make("form", {}, files, field, make("button", { type: "submit" }, "Send"));
      node.onsubmit = event => {
        event.preventDefault();
        const busy = is => {
          field.readOnly = is;
          for (const button of files.querySelectorAll("button")) button.disabled = is;
        };
        busy(true);
        setTimeout(() => {
          busy(false);
          if (!refuses) sent(node, field, files);
        }, 1500);
      };
      return { node, field, files };
    };
    const reply = form("Your reply", (_, field, files) => {
      field.value = "";
      files.replaceChildren();
    });
    const drafts = { A: "", B: "" };
    let task = "A";
    const turn = next => () => {
      drafts[task] = reply.field.value;
      task = next;
      reply.field.value = drafts[task];
    };
    const attach = () => {
      window.__gwtAttachmentUploader({ file: new File(["x"], "shot.png") }).catch(() => {});
      const row = make("li", {}, "shot.png");
      row.dataset.file = "shot.png";
      row.append(button("Remove shot.png", () => row.remove()));
      reply.files.append(row);
    };
    document.body.append(
      button("Task A", turn("A")), button("Task B", turn("B")), button("Attach", attach),
      button("It does not", () => document.body.append(form("What does not work?", node => node.remove()).node)),
      button("Refuse", () => (refuses = true)), button("Take", () => (refuses = false)),
      reply.node,
    );
    const connection = new WebSocket("wss://gwt.test/?repo_hash=1");
  `,
};

// mobile-remote-access FR-038
test("a page of the computer tells for how long something in it did not go", async ({ page }) => {
  await serve(page, '<script type="module" src="frame-test.js"></script>');
  await page.route(`${ORIGIN}/frame-test.js`, route => route.fulfill({ contentType: "text/javascript", body: `
    const frame = document.createElement("iframe");
    frame.setAttribute("sandbox", "allow-scripts");
    const { port1, port2 } = new MessageChannel();
    window.writes = false;
    port1.onmessage = ({ data }) => "writes" in data && (window.writes = data.writes);
    frame.onload = () => frame.contentWindow.postMessage({ files: ${JSON.stringify(PC_PAGES)}, place: "/p/0123456789abcdef", dark: false, screens: [] }, "*", [port2]);
    frame.src = "screen.html";
    document.getElementById("page").append(frame);
  ` }));
  await page.goto(`${ORIGIN}/`);
  const pages = page.frameLocator("iframe");
  const press = (name: string) => pages.getByRole("button", { name, exact: true }).click();
  const send = (label: string) => pages.locator("form", { has: page.getByRole("textbox", { name: label }) }).getByRole("button", { name: "Send" }).click();
  const reply = pages.getByRole("textbox", { name: "Your reply" });
  const tells = (writes: boolean, why: string) => expect.poll(() => page.evaluate(() => (window as any).writes), { message: why, timeout: 6_000 }).toBe(writes);
  /// Longer than the page needs to look at its fields again.
  const stays = async (why: string) => {
    await page.waitForTimeout(2_500);
    expect(await page.evaluate(() => (window as any).writes), why).toBe(true);
  };

  await reply.fill("Keep the old name");
  await tells(true, "a reply is written");
  await reply.fill("");
  await tells(false, "the person took the words back");

  await reply.fill("Keep the old name");
  await press("Refuse");
  await send("Your reply");
  await stays("the computer did not take it");
  await press("Take");
  await send("Your reply");
  await tells(false, "it went, and the field is empty");

  await press("It does not");
  const note = pages.getByRole("textbox", { name: "What does not work?" });
  await note.fill("The list is empty");
  await tells(true, "a note is written");
  await send("What does not work?");
  await expect(note).toHaveCount(0);
  await tells(false, "it went, and its form is closed");

  // The words for one task wait out of sight while the other one is answered.
  await reply.fill("For A");
  await press("Task B");
  await expect(reply).toHaveValue("");
  await stays("the words for A are kept");
  await reply.fill("For B");
  await send("Your reply");
  await expect(reply).toHaveValue("");
  await stays("only the words for B went");
  await press("Task A");
  await expect(reply).toHaveValue("For A");
  await page.waitForTimeout(1_500);
  await send("Your reply");
  await tells(false, "those for A went too");

  await press("Attach");
  await tells(true, "a file is chosen");
  await press("Remove shot.png");
  await tells(false, "it was taken out");
  await press("Attach");
  await tells(true, "a file is chosen again");
  await send("Your reply");
  await tells(false, "the file went");
});

// mobile-remote-access FR-038, AC-090
test("a reply in the computer's pages outlives the screens of a lost connection", async ({ page }, info) => {
  await serveKnown(page);
  const [old, next] = ["0123456789ab", "ba9876543210"];
  const publishes = await publish(page, old);
  await page.setViewportSize({ width: 390, height: 780 });
  const version = () => page.evaluate(() => document.querySelector("script[src]")!.getAttribute("src")!.split("/")[0]);
  const receive = (...frames: object[]) => page.evaluate(frames => frames.forEach(frame => (window as any).phone.receive(frame)), frames);
  const packed = gzipSync(JSON.stringify(PC_PAGES));
  const start = async () => {
    await page.waitForFunction(() => (window as any).phone?.receive);
    await receive({ kind: "computer", name: "example", os: "macos", pm_files: true, pm_once: true, screens: [{ id: "issues" }] },
      { kind: "mobile_project", ...VIEW, pm: { state: "ready" } });
  };
  const tabs = page.getByRole("navigation", { name: "Screens" });
  const turn = (state: string) => page.evaluate(state => {
    const { phone } = window as any;
    delete phone.receive;
    phone.turn(state);
  }, state);
  const answers = (how: string | null) => page.evaluate(how => { (window as any).phone.connect = how; }, how);
  await page.goto(`${ORIGIN}/`);
  await start();
  await tabs.getByRole("button", { name: "Tasks" }).click();
  await page.waitForFunction(() => (window as any).phone.sent.some(({ type }: { type: string }) => type === "screen_files"));
  await receive({ type: "screen_files", hash: createHash("sha256").update(packed).digest("hex") },
    { type: "screen_chunk", id: "files", index: 0, count: 1, gzip: true, data_base64: packed.toString("base64") });
  const reply = page.frameLocator("iframe").getByRole("textbox", { name: "Your reply" });
  await reply.fill("Keep the old name");

  // The computer does not answer for a while, and says so on a whole screen.
  await answers("computer");
  await turn("failed");
  const again = page.getByRole("button", { name: "Try again" });
  await expect(page.getByRole("heading", { name: "did not answer" })).toBeVisible();
  await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
  await expect(reply, "nothing of the computer is seen meanwhile").toBeHidden();
  const shot = info.outputPath("phone-lost-with-a-reply.png");
  await page.screenshot({ path: shot });
  await info.attach("phone-lost-with-a-reply", { path: shot, contentType: "image/png" });
  await answers(null);
  await again.click();
  await start();
  await expect(reply, "the reply is there again").toHaveValue("Keep the old name");

  // So it does when the person looks at their computers meanwhile.
  await page.getByRole("button", { name: "Your computers" }).click();
  await expect(reply).toBeHidden();
  await page.getByRole("button", { name: /^Your computer / }).click();
  await start();
  await expect(reply).toHaveValue("Keep the old name");

  // A newer page waits for it, and no longer than that.
  publishes(next);
  const look = async () => {
    const see = (state: string) => page.evaluate(state => {
      Object.defineProperty(document, "visibilityState", { value: state, configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
    }, state);
    await see("hidden");
    await turn("failed");
    const asked = page.waitForResponse(response => new URL(response.url()).pathname === "/");
    await see("visible");
    await asked;
  };
  await look();
  await start();
  expect(await version(), "the page stays while there is a reply").toBe(old);
  await expect(reply).toHaveValue("Keep the old name");
  await page.frameLocator("iframe").getByRole("button", { name: "Send" }).click();
  await expect(reply).toHaveValue("");
  // The pages look at their fields again and again.
  await page.waitForTimeout(1_500);
  const renewed = page.waitForEvent("load");
  await look();
  await renewed;
  expect(await version()).toBe(next);
});

// mobile-remote-access FR-038, AC-090
test("a newer page waits until what the person wrote is sent", async ({ page }) => {
  await serveKnown(page);
  const [old, next] = ["0123456789ab", "ba9876543210"];
  const publishes = await publish(page, old);
  await page.setViewportSize({ width: 390, height: 780 });
  const version = () => page.evaluate(() => document.querySelector("script[src]")!.getAttribute("src")!.split("/")[0]);
  const receive = (frame: object) => page.evaluate(frame => (window as any).phone.receive(frame), frame);
  const project = { kind: "mobile_project", ...VIEW, pm: { state: "ready" } };
  const start = async () => {
    await page.waitForFunction(() => (window as any).phone?.receive);
    await receive({ kind: "computer", name: "example", os: "macos", pm_files: true, pm_once: true });
    await receive(project);
  };
  /// The phone is put away, loses its connection, and is looked at again.
  const comeBack = async () => {
    const see = (state: string) => page.evaluate(state => {
      Object.defineProperty(document, "visibilityState", { value: state, configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
    }, state);
    await see("hidden");
    await page.evaluate(() => {
      const { phone } = window as any;
      delete phone.receive;
      phone.turn("failed");
    });
    const asked = page.waitForResponse(response => new URL(response.url()).pathname === "/");
    await see("visible");
    await asked;
  };
  await page.goto(`${ORIGIN}/`);
  await start();
  publishes(next);
  const message = page.getByRole("textbox", { name: "Message to the PM" });
  const tab = (name: string) => page.getByRole("navigation", { name: "Screens" }).getByRole("button", { name }).click();

  // Words for the PM.
  await message.fill("half a message");
  await comeBack();
  await start();
  expect(await version(), "the page stays while there is a draft").toBe(old);
  await expect(message).toHaveValue("half a message");

  // A file for the PM.
  await message.fill("");
  await page.locator('input[type="file"]').setInputFiles([{ name: "shot.png", mimeType: "image/png", buffer: Buffer.from("x") }]);
  await comeBack();
  await start();
  expect(await version(), "the page stays while a file is chosen").toBe(old);
  await expect(page.getByRole("list", { name: "Files to send" }).getByRole("listitem")).toHaveCount(1);
  await page.getByRole("button", { name: "Remove shot.png" }).click();

  // An answer, with the question it belongs to.
  await tab("Needs you");
  await page.waitForTimeout(800);
  await page.getByRole("button", { name: "Answer in your own words" }).first().click();
  const answer = page.getByRole("textbox", { name: "Your answer" }).first();
  await answer.fill("Call it Options");
  await comeBack();
  await start();
  expect(await version(), "the page stays while an answer is written").toBe(old);
  await expect(answer).toHaveValue("Call it Options");
  const asked = page.locator("article", { hasText: "Which name should the settings page have?" });
  await expect(asked.getByRole("textbox", { name: "Your answer" }), "it stays with its question").toHaveValue("Call it Options");

  // The question they are about to answer, before the first word.
  await answer.fill("");
  await comeBack();
  await start();
  expect(await version(), "the page stays while an answer is open").toBe(old);
  await expect(asked.getByRole("textbox", { name: "Your answer" })).toHaveValue("");
  await page.waitForTimeout(800);
  await asked.getByRole("button", { name: "Cancel" }).click();
  await expect(asked.getByRole("button", { name: "Answer in your own words" })).toBeVisible();

  // A line for a terminal.
  await tab("Terminal");
  await expect(page.locator(".xterm-rows")).toContainText("ready for you");
  const line = page.getByRole("textbox", { name: "Text to send" });
  await line.fill("cargo te");
  await comeBack();
  await start();
  expect(await version(), "the page stays while a line is written").toBe(old);
  await expect(line).toHaveValue("cargo te");
  // The terminal takes empty lines too.
  await line.fill("\n\n");
  await comeBack();
  await start();
  expect(await version(), "the page stays while there are empty lines").toBe(old);
  await expect(line).toHaveValue("\n\n");
  await line.fill("");

  // Nothing waits any more, so the newer page takes its place.
  const renewed = page.waitForEvent("load");
  await comeBack();
  await renewed;
  expect(await version()).toBe(next);
});
