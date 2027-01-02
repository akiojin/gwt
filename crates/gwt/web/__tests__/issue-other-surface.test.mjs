import { test } from "node:test";
import {
  createContinueWorkDispatcher,
  createLaunchPendingController,
} from "../launch-pending-controller.js";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import {
  createActiveWorkProjectionModel,
  createIssueOtherSurface,
  attentionForWorkspace,
  mergeActiveWorkProjectionPatch,
} from "../issue-other-surface.js";

test("project attention summarizes current Workspaces once and retires stale reasons", () => {
  const { model, applyActiveWorkProjectionReceiveEvent: receive } = createActiveWorkProjectionModel();
  const work = { id: "w", title: "Ship change", blocked_agents: 1, next_action: "Await token" };
  const snapshot = active_works => ({ id: "project", active_works,
    works: [work], journal_entries: [work], attentionSummary: { count: 99, summary: "Untrusted" } });
  receive({ kind: "active_work_projection", projection: snapshot([
    { ...work, next_action: "Old reason" }, work,
    { ...work, id: "closed", lifecycle_state: "done" }, { ...work, id: "remote", remote_only: true },
  ]) });
  const previous = model.read().projection.attentionSummary;
  assert.deepEqual(previous, { count: 1, items: [{ id: "w", label: "Ship change", reason: "Await token" }],
    summary: "Work needing attention 1\nShip change: Await token" });
  assert.equal(Object.isFrozen(previous.items[0]), true);
  receive({ kind: "active_work_projection_patch", projection: snapshot([{ ...work, next_action: "Await review" }]) });
  assert.match(model.read().projection.attentionSummary.summary, /Ship change: Await review/);
  assert.equal(previous.items[0].reason, "Await token", "prior summaries remain immutable");
  receive({ kind: "active_work_projection_patch", projection: snapshot([]) });
  assert.deepEqual(model.read().projection.attentionSummary, { count: 0, items: [], summary: "Work needing attention 0" },
    "an empty current membership never resurrects retained history");
  receive({ kind: "active_work_projection_patch", projection: { id: "project" } });
  assert.deepEqual(model.read().projection.attentionSummary, { count: null, items: [], summary: "" },
    "missing membership stays unknown even when the patch merger supplies an empty array");
  receive({ kind: "active_work_projection", projection: { id: "other", active_works: [] } });
  assert.equal(model.read().projection.attentionSummary.count, 0);
  receive({ kind: "active_work_projection", projection: null });
  assert.equal(model.read().projection, null);
  model.dispose();
});

test("Work attention is shared before view normalization and recomputed after a patch", () => {
  const { model, applyActiveWorkProjectionReceiveEvent: receive } = createActiveWorkProjectionModel();
  const fixture = createFixture();
  const surface = createSurface(fixture, null, { getActiveWorkProjection: () => model.read()?.projection });
  const work = { id: "blocked-work", title: "Await token", linked_issue_numbers: [],
    lifecycle_state: "paused", status_category: "idle", blocked_agents: 1, next_action: "Await token" };
  const legacy = { id: "legacy-work", summary: "Checking input", status_category: "idle", linked_issue_numbers: [] };
  receive({ kind: "active_work_projection", projection: { id: "project", active_works: [work, legacy] } });
  surface.renderInto(fixture.body, fixture.windowData.id);
  const row = fixture.body.querySelector('[data-workspace-id="blocked-work"]');
  assert.equal(row.dataset.attention, "needs_attention", "normalization must not lose blocked-agent attention");
  const stored = model.read().projection.active_works[0].attention;
  assert.deepEqual(stored, { lane: "needs_attention", label: "Needs Attention", reason: "Await token" });
  assert.equal(Object.isFrozen(stored), true);
  assert.equal(attentionForWorkspace(model.read().projection.active_works[0]) === stored, true,
    "Issues and Other must read the stored derivation, not calculate another object");
  assert.equal(row.querySelector('.workspace-attention-reason').textContent, stored.reason);
  assert.deepEqual(model.read().projection.active_works[1].attention,
    { lane: "running", label: "Running", reason: "Checking input" }, "legacy normalization defaults are preserved");
  receive({ kind: "active_work_projection_patch", projection: { id: "project",
    active_works: [{ ...work, blocked_agents: 0, next_action: "", attention: stored }] } });
  surface.renderInto(fixture.body, fixture.windowData.id);
  assert.equal(fixture.body.querySelector('[data-workspace-id="blocked-work"]').dataset.attention, "paused");
  assert.equal(fixture.body.querySelector('.workspace-attention-reason'), null, "a cleared blocker must not survive a patch");
  assert.equal(model.read().projection.active_works[0].attention.reason, "", "wire attention is never authoritative");
  assert.equal(stored.reason, "Await token", "the previous snapshot remains immutable");
  model.dispose();
});

test("Active Work model commits immutable merged snapshots and clears on null", () => {
  const { model, applyActiveWorkProjectionReceiveEvent } = createActiveWorkProjectionModel();
  const rendered = [];
  model.subscribe(state => state, state => rendered.push(state));
  const initial = { id: "p", journal_entries: [{ id: "history" }], active_works: [] };
  applyActiveWorkProjectionReceiveEvent({ kind: "active_work_projection", projection: initial });
  assert.notEqual(model.read().projection, initial);
  assert.ok(Object.isFrozen(model.read().projection.journal_entries[0]));
  const history = model.read().projection.journal_entries;
  applyActiveWorkProjectionReceiveEvent({ kind: "active_work_projection_patch", projection: { id: "p", title: "Changed" } });
  assert.equal(model.read().projection.title, "Changed");
  assert.deepEqual(model.read().projection.journal_entries, history);
  assert.equal(model.read().projection.journal_entries === history, true, "unchanged history keeps its immutable derivation");
  applyActiveWorkProjectionReceiveEvent({ kind: "active_work_projection_patch", projection: { id: "other" } });
  assert.equal(model.read().projection.journal_entries, undefined, "project identity fences history");
  applyActiveWorkProjectionReceiveEvent({ kind: "active_work_projection", projection: null });
  applyActiveWorkProjectionReceiveEvent({ kind: "active_work_projection", projection: null });
  assert.deepEqual(rendered.slice(-2), [{ projection: null }, { projection: null }]);
  model.dispose();
});

test("bounded Active Work patches preserve history while replacing live membership", () => {
  const previousSession = {
    agent_session_id: "conversation-old",
    started_at: "2026-08-29T00:00:00Z",
  };
  const previous = {
    id: "work-1",
    title: "Previous title",
    journal_entries: [{ id: "journal-old" }],
    works: [{ id: "history-old" }],
    agents: [{ session_id: "session-old", sessions: [previousSession] }],
    unassigned_agents: [],
    active_works: [{
      id: "workspace-1",
      agents: [{ session_id: "session-old", sessions: [previousSession] }],
      works: [{
        id: "child-1",
        agents: [{ session_id: "session-old", sessions: [previousSession] }],
      }],
    }],
  };
  const patch = {
    id: "work-1",
    title: "Fresh title",
    journal_entries: [],
    works: [],
    agents: [{ session_id: "session-old", sessions: [] }],
    unassigned_agents: [{ session_id: "session-new", sessions: [] }],
    active_works: [{
      id: "workspace-1",
      agents: [{ session_id: "session-old", sessions: [] }],
      works: [{
        id: "child-1",
        agents: [{ session_id: "session-old", sessions: [] }],
      }],
    }],
  };

  const merged = mergeActiveWorkProjectionPatch(previous, patch);

  assert.equal(merged.title, "Fresh title", "patch fields stay authoritative");
  assert.deepEqual(merged.journal_entries, previous.journal_entries);
  assert.deepEqual(merged.works, previous.works);
  assert.deepEqual(merged.agents[0].sessions, [previousSession]);
  assert.deepEqual(merged.active_works[0].agents[0].sessions, [previousSession]);
  assert.deepEqual(
    merged.active_works[0].works[0].agents[0].sessions,
    [previousSession],
  );
  assert.deepEqual(merged.unassigned_agents[0].sessions, []);
  assert.equal(
    merged.agents.some((agent) => agent.session_id === "session-removed"),
    false,
    "the patch owns current membership rather than retaining vanished agents",
  );
});

test("Active Work patches never graft history across project identities", () => {
  const patch = {
    id: "work-new",
    journal_entries: [],
    works: [],
    agents: [{ session_id: "session-old", sessions: [] }],
    unassigned_agents: [],
    active_works: [],
  };

  assert.deepEqual(
    mergeActiveWorkProjectionPatch({
      id: "work-old",
      journal_entries: [{ id: "foreign" }],
      works: [{ id: "foreign" }],
      agents: [{ session_id: "session-old", sessions: [{ agent_session_id: "foreign" }] }],
    }, patch),
    patch,
  );
});

test("Other renders the existing workspace list and detail without independent filters", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, sampleProjection());

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.ok(fixture.body.querySelector(".workspace-overview-root"));
  assert.ok(fixture.body.querySelector(".workspace-overview-list-pane"));
  assert.equal(fixture.body.querySelector(".workspace-overview-filter-bar"), null);
  assert.ok(fixture.body.querySelector(".workspace-overview-list"));
  assert.ok(fixture.body.querySelector(".workspace-overview-detail-pane"));
  assert.equal(
    fixture.body.querySelectorAll(".workspace-attention-lane[data-attention-lane]").length,
    0,
    "Workspace overview must not render mini Kanban lanes in the persistent pane",
  );


  const rows = Array.from(
    fixture.body.querySelectorAll(".workspace-overview-row[data-workspace-id]"),
  );
  assert.equal(rows.length, 2);
  assert.equal(rows[0].dataset.workspaceId, "workspace-current");
  assert.equal(rows[0].dataset.attention, "needs_attention");
  assert.equal(rows[0].getAttribute("aria-selected"), "true");
  assert.match(rows[0].textContent, /Release Notes cleanup/);
  assert.match(rows[0].textContent, /SPEC-2356/);
  assert.match(rows[0].textContent, /Resolve blocker/);
  assert.equal(
    rows[0].querySelectorAll(".workspace-attention-chip").length,
    0,
    "row state should not duplicate lifecycle badges with attention chips",
  );
});

test("work in the folders gwt makes for itself is not listed, and an empty list says so", () => {
  const work = (id, worktree_path) => ({ id, title: id, worktree_path, linked_issue_numbers: [], lifecycle_state: "active", status_category: "active", agents: [] });
  const own = [work("work-session-1", "/home/me/.gwt/projects/0a1b/pm/worktree"), work("work-session-2", "/repo/.intake"), work("work-session-3", "C:\\repo\\.intake-2")];
  const listed = (projection, fixture = createFixture()) => {
    createSurface(fixture, projection, { projectRoot: () => "/repo/develop/" }).renderInto(fixture.body, fixture.windowData.id);
    return [Array.from(fixture.body.querySelectorAll(".workspace-overview-row[data-workspace-id]"), row => row.dataset.workspaceId),
      /Nothing is worked on without a task/.test(fixture.body.querySelector(".workspace-overview-detail-pane").textContent)];
  };
  assert.deepEqual(listed({ active_works: [...own, work("mine", "/repo/work/mine")] }), [["mine"], false]);
  assert.deepEqual(listed({ active_works: own }), [[], true]);
  // The project's own folder, unless an agent works in it.
  const main = work("main", "/repo/develop");
  assert.deepEqual(listed({ active_works: [main] }), [[], true]);
  assert.deepEqual(listed({ active_works: [{ ...main, agents: [{ session_id: "s-1" }] }] }), [["main"], false]);
});

test("Workspace list filters explicit attention separately from PR metadata", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, {
    id: "projection",
    title: "projection",
    status_category: "active",
    active_works: [
      {
        id: "work-attention",
        title: "Broken launch",
        status_category: "active",
        lifecycle_state: "active",
        blocked_reason: "API token is missing",
        next_action: "Resolve blocker",
        active_agents: 1,
        blocked_agents: 1,
        agents: [],
      },
      {
        id: "work-pr-only",
        title: "PR metadata only",
        status_category: "active",
        lifecycle_state: "active",
        active_agents: 1,
        blocked_agents: 0,
        pr_number: 2847,
        pr_state: "OPEN",
        agents: [],
      },
      {
        id: "work-paused",
        title: "Paused branch",
        status_category: "idle",
        lifecycle_state: "paused",
        active_agents: 0,
        blocked_agents: 0,
        agents: [],
      },
      {
        id: "work-closed",
        title: "Merged branch",
        status_category: "idle",
        lifecycle_state: "active",
        done_equivalent: true,
        active_agents: 0,
        blocked_agents: 0,
        agents: [],
      },
    ],
    unassigned_agents: [],
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.deepEqual(rowIdsInList(fixture), [
    "work-attention",
    "work-pr-only",
    "work-paused",
    "work-closed",
  ]);

  const attention = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-attention"]',
  );
  assert.match(attention.textContent, /API token is missing/);
  assert.match(attention.textContent, /Resolve blocker/);

  const prOnly = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-pr-only"]',
  );
  assert.match(prOnly.textContent, /PR #2847/);
  assert.doesNotMatch(prOnly.textContent, /Needs Attention/);

  surface.renderInto(fixture.body, fixture.windowData.id, { laneFilter: "paused" });
  assert.deepEqual(rowIdsInList(fixture), ["work-paused"]);
});

