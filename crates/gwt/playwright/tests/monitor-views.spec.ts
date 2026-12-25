/* Whole mock, Monitor and an open session (agent-windows-tabs-split AC-121 to
 * AC-133): the views, why nothing starts, and the session header, at the
 * four widths the mock was agreed at. The WebSocket boundary is stubbed. */
import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { openWorks } from "./_helpers/works-entry";

const monitor = (page: Page) => page.locator(".works-surface:not(.works-surface--preview)");

async function installBackend(page: Page) {
  await page.addInitScript(({ projectKey }) => {
    (window as any).__gwtPlaywrightTestBridge = true;
    const sent: any[] = [];
    (window as any).__monitorSent = sent;
    const agent = (id: string, number: number, status: string, overrides = {}) => ({
      id, title: id, preset: "codex", agent_id: "codex", agent_name: id === "agent-one" ? "Aster" : id === "agent-two" ? "Birch" : "Cedar",
      session_id: `s-${id}`, linked_issue_number: number, dynamic_title: `Work on issue ${number}`, status, persist: true,
      geometry: { x: 0, y: 0, width: 560, height: 340 }, geometry_revision: 0, z_index: 1, minimized: false, maximized: false,
      placement: { kind: "canvas" }, ...overrides,
    });
    const windows = [agent("agent-one", 4777, "running"), agent("agent-two", 4001, "waiting"), agent("agent-three", 4100, "error")];
    const live = windows.slice(0, 2).map((data, index) => ({ window_id: data.id, session_id: data.session_id,
      runtime_incarnation: index + 1, issue_number: data.linked_issue_number, is_pm: false }));
    const members = windows.map((data, index) => ({ agent_member_id: `m-${index}`, agent_id: "codex", name: data.agent_name,
      created_at: "2026-10-20T00:00:00Z", assignment: index < 2 ? { reservation_id: `r-${index}`, session_id: data.session_id, issue_number: data.linked_issue_number } : null,
      history: index === 0 ? [{ session_id: "s-earlier", issue_number: 4000, title: "Earlier work", result: "landed", started_at: "2026-10-20T00:00:00Z", ended_at: "2026-10-20T02:00:00Z" }] : [] }));
    const item = (number: number, state: string, extra = {}) => ({ issue: { number, title: `Issue ${number} with a title long enough to need shortening`, state: "open", labels: [] }, state, ...extra });
    const backoff = new Date(Date.now() + 20 * 60_000).toISOString();
    const opening = [
      { kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab", recent_projects: [], tabs: [{ id: "tab", title: "Monitor fixture",
        project_root: "/fixture", project_key: projectKey, kind: "git", workspace: { windows, viewport: { x: 0, y: 0, zoom: 1 } } }] } },
      { kind: "agent_roster", roster: { project_key: projectKey, revision: 3, revision_decimal: "3", members, capacity: 3, recommended_capacity: 3,
        past_complete: true, past_contributors: [], error: null, by_session: { "s-agent-two": { environment: "Codex on this machine", branch: "work/issue-4001", ahead_of_develop: 2, model: "fixture-model", provider: "Codex", elapsed_seconds: 1800, warning_count: 0 } } } },
      { kind: "active_work_projection", projection: { id: "fixture", active_works: [], local_agent_activity: { project_key: projectKey, host_id: "fixture-host",
        observed_at: "2026-10-24T23:59:30Z", agents: live } } },
      { kind: "issue_monitor_inbox", items: [item(4777, "launched"), item(4100, "launched"), item(4001, "needs_human", { error_message: "Version and date, or version and summary?" }),
        item(5002, "queued"), item(5003, "blocked_by_dependency", { dependency: { blocked_by: [{ number: 5002 }], cycle: false, bundle_with: [] } }),
        item(4950, "launch_failed", { error_message: "The agent window did not open" })] },
      { kind: "issue_monitor_status", status: { enabled: true, state: "active", queue_len: 2, active_count: 2, max_active_agents: 4, needs_human_count: 1,
        terminal_queue: [{ number: 5002, queued_at: "2026-12-24T00:00:00Z" }, { number: 5003, queued_at: "2026-12-24T00:00:00Z" }],
        github_budget: { core: { throttled: true, reason: "Secondary rate limit", backoff_until: backoff } } } },
    ];
    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
      readyState = 0;
      constructor(public readonly url: string) {
        super();
        setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); for (const event of opening) this.emit(event); }, 0);
      }
      send(raw: string) {
        const message = JSON.parse(raw); sent.push(message);
        if (message.kind === "agent_schedule" && message.action.kind === "read") this.emit({ kind: "agent_schedule", schedule: { project_key: projectKey,
          roster_revision: 3, queue_revision: "queue-1", schedule_revision: 1, members: members.map(member => ({ agent_member_id: member.agent_member_id, issues: [] })) } });
      }
      emit(payload: unknown) { setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })), 0); }
      close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
    }
    Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  }, { projectKey: APP_PROJECT_KEY });
}

