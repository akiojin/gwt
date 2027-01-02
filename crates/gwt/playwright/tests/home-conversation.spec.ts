/* Issue #7639 (SPEC #7007 T-021) — Home, the conversation with the Project
 * Manager, in a real browser with a deterministic WebSocket backend.
 *
 * AC-1: Home is the PM conversation and shows no project work status or count.
 * AC-2: a decision is answered from the PM's message and the answer goes to
 *       the project it belongs to.
 * AC-3: the path stays whole with no project and with twenty.
 */
import { randomUUID } from "node:crypto";
import { writeFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";
import { HUB_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";

const key = (index: number) => index.toString(16).padStart(16, "0");
const onePixel = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aH6cAAAAASUVORK5CYII=", "base64");
const project = (index: number, title: string) => ({ id: `tab-${index}`, project_key: key(index), title, kind: "git" });
const alpha = project(1, "Alpha");
const beta = project(2, "Beta");

const minutesAgo = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
// One item of a project's gwtd decision queue (Issue #7742).
const decision = (id: string, minutes: number, question: string, options: string[]) => ({
  id, issue: 7742, kind: "product", target: id, question, materials: `${question} is waiting on you.`,
  impact: "Only this project is affected.", options, recommendation: options[0],
  reason: "Nothing else changes by waiting.", status: "open", created_at: minutesAgo(minutes), deferred_seq: null,
});

type NativeMessage = { id: string; role: string; text: string; author?: string; timestamp?: string };
type Conversation = {
  availability: string;
  messages: NativeMessage[];
  older_messages?: NativeMessage[];
  has_older?: boolean;
};

type Backend = {
  projects: unknown[];
  recent?: unknown[];
  conversation: Array<{
    project_key: string; title: string; pm_available: boolean; decisions: unknown[]; error?: string;
    checks?: { issue_number: number; title: string; count: number }[];
    pm_limit?: { returns_at: string | null }; held?: unknown[]; new_conversations?: unknown[];
    conversation?: Conversation;
  }>;
  historyPageSize?: number;
  pm?: { name: string; avatar: { kind: "preset"; preset_id: string } | { kind: "upload"; image: string } };
  // Hold the pane receipt so the test can observe delivery and reply separately.
  holdSend?: boolean;
  // Project keys whose PM refuses a message.
  refuse?: string[];
  // The overall PM's chat, while there is one.
  all?: { messages: any[]; [key: string]: unknown };
};

function collectBrowserErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => {
    if (message.type() === "error") errors.push(message.text());
  });
  return errors;
}

// The stub answers the catalog and a PM send, and keeps one decision queue per
// project the way gwtd does: an answer takes the decision out of the queue,
// "decide later" moves it to the tail, and the waiting count is the queue's.
async function installHomeBackend(page: Page, backend: Backend) {
  await page.addInitScript(backend => {
    const state = { sent: [] as any[], seq: 0, rejectHomeRead: false };
    const queues = new Map<string, any[]>(backend.conversation.map(project => [project.project_key, [...project.decisions]]));
    const queueOf = (projectKey: string) => {
      const items = queues.get(projectKey) || [];
      return { waiting_count: items.length, items };
    };
    (window as any).__homeSent = state.sent;
    const sockets: FixtureWebSocket[] = [];
    (window as any).__homeEvent = (event: object) => sockets.at(-1)?.reply(event);
    let reachable = true;
    (window as any).__homeReachable = (value: boolean) => {
      reachable = value;
      if (!value) sockets.at(-1)?.drop();
    };
    (window as any).__homeProjects = (projects: Backend["conversation"]) => {
      backend.conversation = projects;
    };
    (window as any).__setHomePm = (pm: Backend["pm"]) => {
      backend.pm = pm;
      state.rejectHomeRead = pm === undefined;
    };
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 0;
      constructor(public url: string) {
        super();
        sockets.push(this);
        setTimeout(() => {
          if (!reachable) return this.drop();
          this.readyState = 1;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }
      drop() {
        this.readyState = 3;
        this.dispatchEvent(new CloseEvent("close"));
      }
      reply(event: unknown) {
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) })), 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw);
        if (["load_pm_reports", "load_pm_request_task", "cancel_pm_request_task", "update_pm_request_task"].includes(message.kind)) {
          state.sent.push(message);
        } else if (message.kind === "frontend_ready" && location.pathname !== "/") {
          this.reply({ kind: "workspace_state", workspace: { app_version: "9.9.9", active_tab_id: (backend.projects[0] as any).id, recent_projects: [],
            tabs: backend.projects.map(project => ({ ...project as object, project_root: "/fixture", workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] } })) } });
        } else if (message.kind === "frontend_ready") {
          this.reply({ kind: "hub_state", hub: { app_version: "9.9.9", projects: backend.projects, recent_projects: backend.recent || [] } });
        } else if (message.kind === "load_home_conversation") {
          if (message.history) state.sent.push(message);
          this.reply({ kind: "home_conversation", request_id: message.request_id, pm: backend.pm, all: backend.all, projects: backend.conversation.map(project => {
            let conversation = project.conversation;
            if (conversation && backend.historyPageSize) {
              const { messages } = conversation;
              const cursor = message.history?.[project.project_key];
              const end = cursor ? messages.findIndex(item => item.id === cursor) : messages.length;
              const start = Math.max(0, end - backend.historyPageSize);
              conversation = {
                ...conversation,
                messages: messages.slice(-backend.historyPageSize),
                older_messages: cursor && end >= 0 ? messages.slice(start, end) : [],
                has_older: start > 0,
              };
            }
            return {
              ...project, conversation,
              ...(state.rejectHomeRead ? { error: "Home read deferred", decisions: [], waiting_count: 0 }
                : { decisions: queueOf(project.project_key).items, waiting_count: queueOf(project.project_key).waiting_count }),
            };
          }) });
        } else if (message.kind === "home_answer_decision" || message.kind === "home_defer_decision") {
          state.sent.push(message);
          const items = queues.get(message.project_key) || [];
          const found = items.find(item => item.id === message.decision_id);
          const rest = items.filter(item => item !== found);
          const answer = message.kind === "home_answer_decision";
          if (found) queues.set(message.project_key, answer ? rest : [...rest, { ...found, deferred_seq: ++state.seq }]);
          this.reply({ kind: "decision_result", id: message.project_key, request_id: message.request_id,
            decision_id: message.decision_id, action: answer ? "answer" : "defer", ok: Boolean(found),
            error: found ? null : `decision ${message.decision_id} was not found`, decisions: queueOf(message.project_key) });
        } else if (message.kind === "home_message_move") {
          state.sent.push(message);
          const moved = backend.all!.messages.find(item => item.id === message.message_id);
          moved.candidates = [];
          moved.sent_to = message.project_keys.map((key: string) => ({ project_key: key, name: key, theme: null, state: "delivered" }));
          this.reply({ kind: "home_message_result", request_id: message.request_id, message_id: message.message_id, ok: true, error: null });
        } else if (message.kind === "home_message_cancel") {
          state.sent.push(message);
          for (const item of backend.all?.messages ?? []) if (item.id === message.message_id) item.cancelled = true;
          for (const project of backend.conversation) project.held = (project.held || []).filter((held: any) => held.id !== message.message_id);
          this.reply({ kind: "home_message_result", request_id: message.request_id, message_id: message.message_id, ok: true, error: null });
        } else if (["start_github_sign_in", "get_setup_checks", "close_pool_account_login"].includes(message.kind)) {
          state.sent.push(message);
        } else if (message.kind === "home_pm_send") {
          state.sent.push(message);
          if (backend.holdSend) return;
          const refused = (backend.refuse || []).includes(message.project_key);
          this.reply({ kind: "pane_send_result", ok: !refused, window_id: refused ? null : "tab::pm",
            error: refused ? "No Project Manager is running for this project. Open the project, then try again." : null,
            request_id: message.request_id });
        }
      }
      close() {
        this.readyState = 3;
      }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, backend);
}

async function openHome(page: Page, theme: string, backend: Backend, beforeNavigation?: () => Promise<void>, baseUrl = process.env.GWT_PLAYWRIGHT_BASE_URL) {
  await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), theme);
  if (!baseUrl) {
    await installEmbeddedRoutes(page);
    // gwt's own copy of a picture that went to the PM.
    await page.route("**/pm-pictures/**", route => route.fulfill({ contentType: "image/png", body: onePixel }));
  }
  await installHomeBackend(page, backend);
  await beforeNavigation?.();
  await page.goto(baseUrl ? new URL(new URL(HUB_URL).pathname, baseUrl).href : HUB_URL);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  await expect(page.locator("[data-home]")).toBeVisible();
}

const themeOf = (name: string) => (name.includes("light") ? "light" : "dark");

const twoProjects: Backend = {
  projects: [alpha, beta],
  conversation: [
    { project_key: alpha.project_key, title: "Alpha", pm_available: true, decisions: [
      decision("d-new", 26, "Save and push the unsaved changes?", ["Save and push", "Leave them"]),
      decision("d-old", 60, "Approve the plan for the refresh?", ["Approve and start", "Ask for changes"]),
    ] },
    { project_key: beta.project_key, title: "Beta", pm_available: true, decisions: [
      decision("d-mid", 48, "Fix the mapping and continue the import?", ["Fix and continue", "Stop the import"]),
    ] },
  ],
};

