// SPEC-1933 and SPEC settings-and-profiles: the settings of this computer, as
// the window shows them and as it saves them.
import { createDeveloperMode } from "../developer-mode.js";
import { createPmOverview, createStandingInstructions } from "../pm-overview.js";
import { createProjectContainers } from "../project-containers.js";
import { createOwnComputers, createTeamSettings } from "../team-settings.js";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createUiStateStore } from "../ui-state-store.js";
import { choose, chosen, createSettings, enterNumber, flip, machine, openTab, panel, rowTitles, saveStatus, settle, system } from "./settings-harness.mjs";
import { typeInto } from "./type-into.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");
const componentsCss = readFileSync(resolve(here, "../styles/components.css"), "utf8");

const RESOURCE = { enabled: true, preset: "custom", priority: "idle", cpu_limit_percent: 35, build_jobs: 2 };
const MACHINE = { kind: "machine_settings", settings_directory: "~/.gwt", terminal_shell: null,
  terminal_shells: ["/bin/zsh", "/opt/homebrew/bin/fish"], measurement_enabled: true, measurement_retention_days: 30 };

test("Settings opens on General with the machine tabs first, then the project", () => {
  const { show, body } = createSettings();
  show(body);
  const groups = [...body.querySelectorAll(".settings-tab-group")].map(group =>
    [...group.querySelectorAll('[role="tab"]')].map(tab => tab.textContent));
  assert.deepEqual(groups, [
    ["General", "PM", "Tasks", "Environment variables", "Notifications & messages", "Measurement", "Phone & system"],
    ["This project", "Team"],
  ]);
  assert.deepEqual([...body.querySelectorAll(".settings-tab-group[hidden]")].map(group => group.dataset.settingsScope), ["project"]);
  const shown = () => [...body.querySelectorAll('[role="tabpanel"]')]
    .filter(section => !section.classList.contains("hidden")).map(section => section.dataset.settingsPanel);
  const selected = () => [...body.querySelectorAll('[role="tab"][aria-selected="true"]')].map(tab => tab.dataset.settingsTab);
  assert.deepEqual([shown(), selected()], [["general"], ["general"]]);
  openTab(body, "metrics");
  assert.deepEqual([shown(), selected()], [["metrics"], ["metrics"]]);
  for (const tab of body.querySelectorAll('[role="tab"]')) {
    assert.ok(body.querySelector(`[id="${tab.getAttribute("aria-controls")}"][role="tabpanel"]`), tab.textContent);
  }
});

test("every machine setting has one place", () => {
  const { surface, show, body } = createSettings();
  surface.applySystemSettingsEvent({ kind: "system_settings", agent_resource: { preset: "custom" } });
  show(body);
  const titles = id => rowTitles(panel(body, id));
  assert.deepEqual(titles("general"), ["Theme", "Language", "When gwt opens", "Terminal shell", "Settings folder",
    "Update automatically", "Keyboard shortcuts", "How to use gwt", "Report a gwt bug", "Review first-run setup", "GitHub", "Git", "Agent tools", "Node.js", "Docker"]);
  assert.deepEqual(titles("pm"), []);
  assert.deepEqual(titles("work"), ["Tasks at once", "Do less while this computer is busy", "Speed", "Use speeds that cost extra", "Folders of finished tasks", "Let tasks give way to your own work", "How tasks share this computer", "Priority of a task",
    "CPU limit of a task (%, Windows)", "Build steps of a task at once", "Let Codex run gwt's checks"]);
  assert.deepEqual(titles("board"), ["Stored in"]);
  assert.deepEqual(titles("metrics"), ["Always-on measurement", "Keep measurements for", "Tell me when a day's tokens pass"]);
  assert.deepEqual(titles("system"), ["Menu bar icon", "Launch gwt at login", "Logs"]);
  // The number of Monitor output lines is not a setting (FR-031).
  assert.doesNotMatch(body.textContent, /output lines|Cargo build jobs/i);
});

test("two windows keep labels associated with the controls in their own window", () => {
  const { show, another, body } = createSettings();
  show(body);
  const bodies = [body, another("second")], ids = bodies.map(host => system(host, "language").id);
  assert.notEqual(ids[0], ids[1]);
  for (const host of bodies) for (const label of host.querySelectorAll("label.settings-row-title")) {
    assert.ok(host.querySelector(`[id="${label.getAttribute("for")}"]`), `${label.textContent} names its control`);
  }
});

test("the output language is one of three, and saves on its own", () => {
  const { surface, show, body, sent } = createSettings();
  show(body);
  assert.deepEqual([...system(body, "language").querySelectorAll("option")].map(option => [option.getAttribute("value"), option.textContent]),
    // SPEC-1933 NFR-005: the one approved exception to the English-only UI rule.
    [["auto", "Auto"], ["en", "English"], ["ja", "日本語"], ["zh", "简体中文"]]);
  choose(system(body, "language"), "ja");
  assert.deepEqual(sent.at(-1), { kind: "update_system_settings", language: "ja" });
  assert.equal(saveStatus(body), "Saving…");
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", language: "ja" });
  assert.equal(saveStatus(body), "Saved system settings.");
});

