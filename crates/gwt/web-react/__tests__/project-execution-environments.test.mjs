// @vitest-environment linkedom
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { ProjectExecutionEnvironments } from "../src/surfaces/ProjectExecutionEnvironments.jsx";
import { accountChoice } from "../../web/project-execution-environments.js";
import { createUiStateStore } from "../../web/ui-state-store.js";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

// tools-and-accounts FR-031: a project uses this computer's accounts as they
// are, or only the ones chosen for it.
const environment = (id, tool, toolName, name, extra = {}) => ({ id, name, kind: "set", account_id: id, via_tool: tool, via_tool_name: toolName, tool_installed: true, ...extra });
const account = (id, tool, tool_name, service_name, email, sign_in = "signed_in") => ({ id, tool, tool_name, service_name, name: `${tool_name} 1`, email, sign_in });
const COMPUTER = {
  environments: [environment("claude", "claude", "Claude Code", "Claude Code 1"), environment("codex", "codex", "Codex", "Codex 1")],
  accounts: [
    account("claude", "claude", "Claude Code", "Claude", "me@example.test"),
    account("claude-2", "claude", "Claude Code", "Claude", "work@example.test"),
    account("codex", "codex", "Codex", "ChatGPT", "work@example.test", "signed_out"),
  ],
  account_order: ["codex", "claude-2", "claude", "local-1"],
  model_servers: [{ id: "local-1", name: "localhost:11434", address: "http://localhost:11434", tools: [] }],
  pm: { saved: true, entries: ["codex", "claude"].map(environment_id => ({ environment_id })) },
};
const entry = id => {
  const found = COMPUTER.environments.find(item => item.id === id);
  return { environment_id: id, tool: found.via_tool, tool_name: found.via_tool_name, name: found.name };
};
// What the settings show for `ids`, or for the same accounts as this computer.
const chosen = (ids, before, view = COMPUTER) => ({ loaded: true, choice: accountChoice(view, ids, before) });

async function mount(model) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const store = createUiStateStore(model, { scheduleFrame: callback => { callback(); return () => {}; } });
  const calls = { chosen: [], docker: [], managed: 0 };
  const root = createRoot(document.body);
  await act(async () => root.render(React.createElement(ProjectExecutionEnvironments, {
    store, onChoose: ids => calls.chosen.push(ids), onSaveDocker: (id, change) => calls.docker.push([id, change]),
    onManage: () => { calls.managed += 1; },
  })));
  const press = async element => { await act(async () => { element.click(); }); };
  const change = async (label, value) => {
    const select = document.querySelector(`select[aria-label="${label}"]`);
    await act(async () => {
      [...select.options].find(option => option.value === value).selected = true;
      select.dispatchEvent(new window.Event("change", { bubbles: true }));
    });
  };
  const box = id => document.querySelector(`label[data-account="${id}"] input`);
  const mode = title => [...document.querySelectorAll('input[type="radio"]')].find(item => item.parentElement.textContent.startsWith(title));
  const update = async next => { await act(async () => store.update(() => next)); };
  return { document, ...calls, calls, press, change, box, mode, update };
}

const summary = document => document.querySelector(".account-choice__summary").textContent;
const boxes = document => [...document.querySelectorAll(".account-choice__list label")].map(row => [row.dataset.account, row.querySelector("input").checked]);

// tools-and-accounts FR-040: only what gwt uses without being asked is offered.
test("the key of another company can be chosen for a project, a model on this computer cannot", () => {
  const company = { id: "zai", name: "Z.ai", product: "GLM" };
  const key = { id: "key-1", name: "Z.ai …1234", address: "", company, key_end: "1234", billing: "plan", starts_with: ["glm-5.3"], tools: [{ tool: "claude", name: "Claude Code", installed: true }] };
  const view = { ...COMPUTER, model_servers: [...COMPUTER.model_servers, key], account_order: [...COMPUTER.account_order, key.id] };
  const { rows } = accountChoice(view, ["claude"]);
  assert.deepEqual(rows.map(row => [row.id, row.on]), [["codex", false], ["claude-2", false], ["claude", true], ["key-1", false]]);
  assert.deepEqual(rows.at(-1).turned, ["claude", "key-1"]);
  assert.deepEqual([rows.at(-1).product, rows.at(-1).usable], ["Z.ai GLM", true]);
  const unknown = { ...view, model_servers: [{ ...key, starts_with: [] }] };
  assert.equal(accountChoice(unknown, null).rows.some(row => row.id === key.id), false);
});

test("the same accounts as this computer are named in its order, and choosing starts with them", async () => {
  const { document, chosen: saved, press, mode } = await mount(chosen(null));
  assert.equal(summary(document), "Same as this computer · 2 accounts", "one is not signed in");
  assert.deepEqual([...document.querySelectorAll(".account-choice__used li")].map(item => item.textContent),
    ["OpenAI ChatGPT work@example.test · Sign-in needed", "Anthropic Claude work@example.test", "Anthropic Claude me@example.test"]);
  assert.equal(document.querySelectorAll('input[type="checkbox"]').length, 0);
  assert.equal(mode("Same as this computer").checked, true);
  await press(mode("Choose for this project"));
  assert.deepEqual(saved, [["codex", "claude-2", "claude"]]);
});