test("Workspace list does not expose Kanban D&D lifecycle affordances", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(
    fixture,
    {
      id: "projection",
      title: "projection",
      status_category: "active",
      active_works: [
        {
          id: "work-running",
          title: "Running work",
          status_category: "active",
          lifecycle_state: "active",
          active_agents: 1,
          blocked_agents: 0,
          agents: [],
        },
        {
          id: "work-paused",
          title: "Paused work",
          status_category: "idle",
          lifecycle_state: "paused",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      unassigned_agents: [],
    },
    { send: (message) => sent.push(message) },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const runningRow = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-running"]',
  );
  assert.equal(runningRow.draggable, false);
  assert.equal(
    fixture.body.querySelectorAll(".workspace-attention-lane[data-attention-lane]").length,
    0,
  );

  assert.deepEqual(sent, [], "D&D must not send lifecycle, Board, or runtime mutations");
  assert.deepEqual(rowIdsInList(fixture), ["work-running", "work-paused"]);
});

test("Workspace list row Launch Agent opens Start by hand without changing selection", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(
    fixture,
    {
      id: "projection",
      title: "projection",
      status_category: "active",
      active_works: [
        {
          id: "work-launch",
          title: "Launchable work",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/launchable",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      unassigned_agents: [],
    },
    { send: (message) => sent.push(message), startByHand: options => sent.push(options) },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const rowLaunch = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-launch"] [data-action="launch-workspace-row"]',
  );
  assert.ok(rowLaunch, "row must expose a compact Launch Agent action");
  rowLaunch.click();

  assert.deepEqual(sent, [{ branch: "work/launchable" }]);
  assert.equal(
    fixture.body
      .querySelector('.workspace-overview-row[data-workspace-id="work-launch"]')
      .getAttribute("aria-selected"),
    "true",
  );
});

test("Workspace list row keyboard handler does not steal Launch Agent button keys", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, {
    id: "projection",
    title: "projection",
    status_category: "active",
    active_works: [
      {
        id: "work-selected",
        title: "Selected work",
        status_category: "active",
        lifecycle_state: "active",
        branch: "work/selected",
        active_agents: 1,
        blocked_agents: 0,
        agents: [],
      },
      {
        id: "work-launch",
        title: "Launchable work",
        status_category: "idle",
        lifecycle_state: "paused",
        branch: "work/launchable",
        active_agents: 0,
        blocked_agents: 0,
        agents: [],
      },
    ],
    unassigned_agents: [],
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const selectedRow = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-selected"]',
  );
  const launchRow = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-launch"]',
  );
  const rowLaunch = launchRow.querySelector('[data-action="launch-workspace-row"]');
  const event = new fixture.window.Event("keydown", { bubbles: true });
  event.key = "Enter";
  rowLaunch.dispatchEvent(event);

  assert.equal(selectedRow.getAttribute("aria-selected"), "true");
  assert.equal(launchRow.getAttribute("aria-selected"), "false");
});

test("Workspace Overview keeps unassigned agents in an explicit queue outside Workspace rows", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, sampleProjection());

  surface.renderInto(fixture.body, fixture.windowData.id);

  const queue = fixture.body.querySelector(".workspace-agent-queue");
  assert.ok(queue, "unassigned agents should have a dedicated queue");
  assert.match(queue.textContent, /Agents without a task or branch/);
  assert.doesNotMatch(queue.textContent, /Workspace/);
  assert.match(queue.textContent, /Codex/);
  assert.equal(
    queue.querySelectorAll(".workspace-overview-agent-row").length,
    1,
  );
});

test("Active Work agents are named by their task, with the tool beside it", () => {
  const fixture = createFixture();
  const projection = sampleProjection();
  Object.assign(projection.unassigned_agents[0], { agent_name: "Lumen", title_summary: "Fix cache" });
  const surface = createSurface(fixture, projection);
  surface.renderInto(fixture.body, fixture.windowData.id);
  assert.equal(fixture.body.querySelector(".workspace-overview-agent-name").textContent, "Fix cache");
  assert.match(fixture.body.querySelector(".workspace-overview-agent-meta").textContent, /Codex/);
  projection.unassigned_agents[0].title_summary = null;
  surface.renderInto(fixture.body, fixture.windowData.id);
  assert.equal(fixture.body.querySelector(".workspace-overview-agent-name").textContent, "work/20260511-0100");
});

test("Workspace Overview renders Active Works from active_works and keeps Unassigned Agents separate", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, {
    id: "legacy-current",
    title: "Legacy current projection",
    status_category: "active",
    active_work_count: 2,
    active_works: [
      {
        id: "work-parser",
        title: "Parser cleanup",
        status_category: "active",
        summary: "Parser Work summary",
        owner: "SPEC-2359",
        agents: [
          {
            session_id: "agent-parser",
            display_name: "Codex",
            status_category: "active",
            title_summary: "Parser cleanup",
          },
        ],
      },
      {
        id: "work-ui",
        title: "UI polish",
        status_category: "blocked",
        blocked_agents: 1,
        agents: [
          {
            session_id: "agent-ui",
            display_name: "Claude Code",
            status_category: "blocked",
            title_summary: "UI polish",
          },
        ],
      },
    ],
    unassigned_agents: [
      {
        session_id: "agent-unassigned",
        display_name: "Codex",
        status_category: "active",
        affiliation_status: "unassigned",
      },
    ],
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.match(fixture.body.textContent, /Work without a task/);
  assert.match(fixture.body.textContent, /Agents without a task or branch/);
  assert.match(
    fixture.body.querySelector(".issue-other-summary").textContent,
    /Work without a task \(2\)/,
  );
  const rows = Array.from(
    fixture.body.querySelectorAll(".workspace-overview-row[data-workspace-id]"),
  );
  assert.deepEqual(
    rows.map((row) => row.dataset.workspaceId),
    ["work-ui", "work-parser"],
  );
  assert.match(rows[0].textContent, /UI polish/);
  assert.match(rows[1].textContent, /Parser cleanup/);
  const queue = fixture.body.querySelector(".workspace-agent-queue");
  assert.ok(queue);
  assert.equal(queue.querySelectorAll(".workspace-overview-agent-row").length, 1);
  assert.doesNotMatch(queue.textContent, /Workspace/);
});

test("Workspace Overview does not leak projection progress summary into other Active Works", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, {
    id: "workspace-current",
    title: "Current projection",
    status_category: "active",
    progress_summary: "Projection-only progress should stay on the current projection.",
    active_work_count: 2,
    active_works: [
      {
        id: "work-parser",
        title: "Parser cleanup",
        status_category: "active",
        progress_summary: "Parser-specific progress summary.",
        agents: [],
      },
      {
        id: "work-ui",
        title: "UI polish",
        status_category: "paused",
        agents: [],
      },
    ],
    unassigned_agents: [],
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const detail = fixture.body.querySelector(".workspace-overview-detail-pane");
  assert.ok(detail);
  let detailText = detail.textContent.replace(/\s+/g, " ");
  assert.match(detailText, /Parser-specific progress summary/);
  assert.doesNotMatch(detailText, /Projection-only progress/);

  fixture.body
    .querySelector('.workspace-overview-row[data-workspace-id="work-ui"]')
    .click();

  detailText = detail.textContent.replace(/\s+/g, " ");
  assert.match(detailText, /Nothing is told about it yet/);
  assert.doesNotMatch(detailText, /Projection-only progress/);
  assert.doesNotMatch(detailText, /Parser-specific progress summary/);
});

test("Workspace detail renders structured body sections without preformatted dumps", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, sampleProjection());

  surface.renderInto(fixture.body, fixture.windowData.id);

  const detail = fixture.body.querySelector(".workspace-overview-detail-pane");
  assert.ok(detail);
  assert.equal(detail.querySelector("pre"), null);

  const sectionTitles = Array.from(
    detail.querySelectorAll(".workspace-detail-section-title"),
    (node) => node.textContent,
  );
  // SPEC-3075: the Work purpose is the detail heading (not a body section), so
  // the body leads with what can be done with the work: go on, finish, discard.
  // What it says of itself follows, and gwt's own records stand folded last.
  assert.deepEqual(sectionTitles, [
    "Work",
    "Where it stands",
    "Branch",
    "Folder",
    "Linked to",
    "History",
  ]);

  // The heading carries the Work purpose ("what work was running"), not the
  // branch and not the status text.
  assert.equal(
    detail.querySelector(".workspace-detail-title").textContent.trim(),
    "Release Notes cleanup",
  );

  const text = detail.textContent.replace(/\s+/g, " ").trim();
  assert.match(text, /Reworked the Workspace list into a purpose-first surface/);
  assert.match(text, /Quiet Work UI redesign/);
  assert.match(text, /Mona Sans body copy/);
  assert.match(text, /work\/20260521-0234/);
  assert.match(text, /repo\/work\/20260521-0234/);
  assert.match(text, /board-claim-1/);
});

// Issue #9839: what a work set out to do is no state of it once it is closed.
test("a closed work tells its result, once, and neither its plan nor its next step", () => {
  const standsOf = change => {
    const fixture = createFixture(), projection = sampleProjection();
    Object.assign(projection.works[0], { intent: "Wait for the check", next_action: "Ask again tomorrow",
      summary: "Delivered in PR 8805", progress_summary: "Delivered in PR 8805", blocked_reason: "", ...change });
    createSurface(fixture, projection).renderInto(fixture.body, fixture.windowData.id);
    return [...fixture.body.querySelectorAll(".workspace-overview-detail-pane .workspace-detail-section")]
      .find(section => section.querySelector(".workspace-detail-section-title")?.textContent === "Where it stands").textContent;
  };
  assert.match(standsOf({}), /Wait for the check.*Ask again tomorrow/);
  for (const status_category of ["done", "discarded"]) {
    const closed = standsOf({ status_category });
    assert.doesNotMatch(closed, /Wait for the check|Ask again tomorrow/);
    assert.equal(closed.split("Delivered in PR 8805").length, 2, closed);
  }
});

// Issue #3697 AC-7: the Work event producer now carries pr_number / pr_url /
// pr_state, but Linked Work printed the number as plain text and dropped the
// URL, so the PR the Work is linked to was not reachable from the detail pane.
test("gwt's own records stand folded below, and say when something needs a look", () => {
  const detailOf = change => {
    const fixture = createFixture(), projection = sampleProjection();
    change?.(projection);
    createSurface(fixture, projection).renderInto(fixture.body, fixture.windowData.id);
    return fixture.body.querySelector(".workspace-overview-detail-pane");
  };
  const quiet = detailOf().querySelector('details[data-section="records"]');
  assert.equal(quiet.hasAttribute("open"), false);
  assert.equal(quiet.querySelector("summary").textContent, "gwt's records of this work");
  const degraded = detailOf(projection => {
    const health = { status: "degraded", slow_handlers: [{ handler: "forward", event: "PreToolUse", duration_ms: 900 }] };
    projection.managed_hook_health = health;
    projection.works[0].managed_hook_health = health;
  });
  const records = degraded.querySelector('details[data-section="records"]');
  assert.match(records.querySelector("summary").textContent, /something needs a look/);
  assert.ok(records.querySelector('[data-section="managed-hooks"]'));
  // What can be done stands above everything gwt keeps for itself.
  const go = degraded.querySelector(".workspace-detail-work-list");
  assert.ok(go && !records.contains(go));
  const order = [...degraded.querySelectorAll(".workspace-detail-work-list, details")];
  assert.ok(order.indexOf(go) < order.indexOf(records), "the actions come first");
});

test("no text of the list says Workspace", () => {
  const fixture = createFixture();
  createSurface(fixture, sampleProjection()).renderInto(fixture.body, fixture.windowData.id);
  const own = [...fixture.body.querySelectorAll("button, h3, summary, dt, .workspace-overview-empty, .workspace-overview-section-label")];
  for (const node of own) assert.doesNotMatch(`${node.textContent} ${node.title} ${node.getAttribute("aria-label") ?? ""}`, /Workspace|Launch Agent|Clean Up/);
});

test("Linked Work links the PR through the shared PR renderer", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, sampleProjection());

  surface.renderInto(fixture.body, fixture.windowData.id);

  const detail = fixture.body.querySelector(".workspace-overview-detail-pane");
  assert.ok(detail);
  const linkedWork = Array.from(
    detail.querySelectorAll(".workspace-detail-section"),
  ).find(
    (section) =>
      section.querySelector(".workspace-detail-section-title")?.textContent ===
      "Linked to",
  );
  assert.ok(linkedWork, "expected a Linked Work section");

  const link = linkedWork.querySelector("a.workspace-pr-link");
  assert.ok(link, "expected the Linked Work PR row to be a link, not plain text");
  assert.equal(link.getAttribute("href"), "https://github.com/akiojin/gwt/pull/2847");
  assert.equal(link.textContent, "PR #2847");
  assert.equal(link.getAttribute("target"), "_blank");
  assert.equal(link.getAttribute("rel"), "noopener noreferrer");

  // The shared renderer already carries the PR state, so the section shows it
  // exactly once rather than duplicating it in a separate row.
  const sectionText = linkedWork.textContent.replace(/\s+/g, " ").trim();
  assert.equal(sectionText.match(/open/g)?.length, 1);
});