test("a reply shows in every window and leaves an open list and its neighbours in place", () => {
  const { surface, show, another, body } = createSettings();
  show(body);
  const second = another("second");
  const select = system(body, "language"), trust = system(body, "codex-hooks");
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "en", agent_resource: RESOURCE });
  for (const host of [body, second]) {
    assert.equal(system(host, "codex-hooks").checked, true);
    assert.equal(system(host, "agent-build-jobs").value, "2");
  }
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", language: "ja", codex_trust_managed_hooks: false, agent_resource: RESOURCE });
  for (const host of [body, second]) {
    assert.deepEqual([chosen(system(host, "language")), system(host, "codex-hooks").checked, saveStatus(host)], ["ja", false, "Saved system settings."]);
  }
  assert.ok(system(body, "language") === select && system(body, "codex-hooks") === trust, "nothing is replaced under a press");
  second.remove();
  surface.resyncSettings();
  const left = second.innerHTML;
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Denied" });
  assert.equal(saveStatus(body), "Denied");
  assert.equal(second.innerHTML, left, "a window that is gone is not drawn");
});

test("a refused save goes back to the saved values and says why", () => {
  const { surface, show, body } = createSettings();
  show(body);
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "en", agent_resource: RESOURCE });
  choose(system(body, "language"), "ja");
  assert.equal(chosen(system(body, "language")), "ja");
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Disk full" });
  assert.deepEqual([chosen(system(body, "language")), system(body, "agent-build-jobs").value, saveStatus(body)], ["en", "2", "Disk full"]);
});

test("a new language reads the page anew once it is saved, and only the page that asked", () => {
  let read = 0;
  const { surface, show, body, sent } = createSettings({ reload: () => { read += 1; } });
  show(body);
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "auto" });
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", language: "ja" });
  assert.equal(read, 0, "another page chose it");
  choose(system(body, "language"), "en");
  assert.deepEqual(sent.at(-1), { kind: "update_system_settings", language: "en" });
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Disk full" });
  assert.equal(read, 0);
  choose(system(body, "language"), "en");
  assert.equal(read, 0, "it is not saved yet");
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", language: "en" });
  surface.applySystemSettingsEvent({ kind: "system_settings_updated", language: "en" });
  assert.equal(read, 1);
});

test("a saved message leaves with the tab it belongs to and an error stays", () => {
  const { surface, show, body } = createSettings();
  show(body);
  surface.applySystemSettingsEvent({ kind: "system_settings_updated" });
  assert.equal(saveStatus(body), "Saved system settings.");
  openTab(body, "work");
  assert.equal(saveStatus(body), "");
  surface.applySystemSettingsEvent({ kind: "system_settings_error", message: "Disk full" });
  openTab(body, "general");
  assert.equal(saveStatus(body), "Disk full");
});

// SPEC #1921 Phase 86 (#3813).
test("an agent's share of the computer is a preset, with numbers only under Custom", () => {
  const { surface, show, body, sent } = createSettings();
  show(body);
  assert.deepEqual([system(body, "agent-resource-enabled").checked, chosen(system(body, "agent-preset"))], [true, "automatic"]);
  assert.deepEqual([...system(body, "agent-preset").querySelectorAll("option")].map(option => option.textContent),
    ["Automatic (recommended)", "Keep this computer quick", "Finish builds sooner", "Custom"]);
  const custom = body.querySelector('[data-role="agent-resource-custom"]');
  assert.equal(custom.hidden, true);
  surface.applySystemSettingsEvent({ kind: "system_settings", language: "ja", agent_resource: RESOURCE });
  assert.equal(custom.hidden, false);
  const resource = more => ({ kind: "update_system_settings", agent_resource: { ...RESOURCE, ...more } });
  enterNumber(system(body, "agent-build-jobs"), "4");
  assert.deepEqual(sent.at(-1), resource({ build_jobs: 4 }));
  enterNumber(system(body, "agent-cpu-limit"), "");
  assert.deepEqual(sent.at(-1), resource({ build_jobs: 4, cpu_limit_percent: null }), "empty is automatic");
  const asked = sent.length;
  for (const [name, value, problem] of [["agent-cpu-limit", "101", /between 1 and 100/], ["agent-cpu-limit", "0", /between 1 and 100/], ["agent-build-jobs", "1.5", /at least 1/]]) {
    enterNumber(system(body, name), value);
    assert.match(saveStatus(body), problem);
  }
  assert.deepEqual([sent.length, system(body, "agent-cpu-limit").value, system(body, "agent-build-jobs").value], [asked, "", "4"]);
  flip(system(body, "agent-resource-enabled"));
  assert.deepEqual(sent.at(-1), resource({ build_jobs: 4, cpu_limit_percent: null, enabled: false }));
  for (const name of ["agent-preset", "agent-priority", "agent-cpu-limit", "agent-build-jobs"]) assert.equal(system(body, name).disabled, true, name);
  flip(system(body, "codex-hooks"));
  assert.deepEqual(sent.at(-1), { kind: "update_system_settings", codex_trust_managed_hooks: false });
});

