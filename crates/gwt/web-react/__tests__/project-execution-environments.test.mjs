// @vitest-environment linkedom
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { PmExecutionEnvironments, ProjectExecutionEnvironments } from "../src/surfaces/ProjectExecutionEnvironments.jsx";
import { createUiStateStore } from "../../web/ui-state-store.js";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

// settings-and-profiles FR-034: a project chooses which of this machine's
// execution environments it uses; the order is the machine's.
const environment = (id, tool, toolName, name) => ({ id, name, via_tool: tool, via_tool_name: toolName });
const ENVIRONMENTS = [
  environment("claude", "claude", "Claude Code", "Claude Code 1"),
  environment("codex", "codex", "Codex", "Codex 1"),
  environment("claude:hermes", "hermes", "Hermes Agent", "Claude Code 1 (via Hermes Agent)"),
  environment("codex:hermes", "hermes", "Hermes Agent", "Codex 1 (via Hermes Agent)"),
];
const entry = id => {
  const found = ENVIRONMENTS.find(item => item.id === id);
  return { environment_id: id, tool: found.via_tool, tool_name: found.via_tool_name, name: found.name };
};
const view = (ids, saved = true) => ({
  environments: ENVIRONMENTS,
  pm: { saved: true, entries: ["codex", "claude", "claude:hermes"].map(entry) },
  project: { project_root: "/projects/alpha", saved, entries: ids.map(entry) },
});

async function mount(current, error = null, Component = ProjectExecutionEnvironments) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const store = createUiStateStore({ view: current, error }, { scheduleFrame: callback => { callback(); return () => {}; } });
  const saved = [];
  const docker = [];
  const signIns = [];
  const later = [];
  let same = 0;
  let managed = 0;
  const root = createRoot(document.body);
  await act(async () => root.render(React.createElement(Component, {
    store, onSave: ids => saved.push(ids), onSaveDocker: (id, change) => docker.push([id, change]),
    onLater: on => later.push(on), onSameAsComputer: () => { same += 1; },
    onSignIn: (id, on) => signIns.push([id, on]), onManage: () => { managed += 1; },
  })));
  const button = label => [...document.querySelectorAll("button")].find(item =>
    item.textContent.trim() === label || item.getAttribute("aria-label") === label);
  const click = async element => { await act(async () => { element.click(); }); };
  const change = async (label, value) => {
    const select = document.querySelector(`select[aria-label="${label}"]`);
    await act(async () => {
      [...select.options].find(option => option.value === value).selected = true;
      select.dispatchEvent(new window.Event("change", { bubbles: true }));
    });
  };
  return { document, store, saved, docker, signIns, later, button, click, change, managed: () => managed, same: () => same };
}

const names = document => [...document.querySelectorAll(".project-environments__name")].map(node => node.textContent);
const switches = document => [...document.querySelectorAll('input[role="switch"]')];
const toggle = async (document, name) => {
  const row = [...document.querySelectorAll("[data-environment-id]")].find(item => item.querySelector("label").textContent === name);
  await act(async () => { row.querySelector("input").click(); });
};

test("every environment is listed in this computer's order, and a switch saves the choice in that order", async () => {
  const { document, saved } = await mount(view(["codex", "claude:hermes"]));
  assert.deepEqual(names(document), ["Codex 1", "Claude Code 1", "Claude Code 1 (via Hermes Agent)", "Codex 1 (via Hermes Agent)"]);
  assert.deepEqual(switches(document).map(input => input.checked), [true, false, true, false]);
  assert.equal(document.querySelector('button[aria-label^="Move"]'), null, "a project has no order of its own");
  await toggle(document, "Claude Code 1");
  await toggle(document, "Codex 1");
  assert.deepEqual(saved, [["codex", "claude", "claude:hermes"], ["claude:hermes"]]);
});

test("the choice follows what is saved", async () => {
  const { document, store } = await mount(view(["claude"]));
  await act(async () => { store.update(() => ({ view: view(["codex"]), error: null })); });
  assert.deepEqual(switches(document).map(input => input.checked), [true, false, false, false]);
});

test("the last one stays on with the reason shown", async () => {
  const { document } = await mount(view(["claude"]));
  const last = switches(document)[1];
  assert.equal(last.hasAttribute("disabled"), true);
  assert.match(document.getElementById(last.getAttribute("aria-describedby")).textContent, /At least one stays on/);
});

test("a project uses two environments of one tool", async () => {
  const { document, saved } = await mount(view(["codex", "claude:hermes"]));
  assert.doesNotMatch(document.querySelector('[data-environment-id="codex:hermes"]').textContent, /turns off/);
  await toggle(document, "Codex 1 (via Hermes Agent)");
  assert.deepEqual(saved, [["codex", "claude:hermes", "codex:hermes"]]);
});