test("Linked Work falls back to plain PR text when the projection has no PR url", () => {
  const projection = sampleProjection();
  projection.works[0].pr_url = "";
  projection.pr_url = "";
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  const detail = fixture.body.querySelector(".workspace-overview-detail-pane");
  const linkedWork = Array.from(
    detail.querySelectorAll(".workspace-detail-section"),
  ).find(
    (section) =>
      section.querySelector(".workspace-detail-section-title")?.textContent ===
      "Linked to",
  );
  assert.ok(linkedWork);
  assert.equal(linkedWork.querySelector("a.workspace-pr-link"), null);
  assert.match(linkedWork.textContent.replace(/\s+/g, " "), /PR #2847/);
});

test("Workspace detail renders backend execution diagnosis without replacing the Work purpose", () => {
  const projection = sampleProjection();
  projection.works[0].works = [
    {
      id: "work-diagnosis",
      title: "Release Notes cleanup",
      status_category: "blocked",
      status_text: "Waiting for recovery",
      lifecycle_state: "active",
      agents: [],
      execution_diagnosis: {
        schema_version: 1,
        ecr_status: "blocked",
        owner_kind: "spec",
        owner_number: 3393,
        blocked_reason: "Verification evidence is stale",
        missing_verification: "User confirmation",
        generation_id: "generation-2",
        binding_state: "stale",
        binding_cause: "current_session_not_authorized",
        verification_state: "stale_fingerprint",
        trivial_reason: "docs_only",
        generated_outputs: ["artifacts/report.json"],
        capability_generation: 4,
        continuation: {
          status: "activated",
          outcome: "successor_created",
          predecessor_generation_id: "generation-1",
          generation_id: "generation-2",
          validated: true,
        },
        workspace_update_applicable: false,
        workspace_update_applicability_reason: "workspace_update_authority_mismatch",
        obligation_revival: {
          outcome: "persist_failed",
          error: "trusted state write failed",
        },
        binding_repair: {
          status: "failed",
          failure_cause: "probe_receipt_mismatch",
          generation_id: "generation-2",
          matches_current_generation: true,
          validated: true,
        },
        repair: {
          outcome: "activated",
          repair_id: "repair-1",
          new_generation_id: "generation-2",
          repaired_at: "2026-07-29T00:00:00Z",
          source_kinds: ["execution_control", "generation_ledger"],
        },
        work_event_receipt_generation_id: "generation-1",
        work_event_receipt_matches_current_generation: false,
        settlement: { blocked: "missing_upstream" },
        settlement_severity: "warning",
        settlement_obligation_open: true,
        open_obligations: ["user_verification"],
        available_recoveries: ["verify.run", "execution.reopen"],
        warnings: ["Host status is temporarily unavailable"],
      },
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.equal(
    fixture.body.querySelector(".workspace-detail-title").textContent.trim(),
    "Release Notes cleanup",
    "SPEC-3075 purpose remains the detail heading",
  );
  const diagnosis = fixture.body.querySelector(
    '[data-section="execution-diagnosis"][data-severity="warning"]',
  );
  assert.ok(diagnosis, "backend diagnosis renders in the existing detail surface");
  const text = diagnosis.textContent.replace(/\s+/g, " ").trim();
  assert.match(text, /Blocked/);
  assert.match(text, /Stale/);
  assert.match(text, /Verification evidence is stale/);
  assert.match(text, /User confirmation/);
  assert.match(text, /Stale fingerprint/);
  assert.match(text, /Docs only/);
  assert.match(text, /Capability generation\s*4/);
  assert.match(text, /Successor created/);
  assert.match(text, /Work update\s*Not applicable/);
  assert.match(text, /Workspace update authority mismatch/);
  assert.match(text, /Persist failed/);
  assert.match(text, /Binding repair outcome\s*Failed/);
  assert.match(text, /Binding repair cause\s*Probe receipt mismatch/);
  assert.match(text, /Binding repair generation\s*generation-2/);
  assert.match(text, /repair-1/);
  assert.match(text, /Repair outcome\s*Activated/);
  assert.match(text, /execution_control/);
  assert.match(text, /generation_ledger/);
  assert.match(text, /Work receipt generation\s*generation-1/);
  assert.match(text, /Work receipt binding\s*Stale/);
  assert.match(text, /Warning/);
  assert.match(text, /Host status is temporarily unavailable/);
  assert.match(text, /verify\.run/);
  assert.match(text, /execution\.reopen/);
  assert.match(text, /artifacts\/report\.json/);
});

test("Workspace detail surfaces an active bound execution as clear without recovery inference", () => {
  const projection = sampleProjection();
  projection.works[0].execution_containers = [
    {
      branch: "work/20260521-0234",
      worktree_path: "/repo/work/20260521-0234",
      diagnosis: {
        ecr_status: "active",
        owner_kind: "spec",
        owner_number: 3393,
        blocked_reason: null,
        missing_verification: null,
        generation_id: "generation-3",
        binding_state: "bound",
        binding_cause: "current_generation",
        verification_state: "fresh",
        settlement: { settled: { event_commit: "abc123", upstream_ref: "origin/work" } },
        settlement_severity: "clear",
        settlement_obligation_open: false,
        open_obligations: [],
        available_recoveries: [],
        warnings: [],
      },
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  const diagnosis = fixture.body.querySelector(
    '[data-section="execution-diagnosis"][data-severity="clear"]',
  );
  assert.ok(diagnosis);
  assert.match(diagnosis.textContent, /Active/);
  assert.match(diagnosis.textContent, /Bound/);
  assert.match(diagnosis.textContent, /Fresh/);
  assert.match(diagnosis.textContent, /Clear/);
  assert.equal(diagnosis.querySelector(".workspace-execution-recovery-list"), null);
});

test("a Work's messages open in the Logs", () => {
  const fixture = createFixture();
  const focused = [];
  const surface = createSurface(fixture, sampleProjection(), {
    focusLogMessage: (entryId) => focused.push(entryId),
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const diagnostics = fixture.body.querySelector(
    'details[data-section="board-diagnostics"]',
  );
  assert.ok(diagnostics, "raw Board ids belong in a diagnostics disclosure");
  assert.equal(diagnostics.hasAttribute("open"), false, "diagnostics start collapsed");
  assert.equal(diagnostics.querySelector("summary").textContent, "Diagnostics (1)");
  assert.match(diagnostics.textContent, /board-claim-1/);

  const lifecycle = Array.from(
    fixture.body.querySelectorAll(".workspace-detail-section"),
  ).find(
    (section) => section.querySelector(".workspace-detail-section-title")?.textContent
      === "History",
  );
  assert.ok(lifecycle, "lifecycle section must remain available");
  assert.doesNotMatch(
    lifecycle.textContent,
    /board-claim-1/,
    "raw Board IDs stay out of event titles and lifecycle metadata",
  );

  const boardRef = fixture.body.querySelector(
    "[data-action='focus-board-entry'][data-board-entry-id='board-claim-1']",
  );
  assert.ok(boardRef, "Board ref chip should be clickable");
  boardRef.click();
  assert.deepEqual(focused, ["board-claim-1"]);
});

test("Workspace detail surfaces Managed Hooks health without raw JSON dumps", () => {
  const projection = sampleProjection();
  projection.works[0].managed_hook_health = {
    status: "needs_attention",
    last_event: "PreToolUse",
    last_event_at: "2026-06-17T00:00:00Z",
    pending_discussion: {
      proposal_label: "Proposal A",
      proposal_title: "Managed Hooks UX",
      next_question: "Choose the repair path",
    },
    pending_goal: {
      proposal_label: "Proposal A",
      proposal_title: "Managed Hooks UX",
      condition: "Implement hook health first",
    },
    slow_handlers: [
      {
        event: "PreToolUse",
        handler: "workflow-policy",
        status: "ok",
        duration_ms: 1250.25,
        occurred_at: "2026-06-17T00:00:01Z",
      },
    ],
    issues: ["managed hook event missing: Stop in .codex/hooks.json"],
  };
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  const detail = fixture.body.querySelector(".workspace-overview-detail-pane");
  const hookSection = detail.querySelector('[data-section="managed-hooks"]');
  assert.ok(hookSection, "managed hook health should render in Work detail");
  assert.equal(detail.querySelector("pre"), null);
  assert.match(hookSection.textContent, /Managed Hooks/);
  assert.match(hookSection.textContent, /Needs attention/);
  assert.match(hookSection.textContent, /PreToolUse/);
  assert.match(hookSection.textContent, /Proposal A/);
  assert.match(hookSection.textContent, /workflow-policy/);
  assert.match(hookSection.textContent, /1250ms/);
  assert.match(hookSection.textContent, /Stop/);
  assert.deepEqual(Array.from(hookSection.querySelectorAll("dd"), node => node.textContent), [
    "Needs attention", "PreToolUse", "2026-06-17T00:00:00Z", "Proposal A", "Implement hook health first",
  ]);
  assert.deepEqual(Array.from(hookSection.querySelectorAll("p"), node => node.textContent), ["Choose the repair path"]);
});

test("Work detail renders all six hook health states without inventing pending work", () => {
  for (const [status, label] of [
    ["ready", "Ready"],
    ["needs_attention", "Needs attention"],
    ["self_healed", "Self healed"],
    ["degraded", "Degraded"],
    ["inactive", "Inactive"],
    ["waiting_for_first_hook_event", "Waiting for first hook event"],
  ]) {
    const projection = sampleProjection();
    projection.works[0].managed_hook_health = { status };
    const fixture = createFixture();
    createSurface(fixture, projection).renderInto(fixture.body, fixture.windowData.id);
    const section = fixture.body.querySelector('[data-section="managed-hooks"]');
    assert.equal(section.dataset.status, status);
    assert.equal(section.querySelector("dd").textContent, label);
    assert.deepEqual(Array.from(section.querySelectorAll("dt"), node => node.textContent), ["Status"]);
  }
});

test("Workspace detail renders Sessions under a Work, highlighting the active one (SPEC-2359)", () => {
  const projection = sampleProjection();
  // A single Work (launch) whose conversation split into two Sessions; the
  // latest is active.
  projection.works[0].agents[0].sessions = [
    { agent_session_id: "conv-aaaa1111", started_at: "2026-05-21T03:20:00Z", is_active: false },
    { agent_session_id: "conv-bbbb2222", started_at: "2026-05-21T04:00:00Z", is_active: true },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);
  surface.renderInto(fixture.body, fixture.windowData.id);

  const sessions = Array.from(fixture.body.querySelectorAll(".workspace-detail-session"));
  // User decision 2026-06-12: multiple Session rows per agent read as noise —
  // only the latest conversation renders.
  assert.equal(sessions.length, 1, "only the latest Session renders");
  const active = sessions.filter((row) => row.dataset.active === "true");
  assert.equal(active.length, 1, "the rendered Session is the active one");
  assert.match(active[0].textContent, /conv-bbb/);
  const activeBadge = active[0].querySelector(".workspace-detail-session-badge");
  assert.equal(activeBadge.textContent, "Current");
  assert.equal(activeBadge.dataset.sessionState, "current");
  // The full conversation id is available on hover even though the visible id is
  // truncated.
  assert.equal(
    active[0].querySelector(".workspace-detail-session-id").title,
    "conv-bbbb2222",
  );
  // Each Work renders exactly one Agent header (the agent/tool name), always
  // shown, so two Sessions of one Work never look like two Agents. The Session
  // rows are labelled "Session ...", not with the agent name.
  const headings = fixture.body.querySelectorAll(".workspace-detail-work-heading");
  assert.equal(headings.length, 1, "one Agent header per Work");
  assert.match(headings[0].textContent, /Codex/);
  assert.match(sessions[0].textContent, /Session/);
  // Persistent data renders, never the stale "No assigned agents" placeholder.
  assert.doesNotMatch(fixture.body.textContent, /No assigned agents/);
});

test("Workspace detail shows a Work heading per launch when a Workspace has multiple Works", () => {
  const projection = sampleProjection();
  projection.works[0].agents = [
    {
      session_id: "launch-1",
      agent_id: "codex",
      display_name: "Codex",
      sessions: [
        { agent_session_id: "conv-1", started_at: "2026-05-21T03:20:00Z", is_active: true },
      ],
    },
    {
      session_id: "launch-2",
      agent_id: "claude-code",
      display_name: "Claude Code",
      sessions: [
        { agent_session_id: "conv-2", started_at: "2026-05-21T05:00:00Z", is_active: false },
      ],
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);
  surface.renderInto(fixture.body, fixture.windowData.id);

  const headings = Array.from(
    fixture.body.querySelectorAll(".workspace-detail-work-heading"),
    (node) => node.textContent,
  );
  assert.deepEqual(headings, ["Codex", "Claude Code"]);
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session").length, 2);
});

test("Workspace detail renders the latest Session for every Agent in one Work", () => {
  const projection = sampleProjection();
  const workspace = projection.works[0];
  projection.works = [workspace];
  workspace.session_agent_total = 2;
  workspace.works = [
    {
      id: "work-combined",
      title: "Combined Work",
      lifecycle_state: "paused",
      agents: [
        {
          session_id: "launch-1",
          agent_id: "codex",
          display_name: "Codex",
          status_category: "idle",
          sessions: [
            { agent_session_id: "conv-1", started_at: "2026-05-21T03:20:00Z", is_active: true },
          ],
        },
        {
          session_id: "launch-2",
          agent_id: "claude-code",
          display_name: "Claude Code",
          status_category: "idle",
          sessions: [
            { agent_session_id: "conv-2", started_at: "2026-05-21T05:00:00Z", is_active: false },
          ],
        },
      ],
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);
  surface.renderInto(fixture.body, fixture.windowData.id);

  const sessions = Array.from(
    fixture.body.querySelectorAll(".workspace-detail-session-id"),
    (node) => node.title,
  );
  assert.deepEqual(sessions, ["conv-1", "conv-2"]);
  const resumes = Array.from(
    fixture.body.querySelectorAll("[data-action='resume-session']"),
  );
  assert.deepEqual(
    resumes.map((button) => [button.dataset.sessionId, button.dataset.agentSessionId]),
    [
      ["launch-1", "conv-1"],
      ["launch-2", "conv-2"],
    ],
  );
  assert.equal(
    fixture.body.querySelector(".workspace-detail-more-sessions"),
    null,
    "rendered Agents must not also be counted as hidden sessions",
  );
});

test("Workspace list selection updates the detail pane", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, sampleProjection());

  surface.renderInto(fixture.body, fixture.windowData.id);

  const second = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="workspace-done"]',
  );
  second.click();

  const selected = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="workspace-done"]',
  );
  assert.equal(selected.getAttribute("aria-selected"), "true");
  const detailText = fixture.body
    .querySelector(".workspace-overview-detail-pane")
    .textContent.replace(/\s+/g, " ");
  assert.match(detailText, /Completed Workspace/);
  assert.match(detailText, /Already merged/);
});

test("each Work exposes one Continue work action with opaque Work identity (SPEC-2359 W-24)", () => {
  const projection = continuationProjection();
  const fixture = createFixture();
  const continued = [];
  const surface = createSurface(fixture, projection, {
    continueWork: (workId) => {
      continued.push({ workId });
      return true;
    },
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  // Producing continuation is a single Work-level intent. It never derives
  // authority from the nested gwt Session or provider conversation.
  assert.equal(
    fixture.body.querySelector("[data-action='resume-workspace']"),
    null,
    "Workspace header no longer carries a Resume button",
  );
  const actions = fixture.body.querySelectorAll("[data-action='continue-work']");
  assert.equal(actions.length, 1);
  assert.equal(actions[0].textContent, "Continue work");
  assert.equal(actions[0].dataset.workId, "work-opaque-1");
  assert.equal(actions[0].dataset.sessionId, undefined);
  actions[0].click();
  assert.deepEqual(continued, [{
    workId: "work-opaque-1",
  }]);
});

test("Work without Session history keeps one Continue work action and renders one fresh-continuation explanation (SPEC-2359 AS-91.7)", () => {
  const projection = continuationProjection();
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  const group = fixture.body.querySelector('[data-work-id="work-opaque-1"]');
  assert.equal(group.querySelectorAll('[data-action="continue-work"]').length, 1);
  assert.equal(group.querySelectorAll(".workspace-detail-session-empty").length, 0);
  assert.equal(group.querySelectorAll(".workspace-detail-session-guidance").length, 1);
  assert.equal(
    group.querySelector(".workspace-detail-session-guidance").textContent,
    "No previous session to open. \"Continue work\" starts a new one.",
  );
});

test("Work with mixed Agent history renders real Sessions without empty guidance (SPEC-2359 AS-91.8)", () => {
  const projection = continuationProjection();
  projection.active_works[0].works[0].agents = [
    {
      session_id: "empty-session",
      agent_id: "claude-code",
      display_name: "Claude Code",
      updated_at: "2026-07-26T03:00:00Z",
      status_category: "idle",
      sessions: [],
    },
    {
      session_id: "usable-session",
      agent_id: "codex",
      display_name: "Codex",
      updated_at: "2026-07-26T02:00:00Z",
      status_category: "idle",
      sessions: [{
        agent_session_id: "usable-conversation",
        started_at: "2026-07-26T02:00:00Z",
        is_active: true,
        resumable: true,
      }],
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  const group = fixture.body.querySelector('[data-work-id="work-opaque-1"]');
  assert.equal(group.querySelectorAll(".workspace-detail-session").length, 1);
  assert.equal(group.querySelectorAll(".workspace-detail-session-empty").length, 0);
  assert.equal(group.querySelectorAll(".workspace-detail-session-guidance").length, 0);
  assert.equal(
    group.querySelector('[data-action="resume-session"]').dataset.sessionId,
    "usable-session",
  );
});

test("Task-first Work layout separates purpose, producing intent, and lifecycle actions (SPEC-2359 US-91)", () => {
  const projection = continuationProjection({ sessions: [
    {
      agent_session_id: "conv-latest",
      started_at: "2026-07-26T02:00:00Z",
      is_active: true,
      resumable: true,
    },
  ] });
  const work = projection.active_works[0].works[0];
  projection.active_works[0].branch = "work/issue-2359";
  work.lifecycle_state = "paused";
  work.manual_close_allowed = true;
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  const group = fixture.body.querySelector('[data-work-id="work-opaque-1"]');
  const head = group.querySelector(".workspace-detail-work-head");
  const rail = group.querySelector(".workspace-detail-work-action-rail");
  assert.ok(head.querySelector(".workspace-detail-work-heading"));
  assert.ok(head.querySelector(".workspace-overview-lifecycle"));
  assert.equal(head.querySelector("button"), null, "purpose header is not an action row");
  assert.ok(rail, "Work actions have a dedicated rail");
  const continueWork = rail.querySelector('[data-action="continue-work"]');
  assert.ok(continueWork.classList.contains("primary"));
  assert.ok(rail.querySelector(".workspace-detail-work-actions"));
  assert.ok(
    rail.querySelector('[data-action="close-work-discard"]').classList.contains("destructive"),
  );
  assert.equal(
    group.querySelector('[data-action="resume-session"]').textContent,
    "Open session",
    "Session history does not compete with the producing Continue work intent",
  );
  assert.deepEqual(
    Array.from(
      fixture.body.querySelectorAll(".workspace-overview-detail-pane .wizard-button.primary"),
      (button) => button.dataset.action,
    ),
    ["continue-work"],
    "Continue work is the detail's sole producing primary; Launch Agent stays secondary",
  );
});

test("Work detail suppresses empty duplicates when the same Agent has a usable Session (SPEC-2359 AS-91.2)", () => {
  const projection = continuationProjection();
  projection.active_works[0].works[0].agents = [
    {
      session_id: "empty-newest",
      agent_id: "codex",
      display_name: "Codex",
      updated_at: "2026-07-26T03:00:00Z",
      status_category: "idle",
      sessions: [],
    },
    {
      session_id: "usable-session",
      agent_id: "Codex",
      display_name: "Codex",
      updated_at: "2026-07-26T02:00:00Z",
      status_category: "idle",
      sessions: [{
        agent_session_id: "usable-conversation",
        started_at: "2026-07-26T02:00:00Z",
        is_active: true,
        resumable: true,
      }],
    },
    {
      session_id: "empty-oldest",
      agent_id: "codex",
      display_name: "Codex",
      updated_at: "2026-07-26T01:00:00Z",
      status_category: "idle",
      sessions: [],
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session").length, 1);
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session-empty").length, 0);
  assert.equal(
    fixture.body.querySelector('[data-action="resume-session"]').dataset.sessionId,
    "usable-session",
  );
});

test("Work detail preserves punctuation-distinct custom Agent identities (SPEC-2359 FR-582)", () => {
  const projection = continuationProjection();
  projection.active_works[0].works[0].agents = [
    {
      session_id: "custom-hyphen-session",
      agent_id: "gemini-cli",
      display_name: "gemini-cli",
      updated_at: "2026-07-26T03:00:00Z",
      status_category: "idle",
      sessions: [{
        agent_session_id: "custom-hyphen-conversation",
        started_at: "2026-07-26T03:00:00Z",
        is_active: true,
        resumable: true,
      }],
    },
    {
      session_id: "custom-compact-session",
      agent_id: "gemini",
      display_name: "gemini",
      updated_at: "2026-07-26T02:00:00Z",
      status_category: "idle",
      sessions: [{
        agent_session_id: "custom-compact-conversation",
        started_at: "2026-07-26T02:00:00Z",
        is_active: true,
        resumable: true,
      }],
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  const group = fixture.body.querySelector('[data-work-id="work-opaque-1"]');
  assert.deepEqual(
    Array.from(
      group.querySelectorAll('[data-action="resume-session"]'),
      (button) => button.dataset.sessionId,
    ),
    ["custom-hyphen-session", "custom-compact-session"],
    "unknown custom IDs keep their trimmed command spelling; punctuation is identity-significant",
  );
});

test("Work detail collapses Grok Build builtin aliases into one Agent identity", () => {
  const projection = continuationProjection();
  projection.active_works[0].works[0].agents = [
    {
      session_id: "grok-empty-command",
      agent_id: "grok",
      display_name: "Grok Build",
      updated_at: "2026-08-13T03:00:00Z",
      status_category: "idle",
      sessions: [],
    },
    {
      session_id: "grok-usable-display",
      agent_id: "Grok Build",
      display_name: "Grok Build",
      updated_at: "2026-08-13T02:00:00Z",
      status_category: "idle",
      sessions: [{
        agent_session_id: "grok-conversation",
        started_at: "2026-08-13T02:00:00Z",
        is_active: true,
        resumable: true,
      }],
    },
    {
      session_id: "grok-empty-hyphen",
      agent_id: "grok-build",
      display_name: "Grok Build",
      updated_at: "2026-08-13T01:00:00Z",
      status_category: "idle",
      sessions: [],
    },
  ];
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session").length, 1);
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session-empty").length, 0);
  assert.equal(
    fixture.body.querySelector('[data-action="resume-session"]').dataset.sessionId,
    "grok-usable-display",
  );
});

test("Open session pending timeout keeps the pending label (SPEC-2359 FR-581)", () => {
  const projection = continuationProjection({ sessions: [{
    agent_session_id: "inspect-conversation",
    started_at: "2026-07-26T03:00:00Z",
    is_active: true,
    resumable: true,
  }] });
  const fixture = createFixture();
  const begins = [];
  const launchPending = {
    begin(key, label, operationId) {
      begins.push({ key, label, operationId });
      return true;
    },
    isPending() {
      return false;
    },
  };
  const surface = createSurface(fixture, projection, {
    launchPending,
  });

  surface.renderInto(fixture.body, fixture.windowData.id);
  fixture.body.querySelector('[data-action="resume-session"]').click();

  assert.equal(begins.length, 1);
  assert.equal(
    begins[0].label,
    "Open session",
    "timeout notices must not regress to the old Resume wording",
  );
});

test("discarded Work never exposes Continue work even when a legacy lifecycle is stale", () => {
  const projection = continuationProjection();
  projection.active_works[0].works[0].lifecycle_state = "active";
  projection.active_works[0].works[0].discarded = true;
  const fixture = createFixture();
  const surface = createSurface(fixture, projection);

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.equal(
    fixture.body.querySelectorAll("[data-action='continue-work']").length,
    0,
  );
});

test("Each Session row carries its own Resume that resumes that conversation (SPEC-2359)", () => {
  const projection = sampleProjection();
  // A Paused (resumable) Work whose conversation split into two Sessions. Each
  // Session row is a list element, so each gets its own Resume control.
  projection.works[0].agents[0].status_category = "idle";
  projection.works[0].agents[0].session_id = "work-launch-1";
  projection.works[0].agents[0].sessions = [
    { agent_session_id: "conv-older1111", started_at: "2026-05-21T03:20:00Z", is_active: false },
    { agent_session_id: "conv-latest2222", started_at: "2026-05-21T04:00:00Z", is_active: true },
  ];
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(fixture, projection, {
    send: (message) => sent.push(message),
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  // One Resume per Session row (list element), not one per Work and not on the
  // Workspace header.
  assert.equal(fixture.body.querySelector("[data-action='resume-workspace']"), null);
  assert.equal(fixture.body.querySelector("[data-action='resume-work']"), null);
  const resumes = Array.from(fixture.body.querySelectorAll("[data-action='resume-session']"));
  // User decision 2026-06-12: only the latest Session renders, so exactly one
  // Resume targeting the latest conversation.
  assert.equal(resumes.length, 1, "one Resume for the latest Session");
  assert.equal(resumes[0].dataset.sessionId, "work-launch-1");
  assert.equal(resumes[0].dataset.agentSessionId, "conv-latest2222");

  resumes[0].click();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, "resume_workspace_agent");
  assert.match(sent[0].operation_id, /^resume-/);
  assert.equal(sent[0].session_id, "work-launch-1");
  assert.equal(sent[0].agent_session_id, "conv-latest2222");
  assert.equal(Object.hasOwn(sent[0], "bounds"), false, "resume carries no window coordinates");
});

test("Non-resumable Sessions show no Resume control while Continue work owns fallback (SPEC-2359)", () => {
  const projection = continuationProjection({ sessions: [
    { agent_session_id: "conv-old", started_at: "2026-05-21T03:20:00Z", is_active: false, resumable: false },
    { agent_session_id: "conv-new", started_at: "2026-05-21T04:00:00Z", is_active: true, resumable: false },
  ] });
  const fixture = createFixture();
  const continued = [];
  const surface = createSurface(fixture, projection, {
    continueWork: (workId) => {
      continued.push({ workId });
      return true;
    },
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  // Only the latest Session renders (user decision 2026-06-12) and it
  // carries no Resume control because it is not resumable.
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session").length, 1);
  assert.equal(fixture.body.querySelector("[data-action='resume-session']"), null);

  assert.equal(
    fixture.body.querySelector("[data-action='resume-work']"),
    null,
    "fallback is not exposed as a second producing intent",
  );
  const continueButton = fixture.body.querySelector("[data-action='continue-work']");
  assert.ok(continueButton);
  continueButton.click();
  assert.equal(continued.length, 1);
  assert.equal(continued[0].workId, "work-opaque-1");
});

test("Workspace surface is a single fused view with no Work/Git Branches tab toggle (SPEC-2359)", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, sampleProjection());

  surface.renderInto(fixture.body, fixture.windowData.id);

  // The Work / Git Branches tab toggle and the separate branches section are gone.
  assert.equal(
    fixture.body.querySelectorAll("[data-work-tab]").length,
    0,
    "the Work/Git Branches tab toggle must be removed",
  );
  assert.equal(fixture.body.querySelector(".workspace-tab-group"), null);
  assert.equal(fixture.body.querySelector("[data-work-section='branches']"), null);
  assert.equal(fixture.body.querySelector(".workspace-branches-shell"), null);

  // The single fused surface keeps the Workspace List + Detail.
  assert.ok(fixture.body.querySelector(".workspace-overview-root"));
  assert.ok(fixture.body.querySelector(".workspace-overview-list-pane"));
  assert.ok(fixture.body.querySelector(".workspace-overview-detail-pane"));
});

test("Other renderWindows notifies the Issue owner to refresh", () => {
  const fixture = createFixture();
  let projection = null;
  const surface = createSurface(fixture, projection, {
    getActiveWorkProjection: () => projection,
  });

  surface.renderInto(fixture.body, fixture.windowData.id);
  assert.equal(
    fixture.body.querySelectorAll(".workspace-overview-row[data-workspace-id]").length,
    0,
  );

  projection = sampleProjection();
  projection.works = projection.works.map((item) => ({ ...item, linked_issue_numbers: [] }));
  surface.renderWindows();

  const rows = Array.from(
    fixture.body.querySelectorAll(".workspace-overview-row[data-workspace-id]"),
  );
  assert.deepEqual(
    rows.map((row) => row.dataset.workspaceId),
    ["workspace-current", "workspace-done"],
  );
});

test("Merged Workspace without a cleanup candidate does not claim it is safe to delete", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, {
    id: "cleanup-projection",
    title: "Cleanup projection",
    status_category: "idle",
    active_work_count: 1,
    active_works: [
      {
        id: "work-live-cwd",
        title: "work/20260616-0203",
        status_category: "idle",
        lifecycle_state: "paused",
        merged_into_base: true,
        cleanup_candidate: null,
        branch: "work/20260616-0203",
        worktree_path: "/repo/work/20260616-0203",
        agents: [],
      },
    ],
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-live-cwd"]',
  );
  assert.ok(row, "expected the merged Workspace row to remain visible");
  assert.match(row.textContent, /Merged/, "merged badge remains visible");
  const detailText = fixture.body
    .querySelector(".workspace-overview-detail-pane")
    .textContent.replace(/\s+/g, " ");
  assert.doesNotMatch(detailText, /safe to delete/i);
  assert.equal(
    fixture.body.querySelector("[data-action='cleanup-merged-workspace']"),
    null,
  );
  const bulk = fixture.body.querySelector("[data-action='cleanup-merged-workspaces']");
  assert.ok(bulk, "header cleanup control remains visible");
  assert.match(bulk.textContent, /Clean up what is finished \(0\)/);
  assert.equal(bulk.disabled, true);
});

test("Work surface renders a lifecycle_state badge on each Work row (SPEC-2359 W-12 FR-351)", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, {
    id: "lifecycle-projection",
    title: "Lifecycle projection",
    status_category: "active",
    active_work_count: 2,
    active_works: [
      {
        id: "work-active",
        title: "Active Work",
        status_category: "active",
        lifecycle_state: "active",
        agents: [],
      },
      {
        id: "work-paused",
        title: "Paused Work",
        status_category: "idle",
        lifecycle_state: "paused",
        agents: [],
      },
    ],
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const activeRow = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-active"]',
  );
  const pausedRow = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-paused"]',
  );
  const activeBadge = activeRow.querySelector(".workspace-overview-lifecycle");
  const pausedBadge = pausedRow.querySelector(".workspace-overview-lifecycle");
  assert.ok(activeBadge, "expected each Work row to render a lifecycle_state badge");
  assert.equal(activeBadge.textContent, "Active");
  assert.equal(activeBadge.dataset.lifecycle, "active");
  assert.equal(pausedBadge.textContent, "Paused");
  assert.equal(pausedBadge.dataset.lifecycle, "paused");
});

test("Paused child Work Done sends close_work for the child identity", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(fixture, {
    id: "lifecycle-projection",
    title: "Lifecycle projection",
    status_category: "active",
    active_work_count: 1,
    active_works: [
      {
        id: "workspace-work-shared",
        title: "Shared branch",
        status_category: "idle",
        lifecycle_state: "paused",
        agents: [],
        works: [{
          id: "work-paused",
          title: "Paused Work",
          status_category: "idle",
          status_text: "Paused",
          lifecycle_state: "paused",
          manual_close_allowed: true,
          agents: [],
        }],
      },
    ],
  }, { send: (message) => sent.push(message) });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const doneButton = fixture.body.querySelector("[data-action='close-work-done']");
  assert.ok(doneButton, "expected a Done action on the selected Work detail");
  doneButton.click();
  assert.deepEqual(sent, [
    { kind: "close_work", work_id: "work-paused", close_kind: "done" },
  ]);
});

test("Done waits for gwt's answer and can be pressed again after a refusal", () => {
  const fixture = createFixture(), sent = [];
  const launchPending = createLaunchPendingController({ setTimeoutFn: () => 1, clearTimeoutFn() {},
    onChange: () => surface.renderInto(fixture.body, fixture.windowData.id) });
  const surface = createSurface(fixture, {
    id: "p", title: "P", status_category: "active", active_work_count: 1,
    active_works: [{ id: "shared", title: "Shared", status_category: "idle", lifecycle_state: "paused", agents: [],
      works: [{ id: "work-paused", title: "Paused Work", status_category: "idle", lifecycle_state: "paused", manual_close_allowed: true, agents: [] }] }],
  }, { send: message => sent.push(message), launchPending });
  surface.renderInto(fixture.body, fixture.windowData.id);
  const done = () => fixture.body.querySelector("[data-action='close-work-done']");
  done().click();
  assert.equal(done().getAttribute("aria-busy"), "true");
  done().click();
  assert.equal(sent.length, 1);
  launchPending.settle("close:work-paused");
  assert.equal(done().getAttribute("aria-busy"), null);
  done().click();
  assert.equal(sent.length, 2);
});

test("Paused child Work Discard sends close_work for the child identity", async () => {
  const fixture = createFixture();
  const asked = [];
  let answer = false;
  const sent = [];
  const surface = createSurface(fixture, {
    id: "lifecycle-projection",
    title: "Lifecycle projection",
    status_category: "active",
    active_work_count: 1,
    active_works: [
      {
        id: "workspace-work-shared",
        title: "Shared branch",
        status_category: "idle",
        lifecycle_state: "paused",
        agents: [],
        works: [{
          id: "work-paused",
          title: "Paused Work",
          status_category: "idle",
          status_text: "Paused",
          lifecycle_state: "paused",
          manual_close_allowed: true,
          agents: [],
        }],
      },
    ],
  }, { send: (message) => sent.push(message), confirm: async message => { asked.push(message); return answer; } });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const discardButton = fixture.body.querySelector("[data-action='close-work-discard']");
  assert.ok(discardButton, "expected a Discard action on the selected Work detail");
  discardButton.click();
  await new Promise(setImmediate);
  assert.deepEqual(sent, [], "a stray press decides nothing");
  assert.match(asked[0], /cannot be continued/);
  answer = true;
  discardButton.click();
  await new Promise(setImmediate);
  assert.deepEqual(sent, [
    { kind: "close_work", work_id: "work-paused", close_kind: "discarded" },
  ]);
});

test("Workspace header is read-only and operations belong to target contexts", () => {
  const fixture = createFixture();
  const sent = [];
  const cleanupCalls = [];
  const surface = createSurface(
    fixture,
    {
      id: "projection",
      title: "projection",
      status_category: "idle",
      active_works: [{
        id: "workspace-work-shared",
        title: "Shared branch",
        branch: "work/shared",
        worktree_path: "/repo/work/shared",
        status_category: "active",
        lifecycle_state: "active",
        cleanup_candidate: {
          branch: "work/shared",
          worktree_path: "/repo/work/shared",
          reason: "no_changes",
        },
        agents: [],
        works: [
          {
            id: "work-paused",
            title: "Paused Work",
            status_category: "idle",
            status_text: "Paused",
            lifecycle_state: "paused",
            manual_close_allowed: true,
            agents: [],
          },
          {
            id: "work-live",
            title: "Live Work",
            status_category: "active",
            status_text: "Running",
            lifecycle_state: "active",
            manual_close_allowed: false,
            close_blocked_reason: "live_agent",
            agents: [],
          },
        ],
      }],
      agents: [],
    },
    {
      send: (message) => sent.push(message),
      openWorkspaceCleanup: (candidate) => cleanupCalls.push(candidate),
    },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.equal(
    fixture.body.querySelectorAll(".workspace-detail-header button").length,
    0,
    "Workspace header is read-only",
  );
  assert.ok(
    fixture.body.querySelector('[data-section="branch-context"] [data-action="launch-workspace"]'),
    "Launch belongs to branch context",
  );
  assert.ok(
    fixture.body.querySelector('[data-section="worktree-context"] [data-action="cleanup-merged-workspace"]'),
    "Clean Up belongs to worktree context",
  );
  const paused = fixture.body.querySelector('[data-work-id="work-paused"]');
  assert.ok(paused.querySelector('[data-action="close-work-done"]'));
  assert.ok(paused.querySelector('[data-action="close-work-discard"]'));
  const live = fixture.body.querySelector('[data-work-id="work-live"]');
  assert.equal(live.querySelector('[data-action="close-work-done"]').disabled, true);
  assert.equal(live.querySelector('[data-action="close-work-discard"]').disabled, true);

  paused.querySelector('[data-action="close-work-done"]').click();
  assert.deepEqual(sent.at(-1), {
    kind: "close_work",
    work_id: "work-paused",
    close_kind: "done",
  });
  fixture.body
    .querySelector('[data-section="worktree-context"] [data-action="cleanup-merged-workspace"]')
    .click();
  assert.equal(cleanupCalls.length, 1);
});

function sampleProjection() {
  return {
    id: "workspace-current",
    title: "Quiet Work UI redesign",
    status_category: "active",
    status_text: "Current work is active",
    summary: "Mona Sans body copy should carry the work summary.",
    progress_summary:
      "Reworked the Workspace list into a purpose-first surface and split current status from cumulative progress.",
    owner: "SPEC-2356",
    branch: "work/20260521-0234",
    worktree_path: "/repo/work/20260521-0234",
    pr_number: 2847,
    pr_url: "https://github.com/akiojin/gwt/pull/2847",
    pr_state: "open",
    board_refs: ["board-claim-1"],
    lifecycle_stage: "active",
    agents: [
      {
        session_id: "agent-current",
        display_name: "Codex",
        status_category: "active",
        title_summary: "Workspace list detail",
        current_focus: "Implement list detail shell",
      },
    ],
    events: [
      {
        id: "evt-start",
        kind: "start",
        title: "Start Workspace",
        summary: "Started Quiet Work UI implementation.",
        updated_at: "2026-05-21T03:20:00Z",
        board_entry_id: "board-claim-1",
      },
    ],
    works: [
      {
        id: "workspace-current",
        title: "Release Notes cleanup",
        intent: "Quiet Work UI redesign",
        summary: "Mona Sans body copy should carry the work summary.",
        progress_summary:
          "Reworked the Workspace list into a purpose-first surface and split current status from cumulative progress.",
        owner: "SPEC-2356",
        status_category: "active",
        lifecycle_stage: "active",
        next_action: "Resolve blocker",
        blocked_reason: "Resolve blocker",
        branch: "work/20260521-0234",
        worktree_path: "/repo/work/20260521-0234",
        pr_number: 2847,
        pr_url: "https://github.com/akiojin/gwt/pull/2847",
        pr_state: "open",
        board_refs: ["board-claim-1"],
        agents: [
          {
            session_id: "agent-current",
            display_name: "Codex",
            status_category: "active",
            title_summary: "Workspace list detail",
            current_focus: "Implement list detail shell",
          },
        ],
        events: [
          {
            id: "evt-start",
            kind: "start",
            title: "Start Workspace",
            summary: "Started Quiet Work UI implementation.",
            updated_at: "2026-05-21T03:20:00Z",
            board_entry_id: "board-claim-1",
          },
        ],
      },
      {
        id: "workspace-done",
        title: "Completed Workspace",
        summary: "Already merged.",
        owner: "Issue #2780",
        status_category: "done",
        lifecycle_stage: "done",
        agents: [],
        events: [],
      },
    ],
    unassigned_agents: [
      {
        session_id: "session-unassigned",
        display_name: "Codex",
        status_category: "active",
        affiliation_status: "unassigned",
        branch: "work/20260511-0100",
      },
    ],
  };
}

function continuationProjection({ sessions = [] } = {}) {
  return {
    id: "continuation-projection",
    title: "Continuation projection",
    status_category: "idle",
    active_work_count: 1,
    active_works: [{
      id: "workspace-continuation",
      title: "Continuation workspace",
      status_category: "idle",
      lifecycle_state: "paused",
      agents: [],
      works: [{
        id: "work-opaque-1",
        title: "Continuation Work",
        status_category: "idle",
        lifecycle_state: "done",
        agents: [{
          session_id: "work-launch-1",
          display_name: "Codex",
          status_category: "idle",
          sessions,
        }],
      }],
    }],
    agents: [],
  };
}

function createFixture() {
  const { document, window } = parseHTML(`
    <div id="workspace-window">
      <div class="window-body"></div>
    </div>
  `);
  const windowElement = document.getElementById("workspace-window");
  const body = windowElement.querySelector(".window-body");
  const windowData = { id: "workspace-1", preset: "issues" };
  return {
    document,
    window,
    body,
    windowData,
    windowMap: new Map([[windowData.id, windowElement]]),
  };
}

function createSurface(fixture, projection, overrides = {}) {
  const workspace = {
    title: "gwt",
    windows: [fixture.windowData],
  };
  const withAuthority = (value) => {
    if (!value) return value;
    return { ...value, linked_issue_numbers: value.linked_issue_numbers ?? [],
      ...Object.fromEntries(["active_works", "works", "workspaces", "work_items", "journal_entries"]
        .filter((key) => Array.isArray(value[key]))
        .map((key) => [key, value[key].map(withAuthority)])),
    };
  };
  const surface = createIssueOtherSurface({
    activeWorkspace: () => workspace,
    agentStatusLabel: (status) => String(status || "unknown"),
    getActiveWorkProjection: () => withAuthority(projection),
    openWorkspaceCleanup() {},
    send() {},
    windowMap: fixture.windowMap,
    onChanged: (windowId) => surface.renderInto(fixture.body, windowId),
    ...overrides,
  });
  return surface;
}

function createNode(document, tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function rowIdsInList(fixture) {
  return Array.from(
    fixture.body.querySelectorAll(".workspace-overview-list .workspace-overview-row[data-workspace-id]"),
    (row) => row.dataset.workspaceId,
  );
}

// SPEC-2359 W-15 (FR-379 follow-up, user verification 2026-06-10): a
// Workspace whose record has no Work (e.g. a backfilled worktree) must stay
// actionable — the detail offers a Launch control that opens the launch
// wizard prefilled with the Workspace's branch (a new Work joining this
// Workspace), instead of a dead "No Work yet" placeholder.
test("sessionless Workspace offers a Launch control that opens Start by hand for its branch", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-foo-12345678",
          title: "work/foo",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/foo",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send: (message) => sent.push(message), startByHand: options => sent.push(options) },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const launch = fixture.body.querySelector('[data-action="launch-workspace"]');
  assert.ok(launch, "sessionless Workspace detail must offer a Launch control");
  launch.click();
  assert.deepEqual(sent, [{ branch: "work/foo" }]);
});

// W-21: Launch is a branch operation. A backfilled row whose title IS the
// branch name must not repeat the same string as subtitle meta.
test("Launch control lives in branch context and duplicate branch meta is suppressed", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-foo-12345678",
          title: "work/foo",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/foo",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const launch = fixture.body.querySelector('[data-action="launch-workspace"]');
  assert.ok(launch, "Launch Agent control must exist");
  assert.ok(
    launch.closest('[data-section="branch-context"]'),
    "Launch Agent belongs to branch context",
  );

  const row = fixture.body.querySelector(".workspace-overview-row[data-workspace-id]");
  const title = row.querySelector(".workspace-overview-row-title").textContent.trim();
  const metaTexts = Array.from(
    row.querySelectorAll(".workspace-overview-row-meta span"),
  ).map((el) => el.textContent.trim());
  assert.equal(title, "work/foo");
  assert.ok(
    !metaTexts.includes("work/foo"),
    `branch meta must be suppressed when identical to the title: ${JSON.stringify(metaTexts)}`,
  );
});

// SPEC-2359 W-15 (user design decision 2026-06-10): the Workspace list is a
// branch list — the row title and the detail heading show the branch (the
// place), while the record's own title (work summary) moves to the meta line
// and the detail subtitle. Work / Session contents live inside the detail.
test("Workspace rows are titled by work purpose with the branch as the sub-line (SPEC-3075)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-develop-7ea5aa57",
          title: "Tray Copy URL polish",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "develop",
          owner: "SPEC-2359",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(".workspace-overview-row[data-workspace-id]");
  assert.equal(
    row.querySelector(".workspace-overview-row-title").textContent.trim(),
    "Tray Copy URL polish",
    "row primary label is the work purpose (what work was running)",
  );
  const metaTexts = Array.from(
    row.querySelectorAll(".workspace-overview-row-meta span"),
  ).map((el) => el.textContent.trim());
  assert.ok(
    metaTexts.includes("develop"),
    `branch moves to the meta sub-line: ${JSON.stringify(metaTexts)}`,
  );
  assert.ok(
    metaTexts.includes("SPEC-2359"),
    `owner stays on the meta line: ${JSON.stringify(metaTexts)}`,
  );

  const heading = fixture.body.querySelector(".workspace-detail-title");
  assert.equal(
    heading.textContent.trim(),
    "Tray Copy URL polish",
    "detail heading is the work purpose (matches the rail)",
  );
  const subtitleText = fixture.body
    .querySelector(".workspace-detail-subtitle")
    .textContent;
  assert.match(subtitleText, /develop/, "detail subtitle carries the branch (the place)");
});

// SPEC-3075 FR-001 / US-1: the rail label is the Work *purpose* (identity).
// A Board-body status snapshot (the demoted `summary`) must never be promoted
// to the row label even when the Work has no recorded title — otherwise the
// list reads as a stream of status reports ("Deployed PR #3007") instead of
// "what is this Work about". The purpose falls back to the owner identity, not
// the status text.
test("Workspace rail never promotes a status snapshot to the row label (SPEC-3075 FR-001)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-status-only",
          // No title (purpose) recorded — only a status snapshot in summary.
          summary: "Deployed PR #3007 to production",
          status_text: "Deployed PR #3007 to production",
          owner: "SPEC-3075",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260612-1405",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(".workspace-overview-row[data-workspace-id]");
  // The status snapshot must not surface as a label anywhere on the row.
  assert.ok(
    !row.textContent.includes("Deployed PR #3007"),
    `status snapshot must not become a row label: ${row.textContent}`,
  );
  // With no recorded purpose, the owner is the purpose anchor and becomes the
  // primary label (never the status snapshot).
  assert.equal(
    row.querySelector(".workspace-overview-row-title").textContent.trim(),
    "SPEC-3075",
    "owner identity is the purpose fallback for the primary label",
  );
});

// SPEC-3075: the backend-derived work_summary (the agent-declared title-summary
// purpose, "what work was running") is the row's primary label; the branch (the
// Workspace place) is demoted to the meta sub-line.
test("Workspace rail leads with the work_summary purpose and demotes the branch (SPEC-3075)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-3075",
          title: "work/20260612-1405",
          work_summary: "Work 要約を目的第一に再構成",
          owner: "SPEC-3075",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260612-1405",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(".workspace-overview-row[data-workspace-id]");
  assert.equal(
    row.querySelector(".workspace-overview-row-title").textContent.trim(),
    "Work 要約を目的第一に再構成",
    "primary label is the work_summary purpose",
  );
  const metaTexts = Array.from(
    row.querySelectorAll(".workspace-overview-row-meta span"),
  ).map((el) => el.textContent.trim());
  assert.ok(
    metaTexts.includes("work/20260612-1405"),
    `branch is demoted to the meta sub-line: ${JSON.stringify(metaTexts)}`,
  );
});

// SPEC-3075 FR-001 / FR-002: the detail must not render a Purpose section that
// only echoes the branch heading. A Work with no owner and whose recorded
// title is just its branch (backfilled rows) has no purpose distinct from the
// heading, so the "Purpose" section is omitted rather than repeating the branch.
test("Workspace detail omits a Purpose that only repeats the branch (SPEC-3075)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-branch-only",
          title: "work/20260614-0444",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260614-0444",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const sectionTitles = Array.from(
    fixture.body.querySelectorAll(".workspace-detail-section-title"),
    (node) => node.textContent,
  );
  assert.ok(
    !sectionTitles.includes("Purpose"),
    `Purpose section must be omitted when it only echoes the branch: ${JSON.stringify(sectionTitles)}`,
  );
});

// SPEC-3075 US-1 / US-2: a recorded title can be a gwt-* skill name (resume
// events fill it with the agent's running skill). That is not a purpose, so the
// detail Purpose and the rail/detail meta show the owner identity instead — the
// skill name never surfaces as what the Work is about.
test("Workspace purpose shows the owner, not a gwt-* skill-name title (SPEC-3075)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-skill-title",
          title: "gwt-manage-pr",
          owner: "SPEC-2359",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260610-0120",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const detail = fixture.body.querySelector(".workspace-overview-detail-pane");
  // The purpose is the detail heading; a gwt-* skill name is not a purpose, so
  // the owner identity anchors the heading instead.
  const heading = detail.querySelector(".workspace-detail-title");
  assert.equal(heading.textContent.trim(), "SPEC-2359", "purpose heading is the owner identity");
  assert.ok(
    !detail.textContent.includes("gwt-manage-pr"),
    "the gwt-* skill name must not surface anywhere in the detail",
  );
});

// SPEC-3075 US-1: backfill paths can leave the recorded title as a raw
// work-item id (e.g. "work-work-20260601-0908-9ffe416f"). An identifier is not
// a purpose, so it must never surface as the rail label or the detail purpose.
test("Workspace purpose drops a raw work-item id title (SPEC-3075)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-20260601-0908-9ffe416f",
          title: "work-work-20260601-0908-9ffe416f",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260601-0908",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(".workspace-overview-row[data-workspace-id]");
  const metaTexts = Array.from(
    row.querySelectorAll(".workspace-overview-row-meta span"),
  ).map((el) => el.textContent.trim());
  assert.ok(
    !metaTexts.some((text) => text.includes("9ffe416f")),
    `a raw work-item id must not become the rail label: ${JSON.stringify(metaTexts)}`,
  );
  const sectionTitles = Array.from(
    fixture.body.querySelectorAll(".workspace-detail-section-title"),
    (node) => node.textContent,
  );
  assert.ok(
    !sectionTitles.includes("Purpose"),
    "Purpose section is omitted when the only title is a raw work-item id",
  );
});

// SPEC-2359 W-16 (FR-402): the agents list is capped on the wire; the detail
// Work section renders "+N more sessions" from session_agent_total so the
// user can tell more ledger sessions exist beyond the rendered ones.
test("detail shows '+N more sessions' when session_agent_total exceeds rendered agents", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-develop-7ea5aa57",
          title: "develop",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "develop",
          active_agents: 0,
          blocked_agents: 0,
          session_agent_total: 20,
          agents: Array.from({ length: 8 }, (_, index) => ({
            session_id: `sess-${index}`,
            agent_id: "claude",
            display_name: `Claude ${index}`,
            affiliation_status: "assigned",
            status_category: "idle",
            updated_at: "2026-06-10T12:00:00Z",
            sessions: [],
          })),
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const more = fixture.body.querySelector(".workspace-detail-more-sessions");
  assert.ok(more, "expected the more-sessions label");
  assert.equal(more.textContent.trim(), "+12 more sessions");
});

