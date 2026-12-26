import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

// The task's screen, drawn in the real page with its real styles. It has no
// entry of its own yet, so the test stands in for the host: it mounts the
// island, gives it a task and answers what it asks for.

const at = (minute: number) => `2026-12-25T01:${String(minute).padStart(2, "0")}:00Z`;

async function openTask(page: any, scenario: string) {
  await installEmbeddedRoutes(page);
  await page.goto(APP_URL);
  await page.evaluate(async ({ scenario, at }: any) => {
    const load = (path: string) => import(new URL(path, location.href).href);
    const [{ mountIsland }, { createTaskConversation }] = await Promise.all([load("/react/islands.js"), load("/task-conversation.js")]);
    const words = (id: string, role: string, text: string, minute: number, extra = {}) => ({ id, role, text, timestamp: at[minute], ...extra });
    const agent = (id: string, extra = {}) => ({ id, name: "Mika", role: "", tool: "Claude Code", avatar: { kind: "initial", glyph: "M" }, windowId: id,
      running: true, state: "running", stateLabel: "Running", facts: [["Model", "Level 3"], ["Branch", "work/issue-8231"], ["Context left", "64%"]], ...extra });
    const work = (id: string, after: string | null, steps: number, extra = {}) => ({ id, after, steps, failed: 0, open: false,
      latest: { kind: "shell", tool: "Bash", title: "pnpm test output-tabs" }, started_at: at[2], ended_at: at[10], ...extra });
    const messages: any = {
      a: [words("a1", "user", "Work on Issue #8231.", 1, { author: "gwt" }), words("a2", "assistant", "I split the output panel into tabs. The scroll position of each tab is kept while you read another one.", 10),
        words("a3", "user", "Can the tabs also show how many lines are new?", 12), words("a4", "assistant", "Yes. A tab shows the count until you open it.", 19),
        words("a5", "assistant", "I am running the tests once more.", 20)],
      b: [words("b1", "assistant", "One finding: the count is not read out by a screen reader.", 15)],
    };
    const rows: any = { a: [work("k1", "a1", 12), work("k2", "a3", 7, { failed: 1, started_at: at[12], ended_at: at[19], latest: { kind: "edit", tool: "Edit", title: "web/output/tabs.ts" } }),
      work("k3", "a5", 3, { open: true, started_at: at[20], ended_at: undefined, latest: { kind: "shell", tool: "Bash", title: "pnpm test" } })], b: [work("j1", null, 5, { started_at: at[13], ended_at: at[15], latest: { kind: "read", tool: "Read", title: "web/output/tabs.ts" } })] };
    const steps = [{ id: "s1", kind: "read", tool: "Read", title: "web/output/panel.ts", state: "done", output: "export function panel() {}" },
      { id: "s2", kind: "edit", tool: "Edit", title: "web/output/tabs.ts", state: "done", input: "+88 lines" },
      { id: "s3", kind: "shell", tool: "Bash", title: "pnpm test output-tabs", state: "failed", output: "1 failed\n5 passed" },
      { id: "s4", kind: "shell", tool: "Bash", title: "pnpm test output-tabs", state: "done", output: "6 passed" }];
    const asked: any[] = [];
    (window as any).__taskAsked = asked;
    const model = createTaskConversation({ onRetry: () => "sent", send(message: any) {
      asked.push(message);
      const reply = message.kind === "load_session_history" ? { kind: "session_history", history: {
        record: { running: true, continuation: { available: false, keeps_conversation: true, unavailable: "running" } },
        conversation: { conversation_id: message.session_id, availability: "ready", messages: messages[message.session_id], older_messages: [], has_older: false, work: rows[message.session_id] } } }
        : message.kind === "load_session_work" ? { kind: "session_work", work: { id: message.work_id, steps, has_older: false } }
        : { kind: "pane_send_result", ok: true };
      setTimeout(() => model.receive({ ...reply, session_id: message.session_id, request_id: message.request_id }));
      return "sent";
    } });
    const host = document.createElement("div");
    host.id = "task-under-test";
    host.style.cssText = "position:fixed;inset:0;z-index:2147483000";
    document.body.append(host);
    mountIsland("task-conversation", host, { store: model.store, actions: model.actions, onBack: () => {},
      openTerminal: ({ root }: any) => { root.textContent = "$ pnpm test output-tabs"; } });
    const task = { key: "p:8231", number: 8231, title: "Split the output panel into tabs", failure: null, question: null, notes: [] };
    if (scenario === "failed") model.show({ ...task, sessions: [], failure: { stopped: false, reason: "The worktree could not be made, because the disk is full.",
      detail: "gwt stopped after 3 tries.", automatic: false, others: "Other tasks go on.", canRetry: true } });
    else if (scenario === "pair") model.show({ ...task, sessions: [agent("a", { role: "Work" }), agent("b", { name: "Ren", role: "Review", tool: "Codex", avatar: { kind: "initial", glyph: "R" }, state: "waiting", stateLabel: "Waiting" })],
      notes: [{ id: "n1", kind: "handover", title: "Ready for review", text: "The tabs work. Please look at the keyboard.", at: at[11], author: "Mika", replies: [] }],
      question: { id: "q1", question: "Should a tab that is closed forget its lines?", lead: "", deferred: false, busy: false, balance: [], facts: [], options: [
        { value: "Keep them", label: "Keep them", effect: "The tab comes back as it was.", recommended: true },
        { value: "Forget them", label: "Forget them", effect: "", recommended: false }] } });
    else if (scenario === "unheard") {
      messages.a = [words("a1", "user", "Work on Issue #8231.", 1, { author: "gwt" }), words("a2", "user", "Can the tabs also show how many lines are new?", 2)];
      rows.a = [];
      model.show({ ...task, sessions: [agent("a", { name: "Grok Build", tool: "Grok Build", unheard: { cause: "unknown",
        reason: "It may wait for you in its terminal, for example to sign in or to trust the folder. If nothing is asked there, stop it and start it again." } })] });
    }
    else model.show({ ...task, sessions: [agent("a")] });
  }, { scenario, at: Array.from({ length: 60 }, (_, minute) => at(minute)) });
  return page.locator("#task-under-test .task-talk");
}

