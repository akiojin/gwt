// Starting an agent by hand: gwt sends the whole wizard after every change, and
// the page shows it without losing what a person is in the middle of.
import { test } from "node:test";
import assert from "node:assert/strict";
import { launchWizardHarness } from "./launch-wizard-harness.mjs";

const [BACK, CANCEL, SUBMIT] = ["#wizard-back-button", "#wizard-cancel-button", "#wizard-submit-button"];
const settings = (extra = {}) => ({ show_manual_setup: true, show_agent_settings: true, selected_launch_target: "agent",
  launch_target_options: [{ value: "agent", label: "Agent" }, { value: "shell", label: "Shell" }],
  agent_options: [{ value: "claude", label: "Claude Code", color: "yellow" }, { value: "codex", label: "Codex" }], selected_agent_id: "claude", ...extra });
const REASONING = ["auto", "low", "medium", "high"].map(value => ({ value, label: value.toUpperCase(), description: `${value} effort` }));
const radio = (page, group) => [...page.document.querySelectorAll(`[role="radiogroup"][aria-label="${group}"] button`)]
  .filter(button => button.getAttribute("aria-checked") === "true").map(button => button.textContent);

test("the dialog opens and closes with the wizard, holds the focus and gives it back", async () => {
  const page = await launchWizardHarness();
  const modal = page.find("#wizard-modal"), dialog = page.find(".modal-shell"), opener = page.find("#opener");
  assert.equal(modal.classList.contains("open"), false);
  page.surface.openLaunchAgentPendingWizard();
  assert.deepEqual([modal.classList.contains("open"), modal.hasAttribute("aria-hidden"), dialog.getAttribute("aria-busy")], [true, false, "true"]);
  assert.match(page.body(), /Preparing Launch Agent\.\.\./);
  assert.deepEqual([page.find(CANCEL).disabled, page.find(SUBMIT)], [true, null]);
  assert.ok(page.document.activeElement === dialog);
  assert.deepEqual(page.surface.visibilityModel.read(), { open: true });
  page.show({});
  assert.equal(dialog.getAttribute("aria-busy"), "false");
  assert.deepEqual([BACK, CANCEL, SUBMIT].map(button => page.find(button).textContent), ["Back", "Cancel", "Launch"]);
  assert.equal(page.find("#wizard-meta").textContent, "Selected branch · work/one");
  page.show(null);
  assert.deepEqual([modal.classList.contains("open"), modal.getAttribute("aria-hidden"), dialog.childElementCount], [false, "true", 0]);
  assert.ok(page.document.activeElement === opener);
  assert.deepEqual(page.surface.visibilityModel.read(), { open: false });
});

test("a wizard that could not open says why and closes here, whatever gwt sends without a wizard", async () => {
  const page = await launchWizardHarness();
  page.surface.applyLaunchWizardOpenErrorEvent({ title: "Start Work", message: "No agent is installed." });
  assert.equal(page.find("[role=alert]").textContent, "No agent is installed.");
  page.show(null);
  assert.ok(page.find("[role=alert]"), "the reason stays until it is read");
  assert.equal(page.surface.handleWizardEscapeKeydown({ preventDefault() {} }), true);
  assert.equal(page.find("#wizard-modal").classList.contains("open"), false);
  assert.deepEqual(page.sent, []);
  assert.equal(page.surface.handleWizardEscapeKeydown({ preventDefault() {} }), false, "a closed wizard leaves the key to others");
});

test("Launch locks the wizard at once and until gwt has prepared the work", async () => {
  const page = await launchWizardHarness();
  page.show(settings());
  page.click(SUBMIT);
  page.click(SUBMIT);
  assert.deepEqual(page.sent, [{ kind: "submit" }]);
  assert.equal(page.find(SUBMIT).textContent, "Launching...");
  assert.match(page.body(), /Preparing worktree\.\.\./);
  assert.equal(page.find(".launch-panel").hasAttribute("disabled"), true);
  page.show(settings({ launch_materialization_pending: true, launch_materialization_message: "Creating the branch..." }));
  assert.match(page.body(), /Creating the branch\.\.\./);
  assert.equal(page.find(CANCEL).disabled, true);
  page.show(settings({ error: "The branch exists." }));
  assert.deepEqual([page.find(SUBMIT).textContent, page.find(CANCEL).disabled, page.find("[role=alert]").textContent], ["Launch", false, "The branch exists."]);
});

