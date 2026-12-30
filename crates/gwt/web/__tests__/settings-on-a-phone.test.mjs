import assert from "node:assert/strict";
import { test } from "node:test";
import { createUiStateStore } from "../ui-state-store.js";
import { createStandingInstructions } from "../pm-overview.js";
import { createSettings, openTab, panel, rowTitles, settle } from "./settings-harness.mjs";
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
  assert.deepEqual(sent.map(({ kind }) => kind), ["list_issue_monitor", "get_project_base_branch"]);
  assert.equal(body.querySelectorAll("[data-settings-panel]").length, 1);
  assert.equal(body.querySelector("[data-settings-switch]"), null);
  const titles = rowTitles(panel(body, "issues"));
  for (const title of ["Work without asking", "Wait for a merge", "Merge changes into"]) assert.ok(titles.includes(title), title);
  for (const title of ["Folder of this project", "Project Manager", "Environment variable set", "Close this project"]) assert.ok(!titles.includes(title), title);
  assert.equal(body.querySelector('[data-action="monitor-autonomous"]').disabled, true, "only the computer lets agents go on by themselves");
  assert.equal(body.querySelector('[data-action="open-work-settings"]'), null);
  open({ section: "work" });
  assert.deepEqual(asked, ["work"]);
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
