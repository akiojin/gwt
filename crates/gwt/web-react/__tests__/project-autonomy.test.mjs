// @vitest-environment linkedom
/* Issue #7728 — the one project stop/start (design items 56, 179 and 191).
 *
 * AC-1: one confirmation and one operation for every entry point.
 * AC-2: monitoring has no switch of its own; it is part of the project stop.
 */
import test, { mock } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { KeepRunning, ProjectAutonomy, useProjectRun } from "../src/surfaces/ProjectAutonomy.jsx";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function mount(autonomy, more = {}, surface = ProjectAutonomy) {
  const { document, window } = parseHTML("<!doctype html><html><body><div id=\"root\"></div></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const root = createRoot(document.getElementById("root"));
  const render = next => act(() => root.render(React.createElement(surface, {
    ...more, autonomy: next, projectTitle: "gwt", onSetRunning: (running, force, automatic) => sent.push(force ?? (automatic ? "start with automatic work" : running)),
  })));
  render(autonomy);
  const state = () => document.querySelector("[data-project-autonomy-state]");
  const action = () => document.querySelector("[data-project-autonomy-action]");
  const force = () => document.querySelector("[data-project-autonomy-action^=force-stop]");
  const click = node => act(() => node.click());
  return { document, root, sent, render, state, action, force, click };
}

test("a running project stops only after the shared confirmation", () => {
  const page = mount({ monitor_enabled: true, pm_paused: false, active_agents: 2 });
  assert.equal(page.state().textContent, "Running");
  assert.equal(page.action().getAttribute("data-project-autonomy-action"), "stop");

  page.click(page.action());
  const dialog = page.document.querySelector("[data-project-stop-dialog] [role=dialog]");
  assert.ok(dialog, "Stop opens the confirmation");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.match(dialog.textContent, /Stop this project\?/);
  assert.match(dialog.textContent, /New assignments and the Project Manager patrol stop now/);
  assert.match(dialog.textContent, /Until then, Keep running takes the stop back/);
  assert.deepEqual(page.sent, [], "nothing is sent before confirmation");
  // Tab stays in the dialog that covers the page.
  const tab = new page.document.defaultView.Event("keydown", { bubbles: true, cancelable: true });
  Object.assign(tab, { key: "Tab", shiftKey: true });
  page.document.dispatchEvent(tab);
  assert.equal(tab.defaultPrevented, true);

  page.click(page.document.querySelector("[data-project-stop-cancel]"));
  assert.equal(page.document.querySelector("[data-project-stop-dialog]"), null);
  assert.deepEqual(page.sent, []);

  page.click(page.action());
  page.click(page.document.querySelector("[data-project-stop-confirm]"));
  assert.deepEqual(page.sent, [false], "confirm sends one stop");
  assert.equal(page.document.querySelector("[data-project-stop-dialog]"), null);
});

test("Stop pending is taken back in one press, and a stopped project starts without a dialog", () => {
  const page = mount({ monitor_enabled: false, pm_paused: true, active_agents: 1 });
  assert.equal(page.state().textContent, "Stop pending · 1 agent finishing");
  assert.equal(page.action().textContent, "Keep running");
  page.click(page.action());
  assert.deepEqual(page.sent, [true]);
  assert.equal(page.document.querySelector("[role=dialog]"), null, "what ran goes on, so nothing is asked");

  page.render({ monitor_enabled: false, pm_paused: true, active_agents: 0 });
  assert.equal(page.state().textContent, "Stopped");
  assert.equal(page.action().textContent, "Start");
  page.click(page.action());
  assert.deepEqual(page.sent, [true, true]);
  assert.equal(page.document.querySelector("[data-project-stop-dialog]"), null);
});

test("on the Tasks screen the switch and the link beside its note both take the stop back", () => {
  const pending = { monitor_enabled: false, pm_paused: true, active_agents: 1, start_notice: true };
  const page = mount(pending, { switchLabel: "Run automatically" });
  const control = page.document.querySelector("[role=switch]");
  assert.equal(control.getAttribute("aria-checked"), "false");
  assert.equal(control.disabled, false);
  page.click(control);
  assert.deepEqual(page.sent, [true]);

  const Link = props => React.createElement(KeepRunning, { run: useProjectRun(props) });
  const link = mount(pending, {}, Link);
  link.click(link.document.querySelector("[data-action=keep-running]"));
  assert.deepEqual(link.sent, [true]);
  for (const autonomy of [{ ...pending, active_agents: 0 }, { ...pending, monitor_enabled: true, pm_paused: false }, null]) {
    link.render(autonomy);
    assert.equal(link.document.querySelector("[data-action=keep-running]"), null);
  }
});

test("the Start that turns automatic work on says so first", () => {
  const stopped = { monitor_enabled: false, pm_paused: true, active_agents: 0 };
  const page = mount({ ...stopped, start_notice: true });
  const dialog = () => page.document.querySelector("[data-project-start-dialog] [role=dialog]");
  page.click(page.action());
  assert.match(dialog().textContent, /Run automatically\?/);
  assert.match(dialog().textContent, /without asking you first/);
  assert.match(dialog().textContent, /public GitHub repository/);
  assert.match(dialog().textContent, /turn off "Work without asking" in Project settings/);
  assert.deepEqual(page.sent, [], "nothing starts before the user goes on");

  page.click(page.document.querySelector("[data-project-stop-cancel]"));
  assert.equal(dialog(), null);
  assert.deepEqual(page.sent, []);

  page.click(page.action());
  page.click(page.document.querySelector("[data-project-start-confirm]"));
  assert.deepEqual(page.sent, ["start with automatic work"]);
  assert.equal(dialog(), null);

  page.render(stopped);
  page.click(page.action());
  assert.equal(dialog(), null, "told once");
  assert.deepEqual(page.sent.at(-1), true);
});

test("only one half running is named, with Start and Stop; missing inputs show Unknown", () => {
  for (const [autonomy, label] of [[{ monitor_enabled: false, pm_paused: false }, "Only the PM runs"], [{ monitor_enabled: true, pm_paused: true }, "Running without the PM"]]) {
    const page = mount({ ...autonomy, active_agents: 0 });
    assert.equal(page.state().textContent, label);
    const actions = [...page.document.querySelectorAll("[data-project-autonomy-action]")];
    assert.deepEqual(actions.map(button => button.getAttribute("data-project-autonomy-action")), ["start", "stop"]);
    page.click(actions[0]);
    assert.deepEqual(page.sent, [true], "Start brings both halves up");
  }
  const unknown = mount({ monitor_enabled: true, pm_paused: null });
  assert.equal(unknown.state().textContent, "Unknown");
  assert.equal(unknown.action(), null, "no action from a guessed state");
});

test("overdue stop lists work and confirms only the unchanged seat", () => {
  const target = { issue_number: 42, window_id: "tab-1::agent-a", claim_id: "c1", delivery_id: "d1" };
  const pending = { monitor_enabled: false, pm_paused: true, active_agents: 1, drain: { deadline_ms: 1, targets: [target] } };
  const page = mount(pending);
  assert.match(page.state().textContent, /#42.*agent-a/);
  page.click(page.force());
  assert.deepEqual(page.sent, []);
  page.render({ ...pending, drain: { deadline_ms: 1, targets: [{ ...target, claim_id: "c2" }] } });
  assert.equal(page.document.querySelector("[data-project-stop-dialog]"), null);
  page.render(pending);
  assert.equal(page.document.querySelector("[data-project-stop-dialog]"), null);
  page.click(page.force());
  page.click(page.document.querySelector("[data-project-stop-confirm]"));
  assert.deepEqual(page.sent, [{ deadline_ms: 1, target }]);
});

test("an observed slot without launch identity is explained and never targeted", () => {
  const page = mount({ monitor_enabled: false, pm_paused: true, active_agents: 1,
    drain: { deadline_ms: 1, targets: [], unbound_issues: [43] } });
  assert.match(page.state().textContent, /#43.*unverified/i);
  assert.equal(page.force(), null);
});

// issue-monitor-autonomous-mode AC-079 to AC-081, AC-121.
test("a press keeps the confirmed state and takes no second one until gwt answers", () => {
  const stopped = { monitor_enabled: false, pm_paused: true, active_agents: 0 }, snapshot = {};
  const page = mount({ ...stopped, snapshot }, { switchLabel: "Run automatically", showState: true });
  const control = () => page.document.querySelector("[role=switch]");
  const seen = () => [control().getAttribute("aria-checked"), control().getAttribute("aria-disabled"), page.document.querySelector(".switch-wait").textContent];
  page.click(control());
  assert.deepEqual(seen(), ["false", "true", "Changing…"]);
  assert.equal(page.state().textContent, "Stopped");
  page.click(control());
  assert.deepEqual(page.sent, [true]);
  // Drawn again for another reason: gwt has not answered.
  page.render({ ...stopped, snapshot });
  assert.deepEqual(seen(), ["false", "true", "Changing…"]);
  page.render({ monitor_enabled: true, pm_paused: false, active_agents: 0, snapshot: {} });
  assert.deepEqual(seen(), ["true", null, ""]);
  // A refusal comes as the same state in a new message.
  page.render({ ...stopped, snapshot });
  page.click(control());
  page.render({ ...stopped, snapshot: {} });
  assert.deepEqual(seen(), ["false", null, ""]);

  // The Project Manager stops first: a half is neither drawn nor the answer.
  const started = { monitor_enabled: true, pm_paused: false, active_agents: 0 };
  page.render({ ...started, snapshot });
  page.click(control());
  page.click(page.document.querySelector("[data-project-stop-confirm]"));
  page.render({ ...started, pm_paused: true, snapshot: {} });
  assert.deepEqual([...seen(), page.state().textContent], ["true", "true", "Changing…", "Running"]);
  page.render({ ...stopped, snapshot: {} });
  assert.deepEqual([...seen(), page.state().textContent], ["false", null, "", "Stopped"]);
  page.render({ ...started, pm_paused: true, snapshot: {} });
  assert.deepEqual(seen(), ["false", null, ""], "an answer ends the wait for good");

  const lost = React.createElement(ProjectAutonomy, { autonomy: stopped, onSetRunning: () => "unavailable" });
  act(() => page.root.render(lost));
  page.click(page.action());
  assert.equal(page.action().hasAttribute("aria-disabled"), false, "nothing was sent, so nothing is waited for");
});

test("a press gwt never answers can be made again", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const page = mount({ monitor_enabled: false, pm_paused: true, active_agents: 0 });
    page.click(page.action());
    assert.equal(page.action().getAttribute("aria-disabled"), "true");
    act(() => mock.timers.tick(10_000));
    page.click(page.action());
    assert.deepEqual(page.sent, [true, true]);
  } finally { mock.timers.reset(); }
});
