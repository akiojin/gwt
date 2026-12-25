// Issue #7649 (SPEC #7007 T-031): the project's agent history and planned
// assignments.
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { AgentHistoryPlans } from "../src/surfaces/AgentHistoryPlans.jsx";
import { createUiStateStore } from "../../web/ui-state-store.js";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const members = [
  { member_id: "pm", name: "Hikari", history: [
    { session_id: "pm-1", role: "pm", provider: "claude", model: null, reasoning: null, environment: "Claude pool",
      environment_model: "claude-opus", issue_number: null, title: null, result: "Running", started_at: "2026-11-20T09:00:00Z", ended_at: null },
  ] },
  { member_id: "m1", name: "Oda", history: [
    { session_id: "s1", role: "implementation", provider: "codex", model: "gpt-6.2", reasoning: "high", environment: "Codex pool",
      environment_model: null, issue_number: 7048, title: "Shared state model", result: "WaitingInput", started_at: "2026-11-20T10:00:00Z", ended_at: null },
    { session_id: "s0", role: "implementation", provider: "codex", model: null, reasoning: null, environment: null,
      environment_model: null, issue_number: 7047, title: null, result: "Stopped", started_at: "2026-11-19T10:00:00Z", ended_at: "2026-11-19T12:00:00Z" },
  ] },
  { member_id: "m2", name: "Himeno", history: [] },
];
const snapshot = { roster_revision: 3, members: [
  { agent_member_id: "pm", issues: [{ issue_number: 1, reason: "queue_order" }] },
  { agent_member_id: "m1", issues: [{ issue_number: 5561, reason: "queue_order" }, { issue_number: 5562, reason: "assigned_by_you" }] },
  { agent_member_id: "m2", issues: [{ issue_number: 7016, reason: "same_spec_continuation" }] },
] };

// A reader in Kyoto sees their own clock, not UTC.
process.env.TZ = "Asia/Tokyo";

async function mount(state, props = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const store = createUiStateStore(state);
  const update = change => act(async () => store.update(change));
  const root = createRoot(document.body);
  await act(async () => root.render(React.createElement(AgentHistoryPlans, { store, ...props })));
  const cells = () => [...document.querySelectorAll('table[aria-label="Agent history"] tbody tr')]
    .map(row => [...row.children].map(cell => cell.textContent));
  const plans = () => [...document.querySelectorAll('[aria-label="Planned assignments"] li')].map(item => item.textContent);
  return { document, window, update, cells, plans };
}

test("AC-1: every agent's sessions are listed newest first with issue, environment, model, reasoning and result", async () => {
  const { document, cells } = await mount({ members, pmMemberIds: ["pm"], rosterRevision: 3, schedule: { snapshot } });
  assert.deepEqual([...document.querySelectorAll('table[aria-label="Agent history"] thead th')].map(cell => cell.textContent),
    ["Agent", "Issue", "Execution environment", "Model", "Reasoning", "Result", "Started"]);
  assert.deepEqual(cells(), [
    ["Oda", "#7048 Shared state model", "Codex pool", "gpt-6.2", "high", "Waiting for input", "2026-11-20 19:00"],
    // The Project Manager's row is part of the history. Issue #4777 AC-HIST1:
    // a model saved on the environment is never shown as the session's own.
    ["HikariPM", "Project Manager", "Claude pool", "Tool default", "Tool default", "Running", "2026-11-20 18:00"],
    // Missing facts are named, never left blank.
    ["Oda", "#7047", "codex (not registered as an execution environment)", "Tool default", "Tool default", "Stopped", "2026-11-19 19:00"],
  ]);
  assert.equal(document.querySelector("tbody tr:nth-child(2)").dataset.role, "pm");
  // Issue #4777 AC-HIST2: what was recorded, and what is only today's setting.
  assert.equal(document.querySelector(".agent-history .roster-description").textContent.trim(),
    "Every session in this project, newest first, with the model and reasoning recorded when it started. "
    + "Execution environment is the one this project uses for the session's tool now.");
});

test("AC-1: a project with no recorded session says so", async () => {
  const { document } = await mount({ members: [{ member_id: "m2", name: "Himeno", history: [] }], pmMemberIds: [], rosterRevision: 3, schedule: { snapshot: null } });
  assert.equal(document.querySelector('table[aria-label="Agent history"]'), null);
  assert.match(document.querySelector(".agent-history").textContent, /No sessions are recorded for this project yet\./);
});

test("AC-2: planned assignments follow the assignment plan's members, order and reasons, without the Project Manager", async () => {
  const { plans, update, document } = await mount({ members, pmMemberIds: ["pm"], rosterRevision: 3, schedule: { snapshot } });
  assert.deepEqual(plans(), [
    "Oda → #5561Queue orderPlanned",
    "Oda → #5562Assigned by youPlanned",
    "Himeno → #7016Same SPEC continuationPlanned",
  ]);
  // A changed plan replaces the list; nothing is kept from the earlier one.
  await update(state => ({ ...state, schedule: { snapshot: { roster_revision: 3, members: [
    { agent_member_id: "m2", issues: [{ issue_number: 5561, reason: "assigned_by_you" }] },
  ] } } }));
  assert.deepEqual(plans(), ["Himeno → #5561Assigned by youPlanned"]);
  await update(state => ({ ...state, schedule: { snapshot: { roster_revision: 3, members: [] } } }));
  assert.deepEqual(plans(), []);
  assert.match(document.querySelector(".agent-plans").textContent, /No planned assignments\./);
});