test.describe("Monitor views", () => {
  test.beforeEach(async ({ page }, info) => {
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme), info.project.name.includes("light") ? "light" : "dark");
    await installEmbeddedRoutes(page);
    await installBackend(page);
  });

  for (const width of [1440, 1024, 390, 360]) {
    test(`the views and a session fit ${width}px`, async ({ page }, info) => {
      await page.setViewportSize({ width, height: 900 });
      await page.goto(APP_URL);
      await openWorks(page);
      const view = (name: string) => monitor(page).getByRole("group", { name: "Monitor view" }).getByRole("button", { name, exact: true });
      const check = async (name: string) => {
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), `${name}: page`).toBe(true);
        expect(await monitor(page).evaluate(node => [...node.querySelectorAll(".works-overview, .works-full")]
          .every(part => part.scrollWidth <= part.clientWidth + 1)), `${name}: Monitor`).toBe(true);
        expect(await monitor(page).evaluate(node => [...node.querySelectorAll(".works-split-pane > header button, .works-full-header > button, .works-full-step > button")]
          .filter(button => {
            if (!button.getClientRects().length) return false;
            const text = document.createRange(); text.selectNodeContents(button);
            return new Set([...text.getClientRects()].filter(line => line.width > 1).map(line => Math.round(line.top))).size > 1;
          }).map(button => button.textContent)), `${name}: button text on one line`).toEqual([]);
        if (width <= 600) {
          expect(await monitor(page).evaluate(node => [...node.querySelectorAll("button")].filter(button => button.getClientRects().length)
            .filter(button => { const box = button.getBoundingClientRect(); return box.width < 43.5 || box.height < 43.5; })
            .map(button => button.textContent)), `${name}: touch targets`).toEqual([]);
        }
        const shot = info.outputPath(`monitor-${name}-${width}.png`);
        await page.screenshot({ path: shot });
        await info.attach(`monitor-${name}-${width}`, { path: shot, contentType: "image/png" });
      };

      await expect(monitor(page).locator(".monitor-holds")).toContainText("GitHub limit reached");
      await expect(monitor(page).locator(".monitor-hold-resume")).toHaveText(/Reads continue at \d\d:\d\d\./);
      await expect(monitor(page).getByRole("region", { name: "Agents that ended" })).toContainText("Cedar");
      await expect(monitor(page).getByRole("region", { name: "Next to start" })).toContainText("Waits for #5002");
      const detail = monitor(page).locator(".works-detail");
      if (width === 1440) await expect(detail.locator('[data-fact="Execution environment"]')).toContainText("Codex on this machine");
      else await expect(detail).toBeHidden();
      await check("now");

      await view("Side by side").click();
      await expect(monitor(page).locator(".works-split-pane .xterm")).toHaveCount(width <= 600 ? 1 : 2);
      await check("side-by-side");
      await view("Agent history").click();
      await expect(monitor(page).locator(".monitor-history-card").first()).toContainText("Earlier work");
      await check("history");
      await expect(view("Results"), "no record to read yet").toHaveCount(0);

      await view("Now").click();
      await monitor(page).locator('.work-row[data-window-id="agent-two"] .work-open').click();
      await expect(monitor(page).locator(".works-full-question")).toContainText("version and summary");
      await monitor(page).locator('.works-full-header [data-action="details"]').click();
      await expect(monitor(page).locator('.works-full-details [data-fact="Branch"]')).toContainText("2 ahead of develop");
      // The controls stay on one line and the line about what runs is whole.
      expect(await monitor(page).locator(".works-full-header").evaluate(header => {
        const row = (selector: string) => { const box = header.querySelector(selector)!.getBoundingClientRect(); return box.top + box.height / 2; };
        const text = document.createRange(); text.selectNodeContents(header.querySelector(".works-full-state-line")!);
        return { sameLine: ["previous", "details"].every(action => Math.abs(row(`[data-action="${action}"]`) - row('[data-action="next"]')) < 3),
          stateLines: new Set([...text.getClientRects()].filter(line => line.width > 1).map(line => Math.round(line.top))).size };
      })).toEqual({ sameLine: true, stateLines: 1 });
      await check("session");
    });
  }

  test("stopping an issue's agent takes the issue out of the queue first", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(APP_URL);
    await openWorks(page);
    await monitor(page).locator('.work-row[data-window-id="agent-one"] .work-open').click();
    await monitor(page).locator('.works-full-header [data-action="stop"]').click();
    await expect(monitor(page).getByRole("checkbox", { name: /Take #4777 out of the queue/ })).toBeChecked();
    await monitor(page).locator('.works-full-header [data-action="stop-confirm"]').click();
    expect(await page.evaluate(() => (window as any).__monitorSent.filter((message: any) => ["stop_window", "issue_monitor_queue_remove"].includes(message.kind))))
      .toEqual([expect.objectContaining({ kind: "issue_monitor_queue_remove", issue_numbers: [4777] }), expect.objectContaining({ kind: "stop_window", id: "agent-one" })]);
  });
});