const widths = { desktop: { width: 1280, height: 860 }, phone: { width: 390, height: 844 } };
for (const [name, viewport] of Object.entries(widths)) {
  test.describe(`a task's screen on a ${name}`, () => {
    test.use({ viewport, deviceScaleFactor: 1 });

    test("opens on the conversation, with the work folded into one line", async ({ page }) => {
      const screen = await openTask(page, "one");
      await expect(screen.getByRole("button", { name: "Conversation" })).toHaveAttribute("aria-pressed", "true");
      await expect(screen.locator("[data-item]")).toHaveCount(8);
      await expect(screen.locator("[data-work=k1] > button")).toContainText("Work · 12 steps");
      await expect(screen.locator("[data-work=k3] > button")).toContainText("Working · 3 steps");
      const list = screen.locator(".task-talk__list");
      // The newest line is in view, and nothing is wider than the screen.
      await expect(screen.locator("[data-work=k3]")).toBeInViewport();
      expect(await list.evaluate((node: HTMLElement) => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(0);
      const mine = await screen.locator(".task-talk__message--me .task-talk__words").boundingBox();
      const theirs = await screen.locator("[data-message=a4] .task-talk__words").boundingBox();
      expect(mine!.x + mine!.width).toBeGreaterThan(theirs!.x + theirs!.width);

      await screen.locator("[data-work=k2] > button").click();
      await expect(screen.locator("[data-work=k2] [data-step-state]")).toHaveCount(4);
      await screen.locator("[data-work=k2] [data-step-state=failed] button").click();
      await expect(screen.locator("[data-work=k2] pre")).toContainText("1 failed");
      expect(await list.evaluate((node: HTMLElement) => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(0);
    });

    test("says that an agent has not reported its start, and that it is answering", async ({ page }, info) => {
      const screen = await openTask(page, "unheard");
      await expect(screen.locator("[data-typing]")).toBeVisible();
      const unheard = screen.locator("[data-unheard]");
      await expect(unheard).toBeInViewport();
      await expect(unheard).toContainText("Grok Build has not reported yet");
      const list = screen.locator(".task-talk__list");
      expect(await list.evaluate((node: HTMLElement) => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(0);
      const path = info.outputPath(`task-unheard-${name}.png`);
      await page.screenshot({ path });
      await info.attach(`task-unheard-${name}`, { path, contentType: "image/png" });
      await unheard.getByRole("button", { name: "Stop…" }).click();
      await expect(screen.locator(".task-talk__stop")).toBeVisible();
      await unheard.getByRole("button", { name: "See its terminal" }).click();
      await expect(screen.locator(".terminal-root")).toBeVisible();
    });

    test("takes text at the keyboard, and leaves the terminal one tab away", async ({ page }) => {
      const screen = await openTask(page, "one");
      const box = screen.getByRole("textbox", { name: "Message to Mika" });
      await box.fill("Show at most 99.");
      await box.press("Enter");
      await expect(box).toHaveValue("");
      await expect(screen.locator("[data-sent]")).toContainText("Show at most 99.");
      expect(await page.evaluate(() => (window as any).__taskAsked.find((message: any) => message.kind === "pane_send_input")))
        .toMatchObject({ session_id: "a", text: "Show at most 99.\r" });
      await screen.getByRole("button", { name: "Terminal", exact: true }).click();
      await expect(screen.locator(".terminal-root")).toContainText("pnpm test");
      const area = await screen.locator(".terminal-root").boundingBox();
      expect(area!.height).toBeGreaterThan(viewport.height / 2);
    });

    test("puts two agents, their hand-over and a question into one conversation", async ({ page }) => {
      const screen = await openTask(page, "pair");
      await expect(screen.locator("[data-item]").first()).toBeVisible();
      await expect(screen.locator("[data-note=n1]")).toContainText("Handed over");
      await expect(screen.locator("[data-question]")).toBeInViewport();
      await expect(screen.locator('[data-question] [data-home-option="0"]')).toContainText("The tab comes back as it was.");
      await screen.locator("[data-session=b]").click();
      await expect(screen.getByRole("textbox", { name: "Message to Ren" })).toBeVisible();
    });

    test("shows a task that could not start with its reason and a retry", async ({ page }) => {
      const screen = await openTask(page, "failed");
      await expect(screen.getByRole("alert")).toContainText("the disk is full");
      await screen.getByRole("button", { name: "Try again" }).click();
      await expect(screen.getByRole("button", { name: "Starting…" })).toBeDisabled();
    });
  });
}