test("Slack and Teams are not offered; messages still kept there name it and can come back", () => {
  const { surface, show, body, sent } = createSettings();
  surface.applySystemSettingsEvent({ kind: "system_settings", board_provider: "local" });
  show(body);
  const board = () => panel(body, "board").querySelector(".settings-card");
  assert.match(board().textContent, /messages are kept on this computer/);
  assert.equal(board().querySelector("button, select, input"), null);
  assert.ok(!sent.some(message => message.kind === "get_board_auth_status"));
  surface.applySystemSettingsEvent({ kind: "system_settings", board_provider: "teams", language: "ja" });
  assert.match(board().textContent, /still kept in Teams, which gwt no longer offers/);
  assert.equal(board().querySelector("select, input"), null);
  sent.length = 0;
  board().querySelector('[data-action="board-keep-here"]').click();
  assert.deepEqual(sent, [{ kind: "update_system_settings", board_provider: "local" }]);
});

const autostart = body => ({ toggle: system(body, "autostart"), status: body.querySelector('[data-role="autostart-settings-status"]') });

test("launch at login keeps what is known through checks, saves and refusals", () => {
  const { surface, show, another, body, sent } = createSettings({ onSend(message) {
    if (message.kind === "update_autostart") for (const host of [body, second]) assert.equal(autostart(host).toggle.disabled, true, "nothing can be pressed twice");
  } });
  show(body);
  const second = another("second"), windows = [body, second].map(autostart);
  const each = check => { for (const view of windows) check(view); };
  assert.equal(sent.filter(message => message.kind === "get_autostart_status").length, 1, "another window does not ask again");
  each(({ toggle, status }) => assert.deepEqual([toggle.disabled, status.textContent], [true, "Checking login launch status…"]));
  surface.applyAutostartError({ message: "Status query timed out." });
  each(({ toggle, status }) => assert.deepEqual([toggle.disabled, status.textContent], [true, "Login launch status unavailable. Status query timed out."]));
  const retry = () => body.querySelector('[data-action="retry-autostart"]');
  retry().click();
  assert.deepEqual([sent.at(-1).kind, retry()], ["get_autostart_status", null], "one press asks once");
  surface.applyAutostartStatus({ enabled: true, mechanism: "fixture", install_path: "/fixture/gwt" });
  each(({ toggle }) => assert.deepEqual([toggle.disabled, toggle.checked], [false, true]));
  assert.doesNotMatch(panel(body, "system").textContent, /fixture/, "how gwt is started is its own matter");
  surface.applySystemSettingsEvent({ kind: "system_settings_updated" });
  flip(windows[0].toggle);
  assert.deepEqual(sent.at(-1), { kind: "update_autostart", enabled: false });
  each(({ toggle, status }) => assert.deepEqual([toggle.disabled, toggle.checked, status.textContent], [true, false, "Saving…"]));
  surface.applyAutostartError({ message: "Update denied." });
  each(({ toggle, status }) => assert.deepEqual([toggle.disabled, toggle.checked, status.textContent, status.dataset.kind], [false, true, "Update denied.", "error"]));
  assert.equal(saveStatus(body), "Saved system settings.", "the other settings keep their own message");
  surface.applyAutostartStatus({ enabled: false }, "Saved login launch setting.");
  each(({ toggle, status }) => assert.deepEqual([toggle.checked, status.textContent], [false, "Saved login launch setting."]));
});

test("Issue #5531: an open window recovers every lost read, repeats no write and keeps what is typed", () => {
  const { surface, show, body, sent } = createSettings();
  show(body);
  surface.applyAutostartStatus({ enabled: false });
  surface.applyMachineSettings({ ...MACHINE, worker_count: 3 });
  flip(autostart(body).toggle);
  const draft = machine(body, "workers");
  typeInto(draft, "7");
  sent.length = 0;
  surface.resyncSettings();
  assert.deepEqual(sent, [
    { kind: "get_project_environment_set" },
    { kind: "list_issue_monitor" }, { kind: "get_execution_environments" },
    { kind: "list_supported_agents" }, { kind: "get_system_settings" }, { kind: "get_machine_settings" },
    { kind: "get_update_settings" },
    { kind: "get_autostart_status" }, { kind: "get_setup_checks" },
  ]);
  assert.ok(machine(body, "workers") === draft);
  assert.equal(draft.value, "7");
  surface.applyAutostartError({ message: "Login launch could not be saved." });
  assert.deepEqual([autostart(body).toggle.checked, autostart(body).toggle.disabled], [false, false]);
  surface.resyncSettings();
  assert.deepEqual([autostart(body).toggle.disabled, autostart(body).status.textContent], [true, "Checking login launch status…"]);
  surface.applyAutostartStatus({ enabled: true });
  assert.deepEqual([autostart(body).toggle.checked, autostart(body).toggle.disabled, autostart(body).status.textContent], [true, false, ""]);
  sent.length = 0;
  body.remove();
  surface.resyncSettings();
  assert.deepEqual(sent, [], "nothing is read without a Settings screen");
});

