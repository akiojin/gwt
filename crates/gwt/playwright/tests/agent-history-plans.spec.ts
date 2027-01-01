import { expect, test, type Page } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { historyRow } from "./_helpers/agent-history";
import { chooseInNavigation } from "./_helpers/navigation";

// Issue #7649 (SPEC #7007 T-031): the history of the work in a project.
//
// Drives the embedded frontend against a WebSocket stub that answers the
// roster and assignment plan reads.
//   - AC-1: one row for each time a tool worked here, the Project Manager's
//     included, with its task, tool, model, time and result
//   - AC-2: what comes next for work that runs is the assignment plan that was read
//   - an agent has no name and no face here (work-slots FR-003, FR-020)
const errors = new WeakMap<Page, string[]>();

test.describe("Agent history", () => {
  // Times follow the reader's own clock, so the reader's timezone is fixed here.
  test.use({ timezoneId: "UTC" });

  test.use({ deviceScaleFactor: 1, viewport: { width: 1440, height: 900 } });
  test.beforeEach(async ({ page }, info) => {
    const captured: string[] = [];
    errors.set(page, captured);
    page.on("pageerror", error => captured.push(error.message));
    page.on("console", message => { if (message.type() === "error") captured.push(message.text()); });
    await page.addInitScript(theme => localStorage.setItem("gwt:ui:theme", theme),
      info.project.name.includes("light") ? "light" : "dark");
    await installEmbeddedRoutes(page);
    await installRosterBackend(page);
    await page.goto(APP_URL);
  });
  test.afterEach(async ({ page }, info) => {
    await expect(page.locator("html")).toHaveAttribute("data-theme",
      info.project.name.includes("light") ? "light" : "dark");
    expect(errors.get(page), "zero console/page errors").toEqual([]);
  });

  const rail = (page: Page) => page.locator('.project-screens [data-surface="agents"]');
  const surface = (page: Page) => page.locator(".split-pane .agents-surface");

  const row = (page: Page, session: string) => historyRow(surface(page), session);
  const told = (page: Page, session: string) => row(page, session).locator(".agent-history__task, .agent-history__tool, .agent-history__period, .agent-history__result");

  test("AC-1/AC-2: the rail's Agent history tells each session by its task, newest first, with what comes next", async ({ page }) => {
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    await expect(surface(page).locator("h2")).toHaveText("Agent history");
    await expect(rail(page)).toHaveText("Agent history");
    await expect(page.locator(".project-screens [data-surface=pm], #op-pm-settings-button")).toHaveCount(0);
    await expect(surface(page).locator("input, select, table, img, [role=tab]")).toHaveCount(0);
    await expect(rail(page)).toHaveAttribute("aria-current", "page");
    await expect(page.locator('[data-destination="agents"]')).toHaveCount(0);

    const rows = surface(page).getByRole("list", { name: "Agent history" }).locator(".agent-history__row");
    await expect(rows).toHaveCount(5);
    expect(await rows.evaluateAll(nodes => nodes.map(node => (node as HTMLElement).dataset.sessionId!.split(":")[0])))
      .toEqual(["s1", "pm-1", "s0", "moved", "gone"]);
    await expect(told(page, "s1")).toHaveText(
      ["#7048 Shared state model", "Implementation · Codex · gpt-6.2", "Since 2026-11-20 10:00", "Working"]);
    // A model saved on the tool's environment is not the session's own
    // (Issue #4777 AC-HIST1), and it is never a dash.
    await expect(told(page, "pm-1")).toHaveText(
      ["Project Manager", "Claude Code · Tool default", "Started 2026-11-20 09:00", "Not running now"]);
    await expect(told(page, "s0")).toHaveText(
      ["#7047", "Implementation · Codex · Tool default", "2026-11-19 10:00 – 2026-11-19 12:00", "Stopped"]);
    await expect(told(page, "gone")).toHaveText(
      ["#7001 Read the queue", "Implementation · Codex · Tool default", "Started 2026-11-17 10:00", "Stopped"]);
    await expect(surface(page).getByText("3 older records are kept on this computer and not listed here.")).toBeVisible();

    // A name from an old record stands in the details of its row, and only there.
    const outside = surface(page).locator(".agent-history__row > :not(.agent-history__details)");
    for (const name of ["Sample One", "Sample Two"]) await expect(outside.filter({ hasText: name })).toHaveCount(0);
    await expect(surface(page)).not.toContainText("Sample Three");
    await expect(row(page, "s0").locator(".agent-history__details")).toBeHidden();
    await row(page, "s0").locator('[data-action="details"]').click();
    await expect(row(page, "s0").locator(".agent-history__details dt")).toHaveText(["Tool and account", "Thinking", "Name in the old record"]);
    await expect(row(page, "s0").locator(".agent-history__details dd")).toHaveText(["Codex (not one of this project's tools)", "Tool default", "Sample One"]);

    await row(page, "s1").locator('[data-action="details"]').click();
    await expect(row(page, "s1").locator(".agent-history__details dd").first()).toHaveText("Codex pool");
    const next = row(page, "s1").locator(".agent-history__next li");
    await expect(next.locator("strong")).toHaveText(["#5561", "#5562"]);
    await expect(next.locator("span")).toHaveText(["Queue order", "Assigned by you"]);
    await expect(surface(page).locator(".agent-history__next")).toHaveCount(1);
    // A changed plan replaces the list.
    await page.evaluate(() => window.__emitSchedule([{ agent_member_id: "m1", issues: [{ issue_number: 7016, reason: "same_spec_continuation" }], empty_reason: null }]));
    await expect(next.locator("strong")).toHaveText(["#7016"]);
    await expect(next.locator("span")).toHaveText(["Same SPEC continuation"]);
  });

  // work-slots FR-002: of the agents only the Project Manager has a name and an icon.
  test("the Project Manager's row shows the name and the icon it was given", async ({ page }, info) => {
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    await page.evaluate(() => window.__emit({ kind: "side_list", full: true, removed: [], projects: [], tasks: [], pm: null, pm_look: { name: "Test Pilot", drawing: "fox" } }));
    await expect(told(page, "pm-1").first()).toHaveText("🦊Test Pilot (Alpha PM)");
    await expect(surface(page).locator(".gwt-home__face")).toHaveCount(1);
    const size = () => surface(page).locator(".gwt-home__face").evaluate(face => [face.offsetWidth, face.offsetHeight]);
    expect(await size()).toEqual([22, 22]);
    await page.screenshot({ path: info.outputPath("history-pm-chosen.png") });
    await page.evaluate(() => window.__emit({ kind: "side_list", full: true, removed: [], projects: [], tasks: [], pm: null, pm_look: { name: "" } }));
    await expect(told(page, "pm-1").first()).toHaveText("Project Manager");
    await expect(surface(page).locator('.gwt-home__face .site-person[data-trade="foreman"]')).toBeVisible();
    expect(await size(), "the row keeps its height").toEqual([22, 22]);
    await row(page, "s0").locator('[data-action="details"]').click();
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await page.screenshot({ path: info.outputPath(`history-pm-${width}.png`) });
    }
  });

  // Issue #4777 AC-HO1/AC-HO2.
  test("the history names its project and repository, and separates another repository's issues", async ({ page }, info) => {
    await chooseInNavigation(page, '.project-screens [data-surface="agents"]');
    const scope = surface(page).locator("[data-history-scope]");
    await expect(scope).toHaveText("Project Alpha · acme/alpha");
    const earlier = row(page, "moved").locator(".agent-history__task");
    await expect(earlier).toHaveText("#7048 (another repository) Earlier model");
    await expect(earlier.getByRole("button")).toHaveCount(0);
    await expect(row(page, "s1").getByRole("button", { name: "#7048 Shared state model" })).toBeVisible();
    await page.screenshot({ path: info.outputPath("history-scope.png") });
    for (const width of [1440, 400]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(scope).toBeVisible();
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      const box = await scope.boundingBox();
      expect(box!.x + box!.width).toBeLessThanOrEqual(width);
    }
    await page.screenshot({ path: info.outputPath("history-scope-400.png") });
  });
});

