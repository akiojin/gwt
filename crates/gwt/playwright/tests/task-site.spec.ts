import { expect, test as browserTest, type Page, type TestInfo } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

// task-site: a task is a building, and a project is a street of them. The gwt
// side is a WebSocket that says what is on record; the pictures repeat it.
const test = browserTest.extend<{ checkPageErrors: void }>({
  checkPageErrors: [async ({ page }, use) => {
    const errors: string[] = [];
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    page.on("pageerror", error => errors.push(error.message));
    await use();
    expect(errors).toEqual([]);
  }, { auto: true }],
});

// A photo of the page for the visual check.
async function photo(page: Page, info: TestInfo, name: string) {
  const path = info.outputPath(`${name}-${page.viewportSize()!.width}.png`);
  await page.screenshot({ path });
  await info.attach(name, { path, contentType: "image/png" });
}
// By day and by night: a run in one theme shows the other one too.
async function photos(page: Page, info: TestInfo, name: string) {
  const shows = () => page.evaluate(() => document.documentElement.dataset.theme as "dark" | "light");
  const first = await shows(), other = first === "dark" ? "light" : "dark";
  await photo(page, info, name);
  await page.emulateMedia({ colorScheme: other });
  await expect.poll(shows).toBe(other);
  await photo(page, info, `${name}-${other}`);
  await page.emulateMedia({ colorScheme: first });
  await expect.poll(shows).toBe(first);
}

async function open(page: Page, path: string, { built = 0, running = 1 } = {}) {
  await page.addInitScript(({ key, built, running }) => {
    const titles = ["feat: Split the output panel into tabs", "fix: Keep the last line", "docs: How to begin", "test: Walk through a day", "perf: Draw the list faster", "Tidy the settings"];
    const agents = Array.from({ length: running }, (_, i) => ({ id: `w${i}`, title: "Claude Code", preset: "agent", geometry: { x: 80, y: 80, width: 560, height: 340 }, geometry_revision: 0, z_index: i + 1,
      status: "running", minimized: false, maximized: false, pre_maximize_geometry: null, persist: true, purpose_title: null, dynamic_title: null, dynamic_title_detail: null,
      agent_id: "claude", agent_name: "Claude Code", session_id: `s${i}`, agent_color: null, tab_group_id: null, tab_group_active: false,
      placement: { kind: "canvas" }, linked_issue_number: 8231 + i }));
    const entries = agents.map((_, i) => ({ number: 8231 + i, title: titles[i % titles.length], meta: "", labels: [], state: "open", linked_branch_count: 0 }));
    const list = { id: "tasks", title: "Tasks", preset: "issue", geometry: { x: 0, y: 0, width: 1200, height: 800 }, geometry_revision: 0, z_index: 20, status: "running", minimized: false, maximized: false, pre_maximize_geometry: null, persist: true, tab_group_id: null, tab_group_active: false };
    const notes: any = { entries: [] };
    class Socket extends EventTarget {
      static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
      readyState = 0;
      constructor(readonly url: string) {
        super();
        const task = (i: number) => ({ id: `t${i}`, project_key: key, title: titles[i % titles.length], labels: [], state: "running", issue_number: 8231 + i, window_id: `w${i}`, agent_id: "claude", started_at_ms: 1, commits: i, record: null });
        const latest = Array.from({ length: Math.min(built, 16) }, (_, i) => ({ issue_number: 8000 - i, title: titles[i % titles.length], labels: [], landed_at: new Date(Date.now() - i * 86_400_000).toISOString() }));
        // What is on record of the first task, and what its agent asks.
        const record = (row: object) => this.emit({ kind: "issue_monitor_status", status: { enabled: true, state: "active", queue_len: 0, active_count: running, max_active_agents: 4,
          autonomous_issues: [{ issue_number: 8231, phase: "implementing", ...row }] } });
        (window as any).__site = { record, ask: () => {
          notes.question = { id: "d1", issue: 8231, question: "Should a finished command keep its tab?", options: ["Keep it", "Close it"], recommendation: "Keep it" };
          (window as any).__gwtAsked(8231, notes.question);
          this.emit({ kind: "task_notes_changed" });
        } };
        setTimeout(() => {
          this.readyState = 1;
          this.dispatchEvent(new Event("open"));
          this.emit({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-1", recent_projects: [], tabs: [{ id: "tab-1", title: "Output tabs", project_key: key, project_root: "/fixture", kind: "git",
            workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [...agents, list], not_resumed: [], launches: [] } }] } });
          this.emit({ kind: "side_list", full: true, projects: [{ project_key: key, title: "Output tabs", project_root: "/fixture", running, town: { total: built, today: built ? 1 : 0, latest } }],
            tasks: agents.map((_, i) => task(i)) });
          record({});
        });
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        const reply = message.kind === "load_session_history" ? { kind: "session_history", history: { record: { running: true, continuation: { available: false, keeps_conversation: true, unavailable: "running" } },
          conversation: { conversation_id: "c1", availability: "ready", older_messages: [], has_older: false, work: [],
            messages: [{ id: "m1", role: "user", text: "Split the output panel into tabs.", timestamp: "2026-12-25T01:01:00Z" }, { id: "m2", role: "assistant", text: "Each tab keeps its scroll position.", timestamp: "2026-12-25T01:09:00Z" }] } } }
          : /^(load|search)_knowledge_bridge$/.test(message.kind) ? { kind: "knowledge_entries", id: message.id, knowledge_kind: message.knowledge_kind, entries, selected_number: null, refresh_enabled: true }
          : message.kind === "load_task_notes" ? { kind: "task_notes", issue_number: message.issue_number, ...notes } : null;
        if (reply) this.emit({ ...reply, session_id: message.session_id, request_id: message.request_id });
      }
      close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
      emit(event: unknown) { setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) }))); }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: Socket });
  }, { key: APP_PROJECT_KEY, built, running });
  await installEmbeddedRoutes(page);
  await page.goto(`${APP_URL}${path}`);
}
const record = (page: Page, row: object) => page.evaluate(row => (window as any).__site.record(row), row);
const fits = async (page: Page) => expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
// Whatever moves now inside one of the pictures.
const moving = (page: Page, inside: string) => page.locator(inside).evaluate(element => element.getAnimations({ subtree: true }).length);