const overallMessage = (id: string, minutes: number, author: "owner" | "pm", text: string, extra = {}) => ({
  id, at: minutesAgo(minutes), author, text, cancelled: false, sent_to: [], candidates: [], source: null, decision: null, ...extra,
});
const passedTo = (target: typeof alpha, theme: string | null = null) => ({ project_key: target.project_key, name: target.title, theme, state: "delivered" });

// SPEC pm-conversation-home AC-025 and AC-036 to AC-038.
for (const width of [1440, 390]) {
  test(`the chat says what an answer changes, who spoke and why a message waits at ${width}px`, async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await page.setViewportSize({ width, height: 1000 });
    const said = (id: string, role: string, text: string, extra = {}) => ({ id, role, text, ...extra });
    const conversation = [
      { ...twoProjects.conversation[0],
        decisions: [{ ...decision("d-1", 20, "Which day should the return date move to?", ["The next open day", "Keep it as it is"]),
          option_effects: ["Only books lent from now on change.", "Some books are due while the library is closed."] }],
        conversation: { availability: "available", messages: [
          said("m-1", "user", 'Follow this plan\n\nFiles: ["/w/.gwt/drop-files/0123456789abcdef0123456789abcdef-plan for spring.pdf", "/w/.gwt/drop-files/0123456789abcdef0123456789abcdef-top.png"]'),
          said("m-2", "user", "Use the white photo everywhere", { author: "overall_pm" }),
          said("m-3", "assistant", "I replace it on all three pages."),
        ] } },
      { ...twoProjects.conversation[1], decisions: [], pm_limit: { returns_at: new Date(Date.now() + 3_600_000).toISOString() } },
    ];
    await openHome(page, themeOf(info.project.name), { ...twoProjects, conversation });
    const home = page.locator("[data-home]");
    const fits = async () => expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    const card = home.locator("[data-decision-waiting]");
    await expect(card.locator("[data-home-option]").first()).toContainText("RecommendedOnly books lent from now on change.");
    await expect(card.getByRole("button", { name: "Open task #7742" })).toBeVisible();
    await expect(home.locator(".gwt-home__attachments li")).toHaveText(["plan for spring.pdf"]);
    await expect(home.locator('[data-picture="top.png"] img')).toBeVisible();
    await expect(home.locator(".gwt-home__msg", { hasText: "Use the white photo" })).toContainText("Overall Project Manager");
    await fits();
    await page.screenshot({ path: info.outputPath(`home-chat-question-${width}.png`) });
    await card.getByRole("button", { name: "Answer in your own words" }).click();
    await expect(home.locator("[data-home-replychip]")).toContainText("Which day should the return date move to?");
    expect(errors).toEqual([]);
  });

  // AC-046 and AC-047.
  test(`a reply leads back to what the PM said, and a new conversation is told at ${width}px`, async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await page.setViewportSize({ width, height: 1000 });
    const said = (id: string, role: string, minutes: number, text: string) => ({ id, role, text, timestamp: minutesAgo(minutes) });
    const long = "The refresh is ready. All 214 tests pass, and the old screen stays until you say otherwise.";
    await openHome(page, themeOf(info.project.name), { projects: [alpha], conversation: [{ ...twoProjects.conversation[0], decisions: [],
      new_conversations: [{ at: minutesAgo(30), reason: "It moves from Claude Code to Codex." }],
      conversation: { availability: "available", messages: [
        said("m-1", "assistant", 50, long),
        said("m-2", "user", 45, `> ${long}\n\nKeep it for one more week`),
        said("m-3", "assistant", 20, "I took over. The old screen stays until next Friday."),
      ] } }] });
    const home = page.locator("[data-home]");
    const mark = home.locator('[data-chat-notice="new-conversation"]');
    await expect(mark).toContainText("started a new conversation");
    await expect(mark).toContainText("It moves from Claude Code to Codex.");
    await home.locator("[data-home-quote]").click();
    await expect(home.locator(".is-highlighted")).toContainText("All 214 tests pass");
    await home.locator(".gwt-home__msg", { hasText: "I took over" }).getByRole("button", { name: "Reply to this message" }).click();
    const draft = home.getByRole("textbox", { name: "Message to the Project Manager" });
    await expect(draft).toBeFocused();
    await expect(home.locator("[data-home-replychip]")).toContainText("I took over.");
    expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`home-chat-reply-${width}.png`) });
    await draft.fill("Good");
    await draft.press("Enter");
    await expect(home.locator("[data-home-replychip]")).toHaveCount(0);
    const sent = await page.evaluate(() => (window as any).__homeSent);
    expect(sent.at(-1)).toMatchObject({ kind: "home_pm_send", project_key: alpha.project_key,
      text: "> I took over. The old screen stays until next Friday.\n\nGood\r" });
    expect(errors).toEqual([]);
  });

  // AC-079.
  test(`a reply to one's own words keeps what is typed and leads back after a reload at ${width}px`, async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await page.setViewportSize({ width, height: 1000 });
    const said = (id: string, role: string, minutes: number, text: string) => ({ id, role, text, timestamp: minutesAgo(minutes) });
    const long = "Keep the old screen until the new one has been tried by everyone who lends books, and tell me before you take it away.";
    const messages = [said("m-1", "user", 50, long), said("m-2", "assistant", 49, "The old screen stays until you say otherwise."), said("m-3", "user", 30, "Go on"),
      said("m-4", "assistant", 29, "I started the refresh."), said("m-5", "user", 10, "Go on")];
    const backend = { projects: [alpha], conversation: [{ ...twoProjects.conversation[0], decisions: [], conversation: { availability: "available", messages } }] };
    await openHome(page, themeOf(info.project.name), backend);
    const home = page.locator("[data-home]");
    const chip = home.locator("[data-home-replychip]");
    const draft = home.getByRole("textbox", { name: "Message to the Project Manager" });
    const reply = (id: string) => home.locator(`[data-home-reply$="${id}"]`);
    const shoot = async (name: string) => {
      expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: info.outputPath(`home-own-reply-${name}-${width}.png`) });
    };
    await draft.fill("This one is done");
    await reply("m-1").click();
    await expect(chip).toContainText("Replying to you");
    await expect(chip).toContainText("Keep the old screen until");
    await shoot("chosen");
    await reply("m-3").click();
    await expect(chip).toContainText("Go on");
    await expect(draft).toHaveValue("This one is done");
    await draft.press("Enter");
    await expect(chip).toHaveCount(0);
    const sent = (await page.evaluate(() => (window as any).__homeSent)).filter((message: any) => message.kind === "home_pm_send");
    expect(sent).toHaveLength(1);
    expect(sent[0].text).toBe(`> **Me, ${messages[2].timestamp}:** Go on\n\nThis one is done\r`);
    // The PM read it, and the page is opened anew.
    messages.push(said("m-6", "user", 3, sent[0].text.trimEnd()), said("m-7", "user", 2, `> **Me:** ${long}\n\nThey have all tried it`),
      said("m-8", "user", 1, 'File: "/w/.gwt/drop-files/0123456789abcdef0123456789abcdef-plan.pdf"'), said("m-9", "user", 0, "> **Me:** plan.pdf\n\nRead it first"));
    await openHome(page, themeOf(info.project.name), backend);
    const quotes = home.locator("[data-home-quote]");
    await expect(quotes).toHaveCount(3);
    await expect(quotes.first()).toContainText("You Go on");
    await expect(home.getByText("**Me")).toHaveCount(0);
    await shoot("quoted");
    await quotes.first().click();
    await expect(home.locator(".is-highlighted").locator("[data-home-reply]")).toHaveAttribute("data-home-reply", /m-3$/);
    const frame = (text: string) => home.locator(".gwt-home__msg", { hasText: text }).first().locator(".gwt-home__words").evaluate(node => getComputedStyle(node).getPropertyValue("--line"));
    await expect.poll(async () => (await frame("Go on")) !== (await frame("Keep the old screen"))).toBe(true);
    await shoot("led-back");
    // A message that is only a file stands out too.
    const file = home.locator(".gwt-home__attachments li");
    const edge = () => file.evaluate(node => getComputedStyle(node).borderTopColor);
    const plain = await edge();
    await quotes.last().click();
    await expect.poll(edge).not.toBe(plain);
    expect(errors).toEqual([]);
  });

  test(`a message to the overall PM says where it waits and goes to the projects chosen at ${width}px`, async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await page.setViewportSize({ width, height: 1000 });
    const conversation = twoProjects.conversation.map((entry, index) => ({ ...entry, decisions: [],
      ...(index ? { pm_limit: { returns_at: new Date(Date.now() + 3_600_000).toISOString() } } : {}) }));
    await openHome(page, themeOf(info.project.name), { ...twoProjects, conversation,
      all: { pm_state: "running", replying: false, before: null, waiting_total: 0, unreadable: [], error: null, messages: [
        overallMessage("1", 40, "owner", "No new releases over the holidays", { attachments: [{ name: "plan.pdf" }], sent_to: [
          { ...passedTo(alpha), state: "queued", reason: "This project's PM is not running." }, { ...passedTo(beta), state: "queued" }] }),
        overallMessage("2", 5, "owner", "Update the year at the bottom", { candidates: [passedTo(alpha, "Winter page"), passedTo(beta)] }),
      ] } });
    const timeline = page.locator(".gwt-home__timeline");
    await expect(timeline.locator("[data-home-held]")).toHaveText([/is not running/, /usage limit\. It reads this when the limit resets \(/]);
    await expect(timeline.locator(".gwt-home__attachments li")).toHaveText("plan.pdf");
    const pass = timeline.locator("[data-home-pass]");
    await expect(pass).toBeDisabled();
    await timeline.getByRole("checkbox", { name: /Alpha/ }).check();
    await timeline.getByRole("checkbox", { name: /Beta/ }).check();
    await expect(pass).toHaveText("Pass on to 2 projects");
    expect(await timeline.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`home-chat-passed-${width}.png`) });
    await pass.click();
    await expect.poll(() => page.evaluate(() => (window as any).__homeSent.at(-1)))
      .toMatchObject({ kind: "home_message_move", message_id: "2", project_keys: [alpha.project_key, beta.project_key] });
    await expect(timeline.locator("[data-home-candidates]")).toHaveCount(0);
    expect(errors).toEqual([]);
  });
}