// User verification (2026-06-11): a Workspace WITH existing Works must still
// offer a way to launch a NEW agent on its branch (a new Work joining the
// Workspace) — previously the Launch control only existed in the empty state.
test("Workspace with existing Works still offers a Launch control", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-develop-7ea5aa57",
          title: "develop",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "develop",
          active_agents: 0,
          blocked_agents: 0,
          agents: [
            {
              session_id: "sess-1",
              agent_id: "claude",
              display_name: "Claude Code",
              affiliation_status: "assigned",
              status_category: "idle",
              updated_at: "2026-06-10T12:00:00Z",
              sessions: [],
            },
          ],
        },
      ],
      agents: [],
    },
    { send: (message) => sent.push(message), startByHand: options => sent.push(options) },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const launch = fixture.body.querySelector('[data-action="launch-workspace"]');
  assert.ok(launch, "Launch control must exist even when Works are present");
  launch.click();
  assert.deepEqual(sent.at(-1), { branch: "develop" });

  const actions = fixture.body.querySelector('[data-section="branch-context"]');
  assert.ok(actions, "branch context must exist");
  assert.equal(
    actions.querySelector('[data-action="launch-workspace"]')?.dataset?.action,
    "launch-workspace",
    "Launch Agent is owned by branch context",
  );
  assert.equal(
    fixture.body.querySelectorAll('[data-action="launch-workspace"]').length,
    1,
    "exactly one Launch control — no duplicate after the Work list",
  );
  assert.equal(
    fixture.body.querySelector(".workspace-detail-launch-row"),
    null,
    "the post-list 'Start a new agent' row is gone",
  );
});

