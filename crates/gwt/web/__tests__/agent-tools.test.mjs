// What Tools and accounts has beside gwt's own list of tools: the External CLI
// agents with their environment, and the saved backends of Claude Code and Codex.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { createAgentTools } from "../agent-tools.js";
import { createExecutionEnvironments } from "../execution-environments.js";
import { createSettings } from "./settings-harness.mjs";

const AGENT = { id: "fixture-cli", display_name: "Fixture CLI", command: "fixture", default_args: ["--model", "a"],
  env: { TOKEN: "***REDACTED***", ANTHROPIC_BASE_URL: "http://proxy.local" } };
const PROFILE = { id: "fixture", display_name: "Fixture backend", base_url: "https://example.invalid", model: "fixture-model" };

// The real screen on a page without a browser. Frames wait for `flush`.
async function openAgents({ confirm, view = "custom-agents" } = {}) {
  const { document, window } = parseHTML("<main></main>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const sent = [], frames = new Set();
  const send = message => { sent.push(message); };
  const scheduleFrame = run => { frames.add(run); return () => frames.delete(run); };
  const draw = () => { for (const run of [...frames]) { frames.delete(run); run(); } };
  const settle = async () => { for (let turn = 0; turn < 10; turn += 1) { draw(); await new Promise(resolve => setTimeout(resolve, 3)); } };
  const store = value => ({ read: () => value, subscribe: () => () => {} });
  const tools = createAgentTools({ send, confirm, scheduleFrame });
  const screen = createExecutionEnvironments({ document, agentTools: tools, usageModel: store({ providers: [], accounts: [] }), getAccountUsage: () => ({}), send, scheduleFrame });
  document.querySelector("main").append(screen.element);
  const open = async (...at) => { screen.open(...at); await settle(); };
  await open(view);
  const list = screen.element, named = name => list.querySelector(`[aria-label="${name}"]`);
  return { tools, screen, list, sent, frames, settle, open, named, press: async name => { named(name).click(); await settle(); },
    receive: async event => { tools.applyCustomAgentsReceiveEvent(event); await settle(); },
    asked: kind => sent.filter(message => message.kind === kind),
    saves: () => sent.filter(message => message.kind === "update_custom_agent") };
}

// tools-and-accounts FR-038.
test("the tools lead to both, and both lead back", async () => {
  const { list, open, press, asked, named } = await openAgents({ view: "tools" });
  assert.deepEqual([...list.querySelectorAll("[data-agent-tool] b")].map(title => title.textContent), ["Custom Agents", "Agent Backends"]);
  assert.equal(asked("list_custom_agents").length, 0, "nothing of them is read before one opens");
  for (const title of ["Custom Agents", "Agent Backends"]) {
    await press(`Open ${title}`);
    assert.equal(list.querySelector("h1").textContent, title);
    const tab = list.querySelector('[data-tool-section="tools"]');
    assert.equal(tab.getAttribute("aria-current"), "page");
    [...list.querySelectorAll("button")].find(button => button.textContent === "← Tools").click();
    await open("tools");
    assert.equal(list.querySelector("h1").textContent, "Tools");
  }
  assert.equal(named("Open Custom Agents").textContent, "Open");
});

test("a link of an earlier version to one of them in Settings opens it here", () => {
  const opened = [];
  const { open, focused } = createSettings({ onOpenTools: view => opened.push(view) });
  for (const section of ["custom-agents", "agent-backends", "supported-agents"]) open({ section });
  assert.deepEqual(opened, ["custom-agents", "agent-backends", "tools"]);
  assert.deepEqual(focused, [], "no Settings window opens");
});

test("the list of agents is drawn once for each frame", async () => {
  const { tools, screen, list, frames, settle, asked, open } = await openAgents();
  assert.match(list.textContent, /Loading custom agents…/);
  assert.equal(asked("list_custom_agents").length, 1);
  for (let index = 0; index < 50; index++) {
    tools.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [{ ...AGENT, display_name: `Burst ${index}` }] });
  }
  assert.doesNotMatch(list.textContent, /Burst/);
  assert.equal(frames.size, 1);
  await settle();
  assert.match(list.textContent, /Burst 49fixture-cli · fixture · 2 env entries · http:\/\/proxy\.local/);
  tools.applyCustomAgentsReceiveEvent({ kind: "custom_agent_error", code: "invalid", message: "Fixture rejected" });
  await settle();
  const status = list.querySelector('[data-role="custom-agent-status"]');
  assert.deepEqual([status.textContent, status.className], ["Error [invalid]: Fixture rejected", "exec-env__error"]);
  screen.reconnected();
  assert.equal(asked("list_custom_agents").length, 2, "an answer lost with the connection is asked for again");
  await open("tools");
  screen.reconnected();
  assert.equal(asked("list_custom_agents").length, 2, "only while one of them is open");
});