// The rendering updates that painted in so many beats: how long after the count
// began, in milliseconds, and what was painted. More than one layer can paint in
// one update.
async function paintsIn(page: Page, beats: number) {
  const session = await page.context().newCDPSession(page);
  type Event = { name: string; ph: string; pid: number; tid: number; ts: number; args?: { data?: { message?: string; nodeName?: string } } };
  const paints: Event[] = [], frames: Event[] = [], began = "paints are counted";
  let start = Infinity;
  session.on("Tracing.dataCollected", ({ value }) => {
    for (const event of value as Event[]) {
      if (event.name === "Paint" && event.ph === "X") paints.push(event);
      if (event.name === "BeginMainThreadFrame") frames.push(event);
      if (event.name === "TimeStamp" && event.args?.data?.message === began) start = Math.min(start, event.ts);
    }
  });
  try {
    await session.send("Tracing.start", { categories: "devtools.timeline,disabled-by-default-devtools.timeline.frame" });
    await page.evaluate(began => console.timeStamp(began), began);
    await page.waitForTimeout(beats * 130);
    const complete = new Promise<void>(resolve => session.once("Tracing.tracingComplete", () => resolve()));
    await session.send("Tracing.end");
    await complete;
    frames.sort((left, right) => left.ts - right.ts);
    const updates = new Map<Event, string[]>();
    for (const paint of paints) {
      const update = frames.findLast(frame => frame.pid === paint.pid && frame.tid === paint.tid && frame.ts <= paint.ts) ?? paint;
      updates.set(update, [...updates.get(update) ?? [], paint.args?.data?.nodeName ?? "?"]);
    }
    return [...updates].map(([update, what]) => ({ at: Math.round((update.ts - start) / 1000), what: what.join(", ") })).sort((left, right) => left.at - right.at);
  } finally {
    await session.detach();
  }
}
// What is painted while nothing is done to the page, in eight beats. What a change
// before it still has to paint is not counted: the count begins once two beats
// went by without a paint. A page that paints on and on, a beat after a beat, never
// has such two beats, and is counted as it is after two seconds.
async function paintsWhileIdle(page: Page) {
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  for (let look = 0; look < 8 && (await paintsIn(page, 2)).length > 0; look += 1);
  return paintsIn(page, 8);
}

