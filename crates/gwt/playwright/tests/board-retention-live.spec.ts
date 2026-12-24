import { mkdir, readFile, realpath, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import { gotoLiveGwt, sendLiveGwtEvent } from "./_helpers/live-gwt";
import { chooseInNavigation } from "./_helpers/navigation";

test("ordinary reconnect recovers Board and Logs reads without losing drafts or filters", async ({ page }, info) => {
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires an isolated checkout server");
  expect(await realpath(process.env.GWT_PLAYWRIGHT_CHECK_HOME!)).not.toBe(await realpath(homedir()));
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  await gotoLiveGwt(page, base!, { enableTestBridge: true });
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  for (const preset of ["board", "logs"]) {
    await sendLiveGwtEvent(page, { kind: "create_window", preset,
      bounds: { x: 30, y: 30, width: 1200, height: 800 } });
    await expect(page.locator(`.workspace-window[data-preset="${preset}"]`).last().locator(`.${preset}-status`)).not.toContainText("Loading");
  }
  const board = page.locator('.workspace-window[data-preset="board"]').last();
  const logs = page.locator('.workspace-window[data-preset="logs"]').last();
  await chooseInNavigation(page, '.op-rail__surface[data-surface="board"]');
  await expect(board).toBeVisible();
  await expect(board.locator(".board-destination-text")).toHaveText("Local");
  const boardId = (await board.getAttribute("data-id"))!;
  const logsId = (await logs.getAttribute("data-id"))!;
  await page.evaluate(({ boardId, logsId, projectRoot }) => {
    const board = document.querySelector(`.workspace-window[data-id="${boardId}"]`)!;
    const logs = document.querySelector(`.workspace-window[data-id="${logsId}"]`)!;
    const input = board.querySelector(".board-textarea") as HTMLTextAreaElement;
    const filter = logs.querySelector(".logs-search-input") as HTMLInputElement;
    input.value = "Unsent reconnect draft";
    input.dispatchEvent(new Event("input"));
    input.setSelectionRange(2, 7);
    filter.value = "retained reconnect filter";
    filter.dispatchEvent(new Event("input"));
    const old = (window as any).__gwtPlaywrightSockets.findLast((socket: WebSocket) =>
      socket.readyState === WebSocket.OPEN && new URL(socket.url).searchParams.has("repo_hash"));
    if (!old) throw new Error("missing owning project socket");
    const send = WebSocket.prototype.send;
    const state = { old, board, logs, input, filter, held: [] as any[], recovered: [] as any[],
      configReads: [] as any[], writes: [] as any[],
      sequence: (window as any).__gwtPlaywrightMessageSequence,
      restore() { WebSocket.prototype.send = send; } };
    WebSocket.prototype.send = function (data) {
      const request = typeof data === "string" ? JSON.parse(data) : null;
      if (this !== old && request?.kind === "get_project_board_config") state.configReads.push(request);
      if (request && ["post_board_entry", "update_project_board_config"].includes(request.kind)) state.writes.push(request);
      if (request && [boardId, logsId].includes(request.id)) {
        if (this === old && ["load_board", "load_logs"].includes(request.kind)) {
          state.held.push(request); return;
        }
        if (this !== old) state.recovered.push(request);
      }
      return send.call(this, data);
    };
    (window as any).__boardLogsReconnect = state;
    // Simulate a cached destination that changed while this client was offline.
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "project_board_config", project_root: projectRoot,
      resolved_provider: "slack", resolved_channel: "#stale-reconnect",
    } }));
    (board.querySelector('[data-action="refresh-board"]') as HTMLButtonElement).click();
    (logs.querySelector('[data-action="refresh-logs"]') as HTMLButtonElement).click();
  }, { boardId, logsId, projectRoot: process.env.GWT_PLAYWRIGHT_PROJECT_ROOT! });
  try {
    await expect.poll(() => page.evaluate(() => (window as any).__boardLogsReconnect.held.map((row: any) => row.kind)))
      .toEqual(["load_board", "load_logs"]);
    await expect(board.locator(".board-status")).toContainText("Loading");
    await expect(logs.locator(".logs-status")).toContainText("Loading");
    await expect(board.locator(".board-destination-text")).toHaveText("Slack #stale-reconnect");
    await page.evaluate(() => (window as any).__boardLogsReconnect.old.close());
    await expect.poll(() => page.evaluate(() => (window as any).__boardLogsReconnect.recovered))
      .toEqual([{ kind: "load_board", id: boardId, all: true },
        { kind: "load_logs", id: logsId, scope: "project" }]);
    await expect.poll(() => page.evaluate(({ boardId, logsId }) => {
      const state = (window as any).__boardLogsReconnect;
      const messages = (window as any).__gwtPlaywrightMessages.filter((row: any) => row.sequence > state.sequence);
      return ["board_entries", "log_entries"].map((kind, index) => messages.some((row: any) =>
        row.payload.kind === kind && row.payload.id === [boardId, logsId][index]));
    }, { boardId, logsId })).toEqual([true, true]);
    await expect(board.locator(".board-status")).not.toContainText("Loading");
    await expect(logs.locator(".logs-status")).not.toContainText("Loading");
    await expect.poll(() => page.evaluate(() => (window as any).__boardLogsReconnect.configReads))
      .toEqual([{ kind: "get_project_board_config", project_root: process.env.GWT_PLAYWRIGHT_PROJECT_ROOT! }]);
    await expect(board.locator(".board-destination-text")).toHaveText("Local");
    expect(await page.evaluate(() => (window as any).__boardLogsReconnect.writes)).toEqual([]);
    const controls = await page.evaluate(({ boardId, logsId }) => {
      const state = (window as any).__boardLogsReconnect;
      return { sameBoard: state.board === document.querySelector(`.workspace-window[data-id="${boardId}"]`),
        sameLogs: state.logs === document.querySelector(`.workspace-window[data-id="${logsId}"]`),
        sameInput: state.input === state.board.querySelector(".board-textarea"),
        sameFilter: state.filter === state.logs.querySelector(".logs-search-input"),
        draft: state.input.value, selection: [state.input.selectionStart, state.input.selectionEnd],
        query: state.filter.value, scope: state.logs.querySelector("[data-log-scope][aria-pressed='true']").dataset.logScope };
    }, { boardId, logsId });
    expect(controls).toEqual({ sameBoard: true, sameLogs: true, sameInput: true, sameFilter: true,
      draft: "Unsent reconnect draft", selection: [2, 7], query: "retained reconnect filter", scope: "project" });
    await expect(board).toBeVisible();
    await info.attach(`board-logs-reconnect-${theme}`, { body: await page.screenshot(), contentType: "image/png" });
    expect(errors, "zero console/page errors").toEqual([]);
  } finally {
    await page.evaluate(() => (window as any).__boardLogsReconnect?.restore());
  }
});