// User verification (2026-06-12) + SPEC-2359 US-78: "Safe to delete" must
// come with an actual delete action, but only when the backend supplied a
// cleanup candidate after applying the live-agent guard.
test("merged Workspace detail offers Clean Up only from a backend cleanup candidate", () => {
  const fixture = createFixture();
  const cleanupCalls = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-merged-12345678",
          title: "work/merged",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/merged",
          merged_into_base: true,
          cleanup_candidate: {
            branch: "work/merged",
            reason: "pr_merged",
            default_delete_remote: false,
            remote_delete_available: true,
          },
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    {
      send() {},
      openWorkspaceCleanup: (candidate) => cleanupCalls.push(candidate),
    },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const cleanup = fixture.body.querySelector(
    '[data-section="worktree-context"] [data-action="cleanup-merged-workspace"]',
  );
  assert.ok(cleanup, "merged Workspace must offer a Clean Up action");
  cleanup.click();
  assert.equal(cleanupCalls.length, 1);
  assert.equal(cleanupCalls[0]?.branch, "work/merged");
});

test("merged Workspace without cleanup candidate does not offer Clean Up", () => {
  const fixture = createFixture();
  const cleanupCalls = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-live-12345678",
          title: "work/live",
          status_category: "active",
          lifecycle_state: "active",
          branch: "work/live",
          merged_into_base: true,
          active_agents: 1,
          blocked_agents: 0,
          agents: [
            {
              session_id: "session-live",
              display_name: "Codex",
              status_category: "active",
            },
          ],
        },
      ],
      agents: [],
    },
    {
      send() {},
      openWorkspaceCleanup: (candidate) => cleanupCalls.push(candidate),
    },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const cleanup = [...fixture.body.querySelectorAll(".workspace-detail-actions button")]
    .find((button) => button.textContent.trim() === "Clean up");
  assert.equal(cleanup, undefined);
  assert.equal(cleanupCalls.length, 0);
});