test("the terminal shell and measurement settings save one field and follow the answer", () => {
  const { surface, show, body, sent } = createSettings();
  show(body);
  const setting = name => machine(body, name);
  assert.ok(setting("shell").disabled && setting("measurement").disabled && setting("retention").disabled, "unknown settings cannot be changed");
  surface.applyMachineSettings(MACHINE);
  assert.equal(setting("directory").textContent, "~/.gwt");
  assert.deepEqual([...setting("shell").querySelectorAll("option")].map(option => option.textContent),
    ["Automatic (login shell)", "zsh", "fish"]);
  assert.equal(saveStatus(body), "", "a read claims no save");

  choose(setting("shell"), "/opt/homebrew/bin/fish");
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", terminal_shell: "/opt/homebrew/bin/fish" });
  assert.equal(chosen(setting("shell")), "/opt/homebrew/bin/fish");
  surface.applyMachineSettings({ ...MACHINE, terminal_shell: "/opt/homebrew/bin/fish" });
  assert.equal(saveStatus(body), "Saved.");

  flip(setting("measurement"));
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", measurement_enabled: false });
  assert.equal(setting("retention-note").hidden, true);
  surface.applyMachineSettings({ ...MACHINE, measurement_enabled: false });
  assert.equal(setting("retention").disabled, true);
  assert.equal(setting("retention-note").hidden, false, "the row says why it cannot be used");

  surface.applyMachineSettings({ ...MACHINE, error: "this shell is not available on this computer" });
  assert.match(saveStatus(body), /not saved: this shell is not available/);
  assert.equal(setting("measurement").checked, true, "a refused change shows the saved state");
  choose(setting("retention"), "90");
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", measurement_retention_days: 90 });
});

test("a saved shell that is gone and a retention set in the config file stay visible", () => {
  const { surface, show, body } = createSettings();
  show(body);
  surface.applyMachineSettings({ ...MACHINE, terminal_shell: "/opt/old/fish", measurement_retention_days: 0 });
  const last = name => [...machine(body, name).querySelectorAll("option")].at(-1).textContent;
  assert.equal(last("shell"), "fish (not found)");
  assert.match(machine(body, "shell-note").textContent, /new terminals use Automatic/);
  assert.equal(last("retention"), "Keep everything");
});

test("what other surfaces put into a section comes with it and leaves with the window", () => {
  const mounted = [];
  const mount = name => (host, second) => {
    const place = (second || host).closest("[data-settings-panel]").dataset.settingsPanel;
    mounted.push(`${name}:${place}`);
    return { unmount: () => mounted.splice(mounted.indexOf(`${name}:${place}`), 1) };
  };
  const { surface, show, body } = createSettings({ mountProjectsFolder: mount("folder"), mountGithubApps: mount("apps"),
    mountEnvironmentSets: mount("sets"), mountNotificationSettings: mount("notices"), mountGithubIdentity: mount("identity"),
    phoneConnection: { mount: host => mount("phone")(host).unmount } });
  show(body);
  assert.deepEqual(mounted.sort(), ["apps:general", "folder:general"], "no environment value is read before its section opens");
  for (const id of ["environment", "general", "environment", "board", "system"]) openTab(body, id);
  assert.deepEqual(mounted.sort(), ["apps:general", "folder:general", "notices:board", "phone:system", "sets:environment"]);
  openTab(body, "issues");
  assert.ok(!mounted.includes("phone:system"), "a pairing ends when its section is left");
  surface.disposeSettingsBody(body);
  assert.deepEqual(mounted, ["sets:environment"], "the environment sets end with their own window");
  assert.equal(body.childNodes.length, 0);
});

