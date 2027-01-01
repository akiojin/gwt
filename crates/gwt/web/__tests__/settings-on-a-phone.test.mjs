import assert from "node:assert/strict";
import { test } from "node:test";
import { createUiStateStore } from "../ui-state-store.js";
import { createStandingInstructions } from "../pm-overview.js";
import { createSettings, enterNumber, flip, openTab, panel, rowTitles, settle } from "./settings-harness.mjs";
import { typeInto } from "./type-into.mjs";

// mobile-remote-access FR-055: what a phone sees of the settings.
const RULE = { id: "r", text: "Push to main", rule: "never", stops: [], added_at: "2026-12-30T00:00:00Z", in_settings: true };
const WISH = { id: "w", text: "Write short", added_at: "2026-12-30T00:00:00Z", in_settings: true };

function show({ phone = true } = {}) {
  const asked = [], sent = [], replies = createUiStateStore(null);
  const send = message => { sent.push(message); };
  const settings = createSettings({ phone: phone ? { mayShow: screen => { asked.push(screen); return false; } } : undefined, standingInstructions: createStandingInstructions({ send, replies }) });
  settings.show(settings.body);
  return { ...settings, asked, told: sent, replies };
}

test("a phone gets the project's settings, and asks for nothing of the computer", async () => {
  const { surface, body, sent, open, asked } = show();
  surface.applyIssueSettingsStatus({ enabled: true, autonomous_mode: false, delivery_limits: { merge_wait_minutes: 60, fix_rounds: 2, defaults: { merge_wait_minutes: 60, fix_rounds: 2 } } }, "/projects/A");
  await settle();
  assert.deepEqual(sent.map(({ kind }) => kind), ["list_issue_monitor", "get_machine_settings", "get_project_base_branch"]);
  assert.equal(body.querySelectorAll("[data-settings-panel]").length, 1);
  assert.equal(body.querySelector("[data-settings-switch]"), null);
  const titles = rowTitles(panel(body, "issues"));
  for (const title of ["Work without asking", "Wait for a merge", "Merge changes into"]) assert.ok(titles.includes(title), title);
  for (const title of ["Folder of this project", "Project Manager", "Environment variable set", "Close this project"]) assert.ok(!titles.includes(title), title);
  assert.equal(body.querySelector('[data-action="monitor-autonomous"]').disabled, true, "only the computer lets agents go on by themselves");
  assert.equal(body.querySelector('[data-action="open-work-settings"]'), null);
  open({ section: "general" });
  assert.deepEqual(asked, ["general"]);
});

// mobile-remote-access FR-059.
test("a phone changes how many tasks run at once, and nothing else of the computer", async () => {
  const { surface, body, sent, open, asked } = show();
  surface.applyIssueSettingsStatus({ enabled: true, max_active_agents: 1, agent_capacity: {
    measurement_complete: true, recommended_worker_limit: 1, limiting_constraint: "ram" } }, "/projects/A");
  await settle();
  const field = () => body.querySelector('[data-machine-setting="workers"]');
  assert.equal(field().disabled, true, "it is not known yet");
  surface.applyMachineSettings({ kind: "machine_settings", only_tasks_at_once: true, worker_count: 3, lower_when_busy: true });
  await settle();
  assert.deepEqual([field().value, field().disabled], ["3", false]);
  assert.equal(body.querySelector('[data-machine-setting="workers-note"]').textContent, "Up to 1 for now, because this computer is short of memory.");
  for (const other of ["speed", "paid-speed"]) assert.equal(body.querySelector(`[data-machine-setting="${other}"]`), null, other);
  enterNumber(field(), "5");
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", worker_count: 5 });
  // Another screen changed it.
  surface.applyMachineSettings({ kind: "machine_settings", only_tasks_at_once: true, worker_count: 4, lower_when_busy: true });
  await settle();
  assert.equal(field().value, "4");
  flip(body.querySelector('[data-machine-setting="lower-when-busy"]'));
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", lower_when_busy: false });
  surface.applyMachineSettings({ kind: "machine_settings", only_tasks_at_once: true, worker_count: 4, lower_when_busy: true, error: "choose a number from 1 to 32" });
  await settle();
  assert.match(body.querySelector('[data-role="system-settings-status"]').textContent, /choose a number from 1 to 32/);
  // A task that waits for a free place leads here.
  open({ section: "work" });
  assert.deepEqual(asked, []);
});

test("a phone can stop agents from working without asking", async () => {
  const { surface, body } = show();
  surface.applyIssueSettingsStatus({ enabled: true, autonomous_mode: true }, "/projects/A");
  await settle();
  assert.equal(body.querySelector('[data-action="monitor-autonomous"]').disabled, false);
});

test("a phone adds a rule that holds AI back, and changes or takes out none", async () => {
  const { body, told, replies } = show();
  await settle();
  replies.update(() => ({ kind: "standing_instructions", request_id: told.at(-1).request_id, lists: [{ scope: "project", items: [RULE, WISH] }] }));
  await settle();
  const rules = body.querySelector('[data-rules="project"]');
  assert.match(rules.textContent, /Push to main/);
  assert.doesNotMatch(body.textContent, /Go ahead|gwt settings/);
  assert.equal(body.querySelector('[aria-label^="Change:"], [aria-label^="Remove:"], [aria-label^="Withdraw:"]'), null);
  typeInto(rules.querySelector("textarea"), "spend money");
  await settle();
  rules.querySelector("form").dispatchEvent(new globalThis.window.Event("submit", { bubbles: true, cancelable: true }));
  const { action, scope, text, rule } = told.at(-1);
  assert.deepEqual({ action, scope, text, rule }, { action: "add_rule", scope: "project", text: "spend money", rule: "ask_first" });
});

test("on the computer they are all there", async () => {
  const { body, sent } = show({ phone: false });
  await settle();
  assert.ok(sent.some(({ kind }) => kind === "get_machine_settings"));
  openTab(body, "issues");
  await settle();
  assert.ok(rowTitles(panel(body, "issues")).includes("Folder of this project"));
});
