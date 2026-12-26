// SPEC #3820 T-006d: drive the production routes restored by Issue #8040 and
// collect their perf-log samples for inventory paths P03 (project switch),
// P04 (pane create, the synchronous Shell process side) and P06 (prompt send).
// The first suite is a measurement driver: it runs only against an isolated
// browser-check instance and writes raw samples to GWT_PERF_INVENTORY_OUT.
// The second suite is the CI regression gate for the routes already inside
// their budget (T-016 / AC-4). See docs/perf/issue-3820/README.md.
import { inventory } from "../launch-options.cjs";
import { seedFixturePm } from "./_helpers/pm-state.cjs";
import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readdir, readFile, realpath, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { startExactRelaunchFixture } from "./_helpers/exact-relaunch";
import { gotoLiveGwt, liveGwtProjectUrl, readLiveHubCatalog, sendLiveGwtEvent, withLiveGwtBackendLock } from "./_helpers/live-gwt";

const SAMPLES = Number(process.env.GWT_PERF_INVENTORY_SAMPLES ?? "10");
test.use({ launchOptions: inventory });

test.describe("SPEC #3820 route inventory", () => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  const home = process.env.GWT_PLAYWRIGHT_CHECK_HOME;
  const out = process.env.GWT_PERF_INVENTORY_OUT;
  test.skip(!base || !home || !out, "requires an isolated browser-check instance and GWT_PERF_INVENTORY_OUT");
  test.setTimeout(1_200_000);
  test.use({ viewport: { width: 1440, height: 900 } });

  test("P03 / P04 / P06 production route samples", async ({ page }, info) => {
    await withLiveGwtBackendLock(base!, info, async () => {
      const theme = info.project.name.endsWith("light") ? "light" : "dark";
      const keys = [await openFixture(page, base!, home!, "a"), await openFixture(page, base!, home!, "b")];
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      const created: string[] = [];
      try {
        await page.bringToFront();
        await gotoLiveGwt(page, base!, { projectKey: keys[0], enableTestBridge: true });
        await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
        await waitOwnerHealthy(page);

        // P04: every Shell creation is one route:pane.create sample.
        const p04From = new Date();
        for (let index = 0; index < SAMPLES; index += 1) {
          created.push(await createShell(page));
        }
        const p04 = await routeSamples(home!, "route:pane.create", p04From, SAMPLES);

        // P06: every submit (Enter) reaching the Shell PTY is one route:prompt.send sample.
        const shell = created[created.length - 1];
        // Let the 15 s owner attach grace pass so input reaches the resident owner.
        await page.waitForTimeout(16_000);
        const p06From = new Date();
        for (let index = 0; index < SAMPLES; index += 1) {
          await sendLiveGwtEvent(page, { kind: "terminal_input", id: shell, data: `echo p06-${index}\r` });
          await page.waitForTimeout(300);
        }
        const p06 = await routeSamples(home!, "route:prompt.send", p06From, SAMPLES);

        // P03: navigating between the two Project routes is a project switch; the
        // frontend reports navigation start -> first workspace frame.
        const p03From = new Date();
        for (let index = 0; index < SAMPLES; index += 1) {
          const target = keys[(index + 1) % 2];
          await page.goto(liveGwtProjectUrl(base!, target), { referer: page.url() });
          // The frontend itself reports navigation start -> first workspace frame.
          await page.waitForLoadState("load");
          await page.waitForTimeout(1_500);
        }
        const p03 = await routeSamples(home!, "route:project.switch", p03From, SAMPLES);

        expect(errors, "console and page errors").toEqual([]);
        const record = { theme, samples_per_path: SAMPLES, recorded_at: new Date().toISOString(),
          P03: p03, P04: p04, P06: p06, console_errors: errors };
        await mkdir(out!, { recursive: true });
        await writeFile(join(out!, `routes-${theme}.json`), JSON.stringify(record, null, 2) + "\n");
        await info.attach(`routes-${theme}`, { body: JSON.stringify(record), contentType: "application/json" });
      } finally {
        await gotoLiveGwt(page, base!, { projectKey: keys[0], enableTestBridge: true }).catch(() => {});
        for (const id of created) await sendLiveGwtEvent(page, { kind: "close_window", id }).catch(() => {});
        for (const key of keys) {
          await readLiveHubCatalog(page, base!, {
            send: { kind: "preview_close_project", project_key: key, project_wide: true },
          }).catch(() => {});
        }
      }
    });
  });
});