async function installRosterBackend(page: Page) {
  await page.addInitScript(projectKey => {
    const session = (session_id, role, provider, started_at, extra = {}) => ({
      session_id, role, provider, name: "Sample One", model: null, reasoning: null, environment: null, environment_model: null,
      issue_number: null, title: null, result: "Stopped", started_at, ended_at: null, ...extra,
    });
    const member = (agent_member_id, name, extra = {}) => ({
      agent_member_id, agent_id: "codex", name, enabled: true, pm_eligible: false, created_at: "2026-11-01T00:00:00Z",
      assignment: null, provider: "codex", model: null, active_assignments: [], saved_manual_profile: null,
      saved_manual_revision: null, history: [], issue_count: 0, landed_count: null, active_seconds: null, tokens: null, ...extra,
    });
    const roster = {
      project_key: projectKey, revision: 3, revision_decimal: "3", capacity: 2, total_enabled: 3, recommended_capacity: 6,
      project_name: "Alpha", repository: "acme/alpha",
      past_contributors: [{ session_id: "s1", name: "Sample One", kind: "implementation", issue_numbers: [7048], other_repository_issue_numbers: [7048],
        first_posted_at: "2026-11-18T10:00:00Z", last_posted_at: "2026-11-20T10:00:00Z", post_count: 2 }], past_complete: true, by_session: {}, error: null,
      earlier_history: [session("gone", "implementation", "codex", "2026-11-17T10:00:00Z", { issue_number: 7001, title: "Read the queue" })], earlier_unlisted: 3,
      members: [
        member("pm", "Sample Two", { agent_id: "claude", provider: "claude", pm_eligible: true, pm_project_key: projectKey, history: [
          session("pm-1", "pm", "claude", "2026-11-20T09:00:00Z", { name: "Sample Two", environment: "Claude pool", environment_model: "claude-opus", result: "Running" }),
        ] }),
        member("m1", "Sample One", { history: [
          session("s1", "implementation", "codex", "2026-11-20T10:00:00Z", { model: "gpt-6.2", reasoning: "high", environment: "Codex pool",
            issue_number: 7048, title: "Shared state model", result: "WaitingInput" }),
          session("s0", "implementation", "codex", "2026-11-19T10:00:00Z", { issue_number: 7047, ended_at: "2026-11-19T12:00:00Z" }),
          session("moved", "implementation", "codex", "2026-11-18T10:00:00Z", { issue_number: 7048, title: "Earlier model", other_repository: true }),
        ] }),
        member("m2", "Sample Three"),
      ],
    };
    let scheduleRevision = 7;
    const schedule = members => ({ kind: "agent_schedule", schedule: {
      project_key: projectKey, roster_revision: 3, queue_revision: "queue-v1:one", schedule_revision: scheduleRevision++, members,
    } });
    let plan = [
      { agent_member_id: "m1", issues: [{ issue_number: 5561, reason: "queue_order" }, { issue_number: 5562, reason: "assigned_by_you" }], empty_reason: null },
      { agent_member_id: "m2", issues: [{ issue_number: 7016, reason: "same_spec_continuation" }], empty_reason: null },
    ];
    let socketRef = null;

    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      constructor(url) {
        super();
        this.url = url;
        this.readyState = FixtureWebSocket.CONNECTING;
        socketRef = this;
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
          this.emit({ kind: "workspace_state", workspace: {
            app_version: "playwright",
            tabs: [{ id: "tab-1", title: "History Fixture", project_root: "/fixture", project_key: projectKey, kind: "git",
              workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [{ id: "agent-1", title: "Shared state model", preset: "agent", agent_id: "codex",
                session_id: "s1", agent_name: "Sample One", linked_issue_number: 7048, geometry: { x: 0, y: 0, width: 560, height: 340 }, geometry_revision: 0, z_index: 1,
                status: "running", minimized: false, maximized: false, pre_maximize_geometry: null, persist: true, purpose_title: null, dynamic_title: null, dynamic_title_detail: null }] } }],
            active_tab_id: "tab-1",
            recent_projects: [],
          } });
          this.emit({ kind: "local_agent_activity", activity: { project_key: projectKey, host_id: "fixture-host", observed_at: "2026-11-20T10:05:00Z",
            agents: [{ window_id: "agent-1", session_id: "s1", runtime_incarnation: 1, issue_number: 7048, is_pm: false }] } });
        }, 0);
      }

      send(data) {
        let message;
        try {
          message = JSON.parse(data);
        } catch {
          return;
        }
        if (message.kind === "agent_roster") this.emit({ kind: "agent_roster", request_id: message.request_id, roster });
        if (message.kind === "agent_schedule") this.emit(schedule(plan));
      }

      close() {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload) {
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })), 0);
      }
    }
    window.WebSocket = FixtureWebSocket;
    window.__emit = event => socketRef.emit(event);
    window.__emitSchedule = members => { plan = members; socketRef.emit(schedule(plan)); };
  }, APP_PROJECT_KEY);
}