test("Launch says what it does next, and waits for what is still being read", async () => {
  const page = await launchWizardHarness();
  const label = extra => { page.show(settings(extra)); const button = page.find(SUBMIT); return [button.textContent, button.disabled]; };
  assert.deepEqual(label({ is_hydrating: true }), ["Loading...", true]);
  assert.deepEqual(label({ runtime_context_resolved: false }), ["Continue", false]);
  assert.deepEqual(label({ branch_mode: "create_new" }), ["Create and launch", false]);
  assert.deepEqual(label({ primary_action_label: "Save", primary_action_enabled: false }), ["Save", true]);
  assert.deepEqual(label({ runtime_resolution_pending: true, runtime_resolution_message: "Reading Docker..." }), ["Launch", true]);
  assert.match(page.body(), /Reading Docker\.\.\./);
  assert.deepEqual([page.find(CANCEL).disabled, page.find(".launch-panel").hasAttribute("disabled")], [false, true]);
});

test("a choice stands until gwt answers it, and a wizard sent for another reason does not turn it back", async () => {
  const page = await launchWizardHarness();
  const at = (answered_actions, level, extra) => page.show(settings({ show_reasoning: true, reasoning_options: REASONING, selected_reasoning: level,
    model_options: [{ value: "opus", label: "Opus" }, { value: "fable", label: "Fable" }], selected_model: "opus", answered_actions, ...extra }));
  at(4, "low");
  const slider = page.find(".launch-range__input");
  await page.settle(slider, "1");
  await page.settle(slider, "2");
  assert.deepEqual(page.sent, [{ kind: "set_reasoning", reasoning: "medium" }, { kind: "set_reasoning", reasoning: "high" }]);
  for (let news = 0; news < 3; news += 1) at(4, "low");
  assert.equal(page.value(slider), 2, "news that was on its way does not move the slider back");
  at(5, "medium");
  assert.equal(page.value(slider), 2, "nor does the answer to the first key");
  at(6, "high");
  assert.equal(page.value(slider), 2);
  at(6, "low");
  assert.equal(page.value(slider), 0, "an answered slider follows gwt");
  assert.equal(page.find(".launch-range__input"), slider, "the slider is never made anew");

  page.click('[data-value="codex"]');
  assert.deepEqual(radio(page, "Agent"), ["Codex"]);
  at(7, "low");
  assert.deepEqual(radio(page, "Agent"), ["Claude Code"], "a choice gwt refused is not shown as made");

  // The page takes only the newest of several wizards that arrive together.
  await page.settle(slider, "2");
  await page.settle(slider, "1");
  at(9, "high");
  assert.equal(page.value(slider), 2);
});

test("after a new connection the wizard gwt sends is the truth", async () => {
  const page = await launchWizardHarness();
  const at = answered_actions => page.show(settings({ model_options: [{ value: "opus", label: "Opus" }, { value: "fable", label: "Fable" }], selected_model: "opus", answered_actions }));
  at(1);
  await page.choose("Model", "fable");
  page.surface.handleLaunchWizardTransportChange(false);
  assert.equal(page.selected("Model"), "fable", "the choice is kept while there is no connection");
  page.surface.handleLaunchWizardTransportChange(true);
  at(1);
  assert.equal(page.selected("Model"), "opus", "a change that was lost is not shown as made");
  // A wizard that starts over counts from zero.
  await page.choose("Model", "fable");
  at(0);
  assert.equal(page.selected("Model"), "opus");
});

test("a choice that could not be sent goes back to what gwt has", async () => {
  const page = await launchWizardHarness({ sendResult: "unavailable" });
  page.show(settings());
  page.click('[data-value="codex"]');
  assert.deepEqual(radio(page, "Agent"), ["Claude Code"]);
});

