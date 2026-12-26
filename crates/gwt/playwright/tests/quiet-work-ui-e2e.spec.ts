/* SPEC-2356 Phase 10 — Quiet Work UI E2E (embedded-routes).
 *
 * Drives the embedded frontend with a stubbed WebSocket so the new
 * Issue Other List+Detail surface and Release Notes modal chrome
 * can be exercised end-to-end without a live gwt backend.
 */
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes, APP_PROJECT_KEY } from "./_helpers/embedded-frontend";
import { liveGwtProjectUrl } from "./_helpers/live-gwt";

test.describe("Quiet Work UI surfaces (E2E)", () => {
  test.use({
    deviceScaleFactor: 1,
    viewport: { width: 1600, height: 1000 },
  });

  test("Issue Other renders the migrated List + Detail shell", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installBackend(page);
    await page.goto(APP_URL);
    await page.locator(".issue-other-summary").click();

    const overview = page.locator(".workspace-overview-root");
    await expect(overview).toBeVisible();
    await expect(page.locator(".workspace-overview-list-pane")).toBeVisible();
    await expect(page.locator(".workspace-overview-detail-pane")).toBeVisible();
    await expect(page.locator(".workspace-kanban-board")).toHaveCount(0);
    await expect(page.locator("[data-workspace-column]")).toHaveCount(0);

    const rows = page.locator(".workspace-overview-row[data-workspace-id]");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toHaveAttribute("aria-selected", "true");
    await expect(rows.nth(0)).toContainText("Quiet Work UI redesign");

    await rows.nth(1).click();
    await expect(rows.nth(1)).toHaveAttribute("aria-selected", "true");
    await expect(page.locator(".workspace-detail-title")).toHaveText(
      "Completed Workspace",
    );
  });

  test("Linked Work displays the Work PR link and state", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.on("console", (message) => {
      if (message.type() === "error") errors.push(message.text());
    });
    const liveUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installBackend(page);
    // Issue #4538: the live server serves the Project app at `/p/<key>`.
    await page.goto(liveUrl ? liveGwtProjectUrl(liveUrl, APP_PROJECT_KEY) : APP_URL);
    await page.locator(".issue-other-summary").click();

    const linkedWork = page.locator(".workspace-detail-section").filter({
      has: page.locator(".workspace-detail-section-title", { hasText: "Linked to" }),
    });
    const prLink = linkedWork.getByRole("link", { name: "PR #2856", exact: true });
    await expect(prLink).toBeVisible();
    await expect(prLink).toHaveAttribute("href", "https://github.com/akiojin/gwt/pull/2856");
    await expect(linkedWork).toContainText("open");
    expect(errors).toEqual([]);
  });

  test("Workspace detail renders Work → Session with the active conversation highlighted", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installBackend(page);
    await page.goto(APP_URL);
    await page.locator(".issue-other-summary").click();

    // Row 0 ("Quiet Work UI redesign") is auto-selected; its single Work keeps
    // multiple conversation records, but the UI renders the latest Session.
    const rows = page.locator(".workspace-overview-row[data-workspace-id]");
    await expect(rows.nth(0)).toHaveAttribute("aria-selected", "true");

    const sessions = page.locator(".workspace-detail-session");
    await expect(sessions).toHaveCount(1);

    const active = page.locator('.workspace-detail-session[data-active="true"]');
    await expect(active).toHaveCount(1);
    await expect(active).toContainText("conv-bbb");
    // The rendered latest Session is badged "Current".
    await expect(
      active.locator('.workspace-detail-session-badge[data-session-state="current"]'),
    ).toHaveText("Current");
    await expect(
      page.locator('.workspace-detail-session-badge[data-session-state="past"]'),
    ).toHaveCount(0);

    // Canonical nested Works lead with their purpose. The Session row remains
    // explicitly labelled so conversation history cannot be mistaken for a
    // second Work.
    const heading = page.locator(".workspace-detail-work-heading");
    await expect(heading).toHaveCount(1);
    await expect(heading).toHaveText(
      "Quiet Work UI redesign with a deliberately long task purpose that must not crowd actions",
    );
    await expect(sessions.first()).toContainText("Session");
    // Persistent data renders; never the stale "No assigned agents" placeholder.
    await expect(page.locator(".workspace-overview-detail-pane")).not.toContainText(
      "No assigned agents",
    );

    // The workspace detail now belongs to the Issues surface, under Other.
    await expect(page.locator(".issue-bridge-root .tasks-screen")).toHaveCount(1);
    // Producing continuation lives on the Work. A Session-level Resume
    // reopens the conversation with input enabled; producing authority is
    // recovered by the backend continuation coordinator when applicable.
    await expect(page.locator("[data-action='resume-workspace']")).toHaveCount(0);
    await expect(page.locator("[data-action='resume-work']")).toHaveCount(0);
    const continueWork = page.locator("[data-action='continue-work']");
    await expect(continueWork).toHaveCount(1);
    await expect(continueWork).toHaveAttribute("data-work-id", "work-quiet-ui");
    const sessionResume = page.locator("[data-action='resume-session']");
    await expect(sessionResume).toHaveCount(1);
    await expect(sessionResume).toHaveAttribute("data-session-id", "agent-current");
    await expect(sessionResume).toHaveAttribute(
      "data-agent-session-id",
      "conv-bbbb2222",
    );
    await expect(sessionResume).toHaveText("Open session");
  });

  test("Workspace detail exposes blocked execution recovery without replacing purpose", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installBackend(page);
    await page.goto(APP_URL);
    await page.locator(".issue-other-summary").click();

    await expect(page.locator(".workspace-detail-title")).toHaveText(
      "Quiet Work UI redesign",
    );
    const diagnosis = page.locator(
      '[data-section="execution-diagnosis"][data-severity="warning"]',
    );
    // gwt's own records are folded, and their heading says that one needs a look.
    const records = page.locator('details[data-section="records"]');
    await expect(records.locator("> summary")).toHaveText("gwt's records of this work · something needs a look");
    await expect(diagnosis).toBeHidden();
    await records.locator("> summary").click();
    await expect(diagnosis).toBeVisible();
    await expect(diagnosis).toHaveAttribute("aria-label", "Execution diagnosis");
    await expect(diagnosis).toContainText("Blocked");
    await expect(diagnosis).toContainText("Stale");
    await expect(diagnosis).toContainText("Verification evidence is stale");
    await expect(diagnosis).toContainText("Host status is temporarily unavailable");
    await expect(diagnosis.locator(".workspace-execution-severity")).toHaveText(
      "Warning",
    );
    await expect(diagnosis.locator(".workspace-execution-recovery-list")).toContainText(
      "verify.run",
    );
    await expect(diagnosis.locator(".workspace-execution-recovery-list")).toContainText(
      "execution.reopen",
    );
  });

  test("Work without Session history keeps Continue work and shows one Work-level guidance", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installBackend(page, "zero");
    await page.goto(APP_URL);
    await page.locator(".issue-other-summary").click();

    const group = page.locator(
      '.workspace-detail-work-group[data-work-id="work-quiet-ui"]',
    );
    await expect(group.locator("[data-action='continue-work']")).toHaveCount(1);
    await expect(group.locator(".workspace-detail-session")).toHaveCount(0);
    await expect(group.getByText("No session yet", { exact: true })).toHaveCount(0);
    await expect(group.locator(".workspace-detail-session-empty")).toHaveCount(0);

    const guidance = group.locator(".workspace-detail-session-guidance");
    await expect(guidance).toHaveCount(1);
    await expect(guidance).toHaveText(
      "No previous session to open. \"Continue work\" starts a new one.",
    );
  });

  test("Work with mixed Session history renders only real Sessions without empty guidance", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installBackend(page, "mixed");
    await page.goto(APP_URL);
    await page.locator(".issue-other-summary").click();

    const group = page.locator(
      '.workspace-detail-work-group[data-work-id="work-quiet-ui"]',
    );
    const sessions = group.locator(".workspace-detail-session");
    await expect(sessions).toHaveCount(1);
    await expect(sessions.first()).toContainText("conv-bbb");
    await expect(group.locator(".workspace-detail-session-empty")).toHaveCount(0);
    await expect(group.locator(".workspace-detail-session-guidance")).toHaveCount(0);
  });

  test("Task-first Work actions stay readable at large and default window sizes", async ({
    page,
  }) => {
    await installEmbeddedRoutes(page);
    await installBackend(page);
    await page.goto(APP_URL);
    await page.locator(".issue-other-summary").click();

    const surfaceWindow = page.locator('.workspace-window.surface-knowledge');
    const group = page.locator(
      '.workspace-detail-work-group[data-work-id="work-quiet-ui"]',
    );
    const diagnostics = page.locator('details[data-section="board-diagnostics"]');

    await expect(group.locator(".workspace-detail-session")).toHaveCount(1);
    await expect(group.locator(".workspace-detail-session-empty")).toHaveCount(0);
    await expect(diagnostics).not.toHaveAttribute("open", "");
    await expect(diagnostics.locator("summary")).toHaveText("Diagnostics (4)");
    const lifecycle = page.locator(".workspace-detail-section").filter({
      has: page.locator(".workspace-detail-section-title", { hasText: "History" }),
    });
    await expect(lifecycle).not.toContainText("board-event-raw-4");
    await page.locator('details[data-section="records"] > summary').click();
    await diagnostics.locator("summary").click();
    await expect(diagnostics).toContainText("board-event-raw-4");
    await diagnostics.locator("summary").click();

    for (const [width, height] of [[1280, 760], [720, 420]]) {
      await surfaceWindow.evaluate((node: HTMLElement, size) => {
        node.style.width = `${size.width}px`;
        node.style.height = `${size.height}px`;
      }, { width, height });
      await group.scrollIntoViewIfNeeded();

      const geometry = await group.evaluate((node: HTMLElement) => {
        const head = node.querySelector<HTMLElement>(".workspace-detail-work-head");
        const rail = node.querySelector<HTMLElement>(".workspace-detail-work-action-rail");
        const buttons = Array.from(
          rail?.querySelectorAll<HTMLElement>(".wizard-button") || [],
        );
        const headRect = head!.getBoundingClientRect();
        const railRect = rail!.getBoundingClientRect();
        const buttonRects = buttons.map((button) => button.getBoundingClientRect());
        const overlaps = buttonRects.some((left, index) =>
          buttonRects.slice(index + 1).some((right) =>
            left.left < right.right
              && left.right > right.left
              && left.top < right.bottom
              && left.bottom > right.top,
          ),
        );
        const root = node.closest<HTMLElement>(".workspace-overview-root")!;
        return {
          railBelowHead: railRect.top >= headRect.bottom - 1,
          overlaps,
          labelsStayOnOneLine: buttons.every(
            (button) => getComputedStyle(button).whiteSpace === "nowrap",
          ),
          noHorizontalOverflow: root.scrollWidth <= root.clientWidth,
        };
      });

      expect(geometry, `${width}x${height}`).toEqual({
        railBelowHead: true,
        overlaps: false,
        labelsStayOnOneLine: true,
        noHorizontalOverflow: true,
      });
    }
  });

  // Issue #3697 AC-7: the Work event producer emits pr_number / pr_url /
  // pr_state, but Linked Work printed the number as plain text and dropped the
  // URL, so the PR a Work is linked to was unreachable from the detail pane.
  test("Linked Work opens the PR the Work is linked to", async ({ page }) => {
    const pageErrors: string[] = [];
    page.on("pageerror", (error: Error) => pageErrors.push(String(error)));
    page.on("console", (message: any) => {
      if (message.type() === "error") pageErrors.push(message.text());
    });

    await installEmbeddedRoutes(page);
    await installBackend(page);
    await page.goto(APP_URL);
    await page.locator(".issue-other-summary").click();

    const linkedWork = page.locator(".workspace-detail-section").filter({
      has: page.locator(".workspace-detail-section-title", {
        hasText: "Linked to",
      }),
    });
    await expect(linkedWork).toBeVisible();

    const prLink = linkedWork.locator("a.workspace-pr-link");
    await expect(prLink).toHaveCount(1);
    await expect(prLink).toHaveText("PR #2856");
    await expect(prLink).toHaveAttribute(
      "href",
      "https://github.com/akiojin/gwt/pull/2856",
    );
    await expect(prLink).toHaveAttribute("target", "_blank");
    await expect(prLink).toHaveAttribute("rel", "noopener noreferrer");

    // The shared renderer carries the PR state, so the section states it once.
    await expect(linkedWork).toContainText("open");
    const stateOccurrences = await linkedWork.evaluate(
      (node: HTMLElement) => (node.textContent || "").match(/open/g)?.length ?? 0,
    );
    expect(stateOccurrences).toBe(1);

    // The link must inherit the theme's text color in both projects rather
    // than falling back to the user-agent blue.
    const linkPaint = await prLink.evaluate((node: HTMLElement) => {
      const style = getComputedStyle(node);
      const owner = getComputedStyle(node.closest<HTMLElement>("dd")!);
      return { color: style.color, ownerColor: owner.color };
    });
    expect(linkPaint.color).toBe(linkPaint.ownerColor);

    expect(pageErrors).toEqual([]);
  });

  test("Continue work sends opaque intent, ignores stale outcome, and settles on strong fallback", async ({
    page,
  }, testInfo) => {
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.on("console", (message) => {
      if (message.type() === "error") errors.push(message.text());
    });
    const liveUrl = process.env.GWT_PLAYWRIGHT_BASE_URL;
    if (!liveUrl) await installEmbeddedRoutes(page);
    await installBackend(page);
    await page.goto(liveUrl ? liveGwtProjectUrl(liveUrl, APP_PROJECT_KEY) : APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", testInfo.project.name.includes("light") ? "light" : "dark");
    await page.locator(".issue-other-summary").click();

    const button = page.locator("[data-action='continue-work']");
    await expect(button).toBeVisible();
    await button.click();
    await expect
      .poll(() =>
        page.evaluate(() => (window as any).__continueWorkMessages.length),
      )
      .toBe(1);
    const messages = await page.evaluate(
      () => (window as any).__continueWorkMessages,
    );
    expect(messages).toHaveLength(1);
    expect(Object.keys(messages[0]).sort()).toEqual([
      "kind",
      "operation_id",
      "work_id",
    ]);
    expect(messages[0].work_id).toBe("work-quiet-ui");
    await expect(button).toBeDisabled();
    await expect(button).toHaveText("Continuing...");

    await page.evaluate(() => {
      const original = (window as any).__continueWorkMessages[0];
      (window as any).__fixtureSocket.emit({
        kind: "continue_work_outcome",
        operation_id: "stale-operation",
        work_id: original.work_id,
        outcome: "continued_conversation",
        retryable: false,
      });
    });
    await expect(button).toBeDisabled();
    await expect(page.getByText("Work continued", { exact: true })).toHaveCount(0);

    const retryHint = await page.evaluate(() => {
      const original = (window as any).__continueWorkMessages[0];
      const message = `External workspace operation ${original.operation_id} is busy at /tmp/continuation.lock. Wait for the holder to release this OS lock, then retry the same operation ID. file lock contended; observed holder pid=unknown, holder_unknown_reason=file_absent (metadata may be stale)`;
      (window as any).__fixtureSocket.emit({
        kind: "continue_work_outcome",
        operation_id: original.operation_id,
        work_id: original.work_id,
        outcome: "failed",
        error_code: "continuation_reconciliation_required",
        message,
        retryable: true,
      });
      return message;
    });
    await expect(button).toBeEnabled();
    await expect(page.getByText(`${retryHint} You can try again.`, { exact: true })).toBeVisible();
    await button.click();
    await expect.poll(() => page.evaluate(() => (window as any).__continueWorkMessages.length)).toBe(2);
    const retried = await page.evaluate(() => (window as any).__continueWorkMessages[1]);
    expect(retried.operation_id).toBe(messages[0].operation_id);
    await expect(button).toBeDisabled();

    await page.evaluate(() => {
      const original = (window as any).__continueWorkMessages[0];
      (window as any).__fixtureSocket.emit({
        kind: "continue_work_outcome",
        operation_id: original.operation_id,
        work_id: original.work_id,
        outcome: "started_with_handoff",
        retryable: false,
      });
    });
    await expect(button).toBeEnabled();
    await expect(button).toHaveText("Continue work");
    await expect(page.getByText("Work continued", { exact: true })).toBeVisible();
    await expect(
      page.getByText(
        "The previous conversation was unavailable, so a new conversation started with handoff context.",
        { exact: true },
      ),
    ).toBeVisible();
    // A duplicate result must not settle again or overwrite the accepted notice.
    await page.clock.install();
    await page.evaluate(() => {
      const original = (window as any).__continueWorkMessages[0];
      (window as any).__fixtureSocket.emit({
        kind: "continue_work_outcome",
        operation_id: original.operation_id,
        work_id: original.work_id,
        outcome: "failed",
        message: "Duplicate outcome must be ignored",
        retryable: false,
      });
    });
    await page.clock.runFor(100);
    await expect(button).toBeEnabled();
    await expect(page.getByText("Duplicate outcome must be ignored", { exact: true })).toHaveCount(0);
    await expect(page.getByText("Work continued", { exact: true })).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath("continue-work-outcome-state.png") });
    expect(errors).toEqual([]);
  });

  test("the version label opens the gwt updates screen", async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on("pageerror", (error: Error) => errors.push(error.message));
    page.on("console", (message: any) => {
      if (message.type() === "error") errors.push(message.text());
    });
    await installEmbeddedRoutes(page);
    await installBackend(page);
    await page.goto(APP_URL);

    const trigger = page.locator("#app-version");
    await expect(trigger).toBeVisible();
    await trigger.click();

    const release = page.locator("#release-notes-window");
    await expect(release).toBeVisible();
    await expect(page.getByRole("region", { name: "Main pane", exact: true })).toHaveAttribute("data-surface", "updates");
    const current = release.locator('.gwt-updates__release[data-version="9.42.1"]');
    await expect(current.locator(".gwt-updates__release-head")).toHaveAttribute("aria-expanded", "true");
    // SPEC #5016 AC-019: the typed tree renders as elements; raw HTML stays text.
    const body = current.locator(".knowledge-markdown-body");
    await expect(body.locator("li strong")).toHaveText("ui:");
    await expect(body.locator("li code")).toHaveText("gwt");
    await expect(body.locator("li a")).toHaveAttribute(
      "href",
      "https://example.com/notes",
    );
    await expect(body.locator("b")).toHaveCount(0);
    await expect(body).toContainText("<b>raw</b>");

    expect(errors).toEqual([]);
  });
});