test("changes the street's poses without repainting the page between updates", async ({ page }) => {
  await page.addInitScript(() => {
    const startTime = Object.getOwnPropertyDescriptor(Animation.prototype, "startTime")!;
    let duplicateAlignments = 0;
    Object.defineProperty(window, "duplicateAlignments", { get: () => duplicateAlignments });
    Object.defineProperty(Animation.prototype, "startTime", {
      ...startTime,
      set(value: number | null) {
        if (value === 0 && startTime.get!.call(this) === 0 && this instanceof CSSAnimation) duplicateAlignments += 1;
        startTime.set!.call(this, value);
      },
    });
  });
  await open(page, "?view=issues", { built: 16, running: 3 });
  const person = page.locator(".town__plot .site-person").first();
  await expect(person).toBeInViewport();
  // The pose in sight is one of the figure's cells: its own picture is not drawn.
  const pose = () => person.evaluate(element => [...element.children].findIndex(cell => getComputedStyle(cell).opacity === "1"));
  expect(await person.evaluate(element => getComputedStyle(element).backgroundImage)).toBe("none");
  const firstPose = await pose();
  expect(firstPose).toBeGreaterThanOrEqual(0);
  await expect.poll(pose).not.toBe(firstPose);
  // Start after the carrier has entered the street and its layers are visible.
  await expect.poll(() => page.locator(".town__street > .site-person").evaluate(person =>
    person.getBoundingClientRect().left - person.parentElement!.getBoundingClientRect().left)).toBeGreaterThanOrEqual(0);
  expect(await page.evaluate(() => (window as any).duplicateAlignments)).toBe(0);
  expect(await paintsWhileIdle(page)).toEqual([]);

  // A street outside the viewport has no moving figures to paint.
  await page.addStyleTag({ content: ".town { margin-block-start: 200vh; }" });
  await expect.poll(() => moving(page, ".town__street")).toBe(0);
  expect(await paintsWhileIdle(page)).toEqual([]);
});

// How a figure is drawn: by its cells, or by its own picture.
const drawnBy = (page: Page, figure: string) => page.locator(figure).first().evaluate(element => ({
  self: getComputedStyle(element).backgroundImage !== "none",
  cells: [...element.querySelectorAll(".site-pose")].filter(cell => cell.getClientRects().length > 0).length,
  motions: element.getAnimations({ subtree: true }).map(motion => (motion as CSSAnimation).animationName),
}));

// NF-004: who walks about the site is moved, turned and shown in a pose when the page
// is put together, so a working site is not drawn again.
test("moves a working site's figures without repainting the page between updates", async ({ page }) => {
  await open(page, "?issue=8232", { running: 3 });
  const ground = page.locator(".site__ground");
  await expect(ground.locator(".site-person[data-trade=carrier]")).toHaveCount(1);
  await expect.poll(() => moving(page, ".site__ground")).toBeGreaterThan(0);
  await page.waitForFunction(() => Number(document.timeline.currentTime) >= 16 * 130);
  const foreman = await drawnBy(page, ".site__core > .site-person[data-leads]");
  expect(foreman.self).toBe(false);
  expect(foreman.motions).toEqual(expect.arrayContaining(["site-leads-path", "site-leads-pose-1"]));
  expect(await paintsWhileIdle(page)).toEqual([]);
});