// SPEC #3820 T-016 / AC-4: the inventory routes whose value is inside the #3700
// budget, and whose production instrumentation a CI runner can drive, must stay
// there. Each route is driven on a fresh isolated instance and judged by
// `perf.summary`, so the budget values stay in crates/gwt/src/perf and a route
// that stops recording fails as well (the Issue #8040 class). P18 scroll has no
// #3700 route, so the page measures it against the interaction budget plus one
// frame. P03 project switch is driven and reported, and its mechanism is
// judged instead of its time (Issue #8106, docs/perf/issue-8106/README.md).
// Not gated here: P08 search needs the real embedding model (nightly
// `real_e5_search_route_stays_within_its_budget`), and P16 hook health keeps
// its own Rust budget test.
const GATE_OPENS = 10;
const GATE_SAMPLES = 20;
// crates/gwt/src/perf/budget.rs DEFAULT_FRAME_BUDGET_MS; perf.summary does not report it.
const FRAME_BUDGET_MS = 16;
const GATED_ROUTES = [
  { path: "P02", target: "route:project.open", operations: GATE_OPENS },
  { path: "P04", target: "route:pane.create", operations: GATE_SAMPLES },
  { path: "P05", target: "route:pane.close", operations: GATE_SAMPLES },
  { path: "P06", target: "route:prompt.send", operations: GATE_SAMPLES },
  { path: "P13", target: "gwtd:board.post", operations: GATE_SAMPLES },
];