// core/work-slots FR-016 and FR-018.
test("one speed for this computer, and paying for one is asked apart", () => {
  const { surface, show, body, sent } = createSettings();
  show(body);
  const speed = machine(body, "speed"), paid = machine(body, "paid-speed");
  assert.ok([...speed.querySelectorAll("button"), paid].every(control => control.disabled), "nothing to choose before the answer");
  surface.applyMachineSettings({ ...MACHINE, speed: "fast" });
  const pressed = () => [...speed.querySelectorAll('[aria-pressed="true"]')].map(button => button.textContent);
  assert.deepEqual(pressed(), ["Fast"]);
  assert.equal(paid.checked, false);
  assert.match(machine(body, "speed-help").textContent, /uses your plan up faster/);
  [...speed.querySelectorAll("button")].at(-1).click();
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", speed: "fastest" });
  assert.deepEqual(pressed(), ["Fast"], "the saved speed stays until the answer");
  const earlier = machine(body, "earlier-personalities");
  assert.equal(earlier.hidden, true);
  surface.applyMachineSettings({ ...MACHINE, earlier_personalities: [{ name: "Cedar", text: "Measure first." }] });
  assert.equal(earlier.hidden, false);
  assert.match(earlier.textContent, /no longer registers agents.*CedarMeasure first\.Copy/s);
});

// core/work-slots FR-004 and FR-005: one number and one switch for this computer.
// worktree-cleanup FR-022.
test("cleaning up by itself is asked first, and the other choices are saved at once", async () => {
  const { surface, body, show, sent } = createSettings();
  show(body);
  const select = machine(body, "cleanup"), ask = () => machine(body, "cleanup-ask");
  const button = name => [...ask().querySelectorAll("button")].find(item => item.textContent === name);
  assert.equal(select.disabled, true);
  surface.applyMachineSettings(MACHINE);
  assert.deepEqual([select.disabled, chosen(select), ask()], [false, "off", null]);
  const saved = () => sent.filter(message => message.kind === "update_machine_settings");
  choose(select, "auto");
  await settle();
  assert.match(ask().textContent, /already finished are left alone/);
  button("Cancel").click();
  await settle();
  assert.deepEqual([saved(), chosen(select), ask()], [[], "off", null]);
  choose(select, "auto");
  await settle();
  button("Turn on").click();
  await settle();
  assert.deepEqual([saved(), chosen(select), ask()], [[{ kind: "update_machine_settings", worktree_cleanup: "auto" }], "auto", null]);
  surface.applyMachineSettings({ ...MACHINE, worktree_cleanup: "auto" });
  choose(select, "propose");
  assert.deepEqual(saved().at(-1), { kind: "update_machine_settings", worktree_cleanup: "propose" });
});

test("the tokens a day to be told about are one number, and empty is off", () => {
  const { surface, show, body, sent } = createSettings();
  show(body);
  const amount = machine(panel(body, "metrics"), "daily-tokens");
  assert.ok(amount.disabled);
  surface.applyMachineSettings(MACHINE);
  assert.deepEqual([amount.disabled, amount.value, amount.getAttribute("placeholder")], [false, "", "Off"]);
  enterNumber(amount, "500");
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", daily_tokens_millions: 500 });
  surface.applyMachineSettings({ ...MACHINE, daily_tokens_millions: 500 });
  assert.equal(amount.value, "500");
  enterNumber(amount, "");
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", daily_tokens_millions: 0 });
  const asked = sent.length;
  enterNumber(amount, "-3");
  assert.equal(sent.length, asked, "a number that is none is not sent");
});

test("how many tasks run at once is one number and one switch", async () => {
  const { surface, show, body, window, sent } = createSettings();
  show(body);
  const [count, lower, note] = ["workers", "lower-when-busy", "workers-note"].map(name => machine(panel(body, "work"), name));
  const answer = more => surface.applyMachineSettings({ ...MACHINE, worker_count: 3, lower_when_busy: true, ...more });
  assert.ok(count.disabled && lower.disabled);
  surface.applyMachineSettings(MACHINE);
  assert.ok(count.disabled && lower.disabled, "gwt has not decided the first number yet");
  assert.match(note.textContent, /once it has read every project/);
  answer();
  assert.deepEqual([count.value, lower.checked, note.hidden], ["3", true, true]);

  typeInto(count, "5");
  answer();
  assert.equal(count.value, "5", "an answer does not take away what is being typed");
  enterNumber(count, "5");
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", worker_count: 5 });
  answer({ error: "choose a number from 1 to 32" });
  assert.equal(count.value, "3");
  flip(lower);
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", lower_when_busy: false });
  const asked = sent.length;
  typeInto(count, "");
  await settle();
  count.dispatchEvent(new window.Event("change", { bubbles: true }));
  await settle();
  assert.deepEqual([sent.length, count.value], [asked, "3"]);
  answer();

  const busy = capacity => {
    surface.applyIssueSettingsStatus({ agent_capacity: { measurement_complete: true, limiting_constraint: "ram", ...capacity } }, "/projects/A");
    return note.textContent;
  };
  assert.equal(busy({ recommended_worker_limit: 1 }), "Up to 1 for now, because this computer is short of memory.");
  assert.equal(busy({ recommended_worker_limit: 0, other_live_agents: 3, other_pm_agents: 1 }),
    "Up to 2 for now, because this computer is short of memory.", "what other projects do counts too");
  assert.equal(busy({ recommended_worker_limit: 3 }), "");
  busy({ recommended_worker_limit: 1 });
  answer({ lower_when_busy: false });
  assert.equal(note.textContent, "", "the number holds, busy or not");
});