test("AC-2: an unread, failed or outdated plan is never shown as the current one", async () => {
  const { document, update, plans } = await mount({ members, pmMemberIds: ["pm"], rosterRevision: 3, schedule: { snapshot: null } });
  const status = () => document.querySelector(".agent-plans [role=status]").textContent;
  assert.equal(status(), "Plans unavailable. Refresh plans to try again.");
  await update(state => ({ ...state, schedule: { snapshot, error: "Schedule could not be read." } }));
  assert.equal(status(), "Schedule could not be read.");
  assert.deepEqual(plans(), []);
  await update(state => ({ ...state, rosterRevision: 4, schedule: { snapshot } }));
  assert.equal(status(), "Members changed. Refresh plans to see the current plan.");
  assert.deepEqual(plans(), []);
});

test("mock v4: an issue in the history or the plan opens that issue", async () => {
  const opened = [];
  const { document } = await mount({ members, pmMemberIds: ["pm"], rosterRevision: 3, schedule: { snapshot } },
    { onOpenIssue: number => opened.push(number) });
  document.querySelector('.agent-history [data-open-issue="7048"]').click();
  document.querySelector('.agent-plans [data-open-issue="5561"]').click();
  assert.deepEqual(opened, [7048, 5561]);
  assert.equal(document.querySelector('.agent-history tr[data-role="pm"] [data-open-issue]'), null);
});

test("Issue #8526: queued issues without a member show why they wait and can be assigned", async () => {
  const assigned = [];
  const unassigned = [
    { issue_number: 7101, cause: "undecided", since: "2026-12-24T01:02:03Z", recommended_member_id: "m2" },
    { issue_number: 7102, cause: "work_failed", since: "2026-12-24T02:00:00Z", failure: "the review rejected the change" },
  ];
  const { document, window, update } = await mount({ members, pmMemberIds: ["pm"], rosterRevision: 3,
    schedule: { snapshot: { ...snapshot, unassigned } } }, { onAssign: (...args) => assigned.push(args) });
  const rows = () => [...document.querySelectorAll('[aria-label="Waiting for an assignment"] li')];
  assert.match(document.querySelector(".agent-plans").textContent, /Waiting for an assignment \(2\)/);
  assert.match(rows()[0].textContent, /#7101.*Nobody is assigned yet · waiting since 2026-12-24 10:02 · Suggested: Himeno/);
  assert.match(rows()[1].textContent, /The last attempt failed.*the review rejected the change/);
  const select = rows()[0].querySelector("select"), button = rows()[0].querySelector("button");
  assert.deepEqual([...select.querySelectorAll("option")].map(option => option.value), ["", "m1", "m2"], "the Project Manager takes no issue");
  assert.equal(button.disabled, true, "nothing is chosen for the person");
  select.querySelector('option[value="m2"]').selected = true;
  await act(async () => select.dispatchEvent(new window.Event("change", { bubbles: true })));
  assert.equal(button.disabled, false);
  await act(async () => button.click());
  assert.equal(assigned.length, 1);
  assert.deepEqual(assigned[0].slice(0, 2), [7101, "m2"]);
  assert.deepEqual(assigned[0][2].unassigned, unassigned, "the assignment names the plans it was chosen on");
  await update(state => ({ ...state, members: state.members.filter(member => member.member_id !== "m2") }));
  assert.equal(rows()[0].querySelector("button").disabled, true, "a removed member is no choice any more");
  await update(state => ({ ...state, members }));
  await update(state => ({ ...state, assignBlockedReason: "Updating plans. Wait before assigning." }));
  assert.equal(rows()[0].querySelector("button").disabled, true);
  await update(state => ({ ...state, schedule: { snapshot } }));
  assert.equal(rows().length, 0);
});

test("Issue #4777 AC-HO1: the history names its project and repository, and never guesses one", async () => {
  const state = { members, pmMemberIds: ["pm"], rosterRevision: 3, schedule: { snapshot }, projectName: "Alpha", repository: "acme/alpha" };
  const { document, update } = await mount(state);
  const scope = () => document.querySelector(".agent-history [data-history-scope]").textContent;
  assert.equal(scope(), "Project Alpha · acme/alpha");
  await update(current => ({ ...current, repository: null }));
  assert.equal(scope(), "Project Alpha");
});

test("Issue #4777 AC-HO2: another repository's issue is named as such and never opens this one's", async () => {
  const [pm, oda] = members;
  const moved = { ...oda, history: [oda.history[0], { ...oda.history[1], issue_number: 7048, other_repository: true }] };
  const opened = [];
  const { document, cells } = await mount({ members: [pm, moved], pmMemberIds: ["pm"], rosterRevision: 3, schedule: { snapshot },
    projectName: "Alpha", repository: "acme/alpha" }, { onOpenIssue: number => opened.push(number) });
  assert.deepEqual(cells().map(row => row[1]),
    ["#7048 Shared state model", "Project Manager", "#7048 (another repository)"]);
  assert.equal(document.querySelectorAll('.agent-history [data-open-issue="7048"]').length, 1);
});