test("the environment of an agent can be changed, and the list never takes a draft away", async () => {
  const { list, named, press, receive, saves, screen, settle } = await openAgents();
  await receive({ kind: "custom_agent_list", agents: [AGENT] });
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
  screen.reconnected();
  await receive({ kind: "custom_agent_list", agents: [{ ...AGENT, display_name: "Refreshed CLI", command: "new-fixture", default_args: ["--fresh"] }] });
  await receive({ kind: "custom_agent_error", code: "unavailable", message: "Refresh unavailable" });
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
  const { tools, list, named, press, receive, saves, settle } = await openAgents();
  await receive({ kind: "custom_agent_list", agents: [AGENT] });
  await press("Edit agent environment");
  tools.applyCustomAgentsReceiveEvent({ kind: "custom_agent_list", agents: [] });
  await press("Save environment changes");
  assert.deepEqual(saves(), []);
  assert.match(list.textContent, /no longer available/);
  await receive({ kind: "custom_agent_saved", agent: AGENT });
  await press("Edit agent environment");
  await receive({ kind: "custom_agent_deleted", agent_id: AGENT.id });
  assert.ok(named("Save environment changes") === null);
  assert.match(list.textContent, /Deleted custom agent "fixture-cli"\..*No custom agents configured yet\./);
});

test("deleting an agent asks first", async () => {
  const asked = [];
  const { press, receive, sent } = await openAgents({ confirm: async question => { asked.push(question); return asked.length > 1; } });
  await receive({ kind: "custom_agent_list", agents: [AGENT] });
  await press("Delete agent");
  assert.ok(!sent.some(message => message.kind === "delete_custom_agent"));
  await press("Delete agent");
  assert.deepEqual(sent.at(-1), { kind: "delete_custom_agent", agent_id: "fixture-cli" });
  assert.match(asked[0], /fixture-cli/);
});

test("the backends of Claude Code and Codex have a section each", async () => {
  const { tools, list, sent, settle, open } = await openAgents({ view: "agent-backends" });
  for (const agent of ["claudeCode", "codex"]) assert.ok(sent.some(message => message.kind === "list_agent_backends" && message.agent === agent), agent);
  assert.match(list.textContent, /Claude Code uses Anthropic itself\..*Codex uses OpenAI itself\./);
  tools.applyAgentBackendsReceiveEvent({ kind: "agent_backend_list", agent: "claudeCode", backends: [PROFILE] });
  tools.applyAgentBackendsReceiveEvent({ kind: "agent_backend_list", agent: "codex", backends: [{ id: "codex-fixture" }] });
  tools.applyAgentBackendsReceiveEvent({ kind: "agent_backend_saved", agent: "claudeCode", profile: { ...PROFILE, display_name: "Updated backend" } });
  assert.doesNotMatch(list.textContent, /Fixture backend|Updated backend/);
  await settle();
  assert.equal(list.querySelector('[data-agent="claudeCode"] [data-backend-id="fixture"]').textContent, "Updated backend · https://example.invalid · fixture-model");
  assert.ok(list.querySelector('[data-agent="codex"] [data-backend-id="codex-fixture"]'));
  await open("custom-agents");
  assert.match(list.textContent, /Saved backend "fixture" for claudeCode\./, "what came of it stands under Custom Agents");
  tools.applyAgentBackendsReceiveEvent({ kind: "agent_backend_deleted", agent: "claudeCode", id: "fixture" });
  tools.applyAgentBackendsReceiveEvent({ kind: "agent_backend_error", message: "Backend unavailable" });
  await settle();
  assert.match(list.textContent, /Backend unavailable/);
  [...list.querySelectorAll("button")].find(button => /Add another provider for Claude Code/.test(button.textContent)).click();
  await settle();
  assert.equal(list.querySelector("h1").textContent, "Agent Backends");
  assert.match(list.textContent, /Claude Code uses Anthropic itself.*codex-fixture/);
});

test("the page hands every backend event over", () => {
  const app = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  for (const kind of ["agent_backend_list", "agent_backend_saved", "agent_backend_deleted", "agent_backend_error"]) assert.match(app, new RegExp(`case\\s+"${kind}":`));
});