test("moving the slider only shows the step; Auto is a mode beside it", async () => {
  const page = await launchWizardHarness();
  const at = level => page.show(settings({ show_reasoning: true, reasoning_options: REASONING, selected_reasoning: level }));
  at("low");
  const slider = page.find(".launch-range__input");
  await page.write(slider, "2");
  assert.deepEqual([page.find("[data-reasoning-description]").textContent, slider.getAttribute("aria-valuetext")], ["high effort", "HIGH"]);
  assert.equal(page.find(".launch-range__tick[data-active]").textContent, "HIGH");
  at("low");
  assert.equal(page.value(slider), 2, "an update leaves a slider that is being moved alone");
  assert.deepEqual(page.sent, []);
  await page.settle(slider, "2");
  at("high");
  await page.check('[aria-label="Auto reasoning effort"]', true);
  assert.deepEqual(page.last(), { kind: "set_reasoning", reasoning: "auto" });
  at("auto");
  assert.deepEqual([slider.disabled, page.find(".launch-range").dataset.suspended, page.find("[data-reasoning-description]").textContent], [true, "true", "auto effort"]);
  await page.check('[aria-label="Auto reasoning effort"]', false);
  assert.deepEqual(page.last(), { kind: "set_reasoning", reasoning: "high" }, "it goes back to the step before Auto");
});

test("few short choices stand side by side and many go into a list; arrows move, Enter chooses", async () => {
  const page = await launchWizardHarness();
  page.show(settings());
  const buttons = [...page.document.querySelectorAll('[role="radiogroup"][aria-label="Agent"] button')];
  assert.deepEqual(buttons.map(button => button.getAttribute("tabindex")), ["0", "-1"]);
  assert.ok(buttons[0].querySelector(".agent-dot"));
  buttons[0].focus();
  assert.equal(page.key(buttons[0], "ArrowRight").defaultPrevented, true);
  assert.ok(page.document.activeElement === buttons[1]);
  assert.deepEqual(page.sent, [], "looking is not choosing");
  page.key(buttons[1], "Enter");
  assert.deepEqual(page.last(), { kind: "set_agent", agent_id: "codex" });
  page.show(settings({ agent_options: ["claude", "codex", "grok", "muse", "qwen"].map(value => ({ value, label: value })) }));
  assert.equal(page.selected("Agent"), "claude");
  page.show(settings({ selected_agent_id: "gone" }));
  assert.equal(page.find('[role="radiogroup"][aria-label="Agent"] button').getAttribute("tabindex"), "0", "a group without a choice can still be reached");
});

// tools-and-accounts FR-035
test("an account that gwt never picks by itself is chosen here, and brings its model", async () => {
  const page = await launchWizardHarness();
  page.show(settings({ model_is_chosen: true, selected_model: "opus" }));
  assert.equal(page.find('select[aria-label="Account"]'), null, "there is nothing to choose between");
  const account_options = [{ value: "", label: "gwt picks the account" }, { value: "model-server-1", label: "Z.ai …9c1d" }];
  page.show(settings({ model_is_chosen: true, selected_model: "opus", account_options }));
  assert.equal(page.selected("Account"), "");
  assert.match(page.body(), /opus/);
  page.show(settings({ model_is_chosen: true, selected_model: "opus", account_options, selected_account: "model-server-1", account_model: "glm-5.4" }));
  assert.equal(page.selected("Account"), "model-server-1");
  assert.match(page.body(), /glm-5\.4.*The model you chose for this account/s);
  assert.doesNotMatch(page.body(), /opus/);
});

test("a saved model that is no longer offered stays, named as unavailable, with the reason beside it", async () => {
  const page = await launchWizardHarness();
  page.show(settings({ selected_agent_id: "codex", selected_model: "retired", model_options: [{ value: "current", label: "Current" }], model_fallback_notice: "Codex no longer offers retired." }));
  assert.equal(page.selected("Model"), "retired");
  assert.deepEqual([...page.find('select[aria-label="Model"]').children].map(option => [option.textContent, option.hasAttribute("disabled")]), [["retired · unavailable", true], ["Current", false]]);
  assert.match(page.body(), /Codex no longer offers retired\./);
  assert.equal(page.find("[role=alert]"), null, "it never blocks the launch");
  assert.equal(page.find(SUBMIT).disabled, false);
});

test("where gwt picks the model nobody is asked for one", async () => {
  const page = await launchWizardHarness();
  page.show(settings({ model_is_chosen: true, selected_model: "opus", selected_reasoning: "medium", model_options: [{ value: "opus", label: "Opus" }] }));
  assert.equal(page.find('[aria-label="Model"], .launch-range__input'), null);
  assert.match(page.body(), /opus · Standard.*gwt picks the model and reasoning for new work\./);
});

