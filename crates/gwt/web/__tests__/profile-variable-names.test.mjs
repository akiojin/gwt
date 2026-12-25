import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { parseHTML } from "linkedom";

async function mountProfile(t, envVars, disabledEnv = [], osEnv = []) {
  const source = readFileSync(new URL("../profile-window-surface.js", import.meta.url), "utf8")
    .replace('"/ui-state-store.js"', JSON.stringify(new URL("../ui-state-store.js", import.meta.url).href));
  const { createProfileWindowSurface } = await import(
    `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`
  );
  const { document, window } = parseHTML(
    '<html><body><div class="pane"><div class="window-body"></div></div></body></html>',
  );
  // linkedom exposes HTMLSelectElement.value as getter-only.
  Object.defineProperty(window.HTMLSelectElement.prototype, "value", {
    configurable: true, writable: true, value: "",
  });
  const previous = { document: globalThis.document, window: globalThis.window, CSS: globalThis.CSS };
  Object.assign(globalThis, { document, window, CSS: { escape: value => value } });
  const pane = document.querySelector(".pane");
  const sends = [];
  const surface = createProfileWindowSurface({
    send: (event) => sends.push(event),
    windowMap: new Map([["profile", pane]]),
    createNode(tag, className, text = "") {
      const node = document.createElement(tag);
      node.className = className;
      node.textContent = text;
      return node;
    },
    focusWindowLocally() {},
    sendWindowFocus() {},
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
  const type = (input, value) => {
    input.value = value;
    input.dispatchEvent(new window.Event("input"));
  };
  const saved = () => {
    surface.flushProfileSave("profile");
    const { env_vars, disabled_env } = sends.at(-1);
    return { env_vars, disabled_env };
  };
  return { pane, keyInput, type, saved, sends, surface };
}

const API = { key: "API", value: "first" };
const OLD = { key: "OLD", value: "second" };

test("renaming a variable through another one's name leaves the other alone", async (t) => {
  const { pane, keyInput, type, saved, sends } = await mountProfile(t, [API, OLD]);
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
  const { pane, type, saved } = await mountProfile(t, [API], ["OLD"]);
  const field = () => pane.querySelector(".profile-not-passed-name");
  const add = () => field().closest("form").querySelector("button");
  const submit = () => field().closest("form").dispatchEvent(new window.Event("submit", { cancelable: true }));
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
  const { pane, type, saved } = await mountProfile(t, [API, OLD]);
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
  const { pane, type, saved, sends, surface } = await mountProfile(t, [API], [], COMPUTER);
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

test("a variable of this computer moves between passed and not passed", async (t) => {
  const { pane, saved } = await mountProfile(t, [], [], COMPUTER);
  open(pane);
  button(pane.querySelector('[data-env-key="EDITOR"]'), "Don't pass").click();
  assert.deepEqual(saved().disabled_env, ["EDITOR"]);
  assert.ok(pane.querySelector('[data-env-key="EDITOR"]').classList.contains("is-disabled"));
  button(pane.querySelector('[data-env-key="EDITOR"]'), "Pass again").click();
  assert.deepEqual(saved().disabled_env, []);
});
