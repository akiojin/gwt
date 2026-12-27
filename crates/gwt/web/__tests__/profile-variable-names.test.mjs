import assert from "node:assert/strict";
import test from "node:test";
import { settle } from "./settings-harness.mjs";
import { parseHTML } from "linkedom";
import { loadProfileWindowSurface, typeInto as type } from "./profile-window-fixture.mjs";

const { createProfileWindowSurface } = await loadProfileWindowSurface();

async function mountProfile(t, envVars, disabledEnv = [], osEnv = [], deps = {}) {
  const { document, window } = parseHTML(
    '<html><body><div class="pane"><div class="window-body"></div></div></body></html>',
  );
  const previous = { document: globalThis.document, window: globalThis.window };
  Object.assign(globalThis, { document, window });
  const pane = document.querySelector(".pane");
  const sends = [];
  const surface = createProfileWindowSurface({
    send: (event) => sends.push(event),
    focusWindowLocally() {},
    sendWindowFocus() {}, ...deps,
  });
  t.after(() => {
    surface.disposeProfileWindow("profile");
    Object.assign(globalThis, previous);
  });
  surface.mountProfileWindow({ id: "profile" }, pane.firstChild);
  surface.applyProfileReceiveEvent({
    kind: "profile_snapshot",
    id: "profile",
    snapshot: {
      active_profile: "review",
      selected_profile: "review",
      os_env: osEnv,
      profiles: [{ name: "review", description: "", env_vars: envVars, disabled_env: disabledEnv }],
    },
  });
  const keyInput = (key) =>
    pane.querySelector(`[data-env-key="${key}"] input[aria-label^="Environment variable key"]`);
  const saved = () => {
    surface.flushProfileSave("profile");
    const { env_vars, disabled_env } = sends.at(-1);
    return { env_vars, disabled_env };
  };
  return { pane, keyInput, saved, sends, surface };
}

const API = { key: "API", value: "first" };
const OLD = { key: "OLD", value: "second" };

test("renaming a variable through another one's name leaves the other alone", async (t) => {
  const { pane, keyInput, saved, sends } = await mountProfile(t, [API, OLD]);
  const input = keyInput("OLD");
  const before = sends.length;

  type(input, "API");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.match(pane.querySelector(".profile-status").textContent, /already has this name/);
  assert.equal(input.value, "API", "the typed text stays");

  type(input, "API_KEY");
  assert.equal(input.getAttribute("aria-invalid"), "false");
  assert.doesNotMatch(pane.querySelector(".profile-status").textContent, /already has this name/);
  assert.deepEqual(saved(), {
    env_vars: [API, { key: "API_KEY", value: "second" }],
    disabled_env: [],
  });
  assert.equal(sends.length, before + 1);
});