test("Codex has a speed and Claude a Fast mode; Ultrafast is offered only when Codex reports it", async () => {
  const page = await launchWizardHarness();
  const show = extra => page.show(settings({ selected_agent_id: "codex", show_codex_speed: true, show_fast_mode: true, codex_speed: "fast", ...extra }));
  const speeds = () => page.texts('[role="radiogroup"][aria-label="Speed"] button');
  const reason = "Codex does not offer Ultrafast for this model on this account.";
  show({ codex_ultrafast_unavailable_reason: reason });
  assert.deepEqual(speeds(), ["Off", "Fast"]);
  assert.match(page.body(), /does not offer Ultrafast/);
  show({});
  assert.deepEqual(speeds(), ["Off", "Fast"]);
  assert.match(page.body(), /Ultrafast availability is unknown/);
  show({ codex_speed: "ultrafast", codex_ultrafast_unavailable_reason: reason });
  assert.deepEqual(speeds(), ["Off", "Fast", "Ultrafast"], "a saved speed stays visible");
  page.click('[data-value="ultrafast"]');
  assert.deepEqual(page.sent, [], "and cannot be chosen again");
  show({ codex_ultrafast_unavailable_reason: null });
  page.click('[data-value="ultrafast"]');
  assert.deepEqual(page.last(), { kind: "set_codex_speed", speed: "ultrafast" });
  assert.equal(page.find('[aria-label="Use Claude Code Fast mode"]'), null);
  show({ selected_agent_id: "claude", fast_mode: true });
  assert.deepEqual([speeds(), page.checked('[aria-label="Use Claude Code Fast mode"]')], [[], true]);
  await page.check('[aria-label="Use Claude Code Fast mode"]', false);
  assert.deepEqual(page.last(), { kind: "set_fast_mode", enabled: false });
  show({ selected_agent_id: "grok" });
  assert.doesNotMatch(page.body(), /Ultrafast|Fast mode/);
});

test("the branch can be the selected one or a new one, whose name is sent when the field is left", async () => {
  const page = await launchWizardHarness();
  page.show(settings());
  assert.deepEqual(page.texts(".launch-choice-button.selected .launch-choice-title"), ["Use selected"]);
  page.click(".launch-choice-button:not(.selected)");
  assert.deepEqual(page.last(), { kind: "set_branch_mode", create_new: true });
  const create = extra => page.show(settings({ branch_mode: "create_new", branch_name: "feature/", selected_branch_type: "feature/",
    branch_type_options: [{ value: "feature/", label: "Feature" }, { value: "fix/", label: "Fix" }], ...extra }));
  create();
  const name = '[aria-label="Branch name"]';
  await page.write(name, "feature/login");
  create({ is_hydrating: true });
  assert.equal(page.value(name), "feature/login", "an update keeps what is being written");
  assert.equal(page.sent.length, 1);
  page.leave(name);
  assert.deepEqual(page.last(), { kind: "set_branch_name", value: "feature/login" });
  page.leave(name);
  assert.equal(page.sent.length, 2, "once");
  await page.write(name, "feature/logout");
  page.click(SUBMIT);
  assert.equal(page.find(SUBMIT).disabled, true);
  create({ branch_name: "feature/login" });
  page.click(SUBMIT);
  assert.deepEqual(page.sent.slice(-2).map(action => action.kind), ["set_branch_name", "submit"], "a name still being written goes first");
  create({ branch_name: "fix/login" });
  assert.equal(page.value(name), "fix/login", "a name gwt changed is shown");
});

test("the rail goes back to steps already reached, with the mouse and the keyboard", async () => {
  const page = await launchWizardHarness();
  page.show(settings({ progress_steps: [{ key: "path", label: "Path", state: "done" }, { key: "setup", label: "Settings", state: "active" }, { key: "start", label: "Confirm", state: "pending" }] }));
  assert.deepEqual([...page.document.querySelectorAll(".wizard-progress-step")].map(step => step.getAttribute("aria-label")), ["Go to Path step", "Go to Settings step", null]);
  page.click('[aria-label="Go to Path step"]');
  page.key('[aria-label="Go to Settings step"]', "Enter");
  page.click('.wizard-progress-step[data-state="pending"]');
  assert.deepEqual(page.sent, [{ kind: "goto_step", phase: "path" }, { kind: "goto_step", phase: "settings" }]);
});