// github-api-budget FR-007.
test("General says what this computer asked GitHub, once a project told", () => {
  const { surface, show, body, flush } = createSettings();
  show(body);
  const row = () => body.querySelector("[data-github-use]");
  assert.equal(row(), null);
  const api = (points, sources, extra) => ({ points_last_hour: points, cost_last_hour_by_source: sources, ...extra });
  const tell = github_budget => { surface.applyIssueSettingsStatus({ github_budget }, "/projects/A"); flush?.(); };
  tell({ core: api(3, { "gwt gh pr view": 2, "gwtd http pr view [queue]": 1 }), graphql: api(1200, { "agent gh issue list": 1200 }) });
  assert.equal(row().querySelector('[data-setup-part="github-use"]').textContent, "REST: 3 points · GraphQL: 1,200 points");
  assert.deepEqual([...row().querySelectorAll("li")].map(item => [...item.children].map(part => part.textContent)),
    [["Agents: issue list", "1,200 points"], ["gwt: pr view", "3 points"]]);
  assert.equal(row().querySelector(".settings-row-attention"), null);
  tell({ core: api(0, {}, { throttled: true }) });
  assert.match(row().textContent, /REST: 0 points.*gwt waits before it asks for more\./);
  assert.equal(row().querySelector("details"), null);
});