test("a saved order that differs from this computer's is named until the next change", async () => {
  const own = await mount(view(["claude", "codex"]));
  assert.match(own.document.querySelector("[data-own-order]").textContent, /its own saved order: Claude Code 1, Codex 1/);
  assert.equal((await mount(view(["codex", "claude"]))).document.querySelector("[data-own-order]"), null);
});

test("a choice that was never saved says so, and a tool without an environment keeps its row", async () => {
  const unsaved = view(["claude"], false);
  unsaved.project.entries.push({ environment_id: "my-agent", tool: "my-agent", tool_name: "my-agent" });
  const { document, saved } = await mount(unsaved);
  assert.match(document.body.textContent, /Nothing is chosen for this project yet/);
  assert.equal(names(document).at(-1), "my-agent (not registered as an execution environment)");
  await toggle(document, "Codex 1");
  assert.deepEqual(saved, [["codex", "claude", "my-agent"]], "turning one on never drops a tool the project uses");
  assert.doesNotMatch((await mount(view(["claude"]))).document.body.textContent, /Nothing is chosen/);
});

test("a tool with two sign-ins names them in the order they are tried, and a missing tool says so", async () => {
  const current = view(["claude"]);
  current.accounts = [{ id: "claude", name: "Claude 1", tool: "claude" }, { id: "claude-2", name: "Claude 2", tool: "claude" }];
  current.environments = ENVIRONMENTS.map(item => ({ ...item, tool_installed: item.id !== "codex",
    ...(item.id === "claude" && { kind: "set", account_id: "claude" }) }));
  const { document } = await mount(current);
  assert.match(document.querySelector('[data-environment-id="codex"]').textContent, /Codex is not installed on this computer/);
  assert.match(document.querySelector('[data-environment-id="claude"]').textContent, /tried in this order.*Claude 1.*Claude 2/);
  current.project = view(["codex"]).project;
  const off = (await mount(current)).document.querySelector('[data-environment-id="claude"]');
  assert.match(off.textContent, /Sign-ins, tried in this order: Claude 1, Claude 2/);
  assert.equal(off.querySelector("[data-sign-in]"), null, "an environment that is off has nothing to choose");
});

// runtime-environment-model FR-015
test("a project goes back to this computer's environments after the person confirms it", async () => {
  const { document, store, same, later, click, button } = await mount(view(["codex"]));
  assert.match(document.body.textContent, /keeps its own choice\. An environment added to this computer later stays off here/);
  await click(button("Same as this computer"));
  assert.match(document.querySelector('[role="alertdialog"]').textContent, /Use every execution environment and sign-in/);
  assert.equal(same(), 0);
  await click(button("Use them all"));
  assert.equal(same(), 1);
  const all = view(ENVIRONMENTS.map(item => item.id));
  Object.assign(all.project, { follows: true, takes_later: true });
  await act(async () => { store.update(() => ({ view: all, error: null })); });
  assert.match(document.querySelector("[data-later]").textContent, /add or sign in to later is used here too/);
  assert.equal(button("Same as this computer"), undefined, "nothing to go back from");
  // It can also keep what it uses now and take nothing new.
  await click(document.querySelector("[data-later] input"));
  assert.deepEqual(later, [false]);
  const closed = { ...all, project: { ...all.project, takes_later: false } };
  await act(async () => { store.update(() => ({ view: closed, error: null })); });
  assert.match(document.querySelector("[data-later]").textContent, /stays off here until you turn it on/);
  assert.ok(button("Same as this computer"));
});

// runtime-environment-model FR-020
test("a sign-in is left out of the project only after the person confirms it, and one stays on", async () => {
  const current = view(["claude"]);
  current.accounts = [{ id: "claude", name: "Claude 1", tool: "claude" }, { id: "claude-2", name: "Claude 2", tool: "claude" }];
  current.environments = ENVIRONMENTS.map(item => (item.id === "claude" ? { ...item, kind: "set", account_id: "claude" } : item));
  const { document, store, signIns, click, button } = await mount(current);
  const signIn = id => document.querySelector(`[data-sign-in="${id}"] input`);
  await click(signIn("claude-2"));
  assert.match(document.querySelector('[role="alertdialog"]').textContent, /Stop using Claude 2 in this project\?.*stays on this computer/);
  await click(button("Cancel"));
  assert.equal(document.querySelector('[role="alertdialog"]'), null);
  assert.deepEqual(signIns, []);
  await click(signIn("claude-2"));
  await click(button("Stop using it"));
  assert.deepEqual(signIns, [["claude-2", false]]);
  await act(async () => { store.update(() => ({ view: { ...current, project: { ...current.project, sign_ins_off: ["claude-2"] } }, error: null })); });
  assert.equal(signIn("claude-2").checked, false);
  assert.equal(signIn("claude").hasAttribute("disabled"), true, "the last one stays on");
  await click(signIn("claude-2"));
  assert.deepEqual(signIns.at(-1), ["claude-2", true], "using it again asks nothing");
});