// SPEC pm-conversation-home FR-057 to FR-062 (AC-058, AC-059, AC-060, AC-063).
for (const width of [1440, 390]) {
  test(`the chat has one balloon for each thing said, and what was passed on can be taken back at ${width}px`, async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await page.setViewportSize({ width, height: 900 });
    const [waiting] = twoProjects.conversation[1].decisions as any[];
    const changed = { ...waiting, id: "d-changed", target: "pm-operation:update.settings.set", question: "The PM changed whether gwt updates itself. Keep or undo it?", materials: '- t1: {"auto_apply_updates":true} (attempt run-1)',
      changed: { place: "gwt on this computer", changes: [{ at: minutesAgo(20), attempt_id: "run-1", rows: [{ label: "Update gwt by itself", before: "Off", after: "On" }] }] },
      options: ["Keep — ratify what the PM did", "Undo — the PM rolls the change back"], recommendation: null, reason: null, impact: null };
    const answered = { ...waiting, id: "d-old", question: "Use the new export format?", status: "answered", answer: { text: "1. Use it", by: "user", answered_at: minutesAgo(30) } };
    await openHome(page, themeOf(info.project.name), { ...twoProjects,
      conversation: [{ ...twoProjects.conversation[0], decisions: [] }, { ...twoProjects.conversation[1], decisions: [changed, { ...waiting, deferred_seq: 1 }] }],
      all: { pm_state: "running", replying: true, before: null, waiting_total: 2, unreadable: [], error: null, messages: [
        overallMessage("1", 40, "pm", "", { decision: { project_key: beta.project_key, name: "Beta", decision: answered } }),
        overallMessage("2", 20, "owner", "Tidy up the output panel"),
        overallMessage("3", 19, "owner", "And use the white photo at the top", { sent_to: [passedTo(alpha), { ...passedTo(beta), state: "unavailable" }] }),
        overallMessage("4", 10, "pm", "Alpha took both. #42 is merged.", { source: { project_key: alpha.project_key, message_id: "m-0" } }),
        overallMessage("5", 9, "pm", "The rest waits for Beta."),
      ] } });
    const home = page.locator("[data-home]"), timeline = home.locator(".gwt-home__timeline");
    const fits = async () => { for (const node of [home, timeline, home.locator(".gwt-home__box")]) expect(await node.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true); };
    const shot = (name: string) => page.screenshot({ path: info.outputPath(`home-balloons-${name}-${width}.png`) });
    await expect(timeline.locator("[data-home-answered]")).toContainText("Answered: Use it");
    await expect(timeline.locator('[data-asks="changed"] .gwt-home__chip')).toHaveText("Changed first");
    await expect(timeline.locator('[data-asks="changed"]')).toContainText("Update gwt by itself: Off → On");
    await expect(timeline.locator('[data-asks="changed"]')).not.toContainText("auto_apply_updates");
    await expect(timeline.locator("[data-put-off]")).toContainText("Fix the mapping and continue the import?");
    await expect(timeline.getByRole("button", { name: "Open task #42" })).toBeVisible();
    await expect(timeline.getByRole("button", { name: "Open it and pass this on" })).toBeVisible();
    await expect(timeline.locator("[data-continued] .gwt-home__meta-name")).toHaveCount(0);
    await fits();
    await shot("newest");
    const passed = timeline.locator(".gwt-home__msg--me", { hasText: "white photo" });
    await passed.scrollIntoViewIfNeeded();
    await passed.hover();
    await passed.getByRole("button", { name: "Cancel message" }).click();
    await expect(timeline.locator("[data-home-cancel-ask]")).toContainText("Alpha already has it.");
    await fits();
    await shot("cancel");
    await timeline.locator("[data-home-cancel-confirm]").click();
    await expect(passed).toContainText("Cancelled. A PM that already had it is told to stop");
    await timeline.getByRole("button", { name: "Answer now" }).click();
    await expect(timeline.getByRole("button", { name: "Fix and continue", exact: true })).toBeVisible();
    await timeline.evaluate(node => { node.scrollTop = 0; });
    await shot("oldest");
    expect(errors).toEqual([]);
  });
}

// SPEC pm-conversation-home FR-062 (AC-063), Issue #9954: the clock of the
// device stands outside each balloon, and nobody has to point at it.
test.describe("the time of each message", () => {
  test.use({ timezoneId: "Asia/Tokyo" });
  const now = "2026-12-26T03:00:00Z";
  const long = "The refresh is ready. All 214 tests pass on the three computers, and the old screen stays until you say otherwise. ".repeat(3).trim();
  // Words, name and time of each message, and whether anything lies on another.
  const messagesOf = (page: Page) => page.locator(".gwt-home__timeline").evaluate(timeline =>
    [...timeline.querySelectorAll<HTMLElement>(".gwt-home__msg:not([data-home-greeting])")].map(node => {
      const time = node.querySelector<HTMLElement>("time");
      const parts = [".gwt-home__meta-name", "time", ".gwt-home__chip", ".gwt-home__tools", ".gwt-home__quote", ".gwt-home__words", ".gwt-home__mark"]
        .map(part => node.querySelector(part)?.getBoundingClientRect()).filter(box => box && box.width && box.height) as DOMRect[];
      const overlaps = parts.some((a, index) => parts.slice(index + 1).some(b =>
        Math.min(a.right, b.right) - Math.max(a.left, b.left) > 1 && Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 1));
      return { words: node.querySelector(".gwt-home__words")?.textContent?.slice(0, 20), name: node.querySelector(".gwt-home__meta-name")?.textContent ?? null,
        at: time && getComputedStyle(time).visibility === "visible" && time.getBoundingClientRect().height > 0 ? time.textContent : null,
        inside: Boolean(node.querySelector(".gwt-home__words time")), overlaps };
    }));
  const line = (words: string, name: string | null, at: string | null) => ({ words: words.slice(0, 20), name, at, inside: false, overlaps: false });

  for (const width of [1440, 390]) {
    for (const place of ["home", "project"]) test(`is seen in a project's conversation on ${place === "home" ? "Home" : "its own page"} at ${width}px`, async ({ page }, info) => {
      const errors = collectBrowserErrors(page);
      await page.clock.setFixedTime(now);
      await page.setViewportSize({ width, height: 1000 });
      const said = (id: string, role: string, text: string, timestamp?: string) => ({ id, role, text, timestamp });
      await openHome(page, themeOf(info.project.name), { projects: [alpha], conversation: [{ ...twoProjects.conversation[0],
        decisions: [{ ...decision("d-1", 0, "Which day should it go out?", ["Monday", "Friday"]), created_at: "2026-12-26T02:20:00Z" }],
        held: [{ id: "h-1", text: "And tell me when it is out", at: "2026-12-26T02:58:00Z" }],
        conversation: { availability: "available", messages: [
          said("m-0", "assistant", "This one has no time."),
          said("m-00", "assistant", "Nor has this one."),
          said("m-1", "assistant", long, "2026-12-25T14:58:00Z"),
          said("m-2", "assistant", "Shall it stay?", "2026-12-25T14:59:00Z"),
          said("m-3", "user", "> Shall it stay?\n\nKeep it for one more week", "2026-12-25T15:03:00Z"),
          said("m-4", "user", "Then take it away", "2026-12-25T15:04:00Z"),
        ] } }] });
      if (place === "project") await page.goto(new URL(`/p/${alpha.project_key}?view=chat`, HUB_URL).href);
      const expected = [
        line("This one has no time.", "Alpha PM", null), line("Nor has this one.", null, null),
        line(long, null, "Dec 25, 23:58"), line("Shall it stay?", null, "Dec 25, 23:59"),
        line("Keep it for one more week", "You", "00:03"), line("Then take it away", null, "00:04"),
        line("Which day should it go out?", "Alpha PM", "11:20"), line("And tell me when it is out", "You", "11:58"),
      ];
      await expect(page).toHaveURL(place === "project" ? /\/p\// : /\/$/);
      await expect.poll(() => messagesOf(page)).toEqual(expected);
      const home = page.locator("[data-home]");
      expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: info.outputPath(`times-${place}-${width}.png`) });
      await home.locator("[data-home-quote]").click();
      await expect(home.locator(".is-highlighted time")).toHaveText("Dec 25, 23:59");
      await page.screenshot({ path: info.outputPath(`times-${place}-quoted-${width}.png`) });
      await page.reload();
      await expect.poll(() => messagesOf(page)).toEqual(expected);
      expect(errors).toEqual([]);
    });

    test(`is seen in the chat with the overall PM at ${width}px`, async ({ page }, info) => {
      const errors = collectBrowserErrors(page);
      await page.clock.setFixedTime(now);
      await page.setViewportSize({ width, height: 1000 });
      const at = (time: string) => ({ at: time });
      await openHome(page, themeOf(info.project.name), { ...twoProjects, conversation: twoProjects.conversation.map(project => ({ ...project, decisions: [] })),
        all: { pm_state: "running", replying: true, before: null, waiting_total: 0, unreadable: [], error: null, messages: [
          overallMessage("1", 0, "owner", "Tidy up the output panel", at("2026-12-25T14:58:00Z")),
          overallMessage("2", 0, "owner", "And use the white photo at the top", { ...at("2026-12-25T15:01:00Z"), sent_to: [passedTo(alpha)] }),
          overallMessage("3", 0, "pm", "Alpha took both.", { ...at("2026-12-26T02:40:00Z"), source: { project_key: alpha.project_key, message_id: "m-0" } }),
          overallMessage("4", 0, "pm", "It is done.", { ...at("2026-12-26T02:41:00Z"), source: { project_key: alpha.project_key, message_id: "m-1" } }),
        ] } });
      await expect.poll(async () => (await messagesOf(page)).slice(0, 4)).toEqual([
        line("Tidy up the output panel", "You", "Dec 25, 23:58"), line("And use the white photo at the top", null, "00:01"),
        line("Alpha took both.", "Project Manager", "11:40"), line("It is done.", null, "11:41"),
      ]);
      const home = page.locator("[data-home]");
      expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: info.outputPath(`times-overall-${width}.png`) });
      expect(errors).toEqual([]);
    });
  }
});