test("General says what gwt lacks and how to fix it, and checks only when shown or asked", async () => {
  const signIns = [];
  const { surface, show, body, window, sent } = createSettings({ signInToGithub: permission => signIns.push(permission) });
  const checks = () => sent.filter(message => message.kind === "get_setup_checks").length;
  const part = name => body.querySelector(`[data-setup-part="${name}"]`);
  const ready = { id: "git", state: "ready", account: "Aoi", email: "aoi@example.test" };
  const answer = (github, git = ready) => {
    part("check").click();
    surface.applySetupChecks({ kind: "setup_checks", checks: [{ id: "claude", state: "ready" },
      { id: "codex", state: "missing", reason: "not_installed" }, { id: "github", ...github }, git] });
  };
  show(body);
  assert.equal(checks(), 1);
  assert.equal(part("github").textContent, "Checking…");
  surface.applySetupChecks({ kind: "setup_checks", checks: [] });

  answer({ state: "ready", account: "octo" });
  assert.equal(part("github").textContent, "Signed in as octo.");
  assert.equal(part("github-sign-in").hidden, true);
  assert.equal(part("git").textContent, "Changes are recorded as Aoi <aoi@example.test>.");
  assert.equal(part("tools").textContent, "Claude Code: signed in · Codex: not installed");
  assert.equal(part("node").textContent, "Not checked yet.");
  part("check").click();
  surface.applySetupChecks({ kind: "setup_checks", checks: [ready, { id: "claude", state: "ready" }, { id: "codex", state: "missing", reason: "not_installed" },
    { id: "node", state: "ready" }, { id: "docker", state: "missing", reason: "not_installed" }] });
  assert.equal(part("tools").textContent, "Claude Code: signed in · Codex: not installed");
  assert.equal(part("node").textContent, "Installed.");
  assert.match(part("docker").textContent, /^Not installed\. Only projects whose tasks run in Docker/);
  assert.equal(part("python"), null, "nothing is said while the search has its Python");
  part("check").click();
  surface.applySetupChecks({ kind: "setup_checks", checks: [ready, { id: "python", state: "missing", reason: "not_installed",
    versions: "Python 3.10 to 3.14", install_command: "brew install python@3.13" }] });
  assert.match(part("python").textContent, /^Only searching needs it\. Needs Python 3\.10 to 3\.14\. To install it, run this/);
  assert.equal(part("python-command").textContent, "brew install python@3.13");
  assert.equal(part("python-terminal").hidden, false);
  assert.doesNotMatch(part("tools").textContent, /python/i);

  answer({ state: "missing", reason: "not_signed_in" });
  assert.match(part("github").textContent, /Not signed in/);
  assert.equal(part("github-sign-in").textContent, "Sign in to GitHub");
  part("github-sign-in").click();
  assert.deepEqual(signIns, [false]);
  answer({ state: "missing", reason: "permission_needed", account: "octo", missing: ["workflow"] });
  assert.match(part("github").textContent, /as octo without a permission gwt needs: workflow/);
  assert.equal(part("github-sign-in").textContent, "Add permission");
  part("github-sign-in").click();
  assert.deepEqual(signIns, [false, true]);
  // The sign-in checks again by itself; Settings shows what it found.
  surface.applySetupChecks({ kind: "setup_checks", checks: [{ id: "github", state: "ready", account: "octo" }, ready] });
  assert.equal(part("github").textContent, "Signed in as octo.");
  answer({ state: "unknown", reason: "offline" }, { id: "git", state: "missing", reason: "identity_needed" });
  assert.equal(part("github").textContent, "Could not check: this computer is offline.");
  assert.equal(part("github").classList.contains("settings-row-attention"), false, "unknown is not missing");
  assert.match(part("git").textContent, /no name or email/);

  const submit = () => part("git-form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  part("git-change").click();
  await settle();
  typeInto(part("git-name"), " Aoi ");
  typeInto(part("git-email"), "aoi@example.test");
  await settle();
  submit();
  assert.deepEqual(sent.at(-1), { kind: "save_git_identity", name: "Aoi", email: "aoi@example.test" });
  surface.applySetupChecks({ kind: "first_run_setup_error", message: "Enter an email address." });
  assert.equal(part("error").textContent, "Enter an email address.");
  assert.equal(part("git-form").hidden, false, "a refused save keeps the form");
  submit();
  surface.applySetupChecks({ kind: "setup_checks", checks: [ready] });
  assert.equal(part("git-form").hidden, true);
  part("git-change").click();
  await settle();
  assert.deepEqual([part("git-form").hidden, part("git-name").value], [false, "Aoi"], "the form opens on the saved identity and stays");

  const before = checks();
  for (const id of ["work", "general", "system"]) openTab(body, id);
  assert.equal(checks(), before, "moving between tabs checks nothing again");
});

test("opening Settings on another section checks nothing", () => {
  const { show, body, open, sent } = createSettings();
  open({ section: "issues" });
  show(body);
  assert.equal(sent.filter(message => message.kind === "get_setup_checks").length, 0);
});

test("Developer Mode stands under Measurement and is read only while that tab is shown", () => {
  const asked = [];
  const developerMode = createDeveloperMode({ replies: createUiStateStore(null), send: message => { asked.push(message.action); return "sent"; } });
  const { show, body } = createSettings({ developerMode });
  show(body);
  assert.deepEqual(asked, []);
  openTab(body, "metrics");
  assert.deepEqual(asked, ["status"]);
  const metrics = panel(body, "metrics");
  assert.deepEqual(rowTitles(metrics).slice(3), ["Developer Mode", "Record for a while", "Record the next start"]);
  assert.match(metrics.textContent, /changes only what is recorded, not how gwt works/);
  openTab(body, "general");
  assert.equal(rowTitles(metrics).length, 3);
});

test("a section that waited when the connection went asks again", () => {
  const sent = [], ask = message => { sent.push([message.kind, message.action]); return "sent"; };
  const { surface, show, body } = createSettings({
    developerMode: createDeveloperMode({ replies: createUiStateStore(null), send: ask }),
    teamSettings: createTeamSettings({ replies: createUiStateStore(null), send: ask }),
    ownComputers: createOwnComputers({ replies: createUiStateStore(null), send: ask }),
    standingInstructions: createStandingInstructions({ replies: createUiStateStore(null), send: ask }),
    pmOverview: createPmOverview({ replies: createUiStateStore(null), send: ask, changes: () => () => {}, open: {} }),
    projectContainers: createProjectContainers({ replies: createUiStateStore(null), send: ask }),
  });
  show(body);
  const again = tab => { openTab(body, tab); sent.length = 0; surface.resyncSettings(); return sent.map(entry => entry.join(" ").trim()); };
  assert.deepEqual(again("team"), ["team sharing", "team status"]);
  assert.deepEqual(again("metrics"), ["team sharing", "developer_mode status"]);
  assert.deepEqual(again("system"), ["team sharing", "own_machines status"]);
  assert.deepEqual(again("pm"), ["team sharing", "load_pm_overview", "standing_instructions status"]);
  assert.deepEqual(again("issues"), ["team sharing", "standing_instructions status", "load_containers"]);
  assert.deepEqual(again("general"), ["team sharing"], "nothing is read for a section that is closed");
});

test("components.css declares the settings tab and panel surfaces under :root[data-theme]", () => {
  // Every Settings primitive must live inside the dual-theme scope so it
  // honors Dark Operator / Light Drafting alongside the rest of the shell.
  for (const klass of [
    ".settings-root",
    ".settings-toolbar",
    ".settings-heading",
    ".settings-tabs",
    ".settings-tab",
    ".settings-panel",
    ".settings-section",
    ".settings-select",
    ".settings-checkbox-label",
    ".settings-checkbox",
    ".settings-help",
    ".settings-status",
  ]) {
    const pattern = new RegExp(
      `:root\\[data-theme\\]\\s+${klass.replace(".", "\\.")}\\b`,
    );
    assert.match(
      componentsCss,
      pattern,
      `expected components.css to define ${klass} under :root[data-theme]`,
    );
  }
});

test("settings-tab uses Operator color/space tokens (no hardcoded colors)", () => {
  // Pull the .settings-tab declaration block and verify it threads design
  // tokens, not raw color literals — this is the contract that prevents
  // patchwork-style additions from drifting away from the design system.
  const block = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-tab\s*\{([\s\S]*?)\}/,
  );
  assert.ok(block, "expected .settings-tab block in components.css");
  const body = block[1];
  assert.match(body, /var\(--color-surface-elevated\)/);
  assert.match(body, /var\(--color-border\)/);
  assert.match(body, /var\(--color-text\)/);
  assert.match(body, /var\(--font-body\)/);
  assert.match(body, /var\(--radius-md\)/);
  // No raw hex / rgb literals snuck in.
  assert.doesNotMatch(body, /#[0-9a-fA-F]{3,8}\b/, "no hex color literals");
  assert.doesNotMatch(body, /\brgb\(/, "no raw rgb() literals");
});

test("Settings keeps grouped navigation beside a flexible content pane", () => {
  const toolbarBlock = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-toolbar\s*\{([\s\S]*?)\}/,
  );
  assert.ok(toolbarBlock, "expected .settings-toolbar block in components.css");
  assert.match(
    toolbarBlock[1],
    /flex-wrap:\s*wrap/,
    "settings toolbar must wrap instead of clipping the tab strip",
  );

  const tabsBlock = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-tabs\s*\{([\s\S]*?)\}/,
  );
  assert.ok(tabsBlock, "expected .settings-tabs block in components.css");
  assert.match(tabsBlock[1], /flex-direction:\s*column/);
  assert.match(tabsBlock[1], /min-width:\s*0/);
  assert.match(tabsBlock[1], /overflow-y:\s*auto/);
  assert.match(componentsCss, /\.settings-layout\s*\{[^}]*grid-template-columns:[^}]*minmax\(0, 1fr\)/);
  assert.match(componentsCss, /\.settings-field\s*\{[^}]*align-items:\s*center/);
  assert.match(componentsCss, /\.settings-body\s*\{[^}]*overflow:\s*auto/);
  assert.match(componentsCss, /@media\s*\(max-width:\s*600px\)[\s\S]*?\.settings-layout\s*\{[^}]*grid-template-columns:\s*minmax\(0, 1fr\)/);
});