test("one phase is shown at a time", async () => {
  const page = await launchWizardHarness();
  const titles = extra => { page.show(settings(extra)); return page.texts(".launch-section-title"); };
  assert.deepEqual(titles({}), ["Branch", "Launch"]);
  const runtime = { show_runtime_confirmation: true, show_runtime_target: true, runtime_target_options: [{ value: "host", label: "Host" }, { value: "docker", label: "Docker" }], selected_runtime_target: "host" };
  assert.deepEqual(titles(runtime), ["Runtime"]);
  page.click('[data-value="docker"]');
  assert.deepEqual(page.last(), { kind: "set_runtime_target", target: "Docker" });
  assert.deepEqual(titles({ ...runtime, show_confirm: true, launch_summary: [{ label: "Agent", value: "Claude Code" }] }), ["Confirm"]);
  assert.match(page.find(".wizard-confirm-summary").textContent, /AgentClaude Code/);
  assert.deepEqual(titles({ ...runtime, show_runtime_target: false }), ["Runtime"], "a place that cannot be chosen is still named");
  assert.match(page.body(), /Runtime targetHost/);
});

test("Docker services and lifecycles are sent in gwt's own words", async () => {
  const page = await launchWizardHarness();
  page.show({ show_runtime_confirmation: true, show_docker_service: true, docker_service_options: [{ value: "web", label: "web" }, { value: "db", label: "db" }], selected_docker_service: "web",
    show_docker_lifecycle: true, docker_lifecycle_options: [{ value: "connect", label: "Connect" }, { value: "create_and_start", label: "Create and start" }], selected_docker_lifecycle: "connect", runtime_target_note: "From the last launch." });
  await page.choose("Docker service", "db");
  await page.choose("Docker lifecycle", "create_and_start");
  assert.deepEqual(page.sent, [{ kind: "set_docker_service", service: "db" }, { kind: "set_docker_lifecycle", intent: "CreateAndStart" }]);
  assert.match(page.body(), /From the last launch\./);
});

test("start methods are grouped by gwt's advice and act at once", async () => {
  const page = await launchWizardHarness();
  const methods = [{ kind: "launch_new", label: "Start new", group: "recommended", recommended: true, badge: "Best" }, { kind: "continue_last_session", label: "Continue", detail: "2 hours ago" },
    { kind: "focus_running_session", label: "Focus", enabled: false, detail: "Hidden", disabled_reason: "Nothing runs." }];
  page.show({ show_start_methods: true, start_methods: methods });
  assert.deepEqual(page.texts(".start-method-group-title"), ["Recommended", "Available", "Unavailable"]);
  assert.deepEqual([...page.document.querySelectorAll(".start-method-button")].map(button => [button.dataset.executionIntent, button.disabled]), [["launch", false], ["resume", false], ["focus", true]]);
  assert.match(page.body(), /Nothing runs\./);
  page.click('[data-execution-intent="resume"]');
  page.click('[data-execution-intent="launch"]');
  assert.deepEqual(page.sent, [{ kind: "use_start_method", method: "continue_last_session" }], "one at a time");
  assert.equal(page.find(".is-pending .start-method-title").textContent, "Opening...");
});

test("an existing remote branch is shown by its name and sent as gwt knows it", async () => {
  const page = await launchWizardHarness();
  page.show({ mode: "existing_branch" });
  assert.match(page.body(), /Fetching remote branches\.\.\./);
  page.show({ mode: "existing_branch", open_branch_candidates: ["origin/feature/login"] });
  assert.equal(page.find("[data-existing-branch] .start-method-title").textContent, "feature/login");
  page.click("[data-existing-branch]");
  assert.deepEqual(page.last(), { kind: "select_existing_branch", branch_name: "origin/feature/login" });
});

