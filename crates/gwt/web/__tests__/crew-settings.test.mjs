import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";
import { createCrewSettings } from "../crew-settings.js";

const CREW = {
  created: true,
  pm: { member_id: "p", name: "Mio" },
  agents: [{ member_id: "a", name: "Ren", issues: [7, 12] }, { member_id: "b", name: "Sora", speed: "fast", personality: "Tests first." }],
};

function page({ crew = CREW } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  const previous = { document: globalThis.document, window: globalThis.window };
  Object.assign(globalThis, { document, window });
  window.HTMLElement.prototype.focus = () => {};
  const sent = [];
  const events = createUiStateStore(null);
  const { element, applyView, connected, connectionLost, reload } = createCrewSettings({
    document, send: message => { sent.push(message); }, events, createCanvas: () => null, toolActions: { envs: () => {} },
  });
  document.body.append(element);
  connected();
  const known = applyView({ crew });
  const settle = () => new Promise(resolve => setTimeout(resolve, 20));
  const find = selector => document.querySelector(selector);
  const type = (selector, value) => {
    const field = find(selector);
    field.value = value;
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
  };
  return {
    document, sent, known, applyView, connectionLost, reload, settle, find, type,
    receive: event => events.update(() => ({ ...event })),
    rows: () => [...document.querySelectorAll("[data-crew-member]")],
    edit: async index => { document.querySelectorAll("[data-crew-member] button")[index].click(); await settle(); },
    submit: async () => { find("[data-agent-editor]").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })); await settle(); },
    restore: () => Object.assign(globalThis, previous),
  };
}

test("everyone is listed with what they work on now", async () => {
  const at = page();
  await at.settle();
  assert.equal(at.known, true);
  assert.deepEqual(at.rows().map(row => row.querySelector("b").textContent), ["Mio", "Ren", "SoraFast"]);
  assert.match(at.rows()[1].textContent, /Working on #7, #12/);
  assert.match(at.rows()[2].textContent, /Free/);
  assert.match(at.document.body.textContent, /Work on up to 2 things at a time/);
  at.restore();
});

test("a machine without a crew keeps its earlier page", () => {
  const at = page({ crew: null });
  assert.equal(at.known, false);
  assert.equal(at.applyView({ crew: { ...CREW, created: false } }), false, "a proposal is the setup's");
  at.restore();
});

test("a change is one request, and the page shows what came back", async () => {
  const at = page();
  await at.settle();
  await at.edit(2);
  at.type("[data-agent-name]", " Aoi ");
  await at.settle();
  const speeds = () => [...at.document.querySelectorAll("[data-agent-editor] [aria-pressed]")];
  assert.deepEqual(speeds().map(item => [item.textContent, item.getAttribute("aria-pressed")]), [["Standard", "false"], ["Fast", "true"], ["Ultra Fast", "false"]]);
  assert.match(at.document.body.textContent, /Claude charges for Fast on top of the plan/);
  speeds()[0].click();
  await at.settle();
  await at.submit();
  assert.deepEqual(at.sent, [{ kind: "change_crew", change: { kind: "save", member_id: "b", agent: { name: "Aoi", personality: "Tests first." } } }]);
  assert.match(at.find('[role="status"]').textContent, /Saving/);
  assert.match(at.rows()[2].textContent, /Sora/, "nothing is shown as saved before the answer");
  at.applyView({ crew: { ...CREW, agents: [CREW.agents[0], { member_id: "b", name: "Aoi" }] } });
  await at.settle();
  assert.match(at.rows()[2].textContent, /Aoi/);
  assert.equal(at.find('[role="status"]').textContent, "");
  at.restore();
});

test("a new agent is added without an id, and a refusal is shown", async () => {
  const at = page();
  await at.settle();
  at.find("[data-crew-add]").click();
  await at.settle();
  assert.equal(at.find("[data-agent-save]").disabled, true);
  at.type("[data-agent-name]", "ren");
  await at.settle();
  assert.match(at.find("[data-agent-reason]").textContent, /already used/);
  at.type("[data-agent-name]", "Kai");
  await at.settle();
  await at.submit();
  assert.deepEqual(at.sent.at(-1).change, { kind: "save", member_id: undefined, agent: { name: "Kai" } });
  at.receive({ kind: "first_run_setup_error", message: "This name is already registered" });
  await at.settle();
  assert.equal(at.find('[role="alert"]').textContent, "This name is already registered");
  at.restore();
});

// spec-coverage G069, agent-registry FR-030.
test("removing asks first, and the last agent and the Project Manager stay", async () => {
  const at = page();
  await at.settle();
  await at.edit(0);
  assert.equal(at.find("[data-agent-remove]"), null);
  at.find("[data-agent-cancel]").click();
  await at.settle();
  await at.edit(1);
  at.find("[data-agent-remove]").click();
  await at.settle();
  assert.match(at.find('[role="alertdialog"]').textContent, /Remove Ren\?/);
  assert.deepEqual(at.sent, []);
  at.find("[data-crew-remove]").click();
  await at.settle();
  assert.deepEqual(at.sent, [{ kind: "change_crew", change: { kind: "remove", member_id: "a" } }]);
  at.applyView({ crew: { ...CREW, agents: [CREW.agents[1]] } });
  await at.settle();
  await at.edit(1);
  assert.equal(at.find("[data-agent-remove]").disabled, true);
  at.restore();
});

test("a lost connection ends the wait and says the change is not confirmed", async () => {
  const at = page();
  await at.settle();
  await at.edit(1);
  await at.submit();
  at.connectionLost();
  await at.settle();
  assert.match(at.find('[role="alert"]').textContent, /before the change was confirmed/);
  assert.equal(at.find("[data-crew-add]").disabled, true);
  at.reload();
  assert.deepEqual(at.sent.at(-1), { kind: "get_first_run_setup", refresh: true });
  at.restore();
});