test("a variable not to pass is added by name and a name in use is refused", async (t) => {
  const { pane, saved } = await mountProfile(t, [API], ["OLD"]);
  const field = () => pane.querySelector(".profile-not-passed-name");
  const add = () => field().closest("form").querySelector("button");
  const submit = () => field().closest("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  assert.equal(add().disabled, true);
  for (const taken of ["API", "OLD"]) {
    type(field(), taken);
    assert.equal(field().getAttribute("aria-invalid"), "true");
    assert.match(pane.querySelector(".profile-status").textContent, /already has this name/);
    submit();
  }
  type(field(), " PROXY ");
  assert.equal(add().disabled, false);
  submit();
  assert.equal(field().value, "");
  assert.deepEqual(saved(), { env_vars: [API], disabled_env: ["OLD", "PROXY"] });
});

test("a new variable cannot replace the value of an existing one", async (t) => {
  const { pane, saved } = await mountProfile(t, [API, OLD]);
  pane.querySelector(".profile-env-add-row").click();
  const row = pane.querySelector('[data-env-kind="pending"]');
  const [key, value] = row.querySelectorAll("input");
  for (const typed of ["A", "AP", "API"]) type(key, typed);
  type(value, "replacement");
  type(pane.querySelector(".profile-textarea"), "changed");
  assert.deepEqual(saved(), { env_vars: [API, OLD], disabled_env: [] });

  type(key, "API_NEW");
  assert.deepEqual(saved().env_vars, [API, { key: "API_NEW", value: "replacement" }, OLD]);
});

const COMPUTER = [{ key: "EDITOR", value: "computer-editor" }, { key: "PATH", value: "computer-path" }];
const open = (pane) => {
  const group = pane.querySelector(".profile-computer");
  group.open = true;
  group.dispatchEvent(new window.Event("toggle"));
};
const button = (row, label) => [...row.querySelectorAll("button")].find((node) => node.textContent === label);

test("no value is readable until its own row is shown", async (t) => {
  const { pane } = await mountProfile(t, [API], [], COMPUTER);
  const row = (key) => pane.querySelector(`[data-env-key="${key}"]`);
  assert.equal(row("API").querySelector('[aria-label="Set value for API"]').getAttribute("type"), "password");
  assert.doesNotMatch(pane.innerHTML, /computer-/, "the computer's values are not in the closed page");
  open(pane);
  assert.match(pane.querySelector(".profile-computer summary").textContent, /2 variables/);
  assert.doesNotMatch(pane.innerHTML, /computer-/, "an open list still hides them");
  button(row("PATH"), "Show").click();
  assert.match(row("PATH").textContent, /computer-path/);
  assert.doesNotMatch(row("EDITOR").textContent, /computer-editor/);
  button(row("PATH"), "Hide").click();
  assert.doesNotMatch(pane.innerHTML, /computer-/);
  for (const node of pane.querySelectorAll("[title], [aria-label]")) {
    assert.doesNotMatch(`${node.getAttribute("title")} ${node.getAttribute("aria-label")}`, /first|computer-/);
  }
});

test("setting a value of this computer saves nothing until it is typed", async (t) => {
  const { pane, saved, sends, surface } = await mountProfile(t, [API], [], COMPUTER);
  open(pane);
  const before = sends.length;
  button(pane.querySelector('[data-env-key="PATH"]'), "Set a value").click();
  surface.flushProfileSave("profile");
  assert.equal(sends.length, before, "an untouched row replaces nothing");
  const input = pane.querySelector('[aria-label="Set value for PATH"]');
  type(input, "/custom");
  type(input, "");
  assert.deepEqual(saved().env_vars, [API, { key: "PATH", value: "" }], "a cleared value is saved as empty");
  button(pane.querySelector('[data-env-key="PATH"]'), "Reset").click();
  assert.deepEqual(saved().env_vars, [API]);
});

test("a variable of this computer is found by a part of its name", async (t) => {
  const computer = Array.from({ length: 12 }, (_, index) => ({ key: `NAME_${index}`, value: "v" }));
  const { pane } = await mountProfile(t, [API], [], [...computer, { key: "HTTPS_PROXY", value: "p" }]);
  open(pane);
  const names = () => [...pane.querySelectorAll(".profile-computer [data-env-key]")].map(row => row.dataset.envKey);
  assert.equal(names().length, 13);
  const search = pane.querySelector(".profile-computer-search");
  type(search, "proxy");
  await settle();
  assert.deepEqual(names(), ["HTTPS_PROXY"]);
  type(search, "nothing like it");
  await settle();
  assert.match(pane.querySelector(".profile-computer").textContent, /No variable of this computer has that in its name\./);
});

test("a variable of this computer moves between passed and not passed", async (t) => {
  const { pane, saved } = await mountProfile(t, [], [], COMPUTER);
  open(pane);
  button(pane.querySelector('[data-env-key="EDITOR"]'), "Don't pass").click();
  assert.deepEqual(saved().disabled_env, ["EDITOR"]);
  assert.ok(pane.querySelector('[data-env-key="EDITOR"]').classList.contains("is-disabled"));
  button(pane.querySelector('[data-env-key="EDITOR"]'), "Pass again").click();
  assert.deepEqual(saved().disabled_env, []);
});

test("a name on its way to its final text keeps its row and its field", async (t) => {
  const { pane, keyInput, saved, sends, surface } = await mountProfile(t, [API, OLD], [], COMPUTER);
  const input = keyInput("API");
  // On the way the name matches a variable of this computer and sorts last.
  for (const typed of ["PATH", "PATH_2"]) {
    type(input, typed);
    surface.flushProfileSave("profile");
    assert.equal(pane.querySelector("[data-env-kind] input"), input, "the field stays where it is");
  }
  assert.deepEqual(saved().env_vars.map(({ key }) => key), ["OLD", "PATH_2"]);
  assert.equal(sends.at(-1).kind, "save_profile");
});

test("a shown value is hidden again when the page is opened again", async (t) => {
  const { pane, surface } = await mountProfile(t, [API]);
  const value = () => pane.querySelector('[aria-label="Set value for API"]');
  button(pane, "Show").click();
  assert.equal(value().getAttribute("type"), "text");
  surface.mountProfileWindow({ id: "profile" }, pane.firstChild);
  assert.equal(value().getAttribute("type"), "password");
  assert.equal(pane.querySelectorAll(".profile-root").length, 1);
});

test("a save leaves the set buttons usable, and another request does not", async (t) => {
  const { pane, surface } = await mountProfile(t, [API]);
  surface.applyProfileReceiveEvent({ kind: "profile_snapshot", id: "profile", snapshot: {
    active_profile: "review", selected_profile: "review", os_env: [],
    profiles: [{ name: "review", is_active: true, env_vars: [API], disabled_env: [] }, { name: "other", env_vars: [], disabled_env: [] }],
  } });
  const activate = () => pane.querySelector('[data-action="activate-profile"]').disabled;
  type(pane.querySelector(".profile-textarea"), "changed");
  surface.flushProfileSave("profile");
  assert.match(pane.querySelector(".profile-status").textContent, /^Saving/);
  assert.equal(activate(), false, "the click that left the field must arrive");
  surface.applyProfileReceiveEvent({ kind: "profile_error", id: "profile", message: "refused" });
  assert.equal(pane.querySelector(".profile-textarea").value, "changed");
  assert.equal(pane.querySelector(".profile-status").textContent, "refused");
  pane.querySelector('[data-action="refresh-profile"]').click();
  assert.equal(activate(), true);
});

test("Issue #5531: a resync reloads a lost read and keeps the draft and its pending save", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { pane, sends, surface } = await mountProfile(t, [API]);
  surface.requestProfile("profile");
  type(pane.querySelector(".profile-textarea"), "unsaved");
  sends.length = 0;
  surface.resyncProfile(["profile", "never-opened"]);
  assert.deepEqual(sends, [{ kind: "load_profile", id: "profile" }]);
  assert.equal(pane.querySelector(".profile-textarea").value, "unsaved");
  t.mock.timers.tick(250);
  assert.equal(sends.at(-1).description, "unsaved");
});