// NF-005: moved or turned between the screen's own dots, a dot would be drawn beside
// its place. There every figure draws itself, on the beat, as it did before.
test.describe("where a dot is not a whole number of the screen's own", () => {
  test.use({ deviceScaleFactor: 1.25 });
  test("the figures of the street and of the site draw themselves", async ({ page }) => {
    await open(page, "?view=issues", { built: 16, running: 3 });
    await expect(page.locator(".town__plot .site-person").first()).toBeInViewport();
    expect(await drawnBy(page, ".town__plot .site-person")).toMatchObject({ self: true, cells: 0, motions: ["site-works"] });
    expect(await drawnBy(page, ".town__street > .site-person")).toMatchObject({ self: true, cells: 0, motions: ["site-walks", "town-strolls"] });
    await open(page, "?issue=8232", { running: 3 });
    await expect.poll(() => moving(page, ".site__ground")).toBeGreaterThan(0);
    expect(await drawnBy(page, ".site__core > .site-person[data-leads]")).toMatchObject({ self: true, cells: 0, motions: ["site-leads"] });
    await page.waitForFunction(() => Number(document.timeline.currentTime) >= 16 * 130);
    // Eight beats, with one extra rendering update allowed at the sample's edge. They
    // are counted although the page never rests: what paints on and on is not missed.
    const paints = (await paintsWhileIdle(page)).length;
    expect(paints).toBeGreaterThan(0);
    expect(paints).toBeLessThanOrEqual(9);
  });
});
test.describe("where the site stands on half a pixel", () => {
  test.use({ viewport: { width: 1281, height: 860 }, deviceScaleFactor: 1 });
  test("its figures draw themselves, and those of the street do not", async ({ page }) => {
    await open(page, "?issue=8232", { running: 3 });
    await expect.poll(() => moving(page, ".site__ground")).toBeGreaterThan(0);
    expect(await drawnBy(page, ".site__core > .site-person[data-leads]")).toMatchObject({ self: true, cells: 0, motions: ["site-leads"] });
    await open(page, "?view=issues", { built: 16, running: 3 });
    await expect(page.locator(".town__plot .site-person").first()).toBeInViewport();
    expect(await drawnBy(page, ".town__plot .site-person")).toMatchObject({ self: false, cells: 6 });
  });
});

// The words on the picture that a person or a building covers, however these move.
const covered = (page: Page) => page.evaluate(async () => {
  const found = new Set<string>();
  for (let look = 0; look < 6; look += 1) {
    const ground = document.querySelector(".site__ground")!.getBoundingClientRect();
    const drawn = [...document.querySelectorAll<HTMLElement>(".site__ground :is(.site-person, .site-act, .site-bit), .site__building, .site__beside")]
      .filter(figure => getComputedStyle(figure).visibility !== "hidden");
    for (const word of document.querySelectorAll(".site__words > *")) for (const figure of drawn) {
      const a = word.getBoundingClientRect(), b = figure.getBoundingClientRect();
      if (a.left < b.right && b.left < a.right && a.top < Math.min(b.bottom, ground.bottom) && Math.max(b.top, ground.top) < a.bottom) {
        found.add(`${word.textContent} under ${figure.dataset.trade ?? figure.dataset.bit ?? figure.className}`);
      }
    }
    await new Promise(resolve => setTimeout(resolve, 130));
  }
  return [...found];
});