test("Board destination updates and runtime hook refresh preserve controls and fence unrelated events", async ({ page }, info) => {
  // A cold project startup and its first Board read share this test budget.
  test.setTimeout(120_000);
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires an isolated checkout server");
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  await page.route("**/ui-state-store.js", async route => {
    const response = await route.fetch();
    const source = await response.text();
    const anchor = "export function createUiStateStore(";
    expect(source).toContain(anchor);
    const body = source.replace(anchor, "function originalCreateUiStateStore(") + `
      export function createUiStateStore(...args) {
        const store = originalCreateUiStateStore(...args);
        const update = store.update;
        store.update = reduce => {
          update(reduce);
          const receipt = store.read()?.receipt;
          if (receipt?.kind?.startsWith("board_")) window.__boardReceipt = receipt;
        };
        return store;
      }`;
    await route.fulfill({ response, contentType: "text/javascript", body });
  });
  await gotoLiveGwt(page, base!, { enableTestBridge: true });
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  await page.evaluate(() => document.dispatchEvent(new CustomEvent("op:command", { detail: { id: "open-board" } })));
  const board = page.locator('.workspace-window[data-preset="board"]').last();
  await expect(board).toBeVisible();
  const id = (await board.getAttribute("data-id"))!;
  // Drain the initial server read before injecting controlled receipts.
  await page.waitForFunction(id => (window as any).__gwtPlaywrightMessages.some(
    ({ payload }: any) => payload.kind === "board_entries" && payload.id === id,
  ), id);
  await expect(board.locator(".board-status")).not.toContainText("Loading");
  await board.locator(".board-textarea").fill("Unsent draft");
  // Controlled inbound frames exercise the app receiver, store and real Board.
  // Capture load requests so backend replies cannot race the loading assertions.
  const result = await page.evaluate(({ id, projectRoot }) => {
    const root = document.querySelector(`.workspace-window[data-id="${id}"]`)!;
    const sent: any[] = [];
    const originalSend = WebSocket.prototype.send;
    WebSocket.prototype.send = function (data) {
      const event = typeof data === "string" ? JSON.parse(data) : null;
      if (event?.kind === "load_board") { sent.push(event); return; }
      return originalSend.call(this, data);
    };
    const inject = (detail: any) => window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail }));
    const receive = () => inject({ kind: "board_entries", id,
      entries: [{ id: "hook-post", author: "Fixture", body: "Retained entry", audience: [], created_at: "2026-10-20T00:00:00Z" }], has_more_before: false });
    receive();
    const card = root.querySelector('[data-board-entry-id="hook-post"]');
    const input = root.querySelector(".board-textarea") as HTMLTextAreaElement;
    input.focus(); input.setSelectionRange(2, 5);
    const hook = (event: any) => inject({ kind: "runtime_hook_event", event });
    const originalRaf = window.requestAnimationFrame;
    const originalCancel = window.cancelAnimationFrame;
    const frames = new Map<number, FrameRequestCallback>();
    let nextFrame = 0;
    const chip = root.querySelector("[data-action='board-destination']")!;
    const changes = new MutationObserver(() => {});
    changes.observe(chip, { childList: true, subtree: true, characterData: true });
    const renders = () => changes.takeRecords().filter(record =>
      record.type === "characterData" || record.addedNodes.length > 0).length;
    try {
      const config = { kind: "project_board_config", project_root: projectRoot,
        provider: "slack", channel: "#shared-board", resolved_provider: "slack",
        resolved_channel: "#shared-board", resolved_source: "project", signed_in: true };
      window.requestAnimationFrame = callback => { frames.set(++nextFrame, callback); return nextFrame; };
      window.cancelAnimationFrame = frame => { frames.delete(frame); };
      const before = root.querySelector(".board-destination-text");
      for (let index = 0; index < 50; index++) inject({ ...config, channel: `#shared-${index}`, resolved_channel: `#shared-${index}` });
      inject({ ...config, project_root: "", resolved_channel: "#invalid" });
      inject({ ...config, project_root: "/unrelated-project", resolved_channel: "#other" });
      const batch = { before: renders(), sameBefore: before === root.querySelector(".board-destination-text"), frames: frames.size, after: 0 };
      for (const callback of [...frames.values()]) callback(performance.now());
      batch.after = renders();
      window.requestAnimationFrame = originalRaf;
      window.cancelAnimationFrame = originalCancel;
      changes.disconnect();
      const destination = root.querySelector(".board-destination-text")!.textContent;
      hook(null); hook({ kind: "other" });
      hook({ kind: "coordination_event", project_root: "unrelated-project" });
      const ignored = sent.length;
      hook({ kind: "coordination_event" });
      const loading = root.querySelector(".board-status")!.textContent;
      hook({ kind: "coordination_event" });
      const whileLoading = sent.length;
      receive(); hook({ kind: "coordination_event" }); receive();
      const sameCard = !!card && card === root.querySelector('[data-board-entry-id="hook-post"]');
      const receipt = (window as any).__boardReceipt;
      const frozen = !!receipt && Object.isFrozen(receipt) && Object.isFrozen(receipt.entries)
        && Object.isFrozen(receipt.entries[0]) && Object.isFrozen(receipt.entries[0].audience);
      inject({ kind: "board_history_page", id, entries: [], has_more_before: false });
      const history = (window as any).__boardReceipt;
      const historyFrozen = history?.kind === "board_history_page" && Object.isFrozen(history)
        && Object.isFrozen(history.entries);
      inject({ kind: "board_error", id, message: "Board receipt recovery" });
      const error = (window as any).__boardReceipt;
      const errorShown = root.querySelector(".board-status")!.textContent!.includes("Board receipt recovery")
        && error?.kind === "board_error" && Object.isFrozen(error);
      receive();
      const recovered = !root.querySelector(".board-status")!.textContent!.includes("Board receipt recovery")
        && root.querySelector('[data-board-entry-id="hook-post"]')?.textContent?.includes("Retained entry");
      return { frozen, historyFrozen, errorShown, recovered, destination, batch, ignored, loading, whileLoading, loads: sent.map(event => event.id),
        sameCard,
        sameInput: input === root.querySelector(".board-textarea"), focused: document.activeElement === input,
        draft: input.value, selection: [input.selectionStart, input.selectionEnd] };
    } finally {
      WebSocket.prototype.send = originalSend;
      window.requestAnimationFrame = originalRaf;
      window.cancelAnimationFrame = originalCancel;
      changes.disconnect();
    }
  }, { id, projectRoot: process.env.GWT_PLAYWRIGHT_PROJECT_ROOT! });
  expect(result).toEqual({ frozen: true, historyFrozen: true, errorShown: true, recovered: true, destination: "Slack #shared-49 ⚠", batch: { before: 0, sameBefore: true, frames: 1, after: 1 },
    ignored: 0, loading: expect.stringContaining("Loading"), whileLoading: 1,
    loads: [id, id], sameCard: true, sameInput: true, focused: true,
    draft: "Unsent draft", selection: [2, 5] });
  await board.locator("[data-action='board-destination']").click();
  const popover = page.locator(".board-destination-popover");
  await expect(popover.locator("select")).toHaveValue("slack");
  await expect(popover.locator("input").first()).toHaveValue("#shared-49");
  await popover.getByRole("button", { name: "Cancel", exact: true }).click();
  const restoreRaf = await page.evaluate(({ projectRoot }) => {
    (window as any).__boardConfigRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = () => 0;
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    window.dispatchEvent(new CustomEvent("__gwt_test_inject", { detail: {
      kind: "project_board_config", project_root: projectRoot, resolved_provider: "local",
    } }));
    return true;
  }, { projectRoot: process.env.GWT_PLAYWRIGHT_PROJECT_ROOT! });
  try {
    await expect(board.locator(".board-destination-text")).toHaveText("Local", { timeout: 1000 });
  } finally {
    if (restoreRaf) await page.evaluate(() => {
      window.requestAnimationFrame = (window as any).__boardConfigRaf;
      delete (window as any).__boardConfigRaf;
      delete (document as any).visibilityState;
    });
  }
  await page.screenshot({ path: info.outputPath("board-destination.png") });
  expect(errors, "zero console/page errors").toEqual([]);
});