test("a request can be written for the Plan Agent, and similar work is looked for once writing pauses", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const page = await launchWizardHarness();
  const open = () => page.show({ show_branch_controls: false, show_manual_setup: true });
  const request = ".launch-intake-input", answer = (id, results) => page.surface.applyWorkAdvisoryResultEvent({ request_id: id, results });
  open();
  assert.equal(page.find("#wizard-meta").textContent, "Plan Agent launch");
  assert.equal(page.find("#wizard-work-advisory"), null, "nothing is said before anything is written");
  await page.write(request, "Fix");
  await page.write(request, "Fix the login");
  assert.match(page.find("#wizard-work-advisory").textContent, /Searching related work/);
  t.mock.timers.tick(1000);
  assert.deepEqual(page.searches.map(({ query }) => query), ["Fix the login"]);
  open();
  assert.equal(page.value(request), "Fix the login", "an update keeps the text");
  answer(page.searches[0].request_id, Array.from({ length: 7 }, (_, index) => ({ title: `Work ${index}`, scope: "issue" })));
  assert.equal(page.texts(".launch-advisory-item").length, 5);
  assert.deepEqual(page.sent, []);
  page.leave(request);
  page.leave(request);
  assert.deepEqual(page.sent, [{ kind: "set_initial_prompt", value: "Fix the login" }]);

  await page.write(request, "Fix the logout");
  t.mock.timers.tick(1000);
  await page.write(request, "");
  answer(page.searches[1].request_id, [{ title: "Late" }]);
  assert.equal(page.find("#wizard-work-advisory"), null, "an answer to a text that is gone says nothing");
  await page.write(request, "Left over");
  page.show(null);
  open();
  assert.equal(page.value(request), "", "a wizard that opens does not show the last request");
});

test("similar work opens from the list, and the request is there again for whoever starts anyway", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const page = await launchWizardHarness();
  const request = ".launch-intake-input", open = () => page.show({ show_branch_controls: false });
  const find = async text => {
    await page.write(request, text);
    t.mock.timers.tick(1000);
    page.surface.applyWorkAdvisoryResultEvent({ request_id: page.searches.at(-1).request_id, results: [
      { title: "Login of last month", scope: "works", target: { kind: "work", work_id: "w", issue_number: 7 } },
      { title: "Work without an Issue", scope: "works", target: { kind: "work", work_id: "x" } }] });
  };
  open();
  await find("Fix the login");
  assert.deepEqual(page.texts(".launch-advisory-scope"), ["Earlier work", "Earlier work"]);
  assert.deepEqual([...page.document.querySelectorAll(".launch-advisory button")].map(button => button.getAttribute("aria-label")),
    ["Open Login of last month"], "what has no screen of its own offers no button");
  page.click(".launch-advisory button");
  assert.deepEqual([page.sent, page.opened], [[{ kind: "cancel" }], ["Login of last month"]]);
  page.show(null);
  open();
  assert.equal(page.value(request), "Fix the login");
  assert.deepEqual(page.last(), { kind: "set_initial_prompt", value: "Fix the login" }, "the new launch has it too");
  page.show(null);
  open();
  assert.equal(page.value(request), "", "it comes back once");

  await find("Fix the logout");
  page.click(".launch-advisory button");
  page.show(null);
  page.project = "/two";
  open();
  assert.equal(page.value(request), "", "the text of one project is not shown in another");
});

test("a search whose answer was lost with the connection is made once more", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const page = await launchWizardHarness();
  page.show({ show_branch_controls: false });
  await page.write(".launch-intake-input", "  shared state  ");
  page.surface.resyncWorkAdvisory([]);
  t.mock.timers.tick(1000);
  assert.deepEqual(page.searches.map(({ query }) => query), ["shared state"], "a search still to be made is not doubled");
  page.surface.resyncWorkAdvisory([page.searches[0].request_id]);
  t.mock.timers.tick(1000);
  assert.equal(page.searches.length, 1, "one sent again from the queue is already on its way");
  page.surface.resyncWorkAdvisory([]);
  t.mock.timers.tick(1000);
  assert.equal(page.searches.length, 2);
  page.surface.applyWorkAdvisoryResultEvent({ request_id: page.searches[0].request_id, results: [] });
  assert.ok(page.find(".launch-advisory-loading"), "the old answer does not settle it");
  page.surface.applyWorkAdvisoryResultEvent({ request_id: page.searches[1].request_id, results: [] });
  page.surface.resyncWorkAdvisory([]);
  t.mock.timers.tick(1000);
  assert.equal(page.searches.length, 2);
});