const SIZES = { desktop: { width: 1280, height: 860 }, tablet: { width: 768, height: 900 }, phone: { width: 390, height: 844 }, "small phone": { width: 320, height: 700 } };
for (const [name, viewport] of Object.entries(SIZES)) {
  test.describe(`the building site on a ${name}`, () => {
    test.use({ viewport, deviceScaleFactor: 1 });

    // FR-004, FR-010, FR-016.
    test("shows who has the work as the record changes, and the tape on a question alone", async ({ page }, info) => {
      await open(page, "?issue=8231");
      const site = page.locator(".site"), words = site.locator(".site__words b");
      await expect(words).toHaveText("Writing code");
      await expect(site.locator(".site-person[data-trade=foreman]")).toHaveCount(1);
      await expect(site).not.toHaveAttribute("data-asks", /.*/);
      await fits(page);
      expect(await covered(page)).toEqual([]);
      await photos(page, info, "site-writes");
      await record(page, { conditions: { met: 1, total: 4 } });
      await expect(site).toContainText("1 of 4 conditions met");
      await record(page, { phase: "reviewing", conditions: { met: 2, total: 4 } });
      await expect(words).toHaveText("Being checked");
      await expect(site).toHaveAttribute("data-event", "met");
      await expect(site).toContainText("2 of 4 conditions met");
      await record(page, { phase: "implementing", conditions: { met: 2, total: 4 }, sent_back: 1, review_failure: { reviewed_sha: "0123456789" } });
      await expect(words).toHaveText("Fixing what failed");
      await expect(site).toHaveAttribute("data-event", "sent_back");
      await expect(site).toContainText("Sent back once");
      expect(await covered(page)).toEqual([]);
      await photos(page, info, "site-sent-back");
      // FR-011: what was told is not told again.
      await page.getByRole("button", { name: "Terminal", exact: true }).click();
      await expect(site).toHaveCount(0);
      await page.getByRole("button", { name: "Conversation", exact: true }).click();
      await expect(words).toHaveText("Fixing what failed");
      await expect(site).not.toHaveAttribute("data-event", /.*/);
      await page.evaluate(() => (window as any).__site.ask());
      if (viewport.width <= 600) {
        // FR-024: what is asked before a stop has the room of the picture.
        await page.getByRole("button", { name: "Stop…", exact: true }).click();
        await expect(site).toBeHidden();
        await page.locator(".task-talk__stop").getByRole("button", { name: "Keep running", exact: true }).click();
        await expect(site).toBeVisible();
      }
      await expect(words).toHaveText("Waits for your answer");
      await expect(site).toHaveAttribute("data-asks", "true");
      await fits(page);
      expect(await covered(page)).toEqual([]);
      await photos(page, info, "site-asks");
    });

    // FR-012, FR-013, AC-003.
    test("keeps the street short, however much was built", async ({ page }, info) => {
      await open(page, "?view=issues", { built: 312, running: 6 });
      const town = page.locator(".tasks-screen .town");
      await expect(town).toContainText("312 built");
      await expect(town).toHaveAttribute("data-size", "3");
      await expect(town.locator(".town__street > ul:first-of-type > li")).toHaveCount(4);
      await expect(town.locator(".town__built > li")).toHaveCount(16);
      await expect(town.locator(".town__built a").first()).toHaveAttribute("href", /issue=8000/);
      await fits(page);
      await photos(page, info, "town");
      // NF-001: marks and people go on one beat, so the page is drawn once for all.
      const beats = () => page.evaluate(() => document.getAnimations()
        .filter(motion => motion.playState === "running" && motion.effect?.getTiming().iterations === Infinity)
        .map(motion => [(motion as CSSAnimation).animationName, motion.startTime]));
      const together = async () => {
        await expect.poll(async () => (await beats()).filter(([, start]) => start !== 0)).toEqual([]);
        expect((await beats()).map(([name]) => name)).toEqual(expect.arrayContaining(["site-works-pose-1", "task-mark-hits"]));
      };
      await together();
      // They still do after the page was hidden for a while.
      const hide = (hidden: boolean) => page.evaluate(hidden => {
        Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
        document.dispatchEvent(new Event("visibilitychange"));
        return document.getAnimations().filter(motion => motion.playState === "running" && motion.effect?.getTiming().iterations === Infinity).length;
      }, hidden);
      expect(await hide(true)).toBe(0);
      await page.waitForTimeout(150);
      await hide(false);
      await together();
      // What does not fit beside the others is still there to be opened.
      await town.locator(".town__built a").last().scrollIntoViewIfNeeded();
      await expect(town.locator(".town__built a").last()).toBeInViewport();
      await fits(page);
    });
  });
}