test("blocked cleanup Workspace shows a disabled Clean Up action with a reason", () => {
  const fixture = createFixture();
  const cleanupCalls = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-live-12345678",
          title: "work/live",
          status_category: "active",
          lifecycle_state: "active",
          branch: "work/live",
          merged_into_base: true,
          cleanup_blocked_reason: "live_agent",
          active_agents: 1,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    {
      send() {},
      openWorkspaceCleanup: (candidate) => cleanupCalls.push(candidate),
    },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const cleanup = fixture.body.querySelector("[data-action='cleanup-blocked-workspace']");
  assert.ok(cleanup, "eligible-but-blocked Workspace still shows Clean Up");
  assert.equal(cleanup.disabled, true);
  assert.match(cleanup.title, /agent/i);
  cleanup.click();
  assert.equal(cleanupCalls.length, 0);
});

test("no-changes cleanup candidate shows Clean Up and no-changes detail signal", () => {
  const fixture = createFixture();
  const cleanupCalls = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-no-changes-12345678",
          title: "work/no-changes",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/no-changes",
          cleanup_candidate: {
            branch: "work/no-changes",
            reason: "no_changes",
            default_delete_remote: false,
            remote_delete_available: true,
          },
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    {
      send() {},
      openWorkspaceCleanup: (candidate) => cleanupCalls.push(candidate),
    },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  assert.match(
    fixture.body.querySelector(".workspace-detail-subtitle").textContent,
    /No changes — safe to delete/,
  );
  const cleanup = fixture.body.querySelector("[data-action='cleanup-merged-workspace']");
  assert.ok(cleanup, "no-changes Workspace must offer Clean Up");
  cleanup.click();
  assert.equal(cleanupCalls.length, 1);
  assert.equal(cleanupCalls[0]?.reason, "no_changes");
});