type SessionHistoryFixture = "default" | "zero" | "mixed";

async function installBackend(
  page: any,
  sessionHistory: SessionHistoryFixture = "default",
) {
  await page.addInitScript(({ sessionHistory }) => {
    (window as any).__continueWorkMessages = [];
    const workspaceState = {
      kind: "workspace_state",
      workspace: {
        app_version: "9.42.1",
        tabs: [
          {
            id: "tab-1",
            title: "Fixture Project",
            project_root: "/fixture",
            kind: "git",
            workspace: {
              viewport: { x: 0, y: 0, zoom: 1 },
              windows: [
                {
                  id: "workspace-window-1",
                  title: "Workspace",
                  preset: "workspace",
                  geometry: { x: 80, y: 80, width: 1280, height: 760 },
                  z_index: 1,
                  status: "running",
                  minimized: false,
                  maximized: false,
                  pre_maximize_geometry: null,
                  persist: true,
                  purpose_title: null,
                  dynamic_title: null,
                  dynamic_title_detail: null,
                  agent_id: null,
                  agent_color: null,
                  tab_group_id: null,
                  tab_group_active: false,
                },
              ],
            },
          },
        ],
        active_tab_id: "tab-1",
        recent_projects: [],
      },
    };

    const activeAgent = {
      session_id: "agent-current",
      agent_id: "codex",
      display_name: "Codex",
      status_category: "idle",
      title_summary: "Phase 10 implementation",
      current_focus: "Workspace Overview shell",
      sessions: [
        {
          agent_session_id: "conv-aaaa1111",
          started_at: "2026-05-21T03:20:00Z",
          is_active: false,
        },
        {
          agent_session_id: "conv-bbbb2222",
          started_at: "2026-05-21T04:00:00Z",
          is_active: true,
        },
      ],
    };
    const emptyNewerAgent = {
      ...activeAgent,
      session_id: "agent-empty-newer",
      updated_at: "2026-05-21T05:00:00Z",
      sessions: [],
    };
    const emptyOlderAgent = {
      ...activeAgent,
      session_id: "agent-empty-older",
      updated_at: "2026-05-21T02:00:00Z",
      sessions: [],
    };
    const emptyDistinctAgent = {
      ...activeAgent,
      session_id: "agent-empty-distinct",
      agent_id: "claude-code",
      display_name: "Claude Code",
      updated_at: "2026-05-21T05:00:00Z",
      sessions: [],
    };
    const workAgents = sessionHistory === "zero"
      ? [{ ...activeAgent, sessions: [] }]
      : sessionHistory === "mixed"
        ? [activeAgent, emptyDistinctAgent]
        : [emptyNewerAgent, activeAgent, emptyOlderAgent];
    const projection = {
      kind: "active_work_projection",
      projection: {
        id: "workspace-current",
        title: "Quiet Work UI redesign",
        status_category: "active",
        status_text: "Phase 10 implementation",
        summary: "Quiet Work UI redesign in flight.",
        owner: "SPEC-2356",
        branch: "work/20260521-0234",
        workspaces: [
          {
            id: "workspace-current",
            linked_issue_numbers: [],
            title: "Quiet Work UI redesign",
            intent: "Workspace Overview Quiet Work UI",
            summary: "List + Detail surface validation.",
            owner: "SPEC-2356",
            status_category: "active",
            lifecycle_stage: "active",
            branch: "work/20260521-0234",
            worktree_path: "/repo/work/20260521-0234",
            pr_number: 2856,
            pr_url: "https://github.com/akiojin/gwt/pull/2856",
            pr_state: "open",
            board_refs: ["board-claim-1", "board-status-2", "board-decision-3"],
            agents: [activeAgent],
            works: [
              {
                id: "work-quiet-ui",
                title:
                  "Quiet Work UI redesign with a deliberately long task purpose that must not crowd actions",
                work_summary:
                  "Quiet Work UI redesign with a deliberately long task purpose that must not crowd actions",
                lifecycle_state: "active",
                status_category: "idle",
                agents: workAgents,
                manual_close_allowed: true,
                close_blocked_reason: "",
                execution_diagnosis: {
                  ecr_status: "blocked",
                  owner_kind: "spec",
                  owner_number: 3393,
                  blocked_reason: "Verification evidence is stale",
                  missing_verification: "User confirmation",
                  generation_id: "generation-2",
                  binding_state: "stale",
                  binding_cause: "current_session_not_authorized",
                  verification_state: "stale_fingerprint",
                  settlement: { blocked: "missing_upstream" },
                  settlement_severity: "warning",
                  settlement_obligation_open: true,
                  open_obligations: ["user_verification"],
                  available_recoveries: ["verify.run", "execution.reopen"],
                  warnings: ["Host status is temporarily unavailable"],
                },
              },
            ],
            events: [
              {
                kind: "status",
                title: "board-event-raw-4",
                summary: "board-event-raw-4",
                board_entry_id: "board-event-raw-4",
                updated_at: "2026-05-21T05:30:00Z",
              },
            ],
          },
          {
            id: "workspace-done",
            linked_issue_numbers: [],
            title: "Completed Workspace",
            summary: "Already merged.",
            owner: "Issue #2780",
            status_category: "done",
            lifecycle_stage: "done",
            agents: [],
            events: [],
          },
        ],
        unassigned_agents: [],
      },
    };

    const releaseEntries = [
      {
        version: "9.42.1",
        date: "2026-05-21",
        sections: [
          {
            heading: "Fixed",
            items: ["**ui:** Quiet Work UI guardrails. See `gwt` <b>raw</b>"],
            // SPEC #5016 AC-019: the host sends a typed Markdown tree.
            body_tree: [
              {
                type: "list",
                ordered: false,
                items: [
                  {
                    children: [
                      {
                        type: "paragraph",
                        children: [
                          {
                            type: "strong",
                            children: [{ type: "text", text: "ui:" }],
                          },
                          { type: "text", text: " Quiet Work UI guardrails. See " },
                          { type: "code", text: "gwt" },
                          { type: "text", text: " <b>raw</b> " },
                          {
                            type: "link",
                            href: "https://example.com/notes",
                            children: [{ type: "text", text: "notes" }],
                          },
                        ],
                      },
                    ],
                  },
                ],
              },
            ],
          },
        ],
      },
      {
        version: "9.42.0",
        date: "2026-05-20",
        sections: [
          {
            heading: "Added",
            items: ["Workspace auto resume."],
          },
        ],
      },
    ];

    class FixtureWebSocket extends EventTarget {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      url: string;
      readyState: number;

      constructor(url: string) {
        super();
        this.url = url;
        this.readyState = FixtureWebSocket.CONNECTING;
        (window as any).__fixtureSocket = this;
        setTimeout(() => {
          this.readyState = FixtureWebSocket.OPEN;
          this.dispatchEvent(new Event("open"));
        }, 0);
      }

      send(raw: string) {
        const message = JSON.parse(raw);
        if (message.kind === "frontend_ready") {
          this.emit(workspaceState);
          setTimeout(() => this.emit(projection), 0);
          return;
        }
        if (message.kind === "open_release_notes") {
          this.emit({
            kind: "release_notes_payload",
            id: message.id,
            current_version: "9.42.1",
            focus_version: message.focus_version || "9.42.1",
            entries: releaseEntries,
          });
          return;
        }
        if (message.kind === "continue_work") {
          (window as any).__continueWorkMessages.push(message);
        }
      }

      close() {
        this.readyState = FixtureWebSocket.CLOSED;
        this.dispatchEvent(new CloseEvent("close"));
      }

      emit(payload: unknown) {
        setTimeout(() => {
          this.dispatchEvent(
            new MessageEvent("message", { data: JSON.stringify(payload) }),
          );
        }, 0);
      }
    }

    Object.defineProperty(window, "WebSocket", {
      configurable: true,
      value: FixtureWebSocket,
    });
  }, { sessionHistory });
}