test.describe("SPEC #3820 route budget gate", () => {
  test.skip(process.env.GWT_PLAYWRIGHT_ROUTE_BUDGET_GATE !== "1", "requires checkout gwt/gwtd binaries");
  test.skip(process.platform === "win32", "the isolated fixture requires POSIX executables");
  test.use({ viewport: { width: 1440, height: 900 } });

  test("in-budget inventory routes stay inside their #3700 budgets", async ({ page }, info) => {
    test.setTimeout(600_000);
    const fixture = await startExactRelaunchFixture(info, {
      page,
      // Keep the fixed workload fully sampled while leaving route budgets at their defaults.
      prepare: async ({ home }) => {
        await writeFile(join(home, ".gwt", "config.toml"), "[perf]\nself_budget_cpu_percent = 100.0\n");
      },
    });
    try {
      const theme = info.project.name.endsWith("light") ? "light" : "dark";
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });

      // P02: every first open of a repository is one route:project.open sample.
      let projectKey = "";
      let other = { root: "", key: "" };
      for (let index = 0; index < GATE_OPENS; index += 1) {
        const { root, key } = await prepareProjectFixture(fixture.home, `gate-${index}`);
        const opened = fixtureOperation(fixture, "project.open", { path: root });
        expect(JSON.parse(opened.output).project_key).toBe(key);
        projectKey = key;
        if (index === 0) other = { root, key };
        if (index + 1 < GATE_OPENS) {
          await readLiveHubCatalog(page, fixture.url, {
            send: { kind: "preview_close_project", project_key: projectKey, project_wide: true },
            until: (catalog, key) => !catalog.projects.some(project =>
              project.project_key === key && project.execution?.effective_state !== "stopped"),
            arg: projectKey,
          });
        }
      }
      await page.bringToFront();
      await gotoLiveGwt(page, fixture.url, { projectKey, enableTestBridge: true });
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await waitOwnerHealthy(page);

      // P04: every Shell creation is one route:pane.create sample.
      const shells: string[] = [];
      for (let index = 0; index < GATE_SAMPLES; index += 1) shells.push(await createShell(page));

      // P06: every submit reaching the Shell PTY is one route:prompt.send sample.
      // Let the 15 s owner attach grace pass so input reaches the resident owner.
      await page.waitForTimeout(16_000);
      for (let index = 0; index < GATE_SAMPLES; index += 1) {
        await sendLiveGwtEvent(page, { kind: "terminal_input", id: shells[shells.length - 1], data: `echo p06-${index}\r` });
        await page.waitForTimeout(300);
      }

      // P03 (Issue #8106): a Project switch is a page navigation. Its value is over
      // the #3700 budget on a loaded host, so the route is reported here, not
      // judged. What made it slow is judged: a switch revalidates its assets
      // instead of downloading them again, and the page opens the Project
      // connection while the document is still parsing, before any module runs,
      // and the frame that presents the workspace opens at most the frontmost
      // terminal. Half of the switches land on the 20 Shells.
      await readLiveHubCatalog(page, fixture.url, {
        send: { kind: "reopen_recent_project", path: other.root },
        until: (catalog, expected) => catalog.projects.some(project => project.project_key === expected), arg: other.key,
      });
      await page.addInitScript(() => {
        window.WebSocket = new Proxy(window.WebSocket, { construct(Target, args) {
          if (String(args[0]).includes("repo_hash=") && (window as any).__gwtProjectSocketAt === undefined) {
            (window as any).__gwtProjectSocketAt = performance.now();
            (window as any).__gwtProjectSocketWhileParsing = document.readyState === "loading";
          }
          return new Target(...args as ConstructorParameters<typeof WebSocket>);
        } });
        // Terminals that xterm opened before the app reported its first frame.
        const send = WebSocket.prototype.send;
        WebSocket.prototype.send = function (data) {
          if (typeof data === "string" && data.includes('"startup_first_frame"')) (window as any).__gwtFirstFrameReported = true;
          return send.call(this, data);
        };
        (window as any).__gwtTerminalsBeforeFirstFrame = 0;
        new MutationObserver(records => {
          if ((window as any).__gwtFirstFrameReported) return;
          for (const record of records) for (const node of record.addedNodes) {
            if (node instanceof Element && node.classList.contains("xterm")) (window as any).__gwtTerminalsBeforeFirstFrame += 1;
          }
        }).observe(document, { childList: true, subtree: true });
      });
      const switchesFrom = new Date();
      const switches: Array<{ transferred_bytes: number; socket_ms: number; socket_while_parsing: boolean;
        terminals_before_first_frame: number; first_frame_reported: boolean; app_js_ms: number }> = [];
      for (let index = 0; index < GATE_SAMPLES; index += 1) {
        await page.goto(liveGwtProjectUrl(fixture.url, index % 2 === 0 ? other.key : projectKey), { referer: page.url() });
        await page.waitForLoadState("load");
        // The sample is taken when the page reports its first frame. Leaving
        // earlier on a loaded host loses it.
        await page.waitForFunction(() => (window as any).__gwtFirstFrameReported === true, undefined, { timeout: 30_000 });
        await page.waitForTimeout(1_000);
        switches.push(await page.evaluate(() => {
          const assets = (performance.getEntriesByType("resource") as PerformanceResourceTiming[])
            .filter(entry => /\.(m?js|css)$/.test(new URL(entry.name).pathname));
          return { transferred_bytes: assets.reduce((sum, entry) => sum + entry.transferSize, 0),
            socket_ms: (window as any).__gwtProjectSocketAt,
            socket_while_parsing: (window as any).__gwtProjectSocketWhileParsing === true,
            terminals_before_first_frame: (window as any).__gwtTerminalsBeforeFirstFrame,
            first_frame_reported: (window as any).__gwtFirstFrameReported === true,
            app_js_ms: assets.find(entry => entry.name.endsWith("/app.js"))!.responseEnd };
        }));
      }

      // P18: wheel input on the top Shell until the frame presenting the moved viewport.
      const scroll = await scrollLatency(page, shells[shells.length - 1], GATE_SAMPLES);

      // P05: every accepted close is one route:pane.close sample.
      for (const id of shells) {
        await sendLiveGwtEvent(page, { kind: "close_window", id });
        await expect.poll(async () => (await projectWindows(page)).some(window => window.id === id), { timeout: 30_000 }).toBe(false);
      }

      // P13: every board.post operation is one gwtd:board.post sample.
      for (let index = 0; index < GATE_SAMPLES; index += 1) {
        const posted = fixtureOperation(fixture, "board.post", { kind: "status", body: `Route budget gate ${index}`, broadcast: true });
        expect(posted.ok, `board.post ${index}: ${JSON.stringify(posted)}`).toBe(true);
      }

      const summary = () => {
        const targets: any[] = JSON.parse(fixtureOperation(fixture, "perf.summary").output).targets;
        return GATED_ROUTES.map(route => ({ ...route, ...targets.find(target => target.target === route.target) }));
      };
      // The collector is best effort. Require 90% of the fixed workload so
      // occasional sample loss is tolerated and a missing route still fails.
      await expect.poll(() => summary()
        .filter(route => (route.count ?? 0) < Math.ceil(route.operations * 0.9))
        .map(route => route.path),
        { timeout: 30_000, message: "routes below the minimum sample count" }).toEqual([]);
      const report = JSON.parse(fixtureOperation(fixture, "perf.summary").output);
      const interaction = report.monitoring_rules.find((rule: any) => rule.budget_source === "interaction_class_default").budget;
      const gated = [...summary(), { path: "P18", target: "page:terminal.scroll", operations: GATE_SAMPLES, ...scroll,
        budget: interaction + FRAME_BUDGET_MS, over_budget: !(scroll.p95 <= interaction + FRAME_BUDGET_MS) }];
      const observed = { path: "P03", target: "route:project.switch", judged: false, switches,
        ...await routeSamples(fixture.home, "route:project.switch", switchesFrom, GATE_SAMPLES) };
      // The attachment is retained only for a failed run; the log always has the time.
      // Even samples land on the empty Project, odd ones on the 20 Shells.
      const worst = (rest: number) => Math.max(0, ...(observed.samples_ms as number[]).filter((_, index) => index % 2 === rest));
      console.log(`P03 route:project.switch ${theme} (observed, not judged): n ${observed.n} p50 ${observed.p50_ms}ms p95 ${observed.p95_ms}ms max ${observed.max_ms}ms`
        + ` (max to the empty Project ${worst(0)}ms, to the 20 Shells ${worst(1)}ms)`);
      const evidence = JSON.stringify([...gated, observed], null, 2);
      await info.attach(`route-budget-gate-${theme}`, { body: evidence, contentType: "application/json" });
      const out = process.env.GWT_PERF_INVENTORY_OUT;
      if (out) {
        await mkdir(out, { recursive: true });
        await writeFile(join(out, `route-budget-gate-${theme}.json`), evidence + "\n");
      }
      expect(gated.filter(route => !(route.budget > 0)).map(route => route.path), "routes without a #3700 budget").toEqual([]);
      expect(observed.n, "P03 switches recorded by route:project.switch").toBeGreaterThanOrEqual(Math.ceil(GATE_SAMPLES * 0.9));
      expect(switches.filter(sample => !(sample.transferred_bytes < 256 * 1024)), "switches that downloaded their assets again").toEqual([]);
      // Not socket_ms < app_js_ms: a revalidated app.js can arrive within 0.1 ms of the connection.
      expect(switches.filter(sample => !sample.socket_while_parsing), "switches that connected only after the document was parsed").toEqual([]);
      expect(switches.filter(sample => !sample.first_frame_reported || sample.terminals_before_first_frame > 1),
        "switches that opened more than the frontmost terminal before their first frame").toEqual([]);
      const over = gated.filter(route => route.over_budget !== false);
      // One late sample and a slower route both show only as a p95. The log
      // outlives the attachment, so it names the samples behind it.
      for (const { path, target, samples_ms } of over) {
        const samples = samples_ms ?? (await routeSamples(fixture.home, target, new Date(0), 1)).samples_ms;
        console.log(`${path} ${target} ${theme} over its budget, samples in ms: ${samples.map((value: number) => value.toFixed(1)).join(" ")}`);
      }
      // One list, so a single run names every route that left its budget.
      expect(over.map(route => `${route.path} ${route.target} p95 ${route.p95}ms exceeds its ${route.budget}ms budget`),
        "routes over budget").toEqual([]);
      expect(errors, "console and page errors").toEqual([]);
    } finally {
      await fixture.stop();
    }
  });
});

