import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";
import { createProjectAgents } from "../project-agents.js";

const member = (id, name, traits = {}, extra = {}) => ({ member_id: id, name, traits, ...extra });
const MEMBERS = [
  member("p", "Mio", { dedicated_pm: true }),
  member("a", "Ren", { personality: "Tests first." }),
  member("b", "Sora", { speed: "fast" }),
];
const CREW = { off: [], changed: {}, own: [] };

function page({ members = MEMBERS, crew, send = () => "sent" } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body><main></main></body></html>");
  const previous = { document: globalThis.document, window: globalThis.window };
  Object.assign(globalThis, { document, window });
  window.HTMLElement.prototype.focus = () => {};
  const sent = [];
  let opened = 0;
  const rosterModel = createUiStateStore({ revision: "1", members, project_crew: crew });
  const agents = createProjectAgents({
    projectKey: "k", rosterModel, createCanvas: () => null, onOpenAgents: () => { opened += 1; },
    send: message => { sent.push(message); return send(message); },
  });
  const island = agents.mount(document.querySelector("main"));
  const settle = () => new Promise(resolve => setTimeout(resolve, 20));
  const find = selector => document.querySelector(selector);
  return {
    document, agents, sent, settle, find, opened: () => opened,
    rows: () => [...document.querySelectorAll("[data-project-agent]")].map(row => row.querySelector(".settings-row-title").textContent),
    press: async (label, name) => {
      [...document.querySelectorAll("button")].find(button => (button.getAttribute("aria-label") || button.textContent) === (name ? `${label}: ${name}` : label)).click();
      await settle();
    },
    type: (selector, value) => {
      const field = find(selector);
      field.value = value;
      field.dispatchEvent(new window.Event("input", { bubbles: true }));
    },
    submit: async () => { find("[data-agent-editor]").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })); await settle(); },
    // gwt answers with the roster under the request's id.
    answer: async (next, message) => {
      const request = sent.at(-1);
      if (next) rosterModel.update(roster => ({ ...roster, project_crew: next }));
      agents.answered({ request_id: request.request_id, ...(message && { message }) });
      await settle();
    },
    restore() { island.unmount(); Object.assign(globalThis, previous); },
  };
}

test("without a record of the project's changes, the agents are shown and nothing changes them", async () => {
  const at = page();
  await at.settle();
  assert.deepEqual(at.rows(), ["Ren", "SoraFast"], "the Project Manager is not one of them");
  assert.match(at.document.body.textContent, /a change on the Agents page applies to every project/);
  assert.deepEqual([...at.document.querySelectorAll("button")].map(button => button.textContent), ["Open Agents"]);
  await at.press("Open Agents");
  assert.equal(at.opened(), 1);
  assert.deepEqual(at.sent, []);
  at.restore();
});

test("an agent is left out and used again, and the last one stays", async () => {
  const at = page({ crew: CREW });
  await at.settle();
  await at.press("Leave out", "Sora");
  const { request_id: requestId, ...request } = at.sent[0];
  assert.ok(requestId);
  assert.deepEqual(request, { kind: "change_project_crew", project_key: "k", change: { kind: "off", member_id: "b" } });
  assert.equal(at.find('[aria-label="Edit: Ren"]').disabled, true, "one change at a time");
  await at.answer({ ...CREW, off: ["b"] });
  assert.deepEqual(at.rows(), ["Ren", "SoraFastNot used here"]);
  assert.equal(at.find(".settings-card-title span").textContent, "1 agent");
  assert.equal(at.find('[aria-label="Leave out: Ren"]').disabled, true);
  assert.match(at.find('[data-project-agent="a"]').textContent, /At least one agent stays/);
  await at.press("Use again", "Sora");
  assert.deepEqual(at.sent[1].change, { kind: "on", member_id: "b" });
  at.restore();
});

test("a project changes only the speed and personality of a shared agent, and gives them back", async () => {
  const at = page({ crew: CREW });
  await at.settle();
  await at.press("Edit", "Ren");
  assert.equal(at.find("[data-agent-name]"), null, "the name and icon belong to every project");
  assert.match(at.find("[data-agent-editor]").textContent, /The name and icon are the same in every project/);
  at.type("[data-agent-personality]", "");
  await at.press("Ultra Fast");
  await at.submit();
  assert.deepEqual(at.sent[0].change, { kind: "change", member_id: "a", speed: "fastest", personality: null });
  await at.answer({ ...CREW, changed: { a: { speed: "fastest", personality: null } } });
  assert.deepEqual(at.rows(), ["RenUltra FastThis project only", "SoraFast"]);
  assert.match(at.find('[data-project-agent="a"]').textContent, /No personality yet/);
  await at.press("Same as this computer", "Ren");
  assert.deepEqual(at.sent[1].change, { kind: "reset", member_id: "a" });
  await at.answer(CREW);
  await at.press("Edit", "Sora");
  assert.equal(at.find('[aria-pressed="true"]').textContent, "Fast");
  await at.press("Cancel");
  assert.equal(at.find("[data-project-agent-reset]"), null, "nothing to reset");
  at.restore();
});

test("changes gwt cannot read are named, and nothing changes them", async () => {
  const at = page({ crew: { ...CREW, unreadable: true } });
  await at.settle();
  assert.match(at.document.body.textContent, /cannot read this project's own changes/);
  assert.equal(at.find("[data-project-agent-reset]"), null);
  at.restore();
});

test("an agent of this project alone is added with a name, and everything can go back", async () => {
  const at = page({ crew: CREW });
  await at.settle();
  await at.press("Add an agent for this project");
  at.type("[data-agent-name]", "ren");
  await at.settle();
  assert.match(at.find("[data-agent-reason]").textContent, /already used/);
  at.type("[data-agent-name]", "Hana");
  await at.settle();
  await at.submit();
  assert.deepEqual(at.sent[0].change, { kind: "save", member_id: null, agent: { name: "Hana" } });
  await at.answer({ ...CREW, own: ["b"] });
  await at.press("Edit", "Sora");
  assert.ok(at.find("[data-agent-name]"), "the project's own agent can be renamed");
  await at.press("Cancel");
  await at.press("Reset all");
  assert.deepEqual(at.sent.at(-1).change, { kind: "reset_all" });
  await at.answer({ ...CREW, own: ["b"], off: ["b"] });
  assert.equal(at.find("[data-project-agent-reset]"), null, "an agent left out is as good as the computer's own list");
  at.restore();
});

test("a refused change, a lost connection and no connection each say so", async () => {
  const at = page({ crew: CREW });
  at.agents.answered(null); // the page starts before any answer arrived
  await at.settle();
  await at.press("Leave out", "Sora");
  at.agents.answered({ request_id: "another", message: "not this one" });
  await at.settle();
  assert.equal(at.find('[role="alert"]'), null);
  await at.answer(null, "Sora is working now.");
  assert.match(at.find('[role="alert"]').textContent, /Sora is working now/);
  await at.press("Leave out", "Sora");
  at.agents.connectionLost();
  await at.settle();
  assert.match(at.find('[role="alert"]').textContent, /lost before the change was confirmed/);
  at.restore();

  const offline = page({ crew: CREW, send: () => "unavailable" });
  await offline.settle();
  await offline.press("Leave out", "Sora");
  assert.match(offline.find('[role="alert"]').textContent, /Not connected/);
  assert.equal(offline.find('[aria-label="Edit: Ren"]').disabled, false);
  offline.restore();
});