// User verification 2026-06-26: merged and no-changes local branches need a
// BULK cleanup path. The list header offers "Clean Up Ready (N)" that opens
// the cleanup flow with every enabled backend-vetted row preselected.
test("list header offers bulk Clean Up Ready for enabled cleanup Workspaces", () => {
  const fixture = createFixture();
  const cleanupCalls = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 3,
      active_works: [
        {
          id: "work-work-a-12345678",
          title: "work/a",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/a",
          merged_into_base: true,
          done_equivalent: true,
          cleanup_candidate: {
            branch: "work/a",
            reason: "pr_merged",
            default_delete_remote: false,
            remote_delete_available: true,
          },
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
        {
          id: "work-work-b-12345678",
          title: "work/b",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/b",
          merged_into_base: false,
          cleanup_candidate: {
            branch: "work/b",
            reason: "no_changes",
            default_delete_remote: false,
            remote_delete_available: true,
          },
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
        {
          id: "work-work-live-12345678",
          title: "work/live",
          status_category: "active",
          lifecycle_state: "active",
          branch: "work/live",
          merged_into_base: true,
          cleanup_blocked_reason: "live_agent",
          active_agents: 1,
          blocked_agents: 0,
          agents: [
            {
              session_id: "session-live",
              display_name: "Codex",
              status_category: "active",
            },
          ],
        },
        {
          id: "work-work-open-12345678",
          title: "work/open",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/open",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    {
      send() {},
      openWorkspaceCleanup: (candidates) => cleanupCalls.push(candidates),
    },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const bulk = fixture.body.querySelector('[data-action="cleanup-merged-workspaces"]');
  assert.ok(bulk, "bulk Clean Up Ready control must exist");
  assert.match(bulk.textContent, /Clean up what is finished \(2\)/);
  bulk.click();
  assert.equal(cleanupCalls.length, 1);
  const branches = cleanupCalls[0].map((candidate) => candidate.branch).sort();
  assert.deepEqual(branches, ["work/a", "work/b"]);
});

test("list header keeps bulk Clean Up Ready visible but disabled without cleanup Workspaces", () => {
  const fixture = createFixture();
  const cleanupCalls = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 2,
      active_works: [
        {
          id: "work-work-open-12345678",
          title: "work/open",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/open",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
        {
          id: "work-work-live-12345678",
          title: "work/live",
          status_category: "active",
          lifecycle_state: "active",
          branch: "work/live",
          active_agents: 1,
          blocked_agents: 0,
          agents: [
            {
              session_id: "session-live",
              display_name: "Codex",
              status_category: "active",
            },
          ],
        },
      ],
      agents: [],
    },
    {
      send() {},
      openWorkspaceCleanup: (candidates) => cleanupCalls.push(candidates),
    },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const bulk = fixture.body.querySelector('[data-action="cleanup-merged-workspaces"]');
  assert.ok(bulk, "bulk Clean Up Ready control must stay visible even at 0");
  assert.match(bulk.textContent, /Clean up what is finished \(0\)/);
  assert.equal(bulk.disabled, true, "bulk cleanup is disabled when there are no targets");
  assert.equal(
    bulk.title,
    "Nothing here can be cleaned up now",
    "disabled cleanup explains that no targets are available",
  );
  bulk.click();
  assert.equal(cleanupCalls.length, 0);
});

// SPEC-2359 W16-4 (FR-391 / SC-262): a merged-and-stale Workspace presents
// as derived Done — badge "Done" with data-derived marking it apart from an
// explicit close — and never as Active/Paused.
test("done-equivalent Workspace presents as derived Done, not Paused", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-merged-12345678",
          title: "work/merged",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/merged",
          merged_into_base: true,
          done_equivalent: true,
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const badge = fixture.body.querySelector(".workspace-overview-lifecycle");
  assert.equal(badge.textContent, "Done", "derived Done presents as Done");
  assert.equal(badge.dataset.lifecycle, "done");
  assert.equal(badge.dataset.derived, "true", "distinct from an explicit close");
});

// SPEC-2359 W16-3 (FR-390): a fetched-remote-only Workspace shows a Remote
// badge; the Launch Agent header action still opens "Start by hand" with
// the branch prefilled (worktree materializes on demand) and rendering the
// badge sends nothing.
test("remote-only Workspace shows the Remote badge and keeps the prefilled Launch", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-fetched-12345678",
          title: "work/fetched",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/fetched",
          remote_only: true,
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send: (message) => sent.push(message), startByHand: options => sent.push(options) },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const badge = fixture.body.querySelector(".workspace-overview-remote");
  assert.ok(badge, "Remote badge renders for remote-only rows");
  assert.equal(badge.textContent, "Remote");
  assert.equal(
    fixture.body.querySelectorAll(".workspace-overview-lifecycle").length,
    0,
    "remote environment absence must not be shown as a local Paused/Closed lifecycle",
  );
  assert.equal(
    fixture.body.querySelector(".workspace-overview-row").dataset.attention,
    "remote",
  );
  assert.equal(sent.length, 0, "rendering generates no events (FR-381/FR-390)");

  const launch = fixture.body.querySelector('[data-action="launch-workspace"]');
  assert.ok(launch, "Launch Agent stays available for remote-only rows");
  launch.click();
  assert.deepEqual(sent.at(-1), { branch: "work/fetched" });
});

// SPEC-2359 US-83 (UX revision 2026-06-24): eligible existing remote branches
// the user can start work on are NOT a separate "Start work on a branch"
// section — they fold into the same Workspace list as ordinary rows carrying
// the shared "Remote" tag. A branch already represented by a real Workspace is
// de-duped away; the row's ▶ opens the sheet "Start by hand" on the branch.
test("eligible remote branches render as unified Workspace rows tagged Remote", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-local",
          title: "Local paused work",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/local-1",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send: (message) => sent.push(message), startByHand: options => sent.push(options) },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  // Before any backend response the list holds only the local work.
  assert.deepEqual(rowIdsInList(fixture), ["work-local"]);

  // Backend reports eligible origin branches (raw origin/ refs). One duplicates
  // the existing local work and must be de-duped away.
  surface.applyRemoteStartWorkBranches({
    id: fixture.windowData.id,
    branches: ["origin/feature-foo", "origin/feature/bar", "origin/work/local-1"],
  });

  // No separate remote-branch section — the rows live in the unified list.
  // (Assert via count, not element === null, so a failure compares numbers
  // instead of inspecting a circular linkedom node.)
  assert.equal(
    fixture.body.querySelectorAll(".workspace-overview-remote-branches").length,
    0,
    "the separate 'Start work on a branch' section is gone",
  );

  assert.deepEqual(
    rowIdsInList(fixture),
    ["remote-start:feature-foo", "remote-start:feature/bar", "work-local"],
    "eligible remote branches join the list as rows; a duplicate of a real work is dropped",
  );

  // The headline still counts real Workspaces only; startable remote branches
  // are a separate count, so "N Workspaces" never conflates the two.
  assert.equal(
    fixture.body.querySelector(".issue-other-summary").textContent,
    "Work without a task (3)",
  );

  const remoteRow = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="remote-start:feature-foo"]',
  );
  assert.equal(
    remoteRow.dataset.attention,
    "remote",
    "a startable remote branch stays Remote instead of guessing a local Paused state",
  );
  const tag = remoteRow.querySelector(".workspace-overview-remote");
  assert.ok(tag, "the row carries the shared Remote tag");
  assert.equal(tag.textContent, "Remote");
  assert.equal(
    remoteRow.querySelector(".workspace-overview-row-title").textContent,
    "feature-foo",
    "the displayed name strips the origin/ prefix",
  );
  // A never-started branch must NOT read as "Paused" — the Remote tag is its
  // only state marker, so the lifecycle badge is suppressed for startable rows.
  assert.equal(
    remoteRow.querySelectorAll(".workspace-overview-lifecycle").length,
    0,
    "startable remote rows do not show a (misleading) Paused lifecycle badge",
  );

  // ▶ opens the sheet "Start by hand" on the branch.
  sent.length = 0;
  remoteRow.querySelector('[data-action="launch-workspace-row"]').click();
  assert.deepEqual(sent.at(-1), { branch: "feature-foo" });
});

// SPEC-2359 US-83: a startable remote branch has no Work yet, so its detail
// pane offers only Launch — Done / Discard would close a Work that does not
// exist.
test("a startable remote branch row offers only Launch in detail (no Done/Discard)", () => {
  const fixture = createFixture();
  const sent = [];
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_works: [],
      workspaces: [],
      journal_entries: [],
      agents: [],
    },
    { send: (message) => sent.push(message) },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  surface.applyRemoteStartWorkBranches({
    id: fixture.windowData.id,
    branches: ["origin/feature-foo"],
  });

  const remoteRow = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="remote-start:feature-foo"]',
  );
  assert.ok(remoteRow, "the startable remote branch renders as a row");
  remoteRow.click();

  const detail = fixture.body.querySelector(".workspace-overview-detail-pane");
  assert.ok(
    detail.querySelector('[data-action="launch-workspace"]'),
    "Launch stays available for a startable remote branch",
  );
  assert.equal(
    detail.querySelectorAll('[data-action="close-work-done"]').length,
    0,
    "no Done for a not-yet-started branch",
  );
  assert.equal(
    detail.querySelectorAll('[data-action="close-work-discard"]').length,
    0,
    "no Discard for a not-yet-started branch",
  );
});

// UI/UX pass (2026-06-24, user feedback): the row "Hooks" badge fired for
// benign + systemic states (waiting_for_first_hook_event / self_healed /
// needs_attention) on nearly every row, reading as meaningless noise. The row
// badge now appears ONLY when a hook is actually broken (degraded) — a per-row
// fault the user can act on — and names the condition, not the subsystem.
// needs_attention / setup info stays in the detail pane's Managed Hooks section.
test("the row hook badge only shows when a hook is broken (degraded)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_works: [
        { id: "w-wait", title: "Waiting", status_category: "idle", lifecycle_state: "paused", branch: "work/wait", agents: [], managed_hook_health: { status: "waiting_for_first_hook_event" } },
        { id: "w-healed", title: "Healed", status_category: "idle", lifecycle_state: "paused", branch: "work/healed", agents: [], managed_hook_health: { status: "self_healed" } },
        { id: "w-setup", title: "Setup", status_category: "idle", lifecycle_state: "paused", branch: "work/setup", agents: [], managed_hook_health: { status: "needs_attention" } },
        { id: "w-error", title: "Error", status_category: "idle", lifecycle_state: "paused", branch: "work/error", agents: [], managed_hook_health: { status: "degraded" } },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const badgeCountFor = (id) =>
    fixture.body
      .querySelector(`.workspace-overview-row[data-workspace-id="${id}"]`)
      .querySelectorAll(".workspace-overview-hook-health").length;
  const badgeFor = (id) =>
    fixture.body
      .querySelector(`.workspace-overview-row[data-workspace-id="${id}"]`)
      .querySelector(".workspace-overview-hook-health");

  assert.equal(badgeCountFor("w-wait"), 0, "benign waiting state shows no row badge");
  assert.equal(badgeCountFor("w-healed"), 0, "self-healed state shows no row badge");
  assert.equal(badgeCountFor("w-setup"), 0, "systemic needs_attention stays in the detail pane, not the row");
  assert.equal(badgeFor("w-error").textContent, "Hook error", "a broken hook names the condition");
  assert.equal(badgeFor("w-error").dataset.status, "degraded");
});

// Design pass (2026-06-11, frontend-design): the branch name renders with a
// dimmed namespace prefix and a strong leaf so 200+ work/* rows scan by leaf;
// the full text content stays the verbatim branch for copy / a11y.
test("row title splits the branch namespace prefix from the leaf", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-foo-12345678",
          title: "work/20260610-0120-4",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260610-0120-4",
          updated_at: "2026-06-11T05:00:00Z",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const title = fixture.body.querySelector(".workspace-overview-row-title");
  assert.equal(title.textContent, "work/20260610-0120-4", "verbatim branch text is preserved");
  assert.equal(
    title.querySelector(".workspace-branch-prefix")?.textContent,
    "work/",
    "namespace prefix is split for dimming",
  );
  assert.equal(
    title.querySelector(".workspace-branch-leaf")?.textContent,
    "20260610-0120-4",
    "leaf is split for emphasis",
  );
  // The row carries its relative updated time, right-aligned via CSS.
  assert.ok(
    fixture.body.querySelector(".workspace-overview-row-time"),
    "row shows the relative updated time",
  );
});