test("settings-tab[aria-selected=true] uses the accent tint", () => {
  // The active state must inherit the Operator accent so the tab strip
  // picks up the same accent as Project Bar / Sidebar Layers / etc.
  const block = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-tab\[aria-selected="true"\]\s*\{([\s\S]*?)\}/,
  );
  assert.ok(
    block,
    "expected .settings-tab[aria-selected=true] block in components.css",
  );
  assert.match(block[1], /var\(--color-accent\)/);
});

test("settings-select uses --color-focus-ring on focus-visible", () => {
  // Focus visibility must reuse the same accent as the rest of the app.
  const block = componentsCss.match(
    /:root\[data-theme\]\s+\.settings-select:focus-visible\s*\{([\s\S]*?)\}/,
  );
  assert.ok(block, "expected .settings-select:focus-visible block");
  assert.match(block[1], /var\(--color-focus-ring\)/);
});

test("Frontend dispatches all system_settings and autostart backend events", () => {
  // The dispatch must handle the three reply variants from
  // crates/gwt/src/system_settings.rs: SystemSettings (load),
  // SystemSettingsUpdated (save success), SystemSettingsError (failure).
  for (const kind of [
    /case\s+"system_settings":/,
    /case\s+"system_settings_updated":/,
    /case\s+"system_settings_error":/,
    /case\s+"autostart_status":/,
    /case\s+"autostart_error":/,
  ]) {
    assert.match(
      appSource,
      kind,
      `expected backend event dispatch case: ${kind}`,
    );
  }
});

test("app.js consumes #about hash by opening the About GWT version surface", () => {
  assert.match(
    appSource,
    /window\.addEventListener\(\s*"hashchange",\s*consumeAboutHash/,
    "expected app.js to listen for #about hash changes",
  );
  assert.match(
    appSource,
    /window\.location\.hash\s*===\s*"#about"/,
    "expected app.js to detect #about hash exactly",
  );
  assert.match(
    appSource,
    /releaseNotesWindow\.openAbout\(versionState\.current\s*\|\|\s*null\)/,
    "expected #about to open the About GWT version surface",
  );
});

test("what gwt shows when it opens is Home until the last screen is chosen", () => {
  const { surface, show, body, sent, flush } = createSettings();
  show(body);
  assert.equal(machine(body, "open-screen").disabled, true, "not known yet");
  surface.applyMachineSettings(MACHINE);
  flush();
  assert.equal(chosen(machine(body, "open-screen")), "home");
  choose(machine(body, "open-screen"), "last");
  assert.deepEqual(sent.at(-1), { kind: "update_machine_settings", open_screen: "last" });
  surface.applyMachineSettings({ ...MACHINE, open_screen: "last" });
  flush();
  assert.equal(chosen(machine(body, "open-screen")), "last");
});