// The pose a figure is seen in, as a column of people.png: by the cell in sight, or
// by its own picture. `due` is the pose of one who waits, on the beat of the page.
const poseNow = (page: Page, figure: string) => page.locator(figure).first().evaluate(element => {
  const cells = [...element.querySelectorAll<HTMLElement>(".site-pose")].filter(cell => cell.getClientRects().length > 0);
  const cell = cells.find(cell => getComputedStyle(cell).opacity === "1" && getComputedStyle(cell).visibility === "visible");
  const own = getComputedStyle(element);
  const seen = cell ? Number(getComputedStyle(cell).getPropertyValue("--pose-frame")) : Math.round(parseFloat(own.backgroundPositionX) / -parseFloat(own.width));
  return { seen, due: 16 + Math.floor(Number(document.timeline.currentTime) % (16 * 130) / (4 * 130)), self: own.backgroundImage !== "none" };
});
// How many different pictures a part of the page shows in so many looks, two beats apart.
async function pictures(page: Page, part: string, looks = 6) {
  const seen = new Set<string>();
  for (let look = 0; look < looks; look += 1) {
    seen.add((await page.locator(part).first().screenshot()).toString("base64"));
    await page.waitForTimeout(2 * 130);
  }
  return seen.size;
}

for (const [name, viewport] of Object.entries({ desktop: SIZES.desktop, phone: SIZES.phone })) {
  test.describe(`the figures of a site on a ${name}`, () => {
    test.use({ viewport, deviceScaleFactor: 1 });

    // FR-006: while the task goes on, what is seen of the site changes with time, and
    // it goes on changing when the page, the conversation or the task comes back.
    test("go on moving when the site is seen again", async ({ page }) => {
      await open(page, "?issue=8232", { running: 3 });
      const ground = page.locator(".site__ground");
      await expect(ground.locator(".site-person[data-trade=carpenter]")).toBeVisible();
      expect(await pictures(page, ".site__ground")).toBeGreaterThan(2);
      // The page was hidden, and is seen again.
      const hide = (hidden: boolean) => page.evaluate(hidden => {
        Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
        document.dispatchEvent(new Event("visibilitychange"));
      }, hidden);
      await hide(true);
      expect(await pictures(page, ".site__ground", 3)).toBe(1);
      await hide(false);
      expect(await pictures(page, ".site__ground")).toBeGreaterThan(2);
      // The terminal was looked at, and the conversation again.
      await page.getByRole("button", { name: "Terminal", exact: true }).click();
      await expect(ground).toHaveCount(0);
      await page.getByRole("button", { name: "Conversation", exact: true }).click();
      await expect(ground).toBeVisible();
      expect(await pictures(page, ".site__ground")).toBeGreaterThan(2);
      // Another task was looked at, and this one again.
      const task = (id: string) => page.evaluate(id => document.querySelector<HTMLElement>(`[data-side-task="${id}"]`)!.click(), id);
      await task("t0");
      await expect(page.locator(".task-talk__number")).toHaveText("#8231");
      await expect(ground).toBeVisible();
      expect(await pictures(page, ".site__ground")).toBeGreaterThan(2);
      await task("t1");
      await expect(page.locator(".task-talk__number")).toHaveText("#8232");
      await expect(ground.locator(".site-person[data-trade=carpenter]")).toBeVisible();
      expect(await pictures(page, ".site__ground")).toBeGreaterThan(2);
      // It went out of sight, and came back.
      await page.addStyleTag({ content: ".site[data-away] { margin-block-start: 300vh; }" });
      await page.locator(".site").evaluate(site => site.toggleAttribute("data-away", true));
      await expect.poll(() => moving(page, ".site__ground")).toBe(0);
      await page.locator(".site").evaluate(site => site.toggleAttribute("data-away", false));
      await expect.poll(() => moving(page, ".site__ground")).toBeGreaterThan(0);
      expect(await pictures(page, ".site__ground")).toBeGreaterThan(2);
    });
  });
}