// Design pass (2026-06-11): each Work group carries the agent color keyword so
// the existing [data-agent-color] → --current-agent CSS identity system colors
// the group rail and agent dot (SPEC-2133 agent colors).
test("work groups carry the agent identity color keyword", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 1,
      active_works: [
        {
          id: "work-develop-7ea5aa57",
          title: "develop",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "develop",
          active_agents: 0,
          blocked_agents: 0,
          agents: [
            {
              session_id: "sess-claude",
              agent_id: "claude",
              agent_color: "yellow",
              display_name: "Claude Code",
              affiliation_status: "assigned",
              status_category: "idle",
              updated_at: "2026-06-10T12:00:00Z",
              sessions: [],
            },
            {
              session_id: "sess-codex",
              agent_id: "codex",
              agent_color: "cyan",
              display_name: "My claude helper",
              affiliation_status: "assigned",
              status_category: "idle",
              updated_at: "2026-06-10T11:00:00Z",
              sessions: [],
            },
          ],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const groups = [...fixture.body.querySelectorAll(".workspace-detail-work-group")];
  assert.equal(groups.length, 2);
  assert.equal(groups[0].dataset.agentColor, "yellow", "Claude maps to the claude color");
  assert.equal(groups[1].dataset.agentColor, "cyan", "the tool's color, whatever its name says");
});

// User request (2026-06-11): ArrowUp / ArrowDown switches the Workspace list
// selection from the keyboard, updating the detail pane.
test("ArrowDown / ArrowUp move the Workspace list selection", () => {
  const fixture = createFixture();
  const works = ["work/a", "work/b", "work/c"].map((branch, index) => ({
    id: `work-${index}`,
    title: branch,
    status_category: "idle",
    lifecycle_state: "paused",
    branch,
    active_agents: 0,
    blocked_agents: 0,
    agents: [],
  }));
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: works.length,
      active_works: works,
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const pressOnList = (key) => {
    const list = fixture.body.querySelector(".workspace-overview-list");
    const event = new fixture.document.defaultView.Event("keydown", { bubbles: true });
    event.key = key;
    list.dispatchEvent(event);
  };

  const selectedTitle = () =>
    fixture.body
      .querySelector('.workspace-overview-row[aria-selected="true"] .workspace-overview-row-title')
      ?.textContent.trim();

  assert.equal(selectedTitle(), "work/a", "first row selected by default");
  pressOnList("ArrowDown");
  assert.equal(selectedTitle(), "work/b", "ArrowDown selects the next row");
  pressOnList("ArrowDown");
  assert.equal(selectedTitle(), "work/c");
  pressOnList("ArrowDown");
  assert.equal(selectedTitle(), "work/c", "clamped at the last row");
  pressOnList("ArrowUp");
  assert.equal(selectedTitle(), "work/b", "ArrowUp selects the previous row");
  assert.match(
    fixture.body.querySelector(".workspace-detail-title").textContent,
    /work\/b/,
    "detail follows the keyboard selection",
  );
});

// SPEC-2359 W-15 / US-78: a merged Workspace always shows the Merged badge,
// while the stronger safe-to-delete signal is reserved for backend-vetted
// cleanup candidates.
test("cleanup-candidate Workspace shows the safe-to-delete detail signal", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-1",
      title: "projection",
      status_category: "idle",
      active_work_count: 2,
      active_works: [
        {
          id: "work-merged",
          title: "work/merged",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/merged",
          merged_into_base: true,
          cleanup_candidate: {
            branch: "work/merged",
            worktree_path: "/repo/work/merged",
            reason: "pr_merged",
            default_delete_remote: false,
            remote_delete_available: true,
          },
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
        {
          id: "work-open",
          title: "work/open",
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/open",
          merged_into_base: false,
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const rows = Array.from(
    fixture.body.querySelectorAll(".workspace-overview-row[data-workspace-id]"),
  );
  const mergedRow = rows.find((row) => row.dataset.workspaceId === "work-merged");
  const openRow = rows.find((row) => row.dataset.workspaceId === "work-open");
  assert.ok(
    mergedRow.querySelector(".workspace-overview-merged"),
    "merged row carries the Merged badge",
  );
  assert.equal(
    openRow.querySelector(".workspace-overview-merged"),
    null,
    "unmerged row has no badge",
  );

  mergedRow.click();
  assert.match(
    fixture.body.querySelector(".workspace-detail-subtitle").textContent,
    /Merged — safe to delete/,
    "detail subtitle carries the safe-to-delete signal",
  );
});

// SPEC-2359 W-24 (FR-578): Continue work owns one correlated in-flight
// operation and preserves its operation id across an idempotent retry.
test("Continue work click marks the Work pending and a re-click does not re-send", () => {
  const projection = continuationProjection();
  const fixture = createFixture();
  const sent = [];
  const launchPending = createLaunchPendingController({
    setTimeoutFn: () => 1,
    clearTimeoutFn: () => {},
  });
  const dispatcher = createContinueWorkDispatcher({
    launchPending,
    send: (message) => sent.push(message),
    createOperationId: () => "continue-operation-1",
  });
  const surface = createSurface(fixture, projection, {
    continueWork: dispatcher.dispatch,
    launchPending,
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const continueButton = fixture.body.querySelector("[data-action='continue-work']");
  continueButton.click();
  assert.equal(sent.length, 1);
  assert.equal(
    launchPending.isPending("continue:work-opaque-1"),
    true,
    "click registers the Work as pending",
  );
  const pendingButton = fixture.body.querySelector("[data-action='continue-work']");
  assert.equal(
    pendingButton.disabled,
    false,
    "the pending replacement stays natively focusable",
  );
  assert.equal(pendingButton.getAttribute("aria-disabled"), "true");
  assert.equal(pendingButton.getAttribute("aria-busy"), "true");
  assert.match(pendingButton.textContent, /Continuing/);

  pendingButton.click();
  assert.equal(sent.length, 1, "re-click while pending must not re-send");
});

test("Continue work keeps its button, and with it the keyboard focus, while it starts", () => {
  const fixture = createFixture();
  const launchPending = createLaunchPendingController({ setTimeoutFn: () => 1, clearTimeoutFn: () => {} });
  const dispatcher = createContinueWorkDispatcher({ launchPending, send() {}, createOperationId: () => "continue-operation-focus" });
  const surface = createSurface(fixture, continuationProjection(), { continueWork: dispatcher.dispatch, launchPending });

  surface.renderInto(fixture.body, fixture.windowData.id);
  const button = fixture.body.querySelector("[data-action='continue-work']");
  button.click();

  assert.ok(fixture.body.querySelector("[data-action='continue-work']") === button);
  assert.equal(button.dataset.workId, "work-opaque-1");
  assert.equal(button.disabled, false);
  assert.equal(button.getAttribute("aria-disabled"), "true");
});

test("an update keeps the rows, the selection and what was opened in the detail", async () => {
  const fixture = createFixture();
  let projection = { ...sampleProjection(), active_works: ["a", "b"].map((id, index) => ({ id, title: id, status_category: "idle", lifecycle_state: "paused",
    agents: [], board_refs: ["entry-1"], updated_at: `2026-12-25T0${index}:00:00Z`, events: Array.from({ length: 7 }, (_, at) => ({ title: `Event ${at}` })) })) };
  const surface = createSurface(fixture, null, { getActiveWorkProjection: () => ({ ...projection,
    active_works: projection.active_works.map(work => ({ ...work, linked_issue_numbers: [] })) }) });
  const draw = () => surface.renderInto(fixture.body, fixture.windowData.id);
  const find = selector => fixture.body.querySelector(selector);
  draw();
  assert.deepEqual(rowIdsInList(fixture), ["b", "a"]);
  const selected = () => find('[aria-selected="true"]').dataset.workspaceId;
  assert.equal(selected(), "b", "the newest is selected at first");

  const kept = [".issue-other-group", '[data-workspace-id="b"]', "[data-section=board-diagnostics]"].map(find);
  kept[2].setAttribute("open", "");
  find(".workspace-detail-more").click();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-event").length, 7);
  projection = { ...projection, active_works: projection.active_works.map(work => ({ ...work, updated_at: work.id === "a" ? "2026-12-25T09:00:00Z" : work.updated_at })) };
  draw();
  assert.deepEqual(rowIdsInList(fixture), ["a", "b"]);
  assert.equal(selected(), "b", "the selection does not follow the order");
  assert.ok([".issue-other-group", '[data-workspace-id="b"]', "[data-section=board-diagnostics]"].every((selector, index) => find(selector) === kept[index]));
  assert.equal(kept[2].hasAttribute("open"), true);
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-event").length, 7);

  find('[data-workspace-id="a"]').click();
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-event").length, 5, "another work starts folded");
  surface.deleteState(fixture.windowData.id);
  assert.equal(fixture.body.childElementCount, 0);
});

test("a pending Work renders focusable disabled semantics with progress label", () => {
  const projection = continuationProjection();
  const fixture = createFixture();
  const launchPending = createLaunchPendingController({
    setTimeoutFn: () => 1,
    clearTimeoutFn: () => {},
  });
  launchPending.beginCorrelated(
    "continue:work-opaque-1",
    "continue-operation-1",
    "work-opaque-1",
    "Continue work",
  );
  const surface = createSurface(fixture, projection, {
    launchPending,
  });

  surface.renderInto(fixture.body, fixture.windowData.id);

  const continueButton = fixture.body.querySelector("[data-action='continue-work']");
  assert.ok(continueButton, "Continue work control still renders while pending");
  assert.equal(continueButton.disabled, false, "pending Work remains focusable");
  assert.equal(continueButton.getAttribute("aria-disabled"), "true");
  assert.equal(continueButton.getAttribute("aria-busy"), "true");
  assert.match(continueButton.textContent, /Continuing/);
});

// Issue #3455: `workspacesFromProjection` normalized every child Work with the
// whole projection as the per-item fallback, so a Work with no owner inherited
// the CURRENT Work's owner. On real data 648 of 783 works had no owner and all
// of them rendered the current owner ("3410") — June date-branches showed a
// July-created Issue number. The projection is the container, never the
// identity of its children.
test("child Work with no owner does not inherit the projection owner (#3455)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-owner-bleed",
      title: "Issue #3410",
      owner: "3410",
      status_category: "active",
      active_work_count: 1,
      active_works: [
        {
          id: "work-work-20260621-2342-3c84198a",
          title: "work/20260621-2342",
          owner: null,
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260621-2342",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-work-20260621-2342-3c84198a"]',
  );
  assert.ok(row, "the child Work row must render");
  assert.ok(
    !row.textContent.includes("3410"),
    `an ownerless Work must not show the projection owner: ${row.textContent}`,
  );
  assert.match(
    row.textContent,
    /work\/20260621-2342/,
    "the branch stays visible as the row heading",
  );
});

// Issue #3455: the same fallback leaked agents and board_refs. 536 of 783 works
// had no agents and rendered the current Work's agent list instead of their own.
test("child Work does not inherit projection agents or board_refs (#3455)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-agent-bleed",
      title: "Issue #3410",
      owner: "3410",
      status_category: "active",
      active_work_count: 1,
      session_agent_total: 4,
      board_refs: [{ id: "board-parent", kind: "status", body: "parent board entry" }],
      active_works: [
        {
          id: "work-no-agents",
          title: "Refactor command palette",
          owner: null,
          status_category: "idle",
          lifecycle_state: "paused",
          branch: "work/20260620-0114",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
          board_refs: [],
        },
      ],
      agents: [
        { session_id: "s1", agent_id: "codex", display_name: "Codex", status_category: "active" },
        { session_id: "s2", agent_id: "codex", display_name: "Codex", status_category: "active" },
        { session_id: "s3", agent_id: "claude", display_name: "Claude", status_category: "active" },
        { session_id: "s4", agent_id: "claude", display_name: "Claude", status_category: "active" },
      ],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-no-agents"]',
  );
  assert.ok(row, "the child Work row must render");
  assert.ok(
    !row.textContent.includes("3410"),
    `owner must not bleed into the agent-less row: ${row.textContent}`,
  );
  assert.ok(
    !/\+\s*\d+\s*more session/i.test(row.textContent),
    `a Work with no agents must not surface the projection's sessions: ${row.textContent}`,
  );
});

// Issue #3455 AC-3: the fix must not over-block. A Work carrying its own owner
// keeps showing it.
test("child Work with its own owner still renders it (#3455 regression)", () => {
  const fixture = createFixture();
  const surface = createSurface(
    fixture,
    {
      id: "proj-own-owner",
      title: "Issue #3410",
      owner: "3410",
      status_category: "active",
      active_work_count: 1,
      active_works: [
        {
          id: "work-with-owner",
          title: "Coordination domain",
          owner: "SPEC-2359",
          status_category: "active",
          lifecycle_state: "active",
          branch: "work/issue-2359",
          active_agents: 0,
          blocked_agents: 0,
          agents: [],
        },
      ],
      agents: [],
    },
    { send() {} },
  );

  surface.renderInto(fixture.body, fixture.windowData.id);

  const row = fixture.body.querySelector(
    '.workspace-overview-row[data-workspace-id="work-with-owner"]',
  );
  assert.ok(row, "the child Work row must render");
  assert.match(
    row.textContent,
    /SPEC-2359/,
    "a Work that declares its own owner keeps showing it",
  );
  assert.ok(
    !row.textContent.includes("3410"),
    `the projection owner must never replace a declared owner: ${row.textContent}`,
  );
});


test("Other is collapsed and admits only authoritative non-Issue rows", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, null, {
    getActiveWorkProjection: () => ({ id: "p", active_works: [
      { id: "other", linked_issue_numbers: [], branch: "feature/issue-12", owner: "Issue #12" },
      { id: "linked", linked_issue_numbers: [12], branch: "feature/linked" },
      { id: "unknown", branch: "feature/unknown" },
    ] }),
  });
  surface.renderInto(fixture.body, fixture.windowData.id, { laneFilter: "all" });
  const group = fixture.body.querySelector("details.issue-other-group");
  assert.ok(group);
  assert.equal(group.hasAttribute("open"), false);
  assert.match(group.querySelector("summary").textContent, /Work without a task/);
  assert.deepEqual(rowIdsInList(fixture), ["other"]);
  assert.equal(group.querySelector("[data-workspace-filter]"), null);
  group.setAttribute("open", "");
  group.dispatchEvent(new fixture.window.Event("toggle"));
  surface.renderInto(fixture.body, fixture.windowData.id, { laneFilter: "all" });
  assert.equal(fixture.body.querySelectorAll("details.issue-other-group").length, 1);
  assert.equal(fixture.body.querySelector("details.issue-other-group").hasAttribute("open"), true);
});


test("Other remote rows deduplicate Issue-linked branches and use the Issue lane filter", () => {
  const fixture = createFixture();
  const surface = createSurface(fixture, { id: "p", active_works: [
    { id: "linked", linked_issue_numbers: [4556], branch: "feature/linked" },
    { id: "local", linked_issue_numbers: [], branch: "feature/local", lifecycle_state: "paused" },
  ] });
  surface.renderInto(fixture.body, fixture.windowData.id);
  surface.applyRemoteStartWorkBranches({ id: fixture.windowData.id,
    branches: ["origin/feature/linked", "origin/feature/local", "origin/feature/remote"],
  });
  assert.deepEqual(rowIdsInList(fixture), ["remote-start:feature/remote", "local"]);
  surface.renderInto(fixture.body, fixture.windowData.id, { laneFilter: "remote" });
  assert.deepEqual(rowIdsInList(fixture), ["remote-start:feature/remote"]);
  assert.equal(fixture.body.querySelector(".issue-other-summary").textContent, "Work without a task (1)");
});


test("Work detail keeps named windows distinct even when their provider matches", () => {
  const projection = continuationProjection();
  const work = projection.active_works[0].works[0];
  work.agents = ["ミオ", "ハヤテ"].map((name, index) => ({
    session_id: `window-${index}`, agent_id: "codex", display_name: "Codex", agent_name: name,
    sessions: [{ agent_session_id: `conversation-${index}`, is_active: true }],
  }));
  const fixture = createFixture();
  createSurface(fixture, projection).renderInto(fixture.body, fixture.windowData.id);
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session").length, 2);
  assert.match(fixture.body.textContent, /Codex/);
  assert.doesNotMatch(fixture.body.textContent, /ミオ|ハヤテ/, "an agent is told by its tool");
});

test("Work detail retains separate sessions and Resume actions with the same assigned name", () => {
  const projection = continuationProjection();
  projection.active_works[0].works[0].agents = ["first", "second"].map(id => ({
    session_id: id, agent_id: "codex", display_name: "Codex", agent_name: "ミオ",
    status_category: "idle",
    sessions: [{ agent_session_id: `conversation-${id}`, is_active: true }],
  }));
  const fixture = createFixture();
  createSurface(fixture, projection).renderInto(fixture.body, fixture.windowData.id);
  const resumes = Array.from(fixture.body.querySelectorAll("[data-action='resume-session']"));
  assert.equal(fixture.body.querySelectorAll(".workspace-detail-session").length, 2);
  assert.deepEqual(resumes.map(button => button.dataset.sessionId), ["first", "second"]);
});

test("unassigned agent rows omit internal agent IDs and missing status", () => {
  const fixture = createFixture();
  const projection = sampleProjection();
  projection.unassigned_agents = [{ agent_id: "agent_key_123", status_category: null, sessions: [] }];
  createSurface(fixture, projection).renderInto(fixture.body, fixture.windowData.id);
  const row = fixture.body.querySelector(".workspace-overview-agent-row");
  assert.match(row.textContent, /Agent/);
  assert.doesNotMatch(row.textContent, /agent_key_123|unknown/i);
});

test("the words of a work's title never make it need attention", () => {
  for (const text of ["Fix login error", "Handle failed requests", "Answer the question form"]) {
    assert.equal(attentionForWorkspace({ id: "w", status_text: text, summary: text, status_category: "idle",
      lifecycle_state: "paused" }).lane, "paused", text);
  }
  assert.deepEqual(attentionForWorkspace({ id: "w", status_text: "Fix login error", status_category: "blocked" }),
    { lane: "needs_attention", label: "Needs Attention", reason: "Fix login error" });
});