test("a launch on an Issue is planned in stages: the tool, then the plan", async () => {
  const page = await launchWizardHarness();
  const plan = { stage: "tool", issue_number: 42, branch: "work/issue-42", branch_detail: "New branch", permissions: "Without confirmations",
    tools: [{ tool: null, name: "Let gwt choose", status: "Now Codex · high", available: true, selected: true }, { tool: "claude", name: "Claude Code", available: true }, { tool: "grok", name: "Grok Build", available: false, status: "At its limit" }] };
  page.show(settings({ issue_plan: plan }));
  assert.deepEqual(page.texts(".launch-section-title"), ["Issue", "Tool"], "the settings are not shown");
  assert.match(page.find(".issue-tool-option").textContent, /Let gwt chooseNow Codex · high/);
  assert.doesNotMatch(page.body(), /assignee|personality|registered/i, "nobody is registered, so nobody is chosen");
  page.click('[data-issue-tool=""]');
  page.click('[data-issue-tool="grok"]');
  assert.deepEqual(page.sent, []);
  page.click('[data-issue-tool="claude"]');
  assert.deepEqual(page.last(), { kind: "set_issue_tool", tool: "claude" });
  const chosen = { ...plan, tools: plan.tools.map(tool => ({ ...tool, selected: tool.tool === "claude" })) };
  page.show(settings({ issue_plan: chosen }));
  page.click('[data-issue-tool=""]');
  assert.deepEqual(page.last(), { kind: "set_issue_tool", tool: null });
  page.show(settings({ issue_plan: { ...plan, stage: "plan" }, show_branch_controls: false, execution_environment: { name: "Claude 2", priority: 2, note: "Second", skipped: [{ priority: 1, name: "Claude 1", reason: "Limit reached" }] } }));
  assert.deepEqual(page.texts(".launch-section-title"), ["Tool", "Account", "Plan"]);
  assert.match(page.body(), /Account · Claude 2Second1\. Claude 1 — Limit reached/);
  assert.match(page.body(), /work\/issue-42New branch.*Without confirmations/);
  assert.equal(page.find(".launch-intake-input"), null, "it already has its Issue");
  page.click(".issue-plan-change-tool");
  assert.deepEqual(page.last(), { kind: "goto_step", phase: "settings" });
});

test("notes beside the settings come from gwt, and none is shown without one", async () => {
  const page = await launchWizardHarness();
  page.show(settings());
  assert.deepEqual([".launch-agent-setup", ".launch-pool-impact", ".launch-environment"].map(page.find), [null, null, null]);
  assert.match(page.find(".launch-override-note").textContent, /apply to this launch only/);
  page.show(settings({ agent_setup: { agent_id: "claude", kind: "install", title: "Not installed", detail: "gwt can install it.", action_label: "Install" }, safety_hooks_notice: "gwt's hooks do not run here.",
    execution_environment: { name: "Claude 1", note: "First" }, issue_monitor_pool_impact: { action: "replace", title: "Replaces", detail: "Candidate 1" } }));
  assert.deepEqual([page.find(".launch-agent-setup").dataset.setupKind, page.find(".launch-safety-hooks").textContent], ["install", "No gwt safety hooksgwt's hooks do not run here."]);
  assert.match(page.body(), /ReplacesCandidate 1/);
  page.click(".launch-agent-setup__action");
  assert.deepEqual(page.last(), { kind: "run_agent_setup" });
  page.show(settings({ agent_setup: { pending: true, title: "Installing", status: "Downloading", action_label: "Install" } }));
  assert.deepEqual([page.find(".launch-agent-setup").getAttribute("aria-busy"), page.find("[role=status]").textContent, page.find(".launch-agent-setup__action").disabled, page.find(".launch-panel").hasAttribute("disabled")], ["true", "Downloading", true, true]);
});