// Issue #4777 AC-DK1 and AC-DK4: the Docker service differs by project, so it
// is chosen on the project's own list.
const DOCKER_HELP = "Docker service and lifecycle apply only when Issues starts an agent in Docker in this project. "
  + "Launch Agent keeps its own choices. Choose a service to set its lifecycle. "
  + "Not set keeps what this project saved earlier, or the default service.";
const options = select => [...select.querySelectorAll("option")].map(option => [option.getAttribute("value"), option.textContent]);

test("a project with a Docker setup sets the service and lifecycle of each environment", async () => {
  const current = view(["claude", "codex"]);
  current.project.docker_services = ["web", "db"];
  Object.assign(current.project.entries[1], { docker_service: "db", docker_lifecycle_intent: "Recreate" });
  const { document, docker, saved, change } = await mount(current);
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
  const plain = await mount(view(["claude"]));
  assert.equal(plain.document.querySelector('select[aria-label^="Docker"]'), null);
  assert.equal(plain.document.querySelector("[data-docker-help]"), null);

  const gone = view(["claude", "codex"]);
  Object.assign(gone.project.entries[0], { docker_service: "old" });
  const { document } = await mount(gone);
  assert.deepEqual(options(document.querySelector('select[aria-label="Docker service for Claude Code 1"]'))[1],
    ["old", "old (not in this project's Docker setup)"]);
  assert.ok(document.querySelector("[data-docker-help]"));
});

test("loading, no project and a refused save are each told apart", async () => {
  assert.match((await mount(null)).document.body.textContent, /Loading execution environments…/);
  assert.match((await mount({ environments: [] })).document.body.textContent, /Open a project to choose its execution environments\./);
  const refused = await mount(view(["claude"]), "Two environments on the list start sessions with the same tool.");
  assert.match(refused.document.querySelector('[role="alert"]').textContent, /same tool/);
});

test("the list leads to the screen where environments are managed", async () => {
  const { button, click, managed } = await mount(view(["claude"]));
  await click(button("Manage execution environments"));
  assert.equal(managed(), 1);
});

// Issue #7732 AC-2 (SPEC #7007 items 194 and 233): the Project Manager's own
// list on this machine, with the same guard on its last entry.
const pmView = (ids, saved = true) => ({ environments: ENVIRONMENTS, pm: { saved, entries: ids.map(entry) } });

test("the Project Manager list is reordered, added to and removed from", async () => {
  const { document, saved, button, click } = await mount(pmView(["claude", "codex"], false), null, PmExecutionEnvironments);
  assert.equal(document.querySelector("legend").textContent, "Project Manager execution environments");
  const names = [...document.querySelectorAll(".project-environments__name")].map(node => node.textContent);
  assert.deepEqual(names, ["1. Claude Code 1", "2. Codex 1"]);
  assert.match(document.body.textContent, /made from the accounts registered on this machine/);
  assert.match(document.body.textContent, /do not follow this list yet/);

  await click(button("Move down Claude Code 1"));
  await click(button("Remove Codex 1"));
  // Two environments through one tool are both offered: this list is not a project's.
  const options = [...document.querySelectorAll("select option")];
  assert.deepEqual(options.map(option => [option.getAttribute("value"), option.hasAttribute("disabled")]),
    [["claude:hermes", false], ["codex:hermes", false]]);
  await act(async () => {
    document.querySelector("form").dispatchEvent(new document.defaultView.Event("submit", { bubbles: true, cancelable: true }));
  });
  assert.deepEqual(saved, [["codex", "claude"], ["claude"], ["claude", "codex", "claude:hermes"]]);
});

test("the last Project Manager environment cannot be removed, and the row says why", async () => {
  const one = await mount(pmView(["claude"]), null, PmExecutionEnvironments);
  const remove = one.button("Remove Claude Code 1");
  assert.equal(remove.hasAttribute("disabled"), true);
  const reason = one.document.getElementById(remove.getAttribute("aria-describedby"));
  assert.match(reason.textContent, /Keep at least one\. The Project Manager cannot start a session/);
  assert.deepEqual(one.saved, []);

  const refused = await mount(pmView(["claude"]), "Keep at least one execution environment.", PmExecutionEnvironments);
  assert.match(refused.document.querySelector('[role="alert"]').textContent, /Keep at least one/);
  const none = await mount({ environments: [], pm: { saved: false, entries: [] } }, null, PmExecutionEnvironments);
  assert.match(none.document.body.textContent, /No execution environment is registered on this machine yet\./);
});