function fixtureOperation(fixture: { home: string; project: string }, operation: string, params: Record<string, unknown> = {}) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GWT_")));
  Object.assign(env, { HOME: fixture.home, USERPROFILE: fixture.home, GIT_CONFIG_NOSYSTEM: "1" });
  const gwtd = join(process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT!, "target", "debug", "gwtd");
  return JSON.parse(execFileSync(gwtd, { cwd: fixture.project, env, encoding: "utf8",
    input: JSON.stringify({ schema_version: 1, operation, params }) + "\n" }));
}

async function openFixture(page: Page, base: string, home: string, label: string): Promise<string> {
  const { root, key } = await prepareProjectFixture(home, label);
  await readLiveHubCatalog(page, base, {
    send: { kind: "reopen_recent_project", path: root },
    until: (catalog, expected) => catalog.projects.some(project => project.project_key === expected), arg: key,
  });
  return key;
}

async function prepareProjectFixture(home: string, label: string) {
  const fixture = await realpath(await mkdtemp(join(home, `perf-3820-route-${label}-`)));
  const source = join(fixture, "source");
  const root = join(fixture, "project");
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GWT_")));
  Object.assign(env, { HOME: home, USERPROFILE: home, GIT_CONFIG_NOSYSTEM: "1" });
  execFileSync("git", ["init", "-q", source], { env });
  execFileSync("git", ["-C", source, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
    "commit", "--allow-empty", "-qm", "Perf fixture"], { env });
  execFileSync("git", ["-C", source, "worktree", "add", "--detach", "-q", root], { env });
  const gwtd = join(process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT!, "target", "debug", "gwtd");
  // The running instance may still hold the Agent registry transaction of the
  // previous open, which refuses this read; wait for it to settle.
  let key = "";
  await expect.poll(() => {
    try {
      key = JSON.parse(execFileSync(gwtd, { cwd: root, env, encoding: "utf8", stdio: ["pipe", "pipe", "pipe"], input: JSON.stringify({
        schema_version: 1, operation: "issue.monitor.status", params: {},
      }) + "\n" })).project_store?.hash ?? "";
    } catch (error: any) {
      return String(error.stderr ?? error.message);
    }
    return key;
  }, { timeout: 30_000, message: "project store hash of the fixture repository" }).toMatch(/^[a-f0-9]{16}$/);
  const projectState = join(home, ".gwt", "projects", key, "project-state");
  await mkdir(projectState, { recursive: true });
  seedFixturePm(projectState);
  await writeFile(join(projectState, "issue-monitor.json"), '{"enabled":false,"max_active_agents":1,"priority_order":[]}');
  return { root, key };
}