test("Issue #5403 Board retains 1,000 entries across 10,000 rendered pushes and pages history without rebuilding cards", async ({ page }, info) => {
  test.setTimeout(360_000);
  const base = process.env.GWT_PLAYWRIGHT_BASE_URL;
  test.skip(!base, "requires scripts/verify-issue-5403.ps1");
  const checkHome = process.env.GWT_PLAYWRIGHT_CHECK_HOME!;
  expect(await realpath(checkHome)).not.toBe(await realpath(homedir()));
  const marker = JSON.parse(await readFile(join(checkHome, "issue-5403-isolated.json"), "utf8"));
  expect(new URL(base!).origin).toBe(new URL(marker.url).origin);
  const statePath = join(checkHome, ".gwt/projects", marker.repo_hash, "project-state");
  expect(JSON.parse(await readFile(join(checkHome, ".gwt/machine-state/pm-settings.json"), "utf8")).settings.auto_start).toBe(false);
  expect(JSON.parse(await readFile(join(statePath, "issue-monitor.json"), "utf8")).enabled).toBe(false);
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  const theme = info.project.name.includes("light") ? "light" : "dark";
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  await gotoLiveGwt(page, base!);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

  // Exercise the checkout's served production surface, mounted with its real
  // markup/CSS. Deterministic incoming events avoid 10,000 disk/remote posts.
  await page.evaluate(async () => {
    const { createBoardLogsSurface } = await import("/board-logs-surface.js");
    const root = document.createElement("section");
    root.className = "workspace-window";
    root.id = "retention-fixture";
    root.style.cssText = "position:fixed;inset:20px;z-index:1000;display:flex;flex-direction:column";
    const body = document.createElement("div");
    body.className = "window-body";
    root.append(body);
    document.body.append(root);
    let cardsBuilt = 0;
    const sent: any[] = [];
    const createNode = (tag: string, className: string, text?: string) => {
      const node = document.createElement(tag);
      node.className = className;
      if (text !== undefined) node.textContent = text;
      return node;
    };
    const surface = createBoardLogsSurface({
      send: (event: any) => sent.push(event), createNode,
      createKnowledgeMarkdownBody: (entry: any, className: string) => {
        cardsBuilt++;
        return createNode("div", className, entry.body);
      },
      windowMap: new Map([["retention", root]]),
      activeWorkspace: () => ({ windows: [] }),
      activeProjectTab: () => ({ project_root: "fixture" }),
      getActiveWorkProjection: () => ({ active_works: [] }),
      sendWindowFocus: () => {}, focusWindowLocally: () => {},
    });
    surface.mountBoardWindow({ id: "retention" }, body);
    const state = surface.ensureBoardState("retention");
    const entry = (index: number) => ({ id: `post-${index}`, author: "Fixture", author_kind: "agent",
      body: `Update ${index}`, created_at: new Date(Date.UTC(2026, 9, 15) + index * 1000).toISOString() });
    const receive = (entries: any[]) => surface.applyBoardLogsReceiveEvent({
      kind: "board_entries", id: "retention", entries, has_more_before: false,
    });
    (window as any).boardRetention = { surface, state, entry, receive, sent, root, get cardsBuilt() { return cardsBuilt; } };
  });
  const metrics = await page.evaluate(async () => {
    const f = (window as any).boardRetention;
    const times: number[] = [];
    const started = performance.now();
    let maxRetained = 0, maxCards = 0;
    for (let index = 0; index < 10_000; index++) {
      const before = performance.now();
      f.receive([f.entry(index)]);
      times.push(performance.now() - before);
      maxRetained = Math.max(maxRetained, f.state.entries.length);
      maxCards = Math.max(maxCards, f.root.querySelectorAll("[data-board-entry-id]").length);
      if (maxRetained > 1000 || maxCards > 1000) throw new Error(`unbounded at push ${index}`);
      if (index % 100 === 0) await new Promise(resolve => requestAnimationFrame(resolve));
    }
    const sorted = times.slice().sort((a, b) => a - b);
    return { maxRetained, maxCards, cardsBuilt: f.cardsBuilt, totalMs: performance.now() - started,
      p95Ms: sorted[Math.floor(sorted.length * 0.95)], maxMs: sorted.at(-1),
      first: f.state.entries[0].id, last: f.state.entries.at(-1).id };
  });
  expect(metrics.maxRetained).toBe(1000);
  expect(metrics.maxCards).toBe(1000);
  expect(metrics.cardsBuilt, "exactly one new card per push").toBe(10_000);
  expect(metrics.first).toBe("post-9000");
  expect(metrics.last).toBe("post-9999");
  expect(metrics.p95Ms, "95% of pushes render within a 100ms interaction budget").toBeLessThan(100);
  expect(metrics.totalMs, "10,000 real renders stay under 120 seconds").toBeLessThan(120_000);

  const behavior = await page.evaluate(() => {
    const f = (window as any).boardRetention;
    const card = () => f.root.querySelector('[data-board-entry-id="post-9500"]');
    const retained = card();
    const input = f.root.querySelector(".board-textarea");
    input.focus(); input.value = "Unsent draft"; input.dispatchEvent(new Event("input"));
    input.setSelectionRange(3, 7);
    const scroller = f.root.querySelector(".board-timeline-scroll");
    scroller.scrollTop = retained.offsetTop;
    const beforeTop = retained.getBoundingClientRect().top;
    f.receive([f.entry(10_000)]);
    const preserved = { identity: retained === card(), focus: document.activeElement === input,
      draft: input.value, selection: [input.selectionStart, input.selectionEnd],
      scrollShift: Math.abs(retained.getBoundingClientRect().top - beforeTop) };
    // Repeated snapshots preserve nodes; edits invalidate only affected cards.
    f.receive([f.entry(9500)]);
    const repeatIdentity = retained === card();
    f.receive([{ ...f.entry(9500), body: "Edited body" }]);
    const edit = card().textContent.includes("Edited body") && retained !== card();
    f.surface.requestOlderBoardEntries("retention");
    const cursor = f.sent.at(-1).before_entry_id;
    f.surface.applyBoardLogsReceiveEvent({ kind: "board_history_page", id: "retention",
      entries: Array.from({ length: 50 }, (_, i) => f.entry(8951 + i)), has_more_before: true });
    const history = { first: f.state.entries[0].id, count: f.state.entries.length,
      latestVisible: !!f.root.querySelector(".board-load-latest") };
    f.receive([f.entry(10_001)]);
    const historyStable = f.state.entries.at(-1).id === "post-9950";
    f.root.querySelector(".board-load-latest").click();
    const latestRequest = f.sent.at(-1).kind;
    f.receive(Array.from({ length: 50 }, (_, i) => f.entry(9952 + i)));
    const latest = { first: f.state.entries[0].id, last: f.state.entries.at(-1).id,
      buttonGone: !f.root.querySelector(".board-load-latest") };
    return { preserved, repeatIdentity, edit, cursor, history, historyStable, latestRequest, latest };
  });
  expect(behavior.preserved.identity).toBe(true);
  expect(behavior.preserved.focus).toBe(true);
  expect(behavior.preserved.draft).toBe("Unsent draft");
  expect(behavior.preserved.selection).toEqual([3, 7]);
  expect(behavior.preserved.scrollShift).toBeLessThan(2);
  expect(behavior.repeatIdentity).toBe(true);
  expect(behavior.edit).toBe(true);
  expect(behavior.cursor).toBe("post-9001");
  expect(behavior.history).toEqual({ first: "post-8951", count: 1000, latestVisible: true });
  expect(behavior.historyStable).toBe(true);
  expect(behavior.latestRequest).toBe("load_board");
  expect(behavior.latest).toEqual({ first: "post-9952", last: "post-10001", buttonGone: true });
  console.log(`Board ${theme}: ${JSON.stringify(metrics)}`);
  const artifacts = join(process.cwd(), "target", "issue-5403-headed");
  await mkdir(artifacts, { recursive: true });
  const evidence = join(artifacts, `board-retention-${theme}.json`);
  await writeFile(evidence, JSON.stringify({ metrics, behavior }, null, 2));
  await info.attach(`board-retention-${theme}.json`, { path: evidence, contentType: "application/json" });
  const screenshot = join(artifacts, `board-retention-${theme}.png`);
  await page.screenshot({ path: screenshot });
  await info.attach(`board-retention-${theme}.png`, { path: screenshot, contentType: "image/png" });
  expect(errors, "zero console/page errors").toEqual([]);
});