// SPEC pm-conversation-home AC-039 and AC-041.
for (const width of [1440, 390]) {
  test(`a PM at its limit says when it answers and shows what is kept at ${width}px`, async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await page.setViewportSize({ width, height: 1000 });
    const said = (id: string, role: string, text: string) => ({ id, role, text });
    await openHome(page, themeOf(info.project.name), { projects: [alpha], conversation: [{ ...twoProjects.conversation[0], decisions: [],
      pm_limit: { returns_at: new Date(Date.now() + 3_600_000).toISOString() },
      held: [{ id: "h-1", at: minutesAgo(4), text: "Put the opening hours at the top of the page too" }],
      conversation: { availability: "available", messages: [said("m-1", "user", "Use the white photo everywhere"), said("m-2", "assistant", "I replace it on all three pages.")] } }] });
    const home = page.locator("[data-home]");
    await expect(home.locator('[data-chat-notice="pm"]')).toContainText("What you send is kept");
    const kept = home.locator(".gwt-home__msg", { hasText: "Put the opening hours" });
    await expect(kept).toContainText("Kept. The PM reads it");
    await expect(home.locator(".gwt-home__composer-status")).toContainText("You can send now.");
    expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`home-chat-limit-${width}.png`) });
    await kept.getByRole("button", { name: "Cancel message" }).click();
    await expect.poll(() => page.evaluate(() => (window as any).__homeSent.at(-1)))
      .toMatchObject({ kind: "home_message_cancel", message_id: "h-1" });
    await expect(kept).toHaveCount(0);
    expect(errors).toEqual([]);
  });
}