test("the scheduler's settings are one set for each candidate, edited one at a time", async () => {
  const page = await launchWizardHarness();
  const pool = { active_index: 1, sets: [{ agent_id: "codex", agent_member_id: "m1", summary: [{ label: "Agent", value: "Codex" }] }, { agent_id: "claude", agent_member_id: "m2" }],
    add_disabled_reason: "Every member is in the list.", resulting_summary: "Mika, Ren" };
  page.show(settings({ issue_monitor_pool: pool }));
  const sets = [...page.document.querySelectorAll(".launch-agent-set")];
  assert.deepEqual(sets.map(set => [set.dataset.agentMemberId, set.classList.contains("is-open"), set.textContent.includes("Claude Code")]), [["m1", false, false], ["m2", true, true]]);
  assert.match(sets[0].textContent, /Launches first.*AgentCodex/);
  for (const label of ["Edit Agent Settings 1", "Move Agent Settings 2 up", "Remove Agent Settings 1", "Move Agent Settings 1 up", "Add Agent Settings"]) page.click(`[aria-label="${label}"]`);
  assert.deepEqual(page.sent, [{ kind: "select_agent_settings_set", index: 0 }, { kind: "move_agent_settings_set", index: 1, to: 0 }, { kind: "remove_agent_settings_set", index: 0 }]);
  assert.equal(page.find('[aria-label="Add Agent Settings"]').title, "Every member is in the list.");
  assert.match(page.find(".launch-agent-sets__order").textContent, /After saving: Mika, Ren/);
  assert.equal(page.find(".launch-override-note"), null, "saved settings are no override");
});

test("Hermes offers what its own settings hold, and anything else can be written", async () => {
  const page = await launchWizardHarness();
  const show = extra => page.show(settings({ selected_agent_id: "hermes", show_hermes_options: true, hermes_provider: "", hermes_provider_options: ["anthropic", "openai"], hermes_toolset_options: ["web", "files"], hermes_toolsets: "web,custom", ...extra }));
  show();
  await page.choose("Provider", "openai");
  assert.deepEqual(page.last(), { kind: "set_hermes_option", field: "provider", value: "openai" });
  show({ hermes_provider: "openai" });
  await page.choose("Provider", "__other__");
  assert.ok(page.document.activeElement === page.find('[aria-label="Custom provider"]'));
  await page.settle('[aria-label="Custom provider"]', "local");
  assert.deepEqual(page.last(), { kind: "set_hermes_option", field: "provider", value: "local" });
  show({ hermes_provider: "local" });
  assert.deepEqual([page.selected("Provider"), page.value('[aria-label="Custom provider"]')], ["__other__", "local"]);
  assert.deepEqual([page.checked('[aria-label="Toolsets: web"]'), page.value('[aria-label="Other toolsets"]')], [true, "custom"]);
  await page.check('[aria-label="Toolsets: files"]', true);
  assert.deepEqual(page.last(), { kind: "set_hermes_option", field: "toolsets", value: "web,files,custom" });
  show({ hermes_toolsets: "web,files,custom" });
  await page.settle('[aria-label="Other toolsets"]', " a, b ,a");
  assert.deepEqual(page.last(), { kind: "set_hermes_option", field: "toolsets", value: "web,files,a,b" });
  await page.settle('[aria-label="Max turns"]', "40");
  assert.deepEqual(page.last(), { kind: "set_hermes_option", field: "max_turns", value: "40" });
});

test("tools without a list of models take its name, and a shell has no agent settings", async () => {
  const page = await launchWizardHarness();
  for (const [tool, hint] of [["grok", /Grok model id/], ["muse", /muse-wonder/], ["qwen", /Qwen Code/]]) {
    page.show(settings({ selected_agent_id: tool }));
    assert.match(page.find('[aria-label="Model"]').getAttribute("placeholder"), hint);
  }
  await page.settle('[aria-label="Model"]', "qwen-max");
  assert.deepEqual(page.last(), { kind: "set_model", model: "qwen-max" });
  page.show(settings({ show_opencode_options: true, selected_agent_id: "opencode" }));
  assert.match(page.body(), /OpenCode options/);
  page.show(settings({ show_agent_settings: false, selected_launch_target: "shell", show_linked_issue: true, linked_issue_number: 42 }));
  assert.match(page.body(), /Open a plain shell.*#42/);
  const linked = [...page.document.querySelectorAll(".launch-section")].find(section => section.textContent.startsWith("Linked issue"));
  assert.equal(linked.querySelector("input, select, button"), null, "the Issue it came from cannot be changed here");
  assert.equal(page.find('[aria-label="Agent"]'), null);
});