test("a set names the projects that use it, in the list and before it is deleted", async (t) => {
  const asked = [];
  const { pane, surface, sends } = await mountProfile(t, [API], [], [], { confirm: async text => { asked.push(text); return false; } });
  const show = (names, count) => surface.applyProfileReceiveEvent({ kind: "profile_snapshot", id: "profile", snapshot: {
    active_profile: "default", selected_profile: "review", os_env: [], profiles: [
      { name: "default", description: "", env_vars: [], disabled_env: [], is_default: true, is_active: true, assigned_project_count: 0 },
      { name: "review", description: "", env_vars: [API], disabled_env: [], assigned_projects: names, assigned_project_count: count },
    ],
  } });
  const line = name => pane.querySelector(`[data-profile="${name}"] .profile-row-meta`).textContent;
  show(["Atelier", "Shop"], 2);
  assert.match(line("default"), /Not assigned to a project$/);
  assert.match(line("review"), /Assigned to Atelier, Shop$/);
  show(["Atelier"], 3);
  assert.match(line("review"), /Assigned to Atelier and 2 more$/, "a project off the list is still counted");
  show([], 1);
  assert.match(line("review"), /Assigned to 1 project$/);
  show(["A", "B", "C", "D", "E"], 5);
  assert.match(line("review"), /Assigned to A, B, C and 2 more$/);

  show(["Atelier", "Shop"], 3);
  const before = sends.length;
  pane.querySelector('[data-profile="review"] [data-action="delete-profile"]').click();
  assert.match(asked[0], /Projects that use it \(Atelier, Shop and 1 more\) will have no set assigned\./);
  assert.equal(sends.length, before);
});