// SPEC pm-conversation-home FR-023 to FR-026 and FR-036 (AC-021 to AC-024, AC-035).
for (const width of [1440, 1024, 390, 360]) {
  test(`Home is one chat with what waits beside it at ${width}px`, async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await page.setViewportSize({ width, height: 844 });
    const [waiting] = twoProjects.conversation[1].decisions as any[];
    await openHome(page, themeOf(info.project.name), {
      ...twoProjects,
      pm: { name: "Tsumugi", avatar: { kind: "preset", preset_id: "owl" } },
      conversation: twoProjects.conversation.map((entry, index) => ({ ...entry, decisions: index ? entry.decisions : [],
        conversation: { availability: "available", messages: [{ id: `m-${index}`, role: "assistant", text: `The release notes of ${entry.title} are ready for review.` }] } })),
      all: { pm_state: "running", replying: false, before: null, waiting_total: 1, unreadable: [], error: null, messages: [
        overallMessage("1", 70, "owner", "No new releases over the holidays", { sent_to: [passedTo(alpha), passedTo(beta)] }),
        overallMessage("2", 50, "pm", "", { decision: { project_key: beta.project_key, name: "Beta", decision: waiting } }),
        overallMessage("3", 30, "pm", "Alpha finished its release notes.", { source: { project_key: alpha.project_key, message_id: "m-0" } }),
        overallMessage("4", 12, "owner", "Use the white photo at the top", { sent_to: [passedTo(alpha, "Winter page")] }),
      ] },
    });
    const screen = page.locator(".home-screen"), needs = page.locator("[data-home-needs]");
    const wide = width > 1180;
    // Nothing is cut off sideways and the composer never leaves the screen.
    const fits = async () => {
      for (const node of [screen, page.locator(".gwt-home"), page.locator(".gwt-home__timeline"), needs]) {
        expect(await node.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
      }
      const side = (await needs.boundingBox())!, body = (await page.locator(".gwt-home").boundingBox())!;
      expect(side.x + side.width).toBeLessThanOrEqual(width);
      if (wide) expect(body.x + body.width).toBeLessThanOrEqual(side.x + 1);
      else expect(side.y + side.height).toBeLessThanOrEqual(body.y + 1);
      await expect(page.locator(".gwt-home__composer")).toBeInViewport();
    };
    const shot = (name: string) => page.screenshot({ path: info.outputPath(`home-${name}-${width}.png`) });
    const timeline = page.locator(".gwt-home__timeline");
    await expect(timeline.getByText("Use the white photo at the top")).toBeInViewport();
    await expect(page.locator(".gwt-home__composer")).toBeInViewport();
    await expect(page.locator(".gwt-home__sub")).toContainText("Overall Project Manager");
    await expect(page.locator(".home-screen nav, .home-screen [role=tablist]")).toHaveCount(0);
    await fits();
    await shot("chat");

    // What waits, by project, each a link to where it is answered.
    const item = needs.locator("[data-home-needs-item]");
    if (!wide) {
      await expect(item).toBeHidden();
      await expect(needs.getByRole("button")).toContainText("Beta 1");
      await needs.getByRole("button").click();
      await fits();
    }
    await expect(item).toHaveText(/Fix the mapping and continue the import\?.*#7742/);
    await expect(item).toHaveAttribute("href", `/p/${beta.project_key}?view=needs&decision=d-mid`);
    await expect(needs.locator("[data-home-needs-project]")).toHaveAttribute("href", `/p/${beta.project_key}?view=needs`);
    await shot("needs");
    await expect(timeline.locator("[data-home-source]")).toHaveAttribute("href", `/p/${alpha.project_key}?view=chat&message=m-0`);

    await timeline.locator(`[data-home-move="${beta.project_key}"]`).click();
    await expect(timeline.locator("[data-home-route]").last()).toContainText("Beta");
    await timeline.locator('[data-home-option="0"]').click();
    await expect.poll(() => page.evaluate(() => (window as any).__homeSent.map((message: any) => message.kind)))
      .toEqual(["home_message_move", "home_answer_decision"]);
    await expect(needs).toHaveCount(0);

    expect(errors).toEqual([]);
  });
}

for (const width of [1440, 390]) {
  test(`Issue #7864 Home loads a long conversation at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 900 });
    const errors = collectBrowserErrors(page);
    const theme = themeOf(info.project.name);
    const history = Array.from({ length: 3000 }, (_, index) => ({
      id: `history-${index}`,
      role: index % 5 === 0 ? "user" : "assistant",
      text: `Conversation entry ${index}`,
    }));
    const fixtureReady = performance.now();
    await openHome(page, theme, { projects: [alpha], historyPageSize: 50, conversation: [{
      project_key: alpha.project_key, title: alpha.title, pm_available: true, decisions: [],
      conversation: { availability: "ready", messages: history },
    }] });
    const home = page.locator("[data-home]");
    const log = home.getByRole("log");
    const messages = log.getByText(/^Conversation entry \d+$/);
    const entry = (index: number) => log.getByText(history[index].text, { exact: true });
    await expect(messages).toHaveCount(50);
    await expect(entry(2999)).toBeInViewport();
    const initialMs = Math.round(performance.now() - fixtureReady);
    await expect(log.locator("details")).toHaveCount(0);
    await expect(entry(2949)).toHaveCount(0);

    const samples: Array<{ mounted: number; loadMs: number; anchorDeltaPx: number }> = [];
    for (const oldest of [2950, 2900, 2850]) {
      const started = performance.now();
      const before = await entry(oldest).evaluate(node => {
        const log = node.closest('[role="log"]')!;
        log.scrollTop = 0;
        return node.getBoundingClientRect().top - log.getBoundingClientRect().top;
      });
      await expect(entry(oldest - 50)).toBeVisible();
      const after = await entry(oldest).evaluate(node =>
        node.getBoundingClientRect().top - node.closest('[role="log"]')!.getBoundingClientRect().top);
      const mounted = await messages.count();
      const anchorDeltaPx = Math.abs(after - before);
      expect(anchorDeltaPx).toBeLessThanOrEqual(2);
      expect(mounted).toBeLessThanOrEqual(100);
      samples.push({ mounted, loadMs: Math.round(performance.now() - started), anchorDeltaPx });
    }
    const ids = (await messages.allTextContents()).map(text => Number(text.replace("Conversation entry ", "")));
    expect(ids).toEqual(Array.from({ length: ids.length }, (_, index) => 2800 + index));
    expect(await page.evaluate(() => (window as any).__homeSent.filter((message: any) => message.history)
      .map((message: any) => Object.values(message.history)[0]))).toEqual(["history-2950", "history-2900", "history-2850"]);

    const screenshot = info.outputPath(`pm-history-${theme}-${width}.png`);
    await home.screenshot({ path: screenshot });
    await info.attach("PM conversation history", { path: screenshot, contentType: "image/png" });
    const metrics = info.outputPath(`pm-history-${theme}-${width}.json`);
    await writeFile(metrics, JSON.stringify({ theme, width, history: history.length, initialMs, samples }, null, 2));
    await info.attach("PM history metrics", { path: metrics, contentType: "application/json" });

    for (const nextLast of [2949, 2999]) {
      if (await entry(nextLast).count()) continue;
      await log.evaluate(node => new Promise<void>(resolve => {
        const bottom = node.scrollHeight - node.clientHeight;
        // The anchor can have moved scrollTop since the last delivered event.
        // Observe an off-bottom scroll before asking Chromium to report bottom again.
        node.addEventListener("scroll", () => resolve(), { once: true });
        node.scrollTop = bottom - (node.scrollTop === bottom - 64 ? 96 : 64);
      }));
      await log.evaluate(node => { node.scrollTop = node.scrollHeight; });
      await expect(messages.last()).toHaveText(history[nextLast].text);
    }
    await log.evaluate(node => { node.scrollTop = node.scrollHeight; });
    await expect(entry(2999)).toBeInViewport();
    expect(errors).toEqual([]);
  });
}

test.describe("Home conversation with the Project Manager", () => {
  test("Issue #8704 Decisions lead with Back to Home at phone width", async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openHome(page, themeOf(testInfo.project.name), twoProjects);
    const home = page.locator("[data-home]");
    await page.goto(new URL("/?view=decisions", page.url()).href);
    const link = home.getByRole("link", { name: "Back to Home" });
    await expect(link).toBeInViewport();
    expect((await link.boundingBox())!.x).toBeLessThan((await home.locator("h1").boundingBox())!.x);
    expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath("decisions-back.png") });
    await link.click();
    await expect(home.locator("[data-home-greeting]")).toBeVisible();
  });

  // SPEC pm-conversation-home FR-035 (AC-033, AC-034).
  for (const width of [1280, 390]) {
    test(`what is wrong with gwt is one small line in the chat at ${width}px`, async ({ page }, testInfo) => {
      const errors = collectBrowserErrors(page);
      await page.setViewportSize({ width, height: 844 });
      await openHome(page, themeOf(testInfo.project.name), twoProjects);
      const log = page.locator("[data-home] [role=log]");
      await expect(log).toBeVisible();
      await page.evaluate(projects => (window as any).__homeEvent({ kind: "hub_state", hub: {
        app_version: "9.9.9", projects, recent_projects: [], github_limit: { until: new Date(Date.now() + 3_600_000).toISOString(), resources: ["graphql"] },
      } }), twoProjects.projects);
      const limit = log.locator('[data-chat-notice="github-limit"]');
      await expect(limit).toContainText("request limit is reached");
      await page.evaluate(() => (window as any).__homeReachable(false));
      const lost = log.locator('[data-chat-notice="connection"]');
      await expect(lost).toContainText("does not reach gwt");
      await expect(lost.locator("button")).toHaveCount(0);
      expect(await log.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      if (width === 390) {
        // The mark sits by the icon's corner and moves nothing.
        const home = page.locator('.app-tabs .app-head__item[title^="Home:"]');
        const mark = (await home.locator(".task-mark").boundingBox())!, label = (await home.locator(".app-head__label").boundingBox())!;
        expect(mark.y + mark.height).toBeLessThanOrEqual(label.y);
        const other = (await page.locator(".app-tabs .app-head__item .app-head__label").nth(1).boundingBox())!;
        expect(Math.abs(label.y - other.y)).toBeLessThan(1);
      }
      await page.screenshot({ path: testInfo.outputPath(`chat-notices-${width}.png`) });
      await page.evaluate(() => (window as any).__homeReachable(true));
      await expect(log.locator('[data-chat-notice="past"]').filter({ hasText: "Connected again" })).toHaveCount(1, { timeout: 15_000 });
      await expect(lost).toHaveCount(0);
      await page.screenshot({ path: testInfo.outputPath(`chat-notices-after-${width}.png`) });
      expect(errors).toEqual([]);
    });
  }

  // SPEC pm-conversation-home FR-035 (AC-054).
  for (const width of [1280, 390]) {
    test(`a GitHub sign-in that ended is made good in place at ${width}px`, async ({ page }, testInfo) => {
      const errors = collectBrowserErrors(page);
      await page.setViewportSize({ width, height: 844 });
      await openHome(page, themeOf(testInfo.project.name), twoProjects);
      const event = (value: object) => page.evaluate(value => (window as any).__homeEvent(value), value);
      const sent = () => page.evaluate(() => (window as any).__homeSent.splice(0));
      const log = page.locator("[data-home] [role=log]");
      await expect(log).toBeVisible();
      await event({ kind: "hub_state", hub: { app_version: "9.9.9", projects: twoProjects.projects, recent_projects: [], github_sign_in: { problem: "signed_out" } } });
      const notice = log.locator('[data-chat-notice="github-sign-in"]');
      await expect(notice).toContainText("gwt is signed out of GitHub");
      // The list stands behind the menu on a phone.
      if (width === 1280) await expect(page.locator('.app-head__item[title^="Home:"]').first()).toBeVisible();
      await page.screenshot({ path: testInfo.outputPath(`github-signed-out-${width}.png`) });
      await sent();
      await notice.getByRole("button", { name: "Sign in to GitHub", exact: true }).click();
      expect(await sent()).toEqual([{ kind: "start_github_sign_in" }]);
      await event({ kind: "pool_account_login_started", login_id: "l1", account_id: "github" });
      await event({ kind: "pool_account_login_output", login_id: "l1", data_base64: Buffer.from("! First copy your one-time code: ABCD-1234\r\nPress Enter to open https://github.com/login/device in your browser...").toString("base64") });
      const dialog = page.locator("[data-github-sign-in]");
      await expect(dialog.locator(".xterm-rows")).toContainText("one-time code");
      expect(await dialog.evaluate(node => node.getBoundingClientRect().right <= document.documentElement.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`github-sign-in-${width}.png`) });
      await event({ kind: "pool_account_login_finished", login_id: "l1" });
      await expect.poll(sent).toEqual([{ kind: "get_setup_checks" }]);
      await event({ kind: "setup_checks", can_continue: true, checks: [{ id: "github", state: "ready", account: "octo" }] });
      await expect(dialog).toHaveCount(0);
      await expect(notice).toHaveCount(0);
      await expect(log.locator('[data-chat-notice="past"]').filter({ hasText: "signed in to GitHub again" })).toHaveCount(1);
      expect(errors).toEqual([]);
    });
  }

  // SPEC pm-conversation-home FR-032 (AC-030, AC-031).
  for (const width of [1280, 390]) {
    test(`Needs you answers every project's question in place at ${width}px`, async ({ page }, testInfo) => {
      const errors = collectBrowserErrors(page);
      await page.setViewportSize({ width, height: 844 });
      const [first] = twoProjects.conversation[1].decisions as any[];
      await openHome(page, themeOf(testInfo.project.name), { ...twoProjects, conversation: [twoProjects.conversation[0], {
        ...twoProjects.conversation[1], decisions: [{ ...first, option_effects: ["The import goes on tonight.", "Nothing is imported until you say so."] }],
        checks: [{ issue_number: 412, title: "Split the output panel into tabs", count: 2 }],
        asking: [{ window_id: "beta::agent-2", issue_number: 413, title: "Import the long customer names", detail: "Approval needed" }],
      }] });
      await page.goto(new URL("/?view=decisions", page.url()).href);
      const home = page.locator("[data-home]");
      const cards = home.locator("[data-home-topic]");
      await expect(cards).toHaveCount(3);
      await expect(home.getByRole("heading", { name: "Needs you", exact: true })).toBeVisible();
      const card = cards.filter({ hasText: first.question });
      await expect(card.locator(".need-head small")).toHaveText("Decision · Beta · #7742");
      await expect(card.getByRole("button", { name: "Fix and continue", exact: true })).toContainText("Recommended");
      await expect(card).toContainText("The import goes on tonight.");
      await card.getByRole("button", { name: "Details", exact: true }).click();
      await expect(card.locator(".need-facts")).toContainText("Only this project is affected.");
      expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`needs-you-all-${width}.png`) });
      // issue-completion-settlement FR-034 (AC-024): a merged task that only
      // the person can check.
      const check = home.locator('[data-need-check="412"]');
      await expect(check.locator(".need-head")).toContainText("Split the output panel into tabs");
      await expect(check.locator(".need-head small")).toHaveText("Merged. 2 things are left for you to check · Beta · #412");
      await check.scrollIntoViewIfNeeded();
      await page.screenshot({ path: testInfo.outputPath(`needs-you-check-${width}.png`) });
      // decision-queue FR-019 (AC-010): an agent that asks in its terminal.
      await expect(home.locator('[data-need-asking="beta::agent-2"] .need-head')).toContainText(/Import the long customer names.*Approval needed · Beta · #413/s);
      await card.getByRole("button", { name: "Answer in your own words", exact: true }).click();
      const own = card.getByRole("textbox", { name: "Your answer" });
      await expect(own).toBeFocused();
      await own.fill("Fix it, then ask me before the import");
      await page.screenshot({ path: testInfo.outputPath(`needs-you-own-words-${width}.png`) });
      await card.getByRole("button", { name: "Send answer", exact: true }).click();
      await expect(cards).toHaveCount(2);
      await expect(home.locator("[data-home-waitjump]")).toHaveText("2 decisions need you · 1 agent waiting in its terminal · 1 merged task to check");
      expect(await page.evaluate(() => (window as any).__homeSent.map((message: any) => [message.kind, message.project_key, message.answer])))
        .toEqual([["home_answer_decision", beta.project_key, "Fix it, then ask me before the import"]]);
      expect(errors).toEqual([]);
    });
  }

  test("AC-1: Home is the conversation and carries no project status or count", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await openHome(page, themeOf(testInfo.project.name), twoProjects);
    const home = page.locator("[data-home]");
    await expect(page).toHaveTitle("gwt — Home");
    await expect(home.getByRole("heading", { name: "Project Manager" })).toBeVisible();
    const topics = home.locator(".gwt-home__timeline > [data-home-topic]");
    await expect(topics).toHaveCount(3);
    // Oldest at the top, newest at the bottom, and the newest is in view.
    await expect(topics.nth(0)).toContainText("Approve the plan for the refresh?");
    await expect(topics.nth(1)).toContainText("Fix the mapping and continue the import?");
    await expect(topics.nth(2)).toContainText("Save and push the unsaved changes?");
    await expect(topics.nth(2)).toBeInViewport();
    await expect(topics.nth(0).locator(".gwt-home__meta")).toContainText("Alpha");
    await expect(topics.nth(0).locator(".gwt-home__meta")).toContainText("Needs you");
    await expect(topics.nth(0)).toContainText("I recommend: Approve and start. Nothing else changes by waiting.");
    // The head and the composer stay put while the timeline scrolls.
    await expect(home.locator(".gwt-home__head")).toBeInViewport();
    await expect(home.locator(".gwt-home__composer")).toBeInViewport();
    await expect(home.locator("[data-home-waitjump]")).toHaveText("3 decisions need you");
    await expect(page.locator('[data-destination="tab-projects"] .app-head__count')).toHaveText("3");
    await expect(page.locator('[data-destination="home"]')).toHaveAttribute("aria-current", "page");
    // Nothing about a project beyond its name is on Home.
    await expect(page.locator("[data-hub-projects]")).toBeHidden();
    for (const selector of ["a[href^='/p/']", "[data-hub-list]", "[data-project-execution]", "[data-project-health]", "[data-close-project]"]) {
      await expect(home.locator(selector)).toHaveCount(0);
    }
    // The waiting count jumps to the first decision that waits.
    await home.locator("[data-home-waitjump]").click();
    await expect(topics.nth(0)).toBeFocused();
    await expect(topics.nth(0)).toHaveClass(/is-highlighted/);
    await page.screenshot({ path: testInfo.outputPath("home-conversation.png"), fullPage: true });
    expect(errors).toEqual([]);
  });

  test("Issue #8702 Home highlights decisions and opens the combined queue", async ({ page }, info) => {
    await openHome(page, themeOf(info.project.name), twoProjects);
    const home = page.locator("[data-home]");
    const waiting = home.locator("[data-decision-waiting]");
    await expect(waiting).toHaveCount(3);
    // The newest question stands behind the tape; the older ones and what the PM just says have a plain frame.
    const frame = (words: ReturnType<Page["locator"]>) => words.evaluate(node => getComputedStyle(node).borderTopWidth);
    const plain = await frame(home.locator("[data-home-greeting] .gwt-home__words").first());
    expect(plain).toBe("2px");
    expect(await frame(waiting.last().locator(".gwt-home__words"))).toBe("12px");
    expect(await frame(waiting.first().locator(".gwt-home__words"))).toBe(plain);
    await page.setViewportSize({ width: 390, height: 844 });
    const link = home.getByRole("link", { name: "View all decisions" });
    await expect(link).toBeInViewport();
    await link.click();
    await expect(home.getByRole("heading", { name: "Needs you", exact: true })).toBeVisible();
    const cards = home.locator("[data-home-topic]");
    await expect(cards).toHaveCount(3);
    await expect(cards.filter({ hasText: "Alpha" }).first()).toBeInViewport();
    await expect(cards.filter({ hasText: "Beta" }).first()).toBeVisible();
    await expect(link).toHaveCount(0);
    expect(await home.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath("decisions.png") });
  });

  test("AC-2: an answer from the PM's message reaches its project and settles the topic", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await openHome(page, themeOf(testInfo.project.name), twoProjects);
    const home = page.locator("[data-home]");
    const topics = home.locator(".gwt-home__timeline > [data-home-topic]");
    await topics.nth(1).getByRole("button", { name: "Fix and continue" }).click();
    await expect(topics).toHaveCount(2);
    const sent = await page.evaluate(() => (window as any).__homeSent);
    expect(sent).toHaveLength(1);
    // Issue #7742: the answer is a queue operation of the decision's project.
    expect(sent[0]).toMatchObject({ kind: "home_answer_decision", project_key: beta.project_key,
      decision_id: "d-mid", answer: "1. Fix and continue" });
    // The question stays where it was asked, with the answer (FR-059).
    const answered = home.locator("[data-home-answered]");
    await expect(answered).toContainText("Fix the mapping and continue the import?");
    await expect(answered).toContainText("Answered: Fix and continue");
    await expect(answered.getByRole("button", { name: /Take back the answer/ })).toBeVisible();
    await expect(home.locator("[data-home-waitjump]")).toHaveText("2 decisions need you");
    await expect(page.locator('[data-destination="tab-projects"] .app-head__count')).toHaveText("2");

    // A free-form reply goes through the one composer, to the topic it names.
    await topics.nth(0).getByRole("button", { name: "Reply to this topic" }).click();
    const draft = home.getByRole("textbox", { name: "Message to the Project Manager" });
    await expect(draft).toBeFocused();
    await expect(home.locator("[data-home-replychip]")).toContainText("Approve the plan for the refresh?");
    await draft.fill("Start it, but keep the old screen for a week");
    await draft.press("Enter");
    await expect(topics).toHaveCount(1);
    await expect(draft).toHaveValue("");
    await expect(home.locator("[data-home-replychip]")).toHaveCount(0);
    const replies = await page.evaluate(() => (window as any).__homeSent);
    expect(replies[1]).toMatchObject({ kind: "home_answer_decision", project_key: alpha.project_key,
      decision_id: "d-old", answer: "Start it, but keep the old screen for a week" });

    // Decide later is not an answer: the decision keeps waiting and counting,
    // and the header shows the same count (AC-4).
    await topics.nth(0).getByRole("button", { name: "Decide later" }).click();
    await expect(topics.nth(0).getByRole("status")).toHaveText("Kept waiting. Nothing was decided.");
    await expect(home.locator("[data-home-waitjump]")).toHaveText("1 decision needs you");
    await expect(page.locator('[data-destination="tab-projects"] .app-head__count')).toHaveText("1");
    const deferred = await page.evaluate(() => (window as any).__homeSent);
    expect(deferred).toHaveLength(3);
    expect(deferred[2]).toMatchObject({ kind: "home_defer_decision", project_key: alpha.project_key, decision_id: "d-new" });

    // Put off, it is one line until it is wanted (FR-058).
    await expect(topics.nth(0).locator("[data-home-option]")).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("home-answered.png"), fullPage: true });
    await topics.nth(0).getByRole("button", { name: "Answer now" }).click();
    await expect(topics.nth(0).locator("[data-home-option]")).toHaveCount(2);
    expect(errors).toEqual([]);
  });

  test("a decision is answered in words while the project's PM is stopped", async ({ page }, info) => {
    const errors = collectBrowserErrors(page);
    await openHome(page, themeOf(info.project.name), { ...twoProjects,
      conversation: twoProjects.conversation.map(project => ({ ...project, pm_available: project.project_key !== alpha.project_key })) });
    const home = page.locator("[data-home]");
    const topics = home.locator(".gwt-home__timeline > [data-home-topic]");
    await topics.filter({ hasText: "Approve the plan for the refresh?" }).getByRole("button", { name: "Reply to this topic" }).click();
    await home.getByRole("textbox", { name: "Message to the Project Manager" }).fill("Start it on Monday");
    await expect(home.locator(".gwt-home__composer-status")).not.toContainText("No Project Manager");
    await expect(home.locator("[data-home-send]")).toBeEnabled();
    await page.screenshot({ path: info.outputPath("home-answer-pm-stopped.png") });
    await home.locator("[data-home-send]").click();
    await expect(topics).toHaveCount(2);
    const sent = await page.evaluate(() => (window as any).__homeSent);
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ kind: "home_answer_decision", project_key: alpha.project_key,
      decision_id: "d-old", answer: "Start it on Monday" });
    expect(errors).toEqual([]);
  });

  test("AC-2: a new message names its project and one that is refused can go again", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await openHome(page, themeOf(testInfo.project.name), { ...twoProjects, refuse: [alpha.project_key] });
    const home = page.locator("[data-home]");
    const draft = home.getByRole("textbox", { name: "Message to the Project Manager" });
    const send = home.locator("[data-home-send]");
    await draft.fill("Move the nightly update to the evening");
    // Several projects are open: nothing is sent until one is named.
    await expect(send).toBeDisabled();
    await expect(home.locator(".gwt-home__composer-status")).toHaveText("Choose the project this is for, or name it with @Project name.");
    await draft.fill("@beta Move the nightly update to the evening");
    await expect(home.locator("[data-home-project]")).toHaveValue(beta.project_key);
    await send.click();
    const sentOf = (words: string) => home.locator("[data-home-sent]", { hasText: words });
    await expect(sentOf("nightly update").locator("[data-home-mark=arrived]")).toBeVisible();
    await expect(sentOf("nightly update")).toBeInViewport();
    await expect(draft).toHaveValue("");
    await home.locator("[data-home-project]").selectOption(alpha.project_key);
    await draft.fill("And tell me when it is done");
    await send.click();
    const refused = sentOf("And tell me when it is done");
    await expect(refused.getByRole("alert")).toHaveText("Not sent. No Project Manager is running for this project.");
    await expect(refused.getByRole("button", { name: "Send again" })).toBeInViewport();
    await home.screenshot({ path: testInfo.outputPath("home-not-sent.png") });
    await refused.getByRole("button", { name: "Edit" }).click();
    await expect(draft).toHaveValue("And tell me when it is done");
    await expect(refused).toHaveCount(0);
    const sent = await page.evaluate(() => (window as any).__homeSent.map((message: any) => message.project_key));
    expect(sent).toEqual([beta.project_key, alpha.project_key]);
    expect(errors).toEqual([]);
  });

  for (const width of [1440, 390]) {
    test(`Issue #7844 Home shows once that the PM is at work at ${width}px`, async ({ page }, info) => {
      await page.setViewportSize({ width, height: 900 });
      const errors = collectBrowserErrors(page);
      const project = { project_key: alpha.project_key, title: "Alpha", pm_available: true,
        decisions: [decision("older", 5, "Older decision", ["Approve", "Defer"])] };
      const theme = themeOf(info.project.name);
      await page.clock.install();
      await openHome(page, theme, { projects: [alpha], conversation: [project], holdSend: true });
      const home = page.locator("[data-home]");
      const log = home.getByRole("log");
      const typing = log.locator("[data-home-replying]");
      const draft = home.getByRole("textbox", { name: "Message to the Project Manager" });
      const markOf = (words: string) => home.locator("[data-home-sent]", { hasText: words }).locator("[data-home-mark]");
      // What gwt says of this project from now on.
      async function now(change: object) {
        await page.evaluate(project => (window as any).__homeProjects([project]), { ...project, ...change });
        await page.clock.runFor(5000);
      }
      async function send(body: string) {
        await draft.fill(body);
        await home.locator("[data-home-send]").click();
        await expect(draft).toHaveValue("");
        await expect(markOf(body)).toHaveAttribute("data-home-mark", "sending");
        await expect(markOf(body)).toBeInViewport();
      }
      const receipt = (ok: boolean) => page.evaluate(ok => {
        const win = window as any;
        win.__homeEvent({ kind: "pane_send_result", ok, request_id: win.__homeSent.at(-1).request_id });
      }, ok);
      const names = () => page.evaluate(() => (window as any).__homeSent.map((message: any) => message.name));
      await send("What is next?");
      await receipt(true);
      await expect(markOf("What is next?")).toHaveAttribute("data-home-mark", "arrived");
      await expect(typing, "it is not said to be at work before it is").toHaveCount(0);
      await send("And after that?");
      await receipt(true);
      await expect(markOf("And after that?")).toHaveAttribute("data-home-mark", "arrived");
      const [first, second] = await names();
      const sent = [{ id: first, text: "What is next?", at: new Date().toISOString(), state: "arrived" }, { id: second, text: "And after that?", at: new Date().toISOString(), state: "arrived" }];
      await now({ pm_working: true, sent });
      await expect(typing, "one however many wait").toHaveCount(1);
      await expect(typing).toHaveAttribute("aria-label", "Still at work. It reads your message next.");
      await expect(typing.locator(".gwt-home__dots i")).toHaveCount(3);
      await expect(typing).toBeInViewport();
      await expect(log.locator(":scope > :last-child")).toHaveAttribute("data-home-replying", "");
      expect(await typing.locator("i").first().evaluate(dot => dot.getAnimations().map(animation => animation.playState))).toEqual(["running"]);
      await page.emulateMedia({ reducedMotion: "reduce" });
      expect(await typing.locator("i").first().evaluate(dot => getComputedStyle(dot).animationName), "less movement, and still a sign").toBe("gwt-home-dots-fade");
      await page.emulateMedia({ reducedMotion: null });
      const screenshot = info.outputPath(`reply-waiting-${theme}-${width}.png`);
      await home.screenshot({ path: screenshot });
      await info.attach("PM at work", { path: screenshot, contentType: "image/png" });
      const conversation = { availability: "ready", messages: [{ id: "u1", role: "user", text: "What is next?" }] };
      await now({ pm_working: true, sent: sent.slice(1), names: { u1: first }, conversation });
      await expect(log.locator(".gwt-home__msg--me", { hasText: "What is next?" }).locator("[data-home-mark]")).toHaveText("Read");
      await now({ sent: sent.slice(1), names: { u1: first }, conversation: {
        ...conversation, messages: [...conversation.messages, { id: "a1", role: "assistant", text: "Check the queue." }],
      } });
      await expect(log.getByText("Check the queue.")).toBeVisible();
      await expect(typing).toHaveCount(0);
      expect(errors).toEqual([]);
    });
  }

  test("AC-3: with no project the PM guides to the ways of adding one", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    await openHome(page, themeOf(testInfo.project.name), { projects: [], conversation: [] });
    const home = page.locator("[data-home]");
    await expect(home.locator("[data-home-greeting]")).toContainText("There are no projects yet");
    await expect(home.getByRole("button", { name: /Import from GitHub/ })).toBeVisible();
    await expect(home.getByRole("button", { name: /Open a folder/ })).toBeVisible();
    await expect(home.getByRole("button", { name: /Clone from a URL/ })).toBeVisible();
    await expect(home.locator("[data-home-waitjump]")).toBeDisabled();
    await expect(home.locator("[data-home-send]")).toBeDisabled();
    await page.screenshot({ path: testInfo.outputPath("home-empty.png"), fullPage: true });
    await home.getByRole("button", { name: /Clone from a URL/ }).click();
    const open = page.locator("[data-open-project]");
    await expect(open).toBeVisible();
    await expect(open.locator('[data-open-source="url"]')).toHaveAttribute("aria-pressed", "true");
    expect(errors).toEqual([]);
  });

  test("AC-3: twenty projects stay one conversation and Projects is one step away", async ({ page }, testInfo) => {
    const errors = collectBrowserErrors(page);
    const many = Array.from({ length: 20 }, (_, index) => project(index + 1, `Project ${index + 1}`));
    await openHome(page, themeOf(testInfo.project.name), {
      projects: many,
      conversation: many.map((entry, index) => ({
        project_key: entry.project_key, title: entry.title, pm_available: true,
        decisions: index === 7 ? [decision("d-1", 5, "Ship it?", ["Ship", "Hold"])] : [],
      })),
    });
    const home = page.locator("[data-home]");
    await expect(home.locator(".gwt-home__timeline > [data-home-topic]")).toHaveCount(1);
    await expect(home.locator(".gwt-home__meta").filter({ hasText: "Needs you" })).toContainText("Project 8");
    await expect(home.locator("a[href^='/p/']")).toHaveCount(0);
    await expect(home.locator("[data-home-project] option")).toHaveCount(21);
    // No sideways scroll at phone width (design item 247).
    await page.setViewportSize({ width: 390, height: 780 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    await expect(home.locator(".gwt-home__composer")).toBeInViewport();
    await page.setViewportSize({ width: 1280, height: 720 });

    await chooseInNavigation(page, '[data-destination="projects"]');
    const projects = page.locator("[data-hub-projects]");
    await expect(projects).toBeVisible();
    await expect(home).toBeHidden();
    await expect(page.locator('[data-destination="projects"]')).toHaveAttribute("aria-current", "page");
    await expect(projects.locator('[data-hub-list="open"] a.gwt-hub__project')).toHaveCount(20);
    await projects.getByRole("searchbox", { name: "Search projects" }).fill("project 2");
    await expect(projects.locator('[data-hub-list="open"] a.gwt-hub__project')).toHaveText(["Project 2", "Project 20"]);
    await expect(projects.locator('[data-hub-list="open"] a.gwt-hub__project').first()).toHaveAttribute("href", `/p/${key(2)}`);
    await page.screenshot({ path: testInfo.outputPath("projects.png"), fullPage: true });
    await chooseInNavigation(page, '[data-destination="pm"]');
    await expect(home).toBeVisible();
    await expect(projects).toBeHidden();
    expect(errors).toEqual([]);
  });
});