// The face of the PM waves once for something new (PmFigure), and a face out of sight
// loses what it was told. It draws itself while it waves, and its cells go on after.
test("a face that waves once draws itself, and its cells take over after it", async ({ page }) => {
  await open(page, "?view=issues", { built: 16, running: 3 });
  await expect(page.locator(".town__plot .site-person").first()).toBeInViewport();
  // The face as PmFigure writes it.
  await page.evaluate(() => {
    const face = document.createElement("span"), person = document.createElement("span");
    face.className = "site-window";
    person.className = "site-person";
    Object.assign(person.dataset, { trade: "foreman", does: "work", told: "waves" });
    for (let cell = 0; cell < 6; cell += 1) person.append(Object.assign(document.createElement("span"), { className: "site-pose" }));
    face.append(person);
    document.querySelector(".town")!.prepend(face);
  });
  const face = ".town > .site-window > .site-person";
  expect(await drawnBy(page, face)).toMatchObject({ self: true, cells: 0, motions: ["site-works"] });
  await page.locator(face).evaluate(person => { delete person.dataset.told; });
  expect(await drawnBy(page, face)).toMatchObject({ self: false, cells: 6 });
  expect((await drawnBy(page, face)).motions).toContain("site-works-pose-1");
});

// What was told once is not told again, and who waits keeps the beat of the page,
// when the site comes to stand on whole pixels or leaves them: a window is made one
// pixel wider or narrower.
test("a figure keeps its beat when the site is drawn the other way", async ({ page }) => {
  await page.setViewportSize({ width: 1281, height: 860 });
  await open(page, "?issue=8231");
  const site = page.locator(".site"), foreman = ".site__core > .site-person[data-trade=foreman]";
  await expect(site.locator(".site__words b")).toHaveText("Writing code");
  await record(page, { conditions: { met: 1, total: 4 } });
  await expect(site).toContainText("1 of 4 conditions met");
  await record(page, { phase: "reviewing", conditions: { met: 2, total: 4 } });
  await expect(site).toHaveAttribute("data-event", "met");
  await record(page, { phase: "implementing", conditions: { met: 2, total: 4 }, sent_back: 1, review_failure: { reviewed_sha: "0123456789" } });
  await expect(site).toHaveAttribute("data-event", "sent_back");
  await expect(page.locator(foreman)).toHaveAttribute("data-told", "waves");
  // The foreman waved three times, and waits.
  await page.waitForTimeout(2600);
  const waits = async (self: boolean) => {
    for (let look = 0; look < 8; look += 1) {
      const pose = await poseNow(page, foreman);
      expect(pose, `look ${look}`).toEqual({ seen: pose.due, due: pose.due, self });
      await page.waitForTimeout(170);
    }
  };
  await waits(true);
  // What is looked at is what the page shows: the way of drawing changes with the
  // next picture of the screen, not before it.
  const wide = async (width: number) => {
    await page.setViewportSize({ width, height: 860 });
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  };
  await wide(1280);
  await waits(false);
  await wide(1281);
  await waits(true);
});

// FR-002: without the pictures the words and the marks are the same.
test("the pictures can be left out", async ({ page }) => {
  await open(page, "?view=issues&site=off", { built: 3 });
  await expect(page.locator('.knowledge-row[data-issue-number="8231"], [data-side-task="t0"]').first()).toBeVisible();
  await expect(page.locator(".site, .town, .site-window")).toHaveCount(0);
});

// NF-003, AC-005.
test("nothing moves for a person who asked for less movement", async ({ page }) => {
  await open(page, "?issue=8231");
  await expect(page.locator(".site__words b")).toHaveText("Writing code");
  expect(await moving(page, ".site")).toBeGreaterThan(0);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect.poll(() => moving(page, ".site")).toBe(0);
  // What happens now is told by the picture as it stands.
  await record(page, { phase: "reviewing" });
  await expect(page.locator(".site__words b")).toHaveText("Being checked");
  expect(await moving(page, ".site")).toBe(0);
});

test("the words stay readable with the person's own colors", async ({ page }, info) => {
  await page.emulateMedia({ forcedColors: "active" });
  await open(page, "?issue=8231");
  await expect(page.locator(".site__words b")).toBeVisible();
  await photo(page, info, "site-forced-colors");
});
