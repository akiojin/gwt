import { expect, test, type Page, type TestInfo } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";

// task-conversation-screen: a task of the navigation opens its own screen on
// the project's page. The gwt side is a WebSocket that answers what it is asked.

type Sent = { kind: string; [name: string]: any };
const sent = (page: Page): Promise<Sent[]> => page.evaluate(() => (window as any).__taskScreenSent);

// A photo of the whole page for the visual check.
async function photo(page: Page, info: TestInfo, name: string) {
  const path = info.outputPath(`${name}-${page.viewportSize()!.width}.png`);
  await page.screenshot({ path });
  await info.attach(name, { path, contentType: "image/png" });
}

async function openProject(page: Page, path = "") {
  await page.addInitScript(({ key }) => {
    const all: any[] = [];
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
      writeText: async (text: string) => { (window as any).__taskScreenCopied = text; }, readText: async () => "pnpm test output-tabs" } });
    (window as any).__taskScreenSent = all;
    const agent = { id: "mika-window", title: "Mika", preset: "agent", geometry: { x: 80, y: 80, width: 560, height: 340 }, geometry_revision: 0, z_index: 1,
      status: "running", minimized: false, maximized: false, pre_maximize_geometry: null, persist: true, purpose_title: null, dynamic_title: null, dynamic_title_detail: null,
      agent_id: "claude", agent_name: "Mika", session_id: "session-mika", agent_color: null, tab_group_id: null, tab_group_active: false,
      placement: { kind: "canvas" }, linked_issue_number: 8231 };
    const at = (minute: number) => `2026-12-25T01:${String(minute).padStart(2, "0")}:00Z`;
    const conversation = { conversation_id: "c1", availability: "ready", older_messages: [], has_older: false,
      messages: [{ id: "m1", role: "user", text: "Split the output panel into tabs.", timestamp: at(1) },
        { id: "m2", role: "assistant", text: "Each tab keeps its scroll position.", timestamp: at(9) }],
      work: [{ id: "k1", after: "m1", steps: 12, failed: 0, open: false, latest: { kind: "shell", tool: "Bash", title: "pnpm test" }, started_at: at(1), ended_at: at(9) }] };
    class Socket extends EventTarget {
      static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
      readyState = 0;
      constructor(readonly url: string) {
        super();
        let notResumed: object[] = [], launches: object[] = [];
        const workspace = () => this.emit({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-1", recent_projects: [], tabs: [{
          id: "tab-1", title: "Output tabs", project_key: key, project_root: "/fixture", kind: "git",
          workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [{ ...agent }, ...((window as any).__taskScreenEnded ?? []).map((ended: object) => ({ ...agent, ...ended }))], not_resumed: notResumed, launches } }] } });
        (window as any).__taskScreenStop = (stop: object) => this.emit({ kind: "issue_monitor_status", status: { enabled: true, state: "active", queue_len: 0, active_count: 1, max_active_agents: 2,
          task_stops: [{ issue_number: 8231, ...stop }] } });
        // The change of the task is in, and its agent has ended.
        (window as any).__taskScreenMerged = () => {
          agent.status = "stopped";
          workspace();
          this.emit({ kind: "issue_monitor_inbox", items: [{ state: "merged", issue: { number: 8231, title: "Split the output panel into tabs", state: "open", labels: [], url: "https://github.com/example/repo/issues/8231" } }] });
        };
        (window as any).__taskScreenProgress = () => this.emit({ kind: "active_work_projection", projection: { id: "p", active_works: [{ id: "w1", title: "work/8231", status_category: "active", status_text: "",
          progress_summary: "Tabs open and close, and each keeps its scroll position.", next_action: "Add the keyboard, then run the whole browser test of the output panel on a phone and on a desktop.",
          agents: [{ session_id: "session-mika" }], works: [{ id: "c1", agents: [{ session_id: "session-mika" }] }] }] } });
        (window as any).__taskScreenEmit = (event: object) => this.emit(event);
        (window as any).__taskScreenAgent = (change: object, left: object[] = [], starting: object[] = []) => { Object.assign(agent, change); notResumed = left; launches = starting; workspace(); };
        setTimeout(() => {
          this.readyState = 1;
          this.dispatchEvent(new Event("open"));
          workspace();
          this.emit({ kind: "terminal_snapshot", id: agent.id, data_base64: btoa("$ pnpm test output-tabs\r\n6 passed\r\n") });
          this.emit({ kind: "side_list", full: true, projects: [{ project_key: key, title: "Output tabs", project_root: "/fixture", running: 1 }],
            tasks: [{ id: "t1", project_key: key, title: "Split the output panel into tabs", state: "running", issue_number: 8231, window_id: agent.id, started_at_ms: 1 }] });
        });
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        all.push(message);
        const reply = message.kind === "load_session_history" ? { kind: "session_history", history: {
          record: agent.status === "running" && message.session_id === agent.session_id ? { running: true, continuation: { available: false, keeps_conversation: true, unavailable: "running" } }
            : { running: false, continuation: { available: true, keeps_conversation: true } },
          conversation: (window as any).__taskScreenUnreadable ? { conversation_id: null, availability: "unsupported", messages: [], older_messages: [], has_older: false, work: [] }
            : message.session_id === "session-mika" ? conversation : { conversation_id: message.session_id, availability: "ready", older_messages: [], has_older: false, work: [],
            messages: [{ id: "e1", role: "user", text: "Find out why the panel jumps.", timestamp: "2026-12-24T01:00:00Z" },
              { id: "e2", role: "assistant", text: (window as any).__taskScreenSaid?.[message.session_id] ?? "Every run clears the panel, so its height changes.", timestamp: "2026-12-24T01:20:00Z" }] } } }
          : message.kind === "load_session_work" ? { kind: "session_work", work: { id: message.work_id, has_older: false,
            steps: [{ id: "s1", kind: "shell", tool: "Bash", title: "pnpm test", state: "done", output: "6 passed" }] } }
          : message.kind === "pane_send_input" ? { kind: "pane_send_result", ok: true }
          : message.kind === "defer_decision" ? { kind: "decision_result", id: message.id, decision_id: message.decision_id, action: "defer", ok: true }
          : message.kind === "agent_roster" ? { kind: "agent_roster", roster: { project_key: key, revision: 1, revision_decimal: "1", members: (window as any).__taskScreenMembers ?? [],
            past_complete: true, past_contributors: [], error: null, by_session: { "session-mika": { model: "sonnet-5", provider: "Claude" } } } }
          : message.kind === "add_follow_up_task" ? { kind: "follow_up_task_result", issue_number: message.issue_number, created: 8240, title: "Remember which tab was open" }
          : message.kind === "stop_task" ? { kind: "stop_task_result", issue_number: message.issue_number }
          : message.kind === "answer_decision" ? { kind: "decision_result", id: message.id, decision_id: message.decision_id, action: "answer", ok: true }
          : message.kind === "stage_session_files" ? { kind: "session_files", prompt: `Files: [${message.files.map((file: any) => `".gwt/drop-files/0123456789abcdef0123456789abcdef-${file.filename}"`).join(", ")}]` }
          : message.kind === "reply_to_task_note" ? { kind: "task_note_reply", issue_number: message.issue_number }
          : message.kind === "report_merged_check" ? { kind: "pane_send_result", ok: true }
          : message.kind === "load_merged_checks" ? { kind: "merged_checks", issue_number: message.issue_number, tasks: [{ issue_number: message.issue_number, title: "Split the output panel into tabs", pr_number: 412,
            checks: (window as any).__taskScreenChecks ?? [] }] }
          : message.kind === "load_task_notes" ? { kind: "task_notes", issue_number: message.issue_number, ...(window as any).__taskScreenNotes ?? { entries: [] } } : null;
        if (message.kind === "stop_task") (window as any).__taskScreenStop(message.how === "after_save" ? { state: "saving" }
          : { state: "stopped", by: "person", at: new Date().toISOString(), reason: "The other task comes first", saved_commit: "0123456789abcdef" });
        if (message.kind === "defer_decision") (window as any).__taskScreenNotes.question.deferred_seq = 1;
        if (message.kind === "answer_decision") {
          delete (window as any).__taskScreenNotes.question;
          (window as any).__gwtAsked(8231, false);
        }
        if (message.kind === "load_task_notes") (window as any).__gwtAsked(message.issue_number, reply?.question);
        if (reply) this.emit({ ...reply, session_id: message.session_id, request_id: message.request_id });
      }
      close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
      emit(event: unknown) { setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) }))); }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: Socket });
  }, { key: APP_PROJECT_KEY });
  await installEmbeddedRoutes(page);
  await page.goto(`${APP_URL}${path}`);
  return page.locator(".split-pane .task-talk");
}