for (const width of [1440, 390]) {
  test(`Issue #7848 Home sends attachments at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 900 });
    const errors = collectBrowserErrors(page);
    const theme = themeOf(info.project.name);
    const project = { project_key: alpha.project_key, title: alpha.title, pm_available: true, decisions: [] };
    await openHome(page, theme, { projects: [alpha], conversation: [project] }, async () => {
      if (!process.env.GWT_PLAYWRIGHT_BASE_URL) {
        await page.route("**/internal/attachment-upload-token", route => route.fulfill({ json: { token: "test-token" } }));
        await page.route("**/internal/attachments/upload?*", route => {
          const query = new URL(route.request().url()).searchParams;
          return route.fulfill({ json: { upload_id: randomUUID(), filename: query.get("filename"),
            mime_type: query.get("mime_type"), size: Number(query.get("size")) } });
        });
      }
    });
    const home = page.locator("[data-home]");
    const draft = home.getByRole("textbox", { name: "Message to the Project Manager" });
    await expect(home.getByRole("button", { name: "Attach files" })).toBeVisible();
    const choosing = page.waitForEvent("filechooser");
    await home.getByRole("button", { name: "Attach files" }).click();
    await (await choosing).setFiles([
      { name: "brief.txt", mimeType: "text/plain", buffer: Buffer.from("Read this") },
      { name: "remove.txt", mimeType: "text/plain", buffer: Buffer.from("Remove this") },
    ]);
    await draft.evaluate(node => {
      const transfer = new DataTransfer();
      transfer.items.add(new File(["Dropped"], "notes.txt", { type: "text/plain" }));
      node.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: transfer }));
    });
    await draft.evaluate((node, bytes) => {
      const transfer = new DataTransfer();
      transfer.items.add(new File([new Uint8Array(bytes)], "clipboard.png", { type: "image/png" }));
      node.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: transfer }));
    }, [...onePixel]);
    const list = home.getByRole("list", { name: "Files to send" });
    await expect(list.getByRole("listitem")).toHaveCount(4);
    await list.getByRole("button", { name: "Remove remove.txt" }).click();
    await expect(list.getByRole("listitem")).toHaveCount(3);
    await draft.fill("Please review these attachments.");
    await home.locator("[data-home-send]").click();
    const sent = home.locator("[data-home-sent]");
    await expect(sent).toContainText("Please review these attachments.");
    await expect(sent.getByText("brief.txt")).toBeVisible();
    await expect(sent.getByText("notes.txt")).toBeVisible();
    const preview = sent.locator('[data-picture="clipboard.png"] img');
    await expect(preview).toBeVisible();
    await expect.poll(() => preview.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(1);
    await expect(list).toHaveCount(0);
    const sentEvents = await page.evaluate(() => (window as any).__homeSent);
    expect(sentEvents).toHaveLength(1);
    expect(sentEvents[0].text).toBe("Please review these attachments.\r");
    expect(sentEvents[0].attachments.map((file: any) => file.filename)).toEqual(["brief.txt", "notes.txt", "clipboard.png"]);
    const paths = sentEvents[0].attachments.map((file: any) =>
      `".gwt/drop-files/${file.upload_id.replaceAll("-", "")}-${file.filename}"`);
    await page.evaluate(project => (window as any).__homeProjects([project]), {
      ...project, names: { "native-user": sentEvents[0].name }, conversation: { availability: "ready", messages: [{
        id: "native-user", role: "user",
        text: `Please review these attachments.\n\nFiles: [${paths.join(", ")}]`,
      }] },
    });
    await expect(sent).toHaveCount(0, { timeout: 10000 });
    const native = home.getByRole("list", { name: "Attachments", exact: true });
    const picture = home.getByRole("button", { name: "See clipboard.png large" });
    await expect(picture).toBeVisible();
    await expect(native.getByText("brief.txt")).toBeVisible();
    const screenshot = info.outputPath(`pm-attachments-${theme}-${width}.png`);
    await home.screenshot({ path: screenshot });
    await info.attach("PM chat attachments", { path: screenshot, contentType: "image/png" });
    // FR-063 (AC-064).
    await picture.click();
    const viewer = page.getByRole("dialog", { name: "clipboard.png" });
    await expect(viewer.getByRole("img")).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`pm-picture-${theme}-${width}.png`) });
    await page.keyboard.press("Escape");
    await expect(viewer).toHaveCount(0);
    await expect(picture).toBeFocused();
    // A file dropped on the words goes to the box as well (FR-054, AC-055).
    await home.locator(".gwt-home__msg").first().evaluate(node => {
      const transfer = new DataTransfer();
      transfer.items.add(new File(["Dropped"], "beside.txt", { type: "text/plain" }));
      node.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: transfer }));
      node.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: transfer }));
    });
    await expect(list.getByRole("listitem")).toHaveText(/beside\.txt/);
    expect(errors).toEqual([]);
  });
}

// Issue #8086 AC-1/AC-2/AC-4: two tabs of one gwt. The host projects the
// owner's message into the native history every client reads, so the tab
// that did not send it shows both sides in order.
test("Issue #8086 two tabs show both sides of the PM conversation", async ({ context }, testInfo) => {
  const theme = themeOf(testInfo.project.name);
  const text = "Ship the nightly fix";
  const pm = { name: "Ozawa Hino", avatar: { kind: "preset" as const, preset_id: "fox" } };
  const history = (owner: boolean) => [
    { id: "pm-1", role: "assistant", text: "Working on the queue.", timestamp: "2026-11-28T06:00:00.000Z" },
    ...(owner ? [
      { id: "owner-1", role: "user", text, timestamp: "2026-11-28T06:01:00.000Z" },
      { id: "pm-2", role: "assistant", text: "Shipping it now.", timestamp: "2026-11-28T06:02:00.000Z" },
    ] : []),
  ];
  const backend = (owner: boolean): Backend => ({ projects: [alpha], pm, conversation: [{
    project_key: alpha.project_key, title: alpha.title, pm_available: true, decisions: [],
    conversation: { availability: "ready", messages: history(owner) },
  }] });
  const sender = await context.newPage();
  const other = await context.newPage();
  const errors = [...[sender, other].map(collectBrowserErrors)];
  await openHome(sender, theme, backend(false));
  await openHome(other, theme, backend(false));

  const composer = sender.locator("[data-home]").getByRole("textbox", { name: "Message to the Project Manager" });
  await composer.fill(text);
  await composer.press("Enter");
  await expect(sender.locator("[data-home-sent]")).toContainText(text);
  // The host now holds the message in the native history both tabs read.
  const [{ name }] = await sender.evaluate(() => (window as any).__homeSent);
  for (const page of [sender, other]) {
    await page.evaluate(projects => (window as any).__homeProjects(projects), backend(true).conversation.map(project => ({ ...project, names: { "owner-1": name } })));
  }
  for (const page of [sender, other]) {
    const log = page.locator("[data-home]").getByRole("log");
    const entries = log.locator(":scope > article:not([data-home-greeting])");
    // Home reads again every 5 seconds; wait for the native turn to arrive.
    await expect(log.getByText("Shipping it now.")).toBeVisible({ timeout: 15_000 });
    await expect(entries).toHaveCount(3);
    await expect(entries.nth(0)).toContainText("Working on the queue.");
    await expect(entries.nth(1)).toContainText(new RegExp(`You.*to Alpha.*${text}`));
    await expect(entries.nth(2)).toContainText("Shipping it now.");
    await expect(page.locator("[data-home-sent]")).toHaveCount(0);
  }
  await other.screenshot({ path: testInfo.outputPath(`home-two-tabs-${theme}.png`) });
  expect(errors.flat()).toEqual([]);
});

test("Issue #8694 unnamed projects hide the key while decisions reach the right project", async ({ page }, info) => {
  const errors = collectBrowserErrors(page);
  await openHome(page, themeOf(info.project.name), {
    projects: [{ ...alpha, title: "" }, beta],
    conversation: [{ ...twoProjects.conversation[0], title: alpha.project_key }, twoProjects.conversation[1]],
  });
  const home = page.locator("[data-home]");
  const topic = home.locator("[data-home-topic]").filter({ hasText: "Approve the plan for the refresh?" });
  await expect(topic).toBeVisible();
  await expect(topic).toContainText("Untitled project");
  await expect(home).not.toContainText(alpha.project_key);
  const draft = home.getByRole("textbox", { name: "Message to the Project Manager" });
  const label = await home.locator("[data-home-project] option").filter({ hasText: "Untitled project" }).innerText();
  await draft.fill(`@${label} Check this`);
  await expect(home.locator("[data-home-send]")).toBeDisabled();
  await draft.clear();
  await topic.locator('[data-home-option="0"]').click();
  await expect.poll(() => page.evaluate(() => (window as any).__homeSent.find((m: any) => m.kind === "home_answer_decision")?.project_key)).toBe(alpha.project_key);
  expect(errors).toEqual([]);
});

test("#8354 Home displays the PM's Markdown and the user's original text", async ({ page }, info) => {
  const text = "- **Ready**";
  const messages = [
    { id: "u", role: "user", text },
    { id: "a", role: "assistant", text, text_tree: [
      { type: "list", ordered: false, items: [{ children: [{ type: "paragraph", children: [
        { type: "strong", children: [{ type: "text", text: "Ready" }] },
      ] }] }] },
    ] },
  ];
  await openHome(page, themeOf(info.project.name), { projects: [alpha], conversation: [{
    project_key: alpha.project_key, title: alpha.title, pm_available: true, decisions: [],
    conversation: { availability: "ready", messages },
  }] });
  await expect(page.locator(".gwt-home__msg--me")).toContainText(text);
  await expect(page.locator(".gwt-home__msg--pm li strong")).toHaveText("Ready");
  await page.screenshot({ path: info.outputPath("home-markdown.png") });
});