test("a refused save keeps the change and its reason when another set was asked for", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { pane, surface, sends } = await mountProfile(t, [API]);
  const profiles = [{ name: "review", description: "", env_vars: [API], disabled_env: [] },
    { name: "other", description: "", env_vars: [], disabled_env: [] }];
  const reply = (selected, description = "") => surface.applyProfileReceiveEvent({ kind: "profile_snapshot", id: "profile", snapshot: {
    active_profile: "review", selected_profile: selected, os_env: [], profiles: [{ ...profiles[0], description }, profiles[1]],
  } });
  const choose = name => pane.querySelector(`[data-profile="${name}"] .profile-row-select`).click();
  const text = () => pane.querySelector(".profile-textarea").value;
  const kinds = () => sends.splice(0).map(event => event.kind);
  reply("review");
  sends.length = 0;

  type(pane.querySelector(".profile-textarea"), "changed");
  choose("other");
  assert.deepEqual(kinds(), ["save_profile"], "the other set waits for the answer to the save");
  surface.applyProfileReceiveEvent({ kind: "profile_error", id: "profile", message: "disk is full" });
  assert.equal(text(), "changed");
  assert.match(pane.querySelector(".profile-status.error").textContent, /^disk is full/);
  assert.match(pane.querySelector(".profile-status.error").textContent, /"other" was not opened, so your change is still here\./);
  t.mock.timers.tick(1000);
  assert.deepEqual(kinds(), []);

  // Once the save is taken, the other set opens.
  choose("other");
  assert.deepEqual(kinds(), ["save_profile"]);
  reply("review", "an earlier save");
  assert.deepEqual(kinds(), [], "the answer to an earlier save is not the one it waits for");
  reply("review", "changed");
  assert.deepEqual(kinds(), ["select_profile"]);
  reply("review", "changed");
  assert.deepEqual(kinds(), [], "it is asked for once");
  reply("other", "changed");
  assert.equal(text(), "");
  assert.equal(pane.querySelector(".profile-status.error"), null);

  // With nothing to save, it opens at once. Its own set takes the wait back.
  choose("review");
  assert.deepEqual(kinds(), ["select_profile"]);
  reply("review", "changed");
  type(pane.querySelector(".profile-textarea"), "again");
  choose("other");
  choose("review");
  assert.deepEqual(kinds(), ["save_profile"]);
  reply("review", "again");
  assert.deepEqual(kinds(), []);

  // The device default is another way to leave this set.
  type(pane.querySelector(".profile-textarea"), "refused");
  pane.querySelector('[data-profile="other"] [data-action="activate-profile"]').click();
  assert.deepEqual(kinds(), ["save_profile"]);
  surface.applyProfileReceiveEvent({ kind: "profile_error", id: "profile", message: "disk is full" });
  assert.equal(text(), "refused");
});

test("another set opens after a rename and what was typed since are both saved", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { pane, surface, sends } = await mountProfile(t, [API]);
  const other = { name: "other", description: "", env_vars: [], disabled_env: [] };
  const reply = (name, description, selected = name) => surface.applyProfileReceiveEvent({ kind: "profile_snapshot", id: "profile", snapshot: {
    active_profile: "other", selected_profile: selected, os_env: [], profiles: [{ name, description, env_vars: [API], disabled_env: [] }, other],
  } });
  reply("review", "");
  sends.length = 0;
  type(pane.querySelector('.profile-field input'), "renamed");
  surface.flushProfileSave("profile");
  type(pane.querySelector(".profile-textarea"), "typed since");
  pane.querySelector('[data-profile="other"] .profile-row-select').click();
  reply("renamed", "");
  assert.deepEqual([sends.at(-1).kind, sends.at(-1).current_name, sends.at(-1).description], ["save_profile", "renamed", "typed since"]);
  reply("renamed", "typed since");
  assert.deepEqual(sends.at(-1), { kind: "select_profile", id: "profile", profile_name: "other" });
});