test("a chosen account is checked, a later one is not, and the last one stays", async () => {
  const { document, chosen: saved, press, box, mode, update } = await mount(chosen(["claude-2", "claude"]));
  assert.equal(summary(document), "2 chosen");
  assert.deepEqual(boxes(document), [["codex", false], ["claude-2", true], ["claude", true]]);
  await press(box("claude"));
  await press(box("codex"));
  assert.deepEqual(saved, [["claude-2"], ["codex", "claude-2", "claude"]]);
  await update(chosen(["claude-2"]));
  assert.equal(box("claude-2").disabled, true);
  assert.equal(box("claude").disabled, false);
  assert.match(document.body.textContent, /At least one stays checked\. A change applies to the next task/);
  await press(mode("Same as this computer"));
  assert.equal(saved.at(-1), null);
  // Going back to choosing brings the earlier choice back.
  await update(chosen(null, ["claude-2", "gone"]));
  await press(mode("Choose for this project"));
  assert.deepEqual(saved.at(-1), ["claude-2"]);
});

test("a choice that cannot run says so, and one that is gone asks for another", async () => {
  const { document, update } = await mount(chosen(["codex", "claude"]));
  assert.equal(summary(document), "2 chosen · 1 cannot be used now");
  assert.equal(document.querySelector('[role="alert"]'), null);
  assert.match(document.querySelector('label[data-account="codex"]').textContent, /Sign-in needed/);
  await update(chosen(["codex"]));
  assert.match(document.querySelector('[role="alert"]').textContent, /None of the chosen accounts can be used now/);
  await update(chosen([]));
  assert.match(document.querySelector('[role="alert"]').textContent, /The chosen accounts are gone/);
  await update(chosen(["claude"], null, { ...COMPUTER, accounts_off: ["claude"] }));
  assert.match(document.querySelector('label[data-account="claude"]').textContent, /Turned off on this computer/);
  assert.ok(document.querySelector('[role="alert"]'));
});

test("a choice from before that also takes later accounts is named until the next change", async () => {
  const { document, update } = await mount({ ...chosen(["claude"]), later: true });
  assert.match(document.querySelector("[data-later]").textContent, /accounts you add later are used here too/);
  await update(chosen(["claude"]));
  assert.equal(document.querySelector("[data-later]"), null);
});

const dockerView = (services, change = () => {}) => {
  const entries = ["claude", "codex"].map(entry);
  change(entries);
  return { ...chosen(null), docker: { entries, services } };
};
const options = select => [...select.querySelectorAll("option")].map(option => [option.getAttribute("value"), option.textContent]);
const DOCKER_HELP = "Docker service and lifecycle apply only when the scheduler starts an agent in Docker in this project. "
  + "Launch Agent keeps its own choices. Choose a service to set its lifecycle. "
  + "Not set keeps what this project saved earlier, or the default service.";

test("a project with a Docker setup sets the service and lifecycle of each environment", async () => {
  const { document, docker, chosen: saved, change } = await mount(dockerView(["web", "db"],
    entries => Object.assign(entries[1], { docker_service: "db", docker_lifecycle_intent: "Recreate" })));
  const field = label => document.querySelector(`select[aria-label="${label}"]`);
  const own = ["", "Not set"];
  assert.deepEqual(options(field("Docker service for Claude Code 1")), [own, ["web", "web"], ["db", "db"]]);
  assert.deepEqual(options(field("Docker lifecycle for Codex 1")), [own, ["Start", "Start if needed, then launch"],
    ["Restart", "Restart, then launch"], ["Recreate", "Recreate, then launch"]]);
  assert.equal(field("Docker lifecycle for Claude Code 1").hasAttribute("disabled"), true);
  assert.equal(field("Docker lifecycle for Codex 1").hasAttribute("disabled"), false);
  assert.equal(document.querySelector("[data-docker-help]").textContent, DOCKER_HELP);

  await change("Docker service for Claude Code 1", "web");
  await change("Docker service for Codex 1", "web");
  await change("Docker lifecycle for Codex 1", "Restart");
  await change("Docker lifecycle for Codex 1", "");
  await change("Docker service for Codex 1", "");
  // AC-DKS1: the store never changed here, so each change names only its own value.
  assert.deepEqual(docker, [
    ["claude", { docker_service: "web" }],
    ["codex", { docker_service: "web" }],
    ["codex", { docker_lifecycle_intent: "Restart" }],
    ["codex", { docker_lifecycle_intent: null }],
    ["codex", { docker_service: null }],
  ]);
  assert.deepEqual(saved, []);
});

test("Docker fields are hidden without a Docker setup, and a service that is gone is named", async () => {
  const plain = await mount(chosen(null));
  assert.equal(plain.document.querySelector('select[aria-label^="Docker"]'), null);
  assert.equal(plain.document.querySelector("[data-docker-help]"), null);
  const { document } = await mount(dockerView([], entries => Object.assign(entries[0], { docker_service: "old" })));
  assert.deepEqual(options(document.querySelector('select[aria-label="Docker service for Claude Code 1"]'))[1],
    ["old", "old (not in this project's Docker setup)"]);
  assert.ok(document.querySelector("[data-docker-help]"));
});

test("loading, no project, no account and a refused save are each told apart", async () => {
  const text = async model => (await mount(model)).document.body.textContent;
  assert.match(await text({}), /Loading accounts…/);
  assert.match(await text({ loaded: true }), /Open a project to choose its accounts\./);
  assert.match(await text(chosen(null, null, { accounts: [], environments: [] })), /There are no accounts yet/);
  const refused = await mount({ ...chosen(["claude"]), error: "An account on the list no longer exists." });
  assert.match(refused.document.querySelector('[role="alert"]').textContent, /no longer exists/);
});

test("the choice leads to the screen where accounts are added", async () => {
  const { document, calls, press } = await mount(chosen(null));
  await press(document.querySelector('[data-action="environment-manage"]'));
  assert.equal(calls.managed, 1);
});