for (const [name, viewport] of Object.entries({ desktop: { width: 1280, height: 860 }, phone: { width: 390, height: 844 } })) {
  test.describe(`a task of the navigation on a ${name}`, () => {
    test.use({ viewport, deviceScaleFactor: 1 });

    test("shows what was put on record, and takes the answer it waits for", async ({ page }, info) => {
      await page.addInitScript(() => {
        const post = (id: string, kind: string, minute: number, title: string, body: string, extra = {}) => ({ id, kind, title, body, author: "Claude Code", author_kind: "agent",
          origin_agent_name: "Mika", related_owners: ["#8231"], created_at: `2026-12-25T01:0${minute}:00Z`, updated_at: `2026-12-25T01:0${minute}:00Z`, ...extra });
        (window as any).__taskScreenNotes = {
          entries: [post("n1", "decision", 3, "One tab for each command", "A second run of the same command reuses its tab."),
            post("n2", "handoff", 5, "The styles are ready", "The tab bar follows the side list. What is left: the keyboard.")],
          question: { id: "d1", issue: 8231, question: "Should a finished command keep its tab?", detail_text: "A long session leaves many finished commands behind.",
            option_effects: ["Nothing is lost, and the row of tabs grows.", "The row stays short. The output is still in the log."], impact: "Only the output panel", options: ["Keep it until it is closed", "Close it after ten minutes"], recommendation: "Keep it until it is closed" },
        };
      });
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      // gui-full-refresh AC-021: the navigation marks the open task, and only it.
      await expect(page.locator('[data-side-task][aria-current="page"]')).toHaveCount(1);
      await expect(page.locator('[data-side-task="t1"]')).toHaveAttribute("aria-current", "page");
      const notes = screen.locator("[data-note]");
      await expect(notes).toHaveCount(2);
      await expect(notes.first()).toContainText("One tab for each command");
      const question = screen.locator("[data-question=d1]");
      await expect(question).toContainText("Should a finished command keep its tab?");
      await expect(question).toBeInViewport();
      // The question and what can be answered are seen without a scroll (FR-090).
      await expect(question.getByRole("heading")).toBeInViewport({ ratio: 1 });
      await expect(question.getByRole("button", { name: "Close it after ten minutes" })).toBeInViewport({ ratio: 1 });
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-screen-notes");
      await notes.first().getByRole("button").first().click();
      await expect(notes.first()).toContainText("reuses its tab");
      await expect(question).toContainText("Nothing is lost, and the row of tabs grows.");
      await question.getByRole("button", { name: "Details", exact: true }).click();
      await expect(question).toContainText("Only the output panel");
      await question.getByRole("button", { name: "Decide later", exact: true }).click();
      await expect(question.locator(".need-pill")).toHaveText("Decide later");
      await question.getByRole("button", { name: "Keep it until it is closed" }).click();
      await expect(question).toHaveCount(0);
      await expect(screen.locator("[data-answered=d1]")).toContainText("Your answer: Keep it until it is closed");
      await expect(screen.getByRole("button", { name: "Take back the answer" })).toBeInViewport();
      await photo(page, info, "task-answered");
      expect((await sent(page)).filter(message => message.kind === "answer_decision")).toMatchObject([
        { id: APP_PROJECT_KEY, decision_id: "d1", answer: "1. Keep it until it is closed" }]);
    });

    test("says how far it is, and what its agents cannot settle", async ({ page }, info) => {
      await page.addInitScript(() => {
        const post = (id: string, author: string, minute: number, body: string, extra = {}) => ({ id, kind: "impact", title: "", body, author, author_kind: "agent",
          related_owners: ["#8231"], created_at: `2026-12-25T01:1${minute}:00Z`, updated_at: `2026-12-25T01:1${minute}:00Z`, ...extra });
        (window as any).__taskScreenNotes = { entries: [
          post("d1", "Codex", 0, "The tabs cannot keep the old output and stay fast.", { title: "Keep the old output, or stay fast", discussion: { type: "open_disagreement", finding_ids: ["a", "b"] } }),
          post("d2", "Claude Code", 1, "They can: the output is cut at 5,000 lines.", { parent_id: "d1" }),
          post("c1", "Codex", 2, "The scroll position is lost only when the tab is closed.", { title: "Why the scroll position is lost" }),
          post("c2", "Codex", 3, "Two tabs with one name share their output.", { title: "Two tabs can share their output" }),
          post("c3", "Claude Code", 4, "Read tabs.js and tried it: the same.", { parent_id: "c1" })], disagreements: [{ entry_id: "d1", stalled: true }],
          conclusions: [{ entry_id: "c1", state: "agreed", agreed: ["Claude Code"], differed: [], open_points: ["Windows was not tried"] }, { entry_id: "c2", state: "alone", agreed: [], differed: [], open_points: [] }] };
      });
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await page.evaluate(() => (window as any).__taskScreenProgress());
      await expect(screen.locator("[data-progress=Now] dd")).toHaveText("Tabs open and close, and each keeps its scroll position.");
      await expect(screen.locator("[data-progress=Next] dd")).toContainText("Add the keyboard");
      await expect(screen.locator(".task-talk__stalled")).toContainText("Keep the old output, or stay fast");
      await expect(screen.locator("[data-note=d1]")).toContainText("Stuck");
      // multi-agent-discussion-mode FR-061 (AC-033).
      await expect(screen.locator("[data-note=c2]")).toContainText("Said by one agent");
      const agreed = screen.locator("[data-note=c1]");
      await expect(agreed).toContainText("Agreed");
      await agreed.locator("button, summary").first().click();
      await expect(agreed.locator("[data-checks]")).toContainText("Checked by Claude Code");
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-progress");
      // task-conversation-screen FR-063.
      await page.evaluate(() => {
        (window as any).__taskScreenNotes.paused = [{ session_id: "session-mika", asked_by: "Codex", about: "Does closing a tab stop its command?" }];
        (window as any).__taskScreenEmit({ kind: "task_notes_changed" });
      });
      const paused = screen.locator("[data-paused]");
      await expect(paused).toContainText("Paused to answer Codex: “Does closing a tab stop its command?”");
      await expect(paused).toBeInViewport();
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-paused");
    });

    test("names the tasks its agent does too, and a model that stands in for the one asked for", async ({ page }, info) => {
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await expect(screen.getByRole("textbox", { name: "Message to Claude Code" })).toBeVisible();
      await page.evaluate(() => {
        const emit = (window as any).__taskScreenEmit, project = location.pathname.split("/")[2];
        const row = (number: number, title: string, dependency: object) => ({ state: "launched", dependency: { blocked_by: [], cycle: false, bundle_with: [], ...dependency },
          issue: { number, title, state: "open", labels: [], url: `https://github.com/example/repo/issues/${number}` } });
        emit({ kind: "issue_monitor_inbox", items: [row(8231, "Split the output panel into tabs", { bundle_with: [8232, 8233] }),
          row(8232, "Name each tab", { bundled_with: 8231 }), row(8233, "Close a tab with the keyboard", { bundled_with: 8231 })] });
        emit({ kind: "local_agent_activity", activity: { project_key: project, host_id: "h", observed_at: new Date().toISOString(),
          agents: [{ window_id: "mika-window", session_id: "session-mika", issue_number: 8231, runtime_incarnation: 1 }] } });
        emit({ kind: "provider_usage", sessions: [{ session_id: "session-mika", project_path: "/fixture", provider: "claude", state: { kind: "ok" }, model: "Sonnet 5", substituted_for: "Opus 5.6" }] });
      });
      await expect(screen.locator("[data-together]")).toContainText("One agent does this task together with #8232, #8233.");
      const standIn = screen.getByRole("status", { name: "Claude Code runs another model" });
      await expect(standIn).toContainText("gwt asked for Opus 5.6, and it runs Sonnet 5.");
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-shared-agent");
      await standIn.getByRole("button", { name: "Start again with Opus 5.6…" }).click();
      await expect(screen.getByRole("form", { name: "Stop task #8231?" }).getByRole("radio", { name: /^Put it at the front of the queue/ })).toBeChecked();
    });

    // github-identity-separation FR-053.
    test("says that gwt cannot write to GitHub, with a way to ask again", async ({ page }, info) => {
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await page.evaluate(() => {
        const emit = (window as any).__taskScreenEmit, key = location.pathname.split("/")[2];
        emit({ kind: "hub_state", hub: { app_version: "playwright", orphan_daemons: [], recent_projects: [], projects: [{ id: "tab-1", title: "Output tabs", project_key: key, project_root: "/fixture", kind: "git" }],
          github_app_stop: { reason: "GitHub refused the key of the App on this computer.", retry_at: 1_893_562_200, projects: [key] } } });
      });
      const stop = screen.locator("[data-github-stop]");
      await expect(stop).toContainText("gwt cannot write to GitHub");
      await expect(stop).toContainText("GitHub refused the key of the App on this computer.");
      await expect(stop.getByRole("button", { name: "Try again now" })).toBeVisible();
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-github-stop");
    });

    test("is stopped after its work is saved, or now, and says who stopped it", async ({ page }, info) => {
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await screen.locator('[data-action="stop"]').click();
      const ask = screen.getByRole("form", { name: "Stop task #8231?" });
      await expect(ask.getByRole("radio", { name: /^Stop after it saves its work/ })).toBeChecked();
      await expect(ask.getByRole("radio", { name: /^Keep it stopped/ })).toBeChecked();
      await ask.getByRole("textbox", { name: "Reason" }).fill("The other task comes first");
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-stop");
      await ask.getByRole("button", { name: "Stop task" }).click();
      const state = screen.locator("[data-stop]");
      await expect(state).toContainText("It saves its work first, then it stops.");
      await photo(page, info, "task-stop-saving");
      await state.getByRole("button", { name: "Stop now" }).click();
      await expect(state).toContainText("You stopped this task");
      await expect(state.getByRole("button", { name: "Put it back in the queue" })).toBeEnabled();
      await photo(page, info, "task-stopped");
      expect((await sent(page)).filter(message => message.kind === "stop_task")).toMatchObject([
        { issue_number: 8231, how: "after_save", next: "hold", reason: "The other task comes first" }, { issue_number: 8231, how: "now" }]);
    });

    test("says why it waits or was given up, and goes back into the queue", async ({ page }, info) => {
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await expect(screen.getByRole("textbox", { name: "Message to Claude Code" })).toBeVisible();
      const row = (item: object) => page.evaluate(change => {
        (window as any).__taskScreenAgent({ status: "stopped" });
        (window as any).__taskScreenEmit({ kind: "issue_monitor_inbox", items: [{ issue: { number: 8231, title: "Split the output panel into tabs", state: "open", labels: [], url: "https://github.com/example/repo/issues/8231" }, ...change }] });
      }, item);
      await row({ state: "queued", start_waits: [{ code: "dependency", message: "Waiting for #8228.", blocked_by: [8228] }, { code: "slots_full", message: "All 2 places are in use." }] });
      const waits = screen.getByRole("status", { name: "Why it has not started" });
      await expect(waits).toContainText("Waiting for #8228.");
      await expect(waits).toContainText("All 2 places are in use.");
      await photo(page, info, "task-waits");
      await row({ state: "blocked_by_dependency", exclusion_reason: "Waiting for #8228.", stuck: { kind: "dependency", reason: "Waits until #8228 is done." } });
      const stuck = screen.getByRole("status", { name: "Why it is stuck" });
      await expect(stuck).toContainText("Waits for another task");
      await expect(stuck).toContainText("Waits until #8228 is done.");
      await expect(waits).toHaveCount(0);
      await photo(page, info, "task-stuck");
      await row({ state: "needs_human", error_message: "autonomous attempts exhausted (3/3): The tool ended with code 1." });
      const held = screen.getByRole("alert").filter({ hasText: "It cannot go on by itself" });
      await expect(held).toContainText("The tool ended with code 1.");
      await expect(waits.or(stuck)).toHaveCount(0);
      // What is left of it, and that no other task waits for it.
      await page.evaluate(() => (window as any).__taskScreenEmit({ kind: "active_work_projection", projection: { id: "p", active_works: [{ id: "w1", title: "work/8231", status_category: "idle", status_text: "",
        branch: "work/issue-8231", worktree_path: "/fixture/work/issue-8231", pr_number: 8240, agents: [{ session_id: "session-mika" }], works: [] }] } }));
      await expect(held).toContainText("The branch work/issue-8231, its folder, PR #8240 and the conversation.");
      await expect(held).toContainText("None waits for this one.");
      // Each try that failed, from the second one on (FR-080).
      await page.evaluate(() => (window as any).__taskScreenEmit({ kind: "issue_monitor_status", status: { enabled: true, state: "active", queue_len: 0, active_count: 0, max_active_agents: 2,
        autonomous_issues: [{ issue_number: 8231, attempts: 2, tries: [{ number: 1, failed_at: "2026-12-25T00:30:00Z", reason: "The checks failed: the tabs keep their scroll position." },
          { number: 2, failed_at: "2026-12-25T01:30:00Z", reason: "The tool ended with code 1." }] }] } }));
      const tries = held.getByRole("list", { name: "Each try that failed" }).getByRole("listitem");
      await expect(tries).toHaveCount(2);
      await expect(tries.first()).toContainText("The checks failed: the tabs keep their scroll position.");
      await photo(page, info, "task-given-up");
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await held.getByRole("button", { name: "Put it back in the queue" }).click();
      const back = held.getByRole("button", { name: "Putting it back…" });
      await expect(back).toBeDisabled();
      // It is still the button that was pressed, not a grey one.
      expect(await back.evaluate(node => { const style = getComputedStyle(node); return [style.getPropertyValue("--fill").trim(), style.transitionProperty]; }))
        .toEqual([await held.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--color-button-bg").trim()), "none"]);
      await photo(page, info, "task-putting-back");
      expect((await sent(page)).filter(message => message.kind === "issue_monitor_requeue")).toEqual([{ kind: "issue_monitor_requeue", issue_number: 8231 }]);
    });

    test("says why its check waits, and why it did not go on after gwt was opened again", async ({ page }, info) => {
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await expect(screen.getByRole("textbox", { name: "Message to Claude Code" })).toBeVisible();
      await page.evaluate(key => (window as any).__taskScreenEmit({ kind: "local_agent_activity", activity: { project_key: key, host_id: "host", observed_at: "2026-12-25T01:10:00Z",
        agents: [{ window_id: "mika-window", session_id: "session-mika", runtime_incarnation: 1, issue_number: 8231, is_pm: false,
          verification: { state: "waiting", waiting_since: "2026-12-25T01:10:00Z", wait_reason: "host_admission", limit_seconds: 300 } }] } }), APP_PROJECT_KEY);
      await screen.locator('[data-action="facts"]').click();
      const facts = screen.locator(".task-talk__facts");
      await expect(facts).toContainText("Waiting for its turn since");
      await expect(facts).toContainText("every check slot of this computer is taken. It waits up to 5 minutes.");
      // Every word of it can be read, and on a narrow screen the conversation
      // makes room for it.
      const why = facts.getByRole("region", { name: "Why it is not finished" });
      const inside = await why.evaluate(node => { const box = node.getBoundingClientRect(), side = node.closest(".task-talk__facts")!.getBoundingClientRect(); return box.top >= side.top && box.bottom <= side.bottom; });
      expect(inside).toBe(true);
      const narrow = page.viewportSize()!.width < 760, said = screen.locator("[data-message=m2]");
      if (narrow) await expect(said).toBeHidden(); else await expect(said).toBeVisible();
      const [asked] = (await sent(page)).filter(message => message.kind === "load_task_tokens");
      expect(asked.issue_number).toBe(8231);
      await page.evaluate(request_id => (window as any).__taskScreenEmit({ kind: "task_tokens", request_id, issue_number: 8231,
        tokens: { input: 240_000, cached: 3_100_000, output: 52_000, conversations: 4, unknown: 1, restarts: 2, read_again: 62_000, agents: {} } }), asked.request_id);
      const used = facts.getByRole("region", { name: "The whole task" });
      await used.scrollIntoViewIfNeeded();
      await expect(used).toContainText("240K in · 3.1M cached · 52K out");
      await expect(used).toContainText("1 of 4 conversations used more than gwt can read.");
      await photo(page, info, "task-tokens");
      await facts.evaluate(node => { node.scrollTop = 0; });
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-check-waits");
      if (narrow) {
        await screen.getByRole("button", { name: "Conversation", exact: true }).click();
        await expect(facts).toHaveCount(0);
        await expect(said).toBeVisible();
      }
      await page.evaluate(() => (window as any).__taskScreenAgent({ status: "stopped" }, [{ session_id: "session-mika", reason: "place_missing",
        message: "The folder this agent worked in no longer exists.", at: "2026-12-26T00:00:00Z" }]));
      await expect(screen.locator("[data-reason]")).toHaveText("It did not go on when gwt was opened again. The folder this agent worked in no longer exists.");
      await photo(page, info, "task-not-resumed");
      // Once it is started again, the screen follows the start instead.
      await page.evaluate(() => (window as any).__taskScreenAgent({ status: "running" }, [], [{ window_id: "mika-window", stage: "agent_start", started_at_ms: 1, stage_started_at_ms: 1 }]));
      await expect(screen.locator("[data-launch-stage]")).toContainText("Starting the agent");
      await expect(screen.locator("[data-reason]")).toHaveCount(0);
      await photo(page, info, "task-starting");
    });

    test("starts the next task from what is written once it is finished", async ({ page }, info) => {
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await expect(screen.getByRole("textbox", { name: "Message to Claude Code" })).toBeVisible();
      await page.evaluate(() => (window as any).__taskScreenMerged());
      const text = screen.getByRole("textbox", { name: "What comes next" });
      await text.fill("Remember which tab was open. It should come back after a restart.");
      await photo(page, info, "task-finished");
      await screen.getByRole("button", { name: "Add task" }).click();
      await expect(screen.getByRole("status").filter({ hasText: "Added" })).toContainText("#8240 Remember which tab was open");
      await expect(text).toHaveValue("");
      await photo(page, info, "task-follow-up");
      expect((await sent(page)).filter(message => message.kind === "add_follow_up_task")).toMatchObject([
        { issue_number: 8231, text: "Remember which tab was open. It should come back after a restart." }]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    });

    test("goes on into the conversation of the agent who worked on it before", async ({ page }, info) => {
      await page.addInitScript(() => {
        (window as any).__taskScreenMembers = [{ agent_member_id: "m-one", agent_id: "codex", name: "Codex", created_at: "2026-12-20T00:00:00Z", history: [
          { session_id: "session-before", issue_number: 8231, provider: "codex", role: "implementation", started_at: "2026-12-24T01:00:00Z" }] }];
      });
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      const latest = screen.locator("[data-message=m2]"), earlier = screen.getByRole("button", { name: "Show earlier messages", exact: true });
      await expect(latest).toBeVisible();
      await earlier.click();
      await expect(screen.locator("[data-message=e2]")).toContainText("Every run clears the panel");
      await expect(screen.locator("[data-message]").first()).toContainText("Find out why the panel jumps.");
      await expect(earlier).toHaveCount(0);
      expect((await sent(page)).filter(message => message.kind === "load_session_history").map(message => message.session_id)).toEqual(["session-mika", "session-before"]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-earlier-conversation");
    });

    test("sends files with a message, and says what is wrong with one", async ({ page }, info) => {
      await page.addInitScript(() => {
        (window as any).__gwtAttachmentUploader = async ({ file }: { file: File }) => {
          if (file.name.endsWith(".zip") && !(window as any).__taskScreenRoom) throw Object.assign(new Error("HTTP 413"), { status: 413 });
          return { upload_id: "6f1c0c7e-0000-4000-8000-000000000000", filename: file.name, size: file.size };
        };
      });
      const screen = await openProject(page, "?issue=8231");
      const send = screen.getByRole("button", { name: "Send", exact: true }), files = screen.getByRole("list", { name: "Files to send" }).getByRole("listitem");
      const chooser = page.waitForEvent("filechooser");
      await screen.getByRole("button", { name: "Attach files" }).click();
      const picture = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==", "base64");
      await (await chooser).setFiles([{ name: "panel-with-forty-commands.png", mimeType: "image/png", buffer: picture }, { name: "every-log-since-monday.zip", mimeType: "application/zip", buffer: Buffer.from("zip") }]);
      await expect(files).toHaveCount(2);
      await expect(files.nth(1)).toContainText("This file is too large.");
      await screen.getByRole("textbox", { name: "Message to Claude Code" }).fill("The tabs run over the edge here.");
      await expect(send).toBeDisabled();
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await photo(page, info, "task-files");
      await screen.getByRole("button", { name: "Remove every-log-since-monday.zip" }).click();
      await send.click();
      await expect(screen.locator("[data-sent]")).toContainText("panel-with-forty-commands.png");
      await expect(files).toHaveCount(0);
      expect((await sent(page)).find(message => message.kind === "pane_send_input")).toMatchObject({
        text: 'The tabs run over the edge here.\n\nFiles: [".gwt/drop-files/0123456789abcdef0123456789abcdef-panel-with-forty-commands.png"]\r' });
      await photo(page, info, "task-files-sent");
    });

    test("takes a reply to what agents wrote, and the checks after the merge", async ({ page }, info) => {
      await page.addInitScript(() => {
        const at = "2026-12-25T01:05:00Z";
        (window as any).__taskScreenNotes = { entries: [
          { id: "n1", kind: "question", title: "Which edge do the tabs follow?", body: "The side list ends at 8 px, the panel at 12 px.", author: "Codex", author_kind: "agent", origin_agent_name: "Codex", related_owners: ["#8231"], created_at: at, updated_at: at },
          { id: "n2", kind: "status", body: "The side list, so both line up.", author: "Claude Code", author_kind: "agent", origin_agent_name: "Claude Code", parent_id: "n1", related_owners: [], created_at: at, updated_at: at }] };
        (window as any).__taskScreenChecks = [
          { id: "AC-2", text: "The tabs are easy to tell apart with forty commands open", by: "user", done: false },
          { id: "AC-3", text: "The panel opens on Windows", by: "other_computer", verifier: "the office PC", done: false, evidence: "The tabs were cut off on the right." },
          { id: "AC-4", text: "Switching tabs takes less than 100 ms", by: "measurement", done: true }];
      });
      const screen = await openProject(page, "?issue=8231");
      const note = screen.locator("[data-note=n1]");
      await note.getByRole("button").first().click();
      await note.getByRole("textbox", { name: "Your reply" }).fill("The side list. Use 8 px everywhere.");
      await page.evaluate(() => (window as any).__taskScreenEmit({ kind: "issue_monitor_inbox", items: [{
        issue: { number: 8231, title: "Split the output panel into tabs", labels: [], state: "open" }, state: "awaiting_verification",
        claim_id: null, blocked_by_owner: null, claim_expires_at: null, launched_window_id: null }] }));
      const checks = screen.getByRole("region", { name: "Checks after the merge" });
      await expect(checks.getByRole("listitem")).toHaveCount(3);
      await expect(checks.locator("[data-check=AC-3]")).toContainText("Checked on another computer · the office PC");
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await note.scrollIntoViewIfNeeded();
      await photo(page, info, "task-reply");
      await note.getByRole("button", { name: "Reply", exact: true }).click();
      await expect(note.getByRole("textbox", { name: "Your reply" })).toHaveValue("");
      expect((await sent(page)).find(message => message.kind === "reply_to_task_note")).toMatchObject({ issue_number: 8231, note_id: "n1", text: "The side list. Use 8 px everywhere." });

      await checks.getByRole("button", { name: "It does not" }).click();
      await checks.getByRole("textbox", { name: "What does not work?" }).fill("The last tab is hidden behind the close button.");
      await checks.scrollIntoViewIfNeeded();
      await photo(page, info, "task-checks");
      await checks.getByRole("button", { name: "Tell the PM" }).click();
      await expect(checks.locator("[data-check=AC-2]")).toContainText("You said it does not work.");
      expect((await sent(page)).find(message => message.kind === "report_merged_check")).toMatchObject({ issue_number: 8231, criterion_id: "AC-2", works: false, note: "The last tab is hidden behind the close button." });
      await photo(page, info, "task-checks-answered");
    });

    test("opens on its conversation, and its terminal is the agent's own", async ({ page }, info) => {
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await expect(screen.getByRole("heading", { level: 1 })).toHaveText("#8231Split the output panel into tabs");
      await expect(screen.locator("[data-message=m2]")).toContainText("Each tab keeps its scroll position.");
      const row = screen.locator("[data-work=k1] > button");
      await expect(row).toContainText("Work · 12 steps");
      expect((await sent(page)).filter(message => message.kind === "load_session_work")).toEqual([]);
      await row.click();
      await expect(screen.locator("[data-work=k1] [data-step-state=done]")).toContainText("pnpm test");
      await photo(page, info, "task-conversation");

      await screen.getByRole("button", { name: "Terminal", exact: true }).click();
      await expect(screen.locator(".terminal-root .xterm")).toBeVisible();
      expect(await page.locator(".xterm").count(), "the terminal is moved, not copied").toBe(1);
      await expect(screen.locator(".xterm-rows")).toContainText("6 passed");
      // News of the agent redraws its window, which leaves the terminal here.
      await page.evaluate(() => (window as any).__taskScreenAgent({ dynamic_title: "Running the tests" }));
      await expect(page.locator('[data-id="mika-window"]')).toContainText("Running the tests");
      await expect(screen.locator(".terminal-root .xterm")).toHaveCount(1);
      await expect(screen.getByRole("group", { name: "Keys" })).toBeHidden();
      await screen.locator('[data-action="copy-output"]').click();
      await expect.poll(() => page.evaluate(() => (window as any).__taskScreenCopied)).toContain("6 passed");
      await photo(page, info, "task-terminal");
      await screen.getByRole("button", { name: "Conversation", exact: true }).click();
      await expect(screen.locator(".xterm")).toHaveCount(0);
      await expect(page.locator('[data-id="mika-window"] .xterm')).toHaveCount(1);
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    });

    test("takes a message, and keeps its place when another screen was open", async ({ page }) => {
      const screen = await openProject(page, "?issue=8231");
      const box = screen.getByRole("textbox", { name: "Message to Claude Code" });
      await box.fill("Show at most 99.");
      await box.press("Enter");
      await expect(box).toHaveValue("");
      expect((await sent(page)).find(message => message.kind === "pane_send_input")).toMatchObject({ session_id: "session-mika", text: "Show at most 99.\r" });
      await screen.getByRole("button", { name: "Tasks" }).click();
      await expect(screen).toHaveCount(0);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await expect(screen.locator("[data-message=m2]")).toBeVisible();
    });
  });
}

// What the task itself is doing, and what can be done about it.
for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
  test.describe(`where a task stands at ${viewport.width}`, () => {
    test.use({ viewport, deviceScaleFactor: 1 });
    const issue = (number: number, title: string) => ({ number, title, state: "open", labels: [], url: `https://github.com/example/repo/issues/${number}` });
    const emit = (page: Page, event: object) => page.evaluate(event => (window as any).__taskScreenEmit(event), event);
    const mark = (page: Page) => page.locator(".task-talk__head .task-talk__status");
    const fits = async (page: Page) => expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);

    test("the conversation and its composer share one centred column", async ({ page }, info) => {
      const screen = await openProject(page, "?issue=8231");
      await expect(screen.locator("[data-message=m2]")).toBeVisible();
      const edges = () => screen.evaluate(root => {
        const all = root.getBoundingClientRect(), list = root.querySelector(".task-talk__list")!, style = getComputedStyle(list), box = list.getBoundingClientRect();
        const composer = root.querySelector(".task-talk__composer")!.getBoundingClientRect(), side = root.querySelector(".task-talk__facts")?.getBoundingClientRect();
        return { list: [box.left + parseFloat(style.paddingLeft), box.right - parseFloat(style.paddingRight)], composer: [composer.left, composer.right],
          free: [all.left, side && side.top === box.top ? side.left : all.right] };
      });
      const check = async () => {
        const { list, composer, free } = await edges();
        expect(Math.abs(list[0] - composer[0])).toBeLessThanOrEqual(1);
        expect(Math.abs(list[1] - composer[1])).toBeLessThanOrEqual(1);
        expect(Math.abs((composer[0] - free[0]) - (free[1] - composer[1]))).toBeLessThanOrEqual(1);
        expect(composer[1] - composer[0]).toBeLessThanOrEqual(761);
        return composer[1] - composer[0];
      };
      const width = await check();
      if (viewport.width > 1000) expect(width).toBeGreaterThan(700);
      await photo(page, info, "task-column");
      if (viewport.width > 1000) {
        await screen.locator('[data-action="facts"]').click();
        await check();
        await photo(page, info, "task-column-session");
      }
      await fits(page);
    });

    test("a task that waits again shows its turn, its neighbours and what helps", async ({ page }, info) => {
      const screen = await openProject(page, "?issue=8231");
      await expect(screen.locator("[data-message=m2]")).toBeVisible();
      await page.evaluate(() => (window as any).__taskScreenAgent({ status: "stopped" }));
      const queue = (numbers: number[]) => emit(page, { kind: "issue_monitor_status", status: { enabled: true, state: "active", queue_len: numbers.length, active_count: 2, max_active_agents: 2,
        terminal_queue: numbers.map(number => ({ number, queued_by: "pm", queued_at: "2026-12-25T01:00:00Z" })) } });
      await emit(page, { kind: "issue_monitor_inbox", items: [{ state: "queued", issue: issue(8228, "Keep the scroll position when the panel changes its height") },
        { state: "queued", issue: issue(8231, "Split the output panel into tabs"), start_waits: [{ code: "dependency", message: "Waiting for #8228 to finish.", blocked_by: [8228] },
          { code: "auto_start_stopped", message: "Tasks do not start by themselves, because Run automatically is off." }] },
        { state: "queued", issue: issue(8240, "Remember which tab was open") }] });
      await queue([8228, 8231, 8240]);
      await expect(mark(page)).toHaveText("Queued · 2");
      const place = screen.getByRole("region", { name: "Where this task stands" });
      await expect(place.getByRole("heading")).toHaveText("2 in line to start");
      await expect(place.locator("[data-near-task]")).toHaveCount(3);
      await expect(place.getByRole("button", { name: "Open #8228" })).toBeVisible();
      await expect(place.getByRole("button", { name: "Turn it on in Tasks" })).toBeVisible();
      await place.getByRole("button", { name: "Remove from queue" }).scrollIntoViewIfNeeded();
      await photo(page, info, "task-place");
      // A long title ends in "…" and does not make the box scroll sideways.
      expect(await place.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await fits(page);
      await place.getByRole("button", { name: "Move to top" }).click();
      expect((await sent(page)).filter(message => message.kind === "issue_monitor_queue_move")).toMatchObject([{ issue_number: 8231, position: 0 }]);
      await queue([8231, 8228, 8240]);
      await expect(place.getByRole("heading")).toHaveText("Next to start");
      await expect(place.getByRole("button", { name: "Move to top" })).toBeDisabled();
      await place.getByRole("button", { name: "Turn it on in Tasks" }).click();
      await expect(screen).toHaveCount(0);
    });

    test("the mark at the top is the task's, and a task that stopped can be reported", async ({ page }, info) => {
      const screen = await openProject(page, "?issue=8231");
      await expect(mark(page)).toHaveText("Running");
      await page.evaluate(() => (window as any).__taskScreenMerged());
      await expect(mark(page)).toHaveText("Finished");
      await photo(page, info, "task-done");
      await emit(page, { kind: "issue_monitor_inbox", items: [{ state: "agent_failed", error_message: "The tool ended with code 1.", issue: issue(8231, "Split the output panel into tabs") }] });
      await expect(mark(page)).toHaveText("Error");
      await screen.getByRole("button", { name: "Report a gwt bug" }).scrollIntoViewIfNeeded();
      await photo(page, info, "task-stopped-report");
      await fits(page);
      await screen.getByRole("button", { name: "Report a gwt bug" }).click();
      await expect(page.locator(".bug-report__notice").first()).toContainText("Task #8231 stopped part-way: The tool ended with code 1.");
      await photo(page, info, "task-report-sheet");
    });

    test("a finished task lists what was decided without asking, and one is changed from there", async ({ page }, info) => {
      await page.addInitScript(() => {
        const texts = ["Each tab keeps its own scroll position. Reason: the panel jumped back to the top with every run.",
          "Closed tabs are not remembered after a restart. Reason: the output is in the log, and keeping it would need a new file for each project. A setting for it was left out, because nobody asked for one and it can be added later without changing what is stored now.",
          "The tabs scroll sideways when there are many.", "The keyboard shortcut is the one of the terminal tabs."];
        (window as any).__taskScreenNotes = { entries: [], own_decisions: { pull_request: "listed", items: texts.map((text, index) => ({ entry_id: `e${index}`, at: "2026-12-25T01:00:00Z", text })) } };
      });
      const screen = await openProject(page, "?issue=8231");
      await expect(mark(page)).toHaveText("Running");
      const decided = screen.getByRole("region", { name: "Decided without asking you" });
      await expect(decided).toHaveCount(0);
      await page.evaluate(() => (window as any).__taskScreenMerged());
      await expect(decided.getByRole("listitem")).toHaveCount(3);
      await photo(page, info, "task-decided");
      await decided.getByRole("button", { name: "Show 1 more" }).click();
      await expect(decided.getByRole("listitem")).toHaveCount(4);
      await decided.getByRole("button", { name: "Show all" }).click();
      await expect(decided).toContainText("without changing what is stored now");
      await decided.getByRole("button", { name: "Change this" }).last().click();
      const next = screen.getByRole("textbox", { name: "What comes next" });
      await expect(next).toBeFocused();
      await expect(next).toHaveValue("Change this: The keyboard shortcut is the one of the terminal tabs.\nInstead: ");
      await photo(page, info, "task-decided-change");
      await fits(page);
      await page.keyboard.type("Ctrl and a number");
      await screen.getByRole("button", { name: "Add task" }).click();
      expect((await sent(page)).filter(message => message.kind === "add_follow_up_task")).toMatchObject([
        { issue_number: 8231, text: "Change this: The keyboard shortcut is the one of the terminal tabs.\nInstead: Ctrl and a number" }]);
    });

    for (const unreadable of [false, true]) {
      test(`a question stands above the terminal${unreadable ? " of a tool without a conversation, and is answered there" : ", with a way to its answers"}`, async ({ page }, info) => {
        await page.addInitScript(unreadable => {
          (window as any).__taskScreenUnreadable = unreadable;
          (window as any).__taskScreenNotes = { entries: [], question: { id: "d1", issue: 8231, question: "Should a finished command keep its tab?",
            options: ["Keep it until it is closed", "Close it after ten minutes"], recommendation: "Keep it until it is closed" } };
        }, unreadable);
        const screen = await openProject(page, "?issue=8231");
        if (!unreadable) await screen.getByRole("button", { name: "Terminal", exact: true }).click();
        const asked = screen.locator(".task-talk__terminal [data-question=d1]");
        await expect(asked).toContainText("Should a finished command keep its tab?");
        await expect(mark(page)).toHaveText("Needs you");
        await expect(screen.locator(".xterm-rows")).toContainText("6 passed");
        await photo(page, info, unreadable ? "task-terminal-answer" : "task-terminal-question");
        await fits(page);
        if (unreadable) {
          expect((await screen.locator(".terminal-root").boundingBox())!.height, "the terminal keeps room to be read").toBeGreaterThan(120);
          await asked.getByRole("button", { name: "Keep it until it is closed" }).click();
          await expect(asked).toHaveCount(0);
          await expect(mark(page)).toHaveText("Running");
          expect((await sent(page)).filter(message => message.kind === "answer_decision")).toMatchObject([{ decision_id: "d1", answer: "1. Keep it until it is closed" }]);
          await screen.getByRole("button", { name: "Paste", exact: true }).click();
          await expect.poll(async () => (await sent(page)).filter(message => message.kind === "terminal_input").at(-1)?.data).toContain("pnpm test output-tabs");
        } else {
          await asked.getByRole("button", { name: "Answer in the conversation" }).click();
          await expect(screen.locator(".task-talk__list [data-question=d1]")).toBeVisible();
          await expect(screen.getByRole("button", { name: "Ask the PM about this" })).toBeVisible();
        }
      });
    }
  });
}

// Everyone who worked on a task before stands in one folded list (FR-091).
for (const [name, viewport] of Object.entries({ desktop: { width: 1280, height: 860 }, phone: { width: 390, height: 844 } })) {
  test.describe(`who worked on a task before, on a ${name}`, () => {
    test.use({ viewport, deviceScaleFactor: 1, timezoneId: "UTC" });
    const row = (id: string, at: string, extra = {}) => ({ session_id: id, issue_number: 8231, provider: "claude", role: "implementation", other_repository: false,
      title: null, started_at: at, ended_at: null, ...extra });
    const give = (page: Page, given: { history?: object[]; ended?: object[]; said?: object }) => page.addInitScript(({ history, ended, said }) => {
      Object.assign(window as any, { __taskScreenEnded: ended, __taskScreenSaid: said,
        __taskScreenMembers: [{ agent_member_id: "m-one", agent_id: "claude", name: "Ren", created_at: "2026-12-20T00:00:00Z", history }] });
    }, { history: [], ended: [], said: {}, ...given });
    const open = async (page: Page) => {
      const problems: string[] = [];
      page.on("pageerror", error => problems.push(String(error)));
      page.on("console", message => { if (message.type() === "error") problems.push(message.text()); });
      const screen = await openProject(page);
      await chooseInNavigation(page, '[data-side-task="t1"]');
      await expect(screen.locator("[data-message]").first()).toBeVisible();
      return { screen, problems, history: screen.getByRole("button", { name: /^Work history/ }), rows: screen.locator("[data-past]"), status: screen.locator(".task-talk__head .task-talk__status") };
    };
    const fits = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);

    test("nobody did, so there is no list", async ({ page }, info) => {
      await give(page, {});
      const { screen, history, status, problems } = await open(page);
      await expect(status).toHaveText("Running");
      await expect(history).toHaveCount(0);
      await expect(screen.locator("[data-past]")).toHaveCount(0);
      await photo(page, info, "work-history-none");
      expect(problems).toEqual([]);
    });

    test("with nobody at work, agents that ended are one closed line and not a row of Stopped", async ({ page }, info) => {
      await give(page, {
        ended: [1, 2, 3].map(index => ({ id: `ended-${index}`, session_id: `session-ended-${index}`, status: "stopped", z_index: 1 + index })),
        history: [row("session-ended-1", "2026-12-24T01:00:00Z", { title: "Find the cause", ended_at: "2026-12-24T01:20:00Z" }),
          row("session-ended-2", "2026-12-24T03:00:00Z", { title: "Write the tests", ended_at: "2026-12-24T04:10:00Z" })],
      });
      const { screen, history, rows, status, problems } = await open(page);
      await page.evaluate(() => (window as any).__taskScreenAgent({ status: "stopped" }));
      await expect(screen.locator('[data-action="stop"]')).toHaveCount(0);
      await photo(page, info, "work-history-nobody-at-work");
      await expect(screen.getByText("Stopped", { exact: true })).toHaveCount(1);
      await expect(status).toHaveText("Stopped");
      await expect(history).toHaveAttribute("aria-expanded", "false");
      await expect(history).toContainText("4");
      await expect(rows).toHaveCount(0);
      await history.click();
      await expect(rows).toHaveCount(4);
      await expect(rows.nth(0)).toContainText(/Dec 24(, 2026)?, 03:00 – 04:10.*Write the tests/);
      await expect(rows.nth(1)).toContainText(/Dec 24(, 2026)?, 01:00 – 01:20.*Find the cause/);
      // What nobody recorded is said to be missing, and not made up.
      await expect(rows.nth(2)).toContainText("Time not recorded");
      await expect(rows.nth(2)).toContainText("Work not recorded");
      await photo(page, info, "work-history-nobody-open");
      expect(await fits(page)).toBeLessThanOrEqual(0);
      expect(problems).toEqual([]);
    });

    test("many runs of one agent are told apart beside the one at work, and each opens its own conversation", async ({ page }, info) => {
      const count = 24, id = (index: number) => `session-run-${index}`;
      await give(page, {
        history: Array.from({ length: count }, (_, index) => row(id(index), `2026-12-${String(index + 1).padStart(2, "0")}T02:00:00Z`,
          { title: `Part ${index} of the output panel`, ended_at: `2026-12-${String(index + 1).padStart(2, "0")}T02:45:00Z`, role: index % 5 === 4 ? "review" : "implementation" })),
        said: { [id(20)]: "The tabs of run twenty.", [id(3)]: "The first sketch of run three." },
      });
      const { screen, history, rows, status, problems } = await open(page);
      await photo(page, info, "work-history-closed");
      await expect(history).toHaveAttribute("aria-expanded", "false");
      await expect(history).toContainText(String(count));
      await expect(rows).toHaveCount(0);
      await expect(status).toHaveText("Running");
      // By the keyboard as well.
      await history.focus();
      await page.keyboard.press("Enter");
      await expect(rows).toHaveCount(count);
      await expect(rows.first()).toContainText(/Dec 24(, 2026)?, 02:00 – 02:45.*Claude Code.*Part 23 of the output panel/);
      await expect(rows.nth(4)).toContainText("Claude Code · Review");
      expect(new Set(await rows.allTextContents()).size).toBe(count);
      // The list keeps its own height, so the conversation stays in view.
      await expect(screen.locator(".task-talk__list")).toBeInViewport();
      expect(await rows.first().evaluate(node => node.getBoundingClientRect().height)).toBeGreaterThanOrEqual(name === "phone" ? 44 : 28);
      expect(await fits(page)).toBeLessThanOrEqual(0);
      await photo(page, info, "work-history-open");
      await rows.nth(3).click();
      await expect(screen.locator("[data-message=e2]")).toContainText("The tabs of run twenty.");
      await expect(screen.locator("[data-message=m2]")).toHaveCount(0);
      await expect(screen.locator("[data-reading-past]")).toContainText("Part 20 of the output panel");
      // What the task does now stands where it stood, and can still be stopped.
      await expect(status).toHaveText("Running");
      await expect(screen.locator('[data-action="stop"]')).toBeVisible();
      await expect(rows).toHaveCount(0);
      await expect(history).toBeFocused();
      await photo(page, info, "work-history-reading");
      await history.click();
      await expect(rows.nth(3)).toHaveAttribute("aria-current", "true");
      await rows.nth(20).scrollIntoViewIfNeeded();
      await rows.nth(20).click();
      await expect(screen.locator("[data-message=e2]")).toContainText("The first sketch of run three.");
      await history.click();
      await history.click();
      await expect(rows).toHaveCount(0);
      await screen.getByRole("button", { name: "Back to the task" }).click();
      await expect(screen.locator("[data-message=m2]")).toBeVisible();
      await expect(screen.locator("[data-message=e2]")).toHaveCount(0);
      await expect(screen.locator("[data-reading-past]")).toHaveCount(0);
      await expect(status).toHaveText("Running");
      const kinds = (await sent(page)).map(message => message.kind);
      for (const kind of ["pane_send_input", "continue_session", "stop_task"]) expect(kinds).not.toContain(kind);
      expect((await sent(page)).filter(message => message.kind === "load_session_history").map(message => message.session_id)).toEqual(["session-mika", id(20), id(3)]);
      expect(problems).toEqual([]);
    });
  });
}

test.describe("a task's terminal under a finger", () => {
  test.use({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, hasTouch: true, isMobile: true });

  test("has the keys a phone's keyboard lacks, and they reach the agent", async ({ page }, info) => {
    const screen = await openProject(page, "?issue=8231");
    await screen.getByRole("button", { name: "Terminal", exact: true }).tap();
    await expect(screen.locator(".xterm-rows")).toContainText("6 passed");
    const keys = screen.getByRole("group", { name: "Keys" });
    for (const name of ["Esc", "Tab", "Up", "Down", "Ctrl+C"]) {
      const key = keys.getByRole("button", { name, exact: true });
      const box = (await key.boundingBox())!;
      expect(Math.min(box.width, box.height), `${name} is wide enough for a finger`).toBeGreaterThanOrEqual(44);
    }
    await keys.getByRole("button", { name: "Up", exact: true }).tap();
    await expect.poll(async () => (await sent(page)).filter(message => message.kind === "terminal_input").at(-1)).toMatchObject({ id: "mika-window", data: "\u001b[A" });
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    await photo(page, info, "task-terminal-keys");
  });
});
