// The agents and their tools in Settings: the External CLI agents with their
// environment, and the saved backends of Claude Code and Codex.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createSettings, openTab, panel, settle } from "./settings-harness.mjs";

const AGENT = { id: "fixture-cli", display_name: "Fixture CLI", command: "fixture", default_args: ["--model", "a"],
  env: { TOKEN: "***REDACTED***", ANTHROPIC_BASE_URL: "http://proxy.local" } };
const PROFILE = { id: "fixture", display_name: "Fixture backend", base_url: "https://example.invalid", model: "fixture-model" };

function openAgents(deps) {
  const page = createSettings(deps);
  page.show(page.body);
  const list = panel(page.body, "custom-agents");
  const named = name => list.querySelector(`[aria-label="${name}"]`);
  return { ...page, list, named, press: async name => { named(name).click(); await settle(); },
    receive: event => { page.surface.applyCustomAgentsReceiveEvent(event); page.flush(); },
    saves: () => page.sent.filter(message => message.kind === "update_custom_agent") };
}

test("the list of agents is drawn once for each frame, in every window", () => {
  const { surface, body, another, flush, frames, sent } = openAgents();
  const second = another("second"), lists = [body, second].map(host => panel(host, "custom-agents"));
  assert.match(lists[0].textContent, /Loading custom agents…/);
  assert.equal(sent.filter(message => message.kind === "list_custom_agents").length, 1);
  flush();
  for (let index = 0; index < 50; index++) {
    surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [{ ...AGENT, display_name: `Burst ${index}` }] });
  }
  for (const list of lists) assert.doesNotMatch(list.textContent, /Burst/);
  assert.ok(frames.size > 0);
  flush();
  for (const list of lists) assert.match(list.textContent, /Burst 49fixture-cli · fixture · 2 env entries · http:\/\/proxy\.local/);
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_error", code: "invalid", message: "Fixture rejected" });
  flush();
  for (const list of lists) assert.match(list.textContent, /StatusError \[invalid\]: Fixture rejected/);
  assert.equal(body.querySelector('[data-role="custom-agent-status"] .mock-label').style.color, "var(--color-state-blocked)");
  assert.match(panel(another("late"), "custom-agents").textContent, /Fixture rejected.*Burst 49/);
});

test("the environment of an agent can be changed, and the list never takes a draft away", async () => {
  const { list, named, press, receive, saves, surface } = openAgents();
  receive({ kind: "custom_agent_list", agents: [AGENT] });
  await press("Edit agent environment");
  const rows = () => [...list.querySelectorAll('[data-role="custom-agent-env-row"]')];
  const field = (row, part) => row.querySelector(`[data-role="custom-agent-env-${part}"]`);
  assert.equal(rows().length, 2);
  const [first, kept] = rows();
  field(first, "remove").click();
  await settle();
  assert.ok(rows().length === 1 && rows()[0] === kept, "the other row stays");
  field(kept, "value").value = "https://api.example.test";
  await press("Add environment row");
  field(rows()[1], "key").value = "   ";
  await press("Add environment row");
  field(rows()[2], "key").value = "TOKEN";
  field(rows()[2], "value").value = "saved-value";
  surface.resyncSettings();
  receive({ kind: "custom_agent_list", agents: [{ ...AGENT, display_name: "Refreshed CLI", command: "new-fixture", default_args: ["--fresh"] }] });
  receive({ kind: "custom_agent_error", code: "unavailable", message: "Refresh unavailable" });
  assert.match(list.textContent, /Refresh unavailable/, "an open editor hides no message");
  assert.ok(rows()[0] === kept);
  assert.equal(field(kept, "value").value, "https://api.example.test");
  await press("Save environment changes");
  assert.ok(named("Save environment changes") === null, "a second press cannot send it again");
  assert.deepEqual(saves().map(message => message.agent), [{ ...AGENT, display_name: "Refreshed CLI", command: "new-fixture", default_args: ["--fresh"],
    env: { ANTHROPIC_BASE_URL: "https://api.example.test", TOKEN: "saved-value" } }], "everything but the environment is as saved now");
  await press("Edit agent environment");
  named("Environment value").value = "unsaved";
  await press("Cancel environment editing");
  await press("Edit agent environment");
  assert.notEqual(named("Environment value").value, "unsaved");
  assert.equal(saves().length, 1);
});

test("a save that races the removal of its agent brings nothing back", async () => {
  const { surface, list, named, press, receive, saves, flush } = openAgents();
  receive({ kind: "custom_agent_list", agents: [AGENT] });
  await press("Edit agent environment");
  surface.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [] });
  await press("Save environment changes");
  flush();
  assert.deepEqual(saves(), []);
  assert.match(list.textContent, /no longer available/);
  receive({ kind: "custom_agent_saved", agent: AGENT });
  await press("Edit agent environment");
  receive({ kind: "custom_agent_deleted", agent_id: AGENT.id });
  assert.ok(named("Save environment changes") === null);
  assert.match(list.textContent, /Deleted custom agent "fixture-cli"\..*No custom agents configured yet\./);
});

test("deleting an agent asks first", async () => {
  const asked = [];
  const { press, receive, sent } = openAgents({ confirm: async question => { asked.push(question); return asked.length > 1; } });
  receive({ kind: "custom_agent_list", agents: [AGENT] });
  await press("Delete agent");
  assert.ok(!sent.some(message => message.kind === "delete_custom_agent"));
  await press("Delete agent");
  assert.deepEqual(sent.at(-1), { kind: "delete_custom_agent", agent_id: "fixture-cli" });
  assert.match(asked[0], /fixture-cli/);
});

test("the backends of Claude Code and Codex have a section each", () => {
  const { surface, body, another, sent, flush, list } = openAgents();
  const second = another("second"), views = [body, second].map(host => panel(host, "agent-backends"));
  for (const agent of ["claudeCode", "codex"]) assert.ok(sent.some(message => message.kind === "list_agent_backends" && message.agent === agent), agent);
  assert.match(views[0].textContent, /Claude Code uses Anthropic itself\..*Codex uses OpenAI itself\./);
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_list", agent: "claudeCode", backends: [PROFILE] });
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_list", agent: "codex", backends: [{ id: "codex-fixture" }] });
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_saved", agent: "claudeCode", profile: { ...PROFILE, display_name: "Updated backend" } });
  assert.doesNotMatch(views[0].textContent, /Fixture backend|Updated backend/);
  flush();
  for (const view of views) {
    assert.equal(view.querySelector('[data-agent="claudeCode"] [data-backend-id="fixture"]').textContent, "Updated backend · https://example.invalid · fixture-model");
    assert.ok(view.querySelector('[data-agent="codex"] [data-backend-id="codex-fixture"]'));
  }
  assert.match(list.textContent, /Saved backend "fixture" for claudeCode\./, "what came of it stands under Custom Agents");
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_deleted", agent: "claudeCode", id: "fixture" });
  surface.applyAgentBackendsReceiveEvent({ kind: "agent_backend_error", message: "Backend unavailable" });
  flush();
  assert.match(views[0].textContent, /Claude Code uses Anthropic itself.*codex-fixture/);
  assert.match(list.textContent, /Backend unavailable/);
  openTab(body, "custom-agents");
  [...list.querySelectorAll("button")].find(button => /Add another provider for Claude Code/.test(button.textContent)).click();
  assert.equal(views[0].classList.contains("hidden"), false);
});

test("the page hands every backend event over", () => {
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  for (const kind of ["agent_backend_list", "agent_backend_saved", "agent_backend_deleted", "agent_backend_error"]) assert.match(app, new RegExp(`case\\s+"${kind}":`));
});