async function waitOwnerHealthy(page: Page) {
  const readiness = await page.waitForFunction(() => (window as any).__gwtPlaywrightMessages
    .find(({ payload }: any) => payload.kind === "migration_detected" ||
      (payload.kind === "project_owner_health" && payload.health.state === "healthy"))?.payload.kind,
  undefined, { timeout: 30_000 }).then(value => value.jsonValue()).catch(() => "owner readiness timed out");
  expect(readiness, "GUI presence (Healthy project owner)").toBe("project_owner_health");
}

async function projectWindows(page: Page): Promise<Array<{ id: string; preset: string; z_index?: number }>> {
  return page.evaluate(() => {
    // Not the bounded message buffer: 20 Shells emit enough terminal frames to evict the snapshot.
    const workspace = (window as any).__gwtPlaywrightWorkspaceState?.workspace;
    return (workspace?.tabs ?? []).flatMap((tab: any) => tab.workspace.windows);
  });
}

// Inventory P18: the wheel event timeStamp until the callback of the first
// animation frame that observes the moved xterm viewport, over a 3000-line
// scrollback.
async function scrollLatency(page: Page, id: string, samples: number) {
  // Only the front window lays out its terminal, and only a load picks it up.
  await sendLiveGwtEvent(page, { kind: "focus_window", id });
  await expect.poll(async () => (await projectWindows(page)).reduce((top, window) =>
    !top || (window.z_index || 0) > (top.z_index || 0) ? window : top, null as { id: string; z_index?: number } | null)?.id).toBe(id);
  await page.reload();
  await expect(page.locator(`.split-pane .workspace-window[data-id="${id}"]`)).toBeVisible();
  // Output written before the terminal attaches arrives as a screen snapshot without scrollback.
  await expect.poll(() => page.evaluate(id => (window as any).__gwtTerminalTestApi.bufferText(id).trim(), id),
    { timeout: 30_000, message: "prompt of the attached Shell" }).toMatch(/[^\n]+[>$#%]$/);
  await sendLiveGwtEvent(page, { kind: "terminal_input", id, data: "seq 1 3000\r" });
  await expect.poll(() => page.evaluate(id => (window as any).__gwtTerminalTestApi.metrics(id).baseY, id),
    { timeout: 30_000, message: "scrollback of the scrolled Shell" }).toBeGreaterThan(1000);
  const box = (await page.locator(`.workspace-window[data-id="${id}"] .xterm-screen`).boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  const values: number[] = [];
  for (let index = 0; index < samples; index += 1) {
    const pending = page.evaluate(id => new Promise<number>((resolve, reject) => {
      const api = (window as any).__gwtTerminalTestApi;
      const before = api.metrics(id).viewportY;
      const started = performance.now();
      let wheel = 0;
      document.addEventListener("wheel", event => { wheel = event.timeStamp; }, { capture: true, passive: true, once: true });
      const tick = () => {
        // Not the frame start time rAF passes: that hides a slow wheel handler.
        if (wheel > 0 && api.metrics(id).viewportY !== before) return resolve(performance.now() - wheel);
        if (performance.now() - started > 10_000) return reject(new Error("no frame presented the scrolled viewport"));
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    }), id);
    await page.mouse.wheel(0, index % 2 === 0 ? -400 : 400);
    values.push(await pending);
    await page.waitForTimeout(150);
  }
  const sorted = [...values].sort((a, b) => a - b);
  const rank = (q: number) => sorted[Math.max(0, Math.ceil(q * sorted.length) - 1)];
  return { count: values.length, p50: rank(0.5), p95: rank(0.95), max: sorted[sorted.length - 1], samples_ms: values };
}

async function createShell(page: Page): Promise<string> {
  const before = new Set((await projectWindows(page)).map(window => window.id));
  await sendLiveGwtEvent(page, { kind: "create_window", preset: "shell" });
  await expect.poll(async () => (await projectWindows(page)).filter(window => window.preset === "shell" && !before.has(window.id)),
    { timeout: 30_000 }).toHaveLength(1);
  return (await projectWindows(page)).find(window => window.preset === "shell" && !before.has(window.id))!.id;
}

// Production samples of one route written by the isolated instance since
// `from`. The count is reported beside the number of operations driven rather
// than asserted, so a missing sample is evidence instead of a failed run.
async function routeSamples(home: string, target: string, from: Date, operations: number) {
  const dir = join(home, ".gwt", "logs", "perf");
  const read = async () => {
    const values: number[] = [];
    for (const name of (await readdir(dir).catch(() => [] as string[])).filter(name => name.endsWith(".jsonl"))) {
      for (const line of (await readFile(join(dir, name), "utf8")).split("\n")) {
        if (!line.includes(`"${target}"`)) continue;
        const record = JSON.parse(line);
        if (record.type === "sample" && Date.parse(record.timestamp) >= from.getTime()) values.push(record.value);
      }
    }
    return values;
  };
  let values = await read();
  for (let idle = 0; values.length < operations && idle < 20; idle += 1) {
    await new Promise(resolve => setTimeout(resolve, 1_000));
    const next = await read();
    if (next.length > values.length) idle = 0;
    values = next;
  }
  const sorted = [...values].sort((a, b) => a - b);
  const rank = (q: number) => sorted.length ? sorted[Math.max(0, Math.ceil(q * sorted.length) - 1)] : null;
  return { operations, n: values.length, p50_ms: rank(0.5), p95_ms: rank(0.95), max_ms: sorted.length ? sorted[sorted.length - 1] : null,
    samples_ms: values };
}
